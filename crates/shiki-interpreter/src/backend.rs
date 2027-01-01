//! Lower checked Shiki to structured Rust, then use rustc's MIR and LLVM.
//! Only compiler-generated identifiers and escaped literal tokens enter the output.
mod core_rust;
mod direct;
use crate::{Checked, types::tag};
use shiki_syntax::*;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

/// How many nodes have each span: expressions, and binders of a name
/// (parameters, `let`s and the patterns of `let`, `for`, `match` and
/// closures), in every function, method and default body of `program`
/// (ADR 0231).
///
/// `let mut x = x`, which rebinds a pattern's `mut x` (ADR 0118) with the
/// binder's span, is the binder's own node: the variable keeps one type
/// (ADR 0233).
fn nodes(program: &Program) -> HashMap<Span, usize> {
    let mut count: HashMap<Span, usize> = HashMap::new();
    // The rebinding reads still to visit, by span.
    let mut rebinds: HashMap<Span, usize> = HashMap::new();
    let functions = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .chain(program.traits.iter().flat_map(|t| &t.defaults));
    for f in functions {
        for (n, _) in &f.params {
            *count.entry(n.span).or_default() += 1;
        }
        let clauses = f.requires.iter().chain(&f.ensures).chain(&f.decreases);
        for e in clauses.chain([&f.body]) {
            e.any(&mut |e| {
                if matches!(e.kind, ExprKind::Var(_))
                    && let Some(pending) = rebinds.get_mut(&e.span)
                    && *pending > 0
                {
                    *pending -= 1;
                    return false;
                }
                *count.entry(e.span).or_default() += 1;
                let mut names = vec![];
                match &e.kind {
                    ExprKind::Block(stmts, _) => {
                        for st in stmts {
                            match st {
                                Statement::Let { name, value, .. } if rebinding(name, value) => {
                                    *rebinds.entry(name.span).or_default() += 1;
                                }
                                Statement::Let { name, .. } => names.push(name),
                                Statement::Bind(p, ..) => names.extend(p.bindings()),
                                _ => {}
                            }
                        }
                    }
                    ExprKind::For(p, ..) => names.extend(p.bindings()),
                    ExprKind::Match(_, arms) => {
                        for arm in arms {
                            names.extend(arm.pattern.bindings());
                        }
                    }
                    ExprKind::Closure(c) => names.extend(c.params.iter().map(|(n, _)| n)),
                    _ => {}
                }
                for n in names {
                    *count.entry(n.span).or_default() += 1;
                }
                false
            });
        }
    }
    count
}

/// Whether the runtime keeps the tag `text` as a constant.
fn static_tag(text: &str) -> bool {
    matches!(
        text,
        "Some" | "None" | "Ok" | "Err" | "Less" | "Equal" | "Greater" | TUPLE
    )
}

/// Whether `let name = value` is `let mut x = x` rebinding a pattern's
/// `mut x` at the binder's span (ADR 0118).
fn rebinding(name: &Name, value: &Expr) -> bool {
    value.span == name.span && matches!(&value.kind, ExprKind::Var(v) if v.text == name.text)
}

/// The iteration counter of a loop's cancellation check (`checkpoint`).
const LOOP_TICKS: &str = "let mut _ticks=0u32;";

/// `stop(body)` for a loop, or `stop_at(body, label)` for a labeled one.
fn stop_call(body: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("stop_at({body},{label})"),
        None => format!("stop({body})"),
    }
}

fn local(n: &str) -> String {
    let mut s = String::from("v");
    for b in n.bytes() {
        write!(s, "{b:02x}").unwrap();
    }
    s
}
fn lit(l: &Literal) -> String {
    let value = match l {
        Literal::Unit => "Unit".to_string(),
        Literal::Int(i) => format!("Int({i})"),
        Literal::Fixed(i) => format!("Fixed(Box::new(Fixed::{i:?}))"),
        Literal::Narrow(dt, f) => format!("Narrow(Dtype::{dt:?},f64::from_bits({}))", f.to_bits()),
        Literal::Bool(b) => format!("Bool({b})"),
        Literal::Float(f) => format!("Float(f64::from_bits({}))", f.to_bits()),
        Literal::String(s) => format!("String({s:?}.into())"),
        Literal::Char(c) => format!("Char({c:?})"),
    };
    format!("V::Lit(Literal::{value})")
}
fn enum_layout_expr(layout: &crate::value::EnumLayout) -> String {
    let variants = layout
        .variants
        .iter()
        .map(|v| format!("{v:?}.into()"))
        .collect::<Vec<_>>()
        .join(",");
    format!("value::EnumLayout::new({:?},vec![{variants}])", layout.name)
}
fn answered_op_bit(op: &str) -> u8 {
    match op {
        "Http.get" => 1 << 0,
        "Http.request" => 1 << 1,
        "Fs.read_text" => 1 << 2,
        "Fs.read_bytes" => 1 << 3,
        "Random.bytes" => 1 << 4,
        "Uuid.v4" => 1 << 5,
        _ => 0,
    }
}

fn handler_op_bits(name: &str) -> u8 {
    crate::check::effects::substitutions(name)
        .map(|ops| ops.iter().fold(0u8, |acc, op| acc | answered_op_bit(op)))
        .unwrap_or(0)
}

