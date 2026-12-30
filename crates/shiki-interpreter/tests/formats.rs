//! ADR 0100: std.tiff, std.parquet, std.netcdf, std.zarr, std.msgpack,
//! std.protobuf, std.units and the std.geo projections. Fixtures under
//! `fixtures/formats` were written by the reference implementations
//! (tifffile, pyarrow, scipy.io.netcdf, zarr-python 2 and 3, msgpack,
//! google.protobuf) via `scripts/format_fixtures.py`; projection references
//! come from PROJ 9.8 through pyproj. Tests never run Python.
#![cfg(not(target_family = "wasm"))]
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, path::Path};

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures().join(name)).unwrap()
}

fn bytes(data: &[u8]) -> String {
    let items: Vec<String> = data.iter().map(u8::to_string).collect();
    format!("[{}]", items.join(", "))
}

const PRELUDE: &str = r#"import std.bytes
import std.columnar
import std.data as data
import std.geo
import std.hdf5
import std.msgpack as mp
import std.netcdf as nc
import std.parquet as pq
import std.protobuf as pb
import std.serde
import std.tiff
import std.units
import std.zarr

fn close(a: F64, b: F64, tol: F64) -> Bool { (a - b).abs() <= tol }

fn all_close(a: Array[F64], b: Array[F64], tol: F64) -> Bool {
  if a.len() != b.len() { return false }
  for i in 0..<a.len() {
    if !close(a[i], b[i], tol) { return false }
  }
  true
}

fn err_has[T](r: Result[T, String], text: String) -> Bool {
  match r {
    Ok(_) => false,
    Err(e) => e.contains(text),
  }
}
"#;

/// Run `body` inside an async function returning `Result[Unit, String]`,
/// with `policy` (JSON) as the host policy, and return what main printed.
fn run_with(policy: Value, body: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("policy.json");
    fs::write(&file, policy.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let source = format!(
        "{PRELUDE}\nasync fn body() -> Result[Unit, String] effects {{ Async, FileSystem, Console }} {{\n{body}\n  Ok(())\n}}\n\nasync fn main() effects {{ Async, FileSystem, Console }} {{\n  println(await body())\n}}\n"
    );
    let program = load(&source, |_, _| Err(std::io::ErrorKind::NotFound.into()))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let mut out = vec![];
    let fail = |e: shiki_syntax::Diagnostic, out: &[u8]| -> ! {
        let at = source.get(e.span.start..e.span.end).unwrap_or("");
        panic!(
            "{}: {} at `{at}`\noutput: {}",
            e.code,
            e.message,
            String::from_utf8_lossy(out)
        );
    };
    let checked = check(&program).unwrap_or_else(|e| fail(e, &[]));
    if let Err(e) = checked.run_with(&mut out, &policy) {
        fail(e, &out);
    }
    String::from_utf8(out).unwrap()
}

fn ok(policy: Value, body: &str) {
    let out = run_with(policy, body);
    assert!(out.ends_with("Ok(())\n"), "{out}");
}

fn fixture_policy() -> Value {
    json!({ "read_root": fixtures() })
}

// ------------------------------------------------------------------ HDF5

/// ADR 0379. `shiki-providers/tests/hdf5.rs` compares every value.
#[test]
fn hdf5_reads_h5py_files_without_python() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hdf5");
    ok(
        json!({ "read_root": root }),
        r#"
  for name in ["earliest.h5", "latest.h5"] {
    let file = await hdf5.inspect_file(name)?
    assert file.groups.iter().map(fn(g: hdf5.Group) { g.path }).collect() == ["/", "/run", "/run/frames", "/storage", "/types"]
    let top = file.group("/")?
    assert top.attribute("title").map(fn(a: hdf5.Attribute) { a.text() }) == Some(Some("水の軌跡"))
    assert top.attribute("names").map(fn(a: hdf5.Attribute) { a.texts }) == Some(["O", "H", "水素"])
    assert top.attribute("version").map(fn(a: hdf5.Attribute) { a.integers }) == Some([1, 2])
    let info = file.dataset("/run/frames/positions")?
    assert info.kind == hdf5.H5Float32 && info.layout == "chunked" && info.unsupported == ""
    assert info.filters == ["shuffle", "deflate"] && info.chunk == [2, 2, 3]
    assert file.dataset("/storage/growing")?.maximum == [-1, 4]

    let x = await hdf5.read_dataset(name, "/run/frames/positions")?
    assert x.shape == [5, 3, 3] && x.at([4, 2, 1])? == 3.375
    assert x.to_ndarray()?.shape == [5, 3, 3]
    assert err_has(x.at([0, 3, 0]), "out of bounds") && err_has(x.at([0]), "rank")
    let big = await hdf5.read_dataset(name, "types/int64_be")?
    assert big.integers == [-9223372036854775807 - 1, 1, 2, 9223372036854775807]
    assert (await hdf5.read_dataset(name, "/types/symbols")?).texts == ["O", "H", "", "水"]
    assert err_has(await hdf5.read_dataset(name, "/run"), "is not a dataset")
    assert err_has(await hdf5.read_dataset(name, "/run/none"), "unknown HDF5 dataset: /run/none")
  }
  let file = await hdf5.inspect_file("unsupported.h5")?
  assert file.links == [
    hdf5.Link { path: "/external", kind: "external", target: "other.h5:/x" },
    hdf5.Link { path: "/soft", kind: "soft", target: "/lzf" },
  ]
  assert file.dataset("/lzf")?.unsupported == "lzf compression is unsupported"
  assert err_has(await hdf5.read_dataset("unsupported.h5", "/lzf"), "lzf compression is unsupported")
  assert err_has(await hdf5.inspect_file("cycle.h5"), "links back to one of its parents")
  assert err_has(hdf5.inspect([67, 68, 70, 1]), "HDF5 signature not found")
  assert err_has(hdf5.inspect([256]), "byte outside 0..255")
"#,
    );
}

// ------------------------------------------------------------------ TIFF

#[test]
fn tiff_index_and_partial_strip_decoding() {
    let source = include_str!("fixtures/tiff_roi.shiki");
    let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    let metrics = String::from_utf8(out).unwrap();
    println!("{metrics}");
    assert_eq!(metrics.lines().count(), 4);
}

#[test]
fn tiff_partial_padded_tiles_on_last_page() {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    for compression in [1, 8] {
        // Two padded 2x2 tiles, LONG offsets at 8 and byte counts at 16.
        let mut data = vec![0; 16];
        for (i, tile) in [[1u16, 2, 3, 4], [32768, 0, 32769, 0]].iter().enumerate() {
            let raw = tile
                .iter()
                .flat_map(|n| n.to_le_bytes())
                .collect::<Vec<_>>();
            let offset = (8 + data.len()) as u32;
            let block = if compression == 8 {
                let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
                z.write_all(&raw).unwrap();
                z.finish().unwrap()
            } else {
                raw
            };
            data[i * 4..i * 4 + 4].copy_from_slice(&offset.to_le_bytes());
            data[8 + i * 4..12 + i * 4].copy_from_slice(&(block.len() as u32).to_le_bytes());
            data.extend(block);
        }
        let page = vec![
            (256, 4, 1, 3),
            (257, 4, 1, 2),
            (258, 3, 1, 16),
            (259, 3, 1, compression),
            (322, 4, 1, 2),
            (323, 4, 1, 2),
            (324, 4, 2, 8),
            (325, 4, 2, 16),
        ];
        let mut file = tiff_ifds(&data, &[page.clone(), page]);
        let good = bytes(&file);
        file[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        ok(
            json!({}),
            &format!(
                r#"
  let raw = {good}
  let full = tiff.decode(raw)?[1]
  let edge = tiff.decode_roi(raw, 1, 2, 0, 1, 2)?
  assert edge.page.data == [full.data[2], full.data[5]]
  assert edge.page.data == [32768.0, 32769.0] && edge.blocks_decoded == 1
  assert tiff.decode_roi(raw, 1, 1, 0, 2, 2)?.page.data == [2.0, 32768.0, 4.0, 32769.0]
  assert tiff.index({bad}).is_err()
"#,
                bad = bytes(&file),
            ),
        );
    }
}

#[test]
fn tiff_random_access_files_and_edge_tiles() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = tempfile::tempdir().unwrap();
    // Offset well beyond both the policy limit and a single read.
    let at = 32 << 20;
    let mut file = fs::File::create(dir.path().join("far.tif")).unwrap();
    file.write_all(&minimal_tiff(2, 2, 1, (at, 4), 0)).unwrap();
    file.seek(SeekFrom::Start(at.into())).unwrap();
    file.write_all(&[1, 2, 3, 4]).unwrap();
    drop(file);
    for name in [
        "i16_lzw_tiled.tif",
        "stack_u16_le.tif",
        "rgb_u8_be_deflate.tif",
        "f64_planar_rgb.tif",
    ] {
        fs::write(dir.path().join(name), fixture(name)).unwrap();
    }
    let path = dir.path().join("policy.json");
    fs::write(
        &path,
        json!({"read_root": dir.path(), "file_limit": 2048}).to_string(),
    )
    .unwrap();
    let policy = Policy::load(path.to_str().unwrap()).unwrap();
    let source = include_str!("fixtures/tiff_file.shiki");
    let program = super::support_extended::load_extended(source, |_| None).unwrap();
    let mut out = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut out, &policy)
        .unwrap();
    let metrics = String::from_utf8(out).unwrap();
    println!("{metrics}");
    assert!(metrics.ends_with("ok\n"));
}

#[test]
fn tiff_reads_reference_stacks_strips_tiles_and_compressions() {
    ok(
        fixture_policy(),
        r#"
  let stack = (await tiff.read("stack_u16_le.tif"))?
  assert stack.len() == 3
  for z in 0..<3 {
    let p = stack[z]
    assert [p.width, p.height, p.samples, p.bits, p.compression] == [6, 4, 1, 16, 1]
    assert p.dtype() == "uint16"
    assert p.pixel(5, 3, 0)? == (z * 1000 + 35).to_f64()
  }
  assert stack[0].description() == Some("frame stack")
  let v = tiff.volume(stack)?
  assert v.shape() == [3, 4, 6]
  assert v.at(2, 1, 4, 0)? == 2014.0
  assert v.max_projection() == stack[2].data
  assert v.to_ndarray()?.shape == [3, 4, 6]

  let rgb = (await tiff.read("rgb_u8_be_deflate.tif"))?[0]
  assert [rgb.width, rgb.height, rgb.samples, rgb.compression, rgb.photometric] == [5, 4, 3, 8, 2]
  assert rgb.tag(317).map(fn(t: tiff.Tag) { t.numbers }) == Some([2.0])
  for y in 0..<4 {
    for x in 0..<5 {
      assert rgb.pixel(x, y, 0)? == (x * 40 + 1).to_f64()
      assert rgb.pixel(x, y, 1)? == (y * 50 + 2).to_f64()
      assert rgb.pixel(x, y, 2)? == ((x + y) * 10 + 3).to_f64()
    }
  }
  assert rgb.channel(1)?.len() == 20
  assert rgb.to_ndarray()?.shape == [4, 5, 3]

  let f = (await tiff.read("f32_packbits.tif"))?[0]
  assert f.dtype() == "float32" && f.compression == 32773
  assert f.pixel(1, 0, 0)? == -2.25 && f.pixel(3, 2, 0)? == 30000001024.0
  let nan = f.pixel(2, 1, 0)?
  assert nan != nan

  let tiles = (await tiff.read("i16_lzw_tiled.tif"))?[0]
  assert [tiles.width, tiles.height, tiles.compression] == [20, 18, 5]
  assert tiles.tag(322).map(fn(t: tiff.Tag) { t.numbers }) == Some([16.0])
  for y in 0..<18 {
    for x in 0..<20 {
      let expect = (x * 37 - y * 101) % 3000
      let wrapped = if expect < 0 { expect + 3000 } else { expect }
      assert tiles.pixel(x, y, 0)? == (wrapped - 1500).to_f64()
    }
  }

  let planar = (await tiff.read("f64_planar_rgb.tif"))?[0]
  assert planar.planar == 2 && planar.samples == 3 && planar.dtype() == "float64"
  assert planar.data.take(6) == [0.5, -1.0, 0.000000001, 1.5, -2.0, 2000000000.0]
  assert planar.pixel(1, 2, 2)? == 6.0
"#,
    );
}

