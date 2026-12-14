use std::{
    env, fs,
    io::Write,
    process::{Command, Output, Stdio},
};

fn pipe(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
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
    child.wait_with_output().unwrap()
}

#[test]
fn formatting_comments_and_literals_is_idempotent() {
    let cases = [
        (
            "fn main(){let n=-2;println(n+3)}",
            "fn main() {\n  let n = -2;\n  println(n + 3)\n}\n",
        ),
        (
            "// 見出し\r\nfn f(  ) ->String{ \" a   b \" } // end",
            "// 見出し\nfn f() -> String { \" a   b \" } // end\n",
        ),
        (
            "fn f(a:Int)->Int{a*-1/* keep /*nested*/ */}",
            "fn f(a: Int) -> Int { a * -1 /* keep /*nested*/ */ }\n",
        ),
        (
            "fn f(){\nlet xs=[1,2]\nassert xs[1]==2\n}",
            "fn f() {\n  let xs = [1, 2]\n  assert xs[1] == 2\n}\n",
        ),
        // A comment before a contract clause is indented like the clause
        // (ADR 0133).
        (
            "fn f(n:Int)->Int\n// why\nrequires n>0\n  // because\nensures result>0\n{n}",
            "fn f(n: Int) -> Int\n  // why\n  requires n > 0\n  // because\n  ensures result > 0\n{ n }\n",
        ),
        // No space between a comment and a closing token or separator.
        (
            "fn g[T /* c */ ](n:Int /* c */ ,m:Int)->Int{h(n /* c */ ,m)}",
            "fn g[T /* c */](n: Int /* c */, m: Int) -> Int { h(n /* c */, m) }\n",
        ),
        // A line that continues a binary operator is indented one level.
        (
            "fn f()->Int{\nlet y=1+\n2+ // two\n3\ny\n}",
            "fn f() -> Int {\n  let y = 1 +\n    2 + // two\n    3\n  y\n}\n",
        ),
    ];
    for (src, expected) in cases {
        let first = pipe(&["fmt", "-"], src);
        assert!(first.status.success(), "{:?}", first.stderr);
        assert_eq!(String::from_utf8(first.stdout).unwrap(), expected);
        assert_eq!(shiki_syntax::format_source(expected).unwrap(), expected);
    }
}

#[test]
fn directory_check_and_parse_failure_leave_files_alone() {
    let root = env::temp_dir().join(format!("shiki-fmt-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let a = root.join("a.shiki");
    let b = root.join("b.shiki");
    fs::write(&a, "fn a(){}").unwrap();
    fs::write(&b, "fn (").unwrap();
    let path = root.to_str().unwrap();
    assert_eq!(pipe(&["fmt", path], "").status.code(), Some(1));
    assert_eq!(fs::read_to_string(&a).unwrap(), "fn a(){}");
    fs::write(&b, "fn b(){}").unwrap();
    assert_eq!(pipe(&["fmt", "--check", path], "").status.code(), Some(1));
    assert_eq!(fs::read_to_string(&a).unwrap(), "fn a(){}");
    assert!(pipe(&["fmt", path], "").status.success());
    assert!(pipe(&["fmt", "--check", path], "").status.success());
    assert_eq!(fs::read_to_string(&a).unwrap(), "fn a() {}\n");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repl_preserves_bindings_but_does_not_replay_effects() {
    let result = pipe(
        &["repl"],
        r#"
println("once")
let mut total = 1
for i in 1..=3 {
  total += i
}
:type total
fn make(n: Int) -> fn(Int) -> Int { fn(x: Int) { n + x } }
let f=make(total)
f(2)
:type println(99)
:reset
let total = "new"
total
:quit
"#,
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "once\nInt\n9\nUnit\nnew\n"
    );
}

#[test]
fn repl_continues_after_errors_and_rolls_back_mutations() {
    let result = pipe(
        &["repl"],
        "let mut x=2\nx=true\nx=3;assert false\nx\n:reset\nx\n1+2\n",
    );
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(result.stdout, b"2\n3\n");
    let errors = String::from_utf8(result.stderr).unwrap();
    for code in ["SHK-T001", "SHK-R003", "SHK-N001"] {
        assert!(errors.contains(code), "{errors}");
    }
}

#[test]
fn formatted_samples_keep_behavior() {
    for file in fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/conformance"
    ))
    .unwrap()
    {
        let path = file.unwrap().path();
        if path.extension().unwrap() != "shiki" {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        let formatted = shiki_syntax::format_source(&source).unwrap();
        assert_eq!(shiki_syntax::format_source(&formatted).unwrap(), formatted);
        let mut output = vec![];
        // Fixtures may import standard modules but no local files.
        let program =
            shiki_syntax::load(&formatted, |_, _| Err(std::io::ErrorKind::NotFound.into()))
                .unwrap();
        shiki_interpreter::check(&program)
            .unwrap()
            .run(&mut output)
            .unwrap();
        assert_eq!(output, fs::read(path.with_extension("stdout")).unwrap());
    }
}

#[test]
fn repl_inputs_share_one_module_but_keep_distinct_capture_sites() {
    let result = pipe(
        &["repl"],
        r#"
struct Point { x: Int }
let p = Point { x: 21 }
impl Point { fn twice(self: Self) -> Int { self.x * 2 } }
p.twice()
:type p.x
let a = 1
let b = 2
let f = fn(x: Int) { a + x }
let g = fn(x: Int) { b + x }
f(0) + g(0)
:reset
impl Point { fn twice(self: Self) -> Int { self.x * 2 } }
:quit
"#,
    );
    assert_eq!(result.stdout, b"42\nInt\n3\n");
    let errors = String::from_utf8(result.stderr).unwrap();
    assert_eq!(errors.lines().count(), 1, "{errors}");
    assert!(errors.contains("SHK-T007"), "{errors}");
}

#[test]
fn plain_check_and_run_report_one_error_per_independent_item() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    let src = "fn f() -> Int { \"a\" }\nfn g() -> Bool { 1 }\nfn h() -> Int {\n  let x: Int = false\n  let y = x + 1\n  y\n}\nfn main() effects { Console } { println(undefined_name) }\n";
    fs::write(&main, src).unwrap();
    let path = main.to_str().unwrap();
    let expected = [
        "main.shiki:1:15: error[SHK-T001]: expected Int, found String",
        "main.shiki:2:16: error[SHK-T001]: expected Bool, found Int",
        "main.shiki:4:16: error[SHK-T001]: expected Int, found Bool",
        "main.shiki:8:41: error[SHK-N001]: unknown name 'undefined_name'",
    ];
    for cmd in ["check", "run"] {
        let out = pipe(&[cmd, path], "");
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8(out.stderr).unwrap();
        // No cascading error from the skipped binding of `x`.
        let lines: Vec<_> = stderr
            .lines()
            .map(|l| l.strip_prefix(dir.path().to_str().unwrap()).unwrap())
            .map(|l| l.trim_start_matches('/'))
            .collect();
        assert_eq!(lines, expected, "{stderr}");
    }
    // JSON keeps its single diagnostic unless --all asks for every one.
    let out = pipe(&["check", path, "--format=json"], "");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8(out.stderr).unwrap().lines().count(), 1);
    // The first error is the one reported before, even when it is not the
    // earliest in the file.
    fs::write(
        &main,
        "struct S { v: Int }\nimpl S { fn m(self: Self) -> Int { \"x\" } }\nfn main() { let x: Int = true }\n",
    )
    .unwrap();
    let out = pipe(&["check", path], "");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
    let lines: Vec<_> = stderr.lines().collect();
    assert!(
        lines[0].ends_with("3:26: error[SHK-T001]: expected Int, found Bool"),
        "{stderr}"
    );
    assert!(lines[1].contains(":2:"), "{stderr}");
}

