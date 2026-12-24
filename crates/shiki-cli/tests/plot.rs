use serde_json::Value;
use std::{fs, process::Command};

fn notebook(source: &str, flags: &[&str]) -> String {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("demo.shiki"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .args(["notebook", "demo.shiki"])
        .args(flags)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn notebook_chart_and_approval_rules() {
    let source = include_str!("../../../examples/plot/notebook.shiki");
    let source = format!("{source}\nfn show() effects {{ Console }} {{ println(counts()) }}");
    let run = |flags: &[&str]| serde_json::from_str::<Value>(&notebook(&source, flags)).unwrap();
    let report = run(&[]);
    let cells = &report["cells"];
    assert_eq!(cells.as_array().unwrap().len(), 2);
    assert_eq!(cells[0]["name"], "counts");
    let chart: Value = serde_json::from_str(cells[0]["value"].as_str().unwrap()).unwrap();
    assert_eq!(
        chart["panels"][0]["series"][0]["y"],
        serde_json::json!([2.0, 5.0, 2.0, 2.0])
    );
    assert_eq!(cells[1]["status"], "approval_required");
    assert_eq!(cells[1]["dependencies"][0], "counts");
    let approved = run(&["--approve", "show"]);
    assert_eq!(
        approved["cells"][1]["stdout"].as_str().unwrap().trim(),
        cells[0]["value"].as_str().unwrap()
    );
    let html = notebook(&source.replace("標本", "</script><img>"), &["--html"]);
    assert!(html.contains("renderNotebook"));
    assert_eq!(html.matches("</script>").count(), 1);
    assert!(!html.contains("<img>"));
    assert!(html.contains("approval_required"));
}

#[test]
fn svg_export_and_interactive_view_share_axes_and_data() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/plot");
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("files.json");
    fs::write(&policy, r#"{"create_root":"."}"#).unwrap();
    let run = |file: &str| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(root)
            .args(["run", file, "--policy"])
            .arg(&policy)
            .args(["--", "result.svg"])
            .output()
            .unwrap()
    };
    let interactive = run("main.shiki");
    let tree: Value = serde_json::from_slice(&interactive.stdout).unwrap();
    assert_eq!(tree["panels"][0]["series"][1]["x"][5], 0.05);
    assert_eq!(tree["panels"][0]["series"][1]["y"][5], 2.62);
    assert!(run("save.shiki").status.success());
    let svg = fs::read_to_string(dir.path().join("result.svg")).unwrap();
    for p in tree["panels"].as_array().unwrap() {
        for key in ["x", "y"] {
            assert!(svg.contains(p[key]["label"].as_str().unwrap()));
        }
    }
    assert_eq!(svg.matches("<title>測定値").count(), 6);
    assert!(!run("save.shiki").status.success());
}

fn export(source: &str, path: &std::path::Path, dpi: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/plot"))
        .args(["plot", source, "-o"])
        .arg(path)
        .args(["--dpi", dpi])
        .output()
        .unwrap()
}

#[test]
fn physical_svg_snapshot_and_grid_features() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("figure.svg");
    let result = export("publication.shiki", &output, "600");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!export("grid.shiki", &output, "600").status.success());
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        include_str!("fixtures/publication.svg").trim_end()
    );
    let grid = dir.path().join("grid.svg");
    assert!(export("grid.shiki", &grid, "600").status.success());
    let svg = fs::read_to_string(&grid).unwrap();
    assert!(svg.contains("width='183mm'"));
    for fragment in [
        ">a</text>",
        ">b</text>",
        "Voltage (V)",
        "Current (A)",
        "class='inset'",
        "class='heat'",
        "stroke='#2166AC'",
        "stroke='#B2182B'",
        "stroke-dasharray='4 2 1 2'",
    ] {
        assert!(svg.contains(fragment), "{fragment}");
    }
    assert_eq!(svg.matches("class='contour'").count(), 3);
    assert_eq!(svg.matches("class='colorbar'").count(), 10);
    assert_eq!(svg.matches("class='frame'").count(), 3);
}

#[test]
fn export_replaces_existing_output_only_with_force() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("chart.svg");
    fs::write(&target, "old").unwrap();
    let refused = export("publication.shiki", &target, "600");
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("output already exists; pass --force to replace it")
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "old");
    let forced = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/plot"))
        .args(["plot", "publication.shiki", "--force", "-o"])
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert!(fs::read_to_string(&target).unwrap().starts_with("<svg"));
    let directory = dir.path().join("dir.svg");
    fs::create_dir(&directory).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/plot"))
        .args(["plot", "publication.shiki", "--force", "-o"])
        .arg(&directory)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(directory.is_dir());
}

