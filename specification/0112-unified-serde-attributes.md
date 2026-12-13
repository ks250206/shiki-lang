# 0112 — 形式非依存の `@serde(...)` 属性（JSON / TOML / YAML / CSV 統一）

採用。[ADR 0016](0016-data-exchange.md)・[ADR 0078](0078-json-codec.md)・[ADR 0079](0079-csv-stream.md)・[ADR 0104](0104-standard-traits-and-derive.md) の上に、JSON・TOML・YAML・CSV の全 4 形式で共通に機能する形式非依存の `@serde(...)` 属性を導入する（#169）。新しい Cargo / npm 依存クレート、予約語、演算子、prelude の型名・値名は追加しない。実行経路は共通ランタイム（`codec.rs` と `standard/formats.rs`）に統一し、インタプリタ・ネイティブ AOT・WASM AOT の結果とエラーは一致する。

Edition 2026 の既存プログラムの動作は一切変えない。既存の `@json(...)`・`@csv(...)`・`Json.decode_lenient`・`Json.encode_declared`・`std.serde` はそのまま動き、`shiki compat --against specification/edition-2026.json` は `"compatible": true` を維持する。

```shiki
@derive(Eq)
@serde(rename_all = "camelCase", allow_unknown_fields)
struct Telemetry {
  device_id: String,
  @serde(unit = "ms") latency: Quantity[F64, Second],
  @serde(default) retries: Int,
  @serde(skip_if_none) note: Option[String],
  @serde(skip) cached_tag: Int,
}
```

## 既存の `@json` / `@csv` との優先順位と互換性

`@serde(...)` は JSON・TOML・YAML・CSV の全 4 形式に効く共通設定であり、既存の `@json(...)` と `@csv(...)` はそれぞれの形式だけを上書きする形式固有属性として併存する。

- **外部キーの優先順位**:
  - JSON: フィールドの `@json(rename = ...)` ＞ フィールドの `@serde(rename = ...)` ＞ 型の `@serde(rename_all = ...)` ＞ フィールド宣言名
  - CSV: フィールドの `@csv("...")` ＞ フィールドの `@serde(rename = ...)` ＞ 型の `@serde(rename_all = ...)` ＞ フィールド宣言名
  - TOML / YAML: フィールドの `@serde(rename = ...)` ＞ 型の `@serde(rename_all = ...)` ＞ フィールド宣言名
- **既定値の優先順位**:
  - JSON: フィールドの `@json(default = ...)` ＞ フィールドの `@serde(default ...)`
  - TOML / YAML / CSV: フィールドの `@serde(default ...)`
- `@serde(...)` を持たない構造体では、`@json(...)` は JSON のみ、`@csv(...)` は CSV のみに効き、TOML/YAML は従来どおりフィールド宣言名を使う（[ADR 0078](0078-json-codec.md) と完全互換）。
- `@serde(...)` は構造体・列挙型・フィールド・バリアントのそれぞれに最大 1 回書ける（重複・空の `@serde()`・未知のオプション名は `SHK-P001`）。型レベルの `@command`・`@derive`・`@serde`、およびフィールドレベルの `@arg`・`@csv`・`@json`・`@serde` は任意の順序で併記できる。

## フィールドレベルの `@serde(...)` オプション

すべて宣言時（総称型で型引数に依存するものは具象化時）に型検査し、違反は `SHK-T011`（単位・次元違反は `SHK-T010`）で報告する。

