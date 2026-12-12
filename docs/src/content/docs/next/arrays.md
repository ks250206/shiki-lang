---
title: 配列とイテレータ
description: Array の値セマンティクスと map、filter、take、fold の遅延評価。
---

## 配列の作成と更新

`Array[T]` は同じ型の値を並べたものです。添字は0から始まります。空の配列は `let xs: Array[Int] = []` のように要素型を指定できます。

```shiki
fn main() effects { Console } {
  let mut xs = [10, 20, 30]
  let original = xs
  xs[1] += 2
  println(original)
  println(xs)
  println(xs.get(3))
}
```

```text title="実行結果"
[10, 20, 30]
[10, 22, 30]
None
```

`xs.len()` は要素数を返します。`xs[i]` の範囲外アクセスは実行時エラー `SHK-R007` になります。添字が有効か分からないときは `xs.get(i)` で `Option[T]` を受け取れます。

## 探す、重複を取り除く、区切る

`contains` は値が含まれているかを調べます。`index_of` は最初の位置を `Some` で返し、見つからないと `None` を返します。`dedup` は連続した重複をまとめ、`unique` は離れて現れる重複も除いて最初の値を残します。

```shiki
fn main() effects { Console } {
  let xs = [3, 3, 1, 3, 2]
  println((xs.contains(1), xs.index_of(3), xs.index_of(9)))
  println((xs.dedup(), xs.unique()))
  println(xs.windows(2))
  println(xs.chunks(2))
  println(xs.reverse().concat([0]).extend([7, 8]))
}
```

```text title="実行結果"
(true, Some(0), None)
([3, 1, 3, 2], [3, 1, 2])
[[3, 3], [3, 1], [1, 3], [3, 2]]
[[3, 3], [1, 3], [2]]
[2, 3, 1, 3, 3, 0, 7, 8]
```

`windows(n)` は1要素ずつ開始位置をずらして長さ `n` の部分配列を作ります。要素が足りなければ結果は空です。出力の要素数は部分配列の長さの合計で 1,048,576 までです。`chunks(n)` は重ならないように区切り、末尾の短い部分も残します。どちらも `n` は1以上です。

`reverse` は逆順の配列を、`concat` と `extend` は後ろに別の配列を連結した配列を返します。元の値は変わりません。

## 遅延評価

`iter()` はその時点の配列を基にイテレータを作ります。`map` と `filter` は変換や絞り込みを登録し、`collect` や `fold` で必要な要素だけを順に処理します。

```shiki
fn main() effects { Console } {
  let xs = [1, 2, 3]
  let ys = xs.iter().map(fn(x: Int) { x * 2 }).collect()
  println(ys)
  let even = xs.iter().filter(fn(n: Int) { n % 2 == 0 })
  println(even.fold(0, fn(sum: Int, n: Int) { sum + n }))
}
```

```text title="実行結果"
[2, 4, 6]
2
```

| 操作 | 結果 |
| --- | --- |
| `map(f)` | `f` の戻り型を要素型とする新しいイテレータ |
| `filter(p)` | `p` が真を返す要素だけを残すイテレータ |
| `take(n)` | 先頭から最大 `n` 個。負の個数はエラー |
| `collect()` | 結果を格納した配列 |
| `fold(init, f)` | 初期値から順に `f(累積値, 要素)` を適用した結果 |

条件を満たす最初の値を探す場合や、エラーで処理を止めたい場合は [イテレータの検索と集約](../iterator-search/) に進んでください。

## 要素型を変換する

型パラメータを2つ使うと、入力と出力で異なる型を扱えます。

```shiki
fn map[T, U](xs: Array[T], f: fn(T) -> U) -> Array[U] {
  xs.iter().map(f).collect()
}

fn main() effects { Console } {
  println(map([1, 2, 3], fn(x: Int) { x > 1 }))
}
```

```text title="実行結果"
[false, true, true]
```

## 循環する参照をたどる

`values.reachable(links, roots)` は、始点から矢印をたどって到達できる値だけを元の配列順に返します。`links[i]` は `i` 番目の値から直接進める先の添字です。A と B、C と D がそれぞれ互いを参照する例を試しましょう。

```shiki
fn main() effects { Console } {
  let labels = ["A", "B", "C", "D"]
  let links = [[1], [0], [3], [2]]
  println(labels.reachable(links, [1]))
  println(labels.reachable(links, [3, 0, 0]))
  println(labels.reachable(links, []))
  println(labels.reachable(links, [4]))
}
```

```text title="実行結果"
Ok([A, B])
Ok([A, B, C, D])
Ok([])
Err(graph index out of range)
```

[Playground で試す](../../playground/?example=cycles)。同じ要素へ何度到達しても、結果には一度だけ現れます。実行時に一時的なグラフを作り、到達できない循環を回収します。元の値は変わりません。要素と始点はそれぞれ最大 65,536 個、矢印は合計 262,144 本までです。個数の不一致、上限超過、範囲外の添字は `Err` になります。
