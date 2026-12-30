//! Regression tests covering edge cases of core standard library optimizations
//! (string/format basics, regex caching, codec JSON/CSV/TOML/YAML, sparse random
//! sampling, multipart boundary search, KMP byte search, and pure-Shiki core modules).
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(source: &str) {
    let program = load(source, |path, _| {
        shiki_interpreter::with_standard_module(path, Err(ErrorKind::NotFound.into()))
    })
    .unwrap();
    let mut output = Vec::new();
    check(&program).unwrap().run(&mut output).unwrap();
}

#[test]
fn basics_substring_pad_find_replace_and_format_edge_cases() {
    verify(
        r#"
fn main() {
  // ASCII & Unicode substring including start == end == len and out-of-bounds
  let ascii = "abcdef"
  assert ascii.substring(0, 0).unwrap() == ""
  assert ascii.substring(6, 6).unwrap() == ""
  assert ascii.substring(2, 5).unwrap() == "cde"
  assert ascii.substring(7, 7).is_none()
  assert ascii.substring(4, 2).is_none()
  assert ascii.substring(-1, 2).is_none()

  let jp = "日本語テスト"
  assert jp.substring(0, 0).unwrap() == ""
  assert jp.substring(6, 6).unwrap() == ""
  assert jp.substring(7, 7).is_none()
  assert jp.substring(1, 4).unwrap() == "本語テ"
  assert jp.substring(3, 6).unwrap() == "テスト"
  assert jp.find("テ").unwrap() == 3
  assert "aあbいc".find("い").unwrap() == 3

  // pad_start / pad_end with both String and multi-byte Char patterns
  assert "x".pad_start(5, "01") == "0101x"
  assert "x".pad_end(5, "01") == "x0101"
  assert "あ".pad_start(4, "いう") == "いういあ"
  assert "あ".pad_end(4, "いう") == "あいうい"
  assert "x".pad_start(4, "★") == "★★★x"
  assert "abc".pad_start(2, "0") == "abc"
  assert "abc".pad_start(5, "") == "abc"

  // format width/precision/padding with Unicode & numbers (including large width L1)
  assert format("{:6.2f}|{:4}|{}", 3.14159, "あ", true) == "  3.14|   あ|true"
  assert format("{{{:0}}}", 42) == "{42}"
  assert (3.14159).format("6.2f").unwrap() == "  3.14"
  assert (3.14159).format("bad").is_none()
  let wide = format("{:100000}", "x")
  assert wide.len() == 100000 && wide.ends_with("x")
  // High-bit (> 2^32) substring indices must return None (WASM usize safety H2)
  assert ascii.substring(0, 4294967299).is_none()
  assert jp.substring(4294967296, 4294967298).is_none()
}
"#,
    );
}

#[test]
fn regex_cache_eviction_and_find_capture_equivalence() {
    verify(
        r##"
import std.regex
fn main() {
  // Exercise more than 64 distinct patterns to test bounded LRU cache eviction.
  for i in 0..<80 {
    let pat = format("k{}-([0-9]+)", i)
    let subj = format("prefix k{}-987 suffix", i)
    assert regex.is_match(pat, subj).unwrap()
    let found = regex.find(pat, subj).unwrap().unwrap()
    assert found == format("k{}-987", i)
    assert regex.capture(pat, subj, 0).unwrap().unwrap() == found
    assert regex.capture(pat, subj, 1).unwrap().unwrap() == "987"
  }
  // Invalid pattern must still error cleanly without polluting cache.
  assert regex.is_match("[unterminated", "abc").is_err()
  assert regex.find("k0-([0-9]+)", "k0-12").unwrap().unwrap() == "k0-12"
  assert regex.replace_all("[0-9]+", "a1b22c333", "#").unwrap() == "a#b#c#"
}
"##,
    );
}

