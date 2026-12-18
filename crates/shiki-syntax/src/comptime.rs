//! Closed expression templates. Both expansion and evaluation consume a
//! validated tree with lexical slots. No host callback or general evaluator
//! is available here, even when compiling a program with host privileges.
use super::*;
use std::{collections::HashMap, sync::Arc};

/// The application includes the ! and arguments. The signature's name and
/// types retain their original file and byte ranges, even after linking.
#[derive(Debug)]
pub struct MacroExpansion {
    pub call: Span,
    /// Qualified name only. Arguments have their own definition targets.
    pub reference: Span,
    pub definition: Arc<Prototype>,
}

#[derive(Default)]
pub(super) struct Context {
    macros: HashMap<String, Template>,
    imports: HashMap<String, (Library, bool)>,
    generated: usize,
    pub expansions: Vec<MacroExpansion>,
    /// This module's evaluated constants and their visibility.
    pub consts: HashMap<String, (Visibility, Constant)>,
    /// This module's traits with associated functions (see [`Library`]).
    pub(super) static_traits: std::collections::HashSet<String>,
    /// Constants and traits with associated functions that this module
    /// re-exports with `pub import` (ADR 0167), under their own names.
    reexported_consts: HashMap<String, (Visibility, Constant)>,
    reexported_traits: std::collections::HashSet<String>,
}

// Keep the validated slot tree in the defining module. Import aliases
// share it, without copying templates or re-exporting transitive imports.
#[derive(Clone)]
pub(super) struct Library(
    Arc<HashMap<String, Template>>,
    Arc<HashMap<String, (Visibility, Constant)>>,
    /// Traits whose bounds need a witness: they declare (or inherit) an
    /// associated function such as `fn zero() -> Self` (#215).
    Arc<std::collections::HashSet<String>>,
);

impl Library {
    /// Whether the module exports constant `name` to an importer in `same_package`.
    pub(super) fn exports_const(&self, name: &str, same_package: bool) -> bool {
        self.1
            .get(name)
            .is_some_and(|(vis, _)| vis.visible_to(same_package))
    }
    /// The visibility of constant `name`, if declared in this module.
    pub(super) fn const_visibility(&self, name: &str) -> Option<Visibility> {
        self.1.get(name).map(|(vis, _)| *vis)
    }
    /// The visibility of macro `name`, if declared in this module (#248).
    pub(super) fn macro_visibility(&self, name: &str) -> Option<Visibility> {
        self.0.get(name).map(|t| t.visibility)
    }
}

struct Template {
    signature: Arc<Prototype>,
    visibility: Visibility,
    body: Tree,
    size: usize,
}

const MAX_NODES: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_GENERATED: usize = 65536;
const MAX_ARRAY: usize = 1024;
const MAX_BYTES: usize = 65536;
const MAX_STEPS: usize = 16384;
const MAX_WORK: usize = 4 * 1024 * 1024;

// A block may start with little stack left in the enclosing Pratt parser.
// Reserve space for the entire bounded traversal, including tree drops.
fn with_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(1024 * 1024, 2 * 1024 * 1024, f)
}

fn unsupported(span: Span, message: &str) -> Diagnostic {
    Diagnostic::new("SHK-C001", span, message)
}

