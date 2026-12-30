//! #652, ADR 0372: the optimizations of the Wasm emitter keep every result,
//! error, position, effect and cleanup. Each program runs on wasm-gc, wasm
//! (Preview 1) and wasip2 with the optimizations on and off. The interpreter
//! is the reference for both.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
#[path = "selfhost_link/wasm_stage2.rs"]
mod wasm_stage2;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use wasm_stage2::{Route, direct, stage2};

const TARGETS: [&str; 3] = ["wasm-gc", "wasm", "wasip2"];
// The general passes exercised by growth.shiki. data-index needs std.data.
const PASSES: [&str; 4] = [
    "array-growth",
    "structured-control",
    "range-facts",
    "scalar-operands",
];

fn all_wasm_passes() -> String {
    format!("{},data-index", PASSES.join(","))
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures() -> PathBuf {
    root().join("crates/shiki-cli/tests/fixtures/wasm_opt")
}

fn available() -> bool {
    let found = ["wasmtime", "node"]
        .iter()
        .all(|exe| Command::new(exe).arg("--version").output().is_ok());
    if !found {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime or Node"
        );
        eprintln!("Wasmtime or Node unavailable");
    }
    found
}

fn command(source: &Path, action: &str, target: &str, disabled: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(root())
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env_remove("SHIKI_OPT_DISABLE")
        .arg(action)
        .arg(source)
        .args(["--no-cache", "--target", target]);
    if target != "interpreter" {
        // Core only: a program that needs the interpreter is an error.
        command
            .env("SHIKI_STAGE2_BIN", stage2())
            .env("SHIKI_OPT_DISABLE", disabled)
            .args(["--pipeline", "core"]);
    }
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Every target gives the bytes, the diagnostic and the status of the
/// interpreter, whichever of `sets` is disabled.
fn parity(source: &Path, sets: &[&str]) -> Output {
    let expected = command(source, "run", "interpreter", "").output().unwrap();
    let name = &source.file_name().unwrap().to_string_lossy().into_owned();
    std::thread::scope(|s| {
        for target in TARGETS {
            let expected = &expected;
            s.spawn(move || {
                for disabled in sets {
                    let case = format!("{name} on {target} without [{disabled}]");
                    let out = direct(&mut command(source, "run", target, disabled), &case);
                    assert_eq!(text(&out.stderr), text(&expected.stderr), "{case}");
                    assert_eq!(text(&out.stdout), text(&expected.stdout), "{case}");
                    assert_eq!(out.status.code(), expected.status.code(), "{case}");
                }
            });
        }
    });
    expected
}

/// Results, with every pass, without each one, and without any.
fn fixture(name: &str) {
    if available() {
        let off = all_wasm_passes();
        let mut sets = vec!["", "all", off.as_str()];
        sets.extend(PASSES);
        let out = parity(&fixtures().join(format!("{name}.shiki")), &sets);
        assert_eq!(out.status.code(), Some(0), "{name}: {out:?}");
    }
}

/// Arrays and text that grow, and older values of them.
#[test]
fn growth() {
    fixture("growth");
}

#[test]
fn forwarded_receivers_and_persistent_heaps() {
    if available() {
        for name in ["pass_through", "priorities"] {
            let path = fixtures().join(format!("{name}.shiki"));
            let out = parity(&path, &["", "array-growth", "all"]);
            assert!(out.status.success(), "{name}: {out:?}");
        }
    }
}

#[test]
fn heap_and_msgpack_avoid_copying_every_prefix() {
    if available() {
        for target in TARGETS {
            assert_eq!(
                soon(&fixtures().join("heap_msgpack.shiki"), target),
                "(Some(99999), 0, 200003, 220, 7)\n",
                "{target}"
            );
        }
    }
}

/// ADR 0427. Snapshot safety and Unicode boundaries with and without webs.
#[test]
fn bulk_copies_and_character_offsets() {
    if available() {
        let out = parity(&fixtures().join("bulk.shiki"), &["", "array-growth", "all"]);
        assert!(out.status.success(), "{out:?}");
    }
}

/// ADR 0436. Compare the fast path and portable AVL bodies to the interpreter.
#[test]
fn string_group_and_join_index() {
    if !available() {
        return;
    }
    let source = fixtures().join("data_index.shiki");
    let out = parity(&source, &["", "data-index"]);
    assert!(out.status.success(), "{out:?}");
    assert!(text(&out.stdout).ends_with(
        "1048576\nErr(\"join exceeds 1048576 rows\")\nErr(\"join exceeds 1048576 rows\")\n"
    ));
    // Exercise each matcher independently on a module without char_offset.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("index.wasm");
    let input = tmp.path().join("index.shiki");
    for query in [r#"t.group_by("k")?.size"#, r#"t.inner_join(t, "k")?.rows"#] {
        fs::write(
            &input,
            format!(
                r#"import std.data as d
fn main() -> Result[Unit, String] effects {{ Console }} {{
  let t = d.frame([d.Strings(d.series("k", ["a", "a"]))])?
  println({query})
  Ok(())
}}"#
            ),
        )
        .unwrap();
        let build = |disabled| {
            let mut cmd = command(&input, "build", "wasm-gc", disabled);
            cmd.arg("-o").arg(&path);
            let out = direct(&mut cmd, query);
            assert!(out.status.success(), "{out:?}");
            fs::read(&path).unwrap()
        };
        assert!(build("") != build("data-index"), "{query}");
    }
}

/// No interpreter oracle for the large sliding window. Its counts are exact.
#[test]
fn bulk_growth_join_and_sliding_windows_are_linear() {
    if available() {
        for target in TARGETS {
            assert_eq!(
                soon(&fixtures().join("windows.shiki"), target),
                "(300000, 100001, 499997, 100000, \"C雪🍙\")\n",
                "{target}"
            );
        }
    }
}

#[test]
fn control() {
    fixture("control");
}

/// #931. Each join adds a block parameter live only through the next
/// diamond. The saved value crosses all of them, including the loop edge.
/// #1143, #1144, #1147: parallel moves, jump tables and fused strings. The
/// JavaScript and native code of Stage 2 take the same programs.
#[test]
fn jumps_and_fused_strings() {
    for name in ["jumps", "fused"] {
        fixture(name);
        let source = fixtures().join(format!("{name}.shiki"));
        let expected = command(&source, "run", "interpreter", "").output().unwrap();
        assert!(expected.status.success(), "{expected:?}");
        for (target, disabled) in [("js", ""), ("js", "all"), ("native", ""), ("native", "all")] {
            let out = command(&source, "run", target, disabled).output().unwrap();
            let case = format!("{name} on {target} without [{disabled}]");
            assert_eq!(text(&out.stderr), text(&expected.stderr), "{case}");
            assert_eq!(text(&out.stdout), text(&expected.stdout), "{case}");
        }
    }
}

/// The JavaScript of moves and matches makes no array and tests a tag once.
#[test]
fn moves_and_matches_make_no_arrays() {
    let tmp = tempfile::tempdir().unwrap();
    let emitted = |name: &str, disabled: &str| {
        let out = tmp.path().join("out.mjs");
        let source = fixtures().join(format!("{name}.shiki"));
        let mut build = command(&source, "build", "js", disabled);
        let built = build.arg("-o").arg(&out).output().unwrap();
        assert!(built.status.success(), "{built:?}");
        // Skip the shared runtime.
        let code = fs::read_to_string(&out).unwrap();
        code[code.find("function $f0(").unwrap()..].to_owned()
    };
    for disabled in ["", "all"] {
        let code = emitted("jumps", disabled);
        assert!(!code.contains("]=["), "an array of moves [{disabled}]");
        assert!(!code.contains(".fields,"), "a spread payload [{disabled}]");
        assert!(code.contains(".tag) {"), "no switch over tags [{disabled}]");
        let literals = ["switch (Number(", ".codePointAt(0)) {"];
        for literal in literals {
            assert_eq!(code.contains(literal), disabled.is_empty(), "{literal}");
        }
        let fused = emitted("fused", disabled)
            .lines()
            .any(|l| l.contains("=\"<\"+") && l.ends_with("+\", and a longer tail>\";"));
        assert_eq!(fused, disabled.is_empty(), "[{disabled}]");
    }
}

#[test]
fn many_short_live_ranges_share_wasm_locals() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("diamonds.shiki");
    let steps = "    x = if x > 2 { x - 1 } else { x + 1 }\n".repeat(1024);
    fs::write(
        &path,
        format!(
            "fn walk(seed: Int) -> Int {{\n  let saved = seed + 7\n  let mut x = seed\n  \
             for _ in 0..<2 {{\n{steps}  }}\n  saved + x\n}}\n\
             fn main() effects {{ Console }} {{ println(walk(5)) }}\n"
        ),
    )
    .unwrap();
    let out = direct(
        command(&path, "run", "wasm-gc", "").env("SHIKI_NATIVE_COUNTS", "full"),
        "many joins",
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"15\n");
    // Count compiler work independently of machine speed. Rebuilding the
    // dense live-in/out rows took over a million reallocations here, versus
    // about 412k for the entire compile with sparse ranges.
    let log = text(&out.stderr);
    let reallocs = log
        .split_whitespace()
        .find_map(|word| word.strip_prefix("realloc_count="))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!(reallocs < 800_000, "{log}");
}

