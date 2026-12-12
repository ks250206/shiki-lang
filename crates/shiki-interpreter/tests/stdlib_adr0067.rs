use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(json!({})).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(source: &str) {
    assert_eq!(run(source).unwrap(), "");
}

#[test]
fn adr0067_wave1_url_uuid_time_serde_exact_graph() {
    verify(
        r#"
import std.url
import std.uuid
import std.time
import std.serde
import std.exact
import std.graph

fn main() {
  // std.url
  let u = url.parse("https://example.com:8443/a/b?x=1").unwrap()
  assert u.origin() == url.origin(u)
  assert u.to_string() == url.format(u)
  assert u.query_params().unwrap() == [("x", "1")]
  let u2 = u.with_query([("k", "v")]).unwrap()
  assert u2.query_params().unwrap() == [("k", "v")]
  assert u.resolve("../c").unwrap().path == "/c"

  // std.uuid
  let id = uuid.parse("550e8400-e29b-41d4-a716-446655440000").unwrap()
  assert id.to_string() == uuid.format(id)
  assert id.to_bytes().unwrap() == uuid.bytes(id).unwrap()

  // std.time
  let d = time.from_ymd(2024, 1, 31).unwrap()
  assert d.to_string() == "2024-01-31"
  assert d.parts().unwrap().month == 1
  assert d.add_months(1).unwrap().to_string() == "2024-02-29"
  assert d.add_days(2).unwrap().sub_days(2).unwrap() == d
  assert d.days_until(time.from_ymd(2024, 2, 2).unwrap()).unwrap() == 2
  assert d.add_years(1).unwrap().to_string() == "2025-01-31"
  assert d.weekday().unwrap() == time.weekday(d).unwrap()
  let ts = time.parse("2024-06-01T12:00:00Z").unwrap()
  let dur = time.hours(2).unwrap()
  assert !dur.is_zero() && !dur.is_negative()
  assert dur.add(time.minutes(30).unwrap()).unwrap().to_millis() == 9000000
  let ts2 = ts.add(dur).unwrap()
  assert ts.elapsed(ts2).unwrap() == dur
  assert ts2.sub(dur).unwrap() == ts
  assert ts.format("UTC").unwrap() == time.format(ts, "UTC").unwrap()
  assert ts.to_date("UTC").unwrap().to_string() == "2024-06-01"
  assert ts.parts_in_zone("UTC").unwrap().hour == 12

  // std.serde
  let doc = serde.from_json("{\"ok\":true,\"n\":42,\"arr\":[1,2]}").unwrap()
  assert doc.to_json() == serde.stringify_json(doc)
  assert doc.to_pretty_json(2).unwrap().contains("\n")
  assert doc.get("ok").unwrap().as_bool() == Some(true)
  assert doc.get("n").unwrap().as_int() == Some(42)
  assert doc.get("n").unwrap().as_f64() == Some(42.0)
  assert doc.get_path("/arr/1").unwrap().unwrap().as_int() == Some(2)
  assert serde.Null.is_null()

  // std.exact
  assert exact.bigint("123456789012345678901234567890").unwrap().to_string() == "123456789012345678901234567890"
  assert exact.rational("3/4").unwrap().to_string() == "3/4"
  assert exact.decimal("1.50").unwrap().to_string() == "1.50"
  let iv = exact.interval(1.0, 5.0).unwrap()
  assert iv.width() == 4.0 && iv.midpoint() == 3.0

  // std.graph
  let g = graph.directed(3).unwrap().add_edge(0, 1, 2.0).unwrap().add_edge(1, 2, 3.0).unwrap()
  assert g.node_count() == 3 && g.is_directed()
  assert g.bfs(0).unwrap() == [0, 1, 2]
  assert g.dfs(0).unwrap() == [0, 1, 2]
  assert g.topological_sort().unwrap() == [0, 1, 2]
  assert !g.has_cycle()
  assert g.shortest_path(0, 2).unwrap() == Some([0, 1, 2])
  let sp = g.dijkstra(0).unwrap()
  assert sp.distance(2).unwrap() == Some(5.0)
  assert sp.reconstruct_path(0, 2).unwrap() == Some([0, 1, 2])
  let ug = graph.undirected(3).unwrap().add_edge(0, 1, 1.0).unwrap().add_edge(1, 2, 2.0).unwrap()
  assert ug.connected_components().len() == 1
  assert ug.mst_kruskal().unwrap().len() == 2
}
"#,
    );
}