#[test]
fn codec_json_csv_toml_yaml_and_webform_edge_cases() {
    verify(
        r#"
import std.bytes
import std.http

struct Item { id: Int, name: String, ratio: F64, note: Option[String], ch: Char }
struct Boxed { title: String, items: Array[Item], nums: Array[Int], flags: Array[Bool] }

fn main() {
  let b = Boxed {
    title: "line1\n\"quoted\"\t\\slash",
    items: [
      Item { id: 1, name: "a,b\"c", ratio: 1.5, note: Some("ok"), ch: 'x' },
      Item { id: 2, name: "", ratio: -2.25, note: None, ch: 'あ' },
    ],
    nums: [1, -2, 300],
    flags: [true, false, true],
  }
  let j = Json.encode(b).unwrap()
  let b2: Boxed = Json.decode(j).unwrap()
  assert b2 == b

  let b_toml = Boxed {
    title: "line1\n\"quoted\"\t\\slash",
    items: [
      Item { id: 1, name: "a,b\"c", ratio: 1.5, note: Some("ok"), ch: 'x' },
    ],
    nums: [1, -2, 300],
    flags: [true, false, true],
  }
  let t = Toml.encode(b_toml).unwrap()
  let b3: Boxed = Toml.decode(t).unwrap()
  assert b3 == b_toml
  // Omitted optional field decodes as None in TOML.
  let b_omitted: Item = Toml.decode("id = 2\nname = \"\"\nratio = -2.25\nch = \"あ\"\n").unwrap()
  assert b_omitted == b.items[1]

  let y = Yaml.encode(b).unwrap()
  let b4: Boxed = Yaml.decode(y).unwrap()
  assert b4 == b

  // Non-packed array near the 4 MiB YAML output limit must not be falsely rejected by double-counting.
  let mut near_limit: Array[String] = []
  let mut i = 0
  let s17 = "aaaaaaaaaaaaaaaaa"
  while i < 200000 {
    near_limit = near_limit.push(s17)
    i = i + 1
  }
  let y_big = Yaml.encode(near_limit).unwrap()
  assert y_big.len() == 4000000

  // CSV with European decimal comma & semicolon delimiter & quoted quotes
  let csv = Csv.encode_with(b.items, ';', ',').unwrap()
  let items2: Array[Item] = Csv.decode_with(csv, ';', ',').unwrap()
  assert items2 == b.items

  // CSV with alphanumeric delimiters ('1', 't') must still quote colliding numbers/bools (H1)
  let csv_digit = Csv.encode_with(b.items, '1', '.').unwrap()
  let items_digit: Array[Item] = Csv.decode_with(csv_digit, '1', '.').unwrap()
  assert items_digit == b.items
  let csv_alpha = Csv.encode_with(b.items, 't', '.').unwrap()
  let items_alpha: Array[Item] = Csv.decode_with(csv_alpha, 't', '.').unwrap()
  assert items_alpha == b.items

  // JSON error byte offsets & invalid unicode escape parity (M4)
  let bad_ctrl: Result[Item, String] = Json.decode("{\"id\":1,\"name\":\"a\nb\",\"ratio\":1.0,\"note\":null,\"ch\":\"x\"}")
  match bad_ctrl {
    Err(msg) => { assert msg.contains("JSON byte 18") && msg.contains("unescaped control character") }
    Ok(_) => { assert false }
  }
  let bad_uni: Result[Item, String] = Json.decode("{\"name\":\"a\\u1x")
  match bad_uni {
    Err(msg) => { assert msg.contains("invalid unicode escape") }
    Ok(_) => { assert false }
  }

  // WebFormat encode/decode fast paths & multipart boundary search
  assert WebFormat.encode("abc-._~123").unwrap() == "abc-._~123"
  assert WebFormat.encode("a b+c%d").unwrap() == "a%20b%2Bc%25d"
  assert WebFormat.decode("plain_ascii_text").unwrap() == "plain_ascii_text"
  assert WebFormat.decode("a%20b%2Bc").unwrap() == "a b+c"

  let raw_mp = "--bnd123\r\nContent-Disposition: form-data; name=\"f1\"\r\n\r\nhello--bnd123xworld\r\n--bnd123\r\nContent-Disposition: form-data; name=\"f2\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\ndata\r\n--bnd123--\r\n"
  let req = http.with_body(
    http.with_request_header(http.post("/upload"), "Content-Type", "multipart/form-data; boundary=bnd123"),
    bytes.utf8(raw_mp).unwrap(),
  )
  let parts = http.form(req, 65536).unwrap()
  assert parts.len() == 2
  assert parts[0].name == "f1" && bytes.from_utf8(parts[0].data).unwrap() == "hello--bnd123xworld"
  assert parts[1].name == "f2" && parts[1].filename == "a.txt"
}
"#,
    );
}

#[test]
fn random_sparse_sampling_and_calendar_cache_edge_cases() {
    verify(
        r#"
import std.random
import std.time
fn main() {
  // Power-of-two width and non-power-of-two width determinism & bounds
  let p2 = random.integers(7, 200, 10, 26).unwrap()
  for v in p2 { assert v >= 10 && v < 26 }
  let non_p2 = random.integers(7, 200, -5, 12).unwrap()
  for v in non_p2 { assert v >= -5 && v < 12 }

  // Sparse sample_indices (take * 16 < n) produces distinct in-range indices deterministically
  let s1 = random.sample_indices(99, 5000, 15).unwrap()
  let s2 = random.sample_indices(99, 5000, 15).unwrap()
  assert s1 == s2 && s1.len() == 15
  assert s1.iter().to_sorted_set().len() == 15
  for x in s1 { assert x >= 0 && x < 5000 }

  // Calendar year boundaries (0000..=9999) and repeated timezone cache hits
  let t0 = time.parse("0000-01-01T00:00:00.000Z").unwrap()
  assert time.format_millis(t0, "UTC").unwrap() == "0000-01-01T00:00:00.000Z"
  let t9 = time.parse("9999-12-30T21:59:59.999Z").unwrap()
  assert time.format_millis(t9, "UTC").unwrap() == "9999-12-30T21:59:59.999Z"
  assert time.from_millis(t0.millis - 1).is_err() || time.format(time.from_millis(t0.millis - 1).unwrap(), "UTC").is_err()
  let t = time.parse("2025-07-01T12:00:00.5Z").unwrap()
  assert time.format(t, "Asia/Tokyo").unwrap() == "2025-07-01T21:00:00.5+09:00"
  assert time.format_millis(t, "Asia/Tokyo").unwrap() == "2025-07-01T21:00:00.500+09:00"
  assert time.format(t, "America/New_York").unwrap() == "2025-07-01T08:00:00.5-04:00"
}
"#,
    );
}

