---
title: 契約とテスト
description: requires、ensures、assert と @test の実行タイミングを学びます。
---

## 呼び出しの前後で条件を確認する

`requires` は関数の本体を実行する前、`ensures` は正常に戻るときに検査します。各条件は真偽値を返す式で、行ごとにひとつずつ書けます。

```shiki title="contracts.shiki"
fn divide(a: Int, b: Int) -> Int
  requires b != 0
  requires !(a == Int.MIN && b == -1)
  ensures result == a / b
{
  a / b
}

fn main() effects { Console } {
  println(divide(84, 2))
}
```

```text title="実行結果"
42
```

`result` は戻り値を表し、事後条件の中だけで使えます。`return` や `?` で関数を早く抜けるときも事後条件を検査します。契約の中では `Console` を使う関数の呼び出し、`return`、`?` は使えません。

:::caution[検査の範囲]
`shiki check` は条件式の型と副作用を確認します。条件が実際に成立するかは `run` や `test` でその関数を呼んだときに検査します。整数・真偽値や列挙型を使う一部のプログラムでは、[Z3 を使った静的検証](../proof/)もできます。
:::

## 実行例をテストにする

`assert` はその行で条件を確認します。`@test` は引数を取らず `Unit` を返す関数に付けます。次のファイルには `main` は不要です。

```shiki title="arithmetic.shiki"
fn square(x: Int) -> Int { x * x }

@test
fn negative_input() {
  assert square(-3) == 9
}

@test
fn zero_input() {
  assert square(0) == 0
}
```

```sh
shiki test arithmetic.shiki
```

宣言順にテストが実行され、成功した数が標準エラーに表示されます。失敗するとその時点で停止し、該当する式の位置を報告します。
