# ADR 0174 — 自分のトレイトを組み込みの型に実装する（孤児規則）

採用。対象は構文解析器（`impl ... for (A, B)`）、型検査器（実装の登録、メソッドの解決、制約と `dyn` の検査）、すべてのバックエンドの実行時（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい予約語・演算子・prelude の名前は追加しない。Issue #238 に対応する。

```shiki
trait Show {
  fn show(self: Self) -> String
}

impl Show for Int {
  fn show(self: Self) -> String { "#" + self.to_string() }
}

impl Show for String {
  fn show(self: Self) -> String { "'" + self + "'" }
}

impl[T: Show] Show for Array[T] {
  fn show(self: Self) -> String {
    "[" + self.iter().map(fn(x: T) { x.show() }).collect().join(" ") + "]"
  }
}

impl[A: Show, B: Show] Show for (A, B) {
  fn show(self: Self) -> String { self.0.show() + " => " + self.1.show() }
}

fn describe[T: Show](x: T) -> String { "<" + x.show() + ">" }

fn main() effects { Console } {
  println(5.show())
  println(describe([(1, "one"), (2, "two")]))
  let items: Array[dyn Show] = [3, "four", [5, 6]]
  for item in items {
    println(item.show())
  }
}
```

```text title="実行結果"
#5
<[#1 => 'one' #2 => 'two']>
#3
'four'
[#5 #6]
```

## 背景

`impl` は対象の型を宣言したモジュールにしか書けず、`impl Show for Int` は SHK-T007「impl requires a struct or enum defined in this module」だった。SPECIFICATION.md の孤児規則は「trait または対象型が当該パッケージに属する実装のみ原則許可」で、トレイトが自分のものなら対象型は組み込みでもよいと読める。表示や変換のトレイトを数値・文字列・配列に揃えて実装できず、総称のトレイト（[ADR 0161](0161-generic-traits.md)）の `impl Conv[Int] for Int` も書けなかった。組み込みの型への実装は、標準の演算子トレイトに自分の型を引数として渡す形（`impl Mul[Vec2] for F64`、[ADR 0104](0104-standard-traits-and-derive.md)）だけだった。

## 決定

### 孤児規則

Rust と同じく、`impl Trait for Type` は、トレイトか型のどちらかを `impl` と同じモジュールで宣言したときに書ける。

- 自分のモジュールのトレイトは、組み込みの型と他のモジュールの構造体・列挙型に実装できる。
- 実装できる組み込みの型は `Int`（`I64`）・`F64`・`Bool`・`Char`・`String`・`Unit`・固定幅整数（`I8`〜`I128`、`U8`〜`U128`）と、`Array[T]`・`Option[T]`・`Result[T, E]`・`Map[K, V]`・`Set[T]`・2〜12 要素のタプル（`impl[A, B] Show for (A, B)`）である。型引数を持つ型は、`impl[T: Show] Show for Array[T]` のようにすべての具体化に対して実装する（[ADR 0162](0162-trait-method-type-parameters-and-remaining-limits.md) と同じ）。型引数の数が合わなければ「impl must bind all receiver type parameters: Array takes 1, as in impl[T] Trait for Array[T]」、`Vector`・`Deque`・`Tensor` などそれ以外の型は「Show can be implemented for a struct or enum, or for a built-in type such as Int, ...」とする（どちらも SHK-T007）。
- 他のモジュールのトレイトを組み込みの型や他のモジュールの型に実装すると SHK-T007「impl requires the trait or the type to be declared in this module (orphan rule, ADR 0174): geo.Area is declared in another module and Int is a built-in type; declare a trait in this module and implement it instead」とする。標準トレイト（`Display`・`Add` など）も他のモジュールのトレイトと同じに扱い、組み込みの型には自分の型を引数に含む演算子トレイト（`impl Mul[Vec2] for F64`）および `From` / `TryFrom`（`impl From[Local] for String` や `impl From[Option[Local]] for Bool` など）だけを認める。その診断も孤児規則を示す。
- 組み込みの型の固有の `impl Int { ... }` は「an inherent impl cannot add methods to the built-in type Int; declare a trait in this module and implement it for Int」（SHK-T007）とする。
- 実装は重ならない。1 つのトレイトの実装はその型のすべての具体化を覆うので、同じ型（`I64` と `Int` は同じ型）に同じトレイトを 2 回実装すると従来どおり「duplicate trait implementation」（SHK-T007）である。