#[test]
fn pure_shiki_algorithmic_optimizations_edge_cases() {
    verify(
        r#"
import std.bytes
import std.binary
import std.archive
import std.path
import std.ini
import std.collections
import std.cache
import std.serde
import std.xml
import std.text
import std.data
import std.graph
import std.math

fn main() {
  // C1: linspace & logspace opposite-sign overflow guard & bit-for-bit lerp parity
  let wide_lin = math.linspace(-1.0e308, 1.0e308, 3).unwrap()
  assert wide_lin == [-1.0e308, 0.0, 1.0e308]
  let rev_lin = math.linspace(1.7e308, -1.7e308, 5).unwrap()
  assert rev_lin[0] == 1.7e308 && rev_lin[2] == 0.0 && rev_lin[4] == -1.7e308
  for v in rev_lin { assert v.is_finite() }
  assert math.linspace(-0.3, 0.7, 11).unwrap()[1] == -0.2
  assert math.logspace(-1.0, 1.0, 6).unwrap()[1] == (10.0).pow(math.lerp(-1.0, 1.0, 0.2))
  // KMP index_of with repetitive prefix pattern
  let hay = [1, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 3]
  let pat = [1, 1, 1, 1, 1, 3]
  assert bytes.index_of(hay, pat).unwrap() == 8
  assert bytes.index_of(hay, [1, 1, 1, 1, 1, 4]).is_none()

  // Iterative glob with many consecutive **
  assert !path.matches_glob("**/**/**/**/**/**/z", "a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q")
  assert path.matches_glob("a/**/d/**/q", "a/b/c/d/e/f/q")
  assert path.matches_glob("a/**", "a")

  // INI dedup preserves first-seen key order with last-wins values
  let doc = ini.parse("[s]\nb = 1\na = 2\nb = 3\nc = 4\na = 5\n").unwrap()
  let kvs = doc.section("s").unwrap()
  assert kvs == [("b", "3"), ("a", "5"), ("c", "4")]

  // LruCache MRU hit, miss, update-at-tail, and eviction
  let mut lru: collections.LruCache[String, Int] = collections.lru_cache(2).unwrap()
  lru = lru.put("a", 1).put("b", 2)
  let (v1, lru1) = lru.get("b")
  assert v1.unwrap() == 2 && lru1.keys() == ["a", "b"]
  let (v2, lru2) = lru1.get("a")
  assert v2.unwrap() == 1 && lru2.keys() == ["b", "a"]
  let lru3 = lru2.put("c", 3)
  assert lru3.keys() == ["a", "c"]

  // PrefixSet sorted insertion & slice with_prefix
  let ps = collections.prefix_set().insert("car").insert("cat").insert("apple").insert("cap").insert("cat")
  assert ps.len() == 4 && ps.with_prefix("ca") == ["cap", "car", "cat"]

  // JSON & XML duplicate key detection in scan order for both <= 8 and > 8 keys (M3)
  match serde.parse_json("{\"x\":1,\"y\":2,\"y\":3,\"x\":4}") {
    Err(msg) => { assert msg == "duplicate JSON object key: y" }
    Ok(_) => { assert false }
  }
  let dup10 = "{\"k0\":0,\"k1\":1,\"k2\":2,\"k3\":3,\"k4\":4,\"k5\":5,\"k6\":6,\"k7\":7,\"k8\":8,\"k2\":9}"
  match serde.parse_json(dup10) {
    Err(msg) => { assert msg == "duplicate JSON object key: k2" }
    Ok(_) => { assert false }
  }
  match xml.parse("<e x=\"1\" y=\"2\" y=\"3\" x=\"4\"/>") {
    Err(msg) => { assert msg == "duplicate XML attribute: y" }
    Ok(_) => { assert false }
  }
  assert xml.parse("<e a=\"1\" b=\"2\" c=\"3\" d=\"4\" e=\"5\" f=\"6\" g=\"7\" h=\"8\" i=\"9\" c=\"0\"/>").is_err()
  match serde.parse_json("\"a\nb\"") {
    Err(msg) => { assert msg.contains("unescaped control character") }
    Ok(_) => { assert false }
  }

  // DataFrame group_by preserves first-seen group order & skips nulls
  let df = data.frame([
    data.Strings(data.nullable("k", [None, Some("z"), Some("a"), Some("z"), Some("m")])),
    data.Floats(data.series("v", [100.0, 2.0, 10.0, 4.0, 7.0])),
  ]).unwrap()
  let g = df.group_by("k").unwrap().mean("v").unwrap()
  assert data.strings(g, "k").unwrap().values == [Some("z"), Some("a"), Some("m")]
  assert data.floats(g, "v").unwrap().values == [Some(3.0), Some(10.0), Some(7.0)]

  // Levenshtein asymmetric lengths (short x long and long x short)
  assert text.levenshtein("ab", "xxayyybzz").unwrap() == 7
  assert text.levenshtein("xxayyybzz", "ab").unwrap() == 7

  // Graph Kruskal union-by-rank & from_edges
  let g2 = graph.from_edges(4, false, [
    graph.Edge { from: 0, to: 1, weight: 1.0 },
    graph.Edge { from: 1, to: 2, weight: 2.0 },
    graph.Edge { from: 2, to: 3, weight: 3.0 },
    graph.Edge { from: 0, to: 3, weight: 10.0 },
  ]).unwrap()
  assert graph.mst_kruskal(g2).unwrap().len() == 3

  // Binary Writer & Archive TAR roundtrip
  let raw = binary.writer().write_u32_be(16909060).unwrap().write_utf8("日本語").unwrap().to_bytes()
  let r = binary.reader(raw).unwrap()
  let (n, r2) = r.read_u32_be().unwrap()
  let (s, r3) = r2.read_utf8(9).unwrap()
  assert n == 16909060 && s == "日本語" && r3.is_eof()
  let tar = archive.to_tar([archive.entry("dir/f.bin", raw).unwrap()]).unwrap()
  let back = archive.from_tar(tar, archive.default_extract_options()).unwrap()
  assert back.len() == 1 && back[0].data == raw
}
"#,
    );
}

