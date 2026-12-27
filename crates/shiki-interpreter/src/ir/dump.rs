//! Canonical line-oriented Core text (ADR 0261). The output depends only on
//! the program's vectors in index order, never on addresses or hashing, so
//! equal programs print byte-identical text. Unverified programs print too.
use super::core::{self, Behavior, Callee, Edge, Exit, Op, TrapClass};
use super::{Adt, Effects, IrTy, Literal, Named, Program, Shape, Span};
use std::fmt::Write;

/// Format version on the first line; bump on any change to the grammar.
pub const CORE_DUMP_HEADER: &str = "shiki-core v1";

pub fn dump_core(program: &Program<core::Function>) -> String {
    let mut out = String::new();
    line(
        &mut out,
        format_args!("{CORE_DUMP_HEADER} sources {}", program.source_file_count),
    );
    for (i, m) in program.modules.iter().enumerate() {
        line(&mut out, format_args!("module m{i} {}", named(m)));
    }
    for (i, t) in program.traits.iter().enumerate() {
        line(&mut out, format_args!("trait tr{i} {}", named(t)));
    }
    for (i, e) in program.operations.iter().enumerate() {
        let sig = e
            .signature
            .as_ref()
            .map_or_else(String::new, |(params, ret)| {
                format!(
                    "({}) -> {}",
                    params.iter().map(ty).collect::<Vec<_>>().join(", "),
                    ty(ret)
                )
            });
        line(
            &mut out,
            format_args!(
                "effect e{i} {}{sig} {}",
                quote(&e.item.name),
                span(e.item.span)
            ),
        );
    }
    for (i, g) in program.groups.iter().enumerate() {
        line(
            &mut out,
            format_args!(
                "group g{i} {} e{} {} {}",
                quote(&g.item.name),
                g.first.0,
                g.count,
                span(g.item.span)
            ),
        );
    }
    for (i, adt) in program.adts.iter().enumerate() {
        dump_adt(&mut out, i, adt);
    }
    for (i, f) in program.functions.iter().enumerate() {
        dump_function(&mut out, i, f);
    }
    out
}

fn line(out: &mut String, args: std::fmt::Arguments<'_>) {
    out.write_fmt(args).expect("String");
    out.push('\n');
}

fn dump_adt(out: &mut String, index: usize, adt: &Adt) {
    let kind = match adt.shape {
        Shape::Record(_) => "record",
        Shape::Enum(_) => "enum",
    };
    let params = if adt.params.is_empty() {
        String::new()
    } else {
        let ps: Vec<_> = adt
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| format!("T{i} {}", named(p)))
            .collect();
        format!(" [{}]", ps.join(", "))
    };
    let affine = if adt.affine { " affine" } else { "" };
    line(
        out,
        format_args!(
            "{kind} a{index} m{}{params} {}{affine}",
            adt.module.0,
            named(&adt.item)
        ),
    );
    let fields = |out: &mut String, indent: &str, fields: &[super::Field]| {
        for (i, f) in fields.iter().enumerate() {
            line(
                out,
                format_args!("{indent}field .{i} {}: {}", named(&f.item), ty(&f.ty)),
            );
        }
    };
    match &adt.shape {
        Shape::Record(fs) => fields(out, "  ", fs),
        Shape::Enum(variants) => {
            for (i, (v, fs)) in variants.iter().enumerate() {
                let marker = if adt.named_variants.contains(&i) {
                    " named"
                } else {
                    ""
                };
                line(out, format_args!("  variant #{i} {}{marker}", named(v)));
                fields(out, "    ", fs);
            }
        }
    }
}

fn dump_function(out: &mut String, index: usize, f: &core::Function) {
    let sig = &f.signature;
    line(
        out,
        format_args!(
            "fn f{index} m{} {} -> {} {}",
            sig.module.0,
            named(&sig.item),
            ty(&sig.result),
            effects(&sig.effects)
        ),
    );
    if let Some(kind) = f.lifted {
        let tag = match kind {
            core::LiftedKind::Lambda => "lambda",
            core::LiftedKind::FunctionItem => "item",
        };
        line(out, format_args!("  lifted {tag}"));
    }
    // Only specializations print this line, so v1 dumps of programs
    // without generics are unchanged (ADR 0265).
    if let Some(inst) = &f.instance {
        let ts: Vec<_> = inst.types.iter().map(ty).collect();
        line(
            out,
            format_args!("  instance h{} [{}]", inst.source.0, ts.join(", ")),
        );
    }
    // A bodiless trait method declaration names its trait and slot.
    if let Some((t, slot)) = f.declaration {
        line(out, format_args!("  declares tr{}.{slot}", t.0));
    }
    for (i, p) in sig.params.iter().enumerate() {
        let local = if p.local { " local" } else { "" };
        line(
            out,
            format_args!("  param {i} {}: {}{local}", named(&p.item), ty(&p.ty)),
        );
    }
    for (i, t) in f.captures.iter().enumerate() {
        line(out, format_args!("  capture {i}: {}", ty(t)));
    }
    for (b, block) in f.blocks.iter().enumerate() {
        // A protected block names its cleanup handler (ADR 0269).
        match block.unwind {
            Some(h) => line(
                out,
                format_args!("  b{b} {} unwind b{}", span(block.span), h.0),
            ),
            None => line(out, format_args!("  b{b} {}", span(block.span))),
        }
        for p in &block.params {
            line(
                out,
                format_args!("    v{}: {} = param {}", p.id.0, ty(&p.ty), span(p.span)),
            );
        }
        for inst in &block.instructions {
            let r = &inst.result;
            line(
                out,
                format_args!(
                    "    v{}: {} = {} [{}] {}",
                    r.id.0,
                    ty(&r.ty),
                    op(&inst.op),
                    behavior(inst.op.behavior()),
                    span(r.span)
                ),
            );
        }
        match &block.terminator {
            None => line(out, format_args!("    open")),
            Some(t) => dump_exit(out, &t.kind, t.span),
        }
    }
    line(out, format_args!("end f{index}"));
}

