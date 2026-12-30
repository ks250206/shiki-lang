use std::fs;
use std::process::{Command, Output};
use tempfile::tempdir;

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

fn run_ok(src: &str, target: Option<&str>) -> String {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test.shiki");
    fs::write(&path, src).unwrap();
    let out = match target {
        None => cli(&["run", path.to_str().unwrap()]),
        Some(t) => cli(&["run", path.to_str().unwrap(), "--target", t]),
    };
    assert!(
        out.status.success(),
        "target={target:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn wasmgc_repeated_xml_and_large_ini_sections() {
    // The WasmGC closure table holds 65,536 environments. Exercise both
    // short XML paths, a large section and repeated saves in one guest.
    let src = r#"import std.xml
import std.ini

fn main() -> Result[Unit, String] effects { Console } {
  // Stage 0 WasmGC supports explicit fields and the library defaults.
  let opts = xml.ParseOptions { max_bytes: 6, max_depth: 1 }
  assert xml.parse_with("<根/>", opts)?.name == "根"
  assert xml.parse_with("<根/> ", opts) == Err("XML input exceeds 6 bytes")
  assert xml.parse("<r/>") == xml.parse_with("<r/>", xml.default_parse_options())
  let rich = "<!--a--><r a=\"x\"><?p q?><![CDATA[<b>]]></r><?end?>"
  for _ in 0..<80001 {
    assert xml.parse_lossless(rich)?.to_string()? == rich
  }
  let mut n = 0
  for _ in 0..<140000 {
    n += xml.escape("a<b").len()
    assert xml.escape("plain text") == "plain text"
    assert xml.unescape("a&lt;b") == "a<b"
  }
  println(n)
  let mut lines: Array[String] = []
  for i in 0..<28000 {
    lines = lines.push("k" + i.to_string() + "=v")
  }
  let doc = ini.parse(lines.join("\n"))?
  let entries = doc.section("").unwrap()
  assert entries[0].0 == "k0" && entries[27999].0 == "k27999"
  println(entries.len())
  let small = ini.parse(lines.slice(0, 50).unwrap().join("\n"))?
  let mut bytes = 0
  for _ in 0..<2000 { bytes += small.to_string().byte_len() }
  println(bytes)
  Ok(())
}
"#;
    assert_eq!(run_ok(src, Some("wasm-gc")), "840000\n28000\n778000\n");
}

#[test]
fn webformat_does_not_export_scanner_helpers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test.shiki");
    for call in [r#"utf8("a")"#, "slice([97], 0, 1)", r#"spans("a", [97])"#] {
        let source = format!("import std.webformat\nfn main() {{ let _ = webformat.{call} }}");
        fs::write(&path, source).unwrap();
        let out = cli(&["check", path.to_str().unwrap()]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains("SHK-N001"),
            "{call}: {error}"
        );
    }
}

#[test]
fn otp_sha512_rfc6238_vectors_and_uri_364() {
    let src = r#"
import std.bytes
import std.otp

fn main() -> Result[Unit, String] effects { Console } {
  // RFC 6238 Appendix B 64-byte ASCII seed for HMAC-SHA-512
  let secret = bytes.utf8("1234567890123456789012345678901234567890123456789012345678901234")?
  let opts = otp.TotpOptions { digits: 8, period_secs: 30, skew_steps: 1, algorithm: otp.Sha512 }
  assert otp.totp(secret, 59, opts)? == "90693936"
  assert otp.totp(secret, 1111111109, opts)? == "25091201"
  assert otp.totp(secret, 1234567890, opts)? == "93441116"
  assert otp.totp(secret, 20000000000, opts)? == "47863826"
  assert otp.verify_totp(secret, "90693936", 59, opts)? == Some(1)
  let uri = otp.to_otpauth_uri("user@example.com", secret, Some("Shiki"), opts)?
  assert uri.contains("algorithm=SHA512")
  let parsed = otp.from_otpauth_uri(uri)?
  assert parsed.algorithm == otp.Sha512
  assert parsed.digits == 8
  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(src, None), "ok\n");
    assert_eq!(run_ok(src, Some("native")), "ok\n");
}

