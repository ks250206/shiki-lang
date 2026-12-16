//! std.email (ADR 0076): address validation, RFC 2047/2045/2231 building and
//! parsing, budgets on hostile input, and policy-gated SMTP submission
//! against a loopback mock server.
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

fn run_with(source: &str, grants: Value) -> String {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap_or_else(|d| panic!("{d:?}"));
    let policy: Policy = serde_json::from_value(grants).unwrap();
    let mut out = vec![];
    checked
        .run_with(&mut out, &policy)
        .unwrap_or_else(|d| panic!("{d:?}\n{}", String::from_utf8_lossy(&out)));
    String::from_utf8(out).unwrap()
}

fn run(source: &str) -> String {
    run_with(source, json!({}))
}

fn verify(source: &str) {
    assert_eq!(run(source), "");
}

#[test]
fn addresses_follow_rfc_5322_and_reject_header_injection() {
    verify(
        r#"
import std.email

fn main() {
  for ok in ["user@example.com", "first.last+tag@sub.example.co.jp", "\"john doe\"@example.com",
             "o'brien@example.ie", "user@[192.0.2.1]", "user@[IPv6:2001:db8::1]", "user@localhost",
             "Name <user@example.com>", "\"Doe, John\" <j@example.com>", "<user@example.com>",
             "山田 太郎 <taro@example.jp>", "  spaced@example.com  "] {
    assert email.is_valid_address(ok)
  }
  for bad in ["", "plain", "@example.com", "user@", "user@@example.com", ".user@example.com",
              "user.@example.com", "us..er@example.com", "user@-example.com", "user@example-.com",
              "user@example..com", "user@exa_mple.com", "user@例え.jp", "ユーザー@example.jp",
              "Name <user@example.com", "Doe, John <j@example.com>", "user@[300.1.1.1]",
              "a b@example.com", "\"unterminated@example.com", "Name <a@b.com> trailing",
              "a@b.com\r\nBcc: victim@example.com", "a@b.com\nRCPT TO:<x@y.z>", "a\u{0}@b.com",
              "Name\r\n <a@b.com>"] {
    assert !email.is_valid_address(bad)
  }
  assert !email.is_valid_address("a".repeat(65) + "@example.com")
  assert email.is_valid_address("a".repeat(64) + "@example.com")
  assert !email.is_valid_address("a@" + "b".repeat(64) + ".com")
  assert !email.is_valid_address("a@" + "b".repeat(60) + "." + "c".repeat(60) + "." + "d".repeat(60) + "." + "e".repeat(60) + "." + "f".repeat(60) + ".com")

  let a = email.validate_address("\"Doe, John\" <j.doe@Example.COM>").unwrap()
  assert a.name == Some("Doe, John")
  assert a.local == "j.doe"
  assert a.domain == "Example.COM"
  assert a.email() == "j.doe@Example.COM"
  assert a.to_string() == "\"Doe, John\" <j.doe@Example.COM>"
  assert email.validate_address("<user@example.com>").unwrap().name.is_none()
  assert email.validate_address("a@b.com\r\nBcc: c@d.com").err().unwrap_or("").contains("control character")

  let jp = email.address("山田 太郎", "taro@example.jp").unwrap()
  assert jp.to_string() == "山田 太郎 <taro@example.jp>"
  assert email.address("", "x@example.com").unwrap().name.is_none()
  assert email.address("Evil\r\nBcc: x@y.z", "a@b.com").is_err()
  assert email.address("Name", "a@b.com\r\n").is_err()
  assert email.address("Name", "Other <a@b.com>").is_err()

  // Invariant: Address cannot be built around validation.
  assert email.Address.try_from(None, "a b", "example.com").is_err()
  assert email.Address.try_from(Some("x\ny"), "a", "example.com").is_err()

  let list = email.parse_address_list("a@example.com (comment), \"Doe, J.\" <j@example.com>, team: x@example.net, y@example.net;, =?UTF-8?B?5bGx55Sw?= <yamada@example.jp>").unwrap()
  assert list.len() == 5
  assert list[1].name == Some("Doe, J.")
  assert list[2].email() == "x@example.net"
  assert list[4].name == Some("山田")
  assert email.parse_address_list("ok@example.com, broken@").is_err()
  // A decoded name cannot reintroduce CR/LF.
  let crlf = email.parse_address_list("=?UTF-8?Q?a=0D=0ABcc:_x?= <a@example.com>").unwrap()
  assert !crlf[0].name.unwrap_or("").contains("\n")
}
"#,
    );
}

