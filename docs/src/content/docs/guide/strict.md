---
title: 全関数の検証と証明書
description: IEEE 754 の丸め、行列の添字、契約の抜けを検査し、証明書をソースから再検査します。
---

[通常の検証](../proof/)では注釈を付けた関数が対象です。検証対象のモジュールを純粋な計算だけに分け、`--profile strict` で検査すると、注釈のない関数や読み込んだ依存先も対象にできます。

| プロファイル | コマンド | 検査すること |
| --- | --- | --- |
| `typed` | `check`・`run`・`test`・`build` | 型、副作用、網羅性。実行時にも契約を保持 |
| `checked` | 同上 | 現行版では `typed` と同様に実行時の契約違反を報告 |
| `verified` | `check`・`prove` | 注釈のある関数と定理 |
| `strict` | `check`・`prove` | 依存先を含むすべての関数と定理 |

## 測定値の符号を反転する

次のコードを `strict.shiki` に保存します。[Playground で型と定理を検査](../../playground/?example=strict)できます。契約を静的に検証する場合はネイティブ CLI と Z3 を使います。

```shiki title="strict.shiki"
fn next(x: Int) -> Int
  requires x < Int.MAX
  ensures result > x
{
  x + 1
}

fn flip(x: F64) -> F64
  requires x.is_finite()
  ensures -result == x
{
  -x
}

theorem cell(r: Nat, c: Nat, a: Matrix[Nat, r, c], i: Fin[a.rows()], j: Fin[a.cols()]):
  a[i, j] + a.cols() == c + a[i, j] by { simp }
```

```sh
shiki check strict.shiki --profile strict --format json
```

`next` と `flip` は `proven`、`cell` は `kernel_checked` になります。順番に次の変更を試してみましょう。

1. `x < Int.MAX` を削除すると、最大値に 1 を足すときのオーバーフローが見つかります。
2. `x.is_finite()` を削除すると、NaN を入れたときの等式が成立しません。NaN は自分自身とも等しくありません。
3. 行列の `a[i, j]` を `a[j, i]` にすると、各軸の上限が違うため、証明カーネルが拒否します。行数と列数は自然数の和で表せます。引数を置き換えて別の定理を適用する時にも両方の軸を検査します。

## 浮動小数点の丸めを検証する

```shiki
fn rounded() -> F64
  ensures result != 0.3
{
  0.1 + 0.2
}
```

`F64` の値をビット列から作り、足し算、引き算、掛け算、割り算を IEEE 754 の最近接偶数丸めで検証します。比較、符号反転、`abs()`、`sqrt()`、剰余 `%`、`is_finite()` にも対応します。剰余は商をゼロ方向に切り捨てるので、`7.0 % 4.0` は `3.0` です。正負のゼロは等しい値として比較します。十進数の丸めを指定したい場合は [Decimal](../standard/) を使えます。

`strict` は四則演算で非有限の入力や結果、ゼロ除算、非正規の結果、非ゼロの積や商がゼロになる場合も拒否します。厳密に表せる非正規数も含む保守的な条件です。`verified` では IEEE 754 の結果を使って指定した契約だけを調べます。

## 型変換の丸め方を指定する

`Int.to_f64()` は最も近い値を選び、中間では仮数部の末尾が偶数の側に丸めます。`to_f64_round` と `to_int_round` では次の 5 つの方向を選べます。

| 文字列 | 丸め方 | `(-2.5).to_int_round(...)` |
| --- | --- | --- |
| `"RNE"` | 最近接、中間は偶数側 | −2 |
| `"RNA"` | 最近接、中間はゼロから遠い側 | −3 |
| `"RTP"` | 正の無限大方向 | −2 |
| `"RTN"` | 負の無限大方向 | −3 |
| `"RTZ"` | ゼロ方向 | −2 |

```shiki
fn rounded_up() -> F64
  ensures result == 9007199254740994.0
{
  9007199254740993.to_f64_round("RTP")
}

fn root() -> Int
  ensures result == 3
{
  9.0.sqrt().to_int_round("RNE")
}
```

非有限値や丸めた結果が `Int` の範囲外になる変換は `SHK-R001`、不明な丸め方向は `SHK-R004` になります。検証ではこれらも反例の対象です。`strict` は負の数の平方根も拒否します。`examples/ieee-rounding.shiki` で 5 つの方向と整数の端の値を試せます。

## 証明書を保存し、別の実行で再検査する

```sh
shiki prove strict.shiki --profile strict --emit-certificate > proof.json
shiki prove strict.shiki --profile strict --certificate proof.json --format json
```

同じバージョンの CLI と Z3 で、依存先を含むソース、プロファイル、検証条件、定理の証明項が一致すると `certificateReplayed` が `true` になります。空白だけの変更も検出します。検証条件を再生成し Z3 に再度問い合わせるため、信頼範囲は `solver-trusted` です。整数の線形式と真偽値の検証条件には [Z3 を使わない証明項の検査](../proof-terms/)もあります。定理だけを Z3 に依存せず検査するには [kernel](../kernel/) を使います。

## 適用範囲

対象は検証器が扱える純粋で型が確定した関数です。ループには不変条件と減少尺度、直接再帰には減少尺度、[相互再帰](../proof/)には減少尺度と事後条件が必要です。矛盾する事前条件、公理、未対応の式、タイムアウト、判定不能があると成功しません。浮動小数点を含む構造体や超越関数は対象外です。実行環境のメモリや呼び出し深さの上限は別途確認してください。
## F64 の比率の検証

```shiki
fn soc(remaining: F64, nominal: F64) -> F64
  requires nominal.is_finite() && nominal > 0.0 && remaining >= 0.0 && remaining <= nominal
  ensures result >= 0.0 && result <= 1.0
{ remaining / nominal }
```

通常の `shiki prove` は、有限で正の分母と、0 以上で分母以下の分子を持つ商について、0〜1 の範囲を使って先に検証します。丸め自体が単調で、両端は IEEE 754 で正確に表せます。区間の全値で成立した場合は `method` に `ieee754-interval` と記録されます。区間内で反例の候補が見つかったときは、元の浮動小数点演算で改めて検証します。

実数近似で有限性の条件を落とすと、無限大同士の除算で NaN になるケースを見逃します。このため実数での近似結果を証明として採用しません。`--profile strict` では、極端に小さい値への丸めなどにも追加の検査があります。時間切れの場合は診断に表示される `--timeout-ms` を使って制限時間を調整できます。
