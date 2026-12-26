# ADR 0403 — SI 単位の別名と倍率、未知次元の診断、局所的なスカラー置換の評価

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#725](https://github.com/ks250206/shiki-lang/issues/725)（Phase 17.3a、B1 と B0 実験）
- **関連** [ADR 0017](0017-complex-units.md)、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)

## B1 の決定

単位名を既存の次元と SI への倍率にコンパイルする。基本次元は kg、m、s、A、K、mol、cd の七つに固定する。
宣言の有効範囲はモジュールで、既定は非公開。公開範囲は通常の `pub` と `pub(pkg)` に従う。

```shiki
module measures
pub unit km = 1000 * Meter
pub unit ms = Milli[Second]
pub unit kWh = Kilo[Watt] * Hour
unit area = km ^ 2
```

```shiki
import measures as u
import measures.{ms}
unit lane = 2 * u.km
fn speed(d: Quantity[F64, Meter], t: Quantity[F64, ms]) -> Quantity[F64, MeterPerSecond] {
  d / t
}
```

- 文法は `unit Name = [数値リテラル *] 単位式`。末尾は改行、セミコロンまたはファイル末尾。単位式は既存の接頭辞、括弧、積、商、符号付き 16 ビット整数乗を使える。倍率の省略値は 1。
- 前方参照を許し、未使用の宣言も検査する。宣言の依存関係を深さ優先で解決し、循環と深さ 96 を超える参照を拒否する。組み込み単位（`eV`、`Angstrom`、`bar` など）、SI 接頭辞、裸の組み込み SI 記号（`symbol_name` が予約する `kg`、`m`、`s`、`A`、`K`、`mol`、`cd`、`Hz`、`N`、`J`、`W`、`V`、`Ω`、`F`、`S`、`H`、`C`、`Pa`、`degC`、`degF`、`dK`、`ohm`、`Wh`、`Ah`、`d`、`l` 等）、既存の宣言や選択インポートと衝突する名前は使えない。接頭辞を付けた短縮名（`km`、`ms`、`kWh` など）は別名として宣言できる。
- 係数および合成後の倍率は正の有限な `F64` に限る。ゼロ、負値、NaN、無限大、ゼロへのアンダーフローはエラー。切片を含む式や `Celsius`、`Fahrenheit` の別名は扱わない。温度差には `DeltaKelvin` などを使う。
- 依存先の公開単位を解決してから利用側の単位式を確定する。選択インポートの再公開も同じ規則に従う。増分検査のインターフェイスには公開名、解決後の次元、倍率の `to_bits()` を含める。別ファイルの倍率だけが変わっても、その単位から派生した公開単位を経由して利用側まで再検査する。
- [units.shiki](../compiler/units.shiki) の `powers()` は検査済みの指数列かエラーを返す。未知の名前、壊れた内部表現、重複する軸を `SHK-T010` として診断する。ゼロ乗でも先に名前を検査する。無次元は `One` または正しい演算による相殺で表す。
- CLI と自己ホスト側がともにブレース深さ 0 のトップレベル項目先頭（任意の `pub` または `pub(pkg)` の直後）で同一行に並ぶ `unit Name =` を検出し、パッケージ単位で Stage 2 を要求する。補間文字列との併用、依存先だけに宣言がある場合にも適用する。Stage 0 のみなら `SHK-B002` で停止する。構文解析は単位名を構造的に受理し、未知単位の検証と別名解決はモジュール解決段で行う。

型注釈には次元を使う。構築時に一度だけ倍率を掛け、`.value()` は SI 値を、`.to(u.km)` はその値を倍率で割った数を返す。計算順序と丸めは既存の IEEE 754 `F64` 演算に従う。
`Quantity[F64, lane](1.25)` の通常表示は `2500 Meter`、`.format_unit(u.km, 3)` は `2.50 km`。通常表示、補間、入れ子、JSON、CSV にユーザーの単位名は残らない。

## B0 の決定と測定

Native Core の既存の [スカラー置換](../crates/shiki-interpreter/src/ir/opt/sroa.rs) を通常どおり有効にする。数量専用の ABI や追加の最適化パスは導入しない。
[統合テスト](../crates/shiki-cli/tests/selfhost_phase17_units.rs) の `LOCAL` を Windows で `build --target native --pipeline core` により二通りにビルドし、各実行ファイルを `SHIKI_NATIVE_COUNTS=1` で実行した。ループの各回で `0.125 * Meter` 単位の数量を作り、0.5 m を足して 2 倍し、SI 値を `F64` の累計に加える。反復回数は 100,000 回。

| SHIKI_OPT_DISABLE | alloc | free | retain | release | 標準出力（末尾に LF） |
| --- | ---: | ---: | ---: | ---: | --- |
| `escape-analysis` | 400000 | 400000 | 0 | 400000 | `1250087500` |
| `none` | 0 | 0 | 0 | 0 | `1250087500` |

別途 `--save-temps` で採取した最適化前の Core では、ループ本体にレコード構築 4 個、フィールド読出し 4 個、`f64.mul` 2 個、`f64.add` 2 個がある。実測された削減量は 1 反復当たり 4 割当て。測定対象は割当て回数で、実行時間の短縮率や任意のループ持ち越し値の除去は保証しない。

### 安全条件

1. 検証済みの全ブロックが到達可能な関数に限る。数量は単一の `F64` フィールドを持つ浅いレコード。全オペランドと終端命令の使用を数え、通常は同一ブロック内で呼出しや副作用をまたがず、フィールドを読むだけの構築値を置換する。
2. 合流引数は全ての流入辺が同じレイアウトの新しい構築値を渡し、それぞれが直前の領域で一度だけ使われ、合流後も局所的な読出しに限られる場合に分解できる。分岐先に暗黙の引数を渡す switch と末尾ジャンプは対象外。
3. 戻り値、関数・外部呼出し、格納、クロージャ捕捉、配列や構造体の要素、`Some` のペイロード、`MakeDyn` の受け手、表示や符号化にレコード自体を渡す使用は局所的な読出しに数えない。既存の FFI 型制限も維持する。

脱出する数量は従来の `@quantity:` に正規次元名を続けたレコード（無次元の接尾辞は空）のまま渡す。`Option[Quantity]` は Native の null niche を維持する。`dyn Display` は元の数量を受け手として表示スロットを呼び、JS もレコードを既存の SI 表示器で描画する。Runtime ABI v3（Header 80 バイト）、Slot ABI v3、Provider ABI v1、Host ABI v2 は変更しない。

統合テストは Core VM、Native Core、WasmGC、JS Core で直接の Stage 2 経路を検査し、脱出する値の標準出力を Edition 2026 の組み込み単位版とバイト単位で比較する。Native では最適化の有無と JSON・CSV の出力も比較する。
