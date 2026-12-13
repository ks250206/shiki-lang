# 0078 — JSON の未知キー、名前の変更、既定値、宣言順の出力

採用。[ADR 0016](0016-data-exchange.md) の型付き JSON に、外部 API の JSON を読み書きするための 4 つの機能を足す（#118）。新しい依存クレートは追加しない。変換は従来どおり [共通のランタイム](../crates/shiki-interpreter/src/codec.rs) で行い、インタプリタ・ネイティブ AOT・WASM AOT の結果とエラー文は一致する。JavaScript ターゲットは以前から `Json` に対応しておらず、新しい操作も `SHK-B001` で拒否する。

Edition 2026 の既存プログラムの動作は変えない。`Json.decode` は未知のキーを引き続き拒否し、`Json.encode` は引き続き名前の昇順で出力する。新しい動作は、呼び出し側の新しい関数か、フィールドに書いた `@json(...)` でだけ有効になる。

## API

| 書き方 | 意味 |
| --- | --- |
| `Json.decode_lenient(text) -> Result[T, String]` | `Json.decode` と同じだが、構造体のオブジェクトにある未知のキーを読み飛ばす |
| `Json.encode_declared(value) -> Result[String, String]` | `Json.encode` と同じだが、構造体のキーをフィールドの宣言順に並べる |
| `@json(rename = "user-id")` | このフィールドの JSON のキーを `user-id` にする |
| `@json(default = 0)` | キーが無いときにこの値を使う |

`rename` と `default` は 1 つの `@json(...)` に並べて書ける。`@arg`、`@csv`、`@json` は任意の順に書けるが、それぞれ 1 フィールドに 1 回まで。

```shiki
struct User {
  @json(rename = "user-id") id: Int,
  name: String,
  @json(default = []) tags: Array[String],
  @csv("Score") @json(default = 0.0) score: F64,
  email: Option[String],
}
```

## 未知のキー

- 寛容さは呼び出し側で選ぶ。`Json.decode_lenient` は、その呼び出しが読む全ての構造体で未知のキーを読み飛ばす。型の宣言に `deny_unknown = false` のような属性を置く案は採らない。同じ型を厳密に読む場所と寛容に読む場所が両方あり得るうえ、信頼境界で何を受け入れたかが呼び出しの字面から分からなくなるため。
- 読み飛ばす値も構文は全て検査する。文字列のエスケープとサロゲート、数値の文法、`true`・`false`・`null`、括弧の対応が不正なら `Err` になる。数値は文法だけを確かめ、範囲や有限性は問わない（変換しないため）。読み飛ばすオブジェクトの中のキーの重複は問わない。
- 読み飛ばす値に含まれる値も 1 つずつ、1 回の読み込みで 262,144 個という上限に数える。読み飛ばす値の入れ子は 64 段まで。型が決まっている部分は従来どおり型の深さ（24 段）で抑えられるが、読み飛ばす値には型が無いため別の上限を置く。超えると `ignored value nests too deeply`。入力全体の 4 MiB の上限も変わらない。
- 構造体の同じオブジェクトの中では、未知のキーも含めて全てのキーが一意でなければならない。重複すると `duplicate field` になる。
- 寛容になるのは構造体のオブジェクトのキーだけ。列挙型の `{"Tag":[...]}` は引き続きキーが 1 つでなければならず、配列とタプルの長さも厳密に確かめる。
- AI の構造化出力、ツール引数、JSON-RPC の結果は従来どおり厳密に読む。

## 名前の変更

- `rename` は JSON の外部名だけを変える。Shiki のコードではフィールド名を使い、`Json.encode`・`Json.encode_declared`・`Json.decode`・`Json.decode_lenient` は外部名で読み書きする。往復 `decode(encode(x)) == Ok(x)` は保たれる。
- 外部名の付いたフィールドは外部名でしか読めない。元のフィールド名のキーは未知のキーとして扱う（厳密な読み込みでは `Err`、寛容な読み込みでは読み飛ばす）。別名を 2 通り受け入れると、同じ値に 2 つの綴りが生まれて重複の検査をすり抜けるため。
- 外部名は空でなく、名前を変えていないフィールドの名前も含めて構造体の中で一意でなければならない。2 つのフィールドの名前を入れ替える（`a` を `"b"`、`b` を `"a"`）のは許す。違反は宣言の位置で `SHK-T011`。
- `@csv` と `@json` は独立している。CSV の見出しは `@csv`、JSON のキーは `@json` の `rename` で決まる。TOML と YAML（`Toml`・`Yaml`）、SQL の列、WIT はフィールド名を使い続ける。
- JSON-RPC の引数と結果、AI の構造化出力も JSON なので外部名を使う。AI に渡す JSON Schema の `properties` と `required` も外部名で書く。`Ai.tool` の引数はツール定義の引数名とフィールド名で照合するため、`@json` の付いた構造体は `SHK-T011` で拒否する。

