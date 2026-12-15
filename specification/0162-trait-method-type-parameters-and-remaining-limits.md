# ADR 0162 — トレイトのメソッドの型引数と、Issue #215 の残りの制限

採用。対象は構文解析器、型検査器。新しい予約語と演算子は追加しない。実行時の表現は変わらない。Issue #215 の「トレイトのメソッドの型引数」に対応し、残りの項目（特殊化した impl のうちトレイトの実装、固定幅整数と総称の演算子トレイト）の扱いを定める。

```shiki
trait Container {
  fn size(self: Self) -> Int
  fn fold[A](self: Self, init: A, f: fn(A, Int) -> A) -> A
}

struct Bag { items: Array[Int] }

impl Container for Bag {
  fn size(self: Self) -> Int { self.items.len() }
  fn fold[A](self: Self, init: A, f: fn(A, Int) -> A) -> A {
    let mut acc = init
    for x in self.items {
      acc = f(acc, x)
    }
    acc
  }
}

fn digits[C: Container](c: C) -> String { c.fold("", fn(a, x) { a + x.to_string() }) }

fn main() effects { Console } {
  let b = Bag { items: [1, 2, 3] }
  println((b.fold(0, fn(a, x) { a + x }), digits(b)))
}
```

```text title="実行結果"
(6, "123")
```

## 決定

### トレイトのメソッドの型引数

- トレイトのメソッドと関連関数は、自身の型引数を持てる（`fn fold[A](...)`、`fn build[U](v: U) -> Self`）。型引数の名前は `Self` とトレイトの型引数（[ADR 0161](0161-generic-traits.md)）と別でなければならない。
- 型引数に制約は書けない（「a type parameter of the trait method 'fold' takes no bound yet」）。`Default`・`Parse`・関連関数を持つトレイトの制約は、呼び出し時に型の記述子を受け渡す（[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）が、制約や `dyn` を通した呼び出しでは渡す経路がないためである。制約の要る処理は、トレイトの外の総称関数に書く。
- 実装のメソッドは、トレイトの宣言と同じ名前・同じ順の型引数を宣言する（`impl` の型引数の後に置かれる）。違えば「method 'fold' must declare the type parameters the trait declares: [A]」（SHK-T007）。標準トレイトのメソッドに型引数を書くと「method 'cmp' of Ord takes no type parameters」とする。
- 型引数は呼び出しごとに決まる。具体的な型の値、制約、`dyn`、トレイトを指定した呼び出し（[ADR 0160](0160-same-named-trait-methods.md)）、既定の本体を受け継いだ実装のどれでも、型検査器は呼び出しごとに新しい型変数を作る。総称関数の引数と同じく、型引数の値は複製できなければならない。
- 型引数は型検査だけの情報で、実行時には消える。`dyn` の値からも呼べる。

### 1 つの具体化に対するトレイトの実装

`impl Display for Box[Int]` のように、型引数を具体的な型にしたトレイトの実装は扱わない。実行時のトレイトのメソッドは型の名前（`Box`）で選ばれるので、`Box[Int]` と `Box[String]` に別の実装を持てず、型検査器の `T: Display` の判定も型の名前で行っている。従来の「impl target must use each declared type parameter in order」を「a trait is implemented for every instance of a generic type, not for one such as Box[Int]; write impl[T] Display for Box[T], or put the methods in an inherent impl Box[...] { ... }」（SHK-T007）にした。固有の `impl Box[Int] { ... }`（[ADR 0142](0142-specification-examples-and-specialized-impls.md)）は従来どおり使える。

### 固定幅整数と総称の演算子トレイト

`U8` などの幅を指定した整数を、総称関数の中の演算子のトレイト（`T: Add[Output = T]`）の型に使うことは、引き続き扱わない。JavaScript の実行時は値に幅を持たないので、`@add` のような型パラメータの演算で桁あふれの規則を選べない（ADR 0149）。対応するには、関連関数と同じ型の記述子を演算子の制約にも渡し、4 つのバックエンドの演算をそれで選ぶ必要がある。診断は従来どおり「U8 does not implement Add, so Add.Output is undefined; fixed-width integers use arithmetic operators only outside generic functions」（SHK-T007）である。

## Issue #215 の項目の状況

| 項目 | 状況 |
| --- | --- |
| `trait Conv[T]` | ADR 0161 |
| トレイトの関連関数と `T.zero()` | ADR 0149 |
| 制約の関連型の等式 `T: Add[T, Output = T]` | ADR 0149 |
| 固定幅整数と総称の演算子トレイト | 見送り（上記） |
| 同名のメソッドを持つ 2 つのトレイト、トレイトと固有のメソッドの同名 | ADR 0160 |
| `dyn` からの親トレイトのメソッド | ADR 0149 |
| 宣言より少ない効果の実装 | ADR 0149 |
| `Result[Array[T], E]`・`Option[Array[T]]` への `collect()` | ADR 0141 |
| トレイトのメソッドの型引数 | 本 ADR |
| 特殊化した固有の impl（`impl Box[Int]`、`impl Point[F64]`） | ADR 0142。トレイトの実装は見送り（上記） |

## 互換性

これまで構文エラー（「a trait method cannot have its own type parameters yet」）だったトレイトのメソッドの型引数と、SHK-T007（「declare type parameters on the impl」）だった実装のメソッドの型引数が使えるようになる。トレイトの実装のメソッドに制約を書くと「declare bounds on the impl」になる（従来は型引数と同じ文だった）。

## 試験

`tests/conformance/generic-traits.shiki` の `Container` が、具体的な型、制約、`dyn`、トレイトを指定した呼び出し、既定の本体のメソッドの型引数を、インタープリター、ネイティブ、WASM と JavaScript で照合する。`crates/shiki-interpreter/tests/diagnostics.rs` が拒否する形の診断を確かめる。
