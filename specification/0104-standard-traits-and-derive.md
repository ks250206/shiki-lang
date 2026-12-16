# 0104 — 標準トレイトと `@derive`

採用。比較・ハッシュ・表示・既定値・変換・解析・反復・演算子を、利用者の型でも組み込み型と同じ書き方で使えるように、最小限の標準トレイトと `@derive` を導入する（#168）。[ADR 0003](0003-modules-traits-playground.md) と [ADR 0041](0041-type-system.md) で段階導入とした関連型と既定実装を、この ADR の範囲で完成させる。新しい依存クレート・npm パッケージ、予約語、演算子、優先順位、prelude の型名・値名は追加しない。

```shiki
@derive(Eq, Hash, Ord, Default, Display)
struct Version { major: Int, minor: Int }

impl Parse for Version {
  type Error = String
  fn parse(text: String) -> Result[Version, String] {
    let parts = text.split(".")
    if parts.len() != 2 { return Err("expected major.minor") }
    Ok(Version { major: parts[0].parse[Int]()?, minor: parts[1].parse[Int]()? })
  }
}

fn main() effects { Console } {
  let vs = ["1.10", "1.2"].iter().map(fn(s: String) { s.parse[Version]().unwrap() }).collect()
  println(vs.sorted())
  println(Map.new().insert(vs[0], "latest").get(vs[0]))
  println(Version.default() < vs[1])
}
```

これまで `<`、`sorted()`、`BinaryHeap`、`Map` のキー、`"42".parse` 相当の操作は組み込みの型だけに定義されており、利用者の型では列挙型と `match` や比較関数を毎回渡す必要があった。この ADR は、組み込みの型の振る舞いを変えずに、同じ操作を利用者の型へ開く。

## 標準トレイトの一覧

| トレイト | 要求 | 提供（既定実装） | 主な使い道 |
| --- | --- | --- | --- |
| `Eq` | なし（`@derive` 専用） | `eq`、`ne` | `==`、`!=`、他のトレイトの前提 |
| `Hash` | なし（`@derive` 専用、`Eq` を含む） | `hash() -> Int` | `Map` のキー、`Set` の要素 |
| `Ord` | `cmp(other) -> Int`（`Eq` が必要） | `min`、`max`、`clamp` | `<` `<=` `>` `>=`、`sorted`、`min`/`max`、`top_k`、`BinaryHeap`、`binary_search` |
| `Display` | なし | `to_string() -> String` | `println`、`print`、`format`、`to_string` |
| `Default` | `T.default() -> Self` | — | `[T: Default]`、`@derive(Default)` |
| `From[T]` | `Self.from(value: T) -> Self` | `value.into()` | 失敗しない変換 |
| `TryFrom[T]` | `type Error`、`Self.try_from(value: T) -> Result[Self, Self.Error]` | `value.try_into()` | 失敗し得る変換 |
| `Parse` | `type Error`、`Self.parse(text: String) -> Result[Self, Self.Error]` | `text.parse[T]()` | 文字列からの解析 |
| `Iterator` | `type Item`、`next() -> Option[(Self.Item, Self)]` | 遅延 `Iterator` の全メソッド | `for x in v`、`map`、`filter`、`collect` |
| `IntoIterator` | `type Item`、`into_iter() -> Iterator[Self.Item]` | — | `for x in v` |
| `Add[Rhs]` `Sub[Rhs]` `Mul[Rhs]` `Div[Rhs]` `Rem[Rhs]` | `type Output`、`add(rhs: Rhs) -> Self.Output` など | — | `+` `-` `*` `/` `%` |
| `Neg` | `type Output`、`neg() -> Self.Output` | — | 単項 `-` |
| `Index[Idx]` | `type Output`、`index(at: Idx) -> Self.Output` | — | `v[at]`（読み出しのみ） |
| `Error` | `message() -> String` | `source() -> Option[String]`（既定は `None`） | エラー値の共通の説明 |

- `Rhs` を省略した `Add` は `Add[Self]` を意味する。`From`・`TryFrom`・`Index` は型引数を必ず書く。
- `cmp` は負・0・正の `Int` を返す（`Int.cmp` と同じ規約）。`Ordering` 型は導入しない。
- `Hash.hash()` は値の正準な表現に対する 64 ビットの FNV-1a で、全ターゲットで同じ値になる。プロセスごとの乱数化はしない。
- `Error.source` は `Option[dyn Error]` ではなく `Option[String]` とする。`Error` はトレイトオブジェクトにでき（関連型と受け取り側以外の `Self` を持たない）、必要なら `dyn Error` を値として持てる。

