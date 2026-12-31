//! Issue #656. Programs that the checker accepts must also pass Core
//! verification and print what the reference interpreter prints, and every
//! command must name the line and column that the user wrote.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/emitter.rs"]
mod emitter;
#[path = "../../shiki-interpreter/tests/ir_console/mod.rs"]
mod ir_console;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
};

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
                return (dir, stage.into());
            }
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(exe: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .current_dir(dir)
        .args(args)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .output()
        .unwrap()
}

/// The seed's evaluator. A distribution binary defaults to its embedded
/// Stage 2, which must not be its own reference.
fn interpret(dir: &Path, file: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["run", file])
        .env("SHIKI_FRONTEND", "stage0")
        .env_remove("SHIKI_TEST_EMITTER")
        .output()
        .unwrap()
}

fn native(dir: &Path, file: &str) -> Output {
    run(
        compiler(),
        dir,
        &["run", file, "--target", "native", "--pipeline", "core"],
    )
}

fn printed(out: Output, label: &str) -> String {
    assert!(out.status.success(), "{label}: {}", text(&out.stderr));
    text(&out.stdout)
}

fn main_of(body: &str) -> String {
    format!("fn main() effects {{ Console, State }} {{\n{body}\n}}\n")
}

/// `Tensor` of `Tensor[F64, 2, 3].solve`.
fn type_name(label: &str) -> &str {
    let label = label.strip_prefix("named ").unwrap_or(label);
    label.split(['.', '[']).next().unwrap()
}

/// How each builtin method is lowered, as `selfhost/prelude_signatures.shiki`
/// prints it. `edit` changes the checker's method table first.
fn audit(dir: &Path, edit: impl Fn(&str) -> String) -> String {
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler");
    for file in fs::read_dir(sources).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") && !path.ends_with("main.shiki") {
            fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
    // The native preludes, as `cli.full_prelude` joins them.
    let prelude = concat!(
        include_str!("../../shiki-interpreter/src/ir/prelude.shiki"),
        "\n",
        include_str!("../../shiki-interpreter/src/ir/complex.shiki"),
        "\n",
        include_str!("../../shiki-interpreter/src/ir/basic.shiki"),
    );
    let driver = include_str!("selfhost/prelude_signatures.shiki").replace(
        "let source = PRELUDE",
        &format!(
            "let source = {} + \"\\n\" + lower.FORMAT_PRELUDE",
            serde_json::to_string(prelude).unwrap()
        ),
    );
    fs::write(dir.join("driver.shiki"), driver).unwrap();
    let table = dir.join("signatures.shiki");
    let edited = edit(&fs::read_to_string(&table).unwrap());
    fs::write(table, edited).unwrap();
    printed(interpret(dir, "driver.shiki"), "audit")
}

const INVENTORY: &str = include_str!("selfhost/prelude_inventory.txt");

/// The methods which are only in the table or only in the pinned inventory.
fn inventory_changes(out: &str) -> Vec<String> {
    let lines = |text: &str| -> BTreeSet<String> {
        text.lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect()
    };
    let (found, pinned) = (inventory(out), lines(INVENTORY));
    let found = lines(&found);
    let added = found.difference(&pinned).map(|l| format!("+ {l}"));
    let dropped = pinned.difference(&found).map(|l| format!("- {l}"));
    added.chain(dropped).collect()
}

fn inventory(out: &str) -> String {
    let mut lines: Vec<_> = out
        .lines()
        .map(|line| match line.split_once('\t') {
            Some((_, label)) => format!("absent {label}"),
            None => line.to_owned(),
        })
        .collect();
    lines.sort();
    lines.join("\n") + "\n"
}

/// A signature that is lost, or that asks for another effect than its
/// lowering has, does not pass the audit.
#[test]
fn changed_signatures_fail_the_audit() {
    let without = |head: &'static str| {
        move |table: &str| {
            let count = table.lines().filter(|l| l.contains(head)).count();
            assert_eq!(count, 1, "{head}");
            table
                .lines()
                .filter(|l| !l.contains(head))
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    for (head, line) in [
        ("\"Iterator[T].fold =>", "- prelude Iterator[T].fold: "),
        ("\"F64.sqrt =>", "- intrinsic F64.sqrt: "),
        (
            "\"Tensor[F64, 2, 2].solve =>",
            "- absent Tensor[F64, 2, 2].solve: ",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let changes = inventory_changes(&audit(tmp.path(), without(head)));
        assert_eq!(changes.len(), 1, "{head}: {changes:?}");
        assert!(changes[0].starts_with(line), "{head}: {changes:?}");
    }
    let tmp = tempfile::tempdir().unwrap();
    let out = audit(tmp.path(), |table| {
        let pure = "\"F64.sqrt => fn() -> F64\"";
        assert_eq!(table.matches(pure).count(), 1);
        table.replace(pure, "\"F64.sqrt => fn() -> F64 effects { Console }\"")
    });
    let wrong: Vec<_> = out.lines().filter(|l| l.starts_with("mismatch")).collect();
    assert!(
        matches!(wrong[..], [line] if line.contains("intrinsic f64.sqrt has no effects")),
        "{wrong:?}"
    );
}

/// The checker's method table, the prelude and the intrinsics agree.
#[test]
fn prelude_signatures_match_the_checker() {
    let tmp = tempfile::tempdir().unwrap();
    let out = audit(tmp.path(), str::to_owned);
    if std::env::var_os("SHIKI_BLESS").is_some() {
        let head: String = INVENTORY
            .lines()
            .take_while(|l| l.starts_with('#'))
            .map(|l| format!("{l}\n"))
            .collect();
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/selfhost/prelude_inventory.txt");
        fs::write(path, head + "\n" + &inventory(&out)).unwrap();
        return;
    }
    let changes = inventory_changes(&out);
    assert!(
        changes.is_empty(),
        "prelude_inventory.txt differs (set SHIKI_BLESS=1 to accept):\n{}",
        changes.join("\n")
    );
    // One line per method: how it is lowered, or what disagrees.
    let mut found = BTreeMap::<&str, BTreeSet<&str>>::new();
    for line in out.lines() {
        let (kind, label) = line.split_once(' ').unwrap_or((line, ""));
        // An absent method is listed by its name, for all its overloads.
        let label = label.split('\t').next().unwrap();
        assert!(
            matches!(kind, "prelude" | "intrinsic" | "absent"),
            "the prelude and the checker disagree:\n{line}"
        );
        assert!(
            found.entry(kind).or_default().insert(label) || kind == "absent",
            "{line} is listed twice"
        );
    }
    let mut listed = BTreeSet::new();
    let mut types = BTreeSet::new();
    let mut section = "";
    for line in include_str!("selfhost/prelude_absent.txt").lines() {
        match line {
            "" => {}
            _ if line.starts_with('#') => {}
            "[inline]" | "[unsupported]" | "[types]" => section = line,
            _ if section == "[types]" => assert!(types.insert(line), "{line} is listed twice"),
            _ => assert!(listed.insert(line), "{line} is listed twice"),
        }
    }
    let of_type = |label: &str| types.contains(type_name(label));
    assert!(!listed.iter().any(|label| of_type(label)));
    let absent = &found["absent"];
    let untracked: Vec<_> = absent
        .iter()
        .filter(|label| !of_type(label) && !listed.contains(**label))
        .collect();
    let stale: Vec<_> = listed
        .iter()
        .filter(|label| !absent.contains(**label))
        .chain(types.iter().filter(|t| {
            !absent.iter().any(|label| type_name(label) == **t)
                || found["prelude"].iter().any(|label| {
                    label
                        .strip_prefix(**t)
                        .is_some_and(|rest| rest.starts_with(['.', '[']))
                })
        }))
        .collect();
    assert!(
        untracked.is_empty() && stale.is_empty(),
        "prelude_absent.txt lacks {untracked:?} and must drop {stale:?}"
    );
    let count = |kind: &str| found[kind].len();
    println!(
        "{} prelude functions, {} intrinsics, {} methods without either",
        count("prelude"),
        count("intrinsic"),
        count("absent"),
    );
    // The overloads which the table alone does not show.
    for label in [
        "Iterator[T].flat_map: fn(fn(T) -> Array[U]) -> Iterator[U]",
        "Iterator[T].flat_map: fn(fn(T) -> Iterator[U]) -> Iterator[U]",
        "String.pad_start: fn(Int, Char) -> String",
        "String.pad_start: fn(Int, String) -> String",
        "String.pad_end: fn(Int, Char) -> String",
        "String.pad_end: fn(Int, String) -> String",
    ] {
        assert!(found["prelude"].contains(label), "{label}");
    }
}

/// The programs of the issue, in its order.
#[test]
fn issue_programs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (i, (body, expected)) in [
        ("  println((-2.4).to_int())", "Some(-2)\n"),
        ("  println(\"値\".pad_end(4, \"・\"))", "値・・・\n"),
        (
            "  println([\"a\", \"b\", \"c\"].iter().collect_string())",
            "abc\n",
        ),
        (
            "  println([1, 2].iter().flat_map(fn(x) { [x, x] }).collect())",
            "[1, 1, 2, 2]\n",
        ),
        // Kept out of the fixtures: the seed's lexer has no format specs.
        (
            "  let (a, b) = (\"a\", \"b\")\n  println(f\"{7:03} {a:>4} {b:<4}|\")",
            "007    a b   |\n",
        ),
        (
            "  let n = 2.0.to_bits() + 2.0.to_bits()\n  println(f\"{n} {[n]} {n < 0.0.to_bits()}\")",
            "9223372036854775808 [9223372036854775808] false\n",
        ),
        (
            "  println([(-1.0).to_bits()] < [0.0.to_bits()])",
            "[false]\n",
        ),
        (
            "  println([2.0.to_bits()] + [2.0.to_bits()])",
            "[9223372036854775808]\n",
        ),
        ("  println([1, 2] + [3, 4])", "[4, 6]\n"),
        ("  println([1, 2] < [1, 3])", "[false, true]\n"),
        (
            "  let xs: Option[Array[Int]] = [Some(1), Some(2)].iter().collect()\n  println(xs)",
            "Some([1, 2])\n",
        ),
        (
            "  let total = Cell.new(0)\n  [1, 2, 3].iter().for_each(fn(x) effects { State } { total.set(total.get() + x) })\n  println(total.get())",
            "6\n",
        ),
        (
            "  println(Quantity[F64, Kilo[Meter]](1.2))",
            "1200 Meter\n",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let file = format!("case{i}.shiki");
        fs::write(dir.join(&file), main_of(body)).unwrap();
        assert_eq!(printed(interpret(dir, &file), body), expected, "{body}");
        assert_eq!(printed(native(dir, &file), body), expected, "{body}");
    }
    // The error conversion, compound collection and bounded `+=` cases.
    let conformance = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
    for name in [
        "trait-collect-compound",
        "error-conversion",
        "bound-equalities",
    ] {
        let expected = fs::read_to_string(conformance.join(format!("{name}.stdout"))).unwrap();
        let file = conformance.join(format!("{name}.shiki"));
        let out = native(dir, file.to_str().unwrap());
        assert_eq!(printed(out, name), expected, "{name}");
    }
}

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/core_verify/", $name, ".shiki")))),*]
    };
}

