//! Regression tests for Batch 4 stdlib & interpreter fixes:
//! #295, #333, #334, #335, #340, #341, #342, #343, #348, #351, #353, #359.

use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(source: &str) {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))
        .unwrap_or_else(|e| panic!("load: {e:?}"));
    let mut output = vec![];
    check(&program)
        .unwrap_or_else(|e| panic!("check: {e:?}"))
        .run(&mut output)
        .unwrap_or_else(|e| panic!("run: {e:?}"));
}

#[test]
fn url_markdown_xml_batch4_333_334_335() {
    run(r#"
import std.url
import std.markdown
import std.xml

fn main() {
  // #333: std.url control chars, strict IPv6, empty port, default port in origin()
  assert url.parse("http://example.com/\r\nX-Injected: 1").is_err()
  assert url.parse("http://example.com/\tfoo").is_err()
  assert url.parse("http://[:::1]/").is_err()
  assert url.parse("http://[gggg::1]/").is_err()
  assert url.parse("http://[1:2:3:4:5:6:7:8:9]/").is_err()
  assert url.parse("http://[1::2::3]/").is_err()
  assert url.parse("http://[::1]/").is_ok()
  assert url.parse("http://[2001:db8::1]:8080/p").unwrap().port == Some(8080)
  assert url.parse("http://[::ffff:192.0.2.1]/").is_ok()
  let empty_port = url.parse("http://example.com:/a").unwrap()
  assert empty_port.port == None
  assert empty_port.host == "example.com"
  assert url.parse("https://example.com:443/a").unwrap().origin() == "https://example.com"
  assert url.parse("http://example.com:80/a").unwrap().origin() == "http://example.com"
  assert url.parse("https://example.com:8443/a").unwrap().origin() == "https://example.com:8443"

  // #334: std.markdown open redirect & inline syntax fixes
  assert markdown.to_html("[x](/\\evil.com)").unwrap() == "<p>x</p>"
  assert markdown.to_html("[ok](/safe/path)").unwrap() == "<p><a href=\"/safe/path\">ok</a></p>"
  assert markdown.to_html("[foo] and [bar](https://example.com)").unwrap() ==
    "<p>[foo] and <a href=\"https://example.com\">bar</a></p>"
  assert markdown.to_html("***bold italic***").unwrap() == "<p><strong><em>bold italic</em></strong></p>"
  assert markdown.to_html("_hello `_` world_").unwrap() == "<p><em>hello <code>_</code> world</em></p>"
  assert markdown.to_html("![alt](https://example.com/a.png)").unwrap() ==
    "<p><img src=\"https://example.com/a.png\" alt=\"alt\"></p>"
  assert markdown.to_html("![alt](/\\evil.com/a.png)").unwrap() == "<p>alt</p>"
  assert markdown.to_plain_text("![alt](https://example.com/a.png)").unwrap() == "alt"
  assert markdown.to_html("**a \\** b**").unwrap() == "<p><strong>a ** b</strong></p>"
  assert markdown.to_html("[click](javascript:alert(1))").unwrap() == "<p>click</p>"
  assert markdown.to_html("[wiki](https://en.wikipedia.org/wiki/Rust_(lang))").unwrap() ==
    "<p><a href=\"https://en.wikipedia.org/wiki/Rust_(lang)\">wiki</a></p>"
  assert markdown.to_html("hello\n***").unwrap() == "<p>hello</p>\n<hr>"
  assert markdown.to_html("hello\n___").unwrap() == "<p>hello</p>\n<hr>"
  // Linear time on repeated unclosed link/image destinations (Opus P0-1)
  assert markdown.to_html("[a](".repeat(2000)).unwrap().len() == 8007
  assert markdown.to_html("![a](".repeat(2000)).unwrap().len() == 10007

  // #335: std.xml whitespace after comments, XML 1.0 grammar, Unicode names, safe to_string
  assert xml.parse("<p>hello<!-- c --> world</p>").unwrap().text_content() == "hello world"
  assert xml.parse("<p>hello<?pi data?> world</p>").unwrap().text_content() == "hello world"
  assert xml.parse("<123/>").is_err()
  assert xml.parse("<-a/>").is_err()
  assert xml.parse("<.a/>").is_err()
  assert xml.parse("<日本語/>").unwrap().name == "日本語"
  assert xml.parse("<a x=\"1\"y=\"2\"/>").is_err()
  assert xml.parse("<a x=\"<bad>\"/>").is_err()
  assert xml.parse("<r><!-- a -- b --></r>").is_err()
  assert xml.parse("<r><!---></r>").is_err()
  assert xml.parse("<r>a]]>b</r>").is_err()
  let bad = xml.Element { name: "a><evil", attrs: [("x=\"1\" y", "2")], children: [] }
  let serialized = bad.to_string()
  assert !serialized.contains("<evil")
  assert xml.parse(serialized).is_ok()
  // Sanitized attribute collisions stay valid XML (Opus P2-7)
  let dup_attrs = xml.Element { name: "r", attrs: [("a b", "1"), ("a_b", "2")], children: [] }
  assert xml.parse(dup_attrs.to_string()).is_ok()
}
"#);
}

#[test]
fn schema_cron_protobuf_batch4_340_341_342() {
    run(r#"
import std.schema
import std.serde
import std.cron
import std.time
import std.protobuf

fn main() {
  // #340: std.schema exact Int/Float comparison & upfront schema keyword validation
  let s_min = serde.parse_json("{\"minimum\": 9007199254740993}").unwrap()
  let v_below = serde.parse_json("9007199254740992").unwrap()
  let v_exact = serde.parse_json("9007199254740993").unwrap()
  assert !schema.validate(s_min, v_below).unwrap().is_empty()
  assert schema.validate(s_min, v_exact).unwrap().is_empty()
  let s_const = serde.parse_json("{\"const\": 9007199254740993}").unwrap()
  assert !schema.validate(s_const, v_below).unwrap().is_empty()
  assert schema.validate(s_const, v_exact).unwrap().is_empty()
  assert schema.validate(serde.parse_json("{\"minimum\":\"bad\"}").unwrap(), serde.parse_json("\"hello\"").unwrap()).is_err()
  assert schema.validate(serde.parse_json("{\"required\":\"x\"}").unwrap(), serde.parse_json("1").unwrap()).is_err()
  assert schema.validate(serde.parse_json("{\"items\":123}").unwrap(), serde.parse_json("\"s\"").unwrap()).is_err()

  // #341: std.cron pre-epoch next_after, POSIX OR with */2, 7/1 dow
  let every_min = cron.parse("* * * * *").unwrap()
  assert every_min.next_after(time.from_millis(-1).unwrap(), "UTC", 1).unwrap().unwrap().millis == 0
  assert every_min.next_after(time.from_millis(-60000).unwrap(), "UTC", 1).unwrap().unwrap().millis == 0
  assert every_min.next_after(time.from_millis(-60001).unwrap(), "UTC", 1).unwrap().unwrap().millis == -60000
  assert every_min.next_after(time.from_millis(0).unwrap(), "UTC", 1).unwrap().unwrap().millis == 60000
  let or_expr = cron.parse("0 0 */2 * 1").unwrap()
  // 2024-01-03 is Wednesday (dow=3), day=3 matches */2 -> POSIX OR must match
  assert or_expr.matches(time.parse("2024-01-03T00:00:00Z").unwrap(), "UTC").unwrap()
  // 2024-01-01 is Monday (dow=1), day=1 matches both
  assert or_expr.matches(time.parse("2024-01-01T00:00:00Z").unwrap(), "UTC").unwrap()
  // 2024-01-02 is Tuesday (dow=2), day=2 matches neither
  assert !or_expr.matches(time.parse("2024-01-02T00:00:00Z").unwrap(), "UTC").unwrap()
  let dow7 = cron.parse("0 0 * * 7/1").unwrap()
  assert dow7.matches(time.parse("2024-01-07T00:00:00Z").unwrap(), "UTC").unwrap()
  assert dow7.matches(time.parse("2024-01-08T00:00:00Z").unwrap(), "UTC").unwrap()

  // #342: std.protobuf oneof exclusivity, block comments, field numbers, byte range
  let ps = protobuf.parse_proto("syntax = \"proto3\"; message M { oneof pick { int32 a = 1; string b = 2; } }").unwrap()
  let wire = protobuf.encode_fields([protobuf.varint(1, 7), protobuf.string(2, "hi").unwrap()]).unwrap()
  let dec = protobuf.decode_message(ps, "M", wire).unwrap()
  assert dec.get("a").is_none()
  assert dec.get("b") == Some(protobuf.VString("hi"))
  let wire_rev = protobuf.encode_fields([protobuf.string(2, "hi").unwrap(), protobuf.varint(1, 7)]).unwrap()
  let dec_rev = protobuf.decode_message(ps, "M", wire_rev).unwrap()
  assert dec_rev.get("a") == Some(protobuf.VInt(7))
  assert dec_rev.get("b").is_none()
  assert protobuf.encode_message(ps, protobuf.VMessage("M", [("a", protobuf.VInt(1)), ("b", protobuf.VString("x"))])).is_err()
  assert protobuf.parse_proto("syntax = \"proto3\"; message A { int32 x = 1; } /* oops").is_err()
  assert protobuf.parse_proto("syntax = \"proto3\"; message A { map<string, int32> m = 0; }").is_err()
  assert protobuf.parse_proto("syntax = \"proto3\"; message A { map<string, int32> m = 19000; }").is_err()
  assert protobuf.parse_proto("syntax = \"proto3\"; message A { int32 x = 19000; }").is_err()
  assert protobuf.parse_proto("syntax = \"proto3\"; message A { int32 x = 19999; }").is_err()
  assert protobuf.encode_fields([protobuf.raw_bytes(1, [300])]).is_err()
  assert protobuf.encode_fields([protobuf.raw_bytes(1, [-1])]).is_err()
  // Direct FieldDef literal remains backward-compatible (Opus P1-3)
  let direct_fd = protobuf.FieldDef { name: "a", number: 1, kind: protobuf.TInt64, repeated: false, packed: false }
  assert direct_fd.name == "a"
}
"#);
}

#[test]
fn http_email_mime_compress_template_nan_batch4_343_348_351_353_359_295() {
    run(r#"
import std.http
import std.email
import std.mime
import std.serde
import std.template

fn main() {
  // #343: std.http SameSite=None without Secure, trailing semicolon in Cookie, percent-encoded static route
  let bad_opts = http.CookieOptions { same_site: "None", secure: false, .. }
  assert http.set_cookie_with(http.empty(200), "sid", "abc", bad_opts).is_err()
  let ok_opts = http.CookieOptions { same_site: "None", secure: true, .. }
  assert http.set_cookie_with(http.empty(200), "sid", "abc", ok_opts).is_ok()
  let cookie_req = http.with_request_header(http.get("/"), "cookie", "a=1; ")
  assert http.cookies(cookie_req).unwrap() == [("a", "1")]
  let enc_req = http.get("/%61dmin/secret")
  assert !http.matches(enc_req, "GET", "/admin/secret")
  assert http.path_params("/admin/{id}", enc_req).unwrap().is_none()
  let ok_req = http.get("/admin/hello%20world")
  assert http.path_params("/admin/{id}", ok_req).unwrap() == Some([("id", "hello world")])

  // #348: std.email strict IPv4/IPv6 literals, us-ascii charset, folded encoded-words, format_date bounds
  assert !email.is_valid_address("a@[IPv6:::::::]")
  assert !email.is_valid_address("a@[010.000.000.001]")
  assert email.is_valid_address("a@[IPv6:2001:db8::1]")
  assert email.is_valid_address("a@[IPv6:::1]")
  assert email.is_valid_address("a@[10.0.0.1]")
  assert email.decode_charset([0xE3, 0x81, 0x82], "us-ascii").is_none()
  assert email.decode_charset([65, 66], "us-ascii") == Some("AB")
  assert email.decode_header("=?UTF-8?B?44GT44KT?=\r\n =?UTF-8?B?44Gr44Gh44Gv?=") == "こんにちは"
  assert email.decode_header("=?UTF-8?B?44GT44KT?=\r\n plain") == "こん\r\n plain"
  assert email.format_date(253402300799, 60).is_err()
  assert email.format_date(-2208988800, -60).is_err()
  assert email.format_date(253402300799, 0).is_ok()
  assert email.format_date(-2208988800, 0).is_ok()

  // #351: std.mime unquoted token check, trailing quoted garbage, RFC 9110 accept-ext
  assert mime.parse("text/plain; foo=a/b").is_err()
  assert mime.parse("text/plain; a=\"1\" \"2\"").is_err()
  assert mime.negotiate("text/html; level=1; q=0.5; ext=foo", ["text/html; level=1"]).unwrap() ==
    Some("text/html; level=1")

  // #353: Compress.gzip_decompress multi-member RFC 1952 & trailing garbage rejection
  let g1 = Compress.gzip_compress([104, 101, 108, 108, 111]).unwrap()
  let g2 = Compress.gzip_compress([32, 119, 111, 114, 108, 100]).unwrap()
  assert Compress.gzip_decompress(g1.concat(g2), 1024).unwrap() == [104, 101, 108, 108, 111, 32, 119, 111, 114, 108, 100]
  assert Compress.gzip_decompress(g1.concat([0, 1, 2]), 1024).is_err()
  assert Compress.gzip_decompress([], 1024).is_err()

  // #359: std.template validates structure of untaken branches
  let ctx = serde.parse_json("{}").unwrap()
  assert template.render_text("{% if false %}{% if true %}x{% endif %}", ctx).is_err()
  assert template.render_text("{% if false %}{% endfor %}{% endif %}", ctx).is_err()
  assert template.render_text("{% if false %}{% else %}ok{% else %}bad{% endif %}", ctx).is_err()
  assert template.render_text("{% if false %}skip{% else %}ok{% endif %}", ctx).unwrap() == "ok"

  // #295: NaN sign-bit canonicalization & total_cmp
  let nan = 0.0 / 0.0
  let neg_nan = -nan
  assert nan.total_cmp(neg_nan) == 1
  assert neg_nan.total_cmp(nan) == -1
  assert nan.total_cmp(0.0 / 0.0) == 0
  let f32_nan = 0.0f32 / 0.0f32
  let f32_neg = -f32_nan
  assert f32_nan.to_f64().total_cmp(f32_neg.to_f64()) == 1
}
"#);
}