## 解決規則と Edition 2026 互換

- 標準トレイトは `Send`・`Sync` のマーカー（[ADR 0047](0047-transfer.md)）と `Reader`・`Writer`（[ADR 0082](0082-io-udp-glob.md)）と同じトレイトの名前空間にだけ置く。`PRELUDE_TYPES`、`PRELUDE_VALUES`、`prelude::signatures()` には名前を追加しない。`shiki compat --against specification/edition-2026.json` は `"compatible": true` を返す。
- 同じ名前のトレイトを利用者が宣言すると、そのモジュールと、それを import したモジュールでは利用者のトレイトが優先する。Edition 2026 で `trait Display { fn show(self: Self) -> String }` や `trait Hash` を宣言していたプログラムは、そのまま同じ意味で動く。標準の意味が必要な場合は別名のトレイトを使う。
- 実装したメソッドは実行時には `@cmp`、`@add`、`@mul#F64`（トレイトの引数が実装する型と異なる場合）のような内部名で登録する。そのため `Duration.add` のような同名の固有メソッドと `impl Add for Duration` は衝突しない。`x.cmp(y)` のような通常のメソッド呼び出しでは、固有メソッドが標準トレイトのメソッドより優先する。
- 孤児規則は従来どおりで、実装は対象の型を宣言したモジュールに書く。組み込みの型（`F64`、`Int`、`String` など）を対象にした実装はどのモジュールでも書けるが、トレイトの引数がそのモジュールで宣言した型を含む必要がある（`impl Mul[Vec2] for F64`）。そうでなければ SHK-T007 で、組み込みの型が既に持つ演算や変換を上書きすることはできない。
- 組み込みの型の実装は固定である。`Int` は数値の全トレイトと `Eq`・`Hash`・`Ord`・`Display`・`Default`・`Parse` を持つ。`F64` は `Eq`・`Display`・`Default`・`Parse` と算術のトレイトを持ち、`Ord` と `Hash` は持たない（後述）。固定幅整数は `Eq`・`Hash`・`Ord`・`Display`・`Default`・`Parse` だけを持ち、総称関数の中の `+` には使えない。幅を総称関数の中で知る手段が全ターゲットで揃うまで、組み込みの演算子だけを使う。`String` は `Add` を持つ。`Array`・`Option` は `Eq`・`Hash`・`Display`・`Default`、`Result` は `Eq`・`Hash`・`Display` を持つ。`Array`・`Option`・`Result` は順序を持たない（[ADR 0091](0091-sorting-helpers.md)）。タプルは要素が持つ限り `Eq`・`Hash`・`Ord`・`Display`・`Default` を持つ。
- `Map` と `Set` のキーには、従来の整数・`Bool`・`Char`・`String` に加えて `Hash` を実装した利用者の型（構造体・列挙型）を使える。タプル・配列・`Option` は従来どおりキーにできない（SHK-T008）。利用者の型のキーは、型名の最後の部分、フィールド名、値の順の正準な構造順で並び、`Ord` の実装とは無関係に全ターゲットで同じ順に走査される。`SortedMap`・`SortedSet` のキーは従来どおり組み込みの型だけとする。

## トレイトの基盤

- **関連型**: `type Error`、`type Item`、`type Output` を実装で一度だけ指定する。トレイトの中では `Self.Item`、制約を付けた型パラメータでは `T.Item` と書ける（`fn read[T: Parse](s: String) -> Result[T, T.Error]`）。
- **既定メソッド**: トレイトのメソッドに本体を書くと既定実装になる。実装が同名のメソッドを書けば上書きし、書かなければ既定実装が使われる。既定実装の本体は `Self` に宣言したトレイトの制約だけを使える。既定実装の中から `Self.default()` のような静的メンバーは呼べない。
- **総称のトレイト**: `impl From[Int] for Meters`、`impl Mul[F64] for Vec2`、`impl Index[(Int, Int)] for Grid` のように、`impl` のトレイト名に型引数を付けられる。同じ型に引数の異なる実装を複数書ける（`Mul[F64]` と `Mul[Vec2]`）。トレイトの引数は `impl` の型パラメータを含められない。
- **制約**: `[T: Ord]`、`[T: Display + Default]` のように型引数を持たない標準トレイトを制約に使える。`[T: From[Int]]` のような型引数付きの制約は、引数を推論する規則を決めるまで SHK-P001 で拒否する。`Ord` と `Hash` の制約は `Eq` も与える。
- **静的メンバー**: `T.default()`、`T.parse(s)`、`text.parse[T]()`、`P.from(v)`、`P.try_from(v)` は型に属する呼び出しである。総称関数の型パラメータ `T` に対する `T.default()` と `T.parse(s)` は、呼び出し側が具体的な型の情報を隠れた引数として渡して解決する（実行時の型情報は持たない）。

