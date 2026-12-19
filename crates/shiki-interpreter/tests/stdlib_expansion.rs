use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str, policy: serde_json::Value) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(policy).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(source: &str) {
    assert_eq!(run(source, json!({})).unwrap(), "");
}

#[test]
fn std_math_special_functions_and_number_theory() {
    verify(
        r#"
import std.math
import std.test

fn main() {
  assert test.approx_eq(math.deg_to_rad(180.0), math.pi(), 1e-12)
  assert test.approx_eq(math.rad_to_deg(math.tau()), 360.0, 1e-12)
  assert math.clamp(5.0, 0.0, 3.0) == Ok(3.0)
  assert math.clamp(-2.0, 0.0, 3.0) == Ok(0.0)
  assert math.clamp(1.0, 3.0, 0.0).is_err()
  assert test.approx_eq(math.lerp(10.0, 20.0, 0.25), 12.5, 1e-12)
  assert math.approx_eq(1.0, 1.0001, 1e-3) == Ok(true)
  assert math.is_close(1000.0, 1000.5, 1e-3, 0.0) == Ok(true)
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  assert math.is_close(inf, 1.0, 1.0e-3, 0.0) == Ok(false)
  assert math.is_close(inf, inf, 0.0, 0.0) == Ok(true)
  assert math.is_close(1.0e308, -1.0e308, 1.9, 0.0) == Ok(false)
  assert !test.array_approx_eq([nan], [0.0], 0.1)
  assert test.assert_array_approx([nan], [0.0], 0.1).is_err()
  assert test.assert_array_approx([], [], nan).is_err()
  assert test.assert_rel_approx(inf, 1.0, 0.01, 0.0).is_err()
  assert math.log_sum_exp([0.0, nan]).is_err()
  assert math.linspace(-1.0e308, 1.0e308, 3) == Ok([-1.0e308, 0.0, 1.0e308])
  assert test.approx_eq(math.cbrt(-27.0), -3.0, 1e-12)
  assert test.approx_eq(math.expm1(1e-8).unwrap(), 1e-8, 1e-15)
  assert test.approx_eq(math.ln_1p(1e-8).unwrap(), 1e-8, 1e-15)
  assert math.ln_1p(-1.0).is_err()
  assert test.approx_eq(math.asinh(0.0), 0.0, 1e-12)
  assert test.approx_eq(math.asinh(1.0).sinh(), 1.0, 1e-12)
  assert test.approx_eq(math.acosh(2.0).unwrap().cosh(), 2.0, 1e-12)
  assert math.acosh(0.5).is_err()
  assert test.approx_eq(math.atanh(0.5).unwrap().tanh(), 0.5, 1e-12)
  assert math.atanh(1.0).is_err()
  assert test.approx_eq(math.sigmoid(0.0), 0.5, 1e-12)
  assert test.approx_eq(math.log_sum_exp([1000.0, 1000.0]).unwrap(), 1000.0 + math.ln2(), 1e-12)
  assert test.approx_eq(math.gamma(5.0).unwrap(), 24.0, 1e-10)
  assert test.approx_eq(math.gamma(0.5).unwrap(), math.pi().sqrt(), 1e-10)
  assert math.gamma(0.0).is_err()
  assert test.approx_eq(math.beta(2.0, 3.0).unwrap(), 1.0 / 12.0, 1e-10)
  assert test.approx_eq(math.erf(0.0), 0.0, 1e-7)
  assert test.approx_eq(math.erf(1.0), 0.84270079, 1e-6)
  assert test.approx_eq(math.erfc(1.0), 1.0 - math.erf(1.0), 1e-12)
  assert test.approx_eq(math.regularized_incomplete_gamma_p(1.0, 1.0).unwrap(), 1.0 - (-1.0).exp(), 1e-10)
  assert test.approx_eq(math.regularized_incomplete_beta(2.0, 3.0, 0.5).unwrap(), 0.6875, 1e-10)
  assert math.gcd(48, 18) == Ok(6)
  assert math.gcd(-48, 18) == Ok(6)
  assert math.lcm(12, 18) == Ok(36)
  assert math.factorial(6) == Ok(720)
  assert math.factorial(-1).is_err()
  assert math.binomial(10, 3) == Ok(120)
  assert math.is_prime(2)
  assert math.is_prime(97)
  assert !math.is_prime(91)
  assert math.linspace(0.0, 1.0, 5) == Ok([0.0, 0.25, 0.5, 0.75, 1.0])
  assert test.array_approx_eq(math.logspace(0.0, 2.0, 3).unwrap(), [1.0, 10.0, 100.0], 1e-12)
}
"#,
    );
}

