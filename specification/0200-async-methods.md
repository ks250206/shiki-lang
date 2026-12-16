# ADR 0200 — `impl` と `trait` の `async fn`

採用。対象は構文、型検査器、インタープリター、ネイティブ AOT と WASM AOT、Playground、JavaScript の出力。新しい予約語・演算子・prelude の名前は追加しない。Issue #251 の「メソッドを `async fn` にできない」に対応する。

```shiki
struct Store {
  items: Array[String],
}

impl Store {
  async fn open(items: Array[String]) -> Store effects { Async } {
    Store { items: items }
  }

  async fn find(self: Self, id: Int) -> Result[String, String] effects { Async } {
    match self.items.get(id) {
      Some(item) => Ok(item),
      None => Err("missing " + id.to_string()),
    }
  }
}

trait Repository {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async, Console }

  async fn load_all(self: Self, ids: Array[Int]) -> Array[String] effects { Async, Console } {
    let mut found: Array[String] = []
    for id in ids {
      if let Some(item) = await self.load(id) {
        found = found.push(item)
      }
    }
    found
  }
}

impl Repository for Store {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async, Console } {
    println("load " + id.to_string())
    self.items.get(id)
  }
}

async fn main() effects { Async, Console } {
  let store = await Store.open(["a", "b", "c"])
  println(await Task.join(store.find(2), store.find(9)))
  let repo: dyn Repository = store
  println(await repo.load_all([0, 5]))
}
```

```text title="実行結果"
[Ok("c"), Err("missing 9")]
load 0
load 5
["a"]
```

## 背景

利用者の型の操作を非同期にするには、`async fn store_find(store: Store, id: Int)` のようにトップレベルの関数として書くしかなかった。データベースや HTTP の接続を持つ型をトレイトで差し替える（テストでは固定の値を返す実装にする）書き方もできなかった。`impl` と `trait` の中の `async fn` は構文エラーだった。

## 決定

### 固有の `impl`

- `async fn m(self: Self, ...) -> T effects { Async, ... }` は非同期のメソッドで、`x.m(...)` は開始前のタスクになる。async コールバックの呼び出しと同じく、`await x.m(...)` か `Task.join`・`Task.zip`・`Task.select`・`Task.timeout` の引数に直接書く。それ以外の位置では `SHK-E002: async method 'm' runs as a task: call it with await, as in await x.m(...), or pass the call to Task.join (ADR 0200)`。
- `self` のない `async fn open(...)` は非同期の関連関数で、`await Store.open(...)` と呼ぶ。名前付きの `async fn` と同じに扱う。
- 総称の `impl[T] Cell[T]` のメソッドも非同期にできる。
- `async` には `Async` の効果が要る（`SHK-E001`）。

### トレイト

- トレイトは `async fn m(self: Self, ...)` を宣言できる。既定の本体も書け、本体の中で `await self.other(...)` と他のメソッドを待てる。
- 実装は宣言と同じく `async fn` で書く。食い違うと `SHK-T007: method 'm' must be an async fn, as the trait declares` または `method 'm' must not be async: the trait declares a synchronous fn`。宣言より少ない効果を使ってよい（[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）。
- `self` のない `async fn` はトレイトに宣言できない（`SHK-P001: an async fn in a trait takes self: Self; declare an associated async function in an inherent impl instead (ADR 0200)`）。`T.make()` の形の非同期の呼び出しには、型引数ごとのタスクの準備が要り、必要な用途がまだない。
- 呼び出しは同期のメソッドと同じく、具体的な型の値、制約 `R: Repository`、`dyn Repository`、同名のメソッドの選択（[ADR 0160](0160-same-named-trait-methods.md)）で決まる。`dyn` のメソッドの表に非同期のメソッドもそのまま入るので、トレイトオブジェクトからも呼べる。このモジュールのトレイトを組み込みの型に実装した場合（[ADR 0174](0174-traits-for-built-in-types.md)）も同じである。

### タスクとして動く範囲

`Task.join(store.find(1), ...)` の受け手と引数は、タスクの引数と同じく左から評価してから開始する。受け手と引数はタスク間で移動できる型でなければならない（[ADR 0047](0047-transfer.md)）。`Clock.handle(...)` のようなタスクのハンドラー（型名で始まる `handle`）は従来どおりハンドラーとして扱う。

### バックエンド

- インタープリターと Playground: 呼び出しを `Job::Method` として準備し、メソッドの本体を非同期に評価する。
- ネイティブ AOT と WASM AOT: 非同期のメソッドと継承した既定の本体を、所有者とメソッドの名前からタスクを作る表（`method_task`）に登録する。組み込みの型の実装は ADR 0174 の限定名で引く。
- JavaScript: 静的に決まる呼び出しは実装を直接呼び、制約と `dyn` からは型の名前（組み込みの型は値の表現）で実装の表を引く。

4 つのターゲットで同じ出力になる。

## 対象外とした項目

- **`self` のない非同期のトレイトの関数**: 上記。
- **非同期のメソッドを値として取り出すこと**（`store.find` を関数値にする）: 同期のメソッドにもない。非同期クロージャー（[ADR 0199](0199-async-closures-and-nested-async-functions.md)）で `async fn(id: Int) -> ... effects { Async } { await store.find(id) }` と書く。

## 互換性

- 従来は構文エラーだった `impl` と `trait` の `async fn` が使えるようになる。同期のメソッドとトレイトの検査は変わらない。
- `shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

- `tests/conformance/async-methods.shiki`（インタープリター、ネイティブ、WASM と `javascript.rs` の JavaScript）: 非同期の関連関数、`?` を使うメソッド、総称の `impl`、`Task.join`・`Task.zip`・`Task.timeout`、既定の本体、効果の少ない実装、制約と `dyn` からの呼び出し、組み込みの型の実装。
- `crates/shiki-interpreter/tests/async.rs`: `async_closures_and_methods_reject_unsound_uses`（`await` のない呼び出し、同期のメソッドの `await`、実装と宣言の食い違い、`self` のないトレイトの `async fn`）。
