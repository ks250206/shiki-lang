# ADR 0161 — 型引数を持つトレイト

採用。対象は構文解析器（トレイトの型引数、制約の型引数）、リンクの後の展開、型検査器。新しい予約語と演算子は追加しない。実行時の表現は変わらない。Issue #215 の「`trait Conv[T] { ... }` がパースエラー（仕様の EBNF には `trait_decl [generics]` がある）」に対応し、[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md) で見送った項目を扱う。

```shiki
trait Conv[T] {
  fn conv(self: Self) -> T
}

struct Point { x: Int, y: Int }

impl Conv[String] for Point {
  fn conv(self: Self) -> String { "(" + self.x.to_string() + ", " + self.y.to_string() + ")" }
}

impl Conv[Int] for Point {
  fn conv(self: Self) -> Int { self.x + self.y }
}

fn label[X: Conv[String]](x: X) -> String { "<" + x.conv() + ">" }

fn main() effects { Console } {
  let p = Point { x: 1, y: 2 }
  let s: String = p.conv()
  let n: Int = p.conv()
  println((s, n, label(p), Conv[Int].conv(p)))
}
```

```text title="実行結果"
("(1, 2)", 3, "<(1, 2)>", 3)
```

## 決定

### 具体化ごとのトレイト

- `trait Conv[T] { ... }` は型引数を持つトレイトである。型引数は型（定数でない）で、制約を書けない（「a type parameter of a trait takes no bound」）。
- `Conv[String]` と書いた使用は、`T` を `String` に置き換えたトレイト `Conv[String]` を指す。具体化（型引数の組）ごとに別のトレイトで、1 つの型が `Conv[String]` と `Conv[Int]` の両方を実装できる。具体化どうしは同じ名前のメソッドを宣言するので、[ADR 0160](0160-same-named-trait-methods.md) の規則で実行時の名前を修飾する。
- 具体化は使われた所だけで作る。`impl Conv[String] for P` と関数の制約 `X: Conv[String]` が具体化を作る。関連型（`type Out`）、既定の本体、関連関数（`fn build(v: T) -> Self`）、制約の関連型の等式（`X: Conv[String, Out = Int]`）は通常のトレイトと同じである。
- 型の別名（`type Text = String`）を通すと同じ具体化を二通りに書ける。`Conv[Text]` と `Conv[String]` が両方現れたら「Conv[String] and Conv[Text] name the same instance of Conv; write its type arguments one way」（SHK-T007）とする。

### 呼び出し

- 具体的な型の値の `p.conv()` は、その型が実装する具体化が 1 つならそれを呼ぶ。2 つ以上なら、期待される型（`let s: String = p.conv()`、関数の引数、戻り値）に戻り値の型が一致する具体化を選ぶ。期待される型は、ブロックの値、`if` の両方の分岐、match の各腕にも届く（`fn text(p: P) -> String { p.conv() }`）。`into()` と `try_into()`（ADR 0104）も同じである。型引数を明示した呼び出し（`p.conv[Bool](true)`）も期待される型で選ぶ。比べる戻り値の型では、`impl[T]` の型パラメータを受け手の型引数に置き換える（`Wrap[Bool]` の受け手で `(Int, Self)` は `(Int, Wrap[Bool])`）。メソッド自身の型パラメータ（`fn pair[U](self: Self, x: U) -> (T, U)` の `U`）は未定のまま比べ、期待される型 `(String, Bool)` に合う具体化を選ぶ。制約による選択でも同じである。
- 既定の本体は具体化ごとに複製され、具体化ごとに型が付く。型検査器は式の型や選んだメソッドを位置で記録するので、2 つ目以降の具体化の複製は、同じ長さの合成された位置（`Span::SYNTHETIC` 以降）に移す。`Program::shifted` がその範囲と元の位置を持ち、型検査の診断、`shiki run` の実行時エラー、組み込み済みのネイティブ・WASM・JavaScript の実行時エラーは元の行と列を示す。最初の具体化の本体は元の位置のままで、エディターのホバーや定義への移動はそちらを指す。決まらなければ SHK-T007 とし、`Conv[Int].conv(x) or Conv[String].conv(x)` と期待される型の注釈を案内する。
- `Conv[Int].conv(p)` は具体化を指定した呼び出しである（ADR 0160 の `A.name(x)` と同じ）。角括弧の中は型の名前と入れ子の型引数で 1 つだけ書ける（[ADR 0150](0150-explicit-type-arguments-and-builder-hints.md) の `Box[U8].of(200)` と同じ制限）。どの型も実装しない具体化は「no type implements Conv[String]」とする。
- 制約 `X: Conv[String]` を持つ型パラメータの `x.conv()` は `Conv[String]` のメソッドである。`X: Conv[String] + Conv[Int]` のように 2 つの具体化を制約に持てば、期待される型で選ぶ。具体化ごとに関連型の等式を書ける（`X: Conv[Int, Out = Int] + Conv[String, Out = String]`）。同じ等式の重複は、1 つの具体化の中でだけ SHK-P001 とする。期待される型で具体化を選ぶときは、その制約の等式で関連型を解決してから比べる（`let a: Int = x.swap(1)` は `Swap[Int, Out = Int]` を選ぶ）。期待される型で選ぶのは、候補がすべて同じ総称トレイトの具体化のときだけで、無関係なトレイトどうしは従来どおり修飾呼び出しが必要（ADR 0160）。既定の本体を具体化するときは、メソッドの明示的な型引数（`h.id[T](x)`、`h.id[Option[T]](x)`）の `T` も置き換える。ただし、その本体で値として束縛した名前（引数 `T: Int` を `xs[T]` と添字に使う場合など）は、その束縛の有効範囲の添字の中では値のまま残す（クロージャの引数 `T` は、クロージャの外の `h.id[T](x)` に影響しない）。型注釈（`let y: T`）の `T` は置き換える。型パラメータを持ち主とする `T.default()`・`T.parse(s)`・`T.from(x)` も、`Int.default()` や `Box[U8].default()` に置き換える（制約を持たない `T` の利用者定義の関連関数は、もともと呼べない）。後の具体化へ移した本体の `0i64` は、接尾辞の情報も移すので、具体化の順序で結果が変わらない。REPL でも、入力から組み立てたプログラムをファイルと同じく展開してから検査する。

