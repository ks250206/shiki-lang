# 0252 — 外へ出ない `local` 束縛とゼロコピーのビュー `Slice[T]`・`StrView`

採用。対象は構文解析（文脈キーワード `local`）、型検査器（型 `Slice[T]`・`StrView`、ビューのメソッド、`local` の脱出検査と `SHK-T016`、`@no_alloc` の許可範囲）、インタプリタ・ネイティブ・WASI・JavaScript の実行時処理、`shiki fmt`・LSP・VS Code の文法。`local` は予約語ではなく、`Slice` と `StrView` は Edition 2026 の prelude の型でも名前でもないので、Edition 2026 の予約語・型・値・メソッドのシグネチャは変わらず、既存のプログラムの意味も変えない（`shiki compat --against specification/edition-2026.json` は `"compatible": true`）。Issue #451。

## 背景

字句解析、CSV の行の分割、検索のような処理は、入力の一部分を読むたびに `substring` や `slice` で新しい `String`・`Array` を作っていた。値は不変で共有されるので（[ADR 0227](0227-shared-text-and-slices.md)）、部分を指す値は元の記憶域を共有したまま範囲だけを持てば足りる。また、ある値が関数やブロックの外へ出ないことを型で示せれば、処理系はその値を参照カウントで共有せずにスタックや借用で扱える。OxCaml の `local` モードはこの「外へ出ない」ことを、所有権やライフタイムの注釈なしに推論と少数の注釈で保証する。本 ADR はこの 2 つを組み合わせる。

- ゼロコピーのビュー `Slice[T]` と `StrView` は、`Array[T]` と `String` の範囲を、要素もバイトも複写せずに表す読み取り専用の値である。
- `local` を付けた引数と `let` の束縛は、その値と、そこから借りた値（ビューの部分、クロージャーの捕捉、それらを含む構造体やタプル）が、宣言したスコープの外へ出ないことを型検査器が示す。

## 構文

```shiki
fn count_words(local text: StrView) -> Int {
  let local words = text.split_whitespace()
  words.len()
}

fn main() effects { Console } {
  let line = "  alpha beta  gamma "
  let local view = line.as_view().trim()
  let local mut rest = view
  println((count_words(view), rest.len()))
  rest = rest.view(6, rest.len())
  println(rest)
}
```

- 引数は `local 名前: 型`、`local self: Self` と書く。`let local 名前 = 式` と `let local mut 名前 = 式` は単一の名前を束縛する（パターンと `let ... else` は取らない。`SHK-P001`「`let local` binds a single name; it takes no `else` branch」）。
- `local` は予約語ではなく文脈キーワードである。引数と `let` の位置で、直後に予約語でない識別子（`let` では `mut` も）が続くときだけ修飾子として読む。`let local = 1`、`fn f(local: Int)`、`local + 1` は従来どおり `local` という名前を使う。
- 整形はトークンを保ち、`local` と名前の間に空白 1 つを置く。LSP は `local` をキーワードとして、`Slice`・`StrView` を型として、ビューのメソッドを受け手の型に応じて補完する。VS Code の文法は、識別子と `:`・`=`・`,`・`)` が続く `local` だけを強調する。
- `async fn`、`generator fn`、`extern "C" fn` の引数は `local` にできない（タスク・ジェネレーター・外部コードが呼び出しより長く生きるため）。`SHK-T016`「parameter 'v' of async function 'f' cannot be local: the task outlives the call」。

## ビューの型と操作

`Slice[T]` は `Array[T]` の要素 `lo..<hi`、`StrView` は `String` の文字（Unicode スカラー値）`lo..<hi` を表す。どちらも元の値の記憶域を共有し、作る・狭める・切り詰める・分割する操作は要素もバイトも複写しない。`to_array()` と `to_string()` だけが、求められた複写を作る（範囲が元の値の全体なら複写せずに共有する）。

| 受け手 | メソッド | 結果 |
| --- | --- | --- |
| `Array[T]` | `as_slice()`、`view(lo, hi)` | `Slice[T]` |
| `String` | `as_view()`、`view(lo, hi)` | `StrView` |
| `Slice[T]` | `len`、`is_empty`、`v[i]`、`get`、`first`、`last`、`contains`、`index_of`、`starts_with`・`ends_with`（引数は `Slice[T]`） | 要素、`Option`、`Bool`、`Int` |
| `Slice[T]` | `view(lo, hi)`、`as_slice`、`slice(lo, hi)`、`v[lo..<hi]`、`split_at(i)` | `Slice[T]`、`Option[Slice[T]]`、組 |
| `Slice[T]` | `iter`、`for x in v`、`to_array`、`to_string` | `Iterator[T]`、`Array[T]`、`String` |
| `StrView` | `len`（文字数）、`byte_len`、`is_empty`、`v[i]`（`Char`）、`get`、`chars`、`for c in v` | |
| `StrView` | `view(lo, hi)`、`as_view`、`slice(lo, hi)`、`v[lo..<hi]`、`trim`・`trim_start`・`trim_end` | `StrView`、`Option[StrView]` |
| `StrView` | `contains`・`starts_with`・`ends_with`、`find`・`rfind`、`strip_prefix`・`strip_suffix`、`split_once`・`rsplit_once`、`split` | 引数は `String`・`StrView`・`Char` のどれでもよい |
| `StrView` | `split_whitespace`、`lines` | `Array[StrView]` |
| `StrView` | `to_string`、`to_int`、`to_f64` | |