#[test]
fn std_path_operations_and_glob() {
    verify(
        r#"
import std.path

fn main() {
  assert path.is_absolute("/usr/bin")
  assert !path.is_absolute("src/main.shiki")
  assert path.normalize("/a/b/../c/./d/") == "/a/c/d"
  assert path.normalize("a/b/../../..") == ".."
  assert path.normalize("") == "."
  assert path.join("src", "std/math.shiki") == "src/std/math.shiki"
  assert path.join_all(["a", "b", "c.txt"]) == "a/b/c.txt"
  assert path.file_name("/a/b/file.tar.gz") == Some("file.tar.gz")
  assert path.parent("/a/b/file.tar.gz") == Some("/a/b")
  assert path.extension("/a/b/file.tar.gz") == Some("gz")
  assert path.stem("/a/b/file.tar.gz") == Some("file.tar")
  assert path.extension(".gitignore") == None
  assert path.stem(".gitignore") == Some(".gitignore")
  assert path.has_extension("Report.CSV", "csv")
  assert path.with_extension("src/main.shiki", "wasm") == Ok("src/main.wasm")
  assert path.with_file_name("src/main.shiki", "lib.shiki") == Ok("src/lib.shiki")
  assert path.strip_prefix("/a/b/c/d", "/a/b") == Some("c/d")
  assert path.relative_to("/a/b/c", "/a/d/e") == Ok("../../b/c")
  assert path.matches_glob("src/**/*.shiki", "src/std/math.shiki")
  assert path.matches_glob("*.csv", "data.csv")
  assert path.matches_glob("file_?.txt", "file_1.txt")
  assert !path.matches_glob("src/*.shiki", "src/std/math.shiki")
}
"#,
    );
}

#[test]
fn std_compress_roundtrip_and_bomb_limit() {
    verify(
        r#"
import std.compress
import std.bytes

fn main() {
  let msg = "Shiki compression test payload! ".repeat(50)
  let raw = bytes.utf8(msg).unwrap()
  let gz = compress.gzip_compress(raw).unwrap()
  assert gz.len() < raw.len()
  assert compress.gzip_decompress(gz) == Ok(raw)
  assert compress.gunzip_text(compress.gzip_text(msg).unwrap()) == Ok(msg)

  let zst = compress.zstd_compress(raw).unwrap()
  assert zst.len() < raw.len()
  assert compress.zstd_decompress(zst) == Ok(raw)
  assert compress.zstd_decompress_limit(zst, 16).is_err()
  assert compress.zstd_decompress(zst.concat([0])).is_err()
  assert compress.zstd_decompress([1, 2, 3, 4]).is_err()

  let zl = compress.zlib_compress(raw).unwrap()
  assert compress.zlib_decompress(zl) == Ok(raw)

  let df = compress.deflate_compress(raw).unwrap()
  assert compress.deflate_decompress(df) == Ok(raw)

  // Decompression bomb guard: reject output exceeding caller-specified limit.
  assert compress.gzip_decompress_limit(gz, 16).is_err()
  assert compress.gzip_decompress([1, 2, 3, 4]).is_err()
}
"#,
    );
}

#[test]
fn std_graph_algorithms() {
    verify(
        r#"
import std.graph
import std.test

fn main() {
  let g = graph.from_edges(5, true, [
    graph.Edge { from: 0, to: 1, weight: 2.0 },
    graph.Edge { from: 0, to: 2, weight: 5.0 },
    graph.Edge { from: 1, to: 2, weight: 1.0 },
    graph.Edge { from: 1, to: 3, weight: 4.0 },
    graph.Edge { from: 2, to: 4, weight: 2.0 },
    graph.Edge { from: 3, to: 4, weight: 1.0 },
  ]).unwrap()
  assert graph.node_count(g) == 5
  assert graph.is_directed(g)
  assert graph.bfs(g, 0) == Ok([0, 1, 2, 3, 4])
  assert graph.shortest_path(g, 0, 4) == Ok(Some([0, 2, 4]))

  let sp = graph.dijkstra(g, 0).unwrap()
  assert test.approx_eq(sp.distances[4].unwrap(), 5.0, 1e-12)
  assert graph.reconstruct_path(sp, 0, 4) == Ok(Some([0, 1, 2, 4]))

  let topo = graph.topological_sort(g).unwrap()
  assert topo.len() == 5
  assert topo[0] == 0
  assert topo[4] == 4
  assert !graph.has_cycle(g)

  let cyclic = graph.add_edge(g, 4, 0, 1.0).unwrap()
  assert graph.topological_sort(cyclic).is_err()
  assert graph.has_cycle(cyclic)

  let u = graph.from_edges(5, false, [
    graph.Edge { from: 0, to: 1, weight: 1.0 },
    graph.Edge { from: 1, to: 2, weight: 2.0 },
    graph.Edge { from: 0, to: 2, weight: 10.0 },
    graph.Edge { from: 3, to: 4, weight: 3.0 },
  ]).unwrap()
  assert graph.connected_components(u).len() == 2
  let mst = graph.mst_kruskal(u).unwrap()
  assert mst.len() == 3
}
"#,
    );
}

