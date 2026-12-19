//! Monomorphization and trait dispatch on the Core path (ADR 0265, #464):
//! each reachable `(function, type arguments)` pair becomes exactly one Core
//! function, static trait calls become direct calls, trait object calls stay
//! `Callee::Dyn`, and every value, trap and backtrace equals the evaluator's.
use shiki_interpreter::{
    check,
    ir::{
        core::{Callee, Instance, Op},
        *,
    },
};
use shiki_syntax::{Diagnostic, Span, parse};

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap();
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

fn lowered(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    lower_checked_to_core(&check(&ast).unwrap()).unwrap()
}

fn executable(core: &Program<core::Function>) -> Executable {
    compile(&verify(core).expect("monomorphized Core IR must verify")).unwrap()
}

fn names(core: &Program<core::Function>) -> Vec<&str> {
    core.functions
        .iter()
        .map(|f| f.signature.item.name.as_str())
        .collect()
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

/// The legacy evaluator's printed value of `expr` after the items of `src`.
fn legacy_value(src: &str, expr: &str) -> String {
    let src = format!("{src}\nfn main() effects {{ Console }} {{ println({expr}) }}\n");
    let ast = parse(&src).unwrap();
    let mut out = Vec::new();
    check(&ast).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap().trim_end().to_owned()
}

/// Call `f` on the Core path and compare with the evaluator's `expr`.
fn agree(src: &str, f: &str, args: &[Literal], expr: &str) -> Literal {
    let exe = executable(&lowered(src));
    let value = exe.call(exe.function(f).unwrap(), args).unwrap();
    assert_eq!(show(value), legacy_value(src, expr), "{f}{args:?}");
    value
}

/// `main` of `src` must fail identically on both paths.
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

fn calls(core: &Program<core::Function>) -> impl Iterator<Item = &Callee> {
    core.functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match &i.op {
            Op::Call { target, .. } => Some(target),
            _ => None,
        })
}

const GENERIC: &str = "fn id[T](x: T) -> T { x }
fn pick[T](c: Bool, a: T, b: T) -> T { if c { a } else { b } }
fn unused[T](x: T) -> T { x }
fn ints(x: Int) -> Int { id(x) + pick(false, 1, x) }
fn bools(b: Bool) -> Bool { pick(b, id(false), id[Bool](true)) }
fn units() { id(()) }";

#[test]
fn each_type_argument_gets_one_deterministic_instance() {
    let core = lowered(GENERIC);
    // Roots in declaration order, then instances in discovery order.
    assert_eq!(
        names(&core),
        ["ints", "bools", "units", "id", "pick", "id", "pick", "id"]
    );
    let instances: Vec<_> = core.functions.iter().map(|f| f.instance.clone()).collect();
    let at = |source, types: &[IrTy]| {
        Some(Instance {
            source: FnId(source),
            types: types.to_vec(),
        })
    };
    assert_eq!(
        instances,
        [
            None,
            None,
            None,
            at(0, &[IrTy::Int]),
            at(1, &[IrTy::Int]),
            at(0, &[IrTy::Bool]),
            at(1, &[IrTy::Bool]),
            at(0, &[IrTy::Unit]),
        ]
    );
    // The never-called template is not emitted, and the text is stable.
    assert!(!names(&core).contains(&"unused"));
    let text = dump_core(&core);
    assert_eq!(text, dump_core(&lowered(GENERIC)));
    assert!(text.contains("fn f3 m0 \"id\" @0:3..5 -> Int !{}\n  instance h0 [Int]\n"));
    assert!(text.contains("  instance h1 [Bool]\n"));
    assert!(text.contains("  instance h0 [Unit]\n"));
    assert_eq!(
        agree(GENERIC, "ints", &[Literal::Int(4)], "ints(4)"),
        Literal::Int(8)
    );
    for b in [true, false] {
        agree(
            GENERIC,
            "bools",
            &[Literal::Bool(b)],
            &format!("bools({b})"),
        );
    }
    agree(GENERIC, "units", &[], "units()");
}