fn limit(span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-C002",
        span,
        "compile-time size, depth or evaluation limit exceeded",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Element {
    Int,
    Bool,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    Scalar(Element),
    Array(Option<Element>),
    Unit,
}

const INT: Tag = Tag::Scalar(Element::Int);
const BOOL: Tag = Tag::Scalar(Element::Bool);
const TEXT: Tag = Tag::Scalar(Element::Text);

impl Tag {
    fn read(ty: &Type, span: Span, extended: bool) -> Fallible<Self> {
        if let Type::Named(name, args) = ty {
            match (name.text.as_str(), args.as_slice()) {
                ("Int" | "I64", []) => return Ok(INT),
                ("Bool", []) => return Ok(BOOL),
                ("String", []) if extended => return Ok(TEXT),
                ("Array", [arg]) if extended => {
                    let inner = Self::read(arg, span, true)?;
                    return Ok(Self::Array(Some(inner.element(span)?)));
                }
                _ => {}
            }
        }
        Err(unsupported(
            ty.span().unwrap_or(span),
            "unsupported compile-time type",
        ))
    }

    fn element(self, span: Span) -> Fallible<Element> {
        if let Self::Scalar(element) = self {
            Ok(element)
        } else {
            Err(unsupported(span, "expected a scalar array element"))
        }
    }

    fn expect(self, expected: Self, span: Span) -> Fallible<()> {
        if self == expected
            || matches!(
                (self, expected),
                (Self::Array(None), Self::Array(_)) | (Self::Array(_), Self::Array(None))
            )
        {
            return Ok(());
        }
        Err(Diagnostic::new(
            "SHK-T001",
            span,
            format!("expected {}, found {}", expected.display(), self.display()),
        ))
    }

    fn display(self) -> &'static str {
        match self {
            Self::Scalar(Element::Int) => "Int",
            Self::Scalar(Element::Bool) => "Bool",
            Self::Scalar(Element::Text) => "String",
            Self::Array(Some(Element::Int)) => "Array[Int]",
            Self::Array(Some(Element::Bool)) => "Array[Bool]",
            Self::Array(Some(Element::Text)) => "Array[String]",
            Self::Array(None) => "Array[_]",
            Self::Unit => "Unit",
        }
    }
}

// Both forms use lexical slots. Only comptime may update its own slots and
// iterate under a fuel budget. Hygienic templates remain immutable trees.
struct Tree {
    span: Span,
    ty: Tag,
    kind: Node,
}

enum Action {
    Let(Span, Tree),
    Set(usize, Tree),
    Discard(Tree),
}

enum Node {
    Literal(Literal),
    Const(Data),
    Slot(usize, Span),
    Unary(String, Box<Tree>),
    Binary(String, Box<Tree>, Box<Tree>),
    If(Box<Tree>, Box<Tree>, Box<Tree>),
    Block(Vec<Action>, Box<Tree>),
    Array(Vec<Tree>),
    Index(Box<Tree>, Box<Tree>),
    Method(String, Box<Tree>, Option<Box<Tree>>),
    While(Box<Tree>, Box<Tree>),
}

type ConstLookup<'b> = &'b mut dyn FnMut(&Name) -> Fallible<Option<Constant>>;

#[derive(Default)]
struct Validator<'a, 'b> {
    locals: Vec<(&'a str, Tag, bool)>,
    size: usize,
    extended: bool,
    consts: Option<ConstLookup<'b>>,
}

impl<'a, 'b> Validator<'a, 'b> {
    fn const_data(c: &Constant, span: Span) -> Fallible<(Tag, Data)> {
        match c {
            Constant::Literal(Literal::Int(n)) => Ok((INT, Data::Int(*n))),
            Constant::Literal(Literal::Bool(b)) => Ok((BOOL, Data::Bool(*b))),
            Constant::Literal(Literal::String(s)) => {
                if s.len() > MAX_BYTES {
                    return Err(limit(span));
                }
                Ok((TEXT, Data::Text(Arc::from(s.as_str()))))
            }
            Constant::Literal(Literal::Unit) => Ok((Tag::Unit, Data::Unit)),
            Constant::Literal(_) => Err(unsupported(
                span,
                "unsupported const type in compile-time expression (only Int, Bool, String, and 1D Arrays of them are supported)",
            )),
            Constant::Array(items) => {
                if items.len() > MAX_ARRAY {
                    return Err(limit(span));
                }
                let mut elem: Option<Element> = None;
                let mut data = Vec::with_capacity(items.len());
                for (_, item) in items.iter() {
                    let (ty, val) = Self::const_data(item, span)?;
                    let e = ty.element(span)?;
                    if let Some(prev) = elem
                        && prev != e
                    {
                        return Err(unsupported(
                            span,
                            "mixed element types in compile-time const array",
                        ));
                    }
                    elem = Some(e);
                    data.push(val);
                }
                Ok((Tag::Array(elem), Data::Array(data.into())))
            }
        }
    }

    fn lookup(&self, name: &Name) -> Fallible<usize> {
        self.locals
            .iter()
            .rposition(|(n, _, _)| *n == name.text && *n != "_")
            .ok_or_else(|| unsupported(name.span, "free variable in compile-time expression"))
    }