#[test]
fn export_rejects_invalid_options_and_forged_graphics() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("chart.svg");
    assert!(
        !export("publication.shiki", &target, "2401")
            .status
            .success()
    );
    assert!(!export("publication.shiki", &target, "0").status.success());
    assert!(!export("main.shiki", &target, "600").status.success());
    assert!(!target.exists());
    let input = serde_json::json!({
        "shiki_plot":2,"width_mm":89.0,"height_mm":65.0,"font":"Arial","title":"<img>",
        "shapes":[{"Path":["line","M0 0H10","#00aaaa",1.0,"solid",1.0]}]
    });
    let render = |v: &Value| shiki_interpreter::render_plot_json(&v.to_string());
    assert!(render(&input).unwrap().0.contains("&lt;img&gt;"));
    for (i, attr) in [
        (0, "a' onclick='foo"),
        (1, "M0 0'/><x>"),
        (2, "url(file:///tmp/x)"),
        (4, "url(x)"),
    ] {
        let mut bad = input.clone();
        bad["shapes"][0]["Path"][i] = serde_json::json!(attr);
        assert!(render(&bad).is_err());
    }
    let mut bad = input;
    bad["font"] = serde_json::json!("Foo' onclick='x");
    assert!(render(&bad).is_err());
}

#[test]
#[ignore = "requires inkscape, fonts, poppler-utils and ImageMagick"]
fn print_exports_embed_fonts_and_preserve_physical_size() {
    let dir = tempfile::tempdir().unwrap();
    let output = |ext: &str, dpi: &str| {
        let target = dir.path().join(format!("figure.{ext}"));
        let out = export("publication.shiki", &target, dpi);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        target
    };
    let inspect = |tool: &str, args: &[&str], target: &std::path::Path| {
        let out = Command::new(tool)
            .env("LC_ALL", "C")
            .args(args)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let pdf = output("pdf", "600");
    let info = inspect("pdfinfo", &[], &pdf);
    let page: Vec<_> = info
        .lines()
        .find_map(|line| line.strip_prefix("Page size:"))
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(page[3], "pts");
    for (index, mm) in [(0, 89.0), (2, 65.0)] {
        let points = page[index].parse::<f64>().unwrap();
        assert!((points - mm * 72.0 / 25.4).abs() < 0.01, "{points}");
    }
    let fonts = inspect("pdffonts", &[], &pdf);
    let rows: Vec<_> = fonts.lines().skip(2).collect();
    assert!(!rows.is_empty());
    for line in rows {
        assert_eq!(line.split_whitespace().rev().nth(4), Some("yes"), "{line}");
    }
    // The snapshot fixes the SVG font at 7 pt. Check that the PDF's text
    // boxes retain the same point size after conversion.
    let text = inspect("pdftohtml", &["-xml", "-stdout", "-zoom", "1"], &pdf);
    assert!(text.contains("size=\"7\""), "{text}");
    let eps = fs::read(output("eps", "600")).unwrap();
    assert!(eps.starts_with(b"%!PS-Adobe-"));
    for (ext, dpi) in [("png", 600), ("tiff", 720)] {
        let img = output(ext, &dpi.to_string());
        let desc = inspect("identify", &["-format", "%m %w %h %x %y %U"], &img);
        let fields: Vec<_> = desc.split_whitespace().collect();
        assert_eq!(fields[0], ext.to_ascii_uppercase());
        let scale = match fields[5] {
            "PixelsPerInch" => 1.0,
            "PixelsPerCentimeter" => 2.54,
            _ => panic!("{desc}"),
        };
        for i in [3, 4] {
            assert!(
                (fields[i].parse::<f64>().unwrap() * scale - f64::from(dpi)).abs() < 0.1,
                "{desc}"
            );
        }
        for (index, mm) in [(1, 89.0), (2, 65.0)] {
            assert!(
                (fields[index].parse::<f64>().unwrap() - mm * f64::from(dpi) / 25.4).abs() <= 0.51,
                "{desc}"
            );
        }
    }
}

#[test]
fn scene_geometry_escaping_and_font_limits() {
    let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))
        .args([
            "run",
            "plot_scene.shiki",
            "--frontend",
            "stage0",
            "--target",
            "interpreter",
            "--no-cache",
        ])
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn parse_svg_reads_figures_above_the_former_limits() {
    let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))
        .args(["run", "plot_dense.shiki", "--target", "interpreter"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).trim_end(),
        "Ok(67200)",
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
