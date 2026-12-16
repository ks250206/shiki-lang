# ADR 0170 — `Task.all` のワーカーをクロージャーで書く

採用。対象は型検査器、インタープリター、ネイティブ AOT と WASM AOT（`portable` の協調的スケジューラー）、Playground、JavaScript の出力。新しい構文、予約語、演算子、prelude の名前は追加しない。Issue #222 の「`Task.all` に名前付きの async fn しか渡せない（クロージャ不可）」に対応する。

```shiki
async fn scale(n: Int, factor: Int) -> Int effects { Async, Console } {
  println(n)
  n * factor
}

async fn main() effects { Async, Console } {
  let factor = 10
  println(await Task.all([1, 2, 3], 2, fn(n) { scale(n, factor) }))
}
```

```text title="実行結果"
1
2
3
[10, 20, 30]
```

## 背景

`Task.all(items, limit, worker)` の `worker` は、引数 1 個の名前付き `async fn`（または async コールバックの引数）に限られていた。要素のほかに値を渡すには、組み合わせごとに包む `async fn` を書くしかなく、局所変数は渡せなかった。クロージャーを書くと `SHK-E002: expected a named async callback` になった。

名前付きの関数に限っていた理由は次のとおり。

- `async fn` の呼び出しは開始前のタスクで、`await` か `Task.join` などのスコープ付きのタスク操作に直接渡す（[言語仕様 §6](../SPECIFICATION.md)）。変数に入れたり複製したりできないので、タスクは必ず親のスコープの中で 1 回だけ動き、その効果は待つ場所で数えられ、中止は親から子へ伝わる。
- クロージャーは同期の関数で、外側の非同期性を継承しない（[ADR 0050](0050-effects.md)）。本体が非同期呼び出しのクロージャーを値として許すと、開始前のタスクを返す関数が値として持ち歩け、上の性質が崩れる。
- 名前付きの `async fn` は何も取り込まないので、async コールバックの関数型は Send とみなしてワーカーのスレッドに渡せる（[ADR 0069](0069-http-server-concurrency.md)）。取り込みのある関数値にはこの前提が成り立たない。

また `Task.all` はインタープリターにしかなく、ネイティブ、WASI、Playground、JavaScript では名前付きのワーカーでも `SHK-B001` だった。

## 決定

### 書ける形

`Task.all` の第 3 引数の位置に直接書いたクロージャーリテラルを、要素 1 個分のタスクを表すワーカーとして受け付ける。

- 引数はちょうど 1 個。型を省くと `items` の要素の型になる。書いた場合は要素の型と一致しなければならない。
- 本体は、`Task.join` の引数に書けるタスク式 1 つだけからなるブロック（例: `{ fetch(x, k) }`）。非同期関数の呼び出し、async コールバックの引数の呼び出し、非同期のホスト操作、ハンドラーで包んだタスクが書ける。
- 結果の型を書いてもよい（`fn(x) -> Int { work(x) }`）。タスクの結果の型と一致しなければならない。
- `effects` は書かない。タスクの効果は `Task.join` の引数と同じく呼び出し元の行（または外側のハンドラー）で数える。足りないときの `SHK-E001` は、囲む関数のシグネチャに効果を加えるよう案内する。
- 取り込みは通常のクロージャーと同じく作った時点の値の複製（[ADR 0139](0139-closure-capture-by-value.md)）。タスクのハンドラーに渡すクロージャーと同じく、取り込む値はタスク間で移動・共有できる型でなければならない（`SHK-T007`）。ハンドラーのクロージャーと規則をそろえ、クロージャーを適用するタスクがどのスレッドで動いてもよいようにするためである。

ほかの形は拒否する。

| 形 | 診断 |
| --- | --- |
| 文を含む本体、同期関数の呼び出し、値だけの本体、`Task.join` などのタスク群 | `SHK-E002: Task.all expects a named async fn or a closure literal whose body is one async call, as in fn(x) { work(x) }` |
| 引数が 1 個でない | `SHK-T002: Task.all expects a unary async worker` |
| `effects` 付きのクロージャー | `SHK-E002`（効果は呼び出し元で数える旨） |
| 本体の引数の中の `?`・`return` | `SHK-T005`（呼ぶ `async fn` の中でエラーを扱う旨） |
| 本体の引数の中の `await` | `SHK-E002`（待つのは `Task.all` 自身である旨） |
| 本体の引数の中の `break`・`continue` | `SHK-T005`（クロージャーを抜けられない旨、従来どおり） |

名前付きでもクロージャーでもない値（同期関数の名前など）の診断も、`expected a named async callback` から上の `Task.all` 用のメッセージに変える。ほかの async コールバックの引数（利用者の `async fn(...)` 型の引数、`web.serve_async` など）の診断は変えない。

### タスクを値にしない

本体が非同期呼び出しのクロージャーは、`Task.all` の第 3 引数に直接書いたときだけ受け付ける。`let f = fn(i: Int) { w(i) }` は従来どおり `SHK-E002: consume async calls directly with await or a scoped task operation` で、変数に入れてから渡す方法はない。クロージャーは `Task.all` の外に出ず、呼ばれるたびにタスクを 1 つ作って `Task.all` がすぐ開始する。開始前のタスクを値として保存・複製する一般的な手段にはならない。

### 実行の順序

