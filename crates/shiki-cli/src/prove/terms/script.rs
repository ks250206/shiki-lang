//! A typed reading of a regenerated SMT-LIB query (ADR 0095). Only the
//! commands emitted by `vc::generate` are accepted; anything else rejects
//! the query, so callers can never act on a script they do not understand.
use super::sexp::{Arena, Id, Node, Result};
use std::collections::{HashMap, HashSet};

const UNSUPPORTED: &str = "unsupported SMT-LIB command";
const MALFORMED: &str = "malformed SMT-LIB query";

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Sort {
    Int,
    Bool,
    Array(Box<Sort>, Box<Sort>),
    Data(usize),
    /// A sort without a Lean or arithmetic reading, such as floating point.
    Other(String),
}

pub struct Field {
    pub selector: Id,
    pub sort: Sort,
}

pub struct Constructor {
    pub name: Id,
    pub fields: Vec<Field>,
}

pub struct Datatype {
    pub name: Id,
    pub constructors: Vec<Constructor>,
}

#[derive(Clone)]
pub enum Symbol {
    Const(Sort),
    Fun(Sort),
    Macro(Vec<(Id, Sort)>, Sort, Id),
    Recursive(Sort),
    Constructor(usize, usize),
    Selector(usize, usize, usize),
}

/// A recursive function: name, parameters, result sort and body.
pub type RecursiveFun = (Id, Vec<(Id, Sort)>, Sort, Id);

pub enum Command {
    DeclareConst(Id, Sort),
    DeclareFun(Id, Vec<Sort>, Sort),
    DefineFun(Id, Vec<(Id, Sort)>, Sort, Id),
    /// Mutually recursive functions with their bodies, in order.
    DefineFunsRec(Vec<RecursiveFun>),
    Datatype,
    Assert(Id),
}

pub struct Script {
    pub arena: Arena,
    pub commands: Vec<Command>,
    pub datatypes: Vec<Datatype>,
    pub symbols: HashMap<Id, Symbol>,
}

impl Script {
    pub fn parse(text: &str) -> Result<Self> {
        let mut s = Script {
            arena: Arena::default(),
            commands: vec![],
            datatypes: vec![],
            symbols: HashMap::new(),
        };
        let top = s.arena.parse(text)?;
        let mut done = false;
        let mut strip = HashMap::new();
        for cmd in top {
            if done {
                return Err(UNSUPPORTED);
            }
            let (head, args) = s.arena.call(cmd).ok_or(MALFORMED)?;
            let (head, args) = (head.to_owned(), args.to_vec());
            match (head.as_str(), &args[..]) {
                ("declare-const", [name, sort]) => {
                    let sort = s.sort(*sort)?;
                    s.declare(*name, Symbol::Const(sort.clone()))?;
                    s.commands.push(Command::DeclareConst(*name, sort));
                }
                ("declare-fun", [name, params, result]) => {
                    let params = s
                        .arena
                        .items(*params)
                        .ok_or(MALFORMED)?
                        .to_vec()
                        .into_iter()
                        .map(|p| s.sort(p))
                        .collect::<Result<Vec<_>>>()?;
                    let result = s.sort(*result)?;
                    let symbol = if params.is_empty() {
                        Symbol::Const(result.clone())
                    } else {
                        Symbol::Fun(result.clone())
                    };
                    s.declare(*name, symbol)?;
                    s.commands.push(Command::DeclareFun(*name, params, result));
                }
                ("define-fun", [name, params, result, body]) => {
                    let params = s.params(*params)?;
                    let result = s.sort(*result)?;
                    let body = s.arena.strip(*body, &mut strip)?;
                    s.declare(*name, Symbol::Macro(params.clone(), result.clone(), body))?;
                    s.commands
                        .push(Command::DefineFun(*name, params, result, body));
                }
                ("define-funs-rec", [decls, bodies]) => {
                    let decls = s.arena.items(*decls).ok_or(MALFORMED)?.to_vec();
                    let bodies = s.arena.items(*bodies).ok_or(MALFORMED)?.to_vec();
                    if decls.len() != bodies.len() || decls.is_empty() {
                        return Err(MALFORMED);
                    }
                    let mut funs = vec![];
                    for d in &decls {
                        let [name, params, result] = s.arena.items(*d).ok_or(MALFORMED)?[..] else {
                            return Err(MALFORMED);
                        };
                        let params = s.params(params)?;
                        let result = s.sort(result)?;
                        s.declare(name, Symbol::Recursive(result.clone()))?;
                        funs.push((name, params, result));
                    }
                    let mut all = vec![];
                    for ((name, params, result), body) in funs.into_iter().zip(bodies) {
                        let body = s.arena.strip(body, &mut strip)?;
                        all.push((name, params, result, body));
                    }
                    s.commands.push(Command::DefineFunsRec(all));
                }
                ("declare-datatype", [name, ctors]) => {
                    s.datatype(*name, *ctors)?;
                    s.commands.push(Command::Datatype);
                }
                ("assert", [formula]) => {
                    let f = s.arena.strip(*formula, &mut strip)?;
                    s.commands.push(Command::Assert(f));
                }
                ("check-sat", []) => done = true,
                _ => return Err(UNSUPPORTED),
            }
        }
        if !done {
            return Err(MALFORMED);
        }
        Ok(s)
    }

