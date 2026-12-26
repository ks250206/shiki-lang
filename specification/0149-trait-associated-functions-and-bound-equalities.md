# ADR 0149 — トレイトの関連関数、制約の関連型の等式、`dyn` からの親トレイトのメソッド

採用。対象は構文解析器（制約の型引数、トレイトの宣言）、リンカー、型検査器、すべてのバックエンドの実行時（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい予約語と演算子は追加しない。Issue #215 の残りの項目に対応し、[ADR 0104](0104-standard-traits-and-derive.md)・[ADR 0119](0119-associated-functions-and-traits.md)・[ADR 0141](0141-collect-into-result-and-compound-operator-traits.md) の見送った項目の一部を扱う。

```shiki
trait Monoid {
  fn zero() -> Self
  fn combine(self: Self, other: Self) -> Self
}

struct Sum { v: Int }

impl Monoid for Sum {
  fn zero() -> Self { Sum { v: 0 } }
  fn combine(self: Self, other: Self) -> Self { Sum { v: self.v + other.v } }
}

fn fold_all[M: Monoid](xs: Array[M]) -> M {
  let mut acc = M.zero()
  for x in xs {
    acc = acc.combine(x)
  }
  acc
}

fn total[T: Add[T, Output = T]](xs: Array[T], start: T) -> T {
  let mut acc = start
  for x in xs {
    acc += x
  }
  acc
}

fn main() effects { Console } {
  let none: Array[Sum] = []
  println((fold_all([Sum { v: 2 }, Sum { v: 3 }]), fold_all(none), total([1.5, 2.5], 1.0)))
}
```

```text title="実行結果"
(Sum { v: 5 }, Sum { v: 0 }, 5)
```

## 背景

Issue #215 は、総称的なコードを書くときにトレイトで表せないことを挙げていた。

- 型パラメータから値を作る手段が、標準トレイトの `T.default()` と `T.parse(s)` に限られていた。単位元を返す `zero()` のような関数を利用者のトレイトに宣言できなかった。
- 制約 `T: Add` だけでは `x + y` の型が `T.Output` になり、`T` の変数に足し戻せない。`acc += x` は総称関数の中で型エラーだった（ADR 0141 の見送った項目）。制約に型引数を書くと「`Add[...]` is not supported as a bound」と拒否された。
- `trait B: A` の `dyn B` から `A` のメソッドを呼べなかった。
- 実装のメソッドの効果が宣言と完全に一致しなければならず、`Console` を宣言したメソッドを何もしない実装で書けなかった。
- 型引数を持つトレイト、トレイトのメソッドの型引数、同名のメソッドを持つ 2 つのトレイトの実装は、それぞれ「expected '{'」「expected '('」「duplicate member」のように、原因の分からない診断になっていた。

## 決定

### トレイトの関連関数

- トレイトの宣言に `self` のない関数（`fn zero() -> Self`、`fn of(n: Int) -> Self`）を書ける。実装の `impl Monoid for Sum` は同じ名前・引数・戻り値の関数を `self` なしで定義する。`self` を付けると「'zero' is an associated function of the trait; remove self」になる。
- 呼び出しは 3 通りである。型パラメータからの `M.zero()`（`M` にその関数を宣言するトレイトの制約が要る。なければ「add the bound M: Monoid」）、具体的な型からの `Sum.zero()`、実装の中の `Self.zero()`。取り込んだモジュールの型は `geo.V.of(4)` と書く。総称的な型の実装（`impl[T: Monoid] Monoid for Pair[T]`）の中でも `T.zero()` を呼べる。
- 関連関数には既定の本体を書けない（「an associated function of a trait cannot have a default body」）。既定の本体は `Self` の型が分からないまま一度だけ検査されるので、どの型の関数を呼ぶかを決められない。
- `self` を受け取る既定のメソッド本体から `Self.tag()` のように関連関数を呼ぶ記述は、凍結された Stage 0 インタプリタでは `Self` の制約不足として `SHK-T007` になる。Stage 2 コンパイラ（#786）は単相化によって `Self` を具象型へ解決するため、`native`・`wasm-gc`・`wasm`・`wasip2`・`js` の各コンパイル先でそのまま動作する。Stage 0 との互換が必要なコードは `impl` 本体の中から `Self.tag()` を呼ぶ。
- 関連関数を宣言するトレイトは `dyn` にできない。値がないので、どの型の関数を呼ぶかを実行時に決められない。
- 値に対して `x.zero()` と書くと「'zero' is an associated function without self: call it on the type, as in Sum.zero()」になる。

実行時は、`Default` と `Parse`（ADR 0104）と同じ型記述子の受け渡しを使う。関連関数を持つトレイト（親トレイトを通したものを含む）の制約 `M: Monoid` は、関数に隠れた引数 `@M` を加え、呼び出し側が具体的な型の記述子を渡す。`M.zero()` は記述子から `Sum.zero` を選んで呼ぶ。4 つのバックエンドはこの経路を共有しており、新しい組み込みは要らない。取り込んだモジュールのトレイトでも同じで、構文解析器はモジュールの情報に「関連関数を持つトレイト」の集合を加えた。

関連関数を持つトレイトや `Default`・`Parse` の制約を持つ `async fn` も、直接の `await` や `Task.join` / `Task.zip` / `Task.select` / `Task.timeout` などのタスク呼び出しでは同様に隠れた引数 `@M` を受け渡す。非同期コールバックとして関数名をそのまま渡すことはできないため、必要な場合は非同期クロージャで包んで呼ぶ。