    fn unit(&self, span: Span) -> Tree {
        Tree {
            span,
            ty: Tag::Unit,
            kind: Node::Literal(Literal::Unit),
        }
    }

    fn action(&mut self, stmt: &'a Statement, span: Span, depth: usize) -> Fallible<Action> {
        match stmt {
            Statement::Let {
                mutable,
                local: _,
                name,
                annotation,
                value,
            } if !mutable || self.extended => {
                let mut value = self.check(value, depth)?;
                if let Some(t) = annotation {
                    let ty = Tag::read(t, name.span, self.extended)?;
                    value.ty.expect(ty, value.span)?;
                    value.ty = ty;
                }
                if *mutable && value.ty == Tag::Array(None) {
                    return Err(unsupported(
                        name.span,
                        "an empty mutable array requires an element type",
                    ));
                }
                self.locals.push((&name.text, value.ty, *mutable));
                Ok(Action::Let(name.span, value))
            }
            Statement::Assign(name, path, op, rhs) if path.is_empty() && self.extended => {
                let slot = self.lookup(name)?;
                let (_, ty, mutable) = self.locals[slot];
                if !mutable {
                    return Err(unsupported(
                        name.span,
                        "assignment to immutable compile-time binding",
                    ));
                }
                let mut value = self.check(rhs, depth)?;
                value.ty.expect(ty, value.span)?;
                if op != "=" {
                    if ty != TEXT || op != "+=" {
                        ty.expect(INT, name.span)?;
                    }
                    let old = Tree {
                        span: name.span,
                        ty,
                        kind: Node::Slot(slot, name.span),
                    };
                    value = Tree {
                        span: value.span,
                        ty,
                        kind: Node::Binary(op[..1].into(), Box::new(old), Box::new(value)),
                    };
                }
                Ok(Action::Set(slot, value))
            }
            Statement::Discard(e) if self.extended => Ok(Action::Discard(self.check(e, depth)?)),
            _ => Err(unsupported(span, "unsupported compile-time statement")),
        }
    }