| オプション | 意味と検査規則 |
| --- | --- |
| `rename = "external-name"` | 全 4 形式での外部キー名を指定（空文字不可、同一構造体および展開された `flatten` 内で一意）。型の `rename_all` より優先。 |
| `default` | 欠落時にフィールド型の `Default` トレイト（[ADR 0104](0104-standard-traits-and-derive.md)）の `T.default()` を呼ぶ。フィールド型が `Default` を実装していない場合は `SHK-T011`。`Option[T]` にも指定可（`None`）。 |
| `default = <値または関数>` | リテラル（`Int`・`F64`・`Bool`・`Char`・`String`）、`[]`、`None`、`Some(<既定値>)`、または純粋な 0 引数関数 `default = fn_name` / `default = mod.fn_name` / `default = "fn_name"` を指定。`Option[T]` フィールドにも `default = 42`・`default = Some(42)`・`default = None`・`default = my_opt_fn` を指定できる。`String` / `Option[String]` フィールドでの引用符付き `"name"` は、同名の純粋 0 引数関数（戻り型一致）がスコープにあれば関数呼び出し、なければ文字列リテラルとして扱う（曖昧さを避けるには無引用の `default = fn_name` を推奨）。非純粋・非同期・ジェネレータ・総称・引数個数や戻り型不一致の関数は `SHK-T011`。 |
| `skip` | エンコード時は全形式で出力しない。デコード時は入力から読まず（入力に同名キーがあれば未知キー扱い）、`default = ...` またはフィールド型の `Default` トレイトで埋める。どちらの既定値源も無い場合は `SHK-T011`。`rename`・`flatten`・`skip_if_none`・`unit`・`with`/`serialize`/`deserialize`・`@json(rename)`・`@csv` とは併用不可（`SHK-T011`）。 |
| `skip_if_none` | `Option[T]` 専用（それ以外は `SHK-T011`）。JSON/TOML/YAML のエンコード時に `None` ならキーごと省略し、デコード時にキー欠落なら `None`（明示の `default` があればそちら）にする。CSV ではヘッダ列を保ち、`None` は空セルとして出力し、ヘッダ列欠落時は `None` として読む。 |
| `flatten` | 入れ子のプレーン構造体または `Map[String, V]` フィールドのキーを親オブジェクトへ直接展開する（それ以外の型は `SHK-T011`）。循環展開、親または他の展開先とのキー衝突、1 構造体（推移展開を含む）に 2 つ以上の展開 `Map[String, V]` は `SHK-T011`。エンコード時に `Map` のキーが静的フィールドと衝突した場合は実行時 `Err`。他のフィールドオプションとは併用不可。 |
| `unit = "<SI 単位>"` | `Quantity[F64, D]`・`Option[Quantity[F64, D]]`・`Array[Quantity[F64, D]]` 専用（それ以外は `SHK-T011`）。指定単位をコンパイル時に解析し、未知単位や次元不一致（`Kelvin` と `DeltaKelvin` の違い、複合単位内のアフィン温度を含む）は `SHK-T010`。 |
| `serialize = fn_a, deserialize = fn_b` | カスタム変換関数（無引用 `fn_a` / `mod.fn_a` または引用 `"fn_a"` / `"mod.fn_a"`）。両方必須・純粋・非総称の 1 引数同期関数であること。`serialize` は `fn(F) -> W` または `fn(F) -> Result[W, String]`、`deserialize` は `fn(W) -> F` または `fn(W) -> Result[F, String]` で、`W` はシリアライズ可能な型。`F` 自体は `newtype` 等であってもよい。 |
| `with = "prefix"` / `with = mod` | `serialize`/`deserialize` の省略記法。対象が import 別名 `mod` なら `mod.encode` / `mod.decode`、それ以外は `{prefix}_encode` / `{prefix}_decode` へ解決し、`serialize`/`deserialize` と同じ型検査を行う。 |

## 型レベル・バリアントレベルの `@serde(...)` オプション

### 構造体・列挙型に共通

- `rename_all = "snake_case" | "camelCase" | "PascalCase" | "kebab-case" | "SCREAMING_SNAKE_CASE"`
  - 構造体では全非スキップフィールド名、列挙型では全バリアント名に適用する（個別の `rename` が優先）。一覧以外の値は `SHK-T011`。
- `allow_unknown_fields` / `deny_unknown_fields`
  - 併用は `SHK-T011`。
  - 省略時（既定）: `Json.decode`・`Toml.decode`・`Yaml.decode`・`Csv.decode` は未知キーを拒否し、`Json.decode_lenient` と `Csv.decode_options(..., ignore_unknown: true)` は未知キーを許容する（Edition 2026 と完全互換）。
  - `allow_unknown_fields`: 全 4 形式のデコードで未知キー・未知 CSV 列を許容する。
  - `deny_unknown_fields`: `Json.decode_lenient` や `ignore_unknown` を含め、常に未知キーを拒否する。

### 列挙型専用

列挙型のバリアントには `@serde(rename = "external-name")` を付けられる（空文字・重複は `SHK-T011`）。表現形式は次の 4 種類から排他に選ぶ（構造体に列挙型専用オプションを書くと `SHK-T011`）。

1. **外部タグ（既定、Edition 2026 互換）**:
   - ペイロード付きバリアント `V(a, b)` は `{"V":[a,b]}`、引数なしバリアント `U` は `{"U":[]}`。
   - `@serde(unit = "string")` を併用すると、引数なしバリアントのみ `"U"`（`rename`/`rename_all` 適用後）としてエンコード・デコードする。引数なしバリアントだけの列挙型に `@serde(unit = "string")` を付けたものは、CSV のスカラー列としても直接使える。