#[test]
fn iterators() {
    fixture("iterators");
}

/// Bounds, directions and positions of what `next()` leaves.
#[test]
fn tails() {
    fixture("tails");
}

/// Views that outlive a growing array, structural equality, and the floats
/// that are not equal to themselves or differ only in their sign.
#[test]
fn values() {
    fixture("values");
}

/// Loops that take the ownership of an array before their first pass: loops
/// that do not run, leave early, keep each array, or exchange two of them.
#[test]
fn loop_entries() {
    fixture("loop_entries");
}

/// Every way to make, read, change, compare and print an array of `Bool`,
/// which has one byte for each element.
#[test]
fn bool_arrays() {
    fixture("bool_arrays");
}

/// Programs that stop: the code, the position, the output before it, and
/// what `defer` and `errdefer` print on the way out.
#[test]
fn traps() {
    if !available() {
        return;
    }
    let off = all_wasm_passes();
    let mut count = 0;
    for entry in fs::read_dir(fixtures().join("traps")).unwrap() {
        let path = entry.unwrap().path();
        let out = parity(&path, &["", &off]);
        assert_eq!(out.status.code(), Some(1), "{}: {out:?}", path.display());
        assert!(
            text(&out.stderr).contains("error[SHK-R00"),
            "{}: {out:?}",
            path.display()
        );
        count += 1;
    }
    assert_eq!(count, 83);
}

/// #1140, #1141 and #1148 change the shared optimizer, so Native and Core JS
/// have to agree as well, also where the program stops.
#[test]
fn scalars() {
    fixture("scalars");
    fixture("cells");
    if !available() {
        return;
    }
    std::thread::scope(|s| {
        for name in [
            "scalars",
            "cells",
            "traps/carried_record_overflow",
            "traps/repeated_division_order",
            "traps/guarded_step_overflow",
        ] {
            s.spawn(move || {
                let source = fixtures().join(format!("{name}.shiki"));
                let expected = command(&source, "run", "interpreter", "").output().unwrap();
                for (target, disabled) in
                    [("native", ""), ("native", "all"), ("js", ""), ("js", "all")]
                {
                    let out = command(&source, "run", target, disabled).output().unwrap();
                    let case = format!("{name} on {target} without [{disabled}]");
                    assert_eq!(text(&out.stderr), text(&expected.stderr), "{case}");
                    assert_eq!(text(&out.stdout), text(&expected.stdout), "{case}");
                    assert_eq!(out.status.code(), expected.status.code(), "{case}");
                }
            });
        }
    });
}

/// Generated programs that end without an error: arrays that alias, grow,
/// change and leave their loops in every order. The ones that stop are among
/// the traps.
#[test]
fn generated() {
    if !available() {
        return;
    }
    let off = all_wasm_passes();
    let mut count = 0;
    for entry in fs::read_dir(fixtures().join("generated")).unwrap() {
        let path = entry.unwrap().path();
        let out = parity(&path, &["", &off]);
        assert_eq!(out.status.code(), Some(0), "{}: {out:?}", path.display());
        assert!(!out.stdout.is_empty(), "{}", path.display());
        count += 1;
    }
    assert_eq!(count, 8);
}

/// The library builds an array without the check of ADR 0283, so an array can
/// exceed the depth limit before the first `push`. That `push` stops even if
/// its own item is shallow. An index assignment that removes the deep item
/// does not. The limit of WASI is lower than that of the interpreter, so the
/// reference is the module without the passes.
#[test]
fn a_shallow_push_finds_a_deep_array() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let program = |name: &str, depth: usize, body: &str| {
        let path = tmp.path().join(format!("{name}{depth}.shiki"));
        fs::write(
            &path,
            format!(
                "enum Tree {{ Leaf, Node(Tree) }}\nfn main() effects {{ Console }} {{\n  \
                 let mut t = Tree.Leaf\n  for _ in 1..<{depth} {{ t = Tree.Node(t) }}\n  \
                 let mut xs = Array.from_fn(2, fn(i: Int) {{ if i == 1 {{ t }} else {{ Tree.Leaf }} }})\n  \
                 println(\"built\")\n  for i in 0..<3 {{\n    {body}\n    println(i)\n  }}\n}}\n"
            ),
        )
        .unwrap();
        path
    };
    let off = all_wasm_passes();
    let push = "xs = xs.push(Tree.Leaf)";
    let replace = "xs[1] = Tree.Leaf\n    xs = xs.push(Tree.Leaf)";
    for (target, limit) in [("wasm-gc", 100000), ("wasm", 10000), ("wasip2", 10000)] {
        for (name, depth, body, stops) in [
            ("push", limit, push, true),
            ("push", limit - 1, push, false),
            ("replace", limit, replace, false),
        ] {
            let path = program(name, depth, body);
            let case = format!("{name} {depth} on {target}");
            let [on, off] = ["", off.as_str()]
                .map(|disabled| direct(&mut command(&path, "run", target, disabled), &case));
            assert_eq!(text(&on.stderr), text(&off.stderr), "{case}");
            assert_eq!(text(&on.stdout), text(&off.stdout), "{case}");
            assert_eq!(on.status.code(), off.status.code(), "{case}");
            assert_eq!(on.status.code(), Some(i32::from(stops)), "{case}: {on:?}");
            let printed = if stops { "built\n" } else { "built\n0\n1\n2\n" };
            assert_eq!(text(&on.stdout), printed, "{case}");
            assert_eq!(
                text(&on.stderr).contains(":8:") && text(&on.stderr).contains("error[SHK-R005]"),
                stops,
                "{case}: {on:?}"
            );
        }
    }
}