    fn declare(&mut self, name: Id, symbol: Symbol) -> Result<()> {
        let text = self.arena.text(name).ok_or(MALFORMED)?;
        if !valid_symbol(text) || self.symbols.insert(name, symbol).is_some() {
            return Err(MALFORMED);
        }
        Ok(())
    }

    fn params(&mut self, id: Id) -> Result<Vec<(Id, Sort)>> {
        let items = self.arena.items(id).ok_or(MALFORMED)?.to_vec();
        let mut out = vec![];
        for p in items {
            let [name, sort] = self.arena.items(p).ok_or(MALFORMED)?[..] else {
                return Err(MALFORMED);
            };
            if !self.arena.text(name).is_some_and(valid_symbol) {
                return Err(MALFORMED);
            }
            out.push((name, self.sort(sort)?));
        }
        Ok(out)
    }

    fn datatype(&mut self, name: Id, ctors: Id) -> Result<usize> {
        let index = self.datatypes.len();
        // Register the name first: constructors may refer to it directly.
        self.datatypes.push(Datatype {
            name,
            constructors: vec![],
        });
        let text = self.arena.text(name).ok_or(MALFORMED)?;
        if !valid_symbol(text) {
            return Err(MALFORMED);
        }
        let mut constructors = vec![];
        for (ci, c) in self
            .arena
            .items(ctors)
            .ok_or(MALFORMED)?
            .to_vec()
            .into_iter()
            .enumerate()
        {
            let items = self.arena.items(c).ok_or(MALFORMED)?.to_vec();
            let (&cname, fields) = items.split_first().ok_or(MALFORMED)?;
            self.declare(cname, Symbol::Constructor(index, ci))?;
            let mut fs = vec![];
            for (fi, f) in fields.iter().enumerate() {
                let [sel, sort] = self.arena.items(*f).ok_or(MALFORMED)?[..] else {
                    return Err(MALFORMED);
                };
                let sort = self.sort(sort)?;
                self.declare(sel, Symbol::Selector(index, ci, fi))?;
                fs.push(Field {
                    selector: sel,
                    sort,
                });
            }
            constructors.push(Constructor {
                name: cname,
                fields: fs,
            });
        }
        if constructors.is_empty() {
            return Err(MALFORMED);
        }
        self.datatypes[index].constructors = constructors;
        Ok(index)
    }

    pub fn sort(&self, id: Id) -> Result<Sort> {
        match self.arena.node(id) {
            Node::Atom(a) => Ok(match &**a {
                "Int" => Sort::Int,
                "Bool" => Sort::Bool,
                other => match self.datatypes.iter().position(|d| d.name == id) {
                    Some(i) => Sort::Data(i),
                    None => Sort::Other(other.to_owned()),
                },
            }),
            Node::List(items) => match &items[..] {
                [head, a, b] if self.arena.text(*head) == Some("Array") => Ok(Sort::Array(
                    Box::new(self.sort(*a)?),
                    Box::new(self.sort(*b)?),
                )),
                _ => Ok(Sort::Other(self.arena.render(id))),
            },
        }
    }