#[test]
fn std_log_and_test_helpers() {
    let out = run(
        r#"
import std.log
import std.test

fn main() effects { Console } {
  assert log.parse_level("warn") == Ok(log.Warn)
  assert log.parse_level("bogus").is_err()
  assert log.should_log(log.Error, log.Warn)
  assert !log.should_log(log.Debug, log.Info)

  let rec = log.record(log.Info, "server", "started", [("port", "8080"), ("note", "hello world")])
  assert log.format_text(rec) == "[INFO] server: started port=8080 note=\"hello world\""
  assert log.format_json(rec) == "{\"level\":\"INFO\",\"target\":\"server\",\"message\":\"started\",\"fields\":{\"port\":\"8080\",\"note\":\"hello world\"}}"

  let res = log.emit_with(rec, log.Info, fn(line: String) -> Result[Unit, String] effects { Console } {
    println(line)
    Ok(())
  })
  assert test.assert_ok(res).is_ok()
  assert test.assert_eq_int(2 + 2, 4).is_ok()
  assert test.assert_eq_str("ok", "ok").is_ok()
  assert test.assert_contains("shiki-lang", "shiki").is_ok()
  assert test.for_all_ints(42, 50, -100, 100, fn(n: Int) { n + 0 == n }).is_ok()
  assert test.for_all_ints(42, 50, -100, 100, fn(n: Int) { n > 0 }).is_err()
  assert test.for_all_floats(7, 25, 0.0, 1.0, fn(x: F64) { x >= 0.0 && x <= 1.0 }).is_ok()
}
"#,
        json!({}),
    )
    .unwrap();
    assert_eq!(
        out,
        "[INFO] server: started port=8080 note=\"hello world\"\n"
    );
}

