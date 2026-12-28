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

<!-- shiki-guide errors: Result と ? で回復可能な失敗を伝える -->

`Result[T, E]` は成功時の `Ok(T)` と失敗時の `Err(E)` を区別します。`?` で失敗を伝播するときは、内側と外側のエラー型 `E` を一致させるか、次の節のように `From` で変換します。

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

### エラー型を `From` で変換する

関数のエラー型が `?` を付けた値のエラー型と異なるとき、`impl From[内側] for 外側` があれば `?` が `Err` の中身を変換して返します。実装がなければ、`From` を実装するか `.map_err(...)` で変換するよう案内するエラーになります。

```shiki
enum AppError { Parse(String), Code(Int) }

impl From[String] for AppError {
  fn from(s: String) -> AppError { Parse(s) }
}

impl From[Int] for AppError {
  fn from(n: Int) -> AppError { Code(n) }
}

fn parse(s: String) -> Result[Int, String] {
  match s.to_int() {
    Some(n) => Ok(n),
    None => Err("not a number: " + s),
  }
}

fn check(n: Int) -> Result[Int, Int] { if n < 100 { Ok(n) } else { Err(n) } }

fn run(s: String) -> Result[Int, AppError] {
  let n = parse(s)?
  Ok(check(n)? * 2)
}

fn main() effects { Console } {
  println(run("21"))
  println(run("x"))
  println(run("500"))
}
```

```text title="実行結果"
Ok(42)
Err(Parse("not a number: x"))
Err(Code(500))
```

変換するのは `?` だけです。`return Err(e)` のように値を書くときは、外側のエラー型の値を作ります。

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

次のメソッドも `Option` と `Result` の両方、または片方に使えます。どれもインタープリター・ネイティブ・WASM・JavaScript で同じ結果になります。

```shiki
fn main() effects { Console } {
  let some: Option[Int] = Some(4)
  let none: Option[Int] = None
  let bad: Result[Int, String] = Err("no")
  println((some.map_or(0, fn(x: Int) { x * 2 }), none.map_or(0, fn(x: Int) { x * 2 })))
  println((some.is_some_and(fn(x: Int) { x > 3 }), bad.is_err_and(fn(e: String) { e == "no" })))
  println(none.ok_or_else(fn() { "missing" }))
  println((some.xor(none), some.zip(Some("a")), bad.unwrap_err()))
}
```

```text title="実行結果"
(8, 0)
(true, true)
Err("missing")
(Some(4), Some((4, "a")), "no")
```

- `map_or(default, f)` は成功値に `f` を適用し、欠損や失敗なら `default` を返します。`map_or_else(default_fn, f)` は欠損や失敗のときだけ `default_fn` を遅延評価します（`Result` では `err_fn(e)` にエラー値が渡ります）。どちらも `Option` と `Result` に使えます。
- `transpose()` は `Option[Result[T, E]]` と `Result[Option[T], E]` を相互に変換します。`?` と組み合わせてエラー伝播するときに便利です。
- `and(other)` は `Some` や `Ok` なら `other` を返し、`None` や `Err` なら元の欠損・失敗をそのまま返します（`other` は常に評価されます。必要なときだけ計算するには `and_then(f)`）。
- `is_some_and(f)`（`Option`）、`is_ok_and(f)`・`is_err_and(f)`（`Result`）は値があり、かつ `f` が `true` を返すときに `true` です。
- `ok_or_else(f)` は `ok_or` と同じですが、`None` のときだけ `f()` で失敗理由を作ります。
- `Option` の `xor(other)` はどちらか一方だけが `Some` ならその値、`zip(other)` は両方が `Some` なら組 `Some((a, b))` を返します。`Option[Option[T]]` の `flatten()` は入れ子を 1 段外します。
- `Option` と `Result` の `or(other)` は成功値ならそのまま、欠損や失敗なら `other` を返します（`other` は常に評価されます。必要なときだけ計算するには `or_else(f)`）。`iter()` は成功値があれば 1 個、なければ 0 個の要素を返すイテレータです。
- `Result` の `or_else(f)` は `Err(e)` のときだけ `f(e)` を呼び、その `Result` を返します。失敗の型は `f` が返す型に変わります。`Result[Result[T, E], E]` の `flatten()` は入れ子を 1 段外します。
- `Result` の `unwrap_err()` と `expect_err("説明")` は失敗理由を取り出します。`Ok` なら `SHK-R003` で停止し、`unwrap_err` は `called unwrap_err on Ok(…)` と成功値を、`expect_err` は指定した説明を表示します。

`unwrap_or(default)` は常に `default` を評価します。`unwrap_or_else` なら欠損や失敗のときだけ代替値を計算し、`unwrap_or_default()` は型 `T` が `Default` を実装していれば欠損や失敗のときだけ `T.default()` を返します。`unwrap()` と `expect("説明")` は成功値を取り出します。欠損や失敗があると `SHK-R003` で実行を停止し、`expect` では指定した説明が表示されます。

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

## 失敗時のみ実行する `errdefer` と `use` 式

`errdefer { ... }` は `defer { ... }` と同じ LIFO 順のクリーンアップスタックを共有しつつ、ブロックが `Err(...)`（`?` による早期脱出・`return Err(...)`・末尾の `Err(...)`）やトラップ・タスクキャンセルで終了したときにだけ実行されます。

