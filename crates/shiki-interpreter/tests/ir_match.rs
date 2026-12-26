//! ADTs and guarded `match` as Core decision trees (ADR 0266, #465): the
//! scrutinee is evaluated once, guards run in source order only after
//! their pattern matched, and every result and trap (code, span, message,
//! backtrace) equals the legacy evaluator's.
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
    lower_checked_to_core(&checked).unwrap_or_else(|e| {
        panic!(
            "{e}: {:?}",
            src.get(e.span.start..e.span.end).unwrap_or_default()
        )
    })
}

fn executable(src: &str) -> Executable {
    let core = lowered(src);
    compile(&verify(&core).expect("lowered Core IR must verify")).unwrap()
}

fn show(l: Literal) -> String {
    match l {
        Literal::Unit => "()".into(),
        Literal::Int(i) => i.to_string(),
        Literal::Bool(b) => b.to_string(),
        Literal::F64(bits) => f64::from_bits(bits).to_string(),
        Literal::Char(c) => c.to_string(),
    }
}

/// `expr` after the functions of `src` on the legacy evaluator.
fn legacy(src: &str, expr: &str) -> Result<String, Diagnostic> {
    let src = format!("{src}\nfn main() effects {{ Console }} {{ println({expr}) }}\n");
    let ast = parse(&src).unwrap();
    let mut out = Vec::new();
    check(&ast).unwrap().run(&mut out)?;
    Ok(String::from_utf8(out).unwrap().trim_end().to_owned())
}

/// `f(args)` on the Core path agrees with the evaluator's value of `expr`.
fn agree(exe: &Executable, src: &str, f: &str, args: &[i64]) -> i64 {
    let literals: Vec<_> = args.iter().map(|a| Literal::Int(*a)).collect();
    let value = exe.call(exe.function(f).unwrap(), &literals).unwrap();
    let call = format!(
        "{f}({})",
        args.iter()
            .map(|a| if *a == i64::MAX {
                "Int.MAX".to_owned()
            } else {
                a.to_string()
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(show(value), legacy(src, &call).unwrap(), "{call}");
    match value {
        Literal::Int(i) => i,
        other => panic!("{other:?}"),
    }
}

/// `main` of `src` traps identically on both paths (frame for frame).
fn same_trap(src: &str) -> Diagnostic {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut out = Vec::new();
    let legacy = checked.run(&mut out).unwrap_err();
    let core = prepare_main(&checked).unwrap().run().unwrap_err();
    assert_eq!(
        (legacy.code, legacy.span, &legacy.message),
        (core.code, core.span, &core.message)
    );
    assert_eq!(legacy.backtrace, core.backtrace);
    core
}

fn instructions(f: &core::Function) -> impl Iterator<Item = &core::Instruction> {
    f.blocks.iter().flat_map(|b| &b.instructions)
}

fn function<'p>(p: &'p Program<core::Function>, name: &str) -> (FnId, &'p core::Function) {
    let i = p
        .functions
        .iter()
        .position(|f| f.signature.item.name == name)
        .unwrap();
    (FnId(i), &p.functions[i])
}

#[test]
fn exhaustive_alternatives_reorder_bindings_and_fall_through_once() {
    let src = r#"enum Side { Left(Int, Int), Right(Int, Int) }
fn unpack(n: Int) -> Int {
  let s = if n > 0 { Side.Left(n, 2) } else { Side.Right(3, n) }
  let Side.Left(x, y) | Side.Right(y, x) = s
  x * 10 + y
}
fn pick(n: Int) -> Int {
  let s = if n > 0 { Side.Left(n, 2) } else { Side.Right(3, n) }
  match s {
    Side.Left(x, y) | Side.Right(y, x) if x > -2 => x * 10 + y,
    Side.Left(_, x) | Side.Right(x, _) => -x,
  }
}"#;
    let exe = executable(src);
    for (n, expected) in [(1, 12), (0, 3), (-1, -7), (-2, -3)] {
        assert_eq!(agree(&exe, src, "pick", &[n]), expected);
        assert_eq!(
            agree(&exe, src, "unpack", &[n]),
            n * 10 + if n > 0 { 2 } else { 3 }
        );
    }
}

#[test]
fn character_literals_preserve_guards_and_default_arms() {
    let src = "fn classify(c: Char, x: Int) -> Int {
  match c { '式' if x > 0 => 1, '式' => 2, 'a' => 3, _ => 4 }
}";
    let exe = executable(src);
    let f = exe.function("classify").unwrap();
    for (c, x) in [('式', 1), ('式', 0), ('a', 0), ('x', 0)] {
        let value = exe.call(f, &[Literal::Char(c), Literal::Int(x)]).unwrap();
        assert_eq!(
            show(value),
            legacy(src, &format!("classify('{c}', {x})")).unwrap()
        );
    }
}

const NESTED: &str = "fn scrutinee(n: Int) -> Option[Result[Int, Int]] {
  if n == 0 { None } else { if n > 0 { Some(Ok(n)) } else { Some(Err(n)) } }
}
fn classify(n: Int, k: Int, m: Int) -> Int {
  match scrutinee(n) {
    Some(Ok(x)) if x > 100 => 1,
    Some(Ok(x)) if x / k > 2 => 2,
    Some(Ok(x)) if x * m > 50 => 3,
    Some(Ok(x)) => 4 + x,
    Some(Err(e)) if e < -10 => 5,
    Some(Err(e)) => 6 - e,
    None => 7,
  }
}
";

