//! A small, terminating equality kernel. No runtime evaluation or solver calls.
//! Binders form a telescope over naturals, finite indices, vectors and evidence.
use shiki_syntax::{Atom, Diagnostic, Equality, Fallible, Name, Program, ProofType, Span, Theorem};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
#[cfg_attr(
    not(target_family = "wasm"),
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub enum Rule {
    Convert,
    Flip,
    Cut { name: String, args: Vec<String> },
    Use { name: String, args: Vec<String> },
}
#[derive(Debug)]
pub struct Judgment {
    pub name: String,
    pub file: usize,
    pub assumptions: BTreeSet<String>,
    pub rules: Vec<Rule>,
}

fn invalid(span: Span, reason: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-K001", span, reason)
}

// Elaborate surface tactics to an explicit proof spine. Only the checker below
// decides whether any such spine inhabits the declared equality.
fn elaborate(t: &Theorem) -> Fallible<Vec<Rule>> {
    t.script
        .iter()
        .flatten()
        .map(|step| {
            let args = step.args.iter().map(|n| n.text.clone()).collect();
            let name = step
                .target
                .as_ref()
                .map(|n| n.text.clone())
                .unwrap_or_default();
            Ok(match step.op.text.as_str() {
                "symm" => Rule::Flip,
                "trans" => Rule::Cut { name, args },
                "exact" | "apply" => Rule::Use { name, args },
                "rfl" | "simp" => Rule::Convert,
                _ => return Err(invalid(step.op.span, "unknown tactic")),
            })
        })
        .collect()
}

// Canonical commutative sums of natural variables and nonnegative literals.
// The representation has a checked size limit. It never uses modular equality.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Sum {
    constant: u64,
    coefficients: BTreeMap<Variable, u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Variable {
    Nat(String),
    Element(String, String),
    Cell(String, String, String),
}
#[derive(Clone, PartialEq, Eq)]
enum Sort {
    Nat,
    Fin(Sum),
    Vector(Sum),
    Matrix(Sum, Sum),
}
#[derive(Clone)]
struct Binding {
    name: String,
    sort: Sort,
}
type Eqn = (Sum, Sum);
type Variables = BTreeMap<String, Binding>;

fn variable<'a>(vars: &'a Variables, n: &Name) -> Fallible<&'a Binding> {
    vars.get(&n.text)
        .ok_or_else(|| invalid(n.span, format!("unbound logical variable '{}'", n.text)))
}

fn normalize(atoms: &[Atom], vars: &Variables, span: Span) -> Fallible<Sum> {
    let add = |slot: &mut u64, n: u64| -> Fallible<()> {
        *slot = slot
            .checked_add(n)
            .ok_or_else(|| invalid(span, "natural expression exceeds the kernel limit"))?;
        Ok(())
    };
    let mut sum = Sum::default();
    for atom in atoms {
        match atom {
            Atom::Nat(n) => add(&mut sum.constant, *n)?,
            Atom::Var(n) => {
                let v = variable(vars, n)?;
                if v.sort != Sort::Nat {
                    return Err(invalid(n.span, "expected a Nat variable"));
                }
                add(
                    sum.coefficients
                        .entry(Variable::Nat(v.name.clone()))
                        .or_default(),
                    1,
                )?;
            }
            Atom::Length(n) | Atom::Dimension(n, _) => {
                let size = match (atom, &variable(vars, n)?.sort) {
                    (Atom::Length(_), Sort::Vector(size)) => size,
                    (Atom::Dimension(_, true), Sort::Matrix(rows, _)) => rows,
                    (Atom::Dimension(_, false), Sort::Matrix(_, cols)) => cols,
                    _ => {
                        return Err(invalid(
                            n.span,
                            "expected a matching vector or matrix dimension",
                        ));
                    }
                };
                add(&mut sum.constant, size.constant)?;
                for (var, count) in &size.coefficients {
                    add(sum.coefficients.entry(var.clone()).or_default(), *count)?;
                }
            }
            Atom::Cell(n, i, j) => {
                let matrix = variable(vars, n)?;
                let Sort::Matrix(rows, cols) = &matrix.sort else {
                    return Err(invalid(n.span, "expected a logical matrix"));
                };
                let row = variable(vars, i)?;
                let col = variable(vars, j)?;
                for (idx, bound, span) in [(row, rows, i.span), (col, cols, j.span)] {
                    if !matches!(&idx.sort, Sort::Fin(size) if size == bound) {
                        return Err(invalid(span, "Fin bound must match the matrix axis"));
                    }
                }
                let key = Variable::Cell(matrix.name.clone(), row.name.clone(), col.name.clone());
                add(sum.coefficients.entry(key).or_default(), 1)?;
            }
            Atom::Element(n, i) => {
                let v = variable(vars, n)?;
                let idx = variable(vars, i)?;
                let (Sort::Vector(size), Sort::Fin(bound)) = (&v.sort, &idx.sort) else {
                    return Err(invalid(i.span, "expected a logical vector and a Fin index"));
                };
                if size != bound {
                    return Err(invalid(i.span, "Fin bound must equal the vector length"));
                }
                let key = Variable::Element(v.name.clone(), idx.name.clone());
                add(sum.coefficients.entry(key).or_default(), 1)?;
            }
        }
    }
    Ok(sum)
}

