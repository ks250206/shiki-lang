---
title: イベント履歴から状態を復元する
description: SQLite に保存したイベントの版番号を照合し、残高の射影を再構築します。
---

書き込み側でコマンドを検査し、受理したイベントを追記します。読み取り側では、イベントを順番に適用して残高などの表示用データを作ります。ここではこの2つを分けた CQRS と、イベント列を正本とするイベントソーシングを組み合わせます。

## 口座の例

[account.shiki](https://github.com/ks250206/shiki-lang/blob/main/examples/account.shiki) を CLI のインタープリターで実行します。ポリシーは新規作成してよい専用の SQLite ファイルを指定します。相対パスの基準はポリシーのある場所です。

```json title="store.json"
{"event_store":"accounts.sqlite3","timeout_ms":5000}
```

```sh
shiki run examples/account.shiki --policy store.json
shiki run examples/account.shiki --policy store.json
```

初回は入金100と出金30を追記し、残高と版番号を保存します。2回目はスナップショットを使い、同じ取引を二重に記録しません。どちらも `Ok(70)` と表示されます。

```shiki
import std.eventstore

enum Event { Deposited(Int), Withdrawn(Int) }

fn apply(balance: Int, event: Event) -> Int {
  match event {
    Deposited(n) => balance + n,
    Withdrawn(n) => balance - n,
  }
}

fn decode(text: String) -> Result[Event, String] { Json.decode(text) }

async fn rebuild() -> Result[Int, String] effects { Async, Database } {
  let mut version = 0
  let mut balance = 0
  loop {
    let page = (await eventstore.read("account", version, 64, decode))?
    if page.is_empty() { break }
    balance = eventstore.project(balance, page, apply)
    version = page.last().unwrap().version
  }
  Ok(balance)
}
```

- `decide` は現在の残高と命令から、記録できるイベントかエラーを返します。`apply` は記録済みイベントを受け、残高を更新する純粋な関数です。
- `append` の期待版は空のストリームで 0 です。実際の版と一致した場合だけ、同一トランザクションで1件追記します。競合時は読み直して `decide` を再実行してください。
- `read` は指定したストリームの版番号、`subscribe` は全ストリーム共通の位置を基準に、指定値より後のページを取得します。購読はポーリング方式です。射影を保存してから処理済みの `position` を記録し、再処理に備えて重複を除きます。
- 読み出しは1回につき1〜256件を指定し、JSON 本文の合計は最大4 MiBです。空ページまで繰り返します。1件は最大64 KiBです。異なる型の履歴をまとめて購読する場合は、共通の列挙型とデコーダーを使います。
- `save` はストリームの現行版と一致する状態だけを保存します。`load` が `None` の場合は版0から復元します。スナップショットを保存しても履歴は残ります。

[Web アプリの例](../web-apps/)では同じ権限で利用できる `put`、`get`、`keys`、`remove` を使います。これらは現在値だけを保持し、イベント列の追記や削除は行いません。