#[test]
fn tiff_round_trips_every_sample_type_byte_order_and_compression() {
    ok(
        json!({}),
        r#"
  let specs = [
    (8, tiff.Unsigned, [0.0, 1.0, 128.0, 255.0, 7.0, 9.0]),
    (16, tiff.Unsigned, [0.0, 65535.0, 300.0, 1.0, 2.0, 3.0]),
    (32, tiff.Unsigned, [4294967295.0, 0.0, 65536.0, 1.0, 2.0, 3.0]),
    (8, tiff.Signed, [-128.0, 127.0, 0.0, -1.0, 5.0, 6.0]),
    (16, tiff.Signed, [-32768.0, 32767.0, -2.0, 0.0, 1.0, 2.0]),
    (32, tiff.Signed, [-2147483648.0, 2147483647.0, -5.0, 0.0, 1.0, 2.0]),
    (16, tiff.Float, [0.5, -2.0, 65504.0, 0.0, 0.0000152587890625, -0.25]),
    (32, tiff.Float, [0.5, -1099511627776.0, 3.25, 0.0, 1.0, -7.0]),
    (64, tiff.Float, [0.1, -1e300, 3.0, 0.0, 5e-324, -7.5]),
  ]
  for spec in specs {
    let gray = tiff.image(3, 2, 1, spec.0, spec.1, spec.2)?
    let rgb = tiff.image(2, 1, 3, spec.0, spec.1, spec.2)?
    let ga = tiff.image(1, 3, 2, spec.0, spec.1, spec.2)?
    for c in [tiff.Uncompressed, tiff.Deflate, tiff.PackBits] {
      for order in [tiff.LittleEndian, tiff.BigEndian] {
        let back = tiff.decode(tiff.encode([gray, rgb, ga], c, order)?)?
        assert back.len() == 3
        assert back[0].data == spec.2 && back[1].data == spec.2 && back[2].data == spec.2
        assert back[1].photometric == 2 && back[2].samples == 2
        assert back[0].bits == spec.0 && back[0].format == spec.1
      }
    }
  }
  let described = tiff.Page { width: 1, height: 1, samples: 1, bits: 8, format: tiff.Unsigned, photometric: 1, compression: 1, planar: 1, tags: [tiff.Tag { id: 270, kind: 2, numbers: [], text: "ImageJ=1.54f" }], data: [3.0] }
  assert tiff.decode(tiff.encode([described], tiff.Uncompressed, tiff.LittleEndian)?)?[0].description() == Some("ImageJ=1.54f")
  let mut run_data: Array[F64] = []
  for i in 0..<300 { run_data = run_data.push(if i < 200 { 7.0 } else { (i % 256).to_f64() }) }
  let long_run = tiff.image(300, 1, 1, 8, tiff.Unsigned, run_data)?
  assert tiff.decode(tiff.encode([long_run], tiff.PackBits, tiff.LittleEndian)?)?[0].data == long_run.data
  assert tiff.decode_pages(tiff.encode([long_run, long_run, long_run], tiff.Uncompressed, tiff.LittleEndian)?, 2)?.len() == 2

  // Values that do not fit the sample type, and inconsistent shapes.
  assert err_has(tiff.encode([tiff.image(1, 1, 1, 8, tiff.Unsigned, [256.0])?], tiff.Uncompressed, tiff.LittleEndian), "out of range")
  assert err_has(tiff.encode([tiff.image(1, 1, 1, 8, tiff.Signed, [0.5])?], tiff.Uncompressed, tiff.LittleEndian), "integral")
  assert err_has(tiff.encode([tiff.image(1, 1, 1, 12, tiff.Unsigned, [1.0])?], tiff.Uncompressed, tiff.LittleEndian), "bit depth")
  assert tiff.image(2, 2, 1, 8, tiff.Unsigned, [1.0]).is_err()
  assert err_has(tiff.volume([tiff.image(2, 1, 1, 8, tiff.Unsigned, [1.0, 2.0])?, tiff.image(1, 2, 1, 8, tiff.Unsigned, [1.0, 2.0])?]), "differ")
"#,
    );
}

/// A little-endian single-strip grayscale TIFF built tag by tag.
fn minimal_tiff(
    width: u32,
    height: u32,
    compression: u16,
    strip: (u32, u32),
    next_ifd: u32,
) -> Vec<u8> {
    let mut f = b"II*\0".to_vec();
    f.extend_from_slice(&8u32.to_le_bytes());
    let entries: [(u16, u16, u32); 7] = [
        (256, 4, width),
        (257, 4, height),
        (258, 3, 8),
        (259, 3, u32::from(compression)),
        (273, 4, strip.0),
        (278, 4, height),
        (279, 4, strip.1),
    ];
    f.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, kind, value) in entries {
        f.extend_from_slice(&tag.to_le_bytes());
        f.extend_from_slice(&kind.to_le_bytes());
        f.extend_from_slice(&1u32.to_le_bytes());
        if kind == 3 {
            f.extend_from_slice(&(value as u16).to_le_bytes());
            f.extend_from_slice(&[0, 0]);
        } else {
            f.extend_from_slice(&value.to_le_bytes());
        }
    }
    f.extend_from_slice(&next_ifd.to_le_bytes());
    f
}

#[test]
fn tiff_rejects_malformed_truncated_oversized_and_unsupported_files() {
    let good = minimal_tiff(2, 2, 1, (98, 4), 0);
    let mut good_data = good.clone();
    good_data.extend_from_slice(&[1, 2, 3, 4]);
    let looped = {
        let mut f = minimal_tiff(2, 2, 1, (98, 4), 8);
        f.extend_from_slice(&[1, 2, 3, 4]);
        f
    };
    let body = format!(
        r#"
  assert tiff.decode({good})?[0].data == [1.0, 2.0, 3.0, 4.0]
  assert err_has(tiff.decode([]), "not a TIFF")
  assert err_has(tiff.decode([77, 77, 0, 43, 0, 8, 0, 0]), "BigTIFF")
  assert err_has(tiff.decode([73, 73, 42, 0, 8, 0, 0]), "truncated")
  assert err_has(tiff.decode({no_strip}), "out of bounds")
  assert err_has(tiff.decode({looped}), "loops")
  assert err_has(tiff.decode({jpeg}), "compression 7")
  assert err_has(tiff.decode({huge}), "dimensions")
  assert err_has(tiff.decode({over_budget}), "element limit")
  assert err_has(tiff.decode({short_strip}), "truncated TIFF strip")
  assert tiff.index({no_strip}).is_err() && tiff.index({looped}).is_err()
  assert tiff.decode_page({short_strip}, 0).is_err()
  assert tiff.index([73, 73, 42, 0, 255, 255, 255, 255]).is_err()
  assert tiff.index({tiles}).is_err()
  assert err_has(tiff.decode_pages({good}, 0), "page limit")
  assert err_has(tiff.decode_pages({good}, 5000), "page limit")
  assert err_has(SciFormat.tiff_decode([300, 73, 42, 0], 1), "byte outside")
"#,
        good = bytes(&good_data),
        tiles = bytes(&fixture("i16_lzw_tiled.tif")[..400]),
        no_strip = bytes(&good),
        looped = bytes(&looped),
        jpeg = bytes(&fixture("unsupported_jpeg.tif")),
        huge = bytes(&minimal_tiff(70_000, 1, 1, (98, 4), 0)),
        over_budget = bytes(&minimal_tiff(2_000, 2_000, 1, (98, 4), 0)),
        short_strip = bytes(&{
            let mut f = minimal_tiff(2, 2, 1, (98, 3), 0);
            f.extend_from_slice(&[1, 2, 3]);
            f
        }),
    );
    ok(json!({}), &body);
}

// --------------------------------------------------------------- Parquet

#[test]
fn parquet_reads_pyarrow_files_with_snappy_gzip_dictionaries_v2_pages_and_nulls() {
    ok(
        fixture_policy(),
        r#"
  let expected = "id,count,score,ratio,label,flag\n1,3,-1.0,0.0,a,true\n2,,-0.5,0.25,b,false\n3,5,0.0,0.5,a,\n4,6,0.5,0.75,,true\n5,,1.0,1.0,c,true\n6,8,1.5,1.25,a,false\n7,9,2.0,1.5,b,true\n8,10,2.5,1.75,日本,\n9,11,3.0,2.0,a,false\n10,,3.5,2.25,c,true\n11,13,4.0,2.5,b,true\n12,14,4.5,2.75,a,false\n"
  for name in ["mixed_snappy_dict.parquet", "mixed_gzip_v2.parquet", "mixed_plain.parquet"] {
    let t = (await pq.read(name))?
    assert t.rows == 12
    assert t.column_names() == ["id", "count", "score", "ratio", "label", "flag"]
    assert t.schema.iter().map(fn(c: pq.ColumnInfo) { c.physical }).collect() == ["INT64", "INT32", "DOUBLE", "FLOAT", "BYTE_ARRAY", "BOOLEAN"]
    assert t.schema[4].logical == "STRING"
    assert t.metadata_value("units") == Some("score=m")
    assert t.created_by.starts_with("parquet-cpp-arrow")
    let df = pq.to_frame(t)?
    assert data.to_csv(df)?.replace("\r\n", "\n") == expected
    assert data.ints(df, "count")?.null_count() == 3
    let frame = (await pq.read_frame(name))?
    assert data.to_csv(frame)? == data.to_csv(df)?
  }
"#,
    );
}

#[test]
fn parquet_writer_round_trips_frames_with_every_option() {
    ok(
        json!({}),
        r#"
  let df = data.frame([
    data.Ints(data.nullable("id", [Some(1), None, Some(-3), Some(9223372036854775807), Some(1)])),
    data.Floats(data.series("x", [0.5, -2.0, 3.25, 0.0, 0.5])),
    data.Strings(data.nullable("s", [Some("a"), Some("日本"), None, Some(""), Some("a")])),
    data.Bools(data.nullable("b", [Some(true), None, Some(false), Some(true), Some(true)])),
  ])?
  let csv = data.to_csv(df)?
  for codec in [pq.Uncompressed, pq.Gzip] {
    for dict in [false, true] {
      let options = pq.WriteOptions { compression: codec, dictionary: dict, metadata: [("units", "x=m")] }
      let t = pq.decode(pq.encode_frame(df, options)?)?
      assert data.to_csv(pq.to_frame(t)?)? == csv
      assert t.metadata_value("units") == Some("x=m")
      assert t.schema[1].nullable == false && t.schema[0].nullable
    }
  }
  // Long runs exercise RLE and bit-packed definition levels and dictionary indices.
  let mut ids: Array[Option[Int]] = []
  let mut names: Array[Option[String]] = []
  for i in 0..<1000 {
    ids = ids.push(if i % 7 == 3 { None } else { Some(i / 10) })
    names = names.push(if i > 500 && i < 520 { None } else { Some("n" + (i % 37).to_string()) })
  }
  let big = data.frame([data.Ints(data.nullable("id", ids)), data.Strings(data.nullable("name", names))])?
  let back = pq.decode_frame(pq.encode_frame(big, pq.default_options())?)?
  assert data.to_csv(back)? == data.to_csv(big)?
  let empty = pq.decode(pq.encode(pq.Table { rows: 0, schema: [], columns: [data.Floats(data.series("x", []))], metadata: [], created_by: "" }, pq.default_options())?)?
  assert empty.rows == 0
  assert err_has(pq.encode(pq.Table { rows: 0, schema: [], columns: [data.Ints(data.series("a", [1])), data.Ints(data.series("a", [2]))], metadata: [], created_by: "" }, pq.default_options()), "duplicate")
  assert err_has(pq.encode(pq.Table { rows: 0, schema: [], columns: [data.Ints(data.series("a", [1])), data.Ints(data.series("b", [2, 3]))], metadata: [], created_by: "" }, pq.default_options()), "length mismatch")
  assert err_has(pq.encode(pq.Table { rows: 0, schema: [], columns: [data.Ints(data.Series { name: "r", nullable: false, values: [None] })], metadata: [], created_by: "" }, pq.default_options()), "null in required")
"#,
    );
}