#[test]
fn units_energy_pressure_and_dsp_filtfilt_padding_392() {
    let src = r#"
import std.units
import std.dsp

fn main() -> Result[Unit, String] effects { Console } {
  let mj = units.convert([1.0], "kWh", "MJ")?[0]
  assert (mj - 3.6).abs() < 1e-12
  let wh = units.convert([1.0], "MWh", "kWh")?[0]
  assert (wh - 1000.0).abs() < 1e-12
  let pa_psi = units.convert([1.0], "psi", "Pa")?[0]
  assert (pa_psi - 6894.757293168361).abs() < 1e-9
  let torr = units.convert([1.0], "atm", "Torr")?[0]
  assert (torr - 760.0).abs() < 1e-9
  let mmhg = units.convert([760.0], "mmHg", "Pa")?[0]
  assert (mmhg - 101325.0144354).abs() < 1e-4
  let mah = units.convert([1.0], "Ah", "mAh")?[0]
  assert (mah - 1000.0).abs() < 1e-12

  // Constant DC signal must have zero edge transient under filtfilt.
  let bq = dsp.butterworth_lowpass(10.0, 100.0)?
  let mut dc: Array[F64] = []
  for _ in 0..<32 { dc = dc.push(5.0) }
  let out_dc = dsp.filtfilt(dc, bq)
  assert out_dc.len() == 32
  for i in 0..<32 {
    assert (out_dc[i] - 5.0).abs() < 1e-11
  }

  // Linear ramp should have minimal edge transient (< 0.05 vs > 10.0 unpadded).
  let mut ramp: Array[F64] = []
  for i in 0..<40 { ramp = ramp.push(i.to_f64()) }
  let out_ramp = dsp.filtfilt(ramp, bq)
  assert (out_ramp[0] - 0.0).abs() < 0.05
  assert (out_ramp[39] - 39.0).abs() < 0.05
  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(src, None), "ok\n");
    assert_eq!(run_ok(src, Some("js")), "ok\n");
}

#[test]
fn graph_scc_wcc_bellman_ford_floyd_warshall_391() {
    let src = r#"
import std.graph

fn main() -> Result[Unit, String] effects { Console } {
  // Directed graph with two SCCs: {0, 1, 2} and {3, 4}, plus isolated {5}
  let mut g = graph.directed(6)?
  g = g.add_edge(0, 1, 1.0)?
  g = g.add_edge(1, 2, 1.0)?
  g = g.add_edge(2, 0, 1.0)?
  g = g.add_edge(2, 3, 1.0)?
  g = g.add_edge(3, 4, 1.0)?
  g = g.add_edge(4, 3, 1.0)?
  let sccs = g.strongly_connected_components()
  assert sccs.len() == 3
  assert sccs.contains([0, 1, 2])
  assert sccs.contains([3, 4])
  assert sccs.contains([5])

  let wccs = g.weakly_connected_components()
  assert wccs.len() == 2

  // Negative edge weights (no negative cycle)
  let mut ng = graph.directed(4)?
  ng = ng.add_edge(0, 1, 4.0)?
  ng = ng.add_edge(0, 2, 5.0)?
  ng = ng.add_edge(2, 1, -3.0)?
  ng = ng.add_edge(1, 3, 2.0)?
  let bf = ng.bellman_ford(0)?
  assert bf.distance(0)? == Some(0.0)
  assert bf.distance(1)? == Some(2.0)
  assert bf.distance(2)? == Some(5.0)
  assert bf.distance(3)? == Some(4.0)
  assert bf.reconstruct_path(0, 3)? == Some([0, 2, 1, 3])

  let fw = ng.floyd_warshall()?
  assert fw[0][3] == Some(4.0)
  assert fw[2][3] == Some(-1.0)
  assert fw[3][0] == None

  // Negative cycle detection
  let mut cyc = graph.directed(3)?
  cyc = cyc.add_edge(0, 1, 1.0)?
  cyc = cyc.add_edge(1, 2, -3.0)?
  cyc = cyc.add_edge(2, 0, 1.0)?
  assert cyc.bellman_ford(0).is_err()
  assert cyc.floyd_warshall().is_err()
  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(src, None), "ok\n");
    assert_eq!(run_ok(src, Some("native")), "ok\n");
}