### メソッドの解決

- 組み込みの型の値に対する `5.show()` は、そのトレイトのメソッドを呼ぶ。組み込みの型がすでに同じ名前のメソッドを持つ（`"abc".len()`、`[1].is_empty()`、`to_string`・`into` などの標準のメソッドを含む）ときは組み込みのメソッドが優先する。型検査器が標準の表の外で型を付けるメソッド（`slice`・`collect`・`flat_map`・`pad_start`・`pad_end`・`matmul`）も、それを持つ型（`slice` は `Array`・`String`・`Vector`/`Matrix`、`collect`・`flat_map` は `Iterator`、`pad_start`・`pad_end` は `String`、`matmul` はテンソルと `Vector`/`Matrix`）でだけ優先し、ほかの組み込みの型ではトレイトのメソッドがその名前を使える（`1.slice()`）。固有のメソッドが優先する [ADR 0160](0160-same-named-trait-methods.md) と同じ規則で、トレイトのメソッドは `Measure.len("abc")`、制約 `T: Measure`、`dyn Measure` から呼ぶ。2 つのトレイトが同じ名前を宣言したときの曖昧さの診断と、期待される型による総称のトレイトの選択も ADR 0160・ADR 0161 と同じである。
- 制約 `T: Show`、`dyn Show`、トレイトの既定の実装の中の `self.show()` は、値の実装を実行時に選ぶ。組み込みの型は、型パラメータの制約、`impl` の制約（`impl[T: Show] Show for Array[T]` の `T`）、`dyn` への変換で、そのトレイトを実装していれば制約を満たす。
- `self` のない関連関数は `Int.zero()`・`Array.zero()` と型の名前で呼び、`T.zero()` は従来の型記述子（[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）で選ぶ。関連型（`type Item = Int`）とメソッド固有の型引数（`1.pick[Bool](true)`）も使える。
- 自分のトレイトを他のモジュールの型に実装したとき、非公開のトレイトのメソッドは `impl` を書いたモジュールから呼べる。

### 実行時の名前と選び方

- 組み込みの型に実装したトレイトのメソッドは、すべて修飾した実行時の名前 `show#Show` を持つ（ADR 0160 の修飾をこのトレイトのメソッド全体に適用する）。組み込みのメソッドの名前は `#` を含まないので、実行時に組み込みのメソッドと取り違えない。そのトレイトを実装する構造体・列挙型のメソッドも同じ名前になる。
- メソッドの表の持ち主は、組み込みの型の名前（`Int`・`U8`・`String`・`Array`・`Option`・`Result`・`Map`・`Set`）、タプルは要素の数を付けた `@tuple2` などである。インタープリター、ネイティブ AOT、WASM AOT は値からこの名前を求める（`hooks::value_owner`）。静的な呼び出しの記述子 `@tuple[Int,Int]` は `@tuple2` の関数を選ぶ。
- JavaScript は、型の分かっている呼び出しを静的に実装へ結び、制約と `dyn` を通した呼び出しは値の表現（`BigInt`・数・文字列・真偽値・`undefined`・配列・`Map`・`Set`・列挙子の名前・タプルの要素の数）で選ぶ（`traitKey`）。

### JavaScript で区別できない型

JavaScript の実行時は `Int` と固定幅整数をどれも幅のない `BigInt` で、`Char` を 1 文字の文字列で表す（[ADR 0121](0121-nested-string-display.md)・[ADR 0163](0163-fixed-width-integers-in-operator-bounds.md)）。値から実装を選ぶ呼び出しは、`Int` と `U8`、`Char` と `String` を区別できない。4 つのターゲットで同じ結果にするため、型検査器は次を SHK-T007 とする。

- 1 つのトレイト（またはその親トレイト）を、整数の型の 2 つ以上、または `Char` と `String` の両方に実装したとき、それらの型の値を制約・`dyn`・`impl` の制約を通して使うこと、その型が受け継いだ既定の実装を呼ぶこと。「Char and String both implement Show, and a call through a bound, a trait object or a default method of Show picks the implementation from the value, which cannot tell Char from String on every target (ADR 0174); call a method that Char implements itself, on a value of known type」。
- 型の分かっている値に対する `'x'.show()`、`7u8.show()`、`Show.show('x')` は、静的に実装を選ぶので使える。

## 理由

- Rust の孤児規則に揃えた。トレイトか型のどちらかを自分が持つ実装だけを認めるので、2 つのモジュールが同じ型に同じトレイトを実装して衝突することはない。標準トレイトを組み込みの型に実装できないので、`5.to_string()` や `a + b` の意味がモジュールごとに変わることもない。
- 組み込みのメソッドを優先するのは、固有のメソッドを優先する ADR 0160 と同じ理由である。トレイトを追加しても既存の `xs.len()` の意味が変わらない。
- 実行時の名前を常に修飾するので、組み込みのメソッドの一覧を実行時に持たずに済み、既存の呼び出しの速さは変わらない。インタープリターとネイティブ AOT は、修飾した名前の呼び出しで持ち主が見つからないときだけ値から組み込みの型の名前を求める。
- JavaScript で区別できない型について、値に幅や種類を持たせる案は、すべての整数と文字の演算・比較・表示の表現と速さを変える（ADR 0163 と同じ判断）。制約を通した呼び出しに型記述子を渡す案は、`dyn` の値と `impl` のメソッドに渡す経路がない。区別が要る組み合わせだけを拒否し、型の分かっている呼び出しは使えるようにした。

## 見送った項目

- 区別できない型（`Int` と固定幅整数、`Char` と `String`）の 2 つ以上に実装したトレイトを、制約・`dyn`・既定の実装を通して使うこと。
- `F32` などの狭い浮動小数点数、`Vector`・`Matrix`・`Deque`・`BinaryHeap`・`EnumMap`・`Tensor`・物理量・関数の型への実装と、13 要素以上のタプルへの実装。
- エディターの補完に組み込みの型のトレイトのメソッドを出すこと。

## 互換性

これまで SHK-T007 だったプログラムだけが通るようになる。トレイトを組み込みの型に実装しないプログラムの実行時の名前・出力は変わらない。組み込みの型に実装したトレイトのメソッドは、構造体・列挙型でも修飾した実行時の名前になるが、利用者からは見えない。他のモジュールのトレイトの実装を拒否する診断の文面が変わる（コードは SHK-T007 のまま）。

## 試験

- `tests/conformance/builtin-trait-impls.shiki` で、スカラー・固定幅整数・`Unit`・`Array`・`Option`・`Result`・`Map`・`Set`・2 要素と 3 要素のタプル・構造体への実装、値・制約・`dyn`・`Show.show(x)`・既定の実装・親トレイトからの呼び出し、組み込みのメソッドの優先と、それを持たない型でのトレイトのメソッド（`1.slice()`・`[1, 2].collect()`）、整数の幅ごとと `Char`・`String` の静的な呼び出し、`Int.zero()` と `T.zero()`（タプルを含む）、総称のトレイト、関連型、メソッドの型引数を、インタープリター、ネイティブ、WASM（`crates/shiki-cli/tests/backends.rs`）と JavaScript（`crates/shiki-cli/tests/javascript.rs`）で照合する。
- `crates/shiki-interpreter/tests/builtin_traits.rs` で、他のモジュールの型への実装、孤児規則と固有の `impl`・型引数の数・対象外の型・重なりの診断、区別できない型を制約・`dyn`・`impl` の制約・既定の実装・親トレイトを通して使う場合の診断を確かめる。
- `tests/compile-fail/` の `orphan_standard_trait.shiki`・`inherent_builtin.shiki`・`builtin_trait_overlap.shiki`・`builtin_trait_indistinct.shiki` が SHK-T007 になることを確かめる。
