---
title: トレイトとメソッド
description: trait と impl でメソッドの仕様と実装を定義し、型パラメータに制約を付け、dyn で異なる型の値をまとめます。
---

長方形や正方形のように、計算方法が異なる図形を同じ関数で扱うには、必要な操作を `trait` で宣言します。

[Playground で面積の例を実行する](../../playground/?example=traits)

## 面積を求める

`Area` は、引数として自分自身を受け取って `Int` を返す `area` メソッドを要求します。`Self` は実装する型、`self` はメソッドを呼び出した値です。

```shiki
trait Area {
  fn area(self: Self) -> Int
}

struct Rect { width: Int, height: Int }

impl Area for Rect {
  fn area(self: Self) -> Int { self.width * self.height }
}

impl Rect {
  fn wider(self: Self, n: Int) -> Self {
    Rect { width: self.width + n, height: self.height }
  }
}

fn measure[T: Area](shape: T) -> Int { shape.area() }

fn main() effects { Console } {
  let r = Rect { width: 5, height: 7 }
  println(measure(r.wider(1)))
}
```

```text title="実行結果"
42
```

1. `impl Area for Rect` が長方形の面積を定義します。`self.width` と `self.height` は呼び出した長方形の幅と高さです。
2. `impl Rect` では長方形に固有のメソッドを定義します。`r.wider(1)` は幅を1増やした新しい長方形を返し、元の `r` はそのまま残ります。
3. `measure[T: Area]` の `T` には `Area` を実装した型を渡せます。ここでは幅6、高さ7の長方形なので、結果は `42` です。

## 別の型を追加する

次の例から `struct Square` と `impl Area for Square` だけを元のファイルに追加し、`main` の中で `println(measure(Square { side: 5 }))` を呼ぶと、`25` も表示されます。

```shiki
trait Area { fn area(self: Self) -> Int }

struct Square { side: Int }
impl Area for Square {
  fn area(self: Self) -> Int { self.side * self.side }
}
```

## 実装の検査

`impl Area for Rect` を `impl Rect` に変更すると、`r.area()` は呼び出せても `measure(r)` は `SHK-T007` になります。制約を満たすには `Area` を実装すると明示します。

- メソッド名、引数と戻り値の型、`effects` を宣言に合わせます。実装の不足や重複、同じ型のフィールドとメソッドの名前の重複はエラーです。
- 開発版では `struct` または `enum` を定義したモジュールに `impl` を書きます。固有メソッドの公開には `pub fn` を使います。トレイトのメソッドは `trait` の公開範囲に従います。
- [関連型](../../guide/type-system/)で実装ごとに戻り値の型を指定できます。既定の実装、メソッド固有の追加の型パラメータは今後の拡張です。

## 複数の制約を使う

`+` でつないだトレイトは、すべて実装する必要があります。ここでは要素の型にかかわらず、同じ方法で測定名と件数を取得します。

```shiki
trait Named { fn name(self: Self) -> String }
trait Counted { fn count(self: Self) -> Int }
struct Series[T] { label: String, values: Array[T] }

impl[T] Named for Series[T] {
  fn name(self: Self) -> String { self.label }
}
impl[T] Counted for Series[T] {
  fn count(self: Self) -> Int { self.values.len() }
}

fn summary[S: Named + Counted](s: S) -> (String, Int) {
  (s.name(), s.count())
}

fn main() effects { Console } {
  let data = Series { label: "室温", values: [22.5, 23.0] }
  println(summary[Series[F64]](data))
}
```

```text title="実行結果"
(室温, 2)
```

`Counted` を実装しない型を渡すと `SHK-T007` になります。制約の重複や、複数の制約が提供する同名のメソッドを呼ぶ場合もエラーです。

## 受け手の型引数に制約を付ける

`impl[T: Counted] Counted for Group[T]` は、中身の `T` が `Counted` を実装するときだけ、外側の `Group[T]` も件数を返せるという宣言です。グループを重ねたときも、一番内側まで制約を検査します。

```shiki
trait Counted { fn count(self: Self) -> Int }
struct Samples { xs: Array[Int] }
struct Group[T] { item: T }

impl Counted for Samples {
  fn count(self: Self) -> Int { self.xs.len() }
}
impl[T: Counted] Counted for Group[T] {
  fn count(self: Self) -> Int { self.item.count() }
}
fn count[T: Counted](x: T) -> Int { x.count() }

fn main() effects { Console } {
  let data = Samples { xs: [3, 5, 7] }
  println(count(Group { item: Group { item: data } }))
}
```

