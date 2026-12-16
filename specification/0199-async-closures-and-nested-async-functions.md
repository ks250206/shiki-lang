# ADR 0199 — 非同期クロージャーとブロック内の `async fn`

採用。対象は構文、型検査器、インタープリター、ネイティブ AOT と WASM AOT（`portable` の協調的スケジューラー）、Playground、JavaScript の出力。新しい予約語・演算子・prelude の名前は追加しない。Issue #251 の「async クロージャーを書けない」「関数の中に `async fn` を書けない」に対応する。[ADR 0170](0170-task-all-worker-closures.md) が対象外とした `async fn(x) { ... }` の構文を、ここで決める。

```shiki
async fn twice(f: async fn(Int) -> Int effects { Async }, n: Int) -> Int effects { Async } {
  let a = await f(n)
  await f(a)
}

async fn main() effects { Async, Console } {
  let mut step = 3
  let add = async fn(x: Int) -> Int effects { Async } { x + step }
  step = 1000
  println(await add(1))
  println(await twice(add, 1))
  println(await Task.all([1, 2, 3], 3, async fn(n: Int) -> Int effects { Async } { n * 10 }))
  println(await countdown(3))

  async fn countdown(n: Int) -> Int effects { Async } {
    if n == 0 { 0 } else { n + await countdown(n - 1) }
  }
}
```

```text title="実行結果"
4
7
[10, 20, 30]
6
```

## 背景

async コールバックの引数（`f: async fn(Int) -> Int effects { Async }`）、`web.serve_async`・`web.serve_concurrent` のハンドラー、`Task.all` のワーカーには、名前付きの `async fn` しか渡せなかった。名前付きの関数は何も取り込まないので、設定の値や `Atomic`・`Mutex` のハンドルをハンドラーに渡すには、モジュールの定数にするか、要求ごとに作り直すしかなかった。`Task.all` のクロージャー（ADR 0170）は本体が非同期呼び出し 1 つに限られ、変数に入れられない。関数の中の補助関数（[ADR 0120](0120-record-variants-and-nested-functions.md)）も同期の `fn` に限られていた。

## 決定

### 書き方

```ebnf
closure = [ "async" ], "fn", "(", [ closure_param, { ",", closure_param } ], ")",
          [ "->", type ], [ effect_clause ], block ;
```

- 式の位置の `async fn (` を非同期クロージャーとして読む。`async` は従来どおり予約語で、宣言の `async fn name` とは `fn` の次が `(` かどうかで区別する。
- 効果の節は必須で、`Async` を含まなければならない。ないときは `SHK-E001: an async closure requires the Async effect, as in async fn(x: Int) -> Int effects { Async } { ... }`。async コールバックの型と同じく、タスクの効果は本体ではなく型に書く。本体が節にない効果を使うと `SHK-E001` で、節に加える書き方（`declare it on the closure: async fn(...) effects { Async, Console } { ... }`）を示す。
- 引数の型と結果の型は、同期のクロージャーと同じく文脈の型から推論できる場合は省ける（`Task.all(xs, 2, async fn(n) effects { Async } { n * 2 })`）。
- 本体は `async fn` の本体と同じで、`await`、`?`、`return`、`defer`、タスク群が書ける。`return` はクロージャーから戻る。

### 型と値

非同期クロージャーの型は async コールバックの型 `async fn(T) -> R effects { Async, ... }` である。値は関数で、変数に入れる、複製する、配列に入れる、async コールバックの引数（利用者の関数、`Task.all`、`web.serve_async`、`web.serve_concurrent`、`http.route_async` など）に渡すことができる。

呼び出し `f(x)` は開始前のタスクで、async コールバックの引数と同じく `await` か `Task.join`・`Task.zip`・`Task.select`・`Task.timeout` などのスコープ付きのタスク操作に直接渡す。`let t = f(1)` は `SHK-E002: async callback requires await`。値になるのは関数であって開始前のタスクではないので、[言語仕様 §6.3](../SPECIFICATION.md) の「保留中のタスクは値にならない」は保たれる。同期の関数の中でも非同期クロージャーを作れるが、呼べるのは非同期の文脈だけである。