const PROGRAMS: &[(&str, &str)] = fixtures![
    "arrays",
    "bounds",
    "callbacks",
    "complex",
    "constructors",
    "errors",
    "iterators",
    "methods",
    "numbers",
    "objects",
    "opaque",
    "operators",
    "overloads",
    "pads",
    "quantities",
    "temperatures",
    "text",
    "unsigned",
];

#[test]
fn programs_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut wrong = vec![];
    for (name, source) in PROGRAMS {
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        let expected = printed(interpret(dir, &file), name);
        let out = native(dir, &file);
        let found = text(&out.stdout) + &text(&out.stderr);
        if found != expected || out.status.code() != Some(0) {
            wrong.push(format!("{name}: {}: {found}\nnot {expected}", out.status));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// ADR 0464. Inspect the actual queue output, including the bodies of the
/// prelude's own calls. The enum's name order differs from its tag order.
#[test]
fn collection_wrappers_lower_before_specialization() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = r#"@derive(Eq, Hash)
enum Key { Z, B, A }
fn map_get(x: Int) -> Int { x + 1 }
fn mark(n: Int) -> Int effects { Console } { println(n); n }
fn base(m: Map[Int, Int]) -> Map[Int, Int] effects { Console } { println(0); m }
fn main() effects { Console } {
  let empty: Map[Int, Int] = Map.new()
  let m = base(empty).insert(mark(1), mark(2))
  println(base(m).get(mark(1)))
  println(empty.get(1).is_none())
  println(m.get(1).is_some())
  println([map_get(9)].is_empty())
  println(map_get(9))
  let tree: Map[Key, String] = Map.new()
  let old = tree.insert(Key.Z, "old").insert(Key.B, "b")
  let new = old.insert(Key.A, "a").insert(Key.Z, "new")
  println(old.get(Key.Z))
  println(new.get(Key.Z))
  println(new.keys().collect())
  println(new.values().collect())
  println((base(empty).is_empty(), base(m).len(), base(m).is_empty()))
  let xs: Array[Int] = []
  println((xs.first(), xs.last(), [1, 2].first(), [1, 2].last()))
  println(base(m).get(mark(1)).unwrap_or(mark(3)))
  println(base(m).get(mark(2)).unwrap_or(mark(4)))
  let good: Result[Int, String] = Ok(mark(5))
  let bad: Result[Int, String] = Err("missing")
  println((good.is_ok(), good.is_err(), good.unwrap_or(mark(6))))
  println((bad.is_ok(), bad.is_err(), bad.unwrap_or(mark(7))))
}
"#;
    let file = "collections.shiki";
    fs::write(dir.join(file), source).unwrap();
    let expected = printed(interpret(dir, file), file);
    assert_eq!(printed(native(dir, file), file), expected);

    let core = printed(
        run(compiler(), dir, &["build", file, "--emit", "core-json"]),
        file,
    );
    let request: serde_json::Value = serde_json::from_str(&core).unwrap();
    let names: BTreeSet<_> = request["core"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["signature"]["item"]["name"].as_str().unwrap())
        .collect();
    for wrapper in [
        "array_is_empty",
        "array_first",
        "array_last",
        "option_unwrap_or",
        "result_unwrap_or",
        "result_is_ok",
        "result_is_err",
        "map_for_items",
        "map_value_items",
        "map_len",
        "map_is_empty",
        "option_is_some",
        "option_is_none",
        "map_new",
        "map_get",
        "map_put",
        "nested",
        "height",
    ] {
        assert!(
            !names.contains(format!("<prelude>::{wrapper}").as_str()),
            "{names:?}"
        );
    }
    for primitive in [
        "tree_get",
        "tree_put",
        "tree_get_named",
        "tree_put_named",
        "size",
        "sorted_keys",
        "sorted_values",
        "array_get",
    ] {
        assert!(
            names.contains(format!("<prelude>::{primitive}").as_str()),
            "{names:?}"
        );
    }
}

/// ADR 0482. Inspect the inlined caller. The out-of-line producers and
/// map setup legitimately construct objects elsewhere in the same module.
#[test]
fn wasm_gc_threads_prelude_projections() {
    use wasmparser::{Operator, Parser, Payload};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = r#"fn parse(i: Int) -> Result[Int, Int] { if i % 2 == 0 { Ok(i) } else { Err(i) } }
fn sum(xs: Array[Int], m: Map[Int, Int]) -> Int {
  let mut total = 0
  for i in 0..<123457 {
    total += xs.get(i).unwrap_or(0) + xs.first().unwrap_or(0)
    total += m.get(i).unwrap_or(0)
    if parse(i).is_ok() { total += 1 }
  }
  total
}
fn main() effects { Console } {
  let mut m: Map[Int, Int] = Map.new()
  for k in 0..<32 { m = m.insert(k, k + 1) }
  println(sum([3, 5], m))
}
"#;
    fs::write(dir.join("sum.shiki"), source).unwrap();
    printed(
        run(
            compiler(),
            dir,
            &[
                "build",
                "sum.shiki",
                "--target",
                "wasm-gc",
                "-o",
                "sum.wasm",
            ],
        ),
        "sum.shiki",
    );
    let module = fs::read(dir.join("sum.wasm")).unwrap();
    let mut found = false;
    for payload in Parser::new(0).parse_all(&module) {
        if let Payload::CodeSectionEntry(body) = payload.unwrap() {
            // Identify sum by its unique loop bound, independent of function indices.
            let mut sum = false;
            let mut allocations = 0;
            for op in body.get_operators_reader().unwrap() {
                match op.unwrap() {
                    Operator::I64Const { value: 123457 } => sum = true,
                    Operator::StructNew { .. } | Operator::StructNewDefault { .. } => {
                        allocations += 1;
                    }
                    _ => {}
                }
            }
            if sum {
                found = true;
                assert_eq!(allocations, 0, "boxed Option or Result in sum");
            }
        }
    }
    assert!(found, "missing sum loop");
}

#[test]
fn unwrap_defaults_remain_eager_on_success() {
    let tmp = tempfile::tempdir().unwrap();
    scalar_parity(
        tmp.path(),
        r#"fn mark(i: Int) -> Int effects { Console } { println(i); i }
fn main() effects { Console } {
  println([7].get(mark(0)).unwrap_or(mark(1)))
  let r: Result[Int, String] = Ok(mark(2))
  println(r.unwrap_or(mark(3)))
  println(r.unwrap_or(1 / 0))
}
"#,
        Some("SHK-R002"),
    );
}

/// The first value too deep to insert still fits in the variable itself.
/// Exercise both the native map kernel and the portable tree's WgFail path.
#[test]
fn map_depth_failure_stays_at_insert() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (key, value) in [("Int", "1"), ("Key", "Key.Z")] {
        let source = format!(
            r#"@derive(Eq, Hash)
enum Key {{ Z, A }}
enum L {{ End, Next(L) }}
fn main() effects {{ Console }} {{
  let mut v = L.End
  for _ in 0..<99999 {{ v = L.Next(v) }}
  let m: Map[{key}, L] = Map.new()
  println(m.insert({value}, v).len())
}}
"#
        );
        let file = "depth.shiki";
        fs::write(dir.join(file), source).unwrap();
        let expected = interpret(dir, file);
        let actual = native(dir, file);
        assert!(text(&expected.stderr).contains("depth.shiki:8:11: error[SHK-R005]"));
        assert_eq!(actual.status.code(), Some(1), "{key}");
        assert_eq!(text(&actual.stderr), text(&expected.stderr), "{key}");
    }
}