#[test]
fn map_key_order_lookups_and_updates_edge_cases() {
    verify(
        r#"
fn main() {
  // String keys compare word by word: shared prefixes that end before,
  // at and after 4, 8 and 64 bytes, prefixes of other keys, the empty
  // key and multi-byte characters keep the order of `String`.
  let long = "k".repeat(70)
  let keys = ["", "a", "ab", "abc", "abcd", "abcde", "abcdefg", "abcdefgh", "abcdefghi",
    "abcdefgh0", "abcdefgg", "abcdefghijklmnop", "abcdefghijklmnoq", "abcdefghijklmnopq",
    "z", "é", "日本", "日", "Z", "abcdefgh\u{0}", long, long + "a", long + "\u{0}", "k" + long]
  let mut m: Map[String, Int] = Map.new()
  let mut s: Set[String] = Set.new()
  for i in 0..<keys.len() {
    m = m.insert(keys[i], i)
    s = s.insert(keys[i])
  }
  let sorted = keys.sorted()
  assert m.keys().collect() == sorted
  assert s.to_array() == sorted
  for i in 0..<keys.len() {
    assert m.get(keys[i]) == Some(i)
    assert m.contains_key(keys[i])
  }
  assert m.get("abcdefgh1").is_none() && !m.contains_key(long + "b")
  assert m.get_or("missing", -1) == -1

  // Integer keys, negative ones included, keep their numeric order.
  let mut ints: Map[Int, String] = Map.new()
  for k in [3, -1, 0, -9223372036854775807, 9223372036854775807, 42] {
    ints = ints.insert(k, k.to_string())
  }
  assert ints.keys().collect() == [-9223372036854775807, -1, 0, 3, 42, 9223372036854775807]
  assert ints.get(-1) == Some("-1")

  // `upsert` finds the key once; `update` of a missing key keeps the map.
  let before = m
  let mut counts: Map[String, Int] = Map.new()
  for w in "b a b c b a".split(" ") {
    counts = counts.upsert(w, 1, fn(c: Int) { c + 1 })
  }
  assert counts.entries().collect() == [("a", 2), ("b", 3), ("c", 1)]
  counts = counts.update("a", fn(c: Int) { c * 10 })
  counts = counts.update("zz", fn(c: Int) { c * 10 })
  assert counts.entries().collect() == [("a", 20), ("b", 3), ("c", 1)]
  let snapshot = counts
  counts = counts.upsert("b", 0, fn(c: Int) { c - 1 }).remove("c")
  assert snapshot.get("b") == Some(3) && snapshot.contains_key("c")
  assert counts.entries().collect() == [("a", 20), ("b", 2)]
  assert before == m && before.len() == keys.len()
  let nested: Map[String, Array[Int]] = Map.new().upsert("x", [1], fn(xs: Array[Int]) { xs })
  assert nested.update("x", fn(xs: Array[Int]) { xs.push(2) }).get("x") == Some([1, 2])

  // The text of characters, integers and strings.
  assert 'é'.to_string() == "é" && 'a'.to_string() + 'b'.to_string() == "ab"
  assert (-12).to_string() == "-12" && 0.to_string() == "0"
  assert "日本".to_string() == "日本"
}
"#,
    );
}