/// `--pipeline core` also permits the Core emitter of the host. A record with
/// a handoff must fail the tests of this file.
#[test]
fn a_handoff_is_not_a_direct_route() {
    let record = |events: serde_json::Value| {
        serde_json::json!({
            "actualRoute": "core", "frontend": "stage2", "stage2": "external", "events": events,
        })
    };
    let output = serde_json::json!({"by": "stage2", "event": "output"});
    assert!(wasm_stage2::is_direct(&record(serde_json::json!([]))));
    assert!(wasm_stage2::is_direct(&record(serde_json::json!([output]))));
    for events in [
        serde_json::json!([
            {"by": "stage2", "event": "stage2_rejected"},
            {"by": "stage2", "event": "handoff", "from": "stage2", "to": "host"},
            {"by": "host", "event": "output"},
        ]),
        serde_json::json!([{"by": "stage2", "event": "handoff"}]),
        serde_json::json!([{"by": "host", "event": "output"}]),
    ] {
        assert!(!wasm_stage2::is_direct(&record(events.clone())), "{events}");
    }
    let mut absent = record(serde_json::json!([]));
    absent["stage2"] = "absent".into();
    assert!(!wasm_stage2::is_direct(&absent));
}

/// The output of `source`, which must end within two minutes.
fn soon(source: &Path, target: &str) -> String {
    let mut command = command(source, "run", target, "");
    let route = Route::of(&mut command);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(120) {
            child.kill().unwrap();
            panic!("{} on {target} takes too long", source.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    route.assert_direct(&format!("{} on {target}", source.display()));
    assert!(
        out.status.success(),
        "{} on {target}: {out:?}",
        source.display()
    );
    text(&out.stdout)
}

#[test]
fn collection_updates_reuse_their_disjoint_arrays() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("collections.shiki");
    fs::write(
        &source,
        r#"import std.collections
fn main() effects { Console } {
  let mut uf = collections.union_find(500000).unwrap()
  let mut bits = collections.bit_set(500000).unwrap()
  let mut components = 0
  for i in 1..<500000 {
    components += uf.component_count()
    uf = uf.union(i - 1, i).unwrap()
    bits = bits.insert(i).unwrap()
  }
  for i in 1..<500000 { bits = bits.remove(i).unwrap() }
  println((components, uf.component_count(), bits.count_ones()))
}"#,
    )
    .unwrap();
    assert_eq!(soon(&source, "wasm-gc"), "(125000249999, 1, 0)\n");
}

/// Appending takes linear time. A copy for each item would move terabytes.
#[test]
fn appending_is_linear() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("append.shiki");
    fs::write(
        &path,
        "fn main() effects { Console } {\n  let mut xs: Array[Int] = []\n  \
         for i in 0..<1000000 { xs = xs.push(if i % 2 == 0 { i } else { i + 1 }) }\n  let mut s = \"\"\n  \
         for i in 0..<200000 { s += if i % 2 == 0 { \"ab\" } else { \"cd\" } }\n  let mut t = 0\n  \
         for x in xs { t += x }\n  println((xs.len(), t, s.len()))\n}\n",
    )
    .unwrap();
    for target in TARGETS {
        assert_eq!(
            soon(&path, target),
            "(1000000, 500000000000, 400000)\n",
            "{target}"
        );
    }
}

/// Rows and record fields that alias other values keep their old contents
/// while the owner writes in place (#1154).
#[test]
fn rows_and_record_parameters() {
    fixture("rows");
}

/// Checked sums at both limits and functions without a frame (#1145).
#[test]
fn leaves_and_checked_sums() {
    fixture("leaves");
}

/// `a[i][j] += x` and `g.data[i] += x` of a `mut` parameter write in place. A
/// copy for each write would move hundreds of gigabytes.
#[test]
fn nested_and_parameter_updates_are_linear() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("grid.shiki");
    fs::write(
        &path,
        "struct Grid { data: Array[F64], w: Int }\n\
         fn fill(mut g: Grid, n: Int) -> F64 {\n  \
         for k in 0..<20 { for i in 0..<n { g.data[i] += 1.0 } }\n  g.data[n - 1]\n}\n\
         fn rows(n: Int) -> F64 {\n  let mut a = Array.filled(2, Array.filled(n, 0.0))\n  \
         for k in 0..<20 { for j in 0..<n { a[k % 2][j] += 1.0 } }\n  a[0][n - 1] + a[1][0]\n}\n\
         fn main() effects { Console } {\n  \
         let g = Grid { data: Array.filled(160000, 0.5), w: 1 }\n  \
         println((fill(g, 160000), g.data[159999], rows(160000)))\n}\n",
    )
    .unwrap();
    for target in TARGETS {
        assert_eq!(soon(&path, target), "(20.5, 0.5, 20)\n", "{target}");
    }
}

/// A traversal makes no closure for an item, so its length does not count
/// against the 65,536 closures of ADR 0283.
#[test]
fn a_traversal_makes_no_closures() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("chain.shiki");
    fs::write(
        &path,
        "fn main() effects { Console } {\n  let xs = (0..<200000).collect()\n  \
         println(xs.iter().enumerate().map(fn(p: (Int, Int)) { p.0 + p.1 })\n    \
         .filter(fn(x: Int) { x % 3 == 0 }).skip(5).take(60000).zip(xs.iter().rev())\n    \
         .chain(xs.iter().map(fn(x: Int) { (x, 1) })).step_by(2)\n    \
         .fold(0, fn(a: Int, p: (Int, Int)) { a + p.0 - p.1 }))\n}\n",
    )
    .unwrap();
    let expected = command(&path, "run", "interpreter", "").output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    for target in TARGETS {
        assert_eq!(soon(&path, target), text(&expected.stdout), "{target}");
    }
}

/// Each pass changes the module that it names, and never makes it larger
/// than the module without any, but for the buffers of `array-growth`.
#[test]
fn each_pass_has_an_effect() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let build = |target: &str, disabled: &str| {
        let artifact = tmp.path().join("app.wasm");
        let mut command = command(&fixtures().join("growth.shiki"), "build", target, disabled);
        command.arg("-o").arg(&artifact);
        let out = direct(&mut command, &format!("{target} [{disabled}]"));
        assert!(out.status.success(), "{target} [{disabled}]: {out:?}");
        fs::read(&artifact).unwrap()
    };
    for target in TARGETS {
        let on = build(target, "");
        assert_eq!(on, build(target, ""), "{target}: not deterministic");
        for pass in PASSES {
            let without = build(target, pass);
            assert_ne!(on, without, "{target} [{pass}]");
            assert_eq!(
                on.len() > without.len(),
                pass == "array-growth",
                "{target} [{pass}]"
            );
        }
        assert!(
            on.len() < build(target, &all_wasm_passes()).len(),
            "{target}"
        );
    }
}

/// The normalizations that directly follow each F64 operation of a module, as
/// pairs of inline sequences and calls of a function with the same body.
fn normalizations(module: &[u8]) -> Vec<(usize, usize)> {
    use wasmparser::{Operator, Parser, Payload, TypeRef};
    let canonical = |ops: &[Operator]| {
        matches!(ops, [
            Operator::F64Const { value },
            Operator::LocalGet { local_index: a },
            Operator::LocalGet { local_index: b },
            Operator::F64Eq,
            Operator::Select,
            ..
        ] if value.bits() == 0x7ff8_0000_0000_0000 && a == b)
    };
    let (mut imports, mut first, mut bodies) = (0, 0, vec![]);
    for payload in Parser::new(0).parse_all(module) {
        match payload.unwrap() {
            // A component holds the guest and its adapters.
            Payload::Version { .. } => (imports, first) = (0, bodies.len()),
            Payload::ImportSection(items) => {
                imports = items
                    .into_imports()
                    .filter(|i| matches!(i.as_ref().unwrap().ty, TypeRef::Func(_)))
                    .count();
            }
            Payload::CodeSectionEntry(body) => {
                let ops = body.get_operators_reader().unwrap().into_iter();
                bodies.push((imports, first, ops.map(Result::unwrap).collect::<Vec<_>>()));
            }
            _ => {}
        }
    }
    let mut found = vec![];
    for (imports, first, ops) in &bodies {
        for (i, op) in ops.iter().enumerate() {
            if !matches!(
                op,
                Operator::F64Add
                    | Operator::F64Sub
                    | Operator::F64Mul
                    | Operator::F64Div
                    | Operator::F64Sqrt
            ) {
                continue;
            }
            let (mut rest, mut inline, mut calls) = (&ops[i + 1..], 0, 0);
            loop {
                match rest {
                    [Operator::LocalTee { .. }, tail @ ..] if canonical(tail) => {
                        inline += 1;
                        rest = &tail[5..];
                    }
                    [Operator::Call { function_index }, tail @ ..]
                        if (*function_index as usize)
                            .checked_sub(*imports)
                            .is_some_and(|f| {
                                let body = &bodies[first + f].2;
                                body.len() == 7
                                    && matches!(body[0], Operator::LocalGet { local_index: 0 })
                                    && canonical(&body[1..])
                            }) =>
                    {
                        calls += 1;
                        rest = tail;
                    }
                    _ => break,
                }
            }
            found.push((inline, calls));
        }
    }
    found
}