/// Traps of the new lowerings carry the evaluator's text and place.
#[test]
fn traps_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for body in [
        "  println([1, 2] + [1, 2, 3])",
        "  let mut xs = [1, 2]\n  xs += [1]\n  println(xs)",
        "  println(\"a\".pad_end(-1, \"x\"))",
        "  println(\"a\".pad_start(2000000, \"x\"))",
        "  println([1, 2] / [1, 0])",
        // The limit holds for the text itself, also when nothing is added.
        "  let mut s = \"x\"\n  for _ in 0..<21 { s = s + s }\n  println(s.len())\n  println(s.pad_end(1, \"\").len())",
        "  let mut s = \"x\"\n  for _ in 0..<21 { s = s + s }\n  println(s.pad_start(1, \" \").len())",
        "  let mut s = \"x\"\n  for _ in 0..<21 { s = s + s }\n  println(s.pad_end(-1, 'c').len())",
        // The fill alone, and only with its last part, exceeds the limit.
        "  let mut s = \"🙂\"\n  for _ in 0..<19 { s = s + s }\n  println(s.len())\n  println(\"\".pad_end(300000, s).len())",
        "  let mut s = \"🙂\"\n  for _ in 0..<18 { s = s + s }\n  println(\"\".pad_start(262145, s).len())",
        // Unsigned operations report the seed's traps.
        "  println([(-1.0).to_bits()] + [(-1.0).to_bits()])",
        "  println([0.0.to_bits()] - [2.0.to_bits()])",
        "  println(2.0.to_bits() * 2.0.to_bits())",
        "  println([2.0.to_bits()] / [0.0.to_bits()])",
        "  println(2.0.to_bits() % 0.0.to_bits())",
        "  println(2.0.to_bits() << 64)",
    ] {
        fs::write(dir.join("trap.shiki"), main_of(body)).unwrap();
        let expected = interpret(dir, "trap.shiki");
        assert_eq!(expected.status.code(), Some(1), "{body}");
        let found = native(dir, "trap.shiki");
        assert_eq!(found.status.code(), Some(1), "{body}");
        assert_eq!(text(&found.stdout), text(&expected.stdout), "{body}");
        assert_eq!(text(&found.stderr), text(&expected.stderr), "{body}");
    }
}

/// Wasm GC checks the length of a pad before it copies the fill.
#[test]
fn long_pads_trap_on_wasm_gc() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (doublings, body) in [
        (
            12,
            "  println(\"\".pad_end(262144, s).byte_len())\n  println(\"\".pad_start(262145, s).len())",
        ),
        (19, "  println(\"\".pad_end(300000, s).len())"),
    ] {
        let source = format!(
            "fn main() effects {{ Console }} {{\n  let mut s = \"🙂\"\n  for _ in 0..<{doublings} {{ s = s + s }}\n{body}\n}}\n"
        );
        fs::write(dir.join("pad.shiki"), source).unwrap();
        let expected = interpret(dir, "pad.shiki");
        assert_eq!(expected.status.code(), Some(1), "{body}");
        assert!(text(&expected.stderr).contains("SHK-R007"), "{body}");
        let args = ["run", "pad.shiki", "--target", "wasm-gc"];
        let found = run(compiler(), dir, &args);
        assert_eq!(found.status.code(), Some(1), "{body}");
        assert_eq!(text(&found.stdout), text(&expected.stdout), "{body}");
        assert_eq!(text(&found.stderr), text(&expected.stderr), "{body}");
    }
}

/// A cleanup can end by a trap alone. Folding its condition cuts off the
/// `resume` at its end, which Core allows nowhere else.
#[test]
fn cleanups_without_an_end_keep_core_valid() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (body, stdout, code) in [
        ("  defer { assert false }", "x\nouter\n", "SHK-R003"),
        (
            "  defer { if 1 == 1 { assert 1 == 2 } }",
            "x\nouter\n",
            "SHK-R003",
        ),
        (
            "  defer {\n    let mut n = 2\n    while true {\n      println(6 / n)\n      n -= 1\n    }\n  }",
            "x\n3\n6\nouter\n",
            "SHK-R002",
        ),
    ] {
        let source = format!(
            "fn main() effects {{ Console }} {{\n  defer {{ println(\"outer\") }}\n{body}\n  println(\"x\")\n}}\n"
        );
        fs::write(dir.join("cleanup.shiki"), source).unwrap();
        let expected = interpret(dir, "cleanup.shiki");
        assert_eq!(text(&expected.stdout), stdout, "{body}");
        assert!(text(&expected.stderr).contains(code), "{body}");
        for exe in [compiler(), Path::new(env!("CARGO_BIN_EXE_shiki"))] {
            for target in ["native", "jit", "js", "wasm-gc", "wasm", "wasip2"] {
                // Stage 2 has no assertions on JS.
                if target == "js" && exe == compiler() && body.contains("assert") {
                    continue;
                }
                let out = Command::new(exe)
                    .current_dir(dir)
                    .args(["run", "cleanup.shiki", "--target", target])
                    .env("SHIKI_FRONTEND", "stage0")
                    .output()
                    .unwrap();
                let label = format!("{exe:?} {target} {body}: {}", text(&out.stderr));
                assert_eq!(out.status.code(), Some(1), "{label}");
                assert_eq!(text(&out.stdout), stdout, "{label}");
                assert!(text(&out.stderr).contains(code), "{label}");
            }
        }
    }
}

