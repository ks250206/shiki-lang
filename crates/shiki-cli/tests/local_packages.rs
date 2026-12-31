use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Temp(PathBuf);

impl Temp {
    fn new(id: &str) -> Self {
        let dir = env::temp_dir().join(format!("shiki-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn invoke(dir: &Path, args: &[&str], success: bool) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{dir:?} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn scaffold_and_init_do_not_overwrite_sources() {
    let temp = Temp::new("init");
    let root = &temp.0;
    invoke(root, &["new", "hello"], true);
    assert_eq!(
        invoke(root, &["run", "hello"], true).stdout,
        b"Hello, Shiki!\n"
    );
    let app = root.join("hello");
    let path = app.join("src/main.shiki");
    let main = "fn main() effects { Console } { println(123) }";
    fs::write(&path, main).unwrap();
    invoke(root, &["new", "hello"], false);
    invoke(&app, &["init"], false);
    fs::remove_file(app.join("shiki.toml")).unwrap();
    invoke(&app, &["init"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), main);
    assert_eq!(invoke(&app.join("src"), &["run"], true).stdout, b"123\n");
    invoke(root, &["new", "lib-demo", "--lib"], true);
    assert_eq!(
        invoke(root, &["test", "lib-demo"], true).stderr,
        b"1 test(s) passed\n"
    );
}

#[test]
fn add_remove_and_failed_edits_preserve_the_manifest() {
    let temp = Temp::new("edit");
    let root = &temp.0;
    for name in ["a", "b"] {
        invoke(root, &["new", name, "--lib"], true);
    }
    let a = root.join("a");
    let b = root.join("b");
    let path = a.join("shiki.toml");
    let original = format!("# project comment\n{}", fs::read_to_string(&path).unwrap());
    fs::write(&path, &original).unwrap();
    for args in [
        ["add", "fn", "--path", "../b"],
        ["add", "bad-name", "--path", "../b"],
        ["add", "self_ref", "--path", "."],
        ["add", "missing", "--path", "../missing"],
    ] {
        invoke(&a, &args, false);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
    invoke(&a.join("src"), &["add", "tools", "--path", "../../b"], true);
    let edited = fs::read_to_string(&path).unwrap();
    assert!(edited.starts_with("# project comment\n"));
    assert!(edited.contains("../b") || edited.contains("..\\\\b"));
    invoke(&a, &["add", "tools", "--path", "../b"], false);
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    let cycle = invoke(
        &b,
        &["add", "reverse", "--path", "../a", "--format=json"],
        false,
    );
    let json: serde_json::Value = serde_json::from_slice(&cycle.stderr).unwrap();
    assert_eq!(json["code"], "SHK-I004");
    assert!(json["message"].as_str().unwrap().contains("cyclic"));
    fs::rename(b, root.join("moved")).unwrap();
    invoke(&a, &["remove", "tools"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    invoke(&a, &["remove", "tools"], false);
}

#[test]
fn packages_scope_transitive_imports_and_deduplicate_shared_types() {
    let temp = Temp::new("diamond");
    let root = &temp.0;
    invoke(root, &["new", "app"], true);
    let app = root.join("app");
    invoke(root, &["new", "common", "--lib"], true);
    fs::write(
        root.join("common/src/lib.shiki"),
        "pub struct N { pub n: Int }\n@test fn once() { assert true }",
    )
    .unwrap();
    for (name, x) in [("left", 21), ("right", 2)] {
        invoke(root, &["new", name, "--lib"], true);
        let branch = root.join(name);
        invoke(&branch, &["add", "shared", "--path", "../common"], true);
        fs::write(
            branch.join("src/helper.shiki"),
            format!("module helper\npub fn value() -> Int {{ {x} }}"),
        )
        .unwrap();
        fs::write(branch.join("src/lib.shiki"),"module lib\nimport helper\nimport shared\npub fn make() -> shared.N { shared.N { n: helper.value() } }").unwrap();
        invoke(&app, &["add", name, "--path", &format!("../{name}")], true);
    }
    fs::write(app.join("src/main.shiki"),"import left\nimport right as r\nimport right.helper as h\nfn main() effects { Console } { let ns = [left.make(), r.make()]; println(ns[0].n * h.value()) }").unwrap();
    invoke(&app, &["check"], true);
    assert_eq!(invoke(&app, &["run"], true).stdout, b"42\n");
    // Dependencies test themselves (#1134).
    assert_eq!(
        invoke(&app, &["test"], true).stderr,
        b"no tests found; mark a function with @test\n"
    );
    assert_eq!(
        invoke(root, &["test", "common"], true).stderr,
        b"1 test(s) passed\n"
    );
    let path = root.join("right/src/helper.shiki");
    fs::write(&path, "pub fn value() -> Int { false }").unwrap();
    let output = invoke(&app, &["check", "--format=json"], false);
    let json: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(json["code"], "SHK-T001");
    assert_eq!(
        json["span"]["file"],
        path.canonicalize().unwrap().to_str().unwrap()
    );
}

#[test]
fn invalid_manifest_and_remote_dependencies_are_rejected() {
    let temp = Temp::new("bad");
    let dir = &temp.0;
    for text in [
        "[package",
        "[package]\nname='bad'",
        "[package]\nname='bad'\nversion='1.0'",
        "[package]\nname='bad'\nversion='1.0.0'\n[dependencies]\nremote='1.2.3'",
    ] {
        fs::write(dir.join("shiki.toml"), text).unwrap();
        let result = invoke(dir, &["check", "--format", "json"], false);
        let json: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
        assert_eq!(json["code"], "SHK-I004");
        assert!(
            json["span"]["file"]
                .as_str()
                .unwrap()
                .ends_with("shiki.toml")
        );
    }
}

#[test]
fn add_and_remove_refresh_an_existing_lock() {
    let temp = Temp::new("relock");
    let root = &temp.0;
    invoke(root, &["new", "app"], true);
    for name in ["lib", "other"] {
        invoke(root, &["new", name, "--lib"], true);
    }
    let app = root.join("app");
    invoke(&app, &["lock"], true);
    let lock = app.join("shiki.lock");
    let before = fs::read_to_string(&lock).unwrap();
    invoke(&app, &["add", "plib", "--path", "../lib"], true);
    let added = fs::read_to_string(&lock).unwrap();
    assert_ne!(added, before);
    assert!(added.contains("\"name\": \"lib\""), "{added}");
    fs::write(
        app.join("src/main.shiki"),
        "import plib\nfn main() effects { Console } { println(plib.double(2)) }",
    )
    .unwrap();
    assert_eq!(invoke(&app, &["run"], true).stdout, b"4\n");
    invoke(&app, &["run", "--locked"], true);
    invoke(&app, &["add", "o", "--path", "../other"], true);
    invoke(&app, &["remove", "o"], true);
    assert_eq!(fs::read_to_string(&lock).unwrap(), added);
    invoke(&app, &["run", "--locked"], true);

    // Editing a path dependency's sources makes the lock stale: --locked
    // still fails, while a plain command refreshes the lock.
    let lib = root.join("lib/src/lib.shiki");
    let source = fs::read_to_string(&lib).unwrap();
    fs::write(
        &lib,
        format!("{source}\npub fn triple(n: Int) -> Int {{ n * 3 }}\n"),
    )
    .unwrap();
    let out = invoke(&app, &["run", "--locked"], false);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("run shiki lock"),
        "{out:?}"
    );
    let out = invoke(&app, &["run"], true);
    assert_eq!(out.stdout, b"4\n");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("note: refreshed"),
        "{out:?}"
    );
    invoke(&app, &["run", "--locked"], true);
}

#[test]
fn adding_a_version_requirement_needs_a_registry() {
    let temp = Temp::new("noregistry");
    let root = &temp.0;
    invoke(root, &["new", "app"], true);
    let app = root.join("app");
    let manifest = fs::read_to_string(app.join("shiki.toml")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["add", "num", "--version", "^0.1"])
        .env_remove("SHIKI_REGISTRY")
        .current_dir(&app)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no registry configured"),
        "{out:?}"
    );
    fs::create_dir(root.join("store")).unwrap();
    let out = invoke(
        &app,
        &["add", "num", "--version", "^0.1", "--registry", "../store"],
        false,
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("registry has no package 'num'"),
        "{out:?}"
    );
    assert_eq!(
        fs::read_to_string(app.join("shiki.toml")).unwrap(),
        manifest
    );
}

#[test]
fn new_templates_are_formatted_lint_clean_and_announced() {
    let temp = Temp::new("templates");
    let root = &temp.0;
    // Flags may come before the directory; missing parents are created.
    let out = invoke(root, &["new", "--lib", "fl"], true);
    assert_eq!(out.stdout, b"created library package 'fl' at fl/\n");
    let out = invoke(root, &["new", "nested/dirs/app"], true);
    assert_eq!(
        out.stdout,
        b"created application package 'app' at nested/dirs/app/\n"
    );
    for dir in ["fl", "nested/dirs/app"] {
        invoke(root, &["fmt", "--check", dir], true);
        let lint = invoke(root, &["lint", dir], true);
        assert!(lint.stderr.is_empty() && lint.stdout.is_empty(), "{lint:?}");
    }
    let out = invoke(root, &["new", "123"], false);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("invalid package name '123'"),
        "{out:?}"
    );
    let spaced = root.join("My Dir");
    fs::create_dir(&spaced).unwrap();
    let out = invoke(root, &["init", "My Dir"], false);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("pass --name NAME"),
        "{out:?}"
    );
    let out = invoke(root, &["init", "My Dir", "--name", "my_dir"], true);
    assert_eq!(
        out.stdout,
        b"initialized application package 'my_dir' in My Dir/\n"
    );
    assert!(
        fs::read_to_string(spaced.join("shiki.toml"))
            .unwrap()
            .contains("name = \"my_dir\"")
    );
}

#[test]
fn diagnostics_spell_dependencies_with_their_alias() {
    let temp = Temp::new("aliases");
    let root = &temp.0;
    invoke(root, &["new", "app"], true);
    invoke(root, &["new", "lib", "--lib"], true);
    fs::write(
        root.join("lib/src/lib.shiki"),
        "fn priv_fn() -> Int { 1 }\npub fn x() -> Int { 2 }\n",
    )
    .unwrap();
    fs::write(root.join("lib/src/math.shiki"), "pub fn m() -> Int { 3 }\n").unwrap();
    let app = root.join("app");
    invoke(&app, &["add", "plib", "--path", "../lib"], true);
    for (call, message) in [
        (
            "plib.priv_fn()",
            "error[SHK-N004]: 'plib.priv_fn' is private",
        ),
        ("plib.nope()", "error[SHK-N001]: unknown value 'plib.nope'"),
        (
            "plib.x(1)",
            "error[SHK-T002]: 'plib.x' expects 0 argument(s), found 1",
        ),
        ("math.zz()", "error[SHK-N001]: unknown value 'plib.math.zz'"),
    ] {
        fs::write(
            app.join("src/main.shiki"),
            format!("import plib\nimport plib.math\nfn main() effects {{ Console }} {{ println({call}) }}\n"),
        )
        .unwrap();
        for args in [&["check"][..], &["check", "--all"]] {
            let out = invoke(&app, args, false);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(stderr.trim_end().ends_with(message), "{call}: {stderr}");
            assert!(!stderr.contains('#'), "{call}: {stderr}");
        }
    }
}

#[test]
fn a_package_file_run_alone_points_at_its_package() {
    let tmp = Temp::new("loose-file");
    let root = &tmp.0;
    invoke(root, &["new", "myapp"], true);
    invoke(root, &["new", "mylib", "--lib"], true);
    invoke(
        &root.join("myapp"),
        &["add", "mylib", "--path", "../mylib"],
        true,
    );
    fs::write(
        root.join("myapp/src/main.shiki"),
        "import mylib\n\nfn main() effects { Console } {\n  println(mylib.double(2))\n}\n",
    )
    .unwrap();
    assert_eq!(invoke(root, &["run", "myapp"], true).stdout, b"4\n");
    // #281: running a file inside a package's src/ auto-detects the parent shiki.toml.
    assert_eq!(
        invoke(root, &["run", "myapp/src/main.shiki"], true).stdout,
        b"4\n"
    );
    // Also works when invoked from inside the package directory.
    assert_eq!(
        invoke(&root.join("myapp"), &["run", "src/main.shiki"], true).stdout,
        b"4\n"
    );
    // A file outside any package keeps the plain import error.
    fs::write(root.join("loose.shiki"), "import nothing\n\nfn main() {}\n").unwrap();
    let plain = invoke(root, &["check", "loose.shiki"], false);
    assert!(!String::from_utf8_lossy(&plain.stderr).contains("belongs to"));
}

#[test]
fn check_and_test_cover_modules_the_entry_does_not_import() {
    let temp = Temp::new("unreached");
    let root = &temp.0;
    invoke(root, &["new", "lib-demo", "--lib"], true);
    let package = root.join("lib-demo");
    let other = package.join("src/util/other.shiki");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, "fn broken() -> Int { \"no\" }\n").unwrap();
    let stderr = invoke(&package, &["check"], false).stderr;
    let stderr = String::from_utf8_lossy(&stderr);
    assert!(
        stderr.contains("other.shiki:1:20: error[SHK-T001]"),
        "{stderr}"
    );
    fs::write(
        &other,
        "fn one() -> Int { 1 }\n\n@test fn counts() {\n  assert one() == 2\n}\n",
    )
    .unwrap();
    invoke(&package, &["check"], true);
    let stderr = invoke(&package, &["test"], false).stderr;
    let stderr = String::from_utf8_lossy(&stderr);
    assert!(
        stderr.contains("1 test(s) passed, 1 failed: util.other.counts"),
        "{stderr}"
    );
    // A run still loads only what the entry imports.
    invoke(root, &["new", "app"], true);
    fs::write(
        root.join("app/src/extra.shiki"),
        "fn broken() -> Int { \"no\" }\n",
    )
    .unwrap();
    invoke(root, &["run", "app"], true);
}

