//! Verified Core to ESM (ADR 0271).
use super::*;
use shiki_interpreter::Ty;
use shiki_interpreter::ir::{
    self, IrTy, Literal, Shape, Unsupported, ValueId, core::*, intrinsic::Intrinsic, seq::Write,
};
use std::collections::HashMap;

pub(super) const SYNTHETIC: Span = Span {
    file: 0,
    start: Span::SYNTHETIC,
    end: Span::SYNTHETIC,
};

pub(super) fn generate(
    ast: &Program,
    checked: &Checked<'_>,
    optimize: bool,
    package: bool,
) -> Result<Fallible<Module>, Unsupported> {
    let roots = ast
        .functions
        .iter()
        .filter(|f| {
            !bindings::generic(f)
                && (bindings::public_name(f).is_some() || checked.is_invariant_ctor(f))
        })
        .map(|f| f.name.text.as_str())
        .collect::<Vec<_>>();
    let extensions = ir::Extensions {
        javascript: true,
        ..ir::Extensions::PORTABLE_TESTS
    };
    // ADR 0298 compares raw bodies in source order, as in core_js.shiki.
    let mut program = if std::env::var("SHIKI_OPT_DISABLE").as_deref() == Ok("all") {
        ir::lower_checked_to_core_with(checked, extensions)?
    } else {
        ir::lower_reachable_with(checked, &roots, extensions)?
    };
    // Standalone min/max need the numeric runtime even without a Complex
    // record. Match the same reachable Core operations as the Shiki emitter.
    // The numeric runtime also implements the F64 operations in portable
    // SIMD kernels. Use only the private names installed by normalization.
    let numeric = program.functions.iter().any(|f| {
        if f.signature
            .item
            .name
            .starts_with(shiki_interpreter::simd::KERNEL_PREFIX)
        {
            return true;
        }
        f.blocks.iter().any(|b| {
            b.instructions.iter().any(|i| {
                matches!(i.result.ty, IrTy::F32 | IrTy::Tensor(..))
                    || matches!(&i.result.ty, IrTy::Array(e) if **e == IrTy::F32)
                    || matches!(
                        i.op,
                        Op::Intrinsic(
                            Intrinsic::Js(_) | Intrinsic::F64ToF16 | Intrinsic::F64ToBF16,
                            _
                        )
                    )
                    || matches!(i.op, Op::Intrinsic(op, _) if op.scientific()
                    || matches!(op.name(), "f64.min" | "f64.max" | "value.text"))
            })
        })
    });
    if !package && !numeric && !program.adts.iter().any(|a| a.item.name == "@Complex") {
        check_js_subset(&program)?;
    }
    let verified = if optimize {
        let mut config = ir::opt::OptConfig::from_env().map_err(|_| Unsupported {
            span: Span::default(),
            feature: "invalid SHIKI_OPT_DISABLE",
        })?;
        // JS callers may supply arbitrarily large countdowns to public
        // functions. Their call sites are outside the Core program.
        if ast
            .functions
            .iter()
            .any(|f| f.name.public && f.name.span.file == 0 && !f.params.is_empty() && !f.ghost)
        {
            config = config.disable(ir::opt::OptPass::TailRec);
        }
        ir::opt::verify_native(&mut program, &config)
    } else {
        ir::verify(&program)
    }
    .map_err(|v| Unsupported::unverified(&v))?;
    emit(&verified, ast, checked, package)
}

// Char and String both use JS strings. Reconstruct the display shape from
// closed Core types, delaying field expansion for recursive declarations.
fn debug_shape(t: &IrTy) -> String {
    typed_shape(t, None)
}

