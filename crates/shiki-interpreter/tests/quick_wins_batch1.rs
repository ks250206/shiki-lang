//! Regression tests for Batch 1 bug fixes (#276, #286, #287, #292, #299, #300,
//! #301, #302, #321, #326, #331, #332, #337, #339, #347, #349, #350, #358,
//! #360, #365, #384, #385, #386, #387, #388, #404, #416).

use shiki_interpreter::{Policy, check};
use shiki_syntax::{Diagnostic, Fallible, load};
use std::io::ErrorKind;

fn run(src: &str) -> Fallible<String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn run_with_policy(src: &str, policy: &Policy) -> Fallible<String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run_with(&mut output, policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn check_err(src: &str) -> Diagnostic {
    let program = match load(src, |_, _| Err(ErrorKind::NotFound.into())) {
        Ok(p) => p,
        Err(d) => return d,
    };
    check(&program).err().expect("expected diagnostic")
}

#[test]
fn affine_cell_rejected_286() {
    let err = check_err(
        r#"
affine struct Token { id: Int }
fn consume(t: Token) -> Int { t.id }
fn main() effects { Console, State } {
  let c = Cell.new(Token { id: 42 })
  let a = c.get()
  println(consume(a))
}
"#,
    );
    assert_eq!(err.code, "SHK-T013", "{err:?}");
}

#[test]
fn no_alloc_slice_rest_supertrait_and_vector_index_287_299_300() {
    // #287: slice rest binding allocates a new Array
    let err1 = check_err(
        r#"
@no_alloc
fn sneaky_slice(xs: Array[Int]) -> Int {
  match xs {
    [_, ..mid] => mid.len(),
    [] => 0
  }
}
fn main() { let _ = sneaky_slice([1, 2, 3]) }
"#,
    );
    assert_eq!(err1.code, "SHK-T014", "{err1:?}");

    let err2 = check_err(
        r#"
@no_alloc
fn sneaky_let(xs: Array[Int]) -> Int {
  let [..copy] = xs
  copy.len()
}
fn main() { let _ = sneaky_let([1, 2, 3]) }
"#,
    );
    assert_eq!(err2.code, "SHK-T014", "{err2:?}");

    // Unbound `..` in slice pattern does not allocate; #299 supertrait on dyn Sub; #300 Vector[T, N] index
    let out = run(r#"
trait Base { @no_alloc fn val(self: Self) -> Int }
trait Sub: Base {}
struct S { x: Int }
impl Base for S { @no_alloc fn val(self: S) -> Int { self.x } }
impl Sub for S {}

@no_alloc
fn first_ignore_rest(xs: Array[Int]) -> Int {
  match xs {
    [a, ..] => a,
    [] => 0
  }
}

@no_alloc
fn call_dyn(x: dyn Sub) -> Int { x.val() }

@no_alloc
fn first_and_sum(v: Vector[Int, 3]) -> Int {
  let mut s = 0
  for x in v { s += x }
  s + v[0]
}

fn main() effects { Console } {
  let s = S { x: 42 }
  let v: Vector[Int, 3] = [10, 20, 30]
  println(format("{} {} {}", first_ignore_rest([9, 8, 7]), call_dyn(s), first_and_sum(v)))
}
"#)
    .unwrap();
    assert_eq!(out, "9 42 70\n");
}

#[test]
fn derive_ord_single_variant_enum_and_descriptors_292_302() {
    let out = run(r#"
@derive(Eq, Ord)
enum Only { One(Int) }

struct Pt { x: Int, y: Int }
struct Summary { n: Int }
impl From[Soa[Pt]] for Summary {
  fn from(s: Soa[Pt]) -> Summary { Summary { n: s.len() } }
}
impl From[BinaryHeap[Int]] for Summary {
  fn from(h: BinaryHeap[Int]) -> Summary { Summary { n: h.len() } }
}

fn main() effects { Console } {
  let s = Soa.from_array([Pt { x: 1, y: 2 }])
  let h = BinaryHeap.new().push(5).push(2)
  println(format("{} {} {}", Only.One(1) < Only.One(2), Summary.from(s).n, Summary.from(h).n))
}
"#)
    .unwrap();
    assert_eq!(out, "true 1 2\n");
}

#[test]
fn discard_checks_with_try_unwrap_and_unrelated_trait_276_301() {
    // #276: `?` inside argument must not suppress SHK-T015 on `xs.push(...)`
    let err1 = check_err(
        r#"
fn f(r: Result[Int, String]) -> Result[Int, String] {
  let mut xs = [1, 2]
  xs.push(r?)
  Ok(xs.len())
}
fn main() { let _ = f(Ok(3)) }
"#,
    );
    assert_eq!(err1.code, "SHK-T015", "{err1:?}");

    // #276: `.unwrap()` inside argument must not suppress SHK-T015 on `xs.push(...)`
    let err2 = check_err(
        r#"
fn main() {
  let mut xs = [1, 2]
  xs.push(xs.get(0).unwrap())
  let _ = xs
}
"#,
    );
    assert_eq!(err2.code, "SHK-T015", "{err2:?}");

    // #301: unrelated trait defining `fn push` must not disable SHK-T015 on Array
    let err3 = check_err(
        r#"
trait Unrelated {
  fn push(self: Self, x: Int) -> Int
}
fn main() {
  let mut xs = [1, 2]
  xs.push(3)
  let _ = xs
}
"#,
    );
    assert_eq!(err3.code, "SHK-T015", "{err3:?}");
}

#[test]
fn comptime_type_errors_display_shiki_names_404() {
    let err = check_err(
        r#"
fn main() -> Int {
  comptime {
    let x: Int = true
    x
  }
}
"#,
    );
    assert_eq!(err.code, "SHK-T001", "{err:?}");
    assert!(
        err.message.contains("expected Int, found Bool"),
        "got: {}",
        err.message
    );
    assert!(!err.message.contains("Scalar("), "got: {}", err.message);
}

#[test]
fn user_defined_try_from_does_not_mark_record_guarded_416() {
    let out = run(r#"
pub struct Pair { pub a: Int, pub b: Int }
impl Pair {
  fn try_from(x: String) -> String effects { Console } {
    let mut n = 0
    n += 1
    println("n=" + n.to_string())
    "custom:" + x
  }
}
fn main() effects { Console } {
  let p = Pair { a: 3, b: 4 }
  let q = Pair { a: 10, ..p }
  println(format("{} {}", q.a + q.b, Pair.try_from("ok")))
}
"#)
    .unwrap();
    assert_eq!(out, "n=1\n14 custom:ok\n");
}

#[test]
fn policy_load_validates_env_names_and_remove_temp_dotslash_321_326() {
    let dir = tempfile::tempdir().unwrap();
    let bad_pol = dir.path().join("bad_env.json");
    std::fs::write(&bad_pol, r#"{"environment": ["BAD=KEY"]}"#).unwrap();
    let err = match Policy::load(bad_pol.to_str().unwrap()) {
        Err(e) => e,
        Ok(_) => panic!("expected invalid environment variable name error"),
    };
    assert!(err.contains("invalid environment variable name"), "{err}");

    let root = dir.path().join("root");
    std::fs::create_dir_all(root.join("tmp")).unwrap();
    let temp_pol_path = dir.path().join("temp.json");
    std::fs::write(
        &temp_pol_path,
        format!(
            r#"{{"files":{{"root":"{}","allow":["read","create","modify"],"temp":"tmp"}}}}"#,
            root.to_str().unwrap()
        ),
    )
    .unwrap();
    let pol = Policy::load(temp_pol_path.to_str().unwrap()).unwrap();
    let out = run_with_policy(
        r#"
async fn main() effects { Async, FileSystem, Console } {
  let f = (await Fs.create_temp_file("p_", ".txt")).unwrap()
  println(await Fs.remove_temp("./" + f))
}
"#,
        &pol,
    )
    .unwrap();
    assert_eq!(out, "Ok(())\n");
}

#[test]
fn stdlib_quick_wins_data_web_security() {
    let out = run(r#"
import std.binary
import std.cron
import std.archive
import std.bytes
import std.serde
import std.ulid
import std.otp
import std.msgpack
import std.i18n
import std.ip

fn main() effects { Console } {
  // #331: CBOR 9-byte overflow input returns Err instead of SHK-R001
  let bad_cbor = [0x7B, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
  assert binary.from_cbor(bad_cbor).is_err()

  // #332: cron huge step does not overflow
  assert cron.parse("* * */9223372036854775807 * *").is_ok()

  // #337: from_tar_gz respects max_total_bytes > 64 KiB
  let big = archive.entry("big.txt", bytes.utf8("A".repeat(70000)).unwrap()).unwrap()
  let tgz = archive.to_tar_gz([big]).unwrap()
  let opts = archive.ExtractOptions.try_from(32, 200000).unwrap()
  let extracted = archive.from_tar_gz(tgz, opts).unwrap()
  assert extracted.len() == 1 && extracted[0].data.len() == 70000

  // #339: JSON Pointer escape validation rejects "/~~01" and decodes valid escapes
  let doc = serde.Object([("~~1", serde.Int(42)), ("~1", serde.Int(7)), ("a/b", serde.Int(9))])
  assert serde.get_path(doc, "/~~01").is_err()
  assert serde.get_path(doc, "/~01").unwrap() == Some(serde.Int(7))
  assert serde.get_path(doc, "/a~1b").unwrap() == Some(serde.Int(9))

  // #347: ULID derives Eq, Hash, Ord and implements Parse
  let u1 = ulid.parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap()
  let u2 = ulid.parse("01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap()
  assert u1 < u2
  let u3 = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse[ulid.ULID]().unwrap()
  assert u1 == u3
  let m = Map.new().insert(u1, 10)
  assert m.get(u3) == Some(10)

  // #349: Base32 rejects invalid all-padding / excessive padding
  assert otp.from_base32("========").is_err()
  assert otp.from_base32("AAAAAAAA========").is_err()

  // #350: MessagePack timestamp rejects nanos > 999_999_999
  let bad_ts = msgpack.Ext(-1, [255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 1])
  assert msgpack.as_timestamp(bad_ts).is_none()

  // #358: i18n currency avoids "-¥0"
  let ja = i18n.locale("ja-JP").unwrap()
  assert i18n.currency(ja, -0.001, "JPY").unwrap() == "¥0"
  assert i18n.currency(ja, -10.0, "JPY").unwrap() == "-¥10"

  // #360: IPv6 embedded IPv4 rejects leading whitespace
  assert ip.parse_v6("::  1.2.3.4").is_err()
  assert ip.parse_v6("::1.2.3.4").is_ok()

  println("ok")
}
"#)
    .unwrap();
    assert_eq!(out, "ok\n");
}

#[test]
fn stdlib_quick_wins_science_math() {
    let out = run(r#"
import std.stats
import std.geometry
import std.units
import std.expr
import std.nn
import std.spectroscopy

fn main() effects { Console } {
  // #365: Poisson.cdf(Int.MAX) returns Ok(1.0) without overflow
  let p = stats.poisson(5.0).unwrap()
  assert p.cdf(9223372036854775807).unwrap() == 1.0

  // #384: convex_hull deduplicates identical points
  let pt = geometry.vec2(1.0, 1.0)
  assert geometry.convex_hull([pt, pt, pt]).len() == 1

  // #385: units.parse rejects trailing '/' and negative scale
  assert units.parse("m /").is_err()
  assert units.parse("-1 m").is_err()

  // #386: Expr.diff of x^0 evaluates cleanly at x = 0
  let d = expr.parse("x^0").unwrap().diff("x").unwrap()
  assert d.eval([("x", 0.0)]).unwrap() == 0.0

  // #387: nn.dropout on empty array succeeds in both training and inference
  let empty: Array[F64] = []
  assert nn.dropout(empty, 0.5, None).unwrap().is_empty()
  assert nn.dropout(empty, 0.5, Some(1)).unwrap().is_empty()

  // #388: spectroscopy functions reject NaN
  let nan = 0.0 / 0.0
  assert spectroscopy.gaussian(0.0, 1.0, 0.0, nan).is_err()
  assert spectroscopy.lorentzian(0.0, 1.0, 0.0, nan).is_err()
  assert spectroscopy.pseudo_voigt(0.0, 1.0, 0.0, 1.0, nan).is_err()
  assert spectroscopy.gl_product(0.0, 1.0, 0.0, 1.0, nan).is_err()
  assert spectroscopy.doniach_sunjic(0.0, 1.0, 0.0, 1.0, nan).is_err()
  assert spectroscopy.shirley_background([0.0, 1.0, 2.0], [1.0, 2.0, 1.0], 10, nan).is_err()
  assert spectroscopy.bragg_two_theta(nan, 1.54).is_err()

  println("ok")
}
"#)
    .unwrap();
    assert_eq!(out, "ok\n");
}
