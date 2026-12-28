//! ADR 0379: std.hdf5 on Stage 2 Native Core against the interpreter. Both
//! read the h5py fixtures and damaged copies of them, and must print the same
//! values and messages. `shiki-providers/tests/hdf5.rs` compares the values
//! with those of h5py.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const RUST: &str = env!("CARGO_BIN_EXE_shiki");
const FILES: [&str; 11] = [
    "cycle.h5",
    "deep_v0.h5",
    "deep_v110.h5",
    "depth64.h5",
    "depth65.h5",
    "earliest.h5",
    "indexes.h5",
    "latest.h5",
    "limit.h5",
    "unsupported.h5",
    "userblock.h5",
];
const PROGRAM: &str = r#"import std.hdf5

async fn show(file: String) -> Result[Unit, String] effects { Async, FileSystem, Console } {
  println(file)
  let data = await Fs.read_bytes(file)?
  let listing = hdf5.inspect(data)
  println(listing)
  match listing {
    Ok(all) => {
      for d in all.datasets { println(hdf5.decode(data, d.path)) }
      for l in all.links.take(3) { println(hdf5.decode(data, l.path)) }
    },
    // The path to a dataset may be intact.
    Err(_) => println(hdf5.decode(data, "/run/frames/energy")),
  }
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  for file in await Cli.args()? { println(await show(file)) }
  println(await hdf5.inspect_file("missing.h5"))
  println(await hdf5.read_dataset("earliest.h5", "missing"))
  println(await summary())
  Ok(())
}

async fn summary() -> Result[Array[String], String] effects { Async, FileSystem } {
  let file = await hdf5.inspect_file("latest.h5")?
  let x = await hdf5.read_dataset("latest.h5", "/run/frames/positions")?
  let dt = file.group("/run/frames")?.attribute("dt").ok_or("dt")?.number()
  Ok([
    x.at([4, 2, 2])?.to_string(), x.at([5, 0, 0]).to_string(), x.to_ndarray()?.shape.to_string(),
    x.attribute("units").ok_or("units")?.text().to_string(), dt.to_string(),
    file.dataset("/storage/growing")?.maximum.to_string(), file.dataset_paths().len().to_string(),
  ])
}
"#;

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// The fixtures, and copies cut short or changed at several positions.
fn files(dir: &Path) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = root.join("../shiki-interpreter/tests/fixtures/hdf5");
    let mut names = Vec::new();
    let mut add = |name: String, data: &[u8]| {
        fs::write(dir.join(&name), data).unwrap();
        names.push(name);
    };
    for file in FILES {
        let data = fs::read(fixtures.join(file)).unwrap();
        add(file.into(), &data);
        if !["earliest.h5", "latest.h5"].contains(&file) {
            continue;
        }
        for n in [0, 7, 40, 700, data.len() - 1] {
            add(format!("cut-{n}-{file}"), &data[..n]);
        }
        for n in 1..16 {
            let at = n * data.len() / 16;
            for (i, value) in [0, 0xff, 1].into_iter().enumerate() {
                let mut bad = data.clone();
                bad[at..at + 4].fill(value);
                add(format!("bad-{n}-{i}-{file}"), &bad);
            }
        }
    }
    names
}

#[test]
fn native_core_reads_hdf5_as_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), PROGRAM).unwrap();
    fs::write(dir.join("policy.json"), r#"{"read_root": "."}"#).unwrap();
    let mut build = Command::new(RUST);
    build
        .current_dir(dir)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .args(["build", "main.shiki", "--target=native", "--pipeline=core"])
        .args(["-o", "main.exe"]);
    if !cfg!(shiki_embedded_stage2) {
        let stage = std::env::var_os("SHIKI_TEST_STAGE2").map_or_else(
            || {
                let seed = dir.join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
                stage1::build(&seed);
                seed
            },
            PathBuf::from,
        );
        build.env("SHIKI_STAGE2_BIN", stage);
    }
    success(build.output().unwrap());

    let files = files(dir);
    let run = |mut command: Command| {
        let policy = ["--policy", "policy.json", "--"];
        success(
            command
                .current_dir(dir)
                .args(policy)
                .args(&files)
                .output()
                .unwrap(),
        )
    };
    let mut interpreter = Command::new(RUST);
    interpreter.args([
        "run",
        "main.shiki",
        "--frontend",
        "stage0",
        "--target",
        "interpreter",
    ]);
    let expected = String::from_utf8(run(interpreter)).unwrap();
    let actual = String::from_utf8(run(Command::new(dir.join("main.exe")))).unwrap();
    for (a, e) in actual.lines().zip(expected.lines()) {
        assert_eq!(a, e);
    }
    assert_eq!(actual, expected);

    // The damaged copies reach different checks.
    for message in [
        "HDF5 signature not found",
        "HDF5: truncated data",
        "HDF5: file is truncated",
        "HDF5: checksum mismatch at address",
        "links back to one of its parents",
        "lzf compression is unsupported",
        "unknown HDF5 dataset: missing",
    ] {
        assert!(expected.contains(message), "{message}");
    }
    let last = expected.lines().last().unwrap();
    assert_eq!(
        last,
        r#"Ok(["3.5", "Err(\"index out of bounds\")", "[5, 3, 3]", "Some(\"Å\")", "Some(0.5)", "[-1, 4]", "33"])"#
    );
}