const RECURSIVE: &str = "fn count[T](done: Bool, x: T, n: Int) -> Int {
  if done { n } else { count(true, x, n + 1) }
}
fn ping[T](go: Bool, x: T, n: Int) -> Int { if go { pong(x, n + 1) } else { n } }
fn pong[T](x: T, n: Int) -> Int { ping(false, x, n + 10) }
fn run(b: Bool) -> Int { count(false, b, 0) + count(b, 1, 5) + ping(true, (), 0) + ping(b, 7, 1) }";

#[test]
fn recursive_instances_are_registered_before_their_bodies() {
    let core = lowered(RECURSIVE);
    assert_eq!(
        names(&core),
        ["run", "count", "count", "ping", "ping", "pong", "pong"]
    );
    // `count[Bool]` calls itself: the same FnId, no second copy.
    let count_bool = &core.functions[1];
    assert_eq!(count_bool.instance.as_ref().unwrap().types, [IrTy::Bool]);
    let self_calls = count_bool
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| {
            matches!(
                i.op,
                Op::Call {
                    target: Callee::Direct(FnId(1)),
                    ..
                }
            )
        })
        .count();
    assert_eq!(self_calls, 1);
    // Mutual recursion closes over the already registered pair.
    let text = dump_core(&core);
    assert!(text.contains("fn f5 m0 \"pong\""));
    assert!(text.contains("call f3(v"));
    for b in [true, false] {
        agree(RECURSIVE, "run", &[Literal::Bool(b)], &format!("run({b})"));
    }
    // Unbounded generic recursion stops at the evaluator's depth limit.
    let spin =
        "fn spin[T](x: T, n: Int) -> Int { spin(x, n + 1) }\nfn main() { let r = spin(true, 0) }\n";
    let d = same_trap(spin);
    assert_eq!((d.code, d.span), ("SHK-R005", site(spin, "spin")));
    assert_eq!(names(&lowered(spin)), ["main", "spin"]);
}

#[test]
fn unreachable_functions_are_omitted_from_reachable_roots() {
    let src = "fn id[T](x: T) -> T { x }
fn helper() -> Int { id(1) }
fn main() { let b = id(true) }";
    let core = lowered(src);
    assert_eq!(names(&core), ["helper", "main", "id", "id"]);
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let reachable = lower_reachable(&checked, &["main"]).unwrap();
    assert_eq!(names(&reachable), ["main", "id"]);
    assert_eq!(
        reachable.functions[1].instance.as_ref().unwrap().types,
        [IrTy::Bool]
    );
    verify(&reachable).unwrap();
    assert_eq!(
        lower_reachable(&checked, &["missing"]).unwrap_err().feature,
        "missing root"
    );
}

const SCORE: &str = "trait Score {
  fn score(self: Self) -> Int
  fn twice(self: Self) -> Int { self.score() + self.score() }
}
impl Score for Int {
  fn score(self: Self) -> Int { self + 1 }
}
impl Score for Bool {
  fn score(self: Self) -> Int { if self { 10 } else { 20 } }
}
";

#[test]
fn static_trait_calls_resolve_to_direct_calls() {
    let src = format!(
        "{SCORE}trait Show {{ fn show(self: Self) -> Int }}
impl[T: Score] Show for T {{
  fn show(self: Self) -> Int {{ self.score() + 100 }}
}}
fn apply[T: Score](x: T) -> Int {{ x.twice() + x.score() }}
fn only[T: Score](x: T) -> Int {{ x.score() }}
fn direct(b: Bool) -> Int {{ 3.score() + b.twice() + apply(4) + apply(b) + 1.show() + b.show() }}"
    );
    let core = lowered(&src);
    assert!(calls(&core).all(|c| matches!(c, Callee::Direct(_))));
    // No object was formed, so no method declaration is emitted.
    assert!(core.functions.iter().all(|f| !f.blocks.is_empty()));
    let names = names(&core);
    for expected in ["Int.score", "Bool.twice", "Int.twice", "Bool.score"] {
        assert_eq!(
            names.iter().filter(|n| **n == expected).count(),
            1,
            "{expected} in {names:?}"
        );
    }
    assert_eq!(names.iter().filter(|n| **n == "apply").count(), 2);
    // One blanket instance per receiver type; its frame is named after the
    // trait, as the evaluator names methods of the owner `*`.
    assert_eq!(names.iter().filter(|n| **n == "Show.show").count(), 2);
    for b in [true, false] {
        agree(&src, "direct", &[Literal::Bool(b)], &format!("direct({b})"));
    }
    // A trap in an impl method called through a bound. (A default body
    // inherited by several impls has no stable frame name in the evaluator,
    // which picks one owner from a hash map; Core names it after the
    // receiver, see ADR 0265.)
    let trap = format!("{src}\nfn main() {{ let r = only(Int.MAX) + 1.show() }}\n");
    let d = same_trap(&trap);
    assert_eq!((d.code, d.span), ("SHK-R001", site(&trap, "self + 1")));
    let frames: Vec<_> = d
        .backtrace
        .unwrap()
        .frames
        .iter()
        .map(|f| f.function.clone())
        .collect();
    assert_eq!(frames, ["Int.score", "only", "main"]);
    let blanket = format!("{src}\nfn main() {{ let r = Int.MAX.show() }}\n");
    let d = same_trap(&blanket);
    assert_eq!(d.span, site(&blanket, "self + 1"));
    let frames: Vec<_> = d
        .backtrace
        .unwrap()
        .frames
        .iter()
        .map(|f| f.function.clone())
        .collect();
    assert_eq!(frames, ["Int.score", "Show.show", "main"]);
}

