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

  // std.time (including negative/zero Duration checks)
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
  assert time.millis(0).is_zero()
  assert time.millis(-5).is_negative()
  assert dur.add(time.minutes(30).unwrap()).unwrap().to_millis() == 9000000
  let ts2 = ts.add(dur).unwrap()
  assert ts.elapsed(ts2).unwrap() == dur
  assert ts2.sub(dur).unwrap() == ts
  assert ts.format("UTC").unwrap() == time.format(ts, "UTC").unwrap()
  assert ts.to_date("UTC").unwrap().to_string() == "2024-06-01"
  assert ts.parts_in_zone("UTC").unwrap().hour == 12

  // std.serde (Value methods including wrong-variant Option::None checks)
  let doc = serde.parse_json("{\"ok\":true,\"n\":42,\"arr\":[1,2]}").unwrap()
  assert doc.to_json() == serde.stringify_json(doc)
  assert doc.to_pretty_json(2).unwrap().contains("\n")
  assert doc.get("ok").unwrap().as_bool() == Some(true)
  assert doc.get("ok").unwrap().as_int() == None
  assert doc.get("n").unwrap().as_int() == Some(42)
  assert doc.get("n").unwrap().as_f64() == Some(42.0)
  assert doc.get("n").unwrap().as_string() == None
  assert doc.get("arr").unwrap().as_array().unwrap().len() == 2
  assert doc.as_object().unwrap().len() == 3
  assert doc.get_path("/arr/1").unwrap().unwrap().as_int() == Some(2)
  assert serde.Null.is_null() && !doc.is_null()

  // std.exact (including extreme Interval midpoint/width overflow handling)
  assert exact.bigint("123456789012345678901234567890").unwrap().to_string() == "123456789012345678901234567890"
  assert exact.rational("3/4").unwrap().to_string() == "3/4"
  assert exact.decimal("1.50").unwrap().to_string() == "1.50"
  let iv = exact.interval(1.0, 5.0).unwrap()
  assert iv.width().unwrap() == 4.0 && iv.midpoint() == 3.0
  let big_iv = exact.interval(1.0e308, 1.7e308).unwrap()
  assert big_iv.midpoint().is_finite()
  let huge_iv = exact.interval(-1.0e308, 1.0e308).unwrap()
  assert huge_iv.width().is_err()

  // std.graph (including unreachable distance Ok(None) & out-of-bounds Err)
  let g = graph.directed(4).unwrap().add_edge(0, 1, 2.0).unwrap().add_edge(1, 2, 3.0).unwrap()
  assert g.node_count() == 4 && g.is_directed()
  assert g.bfs(0).unwrap() == [0, 1, 2]
  assert g.dfs(0).unwrap() == [0, 1, 2]
  assert g.topological_sort().unwrap().len() == 4
  assert !g.has_cycle()
  assert g.shortest_path(0, 2).unwrap() == Some([0, 1, 2])
  let sp = g.dijkstra(0).unwrap()
  assert sp.distance(2).unwrap() == Some(5.0)
  assert sp.distance(3).unwrap() == None
  assert sp.distance(99).is_err()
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
  // std.http (explicit origin CORS, CR/LF rejection, is_success boundaries)
  let req = http.post("/items?page=2").with_header("X-Token", "abc").with_json_body("{\"a\":1}").unwrap()
  assert req.header("x-token") == Some("abc")
  assert req.header_values("x-token") == ["abc"]
  assert req.query().unwrap() == [("page", "2")]
  assert req.json_body().unwrap() == "{\"a\":1}"
  let cors = http.CorsOptions {
    allow_origin: "https://example.com",
    allow_methods: "GET, POST",
    allow_headers: "content-type, x-token",
  }
  let resp = http.text(200, "ok").unwrap().with_header("X-Id", "1").with_cors_options(cors).unwrap().set_cookie("sid", "v", 60).unwrap()
  assert resp.is_success()
  assert !http.empty(199).is_success()
  assert http.empty(200).is_success()
  assert http.empty(299).is_success()
  assert !http.empty(300).is_success()
  assert resp.header("access-control-allow-origin") == Some("https://example.com")
  assert resp.header("access-control-allow-methods") == Some("GET, POST")
  assert resp.header("access-control-allow-headers") == Some("content-type, x-token")
  assert resp.header("set-cookie").is_some()
  assert http.empty(200).with_cors_options(http.cors_options("https://evil.com\r\nX-Inject: 1")).is_err()

  // std.http.StatusCode enum (ADR 0093): canonical round-trip, predicates, builders, Response helpers
  let codes = [
    100, 101, 102, 103,
    200, 201, 202, 203, 204, 205, 206, 207, 208, 226,
    300, 301, 302, 303, 304, 305, 307, 308,
    400, 401, 402, 403, 404, 405, 406, 407, 408, 409, 410, 411, 412, 413, 414,
    415, 416, 417, 418, 421, 422, 423, 424, 425, 426, 428, 429, 431, 451,
    500, 501, 502, 503, 504, 505, 506, 507, 508, 510, 511,
  ]
  for c in codes {
    let sc = http.status_from_code(c).unwrap()
    assert sc.code() == c
    assert http.status_code(sc) == c
    assert sc.reason() != "Unknown"
    assert sc.to_string() == c.to_string() + " " + sc.reason()
    match sc {
      http.StatusCustom(_) => { assert false },
      _ => (),
    }
  }
  assert http.status_from_code(99).is_err()
  assert http.status_from_code(1000).is_err()
  let custom = http.status_from_code(599).unwrap()
  assert custom == http.StatusCustom(599)
  assert custom.code() == 599
  assert custom.reason() == "Unknown"
  assert custom.to_string() == "599"
  assert custom.is_server_error() && custom.is_error() && !custom.is_success()
  assert http.StatusCustom(200).normalize() == Ok(http.StatusOk)
  assert http.StatusCustom(200).reason() == "OK"
  assert http.StatusCustom(42).normalize().is_err()
  assert !http.StatusCustom(42).allows_body()

  assert http.StatusContinue.is_informational() && !http.StatusContinue.allows_body()
  assert http.StatusOk.is_success() && http.StatusOk.allows_body()
  assert http.StatusNoContent.is_success() && !http.StatusNoContent.allows_body()
  assert http.StatusResetContent.is_success() && !http.StatusResetContent.allows_body()
  assert http.StatusFound.is_redirection() && http.StatusFound.allows_body()
  assert http.StatusNotModified.is_redirection() && !http.StatusNotModified.allows_body()
  assert http.StatusNotFound.is_client_error() && http.StatusNotFound.is_error()
  assert http.StatusInternalServerError.is_server_error() && http.StatusInternalServerError.is_error()

  let r_ok = http.StatusOk.text("hello").unwrap()
  assert r_ok.status == 200 && r_ok.status_code() == Ok(http.StatusOk) && r_ok.status_text() == "OK"
  assert r_ok.is_success() && !r_ok.is_error()
  let r_created = http.StatusCreated.json("{\"ok\":true}").unwrap()
  assert r_created.status == 201 && r_created.status_code() == Ok(http.StatusCreated)
  let r_html = http.StatusAccepted.html("<p>ok</p>").unwrap()
  assert r_html.status == 202 && r_html.header("content-type") == Some("text/html; charset=utf-8")
  let r_empty = http.StatusNoContent.empty()
  assert r_empty.status == 204 && r_empty.body.is_empty()
  let r_redir = http.StatusSeeOther.redirect("/next").unwrap()
  assert r_redir.status == 303 && r_redir.is_redirection() && r_redir.header("location") == Some("/next")
  assert http.StatusOk.redirect("/next").is_err()
  let r_raw = http.response(http.StatusImATeapot, [1, 2, 3])
  assert r_raw.status == 418 && r_raw.is_client_error() && r_raw.body == [1, 2, 3]
  let r_updated = r_ok.with_status(http.StatusNotFound)
  assert r_updated.status == 404 && r_updated.status_code() == Ok(http.StatusNotFound) && r_updated.is_client_error() && r_updated.is_error()
  let r_bad = http.empty(42)
  assert r_bad.status_code().is_err() && r_bad.status_text() == "Unknown"

  // std.cli
  let parsed = cli.parse_flags(["--verbose", "--out", "a.csv", "input.txt"], ["out"]).unwrap()
  assert parsed.has_flag("verbose")
  assert parsed.option("out") == Some("a.csv")
  assert parsed.positionals == ["input.txt"]

  // std.log (equality boundary & with_field preserving existing fields)
  assert log.Warn.to_string() == "WARN"
  assert log.Warn.rank() > log.Info.rank()
  assert log.Warn.is_enabled(log.Warn)
  assert log.Error.is_enabled(log.Warn)
  assert !log.Debug.is_enabled(log.Info)
  let rec = log.record(log.Info, "app", "started", [("env", "prod")]).with_field("port", "8080")
  assert rec.to_text().contains("env=prod") && rec.to_text().contains("port=8080")
  assert rec.to_json().contains("\"env\":\"prod\"") && rec.to_json().contains("\"port\":\"8080\"")

  // std.process (pure builder methods)
  let cmd = process.command("echo").with_arg("hello").with_args(["world"]).with_stdin("in").with_env("K", "V").with_cwd("/tmp")
  assert cmd.args == ["hello", "world"] && cmd.stdin == "in" && cmd.cwd == "/tmp"

  // std.regex (byte_len vs char len on multibyte UTF-8 + empty match)
  let m = regex.find_span("本+", "日本本").unwrap().unwrap()
  assert m.text.len() == 2 && m.byte_len() == 6 && !m.is_empty()
  let em = regex.find_span("a*", "bbb").unwrap().unwrap()
  assert em.is_empty() && em.byte_len() == 0

  // std.i18n (including format_unit)
  let loc = i18n.locale("ja-JP").unwrap()
  assert loc.to_string() == "ja-JP"
  assert loc.plural_category(5).unwrap() == "other"
  assert loc.format_number(1234.5, 1).unwrap() == i18n.number(loc, 1234.5, 1).unwrap()
  assert loc.format_unit(12.5, 1, "mV").unwrap() == i18n.unit(loc, 12.5, 1, "mV").unwrap()
  assert loc.format_currency(1000.0, "JPY").unwrap() == i18n.currency(loc, 1000.0, "JPY").unwrap()
  let ts = time.parse("2024-06-01T12:00:00Z").unwrap()
  assert loc.format_datetime(ts, "UTC").unwrap() == i18n.datetime(loc, ts, "UTC").unwrap()

  // std.crypto named parameter structs (AeadKey separate from per-message nonce)
  let key = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]
  let nonce1 = [1,2,3,4,5,6,7,8,9,10,11,12]
  let nonce2 = [1,2,3,4,5,6,7,8,9,10,11,13]
  let aead = crypto.AeadKey { key: key, aad: [9, 9] }
  let ct1 = crypto.aes256gcm_seal_with([65, 66, 67], aead, nonce1).unwrap()
  let ct2 = crypto.aes256gcm_seal_with([65, 66, 67], aead, nonce2).unwrap()
  assert ct1 != ct2
  assert crypto.aes256gcm_open_with(ct1, aead, nonce1).unwrap() == [65, 66, 67]
  assert crypto.aes256gcm_open_with(ct2, aead, nonce2).unwrap() == [65, 66, 67]
  let hkdf_opts = crypto.HkdfOptions { salt: [1, 2], info: [3, 4], length: 32 }
  assert crypto.hkdf_sha256_with(key, hkdf_opts).unwrap() == crypto.hkdf_sha256(key, [1, 2], [3, 4], 32).unwrap()
  assert crypto.hkdf_sha256_with(key, crypto.HkdfOptions { salt: [], info: [], length: 0 }).is_err()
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
  // std.data (null_count with actual nulls, rename, read_csv_options validation)
  let df = data.read_csv("k,v\na,10\nb,\na,30\n").unwrap()
  assert df.row_count() == 3 && df.col_count() == 2
  assert df.column_names() == ["k", "v"]
  let s = df.ints("v").unwrap()
  assert s.len() == 3 && !s.is_empty() && s.null_count() == 1
  let renamed = df.rename("v", "score").unwrap()
  assert renamed.column_names() == ["k", "score"]
  let grouped = df.group_by("k").unwrap().mean("v").unwrap()
  assert grouped.row_count() == 2
  assert df.select(["k"]).unwrap().col_count() == 1
  assert df.head(2).unwrap().row_count() == 2
  assert df.to_json().unwrap() == data.to_json(df).unwrap()
  let csv_opts = data.default_csv_options()
  assert data.read_csv_options("a,b\n1,2\n", csv_opts).unwrap().row_count() == 1
  assert data.read_csv_options("a,b\n1,2\n", data.CsvOptions { delimiter: ',', decimal: ',' }).is_err()

  // std.image (named CropRect literal)
  let pixels = [255,0,0, 0,255,0, 0,0,255, 255,255,255]
  let im = image.rgb(2, 2, pixels).unwrap()
  let rect = image.CropRect { x: 0, y: 0, width: 1, height: 1 }
  let cropped = im.crop_rect(rect).unwrap()
  assert cropped.width == 1 && cropped.height == 1
  assert im.crop_rect(image.CropRect { x: -1, y: 0, width: 1, height: 1 }).is_err()
  assert im.resize(4, 4).unwrap().width == 4
  assert im.flip_horizontal().unwrap().width == 2
  assert im.rotate90().unwrap().width == 2
  assert im.to_gray1().unwrap().width == 2
  assert im.to_png().unwrap() == image.png(im).unwrap()

  // std.signal (named PeakOptions & SavitzkyGolayOptions literals + defaults)
  let y = [0.0, 1.0, 5.0, 1.0, 0.0, 0.0, 2.0, 0.0]
  assert signal.find_peaks_with(y, signal.default_peak_options()).unwrap().len() == 2
  let popts = signal.PeakOptions { min_height: 1.0, min_width: 0.0, min_prominence: 1.0 }
  assert signal.find_peaks_with(y, popts).unwrap() == signal.find_peaks(y, 1.0, 0.0, 1.0).unwrap()
  let sg_opts = signal.default_savgol_options()
  assert signal.savitzky_golay_with(y, sg_opts).unwrap() == signal.savitzky_golay(y, 5, 2, 0, 1.0).unwrap()
  assert signal.savitzky_golay_with(y, signal.SavitzkyGolayOptions { window: 4, degree: 2, order: 0, step: 1.0 }).is_err()
  let ts0 = time.parse("2024-01-01T00:00:00Z").unwrap()
  let sig = signal.sampled(ts0, time.seconds(1).unwrap(), [Some(1.0), Some(2.0)], "V", signal.Calibration { gain: 1.0, offset: 0.0 }).unwrap()
  assert sig.len() == 2 && sig.series.len() == 2

  // std.plot (named StrokeOptions, to_error_bars, to_band, on_secondary_axis)
  let st = plot.nature().with_layout(plot.viridis(), "top-right", true, 2)
  assert st.legend == "top-right" && st.minor == 2
  let ser = plot.line("a", ("x", [0.0, 1.0]), ("y", [1.0, 2.0]))
  let tr = ser.to_trace().with_stroke(plot.StrokeOptions { width_pt: 1.2, marker: "circle", dash: "dashed" }).on_secondary_axis()
  let tr_expected = plot.secondary(plot.stroke(plot.trace(ser), 1.2, "circle", "dashed"))
  assert tr == tr_expected
  assert ser.to_error_bars([0.1, 0.2], [0.3, 0.4]) == plot.error_bars(ser, [0.1, 0.2], [0.3, 0.4])
  assert ser.to_band([0.8, 1.8], [1.2, 2.2]) == plot.band(ser, [0.8, 1.8], [1.2, 2.2])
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
  let nan = 0.0 / 0.0

  // std.numpy (including negative SliceRange step parity with np.slice!)
  let a = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0], [2, 3]).unwrap()
  assert a.ndim() == 2 && a.size == 6 && a.is_contiguous()
  assert a.at([1, 2]).unwrap() == 6.0
  assert a.transpose().unwrap().shape == [3, 2]
  let rev = a.slice_range(np.SliceRange { axis: 1, start: 2, stop: -1, step: -1 }).unwrap()
  assert rev == np.slice(a, 1, 2, -1, -1).unwrap()
  assert a.slice_range(np.SliceRange { axis: 0, start: 0, stop: 2, step: 0 }).is_err()

  // std.sparse & std.pde (exact parity, single-cell 3D grid nx=1, bicgstab_with, tridiagonal_solve)
  let g2 = pde.grid2d(4, 4, 0.25, 0.25).unwrap()
  assert g2.index(1, 2).unwrap() == pde.index2d(g2, 1, 2).unwrap()
  let op = g2.laplacian([pde.Dirichlet(0.0), pde.Dirichlet(0.0), pde.Dirichlet(0.0), pde.Dirichlet(0.0)]).unwrap()
  assert op.matrix.row_count() == 16 && op.matrix.nnz() > 0
  let sopts = sp.default_solve_options()
  let rhs = g2.sample(fn(x: F64, y: F64) { 1.0 }).unwrap()
  let sol = op.solve_poisson(rhs, sopts).unwrap()
  assert sol == pde.poisson(op, rhs, sopts.tol, sopts.max_iter, sopts.preconditioner).unwrap()
  assert sol.is_within_tolerance(1.0e-8).unwrap()
  assert sol.is_within_tolerance(nan).is_err()
  assert sol.is_within_tolerance(-1.0).is_err()
  assert sp.bicgstab_with(op.matrix, rhs, sopts).unwrap() == sp.bicgstab(op.matrix, rhs, sopts.tol, sopts.max_iter, sopts.preconditioner).unwrap()
  let tri = sp.Tridiagonal { lower: [-1.0, 2.0], diagonal: [4.0, 5.0, 3.0], upper: [1.0, -2.0] }
  assert sp.tridiagonal_solve(tri, [1.0, 0.0, 1.0]).unwrap() == sp.tridiagonal([-1.0, 2.0], [4.0, 5.0, 3.0], [1.0, -2.0], [1.0, 0.0, 1.0]).unwrap()

  let exp_opts = pde.ExplicitOptions { diffusivity: 0.1, dt: 0.001, steps: 2 }
  assert op.explicit_steps_with(rhs, exp_opts).unwrap() == pde.explicit_steps(op, rhs, 0.1, 0.001, 2).unwrap()
  let ts_opts = pde.TimeStepOptions { diffusivity: 0.1, dt: 0.01, steps: 2, tol: 1.0e-10, max_iter: 1000, preconditioner: sp.Jacobi }
  assert op.crank_nicolson(rhs, ts_opts).unwrap() == pde.crank_nicolson_steps(op, rhs, 0.1, 0.01, 2, 1.0e-10, 1000, sp.Jacobi).unwrap()
  assert op.crank_nicolson(rhs, pde.default_time_step_options()).is_ok()
  // Single-cell axis (nx = 1) matches pde.grid3d!
  let g3 = pde.grid3d_with(pde.Grid3DConfig { nx: 1, ny: 2, nz: 2, hx: 0.5, hy: 0.5, hz: 0.5 }).unwrap()
  assert g3.index(0, 1, 1).unwrap() == pde.index3d(g3, 0, 1, 1).unwrap()

  // std.numeric (exact parity + rtol == 0.0 pure absolute tolerance + stiff_path_with)
  let ode_opts = numeric.default_ode_options()
  let f = fn(t: F64, y: Array[F64]) { [-y[0]] }
  assert numeric.rk45_with(f, 0.0, 1.0, [1.0], ode_opts).unwrap() == numeric.rk45(f, 0.0, 1.0, [1.0], ode_opts.atol, ode_opts.rtol).unwrap()
  assert numeric.stiff_with(f, 0.0, 1.0, [1.0], ode_opts).unwrap() == numeric.stiff(f, 0.0, 1.0, [1.0], ode_opts.atol, ode_opts.rtol).unwrap()
  let pure_abs = numeric.OdeOptions { atol: 1.0e-6, rtol: 0.0 }
  assert numeric.rk45_with(f, 0.0, 1.0, [1.0], pure_abs).is_ok()
  assert numeric.stiff_path_with(f, [0.0, 0.5, 1.0], [1.0], ode_opts).unwrap() == numeric.stiff_path(f, [0.0, 0.5, 1.0], [1.0], ode_opts.atol, ode_opts.rtol).unwrap()
  assert numeric.rk45_with(f, 0.0, 1.0, [1.0], numeric.OdeOptions { atol: 0.0, rtol: 1e-6 }).is_err()

  // std.eis
  let r = eis.R(Quantity[F64, Ohm](100.0))
  let z = r.impedance(Quantity[F64, Hz](1000.0)).unwrap()
  assert test.approx_eq(z.real().value(), 100.0, 1e-9)

  // std.stats (alpha boundaries 0/1/NaN + non-finite predict)
  let tt = stats.ttest_1samp([10.0, 11.0, 12.0, 10.5, 11.5], 0.0).unwrap()
  assert tt.is_significant(0.05).unwrap()
  assert tt.is_significant(0.0).is_err()
  assert tt.is_significant(1.0).is_err()
  assert tt.is_significant(nan).is_err()
  let reg = stats.linregress([1.0, 2.0, 3.0, 4.0], [3.0, 5.0, 7.0, 9.0]).unwrap()
  assert test.approx_eq(reg.predict(5.0).unwrap(), 11.0, 1e-9)
  assert reg.predict(1.0e308).is_err()
  assert reg.predict(nan).is_err()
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
  // std.ai (default_sample_options works on small 2-token vocab & Transformer.generate_sampled!)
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
  let def_s = ai.default_sample_options(7)
  assert ai.sample_with([0.1, 2.0], def_s).unwrap() == ai.sample([0.1, 2.0], 1.0, 2, 7).unwrap()
  let eye = np.array([1.0, 0.0, 0.0, 1.0], [2, 2]).unwrap()
  let pos = np.array([0.0, 0.0, 0.0, 0.0, 0.0, 0.0], [3, 2]).unwrap()
  let tr = ai.transformer(m, eye, eye, eye, pos, 1).unwrap()
  assert tr.generate_sampled("a", 2, def_s).unwrap() == ai.generate_sampled(tr, "a", 2, 1.0, 2, 7).unwrap()

  // std.ml (exact parity for fold_with and fit_linear_with)
  let sc = ml.scaler([1.0, 2.0, 3.0]).unwrap()
  assert test.approx_eq(sc.transform(2.0), 0.0, 1e-12)
  let lm = ml.linear([1.0, 2.0, 3.0], [2.0, 4.0, 6.0]).unwrap()
  assert test.approx_eq(lm.predict(4.0), 8.0, 1e-9)
  assert lm.to_json().unwrap() == ml.encode_model(lm).unwrap()
  let fopts = ml.FoldOptions { k: 3, index: 1, seed: 42 }
  assert ml.fold_with(9, fopts).unwrap() == ml.fold(9, 3, 1, 42).unwrap()
  let topts = ml.default_train_options()
  let reg = ml.fit_linear_with([[1.0], [2.0], [3.0]], [3.0, 5.0, 7.0], topts).unwrap()
  assert reg == ml.fit_linear_tol([[1.0], [2.0], [3.0]], [3.0, 5.0, 7.0], topts.rate, topts.steps, topts.tolerance).unwrap()

  // std.nn (adamw_with, Conv2dOptions, TrainOptions)
  let aopts = nn.default_adam_options()
  let opt = nn.adamw_with([1.0, 2.0], aopts).unwrap().step([0.1, -0.1], 0.01).unwrap()
  assert opt.weights[0] < 1.0 && opt.weights[1] > 2.0
  let b = nn.batch([1, 1, 2, 2], [-1.0, 2.0, 3.0, -4.0]).unwrap()
  assert b.relu().unwrap().flatten().unwrap().shape == [1, 4]
  let copts = nn.Conv2dOptions { kernel: 2, stride: 1, padding: 0 }
  assert nn.conv2d_with(b, [1.0, 1.0, 1.0, 1.0], [0.0], copts).unwrap().shape == [1, 1, 1, 1]

  // std.math, std.test, std.random named options & half-open [low, high) boundary
  let close_opts = math.default_close_options()
  assert math.is_close_with(1.0, 1.0 + 1e-12, close_opts).unwrap()
  test.for_all_ints_with(test.IntPropertyOptions { seed: 42, cases: 50, low: 0, high: 100 }, fn(x: Int) { x >= 0 && x < 100 }).unwrap()
  let die = random.IntRange { low: 1, high: 7 }
  let rolls = random.integers_in(42, 200, die).unwrap()
  assert rolls == random.integers(42, 200, 1, 7).unwrap()
  let mut saw_six = false
  for v in rolls {
    assert v >= 1 && v <= 6
    if v == 6 { saw_six = true }
  }
  assert saw_six
  assert random.integers_in(42, 5, random.IntRange { low: 5, high: 5 }).is_err()
}
"#,
    );
}