#[test]
fn a_missing_import_names_the_file_it_looked_for() {
    let temp = Temp::new("missing-import");
    let root = &temp.0;
    invoke(root, &["new", "app"], true);
    let app = root.join("app");
    fs::write(app.join("src/main.shiki"), "import pkg.geo\nfn main() {}\n").unwrap();
    let stderr = invoke(&app, &["check"], false).stderr;
    let stderr = String::from_utf8_lossy(&stderr);
    let looked = app.join("src/pkg/geo.shiki");
    assert!(
        stderr.contains(&format!(
            "error[SHK-I002]: cannot import 'pkg.geo': no module file; looked for {}, and 'pkg' is not a dependency in shiki.toml",
            looked.display()
        )),
        "{stderr}"
    );
}

#[test]
fn package_builds_write_to_target_and_typescript_uses_package_names() {
    let temp = Temp::new("target-dir");
    let root = &temp.0;
    invoke(root, &["new", "geo-lib", "--lib"], true);
    let lib = root.join("geo-lib");
    assert_eq!(
        fs::read_to_string(lib.join(".gitignore")).unwrap(),
        "/target/\n"
    );
    fs::write(
        lib.join("src/lib.shiki"),
        "/// Adds two numbers.\npub fn add(left: Int, right: Int) -> Int { left + right }\npub fn neg(default: Int) -> Int { 0 - default }\npub fn sub(default: Int, arg0: Int) -> Int { default - arg0 }\n",
    )
    .unwrap();
    let out = invoke(&lib, &["build", "--target", "js"], true);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        lib.join("target/lib.js").display().to_string()
    );
    assert!(lib.join("target/lib.js.map").is_file());
    assert!(!lib.join("src/lib.js").exists());
    invoke(
        &lib,
        &[
            "build",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "pkg",
        ],
        true,
    );
    let types = fs::read_to_string(lib.join("pkg/index.d.ts")).unwrap();
    assert!(
        types.contains("/**\n * Adds two numbers.\n */\ndeclare function $api0(left: bigint | number, right: bigint | number): bigint;"),
        "{types}"
    );
    // A name TypeScript reserves falls back to its position.
    assert!(
        types.contains("declare function $api1(arg0: bigint | number): bigint;"),
        "{types}"
    );
    // ... unless another parameter already has that name.
    assert!(
        types.contains(
            "declare function $api2(arg0_: bigint | number, arg0: bigint | number): bigint;"
        ),
        "{types}"
    );
    let manifest = fs::read_to_string(lib.join("pkg/package.json")).unwrap();
    assert!(manifest.contains("\"name\": \"geo-lib\""), "{manifest}");
    // An explicit -o is used as given.
    invoke(&lib, &["build", "--target", "js", "-o", "out.js"], true);
    assert!(lib.join("out.js").is_file());
}