#[test]
fn nested_option_result_evaluates_the_scrutinee_once() {
    let core = lowered(NESTED);
    let (scrutinee, _) = function(&core, "scrutinee");
    let (_, classify) = function(&core, "classify");
    // One call of the scrutinee, in the entry block, switched on once; the
    // payloads arrive as case block parameters, never by re-testing.
    let calls: Vec<_> = instructions(classify)
        .filter(|i| matches!(&i.op, Op::Call { target: core::Callee::Direct(f), .. } if *f == scrutinee))
        .collect();
    assert_eq!(calls.len(), 1);
    assert!(
        classify.blocks[0]
            .instructions
            .iter()
            .any(|i| i.result.id == calls[0].result.id)
    );
    let value = calls[0].result.id;
    let switches = classify
        .blocks
        .iter()
        .filter(|b| matches!(&b.terminator.as_ref().unwrap().kind, Exit::Switch { value: v, .. } if *v == value))
        .count();
    assert_eq!(switches, 1);
    assert!(!instructions(classify).any(|i| matches!(i.op, Op::IsVariant(..))));
    let text = dump_core(&core);
    assert_eq!(text, dump_core(&lowered(NESTED)), "deterministic dump");
    assert_eq!(text.matches("call f0(").count(), 1);
}

#[test]
fn guards_run_in_source_order_after_their_pattern() {
    let exe = executable(NESTED);
    let max = i64::MAX;
    // Arm 1 is chosen: arm 2's `x / k` with k = 0 never runs.
    assert_eq!(agree(&exe, NESTED, "classify", &[200, 0, max]), 1);
    // Arm 2 is chosen: arm 3's overflowing `x * m` never runs.
    assert_eq!(agree(&exe, NESTED, "classify", &[5, 1, max]), 2);
    // Every guard false: the unguarded arm 4 binds the same payload.
    assert_eq!(agree(&exe, NESTED, "classify", &[2, 1, 1]), 6);
    assert_eq!(agree(&exe, NESTED, "classify", &[-20, 0, max]), 5);
    assert_eq!(agree(&exe, NESTED, "classify", &[-3, 0, max]), 9);
    assert_eq!(agree(&exe, NESTED, "classify", &[0, 0, max]), 7);

    let classify = exe.function("classify").unwrap();
    let call = |args: [i64; 3]| {
        exe.call(classify, &args.map(Literal::Int))
            .expect_err("guard traps")
    };
    // Arm 1's guard is false, so arm 2's guard runs and divides by zero;
    // arm 3's guard (which would overflow) is never reached.
    let d = call([5, 0, max]);
    assert_eq!((d.code, d.span), ("SHK-R002", site(NESTED, "x / k")));
    // Arm 2's guard is false: arm 3's guard is reached and overflows.
    let d = call([2, 1, max]);
    assert_eq!((d.code, d.span), ("SHK-R001", site(NESTED, "x * m")));
    for args in ["5, 0, 1", "2, 1, Int.MAX"] {
        let src = format!("{NESTED}fn main() {{ let r = classify({args}) }}\n");
        let d = same_trap(&src);
        let frames = &d.backtrace.as_ref().unwrap().frames;
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].span, site(&src, &format!("classify({args})")));
    }
}

