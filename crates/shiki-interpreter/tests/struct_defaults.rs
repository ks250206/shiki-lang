use shiki_interpreter::{Policy, check};
use shiki_syntax::{load, parse};
use std::collections::HashMap;

fn run(source: &str) -> String {
    let program = parse(source).unwrap_or_else(|e| panic!("parse failed: {e:?}"));
    let checked = check(&program).unwrap_or_else(|e| panic!("check failed: {e:?}"));
    let mut out = Vec::new();
    checked
        .run_with(&mut out, &Policy::default())
        .unwrap_or_else(|e| panic!("run failed: {e:?}"));
    String::from_utf8(out).unwrap()
}

fn run_linked(files: &[(&str, &str)], main_src: &str) -> String {
    let map: HashMap<String, String> = files
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    let program = load(main_src, |path, _| {
        map.get(path)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, path))
    })
    .unwrap_or_else(|e| panic!("load failed: {e:?}"));
    let checked = check(&program).unwrap_or_else(|e| panic!("check failed: {e:?}"));
    let mut out = Vec::new();
    checked
        .run_with(&mut out, &Policy::default())
        .unwrap_or_else(|e| panic!("run failed: {e:?}"));
    String::from_utf8(out).unwrap()
}

fn check_err(source: &str) -> shiki_syntax::Diagnostic {
    match parse(source) {
        Err(d) => d,
        Ok(program) => check(&program).err().expect("expected check failure"),
    }
}

fn linked_err(files: &[(&str, &str)], main_src: &str) -> shiki_syntax::Diagnostic {
    let map: HashMap<String, String> = files
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    let program = load(main_src, |path, _| {
        map.get(path)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, path))
    })
    .unwrap_or_else(|e| panic!("load failed: {e:?}"));
    check(&program).err().expect("expected check failure")
}

#[test]
fn default_field_values_and_spread_coexist_with_struct_updates() {
    let src = r#"
const BASE_ITER: Int = 50
fn scale_iter() -> Int { BASE_ITER * 2 }

struct Opts {
  pub tol: F64 = 1e-8,
  pub max_iter: Int = scale_iter(),
  pub verbose: Bool,
}

struct AllDefault {
  pub a: Int = 10,
  pub b: String = "hi",
  pub c: Array[Int] = [1, 2],
  pub d: U8 = 5,
}

fn main() effects { Console } {
  let o1 = Opts { verbose: true, .. }
  let o2 = Opts { tol: 1e-6, verbose: false, .. }
  let o3 = Opts { max_iter: 25, ..o2 }
  let o4 = Opts { tol: 1e-4, max_iter: 10, verbose: true, .. }
  let ad = AllDefault { .. }
  let ad2 = AllDefault { a: 99, .. }
  println((o1.tol, o1.max_iter, o1.verbose))
  println((o2.tol, o2.max_iter, o2.verbose))
  println((o3.tol, o3.max_iter, o3.verbose))
  println((o4.tol, o4.max_iter, o4.verbose))
  println((ad.a, ad.b, ad.c, ad.d))
  println((ad2.a, ad2.b, ad2.c, ad2.d))
}
"#;
    assert_eq!(
        run(src),
        "(0.00000001, 100, true)\n(0.000001, 100, false)\n(0.000001, 25, false)\n(0.0001, 10, true)\n(10, \"hi\", [1, 2], 5)\n(99, \"hi\", [1, 2], 5)\n"
    );
}

#[test]
fn evaluation_order_evaluates_explicit_fields_before_omitted_defaults() {
    let src = r#"
fn boom(n: Int) -> Int { 1 / n }
struct S {
  a: Int = boom(0),
  b: Int = 2,
}
fn main() {
  let _ = S { b: 1 / 0, .. }
}
"#;
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    let mut out = Vec::new();
    let err = checked.run_with(&mut out, &Policy::default()).unwrap_err();
    assert_eq!(err.code, "SHK-R002");
    // Must trap on the explicitly specified `b: 1 / 0` before evaluating omitted `a`.
    assert_eq!(err.span.start, src.find("1 / 0").unwrap());
}

