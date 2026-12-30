//! ADR 0328: portable explicit SIMD vectors `Simd[T, N]`.
//!
//! The frozen Stage 0 checker has no `Simd` type. [`normalize`] gives it one
//! in two passes over the linked program, before any backend runs:
//!
//! 1. Typing. Validate every written `Simd[T, N]`, add the stub declarations
//!    of `simd_stub.shiki` (a nominal `Simd[T, const N: Nat]` with operator
//!    traits and lane methods) and check the program. The checker resolves
//!    each operator and method by its receiver type and records the lane
//!    type and lane count of every use.
//! 2. Lowering. Remove the stubs, erase `Simd[T, N]` to `Array[T]` and
//!    replace each use by a call of a monomorphic portable kernel
//!    (`#simd_<op>_<lane>`) written in ordinary Shiki. Every backend runs
//!    the kernels as ordinary code; the evaluator and the native runtime
//!    replace them with packed fixed-lane loops of identical results.
//!
//! A program that declares its own `Simd` keeps it, like `Vector`.
mod source;
use crate::Ty;
use shiki_syntax::{
    Callee, Diagnostic, Expr, ExprKind, Fallible, Literal, Name, Place, Program, Span, Statement,
    Type,
};
pub use source::Snapshot;
use std::collections::{BTreeSet, HashMap};

/// The typing view of the first pass, shown for its diagnostics.
pub const STUB_SOURCE: &str = include_str!("simd_stub.shiki");
const STUB: &str = STUB_SOURCE;

/// The lane types of `Simd[T, N]`; `Bool` lanes are masks.
pub const LANE_TYPES: &[&str] = &[
    "F32", "F64", "I8", "I16", "I32", "I64", "U8", "U16", "U32", "U64", "Int", "Bool",
];

/// The largest lane count; counts are powers of two from 1.
pub const MAX_LANES: usize = 64;

/// Only synthesized declarations and calls get this unspellable prefix.
pub const KERNEL_PREFIX: &str = "#simd_";
/// The diagnostic source must parse as ordinary Shiki before renaming.
const SOURCE_PREFIX: &str = "__simd_";

/// The display name of the synthesized kernel source.
pub const SOURCE_NAME: &str = "<simd>";

fn float(lane: &str) -> bool {
    matches!(lane, "F32" | "F64")
}

fn signed(lane: &str) -> bool {
    matches!(lane, "I8" | "I16" | "I32" | "I64" | "Int")
}

fn numeric(lane: &str) -> bool {
    lane != "Bool"
}

/// Whether the program uses `Simd` without declaring it.
pub fn uses(program: &Program) -> bool {
    if program
        .type_names()
        .any(|name| name.text.rsplit("::").next() == Some("Simd"))
    {
        return false;
    }
    let mut found = false;
    visit_types_ref(program, &mut |t| {
        if let Type::Named(n, _) = t
            && n.text == "Simd"
        {
            found = true
        }
    });
    if found {
        return true;
    }
    for f in all_functions(program) {
        if f.body.any(&mut |e| match &e.kind {
            ExprKind::Call(n, _) => n.text.starts_with("Simd@") || n.text.starts_with("Simd."),
            ExprKind::Var(n) => n.text == "Simd" || n.text.starts_with("Simd."),
            _ => false,
        }) {
            return true;
        }
    }
    false
}

pub(crate) fn all_functions(program: &Program) -> impl Iterator<Item = &shiki_syntax::Function> {
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| i.methods.iter()))
        .chain(program.traits.iter().flat_map(|t| t.defaults.iter()))
}

/// Rewrite `Simd` in `program` (see the module documentation). Returns the
/// kernel source the program now calls, which the caller registers as file
/// `file` for diagnostics, or `None` when the program does not use `Simd`.
pub fn normalize(program: &mut Program, file: usize) -> Fallible<Option<String>> {
    normalize_with_diagnostics(program, file, None)
}

/// For `check --all`, preserve independent diagnostics from the typing
/// view when SIMD validation fails before the final program can be checked.
pub fn normalize_with_diagnostics(
    program: &mut Program,
    file: usize,
    additional: Option<&mut Vec<Diagnostic>>,
) -> Fallible<Option<String>> {
    normalize_for_emitter(program, file, additional, None, None)
}

/// When a backend consumes source instead of the checked AST, record the
/// very same lowering decisions in its package snapshot. `shown` receives
/// the written type of every place whose type has a vector, for an editor:
/// the program that this returns only knows the erased one.
pub fn normalize_for_emitter(
    program: &mut Program,
    file: usize,
    additional: Option<&mut Vec<Diagnostic>>,
    mut snapshot: Option<&mut Snapshot<'_>>,
    shown: Option<&mut HashMap<Span, String>>,
) -> Fallible<Option<String>> {
    if !uses(program) {
        return Ok(None);
    }
    resolve_static_calls(program);
    let sites = typing_pass(program, file, additional, shown)?;
    if let Some(snapshot) = &mut snapshot {
        snapshot.types(program);
    }
    let mut lowering = Lowering {
        snapshot,
        sites,
        file,
        next: 0,
        kernels: BTreeSet::new(),
        error: None,
    };
    lowering.program(program);
    if let Some(d) = lowering.error {
        return Err(d);
    }
    erase_types(program);
    // The comment holds the name spans of the rewritten calls.
    let mut source = format!("//{}\n", " ".repeat(lowering.next + 1));
    source.push_str(&kernel_source(&lowering.kernels));
    let mut kernels = shiki_syntax::parse_file(&source, file)?;
    // Lowering already emits calls with KERNEL_PREFIX. Rename only the
    // declarations parsed from <simd>, never a user or imported function.
    for f in &mut kernels.functions {
        f.name
            .text
            .replace_range(..SOURCE_PREFIX.len(), KERNEL_PREFIX);
    }
    program.functions.extend(kernels.functions);
    Ok(Some(source))
}

// ---------------------------------------------------------------------------
// Pass 1: validation and typing.

fn t002(span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-T002", span, message.into())
}

/// Every written `Simd[T, N]` names a lane type (or a type parameter) and a
/// power-of-two lane count from 1 to 64 (or a const parameter).
fn validate_written(program: &Program) -> Fallible<()> {
    let consts: HashMap<&str, i64> = program
        .consts
        .iter()
        .filter_map(|c| match &c.value {
            shiki_syntax::Constant::Literal(Literal::Int(v)) => Some((c.name.text.as_str(), *v)),
            _ => None,
        })
        .collect();
    let mut error = None;
    visit_types_ref(program, &mut |t| {
        if error.is_some() {
            return;
        }
        if let Type::Named(n, args) = t
            && n.text == "Simd"
        {
            error = check_written(n.span, args, &consts).err();
        }
    });
    if let Some(d) = error {
        return Err(d);
    }
    // An explicit constructor can conflict with its expected type before
    // the checker records a site. Diagnose its written count first.
    for function in all_functions(program) {
        function.body.any(&mut |e| {
            if let ExprKind::Call(n, _) = &e.kind
                && matches!(
                    n.text.as_str(),
                    "Simd@splat" | "Simd@load" | "Simd@from_array" | "Simd@iota"
                )
                && !n.type_args.is_empty()
                && let Err(d) = check_written(n.span, &n.type_args, &consts)
            {
                error.get_or_insert(d);
            }
            error.is_some()
        });
        if let Some(d) = error {
            return Err(d);
        }
    }
    Ok(())
}