#[test]
fn bytes_decode_native_utf8_and_default_fonts() {
    let source = r#"
import std.bytes
import std.color
import std.plot
import std.plot.export as ex

fn main() {
  // Valid UTF-8 including empty, embedded NUL, BOM, 2/3/4-byte, sliced, and large buffers.
  assert bytes.Bytes.empty().to_utf8() == Ok("")
  assert bytes.Bytes.from_array([0, 65, 0]).unwrap().to_utf8() == Ok("\u{0}A\u{0}")
  assert bytes.Bytes.from_array([239, 187, 191, 65]).unwrap().to_utf8() == Ok("\u{feff}A")
  let wrapped = bytes.Bytes.from_array([255, 226, 130, 172, 240, 159, 152, 128, 128]).unwrap()
  assert wrapped.to_utf8() == Err("invalid UTF-8")
  assert wrapped.slice(1, 8).unwrap().to_utf8() == Ok("€😀")
  assert wrapped.slice(1, 7).unwrap().to_utf8() == Err("invalid UTF-8")

  let big = bytes.Bytes.filled(131072, 65).unwrap()
  assert big.to_utf8().unwrap().byte_len() == 131072
  assert big.concat(bytes.Bytes.from_array([255]).unwrap()).to_utf8() == Err("invalid UTF-8")

  // RFC 3629 invalid UTF-8 cases.
  for bad in [
    [128], [192], [193], [192, 175], [224, 128, 175], [240, 128, 128, 175],
    [237, 160, 128], [237, 191, 191], [244, 144, 128, 128],
    [194], [226, 130], [240, 159, 152], [245, 128, 128, 128], [255],
  ] {
    assert bytes.Bytes.from_array(bad).unwrap().to_utf8() == Err("invalid UTF-8")
  }

  // default_fonts() and measure_text() remain accurate after native UTF-8 validation (#780).
  let fonts = ex.default_fonts().unwrap()
  let black = color.rgba(0.0, 0.0, 0.0, 1.0).unwrap()
  let m = ex.measure_text([plot.Span { text: "Hello, Plate Sans! 0123456789", size: 10.0, bold: false, italic: false, rise: 0.0, ink: black }], fonts).unwrap()
  assert m.width > 50.0 && m.ascent > 0.0 && m.descent > 0.0 && m.height() > m.ascent
}
"#;
    verify(source);
}

#[test]
fn path_and_ipv4_scans_preserve_boundaries_and_error_priority() {
    verify(
        r#"
import std.path
import std.ip

fn main() {
  assert path.normalize("") == "."
  assert path.normalize("////") == "/"
  assert path.normalize("/.././日本/😀/../../a//") == "/a"
  assert path.normalize("../a/b/../../../../c") == "../../../c"
  assert path.join_all([]) == ""
  assert path.join_all(["a", "/b", "", "/c//", "d", "", "e"]) == "/c//d/e"
  assert path.parent("//a///b///") == Some("//a")
  assert path.parent("///a") == Some("/")
  assert path.file_name("山/😀.txt///") == Some("😀.txt")
  assert path.extension("dir.foo/.env/") == None
  assert path.extension("dir.foo/.env.本//") == Some("本")
  assert path.stem(".abc.") == Some(".abc.")
  assert ip.parse_v4(" 0.10.100.255 ").unwrap().to_string() == "0.10.100.255"
  assert ip.parse_v4("00.1.2") == Err("expected 4 octets in IPv4 address")
  assert ip.parse_v4("0本.1.2.3") == Err("leading zero in IPv4 octet: 0本")
  assert ip.parse_v4("1.2.３.4") == Err("invalid IPv4 octet: ３")
  assert ip.parse_v4("1.256.００.4") == Err("IPv4 octet out of range: 256")
  assert ip.parse_cidr4(" 255.255.255.255 /0 ").unwrap().to_string() == "0.0.0.0/0"
  assert ip.parse_cidr4("192.168.32.1/32").unwrap().netmask().to_string() == "255.255.255.255"
  assert ip.parse_cidr4("1.2.3.4/01") == Err("leading zero in IPv4 prefix length: 01")
  assert ip.parse_cidr4("invalid/01/2") == Err("expected addr/prefix in IPv4 CIDR")
}
"#,
    );
}

