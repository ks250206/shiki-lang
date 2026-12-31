---
title: 構造体と列挙型
description: struct で複数の値をまとめ、enum で状態ごとに異なるデータを表します。
---

## 構造体を作る

`struct` は名前の付いたフィールドをまとめる型です。作成時にすべてのフィールドを一度ずつ指定します。フィールドは `値.名前` で読み取ります。

```shiki title="point.shiki"
struct Point {
  x: Int,
  y: Int,
}

fn norm2(p: Point) -> Int {
  p.x * p.x + p.y * p.y
}

fn main() effects { Console } {
  let p = Point { x: 3, y: 4 }
  println(norm2(p))
}
```

```text title="実行結果"
25
```

フィールドが同じでも、別の名前で宣言した構造体は異なる型です。構造体は値として渡され、変数に新しい値を代入しても以前の値を持つほかの変数には影響しません。

## フィールド名を省略して作る

フィールドと同じ名前の変数があれば、`Point { x, y }` のように `: 値` を省略できます。`Point { x: x, y: y }` と同じ意味で、省略しないフィールドと混ぜて書けます。

```shiki
struct Point { x: Int, y: Int }

fn main() effects { Console } {
  let x = 3
  let y = 4
  println(Point { x, y })
  println(Point { y, x: 0 })
}
```

```text title="実行結果"
Point { x: 3, y: 4 }
Point { x: 0, y: 4 }
```

## タプル構造体とユニット構造体

`struct Meters(F64)` のように丸括弧で型だけを並べると、フィールドに名前のない構造体（タプル構造体）になります。`Meters(2.5)` で作り、`m.0` で読み、`Meters(x)` のパターンで分解します。`struct Marker` のように本体を書かない構造体はフィールドを持たず、`Marker` と書くだけで値になります。

```shiki
struct Pixel(Int, Int)
struct Labeled[T](T, String)
struct Marker

fn axis(p: Pixel) -> String {
  match p {
    Pixel(0, y) => format("y {}", y),
    Pixel(x, _) => format("x {}", x),
  }
}

fn main() effects { Console } {
  let mut p = Pixel(3, 4)
  println((p, p.0 + p.1, axis(Pixel(0, 7))))
  p.0 = 10
  let Pixel(a, b) = p
  println((a, b, Labeled(1.5, "m"), Marker))
}
```

```text title="実行結果"
(Pixel(3, 4), 7, "y 7")
(10, 4, Labeled(1.5, "m"), Marker {})
```

