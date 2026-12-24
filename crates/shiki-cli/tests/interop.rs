use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;

fn cli(dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    if args
        .windows(2)
        .any(|pair| pair[0] == "--target" && matches!(pair[1], "wit" | "component" | "browser"))
    {
        command
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo");
    }
    command
        .current_dir(dir)
        .arg("build")
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap()
}

fn success(out: Output) -> Vec<u8> {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/interop")
        .join(name)
}

fn build(dir: &Path, input: &str, args: &[&str]) -> Value {
    fs::copy(example(input), dir.join(input)).unwrap();
    let output = success(cli(dir, &[&[input][..], args].concat()));
    serde_json::from_slice(&output).unwrap()
}

fn run(dir: &Path, program: &str, args: &[&str]) {
    success(
        Command::new(program)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap(),
    );
}

#[test]
fn wit_uses_checked_public_signatures_from_entry_module_only() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("base.shiki"), "pub fn helper(x: Int) -> Int { x }").unwrap();
    fs::write(dir.join("entry.shiki"), "import base\nfn hidden() {}\npub fn first_value(xs: Array[Int]) -> Option[Int] { if xs.is_empty() { None } else { Some(base.helper(xs[0])) } }").unwrap();
    let output = success(cli(dir, &["entry.shiki", "--target", "wit"]));
    let info: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(info["exports"], serde_json::json!(["first_value"]));
    let wit = fs::read_to_string(dir.join("entry.wit")).unwrap();
    assert!(
        wit.contains("export first-value: func(xs: list<s64>) -> option<s64>;"),
        "{wit}"
    );
    assert!(!wit.contains("hidden") && !wit.contains("helper"));
    wit_parser::Resolve::default()
        .push_str("entry.wit", &wit)
        .unwrap();
}

#[test]
fn incompatible_exports_fail_closed_before_replacing_files() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("keep"), "existing").unwrap();
    for (source, switch, output) in [
        ("fn main() {}", "--target", "component"),
        (
            "pub fn emit() effects { Console } { println(1) }",
            "--target",
            "wit",
        ),
        ("pub fn id[T](x: T) -> T { x }", "--bindings", "rust"),
        (
            "pub enum Chain { End, Link(Chain) } pub fn echo(x: Chain) -> Chain { x }",
            "--bindings",
            "python",
        ),
        (
            "pub struct Packet[T] { pub value: T } pub fn echo(x: Packet[Int], y: Packet[Bool]) -> Bool { y.value }",
            "--bindings",
            "rust",
        ),
        (
            "pub fn image(x: Tensor[F64, 2]) -> Tensor[F64, 2] { x }",
            "--target",
            "browser",
        ),
        (
            "pub fn half(x: Tensor[F16, 2]) -> Tensor[F16, 2] { x }",
            "--bindings",
            "python",
        ),
        (
            "pub fn echo(x: Iterator[Int]) -> Iterator[Int] { x }",
            "--bindings",
            "python",
        ),
        (
            "pub fn echo(x: Iterator[Int]) -> Iterator[Int] { x }",
            "--target",
            "browser",
        ),
    ] {
        fs::write(dir.join("entry.shiki"), source).unwrap();
        let out = cli(dir, &["entry.shiki", switch, output, "-o", "keep"]);
        assert!(!out.status.success(), "{source}");
        let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-B001", "{source}: {diagnostic}");
        assert_eq!(fs::read_to_string(dir.join("keep")).unwrap(), "existing");
    }
    let mixed = cli(
        dir,
        &["entry.shiki", "--target", "component", "--bindings", "rust"],
    );
    assert!(!mixed.status.success());
    let source = fs::read(dir.join("entry.shiki")).unwrap();
    let overwrite = cli(
        dir,
        &["entry.shiki", "--target", "wit", "-o", "entry.shiki"],
    );
    assert!(!overwrite.status.success());
    assert_eq!(fs::read(dir.join("entry.shiki")).unwrap(), source);
}

/// ADR 0385. A library can use the rest of `std.text` as before. One which
/// normalizes needs tables that a library does not have.
#[test]
fn only_a_library_that_normalizes_is_rejected() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let routes = [
        ("--target", "component"),
        ("--target", "browser"),
        ("--bindings", "python"),
        ("--bindings", "rust"),
        ("--bindings", "csharp"),
    ];
    for (source, normalizes) in [
        (
            "import std.text\npub fn width(s: String) -> Int { text.display_width(s) }\n",
            false,
        ),
        (
            "import std.text\npub fn key(s: String) -> Result[String, String] { text.nfkc(s) }\n",
            true,
        ),
    ] {
        fs::write(dir.join("entry.shiki"), source).unwrap();
        for (switch, kind) in routes {
            let out = cli(dir, &["entry.shiki", switch, kind, "-o", kind]);
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.success(), !normalizes, "{kind}: {errors}");
            if normalizes {
                let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
                assert_eq!(diagnostic["code"], "SHK-B001", "{kind}: {diagnostic}");
            }
        }
    }
}

