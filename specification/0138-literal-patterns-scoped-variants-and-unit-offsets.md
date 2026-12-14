# ADR 0138 — パターンのリテラルの幅、列挙子の名前空間、原点のずれた温度の乗除

採用。対象は構文解析器、リンカー、型検査器、網羅性の検査、すべてのバックエンドの照合と値の表示（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい予約語、演算子、prelude の名前は追加しない。Issue #183、#184（残り）、#190（残り）に対応し、[ADR 0124](0124-language-fixes-and-messages.md) の「見送った項目」を扱う。

```shiki
enum Color { Red, Green }
enum Light { Red, Yellow }

fn bucket(v: U8) -> String {
  match v { 0..=99 => "lo", 100..=199 => "mid", 200..=255 => "hi" }
}

fn main() effects { Console } {
  let o: Option[U8] = Some(255)
  let t: (U8, I16) = (1, -2)
  println((Color.Red, Light.Red, bucket(200), o, t))
  let room: Quantity[F64, Kelvin] = Quantity[F64, Celsius](20.0)
  println(room * 2.0)
}
```

```text title="実行結果"
(Red, Red, "hi", Some(255), (1, -2))
586.3 Kelvin
```

## 決定

### 固定幅整数のリテラル（#184）

- **パターン**: 固定幅整数の値に対する `match`・`if let`・`let` のパターンのリテラルと範囲の両端は、接尾辞がなくてもその値の型として読み、範囲を検査する（`v: U8` に対する `200`、`0..=99`、範囲外の `256` は SHK-T001）。片方の端だけが接尾辞付きのリテラルや固定幅の定数でもよい（`0..=127u8`、`const LIM: U8 = 200` に対する `0..=LIM`）。インタープリターとネイティブ・WASM は検査した幅の値として比較し、JavaScript は従来どおり BigInt で比較する。
- **構築子とタプル**: 期待される型が固定幅整数を含む `Option`・`Result`・タプル・利用者の総称型（`let t: Tree[U8] = Tree.Leaf(3)`、`let w: W[U8] = W(3)`）のとき、`Some(3)`、`Ok(7)`、`(1, -2)` の引数のリテラルをその型として読む。従来の総称のメソッドの引数（`m.insert(1, "a")`、`m: Map[U8, String]`）と同じく、期待される型を先に構築子の結果に当てはめてから引数を検査する。
- **網羅性**: 整数と固定幅整数のリテラルと範囲を、型の値の区間として扱う。列のパターンをすべての端点で区切り、区間が最小値から最大値までを覆えば網羅的とする（`0u8..=255u8`、`0..=127` と `128..=255`、`Int.MIN..=0` と `1..=Int.MAX`）。覆っていない値は SHK-M001 の文に示す（`missing` の後に `255` など）（`Int` の広い区間は `_`）。文字・文字列のリテラルと文字の範囲は従来どおり `_` が必要である。
- **区間の判定だけで到達不能になる分岐**: 区間の判定で初めて到達不能と分かる分岐（`0..=255` の後の `_` など、従来の判定では到達できた分岐）はエラーにせず、lint の警告 SHK-W009 とする。プログラムは従来どおり検査を通って実行でき、`// shiki-allow SHK-W009 理由` で抑止できる。同じリテラルを二度書いた分岐のように、従来の判定でも到達不能だった分岐は従来どおり SHK-M002 のエラーである。

### 列挙子の名前空間（#183）

同じモジュールの 2 つ以上の列挙型が同じ名前の列挙子を宣言してよい。構文解析器はファイルの列挙型の宣言を先に調べ、そのような列挙子をモジュールの値の名前空間で `Enum@Tag` として登録する。修飾した使用（`Light.Red`、impl の中の `Self.Red`、`Light.Rect { .. }`、パターン）はすべてこの名前を指し、他のモジュールから `pal.Light.Red` と書く場合はリンカーが同じ名前に解決する。構文解析器がこの名前に置き換えるのは、そのファイルで宣言した列挙型の列挙子だけである。`import other.{Remote}` で選んだ列挙型の `Remote.Red` は、ファイル内の別の列挙型が `Red` を共有していても置き換えず、リンカーが `other` での名前に解決する。名前が衝突しない列挙子は従来どおり修飾せずに書ける。