const OBJECTS: &str = "fn boxed(x: Int) -> dyn Score { x }
fn wrap[S: Score](s: S) -> dyn Score { s }
fn pick(b: Bool) -> dyn Score { if b { b } else { 5 } }
fn by_bound[S: Score](s: S) -> Int { s.score() }
fn via(s: dyn Score) -> Int { s.twice() + s.score() }
fn first(s: dyn Score) -> Int { s.score() }
fn total(b: Bool) -> Int {
  let s: dyn Score = b
  // The checker instantiates T = dyn Score here and coerces the argument.
  let t: dyn Score = ident(true)
  via(boxed(1)) + via(s) + via(pick(b)) + via(wrap(2)) + by_bound(pick(true)) + s.twice() + first(t)
}
fn ident[T](x: T) -> T { x }
";

#[test]
fn trait_objects_dispatch_dynamically_across_implementations() {
    let src = format!("{SCORE}{OBJECTS}");
    let core = lowered(&src);
    let verified = verify(&core).unwrap();
    let text = dump_core(verified.program());
    // Declarations are bodiless, after the roots, in trait order.
    let decls: Vec<_> = core
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| f.blocks.is_empty())
        .map(|(i, f)| (i, f.signature.item.name.as_str()))
        .collect();
    assert_eq!(
        decls.iter().map(|d| d.1).collect::<Vec<_>>(),
        ["score", "twice"]
    );
    let (score, twice) = (decls[0].0, decls[1].0);
    assert!(text.contains(&format!("call dyn v0.f{twice}() !{{}} [trap]")));
    assert!(text.contains(&format!("call dyn v0.f{score}() !{{}} [trap]")));
    // `S = dyn Score` satisfies its own bound: the call stays dynamic.
    assert!(text.contains("  instance h3 [dyn tr0]\n"));
    let make: Vec<_> = core
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match &i.op {
            Op::MakeDyn { methods, .. } => Some(methods.clone()),
            _ => None,
        })
        .collect();
    let tables: std::collections::BTreeSet<_> = make.iter().cloned().collect();
    assert_eq!(tables.len(), 2, "one table per implementing type");
    for table in &tables {
        let n: Vec<_> = table
            .iter()
            .map(|f| core.functions[f.0].signature.item.name.as_str())
            .collect();
        assert!(n == ["Int.score", "Int.twice"] || n == ["Bool.score", "Bool.twice"]);
    }
    assert!(calls(&core).any(|c| matches!(c, Callee::Dyn { .. })));
    for b in [true, false] {
        agree(&src, "total", &[Literal::Bool(b)], &format!("total({b})"));
    }
    // Trap inside an implementation reached only through the object.
    let trap = format!("{src}fn main() {{ let s: dyn Score = Int.MAX\n  let r = first(s) }}\n");
    let d = same_trap(&trap);
    assert_eq!((d.code, d.span), ("SHK-R001", site(&trap, "self + 1")));
    let frames = d.backtrace.unwrap().frames;
    assert_eq!(frames[0].function, "Int.score");
    let call = trap.find("fn first").unwrap();
    let call = call + trap[call..].find("s.score()").unwrap();
    assert_eq!(
        (frames[1].function.as_str(), frames[1].span.start),
        ("first", call)
    );
    // Running again rebuilds every frame and table.
    let ast = parse(&trap).unwrap();
    let checked = check(&ast).unwrap();
    let main = prepare_main(&checked).unwrap();
    let (first, again) = (main.run().unwrap_err(), main.run().unwrap_err());
    assert_eq!((first.span, first.backtrace), (again.span, again.backtrace));
}