#[test]
fn headers_reject_crlf_injection_and_encode_non_ascii() {
    verify(
        r#"
import std.email

fn base() -> email.Message {
  let from = email.address("Sender", "from@example.com").unwrap()
  email.message(from, [email.address("", "to@example.com").unwrap()], "Hello").with_text("body")
}

fn main() {
  assert email.format_message(base()).is_ok()
  assert email.format_message(base().with_header("X-Tag", "v\r\nBcc: victim@example.com")).is_err()
  assert email.format_message(base().with_header("X-Tag", "v\nInjected: 1")).is_err()
  assert email.format_message(base().with_header("X-Tag", "v\u{0}")).is_err()
  assert email.format_message(base().with_header("X Bad", "v")).is_err()
  assert email.format_message(base().with_header("X-Bad:", "v")).is_err()
  assert email.format_message(base().with_header("", "v")).is_err()
  assert email.format_message(base().with_header("Bcc", "x@example.com")).is_err()
  assert email.format_message(base().with_header("content-type", "text/html")).is_err()
  assert email.format_message(base().with_header("Subject", "second")).is_err()
  assert email.format_message(base().with_date("Mon, 1 Jan 2024 00:00:00 +0000\r\nX: y")).is_err()
  assert email.format_message(base().with_message_id("<a@b>\r\nX: y")).is_err()
  assert email.format_message(base().with_message_id("no-brackets@example.com")).is_err()
  let from = email.address("", "from@example.com").unwrap()
  assert email.format_message(email.message(from, [from], "Sub\r\nBcc: x@y.z")).is_err()
  assert email.format_message(email.message(from, [], "none")).is_err()

  let raw = email.format_message(base().with_header("X-Note", "値 value").with_bcc([email.address("", "hidden@example.com").unwrap()])).unwrap()
  assert raw.contains("X-Note: =?UTF-8?B?")
  assert !raw.contains("hidden@example.com")
  assert !raw.contains("Bcc")
  // 7-bit output with CRLF only.
  for b in Bytes.utf8(raw).unwrap() { assert b < 128 }
  assert !raw.replace("\r\n", "").contains("\n")
  assert !raw.replace("\r\n", "").contains("\r")

  // A long ASCII header folds at spaces and unfolds to the same value.
  let long = "word ".repeat(40).trim()
  let folded = email.format_message(base().with_header("X-Long", long)).unwrap()
  for line in folded.split("\r\n") { assert line.byte_len() <= 78 }
  assert email.parse_message(folded).unwrap().header("x-long") == Some(long)
  // A single word longer than 998 characters cannot be folded.
  assert email.format_message(base().with_header("X-Huge", "x".repeat(1200))).is_err()
}
"#,
    );
}

#[test]
fn japanese_subjects_and_names_round_trip_through_rfc_2047() {
    verify(
        r#"
import std.email

fn main() {
  let subject = "【重要】日本語の件名：長い件名でもエンコード語が 75 文字以内に分割され、文字の途中で切れないことを確認します🎉"
  let from = email.address("山田 太郎", "taro@example.jp").unwrap()
  let to = email.address("佐藤 \"花子\"", "hanako@example.jp").unwrap()
  let raw = email.format_message(email.message(from, [to], subject).with_text("本文")).unwrap()
  for line in raw.split("\r\n") { assert line.byte_len() <= 998 }
  for word in raw.split(" ") {
    if word.starts_with("=?UTF-8?B?") { assert word.trim().len() <= 75 }
  }
  let p = email.parse_message(raw).unwrap()
  assert p.subject == Some(subject)
  assert p.from.unwrap().name == Some("山田 太郎")
  assert p.to[0].name == Some("佐藤 \"花子\"")
  assert p.to[0].email() == "hanako@example.jp"
  assert p.text == Some("本文")

  assert email.encode_header("plain ascii") == "plain ascii"
  assert email.decode_header(email.encode_header("café")) == "café"
  assert email.decode_header("=?ISO-8859-1?Q?Andr=E9?= Pirard") == "André Pirard"
  assert email.decode_header("=?UTF-8?Q?a?= =?UTF-8?Q?b?=") == "ab"
  assert email.decode_header("=?UTF-8?Q?a?= b") == "a b"
  assert email.decode_header("=?iso-2022-jp?B?GyRCRnxLXDhsGyhC?=") == "日本語"
  assert email.decode_header("=?shift_jis?B?k/qWe4zq?=") == "日本語"
  assert email.decode_header("=?UTF-8*ja?B?5pel5pys?=") == "日本"
  // Unknown charsets and malformed words stay literal.
  assert email.decode_header("=?x-unknown?B?QUJD?=") == "=?x-unknown?B?QUJD?="
  assert email.decode_header("=?UTF-8?B?not base64!?=") == "=?UTF-8?B?not base64!?="
  assert email.decode_header("=?UTF-8?Z?abc?=") == "=?UTF-8?Z?abc?="

  assert email.format_date(1797132105, 540) == Ok("Sun, 13 Dec 2026 12:21:45 +0900")
  assert email.format_date(-1, -330) == Ok("Wed, 31 Dec 1969 18:29:59 -0530")
  assert email.format_date(951782400, 0) == Ok("Tue, 29 Feb 2000 00:00:00 +0000")
  assert email.format_date(0, 1440).is_err()
  assert email.message_id("1234.abcd", "example.jp") == Ok("<1234.abcd@example.jp>")
  assert email.message_id("a b", "example.jp").is_err()
}
"#,
    );
}

