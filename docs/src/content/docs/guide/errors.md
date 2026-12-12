---
title: Option・Result・早期返却
description: 値の欠損と回復可能な失敗を区別し、? で呼び出し元へ伝えます。
---

## 値が存在しない場合

`Option[T]` は値がある `Some(T)` と、値がない `None` の2通りです。関数の戻り型や変数の型注釈から `T` を決めます。

```shiki
fn positive(x: Int) -> Option[Int] {
  if x > 0 { Some(x) } else { None }
}

fn sum_positive(a: Int, b: Int) -> Option[Int] {
  Some(positive(a)? + positive(b)?)
}

fn main() effects { Console } {
  println(sum_positive(20, 22))
  println(sum_positive(20, -1))
}
```

```text title="実行結果"
Some(42)
None
```

`positive(a)?` は `Some` なら中身を取り出し、`None` ならその場で `sum_positive` から `None` を返します。

## 失敗の理由を残す場合

`Result[T, E]` は成功時の `Ok(T)` と失敗時の `Err(E)` を区別します。`?` で失敗を伝播するときは、内側と外側のエラー型 `E` を一致させます。

```shiki title="divide.shiki"
fn divide(a: Int, b: Int) -> Result[Int, String] {
  if b == 0 { return Err("division by zero") }
  if a == Int.MIN && b == -1 { return Err("overflow") }
  Ok(a / b)
}

fn half_ratio(a: Int, b: Int) -> Result[Int, String] {
  let quotient = divide(a, b)?
  Ok(quotient / 2)
}

fn main() effects { Console } {
  match half_ratio(84, 0) {
    Ok(n) => println(n),
    Err(reason) => println(reason),
  }
}
```

```text title="実行結果"
division by zero
```

`Option` と `Result` は暗黙変換されません。`None` に失敗理由を付けたいときは `match` で分岐し、自分で `Err` を作ります。実行時のゼロ除算や契約違反は `?` では捕捉できません。
