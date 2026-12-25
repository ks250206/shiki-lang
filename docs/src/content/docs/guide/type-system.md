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

### 関数・メソッド本体で `const N: Nat` を `Int` 値として参照する（Stage 2）

Stage 2 フロントエンド（配布版 Shiki CLI）では、関数や `impl[const N: Nat]` メソッドの本体・契約・クロージャ内で `const N: Nat` を読み取り専用の `Int` 値としてそのまま参照できます（[ADR 0394](https://github.com/ks250206/shiki-lang/blob/main/specification/0394-const-nat-value-reference.md)）。

```text title="Stage 2 example"
fn vec_len[const N: Nat](v: Vector[Int, N]) -> Int {
  N
}

fn size[const N: Nat]() -> Int {
  N
}

struct Buf[const N: Nat] {
  head: Int,
}

impl[const N: Nat] Buf[N] {
  fn capacity(self: Self) -> Int {
    N
  }
}

fn main() effects { Console } {
  let v: Vector[Int, 3] = [10, 20, 30]
  let b = Buf[4] { head: 1 }
  println(format("{} {} {} {}", vec_len(v), size[3](), size[5](), b.capacity()))
}
```

- `N` は単相化時に各具体値（`3`、`5` など）の整数リテラルへ直接置換されるため、実行時引数やクロージャ捕捉のオーバーヘッドは増えません。
- `N` への代入（`N = 1`、`N += 1`）は読み取り専用のため `SHK-T004` で拒否されます。
- 対象は自由関数、`impl[const N: Nat]` ブロック、および固有 `impl` メソッドです（`trait` 宣言・`trait` メソッドの `const N: Nat` は引き続き `SHK-P001` で未対応です）。
- 同名のモジュール `const N` がある関数内では `const N: Nat` パラメータが優先され、関数内のローカル `let N = ...` は通常どおり `const N: Nat` を隠蔽します。

### 長さを足し引きする（Stage 2）

Stage 2 フロントエンドでは、`const` 引数の位置に `N + M`、`2 * N`、`N - 1` のような 1 次式を書けます（[ADR 0402](https://github.com/ks250206/shiki-lang/blob/main/specification/0402-const-nat-linear-arithmetic.md)）。引き算には、結果が負にならないことを示す `where` 節が必要です。

```text title="Stage 2 example"
fn size[const N: Nat]() -> Int {
  N
}

fn join[const N: Nat, const M: Nat](
  a: Vector[Int, N],
  b: Vector[Int, M],
  out: Vector[Int, N + M]
) -> Vector[Int, M + N] {
  let len = N + M
  let mut joined = out
  for i in 0..<len {
    joined[i] = if i < N { a[i] } else { b[i - N] }
  }
  joined
}

fn tail[const N: Nat](v: Vector[Int, N], out: Vector[Int, N - 1]) -> Vector[Int, N - 1]
  where N >= 1
{
  let mut rest = out
  for i in 0..<N - 1 {
    rest[i] = v[i + 1]
  }
  rest
}

fn main() effects { Console } {
  let a: Vector[Int, 2] = [1, 2]
  let b: Vector[Int, 3] = [3, 4, 5]
  println(join(a, b, [0, 0, 0, 0, 0]))
  println(tail(b, a))
  println(size[2 * 3 + 1]())
}
```

```text title="実行結果"
[1, 2, 3, 4, 5]
[4, 5]
7
```

式は `定数 + 係数 * パラメータ + …` の形に整理してから比べます。`N + M` と `M + N`、`N + N` と `2 * N`、`(N + 1) - 1` と `N` は同じ型です。

`where` には `>=`、`>`、`<=`、`<`、`==` の比較を `,` か `&&` でつないで書きます。書けるのは本体を持つ関数と固有 `impl` のメソッドです。呼び出す側は条件を満たさなければなりません。

| 呼び出し | 結果 |
| --- | --- |
| `tail[3](b, a)` | 受理 |
| `tail[0](…)` | `N >= 1` を満たさないため `SHK-T009` |
| `tail[1](…)` | `N >= 1` は満たすが、戻り値が `Vector[Int, 0]` になるため `SHK-T009` |
| `where K >= 2` を持つ関数からの `tail[K](…)` | 受理 |
| `where` を持たない関数からの `tail[K](…)` | `SHK-T009`。診断が必要な条件を示す |

値が決まるたびに範囲も調べます。`Nat` は 0 から 4294967295、`Vector`・`Matrix`・`Tensor` の各次元は 1 以上、要素数は 1,048,576 以下です。`N = 1000000`、`M = 100000` の `Vector[Int, N + M]` は `SHK-T009` になります。

次の書き方はできません。

- `N * M` のようなパラメータどうしの積と、`/`、`%`（`SHK-T002`）。
- 和から項を逆算する推論。`Vector[Int, N + 1]` に長さ 5 の値を渡しても `N` は決まりません（`SHK-T003`）。`f[4](v)` のように明示します。
- 次元が決まっていないテンソルの `.item()` と `.reshape(…)`。`Tensor[F64, N + 1]` では `SHK-T009` になります。
- コンストラクタの次元の計算。`Tensor[F64, 2 + 1].zeros()` は `Tensor[F64, 3].zeros()` と書きます。
- 再帰のたびに `const` 引数を変えること。`f[N]` から `f[N - 1]` や `f[N + 1]` へ戻る呼び出しは、間に別の関数を挟んでも `SHK-T002` です。トレイト境界を経由する場合は `shiki check` ではなく `run` と `build` で報告します。`f[N]` から `f[N]` への再帰はできます。変わる値は `Int` の引数で渡します。

[3 つの機能を合わせたサンプル](https://github.com/ks250206/shiki-lang/blob/main/examples/type_system.shiki)も参照してください。