fn dump_exit(out: &mut String, exit: &Exit, at: Span) {
    let at = span(at);
    match exit {
        Exit::Return(v) => line(out, format_args!("    return v{} {at}", v.0)),
        Exit::TailJump(e) => line(out, format_args!("    tail_jump {} {at}", edge(e))),
        Exit::Jump(e) => line(out, format_args!("    jump {} {at}", edge(e))),
        Exit::Branch {
            condition,
            then_,
            else_,
        } => line(
            out,
            format_args!(
                "    branch v{} {} {} {at}",
                condition.0,
                edge(then_),
                edge(else_)
            ),
        ),
        Exit::Switch {
            value,
            cases,
            default,
        } => {
            line(out, format_args!("    switch v{} {at}", value.0));
            for c in cases {
                line(
                    out,
                    format_args!("      case #{} {}", c.variant.0, edge(&c.edge)),
                );
            }
            if let Some(d) = default {
                line(out, format_args!("      default {}", edge(d)));
            }
        }
        Exit::Trap { code, message } => line(
            out,
            format_args!("    trap {} {} {at}", quote(code), quote(message)),
        ),
        Exit::Unreachable => line(out, format_args!("    unreachable {at}")),
        Exit::Resume => line(out, format_args!("    resume {at}")),
    }
}

fn edge(e: &Edge) -> String {
    format!("b{}({})", e.target.0, values(&e.args))
}

fn values(vs: &[super::ValueId]) -> String {
    let vs: Vec<_> = vs.iter().map(|v| format!("v{}", v.0)).collect();
    vs.join(", ")
}

fn op(op: &Op) -> String {
    match op {
        Op::Literal(Literal::Unit) => "const ()".into(),
        Op::Literal(Literal::Int(n)) => format!("const {n}"),
        Op::Literal(Literal::Bool(b)) => format!("const {b}"),
        // Exact bits as a signed integer, and the scalar value (ADR 0288).
        Op::Literal(Literal::F64(bits)) => format!("const f64 {}", *bits as i64),
        Op::Literal(Literal::Char(c)) => format!("const char {}", *c as u32),
        Op::Intrinsic(i, args) => format!("intrinsic {}({})", i.name(), values(args)),
        Op::CheckedAdd(a, b) => format!("checked_add v{}, v{}", a.0, b.0),
        Op::CheckedDiv(a, b) => format!("checked_div v{}, v{}", a.0, b.0),
        Op::CheckedSub(a, b) => format!("checked_sub v{}, v{}", a.0, b.0),
        Op::CheckedMul(a, b) => format!("checked_mul v{}, v{}", a.0, b.0),
        Op::CheckedRem(a, b) => format!("checked_rem v{}, v{}", a.0, b.0),
        Op::CheckedNeg(a) => format!("checked_neg v{}", a.0),
        Op::Compare(c, a, b) => format!("{} v{}, v{}", c.mnemonic(), a.0, b.0),
        Op::Not(a) => format!("not v{}", a.0),
        Op::Call {
            target,
            args,
            effects: row,
        } => {
            let callee = match target {
                Callee::Direct(f) => format!("f{}", f.0),
                Callee::Closure(v) => format!("closure v{}", v.0),
                Callee::Dyn { receiver, method } => format!("dyn v{}.f{}", receiver.0, method.0),
            };
            format!("call {callee}({}) {}", values(args), effects(row))
        }
        Op::Handle(e, b, h) => format!("handle e{}(v{}, v{})", e.0, b.0, h.0),
        Op::HandleGroup(g, body, clauses) => {
            let clauses: String = clauses
                .iter()
                .map(|(e, v)| format!(", e{} v{}", e.0, v.0))
                .collect();
            format!("handle_group g{}(v{}{clauses})", g.0, body.0)
        }
        Op::Perform(e, args) => format!("perform e{}({})", e.0, values(args)),
        Op::Record(fields) => {
            let fs: Vec<_> = fields
                .iter()
                .map(|(f, v)| format!(".{} v{}", f.0, v.0))
                .collect();
            format!("record {{{}}}", fs.join(", "))
        }
        Op::Field(v, f) => format!("field v{}.{}", v.0, f.0),
        Op::Variant(var, args) => format!("variant #{}({})", var.0, values(args)),
        Op::IsVariant(v, var) => format!("is_variant v{} #{}", v.0, var.0),
        Op::Array(vs) => format!("array [{}]", values(vs)),
        Op::Length(v) => format!("length v{}", v.0),
        Op::Index(a, i) => format!("index v{}, v{}", a.0, i.0),
        Op::View { source, start, end } => {
            format!("view v{}, v{}, v{}", source.0, start.0, end.0)
        }
        Op::Text(t) => format!("text {}", quote(t)),
        Op::ByteLength(v) => format!("byte_length v{}", v.0),
        Op::Update {
            source,
            index,
            value,
        } => format!("update v{}, v{}, v{}", source.0, index.0, value.0),
        Op::Push(a, x) => format!("push v{}, v{}", a.0, x.0),
        Op::NativeCallCheck(f) => format!("native.call_check f{}", f.0),
        Op::NativeText(parts) => format!("native.text {}", values(parts)),
        Op::Concat(a, b) => format!("concat v{}, v{}", a.0, b.0),
        Op::Own(v) => format!("own v{}", v.0),
        Op::Environment(f, vs) => format!("environment f{}({})", f.0, values(vs)),
        Op::Capture(v, f) => format!("capture v{}.{}", v.0, f.0),
        Op::Closure(f, env) => format!("closure f{}, v{}", f.0, env.0),
        Op::MakeDyn { value, methods } => {
            let fs: Vec<_> = methods.iter().map(|f| format!("f{}", f.0)).collect();
            format!("make_dyn v{} [{}]", value.0, fs.join(", "))
        }
    }
}

