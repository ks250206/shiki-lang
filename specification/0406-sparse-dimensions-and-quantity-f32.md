# ADR 0406 — 疎な次元表によるユーザー定義基本次元と `Quantity[F32, U]`

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#726](https://github.com/ks250206/shiki-lang/issues/726)（Phase 17.3b、B2 と B3）
- **関連** [ADR 0017](0017-complex-units.md)、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)、[ADR 0403](0403-units-si-aliases-and-scalar-replacement.md)

## B2 の決定 — 疎な次元表とユーザー定義基本次元

### 正規の疎な次元表

[types.shiki](../compiler/types.shiki) の `Dim` を固定 7 要素の SI 指数列から、非零の符号付き 16 ビット指数のみを保持するソート済み疎テーブル `Array[DimTerm]`（`DimTerm { id: String, exp: Int }`）へ移行する。絶対温度か温度差かを区別する `scale: TempScale` は指数表と独立した属性として維持する。

- 軸の順序は 7 つの SI 基本軸（`kg`、`m`、`s`、`A`、`K`、`mol`、`cd`）を先頭に固定順で並べ、その後にユーザー定義基本次元の完全修飾 ID を辞書順で並べる。
- ゼロ指数は正規化時に必ず除去する。空の疎テーブルは無次元 `One` を表す。
- 加算・減算・乗算および符号反転（`-(-32768)` を含む）のすべてで `[-32768, 32767]` の範囲を検査し、オーバーフローは `SHK-T010` で拒否する。
- SI 軸のみの次元は Edition 2026 と同一の正規名（`Meter`、`MeterPerSecond`、`kg^1 m^-3` 等）を保つ。

### 宣言構文とモジュール横断の公称型安全性

```shiki
module finance
pub dimension Currency
pub unit USD: Currency
pub unit Cent: Currency = 0.01 * USD
pub unit JPY: Currency = 0.0067 * USD
```

```shiki
import finance as fin
import finance.{USD}
dimension Pixel
unit px: Pixel
unit rem: Pixel = 16 * px
unit rate = USD / Hour
```

- `[pub | pub(pkg)] dimension Name`: 宣言モジュールに固有の公称基本次元を導入する。完全修飾次元 ID は `<module_path>::<Name>`（エントリモジュールでは `@::<Name>`）であり、尺度 1.0 の基本単位としてもそのまま利用できる。
- `[pub | pub(pkg)] unit Name: DimExpr`: 既存の次元式（尺度 1.0、オフセットなし）に対する基本単位を宣言する。
- `[pub | pub(pkg)] unit Name: DimExpr = [正の有限リテラル *] UnitExpr`: `DimExpr` は倍率 1.0 の次元式であることを要求し（`unit x: km = ...` のように倍率を持つ単位式は拒否する）、右辺の単位式が `DimExpr` と同一の次元であることを検査して線形換算単位を宣言する。次元が一致しない場合は `SHK-T010` とする。
- `[pub | pub(pkg)] unit Name = [正の有限リテラル *] UnitExpr`: ADR 0403 の単位別名構文をそのままユーザー定義基本次元・SI 合成次元にも拡張する。
- 異なるモジュールで同名の基本次元（例: `a` の `pub dimension Token` と `b` の `pub dimension Token`）を宣言しても、完全修飾 ID（`a::Token` と `b::Token`）が異なるため絶対に単一化しない。一方、同じモジュールを別名インポート（`fin.USD`）と選択インポート（`USD`）で参照した場合は同一の完全修飾 ID を共有するため単一化する。
- `pub`、`pub(pkg)`、非公開の可視性と `pub import` による再公開は通常の宣言規則に従う。組み込み SI 単位・予約記号・SI 接頭辞・既存宣言・インポート名との衝突、循環参照、深さ上限超過（96）はエラーとする。
- 表示名および Core のレコード名では `@::Name` を `Name`、`mod::Name` を `mod.Name` と表記する（単射性を保つ）。
- 増分検査キャッシュのスキーマを `v3`（`shk-tbl-v3`）へ更新し、疎な `DimTerm` 列をシリアライズするとともに、モジュールインターフェイスのハッシュへ公開 `dimension` 宣言（名前と完全修飾 ID）および公開 `unit` 宣言（名前・正規次元・倍率ビット列）を含める。
- コンテキストフリー構文解析（`fmt`、`module-info`、`analysis`、`lsp`、`prove`、`testing`）は単位・次元参照を構造的に受理し、未解決インポートに対する誤診断を出さない。Stage 2 検出器（[stage2_detect.rs](../crates/shiki-cli/src/stage2_detect.rs) と [stage2_req.shiki](../compiler/stage2_req.shiki)）はブレース深さ 0・同一行・トップレベル項目先頭の `dimension Name` と `unit Name:` / `unit Name =` および非 `F64` の `Quantity` を検出し、Stage 0 専用ビルドでは `SHK-B002` で失敗停止する。

