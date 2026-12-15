# ADR 0160 — 同名のメソッドを持つトレイトと、トレイトを指定した呼び出し

採用。対象は型検査器（トレイトの実装の登録、メソッドの解決）と、一意性・`@no_alloc` の解析。新しい予約語と演算子は追加しない。実行時の表現は変わらない（型検査器が既存の形に書き換える）。Issue #215 の「1 つの型に、同名のメソッドを持つ 2 つのトレイト（またはトレイトと固有メソッドの同名）を実装できない」に対応し、[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md) で拒否した形を受け付ける。

```shiki
trait Named {
  fn name(self: Self) -> String
}

trait Labeled {
  fn name(self: Self) -> String
}

struct Cat { age: Int }

impl Cat {
  fn name(self: Self) -> String { "cat" }
}

impl Named for Cat {
  fn name(self: Self) -> String { "Tama" }
}

impl Labeled for Cat {
  fn name(self: Self) -> String { "No. " + self.age.to_string() }
}

fn call[T: Named](x: T) -> String { x.name() }

fn main() effects { Console } {
  let c = Cat { age: 3 }
  println((c.name(), call(c), Named.name(c), Labeled.name(c)))
}
```

```text title="実行結果"
("cat", "Tama", "Tama", "No. 3")
```

## 背景

メソッドは型と名前だけで選ばれていた。そのため、同じ名前のメソッドを宣言する 2 つのトレイトを同じ型に実装すると「X cannot implement both A and B because each declares a method 'name'」、トレイトのメソッドと同名の固有のメソッドを持つと「duplicate member」になっていた。トレイトを指定して呼ぶ構文もなかった。

## 決定

### 解決の規則

- 1 つの型は、同じ名前の受け手のメソッドを宣言する複数のトレイトを実装でき、トレイトのメソッドと同じ名前の固有のメソッドも持てる。フィールドと同じ名前のメソッド、固有の `impl` どうしの同名のメソッドは従来どおり SHK-T007 である。
- 具体的な型の値に対する `x.name()` は、固有のメソッドがあればそれを呼ぶ（Rust と同じ）。固有のメソッドがなく、1 つのトレイトだけが宣言していればそのメソッドを呼ぶ。2 つ以上のトレイトが宣言していれば SHK-T007「ambiguous method 'name' on X: A and B each declare it; call it as A.name(x) or B.name(x)」とする。型引数を持つトレイトの複数の具体化は、期待される型で選べる（[ADR 0161](0161-generic-traits.md)）。修飾名になったトレイトのメソッド（ある型が同名の固有のメソッドを持つため、`to_string` や `into` がすべての型で修飾名になる場合）も、標準の表示や変換より先にそのメソッドとして扱う。
- 型パラメータの `x.name()` は制約のトレイトのメソッドだけを見る。2 つの制約が宣言していれば、同じ文の SHK-T007 とする（従来の「ambiguous method 'name' in trait bounds」に書き方を加えた）。
- `dyn A` の `x.name()` は `A`（と親トレイト）のメソッドである。
- トレイトの既定の本体の中の `self.name()` は、制約 `Self: A` を通した呼び出しなので、そのトレイトのメソッドである。

### トレイトを指定した呼び出し `A.name(x, ...)`

- トレイト名の後にメソッド名を書き、受け手を最初の引数に渡すと、そのトレイトのメソッドを呼ぶ。受け手は具体的な型、制約に `A` を持つ型パラメータ、`dyn A` のどれでもよい。取り込んだモジュールのトレイトは `geo.A.name(x)` か、選んで取り込んだ `A.name(x)` と書く。
- 受け手が `A` を実装しなければ「Y does not implement A, so A.name does not apply to it」、`A` が宣言していないメソッドは「trait A declares no method 'nme'; did you mean 'name'?」、受け手がなければ「A.name(x) takes the receiver as its first argument」とする。
- `self` のない関連関数はこの形で呼べない。`Sum.zero()` か `T.zero()` と書く。

### 実行時の名前

実行時のメソッドは、型の名前とメソッドの名前で選ばれる（インタープリター、ネイティブ AOT・WASM AOT の `(owner, name)` の表、JavaScript の表）。この仕組みは変えない。

- プログラムのどこかで、ある型が同じ名前のメソッドを別のトレイトか固有の `impl` からも得るとき、そのトレイトのメソッド `(A, name)` を「修飾する」。修飾したメソッドは、それを実装するすべての型で `name#A` という実行時の名前を持つ。型ごとではなくトレイトのメソッドごとに決めるので、制約や `dyn` を通した呼び出しは、具体的な型が何であっても同じ名前で見つかる。既定の本体を受け継いだ実装も同じ名前で登録する。
- 型検査器は、修飾したメソッドを指す呼び出しを `x.name#A(...)` の呼び出しに書き換える（標準トレイトの `@cmp` などと同じ書き換えの仕組み、[ADR 0104](0104-standard-traits-and-derive.md)）。4 つのバックエンドは書き換えた式を低水準化するだけで、変更は要らない。
- 同名のメソッドのないプログラムは、実行時の名前も出力も従来と変わらない。

エディターの補完は修飾した名前を元の名前で示す。メソッドの型引数の明示（`p.identity[Int](1)`）も、修飾した名前のメソッドを選んでから確かめる。一意性の解析（`shiki build --explain`）と `@no_alloc` の検査は、型検査器が選んだメソッドを使う。型パラメータ `T: A + B` の両方の制約が同名のメソッドを宣言するときも、`A.get(x)` のようにトレイトを指定したときも、`@no_alloc` の検査は最初の制約ではなく型検査器が選んだトレイトのメソッドの `@no_alloc` を確かめる。トレイトオブジェクト（`x: dyn B`）に `A.get(x)` と書いたときも、`B.get` ではなく `A.get` の `@no_alloc` を確かめる。

### 関連関数

`self` のない関連関数は `Sum.zero()` のように型と名前で呼ぶので、同じ名前の関連関数を宣言する 2 つのトレイトは同じ型に実装できない。「X cannot implement both M and N because each declares the associated function 'zero'」（SHK-T007）とする。固有の関連関数（`X@zero`）とトレイトの関連関数（`X.zero`）は別の名前なので両立する（従来どおり）。

## 互換性

これまで SHK-T007 だったプログラムだけが通るようになる。同名のメソッドのない既存のプログラムの実行時の名前は変わらない。

## 試験

`tests/conformance/trait-method-names.shiki` を、インタープリター、ネイティブ、WASM（差分実行）と JavaScript（`crates/shiki-cli/tests/javascript.rs`）で照合する。`crates/shiki-interpreter/tests/diagnostics.rs` の `unsupported_trait_forms_say_what_to_write_instead` が、曖昧な呼び出し、トレイトを指定した呼び出しの誤り、関連関数の衝突の診断を確かめる。