## `@derive`

`@derive(...)` を `struct` と `enum` の宣言の直前に 1 回以上書ける（`newtype` にも書ける。[ADR 0189](0189-newtype-derive.md)）。`Eq`、`Hash`、`Ord`、`Default`、`Display` を指定でき、それ以外は SHK-T007 「cannot derive 'Clone'; @derive supports Eq, Hash, Ord, Default, Display」。`@` は既に `@test`・`@command` などの宣言の注釈に使っていた記号で、新しい字句は増えない。`shiki fmt` は `@derive(Eq, Hash, Ord)` の形で注釈を保つ。

- `Eq` は構造的な `==` そのものである。`==` は Edition 2026 から全ての値に構造的に定義されているため、`Eq` と `Hash` は手で実装できない（SHK-T007 「Eq is structural and cannot be implemented by hand」）。手書きの `eq` と構造的な `==` が食い違う状態を作らないためである。
- `Hash` は `Eq` を含み、全フィールドが `Hash` を持つ必要がある。
- `Ord` は `Eq` を要求する（SHK-T007 「Ord requires Eq; add @derive(Eq) to P」）。構造体はフィールドを宣言順に、列挙型は列挙子の宣言順、同じ列挙子なら引数を左から辞書式に比べる。手で `impl Ord` を書く場合も `@derive(Eq)` が必要である。
- `Default` は構造体では各フィールドの `Default` で値を作り、列挙型では最初の列挙子を選ぶ。最初の列挙子が引数を持つ場合と列挙子がない場合は SHK-T007 で、引数のない列挙子を先に宣言するか手で実装するよう示す。
- `Display` は従来の `println` と同じ構造的な表示を `to_string` として提供する。`@derive(Display)` を付けない型も `println` では従来どおり構造的に表示する（下記）。
- 型パラメータを持つ型の導出は、各型引数が同じトレイトを持つ場合に限って実装を持つ（`Pair[Int]` は `Ord`、`Pair[F64]` は持たない）。
- 生成した実装は宣言の位置に付き、フィールドの型が条件を満たさなければ導出の位置で SHK-T007 を報告する。

### F64 は `Ord` でも `Hash` でもない

`F64` には NaN があり、`==` は反射的でなく、`<` は全順序でない。全順序を前提にする `BinaryHeap`・`Map` のキー・二分探索に入れると、ターゲットによって異なる結果や見つからないキーを生む。そこで `F64` は `Ord` と `Hash` を持たない。

- `@derive(Ord)` に `F64` のフィールドがあると SHK-T007 「cannot derive Ord for P: 'x' has type F64, and F64 has no total order; implement Ord by hand, comparing with F64.total_cmp」。
- `@derive(Hash)` に `F64` のフィールドがあると SHK-T007 で、整数や文字列のキー（固定小数点の値など）を使うよう示す。
- `[T: Ord]` に `F64` を渡すと SHK-T007 「F64 does not implement Ord」。組み込みの `[1.5, 0.5].sorted()` と `F64` の `<` は従来どおり使える（NaN は末尾）。

## 演算子

`+ - * / %` と単項 `-`、添字 `v[i]` は、組み込みの型では従来どおり組み込みの演算として検査・実行する。左辺が利用者の型（またはその型の実装を持つ組み込みの型）のときだけ、対応するトレイトの実装を探す。

- `a + b` は `Add[B]` を探し、結果の型は `Output` である。`F64 * Vec2` は `impl Mul[Vec2] for F64` で書ける。左辺と右辺を入れ替えた実装を自動で補うことはない。
- 総称関数では `[T: Add]` の下で `a + b` の型が `T.Output` になる。
- 比較演算子 `<` `<=` `>` `>=` は `Ord` から、`==` `!=` は従来の構造的な等価のままである。
- 新しい演算子、複合代入の再定義、優先順位の変更はない。`Quantity`・`Complex`（[ADR 0017](0017-complex-units.md)）と `std.exact` の `BigInt`・`Rational`・`Decimal`（[ADR 0086](0086-exact-arithmetic-and-quad.md)）の演算子は従来の検査規則と実行経路のまま変えない。これらは `Eq` と `Display` を持ち、演算子と `Ord` のトレイトとしての実装は Phase 2 とする（ネイティブと JavaScript で総称の経路から正確な演算を呼ぶ手段が揃うまで）。
- 実装が見つからない利用者の型の演算は従来どおり SHK-T001 で、`operator '+' is not defined for V; implement Add for V` のように実装すべきトレイトを示す。