#[test]
fn parquet_rejects_corrupt_truncated_and_unsupported_files() {
    let plain = fixture("mixed_plain.parquet");
    let n = plain.len();
    let mut bad_footer = plain.clone();
    bad_footer[n - 8..n - 4].copy_from_slice(&(n as u32).to_le_bytes());
    let mut corrupt = plain.clone();
    let footer = u32::from_le_bytes(plain[n - 8..n - 4].try_into().unwrap()) as usize;
    for b in &mut corrupt[n - 8 - footer..n - 8 - footer + 12] {
        *b = 0xff;
    }
    let mut truncated = plain[..n / 2].to_vec();
    truncated.extend_from_slice(&plain[n - 8..]);
    let mut page_damage = plain.clone();
    for b in &mut page_damage[4..40] {
        *b = 0xee;
    }
    let body = format!(
        r#"
  assert err_has(pq.decode([]), "not a Parquet")
  assert err_has(pq.decode([80, 65, 82, 49, 0, 0, 0, 0, 80, 65, 82, 49]), "footer length")
  assert pq.decode({bad_footer}).is_err()
  assert pq.decode({corrupt}).is_err()
  assert pq.decode({truncated}).is_err()
  assert pq.decode({page_damage}).is_err()
  assert err_has(pq.decode({zstd}), "ZSTD")
  assert err_has(pq.decode({nested}), "nested")
"#,
        bad_footer = bytes(&bad_footer),
        corrupt = bytes(&corrupt),
        truncated = bytes(&truncated),
        page_damage = bytes(&page_damage),
        zstd = bytes(&fixture("unsupported_zstd.parquet")),
        nested = bytes(&fixture("unsupported_nested.parquet")),
    );
    ok(json!({}), &body);
}

// ---------------------------------------------------------------- NetCDF

#[test]
fn netcdf_reads_classic_and_64bit_offset_files_with_records_units_and_fill_values() {
    ok(
        fixture_policy(),
        r#"
  let ds = (await nc.read("weather_cdf1.nc"))?
  assert ds.version == 1
  assert ds.attribute("title").map(fn(a: nc.Attribute) { a.text }) == Some("station data")
  assert ds.dimension("time")?.unlimited && ds.dimension("time")?.length == 2
  assert ds.dimension("station")?.length == 3
  assert ds.variable_names() == ["lat", "code", "flags", "temp", "pres"]
  let temp = ds.variable("temp")?
  assert temp.dimensions == ["time", "station"] && temp.shape == [2, 3]
  assert temp.kind == nc.NcFloat
  assert temp.values == [20.5, 22.0, 15.25, 21.0, -9999.0, 16.0]
  assert temp.masked() == [Some(20.5), Some(22.0), Some(15.25), Some(21.0), None, Some(16.0)]
  assert temp.at([1, 2])? == 16.0
  let kelvin = units.kelvins(temp.unit()?, temp.values.take(1))?
  assert kelvin[0].value() == 293.65
  let pres = ds.variable("pres")?
  assert pres.kind == nc.NcShort && pres.units() == Some("hPa")
  // scipy stores scale_factor = 0.1 as a 32-bit float attribute.
  assert pres.attribute("scale_factor").map(fn(a: nc.Attribute) { a.kind }) == Some(nc.NcFloat)
  assert all_close(pres.unpacked(), [1013.2, 1010.0, 999.0, 1012.0, 1009.0, 998.5], 0.0001)
  let pascals = units.pascals(pres.unit()?, pres.unpacked())?
  assert close(pascals[0].value(), 101320.0, 0.01)
  assert all_close(pres.si_values()?, [101320.0, 101000.0, 99900.0, 101200.0, 100900.0, 99850.0], 0.01)
  let lat = ds.variable("lat")?
  assert lat.values == [35.68, 34.7, 43.06] && lat.units() == Some("degrees_north")
  assert ds.variable("code")?.text == "ABC"
  let flags = ds.variable("flags")?
  assert flags.values == [-1.0, 0.0, 1.0] && flags.kind == nc.NcByte
  assert flags.attribute("valid_range").map(fn(a: nc.Attribute) { a.numbers }) == Some([-1.0, 1.0])
  assert lat.to_ndarray()?.shape == [3]

  let series = (await nc.read("series_cdf2.nc"))?
  assert series.version == 2
  let level = series.variable("level")?
  assert level.values == [1.0, -2.0, 300000.0, 4.0, 5.0] && level.shape == [5]
  assert units.meters(level.unit()?, level.values)?[2].value() == 300.0
  assert err_has(ds.variable("missing"), "unknown NetCDF variable")
"#,
    );
}

#[test]
fn netcdf_round_trips_both_versions_and_rejects_malformed_input() {
    ok(
        json!({}),
        r#"
  let d0 = nc.dataset().with_dimension("x", 3).with_unlimited("time").with_attribute(nc.text_attribute("title", "demo"))
  let d1 = d0.with_attribute(nc.number_attribute("version", nc.NcDouble, [1.5, 2.0]))
  let d2 = d1.with_variable(nc.variable("x", nc.NcDouble, ["x"], [1.0, 2.0, 3.0]).with_units("km"))
  let d3 = d2.with_variable(nc.variable("t", nc.NcFloat, ["time", "x"], [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]).with_units("degC"))
  let d4 = d3.with_variable(nc.variable("n", nc.NcShort, ["time"], [7.0, -8.0])).with_variable(nc.text_variable("c", ["x"], "abc"))
  let ds = d4.with_variable(nc.variable("b", nc.NcByte, ["x"], [-128.0, 0.0, 127.0])).with_variable(nc.variable("i", nc.NcInt, ["time"], [-2147483648.0, 2147483647.0]))
  for version in [1, 2] {
    let back = nc.decode(nc.encode(ds.with_version(version))?)?
    assert back.version == version
    assert back.dimension("time")?.length == 2
    assert back.variable("t")?.values == [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]
    assert back.variable("t")?.shape == [2, 3]
    assert back.variable("n")?.values == [7.0, -8.0]
    assert back.variable("i")?.values == [-2147483648.0, 2147483647.0]
    assert back.variable("c")?.text == "abc"
    assert back.variable("b")?.values == [-128.0, 0.0, 127.0]
    assert back.attribute("version").map(fn(a: nc.Attribute) { a.numbers }) == Some([1.5, 2.0])
    assert units.meters(back.variable("x")?.unit()?, back.variable("x")?.values)?[2].value() == 3000.0
  }
  let single = nc.dataset().with_unlimited("t").with_variable(nc.variable("only", nc.NcShort, ["t"], [1.0, 2.0, 3.0]))
  assert nc.decode(nc.encode(single)?)?.variable("only")?.values == [1.0, 2.0, 3.0]
  assert nc.decode(nc.encode(nc.dataset())?)?.variables.is_empty()

  assert err_has(nc.encode(nc.dataset().with_dimension("x", 2).with_variable(nc.variable("v", nc.NcByte, ["x"], [1.0, 300.0]))), "out of range")
  assert err_has(nc.encode(nc.dataset().with_dimension("x", 2).with_variable(nc.variable("v", nc.NcInt, ["x"], [1.0]))), "does not match")
  assert err_has(nc.encode(nc.dataset().with_dimension("x", 2).with_variable(nc.variable("v", nc.NcInt, ["y"], [1.0, 2.0]))), "unknown dimension")
  assert err_has(nc.encode(nc.dataset().with_unlimited("a").with_unlimited("b")), "one unlimited")
  assert err_has(nc.encode(nc.dataset().with_dimension("x", 2).with_unlimited("t").with_variable(nc.variable("v", nc.NcInt, ["x", "t"], [1.0, 2.0]))), "must be the first")
  assert err_has(nc.encode(nc.dataset().with_dimension("bad/name", 2)), "invalid NetCDF name")
  assert err_has(nc.encode(nc.dataset().with_version(5)), "version")

  let good = nc.encode(ds)?
  assert err_has(nc.decode([]), "not a NetCDF")
  assert err_has(nc.decode([67, 68, 70, 5, 0, 0, 0, 0]), "CDF-5")
  assert err_has(nc.decode([137, 72, 68, 70, 13, 10, 26, 10]), "HDF5")
  assert nc.decode(good.take(40)).is_err()
  assert err_has(nc.decode(good.take(good.len() - 4)), "out of bounds")
"#,
    );
}

// ------------------------------------------------------------------ Zarr

#[test]
fn zarr_reads_reference_v2_and_v3_directories_with_fill_values_and_units() {
    ok(
        fixture_policy(),
        r#"
  let grid = (await zarr.read_dir("grid_v2.zarr"))?
  assert grid.shape() == [5, 6] && grid.meta.chunks == [2, 4] && grid.meta.codec == zarr.ZlibCodec
  for i in 0..<30 { assert grid.values[i] == i.to_f64() * 0.5 - 3.0 }
  assert grid.at([4, 5])? == 11.5
  assert grid.units() == Some("m s-1")
  assert grid.meta.attribute("long_name") == Some(serde.Text("eastward wind"))
  assert units.meters_per_second(grid.unit()?, [1.0])?[0].value() == 1.0
  let nan = grid.meta.fill_value
  assert nan != nan
  assert grid.to_ndarray()?.shape == [5, 6]

  let ints = (await zarr.read_dir("ints_v2_gzip.zarr"))?
  assert ints.meta.dtype == ">i2" && ints.meta.codec == zarr.GzipCodec
  assert ints.values == [0.0, -3.0, -6.0, -9.0, -12.0, -15.0, -18.0, -21.0, 7.0, 7.0]

  let v3 = (await zarr.read_dir("grid_v3.zarr"))?
  assert v3.meta.zarr_format == 3 && v3.meta.dtype == "int32"
  assert v3.meta.dimension_names == ["y", "x"] && v3.units() == Some("hPa")
  assert v3.values.take(4) == [-50.0, -40.0, -30.0, -20.0] && v3.values.skip(16) == [-1.0, -1.0, -1.0, -1.0]
  let nan3 = (await zarr.read_dir("nan_v3.zarr"))?
  assert nan3.values == [0.5, -1.5, 2.25, 3.0, 4.0, 5.0]
"#,
    );
}

#[test]
fn zarr_round_trips_in_memory_and_on_disk_through_the_file_policy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    ok(
        json!({ "read_root": root, "create_root": root }),
        r#"
  let values = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0]
  let cases = [
    zarr.array_v2([5, 3], [2, 2], "<f8", zarr.ZlibCodec)?,
    zarr.array_v2([5, 3], [5, 3], "|u1", zarr.NoCodec)?,
    zarr.array_v2([15], [4], "<i8", zarr.GzipCodec)?.with_big_endian(true).with_separator("/")?,
    zarr.array_v2([3, 5], [2, 2], "<f4", zarr.GzipCodec)?.with_separator("/")?,
    zarr.array_v3([5, 3], [2, 2], "float64", zarr.GzipCodec)?,
    zarr.array_v3([3, 5], [3, 1], "uint16", zarr.NoCodec)?.with_big_endian(true),
    zarr.array_v3([15], [6], "int32", zarr.GzipCodec)?.with_dimension_names(["t"]),
  ]
  let mut n = 0
  for m in cases {
    let s = zarr.write(zarr.store(), "group/a", m.with_units("K"), values)?
    let back = zarr.read(s, "group/a")?
    assert back.values == values
    assert back.units() == Some("K")
    assert back.meta.zarr_format == m.zarr_format && back.meta.big_endian == m.big_endian
    let dir = "arr" + n.to_string() + ".zarr"
    (await zarr.write_dir(dir, m, values))?
    assert (await zarr.read_dir(dir))?.values == values
    n += 1
  }
  let m = zarr.array_v3([4], [2], "float32", zarr.NoCodec)?.with_fill_value(-1.0)
  let s = zarr.write(zarr.store(), "", m, [1.0, 2.0, 3.0, 4.0])?
  assert s.keys() == ["c/0", "c/1", "zarr.json"]
  let partial = zarr.store().set("zarr.json", s.get("zarr.json").unwrap()).set("c/1", s.get("c/1").unwrap())
  assert zarr.read(partial, "")?.values == [-1.0, -1.0, 3.0, 4.0]
  let scalar = zarr.write(zarr.store(), "s", zarr.array_v2([], [], "<f8", zarr.NoCodec)?, [42.0])?
  assert scalar.keys() == ["s/.zarray", "s/0"] && zarr.read(scalar, "s")?.values == [42.0]
