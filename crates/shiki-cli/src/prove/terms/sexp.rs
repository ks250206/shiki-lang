//! Hash-consed S-expressions shared by the proof-tree checker and the
//! general Lean export (ADR 0095). Structurally equal expressions receive
//! the same identifier, so syntactic equality is an integer comparison.
use std::{collections::HashMap, rc::Rc};

pub type Id = u32;
pub type Result<T> = std::result::Result<T, &'static str>;

const MALFORMED: &str = "malformed S-expression";
const TOO_LARGE: &str = "S-expression limit exceeded";
/// Every list, atom and binding counts against this budget.
const MAX_NODES: usize = 8 * 1024 * 1024;
/// Nesting depth of recursive traversals (the parser admits 65,536).
const MAX_DEPTH: usize = 1 << 16;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Node {
    Atom(Rc<str>),
    List(Rc<[Id]>),
}

#[derive(Default)]
pub struct Arena {
    nodes: Vec<Node>,
    index: HashMap<Node, Id>,
    /// The last fresh symbol issued.
    counter: usize,
}

impl Arena {
    pub fn intern(&mut self, node: Node) -> Result<Id> {
        if let Some(&id) = self.index.get(&node) {
            return Ok(id);
        }
        if self.nodes.len() >= MAX_NODES {
            return Err(TOO_LARGE);
        }
        let id = self.nodes.len() as Id;
        self.nodes.push(node.clone());
        self.index.insert(node, id);
        Ok(id)
    }

    pub fn atom(&mut self, text: &str) -> Result<Id> {
        self.intern(Node::Atom(text.into()))
    }

    pub fn list(&mut self, items: Vec<Id>) -> Result<Id> {
        self.intern(Node::List(items.into()))
    }

    pub fn app(&mut self, head: &str, args: &[Id]) -> Result<Id> {
        let mut items = vec![self.atom(head)?];
        items.extend_from_slice(args);
        self.list(items)
    }

    pub fn node(&self, id: Id) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn text(&self, id: Id) -> Option<&str> {
        match self.node(id) {
            Node::Atom(a) => Some(a),
            Node::List(_) => None,
        }
    }

    pub fn items(&self, id: Id) -> Option<&[Id]> {
        match self.node(id) {
            Node::List(items) => Some(items),
            Node::Atom(_) => None,
        }
    }

    /// The head symbol and the arguments of an application `(f a b)`.
    pub fn call(&self, id: Id) -> Option<(&str, &[Id])> {
        let items = self.items(id)?;
        let (head, args) = items.split_first()?;
        Some((self.text(*head)?, args))
    }

    pub fn is(&self, id: Id, head: &str) -> bool {
        self.call(id).is_some_and(|(h, _)| h == head)
    }

    /// A nonnegative decimal literal.
    pub fn numeral(&self, id: Id) -> Option<i128> {
        let text = self.text(id)?;
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    }

    pub fn render(&self, id: Id) -> String {
        let mut out = String::new();
        self.write(id, &mut out);
        out
    }