/// The error of a written `Simd[args]`, for a checker that has only the
/// text. A name for the lane count that `consts` lacks is left unchecked.
pub fn check_lanes(span: Span, args: &[Type], consts: &HashMap<&str, i64>) -> Fallible<()> {
    check_written(span, args, consts)
}

fn check_written(span: Span, args: &[Type], consts: &HashMap<&str, i64>) -> Fallible<()> {
    let [lane, count] = args else {
        return Err(t002(
            span,
            "Simd expects a lane type and a lane count: Simd[T, N], as in Simd[F32, 8]",
        ));
    };
    match lane {
        Type::Named(l, a) if a.is_empty() => {
            let single = l.text.len() == 1 && l.text.chars().all(|c| c.is_ascii_uppercase());
            if !LANE_TYPES.contains(&l.text.as_str()) && !single {
                return Err(t002(
                    l.span,
                    format!(
                        "Simd lanes must be F32, F64, I8, I16, I32, I64, U8, U16, U32, U64, Int or Bool, not {}",
                        l.text
                    ),
                ));
            }
        }
        Type::Numeric(_) | Type::Tensor(..) | Type::Named(..) => {
            return Err(t002(
                lane.span().unwrap_or(span),
                "Simd lanes must be F32, F64, I8, I16, I32, I64, U8, U16, U32, U64, Int or Bool",
            ));
        }
        _ => {
            return Err(t002(
                span,
                "Simd lanes must be F32, F64, I8, I16, I32, I64, U8, U16, U32, U64, Int or Bool",
            ));
        }
    }
    let n = match count {
        Type::Const(n, _) => Some(*n as i64),
        Type::Named(c, a) if a.is_empty() => consts.get(c.text.as_str()).copied(),
        _ => None,
    };
    if let Some(n) = n {
        return check_count(count.span().unwrap_or(span), n);
    }
    if !matches!(count, Type::Named(c, a) if a.is_empty() && !c.text.contains('.')) {
        return Err(t002(
            count.span().unwrap_or(span),
            "Simd lane count must be an integer literal, an integer const or a const parameter",
        ));
    }
    Ok(())
}

fn check_count(span: Span, n: i64) -> Fallible<()> {
    if !(1..=MAX_LANES as i64).contains(&n) || n.count_ones() != 1 {
        return Err(t002(
            span,
            format!("Simd lane count must be a power of two from 1 to {MAX_LANES}, not {n}"),
        ));
    }
    Ok(())
}

/// The parser reads `Simd.splat(x)` as a method of a variable `Simd` and
/// `Simd.splat[F32, 8](x)` as an application of an index, since no source
/// file declares `Simd`. Turn both into the static calls the stub declares.
/// `Simd.fma(a, b, c)` and `Simd.store(xs, offset, v)` share their names
/// with the methods `a.fma(b, c)` and `v.store(xs, offset)`; they call
/// `fma_static` and `store_static`.
fn resolve_static_calls(program: &mut Program) {
    fn owner(e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n) if n.text == "Simd")
    }
    fn callee(recv: &Expr, m: &Name, type_args: Vec<Type>) -> Callee {
        let mut text = format!("Simd@{}", m.text);
        if matches!(m.text.as_str(), "fma" | "store") {
            text.push_str("_static");
        }
        Callee {
            name: Name {
                public: false,
                text,
                span: Span {
                    file: recv.span.file,
                    start: recv.span.start,
                    end: m.span.end,
                },
            },
            type_args,
        }
    }
    fn type_of(e: &Expr) -> Option<Type> {
        match &e.kind {
            ExprKind::Var(n) => Some(Type::Named(n.clone(), vec![])),
            ExprKind::Lit(Literal::Int(v)) if *v >= 0 => Some(Type::Const(*v as usize, e.span)),
            _ => None,
        }
    }
    for f in all_functions_mut(program) {
        walk(&mut f.body, &mut |e| {
            let kind = std::mem::replace(&mut e.kind, ExprKind::Lit(Literal::Unit));
            e.kind = match kind {
                ExprKind::Method(recv, m, args) if owner(&recv) => {
                    ExprKind::Call(callee(&recv, &m, vec![]), args)
                }
                ExprKind::Apply(target, args) => match target.kind {
                    ExprKind::Index(base, index)
                        if matches!(&base.kind, ExprKind::Field(recv, _) if owner(recv))
                            && matches!(&index.kind, ExprKind::Call(n, _) if n.text == "@type_arguments") =>
                    {
                        let ExprKind::Field(recv, m) = base.kind else {
                            unreachable!()
                        };
                        let ExprKind::Call(_, written) = &index.kind else {
                            unreachable!()
                        };
                        match written.iter().map(type_of).collect::<Option<Vec<_>>>() {
                            Some(types) => ExprKind::Call(callee(&recv, &m, types), args),
                            None => ExprKind::Apply(
                                Box::new(Expr {
                                    span: target.span,
                                    kind: ExprKind::Index(
                                        Box::new(Expr {
                                            span: base.span,
                                            kind: ExprKind::Field(recv, m),
                                        }),
                                        index,
                                    ),
                                }),
                                args,
                            ),
                        }
                    }
                    other => ExprKind::Apply(
                        Box::new(Expr {
                            span: target.span,
                            kind: other,
                        }),
                        args,
                    ),
                },
                other => other,
            };
        });
    }
}

pub(crate) fn all_functions_mut(program: &mut Program) -> Vec<&mut shiki_syntax::Function> {
    let mut out: Vec<&mut shiki_syntax::Function> = program.functions.iter_mut().collect();
    for i in &mut program.impls {
        out.extend(i.methods.iter_mut());
    }
    for t in &mut program.traits {
        out.extend(t.defaults.iter_mut());
    }
    out
}

/// The lane type and lane count of one use.
#[derive(Clone, Debug)]
struct Site {
    lane: String,
    count: Option<usize>,
}

fn simd_of(t: &Ty) -> Option<Site> {
    let Ty::Named(name, args) = t else {
        return None;
    };
    if name != "Simd" || args.len() != 2 {
        return None;
    }
    let lane = args[0].to_string();
    let count = match &args[1] {
        Ty::Nat(n) => Some(*n),
        _ => None,
    };
    Some(Site { lane, count })
}

