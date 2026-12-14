---
title: イテレータの検索と集約
description: 欠測のあるデータを読み、値を見つけた時点や最初のエラーで走査を止めます。
---

[Playground で読み取り例を実行](../../playground/?example=iterators)

計測ログの途中に `missing` という行があります。有効な数値をすべて取り出したい場合と、欠測が一つでもあれば合計を出したくない場合を試します。

## 欠測を読み飛ばす場合と報告する場合

```shiki
fn parse_value(line: String) -> Option[Int] {
  line.trim().to_int()
}

fn add(total: Int, line: String) -> Result[Int, String] {
  let n = parse_value(line).ok_or("invalid reading: " + line)?
  total.checked_add(n).ok_or("sum overflow")
}

fn main() effects { Console } {
  let lines = "reading\n12\nmissing\n18\n24\nEND\n99".lines()
  let rows = lines.iter().skip(1).take_while(fn(s: String) { s != "END" })
  let values = rows.filter_map(parse_value)
  println(values.collect())
  println(values.find(fn(n: Int) { n >= 15 }))
  println(values.reduce(fn(a: Int, b: Int) { a + b }))
  println(rows.try_fold(0, add))
}
```

```text title="実行結果"
[12, 18, 24]
Some(18)
Some(54)
Err("invalid reading: missing")
```

`skip(1)` が見出しを飛ばし、`take_while` が `END` の手前で読み取りを終えます。その後ろの `99` は入りません。

- `filter_map(parse_value)` は `Some` の中身だけを残します。残った数のうち最初に 15 以上になる値は 18 で、合計は 54 です。
- `try_fold(0, add)` は各行を順番に渡します。`add` が初めて `Err` を返した時点で、そのエラーを返します。整数の上限を超えた場合も `checked_add` で検出します。

変換や絞り込みは必要になった時点で実行します。同じ `rows` を再利用すると、先頭から改めて走査します。

## 測定の列をつなぎ、間引く

`chain` は2つのイテレータを順につなぎます。`flat_map` は各要素から返された配列またはイテレータを1列に展開します。`zip` は両方から1個ずつ受け取って組にし、短い方で止まります。

```shiki
fn main() effects { Console } {
  let rows = [[2, 4], [], [6, 8]]
  let samples = rows.iter().flat_map(fn(row: Array[Int]) { row.iter() })
  let data = samples.chain((10..=11))
  println(data.step_by(2).collect())
  println(data.nth(3))
  println(data.take(3).rev().collect())
  println(data.zip(["A", "B"].iter()).collect())
  println((samples.sum(), samples.product(), samples.min(), samples.max()))
}
```

```text title="実行結果"
[2, 6, 10]
Some(8)
[6, 4, 2]
[(2, "A"), (4, "B")]
(20, 384, Some(2), Some(8))
```

`step_by(n)` は位置 0、`n`、`2*n` と進みます。`n` は1以上です。`nth(i)` は0始まりの位置 `i` までで停止します。範囲外なら `None`、負の位置は実行時エラーです。

`rev()` は逆順に読みます。配列、整数の範囲、文字列の `chars()` は末尾から直接読めます。ジェネレータなど前にしか進めない入力は、最初の要求時に最後まで読み取って保持します。無限に続く入力は `take(n).rev()` のように先に個数を制限してください。

## 先頭からどこまで処理するか

```shiki
fn main() effects { Console } {
  let values = [-3, -1, 4, -2, 8].iter()
  let tail = values.skip_while(fn(n: Int) { n < 0 })
  println(tail.collect())
  println(tail.position(fn(n: Int) { n < 0 }))
  println(tail.any(fn(n: Int) { n > 5 }))
  println(tail.all(fn(n: Int) { n > 0 }))
}
```

```text title="実行結果"
[4, -2, 8]
Some(1)
true
false
```

`skip_while` は最初の `4` に達すると条件を調べるのをやめるので、途中の `-2` が残ります。`position` が数えるのは絞り込み後の位置です。元の位置を残すには先に `enumerate()` を呼んでください。

| 操作 | 返す値 | 空のとき |
| --- | --- | --- |
| `first()`、`last()` | 先頭または末尾の要素を包む `Option` | `None` |
| `find(p)`、`position(p)` | 最初に条件を満たす値または 0 始まりの位置 | `None` |
| `find_map(f)` | `f` が最初に返す `Some` | `None` |
| `any(p)`、`all(p)` | 一つでも真か、すべて真か | 順に `false`、`true` |
| `count()` | 要素数 | `0` |
| `nth(i)` | 0 始まりの位置 `i` の要素を包む `Option` | `None` |
| `sum()`、`product()` | 数値の合計または積。入力と同じ数値型 | 順に `0`、`1` |
| `min()`、`max()` | 最小値または最大値を包む `Option` | `None` |
| `min_by_key(f)`、`max_by_key(f)` | [キーが最小または最大の最初の要素](../generic-data/)を包む `Option` | `None` |
| `reduce(f)` | 先頭の値から左順に畳み込んだ結果を包む `Option` | `None` |
| `try_fold(init, f)` | 最後の累積値を包む `Ok` または最初の `Err` | `Ok(init)` |

`take` と `skip` の個数には 0 以上の整数を使います。負の数は `SHK-R007` になります。配列への変換や初期値を取る `fold` は [配列とイテレータ](../arrays/) を参照してください。
