---
title: 型別名・関連型・定数ジェネリクス
description: 行列の次元を引数から推論し、測定器が返す値の型をトレイトで表します。
---

## 型の表記を短くする

`type` で既存の型に別名を付けます。ここでは `Voltage` と `Quantity[F64, Volt]` が同じ型を表します。配列や関数型にも別名を付けられます。

```shiki
type Voltage = Quantity[F64, Volt]
type Series[T] = Array[T]

fn main() effects { Console } {
  let xs: Series[Voltage] = [Quantity[F64, Volt](3.0)]
  println(xs[0])
}
```

```text title="実行結果"
3 Volt
```

値の生成には元の型のコンストラクタを使います。異なる型として区別したい場合は `newtype` を使います。`pub type` で他のモジュールにも別名を公開できます。

## 読み出す値の型を実装ごとに決める

トレイトの `type Item` は、実装が決める型です。`Source` を実装する `Sample[T]` は、中身と同じ `T` を `Item` に指定します。利用側は `S.Item` で読み出す値の型を表せます。

```shiki
trait Source {
  type Item
  fn read(self: Self) -> Self.Item
}

struct Sample[T] { value: T }
impl[T] Source for Sample[T] {
  type Item = T
  fn read(self: Self) -> Self.Item { self.value }
}

fn read[S: Source](s: S) -> S.Item { s.read() }

fn main() effects { Console } {
  let n: Int = read(Sample { value: 4 })
  let s: String = read(Sample { value: "室温" })
  println((s, n + 1))
}
```

```text title="実行結果"
("室温", 5)
```

関連型はコピーできる型に限ります。実装で定義を省いたり、同じ名前の関連型が複数の制約から見えたりすると `SHK-T007` になります。

## 形状の合う行列だけを掛ける

`const M: Nat` は、型の中で使う非負整数のパラメータです。左の列数と右の行数に同じ `K` を指定すると、関数を呼ぶたびに内側の次元が一致するか検査されます。

```shiki
type Matrix[const R: Nat, const C: Nat] = Tensor[F64, R, C]

fn product[const M: Nat, const K: Nat, const N: Nat](
  a: Matrix[M, K],
  b: Matrix[K, N]
) -> Matrix[M, N] {
  a.matmul(b)
}

fn main() effects { Console } {
  let a = Tensor[F64, 2, 3]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
  let b = Tensor[F64, 3, 1]([1.0, 0.0, 2.0])
  let result: Matrix[2, 1] = product(a, b)
  println(result.data())
  println(product[2, 3, 1](a, b).shape())
}
```

```text title="実行結果"
[7, 16]
[2, 1]
```

`product(a, b)` は引数から `M = 2`、`K = 3`、`N = 1` を推論します。`product(a, a)` に変えると、左の列数 3 と右の行数 2 が合わず、実行前にエラーになります。

定数引数には 0 から 4294967295 の十進整数か、宣言済みの定数パラメータを指定します。テンソルの各次元は正で、全体の要素数は 1,048,576 以下です。テンソルを構築するときは具体的な次元を指定します。関数内で実際の形状を読み取るときは `.shape()` を使います。

[3 つの機能を合わせたサンプル](https://github.com/ks250206/shiki-lang/blob/main/examples/type_system.shiki)も参照してください。