### 展開の仕組み

型を書いた位置の名前はリンクで解決される（モジュールの修飾、選んだ取り込み）。そこで、リンクの後に構文木を展開する（`shiki_syntax::expand_generic_traits`）。

1. 型引数を持つトレイトを `Program::templates` に移す。
2. `impl Conv[String] for P` の対象のトレイトの名前を具体化の名前 `Conv[String]`（取り込んだモジュールのトレイトは `geo::Conv[geo::P]` のように修飾した名前）に置き換える。
3. 関数の制約の型引数は、構文解析で `@0 = String` という等式として持ち、展開で制約のトレイトの名前を具体化の名前に置き換える。等式は、同じ型パラメータと同じトレイトの制約のうち、その前に書いた最も近いものに属する。そのため `X: Conv[String] + Conv[Int]` の 2 つの制約はそれぞれの型引数を保つ。
4. 使われた具体化ごとに、メソッドの引数・戻り値と、既定の本体の引数・戻り値・本体の中の型（`let x: T` の注釈、クロージャの引数と戻り値、明示した型引数、量化子の型）の `T` を置き換えたトレイトを加える。

型検査器と 4 つのバックエンドは、型引数のないトレイトだけを扱う。具体化に対する呼び出しは、型検査器が ADR 0160 の修飾した名前に書き換える。

### 理由を示して拒否するもの

- `impl[T] Conv[T] for Wrapper[T]` のように `impl` の型引数を具体化の型引数に書くこと：「the type arguments of Conv in an impl must be concrete types, not the impl's type parameters」。実行時のメソッドは具体化の名前で選ばれ、型パラメータの具体化は実行時に名前が決まらないためである。型引数ごとに `impl` を書く。
- `fn f[T, X: Conv[T]]` のように関数の型パラメータを制約の型引数に書くこと：「a bound on the generic trait Conv takes concrete type arguments, not type parameters」。同じ理由による。
- 構造体と `impl` の制約、親トレイト（`trait B: Conv[Int]`）：「the generic trait Conv can be a bound of a function only」。
- `dyn Conv[Int]`：「a trait object of a generic trait (dyn Conv[...]) is not supported yet」（SHK-P001）。`dyn` の型の構文に型引数の位置がないためである。
- 型引数の数の誤り（`impl Conv for P`）：「the generic trait Conv takes 1 type argument(s), found 0; write Conv[T] with types for T」。型引数を持たないトレイトに型引数を書くと「trait Plain has no type parameters」。

## 互換性

これまで構文エラー（「a trait cannot have type parameters yet」）だった `trait Conv[T]` が使えるようになる。標準トレイトの `From[T]` などの扱い（ADR 0104）と、`From[...]` を制約に書けないことは変わらない。

## 試験

`tests/conformance/generic-traits.shiki` を、インタープリター、ネイティブ、WASM（差分実行）と JavaScript で照合する。取り込みのあるモジュール（名前を修飾する経路）で書いた。`crates/shiki-interpreter/tests/diagnostics.rs` の `unsupported_trait_forms_say_what_to_write_instead` が拒否する形の診断を、`a_bound_names_two_instances_of_a_generic_trait` が 1 つの制約に 2 つの具体化を書いた形の実行と曖昧な呼び出しの診断を確かめる。