- 位置はすべて `String` と同じく文字の位置である。`String` は `v[i]` を持たないが（`get(i)` を使う）、ビューは範囲の確認を済ませた読み取りの核として `v[i]` を持ち、範囲外は `SHK-R007` で止まる。`StrView` の `len` は O(1)、ASCII の文字列の添字は O(1)、そうでない文字列の添字は元の文字列の位置の記憶（ADR 0227）を使う。
- `view(lo, hi)` は範囲が `0 <= lo <= hi <= len` でなければ `SHK-R007`「view lo..<hi out of bounds for length n」で止まる。`slice(lo, hi)` は `None` を返し、`v[lo..<hi]` は配列と同じく範囲外で止まる（[ADR 0140](0140-positional-structs-slices-and-selective-imports.md)）。
- 探索と分割の結果は `String` の同名のメソッドと同じ（`find` は文字の位置、`lines` は `\r\n` を除く、`trim` は Unicode の空白）。結果の部分はすべてビューである。
- 表示は元の型と同じで、`StrView` は文字列として（入れ子では引用符付き）、`Slice[T]` は配列として表示する。`==` は内容を比べ、`StrView` は `<` などで `String` と同じ順序に並ぶ（`sorted` も使える）。`Slice[T]` は `T` が Eq・Display なら Eq・Display を持つ。
- ビューは `Hash` を持たず（Map・Set のキーにならない）、CSV・JSON などのデータ交換の型でもない（`SHK-T011`）。`Send`・`Sync` でもないので、タスク・チャネル・`Cell` には渡せない（`Cell` の中身は `SHK-T007`）。タスクには `to_string()`・`to_array()` の複写を渡す。
- 値は不変なので、ビューが指す範囲が後から変わったり消えたりすることはない。`xs = xs.push(v)` の後もビューは更新前の要素を読む。ビューは元の記憶域全体を保持し続けるので、大きな入力の小さな部分を長く持つ場合は `to_string()`・`to_array()` で複写して元を手放す。
- 範囲の添字がビューにも使えるので、ADR 0140 の SHK-T001 の文は「`x[lo..<hi]` works on Array, String, Slice and StrView only」に、ADR 0106 の反復の文は「loop over a range, an Array or a view」に改める。
- `Slice` と `StrView` は Edition 2026 の prelude の型ではなく、`SOA_METHODS` と同じく互換性の記録の外に置く。利用者が同名の型を宣言すれば、その型が優先する。

## `local` の脱出検査

型推論の後、`@no_alloc`（[ADR 0106](0106-no-alloc.md)）と同じく検査済みの AST を走査する。`shiki check`・`run`・`build`・`test` と LSP は同じプログラムを拒否し、エディターはすべての違反を受け取る。

各式は「大域」か、借りている `local` 束縛の「領域」（宣言したブロックの深さ。引数は 0）を持つ「局所」のどちらかである。

- 値が借用を含みえない型（数値・`Bool`・`Char`・`String`、それらの配列・`Option`・`Map`・タプル、ビューや関数を含まない構造体と列挙型）なら、常に大域である。`v.len()`、`v.to_string()`、`v == w` は `local` の値から離れる。
- `local` 束縛を読む式は局所である。`local` でない `let`、パターンの束縛、`for` の変数は初期化式の状態を受け継ぐ。`let local` の初期化式が大域なら、その束縛は宣言したブロックの領域を持つ。
- 組み込みのメソッド、演算子、添字、フィールド、構築（構造体・タプル・列挙型・配列）、`if`・`match` の分岐の値は、局所の部分を含めばその中で最も短い領域を持つ。組み込みのメソッドに渡したクロージャーの引数は受け手の要素を借りる。
- 利用者の関数とメソッドの呼び出しの結果は大域である。関数は `local` の引数を返せないため、結果が引数を借りることはない。

次の場所に局所の値が来ると `SHK-T016` とする。

| 場所 | 診断の文 |
| --- | --- |
| 関数の `return` と本体の末尾、`?` が返すエラー | `local 'xs' cannot be returned from 'first': a local value must not outlive the call` |
| 宣言したブロックの外へ出るブロック・`loop` の値 | `local 't' escapes the block that declares 't'` |
| `local` でない変数への代入（要素・フィールドを含む） | `... cannot be stored in 'out', which is not local; declare it with `let local mut out`` |
| より長く生きる `local` 変数への代入 | `local 't' cannot be stored in 'keep', which outlives 't'` |
| `local` でない引数・`self` | `local 'v' is passed to parameter 'v' of 'keep', which is not local; declare it `local v`` |
| 関数値・フィールドの関数・作用の操作・`Cell` などの共有値のメソッド・`yield` | `... is passed to a function value, which cannot promise to keep it local` など |
| 利用者の型の標準トレイトの実装（`==`・`+`・`Display` など、ADR 0104） | `... is passed to a user implementation of a standard trait, whose parameters are not local` |

