# ADR 0121 — 入れ子の文字列と文字を引用符付きで表示する

採用。対象はインタープリター（同期・非同期）、ネイティブ AOT（完全なランタイムと direct 経路）、WASM AOT、JavaScript、REPL・Notebook・試験の表示と、失敗した `assert` の値の表示。新しい構文、予約語、演算子、prelude の名前は追加しない。

```shiki
struct Person { name: String, initial: Char }

fn main() effects { Console } {
  println("a,b")
  println(["a,b", "c"])
  println(Some(""))
  println(('x', "x"))
  println(Person { name: "Ada", initial: 'A' })
}
```

```text title="実行結果"
a,b
["a,b", "c"]
Some("")
('x', "x")
Person { initial: 'A', name: "Ada" }
```

## 背景

これまでの構造的な表示（[ADR 0104](0104-standard-traits-and-derive.md) の「Edition 2026 と同じ構造的な表示」）は、入れ子の文字列と文字を中身だけで表示していた。`println(["a,b", "c"])` は `[a,b, c]` となり、要素が 2 個か 3 個か読み取れない。`Some("")` は `Some()`、`Some(" ")` は `Some( )`、`Err("x")` と `Err(x)`（列挙子 `x`）、`'1'` と `1`、`"1"` と `1` も区別できなかった。試験の失敗や `assert` の値、REPL の結果でも同じ曖昧さがあった。

この表示形式を明示的に定めた ADR はない。ADR 0104 の「既存のプログラムの出力は変わらない」は、`Display` トレイトの導入が出力を変えないという意味で、入れ子の文字列の形式を決めたものではない。本 ADR はこの形式を意図して変更する。

## 決定

- **最上位はそのまま**: `println`・`print`・`eprintln` の引数、`to_string()`、`format` の `{}` が `String` や `Char` そのものであれば、従来どおり中身だけを出力する。`println("x")` は `x`、`'c'.to_string()` は `"c"`（1 文字の文字列）。
- **入れ子は引用符付き**: 配列・`Vector`・`Matrix`・`Map`（キーと値）・`Set`・`Deque`・`BinaryHeap`・`Soa`・`EnumMap` の値・タプル・構造体のフィールド・列挙型（`Option`・`Result` を含む）の引数の中にある `String` は `"…"`、`Char` は `'…'` で囲んで表示する。深さによらず同じで、`[["a"]]` は `[["a"]]`、`Some(('x', "y"))` は `Some(('x', "y"))`。
- **エスケープ**: 引用符の中では `\` を `\\`、囲みと同じ引用符を `\"` または `\'`、改行・復帰・タブ・NUL を `\n`・`\r`・`\t`・`\0`、そのほかの制御文字（Unicode の一般カテゴリー Cc、U+0000〜U+001F と U+007F〜U+009F）を `\u{7f}` のように小文字の 16 進数で書く。もう一方の引用符（文字列の中の `'`、文字の中の `"`）と、制御文字以外の非 ASCII 文字（日本語、絵文字など）はそのまま出す。結果は Shiki の文字列・文字リテラルとして読み戻せる。
- **ほかの値は変えない**: 数値・真偽値・`()`・物理量・複素数・`std.exact` の数（[ADR 0086](0086-exact-arithmetic-and-quad.md)）・列挙子名・`EnumSet`・構造体のフィールドの並び（名前順）・区切りの `, ` は従来どおり。
- **`to_string()` と `@derive(Display)`**: 組み込みの型の `to_string()` と `@derive(Display)` の構造的な `to_string` は `println` と同じ文字列を返す。利用者が手書きした `Display` の実装の結果は最上位の値として扱い、引用符を付けない。入れ子の値は手書きの実装があっても構造的に表示する（従来どおり）。
- **失敗した `assert` の値**: `left: …, right: …` の各値も同じ規則で表示し、従来どおり 80 文字で切る（引用符も数える）。

Rust の `Debug`（`{:?}`）や Python のコンテナの `repr` と同じ考え方で、`println(s)` の利用者は従来の出力を得ながら、データ構造の表示は曖昧でなくなる。`Debug` に相当する別のトレイトや書式指定子は追加しない（その後、[ADR 0123](0123-format-every-value.md) でこの入れ子の表示を最上位で示す `{:?}` を追加した。トレイトは追加していない）。表示の種類を増やすより、構造的な表示を一つにして曖昧さをなくす方が、学習と全ターゲットの一致の両面で負担が小さいためである。

## 実装

- インタープリター、ネイティブの完全なランタイム、WASM AOT は `value.rs` の `Display` を共有する。入れ子の要素は `Nested` を通して表示し、引用符とエスケープは `write_quoted` が行う。ネイティブの direct 経路は `Show` トレイトの `nested` で配列の要素の `String` と `Char` を同じ規則で表示する。
- JavaScript では `String` と `Char` がどちらも JavaScript の文字列なので、実行時の値からは区別できない。コンパイラーは `println`・`print`・`eprintln` の引数、`to_string()`・`@to_string` の受け手、`assert` の比較の左辺の静的な型から、`Char` が入れ子になっている位置を記した表示の形（shape）を作り、`display(value, shape)` に渡す。形は宣言ごとの関数が型引数の形から作り、内側の形は値を表示するたびに作って保持しない（[ADR 0359](0359-practical-syntax-and-stdlib-additions.md)）。`Char` を含まない型では形を渡さず、入れ子の文字列はすべて `String` として表示する。
- 総称関数の本体で型引数 `T` を含む値を表示するときも、`T` が `Char` なら入れ子の値を `'c'` と表示し、他のターゲットと一致する。最上位の値はほかと同じく引用符を付けず、`println(x)` は `c` と表示する。JavaScript では型引数が実行時に消えるので、呼び出し側が `T` の形を引数 `$shapes` で渡す（[ADR 0123](0123-format-every-value.md)）。この ADR を採用した時点では `"c"` と表示していた。

## 互換性

構造的な表示の中の `String` と `Char` を含むプログラムの出力が変わる。最上位の `String`・`Char` の出力、`format` の出力（引数は数値・文字列・文字・真偽値か利用者の `Display`）、文字列の連結や `Console.capture` で得た文字列そのもの、JSON などのデータ形式の出力、型検査、終了コードは変わらない。出力を機械的に読むプログラムは、`to_string()` の代わりに `Json.encode` などのデータ形式を使うことを推奨する。`shiki compat --against specification/edition-2026.json` の結果は変わらない（Edition の記録は字句と名前の集合で、表示形式を含まない）。

## 試験

`tests/conformance/nested-display.shiki` で、最上位と入れ子の文字列・文字、すべてのエスケープ、非 ASCII、`Option`・`Result`・タプル・構造体・列挙型・再帰的な列挙型・総称の構造体・`Map`・`Set`・`Deque`・入れ子の配列・`@derive(Display)`・`to_string()`・`split` と `chars` の結果を、インタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`javascript.rs` は `Char` の配列とタプルを含む `assert` の失敗の表示も照合する。既存の適合試験とガイドの実行結果は新しい形式に更新した。