    // Check *both* branches, including the skipped operand of && and ||.
    fn check(&mut self, expr: &'a Expr, depth: usize) -> Fallible<Tree> {
        use ExprKind::*;
        let span = expr.span;
        self.size += 1;
        if depth >= MAX_DEPTH || self.size > MAX_NODES {
            return Err(limit(span));
        }
        let (ty, kind) = match &expr.kind {
            Lit(l @ Literal::Int(_)) => (INT, Node::Literal(l.clone())),
            Lit(l @ Literal::Bool(_)) => (BOOL, Node::Literal(l.clone())),
            Lit(l @ Literal::String(s)) if self.extended => {
                if s.len() > MAX_BYTES {
                    return Err(limit(span));
                }
                (TEXT, Node::Literal(l.clone()))
            }
            Lit(Literal::Unit) if self.extended => (Tag::Unit, Node::Literal(Literal::Unit)),
            Var(name) => {
                if let Some(slot) = self
                    .locals
                    .iter()
                    .rposition(|(n, _, _)| *n == name.text && *n != "_")
                {
                    (self.locals[slot].1, Node::Slot(slot, name.span))
                } else if self.extended && matches!(name.text.as_str(), "Int.MAX" | "I64.MAX") {
                    (INT, Node::Literal(Literal::Int(i64::MAX)))
                } else if self.extended && matches!(name.text.as_str(), "Int.MIN" | "I64.MIN") {
                    (INT, Node::Literal(Literal::Int(i64::MIN)))
                } else if let Some(lookup) = self.consts.as_deref_mut()
                    && let Some(c) = lookup(name)?
                {
                    let (ty, data) = Self::const_data(&c, name.span)?;
                    (ty, Node::Const(data))
                } else {
                    let slot = self.lookup(name)?;
                    (self.locals[slot].1, Node::Slot(slot, name.span))
                }
            }
            Unary(op, arg) if matches!(op.as_str(), "!" | "-" | "~") => {
                let arg = self.check(arg, depth + 1)?;
                let ty = if op == "!" { BOOL } else { INT };
                arg.ty.expect(ty, arg.span)?;
                (ty, Node::Unary(op.clone(), Box::new(arg)))
            }
            Binary(op, left, right) => {
                let left = self.check(left, depth + 1)?;
                let right = self.check(right, depth + 1)?;
                let (operand, result) = match op.as_str() {
                    "+" if left.ty == TEXT => (TEXT, TEXT),
                    "+" | "-" | "*" | "**" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" => {
                        (INT, INT)
                    }
                    "<" | "<=" | ">" | ">=" => (INT, BOOL),
                    "==" | "!=" => (left.ty, BOOL),
                    "&&" | "||" => (BOOL, BOOL),
                    _ => return Err(unsupported(span, "unsupported compile-time operator")),
                };
                left.ty.expect(operand, left.span)?;
                right.ty.expect(operand, right.span)?;
                (
                    result,
                    Node::Binary(op.clone(), Box::new(left), Box::new(right)),
                )
            }
            If(cond, yes, no) if self.extended || no.is_some() => {
                let cond = self.check(cond, depth + 1)?;
                cond.ty.expect(BOOL, cond.span)?;
                let yes = self.check(yes, depth + 1)?;
                let no = if let Some(no) = no {
                    self.check(no, depth + 1)?
                } else {
                    self.unit(span)
                };
                no.ty.expect(yes.ty, no.span)?;
                let ty = if yes.ty == Tag::Array(None) {
                    no.ty
                } else {
                    yes.ty
                };
                (ty, Node::If(Box::new(cond), Box::new(yes), Box::new(no)))
            }
            Block(stmts, tail) if self.extended || tail.is_some() => {
                let base = self.locals.len();
                let mut actions = vec![];
                for stmt in stmts {
                    actions.push(self.action(stmt, span, depth + 1)?);
                }
                let tail = if let Some(t) = tail {
                    self.check(t, depth + 1)?
                } else {
                    self.unit(span)
                };
                self.locals.truncate(base);
                (tail.ty, Node::Block(actions, Box::new(tail)))
            }
            While(cond, spec, body)
                if self.extended && spec.invariants.is_empty() && spec.decreases.is_none() =>
            {
                let cond = self.check(cond, depth + 1)?;
                cond.ty.expect(BOOL, cond.span)?;
                let body = self.check(body, depth + 1)?;
                body.ty.expect(Tag::Unit, body.span)?;
                (Tag::Unit, Node::While(Box::new(cond), Box::new(body)))
            }
            Array(items) if self.extended => {
                if items.len() > MAX_ARRAY {
                    return Err(limit(span));
                }
                let mut elem = None;
                let mut values = vec![];
                for item in items {
                    let value = self.check(item, depth + 1)?;
                    let expected = elem.get_or_insert(value.ty.element(item.span)?);
                    value.ty.expect(Tag::Scalar(*expected), item.span)?;
                    values.push(value);
                }
                (Tag::Array(elem), Node::Array(values))
            }
            Index(base, index) if self.extended => {
                let base = self.check(base, depth + 1)?;
                let Tag::Array(Some(item)) = base.ty else {
                    return Err(unsupported(
                        base.span,
                        "expected a typed compile-time array",
                    ));
                };
                let index = self.check(index, depth + 1)?;
                index.ty.expect(INT, index.span)?;
                (
                    Tag::Scalar(item),
                    Node::Index(Box::new(base), Box::new(index)),
                )
            }
            Method(base, name, args) if self.extended && args.len() <= 1 => {
                let base = self.check(base, depth + 1)?;
                let arg = args
                    .first()
                    .map(|a| self.check(a, depth + 1).map(Box::new))
                    .transpose()?;
                let ty = match (base.ty, name.text.as_str(), &arg) {
                    (Tag::Array(_) | TEXT, "len", None) | (TEXT, "byte_len", None) => INT,
                    (Tag::Array(_) | TEXT, "is_empty", None) => BOOL,
                    (TEXT, "trim", None) => TEXT,
                    (TEXT, "starts_with" | "ends_with" | "contains", Some(arg)) => {
                        arg.ty.expect(TEXT, arg.span)?;
                        BOOL
                    }
                    (Tag::Array(_), "push", Some(arg)) => {
                        let result = Tag::Array(Some(arg.ty.element(arg.span)?));
                        base.ty.expect(result, base.span)?;
                        result
                    }
                    _ => return Err(unsupported(span, "unsupported compile-time method")),
                };
                (ty, Node::Method(name.text.clone(), Box::new(base), arg))
            }
            _ => return Err(unsupported(span, "expected a pure compile-time expression")),
        };
        Ok(Tree { span, ty, kind })
    }
}

