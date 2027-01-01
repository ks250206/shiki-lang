//! Issue #1242: `pop` and `push` on arrays used as stacks. Compare the fused
//! paths with the evaluator and with the generic native path.
use super::*;
use ir::opt::OptConfig;
use jit::Counts;

#[path = "array_stack_program.rs"]
mod program;
use program::STACKS;

/// The Stage 0 front end has no `Array.pop`. Lower the same functions under
/// other names, then give them the names that the prelude has in Stage 2.
fn core(src: &str) -> ir::Program<ir::core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    for f in &mut p.functions {
        let name = &mut f.signature.item.name;
        match name.as_str() {
            "pop" => *name = "<prelude>::array_pop".into(),
            "unwrap" => *name = "<prelude>::option_unwrap".into(),
            _ => {}
        }
    }
    for adt in &mut p.adts {
        if adt.item.name == "Or" {
            adt.item.name = "<prelude>::WgOr".into();
        }
    }
    p
}

struct Run {
    output: String,
    trap: Option<(String, String)>,
    counts: Counts,
}

fn native(src: &str, opt: OptConfig, config: NativeOptConfig) -> Run {
    let mut p = core(src);
    let v = ir::opt::verify_aot(&mut p, &opt).unwrap();
    let j = jit::compile_verified_with_opt(&v, config, &opt).unwrap();
    let mut counts = Counts::default();
    let mut output = Vec::new();
    let main = j.function("main").unwrap();
    let result = j.call_with_output(main, None, &mut counts, Some(&mut output));
    assert_eq!(counts.alloc_count, counts.free_count);
    assert_eq!(
        counts.alloc_count + counts.retain_count,
        counts.release_count
    );
    Run {
        output: String::from_utf8(output).unwrap(),
        trap: result.err().map(|d| (d.code.to_string(), d.message)),
        counts,
    }
}

/// Run `main` in each way. Returns the fused and the generic native run.
fn stacks(main: &str) -> [Run; 2] {
    let src = format!("{STACKS}{main}");
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let mut output = Vec::new();
            let ast = parse(&src).unwrap();
            let trap = check(&ast).unwrap().run(&mut output).err();
            let trap = trap.map(|d| (d.code.to_string(), d.message));
            let output = String::from_utf8(output).unwrap();
            let plain = NativeOptConfig {
                value_ops: false,
                ..Default::default()
            };
            let runs = [
                native(&src, OptConfig::all(), NativeOptConfig::default()),
                native(&src, OptConfig::none(), plain),
                native(&src, OptConfig::all(), plain),
            ];
            for run in &runs {
                assert_eq!(run.output, output);
                assert_eq!(run.trap, trap);
            }
            let [fused, generic, _] = runs;
            [fused, generic]
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn every_element_type_agrees_with_the_evaluator() {
    // Around the buffers that keep their room, and far beyond them.
    stacks("fn main() effects { Console } { for n in [1, 2, 31, 32, 33, 64, 200] { all(n) } }");
}

#[test]
fn shared_arrays_keep_every_element() {
    let [fused, _] = stacks("fn main() effects { Console } { snapshots(); aliases(); ranges() }");
    let out = &fused.output;
    let pairs = "[Pair { distance: 2, vertex: 1 }, Pair { distance: 4, vertex: 3 }";
    assert!(
        out.contains(&format!("\n{pairs}]\n[]\n{pairs}, Pair")),
        "{out}"
    );
    assert!(out.contains("\n[[1], [2, 3]]\n"), "{out}");
    assert!(out.contains("\n[\"ab\", \"cd\", \"ef\"]\n"), "{out}");
}

#[test]
fn empty_arrays_give_none_and_unwrap_traps() {
    let [fused, _] = stacks("fn main() effects { Console } { empties() }");
    assert!(fused.output.starts_with("none\nPair"), "{}", fused.output);
    for n in [0, 1, 40] {
        let [fused, _] = stacks(&format!(
            "fn main() effects {{ Console }} {{ underflow({n}) }}"
        ));
        let (_, message) = fused.trap.unwrap();
        assert!(message.contains("called unwrap on None"), "{message}");
        assert!(fused.output.ends_with("left\n"), "{}", fused.output);
        assert_eq!(fused.output.lines().count(), n + 1);
    }
}

/// No pop allocates an option, a tuple or a view, or changes a reference
/// count. Only growth, shrinking and the elements themselves are left.
#[test]
fn consuming_pops_and_pushes_only_touch_the_buffer() {
    let n = 2000;
    // The operations that one element still sends to the runtime: packed
    // strings are pushed and moved out there, other owners also shortened.
    for (name, allocs, operations) in [
        ("rows", 0, 0),
        ("tuples", 0, 0),
        ("ints", 0, 0),
        ("reals", 0, 0),
        ("flags", 0, 0),
        ("append", 0, 0),
        ("wide", 0, 0),
        ("texts", 1, 3),
        ("nested", 1, 6),
        ("named", 3, 8),
    ] {
        let main = format!("fn main() effects {{ Console }} {{ println({name}({n})) }}");
        let [fused, generic] = stacks(&main);
        let (f, g) = (&fused.counts, &generic.counts);
        let what = format!("{name}: {f:?}\n{g:?}");
        // Appending a row with owners retains a child for the buffer and then
        // drops the temporary record. No pop retains, and the last field that
        // is read moves out of a dead row (#1245).
        let appended = if name == "named" { n } else { 0 };
        assert_eq!(f.retain_count, appended, "{what}");
        assert!(f.alloc_count <= n * allocs + 16, "{what}");
        assert!(f.opcode_count <= n * operations + 100, "{what}");
        assert!(f.opcode_count * 3 < g.opcode_count * 2, "{what}");
        if name != "append" {
            assert!(g.alloc_count >= f.alloc_count + 2 * n - 64, "{what}");
            assert!(g.retain_count >= n, "{what}");
        }
    }
}

/// A value of a recursive type can be as deep as the limit, so the option and
/// the tuple around it keep their depth check.
#[test]
fn recursive_elements_keep_their_wrappers() {
    let [fused, _] = stacks("fn main() effects { Console } { println(trees(6)) }");
    assert!(fused.counts.alloc_count >= 2 * 127);
}
