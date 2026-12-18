# ADR 0250 — 列挙型と Option・Result のメソッドをネイティブの直接経路に入れる

採用。[ADR 0217](0217-direct-methods-iterators-and-collections.md) の直接経路（値を箱詰めしない型付きの Rust、`crates/shiki-interpreter/src/backend/direct.rs`）で扱える構文を広げる。直接経路に入るかどうかだけが変わり、出力、実行時エラーのコード・メッセージ・位置、評価の順序、呼び出しの深さの上限、`--explain` の書式は変えない。

```shiki
struct Entry { key: String, amount: Int }

enum Kind { Credit, Debit(Int) }

fn parse(line: String) -> Result[Entry, String] {
  let parts = line.split("=")
  if parts.len() != 2 {
    return Err(format("expected key=amount, found {}", line))
  }
  let amount = parts[1].trim().to_int().ok_or("amount is not a number")?
  Ok(Entry { key: parts[0].trim(), amount: amount })
}

fn kind(e: Entry) -> Kind {
  if e.amount >= 0 { Kind.Credit } else { Kind.Debit(0 - e.amount) }
}

fn main() effects { Console } {
  for line in ["a = 1", "b = -2", "c", "d = x"] {
    match parse(line) {
      Ok(e) => println((e, kind(e))),
      Err(message) => println(message),
    }
  }
}
```

```text title="実行結果"
(Entry { amount: 1, key: "a" }, Credit)
(Entry { amount: -2, key: "b" }, Debit(2))
expected key=amount, found c
amount is not a number
```

`shiki build --target native --explain` は、変更前は `to_int().ok_or(..)` の位置で `note[SHK-B004]: native code uses the full runtime because of the method 'ok_or' on Option[Int]` を示し、変更後は `note[SHK-B004]: native code uses the direct path` を示す。

## 背景

#257 の残りの項目は「`--target native` の高速経路が `Result[Struct, String]` 等でも維持できるよう適用範囲を広げる」である。ADR 0217 から、平らな構造体を `Ok` に持つ `Result` の型そのものは直接経路に入る。ところが `Result[構造体, String]` を返して処理するプログラムは、ほぼ必ず次のどれかも使い、その位置で `SHK-B004` になっていた。

- **ユーザー定義の列挙型**。エラーや種別を表す列挙型（`enum ParseError { Empty, Bad(String) }`）、列挙型をフィールドに持つ構造体（`tests/conformance/json-codec.shiki` の `Item` は `Level` を持つので、`Result[Item, String]` が理由になる）。ADR 0217 は列挙型を対象外にしていた。
- **`Option`・`Result` のメソッド**。ADR 0217 は `is_some`・`unwrap`・`unwrap_or`・`expect` などだけを扱い、`ok_or`・`map`・`map_err`・`and_then`・`unwrap_or_else`・`map_or`・`or` は完全な実行時の経路だった。
- **文字列の解析**。`String` の `to_int`・`to_f64`・`lines`。
- **構造体や列挙型を比べる `assert`**。

完全な実行時の経路は、ビルドにキャッシュした最適化済みの実行時ライブラリを使っても（ADR 0220）、値を箱詰めするので直接経路より遅い（「計測」）。

## 決定

次の構文を直接経路で扱う。いずれもインタプリタと同じ順序で評価し、同じ位置で同じ実行時エラーを返す。

### 列挙型