impl Context {
    pub(super) fn library(mut self) -> Library {
        // A local declaration of the same name was already rejected.
        for (name, value) in self.reexported_consts {
            self.consts.entry(name).or_insert(value);
        }
        self.static_traits.extend(self.reexported_traits);
        Library(
            Arc::new(self.macros),
            Arc::new(self.consts),
            Arc::new(self.static_traits),
        )
    }

    pub(super) fn import(&mut self, alias: &str, library: &Library, same_package: bool) {
        self.imports
            .insert(alias.to_string(), (library.clone(), same_package));
    }

    /// `pub import geo.{LIMIT, Zero}` (ADR 0167): the module exports the
    /// constant `LIMIT` and the trait `Zero` of `library` as its own, so
    /// that a constant of a chain of re-exports still folds while parsing
    /// and a bound on the trait still takes a witness.
    /// Each re-export copies the constant, so the copy counts against the
    /// budgets of the package (ADR 0168).
    pub(super) fn reexport(&mut self, name: &Name, library: &Library) -> Fallible<()> {
        if let Some((Visibility::Public, value)) = library.1.get(&name.text) {
            crate::constant::charge_reexport(value, name.span)?;
            self.reexported_consts
                .insert(name.text.clone(), (Visibility::Public, value.clone()));
        }
        if library.2.contains(&name.text) {
            self.reexported_traits.insert(name.text.clone());
        }
        Ok(())
    }

    /// Whether the module loader resolved this import alias.
    pub fn imports(&self, alias: &str) -> bool {
        self.imports.contains_key(alias)
    }

    /// Whether `alias::Trait` names an imported trait with associated
    /// functions, whose bounds take a witness (#215).
    pub(super) fn imports_static_trait(&self, name: &str) -> bool {
        name.split_once("::")
            .and_then(|(alias, member)| self.imports.get(alias).map(|(l, _)| (l, member)))
            .is_some_and(|(library, member)| library.2.contains(member))
    }

    /// Whether `alias::NAME` names a constant of an imported module.
    pub fn imports_const(&self, name: &str) -> bool {
        name.split_once("::")
            .and_then(|(alias, member)| self.imports.get(alias).map(|(l, _)| (l, member)))
            .is_some_and(|(library, member)| library.1.contains_key(member))
    }

    /// The value of an imported constant `alias::NAME`, if it is one.
    pub fn imported_const(&self, name: &Name) -> Fallible<Option<Constant>> {
        let Some((alias, member)) = name.text.split_once("::") else {
            return Ok(None);
        };
        let Some((library, same_package)) = self.imports.get(alias) else {
            return Ok(None);
        };
        let Some((vis, value)) = library.1.get(member) else {
            return Ok(None);
        };
        if !vis.visible_to(*same_package) {
            let reason = if *vis == Visibility::Package {
                format!("const '{alias}.{member}' is package-internal (pub(pkg))")
            } else {
                format!("const '{alias}.{member}' is private; declare it with pub const")
            };
            return Err(Diagnostic::new("SHK-N004", name.span, reason));
        }
        Ok(Some(value.clone()))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.macros.contains_key(name)
    }

