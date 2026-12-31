//! Hints for near misses, and time patterns without padding (#1177). Stage 0
//! always runs. Stage 2 runs too in an embedded build, or with
//! `SHIKI_TEST_STAGE2` or `SHIKI_STAGE2_BIN`.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;

#[derive(Clone, Debug)]
enum Front {
    Stage0,
    Embedded,
    External(PathBuf),
}

fn fronts() -> Vec<Front> {
    let mut fronts = vec![Front::Stage0];
    if cfg!(shiki_embedded_stage2) {
        fronts.push(Front::Embedded);
    } else if let Some(path) =
        std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
    {
        fronts.push(Front::External(fs::canonicalize(path).unwrap()));
    } else {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_STAGE2_TESTS").is_none(),
            "SHIKI_REQUIRE_STAGE2_TESTS is set but no Stage 2 binary is configured"
        );
    }
    fronts
}

fn shiki(front: &Front, dir: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .args(args)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_PIPELINE");
    match front {
        Front::Stage0 => cmd.env("SHIKI_FRONTEND", "stage0"),
        Front::Embedded => &mut cmd,
        Front::External(path) => cmd.env("SHIKI_STAGE2_BIN", path),
    };
    cmd.output().unwrap()
}

/// The first line of the errors, or nothing after a success.
fn error(front: &Front, dir: &Path, args: &[&str]) -> String {
    let out = shiki(front, dir, args);
    let text = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.success(), text.is_empty(), "{args:?}: {text}");
    text.lines().next().unwrap_or("").to_owned()
}

#[test]
fn a_bare_range_names_the_two_range_operators() {
    let hint = "; write a range as `0..<5` (half-open) or `0..=5` (inclusive)";
    let dir = tempdir().unwrap();
    for front in fronts() {
        let check = |body: &str| {
            let source = format!(
                "struct P {{ a: Int, b: Int }}\nfn main() {{\n  let n = 3\n  let xs = [1, 2]\n  let base = P {{ a: 1, b: 2 }}\n  {body}\n}}\n"
            );
            fs::write(dir.path().join("a.shiki"), source).unwrap();
            error(&front, dir.path(), &["check", "a.shiki"])
        };
        assert_eq!(
            check("for i in 0..5 { }"),
            format!("a.shiki:6:13: error[SHK-P001]: expected '{{'{hint}"),
            "{front:?}"
        );
        for body in [
            "for i in 0 .. n { }",
            "for i in xs.len()..n { }",
            "let r = 0..5",
            "let r = (0..n)",
        ] {
            let found = check(body);
            assert!(found.ends_with(hint), "{front:?} {body}: {found}");
        }
        for body in [
            "for i in 0..<5 { }",
            "for i in 0..=5 { }",
            "let p = P { a: 3, ..base }",
            "let P { a, .. } = base",
            "let a = match xs { [first, ..rest] => rest.len() + first, _ => 0 }",
            "let a = match n { 0..<5 => 1, 5..=9 => 2, _ => 3 }",
        ] {
            assert_eq!(check(body), "", "{front:?} {body}");
        }
        for body in ["let p = P { a: 3 ..base }", "let r = 2.."] {
            let found = check(body);
            assert!(
                found.contains("SHK-P001") && !found.contains("half-open"),
                "{front:?} {body}: {found}"
            );
        }
    }
}

