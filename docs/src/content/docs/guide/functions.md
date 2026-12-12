---
title: 関数と制御フロー
description: 関数の定義、条件分岐、再帰、while と副作用の宣言。
---

## 引数と戻り値

`fn` の後に関数名、引数と型、`->` の後に戻り型を書きます。戻り型を省略すると `Unit` になります。トップレベルの関数は宣言順に関係なく呼び出せます。

```shiki
fn abs(n: Int) -> Int
  requires n != Int.MIN
{
  if n < 0 { -n } else { n }
}

fn main() effects { Console } {
  println(abs(-7))
}
```

```text title="実行結果"
7
```

`if` は式です。条件には `Bool` が必要で、値を返す両分岐の型は一致させます。`else` のない `if` は `Unit` を返します。上の例の `requires` は符号を反転できない最小値を除く[事前条件](../../guide/contracts/)です。

## 再帰と早期リターン

`return` はその関数の実行を直ちに終えます。次の例はユークリッドの互除法で最大公約数を計算します。

```shiki title="gcd.shiki"
fn gcd(a: Int, b: Int) -> Int
  requires a >= 0 && b >= 0
{
  if b == 0 { return a }
  gcd(b, a % b)
}

fn main() effects { Console } {
  println(gcd(48, 18))
}
```

```text title="実行結果"
6
```

参照処理系では関数の呼び出しの深さは512までです。反復回数が大きい処理には `while` を使えます。

## 繰り返し

`while 条件 { ... }` は条件が真の間、本体を繰り返します。条件を毎回評価し、本体とループ全体の型は `Unit` です。

```shiki
fn sum(n: Int) -> Int {
  let mut i = 1
  let mut total = 0
  while i <= n {
    total += i
    i += 1
  }
  total
}

fn main() effects { Console } {
  println(sum(10))
}
```

```text title="実行結果"
55
```

## 副作用を宣言する

`print` は値をそのまま出力し、`println` は末尾に改行を加えます。どちらも `effects { Console }` が必要です。その関数を呼ぶ側にも宣言を付けます。ローカル変数の更新だけなら宣言は不要です。