    pub fn define(
        &mut self,
        signature: Prototype,
        visibility: Visibility,
        body: &Expr,
    ) -> Fallible<()> {
        let name = &signature.name;
        if self.contains(&name.text) {
            return Err(Diagnostic::new("SHK-N002", name.span, "duplicate macro"));
        }
        if !signature.effects.is_empty() {
            return Err(unsupported(name.span, "a macro cannot declare effects"));
        }
        let Some(result) = &signature.result else {
            return Err(unsupported(name.span, "macro requires a result type"));
        };
        let mut validator = Validator::default();
        if signature.params.len() >= MAX_NODES {
            return Err(limit(name.span));
        }
        for (param, ty) in &signature.params {
            if validator.locals.iter().any(|(n, _, _)| *n == param.text) {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    param.span,
                    "duplicate macro parameter",
                ));
            }
            validator
                .locals
                .push((&param.text, Tag::read(ty, param.span, false)?, false));
        }
        validator.size = validator.locals.len();
        let body = with_stack(|| validator.check(body, 0))?;
        body.ty
            .expect(Tag::read(result, name.span, false)?, body.span)?;
        let size = validator.size;
        self.macros.insert(
            name.text.clone(),
            Template {
                signature: Arc::new(signature),
                visibility,
                body,
                size,
            },
        );
        Ok(())
    }

    pub fn expand(&mut self, name: Name, args: Vec<Expr>, call: Span) -> Fallible<ExprKind> {
        let template = if let Some((alias, member)) = name.text.split_once("::") {
            // `%geo.shapes` is the hidden alias of `import geo.shapes.{m}`.
            let shown = alias.strip_prefix('%').unwrap_or(alias);
            let (library, same_pkg) = self.imports.get(alias).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-I002",
                    name.span,
                    "use the module loader to expand imported macros",
                )
            })?;
            let template = library.0.get(member).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-N001",
                    name.span,
                    format!("unknown macro '{shown}.{member}!'"),
                )
            })?;
            if !template.visibility.visible_to(*same_pkg) {
                let reason = if template.visibility == Visibility::Package {
                    format!("macro '{shown}.{member}!' is package-internal (pub(pkg))")
                } else {
                    format!("macro '{shown}.{member}!' is private")
                };
                return Err(Diagnostic::new("SHK-N004", name.span, reason));
            }
            template
        } else {
            self.macros.get(&name.text).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-N001",
                    name.span,
                    "expected a previously defined macro in this file",
                )
            })?
        };
        let params = &template.signature.params;
        if params.len() != args.len() {
            return Err(Diagnostic::new(
                "SHK-T002",
                call,
                format!(
                    "expected {} macro arguments, found {}",
                    params.len(),
                    args.len()
                ),
            ));
        }
        // Charge before copying. Nested applications in a later definition
        // are charged again for their full, already expanded size at use.
        self.generated += template.size + 1;
        if self.generated > MAX_GENERATED {
            return Err(limit(call));
        }
        self.expansions.push(MacroExpansion {
            call,
            reference: name.span,
            definition: template.signature.clone(),
        });
        // Only the caller's expressions enter these initializers, once each
        // and in source order. The ordinary checker validates their types.
        let bindings = params
            .iter()
            .zip(args)
            .enumerate()
            .map(|(slot, ((param, ty), value))| Statement::Let {
                mutable: false,
                local: false,
                name: fresh(call, slot, param.span),
                annotation: Some(ty.clone()),
                value,
            })
            .collect();
        let body = with_stack(|| template.body.emit(call, params.len()));
        Ok(ExprKind::Block(bindings, Some(Box::new(body))))
    }
}

// '$' cannot occur in a source identifier. Slots are reused only in
// disjoint scopes; no user binding can shadow or be shadowed by a slot.
fn fresh(call: Span, slot: usize, span: Span) -> Name {
    Name {
        text: format!("$m{}_{}_{}", call.file, call.start, slot),
        span,
        public: false,
    }
}

impl Tree {
    fn emit(&self, call: Span, base: usize) -> Expr {
        use ExprKind::*;
        let child = |e: &Tree| Box::new(e.emit(call, base));
        let kind = match &self.kind {
            Node::Literal(l) => Lit(l.clone()),
            Node::Slot(slot, span) => Var(fresh(call, *slot, *span)),
            Node::Unary(op, a) => Unary(op.clone(), child(a)),
            Node::Binary(op, a, b) => Binary(op.clone(), child(a), child(b)),
            Node::If(cond, yes, no) => If(child(cond), child(yes), Some(child(no))),
            Node::Const(_)
            | Node::Array(_)
            | Node::Index(..)
            | Node::Method(..)
            | Node::While(..) => {
                unreachable!("not a template")
            }
            Node::Block(lets, tail) => {
                let statements = lets
                    .iter()
                    .enumerate()
                    .map(|(i, action)| {
                        let Action::Let(span, value) = action else {
                            unreachable!("immutable template")
                        };
                        let slot = base + i;
                        Statement::Let {
                            mutable: false,
                            local: false,
                            name: fresh(call, slot, *span),
                            annotation: None,
                            value: value.emit(call, slot),
                        }
                    })
                    .collect();
                Block(
                    statements,
                    Some(Box::new(tail.emit(call, base + lets.len()))),
                )
            }
        };
        Expr {
            span: self.span,
            kind,
        }
    }