#[test]
fn optimize_two_phase_simplex_neg_rhs_eq_infeasible_389() {
    let src = r#"
import std.optimize

fn main() -> Result[Unit, String] effects { Console } {
  // 1) Lower bound via negative b_ub: min 2x + 3y s.t. x >= 2 (-x <= -2), y >= 1 (-y <= -1), x + y <= 10
  let s1 = optimize.simplex([2.0, 3.0], [[-1.0, 0.0], [0.0, -1.0], [1.0, 1.0]], [-2.0, -1.0, 10.0])?
  assert (s1.x[0] - 2.0).abs() < 1e-8
  assert (s1.x[1] - 1.0).abs() < 1e-8
  assert (s1.objective - 7.0).abs() < 1e-8

  // 2) Equality constraint: min x + 4y s.t. x + y = 5, x <= 3, y >= 1
  let s2 = optimize.simplex_eq(
    [1.0, 4.0],
    [[1.0, 0.0], [0.0, -1.0]],
    [3.0, -1.0],
    [[1.0, 1.0]],
    [5.0],
  )?
  assert (s2.x[0] - 3.0).abs() < 1e-8
  assert (s2.x[1] - 2.0).abs() < 1e-8
  assert (s2.objective - 11.0).abs() < 1e-8

  // 3) Infeasible LP: x <= 1 and x >= 3 (-x <= -3)
  let inf = optimize.simplex([1.0], [[1.0], [-1.0]], [1.0, -3.0])
  assert inf.is_err()

  // 4) Unbounded LP: min -x s.t. x >= 1 (-x <= -1)
  let unb = optimize.simplex([-1.0], [[-1.0]], [-1.0])
  assert unb.is_err()

  // 5) Nearly-infeasible equality LP must never return negative x (P1-1 regression)
  let neg_x_inf = optimize.simplex_eq(
    [0.0, 1.0],
    [],
    [],
    [[1.0, 0.0], [1.0, -0.000000001]],
    [1.0, 1.00000005],
  )
  assert neg_x_inf.is_err()

  // 6) Tiny infeasibility (x >= 1e-8 and x <= 0) must be rejected
  let tiny_inf = optimize.simplex([1.0], [[-1.0], [1.0]], [-1e-8, 0.0])
  assert tiny_inf.is_err()

  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(src, None), "ok\n");
    assert_eq!(run_ok(src, Some("js")), "ok\n");
}