"#,
    );
}

#[test]
fn zarr_rejects_unsupported_metadata_and_damaged_chunks() {
    ok(
        json!({}),
        r#"
  let v2 = "{\"zarr_format\": 2, \"shape\": [4], \"chunks\": [2], \"dtype\": \"<f8\", \"compressor\": null, \"fill_value\": 0, \"filters\": null, \"order\": \"C\"}"
  assert zarr.parse_metadata(v2, "")?.shape == [4]
  assert err_has(zarr.parse_metadata(v2.replace("null, \"fill", "{\"id\": \"blosc\"}, \"fill"), ""), "blosc")
  assert err_has(zarr.parse_metadata(v2.replace("\"order\": \"C\"", "\"order\": \"F\""), ""), "Fortran")
  assert err_has(zarr.parse_metadata(v2.replace("\"filters\": null", "\"filters\": [{\"id\": \"delta\"}]"), ""), "filters")
  assert err_has(zarr.parse_metadata(v2.replace("<f8", "<c16"), ""), "data type")
  assert err_has(zarr.parse_metadata(v2.replace("[2]", "[0]"), ""), "positive")
  assert err_has(zarr.parse_metadata(v2.replace("[4]", "[2000000]"), ""), "element limit")
  assert err_has(zarr.parse_metadata(v2.replace("\"zarr_format\": 2", "\"zarr_format\": 1"), ""), "zarr_format")
  let v3 = zarr.metadata_json(zarr.array_v3([4], [2], "float64", zarr.NoCodec)?)?
  assert zarr.parse_metadata(v3, "")?.zarr_format == 3
  assert err_has(zarr.parse_metadata(v3.replace("\"bytes\"", "\"transpose\""), ""), "transpose")
  assert err_has(zarr.parse_metadata(v3.replace("\"regular\"", "\"rectilinear\""), ""), "regular")
  assert err_has(zarr.parse_metadata(v3.replace("\"default\"", "\"custom\""), ""), "chunk key encoding")
  assert err_has(zarr.array_v3([4], [2], "float64", zarr.ZlibCodec), "gzip")
  let m = zarr.array_v2([4], [2], "<i2", zarr.ZlibCodec)?
  let s = zarr.write(zarr.store(), "", m, [1.0, 2.0, 3.0, 4.0])?
  assert err_has(zarr.read(s.set("0", [1, 2, 3]), ""), "invalid compressed data")
  let raw = zarr.write(zarr.store(), "", zarr.array_v2([4], [2], "<i2", zarr.NoCodec)?, [1.0, 2.0, 3.0, 4.0])?
  assert err_has(zarr.read(raw.set("1", [1, 2, 3]), ""), "wrong decoded size")
  assert err_has(zarr.write(zarr.store(), "", m, [1.0]), "do not match")
  assert err_has(zarr.write(zarr.store(), "", m, [1.0, 2.0, 3.0, 40000.0]), "out of range")
  assert err_has(zarr.read(zarr.store(), "missing"), "no Zarr array")
"#,
    );
}

// ---------------------------------------------------------- MessagePack

#[test]
fn msgpack_decodes_reference_output_and_reencodes_it_byte_for_byte() {
    ok(
        fixture_policy(),
        r#"
  let raw = (await Fs.read_bytes("sample.msgpack"))?
  let v = mp.decode(raw)?
  assert mp.encode(v)? == raw
  assert v.get("nil") == Some(mp.Nil) && v.get("t") == Some(mp.Bool(true))
  assert v.get("neg") == Some(mp.Int(-33)) && v.get("u32") == Some(mp.Int(4000000000))
  assert v.get("i64") == Some(mp.Int(-1099511627776)) && v.get("f64") == Some(mp.Float(1.5))
  assert v.get("s") == Some(mp.Str("日本語")) && v.get("bin") == Some(mp.Bin([0, 255]))
  assert v.get("ext") == Some(mp.Ext(5, [97, 98, 99]))
  assert v.get("arr").unwrap().at(1) == Some(mp.List([mp.Int(2), mp.Int(3)]))
  let f = (await Fs.read_bytes("float32.msgpack"))?
  assert mp.decode(f)? == mp.List([mp.Float32(1.25)]) && mp.encode(mp.decode(f)?)? == f
"#,
    );
}

#[test]
fn msgpack_uses_minimal_forms_and_enforces_limits() {
    ok(
        json!({}),
        r#"
  let cases = [
    (mp.Int(0), [0]), (mp.Int(127), [127]), (mp.Int(128), [204, 128]), (mp.Int(255), [204, 255]),
    (mp.Int(256), [205, 1, 0]), (mp.Int(65536), [206, 0, 1, 0, 0]),
    (mp.Int(4294967296), [207, 0, 0, 0, 1, 0, 0, 0, 0]), (mp.Int(-1), [255]), (mp.Int(-32), [224]),
    (mp.Int(-33), [208, 223]), (mp.Int(-129), [209, 255, 127]), (mp.Int(-32769), [210, 255, 255, 127, 255]),
    (mp.Int(-9223372036854775808), [211, 128, 0, 0, 0, 0, 0, 0, 0]),
    (mp.Nil, [192]), (mp.Bool(false), [194]), (mp.Float(1.0), [203, 63, 240, 0, 0, 0, 0, 0, 0]),
    (mp.Float32(1.0), [202, 63, 128, 0, 0]), (mp.Str(""), [160]), (mp.Str("a"), [161, 97]),
    (mp.Bin([]), [196, 0]), (mp.List([]), [144]), (mp.Dict([]), [128]),
    (mp.Ext(1, [2]), [212, 1, 2]), (mp.Ext(-2, [1, 2, 3]), [199, 3, 254, 1, 2, 3]),
  ]
  for c in cases {
    assert mp.encode(c.0)? == c.1
    assert mp.decode(c.1)? == c.0
  }
  assert mp.encode(mp.Str("山".repeat(11)))?.take(2) == [217, 33]
  let a = mp.Str("色".repeat(10) + "ab")
  let b = mp.Str("π".repeat(250))
  let strings = mp.List([mp.Str("x".repeat(31)), a, b, b, mp.Str(""), b, mp.Str("π".repeat(249) + "ab"), a])
  assert mp.decode(mp.encode(strings)?)? == strings
  assert mp.encode(mp.Bin(Array.filled(256, 1)))?.take(3) == [197, 1, 0]
  assert mp.encode(mp.Ext(-1, Array.filled(256, 0)))?.take(4) == [200, 1, 0, 255]
  assert mp.encode(mp.Dict(Array.filled(16, (mp.Nil, mp.Bool(true)))))?.take(3) == [222, 0, 16]
  assert mp.encode(mp.Ext(128, [-1])) == Err("MessagePack ext type outside -128..127")
  assert mp.encode(mp.List([mp.Int(0), mp.Bin([256])])) == Err("byte outside 0..255")
  let long = "x".repeat(40)
  assert mp.encode(mp.Str(long))?.take(2) == [217, 40]
  assert mp.encode(mp.Str("y".repeat(300)))?.take(3) == [218, 1, 44]
  let mut items: Array[mp.Value] = []
  for i in 0..<70000 { items = items.push(mp.Nil) }
  let big = mp.encode(mp.List(items))?
  assert big.take(5) == [221, 0, 1, 17, 112]
  assert err_has(mp.decode(big), "length")
  assert mp.decode_with(big, mp.Limits { max_depth: 64, max_items: 100000, max_bytes: 524288 }).is_ok()
  let mut nested = mp.Nil
  for _ in 0..<70 { nested = mp.List([nested]) }
  assert err_has(mp.encode(nested), "nesting")
  let mut deep: Array[Int] = []
  for _ in 0..<70 { deep = deep.push(145) }
  assert err_has(mp.decode(deep.push(192)), "nesting")
  assert err_has(mp.decode([193]), "0xc1")
  assert err_has(mp.decode([]), "truncated")
  assert err_has(mp.decode([146, 1]), "length")
  assert err_has(mp.decode([219, 255, 255, 255, 255]), "truncated")
  assert err_has(mp.decode([161, 255]), "UTF-8")
  assert err_has(mp.decode([1, 2]), "trailing")
  assert err_has(mp.decode([207, 128, 0, 0, 0, 0, 0, 0, 0]), "uint64")
  assert err_has(mp.encode(mp.Ext(200, [])), "ext type")
  assert mp.decode_stream([1, 2, 145, 3])? == [mp.Int(1), mp.Int(2), mp.List([mp.Int(3)])]
  for ts in [(0, 0), (4294967295, 0), (1700000000, 123456789), (17179869184, 1), (-1, 999999999)] {
    assert mp.as_timestamp(mp.decode(mp.encode(mp.timestamp(ts.0, ts.1)?)?)?) == Some(ts)
  }
  assert mp.timestamp(0, 1000000000).is_err()
  let json = serde.parse_json("{\"a\": [1, 2.5, null, true, \"x\"]}")?
  assert mp.to_serde(mp.decode(mp.encode(mp.from_serde(json))?)?)? == json
  assert err_has(mp.to_serde(mp.Bin([1])), "bin")
"#,
    );
}

// -------------------------------------------------------------- Protobuf

const READING_PROTO: &str = r#"syntax = "proto3";
package demo;

// One measurement. Field numbers match the google.protobuf fixture.
message Reading {
  int64 id = 1;
  string name = 2;
  double value = 3;
  bool ok = 4;
  sint32 delta = 5;
  bytes raw = 6;
  float ratio = 7;
  fixed32 mask = 8;
  sfixed64 stamp = 9;
  uint64 big = 10;
  int32 neg = 11;
  repeated sint64 samples = 12;
  Reading child = 13;
  map<string, int32> tags = 14;
  oneof choice {
    string note = 15;
    Kind kind = 16;
  }
  enum Kind { UNKNOWN = 0; HOT = 1; }
  reserved 99;
}
"#;

const DESCRIPTOR_PROTO: &str = r#"syntax = "proto2";
package google.protobuf;
/* A subset of descriptor.proto. */
message FileDescriptorProto {
  optional string name = 1;
  optional string package = 2;
  repeated DescriptorProto message_type = 4;
  optional string syntax = 12;
}
message DescriptorProto {
  optional string name = 1;
  repeated FieldDescriptorProto field = 2;
}
message FieldDescriptorProto {
  enum Type { TYPE_DOUBLE = 1; TYPE_INT64 = 3; TYPE_MESSAGE = 11; }
  enum Label { LABEL_OPTIONAL = 1; LABEL_REPEATED = 3; }
  optional string name = 1;
  optional int32 number = 3;
  optional Label label = 4;
  optional Type type = 5;
  optional string type_name = 6;
}
"#;