1. `items`、`limit`、クロージャー（取り込む値）の順に左から 1 回ずつ評価する。`limit` が 1〜32 でなければ、空の配列でも `SHK-R005: Task.all limit must be 1..32`。
2. 要素を先頭から最大 `limit` 個ずつの組に分ける。組ごとに、開始の直前に、`Task.all` を実行しているタスクの中でクロージャーを要素の順に適用する。適用は本体のタスクの引数を評価するだけで、タスクはまだ動かない（`Task.join` の引数の評価と同じ）。名前付きのワーカーは要素をそのまま引数にする。
3. その組のタスクを `Task.join` と同じ規則で待つ。出力は [ADR 0166](0166-invariant-literals-task-zip-and-readable-counterexamples.md) のとおり要素の順に流す。組が終わってから次の組の適用に進む。
4. 結果は要素の順の配列。`Err` は通常の値として集める。引数の評価が失敗すると（ゼロ除算など）、その組を始めずに全体が同じ診断で終わる。タスクの異常終了は組のほかのタスクを中止し、後の組は始めない。`Task.timeout` で包むと期限で全体を中止する。入れ子のタスク群のワーカー数の上限（32）も従来どおり数える。

引数を組ごとに評価するので、引数の式の出力や失敗は前の組のタスクの後に起こる。すべての要素の引数を最初にまとめて評価する方式は、要素の数だけタスクを先に作ることになり、名前付きのワーカー（開始時に要素を渡す）とも観察できる順序が変わるので採らない。

### バックエンド

- インタープリター: `Task.all` の実行時に、クロージャーの値（取り込みと本体）から要素ごとにタスクを準備する。
- ネイティブ AOT と WASM AOT: `portable::all` が組ごとにワーカーからタスクを受け取り、`portable::group` で待つ。クロージャーは、取り込みを複製して持ち、呼ぶと引数を評価してタスクを返す Rust のクロージャーに下ろす。名前付きのワーカーも同じ経路で動くようになった。
- Playground: 同じ `portable::all` を使い、クロージャーの本体を非同期の評価器で準備する。
- JavaScript: `taskAll` が組ごとに `[関数, 引数]` の組を作って `join` で待つ。`Task.timeout` の中では従来どおり使えない（`SHK-B001`）。
- 本体に書いたタスクがどのターゲットで動くかは、`Task.join` の引数に書いた場合と同じ（たとえば `Clock.handle` で包んだタスクはインタープリターだけで、ほかでは `SHK-B001`）。

## 対象外とした項目

- **`async fn(x) { ... }` のような非同期クロージャーの構文**: 値として持ち歩ける非同期関数を作れれば、`Task.all` に限らず `web.serve_async` などの async コールバックにも渡せる。しかし新しい構文が要り、取り込みを持つ async コールバック型が生まれるので、async コールバック型を Send とみなす ADR 0069 の前提を、受け取る位置ごとの取り込みの検査に置き換える必要がある。さらに値として保存・複製できるため、開始前のタスクを持ち歩けないという規則との関係を別に決める必要がある。`Task.all` の用途は、本体が呼び出し 1 つのクロージャーで足りるので採らない。（後に [ADR 0199](0199-async-closures-and-nested-async-functions.md) で、効果の節を書いた非同期クロージャーとして採用した。）
- **ほかの async コールバックの位置のクロージャー**: 利用者の `async fn(...)` 型の引数や `web.serve_async` のハンドラーは、従来どおり名前付きの `async fn` に限る。（ADR 0199 の非同期クロージャーはこれらの位置にも渡せる。）
- **文を含む本体**: `fn(x) { let y = prepare(x); work(y) }` は書けない。前処理は呼ぶ `async fn` の中に書く。本体の文を組の開始前に実行すると、どこまでがタスクの外かが読み手に分かりにくい。
- **`Task.race`**: issue #222 の別の項目で、この ADR では扱わない。

## 互換性

- 従来 `SHK-E002` だったクロージャーのワーカーのうち、上の形のものが通るようになる。名前付きのワーカーの型検査と結果は変わらない。
- `Task.all` に不正なワーカーを渡したときのメッセージが変わる（コードは `SHK-E002` のまま）。
- ネイティブ、WASI、Playground、JavaScript で `Task.all` が動くようになる。従来は `SHK-B001` だった。
- `shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

- `tests/conformance/task-all-closures.shiki`（インタープリター、ネイティブ、WASM と `javascript.rs` の JavaScript）: 構造体と整数の取り込み、組ごとの引数の評価と出力の順序、型を省いた引数、空の配列、`limit` 1、`Result` を返すワーカー、async コールバックの引数を呼ぶクロージャー、総称の関数の中のクロージャー、名前付きのワーカー。
- `crates/shiki-interpreter/tests/async.rs`: `task_all_closures_name_one_task_per_item_and_keep_group_semantics`（`let mut` の取り込み、空の配列、`Task.timeout` で後の組を始めないこと、ワーカーのトラップとその位置、`limit` 0）、`task_all_rejects_worker_closures_that_are_not_one_async_call`（上の表の診断、Send でない取り込み、呼び出し元に足りない効果、引数と結果の型の不一致、変数に入れたクロージャー）。
- `crates/shiki-cli/tests/cli_tools.rs` の既存の `Task.all` の試験（名前付きのワーカー、70 要素、`limit` の範囲、期限）は変えずに通る。