#[test]
fn schema_pattern_ref_prefix_items_if_then_else_361() {
    let src = r##"
import std.schema

fn main() -> Result[Unit, String] effects { Console } {
  // 1) pattern
  let p_schema = "{\"type\":\"string\",\"pattern\":\"^[a-z]+-[0-9]+$\"}"
  assert schema.validate_json(p_schema, "\"abc-123\"")?.is_empty()
  assert !schema.validate_json(p_schema, "\"ABC-123\"")?.is_empty()
  assert schema.validate_json("{\"pattern\":\"[unclosed\"}", "42").is_err()

  // 2) $ref + $defs
  let ref_schema = "{\"$defs\":{\"pos\":{\"type\":\"integer\",\"minimum\":1}},\"type\":\"object\",\"properties\":{\"id\":{\"$ref\":\"#/$defs/pos\"}},\"required\":[\"id\"]}"
  assert schema.validate_json(ref_schema, "{\"id\":5}")?.is_empty()
  assert !schema.validate_json(ref_schema, "{\"id\":0}")?.is_empty()
  assert schema.validate_json("{\"$ref\":\"#/$defs/missing\"}", "1").is_err()
  // Cycle detection via ref hop cap
  assert schema.validate_json("{\"$defs\":{\"a\":{\"$ref\":\"#/$defs/a\"}},\"$ref\":\"#/$defs/a\"}", "1").is_err()

  // Percent-encoded JSON Pointer in $ref (RFC 6901 §6)
  let pct_schema = "{\"$defs\":{\"my key\":{\"type\":\"integer\"}},\"$ref\":\"#/$defs/my%20key\"}"
  assert schema.validate_json(pct_schema, "7")?.is_empty()
  assert !schema.validate_json(pct_schema, "\"x\"")?.is_empty()

  // Deep recursive tree schema (20 levels) succeeds because instance depth and ref hops are tracked separately
  let tree_schema = "{\"$id\":\"https://example.com/tree\",\"type\":\"object\",\"properties\":{\"child\":{\"$ref\":\"#\"}},\"additionalProperties\":false}"
  let mut deep_doc = "{}"
  for _ in 0..<20 { deep_doc = "{\"child\":" + deep_doc + "}" }
  assert schema.validate_json(tree_schema, deep_doc)?.is_empty()

  // Nested $id in subschema fails closed instead of silently resolving against the wrong resource
  let nested_id = "{\"$defs\":{\"y\":{\"type\":\"integer\"},\"x\":{\"$id\":\"http://ex/x\",\"$defs\":{\"y\":{\"type\":\"string\"}},\"$ref\":\"#/$defs/y\"}},\"$ref\":\"#/$defs/x\"}"
  assert schema.validate_json(nested_id, "\"s\"").is_err()

  // Exponential $ref fan-out bomb terminates fast with budget error
  let bomb = "{\"$defs\":{\"l0\":{\"allOf\":[{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"},{\"$ref\":\"#/$defs/l1\"}]},\"l1\":{\"allOf\":[{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"},{\"$ref\":\"#/$defs/l2\"}]},\"l2\":{\"allOf\":[{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"},{\"$ref\":\"#/$defs/l3\"}]},\"l3\":{\"allOf\":[{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"},{\"$ref\":\"#/$defs/l4\"}]},\"l4\":{\"allOf\":[{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"},{\"$ref\":\"#/$defs/l5\"}]},\"l5\":{\"allOf\":[{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"},{\"$ref\":\"#/$defs/l6\"}]},\"l6\":{\"type\":\"integer\"}},\"$ref\":\"#/$defs/l0\"}"
  assert schema.validate_json(bomb, "1").is_err()

  // 3) prefixItems + items
  let tup_schema = "{\"type\":\"array\",\"prefixItems\":[{\"type\":\"string\"},{\"type\":\"integer\"}],\"items\":false}"
  assert schema.validate_json(tup_schema, "[\"x\", 1]")?.is_empty()
  assert schema.validate_json(tup_schema, "[\"x\"]")?.is_empty()
  assert !schema.validate_json(tup_schema, "[\"x\", 1, true]")?.is_empty()
  assert !schema.validate_json(tup_schema, "[1, \"x\"]")?.is_empty()

  // 4) if / then / else
  let cond_schema = "{\"type\":\"object\",\"if\":{\"properties\":{\"kind\":{\"const\":\"pro\"}},\"required\":[\"kind\"]},\"then\":{\"required\":[\"key\"]},\"else\":{\"properties\":{\"limit\":{\"maximum\":10}}}}"
  assert schema.validate_json(cond_schema, "{\"kind\":\"pro\",\"key\":\"k1\"}")?.is_empty()
  assert !schema.validate_json(cond_schema, "{\"kind\":\"pro\"}")?.is_empty()
  assert schema.validate_json(cond_schema, "{\"kind\":\"free\",\"limit\":5}")?.is_empty()
  assert !schema.validate_json(cond_schema, "{\"kind\":\"free\",\"limit\":20}")?.is_empty()

  println("ok")
  Ok(())
}
"##;
    assert_eq!(run_ok(src, None), "ok\n");
    assert_eq!(run_ok(src, Some("js")), "ok\n");
}