## B3 の決定 — `Quantity[F32, U]`（閉じたスカラー集合 `{F32, F64}`）

### 型規則と表現

- `Quantity[T, U]` のスカラー型引数 `T` は閉じた集合 `{F32, F64}` のみを受理する。`Int`、`String`、`F16`、`BF16`、型パラメータ `T` 等は診断で拒否する（任意数値トレイトや整数スケーリングはスコープ外）。
- `Quantity[F32, U]` と `Quantity[F64, U]` の混在（`+`、`-`、`*`、`/`、比較、代入）および `Quantity[F32, U]` と `F64`（または `Quantity[F64, U]` と `F32`）の乗除は暗黙変換せず、`SHK-T010` / `SHK-T001` で拒否する。
- `Quantity[F64, U]` の Core 表現 `@quantity:<label>`（単一 `F64` フィールド）は Edition 2026 と 100% 同一に維持する。
- `Quantity[F32, U]` は Core 表現 `@quantity_f32:<label>`（単一 `F32` フィールド）で表す。`Option[Quantity[F32, U]]` は Native の null niche を維持し、局所的な値は SROA の対象となる。Runtime ABI v3（`sizeof(Header) == 80B`）、Slot ABI v3、Provider ABI v1、Host ABI v2 は変更しない。

### `F32` の丸め点仕様（4 ターゲット完全一致）

Core VM、Native Core、WasmGC、JS Core の 4 バックエンド間でビット・出力が完全一致するよう、`Quantity[F32, U]` の丸め点を次のように固定する（丸め規則はいずれも IEEE 754 binary32 への最近接偶数丸め `round_f32`）。

1. **構築 `Quantity[F32, U](x)`（`x: F32`）**:
   - 倍率 `1.0` かつオフセット `0.0` の場合: `x` を無変換で格納する（丸めなし）。
   - 倍率 `scale != 1.0` またはオフセット `offset != 0.0` の場合: `x` を `F64` へ厳密拡幅し、`F64` で `x_f64 * scale_f64 + offset_f64` を計算した後、境界で一度だけ `round_f32` する。
2. **四則演算（`+`、`-`、`*`、`/`）**:
   - 二項の `F32` 値を `F64` へ厳密拡幅して演算し、結果を一度だけ `round_f32` する（IEEE 754 binary32 の二項演算は binary64 経由の単一丸めで二重丸め誤差が生じない）。
   - 単項 `-` は符号ビット反転のみ（丸めなし）。
   - 比較（`==`、`!=`、`<=`、`<`、`>=`、`>`）は格納済みの `F32` 値どうしを IEEE 754 規則で直接比較する。
3. **単項・二項メソッド（`abs`、`sqrt`、`min`、`max`、`pow`、`powi`、`**`）**:
   - 引数を `F64` へ厳密拡幅して `f64.*` 演算を行い、結果を一度だけ `round_f32` する。
4. **取り出しと単位換算（`.value()`、`.to(U)`、`.in_<prefix>()`、`.format_unit(U, digits)`）**:
   - `.value()` は格納済みの `F32` 値をそのまま返す（丸めなし）。
   - `.to(U)` は格納値を `F64` へ拡幅し、`(x_f64 - offset_f64) / scale_f64` を計算した後、一度だけ `round_f32` した `F32` を返す。`.in_<prefix>()` も同様に `round_f32(x_f64 / factor_f64)` を返す。
   - `.format_unit(U, digits)` は `.to(U)` と同一の丸め済み `F32` 値を `F64` に厳密拡幅して既存の有効数字整形器へ渡す。
5. **表示（`Display`、`to_string`、`println`、`dyn Display`）と JSON / TOML / YAML / CSV**:
   - `Display` は `F32` の最短 10 進表現（`Dtype::F32.shortest` 相当）を用い、絶対値が `(0, 1e-6)` または `[1e9, inf)` の有限値を指数表記にする。無次元 `One` は単位名を付けない。`Complex[Quantity[F64, D]]` も 4 バックエンド共通で `units.display_dim` を用いた `Complex(re, im) <display_dim>` 形式で表示する。
   - 静的生成コーデック（JSON / TOML / YAML / CSV）は静的コーデック生成を有効とするダイレクトターゲット（`native`、`wasi`、`wasm-gc`）で動作する（`interpreter` と `js` は静的コーデック生成パスを持たない）。`Quantity[F32, U]` のエンコードは `F32` の最短 10 進表現を書き出し（`@serde(unit = ...)` 指定時は換算後に `round_f32` した値を使用）、デコード時は SI 値を `round_f32` して有限性を検査する。ユーザー定義基本次元を含む `Quantity` は正規表示ラベル（例: `Pixel`、`finance.Currency`、`s^-1 finance.Currency`）でエンコード・デコードし、生成コード内の次元型表記には呼び出しモジュールから可視な `dimension` または倍率 1.0 の `unit` のみを参照する。