const TUPLES: &str = "fn build(tag: Int, a: Int, b: Int) -> Result[(Option[Int], Int), Bool] {
  if tag == 0 { Ok((Some(a), b)) } else { if tag == 1 { Ok((None, b)) } else { Err(tag == 2) } }
}
fn pick(r: Result[(Option[Int], Int), Bool], d: Int) -> Int {
  match r {
    Ok((Some(a), 0)) => a,
    Ok((Some(a), b)) if a / d > b => a - b,
    Ok((None, b)) if b > 0 => b,
    Ok((_, b)) => -b,
    Err(true) => 100,
    Err(false) => 200,
  }
}
fn run(tag: Int, a: Int, b: Int, d: Int) -> Int { pick(build(tag, a, b), d) }
";

#[test]
fn result_of_tuple_with_option_and_literals() {
    let exe = executable(TUPLES);
    for (args, want) in [
        ([0, 5, 0, 0], 5),
        ([0, 9, 2, 1], 7),
        ([0, 1, 2, 1], -2),
        ([1, 0, 3, 0], 3),
        ([1, 0, -4, 0], 4),
        ([2, 0, 0, 0], 100),
        ([3, 0, 0, 0], 200),
    ] {
        assert_eq!(agree(&exe, TUPLES, "run", &args), want, "{args:?}");
    }
    // The literal `0` fails, so the guard of the next arm divides by zero.
    let src = format!("{TUPLES}fn main() {{ let r = run(0, 5, 3, 0) }}\n");
    let d = same_trap(&src);
    assert_eq!((d.code, d.span), ("SHK-R002", site(&src, "a / d")));
    let core = lowered(TUPLES);
    let (_, pick) = function(&core, "pick");
    // The tuple is taken apart by fields once per path, never switched on.
    assert!(instructions(pick).any(|i| matches!(i.op, Op::Field(..))));
}

const SHAPES: &str = "struct Point { x: Int, y: Int }
enum Shape { Dot, Circle(Int), Rect { w: Int, h: Int }, Line(Point, Point) }
fn make(k: Int, a: Int, b: Int) -> Shape {
  if k == 0 { Shape.Dot } else { if k == 1 { .Circle(a) } else { if k == 2 { Shape.Rect { w: a, h: b } } else {
    if k == 3 { .Rect { h: b, w: a } } else { .Line(Point { x: a, y: b }, Point { y: a, x: b }) }
  } } }
}
fn area(s: Shape) -> Int {
  match s {
    .Dot => 0,
    .Circle(0) => -1,
    .Circle(r) if if r < -5 { return -5 } else { r < 0 } => -100,
    Shape.Circle(r) => 3 * r * r,
    .Rect { w, h: 0 } => w,
    Rect { w, h } => w * h,
    .Line(Point { x: 0, y }, p) => y + p.x,
    .Line(a, Point { x, y }) => a.x - x + a.y - y,
  }
}
fn measure(k: Int, a: Int, b: Int) -> Int { area(make(k, a, b)) }
fn early(n: Int) -> Int {
  let p = Point { x: n, y: n + 1 }
  let Point { x, y } = p
  match x {
    0 => return 10,
    1 if y == 2 => 20,
    _ => { if x > 100 { return 30 } else { x * 2 + y % 3 } },
  }
}
";