#[test]
fn package_tests_directory_imports_the_package_itself() {
    let temp = Temp::new("integration");
    let root = &temp.0;
    invoke(root, &["new", "geo-lib", "--lib"], true);
    let lib = root.join("geo-lib");
    fs::create_dir_all(lib.join("tests/more")).unwrap();
    fs::write(
        lib.join("tests/integ.shiki"),
        "import geo_lib\n\n@test fn doubles_twice() {\n  assert geo_lib.double(geo_lib.double(1)) == 4\n}\n",
    )
    .unwrap();
    fs::write(
        lib.join("tests/more/deep.shiki"),
        "import geo_lib as g\n\n@describe(\"group\") {\n  @test fn fails() {\n    assert g.double(1) == 3\n  }\n}\n",
    )
    .unwrap();
    let stderr = invoke(&lib, &["test"], false).stderr;
    let stderr = String::from_utf8_lossy(&stderr);
    // The library's own test runs once, next to both integration tests.
    assert!(
        stderr.ends_with("2 test(s) passed, 1 failed: tests.more.deep.group/fails\n"),
        "{stderr}"
    );
    invoke(&lib, &["check"], true);
    fs::write(
        lib.join("tests/more/deep.shiki"),
        "fn bad() -> Int { \"x\" }\n",
    )
    .unwrap();
    let stderr = invoke(&lib, &["check"], false).stderr;
    assert!(
        String::from_utf8_lossy(&stderr).contains("deep.shiki:1:17: error[SHK-T001]"),
        "{stderr:?}"
    );
}