#[test]
fn repl_names_unknown_commands_and_lists_the_known_ones() {
    let result = pipe(&["repl"], ":foo bar\n:help\n1 + 1\n");
    let errors = String::from_utf8(result.stderr).unwrap();
    assert_eq!(errors, "error: unknown command ':foo'; try :help\n");
    let output = String::from_utf8(result.stdout).unwrap();
    for command in [":type", ":reset", ":help", ":quit"] {
        assert!(output.contains(command), "{output}");
    }
    assert!(output.ends_with("2\n"), "{output}");
}

#[test]
fn check_all_reports_independent_diagnostics_without_changing_legacy_json() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    let lib = dir.path().join("math.shiki");
    let src = "import math\nfn f() { let a: Int = false; let copy = a; let b: String = 1 }\nfn g() { assert 7 }";
    fs::write(&main, src).unwrap();
    fs::write(&lib, "module math\npub fn bad() -> Int { true }").unwrap();
    let path = main.to_str().unwrap();
    let errors = |args: &[&str]| {
        let out = pipe(args, "");
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        String::from_utf8(out.stderr)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let first = errors(&["check", path, "--format=json"]);
    assert_eq!(first.len(), 1);
    let all = errors(&["check", "--all", path, "--format", "json"]);
    assert_eq!(all.len(), 4, "{all:#?}");
    assert_eq!(all[0], first[0]);
    assert!(
        all.iter()
            .all(|e| e["code"] == "SHK-T001" && e["schemaVersion"] == 1)
    );
    assert_eq!(all[1]["span"]["startByte"], src.find("1 }").unwrap());
    assert_eq!(all[2]["span"]["startByte"], src.find('7').unwrap());
    assert_eq!(all[3]["span"]["file"], lib.to_str().unwrap());
    fs::write(&lib, "module math\nfn f() { let = 1; let x = ; }").unwrap();
    let syntax = errors(&["check", path, "--all", "--format=json"]);
    assert_eq!(syntax.len(), 2);
    assert!(
        syntax
            .iter()
            .all(|e| e["code"] == "SHK-P001" && e["span"]["file"] == lib.to_str().unwrap())
    );
    fs::write(&main, "fn f() { let x = x }").unwrap();
    assert_eq!(
        errors(&["check", path, "--all", "--format=json"])[0]["code"],
        "SHK-N001"
    );
    fs::write(&main, "fn f() { let x: Int = ?a; let y: Bool = ?b }").unwrap();
    assert_eq!(errors(&["check", path, "--all", "--format=json"]).len(), 2);
    fs::write(&main, "fn main() {}").unwrap();
    let out = pipe(&["check", path, "--all", "--format=json"], "");
    assert!(out.status.success() && out.stderr.is_empty());
    for cmd in ["run", "test", "prove", "doctor"] {
        assert_eq!(pipe(&[cmd, path, "--all"], "").status.code(), Some(2));
    }
    assert_eq!(
        pipe(&["check", path, "--profile", "verified", "--all"], "")
            .status
            .code(),
        Some(2)
    );
}