#[test]
fn verifier_checks_tables_and_object_calls() {
    let src = format!("{SCORE}{OBJECTS}");
    let mut core = lowered(&src);
    let (f, b, i) = core
        .functions
        .iter()
        .enumerate()
        .find_map(|(f, func)| {
            func.blocks.iter().enumerate().find_map(|(b, block)| {
                block
                    .instructions
                    .iter()
                    .position(|i| matches!(i.op, Op::MakeDyn { .. }))
                    .map(|i| (f, b, i))
            })
        })
        .unwrap();
    let Op::MakeDyn { methods, .. } = &mut core.functions[f].blocks[b].instructions[i].op else {
        unreachable!()
    };
    methods.pop();
    let violations = verify(&core).unwrap_err();
    assert!(
        violations.iter().any(|v| v.kind
            == ViolationKind::ArityMismatch {
                expected: 2,
                found: 1
            }),
        "{violations:?}"
    );
    // An object call must target a declaration, not an implementation.
    let mut core = lowered(&src);
    let body = core
        .functions
        .iter()
        .position(|f| f.signature.item.name == "Int.score")
        .unwrap();
    for func in &mut core.functions {
        for block in &mut func.blocks {
            for inst in &mut block.instructions {
                if let Op::Call {
                    target: Callee::Dyn { method, .. },
                    ..
                } = &mut inst.op
                {
                    *method = FnId(body);
                }
            }
        }
    }
    let violations = verify(&core).unwrap_err();
    assert!(violations.iter().any(|v| matches!(
        v.kind,
        ViolationKind::ShapeMismatch {
            expected: "trait method declaration",
            ..
        }
    )));
}

/// Monomorphize `src` from its default roots, twice, and return the error
/// both runs must agree on.
fn mono_error(src: &str) -> Unsupported {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let (hir, traits) = lower_to_hir_with_traits(&checked).unwrap();
    let first = monomorphize(&hir, &traits, &roots(&hir, &traits)).unwrap_err();
    let again = monomorphize(&hir, &traits, &roots(&hir, &traits)).unwrap_err();
    assert_eq!(first, again, "deterministic");
    assert_eq!(lower_checked_to_core(&checked).unwrap_err(), first);
    first
}

#[test]
fn polymorphic_recursion_stops_at_deterministic_ceilings() {
    // Each step instantiates the next deeper function type: depth ceiling.
    let grow = "fn grow[T](b: Bool, x: T) -> Int { if b { 0 } else { grow(b, fn() { x }) } }
fn main() { let r = grow(true, 1) }";
    let e = mono_error(grow);
    assert_eq!(e.feature, "instance type depth");
    assert_eq!(e.span, site(grow, "grow(b, fn() { x })"));
    // Mutual recursion through two templates grows the same way.
    let mutual = "fn ping[T](b: Bool, x: T) -> Int { if b { 0 } else { pong(b, fn() { x }) } }
fn pong[T](b: Bool, x: T) -> Int { ping(b, fn() { x }) }
fn main() { let r = ping(true, 1) }";
    let e = mono_error(mutual);
    assert_eq!(e.feature, "instance type depth");
    assert!(
        [
            site(mutual, "pong(b, fn() { x })"),
            site(mutual, "ping(b, fn() { x })")
        ]
        .contains(&e.span)
    );
    // A shallow type that doubles at every step: size ceiling.
    let wide =
        "fn wide[T](b: Bool, x: T) -> Int { if b { 0 } else { wide(b, fn(p: T, q: T) { x }) } }
fn main() { let r = wide(true, 1) }";
    assert_eq!(mono_error(wide).feature, "instance type size");
    // Two growing calls per step: the instance count ceiling comes first.
    let branch = "fn tree[T](b: Bool, x: T) -> Int {
  if b { 0 } else { tree(b, fn() { x }) + tree(b, fn(p: Int) { x }) }
}
fn main() { let r = tree(true, 1) }";
    assert_eq!(mono_error(branch).feature, "instance count");
    const { assert!(MAX_INSTANCES < 1 << MAX_TYPE_DEPTH && MAX_TYPE_SIZE > MAX_TYPE_DEPTH) };
}

