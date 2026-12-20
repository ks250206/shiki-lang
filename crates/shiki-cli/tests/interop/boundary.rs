use super::*;

fn matrix(args: &[&str]) -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("matrix.shiki"),
        include_str!("matrix.shiki"),
    )
    .unwrap();
    success(cli(dir.path(), &[&["matrix.shiki"][..], args].concat()));
    dir
}

#[test]
fn wit_boundary_types_are_resolvable() {
    let dir = matrix(&["--target", "wit"]);
    let wit = fs::read_to_string(dir.path().join("matrix.wit")).unwrap();
    wit_bindgen_core::wit_parser::Resolve::default()
        .push_str("matrix.wit", &wit)
        .unwrap();
    for part in [
        "tuple<s8, s16, s32, s64, tuple<u64, u64>, u8, u16, u32, u64, tuple<u64, u64>>",
        "list<tuple<s8, tuple<f32, f32>>>",
        "list<tuple<string, tuple<list<u16>, tuple<u64, u64>>>>",
    ] {
        assert!(wit.contains(part), "{wit}");
    }
}

#[test]
#[ignore = "requires Node.js and TypeScript"]
fn typescript_structural_values() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    fs::write(dir.join("trees.shiki"), include_str!("trees.shiki")).unwrap();
    success(cli(
        dir,
        &[
            "trees.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "pkg",
        ],
    ));
    fs::write(dir.join("trees.mjs"), include_str!("trees.mjs")).unwrap();
    fs::write(dir.join("trees.mts"), include_str!("trees.mts")).unwrap();
    run(dir, "node", &["trees.mjs"]);
    run(
        dir,
        "tsc",
        &[
            "--strict",
            "--noEmit",
            "--target",
            "es2022",
            "--module",
            "nodenext",
            "trees.mts",
        ],
    );
}

#[test]
#[ignore = "requires Python and a native linker"]
fn python_widths_halves_and_tuples() {
    let tmp = matrix(&["--bindings", "python"]);
    let dir = tmp.path();
    fs::write(dir.join("check.py"), include_str!("matrix.py.in")).unwrap();
    run(dir, "python3", &["-B", "check.py"]);
}

#[test]
#[ignore = "requires rustc and a native linker"]
fn rust_widths_halves_and_tuples() {
    let tmp = matrix(&["--bindings", "rust"]);
    let dir = tmp.path();
    fs::write(dir.join("check.rs"), include_str!("matrix.rs")).unwrap();
    run(
        dir,
        "rustc",
        &["--edition=2024", "--crate-type=rlib", "matrix.rs"],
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
            "matrix=libmatrix.rlib",
            "-o",
            exe.to_str().unwrap(),
        ],
    );
    run(dir, exe.to_str().unwrap(), &[]);
}

#[test]
#[ignore = "requires .NET 8 and a native linker"]
fn csharp_widths_halves_and_tuples() {
    let tmp = matrix(&["--bindings", "csharp"]);
    let dir = tmp.path();
    fs::copy(
        example("csharp/Calibration.csproj"),
        dir.join("Calibration.csproj"),
    )
    .unwrap();
    fs::write(dir.join("Program.cs"), include_str!("matrix.cs")).unwrap();
    run(
        dir,
        "dotnet",
        &["build", "-c", "Release", "-p:RestoreSources=."],
    );
    run(dir, "dotnet", &["bin/Release/net8.0/Calibration.dll"]);
}

#[test]
#[ignore = "requires wasm32-unknown-unknown and Wasmtime"]
fn component_widths_halves_and_tuples() {
    let tmp = matrix(&["--target", "component"]);
    let dir = tmp.path();
    fs::write(dir.join("check.py"), include_str!("matrix_component.py")).unwrap();
    run(dir, "python3", &["-B", "check.py"]);
}

#[test]
#[ignore = "requires wasm32-unknown-unknown and Node.js"]
fn browser_widths_halves_and_tuples() {
    let tmp = matrix(&["--target", "browser"]);
    let dir = tmp.path();
    fs::write(
        dir.join("check.mjs"),
        r#"
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { instantiate, url } from './matrix.mjs';
const api = instantiate(readFileSync(url));
const max = 2n ** 64n - 1n;
const row = [-128, -32768, -2147483648, -(2n**63n), [0n, 2n**63n],
             255, 65535, 4294967295, max, [max, max]];
assert.deepEqual(api.widths(row), row);
assert.deepEqual(api.halves([1 + 2**-11, 1 + 2**-8]), [1, 1]);
assert.throws(() => api.byte(256), TypeError);
assert.throws(() => api.unsigned([0n, -1n]), TypeError);
"#,
    )
    .unwrap();
    run(dir, "node", &["check.mjs"]);
}