/// #899, #904. The host drops the helper calls of the WasmGC emitter for the
/// inline sequence, which is all that WASI has. The product of the inner loop
/// has neither, since the sum is its only reader.
#[test]
fn matmul_canonicalizes_what_leaves_its_arithmetic() {
    if !available() {
        return;
    }
    let source = fixtures().join("matmul.shiki");
    assert!(parity(&source, &["", "all"]).status.success());
    let tmp = tempfile::tempdir().unwrap();
    let artifact = tmp.path().join("matmul.wasm");
    for target in TARGETS {
        let mut build = command(&source, "build", target, "");
        let out = direct(build.arg("-o").arg(&artifact), target);
        assert!(out.status.success(), "{target}: {out:?}");
        // Two products of the setup, the multiply-add, the sum and its scaling.
        assert_eq!(
            normalizations(&fs::read(&artifact).unwrap()),
            [(1, 0), (1, 0), (0, 0), (1, 0), (1, 0), (1, 0)],
            "{target}"
        );
    }
}

/// #899. A raw WasmGC module also runs without the host, so the emitter keeps
/// its helper calls. Only `decode_guest` replaces them.
#[test]
fn raw_wasmgc_modules_keep_their_helper_calls() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("raw.shiki");
    fs::write(
        &source,
        "fn f(x: F64, y: F64) -> F64 { ((x + y) * (x - y) / y).sqrt() }\n\
         fn main() effects { Console } { println(f(3.0, 2.0)) }\n",
    )
    .unwrap();
    let out = Command::new(stage2())
        .arg("emit-wasmgc")
        .stdin(fs::File::open(&source).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let hex = text(&out.stdout);
    let raw = shiki_compiler::compiler_host::decode_hex(hex.trim()).unwrap();
    assert_eq!(normalizations(&raw), [(0, 1); 5]);
    let guest = shiki_compiler::compiler_host::decode_guest(hex.trim()).unwrap();
    // Only the root leaves the function.
    let [inner @ .., root] = &normalizations(&guest)[..] else {
        panic!("no F64 operation");
    };
    assert_eq!((inner, root), (&[(0, 0); 4][..], &(1, 0)));
}

/// The number of `i64.add` or `i64.sub` and of `i64.lt_s` in the functions that hold the
/// constant `marker`.
fn sums(module: &[u8], marker: i64) -> (usize, usize) {
    use wasmparser::{Operator, Parser, Payload};
    let mut found = (0, 0);
    for payload in Parser::new(0).parse_all(module) {
        let Payload::CodeSectionEntry(body) = payload.unwrap() else {
            continue;
        };
        let ops = body.get_operators_reader().unwrap().into_iter();
        let ops: Vec<_> = ops.map(Result::unwrap).collect();
        if ops.contains(&Operator::I64Const { value: marker }) {
            let count = |op: Operator| ops.iter().filter(|&o| *o == op).count();
            found.0 += count(Operator::I64Add) + count(Operator::I64Sub);
            found.1 += count(Operator::I64LtS);
        }
    }
    found
}

/// #1145. A record of scalars has the constant depth 1. A small function that
/// calls nothing takes no frame, and its arguments are never null.
#[test]
fn scalar_records_and_leaves_have_no_limit_checks() {
    use wasmparser::{Operator, Parser, Payload};
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("leaf.shiki");
    fs::write(
        &source,
        "struct Pair { a: Int, b: Int }\n\
         fn mix(p: Pair, n: Int) -> Pair {\n  let mut q = p\n  \
         for i in 0..<n { q = if q.a > i { Pair { a: q.b, b: q.a ^ 1515850052 } } else { p } }\n  q\n}\n\
         fn main() effects { Console } {\n  let p = Pair { a: 1, b: 2 }\n  \
         for n in 0..<3 { println(mix(p, n)) }\n  println(mix(Pair { a: 5, b: 6 }, 2))\n}\n",
    )
    .unwrap();
    for target in TARGETS {
        let artifact = tmp.path().join("leaf.wasm");
        let out = direct(
            command(&source, "build", target, "")
                .arg("-o")
                .arg(&artifact),
            target,
        );
        assert!(out.status.success(), "{out:?}");
        let mut seen = 0;
        for payload in Parser::new(0).parse_all(&fs::read(&artifact).unwrap()) {
            let Payload::CodeSectionEntry(body) = payload.unwrap() else {
                continue;
            };
            let ops = body.get_operators_reader().unwrap().into_iter();
            let ops: Vec<_> = ops.map(Result::unwrap).collect();
            if !ops.contains(&Operator::I64Const { value: 1515850052 }) {
                continue;
            }
            seen += 1;
            for op in &ops {
                assert!(
                    !matches!(
                        op,
                        Operator::GlobalGet { .. }
                            | Operator::GlobalSet { .. }
                            | Operator::I32GtU
                            | Operator::Call { .. }
                            | Operator::Throw { .. }
                    ),
                    "{target}: {op:?} in {ops:?}"
                );
            }
        }
        assert_eq!(seen, 1, "{target}");
    }
    parity(&source, &["", "all"]);
}

/// #1149. `Map.insert` refuses a value that nests too deep at the call, and
/// keeps the old map, with and without a wrapper around the result.
#[test]
fn map_inserts_keep_the_depth_limit() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("deep.shiki");
    for (depth, code) in [(99999, 0), (100000, 1)] {
        fs::write(
            &source,
            format!(
                "enum List {{ Nil, Cons(Int, List) }}\n\
                 fn deep(n: Int) -> List {{\n  let mut l = List.Nil\n  \
                 for i in 0..<n - 1 {{ l = List.Cons(i, l) }}\n  l\n}}\n\
                 fn put(m: Map[Int, List], l: List) -> Map[Int, List] effects {{ Console }} {{\n  \
                 defer {{ println(m.len()) }}\n  m.insert(2, l)\n}}\n\
                 fn main() effects {{ Console }} {{\n  \
                 let m = put(Map.from([(1, List.Nil)]), deep({depth}))\n  println(m.len())\n}}\n"
            ),
        )
        .unwrap();
        let expected = command(&source, "run", "interpreter", "").output().unwrap();
        assert_eq!(expected.status.code(), Some(code), "{expected:?}");
        for disabled in ["", "inline", "all"] {
            let case = format!("{depth} without [{disabled}]");
            let out = direct(&mut command(&source, "run", "wasm-gc", disabled), &case);
            assert_eq!(text(&out.stdout), text(&expected.stdout), "{case}");
            assert_eq!(text(&out.stderr), text(&expected.stderr), "{case}");
            assert_eq!(out.status.code(), expected.status.code(), "{case}");
        }
    }
}