    fn eval(&self, eval: &mut Evaluation) -> Fallible<Data> {
        use Data::*;
        eval.steps = eval.steps.checked_sub(1).ok_or_else(|| limit(self.span))?;
        let overflow = || {
            Diagnostic::new(
                "SHK-C003",
                self.span,
                "compile-time Int overflow or invalid shift",
            )
        };
        let result = match &self.kind {
            Node::Literal(Literal::Int(i)) => Int(*i),
            Node::Literal(Literal::Bool(b)) => Bool(*b),
            Node::Literal(Literal::Unit) => Unit,
            Node::Literal(Literal::String(s)) => Text(Arc::from(s.as_str())),
            Node::Literal(_) => unreachable!("checked literal"),
            Node::Const(data) => data.clone(),
            Node::Slot(slot, _) => eval.locals[*slot].clone(),
            Node::Unary(op, a) => match (op.as_str(), a.eval(eval)?) {
                ("-", Int(n)) => Int(n.checked_neg().ok_or_else(overflow)?),
                ("!", Bool(b)) => Bool(!b),
                ("~", Int(n)) => Int(!n),
                _ => unreachable!("validated unary operator"),
            },
            Node::Binary(op, a, b) => {
                let left = a.eval(eval)?;
                if matches!(
                    (op.as_str(), &left),
                    ("&&", Bool(false)) | ("||", Bool(true))
                ) {
                    return Ok(left);
                }
                let right = b.eval(eval)?;
                match (op.as_str(), left, right) {
                    ("&&" | "||", _, b) => b,
                    ("==", a, b) => Bool(a == b),
                    ("!=", a, b) => Bool(a != b),
                    ("<", Int(a), Int(b)) => Bool(a < b),
                    ("<=", Int(a), Int(b)) => Bool(a <= b),
                    (">", Int(a), Int(b)) => Bool(a > b),
                    (">=", Int(a), Int(b)) => Bool(a >= b),
                    ("**", Int(_), Int(..0)) => {
                        return Err(Diagnostic::new(
                            "SHK-C003",
                            self.span,
                            "negative integer exponent",
                        ));
                    }
                    ("/" | "%", Int(_), Int(0)) => {
                        return Err(Diagnostic::new(
                            "SHK-C003",
                            self.span,
                            "compile-time division by zero",
                        ));
                    }
                    ("+", Text(a), Text(b)) => {
                        if a.len() + b.len() > MAX_BYTES {
                            return Err(limit(self.span));
                        }
                        Text(format!("{a}{b}").into())
                    }
                    (op, Int(a), Int(b)) => Int(match op {
                        "+" => a.checked_add(b),
                        "-" => a.checked_sub(b),
                        "*" => a.checked_mul(b),
                        "**" => checked_int_pow(a, b),
                        "/" => a.checked_div(b),
                        "%" => a.checked_rem(b),
                        "&" => Some(a & b),
                        "|" => Some(a | b),
                        "^" => Some(a ^ b),
                        "<<" => u32::try_from(b).ok().and_then(|n| a.checked_shl(n)),
                        ">>" => u32::try_from(b).ok().and_then(|n| a.checked_shr(n)),
                        _ => unreachable!("validated integer operator"),
                    }
                    .ok_or_else(overflow)?),
                    _ => unreachable!("validated binary operator"),
                }
            }
            Node::If(cond, yes, no) => {
                if cond.eval(eval)? == Bool(true) {
                    yes.eval(eval)?
                } else {
                    no.eval(eval)?
                }
            }
            Node::Block(actions, tail) => {
                let base = eval.locals.len();
                for action in actions {
                    match action {
                        Action::Let(_, value) => {
                            let v = value.eval(eval)?;
                            eval.locals.push(v);
                        }
                        Action::Set(slot, value) => {
                            let v = value.eval(eval)?;
                            eval.locals[*slot] = v;
                        }
                        Action::Discard(value) => {
                            value.eval(eval)?;
                        }
                    }
                }
                let result = tail.eval(eval)?;
                eval.locals.truncate(base);
                result
            }
            Node::While(cond, body) => {
                while cond.eval(eval)? == Bool(true) {
                    body.eval(eval)?;
                }
                Unit
            }
            Node::Array(items) => {
                let data = items
                    .iter()
                    .map(|item| item.eval(eval))
                    .collect::<Fallible<Vec<_>>>()?;
                Array(data.into())
            }
            Node::Index(base, index) => {
                let Array(items) = base.eval(eval)? else {
                    unreachable!()
                };
                let Int(i) = index.eval(eval)? else {
                    unreachable!()
                };
                usize::try_from(i)
                    .ok()
                    .and_then(|i| items.get(i))
                    .cloned()
                    .ok_or_else(|| {
                        Diagnostic::new(
                            "SHK-C003",
                            index.span,
                            "compile-time array index out of bounds",
                        )
                    })?
            }
            Node::Method(op, base, arg) => {
                let base = base.eval(eval)?;
                let arg = arg.as_ref().map(|v| v.eval(eval)).transpose()?;
                match (base, op.as_str(), arg) {
                    (Text(s), "len", None) => Int(s.chars().count() as i64),
                    (Text(s), "byte_len", None) => Int(s.len() as i64),
                    (Text(s), "is_empty", None) => Bool(s.is_empty()),
                    (Text(s), "trim", None) => Text(s.trim().into()),
                    (Text(s), "starts_with", Some(Text(t))) => Bool(s.starts_with(&*t)),
                    (Text(s), "ends_with", Some(Text(t))) => Bool(s.ends_with(&*t)),
                    (Text(s), "contains", Some(Text(t))) => Bool(s.contains(&*t)),
                    (Array(v), "len", None) => Int(v.len() as i64),
                    (Array(v), "is_empty", None) => Bool(v.is_empty()),
                    (Array(v), "push", Some(x)) => {
                        if v.len() >= MAX_ARRAY {
                            return Err(limit(self.span));
                        }
                        let mut values = v.to_vec();
                        values.push(x);
                        Array(values.into())
                    }
                    _ => unreachable!("validated compile-time method"),
                }
            }
        };
        // Charging the aggregate size on every read also bounds comparisons
        // of arrays whose elements share references to the same large string.
        let size = result.cost();
        if size > MAX_BYTES {
            return Err(limit(self.span));
        }
        eval.work = eval
            .work
            .checked_sub(size)
            .ok_or_else(|| limit(self.span))?;
        Ok(result)
    }
}