#[test]
fn multipart_text_html_and_attachments_round_trip() {
    verify(
        r#"
import std.email

fn main() {
  let from = email.address("Sender", "from@example.com").unwrap()
  let to = email.address("", "to@example.com").unwrap()
  let mut binary: Array[Int] = []
  for i in 0..<1000 { binary = binary.push((i * 37 + 11) % 256) }
  let text = "こんにちは\n.leading dot\nFrom the start\ntrailing space \n" + "x".repeat(200) + "\n= equals\n"
  let html = "<p>Hello <b>世界</b></p>\n"
  let m = email.message(from, [to], "Report").with_cc([email.address("Copy", "cc@example.com").unwrap()]).with_reply_to([email.address("", "reply@example.com").unwrap()]).with_text(text).with_html(html).with_attachment(email.attachment("data.bin", "application/octet-stream", binary).unwrap()).with_attachment(email.attachment("報告書 2026.csv", "text/csv; charset=utf-8", Bytes.utf8("a,b\n1,2\n").unwrap()).unwrap()).with_date("Sun, 13 Dec 2026 12:00:00 +0900").with_message_id("<r1@example.com>")
  let raw = email.format_message(m).unwrap()
  for line in raw.split("\r\n") { assert line.byte_len() <= 998 }
  assert raw.contains("multipart/mixed")
  assert raw.contains("multipart/alternative")
  assert raw.contains("filename*=UTF-8''%E5%A0%B1%E5%91%8A%E6%9B%B8%202026.csv")

  let p = email.parse_message(raw).unwrap()
  assert p.text == Some(text)
  assert p.html == Some(html)
  assert p.parts.len() == 4
  assert p.attachments.len() == 2
  assert p.attachments[0].filename == Some("data.bin")
  assert p.attachments[0].content_type == "application/octet-stream"
  assert p.attachments[0].disposition == Some("attachment")
  assert p.attachments[0].data == binary
  assert p.attachments[1].filename == Some("報告書 2026.csv")
  assert p.attachments[1].text == Some("a,b\n1,2\n")
  assert p.cc[0].email() == "cc@example.com"
  assert p.header("reply-to") == Some("reply@example.com")
  assert p.date == Some("Sun, 13 Dec 2026 12:00:00 +0900")
  assert p.message_id == Some("<r1@example.com>")
  assert p.header("mime-version") == Some("1.0")
  assert m.recipients() == ["to@example.com", "cc@example.com"]

  // Long non-ASCII names use RFC 2231 continuations.
  let long_name = "とても長い日本語のファイル名".repeat(6) + ".txt"
  let m2 = email.message(from, [to], "x").with_attachment(email.attachment(long_name, "text/plain", [104, 105]).unwrap())
  let raw2 = email.format_message(m2).unwrap()
  assert raw2.contains("filename*0*=UTF-8''")
  assert raw2.contains("filename*1*=")
  let p2 = email.parse_message(raw2).unwrap()
  assert p2.attachments[0].filename == Some(long_name)
  assert p2.text.is_none()

  // HTML only and text only stay single-part.
  let html_only = email.format_message(email.message(from, [to], "h").with_html("<i>x</i>")).unwrap()
  assert !html_only.contains("multipart")
  assert email.parse_message(html_only).unwrap().html == Some("<i>x</i>")

  for bad in [email.attachment("", "text/plain", []), email.attachment("../etc/passwd", "text/plain", []),
              email.attachment("a\r\nb", "text/plain", []), email.attachment("a.txt", "multipart/mixed", []),
              email.attachment("a.txt", "not a type", []), email.attachment("a.txt", "message/rfc822", []),
              email.attachment("a.bin", "application/octet-stream", [256])] {
    assert bad.is_err()
  }
}
"#,
    );
}

#[test]
fn quoted_printable_and_base64_decode() {
    verify(
        r#"
import std.email

fn main() {
  assert email.decode_quoted_printable("caf=C3=A9 =\r\nau lait=3D1  \r\nline2") == Bytes.utf8("café au lait=1\r\nline2")
  assert email.decode_quoted_printable("lower=c3=a9") == Bytes.utf8("loweré")
  // An invalid escape is kept literally (RFC 2045 §6.7 note 1).
  assert email.decode_quoted_printable("a=ZZb=") == Bytes.utf8("a=ZZb")
  let encoded = email.quoted_printable("é".repeat(40) + " \n\t").unwrap()
  for line in encoded.split("\r\n") { assert line.len() <= 76 }
  assert email.decode_quoted_printable(encoded) == Bytes.utf8("é".repeat(40) + " \r\n\t")

  assert email.decode_base64("SGVs\r\nbG8s\r\nIHdv cmxk") == Bytes.utf8("Hello, world")
  assert email.decode_base64("SGk") == Ok([72, 105])
  assert email.decode_base64("S").is_err()
  assert email.decode_base64("!!!!").is_err()
  let mut data: Array[Int] = []
  for i in 0..<300 { data = data.push(i % 256) }
  let lines = email.base64_lines(data).unwrap()
  for line in lines.split("\r\n") { assert line.len() <= 76 }
  assert email.decode_base64(lines) == Ok(data)

  // Non-UTF-8 charsets in bodies.
  let sjis = "Subject: x\r\nContent-Type: text/plain; charset=Shift_JIS\r\nContent-Transfer-Encoding: base64\r\n\r\nk/qWe4zq\r\n"
  assert email.parse_message(sjis).unwrap().text == Some("日本語")
  let latin = "Subject: x\r\nContent-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nAndr=E9"
  assert email.parse_message(latin).unwrap().text == Some("André")
  let jis = "Subject: x\r\nContent-Type: text/plain; charset=ISO-2022-JP\r\n\r\n\u{1b}$BF|K\\8l\u{1b}(B ok"
  assert email.parse_message(jis).unwrap().text == Some("日本語 ok")
  let unknown = "Subject: x\r\nContent-Type: text/plain; charset=x-mystery\r\n\r\nabc"
  let parsed = email.parse_message(unknown).unwrap()
  assert parsed.text.is_none()
  assert parsed.parts[0].data == [97, 98, 99]
}
"#,
    );
}