/// #904, #1145. A checked sum is computed once and compared. One of two words
/// is compared with nothing.
#[test]
fn sums_of_words_are_not_checked() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("sum.shiki");
    let marker = 0x5a5a_0904;
    for (sum, proven) in [
        ("(x & 0xffff_ffff) + (y & 0xffff_ffff)", true),
        (
            "((x & 0xffff_ffff) + (y & 0xffff_ffff)) & 0xffff_ffff",
            true,
        ),
        ("(0xffff_ffff & x) + 1", true),
        ("(x & 0xffff_ffff) - (y & 0xffff_ffff)", true),
        // `int.rotl` replaces the last mask here (#901), and all of them below.
        (
            "((((x & 0xffff_ffff) << 7) | ((x & 0xffff_ffff) >> 25)) & 0xffff_ffff) + (y & 0xffff_ffff)",
            true,
        ),
        (
            "((((x & 0xffff_ffff) << 7) | ((x & 0xffff_ffff) >> 25)) & 0xffff_ffff) + 1",
            true,
        ),
        // Not a rotation: the mask is not the last operation.
        (
            "((x << 7) | ((x & 0xffff_ffff) >> 25)) + (y & 0xffff_ffff)",
            false,
        ),
        ("x + y", false),
        ("(x + y) & 0xffff_ffff", false),
        ("(x & 0xffff_ffff) + y", false),
        ("x + (y & 0xffff_ffff)", false),
        ("(x & -2) + (y & 0xffff_ffff)", false),
        ("(x & 0xffff_ffff) + 9223372036854775807", false),
        ("((x & 0xffff_ffff) << 8) + (y & 0xffff_ffff)", false),
        (
            "((x & 0xffff_ffff) - (y & 0xffff_ffff)) + (y & 0xffff_ffff)",
            false,
        ),
    ] {
        // The branch keeps `f` out of `main`, whose loop has a comparison.
        fs::write(
            &source,
            format!(
                "fn f(x: Int, y: Int) -> Int {{ if x == y {{ {marker} }} else {{ ({sum}) ^ {marker} }} }}\n\
                 fn main() effects {{ Console }} {{\n  let xs = [3, 4, 5]\n  \
                 println(xs.iter().map(fn(x: Int) {{ f(x, xs[0]) }}).collect())\n}}\n"
            ),
        )
        .unwrap();
        std::thread::scope(|s| {
            for target in TARGETS {
                for disabled in ["", "range-facts"] {
                    let (source, artifact) = (&source, tmp.path());
                    s.spawn(move || {
                        let case = format!("{sum} on {target} [{disabled}]");
                        let artifact = artifact.join(format!("{target}{disabled}.wasm"));
                        let mut build = command(source, "build", target, disabled);
                        let out = direct(build.arg("-o").arg(&artifact), &case);
                        assert!(out.status.success(), "{out:?}");
                        let found = sums(&fs::read(&artifact).unwrap(), marker);
                        if proven && disabled.is_empty() {
                            assert_eq!(found, (1, 0), "{case}");
                        } else {
                            // Each `+` or `-` of the source is one operation.
                            let added = sum.matches(" + ").count() + sum.matches(" - ").count();
                            assert!(found.0 == added && found.1 >= 1, "{case}: {found:?}");
                        }
                    });
                }
            }
        });
    }
}

/// #901, #904. The function with the 48 `i32.rotl` of ChaCha20 also computes
/// each sum of words once, although rotations have replaced the masks of many
/// operands. The two loop conditions compare, and so does `x12 + blk`: the
/// block number has no limit.
#[test]
fn sums_of_rotations_are_not_checked() {
    use wasmparser::{Operator, Parser, Payload};
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let module = tmp.path().join("chacha20.wasm");
    for target in TARGETS {
        for (disabled, expected) in [("", (65, 4)), ("range-facts", (65, 100))] {
            let source = fixtures().join("chacha20.shiki");
            let mut build = command(&source, "build", target, disabled);
            let out = direct(build.arg("-o").arg(&module), target);
            assert!(out.status.success(), "{target}: {out:?}");
            let mut found = vec![];
            for payload in Parser::new(0).parse_all(&fs::read(&module).unwrap()) {
                let Payload::CodeSectionEntry(body) = payload.unwrap() else {
                    continue;
                };
                let ops = body.get_operators_reader().unwrap().into_iter();
                let ops: Vec<_> = ops.map(Result::unwrap).collect();
                let count = |op: Operator| ops.iter().filter(|&o| *o == op).count();
                if count(Operator::I32Rotl) == 48 {
                    found.push((count(Operator::I64Add), count(Operator::I64LtS)));
                }
            }
            assert_eq!(found, [expected], "{target} [{disabled}]");
        }
    }
}

/// Values at the limits, in straight code and through loop parameters.
#[test]
fn words() {
    fixture("words");
}

/// ADR 0420. The bits of F64 results do not depend on the engine.
#[test]
fn f64_results_have_the_bits_of_the_interpreter() {
    if !available() {
        return;
    }
    let out = parity(&fixtures().join("f64_bits.shiki"), &["", "all"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(text(&out.stdout).lines().count(), 1 + 28 * (1 + 4 * 28));
}

#[test]
fn consuming_collection_fields_and_decimal_parsing() {
    if !available() {
        return;
    }
    for name in ["owned_fields", "parse_decimal"] {
        let source = fixtures().join(format!("{name}.shiki"));
        let out = parity(&source, &["", "array-growth", "all"]);
        assert!(out.status.success(), "{name}: {out:?}");
    }
}

// Stage 0 cannot parse a spread. Use an independent stdout oracle to
// distinguish a reordered suffix from an error shared by all emitters.
#[test]
fn spread_order_and_first_trap() {
    if !available() {
        return;
    }
    for (name, expected, trap) in [
        (
            "forward_spread",
            "3\n2\n1\n([1, 2, 3], [2, 4, 6])\n0\n3\n1\n5\n2\n7\n3\n9\n\
             ([2, 4, 6], [2, 4, 6, 0, 3, 1, 5, 2, 7, 3, 9])\n10\n11\n12\n[10, 11, 12]\n13\n[1, 2, 3, 13, 2, 4, 6]\n\
             ([1, 2, 3], 15, 19, 7, 9)\n([1, 2], [1, 2, 1, 2, 1, 2, 1, 2])\n",
            false,
        ),
        ("spread_trap", "1\n0\n[1, 2]\n", true),
    ] {
        let source = fixtures().join(format!("{name}.shiki"));
        for target in ["native", "wasm-gc", "wasm", "wasip2", "js"] {
            let out = command(&source, "run", target, "").output().unwrap();
            assert_eq!(text(&out.stdout), expected, "{name} {target}: {out:?}");
            assert_eq!(out.status.success(), !trap, "{name} {target}: {out:?}");
            if trap {
                assert!(text(&out.stderr).contains("SHK-R002"), "{out:?}");
            }
        }
    }
}

/// Private update calls and scalarized fields must not change snapshots.
/// A cleanup can still inspect a borrowed argument after a later trap.
#[test]
fn ownership_and_collect_windows() {
    if !available() {
        return;
    }
    for (name, trap) in [
        ("transfers", None),
        ("forward_trap", Some("SHK-R007")),
        ("collect_windows", None),
        ("transfer_trap", Some("SHK-R007")),
        ("collect_trap", Some("SHK-R002")),
    ] {
        let source = fixtures().join(format!("{name}.shiki"));
        let out = parity(&source, &["", "array-growth", "escape-analysis", "all"]);
        assert_eq!(out.status.success(), trap.is_none(), "{name}: {out:?}");
        if let Some(code) = trap {
            assert!(text(&out.stderr).contains(code), "{out:?}");
        }
        let native = command(&source, "run", "native", "").output().unwrap();
        assert_eq!(native.status.code(), out.status.code(), "{native:?}");
        assert_eq!(native.stdout, out.stdout, "{name}");
        assert_eq!(native.stderr, out.stderr, "{name}");
    }
}

#[test]
fn promoted_numeric_calls_and_finite_tail_loops() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    // Multiple call sites, repeated callback calls, and an escaping callback.
    let callbacks = fixtures().join("callbacks.shiki");
    let out = parity(&callbacks, &["", "inline", "escape-analysis"]);
    assert_eq!(out.stdout, b"4\n10\n62\n13\n");
    let trap = fixtures().join("inline_trap.shiki");
    let out = parity(&trap, &["", "inline"]);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains(":1:26: error[SHK-R001]"));
    let source = fixtures().join("scalar_calls.shiki");
    assert!(parity(&source, &["", "inline", "all"]).status.success());
    let module = tmp.path().join("scalar.wasm");
    for target in TARGETS {
        let mut build = command(&source, "build", target, "");
        let out = direct(build.arg("-o").arg(&module), target);
        assert!(out.status.success(), "{out:?}");
        for payload in wasmparser::Parser::new(0).parse_all(&fs::read(&module).unwrap()) {
            if let wasmparser::Payload::CodeSectionEntry(body) = payload.unwrap() {
                for op in body.get_operators_reader().unwrap() {
                    assert!(
                        !matches!(
                            op.unwrap(),
                            wasmparser::Operator::CallRef { .. }
                                | wasmparser::Operator::StructNew { .. }
                        ),
                        "{target}"
                    );
                }
            }
        }
    }
    let source = tmp.path().join("finite.shiki");
    fs::write(
        &source,
        r#"fn go(i: Int, n: Int, acc: Int) -> Int {
  if i >= n { acc } else { go(i + 1, n, acc + i) }
}
fn down(n: Int, acc: Int) -> Int {
  if n <= 0 { acc } else { down(n - 1, acc + 1) }
}
fn main() effects { Console } {
  println(go(0, 15000, 0))
  println(down(15000, 0))
}"#,
    )
    .unwrap();
    for target in TARGETS.into_iter().chain(["native"]) {
        let out = command(&source, "run", target, "").output().unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"112492500\n15000\n");
    }
}

