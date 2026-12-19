# ADR 0308 — セルフホスト型検査器の単位、Tensor、自動微分

対象は [#527](https://github.com/ks250206/shiki-lang/issues/527)（Epic #523、6.2）。ADR 0294・0295・0306 の名前解決と型推論を拡張する。

## 決定

- `compiler/units.shiki` で kg、m、s、A、K、mol、cd の指数を合成し、既知の次元には標準名を、それ以外には非ゼロの指数を基本単位順に付ける。例えば `Volt / Ampere` は `Ohm`、`Second ^ -1` は `Hertz` になる。パーサーの単位式と式の型推論で同じ演算を使う。変換係数は構築式の値に適用する。無次元の量と裸の F64 は Complex の成分型でも区別する。
- `compiler/tensor.shiki` で dtype と各軸を型引数として保持する。型別名の展開と型引数の置換を通して、`M × K` と `K × N` の積から `M × N` を得る。行列分解は各因子の形を返し、薄い SVD の内側の軸は短い方の軸とする。構築時の要素数、演算時のランク、dtype、軸の不一致を検査する。
- `grad`、`value_and_grad`、`hvp` は純粋な損失関数を通常の関数適用と同じ経路で検査する。引数の構造を再帰的にたどり、葉が F64、Array[F64] または Tensor かを検査する。不変条件やアフィン性、フィールドの可視性により勾配を構築できない場合も拒否する。勾配型は入力と同じで、`value_and_grad` は値と勾配の組を Result に包む。
- 対象は静的検査である。数値計算、微分テープの実行、Core への変換の対応範囲は変更しない。

## 検証

`cargo test --release --locked -p shiki-cli --test selfhost_check` で Rust と宣言参照、型付きスパン、最初の診断を比較する。`scientific_types` では単位・形状・微分の受理例と拒否例を検査する。ADR 0306〜0308 の統合後、`examples/` と `tests/conformance/` のうち import のない全 193 件が Rust 版と一致した（一致率 100%、`KNOWN_GAPS` は 0 件）。単位付きの量を含む CSV や JSON の変換も比較対象に含む。
