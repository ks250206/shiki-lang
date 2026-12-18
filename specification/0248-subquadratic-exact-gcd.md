# 0248 — 部分二次の厳密整数 GCD（Half-GCD + Lehmer）

## 背景

[ADR 0245](0245-larger-exact-numbers.md) で `std.exact` の上限を 1 MiB（約 348 万ビット）に引き上げた結果、乗算・除算・十進変換は上限付近でも 1 秒未満で終わる一方、GCD を使う演算（`BigInt.gcd` と `Rational` の約分）だけは従来の二進 GCD / ユークリッド互除法のため $O(n^2)$ となり、1 MiB 付近で数十秒（最悪 94 秒）かかっていた（#435）。

## 決定

`Rational` の上限を狭めるのではなく、`std.exact` の GCD 実装を部分二次アルゴリズム（Schönhage/Möller の再帰的 Half-GCD + Lehmer ステップ）へ置き換える。

- **Rust 側**（`crates/shiki-interpreter/src/standard/exact.rs`、インタプリタ・ネイティブ・Wasm 共通）：
  - 4,096 ビット超：再帰的 Half-GCD（`hgcd`）で上位半分のビットからユニモジュラ 2×2 行列を求め、$O(M(n)\log n)$ でビット長を半減する。
  - 129〜4,096 ビット：上位 64 ビットから厳密商が一致する範囲をまとめる Lehmer ステップ（`lehmer_step`、`iter_u64_digits` で O(1)・無割り当て抽出）。
  - 128 ビット以下：レジスタ幅の `u128` ユークリッド互除法。
- **JavaScript 側**（`crates/shiki-cli/src/backend/javascript/exact.mjs`）：
  - 同じ Half-GCD + 52 ビット精度の Lehmer ステップを `BigInt` 上で実装する。あわせて `bitLength` は 2 進文字列ではなく 16 進変換で計算し、1 MiB 級の文字列割り当てを 1/4 に抑える。

## 性質と互換性

- すべての変換行列は行列式 $\pm 1$ のユニモジュラ行列であり、各 Lehmer 商は区間判定で全精度商と一致することを保証する。Half-GCD の適用が境界条件で非負順序を満たさない場合は通常のユークリッド 1 ステップへフォールバックし、停止性と厳密性を無条件に保つ。
- 言語仕様・診断・1 MiB 上限・出力形式は変わらない。
- インタプリタ・ネイティブ・Wasm・JavaScript のすべてのターゲットで同一の結果を返す。

## 関連

- #435、[ADR 0245](0245-larger-exact-numbers.md)