- 型引数のない列挙型で、どのヴァリアントの中身も直接経路の値（スカラー、文字列、配列、タプル、`Option`・`Result`、`Map`・`Set`、平らな構造体、すでに直接経路に入った列挙型）であるものを、Rust の `enum Enum{n}` で表す。ヴァリアント `V{i}` は宣言の i 番目のヴァリアントの中身をタプルのヴァリアントとして持つ。構造体風のヴァリアント（`Label { text: String }`）は、隠れた中身の構造体 `E@V`（ADR 0120）を 1 つ持つ。
- 構造体と列挙型は、中身がすでに入った型だけでできているものから順に入れる。自分自身を含む型は入らない（値の入れ子の深さを数える必要がある。ADR 0217 の対象外と同じ理由）。番号は列挙型の名前の順で付け、生成コードはハッシュ表の順序によらない。
- 隠れた先頭のヴァリアント `Moved` を `Default` にする。移動した値（ADR 0105・ADR 0228 の `std::mem::take`）が残すだけで、構築・照合・表示はしない。
- 構築：`Shape.Empty`、`Shape.Rect(w, h)`（中身は左から順に評価する）、`Shape.Label { text: t, at: p }`（フィールドはソースの順に評価する）。型検査器がコンストラクタとして解決した名前（`constructor_tag`）だけを構築とみなし、同じ名前の局所変数や関数は従来どおり扱う。列挙型どうしで名前を共有するスコープ付きのヴァリアント（`Light.Red` と `Paint.Red`、内部の名前は `Light@Red`）、前置きなしのヴァリアント（`Red`）、モジュールの列挙型（`exact.HalfEven`）も、表示する名前でヴァリアントを引き当てる。
- 照合：ヴァリアントのパターンは中身のパターンを順に入れ子で試す（`Token.Num(0)`、`Some(Shape.Empty)`、`(Light.Red, Shape.Circle(r)) if r > 0.5`、`State.Done { code, .. }`）。`if let`・`let .. else`・`while let`・`for` の分解も同じ規則で生成する。
- `|` で束縛するパターン（`Shape.Circle(x) | Shape.Rect(x, _)`）を列挙型に限らず扱う。インタプリタ（`eval.rs` の `matches_pattern`）と同じく、照合した最初の選択肢が名前を束縛し、ガードは 1 回だけ評価する。
- `==`・`!=` はヴァリアントの種類、次に中身を順に比べる（Rust の `derive(PartialEq)`）。インタプリタの構造的な等価と同じである。`<` などの順序の比較は型検査器が許さないか（`derive(Ord)` のない列挙型）、標準のトレイトとして完全な実行時の経路になる。
- 表示：`Circle(1.5)`、`Empty`、`Label { at: (1, 2), text: "hi" }`。入れ子の文字列と文字は引用符付き、スコープ付きのヴァリアントは名前だけで表示する（`shiki_syntax::variant_name`）。
- 列挙型の `impl` のメソッドを ADR 0217 の構造体のメソッドと同じく呼べる。呼び出しの深さはインタプリタと同じく数える。

### `Option`・`Result` のメソッド

- `Option` と `Result` の両方：`map`・`and_then`・`unwrap_or_else`・`or_else`・`map_or`、`Option` だけ：`ok_or`・`ok_or_else`・`or`・`filter`・`is_some_and`、`Result` だけ：`ok`・`err`・`map_err`・`unwrap_err`・`is_ok_and`・`is_err_and` を扱う。従来の `is_some`・`is_none`・`is_ok`・`is_err`・`unwrap`・`unwrap_or`・`expect` も同じ生成に移す。
- 受け手、次に引数の順に評価する。移動する受け手の最後の使用が代入できない引数の後にあるときは、ADR 0105 の解析が仮定したとおり引数の後に読む（ほかのメソッドと同じ）。
- コールバックは高々 1 回、メソッドの呼び出しの位置で呼ぶ（`Vm::apply` と同じ）。深さの上限を超えると、その位置で `SHK-R005` になる。名前付き関数（`.map(step)`）も渡せる。
- `unwrap_err` の失敗は `SHK-R003` の `called unwrap_err on Ok(..)` で、値の表示はインタプリタと同じく 80 文字で切り詰める。

### `String` の解析

- `to_int` は Rust の `i64` の解析、`to_f64` は `f64` の解析で有限の値だけを `Some` にする。`lines` は行の配列を返す。いずれもインタプリタ（`operations.rs`）と同じ関数である。

### 構造体・列挙型を比べる `assert`

- `assert a == b` の両辺が構造体・列挙型・`Option`・`Result`・タプル・配列などの複合値でも、上と同じ等価で比べる。失敗のメッセージはインタプリタと同じ `assertion failed: left == right; left: .., right: ..` で、各辺を `println` と同じ書式で表示し 80 文字で切り詰める。

### 対象外

- 型引数を持つ列挙型（`Tree[T]`）、自分自身を含む列挙型（`enum L { Nil, Cons(Int, Array[L]) }`）、affine（資源）の列挙型、ホストの列挙型。
- ヴァリアントのコンストラクタを関数値として使うこと（`xs.map(Shape.Circle)`）。
- 標準のトレイト（`derive(Ord)`、`Display`・`From` の実装など）を使う列挙型。
- `zip`・`xor`・`iter`・`flatten` など、上に挙げていない `Option`・`Result` のメソッド。
- `String` の `len`。ADR 0217 の理由（直接経路の `String` は文字数を持たず、`while i < s.len()` が二乗の時間になる）のままである。
- 単位付きの量を比べる `assert`。

## 計測

12 コアの共有の計算機（負荷 2〜6）で、変更前（`07fec0f`）と変更後のデバッグ版の CLI を使った。生成したプログラムの最適化はどちらも CLI の版によらない。ベンチマークは 30 万行を `Result[Record, String]` に解析し、結果を `Kind` 列挙型（タプル・単位・構造体風のヴァリアント）に分ける（`?`・`ok_or`・`map`・`unwrap_or`・`to_int`・`to_f64`・`match` を含む）。変更前は `ok_or` で完全な実行時の経路になり、キャッシュした最適化済みの実行時ライブラリをリンクする（ADR 0220）。ビルドはプログラムの記録のキャッシュに当たらないよう毎回ソースを変えた 3 回の中央値、実行は 3 回の中央値である。出力は `(54556, 11671820, 27273, 409090.5)` で一致した。