#[test]
fn an_import_of_an_item_suggests_the_selective_import() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let write = |path: &str, text: &str| {
        let path = d.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let model = "pub struct Model { pub n: Int }\npub fn make() -> Int { 1 }\nstruct Hidden { n: Int }\npub(pkg) fn inner() -> Int { 1 }\n";
    write(
        "app/shiki.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ngeo = { path = \"../geo\" }\n",
    );
    write(
        "geo/shiki.toml",
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write("geo/src/lib.shiki", model);
    write("geo/src/shapes.shiki", model);
    write("app/src/x.shiki", model);
    write("app/src/a/b.shiki", model);
    write("app/src/api.shiki", "pub import x.{Model}\n");
    for front in fronts() {
        for (path, owner, name) in [
            ("x.Model", "x", "Model"),
            ("x.make", "x", "make"),
            ("x.inner", "x", "inner"),
            ("a.b.Model", "a.b", "Model"),
            ("api.Model", "api", "Model"),
            ("geo.Model", "geo", "Model"),
            ("geo.shapes.Model", "geo.shapes", "Model"),
            ("std.time.Timestamp", "std.time", "Timestamp"),
        ] {
            write(
                "app/src/main.shiki",
                &format!("import {path}\nfn main() {{}}\n"),
            );
            let found = error(&front, d, &["check", "app"]);
            let hint = format!(
                "; '{name}' is an item of the module '{owner}', so write `import {owner}.{{{name}}}`"
            );
            assert!(
                found.contains(&format!("error[SHK-I002]: cannot import '{path}': "))
                    && found.ends_with(&hint)
                    && !found.contains("is not a dependency"),
                "{front:?}: {found}"
            );
            write(
                "app/src/main.shiki",
                &format!("import {owner}.{{{name}}}\nfn main() {{}}\n"),
            );
            assert_eq!(error(&front, d, &["check", "app"]), "", "{front:?} {path}");
        }
        for path in [
            "x.Modle",
            "x.Hidden",
            "a.Model",
            "nowhere.Model",
            "geo.inner",
            "std.time.Nothing",
            "std.nowhere",
        ] {
            write(
                "app/src/main.shiki",
                &format!("import {path}\nfn main() {{}}\n"),
            );
            let found = error(&front, d, &["check", "app"]);
            assert!(
                found.contains("error[SHK-I002]") && !found.contains("is an item of"),
                "{front:?} {path}: {found}"
            );
        }
        // An error in an imported module, a standalone file and `lint`.
        write("app/src/main.shiki", "import y\nfn main() { y.f() }\n");
        write("app/src/y.shiki", "import x.Model\npub fn f() {}\n");
        for args in [
            ["check", "app"],
            ["lint", "app"],
            ["check", "app/src/y.shiki"],
        ] {
            let found = error(&front, d, &args);
            assert!(
                found.contains("y.shiki:1:10: error[SHK-I002]")
                    && found.ends_with("so write `import x.{Model}`"),
                "{front:?} {args:?}: {found}"
            );
        }
        fs::remove_file(d.join("app/src/y.shiki")).unwrap();
    }
}

#[test]
fn a_method_cannot_have_the_name_of_a_field() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let source = "pub struct Command { pub key: String, pub run: fn(Int) -> Int }\nimpl Command {\n  pub fn NAME(self: Self, key: String) -> Command { Command { key, ..self } }\n}\nfn main() effects { Console } {\n  let c = Command { key: \"\", run: fn(n: Int) { n + 1 } }\n  println((c.NAME(\"a\").key, c.run(2)))\n}\n";
    for front in fronts() {
        fs::write(d.join("a.shiki"), source.replace("NAME", "key")).unwrap();
        assert_eq!(
            error(&front, d, &["check", "a.shiki"]),
            "a.shiki:3:10: error[SHK-T007]: 'key' is already a field of Command; a field and a method cannot share a name, so rename one of them, such as the method to 'with_key'",
            "{front:?}"
        );
        // The reason for the rule: a call can name a field of a function type.
        fs::write(d.join("a.shiki"), source.replace("NAME", "with_key")).unwrap();
        let out = shiki(&front, d, &["run", "a.shiki"]);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "(\"a\", 3)\n",
            "{front:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn time_patterns_without_padding_agree_on_every_target() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("a.shiki"),
        r#"import std.time

fn main() effects { Console } {
  let t = time.parse("2027-01-02T03:04:05Z").unwrap()
  println(time.from_millis(1798729500000).unwrap().format_with("%-m/%-d", "Asia/Tokyo"))
  println(t.format_with("%-Y %-y %-m %-d %-e %-H %-I %-M %-S %-j", "UTC"))
  println(t.format_with("%Y %y %m %d %e %H %I %M %S %j", "UTC"))
  println(time.parse("0024-12-10T13:00:00Z").unwrap().format_with("%-Y|%-y|%-I|%-M|%-j%%-m", "UTC"))
  for pattern in ["%-Z", "%-", "%-%", "%--d", "%-F", "%-s", "%_d", "%0d", "%"] {
    println(t.format_with(pattern, "UTC"))
  }
  println(time.parse_with("1/2/2027", "%-m/%-d/%Y", "UTC"))
  println(time.parse_with("1/2/2027 3:4", "%m/%d/%Y %H:%M", "UTC").map(fn(l: time.Local) { match l { time.Unique(t) => t.millis, _ => 0 } }))
}
"#,
    )
    .unwrap();
    let expected = r#"Ok("1/1")
Ok("2027 27 1 2 2 3 3 4 5 2")
Ok("2027 27 01 02  2 03 03 04 05 002")
Ok("24|24|1|0|345%-m")
Err("unsupported time pattern directive '%-Z'")
Err("unsupported time pattern directive '%-'")
Err("unsupported time pattern directive '%-%'")
Err("unsupported time pattern directive '%--'")
Err("unsupported time pattern directive '%-F'")
Err("unsupported time pattern directive '%-s'")
Err("unsupported time pattern directive '%_d'")
Err("unsupported time pattern directive '%0d'")
Err("unsupported time pattern directive '%'")
Err("%-m (without padding) can only be formatted, not parsed; %m also reads numbers without padding")
Ok(1798859040000)
"#;
    for front in fronts() {
        let targets: &[&str] = match front {
            Front::Stage0 => &["interpreter", "native", "js", "wasm"],
            _ => &["interpreter", "native", "js", "wasm-gc", "wasm"],
        };
        for target in targets {
            let out = shiki(&front, d, &["run", "--target", target, "a.shiki"]);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                expected,
                "{front:?} {target}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
