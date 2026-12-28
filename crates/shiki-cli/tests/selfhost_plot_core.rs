//! ADR 0388: accessors, limits, gaps, clipping and MathText of std.plot give
//! the same output in the interpreter and through Native Core, which must not
//! fall back. Native Core cannot lower Json.encode or Plot.paper, so the JSON
//! figures are checked in the interpreter only, show also on its Core pipeline.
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
        .env("SHIKI_CACHE_DIR", dir.path().join("cache"))
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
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
        let path = std::env::var_os("SHIKI_TEST_STAGE2").map_or_else(
            || {
                let seed = dir
                    .path()
                    .join(format!("stage{}", std::env::consts::EXE_SUFFIX));
                stage1::build(&seed);
                seed
            },
            |p| std::fs::canonicalize(p).expect("SHIKI_TEST_STAGE2"),
        );
        Some(path)
    };
    #[cfg(shiki_embedded_stage2)]
    let stage: Option<std::path::PathBuf> = None;
    for (source, passed) in [
        (include_str!("fixtures/plot_series.shiki"), 9),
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
  // publication counts the samples as given, not the ones left in the frame.
  let long = Array.filled(262145, 9.0)
  let block = Array.filled(262144, 9.0)
  let over = p.trace(p.scatter("over", ("", long), ("", long)).with_clip())
  assert p.publication("", p.nature(), [p.tile(p.axes(x, y, [over]))]) == Err("series 'over' has 262145 points; a series holds 1 to 262144 points")
  let full = p.trace(p.scatter("full", ("", block), ("", block)).with_clip())
  let total = Err("a panel holds at most 2097152 points in total")
  assert p.publication("", p.nature(), [p.tile(p.axes(x, y, Array.filled(9, full)))]) == total
  let inset = Some(p.axes(x, y, [full]))
  assert p.publication("", p.nature(), [p.Tile { axes: p.axes(x, y, Array.filled(8, full)), label: "", inset }]) == total
  // Gaps alone keep the strict baseline and frame.
  let high = p.Axis { label: "y", low: 1.0, high: 2.0, intervals: 2 }
  let one = p.bar("b", ("", [1.0]), ("", [1.5]))
  let draw = fn(a: p.Axis, b: p.Axis, s: p.Series) { p.publication("", p.nature(), [p.tile(p.axes(a, b, [p.trace(s)]))]) }
  assert draw(x, high, one.with_gaps()) == Err("bar axis must contain zero") && draw(x, high, one.with_clip()).is_ok()
  let bins = p.histogram("h", ("", [0.0, 0.5, 1.5, 2.0]), 2)?
  let narrow = p.Axis { label: "x", low: 0.5, high: 1.5, intervals: 2 }
  let counts = p.Axis { label: "n", low: 0.0, high: 4.0, intervals: 2 }
  assert draw(narrow, counts, bins.with_gaps()) == Err("histogram outside axis limits") && draw(narrow, counts, bins.with_clip()).is_ok()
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
    assert_eq!(series[1]["clip"], true);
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

const GROUPED: &str = r##"
import std.plot as p
fn main() effects { Console } {
  let x = p.Axis { label: "x", low: 0.0, high: 2.0, intervals: 2 }
  let bar = p.bar("b", ("", [1.0]), ("", [1.0]))
  for n in [2, 16, 20, 128] { println(p.show("bars", [p.panel(x, x, Array.filled(n, bar)).unwrap()]).unwrap()) }
  let line = p.line("\"l\"", ("", [0.0, 1.0, 0.0 / 0.0, 1.0, 3.0]), ("", [1.0, 1.0, 1.0, 1.0, 1.0]))
  println(p.show("a\nb", [p.panel_with(x, x, [line, bar], p.PanelOptions { log_x: false, log_y: false, gaps: true, clip: true }).unwrap()]).unwrap())
}
"##;

// Runs the shipped viewer on a DOM that only records elements.
const VIEWER: &str = r##"
import {readFileSync} from 'node:fs'
import {readPlot, renderPlot} from './plot.mjs'
let made = []
class El {
  constructor(tag) { this.tag = tag; this.style = {removeProperty() {}}; this.attrs = {}; made.push(this) }
  append() {}
  replaceChildren() {}
  setAttribute(k, v) { this.attrs[k] = v }
  getBoundingClientRect() { return {width: 580} }
}
globalThis.document = {createElement: t => new El(t), createElementNS: (_, t) => new El(t)}
const check = (ok, what) => { if (!ok) throw new Error(what) }
const lines = readFileSync('figures.txt', 'utf8').trim().split(/\r?\n/)
for (const [i, n] of [2, 16, 20, 128].entries()) {
  made = []
  renderPlot(new El('div'), readPlot(lines[i]))
  const bars = made.filter(e => e.tag === 'rect').map(e => e.attrs)
  check(bars.length === n, n + ' series drew ' + bars.length)
  let end = -Infinity
  for (const b of bars) {
    check(b.width > 0 && b.x >= end, n + ' series: ' + JSON.stringify(b))
    end = b.x + b.width
  }
}
made = []
renderPlot(new El('div'), readPlot(lines[4]))
check(made.filter(e => e.tag === 'polyline').length === 2, 'gap and clip')
// The baseline rule follows the clip flag. Gaps alone also set paths.
const f = JSON.parse(lines[0])
f.panels[0].y.low = 0.5
const read = extra => { for (const s of f.panels[0].series) Object.assign(s, extra); return readPlot(JSON.stringify(f)) }
check(!read({}) && !read({paths: []}) && !read({clip: 1}) && !read({clip: false}) && read({clip: true}), 'clip flag')
"##;

#[test]
fn the_viewer_keeps_grouped_bars_apart() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node not found; skipping the viewer check");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("plot.mjs", include_str!("../src/plot.mjs")),
        ("check.mjs", VIEWER),
        (
            "figures.txt",
            // Json.encode on Core takes plain records only, so show must
            // not depend on the fallback to the older pipeline.
            &run(
                GROUPED,
                &["--target", "interpreter", "--pipeline", "core"],
                None,
            ),
        ),
    ] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let out = Command::new("node")
        .current_dir(dir.path())
        .arg("check.mjs")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