#[test]
fn adr0067_wave2_http_cli_log_process_regex_i18n_crypto() {
    verify(
        r#"
import std.http
import std.cli
import std.log
import std.process
import std.regex
import std.i18n
import std.time
import std.crypto

fn main() {
  // std.http
  let req = http.post("/items?page=2").with_header("X-Token", "abc").with_json_body("{\"a\":1}").unwrap()
  assert req.header("x-token") == Some("abc")
  assert req.header_values("x-token") == ["abc"]
  assert req.query().unwrap() == [("page", "2")]
  assert req.json_body().unwrap() == "{\"a\":1}"
  let cors = http.default_cors_options()
  let resp = http.text(200, "ok").unwrap().with_header("X-Id", "1").with_cors_options(cors).set_cookie("sid", "v", 60).unwrap()
  assert resp.is_success()
  assert resp.header("access-control-allow-origin") == Some("*")
  assert resp.header("set-cookie").is_some()

  // std.cli
  let parsed = cli.parse_flags(["--verbose", "--out", "a.csv", "input.txt"], ["out"]).unwrap()
  assert parsed.has_flag("verbose")
  assert parsed.option("out") == Some("a.csv")
  assert parsed.positionals == ["input.txt"]

  // std.log
  assert log.Warn.to_string() == "WARN"
  assert log.Warn.rank() > log.Info.rank()
  assert log.Error.is_enabled(log.Warn)
  assert !log.Debug.is_enabled(log.Info)
  let rec = log.record(log.Info, "app", "started", []).with_field("port", "8080")
  assert rec.to_text().contains("port=8080")
  assert rec.to_json().contains("\"port\":\"8080\"")

  // std.process (pure builder methods)
  let cmd = process.command("echo").with_arg("hello").with_args(["world"]).with_stdin("in").with_env("K", "V").with_cwd("/tmp")
  assert cmd.args == ["hello", "world"] && cmd.stdin == "in" && cmd.cwd == "/tmp"

  // std.regex
  let m = regex.find_span("[0-9]+", "id=420").unwrap().unwrap()
  assert m.len() == 3 && !m.is_empty()

  // std.i18n
  let loc = i18n.locale("ja-JP").unwrap()
  assert loc.to_string() == "ja-JP"
  assert loc.plural_category(5).unwrap() == "other"
  assert loc.format_number(1234.5, 1).unwrap() == i18n.number(loc, 1234.5, 1).unwrap()
  assert loc.format_currency(1000.0, "JPY").unwrap() == i18n.currency(loc, 1000.0, "JPY").unwrap()
  let ts = time.parse("2024-06-01T12:00:00Z").unwrap()
  assert loc.format_datetime(ts, "UTC").unwrap() == i18n.datetime(loc, ts, "UTC").unwrap()

  // std.crypto named parameter structs
  let key = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]
  let nonce = [1,2,3,4,5,6,7,8,9,10,11,12]
  let aead = crypto.AeadParams { key: key, nonce: nonce, aad: [9, 9] }
  let ct = crypto.aes256gcm_seal_with([65, 66, 67], aead).unwrap()
  assert crypto.aes256gcm_open_with(ct, aead).unwrap() == [65, 66, 67]
  let hkdf_opts = crypto.HkdfOptions.try_from([1, 2], [3, 4], 32).unwrap()
  assert crypto.hkdf_sha256_with(key, hkdf_opts).unwrap() == crypto.hkdf_sha256(key, [1, 2], [3, 4], 32).unwrap()
  assert crypto.HkdfOptions.try_from([], [], 0).is_err()
}
"#,
    );
}