## 表示

`println`、`print`、`format`、`to_string()` は、引数の型が `Display` を実装していればその `to_string` を使う。実装していない型は Edition 2026 と同じ構造的な表示（`Point { x: 1, y: 2 }`）を使う。`format` の引数は、従来の数値・`String`・`Char`・`Bool` に加えて、`Display` を実装した利用者の型と `[T: Display]` の型パラメータを受け付ける。配列やタプルなどの組み込みの型は従来どおり SHK-T001 である（その後、[ADR 0123](0123-format-every-value.md) ですべての値を受け付けるよう変更した）。この規則によって、既存のプログラムの出力は変わらない。（その後、入れ子の `String` と `Char` を引用符付きで表示するよう [ADR 0121](0121-nested-string-display.md) で構造的な表示を変更した。）標準ライブラリの型（`std.time.Date` など）にも `Display` の手書きの実装は追加しない。追加すると既存の出力が変わるためである。`Date.to_string()` などの固有メソッドは従来どおり使える。

## 変換: `From`・`TryFrom` と `to_u8()`、不変条件

- `impl From[T] for U` を書くと `U.from(t)` と `t.into()`（期待される型が `U` の場所）が使える。`impl TryFrom[T] for U` は `U.try_from(t)` と `t.try_into()`。`Into`・`TryInto` は提供するだけで、利用者は実装できない（SHK-T007 「Into is provided for every From implementation; implement From for the target type instead」）。変換を一方向だけに書かせ、`From` と `Into` が食い違わないようにするためである。
- 組み込みの変換として、`U8`・`U16`・`U32`・`I8`・`I16`・`I32` から `Int` と `F64` への `From`、`Char` から `String` への `From`、`Int` と各固定幅整数の間の `TryFrom` を持つ。`U8.try_from(300)` は `Err("300 is out of range for U8")` を返す。従来の `x.to_u8()` は `Option[U8]` を返すまま残し、理由を必要としない場面ではこちらを使う。
- `invariant` を持つ構造体と `newtype ... where` の型は、既に `T.try_from(...)` を検査付きの構築子として持つ（[ADR 0031](0031-generics.md)）。同じ綴りに 2 つの意味を持たせないため、こうした型への `impl TryFrom` は SHK-T007 で拒否し、名前付きの変換関数を書くよう示す。

## `?` は `From` で変換しない

`?` はエラーの型が関数の戻り値のエラーの型と一致する場合だけ使える（従来どおり）。`impl From[String] for AppError` があっても `?` は `String` を `AppError` に変換しない。

- 暗黙の変換は、どの `From` が呼ばれたかをソースから読めなくし、エラーの型を変えたときに別の実装が黙って選ばれる。
- 明示的な `.map_err(fn(e) { AppError.from(e) })?` は 1 行で書け、変換の位置が残る。
- `?` の検査規則を変えないので、Edition 2026 のプログラムの型付けは変わらない。将来導入する場合は、変換の候補が一意であることを要求する別の ADR で扱う。

## 反復: `Iterator`・`IntoIterator` とジェネレーター

- `impl Iterator for Countdown` は、値を返すたびに次の状態を返す `next(self) -> Option[(Item, Self)]` を実装する。Shiki の値は不変なので、状態の更新を戻り値で表す。実装した型の値には `map`・`filter`・`take`・`collect` など遅延 `Iterator` の全メソッドを呼べ、`for x in countdown` で走査できる。
- `impl IntoIterator for Bag` は既存の `Iterator[T]` を返す。配列・`Map`・`Set` などの組み込みの入れ物は従来どおり `for` で走査でき、`IntoIterator` を実装する必要はない。
- 実行時には、利用者のイテレーターを状態を持つ遅延の `Iterator[T]` に包み、組み込みのイテレーターと同じ融合・後始末の経路を使う。
- ジェネレーター（[ADR 0048](0048-generators.md)）は、`yield` で状態を暗黙に保つ `Iterator[T]` を作る別の手段として残る。状態を値として持ち、等価や `Hash` を導出したい場合は `impl Iterator`、制御の流れのまま書きたい場合はジェネレーターを使う。両者は `Iterator[T]` を返す点で互換で、ジェネレーター関数の戻り値を `IntoIterator` の実装から返せる。

## 解析: `Parse`

