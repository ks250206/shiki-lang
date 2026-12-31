use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::tempdir;
fn cli(dir: &Path, args: &[&str], status: i32) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(status), "{args:?} {out:?}");
    out
}
fn value(out: Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}
const PROGRAM: &str = "/// Increase by one.\nfn add(x: Int) -> Int\n  requires x < Int.MAX\n  ensures result > x\n{\n  x + 1\n}\n\nfn main() effects { Console } {\n  let n = 41\n  println(add(n))\n}\n";

#[test]
fn lint_keeps_reasons_and_applies_fixes() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    // pub: a private function that nothing calls is SHK-W006 (ADR 0132).
    fs::write(d.join("a.shiki"), "pub fn f(x:Int,y:Int)->Int{x}").unwrap();
    let args = ["lint", "a.shiki", "--format=json"];
    let warnings = value(cli(d, &args, 1));
    assert_eq!(warnings["diagnostics"][0]["message"], "unused parameter y");
    assert_eq!(warnings["diagnostics"][1]["code"], "SHK-W002");
    // #405: --fix applies both Finding.fix (SHK-W001) and formatting (SHK-W002).
    let fixed = value(cli(d, &["lint", "a.shiki", "--fix", "--format=json"], 0));
    assert_eq!(fixed["diagnostics"].as_array().unwrap().len(), 0);
    let src = fs::read_to_string(d.join("a.shiki")).unwrap();
    assert!(src.contains("_y: Int"), "{src}");
    let unfixed = "pub fn f(x: Int, y: Int) -> Int {\n  x\n}\n";
    fs::write(
        d.join("a.shiki"),
        format!("// shiki-allow SHK-W001 needed for ABI\n{unfixed}"),
    )
    .unwrap();
    let res = value(cli(d, &args, 0));
    assert_eq!(res["suppressed"][0]["reason"], "needed for ABI");
    fs::write(
        d.join("a.shiki"),
        format!("// shiki-allow SHK-W001\n{unfixed}"),
    )
    .unwrap();
    cli(d, &args, 1);
    fs::write(d.join("a.shiki"), "fn bad()->Int{true}").unwrap();
    cli(d, &["lint", "a.shiki", "--fix"], 1);
    assert_eq!(
        fs::read_to_string(d.join("a.shiki")).unwrap(),
        "fn bad()->Int{true}"
    );
}

#[test]
fn api_documents_checked_contracts_without_claiming_solver_success() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("a.shiki"),
        format!(
            "{}\npub fn shout() effects {{ Console }} {{ println(1) }}\n",
            PROGRAM.replace("fn add", "pub fn add")
        ),
    )
    .unwrap();
    let res = value(cli(dir.path(), &["doc", "a.shiki", "--format", "json"], 0));
    let f = &res["functions"][0];
    assert_eq!(f["documentation"], "Increase by one.");
    assert_eq!(f["status"], "typed");
    assert_eq!(f["requires"][0], "x < Int.MAX");
    assert_eq!(f["ensures"][0], "result > x");
    // main is not pub, so it is not part of the API.
    assert_eq!(res["functions"].as_array().unwrap().len(), 2, "{res}");
    assert_eq!(res["functions"][1]["effects"][0], "Console");
    let md = cli(dir.path(), &["doc", "a.shiki"], 0);
    assert!(String::from_utf8(md.stdout).unwrap().contains("## `add`"));
}

#[test]
fn doc_covers_public_types_constants_and_every_package_module() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    cli(d, &["new", "geo", "--lib"], 0);
    fs::write(
        d.join("geo/src/lib.shiki"),
        "/// A point.\npub struct Point { x: Int, y: Int }\nstruct Hidden { a: Int }\npub enum Color { Red, Green }\npub trait Area {\n  fn area(self: Self) -> Int\n}\nimpl Area for Point {\n  fn area(self: Self) -> Int { self.x * self.y }\n}\n/// The limit.\npub const LIMIT: Int = 10\nconst SECRET: Int = 1\nfn private() -> Int { SECRET }\npub fn origin() -> Point { Point { x: 0, y: private() } }\n",
    )
    .unwrap();
    fs::write(
        d.join("geo/src/shapes.shiki"),
        "pub fn square(n: Int) -> Int { n * n }\nfn hidden() {}\n",
    )
    .unwrap();
    let res = value(cli(d, &["doc", "geo", "--format", "json"], 0));
    let names = |key: &str| -> Vec<String> {
        res[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["qualifiedName"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        names("types"),
        ["lib.Point", "lib.Color", "lib.Area"],
        "{res}"
    );
    assert_eq!(names("constants"), ["lib.LIMIT"], "{res}");
    assert_eq!(
        names("functions"),
        ["lib.origin", "lib.Point.area", "shapes.square"],
        "{res}"
    );
    assert_eq!(res["types"][0]["documentation"], "A point.");
    // Fields are private by default, so their names stay out of the API
    // (ADR 0133).
    assert_eq!(
        res["types"][0]["signature"],
        "pub struct Point { /* private fields */ }"
    );
    assert_eq!(
        res["constants"][0]["signature"],
        "pub const LIMIT: Int = 10"
    );
    let md = String::from_utf8(cli(d, &["doc", "geo"], 0).stdout).unwrap();
    assert!(
        md.contains("# Module `shapes`") && md.contains("## `shapes.square`"),
        "{md}"
    );
    assert!(
        !md.contains("Hidden") && !md.contains("SECRET") && !md.contains("hidden"),
        "{md}"
    );
}

#[test]
fn doc_web_exposes_only_public_accept_paths() {
    let dir = tempdir().unwrap();
    let doc = value(cli(dir.path(), &["doc", "std.web", "--format=json"], 0));
    let mut names: Vec<_> = doc["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["name"].as_str())
        .filter(|name| name.starts_with("accept"))
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["accept", "accept_stream"]);
}

#[test]
fn doc_hides_bundled_plot_export_internals_only() {
    let dir = tempdir().unwrap();
    let path = "std.plot.export.regular";
    let out = cli(dir.path(), &["doc", path, "--format=json"], 1);
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["code"], "SHK-I001");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("private module")
    );
    cli(dir.path(), &["doc", "std.plot.export"], 0);
    fs::write(dir.path().join(path), "pub fn local() {}").unwrap();
    let doc = value(cli(dir.path(), &["doc", path, "--format=json"], 0));
    assert_eq!(doc["functions"][0]["name"], "local");
}