### 制約の関連型の等式

- 関数の型パラメータの制約に、関連型の等式を書ける。`T: Add[T, Output = T]`、`T: Add[Output = T] + Mul[Output = T]`、`T: Neg[Output = T]`、関連型を持つ利用者のトレイトの `S: Source[Item = Int]`。
- 関数の中では `T.Output` が `T` と同じ型になる。`acc += x`、`acc = acc + a[i] * b[i]`、`s.first() + 1` が型検査を通る。
- 呼び出しでは、具体化した型の関連型が等式の右辺と一致するかを検査する。一致しなければ「Add.Output of M is Int, but a bound requires Add[Output = M]」（SHK-T007）。総称関数から総称関数を呼ぶときは、呼び出し側の等式で解く。
- 演算子のトレイトの位置引数（右辺の型）は、制約する型パラメータ自身だけを書ける。`T: Add[Int, Output = T]` は「the right operand of Add in a bound must be T itself」とする。型パラメータの演算子は両辺が同じ型であることを前提に実装されている（ADR 0104）。ほかの右辺の型は具体的な型の `impl` で書く。
- 等式は関数の制約だけに書ける。`struct S[T: Add[Output = T]]` や `impl[T: Add[Output = T]]` は「supported on functions only」とする。`From[Int]` のような関連型でない型引数の制約は、従来どおり拒否する。
- 等式のない `T: Add` の `a + b` を `T` として使うと、従来の「expected T, found T.Output」に「write the bound as T: Add[Output = ...]」の案内を加えた。

等式は型検査だけの情報で、実行時の表現は変わらない。インタープリターの `s += t` の文字列の高速経路が、総称関数の中で演算子トレイトの複合代入（ADR 0141 で右辺を新しい値全体に書き換えたもの）にも適用され、`"a" + "ab"` を作っていた。等式によって初めて到達できる経路で、高速経路を書き換えのない代入に限って直した。

### `dyn` と親トレイト

- `dyn B` から、`B` の親トレイト（推移的に）のメソッドを呼べる。`dyn B` の値を `T: A` の引数に渡せる。
- 親トレイトのどれかが `dyn` にできないとき、`B` も `dyn` にできない（「its supertrait A cannot: ...」）。`dyn B` の値から `A` のメソッドを呼べることを保証するためである。

実行時の `dyn` の値は具体的な値そのもので、メソッドは名前で選ばれるので、各バックエンドに変更は要らない。

### 効果の少ない実装

実装のメソッドは、宣言の効果の部分集合を使ってよい。非同期のコールバックの扱い（呼び出し規約）と効果の行の変数は宣言と同じでなければならない。トレイトや `dyn` を通した呼び出しは宣言の効果を要求し、具体的な型の値で直接呼ぶときは実装の効果だけを要求する。宣言にない効果を使うと「performs effects { Clock } that the trait does not declare」とする。

あわせて、実装と宣言の不一致の診断を、引数（「must take the parameters the trait declares: (Int)」）、戻り値（「must return N as the trait declares, not Int」）、効果に分けた。これまでは一律に「must match the trait signature and effects」だった。

### 理由を示して拒否するもの

- 型引数を持つ利用者のトレイト `trait Conv[T]`：「a trait cannot have type parameters yet; declare the varying type as an associated type」（SHK-P001）。EBNF の `trait_decl` は `[ generics ]` を含むが、実装の選択（`impl Conv[Int] for X` と `impl Conv[String] for X` の両立）、制約、`dyn` のすべてに型引数が要る。関連型（1 つの型に 1 つの実装）で多くの用途を表せるので、今回は見送る。
- トレイトのメソッド固有の型引数 `fn conv[U](...)`：「a trait method cannot have its own type parameters yet」（SHK-P001）。固有の `impl` のメソッドの型引数（ADR 0142）は使える。
- 同名のメソッドを宣言する 2 つのトレイトの同じ型への実装：「X cannot implement both A and B because each declares a method 'name'」（SHK-T007）。メソッドは型と名前だけで選ばれ、`A.name(x)` のような修飾した呼び出しの構文もないので、どちらを呼ぶかを表せない。

## 見送った項目

- 型引数を持つ利用者のトレイト、トレイトのメソッドの型引数、同名のメソッドを持つトレイトの両立（上記）。
- `U8` などの幅を指定した整数を、総称関数の中で演算子のトレイトの型として使うこと。JavaScript の実行時は幅を値に持たないので、`@add` のような型パラメータの演算で桁あふれの規則を選べない。等式の有無にかかわらず「fixed-width integers use arithmetic operators only outside generic functions」（SHK-T007）のままにする。対応するには、関連関数と同じ型記述子を演算子の制約にも渡す必要がある。
- `struct` と `impl` の制約の等式、`From[T]` のような関連型でない型引数の制約。
- 関連関数の既定の本体。

## 検証

- `tests/conformance/trait-associated-functions.shiki` と `tests/conformance/bound-equalities.shiki` を、インタープリター、ネイティブ、WASM、JavaScript で実行し、同じ出力になることを確かめる（`crates/shiki-cli/tests/javascript.rs` の比較対象と、差分実行の対象）。
- `crates/shiki-interpreter/tests/diagnostics.rs` で、関連関数・等式・効果・拒否する形の診断を確かめる。`crates/shiki-interpreter/tests/packages.rs` で、取り込んだモジュールのトレイトの関連関数（`T: geo.Zero`、親トレイトを通した `T.zero()`、`geo.V.of(4)`）を確かめる。
