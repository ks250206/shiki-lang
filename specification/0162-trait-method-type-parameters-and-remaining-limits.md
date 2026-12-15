# ADR 0162 — トレイトのメソッドの型引数、固定幅整数と演算子の制約、Issue #215 の残りの制限

採用。対象は構文解析器、型検査器、JavaScript の生成と実行時。新しい予約語と演算子は追加しない。値の実行時の表現は変わらない。Issue #215 の「トレイトのメソッドの型引数」と「固定幅整数と総称の演算子トレイト」に対応し、残りの項目（特殊化した impl のうちトレイトの実装）の扱いを定める。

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

```shiki
fn total[T: Add[T, Output = T]](xs: Array[T], start: T) -> T {
  let mut acc = start
  for x in xs {
    acc += x
  }
  acc
}

fn main() effects { Console } {
  let bytes: Array[U8] = [10, 20, 30]
  println((total(bytes, 0u8), total([1, 2], 3)))
}
```

```text title="実行結果"
(60, 6)
```

## 決定

### トレイトのメソッドの型引数

- トレイトのメソッドと関連関数は、自身の型引数を持てる（`fn fold[A](...)`、`fn build[U](v: U) -> Self`）。型引数の名前は `Self` とトレイトの型引数（[ADR 0161](0161-generic-traits.md)）と別でなければならない。
- 型引数に制約は書けない（「a type parameter of the trait method 'fold' takes no bound yet」）。`Default`・`Parse`・関連関数を持つトレイトの制約は、呼び出し時に型の記述子を受け渡す（[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）が、制約を通した呼び出しでは渡す経路がないためである。制約の要る処理は、トレイトの外の総称関数に書く。
- 実装のメソッドは、トレイトの宣言と同じ名前・同じ順の型引数を宣言する（`impl` の型引数の後に置かれる）。違えば「method 'fold' must declare the type parameters the trait declares: [A]」（SHK-T007）。標準トレイトのメソッドに型引数を書くと「method 'cmp' of Ord takes no type parameters」とする。
- 型引数は呼び出しごとに決まる。具体的な型の値、制約、トレイトを指定した呼び出し（[ADR 0160](0160-same-named-trait-methods.md)）、既定の本体を受け継いだ実装のどれでも、型検査器は呼び出しごとに新しい型変数を作る。総称関数の引数と同じく、型引数の値は複製できなければならない。型引数は型検査だけの情報で、実行時には消える。
- Rust と同じく、自身の型引数を持つメソッドを宣言するトレイトは `dyn` にできない（「trait 'Container' cannot be used as dyn Container: method 'fold' declares its own type parameters」、SHK-T007）。実行時には型引数が消えるので技術的には呼べるが、型引数に制約を許す将来の拡張では `dyn` から型の記述子を渡せないので、最初から閉じておく。`dyn` が要るときは、型引数のないメソッドだけのトレイトに分ける。

### 1 つの具体化に対するトレイトの実装

`impl Display for Box[Int]` のように、型引数を具体的な型にしたトレイトの実装は扱わない。実行時のトレイトのメソッドは型の名前（`Box`）で選ばれるので、`Box[Int]` と `Box[String]` に別の実装を持てず、型検査器の `T: Display` の判定も型の名前で行っている。従来の「impl target must use each declared type parameter in order」を「a trait is implemented for every instance of a generic type, not for one such as Box[Int]; write impl[T] Display for Box[T], or put the methods in an inherent impl Box[...] { ... }」（SHK-T007）にした。固有の `impl Box[Int] { ... }`（[ADR 0142](0142-specification-examples-and-specialized-impls.md)）は従来どおり使える。

### 固定幅整数と総称の演算子トレイト

`U8`・`I16`・`U64`・`I128` などの固定幅整数は、総称関数の演算子のトレイトの制約（`T: Add[T, Output = T]`、`T: Sub`・`Mul`・`Div`・`Rem`、符号付きなら `Neg`）を満たす。

- 総称関数の本体の `a + b`・`acc += x`・`-x` は、型引数に選ばれた幅で計算し、桁あふれ・ゼロ除算・`I8.MIN / -1` などは型引数のない式と同じく SHK-R001・SHK-R002 になる。`Output` は引数と同じ型で、暗黙の変換はない（`total([1u8], 2u16)` は SHK-T001）。
- 満たすのは関数（`async fn` を含む）の制約で、直接の呼び出し、関数値（`let f = total`）、ほかの総称関数を経た呼び出し、本体の中のクロージャで使える。`impl[T: Add] Pair[T]`・構造体・トレイトの制約、メソッド自身の型引数の制約は満たさない（「U8 does not implement Add; a fixed-width integer satisfies an operator bound of a generic function, not of an impl, struct or trait (ADR 0162)」、SHK-T007）。符号なし整数は `Neg` を満たさない（「... an unsigned integer has no negation」）。
- `Eq`・`Hash`・`Ord`・`Display`・`Default`・`Parse` はこれまでどおり満たす。

実装。インタープリター、ネイティブ AOT、WASM AOT の値は幅を持つので、演算子のトレイトのフック（`@add` など）がそのまま幅のとおりに計算する。型検査器は、関数の署名の具体化（直接の呼び出し、関数値、`await`）で生じた演算子の制約の義務にだけ固定幅整数を許す。JavaScript の値は幅を持たない BigInt なので、総称関数がすでに受け取る型引数ごとの情報 `$shapes`（[ADR 0123](0123-format-every-value.md)）に、演算子の制約を持つ型引数の幅 `"T#w"` を加える。呼び出し側は具体化された型から幅を求め（型パラメーターなら自身の `$shapes` から渡し）、関数値はこれを束ねた包みになる。本体の演算子のフックは受け手が型パラメーターのとき幅を渡し、実行時はそれで桁あふれを検査する（幅がなければ従来どおり `Int`）。同時に、`await` した総称の `async fn` の呼び出しにも `$shapes` を渡すようにした（従来は渡しておらず、入れ子の `Char` の表示が違い得た）。

## Issue #215 の項目の状況

| 項目 | 状況 |
| --- | --- |
| `trait Conv[T]` | ADR 0161 |
| トレイトの関連関数と `T.zero()` | ADR 0149 |
| 制約の関連型の等式 `T: Add[T, Output = T]` | ADR 0149 |
| 固定幅整数と総称の演算子トレイト | 本 ADR（関数の制約） |
| 同名のメソッドを持つ 2 つのトレイト、トレイトと固有のメソッドの同名 | ADR 0160 |
| `dyn` からの親トレイトのメソッド | ADR 0149 |
| 宣言より少ない効果の実装 | ADR 0149 |
| `Result[Array[T], E]`・`Option[Array[T]]` への `collect()` | ADR 0141 |
| トレイトのメソッドの型引数 | 本 ADR |
| 特殊化した固有の impl（`impl Box[Int]`、`impl Point[F64]`） | ADR 0142。トレイトの実装は見送り（上記） |

## 互換性

これまで構文エラー（「a trait method cannot have its own type parameters yet」）だったトレイトのメソッドの型引数と、SHK-T007（「declare type parameters on the impl」）だった実装のメソッドの型引数が使えるようになる。トレイトの実装のメソッドに制約を書くと「declare bounds on the impl」になる（従来は型引数と同じ文だった）。従来 SHK-T007（「U8 does not implement Add, so Add.Output is undefined; fixed-width integers use arithmetic operators only outside generic functions」）だった、固定幅整数を総称関数の演算子の制約に渡すプログラムが動くようになる。既存のプログラムの結果は変わらない（`Int`・`F64`・利用者の型の演算は従来の経路のまま）。

## 試験

`tests/conformance/generic-traits.shiki` の `Container` が、具体的な型、制約、トレイトを指定した呼び出し、既定の本体のメソッドの型引数を、`tests/conformance/fixed-width-operator-bounds.shiki` が固定幅整数と演算子の制約（直接、関数値、総称関数を経た呼び出し、クロージャ、`async fn`、`U64`・`I128` の上限）を、インタープリター、ネイティブ、WASM と JavaScript で照合する。総称関数の本体での桁あふれは `crates/shiki-cli/tests/javascript.rs`（JavaScript）と `crates/shiki-cli/tests/backends.rs`（ネイティブ）でインタープリターと照合し、`crates/shiki-interpreter/tests/diagnostics.rs` が拒否する形の診断を確かめる。
