---
title: パターンマッチ
description: match のパターン、ガード、網羅性検査と到達不能な分岐。
---

`match 値 { パターン => 式, ... }` は上から順に照合し、最初に一致した分岐の式を評価します。どの分岐からも同じ型の値を返します。

## ガードを使う

パターンの後ろの `if` はガードです。パターンで取り出した値を使って、追加の条件を指定できます。

```shiki
fn classify(x: Int) -> String {
  match x {
    0 => "zero",
    n if n > 0 => "positive",
    _ => "negative",
  }
}

fn main() effects { Console } {
  println(21 |> classify)
}
```

```text title="実行結果"
positive
```

| パターン | 一致する値 |
| --- | --- |
| `0`、`true`、`"ok"`、`'A'`、`()` | 指定した値 |
| `n` | 任意の値。分岐内で `n` として使える |
| `_` | 任意の値。名前は付けない |
| `Some(n)` | `Some` の中身を `n` に束縛できる値 |
| `Ok(Some(true))` | 入れ子の形と中身の両方が一致する値 |

浮動小数点のリテラルはパターンに使えません。比較が必要ならガードを使います。

## 網羅性を確認する

ガードが偽になる可能性があるため、ガード付きの分岐だけではそのパターン全体を扱ったことになりません。次の例では `Some(0)` や `Some(-1)` を受け取る2番目の分岐が必要です。

```shiki
fn describe(x: Option[Int]) -> String {
  match x {
    Some(n) if n > 0 => "positive",
    Some(_) => "not positive",
    None => "missing",
  }
}

fn main() effects { Console } {
  println(describe(Some(0)))
}
```

```text title="実行結果"
not positive
```

分岐を削除して値の扱いが漏れると `SHK-M001`、先頭に `_` を置くなどして後続の分岐に到達できなくなると `SHK-M002` が報告されます。

## 一つのパターンに注目する

`if let` では一致したときだけ変数を束縛します。`while let` は反復ごとに値を一度だけ取り出し、一致しないと終了します。次の例では、文字列の配列を先頭から調べて整数だけを足します。配列の末尾で `get` が `None` になり、反復が終わります。

```shiki
fn main() effects { Console } {
  let data = ["12", "?", "30"]
  let mut i = 0
  let mut total = 0
  while let Some(text) = data.get(i) {
    if let Some(n) = text.to_int() {
      total += n
    }
    i += 1
  }
  let first = if let Some(text) = data.first() { text } else { "なし" }
  println(first)
  println(total)
}
```

```text title="実行結果"
12
42
```

`text` や `n` は一致したブロックの中で使えます。`else` を省略するとき、成功時のブロックの値は `Unit` にします。値の移動には通常の `match` と同じ規則があり、反復の外で作ったアフィン値を `while let` の中で繰り返し消費することはできません。

## 終了時の値を受け取る

`loop` は `break` まで繰り返します。`break 値` を使うと、その値が `loop` の結果になります。ここでは 100 以上になる最初の 2 のべき乗を探します。

```shiki
fn main() effects { Console } {
  let mut n = 0
  let capacity = loop {
    let size = 2 ** n
    if size >= 100 { break size }
    n += 1
  }
  println(capacity)
}
```

```text title="実行結果"
128
```

複数の `break` から値を返すときは型をそろえます。値を書かない `break` は `Unit` を返します。`while`、`while let`、`for` では値なしの `break` を使います。