fn typing_pass(
    program: &mut Program,
    file: usize,
    additional: Option<&mut Vec<Diagnostic>>,
    shown: Option<&mut HashMap<Span, String>>,
) -> Fallible<HashMap<Span, Site>> {
    let written = validate_written(program);
    let mut stub = shiki_syntax::parse_file(STUB, file)?;
    for s in &mut stub.structs {
        // No source identifier can name the lanes of the typing view.
        s.fields[0].0.text = "@lanes".into();
    }
    let (structs, impls, functions) = (
        program.structs.len(),
        program.impls.len(),
        program.functions.len(),
    );
    // A user trait named e.g. Sub shadows the operator trait. Do not
    // bind the synthetic operator impl (and its Output) to that trait.
    stub.impls.retain(|item| {
        item.interface
            .as_ref()
            .is_none_or(|name| !program.traits.iter().any(|t| t.name.text == name.text))
    });
    program.structs.append(&mut stub.structs);
    program.impls.append(&mut stub.impls);
    program.functions.append(&mut stub.functions);
    let result = (|| {
        written?;
        let checked = crate::parallel_check::check_types(program)?;
        if let Some(shown) = shown {
            shown.extend(checked.types.iter().filter_map(|(span, ty)| {
                let text = (span.file != file).then(|| ty.to_string())?;
                text.contains("Simd[").then_some((*span, text))
            }));
        }
        let mut sites = HashMap::new();
        let user = program.functions[..functions].iter().chain(
            program.impls[..impls]
                .iter()
                .flat_map(|i| i.methods.iter())
                .chain(program.traits.iter().flat_map(|t| t.defaults.iter())),
        );
        for f in user {
            let mut problem = None;
            f.body.any(&mut |e| {
                if let ExprKind::Block(stmts, _) = &e.kind {
                    for st in stmts {
                        if let Statement::Assign(_, _, op, v) = st
                            && matches!(op.as_str(), "+=" | "-=" | "*=" | "/=")
                            && let Some(site) = checked.type_at(v.span).and_then(simd_of)
                        {
                            sites.insert(compound_key(v.span), site);
                        }
                    }
                }
                if let Some(site) = record(&checked, e) {
                    match site {
                        Ok(site) => {
                            sites.insert(e.span, site);
                        }
                        Err(d) => {
                            problem.get_or_insert(d);
                        }
                    }
                }
                false
            });
            if let Some(d) = problem {
                return Err(d);
            }
        }
        Ok(sites)
    })();
    // Once the stubs are removed, a SIMD use would prevent the frozen
    // checker from resolving the receivers and captures of parallel calls.
    if let Err(primary) = &result
        && let Some(errors) = additional
    {
        errors.extend(
            crate::parallel_check::collect_in_place(program)
                .into_iter()
                .filter(|d| {
                    d.span != primary.span || d.code != primary.code || d.message != primary.message
                }),
        );
    }
    program.structs.truncate(structs);
    program.impls.truncate(impls);
    program.functions.truncate(functions);
    result
}

/// The site of `e` when it is a lane operation, typed by the first pass.
fn record(checked: &crate::Checked<'_>, e: &Expr) -> Option<Fallible<Site>> {
    let ty = |x: &Expr| checked.type_at(x.span).and_then(simd_of);
    let site = match &e.kind {
        ExprKind::Binary(op, a, _)
            if matches!(op.as_str(), "+" | "-" | "*" | "/" | "==" | "!=") =>
        {
            ty(a)?
        }
        ExprKind::Unary(op, a) if op == "-" => ty(a)?,
        ExprKind::Method(recv, _, _) => ty(recv)?,
        ExprKind::Call(n, args) if n.text.starts_with("Simd@") => {
            let result = checked.type_at(e.span);
            match (n.text.as_str(), result) {
                ("Simd@from_array", Some(Ty::Result(ok, _))) => simd_of(ok)?,
                ("Simd@store_static", _) => args.get(2).and_then(ty)?,
                (_, Some(t)) => simd_of(t)?,
                _ => return None,
            }
        }
        _ => return None,
    };
    if !LANE_TYPES.contains(&site.lane.as_str()) {
        return Some(Err(t002(
            e.span,
            format!(
                "lane operations need a concrete lane type (F32, F64, I8, I16, I32, I64, U8, U16, U32, U64, Int or Bool), not {}",
                site.lane
            ),
        )));
    }
    // Static calls can infer a Simd without a written Simd[T, N] annotation.
    if let Some(count) = site.count
        && let Err(d) = check_count(e.span, count as i64)
    {
        return Some(Err(d));
    }
    Some(Ok(site))
}

// ---------------------------------------------------------------------------
// Pass 2: lowering to portable kernels.

struct Lowering<'a, 's> {
    snapshot: Option<&'a mut Snapshot<'s>>,
    sites: HashMap<Span, Site>,
    file: usize,
    next: usize,
    kernels: BTreeSet<(String, String, Option<usize>)>,
    error: Option<Diagnostic>,
}

impl Lowering<'_, '_> {
    fn program(&mut self, program: &mut Program) {
        for f in all_functions_mut(program) {
            self.function(f);
        }
    }

    fn function(&mut self, f: &mut shiki_syntax::Function) {
        let mut body = std::mem::replace(&mut f.body, unit_expr());
        self.expr(&mut body);
        f.body = body;
        for c in f.requires.iter_mut().chain(f.ensures.iter_mut()) {
            self.expr(c);
        }
    }

    fn fail(&mut self, span: Span, message: impl Into<String>) {
        self.error
            .get_or_insert_with(|| Diagnostic::new("SHK-T001", span, message.into()));
    }

    /// A unique name span in the kernel file for a synthesized callee: one
    /// column of the comment that opens the kernel source.
    fn name(&mut self, text: String) -> Name {
        self.next += 1;
        let start = 1 + self.next;
        Name {
            public: false,
            text,
            span: Span {
                file: self.file,
                start,
                end: start + 1,
            },
        }
    }

    fn kernel(&mut self, op: &str, lane: &str, count: Option<usize>) -> String {
        let width = count.filter(|n| {
            matches!(n, 2 | 4 | 8 | 16)
                && !matches!(
                    op,
                    "store" | "store_at" | "replace" | "from_array" | "same" | "any" | "all"
                )
        });
        self.kernels.insert((op.to_owned(), lane.to_owned(), width));
        format!("{KERNEL_PREFIX}{}", kernel_name(op, lane, width))
    }

    fn call(&mut self, span: Span, kernel: String, args: Vec<Expr>) -> Expr {
        let name = self.name(kernel);
        Expr {
            span,
            kind: ExprKind::Call(Callee::from(name), args),
        }
    }

    fn statements(&mut self, stmts: &mut [Statement]) {
        for s in stmts {
            match s {
                Statement::Assert(v)
                | Statement::Discard(v)
                | Statement::Bind(_, _, v)
                | Statement::Let { value: v, .. } => self.expr(v),
                Statement::Assign(target, path, op, v) => {
                    for p in path.iter_mut() {
                        if let Place::Index(i) = p {
                            self.expr(i)
                        }
                    }
                    // `v op= w` on lanes: `v = kernel(v, w)`.
                    let compound = matches!(op.as_str(), "+=" | "-=" | "*=" | "/=");
                    self.expr(v);
                    if compound && let Some(site) = self.assigned(v) {
                        let kind = match op.as_str() {
                            "+=" => "add",
                            "-=" => "sub",
                            "*=" => "mul",
                            _ => "div",
                        };
                        if path.iter().any(|p| matches!(p, Place::Index(_))) {
                            self.fail(
                                v.span,
                                format!(
                                    "write xs[i] = xs[i] {} v for an element that holds lanes",
                                    &op[..1]
                                ),
                            );
                        } else if let Some(kernel) = self.arithmetic(kind, &site, v.span) {
                            let place = self.place(target, path);
                            let value = std::mem::replace(v, unit_expr());
                            *v = self.call(value.span, kernel, vec![place, value]);
                            self.record(v, Some(target.span));
                            *op = "=".into();
                        }
                    }
                }
            }
        }
    }

    /// The site of a compound assignment's value, recorded by typing under
    /// [`compound_key`].
    fn assigned(&self, v: &Expr) -> Option<Site> {
        self.sites.get(&compound_key(v.span)).cloned()
    }

    /// The current value of an assignment target, as an expression whose
    /// nodes have spans of their own.
    fn place(&mut self, target: &Name, path: &[Place]) -> Expr {
        let mut e = Expr {
            span: self.name(String::new()).span,
            kind: ExprKind::Var(target.clone()),
        };
        for p in path {
            e = Expr {
                span: self.name(String::new()).span,
                kind: match p {
                    Place::Field(f) => ExprKind::Field(Box::new(e), f.clone()),
                    Place::Index(_) => unreachable!("checked lane place"),
                },
            };
        }
        e
    }

