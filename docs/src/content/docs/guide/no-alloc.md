---
title: ヒープに割り当てない関数
description: "@no_alloc を付けた関数が、どの実行経路でも文字列や配列などの新しい値を作らないことを型検査で確かめます。"
---

数値計算の内側のループで呼ぶ関数は、呼び出しのたびにヒープへ割り当てると遅くなります。[実行時間・メモリ割り当て](../profile/) の計測は実行した入力についての結果ですが、`@no_alloc` を付けると、すべての実行経路で割り当てないことを型検査器が確かめます。

## 計算核に付ける

```shiki
@no_alloc
pub fn dot(a: Array[F64], b: Array[F64]) -> F64
  requires a.len() == b.len()
{
  let mut s = 0.0
  for i in 0..<a.len() {
    s += a[i] * b[i]
  }
  s
}

// 属性のない呼び出し先も、本体から割り当てないことを推論します。
fn square(x: F64) -> F64 { x * x }

@no_alloc
fn norm(xs: Array[F64]) -> F64 {
  let mut m = 0.0
  for x in xs { m = m.max(x.abs()) }
  square(m).sqrt()
}

fn main() effects { Console } {
  println(dot([1.0, 2.0], [3.0, 4.0]))
  println(norm([-3.0, 2.0]))
}
```

```text title="実行結果"
11
3
```

使えるのは次の操作です。

- 整数・浮動小数点数・真偽値・文字のスカラーの演算と、`x.abs()`、`a.max(b)`、`n.to_f64()` のようなスカラーの組み込みメソッド
- 物理量 `Quantity[F64, U]` の演算・比較・複合代入と、`value()`・`powi(2)` のようなスカラーを返すメソッド（[ADR 0206](https://github.com/ks250206/shiki-lang/blob/main/specification/0206-lossless-widening-and-quantity-no-alloc.md)）。複素数とテンソルは割り当てとみなします
- 変数、フィールド、配列の要素の読み出し。受け取った文字列や配列をそのまま返したり渡したりすること
- `if`、`match`、`while`、`loop`、`for i in 0..<n`、`for x in xs`（`xs` は配列かビュー）
- `len`、`is_empty`、`is_some` のような、既存の値を読んでスカラーを返す組み込みメソッド
- 割り当てない関数とメソッドの呼び出し（再帰も含む）
- ビュー `Slice[T]`・`StrView` を作る・狭める・切り詰める操作（`as_slice`、`as_view`、`view`、`trim`）と、ビューの添字・`len`・`contains`・`starts_with`・`ends_with`（[ゼロコピーのビューと local](../local-views/)）

## 拒否される操作

次の関数は文字列を連結するので、`shiki check`、`shiki run`、`shiki build` のどれでも同じ位置で拒否されます。

```text
@no_alloc
fn label(name: String, n: Int) -> String { name + n.to_string() }
```

```text
error[SHK-T014]: @no_alloc function 'label' may allocate: string concatenation allocates a new String
```

文字列や配列を作る操作（リテラル、連結、`format`、`push`、`concat`）、構造体・タプル・`Some`・`Ok`・`Err` の構築、クロージャーの生成、配列の要素への代入（共有されていればコピーが要るため）、`print` などのホスト呼び出し、関数値の呼び出しは、すべて割り当てとみなします。呼び出し先が割り当てる場合は、呼び出しの位置に割り当てに至る経路と理由が表示されます。

```text
error[SHK-T014]: @no_alloc function 'f' calls 'middle', which may allocate (through 'middle' -> 'helper'): 'Int.to_string' builds a new String
```

## 失敗の伝え方

添字の範囲外、ゼロ除算、`requires` や `assert` の失敗のようなトラップはプログラムを止めるので、そのための割り当ては対象外です。一方、`Err("...")` や `None` はふつうの戻り値なので、めったに通らない経路でも拒否されます。計算核では失敗を `requires` に書くか、NaN や `-1` のような番兵の値で返し、`Result` を作るのは呼び出し側の関数に任せます。

## トレイトを通した呼び出し

型の制約やトレイトオブジェクトを通した呼び出しは、実装を実行時に選びます。トレイトのメソッド宣言に `@no_alloc` を付けると呼び出せるようになり、その代わりにすべての実装に `@no_alloc` が必要になります。

```shiki
trait Shape {
  @no_alloc
  fn area(self: Self) -> F64
}

struct Circle { r: F64 }

impl Shape for Circle {
  @no_alloc
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
}

@no_alloc
fn total[T: Shape](a: T, b: T) -> F64 { a.area() + b.area() }

@no_alloc
fn one(s: dyn Shape) -> F64 { s.area() }

fn main() effects { Console } {
  println(total(Circle { r: 1.0 }, Circle { r: 2.0 }))
  println(one(Circle { r: 1.0 }))
}
```

```text title="実行結果"
15
3
```

値をトレイトオブジェクトに変換すること（`dyn Shape` を返す関数で具体的な型の値を返すなど）は、箱に入れる操作とみなして拒否します。標準ライブラリでは `std.linalg` の `Matrix.row_count`、`Matrix.frobenius_norm` などと `std.signal` の多項式の評価が `@no_alloc` です。規則の詳細は [ADR 0106](https://github.com/ks250206/shiki-lang/blob/main/specification/0106-no-alloc.md) を参照してください。
