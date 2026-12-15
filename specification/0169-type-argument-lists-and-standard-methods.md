# ADR 0169 — 型引数の並びと標準の型のメソッドの型引数

採用。対象は構文解析器と型検査器。新しい予約語は追加しない。実行時の表現は変わらない（型検査器が既存の形に書き換える）。Issue #216 の「型引数の明示」の残りに対応し、[ADR 0150](0150-explicit-type-arguments-and-builder-hints.md) が見送った「2 つ以上の型引数を角括弧の中に並べる式」と「標準の型のメソッドの型引数」を採用する。

```shiki
struct Pair[A, B] { a: A, b: B }

impl[A, B] Pair[A, B] {
  fn of(a: A, b: B) -> Pair[A, B] { Pair { a: a, b: b } }
  fn map2[C, D](self: Self, f: fn(A) -> C, g: fn(B) -> D) -> Pair[C, D] {
    Pair { a: f(self.a), b: g(self.b) }
  }
}

fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }

fn main() effects { Console } {
  let g = pair[U8, String]
  let p = Pair[U8, String].of(200, "b")
  let q = p.map2[String, Int](fn(x) { x.to_string() }, fn(s) { s.len() })
  let words = [1, 2].iter().map[String](fn(x) { x.to_string() }).collect()
  let total = [1, 2].iter().fold[U8](250, fn(acc, x) { acc.wrapping_add(x.to_u8().unwrap()) })
  println((g(250, "a"), pair[I8, Char](-5, 'c'), q, words, total))
}
```

```text title="実行結果"
((250, "a"), (-5, 'c'), Pair { a: "200", b: 1 }, ["1", "2"], 253)
```

## 背景

ADR 0150 は総称関数の値 `id[String]`、メソッドの型引数 `b.map[String](f)`、型を具体化した関連関数 `Box[U8].of(200)` を採用したが、いずれも型引数を 1 つに限っていた。式の構文に角括弧の中のカンマの並びがなく、`a[i, j]` と書くと構文エラーだったためである。標準の型のメソッド（`xs.iter().map[String](f)`）は、組み込みのメソッドの型が型検査器の中の規則で決まり、宣言された型引数の並びを持たないとして拒否していた。

## 決定

### 構文

- 後置の角括弧の中にカンマで区切った 2 つ以上の項目を書ける（`f[A, B]`）。構文解析器は、これを「型引数の並び」を表す内部の呼び出し（`@type_arguments`）を添字にした木として読み、型検査器が左側に応じて解釈する。1 つの項目は従来どおり添字の木である。
- 項目は型の名前と入れ子の型引数（`first[Pair[Int, String]]`、`pair[Array[U8], Char]`）で書く。

### 型引数の並びと添字の区別

ADR 0150 の 1 つの型引数の規則を広げる。