    fn arithmetic(&mut self, kind: &str, site: &Site, span: Span) -> Option<String> {
        if !numeric(&site.lane) {
            self.fail(
                span,
                format!("lane arithmetic needs numeric lanes, not Simd[Bool, _] ({kind})"),
            );
            return None;
        }
        Some(self.kernel(kind, &site.lane, site.count))
    }

    fn expr(&mut self, e: &mut Expr) {
        use ExprKind::*;
        // Children first: a rewritten child keeps its span and type.
        match &mut e.kind {
            Block(stmts, tail) => {
                self.statements(stmts);
                if let Some(v) = tail {
                    self.expr(v)
                }
            }
            While(c, spec, b) | For(_, c, spec, b) => {
                for i in spec.invariants.iter_mut() {
                    self.expr(i)
                }
                if let Some(d) = &mut spec.decreases {
                    self.expr(d)
                }
                self.expr(c);
                self.expr(b)
            }
            Index(c, b) | Binary(_, c, b) => {
                self.expr(c);
                self.expr(b)
            }
            If(c, y, n) => {
                self.expr(c);
                self.expr(y);
                if let Some(v) = n {
                    self.expr(v)
                }
            }
            Match(v, arms) => {
                self.expr(v);
                for a in arms {
                    if let Some(g) = &mut a.guard {
                        self.expr(g)
                    }
                    self.expr(&mut a.body)
                }
            }
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                for (_, v) in fields {
                    self.expr(v)
                }
            }
            Update(_, fields, base) => {
                self.expr(base);
                for (_, v) in fields {
                    self.expr(v)
                }
            }
            Call(_, args) | Array(args) => args.iter_mut().for_each(|a| self.expr(a)),
            Method(v, _, args) | Apply(v, args) => {
                self.expr(v);
                args.iter_mut().for_each(|a| self.expr(a))
            }
            Closure(c) => {
                let c = std::sync::Arc::make_mut(c);
                self.expr(&mut c.body)
            }
            Quantifier(_, _, _, v)
            | Construct(_, v, _)
            | Unary(_, v)
            | Field(v, _)
            | Try(v)
            | Return(Some(v))
            | Break(_, Some(v)) => self.expr(v),
            _ => {}
        }
        let Some(site) = self.sites.get(&e.span).cloned() else {
            return;
        };
        let span = e.span;
        let kind = std::mem::replace(&mut e.kind, ExprKind::Lit(Literal::Unit));
        e.kind = match kind {
            Binary(op, a, b) if matches!(op.as_str(), "+" | "-" | "*" | "/") => {
                let k = match op.as_str() {
                    "+" => "add",
                    "-" => "sub",
                    "*" => "mul",
                    _ => "div",
                };
                match self.arithmetic(k, &site, span) {
                    Some(kernel) => self.call(span, kernel, vec![*a, *b]).kind,
                    None => Binary(op, a, b),
                }
            }
            // Lane by lane, so a NaN lane is unequal on every target.
            Binary(op, a, b) if matches!(op.as_str(), "==" | "!=") => {
                let kernel = self.kernel("same", &site.lane, None);
                if op == "==" {
                    self.call(span, kernel, vec![*a, *b]).kind
                } else {
                    let anchor = self.name(String::new()).span;
                    let same = self.call(anchor, kernel, vec![*a, *b]);
                    Unary("!".to_owned(), Box::new(same))
                }
            }
            Unary(op, a) if op == "-" => {
                if !numeric(&site.lane) || site.lane.starts_with('U') {
                    self.fail(span, "unary - needs signed integer or float lanes");
                    Unary(op, a)
                } else {
                    let kernel = self.kernel("neg", &site.lane, site.count);
                    self.call(span, kernel, vec![*a]).kind
                }
            }
            Method(recv, m, _) if m.text == "to_array" => {
                if let Some(snapshot) = &mut self.snapshot
                    && snapshot.array(span, recv.span).is_none()
                {
                    self.error.get_or_insert_with(|| {
                        Diagnostic::new("SHK-B001", span, "unsupported SIMD array span")
                    });
                }
                e.kind = recv.kind;
                return;
            }
            Method(recv, m, args) => self.method(span, &site, *recv, m, args),
            Call(n, args) => self.constructor(span, &site, n, args),
            other => other,
        };
        self.record(e, None);
    }

    fn record(&mut self, e: &Expr, assignment: Option<Span>) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let (call, negated) = match &e.kind {
            ExprKind::Unary(op, inner) if op == "!" => (inner.as_ref(), true),
            _ => (e, false),
        };
        if let ExprKind::Call(n, args) = &call.kind
            && n.text.starts_with(KERNEL_PREFIX)
            && snapshot
                .call(e.span, &n.text, args, negated, assignment)
                .is_none()
        {
            self.error.get_or_insert_with(|| {
                Diagnostic::new("SHK-B001", e.span, "unsupported SIMD operand spans")
            });
        }
    }

    fn method(
        &mut self,
        span: Span,
        site: &Site,
        recv: Expr,
        m: Name,
        args: Vec<Expr>,
    ) -> ExprKind {
        let lane = site.lane.clone();
        let mut all = vec![recv];
        all.extend(args);
        let (op, typed) = match m.text.as_str() {
            "len" => {
                let recv = all.remove(0);
                return ExprKind::Method(Box::new(recv), m, all);
            }
            "replace" => ("replace", false),
            "store" => ("store", false),
            "fma" | "min" | "max" | "reduce_add" | "reduce_mul" | "reduce_min" | "reduce_max" => {
                if !numeric(&lane) {
                    self.fail(span, format!("{} needs numeric lanes, not Bool", m.text));
                }
                (m.text.as_str(), true)
            }
            "abs" => {
                if !(float(&lane) || signed(&lane)) {
                    self.fail(span, "abs needs signed integer or float lanes");
                }
                ("abs", true)
            }
            "sqrt" => {
                if !float(&lane) {
                    self.fail(span, "sqrt needs F32 or F64 lanes");
                }
                ("sqrt", true)
            }
            "lanes_eq" | "lanes_ne" => (&m.text[6..], true),
            "lanes_lt" | "lanes_le" | "lanes_gt" | "lanes_ge" => {
                if !numeric(&lane) {
                    self.fail(span, format!("{} needs numeric lanes, not Bool", m.text));
                }
                (&m.text[6..], true)
            }
            "and" | "or" | "xor" | "not" | "any" | "all" => {
                if lane != "Bool" {
                    self.fail(
                        span,
                        format!(
                            "{} needs a mask, Simd[Bool, N], not Simd[{lane}, _]",
                            m.text
                        ),
                    );
                }
                (m.text.as_str(), false)
            }
            _ => {
                let recv = all.remove(0);
                return ExprKind::Method(Box::new(recv), m, all);
            }
        };
        let op = op.to_owned();
        let kernel = self.kernel(&op, if typed { &lane } else { "" }, site.count);
        self.call(span, kernel, all).kind
    }

    fn constructor(&mut self, span: Span, site: &Site, n: Callee, mut args: Vec<Expr>) -> ExprKind {
        let shown = n.text.replace('@', ".");
        let count = |me: &mut Self| -> Option<Expr> {
            match site.count {
                // Its own span: the checker records one type per span.
                Some(c) => Some(Expr {
                    span: me.name(String::new()).span,
                    kind: ExprKind::Lit(Literal::Int(c as i64)),
                }),
                None => {
                    me.error.get_or_insert_with(|| {
                        t002(
                            span,
                            format!(
                                "{} needs a known lane count here; annotate the type, as in let v: Simd[F32, 8] = {}(...) or {}[F32, 8](...)",
                                shown, shown, shown
                            ),
                        )
                    });
                    None
                }
            }
        };
        let (op, typed) = match n.text.as_str() {
            "Simd@splat" | "Simd@load" | "Simd@from_array" => {
                let Some(c) = count(self) else {
                    return ExprKind::Call(n, args);
                };
                args.push(c);
                (&n.text[5..], false)
            }
            "Simd@iota" => {
                if !numeric(&site.lane) {
                    self.fail(span, "iota needs numeric lanes");
                    return ExprKind::Call(n, args);
                }
                let Some(c) = count(self) else {
                    return ExprKind::Call(n, args);
                };
                args.push(c);
                ("iota", true)
            }
            "Simd@select" => ("select", false),
            "Simd@store_static" => ("store_at", false),
            "Simd@fma_static" => {
                if !numeric(&site.lane) {
                    self.fail(span, "fma needs numeric lanes, not Bool");
                }
                ("fma", true)
            }
            _ => return ExprKind::Call(n, args),
        };
        let op = op.to_owned();
        let lane = site.lane.clone();
        let kernel = self.kernel(&op, if typed { &lane } else { "" }, site.count);
        self.call(span, kernel, args).kind
    }
}

