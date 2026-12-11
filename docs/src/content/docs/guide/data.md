---
title: 構造体と列挙型
description: struct で複数の値をまとめ、enum で状態ごとに異なるデータを表します。
---

## 構造体を作る

`struct` は名前の付いたフィールドをまとめる型です。作成時にすべてのフィールドを一度ずつ指定します。フィールドは `値.名前` で読み取ります。

```shiki title="point.shiki"
struct Point {
  x: Int,
  y: Int,
}

fn norm2(p: Point) -> Int {
  p.x * p.x + p.y * p.y
}

fn main() effects { Console } {
  let p = Point { x: 3, y: 4 }
  println(norm2(p))
}
```

```text title="実行結果"
25
```

フィールドが同じでも、別の名前で宣言した構造体は異なる型です。構造体は値として渡され、変数に新しい値を代入しても以前の値を持つほかの変数には影響しません。

## 列挙型で状態を表す

`enum` は複数の選択肢のどれかひとつを表します。選択肢を作る名前をコンストラクタと呼びます。各コンストラクタには異なる数や型の値を持たせられます。

```shiki title="reading.shiki"
enum Reading {
  Missing,
  Measured(Int),
  Range(Int, Int),
}

fn representative(r: Reading) -> Int {
  match r {
    Missing => 0,
    Measured(value) => value,
    Range(lo, hi) => (lo + hi) / 2,
  }
}

fn main() effects { Console } {
  println(representative(Reading.Range(10, 20)))
}
```

```text title="実行結果"
15
```

`Range(10, 20)` と `Reading.Range(10, 20)` は同じ値を作ります。現在は大文字から始め、関数名やほかの列挙型のコンストラクタ名と重複しない名前を使います。

## 再帰的なデータ

木の枝には同じ型の部分木を持たせられます。葉から値を集める関数も、木の構造に合わせて再帰的に書けます。

```shiki
enum Tree { Leaf(Int), Branch(Tree, Tree) }

fn sum(t: Tree) -> Int {
  match t {
    Leaf(n) => n,
    Branch(l, r) => sum(l) + sum(r),
  }
}

fn main() effects { Console } {
  println(sum(Branch(Leaf(3), Leaf(5))))
}
```

```text title="実行結果"
8
```