#[test]
fn protobuf_decodes_reference_messages_and_reencodes_them_byte_for_byte() {
    let body = format!(
        r#"
  let s = pb.parse_proto({reading:?})?
  assert s.syntax == "proto3" && s.package == "demo"
  assert s.messages.iter().map(fn(m: pb.MessageDef) {{ m.name }}).collect() == ["Reading", "Reading.TagsEntry"]
  assert s.message("demo.Reading")?.fields.len() == 16
  let raw = (await Fs.read_bytes("reading.pb"))?
  let r = pb.decode_message(s, "demo.Reading", raw)?
  assert pb.encode_message(s, r)? == raw
  assert r.get("id") == Some(pb.VInt(150)) && r.get("name") == Some(pb.VString("probe-1"))
  assert r.get("value") == Some(pb.VFloat(-2.5)) && r.get("ok") == Some(pb.VBool(true))
  assert r.get("delta") == Some(pb.VInt(-3)) && r.get("raw") == Some(pb.VBytes([1, 2]))
  assert r.get("ratio") == Some(pb.VFloat(0.75)) && r.get("mask") == Some(pb.VInt(3735928559))
  assert r.get("stamp") == Some(pb.VInt(-1234567890123)) && r.get("big") == Some(pb.VInt(-1))
  assert r.get("neg") == Some(pb.VInt(-1))
  assert r.get("samples") == Some(pb.VList([pb.VInt(1), pb.VInt(-1), pb.VInt(63), pb.VInt(-64), pb.VInt(1000)]))
  assert r.get("child").unwrap().get("name") == Some(pb.VString("inner"))
  assert r.get("note") == None

  let d = pb.parse_proto({descriptor:?})?
  assert d.syntax == "proto2"
  let fd = pb.decode_message(d, "google.protobuf.FileDescriptorProto", (await Fs.read_bytes("demo_descriptor.pb"))?)?
  assert fd.get("name") == Some(pb.VString("demo.proto")) && fd.get("syntax") == Some(pb.VString("proto3"))
  let fields = match fd.get("message_type").unwrap() {{
    pb.VList(ms) => ms[0].get("field").unwrap(),
    _ => pb.VList([]),
  }}
  let child = match fields {{
    pb.VList(fs) => fs[12],
    _ => pb.VList([]),
  }}
  assert child.get("type_name") == Some(pb.VString(".demo.Reading"))
  assert child.get("type") == Some(pb.VEnum(11))
  assert d.enum_value("FieldDescriptorProto.Type", 11) == Some("TYPE_MESSAGE")
"#,
        reading = READING_PROTO,
        descriptor = DESCRIPTOR_PROTO,
    );
    ok(fixture_policy(), &body);
}

#[test]
fn protobuf_wire_layer_and_schema_rules() {
    let body = format!(
        r#"
  assert pb.encode_fields([pb.varint(1, 150)])? == [8, 150, 1]
  assert pb.decode_fields([8, 150, 1])? == [pb.Field {{ number: 1, wire: pb.Varint(150) }}]
  assert pb.varint_bytes(-1) == [255, 255, 255, 255, 255, 255, 255, 255, 255, 1]
  assert pb.read_varint(pb.varint_bytes(-9223372036854775808), 0)?.0 == -9223372036854775808
  assert [pb.zigzag(0), pb.zigzag(-1), pb.zigzag(1), pb.zigzag(-2), pb.zigzag(2147483647), pb.zigzag(-2147483648)] == [0, 1, 2, 3, 4294967294, 4294967295]
  assert pb.unzigzag(pb.zigzag(-9223372036854775808)) == -9223372036854775808
  assert pb.encode_fields([pb.string(2, "testing")?])? == [18, 7, 116, 101, 115, 116, 105, 110, 103]
  assert pb.encode_fields([pb.packed_varints(4, [3, 270, 86942])])? == [34, 6, 3, 142, 2, 158, 167, 5]
  assert pb.unpack_varints([3, 142, 2, 158, 167, 5])? == [3, 270, 86942]
  assert pb.as_double(pb.decode_fields(pb.encode_fields([pb.double(1, -0.125)?])?)?[0].wire)? == -0.125
  assert pb.as_float(pb.decode_fields(pb.encode_fields([pb.float(1, 0.5)?])?)?[0].wire)? == 0.5
  assert pb.as_string(pb.decode_fields(pb.encode_fields([pb.message(3, [pb.varint(1, 1)])?])?)?[0].wire)? == "\u{{8}}\u{{1}}"
  assert pb.decode_fields(pb.encode_fields([pb.fixed32(5, -1), pb.fixed64(6, -2), pb.sint(7, -3), pb.boolean(8, true), pb.raw_bytes(9, [])])?)?.len() == 5

  assert err_has(pb.decode_fields([11]), "groups")
  assert err_has(pb.decode_fields([14]), "wire type")
  assert err_has(pb.decode_fields([0]), "field number")
  assert err_has(pb.decode_fields([8]), "truncated varint")
  assert err_has(pb.decode_fields([8, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2]), "64 bits")
  assert err_has(pb.decode_fields([18, 5, 1]), "length exceeds")
  assert err_has(pb.decode_fields([13, 1, 2]), "truncated fixed")
  assert err_has(pb.encode_fields([pb.varint(536870912, 1)]), "field number")

  let s = pb.parse_proto({reading:?})?
  let m = pb.VMessage("Reading", [("neg", pb.VInt(-7)), ("samples", pb.VList([pb.VInt(1), pb.VInt(-2)])), ("tags", pb.VList([pb.VMessage("Reading.TagsEntry", [("key", pb.VString("a")), ("value", pb.VInt(3))])])), ("kind", pb.VEnum(1))])
  let enc = pb.encode_message(s, m)?
  assert enc == [88, 249, 255, 255, 255, 255, 255, 255, 255, 255, 1, 98, 2, 2, 3, 114, 5, 10, 1, 97, 16, 3, 128, 1, 1]
  assert pb.decode_message(s, "Reading", enc)? == m
  // Unpacked repeated scalars decode too; the last singular occurrence wins; unknown fields are skipped.
  assert pb.decode_message(s, "Reading", [96, 2, 96, 3, 8, 1, 8, 2, 248, 6, 1])?.get("samples") == Some(pb.VList([pb.VInt(1), pb.VInt(-2)]))
  assert pb.decode_message(s, "Reading", [8, 1, 8, 2])?.get("id") == Some(pb.VInt(2))
  assert err_has(pb.decode_message(s, "Reading", [16, 1]), "wire type mismatch")
  assert err_has(pb.decode_message(s, "Reading", [10, 2, 1, 2]), "packed encoding for singular field id")
  assert err_has(pb.decode_message(s, "Reading", [18, 1, 255]), "UTF-8")
  assert err_has(pb.encode_message(s, pb.VMessage("Reading", [("nope", pb.VInt(1))])), "unknown field")
  assert err_has(pb.encode_message(s, pb.VMessage("Reading", [("neg", pb.VInt(4294967296))])), "does not match")
  assert err_has(pb.encode_message(s, pb.VMessage("Reading", [("name", pb.VInt(1))])), "does not match")
  assert err_has(pb.encode_message(s, pb.VMessage("Reading", [("samples", pb.VInt(1))])), "expected a list")
  assert err_has(pb.decode_message(s, "Missing", []), "unknown protobuf message")
  let mut deep: Array[Int] = []
  for _ in 0..<70 {{ deep = pb.encode_fields([pb.raw_bytes(13, deep)])? }}
  assert err_has(pb.decode_message(s, "Reading", deep), "nesting")

  let built = pb.schema("lab").with_enum("Unit", [("METER", 0)]).with_message("Point", [pb.field("x", 1, pb.TDouble), pb.repeated("tags", 2, pb.TString), pb.repeated("ids", 3, pb.TUint32)])
  let p = pb.VMessage("lab.Point", [("x", pb.VFloat(1.5)), ("tags", pb.VList([pb.VString("a"), pb.VString("b")])), ("ids", pb.VList([pb.VInt(4294967295)]))])
  assert pb.decode_message(built, "Point", pb.encode_message(built, p)?)?.get("ids") == Some(pb.VList([pb.VInt(4294967295)]))

  assert err_has(pb.parse_proto("syntax = \"proto3\"; message A {{ B b = 1; }}"), "unknown protobuf type")
  assert err_has(pb.parse_proto("message A {{ int32 a = 1; int32 b = 1; }}"), "duplicate field")
  assert err_has(pb.parse_proto("message A {{ int32 a = 0; }}"), "field number")
  assert err_has(pb.parse_proto("edition = \"2023\";"), "editions")
  assert err_has(pb.parse_proto("message A {{ extend B {{ }} }}"), "extend")
  assert err_has(pb.parse_proto("message A {{ string s = 1 [default = \"x]; }}"), "unterminated string")
  let proto2 = pb.parse_proto("message P {{ repeated int32 a = 1; repeated int32 b = 2 [packed = true]; }} service S {{ rpc Go (P) returns (P); }}")?
  assert proto2.message("P")?.fields.iter().map(fn(f: pb.FieldDef) {{ f.packed }}).collect() == [false, true]
  assert pb.encode_message(proto2, pb.VMessage("P", [("a", pb.VList([pb.VInt(1), pb.VInt(2)])), ("b", pb.VList([pb.VInt(1), pb.VInt(2)]))]))? == [8, 1, 8, 2, 18, 2, 1, 2]
"#,
        reading = READING_PROTO,
    );
    ok(json!({}), &body);
}

// ------------------------------------------------------------ projections

#[test]
fn projections_match_proj_reference_coordinates_and_invert() {
    // EPSG code, latitude, longitude, easting, northing from PROJ 9.8 (pyproj 3.8).
    let cases = [
        (
            3857,
            35.6812,
            139.7671,
            15558802.401652545,
            4256843.186542426,
        ),
        (
            3857,
            -33.8688,
            151.2093,
            16832542.27920734,
            -4011198.647307572,
        ),
        (3395, 48.8566, 2.3522, 261845.70624393807, 6218369.433471467),
        (
            32654,
            35.6812,
            139.7671,
            388433.37462102075,
            3949290.013536497,
        ),
        (
            32756,
            -33.8688,
            151.2093,
            334368.633648097,
            6250948.345385009,
        ),
        (32631, 48.8566, 2.3522, 452482.5327026278, 5411717.176868899),
        (32618, 40.7128, -74.006, 583959.372324085, 4507350.998243321),
        (
            6677,
            35.6812,
            139.7671,
            -5995.185165946433,
            -35367.230132542536,
        ),
        (
            6669,
            33.5904,
            130.4017,
            83694.04152802359,
            65838.92876123438,
        ),
        (2154, 48.8566, 2.3522, 652469.0227091359, 6862035.259420077),
        (
            3112,
            -33.8688,
            151.2093,
            1578995.9204485917,
            -3922929.6095777215,
        ),
        (
            5070,
            40.7128,
            -74.006,
            1826303.9688559826,
            2179112.0265995506,
        ),
        (
            3005,
            49.2827,
            -123.1207,
            1209619.2100859345,
            478302.91974918405,
        ),
    ];
    let rows: Vec<String> = cases
        .iter()
        .map(|(c, lat, lon, x, y)| format!("({c}, {lat:?}, {lon:?}, {x:?}, {y:?})"))
        .collect();
    let body = format!(
        r#"
  for c in [{rows}] {{
    let crs = geo.epsg(c.0)?
    let xy = geo.project(crs, geo.lat_lon(c.1, c.2)?)?
    assert close(xy.easting, c.3, 0.001) && close(xy.northing, c.4, 0.001)
    let back = geo.unproject(crs, geo.Projected {{ easting: c.3, northing: c.4 }})?
    assert close(back.lat, c.1, 0.000000001) && close(back.lon, c.2, 0.000000001)
  }}
  assert geo.epsg(32654)?.name == "WGS 84 / UTM zone 54N"
  assert geo.epsg(6677)?.name == "JGD2011 / Japan Plane Rectangular CS IX"
  assert geo.crs(" epsg:3857 ")?.code == 3857
  let wgs = geo.epsg(4326)?
  assert geo.project(wgs, geo.lat_lon(35.0, 139.0)?)? == geo.Projected {{ easting: 139.0, northing: 35.0 }}
  let tokyo = geo.lat_lon(35.6812, 139.7671)?
  assert geo.utm_zone(tokyo) == 54 && geo.utm_for(tokyo)?.code == 32654
  assert geo.utm_zone(geo.lat_lon(60.0, 5.0)?) == 32
  assert geo.utm_zone(geo.lat_lon(78.0, 15.0)?) == 33
  assert geo.utm_zone(geo.lat_lon(-10.0, 180.0)?) == 1
  assert geo.utm_for(geo.lat_lon(-33.8688, 151.2093)?)?.code == 32756
  // Reprojection through geodetic coordinates: UTM 54N -> Web Mercator.
  let merc = geo.transform(geo.epsg(32654)?, geo.epsg(3857)?, geo.Projected {{ easting: 388433.37462102075, northing: 3949290.013536497 }})?
  assert close(merc.easting, 15558802.401652545, 0.001) && close(merc.northing, 4256843.186542426, 0.001)
  // Round trips across each projection's domain.
  for code in [3857, 3395, 32601, 32760, 6669, 6687, 2154, 3112, 5070, 3005] {{
    let crs = geo.epsg(code)?
    for lat in [-60.0, -20.5, 0.0, 33.3, 70.0] {{
      for dlon in [-2.5, 0.0, 2.75] {{
        let center = match crs.projection {{
          geo.TransverseMercator(p) => p.lon0,
          geo.LambertConformalConic(p) => p.lon0,
          geo.AlbersEqualArea(p) => p.lon0,
          _ => 10.0,
        }}
        let pos = geo.lat_lon(lat, center + dlon)?
        let back = geo.unproject(crs, geo.project(crs, pos)?)?
        assert close(back.lat, pos.lat, 0.000000001) && close(back.lon, pos.lon, 0.000000001)
      }}
    }}
  }}
  let custom = geo.transverse_mercator(geo.grs80(), geo.TmParams {{ lat0: 49.0, lon0: -2.0, k0: 0.9996012717, false_easting: 400000.0, false_northing: -100000.0 }})
  let origin = geo.project(custom, geo.lat_lon(49.0, -2.0)?)?
  assert close(origin.easting, 400000.0, 0.000001) && close(origin.northing, -100000.0, 0.000001)
  let lcc = geo.lambert_conformal_conic(geo.wgs84(), geo.ConicParams {{ lat1: 33.0, lat2: 45.0, lat0: 23.0, lon0: -96.0, false_easting: 0.0, false_northing: 0.0 }})
  assert close(geo.project(lcc, geo.lat_lon(23.0, -96.0)?)?.northing, 0.0, 0.000001)
  let aea = geo.albers_equal_area(geo.wgs84(), geo.ConicParams {{ lat1: 40.0, lat2: 40.0, lat0: 40.0, lon0: 0.0, false_easting: 0.0, false_northing: 0.0 }})
  assert close(geo.unproject(aea, geo.project(aea, geo.lat_lon(41.0, 1.0)?)?)?.lat, 41.0, 0.000000001)

  assert err_has(geo.epsg(27700), "unsupported EPSG")
  assert err_has(geo.crs("3857"), "EPSG:")
  assert err_has(geo.utm(61, true), "zone")
  assert err_has(geo.project(geo.epsg(3857)?, geo.lat_lon(90.0, 0.0)?), "poles")
  assert err_has(geo.project(geo.epsg(32654)?, geo.lat_lon(0.0, -30.0)?), "central meridian")
  assert err_has(geo.unproject(geo.epsg(3857)?, geo.Projected {{ easting: 0.0 / 0.0, northing: 0.0 }}), "finite")
"#,
        rows = rows.join(", "),
    );
    ok(json!({}), &body);
}