#[test]
fn archive_tar_dir_pax_and_zip_roundtrip_362() {
    let src = r#"
import std.archive
import std.bytes

fn main() -> Result[Unit, String] effects { Console } {
  let opts = archive.default_extract_options()

  // 1) PAX long path (> 100 bytes) TAR round-trip
  let long_name = "deep/" + "segment_".repeat(15) + "file.txt"
  assert long_name.byte_len() > 120
  let e1 = archive.entry(long_name, bytes.utf8("pax payload")?)?
  let e2 = archive.entry("short.txt", bytes.utf8("hello")?)?
  let tar_bytes = archive.to_tar([e1, e2])?
  let tar_out = archive.from_tar(tar_bytes, opts)?
  assert tar_out.len() == 2
  assert tar_out[0].name == long_name
  assert bytes.from_utf8(tar_out[0].data)? == "pax payload"
  assert tar_out[1].name == "short.txt"

  // 2) TAR with a directory entry ('5') prepended before a file
  let mut dir_hdr: Array[Int] = []
  for _ in 0..<512 { dir_hdr = dir_hdr.push(0) }
  let dname = bytes.utf8("sub/")?
  for i in 0..<dname.len() { dir_hdr[i] = dname[i] }
  let mode_b = bytes.utf8("0000755")?
  for i in 0..<mode_b.len() { dir_hdr[100 + i] = mode_b[i] }
  let zero11 = bytes.utf8("00000000000")?
  for i in 0..<zero11.len() {
    dir_hdr[124 + i] = zero11[i]
    dir_hdr[136 + i] = zero11[i]
  }
  for i in 148..<156 { dir_hdr[i] = 32 }
  dir_hdr[156] = 53 // '5' directory
  let ustar = [117, 115, 116, 97, 114, 0, 48, 48]
  for i in 0..<ustar.len() { dir_hdr[257 + i] = ustar[i] }
  let mut sum = 0
  for b in dir_hdr { sum += b }
  let mut v = sum
  let mut digs: Array[Int] = []
  for _ in 0..<6 {
    digs = digs.push(48 + (v & 7))
    v = v >> 3
  }
  let cks = digs.reverse()
  for i in 0..<6 { dir_hdr[148 + i] = cks[i] }
  dir_hdr[154] = 0
  dir_hdr[155] = 32
  let tar_with_dir = dir_hdr.concat(tar_bytes)
  let dir_out = archive.from_tar(tar_with_dir, opts)?
  assert dir_out.len() == 2
  assert dir_out[0].name == long_name

  // 3) ZIP round-trip (Stored empty + short + Deflate compressible + UTF-8 path + mtime)
  let z1 = archive.entry("empty.txt", [])?
  let z2 = archive.Entry { name: "docs/日本語.txt", data: bytes.utf8("compressible ".repeat(40))?, mode: 493, mtime: 1700000000 }
  let z3 = archive.entry("tiny.bin", [1, 2, 3])?
  let zip_bytes = archive.to_zip([z1, z2, z3])?
  let zip_out = archive.from_zip(zip_bytes, opts)?
  assert zip_out.len() == 3
  assert zip_out[0].name == "empty.txt" && zip_out[0].data.is_empty()
  assert zip_out[1].name == "docs/日本語.txt"
  assert zip_out[1].mode == 493
  assert zip_out[1].mtime == 1700000000
  assert bytes.from_utf8(zip_out[1].data)? == "compressible ".repeat(40)
  assert zip_out[2].data == [1, 2, 3]

  // Corrupt local header CRC-32 must fail (local vs central header cross-check)
  let mut bad_zip = zip_bytes
  bad_zip[14] = bad_zip[14] ^ 255
  assert archive.from_zip(bad_zip, opts).is_err()

  // Corrupt local filename (discrepancy vs central directory) must fail
  let mut mismatch_zip = zip_bytes
  mismatch_zip[30] = 88 // 'e' -> 'X' in "empty.txt"
  assert archive.from_zip(mismatch_zip, opts).is_err()

  // Corrupt payload byte must fail CRC-32 check
  let mut bad_payload = zip_bytes
  let mut flipped = false
  for i in 0..<bad_payload.len() {
    if !flipped && i > 40 && bad_payload[i] == 1 && i + 2 < bad_payload.len() && bad_payload[i + 1] == 2 && bad_payload[i + 2] == 3 {
      bad_payload[i] = 9
      flipped = true
    }
  }
  assert flipped
  assert archive.from_zip(bad_payload, opts).is_err()

  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(src, None), "ok\n");
    assert_eq!(run_ok(src, Some("native")), "ok\n");
}