fn compound_key(span: Span) -> Span {
    Span {
        file: span.file,
        start: span.start,
        end: usize::MAX,
    }
}

fn unit_expr() -> Expr {
    Expr {
        span: Span::default(),
        kind: ExprKind::Lit(Literal::Unit),
    }
}

// ---------------------------------------------------------------------------
// Types.

fn erase(t: &mut Type) {
    match t {
        Type::Named(n, args) => {
            for a in args.iter_mut() {
                erase(a)
            }
            if n.text == "Simd" && args.len() == 2 {
                n.text = "Array".into();
                args.truncate(1);
            }
        }
        Type::Function(params, result, _) => {
            for p in params.iter_mut() {
                erase(p)
            }
            erase(result)
        }
        Type::Tensor(_, args, _) => args.iter_mut().for_each(erase),
        _ => {}
    }
}

fn erase_types(program: &mut Program) {
    visit_types_mut(program, &mut erase);
}

fn visit_types_ref(program: &Program, f: &mut impl FnMut(&Type)) {
    fn deep(t: &Type, f: &mut impl FnMut(&Type)) {
        f(t);
        match t {
            Type::Named(_, args) | Type::Tensor(_, args, _) => args.iter().for_each(|a| deep(a, f)),
            Type::Function(params, result, _) => {
                params.iter().for_each(|a| deep(a, f));
                deep(result, f)
            }
            _ => {}
        }
    }
    fn function(fun: &shiki_syntax::Function, f: &mut impl FnMut(&Type)) {
        for (_, t) in &fun.params {
            deep(t, f)
        }
        if let Some(t) = &fun.result {
            deep(t, f)
        }
        fun.body.any(&mut |e| {
            expr_types(e, &mut |t| deep(t, f));
            false
        });
    }
    for fun in all_functions(program) {
        function(fun, f)
    }
    for s in &program.structs {
        s.fields.iter().for_each(|(_, t)| deep(t, f))
    }
    for e in &program.enums {
        e.variants
            .iter()
            .flat_map(|(_, ts)| ts)
            .for_each(|t| deep(t, f))
    }
    for a in &program.aliases {
        deep(&a.target, f)
    }
    for i in &program.impls {
        i.associated.iter().for_each(|(_, t)| deep(t, f));
        i.interface_args.iter().for_each(|t| deep(t, f));
    }
    for t in &program.traits {
        for p in &t.methods {
            p.params.iter().for_each(|(_, t)| deep(t, f));
            if let Some(t) = &p.result {
                deep(t, f)
            }
        }
    }
    for c in &program.consts {
        deep(&c.ty, f)
    }
}

/// The types written directly in one expression (not its children).
fn expr_types(e: &Expr, f: &mut impl FnMut(&Type)) {
    match &e.kind {
        ExprKind::Block(stmts, _) => {
            for s in stmts {
                match s {
                    Statement::Let {
                        annotation: Some(t),
                        ..
                    }
                    | Statement::Bind(_, Some(t), _) => f(t),
                    _ => {}
                }
            }
        }
        ExprKind::Closure(c) => {
            c.params
                .iter()
                .filter_map(|(_, t)| t.as_ref())
                .for_each(&mut *f);
            if let Some(t) = &c.result {
                f(t)
            }
        }
        ExprKind::Call(n, _)
        | ExprKind::Struct(n, _)
        | ExprKind::Validated(n, _)
        | ExprKind::DefaultStruct(n, _)
        | ExprKind::Update(n, _, _) => n.type_args.iter().for_each(&mut *f),
        ExprKind::Quantifier(_, _, t, _) => f(t),
        _ => {}
    }
}

pub(crate) fn visit_types_mut(program: &mut Program, f: &mut impl FnMut(&mut Type)) {
    fn function(fun: &mut shiki_syntax::Function, f: &mut impl FnMut(&mut Type)) {
        for (_, t) in &mut fun.params {
            f(t)
        }
        if let Some(t) = &mut fun.result {
            f(t)
        }
        walk(&mut fun.body, &mut |e| expr_types_mut(e, f));
        for c in fun.requires.iter_mut().chain(fun.ensures.iter_mut()) {
            walk(c, &mut |e| expr_types_mut(e, f));
        }
    }
    for fun in all_functions_mut(program) {
        function(fun, f)
    }
    for s in &mut program.structs {
        s.fields.iter_mut().for_each(|(_, t)| f(t))
    }
    for e in &mut program.enums {
        e.variants
            .iter_mut()
            .flat_map(|(_, ts)| ts.iter_mut())
            .for_each(&mut *f)
    }
    for a in &mut program.aliases {
        f(&mut a.target)
    }
    for i in &mut program.impls {
        i.associated.iter_mut().for_each(|(_, t)| f(t));
        i.interface_args.iter_mut().for_each(&mut *f);
    }
    for t in &mut program.traits {
        for p in &mut t.methods {
            p.params.iter_mut().for_each(|(_, t)| f(t));
            if let Some(t) = &mut p.result {
                f(t)
            }
        }
    }
    for c in &mut program.consts {
        f(&mut c.ty)
    }
}

fn expr_types_mut(e: &mut Expr, f: &mut impl FnMut(&mut Type)) {
    match &mut e.kind {
        ExprKind::Block(stmts, _) => {
            for s in stmts {
                match s {
                    Statement::Let {
                        annotation: Some(t),
                        ..
                    }
                    | Statement::Bind(_, Some(t), _) => f(t),
                    _ => {}
                }
            }
        }
        ExprKind::Closure(c) => {
            let c = std::sync::Arc::make_mut(c);
            c.params
                .iter_mut()
                .filter_map(|(_, t)| t.as_mut())
                .for_each(&mut *f);
            if let Some(t) = &mut c.result {
                f(t)
            }
        }
        ExprKind::Call(n, _)
        | ExprKind::Struct(n, _)
        | ExprKind::Validated(n, _)
        | ExprKind::DefaultStruct(n, _)
        | ExprKind::Update(n, _, _) => n.type_args.iter_mut().for_each(&mut *f),
        ExprKind::Quantifier(_, _, t, _) => f(t),
        _ => {}
    }
}

