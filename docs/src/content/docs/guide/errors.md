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

`Option` と `Result` は暗黙変換されません。`None` に失敗理由を付けたいときは `value.ok_or("missing")` と書けます。実行時のゼロ除算や契約違反は `?` では捕捉できません。

## 成功した値をつなぐ

`map` は成功時に中身を変換します。次の関数も `Option` や `Result` を返す場合は `and_then` でつなぐと、入れ子を避けられます。どちらも `None` や `Err` のときはコールバックを呼びません。

```shiki
fn main() effects { Console } {
  let columns = ["21", "?"]
  let count = columns.get(0).and_then(fn(s: String) { s.to_int() })
  let valid = count.filter(fn(n: Int) { n > 0 })
  println(valid.map(fn(n: Int) { n * 2 }))
  let missing = columns.get(1).and_then(fn(s: String) { s.to_int() })
  println(missing.or_else(fn() { Some(7) }))
  println(missing.unwrap_or_else(fn() { 0 }))

  let result: Result[Int, String] = missing.ok_or("unknown")
  println(result.map(fn(n: Int) { n + 1 }).ok())
  println(result.err())
  println(result.unwrap_or_else(fn(reason: String) { reason.len() }))
}
```

```text title="実行結果"
Some(42)
Some(7)
0
None
Some("unknown")
7
```

コールバックはその場で呼ばれるので、呼び出し元が持つエフェクト（`Console` など）を使う関数も渡せます。`Option.filter` は条件を満たす値だけを残します。判定に使った値を再び返すので、アフィン型には使えません。`Option.or_else` は欠損時に代わりの `Option` を計算します。`Result.ok()` は成功値、`Result.err()` は失敗理由を `Option` にします。

`unwrap_or(default)` は常に `default` を評価します。`unwrap_or_else` なら欠損や失敗のときだけ代替値を計算します。`unwrap()` と `expect("説明")` は成功値を取り出します。欠損や失敗があると `SHK-R003` で実行を停止し、`expect` では指定した説明が表示されます。

## 起こらないはずの状態で止める

`panic(message)` は実行を止め、`SHK-R012` と `message` を報告します。`todo()` はまだ書いていない処理、`unreachable()` は到達しないはずの分岐に置きます。どれも値を返さない（`Never` 型の）式なので、`Int` や `String` が必要な位置にもそのまま書けます。`?` や `match` で扱える失敗には、これらではなく `Option` と `Result` を使います。

```shiki
enum Shape {
  Circle(F64),
  Square(F64),
}

fn area(s: Shape) -> F64 {
  match s {
    Circle(r) => 3.0 * r * r,
    Square(_) => todo(),
  }
}

fn grade(score: Int) -> String {
  if score < 0 || score > 100 {
    panic("score out of range: " + score.to_string())
  }
  if score >= 60 { "pass" } else { "fail" }
}

fn main() effects { Console } {
  println(area(Circle(1.0)))
  println(grade(75))
}
```

```text title="実行結果"
3
pass
```

`grade(120)` を呼ぶと次のように止まり、終了コードは `1` です。`todo()` のメッセージは `not yet implemented`、`unreachable()` は `entered unreachable code` です。どの実行先（interpreter、native、wasm、js）でも同じです。

```text
example.shiki:15:5: error[SHK-R012]: score out of range: 120
```

同じ名前の関数を自分で定義した場合は、そちらが呼ばれます。

