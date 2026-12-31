---
title: Web アプリでメモを管理する
description: JSON を型付きで受け取り、SQLite に保存したメモの一覧・作成・更新・削除を試します。
---

[メモ管理サーバー](https://github.com/ks250206/shiki-lang/blob/main/examples/web/notes.shiki) は `web.serve_async` で1件ずつ要求を受け取り、[SQLite の文書ストア](../eventstore/)に `Note` を保存します。外部公開や認証を前提としないローカルの例です。

```json title="notes.json"
{"listen":["127.0.0.1:18081"],"event_store":"notes.sqlite3"}
```

```sh
shiki run examples/web/notes.shiki --policy notes.json
```

別の端末で、作成、一覧、更新、単一項目の取得、削除を試します。

```sh
base=http://127.0.0.1:18081/notes
curl -i --json '{"title":"測定 A","score":1.25}' "$base/a"
curl "$base"
curl -i -X PUT --json '{"title":"測定 B","score":2.5}' "$base/a"
curl "$base/a"
curl -i -X DELETE "$base/a"
```

このサーバーは `shiki build --target native --pipeline core` で[単体の実行ファイル](../build/)にもできます。

`POST` は新規作成、`PUT` は既存キーの更新に使います。この例の存在確認と書き込みは別々の操作です。複数プロセス間で更新の競合を防ぐ場合は、イベントストアで期待版を指定して追記します。

## JSON と HTML

```shiki
import std.http
import std.html

struct Note { title: String, score: F64 }

fn decode(text: String) -> Result[Note, String] { Json.decode(text) }

fn preview(req: http.Request) -> Result[http.Response, String] {
  let note = http.decode_json(req, decode)?
  http.html(200, html.render("<h1>{}</h1>", [note.title])?)
}
```

`decode_json` は JSON のメディア型を確認してからデコーダーに渡します。`html.render` の `{}` は HTML 本文用です。埋め込み値の特殊文字をエスケープします。テンプレートには信頼できる文字列を使い、スクリプト、スタイル、リンク先の組み立てには使いません。`http.redirect(303, "/notes")` なら同じサイト内のパスへ誘導できます。

## フォームとファイル

- `html.unescape` は `&amp;`、`&lt;`、`&gt;`、`&quot;`、`&apos;` と、`&#65;` や `&#x1F600;` の数値文字参照を文字に戻します。0、サロゲート、U+10FFFF を超える番号は HTML の規則どおり U+FFFD になり、`&nbsp;` などほかの名前と、`;` のない参照は元のまま残ります。
- `url.encode` と `url.decode` は UTF-8 の成分を変換します。`url.parse_query` は先頭の `?` を除いた文字列を受け取り、同名のパラメーターも順番に保持します。`url.build_query` は空白を `%20` に変換します。`url.parse` は `user:pass@host` の `userinfo`、`file:///path`、`mailto:` などの不透明な URL を受け付け、パスの `.` と `..` を取り除きます。`userinfo` は `origin()` に含めません。不透明な URL と `file:` の `origin()` は `"null"` です。
- `url` と `http.form` が使う `WebFormat` は Shiki で書かれた `std.webformat` で、すべてのターゲットで同じ結果になります（[ADR 0291](https://github.com/ks250206/shiki-lang/blob/main/specification/0291-pure-stdlib-and-higher-order-methods-in-shiki.md)）。
- `http.form(req, 65536)` は URL エンコード形式と multipart の本文を最大 65536 バイト、256 項目まで解析します。`Part.data` はバイト配列です。テキストなら `bytes.from_utf8` を使います。送信元のファイル名や種類は表示用の情報として扱い、保存先には使いません。
- `await web.static_file(req)` は GET と HEAD を受け取ります。`FileSystem` と `Async` を宣言し、公開専用のディレクトリだけを `files` の `root` に指定し、`allow` は `["read"]` だけにします。ファイル種別は拡張子から推定します。返せるファイルは 64 KiB までで、超える場合は 413 を返します。大きなファイルには `await web.static_file_limit(req, max_bytes)`（1〜1 MiB）を使い、ポリシーの `body_limit` も同じ値にします。パスの各成分を復号して検査し、親ディレクトリへの移動を拒否します。

## 署名付き Cookie

`session.sign(key, value, expires_at)` で値に有効期限と署名を付け、`http.set_cookie(reply, "sid", signed, 600)` で HTTPS 用の Cookie にします。`http.cookies(req)` で受け取った値を `session.verify(key, signed, now)` に渡します。時刻は同じ基準の Unix 秒、Cookie の寿命は秒数です。鍵はサーバーだけが持つ暗号学的乱数を32バイト以上使います。値は暗号化されないので秘密の情報は入れません。鍵を `Bytes` で持っているなら `session.sign_bytes` と `session.verify_bytes` に渡します。
