use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(source: &str) {
    let source = source.to_owned();
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let program = load(&source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
            let mut output = vec![];
            let policy: Policy = serde_json::from_value(json!({})).unwrap();
            check(&program)
                .unwrap()
                .run_with(&mut output, &policy)
                .unwrap();
            assert_eq!(String::from_utf8(output).unwrap(), "");
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn in_place_mutations_preserve_snapshots_and_depth_limits() {
    verify(
        r#"
fn main() {
  // Map snapshot isolation across in-place insert and remove.
  let mut m: Map[String, Int] = Map.new()
  for i in 0..<80 { m = m.insert("k" + i.to_string(), i) }
  let snap_m = m
  m = m.insert("k0", 999)
  m = m.remove("k1")
  m = m.insert("k80", 80)
  assert snap_m.len() == 80
  assert snap_m.get("k0") == Some(0)
  assert snap_m.get("k1") == Some(1)
  assert snap_m.get("k80") == None
  assert m.len() == 80
  assert m.get("k0") == Some(999)
  assert m.get("k1") == None
  assert m.get("k80") == Some(80)

  // Set snapshot isolation across in-place insert and remove.
  let mut s: Set[Int] = Set.new()
  for i in 0..<80 { s = s.insert(i) }
  let snap_s = s
  s = s.remove(0)
  s = s.insert(100)
  assert snap_s.contains(0)
  assert !snap_s.contains(100)
  assert !s.contains(0)
  assert s.contains(100)

  // String self-concatenation snapshot isolation.
  let mut text = ""
  for i in 0..<100 { text = text + "ab" }
  let snap_text = text
  text = text + "Z"
  assert snap_text.len() == 200
  assert text.len() == 201
  assert snap_text != text

  // Deque and BinaryHeap Braun tree CoW snapshot isolation.
  let mut q: Deque[Int] = Deque.new()
  for i in 0..<40 { q = q.push_back(i) }
  for i in 0..<10 { q = q.push_front(-1 - i) }
  let snap_q = q
  q = q.push_back(999)
  q = q.push_front(-999)
  assert snap_q.len() == 50
  assert snap_q.front() == Some(-10)
  assert snap_q.back() == Some(39)
  assert q.len() == 52
  assert q.front() == Some(-999)
  assert q.back() == Some(999)

  let mut h: BinaryHeap[Int] = BinaryHeap.min()
  for i in 0..<40 { h = h.push(40 - i) }
  let snap_h = h
  h = h.push(-5)
  assert snap_h.peek() == Some(1)
  assert h.peek() == Some(-5)

  // Array nested replacement preserves value semantics and depth updates.
  let mut nested: Array[Array[Int]] = [[1, 2], [3, 4]]
  let snap_nested = nested
  nested[0] = [99]
  assert snap_nested[0] == [1, 2]
  assert nested[0] == [99]
}
"#,
    );
}

#[test]
fn lazy_chunked_map_and_set_ranges_and_exact_counts() {
    verify(
        r#"
fn main() {
  // Cross multiple 64-item BTree cursor chunks (63, 64, 65, 130).
  let mut m: Map[Int, Int] = Map.new()
  let mut s: Set[Int] = Set.new()
  for i in 0..<130 {
    m = m.insert(i, i * 10)
    s = s.insert(i)
  }
  assert m.keys().count() == 130
  assert m.values().count() == 130
  assert m.entries().count() == 130
  assert s.iter().count() == 130

  let ks = m.keys().collect()
  let vs = m.values().collect()
  let es = m.entries().collect()
  assert ks.len() == 130
  assert ks[0] == 0 && ks[63] == 63 && ks[64] == 64 && ks[129] == 129
  assert vs[64] == 640 && vs[129] == 1290
  assert es[64] == (64, 640) && es[129] == (129, 1290)

  // Half-open and inclusive ranges across chunk boundaries, empty, singleton, and early take.
  let r1 = m.range(10, 90).collect()
  assert r1.len() == 80
  assert r1[0] == (10, 100) && r1[79] == (89, 890)
  let r2 = m.range_inclusive(10, 90).collect()
  assert r2.len() == 81
  assert r2[0] == (10, 100) && r2[80] == (90, 900)
  assert m.range(50, 50).collect().is_empty()
  assert m.range(60, 50).collect().is_empty()
  assert m.range_inclusive(50, 50).collect() == [(50, 500)]
  assert m.range_inclusive(60, 50).collect().is_empty()
  assert m.range(0, 130).take(5).collect().len() == 5

  let sr1 = s.range(10, 90).collect()
  assert sr1.len() == 80 && sr1[0] == 10 && sr1[79] == 89
  let sr2 = s.range_inclusive(10, 90).collect()
  assert sr2.len() == 81 && sr2[0] == 10 && sr2[80] == 90
  assert s.range(50, 50).collect().is_empty()
  assert s.range_inclusive(50, 50).collect() == [50]
  assert s.range_inclusive(60, 50).collect().is_empty()

  // Exact upper boundary (i64::MAX) in range_inclusive must terminate cleanly.
  let max_i = 9223372036854775807
  let mut sm: Set[Int] = Set.new()
  sm = sm.insert(max_i - 1)
  sm = sm.insert(max_i)
  assert sm.range_inclusive(max_i - 1, max_i).collect() == [max_i - 1, max_i]
  let mut mm: Map[Int, Int] = Map.new()
  mm = mm.insert(max_i, 7)
  assert mm.range_inclusive(max_i, max_i).collect() == [(max_i, 7)]

  // O(1) exact count parity on ranges and iterator pipelines.
  assert (0..<1000).count() == 1000
  assert (0..=1000).count() == 1001
  assert (5..<5).count() == 0
  assert (5..=4).count() == 0
  assert (max_i..=max_i).count() == 1
  assert (0..<100).skip(25).take(30).count() == 30
  assert (0..<100).map(fn(x: Int) { x * 2 }).count() == 100
  assert (0..<100).filter(fn(x: Int) { x % 2 == 0 }).count() == 50
  assert (0..<10).zip(0..<4).count() == 4
  assert (0..<10).chain(0..<7).count() == 17
}
"#,
    );
}

#[test]
fn packed_array_fast_paths_and_numeric_vm_edge_cases() {
    verify(
        r#"
fn main() {
  // Packed Int array ops
  let ints = [5, 2, 2, 9, 1, 5, 3]
  assert ints.slice(1, 5).unwrap() == [2, 2, 9, 1]
  assert ints.sorted() == [1, 2, 2, 3, 5, 5, 9]
  assert ints.contains(9)
  assert !ints.contains(42)
  assert ints.index_of(2) == Some(1)
  assert ints.index_of(42) == None
  assert ints.dedup() == [5, 2, 9, 1, 5, 3]
  assert ints.unique() == [5, 2, 9, 1, 3]
  assert ints.reverse() == [3, 5, 1, 9, 2, 2, 5]
  assert ints.windows(3).len() == 5
  assert ints.chunks(3).len() == 3

  // Packed F64 array ops including -0.0 and NaN
  let nan = 0.0 / 0.0
  let fs = [3.0, -0.0, 0.0, nan, 1.0, 1.0]
  assert fs.contains(0.0)
  assert fs.contains(-0.0)
  assert !fs.contains(nan)
  assert fs.index_of(0.0) == Some(1)
  assert fs.index_of(nan) == None
  assert fs.dedup().len() == 4
  let sorted_fs = fs.sorted()
  assert sorted_fs[0] == -0.0 && sorted_fs[4] == 3.0 && !sorted_fs[5].is_finite()

  // Expanded numeric VM: ..= with i64::MAX, break/continue, if expr, bitwise, math, push.
  let max_i = 9223372036854775807
  let mut steps = 0
  for i in (max_i - 2)..=max_i {
    steps += 1
  }
  assert steps == 3

  let mut acc: Array[Int] = []
  let mut bits = 0
  for i in 0..=20 {
    if i % 2 == 1 { continue }
    if i > 14 { break }
    let v = if i % 4 == 0 { i | 1 } else { i ^ 3 }
    bits = bits + (v & 15)
    acc = acc.push(v)
  }
  assert acc == [1, 1, 5, 5, 9, 9, 13, 13]
  assert bits == 56

  let mut sum_f = 0.0
  let mut out_f: Array[F64] = []
  for i in 1..=10 {
    let x = i.to_f64() * 0.25
    let y = (x.sin().abs() + x.cos().abs() + x.sqrt() + x.exp().ln() + x.tanh()).floor().min(10.0).max(0.0)
    sum_f += y
    out_f = out_f.push(y)
  }
  assert out_f.len() == 10
  assert sum_f > 0.0 && sum_f.is_finite()
}
"#,
    );
}

#[test]
fn pure_shiki_deep_optimizations_edge_cases() {
    verify(
        r#"
import std.data
import std.linalg
import std.dsp
import std.ml
import std.schema
import std.serde
import std.geometry
import std.graph
import std.interp
import std.expr
import std.cron
import std.time
import std.collections as col
import std.image
import std.numpy as np
import std.optimize
import std.plot
import std.xml
import std.markdown as md
import std.template as tpl

fn main() {
  // std.data: single-pass CSV inference (large int > 2^53 stays Int, mixed stays String),
  // stable sort_by with nulls and Int.MIN, inner & left joins.
  let min_i = -9223372036854775807 - 1
  let df = data.frame([
    data.Ints(data.nullable("id", [Some(10), None, Some(min_i), Some(10), Some(5)])),
    data.Strings(data.nullable("tag", [Some("a"), Some("n"), Some("m"), Some("b"), Some("c")])),
    data.Bools(data.nullable("flag", [Some(true), None, Some(false), Some(true), Some(false)])),
  ]).unwrap()
  let asc = data.sort_by(df, "id", false).unwrap()
  assert data.ints(asc, "id").unwrap().values == [Some(min_i), Some(5), Some(10), Some(10), None]
  assert data.strings(asc, "tag").unwrap().values == [Some("m"), Some("c"), Some("a"), Some("b"), Some("n")]
  let desc = data.sort_by(df, "id", true).unwrap()
  assert data.ints(desc, "id").unwrap().values == [Some(10), Some(10), Some(5), Some(min_i), None]
  assert data.strings(desc, "tag").unwrap().values == [Some("a"), Some("b"), Some("c"), Some("m"), Some("n")]
  let b_asc = data.sort_by(df, "flag", false).unwrap()
  assert data.bools(b_asc, "flag").unwrap().values == [Some(false), Some(false), Some(true), Some(true), None]
  assert data.strings(b_asc, "tag").unwrap().values == [Some("m"), Some("c"), Some("a"), Some("b"), Some("n")]

  // std.linalg: thin QR on tall matrix, native inv & solve & least_squares, jacobi_eigen 1x1 and 5x5.
  let tall = linalg.from_rows([
    [1.0, 2.0],
    [3.0, 4.0],
    [5.0, 6.0],
    [7.0, 9.0],
  ]).unwrap()
  let qrf = linalg.qr(tall).unwrap()
  assert qrf.q.row_count() == 4 && qrf.q.col_count() == 2
  assert qrf.r.row_count() == 2 && qrf.r.col_count() == 2
  let recon = qrf.q.matmul(qrf.r).unwrap()
  for r in 0..<4 {
    for c in 0..<2 {
      assert (recon.get(r, c).unwrap() - tall.get(r, c).unwrap()).abs() < 1e-12
    }
  }
  let sq = linalg.from_rows([[4.0, 1.0, 0.0], [1.0, 3.0, 1.0], [0.0, 1.0, 2.0]]).unwrap()
  let inv_sq = linalg.inv(sq).unwrap()
  let prod = sq.matmul(inv_sq).unwrap()
  for r in 0..<3 {
    for c in 0..<3 {
      let target = if r == c { 1.0 } else { 0.0 }
      assert (prod.get(r, c).unwrap() - target).abs() < 1e-12
    }
  }
  let eig1 = linalg.jacobi_eigen(linalg.from_rows([[7.5]]).unwrap(), 10, 1e-12).unwrap()
  assert eig1.values == [7.5]

  // std.dsp: flat direct convolution (>= 32) matches naive convolution, sliding median_filter matches direct.
  let mut a: Array[F64] = []
  let mut b: Array[F64] = []
  for i in 0..<40 {
    a = a.push((i.to_f64() * 0.3).sin())
    b = b.push((i.to_f64() * 0.2).cos())
  }
  let conv = dsp.convolve(a, b).unwrap()
  assert conv.len() == 79
  for k in 0..<79 {
    let mut ref_v = 0.0
    for i in 0..<40 {
      let j = k - i
      if j >= 0 && j < 40 { ref_v += a[i] * b[j] }
    }
    assert (conv[k] - ref_v).abs() < 1e-11
  }
  let sig = [5.0, 1.0, 5.0, 2.0, 9.0, 2.0, 2.0, 8.0, 3.0, 4.0, 1.0, 1.0]
  let med = dsp.median_filter(sig, 5).unwrap()
  for i in 0..<sig.len() {
    let mut win: Array[F64] = []
    for k in -2..=2 {
      win = win.push(sig[(i + k).max(0).min(sig.len() - 1)])
    }
    assert med[i] == win.sorted()[2]
  }

  // std.schema: uniqueItems fast paths (> 8 strings, > 8 ints) and mixed Int(1) == Float(1.0).
  let s_unique = serde.parse_json("{\"type\":\"array\",\"uniqueItems\":true}").unwrap()
  let ok_strs = serde.parse_json("[\"a\",\"b\",\"c\",\"d\",\"e\",\"f\",\"g\",\"h\",\"i\",\"j\"]").unwrap()
  let dup_strs = serde.parse_json("[\"a\",\"b\",\"c\",\"d\",\"e\",\"f\",\"g\",\"h\",\"i\",\"a\"]").unwrap()
  let dup_mixed = serde.parse_json("[1,2,3,4,5,6,7,8,9,1.0]").unwrap()
  assert schema.is_valid(s_unique, ok_strs).unwrap()
  assert !schema.is_valid(s_unique, dup_strs).unwrap()
  assert !schema.is_valid(s_unique, dup_mixed).unwrap()

  // std.ml: analytical gradient models converge and reject invalid inputs cleanly.
  let log_m = ml.logistic([1.0, 2.0, 3.0, 10.0, 11.0, 12.0], [0.0, 0.0, 0.0, 1.0, 1.0, 1.0], 0.5, 200).unwrap()
  assert ml.probability(log_m, 1.0) < 0.2
  assert ml.probability(log_m, 12.0) > 0.8
  let reg_m = ml.fit_linear_tol([[1.0, 2.0], [2.0, 1.0], [3.0, 4.0], [4.0, 3.0]], [5.0, 4.0, 11.0, 10.0], 0.1, 500, 1e-9).unwrap()
  assert (ml.predict_linear(reg_m, [3.0, 4.0]).unwrap() - 11.0).abs() < 1e-4

  // std.geometry: convex_hull & spatial_grid3d with negative coordinates.
  let hull = geometry.convex_hull([
    geometry.vec2(0.0, 0.0), geometry.vec2(2.0, 0.0), geometry.vec2(1.0, 0.0),
    geometry.vec2(2.0, 2.0), geometry.vec2(0.0, 2.0), geometry.vec2(1.0, 1.0),
  ])
  assert hull.len() == 4
  let grid = geometry.spatial_grid3d([
    geometry.vec3(-1.5, -0.5, 0.2), geometry.vec3(-1.2, -0.3, 0.4), geometry.vec3(5.0, 5.0, 5.0),
  ], 1.0).unwrap()
  assert grid.neighbors_within(geometry.vec3(-1.4, -0.4, 0.3), 1.0).unwrap().len() == 2

  // std.interp: Grid2D bicubic on linear field stays exact; Chebyshev recurrence matches sin.
  let g2 = interp.grid2d([0.0, 1.0, 3.0, 4.0], [0.0, 2.0, 5.0], [
    0.0, 1.0, 3.0, 4.0,
    4.0, 5.0, 7.0, 8.0,
    10.0, 11.0, 13.0, 14.0,
  ]).unwrap()
  assert (g2.eval_bicubic(2.2, 3.1).unwrap() - (2.2 + 2.0 * 3.1)).abs() < 1e-12
  let cheb = interp.chebyshev_fit(fn(x: F64) { x.sin() }, -1.0, 1.0, 12).unwrap()
  assert (cheb.eval(0.5).unwrap() - 0.5.sin()).abs() < 1e-10

  // std.expr: O(N) differentiation on wide tree.
  let ex = expr.parse("sin(x^2) + cos(y) * x^3").unwrap()
  let dex = ex.diff("x").unwrap().simplify()
  let v = dex.eval([("x", 1.5), ("y", 0.5)]).unwrap()
  let expected = 2.0 * 1.5 * (1.5 * 1.5).cos() + 0.5.cos() * 3.0 * 1.5 * 1.5
  assert (v - expected).abs() < 1e-10

  // std.cron: direct minute check in next_after.
  let ce = cron.parse("15,45 9 * * *").unwrap()
  let ts0 = time.parse("2026-06-01T09:16:00Z").unwrap()
  let nxt = ce.next_after(ts0, "UTC", 2).unwrap().unwrap()
  assert time.format(nxt, "UTC").unwrap() == "2026-06-01T09:45:00Z"

  // std.collections: LruCache in-place shift order.
  let mut lru = col.lru_cache[String, Int](3).unwrap()
  lru = lru.put("a", 1).put("b", 2).put("c", 3)
  let (got, lru2) = lru.get("a")
  assert got == Some(1)
  assert lru2.keys() == ["b", "c", "a"]
  let lru3 = lru2.put("d", 4)
  assert lru3.keys() == ["c", "a", "d"]

  // std.image & std.numpy & std.optimize & std.xml & std.markdown & std.template & std.plot.
  let im = image.rgb(2, 2, [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]).unwrap()
  assert im.flip_horizontal().unwrap().flip_horizontal().unwrap().pixels == im.pixels
  assert im.flip_vertical().unwrap().flip_vertical().unwrap().pixels == im.pixels
  assert im.rotate90().unwrap().rotate90().unwrap().rotate90().unwrap().rotate90().unwrap().pixels == im.pixels
  let na = np.array([1.0, 2.0, 3.0, 4.0], [2, 2]).unwrap()
  let nb = np.array([5.0, 6.0, 7.0, 8.0], [2, 2]).unwrap()
  assert np.values(np.add(na, nb).unwrap()) == [6.0, 8.0, 10.0, 12.0]
  assert np.values(np.matmul(na, nb).unwrap()) == [19.0, 22.0, 43.0, 50.0]
  let sol = optimize.simplex([-3.0, -2.0], [[1.0, 1.0], [2.0, 1.0]], [4.0, 5.0]).unwrap()
  assert (sol.objective - (-9.0)).abs() < 1e-9
  let xdoc = xml.parse("<root a=\"1&amp;2\">日本語<![CDATA[<raw>]]></root>").unwrap()
  assert xdoc.attr("a") == Some("1&2")
  assert xdoc.text_content() == "日本語<raw>"
  assert md.to_html("**日本語** `a<b`").unwrap() == "<p><strong>日本語</strong> <code>a&lt;b</code></p>"
  assert tpl.render_text("Hi {{ name }}!", serde.Object([("name", serde.Text("世界"))])).unwrap() == "Hi 世界!"
  let hist = plot.histogram("h", ("x", [0.0, 0.2, 0.4, 0.6, 0.8, 1.0]), 5).unwrap()
  let p = plot.auto_panel("x", "count", [hist], false, false).unwrap()
  assert plot.svg("t", [p]).unwrap().contains("<rect")
}
"#,
    );
}

#[test]
fn pure_shiki_and_zero_dep_modules_keep_runtime_features_empty() {
    let source = r#"
import std.ai
import std.serde
import std.xml
import std.markdown
import std.template
import std.expr
import std.crystal
import std.linalg
import std.numeric
import std.ml

fn main() {
  let _ = serde.parse_json("{\"a\":1}").unwrap()
  let _ = xml.parse("<r/>").unwrap()
  let _ = markdown.to_html("**hi**").unwrap()
  let _ = template.render_text("{{ a }}", serde.Object([("a", serde.Int(1))])).unwrap()
  let _ = expr.parse("x + 1").unwrap()
  let _ = linalg.solve(linalg.identity(2).unwrap(), [1.0, 2.0]).unwrap()
  let _ = ml.fit_linear_qr([[1.0], [2.0], [3.0]], [2.0, 4.0, 6.0]).unwrap()
  let _ = numeric.rk4(fn(_t: F64, y: F64) { y }, 0.0, 1.0, 1.0, 4).unwrap()
  let tok = ai.tokenizer(["a", "b"]).unwrap()
  let _ = ai.encode(tok, "ab").unwrap()
  let _ = crystal.from_cif("data_t\n_cell_length_a 5.0\n_cell_length_b 5.0\n_cell_length_c 5.0\n_cell_angle_alpha 90\n_cell_angle_beta 90\n_cell_angle_gamma 90\n_space_group_IT_number 1\nloop_\n_atom_site_label\n_atom_site_type_symbol\n_atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\nSi1 Si 0 0 0\n").unwrap()
}
"#;
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert!(
        checked.runtime_features().is_empty(),
        "unexpected runtime features: {:?}",
        checked.runtime_features()
    );
}

#[test]
fn opus_review_regression_edge_cases() {
    verify(
        r#"
import std.numeric
import std.dsp
import std.geometry
import std.linalg
import std.ml
import std.data
import std.optimize
import std.otp
import std.ai
import std.numpy as np
import std.graph

fn exp_decay(x: F64, p: Array[F64]) -> F64 {
  p[0] * (-x / p[1]).exp()
}

fn main() {
  // 1. Badly-scaled nonlinear curve_fit (A = 2e6, tau = 1.5e-3).
  let xs = [0.0, 0.0005, 0.001, 0.0015, 0.002, 0.003, 0.004, 0.005]
  let ys = xs.iter().map(fn(x: F64) { exp_decay(x, [2000000.0, 0.0015]) }).collect()
  let fit = numeric.curve_fit(exp_decay, xs, ys, [1500000.0, 0.002]).unwrap()
  assert (fit.params[0] - 2000000.0).abs() < 1e-3
  assert (fit.params[1] - 0.0015).abs() < 1e-10
  assert fit.covariance[0][0].is_finite() && fit.covariance[1][1].is_finite()

  // 2. dsp.convolve exact integers (len >= 32), high dynamic range, and 0.0 * Inf = NaN.
  let mut ones: Array[F64] = []
  for i in 0..<40 { ones = ones.push(1.0) }
  let c_int = dsp.convolve(ones, ones).unwrap()
  assert c_int.len() == 79
  assert c_int[0] == 1.0 && c_int[39] == 40.0 && c_int[78] == 1.0

  let mut hdr_a: Array[F64] = []
  let mut hdr_b: Array[F64] = []
  for i in 0..<40 {
    hdr_a = hdr_a.push(if i == 0 { 1.0e12 } else if i == 39 { 1.0e-3 } else { 0.0 })
    hdr_b = hdr_b.push(if i == 0 { 1.0 } else { 0.0 })
  }
  let c_hdr = dsp.convolve(hdr_a, hdr_b).unwrap()
  assert c_hdr[0] == 1.0e12
  assert c_hdr[39] == 1.0e-3

  let inf = 1.0 / 0.0
  let c_nan = dsp.convolve([0.0], [inf]).unwrap()
  assert c_nan[0] != c_nan[0]

  // 3. geometry.convex_hull with -0.0 and +0.0 coordinates.
  let hull = geometry.convex_hull([
    geometry.vec2(0.0, 0.0),
    geometry.vec2(-0.0, 1.0),
    geometry.vec2(1.0, 0.0),
    geometry.vec2(1.0, 1.0),
    geometry.vec2(0.5, 0.5),
    geometry.vec2(0.0, 1.0),
  ])
  assert hull.len() == 4
  let mut has_origin = false
  for p in hull {
    if p.x == 0.0 && p.y == 0.0 { has_origin = true }
  }
  assert has_origin

  // 4. linalg.matmul IEEE 0.0 * Inf = NaN and exact linalg.solve / ml.fit_linear_qr parity.
  let a_inf = linalg.from_rows([[0.0, 1.0]]).unwrap()
  let b_inf = linalg.from_rows([[inf], [2.0]]).unwrap()
  let p_inf = a_inf.matmul(b_inf).unwrap().get(0, 0).unwrap()
  assert p_inf != p_inf

  let m2 = linalg.from_rows([[2.0, 1.0], [1.0, 3.0]]).unwrap()
  let s2 = linalg.solve(m2, [1.0, 2.0]).unwrap()
  assert s2 == [0.2, 0.6]

  let qr_m = ml.fit_linear_qr([[1.0, 0.0], [0.0, 1.0], [1.0, 1.0]], [2.0, 3.0, 5.0]).unwrap()
  assert (ml.predict_linear(qr_m, [1.0, 0.0]).unwrap() - 2.0).abs() < 1e-12
  assert (ml.predict_linear(qr_m, [0.0, 1.0]).unwrap() - 3.0).abs() < 1e-12
  assert ml.predict_linear(qr_m, [0.0, 0.0]).unwrap().abs() < 1e-12

  // 5. data.sort_by float -0.0 / +0.0 tie stability and CSV -0 preservation.
  let df_zero = data.frame([
    data.Floats(data.series("k", [0.0, -0.0, 0.0])),
    data.Strings(data.series("tag", ["first", "second", "third"])),
  ]).unwrap()
  let sorted_z = data.sort_by(df_zero, "k", false).unwrap()
  assert data.strings(sorted_z, "tag").unwrap().values == [Some("first"), Some("second"), Some("third")]

  let csv_df = data.read_csv("v\n-0\n1.5\n").unwrap()
  let v0 = data.floats(csv_df, "v").unwrap().values[0].unwrap()
  assert v0 == 0.0 && (1.0 / v0) < 0.0

  // 6. optimize.simplex exact objective.
  let sol = optimize.simplex([-3.0, -2.0], [[1.0, 1.0], [2.0, 1.0]], [4.0, 5.0]).unwrap()
  assert sol.objective == -9.0

  // 7. otp.from_base32 keeps main's exact error precedence (length -> padding -> invalid char),
  // counting Unicode characters rather than UTF-8 bytes.
  match otp.from_base32("あ") {
    Err(msg) => { assert msg == "invalid Base32 encoded length" },
    Ok(_) => { assert false },
  }
  match otp.from_base32("AB!") {
    Err(msg) => { assert msg == "invalid Base32 encoded length" },
    Ok(_) => { assert false },
  }
  match otp.from_base32("A!==") {
    Err(msg) => { assert msg == "invalid Base32 padding length" },
    Ok(_) => { assert false },
  }
  match otp.from_base32("あいうえ") {
    Err(msg) => { assert msg == "invalid Base32 character: あ" },
    Ok(_) => { assert false },
  }

  // 8. cholesky preserves row-by-row error precedence (non-PD before later asymmetry).
  let bad_chol = linalg.from_rows([[-1.0, 0.0, 0.0], [0.0, 1.0, 5.0], [0.0, 2.0, 1.0]]).unwrap()
  match linalg.cholesky(bad_chol) {
    Err(msg) => { assert msg == "matrix is not positive definite" },
    Ok(_) => { assert false },
  }

  // 9. dsp.median_filter preserves signed zeros (-0.0 vs +0.0).
  let z_med = dsp.median_filter([0.0, -0.0, 0.0, -0.0, 1.0, -0.0, 0.0], 3).unwrap()
  assert z_med[2] == 0.0 && (1.0 / z_med[2]) < 0.0
  assert z_med[4] == 0.0 && (1.0 / z_med[4]) < 0.0
  assert z_med[0] == 0.0 && (1.0 / z_med[0]) > 0.0
  assert dsp.hann_window(7).unwrap()[4] == 0.7500000000000002

  // 10. String variable fixed-width integer conversions (to_i8 / to_u16).
  let num_s = "42"
  assert num_s.to_i8().unwrap().to_int() == Some(42)
  assert num_s.to_u16().unwrap().to_int() == Some(42)
  let bad_s = "999"
  assert bad_s.to_i8() == None

  // 11. Square ai.attention remains differentiable through grad.
  let g_att = [1.0, 2.0, 3.0, 4.0].grad(fn(p: Array[F64]) {
    let q = np.array(p, [2, 2]).unwrap()
    let k = np.array([1.0, 0.5, 0.25, 1.5], [2, 2]).unwrap()
    let v = np.array([2.0, 1.0, 0.5, 3.0], [2, 2]).unwrap()
    let out = np.values(ai.attention(q, k, v, true).unwrap())
    out[0] + out[1] + out[2] + out[3]
  }).unwrap()
  assert g_att.len() == 4
  assert g_att[2].is_finite() && g_att[2].abs() > 1e-6

  // 12. High-degree star graph builds in O(V + E) and preserves edge order.
  let mut star_edges: Array[graph.Edge] = []
  for i in 1..=500 {
    star_edges = star_edges.push(graph.Edge { from: 0, to: i, weight: i.to_f64() })
  }
  let star = graph.from_edges(501, true, star_edges).unwrap()
  let nbrs0 = graph.neighbors(star, 0).unwrap()
  assert nbrs0.len() == 500
  assert nbrs0[0] == (1, 1.0) && nbrs0[499] == (500, 500.0)
}
"#,
    );
}

#[test]
fn deep_recursion_succeeds_on_small_stack_thread() {
    let program = load(
        r#"
fn sum_down(n: Int) -> Int {
  if n <= 0 { 0 } else { n + sum_down(n - 1) }
}
fn main() {
  assert sum_down(200) == 20100
}
"#,
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    let checked = check(&program).unwrap();
    std::thread::scope(|s| {
        let handle = std::thread::Builder::new()
            .name("small-stack-shiki".into())
            .stack_size(128 * 1024)
            .spawn_scoped(s, || {
                let mut output = vec![];
                let policy: Policy = serde_json::from_value(json!({})).unwrap();
                checked.run_with(&mut output, &policy).unwrap();
                assert_eq!(String::from_utf8(output).unwrap(), "");
            })
            .unwrap();
        handle.join().unwrap();
    });
}

// Issue #115: `m = m.insert/remove(..)` and `s = s.insert/remove(..)` update
// the variable's own storage. Each loop below was quadratic when an update
// copied the collection or rescanned nested values for their depth; at this
// size a quadratic loop would not finish within the test timeout.
#[test]
fn map_and_set_self_updates_are_linear_and_keep_snapshots() {
    verify(
        r#"
fn main() {
  let n = 200000
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<n { m = m.insert(i % 997, m.get(i % 997).unwrap_or(0) + i) }
  assert m.len() == 997
  assert m.get(5) == Some(20040705)

  let mut big: Map[Int, Int] = Map.new()
  for i in 0..<n { big = big.insert(i, i) }
  let half = big
  for i in 0..<n { if i % 2 == 0 { big = big.remove(i) } }
  assert big.len() == n / 2 && half.len() == n
  assert big.get(2) == None && half.get(2) == Some(2) && big.get(3) == Some(3)

  let mut s: Set[Int] = Set.new()
  for i in 0..<n { s = s.insert(i) }
  let all = s
  for i in 0..<n { if i % 3 == 0 { s = s.remove(i) } }
  assert all.len() == n && s.len() == n - (n + 2) / 3
  assert all.contains(3) && !s.contains(3) && s.contains(4)

  // Nested values: removing the deepest value must not rescan the rest.
  let mut nested: Map[Int, Array[Int]] = Map.new()
  for i in 0..<n { nested = nested.insert(i, [i, i + 1]) }
  let full = nested
  for i in 0..<n { nested = nested.remove(i) }
  for i in 0..<n { nested = nested.insert(i % 10, [i]) }
  assert full.len() == n && full.get(7) == Some([7, 8])
  assert nested.len() == 10 && nested.get(7) == Some([n - 3])

  // The conservative depth bound still admits rebuilding nested data.
  let mut deep: Map[Int, Array[Array[Int]]] = Map.new()
  deep = deep.insert(0, [[1]])
  deep = deep.remove(0)
  let mut grid: Array[Array[Int]] = []
  for i in 0..<100 { grid = grid.push([i]) }
  deep = deep.insert(1, grid)
  assert deep.get(1).unwrap_or([]).len() == 100
}
"#,
    );
}

#[test]
fn comprehensive_perf_tuning_edge_cases() {
    verify(
        r#"
import std.cache
import std.collections as col
import std.email
import std.fsm
import std.vector as vec
import std.bytes
import std.binary
import std.exact as ex

fn main() {
  // 1. Packed array equality (empty, mismatched, NaN, Display) without materializing view.
  let packed = [1.0, 2.0, 3.0]
  let empty: Array[F64] = []
  assert packed != empty && empty != packed
  assert packed == [1.0, 2.0, 3.0]
  let nan = 0.0 / 0.0
  let with_nan = [nan]
  assert with_nan != with_nan

  // 2. TtlCache exact expiry boundary (exp == now_ms), MRU get, LRU eviction & keys order.
  let mut tc = cache.ttl_cache(2).unwrap()
  tc = tc.put("a", 1, 100, 0).unwrap()
  tc = tc.put("b", 2, 200, 0).unwrap()
  assert tc.peek("a", 99) == Some(1)
  assert tc.peek("a", 100) == None
  assert tc.keys(99) == ["a", "b"]
  assert tc.keys(100) == ["b"]
  let (hit_a, tc2) = tc.get("a", 50)
  assert hit_a == Some(1) && tc2.keys(50) == ["b", "a"]
  // MRU repeat get preserves order and value.
  let (hit_a2, tc3) = tc2.get("a", 50)
  assert hit_a2 == Some(1) && tc3.keys(50) == ["b", "a"]
  // Evicts LRU ("b") when full.
  let tc4 = tc3.put("c", 3, 100, 50).unwrap()
  assert tc4.keys(50) == ["a", "c"] && tc4.peek("b", 50) == None
  // Updating existing key refreshes expiry and moves to MRU.
  let tc5 = tc4.put("a", 10, 500, 60).unwrap()
  assert tc5.keys(60) == ["c", "a"] && tc5.peek("a", 559) == Some(10)

  // 3. LruCache MRU, eviction, remove, keys order.
  let mut lc = col.lru_cache(2).unwrap()
  lc = lc.put("x", 10).put("y", 20)
  let (gx, lc2) = lc.get("x")
  assert gx == Some(10) && lc2.keys() == ["y", "x"]
  let (gx2, lc3) = lc2.get("x")
  assert gx2 == Some(10) && lc3.keys() == ["y", "x"]
  let lc4 = lc3.put("z", 30)
  assert lc4.keys() == ["x", "z"] && !lc4.contains_key("y")
  assert lc4.remove("x").keys() == ["z"]

  // 4. std.vector heap top-k exact tie-breaking (-0.0 vs +0.0 and ascending id).
  let ix = vec.index(2, vec.Dot).unwrap().add_batch(["c", "a", "b", "d"], [[0.0, 0.0], [-0.0, 0.0], [0.0, 0.0], [1.0, 0.0]]).unwrap()
  let hits = ix.search([1.0, 0.0], 3).unwrap()
  assert hits.len() == 3 && hits[0].id == "d" && hits[1].id == "a" && hits[2].id == "b"

  // 5. std.fsm CSR reachable_states BFS order and Map-indexed run errors.
  let m = fsm.machine("s0", ["s0", "s1", "s2", "s3"], [
    fsm.Transition { from: "s0", event: "e1", to: "s1" },
    fsm.Transition { from: "s0", event: "e2", to: "s2" },
    fsm.Transition { from: "s1", event: "e3", to: "s3" },
  ]).unwrap()
  assert m.reachable_states() == ["s0", "s1", "s2", "s3"]
  assert m.run(["e1", "e3"]).unwrap() == ["s0", "s1", "s3"]
  assert m.run(["e1", "missing"]).is_err()

  // 6. std.email multibyte UTF-8 encode_header boundary and recipient dedup order.
  let a1 = email.address("", "a@example.com").unwrap()
  let a2 = email.address("", "b@example.com").unwrap()
  let msg = email.message(a1, [a2, a1, a2], "あ".repeat(20)).with_cc([a1, a2]).with_text("ok")
  assert msg.recipients() == ["b@example.com", "a@example.com"]
  let raw = email.format_message(msg).unwrap()
  let parsed = email.parse_message(raw).unwrap()
  assert parsed.subject == Some("あ".repeat(20))

  // 7. std.bytes.concat & std.binary.Writer linear concat parity.
  let chunks = [[1, 2], [], [3], [4, 5, 6]]
  assert bytes.concat(chunks).unwrap() == [1, 2, 3, 4, 5, 6]
  let w = binary.writer().write_bytes([1, 2]).unwrap().write_bytes([3]).unwrap().write_bytes([4, 5, 6]).unwrap()
  assert w.to_bytes() == [1, 2, 3, 4, 5, 6]

  // 8. std.exact.Decimal direct scaled-mantissa ops (add/sub/mul/div/round/compare + negatives).
  let d1 = ex.decimal("-12.340").unwrap()
  let d2 = ex.decimal("0.06").unwrap()
  assert (d1 + d2).format() == "-12.280"
  assert (d1 - d2).format() == "-12.400"
  assert (d1 * d2).format() == "-0.74040"
  assert d1.div(ex.decimal("-0.5").unwrap(), 4, ex.HalfEven).unwrap().format() == "24.6800"
  assert d1.round(2, ex.HalfEven).unwrap().format() == "-12.34"
  assert d1.round(5, ex.HalfEven).unwrap().format() == "-12.34000"
  assert d1 < d2 && !(d2 < d1)
}
"#,
    );
    // Packed Array Display across all 4 packed kinds (Int, Float, Bool, Char).
    let program = load(
        r#"
fn main() effects { Console } {
  println([1, 2, 3])
  println([1.5, 2.5])
  println([true, false])
  println(['a', 'b'])
}
"#,
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    let checked = check(&program).unwrap();
    let mut out = Vec::new();
    checked
        .run_with(&mut out, &serde_json::from_value(json!({})).unwrap())
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "[1, 2, 3]\n[1.5, 2.5]\n[true, false]\n['a', 'b']\n"
    );
}

#[test]
fn batch2_perf_tuning_edge_cases() {
    verify(
        r##"
import std.gp
import std.learn
import std.linalg
import std.numeric
import std.stats
import std.signal
import std.dsp
import std.graph
import std.data
import std.http
import std.markdown
import std.html
import std.xml
import std.serde
import std.text
import std.url

struct PackedCfg {
  name: String,
  ints: Array[Int],
  floats: Array[F64],
  bools: Array[Bool],
  note: Option[String],
}

fn main() {
  // 1. std.gp: predict_checked, lml_from_dists, and score_candidates_flat across EI/PI/UCB.
  let k = gp.matern52(0.5, 1.0).unwrap()
  let m = gp.fit([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]], [0.0, 1.0, 1.0, 2.0], k, 1e-6).unwrap()
  let (pm, pv) = gp.predict(m, [0.5, 0.5]).unwrap()
  assert (pm - 1.0).abs() < 0.15 && pv >= 0.0
  for acq in [gp.ExpectedImprovement, gp.ProbabilityOfImprovement, gp.UpperConfidenceBound] {
    let opts = gp.bayes_options(4, 7, acq, 11).unwrap()
    let res = gp.minimize(fn(x: Array[F64]) { (x[0] - 0.5) * (x[0] - 0.5) }, [(0.0, 1.0)], opts).unwrap()
    assert res.evaluations == 7 && res.best_y.is_finite()
  }

  // 2. std.learn: binary & multiclass boosting with compiled leaves_of and inlined fdlibm pexp/pln.
  let mut lx: Array[Array[F64]] = []
  let mut ly: Array[Int] = []
  for i in 0..<24 {
    let v = i.to_f64() * 0.1
    lx = lx.push([v, v * v])
    ly = ly.push(if i < 12 { 0 } else { 1 })
  }
  let mut bopt = learn.boosting_options(7)
  bopt.rounds = 12
  bopt.max_depth = 2
  let bm = learn.fit_boosting_classifier(lx, ly, 2, bopt).unwrap()
  assert bm.classify([0.1, 0.01]).unwrap() == 0
  assert bm.classify([2.2, 4.84]).unwrap() == 1
  assert bm.train_loss[11] < bm.train_loss[0]

  // 3. std.stats + std.signal + std.dsp numeric VM paths.
  let reg = stats.linregress([1.0, 2.0, 3.0, 4.0, 5.0], [3.0, 5.0, 7.0, 9.0, 11.0]).unwrap()
  assert (reg.slope - 2.0).abs() < 1e-12 && (reg.intercept - 1.0).abs() < 1e-12
  assert stats.rank([3.0, 1.0, 2.0, 1.0]).unwrap() == [4.0, 1.5, 3.0, 1.5]
  assert stats.ttest_rel([1.0, 2.0, 3.0, 4.0], [0.5, 1.4, 2.6, 3.5]).unwrap().p_value < 0.05
  let sg = signal.savitzky_golay([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], 5, 2, 0, 1.0).unwrap()
  assert (sg[3] - 4.0).abs() < 1e-12
  let bl0 = signal.subtract_baseline([0.0, 1.0, 2.0, 3.0], [5.0, 6.0, 5.0, 6.0], [0, 2], 0).unwrap()
  assert (bl0[0]).abs() < 1e-12 && (bl0[1] - 1.0).abs() < 1e-12
  let bl1 = signal.subtract_linear_baseline([0.0, 1.0, 2.0, 3.0], [1.0, 3.5, 5.0, 7.0], 0, 3).unwrap()
  assert bl1[0].abs() < 1e-12 && (bl1[1] - 0.5).abs() < 1e-12 && bl1[3].abs() < 1e-12
  assert dsp.hamming_window(5).unwrap().len() == 5 && dsp.blackman_window(5).unwrap().len() == 5

  // 4. std.graph: swap-out add_edge and BinaryHeap.min dijkstra.
  let mut g = graph.undirected(4).unwrap()
  g = graph.add_edge(g, 0, 1, 1.5).unwrap()
  g = graph.add_edge(g, 1, 2, 2.0).unwrap()
  g = graph.add_edge(g, 0, 2, 10.0).unwrap()
  g = graph.add_edge(g, 2, 3, 0.5).unwrap()
  let sp = graph.dijkstra(g, 0).unwrap()
  assert sp.distances[3] == Some(4.0)
  assert graph.reconstruct_path(sp, 0, 3).unwrap() == Some([0, 1, 2, 3])

  // 5. std.data: lazy float backfill (-0 + large int), single-pass group_by (Int & String),
  //    Int/String join, trusted_frame ops, and CSV delimiter edge cases.
  let df = data.read_csv("id,grp,val\n1,a,-0\n2,b,1.5\n3,a,2.5\n").unwrap()
  let v0 = data.floats(df, "val").unwrap().values[0].unwrap()
  assert v0 == 0.0 && (1.0 / v0) < 0.0
  let big_df = data.read_csv("k\n9007199254740993\n1.5\n").unwrap()
  assert data.strings(big_df, "k").is_ok()
  let gs = df.group_by("grp").unwrap().sum("val").unwrap()
  assert data.strings(gs, "grp").unwrap().values == [Some("a"), Some("b")]
  let gi = df.group_by("id").unwrap().count("val").unwrap()
  assert data.ints(gi, "id").unwrap().values == [Some(1), Some(2), Some(3)]
  let right = data.frame([
    data.Ints(data.series("id", [1, 3])),
    data.Strings(data.series("tag", ["x", "z"])),
  ]).unwrap()
  let ij = df.inner_join(right, "id").unwrap()
  assert ij.row_count() == 2 && data.strings(ij, "tag").unwrap().values == [Some("x"), Some("z")]
  let lj = df.left_join(right, "id").unwrap()
  assert lj.row_count() == 3 && data.strings(lj, "tag").unwrap().values == [Some("x"), None, Some("z")]
  let renamed = df.rename("grp", "g").unwrap()
  assert renamed.rename("g", "").is_err() && renamed.rename("g", "id").is_err()
  let csv_custom = data.to_csv_options(df, data.CsvOptions { delimiter: '1', decimal: '.' }).unwrap()
  assert csv_custom.contains("\"1\"")

  // 6. std.http: ASCII + non-ASCII header case folding, query/path_params/cookies.
  let req = http.Request {
    method: "GET",
    path: "/u/hello%20world?x=1+2&y=a%3Db",
    headers: [("X-Custom", "v1"), ("K-Key", "v2"), ("Cookie", "a=1=2; b=3")],
    body: [],
  }
  assert http.header(req.headers, "x-custom") == Some("v1")
  // Unicode Kelvin sign U+212A must NOT match ASCII 'K' under ASCII-only header matching.
  assert http.header(req.headers, "\u{212A}-key") == None
  assert http.query(req).unwrap() == [("x", "1 2"), ("y", "a=b")]
  assert http.path_params("/u/{name}", req).unwrap() == Some([("name", "hello world")])
  assert http.cookies(req).unwrap() == [("a", "1=2"), ("b", "3")]

  // 7. std.html, std.markdown, std.text, std.url, std.serde, std.xml edge cases.
  assert html.render_named("{{a{{b}}", [("a{{b", "<ok>")]).unwrap() == "&lt;ok&gt;"
  assert html.render_named("{{x}}", [("x", "first"), ("x", "second")]).unwrap() == "first"
  assert html.render_named("{{unterminated", []).is_err()
  assert markdown.to_html("# H1\n\nPlain text\n\n1. one\n2. two").unwrap().contains("<ol>")
  assert text.natural_compare("a01", "a1") == 0
  assert text.natural_compare("a2", "a10") < 0
  assert text.natural_compare("n99999999999999999999", "n2") > 0
  assert text.display_width("aあb") == 4
  let u6 = url.parse("https://[::1]:8443/p?q=1#f").unwrap()
  assert u6.host == "[::1]" && u6.port == Some(8443) && u6.path == "/p" && u6.query == Some("q=1") && u6.fragment == Some("f")
  // Non-ASCII > 512 chars triggers block slicing in serde.parse_json and xml.parse.
  let wide = "あ".repeat(600)
  let jv = serde.parse_json("{\"msg\":\"" + wide + "\",\"n\":42}").unwrap()
  assert serde.get_path(jv, "/msg").unwrap() == Some(serde.Text(wide))
  let xv = xml.parse("<r><t>" + wide + "</t></r>").unwrap()
  assert xv.text_content() == wide

  // 8. Yaml/Toml direct Serialize + packed decode round-trip + None handling.
  let cfg = PackedCfg { name: "ok", ints: [1, -2, 3], floats: [1.5, 2.5], bools: [true, false], note: Some("hi") }
  let y_out = Yaml.encode(cfg).unwrap()
  let y_back: PackedCfg = Yaml.decode(y_out).unwrap()
  assert y_back == cfg
  let t_out = Toml.encode(cfg).unwrap()
  let t_back: PackedCfg = Toml.decode(t_out).unwrap()
  assert t_back == cfg
  let cfg_none = PackedCfg { name: "ok", ints: [], floats: [], bools: [], note: None }
  let y_none = Yaml.encode(cfg_none).unwrap()
  let y_none_back: PackedCfg = Yaml.decode(y_none).unwrap()
  assert y_none_back == cfg_none
  assert Toml.encode(cfg_none).is_err()

  // 9. basics.rs String non-ASCII substring + ASCII to_upper/to_lower + 0-match replace.
  let s = "aあbいc"
  assert s.substring(1, 4) == Some("あbい")
  assert s.substring(5, 5) == Some("")
  assert s.substring(6, 6) == None
  assert "Hello123!".to_lower() == "hello123!" && "Hello123!".to_upper() == "HELLO123!"
  assert "unchanged".replace("zzz", "yyy") == "unchanged"

  // 10. Opus review regression: quad_error with severe cancellation (1e9 scale).
  let (qval, qerr) = numeric.quad_error(
    fn(x: F64) { 1.0e9 * (1.0 / (1.0e-4 + (x - 0.31) * (x - 0.31)) - 1.0 / (1.0e-4 + (x - 0.69) * (x - 0.69))) },
    0.0,
    1.0,
    1.0e-6,
  ).unwrap()
  assert qval.abs() < 1.0e-3 && qerr <= 1.0e-6

  // 11. Opus review regression: StatusCustom out-of-range rejected by fallible builders.
  assert http.StatusCustom(5).text("x").is_err()
  assert http.StatusCustom(1000).json("{}").is_err()
  assert http.StatusCustom(99).html("<p/>").is_err()
  assert http.StatusCustom(299).text("ok").is_ok()

  // 12. Opus review regression: TOML table inside Array[Int] keeps exact error message.
  let bad_toml: Result[PackedCfg, String] = Toml.decode("name = \"a\"\nints = [{ a = 1 }]\nfloats = []\nbools = []\n")
  match bad_toml {
    Err(msg) => { assert msg.contains("expected TOML table") },
    Ok(_) => { assert false },
  }
}
"##,
    );
    // 13. Opus review regression: SHK-T003 reports the smallest ambiguous span (matches BTreeMap order).
    let ambig = load("fn main() {\n  let x = None\n}\n", |_, _| {
        Err(ErrorKind::NotFound.into())
    })
    .unwrap();
    let diag = check(&ambig).err().expect("ambiguous None must fail");
    assert_eq!(diag.code, "SHK-T003");
    assert_eq!(diag.span.start, 18, "should point at `x`, not `None`");
}

#[test]
fn hashed_map_preserves_ordering_semantics_and_short_string_keys() {
    let source = r#"
@derive(Eq, Hash)
struct PairKey {
  tag: String,
  id: Int,
}

fn main() effects { Console } {
  // 1. Random-order inserts, overwrites, and deletes preserve ascending key order.
  let mut m: Map[String, Int] = Map.new()
  let keys = [
    "zeta",
    "a",
    "middle_key_longer_than_22_bytes_for_heap_path",
    "alpha",
    "0123456789012345678901",  // exactly 22 bytes (inline boundary)
    "01234567890123456789012", // 23 bytes (heap boundary)
    "beta",
    "式unicode🍎",
    "",
  ]
  for i in 0..<keys.len() {
    m = m.insert(keys[i], i)
  }
  // Overwrite existing key (keeps sorted cache valid) and snapshot before mutation.
  let sorted_before = m.keys().collect()
  let snap = m
  m = m.insert("alpha", 99)
  assert m.get("alpha") == Some(99)
  assert snap.get("alpha") == Some(3)
  assert m.keys().collect() == sorted_before

  // Remove a key and insert a new key (invalidates sorted cache).
  m = m.remove("beta")
  m = m.insert("aardvark", 42)
  let expected_keys = [
    "",
    "0123456789012345678901",
    "01234567890123456789012",
    "a",
    "aardvark",
    "alpha",
    "middle_key_longer_than_22_bytes_for_heap_path",
    "zeta",
    "式unicode🍎",
  ]
  assert m.keys().collect() == expected_keys
  assert m.min_key() == Some("")
  assert m.max_key() == Some("式unicode🍎")
  assert m.min() == Some(("", 8))
  assert m.max() == Some(("式unicode🍎", 7))

  // Range and range_inclusive on ValueMap.
  let r_excl = m.range("a", "zeta").map(fn(p: (String, Int)) -> String { p.0 }).collect()
  assert r_excl == ["a", "aardvark", "alpha", "middle_key_longer_than_22_bytes_for_heap_path"]
  let r_incl = m.range_inclusive("a", "zeta").map(fn(p: (String, Int)) -> String { p.0 }).collect()
  assert r_incl == ["a", "aardvark", "alpha", "middle_key_longer_than_22_bytes_for_heap_path", "zeta"]
  assert m.range("zeta", "a").collect().is_empty()

  // Equality & Display are independent of insertion order.
  let mut rev_m: Map[String, Int] = Map.new()
  let mut idx = expected_keys.len() - 1
  while idx >= 0 {
    let k = expected_keys[idx]
    rev_m = rev_m.insert(k, m.get_or(k, -1))
    idx = idx - 1
  }
  assert m == rev_m
  assert m.to_string() == rev_m.to_string()

  // update / upsert / merge / filter / map_values / counts / Map.from.
  let mut u = Map.from([("b", 2), ("a", 1), ("b", 20)])
  assert u.get("b") == Some(20)
  u = u.update("missing", fn(x: Int) -> Int { x + 1 })
  assert !u.contains_key("missing")
  u = u.update("a", fn(x: Int) -> Int { x + 10 })
  u = u.upsert("c", 3, fn(x: Int) -> Int { x * 2 })
  u = u.upsert("c", 99, fn(x: Int) -> Int { x * 2 })
  assert u.entries().collect() == [("a", 11), ("b", 20), ("c", 6)]
  let u2 = u.filter(fn(k: String, v: Int) -> Bool { v >= 10 })
  assert u2.entries().collect() == [("a", 11), ("b", 20)]
  let u3 = u2.map_values(fn(v: Int) -> Int { v + 1 })
  assert u3.entries().collect() == [("a", 12), ("b", 21)]
  let merged = u3.merge(Map.from([("b", 99), ("d", 4)]))
  assert merged.entries().collect() == [("a", 12), ("b", 99), ("d", 4)]
  assert ["b", "a", "b", "c", "a", "b"].iter().counts().entries().collect() == [("a", 2), ("b", 3), ("c", 1)]

  // Nominal struct keys (@derive(Eq, Hash)): structural order compares fields
  // alphabetically by name (`id` before `tag`), so id=1 < id=2 < id=3.
  let mut nm: Map[PairKey, Int] = Map.new()
  nm = nm.insert(PairKey { tag: "b", id: 2 }, 20)
  nm = nm.insert(PairKey { tag: "a", id: 3 }, 10)
  nm = nm.insert(PairKey { tag: "a", id: 1 }, 5)
  assert nm.get(PairKey { tag: "a", id: 1 }) == Some(5)
  assert nm.values().collect() == [5, 20, 10]

  let mut tm: Map[(Int, String), Int] = Map.new()
  tm = tm.insert((2, "a"), 2)
  tm = tm.insert((1, "b"), 1)
  tm = tm.insert((1, "a"), 0)
  assert tm.values().collect() == [0, 1, 2]

  // substring(...).unwrap() fast path on inline, boundary, heap, and Unicode strings.
  let long_s = "abcdefghijklmnopqrstuvwxyz0123456789"
  assert long_s.substring(0, 22).unwrap() == "abcdefghijklmnopqrstuv"
  assert long_s.substring(0, 23).unwrap() == "abcdefghijklmnopqrstuvw"
  assert "aé式🍎b".substring(1, 4).unwrap() == "é式🍎"
}
"#;
    verify(source);
    // Verify native lowering emits borrowed map lookups and substring_unwrap.
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let lowered = check(&program).unwrap().lower().unwrap();
    assert!(lowered.contains("map_get("), "expected borrowed map_get");
    assert!(
        lowered.contains("map_get_or("),
        "expected borrowed map_get_or"
    );
    assert!(
        lowered.contains("map_contains_key("),
        "expected borrowed map_contains_key"
    );
    assert!(
        lowered.contains("substring_unwrap("),
        "expected substring_unwrap"
    );
}

#[test]
fn ordered_map_mutations_stay_logarithmic_with_min_and_range() {
    // Regression for Opus P1-B: interleaved insert/remove with min_key/range/keys().take(k)
    // must remain O(log n + k) via incremental BTreeSet maintenance rather than O(n log n).
    let start = std::time::Instant::now();
    verify(
        r#"
fn main() {
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<2000 {
    m = m.insert(i * 3, i)
  }
  // Priority-queue pattern: 5,000x (min_key, remove, insert).
  for i in 0..<5000 {
    let k = m.min_key().unwrap()
    m = m.remove(k)
    m = m.insert(k + 6001, i)
  }
  assert m.len() == 2000
  // Interleaved insert + range(lo, hi) and keys().take(2).
  for i in 0..<500 {
    let base = i * 3 + 2
    m = m.insert(base, i)
    let window = m.range(base, base + 10).collect()
    assert window.len() >= 1
    let first2 = m.keys().take(2).collect()
    assert first2.len() == 2
    assert first2[0] < first2[1]
  }
  assert m.len() == 2500
}
"#,
    );
    assert!(
        start.elapsed().as_secs() < 10,
        "interleaved ordered Map ops regressed to super-logarithmic: {:?}",
        start.elapsed()
    );
}

#[test]
fn cron_calendar_jumps_keep_instant_and_limit_semantics() {
    verify(
        r#"
import std.cron
import std.time

fn check_next(expr: String, start: String, zone: String, days: Int, expected: String) {
  let at = time.parse(start).unwrap()
  let next = cron.parse(expr).unwrap().next_after(at, zone, days).unwrap().unwrap()
  assert next.millis == time.parse(expected).unwrap().millis
}

fn main() {
  let ny = "America/New_York"
  check_next("@yearly", "2026-01-02T00:05:00Z", "UTC", 366, "2027-01-01T00:00:00Z")
  check_next("0 0 29 2 *", "2023-03-01T00:00:00Z", "UTC", 365, "2024-02-29T00:00:00Z")
  check_next("0 0 31 * *", "2026-04-01T00:00:00Z", "UTC", 61, "2026-05-31T00:00:00Z")
  check_next("0 0 13 * 1", "2026-03-08T00:00:00Z", "UTC", 1, "2026-03-09T00:00:00Z")
  check_next("0 0 13 * 1", "2026-03-09T00:00:00Z", "UTC", 4, "2026-03-13T00:00:00Z")
  check_next("0 0 * * *", "1969-12-31T23:59:59.999Z", "UTC", 1, "1970-01-01T00:00:00Z")
  check_next("0 0 * * *", "2026-01-01T00:00:00Z", "UTC", 1, "2026-01-02T00:00:00Z")
  check_next("1 0 * * *", "2026-01-01T00:00:00Z", "UTC", 1, "2026-01-01T00:01:00Z")
  let at = time.parse("2026-03-08T00:00:00Z").unwrap()
  assert cron.parse("1 0 * * 1").unwrap().next_after(at, "UTC", 1).unwrap() == None
  assert cron.parse("0 0 29 2 *").unwrap().next_after(at, "UTC", 366).unwrap() == None
  // 02:30 is missing in March. November has two different instants at 01:30.
  check_next("30 2 * * *", "2026-03-08T05:01:00Z", ny, 2, "2026-03-09T06:30:00Z")
  check_next("0 3 * * *", "2026-03-08T05:01:00Z", ny, 1, "2026-03-08T07:00:00Z")
  check_next("0 0 9 3 *", "2026-01-01T00:00:00Z", ny, 80, "2026-03-09T04:00:00Z")
  check_next("30 1 * * *", "2026-11-01T04:01:00Z", ny, 1, "2026-11-01T05:30:00Z")
  check_next("30 1 * * *", "2026-11-01T05:30:00Z", ny, 1, "2026-11-01T06:30:00Z")
  check_next("0 0 2 11 *", "2026-10-01T00:00:00Z", ny, 35, "2026-11-02T05:00:00Z")
  // The last day of a long calendar jump can contain a partial-hour gap.
  let chatham = "Pacific/Chatham"
  check_next("50 3 27 9 *", "2026-01-01T00:00:00Z", chatham, 300, "2026-09-26T14:05:00Z")
  let until = time.parse("2026-09-25T14:04:00Z").unwrap()
  assert cron.parse("50 3 27 9 *").unwrap().next_after(until, chatham, 1).unwrap() == None
  // At 00:01 the clock folds back onto the previous calendar day.
  check_next("2 23 6 11 *", "2010-11-07T02:29:00Z", "America/St_Johns", 366, "2010-11-07T02:32:00Z")
}
"#,
    );
}

#[test]
fn prefix_set_order_and_snapshots() {
    verify(
        r#"
import std.collections as col

fn main() {
  let empty = col.prefix_set()
  assert empty.is_empty() && !empty.has_prefix("")
  let mut words = empty
  for word in ["app", "猫咪", "ape", "", "ap", "猫", "apple", "app", "z"] {
    words = words.insert(word)
  }
  assert empty.is_empty() && words.len() == 8
  assert words.contains("") && words.contains("apple") && !words.contains("appl")
  assert words.has_prefix("appl") && !words.has_prefix("apx")
  assert words.with_prefix("ap") == ["ap", "ape", "app", "apple"]
  assert words.with_prefix("猫") == ["猫", "猫咪"]
  assert words.with_prefix("") == ["", "ap", "ape", "app", "apple", "z", "猫", "猫咪"]
  let snapshot = words
  for i in 0..<256 {
    let word = "k" + i.to_string().pad_start(3, "0")
    words = words.insert(word).insert(word)
  }
  assert !snapshot.has_prefix("k") && words.len() == 264
  let keys = words.with_prefix("k")
  for i in 0..<256 { assert keys[i] == "k" + i.to_string().pad_start(3, "0") }
}
"#,
    );
}

#[test]
fn prefix_set_equality_is_independent_of_insertion_order() {
    verify(
        r#"
import std.collections as col

@derive(Eq)
struct Wrapper { words: col.PrefixSet }

fn main() {
  let empty = col.prefix_set()
  let ab = empty.insert("a").insert("b")
  let ba = empty.insert("b").insert("a")
  assert ab == ba
  assert Wrapper { words: ab } == Wrapper { words: ba }
  let keys = ["", "a", "猫", "猫咪"]
  let expected = ab.insert("猫").insert("猫咪")
  let all = empty.insert("").insert("a").insert("猫").insert("猫咪")
  assert all != expected
  for a in keys {
    for b in keys {
      if a == b { continue }
      for c in keys {
        if c == a || c == b { continue }
        for d in keys {
          if d == a || d == b || d == c { continue }
          let words = empty.insert(a).insert(b).insert(c).insert(d).insert(a)
          assert words == all
          assert Wrapper { words: words } == Wrapper { words: all }
          assert words.with_prefix("") == keys
          assert words.with_prefix("猫") == ["猫", "猫咪"]
        }
      }
    }
  }
}
"#,
    );
}

#[test]
fn prefix_set_splits_unicode_edges_and_preserves_snapshots() {
    verify(
        r#"
import std.collections as col

@derive(Eq)
struct Wrapped { keys: col.PrefixSet }

fn main() {
  let sorted = ["", "a", "app", "apple", "apply", "apr", "あ", "あい", "あう", "い", "🌈", "🌈あ", "😀", "😀a", "😀b"]
  let mixed = ["apple", "い", "😀b", "🌈あ", "apply", "apr", "😀a", "あう", "app", "あい", "😀", "", "🌈", "a", "あ", "apple", "😀"]
  let mut a = col.prefix_set()
  let mut b = col.prefix_set()
  for key in sorted { a = a.insert(key) }
  for key in mixed { b = b.insert(key) }
  assert a == b
  assert Wrapped { keys: a } == Wrapped { keys: b }
  assert b.with_prefix("") == sorted
  assert b.with_prefix("ap") == ["app", "apple", "apply", "apr"]
  assert b.has_prefix("appl") && !b.contains("appl")
  assert b.with_prefix("appl") == ["apple", "apply"]
  assert b.with_prefix("😀") == ["😀", "😀a", "😀b"]
  assert !b.has_prefix("aopl") && b.with_prefix("apq") == []
  let snapshot = b
  b = b.insert("ap").insert("ああ")
  assert !snapshot.contains("ap") && snapshot == a
  assert b.len() == a.len() + 2
  assert b.with_prefix("あ") == ["あ", "ああ", "あい", "あう"]
  let stem = "😀".repeat(8)
  let ab = a.insert(stem + "あ").insert(stem + "い").insert(stem)
  let ba = a.insert(stem).insert(stem + "い").insert(stem + "あ")
  assert ab == ba && ab.contains(stem + "あ")
  assert ab.with_prefix(stem) == [stem, stem + "あ", stem + "い"]
  assert ab.with_prefix(stem + "い") == [stem + "い"]
}
"#,
    );
}

#[test]
fn prefix_set_enumerates_large_sorted_inputs() {
    verify(
        r#"
import std.collections as col

fn main() {
  let mut words = col.prefix_set()
  assert words.with_prefix("absent") == []
  for i in 0..<8000 {
    words = words.insert("key" + i.to_string().pad_start(4, "0"))
    if i == 999 || i == 3999 || i == 7999 {
      let all = words.with_prefix("")
      assert all.len() == i + 1
      assert all[0] == "key0000" && all[i] == "key" + i.to_string().pad_start(4, "0")
      assert words.has_prefix("key0001") && words.with_prefix("key0001") == ["key0001"]
      assert words.with_prefix("key000").len() == 10
      assert !words.has_prefix("z") && words.with_prefix("z") == []
    }
  }
}
"#,
    );
}

#[test]
fn slugify_preserves_every_accent_mapping() {
    verify(
        r#"
import std.text

const ACCENTED: String = "ÀÁÂÃÄÅĀĂĄǍǞǠǺȀȂȦẠẢẤẦẨẪẬẮẰẲẴẶàáâãäåāăąǎǟǡǻȁȃȧạảấầẩẫậắằẳẵặÇĆĈĊČçćĉċčĎĐďđÈÉÊËĒĔĖĘĚȄȆȨẸẺẼẾỀỂỄỆèéêëēĕėęěȅȇȩẹẻẽếềểễệĜĞĠĢǦǴĝğġģǧǵĤĦȞĥħȟÌÍÎÏĨĪĬĮİǏȈȊỈỊìíîïĩīĭįıǐȉȋỉịĴĵǰĶǨķǩĹĻĽĿŁĺļľŀłÑŃŅŇǸñńņňǹÒÓÔÕÖØŌŎŐƠǑǪǬȌȎȪȬȮȰỌỎỐỒỔỖỘỚỜỞỠỢòóôõöøōŏőơǒǫǭȍȏȫȭȯȱọỏốồổỗộớờởỡợŔŖŘȐȒŕŗřȑȓŚŜŞŠȘśŝşšșŢŤŦȚţťŧțÙÚÛÜŨŪŬŮŰŲƯǓǕǗǙǛȔȖỤỦỨỪỬỮỰùúûüũūŭůűųưǔǖǘǚǜȕȗụủứừửữựŴŵÝŸŶȲỲỴỶỸýÿŷȳỳỵỷỹŹŻŽźżž"
const UNACCENTED: String = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAaaaaaaaaaaaaaaaaaaaaaaaaaaaaCCCCCcccccDDddEEEEEEEEEEEEEEEEEEEEeeeeeeeeeeeeeeeeeeeeGGGGGGggggggHHHhhhIIIIIIIIIIIIIIiiiiiiiiiiiiiiJjjKKkkLLLLLlllllNNNNNnnnnnOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOoooooooooooooooooooooooooooooooRRRRRrrrrrSSSSSsssssTTTTttttUUUUUUUUUUUUUUUUUUUUUUUUUuuuuuuuuuuuuuuuuuuuuuuuuuWwYYYYYYYYyyyyyyyyZZZzzz"

fn main() {
  let input = ACCENTED.chars().collect()
  let expected = UNACCENTED.chars().collect()
  assert input.len() == expected.len()
  for i in 0..<input.len() {
    // A lowercase prefix makes case differences visible as word boundaries.
    assert text.slugify("ab" + input[i].to_string()) == text.to_kebab_case("ab" + expected[i].to_string())
  }
  assert text.slugify("Crème Brûlée ガイド 2026!") == "creme-brulee-ガイド-2026"
  assert text.slugify("HTTPResponseCode 温度センサー") == "http-response-code-温度センサー"
  assert text.slugify("A...simple_HTTPServer!!") == "a-simple-http-server"
  assert text.slugify("Straße Cafe\u{301} Æsir") == "strasse-cafe-aesir"
}
"#,
    );
}

#[test]
fn mime_large_quoted_ranges_and_escaped_delimiters() {
    verify(
        r#"
import std.mime

fn main() {
  // The backslash escapes the separator that split the two pieces.
  let m = mime.parse("a/b;x=\"猫\\;a;b\\\"c\\\\d\";y=\"e\"").unwrap()
  assert m.param("x") == Some("猫;a;b\"c\\d")
  assert m.param("y") == Some("e")
  let candidate = "a/b;x=\"猫,a,b\""
  assert mime.negotiate("a/b;x=\"猫\\,a,b\", text/*;q=.5", ["text/plain", candidate]).unwrap() == Some(candidate)
  assert mime.parse("a/b;x=\"a\\;").unwrap_err() == "unterminated quoted string in media type"
  assert mime.parse("a/b;x=\"a;\\").unwrap_err() == "unterminated escape in quoted string"
  assert mime.parse("text/plain;x=\"\";\"=\";z=v").unwrap_err() == "unterminated quoted parameter value"
  let escaped = "a/b;x=\"" + "\\x".repeat(2000) + "\""
  assert mime.parse(escaped).unwrap().param("x") == Some("x".repeat(2000))
  let accept = "text/plain;x=\"e\"" + ",a/b".repeat(16384)
  assert mime.negotiate(accept, ["a/b"]).unwrap() == Some("a/b")
}
"#,
    );
}

#[test]
fn mime_quotes_unicode_and_range_precedence() {
    verify(
        r#"
import std.mime

fn main() {
  let media = mime.parse("Text/Plain; title=\"猫;🌍,é\\\"a\\\\b\"; other=\"\"; charset=UTF-8").unwrap()
  assert media.param("title") == Some("猫;🌍,é\"a\\b")
  assert media.param("other") == Some("") && media.charset() == Some("UTF-8")
  assert mime.parse(media.to_string()).unwrap().param("title") == media.param("title")
  let long = "x".repeat(4000)
  assert mime.parse("text/plain;x=\"" + long + "\"").unwrap().param("x") == Some(long)
  assert mime.parse("text/plain;x=\"oops\\").unwrap_err() == "unterminated escape in quoted string"
  assert mime.parse("text/plain;x=\"oops").unwrap_err() == "unterminated quoted string in media type"
  assert mime.parse("text/plain;x=\"a\"b").is_err()
  assert mime.parse("bad kind/text;bad").unwrap_err() == "invalid media type: bad kind/text"
  assert mime.parse("*/json").unwrap_err() == "wildcard kind '*' requires wildcard subtype '*'"
  let supported = ["text/plain", "application/json"]
  assert mime.negotiate("*/*", supported).unwrap() == Some("text/plain")
  assert mime.negotiate("text/*;q=0, */*;q=.3", supported).unwrap() == Some("application/json")
  assert mime.negotiate("text/*;q=.7, application/json;q=.7", supported).unwrap() == Some("application/json")
  assert mime.negotiate("text/plain;q=bad, */*;q=0", supported).unwrap() == None
  let quoted = "text/plain;name=\"a,b;c\""
  assert mime.negotiate(quoted + ";q=.8;ext=1, */*;q=.2", ["text/plain", quoted]).unwrap() == Some(quoted)
  assert mime.negotiate("", ["text/plain", "bad"]).is_err()
}
"#,
    );
}

#[test]
fn otp_rfc_vectors_padding_and_skew() {
    verify(
        r#"
import std.bytes
import std.otp

fn main() {
  let sec = bytes.utf8("12345678901234567890").unwrap()
  let hotp = ["755224", "287082", "359152", "969429", "338314", "254676", "287922", "162583", "399871", "520489"]
  for i in 0..<hotp.len() {
    assert otp.hotp(sec, i, 6, otp.Sha1).unwrap() == hotp[i]
  }
  // Keys longer than a block are hashed first. Exercise both sides of
  // the SHA-1 length-field boundary and a counter wider than 32 bits.
  assert otp.hotp(Array.filled(119, 170), 0x123456789ABCDEF, 8, otp.Sha1).unwrap() == "35044293"
  assert otp.hotp(Array.filled(120, 170), 0x123456789ABCDEF, 8, otp.Sha1).unwrap() == "09798722"
  assert otp.hotp(Array.filled(20, 256), 0, 6, otp.Sha1).unwrap_err() == "key byte outside 0..255"
  let times = [59, 1111111109, 1111111111, 1234567890, 2000000000, 20000000000]
  let secrets = [sec, bytes.utf8("12345678901234567890123456789012").unwrap(), bytes.utf8("1234567890123456789012345678901234567890123456789012345678901234").unwrap()]
  let algorithms = [otp.Sha1, otp.Sha256, otp.Sha512]
  let codes = [
    ["94287082", "07081804", "14050471", "89005924", "69279037", "65353130"],
    ["46119246", "68084774", "67062674", "91819424", "90698825", "77737706"],
    ["90693936", "25091201", "99943326", "93441116", "38618901", "47863826"],
  ]
  for i in 0..<3 {
    let opts = otp.TotpOptions.try_from(8, 30, 1, algorithms[i]).unwrap()
    for j in 0..<times.len() {
      assert otp.totp(secrets[i], times[j], opts).unwrap() == codes[i][j]
    }
    assert otp.verify_totp(secrets[i], codes[i][0], 29, opts).unwrap() == Some(1)
    assert otp.verify_totp(secrets[i], codes[i][0], 89, opts).unwrap() == Some(1)
    assert otp.verify_totp(secrets[i], codes[i][0], 90, opts).unwrap() == None
  }
  for s in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
    let data = bytes.utf8(s).unwrap()
    assert otp.from_base32(otp.to_base32(data).unwrap()).unwrap() == data
    assert otp.from_base32(otp.to_base32_unpadded(data).unwrap()).unwrap() == data
  }
  assert otp.from_base32("  MZ-XW6\tYTBOI======").unwrap() == bytes.utf8("foobar").unwrap()
  assert otp.from_base32("MZ======").is_err()
}
"#,
    );
}

#[test]
fn xml_and_markdown_keep_utf8_boundaries_across_many_spans() {
    verify(
        r##"
import std.xml
import std.markdown

fn main() {
  let raw = "α<&\"'😀>".repeat(513)
  assert xml.try_unescape(xml.escape(raw)).unwrap() == raw
  assert xml.unescape("a&bogus;&#xD800;&amp;&broken&lt;") == "a&bogus;&#xD800;&&broken<"
  assert xml.try_unescape("&#00000000000065;&#X1F600;") == Ok("A😀")
  assert xml.try_unescape("&bad\u{2003}name;") == Err("unescaped '&' in XML text; write &amp;")
  assert xml.try_unescape("&語;") == Err("unknown XML entity: &語;")
  let doc = xml.parse("<根 名='&#x41;'>" + "<子>値&amp;🌸</子>".repeat(512) + "<![CDATA[&x;]]></根>").unwrap()
  assert doc.attr("名") == Some("A")
  assert doc.children.len() == 513
  assert doc.text_content() == "値&🌸".repeat(512) + "&x;"
  assert xml.parse("<a\u{B7}/> ").is_ok()
  assert xml.parse("<\u{B7}a/>").is_err()

  let md = "語_中_語 *花* [🌸](/a(b)) ".repeat(257)
  assert markdown.to_plain_text(md).unwrap() == "語_中_語 花 🌸 ".repeat(257).trim()
  let html = "語_中_語 <em>花</em> <a href=\"/a(b)\">🌸</a> ".repeat(257)
  assert markdown.to_html(md).unwrap() == "<p>" + html.trim() + "</p>"
  assert markdown.to_plain_text("*\u{3000}x* _😀_ \\*").unwrap() == "*\u{3000}x* 😀 *"
}
"##,
    );
}

#[test]
fn flat_protobuf_encoding_and_text_rows_preserve_limits() {
    verify(
        r#"
import std.protobuf
import std.text

fn main() {
  let payload = Array.filled(128, 255)
  let fields = [protobuf.varint(1, -1), protobuf.fixed32(16, 305419896),
    protobuf.fixed64(17, -2), protobuf.raw_bytes(536870911, payload)]
  let wire = protobuf.encode_fields(fields).unwrap()
  assert wire.slice(0, 11).unwrap() == [8, 255, 255, 255, 255, 255, 255, 255, 255, 255, 1]
  assert wire.slice(11, 17).unwrap() == [133, 1, 120, 86, 52, 18]
  assert wire.slice(27, 34).unwrap() == [250, 255, 255, 255, 15, 128, 1]
  assert protobuf.decode_fields(wire).unwrap() == fields
  let many = Array.filled(1024, protobuf.raw_bytes(20, [1, 2, 3, 255]))
  assert protobuf.decode_fields(protobuf.encode_fields(many).unwrap()).unwrap() == many
  assert protobuf.encode_fields([protobuf.raw_bytes(0, [-1])]) == Err("invalid protobuf field number")
  assert protobuf.decode_fields([-1]).is_err()

  assert text.levenshtein("kitten", "sitting") == Ok(3)
  assert text.levenshtein("é🌸", "e🌸") == Ok(1)
  assert text.levenshtein("", "🌸語") == Ok(2)
  assert text.levenshtein("ab".repeat(1024), "ab") == Ok(2046)
  assert text.levenshtein("a".repeat(513), "b".repeat(512)).is_err()
  assert text.wrap_lines("\u{3000}a\t b  語\ncafe\u{301}", 3).unwrap() == ["a b", "語", "cafe\u{301}"]
  assert text.wrap_lines("a b ".repeat(1024), 3).unwrap() == Array.filled(1024, "a b")
  assert text.display_width("a\tb\u{7F}") == 2
}
"#,
    );
}

#[test]
fn url_ini_and_expression_scanners_preserve_structure_and_errors() {
    verify(
        r##"
import std.url
import std.ini
import std.expr

fn main() {
  let u = url.parse("HTTPS://人@Example.COM:443/あ//b/c?x=値&x=1#末?").unwrap()
  assert u.query_params().unwrap() == [("x", "値"), ("x", "1")]
  assert u.resolve(".././子?#").unwrap().to_string() == "https://人@example.com:443/あ//子?#"
  assert u.resolve("../../..").unwrap().path == "/"
  assert u.resolve("a/../..//b/.").unwrap().path == "/あ///b/"
  assert u.resolve("a/./".repeat(64) + "z").unwrap().path == "/あ//b/" + "a/".repeat(64) + "z"
  assert url.parse("mailto:人@例?x#").unwrap().to_string() == "mailto:人@例?x#"
  assert url.parse("file:///a//b/../").unwrap().path == "/a//"
  assert url.parse("http://x@a@b/").is_err()
  assert url.parse("http://x/" + "y/./a/".repeat(512)).unwrap().path == "/" + "y/a/".repeat(512)
  assert url.build_query([("x", "a b"), ("x", "c")]).unwrap() == "x=a%20b&x=c"

  let doc = ini.parse("\u{FEFF}根:前\n[設定] #尾\n名=\"日\\n\\語;#\" ;尾\nx='a; b'\n[設定]\nx=後\n").unwrap()
  assert doc.get("設定", "名") == Some("日\n\\語;#")
  assert doc.section("設定").unwrap() == [("名", "日\n\\語;#"), ("x", "後")]
  let repeated = ini.parse("c=1\nb=2\na=3\nd=4\ne=5\nf=6\ng=7\nh=8\ni=9\na=last\nc=final").unwrap()
  assert repeated.to_string() == "c = final\nb = 2\na = last\nd = 4\ne = 5\nf = 6\ng = 7\nh = 8\ni = 9"
  let updated = doc.set("設定", "x", " a;#\t").unwrap()
  assert ini.parse(updated.to_string()).unwrap().get("設定", "x") == Some(" a;#\t")
  assert doc.get("設定", "x") == Some("後")
  assert ini.parse("x=\"abc\\").is_err()
  assert ini.parse("x='a' b").is_err()
  assert ini.parse("a=\"語\\n" + "🌸\\t".repeat(512) + "\"").unwrap().get("", "a") == Some("語\n" + "🌸\t".repeat(512))

  let e = expr.parse("x^0 + sin(x - x)").unwrap()
  let d = e.diff("x").unwrap()
  assert d.to_string() == "0 + cos(x - x) * (1 - 1)"
  assert d.simplify().to_string() == "0"
  let poly = expr.parse("x^3 + 2*x").unwrap().diff("x").unwrap()
  assert poly.to_string() == "3 * x^2 * 1 + 0 * x + 2 * 1"
  assert poly.simplify().eval([("x", 2.0)]) == Ok(14.0)
  assert expr.parse("-x^2^-y").unwrap().to_string() == "-x^2^-y"
  assert expr.parse("1-2-3*4/2").unwrap().eval([]) == Ok(-7.0)
  assert expr.parse("x+語") == Err("unexpected character in expression: 語")
  assert expr.parse("1e+") == Err("invalid number literal: 1e+")
  assert expr.parse("x+".repeat(100) + "x").is_err()
}
"##,
    );
}