/// A file with both `module` and `import` keeps every pub item: linking
/// prefixes its names (`@::add`, `geo::shapes::Rect`), which is not the
/// `@` of a hidden payload or an associated function (#249).
#[test]
fn doc_keeps_pub_items_of_modules_with_imports() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("probe.shiki"),
        "module probe\nimport std.time\npub fn add(a: Int, b: Int) -> Int { a + b }\npub struct Pair { pub a: Int, pub b: Int }\npub enum Shape { Rect { w: Int, h: Int }, Dot }\npub const LIMIT: Int = 3\nimpl Pair {\n  pub fn new(a: Int, b: Int) -> Pair { Pair { a: a, b: b } }\n  pub fn sum(self: Pair) -> Int { self.a + self.b }\n}\n",
    )
    .unwrap();
    let res = value(cli(d, &["doc", "probe.shiki", "--format", "json"], 0));
    let names = |res: &Value, key: &str| -> Vec<String> {
        res[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        names(&res, "functions"),
        ["add", "Pair.new", "Pair.sum"],
        "{res}"
    );
    assert_eq!(
        names(&res, "types"),
        ["Pair", "Shape", "Shape.Rect"],
        "{res}"
    );
    assert_eq!(names(&res, "constants"), ["LIMIT"], "{res}");

    // A package of several modules that import each other and std.
    cli(d, &["new", "geo", "--lib"], 0);
    fs::create_dir_all(d.join("geo/src/shapes")).unwrap();
    fs::write(
        d.join("geo/src/lib.shiki"),
        "import shapes.core\npub fn unit() -> core.Rect { core.Rect { w: 1, h: 1 } }\n",
    )
    .unwrap();
    fs::write(
        d.join("geo/src/shapes/core.shiki"),
        "module shapes.core\nimport std.text\n/// A rectangle.\npub struct Rect { pub w: Int, pub h: Int }\npub fn area(r: Rect) -> Int { r.w * r.h }\nimpl Rect {\n  pub fn label(self: Rect) -> String { text.to_snake_case(\"RectShape\") }\n}\n",
    )
    .unwrap();
    fs::write(
        d.join("geo/src/util.shiki"),
        "module util\nimport shapes.core\npub fn twice(r: core.Rect) -> Int { core.area(r) * 2 }\nfn hidden() -> Int { 1 }\n",
    )
    .unwrap();
    let res = value(cli(d, &["doc", "geo", "--format", "json"], 0));
    let names = |res: &Value, key: &str| -> Vec<String> {
        res[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["qualifiedName"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        names(&res, "functions"),
        [
            "lib.unit",
            "shapes.core.area",
            "shapes.core.Rect.label",
            "util.twice"
        ],
        "{res}"
    );
    assert_eq!(names(&res, "types"), ["shapes.core.Rect"], "{res}");
    assert_eq!(res["types"][0]["documentation"], "A rectangle.");
}

/// A second module changes no row of the JSON (#1177).
#[test]
fn doc_json_rows_do_not_depend_on_the_number_of_modules() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let source = "/// An element.\npub fn el() -> Int { 1 }\npub struct Point { pub x: Int }\nimpl Point { pub fn area(self: Self) -> Int { self.x } }\npub enum Shape { Rect { w: Int }, Dot }\npub const LIMIT: Int = 3\n";
    cli(d, &["new", "geo", "--lib"], 0);
    fs::write(d.join("geo/src/lib.shiki"), source).unwrap();
    let doc = |target: &str| value(cli(d, &["doc", target, "--format", "json"], 0));
    let single = doc("geo");
    assert_eq!(single["schemaVersion"], 2);
    let rows = |res: &Value, key: &str, field: &str| -> Vec<String> {
        let list = res[key].as_array().unwrap();
        list.iter()
            .map(|row| row[field].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(rows(&single, "functions", "name"), ["el", "Point.area"]);
    assert_eq!(rows(&single, "functions", "module"), ["lib", "lib"]);
    assert_eq!(
        rows(&single, "functions", "qualifiedName"),
        ["lib.el", "lib.Point.area"]
    );
    assert_eq!(
        rows(&single, "types", "qualifiedName"),
        ["lib.Point", "lib.Shape", "lib.Shape.Rect"]
    );
    assert_eq!(rows(&single, "constants", "qualifiedName"), ["lib.LIMIT"]);

    fs::create_dir_all(d.join("geo/src/shapes")).unwrap();
    fs::write(
        d.join("geo/src/shapes/core.shiki"),
        "pub import lib.{Point}\npub fn el() -> Int { 2 }\n",
    )
    .unwrap();
    let several = doc("geo");
    for key in ["functions", "types", "constants"] {
        let of_lib: Vec<_> = several[key]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["module"] == "lib")
            .cloned()
            .collect();
        assert_eq!(Value::from(of_lib), single[key], "{key}");
    }
    assert_eq!(
        rows(&several, "functions", "qualifiedName"),
        ["lib.el", "lib.Point.area", "shapes.core.el"]
    );
    assert_eq!(rows(&several, "functions", "name")[2], "el");
    let reexport = &several["reexports"][0];
    assert_eq!(reexport["name"], "Point");
    assert_eq!(reexport["module"], "shapes.core");
    assert_eq!(reexport["qualifiedName"], "shapes.core.Point");
    assert_eq!(reexport["declaredIn"], "lib");

    // One file of the package gives the rows that the package has for it.
    let file = doc("geo/src/shapes/core.shiki");
    assert_eq!(file["functions"][0], several["functions"][2]);
    assert_eq!(file["reexports"], several["reexports"]);
    // Outside a package, and for a standard module.
    fs::write(d.join("alone.shiki"), "pub fn el() -> Int { 1 }\n").unwrap();
    assert_eq!(
        doc("alone.shiki")["functions"][0]["qualifiedName"],
        "alone.el"
    );
    let web = doc("std.web");
    assert!(
        rows(&web, "functions", "module")
            .iter()
            .all(|m| m == "std.web")
    );
    // The headings of the Markdown still follow the number of modules.
    let markdown = |target: &str| String::from_utf8(cli(d, &["doc", target], 0).stdout).unwrap();
    assert!(markdown("geo").contains("## `lib.el`"));
    assert!(markdown("alone.shiki").contains("## `el`"));
}

#[test]
fn doc_and_lint_cover_reexported_names() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    cli(d, &["new", "geo", "--lib"], 0);
    fs::create_dir_all(d.join("geo/src/shapes")).unwrap();
    fs::write(
        d.join("geo/src/shapes/core.shiki"),
        "/// A point.\npub struct Point { pub x: Int, y: Int }\n/// Twice n.\npub fn double(n: Int) -> Int { n * 2 }\n/// Converts to T.\npub trait Conv[T] {\n  fn conv(self: Self) -> T\n}\n",
    )
    .unwrap();
    fs::write(
        d.join("geo/src/shapes.shiki"),
        "pub import shapes.core.{Point}\n",
    )
    .unwrap();
    // `lib` re-exports `Point` through `shapes`, and `double` and the
    // generic trait `Conv` directly; a re-exported name is not an unused
    // import (ADR 0167).
    fs::write(
        d.join("geo/src/lib.shiki"),
        "pub import shapes.{Point}\npub import shapes.core.{double, Conv}\n",
    )
    .unwrap();
    let res = value(cli(d, &["doc", "geo/src/lib.shiki", "--format", "json"], 0));
    let reexports = res["reexports"].as_array().unwrap();
    // A generic trait that nothing instantiates is documented too.
    assert_eq!(reexports.len(), 3, "{res}");
    assert_eq!(reexports[0]["name"], "Point");
    assert_eq!(reexports[0]["from"], "shapes");
    assert_eq!(reexports[0]["declaredIn"], "shapes.core");
    assert_eq!(reexports[0]["documentation"], "A point.");
    assert_eq!(
        reexports[0]["signature"],
        "pub struct Point { pub x: Int, /* private fields */ }"
    );
    assert_eq!(reexports[1]["signature"], "pub fn double(n: Int) -> Int");
    assert_eq!(reexports[2]["name"], "Conv");
    assert_eq!(reexports[2]["documentation"], "Converts to T.");
    let md = String::from_utf8(cli(d, &["doc", "geo/src/lib.shiki"], 0).stdout).unwrap();
    assert!(
        md.contains("## `double`\n\nRe-exported from `shapes.core`.\n\nTwice n."),
        "{md}"
    );
    let out = cli(d, &["lint", "geo"], 0);
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn lint_reports_unused_imports_and_locals_like_check() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("a.shiki"),
        "import std.math\n\nfn add(a: Int) -> Int {\n  let unused = 3\n  let _ignored = 4\n  let mut never = 4\n  let mut changed = 1\n  changed = changed + never\n  // shiki-allow SHK-W003 kept for the example\n  let kept = 5\n  a + changed\n}\n\nfn main() effects { Console } {\n  println(add(1))\n}\n",
    )
    .unwrap();
    let out = cli(d, &["lint", "a.shiki"], 1);
    assert!(out.stdout.is_empty());
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "a.shiki:1:12: warning[SHK-W005]: unused import std.math\n\
         a.shiki:4:7: warning[SHK-W003]: unused variable unused\n\
         a.shiki:6:11: warning[SHK-W004]: variable never is never reassigned; remove mut\n"
    );
    let res = value(cli(d, &["lint", "a.shiki", "--format=json"], 1));
    assert_eq!(res["suppressed"][0]["reason"], "kept for the example");
    // A plain directory lints every file.
    fs::write(d.join("b.shiki"), "fn f(x: Int) -> Int { 1 }\n").unwrap();
    let out = cli(d, &["lint", "."], 1);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("b.shiki:1:6: warning[SHK-W001]: unused parameter x"),
        "{stderr}"
    );
    assert!(stderr.contains("a.shiki:4:7"), "{stderr}");
}