#[test]
fn packet_scans_respect_empty_levels_lengths_and_invalid_bytes() {
    verify(
        r##"
import std.mqtt
import std.modbus

fn main() {
  assert mqtt.topic_matches("a/+/b/#", "a//b") == Ok(true)
  assert mqtt.topic_matches("a/+", "a") == Ok(false)
  assert mqtt.topic_matches("a/+", "a/") == Ok(true)
  assert mqtt.topic_matches("a/#", "ab") == Ok(false)
  assert mqtt.topic_matches("山/+/温度", "山/あ/温度") == Ok(true)
  assert mqtt.topic_matches("#", "$SYS/a") == Ok(false)
  assert mqtt.topic_matches("x+#", "a") == Err("MQTT '#' wildcard must occupy the entire last level")
  assert mqtt.topic_matches("x+/a#", "a") == Err("MQTT '+' wildcard must occupy an entire level")
  for size in [0, 115, 116, 16371, 16372] {
    let packet = mqtt.Connect(mqtt.connect_options("x".repeat(size)))
    let wire = mqtt.encode_packet(packet).unwrap()
    let parsed = mqtt.decode_packet(wire.concat([255]), 65536).unwrap()
    assert parsed.1 == wire.len()
    assert mqtt.encode_packet(parsed.0).unwrap() == wire
    assert mqtt.decode_packet(wire.slice(0, wire.len() - 1).unwrap(), 65536).is_err()
  }
  let opts = mqtt.ConnectOptions { client_id: "センサー", clean_session: false, keep_alive_sec: 65535, username: Some(""), password: Some([0, 255]), max_packet_bytes: 65536 }
  let wire = mqtt.encode_packet(mqtt.Connect(opts)).unwrap()
  assert mqtt.encode_packet(mqtt.decode_packet(wire, 65536).unwrap().0).unwrap() == wire
  assert mqtt.decode_packet([16, 2, 0, 4, 77, 81, 84, 84], 65536) == Err("truncated MQTT string payload")
  assert modbus.encode_read_holding_registers(65535, 125) == Ok([3, 255, 255, 0, 125])
  assert modbus.crc16([49,50,51,52,53,54,55,56,57]) == Ok(19255)
  assert modbus.verify_crc16([1, 256, 0, 0]) == Err("byte outside 0..255")
  assert modbus.verify_crc16([1, 3, 0, -1]) == Err("byte outside 0..255")
}
"##,
    );
}

#[test]
fn unicode_and_escaping_in_ids_logs_mail_and_locale_data() {
    verify(
        r##"
import std.nanoid
import std.log
import std.email
import std.i18n
import std.geo

fn main() {
  assert nanoid.from_random("a😀", 2, [1, 0]) == Ok(Some("a😀"))
  assert nanoid.from_random("a😀a", 0, []) == Err("nanoid alphabet characters must be unique")
  assert nanoid.from_random("aA!1", 1, [0, 3, 300]) == Err("byte outside 0..255")
  assert nanoid.from_random("aA!1", 1, [0, 3]) == Ok(Some("1"))
  let record = log.record(log.Warn, "山", "a\\b", [("x", "old"), ("y", "2"), ("x", "a\n\"")])
  assert log.format_json(record) == "{\"level\":\"WARN\",\"target\":\"山\",\"message\":\"a\\\\b\",\"fields\":{\"x\":\"a\\n\\\"\",\"y\":\"2\"}}"
  let many = log.record(log.Info, "", "", [("a", "1"), ("b", "2"), ("a", "3"), ("c", "4"), ("a", "5")])
  assert log.format_json(many).ends_with("{\"a\":\"5\",\"b\":\"2\",\"c\":\"4\"}}")
  let list = email.parse_address_list("Group: (a(b)) \"A, B\" <a@b.co>, 日本 <b@c.co>;").unwrap()
  assert list.len() == 2 && list[0].name == Some("A, B") && list[1].name == Some("日本")
  assert email.decode_header("前 =?UTF-8?Q?abc?=\r\n =?UTF-8?Q?def?= 後") == "前 abcdef 後"
  assert email.decode_header(email.encode_header("😀".repeat(30))) == "😀".repeat(30)
  assert email.quoted_printable("a \r\nb\t\n=\r") == Ok("a=20\r\nb=09\r\n=3D")
  assert email.quoted_printable("x".repeat(75) + "=") == Ok("x".repeat(75) + "=\r\n=3D")
  let fr = i18n.locale("fr").unwrap()
  assert i18n.number(fr, -1234567.5, 2) == Ok("-1\u{202f}234\u{202f}567,50")
  assert i18n.currency(fr, -0.001, "EUR") == Ok("0,00\u{a0}€")
  assert i18n.plural_category(fr, -1000000) == Ok("many")
  assert geo.from_geohash("WXYZ").unwrap().center.lat == geo.from_geohash("wxyz").unwrap().center.lat
  for bad in ["a", "I", "L", "o", "K", "0😀"] {
    assert geo.from_geohash(bad) == Err("invalid geohash character")
  }
}
"##,
    );
}