#[test]
fn forward_gradient_preserves_seed_order_and_edge_cases() {
    let src = r#"
import std.autodiff as ad

fn main() {
  let f = fn(a: Array[ad.Dual]) { a[0].mul(a[1]).add(a[2].mul(a[2])) }
  assert ad.forward_gradient(f, []).unwrap_err() == "expected nonempty matrix"
  let (value, grad) = ad.forward_gradient(f, [2.0, 3.0, 4.0]).unwrap()
  assert value == 22.0 && grad == [3.0, 2.0, 8.0]
  let seed = fn(a: Array[ad.Dual]) { ad.Dual.new(a[1].der, a[0].der) }
  assert ad.forward_gradient(seed, [0.0, 1.0]).unwrap() == (1.0, [1.0, 0.0])
  let zero = 0.0
  let (inf, tangent) = ad.forward_gradient(fn(a: Array[ad.Dual]) { a[0] }, [1.0 / zero]).unwrap()
  assert !inf.is_finite() && tangent == [1.0]
  let (nan, _) = ad.forward_gradient(fn(a: Array[ad.Dual]) { a[0] }, [zero / zero]).unwrap()
  assert nan.is_nan()
}
"#;
    assert_eq!(run_ok(src, None), "");
    assert_eq!(run_ok(src, Some("native")), "");
    assert_eq!(run_ok(src, Some("js")), "");
}

#[test]
fn autodiff_bulk_array_ops_and_rfft_grad_390() {
    let bulk_src = r#"
fn main() -> Result[Unit, String] effects { Console } {
  let g_add = [1.0, 2.0, 3.0].grad(fn(v: Array[F64]) { v.add(v).iter().sum() })?
  for i in 0..<3 { assert (g_add[i] - 2.0).abs() < 1e-9 }

  let g_sub = [1.0, 2.0, 3.0].grad(fn(v: Array[F64]) { v.sub([10.0, 20.0, 30.0]).iter().sum() })?
  for i in 0..<3 { assert (g_sub[i] - 1.0).abs() < 1e-9 }

  let g_mul = [2.0, 3.0, 4.0].grad(fn(v: Array[F64]) { v.mul(v).iter().sum() })?
  assert (g_mul[0] - 4.0).abs() < 1e-9
  assert (g_mul[1] - 6.0).abs() < 1e-9
  assert (g_mul[2] - 8.0).abs() < 1e-9

  let g_scale = [1.0, 2.0].grad(fn(v: Array[F64]) { v.scale(3.5).iter().sum() })?
  assert (g_scale[0] - 3.5).abs() < 1e-9
  assert (g_scale[1] - 3.5).abs() < 1e-9

  let g_axpy = [1.0, 2.0].grad(fn(v: Array[F64]) { v.add_scaled(2.5, v).iter().sum() })?
  assert (g_axpy[0] - 3.5).abs() < 1e-9
  assert (g_axpy[1] - 3.5).abs() < 1e-9

  // Tracked scalar argument to scale / add_scaled
  let g_k = (2.0).grad(fn(k: F64) { [1.0, 3.0].add_scaled(k, [4.0, 5.0]).iter().sum() })?
  assert (g_k - 9.0).abs() < 1e-9

  // Tracked shift, shift2d, roll2d, stencil2d (including tracked fill & weights), and select
  let g_shift = [1.0, 2.0, 3.0, 4.0].grad(fn(v: Array[F64]) {
    let s = v.shift(1, v[0] * 2.0)
    s[0] * 1.0 + s[1] * 2.0 + s[2] * 3.0 + s[3] * 4.0
  })?
  // s = [v[1], v[2], v[3], 2*v[0]] => grad = [8, 1, 2, 3]
  assert (g_shift[0] - 8.0).abs() < 1e-9
  assert (g_shift[1] - 1.0).abs() < 1e-9
  assert (g_shift[2] - 2.0).abs() < 1e-9
  assert (g_shift[3] - 3.0).abs() < 1e-9

  let g_s2d = [1.0, 2.0, 3.0, 4.0].grad(fn(v: Array[F64]) {
    v.shift2d(2, 1, 0, v[3]).iter().sum()
  })?
  // shift2d(2, 1, 0, v[3]) = [v[1], v[3], v[3], v[3]] => grad = [0, 1, 0, 3]
  assert (g_s2d[0] - 0.0).abs() < 1e-9
  assert (g_s2d[1] - 1.0).abs() < 1e-9
  assert (g_s2d[2] - 0.0).abs() < 1e-9
  assert (g_s2d[3] - 3.0).abs() < 1e-9

  let g_roll = [1.0, 2.0, 3.0, 4.0].grad(fn(v: Array[F64]) {
    let r = v.roll2d(2, 1, 1)
    r[0] * 1.0 + r[1] * 2.0 + r[2] * 3.0 + r[3] * 4.0
  })?
  // roll2d(2, 1, 1) swaps diagonally: [v[3], v[2], v[1], v[0]] => grad = [4, 3, 2, 1]
  assert (g_roll[0] - 4.0).abs() < 1e-9
  assert (g_roll[1] - 3.0).abs() < 1e-9
  assert (g_roll[2] - 2.0).abs() < 1e-9
  assert (g_roll[3] - 1.0).abs() < 1e-9

  let g_st = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0].grad(fn(v: Array[F64]) {
    let w = [0.0, 1.0, 0.0, 1.0, -4.0, 1.0, 0.0, 1.0, 0.0]
    let out = v.stencil2d(3, w, 0.0)
    out[4]
  })?
  // interior cell (1,1) = v[1] + v[3] - 4*v[4] + v[5] + v[7]
  assert (g_st[1] - 1.0).abs() < 1e-9
  assert (g_st[3] - 1.0).abs() < 1e-9
  assert (g_st[4] + 4.0).abs() < 1e-9
  assert (g_st[5] - 1.0).abs() < 1e-9
  assert (g_st[7] - 1.0).abs() < 1e-9

  let g_sel = [2.0, 3.0, 4.0].grad(fn(v: Array[F64]) {
    [true, false, true].select(v.scale(2.0), v.scale(5.0)).iter().sum()
  })?
  assert (g_sel[0] - 2.0).abs() < 1e-9
  assert (g_sel[1] - 5.0).abs() < 1e-9
  assert (g_sel[2] - 2.0).abs() < 1e-9

  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(bulk_src, None), "ok\n");
    assert_eq!(run_ok(bulk_src, Some("native")), "ok\n");
    assert_eq!(run_ok(bulk_src, Some("js")), "ok\n");

    let rfft_src = r#"
