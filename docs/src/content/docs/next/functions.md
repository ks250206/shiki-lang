---
title: ジェネリクスとクロージャ
description: 型パラメータと関数型、値の捕捉を使って汎用的な関数を書きます。
---

:::note[次期版 · v0.2 開発中]
ここからは型付き map を実装した開発版の構文です。`shiki doctor` の一覧に `Generics` がある版で試してください。
:::

## 型パラメータ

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

クロージャは周囲にある不変の束縛を値として保持します。引数には型注釈を付けます。戻り型は本体から推論できます。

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

`let mut` の変数を直接捕捉すると `SHK-T006` になります。現在の値を使うには、クロージャを作る前に `let snapshot = x` のように不変の名前に束縛します。Console 副作用を持つコールバックやユーザー定義型のジェネリクスは未対応です。
