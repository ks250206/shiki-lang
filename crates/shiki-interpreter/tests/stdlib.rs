use shiki_interpreter::{check, standard_module, with_standard_module};
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(src: &str) {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "");
}

#[test]
fn imports_preserve_local_sources_and_io_errors() {
    for path in [
        "std.nn",
        "std.special",
        "std.fft",
        "std.ffi",
        "std.js",
        "std.integrate",
        "std.autodiff",
    ] {
        assert_eq!(
            with_standard_module(path, Ok("local".into())).unwrap(),
            "local"
        );
        assert_eq!(
            with_standard_module(path, Err(ErrorKind::PermissionDenied.into()))
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        let source = with_standard_module(path, Err(ErrorKind::NotFound.into())).unwrap();
        assert_eq!(standard_module(path), Some(source.as_str()));
        assert!(source.starts_with(&format!("module {path}\n")));
    }
    assert!(standard_module("std.unknown").is_none());
}

#[test]
fn optimizers_modes_and_weight_validation() {
    verify(
        r#"
import std.nn as nn
fn main() {
  let x = [2.0, 3.0]
  assert nn.uniform(42, 6) == nn.uniform(42, 6)
  assert nn.uniform(0, 6).is_err()
  assert nn.dense(x,[1.0,2.0,3.0,4.0],[-1.0,1.0]).unwrap_or([]) == [10.0,17.0]
  assert nn.dense(x,[1.0],x).is_err()
  assert nn.dropout(x,0.5,None).unwrap_or([]) == x
  assert nn.dropout(x,0.5,Some(42)).unwrap_or([]) == [0.0,6.0]
  assert nn.dropout(x,1.0,None).is_err()
  assert nn.dropout([1.0e308],0.5,Some(40000)).is_err()
  assert nn.dropout([(-1.0).sqrt()],0.5,None).is_err()
  assert nn.mse(x,[1.0,1.0]).unwrap_or(0.0) == 2.5
  assert nn.sgd(x,[1.0,-1.0],0.5).unwrap_or([]) == [1.5,3.5]
  assert nn.sgd(x,[1.0],0.5).is_err()
  let state = nn.adam(x)
  let first = nn.step(state, [2.0,-2.0],0.1).unwrap_or(state)
  assert (first.weights[0] - 1.9).abs() < 1.0e-8
  assert nn.step(first,x,0.0).is_err()
  assert nn.encode(x,[65536,65536]).is_err()
  let saved = nn.encode(x,[1,1]).unwrap_or("")
  assert nn.decode(saved,[1,2]).is_err()
  assert nn.decode("{\"dtype\":\"F32\",\"layers\":[1,1],\"weights\":[2,3]}",[1,1]).is_err()
  assert nn.decode(saved,[1,1]).unwrap_or([]) == x
}
"#,
    );
}

#[test]
fn numerical_domains_and_convergence() {
    verify(
        r#"
import std.numeric as num
fn main() {
  let f = fn(x: F64) { x * x }
  assert num.simpson(f, 1.0, 0.0, 10).unwrap_or(0.0) < -0.33
  assert num.simpson(f, 0.0, 1.0, 3).is_err()
  assert num.rk4(fn(t: F64,y: F64) { y },0.0,1.0,1.0,0).is_err()
  assert num.minimize(f, 0.0, 1.0, 1.0e-80).is_err()
  assert num.minimize(fn(x: F64) { 1.0 / (x - 0.5) }, 0.0, 1.0, 1.0).is_err()
  assert num.minimize(fn(x: F64) { if x == 0.5 { 0.0 } else { (-1.0).sqrt() } }, 0.0, 1.0, 1.0).unwrap_or(0.0) == 0.5
  assert num.interpolate([1.0,1.0],[2.0,3.0],1.0).is_err()
  assert num.interpolate([0.0,1.0],[2.0,3.0],2.0).is_err()
  assert num.csr_mul([0,3,1],[0],[1.0],[1.0]).is_err()
  assert num.csr_mul([0,1],[-1],[1.0],[1.0]).is_err()
}
"#,
    );
}

#[test]
fn training_only_scaler_and_held_out_samples() {
    verify(
        r#"
import std.ml as ml
fn run() -> Result[Bool,String] {
  let mut count = [0,0,0,0,0,0,0]
  for i in 0..<3 {
    let part = ml.fold(7,3,i,9)?
    assert part.train.len() + part.test.len() == 7
    for j in part.test {
      for k in part.train { assert j != k }
      count[j] += 1
    }
  }
  assert count == [1,1,1,1,1,1,1]
  let data = [1000000001.0,1000000002.0,1000000004.0]
  let fit = ml.linear(data,data)?
  for v in data { assert (ml.predict(fit,v) - v).abs() < 1.0e-6 }
  let s = ml.scaler(ml.select([1.0,3.0,10000.0],[0,1])?)?
  assert s.mean == 2.0 && s.scale == 1.0 && ml.transform(s,10000.0) == 9998.0
  let m = ml.scores([1.0,1.0,0.0,0.0],[1.0,0.0,0.0,1.0])?
  assert m.precision == 0.5 && m.recall == 0.5 && m.f1 == 0.5 && m.accuracy == 0.5
  assert ml.scaler([1.0,1.0]).is_err()
  assert ml.logistic([1.0,2.0],[0.0,2.0],0.1,10).is_err()
  assert ml.split(3,3,1).is_err()
  assert ml.fold(4,2,2,1).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn structured_formats_check_shapes_limits_and_custom_adapters() {
    verify(
        r#"
import std.serde as serde
struct Row { id: Int }
fn toml(s: String) -> Result[Row, String] { Toml.decode(s) }
fn yaml(s: String) -> Result[Row, String] { Yaml.decode(s) }
struct Optional { value: Option[F64] }
struct Batch { rows: Array[Optional] }
fn optional(s: String) -> Result[Optional,String] { Toml.decode(s) }
fn batch(s: String) -> Result[Batch,String] { Toml.decode(s) }
fn encode(x: Int) -> Result[String,String] { Ok("ID=" + x.to_string()) }
fn extract(row: Row) -> Result[Int,String] { Ok(row.id) }
fn main() {
  let row = Row { id: 3 }
  assert toml("id = 3").unwrap_or(Row { id: 0 }) == row
  assert yaml("id: 3").unwrap_or(Row { id: 0 }) == row
  assert toml("id = 3\nid = 4").is_err()
  assert yaml("id: 3\nid: 4").is_err()
  assert yaml("id: &ref 3").is_err()
  assert yaml("id: 1\n---\nid: 2").is_err()
  assert yaml("id: 1\nextra: 2").is_err()
  assert yaml("id: \"3\"").is_err()
  assert yaml("id: .inf").is_err()
  assert optional("value = nan").is_err()
  assert optional("value = +inf").is_err()
  assert optional("value = 2024-02-29").is_err()
  assert batch("[[rows]]\nvalue = -inf").is_err()
  assert optional("value = 1.5").is_ok()
  assert optional("").is_ok()
  assert toml("id = true").is_err()
  assert serde.encode(row,extract,encode).unwrap_or("") == "ID=3"
}
"#,
    );
}

#[test]
fn date_ranges_offset_round_trips_and_local_time_disambiguation() {
    verify(
        r#"
import std.time as time
fn run() -> Result[Bool, String] {
  assert time.date("2000-02-29").is_ok()
  assert time.date("1900-02-29").is_err()
  assert time.date("2024-04-31").is_err()
  assert time.parse("2024-01-01T12:30:00").is_err()
  // Issue #220: up to 9 fractional digits, truncated to milliseconds.
  assert time.parse("2024-01-01T12:30:00.1239Z")?.millis % 1000 == 123
  assert time.parse("2024-01-01T12:30:00.1234567891Z").is_err()
  assert time.parse("2024-01-01T12:30:60Z").is_err()
  let t = time.parse("1970-01-01T08:59:59.999+09:00")?
  assert t.millis == -1
  assert time.parse(time.format(t,"Asia/Kolkata")?)? == t
  assert time.format(t,"Invalid/City").is_err()
  let local = time.resolve("2024-02-29T12:00:00","Asia/Tokyo")?
  match local {
    time.Unique(instant) => { assert time.format(instant,"UTC")? == "2024-02-29T03:00:00Z" },
    _ => return Ok(false),
  }
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
    verify(
        include_str!("../../../examples/daylight.shiki")
            .replace("println(check())", "assert check().unwrap_or(0) == 3600000")
            .as_str(),
    );
}

#[test]
fn locale_fallback_uses_the_selected_resource_plural_rule() {
    verify(
        r#"
import std.i18n as tr
fn run() -> Result[Bool,String] {
  let en = tr.locale("en-GB")?
  let ja = tr.locale("ja-JP")?
  let messages = [tr.Message { tag: "en", key: "count", one: "reading", other: "readings" }]
  assert tr.translate(messages, ja, en, "count", 1)? == "reading"
  assert tr.translate(messages, en, ja, "count", 0)? == "readings"
  assert tr.translate(messages, ja, en, "unknown", 1).is_err()
  assert tr.currency(en,-1250.0,"USD")? == "-$1,250.00"
  assert tr.currency(ja,1250.0,"JPY")? == "¥1,250"
  assert tr.number(ja,-123.4,2)? == "-123.40"
  assert tr.locale("zz-ZZ").is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn standalone_lowering_and_effect_checks_are_explicit() {
    let program = shiki_syntax::parse("fn main() { let x = Toml.encode(1) }").unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.runtime_features(), ["formats"]);
    let lowered = checked.lower().unwrap();
    assert!(lowered.contains("standard::formats::convert"));
    assert!(!lowered.contains("use jiff") && !lowered.contains("use image"));
    let plain = shiki_syntax::parse("fn main() {}").unwrap();
    assert!(check(&plain).unwrap().runtime_features().is_empty());
    let asynchronous = shiki_syntax::parse(
        "async fn main() effects { Async, Clock } { let x = await Clock.now_millis() }",
    )
    .unwrap();
    let lowered = check(&asynchronous).unwrap().lower().unwrap();
    // A task handler can answer the operation, so it goes through `hosted`
    // before reaching the real clock (ADR 0183).
    assert!(lowered.contains("hosted(\"Clock.now_millis\","));
    assert!(lowered.contains("portable::clock)"));
    let program = shiki_syntax::parse(
        "async fn main() effects { Async } { let x = await Clock.now_millis() }",
    )
    .unwrap();
    assert_eq!(check(&program).err().unwrap().code, "SHK-E001");
}

#[test]
fn raster_validates_shape_and_applies_zero_padded_convolution() {
    verify(
        r#"
import std.image as img
fn run() -> Result[Bool,String] {
  assert img.rgb(65536,65536,[]).is_err()
  assert img.rgb(1,1,[0,0]).is_err()
  assert img.rgb(1,1,[0,0,0,0]).is_err()
  assert img.rgb(1,1,[0,-1,0]).is_err()
  assert img.decode([0,1,2]).is_err()
  let source = img.rgb(2,1,[10,20,30,40,50,60])?
  let shift = img.convolve(source,[0.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0])?
  assert shift.pixels == [0,0,0,10,20,30]
  let gain = img.convolve(source,[0.0,0.0,0.0,0.0,10.0,0.0,0.0,0.0,0.0])?
  assert gain.pixels == [100,200,255,255,255,255]
  assert img.convolve(source,[1.0]).is_err()
  assert img.convolve(source,[0.0,0.0,0.0,0.0,1.0e308,0.0,0.0,0.0,0.0]).is_err()
  assert img.crop(source,1,0,2,1).is_err()
  assert img.crop(source,-1,0,1,1).is_err()
  assert img.resize(source,257,256).is_err()
  assert img.normalized(source,2,1).is_err()
  let kernel = [0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,0.0]
  assert kernel.grad(fn(p: Array[F64]) { let ignored = img.convolve(source,p); p[0] }).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn png_transparency_and_pixel_budgets_are_checked_on_decode() {
    use image::{ImageFormat, RgbaImage};
    let png = |w, h| {
        let mut buf = std::io::Cursor::new(Vec::new());
        RgbaImage::new(w, h)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    };
    verify(&format!(
        r#"
import std.image as img
fn main() {{
  let transparent = img.decode({:?})
  assert transparent == img.rgb(1,1,[255,255,255])
  assert img.decode({:?}).is_err()
}}
"#,
        png(1, 1),
        png(257, 256)
    ));
}

#[test]
fn rgb_edits_are_visible_to_transforms_png_and_tile_io() {
    verify(
        r#"
import std.image as im
fn run() -> Result[Unit, String] {
  let mut m = im.rgb(2, 1, [1, 2, 3, 4, 5, 6])?
  m.pixels[0] = 200
  let expected = im.rgb(2, 1, [200, 2, 3, 4, 5, 6])?
  assert m.flip_vertical()? == expected
  assert m.flip_horizontal()?.pixels == [4, 5, 6, 200, 2, 3]
  assert m.rotate90()?.data == expected.data
  assert im.crop(m, 0, 0, 1, 1)?.pixels == [200, 2, 3]
  assert im.decode_exact(im.png_exact(m)?)? == expected
  let grid = im.tiles(2, 1, 1, 1, 0)?
  let t = grid.window(0)?
  let p = im.extract_tile(m, t, im.Replicate)?
  assert p.pixels == [200, 2, 3]
  let changed = im.Image { pixels: [9, 8, 7], ..p }
  assert changed.flip_horizontal()?.data.to_array() == [9, 8, 7]
  assert t.writeback_row(changed, 0)?.1.to_array() == [9, 8, 7]
  let out = im.map_tiles(m, grid, im.Replicate, fn(tile: im.Image) {
    Ok(im.Image { pixels: [tile.pixels[0], 8, 7], ..tile })
  })?
  assert out.pixels == [200, 8, 7, 4, 8, 7] && out.data.to_array() == out.pixels
  let bad = im.Image { pixels: [256, 1, 2], ..p }
  let msg = "byte outside 0..255"
  assert bad.flip_vertical() == Err(msg) && bad.rotate90() == Err(msg)
  assert im.crop(bad, 0, 0, 1, 1) == Err(msg) && im.png_exact(bad) == Err(msg)
  assert im.extract_tile(bad, im.tiles(1, 1, 1, 1, 0)?.window(0)?, im.Reflect) == Err(msg)
  assert t.writeback_row(bad, 0) == Err(msg)
  Ok(())
}
fn main() { run().unwrap() }
"#,
    );
}

#[test]
fn exact_png_preserves_gray16_in_both_directions() {
    use image::{DynamicImage, ImageBuffer, ImageFormat, Luma};
    let samples = vec![0u16, 1, 255, 256, 32767, 32768, 32769, 65535];
    let gray = ImageBuffer::<Luma<u16>, _>::from_raw(4, 2, samples.clone()).unwrap();
    let mut file = std::io::Cursor::new(Vec::new());
    gray.write_to(&mut file, ImageFormat::Png).unwrap();
    let little: Vec<_> = samples.iter().flat_map(|n| n.to_le_bytes()).collect();
    let src = format!(
        r#"
import std.image as im
fn main() -> Result[Unit, String] effects {{ Console }} {{
  let file = {:?}
  let exact = im.decode_exact(file)?
  assert exact.format == im.Gray16 && exact.pixels == {little:?}
  assert exact.data.to_array() == exact.pixels
  let legacy = im.decode(file)?
  assert legacy.format == im.Rgb8 && legacy.pixels[15..<21] == [128, 128, 128, 128, 128, 128]
  let encoded = im.png_bytes(exact)?
  assert im.decode_exact_bytes(encoded)? == exact
  println(encoded.to_array())
  Ok(())
}}
"#,
        file.into_inner()
    );
    let program = load(&src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut output = vec![];
    check(&program).unwrap().run(&mut output).unwrap();
    let encoded: Vec<u8> = serde_json::from_slice(&output).unwrap();
    assert_eq!(&encoded[24..26], &[16, 0]);
    let DynamicImage::ImageLuma16(decoded) = image::load_from_memory(&encoded).unwrap() else {
        panic!("expected a 16-bit grayscale PNG");
    };
    assert_eq!(decoded, gray);
}

#[test]
fn plots_check_quantities_lengths_bins_and_svg_text() {
    verify(
        r#"
import std.plot as plot
fn run() -> Result[Bool,String] {
  let a = plot.Axis { label:"<t>",low:0.0,high:3.0,intervals:3 }
  let x = [Quantity[F64,Second](1.0)].coordinates()
  let v = [Quantity[F64,Volt](2.0)].coordinates()
  let point = plot.scatter("A&B",x,v)
  assert plot.panel(a,a,[point,plot.line("wrong",x,x)]).is_err()
  assert plot.panel(a,a,[point,plot.bar("wrong",v,v)]).is_err()
  assert plot.panel(a,a,[plot.scatter("wrong",x,[1.0,2.0].coordinates())]).is_err()
  assert plot.panel(a,a,[plot.line("nan",x,[(-1.0).sqrt()].coordinates())]).is_err()
  assert plot.histogram("flat",[1.0,1.0].coordinates(),2).is_err()
  assert plot.histogram("bad",[0.0,1.0].coordinates(),0).is_err()
  let p = plot.panel(a,a,[point])?
  let svg = plot.svg("</text>",[p])?
  assert svg.contains("&lt;/text&gt;") && svg.contains("A&amp;B")
  assert svg.contains("Second") && svg.contains("Volt")
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn histogram_edges_survive_single_bins_and_grouped_svg_export() {
    verify(
        r#"
import std.plot as plot
fn run() -> Result[Bool,String] {
  let a = plot.Axis { label:"x", low:0.0, high:4.0, intervals:4 }
  let row = [1.0,3.0].coordinates()
  let one = plot.histogram("A",row,1)?
  let first = plot.panel(a,a,[one])?
  let json = plot.show("one",[first])?
  assert json.contains("\"edges\":[1.0,3.0]")
  let svg = plot.svg("one",[first])?
  assert svg.contains("x='257.000' y='151.000' width='326.000'")
  let group = plot.panel(a,a,[one,one])?
  let grouped = plot.svg("two",[group])?
  assert grouped.contains("x='257.000' y='151.000' width='163.000'")
  assert grouped.contains("x='420.000' y='151.000' width='163.000'")
  let two = plot.histogram("B",row,2)?
  assert plot.panel(a,a,[one,two]).is_err()
  let narrow = plot.Axis { label:"x", low:1.5, high:2.5, intervals:2 }
  assert plot.panel(narrow,a,[one]).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn reversed_axes_mirror_positions_in_svg_and_publication() {
    verify(
        r#"
import std.plot as plot
fn run() -> Result[Bool,String] {
  // XPS convention: binding energy decreases to the right.
  let be = plot.Axis { label:"BE", low:805.0, high:775.0, intervals:6 }
  let forward = plot.Axis { label:"BE", low:775.0, high:805.0, intervals:6 }
  let y = plot.Axis { label:"I", low:0.0, high:10.0, intervals:2 }
  let data = plot.scatter("s", ("eV", [780.0]), ("", [5.0]))
  let reversed = plot.svg("r", [plot.panel(be, y, [data])?])?
  let normal = plot.svg("n", [plot.panel(forward, y, [data])?])?
  // 780 eV sits at 25/30 of the width when reversed and 5/30 otherwise.
  assert reversed.contains("cx='637.333'") && normal.contains("cx='202.667'")
  assert reversed.split(">805.0<")[0].len() < reversed.split(">775.0<")[0].len()
  // Coordinates are checked against the axis range in either direction.
  assert plot.panel(be, y, [plot.scatter("out", ("eV", [770.0]), ("", [1.0]))]).is_err()
  assert plot.panel(plot.Axis { label:"x", low:1.0, high:1.0, intervals:1 }, y, [data]).is_err()
  // Bins drawn on a reversed axis keep a positive SVG width.
  let h = plot.histogram("h", ("eV", [776.0, 780.0, 781.0, 790.0]), 2)?
  let bins = plot.svg("h", [plot.panel(be, y, [h])?])?
  assert !bins.contains("width='-") && bins.contains("<rect")
  // A reversed logarithmic axis is accepted.
  let decades = plot.Axis { label:"f", low:1.0e5, high:1.0e-2, intervals:7 }
  assert plot.panel_scaled(decades, y, [plot.line("z", ("Hz", [1.0, 10.0]), ("", [1.0, 2.0]))], true, false).is_ok()
  // The publication renderer mirrors the same axis.
  let tile = plot.tile(plot.axes(be, y, [plot.trace(data)]))
  let scene = plot.publication("r", plot.nature(), [tile])?
  assert scene.split("[[\"805\"")[0].len() < scene.split("[[\"775\"")[0].len()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn multivariate_models_check_columns_labels_and_shifted_probabilities() {
    verify(
        r#"
import std.ml as ml
fn run() -> Result[Bool,String] {
  let x = [[-1.0,-1.0],[-1.0,1.0],[1.0,-1.0],[1.0,1.0]]
  let y = [2.0,-4.0,6.0,0.0]
  let m = ml.fit_linear(x,y,0.5,3)?
  assert (ml.predict_linear(m,[2.0,3.0])? + 4.0).abs() < 1.0e-10
  assert ml.predict_linear(m,[0.0]).is_err()
  assert ml.fit_linear([[1.0],[2.0,3.0]],[1.0,2.0],0.1,3).is_err()
  assert ml.fit_linear([[1.0],[1.0]],[1.0,2.0],0.1,3).is_err()
  assert ml.fit_linear(x,y,(-1.0).sqrt(),2).is_err()
  assert ml.fit_softmax(x,[0,1,2,-1],3,0.5,2).is_err()
  assert ml.fit_softmax(x,[0,1,1,1],3,0.5,2).is_err()
  let c = ml.fit_softmax(x,[0,1,2,2],3,0.5,10)?
  assert ml.probabilities(c,[]).is_err()
  assert ml.probabilities(c,[0.0,(-1.0).sqrt()]).is_err()
  let p = ml.probabilities(c,[1.0e5,0.0])?
  assert p[2] > 0.999 && (p[0]+p[1]+p[2]-1.0).abs() < 1.0e-12
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn regional_numbers_dates_currencies_and_fallback_plural_forms() {
    verify(
        r#"
import std.i18n as tr
import std.time as time
fn run() -> Result[Bool,String] {
  let fr = tr.locale("fr-FR")?
  let de = tr.locale("de-DE")?
  let es = tr.locale("es-ES")?
  let ko = tr.locale("ko-KR")?
  let zh = tr.locale("zh-CN")?
  assert tr.currency(fr,12345.5,"EUR")? == "12\u{202f}345,50\u{a0}€"
  assert tr.currency(de,-1234.5,"EUR")? == "-1.234,50\u{a0}€"
  assert tr.number(es,-1234.5,1)? == "-1234,5"
  assert tr.number(es,12345.5,1)? == "12.345,5"
  assert tr.currency(ko,1200.0,"KRW")? == "₩1,200"
  assert tr.currency(zh,10.0,"CNY")? == "CN¥10.00"
  let t = time.parse("2024-02-29T20:00:00Z")?
  assert tr.datetime(de,t,"UTC")?.starts_with("29.02.2024")
  assert tr.datetime(ko,t,"Asia/Seoul")?.starts_with("2024년 03월 01일")
  assert tr.datetime(zh,t,"Asia/Shanghai")?.starts_with("2024年03月01日")
  let messages = [tr.Message {tag:"fr",key:"n",one:"un",other:"plusieurs"},tr.Message {tag:"de",key:"n",one:"eins",other:"mehrere"}]
  assert tr.translate(messages,ko,fr,"n",0)? == "un"
  assert tr.translate(messages,de,fr,"n",0)? == "mehrere"
  assert tr.translate(messages,de,fr,"n",-1)? == "eins"
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn adaptive_ode_spline_and_multivariate_search() {
    verify(
        r#"
import std.numeric as num
fn oscillator(t: F64, y: Array[F64]) -> Array[F64] { [y[1],-y[0]] }
fn bowl(x: Array[F64]) -> F64 {
  let a = x[0] - 3.0
  let b = x[1] + 2.0
  a*a + 2.0*b*b
}
fn test() -> Result[Unit,String] {
  let y = num.rk45(oscillator,0.0,1.5707963267948966,[1.0,0.0],1.0e-10,1.0e-10)?
  assert y[0].abs() < 1.0e-8 && (y[1]+1.0).abs() < 1.0e-8
  let back = num.rk45(oscillator,1.5707963267948966,0.0,y,1.0e-10,1.0e-10)?
  assert (back[0]-1.0).abs() < 1.0e-8 && back[1].abs() < 1.0e-8
  assert num.rk45(oscillator,0.0,1.0,y,0.0,0.0).is_err()
  assert num.rk45(fn(t: F64, y: Array[F64]) { [t] },0.0,1.0,y,0.01,0.0).is_err()
  assert num.spline([0.0,1.0,2.0],[0.0,1.0,0.0],0.5)? == 0.6875
  assert num.spline([0.0,2.0],[1.0,5.0],0.5)? == 2.0
  assert num.spline([0.0,0.0],[1.0,3.0],0.0).is_err()
  assert num.spline([0.0,1.0],[1.0,3.0],2.0).is_err()
  assert num.minimize_nd(fn(x: Array[F64]) { 1.0e-200 * x[0] * x[0] },[1.0],1.0e-250,2).is_err()
  let p = num.minimize_nd(bowl,[5.0,4.0],1.0e-7,128)?
  assert (p[0]-3.0).abs() < 1.0e-6 && (p[1]+2.0).abs() < 1.0e-6
  assert num.minimize_nd(bowl,[5.0,4.0],1.0e-7,1).is_err()
  Ok(())
}
fn main() { assert test().is_ok() }
"#,
    );
}

#[test]
fn qr_agrees_with_gradient_and_out_of_fold_predictions() {
    verify(
        r#"
import std.ml as ml
fn test() -> Result[Unit,String] {
  let x = [[0.0,0.0],[0.0,1.0],[1.0,0.0],[1.0,1.0],[2.0,0.0],[2.0,1.0],[3.0,0.0],[3.0,1.0]]
  let y = [1.0,4.0,3.0,6.0,5.0,8.0,7.0,10.0]
  let qr = ml.fit_linear_qr(x,y)?
  let gd = ml.fit_linear_tol(x,y,0.5,1000,1.0e-9)?
  let p = ml.predict_linear(qr,[4.0,5.0])?
  assert (p-24.0).abs() < 1.0e-9 && (ml.predict_linear(gd,[4.0,5.0])?-p).abs() < 1.0e-8
  let scores = ml.cross_validate_linear(x,y,4,42)?
  assert scores.rmse < 1.0e-9 && scores.mae < 1.0e-9
  assert ml.fit_linear_qr([[1.0,1.0],[2.0,2.0],[3.0,3.0]],[0.0,0.0,0.0]).is_err()
  assert ml.fit_linear_tol(x,y,0.5,10,-0.1).is_err()
  let data = [[-2.0,-1.0],[-2.1,-1.1],[2.0,-1.0],[2.1,-1.1],[0.0,2.0],[0.0,2.1]]
  let labels = [0,0,1,1,2,2]
  let score = ml.cross_validate_softmax(data,labels,3,2,42,0.5,5)?
  assert score.predictions == labels && score.accuracy == 1.0
  assert ml.cross_validate_softmax(data,[0,0,0,1,1,2],3,2,42,0.5,5).is_err()
  assert ml.fit_softmax_tol(data,labels,3,0.4,100,1.0).is_ok()
  Ok(())
}
fn main() { assert test().is_ok() }
"#,
    );
}

#[test]
fn cldr_integer_categories_and_calendar_boundaries() {
    verify(
        r#"
import std.i18n as tr
import std.time as time
fn run() -> Result[Bool,String] {
  let ru = tr.locale("ru-RU")?
  let ar = tr.locale("ar-EG")?
  assert tr.plural_category(ru,0)? == "many"
  assert tr.plural_category(ru,111)? == "many"
  assert tr.plural_category(ru,-121)? == "one"
  assert tr.plural_category(ru,102)? == "few"
  assert tr.plural_category(tr.locale("fr")?,1000000)? == "many"
  let rows = [tr.PluralMessage {tag:"ar",key:"n",zero:"0",one:"1",two:"2",few:"3",many:"4",other:"5"}]
  let counts = [0,1,2,7,11,101]
  for i in 0..<6 {
    assert tr.translate_plural(rows,ru,ar,"n",counts[i])? == i.to_string()
  }
  let t = time.parse("2024-02-29T20:03:05.123Z")?
  assert tr.datetime(tr.locale("en-US")?,t,"UTC")? == "02/29/2024 8:03:05.123 PM Z"
  assert tr.datetime(tr.locale("en-GB")?,t,"UTC")? == "29/02/2024 20:03:05.123Z"
  assert tr.datetime(tr.locale("en")?,time.parse("2024-03-01T00:00:00Z")?,"UTC")? == "03/01/2024 12:00:00 AM Z"
  let d = time.to_date(t,"Asia/Tokyo")?
  assert d.iso == "2024-03-01"
  let leap = time.sub_days(d,1)?
  assert leap.iso == "2024-02-29" && time.weekday(leap)? == 4
  assert time.add_days(time.date("2024-02-28")?,2)? == d
  assert time.weekday(time.date("1969-12-28")?)? == 7
  assert time.add_days(time.date("1900-02-28")?,1)?.iso == "1900-03-01"
  assert time.add_days(time.date("9999-12-31")?,1).is_err()
  assert time.sub_days(d,Int.MIN).is_err()
  assert time.at_midnight(d,"Asia/Tokyo")? == time.Unique(time.parse("2024-02-29T15:00:00Z")?)
  assert time.at_midnight(time.date("2011-12-30")?,"Pacific/Apia")? == time.Gap
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn automatic_scales_and_logarithmic_svg() {
    verify(
        r#"
import std.plot as p
fn run() -> Result[Bool,String] {
  let x = ("s", [1.0,10.0,100.0])
  let s = p.line("test", x, ("V",[0.1,1.0,10.0]))
  let chart = p.auto_panel("t","V",[s],true,true)?
  let svg = p.svg("log",[chart])?
  assert svg.contains("420.000,151.000")
  let wide = p.auto_panel("x","y",[p.line("wide",("",[0.01,100.0]),("",[0.01,100.0]))],true,true)?
  let labels = p.svg("ticks",[wide])?
  assert labels.contains(">0.01000</text>") && !labels.contains(">0.0</text>")
  assert p.show("log",[chart])?.contains("\"log_x\":true")
  let constant = p.bar("const", x, ("V",[1.0,1.0,1.0]))
  assert p.auto_panel("t","V",[constant],true,false).is_ok()
  assert p.auto_panel("t","V",[constant],false,true).is_err()
  let y = p.line("bad",x,("V",[0.0,1.0,2.0]))
  assert p.auto_panel("t","V",[y],false,true).is_err()
  let a = (0..<1024).map(fn(i: Int){ i.to_f64() }).collect()
  let long = p.scatter("long",("",a),("",a))
  assert p.auto_panel("x","y",[long],false,false).is_ok()
  assert p.auto_panel("x","y",[s,s,s,s,s,s,s,s,s,s,s,s],true,false).is_ok()
  assert p.auto_panel("x","y",(0..<128).map(fn(_i: Int){ s }).collect(),true,false).is_ok()
  assert p.auto_panel("x","y",(0..<129).map(fn(_i: Int){ s }).collect(),true,false) == Err("expected 1 to 128 series")
  // A series holds up to 262,144 points (ADR 0388).
  let more = a.push(0.0)
  assert p.auto_panel("x","y",[p.scatter("ok",("",more),("",more))],false,false).is_ok()
  let huge = (0..<262145).map(fn(i: Int){ i.to_f64() }).collect()
  assert p.auto_panel("x","y",[p.scatter("bad",("",huge),("",huge))],false,false) == Err("series 'bad' has 262145 coordinates; a series holds 1 to 262144 points")
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}

#[test]
fn publication_validates_dimensions_units_and_geometry() {
    verify(
        r##"
import std.plot as p
fn run() -> Result[Bool,String] {
  let a = p.Axis { label: "<x>", low: 0.0, high: 4.0, intervals: 2 }
  let data = p.line("L", ("s", [1.0, 2.0]), ("m", [1.0, 2.0]))
  let s = p.trace(data)
  let t = p.tile(p.axes(a,a,[s]))
  let style = p.layout(p.inch(4.0,3.0,"Helvetica",6.0,1),["#D55E00"],"bottom-right",false,0)
  let svg = p.to_svg(p.publication("<script>",style,[t])?)?
  assert svg.contains("width='101.6mm'")
  assert svg.contains("font-family='Helvetica'")
  assert svg.contains("font-size='6'")
  assert svg.contains("&lt;script&gt;") && !svg.contains("<script>")
  assert !svg.contains("class='minor'")
  assert p.publication("",p.mm(-1.0,60.0,"Arial",7.0,1),[t]).is_err()
  assert p.publication("",p.mm(89.0,60.0,"A' onclick='x",7.0,1),[t]).is_err()
  assert p.publication("",p.layout(style,["url(x)"],"none",true,1),[t]).is_err()
  assert p.publication("",style,[]).is_err()
  assert p.publication("",style,[t,t,t,t,t,t,t,t,t,t,t,t,t]) == Err("a figure holds 1 to 12 panels (found 13)")
  let dashed = p.tile(p.axes(a,a,[p.stroke(s,0.6,"none","dashed")]))
  assert p.publication("",style,[dashed]) == Err("series 'L': unknown line style 'dashed'; use solid, dash, dot or dash-dot")
  let n = 2000
  let xs = (0..<n).map(fn(i: Int){ i.to_f64() / 1000.0 }).collect()
  let long = p.tile(p.axes(a,a,[p.trace(p.line("L", ("s", xs), ("m", xs)))]))
  assert p.publication("",style,[long]).is_ok()
  let wide = p.Axis { label: "x", low: 0.0, high: 1.0, intervals: 2 }
  let outside = p.tile(p.axes(wide,a,[s]))
  assert p.publication("",style,[outside]) == Err("series 'L': point 1 (2, 2) lies outside the axis limits: 2 is outside the axis range 0..1")
  assert p.publication("",style,[p.tile(p.axes(a,a,[p.secondary(s)]))]).is_err()
  let other = p.trace(p.line("other", ("s", [1.0]), ("kg", [1.0])))
  assert p.publication("",style,[p.tile(p.axes(a,a,[s,other]))]).is_err()
  let bad = p.band(data,[3.5,1.8],[1.5,2.5])
  let partial = p.error_bars(data,[0.5],[1.5])
  assert p.publication("",style,[p.tile(p.axes(a,a,[bad]))]).is_err()
  assert p.publication("",style,[p.tile(p.axes(a,a,[partial]))]).is_err()
  assert p.publication("",style,[p.tile(p.axes(a,a,[p.stroke(s,0.1,"invalid","dot")]))]).is_err()
  let field = p.Field { rows: 2, columns: 2, z: [0.0, 1.0, 2.0], heat: true, levels: [], colors: p.viridis(), colorbar: true }
  let grid = p.Axes { x: a, y: a, right: None, log_x: false, log_y: false, traces: [], field: Some(field) }
  assert p.publication("",style,[p.tile(grid)]).is_err()
  let page = p.mm(300.0, 400.0, "Arial", 5.0, 3)
  assert p.publication("",page,[t,t,t,t,t,t,t,t,t,t,t,t]).is_ok()
  let panel = p.panel(a,a,[data,data,data,data,data,data,data,data,data,data,data,data])?
  assert p.svg("large",[panel,panel,panel,panel,panel]).is_ok()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"##,
    );
}

#[test]
fn publication_only_adds_portable_dependencies_when_referenced() {
    let basic = load("import std.plot as p\nfn main() { let Plot = [1]; assert Plot.len() == 1; assert p.okabe_ito().len() == 8 }", |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&basic).unwrap();
    assert!(checked.runtime_features().is_empty());
    assert!(!checked.lower().unwrap().contains("mod plot {"));
    // A plot program that really encodes PNG still needs compression.
    let png = load(
        "import std.plot as p\nimport std.image as im\nfn main() { let a = p.okabe_ito(); let file = im.png_exact(im.rgb(1, 1, [0, 1, 2]).unwrap()) }",
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    assert!(
        check(&png)
            .unwrap()
            .runtime_features()
            .contains(&"compress")
    );
    let source = include_str!("../../../examples/plot/publication.shiki");
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.runtime_features(), ["plot"]);
    assert!(checked.lower().unwrap().contains("standard::plot::call"));
}

#[test]
fn time_range_errors_do_not_leak_library_parameters() {
    // Issue #192: the library's "parameter 'Unix timestamp milliseconds'".
    verify(
        r#"
import std.time as time
fn main() {
  let d = time.date("2024-01-01").unwrap()
  let msg = "timestamp outside the supported range: years -9999 to 9999 (milliseconds -377705023201000..=253402207200999)"
  assert d.add_days(1000000000) == Err(msg)
  assert time.from_millis(-377705023201001) == Err(msg)
  assert d.add_days(1).unwrap().iso == "2024-01-02"
}
"#,
    );
}