#[test]
fn benchmark_and_fuzz_bound_work_and_report_reproducible_inputs() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), PROGRAM).unwrap();
    let b = value(cli(
        d,
        &["bench", "a.shiki", "--format=json", "--iterations", "4"],
        0,
    ));
    assert_eq!(b["iterations"], 4);
    assert!(
        b["minNs"].as_u64() <= b["medianNs"].as_u64()
            && b["medianNs"].as_u64() <= b["maxNs"].as_u64()
    );
    let args = [
        "fuzz",
        "a.shiki",
        "--format=json",
        "--seed",
        "0",
        "--iterations",
        "64",
    ];
    let a = value(cli(d, &args, 0));
    assert_eq!(a, value(cli(d, &args, 0)));
    assert_eq!(
        a["accepted"].as_u64().unwrap() + a["rejected"].as_u64().unwrap(),
        64
    );
    for args in [
        ["bench", "--iterations", "0"],
        ["bench", "--suite", "unknown"],
        ["fuzz", "--suite", "arrays"],
        ["fuzz", "--iterations", "10001"],
        ["doc", "--steps", "1"],
        ["debug", "--break", "0"],
    ] {
        cli(d, &args, 2);
    }
    cli(d, &["bench", "--suite", "arrays", "a.shiki"], 2);
    cli(d, &["bench", "a.shiki", "--suite", "arrays"], 2);
    // --explain describes native and WASM code generation, so only a native
    // or WASM build takes it (backends.rs covers the WASM build itself).
    cli(d, &["build", "a.shiki", "--explain"], 2);
    cli(d, &["build", "a.shiki", "--target", "js", "--explain"], 2);
    cli(d, &["run", "a.shiki", "--target", "native", "--explain"], 2);
    fs::write(d.join("a.shiki"), "fn main(){assert false}").unwrap();
    cli(d, &["bench", "a.shiki"], 1);
}

