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

宣言順にテストが実行され、成功した数が標準エラーに `2 test(s) passed` のように表示されます。失敗したテストがあっても残りのテストを続けて実行し、失敗ごとにテスト名と診断を、最後に件数と失敗したテスト名をまとめて表示します。終了コードは `1` です。次の出力は `zero_input` の期待値を `1` に書き換えた場合です。

```text
test 'zero_input' failed
arithmetic.shiki:10:10: error[SHK-R003]: assertion failed: left == right; left: 0, right: 1
1 test(s) passed, 1 failed: zero_input
```

`assert` の条件が `==`、`!=`、`<`、`<=`、`>`、`>=` の比較なら、診断に左辺と右辺の値を `println` と同じ形式で表示します。長い配列や文字列は各 80 文字で切り、`...` を付けます。比較以外の条件では従来どおり `assertion failed` だけを表示します。この表示はインタプリタ、ネイティブ、Wasm、JavaScript のどの実行先でも同じです。

`--format json` では、失敗ごとに診断の JSON に `"test"` を加えた行を出力し、最後に `{"failed":1,"failures":["zero_input"],"passed":1,"schemaVersion":1}` のような要約を出力します。すべて成功した場合の出力は `{"passed":2,"schemaVersion":1}` です。