#[test]
fn expanded_url_bytes_hash_regex_html_time_serde_http_cli_constants_env() {
    verify(
        r##"
import std.url
import std.bytes
import std.hash
import std.regex
import std.html
import std.time
import std.serde
import std.http
import std.cli
import std.constants
import std.env
import std.test

fn main() {
  // std.url
  let u = url.parse("https://Example.COM:8443/api/v1/items?a=1&b=hello%20world#top").unwrap()
  assert u.scheme == "https"
  assert u.host == "example.com"
  assert u.port == Some(8443)
  assert u.path == "/api/v1/items"
  assert url.origin(u) == "https://example.com:8443"
  assert url.query_params(u) == Ok([("a", "1"), ("b", "hello world")])
  let resolved = url.resolve(u, "../v2/status?ok=1").unwrap()
  assert url.format(resolved) == "https://example.com:8443/api/v2/status?ok=1"
  assert url.parse("not a url").is_err()

  // std.bytes
  assert bytes.from_base64url(bytes.base64url([255, 254, 253]).unwrap()) == Ok([255, 254, 253])
  assert bytes.from_shift_jis(bytes.to_shift_jis("日本語").unwrap()) == Ok("日本語")
  assert bytes.from_latin1(bytes.to_latin1("café").unwrap()) == Ok("café")
  assert bytes.concat([[1, 2], [3, 4]]) == Ok([1, 2, 3, 4])
  assert bytes.starts_with([1, 2, 3], [1, 2])
  assert bytes.ends_with([1, 2, 3], [2, 3])
  assert bytes.index_of([10, 20, 30, 40], [20, 30]) == Some(1)
  assert bytes.equal_constant_time([1, 2, 3], [1, 2, 3])
  assert !bytes.equal_constant_time([1, 2, 3], [1, 2, 4])
  assert bytes.u16_from_be(bytes.u16_to_be(513).unwrap()) == Ok(513)
  assert bytes.u16_from_le(bytes.u16_to_le(513).unwrap()) == Ok(513)
  assert bytes.u32_from_be(bytes.u32_to_be(305419896).unwrap()) == Ok(305419896)
  assert bytes.i32_from_le(bytes.i32_to_le(-123456).unwrap()) == Ok(-123456)
  assert bytes.i64_from_be(bytes.i64_to_be(-9876543210123)) == Ok(-9876543210123)
  assert bytes.i64_from_le(bytes.i64_to_le(9876543210123)) == Ok(9876543210123)
  assert test.approx_eq(bytes.f64_from_be(bytes.f64_to_be(3.141592653589793).unwrap()).unwrap(), 3.141592653589793, 1e-15)
  assert test.approx_eq(bytes.f32_from_le(bytes.f32_to_le(1.5).unwrap()).unwrap(), 1.5, 1e-6)
  let narrow: Array[U8] = bytes.to_u8([0, 128, 255]).unwrap()
  assert bytes.from_u8(narrow) == [0, 128, 255]
  assert bytes.to_u8([256]).is_err()

  // std.hash
  assert hash.crc32(bytes.utf8("123456789").unwrap()) == Ok(3421780262)
  assert hash.sha256_bytes(bytes.utf8("abc").unwrap()).unwrap().len() == 32
  assert hash.sha512_bytes(bytes.utf8("abc").unwrap()).unwrap().len() == 64
  assert hash.sha256_text("abc") == Ok("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
  assert hash.fnv1a_32(bytes.utf8("foobar").unwrap()) == Ok(3214735720)

  // std.regex
  assert regex.escape("a+b*(c)") == Ok("a\\+b\\*\\(c\\)")
  assert regex.replace("[0-9]+", "a1 b2 c3", "X") == Ok("aX b2 c3")
  let sp = regex.find_span("[0-9]+", "abc123def").unwrap().unwrap()
  assert sp.text == "123" && sp.start == 3 && sp.end == 6
  assert regex.find_all_spans("[0-9]+", "1a22").unwrap().len() == 2
  let caps = regex.captures("([a-z]+)=([0-9]+)", "k=42").unwrap().unwrap()
  assert caps == [Some("k=42"), Some("k"), Some("42")]
  assert regex.captures_all("([a-z])([0-9])", "a1 b2").unwrap().len() == 2

  // std.html
  assert html.unescape("&lt;a&gt;&amp;&quot;&#39;") == "<a>&\"'"
  assert html.render_named("<p>{{user}}: {{msg}}</p>", [("user", "Alice"), ("msg", "<b>hi</b>")]) == Ok("<p>Alice: &lt;b&gt;hi&lt;/b&gt;</p>")
  assert html.tag("a", [("href", "/x?a=1&b=2")], "Click <here>") == Ok("<a href=\"/x?a=1&amp;b=2\">Click &lt;here&gt;</a>")
  assert html.void_tag("meta", [("charset", "utf-8")]) == Ok("<meta charset=\"utf-8\">")

  // std.time
  assert time.is_leap_year(2024) && !time.is_leap_year(2025)
  let d = time.from_ymd(2024, 1, 31).unwrap()
  assert d.iso == "2024-01-31"
  assert time.add_months(d, 1).unwrap().iso == "2024-02-29"
  assert time.add_years(d, 1).unwrap().iso == "2025-01-31"
  assert time.days_between(d, time.from_ymd(2024, 2, 10).unwrap()) == Ok(10)
  let ts = time.parse("2024-06-01T00:30:45.125Z").unwrap()
  let jp = time.parts_in_zone(ts, "Asia/Tokyo").unwrap()
  assert jp.year == 2024 && jp.month == 6 && jp.day == 1 && jp.hour == 9 && jp.minute == 30 && jp.second == 45 && jp.millis == 125
  let dur = time.duration_add(time.minutes(1).unwrap(), time.seconds(30).unwrap()).unwrap()
  assert dur.millis == 90000

  // std.serde
  let doc = serde.parse_json("{\"name\":\"shiki\",\"nums\":[1,2.5],\"nested\":{\"a/b\":true}}").unwrap()
  assert serde.get_path(doc, "/name") == Ok(Some(serde.Text("shiki")))
  assert serde.get_path(doc, "/nums/0") == Ok(Some(serde.Int(1)))
  assert serde.get_path(doc, "/nested/a~1b") == Ok(Some(serde.Bool(true)))
  assert serde.parse_json("{\"a\":1,\"a\":2}").is_err()
  assert serde.parse_json("01").is_err()
  let pretty = serde.pretty_json(doc, 2).unwrap()
  assert serde.parse_json(pretty).is_ok()
  let lines = serde.parse_jsonl("{\"id\":1}\n{\"id\":2}\n").unwrap()
  assert lines.len() == 2

  // std.http
  let req = http.with_json_body(http.post("/items"), "{\"x\":1}").unwrap()
  assert http.header(req.headers, "Content-Type") == Some("application/json")
  let resp = http.with_cors(http.empty(200), "https://example.com", "GET, POST", "Content-Type")
  assert http.header(resp.headers, "access-control-allow-origin") == Some("https://example.com")
  assert http.status_text(404) == "Not Found"
  let cresp = http.set_cookie_with(http.empty(200), "sid", "abc", http.default_cookie_options()).unwrap()
  assert http.header(cresp.headers, "set-cookie").is_some()

  // std.cli
  let parsed = cli.parse_flags(["--verbose", "--out=a.csv", "-n", "10", "--", "--literal"], ["n"]).unwrap()
  assert cli.has_flag(parsed, "verbose")
  assert cli.option_value(parsed, "out") == Some("a.csv")
  assert cli.option_value(parsed, "n") == Some("10")
  assert parsed.positionals == ["--literal"]
  let tbl = cli.format_table(["Name", "Val"], [["alpha", "1"], ["b", "200"]]).unwrap()
  assert tbl.contains("alpha | 1  ")

  // std.env dotenv
  let env_pairs = env.parse_dotenv("# comment\nexport PORT=8080\nGREETING=\"hello\\nworld\"\n").unwrap()
  assert env_pairs == [("PORT", "8080"), ("GREETING", "hello\nworld")]

  // std.constants (dimensional typing check)
  let energy = constants.h() * Quantity[F64, Hertz](1.0)
  assert energy.value() > 0.0
  let weight = constants.m_e() * constants.g_0()
  assert weight.value() > 0.0
}
"##,
    );
}

#[test]
fn std_fs_sync_process_and_sql_wrappers() {
    let dir = tempfile::tempdir().unwrap();
    let root_dir = dir.path().join("root");
    std::fs::create_dir_all(root_dir.join("sub")).unwrap();
    std::fs::write(root_dir.join("a.txt"), "line1\nline2\n").unwrap();
    std::fs::write(root_dir.join("sub/b.shiki"), "fn main() {}\n").unwrap();
    let policy_path = dir.path().join("policy.json");
    std::fs::write(&policy_path, r#"{"read_root":"root"}"#).unwrap();
    let policy = Policy::load(policy_path.to_str().unwrap()).unwrap();

    let source = r#"
import std.fs
import std.net
import std.sync
import std.sql
import std.process

async fn main() effects { Async, FileSystem, Network, Console } {
  assert (await fs.is_file("a.txt")).unwrap()
  assert (await fs.is_dir("sub")).unwrap()
  assert (await fs.read_all_lines("a.txt", 10)).unwrap() == ["line1", "line2"]
  let files = (await fs.walk(".", 100)).unwrap()
  assert files.contains("a.txt")
  assert files.contains("sub/b.shiki")
  let found = (await fs.find_glob(".", "**/*.shiki", 100)).unwrap()
  assert found == ["sub/b.shiki"]

  // std.net enforces host policy (denied by default)
  assert (await net.dns_resolve("example.com", 443)).is_err()
  assert (await net.tcp_connect("127.0.0.1:1")).is_err()

  // std.sync channel, mutex, atomic
  let ch = (await sync.channel[Int](4)).unwrap()
  let _ = (await sync.send(ch, 42)).unwrap()
  assert (await sync.recv(ch)).unwrap() == Some(42)
  let _ = (await sync.close(ch)).unwrap()

  let m = (await sync.mutex[Int](10)).unwrap()
  let v = (await sync.mutex_update(m, fn(x: Int) { (x + 5, x) })).unwrap()
  assert v == 10
  let v2 = (await sync.mutex_update(m, fn(x: Int) { (x, x) })).unwrap()
  assert v2 == 15

  let a = (await sync.atomic_int(1)).unwrap()
  assert (await sync.atomic_add_int(a, 4)).unwrap() == 1
  assert (await sync.atomic_load_int(a)).unwrap() == 5

  // std.sql pure helpers
  assert sql.first_row([10, 20]) == Ok(Some(10))
  assert sql.exact_one([99]) == Ok(99)
  assert sql.exact_one([1, 2]).is_err()

  // std.process builder
  let cmd = process.with_stdin(process.arg(process.command("/bin/echo"), "hi"), "in")
  assert cmd.args == ["hi"]
  assert cmd.stdin == "in"
  println("ok")
}
"#;
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut output = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut output, &policy)
        .unwrap();
    assert_eq!(String::from_utf8(output).unwrap(), "ok\n");
}

#[test]
fn unicode_and_control_characters_round_trip_in_keys_values_and_logs() {
    verify(
        r#"
import std.log
import std.serde
fn main() {
  let text = "\u{0}\u{8}\u{C}\u{1F}😀"
  let doc = serde.parse_json("{\"\\u0041\":\"\\u0000\\b\\f\\u001F\\uD83D\\uDE00\"}").unwrap()
  assert serde.get_field(doc, "A") == Some(serde.Text(text))
  let s = serde.Object([(text, serde.Text(text))])
  assert serde.parse_json(serde.stringify_json(s)) == Ok(s)
  assert serde.parse_json(serde.pretty_json(s, 2).unwrap()) == Ok(s)
  assert serde.parse_json("\"\\uD800\"").is_err()
  assert serde.parse_json("\"\\uDC00\"").is_err()
  assert serde.parse_json("\"\\u001x\"").is_err()
  assert serde.parse_json("\"\\uD800\\u0032\"").is_err()
  assert serde.parse_json("\"\\u001\"").is_err()
  assert serde.parse_json("{\"A\":1,\"\\u0041\":0}").is_err()
  assert serde.parse_json("1e999").is_err()
  let rec = log.record(log.Info, text, text, [(text, text)])
  let fields = serde.parse_json(log.format_json(rec)).unwrap()
  assert serde.get_field(fields, "message") == Some(serde.Text(text))
  assert serde.get_field(fields, "fields") == Some(s)
  assert serde.get_path(doc, "/~2").is_err()
  assert serde.get_path(serde.List([serde.Int(1)]), "/00") == Ok(None)
}
"#,
    );
}

#[test]
fn resolution_distinguishes_a_directory_from_a_file() {
    verify(
        r#"
import std.url
fn main() {
  let base = url.parse("https://example.com/a/index?q=1#old").unwrap()
  let sub = url.resolve(base, "sub/?q=2#new").unwrap()
  assert url.format(sub) == "https://example.com/a/sub/?q=2#new"
  assert url.resolve(sub, "child").unwrap().path == "/a/sub/child"
  assert url.resolve(sub, "..").unwrap().path == "/a/"
  assert url.resolve(base, ".").unwrap().path == "/a/"
  assert url.resolve(base, "../").unwrap().path == "/"
  assert url.resolve(base, "/a//b/").unwrap().path == "/a//b/"
  assert url.resolve(base, "//example.org/sub/").unwrap().host == "example.org"
  assert url.format(url.resolve(base, "").unwrap()) == "https://example.com/a/index?q=1"
  assert url.resolve(base, "?next=https://example.org").unwrap().path == "/a/index"
}
"#,
    );
}

#[test]
fn checked_number_theory_and_path_reconstruction() {
    verify(
        r#"
import std.math
import std.graph
fn main() {
  assert math.gcd(Int.MIN, 1) == Ok(1)
  assert math.gcd(Int.MIN, -1) == Ok(1)
  assert math.gcd(1, Int.MIN) == Ok(1)
  assert math.gcd(Int.MIN, Int.MIN).is_err()
  let cycle = graph.ShortestPaths { distances: [Some(0.0),Some(1.0)], predecessors: [None,Some(1)] }
  let broken = graph.ShortestPaths { distances: [], predecessors: [None] }
  let bad = graph.ShortestPaths { distances: [Some(0.0),Some(1.0)], predecessors: [None,Some(-1)] }
  assert graph.reconstruct_path(cycle,0,1).is_err()
  assert graph.reconstruct_path(broken,0,0).is_err()
  assert graph.reconstruct_path(bad,0,1).is_err()
  assert graph.add_edge(graph.directed(2).unwrap(),0,1,0.0/0.0).is_err()
}
"#,
    );
}
