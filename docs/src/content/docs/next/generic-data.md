---
title: 総称データ型とタプル
description: 型引数のある構造体と列挙型で観測値を表し、配列とタプルを組み合わせて処理します。
---

[Playground で観測値の例を開く](../../playground/?example=readings)

## 観測値を型ごとに扱う

`Reading[T]` の `T` は値の型です。ラベルは常に `String` です。`Sample[T]` の `Missing` を使えば、欠損と観測値のゼロを区別できます。

```shiki
struct Reading[T] { label: String, value: T }
enum Sample[T] { Valid(Reading[T]), Missing }

fn extract[T](s: Sample[T]) -> Option[T] {
  match s {
    Valid(r) => Some(r.value),
    Missing => None,
  }
}

fn main() effects { Console } {
  let a = Valid(Reading { label: "室温", value: 22.5 })
  let b: Sample[Int] = Missing
  println(extract(a))
  println(extract(b))
}
```

```text title="実行結果"
Some(22.5)
None
```

構築時に型引数を推論します。`Missing` 単独では型が決まらないので `Sample[Int]` と書きます。同じ呼び出しを `extract[Int](Missing)` とも書けます。

## 総称型にメソッドを定義する

`impl[T] Reading[T]` の最初の `[T]` で、実装の中で使う型パラメータを宣言します。`Self` は型引数を含む `Reading[T]` です。例ではラベルを付け替えても、観測値は同じ型を保ちます。

```shiki
struct Reading[T] { label: String, value: T }
impl[T] Reading[T] {
  fn rename(self: Self, label: String) -> Self {
    Self { label: label, value: self.value }
  }
  fn read(self: Self) -> T { self.value }
}

fn main() effects { Console } {
  let a = Reading { label: "温度", value: 22.5 }
  let b = Reading { label: "状態", value: "正常" }
  println((a.rename("室温").read(), b.read()))
}
```

```text title="実行結果"
(22.5, "正常")
```

列挙型にも同じ形式で定義できます。型パラメータは受け手の宣言順にすべて並べます。特定の型引数にだけトレイトを実装する方法は「[型引数ごとにトレイトを実装する](../traits/#型引数ごとにトレイトを実装する)」にあります。

## 配列を組にする

タプルは 2 要素以上です。`pair.0` は先頭の値、`let (x, y) = pair` は分解です。`for` と `let` には全ての値で成功するパターンを使います。

```shiki
fn main() effects { Console } {
  let data = [30, 10].push(20)
  let pair: (String, Int) = ("点数", data.len())
  let (name, count) = pair
  println((name, count))
  for (i, (label, value)) in ["x", "y", "z"].zip(data).iter().enumerate() {
    if value < 20 { continue }
    println((i, label, value))
    if i == 2 { break }
  }
  println(data.sorted().slice(0, 2))
  println(data)
}
```

```text title="実行結果"
("点数", 3)
(0, "x", 30)
(2, "z", 20)
Some([10, 20])
[30, 10, 20]
```

- `push` は末尾に追加した配列を返し、`sorted` は昇順の配列を返します。元の配列は変わりません。整列対象は整数、浮動小数点数、`Bool`、`Char`、`String` と、それらを並べたタプル（左の要素から順に比較）です。
- `slice(start, end)` は終端を含みません。範囲外や逆順なら `None` です。
- `zip` は短い方の長さで止まります。`enumerate` は走査ごとに 0 から番号を付けます。
- `continue` は次の反復へ進み、`break` は最も内側のループを抜けます。`while` の `continue` でも不変条件と減少量が検査されます。

## 電流の大きさで試料を並べる

構造体を並べるには、`sort_by_key` に比較する値を取り出す関数を渡します。次の例では試料 a と c の電流が等しいので、入力と同じく a が先です。最大の試料だけが必要な場合は、`max_by_key` で一度走査すれば求められます。

```shiki title="examples/ordered_data.shiki"
struct Point { sample: String, current: F64 }

fn current(point: Point) -> F64 { point.current }

fn main() effects { Console } {
  let points = [
    Point { sample: "a", current: 2.5 },
    Point { sample: "b", current: 1.0 },
    Point { sample: "c", current: 2.5 },
  ]
  let ranked = points.sort_by_key(current)
  println(ranked.iter().map(fn(p: Point) { p.sample }).collect())
  println(points.iter().max_by_key(current))
  let readings = points.iter().map(current)
  println(readings.sum())
  println(readings.zip(readings.skip(1)).collect())
}
```

```text title="実行結果"
["b", "a", "c"]
Some(Point { current: 2.5, sample: "a" })
6
[(2.5, 1), (1, 2.5)]
```

`sort_by` には2要素を比較する関数を渡せます。戻り値は、左を先にするなら負の整数、同順位なら0、右を先にするなら正の整数です。

```shiki
fn main() effects { Console } {
  let names = ["Li", "O", "Na", "Fe"]
  let by_length = names.sort_by(fn(a: String, b: String) { a.len() - b.len() })
  println(by_length)
}
```

```text title="実行結果"
["O", "Li", "Na", "Fe"]
```

`sorted`、`sort_by_key` ともに浮動小数点の NaN を末尾にまとめます。NaN 同士は入力順を保ち、負のゼロは正のゼロより先に並びます。`sort_by` の場合は比較関数で順序を決めてください。

複数のキーで並べる、一部のキーだけ降順にする、整列済みの配列を二分探索する、上位 `k` 件だけを取り出す場合は、[配列の並べ替えの補助](../arrays/)（`std.order.Reverse`、`binary_search`、`top_k`、`partition`、`group_by`）を使います。

[実行例のソース](https://github.com/ks250206/shiki-lang/blob/main/examples/readings.shiki)