#[test]
fn adr0067_wave3_data_image_signal_plot() {
    verify(
        r#"
import std.data
import std.image
import std.signal
import std.plot
import std.time

fn main() {
  // std.data
  let df = data.from_csv("k,v\na,10\nb,20\na,30\n").unwrap()
  assert df.row_count() == 3 && df.col_count() == 2
  assert df.column_names() == ["k", "v"]
  let s = df.ints("v").unwrap()
  assert s.len() == 3 && !s.is_empty() && s.null_count() == 0
  let grouped = df.group_by("k").unwrap().mean("v").unwrap()
  assert grouped.row_count() == 2
  assert df.select(["k"]).unwrap().col_count() == 1
  assert df.head(2).unwrap().row_count() == 2
  assert df.to_json().unwrap() == data.to_json(df).unwrap()
  let csv_opts = data.default_csv_options()
  assert data.from_csv_with("a,b\n1,2\n", csv_opts).unwrap().row_count() == 1

  // std.image
  let pixels = [255,0,0, 0,255,0, 0,0,255, 255,255,255]
  let im = image.rgb(2, 2, pixels).unwrap()
  let rect = image.crop_rect(0, 0, 1, 1).unwrap()
  assert image.crop_rect(-1, 0, 1, 1).is_err()
  let cropped = im.crop_rect(rect).unwrap()
  assert cropped.width == 1 && cropped.height == 1
  assert im.resize(4, 4).unwrap().width == 4
  assert im.flip_horizontal().unwrap().width == 2
  assert im.rotate90().unwrap().width == 2
  assert im.to_gray1().unwrap().width == 2
  assert im.to_png().unwrap() == image.png(im).unwrap()

  // std.signal
  let y = [0.0, 1.0, 5.0, 1.0, 0.0, 0.0, 2.0, 0.0]
  let popts = signal.PeakOptions.try_from(1.0, 0.0, 1.0).unwrap()
  assert signal.find_peaks_with(y, popts).unwrap() == signal.find_peaks(y, 1.0, 0.0, 1.0).unwrap()
  let sg_opts = signal.default_savgol_options().unwrap()
  assert signal.savitzky_golay_with(y, sg_opts).unwrap() == signal.savitzky_golay(y, 5, 2, 0, 1.0).unwrap()
  assert signal.SavitzkyGolayOptions.try_from(4, 2, 0, 1.0).is_err()
  let ts0 = time.parse("2024-01-01T00:00:00Z").unwrap()
  let sig = signal.sampled(ts0, time.seconds(1).unwrap(), [Some(1.0), Some(2.0)], "V", signal.Calibration { gain: 1.0, offset: 0.0 }).unwrap()
  assert sig.len() == 2 && !sig.is_empty()
  assert sig.series.len() == 2

  // std.plot
  let st = plot.nature().with_layout(plot.viridis(), "top-right", true, 2)
  assert st.legend == "top-right" && st.minor == 2
  let tr = plot.line("a", ("x", [0.0, 1.0]), ("y", [1.0, 2.0])).to_trace().with_stroke(1.2, "circle", "solid").as_secondary()
  let ax = plot.axes(plot.Axis { label: "x", low: 0.0, high: 1.0, intervals: 4 }, plot.Axis { label: "y", low: 0.0, high: 3.0, intervals: 3 }, [tr])
  assert ax.to_tile().axes.traces.len() == 1
}
"#,
    );
}

#[test]
fn adr0067_wave4_numpy_sparse_pde_numeric_eis_stats() {
    verify(
        r#"
import std.numpy as np
import std.sparse as sp
import std.pde
import std.numeric
import std.eis
import std.stats
import std.test

fn main() {
  // std.numpy
  let a = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0], [2, 3]).unwrap()
  assert a.ndim() == 2 && a.len() == 6 && a.is_contiguous()
  assert a.at([1, 2]).unwrap() == 6.0
  assert a.transpose().unwrap().shape == [3, 2]
  let sr = np.slice_range(1, 0, 2, 1).unwrap()
  assert a.slice_range(sr).unwrap().shape == [2, 2]
  assert np.slice_range(0, 0, 2, 0).is_err()

  // std.sparse & std.pde
  let g2 = pde.grid2d(4, 4, 0.25, 0.25).unwrap()
  assert g2.index(1, 2).unwrap() == pde.index2d(g2, 1, 2).unwrap()
  let op = g2.laplacian([pde.Dirichlet(0.0), pde.Dirichlet(0.0), pde.Dirichlet(0.0), pde.Dirichlet(0.0)]).unwrap()
  assert op.matrix.row_count() == 16 && op.matrix.nnz() > 0
  let sopts = sp.default_solve_options().unwrap()
  let rhs = g2.sample(fn(x: F64, y: F64) { 1.0 }).unwrap()
  let sol = op.solve_poisson(rhs, sopts).unwrap()
  assert sol.is_within_tolerance(1.0e-8)
  let ts_opts = pde.default_time_step_options(0.1, 0.01, 2).unwrap()
  let u1 = op.crank_nicolson(rhs, ts_opts).unwrap()
  assert u1.len() == 16
  let g3 = pde.grid3d_from(pde.Grid3DConfig.try_from(2, 2, 2, 0.5, 0.5, 0.5).unwrap()).unwrap()
  assert g3.index(1, 1, 1).unwrap() == 7

  // std.numeric
  let ode_opts = numeric.default_ode_options().unwrap()
  let y_end = numeric.rk45_with(fn(t: F64, y: Array[F64]) { [-y[0]] }, 0.0, 1.0, [1.0], ode_opts).unwrap()
  assert test.approx_eq(y_end[0], (-1.0).exp(), 1e-5)
  let y_stiff = numeric.stiff_with(fn(t: F64, y: Array[F64]) { [-y[0]] }, 0.0, 1.0, [1.0], ode_opts).unwrap()
  assert test.approx_eq(y_stiff[0], (-1.0).exp(), 1e-5)
  assert numeric.OdeOptions.try_from(0.0, 1e-6).is_err()

  // std.eis
  let r = eis.R(Quantity[F64, Ohm](100.0))
  let z = r.impedance(Quantity[F64, Hz](1000.0)).unwrap()
  assert test.approx_eq(z.real().value(), 100.0, 1e-9)

  // std.stats
  let tt = stats.ttest_1samp([10.0, 11.0, 12.0, 10.5, 11.5], 0.0).unwrap()
  assert tt.is_significant(0.05).unwrap()
  assert tt.is_significant(0.0 / 0.0).is_err()
  let reg = stats.linregress([1.0, 2.0, 3.0, 4.0], [3.0, 5.0, 7.0, 9.0]).unwrap()
  assert test.approx_eq(reg.predict(5.0).unwrap(), 11.0, 1e-9)
}
"#,
    );
}