fn behavior(b: Behavior) -> &'static str {
    match b {
        Behavior::Total => "total",
        Behavior::MayTrap(TrapClass::Semantic) => "trap",
        Behavior::MayTrap(TrapClass::Resource) => "resource",
        Behavior::Effectful => "effect",
    }
}

/// Types read like the source language, with declarations by index
/// (exported as `dump_ty` for violation reports, ADR 0264).
pub fn ty(t: &IrTy) -> String {
    let list = |ts: &[IrTy]| ts.iter().map(ty).collect::<Vec<_>>().join(", ");
    match t {
        IrTy::Unit => "Unit".into(),
        IrTy::Never => "Never".into(),
        IrTy::Int => "Int".into(),
        IrTy::Bool => "Bool".into(),
        IrTy::String => "String".into(),
        IrTy::Octets => "Octets".into(),
        IrTy::F32 => "F32".into(),
        IrTy::F64 => "F64".into(),
        IrTy::Char => "Char".into(),
        IrTy::StrView => "StrView".into(),
        IrTy::Param(p) => format!("T{}", p.0),
        IrTy::Adt(id, ts) if ts.is_empty() => format!("a{}", id.0),
        IrTy::Adt(id, ts) => format!("a{}[{}]", id.0, list(ts)),
        IrTy::Dyn(id, ts) if ts.is_empty() => format!("dyn tr{}", id.0),
        IrTy::Dyn(id, ts) => format!("dyn tr{}[{}]", id.0, list(ts)),
        IrTy::Array(t) => format!("Array[{}]", ty(t)),
        IrTy::Slice(t) => format!("Slice[{}]", ty(t)),
        IrTy::Function(ps, r, e) => format!("fn({}) -> {} {}", list(ps), ty(r), effects(e)),
        IrTy::Tensor(dtype, dims) => format!(
            "Tensor[{}, {}]",
            dtype,
            dims.iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        IrTy::Environment(f) => format!("env f{}", f.0),
    }
}

/// `!{e0, e2}` or `!{e0 | R1}`; the empty closed row is `!{}`.
fn effects(e: &Effects) -> String {
    let ops: Vec<_> = e.operations.iter().map(|op| format!("e{}", op.0)).collect();
    match e.tail {
        None => format!("!{{{}}}", ops.join(", ")),
        Some(r) if ops.is_empty() => format!("!{{| R{}}}", r.0),
        Some(r) => format!("!{{{} | R{}}}", ops.join(", "), r.0),
    }
}

fn named(n: &Named) -> String {
    format!("{} {}", quote(&n.name), span(n.span))
}

/// `@file:start..end`; generated code (ADR 0108) prints `@synthetic`
/// because its offsets carry no source meaning.
fn span(s: Span) -> String {
    if s.is_synthetic() {
        "@synthetic".into()
    } else {
        format!("@{}:{}..{}", s.file, s.start, s.end)
    }
}

/// Double quotes with `\\`, `\"`, `\n`, `\r`, `\t` and `\u{X}` for other
/// control characters; everything else verbatim.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