/// Visit every expression, parents before children.
pub(crate) fn walk(e: &mut Expr, visit: &mut impl FnMut(&mut Expr)) {
    use ExprKind::*;
    visit(e);
    let mut child = |x: &mut Expr| walk(x, visit);
    match &mut e.kind {
        Block(stmts, tail) => {
            for s in stmts {
                match s {
                    Statement::Assert(v)
                    | Statement::Discard(v)
                    | Statement::Bind(_, _, v)
                    | Statement::Let { value: v, .. } => child(v),
                    Statement::Assign(_, path, _, v) => {
                        for p in path {
                            if let Place::Index(i) = p {
                                child(i)
                            }
                        }
                        child(v)
                    }
                }
            }
            if let Some(v) = tail {
                child(v)
            }
        }
        While(c, spec, b) | For(_, c, spec, b) => {
            for i in spec.invariants.iter_mut() {
                child(i)
            }
            if let Some(d) = &mut spec.decreases {
                child(d)
            }
            child(c);
            child(b)
        }
        Index(c, b) | Binary(_, c, b) => {
            child(c);
            child(b)
        }
        If(c, y, n) => {
            child(c);
            child(y);
            if let Some(v) = n {
                child(v)
            }
        }
        Match(v, arms) => {
            child(v);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    child(g)
                }
                child(&mut a.body)
            }
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            for (_, v) in fields {
                child(v)
            }
        }
        Update(_, fields, base) => {
            child(base);
            for (_, v) in fields {
                child(v)
            }
        }
        Call(_, args) | Array(args) => args.iter_mut().for_each(child),
        Method(v, _, args) | Apply(v, args) => {
            child(v);
            args.iter_mut().for_each(child)
        }
        Closure(c) => child(&mut std::sync::Arc::make_mut(c).body),
        Quantifier(_, _, _, v)
        | Construct(_, v, _)
        | Unary(_, v)
        | Field(v, _)
        | Try(v)
        | Return(Some(v))
        | Break(_, Some(v)) => child(v),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Portable kernels.

/// The operations of the packed native kernels, in the order of
/// `shiki-rt/c/simd.c`.
const NATIVE_OPS: &[&str] = &[
    "add",
    "sub",
    "mul",
    "div",
    "fma",
    "min",
    "max",
    "neg",
    "abs",
    "sqrt",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "reduce_add",
    "reduce_mul",
    "reduce_min",
    "reduce_max",
    "and",
    "or",
    "xor",
    "not",
    "any",
    "all",
    "splat",
    "load",
    "store",
    "store_at",
    "select",
    "replace",
];

/// Only the normalizer can install width-specialized declarations.
pub fn fixed_kernel(name: &str) -> bool {
    name.starts_with(KERNEL_PREFIX)
        && matches!(name.rsplit_once("_x"), Some((_, "2" | "4" | "8" | "16")))
}

/// Check the full internal name and exact arity before either fast path
/// reads arguments. Module-qualified user functions never match.
fn packed_kernel(name: &str, argc: usize) -> Option<(&str, &str)> {
    let name = if fixed_kernel(name) {
        name.rsplit_once("_x")?.0
    } else {
        name
    };
    let name = name.strip_prefix(KERNEL_PREFIX)?;
    let (op, lane) = match name.rsplit_once('_') {
        Some((op, lane @ ("F64" | "F32" | "Int" | "I64" | "Bool"))) => (op, lane),
        _ => (name, ""),
    };
    let arity = match op {
        "neg" | "abs" | "sqrt" | "reduce_add" | "reduce_mul" | "reduce_min" | "reduce_max"
        | "not" | "any" | "all" => 1,
        "add" | "sub" | "mul" | "div" | "min" | "max" | "eq" | "ne" | "lt" | "le" | "gt" | "ge"
        | "and" | "or" | "xor" | "splat" => 2,
        "fma" | "load" | "store" | "store_at" | "select" | "replace" => 3,
        _ => return None,
    };
    (argc == arity).then_some((op, lane))
}

/// The `shiki_rt_simd` code of a Core function named after a portable
/// kernel (`4 * op + lane`), when the native runtime has packed lanes for
/// it. Core has F64, Int and Bool lanes; generic lane moves take any slot.
pub fn native_kernel(name: &str, argc: usize) -> Option<u32> {
    let (op, lane) = packed_kernel(name, argc)?;
    let lane = match lane {
        "F64" => 1,
        "Int" | "I64" => 2,
        "Bool" | "" => 0,
        _ => return None,
    };
    let index = NATIVE_OPS.iter().position(|o| *o == op)? as u32 + 1;
    let valid = match lane {
        0 => {
            index >= 27
                || matches!(
                    op,
                    "and" | "or" | "xor" | "not" | "any" | "all" | "eq" | "ne"
                )
        }
        _ => index <= 20,
    };
    if !valid {
        return None;
    }
    Some(index * 4 + lane)
}

/// The Shiki source of the kernels, in a stable order.
fn kernel_source(kernels: &BTreeSet<(String, String, Option<usize>)>) -> String {
    let mut out = String::new();
    for (op, lane, width) in kernels {
        out.push_str(&kernel_text(op, lane, *width));
        out.push('\n');
    }
    out
}

/// One lane of a float operation: `F32` lanes compute in `F64` and round
/// once, the scalar semantics of `F32` on every target.
fn widen(lane: &str, x: &str) -> String {
    if lane == "F32" {
        format!("{x}.to_f64()")
    } else {
        x.to_owned()
    }
}

fn narrow(lane: &str, x: String) -> String {
    if lane == "F32" {
        format!("({x}).to_f32()")
    } else {
        x
    }
}

fn kernel_name(op: &str, lane: &str, width: Option<usize>) -> String {
    let mut name = op.to_owned();
    if !lane.is_empty() {
        name.push('_');
        name.push_str(lane);
    }
    if let Some(n) = width {
        name.push_str(&format!("_x{n}"));
    }
    name
}