#[test]
fn rejects_missing_required_fields_type_mismatches_effects_locals_and_cycles() {
    // Missing required field
    let err = check_err(
        r#"
struct Opts { tol: F64 = 1e-8, max_iter: Int = 100, verbose: Bool }
fn main() { let _ = Opts { tol: 1e-6, .. } }
"#,
    );
    assert_eq!(err.code, "SHK-T002");
    assert!(err.message.contains("verbose"), "{err:?}");

    // Struct with no defaults at all
    let err = check_err(
        r#"
struct Plain { a: Int, b: Int }
fn main() { let _ = Plain { a: 1, .. } }
"#,
    );
    assert_eq!(err.code, "SHK-T002");
    assert!(err.message.contains("b"), "{err:?}");

    // Wrong default type
    let err = check_err(
        r#"
struct Bad { tol: F64 = "not a float" }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-T001");

    // Effectful default expression
    let err = check_err(
        r#"
fn noisy() -> Int effects { Console } { println("hi"); 1 }
struct Bad { x: Int = noisy() }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-E001");

    // Field referencing another field
    let err = check_err(
        r#"
struct Bad { a: Int = 1, b: Int = a + 1 }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-N001");

    // Self-cyclic default
    let err = check_err(
        r#"
struct Node { next: Option[Node] = Some(Node { .. }) }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-C004");
    assert!(
        err.message.contains("cyclic default field value"),
        "{err:?}"
    );

    // Mutually cyclic defaults
    let err = check_err(
        r#"
struct A { b: Option[B] = Some(B { .. }) }
struct B { a: Option[A] = Some(A { .. }) }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-C004");

    // Indirect cycle through helper function
    let err = check_err(
        r#"
fn mk() -> Loop { Loop { .. } }
struct Loop { next: Option[Loop] = Some(mk()) }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-C004");

    // Cycle through Default.default()
    let err = check_err(
        r#"
struct SelfDef { next: Option[SelfDef] = Some(SelfDef.default()) }
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-C004");

    // Non-cyclic override of recursive field IS allowed!
    let out = run(r#"
struct Node {
  id: Int = 1,
  child: Option[Node] = Some(Node { child: None, .. }),
}
fn main() effects { Console } {
  let n = Node { .. }
  match n.child {
    Some(c) => println((n.id, c.id, c.child.is_none())),
    None => println("none"),
  }
}
"#);
    assert_eq!(out, "(1, 1, true)\n");
}

#[test]
fn auto_default_derive_default_explicit_impl_and_generics() {
    let src = r#"
struct AutoOpts {
  pub tol: F64 = 1e-8,
  pub max_iter: Int = 100,
}

@derive(Default)
struct MixedDerive {
  pub x: Int = 42,
  pub y: Int,
  pub label: String = "mixed",
}

@derive(Default)
struct FullDerive {
  pub x: Int = 7,
  pub y: Bool = true,
}

struct ManualOverride {
  pub x: Int = 1,
  pub y: Int = 2,
}

impl Default for ManualOverride {
  fn default() -> ManualOverride { ManualOverride { x: 100, y: 200 } }
}

struct NoDefault { pub v: Int }

struct Bag[T] {
  pub items: Array[T] = [],
  pub tag: String = "empty",
}

struct Boxed[T] {
  pub value: T,
  pub label: String = "box",
}

fn make[T: Default]() -> T { T.default() }

fn main() effects { Console } {
  let a: AutoOpts = make()
  let a2 = AutoOpts.default()
  let a3 = AutoOpts { .. }
  assert a == a2 && a2 == a3

  let m: MixedDerive = make()
  println((m.x, m.y, m.label))

  let fd: FullDerive = make()
  println((fd.x, fd.y))

  let mo: ManualOverride = make()
  let mo_lit = ManualOverride { .. }
  println((mo.x, mo.y, mo_lit.x, mo_lit.y))

  // Bag[NoDefault] works because all fields declare defaults (no T: Default bound needed).
  let bag: Bag[NoDefault] = Bag.default()
  println((bag.items.len(), bag.tag))

  let bx = Boxed { value: 99, .. }
  println((bx.value, bx.label))
}
"#;
    assert_eq!(
        run(src),
        "(42, 0, \"mixed\")\n(7, true)\n(100, 200, 1, 2)\n(0, \"empty\")\n(99, \"box\")\n"
    );

    // Local `trait Default` shadows standard `Default` cleanly without auto-Default collision.
    let shadowed = r#"
trait Default { fn tag(self: Self) -> Int }
struct S { x: Int = 10 }
impl Default for S { fn tag(self: Self) -> Int { self.x } }
fn main() effects { Console } {
  let s = S { .. }
  println(s.tag())
}
"#;
    assert_eq!(run(shadowed), "10\n");
}

#[test]
fn invariant_structs_validate_defaults_at_compile_time_and_check_literals_when_built() {
    // Valid defaults on an invariant struct: Default.default() works!
    let valid = r#"
struct Positive {
  pub x: Int = 5,
  pub y: Int = 10,
  invariant x > 0 && y >= x
}

fn mk[T: Default]() -> T { T.default() }

fn main() effects { Console } {
  let p = Positive.default()
  let p2: Positive = mk()
  println((p.x, p.y, p == p2))
}
"#;
    assert_eq!(run(valid), "(5, 10, true)\n");

    // A guarded literal with `..` checks the invariant when it builds the
    // value (ADR 0165): valid fields build it, others trap with SHK-R004.
    let guarded = r#"
struct Positive {
  pub x: Int = 5,
  invariant x > 0
}
fn make(x: Int) -> Positive { Positive { x, .. } }
fn main() effects { Console } {
  println((Positive { .. }.x, make(7).x))
  println(make(0).x)
}
"#;
    let program = parse(guarded).unwrap();
    let mut out = Vec::new();
    let err = check(&program)
        .unwrap()
        .run_with(&mut out, &Policy::default())
        .unwrap_err();
    assert_eq!(String::from_utf8(out).unwrap(), "(5, 7)\n");
    assert_eq!(
        (err.code, err.message.as_str()),
        ("SHK-R004", "Positive invariant failed")
    );

    // Invalid constant defaults on an invariant struct MUST fail at compile time!
    let err = check_err(
        r#"
struct Positive {
  pub x: Int = -1,
  invariant x > 0
}
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-T012");
    assert!(err.message.contains("violate its invariant"), "{err:?}");

    // Trapping default on an invariant struct fails at compile time!
    let err = check_err(
        r#"
struct Trapping {
  pub x: Int = 1 / 0,
  invariant x > 0
}
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-T012");

    // @derive(Default) on invariant struct with valid combined defaults passes!
    let derived_ok = r#"
@derive(Default)
struct NonNeg {
  pub x: Int = 1,
  pub y: Int,
  invariant x > 0 && y >= 0
}
fn main() effects { Console } {
  let v = NonNeg.default()
  println((v.x, v.y))
}
"#;
    assert_eq!(run(derived_ok), "(1, 0)\n");

    // @derive(Default) on invariant struct where non-defaulted field's Default violates invariant fails!
    let err = check_err(
        r#"
@derive(Default)
struct StrictlyPos {
  pub x: Int = 1,
  pub y: Int,
  invariant x > 0 && y > 0
}
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-T012");
    assert!(err.message.contains("violate its invariant"), "{err:?}");

    // Generic invariant struct cannot derive Default.
    let err = check_err(
        r#"
@derive(Default)
struct GenInv[T] {
  pub n: Int = 1,
  pub items: Array[T] = [],
  invariant n > 0
}
fn main() {}
"#,
    );
    assert_eq!(err.code, "SHK-T007");
}

#[test]
fn cross_module_defaults_resolve_private_helpers_and_enforce_field_privacy() {
    let lib = r#"
const DEFAULT_STEP: Int = 4
fn compute_tol() -> F64 { 1e-6 }

pub struct PublicOpts {
  pub tol: F64 = compute_tol(),
  pub step: Int = DEFAULT_STEP * 2,
  pub name: String,
}

pub struct AllPub {
  pub tol: F64 = compute_tol(),
  pub step: Int = DEFAULT_STEP,
}

pub struct Secret {
  pub x: Int = 1,
  hidden: Int = 42,
}

pub affine struct Handle {
  pub id: Int = 7,
}
"#;
    let ok_main = r#"
import lib
fn main() effects { Console } {
  let o = lib.PublicOpts { name: "run", .. }
  let a = lib.AllPub { .. }
  let ad = lib.AllPub.default()
  let s = lib.Secret.default()
  println((o.tol, o.step, o.name, a == ad, s.x))
}
"#;
    assert_eq!(
        run_linked(&[("lib", lib)], ok_main),
        "(0.000001, 8, \"run\", true, 1)\n"
    );

    // Private field cannot be bypassed via `..` from another module.
    let err = linked_err(
        &[("lib", lib)],
        r#"
import lib
fn main() { let _ = lib.Secret { x: 2, .. } }
"#,
    );
    assert_eq!(err.code, "SHK-N004");
    assert!(err.message.contains("hidden"), "{err:?}");

    // Affine struct cannot be constructed via `..` from another module.
    let err = linked_err(
        &[("lib", lib)],
        r#"
import lib
fn main() { let _ = lib.Handle { .. } }
"#,
    );
    assert_eq!(err.code, "SHK-N004");

    // Affine struct does NOT auto-implement Default.
    let err = linked_err(
        &[("lib", lib)],
        r#"
import lib
fn main() { let _ = lib.Handle.default() }
"#,
    );
    assert_eq!(err.code, "SHK-T007");
}

#[test]
fn json_attributes_coexist_with_struct_field_defaults() {
    let src = r#"
struct Config {
  @json(rename = "maxRetries", default = 3)
  pub max_retries: Int = 5,
  @json(default = [])
  pub tags: Array[String] = ["prod"],
  pub host: String = "localhost",
}

fn main() effects { Console } {
  let local = Config { .. }
  let decoded: Result[Config, String] = Json.decode("{\"host\":\"example.com\"}")
  let parsed = decoded.unwrap()
  println((local.max_retries, local.tags, local.host))
  println((parsed.max_retries, parsed.tags, parsed.host))
}
"#;
    assert_eq!(
        run(src),
        "(5, [\"prod\"], \"localhost\")\n(3, [], \"example.com\")\n"
    );
}

#[test]
fn stdlib_default_options_match_struct_defaults_and_default_trait() {
    let src = r#"
import std.ai
import std.archive
import std.data
import std.http
import std.math
import std.ml
import std.nn
import std.numeric
import std.optimize
import std.otp
import std.pde
import std.plot
import std.signal
import std.sparse

fn main() effects { Console } {
  assert ai.SampleOptions { seed: 7, .. } == ai.default_sample_options(7)
  assert data.CsvOptions { .. } == data.default_csv_options()
  assert data.CsvOptions.default() == data.default_csv_options()
  assert http.CookieOptions { .. } == http.default_cookie_options()
  assert http.CookieOptions.default() == http.default_cookie_options()
  assert http.CorsOptions { allow_origin: "https://example.com", .. } == http.cors_options("https://example.com")
  assert math.CloseOptions { .. } == math.default_close_options()
  assert math.CloseOptions.default() == math.default_close_options()
  assert ml.TrainOptions { .. } == ml.default_train_options()
  assert ml.TrainOptions.default() == ml.default_train_options()
  assert nn.AdamOptions { .. } == nn.default_adam_options()
  assert nn.AdamOptions.default() == nn.default_adam_options()
  assert nn.TrainOptions { seed: 7, .. } == nn.default_train_options(7)
  assert numeric.OdeOptions { .. } == numeric.default_ode_options()
  assert numeric.OdeOptions.default() == numeric.default_ode_options()
  assert pde.TimeStepOptions { .. } == pde.default_time_step_options()
  assert pde.TimeStepOptions.default() == pde.default_time_step_options()
  assert plot.StrokeOptions { .. } == plot.default_stroke_options()
  assert plot.StrokeOptions.default() == plot.default_stroke_options()
  assert signal.PeakOptions { .. } == signal.default_peak_options()
  assert signal.SavitzkyGolayOptions { .. } == signal.default_savgol_options()
  assert sparse.SolveOptions { .. } == sparse.default_solve_options()
  assert sparse.SolveOptions.default() == sparse.default_solve_options()

  // Guarded invariant options structs provide compile-time verified Default.
  assert archive.ExtractOptions.default() == archive.default_extract_options()
  assert optimize.RootOptions.default() == optimize.default_root_options()
  assert optimize.MinimizeOptions.default() == optimize.default_minimize_options()
  assert Ok(otp.TotpOptions.default()) == otp.default_totp_options()

  println("all stdlib options match")
}
"#;
    assert_eq!(run_linked(&[], src), "all stdlib options match\n");
}

#[test]
fn closure_in_struct_default_with_const_and_linking_does_not_panic() {
    // Regression test for P0-1: Arc::get_mut("fresh syntax") panic when a
    // default expression contains a closure and const substitution or linking runs.
    let lib = r#"
const STEP: Int = 3
pub struct Pipeline {
  pub f: fn(Int) -> Int = fn(x: Int) -> Int { x + STEP },
  pub scale: Int = 2,
}
"#;
    let main_src = r#"
import lib
const BASE: Int = 10
struct Local {
  pub g: fn(Int) -> Int = fn(x: Int) -> Int { x * BASE },
}
fn main() effects { Console } {
  let p = lib.Pipeline { .. }
  let l = Local { .. }
  println(((p.f)(4), (l.g)(5)))
}
"#;
    assert_eq!(run_linked(&[("lib", lib)], main_src), "(7, 50)\n");

    let standalone = r#"
const STEP: Int = 1
struct Runner {
  pub f: fn(Int) -> Int = fn(x: Int) -> Int { x + STEP },
}
fn main() effects { Console } {
  let r = Runner { .. }
  println((r.f)(41))
}
"#;
    assert_eq!(run(standalone), "42\n");
}

#[test]
fn invariant_default_check_enforces_deterministic_step_and_allocation_budgets() {
    // Regression test for P0-4: infinite loops and OOM doubling loops in guarded
    // struct defaults must terminate deterministically with SHK-T012 in <100ms.
    let cases = [
        (
            "infinite_loop",
            r#"
fn spin() -> Int {
  while true {}
  1
}
struct Bad {
  pub x: Int = spin(),
  invariant x > 0
}
fn main() {}
"#,
            "step budget",
        ),
        (
            "doubling_array",
            r#"
fn blow_array() -> Int {
  let mut a = [1]
  while true {
    a = a.concat(a)
  }
  a.len()
}
struct Bad {
  pub x: Int = blow_array(),
  invariant x > 0
}
fn main() {}
"#,
            "allocation limit",
        ),
        (
            "doubling_string",
            r#"
fn blow_string() -> Int {
  let mut s = "x"
  while true {
    s = s + s
  }
  s.len()
}
struct Bad {
  pub x: Int = blow_string(),
  invariant x > 0
}
fn main() {}
"#,
            "allocation limit",
        ),
    ];
    for (label, src, expected_reason) in cases {
        let start = std::time::Instant::now();
        let err = check_err(src);
        let elapsed = start.elapsed();
        assert_eq!(err.code, "SHK-T012", "{label}: {err:?}");
        assert!(
            err.message.contains(expected_reason),
            "{label}: expected '{expected_reason}' in {err:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "{label}: took too long ({elapsed:?})"
        );
    }
}

#[test]
fn cycle_check_catches_closures_methods_and_generic_default_wrappers() {
    // Regression test for P1-7: cycles via immediately-invoked closure,
    // inherent method, and generic `[T: Default]` wrapper.
    let closure_cycle = r#"
struct A {
  next: Option[A] = (fn() -> Option[A] { Some(A { .. }) })(),
}
fn main() {}
"#;
    let err = check_err(closure_cycle);
    assert_eq!(err.code, "SHK-C004", "{err:?}");
    assert!(
        err.message.contains("cyclic default field value"),
        "{err:?}"
    );

    let method_cycle = r#"
struct Factory {}
impl Factory {
  fn make(self: Self) -> Option[M] { Some(M { .. }) }
}
struct M {
  next: Option[M] = Factory {}.make(),
}
fn main() {}
"#;
    let err = check_err(method_cycle);
    assert_eq!(err.code, "SHK-C004", "{err:?}");

    let generic_wrapper_cycle = r#"
fn mk[T: Default]() -> T { T.default() }
struct B {
  next: Option[B] = Some(mk()),
}
fn main() {}
"#;
    let err = check_err(generic_wrapper_cycle);
    assert_eq!(err.code, "SHK-C004", "{err:?}");
}

#[test]
fn direct_lowering_explains_default_struct_as_struct_value() {
    // Regression test for P2-9: `Opts { .. }` takes the same path as
    // `Opts { x: 1 }`, never "standard traits" or "impl blocks". The direct
    // subset lowers flat struct literals (ADR 0105), so both lower directly,
    // the omitted field through its default helper; an unused defaulted
    // struct does not kick `main` out of direct lowering.
    let bound_struct = r#"
struct Opts {
  pub x: Int = 1,
}
fn main() {
  let _ = Opts { .. }
}
"#;
    let plain_struct = r#"
struct Opts {
  pub x: Int = 1,
}
fn main() {
  let _ = Opts { x: 1 }
}
"#;
    let p_def = parse(bound_struct).unwrap();
    let c_def = check(&p_def).unwrap();
    let p_plain = parse(plain_struct).unwrap();
    let c_plain = check(&p_plain).unwrap();
    assert_eq!(c_def.explain_native().unwrap(), None);
    assert_eq!(c_plain.explain_native().unwrap(), None);
    // A struct the direct subset cannot flatten reports the same reason
    // with and without defaults.
    let nested = |literal: &str| {
        format!(
            "struct Opts {{\n  pub name: String = \"a\",\n  pub xs: Array[Int] = [1],\n}}\nfn main() {{\n  let _ = {literal}\n}}\n"
        )
    };
    let p_def = parse(&nested("Opts { .. }")).unwrap();
    let c_def = check(&p_def).unwrap();
    let p_plain = parse(&nested("Opts { name: \"a\", xs: [1] }")).unwrap();
    let c_plain = check(&p_plain).unwrap();
    let reason_def = c_def.explain_native().unwrap().map(|(_, r)| r);
    let reason_plain = c_plain.explain_native().unwrap().map(|(_, r)| r);
    assert_eq!(reason_def, reason_plain);

    let unused_struct = r#"
struct Opts {
  pub x: Int = 1,
}
fn main() effects { Console } {
  println(1)
}
"#;
    let p_unused = parse(unused_struct).unwrap();
    let c_unused = check(&p_unused).unwrap();
    assert_eq!(c_unused.explain_native().unwrap(), None);
}

#[test]
fn invariant_default_check_blocks_iterator_join_and_random_oom_bypasses() {
    let iter_collect = r#"
struct IterBomb {
  pub x: Int = (0..<100000000).collect().len(),
  invariant x >= 0
}
fn main() {}
"#;
    let err = check_err(iter_collect);
    assert_eq!(err.code, "SHK-T012", "{err:?}");

    let join_bomb = r#"
struct JoinBomb {
  pub x: Int = {
    let s = "a".repeat(65536)
    let mut a = [s]
    for _ in 0..<12 { a = a.concat(a) }
    a.join(s).len()
  },
  invariant x >= 0
}
fn main() {}
"#;
    let err = check_err(join_bomb);
    assert_eq!(err.code, "SHK-T012", "{err:?}");

    let random_bomb = r#"
struct RandBomb {
  pub x: Int = Random.fill_uniform(0, 16777216).unwrap().0.len(),
  invariant x >= 0
}
fn main() {}
"#;
    let err = check_err(random_bomb);
    assert_eq!(err.code, "SHK-T012", "{err:?}");
}
