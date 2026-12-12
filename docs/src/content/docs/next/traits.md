---
title: トレイトとメソッド
description: trait と impl でメソッドの仕様と実装を定義し、型パラメータに制約を付けます。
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