// Generate the same scalar expression in source order in both forms.
// Arguments remain helper parameters, so even effectful operands run once.
fn kernel_text(op: &str, lane: &str, width: Option<usize>) -> String {
    let name = format!("{SOURCE_PREFIX}{}", kernel_name(op, lane, width));
    let build = |params: &str, out: &str, end: &str, expr: &str| {
        let body = if let Some(n) = width {
            let lanes = (0..n)
                .map(|i| expr.replace("$i", &i.to_string()))
                .collect::<Vec<_>>();
            format!("[{}]", lanes.join(", "))
        } else {
            let expr = expr.replace("$i", "i");
            format!(
                "let mut r: Array[{out}] = []\n  for i in 0..<{end} {{\n    r = r.push({expr})\n  }}\n  r"
            )
        };
        format!("fn {name}{params} -> Array[{out}] {{\n  {body}\n}}\n")
    };
    let map2 = |lane: &str, out: &str, body: &str| {
        build(
            &format!("(a: Array[{lane}], b: Array[{lane}])"),
            out,
            "a.len()",
            body,
        )
    };
    let t = lane;
    match op {
        "add" | "sub" | "mul" | "div" => {
            let sym = match op {
                "add" => "+",
                "sub" => "-",
                "mul" => "*",
                _ => "/",
            };
            map2(t, t, &format!("a[$i] {sym} b[$i]"))
        }
        "eq" | "ne" | "lt" | "le" | "gt" | "ge" => {
            let sym = match op {
                "eq" => "==",
                "ne" => "!=",
                "lt" => "<",
                "le" => "<=",
                "gt" => ">",
                _ => ">=",
            };
            map2(t, "Bool", &format!("a[$i] {sym} b[$i]"))
        }
        "min" | "max" => {
            let body = if float(t) {
                narrow(
                    t,
                    format!("{}.{op}({})", widen(t, "a[$i]"), widen(t, "b[$i]")),
                )
            } else {
                let pick = if op == "min" {
                    "b[$i] < a[$i]"
                } else {
                    "a[$i] < b[$i]"
                };
                format!("if {pick} {{ b[$i] }} else {{ a[$i] }}")
            };
            map2(t, t, &body)
        }
        "neg" | "abs" | "sqrt" => {
            let body = match op {
                "neg" => "-a[$i]".to_owned(),
                _ if float(t) => narrow(t, format!("{}.{op}()", widen(t, "a[$i]"))),
                "abs" => "if a[$i] < 0 { -a[$i] } else { a[$i] }".to_owned(),
                _ => format!("a[$i].{op}()"),
            };
            build(&format!("(a: Array[{t}])"), t, "a.len()", &body)
        }
        "fma" => build(
            &format!("(a: Array[{t}], b: Array[{t}], c: Array[{t}])"),
            t,
            "a.len()",
            "a[$i] * b[$i] + c[$i]",
        ),
        "reduce_add" | "reduce_mul" | "reduce_min" | "reduce_max" => {
            let step = match op {
                "reduce_add" => "acc + a[$i]".to_owned(),
                "reduce_mul" => "acc * a[$i]".to_owned(),
                _ => {
                    let m = &op[7..];
                    if float(t) {
                        narrow(t, format!("{}.{m}({})", widen(t, "acc"), widen(t, "a[$i]")))
                    } else {
                        let pick = if m == "min" {
                            "a[$i] < acc"
                        } else {
                            "acc < a[$i]"
                        };
                        format!("if {pick} {{ a[$i] }} else {{ acc }}")
                    }
                }
            };
            // Keep a strict left fold, including the sign of lane zero.
            let steps = if let Some(n) = width {
                (1..n)
                    .map(|i| format!("  acc = {}\n", step.replace("$i", &i.to_string())))
                    .collect::<String>()
            } else {
                format!(
                    "  for i in 1..<a.len() {{\n    acc = {}\n  }}\n",
                    step.replace("$i", "i")
                )
            };
            format!("fn {name}(a: Array[{t}]) -> {t} {{\n  let mut acc = a[0]\n{steps}  acc\n}}\n")
        }
        "and" | "or" | "xor" => {
            let body = match op {
                "and" => "a[$i] && b[$i]",
                "or" => "a[$i] || b[$i]",
                _ => "a[$i] != b[$i]",
            };
            map2("Bool", "Bool", body)
        }
        "same" => format!(
            "fn {name}(a: Array[{t}], b: Array[{t}]) -> Bool {{\n  for i in 0..<a.len() {{\n    if a[i] != b[i] {{\n      return false\n    }}\n  }}\n  true\n}}\n"
        ),
        "not" => build("(a: Array[Bool])", "Bool", "a.len()", "!a[$i]"),
        "any" => format!(
            "fn {name}(a: Array[Bool]) -> Bool {{\n  for x in a {{\n    if x {{\n      return true\n    }}\n  }}\n  false\n}}\n"
        ),
        "all" => format!(
            "fn {name}(a: Array[Bool]) -> Bool {{\n  for x in a {{\n    if !x {{\n      return false\n    }}\n  }}\n  true\n}}\n"
        ),
        "iota" => {
            let value = match t {
                "F64" | "F32" => narrow(t, "($i).to_f64()".to_owned()),
                "Int" | "I64" => "$i".to_owned(),
                _ => format!("{t}.try_from($i).unwrap()"),
            };
            build("(n: Int)", t, "n", &value)
        }
        "splat" => build("[T](x: T, n: Int)", "T", "n", "x"),
        "load" => build(
            "[T](xs: Array[T], offset: Int, n: Int)",
            "T",
            "n",
            "xs[offset + $i]",
        ),
        "from_array" => format!(
            "fn {name}[T](xs: Array[T], n: Int) -> Result[Array[T], String] {{\n  if xs.len() != n {{\n    return Err(\"Simd.from_array expected \" + n.to_string() + \" lanes, got \" + xs.len().to_string())\n  }}\n  Ok(xs)\n}}\n"
        ),
        "replace" => format!(
            "fn {name}[T](v: Array[T], index: Int, value: T) -> Array[T] {{\n  let mut r = v\n  r[index] = value\n  r\n}}\n"
        ),
        "select" => build(
            "[T](mask: Array[Bool], a: Array[T], b: Array[T])",
            "T",
            "a.len()",
            "if mask[$i] { a[$i] } else { b[$i] }",
        ),
        "store" => format!(
            "fn {name}[T](v: Array[T], xs: Array[T], offset: Int) -> Array[T] {{\n  let mut out = xs\n  for i in 0..<v.len() {{\n    out[offset + i] = v[i]\n  }}\n  out\n}}\n"
        ),
        "store_at" => format!(
            "fn {name}[T](xs: Array[T], offset: Int, v: Array[T]) -> Array[T] {{\n  let mut out = xs\n  for i in 0..<v.len() {{\n    out[offset + i] = v[i]\n  }}\n  out\n}}\n"
        ),
        _ => unreachable!("unknown simd kernel {op}"),
    }
}

