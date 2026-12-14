# ADR 0140 — タプル構造体、範囲の添字、名前を選ぶ import ほかの構文の追加

採用。対象は構文解析器、リンカー、定数の評価、型検査器、インタープリター・ネイティブ AOT・WASM AOT が共有する値の実装と JavaScript の実行時ライブラリ。新しい予約語は追加しない。Issue #216 に対応する。

```shiki
struct Pixel(Int, Int)
struct Marker
struct Point { x: Int, y: Int }

fn main() effects { Console } {
  const LIMIT: U8 = 200
  let x = 1
  let y = 2
  let mut p = Pixel(3, 4)
  p.0 = 30
  let mut t = (1, "a")
  t.1 = "b"
  let o = Some(5)
  if let Some(n) = o && n > 2 {
    println((p, Marker, Point { x, y }, t, n, LIMIT))
  }
  println(([1, 2, 3, 4][1..<3], "héllo"[1..=2], ('a'..='c').collect(), (254u8..=U8.MAX).collect()))
}
```

```text title="実行結果"
(Pixel(30, 4), Marker {}, Point { x: 1, y: 2 }, (1, "b"), 5, 200)
([2, 3], "él", ['a', 'b', 'c'], [254, 255])
```

## 決定

### タプル構造体とユニット構造体

- `struct P(Int, Int)` はフィールド `0`、`1`、… を持つ通常の構造体である。`P(1, 2)` は `P { 0: 1, 1: 2 }`、パターン `P(x, 0)` はフィールドのパターンとして読み、`p.0` で読み書きする。フィールドの公開範囲は構造体と同じ。ジェネリクス、`impl`、トレイト、`@derive` は通常の構造体と同じに使える。`@bitfield` と `@packet` には使えない。
- `struct U` は `struct U {}` と同じ型で、式とパターンの `U` が `U {}` を表す。
- それらの型の `impl` の中では、`Self(0, 0)`、パターンの `Self(a, b)`、値の `Self` が型名と同じ意味になる。
- 構文解析器はファイル内の宣言を先に調べて、この読み方をする名前を決める。他のモジュールの `geo.P(1, 2)`、`geo.U`、パターンの `geo.P(x, y)` はリンカーが同じ形に直す。
- 表示はタプル構造体が `P(1, 2)`、ユニット構造体が `U {}`（空の構造体と同じ）。JSON などの直列化はフィールド名 `"0"`、`"1"` の通常の構造体として扱う。

### 式と文

- **フィールド名の省略**: 構造体リテラルの `P { x, y }` は `P { x: x, y: y }`。パターンの省略記法と揃える。
- **`if let` / `while let` の連鎖**: `if let P = v && c1 && c2` は値の後の最初の `&&` 以降を、パターンが束縛した名前の見えるガードとして読む（`match v { P if c1 && c2 => ..., _ => else 側 }`）。値そのものに `&&` を使うときは括弧で囲む（`if let false = (a && b)` は `a && b` 全体を照合する）。従来 `if let true = a && b` は `a && b` を照合していたが、今後は `a` を照合して `b` をガードにする。
- **タプルの要素への代入**: `t.0 = v`、`t.1 += 1`、`s.pair.0 = v`、`ts[i].0 = v` を受け付ける。構造体のフィールドへの代入と同じく、変数が持つ値だけを変える。
- **範囲の添字**: `xs[lo..<hi]` と `xs[lo..=hi]` は配列の `slice`、文字列の部分文字列（Unicode スカラー値の位置）を返す。範囲が値の外なら添字の範囲外と同じく実行を止める（SHK-R003「slice range out of bounds」）。`Option` で受け取る `xs.slice(lo, hi)` と `s.substring(lo, hi)` は従来どおりで、文字列の `s.slice(lo, hi)` を `substring` の別名として加えた。両端の省略（`xs[1..]`）は採らない。範囲の外を空や切り詰めとして扱うと、添字との一貫性がなくなり誤りを隠すため。`xs[lo..=hi]` の上端は `hi.saturating_add(1)` として扱うので、`xs[0..=Int.MAX]` も桁あふれ（SHK-R001）ではなく範囲外（SHK-R003）になる。
- 範囲の添字は配列（固定長を含む）と文字列だけに組み込みで使える。それ以外の型（`Map` や利用者の型）は、利用者が `slice` メソッドを定義していても `x[lo..<hi]` には使わず、SHK-T001「cannot slice Map[Int, Int] with a range; `x[lo..<hi]` works on Array and String only」とする。添字の構文を利用者の型に開く仕組み（`Index` に相当するトレイト）は設けていないため、明示的な `x.slice(lo, hi)` を呼ぶ。
- **文字と固定幅整数の範囲**: `'a'..='e'` は間の Unicode スカラー値（サロゲートを除く）、`0u8..<10u8` はその型の値を順に返すイテレーターである。上限が型の最大値でも桁あふれせずに止まる。`rev()` は範囲を溜め込まずに上端から下るので、`(0u64..=U64.MAX).rev().take(2)` もすぐに終わる。