async コールバックの型は従来どおり引数の位置にしか書けない。結果の型・フィールドの型には書けないので、非同期クロージャーを返す関数や、構造体に入れる書き方はない（対象外の項を参照）。

### 取り込み

- 同期のクロージャーと同じく、作った時点の値を複製して取り込む（[ADR 0139](0139-closure-capture-by-value.md)）。取り込んだ `let mut` の変数への代入は同じ `SHK-T004` で拒否する。
- 取り込む値はタスク間で移動・共有できる型（Send）でなければならない（`SHK-T007`）。[ADR 0069](0069-http-server-concurrency.md) は async コールバックの型を Send とみなしており、関数値を受け取ったタスクはどのスレッドで動いてもよい。その前提を、取り込みのない名前付き関数から、非同期クロージャーを作る位置での取り込みの検査に置き換える。`Cell` や同期のクロージャーは取り込めず、共有する状態は `Atomic`・`Mutex`・`Channel` のハンドルで取り込む。ハンドルは複製しても同じ状態を指す。
- 効果の行の尾（`| e`）は、囲む関数の async コールバックの引数を呼ぶときの通常の規則に従う。

### ブロック内の `async fn`

関数の本体の文として `async fn name(...) -> T effects { Async, ... } { ... }` を書ける。規則は ADR 0120 のブロック内の関数と同じで、外側の局所変数を取り込まず（参照すると `SHK-N001` で引数かクロージャーを案内する）、宣言より前から呼べ、自身を再帰的に呼べる。`Async` がなければトップレベルと同じ `SHK-E001: async fn requires the Async effect`。

### バックエンド

- インタープリター: 非同期クロージャーの呼び出しをタスクの準備（`Job::Apply`）にし、取り込んだ環境で本体を評価する。スレッドで動くタスク群にもそのまま渡る。
- ネイティブ AOT と WASM AOT: クロージャーの値に、取り込みを `Arc` で共有して本体の `Future` を返す非同期版を持たせる。async コールバックの呼び出しは名前付きの関数とクロージャーの両方をこの経路で開始する。
- Playground: 非同期の評価器で本体を評価する。WASI 向けの型検査と構築だけを確かめ、ブラウザでは実行していない。
- JavaScript: `async` のアロー関数に下ろす。

4 つのターゲットで同じ出力になる。本体に書いた操作がどのターゲットで動くかは、`async fn` の本体に書いた場合と同じ。

## 対象外とした項目

- **効果の節を省いた非同期クロージャー**: 同期のクロージャーと異なり、タスクの効果は呼び出し側の行で数えるため、型に書く必要がある。本体から推論すると、引数の位置での行の一致（不変）が読み手から見えなくなる。
- **非同期クロージャーを返す関数・フィールドに入れる型**: async コールバックの型を結果やフィールドに書けるようにすると、効果の行の尾を誰が束縛するかを決め直す必要がある。`std.http` の非同期のルーターは、要求を受け取る `async fn` として書く（[ADR 0201](0201-async-routes-and-handler-state.md)）。
- **`async { ... }` ブロック、総称の非同期クロージャー**: 必要な用途が見つかってから扱う。

## 互換性

- 従来は構文エラーだった `async fn (` の式、`SHK-P001` だったブロック内の `async fn` が通るようになる。既存のプログラムの意味は変わらない。
- `shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

- `tests/conformance/async-closures.shiki`（インタープリター、ネイティブ、WASM と `javascript.rs` の JavaScript）: 作った時点の値の取り込み、async コールバックの引数への受け渡し、`?` と早期の `return`、`Atomic` の取り込み、`Task.join`・`Task.all`・`Task.zip`・`Task.timeout`、`defer`、ブロック内の再帰する `async fn`。
- `crates/shiki-interpreter/tests/async.rs`: `async_closures_capture_transferable_values_and_run_as_tasks`、`async_closures_and_methods_reject_unsound_uses`（`Async` のない節、Send でない取り込み、`await` のない呼び出し、同期のクロージャーの中の `await`、節にない効果、`let mut` への代入、ブロック内の `async fn` の効果と取り込み）。
- `crates/shiki-syntax/tests/parser.rs`: `async_closures_nested_async_functions_and_async_methods`。