#[test]
fn debug_stops_before_evaluation_and_exposes_the_current_scope() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), PROGRAM).unwrap();
    let stop = value(cli(
        d,
        &["debug", "a.shiki", "--break", "11", "--format=json"],
        0,
    ));
    assert_eq!(stop["locals"]["n"], "41");
    assert_eq!(stop["line"], 11);
    let past = cli(d, &["debug", "a.shiki", "--break", "999"], 1);
    assert!(
        String::from_utf8(past.stderr)
            .unwrap()
            .ends_with("error[SHK-D002]: line 999 is past the end of a.shiki (12 lines)\n")
    );
    // --steps asks for a bounded trace, so reaching it is no error (#1137).
    let limited = cli(d, &["debug", "a.shiki", "--steps", "2", "--format=json"], 0);
    assert_eq!(
        String::from_utf8(limited.stdout).unwrap().lines().count(),
        2
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&limited.stderr).unwrap(),
        serde_json::json!({"event": "stopped", "reason": "steps", "steps": 2})
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(d)
        .args(["debug", "a.shiki", "--interactive"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"step\nquit\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 2);
}

#[test]
fn explain_known_diagnostics_and_update_project_lock() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let help = value(cli(d, &["explain", "SHK-T001", "--format=json"], 0));
    assert!(help["advice"].as_str().unwrap().contains("type"));
    cli(d, &["explain", "SHK-Z999"], 1);
    // The only code that ends in 000 is known, also to the spelling hint.
    let help = value(cli(d, &["explain", "SHK-X000", "--format=json"], 0));
    assert!(
        help["advice"]
            .as_str()
            .unwrap()
            .contains("self-hosted checker")
    );
    let help = value(cli(d, &["explain", "SHK-B009", "--format=json"], 0));
    assert_eq!(help["code"], "SHK-B009");
    assert!(help["advice"].as_str().unwrap().contains("concrete pub fn"));
    let text = cli(d, &["explain", "SHK-B009"], 0);
    assert!(String::from_utf8_lossy(&text.stdout).contains("concrete pub fn"));
    let hint = value(cli(d, &["explain", "SHK-X00", "--format=json"], 1));
    assert!(hint["error"].as_str().unwrap().contains("SHK-X000"));
    cli(d, &["new", "demo"], 0);
    cli(d, &["update", "demo"], 0);
    assert!(d.join("demo/shiki.lock").is_file());
    cli(d, &["check", "demo", "--locked"], 0);
}

#[test]
fn newtype_helpers_are_not_source_functions_and_methods_have_owners() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), "newtype Count = Int\n").unwrap();
    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    assert_eq!(report["functions"], serde_json::json!([]));
    cli(d, &["lint", "a.shiki"], 0);
    fs::write(
        d.join("a.shiki"),
        include_str!("../../../examples/type_system.shiki"),
    )
    .unwrap();
    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    // Sample is not pub, so its methods are not documented.
    assert!(
        !report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "Sample.read"),
        "{report}"
    );
    fs::write(
        d.join("a.shiki"),
        include_str!("../../../examples/type_system.shiki")
            .replace("struct Sample", "pub struct Sample"),
    )
    .unwrap();
    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    assert!(
        report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "Sample.read"),
        "{report}"
    );
}

#[test]
fn doc_and_coverage_exclude_synthesized_default_helpers_and_auto_defaults() {
    // Regression tests for P1-5 (`shiki doc`) and P2-8 (`shiki test --coverage-lcov`).
    let dir = tempdir().unwrap();
    let d = dir.path();
    let src = "pub struct Opts {\n  pub tol: F64 = 1e-8,\n}\npub fn run() -> Opts { Opts { .. } }\n@test fn check_opts() {\n  let o = run()\n  assert o.tol == 1e-8\n}\n";
    fs::write(d.join("a.shiki"), src).unwrap();

    let report = value(cli(d, &["doc", "a.shiki", "--format=json"], 0));
    let names: Vec<&str> = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["name"].as_str())
        .collect();
    assert_eq!(names, vec!["run"], "{report}");
    assert_eq!(report["types"][0]["name"], "Opts", "{report}");

    let lcov_path = d.join("cov.lcov");
    cli(
        d,
        &[
            "test",
            "a.shiki",
            "--coverage-lcov",
            lcov_path.to_str().unwrap(),
        ],
        0,
    );
    let lcov = fs::read_to_string(&lcov_path).unwrap();
    // Line 1 is `pub struct Opts {`: no probe may be emitted for auto-Default on line 1.
    assert!(
        !lcov.lines().any(|line| line.starts_with("DA:1,")),
        "unexpected coverage probe on struct declaration line:\n{lcov}"
    );
}