/// `money_lib` with a test, and `ledger_cli` that depends on it, with a
/// module `report` and an integration test. Both belong to one workspace.
fn ledger(id: &str) -> Temp {
    let temp = Temp::new(id);
    let root = &temp.0;
    for (path, text) in [
        (
            "shiki.toml",
            "[workspace]\nmembers = [\"money_lib\", \"ledger_cli\"]\n",
        ),
        (
            "money_lib/shiki.toml",
            "[package]\nname = \"money_lib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        ),
        (
            "money_lib/src/lib.shiki",
            "pub fn add(a: Int, b: Int) -> Int {\n  a + b\n}\n\n@test\nfn dep_adds() {\n  assert add(1, 2) == 3\n}\n",
        ),
        (
            "ledger_cli/shiki.toml",
            "[package]\nname = \"ledger_cli\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nmoney_lib = { path = \"../money_lib\" }\n",
        ),
        (
            "ledger_cli/src/main.shiki",
            "import money_lib\nimport report\n\nfn main() effects { Console } {\n  println(report.line(money_lib.add(40, 2)))\n}\n\n@test\nfn own_unit() {\n  assert money_lib.add(1, 1) == 2\n}\n",
        ),
        (
            "ledger_cli/src/report.shiki",
            "pub fn line(n: Int) -> String {\n  \"total \" + n.to_string()\n}\n",
        ),
        (
            "ledger_cli/tests/integration.shiki",
            "import ledger_cli.report\n\n@test\nfn own_integration() {\n  assert report.line(1) == \"total 1\"\n}\n",
        ),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    temp
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn tests_of_dependencies_run_only_in_their_own_package() {
    let temp = ledger("dep-tests");
    let root = &temp.0;
    let app = root.join("ledger_cli");
    for args in [
        &["test"][..],
        &["test", "--target", "jit"],
        &["test", "-p", "ledger_cli"],
    ] {
        let out = invoke(&app, args, true);
        let text = stderr(&out);
        assert!(text.contains("2 test(s) passed"), "{args:?}: {text}");
    }
    let list = invoke(&app, &["test", "--list"], true);
    let list = String::from_utf8_lossy(&list.stdout) + String::from_utf8_lossy(&list.stderr);
    assert!(list.contains("own_unit"), "{list}");
    assert!(list.contains("own_integration"), "{list}");
    assert!(!list.contains("dep_adds"), "{list}");
    // Every member still runs its own tests once.
    let all = invoke(root, &["test", "--workspace", "--format=json"], true);
    let all: serde_json::Value = serde_json::from_slice(&all.stdout).unwrap();
    let passed: Vec<_> = all["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["tests"]["passed"].as_u64().unwrap())
        .collect();
    assert_eq!(passed, [1, 2], "{all}");
}

#[test]
fn updating_snapshots_keeps_those_of_a_dependency() {
    let temp = ledger("dep-snapshots");
    let app = temp.0.join("ledger_cli");
    let lib = temp.0.join("money_lib");
    let snapshot = "@test(snapshot)\nfn view() -> String {\n  \"seen\"\n}\n";
    for file in [lib.join("src/lib.shiki"), app.join("src/report.shiki")] {
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, format!("{text}\n{snapshot}")).unwrap();
    }
    let files = |dir: &Path| {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if !path
                    .extension()
                    .is_some_and(|e| e == "shiki" || e == "toml")
                {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = vec![];
        walk(&dir.join("src"), &mut out);
        out.sort();
        out
    };
    invoke(&lib, &["test", "-u"], true);
    let recorded = files(&lib);
    assert!(!recorded.is_empty());
    invoke(&app, &["test", "-u"], true);
    assert_eq!(files(&lib), recorded);
    assert!(!files(&app).is_empty());
    invoke(&lib, &["test"], true);
}

#[test]
fn lint_covers_the_tests_directory() {
    let temp = ledger("lint-tests");
    let app = temp.0.join("ledger_cli");
    for args in [
        &["lint"][..],
        &["lint", "tests"],
        &["lint", "tests/integration.shiki"],
        &["lint", "-p", "ledger_cli"],
    ] {
        invoke(&app, args, true);
    }
    let test = app.join("tests/integration.shiki");
    let text = fs::read_to_string(&test).unwrap();
    fs::write(
        &test,
        text.replace("  assert", "  let unused = 1\n  assert"),
    )
    .unwrap();
    for args in [&["lint"][..], &["lint", "tests/integration.shiki"]] {
        let text = stderr(&invoke(&app, args, false));
        assert!(text.contains("integration.shiki:5:7: "), "{args:?}: {text}");
        assert!(text.contains("SHK-W003"), "{args:?}: {text}");
    }
}

#[test]
fn a_wrong_module_name_is_reported_at_its_declaration() {
    let temp = ledger("wrong-module");
    let root = &temp.0;
    let lib = root.join("money_lib/src/lib.shiki");
    let text = fs::read_to_string(&lib).unwrap();
    fs::write(&lib, format!("module money_lib\n\n{text}")).unwrap();
    // With tests/, `check` and `test` import the library's own entry.
    fs::create_dir(root.join("money_lib/tests")).unwrap();
    fs::write(
        root.join("money_lib/tests/t.shiki"),
        "import money_lib\n\n@test\nfn adds() {\n  assert money_lib.add(1, 1) == 2\n}\n",
    )
    .unwrap();
    for (dir, args) in [
        ("money_lib", &["test"][..]),
        ("money_lib", &["check"]),
        ("ledger_cli", &["test"]),
        ("ledger_cli", &["check"]),
        ("ledger_cli", &["run"]),
        ("ledger_cli", &["lint"]),
    ] {
        let text = stderr(&invoke(&root.join(dir), args, false));
        assert!(
            text.contains("lib.shiki:1:8: error[SHK-I002]: module name does not match 'lib'"),
            "{dir} {args:?}: {text}"
        );
        assert!(!text.starts_with(".:"), "{dir} {args:?}: {text}");
    }
    let json = invoke(&root.join("ledger_cli"), &["check", "--format=json"], false);
    let json: serde_json::Value = serde_json::from_slice(&json.stderr).unwrap();
    let file = json["span"]["file"].as_str().unwrap();
    assert!(file.ends_with("lib.shiki"), "{json}");
    assert_eq!(json["span"]["startByte"], 7, "{json}");
}

#[test]
fn a_wrong_module_name_is_found_in_a_file_that_nothing_imports() {
    let temp = Temp::new("wrong-unimported");
    for (name, file, declared, text) in [
        (
            "app",
            "src/lib.shiki",
            "wrong_lib",
            "// 日本語コメント\nmodule wrong_lib\npub fn x() -> Int { 1 }\n",
        ),
        (
            "deep",
            "src/a/b.shiki",
            "a.c",
            "// 日本語\nmodule a.c\npub fn x() -> Int { 1 }\n",
        ),
        (
            "checked",
            "tests/t.shiki",
            "wrong_test",
            "// 日本語\nmodule wrong_test\n@test\nfn t() { assert true }\n",
        ),
    ] {
        let root = temp.0.join(name);
        let path = root.join(file);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            root.join("shiki.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n"),
        )
        .unwrap();
        fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
        fs::write(&path, text).unwrap();
        let start = text.find(declared).unwrap();
        for command in ["check", "test"] {
            let shown = stderr(&invoke(&root, &[command], false));
            let place = format!(
                "{}:2:8: error[SHK-I002]: module name does not match",
                path.display()
            );
            assert!(shown.contains(&place), "{name} {command}: {shown}");
            let json = invoke(&root, &[command, "--format=json"], false);
            let json: serde_json::Value = serde_json::from_slice(&json.stderr).unwrap();
            assert_eq!(json["code"], "SHK-I002", "{json}");
            assert_eq!(
                (&json["line"], &json["column"]),
                (&2.into(), &8.into()),
                "{json}"
            );
            assert_eq!(json["span"]["file"], path.display().to_string(), "{json}");
            assert_eq!(json["span"]["startByte"], start, "{json}");
            assert_eq!(json["span"]["endByte"], start + declared.len(), "{json}");
        }
    }
}

#[test]
fn an_import_of_an_own_module_in_tests_names_the_package_path() {
    let temp = ledger("own-module");
    let app = temp.0.join("ledger_cli");
    let test = app.join("tests/integration.shiki");
    let text = fs::read_to_string(&test).unwrap();
    fs::write(
        &test,
        text.replace("import ledger_cli.report", "import report"),
    )
    .unwrap();
    let text = stderr(&invoke(&app, &["test"], false));
    assert!(text.contains("error[SHK-I002]"), "{text}");
    assert!(text.contains("`import ledger_cli.report`"), "{text}");
}

#[test]
fn run_selects_one_workspace_member() {
    let temp = ledger("run-member");
    let root = &temp.0;
    let app = root.join("ledger_cli");
    for (dir, args) in [
        (root, &["run", "-p", "ledger_cli"][..]),
        (root, &["run", "--package=ledger_cli"]),
        (root, &["run", "--package", "ledger_cli"]),
        (&root.join("money_lib"), &["run", "-p", "ledger_cli"]),
        (&app, &["run", "."]),
    ] {
        let out = invoke(dir, args, true);
        assert_eq!(out.stdout, b"total 42\n", "{args:?}");
    }
    for args in [
        &["run", "-p", "missing"][..],
        &["run", "-p", "ledger_cli", "-p", "money_lib"],
        &["run", "-p", "ledger_cli", "-p", "ledger_cli"],
        &["run", "-p", "ledger_cli,ledger_cli"],
        &["run", "-p", "ledger_cli", "ledger_cli/src/main.shiki"],
        &["run", "-p"],
        &["run", "--workspace"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
    }
}
