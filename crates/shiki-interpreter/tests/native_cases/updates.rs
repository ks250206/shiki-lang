//! Issue #1268: `Map.upsert` and `Map.update` with the body of a small closure
//! in the frame of the caller. Like in [`super::states`], every program runs on
//! the evaluator and on the JIT with the passes turned off one after the other.
//! Output, diagnostics with their backtraces, and reference counts agree.
use super::cells;
use super::states::{Counts, completes, traps};
use shiki_interpreter::{
    check, ir,
    native_codegen::{NativeOptConfig, jit},
};

const PROGRAM: &str = include_str!("../fixtures/map_updates.shiki");

#[test]
fn updates_of_every_kind_agree() {
    let run = traps(PROGRAM, "SHK-R007");
    assert_eq!(run.at, PROGRAM.find("v] })"));
    assert!(run.output.ends_with("after b\n"), "{}", run.output);
}

fn rounds(src: &str) -> [usize; 2] {
    [10, 210].map(|n| {
        completes(&src.replace("ROUNDS", &n.to_string()))
            .counts
            .alloc_count
    })
}

#[test]
fn an_update_allocates_no_closure_and_no_entry() {
    // A captured integer needs an environment otherwise.
    for (values, first, body) in [
        ("Int", "1", "fn(v: Int) { v * 3 % 1009 + i }"),
        ("F64", "1.0", "fn(v: F64) { v * 0.5 + i.to_f64() }"),
        ("Bool", "false", "fn(v: Bool) { !v || i == 3 }"),
    ] {
        let [few, many] = rounds(&format!(
            "fn run(n: Int) -> Map[Int, {values}] {{
  let mut m: Map[Int, {values}] = Map.new()
  for i in 0..<n {{ m = m.upsert(i % 8, {first}, {body}) }}
  m
}}
fn main() effects {{ Console }} {{ println(run(ROUNDS).len()) }}
"
        ));
        assert_eq!(few, many, "{values}");
    }
}

#[test]
fn a_failing_closure_keeps_the_map_of_the_handler() {
    // The value is out of the table while the closure runs, unless a handler
    // can still read it.
    for (code, values, first, body) in [
        (
            "SHK-R001",
            "Int",
            "4611686018427387904",
            "fn(v: Int) { v + v }",
        ),
        ("SHK-R002", "Int", "0", "fn(v: Int) { 7 / v }"),
        (
            "SHK-R007",
            "Array[Int]",
            "[1]",
            "fn(v: Array[Int]) { [v[v.len()]] }",
        ),
        (
            "SHK-R003",
            "String",
            "\"s\"",
            "fn(v: String) { v.substring(5, 6).unwrap() }",
        ),
    ] {
        for handler in ["", "errdefer { println(m) }", "defer { println(m.len()) }"] {
            let src = format!(
                "fn run(m: Map[Int, {values}], k: Int) -> Map[Int, {values}] effects {{ Console }} {{
  {handler}
  m.upsert(k, {first}, {body})
}}
fn main() effects {{ Console }} {{
  let e: Map[Int, {values}] = Map.new()
  let m = run(run(e, 1), 2)
  println(m)
  println(run(m, 2))
}}
"
            );
            let run = traps(&src, code);
            assert!(run.output.contains("2: "), "{}", run.output);
        }
    }
}

const LISTS: &str = "
enum List { End, More(Int, List) }
fn list(n: Int) -> List {
  let mut t = List.End
  for i in 0..<n { t = List.More(i % 7, t) }
  t
}
";

#[test]
fn a_deeper_value_stops_at_the_limit() {
    let src = |n: usize, k: usize| {
        format!(
            "{LISTS}fn main() effects {{ Console }} {{
  let e: Map[Int, List] = Map.new()
  let m = e.upsert(1, list({n}), fn(t: List) {{ List.More(1, t) }})
  println(m.len())
  let next = m.upsert({k}, List.End, fn(t: List) {{ List.More(2, t) }})
  println(next.len())
}}
"
        )
    };
    let limit = 99_998;
    assert_eq!(completes(&src(limit - 1, 1)).output, "1\n1\n");
    assert_eq!(completes(&src(limit, 2)).output, "1\n2\n");
    let (code, output) = stops(&src(limit, 1));
    assert_eq!((code, output.as_str()), ("SHK-R005", "1\n"));
}

/// The trap of a program whose span the evaluator gives to the call, and native
/// code to the prelude. The expanded body keeps every frame of the calls.
fn stops(src: &str) -> (&'static str, String) {
    let ast = cells::load(src);
    let checked = check(&ast).unwrap();
    let mut expected = vec![];
    let code = checked.run(&mut expected).unwrap_err().code;
    let seen = ["inline", "none"].map(|passes| {
        let mut core = cells::Seed::new(src).core();
        let opt = ir::opt::OptConfig::from_disable_list(passes).unwrap();
        let verified = ir::opt::verify_aot(&mut core, &opt).unwrap();
        let native = NativeOptConfig::default();
        let jit = jit::compile_verified_with_opt(&verified, native, &opt).unwrap();
        let (mut output, mut c) = (vec![], Counts::default());
        let main = jit.function("main").unwrap();
        let error = jit.call_with_output(main, None, &mut c, Some(&mut output));
        let error = error.unwrap_err();
        assert_eq!((error.code, &output), (code, &expected), "{passes}");
        assert_eq!(c.alloc_count, c.free_count, "{passes}");
        assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{passes}");
        (format!("{error:?}"), c.frame_count)
    });
    assert_eq!(seen[0].0, seen[1].0);
    assert!(seen[0].0.contains("map_upsert"), "{}", seen[0].0);
    assert!(seen[1].1 < seen[0].1, "{seen:?}");
    (code, String::from_utf8(expected).unwrap())
}

#[test]
fn a_trap_in_the_closure_keeps_every_frame() {
    let (code, _) = stops(
        "fn run(m: Map[Int, Int], k: Int) -> Map[Int, Int] {
  m.upsert(k, 4611686018427387904, fn(v: Int) { v + v })
}
fn main() effects { Console } {
  let e: Map[Int, Int] = Map.new()
  println(run(run(run(e, 1), 2), 1))
}
",
    );
    assert_eq!(code, "SHK-R001");
}

#[test]
fn a_depth_falls_again_with_the_deepest_value() {
    let run = completes(&format!(
        "{LISTS}fn main() effects {{ Console }} {{
  let mut m: Map[Int, List] = Map.new()
  for i in 0..<6 {{ m = m.upsert(i % 3, list(40000 * (i % 3)), fn(t: List) {{ List.End }}) }}
  let mut a = [m]
  println(a.len())
  m = m.upsert(1, List.End, fn(t: List) {{ List.More(1, t) }})
  println(m)
}}
"
    ));
    assert!(run.output.starts_with("1\nMap{"), "{}", run.output);
}

#[test]
fn gradients_flow_through_an_update() {
    let run = completes(
        "fn loss(x: F64) -> F64 {
  let mut m: Map[Int, F64] = Map.new()
  for i in 0..<6 { m = m.upsert(i % 2, x, fn(v: F64) { v * x + i.to_f64() }) }
  m.get(0).unwrap() * m.get(1).unwrap()
}
fn main() effects { Console } { println((loss(1.5), 1.5.grad(loss), 1.5.hvp(loss, 1.0))) }
",
    );
    assert!(run.output.contains("Ok("), "{}", run.output);
}
