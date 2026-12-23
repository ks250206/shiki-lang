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
| `rfind(p)`、`rposition(p)` | 末尾から探して最初に条件を満たす値または先頭からの 0 始まりの位置 | `None` |
| `find_map(f)` | `f` が最初に返す `Some` | `None` |
| `any(p)`、`all(p)` | 一つでも真か、すべて真か | 順に `false`、`true` |
| `count()` | 要素数 | `0` |
| `nth(i)` | 0 始まりの位置 `i` の要素を包む `Option` | `None` |
| `sum()`、`product()` | 数値の合計または積。入力と同じ数値型 | 順に `0`、`1` |
| `min()`、`max()` | 最小値または最大値を包む `Option` | `None` |
| `min_by_key(f)`、`max_by_key(f)` | [キーが最小または最大の最初の要素](../generic-data/)を包む `Option` | `None` |
| `reduce(f)` | 先頭の値から左順に畳み込んだ結果を包む `Option` | `None` |
| `try_fold(init, f)` | 最後の累積値を包む `Ok` または最初の `Err` | `Ok(init)` |
| `try_for_each(f)` | 各要素で `f` を呼び、最初の `Err` で停止。すべて成功なら `Ok(())` | `Ok(())` |
| `try_collect()` | `Option` / `Result` の列を `Option[Array[T]]` / `Result[Array[T], E]` に集約（最初の `None` / `Err` で停止） | `Some([])` / `Ok([])` |
| `min_by(cmp)`、`max_by(cmp)` | 比較関数 `cmp(a, b)` が負・0・正を返す順序で最小または最大の最初の要素を包む `Option` | `None` |
| `unzip()` | 組の列を2つの配列に分けた `(Array[T], Array[U])` | `([], [])` |
| `collect_string()` | `Char` または `String` の要素をつないだ `String` | `""` |
| `for_each(f)` | 各要素で `f` を呼び、`Unit` を返す | 何もしない |

`take` と `skip` の個数には 0 以上の整数を使います。負の数は `SHK-R007` になります。配列への変換や初期値を取る `fold` は [配列とイテレータ](../arrays/) を参照してください。

## 累積し、繰り返し、ほどく

```shiki
fn report(x: Int) -> Int effects { Console } {
  println("read " + x.to_string())
  x
}

fn main() effects { Console } {
  let readings = [3, 5, 2].iter()
  println(readings.scan(0, fn(total: Int, x: Int) { total + x }).collect())
  println(readings.cycle().take(7).collect())
  println([[1, 2], [], [3]].iter().flatten().collect())
  println([(1, 'a'), (2, 'b')].iter().unzip())
  println(['o', 'k'].iter().collect_string())
  let longest = ["ab", "abc", "xyz"].iter().max_by(fn(a: String, b: String) { a.len().cmp(b.len()) })
  println(longest)
  readings.for_each(fn(x: Int) effects { Console } { println(x * 10) })
  println(readings.fold(0, fn(sum: Int, x: Int) effects { Console } { sum + report(x) }))
}
```

```text title="実行結果"
[3, 8, 10]
[3, 5, 2, 3, 5, 2, 3]
[1, 2, 3]
([1, 2], ['a', 'b'])
ok
Some("abc")
30
50
20
read 3
read 5
read 2
10
```

- `scan(init, f)` は `fold` の途中経過を順に流す遅延イテレータです。最初の要素は `f(init, x0)` で、`init` 自体は含みません。
- `cycle()` は入力を最初から何度もたどります。終わらないので `take`、`take_while`、`find` などで止めます。`collect`、`count`、`rev` などを直接呼ぶと終わりません。入力が空なら結果も空です。
- `flatten()` は `Iterator[Array[T]]`、`Iterator[Iterator[T]]`、`Iterator[Option[T]]`（`Some` のみ展開）、`Iterator[Result[T, E]]`（`Ok` のみ展開）を1段つなげます。
- `intersperse(sep)` は隣り合う要素のあいだに `sep` を挟む遅延イテレータです。要素が 0 個または 1 個のときは `sep` を挟みません。
- `map_while(f)` は `f` が `Some(y)` を返すあいだ `y` を流し、最初の `None` で終わる遅延イテレータです。`take_while` と `map` を 1 回で行います。
- `counts()` は要素ごとの出現回数を `Map[T, Int]` にまとめます。要素は `to_sorted_set()` と同じく辞書のキーにできる型です。
- 集合や辞書へ集めるには `to_sorted_set()` と、組の列からの `to_map()` を使います。同じキーは最後の値が残り、`Map.from(配列)` と同じ結果になります。`to_sorted_map()` は同じ結果を返す別名です。`collect()` は常に配列を返し、代入先の型で集め先が変わることはありません。文字列には `collect_string()` を使います。

### エフェクトを持つコールバック

`for_each`、`try_for_each`、`fold`、`try_fold`、`reduce`、`any`、`all`、`find`、`position`、`rfind`、`rposition`、`find_map`、`min_by`、`max_by`、`min_by_key`、`max_by_key`、`partition`、`group_by`、`group_by_key`、`top_k_by_key`、`bottom_k_by_key` は呼び出しの中でコールバックを使い終えるので、`Console` などのエフェクトを持つ関数を渡せます。呼び出し元にはそのエフェクトが必要です（[多相エフェクト](../../guide/effects/)と同じ規則です）。配列の `sort_by`・`sort_by_key`・`binary_search_by_key`、`Option` と `Result` の `map`・`and_then`・`map_or_else` など、`Map` の `update`・`upsert`・`filter`・`map_values`、`Array.from_fn` も同じです。

`map`、`filter`、`scan`、`flat_map` などの遅延アダプタは、作った時点ではなく後で `collect` や `for` が走査したときにコールバックを呼びます。イテレータは値として別の関数へ渡せるので、エフェクトを持つコールバックは受け付けず `SHK-E001` になります。途中で出力したいときは、`for_each` や `fold` に処理をまとめるか、`for` 文の本体で呼び出します。
