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