/// Bytes.* conversions accept at most 16 MiB per call natively (1 MiB on
/// Wasm; 512 KiB natively before ADR 0221), so message-sized bodies are
/// converted in chunks that never split a character. The sizes below pass
/// several chunks and the old native limit.
#[test]
fn large_bodies_and_single_long_lines_are_converted_in_chunks() {
    verify(
        r#"
import std.email

fn repeat(block: Array[Int], times: Int) -> Array[Int] {
  let mut out: Array[Int] = []
  for i in 0..<times { out = out.concat(block) }
  out
}

fn wrap(charset: String, data: Array[Int]) -> String {
  "Subject: x\r\nContent-Type: text/plain; charset=" + charset + "\r\nContent-Transfer-Encoding: base64\r\n\r\n" + email.base64_lines(data).unwrap()
}

fn main() {
  // "日本語" in Shift_JIS, with no byte below 0x40 to split after. A leading
  // half-width katakana puts every pair at an odd offset.
  let nihongo = [147, 250, 150, 123, 140, 234]
  let sjis = [177].concat(repeat(nihongo, 12000))
  assert sjis.len() > 65536
  assert email.parse_message(wrap("Shift_JIS", sjis)).unwrap().text == Some("ｱ" + "日本語".repeat(12000))
  assert email.decode_charset(sjis, "cp932") == Some("ｱ" + "日本語".repeat(12000))

  // Past the old native per-call limit, with line breaks to split after.
  let lines = [177].concat(repeat(nihongo.concat(nihongo).concat([10]), 45000))
  assert lines.len() > 524288
  assert email.parse_message(wrap("shift_jis", lines)).unwrap().text == Some("ｱ" + "日本語日本語\n".repeat(45000))

  let latin = repeat([67, 97, 102, 233], 135000)
  assert latin.len() > 524288
  assert email.parse_message(wrap("iso-8859-1", latin)).unwrap().text == Some("Café".repeat(135000))
  assert email.decode_charset(repeat([128, 32], 40000), "windows-1252") == Some("€ ".repeat(40000))
  assert email.decode_charset(repeat([227, 129, 130], 200000), "utf-8") == Some("あ".repeat(200000))
  assert email.decode_charset(sjis.concat([129]), "shift_jis").is_none()

  // A single line longer than the limit, through quoted-printable both ways.
  let from = email.address("", "from@example.com").unwrap()
  let to = email.address("", "to@example.com").unwrap()
  // Its quoted-printable form (three bytes per input byte) passes the limit.
  let html = "<p>" + "あ".repeat(60000) + "</p>"
  assert email.quoted_printable(html).unwrap().byte_len() > 524288
  let raw = email.format_message(email.message(from, [to], "big").with_html(html)).unwrap()
  assert email.parse_message(raw).unwrap().html == Some(html)
  let plain = "x".repeat(530000)
  assert email.decode_quoted_printable(email.quoted_printable(plain).unwrap()) == Ok(repeat([120], 530000))

  // One base64 line longer than the limit.
  let blob = repeat([0, 255, 128], 200000)
  assert email.decode_base64(email.base64_lines(blob).unwrap().replace("\r\n", "")) == Ok(blob)

  // An identity-encoded single line past the limit.
  let long = "Subject: x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n" + "é".repeat(300000)
  assert email.parse_message(long).unwrap().text == Some("é".repeat(300000))
}
"#,
    );
}

/// Folding never emits a whitespace-only continuation line.
#[test]
fn folding_never_emits_a_blank_continuation_line() {
    verify(
        r#"
import std.email

fn main() {
  let from = email.address("", "from@example.com").unwrap()
  let to = email.address("", "to@example.com").unwrap()
  for subject in ["a".repeat(75) + " ", "a".repeat(75) + "  ", "a".repeat(70) + " " + "b".repeat(10) + "   ",
                  "word ".repeat(40), "a".repeat(80) + "  b"] {
    let raw = email.format_message(email.message(from, [to], subject)).unwrap()
    let head = raw.split("\r\n\r\n")[0]
    for line in head.split("\r\n") { assert !line.trim().is_empty() }
    assert email.parse_message(raw).unwrap().subject.is_some()
  }
}
"#,
    );
}

#[test]
fn received_messages_unfold_headers_and_walk_nested_multiparts() {
    verify(
        r#"
import std.email

fn main() {
  let raw = "From: =?UTF-8?B?6Yi05pyo?= <suzuki@example.jp>\r\nTo: a@example.com,\r\n\tb@example.com\r\nSubject: =?UTF-8?Q?Re:_=E4=BC=9A=E8=AD=B0?=\r\n =?UTF-8?Q?_=E3=81=AE=E4=BB=B6?=\r\nX-Folded: one\r\n two\r\nContent-Type: multipart/mixed; boundary=\"outer\"\r\n\r\npreamble\r\n--outer\r\nContent-Type: multipart/related; boundary=inner\r\n\r\n--inner\r\nContent-Type: multipart/alternative; boundary=alt\r\n\r\n--alt\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nplain\r\n--alt\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<b>html</b>\r\n--alt--\r\n--inner\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: inline; filename=\"logo.png\"\r\n\r\niVBORw0KGgo=\r\n--inner--\r\n--outer\r\nContent-Type: application/pdf; name=\"=?UTF-8?B?6KaL56mN?=.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--outer--\r\nepilogue\r\n"
  let p = email.parse_message(raw).unwrap()
  assert p.from.unwrap().name == Some("鈴木")
  assert p.to.len() == 2
  assert p.subject == Some("Re: 会議 の件")
  assert p.header("x-folded") == Some("one two")
  assert p.headers.len() == 5
  assert p.text == Some("plain")
  assert p.html == Some("<b>html</b>")
  assert p.parts.len() == 4
  assert p.attachments.len() == 2
  assert p.attachments[0].content_id == Some("<logo@x>")
  assert p.attachments[0].disposition == Some("inline")
  assert p.attachments[0].data == [137, 80, 78, 71, 13, 10, 26, 10]
  assert p.attachments[1].filename == Some("見積.pdf")

  // Bare LF line endings and a missing closing delimiter are tolerated.
  let lf = "Subject: lf\nContent-Type: multipart/alternative; boundary=b\n\n--b\nContent-Type: text/plain\n\nhi\n--b\nContent-Type: text/html\n\n<p>x</p>\n"
  let q = email.parse_message(lf).unwrap()
  assert q.text == Some("hi")
  assert q.html == Some("<p>x</p>\n")
  // Without Content-Type the body is US-ASCII text/plain.
  assert email.parse_message("Subject: s\r\n\r\nline1\r\nline2").unwrap().text == Some("line1\nline2")
  // A received header can contain anything decodable; header() never returns CR/LF.
  let sneaky = email.parse_message("Subject: =?UTF-8?Q?a=0D=0AX-Evil:_1?=\r\n\r\n").unwrap()
  assert !sneaky.subject.unwrap_or("").contains("\n")
}
"#,
    );
}