/// Every diagnostic code that the implementation can emit has advice.
#[test]
fn every_emitted_code_is_explainable() {
    fn scan(dir: &Path, codes: &mut std::collections::BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, codes);
            } else if path
                .extension()
                .is_some_and(|e| ["rs", "in", "mjs", "py", "cs"].iter().any(|x| e == *x))
            {
                let text = fs::read_to_string(&path).unwrap_or_default();
                for (i, _) in text.match_indices("SHK-") {
                    let code = &text.as_bytes()[i + 4..];
                    if code.len() >= 4
                        && code[0].is_ascii_uppercase()
                        && code[1..4].iter().all(u8::is_ascii_digit)
                        && code.get(4).is_none_or(|b| !b.is_ascii_alphanumeric())
                    {
                        codes.insert(text[i..i + 8].to_owned());
                    }
                }
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut codes = std::collections::BTreeSet::new();
    for krate in ["shiki-cli/src", "shiki-interpreter/src", "shiki-syntax/src"] {
        scan(&root.join(krate), &mut codes);
    }
    assert!(codes.len() > 50, "{codes:?}");
    let dir = tempdir().unwrap();
    let missing: Vec<_> = codes
        .iter()
        .filter(|code| {
            !Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir.path())
                .args(["explain", code.as_str()])
                .output()
                .unwrap()
                .status
                .success()
        })
        .collect();
    assert!(missing.is_empty(), "codes without advice: {missing:?}");
}

