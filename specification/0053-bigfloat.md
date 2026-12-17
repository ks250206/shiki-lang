# ADR 0053 — 多倍長浮動小数点の精度と丸め

採用。v1.39 開発版で [§8 の多倍長浮動小数点](../SPECIFICATION.md#8-数値科学データ) を [標準モジュール std.exact](0043-standard.md) に追加する。

## 公開 API

`BigFloat` は非公開フィールドを持つ構造体で、有限の 2 進値と指定した精度を保持する。`bits: Int` は先頭の 1 を含む有効ビット数で、2〜4,096。`rounding: Rounding` は同じモジュールの `Decimal` と共有する。丸め方は演算ごとに選ぶ。暗黙の精度、型変換、リテラル、演算子は追加しない。

- `bigfloat(text, bits, rounding)` は十進文字列を読み、`Rational.to_bigfloat(bits, rounding)` は約分済みの分数から直接変換する。
- `add(other, bits, rounding)`、`sub`、`mul`、`div` の両辺は `BigFloat`。結果の精度を両辺から独立に指定できる。`round(bits, rounding)` は保持している値を指定精度に丸め直す。
- `precision() -> Int` は指定精度、`format() -> String` は保持した値の正確な十進表記を返す。`to_decimal(scale, rounding)` は ADR 0043 の桁数と丸め規則に従う。
- `compare(other)` は精度にかかわらず数値として比較して −1、0、1 を返す。構造的等価性 `==` は精度も比較する。
- 構築、演算、変換、`compare` は `Result[T, String]` を返す。不正な入力、範囲外、0 除算は `Err`。非有限値、非正規化数、負のゼロを持たない。

## 入力と丸め規則

十進入力は ASCII の `[+-]?[0-9]+(\\.[0-9]+)?([eE][+-]?[0-9]+)?` に文字列全体が一致すること。符号と区切りを含めて 16,384 バイトまで。十進指数は −8,192〜8,192。指数を検査してから 10 の冪を計算する。分数からの変換には既存の `Rational` の上限が適用される。

1. 入力も四則演算も整数の分子と正の分母で正確に計算する。演算の入力は各オペランドに格納された値。結果を目的の精度に一度だけ丸める。`F64` を経由しない。
2. 正確な値が 0 なら 0 とする。それ以外の値を `x`、精度を `p` とし、`2^e <= |x| < 2^(e+1)` を満たす整数 `e` を分子と分母のビット長と整数比較で決める。単位を `u = 2^(e+1-p)` とする。
3. `x/u` を整数 `q` に丸める。`HalfEven` は最近接で、中間なら偶数。`TowardZero` は 0 方向、`Floor` は負の無限大方向、`Ceil` は正の無限大方向。商と余りを使い、負の値にも同じ規則を適用する。
4. 結果を `q*u` とする。丸めによる桁上がりを反映した後の先頭ビットの指数が −8,192〜8,191 を外れたら `Err`。範囲外の値をゼロや無限大に置き換えない。
5. 約分した分母が `2^k` なら分子に `5^k` を掛けて小数点を置く。指数表記や小数部末尾の不要なゼロを使わない。最小の単位は `2^-12287` なので、小数部は最大 12,287 桁。整数部は最大 2,467 桁。符号と小数点を含めても入力上限に収まり、同じ精度で再読込できる。

## 実装と確認

インタプリタと単体ビルドは既存の `exact` 機能と `num-bigint`、`num-rational` を共有する。[試験](../crates/shiki-interpreter/tests/bigfloat.rs)の参照値は GNU MPFR 4.2.2 で生成した。十進入力を `mpfr_set_str` で 256 ビットに最近接偶数丸めし、四則演算の出力を 128 ビットに丸めた。さらに 7 分の 1 を 256 ビットの最近接偶数と 128 ビットの正方向で照合する。参照値は `mpfr_get_str` の基数 2、桁数 0 の出力を整数と 2 の冪として正確に十進展開した。試験実行時に MPFR は不要。

[ガイド](../docs/src/content/docs/guide/bigfloat.md)と[実行例](../examples/bigfloat.shiki)で加算時の情報落ちと表示桁数を確認できる。[単体ビルド試験](../crates/shiki-cli/tests/portable_standard.rs)は 7 分の 1 の計算をインタプリタ、native、WASI で照合する。

```sh
cargo test --locked -p shiki-interpreter --test suite -- bigfloat:: standard::
cargo test --locked -p shiki-interpreter --test guide
cargo test --locked -p shiki-cli --test portable_standard -- --include-ignored
```