#[test]
fn malformed_and_oversized_messages_are_rejected_within_budgets() {
    verify(
        r#"
import std.email

fn nested(depth: Int) -> String {
  let mut head: Array[String] = []
  let mut tail: Array[String] = []
  for i in 0..<depth {
    let b = "b" + i.to_string()
    head = head.push("Content-Type: multipart/mixed; boundary=" + b + "\r\n\r\n--" + b + "\r\n")
    tail = tail.push("\r\n--" + b + "--")
  }
  "Subject: deep\r\n" + head.join("") + "Content-Type: text/plain\r\n\r\nleaf" + tail.reverse().join("")
}

fn main() {
  let ok = email.parse_message(nested(7)).unwrap()
  assert ok.text == Some("leaf")
  assert email.parse_message(nested(9)).err().unwrap_or("").contains("nesting")
  let opts = email.parse_options()
  assert email.parse_message_with(nested(3), email.ParseOptions { max_bytes: opts.max_bytes, max_depth: 2, max_parts: 64, max_headers: 512 }).is_err()

  let mut many: Array[String] = ["Subject: many\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n"]
  for i in 0..<70 { many = many.push("--m\r\nContent-Type: text/plain\r\n\r\n" + i.to_string() + "\r\n") }
  many = many.push("--m--\r\n")
  assert email.parse_message(many.join("")).err().unwrap_or("").contains("too many MIME parts")

  let mut headers: Array[String] = []
  for i in 0..<600 { headers = headers.push("X-H" + i.to_string() + ": v") }
  assert email.parse_message(headers.join("\r\n") + "\r\n\r\nbody").err().unwrap_or("").contains("too many header fields")

  let big = "Subject: big\r\n\r\n" + "x".repeat(200)
  assert email.parse_message_with(big, email.ParseOptions { max_bytes: 100, max_depth: 8, max_parts: 64, max_headers: 512 }).err().unwrap_or("").contains("exceeds")
  assert email.parse_message_with(big, email.ParseOptions { max_bytes: 0, max_depth: 8, max_parts: 64, max_headers: 512 }).is_err()
  assert email.parse_message_with(big, email.ParseOptions { max_bytes: 20000000, max_depth: 8, max_parts: 64, max_headers: 512 }).is_err()

  for bad in ["", "no header line\r\n\r\nbody", " continuation first\r\n\r\n", "Bad Name: x\r\n\r\n",
              "Subject: s\r\nContent-Type: multipart/mixed\r\n\r\n--x\r\n",
              "Subject: s\r\nContent-Type: multipart/mixed; boundary=z\r\n\r\nno parts at all\r\n",
              "Subject: s\r\nContent-Transfer-Encoding: base64\r\n\r\n@@@@\r\n",
              "Subject: s\r\nContent-Type: multipart/mixed; boundary=\"" + "q".repeat(71) + "\"\r\n\r\n"] {
    assert email.parse_message(bad).is_err()
  }
  assert email.parse_message("X: " + "y".repeat(300000) + "\r\n\r\n").err().unwrap_or("").contains("256 KiB")
}
"#,
    );
}

// ------------------------------------------------------------ SMTP mock server

#[derive(Clone, Copy, Default)]
struct Mock {
    implicit_tls: bool,
    starttls: bool,
    auth_ok: bool,
    /// Echo the decoded credentials in the rejection, like a careless server.
    echo_auth: bool,
    reject_rcpt: bool,
    /// Push plaintext bytes right after the STARTTLS reply.
    inject_after_starttls: bool,
    /// Accept DATA with a reply echoing credentials, an escape sequence and
    /// non-ASCII text.
    hostile_data_reply: bool,
}

type Log = Arc<Mutex<Vec<String>>>;

fn tls_config(
    cert: &rcgen::CertifiedKey<rcgen::KeyPair>,
) -> Arc<tokio_rustls::rustls::ServerConfig> {
    use tokio_rustls::rustls::{self, pki_types::PrivatePkcs8KeyDer};
    Arc::new(
        rustls::ServerConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap(),
    )
}

enum Next {
    Done,
    Upgrade,
}

fn b64(s: &str) -> String {
    use base64::prelude::*;
    String::from_utf8(BASE64_STANDARD.decode(s.trim()).unwrap_or_default()).unwrap_or_default()
}