fn spectral_loss(x: Array[F64]) -> F64 {
  let bins = x.rfft().unwrap()
  let mut total = 0.0
  for k in 0..<bins.len() {
    let w = (k + 1).to_f64()
    let m = bins[k].abs()
    total += w * m * m
  }
  total
}

fn main() -> Result[Unit, String] effects { Console } {
  // Power-of-two rfft (radix-2)
  let x8 = [0.5, -1.2, 2.3, 0.7, -0.4, 1.8, -0.9, 1.1]
  let g8 = x8.grad(spectral_loss)?
  let eps = 1e-6
  for i in 0..<8 {
    let mut xp = x8
    let mut xm = x8
    xp[i] = x8[i] + eps
    xm[i] = x8[i] - eps
    let fd = (spectral_loss(xp) - spectral_loss(xm)) / (2.0 * eps)
    assert (g8[i] - fd).abs() < 1e-5
  }

  // Non-power-of-two rfft (Bluestein)
  let x6 = [1.0, -0.5, 0.8, 2.1, -1.3, 0.4]
  let g6 = x6.grad(spectral_loss)?
  for i in 0..<6 {
    let mut xp = x6
    let mut xm = x6
    xp[i] = x6[i] + eps
    xm[i] = x6[i] - eps
    let fd = (spectral_loss(xp) - spectral_loss(xm)) / (2.0 * eps)
    assert (g6[i] - fd).abs() < 1e-5
  }

  // Second-order HVP through rfft
  let v4 = [1.0, -1.0, 0.5, 0.25]
  let x4 = [0.3, 1.2, -0.7, 0.9]
  let hvp = x4.hvp(spectral_loss, v4)?
  let mut x4p = x4
  let mut x4m = x4
  for i in 0..<4 {
    x4p[i] = x4[i] + eps * v4[i]
    x4m[i] = x4[i] - eps * v4[i]
  }
  let gp = x4p.grad(spectral_loss)?
  let gm = x4m.grad(spectral_loss)?
  for i in 0..<4 {
    let fd = (gp[i] - gm[i]) / (2.0 * eps)
    assert (hvp[i] - fd).abs() < 1e-4
  }

  println("ok")
  Ok(())
}
"#;
    assert_eq!(run_ok(rfft_src, None), "ok\n");
    assert_eq!(run_ok(rfft_src, Some("native")), "ok\n");
}

fn repo_fixture(path: &str, target: &[&str]) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(path);
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("run")
        .arg(&path)
        .args(target)
        .arg("--no-cache")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{target:?} {}:\n{}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

