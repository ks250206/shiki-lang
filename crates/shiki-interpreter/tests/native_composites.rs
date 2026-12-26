#![cfg(not(target_family = "wasm"))]
use shiki_interpreter::{
    check,
    native_codegen::jit::{self, Counts, Deadline},
};
use shiki_syntax::parse;

fn run(src: &str, timeout: Option<Deadline>, expected: Option<&str>) -> usize {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let mut counts = Counts::default();
    let result = jit.call_counted(jit.function("main").unwrap(), timeout, &mut counts);
    assert_eq!(result.err().map(|d| d.code), expected);
    assert_eq!(counts.alloc_count, counts.free_count);
    counts.free_count
}
#[test]
fn uniqueness_and_snapshot() {
    assert_eq!(
        run(
            "fn main() { let mut a = [1,2]\n a[0] = 3\n a = a.push(4)\n assert a[2] == 4 }",
            None,
            None
        ),
        1
    );
    assert_eq!(
        run(
            "fn main() { let mut a = [1,2]\n let v = a.as_slice()\n a[0] = 3\n assert v[0] == 1 }",
            None,
            None
        ),
        2
    );
}
#[test]
fn deadline_unwinds_live_arrays() {
    let src = "fn main() { let a = [1,2]\n defer { let x = a[0] }\n loop {} }";
    assert_eq!(run(src, Some(Deadline::after(1)), Some("SHK-R009")), 1);
}
#[test]
fn deep_release_is_iterative() {
    assert_eq!(
        run(
            include_str!("native_cases/depth.shiki"),
            None,
            Some("SHK-R005")
        ),
        shiki_interpreter::VALUE_DEPTH_LIMIT - 1 // Nil has depth one and a static owner.
    );
}

#[test]
fn replay_switch_projection_and_handler() {
    use shiki_interpreter::{ir, native_abi};
    let ast=parse("fn main() { let xs = [\"a\"]\n defer { let n = xs.len() }\n let x: Option[String] = Some(xs[0])\n match x { Some(s) => { let n = s.len() }, None => () } }").unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core(&checked).unwrap();
    let plan = native_abi::lower(&ir::verify(&core).unwrap()).unwrap();
    native_abi::verify_plan(&plan).unwrap();
    let traces = native_abi::verify_paths(&plan, ir::FnId(0), 256).unwrap();
    assert!(traces.iter().any(|t| t.trapped && t.retains > 0));
    assert!(traces.iter().any(|t| !t.trapped));
}