#[test]
fn lint_reports_pattern_bindings_dead_functions_unreachable_code_and_bad_suppressions() {
    // ADR 0132.
    let dir = tempdir().unwrap();
    let d = dir.path();
    let src = "struct P { x: Int, y: Int }
enum Shape { Circle(Int), Empty }
fn helper() -> Int { 1 }
fn _kept() -> Int { 2 }
fn size(s: Shape) -> Int {
  match s {
    Shape.Circle(r) => 1,
    Shape.Empty => 0,
  }
}
fn first(xs: Array[Int]) -> Int {
  let [a, ..] = xs else { return 0 }
  return 1
  let dead = 2
  dead
}
fn main() effects { Console } {
  let (q, w) = (1, 2)
  let P { x, y } = P { x: 1, y: 2 }
  println(w + y)
  println(size(Shape.Empty) + first([1]))
}
// shiki-allow SHK-W004
// shiki-allow SHK-W999 because
";
    fs::write(d.join("a.shiki"), src).unwrap();
    let report = value(cli(d, &["lint", "a.shiki", "--format", "json"], 1));
    let found: Vec<(i64, String, String)> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["code"] != "SHK-W002")
        .map(|w| {
            (
                w["line"].as_i64().unwrap(),
                w["code"].as_str().unwrap().to_owned(),
                w["message"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let expected = [
        (3, "SHK-W006", "function helper is never used"),
        (7, "SHK-W003", "unused variable r"),
        (12, "SHK-W003", "unused variable a"),
        (14, "SHK-W007", "unreachable code"),
        (18, "SHK-W003", "unused variable q"),
        (19, "SHK-W003", "unused variable x"),
        (
            23,
            "SHK-W008",
            "shiki-allow SHK-W004 needs a reason after the code",
        ),
        (
            24,
            "SHK-W008",
            "shiki-allow names unknown lint code SHK-W999; did you mean 'SHK-W009'?",
        ),
    ];
    let expected: Vec<(i64, String, String)> = expected
        .iter()
        .map(|(l, c, m)| (*l, (*c).to_owned(), (*m).to_owned()))
        .collect();
    assert_eq!(found, expected);
    // Every warning has an end position and byte span like check's JSON.
    let first = &report["diagnostics"][0];
    assert_eq!(first["endColumn"], 10);
    assert_eq!(first["span"]["startByte"], src.find("helper").unwrap());
}

#[test]
fn dead_functions_and_suppressions_follow_adr_0132() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let lint = |src: &str| -> Vec<(i64, String, String)> {
        fs::write(d.join("a.shiki"), src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d)
            .args(["lint", "a.shiki", "--format", "json"])
            .output()
            .unwrap();
        value(out)["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["code"] != "SHK-W002")
            .map(|w| {
                (
                    w["line"].as_i64().unwrap(),
                    w["code"].as_str().unwrap().to_owned(),
                    w["message"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    // An associated function nobody calls is not reported, and never by its
    // internal name `P@unused`.
    let found = lint(
        "struct P { x: Int }\nimpl P {\n  fn make() -> P { P { x: 1 } }\n  fn unused() -> Int { 3 }\n}\nfn main() effects { Console } { println(P.make().x) }\n",
    );
    assert_eq!(found, vec![]);
    // Without main or tests, zero-argument functions are notebook cells
    // and the file is a library: nothing is dead.
    let found = lint("fn cell() -> Int { 1 }\nfn helper(x: Int) -> Int { x }\n");
    assert_eq!(found, vec![]);
    // The code and the reason may be separated by any whitespace; a
    // `// shiki-allow` inside a string literal is not a comment.
    let found = lint(
        "fn main() effects { Console } {\n  // shiki-allow  SHK-W003 two spaces\n  let a = 1\n  // shiki-allow SHK-W003\tkept for tab\n  let b = 2\n  let s = \"\"\"\n// shiki-allow\n\"\"\"\n  println(s)\n}\n",
    );
    assert_eq!(found, vec![]);
}

#[test]
fn doc_names_members_by_their_type_and_hides_private_items() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("a.shiki"),
        "pub struct P { pub x: Int, y: Int }\nimpl P {\n  /// Makes one.\n  pub fn make() -> P { P { x: 1, y: 2 } }\n  pub fn get(self: Self) -> Int { self.x + self.y }\n}\nstruct Priv { v: Int }\nimpl Priv {\n  pub fn leak() -> Int { 1 }\n}\n/// Shapes.\npub enum Shape {\n  /// A rectangle.\n  Rect { w: Int, h: Int },\n  Empty,\n}\nenum Hidden { Secret { a: Int } }\npub struct Wide {\n  pub a: Int,\n  b: Int,\n}\n",
    )
    .unwrap();
    let res = value(cli(d, &["doc", "a.shiki", "--format", "json"], 0));
    let names = |key: &str| -> Vec<String> {
        res[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names("functions"), ["P.make", "P.get"], "{res}");
    assert_eq!(res["functions"][0]["documentation"], "Makes one.");
    assert_eq!(
        names("types"),
        ["P", "Shape", "Shape.Rect", "Wide"],
        "{res}"
    );
    assert_eq!(
        res["types"][0]["signature"],
        "pub struct P { pub x: Int, /* private fields */ }"
    );
    assert_eq!(res["types"][2]["kind"], "variant");
    assert_eq!(res["types"][2]["signature"], "Rect { w: Int, h: Int }");
    assert_eq!(res["types"][2]["documentation"], "A rectangle.");
    assert_eq!(
        res["types"][3]["signature"],
        "pub struct Wide {\n  pub a: Int,\n  /* private fields */\n}"
    );
    let md = String::from_utf8(cli(d, &["doc", "a.shiki"], 0).stdout).unwrap();
    assert!(
        md.contains("## `P.make`") && md.contains("## `Shape.Rect`"),
        "{md}"
    );
    assert!(
        !md.contains("leak") && !md.contains("Secret") && !md.contains("y: Int"),
        "{md}"
    );
}

#[test]
fn lint_reports_unused_names_of_selective_imports() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("a.shiki"),
        "import std.math.{pi, tau}\nimport std.order.{Reverse}\n\nfn main() effects { Console } {\n  println((tau(), Reverse(1)))\n}\n",
    )
    .unwrap();
    let out = cli(d, &["lint", "a.shiki"], 1);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "a.shiki:1:18: warning[SHK-W005]: unused import std.math.pi\n"
    );
}

#[test]
fn lint_reports_arms_after_exhaustive_integer_ranges() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let src = "fn f(v: U8) -> Int {\n  match v {\n    0..=255 => 1,\n    _ => 2,\n  }\n}\n\nfn main() effects { Console } {\n  println(f(3))\n}\n";
    fs::write(d.join("a.shiki"), src).unwrap();
    // It still checks and runs: the arm is a warning, not an error.
    cli(d, &["check", "a.shiki"], 0);
    let out = cli(d, &["lint", "a.shiki"], 1);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "a.shiki:4:5: warning[SHK-W009]: unreachable match arm: earlier integer ranges and literals match every value\n"
    );
    let allowed = src.replace(
        "    _ => 2,",
        "    // shiki-allow SHK-W009 kept for a wider type later\n    _ => 2,",
    );
    fs::write(d.join("a.shiki"), allowed).unwrap();
    cli(d, &["lint", "a.shiki"], 0);
}

#[test]
fn lint_names_the_bindings_of_pattern_parameters() {
    // #693: a pattern parameter is the parser's `param$N` (ADR 0118).
    let dir = tempdir().unwrap();
    let d = dir.path();
    let lint = |declarations: &str| -> Vec<(String, String, String)> {
        let src = format!("{declarations}\n");
        fs::write(d.join("a.shiki"), &src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d)
            .args(["lint", "a.shiki", "--format", "json"])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&out.stdout).contains("param$"));
        value(out)["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["code"] != "SHK-W002")
            .map(|w| {
                let at = |key: &str| w["span"][key].as_u64().unwrap() as usize;
                (
                    w["code"].as_str().unwrap().to_owned(),
                    w["message"].as_str().unwrap().to_owned(),
                    src[at("startByte")..at("endByte")].to_owned(),
                )
            })
            .collect()
    };
    let unused = |names: &[&str]| -> Vec<(String, String, String)> {
        names
            .iter()
            .map(|n| {
                (
                    "SHK-W003".to_owned(),
                    format!("unused variable {n}"),
                    (*n).to_owned(),
                )
            })
            .collect()
    };
    let types = "pub struct P { x: Int, y: Int }\npub enum W { V(Int, Int) }\n";
    for (declaration, names) in [
        ("pub fn f((a, b): (Int, Int)) -> Int { a + b }", &[][..]),
        ("pub fn f((a, b): (Int, Int)) -> Int { a }", &["b"]),
        ("pub fn f((a, b): (Int, Int)) -> Int { 1 }", &["a", "b"]),
        ("pub fn f((_, _b): (Int, Int)) -> Int { 1 }", &[]),
        ("pub fn f((_a, b): (Int, Int)) -> Int { 1 }", &["b"]),
        (
            "pub fn f(((a, b), c): ((Int, Int), Int)) -> Int { a + c }",
            &["b"],
        ),
        (
            "pub fn f(s: Int, (a, b): (Int, Int)) -> Int { s + b }",
            &["a"],
        ),
        ("pub fn f(P { x, y }: P) -> Int { x }", &["y"]),
        ("pub fn f(W.V(a, b): W) -> Int { b }", &["a"]),
        ("pub fn f(mut a: Int) -> Int { a += 1; a }", &[]),
        // The parser rebinds `mut a`; it is still one binding.
        ("pub fn f(mut a: Int) -> Int { 1 }", &["a"]),
        (
            "impl P { pub fn f(self: Self, (a, b): (Int, Int)) -> Int { self.x + a } }",
            &["b"],
        ),
        // Closures report the same names.
        (
            "pub fn f() -> Int { let g = fn((a, b): (Int, Int)) { a + b }; g((1, 2)) }",
            &[],
        ),
        (
            "pub fn f() -> Int { let g = fn((a, b): (Int, Int)) { a }; g((1, 2)) }",
            &["b"],
        ),
        (
            "pub fn f() -> Int { let g = fn((a, b): (Int, Int)) { 1 }; g((1, 2)) }",
            &["a", "b"],
        ),
    ] {
        assert_eq!(
            lint(&format!("{types}{declaration}")),
            unused(names),
            "{declaration}"
        );
    }
    // A name the user wrote is reported as before.
    assert_eq!(
        lint("pub fn f(param0: Int, (a, _): (Int, Int)) -> Int { a }"),
        [(
            "SHK-W001".to_owned(),
            "unused parameter param0".to_owned(),
            "param0".to_owned()
        )]
    );

    // The issue's program passes, and --fix renames what the user wrote.
    let sum = "fn sum((a, b): (Int, Int)) -> Int { a + b }\n\nfn main() effects { Console } { println(sum((1, 2))) }\n";
    fs::write(d.join("a.shiki"), sum).unwrap();
    cli(d, &["fmt", "a.shiki"], 0);
    cli(d, &["lint", "a.shiki"], 0);
    fs::write(
        d.join("a.shiki"),
        format!("{types}pub fn f((a, b): (Int, Int), P {{ x, y }}: P) -> Int {{ a + x }}\n"),
    )
    .unwrap();
    cli(d, &["lint", "a.shiki", "--fix"], 0);
    let fixed = fs::read_to_string(d.join("a.shiki")).unwrap();
    assert!(
        fixed.contains("f((a, _b): (Int, Int), P { x, y: _y }: P)"),
        "{fixed}"
    );
}

#[test]
fn lint_fixes_keep_the_meaning_of_names() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let fix = |src: &str, status: i32| -> (String, String) {
        fs::write(d.join("a.shiki"), src).unwrap();
        cli(d, &["fmt", "a.shiki"], 0);
        let before = cli(d, &["run", "a.shiki"], 0).stdout;
        let out = cli(d, &["lint", "a.shiki", "--fix"], status);
        assert_eq!(cli(d, &["run", "a.shiki"], 0).stdout, before, "{src}");
        (
            fs::read_to_string(d.join("a.shiki")).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    // `_a` is taken in each of these, so `a` is reported but not renamed.
    for (function, call) in [
        (
            "fn f(_a: Int, (a, b): (Int, Int)) -> Int { _a + b }",
            "f(10, (1, 2))",
        ),
        (
            "fn f((a, b): (Int, Int), _a: Int) -> Int { b + _a }",
            "f((1, 2), 10)",
        ),
        (
            "fn _a() -> Int { 10 }\nfn f((a, b): (Int, Int)) -> Int { b + _a() }",
            "f((1, 2))",
        ),
        (
            "fn f(_a: Int, b: Int) -> Int { let a = 1; _a + b }",
            "f(10, 2)",
        ),
        (
            "fn f(_a: Int, b: Int) -> Int { match (1, b) { (a, c) => c + _a } }",
            "f(10, 2)",
        ),
        (
            "fn f(_a: Int, b: Int) -> Int { let g = fn((a, c): (Int, Int)) { c + _a }; g((1, b)) }",
            "f(10, 2)",
        ),
        (
            "fn f(_a: Int, b: Int, a: Int) -> Int { _a + b }",
            "f(10, 2, 1)",
        ),
    ] {
        let src = format!("{function}\nfn main() effects {{ Console }} {{ println({call}) }}\n");
        let (fixed, warnings) = fix(&src, 1);
        assert_eq!(cli(d, &["run", "a.shiki"], 0).stdout, b"12\n", "{function}");
        assert!(warnings.contains(" a\n"), "{warnings}");
        fs::write(d.join("a.shiki"), &src).unwrap();
        cli(d, &["fmt", "a.shiki"], 0);
        assert_eq!(fixed, fs::read_to_string(d.join("a.shiki")).unwrap());
    }
    // Another function's `_a`, or a longer name, takes nothing.
    let (fixed, _) = fix(
        "fn g(_a: Int) -> Int { _a }\nfn f((a, b): (Int, Int), _ab: Int) -> Int { b + _ab }\nfn main() effects { Console } { println(f((1, 2), g(10))) }\n",
        0,
    );
    assert!(
        fixed.contains("f((_a, b): (Int, Int), _ab: Int)"),
        "{fixed}"
    );

    // `mut self` stays the receiver.
    let methods = "struct P { x: Int, y: Int }\nimpl P {\n  fn answer(mut self: Self) -> Int { 42 }\n}\nfn main() effects { Console } { println(P { x: 1, y: 2 }.answer()) }\n";
    let (fixed, warnings) = fix(methods, 0);
    assert!(fixed.contains("answer(mut self: Self)"), "{fixed}");
    assert_eq!(warnings, "");

    // A shorthand field keeps its name, mutable or not, in parameters,
    // `let`, `match` and every alternative of an or-pattern.
    let (fixed, _) = fix(
        "struct P { x: Int, y: Int }
enum E { A { x: Int, y: Int }, B { x: Int, y: Int } }
fn f(P { mut x, y }: P) -> Int { y }
fn g(P { mut x, .. }: P, P { y, .. }: P) -> Int { 5 }
fn h(e: E) -> Int {
  match e {
    E.A { mut x, y } | E.B { mut x, y } => y,
  }
}
fn main() effects { Console } {
  let p = P { x: 1, y: 2 }
  let P { mut x, y } = p
  println(f(p) + g(p, p) + y + h(E.A { x: 3, y: 4 }) + h(E.B { x: 3, y: 4 }))
}
",
        0,
    );
    for expected in [
        "f(P { x: mut _x, y }: P)",
        "g(P { x: mut _x, .. }: P, P { y: _y, .. }: P)",
        "E.A { x: mut _x, y } | E.B { x: mut _x, y } => y",
        "let P { x: mut _x, y } = p",
    ] {
        assert!(fixed.contains(expected), "{expected}\n{fixed}");
    }
}

#[test]
fn debug_shows_compound_values_as_structured_json() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("a.shiki"),
        r#"struct Point { x: Int, name: String }
enum Shape { Dot, Circle(Int), Rect { w: Int } }
fn main() effects { Console } {
  let n = 41
  let xs = [1, 2]
  let pair = (1, true)
  let p = Point { x: 3, name: "a" }
  let shapes = [Shape.Dot, Shape.Circle(2), Shape.Rect { w: 5 }]
  let some = Some(xs)
  let ages = Map.from([("bob", 7)])
  let f = fn(x: Int) { x + n }
  let big = Array.filled(500, 0)
  println(n)
}
"#,
    )
    .unwrap();
    let args = ["debug", "a.shiki", "--break", "13", "--format=json"];
    let out = cli(d, &args, 0);
    let line = String::from_utf8(out.stdout).unwrap();
    assert!(!line.contains("<compound>"), "{line}");
    let stop: Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
    let locals = &stop["locals"];
    for (name, want) in [
        ("n", serde_json::json!("41")),
        ("xs", serde_json::json!([1, 2])),
        ("pair", serde_json::json!([1, true])),
        ("p", serde_json::json!({"x": 3, "name": "a"})),
        (
            "shapes",
            serde_json::json!([{"Dot": []}, {"Circle": [2]}, {"Rect": {"w": 5}}]),
        ),
        ("some", serde_json::json!({"Some": [[1, 2]]})),
        ("ages", serde_json::json!({"bob": 7})),
        ("f", serde_json::json!("<function>")),
    ] {
        assert_eq!(locals[name], want, "{name}: {locals}");
    }
    // A long value is cut and says by how much.
    let big = locals["big"].as_array().unwrap();
    assert_eq!(big.last().unwrap()["@omitted"], 400, "{locals}");
    let text = cli(d, &["debug", "a.shiki", "--break", "13"], 0);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(!text.contains("<compound>"), "{text}");
    assert!(text.contains("Point"), "{text}");
}

