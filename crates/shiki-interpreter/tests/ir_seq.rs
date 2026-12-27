//! Arrays, strings and views on the Core path (ADR 0268, #467): every
//! value, every trap (code, span, message, backtrace) and every lifetime
//! verdict must equal the legacy evaluator's and the source checker's.
use shiki_interpreter::{
    check,
    ir::{
        core::{Exit, Op},
        *,
    },
};
use shiki_syntax::{Diagnostic, Span, parse};

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap_or_else(|| panic!("{s:?} not in source"));
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

fn lowered(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap()
}

fn executable(src: &str) -> Executable {
    let core = lowered(src);
    if let Err(v) = verify(&core) {
        panic!("lowered Core IR must verify: {v:?}\n{}", dump_core(&core));
    }
    compile(&verify(&core).unwrap()).unwrap()
}

/// The legacy evaluator's printed value of `expr` after the functions of `src`.
fn legacy_value(src: &str, expr: &str) -> Result<String, Diagnostic> {
    let src = format!("{src}\nfn main() effects {{ Console }} {{ println({expr}) }}\n");
    let ast = parse(&src).unwrap();
    let mut out = Vec::new();
    check(&ast).unwrap().run(&mut out)?;
    Ok(String::from_utf8(out)
        .unwrap()
        .trim_end_matches('\n')
        .to_owned())
}

/// `f(args)` on the Core path, shown as `println` shows it, must equal the
/// evaluator's `println(expr)`.
fn agree(src: &str, f: &str, args: &[Literal], expr: &str) -> String {
    let exe = executable(src);
    let shown = exe
        .call_shown(exe.function(f).unwrap(), args)
        .unwrap_or_else(|d| panic!("{expr}: {d:?}"));
    assert_eq!(
        Ok(shown.clone()),
        legacy_value(src, expr).map_err(|d| d.code),
        "{expr}"
    );
    shown
}

/// `main` of `src` on the legacy evaluator and on the Core path.
fn both_mains(src: &str) -> (Result<(), Diagnostic>, Result<Literal, Diagnostic>) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut out = Vec::new();
    let legacy = checked.run(&mut out);
    assert!(out.is_empty());
    let core = prepare_main(&checked)
        .unwrap_or_else(|u| panic!("Core path rejected the program: {u}"))
        .run();
    (legacy, core)
}

/// `call` traps identically on both paths, through `main`.
fn same_trap(src: &str, call: &str) -> Diagnostic {
    let src = format!("{src}\nfn main() {{ let r = {call} }}\n");
    let (legacy, core) = both_mains(&src);
    let (legacy, core) = (
        legacy.expect_err("legacy must trap"),
        core.expect_err("core must trap"),
    );
    assert_eq!(
        (legacy.code, legacy.span, &legacy.message),
        (core.code, core.span, &core.message),
        "{call}"
    );
    assert_eq!(legacy.backtrace, core.backtrace, "{call}");
    core
}

/// Either the same value or the same trap, for `call` with literal args.
fn same_outcome(src: &str, f: &str, args: &[Literal], call: &str) {
    match legacy_value(src, call) {
        Ok(_) => {
            agree(src, f, args, call);
        }
        Err(_) => {
            same_trap(src, call);
        }
    }
}