#[test]
fn scratch_buffers_preserve_ties_rejections_and_callback_aliases() {
    verify(
        r#"
import std.graph
import std.optimize
import std.numeric

fn main() {
  let mut g = graph.directed(6).unwrap()
  for (u, v, w) in [(0, 3, 10.0), (0, 2, 1.0), (0, 1, 1.0), (1, 3, 1.0), (2, 3, 1.0), (3, 4, 0.0)] {
    g = graph.add_edge(g, u, v, w).unwrap()
  }
  assert graph.bfs(g, 0).unwrap() == [0, 3, 2, 1, 4]
  assert graph.topological_sort(g).unwrap() == [0, 5, 2, 1, 3, 4]
  let paths = graph.dijkstra(g, 0).unwrap()
  assert paths.distances[4] == Some(2.0) && paths.predecessors[3] == Some(1)
  assert paths.distances[5] == None
  let y = [1.0, -1.0]
  let z = numeric.rk45(fn(t: F64, state: Array[F64]) { state }, 0.0, 1.0, y, 1e-10, 1e-10).unwrap()
  assert y == [1.0, -1.0] && (z[0] - 1.0.exp()).abs() < 1e-8 && z[1] == -z[0]
  let plateau = optimize.nelder_mead(fn(x: Array[F64]) { if x[0] == 0.0 || x[0].abs() < 0.0001 { 0.0 } else { 1.0 } }, [0.0], optimize.default_minimize_options()).unwrap()
  assert plateau.iterations == 2 && plateau.x == [0.0]
}
"#,
    );
}

#[test]
fn gauss_legendre_apply_preserves_moments_and_rejects_non_finite_sums() {
    verify(
        r#"
import std.integrate

fn main() {
  let full = integrate.gauss_legendre_nodes(16).unwrap()
  assert (full.apply(fn(x: F64) { x * x }).unwrap() - 2.0 / 3.0).abs() < 1e-13
  assert (full.apply(fn(x: F64) { 1.0 }).unwrap() - 2.0).abs() < 1e-13
  assert full.apply(fn(x: F64) { F64.NAN }) == Err("non-finite sum")
}
"#,
    );
}

#[test]
fn ipv6_ascii_scans_preserve_diagnostics_and_mixed_forms() {
    verify(
        r#"
import std.ip

fn main() {
  for addr in ["::", "::1", "f::", "1:2:3:4:5:6:7:0", "1:0:2:3:4:5:6:7", "1::2:0:0:3:4"] {
    let parsed = ip.parse_v6(addr).unwrap()
    assert parsed.to_string() == addr
    assert ip.parse_v6(parsed.to_expanded_string()) == Ok(parsed)
  }
  assert ip.parse_v6("  ::FFFF:c000:0201 ").unwrap().to_string() == "::ffff:192.0.2.1"
  assert ip.parse_v6("1:2:3:4:5:6:192.0.2.1").unwrap().to_string() == "1:2:3:4:5:6:c000:201"
  assert ip.parse_v6("::ffff:01.2.3.4") == Err("leading zero in IPv4 octet: 01")
  assert ip.parse_v6("z::1::2") == Err("multiple '::' compressions in IPv6 address")
  assert ip.parse_v6("1:::2") == Err("invalid IPv6 hextet: ")
  assert ip.parse_v6("1:2:3:4:5:6:7:8:") == Err("invalid IPv6 hextet: ")
  assert ip.parse_v6("::a山bc") == Err("invalid hex digit in IPv6 hextet: a山bc")
  assert ip.parse_v6("::a山bcd") == Err("invalid IPv6 hextet: a山bcd")
  assert ip.parse_v6("1:2:3:4:5:6::192.0.2.1") == Err("too many hextets in compressed IPv6 address")
}
"#,
    );
}

