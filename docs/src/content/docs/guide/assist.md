---
title: 型付き Hole と開発支援
description: 必要な型を調べて式を補い、Notebook で依存セルを再計算します。MCP とローカル AI の接続先も設定します。
---

## 未実装の式に名前を付ける

[Playground で試す](../../playground/?example=holes) を開いて「型検査」を押します。`?factor` の位置に必要な型は `Int` です。入力欄に `2` と書いて「式を入れて型検査」を押し、「実行」を押すと `42` が表示されます。変更は取り消せます。

未実装の式を **Hole** と呼びます。式の先頭に `?` と名前を書きます。末尾の `?` はエラーの伝播に使います。必要な型が分からないときは、引数や変数に型注釈を付けます。

```text title="twice.shiki"
fn twice(n: Int) -> Int { n * ?factor }
```

```sh
shiki inspect twice.shiki
```

結果には `revision`、Hole の名前、期待する型、UTF-8 のバイト位置が含まれます。Hole が残っている間は通常の検査・実行・ビルド・証明が失敗し、LSP も診断を出します。VS Code の「すべての参照を検索」では、現在のファイルとその依存先で同じ宣言を指す位置を調べられます。

## ソースの版と型を照合して編集する

`inspect` で表示された `revision` を次のファイルに転記します。改行もハッシュに含まれます。

```json title="edit.json"
{
  "schemaVersion": 1,
  "revision": "sha256:ここにハッシュを入力",
  "hole": "factor",
  "replacement": "1 + 1"
}
```

```sh
shiki patch twice.shiki edit.json
```

現在は、単一ファイルにある1つの Hole を対象にしています。置換式を括弧で囲み、変更後のプログラムを再検査します。成功すると新しいソースを標準出力に表示します。元のファイルは保持されます。

## Notebook で依存するセルを再計算する

引数を取らない関数を1つのセルとします。セル名の重複や循環参照はエラーです。返せる値はスカラー、単位付き数、テンソル、`Unit` です。

```shiki title="examples/notebook.shiki"
fn base() -> Int { 20 }
fn answer() -> Int { base() * 2 + 2 }
fn unrelated() -> Int { 7 }
fn show() effects { Console } { println(answer()) }
```

```sh
shiki notebook examples/notebook.shiki
shiki notebook examples/notebook.shiki --approve show
```

最初の実行では `show` が `approval_required` になります。2回目は `show` の `stdout` に `42` が入ります。副作用は現在 `Console` だけを許可できます。承認のない依存先を持つセルは `blocked` です。

`shiki notebook examples/plot/notebook.shiki --html > histogram.html` で、[ヒストグラムを操作できる HTML](../plot/) を保存できます。Notebook から読み込めるのは、同梱の `std.plot` のみです。HTML に出力するときも、Console を使うセルには同じ承認が必要です。

`shiki notebook --stdio` を起動し、次の JSON を1行ずつ入力すると、同じセッションで更新できます。

```jsonl
{"source":"fn x()->Int{20} fn y()->Int{x()+2} fn z()->Int{7}"}
{"source":"fn x()->Int{40} fn y()->Int{x()+2} fn z()->Int{7}"}
```

2行目では `x` と `y` が `computed`、`z` は `cached` になります。表示を許可する場合はその更新に `"approve": ["show"]` を加えます。キャッシュも承認もファイルには保存されません。

## MCP で検査を使う

MCP クライアントに標準入出力のサーバーを登録します。

```json
{ "mcpServers": { "shiki": { "command": "shiki", "args": ["mcp", "--stdio"] } } }
```

`shiki_inspect` は引数 `source` の文字列を検査します。`shiki_patch` は `source` と上の形式の `patch` を受け取り、変更案を返します。サーバーはファイルの読み書きやプログラムの実行を行いません。

## ローカル AI から整数を受け取る

```shiki
async fn main() effects { Async, LLM, Network, Console } {
  println(await Ai.generate_int("6 と 7 の積を求めてください"))
}
```

```text title="実行結果"
Err(permission denied: Ai.generate_int)
```

ローカルで JSON Schema 対応の Chat Completions サーバーを起動している場合は、実際のモデル名とループバックの接続先を [実行ポリシー](../async/) に書きます。実行時に `--policy local.json` を付けます。

```json title="local.json"
{
  "ai": { "address": "127.0.0.1:8080", "model": "local-model" },
  "network": ["127.0.0.1:8080"]
}
```

`/v1/chat/completions` にプロンプトと出力形式を送ります。機密情報を入力しないでください。応答本文の `{"value":42}` のような整数1個のオブジェクトを検査し、`Ok(42)` を返します。余分なフィールド、重複、文字列の数値、未完の返答は `Err` です。値の正しさは別途検証してください。
