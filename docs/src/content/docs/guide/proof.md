---
title: 不変条件と静的検証
description: ループを検証し、整数のオーバーフローを起こす入力を探します。条件付きの値の作り方も紹介します。
---

## ループが満たす条件を書く

`count` は `0` から始めて `n` に達するまで進みます。次の例を `count.shiki` に保存します。

```shiki title="count.shiki"
fn count(n: Int) -> Int
  requires n >= 0
  ensures result == n
{
  let mut i = 0
  while i < n
    invariant i >= 0 && i <= n
    decreases n - i
  {
    i += 1
  }
  i
}

fn main() effects { Console } {
  println(count(42))
}
```

```text title="実行結果"
42
```

`invariant` はループの開始時と各反復の終了時に成立する条件です。`decreases` は非負で、繰り返すごとに小さくなる整数です。ここでは `n - i` が毎回 1 ずつ減ります。再帰関数では、同じ関数を再び呼ぶたびに小さくなる式も指定できます。

## Z3 で確かめる

[Z3](https://github.com/Z3Prover/z3/releases) をインストールし、ターミナルで `z3 -version` が通るようにします。

```sh
shiki prove count.shiki
shiki check --profile verified count.shiki --format json
```

`count` は `proven`、注釈のない `main` は `typed` です。`verified` は対象となった関数の検証条件がすべて成立したという意味です。Z3 と検証条件への変換を信頼します。Lean で独立に証明したループの規則は [形式モデル](https://github.com/ks250206/shiki-lang/blob/main/formal/Shiki.lean) にあります。

## 反例から事前条件を見つける

```shiki title="next.shiki"
fn next(x: Int) -> Int
  ensures result > x
{
  x + 1
}
```

`shiki prove next.shiki --format json` を実行すると、`overflow` の反例として `x = 9223372036854775807` が見つかります。`ensures` の前に `requires x < Int.MAX` を追加して試してください。

| 結果 | 意味 |
| --- | --- |
| `proven` | 検証条件に違反する入力が存在しないと Z3 が判定 |
| `disproven` | 反例候補あり。ループ途中の抽象状態も含む |
| `unknown` | 未対応の式、Z3 の未導入、または判定不能 |
| `timeout` | 制限時間を超過。`--timeout-ms 5000` で関数ごとに設定可能 |
| `typed` | 型検査のみ。証明対象外 |

対象には純粋な `Int` と `Bool` の式、条件分岐、`assert`、不変条件を指定した `while`、停止性の尺度を指定した直接再帰などが含まれます。[不変配列の添字と純粋関数の直接呼び出し](../checked-records/)も検査できます。[F64 の四則演算](../strict/)にも対応しています。間接呼び出しは対象外です。静的検証に成功した後も実行時検査を行います。

## 列挙型の各分岐を検証する

欠測と異常値を 0 に置き換え、正常な値だけを返す関数です。次の例を `reading.shiki` に保存します。

```shiki title="reading.shiki"
enum Reading[T] {
  Measured(T),
  Missing,
}

fn nonnegative(r: Reading[Int]) -> Int
  ensures result >= 0
{
  match r {
    Measured(n) if n > 0 => n,
    _ => 0,
  }
}

fn main() effects { Console } {
  println(nonnegative(Measured(-3)))
}
```

```text title="実行結果"
0
```

`shiki prove reading.shiki --format json` で契約を検証できます。`if n > 0` を削ると負の測定値が反例になります。`counterexample.constructors` でモデル内の記号と列挙子の対応を確認できます。

検証器は上から順にパターンを調べ、一致した場合だけガードの式を検査します。`Option`、`Result`、タプル、通常の構造体、型引数が確定した列挙型を組み合わせられます。文字列は等値比較とパターンに使えます。型引数が確定した[直接再帰の列挙型](../proof-terms/)も扱えます。相互再帰型、アフィンな型、不変条件付きの構造体の直接の検証は対象外で、判定は `unknown` になります。

## 条件を満たす値だけを作る

`newtype` の `where` に条件を書きます。`try_from` は成功した値を `Ok` で返します。失敗時には `Err` で理由を返します。

```shiki
newtype Positive = Int where self > 0

fn main() effects { Console } {
  match Positive.try_from(42) {
    Ok(n) => println(n.value()),
    Err(message) => println(message),
  }
  println(Positive.try_from(0))
}
```

```text title="実行結果"
42
Err(Positive refinement failed)
```
