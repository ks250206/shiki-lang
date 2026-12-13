//! Ghost functions (ADR 0074). Each ghost fn used by a query becomes an SMT
//! function `g<index>`. Outside the recursive component of the function
//! being verified it is defined by `define-funs-rec`, guarded by its
//! precondition, and its postconditions are axioms triggered only by its
//! applications. Inside that component it stays uninterpreted: a recursive
//! call checks the measure and assumes the callee's postconditions
//! (induction), so a non-terminating definition can never be assumed.
use super::*;

pub(super) struct Ghost {
    symbol: String,
    // False within the recursive component of the root: declared only.
    defined: bool,
}

/// Formal parameters of a ghost definition: SMT binders, the environment
/// mapping source names to them, array parameters, and the side condition
/// that every array length is nonnegative.
struct Formals {
    binders: Vec<String>,
    sorts: Vec<String>,
    names: Vec<String>,
    env: Env,
    arrays: BTreeMap<String, ArrayTerm>,
    lengths: Vec<String>,
}

// Whether an SMT term mentions a symbol as a whole token.
fn mentions(term: &str, symbol: &str) -> bool {
    term.split(|c: char| c == '(' || c == ')' || c.is_whitespace())
        .any(|token| token == symbol)
}

impl<'a> Vc<'a> {
    fn ghost_function(&self, name: &str) -> Option<&'a Function> {
        let program = self.program;
        program
            .functions
            .iter()
            .find(|f| f.ghost && f.name.text == name)
    }

    /// Whether the requires or decreases of ghost fn `f` call a member of
    /// its own recursive component.
    pub(super) fn contract_recursion(&mut self, f: &Function) -> bool {
        let mut names = BTreeSet::new();
        for e in f.requires.iter().chain(&f.decreases) {
            e.any(&mut |node| {
                if let ExprKind::Call(n, _) = &node.kind {
                    names.insert(n.text.clone());
                }
                false
            });
        }
        names.into_iter().any(|name| {
            self.ghost_function(&name).is_some() && self.reaches_name(&name, &f.name.text)
        })
    }

    fn formals(&mut self, g: &Function, symbol: &str) -> Result<Formals> {
        let mut formals = Formals {
            binders: vec![],
            sorts: vec![],
            names: vec![],
            env: Env::new(),
            arrays: BTreeMap::new(),
            lengths: vec![],
        };
        for (k, (n, _)) in g.params.iter().enumerate() {
            let name = format!("{symbol}_{k}");
            if let Some(Ty::Array(element)) = self.checked.type_at(n.span) {
                let sort = match element.as_ref() {
                    Ty::Int => Sort::Int,
                    Ty::Bool => Sort::Bool,
                    _ => return Err("only immutable Int/Bool array parameters are supported"),
                };
                let len = format!("{name}l");
                let storage = format!("(Array Int {})", sort.name());
                formals.binders.push(format!("({name} {storage})"));
                formals.binders.push(format!("({len} Int)"));
                formals.sorts.push(storage);
                formals.sorts.push("Int".into());
                formals.names.push(name.clone());
                formals.names.push(len.clone());
                formals.lengths.push(format!("(>= {len} 0)"));
                formals.arrays.insert(
                    n.text.clone(),
                    ArrayTerm {
                        storage: name,
                        len,
                        sort,
                    },
                );
            } else {
                let sort = self.sort(n.span)?;
                formals.binders.push(format!("({name} {})", sort.name()));
                formals.sorts.push(sort.name());
                formals.names.push(name.clone());
                formals.env.insert(n.text.clone(), (name, sort, false));
            }
        }
        Ok(formals)
    }

    fn ghost_result(&mut self, g: &Function) -> Result<Sort> {
        let Some(Ty::Function(_, result, _)) = self.checked.type_at(g.name.span) else {
            return Err("unresolved ghost function type");
        };
        if **result == Ty::Unit {
            return Ok(Sort::Bool);
        }
        let result = result.as_ref().clone();
        self.data_sort(&result, 0)
    }

    // Translate one closed term of ghost fn `g` over its formal parameters.
    fn closed<T>(
        &mut self,
        g: &'a Function,
        formals: &Formals,
        in_spec: bool,
        run: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let env = std::mem::replace(&mut self.env, formals.env.clone());
        let arrays = std::mem::replace(&mut self.arrays, formals.arrays.clone());
        let frames = std::mem::take(&mut self.frames);
        let path = std::mem::replace(&mut self.path, "true".into());
        let f = std::mem::replace(&mut self.f, g);
        let spec = std::mem::replace(&mut self.in_spec, in_spec);
        let measure = self.measure.take();
        let callers = std::mem::take(&mut self.callers);
        let defining = std::mem::replace(&mut self.defining, true);
        let result = run(self);
        self.env = env;
        self.arrays = arrays;
        self.frames = frames;
        self.path = path;
        self.f = f;
        self.in_spec = spec;
        self.measure = measure;
        self.callers = callers;
        self.defining = defining;
        result
    }

    fn conjunction(&mut self, clauses: &[Expr], extra: &[String]) -> Result<String> {
        let mut terms = extra.to_vec();
        for clause in clauses {
            terms.push(self.expr(clause)?);
        }
        Ok(match terms.len() {
            0 => "true".into(),
            1 => terms.pop().unwrap(),
            _ => format!("(and {})", terms.join(" ")),
        })
    }

    /// The SMT symbol of a ghost fn. On first use, declare or define it
    /// together with every ghost fn it reaches that is not declared yet.
    fn ghost_symbol(&mut self, callee: &'a Function) -> Result<String> {
        if let Some(g) = self.ghosts.get(&callee.name.text) {
            return Ok(g.symbol.clone());
        }
        if self.terms {
            return Err("ghost functions are unsupported in proof terms");
        }
        let mut block: Vec<(usize, &'a Function)> = vec![];
        let mut todo = vec![callee.name.text.clone()];
        let mut seen = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if self.ghosts.contains_key(&name) || !seen.insert(name.clone()) {
                continue;
            }
            let Some(g) = self.ghost_function(&name) else {
                continue;
            };
            if !g.generics.is_empty() {
                return Err("ghost functions must be monomorphic");
            }
            let index = self
                .program
                .functions
                .iter()
                .position(|f| std::ptr::eq(f, g))
                .expect("program function");
            block.push((index, g));
            todo.extend(self.callees(&name).iter().cloned());
        }
        block.sort_by_key(|(index, _)| *index);
        // Register every symbol first: definitions in one block may refer
        // to each other. Members of the root's recursive component stay
        // uninterpreted, all others get a definition.
        let mut defined = vec![];
        for &(index, g) in &block {
            let symbol = format!("g{index}");
            let formals = self.formals(g, &symbol)?;
            let result = self.ghost_result(g)?;
            let sorts = formals.sorts.join(" ");
            let root = self.root.name.text.clone();
            let recursive = self.root.ghost && self.reaches_name(&g.name.text, &root);
            let declared = if recursive {
                symbol.clone()
            } else {
                format!("{symbol}.u")
            };
            writeln!(
                self.query.smt,
                "(declare-fun {declared} ({sorts}) {})",
                result.name()
            )
            .unwrap();
            if g.name.text != root {
                self.query.dependencies.insert(g.name.text.clone());
            }
            self.ghosts.insert(
                g.name.text.clone(),
                Ghost {
                    symbol: symbol.clone(),
                    defined: !recursive,
                },
            );
            if !recursive {
                defined.push((g, symbol, formals, result));
            }
        }
        if !defined.is_empty() {
            // Outside its precondition a ghost fn has an unspecified value.
            let mut heads = vec![];
            let mut bodies = vec![];
            for (g, symbol, formals, result) in &defined {
                let (pre, body) = self.closed(g, formals, true, |v| {
                    let pre = v.conjunction(&g.requires, &formals.lengths)?;
                    v.in_spec = false;
                    Ok((pre, v.expr(&g.body)?))
                })?;
                let other = if formals.names.is_empty() {
                    format!("{symbol}.u")
                } else {
                    format!("({symbol}.u {})", formals.names.join(" "))
                };
                heads.push(format!(
                    "({symbol} ({}) {})",
                    formals.binders.join(" "),
                    result.name()
                ));
                bodies.push(format!("(ite {pre} {body} {other})"));
            }
            writeln!(
                self.query.smt,
                "(define-funs-rec ({}) ({}))",
                heads.join(" "),
                bodies.join(" ")
            )
            .unwrap();
            // Postconditions hold wherever the function is applied. The only
            // trigger is the application, so an axiom is instantiated just
            // for the terms the query mentions.
            for (g, symbol, formals, result) in &defined {
                if g.ensures.is_empty() {
                    continue;
                }
                let app = if formals.names.is_empty() {
                    symbol.clone()
                } else {
                    format!("({symbol} {})", formals.names.join(" "))
                };
                let (pre, post) = self.closed(g, formals, true, |v| {
                    let pre = v.conjunction(&g.requires, &formals.lengths)?;
                    v.env.insert("result".into(), (app.clone(), *result, false));
                    Ok((pre, v.conjunction(&g.ensures, &[])?))
                })?;
                let axiom = format!("(=> {pre} {post})");
                if formals.binders.is_empty() {
                    writeln!(self.query.smt, "(assert {axiom})").unwrap();
                } else {
                    writeln!(
                        self.query.smt,
                        "(assert (forall ({}) (! {axiom} :pattern ({app}))))",
                        formals.binders.join(" ")
                    )
                    .unwrap();
                }
            }
        }
        // Definitions can contain quantifiers, which models do not evaluate.
        self.quantified = true;
        Ok(self.ghosts[&callee.name.text].symbol.clone())
    }

    /// A call of a ghost fn is its SMT application. The precondition is an
    /// obligation at the call site. In the body of the root's recursive
    /// component the call is an induction step: the measure decreases and
    /// the callee's postconditions hold for this application.
    pub(super) fn ghost_call(
        &mut self,
        callee: &'a Function,
        args: &[Expr],
        site: Span,
    ) -> Result<String> {
        let symbol = self.ghost_symbol(callee)?;
        let output = self.result_sort(site)?;
        let mut actuals = vec![];
        let mut next = Env::new();
        let mut arrays = BTreeMap::new();
        for ((param, _), arg) in callee.params.iter().zip(args) {
            if matches!(self.checked.type_at(param.span), Some(Ty::Array(_))) {
                let array = self.array(arg)?;
                actuals.push(array.storage.clone());
                actuals.push(array.len.clone());
                arrays.insert(param.text.clone(), array);
            } else {
                let term = self.expr(arg)?;
                actuals.push(term.clone());
                next.insert(param.text.clone(), (term, self.sort(param.span)?, false));
            }
        }
        let app = if actuals.is_empty() {
            symbol
        } else {
            format!("({symbol} {})", actuals.join(" "))
        };
        // An application over the bound variable triggers the quantifier.
        if let Some(frame) = self.frames.last_mut()
            && actuals.iter().any(|a| mentions(a, &frame.var))
            && !frame.patterns.contains(&app)
        {
            frame.patterns.push(app.clone());
        }
        if self.defining {
            return Ok(app);
        }
        let induction = !self.ghosts[&callee.name.text].defined && !self.in_spec;
        let outer = std::mem::replace(&mut self.env, next);
        let outer_arrays = std::mem::replace(&mut self.arrays, arrays);
        let was_spec = std::mem::replace(&mut self.in_spec, true);
        let caller = std::mem::replace(&mut self.f, callee);
        let checked = (|| -> Result<()> {
            for pre in &callee.requires {
                let term = self.expr(pre)?;
                let kind = if induction {
                    "recursive precondition"
                } else {
                    "callee precondition"
                };
                self.require(term, site, kind);
            }
            if induction {
                let (Some(m), Some(prev)) = (&callee.decreases, self.measure.clone()) else {
                    return Err("recursive call requires decreases");
                };
                let next = self.expr(m)?;
                self.require(
                    format!("(and (>= {next} 0) (< {next} {prev}))"),
                    site,
                    "recursive decreases",
                );
                self.env
                    .insert("result".into(), (app.clone(), output, false));
                for post in &callee.ensures {
                    let term = self.expr(post)?;
                    self.assume(&term);
                }
            }
            Ok(())
        })();
        self.env = outer;
        self.arrays = outer_arrays;
        self.in_spec = was_spec;
        self.f = caller;
        checked?;
        if self.frames.is_empty()
            && self.query.calls.len() < 32
            && !self.query.calls.iter().any(|(_, _, term)| *term == app)
        {
            self.query
                .calls
                .push((callee.name.text.clone(), site, app.clone()));
        }
        Ok(app)
    }
}
