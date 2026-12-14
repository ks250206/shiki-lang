---
title: 構造体の不変条件と配列の境界
description: try_from で複数のフィールドを検査します。配列の添字と関数の事前条件を Z3 で検証し、空配列の反例を確認します。
---

## 複数の値をまとめて検査する

始点と終点のある区間では、始点が終点を超えてはいけません。この条件を構造体の最後に `invariant` で書きます。

```shiki
struct Interval {
  lo: Int,
  hi: Int,
  invariant lo <= hi
}

fn main() effects { Console } {
  match Interval.try_from(2, 5) {
    Ok(x) => println(x.hi - x.lo),
    Err(e) => println(e),
  }
  println(Interval.try_from(7, 5))
}
```

```text title="実行結果"
3
Err("Interval invariant failed")
```

`Interval.try_from(lo, hi)` は宣言順に値を受け取り、`Result[Interval, String]` を返します。値を変更するときも新しい値を `try_from` に渡します。直接 `Interval { lo: 7, hi: 5 }` と書くと `SHK-T012` になります。フィールドの代入 `x.lo = 7` と更新構文 `Interval { lo: 7, ..x }` も条件を確かめずに値を作るので、同じく `SHK-T012` です。CSV や JSON はまず通常の構造体に読み込み、次に `try_from` を呼んでください。

大文字から始まる通常の構造体に、フィールドを 1 つ以上と、最後に 1 つの純粋な `Bool` 式を書けます。条件は `&&` で組み合わせます。式の評価中に起きた整数オーバーフローはトラップになるので、先に範囲を確かめます。

## 要素の型によらず条件を満たす

`Batch[T]` の要素が整数でも文字列でも、少なくとも 1 件のデータを要求します。自動生成される `Batch.try_from[T]` の戻り型は `Result[Batch[T], String]` です。

```shiki
struct Batch[T] {
  values: Array[T],
  invariant !values.is_empty()
}

fn main() effects { Console } {
  match Batch.try_from([5, 7]) {
    Ok(b) => println(b.values[0]),
    Err(e) => println(e),
  }
  println(Batch.try_from[String]([]))
}
```

```text title="実行結果"
5
Err("Batch invariant failed")
```

総称型でも条件の型と純粋性は宣言時に検査され、実行時は渡した値ごとに条件を確かめます。空配列からは要素の型を推論できないので、2 回目は `[String]` を明示しました。アフィン構造体には不変条件を指定できません。

## 組成の電荷中性を確かめる

[Playground で組成を変える](../../playground/?example=neutrality)

同梱の `examples/neutrality.shiki` は、Li が +1、Ge が +4、P が +5、S が −2 という形式酸化数モデルを使います。各個数は 1〜1,000,000 の整数に制限します。Li₁₀GeP₂S₁₂ の正電荷は 10 + 4 + 10 = 24、負電荷の大きさは 2 × 12 = 24 です。Li の個数を 9 にすると `Err` になります。

```sh
./shiki run examples/neutrality.shiki
./shiki prove examples/neutrality.shiki --format json
```

`run` は個別の入力を検査します。`prove` は、`scaled_lgps` の倍率が 1 から 1,000 のどの整数でも `neutral` が真になることを調べます。検証範囲はこの整数式です。材料の安定性や導電率はここからは分かりません。

## 空配列の反例を見つける

次の例を `first.shiki` に保存します。

```shiki
fn first(xs: Array[Int]) -> Int
  ensures result == xs[0]
{
  xs[0]
}
```

`shiki prove first.shiki --format json` を実行すると、`array bounds` を理由に `disproven` が返ります。`counterexample.parameters` の `xs.len=v0` と `model` の `(v0 0)` は長さ 0 の配列を表します。`ensures` の前に `requires !xs.is_empty()` を加えると検証が通ります。

## 呼び出し先の事前条件を満たす

[Playground で実行する](../../playground/?example=bounds)

```shiki
fn read_at(xs: Array[Int], i: Int) -> Int
  requires i >= 0 && i < xs.len()
  ensures result == xs[i]
{
  xs[i]
}

fn last_sample(values: Array[Int]) -> Int
  requires !values.is_empty()
  ensures result == values[values.len() - 1]
{
  read_at(values, values.len() - 1)
}

fn main() effects { Console } {
  println(last_sample([7, 11, 13]))
}
```

```text title="実行結果"
13
```

`shiki prove examples/bounds.shiki` は、呼び出す側が `read_at` の事前条件を満たすこと、関数本体の添字が有効なこと、事後条件が成立することを確認します。`last_sample` の事前条件を外すと `callee precondition` の反例が得られます。

静的検証にはローカル CLI と PATH 上の Z3 が必要です。対象は不変の `Array[Int]` と `Array[Bool]` の引数、`len()`、`is_empty()`、添字、純粋な単相関数の直接呼び出しです。配列の更新、浮動小数点の配列、間接呼び出しなどは対象外で、未対応の検証は `unknown` です。`typed` は型検査のみを表します。[検証の範囲と停止性](../proof/) も確認してください。
