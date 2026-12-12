#![cfg(not(target_family = "wasm"))]
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn run(dir: &Path, python: &Path, script: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .arg("run")
        .arg(root().join("examples/hdf5.shiki"))
        .args(["--policy", "policy.json", "--"])
        .arg(python)
        .arg(script)
        .output()
        .unwrap()
}

#[test]
fn hdf5_requires_approval_of_the_exact_command() {
    let dir = tempfile::tempdir().unwrap();
    let python = dir.path().join("python");
    let script = root().join("scripts/hdf5.py");
    let policy = json!({
        "create_root": ".",
        "processes": [[python, "-I", script, "write", "signal.json", "other.h5"]]
    });
    fs::write(dir.path().join("policy.json"), policy.to_string()).unwrap();
    let out = run(dir.path(), &python, &script);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("permission denied: Process.run"),
        "{out:?}"
    );
    assert!(!dir.path().join("signal.h5").exists());
}

#[test]
#[ignore = "set SHIKI_PYTHON to an absolute Python path with h5py and NumPy installed"]
fn hdf5_signal_round_trip_and_invalid_files() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let python = PathBuf::from(std::env::var_os("SHIKI_PYTHON").expect("set SHIKI_PYTHON"));
    let script = root().join("scripts/hdf5.py");
    let policy = json!({
        "create_root": ".",
        "processes": [
            [python, "-I", script, "write", "signal.json", "signal.h5"],
            [python, "-I", script, "read", "signal.h5"]
        ]
    });
    fs::write(work.join("policy.json"), policy.to_string()).unwrap();
    let out = run(work, &python, &script);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"[Some(0), Some(2), None, Some(4)]\n");
    let path = work.join("signal.h5");
    let data = fs::read(&path).unwrap();
    assert!(data.starts_with(b"\x89HDF\r\n\x1a\n"));
    assert!(!run(work, &python, &script).status.success());

    let adapter = |args: &[&str]| {
        Command::new(&python)
            .current_dir(work)
            .arg("-I")
            .arg(&script)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        !adapter(&["write", "signal.json", "signal.h5"])
            .status
            .success()
    );
    assert_eq!(fs::read(&path).unwrap(), data);

    // Inspect the actual HDF5 schema without the Shiki adapter. Construct a
    // second signal independently, then introduce one defect in each copy.
    let fixture = r#"
import h5py, shutil
with h5py.File("signal.h5") as f:
    assert f.attrs["shiki_signal"] == 1 and f.attrs["unit"] == "µV"
    assert f.attrs["gain"] == 0.5 and f.attrs["offset"] == -1.0
    assert f.attrs["period_ms"] == 10
    assert f["timestamps_ms"][:].tolist() == [1767225600000 + 10*i for i in range(4)]
    assert f["values"][:].tolist() == [2.0, 6.0, 0.0, 10.0]
    assert f["valid"][:].tolist() == [1, 1, 0, 1]
with h5py.File("other.h5", "x") as f:
    f.attrs.update(shiki_signal=1, unit="V", gain=-0.5, offset=1.0, period_ms=20)
    f["timestamps_ms"] = [-10, 10]
    f["values"] = [0.0, 0.25]
    f.create_dataset("valid", data=[0, 1], dtype="u1")
def copy(name):
    return h5py.File(shutil.copy("other.h5", name), "r+")
with copy("bad-version.h5") as f:
    f.attrs["shiki_signal"] = 2
with copy("bad-grid.h5") as f:
    f["timestamps_ms"][0] = 10
with copy("bad-mask.h5") as f:
    f["valid"][0] = 2
with copy("bad-value.h5") as f:
    f["values"][1] = float("nan")
with copy("bad-type.h5") as f:
    del f["values"]
    f["values"] = [0, 1]
with copy("bad-precision.h5") as f:
    del f["valid"]
    t = h5py.h5t.STD_U8LE.copy()
    t.set_precision(1)
    h5py.h5d.create(f.id, b"valid", t, h5py.h5s.create_simple((2,)))
    f["valid"][:] = [0, 1]
with copy("bad-period.h5") as f:
    import numpy as np
    del f.attrs["period_ms"]
    t = h5py.h5t.STD_I64LE.copy()
    t.set_precision(48)
    a = h5py.h5a.create(f.id, b"period_ms", t, h5py.h5s.create(h5py.h5s.SCALAR))
    a.write(np.array(20, dtype="<i8"))
with copy("bad-shape.h5") as f:
    del f["values"]
    f["values"] = [0.0]
with copy("external.h5") as f:
    del f["values"]
    f["values"] = h5py.ExternalLink("other.h5", "/values")
"#;
    let out = Command::new(&python)
        .current_dir(work)
        .args(["-I", "-c", fixture])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let other = adapter(&["read", "other.h5"]);
    assert!(other.status.success(), "{other:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&other.stdout).unwrap(),
        json!({"period": {"millis": 20}, "series": {
            "unit": "V", "calibration": {"gain": -0.5, "offset": 1.0},
            "timestamps": [{"millis": -10}, {"millis": 10}],
            "values": [null, 0.25]
        }})
    );
    for name in [
        "bad-version.h5",
        "bad-grid.h5",
        "bad-mask.h5",
        "bad-value.h5",
        "bad-type.h5",
        "bad-shape.h5",
        "bad-precision.h5",
        "bad-period.h5",
        "external.h5",
        "signal.json",
    ] {
        let out = adapter(&["read", name]);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{name}: {out:?}"
        );
    }
}
