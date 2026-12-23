---
title: メールを組み立てて送信する
description: 日本語の件名や添付ファイルを含むメールを組み立て、受信したメッセージを解析し、ポリシーで許可した SMTP サーバーから送信します。
---

`std.email` は RFC 5322 のメッセージを純粋な関数で組み立て・解析します。送信だけがホスト操作で、`Network` エフェクトとポリシーの `smtp` 許可が必要です。設計の詳細は [ADR 0076](https://github.com/ks250206/shiki-lang/blob/main/specification/0076-email.md) にあります。

## アドレスを検証する

`validate_address` は `local@domain` と `表示名 <local@domain>` を受け付け、`Address` を返します。CR・LF・NUL などの制御文字は、ヘッダーや SMTP コマンドの注入を防ぐため常に拒否します。

```shiki
import std.email

fn main() effects { Console } {
  println(email.is_valid_address("山田 太郎 <taro@example.jp>"))
  println(email.is_valid_address("user@example..com"))
  println(email.validate_address("info@example.com\r\nBcc: victim@example.net"))
  match email.validate_address("\"Doe, John\" <j.doe@example.com>") {
    Ok(a) => println(a.name.unwrap_or("") + " / " + a.email()),
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
true
false
Err("address contains a control character (CR, LF or NUL are not allowed)")
Doe, John / j.doe@example.com
```

- 表示名には日本語を使えます。`,` や `<` などの記号を含む表示名は `"Doe, John"` のように引用符で囲みます。
- local part は ASCII のみです（SMTPUTF8 には未対応）。国際化ドメインは `xn--` で始まる A ラベルに変換してから渡します。
- `email.address(name, addr)` は表示名と addr-spec を別々に受け取ります。`a.email()` は封筒用の `local@domain`、`a.to_string()` は表示用の文字列です。

## メッセージを組み立てる

`email.message(from, to, subject)` に本文と添付を加え、`format_message` で送信できる文字列にします。日付と Message-ID は呼び出し側が与えます。

```shiki
import std.email

fn build() -> Result[String, String] {
  let from = email.address("山田 太郎", "taro@example.jp")?
  let to = email.address("", "team@example.com")?
  let csv = email.attachment("集計.csv", "text/csv; charset=utf-8", Bytes.utf8("日付,件数\n12/13,42\n")?)?
  let m = email.message(from, [to], "週次レポート").with_text("今週の集計を添付します。\n").with_html("<p>今週の集計を添付します。</p>").with_attachment(csv).with_date(email.format_date(1797132105, 540)?).with_message_id(email.message_id("report-2026-50", "example.jp")?)
  email.format_message(m)
}

fn main() effects { Console } {
  match build() {
    Ok(raw) => {
      for line in raw.split("\r\n").slice(0, 8).unwrap_or([]) { println(line) }
      println(raw.byte_len() > 0)
    }
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
Date: Sun, 13 Dec 2026 12:21:45 +0900
From: =?UTF-8?B?5bGx55SwIOWkqumDjg==?= <taro@example.jp>
To: team@example.com
Subject: =?UTF-8?B?6YCx5qyh44Os44Od44O844OI?=
Message-ID: <report-2026-50@example.jp>
MIME-Version: 1.0
Content-Type: multipart/mixed;
 boundary="=_shiki_mixed"
true
```

- 非 ASCII のヘッダーは RFC 2047 の encoded-word（`=?UTF-8?B?…?=`）になり、長い件名は文字の途中で切らずに複数の語に分けます。
- テキストと HTML を両方指定すると `multipart/alternative`、添付があると `multipart/mixed` になります。本文は quoted-printable、添付は 76 文字ごとに改行した base64 です。日本語のファイル名は RFC 2231 の `filename*` で送ります。
- 出力は CRLF 改行の 7 ビット ASCII で、10 MiB までです。`with_bcc` の宛先はヘッダーに書かれず、送信時の封筒にだけ使われます。
- `with_header(name, value)` の名前や値に改行を含めると `format_message` が `Err` を返します。From・Subject・`Content-*` などは `Message` のフィールドで指定します。

## 受信したメッセージを解析する

`parse_message` は折り返されたヘッダーを展開し、encoded-word、quoted-printable、base64 を復号して、入れ子の multipart から本文と添付を取り出します。

```shiki
import std.email

fn main() effects { Console } {
  let raw = "From: =?UTF-8?B?6Yi05pyo?= <suzuki@example.jp>\r\nTo: a@example.com,\r\n b@example.com\r\nSubject: =?ISO-2022-JP?B?GyRCMnE1RBsoQg==?=\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n=E8=B3=87=E6=96=99=E3=82=92=E9=80=81=E3=82=8A=E3=81=BE=E3=81=99=E3=80=82\r\n--b1\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename*=UTF-8''%E8%B3%87%E6%96%99.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--b1--\r\n"
  match email.parse_message(raw) {
    Ok(p) => {
      println(p.from.map(fn(a: email.Address) { a.to_string() }))
      println(p.to.len())
      println(p.subject)
      println(p.text)
      for a in p.attachments { println((a.filename, a.content_type, a.data.len())) }
    }
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
Some("鈴木 <suzuki@example.jp>")
2
Some("会議")
Some("資料を送ります。")
(Some("資料.pdf"), "application/pdf", 5)
```

- 文字コードは UTF-8、US-ASCII、ISO-8859-1、Windows-1252、Shift_JIS と ISO-2022-JP に対応します。未対応の文字コードの部分は `text` が `None` になり、`data` に復号前のバイト列が残ります。
- 既定では 4 MiB、入れ子 8 段、末端の部分 64 個、1 実体あたり 512 フィールドを超えると `Err` になります。`email.parse_message_with(raw, email.ParseOptions { max_bytes: …, max_depth: …, max_parts: …, max_headers: … })` で変更できます。
- `p.header(name)` は復号したヘッダーの値を返し、改行などの制御文字は空白に置き換えます。添付の `filename` は送信者が決めた値なので、パスとして使う前に検査してください。

## SMTP で送信する

`email.send(server, message)` はメッセージを組み立てて送信し、サーバーの最後の応答行を返します。許可がなければ接続せずに `Err` になります。

```shiki
import std.email

async fn notify() -> Result[String, String] effects { Async, Network } {
  let from = email.address("監視システム", "alerts@example.com")?
  let to = email.address("", "oncall@example.com")?
  let m = email.message(from, [to], "ディスク使用率が 90% を超えました").with_text("host-a: 91%\n")
  await email.send(email.smtp_server("smtp.example.com", "192.0.2.25:587"), m)
}

async fn main() effects { Async, Network, Console } {
  println(await notify())
}
```

```text title="実行結果"
Err("permission denied: Smtp.send")
```

ポリシーで接続先、暗号化の方式と資格情報の環境変数を指定します。プログラムはパスワードを受け取りません。

```json title="mail-policy.json"
{
  "network": ["192.0.2.25:587"],
  "smtp": [{
    "address": "192.0.2.25:587",
    "name": "smtp.example.com",
    "security": "starttls",
    "username_env": "SMTP_USER",
    "password_env": "SMTP_PASSWORD",
    "senders": ["alerts@example.com"]
  }]
}
```

```sh
SMTP_USER=alerts@example.com SMTP_PASSWORD=... shiki run notify.shiki --policy mail-policy.json
```

| 項目 | 意味 |
| --- | --- |
| `address`、`name` | 接続する数値アドレスと、証明書と照合する名前。`email.smtp_server(name, address)` と完全に一致する必要があります。`address` は `network` にも含めます |
| `security` | `"tls"`（465 番などの暗黙の TLS）、`"starttls"`（587 番）、`"none"`（ループバックのアドレスのみ） |
| `ca_der` | 独自 CA の DER 形式の証明書。省略すると公開のルート証明書を使います |
| `username_env`、`password_env` | 資格情報を読む環境変数。両方を指定すると AUTH PLAIN（なければ LOGIN）で認証します。`auth` に `"plain"` か `"login"` を指定することもできます |
| `ehlo` | EHLO で名乗る名前。既定値は `localhost` です |
| `senders` | 指定すると、封筒の差出人をこの一覧に限ります |

- `starttls` でサーバーが STARTTLS を示さない場合は失敗し、平文には戻りません。
- 認証に失敗したときは `Err(SMTP authentication failed (535))` のように応答コードだけを返し、サーバーの文言や資格情報を含めません。
- 操作全体にポリシーの `timeout_ms`（既定 10 秒）が適用されます。
- 送信は CLI のインタプリタと、`--target native --pipeline core` の[単体の実行ファイル](../build/)で使えます。Wasm・JavaScript の出力では `SHK-B001` になり、Playground でも使えません。組み立てと解析の関数はすべての実行環境で同じ結果を返します。
- 組み立て済みの文字列を送るときは `email.send_raw(server, from, recipients, data)` を使います。ホストも封筒のアドレスと本文の改行を検査し、行頭の `.` を二重にします。