#[test]
fn exact_collect_reserves_native_lanes() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("lanes.shiki");
    let app = tmp.path().join("lanes.exe");
    fs::write(
        &source,
        r#"fn mapped(xs: Array[Int]) -> Array[Int] {
  xs.iter().map(fn(i: Int) { i * 3 }).map(fn(i: Int) { i + 1 }).collect()
}
fn main() effects { Console } {
  let xs = (0..<8000).map(fn(i: Int) { i + 1 }).collect()
  let fs = xs.iter().map(fn(i: Int) { i.to_f64() }).collect()
  let mut a = 0
  let mut b = 0.0
  for _ in 0..<20 {
    let ints = mapped(xs)
    let floats = fs.iter().map(fn(x: F64) { x * 3.0 }).map(fn(x: F64) { x + 1.0 }).collect()
    a += ints[7999]
    b = b + floats[7999]
  }
  println(a)
  println(b)
}"#,
    )
    .unwrap();
    let out = command(&source, "build", "native", "")
        .env("SHIKI_NATIVE_INSTRUMENT", "1")
        .arg("--release")
        .arg("-o")
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let run = Command::new(app)
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"480020\n480020\n");
    // The two bounds must not spill into Slots on each of the 40 collects.
    let log = text(&run.stderr);
    let syncs = log
        .split_whitespace()
        .find_map(|word| word.strip_prefix("sync_count="))
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!(syncs < 20, "{log}");
    assert!(
        text(&run.stderr)
            .split_whitespace()
            .any(|s| s == "realloc_count=0"),
        "{run:?}"
    );
}

/// #903. Facts that a check or an update leaves for what it dominates, with
/// snapshots, joins, views, cleanups and inclusive bounds between them.
#[test]
fn dominated_checks() {
    for name in ["dominated", "dominated_matmul", "dominated_sieve"] {
        fixture(name);
    }
}

/// How often the function that returns the marked number compares an index
/// with a length, how often it tests an ownership flag before a write, and how
/// often before a loop.
fn checks(module: &[u8]) -> [usize; 3] {
    use wasmparser::{Operator, Parser, Payload};
    let mut found = vec![];
    for payload in Parser::new(0).parse_all(module) {
        let Payload::CodeSectionEntry(body) = payload.unwrap() else {
            continue;
        };
        let ops: Vec<_> = body
            .get_operators_reader()
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect();
        let marked = ops.iter().any(|op| match op {
            Operator::I64Const { value } => *value == 987_654_321,
            Operator::F64Const { value } => value.bits() == 987_654_321_f64.to_bits(),
            _ => false,
        });
        if marked {
            let bounds = ops.iter().filter(|op| matches!(op, Operator::I64GeU));
            // Not the condition `!x`, which has no buffer to copy.
            let flags = ops.windows(5).filter(|w| {
                matches!(
                    w,
                    [
                        Operator::LocalGet { .. },
                        Operator::I32Eqz,
                        Operator::If { .. },
                        Operator::LocalGet { .. },
                        Operator::RefAsNonNull
                    ]
                )
            });
            let entries = ops.windows(4).filter(|w| {
                matches!(
                    w,
                    [
                        Operator::LocalGet { .. },
                        Operator::I32Eqz,
                        Operator::I32And,
                        Operator::If { .. }
                    ]
                )
            });
            found.push([bounds.count(), flags.count(), entries.count()]);
        }
    }
    assert_eq!(found.len(), 1);
    found[0]
}

/// #903. The bounds checks and ownership tests that stay in the two loops.
/// An array from another function may have other holders. Then the first
/// update in front of the sieve tests the flag. The product has none, so each
/// of its two loops tests it once before the first pass.
#[test]
fn dominated_checks_leave_the_module() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("app.shiki");
    let path = tmp.path().join("app.wasm");
    for (name, on, off, borrowed) in [
        ("matmul", [6, 0, 0], [9, 0, 0], [6, 0, 2]),
        ("sieve", [3, 0, 0], [8, 0, 0], [5, 1, 0]),
    ] {
        let program =
            fs::read_to_string(fixtures().join(format!("dominated_{name}.shiki"))).unwrap();
        let (head, main) = program.split_once("fn main()").unwrap();
        let other = format!(
            "{}fn made[T](n: Int, x: T) -> Array[T] {{ Array.filled(n, x) }}\nfn main(){main}",
            head.replace("Array.filled(", "made(")
        );
        for (text, disabled, expected) in [
            (&program, "", on),
            (&program, "range-facts", off),
            (&other, "", borrowed),
        ] {
            fs::write(&source, text).unwrap();
            let mut cmd = command(&source, "build", "wasm-gc", disabled);
            let out = direct(cmd.arg("-o").arg(&path), name);
            assert!(out.status.success(), "{out:?}");
            let found = checks(&fs::read(&path).unwrap());
            assert_eq!(found, expected, "{name} [{disabled}]");
        }
    }
}