// ------------------------------------------------------------------ units

#[test]
fn unit_strings_convert_to_si_and_typed_quantities() {
    ok(
        json!({}),
        r#"
  let cases = [
    ("m", 1.0, [0, 1, 0, 0, 0, 0, 0]), ("km", 1000.0, [0, 1, 0, 0, 0, 0, 0]), ("mm", 0.001, [0, 1, 0, 0, 0, 0, 0]),
    ("kg", 1.0, [1, 0, 0, 0, 0, 0, 0]), ("g", 0.001, [1, 0, 0, 0, 0, 0, 0]), ("m s-1", 1.0, [0, 1, -1, 0, 0, 0, 0]),
    ("m/s", 1.0, [0, 1, -1, 0, 0, 0, 0]), ("km h-1", 1.0 / 3.6, [0, 1, -1, 0, 0, 0, 0]), ("W m^-2", 1.0, [1, 0, -3, 0, 0, 0, 0]),
    ("W m**-2 K-1", 1.0, [1, 0, -3, 0, -1, 0, 0]), ("kg.m.s-2", 1.0, [1, 1, -2, 0, 0, 0, 0]), ("hPa", 100.0, [1, -1, -2, 0, 0, 0, 0]),
    ("mbar", 100.0, [1, -1, -2, 0, 0, 0, 0]), ("mol m-3", 1.0, [0, -3, 0, 0, 0, 1, 0]), ("mmol/L", 1.0, [0, -3, 0, 0, 0, 1, 0]),
    ("degrees_north", 0.017453292519943295, [0, 0, 0, 0, 0, 0, 0]), ("1", 1.0, [0, 0, 0, 0, 0, 0, 0]), ("%", 0.01, [0, 0, 0, 0, 0, 0, 0]),
    ("0.001 m", 0.001, [0, 1, 0, 0, 0, 0, 0]), ("1e-3 kg", 0.001, [1, 0, 0, 0, 0, 0, 0]), ("mV", 0.001, [1, 2, -3, -1, 0, 0, 0]),
    ("kW h", 3600000.0, [1, 2, -2, 0, 0, 0, 0]), ("MHz", 1000000.0, [0, 0, -1, 0, 0, 0, 0]), ("µm", 0.000001, [0, 1, 0, 0, 0, 0, 0]),
    ("", 1.0, [0, 0, 0, 0, 0, 0, 0]),
  ]
  for c in cases {
    let u = units.parse(c.0)?
    assert close(u.scale, c.1, c.1 * 0.000000000001) && u.dims == c.2
  }
  let celsius = units.parse("degC")?
  assert close(celsius.to_si(25.0), 298.15, 0.0000001) && close(celsius.from_si(273.15), 0.0, 0.0000001)
  assert close(units.parse("degF")?.to_si(32.0), 273.15, 0.0000001)
  let days = units.parse("days since 1970-01-01 00:00:00")?
  assert days.epoch == Some("1970-01-01 00:00:00") && days.scale == 86400.0
  assert units.convert([1.0, 2.5], "hPa", "Pa")? == [100.0, 250.0]
  assert all_close(units.convert([0.0, 100.0], "degC", "degF")?, [32.0, 212.0], 0.0000001)
  assert units.meters(units.parse("km")?, [1.5])?[0].value() == 1500.0
  assert units.seconds(units.parse("min")?, [2.0])?[0].value() == 120.0
  assert units.kilograms(units.parse("g")?, [500.0])?[0].value() == 0.5
  assert units.volts(units.parse("mV")?, [5.0])?[0].value() == 0.005
  assert units.watts(units.parse("kW")?, [2.0])?[0].value() == 2000.0
  assert units.joules(units.parse("kJ")?, [2.0])?[0].value() == 2000.0
  assert units.hertz(units.parse("kHz")?, [2.0])?[0].value() == 2000.0
  assert units.amperes(units.parse("mA")?, [2.0])?[0].value() == 0.002
  assert units.meters_per_second(units.parse("km h-1")?, [36.0])?[0].value() == 10.0
  assert err_has(units.meters(units.parse("s")?, [1.0]), "expected length")
  assert err_has(units.parse("furlong"), "unknown unit")
  assert err_has(units.parse("kdegC"), "prefixed offset unit")
  assert err_has(units.parse("degC m"), "stand alone")
  assert err_has(units.parse("(m/s)"), "parenthesized")
  assert err_has(units.convert([1.0], "m", "s"), "incompatible")
"#,
    );
}

// ---------------------------------------------------------------- policy

#[test]
fn file_helpers_obey_the_host_file_policy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    // No file grant: every path-based helper fails before touching the disk.
    let denied = run_with(
        json!({}),
        r#"
  assert (await tiff.read("x.tif")).is_err()
  assert (await pq.read("x.parquet")).is_err()
  assert (await nc.read("x.nc")).is_err()
  assert (await zarr.read_dir("x.zarr")).is_err()
  let page = tiff.image(1, 1, 1, 8, tiff.Unsigned, [1.0])?
  assert (await tiff.write("x.tif", [page], tiff.Uncompressed)).is_err()
  assert (await nc.write("x.nc", nc.dataset())).is_err()
  assert (await zarr.write_dir("x.zarr", zarr.array_v2([1], [1], "<f8", zarr.NoCodec)?, [1.0])).is_err()
"#,
    );
    assert!(denied.ends_with("Ok(())\n"), "{denied}");
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    // Read-only grant: reading works, writing is refused.
    fs::copy(
        fixtures().join("stack_u16_le.tif"),
        dir.path().join("in.tif"),
    )
    .unwrap();
    ok(
        json!({ "read_root": root }),
        r#"
  assert (await tiff.read("in.tif"))?.len() == 3
  assert (await tiff.read("../in.tif")).is_err()
  let page = tiff.image(1, 1, 1, 8, tiff.Unsigned, [1.0])?
  assert (await tiff.write("out.tif", [page], tiff.Deflate)).is_err()
"#,
    );
    assert!(!dir.path().join("out.tif").exists());
    // Create grant: write new files inside the root, then read them back.
    ok(
        json!({ "read_root": root, "create_root": root }),
        r#"
  let page = tiff.image(2, 1, 1, 16, tiff.Unsigned, [1.0, 65535.0])?
  (await tiff.write("out.tif", [page], tiff.Deflate))?
  assert (await tiff.read("out.tif"))?[0].data == [1.0, 65535.0]
  let df = data.frame([data.Ints(data.series("a", [1, 2]))])?
  (await pq.write_frame("t.parquet", df, pq.default_options()))?
  assert data.to_csv((await pq.read_frame("t.parquet"))?)? == data.to_csv(df)?
  (await pq.write("t2.parquet", pq.from_frame(df)?, pq.default_options()))?
  let d = nc.dataset().with_dimension("x", 2).with_variable(nc.variable("v", nc.NcInt, ["x"], [1.0, 2.0]))
  (await nc.write("d.nc", d))?
  assert (await nc.read("d.nc"))?.variable("v")?.values == [1.0, 2.0]
"#,
    );
    let written = fs::read(dir.path().join("out.tif")).unwrap();
    assert!(written.starts_with(b"II*\0"));
}

// ------------------------------------------------- shared limits and samples

#[test]
fn typed_sample_packing_limits_and_columnar_interop() {
    ok(
        json!({}),
        r#"
  assert SciFormat.pack([1.0, -2.0], "<i2")? == [1, 0, 254, 255]
  assert SciFormat.pack([1.0, -2.0], ">i2")? == [0, 1, 255, 254]
  assert SciFormat.pack([1.5], ">f4")? == [63, 192, 0, 0]
  assert SciFormat.pack([0.1], "float16")? == [102, 46]
  assert SciFormat.unpack([102, 46], "<f2")? == [0.0999755859375]
  assert SciFormat.unpack([0, 124, 0, 252, 1, 0], "float16")? == [1.0 / 0.0, -1.0 / 0.0, 0.000000059604644775390625]
  assert SciFormat.unpack([1, 0], "bool")? == [1.0, 0.0]
  assert SciFormat.unpack_int([255, 255, 255, 255, 255, 255, 255, 127], "<i8")? == [9223372036854775807]
  assert SciFormat.pack_int([9223372036854775807], ">i8")? == [127, 255, 255, 255, 255, 255, 255, 255]
  assert err_has(SciFormat.unpack_int([255, 255, 255, 255, 255, 255, 255, 255], "<u8"), "uint64")
  assert err_has(SciFormat.unpack([1, 2, 3], "<i2"), "multiple")
  assert err_has(SciFormat.pack([256.0], "|u1"), "out of range")
  assert err_has(SciFormat.pack([2.0], "bool"), "out of range")
  assert err_has(SciFormat.pack([1.0], "<c8"), "unsupported dtype")
  assert err_has(SciFormat.unpack_int([0, 0, 0, 0], "<f4"), "integer dtype")
  // 2^20 elements is the per-call limit.
  assert err_has(zarr.array_v2([1025, 1024], [1, 1], "<f8", zarr.NoCodec), "element limit")
  // 524,296 bytes passed the 512 KiB byte limit before ADR 0221. Under the
  // 16 MiB limit, 2^20 eight-byte samples (8 MiB) are the most one call packs.
  let xs: Array[F64] = Array.filled(65537, 0.0)
  assert SciFormat.pack(xs, "<f8")?.len() == 524296
  assert SciFormat.pack(Array.filled(1048576, 0.0), "<f8")?.len() == 8388608
  assert err_has(SciFormat.pack(Array.filled(1048577, 0.0), "<f8"), "element limit")

  let df = data.frame([data.Strings(data.series("s", ["a", "b"])), data.Floats(data.series("x", [1.0, 2.0]))])?
  assert data.to_csv(columnar.from_parquet(columnar.to_parquet(df)?)?)? == data.to_csv(df)?
"#,
    );
}

// ------------------------------------------------- review regressions (P0)

