# 0076 — std.email：メールの組み立て・解析と許可された SMTP 送信

採用。メッセージの組み立て、解析、アドレスの検証は純粋な Shiki の関数（`std.email`）で行い、どの実行環境でも同じ結果を返す。送信だけをホスト操作 `Smtp.send` に分け、`Network` エフェクトとポリシーの `smtp` 許可を要求する。新しい Cargo 依存は追加せず、既存の tokio・tokio-rustls・base64・zeroize を使う。

## 範囲

- RFC 5322 のアドレス（mailbox と addr-spec）の構文検証、ヘッダーの組み立てと折り返し、解析と展開。
- RFC 2047 の encoded-word（組み立ては UTF-8 の B、解析は B と Q）、RFC 2231 の拡張パラメーター（継続行と文字コード）。
- RFC 2045/2046 の quoted-printable と base64、`text/plain`・`text/html`・`multipart/alternative`・`multipart/mixed` の組み立て、任意の `multipart/*` の再帰的な解析。
- SMTP（RFC 5321）による送信。暗黙の TLS（465 番）と STARTTLS（RFC 3207、587 番）、AUTH PLAIN と AUTH LOGIN（RFC 4954・4616）、ドットの付加（§4.5.2）。
- 範囲外：受信（IMAP・POP3）、DKIM などの署名、S/MIME・OpenPGP、国際化アドレス（SMTPUTF8・RFC 6531）、OAuth2 の認証。国際化ドメインは呼び出し側で A ラベル（punycode）に変換する。表示名と本文は任意の Unicode を使える。

## API（ADR 0067 に準拠）

- 値の型：`Address { name: Option[String], local: String, domain: String }`。`invariant` で local part・ドメイン・表示名を検査し、構築は `email.address(name, addr)`・`email.validate_address(text)`・`Address.try_from` の `Result` で行う。表示名を含めて制御文字（CR・LF・NUL を含む）は常に拒否する。`a.email()` は封筒用の `local@domain`、`a.to_string()` は表示用の `Name <local@domain>`。
- `email.is_valid_address(text) -> Bool`、`email.parse_address_list(header) -> Result[Array[Address], String]`（受信ヘッダー用。コメントを除き、グループを展開し、表示名の encoded-word を復号する）。
- 組み立て：`email.message(from, to, subject) -> Message` と `with_text`・`with_html`・`with_cc`・`with_bcc`・`with_reply_to`・`with_date`・`with_message_id`・`with_header`・`with_attachment`。添付は `email.attachment(filename, content_type, data) -> Result[Attachment, String]`。`email.format_message(m) -> Result[String, String]` が CRLF 改行の 7 ビット ASCII を返す。Bcc はヘッダーに書かず、`m.recipients()`（To・Cc・Bcc、重複なし）にだけ現れる。
- 時刻と ID は呼び出し側が与える：`email.format_date(unix_seconds, offset_minutes)`、`email.message_id(left, domain)`。モジュール自体は時計や乱数に依存しない。
- 解析：`email.parse_message(raw)` と `email.parse_message_with(raw, options)`。`ParseOptions { max_bytes, max_depth, max_parts, max_headers }` の既定値は `email.parse_options()`（4 MiB、8 段、64 部分、512 フィールド）。結果の `ParsedMessage` は展開済みのヘッダー列、`from`・`to`・`cc`・`subject`・`date`・`message_id`、最初のインラインの `text`・`html`、`attachments` とすべての末端の `parts` を持つ。`p.header(name)` は復号した値を返す。
- 低水準の部品：`encode_header`・`decode_header`、`quoted_printable`・`decode_quoted_printable`、`base64_lines`・`decode_base64`、`decode_charset`。
- 送信：`email.send(server, m)` と `email.send_raw(server, from, recipients, data)`（`effects { Async, Network }`）。`server` は `email.smtp_server(name, address)` で作る `SmtpServer { name, address }`。いずれも `Smtp.send(name, address, from, recipients, data) -> Result[String, String]` を呼び、成功時は DATA の終わりに対するサーバーの応答行を返す。

## ヘッダーインジェクションの防止

- 組み立て時：ヘッダー名は RFC 5322 の ftext（1〜76 文字）、値に CR・LF・NUL・その他の制御文字を含めない。From・To・Cc・Bcc・Reply-To・Subject・Date・Message-ID・MIME-Version・`Content-*` は `Message` のフィールドだけが書き、`with_header` では指定できない。非 ASCII や `=?` を含む値は encoded-word にする。1 行は 998 文字まで。
- 解析時：encoded-word の復号結果に含まれる制御文字は空白に置き換え、`header`・`subject`・表示名に改行が現れないようにする。
- 境界文字列は `=_shiki_mixed`・`=_shiki_alt` に固定する。本文は常に quoted-printable か base64 で符号化し、どちらの出力にも `=_` は現れないため、内容と衝突しない。
- 送信時：ホストも封筒のアドレス（ASCII、空白・山括弧・制御文字なし、254 バイトまで）と本文（NUL・単独の CR を拒否、1 行 998 文字まで、10 MiB まで）を検査する。`send_raw` に渡した値で SMTP コマンドを注入できない。

## 解析の予算