/// #903. Lowering puts the switch on `Array.filled` in the block of the call.
/// In verified Core it can also stand in a loop after the call and give out
/// one array again and again. The fixture stops if an update reached the array
/// of an earlier round.
#[test]
fn a_repeated_switch_shares_its_array() {
    if !available() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for file in fs::read_dir(root().join("compiler")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") && !path.ends_with("main.shiki") {
            fs::copy(&path, tmp.path().join(path.file_name().unwrap())).unwrap();
        }
    }
    // The Core reader and the instruction splice below expect LF on Windows too.
    let outside = fs::read_to_string(fixtures().join("repeated_switch.core"))
        .unwrap()
        .replace("\r\n", "\n");
    let call = outside
        .split_inclusive('\n')
        .find(|line| line.contains("call f1"))
        .unwrap();
    let start = "    v3: Int = param @0:0..1\n";
    let inside = outside
        .replace(call, "")
        .replace(start, &format!("{start}{call}"));
    let driver = tmp.path().join("driver.shiki");
    fs::write(
        &driver,
        format!(
            r#"module driver
import ir
import verify
import wasm_opt
import wasmgc
fn main() effects {{ Console }} {{
  for text in [{outside:?}, {inside:?}] {{
    let p = ir.read(text).unwrap()
    assert verify.verify(p).is_empty()
    let f = p.functions[0]
    let g = wasm_opt.flow(f)
    let sizes = wasm_opt.sized(f, g, Set.new().insert(1))
    let owned = wasm_opt.growth_with_calls(f, g, Map.new(), Set.new(), sizes, false, true).owned
    println((sizes.len(), owned.contains(4), owned.contains(7)))
    println(wasmgc.emit(p).unwrap().iter().map(fn(b: Int) {{ b.to_string() }}).collect().join(","))
  }}
}}"#
        ),
    )
    .unwrap();
    let out = command(&driver, "run", "interpreter", "").output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let printed = text(&out.stdout);
    let lines: Vec<_> = printed.lines().collect();
    assert_eq!(lines.len(), 4, "{printed}");
    let host = root().join("crates/shiki-cli/src/backend/wasmgc/host.mjs");
    let runner = tmp.path().join("run.mjs");
    fs::write(
        &runner,
        format!(
            r#"import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}));
const bytes = Uint8Array.from(process.argv[2].split(",").map(Number));
const loaded = await instantiate(await WebAssembly.compile(bytes, {{ builtins: ["js-string"] }}), {{}});
await loaded.host.main();
console.log("done");
"#,
            host.canonicalize().unwrap()
        ),
    )
    .unwrap();
    for (name, owned, module) in [
        ("outside", "(0, false, false)", 1),
        ("inside", "(1, true, true)", 3),
    ] {
        assert_eq!(lines[module - 1], owned, "{name}");
        let out = Command::new("node")
            .arg(&runner)
            .arg(lines[module])
            .output()
            .unwrap();
        assert_eq!(text(&out.stdout), "done\n", "{name}: {out:?}");
    }
}

#[test]
fn array_transfer_parameters_and_modules() {
    use wasmparser::{CompositeInnerType, Parser, Payload, ValType};
    if !available() {
        return;
    }
    let input = fixtures().join("transfer_params.shiki");
    let out = parity(&input, &["", "array-growth"]);
    assert_eq!(out.stdout, b"[4, 3]\n");
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("transfer.wasm");
    let out = direct(
        command(&input, "build", "wasm-gc", "").arg("-o").arg(&path),
        "transfer parameters",
    );
    assert!(out.status.success(), "{out:?}");
    let bytes = fs::read(path).unwrap();
    let mut signatures = 0;
    for payload in Parser::new(0).parse_all(&bytes) {
        if let Payload::TypeSection(section) = payload.unwrap() {
            for group in section {
                for ty in group.unwrap().into_types() {
                    if let CompositeInnerType::Func(sig) = ty.composite_type.inner
                        && matches!(sig.params(), [_, ValType::Ref(_), ValType::I32])
                        && matches!(sig.results(), [ValType::Ref(_), ValType::I32])
                    {
                        signatures += 1;
                    }
                }
            }
        }
    }
    // The module function, local function, method, both forwarding
    // wrappers and the recursive Console function take the array last.
    assert_eq!(signatures, 6);
}

#[test]
fn exact_collect_in_source_and_package_entry_points() {
    use std::io::Write;
    let path = fixtures().join("collect_exact.shiki");
    for args in [&[][..], &["--target", "js"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_STAGE2_BIN", stage2())
            .env_remove("SHIKI_FRONTEND")
            .arg("run")
            .arg(&path)
            .args(["--no-cache", "--pipeline", "core"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"[2, 4, 6]\n");
    }
    let source = fs::read_to_string(path).unwrap();
    let prelude = include_str!("../../shiki-interpreter/src/ir/prelude.shiki");
    let mut child = Command::new(stage2())
        .args(["emit-wasi", "--package", "--core"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write!(
        child.stdin.take().unwrap(),
        "@\0\0main.shiki\0{source}\0<prelude>\0\0<prelude>\0{prelude}"
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(out.stdout.starts_with(b"SHKC\x01"));
}

#[test]
fn collect_reserves_only_compatible_lanes() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("collect.exe");
    for (name, limit) in [
        ("collect_layouts", 400000),
        ("collect_bool", 400000),
        ("collect_fallback", 96000),
    ] {
        let source = fixtures().join(format!("{name}.shiki"));
        let out = command(&source, "build", "native", "")
            .env("SHIKI_NATIVE_INSTRUMENT", "1")
            .arg("--release")
            .arg("-o")
            .arg(&app)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        // Linux RLIMIT_AS makes the speculative 128 MB Int allocation
        // fail while leaving room to run the first callback.
        let mut run = if cfg!(target_os = "linux") {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                r#"ulimit -v "$1" && exec "$2""#,
                "collect",
                &limit.to_string(),
            ])
            .arg(&app);
            c
        } else {
            Command::new(&app)
        };
        let out = run.env("SHIKI_NATIVE_COUNTS", "full").output().unwrap();
        let log = text(&out.stderr);
        if name == "collect_fallback" {
            assert!(!out.status.success() && log.contains("SHK-R002"), "{log}");
            continue;
        }
        assert!(out.status.success(), "{log}");
        let zeroed = log
            .split_whitespace()
            .find_map(|w| w.strip_prefix("zero_init_bytes="))
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert!(zeroed < 4096, "{log}");
        if name == "collect_bool" {
            assert_eq!(out.stdout, b"(16000000, true, false)\n");
            assert!(
                log.split_whitespace().any(|x| x == "realloc_count=0"),
                "{log}"
            );
        } else {
            assert_eq!(out.stdout, b"(false, Some(199999), 200000, \"b\")\n");
        }
    }
}

/// For each function body of a module, its `i32.rotl` and its calls of the
/// signature `(i64, i64) -> i64`, which only `rotl32` has in the fixture.
fn rotations(bytes: &[u8]) -> Vec<(usize, usize)> {
    use wasmparser::{CompositeInnerType, Operator, Parser, Payload, TypeRef, ValType};
    let (mut binary, mut functions, mut bodies) = (vec![], vec![], vec![]);
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.unwrap() {
            Payload::TypeSection(section) => {
                for ty in section.into_iter().flat_map(|g| g.unwrap().into_types()) {
                    binary.push(
                        matches!(&ty.composite_type.inner, CompositeInnerType::Func(sig)
                        if sig.params() == [ValType::I64; 2] && sig.results() == [ValType::I64]),
                    );
                }
            }
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    if let TypeRef::Func(ty) = import.unwrap().ty {
                        functions.push(ty);
                    }
                }
            }
            Payload::FunctionSection(section) => functions.extend(section.into_iter().flatten()),
            Payload::CodeSectionEntry(body) => {
                let ops: Vec<_> = body.get_operators_reader().unwrap().into_iter().collect();
                let ops: Vec<_> = ops.into_iter().map(Result::unwrap).collect();
                let calls = ops.iter().filter(|op| {
                    matches!(op, Operator::Call { function_index: f }
                        if binary[functions[*f as usize] as usize])
                });
                let calls = calls.count();
                let mut rotations = 0;
                for (i, op) in ops.iter().enumerate() {
                    if matches!(op, Operator::I32Rotl) {
                        rotations += 1;
                        assert!(
                            matches!(
                                ops[i - 2..=i + 1],
                                [
                                    Operator::I32WrapI64,
                                    Operator::I32Const { value: 1..=31 },
                                    _,
                                    Operator::I64ExtendI32U
                                ]
                            ),
                            "{:?}",
                            &ops[i - 2..=i + 1]
                        );
                    }
                }
                bodies.push((rotations, calls));
            }
            _ => {}
        }
    }
    bodies
}