const INTERPRETER: &[&str] = &["--target", "interpreter"];
const NATIVE_CORE: &[&str] = &["--target", "native", "--pipeline", "core"];

#[test]
fn symmetric_and_hermitian_eigensolvers_match_jacobi_695() {
    for target in [INTERPRETER, NATIVE_CORE] {
        assert_eq!(repo_fixture("science-core/eigen.shiki", target), "ok\n");
    }
}

#[test]
fn eigensolver_bits_agree_between_interpreter_and_native_core_695() {
    let src = r#"
import std.linalg

fn main() -> Result[Unit, String] effects { Console } {
  let n = 12
  let mut re = Array.filled(n * n, 0.0)
  let mut im = Array.filled(n * n, 0.0)
  for i in 0..<n {
    for j in 0..=i {
      let x = 1.0 / (i + j + 1).to_f64()
      let y = if i == j { 0.0 } else { 1.0 / (i - j + 2).to_f64() }
      re[i * n + j] = x
      re[j * n + i] = x
      im[i * n + j] = y
      im[j * n + i] = -y
    }
  }
  let a = linalg.from_flat(n, n, re)?
  let h = linalg.complex_from_real_imag(a, linalg.from_flat(n, n, im)?)?
  let e = linalg.eigh(a)?
  println((e.values, e.vectors.to_flat(), e.iterations))
  println(linalg.eigvalsh(a)?)
  let c = linalg.eigh_complex(h)?
  println((c.values, c.vectors.raw_re(), c.vectors.raw_im(), c.iterations))
  println(linalg.eigvalsh_complex(h)?)
  Ok(())
}
"#;
    let dir = tempdir().unwrap();
    let path = dir.path().join("bits.shiki");
    fs::write(&path, src).unwrap();
    let path = path.to_str().unwrap();
    let interpreted = repo_fixture(path, INTERPRETER);
    assert_eq!(interpreted.lines().count(), 4);
    assert_eq!(interpreted, repo_fixture(path, NATIVE_CORE));
}

#[test]
fn plate_sans_exports_uppercase_greek_698() {
    let interpreted = repo_fixture("plot-scene/greek.shiki", INTERPRETER);
    assert!(interpreted.ends_with("ok\n"));
    // Export needs the host codecs, which Stage 0 has no Core lowering for.
    // With SHIKI_STAGE2_BIN or an embedded Stage 2 this is the Native Core route.
    let native = repo_fixture("plot-scene/greek.shiki", &["--target", "native"]);
    assert_eq!(interpreted, native);
}

#[test]
fn plot_fonts_metrics_styles_and_fallback_710() {
    let interpreted = repo_fixture("plot-scene/fonts.shiki", INTERPRETER);
    assert!(interpreted.ends_with("ok\n"));
    // The same route as the Greek fixture above.
    let native = repo_fixture("plot-scene/fonts.shiki", &["--target", "native"]);
    assert_eq!(interpreted, native);
}

#[test]
fn plot_clips_rgba_cmyk_and_compression_711_713() {
    let interpreted = repo_fixture("plot-scene/clip_rgba_cmyk.shiki", INTERPRETER);
    assert!(interpreted.ends_with("ok\n"));
    let native = repo_fixture("plot-scene/clip_rgba_cmyk.shiki", &["--target", "native"]);
    assert_eq!(interpreted, native);
}

#[test]
fn plot_bezier_patterns_gradients_and_transforms_712() {
    let interpreted = repo_fixture("plot-scene/bezier_patterns_gradients.shiki", INTERPRETER);
    assert!(interpreted.ends_with("ok\n"));
    let native = repo_fixture(
        "plot-scene/bezier_patterns_gradients.shiki",
        &["--target", "native"],
    );
    assert_eq!(interpreted, native);
}

#[test]
fn plot_bitmap_rasterizer_strip_culling_and_hatch_parity_779() {
    let interpreted = repo_fixture(
        "plot-scene/bitmap_rasterizer_perf_parity.shiki",
        INTERPRETER,
    );
    assert!(interpreted.ends_with("ok\n"));
    let native = repo_fixture(
        "plot-scene/bitmap_rasterizer_perf_parity.shiki",
        &["--target", "native"],
    );
    assert_eq!(interpreted, native);
}