入力のバイト数、multipart の入れ子の深さ、末端の部分の数、ヘッダーフィールドの数と大きさ（1 実体 256 KiB）、境界文字列（70 文字）、コメントの入れ子（16 段）に上限を設け、超えたら `Err` を返す。行単位で処理し、base64 は 4 文字の倍数ごとに組み込みの復号を呼ぶ。組み込みの `Bytes.*` 関数には 1 回あたりの上限（ネイティブ 512 KiB、Wasm 64 KiB）があるため、文字列とバイト列の変換・文字コードの復号・base64 の復号はすべて 60000 バイト（文字）以下に分けて呼ぶ。分割点は文字の途中を避ける（UTF-8 は継続バイトの前に戻り、Shift_JIS は 0x40 未満のバイトの直後で切るか、なければ先頭から 2 バイト文字を数える）。これにより、上限を超える添付・本文・改行のない 1 行の本文も扱える。不正な base64、境界のない multipart、部分のない multipart は `Err`。終端の区切り線の欠落と LF のみの改行は許容する。宛先ヘッダーを解析できない場合は空の配列にし、元の値は `headers` に残す。

文字コードは UTF-8・US-ASCII・ISO-8859-1・Windows-1252・Shift_JIS（CP932）と ISO-2022-JP。ISO-2022-JP は JIS X 0208 の区点から Shift_JIS へ算術的に変換し、既存の `Bytes.from_shift_jis` で復号する。新しい変換表は追加しない。未知の文字コードの本文は `text` を `None` にし、`data` に復号前のバイト列を残す。

## SMTP の許可

ポリシーの `smtp` は次の項目の配列で、未知の項目は拒否する。

| 項目 | 意味 |
| --- | --- |
| `address`・`name` | 数値アドレスと、証明書と照合する DNS 名。プログラムが渡す組と完全に一致する必要がある。`address` は `network` にも含める |
| `security` | 必須。`"tls"`（暗黙の TLS）、`"starttls"`、`"none"`（ループバックのアドレスに限る） |
| `ca_der` | 独自 CA の DER。省略時は webpki のルート証明書 |
| `username_env`・`password_env` | 資格情報を読む環境変数名。両方を指定するか、両方を省略する |
| `auth` | `"plain"` または `"login"`。省略時はサーバーが示す PLAIN、次に LOGIN |
| `ehlo` | EHLO で名乗る名前。既定値は `localhost` |
| `senders` | 空でなければ、使える封筒の差出人をこの一覧に限る |

資格情報はポリシーに属し、プログラムは値を受け取らない。`environment` の許可がない限り、プログラムからそれらの変数は読めない。`Ai` の `api_key_env` と同じ扱いである。

- STARTTLS を求めたのにサーバーが示さなければ失敗し、平文には戻らない。STARTTLS の応答の後に TLS 以前のデータが残っていれば拒否する（応答の注入を防ぐ）。TLS の後に EHLO をやり直す。
- 資格情報は `Zeroizing` に保持する。AUTH の失敗は `SMTP authentication failed (535)` のように応答コードだけを返し、サーバーの文言を含めない（復号した入力を返すサーバーがある）。成功時の応答行とそのほかの失敗では、サーバーの文言を印字可能な ASCII の 200 文字までに整える（制御文字と非 ASCII 文字は `?`）。ユーザー名・パスワード・それらの base64 表現は応答を受け取った時点で `[redacted]` に置き換え（切り詰めの前なので、秘密の一部だけが残ることはない）、成功・失敗の両方の結果でもう一度置き換える。長さの制限は文字の境界で切る。
- 8 ビットの本文はサーバーが 8BITMIME を示すときだけ `BODY=8BITMIME` で送る。`format_message` の出力は常に 7 ビットである。SIZE を示すサーバーには上限を超える本文を送らない。
- 応答行は 1 行 1024 バイト、64 行まで。操作全体にホスト操作の期限（`timeout_ms`、既定 10 秒）を適用する。

## 実行環境

`std.email` の純粋な関数はインタプリタ、ネイティブ、Wasm で同じ結果を返す（`crates/shiki-cli/tests/portable_standard.rs`）。`Smtp.send` は CLI のインタプリタだけが実行でき、ネイティブ・Wasm・JavaScript の出力では `SHK-B001`（`Smtp.send requires the native interpreter` など）になる。ブラウザーの Playground では使えない。

## 互換性

`Smtp` は `Dns`・`Https` と同じく、同名のローカル変数がないときだけホスト操作の名前空間として読む。Edition 2026 の予約語、型、値、組み込みメソッドは変更しない。

## 検証

`crates/shiki-interpreter/tests/email.rs` で、アドレスの検証と CRLF の注入の拒否、日本語の件名・表示名の往復、テキスト・HTML・添付の multipart の往復、quoted-printable・base64・ISO-2022-JP・Shift_JIS の復号、入れ子・部分数・ヘッダー数・大きさの上限、ループバックの模擬 SMTP サーバー（平文、STARTTLS、暗黙の TLS、AUTH PLAIN・LOGIN、ドットの付加、Bcc を書かないこと、許可の拒否、認証失敗時の秘匿、STARTTLS の省略と注入の拒否、証明書の不一致、期限切れ）を試験する。