/// #901. A guarded `rotl32` with a literal count is copied into its caller
/// and becomes one `i32.rotl`. Each half also works without the other.
#[test]
fn guarded_rotations() {
    if !available() {
        return;
    }
    let chacha = fixtures().join("chacha20.shiki");
    let looks = fixtures().join("rotations.shiki");
    std::thread::scope(|s| {
        for source in [&chacha, &looks] {
            s.spawn(move || {
                let out = parity(source, &["", "inline", "scalar-operands", "all"]);
                assert!(out.status.success(), "{out:?}");
            });
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let build = |source: &Path, target: &str, disabled: &str| {
        let module = tmp.path().join("app.wasm");
        let mut build = command(source, "build", target, disabled);
        let out = direct(build.arg("-o").arg(&module), target);
        assert!(out.status.success(), "{target} [{disabled}]: {out:?}");
        rotations(&fs::read(&module).unwrap())
    };
    // The third target wraps the module of the second in a component.
    for target in ["wasm-gc", "wasm"] {
        let on = build(&chacha, target, "");
        assert!(on.contains(&(48, 0)), "{target}: {on:?}");
        assert!(on.iter().all(|(_, calls)| *calls == 0), "{target}: {on:?}");
        let calls = build(&chacha, target, "inline");
        assert!(calls.contains(&(0, 48)), "{target}: {calls:?}");
        let shifts = build(&chacha, target, "scalar-operands");
        assert!(shifts.iter().all(|b| *b == (0, 0)), "{target}: {shifts:?}");
        // Only the first group of the fixture. `show` then takes four of
        // them, `rot(x, 1)` and `rot(x, 31)`. `rot(305419896, 8)` becomes a
        // constant. An unknown count, an unknown branch, a loop, two
        // residuals that can trap and three functions that could recurse
        // leave their eight calls.
        let found = build(&looks, target, "inline");
        let sum = |bodies: &[(usize, usize)]| bodies.iter().map(|b| b.0).sum::<usize>();
        assert_eq!(sum(&found), 5, "{target}: {found:?}");
        let found = build(&looks, target, "");
        assert!(found.contains(&(6, 8)), "{target}: {found:?}");
    }
}

/// #901. A copy takes no logical frame, so it may only replace a call that
/// cannot reach the limit. The shift errors keep the span of the operator.
#[test]
fn guarded_leaves_keep_traps_and_the_call_depth() {
    if !available() {
        return;
    }
    const ROT: &str = "fn rot(x: Int, k: Int) -> Int {\n  let v = x & 4294967295\n  ((v << k) | (v >> (32 - k))) & 4294967295\n}\n";
    let count = |k: i32| {
        (
            format!("count {k}"),
            format!(
                "{ROT}fn main() effects {{ Console }} {{\n  println(1)\n  println(rot(-5, {k}))\n}}"
            ),
            (!(0..=32).contains(&k)).then_some("SHK-R001"),
        )
    };
    // `main`, n + 1 frames of `down` and one of `leaf`.
    let depth = |n: i32| {
        (
            format!("depth {}", n + 3),
            format!(
                "fn leaf(n: Int) -> Int {{ if n > 100 {{ 1 }} else {{ n }} }}\nfn down(n: Int) -> Int {{ if n == 0 {{ leaf(9) }} else {{ leaf(1) + down(n - 1) }} }}\nfn main() effects {{ Console }} {{\n  println(1)\n  println(down({n}))\n}}"
            ),
            (n + 3 > 10000).then_some(":1:4: error[SHK-R005]"),
        )
    };
    let mut cases: Vec<_> = [-1, 0, 1, 31, 32, 33, 64].map(count).into();
    cases.extend([9996, 9997, 9998].map(depth));
    let tmp = tempfile::tempdir().unwrap();
    let (tmp, cases) = (tmp.path(), &cases);
    std::thread::scope(|s| {
        for (i, (name, source, trap)) in cases.iter().enumerate() {
            s.spawn(move || {
                let path = tmp.join(format!("case{i}.shiki"));
                fs::write(&path, source).unwrap();
                let out = parity(&path, &["", "inline", "all"]);
                assert_eq!(out.status.success(), trap.is_none(), "{name}: {out:?}");
                assert!(out.stdout.starts_with(b"1\n"), "{name}: {out:?}");
                assert!(
                    text(&out.stderr).contains(trap.unwrap_or("")),
                    "{name}: {out:?}"
                );
            });
        }
    });
    // The interpreter names the caller when `rot` itself exceeds the limit.
    let path = tmp.join("rot.shiki");
    for (n, code) in [(9997, 0), (9998, 1)] {
        let source = format!(
            "{ROT}fn down(n: Int) -> Int {{ if n == 0 {{ rot(9, 7) }} else {{ rot(1, 1) + down(n - 1) }} }}\nfn main() effects {{ Console }} {{ println(down({n})) }}"
        );
        fs::write(&path, source).unwrap();
        for target in TARGETS {
            for disabled in ["", "inline"] {
                let out = direct(&mut command(&path, "run", target, disabled), target);
                assert_eq!(out.status.code(), Some(code), "{target}: {out:?}");
                let at = text(&out.stderr).contains("rot.shiki:1:4: error[SHK-R005]");
                assert_eq!(at, code == 1, "{target}: {out:?}");
            }
        }
    }
}

/// #901. The Core that `inline` makes: a module grows by at most 8,192
/// instructions, and a function with a call in any block is never copied.
#[test]
fn inlining_limits() {
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(root())
        .env_remove("SHIKI_STAGE2_BIN")
        .args(["test", "compiler/wasmgc.shiki", "--filter", "inlining_"])
        .args(["--timeout-ms", "120000"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let report = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(report.contains("3 test(s) passed"), "{report}");
}

#[test]
fn fixed_width_limits_conversions_and_membership() {
    if !available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    // Compile each conversion alone. A collection would mask a missing prelude.
    let check = |src: &str| {
        fs::write(&file, src).unwrap();
        let out = parity(&file, &[""]);
        assert!(out.status.success(), "{out:?}");
    };
    for ty in ["U64", "U32", "U8"] {
        check(&format!(
            "fn main() effects {{ Console }} {{ println({ty}.try_from(42).unwrap()) }}"
        ));
    }
    check(
        r#"fn main() effects { Console } {
  println((F32.NAN.is_nan(), F32.INFINITY.is_infinite(), F32.MAX.is_finite(), F32.MIN == -F32.MAX))
}"#,
    );
    check(
        r#"enum St { Idle, Busy(Int) }
fn main() effects { Console } {
  let m = Map.new().insert("a", 1)
  let s = Set.new().insert(7)
  let st = St.Busy(3)
  println((2 in [1, 2, 3], st in [.Idle, .Busy(3)], 5 in 0..<10, 10 in 0..<10,
           10 in 0..=10, 'm' in 'a'..='z', "bc" in "abcd", "a" in m, 7 in s))
}"#,
    );
}