`text.parse[T]()` と `T.parse(text)` は `Result[T, T.Error]` を返す。組み込みの実装は `Int`、`F64`、`Bool`、`Char`、固定幅整数（範囲外はエラー）で、`Error` は `String` である。標準ライブラリでは `std.time.Date`（`YYYY-MM-DD`）、`std.time.Timestamp`（RFC 3339）、`std.uuid.UUID` が `Parse` を実装する。利用者の型は `impl Parse` で加わる。`time.parse(text)` のようなモジュールの関数、`import std.time as Time` の別名を通した `Time.parse(text)`、`Uuid.parse` のようなホストの名前空間の呼び出しは従来どおりの意味を持つ。型の名前に続く `.default(`・`.parse(`・`.from(` は Edition 2026 では型検査の誤りになる綴りだった（型に受け取り側のないメソッドは宣言できない）ため、既存のプログラムの意味は変わらない。

## `Default` と構造体のフィールドの既定値（#170）

`@derive(Default)` は各フィールドの型の `Default`（`0`、`0.0`、`false`、`""`、`[]`、`None`、空の `Map`・`Set`）で値を作る。構造体のフィールドに既定値を書く構文（#170）を導入するときは、既定値を宣言したフィールドにはその値を、宣言していないフィールドには型の `Default` を使う規則に拡張する。どちらの場合も `T.default()` が返す値は宣言だけから決まり、実行環境に依存しない。

## 除外したトレイト

- **Clone・Copy**: Shiki の構造体と列挙型は値の意味論を持ち（[§5.2](../SPECIFICATION.md)）、代入と引数渡しは常に値を写す。複製を明示する操作は不要で、複製してはならない値はアフィン型（[ADR 0047](0047-transfer.md)）で表す。
- **Drop**: 後始末は `defer` とジェネレーターの終了処理（[ADR 0048](0048-generators.md)）で明示する。GC で回収する値に破棄の時点を約束するトレイトは、実行のターゲット間で同じ順序を保証できない。
- **Deref・AsRef・Borrow**: 参照と所有の区別を持たないため、参照を経由する変換は意味を持たない。暗黙の自動参照外しはメソッドの解決を読みにくくする。
- **PartialEq・PartialOrd**: 部分的な等価・順序は `F64.total_cmp` と明示的な比較関数で扱う。

## Phase 2 に回すもの

- **Sum・Product・FromIterator**: `sum()`・`product()`・`collect()` は組み込みの数値と入れ物に対して既に定義され、総称の結果の型を推論するには、戻り値の型から実装を選ぶ規則（期待される型による解決）が必要になる。これは `?` の変換と同じく暗黙の選択を増やすため、需要を確かめてから別に設計する。
- 型引数付きの制約（`[T: From[Int]]`、`[T: Add[T, Output = T]]`）。
- 固定幅整数、`Quantity`、`Complex`、`std.exact` の数を、演算子・`Ord` のトレイトの制約に使うこと。
- `SortedMap`・`SortedSet` の利用者の型のキー。
- `Hash` の乱数化と、`Hash` の利用者による実装。

## 実装

- 構文: `@derive` は宣言の注釈として解析し、生成した `impl` は宣言の位置を持つ。`impl Trait[Args] for T`、トレイトのメソッドの既定の本体、`.parse[T]()`・`.into()`・`.try_into()` の型引数付きの呼び出しは、従来は構文エラーだった綴りだけを使う。
- 検査器は標準トレイトの演算・メソッド・静的メンバーを、内部名のメソッド呼び出し（`a.@add(b)`）と静的な呼び出しに書き換えて記録し、インタープリター・ネイティブ・WASM・JavaScript の各バックエンドは同じ書き換えを使う。総称関数の `Default`・`Parse` の制約には、呼び出し側が型を表す隠れた引数を渡す。
- 実行時: 比較・ハッシュ・表示の組み込みの実装と利用者の実装の呼び分けは、インタープリターとネイティブ・WASM で共有する Rust のコード（`hooks.rs`）と、JavaScript のランタイムの同等の関数が行う。`BinaryHeap` は利用者の `Ord` を挿入時にだけ呼ぶ永続的な木にした。JavaScript は、取り込んだモジュールの静的な実装を呼び出されたときだけ出力し、総称の呼び出しだけから届く実装がこのターゲットで使えない操作を含む場合は登録しない。
- 試験: `tests/conformance/standard-traits.shiki` を 4 ターゲットで実行して出力の一致を確かめ、`crates/shiki-interpreter/tests/standard_traits.rs` で導出・演算子・変換・反復・診断・整形・標準ライブラリの実装を検査する。