```text title="実行結果"
3
```

## 異なる型を 1 つの配列にまとめる

`measure[T: Area]` の `T` は 1 回の呼び出しで 1 つの型に決まるので、円と長方形を混ぜた配列は渡せません。`dyn Shape` は「`Shape` を実装した何らかの型の値」を表す型（トレイトオブジェクト）です。具体的な型を消し、トレイトのメソッドだけを残します。

[Playground で図形の配列を実行する](../../playground/?example=dyn-shapes)

```shiki
trait Shape {
  fn area(self: Self) -> F64
  fn name(self: Self) -> String
}

struct Circle { r: F64 }
struct Rect { w: F64, h: F64 }

impl Shape for Circle {
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
  fn name(self: Self) -> String { "円" }
}

impl Shape for Rect {
  fn area(self: Self) -> F64 { self.w * self.h }
  fn name(self: Self) -> String { "長方形" }
}

fn total(shapes: Array[dyn Shape]) -> F64 {
  let mut sum = 0.0
  for s in shapes {
    sum = sum + s.area()
  }
  sum
}

fn main() effects { Console } {
  let mixed: Array[dyn Shape] = [Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 }]
  for s in mixed {
    println((s.name(), s.area()))
  }
  println(total(mixed))
}
```

```text title="実行結果"
(円, 3)
(長方形, 6)
9
```

1. `let mixed: Array[dyn Shape] = [...]` の注釈があるので、`Circle` と `Rect` の値はそれぞれ `dyn Shape` に変換されます。`Shape` を実装しない型の値を入れると `SHK-T007` になります。
2. `s.area()` は、値の実際の型（ここでは `Circle` か `Rect`）の実装を実行時に選んで呼びます。
3. 注釈がない `[Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 }]` は、これまでどおり要素の型の不一致（`SHK-T001`）です。

型が `dyn Shape` と決まっている場所なら、引数、戻り値、構造体のフィールド、`if` と `match` の分岐でも同じように変換されます。

```shiki
trait Sensor {
  fn read(self: Self) -> F64
}

struct Fixed { value: F64 }
struct Scaled { raw: Int, factor: F64 }

impl Sensor for Fixed {
  fn read(self: Self) -> F64 { self.value }
}

impl Sensor for Scaled {
  fn read(self: Self) -> F64 { self.raw.to_f64() * self.factor }
}

struct Station { name: String, sensors: Array[dyn Sensor] }

fn choose(calibrated: Bool) -> dyn Sensor {
  if calibrated { Scaled { raw: 250, factor: 0.1 } } else { Fixed { value: 20.0 } }
}

fn main() effects { Console } {
  let station = Station { name: "屋上", sensors: [choose(true), choose(false), Fixed { value: 21.5 }] }
  let readings = station.sensors.iter().map(fn(s: dyn Sensor) -> F64 { s.read() }).collect()
  println((station.name, readings))
}
```

```text title="実行結果"
(屋上, [25, 20, 21.5])
```

トレイトオブジェクトでできないこと：

- トレイトにないメソッドとフィールドは使えません。`dyn Sensor` から `Fixed` を取り出す方法もありません。具体的な型ごとに処理を分けたい場合は列挙型と `match` を使います。
- `Array[Circle]` を `Array[dyn Shape]` に直接渡すことはできません。`xs.iter().map(fn(c: Circle) -> dyn Shape { c }).collect()` のように要素ごとに変換します。
- `==`、大小比較、`Map` のキー、`Json` などの変換には使えません。比べたい値はトレイトのメソッドで取り出します。
- [アフィン型](../../guide/typestate/)の値は入れられません（`SHK-T013`）。
- 並行タスクに渡すには `dyn Shape + Send`、共有するには `+ Sync` と型に書きます。変換するときに実際の型が条件を満たすか確かめます。

`dyn` にできるのは、値の型を知らなくても全メソッドを呼べるトレイトだけです。関連型を宣言するトレイトと、`self` 以外の引数や戻り値に `Self` を使うトレイト（`fn merge(self: Self, other: Self) -> Self` など）は `SHK-T007` になります。こうしたトレイトも型パラメータの制約には使えます。詳しい規則は [ADR 0080](https://github.com/ks250206/shiki-lang/blob/main/specification/0080-dyn-trait.md) を参照してください。

`dyn` は型の位置でトレイト名の前に書いたときだけ特別な意味を持ちます。`dyn` という名前の変数や型を使う既存のコードはそのまま動きます。
