# ADR 0223 — `Task.all` のワーカーのクロージャーで引数をパターンで分解する

採用。対象は型検査器、インタープリター、ネイティブ AOT と WASM AOT、Playground、JavaScript の出力の `Task.all` のワーカーのクロージャー（[ADR 0170](0170-task-all-worker-closures.md)）。新しい構文、予約語、演算子、prelude の名前は追加しない。

```shiki
async fn add(a: Int, b: Int) -> Int effects { Async } { a + b }

async fn main() effects { Async, Console } {
  println(await Task.all([(1, 2), (3, 4)], 2, fn((a, b)) { add(a, b) }))
}
```

```text title="実行結果"
[3, 7]
```

## 背景

関数とクロージャーの引数にはパターンを書ける（[ADR 0118](0118-patterns.md)）。構文解析はパターンの引数を隠れた引数 `param$i` に置き換え、本体の先頭に `let パターン = param$i` を置く。`Task.all` のワーカーのクロージャーは本体が非同期の呼び出し 1 つであることを求める（ADR 0170）ため、この `let` を含む本体を拒否し、`fn((a, b)) { work(a, b) }` は「Task.all expects a named async fn or a closure literal whose body is one async call」になっていた。誤りはパターンではなく本体を指し、利用者には書いていない文が原因だと分からなかった。LangArena の移植では、タプルの配列を `Task.all` に渡すたびに要素を引数で分解できなかった。

## 決定

- ワーカーのクロージャーの本体は、構文解析がパターンの引数のために置いた文（`let パターン = param$i` と、`mut` の束縛のための `let mut x = x`）と、その後の非同期の呼び出し 1 つからなるものも受け付ける。これらの文はプログラムでは綴れない名前 `param$i` を読むので、利用者が書いた `let` は従来どおり拒否する。
- 型検査は、ほかのクロージャーの本体と同じく、パターンが引数の型のすべての値に合うこと（反駁不能）を確かめる。`fn(Some(x)) { ... }` は従来の `let` と同じ `SHK-M001` になる。
- 実行時は、要素ごとにワーカーを適用するとき、パターンで分解して名前を束縛してから、名前が指すタスクの引数を評価する。評価は従来どおり `Task.all` を待つタスクで、タスクの開始前に行う。インタープリター、Playground、ネイティブと WASM の生成コード、JavaScript で同じである。

## 検討した代案

- 誤りの文言だけを直し、パターンの引数が原因だと示す。ほかのクロージャーでは書けるパターンの引数がここだけ書けないのは驚きが大きい。ワーカーの本体の制約（保留中のタスクを値として持ち歩かない）は、分解の文が増えても変わらないので、受け付ける。
- 本体に任意の `let` を許す。ADR 0170 は文を並べるワーカーを非同期クロージャー（[ADR 0199](0199-async-closures-and-nested-async-functions.md)）に任せており、その境界は変えない。

## 互換性

これまで `SHK-E002` だったプログラムの一部が受理される。受理されていたプログラムの意味は変わらない。

## 試験

- `tests/conformance/task-all-patterns.shiki`：タプル、注釈付きのタプル、入れ子と `_`、構造体のパターン、空の配列、取り込んだ値。JavaScript とも比べる。
- `crates/shiki-interpreter/tests/async.rs`：反駁可能なパターンの `SHK-M001` と、利用者が書いた `let` を含む本体の `SHK-E002`。