    fn write(&self, id: Id, out: &mut String) {
        match self.node(id) {
            Node::Atom(a) => out.push_str(a),
            Node::List(items) => {
                out.push('(');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    self.write(*item, out);
                }
                out.push(')');
            }
        }
    }

    /// Parse every top-level expression of `text`. Comments start with `;`.
    pub fn parse(&mut self, text: &str) -> Result<Vec<Id>> {
        let mut stack: Vec<Vec<Id>> = vec![vec![]];
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => {
                    if stack.len() > 1 << 16 {
                        return Err(TOO_LARGE);
                    }
                    stack.push(vec![]);
                    i += 1;
                }
                b')' => {
                    if stack.len() < 2 {
                        return Err(MALFORMED);
                    }
                    let items = stack.pop().unwrap();
                    let id = self.list(items)?;
                    stack.last_mut().unwrap().push(id);
                    i += 1;
                }
                b';' => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b if b.is_ascii_whitespace() => i += 1,
                b'|' | b'"' => {
                    let quote = bytes[i];
                    let start = i;
                    i += 1;
                    while i < bytes.len() && bytes[i] != quote {
                        i += 1;
                    }
                    if i >= bytes.len() {
                        return Err(MALFORMED);
                    }
                    i += 1;
                    let id = self.atom(&text[start..i])?;
                    stack.last_mut().unwrap().push(id);
                }
                _ => {
                    let start = i;
                    while i < bytes.len()
                        && !bytes[i].is_ascii_whitespace()
                        && !matches!(bytes[i], b'(' | b')' | b';' | b'|' | b'"')
                    {
                        i += 1;
                    }
                    let id = self.atom(&text[start..i])?;
                    stack.last_mut().unwrap().push(id);
                }
            }
        }
        if stack.len() != 1 {
            return Err(MALFORMED);
        }
        Ok(stack.pop().unwrap())
    }

    /// Capture-avoiding simultaneous substitution of free occurrences of
    /// symbols. Binders of `forall`, `exists`, `lambda` and `let` shadow the
    /// substitution; a binder that would capture a free symbol of a
    /// replacement is renamed to a fresh symbol first.
    pub fn substitute(&mut self, id: Id, map: &HashMap<Id, Id>) -> Result<Id> {
        if map.is_empty() {
            return Ok(id);
        }
        let mut memo = HashMap::new();
        self.subst(id, map, &mut memo, 0)
    }

    fn subst(
        &mut self,
        id: Id,
        map: &HashMap<Id, Id>,
        memo: &mut HashMap<Id, Id>,
        depth: usize,
    ) -> Result<Id> {
        if let Some(&r) = memo.get(&id) {
            return Ok(r);
        }
        if depth > MAX_DEPTH {
            return Err(TOO_LARGE);
        }
        let result = match self.node(id).clone() {
            Node::Atom(_) => map.get(&id).copied().unwrap_or(id),
            Node::List(items) => {
                let binder = items.first().and_then(|h| self.text(*h));
                let quantifier = matches!(binder, Some("forall" | "exists" | "lambda"));
                if (quantifier || binder == Some("let")) && items.len() == 3 {
                    // (name sort) for quantifiers, (name value) for `let`.
                    let pairs = self.items(items[1]).ok_or(MALFORMED)?.to_vec();
                    let mut names = vec![];
                    let mut seconds = vec![];
                    for p in pairs {
                        let [name, second] = self.items(p).ok_or(MALFORMED)?[..] else {
                            return Err(MALFORMED);
                        };
                        if self.text(name).is_none() {
                            return Err(MALFORMED);
                        }
                        names.push(name);
                        // Parallel `let`: values are outside the binding.
                        seconds.push(if quantifier {
                            second
                        } else {
                            self.subst(second, map, memo, depth + 1)?
                        });
                    }
                    let mut inner: HashMap<Id, Id> = map
                        .iter()
                        .filter(|(k, _)| !names.contains(k))
                        .map(|(k, v)| (*k, *v))
                        .collect();
                    inner.retain(|k, _| self.free_in(items[2], *k));
                    let mut renamed = names.clone();
                    if !inner.is_empty() {
                        let values: Vec<Id> = inner.values().copied().collect();
                        for (n, name) in names.iter().enumerate() {
                            if values.iter().any(|v| self.free_in(*v, *name)) {
                                let fresh = self.fresh()?;
                                renamed[n] = fresh;
                                inner.insert(*name, fresh);
                            }
                        }
                    }
                    let body = if inner.is_empty() {
                        items[2]
                    } else {
                        let mut memo = HashMap::new();
                        self.subst(items[2], &inner, &mut memo, depth + 1)?
                    };
                    let mut pairs = vec![];
                    for (name, second) in renamed.into_iter().zip(seconds) {
                        pairs.push(self.list(vec![name, second])?);
                    }
                    let pairs = self.list(pairs)?;
                    self.list(vec![items[0], pairs, body])?
                } else {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items.iter() {
                        out.push(self.subst(*item, map, memo, depth + 1)?);
                    }
                    self.list(out)?
                }
            }
        };
        memo.insert(id, result);
        Ok(result)
    }

    /// A symbol that occurs nowhere in the arena.
    fn fresh(&mut self) -> Result<Id> {
        loop {
            self.counter += 1;
            let node = Node::Atom(format!("%{}", self.counter).into());
            if !self.index.contains_key(&node) {
                return self.intern(node);
            }
        }
    }

    /// Whether the symbol `name` occurs free in `id`, outside every binder
    /// of `forall`, `exists`, `lambda` and `let` that binds it.
    pub fn free_in(&self, id: Id, name: Id) -> bool {
        let mut memo = HashMap::new();
        self.free(id, name, &mut memo, 0)
    }

    fn free(&self, id: Id, name: Id, memo: &mut HashMap<Id, bool>, depth: usize) -> bool {
        if id == name {
            return true;
        }
        if let Some(&r) = memo.get(&id) {
            return r;
        }
        // Too deep to decide: answer conservatively that it occurs.
        if depth > MAX_DEPTH {
            return true;
        }
        let r = match self.node(id) {
            Node::Atom(_) => false,
            Node::List(items) => {
                let items = items.clone();
                let binder = items.first().and_then(|h| self.text(*h));
                let quantifier = matches!(binder, Some("forall" | "exists" | "lambda"));
                if (quantifier || binder == Some("let")) && items.len() == 3 {
                    let pairs = self.items(items[1]).unwrap_or(&[]).to_vec();
                    let mut bound = false;
                    let mut in_values = false;
                    for p in pairs {
                        match self.items(p) {
                            Some([n, second]) => {
                                bound |= *n == name;
                                if !quantifier {
                                    in_values |= self.free(*second, name, memo, depth + 1);
                                }
                            }
                            // Malformed binders: conservatively free.
                            _ => in_values = true,
                        }
                    }
                    in_values || (!bound && self.free(items[2], name, memo, depth + 1))
                } else {
                    items.iter().any(|x| self.free(*x, name, memo, depth + 1))
                }
            }
        };
        memo.insert(id, r);
        r
    }

    /// The bound symbols of a binder list `((x Int) (y Bool))`.
    pub fn binders(&self, id: Id) -> Result<Vec<Id>> {
        self.items(id)
            .ok_or(MALFORMED)?
            .iter()
            .map(|b| match self.items(*b) {
                Some([name, _sort]) if self.text(*name).is_some() => Ok(*name),
                _ => Err(MALFORMED),
            })
            .collect()
    }

    /// Remove `(! term :attribute value ...)` annotations everywhere. Trigger
    /// patterns and names do not change the meaning of a term.
    pub fn strip(&mut self, id: Id, memo: &mut HashMap<Id, Id>) -> Result<Id> {
        self.strip_at(id, memo, 0)
    }

    fn strip_at(&mut self, id: Id, memo: &mut HashMap<Id, Id>, depth: usize) -> Result<Id> {
        if let Some(&r) = memo.get(&id) {
            return Ok(r);
        }
        if depth > MAX_DEPTH {
            return Err(TOO_LARGE);
        }
        let result = match self.node(id).clone() {
            Node::Atom(_) => id,
            Node::List(items) => {
                if items.len() >= 2 && self.text(items[0]) == Some("!") {
                    self.strip_at(items[1], memo, depth + 1)?
                } else {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items.iter() {
                        out.push(self.strip_at(*item, memo, depth + 1)?);
                    }
                    self.list(out)?
                }
            }
        };
        memo.insert(id, result);
        Ok(result)
    }

    /// Whether the symbol `name` occurs anywhere in `id`.
    pub fn mentions(&self, id: Id, name: Id) -> bool {
        let mut stack = vec![id];
        let mut seen = std::collections::HashSet::new();
        while let Some(x) = stack.pop() {
            if x == name {
                return true;
            }
            if !seen.insert(x) {
                continue;
            }
            if let Some(items) = self.items(x) {
                stack.extend_from_slice(items);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_consing_and_rendering() {
        let mut a = Arena::default();
        let xs = a
            .parse("(f x (g 1)) |a b| (f x (g 1)) ; comment\n")
            .unwrap();
        assert_eq!(xs.len(), 3);
        assert_eq!(xs[0], xs[2]);
        assert_eq!(a.render(xs[0]), "(f x (g 1))");
        assert_eq!(a.render(xs[1]), "|a b|");
        assert!(a.parse("(f").is_err());
        assert!(a.parse(")").is_err());
    }

    #[test]
    fn substitution_respects_binders() {
        let mut a = Arena::default();
        let t = a.parse("(and x (forall ((x Int)) (> x y)))").unwrap()[0];
        let x = a.atom("x").unwrap();
        let y = a.atom("y").unwrap();
        let five = a.atom("5").unwrap();
        let map = HashMap::from([(x, five), (y, five)]);
        let r = a.substitute(t, &map).unwrap();
        assert_eq!(a.render(r), "(and 5 (forall ((x Int)) (> x 5)))");
    }

    #[test]
    fn substitution_avoids_capture() {
        let mut a = Arena::default();
        // x := v0 under a binder of v0 must not capture the free v0.
        let t = a.parse("(exists ((v0 Int)) (not (= x v0)))").unwrap()[0];
        let x = a.atom("x").unwrap();
        let v0 = a.atom("v0").unwrap();
        let r = a.substitute(t, &HashMap::from([(x, v0)])).unwrap();
        let (_, [bs, body]) = a.call(r).unwrap() else {
            panic!()
        };
        let fresh = a.binders(*bs).unwrap()[0];
        assert_ne!(fresh, v0);
        assert!(a.free_in(r, v0));
        assert!(!a.free_in(r, fresh));
        assert_eq!(a.render(*body), format!("(not (= v0 {}))", a.render(fresh)));
        // The same for `let`, whose values stay outside the binding.
        let t = a.parse("(let ((v0 x)) (+ x v0))").unwrap()[0];
        let r = a.substitute(t, &HashMap::from([(x, v0)])).unwrap();
        let rendered = a.render(r);
        assert!(rendered.starts_with("(let ((%"), "{rendered}");
        assert!(rendered.contains(" v0)) (+ v0 %"), "{rendered}");
        // Without capture, nothing is renamed.
        let t = a.parse("(forall ((y Int)) (= x y))").unwrap()[0];
        let five = a.atom("5").unwrap();
        let r = a.substitute(t, &HashMap::from([(x, five)])).unwrap();
        assert_eq!(a.render(r), "(forall ((y Int)) (= 5 y))");
    }

    #[test]
    fn free_occurrences_respect_binders() {
        let mut a = Arena::default();
        let t = a
            .parse("(and (forall ((x Int)) (p x)) (let ((y x)) y))")
            .unwrap()[0];
        let x = a.atom("x").unwrap();
        let y = a.atom("y").unwrap();
        assert!(a.free_in(t, x));
        assert!(!a.free_in(t, y));
        let u = a.parse("(forall ((x Int)) (p x))").unwrap()[0];
        assert!(!a.free_in(u, x));
    }
}