    pub fn datatype_of_constructor(&self, name: Id) -> Option<(usize, usize)> {
        match self.symbols.get(&name) {
            Some(Symbol::Constructor(d, c)) => Some((*d, *c)),
            _ => None,
        }
    }

    /// A tester `(_ is c)` names constructor `c`.
    pub fn tester(&self, head: Id) -> Option<(usize, usize)> {
        match self.arena.items(head)? {
            [u, is, c]
                if self.arena.text(*u) == Some("_") && self.arena.text(*is) == Some("is") =>
            {
                self.datatype_of_constructor(*c)
            }
            _ => None,
        }
    }

    /// Inline every `define-fun` macro, as Z3 does before it reports an
    /// assertion. Bound variables shadow macros of the same name.
    pub fn expand(&mut self, id: Id, memo: &mut HashMap<Id, Id>) -> Result<Id> {
        self.expand_in(id, memo, &HashSet::new())
    }

    fn expand_in(
        &mut self,
        id: Id,
        memo: &mut HashMap<Id, Id>,
        shadow: &HashSet<Id>,
    ) -> Result<Id> {
        if shadow.is_empty()
            && let Some(&r) = memo.get(&id)
        {
            return Ok(r);
        }
        let result = match self.arena.node(id).clone() {
            Node::Atom(_) => match self.symbols.get(&id) {
                Some(Symbol::Macro(params, _, body))
                    if params.is_empty() && !shadow.contains(&id) =>
                {
                    let body = *body;
                    self.expand_in(body, memo, &HashSet::new())?
                }
                _ => id,
            },
            Node::List(items) => {
                let Some(&head) = items.first() else {
                    return Err(MALFORMED);
                };
                let binder = self.arena.text(head);
                if matches!(binder, Some("forall" | "exists" | "lambda")) && items.len() == 3 {
                    let mut inner = shadow.clone();
                    inner.extend(self.arena.binders(items[1])?);
                    let body = self.expand_in(items[2], memo, &inner)?;
                    self.arena.list(vec![items[0], items[1], body])?
                } else {
                    let mut args = vec![];
                    for x in &items[1..] {
                        args.push(self.expand_in(*x, memo, shadow)?);
                    }
                    match self.symbols.get(&head).cloned() {
                        Some(Symbol::Macro(params, _, body))
                            if !shadow.contains(&head) && params.len() == args.len() =>
                        {
                            let body = self.expand_in(body, memo, &HashSet::new())?;
                            let map = params.iter().map(|(p, _)| *p).zip(args).collect();
                            self.arena.substitute(body, &map)?
                        }
                        _ => {
                            let head = self.expand_in(head, memo, shadow)?;
                            let mut all = vec![head];
                            all.extend(args);
                            self.arena.list(all)?
                        }
                    }
                }
            }
        };
        if shadow.is_empty() {
            memo.insert(id, result);
        }
        Ok(result)
    }
}

/// Generated identifiers only: no quoting, no keywords, bounded length.
pub fn valid_symbol(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
        && !text.as_bytes()[0].is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_generated_queries_and_expands_macros() {
        let mut s = Script::parse(
            "(declare-datatype D0 ((c0_0)(c0_1 (s0_1_0 Int) (s0_1_1 D0))))\n\
             (define-fun valid0 ((x D0)) Bool ((_ is c0_1) x))\n\
             (declare-const v0 D0)\n(define-fun v1 () Bool (valid0 v0))\n\
             (assert (forall ((v1 Int)) (> v1 0)))\n(assert v1)\n(check-sat)\n",
        )
        .unwrap();
        assert_eq!(s.datatypes.len(), 1);
        let Command::Assert(a) = s.commands[4] else {
            panic!()
        };
        let Command::Assert(b) = s.commands[5] else {
            panic!()
        };
        let mut memo = HashMap::new();
        let a = s.expand(a, &mut memo).unwrap();
        let b = s.expand(b, &mut memo).unwrap();
        assert_eq!(s.arena.render(a), "(forall ((v1 Int)) (> v1 0))");
        assert_eq!(s.arena.render(b), "((_ is c0_1) v0)");
        assert!(Script::parse("(assert true)").is_err());
        assert!(Script::parse("(push 1)\n(check-sat)").is_err());
        assert!(Script::parse("(declare-const |x y| Int)\n(check-sat)").is_err());
    }
}
