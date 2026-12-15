# ADR 0168 — 配列の定数

採用。対象は構文解析器（定数の評価と置き換え）、型検査器（定数への代入の診断）、すべてのバックエンドの実行時（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい構文・予約語は追加しない。Issue #216 の「配列の定数」に対応し、[ADR 0150](0150-explicit-type-arguments-and-builder-hints.md) の「配列の定数は採用しない」を置き換える。

```shiki
const PRIMES: Array[Int] = [2, 3, 5, 7]
const GRID: Array[Array[U8]] = [[1, 2], [3, 4, 255]]
const LIMIT: Int = 4
const BOUNDS: Array[Int] = [0, LIMIT, LIMIT * 2]

fn main() effects { Console } {
  let mut copy = PRIMES
  copy[0] = 100
  println((PRIMES, copy, GRID[1][2], BOUNDS))
}
```

```text title="実行結果"
([2, 3, 5, 7], [100, 3, 5, 7], 255, [0, 4, 8])
```

## 背景

定数は構文解析の時点で評価し、使う場所でリテラルに置き換える（[ADR 0099](0099-syntax-completion.md)）。ADR 0150 は、配列を置き換えると使うたびに新しい配列を作ることになり、`const` が「一度だけ計算した値」に見えることと合わないとして、配列の定数を採用しなかった。その代わりに `fn levels() -> Array[Int] { [1, 2, 4] }` を勧めていたが、表の値（素数、係数、境界）を持つ定数は数値計算でよく使い、関数では呼ぶたびに配列を作る。

## 決定

### 書ける定数

- 定数の型は、従来のスカラーの型（`Int`・`F64`・`Bool`・`Char`・`String`・固定幅整数）に加えて、それらを要素とする配列 `Array[T]` と、入れ子の配列 `Array[Array[T]]` などでよい。タプル・構造体・`Map` などはこれまでどおり「a const has type Int, F64, Bool, Char, String, a fixed-width integer type such as U8, or an Array of them」（SHK-T001）とする。
- 初期化式は配列リテラルと従来の定数式（リテラル、演算子、`if ... else ...`、他の定数）から成る。関数の呼び出しなどは従来の SHK-C001 で、メッセージに「array literals」を加えた。演算子は配列には使えない（`[1] + [2]` は SHK-T001）。
- 要素の型は宣言の型で読む。`Array[U8]` の `300` は「300 is out of range for U8」（SHK-T001）、`Array[Int]` の `"a"` は「expected Int, found String」とする。
- 要素は合わせて 65,536 個まで（入れ子の配列も数える）。別の配列の定数の名前を書くと、その定数の要素を写すので、その要素も数える（`[A, A]` は A の要素を 2 回数える）。超えると SHK-C002 とする。
- 定数が作る文字列と写す文字列は、プログラム全体で合わせて 16 MiB まで。文字列の定数の名前を書くたびに、その文字列を写すものとして数える（`[S, S]` は S を 2 回数える）。要素の数の上限だけでは、長い文字列を配列の定数で何度も写すとパース中に大量のメモリを使うため。超えると SHK-C002 とする。
- 要素を 1 つも持たない配列（`[]`、`[[]]`）は「array const 'XS' holds no element; an array const needs at least one, so write `[]` where the empty array is used」（SHK-C001）とする。使う場所は配列リテラルになり、要素の型をそこで推論するためである。
- 配列の定数はパターンに書けない。「array const 'XS' cannot be a pattern; compare in a guard: `xs if xs == XS`」（SHK-P001）とする。
- 最上位、関数の本体（[ADR 0140](0140-positional-structs-slices-and-selective-imports.md)）、`pub const` と他のモジュールからの参照、`pub import`（[ADR 0167](0167-selective-reexports.md)）は、スカラーの定数と同じである。

### 意味

- 使う場所は配列リテラルになり、どこで使っても同じ値である。値の意味論は通常の配列と同じで、`let mut copy = PRIMES` で写した変数を変えても定数は変わらない。
- 総称トレイトの既定の本体（[ADR 0161](0161-generic-traits.md)）で配列の定数を使うと、インスタンスごとに要素の型を読む。`Array[T]` を返す既定の本体は、`T = U8` のインスタンスと `T = Int` のインスタンスで、同じ定数の要素をそれぞれの幅で読む。
- 定数には代入できない。`PRIMES[0] = 1` と `LIMIT = 5` は、従来の「unknown name」ではなく「'PRIMES' is a const, which cannot be assigned or updated; copy it into a variable to change the copy: `let mut copy = PRIMES`」（SHK-T004）とする。スカラーの定数も同じ診断になる。
- 接尾辞のない `Int` の要素は、スカラーの `Int` の定数と同じく、使う場所の期待される型の幅を取る（`let small: Array[U8] = PRIMES`）。使う場所ごとに要素に別の合成の位置（`Span::SYNTHETIC` 以降）を与えるので、ある場所の幅が別の場所に影響しない。合成の位置の診断は使う場所を指す。