/// The interpreter's packed fast path for a portable kernel call: the
/// lanes of `F64` and `Int` vectors in flat buffers, computed with the
/// scalar semantics of the language (canonical NaN, checked integers).
/// `None` runs the Shiki kernel instead, which also reports every trap
/// with its exact diagnostic.
pub fn evaluate(name: &str, args: &mut [crate::value::Value]) -> Option<crate::value::Value> {
    use crate::array::{Buffer, Kind, Packed};
    use crate::value::Value;
    use shiki_syntax::Literal;
    use std::sync::Arc;
    fn words(v: &Value, kind: Kind) -> Option<&[u64]> {
        match v {
            Value::Array(Buffer::Packed(p), 1) if p.kind == kind => Some(&p.data),
            _ => None,
        }
    }
    fn int(v: &Value) -> Option<i64> {
        match v {
            Value::Lit(Literal::Int(x)) => Some(*x),
            _ => None,
        }
    }
    fn packed(kind: Kind, data: Vec<u64>) -> Value {
        Value::Array(Buffer::packed(kind, data), 1)
    }
    let (op, lane) = packed_kernel(name, args.len())?;
    let lane = match lane {
        "F64" => Kind::Float,
        "Int" | "I64" => Kind::Int,
        "F32" => return f32_lanes(op, args),
        "" => Kind::Bool,
        _ => return None,
    };
    let f = |w: u64| f64::from_bits(w);
    match (op, lane) {
        ("add" | "sub" | "mul" | "div", Kind::Float) => {
            let (a, b) = (words(&args[0], lane)?, words(&args[1], lane)?);
            let g = crate::bulk::arithmetic(match op {
                "add" => "+",
                "sub" => "-",
                "mul" => "*",
                _ => "/",
            });
            let r = a.iter().zip(b).map(|(x, y)| g(f(*x), f(*y)).to_bits());
            Some(packed(lane, r.collect()))
        }
        ("fma", Kind::Float) => {
            let (a, b, c) = (
                words(&args[0], lane)?,
                words(&args[1], lane)?,
                words(&args[2], lane)?,
            );
            if a.len() != b.len() || a.len() != c.len() {
                return None;
            }
            let mul = crate::bulk::arithmetic("*");
            let add = crate::bulk::arithmetic("+");
            let r = (0..a.len()).map(|i| add(mul(f(a[i]), f(b[i])), f(c[i])).to_bits());
            Some(packed(lane, r.collect()))
        }
        ("neg", Kind::Float) => {
            let a = words(&args[0], lane)?;
            Some(packed(lane, a.iter().map(|x| x ^ (1 << 63)).collect()))
        }
        ("reduce_add" | "reduce_mul", Kind::Float) => {
            let a = words(&args[0], lane)?;
            let g = crate::bulk::arithmetic(if op == "reduce_add" { "+" } else { "*" });
            let (first, rest) = a.split_first()?;
            let acc = rest.iter().fold(f(*first), |acc, x| g(acc, f(*x)));
            Some(Value::Lit(Literal::Float(acc)))
        }
        ("eq" | "ne" | "lt" | "le" | "gt" | "ge", Kind::Float) => {
            let (a, b) = (words(&args[0], lane)?, words(&args[1], lane)?);
            let r = a.iter().zip(b).map(|(x, y)| {
                let (x, y) = (f(*x), f(*y));
                u64::from(match op {
                    "eq" => x == y,
                    "ne" => x != y,
                    "lt" => x < y,
                    "le" => x <= y,
                    "gt" => x > y,
                    _ => x >= y,
                })
            });
            Some(packed(Kind::Bool, r.collect()))
        }
        ("add" | "sub" | "mul" | "reduce_add", Kind::Int) => {
            let a = words(&args[0], lane)?;
            if op == "reduce_add" {
                let (first, rest) = a.split_first()?;
                let acc = rest
                    .iter()
                    .try_fold(*first as i64, |acc, x| acc.checked_add(*x as i64))?;
                return Some(Value::Lit(Literal::Int(acc)));
            }
            let b = words(&args[1], lane)?;
            let g = match op {
                "add" => i64::checked_add,
                "sub" => i64::checked_sub,
                _ => i64::checked_mul,
            };
            let r = a
                .iter()
                .zip(b)
                .map(|(x, y)| g(*x as i64, *y as i64).map(|z| z as u64));
            Some(packed(lane, r.collect::<Option<Vec<_>>>()?))
        }
        ("splat", Kind::Bool) => {
            let n = usize::try_from(int(&args[1])?).ok()?;
            match Kind::scalar(&args[0]) {
                Some((kind, word)) => Some(packed(kind, vec![word; n])),
                None if matches!(args[0], Value::Lit(_)) => {
                    Some(Value::Array(vec![args[0].clone(); n].into(), 1))
                }
                None => None,
            }
        }
        ("load", Kind::Bool) => {
            let offset = usize::try_from(int(&args[1])?).ok()?;
            let n = usize::try_from(int(&args[2])?).ok()?;
            let range = offset..offset.checked_add(n)?;
            match &args[0] {
                Value::Array(Buffer::Packed(p), 1) => {
                    Some(packed(p.kind, p.data.get(range)?.to_vec()))
                }
                Value::Array(Buffer::Values(xs), 1) => {
                    let items = xs.get(range)?;
                    let scalar = items.iter().all(|x| matches!(x, Value::Lit(_)));
                    scalar.then(|| Value::Array(items.to_vec().into(), 1))
                }
                _ => None,
            }
        }
        ("store" | "store_at", Kind::Bool) => {
            let (v, xs, offset) = if op == "store" { (0, 1, 2) } else { (2, 0, 1) };
            let offset = usize::try_from(int(&args[offset])?).ok()?;
            match &args[v] {
                Value::Array(Buffer::Packed(src), 1) => {
                    let src = Arc::clone(src);
                    let Value::Array(Buffer::Packed(dst), 1) = &mut args[xs] else {
                        return None;
                    };
                    if dst.kind != src.kind || offset.checked_add(src.data.len())? > dst.data.len()
                    {
                        return None;
                    }
                    Packed::words_mut(dst)[offset..offset + src.data.len()]
                        .copy_from_slice(&src.data);
                }
                Value::Array(Buffer::Values(src), 1) => {
                    let src = Arc::clone(src);
                    let Value::Array(Buffer::Values(dst), 1) = &mut args[xs] else {
                        return None;
                    };
                    if offset.checked_add(src.len())? > dst.len() {
                        return None;
                    }
                    Arc::make_mut(dst)[offset..offset + src.len()].clone_from_slice(&src);
                }
                _ => return None,
            }
            Some(std::mem::replace(&mut args[xs], Value::Lit(Literal::Unit)))
        }
        _ => None,
    }
}

/// `F32` lanes: each lane operation computes in `F64` and rounds once,
/// with the canonical NaN, exactly as a scalar `F32` operation.
fn f32_lanes(op: &str, args: &[crate::value::Value]) -> Option<crate::value::Value> {
    use crate::array::Buffer;
    use crate::value::Value;
    use shiki_syntax::{Dtype, Literal};
    fn lanes(v: &Value) -> Option<Vec<f64>> {
        let Value::Array(Buffer::Values(xs), 1) = v else {
            return None;
        };
        xs.iter()
            .map(|x| match x {
                Value::Lit(Literal::Narrow(Dtype::F32, x)) => Some(*x),
                _ => None,
            })
            .collect()
    }
    fn round(x: f64) -> f64 {
        let r = Dtype::F32.round(x);
        if r.is_nan() {
            f64::from_bits(0x7ff8_0000_0000_0000)
        } else {
            r
        }
    }
    let lit = |x: f64| Value::Lit(Literal::Narrow(Dtype::F32, x));
    let array = |xs: Vec<f64>| Value::Array(xs.into_iter().map(lit).collect::<Vec<_>>().into(), 1);
    let g = |op: &str| -> fn(f64, f64) -> f64 {
        match op {
            "add" | "reduce_add" => |x, y| round(x + y),
            "sub" => |x, y| round(x - y),
            "mul" | "reduce_mul" => |x, y| round(x * y),
            _ => |x, y| round(x / y),
        }
    };
    match op {
        "add" | "sub" | "mul" | "div" => {
            let (a, b) = (lanes(&args[0])?, lanes(args.get(1)?)?);
            let g = g(op);
            Some(array(a.iter().zip(&b).map(|(x, y)| g(*x, *y)).collect()))
        }
        "fma" => {
            let (a, b, c) = (lanes(&args[0])?, lanes(args.get(1)?)?, lanes(args.get(2)?)?);
            if a.len() != b.len() || a.len() != c.len() {
                return None;
            }
            Some(array(
                (0..a.len())
                    .map(|i| round(round(a[i] * b[i]) + c[i]))
                    .collect(),
            ))
        }
        "neg" => Some(array(lanes(&args[0])?.iter().map(|x| -x).collect())),
        "reduce_add" | "reduce_mul" => {
            let a = lanes(&args[0])?;
            let (first, rest) = a.split_first()?;
            let g = g(op);
            Some(lit(rest.iter().fold(*first, |acc, x| g(acc, *x))))
        }
        _ => None,
    }
}
