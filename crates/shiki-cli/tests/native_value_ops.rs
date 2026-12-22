//! Issue #611 on the shipped Stage 2 user route: `shiki_emit_v1` verifies
//! core.json and emits the object with `bridge_object`. Executables with the
//! `slot-sync` and `value-ops` passes on and off have the same output,
//! diagnostic, exit status and reference counts, also under ASan and UBSan.
#![cfg(all(unix, not(target_family = "wasm")))]
use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};
use shiki_interpreter::{check, ir};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const PROGRAM: &str = r#"enum Color { Red, Green }
struct Item { name: String, color: Color, size: Option[Int] }
struct Box { items: Array[Item], first: Item }
fn item(k: Int, name: String) -> Item {
  let size = k * 3
  let color = if k % 2 == 0 { Color.Red } else { Color.Green }
  if k > 1 { Item { name, color, size: Some(size) } } else { Item { name, color, size: None } }
}
fn width(i: Item) -> Int { match i.size { Some(n) => n, None => 1 } }
fn find(b: Box, name: String) -> Int {
  let mut i = 0
  while i < b.items.len() {
    let it = b.items[i]
    if it.name == name && it.color == Color.Red { return width(it) + i }
    i += 1
  }
  0 - 1
}
fn both(b: Box) -> Array[Item] { [b.first, b.first] }
fn pick(b: Box, k: Int, tag: String) -> Item effects { Console } {
  let own = tag + "!"
  defer { println(own) }
  errdefer { println(b.first) }
  let at = k * 2
  let it = b.items[at]
  println(it.name + own)
  it
}
fn main() effects { Console } {
  let items = [item(0, "a"), item(1, "b"), item(2, "c"), item(3, "d")]
  let b = Box { items, first: items[3] }
  println(find(b, "c"))
  println(find(b, "d"))
  println(both(b))
  let say = fn(k: Int) { b.items[k].name + b.first.name }
  println(say(1) + say(2))
  println(pick(b, 1, "ok"))
  println(pick(b, 2, "bad"))
}
"#;

const CHILD: &str = "SHIKI_TEST_EMIT_DIR";

/// Emit in a process of its own: the route reads its passes from the
/// environment.
#[test]
fn emit_in_child() {
    let Some(dir) = std::env::var_os(CHILD) else {
        return;
    };
    let path: Vec<_> = dir
        .to_str()
        .unwrap()
        .chars()
        .map(|c| i64::from(u32::from(c)))
        .collect();
    // SAFETY: the vector outlives the call and the parent owns the directory.
    let status = unsafe { shiki_compiler::shiki_emit_v1(path.as_ptr(), path.len()) };
    assert_eq!(status, 0);
}

fn ok(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    out
}

fn emit(dir: &Path, core: &str, disable: &str) {
    fs::create_dir(dir).unwrap();
    fs::write(dir.join("core.json"), core).unwrap();
    ok(Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "emit_in_child"])
        .env(CHILD, dir)
        .env("SHIKI_NATIVE_OPT_DISABLE", disable));
}

/// Relocations to one runtime entry point.
fn calls(object: &[u8], name: &str) -> usize {
    let file = object::File::parse(object).unwrap();
    file.sections()
        .flat_map(|s| s.relocations())
        .filter(|(_, r)| {
            matches!(r.target(), RelocationTarget::Symbol(id)
                if file.symbol_by_index(id).unwrap().name().unwrap().trim_start_matches('_') == name)
        })
        .count()
}

#[test]
fn stage2_objects_agree_with_the_generic_path() {
    agree(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn stage2_objects_agree_under_sanitizers() {
    agree(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

fn agree(flags: &[&str]) {
    let ast = shiki_syntax::parse(PROGRAM).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let sources = vec![("main.shiki", PROGRAM); core.source_file_count];
    let input = serde_json::json!({ "abi": 3, "sources": sources, "core": core }).to_string();
    let tmp = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    for (name, disable) in [
        ("off", "slot-sync,value-ops"),
        ("sync", "value-ops"),
        ("ops", "slot-sync"),
        ("both", ""),
    ] {
        let dir = tmp.path().join(name);
        emit(&dir, &input, disable);
        let object = fs::read(dir.join("program.o")).unwrap();
        let generic = calls(&object, "shiki_rt_value");
        let dedicated = calls(&object, "shiki_rt_project") + calls(&object, "shiki_rt_text_eq");
        let exe = dir.join("app");
        ok(Command::new("cc")
            .current_dir(&dir)
            .args(["-std=c99", "-DSHIKI_EXPECTED_ABI=3"])
            .args(flags)
            .args(["program.o", "runtime.c", "-lm", "-o"])
            .arg(&exe));
        let out = Command::new(&exe)
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_NATIVE_COUNTS", "1")
            .output()
            .unwrap();
        let run = (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        seen.push((generic, dedicated, run));
    }
    let (generic, dedicated, (status, stdout, stderr)) = &seen[0];
    assert_ne!(*status, Some(0));
    assert_eq!(*dedicated, 0);
    assert!(stdout.starts_with("8\n-1\n"), "{stdout}");
    assert!(stderr.contains("SHK-R007"), "{stderr}");
    assert!(
        stderr.contains("index 4 out of bounds for length 4"),
        "{stderr}"
    );
    let count = |key: &str| -> u64 {
        let tail = stderr.split(key).nth(1).unwrap();
        let digits = tail.split(|c: char| !c.is_ascii_digit()).next();
        digits.unwrap().parse().unwrap()
    };
    assert_eq!(count("alloc_count="), count("free_count="));
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count=")
    );
    for (_, _, run) in &seen[1..] {
        assert_eq!(run, &seen[0].2);
    }
    assert_eq!((seen[1].0, seen[1].1), (*generic, 0));
    for (fewer, direct, _) in &seen[2..] {
        assert!(fewer < generic && *direct > 0, "{fewer} {generic} {direct}");
    }
}