## 既定値

- 既定値は式ではなくリテラルに限る。`Int` に整数（負号を含む）、`F64` に有限の小数、`Bool` に `true`・`false`、`Char` に文字、`String` に文字列、`Array[T]` に `[]`。宣言の時点で型を確かめ、合わなければ `SHK-T011`。関数呼び出しや定数の参照を許すと、デコードが副作用や評価順に依存し、ネイティブと WASM に評価器が必要になる。リテラルなら値は構文だけで決まり、生成コードには定数として埋め込める。
- 型が型引数 `T` のフィールドには、`[]` 以外の既定値を書けない（型が具体化されるまで確かめられないため）。`Array[T]` の `[]` は全ての `T` で正しい。
- `Option` のフィールドには既定値を書けない。キーが無ければ既に `None` になる。`Some(x)` を既定にする案は、`null` と省略の区別が分かりにくくなるため採らない。
- 既定値はキーが無いときだけ使う。`null` は値であり、`Option` でないフィールドに `null` があれば従来どおり型の不一致になる。
- 既定値も値の上限に 1 つとして数える。書き出しは常に全てのフィールドを出力し、既定値と同じ値でも省略しない。
- AI の構造化出力とツール引数は全てのキーを必須として読み、既定値を使わない（Schema でも全てのキーを `required` にしている）。JSON-RPC の結果は `Json.decode` と同じく既定値を使う。

## キーの順序

- `Json.encode` は構造体のキーを外部名の昇順に並べる。名前を変えていない構造体では、ADR 0016 のフィールド名の昇順と同じ出力になる。既存のプログラムと試験の出力は 1 バイトも変わらない。
- `Json.encode_declared` はフィールドの宣言順に並べ、入れ子の構造体、配列、タプル、`Option`、列挙型の中にも同じ規則を当てる。`FileMetadata` のような宣言を持たないホストの構造体は名前の昇順のまま。
- 既定を宣言順に変える案は採らない。Edition 2026 の出力を変え、ハッシュや署名、スナップショットの比較を壊すため。CSV が宣言順を既定にして `Csv.encode_sorted` を足したのとは逆向きだが、JSON は既に昇順を既定として公開しているため互換性を優先する。
- どちらの順序も決定的で、値ではなく型だけで決まる。

## 実装

- 構文：`Struct` に `json: BTreeMap<String, JsonAttrs>` を足す。`JsonAttrs { rename, default }`、`JsonDefault::{Value(Literal), EmptyArray}`。整形は既存のトークン単位の整形器がそのまま扱う。
- 型検査：`types.rs` の `json_wire` が宣言ごとに外部名の一意性と既定値の型を確かめ、`codec::Wire { order, rename, default }` を作る。`Shape::Record` は 3 つ目の要素として `Box<Wire>` を持ち、ホストの構造体は空の `Wire`（昇順、別名なし）を持つ。
- 実行：`Reader` は `lenient` のときだけ `skip` で値を読み飛ばす。`skip` は再帰せず、閉じ括弧のスタックで入れ子を数える。書き出しは別名も宣言順も無いとき従来と同じ経路を通る。
- AOT：`Shape::source` が `codec::Wire::new(...)` を文字列リテラルと `f64::from_bits` で生成する。生成コードにリフレクションや実行時の型検索は入らない。
- LSP の補完に `encode_declared` と `decode_lenient` を加える。`specification/edition-2026.json` は型のメソッドだけを記録しており、`Json.*` の関数と属性は含まないため変更しない（追加だけなので互換性の検査は通る）。

## 検証

- `tests/conformance/json-codec.shiki` は別名、既定値、宣言順、入れ子、寛容な読み込みと 11 種の拒否を出力し、CI の `differential_execution` でインタプリタ・ネイティブ・WASM の出力の一致を確かめる。
- `crates/shiki-interpreter/tests/codecs.rs` は外部名と宣言順の正確な出力、既定値、`null` の扱い、`@csv` との併用、TOML がフィールド名を使うこと、ホストの構造体の順序、入れ子 64 段と 65 段、値の上限ちょうどと 1 つ超え、4 MiB、不正な読み飛ばし値、列挙型の厳密さ、宣言時の 17 種の誤りを確かめる。既存の `csv_aliases_follow_declaration_order_without_changing_json` は `Json.encode` の昇順が変わらないことを引き続き確かめる。
- `host/structured.rs` の単体試験は JSON Schema が外部名を使い、既定値のあるキーも必須にすることを確かめる。`ai_services.rs` は `@json` の付いたツール引数の拒否を確かめる。