#[test]
fn user_structs_and_enums_with_every_variant_form() {
    let exe = executable(SHAPES);
    for (args, want) in [
        ([0, 0, 0], 0),
        ([1, 0, 0], -1),
        ([1, -3, 0], -100),
        ([1, -9, 0], -5),
        ([1, 4, 0], 48),
        ([2, 6, 0], 6),
        ([2, 6, 7], 42),
        ([3, 6, 7], 42),
        ([4, 0, 5], 10),
        ([4, 3, 5], 0),
        ([4, 9, 2], 0),
    ] {
        assert_eq!(agree(&exe, SHAPES, "measure", &args), want, "{args:?}");
    }
    for (n, want) in [(0, 10), (1, 20), (2, 4), (200, 30), (-7, -14)] {
        assert_eq!(agree(&exe, SHAPES, "early", &[n]), want);
    }
    let src = format!("{SHAPES}fn main() {{ let r = measure(1, 3037000500, 0) }}\n");
    let d = same_trap(&src);
    assert_eq!((d.code, d.span), ("SHK-R001", site(&src, "3 * r * r")));
}

const GENERIC: &str = "struct Pair[A, B] { a: A, b: B }
enum Either[L, R] { Left(L), Right(R) }
enum List { Nil, Cons(Int, List) }
fn side(e: Either[Pair[Int, Bool], Int]) -> Int {
  match e {
    Left(Pair { a, b: true }) => a,
    Left(Pair { a, .. }) => -a,
    Right(n) if n % 2 == 0 && n != 0 || n == -1 => n / 2,
    Right(_) => 0,
  }
}
fn sum(l: List) -> Int {
  match l { List.Nil => 0, List.Cons(h, t) => h + sum(t) }
}
fn count(n: Int) -> List { if n == 0 { List.Nil } else { List.Cons(n, count(n - 1)) } }
fn go(k: Int, n: Int) -> Int {
  let flag = !(k == 1)
  if k == 0 || k == 1 { side(Either.Left(Pair { a: n, b: flag })) } else {
    if k == 2 { side(Either.Right(n)) } else { sum(count(n)) }
  }
}
fn is_some(o: Option[Int]) -> Int {
  let Some(v) = o else { return -1 }
  if o is Some(0) { 100 } else { v }
}
fn opt(n: Int) -> Int { is_some(if n < 0 { None } else { Some(n) }) }
";

#[test]
fn generic_instances_recursion_let_else_and_is() {
    let exe = executable(GENERIC);
    for (args, want) in [
        ([0, 7], 7),
        ([1, 7], -7),
        ([2, 8], 4),
        ([2, 0], 0),
        ([2, -1], 0),
        ([2, 7], 0),
        ([3, 10], 55),
    ] {
        assert_eq!(agree(&exe, GENERIC, "go", &args), want, "{args:?}");
    }
    for (n, want) in [(-4, -1), (0, 100), (6, 6)] {
        assert_eq!(agree(&exe, GENERIC, "opt", &[n]), want);
    }
    let core = lowered(GENERIC);
    // Generic declarations keep their parameters; Core uses closed instances.
    let pair = core.adts.iter().find(|a| a.item.name == "Pair").unwrap();
    assert_eq!(pair.params.len(), 2);
    let (_, side) = function(&core, "side");
    assert!(matches!(&side.signature.params[0].ty, IrTy::Adt(_, args) if args.len() == 2));
}