タプル構造体のフィールドは `0`、`1`、... という名前の通常のフィールドです。`impl` やトレイトの実装、`@derive` も通常の構造体と同じように使えます。表示は `Pixel(3, 4)` です。ユニット構造体は `struct Marker {}` と同じ型で、`Marker {}` と表示します。詳しくは [ADR 0140](https://github.com/ks250206/shiki-lang/blob/main/specification/0140-positional-structs-slices-and-selective-imports.md) にあります。

## フィールドを書き換える

`let mut` で宣言した変数では、`p.x = 値` でフィールドを書き換えられます。`+=`、`-=`、`*=`、`/=`、`%=` も使えます。`s.origin.x` のように入れ子のフィールドや、`s.points[1].y` のように配列の要素を経由した場所にも代入できます。

```shiki title="shape.shiki"
struct Point { x: Int, y: Int }
struct Shape { origin: Point, points: Array[Point] }

fn main() effects { Console } {
  let mut s = Shape { origin: Point { x: 0, y: 0 }, points: [Point { x: 1, y: 1 }, Point { x: 2, y: 2 }] }
  let before = s
  s.origin.x = 5
  s.points[1].y *= 10
  println(s)
  println(before)
}
```

```text title="実行結果"
Shape { origin: Point { x: 5, y: 0 }, points: [Point { x: 1, y: 1 }, Point { x: 2, y: 20 }] }
Shape { origin: Point { x: 0, y: 0 }, points: [Point { x: 1, y: 1 }, Point { x: 2, y: 2 }] }
```

タプルの要素も `t.0 = 値` や `t.1 += 1` で書き換えられます。`s.pair.0` のように構造体のフィールドを経由する場所や、`ts[1].0` のように配列の要素を経由する場所も同じです。

代入は変数 `s` が持つ値だけを変えます。代入前にコピーした `before`、関数に渡した値、`for` で走査中の配列には影響しません。`let` で宣言した変数への代入は `SHK-T004` です。

左辺の添字は左から順に評価し、そのたびに範囲を確かめます。次に複合代入なら古い値を読み、最後に右辺を評価して書き込みます。範囲外の添字は右辺を評価する前に `SHK-R007` で止まり、値は変わりません。

### Map の要素を書き換える

`Map` では添字の位置にキーを書きます。`m[k] = v` は、キーがあれば値を置き換え、なければ加えます。`m[k] += v` と `m[k] .= push(x)` は今ある値を更新します。

```text title="map-updates.shiki"
struct Shelf { name: String, stock: Map[String, Int] }

fn count(words: Array[String]) -> Map[String, Int] {
  let mut counts: Map[String, Int] = Map.new()
  for w in words { counts = counts.update_or(w, 0, fn(n) { n + 1 }) }
  counts
}

fn main() effects { Console } {
  let mut s = Shelf { name: "A", stock: Map.new() }
  s.stock["pen"] = 3
  let before = s
  s.stock["pen"] += 2
  s.stock["ink"] = 1
  println((before.stock, s.stock))

  let mut lines: Map[String, Array[Int]] = Map.new()
  for (i, w) in ["a", "b", "a"].iter().enumerate() {
    if !lines.contains_key(w) { lines[w] = [] }
    lines[w] .= push(i + 1)
  }
  println((lines, count(["a", "b", "a"])))
}
```

```text
(Map{"pen": 3}, Map{"ink": 1, "pen": 5})
(Map{"a": [1, 3], "b": [2]}, Map{"a": 2, "b": 1})
```

- `+=` や `.=`、`m[k].x = v` のように今の値を使う代入は、キーがなければ `SHK-R007`（`key ... not found in Map`）で止まります。加えるのは最後の添字への `=` だけです。
- 値を読むときは `m.get(k)` を使います。`m[k]` を読むと `SHK-T001` です。キーがないことを `Option` で扱うためです。
- 最初の 1 回も同じ計算をしたいときは `update_or(k, 初期値, f)` を使います。`upsert(k, 初期値, f)` は、キーがないと `f` を呼ばずに初期値をそのまま入れます。`upsert(w, 0, fn(n) { n + 1 })` で数えると 1 回分足りません。

キーと添字の評価順は配列と同じです。詳しくは [ADR 0355](https://github.com/ks250206/shiki-lang/blob/main/specification/0355-map-element-update-syntax.md) にあります。

## 一部のフィールドだけ変えた値を作る

`Point { y: 0, ..p }` は、`y` だけを `0` にし、残りのフィールドを `p` からコピーした新しい値を作ります。`p` 自身は変わりません。`..` の後の値は作る構造体と同じ型でなければなりません。総称型では型引数も一致させます。

```shiki title="update.shiki"
struct Point { x: Int, y: Int }

fn main() effects { Console } {
  let p = Point { x: 3, y: 4 }
  let q = Point { y: 0, ..p }
  println((p, q))
  println(Point { ..q } == q)
}
```

```text title="実行結果"
(Point { x: 3, y: 4 }, Point { x: 3, y: 0 })
true
```

指定したフィールドをソースの順に評価し、最後に `..` の後の値を評価します。同じフィールドを 2 回書くと `SHK-N002`、存在しないフィールドは `SHK-N001` です。

フィールドの代入 `p.x = v` は `p = Point { x: v, ..p }` と同じ規則に従います。

- `invariant` を持つ構造体のフィールドは代入できません（`SHK-T012`）。更新構文は新しい値の条件を確かめ、満たさなければ `SHK-R004` で停止します。`Err` で受け取るときは [`try_from`](../checked-records/) を使います。
- ほかのモジュールの構造体に非公開フィールドが 1 つでもあれば、そのモジュールの外ではフィールドを代入できません。更新構文で非公開フィールドをコピーすることもできません（`SHK-N004`）。
- [アフィン構造体](../typestate/)を更新構文で作れるのは定義したモジュールの中だけです。`..t` の後で `t` は使えなくなります。`let mut` にはコピーできる値しか置けないので、アフィン構造体のフィールドは代入できません。
- タプルの要素は代入できません。新しいタプルを作ります。

## 設定をつなげて書くメソッドの名前

メソッドには、同じ構造体のフィールドと同じ名前を付けられません（`SHK-T007`）。フィールドとメソッドは 1 つの名前の表に入ります。関数を持つフィールドは `c.on_done(3)` のように直接呼べるので、同じ名前を許すと、この式がフィールドの関数とメソッドのどちらを呼ぶのか決まりません。

設定をつなげて書くときは、値を設定するメソッドに `with_` を付けます。更新構文を使うと、残りの設定をそのまま引き継げます。

```shiki title="command.shiki"
struct Command { url: String, key: String, on_done: fn(Int) -> Int }

fn get(url: String) -> Command { Command { url, key: "", on_done: fn(n: Int) { n } } }

impl Command {
  fn with_key(self: Self, key: String) -> Command { Command { key, ..self } }
  fn with_done(self: Self, on_done: fn(Int) -> Int) -> Command { Command { on_done, ..self } }
}

fn main() effects { Console } {
  let c = get("/items").with_key("a").with_done(fn(n: Int) { n + 1 })
  let done = c.on_done
  println((c.url, c.key, done(3)))
}
```

```text title="実行結果"
("/items", "a", 4)
```

## 列挙型で状態を表す

`enum` は複数の選択肢のどれかひとつを表します。選択肢を作る名前をコンストラクタと呼びます。各コンストラクタには異なる数や型の値を持たせられます。

```shiki title="reading.shiki"
enum Reading {
  Missing,
  Measured(Int),
  Range(Int, Int),
}

fn representative(r: Reading) -> Int {
  match r {
    Missing => 0,
    Measured(value) => value,
    Range(lo, hi) => (lo + hi) / 2,
  }
}

fn main() effects { Console } {
  println(representative(Reading.Range(10, 20)))
}
```

```text title="実行結果"
15
```

`Range(10, 20)` と `Reading.Range(10, 20)` は同じ値を作ります。コンストラクタ名は大文字から始め、関数名と重複しない名前を使います。

同じモジュールの 2 つの列挙型が同じ名前のコンストラクタを持つこともできます。その名前は式でもパターンでも型名で修飾して書きます。修飾せずに書くと、どの列挙型か決まらないため `SHK-N001` になり、書き方の候補が示されます。表示は修飾しない名前です。

```shiki title="shared.shiki"
enum Color { Red, Green }
enum Light { Red, Yellow }

fn stop(l: Light) -> Bool {
  match l {
    Light.Red => true,
    Light.Yellow => false,
  }
}

fn main() effects { Console } {
  println((Color.Red, Light.Red, stop(Light.Red)))
}
```

```text title="実行結果"
(Red, Red, true)
```

## 再帰的なデータ

木の枝には同じ型の部分木を持たせられます。葉から値を集める関数も、木の構造に合わせて再帰的に書けます。

```shiki
enum Tree { Leaf(Int), Branch(Tree, Tree) }

fn sum(t: Tree) -> Int {
  match t {
    Leaf(n) => n,
    Branch(l, r) => sum(l) + sum(r),
  }
}

fn main() effects { Console } {
  println(sum(Branch(Leaf(3), Leaf(5))))
}
```

```text title="実行結果"
8
```

## 関連するコレクション型（`EnumMap`・`Soa`）

ペイロードを持たない列挙型の全列挙子をキーにする全列挙子マップ `EnumMap[E, T]` やビットセット集合 `EnumSet[E]`、および構造体の配列をフィールドごとの列配列で保持する `Soa[T]` については、[Map・Set、優先度付きキューと両端キュー](../../next/collections/) を参照してください。

`--target native --pipeline core` でも、JSON・TOML・YAML では `EnumSet[E]` 型のフィールドを列挙子名の配列に変換します。配列の要素は列挙子の宣言順に並びます。

## 外部パッケージで双方向コーデックを作る

Stage 2 を使い、ライブラリの同じモジュールに公開トレイトとテンプレートを定義します。基本型とコンテナには通常の実装を書きます。[小さな CBOR ライブラリ](https://github.com/ks250206/shiki-lang/blob/main/crates/shiki-cli/tests/derive_cbor/lib.shiki) は `Int`、`Option[A]`、`Array[A]` に対応します。[利用側](https://github.com/ks250206/shiki-lang/blob/main/crates/shiki-cli/tests/derive_cbor/main.shiki) はトレイトと総称関数を取り込みます。

```text
import wire.{CborCodec, encode, decode}

@derive(CborCodec)
struct User { @attr(CborCodec, rename = "id") number: Int }
```

テンプレートの先頭にキーの型と既定のリテラルを書きます。フィールドとバリアントは別に宣言するので、同名のキーにも異なる既定値を指定できます。

```text
pub derive CborCodec for T: CborCodec attributes(field rename: String = "", variant rename: String = "") {
  // ここにトレイトの純粋なメソッドを実装します。
}
```

符号化では `T.fields` を反復し、`f.get(self)` を総称関数に渡します。例の `key(f.name, f.attr.rename)` は指定が空ならフィールド名を使います。復号ではマップ `fields` から値を読み、宣言順に構造体を組み立てます。

```text
Ok(construct(comptime for f in T.fields {
  read[f.Type](fields, key(f.name, f.attr.rename))?
}))
```

`f.Type` は型引数を含む宣言型、`f.type` はそのソース表記の文字列です。`read[A: CborCodec]` はキーを探して `A` の復号関数を呼びます。キーの欠落や型の不一致は通常の `?` で呼び出し元へ返します。

構造体と列挙型の両方に対応するには `by_shape(構造体用の式, 列挙型用の式)` で片方だけを展開します。列挙型の符号化には `match_variants(self, comptime for v in T.variants { ... })` を使います。各分岐で `v.fields` を反復し、`f.value` を符号化します。タグには `v.name` または `v.attr.rename` を使います。復号では `T.variants` を反復して入力タグを比較し、一致したら `Ok(construct(comptime for f in v.fields { ... }))` を返します。単位バリアントのフィールドは 0 個です。位置引数のキーは `"0"` から始まり、名前付き引数は元の名前を保ちます。一致しなければエラーを返します。

属性の値は `String`、`Int`、`Bool` のリテラルです。名前付きフィールドまたはバリアントに、`@derive` と同じ表記のトレイト名で指定します。配置、型、重複はコンパイラが検査します。不変条件や絞り込み条件がある型には `try_from` を使います。このライブラリは名前の変更後にフィールドのキーやバリアントのタグが重複すると、変更しなかった名前との衝突も含めてエラーを返します。整数、ASCII キーの長さ、コンテナの要素数を 0〜23 に制限します。`None` を null にするため、入れ子の `Some(None)` と `None` は区別できません。これらはライブラリの仕様で、標準の derive や `@serde` には影響しません。