#[test]
fn debug_reports_only_the_default_limit_as_an_error() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("a.shiki"),
        "fn main() {\n  let mut i = 0\n  while i < 20000 {\n    i += 1\n  }\n}\n",
    )
    .unwrap();
    let out = cli(d, &["debug", "a.shiki", "--steps", "3"], 0);
    let note = String::from_utf8(out.stderr).unwrap();
    assert!(note.contains("stopped after 3 steps"), "{note}");
    let out = cli(d, &["debug", "a.shiki"], 1);
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("SHK-D001"), "{error}");
}

#[test]
fn a_formatting_difference_alone_does_not_fail_lint() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.shiki"), "pub fn f(x:Int)->Int{x}\n").unwrap();
    let out = cli(d, &["lint", "a.shiki"], 0);
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(text.contains("warning[SHK-W002]"), "{text}");
    let json = value(cli(d, &["lint", "a.shiki", "--format=json"], 0));
    assert_eq!(json["diagnostics"][0]["code"], "SHK-W002");
    cli(d, &["lint", "a.shiki", "--deny-warnings"], 1);
    cli(d, &["fmt", "--check", "a.shiki"], 1);
    // Every other warning still fails.
    fs::write(d.join("a.shiki"), "pub fn f(x: Int) -> Int {\n  1\n}\n").unwrap();
    cli(d, &["lint", "a.shiki"], 1);
    // `[lint]` decides for a package.
    fs::create_dir(d.join("src")).unwrap();
    fs::write(d.join("src/lib.shiki"), "pub fn f(x:Int)->Int{x}\n").unwrap();
    for (severity, plain, denied) in [("allow", 0, 0), ("warn", 0, 1), ("deny", 1, 1)] {
        fs::write(
            d.join("shiki.toml"),
            format!("[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lint]\nformatting = \"{severity}\"\n"),
        )
        .unwrap();
        cli(d, &["lint"], plain);
        cli(d, &["lint", "--deny-warnings"], denied);
    }
}

#[test]
fn prove_names_functions_as_the_source_does() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("geo.shiki"),
        "pub newtype Pct = Int where self >= 0 && self <= 100\npub fn half(x: Int) -> Int { x / 2 }\n",
    )
    .unwrap();
    fs::write(
        d.join("main.shiki"),
        "import geo\nnewtype Small = Int where self < 10\nfn main() effects { Console } { println(geo.half(4)) }\n",
    )
    .unwrap();
    for args in [
        &["prove", "main.shiki", "--format=json"][..],
        &["prove", "main.shiki"],
    ] {
        // Without a solver the run fails, after it has printed the names.
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(d)
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(!text.contains('@'), "{args:?}: {text}");
        assert!(!text.contains("::"), "{args:?}: {text}");
        assert!(text.contains("geo.half"), "{args:?}: {text}");
        assert!(text.contains("Small.try_from"), "{args:?}: {text}");
    }
}
