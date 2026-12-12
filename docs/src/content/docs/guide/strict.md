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

`F64` の値をビット列から作り、足し算、引き算、掛け算、割り算を IEEE 754 の最近接偶数丸めで検証します。比較、符号反転、`is_finite()` にも対応します。正負のゼロは等しい値として比較します。十進数の丸めを指定したい場合は [Decimal](../standard/) を使えます。

`strict` は四則演算で非有限の入力や結果、ゼロ除算、非正規の結果、非ゼロの積や商がゼロになる場合も拒否します。厳密に表せる非正規数も含む保守的な条件です。`verified` では IEEE 754 の結果を使って指定した契約だけを調べます。

## 証明書を保存し、別の実行で再検査する

```sh
shiki prove strict.shiki --profile strict --emit-certificate > proof.json
shiki prove strict.shiki --profile strict --certificate proof.json --format json
```

同じバージョンの CLI と Z3 で、依存先を含むソース、プロファイル、検証条件、定理の証明項が一致すると `certificateReplayed` が `true` になります。空白だけの変更も検出します。検証条件を再生成し Z3 に再度問い合わせるため、信頼範囲は `solver-trusted` です。整数の線形式と真偽値の検証条件には [Z3 を使わない証明項の検査](../proof-terms/)もあります。定理だけを Z3 に依存せず検査するには [kernel](../kernel/) を使います。

## 適用範囲

対象は検証器が扱える純粋で型が確定した関数です。ループには不変条件と減少尺度、直接再帰には減少尺度が必要です。矛盾する事前条件、公理、未対応の式、タイムアウト、判定不能があると成功しません。浮動小数点を含む構造体、剰余や超越関数は対象外です。実行環境のメモリや呼び出し深さの上限は別途確認してください。
