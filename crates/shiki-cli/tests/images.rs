use std::{fs, process::Command};

#[test]
fn bytes_follow_the_existing_roots_and_never_replace_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("in")).unwrap();
    fs::create_dir(root.join("out")).unwrap();
    fs::write(
        root.join("policy.json"),
        r#"{"read_root":"in","create_root":"out"}"#,
    )
    .unwrap();
    let run = |source: &str, policy: bool| {
        fs::write(root.join("main.shiki"), source).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(root).args(["run", "main.shiki"]);
        if policy {
            cmd.args(["--policy", "policy.json"]);
        }
        cmd.output().unwrap()
    };
    let generate = r#"
import std.image as img
async fn main() -> Result[Unit,String] effects { Async, FileSystem } {
  let rgb = img.rgb(1,1,[5,10,15])?
  await Fs.write_bytes("test.jpg",img.jpeg(rgb)?)
}
"#;
    assert!(!run(generate, false).status.success());
    let out = run(generate, true);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!run(generate, true).status.success());
    assert!(
        !run(&generate.replace("test.jpg", "../outside"), true)
            .status
            .success()
    );
    assert!(
        !run(
            &generate
                .replace("img.jpeg(rgb)?", "[256] ")
                .replace("test.jpg", "bad"),
            true
        )
        .status
        .success()
    );
    assert!(!root.join("out/bad").exists());
    fs::rename(root.join("out/test.jpg"), root.join("in/from.jpg")).unwrap();
    let thumbnail = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/thumbnail.shiki"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(root)
        .args([
            "run",
            thumbnail,
            "--policy",
            "policy.json",
            "--",
            "from.jpg",
            "to.png",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = fs::read(root.join("out/to.png")).unwrap();
    assert!(raw.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&raw[16..24], &[0, 0, 0, 32, 0, 0, 0, 32]);
    let missing = run(&generate.replace("Async, FileSystem", "Async"), true);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("SHK-E001"));
}

#[test]
fn image_formats_and_halo_filters() {
    for (name, expected) in [
        ("image_tiles", "tiles ok\n"),
        ("image_png", "png ok\n"),
        ("image_webp_gif", "webp and gif ok\n"),
        ("image_formats", "formats ok\n"),
        ("image_edges", "edges ok\n"),
    ] {
        let file = format!("tests/fixtures/wasm_compute/{name}.shiki");
        for target in ["interpreter", "native", "js", "wasm-gc"] {
            if matches!(target, "js" | "wasm-gc")
                && Command::new("node").arg("--version").output().is_err()
            {
                continue;
            }
            // The Stage 0 WasmGC emitter has no zlib builtin. The direct
            // Wasm suite runs every fixture on all three Wasm targets.
            if target == "wasm-gc" && matches!(name, "image_png" | "image_formats" | "image_edges")
            {
                continue;
            }
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
            cmd.current_dir(env!("CARGO_MANIFEST_DIR"))
                .args(["run", &file, "--target", target]);
            if name == "image_tiles" && matches!(target, "native" | "wasm-gc") {
                cmd.args(["--pipeline", "core"]);
            }
            let result = cmd.output().unwrap();
            assert!(result.status.success(), "{name} {target}: {result:?}");
            assert_eq!(result.stdout, expected.as_bytes(), "{name} {target}");
        }
    }
}

/// ADR 0467 and 0468. JavaScript runs the JPEG codec, the array conversions of
/// std.numpy and the TIFF regions of the other targets, with the same bytes.
#[test]
fn jpeg_and_array_conversion_match_on_every_target() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    fs::write(
        &file,
        r#"
import std.image as im
import std.numpy as np
import std.tiff as tiff
import std.hash as hash

fn main() -> Result[Unit, String] effects { Console } {
  println(im.codec_support(im.Jpeg))
  let mut rgb: Array[Int] = []
  for i in 0..<20 * 12 * 3 { rgb = rgb.push((i * i / 5 + i % 11) % 256) }
  let a = im.from_bytes(20, 12, im.Rgb8, Bytes.from_array(rgb)?)?
  let data = im.encode_format(a, im.Jpeg, im.encode_options())?
  println((data.len(), hash.crc32(data), data == im.jpeg(a)?, im.detect_format_bytes(data)? == im.Jpeg))
  println(im.inspect(data)?)
  let b = im.decode_format(data, im.Jpeg, im.decode_options())?
  println((b.width, b.height, hash.crc32(b.pixels), b.pixels == im.decode(data)?.pixels))
  println(im.decode_format([255, 216, 255, 224], im.Jpeg, im.decode_options()).map(fn(x) { x.width }))
  println(im.encode_format(a, im.Jpeg, im.EncodeOptions { quality: Some(50), ..im.encode_options() }))
  println(im.decode_format(data, im.Png, im.decode_options()).map(fn(x) { x.width }))
  let gray = im.from_bytes(2, 2, im.Gray16, Bytes.from_array([1, 2, 3, 4, 5, 6, 7, 255])?)?
  let array = np.from_image(gray)?
  println(array.to_values())
  println(np.to_image(array.transpose()?, im.Gray16)?.data.to_array())
  println(np.to_image(np.array([0.5], [1, 1])?, im.Gray8).map(fn(x) { x.width }))
  let page = tiff.image(3, 2, 1, 16, tiff.Unsigned, [1.0, 2.0, 3.0, 4.0, 5.0, 65535.0])?
  let pages = tiff.encode([page, page], tiff.Deflate, tiff.LittleEndian)?
  println(tiff.decode_page(pages, 1)?.data)
  println(tiff.decode_roi(pages, 1, 1, 0, 2, 2)?.page.data)
  Ok(())
}
"#,
    )
    .unwrap();
    let run = |target: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .arg(&file)
            .args(["--target", target])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let expected = run("interpreter");
    assert!(expected.contains("can_decode: true, can_encode: true"));
    assert_eq!(run("native"), expected, "native");
    if Command::new("node").arg("--version").output().is_ok() {
        assert_eq!(run("js"), expected, "js");
    }
}