const ALIASES: &str = "fn alias() -> Array[Int] { let mut a = [10, 20, 30]; let b = a; a[1] = 99; b }
fn updated() -> Array[Int] { let mut a = [10, 20, 30]; let b = a; a[1] = 99; a }
fn grown() -> Array[Int] { let mut a = [1]; let b = a; a = a.push(2); a = a.push(3); b }
fn grown_too() -> Array[Int] { let mut a = [1]; let b = a; a = a.push(2); a = a.push(3); a }
fn rows() -> Array[Array[Int]] { let mut m = [[1, 2], [3, 4]]; let r = m; m[1][0] = 7; r }
fn rows_too() -> Array[Array[Int]] { let mut m = [[1, 2], [3, 4]]; let r = m; m[1][0] = 7; m }
fn row() -> Array[Int] { let mut m = [[1, 2], [3, 4]]; let r = m[1]; m[1][1] = 8; r }
fn snapshot() -> Slice[Int] { let mut a = [1, 2, 3]; let s = a.as_slice(); a[0] = 9; a = a.push(4); s }
fn snapshot_text() -> StrView { let mut t = \"ab\"; let v = t.as_view(); t += \"式\"; v }
fn grown_text() -> String { let mut t = \"ab\"; let v = t.as_view(); t += \"式\"; t + v.to_string() }
fn joined(c: Bool) -> Array[Int] {
  let mut a = [1, 2, 3];
  let b = a;
  if c { a[0] = 5 } else { a = a.push(4) };
  a[1] += 40;
  a
}
fn joined_alias(c: Bool) -> Array[Int] {
  let mut a = [1, 2, 3];
  let b = a;
  if c { a[0] = 5 } else { a = a.push(4) };
  b
}
fn counted(c: Bool) -> Int {
  let mut n = 1;
  let mut s = \"x\";
  if c { n += 10; s += \"yz\" } else { () };
  n + s.len()
}";

#[test]
fn an_update_after_an_alias_leaves_the_alias_and_earlier_views_unchanged() {
    for (f, expected) in [
        ("alias", "[10, 20, 30]"),
        ("updated", "[10, 99, 30]"),
        ("grown", "[1]"),
        ("grown_too", "[1, 2, 3]"),
        ("rows", "[[1, 2], [3, 4]]"),
        ("rows_too", "[[1, 2], [7, 4]]"),
        ("row", "[3, 4]"),
        ("snapshot", "[1, 2, 3]"),
        ("snapshot_text", "ab"),
        ("grown_text", "ab式ab"),
    ] {
        assert_eq!(agree(ALIASES, f, &[], &format!("{f}()")), expected, "{f}");
    }
    for c in [true, false] {
        agree(
            ALIASES,
            "joined",
            &[Literal::Bool(c)],
            &format!("joined({c})"),
        );
        agree(
            ALIASES,
            "joined_alias",
            &[Literal::Bool(c)],
            &format!("joined_alias({c})"),
        );
        agree(
            ALIASES,
            "counted",
            &[Literal::Bool(c)],
            &format!("counted({c})"),
        );
    }
    assert_eq!(
        agree(ALIASES, "joined", &[Literal::Bool(true)], "joined(true)"),
        "[5, 42, 3]"
    );
}

#[test]
fn updates_are_logical_and_assigned_bindings_join_as_block_parameters() {
    let core = lowered(ALIASES);
    let text = dump_core(&core);
    assert!(text.contains("update v"), "{text}");
    assert!(text.contains("push v"), "{text}");
    assert!(text.contains("[trap]"), "{text}");
    assert_eq!(text, dump_core(&lowered(ALIASES)), "dump must be stable");
    // `joined`: the join after the `if` takes the value, then `a`.
    let f = &core.functions[ALIASES
        .lines()
        .position(|l| l.starts_with("fn joined("))
        .unwrap()];
    let joins: Vec<_> = f.blocks.iter().filter(|b| b.params.len() == 2).collect();
    assert_eq!(joins.len(), 1, "{text}");
    assert_eq!(joins[0].params[0].ty, IrTy::Unit);
    assert_eq!(joins[0].params[1].ty, IrTy::Array(Box::new(IrTy::Int)));
    for b in &f.blocks {
        for i in &b.instructions {
            assert!(!matches!(i.op, Op::Call { .. }), "no runtime helper calls");
        }
    }
}

const BOUNDS: &str = "fn read(i: Int) -> Int { let a = [1, 2, 3]; a[i] }
fn write(i: Int) -> Array[Int] { let mut a = [1, 2, 3]; a[i] = 0; a }
fn add(i: Int) -> Array[Int] { let mut a = [1, 2, 3]; a[i] += 1; a }
fn first_index(i: Int) -> Array[Int] { let mut a = [1, 2, 3]; a[i] = Int.MAX + 1; a }
fn cell(i: Int, j: Int) -> Array[Array[Int]] { let mut m = [[1, 2], [3, 4]]; m[i][j] = 0; m }
fn cell_first(i: Int) -> Array[Array[Int]] { let mut m = [[1, 2], [3, 4]]; m[i][Int.MAX + 1] = 0; m }
fn sliced(i: Int) -> Int { let a = [1, 2, 3, 4]; let s = a.view(1, 3); s[i] }
fn window(lo: Int, hi: Int) -> Slice[Int] { [1, 2, 3].view(lo, hi) }
fn subwindow(lo: Int, hi: Int) -> Slice[Int] { [1, 2, 3, 4].view(1, 4).view(lo, hi) }";

#[test]
fn out_of_bounds_reads_writes_and_views_trap_like_the_evaluator() {
    let int = Literal::Int;
    for i in [-1, 0, 2, 3, i64::MAX, i64::MIN] {
        for f in ["read", "write", "add", "sliced"] {
            same_outcome(BOUNDS, f, &[int(i)], &format!("{f}({i})"));
        }
        for j in [-1, 0, 1, 2] {
            same_outcome(
                BOUNDS,
                "cell",
                &[int(i), int(j)],
                &format!("cell({i}, {j})"),
            );
        }
    }
    let d = same_trap(BOUNDS, "read(3)");
    assert_eq!(
        (d.code, d.message.as_str()),
        ("SHK-R007", "index 3 out of bounds for length 3")
    );
    let src = format!("{BOUNDS}\nfn main() {{ let r = read(3) }}\n");
    let a_i = site(&src, "a[i] }");
    assert_eq!(
        d.span,
        Span {
            file: 0,
            start: a_i.start + 2,
            end: a_i.start + 3
        }
    );
    // The index is checked before the value is evaluated, left to right.
    let d = same_trap(BOUNDS, "first_index(3)");
    assert_eq!(d.message, "index 3 out of bounds for length 3");
    assert_eq!(same_trap(BOUNDS, "first_index(0)").code, "SHK-R001");
    assert_eq!(same_trap(BOUNDS, "cell_first(2)").code, "SHK-R007");
    assert_eq!(same_trap(BOUNDS, "cell_first(1)").code, "SHK-R001");
    for lo in -1..=4 {
        for hi in -1..=5 {
            for f in ["window", "subwindow"] {
                same_outcome(BOUNDS, f, &[int(lo), int(hi)], &format!("{f}({lo}, {hi})"));
            }
        }
    }
    let d = same_trap(BOUNDS, "window(2, 1)");
    assert_eq!(d.message, "view 2..<1 out of bounds for length 3");
    let src = format!("{BOUNDS}\nfn main() {{ let r = window(2, 1) }}\n");
    assert_eq!(d.span, site(&src, "[1, 2, 3].view(lo, hi)"));
}

/// Texts whose char and byte positions differ: emoji, CJK, a combining
/// accent and a ZWJ sequence.
const TEXTS: &[&str] = &["🍎式ABC", "e\u{0301}", "👩\u{200d}💻", ""];

fn text_src(text: &str) -> String {
    format!(
        "fn text() -> String {{ \"{text}\" }}
fn chars() -> Int {{ text().len() }}
fn bytes() -> Int {{ text().byte_len() }}
fn view_bytes() -> Int {{ text().as_view().byte_len() }}
fn cut(lo: Int, hi: Int) -> StrView {{ text().view(lo, hi) }}
fn cut_len(lo: Int, hi: Int) -> Int {{ text().view(lo, hi).len() }}
fn cut_bytes(lo: Int, hi: Int) -> Int {{ text().view(lo, hi).byte_len() }}
fn recut(lo: Int, hi: Int) -> StrView {{ let v = text().as_view(); v.view(lo, hi) }}
fn owned(lo: Int, hi: Int) -> String {{ text().view(lo, hi).to_string() + \"|\" + text() }}"
    )
}

#[test]
fn utf8_lengths_and_every_view_boundary_match_the_evaluator() {
    let int = Literal::Int;
    for text in TEXTS {
        let src = text_src(text);
        for f in ["text", "chars", "bytes", "view_bytes"] {
            agree(&src, f, &[], &format!("{f}()"));
        }
        assert_eq!(agree(&src, "bytes", &[], "bytes()"), text.len().to_string());
        assert_eq!(
            agree(&src, "chars", &[], "chars()"),
            text.chars().count().to_string()
        );
        // Every position up to one past the byte length, as both bounds.
        let n = text.len() as i64 + 1;
        for lo in 0..=n {
            for hi in 0..=n {
                for f in ["cut", "cut_len", "cut_bytes", "recut", "owned"] {
                    same_outcome(&src, f, &[int(lo), int(hi)], &format!("{f}({lo}, {hi})"));
                }
            }
        }
    }
    let src = text_src("🍎式ABC");
    assert_eq!(agree(&src, "cut", &[int(1), int(3)], "cut(1, 3)"), "式A");
    assert_eq!(
        agree(&src, "cut_bytes", &[int(1), int(3)], "cut_bytes(1, 3)"),
        "4"
    );
    let d = same_trap(&src, "cut(1, 9)");
    assert_eq!(
        (d.code, d.message.as_str()),
        ("SHK-R007", "view 1..<9 out of bounds for length 5")
    );
}

const LOCAL: &str =
    "fn head(local xs: Slice[Int]) -> Int { let local p = xs.view(0, 2); p[0] + p[1] }
fn pick(c: Bool) -> Int {
  let a = [1, 2, 3];
  let b = [40, 50];
  let local v = if c { a.as_slice() } else { b.as_slice() };
  head(v) + v.len()
}
fn width(local v: StrView) -> Int { v.view(1, 3).byte_len() + v.len() }
fn widths() -> Int { width(\"🍎式ABC\".as_view()) + width(\"abc\".as_view().view(0, 3)) }
fn copy(local v: Slice[Int]) -> Array[Int] { v.to_array() }
fn copied() -> Array[Int] { copy([7, 8, 9].view(1, 3)) }";

#[test]
fn local_views_lower_verify_and_run_like_the_evaluator() {
    for c in [true, false] {
        agree(LOCAL, "pick", &[Literal::Bool(c)], &format!("pick({c})"));
    }
    assert_eq!(agree(LOCAL, "widths", &[], "widths()"), "14");
    assert_eq!(agree(LOCAL, "copied", &[], "copied()"), "[8, 9]");
    // `local` survives Checked → HIR → Core.
    let ast = parse(LOCAL).unwrap();
    let checked = check(&ast).unwrap();
    let hir = lower_to_hir(&checked).unwrap();
    let head = &hir.functions[0];
    assert!(head.signature.params[0].local);
    let param = head.params[0];
    assert!(head.locals.get(param).unwrap().local);
    // The body's value reads `p`, which borrows nothing outside itself.
    let hir::ExprKind::Block(_, statements, _) = &head.body.kind else {
        panic!("block body")
    };
    let hir::StatementKind::Let(_, init) = &statements[0].kind else {
        panic!("let local p")
    };
    assert_eq!(init.origins, vec![param], "xs.view(0, 2) borrows xs");
    let core = lower_to_core(&hir).unwrap();
    assert!(core.functions[0].signature.params[0].local);
    assert!(dump_core(&core).contains("Slice[Int] local"));
    verify(&core).unwrap();
}

#[test]
fn escaping_local_views_fail_the_source_check_before_any_pipeline() {
    for (src, message) in [
        (
            "fn first(local xs: Slice[Int]) -> Slice[Int] { xs }",
            "local 'xs' cannot be returned from 'first': a local value must not outlive the call",
        ),
        (
            "fn sub(local v: StrView) -> StrView { v.view(0, 1) }",
            "a value borrowed from local 'v' cannot be returned from 'sub': a local value must not outlive the call",
        ),
        (
            "fn keep(v: StrView) -> Int { v.len() }\nfn f(local v: StrView) -> Int { keep(v) }",
            "local 'v' is passed to parameter 'v' of 'keep', which is not local; declare it `local v`",
        ),
    ] {
        let src = format!("{src}\nfn main() {{}}\n");
        let ast = parse(&src).unwrap();
        let d = check(&ast).err().expect("must be rejected");
        assert_eq!((d.code, d.message.as_str()), ("SHK-T016", message));
    }
}

/// Core of `fn f(local xs: Slice[Int]) -> T` built by hand; `body` gets
/// the entry block and the parameter.
fn local_fn(
    result: IrTy,
    body: impl FnOnce(&mut core::Function, BlockId, ValueId, Span),
) -> Program<core::Function> {
    let span = Span {
        file: 0,
        start: 0,
        end: 1,
    };
    let named = |name: &str| Named {
        name: name.into(),
        span,
    };
    let slice = IrTy::Slice(Box::new(IrTy::Int));
    let keep = Signature {
        module: ModuleId(0),
        item: named("keep"),
        params: vec![Param {
            item: named("v"),
            ty: slice.clone(),
            local: false,
        }],
        result: IrTy::Int,
        effects: Effects::default(),
    };
    let mut g = core::Function::new(keep);
    let entry = g.block(span, [(span, slice.clone())]);
    let n = g.emit(entry, span, IrTy::Int, Op::Length(g.param(entry, 0)));
    g.finish(entry, span, Exit::Return(n));
    let mut f = core::Function::new(Signature {
        module: ModuleId(0),
        item: named("f"),
        params: vec![Param {
            item: named("xs"),
            ty: slice.clone(),
            local: true,
        }],
        result,
        effects: Effects::default(),
    });
    let entry = f.block(span, [(span, slice)]);
    let xs = f.param(entry, 0);
    body(&mut f, entry, xs, span);
    Program {
        source_file_count: 1,
        modules: vec![named("main")],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![g, f],
        groups: vec![],
    }
}

fn subview(f: &mut core::Function, b: BlockId, xs: ValueId, span: Span) -> ValueId {
    let zero = f.emit(b, span, IrTy::Int, Op::Literal(Literal::Int(0)));
    let one = f.emit(b, span, IrTy::Int, Op::Literal(Literal::Int(1)));
    f.emit(
        b,
        span,
        IrTy::Slice(Box::new(IrTy::Int)),
        Op::View {
            source: xs,
            start: zero,
            end: one,
        },
    )
}

fn escapes(p: &Program<core::Function>) -> Vec<(Option<usize>, ValueId)> {
    verify(p)
        .expect_err("must not verify")
        .into_iter()
        .map(|v| {
            assert_eq!(v.kind, ViolationKind::LocalEscape, "{v:?}");
            (v.instruction_index, v.value.unwrap())
        })
        .collect()
}

#[test]
fn the_verifier_rejects_core_that_lets_a_local_view_escape() {
    let slice = IrTy::Slice(Box::new(IrTy::Int));
    // Returning the parameter, or a view of it through a join.
    let p = local_fn(slice.clone(), |f, b, xs, span| {
        f.finish(b, span, Exit::Return(xs))
    });
    assert_eq!(escapes(&p), vec![(Some(0), ValueId(0))]);
    let p = local_fn(slice.clone(), |f, b, xs, span| {
        let v = subview(f, b, xs, span);
        let join = f.block(span, [(span, slice.clone())]);
        f.finish(
            b,
            span,
            Exit::Jump(core::Edge {
                target: join,
                args: vec![v],
            }),
        );
        let w = f.param(join, 0);
        f.finish(join, span, Exit::Return(w));
    });
    assert_eq!(escapes(&p).len(), 1);
    // Passing a view of it to a parameter that is not local.
    let p = local_fn(IrTy::Int, |f, b, xs, span| {
        let v = subview(f, b, xs, span);
        let n = f.emit(
            b,
            span,
            IrTy::Int,
            Op::Call {
                target: core::Callee::Direct(FnId(0)),
                args: vec![v],
                effects: Effects::default(),
            },
        );
        f.finish(b, span, Exit::Return(n));
    });
    assert_eq!(escapes(&p), vec![(Some(3), ValueId(3))]);
    // Reading through it, or copying it, leaves the borrow behind.
    let p = local_fn(IrTy::Array(Box::new(IrTy::Int)), |f, b, xs, span| {
        let v = subview(f, b, xs, span);
        let owned = f.emit(b, span, IrTy::Array(Box::new(IrTy::Int)), Op::Own(v));
        f.finish(b, span, Exit::Return(owned));
    });
    verify(&p).unwrap();
}

/// Calling a `local` closure does not let it escape, but what it returns can
/// still be borrowed (ADR 0405).
#[test]
fn a_local_closure_may_be_called_but_not_returned_through_its_result() {
    let program = |result: IrTy, param: IrTy| {
        let span = Span {
            file: 0,
            start: 0,
            end: 1,
        };
        let named = |name: &str| Named {
            name: name.into(),
            span,
        };
        let function = IrTy::Function(
            vec![param.clone()],
            Box::new(result.clone()),
            Effects::default(),
        );
        let params = [("f", function.clone()), ("xs", param.clone())];
        let mut f = core::Function::new(Signature {
            module: ModuleId(0),
            item: named("f"),
            params: params
                .iter()
                .map(|(name, ty)| Param {
                    item: named(name),
                    ty: ty.clone(),
                    local: true,
                })
                .collect(),
            result: result.clone(),
            effects: Effects::default(),
        });
        let entry = f.block(span, [(span, function), (span, param)]);
        let (callee, xs) = (f.param(entry, 0), f.param(entry, 1));
        let r = f.emit(
            entry,
            span,
            result,
            Op::Call {
                target: core::Callee::Closure(callee),
                args: vec![xs],
                effects: Effects::default(),
            },
        );
        f.finish(entry, span, Exit::Return(r));
        Program {
            source_file_count: 1,
            modules: vec![named("main")],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![f],
            groups: vec![],
        }
    };
    let slice = IrTy::Slice(Box::new(IrTy::Int));
    // f(n): Int
    verify(&program(IrTy::Int, IrTy::Int)).unwrap();
    // f(n) returns a capture that may be a view.
    let returned = escapes(&program(slice.clone(), IrTy::Int));
    assert_eq!(returned.len(), 1, "{returned:?}");
    // f(xs) gives a borrowed view to code that is not checked here.
    let passed = escapes(&program(IrTy::Int, slice));
    assert_eq!(passed, vec![(Some(0), ValueId(1))]);
}

#[test]
fn new_sequence_ops_are_type_checked_by_the_verifier() {
    let p = local_fn(IrTy::Int, |f, b, xs, span| {
        let one = f.emit(b, span, IrTy::Int, Op::Literal(Literal::Int(1)));
        // Updating a view is not allowed: views are read-only.
        f.emit(
            b,
            span,
            IrTy::Slice(Box::new(IrTy::Int)),
            Op::Update {
                source: xs,
                index: one,
                value: one,
            },
        );
        let n = f.emit(b, span, IrTy::Int, Op::ByteLength(xs));
        f.finish(b, span, Exit::Return(n));
    });
    let kinds: Vec<_> = verify(&p)
        .unwrap_err()
        .into_iter()
        .map(|v| v.kind)
        .collect();
    assert!(
        kinds
            .iter()
            .all(|k| matches!(k, ViolationKind::ShapeMismatch { .. })),
        "{kinds:?}"
    );
    assert_eq!(kinds.len(), 2);
}

#[test]
fn the_core_route_runs_sequence_programs_and_is_repeatable() {
    let src = format!("{ALIASES}\nfn main() {{ let r = joined(true) }}\n");
    let (legacy, core) = both_mains(&src);
    legacy.unwrap();
    assert_eq!(core.unwrap(), Literal::Unit);
    let exe = executable(ALIASES);
    let f = exe.function("rows_too").unwrap();
    let first = exe.call_shown(f, &[]).unwrap();
    assert_eq!(exe.call_shown(f, &[]).unwrap(), first);
}

fn hand_span() -> Span {
    Span {
        file: 0,
        start: 0,
        end: 1,
    }
}

fn hand_named(name: &str) -> Named {
    Named {
        name: name.into(),
        span: hand_span(),
    }
}

/// A signature of `(name, type, local)` parameters.
fn hand_sig(name: &str, params: &[(&str, IrTy, bool)], result: IrTy) -> Signature {
    Signature {
        module: ModuleId(0),
        item: hand_named(name),
        params: params
            .iter()
            .map(|(n, ty, local)| Param {
                item: hand_named(n),
                ty: ty.clone(),
                local: *local,
            })
            .collect(),
        result,
        effects: Effects::default(),
    }
}

fn hand_program(adts: Vec<Adt>, functions: Vec<core::Function>) -> Program<core::Function> {
    Program {
        source_file_count: 1,
        modules: vec![hand_named("main")],
        traits: vec![],
        operations: vec![],
        adts,
        functions,
        groups: vec![],
    }
}

fn record(name: &str, fields: Vec<(&str, IrTy)>) -> Adt {
    Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: hand_named(name),
        params: vec![],
        shape: Shape::Record(
            fields
                .into_iter()
                .map(|(n, ty)| Field {
                    item: hand_named(n),
                    ty,
                })
                .collect(),
        ),
        affine: false,
    }
}

/// `A0 { x: leaf }`, `An { l: A(n-1), r: A(n-1) }` up to `A32`, and
/// `f(local p: A32) -> A32 { p }`: a type DAG with `2^32` paths.
fn borrow_dag(leaf: IrTy) -> Program<core::Function> {
    let top = IrTy::Adt(AdtId(32), vec![]);
    let adts = (0..=32)
        .map(|n| {
            let name = format!("A{n}");
            if n == 0 {
                record(&name, vec![("x", leaf.clone())])
            } else {
                let prev = IrTy::Adt(AdtId(n - 1), vec![]);
                record(&name, vec![("l", prev.clone()), ("r", prev)])
            }
        })
        .collect();
    let span = hand_span();
    let mut f = core::Function::new(hand_sig("f", &[("p", top.clone(), true)], top.clone()));
    let b = f.block(span, [(span, top)]);
    f.finish(b, span, Exit::Return(f.param(b, 0)));
    hand_program(adts, vec![f])
}

#[test]
fn borrow_summaries_are_linear_on_a_dag_of_records() {
    // Before the per-ADT summary, each query walked all 2^32 paths.
    let start = std::time::Instant::now();
    verify(&borrow_dag(IrTy::Int)).unwrap();
    let p = borrow_dag(IrTy::Slice(Box::new(IrTy::Int)));
    assert_eq!(escapes(&p), vec![(Some(0), ValueId(0))]);
    let elapsed = start.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
}

#[test]
fn verifier_rejects_local_affine_return_and_nonlocal_forward_across_json_roundtrip() {
    let span = hand_span();
    let session_adt = Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: hand_named("Session"),
        params: vec![],
        shape: Shape::Record(vec![Field {
            item: hand_named("id"),
            ty: IrTy::Int,
        }]),
        affine: true,
    };
    let session_ty = IrTy::Adt(AdtId(0), vec![]);

    // 1. Direct return of a local affine record must fail Rust verifier even after JSON round-trip.
    let mut leak = core::Function::new(hand_sig(
        "leak",
        &[("h", session_ty.clone(), true)],
        session_ty.clone(),
    ));
    let b = leak.block(span, [(span, session_ty.clone())]);
    leak.finish(b, span, Exit::Return(leak.param(b, 0)));
    let prog = hand_program(vec![session_adt.clone()], vec![leak]);
    assert_eq!(escapes(&prog), vec![(Some(0), ValueId(0))]);
    let json = serde_json::to_string(&prog).unwrap();
    assert!(json.contains("\"affine\":true"), "{json}");
    let roundtripped: Program<core::Function> = serde_json::from_str(&json).unwrap();
    assert!(roundtripped.adts[0].affine);
    assert_eq!(escapes(&roundtripped), vec![(Some(0), ValueId(0))]);

    // 2. Forwarding a local affine record to an owning (non-local) parameter must fail Rust verifier.
    let mut take = core::Function::new(hand_sig(
        "take",
        &[("h", session_ty.clone(), false)],
        IrTy::Int,
    ));
    let tb = take.block(span, [(span, session_ty.clone())]);
    let tid = take.emit(
        tb,
        span,
        IrTy::Int,
        Op::Field(take.param(tb, 0), FieldId(0)),
    );
    take.finish(tb, span, Exit::Return(tid));

    let mut bad = core::Function::new(hand_sig(
        "bad",
        &[("h", session_ty.clone(), true)],
        IrTy::Int,
    ));
    let bb = bad.block(span, [(span, session_ty)]);
    let bh = bad.param(bb, 0);
    let res = bad.emit(
        bb,
        span,
        IrTy::Int,
        Op::Call {
            target: core::Callee::Direct(FnId(0)),
            args: vec![bh],
            effects: Effects::default(),
        },
    );
    bad.finish(bb, span, Exit::Return(res));
    let fwd_prog = hand_program(vec![session_adt], vec![take, bad]);
    assert_eq!(escapes(&fwd_prog), vec![(Some(0), ValueId(0))]);
}

/// `f(local xs: Slice[Int]) -> result` whose body builds an aggregate of
/// `xs` and returns it, over `adts` and the extra functions after it.
fn local_aggregate(
    adts: Vec<Adt>,
    result: IrTy,
    build: impl FnOnce(&mut core::Function, BlockId, ValueId, Span) -> ValueId,
    extra: Vec<core::Function>,
) -> Program<core::Function> {
    let span = hand_span();
    let slice = IrTy::Slice(Box::new(IrTy::Int));
    let mut f = core::Function::new(hand_sig("f", &[("xs", slice.clone(), true)], result));
    let b = f.block(span, [(span, slice)]);
    let xs = f.param(b, 0);
    let v = build(&mut f, b, xs, span);
    f.finish(b, span, Exit::Return(v));
    let mut functions = vec![f];
    functions.extend(extra);
    hand_program(adts, functions)
}

#[test]
fn the_verifier_rejects_a_local_view_escaping_inside_aggregates_and_closures() {
    let slice = IrTy::Slice(Box::new(IrTy::Int));
    // `[xs]`.
    let array = IrTy::Array(Box::new(slice.clone()));
    let p = local_aggregate(
        vec![],
        array.clone(),
        |f, b, xs, span| f.emit(b, span, array.clone(), Op::Array(vec![xs])),
        vec![],
    );
    assert_eq!(escapes(&p), vec![(Some(1), ValueId(1))]);
    // `Holder { v: xs }` and `Maybe.Some(xs)`.
    let holder = record("Holder", vec![("v", slice.clone())]);
    let maybe = Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: hand_named("Maybe"),
        params: vec![],
        shape: Shape::Enum(vec![
            (
                hand_named("Some"),
                vec![Field {
                    item: hand_named("0"),
                    ty: slice.clone(),
                }],
            ),
            (hand_named("None"), vec![]),
        ]),
        affine: false,
    };
    let held = IrTy::Adt(AdtId(0), vec![]);
    let p = local_aggregate(
        vec![holder],
        held.clone(),
        |f, b, xs, span| f.emit(b, span, held.clone(), Op::Record(vec![(FieldId(0), xs)])),
        vec![],
    );
    assert_eq!(escapes(&p), vec![(Some(1), ValueId(1))]);
    let some = IrTy::Adt(AdtId(0), vec![]);
    let p = local_aggregate(
        vec![maybe],
        some.clone(),
        |f, b, xs, span| f.emit(b, span, some.clone(), Op::Variant(VariantId(0), vec![xs])),
        vec![],
    );
    assert_eq!(escapes(&p), vec![(Some(1), ValueId(1))]);
    // `fn() { xs.len() }`: the environment and the closure over it.
    let lambda = FnId(1);
    let closure = IrTy::Function(vec![], Box::new(IrTy::Int), Effects::default());
    let span = hand_span();
    let mut g = core::Function::new(hand_sig(
        "<closure>",
        &[("$env", IrTy::Environment(lambda), false)],
        IrTy::Int,
    ));
    g.lifted = Some(core::LiftedKind::Lambda);
    g.captures = vec![slice.clone()];
    let b = g.block(span, [(span, IrTy::Environment(lambda))]);
    let env = g.param(b, 0);
    let v = g.emit(b, span, slice.clone(), Op::Capture(env, FieldId(0)));
    let n = g.emit(b, span, IrTy::Int, Op::Length(v));
    g.finish(b, span, Exit::Return(n));
    let p = local_aggregate(
        vec![],
        closure.clone(),
        |f, b, xs, span| {
            let env = f.emit(
                b,
                span,
                IrTy::Environment(lambda),
                Op::Environment(lambda, vec![xs]),
            );
            f.emit(b, span, closure.clone(), Op::Closure(lambda, env))
        },
        vec![g],
    );
    assert_eq!(escapes(&p), vec![(Some(2), ValueId(2))]);
    // `if c { xs } else { ys }` joined and returned: the join parameter
    // borrows from `xs` on one edge.
    let mut f = core::Function::new(hand_sig(
        "f",
        &[
            ("c", IrTy::Bool, false),
            ("xs", slice.clone(), true),
            ("ys", slice.clone(), false),
        ],
        slice.clone(),
    ));
    let b = f.block(
        span,
        [
            (span, IrTy::Bool),
            (span, slice.clone()),
            (span, slice.clone()),
        ],
    );
    let join = f.block(span, [(span, slice.clone())]);
    let (c, xs, ys) = (f.param(b, 0), f.param(b, 1), f.param(b, 2));
    f.finish(
        b,
        span,
        Exit::Branch {
            condition: c,
            then_: core::Edge {
                target: join,
                args: vec![xs],
            },
            else_: core::Edge {
                target: join,
                args: vec![ys],
            },
        },
    );
    let w = f.param(join, 0);
    f.finish(join, span, Exit::Return(w));
    let p = hand_program(vec![], vec![f]);
    assert_eq!(escapes(&p), vec![(Some(0), w)]);
}

const TOGETHER: &str = "fn first[T](xs: Array[T]) -> T { xs[0] }
fn twice[T](x: T, f: fn(T) -> T) -> T { f(f(x)) }
fn pair[T](x: T) -> Array[T] { [x].push(x) }
fn width(local v: Slice[Int]) -> Int { v.len() }
fn together() -> Array[Int] {
  let base = [1, 2, 3];
  let add = fn(xs: Array[Int]) { xs.push(first(base)) };
  let mut a = twice(base, add);
  let s = a.view(1, 3);
  a[0] = width(s) + first(pair(10));
  a
}
fn kept() -> Slice[Int] {
  let mut a = twice([1, 2], fn(xs: Array[Int]) { xs.push(9) });
  let s = a.as_slice();
  a[0] = 7;
  s
}
fn label() -> String {
  let bang = fn(s: String) { s + \"!\" };
  let t = twice(\"式\", bang);
  let v = t.as_view();
  first(pair(v.to_string())) + first([t])
}";

#[test]
fn generics_closures_and_sequences_run_together_on_the_core_vm() {
    // Monomorphized instances (ADR 0265), a closure capturing an array
    // (ADR 0267) and views that survive a later update (ADR 0268).
    assert_eq!(
        agree(TOGETHER, "together", &[], "together()"),
        "[12, 2, 3, 1, 1]"
    );
    assert_eq!(agree(TOGETHER, "kept", &[], "kept()"), "[1, 2, 9, 9]");
    assert_eq!(agree(TOGETHER, "label", &[], "label()"), "式!!式!!");
}

#[test]
fn a_closure_copies_a_mutable_binding_when_it_is_made() {
    // As on the evaluator, the environment holds the value at creation:
    // the later assignment is not seen.
    let src = "fn f() -> Int { let mut x = 1; let g = fn() { x }; x = 2; g() + x }";
    assert_eq!(agree(src, "f", &[], "f()"), "3");
}