struct Evaluation {
    locals: Vec<Data>,
    steps: usize,
    work: usize,
}

#[derive(Clone, PartialEq)]
enum Data {
    Unit,
    Int(i64),
    Bool(bool),
    Text(Arc<str>),
    Array(Arc<[Data]>),
}

impl Data {
    fn cost(&self) -> usize {
        match self {
            Self::Text(s) => s.len(),
            Self::Array(items) => items.iter().map(|v| v.cost().max(1)).sum(),
            _ => 1,
        }
    }

    fn emit(&self, span: Span) -> ExprKind {
        ExprKind::Lit(match self {
            Self::Int(n) => Literal::Int(*n),
            Self::Bool(b) => Literal::Bool(*b),
            Self::Text(s) => Literal::String(s.to_string().into()),
            Self::Unit => Literal::Unit,
            Self::Array(items) => {
                return ExprKind::Array(
                    items
                        .iter()
                        .map(|v| Expr {
                            span,
                            kind: v.emit(span),
                        })
                        .collect(),
                );
            }
        })
    }
}

pub(super) fn evaluate(expr: &Expr) -> Fallible<ExprKind> {
    evaluate_with_consts(expr, &mut |_| Ok(None))
}

pub(super) fn evaluate_with_consts(
    expr: &Expr,
    consts: &mut dyn FnMut(&Name) -> Fallible<Option<Constant>>,
) -> Fallible<ExprKind> {
    with_stack(|| {
        let mut validator = Validator {
            extended: true,
            consts: Some(consts),
            ..Validator::default()
        };
        let tree = validator.check(expr, 0)?;
        let mut eval = Evaluation {
            locals: vec![],
            steps: MAX_STEPS,
            work: MAX_WORK,
        };
        Ok(tree.eval(&mut eval)?.emit(expr.span))
    })
}
