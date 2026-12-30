//! Test-runner items (ADR 0087): `@describe` scopes, `@before_each` and
//! `@after_each` hooks, literal parameterized cases and the test plan.
//!
//! Values are immutable, so a hook never resets shared state. A
//! `@before_each` that returns a value produces the scope's fixture, which
//! the tests and hooks of that scope receive as their first parameter.
//! Hooks run exactly like nested blocks with `defer`:
//!
//! ```text
//! { let f0 = before_0()
//!   defer after_0(f0)
//!   { let f1 = before_1(f0)
//!     defer after_1(f1)
//!     test(f1, case...) } }
//! ```
use crate::types::{Globals, Ty, display_name};
use crate::value::Value;
use shiki_syntax::*;
use std::collections::HashMap;

/// A source file and an enclosing `@describe` path.
type Scope<'a> = (usize, &'a [String]);

#[derive(Default, Clone, Copy)]
struct Hooks {
    before: Option<usize>,
    after: Option<usize>,
}

fn groups(f: &Function) -> &[String] {
    f.testing.as_ref().map_or(&[], |t| &t.groups)
}

fn hooks(program: &Program) -> Fallible<HashMap<Scope<'_>, Hooks>> {
    let mut scopes: HashMap<Scope<'_>, Hooks> = HashMap::new();
    for (i, f) in program.functions.iter().enumerate() {
        let entry = scopes.entry((f.name.span.file, groups(f))).or_default();
        let (slot, hook) = match f.test_role() {
            Some(TestRole::BeforeEach) => (&mut entry.before, "@before_each"),
            Some(TestRole::AfterEach) => (&mut entry.after, "@after_each"),
            _ => continue,
        };
        if slot.replace(i).is_some() {
            return Err(Diagnostic::new(
                "SHK-T002",
                f.name.span,
                format!("a test scope has at most one {hook}"),
            ));
        }
    }
    Ok(scopes)
}

/// The fixture visible after the hooks of the first `depth` scopes ran:
/// the result of the innermost `@before_each` that returns a value.
fn fixture<'g>(
    g: &'g Globals,
    program: &Program,
    scopes: &HashMap<Scope<'_>, Hooks>,
    (file, path): Scope<'_>,
    depth: usize,
) -> Option<&'g Ty> {
    let mut current = None;
    for d in 0..depth {
        if let Some(b) = scopes.get(&(file, &path[..d])).and_then(|h| h.before) {
            let result = &g.functions[&program.functions[b].name.text].result;
            if *result != Ty::Unit {
                current = Some(result);
            }
        }
    }
    current
}

fn matches(value: &CaseValue, ty: &Ty) -> bool {
    match (value, ty) {
        (CaseValue::Lit(Literal::Int(_)), Ty::Int)
        | (CaseValue::Lit(Literal::Float(_)), Ty::F64)
        | (CaseValue::Lit(Literal::Bool(_)), Ty::Bool)
        | (CaseValue::Lit(Literal::String(_)), Ty::String)
        | (CaseValue::Lit(Literal::Char(_)), Ty::Char) => true,
        (CaseValue::Tuple(items), Ty::Named(name, types)) if name == TUPLE => {
            items.len() == types.len() && items.iter().zip(types).all(|(v, t)| matches(v, t))
        }
        (CaseValue::Array(items), Ty::Array(item)) => items.iter().all(|v| matches(v, item)),
        _ => false,
    }
}