- 左側が総称の関数・型・メソッドで、角括弧の中がすべて型のときだけ型引数の並びである。総称関数の値（`let g = pair[Int, String]`）、呼び出し（`pair[Int, String](1, "a")`）、型を具体化した関連関数（`Pair[Int, String].of(1, "a")`）、メソッド自身の型引数（`p.map2[A, B](f, g)`）に使える。`impl` の型引数は型の名前の後に、メソッド自身の型引数はメソッドの名前の後に書く。
- それ以外は添字である。添字は 1 つの式なので、`a[0, 0]` は「a list of 2 items in brackets is a list of type arguments, which only a generic function, type or method takes; an index is a single expression (write `a[i][j]` for an array of arrays)」（SHK-T002）とする。
- 型引数はすべて書くかすべて省略する。数が合わないと「pair takes 2 type arguments, found 1; write all of them, or none to infer them」、メソッドでは「method 'map2' takes 2 type arguments of its own, found 1; write all of them, or none to infer them (the impl's come from the receiver)」とする。
- `_` で一部を推論に任せることはできない。「`_` cannot stand for a type argument of pair; write every type argument, or none to infer them all」とする。
- 左側が総称関数で、項目に型でない式があると「pair takes type arguments in brackets, and this is not a type」とする。型引数を持たない関数には「f has no type parameters; remove the type arguments」とする。

### 標準の型のメソッドの型引数

- 標準の型のメソッドにも、メソッド自身の型引数を書ける。`xs.iter().map[String](f)`、`xs.iter().fold[Int](0, f)`、`xs.iter().flat_map[Int](f)`、`xs.iter().try_fold[Int, String](0, f)`、`opt.map[Int](f)`、`opt.and_then[String](f)`、`res.map_err[String](f)` などである。
- 組み込みのメソッドの型引数は、型検査器がそのメソッドの型を作るときに新しく作る型変数を、作る順に並べたものとする（`map` は結果の要素型、`try_fold` は畳み込む値の型と誤りの型）。書いた型をその型変数に結び付けてから引数を検査するので、型引数は検査に使われる。`[1].iter().map[String](fn(x) { x })` は型の不一致、`fold[U8](300, f)` は「integer literal 300 is out of range for U8」になる。
- `flat_map[U](f)` は、コールバックの結果を `Array[U]`、次に `Iterator[U]` として検査する。書いた型でコールバックの中のリテラルを読むので、`xs.iter().flat_map[U8](fn(x) { [200] })` の `200` は `U8` になる。
- 数が合わないと「method 'map' on Iterator[Int] takes 1 type argument, found 2; write all of them, or none to infer them (U)」のように、メソッドの型引数の名前を添えて示す。型引数のないメソッド（`len`）は「method 'len' on Array[Int] has no type parameters」で始まる SHK-T002 とする。
- 実行時の表現は変わらない。型検査器が `xs.map[String](f)` を `xs.map(f)` に書き換えるので、4 つのバックエンドに変更は要らない。

型引数を持つトレイトの既定の本体を具体化するとき（[ADR 0161](0161-generic-traits.md)）は、並べた型引数（`h.pair[T, Int](x, 1)`、`h.id[Two[T, Bool]](v)`）の `T` も具体化の型に置き換える。

## 理由

型引数の並びは、型検査器が左側の宣言を知ってから解釈する。構文解析器は名前の種類を知らないので、カンマの並びを内部の呼び出しとして残し、添字か型引数かの判断を型検査器に任せる。これは ADR 0150 の 1 つの型引数の扱い（添字の木を型検査器が書き換える）と同じで、`a[i]` の意味は変わらない。

型引数を一部だけ書く形や `_` は、どの型引数がどれに当たるかを読み手が宣言と照らし合わせる必要があり、すべて書くかすべて省略するかの二択のほうが誤りが少ない。

標準の型のメソッドは宣言を持たないが、型を作る規則が型変数を決まった順に作るので、その順を型引数の並びとして使える。利用者が書く順は、標準ライブラリの参照に書いたメソッドの型の型変数の順と同じである。

## 見送った項目

- 他のモジュールの型を修飾したままの `geo.Pair[Int, String].of(...)`（ADR 0150 と同じく、選んで取り込む）。
- 型引数の `_` による部分的な推論（上記）。

## 検証

- `tests/conformance/explicit-type-argument-lists.shiki` を、インタープリター、ネイティブ、WASM、JavaScript で実行し、同じ出力になることを確かめる（JavaScript の比較の一覧に加えた）。
- `crates/shiki-interpreter/tests/diagnostics.rs` で、数の誤り、`_`、添字としての `a[0, 0]`、型でない項目、型引数を持たない関数、型を具体化した関連関数の範囲外の値、標準の型のメソッドの型の不一致と範囲外の値を確かめる。従来の「explicit type arguments are supported on methods declared in an impl of a user type」を期待していた項目は、標準の型のメソッドが型引数を受け付けるようになったため、新しい診断の項目に改めた。従来の「pair takes 2 type arguments; ... annotate the binding with its function type」を期待していた項目は、数を示す新しい診断に改めた。