2. **内部タグ**: `@serde(tag = "type")`
   - 引数なしバリアント `U` は `{"type":"U"}`。
   - 単一のプレーン構造体（または `Map[String, V]`）を包むバリアント `V(S)` は `{"type":"V", ...S のフィールド}` として統合する。
   - 2 引数以上のタプルバリアント、またはプリミティブ・配列・`Option`・列挙型・`Quantity` 等の単一ペイロードバリアント、およびペイロード構造体のキー（`flatten` 展開後を含む）と `tag` キーが衝突する宣言はコンパイル時に `SHK-T011` で拒否する。
   - デコード時はオブジェクト内の `tag` キーが先頭以外の位置にあっても正しく判別する。
3. **隣接タグ**: `@serde(tag = "type", content = "value")`
   - `tag`・`content` とも非空かつ `tag != content`（`content` 単独や `unit = "string"` との併用は `SHK-T011`）。
   - 引数なしバリアントは `{"type":"U"}`（`content` キーなし）、単一引数バリアントは `{"type":"V","value":x}`、複数引数バリアントは `{"type":"V","value":[a,b]}`。
4. **タグなし**: `@serde(untagged)`
   - `tag`・`content` と併用不可（`SHK-T011`）。
   - 単一引数バリアントはペイロード値をそのまま、複数引数バリアントは配列として、引数なしバリアントは `null`（`@serde(untagged, unit = "string")` なら `"U"`）として表現する。
   - デコード時はバリアントの宣言順に試し、最初に成功したものを採用する（カスタム関数内の実行時トラップは握りつぶさず伝播する）。

## 物理量 `Quantity` のシリアライズ規則

`Quantity[F64, D]`（および `Option[Quantity[F64, D]]`・`Array[Quantity[F64, D]]`）は JSON・TOML・YAML・CSV の全 4 形式で直接シリアライズ・デシリアライズできる。

1. **固定単位なし（標準形式）**:
   - JSON / TOML / YAML: エンコード時は正規 SI 記号による構造化形式 `{"unit":"m","value":10.0}`（`Json.encode_declared` では `value`→`unit` 順、`Json.encode` では昇順）。デコード時は `{"value": 1.5, "unit": "km"}` のような構造化形式と `"1.5 km"` のような文字列形式の双方を受け付け、単位文字列を解析して対象フィールドの次元 `D` と一致することを検証し、SI 値へ変換する。次元不一致・未知単位・非有限値は `Err`。
   - CSV: エンコード時は `"10.0 m"` 形式のセル（小数点記号に従う）、デコード時は `"<数値> <単位>"` セルを解析して次元検証と SI 変換を行う。
2. **固定単位あり（`@serde(unit = "km")` / `@serde(unit = "ms")` / `@serde(unit = "°C")` 等）**:
   - 全 4 形式で指定単位の数値（`raw = (si - offset) / scale`）として直接エンコードし、デコード時は数値から `si = raw * scale + offset` へ逆変換する。
   - 単位文字列と次元の一致（`Kelvin` と `DeltaKelvin` の絶対／差分の区別、複合単位内のアフィン温度禁止を含む）はコンパイル時に `SHK-T010` で検証する。
   - アフィン温度は `°C` / `degC` / `Celsius`（`offset = 273.15`）および `°F` / `degF` / `Fahrenheit` を安全に変換し、`C` はクーロン、`F` はファラドとして曖昧なく区別する。

## 全 4 形式と各ターゲットの一貫性

- `Map[String, V]` は JSON・TOML・YAML のオブジェクト／テーブルとして直接および `@serde(flatten)` 経由でサポートする（非 `String` キーの `Map` は `SHK-T011`）。
- CSV はフラットな表形式レコード（`Array[Row]`）を対象とし、`rename`・`rename_all`・`@csv`・`default`・`skip`・`skip_if_none`・フラット構造体の `flatten`・`Quantity`（固定単位および単位付き文字列）・スカラー出力の `with`/`serialize`/`deserialize`・`@serde(unit = "string")` 単位バリアント列挙型・`allow_unknown_fields`/`deny_unknown_fields` に対応する。入れ子配列・`Map`・ペイロード付き列挙型・全フィールド `skip` はコンパイル時に `SHK-T011` で拒否する。
- `shiki fmt` は全ての `@serde(...)` 属性を冪等に保持する。
- `shiki prove` は `@serde(...)` 付き構造体・列挙型を通常のレコード・ADT として扱う。
- インタプリタ・ネイティブ AOT・WASM AOT は共通の `codec.rs` と `standard/formats.rs` を経由して `CodecVm` で `Default` トレイトおよびカスタム関数を呼び出し、同一の結果とエラーを返す。JavaScript ターゲットは従来どおり `Json`/`Csv`/`Toml`/`Yaml` に未対応（`SHK-B001`）。