### 一度だけ作る

置き換えた配列リテラルの位置を `Program::constant_arrays` に記録し、各バックエンドはその位置の配列を一度だけ作る。型引数を持つトレイトの既定の本体を具体化ごとに複製するとき（[ADR 0161](0161-generic-traits.md)）は、移した位置も記録する。

- インタープリター: 実行環境（`Vm`）ごとに、位置から値への表に作った配列を保持し、2 回目からはその値（参照を数える共有のバッファ）を返す。更新は従来どおり共有を見て写す。数値ループの高速経路も同じ表を使い、配列を読み取り専用の登録として読む。
- JavaScript: `(constantArrays[i] ??= array([...]))` として、最初の評価で作る。共有した配列は所有の印（`OWNED`）を持たないので、`let mut` の変数を更新すると従来どおり最初に写す。
- ネイティブ AOT と WASM AOT: 使う場所ごとのスレッドローカルな `OnceCell` に保持する。値の表現（`V`）では参照を数える共有のバッファ、direct 経路では `Rc<Vec<_>>` で、更新は `Rc::make_mut` が写す。

## 理由

置き換えの仕組み（構文解析の時点の評価）をそのまま使うと、型検査器と 4 つのバックエンドは配列リテラルを扱うだけで済み、モジュールをまたぐ定数も従来の経路を通る。ADR 0150 の懸念（使うたびに配列を作る）は、置き換えた位置を記録して各バックエンドが一度だけ作ることで解消する。配列の値はどのバックエンドでも共有と写しの規則を持つので、共有した配列を返しても値の意味論は変わらない。

空の配列を拒否するのは、使う場所が配列リテラルである以上、要素がないと型を推論できないためである。宣言の型を使う場所に運ぶ仕組みは、この用途のためだけには加えない。

## 費用

1,000 要素の `Array[Int]` の定数を、1,000,000 回の `while` の中で `TABLE[i % 1000]` と読んで足す例を、リリースビルドの `shiki run` で計った（JavaScript は Node.js での実行、ネイティブは生成した実行ファイルだけの時間）。比較として、ループの前に `let table = TABLE` と一度だけ束縛した版も計った。

| バックエンド | 定数を直接読む | ローカル変数に束縛して読む |
| --- | --- | --- |
| インタープリター | 0.034 秒 | 0.039 秒 |
| JavaScript | 0.103 秒 | 0.118 秒 |
| ネイティブ（direct 経路） | 0.007 秒 | 0.006 秒 |

どのバックエンドでも、定数を直接読む費用はローカル変数と同じである。インタープリターの数値ループの高速経路（[ADR 0090](0090-fast-closures-and-stencils.md)）は、置き換えた配列リテラルを読み取り専用の登録として扱い、一度だけ作った配列を共有する。一度だけ作る仕組みがない場合、インタープリターは 20,000 回の繰り返しで 7.35 秒（デバッグビルド）かかっていた（繰り返しごとに 1,000 要素の配列を作るため）。高速経路に入らないループでも、配列は一度だけ作る（同じ例を高速経路なしで 3.9 秒）。

## 見送った項目

- 要素のない配列の定数（上記）。
- タプル・構造体・`Map` の定数。定数の評価器は配列とスカラーだけを扱う。
- 配列の定数をパターンに書くこと。配列のパターン（`[2, 3, ..]`）を直接書くか、ガードで比べる。

## 検証

- `tests/conformance/array-constants.shiki` を、インタープリター、ネイティブ、WASM、JavaScript で実行し、同じ出力になることを確かめる。`let mut` の写しの更新が定数と他の使う場所に影響しないこと、使う場所ごとの幅、入れ子の配列、関数の本体の定数を含む。
- `crates/shiki-interpreter/tests/diagnostics.rs` で、上記の診断を確かめる。従来の「for an array, declare a function」を期待していた項目は、配列の定数が書けるようになったため、新しい診断の項目に改めた。
- `crates/shiki-interpreter/tests/packages.rs` で、`pub const` の配列を `pub import` の連鎖を通して使えることを確かめる。