/// A native program holds a U64 in a record of its own, so other values order,
/// collect and print one inside of them (#657).
#[test]
fn values_which_hold_u64_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for body in [
        "  println([(2.0.to_bits(), 1)].sorted())",
        "  let s = Set.new()\n  println(s.insert((2.0.to_bits(), 1)))",
        "  println((2.0.to_bits(), 1) < (0.0.to_bits(), 1))",
        "  println([Some(2.0.to_bits()), None].sorted())",
        "  println([1, 2].sort_by_key(fn(x: Int) { Some(Some(2.0.to_bits())) }))",
        "  println([1.0, 2.0].sort_by_key(fn(x: F64) { [x.to_bits()] }))",
        "  println(1.0.to_bits() in 0.0.to_bits()..<2.0.to_bits())",
        "  println(1.0.to_bits() in 0.0.to_bits()..=2.0.to_bits())",
        "  let d: dyn Named = Bits { raw: 2.0.to_bits() }\n  println(d)",
        "  let d: dyn Named = Bits { raw: 2.0.to_bits() }\n  let _ = dbg!(d)",
    ] {
        let source = format!(
            "trait Named {{ fn name(self: Self) -> String }}

struct Bits {{ raw: U64 }}

impl Named for Bits {{ fn name(self: Bits) -> String {{ \"bits\" }} }}

{}",
            main_of(body)
        );
        fs::write(dir.join("held.shiki"), source).unwrap();
        let (expected, found) = (interpret(dir, "held.shiki"), native(dir, "held.shiki"));
        assert_eq!(text(&found.stderr), text(&expected.stderr), "{body}");
        assert_eq!(printed(found, body), printed(expected, body), "{body}");
    }
}

/// What the new lowerings do not support is refused at the user's expression,
/// not in the prelude and never by a wrong result.
#[test]
fn unsupported_forms_are_rejected_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let compiler = compiler();
    // Core declares a record once for all of its arguments.
    let (source, line, column) = mark(
        "struct Frame[const R: Nat] { «values: Tensor[F32, R] }\n
fn main() effects { Console } {
  let f: Frame[2] = Frame { values: Tensor[F32, 2]([3.0, 4.0]) }
  println(f.values.data())
}
",
    );
    fs::write(dir.join("frame.shiki"), source).unwrap();
    let out = native(dir, "frame.shiki");
    located(&out, "frame.shiki", line, column, "SHK-B001", "frame");
    for (code, body) in [
        // A closure cannot take a borrowed value.
        (
            "SHK-B001",
            "  let d: dyn Measure = V { x: 2 }\n  let local v = \"abc\".as_view()\n  println(«d.measure(v))",
        ),
        // A trait object promises no equality.
        (
            "SHK-T001",
            "  let d: dyn Named = Bits { raw: 2 }\n  println(«d == d)",
        ),
        // `v + w` is an array here, so it cannot be assigned to `v`.
        ("SHK-T001", "  let mut v = V { x: 1 }\n  v += «V { x: 2 }"),
    ] {
        let (source, line, column) = mark(&format!(
            "trait Named {{ fn name(self: Self) -> String }}

struct Bits {{ raw: Int }}

impl Named for Bits {{ fn name(self: Bits) -> String {{ \"bits\" }} }}

struct V {{ x: Int }}

impl Add for V {{
  type Output = Array[Int]
  fn add(self: V, o: V) -> Array[Int] {{ [self.x, o.x] }}
}}

trait Measure {{ fn measure(self: Self, local v: StrView) -> Int }}

impl Measure for V {{ fn measure(self: Self, local v: StrView) -> Int {{ v.len() * self.x }} }}

{}",
            main_of(body)
        ));
        fs::write(dir.join("refused.shiki"), source).unwrap();
        let out = native(dir, "refused.shiki");
        located(&out, "refused.shiki", line, column, code, body);
        assert_eq!(text(&out.stdout), "", "{body}");
        if code == "SHK-T001" {
            let out = interpret(dir, "refused.shiki");
            located(&out, "refused.shiki", line, column, code, body);
            let out = run(compiler, dir, &["check", "refused.shiki"]);
            located(&out, "refused.shiki", line, column, code, body);
        }
    }
}

/// A U64 keeps its unsigned order and its text inside of other values.
#[test]
fn u64_inside_values_matches_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "trait Named { fn name(self: Self) -> String }

struct Bits { raw: U64 }

impl Named for Bits { fn name(self: Bits) -> String { \"bits\" } }

fn main() effects { Console, State } {
  let high = (-2.0).to_bits()
  let low = 2.0.to_bits()
  println([(high, 1), (low, 4)].sorted())
  println(Set.new().insert((high, 1)).insert((low, 1)))
  println(((high, 1) < (low, 1), (low, 1) < (high, 1)))
  println([Some(high), None, Some(low)].sorted())
  println([1, 2].sort_by_key(fn(x: Int) { Some(Some(if x == 1 { high } else { low })) }))
  println([-2.0, 1.0, 0.5].sort_by_key(fn(x: F64) { [x.to_bits()] }))
  println((low in 0.0.to_bits()..<high, high in 0.0.to_bits()..=low))
  let d: dyn Named = Bits { raw: high }
  println(d)
  let _ = dbg!(d)
}
";
    fs::write(dir.join("bits.shiki"), source).unwrap();
    let (expected, out) = (interpret(dir, "bits.shiki"), native(dir, "bits.shiki"));
    assert_eq!(text(&out.stderr), text(&expected.stderr));
    assert_eq!(printed(out, "bits"), printed(expected, "bits"));
}

/// An iterator is opaque on every target.
#[test]
fn iterators_print_the_same_on_every_target() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "fn main() effects { Console } {
  println(Map.new().insert(1, 2).keys())
  println((1, Some([2].iter())))
  println(Map.new().insert(1, 2).keys().map(fn(x) { x * 2 }).collect())
  let it = [1].iter()
  println(f\"{it} {Some(it)}\")
  println(it.to_string())
  println(format(\"{}\", Some([1].iter())))
  println(Some([1].iter()).to_string())
  println([[1].iter(), [2].iter()])
  println(Held { items: [1].iter(), name: \"n\" })
  println([Left([1].iter(), \"x\"), Right(1), Neither])
  println(Map.new().insert(1, [1].iter()))
  println((Map.new().insert(2, 'b').insert(1, 'a').insert(3, 'c'), Set.new().insert(2).insert(1)))
  println((Map.new().insert(1, \"a\").remove(1), Set.new().insert(1).remove(1)))
}

struct Held { items: Iterator[Int], name: String }

enum Side {
  Left(Iterator[Int], String),
  Right(Int),
  Neither,
}
";
    fs::write(dir.join("keys.shiki"), source).unwrap();
    let expected = "<iterator>
(1, Some(<iterator>))
[2]
<iterator> Some(<iterator>)
<iterator>
Some(<iterator>)
Some(<iterator>)
[<iterator>, <iterator>]
Held { items: <iterator>, name: \"n\" }
[Left(<iterator>, \"x\"), Right(1), Neither]
Map{1: <iterator>}
(Map{1: 'a', 2: 'b', 3: 'c'}, Set{1, 2})
(Map{}, Set{})
";
    assert_eq!(
        printed(interpret(dir, "keys.shiki"), "interpreter"),
        expected
    );
    // Kept out of `source`: the seed's lexer has no format specs.
    fs::write(
        dir.join("width.shiki"),
        "fn main() effects { Console } {\n  println(f\"{[1].iter():>12}|{Some([1].iter()):<18}|\")\n}\n",
    )
    .unwrap();
    let padded = "  <iterator>|Some(<iterator>)  |\n";
    assert_eq!(printed(interpret(dir, "width.shiki"), "width"), padded);
    for target in ["interpreter", "native", "js", "wasm-gc"] {
        for (file, expected) in [("keys.shiki", expected), ("width.shiki", padded)] {
            let args = ["run", file, "--target", target, "--pipeline", "core"];
            let out = run(compiler(), dir, &args);
            assert_eq!(printed(out, target), expected, "{target} {file}");
        }
    }
    // A user's type of the same name is an ordinary record.
    let user =
        "struct WgIter { n: Int }\nfn main() effects { Console } { println(WgIter { n: 1 }) }\n";
    fs::write(dir.join("user.shiki"), user).unwrap();
    assert_eq!(
        printed(native(dir, "user.shiki"), "user"),
        "WgIter { n: 1 }\n"
    );
}

/// `line:column` of the last `«` in `marked`, and the text without it.
fn mark(marked: &str) -> (String, usize, usize) {
    let at = marked.find('«').unwrap();
    let line = marked[..at].matches('\n').count() + 1;
    let column = marked[..at].rsplit('\n').next().unwrap().chars().count() + 1;
    (marked.replace('«', ""), line, column)
}

fn located(out: &Output, file: &str, line: usize, column: usize, code: &str, label: &str) {
    assert_eq!(out.status.code(), Some(1), "{label}");
    let stderr = text(&out.stderr);
    let expected = format!("{file}:{line}:{column}: error[{code}]: ");
    assert!(
        stderr.lines().any(|l| l.starts_with(&expected)),
        "{label}: expected {expected}, found {stderr}{}",
        text(&out.stdout)
    );
}

fn located_json(out: &Output, file: &str, line: usize, column: usize, code: &str, label: &str) {
    assert_eq!(out.status.code(), Some(1), "{label}");
    let all = text(&out.stderr) + &text(&out.stdout);
    let found = all
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|d| d["code"] == code)
        .unwrap_or_else(|| panic!("{label}: no {code} in {all}"));
    assert_eq!(found["line"], line, "{label}: {found}");
    assert_eq!(found["column"], column, "{label}: {found}");
    assert_eq!(found["span"]["file"], file, "{label}: {found}");
}

/// The operand of an update keeps its column, although the seed runs a
/// rewritten `x = x.f(...)` or `x = x + ...`.
#[test]
fn update_operands_keep_their_location() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("dep.shiki"),
        "module dep\n\npub fn grow(z: Int) -> Array[Int] {\n  let mut 名前: Array[Int] = []\n  名前 .= push(7 / z)\n  名前\n}\n",
    )
    .unwrap();
    for (name, body) in [
        (
            "method",
            "  let mut long_name: Array[Int] = []\n  long_name .= push(«1 / z)\n  println(long_name)",
        ),
        (
            "wide",
            "  let mut 長い名前: Array[Int] = []\n  長い名前 .= push(«1 / z)\n  println(長い名前)",
        ),
        (
            "field",
            "  let mut s = S { xs: [] }\n  s.xs .= push(«1 / z)\n  println(s)",
        ),
        (
            "text",
            "  let mut s = \"\"\n  s += f\"値 {«1 / (s.len())}\"\n  println(s)",
        ),
        (
            "nested",
            "  let mut s = \"\"\n  s += f\"外 {f\"内 {«1 / z}\"}\"\n  println(s)",
        ),
        (
            "minus",
            "  let mut total = 1\n  total -= «1 / z\n  println(total)",
        ),
        (
            "index",
            "  let mut xs = [1, 2]\n  xs[1] += «1 / z\n  println(xs)",
        ),
        (
            "assign",
            "  let mut s = S { xs: [1] }\n  s.xs[0] = «1 / z\n  println(s)",
        ),
        (
            "lines",
            "  let mut xs: Array[Int] = []\n  xs .= push(\n    «1 / z,\n  )\n  println(xs)",
        ),
        (
            "repeated",
            "  let mut xs: Array[Int] = []\n  let mut ys = [1 / 1]\n  ys .= push(1 / 1)\n  xs .= push(«1 / z)\n  println(1 / 1)",
        ),
    ] {
        let (source, line, column) = mark(&format!(
            "struct S {{ xs: Array[Int] }}\n\nfn main() effects {{ Console }} {{\n  let z = 0\n{body}\n}}\n"
        ));
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        located(
            &interpret(dir, &file),
            &file,
            line,
            column,
            "SHK-R002",
            name,
        );
        located(&native(dir, &file), &file, line, column, "SHK-R002", name);
        if name == "wide" || name == "text" {
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir)
                .args(["run", "--format", "json", &file])
                .env("SHIKI_FRONTEND", "stage0")
                .output()
                .unwrap();
            located_json(&out, &file, line, column, "SHK-R002", name);
        }
    }
    fs::write(
        dir.join("imported.shiki"),
        "import dep\n\nfn main() effects { Console } { println(dep.grow(0)) }\n",
    )
    .unwrap();
    for out in [
        interpret(dir, "imported.shiki"),
        native(dir, "imported.shiki"),
    ] {
        located(&out, "dep.shiki", 5, 14, "SHK-R002", "imported");
    }
    // The same mapping serves `check`, whose spans the seed also reports.
    let (source, line, column) = mark(
        "fn main() effects { Console } {\n  let mut 値: Array[Int] = []\n  値 .= push(«\"x\")\n  println(値)\n}\n",
    );
    fs::write(dir.join("typed.shiki"), source).unwrap();
    for exe in [compiler(), Path::new(env!("CARGO_BIN_EXE_shiki"))] {
        let out = run(exe, dir, &["check", "typed.shiki"]);
        located(&out, "typed.shiki", line, column, "SHK-T001", "check");
    }
}

/// An expression inside or right of an interpolated string keeps its own
/// place, also when the same text occurs twice in the line.
#[test]
fn interpolations_keep_their_location() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, body) in [
        ("first", "let z = 0; println((f\"{«1 / z}\", (1 / z)))"),
        (
            "second",
            "let z = 0; println((f\"{1 / 1}\", «(1 / z), 1 / 1))",
        ),
        (
            "emoji",
            "let z = 0; println((f\"🙂 {z}\", «f\"{z}\".len() / z))",
        ),
        (
            "inner",
            "let z = 0; println((f\"🙂 {z} {{}} 🙂 {«1 / z}\", 1 / z))",
        ),
        (
            "deep",
            "let z = 0; println(f\"🙂 {f\"{z} 🙂\"} {f\"🙂{«1 / z}\"} {1 / z}\")",
        ),
        ("escape", "let z = 0; println((f\"\\n\\t\\\"{z}\", «1 / z))"),
        (
            "receiver",
            "let z = 0; let mut xs = [[1]]; xs[1 / 1 - 1] .= push(«1 / z); println(1 / z)",
        ),
        (
            "target",
            "let z = 0; let mut xs = [1]; xs[«1 / z] += 1 / z; println(xs)",
        ),
        (
            "update",
            "let z = 0; let mut s = \"\"; s += f\"🙂{z}\" + «(1 / z).to_string(); println(1 / z)",
        ),
    ] {
        let (source, line, column) =
            mark(&format!("fn main() effects {{ Console }} {{ {body} }}\n"));
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        for out in [interpret(dir, &file), native(dir, &file)] {
            located(&out, &file, line, column, "SHK-R002", name);
            assert_eq!(out.status.code(), Some(1), "{name}");
            assert_eq!(text(&out.stdout), "", "{name}");
        }
    }
}

/// Code which the Core verifier rejects is a bug of the compiler. No pipeline
/// hides it behind another one, and the message names the broken rule.
#[test]
fn verifier_failures_are_loud() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("fault.shiki"),
        "fn main() effects { Console } { println(1) }\n",
    )
    .unwrap();
    fs::write(
        dir.join("case.shiki"),
        "@test fn holds() { assert 1 + 1 == 2 }\n",
    )
    .unwrap();
    // The self-hosted verifier sees the first fault. The second one is made
    // behind it, so only the verifier of the host does. A driver waits for
    // the marker to take over.
    for (fault, pipeline, handoff) in [
        ("main-result", "auto", false),
        ("main-result", "core", false),
        ("main-result", "auto", true),
        ("decoded-main-result", "auto", false),
        ("decoded-main-result", "core", false),
        ("decoded-main-result", "auto", true),
    ] {
        let marker = dir.join("handoff");
        let trace = dir.join("trace");
        for command in [
            &["run", "fault.shiki", "--target", "native"][..],
            &["run", "fault.shiki", "--target", "interpreter"],
            &["run", "fault.shiki", "--target", "jit"],
            &["build", "fault.shiki", "--target", "native", "-o", "out"],
            &["test", "case.shiki"],
        ] {
            // `test` checks each case on its own, without a `main` to break.
            if command[0] == "test" && fault == "main-result" {
                continue;
            }
            for format in ["text", "json"] {
                let args = [command, &["--pipeline", pipeline, "--format", format]].concat();
                let mut run = Command::new(compiler());
                run.current_dir(dir)
                    .args(&args)
                    .env_remove("SHIKI_STAGE2_HANDOFF")
                    .env("SHIKI_NO_CACHE", "1")
                    .env("SHIKI_PIPELINE_TRACE", &trace)
                    .env("SHIKI_TEST_CORE_FAULT", fault);
                if handoff {
                    run.env("SHIKI_STAGE2_HANDOFF", &marker);
                }
                let out = run.output().unwrap();
                let all = text(&out.stdout) + &text(&out.stderr);
                let args = (fault, handoff, args);
                assert!(!marker.exists(), "{args:?} was handed off: {all}");
                let routes = fs::read_to_string(&trace).unwrap_or_default();
                assert!(!routes.contains("fallback"), "{args:?}: {routes}");
                assert_eq!(out.status.code(), Some(1), "{args:?}: {all}");
                assert!(!dir.join("out").exists(), "{args:?}: {all}");
                for part in [
                    "SHK-B006",
                    "internal compiler error",
                    "this is a bug in the compiler",
                    "Core verifier: ",
                    "TypeMismatch",
                ] {
                    assert!(all.contains(part), "{args:?}: no {part}: {all}");
                }
                if fault != "main-result" {
                    for part in ["expected: Bool, found: Unit", "in function ", ", block "] {
                        assert!(all.contains(part), "{args:?}: no {part}: {all}");
                    }
                }
                assert!(!all.contains("SHK-B001"), "{args:?}: {all}");
                assert!(!all.lines().any(|l| l == "1"), "{args:?} ran: {all}");
            }
        }
    }
    // The seed, also as the host of Stage 2, has no fallback either: these
    // once lowered to invalid Core and ran in the evaluator.
    for (name, source, expected) in [
        (
            "quantity",
            "fn main() effects { Console } {\n  let mut q = Quantity[F64, Meter](2.0)\n  q += Quantity[F64, Meter](3.0)\n  q -= Quantity[F64, Meter](1.0)\n  println(q)\n}\n",
            "4 Meter\n",
        ),
        (
            "folded",
            "fn main() effects { Console } {\n  println(comptime { let a = \"x\"\n [a, a + \"y\"].push(\"z\") })\n  println(comptime { [1, 2].push(3) })\n}\n",
            "[\"x\", \"xy\", \"z\"]\n[1, 2, 3]\n",
        ),
    ] {
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        for pipeline in ["core", "auto", "legacy"] {
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir)
                .args(["run", &file, "--pipeline", pipeline])
                .env("SHIKI_FRONTEND", "stage0")
                .output()
                .unwrap();
            assert_eq!(printed(out, name), expected, "{pipeline}");
        }
        assert_eq!(printed(native(dir, &file), name), expected);
    }
    // The same program is fine without the fault.
    assert_eq!(printed(native(dir, "fault.shiki"), "fault"), "1\n");
}

/// The verifier of a compiled stage gives the verdicts of `ir::verify` on the
/// handlers of `Console.capture` and `Console.handle`, valid and not.
#[test]
fn console_handlers_get_the_verdict_of_the_host() {
    use shiki_interpreter::ir::{self, ViolationKind::*};
    for (name, program, expected) in ir_console::cases() {
        let host = match ir::verify(&program) {
            Ok(_) => vec![],
            Err(found) => found.into_iter().map(|v| v.kind).collect(),
        };
        assert_eq!(host, expected, "{name}");
        let mut lines: Vec<_> = expected
            .iter()
            .map(|kind| match kind {
                UndeclaredEffect(e) => format!("UndeclaredEffect(e{})", e.0),
                HostOperationHandled(e) => format!("HostOperationHandled(e{})", e.0),
                InvalidRoute(e) => format!("InvalidRoute(e{})", e.0),
                InvalidGroup(g) => format!("InvalidGroup(g{})", g.0),
                other => panic!("no spelling for {other:?}"),
            })
            .collect();
        if lines.is_empty() {
            lines.push("ok".into());
        }
        let core = ir::dump_core(&program);
        let mut stage = Command::new(compiler())
            .arg("core")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        stage
            .stdin
            .take()
            .unwrap()
            .write_all(core.as_bytes())
            .unwrap();
        let out = printed(stage.wait_with_output().unwrap(), name);
        let report = out
            .strip_prefix(&core)
            .and_then(|rest| rest.strip_prefix("--\n"))
            .unwrap_or_else(|| panic!("{name}: {out}"));
        let found: Vec<_> = report
            .lines()
            .map(|line| line.rsplit(' ').next().unwrap())
            .collect();
        assert_eq!(found, lines, "{name}");
    }
}

/// The routes to Wasm, some of which run the compiler again on a snapshot of
/// the sources. No route may try another emitter after a compiler bug, or
/// turn it into a missing feature.
#[test]
fn wasm_verifier_failures_are_loud() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let sync = "fn main() effects { Console } {\n  println(1)\n}\n";
    for (name, source) in [
        ("sync", sync.to_owned()),
        // The older state machine also supports this. It must not get it.
        (
            "task",
            "async fn child() -> Int effects { Async } { 1 }\n\nasync fn main() effects { Async, Console } {\n  println(await child())\n}\n".to_owned(),
        ),
        // Only the older state machine supports channels on WASI.
        (
            "channel",
            "async fn main() -> Result[Unit, String] effects { Async, Console } {\n  let q = (await Channel.new(1))?\n  (await Channel.send(q, \"x\"))?\n  println(await Channel.recv(q))\n  Ok(())\n}\n".to_owned(),
        ),
        (
            "lanes",
            "fn main() effects { Console } {\n  let x: Array[F32] = [1.5.to_f32()]\n  println(x.len())\n}\n".to_owned(),
        ),
        ("numpy", format!("import std.numpy\n\n{sync}")),
        ("linalg", format!("import std.linalg\n\n{sync}")),
    ] {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
    }
    let seed = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let marker = dir.join("handoff");
    let trace = dir.join("trace");
    // Whether the seed interprets its emitter instead of a compiled one (#878).
    let interpret = Cell::new(false);
    let invoke = |exe: &Path, fault: &str, handoff: bool, args: &[&str]| {
        let mut run = Command::new(exe);
        run.current_dir(dir)
            .args(args)
            .env_remove("SHIKI_PIPELINE")
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .env("SHIKI_NO_CACHE", "1")
            .env("SHIKI_PIPELINE_TRACE", &trace);
        if exe == seed {
            run.env("SHIKI_FRONTEND", "stage0");
            if interpret.get() {
                run.env_remove("SHIKI_TEST_EMITTER");
            } else {
                emitter::compiled(&mut run);
            }
        }
        if !fault.is_empty() {
            run.env("SHIKI_TEST_CORE_FAULT", fault);
        }
        if handoff {
            run.env("SHIKI_STAGE2_HANDOFF", &marker);
        }
        run.output().unwrap()
    };
    let loud = |exe: &Path, fault: &str, handoff: bool, name: &str, args: &[&str]| {
        for format in ["text", "json"] {
            let file = format!("{name}.shiki");
            let flags: &[&str] = if format == "json" {
                &["--format", "json"]
            } else {
                &[]
            };
            let args = [&[args[0], &file], &args[1..], flags].concat();
            let out = invoke(exe, fault, handoff, &args);
            let all = text(&out.stdout) + &text(&out.stderr);
            let label = format!("{fault} {handoff} {args:?}: {all}");
            assert_eq!(out.status.code(), Some(1), "{label}");
            for part in [
                "SHK-B006",
                "this is a bug in the compiler",
                "Core verifier: ",
                "TypeMismatch",
            ] {
                assert!(all.contains(part), "no {part}: {label}");
            }
            assert!(!all.contains("SHK-B001"), "{label}");
            assert!(!marker.exists(), "handed off: {label}");
            assert!(!dir.join("out.wasm").exists(), "{label}");
            let routes = fs::read_to_string(&trace).unwrap_or_default();
            assert!(!routes.contains("fallback"), "{routes}: {label}");
            // The place is in the file of the user, not at its start.
            if format == "text" {
                let at = all.strip_prefix(&format!("{file}:")).expect(&label);
                assert!(!at.starts_with("1:1:"), "{label}");
            } else {
                let d = all
                    .lines()
                    .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                    .find(|d| d["code"] == "SHK-B006")
                    .expect(&label);
                assert_eq!(d["span"]["file"], file.as_str(), "{label}");
                assert_ne!(d["span"]["endByte"], 0, "{label}");
            }
        }
    };
    let build = |target| ["build", "--target", target, "-o", "out.wasm"];
    for handoff in [false, true] {
        for (fault, name, targets) in [
            ("main-result", "sync", &["wasm-gc", "wasm", "wasip2"][..]),
            ("main-result", "task", &["wasm-gc", "wasm", "wasip2"]),
            ("main-result", "channel", &["wasm-gc", "wasm", "wasip2"]),
        ] {
            for target in targets {
                loud(compiler(), fault, handoff, name, &build(target));
            }
        }
        let jit = ["run", "--target", "jit"];
        loud(compiler(), "machine-result", handoff, "task", &jit);
    }
    // The seed sends a snapshot to a process of the same compiler.
    for (fault, name, targets) in [
        ("main-result", "sync", &["wasm", "wasip2"][..]),
        ("main-result", "task", &["wasip2"]),
        ("main-result", "channel", &["wasip2"]),
        ("main-result", "lanes", &["wasm-gc"]),
        ("lowered-main-result", "sync", &["wasm-gc"]),
        ("lowered-main-result", "task", &["wasm-gc"]),
        ("lowered-main-result", "numpy", &["wasm-gc"]),
    ] {
        for target in targets {
            loud(seed, fault, false, name, &build(target));
        }
    }
    for fault in ["main-result", "decoded-main-result"] {
        loud(seed, fault, false, "linalg", &["run", "--target", "jit"]);
    }
    for target in ["wasm", "wasip2"] {
        let args = ["bench", "--target", target];
        loud(seed, "main-result", false, "sync", &args);
    }
    // A failure of the interpreted emitter is as loud, for one file and for
    // the two kinds of package. `lowered-main-result` would not reach it: that
    // is a fault of the Rust emitter.
    interpret.set(true);
    for (name, target) in [("sync", "wasm"), ("sync", "wasip2"), ("lanes", "wasm-gc")] {
        loud(seed, "main-result", false, name, &build(target));
    }
    interpret.set(false);
    // Each of these programs is fine without a fault. Channels now run on
    // direct Core rather than the legacy state machine, so `machine-result`
    // leaves them unaffected.
    for (exe, fault, name, target) in [
        (compiler(), "", "sync", "wasm-gc"),
        (compiler(), "", "task", "wasip2"),
        (compiler(), "", "task", "wasm-gc"),
        (compiler(), "machine-result", "channel", "wasip2"),
        (seed, "", "lanes", "wasm-gc"),
        (seed, "", "numpy", "wasm-gc"),
        (seed, "", "task", "wasip2"),
        (seed, "machine-result", "channel", "wasip2"),
    ] {
        let file = format!("{name}.shiki");
        let args = ["build", &file, "--target", target, "-o", "out.wasm"];
        let out = invoke(exe, fault, false, &args);
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
        fs::remove_file(dir.join("out.wasm")).unwrap();
    }
}

/// An error of a snapshot keeps its code, and its place when another module
/// has it.
#[test]
fn snapshot_errors_keep_their_code() {
    use std::io::Write;
    use std::process::Stdio;
    let emit = |stage: &[&str], input: &str| {
        let mut child = Command::new(compiler())
            .args(stage)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{stage:?}");
        assert_eq!(text(&out.stdout), "", "{stage:?}");
        text(&out.stderr)
    };
    let main = "import dep\nfn main() effects { Console } { println(dep.one()) }";
    let dep = "pub fn one() -> Int { \"a\" }";
    let package = format!("@\0\0main.shiki\0{main}\0dep\0\0dep.shiki\0{dep}");
    for stage in [
        &["emit-wasi", "--package"][..],
        &["emit-wasi", "--package", "--gc"],
        &["emit-wasi", "--package", "--core"],
        &["emit-wasi", "--bench", "", "1", "1"],
    ] {
        let found = emit(stage, &package);
        assert!(
            found.starts_with("1:20:27: error[SHK-T001]: "),
            "{stage:?}: {found}"
        );
    }
    let library = format!("@\0\0{main}\0dep\0\0{dep}");
    let found = emit(&["emit-wit"], &library);
    assert!(found.starts_with("1:20:27: error[SHK-T001]: "), "{found}");
    let found = emit(&["emit-component"], &format!("\0\0{library}"));
    assert!(found.starts_with("1:20:27: error[SHK-T001]: "), "{found}");
    let single = "fn main() { let x: Int = \"a\" }";
    let found = emit(&["emit-wasi", "main.shiki"], single);
    assert!(found.starts_with("0:25:28: error[SHK-T001]: "), "{found}");
    let found = emit(
        &["emit-wasi", "--core-fault", "main-result", "main.shiki"],
        "fn main() effects { Console } { println(1) }",
    );
    assert!(found.starts_with("0:30:44: error[SHK-B006]: "), "{found}");
}

/// The Rust Core verifier still treats Never as opaque. Native can use
/// its automatic fallback, while JIT must diagnose unsupported lowering.
#[test]
fn never_assertions_keep_native_and_jit_routes() {
    let dir = tempfile::tempdir().unwrap();
    for body in [
        "let r: Result[Int, Never] = Ok(5)\n  assert r == Ok(5)",
        "let o: Option[Never] = None\n  assert o == None",
    ] {
        let source =
            format!("fn main() effects {{ Console }} {{\n  {body}\n  println(\"ok\")\n}}\n");
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let run_target = |target: &str| {
            Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir.path())
                .env("SHIKI_STAGE2_BIN", compiler())
                .env_remove("SHIKI_FRONTEND")
                .env_remove("SHIKI_PIPELINE")
                .env_remove("SHIKI_STAGE2_HANDOFF")
                .args(["run", "main.shiki", "--target", target, "--no-cache"])
                .output()
                .unwrap()
        };
        assert_eq!(printed(run_target("native"), body), "ok\n");
        let jit = run_target("jit");
        let message = text(&jit.stderr);
        assert_eq!(jit.status.code(), Some(1), "{body}: {jit:?}");
        assert!(
            message.contains("SHK-B001") && !message.contains("SHK-B006"),
            "{body}: {message}"
        );
    }
}

/// What has no equality has none inside of another value either.
#[test]
fn opaque_values_have_no_equality() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut wrong = vec![];
    for body in [
        "  let h = holder()\n  println(«h == h)",
        "  let h = holder()\n  println(«h != h)",
        "  let h = holder()\n  assert «h == h",
        "  let h = holder()\n  println(«[h] == [h])",
        "  let h = holder()\n  println(«h in [h])",
        "  let h = holder()\n  println([h].«contains(h))",
        "  let h = Outer { inner: Some((1, holder())) }\n  println(«h == h)",
        "  let n = Leaf(A { n: 1 })\n  println(«n == n)",
        "  let n = Node([Empty])\n  println(«n == n)",
        "  let c = Chain { next: None, last: Empty }\n  println(«c == c)",
        "  let l = Link { value: holder(), next: None }\n  println(«l == l)",
        "  let l = Link { value: fn(x: Int) -> Int { x }, next: None }\n  println(«l == l)",
        "  let c = Call { run: fn(x: Int) -> Int { x } }\n  println(«c == c)",
        "  println(«[1].iter() == [1].iter())",
        "  println(«holder == holder)",
    ] {
        let (source, line, column) = mark(&format!(
            "{EQUALITY}\nfn main() effects {{ Console }} {{\n{body}\n}}\n"
        ));
        fs::write(dir.join("same.shiki"), source).unwrap();
        let expected = format!("same.shiki:{line}:{column}: error[SHK-T001]: ");
        for (route, out) in [
            ("interpreter", interpret(dir, "same.shiki")),
            ("native", native(dir, "same.shiki")),
            ("check", run(compiler(), dir, &["check", "same.shiki"])),
        ] {
            let stderr = text(&out.stderr);
            if out.status.code() != Some(1) || !stderr.starts_with(&expected) {
                wrong.push(format!("{route}: {body}: {expected}: {stderr}"));
            }
        }
    }
    // A bound promises it. Without one, a type argument may have none.
    let (source, line, column) = mark(
        "fn same[T](a: T, b: T) -> Bool { «a == b }\n\nfn main() effects { Console } { println(same(1, 1)) }\n",
    );
    fs::write(dir.join("open.shiki"), source).unwrap();
    for out in [interpret(dir, "open.shiki"), native(dir, "open.shiki")] {
        located(&out, "open.shiki", line, column, "SHK-T001", "open");
    }
    // Recursive types without such a part keep their equality.
    fs::write(
        dir.join("fine.shiki"),
        format!(
            "{EQUALITY}
@derive(Eq)
enum Tree {{ Tip, Fork(Array[Tree]), Named {{ name: String, tree: Option[Tree] }} }}

fn same[T: Eq](a: T, b: T) -> Bool {{ a == b }}

fn main() effects {{ Console }} {{
  let t = Fork([Tip, Named {{ name: \"a\", tree: Some(Tip) }}])
  println((t == t, t == Tip, same(t, t), [t].contains(Tip)))
  let l = Link {{ value: 1, next: Some(Link {{ value: 2, next: None }}) }}
  println((l == l, l != l, Some(l) == None, same([l], [l])))
}}
"
        ),
    )
    .unwrap();
    let expected = printed(interpret(dir, "fine.shiki"), "fine");
    assert_eq!(printed(native(dir, "fine.shiki"), "fine"), expected);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const EQUALITY: &str = "trait Val { fn get(self: Self) -> Int }

struct A { n: Int }

impl Val for A { fn get(self: Self) -> Int { self.n } }

struct Holder { x: dyn Val }

struct Outer { inner: Option[(Int, Holder)] }

enum Mixed { Leaf(dyn Val), Node(Array[Mixed]), Empty }

struct Chain { next: Option[Chain], last: Mixed }

@derive(Eq)
struct Link[T] { value: T, next: Option[Link[T]] }

struct Call { run: fn(Int) -> Int }

fn holder() -> Holder { Holder { x: A { n: 1 } } }
";

/// Type and syntax errors name `file:line:column` in every command, also
/// when Stage 2 does not hand the program to its host.
#[test]
fn compiler_errors_name_the_line_and_column() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = compiler();
    for (name, code, marked) in [
        (
            "types",
            "SHK-T001",
            "fn main() effects { Console } {\n  let n = 1\n  println(f\"値 {n}\")\n  let x: Int = «\"あ\"\n  println(x)\n}\n",
        ),
        (
            "lines",
            "SHK-T001",
            "fn main() effects { Console } {\n  println(f\"a {f\"b {1}\"}\")\n  let x: Array[Int] = [\n    1,\n    «\"い\",\n  ]\n  println(x)\n}\n",
        ),
        (
            "syntax",
            "SHK-P001",
            "fn main() effects { Console } {\n  println((1, 2)\n  «println(3)\n}\n",
        ),
    ] {
        let (source, line, column) = mark(marked);
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), &source).unwrap();
        for args in [
            &["check", &file][..],
            &["run", &file, "--target", "native", "--pipeline", "core"],
            &[
                "build",
                &file,
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "out.exe",
            ],
            &["build", &file, "--target", "js", "-o", "out.mjs"],
        ] {
            let label = format!("{args:?}");
            located(&run(stage, dir, args), &file, line, column, code, &label);
            let json = [args, &["--format", "json"]].concat();
            located_json(&run(stage, dir, &json), &file, line, column, code, &label);
        }
        // The same error in an imported file.
        let module = format!("module {name}_dep\n{source}").replace("fn main", "pub fn go");
        fs::write(dir.join(format!("{name}_dep.shiki")), module).unwrap();
        let entry = format!("{name}_main.shiki");
        fs::write(
            dir.join(&entry),
            format!("import {name}_dep\nfn main() effects {{ Console }} {{ {name}_dep.go() }}\n"),
        )
        .unwrap();
        let dep = format!("{name}_dep.shiki");
        let out = run(stage, dir, &["check", &entry]);
        located(&out, &dep, line + 1, column, code, &entry);
        let out = run(stage, dir, &["check", &entry, "--format", "json"]);
        located_json(&out, &dep, line + 1, column, code, &entry);
    }
    let out = run(stage, dir, &["fmt", "--check", "syntax.shiki"]);
    located(&out, "syntax.shiki", 3, 3, "SHK-P001", "fmt");
}

/// Diagnostics that one of the language servers publishes for `source`.
fn published(exe: &Path, uri: &str, source: &str) -> Vec<serde_json::Value> {
    use std::io::{BufReader, Write};
    let mut child = Command::new(exe)
        .args(["lsp", "--stdio"])
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for mut message in [
        serde_json::json!({"id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        serde_json::json!({"method": "initialized", "params": {}}),
        serde_json::json!({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": uri, "languageId": "shiki", "version": 1, "text": source}}}),
        serde_json::json!({"id": 2, "method": "shutdown", "params": null}),
        serde_json::json!({"method": "exit"}),
    ] {
        message["jsonrpc"] = "2.0".into();
        let body = message.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    drop(stdin);
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut found = vec![];
    while let Some(message) = lsp_server::Message::read(&mut stdout).unwrap() {
        let message = serde_json::to_value(message).unwrap();
        if message["method"] == "textDocument/publishDiagnostics" && message["params"]["uri"] == uri
        {
            found = message["params"]["diagnostics"].as_array().unwrap().clone();
        }
    }
    child.wait().unwrap();
    found
}

/// The editor's range starts at the operand, in UTF-16 units.
#[test]
fn language_servers_locate_update_operands() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().canonicalize().unwrap().join("edit.shiki");
    let uri = url::Url::from_file_path(&path).unwrap().to_string();
    for body in [
        "  let mut 値: Array[Int] = []\n  値 .= push(«\"x\")\n  println(値)",
        "  let mut 値 = 1\n  値 += «\"x\"\n  println(f\"{値}\")",
        "  let mut xs = [1]\n  println(f\"値 {xs}\")\n  xs[0] = «\"x\"",
        // Outside the basic plane: two UTF-16 units for one character.
        "  let mut xs = [1]\n  let s = \"🙂🙂\"; xs .= push(«\"x\")\n  println((s, xs))",
        "  let mut n = 1\n  println(f\"🙂 {n}\"); n += «\"x\"\n  println(n)",
        "  let mut n = 1; println((f\"🙂 {n}\", f\"{n}\", \"🙂\")); n = «\"x\"\n  println(n)",
    ] {
        let (source, line, column) =
            mark(&format!("fn main() effects {{ Console }} {{\n{body}\n}}\n"));
        let before = source.lines().nth(line - 1).unwrap().chars();
        let units: usize = before.take(column - 1).map(char::len_utf16).sum();
        fs::write(&path, &source).unwrap();
        for exe in [compiler(), Path::new(env!("CARGO_BIN_EXE_shiki"))] {
            let found = published(exe, &uri, &source);
            let start = &found
                .iter()
                .find(|d| d["code"] == "SHK-T001")
                .unwrap_or_else(|| panic!("{exe:?}: {body}: {found:?}"))["range"]["start"];
            assert_eq!(start["line"], line - 1, "{exe:?}: {body}: {found:?}");
            assert_eq!(start["character"], units, "{exe:?}: {body}: {found:?}");
        }
    }
}

/// Characters like the marks of `compiler/origin.shiki` belong to a source
/// which has them. No pass may read or remove them.
#[test]
fn sources_with_marks_are_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // A whole mark, and each of its characters alone.
    for mark in [
        "\u{fdd0}7\u{fdd1}ab\u{fdd2}",
        "\u{fdd0}",
        "\u{fdd1}",
        "\u{fdd2}",
        "\u{fdd2}\u{fdd0}",
    ] {
        // Named arguments, a trait object, `.=` and an interpolation each
        // need a pass which rewrites the module for the host.
        let source = format!(
            "// {mark}
trait Shape[T] {{ fn area(self: Self) -> T }}

struct Sq {{ a: Int }}

impl Shape[Int] for Sq {{ fn area(self: Sq) -> Int {{ self.a * self.a }} }}

fn pair(left: Int, right: Int) -> Int {{ left * 10 + right }}

fn main() effects {{ Console }} {{
  let s = \"{mark}\"
  println(s + \"|\" + s.len().to_string())
  println(pair(right: 1, left: 2))
  let d: dyn Shape[Int] = Sq {{ a: 3 }}
  println(d.area())
  let mut xs = [1]
  xs .= push(2)
  println(f\"{{xs}} {mark}\")
}}
"
        );
        fs::write(dir.join("marks.shiki"), &source).unwrap();
        let expected = format!("{mark}|{}\n21\n9\n[1, 2] {mark}\n", mark.chars().count());
        assert_eq!(printed(native(dir, "marks.shiki"), "native"), expected);
        let out = run(compiler(), dir, &["run", "marks.shiki", "--target", "jit"]);
        assert_eq!(printed(out, "jit"), expected);
        printed(run(compiler(), dir, &["check", "marks.shiki"]), "check");
        // The library snapshot keeps them too, picking unused mark characters
        // so it preserves exact piece records instead of falling back to `?`.
        let plain = format!("fn f() -> String {{ \"{mark}\" }} // {mark}\n");
        let plain_copy = format!("c{}:0", plain.len());
        assert_eq!(library_source(&plain), (plain.clone(), plain_copy.clone()));
        let (text, pieces) =
            library_source(&format!("{plain}fn g(n: Int) -> String {{ f\"{{n}}\" }}\n"));
        assert!(text.starts_with(&plain), "{text:?}");
        assert!(
            !pieces.is_empty() && !pieces.contains('?'),
            "expected exact pieces, got {pieces:?}"
        );
        assert!(
            pieces.starts_with("c"),
            "expected leading copy piece, got {pieces:?}"
        );
        // An error still names its line and column.
        let wrong = source.replace("Sq { a: 3 }", "Sq { a: true }");
        fs::write(dir.join("wrong.shiki"), &wrong).unwrap();
        let out = run(compiler(), dir, &["check", "wrong.shiki"]);
        located(&out, "wrong.shiki", 14, 35, "SHK-T001", "wrong field");
    }
}

fn library_source(source: &str) -> (String, String) {
    use std::io::Write;
    let mut child = Command::new(compiler())
        .arg("emit-library-source")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let out = printed(child.wait_with_output().unwrap(), "library source");
    let (text, pieces) = out.split_once('\0').unwrap();
    (text.to_owned(), pieces.to_owned())
}

/// A trace shows a U64 as `println` does. The other targets refuse U64.
#[test]
fn traces_show_unsigned_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("trace.shiki"),
        "struct Bits { raw: U64, name: String }
fn main() effects { Console } {
  let most = dbg!(~0.0.to_bits())
  let _ = dbg!([most], Bits { raw: most, name: \"n\" })
  let _ = dbg!(Some(1), \"s\")
  for i in (most - 5e-324.to_bits())..=most { println(i) }
  println(most)
}
",
    )
    .unwrap();
    let most = u64::MAX;
    for target in ["native", "jit"] {
        let out = run(
            compiler(),
            dir,
            &[
                "run",
                "trace.shiki",
                "--target",
                target,
                "--pipeline",
                "core",
            ],
        );
        let traced = text(&out.stderr);
        assert_eq!(
            printed(out, target),
            format!("{}\n{most}\n{most}\n", most - 1)
        );
        assert_eq!(
            traced,
            format!(
                "[trace.shiki:3] ~0.0.to_bits() = {most}
[trace.shiki:4] [most] = [{most}]
[trace.shiki:4] Bits {{ raw: most, name: \"n\" }} = Bits {{ name: \"n\", raw: {most} }}
[trace.shiki:5] Some(1) = Some(1)
[trace.shiki:5] \"s\" = s
"
            ),
            "{target}"
        );
    }
}

// Keep the source file and path identical so trap codes, spans and messages
// are checked as well as the normal result. Always require the Core route.
fn scalar_parity(dir: &Path, src: &str, error: Option<&str>) {
    let file = "scalar.shiki";
    fs::write(dir.join(file), src).unwrap();
    let expected = interpret(dir, file);
    if let Some(code) = error {
        assert!(text(&expected.stderr).contains(code), "{src}: {expected:?}");
    } else {
        assert!(expected.status.success(), "{src}: {expected:?}");
    }
    for target in ["native", "wasm-gc"] {
        if target == "wasm-gc" && Command::new("node").arg("--version").output().is_err() {
            continue;
        }
        let out = run(
            compiler(),
            dir,
            &["run", file, "--target", target, "--pipeline", "core"],
        );
        assert_eq!(text(&out.stderr), text(&expected.stderr), "{target}: {src}");
        assert_eq!(out.stdout, expected.stdout, "{target}: {src}");
        assert_eq!(out.status.code(), expected.status.code(), "{target}: {src}");
    }
}

#[test]
fn narrow_arithmetic_and_rounding() {
    let tmp = tempfile::tempdir().unwrap();
    let mut body = String::new();
    for w in ["U8", "U16", "U32", "I8", "I16", "I32"] {
        let bits = w[1..].parse::<usize>().unwrap();
        body.push_str(&format!(
            r#"
  let lo = {w}.MIN
  let hi = {w}.MAX
  println([lo * 0, lo * 1, hi * 0, hi * 1, lo + 1, hi - 1, hi / 1, hi % 1])
  println([lo & hi, lo | hi, lo ^ hi, lo << 1, hi << 1, lo >> {}, hi >> {}])
"#,
            bits - 1,
            bits - 1
        ));
        if w.starts_with('I') {
            body.push_str("  println([lo & -1, hi | -1, lo ^ -1, hi * -1, lo / 2, lo % 3])\n");
        } else {
            body.push_str("  println([lo * lo, hi >> 1])\n");
        }
    }
    body.push_str(r#"
  for x in [0.0, -0.0, 1.0 / 0.0, 0.0 / 0.0, 1.401298464324817e-45, 7.006492321624085e-46, 1.0000000596046448, 1.0000001788139343, 3.5e38, -3.5e38] {
    let y = x.to_f32()
    println(y.to_f64().to_bits())
    println((y * 1.0.to_f32()).to_f64().to_bits())
  }
"#);
    scalar_parity(tmp.path(), &main_of(&body), None);
}

#[test]
fn narrow_traps_include_the_operation_span() {
    let tmp = tempfile::tempdir().unwrap();
    for w in ["U8", "U16", "U32", "I8", "I16", "I32"] {
        let mut cases = vec![
            "hi + 1",
            "lo - 1",
            "hi * hi",
            "hi << bits",
            "hi >> bits",
            "hi / 0",
            "hi % 0",
        ];
        if w.starts_with('I') {
            cases.extend([
                "lo * lo", "lo * -1", "lo / -1", "lo % -1", "lo << -1", "lo >> -1",
            ]);
        }
        for expr in cases {
            let src = format!(
                "fn bad(lo: {w}, hi: {w}, bits: {w}) -> {w} {{ {expr} }}\nfn main() effects {{ Console }} {{ println(bad({w}.MIN, {w}.MAX, {})) }}\n",
                &w[1..]
            );
            scalar_parity(
                tmp.path(),
                &src,
                Some(if expr.ends_with(" 0") {
                    "SHK-R002"
                } else {
                    "SHK-R001"
                }),
            );
        }
    }
}

#[test]
fn scalar_calls_preserve_observable_records_and_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    scalar_parity(
        dir,
        include_str!("fixtures/core_verify/bitfield_scalar.shiki"),
        None,
    );
    scalar_parity(
        dir,
        include_str!("fixtures/core_verify/scalar_calls.shiki"),
        None,
    );
    for (src, code) in [
        (
            "newtype Code = Int\nfn main() -> Result[Unit, Code] { Err(Code(7)) }",
            "SHK-R011",
        ),
        (
            "struct Pos { v: Int, invariant v > 0 }\nfn get(x: Int) -> Int { Pos { v: x }.v }\nfn main() effects { Console } { println(get(0)) }",
            "SHK-R004",
        ),
        (
            "newtype Pos = Int where 1 / self > 0\nfn main() effects { Console } { println(Pos.try_from(0).is_ok()) }",
            "SHK-R002",
        ),
    ] {
        scalar_parity(dir, src, Some(code));
    }
}