fn parquet_with_footer(footer: &[u8]) -> Vec<u8> {
    let mut f = b"PAR1".to_vec();
    f.extend_from_slice(footer);
    f.extend_from_slice(&(footer.len() as u32).to_le_bytes());
    f.extend_from_slice(b"PAR1");
    f
}

#[test]
fn parquet_thrift_map_booleans_consume_bytes_and_decoding_shares_one_budget() {
    // Field 1 is a map<bool, bool> declaring 5 entries backed by 6 bytes.
    // Each boolean element takes a byte, so the input is truncated; booleans
    // used to take no bytes, letting a tiny footer allocate entries for free.
    let bomb = parquet_with_footer(&[0x1b, 5, 0x11, 1, 1, 1, 1, 1, 1]);
    // Two real entries (true -> false, true -> true), then the struct ends.
    let small = parquet_with_footer(&[0x1b, 2, 0x11, 1, 2, 1, 1, 0]);
    let body = format!(
        r#"
  assert err_has(pq.decode({bomb}), "truncated Parquet metadata")
  assert err_has(pq.decode({small}), "num_rows")
  // Two gzip row groups of 5 MB pages, and a 100 KB dictionary string
  // repeated by 100 rows, both expand past the 8 MiB per-call budget.
  assert err_has(pq.read("budget_pages.parquet").await_placeholder, "decoded size limit")
"#,
        bomb = bytes(&bomb),
        small = bytes(&small),
    )
    .replace(
        "  assert err_has(pq.read(\"budget_pages.parquet\").await_placeholder, \"decoded size limit\")\n",
        r#"  assert err_has(await pq.read("budget_pages.parquet"), "decoded size limit exceeded by Parquet pages")
  assert err_has(await pq.read("budget_dictionary.parquet"), "decoded size limit exceeded by Parquet dictionary strings")
  assert (await pq.read("mixed_snappy_dict.parquet"))?.rows == 12
"#,
    );
    ok(fixture_policy(), &body);
}

/// A little-endian TIFF whose IFDs are given as (tag, type, count, value).
fn tiff_ifds(data: &[u8], pages: &[Vec<(u16, u16, u32, u32)>]) -> Vec<u8> {
    let mut f = b"II*\0".to_vec();
    let first = 8 + data.len().div_ceil(2) * 2;
    f.extend_from_slice(&(first as u32).to_le_bytes());
    f.extend_from_slice(data);
    if f.len() % 2 == 1 {
        f.push(0);
    }
    for (i, entries) in pages.iter().enumerate() {
        f.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for &(tag, kind, count, value) in entries {
            f.extend_from_slice(&tag.to_le_bytes());
            f.extend_from_slice(&kind.to_le_bytes());
            f.extend_from_slice(&count.to_le_bytes());
            if kind == 3 && count == 1 {
                f.extend_from_slice(&(value as u16).to_le_bytes());
                f.extend_from_slice(&[0, 0]);
            } else {
                f.extend_from_slice(&value.to_le_bytes());
            }
        }
        let next = if i + 1 < pages.len() { f.len() + 4 } else { 0 };
        f.extend_from_slice(&(next as u32).to_le_bytes());
    }
    f
}

/// Text and opaque bytes cost the 8 MiB tag budget one byte each on both paths.
#[test]
fn tiff_index_reads_megabyte_descriptions_and_icc_profiles() {
    let dir = tempfile::tempdir().unwrap();
    // The last length is more than one SciFormat.unpack call accepts.
    for (tag, kind, len) in [
        (270, 2, 1_000_000),
        (34675, 7, 1_000_000),
        (34675, 7, 1_048_577),
    ] {
        let mut data = vec![1, 2, 3, 4];
        data.resize(4 + len as usize, b'x');
        let page = vec![
            (256, 4, 1, 2),
            (257, 4, 1, 2),
            (258, 3, 1, 8),
            (273, 4, 1, 8),
            (279, 4, 1, 4),
            (tag, kind, len, 12),
        ];
        let name = format!("{tag}-{len}.tif");
        fs::write(dir.path().join(&name), tiff_ifds(&data, &[page])).unwrap();
        let source = format!(
            r#"import std.tiff
async fn main() -> Result[Unit, String] effects {{ Async, FileSystem, Console }} {{
  let raw = await Fs.read_bytes("{name}")?
  let full = tiff.decode(raw)?[0]
  let tag = full.tag({tag}).ok_or("missing tag")?
  assert (if tag.kind == 2 {{ tag.text.len() }} else {{ tag.numbers.len() }}) == {len}
  let info = tiff.index(raw)?.page(0)?
  assert info.tags == full.tags
  assert tiff.decode_page(raw, 0)? == full
  let roi = tiff.decode_roi(raw, 0, 1, 1, 1, 1)?.page
  assert roi.data == [4.0] && roi.tags == full.tags
  assert (await tiff.read_roi("{name}", 0, 1, 1, 1, 1)?).page == roi
  println("ok")
  Ok(())
}}
"#
        );
        let path = dir.path().join("policy.json");
        fs::write(&path, json!({"read_root": dir.path()}).to_string()).unwrap();
        let policy = Policy::load(path.to_str().unwrap()).unwrap();
        let program = super::support_extended::load_extended(&source, |_| None).unwrap();
        let mut out = vec![];
        check(&program)
            .unwrap()
            .run_with(&mut out, &policy)
            .unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "ok\n", "{name}");
    }

    // Tags may share one range. Each still pays for its copy, and a huge
    // count is refused before anything is read.
    let base = [
        (256, 4, 1, 2),
        (257, 4, 1, 2),
        (258, 3, 1, 8),
        (273, 4, 1, 8),
        (279, 4, 1, 4),
    ];
    let mut data = vec![1, 2, 3, 4];
    data.resize(1 << 20, b'x');
    for kind in [2, 7] {
        let mut shared = base.to_vec();
        shared.extend((0..9).map(|i| (40_000 + i, kind, 1 << 20, 8)));
        let mut huge = base.to_vec();
        huge.push((40_000, kind, u32::MAX, 8));
        for (name, page, data) in [
            ("shared", shared, &data[..]),
            ("huge", huge, &[1, 2, 3, 4][..]),
        ] {
            fs::write(dir.path().join("bad.tif"), tiff_ifds(data, &[page])).unwrap();
            let out = run_with(
                json!({ "read_root": dir.path() }),
                r#"
  let raw = await Fs.read_bytes("bad.tif")?
  assert tiff.decode(raw).is_err()
  assert err_has(tiff.index(raw), "directory exceeds size limit")
"#,
            );
            assert!(out.ends_with("Ok(())\n"), "{name} {kind}: {out}");
        }
    }
}

#[test]
fn tiff_indexed_pages_interpret_tags_like_full_decoding() {
    let two = |a: u32, b: u32| a | b << 16;
    let base = [
        (256, 4, 1, 2),
        (257, 4, 1, 2),
        (258, 3, 1, 8),
        (273, 4, 1, 8),
        (279, 4, 1, 4),
    ];
    // Four pixels, an invalid UTF-8 text at 12 and a rational at 18.
    let mut data = vec![1, 2, 3, 4];
    data.extend(b"\xb5m\xe3\x81\0\0");
    data.extend([72, 0, 0, 0, 1, 0, 0, 0]);
    // Entries before and after the base ones, then the expected width or None.
    type Tags = Vec<(u16, u16, u32, u32)>;
    let cases: Vec<(&str, Tags, Tags, Option<u32>)> = vec![
        ("duplicate width", vec![(256, 4, 1, 4)], vec![], Some(2)),
        (
            "duplicate width and height",
            vec![],
            vec![(256, 4, 1, 4), (257, 4, 1, 1)],
            Some(4),
        ),
        (
            "duplicate of unknown type",
            vec![],
            vec![(256, 99, 1, 4)],
            Some(2),
        ),
        (
            "duplicate strip",
            vec![(273, 4, 1, 1 << 30), (279, 4, 2, 8)],
            vec![],
            Some(2),
        ),
        (
            "duplicate text",
            vec![(270, 2, 2, u32::from(b'a'))],
            vec![(270, 2, 2, u32::from(b'b'))],
            Some(2),
        ),
        (
            "unsorted",
            vec![(305, 2, 2, u32::from(b'a'))],
            vec![(254, 4, 1, 0)],
            Some(2),
        ),
        ("byte width", vec![], vec![(256, 1, 1, 2)], Some(2)),
        ("IFD width", vec![], vec![(256, 13, 1, 2)], Some(2)),
        (
            "first of two widths",
            vec![],
            vec![(256, 3, 2, two(2, 9))],
            Some(2),
        ),
        (
            "first of two formats",
            vec![],
            vec![(339, 3, 2, two(1, 2))],
            Some(2),
        ),
        ("opaque format", vec![], vec![(339, 7, 1, 2)], Some(2)),
        ("negative planar", vec![], vec![(284, 6, 1, 255)], Some(2)),
        ("text photometric", vec![], vec![(262, 2, 1, 65)], Some(2)),
        (
            "short invalid text",
            vec![],
            vec![(270, 2, 1, 0xb5)],
            Some(2),
        ),
        ("invalid text", vec![], vec![(270, 2, 6, 12)], Some(2)),
        ("opaque bytes", vec![], vec![(34675, 7, 6, 12)], Some(2)),
        ("strip in header", vec![], vec![(273, 4, 1, 0)], Some(2)),
        ("text in header", vec![], vec![(270, 2, 5, 0)], Some(2)),
        ("resolution", vec![], vec![(282, 5, 1, 18)], Some(2)),
        ("last width is zero", vec![], vec![(256, 4, 1, 0)], None),
        ("opaque width", vec![], vec![(256, 7, 1, 2)], None),
        ("last depth is opaque", vec![], vec![(258, 7, 1, 8)], None),
        ("text resolution", vec![], vec![(282, 2, 1, 0)], None),
        (
            "first resolution",
            vec![(282, 4, 1, 72)],
            vec![(282, 5, 1, 18)],
            None,
        ),
        (
            "first value out of bounds",
            vec![(270, 2, 9, 1 << 30)],
            vec![(270, 2, 1, 0)],
            None,
        ),
        ("text tile width", vec![], vec![(322, 2, 1, 65)], None),
        ("huge strip", vec![], vec![(279, 4, 1, u32::MAX)], None),
    ];
    for (name, before, after, width) in cases {
        let page = [before, base.to_vec(), after].concat();
        let raw = bytes(&tiff_ifds(&data, &[page]));
        let expected = match width {
            Some(w) => format!(
                "  let full = tiff.decode(raw)?[0]\n  assert full.width == {w}\n  \
                 assert tiff.decode_page(raw, 0)? == full\n  \
                 assert tiff.index(raw)?.page(0)?.tags == full.tags"
            ),
            None => "  assert tiff.decode(raw).is_err() && tiff.index(raw).is_err()".into(),
        };
        let out = run_with(json!({}), &format!("  let raw = {raw}\n{expected}"));
        assert!(out.ends_with("Ok(())\n"), "{name}: {out}");
    }

    // An Array[Int] can hold values that are not bytes, in either a text or
    // an opaque tag, inline or out of line.
    for (kind, count, value) in [(7, 6, 12), (7, 2, 0), (2, 6, 12)] {
        let page = [base.to_vec(), vec![(34675, kind, count, value)]].concat();
        let file = tiff_ifds(&data, &[page]);
        // The inline value is the last field before the next-IFD offset.
        let at = if count > 4 { 14 } else { file.len() - 8 };
        let raw = bytes(&file);
        ok(
            json!({}),
            &format!(
                r#"
  let good = {raw}
  assert tiff.decode_page(good, 0)? == tiff.decode(good)?[0]
  for value in [300, -1, 256] {{
    let mut raw = good
    raw[{at}] = value
    assert err_has(tiff.decode(raw), "byte outside")
    assert err_has(tiff.index(raw), "byte outside")
    assert err_has(tiff.decode_page(raw, 0), "byte outside")
    assert err_has(tiff.decode_roi(raw, 0, 0, 0, 1, 1), "byte outside")
  }}
"#
            ),
        );
    }
}