/// Every pixel loop must stay linear on the host Core route, which has no
/// Stage 2 optimizer. A copy per write needs minutes at this size.
#[test]
fn core_js_round_trips_256_pixel_images_without_copying_per_pixel() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let gray =
        "let a = im.from_bytes(256, 256, im.Gray8, Bytes.from_array(Array.filled(65536, 127))?)?
  let g = im.encode_gif(a, im.encode_options())?
  println(im.decode_gif(g, im.decode_options())?.pixels.len())";
    let webp = |quality: &str| {
        format!(
            "let mut buf = ByteBuf.with_capacity(196608)
  for y in 0..<256 {{
    for x in 0..<256 {{ buf = buf.push(x)?.push(y)?.push(x * y / 7 & 255)? }}
  }}
  let a = im.from_bytes(256, 256, im.Rgb8, buf.to_bytes())?
  let o = im.EncodeOptions {{ quality: {quality}, colors: None, alpha_threshold: None }}
  println(im.decode_webp(im.encode_webp(a, o)?, im.decode_options())?.pixels.len())"
        )
    };
    for (name, body) in [
        ("gif", gray.to_owned()),
        ("lossless", webp("None")),
        ("lossy", webp("Some(75)")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (src, js) = (dir.path().join("a.shiki"), dir.path().join("a.mjs"));
        let text = format!(
            "import std.image as im\nfn main() -> Result[Unit, String] effects {{ Console }} {{\n  {body}\n  Ok(())\n}}\n"
        );
        fs::write(&src, text).unwrap();
        let build = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env_remove("SHIKI_STAGE2_BIN")
            .arg("build")
            .arg(&src)
            .args(["--target", "js", "--pipeline", "core", "-o"])
            .arg(&js)
            .output()
            .unwrap();
        assert!(build.status.success(), "{name}: {build:?}");
        let run = Command::new("node")
            .args([
                "-e",
                "require('node:child_process').execFileSync(process.execPath, [process.argv[1]], {stdio:'inherit', timeout:30000})",
            ])
            .arg(&js)
            .output()
            .unwrap();
        assert!(run.status.success(), "{name}: {run:?}");
        assert_eq!(run.stdout, b"196608\n", "{name}");
    }
}

#[test]
fn core_js_writes_large_f32_tiles_in_scanline_order() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("tiles.shiki");
    let js = dir.path().join("tiles.mjs");
    let trace = dir.path().join("trace.json");
    fs::write(
        &src,
        r#"
import std.image as im

fn main() effects { Console } {
  let mut buf = ByteBuf.with_capacity(256 * 256 * 4)
  for y in 0..<256 {
    for x in 0..<256 {
      buf = buf.push(x).unwrap().push(y).unwrap().push(128).unwrap().push(63).unwrap()
    }
  }
  let src = im.from_bytes(256, 256, im.F32, buf.to_bytes()).unwrap()
  let grid = im.tiles(256, 256, 31, 29, 2).unwrap()
  let out = im.map_tiles(src, grid, im.Replicate, fn(tile: im.Image) { Ok(tile) }).unwrap()
  assert out.data == src.data && out.pixels == src.pixels
  println(out.data.len())
}
"#,
    )
    .unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .arg("build")
        .arg(src)
        .args(["--target", "js", "--pipeline", "core", "-o"])
        .arg(&js)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let route: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    assert_eq!(route["actualRoute"], "core");
    // Bound execution separately from compilation. Copying the entire
    // destination per byte takes minutes even on much smaller images.
    let run = Command::new("node")
        .args([
            "-e",
            "require('node:child_process').execFileSync(process.execPath, [process.argv[1]], {stdio:'inherit', timeout:30000})",
        ])
        .arg(js)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"262144\n");
}