- クロージャーは捕捉した `local` 束縛を借りる。クロージャーが外から借りた値を返すことは許し、クロージャーの中で宣言した `local` 束縛を返すことは拒否する。局所のクロージャーを呼んだ結果は局所である。
- トレイトのメソッドの引数が `local` なら、実装も同じ引数を `local` にする（`SHK-T016`「method 'M.measure' implements 'Measure.measure', whose parameter 'v' is local, so it must be declared `local v` too」）。型の制約やトレイトオブジェクトを通した呼び出しは、トレイトの宣言の `local` を使う。実装が宣言より多くの引数を `local` にするのは構わない。
- 検査は流れに依存しない保守的なもので、偽陽性は `to_string()`・`to_array()` の複写か、受け手の宣言に `local` を足して解消する。`local` は検査だけで、実行結果を変えない。

## `@no_alloc` との関係

ビューを作る・狭める・切り詰める操作は新しいヒープの値を作らないので、`@no_alloc` の本体で使える。`Array` の `as_slice`・`view`、`String` の `as_view`・`view`、`Slice[T]` の `as_slice`・`view`・`contains`・`starts_with`・`ends_with`、`StrView` の `as_view`・`view`・`trim`・`trim_start`・`trim_end`・`contains`・`starts_with`・`ends_with`、ビューの `len`・`is_empty`・`byte_len`、添字 `v[i]`、`for x in v`、`StrView` どうし・`String` どうしの比較、スカラーの `Slice` どうしの比較を許す。`Option` や配列を返す `get`・`find`・`split` などは、従来の規則どおり割り当てとみなす。文字列リテラルの引数も従来どおり拒否するので、`@no_alloc` の計算核は `Char` やビューの引数で探索する。

```shiki
@no_alloc
fn spaces(local text: StrView) -> Int {
  let mut n = 0
  for c in text.trim() {
    if c == ' ' { n += 1 }
  }
  n
}

@no_alloc
fn sum(local xs: Slice[Int]) -> Int {
  let mut s = 0
  for x in xs { s += x }
  s
}

fn main() effects { Console } {
  println(spaces(" a b c ".as_view()))
  println(sum([1, 2, 3, 4].view(1, 3)))
}
```

## 値の更新と移動

ビューは解放に副作用のない値で、最後の使用で移動する（[ADR 0105](0105-uniqueness-inference.md)）。`Slice[T]` は元の配列の記憶域を共有する値として数えるので、ビューが生きている間に元の配列を `push` などで更新すると記憶域を複写し、`shiki build --explain` はそのコピーを共有として報告する。

## ターゲットごとの実装

- インタプリタ・ネイティブ・WASI は同じ実行時処理を使う。`Slice[T]` は配列の記憶域（`Arc`）と範囲、`StrView` は文字列の記憶域とバイト範囲・文字の位置と数を持ち、`Value` の大きさ（48 バイト以下）を変えない。オフセットは 32 ビットで、4 GiB を超える文字列のビューは `SHK-R007` で止まる。
- ネイティブとインタプリタは、局所変数のビューのメソッドと添字を借用のまま実行し、参照カウントを増減しない。
- JavaScript では `StrView` を JavaScript の文字列とし（エンジンは切り出した文字列と元の文字列で記憶域を共有する）、`StrView` のメソッドは `String` の同名のメソッドを使う。`Slice[T]` は元の配列と範囲を持つオブジェクトで、表示・比較・反復・添字は配列と同じ結果を返す。
- `tests/conformance/local-views.shiki` を 4 ターゲットで同じ出力に照合する。

## 採らなかったもの

- 書き換えられるビュー（`MutableView`）、関数がビューを返すための領域の注釈（OxCaml の `exclave`）、`local` の値のスタック割り当てそのもの。`local` はこれらの前提となる検査だけを定める。
- `String` の探索メソッドが `StrView` の引数を受け取ること。`v.to_string()` か、受け手を `as_view()` にして探索する。
- ビューの `Hash`、データ交換、タスクへの受け渡し。複写の費用が見えるように、`to_string()`・`to_array()` を明示する。

## 検証

- `crates/shiki-interpreter/tests/local_views.rs`: 構文（文脈キーワードとしての `local`、整形）、脱出の拒否と位置、許可される借用、`@no_alloc`、トレイトの実装の検査、ビューの API と境界。
- `crates/shiki-cli/tests/local_views.rs`: `shiki check --format json`、`shiki explain SHK-T016`、LSP の補完。
- `tests/conformance/local-views.shiki`: インタプリタ・ネイティブ・WASI・JavaScript の出力の一致。