### 宣言

- **名前を選ぶ import**: `import geo.shapes.{Point, origin, LIMIT}` は選んだ型、関数、定数、トレイトをモジュール名なしで使えるようにする。モジュール自体の別名は作らない（同じモジュールを `import geo.shapes as gs` で別に読み込める）。列挙型を選ぶと列挙子は `Dir.North` と書ける。選んだ型の関連関数（`Holder.new()`、`Dir.all()`）と、名前付きのフィールドを持つ列挙子（`Shape.Rect { w: 5 }`）もそのまま使える。波括弧の中は改行してよく、最後の名前の後にカンマを置いてよい（`fmt` はその配置を保つ）。同じモジュールから二度選んでもよく（`import geo.{A}` と `import geo.{B}`）、選んだ名前を合わせたものになる。波括弧の中での別名（`import geo.{Pt as P}`）は SHK-P001 とし、モジュールの別名を使うか名前をそのまま読み込むよう案内する。同じファイルの宣言や他の import と名前が重なると SHK-N002、非公開の名前は SHK-N004、存在しない名前は SHK-N001。lint と LSP は選んだ名前ごとに使用を調べ、使っていない名前だけを SHK-W005 とする（クイックフィックスはその名前を波括弧から削除し、すべて未使用なら行全体を削除する）。
- **関数の中の `const`**: ブロックの中の `const N: T = e` は、モジュールの定数と同じ規則でコンパイル時に評価し、ブロックの終わりまで使える。ADR 0124 の「関数の中では let を使う」という SHK-P001 は、この決定で置き換える。型を省いた `const N = 3` は、モジュールでもブロックでも SHK-P001「a const needs its type」とする。
- **固定幅整数の定数**: `const MASK: U8 = 0x0F` のように定数の型に固定幅整数を使える。初期化式は `Int` として評価してから型の範囲を検査し（範囲外は SHK-T001）、`18446744073709551615u64` のような接尾辞付きリテラルはそのまま使える。固定幅整数どうしの演算を含む初期化式は受け付けない。
- **newtype の基底型**: `newtype Ids = Array[Int]`、`newtype Pair = (Int, String)`、`newtype MaybeName = Option[String]` のように、スカラー以外の組み込み型も基底型にできる。利用者の構造体や列挙型を基底型にすることは従来どおり拒否する（構造体で包む）。
- **refinement の型別名**: 透過的な別名は述語を検査する場所を持たないため、`type X = Int where ...` は SHK-P001 とし、`newtype X = Int where ...` と `X.try_from(v)` を案内する。EBNF から `type` の `where` を削除した。

## 見送った項目

- 型引数を明示したメソッド呼び出し `b.map[String](f)`、型の具体化 `Box[Int].of(3)`、総称関数を値として具体化する `id[String]`。従来どおり、型注釈で決める案内の診断を出す。
- 選んだ名前の再公開（`pub import`）。
- 配列の定数（`const XS: Array[Int] = [...]`）。定数は使用箇所をリテラルで置き換える仕組みのため、配列には `fn` か `let` を使う。

## 互換性

以前は構文エラーや型エラーだったプログラムが通る。`if let P = a && b` の意味が変わる（上記）。そのほかの既存のプログラムの動作は変わらない。

## 試験

`tests/conformance/syntax-additions.shiki` をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-interpreter/tests/packages.rs` の `selective_imports_and_positional_structs` が名前を選ぶ import、他のモジュールのタプル構造体とユニット構造体、診断を、`selected_names_keep_variants_and_associated_functions` が選んだ型の列挙子と関連関数、複数行と二度の import を、`crates/shiki-cli/tests/lsp.rs` と `development.rs` が選んだ名前ごとの未使用の判定と、タプル構造体の名前の参照を、`tests/conformance/review-regressions.shiki` が括弧で囲んだ `&&`、`Self` の構築とパターン、`..=` の上端を、`semantics.rs` がタプルの要素への代入の型検査を確かめる。
