//! Read only the closed SSA subset emitted by vc::generate, never a supplied
//! script. Preserve the original formula for Lean while independently lowering
//! it to finite disjunctions of systems of integer inequalities.
use super::{
    Result,
    lean::Goal,
    linear::{Branch, Row},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const UNSUPPORTED: &str = "outside the linear Int/Bool proof term fragment";
const LIMIT: &str = "proof term expansion limit";

#[derive(Clone)]
enum Term {
    Int(Box<Row>),
    Bool(usize),
}

#[derive(Clone)]
struct Expr {
    value: Term,
    lean: String,
}

impl Expr {
    fn bool(&self) -> Result<usize> {
        match &self.value {
            Term::Bool(i) => Ok(*i),
            _ => Err(UNSUPPORTED),
        }
    }
    fn int(&self) -> Result<&Row> {
        match &self.value {
            Term::Int(r) => Ok(r),
            _ => Err(UNSUPPORTED),
        }
    }
}

enum Node {
    Le(Box<Row>),
    Not(usize),
    And(usize, usize),
    Or(usize, usize),
}

#[derive(Default)]
struct Formula {
    nodes: Vec<Node>,
    vars: usize,
    assertions: Vec<usize>,
    symbols: BTreeMap<String, Expr>,
    goal: Goal,
}

pub struct Query {
    pub branches: Vec<Branch>,
    pub vars: usize,
    pub goal: Goal,
}

impl Formula {
    fn node(&mut self, node: Node) -> usize {
        // Guards for literal patterns often compare a Boolean to true or
        // false. Simplify the negation before expanding those equalities.
        if let Node::Not(i) = node {
            match &self.nodes[i] {
                Node::Not(inner) => return *inner,
                Node::Le(r) if r.scalar() => {
                    return self.le(Row::number(i128::from(r.constant <= 0)));
                }
                _ => {}
            }
        }
        // Avoid splitting on purely administrative path joins such as
        // true ∧ (p → (true ∧ p)).
        if let Node::And(a, b) | Node::Or(a, b) = node {
            let or = matches!(node, Node::Or(..));
            if a == b {
                return a;
            }
            for (x, y) in [(a, b), (b, a)] {
                match &self.nodes[x] {
                    Node::Le(r) if r.scalar() => {
                        return if (r.constant <= 0) == or { x } else { y };
                    }
                    Node::Not(i) if *i == y => return self.le(Row::number(i128::from(!or))),
                    _ => {}
                }
            }
        }
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn variable(&mut self) -> Result<Row> {
        let mut r = Row::default();
        *r.coefficients.get_mut(self.vars).ok_or(LIMIT)? = 1;
        self.vars += 1;
        Ok(r)
    }

    fn le(&mut self, r: Row) -> usize {
        self.node(Node::Le(Box::new(r)))
    }

    fn equal(&mut self, lhs: &Row, rhs: &Row) -> Result<usize> {
        let l = self.le(lhs.add(-1, rhs)?);
        let r = self.le(rhs.add(-1, lhs)?);
        Ok(self.node(Node::And(l, r)))
    }

    fn choose(&mut self, c: usize, yes: usize, no: usize) -> usize {
        let yes = self.node(Node::And(c, yes));
        let nc = self.node(Node::Not(c));
        let no = self.node(Node::And(nc, no));
        self.node(Node::Or(yes, no))
    }

    fn apply(&mut self, op: &str, args: &[Expr]) -> Result<Expr> {
        let (value, lean) = match (op, args) {
            ("not", [x]) => (
                Term::Bool(self.node(Node::Not(x.bool()?))),
                format!("¬ {}", x.lean),
            ),
            ("-", [x]) => (
                Term::Int(Box::new(Row::default().add(-1, x.int()?)?)),
                format!("-{}", x.lean),
            ),
            ("and" | "or", [x, rest @ ..]) => {
                let mut i = x.bool()?;
                for y in rest {
                    i = self.node(if op == "and" {
                        Node::And(i, y.bool()?)
                    } else {
                        Node::Or(i, y.bool()?)
                    });
                }
                let sep = if op == "and" { " ∧ " } else { " ∨ " };
                (
                    Term::Bool(i),
                    args.iter()
                        .map(|x| x.lean.as_str())
                        .collect::<Vec<_>>()
                        .join(sep),
                )
            }
            ("=>", [x, y]) => {
                let nx = self.node(Node::Not(x.bool()?));
                (
                    Term::Bool(self.node(Node::Or(nx, y.bool()?))),
                    format!("{} → {}", x.lean, y.lean),
                )
            }
            ("+" | "-" | "*", [x, y]) => {
                let (a, b) = (x.int()?, y.int()?);
                let r = match op {
                    "+" => a.add(1, b)?,
                    "-" => a.add(-1, b)?,
                    "*" if a.scalar() => Row::default().add(a.constant, b)?,
                    "*" if b.scalar() => Row::default().add(b.constant, a)?,
                    _ => return Err(UNSUPPORTED),
                };
                (
                    Term::Int(Box::new(r)),
                    format!("{} {op} {}", x.lean, y.lean),
                )
            }
            ("<" | ">" | "<=" | ">=", [x, y]) => {
                let (a, b) = (x.int()?, y.int()?);
                let (a, b) = if op.starts_with('>') { (b, a) } else { (a, b) };
                // x < y iff x - y + 1 <= 0 for integer x and y.
                let r = a
                    .add(-1, b)?
                    .add(1, &Row::number(i128::from(op.len() == 1)))?;
                (
                    Term::Bool(self.le(r)),
                    format!("{} {op} {}", x.lean, y.lean),
                )
            }
            ("=" | "distinct", [x, y]) => {
                let (i, eq) = match (&x.value, &y.value) {
                    (Term::Int(a), Term::Int(b)) => (self.equal(a, b)?, "="),
                    (Term::Bool(a), Term::Bool(b)) => {
                        let nb = self.node(Node::Not(*b));
                        (self.choose(*a, *b, nb), "↔")
                    }
                    _ => return Err(UNSUPPORTED),
                };
                let each = format!("{} {eq} {}", x.lean, y.lean);
                if op == "distinct" {
                    (Term::Bool(self.node(Node::Not(i))), format!("¬ ({each})"))
                } else {
                    (Term::Bool(i), each)
                }
            }
            ("ite", [c, x, y]) => {
                let c_id = c.bool()?;
                let value = match (&x.value, &y.value) {
                    (Term::Int(a), Term::Int(b)) => {
                        // A fresh result variable is fixed on both paths.
                        let r = self.variable()?;
                        let yes = self.equal(&r, a)?;
                        let no = self.equal(&r, b)?;
                        let cases = self.choose(c_id, yes, no);
                        self.assertions.push(cases);
                        Term::Int(Box::new(r))
                    }
                    (Term::Bool(a), Term::Bool(b)) => Term::Bool(self.choose(c_id, *a, *b)),
                    _ => return Err(UNSUPPORTED),
                };
                (
                    value,
                    format!("if {} then {} else {}", c.lean, x.lean, y.lean),
                )
            }
            _ => return Err(UNSUPPORTED),
        };
        Ok(Expr {
            value,
            lean: format!("({lean})"),
        })
    }

    fn expr(&mut self, ts: &mut Tokens<'_>, depth: usize) -> Result<Expr> {
        if depth > 32 {
            return Err(LIMIT);
        }
        let tok = ts.next()?;
        match tok {
            "(" => {
                let op = ts.next()?;
                let mut args = vec![];
                while ts.0.first() != Some(&")") {
                    args.push(self.expr(ts, depth + 1)?);
                }
                ts.expect(")")?;
                self.apply(op, &args)
            }
            "true" | "false" => Ok(Expr {
                value: Term::Bool(self.le(Row::number(i128::from(tok == "false")))),
                lean: if tok == "true" { "True" } else { "False" }.into(),
            }),
            n if n.bytes().all(|b| b.is_ascii_digit()) => {
                let i = n.parse::<i128>().map_err(|_| UNSUPPORTED)?;
                Ok(Expr {
                    value: Term::Int(Box::new(Row::number(i))),
                    lean: format!("({i} : Int)"),
                })
            }
            _ => self.symbols.get(tok).cloned().ok_or(UNSUPPORTED),
        }
    }

    fn bind(&mut self, ts: &mut Tokens<'_>, declare: bool) -> Result<()> {
        let name = ts.next()?;
        let suffix = name
            .strip_prefix('v')
            .or_else(|| name.strip_prefix("bad"))
            .ok_or(UNSUPPORTED)?;
        if suffix.is_empty()
            || !suffix.bytes().all(|b| b.is_ascii_digit())
            || self.symbols.contains_key(name)
        {
            return Err(UNSUPPORTED);
        }
        if !declare {
            ts.expect("(")?;
            ts.expect(")")?;
        }
        let sort = ts.next()?;
        let expr = if declare {
            let arg = format!("u{}", self.vars);
            self.goal.inputs.push(self.vars);
            let r = self.variable()?;
            match sort {
                "Int" => Expr {
                    value: Term::Int(Box::new(r)),
                    lean: arg,
                },
                // The predicate u <= 0 is a surjection from Int onto Bool.
                "Bool" => Expr {
                    value: Term::Bool(self.le(r)),
                    lean: format!("({arg} ≤ 0)"),
                },
                _ => return Err(UNSUPPORTED),
            }
        } else {
            self.expr(ts, 0)?
        };
        let ty = match (&expr.value, sort) {
            (Term::Bool(_), "Bool") => "Prop",
            (Term::Int(_), "Int") => "Int",
            _ => return Err(UNSUPPORTED),
        };
        writeln!(
            self.goal.bindings,
            "    let _{name} : {ty} := {}",
            expr.lean
        )
        .unwrap();
        self.symbols.insert(
            name.into(),
            Expr {
                value: expr.value,
                lean: format!("_{name}"),
            },
        );
        Ok(())
    }

    fn branches(&self) -> Result<Vec<Branch>> {
        // Expand conjunctions in place, fork at each disjunction. The SSA DAG
        // may reference an earlier condition many times with either polarity.
        let mut work = vec![(
            self.assertions
                .iter()
                .map(|&i| (i, true))
                .collect::<Vec<_>>(),
            BTreeSet::new(),
            vec![],
        )];
        let mut done = vec![];
        let mut budget = 32768usize;
        while let Some((mut stack, mut seen, mut branch)) = work.pop() {
            while let Some((i, positive)) = stack.pop() {
                budget = budget.checked_sub(1).ok_or(LIMIT)?;
                // Identical DAG nodes of opposite polarity make this case
                // false, regardless of later choices. Encode false as 1 ≤ 0.
                if seen.contains(&(i, !positive)) {
                    branch.push(Row::number(1));
                    break;
                }
                if !seen.insert((i, positive)) {
                    continue;
                }
                let node = &self.nodes[i];
                match node {
                    Node::Le(row) => {
                        let row = if positive {
                            **row
                        } else {
                            Row::number(1).add(-1, row)?
                        };
                        if !row.scalar() || row.constant > 0 {
                            branch.push(row);
                        }
                        if branch.len() > 128 {
                            return Err(LIMIT);
                        }
                    }
                    Node::Not(a) => stack.push((*a, !positive)),
                    Node::And(a, b) | Node::Or(a, b) => {
                        if matches!(node, Node::Or(..)) == positive {
                            if work.len() + done.len() >= 127 {
                                return Err(LIMIT);
                            }
                            let mut fork = stack.clone();
                            fork.push((*b, positive));
                            work.push((fork, seen.clone(), branch.clone()));
                        } else {
                            stack.push((*b, positive));
                        }
                        stack.push((*a, positive));
                    }
                }
            }
            done.push(branch);
        }
        Ok(done)
    }
}

struct Tokens<'a>(&'a [&'a str]);
impl<'a> Tokens<'a> {
    fn next(&mut self) -> Result<&'a str> {
        let (x, rest) = self.0.split_first().ok_or(UNSUPPORTED)?;
        self.0 = rest;
        Ok(x)
    }
    fn expect(&mut self, token: &str) -> Result<()> {
        if self.next()? != token {
            return Err(UNSUPPORTED);
        }
        Ok(())
    }
}

pub fn lower(script: &str) -> Result<Query> {
    if script.len() > 131072 {
        return Err(LIMIT);
    }
    let spaced = script.replace('(', " ( ").replace(')', " ) ");
    let tokens = spaced.split_ascii_whitespace().collect::<Vec<_>>();
    let mut ts = Tokens(&tokens);
    let mut f = Formula::default();
    loop {
        ts.expect("(")?;
        match ts.next()? {
            "declare-const" => f.bind(&mut ts, true)?,
            "define-fun" => f.bind(&mut ts, false)?,
            "assert" => {
                let expr = f.expr(&mut ts, 0)?;
                f.assertions.push(expr.bool()?);
                f.goal.assertions.push(expr.lean);
            }
            "check-sat" => {
                ts.expect(")")?;
                if !ts.0.is_empty() || f.goal.assertions.is_empty() {
                    return Err(UNSUPPORTED);
                }
                break;
            }
            _ => return Err(UNSUPPORTED),
        }
        ts.expect(")")?;
    }
    Ok(Query {
        branches: f.branches()?,
        vars: f.vars,
        goal: f.goal,
    })
}