#[test]
#[ignore = "requires wasmtime Python component bindings"]
fn wasmtime_loads_and_calls_component() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    build(
        dir,
        "reading.shiki",
        &["--target", "component", "-o", "reading.wasm"],
    );
    let component = fs::read(dir.join("reading.wasm")).unwrap();
    let wit_component::DecodedWasm::Component(resolve, world) =
        wit_component::decode(&component).unwrap()
    else {
        panic!("expected executable component")
    };
    assert!(resolve.worlds[world].imports.is_empty());
    assert_eq!(resolve.worlds[world].exports.len(), 3);
    run(
        dir,
        "python3",
        &[example("run_component.py").to_str().unwrap()],
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn browser_library_is_freestanding_and_recovers_from_traps() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let info = build(dir, "calibration.shiki", &["--target", "browser"]);
    assert!(dir.join(info["library"].as_str().unwrap()).is_file());
    fs::copy(example("run_browser.mjs"), dir.join("run_browser.mjs")).unwrap();
    run(dir, "node", &["run_browser.mjs"]);
}

#[test]
#[ignore = "requires rustc and Python with NumPy"]
fn python_dlpack_validates_cpu_inputs_and_moves_outputs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let info = build(dir, "tensor.shiki", &["--bindings", "python"]);
    assert!(dir.join(info["library"].as_str().unwrap()).is_file());
    fs::copy(example("run_python.py"), dir.join("run_python.py")).unwrap();
    run(dir, "python3", &["-B", "run_python.py"]);
}

#[test]
#[ignore = "requires rustc and native linker"]
fn rust_rlib_returns_owned_tensor_and_errors() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    build(
        dir,
        "tensor.shiki",
        &["--target", "native", "--bindings", "rust"],
    );
    run(
        dir,
        "rustc",
        &["--edition=2024", "--crate-type=rlib", "tensor.rs"],
    );
    let exe = dir
        .join("run_rust")
        .with_extension(std::env::consts::EXE_EXTENSION);
    run(
        dir,
        "rustc",
        &[
            "--edition=2024",
            example("run_rust.rs").to_str().unwrap(),
            "--extern",
            "tensor=libtensor.rlib",
            "-o",
            exe.to_str().unwrap(),
        ],
    );
    run(dir, exe.to_str().unwrap(), &[]);
}

#[test]
#[ignore = "requires Python with NumPy and rustc"]
fn python_dataclasses_and_tagged_cases_keep_contracts() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let info = build(dir, "observations.shiki", &["--bindings", "python"]);
    assert_eq!(
        info["exports"],
        serde_json::json!(["relay", "review", "forward"])
    );
    fs::write(dir.join("check.py"), include_str!("interop/native_adt.py")).unwrap();
    run(dir, "python3", &["-B", "check.py"]);
}

#[test]
#[ignore = "requires rustc and native linker"]
fn rust_records_and_variants_return_distinct_boundary_errors() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    build(dir, "observations.shiki", &["--bindings", "rust"]);
    fs::write(dir.join("check.rs"), include_str!("interop/native_adt.rs")).unwrap();
    run(
        dir,
        "rustc",
        &["--edition=2024", "--crate-type=rlib", "observations.rs"],
    );
    let exe = dir
        .join("check")
        .with_extension(std::env::consts::EXE_EXTENSION);
    run(
        dir,
        "rustc",
        &[
            "--edition=2024",
            "check.rs",
            "--extern",
            "observations=libobservations.rlib",
            "-o",
            exe.to_str().unwrap(),
        ],
    );
    run(dir, exe.to_str().unwrap(), &[]);
}

#[test]
fn variants_shared_by_two_enums_cross_the_boundary_as_written() {
    // `Red` is scoped to each enum inside (#183); bindings name it `Red`.
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("entry.shiki"),
        "pub enum Color { Red, Green }\npub enum Light { Red, Yellow }\npub fn echo(x: Color) -> Color { x }\n",
    )
    .unwrap();
    success(cli(
        dir,
        &["entry.shiki", "--bindings", "python", "-o", "colors.py"],
    ));
    let bindings = fs::read_to_string(dir.join("colors.py")).unwrap();
    assert!(
        bindings.contains(r#"[["Red",[]],["Green",[]]]"#),
        "{bindings}"
    );
    assert!(!bindings.contains("Color@"), "{bindings}");
}

/// A name missing from these selections only makes the compiler retry with
/// the full prelude, so check that each one stands alone.
#[test]
fn component_preludes_are_complete() {
    use shiki_compiler::compiler_host::component::collection_prelude;
    use shiki_interpreter::ir::prelude::MODULE;
    for trees in [false, true] {
        let source = collection_prelude(trees);
        let program = shiki_syntax::load_package_with(
            "fn main() {}",
            &[MODULE.into()],
            |_, name| (0, name.into()),
            |_, _, _| Ok(source.clone()),
        )
        .unwrap();
        if let Err(e) = shiki_interpreter::check(&program) {
            panic!("trees: {trees}: {e:?}");
        }
        assert_eq!(source.contains("fn set_items["), trees);
    }
}

#[path = "interop/wasm_adt.rs"]
mod wasm_adt;

#[path = "interop/boundary.rs"]
mod boundary;

#[path = "interop/component_numeric.rs"]
mod component_numeric;

#[path = "interop/contract.rs"]
mod contract;

#[path = "interop/flags.rs"]
mod flags;

#[path = "interop/imports.rs"]
mod imports;

#[path = "interop/scalar_imports.rs"]
mod scalar_imports;

#[path = "interop/compound_imports.rs"]
mod compound_imports;

#[path = "interop/wasi_library.rs"]
mod wasi_library;