const CLOSURES: &str = "fn make_fn[T](x: T) -> fn() -> T { fn() { x } }
fn scorer[S: Score](s: S) -> fn() -> Int { fn() { s.score() + s.twice() } }
fn call_dyn(s: dyn Score) -> Int { s.score() }
fn run(b: Bool) -> Int {
  let f = make_fn(3)
  let g = make_fn(b)
  let h = make_fn(1)
  let s: dyn Score = g()
  let k = if g() { 1 } else { 2 }
  let m = scorer(b)
  let n = scorer(4)
  f() + h() + call_dyn(s) + call_dyn(f()) + k + m() + n()
}
";

#[test]
fn closures_in_generic_functions_specialize_with_their_instance() {
    let src = format!("{SCORE}{CLOSURES}");
    let core = lowered(&src);
    let verified = verify(&core).expect("specialized closures verify");
    let text = dump_core(verified.program());
    for _ in 0..4 {
        assert_eq!(text, dump_core(&lowered(&src)));
    }
    let instances = |name: &str| -> Vec<Vec<IrTy>> {
        core.functions
            .iter()
            .filter(|f| f.signature.item.name == name)
            .map(|f| f.instance.as_ref().map_or(vec![], |i| i.types.clone()))
            .collect()
    };
    // One template instance per type argument, and one lambda per instance.
    assert_eq!(instances("make_fn"), [vec![IrTy::Int], vec![IrTy::Bool]]);
    assert_eq!(instances("scorer"), [vec![IrTy::Bool], vec![IrTy::Int]]);
    assert_eq!(
        instances("<closure>"),
        [
            vec![IrTy::Int],
            vec![IrTy::Bool],
            vec![IrTy::Bool],
            vec![IrTy::Int]
        ]
    );
    // Each environment and closure names its own specialized lambda.
    for (i, f) in core.functions.iter().enumerate() {
        if f.lifted.is_some() {
            assert_eq!(f.signature.params[0].ty, IrTy::Environment(FnId(i)));
        }
    }
    assert!(text.contains("  lifted lambda\n  instance h"));
    // Closures are called indirectly; trait objects still dispatch dynamically.
    assert!(calls(&core).any(|c| matches!(c, Callee::Closure(_))));
    assert!(calls(&core).any(|c| matches!(c, Callee::Dyn { .. })));
    for b in [true, false] {
        agree(&src, "run", &[Literal::Bool(b)], &format!("run({b})"));
    }
}

#[test]
fn dyn_recursion_hits_the_call_depth_limit_like_the_evaluator() {
    let src = "trait Down { fn down(self: Self, n: Int) -> Int }
impl Down for Int {
  fn down(self: Self, n: Int) -> Int { let s: dyn Down = self\n  s.down(n + 1) }
}
fn main() { let s: dyn Down = 1\n  let r = s.down(0) }
";
    let d = same_trap(src);
    assert_eq!(d.code, "SHK-R005");
    // Both paths keep the same (capped) frames, innermost first; every one
    // is the implementation reached through the object.
    let frames = d.backtrace.unwrap().frames;
    assert!(frames.len() > 1);
    assert!(
        frames.iter().all(|f| f.function == "Int.down"),
        "{frames:?}"
    );
}

fn kinds(core: &Program<core::Function>) -> Vec<ViolationKind> {
    verify(core)
        .unwrap_err()
        .into_iter()
        .map(|v| v.kind)
        .collect()
}

fn instructions(core: &mut Program<core::Function>) -> impl Iterator<Item = &mut Op> {
    core.functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
        .map(|i| &mut i.op)
}

