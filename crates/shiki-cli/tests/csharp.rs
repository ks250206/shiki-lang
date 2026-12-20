#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/interop")
        .join(name)
}

fn build(dir: &Path, input: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["build", input, "--bindings", "csharp", "--format", "json"])
        .args(args)
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn public_surface_and_companion_match_the_build_report() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::copy(example("calibration.shiki"), dir.join("calibration.shiki")).unwrap();
    let report: Value =
        serde_json::from_str(&success(build(dir, "calibration.shiki", &[]))).unwrap();
    assert_eq!(report["backend"], "native");
    assert_eq!(report["bindings"], "csharp");
    assert_eq!(report["path"], "calibration.cs");
    assert_eq!(
        report["exports"],
        json!(["calibrate", "label", "combine", "positive", "ratio"])
    );
    let library = report["library"].as_str().unwrap();
    let hash = format!("{:x}", Sha256::digest(fs::read(dir.join(library)).unwrap()));
    assert_eq!(
        library,
        format!("shiki-{hash}.{}", std::env::consts::DLL_EXTENSION)
    );
    let source = fs::read_to_string(dir.join("calibration.cs")).unwrap();
    assert_eq!(
        report["sha256"],
        format!("{:x}", Sha256::digest(source.as_bytes()))
    );
    assert!(source.contains(library));
    assert!(source.contains("public static class ShikiCalibration"));
    assert!(source.contains("public static double[] @calibrate(double[] a0, double a1)"));
    assert!(!source.contains("correct("));
}

#[test]
fn null_guards_follow_managed_types_even_when_all_arguments_use_buffers() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("mixed.shiki"),
        "pub fn mixed(x: I16, y: F16, z: BF16, p: (Int, Int), s: String, xs: Array[I8], opt: Option[Int]) -> I16 { x }",
    )
    .unwrap();
    success(build(dir, "mixed.shiki", &[]));
    let source = fs::read_to_string(dir.join("mixed.cs")).unwrap();
    for i in 0..7 {
        let guard = format!("ArgumentNullException.ThrowIfNull(a{i});");
        assert_eq!(source.contains(&guard), i >= 4, "{guard}");
    }
}

#[test]
fn unsupported_signatures_and_targets_preserve_existing_files() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("keep.cs"), "previous").unwrap();
    for source in [
        "fn private_fn() {}",
        "pub fn id[T](x: T) -> T { x }",
        "pub fn log() effects { Console } { println(42) }",
        "pub fn matrix(x: Tensor[F32, 2]) -> Tensor[F32, 2] { x }",
    ] {
        fs::write(dir.join("input.shiki"), source).unwrap();
        let out = build(dir, "input.shiki", &["-o", "keep.cs"]);
        assert!(!out.status.success(), "{source}");
        let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-B001", "{source}: {diagnostic}");
    }
    let source = "pub fn answer() -> Int { 42 }";
    fs::write(dir.join("input.shiki"), source).unwrap();
    for args in [
        &["--target", "component", "-o", "keep.cs"][..],
        &["--target", "js", "-o", "keep.cs"],
        &["-o", "input.shiki"],
    ] {
        assert!(!build(dir, "input.shiki", args).status.success());
    }
    assert_eq!(fs::read_to_string(dir.join("keep.cs")).unwrap(), "previous");
    assert_eq!(fs::read_to_string(dir.join("input.shiki")).unwrap(), source);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
}

fn dotnet(dir: &Path, args: &[&str]) -> String {
    success(
        Command::new("dotnet")
            .current_dir(dir)
            .env("DOTNET_NOLOGO", "1")
            .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
            .args(args)
            .output()
            .unwrap(),
    )
}

#[test]
#[ignore = "requires the .NET 8 SDK, rustc and native linker"]
fn managed_consumer_checks_abi_ownership_and_trap_recovery() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::copy(example("calibration.shiki"), dir.join("calibration.shiki")).unwrap();
    fs::copy(
        example("csharp/Calibration.csproj"),
        dir.join("Calibration.csproj"),
    )
    .unwrap();
    success(build(dir, "calibration.shiki", &["--target", "native"]));
    fs::write(
        dir.join("extra.shiki"),
        r#"
pub fn ints(xs: Array[I64]) -> Array[Int] { xs }
pub fn floats(xs: Array[F32]) -> Array[F32] { xs }
pub fn single(x: F32) -> F32 { x }
pub fn echo(x: String) -> String { x }
pub fn concat(x: String, y: String) -> String { x + y }
pub fn class(x: Char) -> Char { x }
pub fn invert(x: Bool) -> Bool { !x }
pub fn noop() {}
pub fn guarded(name: String, x: Int) -> String
  requires x > 0
{
  name
}
"#,
    )
    .unwrap();
    let report: Value =
        serde_json::from_str(&success(build(dir, "extra.shiki", &["-o", "Probe.cs"]))).unwrap();
    let library = report["library"].as_str().unwrap();
    let mut program = fs::read_to_string(example("csharp/Program.cs")).unwrap();
    program.push_str(&include_str!("csharp/probe.cs").replace("__LIBRARY__", library));
    fs::write(dir.join("Program.cs"), program).unwrap();
    dotnet(dir, &["build", "-c", "Release", "-p:RestoreSources=."]);
    let dll = "bin/Release/net8.0/Calibration.dll";
    let result = dotnet(dir, &[dll]);
    assert_eq!(
        result.replace("\r\n", "\n"),
        "sample 測定🧪: 1, 2.25\nABI OK\n"
    );

    // The wrapper must reject a mismatched companion before loading any symbol.
    fs::write(dir.join("bin/Release/net8.0").join(library), b"other build").unwrap();
    assert!(dotnet(dir, &[dll, "mismatch"]).contains("mismatch rejected"));
}

#[test]
#[ignore = "requires .NET 8 SDK, rustc and native linker"]
fn managed_records_variants_and_results_validate_nested_inputs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::copy(
        example("observations.shiki"),
        dir.join("observations.shiki"),
    )
    .unwrap();
    fs::copy(
        example("csharp/Calibration.csproj"),
        dir.join("Calibration.csproj"),
    )
    .unwrap();
    success(build(dir, "observations.shiki", &[]));
    fs::write(dir.join("Program.cs"), include_str!("csharp/adt.cs")).unwrap();
    dotnet(dir, &["build", "-c", "Release", "-p:RestoreSources=."]);
    let out = dotnet(dir, &["bin/Release/net8.0/Calibration.dll"]);
    assert_eq!(out.trim(), "records OK");
}
