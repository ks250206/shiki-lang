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
    assert_eq!(invoke(&app, &["test"], true).stderr, b"1 test(s) passed\n");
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