#[test]
fn tiff_rejects_empty_bits_per_sample_and_shares_one_decoded_budget() {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    // BitsPerSample with zero values used to index an empty list.
    let empty_bits = tiff_ifds(
        &[7],
        &[vec![
            (256, 4, 1, 1),
            (257, 4, 1, 1),
            (258, 3, 0, 0),
            (273, 4, 1, 8),
            (279, 4, 1, 1),
        ]],
    );
    // A 1×1 image stored in one 2048×2048 Deflate tile (4 MiB once inflated).
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&vec![0u8; 2048 * 2048]).unwrap();
    let tile = z.finish().unwrap();
    let page = |n: u32| {
        vec![
            (256, 4, 1, 1),
            (257, 4, 1, 1),
            (258, 3, 1, 8),
            (259, 3, 1, 8),
            (322, 4, 1, 2048),
            (323, 4, 1, 2048),
            (324, 4, 1, 8),
            (325, 4, 1, n),
        ]
    };
    let one = tiff_ifds(&tile, &[page(tile.len() as u32)]);
    let three = tiff_ifds(&tile, &vec![page(tile.len() as u32); 3]);
    // 20 tags that all point at the same 100,000 bytes.
    let shared = vec![9u8; 100_000];
    let mut tags = vec![
        (256, 4, 1, 1),
        (257, 4, 1, 1),
        (258, 3, 1, 8),
        (273, 4, 1, 8),
        (279, 4, 1, 1),
    ];
    for i in 0..20 {
        tags.push((40000 + i, 1, 100_000, 8));
    }
    let tagged = tiff_ifds(&shared, &[tags]);
    for (name, data) in [
        ("bits.tif", &empty_bits),
        ("one.tif", &one),
        ("three.tif", &three),
        ("tags.tif", &tagged),
    ] {
        fs::write(dir.path().join(name), data).unwrap();
    }
    ok(
        json!({ "read_root": dir.path() }),
        r#"
  assert err_has(await tiff.read("bits.tif"), "invalid TIFF BitsPerSample")
  assert (await tiff.read("one.tif"))?[0].data == [0.0]
  assert err_has(await tiff.read("three.tif"), "decoded size limit exceeded by TIFF strips")
  assert err_has(await tiff.read("tags.tif"), "decoded size limit exceeded by TIFF tags")
"#,
    );
}

/// A CDF-1 file with one dimension of `len` and `vars` char variables that
/// all start at the same data offset.
fn netcdf_shared_char(len: u32, vars: u32) -> Vec<u8> {
    let mut h = b"CDF\x01".to_vec();
    let put = |h: &mut Vec<u8>, v: u32| h.extend_from_slice(&v.to_be_bytes());
    put(&mut h, 0);
    put(&mut h, 0x0A);
    put(&mut h, 1);
    put(&mut h, 1);
    h.extend_from_slice(b"x\0\0\0");
    put(&mut h, len);
    h.extend_from_slice(&[0; 8]);
    put(&mut h, 0x0B);
    put(&mut h, vars);
    let mut begins = Vec::new();
    for i in 0..vars {
        put(&mut h, 4);
        h.extend_from_slice(format!("v{i:03}").as_bytes());
        put(&mut h, 1);
        put(&mut h, 0);
        h.extend_from_slice(&[0; 8]);
        put(&mut h, 2);
        put(&mut h, len);
        begins.push(h.len());
        put(&mut h, 0);
    }
    let start = h.len() as u32;
    for at in begins {
        h[at..at + 4].copy_from_slice(&start.to_be_bytes());
    }
    h.extend(std::iter::repeat_n(b'a', len as usize));
    h
}

#[test]
fn netcdf_char_variables_count_toward_the_shared_limits() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("two.nc"), netcdf_shared_char(400_000, 2)).unwrap();
    fs::write(dir.path().join("three.nc"), netcdf_shared_char(400_000, 3)).unwrap();
    ok(
        json!({ "read_root": dir.path() }),
        r#"
  let two = (await nc.read("two.nc"))?
  assert two.variables.len() == 2 && two.variables[1].text.len() == 400000
  assert err_has(await nc.read("three.nc"), "element limit")
"#,
    );
}

#[test]
fn zarr_rejects_separators_and_prefixes_that_could_leave_the_array() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir(&root).unwrap();
    ok(
        json!({ "read_root": root, "create_root": root }),
        r#"
  let m = zarr.array_v2([4], [2], "<f8", zarr.NoCodec)?
  assert err_has(m.with_separator("/../../outside/"), "separator")
  assert err_has(m.with_separator(""), "separator")
  let mut bad = m
  bad.separator = "/../../outside/"
  assert err_has(await zarr.write_dir("a.zarr", bad, [1.0, 2.0, 3.0, 4.0]), "separator")
  assert err_has(zarr.write(zarr.store(), "", bad, [1.0, 2.0, 3.0, 4.0]), "separator")
  assert err_has(zarr.encode_entries(bad, [1.0, 2.0, 3.0, 4.0]), "separator")
  let mut v3 = zarr.array_v3([4], [2], "float64", zarr.NoCodec)?
  v3.prefix = "../c"
  assert err_has(await zarr.write_dir("b.zarr", v3, [1.0, 2.0, 3.0, 4.0]), "prefix")
  let mut v2p = m
  v2p.prefix = "c"
  assert err_has(zarr.encode_entries(v2p, [1.0, 2.0, 3.0, 4.0]), "no prefix")
  let v2 = "{\"zarr_format\": 2, \"shape\": [4], \"chunks\": [2], \"dtype\": \"<f8\", \"compressor\": null, \"fill_value\": 0, \"filters\": null, \"order\": \"C\", \"dimension_separator\": \"/../x\"}"
  assert err_has(zarr.parse_metadata(v2, ""), "separator")
  let good = zarr.metadata_json(zarr.array_v3([4], [2], "float64", zarr.NoCodec)?)?
  assert err_has(zarr.parse_metadata(good.replace("\"separator\": \"/\"", "\"separator\": \"..\""), ""), "separator")
  // A tampered store is refused before any chunk key is built.
  let store = zarr.store().set("zarr.json", bytes.utf8(good.replace("\"separator\": \"/\"", "\"separator\": \"\\\\\""))?)
  assert err_has(zarr.read(store, ""), "separator")
  (await zarr.write_dir("ok.zarr", m.with_separator("/")?, [1.0, 2.0, 3.0, 4.0]))?
"#,
    );
    assert!(!dir.path().join("outside").exists());
    assert!(root.join("ok.zarr/.zarray").exists());
    assert!(!root.join("a.zarr").exists() && !root.join("b.zarr").exists());
}

// ------------------------------------------------- review regressions (P1/P2)

#[test]
fn projections_terminate_for_huge_inputs_and_handle_the_poles() {
    ok(
        json!({}),
        r#"
  let merc = geo.epsg(3857)?
  let far = geo.unproject(merc, geo.Projected { easting: 1e25, northing: 0.0 })?
  assert far.lat == 0.0 && far.lon >= -180.0 && far.lon <= 180.0
  assert geo.unproject(merc, geo.Projected { easting: -1e300, northing: 1e7 })?.lon.abs() <= 180.0
  // Transverse Mercator at the pole: r = 0 must not produce NaN.
  let utm = geo.epsg(32654)?
  let north = geo.project(utm, geo.lat_lon(90.0, 141.0)?)?
  let pole = geo.unproject(utm, north)?
  assert pole.lat == 90.0 && pole.lon == 141.0
  let south = geo.unproject(geo.epsg(32754)?, geo.project(geo.epsg(32754)?, geo.lat_lon(-90.0, 141.0)?)?)?
  assert south.lat == -90.0
  // Lambert conic with n < 0 (southern cone): the South Pole is the apex.
  let lcc = geo.epsg(3112)?
  let apex = geo.project(lcc, geo.lat_lon(-90.0, 50.0)?)?
  assert close(geo.unproject(lcc, apex)?.lat, -90.0, 0.000000001)
  assert err_has(geo.project(lcc, geo.lat_lon(90.0, 0.0)?), "opposite pole")
  // Albers: the pole maps back to the pole, and points past it are off the map.
  let aea = geo.epsg(5070)?
  let top = geo.project(aea, geo.lat_lon(90.0, -96.0)?)?
  assert geo.unproject(aea, top)?.lat == 90.0
  assert err_has(geo.unproject(aea, geo.Projected { easting: 0.0, northing: 3e7 }), "outside the Albers")
  assert err_has(geo.unproject(aea, geo.Projected { easting: 1e25, northing: 1e25 }), "outside the Albers")
"#,
    );
}

#[test]
fn proto_text_nesting_is_bounded_and_wire_rules_follow_the_spec() {
    let mut deep = String::new();
    for i in 0..70 {
        deep.push_str(&format!("message M{i} {{ "));
    }
    deep.push_str(&"}".repeat(70));
    let mut ok_depth = String::new();
    for i in 0..10 {
        ok_depth.push_str(&format!("message M{i} {{ int32 f = 1; "));
    }
    ok_depth.push_str(&"}".repeat(10));
    let body = format!(
        r#"
  assert err_has(pb.parse_proto({deep:?}), "nesting exceeds 64")
  assert pb.parse_proto({ok_depth:?})?.messages.len() == 10
  let s = pb.parse_proto("syntax = \"proto3\"; message P {{ sint32 a = 1; P child = 2; string name = 3; int64 id = 4; }}")?
  // sint32 reads the low 32 bits of the varint before zigzag decoding.
  assert pb.decode_message(s, "P", [8, 255, 255, 255, 255, 31])?.get("a") == Some(pb.VInt(-2147483648))
  // Repeated occurrences of a singular submessage merge field by field.
  let merged = pb.decode_message(s, "P", [18, 2, 32, 7, 18, 3, 26, 1, 120])?.get("child").unwrap()
  assert merged.get("id") == Some(pb.VInt(7)) && merged.get("name") == Some(pb.VString("x"))
  assert err_has(pb.parse_proto("message A {{ int32 a = 0xFFFFFFFFFFFFFFFFFF; }}"), "too large")
  assert pb.parse_proto("message A {{ int32 a = 0x10; }}")?.message("A")?.fields[0].number == 16
"#,
        deep = deep,
        ok_depth = ok_depth,
    );
    ok(json!({}), &body);
}

#[test]
fn units_msgpack_zarr_and_netcdf_edge_cases() {
    ok(
        json!({}),
        r#"
  assert units.parse("Em")?.scale == 1000000000000000000.0
  assert units.parse("exameter")?.scale == 1000000000000000000.0
  assert err_has(units.parse("m99"), "exponent outside")
  assert err_has(units.parse("m^-17"), "exponent outside")
  assert err_has(units.convert([1.0], "days since 1970-01-01", "days since 2000-01-01"), "reference times")
  assert units.convert([1.0], "days since 1970-01-01", "hours since 1970-01-01")? == [24.0]

  assert err_has(mp.encode(mp.Ext(1, [300])), "byte outside")
  assert err_has(mp.encode(mp.Ext(1, [-1, 2])), "byte outside")

  assert err_has(zarr.array_v2([0, 2000000], [1, 1], "<f8", zarr.NoCodec), "element limit")
  let v3 = zarr.metadata_json(zarr.array_v3([4], [2], "float64", zarr.GzipCodec)?)?
  let gzip = "{\"name\": \"gzip\", \"configuration\": {\"level\": 5}}"
  let twice = v3.replace("\"level\": 5\n      }\n    }", "\"level\": 5\n      }\n    }, " + gzip)
  assert twice != v3
  assert err_has(zarr.parse_metadata(twice, ""), "more than one compression codec")
  assert err_has(zarr.parse_metadata(v3.replace("\"gzip\"", "\"zlib\""), ""), "not zlib")

  let d = nc.dataset().with_dimension("x", 4)
  let v = nc.variable("v", nc.NcShort, ["x"], [1.0, -1.0, -2.0, 4.0]).with_attribute(nc.number_attribute("missing_value", nc.NcShort, [-1.0, -2.0]))
  let back = nc.decode(nc.encode(d.with_variable(v))?)?.variable("v")?
  assert back.masked() == [Some(1.0), None, None, Some(4.0)]
  assert err_has(nc.encode(nc.dataset().with_dimension("x", 1).with_dimension("x", 2)), "duplicate NetCDF dimension")
"#,
    );
}