| | 変更前 | 変更後 |
| --- | ---: | ---: |
| 経路 | 完全 | 直接 |
| ネイティブのビルド | 0.64 秒 | 0.31 秒 |
| ネイティブの実行 | 0.32 秒 | 0.09 秒 |
| WASM のビルド | 0.57 秒 | 0.32 秒 |

同じプログラムをインタプリタ（リリース版）で実行すると 1.23 秒である。

`examples/`・`tests/conformance/`・`benchmarks/` の 273 本に `shiki build --target native --explain` を実行した。直接経路に入るのは変更前後とも 46 本で、22 本は最初の理由を越えて次の理由で止まる。

| プログラム | 変更前の理由 | 変更後の理由 |
| --- | --- | --- |
| `record-variants`・`syntax-completion` | 引数の型 `Shape`（列挙型） | ジェネリックな `Tree[Int]`、`String` の `split_once` |
| `scoped-variants`・`error-conversion` | 列挙型 `Color`・`Result[Int, AppError]` | 標準のトレイト |
| `json-codec` | `Result[Item, String]`（`Item` が列挙型を持つ） | `Json.decode` |
| `exact-numbers`・`std-hash-digests`・`daylight` など標準ライブラリの列挙型を使う 7 本 | `exact.Rounding`・`hash.Algorithm`・`time.Local`・`pde.Boundary`・`nn.Layer` の型 | 標準ライブラリの関数・型、標準のトレイト |
| `api-additions`・`branching`・`std-api-additions`・`standard` | `Option` の `map_or`・`map`・`or`・`ok_or` | `xor`、演算子 `**`、`Iterator` の `collect`、`Bytes.utf8` |
| `std-url-forms`・`text-review` | `Result` の `map` | `String` の `len` |
| `iterators`・`text`・`formatting` | `String` の `to_int`・`lines` | `Int` の `checked_add`、`String` の `join_path` |
| `images` | 複合値の `assert` | `Tensor` の型 |

## 試験

- `tests/conformance/direct-enums.shiki` は、タプル・単位・構造体風のヴァリアント、2 つの列挙型が共有するヴァリアント名、ガードと `|`（束縛あり・なし）のパターン、`impl` のメソッド、等価、表示、構造体・配列・`Option`・`Map`・タプルの中の列挙型、ループを通して移動する値、`while let` を調べる。`tests/conformance/direct-results.shiki` は、`Option`・`Result` のメソッド、`?`、エラーの列挙型、`to_int`・`to_f64`・`lines`、複合値の `assert` を調べる。差分テストと `javascript.rs` の比較で全ターゲットの出力がインタプリタと一致することを確かめる。
- `crates/shiki-cli/tests/native_fastpath.rs` は、2 つの適合テストと `Result[構造体, String]`・`Option[構造体]`・エラーの列挙型のプログラムが直接経路に入ること、列挙型が Rust の `enum` になること、対象外の構文（自分自身を含む列挙型、ジェネリックな列挙型、affine の列挙型、関数値のコンストラクタ、`derive(Ord)` の `<`、`zip`）では `--explain` がその位置と理由を示すことを確かめる。
- `crates/shiki-cli/tests/backends.rs` の `enums_and_results_agree_on_native_and_wasm`（rustc が要る）は、`unwrap`・`unwrap_err`・`expect` の失敗、列挙型のメソッドと `and_then`・`map_err` のコールバックでの深さの上限、`map` のコールバックの桁あふれ、80 文字を超える値の複合値の `assert`、`Err` と `None` を返す `main` について、ネイティブと WASM の終了コード・標準出力・JSON の診断がインタプリタと一致することを確かめる。`explain_keeps_struct_results_on_the_direct_path` は、冒頭のプログラムで `--explain` が直接経路を示し（テキストと JSON）、実行結果がインタプリタと一致することを確かめる。

## 影響

列挙型や `Result[構造体, String]` を扱うプログラムのビルドと実行が速くなる。出力と実行時エラーは変わらない。`--explain` の結果が `full runtime` から `direct path` に変わるプログラムや、示す理由が変わるプログラムがある。`SHK-B004` の説明（`shiki explain SHK-B004`）は、直接経路に入る値に構造体・列挙型・`Option`・`Result` を加えた。

列挙型ごとに Rust の `enum` の宣言を 1 つ生成する。`match` や `let` の分解で束縛した中身は、ADR 0217 と同じく複製して取り出す。