fn talk<S: Read + Write>(io: &mut BufReader<S>, mock: Mock, secure: bool, log: &Log) -> Next {
    let mut line = String::new();
    let send = |io: &mut BufReader<S>, text: &str| {
        // The client may already have closed the connection.
        let _ = io.get_mut().write_all(text.as_bytes());
        let _ = io.get_mut().flush();
    };
    let read = |io: &mut BufReader<S>, line: &mut String| -> bool {
        line.clear();
        io.read_line(line).map(|n| n > 0).unwrap_or(false)
    };
    while read(io, &mut line) {
        let cmd = line.trim_end().to_owned();
        log.lock().unwrap().push(cmd.clone());
        let upper = cmd.to_ascii_uppercase();
        if upper.starts_with("EHLO") {
            let tls = if mock.starttls && !secure {
                "250-STARTTLS\r\n"
            } else {
                ""
            };
            send(
                io,
                &format!(
                    "250-mock.test\r\n{tls}250-AUTH PLAIN LOGIN\r\n250-8BITMIME\r\n250 SIZE 1000000\r\n"
                ),
            );
        } else if upper == "STARTTLS" {
            let extra = if mock.inject_after_starttls {
                "250 injected\r\n"
            } else {
                ""
            };
            send(io, &format!("220 ready\r\n{extra}"));
            return Next::Upgrade;
        } else if let Some(token) = cmd.strip_prefix("AUTH PLAIN ") {
            let decoded = b64(token).replace('\0', "|");
            log.lock().unwrap().push(format!("PLAIN:{decoded}"));
            if mock.auth_ok {
                send(io, "235 ok\r\n");
            } else if mock.echo_auth {
                send(
                    io,
                    &format!("535 5.7.8 bad credentials {decoded} {token}\r\n"),
                );
            } else {
                send(io, "535 5.7.8 bad credentials\r\n");
            }
        } else if upper == "AUTH LOGIN" {
            send(io, "334 VXNlcm5hbWU6\r\n");
            read(io, &mut line);
            let user = b64(&line);
            send(io, "334 UGFzc3dvcmQ6\r\n");
            read(io, &mut line);
            let pass = b64(&line);
            log.lock().unwrap().push(format!("LOGIN:{user}|{pass}"));
            if mock.auth_ok {
                send(io, "235 ok\r\n");
            } else {
                send(io, &format!("535 no {user} {pass}\r\n"));
            }
        } else if upper.starts_with("MAIL FROM:") {
            send(io, "250 ok\r\n");
        } else if upper.starts_with("RCPT TO:") {
            if mock.reject_rcpt && cmd.contains("blocked") {
                send(io, "550 5.1.1 mailbox \u{7}unavailable\r\n");
            } else {
                send(io, "250 ok\r\n");
            }
        } else if upper == "DATA" {
            send(io, "354 go\r\n");
            let mut data = Vec::new();
            while read(io, &mut line) {
                if line == ".\r\n" {
                    break;
                }
                data.push(line.clone());
            }
            log.lock().unwrap().push(format!("DATA:{}", data.concat()));
            if mock.hostile_data_reply {
                use base64::prelude::*;
                let token = BASE64_STANDARD.encode(SECRET);
                let tail = "é".repeat(300);
                send(
                    io,
                    &format!(
                        "250 2.0.0 queued \u{1b}[31m {SECRET} {token} user@example.com 日本 {tail}\r\n"
                    ),
                );
            } else {
                send(io, "250 2.0.0 Ok: queued as MOCK1\r\n");
            }
        } else if upper == "QUIT" {
            send(io, "221 bye\r\n");
            return Next::Done;
        } else {
            send(io, "502 unknown\r\n");
        }
    }
    Next::Done
}

fn serve(
    listener: TcpListener,
    mock: Mock,
    tls: Arc<tokio_rustls::rustls::ServerConfig>,
    log: Log,
) {
    use tokio_rustls::rustls::{ServerConnection, StreamOwned};
    let Ok((socket, _)) = listener.accept() else {
        return;
    };
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    if mock.implicit_tls {
        let mut io = BufReader::new(StreamOwned::new(
            ServerConnection::new(tls).unwrap(),
            socket,
        ));
        let _ = io.get_mut().write_all(b"220 mock ESMTP\r\n");
        talk(&mut io, mock, true, &log);
        return;
    }
    let mut io = BufReader::new(socket);
    let _ = io.get_mut().write_all(b"220 mock ESMTP\r\n");
    if let Next::Upgrade = talk(&mut io, mock, false, &log) {
        let socket = io.into_inner();
        let mut io = BufReader::new(StreamOwned::new(
            ServerConnection::new(tls).unwrap(),
            socket,
        ));
        talk(&mut io, mock, true, &log);
    }
}

fn start(mock: Mock) -> (SocketAddr, Log, thread::JoinHandle<()>, Vec<u8>) {
    let cert = rcgen::generate_simple_self_signed(vec!["mail.test".into()]).unwrap();
    let config = tls_config(&cert);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Log = Arc::default();
    let worker = {
        let log = log.clone();
        thread::spawn(move || serve(listener, mock, config, log))
    };
    (addr, log, worker, cert.cert.der().to_vec())
}

const SEND: &str = r#"
import std.email
async fn main() effects { Console, Async, Network } {
  let from = email.address("差出人", "sender@example.com").unwrap()
  let m = email.message(from, [email.address("", "to@example.com").unwrap()], "テスト").with_cc([email.address("", "cc@example.com").unwrap()]).with_bcc([email.address("", "hidden@example.com").unwrap()]).with_text(".leading dot\n..two dots\nend")
  println(await email.send(email.smtp_server("mail.test", "ADDR"), m))
}
"#;

fn send(addr: SocketAddr, grants: Value) -> String {
    run_with(&SEND.replace("ADDR", &addr.to_string()), grants)
}

const USER: &str = "SHIKI_TEST_SMTP_USER";
const PASS: &str = "SHIKI_TEST_SMTP_PASSWORD";
const SECRET: &str = "s3cr3t-Pa55";

#[test]
fn smtp_plaintext_loopback_sends_with_dot_stuffing_and_hides_bcc() {
    let (addr, log, worker, _) = start(Mock::default());
    let grant = json!({"network":[addr],"smtp":[{"address":addr,"name":"mail.test","security":"none","ehlo":"client.test"}]});
    assert_eq!(send(addr, grant), "Ok(\"250 2.0.0 Ok: queued as MOCK1\")\n");
    worker.join().unwrap();
    let log = log.lock().unwrap();
    assert_eq!(log[0], "EHLO client.test");
    assert_eq!(log[1], "MAIL FROM:<sender@example.com>");
    assert_eq!(
        &log[2..5],
        [
            "RCPT TO:<to@example.com>",
            "RCPT TO:<cc@example.com>",
            "RCPT TO:<hidden@example.com>"
        ]
    );
    assert_eq!(log[5], "DATA");
    let data = &log[6];
    assert!(data.starts_with("DATA:From: =?UTF-8?B?"), "{data}");
    assert!(
        data.contains("\r\n..leading dot\r\n...two dots\r\nend\r\n"),
        "{data}"
    );
    assert!(!data.contains("hidden@example.com"));
    assert!(!data.to_ascii_lowercase().contains("bcc"));
    assert_eq!(log[7], "QUIT");
}

