//! ADR 0388: accessors, limits, gaps, clipping and MathText of std.plot give
//! the same output in the interpreter and through Native Core, which must not
//! fall back. Json.encode and Plot.paper have no Core lowering, so the JSON
//! figures are checked in the interpreter only.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::process::Command;

fn run(source: &str, args: &[&str], stage: Option<&std::path::Path>) -> String {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.shiki"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(dir.path())
        .args(["run", "main.shiki"])
        .args(args)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_FRONTEND");
    if let Some(stage) = stage {
        command.env("SHIKI_STAGE2_BIN", stage);
    }
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

#[test]
fn interpreter_and_native_core_agree() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(not(shiki_embedded_stage2))]
    let stage = {
        let path = dir.path().join("stage.exe");
        stage1::build(&path);
        Some(path)
    };
    #[cfg(shiki_embedded_stage2)]
    let stage: Option<std::path::PathBuf> = None;
    for (source, passed) in [
        (include_str!("fixtures/plot_series.shiki"), 4),
        (include_str!("fixtures/plot_mathtext.shiki"), 2),
        (include_str!("fixtures/plot_portable.shiki"), 0),
    ] {
        let expected = run(source, &["--target", "interpreter"], None);
        let lines = expected.lines().filter(|l| *l == "Ok(())").count();
        assert_eq!(lines, passed, "{expected}");
        let core = run(
            source,
            &["--target", "native", "--pipeline", "core"],
            stage.as_deref(),
        );
        assert_eq!(core, expected);
    }
    drop(dir);
}

// The JavaScript and WasmGC backends lower less of the language than Native
// Core, so std.plot must not rely on what they lack, such as struct update.
#[test]
fn portable_targets_agree_with_the_interpreter() {
    let source = include_str!("fixtures/plot_portable.shiki");
    let args = |target| ["--frontend", "stage0", "--target", target];
    let expected = run(source, &args("interpreter"), None);
    assert!(expected.starts_with("Ok((35, "), "{expected}");
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    for target in ["js", "wasm-gc"] {
        assert_eq!(run(source, &args(target), None), expected, "{target}");
    }
}

const FIGURES: &str = r##"
import std.plot as p
fn figures() -> Result[(String, String, String), String] {
  let x = p.Axis { label: "\\Delta E", low: 0.0, high: 4.0, intervals: 4 }
  let y = p.Axis { label: "\\frac{a}{b}", low: 0.5, high: 2.0, intervals: 3 }
  let nan = 0.0 / 0.0
  let line = p.line("\\hat{k}", ("s", [0.0, 2.0, nan, 3.0, 5.0]), ("", [1.0, 1.0, 1.0, 1.0, 1.0])).with_gaps().with_clip()
  let bars = p.bar("b", ("s", [1.0, 9.0]), ("", [5.0, 1.0])).with_clip()
  let away = p.scatter("away", ("s", [9.0]), ("", [9.0])).with_clip()
  let panel = p.panel(x, y, [line, bars, away])?
  let tile = p.tile(p.axes(x, y, [p.trace(line), p.trace(bars), p.trace(away)]))
  let paper = p.publication("", p.nature(), [tile])?
  let bounded = p.error_bars(line, [1.0, 1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 1.0, 1.0])
  assert p.publication("", p.nature(), [p.tile(p.axes(x, y, [bounded]))]) == Err("series '\\hat{k}': draw uncertainties with gaps or clipping through plot.scene")
  let strict = p.panel(p.Axis { label: "x", low: 0.0, high: 4.0, intervals: 4 }, p.Axis { label: "y", low: 0.0, high: 4.0, intervals: 4 }, [p.line("s", ("", [1.0]), ("", [2.0]))])?
  Ok((p.show("\\Omega", [panel])?, p.to_svg(paper)?, p.show("strict", [strict])?))
}
fn main() effects { Console } {
  let (shown, paper, strict) = figures().unwrap()
  println(shown)
  println(strict)
  println(paper)
}
"##;

#[test]
fn json_figures_carry_visible_geometry_and_plain_labels() {
    let out = run(FIGURES, &["--target", "interpreter"], None);
    let mut lines = out.lines();
    let shown: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(shown["title"], "Ω");
    let panel = &shown["panels"][0];
    assert_eq!(panel["x"]["label"], "Δ E (s)");
    assert_eq!(panel["y"]["label"], "a/b");
    let series = &panel["series"];
    assert_eq!(series[0]["name"], "k\u{302}");
    assert_eq!(series[0]["x"], serde_json::json!([0.0, 2.0, 3.0]));
    assert_eq!(
        series[0]["paths"],
        serde_json::json!([[[0.0, 2.0], [1.0, 1.0]], [[3.0, 4.0], [1.0, 1.0]]])
    );
    assert_eq!(series[1]["y"], serde_json::json!([2.0]));
    assert_eq!(series[1]["values"], serde_json::json!([5.0]));
    assert_eq!(series[2]["x"], serde_json::json!([]));
    // A strict figure keeps the JSON it had before ADR 0388.
    assert_eq!(
        lines.next().unwrap(),
        r#"{"panels":[{"log_x":false,"log_y":false,"series":[{"edges":[],"kind":"line","name":"s","x":[1.0],"x_unit":"","y":[2.0],"y_unit":""}],"x":{"high":4.0,"intervals":4,"label":"x","low":0.0},"y":{"high":4.0,"intervals":4,"label":"y","low":0.0}}],"shiki_plot":1,"title":"strict"}"#
    );
    let paper: String = lines.collect();
    let line = paper
        .split("class='line' d='")
        .nth(1)
        .and_then(|s| s.split('\'').next())
        .unwrap();
    assert_eq!(line.matches('M').count(), 2, "{line}");
    assert!(paper.contains("Δ E") && !paper.contains('\\'), "{paper}");
}
