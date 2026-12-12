---
title: 配列とイテレータ
description: Array の値セマンティクスと map、filter、take、fold の遅延評価。
---

:::note[次期版 · v0.2 開発中]
`shiki doctor` で `Array` と `Iterator` の対応を確認してから試してください。
:::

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