#[test]
fn smtp_policy_denies_unlisted_servers_and_senders() {
    let addr: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let grant = |name: &str, extra: Value| {
        let mut g = json!({"address":addr,"name":name,"security":"none"});
        g.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        g
    };
    let denied = "Err(\"permission denied: Smtp.send\")\n";
    assert_eq!(send(addr, json!({})), denied);
    assert_eq!(send(addr, json!({"network":[addr]})), denied);
    assert_eq!(
        send(addr, json!({"smtp":[grant("mail.test", json!({}))]})),
        denied
    );
    assert_eq!(
        send(
            addr,
            json!({"network":[addr],"smtp":[grant("other.test", json!({}))]})
        ),
        denied
    );
    assert_eq!(
        send(
            addr,
            json!({"network":[addr],"smtp":[grant("mail.test", json!({"senders":["noreply@example.com"]}))]})
        ),
        "Err(\"permission denied: SMTP sender\")\n"
    );
    // Unencrypted SMTP never leaves the machine.
    let remote: SocketAddr = "192.0.2.1:25".parse().unwrap();
    assert_eq!(
        send(
            remote,
            json!({"network":[remote],"smtp":[{"address":remote,"name":"mail.test","security":"none"}]})
        ),
        "Err(\"unencrypted SMTP requires a loopback address\")\n"
    );
    // Unknown fields and unknown security modes are configuration errors.
    for bad in [
        json!({"smtp":[{"address":addr,"name":"mail.test","security":"none","password":"x"}]}),
        json!({"smtp":[{"address":addr,"name":"mail.test","security":"ssl"}]}),
        json!({"smtp":[{"address":addr,"name":"mail.test"}]}),
    ] {
        assert!(serde_json::from_value::<Policy>(bad).is_err());
    }
    // Raw envelopes are checked by the host too.
    let raw = r#"import std.email
async fn main() effects { Console, Async, Network } {
  let s = email.smtp_server("mail.test", "ADDR")
  println(await email.send_raw(s, "a@example.com", ["b@example.com>\r\nRSET"], "Subject: x\r\n\r\nbody"))
  println(await email.send_raw(s, "a@example.com\r\nRSET", ["b@example.com"], "Subject: x\r\n\r\nbody"))
  println(await email.send_raw(s, "a@example.com", [], "Subject: x\r\n\r\nbody"))
  println(await email.send_raw(s, "a@example.com", ["b@example.com"], "bare\rCR"))
}"#
    .replace("ADDR", &addr.to_string());
    assert_eq!(
        run_with(
            &raw,
            json!({"network":[addr],"smtp":[grant("mail.test", json!({}))]})
        ),
        "Err(\"invalid SMTP envelope address\")\nErr(\"invalid SMTP envelope address\")\nErr(\"expected 1..100 SMTP recipients\")\nErr(\"SMTP message contains a bare CR\")\n"
    );
}

#[test]
fn smtp_reports_rejections_without_control_characters() {
    let (addr, _log, worker, _) = start(Mock {
        reject_rcpt: true,
        ..Mock::default()
    });
    let src = r#"import std.email
async fn main() effects { Console, Async, Network } {
  println(await email.send_raw(email.smtp_server("mail.test", "ADDR"), "a@example.com", ["blocked@example.com"], "Subject: x\r\n\r\nbody"))
}"#
    .replace("ADDR", &addr.to_string());
    let out = run_with(
        &src,
        json!({"network":[addr],"smtp":[{"address":addr,"name":"mail.test","security":"none"}]}),
    );
    assert_eq!(
        out,
        "Err(\"SMTP RCPT TO rejected: 550 5.1.1 mailbox ?unavailable\")\n"
    );
    drop(worker);
}

