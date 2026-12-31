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

```text
revision twice.shiki sha256:…
twice.shiki:1:31: ?factor: Int
```

各 Hole の位置、名前、期待する型と、ソースの版を示す `revision` が表示されます。`--format json` を付けると、UTF-8 のバイト位置を含む JSON になります。Hole が残っている間は通常の検査・実行・ビルド・証明が失敗し、LSP も診断を出します。VS Code の「すべての参照を検索」では、現在のファイルとその依存先で同じ宣言を指す位置を調べられます。

## ソースの版と型を照合して編集する

`shiki inspect twice.shiki --format json` で表示された `revision` を次のファイルに転記します。改行もハッシュに含まれます。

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

`schemaVersion` が `1` の場合、単一ファイルにある1つの Hole を対象にします。置換式を括弧で囲み、変更後のプログラムを再検査します。成功すると新しいソースを標準出力に表示します。元のファイルは保持されます。`shiki patch --help` で入力の形式を確認できます。失敗したときは `edit.json:4:3: error[SHK-H002]: …` のように、直す位置と理由を表示します。`--format json` を付けると結果と診断が JSON になります。

### 複数ファイルをまとめて検査する

次の2つのファイルを同じディレクトリに保存し、`shiki inspect main.shiki --format json` を実行してみましょう。

```text title="main.shiki"
import calc
fn answer()->Int { calc.scale(?input) }
```

```text title="calc.shiki"
pub fn scale(n:Int)->Int { n * ?factor }
```

`import` があると、`inspect` は形式 `2` で、読み込んだファイルごとの `revisions` と、各 Hole の `file`、`name`、`startByte` などを返します。`.` は最初に指定したファイル、`calc` は `calc.shiki` を表します。

```json title="edits.json"
{
  "schemaVersion": 2,
  "revisions": {
    ".": "sha256:f0aa5015dbe198ed839bb3bdb2b8adcd2bdc9f61959e1d8d6f98402589d41f5d",
    "calc": "sha256:8cfd98791a531034a0e5b3424387f02c5d3cfbbcf9e81e9f6cb40194c72e8bef"
  },
  "edits": [
    {"file": ".", "startByte": 42, "hole": "input", "replacement": "21"},
    {"file": "calc", "startByte": 31, "hole": "factor", "replacement": "2"}
  ]
}
```

上の例は行末に LF を使い、最後の行にも改行を入れました。手元の `inspect` の結果に合わせてハッシュと位置を転記し、`shiki patch main.shiki edits.json` を実行します。成功すると JSON の `sources` に変更したファイルの全文が入り、`revisions` に変更後のハッシュが入ります。

変更しない依存先もハッシュの照合対象です。すべての Hole を1回ずつ埋め、プログラム全体の検査に通ったときだけ候補が返ります。`patch` はファイルを上書きせず、式も実行しません。

## Notebook で依存するセルを再計算する

[ブラウザで同じ例を開く](../../playground/?example=notebook)と、[Notebook の操作](../notebook/)を試せます。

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

`shiki notebook examples/plot/notebook.shiki --html > histogram.html` で、[ヒストグラムを操作できる HTML](../plot/) を保存できます。図を描く `std.plot` は処理系に同梱されています。HTML に出力するときも、Console を使うセルには同じ承認が必要です。

`shiki notebook --stdio` を起動し、次の JSON を1行ずつ入力すると、同じセッションで更新できます。

```jsonl
{"source":"fn x()->Int{20} fn y()->Int{x()+2} fn z()->Int{7}"}
{"source":"fn x()->Int{40} fn y()->Int{x()+2} fn z()->Int{7}"}
```

2行目では `x` と `y` が `computed`、`z` は `cached` になります。表示を許可する場合はその更新に `"approve": ["show"]` を加えます。キャッシュも承認もファイルには保存されません。

### インポート先を更新する

手元のモジュールを使うときは、更新ごとに `modules` にモジュール名とソース全文を渡します。たとえば次の2行では、`calibration` の定義だけが変わっています。

```jsonl
{"source":"import calibration as c\nfn x()->Int{c.value()} fn y()->Int{x()+2} fn z()->Int{7}","modules":{"calibration":"pub fn value()->Int{20}"}}
{"source":"import calibration as c\nfn x()->Int{c.value()} fn y()->Int{x()+2} fn z()->Int{7}","modules":{"calibration":"pub fn value()->Int{40}"}}
```

`x` と `y` を再計算すると `y` は `22` から `42` に変わります。`z` は `cached` のままです。`calibration` がさらに読み込むモジュールの変更や、同じ別名 `c` の参照先の変更も検出します。更新に失敗すると、直前の成功時のキャッシュが残ります。

1回だけ実行するときは `modules` の中身を JSON ファイルに保存し、`shiki notebook book.shiki --modules modules.json` と指定できます。追加できるのは最大128モジュールで、`std.` で始まる名前は予約されています。Notebook は未指定のファイルを探しに行きません。

## MCP で検査を使う

MCP クライアントに標準入出力のサーバーを登録します。

```json
{ "mcpServers": { "shiki": { "command": "shiki", "args": ["mcp", "--stdio"] } } }
```

`shiki_inspect` は引数 `source` の文字列を検査します。`shiki_patch` は `source` と上の形式の `patch` を受け取り、変更案を返します。複数ファイルを扱う場合は、両方のツールに Notebook と同じ形式の `modules` を渡します。サーバーはファイルの読み書きやプログラムの実行を行いません。

## ローカル AI から整数を受け取る

```shiki
async fn main() effects { Async, LLM, Network, Console } {
  println(await Ai.generate_int("6 と 7 の積を求めてください"))
}
```

```text title="実行結果"
Err("permission denied: Ai.generate_int")
```

ローカルで JSON Schema 対応の Chat Completions サーバーを起動している場合は、実際のモデル名とループバックの接続先を [実行ポリシー](../async/) に書きます。実行時に `--policy local.json` を付けます。

```json title="local.json"
{
  "ai": { "address": "127.0.0.1:8080", "model": "local-model" },
  "network": ["127.0.0.1:8080"]
}
```

`/v1/chat/completions` にプロンプトと出力形式を送ります。機密情報を入力しないでください。応答本文の `{"value":42}` のような整数1個のオブジェクトを検査し、`Ok(42)` を返します。余分なフィールド、重複、文字列の数値、未完の返答は `Err` です。値の正しさは別途検証してください。

## ローカル AI から構造化したデータを受け取る

`Ai.generate` では、必要なデータを Shiki の型で指定できます。次の例では `Summary` の各フィールドから JSON Schema を組み立て、前の例と同じローカルサーバーに送ります。

```shiki
struct Summary { stable: Bool, readings: Array[F64], note: Option[String] }

async fn main() effects { Async, LLM, Network, Console } {
  let summary: Result[Summary, String] = await Ai.generate(
    "電圧は 2.5 V と 2.5 V。安定性と測定値を返し、注記がなければ null にしてください"
  )
  println(summary)
}
```

```text title="実行結果"
Err("permission denied: Ai.generate")
```

例えば応答本文が `{"value":{"stable":true,"readings":[2.5,2.5],"note":null}}` なら、`note` は `None` になります。すべてのフィールドが必須です。`"2.5"` のように文字列で返された数値や余分なキー、重複キー、ツール呼び出し、未完の応答は拒否します。

[JSON に変換できる型](../data-exchange/)を使います。モデル側が配列・列挙型などに必要な JSON Schema の記法を受け付けない場合もあります。検査に通った値でも、測定値の範囲や結論の妥当性はプログラム側で確かめてください。