```shiki
fn fail() -> Result[Int, String] { Err("aborted") }

fn run(should_fail: Bool) -> Result[Int, String] effects { Console } {
  defer { println("always") }
  errdefer { println("rollback") }
  if should_fail {
    let _ = fail()?
  }
  Ok(1)
}

fn main() effects { Console } {
  println(run(false))
  println(run(true))
}
```

```text title="実行結果"
always
Ok(1)
rollback
always
Err("aborted")
```

コールバックを受け取るスコープ API やエフェクトハンドラは `use` 式でフラットに書けます。`use x <- f(arg)` は同じブロック内の後続文すべてを `f(arg, fn(x) { ... })` に展開します。引数の先頭など途中にクロージャを渡す API では `_` で位置を指定できます（例: `use <- Op.handle(_, handler)`）。

```shiki
fn with_pair[T, E](a: Int, b: Int, f: fn((Int, Int)) -> T effects { | E }) -> T effects { | E } {
  f((a, b))
}

fn main() effects { Console } {
  let (total, out) = {
    use <- Console.capture()
    use (x, y) <- with_pair(10, 32)
    println("sum")
    x + y
  }
  println((total, out))
}
```

```text title="実行結果"
(42, "sum\n")
```

## 脱出ごとの後始末の順序と回数

`defer` と `errdefer` は、ブロックごとに登録順の 1 本のスタックを共有します。ブロックを抜けるときは、抜けるブロックのうち内側のものから順に、それぞれのスタックを逆順に実行します。どの後始末も、1 回の脱出につき高々 1 回だけ実行されます。

- ブロックの末尾まで実行して抜けたときは `defer` だけを実行し、`errdefer` はそのブロックの値が `Err(...)` のときだけ実行します。正常に抜けた内側ブロックの `errdefer` は、その後で外側が `Err` を返しても実行されません。
- `return v` と `?` による早期脱出は、関数内のすべての外側ブロックの後始末を実行します。`errdefer` を実行するのは `v` が `Err(...)` のときで、`?` が `None` を返すときは実行せず、`Err(e)` を返すときは必ず実行します。
- `Err` かどうかはヴァリアントの名前で決まります。自分で定義した enum の値でも、ヴァリアント名が `Err` なら `errdefer` を実行します。
- `break` と `continue` は、抜けるループの内側にあるブロックの `defer` だけを実行します。ループ本体の `defer` は反復ごと（`continue`・`break` を含む）に 1 回、関数直下の `defer` は関数を抜けるときに 1 回です。
- トラップ（`SHK-R001` のオーバーフローや `SHK-R002` のゼロ除算など）では、有効なすべての `defer` と `errdefer` を登録の逆順に実行してから、呼び出し元へトラップを伝えます。後始末の途中で別のトラップが起きた場合、その後始末だけを打ち切り、残りの後始末を実行したうえで最初のトラップを報告します。トラップの位置とバックトレースは変わりません。
- `requires` は本体より前に評価し、失敗すると本体の後始末を 1 つも実行せずに `SHK-R004` で止まります。`ensures` は本体の後始末をすべて実行した後に、どの `return`・`?`・末尾の値に対しても `result` を束縛して評価します。
- 後始末から `return`・`?`・外側のループへの `break`/`continue` で抜けないでください。型検査はこのような後始末を受け付けますが、Core への変換は未対応として拒否します（ADR 0269）。`--pipeline core` ではプログラム全体が拒否され、`shiki run` の `--pipeline auto` では従来の評価器で実行されますが、その動作は規定されていません。ネイティブのビルドは `auto` でも `SHK-B001` で止まります。[`linear` 型](../typestate/#必ず消費する-linear-型stage-2)か `local once` のコールバックを使うプログラムでは、型検査が `SHK-T013` で拒否します。

```shiki
fn step(n: Int) -> Result[Int, Int] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  for i in 0..<3 {
    defer { println(10 + i) }
    if i == n { return Err(i) }
  }
  Ok(n)
}

fn main() effects { Console } {
  println(match step(1) { Ok(v) => v, Err(e) => 0 - e })
  println(match step(5) { Ok(v) => v, Err(e) => 0 - e })
}
```

```text title="実行結果"
10
11
2
1
-1
10
11
12
1
5
```

この例は `Int` だけを出力するので `--pipeline core` でも実行できます。`--pipeline core` は、この規則を脱出ごとに展開した Core IR として実行します（[ADR 0269](https://github.com/ks250206/shiki-lang/blob/main/specification/0269-unified-early-exits-cleanup-and-postconditions.md)）。トラップで実行する後始末は、ブロックごとのハンドラ（`unwind bN`）として明示されます。`shiki build file.shiki --target core-ir` で確認できます。

## 後始末を忘れると型エラーにする（Stage 2）

`linear struct` の値は、`defer`・`errdefer` を含むすべての経路でちょうど 1 回消費しなければなりません。`defer { finish(tx) }` はすべての脱出で、`errdefer { rollback(tx) }` は `Err` を返す脱出（`Result` の `?` を含む）でだけ消費すると数えるので、成功の経路では `commit(tx)` が必要です。`Option` の `?` が `None` で抜けるときは `errdefer` を実行しないので、消費にも数えません。二重の消費や消費漏れは `SHK-T013` になります。タスクのキャンセルとトラップでの消費は保証しません。例は [必ず消費する `linear` 型](../typestate/#必ず消費する-linear-型stage-2)を参照してください。
