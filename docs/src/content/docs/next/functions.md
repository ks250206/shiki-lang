---
title: ジェネリクスとクロージャ
description: 型パラメータと関数型、値の捕捉を使って汎用的な関数を書きます。
---

## 型パラメータ

<!-- shiki-guide generics: 型パラメータで関数を共通化する -->

関数名の後に `[T]` を付けると、引数や戻り値に型パラメータ `T` を使えます。呼び出すたびに具体的な型を推論します。同じ呼び出しに現れる `T` には同じ型が必要です。

```shiki
fn first[T](a: T, b: T) -> T { a }

fn main() effects { Console } {
  println(first(1, 2))
  println(first("春", "夏"))
}
```

```text title="実行結果"
1
春
```

`first(1, true)` は型が一致しないためエラーです。制約のない `T` では足し算や等値比較が可能とは限らないため、関数本体でもこれらの演算を使えません。

## 呼び出すときに型を指定する

値を渡さずに空の配列を作るときは、戻り値の要素型を引数から推論できません。関数名の直後の角括弧に、型引数を宣言順にすべて書くと、その場で型が決まります。

```shiki
fn empty[T]() -> Array[T] { [] }
fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }

fn main() effects { Console } {
  let xs = empty[Int]().push(5)
  println(pair[String, Int]("測定値", xs[0]))
}
```

```text title="実行結果"
("測定値", 5)
```

`empty[Int]().push("5")` は型エラーです。型引数を明示しても、型変換は行いません。`x |> first[Int](y)` のようにパイプでも指定できます。関数を入れた配列 `fs` に対する `fs[i](x)` は、これまでどおり添字 `i` の関数を呼び出します。

呼び出さずに `id[String]` や `pair[U8, String]` と書くと、型を決めた関数を値として使えます。メソッドは `b.map[String](f)` のようにメソッドの名前の後に、メソッド自身の型引数を書きます。`impl` の型引数は型の名前の後に書き、`Box[U8].of(200)` や `Pair[Int, String].of(1, "a")` のように関連関数を呼びます。

```shiki
struct Box[T] { v: T }

impl[T] Box[T] {
  fn of(v: T) -> Box[T] { Box { v: v } }
  fn map[U](self: Self, f: fn(T) -> U) -> Box[U] { Box { v: f(self.v) } }
}

fn id[T](x: T) -> T { x }

fn main() effects { Console } {
  let show = id[String]
  let b = Box[U8].of(200).map[String](fn(x) { x.to_string() + " 個" })
  println((show("値"), b, [1, 2].iter().map(id[Int]).collect()))
}
```

```text title="実行結果"
("値", Box { v: "200 個" }, [1, 2])
```

型引数はすべて書くか、すべて省略します。一部だけ書くこと（`pair[Int](1, "a")`）や、`_` で推論に任せること（`pair[_, String]`）はできず、`pair takes 2 type arguments, found 1` のように数を示す `SHK-T002` になります。角括弧の中がすべて型で、左側が総称の関数・型・メソッドのときだけ型引数です。それ以外の `a[i, j]` は添字で、配列の添字は 1 つの式なので、配列の配列は `a[i][j]` と書きます。

標準の型のメソッドにも、メソッド自身の型引数を書けます。`map` なら変換後の型、`fold` なら畳み込む値の型です。書いた型は検査に使われ、`[1].iter().map[String](fn(x) { x })` は型エラーです。

```shiki
fn main() effects { Console } {
  let xs = [1, 2, 3]
  let words = xs.iter().map[String](fn(x) { x.to_string() }).collect()
  let total = xs.iter().fold[U8](250, fn(acc, x) { acc.wrapping_add(x.to_u8().unwrap()) })
  let half = Some(4).map[F64](fn(x) { x.to_f64() / 8.0 })
  let r: Result[Int, Int] = Err(7)
  println((words, total, half, r.map_err[String](fn(code) { "code " + code.to_string() })))
}
```

```text title="実行結果"
(["1", "2", "3"], 0, Some(0.5), Err("code 7"))
```

型引数を省略したときは、これまでどおりクロージャーの引数の型や束縛の型注釈から推論します（[ADR 0150](https://github.com/ks250206/shiki-lang/blob/main/specification/0150-explicit-type-arguments-and-builder-hints.md)、[ADR 0169](https://github.com/ks250206/shiki-lang/blob/main/specification/0169-type-argument-lists-and-standard-methods.md)）。

## 関数を引数にする

`fn(T) -> T` は、`T` を受け取って同じ型を返す純粋な関数の型です。引数として名前付き関数も無名関数も渡せます。

```shiki
fn map_twice[T](x: T, f: fn(T) -> T) -> T {
  f(f(x))
}

fn double(n: Int) -> Int { n * 2 }

fn main() effects { Console } {
  println(map_twice(5, double))
  println(map_twice(5, fn(n: Int) { n + 1 }))
}
```

```text title="実行結果"
20
7
```

## 外側の値を使う

クロージャは周囲にある不変の束縛を値として保持します。戻り型は本体から推論できます。引数の型は、ここでの `fn(Int) -> Int` のように期待される関数型があれば省略でき（`fn(x) { x * k }`）、期待される型がなければ `fn(x: Int)` のように書きます（[引数の型を省略したクロージャー](../../guide/functions/#引数の型を省略したクロージャー)）。

```shiki
fn times(k: Int) -> fn(Int) -> Int {
  fn(x: Int) { x * k }
}

fn main() effects { Console } {
  let triple = times(3)
  println(triple(14))
}
```

```text title="実行結果"
42
```

`let mut` の変数は、クロージャを作った時点の値で捕捉されます。後から変数を書き換えてもクロージャの中の値は変わらず、クロージャの中から代入すると `SHK-T004` になります。`Console` などのエフェクトを持つコールバックは、関数型に `effects { Console }` や行変数 `effects { e }` を書いて受け渡します（[コールバックに合わせてエフェクトを決める](../../guide/effects/)）。[構造体や列挙型にも型パラメータを使えます](../generic-data/)。