// Core uses F64 for half values. Recover the erased widths from the
// argument type and the source fields without expanding recursive ADTs.
fn typed_shape(t: &IrTy, source: Option<&Ty>) -> String {
    match t {
        IrTy::Char => "'c'".into(),
        IrTy::F32 => "'F32'".into(),
        IrTy::F64 => match source {
            Some(Ty::Narrow(w)) => format!("'{w:?}'"),
            _ => "0".into(),
        },
        IrTy::Array(x) | IrTy::Slice(x) => {
            let item = match source {
                Some(Ty::Array(v) | Ty::Slice(v) | Ty::Sized(v, _)) => Some(v.as_ref()),
                _ => None,
            };
            format!("{{i:{}}}", typed_shape(x, item))
        }
        IrTy::Param(id) => format!("p[{}]", id.0),
        IrTy::Adt(id, args) => {
            let parts = args
                .iter()
                .enumerate()
                .map(|(i, arg)| {
                    let part = match source {
                        Some(Ty::Named(_, ts)) => ts.get(i),
                        Some(Ty::Option(t) | Ty::Deque(t) | Ty::BinaryHeap(t)) => Some(t.as_ref()),
                        Some(Ty::Result(x, y) | Ty::Map(x, y)) => {
                            Some(if i == 0 { x.as_ref() } else { y.as_ref() })
                        }
                        _ => None,
                    };
                    typed_shape(arg, part)
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("$debug{}({parts})", id.0)
        }
        _ => "0".into(),
    }
}

fn debug_adt(id: usize, adt: &ir::Adt, checked: &Checked<'_>) -> String {
    let source = Ty::Named(adt.item.name.clone(), vec![]);
    let mut parts = Vec::new();
    let key = match &adt.shape {
        Shape::Record(_) if adt.item.name == shiki_syntax::TUPLE => {
            parts.push("'@tuple':p".into());
            "v"
        }
        Shape::Record(fs) => {
            let fields = checked.display_fields(&source).unwrap_or_default();
            for f in fs {
                let ty = fields
                    .iter()
                    .find(|(name, _)| *name == f.item.name)
                    .map(|(_, t)| t);
                parts.push(format!(
                    "[{}]:{}",
                    quote_field(&f.item.name),
                    typed_shape(&f.ty, ty)
                ));
            }
            "f"
        }
        Shape::Enum(vs) => {
            let variants = checked.display_variants(&source).unwrap_or_default();
            for (name, fs) in vs {
                let types = variants.iter().find(|(key, _)| *key == name.name);
                let tag = quote(name.name.rsplit("::").next().unwrap());
                let args = fs
                    .iter()
                    .enumerate()
                    .map(|(i, f)| typed_shape(&f.ty, types.and_then(|(_, ts)| ts.get(i))))
                    .collect::<Vec<_>>()
                    .join(",");
                parts.push(format!("[{tag}]:[{args}]"));
            }
            "v"
        }
    };
    format!(
        "function $debug{id}(...p){{return {{get {key}(){{return {{{}}}}}}}}}",
        parts.join(",")
    )
}

const HANDLERS: &str = "function $handle(ctx, op, span, body, handler) {\n  if (ctx.depth >= CALL_LIMIT && !body.name) fail(span, \"SHK-R005\", \"call depth limit exceeded\");\n  const state = ctx.task ?? ctx;\n  const prev = state.$handlers ?? null;\n  state.$handlers = { op, active: true, handler, next: prev };\n  try { return body(ctx); } finally { state.$handlers = prev; }\n}\nfunction $perform(ctx, op, name, span, ...args) {\n  const state = ctx.task ?? ctx;\n  for (let cur = state.$handlers ?? null; cur !== null; cur = cur.next) {\n    if (cur.op === op && cur.active) {\n      if (ctx.depth >= CALL_LIMIT && !cur.handler.name) fail(span, \"SHK-R005\", \"call depth limit exceeded\");\n      cur.active = false;\n      try { return cur.handler(ctx, ...args); } finally { cur.active = true; }\n    }\n  }\n  fail(span, \"SHK-E001\", \"unhandled operation \" + name);\n}";

// Effect groups (ADR 0398), as `GROUPS` of `compiler/core_js.shiki`.
const GROUPS: &str = "function $handleGroup(ctx, first, span, body, ...clauses) {\n  if (ctx.depth >= CALL_LIMIT && !body.name) fail(span, \"SHK-R005\", \"call depth limit exceeded\");\n  const state = ctx.task ?? ctx;\n  const prev = state.$handlers ?? null;\n  state.$handlers = { op: first, active: true, clauses, next: prev };\n  try { return body(ctx); } finally { state.$handlers = prev; }\n}\nfunction $performGroup(ctx, first, op, name, span, ...args) {\n  const state = ctx.task ?? ctx;\n  for (let cur = state.$handlers ?? null; cur !== null; cur = cur.next) {\n    if (cur.op === first && cur.active) {\n      const index = op - first;\n      if (!(index >= 0 && index < cur.clauses.length)) break;\n      const clause = cur.clauses[index];\n      if (ctx.depth >= CALL_LIMIT && !clause.name) fail(span, \"SHK-R005\", \"call depth limit exceeded\");\n      cur.active = false;\n      try { return clause(ctx, ...args); } finally { cur.active = true; }\n    }\n  }\n  fail(span, \"SHK-E001\", \"unhandled operation \" + name);\n}";

fn has_user_effects(p: &ir::Program<Function>) -> bool {
    p.functions.iter().any(|f| {
        f.blocks.iter().any(|b| {
            b.instructions.iter().any(|i| match i.op {
                Op::Handle(..) | Op::HandleGroup(..) => true,
                Op::Perform(id, _) => p.operations[id.0].signature.is_some(),
                _ => false,
            })
        })
    })
}

/// `package` selects smaller runtime functions for `Int`. The generic
/// `binary` reaches most of the runtime. A single-file module has the text of
/// `compiler/core_js.shiki`.
pub(super) fn emit(
    verified: &ir::Verified<'_>,
    ast: &Program,
    checked: &Checked<'_>,
    package: bool,
) -> Result<Fallible<Module>, Unsupported> {
    let p = verified.program();
    let mut m = Module::new();
    m.prelude_iterators = p
        .adts
        .iter()
        .any(|adt| adt.item.name == "std::wasmgc_prelude::WgIter");
    let ops = p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i.op {
            Op::Intrinsic(op, _) => Some(op),
            _ => None,
        });
    let tracked = ops
        .clone()
        .any(|op| op.name().starts_with("ad.") && op.name() != "ad.stop_gradient");
    if ops.clone().any(|op| match op {
        Intrinsic::Js(id) => p.operations[id.0].item.name.starts_with("$js.codec."),
        _ => false,
    }) {
        let mut missing = false;
        let shapes = checked.codec_named_javascript(&mut |name| reference(p, name, &mut missing));
        if missing {
            return Err(Unsupported {
                span: Span::default(),
                feature: "named codec callback",
            });
        }
        m.library
            .push_str("function codecNamedShape(name) {\n  switch (name) {\n");
        for (name, shape) in shapes {
            m.library
                .push_str(&format!("    case {}: return {shape};\n", quote(&name)));
        }
        m.library.push_str("  }\n}\n");
    }
    // A single helper shared by all frames. Preserve the original stack
    // even when a cleanup subsequently calls another function.
    for line in include_str!("core_trace.mjs").lines() {
        m.line(
            Span {
                start: Span::SYNTHETIC,
                end: Span::SYNTHETIC,
                file: 0,
            },
            line,
        );
    }
    if has_user_effects(p) {
        let groups = if p.groups.is_empty() { "" } else { GROUPS };
        for line in HANDLERS.lines().chain(groups.lines()) {
            m.line(
                Span {
                    start: Span::SYNTHETIC,
                    end: Span::SYNTHETIC,
                    file: 0,
                },
                line,
            );
        }
    }
    for (id, adt) in p.adts.iter().enumerate() {
        m.line(SYNTHETIC, debug_adt(id, adt, checked));
    }
    // Keep synchronous exports synchronous. A scoped task instead calls a
    // cooperative copy of each looping helper and its direct callers.
    let mut mirrors = vec![false; p.functions.len()];
    if p.operations
        .iter()
        .any(|op| op.item.name.starts_with("$js.job."))
    {
        for (id, f) in p.functions.iter().enumerate() {
            mirrors[id] = f
                .blocks
                .iter()
                .enumerate()
                .any(|(i, b)| ir::seq::successors(b).iter().any(|n| n.0 <= i));
        }
        loop {
            let mut changed = false;
            for (id, f) in p.functions.iter().enumerate() {
                if !mirrors[id] && f.blocks.iter().flat_map(|b| &b.instructions).any(|i|
                    matches!(i.op, Op::Call { target: Callee::Direct(t), .. } if mirrors[t.0])) {
                    mirrors[id] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
    for (id, f) in p.functions.iter().enumerate() {
        if f.declaration.is_some() {
            continue;
        }
        let types = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
            })
            .map(|d| (d.id, &d.ty))
            .collect();
        let mut emitter = Emitter {
            scoped: mirrors[id],
            mirrors: &mirrors,
            cooperative: false,
            checked,
            tracked,
            p,
            f,
            types,
            arrays: ir::seq::array_writes(f),
            package,
        };
        let generator = ast
            .functions
            .iter()
            .any(|a| a.generator && a.name.span == f.signature.item.span);
        emitter.function(&mut m, id, generator)?;
        if mirrors[id] && !generator && !emitter.asynchronous(&f.signature.effects) {
            emitter.cooperative = true;
            emitter.function(&mut m, id, false)?;
            m.line(f.signature.item.span, format!("$f{id}.$task=$a{id};"));
        }
    }
    for f in &ast.functions {
        let Some(name) = bindings::public_name(f) else {
            continue;
        };
        if name != "main" && bindings::generic(f) {
            continue;
        }
        let unsupported = Unsupported {
            span: f.name.span,
            feature: "JavaScript export",
        };
        let id = p
            .functions
            .iter()
            .position(|g| {
                (g.signature.item.name == f.name.text
                    || g.signature.item.name == format!("@::{name}"))
                    && g.signature.item.span.file == f.name.span.file
                    && g.declaration.is_none()
                    && g.instance.is_none()
                    && g.lifted.is_none()
            })
            .ok_or_else(|| unsupported.clone())?;
        if let Err(d) = bindings::export(&mut m, checked, f, Some(&format!("$f{id}")), name, ast) {
            return Ok(Err(d));
        }
    }
    for (path, span) in std::mem::take(&mut m.binding_ctors) {
        let ctor = format!("{path}@try_from");
        let id = p
            .functions
            .iter()
            .position(|g| g.signature.item.name == ctor && g.declaration.is_none())
            .ok_or(Unsupported {
                span,
                feature: "boundary constructor",
            })?;
        m.line(
            span,
            format!("bindingTypes.get({}).ctor = $f{id};", quote(&path)),
        );
    }
    Ok(Ok(m))
}
fn reference(p: &ir::Program<Function>, name: &str, missing: &mut bool) -> String {
    p.functions
        .iter()
        .position(|f| f.signature.item.name == name)
        .map_or_else(
            || {
                *missing = true;
                String::new()
            },
            |i| format!("$f{i}"),
        )
}

struct Emitter<'a> {
    scoped: bool,
    mirrors: &'a [bool],
    cooperative: bool,
    checked: &'a Checked<'a>,
    tracked: bool,
    p: &'a ir::Program<Function>,
    f: &'a Function,
    types: HashMap<ValueId, &'a IrTy>,
    arrays: ir::seq::ArrayWrites,
    package: bool,
}
fn v(id: ValueId) -> String {
    format!("r[{}]", id.0)
}
fn list(ids: &[ValueId]) -> String {
    ids.iter().copied().map(v).collect::<Vec<_>>().join(",")
}
/// Assign every target at once (#1143). A target that another move still reads
/// waits for it. Only a cycle has to save one register.
fn parallel_moves(mut moves: Vec<(ValueId, Option<ValueId>, String)>) -> String {
    moves.retain(|(to, from, part)| Some(*to) != *from || !part.is_empty());
    let mut code = String::new();
    let mut saved = false;
    while !moves.is_empty() {
        let free = (0..moves.len()).find(|&k| {
            let mut others = moves.iter().enumerate().filter(|(j, _)| *j != k);
            others.all(|(_, x)| x.1 != Some(moves[k].0))
        });
        let at = free.unwrap_or_else(|| {
            let held = moves[0].0;
            code += &format!("$t={};", v(held));
            saved = true;
            for x in moves.iter_mut().filter(|x| x.1 == Some(held)) {
                x.1 = None;
            }
            0
        });
        let (to, from, part) = moves.remove(at);
        let from = from.map_or_else(|| "$t".into(), v);
        code += &format!("{}={from}{part};", v(to));
    }
    if saved {
        format!("{{let $t;{code}}}")
    } else {
        code
    }
}
impl Emitter<'_> {
    fn asynchronous(&self, row: &ir::Effects) -> bool {
        row.operations
            .iter()
            .any(|op| self.p.operations[op.0].item.name == "Async")
    }
    fn function(&self, m: &mut Module, id: usize, generator: bool) -> Result<(), Unsupported> {
        let item = &self.f.signature.item;
        let s = item.span;
        let name = quote(&shiki_interpreter::display_name(&item.name));
        let prefix = if self.cooperative {
            "async function $a"
        } else if self.asynchronous(&self.f.signature.effects) {
            "async function $f"
        } else {
            "function $f"
        };
        m.line(s, format!("{prefix}{id}(parent,...args) {{"));
        let mut eager = false;
        if generator {
            m.line(
                SYNTHETIC,
                "let entry=0; function* iterate(parent) { const close={};",
            );
        }
        m.line(
            SYNTHETIC,
            "let ctx, pc=0, handler, pending, trapped=false; const r=[];",
        );
        if generator {
            m.line(SYNTHETIC, "pc=entry;");
        }
        // An array may outlive this activation, so its tag must not lead to `r`.
        if self.arrays.writes.values().any(|w| *w == Write::Tracked) {
            m.line(SYNTHETIC, "const frame={};");
        }
        if matches!(
            item.name.as_str(),
            "std::bench::black_box" | "std.bench::black_box"
        ) {
            m.line(SYNTHETIC, "benchSink.set(benchSink, args[0]);");
        }
        let params = self.f.blocks[0].params.iter().enumerate();
        let entry: String = params
            .map(|(k, d)| format!("{}=args[{k}];", v(d.id)))
            .collect();
        if !entry.is_empty() {
            m.line(SYNTHETIC, entry);
        }
        let internal = if self.p.modules[self.f.signature.module.0].name == ir::prelude::PATH {
            ",true"
        } else {
            ""
        };
        m.line(SYNTHETIC, "for (;;) { try {");
        m.line(
            SYNTHETIC,
            format!(
                "if (!ctx) {{ ctx=enter(parent,{}{internal}); ctx.name={name}; }}",
                site(s)
            ),
        );
        m.line(SYNTHETIC, "switch (pc) {");
        // An unused SSA register can keep a whole chain of otherwise
        // unreachable channels alive. Clear stale owners at loop headers,
        // retaining all values needed on either ordinary or cleanup edges.
        let mut headers = vec![false; self.f.blocks.len()];
        if self.asynchronous(&self.f.signature.effects)
            && self
                .p
                .operations
                .iter()
                .any(|o| o.item.name.starts_with("$js.job.Channel."))
        {
            for (i, b) in self.f.blocks.iter().enumerate() {
                for next in ir::seq::successors(b) {
                    if next.0 <= i {
                        headers[next.0] = true;
                    }
                }
            }
        }
        let live = headers
            .contains(&true)
            .then(|| ir::seq::live_in(self.f, |_| true));
        for (n, b) in self.f.blocks.iter().enumerate() {
            let handler = b.unwind.map_or(-1, |h| h.0 as isize);
            m.line(SYNTHETIC, format!("case {n}: handler={handler};"));
            if headers[n]
                && let Some(live) = &live
            {
                let mut names = self
                    .types
                    .iter()
                    .filter(|(id, ty)| {
                        !live[n].contains(id)
                            && !b.params.iter().any(|d| d.id == **id)
                            && matches!(
                                ty,
                                IrTy::Adt(..)
                                    | IrTy::Array(_)
                                    | IrTy::Environment(_)
                                    | IrTy::Function(..)
                                    | IrTy::Dyn(..)
                            )
                    })
                    .map(|(&id, _)| v(id))
                    .collect::<Vec<_>>();
                names.sort();
                if !names.is_empty() {
                    m.line(SYNTHETIC, format!("{}=undefined;", names.join("=")));
                }
            }
            for d in b
                .params
                .iter()
                .filter(|d| self.arrays.aliases.contains(&d.id))
            {
                m.line(SYNTHETIC, format!("disown({});", v(d.id)));
            }
            for i in &b.instructions {
                let span = i.result.span;
                match &i.op {
                    Op::Intrinsic(Intrinsic::Js(op), _)
                        if generator
                            && self.p.operations[op.0].item.name == "$js.generator.start" =>
                    {
                        // Preconditions see the original arguments at construction.
                        // Each traversal starts with fresh registers at the body.
                        eager = true;
                        m.line(
                            SYNTHETIC,
                            format!("return leave(parent); case -1: handler={handler};"),
                        );
                        continue;
                    }
                    Op::Call { target, .. } => {
                        m.line(span, format!("ctx.call={};", site(span)));
                        // Indirect calls check depth before entering the closure.
                        if matches!(target, Callee::Closure(_)) {
                            m.line(span,"if (ctx.depth>=CALL_LIMIT) fail(ctx.cursorSite??ctx.call,'SHK-R005','call depth limit exceeded');");
                        }
                    }
                    // Runtime adapters can re-enter a Core frame through a callback.
                    Op::Intrinsic(Intrinsic::Js(op), args)
                        if self.p.operations[op.0].item.name == "$js.await"
                            || args
                                .iter()
                                .any(|x| matches!(self.types[x], IrTy::Function(..))) =>
                    {
                        m.line(span, format!("ctx.call={};", site(span)));
                    }
                    Op::Intrinsic(op, _)
                        if op.name().starts_with("ad.") && op.name() != "ad.stop_gradient" =>
                    {
                        m.line(span, format!("ctx.call={};", site(span)));
                    }
                    Op::Handle(..) | Op::HandleGroup(..) => {
                        m.line(span, format!("ctx.call={};", site(span)));
                    }
                    Op::Perform(id, _) if self.p.operations[id.0].signature.is_some() => {
                        m.line(span, format!("ctx.call={};", site(span)));
                    }
                    _ => {}
                }
                for x in self.arrays.shared.get(&i.result.id).into_iter().flatten() {
                    m.line(span, format!("disown({});", v(*x)));
                }
                m.line(span, format!("{}={};", v(i.result.id), self.expr(i)?));
                if self.arrays.aliases.contains(&i.result.id) {
                    m.line(span, format!("disown({});", v(i.result.id)));
                }
            }
            let t = b.terminator.as_ref().unwrap();
            let s = t.span;
            for x in self.arrays.forks.get(&n).into_iter().flatten() {
                m.line(s, format!("disown({});", v(*x)));
            }
            match &t.kind {
                Exit::Return(x) => {
                    if matches!(
                        item.name.strip_prefix(ir::prelude::PATH),
                        Some("::map_keys" | "::map_values")
                    ) {
                        m.line(s, format!("{}[depth]=args[0][depth];", v(*x)));
                    }
                    m.line(s, format!("return leave(parent,{});", v(*x)));
                }
                Exit::Jump(e) => self.edge(m, s, e, None),
                Exit::Branch {
                    condition,
                    then_,
                    else_,
                } => {
                    m.line(s, format!("if ({}) {{", v(*condition)));
                    self.edge(m, s, then_, None);
                    m.line(s, "}");
                    self.edge(m, s, else_, None);
                }
                Exit::Switch {
                    value,
                    cases,
                    default,
                } => {
                    // Every arm continues the dispatch loop.
                    let table = cases.len() >= 3;
                    if table {
                        m.line(s, format!("switch ({}.tag) {{", v(*value)));
                    }
                    for case in cases {
                        let tag = self.tag(self.types[value], case.variant);
                        m.line(
                            s,
                            if table {
                                format!("case {tag}: {{")
                            } else {
                                format!("if ({}.tag==={tag}) {{", v(*value))
                            },
                        );
                        self.edge(m, s, &case.edge, Some(*value));
                        m.line(s, "}");
                    }
                    if table {
                        m.line(s, "}");
                    }
                    if let Some(e) = default {
                        self.edge(m, s, e, None)
                    } else {
                        m.line(s, "throw Error('unreachable switch');")
                    }
                }
                Exit::Trap { code, message } => m.line(
                    s,
                    format!("fail({},{},{});", site(s), quote(code), quote(message)),
                ),
                Exit::Unreachable => m.line(s, "throw Error('unreachable');"),
                Exit::Resume => m.line(s, "throw pending;"),
                // Core JS takes unoptimized Core, which has no tail edge (ADR 0281).
                Exit::TailJump(_) => {
                    return Err(Unsupported {
                        span: s,
                        feature: "tail jump",
                    });
                }
            }
        }
        m.line(SYNTHETIC, "} } catch (e) {");
        if generator {
            // Generator.return() normally skips catch. A suspended yield
            // converts it to a private unwind, replaced by any real trap.
            m.line(SYNTHETIC, "if(e===close) { if(!(handler>=0)) return leave(parent); pending=e; pc=handler; continue; }");
        }
        m.line(
            SYNTHETIC,
            format!("if (!trapped) {{ pending=$trap(e,parent,{name}); trapped=true; }}"),
        );
        m.line(
            SYNTHETIC,
            "if (!(handler>=0)) { if (ctx) leave(parent); throw pending; }",
        );
        if self.mirrors[id] || self.asynchronous(&self.f.signature.effects) {
            m.line(SYNTHETIC, "if (e?.code==='SHK-R009') ctx=cleaning(ctx);");
        }
        m.line(SYNTHETIC, "pc=handler;");
        m.line(SYNTHETIC, "} } }");
        if generator {
            if eager {
                m.line(SYNTHETIC, "iterate(parent).next(); entry=-1;");
            }
            m.line(
                SYNTHETIC,
                format!("return aggregate({{iterate}},args,{}); }}", site(s)),
            );
        }
        Ok(())
    }
    /// The first parameters take the fields of the enum `payload`.
    fn copy(&self, m: &mut Module, s: Span, n: usize, payload: Option<ValueId>, args: &[ValueId]) {
        let params = &self.f.blocks[n].params;
        let skip = params.len() - args.len();
        let moves = params.iter().enumerate().map(|(k, d)| {
            if k < skip {
                (d.id, payload, format!(".fields[{k}]"))
            } else {
                (d.id, Some(args[k - skip]), String::new())
            }
        });
        let code = parallel_moves(moves.collect());
        if !code.is_empty() {
            m.line(s, code);
        }
    }
    fn edge(&self, m: &mut Module, s: Span, e: &Edge, payload: Option<ValueId>) {
        if self.cooperative || self.asynchronous(&self.f.signature.effects) {
            m.line(
                s,
                format!(
                    "if (ctx.scope && {1}<=pc && loopTick(ctx,{0})) await pause(ctx,{0});",
                    site(s),
                    e.target.0
                ),
            );
        } else if self.scoped {
            // A synchronous callback can run inside a scoped task.
            m.line(
                s,
                format!(
                    "if (ctx.scope && {}<=pc) tick(ctx,{});",
                    e.target.0,
                    site(s)
                ),
            );
        }
        self.copy(m, s, e.target.0, payload, &e.args);
        m.line(s, format!("pc={}; continue;", e.target.0));
    }
    fn adt(&self, t: &IrTy) -> &ir::Adt {
        let IrTy::Adt(id, _) = t else {
            unreachable!("verified ADT")
        };
        &self.p.adts[id.0]
    }
    fn tag(&self, t: &IrTy, id: ir::VariantId) -> String {
        let Shape::Enum(tags) = &self.adt(t).shape else {
            unreachable!("verified enum")
        };
        quote(&tags[id.0].0.name)
    }
    fn field(&self, t: &IrTy, id: ir::FieldId) -> String {
        let Shape::Record(fields) = &self.adt(t).shape else {
            unreachable!("verified record")
        };
        quote_field(&fields[id.0].item.name)
    }
    fn adapter(
        &self,
        name: &str,
        location: Span,
        args: &[ValueId],
        span: Span,
    ) -> Result<String, Unsupported> {
        let s = site(span);
        let a = list(args);
        let unsupported = || Unsupported {
            span,
            feature: match name.strip_prefix("job.").unwrap_or(name) {
                "Tcp.exchange" => "Tcp.exchange",
                "Fs.create_temp_dir" => "Fs.create_temp_dir",
                "Eis.impedance" => "Eis.impedance",
                "Cnn.batch" => "Cnn.batch",
                _ => "JS runtime adapter",
            },
        };
        match name {
            "format" => {
                let (widths, args) = args.split_first().ok_or_else(unsupported)?;
                let values = args
                    .iter()
                    .map(|&x| {
                        let shape = debug_shape(self.types[&x]);
                        if shape == "0" {
                            v(x)
                        } else {
                            format!("{{shaped:{},shape:{shape}}}", v(x))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                return Ok(format!("formatValues([{values}],{s},{})", v(*widths)));
            }
            "display.F16" | "display.BF16" => {
                return Ok(format!("display({a},{})", quote(&name[8..])));
            }
            "display.typed" => {
                let shape = typed_shape(self.types[&args[0]], self.checked.type_at(location));
                return Ok(format!("display({a},{shape})"));
            }
            "display" => {
                return Ok(format!(
                    "display({a},{})",
                    debug_shape(self.types[&args[0]])
                ));
            }
            "hash" => return Ok(format!("hashValue({a})")),
            "eq" => return Ok(format!("equal({a})")),
            "ne" => return Ok(format!("!equal({a})")),
            "window" | "window32" => {
                let width = if name == "window32" {
                    "'F32'"
                } else {
                    "undefined"
                };
                return Ok(format!(
                    "coreSpectrum({},'window',{},{width},{s})",
                    v(args[0]),
                    v(args[1])
                ));
            }
            "fft" | "ifft" | "rfft" => {
                return Ok(format!(
                    "coreSpectrum({a},{},undefined,undefined,{s})",
                    quote(name)
                ));
            }
            "coordinates" => return Ok(format!("coreCoordinates({a},{s})")),
            "Array.filled" => return Ok(format!("arrayFilled({a},{s})")),
            "generator.end" => return Ok("undefined".into()),
            "generator.yield" => return Ok(format!("yield* coreYield({a},close)")),
            "cursor.open" => {
                return Ok(format!(
                    "iterable({a},{{...ctx,cursorSite:{s}}},{s})[Symbol.iterator]()"
                ));
            }
            "cursor.pull" => return Ok(format!("corePull({a},{s})")),
            "cursor.drop" => return Ok(format!("void {a}.return?.()")),
            _ => {}
        }
        if let Some(tag) = name.strip_prefix("constructor.") {
            return Ok(format!("((_,...xs)=>variant({},xs,{s}))", quote(tag)));
        }
        if let Some(method) = name.strip_prefix("sized.") {
            let bits = if matches!(self.types[&args[0]], IrTy::Array(x) if **x==IrTy::Int) {
                -64
            } else {
                0
            };
            return Ok(format!(
                "sizedMethod({},{},[{}],{bits},{s})",
                v(args[0]),
                quote(method),
                list(&args[1..])
            ));
        }
        if name == "await" {
            return Ok(format!("await runJob(ctx,{a},{s})"));
        }
        if name == "console" {
            return Ok(format!("withConsole(ctx,{s},{a})"));
        }
        if let Some(op) = name.strip_prefix("job.") {
            let s = site(location);
            let first = || v(args[0]);
            let rest = || list(&args[1..]);
            let job = match op {
                "call" => format!("[{},[{}]]", first(), rest()),
                "effect" => format!("[coreHandle,[Number({}),{s},{}]]", first(), rest()),
                "Console.capture" | "Console.handle" => format!("[withConsoleAsync,[{s},{a}]]"),
                "Task.join" | "Task.select" => {
                    format!("[join,[[{a}],{s},{}]]", op == "Task.select")
                }
                "Task.zip" => format!("[zip,[[{a}],{s}]]"),
                "Task.timeout" => format!("[timeout,[{a},{s}]]"),
                "Task.workers" => format!("[coreWorkers,[{a},{s}]]"),
                "Task.all" => format!(
                    "[taskAll,[{},{},((f)=>x=>[f,[x]])({}),{s}]]",
                    first(),
                    v(args[1]),
                    v(args[2])
                ),
                "Semaphore.with" | "Mutex.with"
                    if matches!(self.types[&args[1]], IrTy::Function(..)) =>
                {
                    format!("[updateCell,[{a},0,{s}]]")
                }
                "Semaphore.with" | "Mutex.with" => format!("[guarded,[{a},{s}]]"),
                op if let Some(ops) = shiki_interpreter::host_operations(op) => {
                    let pairs = ops
                        .iter()
                        .zip(&args[1..])
                        .map(|(op, arg)| format!("[{},{}]", quote(op), v(*arg)))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("[handleHost,[{s},{},[{pairs}]]]", first())
                }
                op if op.starts_with("Channel.")
                    || op.starts_with("Watch.")
                    || op.starts_with("Broadcast.")
                    || op.starts_with("Mutex.")
                    || op.starts_with("Atomic.")
                    || op == "Semaphore.new" =>
                {
                    let helper = if op.starts_with("Channel.")
                        || op.starts_with("Watch.")
                        || op.starts_with("Broadcast.")
                    {
                        "channelTask"
                    } else {
                        "lockTask"
                    };
                    let item = match op {
                        "Channel.send" | "Channel.try_send" | "Watch.send" | "Broadcast.send" => {
                            args.get(1)
                        }
                        "Mutex.new" | "Watch.new" => args.first(),
                        _ => None,
                    };
                    let shape = item.map_or_else(|| "0".into(), |x| debug_shape(self.types[x]));
                    format!("[{helper}.bind(null,{},{s},{shape}),[{a}]]", quote(op))
                }
                "Db.query" | "Db.query_in" | "Db.execute" | "Db.execute_in" | "Db.begin"
                | "Db.commit" | "Db.rollback" => {
                    let shape = self
                        .checked
                        .codec_javascript(location, &mut |_| "undefined".into())
                        .unwrap_or_else(|| "null".into());
                    format!("[dbTask.bind(null,{},{shape},{s}),[{a}]]", quote(op))
                }
                "Fs.read_text"
                | "Fs.read_bytes"
                | "Fs.exists"
                | "Fs.list"
                | "Fs.create_dir"
                | "Fs.write_text"
                | "Fs.write_bytes"
                | "Fs.replace_text"
                | "Fs.replace_bytes"
                | "Http.get"
                | "Http.request"
                | "Random.bytes"
                | "Uuid.v4"
                | "Env.get"
                | "Env.list"
                | "Clock.now_millis"
                | "Clock.monotonic_nanos"
                | "Task.sleep"
                | "Cli.args"
                | "Cli.read_line"
                | "Cli.stderr"
                | "Cli.is_terminal"
                | "Cli.exit" => format!("[hostTask.bind(null,{},{s}),[{a}]]", quote(op)),
                _ => return Err(unsupported()),
            };
            return Ok(job);
        }
        if let Some(names) = name.strip_prefix("update.") {
            let (base, values) = args.split_last().ok_or_else(unsupported)?;
            let fields = names
                .split('.')
                .zip(values)
                .map(|(field, x)| format!("[{}]:{}", quote_field(field), v(*x)))
                .collect::<Vec<_>>()
                .join(",");
            let base = v(*base);
            return Ok(format!(
                "record({base}.name,{{...{base}.fields,{fields}}},{s})"
            ));
        }
        if let Some(op) = name
            .strip_prefix("exact.")
            .or_else(|| name.strip_prefix("tuple."))
            && let [x, y] = args
        {
            return Ok(format!("binary({},{},{},0,{s})", v(*x), quote(op), v(*y)));
        }
        if let Some(ty) = name.strip_prefix("parse.") {
            return Ok(format!("staticCall(ctx,{s},{},'@parse',{a})", quote(ty)));
        }
        if let Some((suffix, op)) = name.strip_prefix("fixed.").and_then(|x| x.split_once('.')) {
            let bits = match suffix {
                "u8" => 8,
                "u16" => 16,
                "u32" => 32,
                "i8" => -8,
                "i16" => -16,
                "i32" => -32,
                "i64" => -64,
                _ => return Err(unsupported()),
            };
            return Ok(match args {
                [x, y] if op.starts_with("checked_") => {
                    format!("method(ctx,{},{},[{}],{bits},{s})", v(*x), quote(op), v(*y))
                }
                [x] if op == "neg" => format!("negate({},{bits},{s})", v(*x)),
                [x, y] => format!("binary({},{},{},{bits},{s})", v(*x), quote(op), v(*y)),
                _ => return Err(unsupported()),
            });
        }
        if let Some(op) = name.strip_prefix("method.") {
            return Ok(format!(
                "method(ctx,{},{},[{}],0,{s})",
                v(args[0]),
                quote(op),
                list(&args[1..])
            ));
        }
        if let Some(field) = name.strip_prefix("column.") {
            return Ok(format!("soaColumn({a},{})", quote_field(field)));
        }
        if name == "index" {
            return Ok(format!("at({a},{s})"));
        }
        if name.starts_with("Soa.") {
            return Ok(format!("soaConstruct({},[{a}][0],{s})", quote(name)));
        }
        if let Some((owner, variants)) = self.checked.enum_layout(location) {
            let layout = format!(
                "{},[{}]",
                quote(owner),
                variants
                    .iter()
                    .map(|x| quote(x))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            return Ok(match name {
                "EnumSet.empty" => format!("enumSet({layout},0n,{s})"),
                "EnumSet.all" => format!("enumSetAll({layout},{s})"),
                "EnumSet.single" => format!("enumSetSingle({layout},{a},{s})"),
                "EnumSet.from_array" => format!("enumSetFromArray({layout},{a},{s})"),
                "EnumMap.filled" => format!("enumMapFilled({layout},{a},{s})"),
                "EnumMap.from_fn" => format!("enumMapFromFn(ctx,{layout},{a},{s})"),
                "EnumMap" => {
                    let mut ordered = args.to_vec();
                    for (&slot, arg) in self
                        .checked
                        .enum_map_slots(location)
                        .ok_or_else(unsupported)?
                        .iter()
                        .zip(args)
                    {
                        ordered[slot] = *arg;
                    }
                    format!("enumMap({layout},[{}],{s})", list(&ordered))
                }
                _ => return Err(unsupported()),
            });
        }
        if let Some(op) = name.strip_prefix("codec.") {
            let mut missing = false;
            let shape = self
                .checked
                .codec_javascript(location, &mut |name| reference(self.p, name, &mut missing))
                .ok_or_else(unsupported)?;
            if missing || shape.contains("{trait:") {
                return Err(unsupported());
            }
            return Ok(format!("dataCodec(ctx,{shape},{},[{a}],{s})", quote(op)));
        }
        let helper = match name.split_once('.').ok_or_else(unsupported)? {
            ("Ai", "quantize_i8" | "logits" | "logits_i8") => "localInference",
            ("Random", _) => "randomOp",
            ("Regex", _) => "regexOp",
            ("Calendar", _) => "calendarOp",
            ("Digest" | "Hash" | "Uuid", _) => "digestOp",
            ("Crypto", _) => "cryptoOp",
            ("Compress", op) if !op.starts_with("zstd") => "compressOp",
            ("Linear", op) if op.starts_with("sparse_") || op == "mean_zero_direct" => "sparseOp",
            ("Linear", _) => "linearOp",
            ("BigInt" | "BigFloat" | "Rational" | "Decimal" | "Interval", _) => "exactOp",
            ("Json", "parse_value") => return Ok(format!("serdeParseJson({a},{s})")),
            ("Bytes", "normalize" | "is_normalized") => "normalizeText",
            ("SciFormat", "parquet_decode" | "parquet_encode") => "parquetOp",
            (owner @ ("Compress" | "Raster" | "Safetensors" | "SciFormat"), op) => {
                let helper = match (owner, op) {
                    ("Compress", _) => "zstdOp",
                    ("Raster", "decode" | "png" | "jpeg") => "rasterOp",
                    ("Raster", _) => "pixelOp",
                    ("Safetensors", _) => "safetensorsOp",
                    (_, op) if op.starts_with("hdf5_") => "hdf5Op",
                    _ => "scienceOp",
                };
                let result = if helper == "pixelOp" {
                    "(iiy)"
                } else {
                    include_str!("../wasmgc/compute.mjs")
                        .lines()
                        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
                        .and_then(|types| types.split_once(' '))
                        .ok_or_else(unsupported)?
                        .1
                };
                return Ok(format!(
                    "sharedOp({helper},{},{},[{a}],{s})",
                    quote(name),
                    quote(result)
                ));
            }
            ("Bytes", op) => {
                let fun = if op.starts_with("f32_") || op.starts_with("f64_") {
                    "floatBytes"
                } else {
                    "byteMethod"
                };
                return Ok(format!("{fun}({},{a},{s})", quote(name)));
            }
            _ => return Err(unsupported()),
        };
        Ok(format!("{helper}({},[{a}],{s})", quote(name)))
    }

    fn expr(&self, i: &Instruction) -> Result<String, Unsupported> {
        let span = i.result.span;
        let s = site(span);
        let t = &i.result.ty;
        let binary = |a, op: &str, b| {
            if self.package && *self.types[&a] != IrTy::Int && matches!(op, "==" | "!=") {
                let not = if op == "!=" { "!" } else { "" };
                return format!("{not}same({},{},{s})", v(a), v(b));
            }
            if !self.package || *self.types[&a] != IrTy::Int {
                return format!("binary({},'{}',{},-64,{s})", v(a), op, v(b));
            }
            // An Int is always a BigInt here.
            match op {
                "==" | "!=" => format!("{}{op}={}", v(a), v(b)),
                "<" | "<=" | ">" | ">=" => format!("{}{op}{}", v(a), v(b)),
                _ => format!("checkedInt({},'{}',{},-64,{s})", v(a), op, v(b)),
            }
        };
        Ok(match &i.op {
            Op::Intrinsic(Intrinsic::Js(id), args) => {
                let item = &self.p.operations[id.0].item;
                let name = &item.name[4..];
                if let Some(op) = name.strip_prefix("complex_quantity.") {
                    let unit = match t {
                        IrTy::Adt(_, parts) if parts.len() == 1 => {
                            quote(&self.adt(&parts[0]).item.name)
                        }
                        IrTy::Adt(..) => quote(&self.adt(t).item.name),
                        _ => "undefined".into(),
                    };
                    format!(
                        "coreComplexQuantity({},[{a}],{unit},{s})",
                        quote(op),
                        a = list(args)
                    )
                } else if let Some(op @ ("sum" | "product")) = name.strip_prefix("method.") {
                    let bits = if *t == IrTy::Int { -64 } else { 0 };
                    let dtype = if *t == IrTy::F32 { "F32" } else { "F64" };
                    format!(
                        "reduceNumbers(ctx,{},'{op}',{bits},'{dtype}',{s})",
                        v(args[0])
                    )
                } else {
                    self.adapter(name, item.span, args, span)?
                }
            }
            Op::Intrinsic(op, args) if op.name() == "ad.stop_gradient" => {
                format!("method(ctx,{},'stop_gradient',[],0,{s})", v(args[0]))
            }
            Op::Intrinsic(op, args) if let Some(name) = op.name().strip_prefix("ad.") => format!(
                "differentiate(ctx,{},{},[{}],{s})",
                v(args[0]),
                quote(name),
                list(&args[1..])
            ),
            Op::Intrinsic(op, args) if self.tracked && op.name().starts_with("f64.") => {
                format!("numericOp(ctx,{},[{}],{s})", quote(op.name()), list(args))
            }
            Op::Intrinsic(op, args)
                if op.name().starts_with("Random.") || op.name().starts_with("Ai.") =>
            {
                self.adapter(op.name(), span, args, span)?
            }
            Op::Literal(Literal::Char(c)) => format!("String.fromCodePoint({})", u32::from(*c)),
            Op::Intrinsic(op, args)
                if matches!(
                    op.name(),
                    "f64.add" | "f64.sub" | "f64.mul" | "f64.div" | "f64.rem"
                ) =>
            {
                let symbol = match op.name() {
                    "f64.add" => "+",
                    "f64.sub" => "-",
                    "f64.mul" => "*",
                    "f64.div" => "/",
                    _ => "%",
                };
                format!("canonF64({}{symbol}{})", v(args[0]), v(args[1]))
            }
            Op::Intrinsic(op, args) if self.package && op.name() == "f64.sqrt" => {
                format!("canonF64(Math.sqrt({}))", v(args[0]))
            }
            Op::Intrinsic(op, args) if op.name() == "str.byte" => {
                format!("BigInt(strByte({}))", list(args))
            }
            Op::Intrinsic(op, args) if op.js_byte_helper() && op.name() != "value.text" => {
                format!("denseBytes({},[{}],{s})", quote(op.name()), list(args))
            }
            Op::Intrinsic(op, args) if op.xid_bit().is_some() => format!(
                "xid({}.codePointAt(0),{})",
                v(args[0]),
                op.xid_bit().unwrap()
            ),
            Op::Literal(Literal::F64(bits)) => match f64::from_bits(*bits) {
                f64::INFINITY => "Infinity".into(),
                f64::NEG_INFINITY => "-Infinity".into(),
                x => x.to_string(),
            },
            Op::Intrinsic(op, args)
                if op.name().starts_with("f64.")
                    || op.name().starts_with("char.")
                    || matches!(
                        op.name(),
                        "str.bytes" | "str.byte" | "str.upper" | "str.lower"
                    )
                    || matches!(
                        op.name(),
                        "int.to_f64"
                            | "value.eq"
                            | "value.cmp"
                            | "value.key"
                            | "value.text"
                            | "value.nests"
                            | "trap.text"
                    ) =>
            {
                if op.name() == "value.text" {
                    format!(
                        "display({},{})",
                        list(args),
                        debug_shape(self.types[&args[0]])
                    )
                } else {
                    format!("numericOp(ctx,{},[{}],{s})", quote(op.name()), list(args))
                }
            }
            Op::Intrinsic(op, args) if op.name().starts_with("tensor.") => {
                let spec = match t {
                    IrTy::Tensor(dtype, axes) => {
                        let dims = axes
                            .iter()
                            .map(usize::to_string)
                            .collect::<Vec<_>>()
                            .join(",");
                        format!(",[{},[{dims}]]", quote(dtype))
                    }
                    _ => String::new(),
                };
                format!(
                    "hostTensor(ctx,{},[{}],{s}{spec})",
                    quote(op.name()),
                    list(args)
                )
            }
            Op::Handle(id, body, handler) => {
                if self.p.operations[id.0].signature.is_none() {
                    return Err(Unsupported {
                        span,
                        feature: "Core JS operation",
                    });
                }
                format!("$handle(ctx,{},{s},{},{})", id.0, v(*body), v(*handler))
            }
            Op::HandleGroup(group, body, clauses) => {
                let clauses: Vec<_> = clauses.iter().map(|(_, clause)| *clause).collect();
                format!(
                    "$handleGroup(ctx,{},{s},{},{})",
                    self.p.groups[group.0].first.0,
                    v(*body),
                    list(&clauses)
                )
            }
            Op::Intrinsic(..) | Op::NativeText(_) | Op::NativeCallCheck(_) => {
                return Err(Unsupported {
                    span,
                    feature: "Core JS operation",
                });
            }
            Op::Literal(Literal::Unit) => "undefined".into(),
            Op::Literal(Literal::Int(n)) => format!("{n}n"),
            Op::Literal(Literal::Bool(b)) => b.to_string(),
            Op::CheckedAdd(a, b) => binary(*a, "+", *b),
            Op::CheckedSub(a, b) => binary(*a, "-", *b),
            Op::CheckedMul(a, b) => binary(*a, "*", *b),
            Op::CheckedDiv(a, b) => binary(*a, "/", *b),
            Op::CheckedRem(a, b) => binary(*a, "%", *b),
            Op::CheckedNeg(a) => format!("negate({},-64,{s})", v(*a)),
            Op::Compare(op, a, b) => binary(
                *a,
                match op {
                    Compare::Eq => "==",
                    Compare::Ne => "!=",
                    Compare::Lt => "<",
                    Compare::Le => "<=",
                    Compare::Gt => ">",
                    Compare::Ge => ">=",
                },
                *b,
            ),
            Op::Not(a) => format!("!{}", v(*a)),
            Op::Call {
                target,
                args,
                effects,
            } => {
                // Read the typed lanes directly, without reconstructing one
                // complex object per scalar in the portable FFT prelude.
                if let Callee::Direct(f) = target
                    && let Some(name) = self.p.functions[f.0]
                        .signature
                        .item
                        .name
                        .strip_prefix(ir::prelude::PATH)
                {
                    match (name, &args[..]) {
                        ("::complex_fft", [x]) => {
                            return Ok(format!("fourierOp({},'fft',{s})", v(*x)));
                        }
                        ("::complex_ifft", [x]) => {
                            return Ok(format!("fourierOp({},'ifft',{s})", v(*x)));
                        }
                        ("::complex_real_fft" | "::complex_f32_fft", [x, half]) => {
                            return Ok(format!(
                                "fourierOp({},{}?'rfft':'fft',{s})",
                                v(*x),
                                v(*half)
                            ));
                        }
                        _ => {}
                    }
                }
                let call = match target {
                    Callee::Direct(f)
                        if self.mirrors[f.0]
                            && (self.cooperative
                                || self.asynchronous(&self.f.signature.effects))
                            && !self.asynchronous(effects) =>
                    {
                        format!("await ($f{0}.$task??$f{0})(ctx", f.0)
                    }
                    Callee::Direct(f) => format!("$f{}(ctx", f.0),
                    Callee::Closure(x) => format!("{}(ctx", v(*x)),
                    Callee::Dyn { receiver, method } => {
                        let slot = self.p.functions[method.0].declaration.unwrap().1;
                        format!(
                            "{}.methods[{slot}](ctx,{}.value",
                            v(*receiver),
                            v(*receiver)
                        )
                    }
                };
                let wait = if self.asynchronous(effects) {
                    "await "
                } else {
                    ""
                };
                format!("{wait}{call},{})", list(args))
            }
            Op::Perform(id, args) if self.p.operations[id.0].item.name == "$dbg" => {
                let shape = args
                    .get(1)
                    .map(|x| format!(",{}", debug_shape(self.types[x])))
                    .unwrap_or_default();
                format!("debugTrace({}{shape})", list(args))
            }
            Op::Perform(id, args) if self.p.operations[id.0].signature.is_some() => {
                let rest = if args.is_empty() {
                    String::new()
                } else {
                    format!(",{}", list(args))
                };
                let name = quote(&self.p.operations[id.0].item.name);
                match self.p.group_of(*id) {
                    Some(group) => format!(
                        "$performGroup(ctx,{},{},{name},{s}{rest})",
                        self.p.groups[group.0].first.0, id.0
                    ),
                    None => format!("$perform(ctx,{},{name},{s}{rest})", id.0),
                }
            }
            Op::Perform(id, args) => {
                let Some(k) = ir::CONSOLE
                    .iter()
                    .position(|n| *n == self.p.operations[id.0].item.name)
                else {
                    return Err(Unsupported {
                        span,
                        feature: "non-Console operation",
                    });
                };
                format!(
                    "echo(ctx,{},{},{s},{},{})",
                    list(args),
                    k != 0,
                    k == 2,
                    debug_shape(self.types[&args[0]])
                )
            }
            Op::Record(fields) => {
                let name = quote(&self.adt(t).item.name);
                let mut fields = fields.clone();
                fields.sort_by_key(|(id, _)| *id);
                if self.adt(t).item.name == "@Complex" {
                    format!(
                        "makeComplex({},{},undefined)",
                        v(fields[0].1),
                        v(fields[1].1)
                    )
                } else if self.adt(t).item.name == shiki_syntax::TUPLE {
                    let values = fields
                        .iter()
                        .map(|(_, x)| v(*x))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("variant({name},[{values}],{s})")
                } else {
                    let values = fields
                        .iter()
                        .map(|(id, x)| format!("[{}]:{}", self.field(t, *id), v(*x)))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("record({name},{{{values}}},{s})")
                }
            }
            Op::Field(x, id) if self.adt(self.types[x]).item.name == "@Complex" => {
                format!("{}.{}", v(*x), if id.0 == 0 { "re" } else { "im" })
            }
            Op::Field(x, id) => format!("{}.fields[{}]", v(*x), self.field(self.types[x], *id)),
            Op::Variant(id, xs) => format!("variant({},[{}],{s})", self.tag(t, *id), list(xs)),
            Op::IsVariant(x, id) => format!("{}.tag==={}", v(*x), self.tag(self.types[x], *id)),
            // A small vector has only scalar children. Keep its ordinary
            // array depth, without packing every temporary into a typed
            // buffer and wrapping it in a Proxy.
            Op::Array(xs)
                if shiki_interpreter::simd::fixed_kernel(&self.f.signature.item.name)
                    && matches!(t, IrTy::Array(e) if matches!(**e, IrTy::F64 | IrTy::Int | IrTy::Bool)) =>
            {
                format!("aggregate([{}],[],{s})", list(xs))
            }
            Op::Array(xs) => format!("array([{}],{s})", list(xs)),
            Op::Length(x) => match self.types[x] {
                IrTy::String | IrTy::StrView => {
                    format!("BigInt((scalars({}) ?? {}).length)", v(*x), v(*x))
                }
                _ => format!("BigInt({}.length)", v(*x)),
            },
            Op::Index(x, k) => {
                let get = if matches!(self.types[x], IrTy::Slice(_)) {
                    "viewAt"
                } else {
                    "at"
                };
                format!("{get}({},{},{s})", v(*x), v(*k))
            }
            Op::View { source, start, end } => {
                let get = if matches!(t, IrTy::StrView) {
                    "textView("
                } else {
                    "sliceMethod(ctx,"
                };
                format!(
                    "{get}{},'view',[{},{}],{s})",
                    v(*source),
                    v(*start),
                    v(*end)
                )
            }
            Op::Text(text) => quote(text),
            Op::ByteLength(x) => format!("BigInt(textSize({}))", v(*x)),
            Op::Update {
                source,
                index,
                value,
            } => {
                let args = format!("{},{},{},{s}", v(*source), v(*index), v(*value));
                match self.arrays.writes.get(&i.result.id) {
                    Some(Write::Owned) => format!("coreUpdate({args},true)"),
                    Some(Write::Tracked) => format!("frameUpdate({args},frame)"),
                    _ => format!("frameUpdate({args})"),
                }
            }
            // The private loops below own the accumulator on every iteration.
            Op::Push(x, y)
                if matches!(t, IrTy::Array(e) if matches!(**e,IrTy::F32 | IrTy::F64))
                    && matches!(
                        shiki_interpreter::display_name(&self.f.signature.item.name).as_str(),
                        "<prelude>.array_filled"
                            | "std.linalg.Matrix.add"
                            | "std.linalg.Matrix.sub"
                            | "std.linalg.Matrix.scale"
                            | "std.linalg.Matrix.transpose"
                            | "std.linalg.Matrix.mul_vec"
                    ) =>
            {
                format!("ownedMethod(ctx,{},'push',[{}],{s})", v(*x), v(*y))
            }
            Op::Push(x, y) => {
                let args = format!("{},{},{s}", v(*x), v(*y));
                match self.arrays.writes.get(&i.result.id) {
                    Some(Write::Owned) => format!("corePush({args},true)"),
                    Some(Write::Tracked) => format!("framePush({args},frame)"),
                    _ => format!("framePush({args})"),
                }
            }
            Op::Concat(x, y) => format!("{}+{}", v(*x), v(*y)),
            Op::Own(x) if matches!(t, IrTy::String) => v(*x),
            Op::Own(x) => format!("array([...{}],{s})", v(*x)),
            Op::Environment(_, xs) => format!("[{}]", list(xs)),
            Op::Capture(x, id) => format!("{}[{}]", v(*x), id.0),
            // Bind a snapshot, not a register that the loop can overwrite.
            // The environment is internal: count exactly one value layer.
            Op::Closure(f, x) => match self.p.functions[f.0].item_target() {
                Some(target) => format!("aggregate($f{},[],{s})", target.0),
                None if matches!(
                    self.f.signature.item.name.strip_prefix(ir::prelude::PATH),
                    Some("::iter_from" | "::range_walk" | "::iter_empty")
                ) =>
                {
                    format!("coreSource($f{},{},{s})", f.0, v(*x))
                }
                None if matches!(
                    self.f.signature.item.name.strip_prefix(ir::prelude::PATH),
                    Some("::iter_chain" | "::flat_from" | "::zip_from")
                ) =>
                {
                    format!("coreBranch($f{},{},{s})", f.0, v(*x))
                }
                None if self.mirrors[f.0] => format!("coreClosure($f{},{},{s})", f.0, v(*x)),
                None => format!(
                    "((e)=>aggregate((c,...a)=>$f{}(c,e,...a),e,{s}))({})",
                    f.0,
                    v(*x)
                ),
            },
            Op::MakeDyn { value, methods } => {
                let table = methods
                    .iter()
                    .map(|f| format!("$f{}", f.0))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{{[dynValue]:true,value:{0},methods:[{table}],[depth]:{0}?.[depth]}}",
                    v(*value)
                )
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_are_parallel() {
        let plain = |from: &[usize]| {
            let one = |(k, r): (usize, &usize)| (ValueId(k), Some(ValueId(*r)), String::new());
            parallel_moves(from.iter().enumerate().map(one).collect())
        };
        assert_eq!(plain(&[1, 0]), "{let $t;$t=r[0];r[0]=r[1];r[1]=$t;}");
        let field = |to, from, k| (ValueId(to), Some(ValueId(from)), format!(".fields[{k}]"));
        assert_eq!(
            parallel_moves(vec![field(0, 0, 0), field(1, 0, 1)]),
            "r[1]=r[0].fields[1];r[0]=r[0].fields[0];"
        );
        // Every choice of four sources among the four targets.
        for k in 0..256 {
            let from = [k % 4, k / 4 % 4, k / 16 % 4, k / 64];
            let mut now: HashMap<String, usize> = (0..4).map(|r| (v(ValueId(r)), r)).collect();
            let code = plain(&from).replace("{let $t;", "").replace('}', "");
            for (to, x) in code.split(';').filter_map(|step| step.split_once('=')) {
                now.insert(to.into(), now[x]);
            }
            for (r, x) in from.iter().enumerate() {
                assert_eq!(now[&v(ValueId(r))], *x, "{from:?}: {code}");
            }
        }
    }
}
