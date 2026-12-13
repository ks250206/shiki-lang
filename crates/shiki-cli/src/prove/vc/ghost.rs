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
    // Formal parameter names, precondition and body of a defined ghost fn,
    // used to emit one-step ground unfolding equations for `unfolded_query`.
    unfolding: Option<(Vec<String>, String, String)>,
}

/// Formal parameters of a ghost definition: SMT binders, the environment
/// mapping source names to them, array parameters, and the side condition
/// that every array length is nonnegative.
struct Formals {
    binders: Vec<String>,
    sorts: Vec<String>,
    names: Vec<String>,
    env: Env,
    arrays: Arrays,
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
            arrays: Arrays::new(),
            lengths: vec![],
        };
        for (k, (n, _)) in g.params.iter().enumerate() {
            let name = format!("{symbol}_{k}");
            if let Some(sort) = self.array_sort(n.span) {
                let sort = sort?;
                let len = format!("{name}l");
                let storage = format!("(Array Int {})", sort.name());
                formals.binders.push(format!("({name} {storage})"));
                formals.binders.push(format!("({len} Int)"));
                formals.sorts.push(storage);
                formals.sorts.push("Int".into());
                formals.names.push(name.clone());
                formals.names.push(len.clone());
                formals.lengths.push(format!("(>= {len} 0)"));
                let array = self.parameter_array(sort, len, name, false);
                formals.arrays.insert(n.text.clone(), (array, false));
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
            self.erased(g)?;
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
                    unfolding: None,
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
            let mut decls = String::new();
            for (g, symbol, formals, result) in &defined {
                let (pre, body) = self.closed(g, formals, true, |v| {
                    let pre = v.conjunction(&g.requires, &formals.lengths)?;
                    v.in_spec = false;
                    Ok((pre, v.expr(&g.body)?))
                })?;
                if let Some(entry) = self.ghosts.get_mut(&g.name.text) {
                    entry.unfolding = Some((formals.names.clone(), pre.clone(), body.clone()));
                }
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
                writeln!(
                    decls,
                    "(declare-fun {symbol} ({}) {})",
                    formals.sorts.join(" "),
                    result.name()
                )
                .unwrap();
            }
            let def_start = self.query.smt.len();
            writeln!(
                self.query.smt,
                "(define-funs-rec ({}) ({}))",
                heads.join(" "),
                bodies.join(" ")
            )
            .unwrap();
            self.query
                .ghost_rewrites
                .push((def_start..self.query.smt.len(), decls));
            // Postconditions hold wherever the function is applied. Each
            // `ensures` clause becomes its own axiom triggered only by the
            // application, so Z3 can instantiate them independently.
            for (g, symbol, formals, result) in &defined {
                if g.ensures.is_empty() {
                    continue;
                }
                let app = if formals.names.is_empty() {
                    symbol.clone()
                } else {
                    format!("({symbol} {})", formals.names.join(" "))
                };
                let (pre, posts) = self.closed(g, formals, true, |v| {
                    let pre = v.conjunction(&g.requires, &formals.lengths)?;
                    v.env.insert("result".into(), (app.clone(), *result, false));
                    let mut posts = Vec::with_capacity(g.ensures.len());
                    for clause in &g.ensures {
                        posts.push(v.expr(clause)?);
                    }
                    Ok((pre, posts))
                })?;
                for post in posts {
                    let axiom = format!("(=> {pre} {post})");
                    let start = self.query.smt.len();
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
                    self.query
                        .ghost_rewrites
                        .push((start..self.query.smt.len(), String::new()));
                    if formals.sorts.iter().any(|sort| sort.starts_with('D')) {
                        self.query.datatype_axioms.push(start..self.query.smt.len());
                    }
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
        let mut arrays = Arrays::new();
        for ((param, _), arg) in callee.params.iter().zip(args) {
            if matches!(self.checked.type_at(param.span), Some(Ty::Array(_))) {
                let array = self.array(arg)?;
                actuals.push(array.storage.clone());
                actuals.push(array.len.clone());
                arrays.insert(param.text.clone(), (array, false));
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
        // An application over a bound variable triggers the innermost
        // quantifier it mentions. It mentions no variable of a quantifier
        // nested deeper, so it is a well-scoped pattern there.
        if let Some(frame) = self
            .frames
            .iter_mut()
            .rev()
            .find(|frame| actuals.iter().any(|a| mentions(a, &frame.var)))
            && !frame.patterns.contains(&app)
        {
            frame.patterns.push(app.clone());
        }
        if self.defining {
            return Ok(app);
        }
        let induction = !self.ghosts[&callee.name.text].defined && !self.in_spec;
        // The induction hypothesis is a fact about one application. Inside a
        // quantifier the application depends on the bound variable, and the
        // hypothesis would enter the path of the quantifier's obligations;
        // keep the rule simple and reject it, like recursive runtime calls.
        if induction && !self.frames.is_empty() {
            return Err("recursive ghost calls inside quantifiers are unsupported");
        }
        // A ghost fn not yet defined (an induction hypothesis, or a
        // recursive call in a contract) describes its result only by its
        // contract: a table or guarded value in it may be unreal.
        if !self.ghosts[&callee.name.text].defined
            && let Sort::Data(i) = output
            && self.holds_table(i, &mut BTreeSet::new())
        {
            self.query.relaxed = true;
        }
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
                let next = self.measure_term(m)?;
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
        if self.frames.is_empty() {
            if let Some((names, pre, body)) = self.ghosts[&callee.name.text].unfolding.as_ref() {
                let symbol = &self.ghosts[&callee.name.text].symbol;
                let equation = if names.is_empty() {
                    format!("(assert (=> {pre} (= {symbol} {body})))")
                } else {
                    let bindings: Vec<String> = names
                        .iter()
                        .zip(&actuals)
                        .map(|(n, a)| format!("({n} {a})"))
                        .collect();
                    let formal_app = format!("({symbol} {})", names.join(" "));
                    format!(
                        "(assert (let ({}) (=> {pre} (= {formal_app} {body}))))",
                        bindings.join(" ")
                    )
                };
                if !self.query.ghost_unfoldings.contains(&equation) {
                    self.query.ghost_unfoldings.push(equation);
                }
            }
            if self.query.calls.len() < 32
                && !self.query.calls.iter().any(|(_, _, term)| *term == app)
            {
                self.query
                    .calls
                    .push((callee.name.text.clone(), site, app.clone()));
            }
        }
        Ok(app)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Query, generate};

    fn query(source: &str, function: &str) -> Result<Query, &'static str> {
        let program = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program
            .functions
            .iter()
            .find(|f| f.name.text == function)
            .unwrap();
        generate(f, &program, &checked, false, false).map_err(|e| e.reason)
    }

    // The trigger terms of every quantifier in a query.
    fn patterns(smt: &str) -> Vec<&str> {
        smt.match_indices(":pattern (")
            .map(|(at, prefix)| {
                let rest = &smt[at + prefix.len()..];
                let mut depth = 0;
                let end = rest
                    .char_indices()
                    .find_map(|(i, c)| {
                        depth += match c {
                            '(' => 1,
                            ')' => -1,
                            _ => 0,
                        };
                        (depth == 0).then_some(i + 1)
                    })
                    .unwrap();
                &rest[..end]
            })
            .collect()
    }

    #[test]
    fn applications_over_an_outer_variable_trigger_the_outer_quantifier() {
        let src = "ghost fn sum_to(n: Int) -> Int\nrequires n >= 0\ndecreases n\n{if n == 0 {0} else {sum_to(n - 1) + n}}\nfn f(a: Array[Int], n: Int) -> Bool\nrequires n >= 0\nensures forall i: Int :: forall j: Int :: 0 <= i && i <= j && j <= n ==> sum_to(i) <= sum_to(j)\nensures forall i: Int :: forall j: Int :: 0 <= i && i < j && j < a.len() ==> a[i] <= a[j] || a[i] > a[j]\n{true}";
        let q = query(src, "f").unwrap();
        let found = patterns(&q.smt);
        let ghost: Vec<_> = found.iter().filter(|p| p.starts_with("(g0 ")).collect();
        let select: Vec<_> = found.iter().filter(|p| p.starts_with("(select ")).collect();
        // One trigger per quantifier: the outer one over i, the inner over j.
        assert_eq!(ghost.len(), 2, "{found:?}");
        assert_ne!(ghost[0], ghost[1]);
        assert_eq!(select.len(), 2, "{found:?}");
        assert_ne!(select[0], select[1]);
    }

    #[test]
    fn inline_divisions_are_not_relaxed_to_constants() {
        // Divisions in a ghost definition and in a quantifier body are terms
        // over formal or bound variables, never constants to declare.
        let src = "ghost fn half(x: F64) -> F64 {x / 2.0}\nfn f(x: F64) -> Bool\nrequires x >= 0.0 && x <= 100.0\nensures half(x) <= x\nensures forall i: Int :: 0 <= i && i < 3 ==> x / 4.0 <= x\n{true}";
        let q = query(src, "f").unwrap();
        assert!(q.interval_query().is_none());
        assert!(!q.smt.contains("(declare-const ("), "{}", q.smt);
        // A division in the body still is.
        let src = "fn g(a: F64, b: F64) -> F64\nrequires a >= 0.0 && a <= b && b > 0.0\nensures result <= 1.0\n{a / b}";
        let relaxed = query(src, "g").unwrap().interval_query().unwrap();
        assert!(relaxed.contains("(declare-const v"), "{relaxed}");
    }

    #[test]
    fn recursive_ghost_calls_inside_quantifiers_are_unsupported() {
        let src = "ghost fn bad(n: Int) -> Bool\nrequires n >= 0\ndecreases n\nensures false\n{forall k: Int :: 0 <= k && k < n ==> (bad(k) && bad(n + 1))}";
        assert_eq!(
            query(src, "bad").err(),
            Some("recursive ghost calls inside quantifiers are unsupported")
        );
    }

    #[test]
    fn ghost_definition_lets_share_recursive_calls() {
        let src = "ghost fn max_of(a: Array[Int], n: Int) -> Int\nrequires 1 <= n && n <= a.len()\ndecreases n\nensures forall j: Int :: 0 <= j && j < n ==> a[j] <= result\nensures exists j: Int :: 0 <= j && j < n && a[j] == result\n{if n == 1 {a[0]} else {let m = max_of(a, n - 1); if a[n - 1] > m {a[n - 1]} else {m}}}\nfn largest(a: Array[Int]) -> Int\nrequires a.len() > 0\nensures result == max_of(a, a.len())\n{let mut best = a[0]\nfor i in 1..<a.len()\ninvariant best == max_of(a, i)\n{if a[i] > best { best = a[i] }}\nbest}";
        let q = query(src, "largest").unwrap();
        let def = q
            .smt
            .lines()
            .find(|l| l.starts_with("(define-funs-rec "))
            .unwrap();
        assert!(def.contains("(let ((l"), "{def}");
        assert_eq!(def.matches("(g0 ").count(), 2, "{def}");
        let unfolded = q.unfolded_query().unwrap();
        assert!(!unfolded.contains("(define-funs-rec "), "{unfolded}");
        assert!(unfolded.contains("(declare-fun g0 "), "{unfolded}");
        assert!(
            unfolded.matches("(assert (let ((g0_0 ").count() >= 3,
            "{unfolded}"
        );
        assert!(!unfolded.contains("(exists "), "{unfolded}");
        assert!(!unfolded.contains("(forall "), "{unfolded}");
        assert!(unfolded.ends_with("(check-sat)\n"), "{unfolded}");
        let balance = unfolded.chars().fold(0i32, |d, c| match c {
            '(' => d + 1,
            ')' => d - 1,
            _ => d,
        });
        assert_eq!(balance, 0, "{unfolded}");
        assert!(q.smt.contains("(exists "));
    }
}