- 修飾しない `Red` は、どの列挙型か決まらないため SHK-N001「variant 'Red' is declared by several enums; write Color.Red or Light.Red」とする。型から推論して選ぶことはしない（パターンと式で規則を同じにするため）。
- 値の表示、JSON などの直列化、`EnumSet`・`EnumMap` の表示は修飾しない `Red` を使う（`Enum@` の部分は内部の名前で、表示しない）。診断では、未知の列挙子に対する候補の一覧（`expected one of 'Light.Red' or 'Light.Yellow'`）も含めて `Light.Red` と書く。外部に見える名前もすべて `Red` である。`EnumSet`・`EnumMap` の JSON と、構造化出力に渡す JSON Schema（`enum` と `required`）、CLI の値の列挙型（`--unit V` と `possible values`）、他の言語へのバインディング、LSP の補完、`EnumMap` のリテラルの診断（`missing variant 'Red'`）がこれに当たる。`EnumMap[Color, Int]` のリテラルは `EnumMap { Red: 1, Green: 2 }` と書ける。
- 実行時の値は従来どおり列挙子の名前だけを持ち、メソッドの呼び出しはその名前から型を決める。`Enum@Tag` の名前はモジュールの中で一意なので、この仕組みを変えずに済む。

### 原点のずれた温度（#190）

型は従来どおり次元と「絶対温度か温度差か」で同一性を決めるが、`Celsius` と `Fahrenheit` で書いた温度の型は、その単位名を型の付帯情報として保つ。

- そのような温度の積・商・累乗（`t * 2.0`、`2.0 * t`、`1.0 / t`、`k_B * t`、`t ** 2`、`t.powi(2)`、`t.sqrt()`）は SHK-T010 とし、`Kelvin` の型に入れてから計算するか、温度差には `DeltaCelsius` を使うよう案内する。0 °C は絶対零度ではないので、20 °C の 2 倍は 40 °C でも 586.3 K でもなく、値に意味がない。
- `Kelvin` の型への代入（`let t: Quantity[F64, Kelvin] = Quantity[F64, Celsius](25.0)`）は従来どおり受け付ける。値は変わらず（内部は常に Kelvin）、型が絶対温度として扱うことを示す。温度差を足した `t + Quantity[F64, DeltaCelsius](5.0)` は書いた単位を保ち、温度どうしの差は温度差になる。
- `min`・`max` の結果は、どちらかの引数が原点のずれた温度ならその単位名を保つ（`c.max(k) * 2.0` も SHK-T010）。
- 物理量の加減算の診断は、書いた単位名を使う（`cannot add two temperatures (Celsius + Celsius)`、`incompatible quantities: Meter + Fahrenheit`）。型の表示と値の表示は従来どおり SI の名前（`Kelvin`）である。

## 見送った項目

- 接頭辞付きの単位（`Milli[Ampere]`）や合成単位の書いた形を診断に残すことはしない。型は次元だけを持ち、診断は次元の名前（`Ampere`）で示す。
- `0u8..<256` のように型の範囲外の端点を書く排他的な範囲は、従来どおり範囲外のリテラルとして拒否する。

## 互換性

これまで型エラーだった `match v { 0..=99 => ... }`（`v: U8`）、`Some(3)`（`Option[U8]`）、`(1, -2)`（`(U8, I16)`）、同名の列挙子を持つ 2 つの列挙型、区間で網羅したパターンが通る。`Celsius` と `Fahrenheit` で書いた温度の積・商・累乗は SHK-T010 になる。ガイドと `examples/units.shiki` の `physics.k_B() * temperature` は `temperature` を `Kelvin` の型にして同じ出力のままにした。`(true, 0..=127)` と `(true, 128..=255)` のように、従来は `_` が必要だった分岐が網羅的と判定され、後ろの `_` が到達不能になる場合がある。この `_` は lint の警告 SHK-W009 にとどめ、既存のプログラムは従来どおり検査を通る。

## 試験

`tests/conformance/fixed-literal-patterns.shiki` と `tests/conformance/scoped-variants.shiki` をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-interpreter/tests/bits.rs` の `pattern_literals_and_payloads_take_the_matched_width` と `unsuffixed_literals_take_an_expected_fixed_width` がパターンと構築子の幅、範囲外のリテラル、網羅性と到達不能の判定を、`diagnostics.rs` の `variants_shared_by_two_enums_are_written_qualified` が曖昧な列挙子の診断を、`methods_and_temperatures_name_the_fix` が温度の乗除（`min`・`max` を経由した場合を含む）の拒否と書いた単位名の診断を、`review_findings_name_the_user_program` が列挙子の候補の表示と SHK-W009 の判定を、`crates/shiki-cli/tests/development.rs` の `lint_reports_arms_after_exhaustive_integer_ranges` が SHK-W009 の報告と抑止を確かめる。片方だけ接尾辞付きの範囲と総称の構築子の幅は `tests/conformance/review-regressions.shiki` で照合する。