#[test]
fn hex_colors_and_geohash_cover_the_full_alphabets() {
    verify(
        r###"
import std.color
import std.geo

fn main() {
  assert color.from_hex("Ab9").unwrap().to_hex() == "#aabb99"
  assert color.Rgba.from_hex("#aB09").unwrap().to_hex() == "#aabb0099"
  assert color.Rgba.from_hex("123456").unwrap().to_hex() == "#123456ff"
  assert color.Rgba.from_hex("#0102fe00").unwrap().to_hex() == "#0102fe00"
  assert color.from_hex("#山00") == Err("invalid hex digit in color")
  assert color.from_hex("#山") == Err("expected #RGB or #RRGGBB hex color")
  assert color.Rgba.from_hex("##abc") == Err("expected #RGB or #RRGGBB hex color")
  assert color.Rgba.from_hex("#fffz") == Err("invalid hex digit in color")
  assert color.viridis(0.125).unwrap() == color.rgb(0.2788, 0.1755, 0.4834).unwrap()
  assert color.plasma(1.0).unwrap() == color.rgb(0.9400, 0.9752, 0.1313).unwrap()
  assert color.inferno(-0.01) == Err("colormap parameter t must be in 0..=1")
  assert color.cividis(F64.NAN) == Err("colormap parameter t must be in 0..=1")
  assert color.coolwarm(1.01) == Err("colormap parameter t must be in 0..=1")
  for digit in "0123456789bcdefghjkmnpqrstuvwxyz".chars() {
    let hash = digit.to_string()
    assert geo.from_geohash(hash).unwrap().center.to_geohash(1) == Ok(hash)
  }
}
"###,
    );
}

#[test]
fn modbus_crc_matches_bit_recurrence_for_every_byte_and_prefix() {
    verify(
        r#"
import std.modbus

fn step(initial: Int, byte: Int) -> Int {
  let mut crc = initial ^ byte
  for _ in 0..<8 {
    crc = if (crc & 1) == 1 { (crc >> 1) ^ 40961 } else { crc >> 1 }
  }
  crc
}

fn main() {
  assert modbus.crc16([]) == Ok(65535)
  let mut frame: Array[Int] = []
  let mut crc = 65535
  for byte in 0..<256 {
    assert modbus.crc16([byte]) == Ok(step(65535, byte))
    frame = frame.push(byte)
    crc = step(crc, byte)
    assert modbus.crc16(frame) == Ok(crc)
  }
  assert modbus.verify_crc16(frame.push(crc & 255).push(crc >> 8)) == Ok(true)
  assert modbus.verify_crc16(frame.push(crc & 255).push((crc >> 8) ^ 1)) == Ok(false)
  assert modbus.crc16([256]) == Err("byte outside 0..255")
}
"#,
    );
}

#[test]
fn scalar_recurrences_match_legendre_history_and_reject_invalid_inputs() {
    verify(
        r#"
import std.special

fn main() {
  let r = special.wofz(Complex(10.0, -0.0)).real()
  assert r == 0.0 && 1.0 / r > 0.0
  // The continued fraction starts strictly above |z| = 8.
  let below = special.wofz(Complex(7.999999999999999, 0.0))
  let at = special.wofz(Complex(8.0, 0.0))
  let above = special.wofz(Complex(8.000000000000002, 0.0))
  assert below.real().to_bits() == 4350477240039899136
  assert at.real().to_bits() == 4350477240039899136
  assert above.real().to_bits() == 0
  assert below.imag() > at.imag() && at.imag() > above.imag()
  let w = special.wofz(Complex(8.01, 0.5))
  assert (w - Complex(0.004485255683265784, 0.0707110301884078)).abs() < 1e-15
  assert (special.erfcx(4.5) - 0.1224848042738414).abs() < 1e-15
  assert (special.bessel_j0(4.5) + 0.3205425089851216).abs() < 1e-15
  assert (special.bessel_k0(17.0).unwrap() - 1.2494664026317733e-8).abs() < 1e-21
  let xs = [0.0, 1.0, 4.5, 17.0]
  let ys = special.voigt_profile_array(xs, 0.5, 0.125).unwrap()
  for i in 0..<xs.len() { assert special.voigt_profile(xs[i], 0.5, 0.125) == Ok(ys[i]) }
  assert special.voigt_profile_array([], 0.0, 0.0).unwrap().is_empty()
  assert special.voigt_profile_array([1.0, F64.NAN], 0.5, 0.125) == Err("invalid Voigt parameters")
  for x in [-1.0, -0.125, 0.0, 0.75, 1.0] {
    let all = special.legendre_p_all(15, x).unwrap()
    for i in 0..<16 { assert special.legendre_p(i, x) == Ok(all[i]) }
  }
  assert special.chebyshev_t(0, 0.25) == Ok(1.0)
  assert special.chebyshev_u(1, 0.25) == Ok(0.5)
  assert special.hermite_h(3, 1.0) == Ok(-4.0)
  assert special.assoc_laguerre_l(2, 1.0, 1.0) == Ok(0.5)
  assert special.legendre_p(-1, 1.0) == Err("invalid polynomial degree or argument")
  assert special.legendre_p_all(0, F64.NAN) == Err("invalid polynomial degree or argument")
  assert special.assoc_laguerre_l(0, F64.INFINITY, 0.0).is_err()
}
"#,
    );
}