#[test]
fn adr0067_wave5_ai_ml_nn_math_test_random() {
    verify(
        r#"
import std.ai
import std.ml
import std.nn
import std.numpy as np
import std.math
import std.test
import std.random

fn main() {
  // std.ai
  let tok = ai.tokenizer(["a", "b"]).unwrap()
  assert tok.vocab_size() == 2
  let ids = tok.encode("ab").unwrap()
  assert tok.decode(ids).unwrap() == "ab"
  let emb = np.array([1.0, 0.0, 0.0, 1.0], [2, 2]).unwrap()
  let out = np.array([0.0, 1.0, 1.0, 0.0], [2, 2]).unwrap()
  let m = ai.model(tok, emb, out).unwrap()
  assert m.infer([0]).unwrap() == 1
  let qm = m.quantize().unwrap()
  assert qm.packed_bytes() > 0 && qm.infer([0]).unwrap() == 1
  let sopts = ai.SampleOptions.try_from(1.0, 2, 7).unwrap()
  assert ai.sample_with([0.1, 2.0], sopts).unwrap() == ai.sample([0.1, 2.0], 1.0, 2, 7).unwrap()

  // std.ml
  let sc = ml.scaler([1.0, 2.0, 3.0]).unwrap()
  assert test.approx_eq(sc.transform(2.0), 0.0, 1e-12)
  let lm = ml.linear([1.0, 2.0, 3.0], [2.0, 4.0, 6.0]).unwrap()
  assert test.approx_eq(lm.predict(4.0), 8.0, 1e-9)
  assert lm.to_json().unwrap() == ml.encode_model(lm).unwrap()
  let fopts = ml.FoldOptions.try_from(3, 0, 42).unwrap()
  assert ml.fold_with(9, fopts).unwrap().test.len() == 3
  let topts = ml.default_train_options().unwrap()
  let reg = ml.fit_linear_with([[1.0], [2.0], [3.0]], [3.0, 5.0, 7.0], topts).unwrap()
  assert test.approx_eq(reg.predict([4.0]).unwrap(), 9.0, 0.1)

  // std.nn
  let aopts = nn.default_adam_options().unwrap()
  let opt = nn.adam_options([1.0, 2.0], aopts).unwrap().step([0.1, -0.1], 0.01).unwrap()
  assert opt.weights[0] < 1.0 && opt.weights[1] > 2.0
  let b = nn.batch([1, 1, 2, 2], [-1.0, 2.0, 3.0, -4.0]).unwrap()
  assert b.relu().unwrap().flatten().unwrap().shape == [1, 4]
  let copts = nn.Conv2dOptions.try_from(2, 1, 0).unwrap()
  assert nn.conv2d_with(b, [1.0, 1.0, 1.0, 1.0], [0.0], copts).unwrap().shape == [1, 1, 1, 1]

  // std.math, std.test, std.random named options
  let close_opts = math.default_close_options().unwrap()
  assert math.is_close_with(1.0, 1.0 + 1e-12, close_opts).unwrap()
  let prop_opts = test.default_property_options(42).unwrap()
  test.for_all_ints_with(0, 100, prop_opts, fn(x: Int) { x >= 0 && x <= 100 }).unwrap()
  let r = random.int_range(1, 6).unwrap()
  assert random.integers_in(42, 5, r).unwrap() == random.integers(42, 5, 1, 6).unwrap()
  assert random.int_range(10, 5).is_err()
}
"#,
    );
}
