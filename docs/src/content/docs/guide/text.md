---
title: 文字列と安全な整数演算
description: Unicode 文字列を分割して整数に変換し、入力ミスやオーバーフローを Option で扱います。
---

カンマで区切った金額の合計を求めてみましょう。空欄や数値以外の入力を見落とさないように、合計を計算できた場合だけ `Some` で返します。

[Playground で合計の例を開く](../../playground/?example=text)

```shiki title="text.shiki"
fn total(line: String) -> Option[Int] {
  let mut sum = 0
  for part in line.split(",") {
    let amount = part.trim().to_int()?
    sum = sum.checked_add(amount)?
  }
  Some(sum)
}

fn main() effects { Console } {
  println(total("12, 20, 10"))
  println(total("12, ?, 10"))
  println(total("9223372036854775807, 1"))
}
```

```text title="実行結果"
Some(42)
None
None
```

1. `split(",")` で `Array[String]` に分けます。連続する区切りの間や末尾の空欄も残ります。
2. `trim()` で両端の空白を除き、`to_int()` で 10 進整数を読みます。先頭の `+` と `-` は使えます。空欄、桁区切り、範囲外の値は `None` になります。
3. `checked_add` が加算結果を `Option[Int]` で返します。どちらの [`?`](../errors/) も `None` を受け取ると、その場で `total` から `None` を返します。

## 文字数とバイト数を区別する

```shiki
fn main() effects { Console } {
  let name = "式🍎"
  println(name.len())
  println(name.byte_len())
  println(name.get(1))
  println(name.get(2))
}
```

```text title="実行結果"
2
7
Some(🍎)
None
```

| メソッド | 意味 |
| --- | --- |
| `len()` / `byte_len()` | Unicode スカラー値の個数 / UTF-8 のバイト数 |
| `get(i)` | 0 始まりの `Option[Char]`。負数と範囲外は `None` |
| `is_empty()` | 空なら `true` |
| `starts_with(s)` / `ends_with(s)` / `contains(s)` | 先頭・末尾・部分文字列の一致を判定 |

見た目が同じでも、`"é"` は 1 個、`"e\u{301}"` は 2 個のスカラー値です。文字列の内容は自動で正規化されません。`get` は先頭から数えるため、長い文字列の後ろの位置ほど時間がかかります。

## 失敗したときの値を決める

```shiki
fn main() effects { Console } {
  let xs: Array[Int] = []
  let response: Result[Int, String] = Err("未入力")
  println(xs.first().unwrap_or(0))
  println(response.is_err())
  println(8.checked_div(0).is_none())
}
```

```text title="実行結果"
0
true
true
```

- `Array.first()` と `last()` は空の配列で `None` を返します。配列・マップ・集合で `is_empty()` を使えます。
- `Option` では `is_some()` と `is_none()`、`Result` では `is_ok()` と `is_err()` で状態を確認します。`unwrap_or(x)` の引数は成功時にも評価します。失敗時だけ処理したいときは `match` を使います。
- `Int` の `checked_add`、`checked_sub`、`checked_mul`、`checked_div`、`checked_rem` は 64 ビットの範囲を超えた場合に `None` を返します。除算・剰余ではゼロ除算と `Int.MIN` を `-1` で割る場合も `None` です。通常の演算子では実行時エラーになります。

部分文字列の抽出、数値の丸め、指数表記、標準エラーへの出力は [数値計算と文字列の書式](../basics-formatting/) で試せます。