/// Compute, for every function and method reachable from `main`, the bitmask of
/// host operations guaranteed to be enclosed by a matching substitution handler
/// (`Http.handle`, `Http.handle_request`, `Fs.handle_read`, `Random.handle`,
/// etc.) on EVERY reachable call path from `main` (#317).
fn compute_always_answered(
    program: &Program,
    checked: &Checked<'_>,
    mut visit: impl FnMut(&Name, u8),
) -> HashMap<usize, u8> {
    let mut by_ptr: HashMap<usize, &Function> = HashMap::new();
    let mut fn_by_name: HashMap<&str, usize> = HashMap::new();
    let mut methods_by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for f in &program.functions {
        let p = std::ptr::from_ref(f) as usize;
        by_ptr.insert(p, f);
        fn_by_name.insert(f.name.text.as_str(), p);
    }
    for imp in &program.impls {
        for m in &imp.methods {
            let p = std::ptr::from_ref(m) as usize;
            by_ptr.insert(p, m);
            methods_by_name
                .entry(m.name.text.as_str())
                .or_default()
                .push(p);
            if let Some(hook) = checked.globals.hooks.get(&p) {
                methods_by_name
                    .entry(hook.name.as_str())
                    .or_default()
                    .push(p);
            }
        }
    }
    let Some(&entry) = fn_by_name.get("main").or_else(|| fn_by_name.get("@::main")) else {
        return HashMap::new();
    };
    let mut always: HashMap<usize, u8> = HashMap::new();
    let mut seen: HashSet<(usize, u8)> = HashSet::new();
    struct Work<'a> {
        pending: std::collections::VecDeque<(usize, u8)>,
        visit: &'a mut dyn FnMut(&Name, u8),
    }
    let mut queue = Work {
        pending: Default::default(),
        visit: &mut visit,
    };
    seen.insert((entry, 0));
    queue.pending.push_back((entry, 0));

    fn walk(
        e: &Expr,
        mask: u8,
        checked: &Checked<'_>,
        fn_by_name: &HashMap<&str, usize>,
        methods_by_name: &HashMap<&str, Vec<usize>>,
        seen: &mut HashSet<(usize, u8)>,
        queue: &mut Work<'_>,
    ) {
        use ExprKind::*;
        if let Some(replacement) = checked.rewrite(e) {
            walk(
                replacement,
                mask,
                checked,
                fn_by_name,
                methods_by_name,
                seen,
                queue,
            );
            return;
        }
        match &e.kind {
            Call(n, args) => {
                // Declarations without an implementation (ADR 0377, ADR 0381):
                // report them as host operations.
                if !fn_by_name.contains_key(n.text.as_str())
                    || crate::sync_api::tcp_operation(&n.text).is_some()
                    || crate::sync_api::file_operation(&n.text)
                {
                    (queue.visit)(&n.name, mask);
                }
                let bits = handler_op_bits(&n.text);
                if bits != 0 && !fn_by_name.contains_key(n.text.as_str()) && !args.is_empty() {
                    walk(
                        &args[0],
                        mask | bits,
                        checked,
                        fn_by_name,
                        methods_by_name,
                        seen,
                        queue,
                    );
                    for cb in &args[1..] {
                        walk(cb, mask, checked, fn_by_name, methods_by_name, seen, queue);
                    }
                    return;
                }
                if let Some(&target) = fn_by_name.get(n.text.as_str())
                    && seen.insert((target, mask))
                {
                    queue.pending.push_back((target, mask));
                }
                for a in args {
                    walk(a, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
            }
            Method(base, name, args) => {
                walk(
                    base,
                    mask,
                    checked,
                    fn_by_name,
                    methods_by_name,
                    seen,
                    queue,
                );
                for a in args {
                    walk(a, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
                if let Some(targets) = methods_by_name.get(name.text.as_str()) {
                    for &target in targets {
                        if seen.insert((target, mask)) {
                            queue.pending.push_back((target, mask));
                        }
                    }
                }
            }
            Var(n) => {
                if let Some(&target) = fn_by_name.get(n.text.as_str())
                    && seen.insert((target, mask))
                {
                    queue.pending.push_back((target, mask));
                }
            }
            Block(stmts, tail) => {
                for s in stmts {
                    match s {
                        Statement::Assert(v)
                        | Statement::Bind(_, _, v)
                        | Statement::Let { value: v, .. }
                        | Statement::Discard(v) => {
                            walk(v, mask, checked, fn_by_name, methods_by_name, seen, queue);
                        }
                        Statement::Assign(_, path, _, v) => {
                            for step in path {
                                if let Place::Index(i) = step {
                                    walk(
                                        i,
                                        mask,
                                        checked,
                                        fn_by_name,
                                        methods_by_name,
                                        seen,
                                        queue,
                                    );
                                }
                            }
                            walk(v, mask, checked, fn_by_name, methods_by_name, seen, queue);
                        }
                    }
                }
                if let Some(t) = tail {
                    walk(t, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
            }
            While(c, s, b) | For(_, c, s, b) => {
                for inv in &s.invariants {
                    walk(inv, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
                if let Some(dec) = &s.decreases {
                    walk(dec, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
                walk(c, mask, checked, fn_by_name, methods_by_name, seen, queue);
                walk(b, mask, checked, fn_by_name, methods_by_name, seen, queue);
            }
            If(c, y, n) => {
                walk(c, mask, checked, fn_by_name, methods_by_name, seen, queue);
                walk(y, mask, checked, fn_by_name, methods_by_name, seen, queue);
                if let Some(n) = n {
                    walk(n, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
            }
            Match(v, arms) => {
                walk(v, mask, checked, fn_by_name, methods_by_name, seen, queue);
                for a in arms {
                    if let Some(g) = &a.guard {
                        walk(g, mask, checked, fn_by_name, methods_by_name, seen, queue);
                    }
                    walk(
                        &a.body,
                        mask,
                        checked,
                        fn_by_name,
                        methods_by_name,
                        seen,
                        queue,
                    );
                }
            }
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                for (_, v) in fields {
                    walk(v, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
            }
            Update(_, fields, base) => {
                for (_, v) in fields {
                    walk(v, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
                walk(
                    base,
                    mask,
                    checked,
                    fn_by_name,
                    methods_by_name,
                    seen,
                    queue,
                );
            }
            Array(a) => {
                for x in a {
                    walk(x, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
            }
            Apply(v, a) => {
                walk(v, mask, checked, fn_by_name, methods_by_name, seen, queue);
                for x in a {
                    walk(x, mask, checked, fn_by_name, methods_by_name, seen, queue);
                }
            }
            Index(x, y) | Binary(_, x, y) => {
                walk(x, mask, checked, fn_by_name, methods_by_name, seen, queue);
                walk(y, mask, checked, fn_by_name, methods_by_name, seen, queue);
            }
            Closure(c) => {
                walk(
                    &c.body,
                    mask,
                    checked,
                    fn_by_name,
                    methods_by_name,
                    seen,
                    queue,
                );
            }
            Quantifier(_, _, _, body) => {
                walk(
                    body,
                    mask,
                    checked,
                    fn_by_name,
                    methods_by_name,
                    seen,
                    queue,
                );
            }
            Construct(_, x, _)
            | Unary(_, x)
            | Field(x, _)
            | Try(x)
            | Return(Some(x))
            | Break(_, Some(x)) => {
                walk(x, mask, checked, fn_by_name, methods_by_name, seen, queue);
            }
            Break(_, None) | Continue(_) | Lit(_) | Return(None) => {}
        }
    }

    while let Some((ptr, mask)) = queue.pending.pop_front() {
        always.entry(ptr).and_modify(|m| *m &= mask).or_insert(mask);
        if let Some(f) = by_ptr.get(&ptr) {
            walk(
                &f.body,
                mask,
                checked,
                &fn_by_name,
                &methods_by_name,
                &mut seen,
                &mut queue,
            );
        }
    }
    always
}

struct Lower<'a> {
    bootstrap: bool,
    checked: &'a Checked<'a>,
    locals: HashSet<String>,
    mode: Mode,
    imports: HashMap<&'a str, usize>,
    pending: Vec<usize>,
    unsupported: Option<Diagnostic>,
    /// The index of each synchronous function by name: a call to one names
    /// its Rust function `f{i}` instead of matching the name (ADR 0156).
    synchronous: HashMap<&'a str, usize>,
    /// Asynchronous functions with no `await` in their body (pure compute
    /// workers), which also emit `f{i}_sync` for multi-threaded `Task.all`
    /// and `Task.join`/`Task.zip` (#269).
    pure_async: HashMap<&'a str, usize>,
    /// Synchronous functions reachable from async tasks that contain (directly
    /// or transitively) a loop, which also emit cooperative async mirrors
    /// `f{i}_a` so single-threaded `Task.select`/`Task.join` never starves (#311).
    coop_sync: HashSet<usize>,
    /// A WASI module, which has no file access (ADR 0183).
    wasm: bool,
    /// Whether the program uses file access, so its streams are files.
    files: bool,
    /// Host operations that an enclosing handler of the task being lowered
    /// answers, as in `Http.handle(Http.get(..), get)` (ADR 0183).
    answered: Vec<&'static str>,
    /// Bitmask of substitution-handled host operations guaranteed to be active
    /// on EVERY reachable call path from `main` to each function/method (#317).
    always_answered: HashMap<usize, u8>,
    /// Always-answered bitmask of the function currently being lowered (#317).
    current_always_answered: u8,
    /// Whether `F64` values are always plain floats, so that the generated
    /// code computes them natively: no gradient can track them (ADR 0231).
    floats: bool,
    /// The function that `method` runs for a receiver type and a method
    /// name, `None` where that arm is not a plain method (ADR 0231).
    statics: HashMap<(String, String), Option<String>>,
    /// Every method name that `method` matches before the built-ins.
    method_names: HashSet<String>,
    /// The declarations of the function being lowered whose values it
    /// holds in Rust scalar, Copy-struct, or Option variables (ADR 0231, #269).
    natives: HashMap<Span, NativeTy>,
    /// How many expressions and binders of the whole program have each
    /// span. Generated functions share spans, and with them the types the
    /// checker records, so only a span of one node has a reliable type.
    nodes: HashMap<Span, usize>,
    /// The layouts that struct literals build records with, by record name
    /// and sorted field names: `REC{i}` in the generated code (ADR 0233).
    layouts: HashMap<(String, Vec<String>), usize>,
    /// The tags that variant constructors use: `TAG{i}` (ADR 0233).
    tags: HashMap<String, usize>,
    /// Unboxed plain-data `Copy` structs (`NS{i}`) eligible for stack storage.
    native_structs: Vec<NativeStruct>,
    /// Map from struct name -> index in `native_structs`.
    struct_ids: HashMap<String, usize>,
    /// Native typed entry points (`{id}_n`) for synchronous functions/methods
    /// with unboxed params/return and/or `#[inline]` leaf bodies (#269).
    native_sigs: HashMap<String, NativeSig>,
    /// When lowering a `direct_return` `{id}_n` body (not inside a closure),
    /// holds `Some(sig.ret)` so `return e` emits `return Ok(...)` directly.
    current_direct_ret: Option<Option<NativeTy>>,
    /// Local `Array[Scalar]` variables hoisted as `SliceRef` for an active loop.
    hoisted_reads: HashMap<String, (String, Scalar)>,
    /// Local `Array[Scalar]` variables hoisted as `SliceMut` for an active loop.
    hoisted_muts: HashMap<String, (String, Scalar)>,
    /// Whether an enclosing `Mode::Sync` loop already bound `_has_limit`.
    hoisted_limit: bool,
    /// Counter for unique hoisted slice variable names `_sl{k}`.
    slice_id: usize,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum NativeTy {
    Scalar(Scalar),
    Struct(usize),
    Option(Box<NativeTy>),
}

struct NativeStruct {
    name: String,
    /// Sorted `(field_name, field_ty)` matching `REC{layout}` slot order.
    fields: Vec<(String, NativeTy)>,
}

#[derive(Clone)]
struct NativeSig {
    params: Vec<Option<NativeTy>>,
    ret: Option<NativeTy>,
    inline: bool,
    leaf: bool,
    direct_return: bool,
}

/// A type whose values the generated code can hold as Rust scalars inside
/// an expression (ADR 0231).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scalar {
    Int,
    Float,
    Bool,
    Char,
}

impl Scalar {
    /// The function that reads the scalar of a value of this type.
    fn read(self) -> &'static str {
        match self {
            Self::Int => "int_of",
            Self::Float => "float_of",
            Self::Bool => "bool_of",
            Self::Char => "char_of",
        }
    }
    /// The function that reads an element of an array of this type.
    fn element(self) -> &'static str {
        match self {
            Self::Int => "int_at",
            Self::Float => "float_at",
            Self::Bool => "bool_at",
            Self::Char => "char_at",
        }
    }
    /// The function that writes an element of an array of this type.
    fn put(self) -> &'static str {
        match self {
            Self::Int => "int_put",
            Self::Float => "float_put",
            Self::Bool => "bool_put",
            Self::Char => "char_put",
        }
    }
    /// The function that writes a field of this type.
    fn set(self) -> &'static str {
        match self {
            Self::Int => "int_set",
            Self::Float => "float_set",
            Self::Bool => "bool_set",
            Self::Char => "char_set",
        }
    }
    /// The function that pushes an element onto an array of this type.
    fn push(self) -> &'static str {
        match self {
            Self::Int => "int_push",
            Self::Float => "float_push",
            Self::Bool => "bool_push",
            Self::Char => "char_push",
        }
    }
    /// The `array::Kind` variant for packed arrays of this scalar.
    fn kind(self) -> &'static str {
        match self {
            Self::Int => "Int",
            Self::Float => "Float",
            Self::Bool => "Bool",
            Self::Char => "Char",
        }
    }
    /// The Rust type of a scalar.
    fn rust(self) -> &'static str {
        match self {
            Self::Int => "i64",
            Self::Float => "f64",
            Self::Bool => "bool",
            Self::Char => "char",
        }
    }
    /// The value of a scalar.
    fn wrap(self, code: &str) -> String {
        let kind = match self {
            Self::Int => "Int",
            Self::Float => "Float",
            Self::Bool => "Bool",
            Self::Char => "Char",
        };
        format!("V::Lit(Literal::{kind}({code}))")
    }
}

/// One step of a place that a read borrows (ADR 0233).
enum PlaceRead<'e> {
    /// A field and the record (or tuple) type that has it.
    Field(String, &'e str),
    Index(&'e Expr),
}

/// A step of an assignment target whose types are known (ADR 0233): a
/// field and the record or tuple type that has it, or the `k`th index.
enum PlaceWrite<'e> {
    Field(String, &'e str),
    Index(usize, &'e Expr),
}

/// `a op b` on two scalars of type `ty` with the runtime's checks, or
/// `None` for an operator the runtime implements otherwise.
fn scalar_op(ty: Scalar, op: &str, a: &str, b: &str, s: Span) -> Option<String> {
    Some(match (ty, op) {
        (Scalar::Int, "&" | "|" | "^") => {
            format!("({{let a={a};let b={b};a{op}b}})")
        }
        (Scalar::Float, "+" | "-" | "*" | "/" | "%") => {
            format!("({{let a={a};let b={b};bulk::canon_nan(a{op}b)}})")
        }
        (Scalar::Float, "**") => format!("fmath::pow({a},{b})"),
        (Scalar::Int, _) => {
            let f = match op {
                "+" => "int_add",
                "-" => "int_sub",
                "*" => "int_mul",
                "/" => "int_div",
                "%" => "int_rem",
                "**" => "int_pow",
                "<<" => "int_shl",
                ">>" => "int_shr",
                _ => return None,
            };
            format!("{f}({a},{b},{s:?})?")
        }
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Sync,
    Task,
    Producer,
}

/// An impl method or an inherited trait default of a program, with the
/// arms through which the generated `call`, `task`, `method` and
/// `method_task` run it. It is lowered once emitted code can reach it
/// (#225).
struct MethodUnit<'f> {
    /// `m{impl}_{method}` or `t{default}`, the Rust name of its unit.
    id: String,
    function: &'f Function,
    /// The method names, hook names and hook function names that reach it
    /// when emitted code names them in a string literal.
    names: Vec<String>,
    funcs: String,
    tasks: String,
    methods: String,
    wild_methods: String,
    task_methods: String,
    wild_task_methods: String,
    /// The receiver owners that its `method` arms name.
    owners: Vec<&'f str>,
    live: bool,
    lowered: bool,
}

impl<'f> MethodUnit<'f> {
    fn new(id: String, function: &'f Function) -> Self {
        Self {
            id,
            function,
            names: Vec::new(),
            funcs: String::new(),
            tasks: String::new(),
            methods: String::new(),
            wild_methods: String::new(),
            task_methods: String::new(),
            wild_task_methods: String::new(),
            owners: Vec::new(),
            live: false,
            lowered: false,
        }
    }
}

/// Whether generated code names `name` in a string literal, the only way
/// a method name reaches the generated `method` and `call` (#225).
fn mentions_name(code: &str, name: &str) -> bool {
    let quoted = format!("{name:?}");
    code.contains(quoted.as_str())
}

/// Whether generated code names the unit `id` (`m1_2`, `t0`) other than as
/// a prefix of a longer name: a static call of a method (ADR 0231) or of
/// one of its typed entries (`m1_2_n`).
fn mentions_id(code: &str, id: &str) -> bool {
    let bytes = code.as_bytes();
    code.match_indices(id).any(|(at, _)| {
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(at + id.len()).copied();
        !before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !after.is_some_and(|b| b.is_ascii_digit())
    })
}

/// The runtime modules of a full-runtime program (ADR 0220).
struct Modules {
    standard: std::collections::BTreeSet<&'static str>,
    codec: bool,
    files: bool,
    entropy: bool,
    environment: bool,
}

/// The program-independent part of a full-runtime program: the runtime
/// modules, then the small runtime of `compiled.rs.in` (ADR 0220).
fn runtime_source(modules: &Modules) -> String {
    let mut out =
        String::from("#![allow(unused,unreachable_code,unused_parens,unexpected_cfgs)]\n");
    out.push_str(include_str!("../../shiki-syntax/src/core_types.rs"));
    out.push_str(include_str!("backend/xid.rs.in"));
    out.push_str("pub fn is_xid_start(c:char)->bool{xid(c,1)}\npub fn is_xid_continue(c:char)->bool{xid(c,2)}\n");
    for (name, body) in [
        ("value", include_str!("value.rs")),
        ("bytes", include_str!("byte_storage.rs")),
        ("array", include_str!("array.rs")),
        ("bulk", include_str!("bulk.rs")),
        ("cursor", include_str!("cursor.rs")),
        ("portable", include_str!("portable.rs")),
        ("ownership", include_str!("ownership.rs")),
        ("pubsub", include_str!("pubsub.rs")),
        ("channels", include_str!("channels.rs")),
        ("atomic", include_str!("atomic.rs")),
        ("autodiff", include_str!("autodiff.rs")),
        ("basics", include_str!("basics.rs")),
        ("science", include_str!("science.rs")),
        ("tensor", include_str!("tensor.rs")),
        ("graph", include_str!("graph.rs")),
        ("linear", include_str!("linear.rs")),
        ("operations", include_str!("operations.rs")),
        ("hooks", include_str!("hooks.rs")),
        ("queue", include_str!("queue.rs")),
        ("soa", include_str!("soa.rs")),
        ("views", include_str!("views.rs")),
        ("fmath", include_str!("fmath.rs")),
    ] {
        writeln!(out, "pub mod {name} {{\n{body}\n}}").unwrap();
    }
    if modules.codec {
        writeln!(out, "pub mod codec {{\n{}\n}}", include_str!("codec.rs")).unwrap();
        // Non-generic entries, as those of compiled.rs.in (ADR 0231).
        out.push_str("#[inline(never)] pub fn codec_run(shape:&codec::Shape,name:&str,args:&[V],d:usize,s:Span)->Eval{shape.run_args(&mut Engine(d),name,args,s)}\n");
        if modules.standard.contains("formats") {
            out.push_str("#[inline(never)] pub fn format_convert(shape:&codec::Shape,name:&str,input:&V,d:usize,s:Span)->Eval{standard::formats::convert(&mut Engine(d),shape,name,input,s)}\n");
        }
    }
    if modules.files {
        writeln!(
            out,
            "mod suggest {{\n{}\n}}\nmod types {{ pub(crate) const FILE_METADATA: &str = {:?}; }}",
            include_str!("../../shiki-syntax/src/suggest.rs").replace(
                "#[path = \"normalization.rs\"]\npub mod normalization;\n",
                ""
            ),
            crate::types::FILE_METADATA
        )
        .unwrap();
        // The stream types and their operations, without the policy
        // methods of the interpreter's host.
        let streams = include_str!("host/io.rs");
        let streams = streams[..streams.find("\nimpl Policy {").unwrap()].replace(
            "use super::{Control, Policy, Result, Value, string};",
            "use super::{Result, Value, string};",
        );
        out.push_str(
            &include_str!("files.rs.in")
                .replace("include!(\"@FILES@\");", include_str!("host/files.rs"))
                .replace("include!(\"@IO@\");", &streams),
        );
    }
    if !modules.standard.is_empty() {
        out.push_str("pub mod standard { const PLAYGROUND: bool = false; mod common {\n");
        out.push_str(include_str!("standard/common.rs"));
        out.push_str("} use common::*;\n");
        if modules.files {
            out.push_str("pub(crate) use common::{BYTE_LIMIT, array, array_slice, bytes};\npub(crate) use binary::TextEncoding;\n");
            if !modules.standard.contains("binary") {
                writeln!(
                    out,
                    "pub(crate) mod binary {{\n{}\n}}",
                    include_str!("standard/binary.rs")
                )
                .unwrap();
            }
        }
        if modules.standard.contains("discrete") {
            writeln!(
                out,
                "mod sparse {{\n{}\n}}\nmod evolution {{\n{}\n}}",
                include_str!("standard/sparse.rs"),
                include_str!("standard/evolution.rs")
            )
            .unwrap();
        }
        if modules.standard.contains("sciformat") {
            writeln!(
                out,
                "mod tiff {{\n{}\n}}\nmod parquet {{\n{}\n}}\nmod netcdf {{\n{}\n}}\nmod hdf5 {{\n{}\n}}",
                include_str!("standard/tiff.rs"),
                include_str!("standard/parquet.rs"),
                include_str!("standard/netcdf.rs"),
                include_str!("standard/hdf5.rs")
            )
            .unwrap();
        }
        for name in &modules.standard {
            if matches!(*name, "files" | "entropy" | "environment") {
                continue;
            }
            if *name == "cnn" {
                writeln!(out, "mod onnx {{\n{}\n}}", include_str!("standard/onnx.rs")).unwrap();
            }
            if *name == "exact" {
                writeln!(
                    out,
                    "mod interval_math {{\n{}\n}}",
                    include_str!("standard/interval_math.rs")
                )
                .unwrap();
            }
            let body = match *name {
                "cnn" => include_str!("standard/cnn.rs"),
                "formats" => include_str!("standard/formats.rs"),
                "calendar" => include_str!("standard/calendar.rs"),
                "plot" => include_str!("standard/plot.rs"),
                "binary" => include_str!("standard/binary.rs"),
                "bytetext" => include_str!("standard/bytetext.rs"),
                "compress" => include_str!("standard/compress.rs"),
                "pattern" => include_str!("standard/pattern.rs"),
                "exact" => include_str!("standard/exact.rs"),
                "raster" => include_str!("standard/raster.rs"),
                "safetensors" => include_str!("standard/safetensors.rs"),
                "sciformat" => include_str!("standard/sciformat.rs"),
                "discrete" => include_str!("standard/discrete.rs"),
                "eis" => include_str!("standard/eis.rs"),
                "inference" => include_str!("standard/inference.rs"),
                "random" => include_str!("standard/random.rs"),
                "digest" => include_str!("standard/digest.rs"),
                "serde" => include_str!("standard/serde.rs"),
                // The tables are not part of generated Rust (ADR 0385).
                "unicode" => include_str!("standard/unicode_absent.rs"),
                // RustCrypto in place of the interpreter's aws-lc (ADR 0182).
                "crypto" => include_str!("standard/crypto_portable.rs"),
                _ => unreachable!(),
            };
            writeln!(out, "pub mod {name} {{\n{body}\n}}").unwrap();
        }
        out.push_str("}\n");
    }
    out.push_str(include_str!("compiled.rs.in"));
    if modules.entropy {
        out.push_str(include_str!("entropy.rs.in"));
    }
    // The policy's environment variables (ADR 0209).
    if modules.environment {
        out.push_str(include_str!("environment.rs.in"));
    }
    // This crate has the items that the modules import from `shiki_syntax`.
    // An alias for itself would only confuse the readers of a library.
    out.replace("shiki_syntax::", "crate::")
}

/// The standard modules of the runtime library: those that need no Cargo
/// dependency (ADR 0220).
const LIBRARY: [&str; 8] = [
    "bytetext",
    "cnn",
    "digest",
    "discrete",
    "eis",
    "inference",
    "random",
    "serde",
];

/// The start of a program's own part, which names the runtime library
/// `shiki_syntax`, as its source modules do before they are joined (ADR 0220).
const LINKED_HEADER: &str = "#![allow(unused,unreachable_code,unused_parens,unexpected_cfgs)]\nextern crate shiki_runtime as shiki_syntax;\nuse shiki_syntax::*;\n";

/// The program's entry points, which the runtime library calls back.
const LINKED_ENTRY: &str =
    "fn link(){shiki_syntax::link(shiki_syntax::Program{call,method,producer,task,fail})}\n";

/// A program as Rust source (ADR 0155, 0220).
pub struct Lowered {
    /// The whole program as one crate.
    pub code: String,
    /// Whether the crate asks for LLVM optimization: a direct unit with
    /// loops.
    pub optimize: bool,
    /// A full-runtime program's own part, which links the crate of
    /// [`runtime_library`] named `shiki_runtime` in place of the runtime
    /// modules that `code` carries.
    pub linked: Option<String>,
}

struct ProgramParts {
    code: String,
    runtime: usize,
    modules: Vec<(String, String)>,
}

/// A trusted Stage 1 bootstrap crate split into a root file and balanced
/// submodule files (`chunk_{i}.rs`) so `rustc` avoids single-file AST-lowering
/// and quadratic glob-import resolution overhead while keeping full CGU
/// parallelism.
pub struct BootstrapCrate {
    /// Root `stage1.rs` source (declaring `mod chunk_i; use chunk_i::*;`).
    pub root: String,
    /// Submodule files `(filename, source)` written beside `stage1.rs`.
    pub modules: Vec<(String, String)>,
}

/// The source of the runtime library that full-runtime programs link
/// (ADR 0220): every runtime module that needs no Cargo dependency, those
/// of the Cargo `features` (ADR 0230), and the entry points through which
/// it calls back into the program. Programs with the same features link
/// the same library, native and WASM.
pub fn runtime_library(features: &[&'static str]) -> String {
    let mut standard: std::collections::BTreeSet<&'static str> = LIBRARY.into_iter().collect();
    for &feature in features {
        standard.insert(feature);
        // The scientific formats need only the compression dependency.
        if feature == "compress" {
            standard.insert("sciformat");
        }
    }
    let mut out = runtime_source(&Modules {
        standard,
        codec: true,
        files: features.contains(&"files"),
        entropy: features.contains(&"entropy"),
        environment: features.contains(&"environment"),
    });
    out.push_str(include_str!("linked.rs.in"));
    out
}

impl Checked<'_> {
    /// Whether any code takes a gradient. Inside its callback an `F64` can
    /// be a tracked value (ADR 0165), which the generated code must not
    /// read as a plain float (ADR 0231).
    fn uses_gradients(&self) -> bool {
        let found = |e: &Expr| {
            e.any(&mut |x: &Expr| {
                matches!(&x.kind, ExprKind::Method(_, n, _)
                    if matches!(n.text.as_str(), "grad" | "value_and_grad" | "hvp" | "second_derivative"))
            })
        };
        self.program
            .functions
            .iter()
            .chain(self.program.impls.iter().flat_map(|i| &i.methods))
            .chain(self.globals.inherited.iter().map(|(_, _, f)| *f))
            .any(|f| {
                f.requires
                    .iter()
                    .chain(&f.ensures)
                    .chain(&f.decreases)
                    .chain([&f.body])
                    .any(found)
            })
    }

    /// Whether code outside `std.text` normalizes text. The checker records
    /// the feature for every program that imports the module (ADR 0385).
    fn normalizes(&self) -> bool {
        let normalizing = |name: &str| {
            crate::standard::runtime(name) == Some("unicode")
                || name.strip_prefix("std::text::").is_some_and(|f| {
                    let form = f.strip_prefix("is_").unwrap_or(f);
                    matches!(form, "nfc" | "nfd" | "nfkc" | "nfkd")
                })
        };
        let found = |e: &Expr| {
            e.any(&mut |x: &Expr| match &x.kind {
                ExprKind::Call(n, _) => normalizing(&n.text),
                ExprKind::Var(n) => normalizing(&n.text),
                _ => false,
            })
        };
        self.program
            .functions
            .iter()
            .filter(|f| !f.name.text.starts_with("std::text::"))
            .chain(self.program.impls.iter().flat_map(|i| &i.methods))
            .chain(self.globals.inherited.iter().map(|(_, _, f)| *f))
            .any(|f| {
                f.requires
                    .iter()
                    .chain(&f.ensures)
                    .chain(&f.decreases)
                    .chain([&f.body])
                    .any(found)
            })
    }

    /// Only these closed, compiler-selected runtime features need Cargo.
    pub fn runtime_features(&self) -> Vec<&'static str> {
        // Only modules with external standalone dependencies need Cargo features.
        // The pure-Rust format codecs only need flate2, which `compress` enables.
        let mut features: Vec<&'static str> = self
            .runtime_modules(false)
            .standard
            .iter()
            .map(|&name| {
                if name == "sciformat" {
                    "compress"
                } else {
                    name
                }
            })
            .filter(|&name| {
                !matches!(
                    name,
                    "bytetext"
                        | "discrete"
                        | "cnn"
                        | "eis"
                        | "inference"
                        | "random"
                        | "digest"
                        | "serde"
                ) && (name != "unicode" || self.normalizes())
            })
            .collect();
        features.sort_unstable();
        features.dedup();
        features
    }

    /// Check reachable host operations before packaging. Share the handler
    /// analysis with bootstrap, without generating or compiling Rust source.
    pub fn check_bundle(&self, wasm: bool) -> Fallible<()> {
        self.check_runner(wasm, true)
    }

    /// In-process runs have a host entropy implementation. A standalone
    /// portable bundle cannot call it.
    pub fn check_runner(&self, wasm: bool, standalone: bool) -> Fallible<()> {
        self.entry()?;
        let mut failure = None;
        let reachable = compute_always_answered(self.program, self, |call, mask| {
            let name = call.text.as_str();
            let name = crate::sync_api::tcp_operation(name).unwrap_or(name);
            if failure.is_some()
                || mask & answered_op_bit(name) != 0
                || crate::check::effects::substitutions(name).is_some()
            {
                return;
            }
            let Some((host, _)) = name.split_once('.') else {
                return;
            };
            let unsupported = match host {
                "Fs" | "Env" => wasm,
                "Random" | "Uuid" => {
                    wasm && standalone && matches!(name, "Random.bytes" | "Uuid.v4")
                }
                "C" | "Wit" | "Gc" => true,
                "Io" => {
                    wasm || !matches!(
                        name,
                        "Io.read"
                            | "Io.read_line"
                            | "Io.read_until"
                            | "Io.write"
                            | "Io.flush"
                            | "Io.close"
                    )
                }
                "Cli" => wasm || !matches!(name, "Cli.args" | "Cli.exit" | "Cli.stderr"),
                "Ai" => matches!(
                    name,
                    "Ai.cancel"
                        | "Ai.chat"
                        | "Ai.embed"
                        | "Ai.embed_batch"
                        | "Ai.generate"
                        | "Ai.generate_int"
                        | "Ai.next"
                        | "Ai.rerank"
                        | "Ai.stream"
                        | "Ai.tool"
                ),
                "Db" | "Dns" | "EventStore" | "Http" | "Http2" | "Http3" | "Https" | "Process"
                | "Rpc" | "Serial" | "Signal" | "Smtp" | "Sql" | "Sys" | "Tcp" | "Udp"
                | "WebRtc" | "WebSocket" => true,
                _ => false,
            };
            if unsupported {
                let suffix = if host == "Fs" {
                    " or --target native"
                } else {
                    ""
                };
                failure = Some(Diagnostic::new(
                    "SHK-B001",
                    call.span,
                    format!("{name} requires the native interpreter{suffix}"),
                ));
            }
        });
        for f in &self.program.functions {
            if crate::is_c_import(f) && reachable.contains_key(&(std::ptr::from_ref(f) as usize)) {
                return Err(Diagnostic::new(
                    "SHK-B001",
                    f.name.span,
                    "extern C requires the native interpreter",
                ));
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// ABI of the checked entry point for the development object linker.
    pub fn main_runtime_prefix(&self) -> &'static str {
        match self
            .entry()
            .ok()
            .map(|name| &self.globals.functions[name].result)
        {
            Some(crate::Ty::Result(..)) => "#define SHIKI_MAIN_RESULT 1\n",
            Some(crate::Ty::Option(_)) => "#define SHIKI_MAIN_OPTION 1\n",
            _ => "",
        }
    }

    fn entry(&self) -> Fallible<&str> {
        let main = self
            .globals
            .functions
            .get("main")
            .or_else(|| self.globals.functions.get("@::main"))
            .ok_or_else(|| Diagnostic::new("SHK-N001", Span::default(), "missing main function"))?;
        if !main.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                main.function.name.span,
                "main must take no arguments",
            ));
        }
        Ok(&main.function.name.text)
    }

    /// Produce a standalone compilation unit with the versioned runtime ABI.
    pub fn lower(&self) -> Fallible<String> {
        self.lower_located("")
    }

    /// `lower` with the source table of [`source_table`], so that runtime
    /// errors name the file, line and column (ADR 0128).
    pub fn lower_located(&self, table: &str) -> Fallible<String> {
        let mut code = self.lower_runtime(Some(self.entry()?))?;
        locate(&mut code, table, &self.program.shifted);
        Ok(code)
    }

    /// Use Rust scalars for a closed subset. The entry point and every
    /// function have already passed the same checks as the full backend.
    /// The flag requests LLVM optimization only for direct units with loops.
    /// Generators, async functions and `defer` are rejected only where they
    /// are reachable from the entry (ADR 0090).
    pub fn lower_native(&self) -> Fallible<(String, bool)> {
        self.lower_native_located("")
    }

    /// `lower_native` with the source table of [`source_table`] (ADR 0128).
    pub fn lower_native_located(&self, table: &str) -> Fallible<(String, bool)> {
        self.lower_target(table, false)
    }

    /// `lower_native_located` for a WASI module, which has no file access
    /// (ADR 0183).
    pub fn lower_wasm_located(&self, table: &str) -> Fallible<(String, bool)> {
        self.lower_target(table, true)
    }

    fn lower_target(&self, table: &str, wasm: bool) -> Fallible<(String, bool)> {
        let lowered = self.lower_linked(table, wasm)?;
        Ok((lowered.code, lowered.optimize))
    }

    /// `lower_native_located` or `lower_wasm_located`, with the program's
    /// own part for the runtime library when the program uses the full
    /// runtime (ADR 0220).
    pub fn lower_linked(&self, table: &str, wasm: bool) -> Fallible<Lowered> {
        let name = self.entry()?;
        if let Some((mut code, optimize)) = direct::lower(self, name) {
            locate(&mut code, table, &self.program.shifted);
            return Ok(Lowered {
                code,
                optimize,
                linked: None,
            });
        }
        let (mut code, runtime) = self.lower_parts(Some(name), wasm)?;
        locate(&mut code, table, &self.program.shifted);
        // The library of the program's Cargo features holds every runtime
        // module the program uses (ADR 0230).
        let linked = Some(format!("{LINKED_HEADER}{}{LINKED_ENTRY}", &code[runtime..]));
        code.push_str("fn link(){}\n");
        Ok(Lowered {
            code,
            optimize: false,
            linked,
        })
    }

    /// Why `lower_native` falls back to the full runtime: `None` when the
    /// program compiles to the direct subset, otherwise the first construct
    /// outside it (`shiki build --explain`).
    pub fn explain_native(&self) -> Fallible<Option<(Span, String)>> {
        Ok(direct::explain(self, self.entry()?)
            .map(|(span, reason)| (self.program.origin(span), reason)))
    }

    /// Standalone library source, with no command entry or process exits.
    /// The caller supplies a trap boundary and checked foreign adapters.
    pub fn lower_library(&self) -> Fallible<String> {
        if !self.runtime_features().is_empty() {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "library exports require a standalone runtime without Cargo features",
            ));
        }
        self.lower_runtime(None)
    }

    fn lower_runtime(&self, main: Option<&str>) -> Fallible<String> {
        self.lower_program(main, false)
    }

    fn lower_program(&self, main: Option<&str>, wasm: bool) -> Fallible<String> {
        let (mut out, _) = self.lower_parts(main, wasm)?;
        if main.is_some() {
            // One crate links its own entry points (ADR 0220).
            out.push_str("fn link(){}\n");
        }
        Ok(out)
    }

    /// Whether the program uses file access. The checker records the `Fs`
    /// operations it knows. Those of [`crate::sync_api::file_operation`] are
    /// declarations to it, so their calls are found here (ADR 0381).
    fn uses_files(&self) -> bool {
        let found = |f: &Function| {
            f.body.any(&mut |e: &Expr| {
                let name = match &e.kind {
                    ExprKind::Call(n, _) => &n.text,
                    ExprKind::Var(n) => &n.text,
                    _ => return false,
                };
                crate::sync_api::file_operation(name)
            })
        };
        self.runtime.contains("files")
            || self.program.functions.iter().any(found)
            || self
                .program
                .impls
                .iter()
                .flat_map(|i| &i.methods)
                .any(found)
            || self.globals.inherited.iter().any(|(_, _, f)| found(f))
    }

    /// The runtime modules a program carries: the standard modules it uses,
    /// the codec runtime and file access (ADR 0183).
    fn runtime_modules(&self, wasm: bool) -> Modules {
        let uses_files = self.uses_files();
        let files = uses_files && !wasm;
        let mut standard = self.runtime.clone();
        if uses_files {
            standard.insert("files");
        }
        // Plot and NumPy import byte and image types even for portable operations.
        // Retain their host codecs only for reachable calls.
        // Library builds without an entry must keep all exported roots.
        if self.program.structs.iter().any(|s| {
            matches!(
                s.name.text.as_str(),
                "std::plot::Scene" | "std::numpy::NDArray"
            )
        }) && self
            .program
            .functions
            .iter()
            .any(|f| matches!(f.name.text.as_str(), "main" | "@::main"))
        {
            const CODECS: [&str; 4] = ["binary", "raster", "sciformat", "compress"];
            for codec in CODECS {
                standard.remove(codec);
            }
            compute_always_answered(self.program, self, |name, _| {
                if let Some(feature) = crate::standard::runtime(&name.text)
                    && CODECS.contains(&feature)
                {
                    standard.insert(feature);
                }
            });
        }
        Modules {
            standard,
            codec: !self.globals.codecs.is_empty() || files,
            files,
            entropy: self.runtime.contains("entropy"),
            environment: self.runtime.contains("environment") && !wasm,
        }
    }

    /// The generated code and the length of its leading runtime part, which
    /// depends only on the runtime modules (ADR 0220).
    fn lower_parts(&self, main: Option<&str>, wasm: bool) -> Fallible<(String, usize)> {
        let parts = self.program_parts(main, wasm, false, None)?;
        Ok((parts.code, parts.runtime))
    }

    /// Trusted compiler bootstrap only. The caller supplies bootstrap_host.
    pub fn lower_bootstrap(&self) -> Fallible<String> {
        let mut code = self
            .program_parts(Some(self.entry()?), false, true, None)?
            .code;
        code.push_str("fn link(){}\n");
        locate(&mut code, "", &self.program.shifted);
        Ok(code)
    }

    /// Trusted compiler bootstrap split into balanced submodule files.
    /// The caller supplies `bootstrap_host` in the root file and writes each
    /// `(filename, source)` module beside it.
    pub fn lower_bootstrap_modules(&self, target_chunks: usize) -> Fallible<BootstrapCrate> {
        let mut parts =
            self.program_parts(Some(self.entry()?), false, true, Some(target_chunks.max(1)))?;
        parts.code.push_str("fn link(){}\n");
        locate(&mut parts.code, "", &self.program.shifted);
        Ok(BootstrapCrate {
            root: parts.code,
            modules: parts.modules,
        })
    }

    fn program_parts(
        &self,
        main: Option<&str>,
        wasm: bool,
        bootstrap: bool,
        chunk_modules: Option<usize>,
    ) -> Fallible<ProgramParts> {
        let mut modules = self.runtime_modules(wasm);
        if bootstrap {
            modules.files = false;
            modules.environment = false;
            modules.standard.remove("files");
            modules.standard.remove("environment");
        }
        let (files, entropy, environment) = (modules.files, modules.entropy, modules.environment);
        let mut out = runtime_source(&modules);
        let runtime = out.len();
        let mut funcs = String::new();
        let mut tasks = String::new();
        let mut producers = String::new();
        let mut methods = String::new();
        let mut task_methods = String::new();
        let mut owners = String::new();
        // The owners that `methods` and `task_methods` name.
        let mut owned: HashSet<&str> = HashSet::new();
        // A program lowers only the functions that its entry reaches: the
        // entry and the generated functions of its own source (`T@try_from`,
        // ...) are the roots, and any other function is lowered when emitted
        // code first names it (ADR 0211). A library keeps every function of
        // its own source. Ghost fns are never executed (ADR 0074).
        let root = |f: &Function| {
            // A selected benchmark can be the entry even in an imported file.
            !f.ghost
                && (main.is_some_and(|entry| f.name.text == entry)
                    || (f.name.span.file == 0 && (main.is_none() || f.name.text.contains('@'))))
        };
        let mut lower = Lower {
            bootstrap,
            checked: self,
            locals: HashSet::new(),
            natives: HashMap::new(),
            nodes: nodes(self.program),
            mode: Mode::Sync,
            // Imported modules may also expose privileged async operations.
            // Only queue helpers referenced by emitted code. Removing from
            // imports when scheduled handles mutual recursion and repeats.
            imports: self
                .program
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| !root(f) && !(f.name.span.file == 0 && f.ghost))
                .map(|(i, f)| (f.name.text.as_str(), i))
                .collect(),
            pending: self
                .program
                .functions
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, f)| root(f))
                .map(|(i, _)| i)
                .collect(),
            unsupported: None,
            synchronous: self
                .program
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| !f.asynchronous && !f.extern_c && !f.ghost)
                .map(|(i, f)| (f.name.text.as_str(), i))
                .collect(),
            pure_async: self
                .program
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    f.asynchronous
                        && !crate::sync_api::stub(&f.name.text)
                        && !f.generator
                        && !crate::is_c_import(f)
                        && !f.ghost
                        && f.requires.is_empty()
                        && f.ensures.is_empty()
                        && f.decreases.is_none()
                        && !f.body.any(
                            &mut |e| matches!(&e.kind, ExprKind::Unary(op, _) if op == "await"),
                        )
                })
                .map(|(i, f)| (f.name.text.as_str(), i))
                .collect(),
            coop_sync: HashSet::new(),
            wasm,
            files: self.uses_files(),
            answered: Vec::new(),
            always_answered: compute_always_answered(self.program, self, |_, _| {}),
            current_always_answered: 0,
            floats: !self.uses_gradients(),
            statics: HashMap::new(),
            method_names: HashSet::new(),
            layouts: HashMap::new(),
            tags: HashMap::new(),
            native_structs: Vec::new(),
            struct_ids: HashMap::new(),
            native_sigs: HashMap::new(),
            current_direct_ret: None,
            hoisted_reads: HashMap::new(),
            hoisted_muts: HashMap::new(),
            hoisted_limit: false,
            slice_id: 0,
        };
        lower.dispatch_table();
        lower.prepare_native_structs();
        lower.prepare_native_sigs();
        // Remove hook-shadowed names before computing `coop_sync`, and compute
        // `coop_sync` before lowering impl/trait methods so async methods also
        // call cooperative async mirrors (#311).
        for imp in &self.program.impls {
            for f in &imp.methods {
                if let Some(hook) = self.globals.hooks.get(&(std::ptr::from_ref(f) as usize)) {
                    lower.synchronous.remove(hook.function().as_str());
                    lower.pure_async.remove(hook.function().as_str());
                }
            }
        }
        // The trusted bootstrap compiler is single-threaded CLI code without
        // concurrent `Task.select`/`Task.join` scheduling, so generating
        // cooperative async mirrors (`f{i}_a`) for every looping compiler
        // function nearly doubles generated Rust size and explodes rustc time.
        if !bootstrap {
            lower.coop_sync = compute_coop_sync(self.program, self, &lower.synchronous);
        }
        // Impl methods and inherited trait defaults are lowered only once
        // emitted code can reach them (#225), like functions (ADR 0211).
        // A library keeps every one.
        let mut candidates: Vec<MethodUnit> = Vec::new();
        for (i, imp) in self.program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                let mut unit = MethodUnit::new(format!("m{i}_{j}"), f);
                let id = &unit.id;
                // A standard-trait method runs under its hook name, and every
                // one is callable by name for static dispatch (ADR 0104).
                let hook = self.globals.hooks.get(&(std::ptr::from_ref(f) as usize));
                let task = f.asynchronous && f.effects.async_callback;
                if let Some(hook) = hook {
                    // The hook comes first in `call`, so its name keeps the match.
                    if task {
                        writeln!(unit.tasks, "{:?}=>Box::pin({id}(a,d)),", hook.function())
                            .unwrap();
                    } else {
                        writeln!(unit.funcs, "{:?}=>{id}(a,d),", hook.function()).unwrap();
                    }
                    // `call` finds it by this name, and `hooks::user` builds
                    // the name from the hook's own (ADR 0174).
                    unit.names.push(hook.function());
                    unit.names.push(hook.name.clone());
                }
                if task {
                    // An async method prepares its task (ADR 0200); one of a
                    // built-in type runs under its qualified name (ADR 0174).
                    let (owner, name) =
                        hook.map_or((&imp.target.text, &f.name.text), |h| (&h.owner, &h.name));
                    let id = &unit.id;
                    if owner == "*" {
                        writeln!(
                            unit.wild_task_methods,
                            "(_,{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                        )
                        .unwrap();
                    } else {
                        unit.owners.push(owner.as_str());
                        writeln!(
                            unit.task_methods,
                            "({owner:?},{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                        )
                        .unwrap();
                    }
                    unit.names.push(name.clone());
                } else if hook.is_none_or(|h| h.receiver) {
                    let (owner, name) =
                        hook.map_or((&imp.target.text, &f.name.text), |h| (&h.owner, &h.name));
                    let id = &unit.id;
                    if owner == "*" {
                        writeln!(
                            unit.wild_methods,
                            "(_,{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                        )
                        .unwrap();
                    } else {
                        unit.owners.push(owner.as_str());
                        writeln!(
                            unit.methods,
                            "({owner:?},{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                        )
                        .unwrap();
                    }
                    unit.names.push(name.clone());
                }
                candidates.push(unit);
            }
        }
        // Default method bodies of traits, shared by every impl that does
        // not define them.
        let mut defaults: HashMap<usize, usize> = HashMap::new();
        for (owner, name, f) in &self.globals.inherited {
            let key = std::ptr::from_ref(*f) as usize;
            let next = defaults.len();
            let index = *defaults.entry(key).or_insert_with(|| {
                candidates.push(MethodUnit::new(format!("t{next}"), f));
                candidates.len() - 1
            });
            let unit = &mut candidates[index];
            unit.owners.push(owner.as_str());
            let id = &unit.id;
            if f.asynchronous {
                if owner == "*" {
                    writeln!(
                        unit.wild_task_methods,
                        "(_,{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                    )
                    .unwrap();
                } else {
                    writeln!(
                        unit.task_methods,
                        "({owner:?},{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                    )
                    .unwrap();
                }
            } else if owner == "*" {
                writeln!(
                    unit.wild_methods,
                    "(_,{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                )
                .unwrap();
            } else {
                writeln!(
                    unit.methods,
                    "({owner:?},{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                )
                .unwrap();
            }
            unit.names.push(name.clone());
        }
        // The runtime dispatches some hooks by itself (`@cmp` to compare,
        // `@next` to iterate, `@default` of a tuple's parts): a method under
        // a hook name that the runtime names stays (#225).
        for unit in &mut candidates {
            unit.live = main.is_none()
                || unit.names.iter().any(|n| {
                    n.starts_with('@')
                        && mentions_name(&out[..runtime], n.split('#').next().unwrap_or(n))
                });
        }
        if !self.globals.codecs.is_empty() {
            // Named data shapes, each built on first use (ADR 0204).
            let mut helpers = Vec::new();
            let named = self.codec_named_source(&mut helpers);
            for f in helpers {
                lower.reference(&f);
            }
            let mut entries = String::new();
            for (i, (name, source)) in named.iter().enumerate() {
                writeln!(out, "fn codec_shape_{i}()->codec::Shape{{{source}}}").unwrap();
                writeln!(
                    entries,
                    "({name:?},(Default::default(),codec_shape_{i} as fn()->codec::Shape)),"
                )
                .unwrap();
            }
            writeln!(
                out,
                "type CodecCell=(std::sync::Arc<std::sync::OnceLock<codec::Shape>>,fn()->codec::Shape);\nfn codec_lookup(name:&str)->Option<codec::ShapeRef>{{static CELLS:std::sync::OnceLock<HashMap<&'static str,CodecCell>>=std::sync::OnceLock::new();let cells=CELLS.get_or_init(||HashMap::from([{entries}]));cells.get(name).map(|(cell,build)|codec::ShapeRef::lazy(name,cell.clone(),*build))}}\nfn codec_ref(name:&str)->codec::ShapeRef{{codec_lookup(name).expect(\"checked data shape\")}}"
            )
            .unwrap();
        }
        // A codec runs the functions its schema names (`@serde(default =
        // f)`) by name.
        for schema in self.globals.codecs.values() {
            let mut helpers = Vec::new();
            schema.collect_functions(&mut helpers);
            for f in helpers {
                lower.reference(&f);
            }
        }
        if wasm {
            writeln!(
                out,
                "#[inline(never)]\n#[allow(dead_code)]\nfn __outline<T,F:FnOnce()->T>(f:F)->T{{f()}}"
            )
            .unwrap();
        }
        // Lower what emitted code reaches until nothing new is reached: the
        // functions it names (ADR 0211), then the methods whose names, hook
        // names or units it mentions (#225).
        let mut scanned = runtime;
        let mut chunked_units: Vec<String> = Vec::new();
        let mut scanned_unit = 0usize;
        loop {
            while let Some(i) = lower.pending.pop() {
                let f = &self.program.functions[i];
                if crate::is_c_import(f) {
                    return Err(Diagnostic::new(
                        "SHK-B001",
                        f.name.span,
                        "extern C requires the native interpreter",
                    ));
                }
                if f.asynchronous {
                    writeln!(tasks, "{:?}=>Box::pin(f{i}(a,d)),", f.name.text).unwrap();
                } else {
                    writeln!(funcs, "{:?}=>f{i}(a,d),", f.name.text).unwrap();
                }
                if f.generator {
                    writeln!(
                        producers,
                        "{:?}=>Box::pin(gen{i}(args,d,sink,s)),",
                        f.name.text
                    )
                    .unwrap();
                }
                let producer = f.generator.then_some(i);
                let id = format!("f{i}");
                if chunk_modules.is_some() {
                    let mut body = String::new();
                    lower.unit_body(&mut body, &id, f, producer);
                    chunked_units.push(body);
                } else {
                    lower.unit(&mut out, &id, f, producer);
                }
            }
            let text = &out[scanned..];
            let new_units = &chunked_units[scanned_unit..];
            let mut reached = Vec::new();
            for (k, unit) in candidates.iter_mut().enumerate() {
                if !unit.live
                    && (mentions_id(text, &unit.id)
                        || unit.names.iter().any(|n| mentions_name(text, n))
                        || new_units.iter().any(|body| {
                            mentions_id(body, &unit.id)
                                || unit.names.iter().any(|n| mentions_name(body, n))
                        }))
                {
                    unit.live = true;
                }
                if unit.live && !unit.lowered {
                    unit.lowered = true;
                    reached.push(k);
                }
            }
            scanned = out.len();
            scanned_unit = chunked_units.len();
            if reached.is_empty() {
                break;
            }
            for k in reached {
                let (id, f) = (candidates[k].id.clone(), candidates[k].function);
                if chunk_modules.is_some() {
                    let mut body = String::new();
                    lower.unit_body(&mut body, &id, f, None);
                    chunked_units.push(body);
                } else {
                    lower.unit(&mut out, &id, f, None);
                }
            }
        }
        let mut external_modules: Vec<(String, String)> = Vec::new();
        if let Some(chunk_count) = chunk_modules {
            let total_bytes: usize = chunked_units.iter().map(String::len).sum();
            let target_size = (total_bytes / chunk_count).max(1);
            let mut chunk_buf = String::from("use super::*;\n");
            let mut chunk_bytes = 0usize;
            for body in chunked_units {
                chunk_bytes += body.len();
                chunk_buf.push_str(&body);
                if chunk_bytes >= target_size && external_modules.len() + 1 < chunk_count {
                    let idx = external_modules.len();
                    writeln!(out, "mod chunk_{idx};use chunk_{idx}::*;").unwrap();
                    external_modules.push((
                        format!("chunk_{idx}.rs"),
                        std::mem::replace(&mut chunk_buf, String::from("use super::*;\n")),
                    ));
                    chunk_bytes = 0;
                }
            }
            if chunk_bytes > 0 {
                let idx = external_modules.len();
                writeln!(out, "mod chunk_{idx};use chunk_{idx}::*;").unwrap();
                external_modules.push((format!("chunk_{idx}.rs"), chunk_buf));
            }
        }
        // The arms of the methods lowered, in declaration order: specific
        // owners first, then blanket impls (`*`); hooks come first in `call`.
        let (mut hook_funcs, mut hook_tasks, mut wild_methods, mut wild_task_methods) =
            (String::new(), String::new(), String::new(), String::new());
        for unit in candidates.iter().filter(|u| u.lowered) {
            hook_funcs.push_str(&unit.funcs);
            hook_tasks.push_str(&unit.tasks);
            methods.push_str(&unit.methods);
            wild_methods.push_str(&unit.wild_methods);
            task_methods.push_str(&unit.task_methods);
            wild_task_methods.push_str(&unit.wild_task_methods);
            owned.extend(unit.owners.iter().copied());
        }
        methods.push_str(&wild_methods);
        task_methods.push_str(&wild_task_methods);
        funcs.insert_str(0, &hook_funcs);
        tasks.insert_str(0, &hook_tasks);
        if let Some(error) = lower.unsupported {
            return Err(error);
        }
        // The owner of a variant only selects one of these methods: the
        // variants of an enum without any keep the empty owner, which reaches
        // the same builtin methods (ADR 0211). A tag that `hooks::value_owner`
        // knows keeps its owner too.
        for e in &self.program.enums {
            let builtin = |tag: &str| matches!(tag, "Some" | "None" | "Ok" | "Err" | TUPLE);
            if !owned.contains(e.name.text.as_str())
                && !e.variants.iter().any(|(v, _)| builtin(&v.text))
            {
                continue;
            }
            for (v, _) in &e.variants {
                writeln!(owners, "{:?}=>{:?},", v.text, e.name.text).unwrap();
            }
        }
        // The unboxed Copy structs (`NS{i}`) and record layouts / variant tags,
        // each allocated once (ADR 0233, #269).
        lower.emit_native_structs(&mut out);
        lower.shared_names(&mut out);
        // An operation used as a function value (ADR 0154).
        for op in &self.program.operations {
            writeln!(
                funcs,
                "{0:?}=>finish(perform({0:?},a,d.saturating_sub(1),{1:?})),",
                op.name.text, op.name.span
            )
            .unwrap();
        }
        writeln!(out,r#"
fn dispatch(n:&str,a:Vec<V>,d:usize)->V{{must(call(n,a,d))}}
fn call(n:&str,a:Vec<V>,d:usize)->Fallible<V>{{match n{{ {funcs} _=>unreachable!() }} }}
fn task(n:&str,a:Vec<V>,d:usize)->portable::Job<'static>{{match n{{ {tasks} _=>unreachable!() }} }}
fn producer(n:&str,args:Arc<Captures>,d:usize,sink:Emitter,s:Span)->portable::Job<'static>{{
 match n{{ {producers} _=>unreachable!() }}
}}
fn method(v:V,n:&str,mut a:Vec<V>,d:usize,s:Span)->Eval{{
 let owner=match &v{{ V::Record(t,..)=>t.as_str(), V::Variant(t,..)=>match t.as_str(){{ {owners} _=>"" }},V::Lit(l) if hooks::is_hook(n)=>hooks::literal_owner(l).unwrap_or(""),_=>"" }};
 let owner=if owner.is_empty()&&hooks::qualified(n){{hooks::value_owner(&v).unwrap_or("")}}else{{owner}};
 match (owner,n){{ {methods} _=>builtin(v,n,a,d,s) }}
}}
#[allow(unused_mut,unused_variables)]
fn method_task(v:V,n:&str,mut a:Vec<V>,d:usize)->portable::Job<'static>{{
 let owner=match &v{{ V::Record(t,..)=>t.as_str(), V::Variant(t,..)=>match t.as_str(){{ {owners} _=>"" }},_=>"" }};
 let owner=if owner.is_empty()&&hooks::qualified(n){{hooks::value_owner(&v).unwrap_or("")}}else{{owner}};
 match (owner,n){{ {task_methods} _=>unreachable!("checked async method") }}
}}
"#).unwrap();
        let Some(main) = main else {
            return Ok(ProgramParts {
                code: out,
                runtime,
                modules: external_modules,
            });
        };
        out.push_str(
            r#"
fn fail(d: Diagnostic) -> ! {
    release_files();
    // `Cli.exit` unwound the program (ADR 0209).
    if d.code == "SHK-R011"
        && cli::STATUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&d.span)
        && let Some(code) = d
            .message
            .strip_prefix("CLI requested exit ")
            .and_then(|s| s.parse::<u8>().ok())
    {
        std::process::exit(i32::from(code))
    }
    match shiki_located(d.span.file, d.span.start) {
        Some(at) => eprintln!("{at}: error[{}]: {}", d.code, d.message),
        None => eprintln!(
            "{}:{}:{}: error[{}]: {}",
            d.span.file, d.span.start, d.span.end, d.code, d.message
        ),
    }
    std::process::exit(1)
}
// The main thread ran out of stack below the last call (ADR 0159).
fn stack_trap(site: Span) -> ! {
    fail(Diagnostic::new("SHK-R005", site, "call depth limit exceeded"))
}
"#,
        );
        writeln!(
            out,
            r#"#[unsafe(no_mangle)] pub extern "C" fn shiki_abi_version()->u32{{{}}}"#,
            crate::ABI_VERSION
        )
        .unwrap();
        // The file grants of `--policy FILE`, and the temporary entries the
        // program leaves, removed when it ends (ADR 0183).
        // The random grant of the same policy (ADR 0188).
        // The environment grant too (ADR 0209).
        let grant = [
            (!wasm, "portable::grant_policy();"),
            (files, "host::grant();"),
            (entropy, "entropy::grant();"),
            (environment, "environment::grant();"),
        ]
        .iter()
        .filter(|(used, _)| *used)
        .map(|(_, call)| *call)
        .collect::<String>();
        writeln!(out, "fn grant_files(){{{grant}}}").unwrap();
        if files {
            out.push_str("fn release_files(){host::release()}\n");
        } else {
            out.push_str("fn release_files(){}\n");
        }
        let sig = &self.globals.functions[main];
        if sig.function.asynchronous {
            writeln!(
                out,
                "fn main(){{link();big_stack(shiki_main,stack_trap)}}\nfn shiki_main(){{grant_files();let value=must(portable::block_on(task({main:?},vec![],0)));release_files();"
            )
            .unwrap();
        } else {
            writeln!(
                out,
                "fn main(){{link();big_stack(shiki_main,stack_trap)}}\nfn shiki_main(){{grant_files();let value=dispatch({main:?},vec![],0);release_files();"
            )
            .unwrap();
        }
        // Both entry kinds report any `Err` or `None` from main as SHK-R011 (ADR 0114).
        if matches!(&sig.result, crate::Ty::Result(..)) {
            writeln!(out, r#"if variant(&value,"Err"){{fail(Diagnostic::new("SHK-R011",{:?},part(&value,0).to_string()))}}"#, sig.function.name.span).unwrap();
        } else if matches!(&sig.result, crate::Ty::Option(_)) {
            writeln!(out, r#"if variant(&value,"None"){{fail(Diagnostic::new("SHK-R011",{:?},"main returned None".to_string()))}}"#, sig.function.name.span).unwrap();
        } else {
            out.push_str("let _=value;");
        }
        out.push_str("}\n");
        Ok(ProgramParts {
            code: out,
            runtime,
            modules: external_modules,
        })
    }
}
/// Rust source for the table of an executable's sources (ADR 0128): each
/// file's display path, the byte offsets where its lines start, the offset
/// and extra byte count of each multi-byte character, and its length.
/// `sources` are the paths and texts in file-index order; the line starts
/// follow the CLI's own rule for diagnostics.
pub fn source_table(sources: &[(String, Vec<usize>, &str)]) -> String {
    let mut out = String::from("static SHIKI_SOURCES:&[(&str,&[u32],&[(u32,u8)],u32)]=&[");
    for (path, lines, text) in sources {
        write!(out, "({path:?},&{lines:?},&[").unwrap();
        for (i, c) in text.char_indices().filter(|(_, c)| !c.is_ascii()) {
            write!(out, "({i},{}),", c.len_utf8() - 1).unwrap();
        }
        writeln!(out, "],{}),", text.len()).unwrap();
    }
    out.push_str("];\n");
    out
}

/// Append the source table and the lookup that runtime errors use.
fn locate(code: &mut String, table: &str, shifted: &[(Span, usize)]) {
    if table.is_empty() {
        code.push_str("static SHIKI_SOURCES:&[(&str,&[u32],&[(u32,u8)],u32)]=&[];\n");
    } else {
        code.push_str(table);
    }
    // Moved copies of source text (ADR 0161): file, region and source offset.
    code.push_str("static SHIKI_SHIFTED:&[(usize,usize,usize,usize)]=&[");
    for (r, source) in shifted {
        write!(code, "({},{},{},{source}),", r.file, r.start, r.end).unwrap();
    }
    code.push_str("];\n");
    code.push_str(
        r#"
/// `path:line:column` of a byte offset, as `shiki run` reports it (ADR 0128).
/// `shiki run` asks for byte offsets instead, which it maps itself.
#[cold]
fn shiki_located(file: usize, byte: usize) -> Option<String> {
    if std::env::var_os("SHIKI_RUNTIME_SPANS").is_some() {
        return None;
    }
    let byte = SHIKI_SHIFTED
        .iter()
        .find(|&&(f, lo, hi, _)| f == file && lo <= byte && byte <= hi)
        .map_or(byte, |&(_, lo, _, source)| byte - lo + source);
    let &(path, lines, wide, len) = SHIKI_SOURCES.get(file)?;
    let mut byte = u32::try_from(byte).unwrap_or(u32::MAX).min(len);
    let i = wide.partition_point(|&(at, _)| at < byte);
    if let Some(&(at, extra)) = i.checked_sub(1).map(|i| &wide[i])
        && byte <= at + u32::from(extra)
    {
        byte = at;
    }
    let row = lines.partition_point(|&start| start <= byte).checked_sub(1)?;
    let start = lines[row];
    let first = wide.partition_point(|&(at, _)| at < start);
    let last = wide.partition_point(|&(at, _)| at < byte);
    let extra: u32 = wide[first..last].iter().map(|&(_, e)| u32::from(e)).sum();
    Some(format!("{path}:{}:{}", row + 1, byte - start - extra + 1))
}
"#,
    );
}

impl Lower<'_> {
    /// Discover non-generic, invariant-free structs whose fields are all
    /// unboxed `Copy` types (scalars, nested `Copy` structs, or `Option<Scalar>`).
    fn prepare_native_structs(&mut self) {
        let checked = self.checked;
        loop {
            let mut added = false;
            for s in &checked.program.structs {
                let name = &s.name.text;
                if self.struct_ids.contains_key(name)
                    || !s.generics.is_empty()
                    || checked.globals.guarded(name)
                    || s.fields.len() > 16
                {
                    continue;
                }
                let Some(record_fields) = checked.globals.records.get(name) else {
                    continue;
                };
                if record_fields.len() != s.fields.len() {
                    continue;
                }
                let mut pairs: Vec<(&String, &crate::Ty)> = record_fields.iter().collect();
                pairs.sort_by(|a, b| a.0.cmp(b.0));
                let mut resolved = Vec::with_capacity(pairs.len());
                let mut ok = true;
                for (fname, fty) in pairs {
                    let Some(nty) = self.ty_native(fty) else {
                        ok = false;
                        break;
                    };
                    // Keep struct fields flat `Copy` (Scalar, Struct, or Option<Scalar>).
                    if let NativeTy::Option(inner) = &nty
                        && !matches!(**inner, NativeTy::Scalar(_))
                    {
                        ok = false;
                        break;
                    }
                    resolved.push((fname.clone(), nty));
                }
                if ok {
                    let id = self.native_structs.len();
                    self.struct_ids.insert(name.clone(), id);
                    self.native_structs.push(NativeStruct {
                        name: name.clone(),
                        fields: resolved,
                    });
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
    }

    fn emit_native_structs(&mut self, out: &mut String) {
        let count = self.native_structs.len();
        for idx in 0..count {
            let name = self.native_structs[idx].name.clone();
            let fields = self.native_structs[idx].fields.clone();
            let field_names: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
            let layout = self.layout(&name, &field_names);
            let mut defs = String::new();
            let mut from_fields = String::new();
            let mut into_fields = String::new();
            let mut write_fields = String::new();
            for (slot, (fname, fty)) in fields.iter().enumerate() {
                let rty = self.native_rust(fty);
                write!(defs, "pub(crate) f{slot}:{rty},").unwrap();
                let read_ref = format!("field_in(v,&{layout}.names,{slot},{fname:?})");
                let from_expr = self.native_from_v(fty, &read_ref);
                write!(from_fields, "f{slot}:{from_expr},").unwrap();
                let into_expr = self.native_into_v_at(fty, &format!("self.f{slot}"), "s");
                write!(into_fields, "{into_expr},").unwrap();
                if matches!(fty, NativeTy::Struct(_)) {
                    write!(
                        write_fields,
                        "self.f{slot}.write_to_v(&mut vals[{slot}],s)?;"
                    )
                    .unwrap();
                } else {
                    write!(write_fields, "vals[{slot}]={into_expr};").unwrap();
                }
            }
            writeln!(
                out,
                "#[derive(Clone,Copy)]\npub(crate) struct NS{idx}{{{defs}}}\nimpl NS{idx}{{\n#[inline]\npub(crate) fn from_v(v:&V)->Self{{Self{{{from_fields}}}}}\n#[inline]\npub(crate) fn into_v(self,s:Span)->Fallible<V>{{V::record_from(&{layout},vec![{into_fields}],s)}}\n#[inline]\npub(crate) fn write_to_v(self,dst:&mut V,s:Span)->Fallible<()>{{if let V::Record(_,fields,_)=dst&&Arc::ptr_eq(fields.names(),&{layout}.names){{let vals=Arc::make_mut(fields).values_mut().into_slice();{write_fields}return Ok(());}}*dst=self.into_v(s)?;Ok(())}}\n}}\nimpl Rebind<NS{idx}> for NS{idx}{{#[inline(always)]fn rebind(&self)->NS{idx}{{*self}}}}\nimpl Rebind<NS{idx}> for V{{#[inline(always)]fn rebind(&self)->NS{idx}{{NS{idx}::from_v(self)}}}}"
            )
            .unwrap();
        }
    }

    fn ty_native(&self, ty: &crate::Ty) -> Option<NativeTy> {
        if let Some(s) = self.ty_scalar(ty) {
            return Some(NativeTy::Scalar(s));
        }
        match ty {
            crate::Ty::Named(name, args) if args.is_empty() => {
                self.struct_ids.get(name).copied().map(NativeTy::Struct)
            }
            crate::Ty::Option(inner) => {
                let inner_nt = self.ty_native(inner)?;
                if matches!(inner_nt, NativeTy::Scalar(_) | NativeTy::Struct(_)) {
                    Some(NativeTy::Option(Box::new(inner_nt)))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn native_ty_at(&self, span: Span) -> Option<NativeTy> {
        if self.nodes.get(&span) != Some(&1) {
            return None;
        }
        self.ty_native(self.checked.type_at(span)?)
    }

    fn native_ty_of(&self, e: &Expr) -> Option<NativeTy> {
        if self.checked.rewrite(e).is_some() {
            return None;
        }
        self.native_ty_at(e.span)
    }

    fn native_rust(&self, ty: &NativeTy) -> String {
        match ty {
            NativeTy::Scalar(s) => s.rust().into(),
            NativeTy::Struct(i) => format!("NS{i}"),
            NativeTy::Option(inner) => format!("Option<{}>", self.native_rust(inner)),
        }
    }

    fn native_from_v(&self, ty: &NativeTy, v_ref: &str) -> String {
        match ty {
            NativeTy::Scalar(s) => format!("{}({v_ref})", s.read()),
            NativeTy::Struct(i) => format!("NS{i}::from_v({v_ref})"),
            NativeTy::Option(inner) => format!(
                "{{let _ov={v_ref};if variant(_ov,\"Some\"){{Some({})}}else{{None}}}}",
                self.native_from_v(inner, "part(_ov,0)")
            ),
        }
    }

    fn native_into_v(&self, ty: &NativeTy, expr: &str, s: Span) -> String {
        self.native_into_v_at(ty, expr, &format!("{s:?}"))
    }

    fn native_into_v_at(&self, ty: &NativeTy, expr: &str, span_code: &str) -> String {
        match ty {
            NativeTy::Scalar(sc) => sc.wrap(expr),
            NativeTy::Struct(_) => format!("({expr}).into_v({span_code})?"),
            NativeTy::Option(inner) => format!(
                "match {expr}{{Some(_v)=>V::wrap(\"Some\",{},{span_code})?,None=>V::none()}}",
                self.native_into_v_at(inner, "_v", span_code)
            ),
        }
    }

    /// Precompute native typed signatures (`{id}_n`) for synchronous functions,
    /// impl methods, and trait default methods so direct calls avoid boxing
    /// scalar arguments and return values (#269).
    fn prepare_native_sigs(&mut self) {
        let checked = self.checked;
        for (i, f) in checked.program.functions.iter().enumerate() {
            if crate::bytes::intrinsic(&f.name.text).is_some() {
                continue;
            }
            if let Some(sig) = self.native_sig_for(f) {
                self.native_sigs.insert(format!("f{i}"), sig);
            }
        }
        for (i, imp) in checked.program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                if let Some(sig) = self.native_sig_for(f) {
                    self.native_sigs.insert(format!("m{i}_{j}"), sig);
                }
            }
        }
        let mut defaults: HashMap<usize, usize> = HashMap::new();
        for (_, _, f) in &checked.globals.inherited {
            let next = defaults.len();
            let k = *defaults
                .entry(std::ptr::from_ref(*f) as usize)
                .or_insert(next);
            let id = format!("t{k}");
            if !self.native_sigs.contains_key(&id)
                && let Some(sig) = self.native_sig_for(f)
            {
                self.native_sigs.insert(id, sig);
            }
        }
    }

    fn native_sig_for(&self, f: &Function) -> Option<NativeSig> {
        if f.asynchronous
            || f.generator
            || f.extern_c
            || f.ghost
            || !f.requires.is_empty()
            || !f.ensures.is_empty()
            || f.decreases.is_some()
        {
            return None;
        }
        let natives = self.native_locals(f.params.iter().map(|(n, _)| n), &f.body);
        let params: Vec<Option<NativeTy>> = f
            .params
            .iter()
            .map(|(n, _)| natives.get(&n.span).cloned())
            .collect();
        let ret = if f.generics.is_empty() {
            // Prefer the checker's resolved body type (handles module-qualified
            // struct names & Option[T]), falling back to AST return annotation.
            self.checked
                .type_at(f.body.span)
                .filter(|_| self.nodes.get(&f.body.span) == Some(&1))
                .and_then(|ty| self.ty_native(ty))
                .or_else(|| match &f.result {
                    Some(Type::Named(n, args)) if args.is_empty() => match n.text.as_str() {
                        "Int" => Some(NativeTy::Scalar(Scalar::Int)),
                        "F64" if self.floats => Some(NativeTy::Scalar(Scalar::Float)),
                        "Bool" => Some(NativeTy::Scalar(Scalar::Bool)),
                        "Char" => Some(NativeTy::Scalar(Scalar::Char)),
                        other => self.struct_ids.get(other).copied().map(NativeTy::Struct),
                    },
                    Some(Type::Named(n, args)) if n.text == "Option" && args.len() == 1 => {
                        match &args[0] {
                            Type::Named(inner, iargs) if iargs.is_empty() => {
                                let inner_nt = match inner.text.as_str() {
                                    "Int" => Some(NativeTy::Scalar(Scalar::Int)),
                                    "F64" if self.floats => Some(NativeTy::Scalar(Scalar::Float)),
                                    "Bool" => Some(NativeTy::Scalar(Scalar::Bool)),
                                    "Char" => Some(NativeTy::Scalar(Scalar::Char)),
                                    other => {
                                        self.struct_ids.get(other).copied().map(NativeTy::Struct)
                                    }
                                }?;
                                Some(NativeTy::Option(Box::new(inner_nt)))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                })
        } else {
            None
        };
        let mut count = 0usize;
        let mut recursive = false;
        let mut has_non_return_flow = false;
        let mut has_return = false;
        let mut non_leaf = false;
        let self_name = f.name.text.as_str();
        let mut local_names: HashSet<String> =
            f.params.iter().map(|(n, _)| n.text.clone()).collect();
        f.body.any(&mut |e| {
            match &e.kind {
                ExprKind::Block(stmts, _) => {
                    if self.wasm && should_outline_block(stmts) {
                        has_non_return_flow = true;
                    }
                    for st in stmts {
                        match st {
                            Statement::Let { name, .. } => {
                                local_names.insert(name.text.clone());
                            }
                            Statement::Bind(p, ..) => {
                                for b in p.bindings() {
                                    local_names.insert(b.text.clone());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                ExprKind::For(p, ..) => {
                    for b in p.bindings() {
                        local_names.insert(b.text.clone());
                    }
                }
                ExprKind::Match(_, arms) => {
                    for arm in arms {
                        for b in arm.pattern.bindings() {
                            local_names.insert(b.text.clone());
                        }
                    }
                }
                _ => {}
            }
            false
        });
        #[allow(clippy::too_many_arguments)]
        fn scan(
            this: &Lower<'_>,
            root: &Expr,
            local_names: &HashSet<String>,
            self_name: &str,
            count: &mut usize,
            recursive: &mut bool,
            has_non_return_flow: &mut bool,
            has_return: &mut bool,
            non_leaf: &mut bool,
        ) {
            let checked = this.checked;
            root.any(&mut |e| {
                if let Some(rewritten) = checked.rewrite(e) {
                    scan(
                        this,
                        rewritten,
                        local_names,
                        self_name,
                        count,
                        recursive,
                        has_non_return_flow,
                        has_return,
                        non_leaf,
                    );
                    return false;
                }
                *count += 1;
                use ExprKind::*;
                match &e.kind {
                    Closure(_) => {
                        *non_leaf = true;
                        *has_non_return_flow = true;
                    }
                    Return(_) => {
                        *has_return = true;
                    }
                    Try(_) | Break(..) | Continue(_) => {
                        *has_non_return_flow = true;
                    }
                    Unary(op, _) if matches!(op.as_str(), "defer" | "errdefer") => {
                        *has_non_return_flow = true;
                        *non_leaf = true;
                    }
                    While(_, spec, _) => {
                        *non_leaf = true;
                        if spec.form == LoopForm::Loop
                            || !spec.invariants.is_empty()
                            || spec.decreases.is_some()
                        {
                            *has_non_return_flow = true;
                        }
                    }
                    For(_, items, spec, _) => {
                        *non_leaf = true;
                        if this.counted(items, spec).is_none()
                            && this.chars_of(items, spec).is_none()
                            && this.walked(items, spec).is_none()
                        {
                            *has_non_return_flow = true;
                        }
                    }
                    Apply(..) => {
                        *non_leaf = true;
                        *has_non_return_flow = true;
                    }
                    Struct(n, _) | Validated(n, _) => {
                        if !this.struct_ids.contains_key(&n.text) {
                            *non_leaf = true;
                        }
                    }
                    Update(..) => {
                        if !matches!(this.native_ty_of(e), Some(NativeTy::Struct(_))) {
                            *non_leaf = true;
                        }
                    }
                    DefaultStruct(..) | Array(..) | Construct(..) => {
                        *non_leaf = true;
                    }
                    Call(n, _) => {
                        if n.text == self_name {
                            *recursive = true;
                        }
                        if checked.globals.erased_call(e) {
                            return false;
                        }
                        if n.text == "Some"
                            && !local_names.contains("Some")
                            && !checked.globals.functions.contains_key("Some")
                        {
                            if !matches!(this.native_ty_of(e), Some(NativeTy::Option(_))) {
                                *non_leaf = true;
                            }
                        } else {
                            *non_leaf = true;
                            let is_direct_sync = !local_names.contains(n.text.as_str())
                                && !checked.globals.codecs.contains_key(&n.span)
                                && !checked.globals.operations.contains_key(n.text.as_str())
                                && crate::standard::runtime(&n.text).is_none()
                                && (this.synchronous.contains_key(n.text.as_str())
                                    || n.text == TUPLE);
                            if !is_direct_sync {
                                *has_non_return_flow = true;
                            }
                        }
                    }
                    Method(v, n, a) => {
                        if n.text == self_name {
                            *recursive = true;
                        }
                        let no_id = !checked.globals.identities.contains_key(&n.span);
                        let pure_scalar_method = a.is_empty()
                            && no_id
                            && !this.method_names.contains(&n.text)
                            && ((n.text == "to_f64"
                                && this.scalar(e) == Some(Scalar::Float)
                                && this.scalar(v) == Some(Scalar::Int))
                                || (n.text == "to_int"
                                    && this.scalar(e) == Some(Scalar::Int)
                                    && this.scalar(v) == Some(Scalar::Char))
                                || (this.scalar(v) == Some(Scalar::Float)
                                    && ((this.scalar(e) == Some(Scalar::Float)
                                        && matches!(
                                            n.text.as_str(),
                                            "sqrt"
                                                | "abs"
                                                | "floor"
                                                | "ceil"
                                                | "round"
                                                | "trunc"
                                                | "signum"
                                                | "exp"
                                                | "sin"
                                                | "cos"
                                                | "tanh"
                                                | "cbrt"
                                                | "exp2"
                                                | "ln"
                                                | "log2"
                                                | "log10"
                                                | "tan"
                                                | "asin"
                                                | "acos"
                                                | "atan"
                                                | "sinh"
                                                | "cosh"
                                        ))
                                        || (n.text == "to_int"
                                            && matches!(
                                                this.native_ty_of(e),
                                                Some(NativeTy::Option(_))
                                            ))))
                                || (matches!(this.native_ty_of(v), Some(NativeTy::Option(_)))
                                    && ((n.text == "unwrap" && this.native_ty_of(e).is_some())
                                        || (matches!(n.text.as_str(), "is_some" | "is_none")
                                            && this.scalar(e) == Some(Scalar::Bool)))));
                        let pure_len_method = a.is_empty()
                            && no_id
                            && !this.method_names.contains(&n.text)
                            && this.scalar(e) == Some(Scalar::Int)
                            && matches!(&v.kind, Var(x) if local_names.contains(x.text.as_str()) && !checked.globals.moves.contains(&x.span))
                            && this.nodes.get(&v.span) == Some(&1)
                            && ((n.text == "len"
                                && matches!(
                                    checked.type_at(v.span),
                                    Some(crate::Ty::Array(_) | crate::Ty::Sized(..))
                                ))
                                || (matches!(n.text.as_str(), "len" | "byte_len")
                                    && matches!(checked.type_at(v.span), Some(crate::Ty::String))));
                        let is_static_method = !n.text.starts_with('@')
                            && no_id
                            && this.static_method(v, &n.text).is_some();
                        if !pure_scalar_method && !pure_len_method {
                            *non_leaf = true;
                            if !is_static_method {
                                *has_non_return_flow = true;
                            }
                        }
                    }
                    Binary(_, l, r) if this.scalar(l).is_none() || this.scalar(r).is_none() => {
                        *non_leaf = true;
                    }
                    _ => {}
                }
                false
            });
        }
        scan(
            self,
            &f.body,
            &local_names,
            self_name,
            &mut count,
            &mut recursive,
            &mut has_non_return_flow,
            &mut has_return,
            &mut non_leaf,
        );
        let inline = !recursive && count <= 60;
        let direct_return = !has_non_return_flow;
        let leaf = inline && direct_return && !non_leaf;
        let _ = has_return;
        if params.iter().any(|p| p.is_some()) || ret.is_some() || inline {
            Some(NativeSig {
                params,
                ret,
                inline,
                leaf,
                direct_return,
            })
        } else {
            None
        }
    }

    /// The arms of the generated `method`, in its order: which function
    /// each receiver type and method name selects, so that a call on a
    /// receiver of a known type runs it directly, and the names that leave
    /// a call to the built-in methods (ADR 0231).
    fn dispatch_table(&mut self) {
        let checked = self.checked;
        let arm = |this: &mut Self, owner: &str, name: &str, id: Option<String>| {
            this.method_names.insert(name.to_owned());
            this.statics
                .entry((owner.to_owned(), name.to_owned()))
                .or_insert(id);
        };
        for (i, imp) in checked.program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                let hook = checked.globals.hooks.get(&(std::ptr::from_ref(f) as usize));
                if f.asynchronous && f.effects.async_callback || !hook.is_none_or(|h| h.receiver) {
                    continue;
                }
                let (owner, name) =
                    hook.map_or((&imp.target.text, &f.name.text), |h| (&h.owner, &h.name));
                let id = (hook.is_none() && !f.asynchronous).then(|| format!("m{i}_{j}"));
                arm(self, owner, name, id);
            }
        }
        let mut defaults: HashMap<usize, usize> = HashMap::new();
        for (owner, name, f) in &checked.globals.inherited {
            let next = defaults.len();
            let k = *defaults
                .entry(std::ptr::from_ref(*f) as usize)
                .or_insert(next);
            if !f.asynchronous {
                arm(self, owner, name, Some(format!("t{k}")));
            }
        }
    }

    /// Whether method `name` of `e` is a built-in one because `e` is a
    /// collection, such as an array or a map: the generated `method`
    /// selects a user method for a collection only under a trait's
    /// qualified name (ADR 0174) or from a blanket impl.
    fn collection(&self, e: &Expr, name: &str) -> bool {
        use crate::Ty::*;
        !crate::hooks::qualified(name)
            && !self
                .statics
                .contains_key(&("*".to_owned(), name.to_owned()))
            && self.nodes.get(&e.span) == Some(&1)
            && matches!(
                self.checked.type_at(e.span),
                Some(
                    Array(_)
                        | Sized(..)
                        | Map(..)
                        | Set(_)
                        | Deque(_)
                        | BinaryHeap(_)
                        | EnumSet(_)
                        | EnumMap(..)
                )
            )
    }

    /// The scalar type of `e`, if the generated code may compute it as a
    /// Rust scalar (ADR 0231).
    fn scalar(&self, e: &Expr) -> Option<Scalar> {
        if self.checked.rewrite(e).is_some() {
            return None;
        }
        self.scalar_at(e.span)
    }

    /// The scalar type recorded at `span`, for an expression or a
    /// declaration.
    fn scalar_at(&self, span: Span) -> Option<Scalar> {
        if self.nodes.get(&span) != Some(&1) {
            return None;
        }
        self.ty_scalar(self.checked.type_at(span)?)
    }

    /// The scalar of the type `ty`, if values of it may be Rust scalars.
    fn ty_scalar(&self, ty: &crate::Ty) -> Option<Scalar> {
        match ty {
            crate::Ty::Int => Some(Scalar::Int),
            crate::Ty::F64 if self.floats => Some(Scalar::Float),
            crate::Ty::Bool => Some(Scalar::Bool),
            crate::Ty::Char => Some(Scalar::Char),
            _ => None,
        }
    }

    /// The scalar element type of the array of type `ty`.
    fn element_scalar(&self, ty: &crate::Ty) -> Option<Scalar> {
        let crate::Ty::Array(t) = ty else {
            return None;
        };
        self.ty_scalar(t)
    }

    /// Whether `items` is `s.chars()` on a `String` expression, so `for c in s.chars()`
    /// can iterate Rust `char`s directly without an iterator pipeline (#269).
    fn chars_of<'e>(&self, items: &'e Expr, spec: &LoopSpec) -> Option<&'e Expr> {
        if !spec.invariants.is_empty()
            || spec.decreases.is_some()
            || self.checked.rewrite(items).is_some()
        {
            return None;
        }
        let ExprKind::Method(s, m, args) = &items.kind else {
            return None;
        };
        (args.is_empty()
            && m.text == "chars"
            && !self.checked.globals.identities.contains_key(&m.span)
            && !self.method_names.contains("chars")
            && self.nodes.get(&s.span) == Some(&1)
            && matches!(self.checked.type_at(s.span), Some(crate::Ty::String)))
        .then_some(s.as_ref())
    }

    /// The scalar element type of the array a `for` loop walks, when the
    /// loop may walk it by index (ADR 0231).
    fn walked(&self, items: &Expr, spec: &LoopSpec) -> Option<Scalar> {
        if !spec.invariants.is_empty()
            || spec.decreases.is_some()
            || self.checked.rewrite(items).is_some()
            || self.nodes.get(&items.span) != Some(&1)
        {
            return None;
        }
        self.element_scalar(self.checked.type_at(items.span)?)
    }

    /// The scalar element type of the array that the local `n` holds, for
    /// an element assignment `n[i] = ..` (ADR 0231).
    fn local_elements(&self, n: &Name) -> Option<Scalar> {
        if !self.locals.contains(&n.text) || self.native_local_ty(n).is_some() {
            return None;
        }
        let declared = self.checked.definition(n.span)?;
        if self.nodes.get(&declared) != Some(&1) {
            return None;
        }
        self.element_scalar(self.checked.type_at(declared)?)
    }

    /// The unboxed struct id (`NS{i}`) of the `Array[Struct]` local `n` holds,
    /// for in-place element writes `n[i] = s` (#269).
    fn local_struct_elements(&self, n: &Name) -> Option<usize> {
        if !self.locals.contains(&n.text) || self.native_local_ty(n).is_some() {
            return None;
        }
        let declared = self.checked.definition(n.span)?;
        if self.nodes.get(&declared) != Some(&1) {
            return None;
        }
        let crate::Ty::Array(elem) = self.checked.type_at(declared)? else {
            return None;
        };
        match self.ty_native(elem)? {
            NativeTy::Struct(id) => Some(id),
            _ => None,
        }
    }

    /// The unboxed native type of the Rust variable that holds the local `n`
    /// reads or assigns, if it holds a Rust scalar, `Copy` struct, or `Option`
    /// instead of a `V` (#269).
    fn native_local_ty(&self, n: &Name) -> Option<NativeTy> {
        if self.natives.is_empty() {
            return None;
        }
        self.natives.get(&self.checked.definition(n.span)?).cloned()
    }

    /// The scalar type of the Rust variable that holds the local `n`
    /// reads or assigns, if it holds a Rust scalar instead of a value.
    fn native_local(&self, n: &Name) -> Option<Scalar> {
        match self.native_local_ty(n)? {
            NativeTy::Scalar(s) => Some(s),
            _ => None,
        }
    }

    /// The `for` loops that count over a range of Ints natively.
    fn counted<'e>(
        &self,
        items: &'e Expr,
        spec: &LoopSpec,
    ) -> Option<(&'e str, &'e Expr, &'e Expr)> {
        if !spec.invariants.is_empty() || spec.decreases.is_some() {
            return None;
        }
        let ExprKind::Binary(op, lo, hi) = &items.kind else {
            return None;
        };
        (matches!(op.as_str(), "..<" | "..=")
            && self.checked.rewrite(items).is_none()
            && self.scalar(lo) == Some(Scalar::Int)
            && self.scalar(hi) == Some(Scalar::Int))
        .then_some((op.as_str(), &**lo, &**hi))
    }

    /// The declarations of a function body, and of its parameters, that
    /// the generated code may hold as Rust scalars, `Copy` structs (`NS{i}`),
    /// or `Option<Copy>`: a `let`, parameter, pattern bind (outside `Or`), or
    /// `for` loop variable, bound nowhere else and used by no closure
    /// (ADR 0231, #269).
    fn native_locals<'n>(
        &self,
        params: impl Iterator<Item = &'n Name>,
        body: &Expr,
    ) -> HashMap<Span, NativeTy> {
        let mut candidates = HashMap::new();
        let mut captured = HashSet::new();
        let mut or_bindings = HashSet::new();
        let mut collect_pat = |p: &Pattern, out: &mut HashMap<Span, NativeTy>| {
            fn walk_pat(
                this: &Lower<'_>,
                p: &Pattern,
                out: &mut HashMap<Span, NativeTy>,
                or_bindings: &mut HashSet<Span>,
            ) {
                match &p.kind {
                    PatKind::Bind(n) => {
                        if let Some(ty) = this.native_ty_at(n.span) {
                            out.insert(n.span, ty);
                        }
                    }
                    PatKind::At(n, inner) => {
                        if let Some(ty) = this.native_ty_at(n.span) {
                            out.insert(n.span, ty);
                        }
                        walk_pat(this, inner, out, or_bindings);
                    }
                    PatKind::Variant(_, ps) => {
                        for sub in ps {
                            walk_pat(this, sub, out, or_bindings);
                        }
                    }
                    PatKind::Struct(_, fields, _) => {
                        for (_, sub) in fields {
                            walk_pat(this, sub, out, or_bindings);
                        }
                    }
                    PatKind::Slice(prefix, rest, suffix) => {
                        for sub in prefix.iter().chain(suffix).chain(rest.as_deref()) {
                            walk_pat(this, sub, out, or_bindings);
                        }
                    }
                    PatKind::StrPrefix(_, rest) => walk_pat(this, rest, out, or_bindings),
                    // Skip `Or` alternatives so all branches produce uniform tuple types,
                    // and record their binding spans so desugared `mut` rebinds stay boxed too.
                    PatKind::Or(alts) => {
                        for alt in alts {
                            for n in alt.bindings() {
                                or_bindings.insert(n.span);
                            }
                        }
                    }
                    PatKind::Wild | PatKind::Lit(_) | PatKind::Range(..) => {}
                }
            }
            walk_pat(self, p, out, &mut or_bindings);
        };
        for n in params {
            if let Some(ty) = self.native_ty_at(n.span) {
                candidates.insert(n.span, ty);
            }
        }
        let checked = self.checked;
        body.any(&mut |e| {
            match &e.kind {
                ExprKind::Block(stmts, _) => {
                    for st in stmts {
                        match st {
                            Statement::Let { name, .. } => {
                                if let Some(ty) = self.native_ty_at(name.span) {
                                    candidates.insert(name.span, ty);
                                }
                            }
                            Statement::Bind(p, ..) => {
                                collect_pat(p, &mut candidates);
                            }
                            _ => {}
                        }
                    }
                }
                ExprKind::For(p, items, spec, _) => {
                    if let PatKind::Bind(n) = &p.kind {
                        if self.counted(items, spec).is_some() {
                            candidates.insert(n.span, NativeTy::Scalar(Scalar::Int));
                        } else if self.chars_of(items, spec).is_some()
                            && self.scalar_at(n.span) == Some(Scalar::Char)
                        {
                            candidates.insert(n.span, NativeTy::Scalar(Scalar::Char));
                        } else if let Some(ty) = self.walked(items, spec)
                            && self.scalar_at(n.span) == Some(ty)
                        {
                            candidates.insert(n.span, NativeTy::Scalar(ty));
                        } else {
                            collect_pat(p, &mut candidates);
                        }
                    } else {
                        collect_pat(p, &mut candidates);
                    }
                }
                ExprKind::Match(_, arms) => {
                    for arm in arms {
                        collect_pat(&arm.pattern, &mut candidates);
                    }
                }
                ExprKind::Closure(c) => {
                    c.body.any(&mut |x| {
                        match &x.kind {
                            ExprKind::Var(n) => captured.extend(checked.definition(n.span)),
                            ExprKind::Block(stmts, _) => {
                                for st in stmts {
                                    if let Statement::Assign(n, ..) = st {
                                        captured.extend(checked.definition(n.span));
                                    }
                                }
                            }
                            _ => {}
                        }
                        false
                    });
                }
                _ => {}
            }
            false
        });
        candidates.retain(|span, _| {
            self.nodes.get(span) == Some(&1)
                && !captured.contains(span)
                && !or_bindings.contains(span)
        });
        candidates
    }

    /// Rust code computing `e`, of unboxed native type `ty`, as its Rust type
    /// (`i64`/`f64`/`bool`/`char`, `NS{i}`, or `Option<...>`).
    fn native_val(&mut self, e: &Expr, ty: &NativeTy) -> String {
        if let Some(replacement) = self.checked.rewrite(e) {
            return self.native_val(replacement, ty);
        }
        use ExprKind::*;
        let s = e.span;
        if let Return(x) = &e.kind {
            if let Some(ref ret_ty) = self.current_direct_ret.clone() {
                let val = match (ret_ty, x.as_deref()) {
                    (Some(nty), Some(ex)) => self.native_val(ex, nty),
                    (None, opt) => self.opt(opt),
                    (Some(_), None) => unreachable!("checked return value"),
                };
                return format!("{{return Ok({val});unreachable!()}}");
            }
            return format!(
                "{{return Err(Flow::Return({}));unreachable!()}}",
                self.opt(x.as_deref())
            );
        }
        match ty {
            NativeTy::Scalar(sc) => self.native(e, *sc),
            NativeTy::Struct(sid) => {
                let sid = *sid;
                match &e.kind {
                    Var(n) if self.native_local_ty(n) == Some(NativeTy::Struct(sid)) => {
                        local(&n.text)
                    }
                    Var(n) if self.locals.contains(&n.text) => {
                        format!("NS{sid}::from_v(&{})", local(&n.text))
                    }
                    Struct(n, fields) | Validated(n, fields)
                        if self.struct_ids.get(&n.text) == Some(&sid)
                            && !self.checked.globals.enum_map_slots.contains_key(&n.span) =>
                    {
                        let spec = self.native_structs[sid].fields.clone();
                        if fields.len() == spec.len() {
                            let mut code = String::from("{");
                            let mut by_slot = vec![String::new(); spec.len()];
                            for (k, (fname, fexpr)) in fields.iter().enumerate() {
                                if let Ok(slot) =
                                    spec.binary_search_by(|(sf, _)| sf.as_str().cmp(&fname.text))
                                {
                                    let fty = &spec[slot].1;
                                    let rty = self.native_rust(fty);
                                    let val = self.native_val(fexpr, fty);
                                    write!(code, "let a{k}:{rty}={val};").unwrap();
                                    by_slot[slot] = format!("f{slot}:a{k},");
                                }
                            }
                            let init: String = by_slot.into_iter().collect();
                            write!(code, "NS{sid}{{{init}}}}}").unwrap();
                            return code;
                        }
                        format!("NS{sid}::from_v(&({}))", self.expr(e))
                    }
                    Update(_, fields, base) => {
                        let spec = self.native_structs[sid].fields.clone();
                        let mut code = String::from("{");
                        let mut assigns = String::new();
                        for (k, (fname, fexpr)) in fields.iter().enumerate() {
                            if let Ok(slot) =
                                spec.binary_search_by(|(sf, _)| sf.as_str().cmp(&fname.text))
                            {
                                let fty = &spec[slot].1;
                                let rty = self.native_rust(fty);
                                let val = self.native_val(fexpr, fty);
                                write!(code, "let u{k}:{rty}={val};").unwrap();
                                write!(assigns, "_b.f{slot}=u{k};").unwrap();
                            }
                        }
                        let base_val = self.native_val(base, &NativeTy::Struct(sid));
                        write!(code, "let mut _b:NS{sid}={base_val};{assigns}_b}}").unwrap();
                        code
                    }
                    Field(base, f)
                        if let Some(NativeTy::Struct(bsid)) = self.native_ty_of(base) =>
                    {
                        let spec = self.native_structs[bsid].fields.clone();
                        if let Ok(slot) = spec.binary_search_by(|(sf, _)| sf.as_str().cmp(&f.text))
                        {
                            let bval = self.native_val(base, &NativeTy::Struct(bsid));
                            return format!("({bval}).f{slot}");
                        }
                        format!("NS{sid}::from_v(&({}))", self.expr(e))
                    }
                    Index(a, i)
                        if let Var(n) = &a.kind
                            && self.locals.contains(&n.text)
                            && self.native_local_ty(n).is_none()
                            && !self.moved(a)
                            && self.nodes.get(&a.span) == Some(&1)
                            && matches!(self.checked.type_at(a.span), Some(crate::Ty::Array(_)))
                            && self.scalar(i) == Some(Scalar::Int)
                            && crate::eval::cannot_assign(i) =>
                    {
                        let index = self.native(i, Scalar::Int);
                        format!(
                            "NS{sid}::from_v(item_ref(&{},{index},{:?})?)",
                            local(&n.text),
                            i.span
                        )
                    }
                    Call(n, a)
                        if !self.locals.contains(n.text.as_str())
                            && !self.checked.globals.codecs.contains_key(&n.span)
                            && !self.checked.globals.erased_call(e)
                            && !self.checked.globals.operations.contains_key(n.text.as_str())
                            && crate::standard::runtime(&n.text).is_none()
                            && let Some(&i) = self.synchronous.get(n.text.as_str())
                            && !(self.mode == Mode::Task && self.coop_sync.contains(&i))
                            && let Some(sig) = self.native_sigs.get(&format!("f{i}")).cloned()
                            && sig.ret.as_ref() == Some(ty)
                            && sig.params.len() == a.len() =>
                    {
                        self.reference(&n.text);
                        self.call_native_fn(s, &format!("f{i}"), a, &sig)
                    }
                    Method(v, n, a)
                        if a.is_empty()
                            && n.text == "unwrap"
                            && !self.method_names.contains("unwrap")
                            && !self.checked.globals.identities.contains_key(&n.span)
                            && let Some(NativeTy::Option(inner)) = self.native_ty_of(v)
                            && *inner == NativeTy::Struct(sid) =>
                    {
                        let opt = self.native_val(v, &NativeTy::Option(inner));
                        format!("({opt}).ok_or_else(||unwrap_none({s:?}))?")
                    }
                    Method(v, n, a)
                        if !self.checked.globals.identities.contains_key(&n.span)
                            && !n.text.starts_with('@')
                            && let Some(id) = self.static_method(v, &n.text)
                            && let Some(sig) = self.native_sigs.get(&id).cloned()
                            && sig.ret.as_ref() == Some(ty)
                            && sig.params.len() == a.len() + 1 =>
                    {
                        self.call_native_method(&id, v, a, &sig)
                    }
                    Block(stmts, Some(tail))
                        if !stmts.iter().any(|st| {
                            matches!(st, Statement::Discard(Expr { kind: Unary(op, _), .. }) if matches!(op.as_str(), "defer" | "errdefer"))
                        }) =>
                    {
                        let saved = self.locals.clone();
                        let mut code = String::from("{\n");
                        for st in stmts {
                            writeln!(code, "{}", self.stmt(st)).unwrap();
                        }
                        write!(code, "{}}}", self.native_val(tail, ty)).unwrap();
                        self.locals = saved;
                        code
                    }
                    If(c, y, Some(n)) => {
                        let c = self.condition(c);
                        let y = self.native_val(y, ty);
                        let n = self.native_val(n, ty);
                        format!("(if {c}{{{y}}}else{{{n}}})")
                    }
                    Match(v, arms)
                        if let Some(code) = self.option_match(v, arms, Some(ty)) =>
                    {
                        code
                    }
                    _ => format!("NS{sid}::from_v(&({}))", self.expr(e)),
                }
            }
            NativeTy::Option(inner) => match &e.kind {
                Var(n) if self.native_local_ty(n).as_ref() == Some(ty) => local(&n.text),
                Var(n) if n.text == "None" && !self.locals.contains("None") => "None".into(),
                Call(n, a)
                    if n.text == "Some"
                        && a.len() == 1
                        && !self.locals.contains("Some")
                        && !self.checked.globals.functions.contains_key("Some") =>
                {
                    format!("Some({})", self.native_val(&a[0], inner))
                }
                Method(x, n, a)
                    if a.is_empty()
                        && n.text == "to_int"
                        && **inner == NativeTy::Scalar(Scalar::Int)
                        && self.scalar(x) == Some(Scalar::Float)
                        && !self.method_names.contains("to_int")
                        && !self.checked.globals.identities.contains_key(&n.span) =>
                {
                    format!(
                        "({{let _x={};((i64::MIN as f64..-(i64::MIN as f64)).contains(&_x)).then_some(_x as i64)}})",
                        self.native(x, Scalar::Float)
                    )
                }
                Call(n, a)
                    if !self.locals.contains(n.text.as_str())
                        && !self.checked.globals.codecs.contains_key(&n.span)
                        && !self.checked.globals.erased_call(e)
                        && !self.checked.globals.operations.contains_key(n.text.as_str())
                        && crate::standard::runtime(&n.text).is_none()
                        && let Some(&i) = self.synchronous.get(n.text.as_str())
                        && !(self.mode == Mode::Task && self.coop_sync.contains(&i))
                        && let Some(sig) = self.native_sigs.get(&format!("f{i}")).cloned()
                        && sig.ret.as_ref() == Some(ty)
                        && sig.params.len() == a.len() =>
                {
                    self.reference(&n.text);
                    self.call_native_fn(s, &format!("f{i}"), a, &sig)
                }
                Method(v, n, a)
                    if !self.checked.globals.identities.contains_key(&n.span)
                        && !n.text.starts_with('@')
                        && let Some(id) = self.static_method(v, &n.text)
                        && let Some(sig) = self.native_sigs.get(&id).cloned()
                        && sig.ret.as_ref() == Some(ty)
                        && sig.params.len() == a.len() + 1 =>
                {
                    self.call_native_method(&id, v, a, &sig)
                }
                Field(base, f)
                    if let Some(NativeTy::Struct(bsid)) = self.native_ty_of(base) =>
                {
                    let spec = self.native_structs[bsid].fields.clone();
                    if let Ok(slot) = spec.binary_search_by(|(sf, _)| sf.as_str().cmp(&f.text)) {
                        let bval = self.native_val(base, &NativeTy::Struct(bsid));
                        return format!("({bval}).f{slot}");
                    }
                    let ev = self.expr(e);
                    self.native_from_v(ty, &format!("&({ev})"))
                }
                Block(stmts, Some(tail))
                    if !stmts.iter().any(|st| {
                        matches!(st, Statement::Discard(Expr { kind: Unary(op, _), .. }) if matches!(op.as_str(), "defer" | "errdefer"))
                    }) =>
                {
                    let saved = self.locals.clone();
                    let mut code = String::from("{\n");
                    for st in stmts {
                        writeln!(code, "{}", self.stmt(st)).unwrap();
                    }
                    write!(code, "{}}}", self.native_val(tail, ty)).unwrap();
                    self.locals = saved;
                    code
                }
                If(c, y, Some(n)) => {
                    let c = self.condition(c);
                    let y = self.native_val(y, ty);
                    let n = self.native_val(n, ty);
                    format!("(if {c}{{{y}}}else{{{n}}})")
                }
                Match(v, arms) if let Some(code) = self.option_match(v, arms, Some(ty)) => code,
                _ => {
                    let ev = self.expr(e);
                    self.native_from_v(ty, &format!("&({ev})"))
                }
            },
        }
    }

    /// Rust code computing `e`, of scalar type `ty`, as a Rust scalar.
    fn native(&mut self, e: &Expr, ty: Scalar) -> String {
        match self.native_step(e, ty) {
            Some(code) => code,
            None => match &e.kind {
                ExprKind::Var(n) if self.native_local(n) == Some(ty) => local(&n.text),
                // A local is read in place.
                ExprKind::Var(n) if self.locals.contains(&n.text) => {
                    format!("{}(&{})", ty.read(), local(&n.text))
                }
                _ => format!("{}(&({}))", ty.read(), self.expr(e)),
            },
        }
    }

    /// `native` for the expressions whose operation itself runs natively:
    /// literals, operators, conversions and element reads of a local array.
    /// `None`, having lowered nothing, for any other expression.
    fn native_step(&mut self, e: &Expr, ty: Scalar) -> Option<String> {
        use ExprKind::*;
        if self.checked.rewrite(e).is_some() {
            return None;
        }
        let s = e.span;
        match &e.kind {
            Lit(l) => Some(match (self.checked.globals.literal(l, s), ty) {
                (Literal::Int(n), Scalar::Int) => format!("({n}i64)"),
                (Literal::Float(x), Scalar::Float) => format!("f64::from_bits({})", x.to_bits()),
                (Literal::Bool(b), Scalar::Bool) => b.to_string(),
                (Literal::Char(c), Scalar::Char) => format!("{c:?}"),
                _ => return None,
            }),
            Unary(op, x) if self.scalar(x) == Some(ty) => match (op.as_str(), ty) {
                ("-", Scalar::Int) => Some(format!("int_neg({},{s:?})?", self.native(x, ty))),
                ("-", Scalar::Float) => Some(format!(
                    "f64::from_bits(({}).to_bits()^(1u64<<63))",
                    self.native(x, ty)
                )),
                ("!", Scalar::Bool) | ("~", Scalar::Int) => {
                    Some(format!("(!{})", self.native(x, ty)))
                }
                _ => None,
            },
            Binary(op, l, r) if matches!(op.as_str(), "&&" | "||") => {
                if ty != Scalar::Bool
                    || self.scalar(l) != Some(Scalar::Bool)
                    || self.scalar(r) != Some(Scalar::Bool)
                {
                    return None;
                }
                Some(format!(
                    "({}{op}{})",
                    self.native(l, ty),
                    self.native(r, ty)
                ))
            }
            Binary(op, l, r) => {
                let operand = self.scalar(l)?;
                if self.scalar(r) != Some(operand) {
                    return None;
                }
                if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") {
                    // Bool has equality only.
                    if ty != Scalar::Bool
                        || operand == Scalar::Bool && !matches!(op.as_str(), "==" | "!=")
                    {
                        return None;
                    }
                    let (a, b) = (self.native(l, operand), self.native(r, operand));
                    return Some(format!("({{let a={a};let b={b};a{op}b}})"));
                }
                if operand != ty {
                    return None;
                }
                scalar_op(ty, op, "a", "b", s)?;
                let (a, b) = (self.native(l, ty), self.native(r, ty));
                scalar_op(ty, op, &a, &b, s)
            }
            // `xs.len()` and `xs.is_empty()` of a local array read its
            // length in place (or via hoisted slice inside a loop).
            Method(x, n, args)
                if args.is_empty()
                    && ((n.text == "len" && ty == Scalar::Int)
                        || (n.text == "is_empty" && ty == Scalar::Bool))
                    && let Var(v) = &x.kind
                    && self.locals.contains(&v.text)
                    && self.native_local_ty(v).is_none()
                    && !self.moved(x)
                    && self.nodes.get(&x.span) == Some(&1)
                    && matches!(
                        self.checked.type_at(x.span),
                        Some(crate::Ty::Array(_) | crate::Ty::Sized(..))
                    )
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let len = if let Some((sl, _)) = self
                    .hoisted_reads
                    .get(&v.text)
                    .or_else(|| self.hoisted_muts.get(&v.text))
                {
                    format!("{sl}.len()")
                } else {
                    format!("array_len(&{})", local(&v.text))
                };
                Some(if n.text == "len" {
                    len
                } else {
                    format!("({len}==0)")
                })
            }
            // `s.len()` and `s.byte_len()` on a local String.
            Method(x, n, args)
                if args.is_empty()
                    && matches!(n.text.as_str(), "len" | "byte_len")
                    && ty == Scalar::Int
                    && let Var(v) = &x.kind
                    && self.locals.contains(&v.text)
                    && self.native_local_ty(v).is_none()
                    && !self.moved(x)
                    && self.nodes.get(&x.span) == Some(&1)
                    && matches!(self.checked.type_at(x.span), Some(crate::Ty::String))
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let f = if n.text == "len" {
                    "str_len"
                } else {
                    "str_byte_len"
                };
                Some(format!("{f}(&{})", local(&v.text)))
            }
            // `Option<T>.unwrap()`, `is_some()`, `is_none()` on native Option (#269).
            Method(x, n, args)
                if args.is_empty()
                    && !self.method_names.contains(&n.text)
                    && !self.checked.globals.identities.contains_key(&n.span)
                    && let Some(ref opt_ty @ NativeTy::Option(ref inner)) = self.native_ty_of(x) =>
            {
                if n.text == "unwrap" && **inner == NativeTy::Scalar(ty) {
                    let opt = self.native_val(x, opt_ty);
                    Some(format!("({opt}).ok_or_else(||unwrap_none({s:?}))?"))
                } else if ty == Scalar::Bool && matches!(n.text.as_str(), "is_some" | "is_none") {
                    let opt = self.native_val(x, opt_ty);
                    Some(format!("({opt}).{}()", n.text))
                } else {
                    None
                }
            }
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "to_f64"
                    && ty == Scalar::Float
                    && self.scalar(x) == Some(Scalar::Int)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                Some(format!("({} as f64)", self.native(x, Scalar::Int)))
            }
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "to_int"
                    && ty == Scalar::Int
                    && self.scalar(x) == Some(Scalar::Char)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                Some(format!("({} as u32 as i64)", self.native(x, Scalar::Char)))
            }
            // Direct synchronous call returning a native scalar (#269).
            Call(n, a)
                if !self.locals.contains(n.text.as_str())
                    && !self.checked.globals.codecs.contains_key(&n.span)
                    && !self.checked.globals.erased_call(e)
                    && !self.checked.globals.operations.contains_key(n.text.as_str())
                    && crate::standard::runtime(&n.text).is_none()
                    && let Some(&i) = self.synchronous.get(n.text.as_str())
                    && !(self.mode == Mode::Task && self.coop_sync.contains(&i))
                    && let Some(sig) = self.native_sigs.get(&format!("f{i}")).cloned()
                    && sig.ret == Some(NativeTy::Scalar(ty))
                    && sig.params.len() == a.len() =>
            {
                self.reference(&n.text);
                Some(self.call_native_fn(s, &format!("f{i}"), a, &sig))
            }
            // Direct static method call returning a native scalar (#269).
            Method(v, n, a)
                if !self.checked.globals.identities.contains_key(&n.span)
                    && !n.text.starts_with('@')
                    && let Some(id) = self.static_method(v, &n.text)
                    && let Some(sig) = self.native_sigs.get(&id).cloned()
                    && sig.ret == Some(NativeTy::Scalar(ty))
                    && sig.params.len() == a.len() + 1 =>
            {
                Some(self.call_native_method(&id, v, a, &sig))
            }
            // Scalar-typed block (without `defer`) or `if/else` expression.
            Block(stmts, Some(tail))
                if !stmts.iter().any(|st| {
                    matches!(st, Statement::Discard(Expr { kind: Unary(op, _), .. }) if matches!(op.as_str(), "defer" | "errdefer"))
                }) =>
            {
                let saved = self.locals.clone();
                let mut code = String::from("{\n");
                for st in stmts {
                    writeln!(code, "{}", self.stmt(st)).unwrap();
                }
                write!(code, "{}}}", self.native(tail, ty)).unwrap();
                self.locals = saved;
                Some(code)
            }
            If(c, y, Some(n)) => {
                let c = self.condition(c);
                let y = self.native(y, ty);
                let n = self.native(n, ty);
                Some(format!("(if {c}{{{y}}}else{{{n}}})"))
            }
            Match(v, arms) => self.option_match(v, arms, Some(&NativeTy::Scalar(ty))),
            // `xs[i]` on a local array reads the element without sharing
            // the array (or directly from a hoisted loop slice).
            Index(a, i)
                if let Var(n) = &a.kind
                    && self.locals.contains(&n.text)
                    && !self.moved(a)
                    && self.nodes.get(&a.span) == Some(&1)
                    && matches!(self.checked.type_at(a.span), Some(crate::Ty::Array(_)))
                    && self.scalar(i) == Some(Scalar::Int)
                    && crate::eval::cannot_assign(i) =>
            {
                let index = self.native(i, Scalar::Int);
                if let Some((sl, hty)) = self
                    .hoisted_reads
                    .get(&n.text)
                    .or_else(|| self.hoisted_muts.get(&n.text))
                    && *hty == ty
                {
                    let sl = sl.clone();
                    return Some(format!("{sl}.{}({index},{:?})?", ty.element(), i.span));
                }
                Some(format!(
                    "{}(&{},{index},{:?})?",
                    ty.element(),
                    local(&n.text),
                    i.span
                ))
            }
            // A deeper place of a local is read through borrows (ADR 0233),
            // or directly from an unboxed `Copy` struct (`NS{i}`) (#269).
            Field(base, f) => {
                if let Some(code) = self.borrowed_read(e, Some(ty)) {
                    return Some(code);
                }
                if let Some(NativeTy::Struct(sid)) = self.native_ty_of(base) {
                    let spec = self.native_structs[sid].fields.clone();
                    if let Ok(slot) = spec.binary_search_by(|(sf, _)| sf.as_str().cmp(&f.text))
                        && spec[slot].1 == NativeTy::Scalar(ty)
                    {
                        let bval = self.native_val(base, &NativeTy::Struct(sid));
                        return Some(format!("({bval}).f{slot}"));
                    }
                }
                None
            }
            Index(..) => self.borrowed_read(e, Some(ty)),
            // An F64 method without arguments that no user method shadows,
            // with the runtime's functions (`autodiff::function`,
            // `basics::number`) (ADR 0233).
            Method(x, n, args)
                if args.is_empty()
                    && ty == Scalar::Float
                    && self.scalar(x) == Some(Scalar::Float)
                    && !self.method_names.contains(&n.text)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let f = match n.text.as_str() {
                    "sqrt" => "(|x:f64| bulk::canon_nan(x.sqrt()))".into(),
                    "abs" | "floor" | "ceil" | "round" | "trunc" | "signum" => {
                        format!("f64::{}", n.text)
                    }
                    "exp" | "sin" | "cos" | "tanh" | "cbrt" | "exp2" => {
                        format!("fmath::{}", n.text)
                    }
                    "ln" => "fmath::log".into(),
                    "log2" | "log10" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" => {
                        format!("fmath::{}", n.text)
                    }
                    _ => return None,
                };
                Some(format!("{f}({})", self.native(x, Scalar::Float)))
            }
            // A Char test without arguments, as `basics::char_method`
            // computes it.
            Method(x, n, args)
                if args.is_empty()
                    && ty == Scalar::Bool
                    && self.nodes.get(&x.span) == Some(&1)
                    && matches!(self.checked.type_at(x.span), Some(crate::Ty::Char))
                    && !self.method_names.contains(&n.text)
                    && !self.checked.globals.identities.contains_key(&n.span)
                    && matches!(
                        n.text.as_str(),
                        "is_xid_start" | "is_xid_continue" | "is_alphabetic"
                            | "is_alphanumeric"
                            | "is_whitespace"
                            | "is_uppercase"
                            | "is_lowercase"
                            | "is_numeric"
                            | "is_ascii"
                            | "is_ascii_alphabetic"
                            | "is_ascii_alphanumeric"
                            | "is_ascii_digit"
                            | "is_ascii_whitespace"
                            | "is_ascii_uppercase"
                            | "is_ascii_lowercase"
                            | "is_ascii_hexdigit"
                            | "is_ascii_control"
                            | "is_ascii_graphic"
                            | "is_ascii_punctuation"
                    ) =>
            {
                let c = self.native(x, Scalar::Char);
                Some(match n.text.as_str() {
                    "is_xid_start" => format!("xid({c}, 1)"),
                    "is_xid_continue" => format!("xid({c}, 2)"),
                    _ => format!("({c}).{}()", n.text),
                })
            }
            _ => None,
        }
    }

    /// `x.f[i].g`: the local `x` and the steps of a read of one of its
    /// places, through fields of records and tuples and elements of arrays,
    /// that the generated code may borrow (ADR 0233). No index may assign
    /// or give up `x` or one of its fields, which the borrow keeps.
    fn place_read<'e>(&self, e: &'e Expr) -> Option<(&'e Name, Vec<PlaceRead<'e>>)> {
        let checked = self.checked;
        let mut steps = vec![];
        let mut at = e;
        let root = loop {
            if checked.rewrite(at).is_some() {
                return None;
            }
            match &at.kind {
                ExprKind::Field(base, n) => {
                    if self.nodes.get(&base.span) != Some(&1) {
                        return None;
                    }
                    let owner = match checked.type_at(base.span)? {
                        crate::Ty::Named(name, _)
                            if name == TUPLE || checked.globals.records.contains_key(name) =>
                        {
                            name.clone()
                        }
                        _ => return None,
                    };
                    steps.push(PlaceRead::Field(owner, &n.text));
                    at = base;
                }
                ExprKind::Index(base, i) => {
                    if self.nodes.get(&base.span) != Some(&1)
                        || !matches!(checked.type_at(base.span), Some(crate::Ty::Array(_)))
                        || self.scalar(i) != Some(Scalar::Int)
                        || !crate::eval::cannot_assign(i)
                    {
                        return None;
                    }
                    steps.push(PlaceRead::Index(i));
                    at = base;
                }
                ExprKind::Var(n)
                    if self.locals.contains(&n.text) && self.native_local_ty(n).is_none() =>
                {
                    break n;
                }
                _ => return None,
            }
        };
        steps.reverse();
        let globals = &checked.globals;
        for step in &steps {
            if let PlaceRead::Index(i) = step
                && i.any(&mut |x| {
                    matches!(&x.kind, ExprKind::Var(m) if m.text == root.text
                        && (globals.moves.contains(&m.span) || globals.field_moves.contains(&m.span)))
                })
            {
                return None;
            }
        }
        Some((root, steps))
    }

    /// A read of a place of a local that borrows each step (see
    /// [`Self::place_read`]): a Rust scalar of type `scalar`, or a copy of
    /// the value when `scalar` is `None`. Indices are evaluated and checked
    /// in order, as the general path does. A read that moves the local
    /// (ADR 0105) releases it after the read; one that would give up a
    /// non-scalar value keeps the general path.
    fn borrowed_read(&mut self, e: &Expr, scalar: Option<Scalar>) -> Option<String> {
        let (root, steps) = self.place_read(e)?;
        let globals = &self.checked.globals;
        let moved = globals.moves.contains(&root.span);
        if scalar.is_none() && (moved || globals.field_moves.contains(&root.span)) {
            return None;
        }
        let (last, init) = steps.split_last()?;
        let id = local(&root.text);
        let mut code = format!("{{let r=&{id};");
        for step in init {
            match step {
                PlaceRead::Field(owner, f) => {
                    let field = self.field_of(owner, f);
                    write!(code, "let r={field};").unwrap();
                }
                PlaceRead::Index(i) => {
                    let index = self.native(i, Scalar::Int);
                    write!(code, "let r=item_ref(r,{index},{:?})?;", i.span).unwrap();
                }
            }
        }
        let value = match (last, scalar) {
            (PlaceRead::Field(owner, f), Some(ty)) => {
                format!("{}({})", ty.read(), self.field_of(owner, f))
            }
            (PlaceRead::Field(owner, f), None) => format!("{}.clone()", self.field_of(owner, f)),
            (PlaceRead::Index(i), Some(ty)) => {
                let index = self.native(i, Scalar::Int);
                format!("{}(r,{index},{:?})?", ty.element(), i.span)
            }
            (PlaceRead::Index(i), None) => {
                let index = self.native(i, Scalar::Int);
                format!("r.at({index},{:?})?", i.span)
            }
        };
        if moved {
            write!(code, "let x={value};{id}=UNIT;x}}").unwrap();
        } else {
            write!(code, "{value}}}").unwrap();
        }
        Some(code)
    }

    /// A reference to the field `f` of the record or tuple of type
    /// `owner` that `r` refers to. A record built with the layout of the
    /// program's struct literals has the field at a known slot (ADR 0233).
    fn field_of(&mut self, owner: &str, f: &str) -> String {
        self.field_access(owner, f, "", "r")
    }

    /// [`Self::field_of`] for a write: `suffix` is `_mut` for a mutable
    /// reference, which copies the record first if it is shared.
    fn field_access(&mut self, owner: &str, f: &str, suffix: &str, r: &str) -> String {
        if owner == TUPLE
            && let Ok(slot) = f.parse::<usize>()
        {
            return format!("tuple_ref{suffix}({r},{slot})");
        }
        let Some(fields) = self.checked.globals.records.get(owner) else {
            return format!("field_ref{suffix}({r},{f:?})");
        };
        let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();
        names.sort_unstable();
        let Ok(slot) = names.binary_search(&f) else {
            return format!("field_ref{suffix}({r},{f:?})");
        };
        let layout = self.layout(owner, &names);
        format!("field_in{suffix}({r},&{layout}.names,{slot},{f:?})")
    }

    /// The steps of the assignment target `x.f[i].g` and the scalar type of
    /// the place, when the place holds a scalar of a local whose type is
    /// known (ADR 0233).
    fn scalar_place<'e>(
        &self,
        n: &Name,
        path: &'e [Place],
    ) -> Option<(Vec<PlaceWrite<'e>>, Scalar)> {
        if !self.locals.contains(&n.text) || self.native_local_ty(n).is_some() {
            return None;
        }
        let declared = self.checked.definition(n.span)?;
        if self.nodes.get(&declared) != Some(&1) {
            return None;
        }
        let globals = &self.checked.globals;
        let mut ty = self.checked.type_at(declared)?.clone();
        let mut steps = vec![];
        for place in path {
            match place {
                Place::Field(f) => {
                    let crate::Ty::Named(owner, args) = &ty else {
                        return None;
                    };
                    let next = if owner == TUPLE {
                        args.get(f.text.parse::<usize>().ok()?)?.clone()
                    } else {
                        globals.specialize(&ty, globals.records.get(owner)?.get(&f.text)?)
                    };
                    steps.push(PlaceWrite::Field(owner.clone(), &f.text));
                    ty = next;
                }
                Place::Index(i) => {
                    let crate::Ty::Array(item) = ty else {
                        return None;
                    };
                    if self.scalar(i) != Some(Scalar::Int) {
                        return None;
                    }
                    let k = steps
                        .iter()
                        .filter(|s| matches!(s, PlaceWrite::Index(..)))
                        .count();
                    steps.push(PlaceWrite::Index(k, i));
                    ty = *item;
                }
            }
        }
        Some((steps, self.ty_scalar(&ty)?))
    }

    /// `x.f[i].g op= v` on a place that holds a scalar: the indices are
    /// evaluated and checked in order, then the old value is read through
    /// borrows, the RHS computed natively, and the place written through
    /// mutable references that copy only shared containers, as
    /// `assign_place` does. A scalar replaces a scalar, so no container
    /// changes depth (ADR 0233).
    fn scalar_place_write(
        &mut self,
        n: &Name,
        path: &[Place],
        op: &str,
        rhs: &Expr,
    ) -> Option<String> {
        let (steps, ty) = self.scalar_place(n, path)?;
        let op = self.checked.globals.assignment_op(n, op);
        if self.scalar(rhs) != Some(ty) {
            return None;
        }
        let combined = if op == "=" {
            None
        } else {
            Some(scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span)?)
        };
        let id = local(&n.text);
        let mut body = String::from("{");
        for (at, step) in steps.iter().enumerate() {
            if let PlaceWrite::Index(k, i) = step {
                let index = self.native(i, Scalar::Int);
                let walk = self.walk(&id, &steps[..at], "");
                write!(
                    body,
                    "let i{k}:i64={index};{{{walk}r.array_bounds(i{k},{:?})?;}}",
                    i.span
                )
                .unwrap();
            }
        }
        let (last, init) = steps.split_last()?;
        if let Some(combined) = combined {
            let walk = self.walk(&id, init, "");
            let old = match last {
                PlaceWrite::Field(owner, f) => {
                    format!("{}({})", ty.read(), self.field_of(owner, f))
                }
                PlaceWrite::Index(k, i) => format!("{}(r,i{k},{:?})?", ty.element(), i.span),
            };
            write!(body, "let old:{}={{{walk}{old}}};", ty.rust()).unwrap();
            write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
            write!(body, "let rhs:{}={combined};", ty.rust()).unwrap();
        } else {
            write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
        }
        let walk = self.walk(&id, init, "_mut");
        let write = match last {
            PlaceWrite::Field(owner, f) => format!(
                "{}({},rhs);",
                ty.set(),
                self.field_access(owner, f, "_mut", "r")
            ),
            PlaceWrite::Index(k, i) => format!("{}(r,i{k},rhs,{:?})?;", ty.put(), i.span),
        };
        write!(body, "{{{walk}{write}}}}}").unwrap();
        Some(body)
    }

    /// `let r=…;` statements that reach the end of `steps` from the local
    /// `id`, with shared references or, with `suffix` `_mut`, mutable ones.
    fn walk(&mut self, id: &str, steps: &[PlaceWrite], suffix: &str) -> String {
        let mut code = if suffix.is_empty() {
            format!("let r=&{id};")
        } else {
            format!("let r=&mut {id};")
        };
        for step in steps {
            match step {
                PlaceWrite::Field(owner, f) => {
                    let field = self.field_access(owner, f, suffix, "r");
                    write!(code, "let r={field};").unwrap();
                }
                PlaceWrite::Index(k, i) => {
                    write!(code, "let r=item_ref{suffix}(r,i{k},{:?})?;", i.span).unwrap();
                }
            }
        }
        code
    }

    /// A literal, range or `_` pattern of a scalar as a Rust pattern.
    fn scalar_pattern(&self, p: &Pattern, ty: Scalar) -> Option<String> {
        Some(match &p.kind {
            PatKind::Wild => "_".into(),
            PatKind::Lit(l) => match (self.checked.globals.literal(l, p.span), ty) {
                (Literal::Int(n), Scalar::Int) => format!("{n}i64"),
                (Literal::Char(c), Scalar::Char) => format!("{c:?}"),
                (Literal::Bool(b), Scalar::Bool) => b.to_string(),
                _ => return None,
            },
            PatKind::Or(alternatives) => alternatives
                .iter()
                .map(|a| self.scalar_pattern(a, ty))
                .collect::<Option<Vec<_>>>()?
                .join("|"),
            PatKind::Range(lo, hi, inclusive) if ty != Scalar::Bool => format!(
                "{}{}{}",
                self.scalar_pattern(lo, ty)?,
                if *inclusive { "..=" } else { ".." },
                self.scalar_pattern(hi, ty)?
            ),
            _ => return None,
        })
    }

    /// `match` on an Int, Char or Bool whose arms test literals and ranges,
    /// or bind the value without a guard, as a Rust `match` on the scalar
    /// (ADR 0231). `None` for any other match.
    fn scalar_match(&mut self, v: &Expr, arms: &[Arm]) -> Option<String> {
        let ty = self.scalar(v).filter(|&t| t != Scalar::Float)?;
        let patterns = arms
            .iter()
            .map(|arm| match &arm.pattern.kind {
                PatKind::Bind(_) if arm.guard.is_none() => Some(None),
                _ => self.scalar_pattern(&arm.pattern, ty).map(Some),
            })
            .collect::<Option<Vec<_>>>()?;
        let mut code = format!(
            "{{let item:{}={};match item{{",
            ty.rust(),
            self.native(v, ty)
        );
        for (arm, pattern) in arms.iter().zip(patterns) {
            let saved = self.locals.clone();
            match (pattern, &arm.pattern.kind) {
                (Some(pattern), _) => {
                    let guard = arm
                        .guard
                        .as_ref()
                        .map(|g| format!(" if {}", self.condition(g)))
                        .unwrap_or_default();
                    write!(code, "{pattern}{guard}=>{{{}}}", self.expr(&arm.body)).unwrap();
                }
                (None, PatKind::Bind(n)) => {
                    let id = self.bind(n);
                    if self.natives.get(&n.span) == Some(&NativeTy::Scalar(ty)) {
                        write!(
                            code,
                            "_=>{{let mut {id}:{}=item;{}}}",
                            ty.rust(),
                            self.expr(&arm.body)
                        )
                        .unwrap();
                    } else {
                        write!(
                            code,
                            "_=>{{let mut {id}={};{}}}",
                            ty.wrap("item"),
                            self.expr(&arm.body)
                        )
                        .unwrap();
                    }
                }
                _ => unreachable!(),
            }
            self.locals = saved;
        }
        code.push_str("#[allow(unreachable_patterns)]_=>unreachable!()}}");
        Some(code)
    }

    /// `match` on an unboxed `Option<T>` (`Scalar` or `NS{i}`) whose arms match
    /// `Some(x | _ | lit)`, `None`, or `_`, lowered directly to Rust `Option`
    /// without allocating `V::Variant` (#269).
    fn option_match(
        &mut self,
        v: &Expr,
        arms: &[Arm],
        target: Option<&NativeTy>,
    ) -> Option<String> {
        let opt_ty = self.native_ty_of(v)?;
        let NativeTy::Option(ref inner) = opt_ty else {
            return None;
        };
        enum OptArm<'a> {
            Wild,
            None,
            SomeWild,
            SomeBind(&'a Name),
            SomeLit(String),
        }
        let mut parsed = Vec::with_capacity(arms.len());
        for arm in arms {
            let pat = self
                .checked
                .pattern_rewrite(&arm.pattern)
                .unwrap_or(&arm.pattern);
            let kind = match &pat.kind {
                PatKind::Wild => OptArm::Wild,
                PatKind::Variant(n, ps) if tag(&n.text) == "None" && ps.is_empty() => OptArm::None,
                PatKind::Variant(n, ps) if tag(&n.text) == "Some" && ps.len() == 1 => {
                    match &ps[0].kind {
                        PatKind::Wild => OptArm::SomeWild,
                        PatKind::Bind(b) => OptArm::SomeBind(b),
                        PatKind::Lit(_)
                            if let NativeTy::Scalar(sc) = **inner
                                && sc != Scalar::Float
                                && let Some(pat) = self.scalar_pattern(&ps[0], sc) =>
                        {
                            OptArm::SomeLit(pat)
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            };
            parsed.push(kind);
        }
        let inner_rust = self.native_rust(inner);
        let scrutinee = self.native_val(v, &opt_ty);
        let mut code = format!("'choice:{{let _opt:Option<{inner_rust}>={scrutinee};");
        for (arm, kind) in arms.iter().zip(parsed) {
            let saved = self.locals.clone();
            let emit_body = |this: &mut Self, out: &mut String| {
                let guard = arm.guard.as_ref().map(|g| this.condition(g));
                let body = match target {
                    Some(ty) => this.native_val(&arm.body, ty),
                    None => this.expr(&arm.body),
                };
                if let Some(g) = guard {
                    write!(out, "if {g}{{break 'choice {body};}}").unwrap();
                } else {
                    write!(out, "break 'choice {body};").unwrap();
                }
            };
            match kind {
                OptArm::Wild => {
                    code.push('{');
                    emit_body(self, &mut code);
                    code.push('}');
                }
                OptArm::None => {
                    code.push_str("if _opt.is_none(){");
                    emit_body(self, &mut code);
                    code.push('}');
                }
                OptArm::SomeWild => {
                    code.push_str("if _opt.is_some(){");
                    emit_body(self, &mut code);
                    code.push('}');
                }
                OptArm::SomeBind(b) => {
                    let id = self.bind(b);
                    code.push_str("if let Some(_inner)=_opt{");
                    if self.natives.get(&b.span) == Some(inner.as_ref()) {
                        write!(code, "let mut {id}:{inner_rust}=_inner;").unwrap();
                    } else {
                        let boxed = self.native_into_v(inner, "_inner", b.span);
                        write!(code, "let mut {id}={boxed};").unwrap();
                    }
                    emit_body(self, &mut code);
                    code.push('}');
                }
                OptArm::SomeLit(pat) => {
                    write!(code, "if let Some(_inner)=_opt&&_inner=={pat}{{").unwrap();
                    emit_body(self, &mut code);
                    code.push('}');
                }
            }
            self.locals = saved;
        }
        code.push_str("unreachable!()}");
        Some(code)
    }

    /// Whether a general `match` scrutinee can be borrowed as `&V` without
    /// cloning (`Var(x)` or `Index(Var(a), i)` on a non-packed local array
    /// whose local is never mutated or moved inside any arm) (#269).
    fn borrowing_match_scrutinee(&mut self, v: &Expr, arms: &[Arm]) -> Option<String> {
        if self.checked.rewrite(v).is_some() {
            return None;
        }
        let globals = &self.checked.globals;
        let touched = |name: &str| {
            let check = |e: &Expr| {
                e.any(&mut |x| match &x.kind {
                    ExprKind::Var(m)
                        if m.text == name
                            && (globals.moves.contains(&m.span)
                                || globals.field_moves.contains(&m.span)) =>
                    {
                        true
                    }
                    ExprKind::Block(stmts, _) => stmts
                        .iter()
                        .any(|st| matches!(st, Statement::Assign(m, ..) if m.text == name)),
                    _ => false,
                })
            };
            // An arm's body runs after its bindings own their values, when
            // the borrow has ended, so only a guard may not give up or
            // assign the variable.
            arms.iter().any(|arm| arm.guard.as_ref().is_some_and(check))
        };
        match &v.kind {
            ExprKind::Var(x)
                if self.locals.contains(&x.text)
                    && self.native_local_ty(x).is_none()
                    && !self.moved(v)
                    && !touched(&x.text) =>
            {
                Some(format!("&{}", local(&x.text)))
            }
            ExprKind::Index(a, i)
                if let ExprKind::Var(x) = &a.kind
                    && self.locals.contains(&x.text)
                    && self.native_local_ty(x).is_none()
                    && !self.moved(a)
                    && self.nodes.get(&a.span) == Some(&1)
                    && matches!(
                        self.checked.type_at(a.span),
                        Some(crate::Ty::Array(elem))
                            if matches!(
                                elem.as_ref(),
                                crate::Ty::Named(..)
                                    | crate::Ty::Option(_)
                                    | crate::Ty::Result(..)
                            )
                    )
                    && self.scalar(i) == Some(Scalar::Int)
                    && crate::eval::cannot_assign(i)
                    && !touched(&x.text) =>
            {
                let idx = self.native(i, Scalar::Int);
                Some(format!("item_ref(&{},{idx},{:?})?", local(&x.text), i.span))
            }
            _ => None,
        }
    }

    /// A condition as a Rust `bool`.
    fn condition(&mut self, e: &Expr) -> String {
        if self.scalar(e) == Some(Scalar::Bool) {
            self.native(e, Scalar::Bool)
        } else {
            format!("({}).truth()", self.expr(e))
        }
    }

    /// One binary operation. Only a program that uses `std.exact` carries
    /// its runtime, so only it dispatches exact records (ADR 0086).
    fn binary(&self, l: &str, op: &str, r: &str, s: Span) -> String {
        if self.checked.runtime.contains("exact") {
            format!("standard::exact::binary({l},{op:?},{r},{s:?})?")
        } else {
            format!("({l}).binary({op:?},{r},{s:?})?")
        }
    }
    /// Whether `e` is a local variable read whose value moves (ADR 0105).
    fn moved(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n)
            if self.locals.contains(&n.text) && self.checked.globals.moves.contains(&n.span))
    }
    fn bind(&mut self, n: &Name) -> String {
        if n.text != "_" {
            self.locals.insert(n.text.clone());
        }
        local(&n.text)
    }
    fn params<'n>(&mut self, params: impl ExactSizeIterator<Item = &'n Name>) -> String {
        let mut s = String::new();
        if params.len() != 0 {
            writeln!(s, "let mut _args=args.into_iter();").unwrap();
            for n in params {
                let id = self.bind(n);
                match self.natives.get(&n.span).cloned() {
                    Some(ty) => writeln!(
                        s,
                        "let mut {id}:{}={};",
                        self.native_rust(&ty),
                        self.native_from_v(&ty, "&_args.next().unwrap()")
                    ),
                    None => writeln!(s, "let mut {id}=_args.next().unwrap();"),
                }
                .unwrap();
            }
        }
        s
    }
    // A region catches non-local exits without catching Rust panics. Its
    // lexical locals end before any previously registered cleanup is run.
    fn region(&self, value: &str) -> String {
        match self.mode {
            Mode::Sync => format!("(||->Eval{{Ok({value})}})()"),
            Mode::Task | Mode::Producer => format!("(async{{Ok::<V,Flow>({value})}}).await"),
        }
    }

    fn unit_body(&mut self, out: &mut String, id: &str, f: &Function, producer: Option<usize>) {
        if let Some(i) = producer {
            self.producer(out, i, f);
        }
        self.function(out, id, f);
    }

    /// A function, and the producer of a generator, in a module of its own:
    /// rustc puts the items of one module in one codegen unit, so a large
    /// program's functions are optimized in parallel (ADR 0231).
    fn unit(&mut self, out: &mut String, id: &str, f: &Function, producer: Option<usize>) {
        writeln!(out, "mod unit_{id}{{use super::*;").unwrap();
        self.unit_body(out, id, f, producer);
        writeln!(out, "}}use unit_{id}::*;").unwrap();
    }

    fn producer(&mut self, out: &mut String, i: usize, f: &Function) {
        self.mode = Mode::Producer;
        self.locals.clear();
        self.current_direct_ret = None;
        self.natives = self.native_locals(std::iter::empty(), &f.body);
        writeln!(out, "pub(crate) async fn gen{i}(args:Arc<Captures>,d:usize,sink:Emitter,s:Span)->Fallible<V>{{enter(d,s)?;").unwrap();
        for (n, _) in &f.params {
            writeln!(out, "let mut {}=args[{:?}].clone();", self.bind(n), n.text).unwrap();
        }
        let body = self.expr(&f.body);
        writeln!(out, "finish({})}}", self.region(&body)).unwrap();
    }

    fn function(&mut self, out: &mut String, id: &str, f: &Function) {
        if let Some(op) = crate::bytes::intrinsic(&f.name.text) {
            writeln!(out,"pub(crate) fn {id}(args:Vec<V>,d:usize)->Fallible<V>{{crate::bytes::run({:?},&args,{:?})}}",op.name(),f.name.span).unwrap();
            return;
        }
        // Reached when the operation is passed as a function value.
        if self.files && !self.wasm && crate::sync_api::file_operation(&f.name.text) {
            writeln!(out,"pub(crate) async fn {id}(args:Vec<V>,_:usize)->Fallible<V>{{host::fs({:?},args,{:?}).await}}",f.name.text,f.name.span).unwrap();
            return;
        }
        self.current_always_answered = self
            .always_answered
            .get(&(std::ptr::from_ref(f) as usize))
            .copied()
            .unwrap_or(0);
        self.locals.clear();
        self.hoisted_reads.clear();
        self.hoisted_muts.clear();
        self.hoisted_limit = false;
        self.current_direct_ret = None;
        // A generator captures its parameters as values.
        self.natives = if f.generator {
            HashMap::new()
        } else {
            self.native_locals(f.params.iter().map(|(n, _)| n), &f.body)
        };
        self.mode = if f.asynchronous {
            Mode::Task
        } else {
            Mode::Sync
        };
        if !f.asynchronous
            && let Some(sig) = self.native_sigs.get(id).cloned()
        {
            let count = f.params.len();
            let unpack = "_args.next().unwrap(),".repeat(count);
            writeln!(
                out,
                "pub(crate) fn {id}(args:Vec<V>,d:usize)->Fallible<V>{{let mut _args=args.into_iter();{id}_p({unpack}d)}}"
            )
            .unwrap();
            let p_params: String = (0..count).map(|k| format!("p{k}:V,")).collect();
            let forward: String = sig
                .params
                .iter()
                .enumerate()
                .map(|(k, p)| match p {
                    Some(ty) => format!("{},", self.native_from_v(ty, &format!("&p{k}"))),
                    None => format!("p{k},"),
                })
                .collect();
            let wrap_ret = match &sig.ret {
                Some(ty) => format!("Ok({})", self.native_into_v(ty, "r", f.name.span)),
                None => "Ok(r)".into(),
            };
            writeln!(
                out,
                "pub(crate) fn {id}_p({p_params}d:usize)->Fallible<V>{{let r={id}_n({forward}d)?;{wrap_ret}}}"
            )
            .unwrap();
            let n_params: String = sig
                .params
                .iter()
                .enumerate()
                .map(|(k, p)| match p {
                    Some(ty) => format!("p{k}:{},", self.native_rust(ty)),
                    None => format!("p{k}:V,"),
                })
                .collect();
            let ret_ty = sig
                .ret
                .as_ref()
                .map_or_else(|| "V".into(), |ty| self.native_rust(ty));
            let mut binds = String::new();
            for (k, (n, _)) in f.params.iter().enumerate() {
                let name = self.bind(n);
                match &sig.params[k] {
                    Some(ty) => write!(binds, "let mut {name}:{}=p{k};", self.native_rust(ty)),
                    None => write!(binds, "let mut {name}=p{k};"),
                }
                .unwrap();
            }
            if sig.inline {
                writeln!(out, "#[inline]").unwrap();
            }
            let entry = if sig.leaf { "enter_leaf" } else { "enter" };
            writeln!(
                out,
                "pub(crate) fn {id}_n({n_params}d:usize)->Fallible<{ret_ty}>{{{fl}{entry}(d,{:?})?;{binds}",
                f.name.span,
                fl = frameless(f),
            )
            .unwrap();
            if sig.direct_return {
                self.current_direct_ret = Some(sig.ret.clone());
                let body = match &sig.ret {
                    Some(ty) => self.native_val(&f.body, ty),
                    None => self.expr(&f.body),
                };
                self.current_direct_ret = None;
                writeln!(out, "Ok({body})}}").unwrap();
            } else {
                let body = self.expr(&f.body);
                writeln!(out, "let answer=finish({})?;", self.region(&body)).unwrap();
                match &sig.ret {
                    Some(ty) => {
                        let out_val = self.native_from_v(ty, "&answer");
                        writeln!(out, "Ok({out_val})}}").unwrap();
                    }
                    None => writeln!(out, "Ok(answer)}}").unwrap(),
                }
            }
            self.emit_coop_async_mirror(out, id, f);
            return;
        }
        if f.asynchronous
            && self
                .pure_async
                .get(f.name.text.as_str())
                .is_some_and(|&i| id == format!("f{i}"))
        {
            self.mode = Mode::Sync;
            let params = self.params(f.params.iter().map(|(n, _)| n));
            let body = self.expr(&f.body);
            writeln!(
                out,
                "pub(crate) fn {id}_sync(args:Vec<V>,d:usize)->Fallible<V>{{{fl}enter(d,{:?})?;{params}finish({})}}",
                f.name.span,
                self.region(&body),
                fl = frameless(f),
            )
            .unwrap();
            // Keep cooperative `Mode::Task` lowering for `async fn {id}` so
            // `Task.select` and single-threaded scheduling still yield (#269).
            self.locals.clear();
            self.hoisted_reads.clear();
            self.hoisted_muts.clear();
            self.hoisted_limit = false;
            self.mode = Mode::Task;
        }
        if f.asynchronous {
            writeln!(
                out,
                "pub(crate) async fn {id}(args:Vec<V>,d:usize)->Fallible<V>{{{fl}enter(d,{:?})?;{}",
                f.name.span,
                self.params(f.params.iter().map(|(n, _)| n)),
                fl = frameless(f),
            )
            .unwrap();
        } else {
            // A direct call passes the arguments in place to `{id}_p`; a
            // call by name unpacks its vector (ADR 0231).
            let count = f.params.len();
            let unpack = "_args.next().unwrap(),".repeat(count);
            writeln!(
                out,
                "pub(crate) fn {id}(args:Vec<V>,d:usize)->Fallible<V>{{let mut _args=args.into_iter();{id}_p({unpack}d)}}"
            )
            .unwrap();
            let params: String = (0..count).map(|k| format!("p{k}:V,")).collect();
            let mut binds = String::new();
            for (k, (n, _)) in f.params.iter().enumerate() {
                let id = self.bind(n);
                match self.natives.get(&n.span).cloned() {
                    Some(ty) => write!(
                        binds,
                        "let mut {id}:{}={};",
                        self.native_rust(&ty),
                        self.native_from_v(&ty, &format!("&p{k}"))
                    ),
                    None => write!(binds, "let mut {id}=p{k};"),
                }
                .unwrap();
            }
            writeln!(
                out,
                "pub(crate) fn {id}_p({params}d:usize)->Fallible<V>{{{fl}enter(d,{:?})?;{binds}",
                f.name.span,
                fl = frameless(f),
            )
            .unwrap();
        }
        if f.name.text == "std::bench::black_box" && f.params.len() == 1 {
            let name = self.bind(&f.params[0].0);
            writeln!(out, "let {name}=std::hint::black_box({name});").unwrap();
        }
        for e in &f.requires {
            self.contract(out, e, "precondition")
        }
        // A structural measure is proven, never run (ADR 0089).
        if let Some(m) = &f.decreases
            && !self.checked.globals.ghost_clause(m)
        {
            let value = self.expr(m);
            writeln!(
                out,
                "let _measure=portable::begin({id:?},finish({})?.integer(),{:?})?;",
                self.region(&value),
                m.span
            )
            .unwrap();
        }
        if f.generator {
            let mut cap = String::new();
            for (n, _) in &f.params {
                write!(cap, "({:?}.into(),{}.clone()),", n.text, local(&n.text)).unwrap();
            }
            writeln!(out, "let cap=Captures::from([{cap}]);let depth=V::depth(cap.values(),{:?})?;let answer=V::Iterator(value::Source::Generator({:?}.into(),Arc::new(cap)).pipeline(),depth);", f.name.span, f.name.text).unwrap();
        } else {
            let body = self.expr(&f.body);
            writeln!(out, "let answer=finish({})?;", self.region(&body)).unwrap();
        }
        if !f.ensures.is_empty() {
            self.locals.insert("result".into());
            writeln!(out, "let {}=answer.clone();", local("result")).unwrap();
        }
        for e in &f.ensures {
            self.contract(out, e, "postcondition")
        }
        writeln!(out, "Ok(answer)}}").unwrap();
        self.emit_coop_async_mirror(out, id, f);
    }

    fn emit_coop_async_mirror(&mut self, out: &mut String, id: &str, f: &Function) {
        if f.asynchronous
            || f.generator
            || !id
                .strip_prefix('f')
                .and_then(|s| s.parse::<usize>().ok())
                .is_some_and(|i| self.coop_sync.contains(&i))
        {
            return;
        }
        self.locals.clear();
        self.hoisted_reads.clear();
        self.hoisted_muts.clear();
        self.hoisted_limit = false;
        self.current_direct_ret = None;
        self.natives = self.native_locals(f.params.iter().map(|(n, _)| n), &f.body);
        self.mode = Mode::Task;
        let count = f.params.len();
        let params: String = (0..count).map(|k| format!("p{k}:V,")).collect();
        let mut binds = String::new();
        for (k, (n, _)) in f.params.iter().enumerate() {
            let name = self.bind(n);
            match self.natives.get(&n.span).cloned() {
                Some(ty) => write!(
                    binds,
                    "let mut {name}:{}={};",
                    self.native_rust(&ty),
                    self.native_from_v(&ty, &format!("&p{k}"))
                ),
                None => write!(binds, "let mut {name}=p{k};"),
            }
            .unwrap();
        }
        writeln!(
            out,
            "pub(crate) async fn {id}_a({params}d:usize)->Fallible<V>{{{fl}enter(d,{:?})?;{binds}",
            f.name.span,
            fl = frameless(f),
        )
        .unwrap();
        for e in &f.requires {
            self.contract(out, e, "precondition")
        }
        if let Some(m) = &f.decreases
            && !self.checked.globals.ghost_clause(m)
        {
            let value = self.expr(m);
            writeln!(
                out,
                "let _measure=portable::begin({id:?},finish({})?.integer(),{:?})?;",
                self.region(&value),
                m.span
            )
            .unwrap();
        }
        let body = self.expr(&f.body);
        writeln!(out, "let answer=finish({})?;", self.region(&body)).unwrap();
        if !f.ensures.is_empty() {
            self.locals.insert("result".into());
            writeln!(out, "let {}=answer.clone();", local("result")).unwrap();
        }
        for e in &f.ensures {
            self.contract(out, e, "postcondition")
        }
        writeln!(out, "Ok(answer)}}").unwrap();
    }

    fn contract(&mut self, out: &mut String, e: &Expr, kind: &str) {
        // A clause that calls a ghost fn is proven, never run (ADR 0074).
        if self.checked.globals.ghost_clause(e) {
            return;
        }
        let expr = self.expr(e);
        writeln!(
            out,
            "guard(finish({})?,\"SHK-R004\",\"{kind} failed\",{:?})?;",
            self.region(&expr),
            e.span
        )
        .unwrap()
    }

    /// A literal or `..` update of a record with an invariant: run its
    /// checked constructor on the fields in declaration order (ADR 0166).
    fn checked_record(&mut self, record: &str, value: &str, s: Span) -> String {
        let ctor = format!("{record}@try_from");
        self.reference(&ctor);
        let params = &self.checked.globals.functions[&ctor].function.params;
        let args = params
            .iter()
            .map(|(p, _)| format!("field(r.clone(),{:?})", p.text))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{let r={value};operations::invariant_result(call({ctor:?},vec![{args}],d+1)?,{s:?})?}}"
        )
    }

    /// The function that `method` runs for the method `name` of `v`, when
    /// the type of `v` selects a plain method (ADR 0231).
    fn static_method(&self, v: &Expr, name: &str) -> Option<String> {
        match self.checked.type_at(v.span) {
            Some(crate::Ty::Named(owner, _)) if owner != TUPLE => self
                .statics
                .get(&(owner.clone(), name.to_owned()))
                .cloned()
                .flatten(),
            _ => None,
        }
    }

    /// The static layout of the records named `record` with these sorted
    /// field names (ADR 0233).
    fn layout(&mut self, record: &str, names: &[&str]) -> String {
        let key = (
            record.to_owned(),
            names.iter().map(|n| (*n).to_owned()).collect(),
        );
        let next = self.layouts.len();
        format!("REC{}", self.layouts.entry(key).or_insert(next))
    }

    /// A variant's tag: a constant for the standard ones, otherwise a
    /// static shared by every use, so that building a variant allocates no
    /// name (ADR 0233).
    fn tag(&mut self, text: &str) -> String {
        if static_tag(text) {
            return format!("value::Tag::from_static({text:?})");
        }
        let next = self.tags.len();
        let id = *self.tags.entry(text.to_owned()).or_insert(next);
        format!("TAG{id}.clone()")
    }

    /// The statics of [`Self::layout`] and [`Self::tag`].
    fn shared_names(&self, out: &mut String) {
        let mut layouts: Vec<_> = self.layouts.iter().collect();
        layouts.sort_by_key(|(_, i)| **i);
        for ((record, names), i) in layouts {
            let names: String = names.iter().map(|n| format!("{n:?}.into(),")).collect();
            writeln!(
                out,
                "static REC{i}:std::sync::LazyLock<value::RecordLayout>=std::sync::LazyLock::new(||value::RecordLayout{{name:{record:?}.into(),names:Arc::from(vec![{names}]),slots:Box::new([])}});"
            )
            .unwrap();
        }
        let mut tags: Vec<_> = self.tags.iter().collect();
        tags.sort_by_key(|(_, i)| **i);
        for (text, i) in tags {
            writeln!(
                out,
                "static TAG{i}:std::sync::LazyLock<value::Tag>=std::sync::LazyLock::new(||value::Tag::from({text:?}));"
            )
            .unwrap();
        }
    }

    fn reference(&mut self, name: &str) -> bool {
        if let Some(index) = self.imports.remove(name) {
            self.pending.push(index);
        }
        self.checked.globals.functions.contains_key(name)
    }

    fn task(&mut self, e: &Expr) -> String {
        // A method under its qualified runtime name (ADR 0160).
        if let Some(replacement) = self.checked.rewrite(e) {
            return self.task(replacement);
        }
        let span = e.span;
        // A call of an async method (ADR 0200): the receiver, then the
        // arguments, are evaluated before the task starts.
        if let ExprKind::Method(base, method, args) = &e.kind
            && !crate::check::handler_shape(base, method)
        {
            // A moved variable receiver is read after the arguments
            // (ADR 0105).
            if crate::uniqueness::late_receiver(base, args) && self.moved(base) {
                let args = self.args(args);
                return format!(
                    "{{let a={args};let v={};method_task(v,{:?},a,d)}}",
                    self.expr(base),
                    method.text
                );
            }
            let receiver = self.expr(base);
            return format!(
                "{{let v={receiver};let a={};method_task(v,{:?},a,d)}}",
                self.args(args),
                method.text
            );
        }
        // `await Op.handle(task, handler)` for a user effect (ADR 0183).
        if let ExprKind::Method(base, method, args) = &e.kind
            && method.text == "handle"
            && let ExprKind::Var(op) = &base.kind
            && !self.locals.contains(&op.text)
            && self.checked.globals.operations.contains_key(&op.text)
        {
            let job = self.task(&args[0]);
            let callback = self.expr(&args[1]);
            return format!(
                "{{let job={job};handled(vec![({:?},{callback})],job)}}",
                op.text
            );
        }
        if let ExprKind::Call(n, args) = &e.kind {
            let name = n.text.as_str();
            if let Some(op) = crate::sync_api::operation(name) {
                return format!("portable::channel({op:?},{},{span:?})", self.args(args));
            }
            return match name {
                // Compiler options must be handled by the same trusted host
                // in Stage 1 and native stages. User programs keep cli::host.
                "Cli.args"
                | "Cli.read_frame"
                | "Cli.stdin"
                | "Cli.stderr"
                | "Process.spawn"
                | "Env.list"
                | "Fs.list"
                | "Fs.read_text"
                | "Fs.write_text"
                | "Fs.rename"
                | "Fs.exists"
                | "Fs.metadata"
                | "Fs.create_temp_dir"
                | "Fs.remove_temp"
                | "link::shiki_emit_v1"
                    if self.bootstrap =>
                {
                    format!("bootstrap_host({name:?},{},{span:?})", self.args(args))
                }
                // Only the interpreter and the runtime of Native Core link
                // the codecs of wrapped streams (ADR 0382).
                _ if crate::sync_api::stream_operation(name) => {
                    self.unsupported.get_or_insert_with(|| {
                        Diagnostic::new(
                            "SHK-B001",
                            n.span,
                            format!("{name} requires the native interpreter or --target native with --pipeline core"),
                        )
                    });
                    String::new()
                }
                "Task.join" | "Task.select" | "Task.zip" => {
                    if name != "Task.select"
                        && !self.wasm
                        && self.answered.is_empty()
                        && args.len() > 1
                        && args.iter().all(|a| {
                            let a = self.checked.rewrite(a).unwrap_or(a);
                            matches!(&a.kind, ExprKind::Call(cn, _)
                                if !self.locals.contains(&cn.text)
                                    && self.pure_async.contains_key(cn.text.as_str()))
                        })
                    {
                        let mut entries = String::new();
                        for a in args {
                            let a = self.checked.rewrite(a).unwrap_or(a);
                            let ExprKind::Call(cn, cargs) = &a.kind else {
                                unreachable!()
                            };
                            let idx = self.pure_async[cn.text.as_str()];
                            self.reference(&cn.text);
                            let eval_args = self.call_args(a.span, cargs);
                            write!(
                                entries,
                                "(f{idx}_sync as fn(Vec<V>,usize)->Fallible<V>,(|a:Vec<V>,d:usize|->portable::Job<'static>{{Box::pin(f{idx}(a,d))}}) as fn(Vec<V>,usize)->portable::Job<'static>,{eval_args},d+1),"
                            )
                            .unwrap();
                        }
                        return format!(
                            "portable::group_parallel(vec![{entries}],{},||!has_tls_handlers(),{span:?})",
                            name == "Task.zip"
                        );
                    }
                    let children = args
                        .iter()
                        .map(|a| self.task(a))
                        .collect::<Vec<_>>()
                        .join(",");
                    if name == "Task.zip" {
                        format!("portable::zip(vec![{children}],{span:?})")
                    } else {
                        format!(
                            "portable::group(vec![{children}],{},{span:?})",
                            name == "Task.select"
                        )
                    }
                }
                "Task.all" => self.task_all(args, span),
                "Console.capture" => {
                    format!(
                        "with_console_async(None,{},d,{span:?})",
                        self.task(&args[0])
                    )
                }
                "Console.handle" => format!(
                    "{{let job={};let cb={};with_console_async(Some(cb),job,d,{span:?})}}",
                    self.task(&args[0]),
                    self.expr(&args[1])
                ),
                "Task.timeout" => format!(
                    "portable::timeout(({}).integer(),{},{span:?})",
                    self.expr(&args[0]),
                    self.task(&args[1])
                ),
                "Task.sleep" | "Clock.now_millis" | "Clock.monotonic_nanos" => format!(
                    "hosted({name:?},{},d,{span:?},portable::clock)",
                    self.args(args)
                ),
                // `Clock.handle(task, now, nanos, sleep)` and the other
                // handlers that enclose a task (ADR 0183). The task is
                // prepared before the callbacks are evaluated.
                _ if !self.checked.globals.functions.contains_key(name)
                    && !self.locals.contains(name)
                    && let Some(operations) = crate::check::effects::substitutions(name) =>
                {
                    let depth = self.answered.len();
                    self.answered
                        .extend(operations.iter().filter(|op| op.contains('.')));
                    let job = self.task(&args[0]);
                    self.answered.truncate(depth);
                    let frames = operations
                        .iter()
                        .zip(&args[1..])
                        .map(|(op, callback)| format!("({op:?},{})", self.expr(callback)))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("{{let job={job};handled(vec![{frames}],job)}}")
                }
                // OS entropy under the policy's grant (ADR 0188). A handler
                // in scope when the task starts still answers first.
                "Random.bytes" | "Uuid.v4"
                    if self.checked.runtime.contains("entropy")
                        && !self.checked.globals.functions.contains_key(name)
                        && !self.locals.contains(name) =>
                {
                    format!(
                        "hosted({name:?},{},d,{span:?},entropy::random)",
                        self.args(args)
                    )
                }
                // `Io` operations on the file streams of native programs.
                // No other stream exists there (ADR 0183).
                "Io.read" | "Io.read_line" | "Io.read_until" | "Io.write" | "Io.flush"
                | "Io.close"
                    if !self.wasm
                        && self.files
                        && !self.checked.globals.functions.contains_key(name)
                        && !self.locals.contains(name) =>
                {
                    format!("host::io({name:?},{},{span:?})", self.args(args))
                }
                // Arguments, standard error, the exit status and granted
                // environment variables of native programs (ADR 0209).
                "Cli.args" | "Cli.stderr" | "Cli.exit" | "Env.get" | "Env.list"
                    if !self.wasm
                        && !self.checked.globals.functions.contains_key(name)
                        && !self.locals.contains(name) =>
                {
                    let module = if name.starts_with("Env.") {
                        "environment"
                    } else {
                        "cli"
                    };
                    format!("{module}::host({name:?},{},{span:?})", self.args(args))
                }
                // File access of native programs (ADR 0183).
                _ if name.starts_with("Fs.")
                    && crate::check::effects::substitutions(name).is_none()
                    && (!self.checked.globals.functions.contains_key(name)
                        || crate::sync_api::file_operation(name))
                    && !self.locals.contains(name)
                    && !self.wasm =>
                {
                    if matches!(name, "Fs.read_text" | "Fs.read_bytes") {
                        format!("hosted({name:?},{},d,{span:?},host::fs)", self.args(args))
                    } else {
                        format!("host::fs({name:?},{},{span:?})", self.args(args))
                    }
                }
                // Inside its handler (lexically, or on every reachable call
                // path from `main` to this helper function, #317) an operation
                // never reaches the host, so targets without that host
                // operation can run it (ADR 0183).
                _ if (self.answered.contains(&name)
                    || (self.current_always_answered & answered_op_bit(name)) != 0)
                    && !self.checked.globals.functions.contains_key(name)
                    && !self.locals.contains(name) =>
                {
                    format!("hosted({name:?},{},d,{span:?},answered)", self.args(args))
                }
                _ if name.starts_with("Fs.")
                    && crate::check::effects::substitutions(name).is_none()
                    && (!self.checked.globals.functions.contains_key(name)
                        || crate::sync_api::file_operation(name))
                    && !self.locals.contains(name) =>
                {
                    self.unsupported.get_or_insert_with(|| {
                        Diagnostic::new(
                            "SHK-B001",
                            n.span,
                            format!("{name} requires the native interpreter or --target native"),
                        )
                    });
                    return String::new();
                }
                // Cooperative channels (ADR 0181).
                "Channel.new" | "Channel.send" | "Channel.recv" | "Channel.select"
                | "Channel.close" => {
                    format!("portable::channel({name:?},{},{span:?})", self.args(args))
                }
                // Locks and atomics on the same scheduler (ADR 0186).
                "Mutex.new"
                | "Semaphore.new"
                | "Atomic.new"
                | "Atomic.load"
                | "Atomic.store"
                | "Atomic.fetch_add"
                | "Atomic.compare_exchange" => {
                    format!("portable::lock({name:?},{},{span:?})", self.args(args))
                }
                // The gate, then the update or the task, are evaluated
                // before the permit is taken, as in the interpreter.
                "Mutex.with" | "Semaphore.with" => {
                    let gate = self.expr(&args[0]);
                    if let Some(crate::Ty::Shared("Mutex", _)) = self.checked.type_at(args[0].span)
                    {
                        let update = self.expr(&args[1]);
                        format!(
                            "{{let gate={gate};let update={update};portable::update(gate,move|state|finish(Engine(d).apply(&update,vec![state],{span:?})),{span:?})}}"
                        )
                    } else {
                        let job = self.task(&args[1]);
                        format!(
                            "{{let gate={gate};let job={job};portable::guarded(gate,job,{span:?})}}"
                        )
                    }
                }
                _ if self.locals.contains(name) => {
                    // Async parameters hold named functions or async
                    // closures (ADR 0199). Snapshot the binding before
                    // evaluating task arguments.
                    format!(
                        "{{let callback={}.clone();call_async(&callback,{},d+1)}}",
                        local(name),
                        self.args(args)
                    )
                }
                _ if self.reference(name) => {
                    format!("task({name:?},{},d+1)", self.call_args(span, args))
                }
                _ => {
                    self.unsupported.get_or_insert_with(|| {
                        Diagnostic::new(
                            "SHK-B001",
                            n.span,
                            format!("{name} requires the native interpreter"),
                        )
                    });
                    String::new()
                }
            };
        }
        self.unsupported.get_or_insert_with(|| {
            Diagnostic::new(
                "SHK-B001",
                span,
                "task handlers require the native interpreter",
            )
        });
        String::new()
    }
    /// `Task.all(items, limit, worker)`. A worker closure is lowered like
    /// a closure value whose call evaluates the arguments of the task its
    /// body names and returns that task, not yet started (ADR 0170).
    fn task_all(&mut self, args: &[Expr], span: Span) -> String {
        let items = self.expr(&args[0]);
        let limit = self.expr(&args[1]);
        let worker = match &args[2].kind {
            ExprKind::Closure(c) if !c.effects.async_callback => {
                let Some((destructure, body)) = crate::check::worker_body(c) else {
                    unreachable!("checked worker closure")
                };
                let saved = std::mem::take(&mut self.locals);
                let mut captures = String::new();
                let mut reads = String::new();
                let mut names: Vec<_> = self
                    .checked
                    .captures
                    .get(&args[2].span)
                    .into_iter()
                    .flatten()
                    .collect();
                names.sort();
                for n in names {
                    self.locals.insert(n.clone());
                    let id = local(n);
                    write!(captures, "({n:?}.into(),{id}.clone()),").unwrap();
                    write!(reads, "let mut {id}=cap[{n:?}].clone();").unwrap();
                }
                let param = self.bind(&c.params[0].0);
                let mode = std::mem::replace(&mut self.mode, Mode::Sync);
                // A pattern parameter binds its names first (ADR 0223).
                let bindings: String = destructure.iter().map(|s| self.stmt(s)).collect();
                let resolved_body = self.checked.rewrite(body).unwrap_or(body);
                if !self.wasm
                    && self.answered.is_empty()
                    && let ExprKind::Call(cn, cargs) = &resolved_body.kind
                    && !self.locals.contains(&cn.text)
                    && let Some(&idx) = self.pure_async.get(cn.text.as_str())
                {
                    self.reference(&cn.text);
                    let eval_args = self.call_args(resolved_body.span, cargs);
                    self.mode = mode;
                    self.locals = saved;
                    let prepare = format!(
                        "{{let cap=Captures::from([{captures}]);move|item:V|->Fallible<Vec<V>>{{let cap=&cap;{reads}let mut {param}=item;prepared((||->Result<Vec<V>,Flow>{{{bindings}Ok({eval_args})}})())}}}}"
                    );
                    return format!(
                        "portable::all_parallel({items},{limit},{prepare},f{idx}_sync,|a:Vec<V>,d:usize|Box::pin(f{idx}(a,d)),d+1,||!has_tls_handlers(),{span:?})"
                    );
                }
                let job = self.task(body);
                self.mode = mode;
                self.locals = saved;
                format!(
                    "{{let cap=Captures::from([{captures}]);move|item:V|{{let cap=&cap;{reads}let mut {param}=item;std::future::ready(prepared((||->Result<portable::Job<'static>,Flow>{{{bindings}Ok({job})}})()))}}}}"
                )
            }
            // An async closure is a worker like a named one (ADR 0199).
            ExprKind::Closure(c) if c.effects.async_callback => format!(
                "{{let callback={};move|item:V|std::future::ready(Ok(call_async(&callback,vec![item],d+1)))}}",
                self.expr(&args[2])
            ),
            ExprKind::Var(n) if self.locals.contains(&n.text) => format!(
                "{{let callback={}.clone();move|item:V|std::future::ready(Ok(call_async(&callback,vec![item],d+1)))}}",
                local(&n.text)
            ),
            ExprKind::Var(n)
                if !self.wasm
                    && self.answered.is_empty()
                    && let Some(&idx) = self.pure_async.get(n.text.as_str()) =>
            {
                self.reference(&n.text);
                return format!(
                    "portable::all_parallel({items},{limit},|item:V|Ok(vec![item]),f{idx}_sync,|a:Vec<V>,d:usize|Box::pin(f{idx}(a,d)),d+1,||!has_tls_handlers(),{span:?})"
                );
            }
            ExprKind::Var(n) if self.reference(&n.text) => format!(
                "move|item:V|std::future::ready(Ok(task({:?},vec![item],d+1)))",
                n.text
            ),
            _ => unreachable!("checked Task.all worker"),
        };
        format!("portable::all({items},{limit},{worker},{span:?})")
    }
    /// Lower `v.sort_by(cmp)` directly to `sort_by_packed` (for `Array[Scalar]`)
    /// or `sort_by_values` (for inline closures on `Array[T]`) without boxing or
    /// allocating a `Vec<V>` on each comparison (#270).
    fn lower_sort_by(&mut self, v: &Expr, cmp: &Expr, s: Span) -> Option<String> {
        if self.checked.rewrite(v).is_some()
            || self.checked.rewrite(cmp).is_some()
            || self.nodes.get(&v.span) != Some(&1)
        {
            return None;
        }
        let crate::Ty::Array(elem_ty) = self.checked.type_at(v.span)? else {
            return None;
        };
        let scalar = self.ty_scalar(elem_ty);
        let unpack = |sc: Scalar, w: &str| match sc {
            Scalar::Int => format!("{w} as i64"),
            Scalar::Float => format!("f64::from_bits({w})"),
            Scalar::Bool => format!("{w} != 0"),
            Scalar::Char => format!("char::from_u32({w} as u32).unwrap()"),
        };
        match &cmp.kind {
            ExprKind::Var(fn_name)
                if let Some(sc) = scalar
                    && !self.locals.contains(&fn_name.text)
                    && let Some(&fi) = self.synchronous.get(fn_name.text.as_str())
                    && let Some(sig) = self.native_sigs.get(&format!("f{fi}")).cloned()
                    && sig.params == [Some(NativeTy::Scalar(sc)), Some(NativeTy::Scalar(sc))]
                    && sig.ret == Some(NativeTy::Scalar(Scalar::Int)) =>
            {
                self.reference(&fn_name.text);
                let arr = self.expr(v);
                let a = unpack(sc, "_a");
                let b = unpack(sc, "_b");
                Some(format!(
                    "sort_by_packed({arr},array::Kind::{},|_a:u64,_b:u64|f{fi}_n({a},{b},d+1),{s:?})?",
                    sc.kind()
                ))
            }
            ExprKind::Closure(c) if c.params.len() == 2 && !c.effects.async_callback => {
                let late =
                    crate::uniqueness::late_receiver(v, std::slice::from_ref(cmp)) && self.moved(v);
                let mut cap_names: Vec<String> = self
                    .checked
                    .captures
                    .get(&cmp.span)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect();
                cap_names.sort();
                let mut outer_caps = String::new();
                let mut inner_reads = String::new();
                for (k, cname) in cap_names.iter().enumerate() {
                    let id = local(cname);
                    write!(outer_caps, "let _cap{k}={id}.clone();").unwrap();
                    write!(inner_reads, "let mut {id}=_cap{k}.clone();").unwrap();
                }
                let arr = self.expr(v);
                let prefix = if late {
                    format!("{outer_caps}let _arr={arr};")
                } else {
                    format!("let _arr={arr};{outer_caps}")
                };

                let saved_locals = std::mem::take(&mut self.locals);
                let saved_natives = std::mem::take(&mut self.natives);
                let saved_reads = std::mem::take(&mut self.hoisted_reads);
                let saved_muts = std::mem::take(&mut self.hoisted_muts);
                let saved_limit = std::mem::replace(&mut self.hoisted_limit, false);
                let saved_ret = self.current_direct_ret.take();
                let saved_mode = std::mem::replace(&mut self.mode, Mode::Sync);

                for cname in &cap_names {
                    self.locals.insert(cname.clone());
                }
                let p0_name = &c.params[0].0;
                let p1_name = &c.params[1].0;
                let p0 = self.bind(p0_name);
                let p1 = self.bind(p1_name);

                let code = if let Some(sc) = scalar {
                    let mut locals_map =
                        self.native_locals(c.params.iter().map(|(p, _)| p), &c.body);
                    // Only keep params as native scalars if they aren't captured by an inner closure.
                    locals_map.retain(|span, _| {
                        *span != p0_name.span && *span != p1_name.span
                            || self.nodes.get(span) == Some(&1)
                    });
                    self.natives = locals_map;
                    let a_val = unpack(sc, "_a");
                    let b_val = unpack(sc, "_b");
                    let bind0 = if self.natives.get(&p0_name.span) == Some(&NativeTy::Scalar(sc)) {
                        format!("let mut {p0}:{}={a_val};", sc.rust())
                    } else {
                        format!("let mut {p0}={};", sc.wrap(&a_val))
                    };
                    let bind1 = if self.natives.get(&p1_name.span) == Some(&NativeTy::Scalar(sc)) {
                        format!("let mut {p1}:{}={b_val};", sc.rust())
                    } else {
                        format!("let mut {p1}={};", sc.wrap(&b_val))
                    };
                    let simple_body = !c.body.any(&mut |x| {
                        matches!(
                            &x.kind,
                            ExprKind::Return(_)
                                | ExprKind::Break(..)
                                | ExprKind::Continue(_)
                                | ExprKind::Try(_)
                                | ExprKind::Closure(_)
                                | ExprKind::For(..)
                                | ExprKind::While(..)
                                | ExprKind::Apply(..)
                                | ExprKind::Call(..)
                                | ExprKind::Method(..)
                        ) || matches!(&x.kind, ExprKind::Unary(op, _) if matches!(op.as_str(), "defer" | "errdefer"))
                    });
                    let eval_body = if simple_body {
                        format!("Ok({})", self.native(&c.body, Scalar::Int))
                    } else {
                        let body = self.expr(&c.body);
                        format!("let _r=finish((||->Eval{{Ok({body})}})())?;Ok(int_of(&_r))")
                    };
                    format!(
                        "{{{prefix}sort_by_packed(_arr,array::Kind::{},|_a:u64,_b:u64|->Fallible<i64>{{enter(d+1,{s:?})?;{inner_reads}{bind0}{bind1}{eval_body}}},{s:?})?}}",
                        sc.kind()
                    )
                } else {
                    self.natives = self.native_locals(std::iter::empty(), &c.body);
                    let body = self.expr(&c.body);
                    format!(
                        "{{{prefix}sort_by_values(_arr,|_a:&V,_b:&V|->Fallible<i64>{{enter(d+1,{s:?})?;{inner_reads}let mut {p0}=_a.clone();let mut {p1}=_b.clone();let _r=finish((||->Eval{{Ok({body})}})())?;Ok(int_of(&_r))}},{s:?})?}}"
                    )
                };

                self.locals = saved_locals;
                self.natives = saved_natives;
                self.hoisted_reads = saved_reads;
                self.hoisted_muts = saved_muts;
                self.hoisted_limit = saved_limit;
                self.current_direct_ret = saved_ret;
                self.mode = saved_mode;
                Some(code)
            }
            _ => None,
        }
    }

    /// Emit a direct call to `{id}_n` passing unboxed native arguments and
    /// preserving `late_calls` evaluation order (ADR 0240).
    fn call_native_fn(&mut self, call: Span, id: &str, args: &[Expr], sig: &NativeSig) -> String {
        let late =
            self.checked.globals.late_calls.contains(&call) && args.iter().any(|a| self.moved(a));
        if !late {
            let mut code = format!("{id}_n(");
            for (arg, pty) in args.iter().zip(&sig.params) {
                match pty {
                    Some(ty) => write!(code, "{},", self.native_val(arg, ty)),
                    None => write!(code, "{},", self.expr(arg)),
                }
                .unwrap();
            }
            code.push_str("d+1)?");
            return code;
        }
        let mut lets = String::new();
        let mut items = vec![String::new(); args.len()];
        for i in crate::uniqueness::argument_order(args) {
            let arg = &args[i];
            let code = match &sig.params[i] {
                Some(ty) => self.native_val(arg, ty),
                None => self.expr(arg),
            };
            items[i] = if matches!(arg.kind, ExprKind::Var(_)) {
                code
            } else {
                write!(lets, "let late{i}={code};").unwrap();
                format!("late{i}")
            };
        }
        let joined: String = items.iter().map(|x| format!("{x},")).collect();
        if lets.is_empty() {
            format!("{id}_n({joined}d+1)?")
        } else {
            format!("{{{lets}{id}_n({joined}d+1)?}}")
        }
    }

    /// Emit a direct call to method `{id}_n` passing unboxed receiver and
    /// arguments, preserving `late_receiver` evaluation order.
    fn call_native_method(&mut self, id: &str, v: &Expr, args: &[Expr], sig: &NativeSig) -> String {
        let late = crate::uniqueness::late_receiver(v, args) && self.moved(v);
        if late {
            let mut code = String::from("{");
            for (k, (arg, pty)) in args.iter().zip(&sig.params[1..]).enumerate() {
                match pty {
                    Some(ty) => write!(
                        code,
                        "let a{k}:{}={};",
                        self.native_rust(ty),
                        self.native_val(arg, ty)
                    ),
                    None => write!(code, "let a{k}={};", self.expr(arg)),
                }
                .unwrap();
            }
            let recv = match &sig.params[0] {
                Some(ty) => self.native_val(v, ty),
                None => self.expr(v),
            };
            write!(code, "{id}_n({recv}").unwrap();
            for k in 0..args.len() {
                write!(code, ",a{k}").unwrap();
            }
            code.push_str(",d+1)?}");
            code
        } else {
            let recv = match &sig.params[0] {
                Some(ty) => self.native_val(v, ty),
                None => self.expr(v),
            };
            let mut code = format!("{id}_n({recv}");
            for (arg, pty) in args.iter().zip(&sig.params[1..]) {
                match pty {
                    Some(ty) => write!(code, ",{}", self.native_val(arg, ty)),
                    None => write!(code, ",{}", self.expr(arg)),
                }
                .unwrap();
            }
            code.push_str(",d+1)?");
            code
        }
    }

    /// Find local `Array[Scalar]` variables that can be hoisted to `SliceRef`
    /// (read-only) or `SliceMut` (in-place indexed writes) for a synchronous
    /// loop over `cond` (optional) and `body` (#269).
    #[allow(clippy::type_complexity)]
    fn find_loop_slices(
        &self,
        cond: Option<&Expr>,
        body: &Expr,
        allow_mut: bool,
    ) -> (Vec<(String, Scalar)>, Vec<(String, Scalar)>) {
        if self.mode != Mode::Sync {
            return (Vec::new(), Vec::new());
        }
        // Candidate names: local `Array[Scalar]` variables not already hoisted.
        let mut candidates: HashMap<String, Scalar> = HashMap::new();
        let mut reads: HashSet<String> = HashSet::new();
        let mut writes: HashSet<String> = HashSet::new();
        let mut disqualified: HashSet<String> = HashSet::new();
        let mut has_defer = false;
        let checked = self.checked;

        let mut visit = |root: &Expr, in_cond: bool| {
            // Walk with explicit parent awareness so allowed `Index(Var(n), i)`,
            // `Method(Var(n), "len", [])`, and `Assign(n, [Index(i)], ..)` do
            // not get flagged as general `Var(n)` reads.
            #[allow(clippy::too_many_arguments)]
            fn walk(
                this: &Lower<'_>,
                e: &Expr,
                in_cond: bool,
                candidates: &mut HashMap<String, Scalar>,
                reads: &mut HashSet<String>,
                writes: &mut HashSet<String>,
                disqualified: &mut HashSet<String>,
                has_defer: &mut bool,
            ) {
                if this.checked.rewrite(e).is_some() {
                    // Conservative: any rewritten node disqualifies all vars inside.
                    e.any(&mut |x| {
                        if let ExprKind::Var(n) = &x.kind {
                            disqualified.insert(n.text.clone());
                        }
                        false
                    });
                    return;
                }
                use ExprKind::*;
                match &e.kind {
                    Unary(op, inner) if matches!(op.as_str(), "defer" | "errdefer") => {
                        *has_defer = true;
                        walk(
                            this,
                            inner,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    Closure(c) => {
                        c.body.any(&mut |x| {
                            if let Var(n) = &x.kind {
                                disqualified.insert(n.text.clone());
                            }
                            if let Block(stmts, _) = &x.kind {
                                for st in stmts {
                                    if let Statement::Assign(n, ..) = st {
                                        disqualified.insert(n.text.clone());
                                    }
                                }
                            }
                            false
                        });
                    }
                    Index(a, i)
                        if let Var(n) = &a.kind
                            && this.locals.contains(&n.text)
                            && !this.hoisted_reads.contains_key(&n.text)
                            && !this.hoisted_muts.contains_key(&n.text)
                            && !this.moved(a)
                            && this.nodes.get(&a.span) == Some(&1)
                            && this.scalar(i) == Some(Scalar::Int)
                            && crate::eval::cannot_assign(i)
                            && let Some(ty) = this.local_elements(n) =>
                    {
                        candidates.entry(n.text.clone()).or_insert(ty);
                        reads.insert(n.text.clone());
                        walk(
                            this,
                            i,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    Method(x, m, args)
                        if args.is_empty()
                            && m.text == "len"
                            && let Var(n) = &x.kind
                            && this.locals.contains(&n.text)
                            && !this.hoisted_reads.contains_key(&n.text)
                            && !this.hoisted_muts.contains_key(&n.text)
                            && !this.moved(x)
                            && this.nodes.get(&x.span) == Some(&1)
                            && !this.checked.globals.identities.contains_key(&m.span)
                            && let Some(ty) = this.local_elements(n) =>
                    {
                        candidates.entry(n.text.clone()).or_insert(ty);
                        reads.insert(n.text.clone());
                    }
                    Var(n) => {
                        disqualified.insert(n.text.clone());
                    }
                    Block(stmts, tail) => {
                        for st in stmts {
                            match st {
                                Statement::Let { name, value, .. } => {
                                    disqualified.insert(name.text.clone());
                                    walk(
                                        this,
                                        value,
                                        in_cond,
                                        candidates,
                                        reads,
                                        writes,
                                        disqualified,
                                        has_defer,
                                    );
                                }
                                Statement::Bind(p, _, value) => {
                                    for b in p.bindings() {
                                        disqualified.insert(b.text.clone());
                                    }
                                    walk(
                                        this,
                                        value,
                                        in_cond,
                                        candidates,
                                        reads,
                                        writes,
                                        disqualified,
                                        has_defer,
                                    );
                                }
                                Statement::Assign(n, path, op, rhs) => {
                                    if !in_cond
                                        && let Some(Some(i)) = Place::element(path)
                                        && !this.hoisted_reads.contains_key(&n.text)
                                        && !this.hoisted_muts.contains_key(&n.text)
                                        && let Some(ty) = this.local_elements(n)
                                        && this.scalar(rhs) == Some(ty)
                                        && this.scalar(i) == Some(Scalar::Int)
                                        && let op = this.checked.globals.assignment_op(n, op)
                                        && (op == "="
                                            || scalar_op(
                                                ty,
                                                &op[..op.len() - 1],
                                                "old",
                                                "rhs",
                                                n.span,
                                            )
                                            .is_some())
                                    {
                                        candidates.entry(n.text.clone()).or_insert(ty);
                                        writes.insert(n.text.clone());
                                        walk(
                                            this,
                                            i,
                                            in_cond,
                                            candidates,
                                            reads,
                                            writes,
                                            disqualified,
                                            has_defer,
                                        );
                                        walk(
                                            this,
                                            rhs,
                                            in_cond,
                                            candidates,
                                            reads,
                                            writes,
                                            disqualified,
                                            has_defer,
                                        );
                                    } else {
                                        disqualified.insert(n.text.clone());
                                        for step in path {
                                            if let Place::Index(i) = step {
                                                walk(
                                                    this,
                                                    i,
                                                    in_cond,
                                                    candidates,
                                                    reads,
                                                    writes,
                                                    disqualified,
                                                    has_defer,
                                                );
                                            }
                                        }
                                        walk(
                                            this,
                                            rhs,
                                            in_cond,
                                            candidates,
                                            reads,
                                            writes,
                                            disqualified,
                                            has_defer,
                                        );
                                    }
                                }
                                Statement::Assert(v) | Statement::Discard(v) => {
                                    walk(
                                        this,
                                        v,
                                        in_cond,
                                        candidates,
                                        reads,
                                        writes,
                                        disqualified,
                                        has_defer,
                                    );
                                }
                            }
                        }
                        if let Some(t) = tail {
                            walk(
                                this,
                                t,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                    }
                    While(c, spec, b) => {
                        for inv in &spec.invariants {
                            walk(
                                this,
                                inv,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                        if let Some(d) = &spec.decreases {
                            walk(
                                this,
                                d,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                        walk(
                            this,
                            c,
                            true,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        walk(
                            this,
                            b,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    For(p, items, spec, b) => {
                        for bname in p.bindings() {
                            disqualified.insert(bname.text.clone());
                        }
                        for inv in &spec.invariants {
                            walk(
                                this,
                                inv,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                        if let Some(d) = &spec.decreases {
                            walk(
                                this,
                                d,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                        walk(
                            this,
                            items,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        walk(
                            this,
                            b,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    If(c, y, n) => {
                        walk(
                            this,
                            c,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        walk(
                            this,
                            y,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        if let Some(n) = n {
                            walk(
                                this,
                                n,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                    }
                    Match(v, arms) => {
                        walk(
                            this,
                            v,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        for arm in arms {
                            for bname in arm.pattern.bindings() {
                                disqualified.insert(bname.text.clone());
                            }
                            if let Some(g) = &arm.guard {
                                walk(
                                    this,
                                    g,
                                    in_cond,
                                    candidates,
                                    reads,
                                    writes,
                                    disqualified,
                                    has_defer,
                                );
                            }
                            walk(
                                this,
                                &arm.body,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                    }
                    Call(_, args) | Array(args) => {
                        for a in args {
                            walk(
                                this,
                                a,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                    }
                    Method(v, _, args) | Apply(v, args) => {
                        walk(
                            this,
                            v,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        for a in args {
                            walk(
                                this,
                                a,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                    }
                    Index(x, y) | Binary(_, x, y) => {
                        walk(
                            this,
                            x,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                        walk(
                            this,
                            y,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                        for (_, v) in fields {
                            walk(
                                this,
                                v,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                    }
                    Update(_, fields, base) => {
                        for (_, v) in fields {
                            walk(
                                this,
                                v,
                                in_cond,
                                candidates,
                                reads,
                                writes,
                                disqualified,
                                has_defer,
                            );
                        }
                        walk(
                            this,
                            base,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    Field(x, _)
                    | Unary(_, x)
                    | Try(x)
                    | Construct(_, x, _)
                    | Quantifier(_, _, _, x) => {
                        walk(
                            this,
                            x,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    Return(Some(x)) | Break(_, Some(x)) => {
                        walk(
                            this,
                            x,
                            in_cond,
                            candidates,
                            reads,
                            writes,
                            disqualified,
                            has_defer,
                        );
                    }
                    Lit(_) | Return(None) | Break(_, None) | Continue(_) => {}
                }
            }
            walk(
                self,
                root,
                in_cond,
                &mut candidates,
                &mut reads,
                &mut writes,
                &mut disqualified,
                &mut has_defer,
            );
        };
        let _ = checked;
        if let Some(c) = cond {
            visit(c, true);
        }
        visit(body, false);
        let mut ro = Vec::new();
        let mut rw = Vec::new();
        let mut names: Vec<(String, Scalar)> = candidates.into_iter().collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, ty) in names {
            if disqualified.contains(&name) {
                continue;
            }
            if writes.contains(&name) {
                if allow_mut && !has_defer {
                    rw.push((name, ty));
                }
            } else if reads.contains(&name) {
                ro.push((name, ty));
            }
        }
        (ro, rw)
    }

    fn args(&mut self, args: &[Expr]) -> String {
        format!(
            "vec![{}]",
            args.iter()
                .map(|a| self.expr(a))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    /// `args` for the call at `call`, read in `arguments`' order.
    fn call_args(&mut self, call: Span, args: &[Expr]) -> String {
        let (lets, items) = self.arguments(call, args);
        if lets.is_empty() {
            format!("vec![{}]", items.join(","))
        } else {
            format!("{{{lets}vec![{}]}}", items.join(","))
        }
    }
    /// The code of each argument of the call at `call`. Where the analysis
    /// reads plain variable arguments after the others and one of them
    /// moves, the other arguments are evaluated first into `late{i}`
    /// bindings of `lets`, and the variables are read after them
    /// (ADR 0240).
    fn arguments(&mut self, call: Span, args: &[Expr]) -> (String, Vec<String>) {
        let late =
            self.checked.globals.late_calls.contains(&call) && args.iter().any(|a| self.moved(a));
        if !late {
            return (String::new(), args.iter().map(|a| self.expr(a)).collect());
        }
        let mut lets = String::new();
        let mut items = vec![String::new(); args.len()];
        for i in crate::uniqueness::argument_order(args) {
            let code = self.expr(&args[i]);
            items[i] = if matches!(args[i].kind, ExprKind::Var(_)) {
                code
            } else {
                write!(lets, "let late{i}={code};").unwrap();
                format!("late{i}")
            };
        }
        (lets, items)
    }
    fn opt(&mut self, e: Option<&Expr>) -> String {
        e.map_or_else(|| "UNIT".into(), |e| self.expr(e))
    }
    fn pattern(&mut self, p: &Pattern, v: &str, bindings: &mut String) -> String {
        let p = self.checked.pattern_rewrite(p).unwrap_or(p);
        match &p.kind {
            PatKind::Wild => "true".into(),
            PatKind::Bind(n) => {
                let id = self.bind(n);
                if let Some(ty) = self.natives.get(&n.span).cloned() {
                    writeln!(
                        bindings,
                        "let mut {id}:{}={};",
                        self.native_rust(&ty),
                        self.native_from_v(&ty, v)
                    )
                    .unwrap();
                } else {
                    writeln!(bindings, "let mut {id}=(*{v}).clone();").unwrap();
                }
                "true".into()
            }
            PatKind::Lit(l) => format!("*{v}=={}", lit(&self.checked.globals.literal(l, p.span))),
            PatKind::Variant(n, ps) => {
                let text = tag(&n.text);
                let mut check = if static_tag(text) {
                    format!("variant({v},{text:?})")
                } else {
                    // The program's variants share the tag's name, which
                    // compares by address (ADR 0233).
                    let shared = self.tag(text);
                    let shared = shared.strip_suffix(".clone()").unwrap_or(&shared);
                    format!("variant_is({v},&{shared})")
                };
                for (i, sub) in ps.iter().enumerate() {
                    let cond = self.pattern(sub, &format!("part({v},{i})"), bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
            // The checks are pure, so the bindings re-test the alternatives
            // to copy the payloads of the one that matched.
            PatKind::Or(alternatives) => {
                let names: Vec<String> = p.bindings().iter().map(|n| self.bind(n)).collect();
                let tuple = format!("({},)", names.join(","));
                let targets: Vec<String> = names.iter().map(|n| format!("mut {n}")).collect();
                let targets = format!("({},)", targets.join(","));
                let mut checks = vec![];
                let mut select = String::new();
                for alt in alternatives {
                    let mut inner = String::new();
                    let cond = self.pattern(alt, v, &mut inner);
                    write!(select, "if {cond}{{{inner}{tuple}}}else ").unwrap();
                    checks.push(format!("({cond})"));
                }
                if !names.is_empty() {
                    writeln!(bindings, "let {targets}={select}{{unreachable!()}};").unwrap();
                }
                checks.join("||")
            }
            PatKind::Struct(record, fields, _) => {
                let mut check = String::from("true");
                for (name, sub) in fields {
                    let field = if self.checked.globals.records.contains_key(&record.text) {
                        self.field_access(&record.text, &name.text, "", v)
                    } else {
                        format!("member({v},{:?})", name.text)
                    };
                    let cond = self.pattern(sub, &field, bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
            PatKind::Range(lo_pattern, hi_pattern, _) => {
                let (lo, hi, inclusive) = p.kind.range().expect("checked range bounds");
                let globals = &self.checked.globals;
                let lo = lit(&globals.literal(lo, lo_pattern.span));
                let hi = lit(&globals.literal(hi, hi_pattern.span));
                format!("within({v},{lo},{hi},{inclusive})")
            }
            PatKind::Slice(prefix, rest, suffix) => {
                let fixed = prefix.len() + suffix.len();
                let mut check = if rest.is_some() {
                    format!("elements({v})>={fixed}")
                } else {
                    format!("elements({v})=={fixed}")
                };
                for (i, sub) in prefix.iter().enumerate() {
                    let cond = self.pattern(sub, &format!("&element({v},{i})"), bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                for (i, sub) in suffix.iter().enumerate() {
                    let at = format!("&element({v},elements({v})-{})", suffix.len() - i);
                    let cond = self.pattern(sub, &at, bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                if let Some(rest) = rest {
                    let at = format!("&middle({v},{},{})", prefix.len(), suffix.len());
                    let cond = self.pattern(rest, &at, bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
            PatKind::StrPrefix(prefix, rest) => {
                let mut check = format!("str_starts_with({v},{:?})", prefix.as_str());
                let at = format!("&str_tail({v},{})", prefix.len());
                let cond = self.pattern(rest, &at, bindings);
                write!(check, "&&({cond})").unwrap();
                check
            }
            PatKind::At(n, inner) => {
                let check = self.pattern(inner, v, bindings);
                let id = self.bind(n);
                if let Some(ty) = self.natives.get(&n.span).cloned() {
                    writeln!(
                        bindings,
                        "let mut {id}:{}={};",
                        self.native_rust(&ty),
                        self.native_from_v(&ty, v)
                    )
                    .unwrap();
                } else {
                    writeln!(bindings, "let mut {id}=(*{v}).clone();").unwrap();
                }
                check
            }
        }
    }
    fn stmt(&mut self, s: &Statement) -> String {
        match s {
            Statement::Bind(p, _, value) => {
                let rhs = self.expr(value);
                let mut bindings = String::new();
                self.pattern(p, "&unpacked", &mut bindings);
                format!("let unpacked={rhs};{bindings}drop(unpacked);")
            }
            Statement::Let { name, value, .. } => {
                if let Some(ty) = self.natives.get(&name.span).cloned() {
                    let rty = self.native_rust(&ty);
                    // The pattern bound a value, or a counted loop a native type.
                    let rhs = if rebinding(name, value) {
                        format!("Rebind::<{rty}>::rebind(&{})", local(&name.text))
                    } else {
                        self.native_val(value, &ty)
                    };
                    return format!("let mut {}:{rty}={rhs};", self.bind(name));
                }
                let rhs = self.expr(value);
                format!("let mut {}={rhs};", self.bind(name))
            }
            Statement::Discard(e) => self.effect(e),
            Statement::Assert(e) if self.checked.globals.ghost_clause(e) => String::new(),
            Statement::Assert(
                e @ Expr {
                    kind: ExprKind::Binary(op, l, r),
                    span,
                },
            ) if crate::value::is_comparison(op)
                && !self
                    .checked
                    .globals
                    .rewrites
                    .contains_key(&(std::ptr::from_ref(e) as usize)) =>
            {
                if self.checked.runtime.contains("exact") {
                    format!(
                        "{{let l={};let r={};let ok=standard::exact::compare(&l,{op:?},&r,{span:?})?;assertion_check({op:?},ok,&l,&r,{span:?})?;}}",
                        self.expr(l),
                        self.expr(r)
                    )
                } else {
                    format!(
                        "assertion({op:?},{},{},{span:?})?;",
                        self.expr(l),
                        self.expr(r)
                    )
                }
            }
            Statement::Assert(e) => format!(
                "guard({},\"SHK-R003\",\"assertion failed\",{:?})?;",
                self.expr(e),
                e.span
            ),
            // A local held as an unboxed scalar, Copy struct, or Option (#269).
            // Supports whole assignment and nested field-chain updates (`p.vx -= ...`).
            Statement::Assign(n, path, op, rhs) if let Some(root_ty) = self.native_local_ty(n) => {
                let id = local(&n.text);
                let mut cur_ty = root_ty;
                let mut place = id;
                for step in path {
                    let Place::Field(f) = step else {
                        unreachable!("checked native local place")
                    };
                    let NativeTy::Struct(sid) = cur_ty else {
                        unreachable!("checked native struct field")
                    };
                    let spec = &self.native_structs[sid].fields;
                    let slot = spec
                        .binary_search_by(|(sf, _)| sf.as_str().cmp(&f.text))
                        .expect("checked native struct slot");
                    write!(place, ".f{slot}").unwrap();
                    cur_ty = spec[slot].1.clone();
                }
                let op = self.checked.globals.assignment_op(n, op);
                if op == "=" {
                    return format!("{place}={};", self.native_val(rhs, &cur_ty));
                }
                let NativeTy::Scalar(ty) = cur_ty else {
                    unreachable!("checked compound assign on scalar")
                };
                let op = op.strip_suffix('=').unwrap_or(op);
                if self.scalar(rhs) == Some(ty)
                    && let Some(next) = scalar_op(ty, op, "old", "rhs", n.span)
                {
                    return format!(
                        "{{let old={place};let rhs={};{place}={next};}}",
                        self.native(rhs, ty)
                    );
                }
                let general = self.binary(&ty.wrap("old"), op, "rhs", n.span);
                format!(
                    "{{let old={place};let rhs={};{place}={}(&{general});}}",
                    self.expr(rhs),
                    ty.read()
                )
            }
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && path.is_empty()
                    && let Some(kind) = crate::eval::self_mutate(n, rhs) =>
            {
                let id = local(&n.text);
                match kind {
                    // Only a string appends in place: any other `+`, including a
                    // user `Add` the checker elaborated, takes the ordinary path.
                    crate::eval::SelfMut::StringAdd(arg) => format!(
                        "{{if matches!({id},V::Lit(Literal::String(_))){{let arg={};{id}.string_append_in_place(arg);}}else{{{id}={};}}}}",
                        self.expr(arg),
                        self.expr(rhs)
                    ),
                    crate::eval::SelfMut::Method(method, args) if args.len() == 2 => format!(
                        "{{let k={};let v={};match &{id}{{V::Map(..)=>{{{id}.map_insert_in_place(k,v,{:?})?;}},V::EnumMap(..)=>{{{id}.enum_map_set_in_place(k,v,{:?})?;}},V::Array(..) if {method:?}==\"insert\"=>{{{id}.insert_in_place(&k,v,{:?})?;}},V::Array(..) if {method:?}==\"set\"=>{{{id}.replace_index(k,v,{:?})?;}},_=>{{{id}=method({id}.clone(),{method:?},vec![k,v],d,{:?})?;}}}}}}",
                        self.expr(&args[0]),
                        self.expr(&args[1]),
                        rhs.span,
                        rhs.span,
                        rhs.span,
                        rhs.span,
                        rhs.span
                    ),
                    crate::eval::SelfMut::Method(method, args) => {
                        if method == "push"
                            && let Some(ty) = self.local_elements(n)
                            && self.scalar(&args[0]) == Some(ty)
                        {
                            return format!(
                                "{}({}&mut {id},{},{:?})?;",
                                ty.push(),
                                "",
                                self.native(&args[0], ty),
                                rhs.span
                            );
                        }
                        let arg = self.expr(&args[0]);
                        match method {
                            "push" => format!(
                                "{{let arg={arg};match &{id}{{V::Array(..)=>{{{id}.grow_in_place(\"push\",arg,{:?})?;}},V::Queue(..)=>{{queue_push(&mut {id},\"push\",arg,d,{:?})?;}},V::Soa(..)=>{{{id}.soa_push_in_place(arg,{:?})?;}},_=>{{{id}=method({id}.clone(),\"push\",vec![arg],d,{:?})?;}}}}}}",
                                rhs.span, rhs.span, rhs.span, rhs.span
                            ),
                            "concat" | "extend" => format!(
                                "{{let arg={arg};if matches!({id},V::Array(..)){{{id}.grow_in_place({method:?},arg,{:?})?;}}else{{{id}=method({id}.clone(),{method:?},vec![arg],d,{:?})?;}}}}",
                                rhs.span, rhs.span
                            ),
                            "push_front" | "push_back" => format!(
                                "{{let arg={arg};if matches!({id},V::Queue(..)){{queue_push(&mut {id},{method:?},arg,d,{:?})?;}}else{{{id}=method({id}.clone(),{method:?},vec![arg],d,{:?})?;}}}}",
                                rhs.span, rhs.span
                            ),
                            "insert" => format!(
                                "{{let arg={arg};match &{id}{{V::Set(_)=>{{{id}.set_mutate_in_place(\"insert\",arg);}},V::EnumSet(_)=>{{{id}.enum_set_mutate_in_place(\"insert\",arg);}},_=>{{{id}=method({id}.clone(),\"insert\",vec![arg],d,{:?})?;}}}}}}",
                                rhs.span
                            ),
                            "remove" => format!(
                                "{{let arg={arg};match &{id}{{V::Map(..)=>{{{id}.map_remove_in_place(arg,{:?})?;}},V::Set(_)=>{{{id}.set_mutate_in_place(\"remove\",arg);}},V::EnumSet(_)=>{{{id}.enum_set_mutate_in_place(\"remove\",arg);}},_=>{{{id}=method({id}.clone(),\"remove\",vec![arg],d,{:?})?;}}}}}}",
                                rhs.span, rhs.span
                            ),
                            _ => unreachable!(),
                        }
                    }
                }
            }
            // `x += e` on a scalar local computes natively, reading the old
            // value first as the general path does (ADR 0231).
            Statement::Assign(n, path, op, rhs)
                if path.is_empty()
                    && op != "="
                    && self.locals.contains(&n.text)
                    && let Some(ty) = self.scalar(rhs)
                    && let Some(op) =
                        self.checked.globals.assignment_op(n, op).strip_suffix('=')
                    && match self
                        .checked
                        .definition(n.span)
                        .and_then(|d| self.checked.type_at(d))
                    {
                        Some(crate::Ty::Int) => ty == Scalar::Int,
                        Some(crate::Ty::F64) => ty == Scalar::Float,
                        _ => false,
                    }
                    && scalar_op(ty, op, "old", "rhs", n.span).is_some() =>
            {
                let id = local(&n.text);
                let next = scalar_op(ty, op, "old", "rhs", n.span).unwrap();
                format!(
                    "{{let old={}(&{id});let rhs={};{id}={};}}",
                    ty.read(),
                    self.native(rhs, ty),
                    ty.wrap(&next)
                )
            }
            // `s += t` appends to the local's own string (ADR 0127), as
            // `Vm::statement` does.
            Statement::Assign(n, path, op, rhs)
                if op == "+="
                    && path.is_empty()
                    && self.checked.globals.assignment_op(n, op) == "+="
                    && crate::eval::cannot_assign(rhs) =>
            {
                let id = local(&n.text);
                let general = self.binary("old", "+", "arg", n.span);
                format!(
                    "{{let arg={};if matches!((&{id},&arg),(V::Lit(Literal::String(_)),V::Lit(Literal::String(_)))){{{id}.string_append_in_place(arg);}}else{{let old={id}.clone();{id}={general};}}}}",
                    self.expr(rhs)
                )
            }
            // `x.f[i] = x.f[i].push(v)`: the same order and fallback as
            // `Vm::mutate_place` (ADR 0105).
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && !path.is_empty()
                    && let Some((method, args)) = crate::eval::place_mutate(n, path, rhs) =>
            {
                let id = local(&n.text);
                let mut body = self.steps(&id, path);
                let values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Vec<_>>()
                    .join(",");
                let general = self.expr(rhs);
                let span = rhs.span;
                write!(
                    body,
                    "if {id}.part(&steps).is_some_and(|p|p.updates_in_place({method:?},{})){{let args=vec![{values}];{id}.modify_place(&steps,{span:?},|part:&mut V|update_part(part,{method:?},args,d,{span:?}))?;}}else{{let rhs={general};{id}.assign_place(&steps,rhs,{:?})?;}}}}",
                    args.len(),
                    n.span
                )
                .unwrap();
                body
            }
            // `xs[i] = e` and `xs[i] += e` on a local array of scalars write
            // the element natively, in the order of the general case below:
            // the index, its check or the old element, the right-hand side,
            // the operation and the write (ADR 0231).
            Statement::Assign(n, path, op, rhs)
                if let Some(Some(i)) = Place::element(path)
                    && let Some(ty) = self.local_elements(n)
                    && self.scalar(rhs) == Some(ty)
                    && self.scalar(i) == Some(Scalar::Int)
                    && let op = self.checked.globals.assignment_op(n, op)
                    && (op == "="
                        || scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span).is_some()) =>
            {
                let id = local(&n.text);
                let index = self.native(i, Scalar::Int);
                let pure_rhs = matches!(rhs.kind, ExprKind::Lit(_) | ExprKind::Var(_));
                if let Some((sl, hty)) = self.hoisted_muts.get(&n.text).cloned()
                    && hty == ty
                {
                    let mut body = format!("{{let idx:i64={index};");
                    if op == "=" {
                        if !pure_rhs {
                            write!(body, "{sl}.check_bounds(idx,{:?})?;", i.span).unwrap();
                        }
                    } else {
                        write!(body, "let old={sl}.{}(idx,{:?})?;", ty.element(), i.span).unwrap();
                    }
                    write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
                    if op != "=" {
                        let value =
                            scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span).unwrap();
                        write!(body, "let rhs:{}={value};", ty.rust()).unwrap();
                    }
                    write!(body, "{sl}.{}(idx,rhs,{:?})?;}}", ty.put(), i.span).unwrap();
                    return body;
                }
                let mut body = format!("{{let idx:i64={index};");
                if op == "=" {
                    if !pure_rhs {
                        write!(body, "array_check_bounds(&{id},idx,{:?})?;", i.span).unwrap();
                    }
                } else {
                    write!(body, "let old={}(&{id},idx,{:?})?;", ty.element(), i.span).unwrap();
                }
                write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
                if op != "=" {
                    let value = scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span).unwrap();
                    write!(body, "let rhs:{}={value};", ty.rust()).unwrap();
                }
                write!(body, "{}(&mut {id},idx,rhs,{:?})?;}}", ty.put(), i.span).unwrap();
                body
            }
            // `xs[i] = s` on a local `Array[CopyStruct]` overwrites the record
            // element in place when uniquely owned, avoiding heap allocation (#269).
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && let Some(Some(i)) = Place::element(path)
                    && let Some(sid) = self.local_struct_elements(n)
                    && self.scalar(i) == Some(Scalar::Int) =>
            {
                let id = local(&n.text);
                let index = self.native(i, Scalar::Int);
                let pure_rhs = matches!(rhs.kind, ExprKind::Lit(_) | ExprKind::Var(_));
                let mut body = format!("{{let idx:i64={index};");
                if !pure_rhs {
                    write!(body, "array_check_bounds(&{id},idx,{:?})?;", i.span).unwrap();
                }
                let val = self.native_val(rhs, &NativeTy::Struct(sid));
                write!(
                    body,
                    "let rhs:NS{sid}={val};rhs.write_to_v(item_ref_mut(&mut {id},idx,{:?})?,{:?})?;}}",
                    i.span, rhs.span
                )
                .unwrap();
                body
            }
            Statement::Assign(n, path, op, rhs) if let Some(index) = Place::element(path) => {
                let op = self.checked.globals.assignment_op(n, op);
                let id = local(&n.text);
                let mut body = String::from("{");
                if let Some(i) = index {
                    if op == "=" {
                        write!(
                            body,
                            "let idx={};{id}.check_index(&idx,{:?})?;",
                            self.expr(i),
                            i.span
                        )
                        .unwrap();
                    } else {
                        write!(
                            body,
                            "let idx={};let old={id}.index(&idx,{:?})?;",
                            self.expr(i),
                            i.span
                        )
                        .unwrap();
                    }
                } else if op != "=" {
                    // A plain `=` never reads the old value; cloning it would
                    // force a copy of a shared array in the right-hand side.
                    write!(body, "let old={id}.clone();").unwrap();
                }
                write!(body, "let rhs={};", self.expr(rhs)).unwrap();
                if op != "=" {
                    let rhs = self.binary("old", &op[..1], "rhs", n.span);
                    write!(body, "let rhs={rhs};").unwrap();
                }
                if let Some(i) = index {
                    write!(body, "{id}.replace_index(idx,rhs,{:?})?;", i.span).unwrap();
                } else {
                    write!(body, "{id}=rhs;").unwrap();
                }
                body.push('}');
                body
            }
            // Same order as the interpreter: each index is checked when it
            // is evaluated, then the old value, the RHS and the write.
            Statement::Assign(n, path, op, rhs)
                if let Some(code) = self.scalar_place_write(n, path, op, rhs) =>
            {
                code
            }
            Statement::Assign(n, path, op, rhs) => {
                let op = self.checked.globals.assignment_op(n, op);
                let id = local(&n.text);
                let mut body = self.steps(&id, path);
                if op != "=" {
                    write!(body, "let old={id}.read_place(&steps)?;").unwrap();
                }
                write!(body, "let rhs={};", self.expr(rhs)).unwrap();
                if op != "=" {
                    let rhs = self.binary("old", &op[..1], "rhs", n.span);
                    write!(body, "let rhs={rhs};").unwrap();
                }
                write!(body, "{id}.assign_place(&steps,rhs,{:?})?;}}", n.span).unwrap();
                body
            }
        }
    }
    /// Open a block that evaluates the projections of an assignment target
    /// into `steps`, checking each index as soon as it is evaluated.
    fn steps(&mut self, id: &str, path: &[Place]) -> String {
        let mut body = String::from("{let mut steps=Vec::new();");
        for place in path {
            match place {
                Place::Field(field) => {
                    write!(body, "steps.push(value::Step::Field({:?}));", field.text).unwrap();
                }
                Place::Index(i) => write!(
                    body,
                    "steps.push(value::Step::from_index({},{:?}));{id}.check_place(&steps)?;",
                    self.expr(i),
                    i.span
                )
                .unwrap(),
            }
        }
        body
    }
    /// The cancellation check of a loop iteration. Every iteration checks
    /// the task's deadline, which the runtime inlines; in a task, every
    /// 16th iteration instead reaches the scheduler's checkpoint, which
    /// also lets other tasks run (ADR 0231). The loop declares `_ticks`
    /// with `LOOP_TICKS`.
    fn checkpoint(&self, span: Span) -> String {
        if self.mode == Mode::Task {
            format!(
                "_ticks=_ticks.wrapping_add(1);if _ticks&15==0{{portable::checkpoint({span:?}).await?;}}else{{portable::check({span:?})?;}}"
            )
        } else if self.hoisted_limit {
            format!("if _has_limit||portable::parallel_cancelled(){{portable::check({span:?})?;}}")
        } else {
            format!("portable::check({span:?})?;")
        }
    }

    /// One iteration of a loop running `b`, lowered as `body`. Only a body
    /// with a `break` or `continue` needs a region to catch it; any other
    /// exit, an error or a `return`, leaves the loop as it leaves the
    /// region (ADR 0231).
    fn iteration(&self, body: &str, b: &Expr, label: Option<&str>) -> String {
        if b.any(&mut |e| matches!(e.kind, ExprKind::Break(..) | ExprKind::Continue(_))) {
            let stop = stop_call(&self.region(body), label);
            format!("if {stop}?{{break;}}")
        } else {
            format!("let _={body};")
        }
    }

    /// The body of a loop iteration. Without a `break` or `continue` the
    /// loop drops its value, so it is lowered for its effects (see
    /// [`Self::effect`]); otherwise a region catches the jumps and needs
    /// the value.
    fn loop_body(&mut self, b: &Expr) -> String {
        if b.any(&mut |e| matches!(e.kind, ExprKind::Break(..) | ExprKind::Continue(_))) {
            self.expr(b)
        } else {
            format!("{{{}}}", self.effect(b))
        }
    }

    /// `e` evaluated only for its effects, as Rust statements: a block or
    /// `if` whose value is dropped builds no unit value to drop each time
    /// it runs (ADR 0233).
    fn effect(&mut self, e: &Expr) -> String {
        use ExprKind::*;
        if self.checked.rewrite(e).is_none() {
            match &e.kind {
                Block(stmts, tail)
                    if !stmts.iter().any(|st| {
                        matches!(st, Statement::Discard(Expr { kind: Unary(op, _), .. }) if matches!(op.as_str(), "defer" | "errdefer"))
                    }) =>
                {
                    let saved = self.locals.clone();
                    let mut code = String::from("{\n");
                    if self.wasm && self.current_direct_ret.is_none() && should_outline_block(stmts)
                    {
                        self.lower_outlined_stmts(&mut code, stmts);
                    } else {
                        for st in stmts {
                            writeln!(code, "{}", self.stmt(st)).unwrap();
                        }
                    }
                    if let Some(tail) = tail {
                        code.push_str(&self.effect(tail));
                    }
                    code.push('}');
                    self.locals = saved;
                    return code;
                }
                If(c, y, n) => {
                    let c = self.condition(c);
                    let y = self.effect(y);
                    let n = n.as_deref().map(|n| self.effect(n)).unwrap_or_default();
                    return format!("if {c}{{{y}}}else{{{n}}}");
                }
                _ => {}
            }
        }
        format!("let _={};", self.expr(e))
    }

    fn expr(&mut self, e: &Expr) -> String {
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }
    fn expression(&mut self, e: &Expr) -> String {
        use ExprKind::*;
        // The checker's elaboration of a standard-trait use (ADR 0104).
        let checked = self.checked;
        if !checked.globals.rewrites.is_empty()
            && let Some(replacement) = checked
                .globals
                .rewrites
                .get(&(std::ptr::from_ref(e) as usize))
        {
            return self.expr(replacement);
        }
        let s = e.span;
        // Scalar operators, calls and element reads compute Rust scalars, without
        // the runtime's dispatch on the operator and its operands (ADR 0231).
        if matches!(
            e.kind,
            Binary(..) | Unary(..) | Index(..) | Method(..) | Field(..) | Call(..)
        ) && let Some(ty) = self.scalar(e)
            && let Some(code) = self.native_step(e, ty)
        {
            return ty.wrap(&code);
        }
        // A deeper place of a local is copied out through borrows, without
        // sharing the containers on the way (ADR 0233).
        if matches!(e.kind, Index(..) | Field(..))
            && let Some(code) = self.borrowed_read(e, None)
        {
            return code;
        }
        match &e.kind {
            Construct(spec, v, csv) => {
                let target = match spec {
                    Numeric::Complex(_) => unreachable!("Complex uses a two-argument call"),
                    Numeric::Quantity(dim) => format!("Numeric::Quantity({dim:?})"),
                    Numeric::Tensor(dt, shape) => {
                        format!("Numeric::Tensor(Dtype::{dt:?},vec!{shape:?})")
                    }
                };
                format!("science::construct({target},{},{csv},{s:?})?", self.expr(v))
            }
            Lit(l) => lit(&self.checked.globals.literal(l, s)),
            // Ghost: only the verifier reads a quantifier (ADR 0073).
            Quantifier(..) => lit(&Literal::Bool(true)),
            Var(n) if let Some(ty) = self.native_local_ty(n) => {
                self.native_into_v(&ty, &local(&n.text), s)
            }
            // The last use of a local moves its value (ADR 0105).
            Var(n)
                if self.locals.contains(&n.text)
                    && self.checked.globals.moves.contains(&n.span) =>
            {
                format!("std::mem::replace(&mut {},UNIT)", local(&n.text))
            }
            Var(n) if self.locals.contains(&n.text) => format!("{}.clone()", local(&n.text)),
            Var(n) => match n.text.as_str() {
                "F64.PI" => lit(&Literal::Float(std::f64::consts::PI)),
                "F64.E" => lit(&Literal::Float(std::f64::consts::E)),
                "Int.MIN" | "I64.MIN" => lit(&Literal::Int(i64::MIN)),
                "Int.MAX" | "I64.MAX" => lit(&Literal::Int(i64::MAX)),
                id if let Some(limit) = shiki_syntax::float_limit(id) => lit(&limit),
                id if let Some(x) = self.checked.globals.fixed_limit(id) => {
                    lit(&Literal::Fixed(Box::new(x)))
                }
                id if self.reference(id) || self.checked.globals.operations.contains_key(id) => {
                    format!("V::NamedFn({id:?}.into())")
                }
                id if self.checked.globals.variant_ctor_values.contains(&n.span) => {
                    let ctor = format!("@ctor:{}", tag(id));
                    format!("V::NamedFn({ctor:?}.into())")
                }
                id => format!("V::tagged({},vec![],{s:?})?", self.tag(tag(id))),
            },
            // A lemma call is a proof step, never run (ADR 0089).
            Call(..) if self.checked.globals.erased_call(e) => lit(&Literal::Unit),
            // `c.get()`, `c.set(v)` and `Cell.new(v)` (ADR 0148) without the
            // generic intrinsic's vector and operation name (ADR 0233).
            Call(n, a)
                if n.text == "@cell"
                    && let Some(Expr {
                        kind: Lit(Literal::String(op)),
                        ..
                    }) = a.first()
                    && matches!((op.as_str(), a.len()), ("get", 2) | ("set", 3) | ("new", 2)) =>
            {
                let operands: Vec<String> = a[1..].iter().map(|x| self.expr(x)).collect();
                match op.as_str() {
                    "get" => format!("{{let c={};hooks::cell_get(&c,{s:?})?}}", operands[0]),
                    "set" => format!(
                        "{{let c={};let v={};hooks::cell_set(&c,v);UNIT}}",
                        operands[0], operands[1]
                    ),
                    _ => format!(
                        "V::Cell(Arc::new(std::sync::Mutex::new(Some({}))))",
                        operands[0]
                    ),
                }
            }
            Call(n, a) => {
                // A moved variable argument is read after the others
                // (ADR 0240): `lets` binds those first.
                let (lets, items) = self.arguments(s, a);
                let args = if lets.is_empty() {
                    format!("vec![{}]", items.join(","))
                } else {
                    format!("{{{lets}vec![{}]}}", items.join(","))
                };
                let id = n.text.as_str();
                if let Some(schema) = self.checked.globals.codecs.get(&n.span) {
                    let mut helper_fns = Vec::new();
                    schema.collect_functions(&mut helper_fns);
                    for f in helper_fns {
                        self.reference(&f);
                    }
                    if matches!(schema, crate::codec::Shape::Witnessed) {
                        // The last argument names the converted type (ADR 0204).
                        let run = if crate::standard::is_format(id) {
                            format!("format_convert(&r.get(),{id:?},&a[0],d,{s:?})?")
                        } else {
                            format!("codec_run(&r.get(),{id:?},a,d,{s:?})?")
                        };
                        return format!(
                            "{{let all={args};let (w,a)=all.split_last().unwrap();let V::Lit(Literal::String(w))=w else {{unreachable!()}};let r=codec_lookup(w).ok_or_else(||Diagnostic::new(\"SHK-R008\",{s:?},format!(\"no data shape for {{w}}\")))?;{run}}}"
                        );
                    }
                    let shape = schema.source();
                    if crate::standard::is_format(id) {
                        return format!("format_convert(&{shape},{id:?},&{args}[0],d,{s:?})?");
                    }
                    return format!("codec_run(&({shape}),{id:?},&{args},d,{s:?})?");
                }
                match id {
                    _ if self.locals.contains(id) => {
                        format!("Engine(d).apply(&{}.clone(),{args},{s:?})?", local(id))
                    }
                    // A user effect operation (ADR 0154).
                    _ if self.checked.globals.operations.contains_key(id) => {
                        format!("perform({id:?},{args},d,{s:?})?")
                    }
                    _ if let Some(runtime) = crate::standard::runtime(id) => {
                        format!("standard::{runtime}::call({id:?},&{args},{s:?})?")
                    }
                    "Console.capture" | "Console.handle" => {
                        format!("with_console({args},d,{s:?})?")
                    }
                    "@static" => format!("static_call({args},d,{s:?})?"),
                    "@cell" => format!("cell({args},d,{s:?})?"),
                    "@iterate" => format!("hooks::iterate({args},{s:?})?"),
                    "print" | "println" => {
                        format!("echo({args},{},false,d,{s:?})?", id == "println")
                    }
                    _ if self.checked.globals.complex_constructor(id) => {
                        format!("science::complex(&{args})")
                    }
                    "Char.from_int" => {
                        format!("basics::char_from_int(({args})[0].integer(),{s:?})?")
                    }
                    "Array.filled"
                    | "Array.from_fn"
                    | "Array.with_capacity"
                    | "String.with_capacity"
                    | "Int.parse_radix"
                    | "F64.from_bits"
                    | "Map.from"
                    | "Set.from"
                    | "SortedMap.from"
                    | "SortedSet.from"
                    | "panic"
                    | "todo"
                    | "unreachable"
                        if !self.reference(id) =>
                    {
                        let slice = match a.as_slice() {
                            [] => "&[]".into(),
                            [a0] => format!("&[{}]", self.expr(a0)),
                            [a0, a1] => format!("&[{},{}]", self.expr(a0), self.expr(a1)),
                            [a0, a1, a2] => {
                                format!("&[{},{},{}]", self.expr(a0), self.expr(a1), self.expr(a2))
                            }
                            _ => format!("&{}", self.args(a)),
                        };
                        format!("static_builtin({id:?},{slice},d,{s:?}).unwrap()?")
                    }
                    "Map.new" | "SortedMap.new" => "V::Map(Default::default(),1)".into(),
                    "Set.new" | "SortedSet.new" => "V::Set(Default::default())".into(),
                    "EnumSet.empty" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!("V::EnumSet(Arc::new(value::EnumSet::empty({layout})))")
                    }
                    "EnumSet.all" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!("V::EnumSet(Arc::new(value::EnumSet::all({layout})))")
                    }
                    "EnumSet.single" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let args={args};let V::Variant(tag,_,_)=&args[0] else{{unreachable!()}};V::EnumSet(Arc::new(value::EnumSet::single({layout},tag)))}}"
                        )
                    }
                    "EnumSet.from_array" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let args={args};let V::Array(items,_)=&args[0] else{{unreachable!()}};let mut set=value::EnumSet::empty({layout});for item in items.iter(){{let V::Variant(tag,_,_)=item else{{unreachable!()}};let idx=set.layout.ordinal(tag);set.set_bit(idx);}}V::EnumSet(Arc::new(set))}}"
                        )
                    }
                    "EnumMap.filled" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let layout={layout};let args={args};let values=vec![args[0].clone();layout.variants.len()];V::enum_map(layout,values,{s:?})?}}"
                        )
                    }
                    "EnumMap.from_fn" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let layout={layout};let args={args};let f=&args[0];let mut values=Vec::with_capacity(layout.variants.len());for i in 0..layout.variants.len(){{let k=layout.variant_value(i);values.push(Engine(d).apply(f,vec![k],{s:?})?);}}V::enum_map(layout,values,{s:?})?}}"
                        )
                    }
                    "Deque.new"
                    | "BinaryHeap.new"
                    | "BinaryHeap.min"
                    | "BinaryHeap.max"
                    | "BinaryHeap.min_by_key"
                    | "BinaryHeap.max_by_key" => {
                        format!("queue::Queue::empty({id:?},&{args},{s:?})?.value()")
                    }
                    // A synchronous function takes its arguments in place (unboxed
                    // for scalar params via `{id}_n` when available). Inside an async
                    // task, sync helpers that contain loops use their cooperative
                    // async mirror `f{i}_a` so single-threaded schedulers never starve (#311).
                    _ if self.reference(id) => match self.synchronous.get(id) {
                        Some(&i) if self.mode == Mode::Task && self.coop_sync.contains(&i) => {
                            let items: String = items.iter().map(|x| format!("{x},")).collect();
                            if lets.is_empty() {
                                format!("Box::pin(f{i}_a({items}d+1)).await?")
                            } else {
                                format!("{{{lets}Box::pin(f{i}_a({items}d+1)).await?}}")
                            }
                        }
                        Some(&i) => {
                            let fid = format!("f{i}");
                            if let Some(sig) = self.native_sigs.get(&fid).cloned()
                                && sig.params.len() == a.len()
                            {
                                let call = self.call_native_fn(s, &fid, a, &sig);
                                match &sig.ret {
                                    Some(ty) => self.native_into_v(ty, &call, s),
                                    None => call,
                                }
                            } else {
                                let items: String = items.iter().map(|x| format!("{x},")).collect();
                                if lets.is_empty() {
                                    format!("f{i}_p({items}d+1)?")
                                } else {
                                    format!("{{{lets}f{i}_p({items}d+1)?}}")
                                }
                            }
                        }
                        None => format!("call({id:?},{args},d+1)?"),
                    },
                    "Soa.new" | "Soa.with_capacity" | "Soa.from_array" | "Soa.from_columns" => {
                        format!("soa::Soa::construct({id:?},&{args},{s:?})?")
                    }
                    "format" => format!("basics::format(&{args},{s:?})?"),
                    "eprintln" => format!("echo({args},true,true,d,{s:?})?"),
                    // A variant or a tuple takes one allocation (ADR 0229).
                    _ => {
                        let tag = self.tag(tag(id));
                        format!(
                            "{{{lets}V::tagged_array({tag},[{}],{s:?})?}}",
                            items.join(",")
                        )
                    }
                }
            }
            Apply(f, a) => format!(
                "Engine(d).apply(&({}),{},{s:?})?",
                self.expr(f),
                self.args(a)
            ),
            Closure(c) => {
                let saved = std::mem::take(&mut self.locals);
                let saved_reads = std::mem::take(&mut self.hoisted_reads);
                let saved_muts = std::mem::take(&mut self.hoisted_muts);
                let saved_limit = std::mem::replace(&mut self.hoisted_limit, false);
                let saved_ret = self.current_direct_ret.take();
                let mut captures = String::new();
                let mut reads = String::new();
                let mut names: Vec<_> = self
                    .checked
                    .captures
                    .get(&s)
                    .into_iter()
                    .flatten()
                    .collect();
                names.sort();
                for n in names {
                    self.locals.insert(n.clone());
                    let id = local(n);
                    write!(captures, "({n:?}.into(),{id}.clone()),").unwrap();
                    write!(reads, "let mut {id}=cap[{n:?}].clone();").unwrap();
                }
                let params = self.params(c.params.iter().map(|(n, _)| n));
                // An async closure prepares a task like an async fn
                // (ADR 0199): its body runs when the task starts.
                let asynchronous = c.effects.async_callback;
                let body_mode = if asynchronous { Mode::Task } else { Mode::Sync };
                let mode = std::mem::replace(&mut self.mode, body_mode);
                let body = self.expr(&c.body);
                self.mode = mode;
                self.locals = saved;
                self.hoisted_reads = saved_reads;
                self.hoisted_muts = saved_muts;
                self.hoisted_limit = saved_limit;
                self.current_direct_ret = saved_ret;
                if asynchronous {
                    return format!(
                        "make_closure(Captures::from([{captures}]),Closure(sync_only,Some(|cap:Arc<Captures>,args:Vec<V>,d:usize|->portable::Job<'static>{{Box::pin(async move{{enter(d,{s:?})?;let cap=&*cap;{reads}{params}finish((async{{Ok::<V,Flow>({body})}}).await)}})}})),{s:?})?"
                    );
                }
                format!(
                    "make_closure(Captures::from([{captures}]),Closure(|cap,args,d|{{{reads}{params}finish((||->Result<V,Flow>{{Ok({body})}})())}},None),{s:?})?"
                )
            }
            // A use of an array const is built once per thread (ADR 0168);
            // updates copy the shared buffer first.
            Array(items) if self.checked.program.constant_arrays.contains(&s) => format!(
                "{{thread_local!(static K:std::cell::OnceCell<V>=const{{std::cell::OnceCell::new()}});match K.with(|k|k.get().cloned()){{Some(v)=>v,None=>{{let v=V::array({},{s:?})?;K.with(|k|{{let _=k.set(v.clone());}});v}}}}}}",
                self.args(items)
            ),
            Array(items) => format!("V::array({},{s:?})?", self.args(items)),
            // A view local is read in place (ADR 0252): indexing it changes
            // no reference count, as the interpreter's fast path.
            Index(a, i)
                if let Var(x) = &a.kind
                    && self.locals.contains(&x.text)
                    && !self.moved(a)
                    && crate::eval::cannot_assign(i)
                    && matches!(
                        self.checked.type_at(a.span),
                        Some(crate::Ty::Slice(_) | crate::Ty::StrView)
                    ) =>
            {
                format!(
                    "{{let idx={};{}.index(&idx,{:?})?}}",
                    self.expr(i),
                    local(&x.text),
                    i.span
                )
            }
            // A moved variable base is read after its index, as in the
            // interpreter's fast path (ADR 0105).
            Index(a, i) if crate::uniqueness::late_base(a, i) && self.moved(a) => {
                let index = self.expr(i);
                format!(
                    "{{let idx={index};({}).into_index(&idx,{:?})?}}",
                    self.expr(a),
                    i.span
                )
            }
            Index(a, i) => format!(
                "({}).into_index(&({}),{:?})?",
                self.expr(a),
                self.expr(i),
                i.span
            ),
            // `s.substring(a, b).unwrap()` without allocating `Some(Arc<[V]>)`
            // or an argument `Vec` (#437).
            Method(inner, unwrap_name, unwrap_args)
                if unwrap_name.text == "unwrap"
                    && unwrap_args.is_empty()
                    && !self.method_names.contains("unwrap")
                    && !self.method_names.contains("substring")
                    && !self
                        .checked
                        .globals
                        .identities
                        .contains_key(&unwrap_name.span)
                    && let Method(sv, sub_name, sub_args) = &inner.kind
                    && sub_name.text == "substring"
                    && sub_args.len() == 2
                    && !self.checked.globals.identities.contains_key(&sub_name.span)
                    && matches!(self.checked.type_at(sv.span), Some(crate::Ty::String)) =>
            {
                let a = self.native_val(&sub_args[0], &NativeTy::Scalar(Scalar::Int));
                let b = self.native_val(&sub_args[1], &NativeTy::Scalar(Scalar::Int));
                if let Var(x) = &sv.kind
                    && self.locals.contains(&x.text)
                    && !self.moved(sv)
                    && sub_args.iter().all(crate::eval::cannot_assign)
                {
                    format!("substring_unwrap(&{},{a},{b},{s:?})?", local(&x.text))
                } else if self.moved(sv) && crate::uniqueness::late_receiver(sv, sub_args) {
                    // Moves analysis treats `sv` as the last use after `sub_args`
                    // (ADR 0105), so arguments must evaluate before moving `sv`.
                    let recv = self.expr(sv);
                    format!(
                        "{{let _a={a};let _b={b};let _s={recv};substring_unwrap(&_s,_a,_b,{s:?})?}}"
                    )
                } else {
                    let recv = self.expr(sv);
                    format!(
                        "{{let _s={recv};let _a={a};let _b={b};substring_unwrap(&_s,_a,_b,{s:?})?}}"
                    )
                }
            }
            // Read-only lookups of a `Map` local borrow the map directly,
            // avoiding `Arc` refcount traffic and `Vec` argument allocation (#437).
            Method(v, n, a)
                if let Var(x) = &v.kind
                    && self.locals.contains(&x.text)
                    && !self.moved(v)
                    && matches!(n.text.as_str(), "get" | "get_or" | "contains_key")
                    && (!self.method_names.contains(&n.text) || self.collection(v, &n.text))
                    && a.iter().all(crate::eval::cannot_assign)
                    && matches!(self.checked.type_at(v.span), Some(crate::Ty::Map(..)))
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let id = local(&x.text);
                match (n.text.as_str(), a.as_slice()) {
                    ("get", [k]) => format!("map_get(&{id},{},{s:?})?", self.expr(k)),
                    ("get_or", [k, d]) => {
                        format!("map_get_or(&{id},{},{})", self.expr(k), self.expr(d))
                    }
                    ("contains_key", [k]) => {
                        format!(
                            "V::Lit(Literal::Bool(map_contains_key(&{id},{})))",
                            self.expr(k)
                        )
                    }
                    _ => unreachable!("checked Map lookup"),
                }
            }
            // A method of a String local reads its text in place rather than
            // copying it, as the interpreter does, so `s.get(i)` over
            // `0..<s.len()` stays linear.
            Method(v, n, a)
                if let Var(x) = &v.kind
                    && self.locals.contains(&x.text)
                    && !self.moved(v)
                    && !n.text.starts_with('@')
                    && a.iter().all(crate::eval::cannot_assign)
                    && matches!(self.checked.type_at(v.span), Some(crate::Ty::String))
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let args = match a.as_slice() {
                    [] => "[]".into(),
                    [a0] => format!("[{}]", self.expr(a0)),
                    [a0, a1] => format!("[{},{}]", self.expr(a0), self.expr(a1)),
                    [a0, a1, a2] => {
                        format!("[{},{},{}]", self.expr(a0), self.expr(a1), self.expr(a2))
                    }
                    _ => self.args(a),
                };
                format!(
                    "{{let args={args};match &{} {{V::Lit(Literal::String(t))=>operations::string_method(t,{:?},&args,{s:?})?,_=>unreachable!()}}}}",
                    local(&x.text),
                    n.text
                )
            }
            // A method of a view local reads the view in place (ADR 0252):
            // no view method runs a callback, so none can change the local.
            Method(v, n, a)
                if let Var(x) = &v.kind
                    && self.locals.contains(&x.text)
                    && !self.moved(v)
                    && a.iter().all(crate::eval::cannot_assign)
                    && crate::views::is_method(&n.text)
                    && matches!(
                        self.checked.type_at(v.span),
                        Some(crate::Ty::Slice(_) | crate::Ty::StrView)
                    )
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let args: Vec<String> = a.iter().map(|e| self.expr(e)).collect();
                format!(
                    "{{let args:[V;{}]=[{}];views::method(&{},{:?},&args,{s:?})?}}",
                    args.len(),
                    args.join(","),
                    local(&x.text),
                    n.text
                )
            }
            // Native `Array.sort_by` fast path: avoids per-comparison `Vec<V>`
            // heap allocation and scalar boxing (#270).
            Method(v, n, a)
                if n.text == "sort_by"
                    && a.len() == 1
                    && !self.method_names.contains("sort_by")
                    && !self.checked.globals.identities.contains_key(&n.span)
                    && let Some(code) = self.lower_sort_by(v, &a[0], s) =>
            {
                code
            }
            // Native `Option.unwrap()` (for Struct) and `F64.to_int()` in expression
            // position so `direct_return` functions never fall back to `Eval` `builtin`.
            Method(v, n, a)
                if a.is_empty()
                    && !self.method_names.contains(&n.text)
                    && !self.checked.globals.identities.contains_key(&n.span)
                    && ((n.text == "unwrap"
                        && matches!(self.native_ty_of(v), Some(NativeTy::Option(_))))
                        || (n.text == "to_int" && self.scalar(v) == Some(Scalar::Float))) =>
            {
                if n.text == "to_int" {
                    let opt = self.native_val(
                        e,
                        &NativeTy::Option(Box::new(NativeTy::Scalar(Scalar::Int))),
                    );
                    self.native_into_v(
                        &NativeTy::Option(Box::new(NativeTy::Scalar(Scalar::Int))),
                        &opt,
                        s,
                    )
                } else {
                    let Some(opt_ty) = self.native_ty_of(v) else {
                        unreachable!()
                    };
                    let NativeTy::Option(ref inner) = opt_ty else {
                        unreachable!()
                    };
                    let val = format!(
                        "({}).ok_or_else(||unwrap_none({s:?}))?",
                        self.native_val(v, &opt_ty)
                    );
                    self.native_into_v(inner, &val, s)
                }
            }
            // A moved variable receiver is read after the arguments, as in
            // the interpreter (ADR 0105).
            Method(v, n, a)
                if crate::uniqueness::late_receiver(v, a)
                    && self.moved(v)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                // A known method runs its function directly, as below
                // (ADR 0233).
                if !n.text.starts_with('@')
                    && let Some(id) = self.static_method(v, &n.text)
                {
                    if let Some(sig) = self.native_sigs.get(&id).cloned()
                        && sig.params.len() == a.len() + 1
                    {
                        let call = self.call_native_method(&id, v, a, &sig);
                        return match &sig.ret {
                            Some(ty) => self.native_into_v(ty, &call, s),
                            None => call,
                        };
                    }
                    let mut code = String::from("{");
                    for (k, arg) in a.iter().enumerate() {
                        write!(code, "let a{k}={};", self.expr(arg)).unwrap();
                    }
                    write!(code, "{id}_p({}", self.expr(v)).unwrap();
                    for k in 0..a.len() {
                        write!(code, ",a{k}").unwrap();
                    }
                    code.push_str(",d+1)?}");
                    return code;
                }
                let is_builtin = !n.text.starts_with('@')
                    && (!self.method_names.contains(&n.text) || self.collection(v, &n.text));
                if is_builtin {
                    match a.as_slice() {
                        [] => format!("builtin0({},{:?},d,{s:?})?", self.expr(v), n.text),
                        [a0] => format!(
                            "{{let a0={};builtin1({},{:?},a0,d,{s:?})?}}",
                            self.expr(a0),
                            self.expr(v),
                            n.text
                        ),
                        [a0, a1] => format!(
                            "{{let a0={};let a1={};builtin2({},{:?},a0,a1,d,{s:?})?}}",
                            self.expr(a0),
                            self.expr(a1),
                            self.expr(v),
                            n.text
                        ),
                        [a0, a1, a2] => format!(
                            "{{let a0={};let a1={};let a2={};builtin3({},{:?},a0,a1,a2,d,{s:?})?}}",
                            self.expr(a0),
                            self.expr(a1),
                            self.expr(a2),
                            self.expr(v),
                            n.text
                        ),
                        _ => format!(
                            "{{let args={};builtin({},{:?},args,d,{s:?})?}}",
                            self.args(a),
                            self.expr(v),
                            n.text
                        ),
                    }
                } else {
                    format!(
                        "{{let args={};method({},{:?},args,d,{s:?})?}}",
                        self.args(a),
                        self.expr(v),
                        n.text
                    )
                }
            }
            // `Op.handle(body, handler)` for a user effect (ADR 0154).
            Method(v, n, a)
                if n.text == "handle"
                    && let Var(op) = &v.kind
                    && !self.locals.contains(&op.text)
                    && self.checked.globals.operations.contains_key(&op.text) =>
            {
                format!("handle_op({:?},{},d,{s:?})?", op.text, self.args(a))
            }
            // A method of a known receiver type runs its function directly,
            // and a name no user method has goes to the built-ins without
            // the program's match (ADR 0231).
            Method(v, n, a)
                if !self.checked.globals.identities.contains_key(&n.span)
                    && !n.text.starts_with('@') =>
            {
                if let Some(id) = self.static_method(v, &n.text) {
                    if let Some(sig) = self.native_sigs.get(&id).cloned()
                        && sig.params.len() == a.len() + 1
                    {
                        let call = self.call_native_method(&id, v, a, &sig);
                        match &sig.ret {
                            Some(ty) => self.native_into_v(ty, &call, s),
                            None => call,
                        }
                    } else {
                        let mut code = format!("{id}_p({}", self.expr(v));
                        for arg in a {
                            write!(code, ",{}", self.expr(arg)).unwrap();
                        }
                        code.push_str(",d+1)?");
                        code
                    }
                } else if !self.method_names.contains(&n.text) || self.collection(v, &n.text) {
                    let recv = self.expr(v);
                    match a.as_slice() {
                        [] => format!("builtin0({recv},{:?},d,{s:?})?", n.text),
                        [a0] => format!("builtin1({recv},{:?},{},d,{s:?})?", n.text, self.expr(a0)),
                        [a0, a1] => format!(
                            "builtin2({recv},{:?},{},{},d,{s:?})?",
                            n.text,
                            self.expr(a0),
                            self.expr(a1)
                        ),
                        [a0, a1, a2] => format!(
                            "builtin3({recv},{:?},{},{},{},d,{s:?})?",
                            n.text,
                            self.expr(a0),
                            self.expr(a1),
                            self.expr(a2)
                        ),
                        _ => format!("builtin({recv},{:?},{},d,{s:?})?", n.text, self.args(a)),
                    }
                } else {
                    format!(
                        "method({},{:?},{},d,{s:?})?",
                        self.expr(v),
                        n.text,
                        self.args(a)
                    )
                }
            }
            Method(v, n, a) => format!(
                "method({},{:?},{},d,{s:?})?",
                self.expr(v),
                n.text,
                if let Some(identity) = self.checked.globals.identities.get(&n.span) {
                    format!("vec![{}]", lit(identity))
                } else {
                    self.args(a)
                }
            ),
            Struct(n, fields) | Validated(n, fields) => {
                if let Some(slots) = self.checked.globals.enum_map_slots.get(&n.span) {
                    let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                    let mut code = format!(
                        "{{let layout={layout};let mut values=vec![UNIT;layout.variants.len()];"
                    );
                    for ((_, v), &slot) in fields.iter().zip(slots) {
                        write!(code, "values[{slot}]={};", self.expr(v)).unwrap();
                    }
                    write!(code, "V::enum_map(layout,values,{s:?})?}}").unwrap();
                    code
                } else {
                    // The fields are evaluated in source order and stored in
                    // name order with the record's static layout (ADR 0233).
                    let mut record = String::from("{");
                    for (i, (_, v)) in fields.iter().enumerate() {
                        write!(record, "let a{i}={};", self.expr(v)).unwrap();
                    }
                    let mut order: Vec<usize> = (0..fields.len()).collect();
                    order.sort_by(|&a, &b| fields[a].0.text.cmp(&fields[b].0.text));
                    let names: Vec<&str> =
                        order.iter().map(|&i| fields[i].0.text.as_str()).collect();
                    let values: String = order.iter().map(|i| format!("a{i},")).collect();
                    let layout = self.layout(&n.text, &names);
                    write!(record, "V::record_from(&{layout},vec![{values}],{s:?})?}}").unwrap();
                    if matches!(e.kind, Struct(..)) && self.checked.globals.guarded(&n.text) {
                        self.checked_record(&n.text, &record, s)
                    } else {
                        record
                    }
                }
            }
            DefaultStruct(..) => unreachable!("elaborated by checker"),
            Update(_, fields, base) => {
                // The names are the record's own, so they need no copies.
                let fs = fields
                    .iter()
                    .map(|(k, v)| format!("({:?},{})", k.text, self.expr(v)))
                    .collect::<Vec<_>>()
                    .join(",");
                let update = format!(
                    "{{let fields:Vec<(&str,V)>=vec![{fs}];({}).update_record(fields,{s:?})?}}",
                    self.expr(base)
                );
                match self.checked.type_at(e.span) {
                    Some(crate::Ty::Named(record, _)) if self.checked.globals.guarded(record) => {
                        let record = record.clone();
                        self.checked_record(&record, &update, s)
                    }
                    _ => update,
                }
            }
            // A read of a local's field that the local outlives borrows the
            // record instead of cloning it, and gives up the field when no
            // later read sees it (ADR 0228), as the interpreter does.
            Field(v, n)
                if let Var(x) = &v.kind
                    && self.locals.contains(&x.text)
                    && self.native_local_ty(x).is_none()
                    && !self.checked.globals.moves.contains(&x.span) =>
            {
                let owner = match self.checked.type_at(v.span) {
                    Some(crate::Ty::Named(owner, _))
                        if owner != TUPLE && self.checked.globals.records.contains_key(owner) =>
                    {
                        Some(owner.clone())
                    }
                    _ => None,
                };
                let id = local(&x.text);
                let moves = self.checked.globals.field_moves.contains(&x.span);
                match owner {
                    // A field of a struct literal's record is at its slot
                    // (ADR 0233).
                    Some(owner) => {
                        let access = self.field_access(&owner, &n.text, "", "r");
                        match access.strip_prefix("field_in(r,") {
                            Some(rest) if moves => format!("take_field_in(&mut {id},{rest}"),
                            _ => format!("{{let r=&{id};{access}.clone()}}"),
                        }
                    }
                    None if moves => format!("{id}.take_field({:?})", n.text),
                    None => format!("{id}.field({:?})", n.text),
                }
            }
            Field(v, n) if let Some(NativeTy::Struct(sid)) = self.native_ty_of(v) => {
                let spec = self.native_structs[sid].fields.clone();
                if let Ok(slot) = spec.binary_search_by(|(sf, _)| sf.as_str().cmp(&n.text)) {
                    let fty = &spec[slot].1;
                    let bval = self.native_val(v, &NativeTy::Struct(sid));
                    self.native_into_v(fty, &format!("({bval}).f{slot}"), s)
                } else {
                    format!("field({},{:?})", self.expr(v), n.text)
                }
            }
            Field(v, n) => format!("field({},{:?})", self.expr(v), n.text),
            Unary(op, x) if op == "yield" => format!("sink.emit({}).await?", self.expr(x)),
            Unary(op, x) if op == "await" => format!("({}).await?", self.task(x)),
            Unary(op, x) => format!("({}).unary({op:?},{s:?})?", self.expr(x)),
            Binary(op, l, r) if op == "&&" || op == "||" => format!(
                "V::Lit(Literal::Bool(({}).truth(){op}({}).truth()))",
                self.expr(l),
                self.expr(r)
            ),
            Binary(op, l, r) => {
                let (l, r) = (self.expr(l), self.expr(r));
                self.binary(&l, op, &r, s)
            }
            Block(stmts, tail) => {
                let saved = self.locals.clone();
                let mut code = String::from("{\n");
                let mut defers = Vec::new();
                let outline =
                    self.wasm && self.current_direct_ret.is_none() && should_outline_block(stmts);
                let mut pending_slice_start = 0usize;
                for (idx, st) in stmts.iter().enumerate() {
                    if let Statement::Discard(Expr {
                        kind: Unary(op, body),
                        ..
                    }) = st
                        && matches!(op.as_str(), "defer" | "errdefer")
                    {
                        if outline && pending_slice_start < idx {
                            self.lower_outlined_stmts(&mut code, &stmts[pending_slice_start..idx]);
                        }
                        pending_slice_start = idx + 1;
                        // Compile each suffix in a nested lexical region. This
                        // keeps shadowing and mutation visible to the right defer.
                        let cleanup = self.expr(body);
                        defers.push((code, self.region(&cleanup), body.span, op == "errdefer"));
                        code = String::from("{\n");
                    } else if !outline {
                        writeln!(code, "{}", self.stmt(st)).unwrap();
                    }
                }
                if outline && pending_slice_start < stmts.len() {
                    self.lower_outlined_stmts(&mut code, &stmts[pending_slice_start..]);
                }
                write!(code, "{}}}", self.opt(tail.as_deref())).unwrap();
                for (mut prefix, cleanup, span, on_error_only) in defers.into_iter().rev() {
                    let rest = self.region(&code);
                    if on_error_only {
                        write!(prefix, "let pending={rest};let cleanup=if is_error_exit(&pending){{let _grace=portable::cleanup();match portable::check({span:?}){{Ok(())=>{cleanup},Err(e)=>Err(e.into())}}}}else{{Ok(UNIT)}};cleaned(pending,cleanup)?}}").unwrap();
                    } else {
                        write!(prefix, "let pending={rest};let cleanup={{let _grace=portable::cleanup();match portable::check({span:?}){{Ok(())=>{cleanup},Err(e)=>Err(e.into())}}}};cleaned(pending,cleanup)?}}").unwrap();
                    }
                    code = prefix;
                }
                self.locals = saved;
                code
            }
            If(c, y, n) => format!(
                "if {}{{{}}}else{{{}}}",
                self.condition(c),
                self.expr(y),
                self.opt(n.as_deref())
            ),
            Break(None, v) => format!(
                "{{return Err(Flow::Break({}));UNIT}}",
                self.opt(v.as_deref())
            ),
            Break(Some(label), v) => format!(
                "{{return Err(Flow::BreakTo({:?},{}));UNIT}}",
                label.text,
                self.opt(v.as_deref())
            ),
            Continue(None) => "{return Err(Flow::Continue);UNIT}".into(),
            Continue(Some(label)) => {
                format!("{{return Err(Flow::ContinueTo({:?}));UNIT}}", label.text)
            }
            While(c, spec, b) => {
                let mut inv = String::new();
                for e in &spec.invariants {
                    self.contract(&mut inv, e, "invariant");
                }
                let (mut before, mut after) = (String::new(), String::new());
                if let Some(m) = &spec.decreases {
                    let mval = self.expr(m);
                    before = format!("let old=decrease(({mval}).integer(),None,{:?})?;", m.span);
                    after = format!("decrease(({mval}).integer(),Some(old),{:?})?;", m.span);
                }
                let can_hoist = self.mode == Mode::Sync
                    && spec.form != LoopForm::Loop
                    && spec.invariants.is_empty()
                    && spec.decreases.is_none();
                let (ro, rw) = if can_hoist {
                    self.find_loop_slices(Some(c), b, true)
                } else {
                    (Vec::new(), Vec::new())
                };
                let mut hoist_decls = String::new();
                let mut inserted_ro = Vec::new();
                let mut inserted_rw = Vec::new();
                for (name, ty) in ro {
                    let sl = format!("_sl{}", self.slice_id);
                    self.slice_id += 1;
                    write!(
                        hoist_decls,
                        "let {sl}=SliceRef::new(&{},array::Kind::{});",
                        local(&name),
                        ty.kind()
                    )
                    .unwrap();
                    self.hoisted_reads.insert(name.clone(), (sl, ty));
                    inserted_ro.push(name);
                }
                for (name, ty) in rw {
                    let sl = format!("_sl{}", self.slice_id);
                    self.slice_id += 1;
                    write!(
                        hoist_decls,
                        "let mut {sl}=SliceMut::new(&mut {},array::Kind::{});",
                        local(&name),
                        ty.kind()
                    )
                    .unwrap();
                    self.hoisted_muts.insert(name.clone(), (sl, ty));
                    inserted_rw.push(name);
                }
                let bind_limit = self.mode == Mode::Sync && !self.hoisted_limit;
                let limit_decl = if bind_limit {
                    self.hoisted_limit = true;
                    "let _has_limit=portable::has_limit();"
                } else {
                    ""
                };
                let condition = self.condition(c);
                let raw = if spec.form == LoopForm::Loop {
                    self.expr(b)
                } else {
                    self.loop_body(b)
                };
                let check = self.checkpoint(s);
                for name in inserted_ro {
                    self.hoisted_reads.remove(&name);
                }
                for name in inserted_rw {
                    self.hoisted_muts.remove(&name);
                }
                if bind_limit {
                    self.hoisted_limit = false;
                }
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                if spec.form == LoopForm::Loop {
                    let body = self.region(&raw);
                    let own = labeled.map_or_else(String::new, |l| {
                        format!("Err(Flow::BreakTo({l},value))=>break value,Err(Flow::ContinueTo({l}))=>{{}},")
                    });
                    return format!(
                        "{{{inv}{limit_decl}{LOOP_TICKS}loop{{{check}{before}match {body}{{Err(Flow::Break(value))=>break value,{own}Ok(_)|Err(Flow::Continue)=>{{}},Err(e)=>return Err(e)}}{inv}{after}}}}}"
                    );
                }
                let step = self.iteration(&raw, b, labeled.as_deref());
                format!(
                    "{{{inv}{limit_decl}{hoist_decls}{LOOP_TICKS}while {condition}{{{check}{before}{step}{inv}{after}}} UNIT}}"
                )
            }
            // A range of Ints counts natively instead of through a cursor
            // over its pipeline (ADR 0231).
            For(p, items, spec, b)
                if spec.invariants.is_empty()
                    && spec.decreases.is_none()
                    && let Binary(op, lo, hi) = &items.kind
                    && matches!(op.as_str(), "..<" | "..=")
                    && self.checked.rewrite(items).is_none()
                    && self.scalar(lo) == Some(Scalar::Int)
                    && self.scalar(hi) == Some(Scalar::Int) =>
            {
                let range = if op == "..<" { ".." } else { "..=" };
                let nonempty = if op == "..<" { "lo<hi" } else { "lo<=hi" };
                let (lo, hi) = (self.native(lo, Scalar::Int), self.native(hi, Scalar::Int));
                let saved = self.locals.clone();
                let bind = match &p.kind {
                    PatKind::Bind(n)
                        if self.natives.get(&n.span) == Some(&NativeTy::Scalar(Scalar::Int)) =>
                    {
                        format!("let mut {}:i64=_i;", self.bind(n))
                    }
                    PatKind::Bind(n) => {
                        format!("let mut {}=V::Lit(Literal::Int(_i));", self.bind(n))
                    }
                    _ => {
                        let mut bind = String::from("let item=V::Lit(Literal::Int(_i));");
                        self.pattern(p, "&item", &mut bind);
                        bind.push_str("drop(item);");
                        bind
                    }
                };
                let (ro, rw) = self.find_loop_slices(None, b, true);
                let mut hoist_decls = String::new();
                let mut inserted_ro = Vec::new();
                let mut inserted_rw = Vec::new();
                for (name, ty) in ro {
                    let sl = format!("_sl{}", self.slice_id);
                    self.slice_id += 1;
                    write!(
                        hoist_decls,
                        "let {sl}=SliceRef::new(&{},array::Kind::{});",
                        local(&name),
                        ty.kind()
                    )
                    .unwrap();
                    self.hoisted_reads.insert(name.clone(), (sl, ty));
                    inserted_ro.push(name);
                }
                let has_mut_slices = !rw.is_empty();
                for (name, ty) in rw {
                    let sl = format!("_sl{}", self.slice_id);
                    self.slice_id += 1;
                    write!(
                        hoist_decls,
                        "let mut {sl}=SliceMut::new(&mut {},array::Kind::{});",
                        local(&name),
                        ty.kind()
                    )
                    .unwrap();
                    self.hoisted_muts.insert(name.clone(), (sl, ty));
                    inserted_rw.push(name);
                }
                let bind_limit = self.mode == Mode::Sync && !self.hoisted_limit;
                let limit_decl = if bind_limit {
                    self.hoisted_limit = true;
                    "let _has_limit=portable::has_limit();"
                } else {
                    ""
                };
                let body = self.loop_body(b);
                let check = self.checkpoint(s);
                for name in inserted_ro {
                    self.hoisted_reads.remove(&name);
                }
                for name in inserted_rw {
                    self.hoisted_muts.remove(&name);
                }
                if bind_limit {
                    self.hoisted_limit = false;
                }
                self.locals = saved;
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                if has_mut_slices {
                    format!(
                        "{{let lo={lo};let hi={hi};if {nonempty}{{{limit_decl}{hoist_decls}{LOOP_TICKS}for _i in lo{range}hi{{{check}{bind}{step}}}}}UNIT}}"
                    )
                } else {
                    format!(
                        "{{let lo={lo};let hi={hi};{limit_decl}{hoist_decls}{LOOP_TICKS}for _i in lo{range}hi{{{check}{bind}{step}}}UNIT}}"
                    )
                }
            }
            // `for c in s.chars()` walks a String's UTF-8 directly without
            // allocating an iterator pipeline or `Some(c)` per character (#269).
            For(p, items, spec, b) if let Some(text_expr) = self.chars_of(items, spec) => {
                let text = self.expr(text_expr);
                let saved = self.locals.clone();
                let bind = match &p.kind {
                    PatKind::Bind(n)
                        if self.natives.get(&n.span) == Some(&NativeTy::Scalar(Scalar::Char)) =>
                    {
                        format!("let mut {}:char=_c;", self.bind(n))
                    }
                    PatKind::Bind(n) => {
                        format!("let mut {}=V::Lit(Literal::Char(_c));", self.bind(n))
                    }
                    _ => {
                        let mut bind = String::from("let item=V::Lit(Literal::Char(_c));");
                        self.pattern(p, "&item", &mut bind);
                        bind.push_str("drop(item);");
                        bind
                    }
                };
                let bind_limit = self.mode == Mode::Sync && !self.hoisted_limit;
                let limit_decl = if bind_limit {
                    self.hoisted_limit = true;
                    "let _has_limit=portable::has_limit();"
                } else {
                    ""
                };
                let body = self.loop_body(b);
                let check = self.checkpoint(s);
                if bind_limit {
                    self.hoisted_limit = false;
                }
                self.locals = saved;
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                format!(
                    "{{let _s={text};let V::Lit(Literal::String(ref _t))=_s else{{unreachable!()}};{limit_decl}{LOOP_TICKS}for _c in _t.chars(){{{check}{bind}{step}}}UNIT}}"
                )
            }
            // An array of scalars is walked by index, reading each element
            // natively from the array the loop holds (ADR 0231).
            For(p, items, spec, b) if let Some(ty) = self.walked(items, spec) => {
                let items = self.expr(items);
                let saved = self.locals.clone();
                let element = format!("_arr_sl.{}(_j,{s:?})?", ty.element());
                let bind = match &p.kind {
                    PatKind::Bind(n)
                        if self.natives.get(&n.span) == Some(&NativeTy::Scalar(ty)) =>
                    {
                        format!("let mut {}:{}={element};", self.bind(n), ty.rust())
                    }
                    PatKind::Bind(n) => {
                        format!("let mut {}={};", self.bind(n), ty.wrap(&element))
                    }
                    _ => {
                        let mut bind = format!("let item={};", ty.wrap(&element));
                        self.pattern(p, "&item", &mut bind);
                        bind.push_str("drop(item);");
                        bind
                    }
                };
                let (ro, rw) = self.find_loop_slices(None, b, true);
                let mut hoist_decls = String::new();
                let mut inserted_ro = Vec::new();
                let mut inserted_rw = Vec::new();
                for (name, hty) in ro {
                    let sl = format!("_sl{}", self.slice_id);
                    self.slice_id += 1;
                    write!(
                        hoist_decls,
                        "let {sl}=SliceRef::new(&{},array::Kind::{});",
                        local(&name),
                        hty.kind()
                    )
                    .unwrap();
                    self.hoisted_reads.insert(name.clone(), (sl, hty));
                    inserted_ro.push(name);
                }
                let has_mut_slices = !rw.is_empty();
                for (name, hty) in rw {
                    let sl = format!("_sl{}", self.slice_id);
                    self.slice_id += 1;
                    write!(
                        hoist_decls,
                        "let mut {sl}=SliceMut::new(&mut {},array::Kind::{});",
                        local(&name),
                        hty.kind()
                    )
                    .unwrap();
                    self.hoisted_muts.insert(name.clone(), (sl, hty));
                    inserted_rw.push(name);
                }
                let bind_limit = self.mode == Mode::Sync && !self.hoisted_limit;
                let limit_decl = if bind_limit {
                    self.hoisted_limit = true;
                    "let _has_limit=portable::has_limit();"
                } else {
                    ""
                };
                let body = self.loop_body(b);
                let check = self.checkpoint(s);
                for name in inserted_ro {
                    self.hoisted_reads.remove(&name);
                }
                for name in inserted_rw {
                    self.hoisted_muts.remove(&name);
                }
                if bind_limit {
                    self.hoisted_limit = false;
                }
                self.locals = saved;
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                let arr_sl = format!(
                    "let _arr_sl=SliceRef::new(&_arr,array::Kind::{});",
                    ty.kind()
                );
                if has_mut_slices {
                    format!(
                        "{{let _arr={items};let _len=array_len(&_arr);if _len>0{{{arr_sl}{limit_decl}{hoist_decls}{LOOP_TICKS}for _j in 0.._len{{{check}{bind}{step}}}}}UNIT}}"
                    )
                } else {
                    format!(
                        "{{let _arr={items};{arr_sl}let _len=_arr_sl.len();{limit_decl}{hoist_decls}{LOOP_TICKS}for _j in 0.._len{{{check}{bind}{step}}}UNIT}}"
                    )
                }
            }
            For(p, items, spec, b) => {
                let items = self.expr(items);
                let saved = self.locals.clone();
                let mut bind = String::new();
                self.pattern(p, "&item", &mut bind);
                bind.push_str("drop(item);");
                for e in &spec.invariants {
                    self.contract(&mut bind, e, "invariant");
                }
                if let Some(m) = &spec.decreases {
                    write!(
                        bind,
                        "prev=Some(decrease(({}).integer(),prev,{:?})?);",
                        self.expr(m),
                        m.span
                    )
                    .unwrap();
                }
                let body = self.loop_body(b);
                self.locals = saved;
                let check = self.checkpoint(s);
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                let run=self.region(&format!("{{let mut prev:Option<i64>=None;{LOOP_TICKS}while let Some(item)=cursor.next()?{{{check}{bind}{step}}}UNIT}}"));
                format!(
                    "{{let (p,_)=({items}).pipeline();let mut cursor=Cursor::new(&p,d,{s:?});let pending={run}; cleaned(pending,cursor.close())?}}"
                )
            }
            Match(v, arms) if let Some(code) = self.scalar_match(v, arms) => code,
            Match(v, arms) if let Some(code) = self.option_match(v, arms, None) => code,
            Match(v, arms) => {
                let borrowed = self.borrowing_match_scrutinee(v, arms);
                let (mut body, scrutinee_ref, release) = match borrowed {
                    Some(ref_expr) => (format!("'choice:{{let item:&V={ref_expr};"), "item", ""),
                    None => (
                        format!("'choice:{{let item={};", self.expr(v)),
                        "&item",
                        "drop(item);",
                    ),
                };
                for arm in arms {
                    let saved = self.locals.clone();
                    let mut bind = String::new();
                    let check = self.pattern(&arm.pattern, scrutinee_ref, &mut bind);
                    let guard = arm
                        .guard
                        .as_ref()
                        .map_or_else(|| "true".into(), |g| self.condition(g));
                    // The bindings own their payloads: release an owned scrutinee
                    // so the arm can update them in place (ADR 0105).
                    write!(
                        body,
                        "if {check}{{{bind}if {guard}{{{release}break 'choice {};}}}}",
                        self.expr(&arm.body)
                    )
                    .unwrap();
                    self.locals = saved;
                }
                body.push_str("unreachable!()}");
                body
            }
            Try(x) => format!(
                "{{let tmp={};if variant(&tmp,\"Err\")||variant(&tmp,\"None\"){{return Err(Flow::Return(tmp))}}part(&tmp,0).clone()}}",
                self.expr(x)
            ),
            Return(x) => {
                if let Some(ref ret_ty) = self.current_direct_ret.clone() {
                    let val = match (ret_ty, x.as_deref()) {
                        (Some(nty), Some(ex)) => self.native_val(ex, nty),
                        (None, opt) => self.opt(opt),
                        (Some(_), None) => unreachable!("checked return value"),
                    };
                    format!("{{return Ok({val});UNIT}}")
                } else {
                    format!(
                        "{{return Err(Flow::Return({}));UNIT}}",
                        self.opt(x.as_deref())
                    )
                }
            }
        }
    }

    /// Returns true if `e` cannot be placed inside a synchronous `#[inline(never)]`
    /// `__outline` closure (because it contains an `.await`, `yield`, `defer`, or
    /// non-local jump).
    fn expr_blocks_outline(&self, e: &Expr) -> bool {
        let mut blocked = false;
        expr_visit(self.checked, e, &mut |sub| {
            if blocked {
                return;
            }
            match &sub.kind {
                ExprKind::Unary(op, _)
                    if matches!(op.as_str(), "await" | "yield" | "defer" | "errdefer") =>
                {
                    blocked = true;
                }
                ExprKind::Return(_) | ExprKind::Break(..) | ExprKind::Continue(_) => {
                    blocked = true;
                }
                ExprKind::While(..) | ExprKind::For(..) if self.mode != Mode::Sync => {
                    blocked = true;
                }
                ExprKind::Call(n, _)
                    if self.mode == Mode::Task
                        && self
                            .synchronous
                            .get(n.text.as_str())
                            .is_some_and(|i| self.coop_sync.contains(i)) =>
                {
                    blocked = true;
                }
                _ => {}
            }
        });
        blocked
    }

    fn stmt_blocks_outline(&self, st: &Statement) -> bool {
        match st {
            Statement::Discard(e) | Statement::Assert(e) => self.expr_blocks_outline(e),
            Statement::Assign(_, path, _, rhs) => {
                self.expr_blocks_outline(rhs)
                    || path.iter().any(|p| match p {
                        Place::Index(idx) => self.expr_blocks_outline(idx),
                        Place::Field(_) => false,
                    })
            }
            Statement::Let { .. } | Statement::Bind(..) => true,
        }
    }

    /// Lower a large WASI block by outlining statement chunks and complex `let`
    /// initializers into `#[inline(never)]` closures so no single Wasm function
    /// exceeds V8's per-function locals or body-size limits (#258).
    fn lower_outlined_stmts(&mut self, code: &mut String, stmts: &[Statement]) {
        const CHUNK: usize = 16;
        let mut chunk: Vec<String> = Vec::new();
        let flush = |code: &mut String, chunk: &mut Vec<String>| {
            if chunk.is_empty() {
                return;
            }
            writeln!(
                code,
                "__outline(||->Result<(),Flow>{{\n{}\nOk(())}})?;",
                chunk.join("\n")
            )
            .unwrap();
            chunk.clear();
        };
        for st in stmts {
            match st {
                Statement::Let { name, value, .. }
                    if !self.expr_blocks_outline(value) && !rebinding(name, value) =>
                {
                    flush(code, &mut chunk);
                    if let Some(ty) = self.natives.get(&name.span).cloned() {
                        let rty = self.native_rust(&ty);
                        let rhs = self.native_val(value, &ty);
                        writeln!(
                            code,
                            "let mut {}:{rty}=__outline(||->Result<{rty},Flow>{{Ok({rhs})}})?;",
                            self.bind(name)
                        )
                        .unwrap();
                    } else {
                        let rhs = self.expr(value);
                        writeln!(
                            code,
                            "let mut {}=__outline(||->Result<V,Flow>{{Ok({rhs})}})?;",
                            self.bind(name)
                        )
                        .unwrap();
                    }
                }
                Statement::Bind(p, _, value) if !self.expr_blocks_outline(value) => {
                    flush(code, &mut chunk);
                    let rhs = self.expr(value);
                    let mut bindings = String::new();
                    self.pattern(p, "&unpacked", &mut bindings);
                    writeln!(
                        code,
                        "let unpacked=__outline(||->Result<V,Flow>{{Ok({rhs})}})?;{bindings}drop(unpacked);"
                    )
                    .unwrap();
                }
                _ if !self.stmt_blocks_outline(st) => {
                    chunk.push(self.stmt(st));
                    if chunk.len() >= CHUNK {
                        flush(code, &mut chunk);
                    }
                }
                _ => {
                    flush(code, &mut chunk);
                    writeln!(code, "{}", self.stmt(st)).unwrap();
                }
            }
        }
        flush(code, &mut chunk);
    }
}

/// Outlining threshold for WASI blocks: triggered when a block has both many
/// statements and high AST expression weight (> 6,000 nodes), preventing V8's
/// 50,000 per-function Wasm locals limit (#258) without perturbing small/medium
/// functions.
fn should_outline_block(stmts: &[Statement]) -> bool {
    const MIN_STMTS: usize = 32;
    const NODE_THRESHOLD: usize = 6_000;
    if stmts.len() <= MIN_STMTS {
        return false;
    }
    let mut nodes = 0usize;
    let count_expr = |e: &Expr, nodes: &mut usize| -> bool {
        e.any(&mut |_| {
            *nodes += 1;
            *nodes > NODE_THRESHOLD
        })
    };
    for st in stmts {
        let exceeded = match st {
            Statement::Let { value, .. }
            | Statement::Bind(_, _, value)
            | Statement::Discard(value)
            | Statement::Assert(value) => count_expr(value, &mut nodes),
            Statement::Assign(_, path, _, rhs) => {
                count_expr(rhs, &mut nodes)
                    || path.iter().any(|p| match p {
                        Place::Index(idx) => count_expr(idx, &mut nodes),
                        Place::Field(_) => false,
                    })
            }
        };
        if exceeded {
            return true;
        }
    }
    false
}

fn expr_visit(checked: &Checked<'_>, e: &Expr, f: &mut impl FnMut(&Expr)) {
    let e = checked.rewrite(e).unwrap_or(e);
    e.any(&mut |sub| {
        if let Some(r) = checked.rewrite(sub) {
            expr_visit(checked, r, f);
        }
        f(sub);
        false
    });
}

/// Synchronous functions reachable from async tasks that contain a loop (directly
/// or transitively) need a cooperative async mirror `f{i}_a` so single-threaded
/// `Task.select`/`Task.join` never starves (#311).
fn compute_coop_sync(
    program: &Program,
    checked: &Checked<'_>,
    synchronous: &HashMap<&str, usize>,
) -> HashSet<usize> {
    let has_async = program.functions.iter().any(|f| f.asynchronous)
        || program
            .impls
            .iter()
            .any(|imp| imp.methods.iter().any(|m| m.asynchronous));
    if !has_async {
        return HashSet::new();
    }
    let n = program.functions.len();
    let mut callees: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut may_loop: HashSet<usize> = HashSet::new();
    let mut async_reachable: HashSet<usize> = HashSet::new();
    let mut worklist: Vec<usize> = Vec::new();

    let scan_calls = |expr: &Expr, out: &mut Vec<usize>, loops: &mut bool| {
        expr_visit(checked, expr, &mut |sub| match &sub.kind {
            ExprKind::While(..) | ExprKind::For(..) => *loops = true,
            ExprKind::Call(name, _) => {
                if let Some(&idx) = synchronous.get(name.text.as_str()) {
                    out.push(idx);
                }
            }
            _ => {}
        });
    };

    for (i, f) in program.functions.iter().enumerate() {
        if f.ghost || crate::is_c_import(f) {
            continue;
        }
        let mut calls = Vec::new();
        let mut loops = false;
        for e in f
            .requires
            .iter()
            .chain(f.ensures.iter())
            .chain(f.decreases.iter())
            .chain(std::iter::once(&f.body))
        {
            scan_calls(e, &mut calls, &mut loops);
        }
        if f.asynchronous {
            for idx in calls {
                if async_reachable.insert(idx) {
                    worklist.push(idx);
                }
            }
        } else if !f.generator && synchronous.get(f.name.text.as_str()) == Some(&i) {
            if loops {
                may_loop.insert(i);
            }
            callees[i] = calls;
        }
        // Also scan async closures inside synchronous functions.
        if !f.asynchronous {
            expr_visit(checked, &f.body, &mut |sub| {
                if let ExprKind::Closure(c) = &sub.kind
                    && c.effects.async_callback
                {
                    let mut c_calls = Vec::new();
                    let mut dummy = false;
                    scan_calls(&c.body, &mut c_calls, &mut dummy);
                    for idx in c_calls {
                        if async_reachable.insert(idx) {
                            worklist.push(idx);
                        }
                    }
                }
            });
        }
    }
    for imp in &program.impls {
        for m in &imp.methods {
            if m.asynchronous {
                let mut calls = Vec::new();
                let mut dummy = false;
                scan_calls(&m.body, &mut calls, &mut dummy);
                for idx in calls {
                    if async_reachable.insert(idx) {
                        worklist.push(idx);
                    }
                }
            }
        }
    }

    while let Some(i) = worklist.pop() {
        for &j in &callees[i] {
            if async_reachable.insert(j) {
                worklist.push(j);
            }
        }
    }

    loop {
        let mut changed = false;
        for &i in &async_reachable {
            if !may_loop.contains(&i) && callees[i].iter().any(|j| may_loop.contains(j)) {
                may_loop.insert(i);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    async_reachable
        .into_iter()
        .filter(|i| may_loop.contains(i))
        .collect()
}

/// The prologue of a built-in written in Shiki, which takes no frame
/// (ADR 0291): its callers pass `d+1`, its callees see the caller's depth.
fn frameless(f: &Function) -> &'static str {
    if shiki_syntax::frameless(&f.name.text) {
        "let d=d.saturating_sub(1);"
    } else {
        ""
    }
}