fn list(types: &[Ty]) -> String {
    types
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A test result that reports success or failure (#253): `Unit`, or
/// `Result[Unit, E]` and `Option[Unit]`, whose `Err(e)` and `None` fail
/// the test, so a test body can use `?`.
pub(crate) fn test_result(ty: &Ty) -> bool {
    match ty {
        Ty::Unit => true,
        Ty::Result(ok, _) | Ty::Option(ok) => **ok == Ty::Unit,
        _ => false,
    }
}

/// Check hook and test signatures against their scopes. A plain top-level
/// `@test` takes no parameters and returns `Unit`, `Result[Unit, E]` or
/// `Option[Unit]`.
pub(crate) fn validate(g: &Globals, program: &Program) -> Fallible<()> {
    let scopes = hooks(program)?;
    for f in &program.functions {
        let Some(role) = f.test_role() else {
            continue;
        };
        let sig = &g.functions[&f.name.text];
        let path = groups(f);
        let scope = (f.name.span.file, path);
        let error = |message: String| Err(Diagnostic::new("SHK-T002", f.name.span, message));
        match role {
            TestRole::BeforeEach | TestRole::AfterEach => {
                let (hook, depth) = if role == TestRole::BeforeEach {
                    ("@before_each", path.len())
                } else {
                    ("@after_each", path.len() + 1)
                };
                let expected: Vec<Ty> = fixture(g, program, &scopes, scope, depth)
                    .into_iter()
                    .cloned()
                    .collect();
                if sig.params != expected {
                    return error(match expected.first() {
                        Some(t) => {
                            format!("{hook} takes the fixture of type {t} as its only parameter")
                        }
                        None => format!(
                            "{hook} takes no parameters: no enclosing @before_each returns a fixture"
                        ),
                    });
                }
                if role == TestRole::AfterEach && sig.result != Ty::Unit {
                    return error("@after_each must return Unit".into());
                }
                // Every test and `@after_each` of the scope receives the same
                // fixture, so it must be copyable rather than affine.
                if role == TestRole::BeforeEach && sig.result != Ty::Unit {
                    g.copyable(
                        &sig.result,
                        f.name.span,
                        "a @before_each fixture is shared by every test of its scope",
                    )?;
                }
            }
            TestRole::Bench => {
                if !f.params.is_empty() || sig.result != Ty::Unit {
                    return error("@bench requires a zero-argument function returning Unit".into());
                }
            }
            TestRole::Test => {
                let attrs = f.testing.as_deref();
                let snapshot = attrs.is_some_and(|t| t.snapshot);
                let cases = attrs.and_then(|t| t.cases.as_deref());
                let fixture = fixture(g, program, &scopes, scope, path.len() + 1);
                if fixture.is_none()
                    && cases.is_none()
                    && !snapshot
                    && (!sig.params.is_empty() || !test_result(&sig.result))
                {
                    // The forms a test may take come first (ADR 0194); the
                    // rest says which part does not fit and the forms that
                    // do take parameters (#250).
                    let detail = if sig.params.is_empty() {
                        format!("this one returns {}", sig.result)
                    } else {
                        "parameters receive case values with @test(cases = [...]) or the fixture of an enclosing @before_each".to_owned()
                    };
                    return error(format!(
                        "@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]; {detail}"
                    ));
                }
                let mut params = &sig.params[..];
                if let Some(t) = fixture {
                    if params.first() != Some(t) {
                        return error(format!(
                            "@test in this scope takes the fixture of type {t} as its first parameter"
                        ));
                    }
                    params = &params[1..];
                }
                if snapshot && sig.result != Ty::String {
                    return error("@test(snapshot) must return the snapshot String".into());
                }
                if !snapshot && !test_result(&sig.result) {
                    return error("@test must return Unit, Result[Unit, E] or Option[Unit]".into());
                }
                let Some(cases) = cases else {
                    if !params.is_empty() {
                        return error(
                            "@test takes parameters for case values only with cases = [...]".into(),
                        );
                    }
                    continue;
                };
                if params.is_empty() {
                    return error(
                        "@test(cases = ...) needs a parameter for the case values".into(),
                    );
                }
                for (span, value) in cases {
                    let ok = match (params, value) {
                        ([t], value) => matches(value, t),
                        (types, CaseValue::Tuple(items)) => {
                            items.len() == types.len()
                                && items.iter().zip(types).all(|(v, t)| matches(v, t))
                        }
                        _ => false,
                    };
                    if !ok {
                        return Err(Diagnostic::new(
                            "SHK-T002",
                            *span,
                            format!(
                                "test case {value} does not match the parameters ({})",
                                list(params)
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn value(v: &CaseValue, span: Span) -> Fallible<Value> {
    match v {
        CaseValue::Lit(l) => Ok(Value::Lit(l.clone())),
        CaseValue::Tuple(items) => {
            let items = items
                .iter()
                .map(|v| value(v, span))
                .collect::<Fallible<_>>()?;
            Value::variant(TUPLE, items, span)
        }
        CaseValue::Array(items) => {
            let items = items
                .iter()
                .map(|v| value(v, span))
                .collect::<Fallible<_>>()?;
            Value::array(items, span)
        }
    }
}

/// One runnable test: a test function, or one case of a parameterized test.
pub struct TestCase {
    /// `module.group/sub/function`, with `[i]` for case `i`: the module
    /// that declares the test (none for the entry file), then the enclosing
    /// groups and the function. Unique in a program.
    pub name: String,
    /// The module that declares the test, such as `account.deposit`; empty
    /// for the entry file.
    pub module: String,
    /// The snapshot key: like `name` but with the function's name as written
    /// in its source file, so it does not depend on how the file was loaded.
    /// Unique in a source file.
    pub key: String,
    /// Enclosing `@describe` names, outermost first.
    pub groups: Vec<String>,
    /// The function's display name.
    pub function: String,
    /// The case index of a parameterized test.
    pub case: Option<usize>,
    /// The case values as written, such as `(1, 2, 3)`.
    pub arguments: Option<String>,
    /// The String result is compared with a stored snapshot.
    pub snapshot: bool,
    /// `@test(timeout_ms = N)`.
    pub timeout_ms: Option<u32>,
    /// The function name.
    pub span: Span,
    pub(crate) index: usize,
    pub(crate) args: Vec<Value>,
    /// (`@before_each`, `@after_each`) of each enclosing scope, outermost first.
    pub(crate) levels: Vec<(Option<usize>, Option<usize>)>,
}

impl TestCase {
    /// Whether a `@before_each` or `@after_each` runs around this test.
    pub fn has_hooks(&self) -> bool {
        self.levels.iter().any(|l| *l != (None, None))
    }
}

/// Every test in declaration order, each case expanded in written order.
pub(crate) fn plan(g: &Globals, program: &Program, role: TestRole) -> Fallible<Vec<TestCase>> {
    let scopes = hooks(program)?;
    let mut plan = vec![];
    for (index, f) in program.functions.iter().enumerate() {
        if f.test_role() != Some(role) {
            continue;
        }
        let path = groups(f);
        let file = f.name.span.file;
        let levels = (0..=path.len())
            .filter(|_| role == TestRole::Test)
            .map(|d| {
                let h = scopes.get(&(file, &path[..d])).copied().unwrap_or_default();
                (h.before, h.after)
            })
            .collect::<Vec<_>>();
        let function = display_name(&f.name.text);
        let local = f.name.text.rsplit("::").next().unwrap_or(&f.name.text);
        let module = function
            .strip_suffix(local)
            .and_then(|m| m.strip_suffix('.'))
            .unwrap_or_default()
            .to_string();
        let qualified = if module.is_empty() {
            String::new()
        } else {
            format!("{module}.")
        };
        let prefix: String = path.iter().map(|g| format!("{g}/")).collect();
        let attrs = f.testing.as_deref();
        let make = |name: String, case: Option<usize>, arguments, args| TestCase {
            key: match case {
                Some(i) => format!("{prefix}{local}[{i}]"),
                None => format!("{prefix}{local}"),
            },
            name,
            module: module.clone(),
            groups: path.to_vec(),
            function: function.clone(),
            case,
            arguments,
            snapshot: attrs.is_some_and(|t| t.snapshot),
            timeout_ms: attrs.and_then(|t| t.timeout_ms),
            span: f.name.span,
            index,
            args,
            levels: levels.clone(),
        };
        match attrs.and_then(|t| t.cases.as_ref()) {
            None => plan.push(make(
                format!("{qualified}{prefix}{local}"),
                None,
                None,
                vec![],
            )),
            Some(cases) => {
                // The checker matched one case parameter to a bare value and
                // several case parameters to a tuple of the same length.
                let fixture = fixture(g, program, &scopes, (file, path), path.len() + 1);
                let spread = f.params.len() - usize::from(fixture.is_some()) > 1;
                for (i, (span, case)) in cases.iter().enumerate() {
                    let args = match case {
                        CaseValue::Tuple(items) if spread => items
                            .iter()
                            .map(|v| value(v, *span))
                            .collect::<Fallible<_>>()?,
                        other => vec![value(other, *span)?],
                    };
                    let arguments = match case {
                        CaseValue::Tuple(_) if spread => case.to_string(),
                        other => format!("({other})"),
                    };
                    plan.push(make(
                        format!("{qualified}{prefix}{local}[{i}]"),
                        Some(i),
                        Some(arguments),
                        args,
                    ));
                }
            }
        }
    }
    Ok(plan)
}

/// Line-coverage probes: the caller picks one expression per line and the
/// interpreter counts evaluations of exactly those expressions.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Default)]
pub struct Probes(std::sync::Arc<HashMap<Span, std::sync::atomic::AtomicU64>>);

#[cfg(not(target_family = "wasm"))]
impl Probes {
    pub fn new(spans: impl IntoIterator<Item = Span>) -> Self {
        Self(std::sync::Arc::new(
            spans
                .into_iter()
                .map(|s| (s, std::sync::atomic::AtomicU64::new(0)))
                .collect(),
        ))
    }

    pub fn count(&self, span: Span) -> u64 {
        self.0
            .get(&span)
            .map_or(0, |c| c.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub(crate) fn hit(&self, span: Span) {
        if let Some(count) = self.0.get(&span) {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Visit executable expressions in evaluation order. Skip what execution
/// skips: ghost assertions, quantifier bodies and loop contracts.
pub(crate) fn walk<'e>(
    e: &'e Expr,
    ghost: &dyn Fn(&Expr) -> bool,
    visit: &mut dyn FnMut(&'e Expr),
) {
    visit(e);
    use ExprKind::*;
    let mut go =
        |child: &'e Expr| stacker::maybe_grow(64 * 1024, 1024 * 1024, || walk(child, ghost, visit));
    match &e.kind {
        Block(stmts, tail) => {
            for s in stmts {
                match s {
                    Statement::Assert(v) if ghost(v) => {}
                    Statement::Assert(v)
                    | Statement::Bind(_, _, v)
                    | Statement::Let { value: v, .. }
                    | Statement::Discard(v) => go(v),
                    Statement::Assign(_, path, _, v) => {
                        for step in path {
                            if let shiki_syntax::Place::Index(i) = step {
                                go(i);
                            }
                        }
                        go(v);
                    }
                }
            }
            if let Some(t) = tail {
                go(t);
            }
        }
        While(c, _, b) | For(_, c, _, b) => {
            go(c);
            go(b);
        }
        If(c, y, n) => {
            go(c);
            go(y);
            if let Some(n) = n {
                go(n);
            }
        }
        Match(v, arms) => {
            go(v);
            for a in arms {
                if let Some(g) = &a.guard {
                    go(g);
                }
                go(&a.body);
            }
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            for (_, v) in fields {
                go(v);
            }
        }
        Update(_, fields, base) => {
            for (_, v) in fields {
                go(v);
            }
            go(base);
        }
        Call(_, args) | Array(args) => {
            for a in args {
                go(a);
            }
        }
        Method(v, _, args) | Apply(v, args) => {
            go(v);
            for a in args {
                go(a);
            }
        }
        Index(x, y) | Binary(_, x, y) => {
            go(x);
            go(y);
        }
        Closure(c) => go(&c.body),
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => go(x),
        Quantifier(..) | Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
    }
}

/// The first executable expression of each source line in the functions
/// and methods of files that `line` maps, with that line.
pub(crate) fn probes(
    program: &Program,
    ghost: &dyn Fn(&Expr) -> bool,
    mut line: impl FnMut(Span) -> Option<usize>,
) -> Vec<(Span, usize)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    let methods = program
        .impls
        .iter()
        .filter(|i| !i.derived)
        .flat_map(|i| &i.methods);
    for f in program.functions.iter().chain(methods) {
        if f.ghost
            || crate::is_c_import(f)
            || f.name.span.is_synthetic()
            || f.name.text.contains("@default$")
        {
            continue;
        }
        // The body block marks the declaration line (the function name, even
        // when the parameters span several lines) as run when the function
        // is called. Inner blocks start at `{`, often on a `} else {` line, so
        // their first statement marks its own line instead.
        let body = &f.body;
        walk(body, ghost, &mut |e: &Expr| {
            let root = std::ptr::eq(e, body);
            if matches!(e.kind, ExprKind::Block(..)) && !root {
                return;
            }
            let Some(n) = line(if root { f.name.span } else { e.span }) else {
                return;
            };
            if seen.insert((e.span.file, n)) {
                out.push((e.span, n));
            }
        });
    }
    out
}