fn sort(ty: &ProofType, vars: &Variables, span: Span) -> Fallible<Sort> {
    match ty {
        ProofType::Nat => Ok(Sort::Nat),
        ProofType::Matrix(rows, cols) => Ok(Sort::Matrix(
            normalize(rows, vars, span)?,
            normalize(cols, vars, span)?,
        )),
        ProofType::Fin(size) => Ok(Sort::Fin(normalize(size, vars, span)?)),
        ProofType::Vector(size) => Ok(Sort::Vector(normalize(size, vars, span)?)),
        ProofType::Evidence(_) => Err(invalid(span, "expected a logical value")),
    }
}
fn equality(goal: &Equality, vars: &Variables, span: Span) -> Fallible<Eqn> {
    Ok((
        normalize(&goal.0, vars, span)?,
        normalize(&goal.1, vars, span)?,
    ))
}

#[derive(Default)]
struct Context {
    vars: Variables,
    evidence: BTreeMap<String, Eqn>,
}
type Declarations<'a> = BTreeMap<&'a str, (&'a Theorem, BTreeSet<String>)>;
impl Context {
    fn bind(t: &Theorem) -> Fallible<Self> {
        let mut ctx = Self::default();
        for (n, premise) in &t.binders {
            if ctx.vars.contains_key(&n.text) || ctx.evidence.contains_key(&n.text) {
                return Err(invalid(n.span, "duplicate proof binder"));
            }
            if let ProofType::Evidence(eq) = premise {
                ctx.evidence
                    .insert(n.text.clone(), equality(eq, &ctx.vars, n.span)?);
            } else {
                let sort = sort(premise, &ctx.vars, n.span)?;
                ctx.vars.insert(
                    n.text.clone(),
                    Binding {
                        name: n.text.clone(),
                        sort,
                    },
                );
            }
        }
        Ok(ctx)
    }

    fn instantiate(
        &self,
        name: &str,
        args: &[String],
        globals: &Declarations<'_>,
        trust: &mut BTreeSet<String>,
        span: Span,
    ) -> Fallible<Eqn> {
        if let Some(goal) = self.evidence.get(name) {
            if !args.is_empty() {
                return Err(invalid(span, "local evidence takes no arguments"));
            }
            return Ok(goal.clone());
        }
        let (decl, assumptions) = globals
            .get(name)
            .ok_or_else(|| invalid(span, format!("unknown proof '{name}'")))?;
        if args.len() != decl.binders.len() {
            return Err(invalid(span, "wrong proof arity"));
        }
        let mut vars = Variables::new();
        for ((formal, premise), actual) in decl.binders.iter().zip(args) {
            if let ProofType::Evidence(eq) = premise {
                let obligation = equality(eq, &vars, span)?;
                if self.evidence.get(actual) != Some(&obligation) {
                    return Err(invalid(
                        span,
                        format!("'{actual}' does not prove the instantiated premise"),
                    ));
                }
            } else {
                let arg = self
                    .vars
                    .get(actual)
                    .ok_or_else(|| invalid(span, "expected a logical value argument"))?;
                if arg.sort != sort(premise, &vars, span)? {
                    return Err(invalid(
                        span,
                        format!("'{actual}' has the wrong dependent type"),
                    ));
                }
                vars.insert(formal.text.clone(), arg.clone());
            }
        }
        trust.extend(assumptions.iter().cloned());
        equality(&decl.goal, &vars, span)
    }
}

fn check_term(
    t: &Theorem,
    rules: &[Rule],
    globals: &Declarations<'_>,
) -> Fallible<BTreeSet<String>> {
    let span = t.name.span;
    let ctx = Context::bind(t)?;
    let mut goal = equality(&t.goal, &ctx.vars, span)?;
    let mut trust = BTreeSet::new();
    if t.script.is_none() {
        if !rules.is_empty() {
            return Err(invalid(span, "cannot replace an axiom with a certificate"));
        }
        trust.insert(t.name.text.clone());
        return Ok(trust);
    }
    let mut closed = false;
    for (i, step) in rules.iter().enumerate() {
        let at = t
            .script
            .as_ref()
            .and_then(|v| v.get(i))
            .map_or(span, |s| s.op.span);
        if closed {
            return Err(invalid(at, "proof already complete"));
        }
        match step {
            Rule::Flip => std::mem::swap(&mut goal.0, &mut goal.1),
            Rule::Convert => {
                if goal.0 != goal.1 {
                    return Err(invalid(at, "natural sums are not definitionally equal"));
                }
                closed = true;
            }
            Rule::Cut { name, args } => {
                let (left, middle) = ctx.instantiate(name, args, globals, &mut trust, at)?;
                if left != goal.0 {
                    return Err(invalid(at, "transitivity needs the same left side"));
                }
                goal.0 = middle;
            }
            Rule::Use { name, args } => {
                if ctx.instantiate(name, args, globals, &mut trust, at)? != goal {
                    return Err(invalid(at, "proof term does not inhabit the goal"));
                }
                closed = true;
            }
        }
    }
    if !closed {
        return Err(invalid(span, "unfinished proof"));
    }
    Ok(trust)
}

/// Replay certificates against declarations in order. No forward references,
/// no circular reasoning, and no trust in externally supplied status fields.
pub fn verify(
    program: &Program,
    certificate: Option<&BTreeMap<String, Vec<Rule>>>,
) -> Fallible<Vec<Judgment>> {
    if let Some(c) = certificate
        && (c.len() != program.proofs.len() || program.proofs.iter().any(|t| t.name.span.file != 0))
    {
        return Err(invalid(
            Span::default(),
            "expected one certificate entry per local declaration",
        ));
    }
    let mut scopes: BTreeMap<usize, Declarations<'_>> = BTreeMap::new();
    let mut result = vec![];
    for t in &program.proofs {
        let file = t.name.span.file;
        let name = &t.name.text;
        let globals = scopes.entry(file).or_default();
        if globals.contains_key(name.as_str()) {
            return Err(invalid(t.name.span, "duplicate logical declaration"));
        }
        let rules = match certificate {
            Some(c) => c
                .get(name)
                .ok_or_else(|| invalid(t.name.span, "missing proof term"))?
                .clone(),
            None => elaborate(t)?,
        };
        let assumptions = check_term(t, &rules, globals)?;
        globals.insert(name, (t, assumptions.clone()));
        result.push(Judgment {
            name: name.clone(),
            file,
            assumptions,
            rules,
        });
    }
    Ok(result)
}