#[test]
fn verifier_rejects_trait_object_inputs_to_make_dyn() {
    let src = format!("{SCORE}{OBJECTS}");
    let mut core = lowered(&src);
    // Two make_dyn in one block of `total`: rewrap the first result.
    let total = core
        .functions
        .iter()
        .position(|f| f.signature.item.name == "total")
        .unwrap();
    let block = &mut core.functions[total].blocks[0];
    let made: Vec<usize> = block
        .instructions
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i.op, Op::MakeDyn { .. }))
        .map(|(k, _)| k)
        .collect();
    assert!(made.len() >= 2, "{}", dump_core(&core));
    let object = block.instructions[made[0]].result.id;
    let Op::MakeDyn { value, .. } = &mut block.instructions[made[1]].op else {
        unreachable!()
    };
    *value = object;
    let ks = kinds(&core);
    assert!(
        ks.iter().any(|k| matches!(
            k,
            ViolationKind::ShapeMismatch {
                expected: "concrete value",
                found: IrTy::Dyn(..)
            }
        )),
        "{ks:?}"
    );
}

#[test]
fn verifier_requires_explicit_declarations_and_restricts_their_uses() {
    let src = format!("{SCORE}{OBJECTS}");
    let base = lowered(&src);
    let decl = base
        .functions
        .iter()
        .position(|f| f.declaration.is_some())
        .unwrap();
    assert_eq!(base.functions[decl].declaration, Some((TraitId(0), 0)));
    assert!(dump_core(&base).contains("  declares tr0.0\n"));
    let edit = |f: &dyn Fn(&mut Program<core::Function>)| {
        let mut core = lowered(&src);
        f(&mut core);
        kinds(&core)
    };
    // A bodiless function without the marker has no entry.
    let ks = edit(&|c| c.functions[decl].declaration = None);
    assert!(ks.contains(&ViolationKind::MissingEntry), "{ks:?}");
    // A marker on a body, or the wrong slot, is not a declaration.
    let ks = edit(&|c| c.functions[0].declaration = Some((TraitId(0), 0)));
    assert!(ks.contains(&ViolationKind::InvalidDeclaration), "{ks:?}");
    let ks = edit(&|c| c.functions[decl].declaration = Some((TraitId(0), 1)));
    assert!(ks.contains(&ViolationKind::InvalidDeclaration), "{ks:?}");
    // Only Callee::Dyn may target a declaration.
    let ks = edit(&|c| {
        for op in instructions(c) {
            if let Op::Call {
                target: target @ Callee::Direct(_),
                ..
            } = op
            {
                *target = Callee::Direct(FnId(decl));
            }
        }
    });
    assert!(
        ks.contains(&ViolationKind::DeclarationTarget(FnId(decl))),
        "{ks:?}"
    );
    // A make_dyn table row must be an implementation with the same signature.
    let ks = edit(&|c| {
        for op in instructions(c) {
            if let Op::MakeDyn { methods, .. } = op {
                methods[0] = FnId(decl);
            }
        }
    });
    assert!(ks.iter().any(|k| matches!(
        k,
        ViolationKind::ShapeMismatch {
            expected: "method implementation",
            ..
        }
    )));
    let first = base
        .functions
        .iter()
        .position(|f| f.signature.item.name == "first")
        .unwrap();
    let ks = edit(&|c| {
        for op in instructions(c) {
            if let Op::MakeDyn { methods, .. } = op {
                methods[1] = FnId(first);
            }
        }
    });
    assert!(
        ks.iter()
            .any(|k| matches!(k, ViolationKind::TypeMismatch { .. })),
        "{ks:?}"
    );
    // Instance provenance must be closed too.
    let ks = edit(&|c| {
        let f = c
            .functions
            .iter_mut()
            .find(|f| f.instance.is_some())
            .unwrap();
        f.instance.as_mut().unwrap().types[0] = IrTy::Param(TypeParamId(0));
    });
    assert!(ks.contains(&ViolationKind::OpenType), "{ks:?}");
    // A closure or environment over a declaration is rejected as well.
    let src = format!("{SCORE}{CLOSURES}");
    let mut core = lowered(&src);
    let decl = core
        .functions
        .iter()
        .position(|f| f.declaration.is_some())
        .unwrap();
    for op in instructions(&mut core) {
        if let Op::Closure(f, _) | Op::Environment(f, _) = op {
            *f = FnId(decl);
        }
    }
    let ks = kinds(&core);
    assert!(
        ks.contains(&ViolationKind::DeclarationTarget(FnId(decl))),
        "{ks:?}"
    );
}
