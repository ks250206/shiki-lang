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
Err(invalid reading: missing)
```

`skip(1)` が見出しを飛ばし、`take_while` が `END` の手前で読み取りを終えます。その後ろの `99` は入りません。

- `filter_map(parse_value)` は `Some` の中身だけを残します。残った数のうち最初に 15 以上になる値は 18 で、合計は 54 です。
- `try_fold(0, add)` は各行を順番に渡します。`add` が初めて `Err` を返した時点で、そのエラーを返します。整数の上限を超えた場合も `checked_add` で検出します。

変換や絞り込みは必要になった時点で実行します。同じ `rows` を再利用すると、先頭から改めて走査します。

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
| `reduce(f)` | 先頭の値から左順に畳み込んだ結果を包む `Option` | `None` |
| `try_fold(init, f)` | 最後の累積値を包む `Ok` または最初の `Err` | `Ok(init)` |

`take` と `skip` の個数には 0 以上の整数を使います。負の数は `SHK-R007` になります。配列への変換や初期値を取る `fold` は [配列とイテレータ](../arrays/) を参照してください。