/// Credentials live in the environment named by the policy. Run in a child
/// process so the threaded test runner's environment never changes.
#[test]
fn smtp_tls_auth_and_secret_redaction() {
    if std::env::var(PASS).as_deref() != Ok(SECRET) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "smtp_tls_auth_and_secret_redaction",
                "--nocapture",
            ])
            .env(USER, "user@example.com")
            .env(PASS, SECRET)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let grant = |addr: SocketAddr, ca: &[u8], security: &str, extra: Value| {
        let mut g = json!({"address":addr,"name":"mail.test","security":security,"ca_der":ca,
                           "username_env":USER,"password_env":PASS});
        g.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"network":[addr],"smtp":[g]})
    };

    // STARTTLS + AUTH PLAIN.
    let (addr, log, worker, ca) = start(Mock {
        starttls: true,
        auth_ok: true,
        ..Mock::default()
    });
    assert_eq!(
        send(addr, grant(addr, &ca, "starttls", json!({}))),
        "Ok(\"250 2.0.0 Ok: queued as MOCK1\")\n"
    );
    worker.join().unwrap();
    let log = log.lock().unwrap().clone();
    assert_eq!(&log[..3], ["EHLO localhost", "STARTTLS", "EHLO localhost"]);
    assert_eq!(
        log[3],
        format!("AUTH PLAIN {}", {
            use base64::prelude::*;
            BASE64_STANDARD.encode(format!("\0user@example.com\0{SECRET}"))
        })
    );
    assert_eq!(log[4], format!("PLAIN:|user@example.com|{SECRET}"));
    assert!(log.iter().any(|l| l.starts_with("DATA:")));

    // Implicit TLS + AUTH LOGIN.
    let (addr, log, worker, ca) = start(Mock {
        implicit_tls: true,
        auth_ok: true,
        ..Mock::default()
    });
    assert_eq!(
        send(addr, grant(addr, &ca, "tls", json!({"auth":"login"}))),
        "Ok(\"250 2.0.0 Ok: queued as MOCK1\")\n"
    );
    worker.join().unwrap();
    assert!(
        log.lock()
            .unwrap()
            .contains(&format!("LOGIN:user@example.com|{SECRET}"))
    );

    // The success reply is redacted, stripped of controls and bounded on a
    // character boundary, like a failure.
    let (addr, _log, worker, ca) = start(Mock {
        implicit_tls: true,
        auth_ok: true,
        hostile_data_reply: true,
        ..Mock::default()
    });
    let out = send(addr, grant(addr, &ca, "tls", json!({})));
    let head = "250 2.0.0 queued ?[31m [redacted] [redacted] [redacted] ?? ";
    let expected: String = head
        .chars()
        .chain(std::iter::repeat_n('?', 300))
        .take(200)
        .collect();
    assert_eq!(out, format!("Ok(\"{expected}…\")\n"));
    assert!(!out.contains(SECRET) && !out.contains('\u{1b}') && !out.contains('é'));
    worker.join().unwrap();

    // A failed AUTH never echoes the server text or a credential.
    for (mock, auth) in [
        (
            Mock {
                implicit_tls: true,
                echo_auth: true,
                ..Mock::default()
            },
            "plain",
        ),
        (
            Mock {
                implicit_tls: true,
                ..Mock::default()
            },
            "login",
        ),
    ] {
        let (addr, log, worker, ca) = start(mock);
        let out = send(addr, grant(addr, &ca, "tls", json!({"auth":auth})));
        assert_eq!(out, "Err(\"SMTP authentication failed (535)\")\n");
        assert!(!out.contains(SECRET) && !out.contains("user@example.com"));
        worker.join().unwrap();
        assert!(!log.lock().unwrap().iter().any(|l| l.starts_with("MAIL")));
    }

    // STARTTLS is mandatory: no plaintext fallback, no credentials sent.
    let (addr, log, worker, ca) = start(Mock::default());
    assert_eq!(
        send(addr, grant(addr, &ca, "starttls", json!({}))),
        "Err(\"SMTP server does not offer STARTTLS\")\n"
    );
    drop(worker);
    assert!(!log.lock().unwrap().iter().any(|l| l.starts_with("AUTH")));

    // Plaintext injected after the STARTTLS reply is rejected.
    let (addr, log, worker, ca) = start(Mock {
        starttls: true,
        inject_after_starttls: true,
        ..Mock::default()
    });
    assert_eq!(
        send(addr, grant(addr, &ca, "starttls", json!({}))),
        "Err(\"unexpected SMTP data after STARTTLS\")\n"
    );
    drop(worker);
    assert!(!log.lock().unwrap().iter().any(|l| l.starts_with("AUTH")));

    // The certificate must match the granted name and trust anchor.
    let (addr, log, worker, _) = start(Mock {
        implicit_tls: true,
        auth_ok: true,
        ..Mock::default()
    });
    let other = rcgen::generate_simple_self_signed(vec!["mail.test".into()]).unwrap();
    let out = send(addr, grant(addr, other.cert.der(), "tls", json!({})));
    assert!(out.starts_with("Err(") && !out.contains(SECRET), "{out}");
    drop(worker);
    assert!(log.lock().unwrap().is_empty());

    // A missing credential variable is reported by name of the problem only.
    let (addr, _log, worker, ca) = start(Mock {
        implicit_tls: true,
        ..Mock::default()
    });
    let mut rules = grant(addr, &ca, "tls", json!({}));
    rules["smtp"][0]["password_env"] = json!("SHIKI_TEST_SMTP_UNSET_VARIABLE");
    assert_eq!(send(addr, rules), "Err(\"missing SMTP credential\")\n");
    drop(worker);
    // One credential variable without the other is a configuration error.
    let mut rules = grant(addr, &ca, "tls", json!({}));
    rules["smtp"][0]
        .as_object_mut()
        .unwrap()
        .remove("username_env");
    assert_eq!(
        send(addr, rules),
        "Err(\"invalid SMTP credential configuration\")\n"
    );
}

#[test]
fn smtp_times_out_on_a_silent_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_millis(1500));
        drop(socket);
    });
    let out = send(
        addr,
        json!({"network":[addr],"timeout_ms":300,"smtp":[{"address":addr,"name":"mail.test","security":"none"}]}),
    );
    assert_eq!(out, "Err(\"timeout or cancellation\")\n");
    worker.join().unwrap();
    let _ = TcpStream::connect(addr);
}

#[test]
fn smtp_preserves_success_when_quit_hangs_past_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut line = String::new();
        socket.write_all(b"220 mail.test ESMTP\r\n").unwrap();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if line.starts_with("EHLO ") {
                socket.write_all(b"250 mail.test\r\n").unwrap();
            } else if line.starts_with("MAIL ") || line.starts_with("RCPT ") {
                socket.write_all(b"250 ok\r\n").unwrap();
            } else if line.starts_with("DATA") {
                socket.write_all(b"354 go\r\n").unwrap();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == ".\r\n" {
                        break;
                    }
                }
                socket.write_all(b"250 accepted\r\n").unwrap();
            } else if line.starts_with("QUIT") {
                // Keep the connection open past the client's timeout without replying.
                thread::sleep(Duration::from_millis(800));
                break;
            }
        }
    });
    let out = send(
        addr,
        json!({"network":[addr],"timeout_ms":300,"smtp":[{"address":addr,"name":"mail.test","security":"none"}]}),
    );
    assert_eq!(out, "Ok(\"250 accepted\")\n");
    worker.join().unwrap();
}

#[test]
fn base64_decode_accepts_padded_intermediate_lines() {
    verify(
        r#"
import std.email

fn main() {
  assert email.decode_base64("QQ==\nQg==") == Ok([65, 66])
  assert email.decode_base64("QQ==\r\nQg==\r\nQw==") == Ok([65, 66, 67])
}
"#,
    );
}