#[test]
fn match_without_adts_keeps_the_program_free_of_declarations() {
    let src = "fn f(n: Int, b: Bool) -> Int {
  match n {
    0 if b => 1,
    0 => 2,
    -5 => 3,
    k if k > 10 => k - 10,
    _ => if b { 4 } else { 5 },
  }
}
fn g(b: Bool) -> Int { match b { true => 1, false => 0 } }
";
    let core = lowered(src);
    assert!(core.adts.is_empty());
    let exe = executable(src);
    let f = exe.function("f").unwrap();
    for (n, b) in [
        (0, true),
        (0, false),
        (-5, true),
        (20, false),
        (7, true),
        (7, false),
    ] {
        let v = exe.call(f, &[Literal::Int(n), Literal::Bool(b)]).unwrap();
        assert_eq!(show(v), legacy(src, &format!("f({n}, {b})")).unwrap());
    }
    let g = exe.function("g").unwrap();
    for b in [true, false] {
        let v = exe.call(g, &[Literal::Bool(b)]).unwrap();
        assert_eq!(show(v), legacy(src, &format!("g({b})")).unwrap());
    }
}

#[test]
fn scalar_operators_short_circuit_and_trap_like_the_evaluator() {
    let src = "fn ops(a: Int, b: Int) -> Int {
  let c = a - b * 2
  let d = if a != 0 && b / a > 1 || !(a <= b) { -c } else { a % (b + 1) }
  if d >= 0 { d } else { 0 - d }
}
";
    let exe = executable(src);
    for args in [[1, 5], [0, 3], [4, 1], [-3, 2], [3, 3]] {
        agree(&exe, src, "ops", &args);
    }
    // `b / a` is skipped when `a == 0`; `a % (b + 1)` traps when b = -1
    // and the condition is false.
    for (args, span, code) in [
        ("-2, -1", "a % (b + 1)", "SHK-R002"),
        (
            "-9223372036854775807, 9223372036854775807",
            "b * 2",
            "SHK-R001",
        ),
    ] {
        let main = format!("{src}fn main() {{ let r = ops({args}) }}\n");
        let d = same_trap(&main);
        assert_eq!((d.code, d.span), (code, site(&main, span)));
    }
    let neg = "fn neg(a: Int) -> Int { -a }\nfn main() { let r = neg(Int.MIN) }\n";
    let d = same_trap(neg);
    assert_eq!((d.code, d.span), ("SHK-R001", site(neg, "-a")));
}

#[test]
fn unsupported_patterns_are_located_before_execution() {
    for (src, s) in [
        (
            "fn f(n: Int) -> Int { match n { 1..=5 => 0, _ => 1 } }",
            "1..=5",
        ),
        (
            "fn f(o: Option[Int]) -> Int { match o { x @ Some(_) => 0, _ => 1 } }",
            "x @ Some(_)",
        ),
    ] {
        let p = parse(src).unwrap();
        let err = lower_checked_to_core(&check(&p).unwrap()).unwrap_err();
        assert_eq!(err.span, site(src, s), "{src}: {err}");
    }
}

/// A guarded match over `n` Bool columns, one guarded arm per column: each
/// failing guard re-tests the columns below it, so the tree doubles with
/// every column.
fn guarded_columns(n: usize) -> String {
    let params: Vec<String> = (0..n).map(|i| format!("c{i}: Bool")).collect();
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let mut arms = String::new();
    for i in 0..n {
        let pats: Vec<&str> = (0..n).map(|j| if j == i { "true" } else { "_" }).collect();
        arms.push_str(&format!("    ({}) if k > {i} => {i},\n", pats.join(", ")));
    }
    format!(
        "fn wide({}, k: Int) -> Int {{\n  match ({}) {{\n{arms}    _ => -1,\n  }}\n}}\n",
        params.join(", "),
        names.join(", ")
    )
}

#[test]
fn a_pathological_decision_tree_hits_a_deterministic_ceiling() {
    // Small enough: lowered and verified.
    executable(&guarded_columns(4));
    let src = guarded_columns(16);
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    for _ in 0..2 {
        let err = lower_checked_to_core(&checked).unwrap_err();
        assert_eq!(err.feature, "match decision tree too large");
        assert_eq!(err.span.start, site(&src, "match").start);
    }
}
