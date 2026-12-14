# ADR 0137 — Option・Result の組み合わせメソッドと Int・F64 の数値メソッドを追加する

採用。対象は prelude の組み込みメソッド表と、インタープリター・ネイティブ・WASM・JavaScript の実装。新しい構文、予約語、演算子、トップレベルの名前は追加しない。

```shiki
fn main() effects { Console } {
  let some: Option[Int] = Some(4)
  let bad: Result[Int, String] = Err("no")
  println((some.map_or(0, fn(x: Int) { x * 2 }), bad.is_err_and(fn(e: String) { e == "no" })))
  println((17.isqrt(), 12.gcd(-18), 0.ilog2()))
  println((1.0e-10.ln_1p(), 0.1.mul_add(10.0, -1.0)))
}
```

```text title="実行結果"
(8, true)
(Some(4), Some(6), None)
(0.00000000009999999999500001, 0.00000000000000005551115123125783)
```

## 背景

issue #219 は、Rust などから移ってきた利用者がよく使う標準メソッドが足りず、`match` や補助関数を毎回書く必要があると指摘した。対象は `Option`・`Result` の組み合わせメソッド、`Iterator`・`Array`・`Map`・`Set`・`String` の追加メソッド、`Int`・`F64` の数値メソッド、固定幅整数の変換、`semver.Version` の順序など広い。

## 決定

この ADR では、すべてのターゲットで同じ結果を保証できる次のメソッドを追加する。型は [Edition 2026 の型表](edition-2026.json) に記録する。

- **Option と Result**: `map_or(default, f)`、`Option.is_some_and(f)`、`Result.is_ok_and(f)`・`is_err_and(f)`、`Option.ok_or_else(f)`、`Option.xor(other)`、`Option.zip(other)`、`Option[Option[T]].flatten()`、`Result.unwrap_err()`。コールバックは既存の `map`・`unwrap_or_else` と同じく呼び出し元のエフェクトを使え、必要なときだけ呼ぶ。`unwrap_err` は `Ok` のとき `SHK-R003` で停止し、`called unwrap_err on Ok(5)` のように成功値を示す。
- **Int**: `isqrt()`・`ilog2()`・`ilog10()` は `Option[Int]` を返し、負の数と 0 の対数は `None`。`abs_diff(n)`・`gcd(n)`・`lcm(n)` は `Option[Int]` で、`Int` に収まらない結果（`Int.MIN.gcd(0)` など）は `None`。`gcd`・`lcm` は符号を無視し、0 を含む `lcm` は `Some(0)`。`is_power_of_two()` は `Bool`。
- **F64**: `fract`・`recip`・`to_degrees`・`to_radians`・`exp2`・`ln_1p`・`exp_m1`・`asinh`・`acosh`・`atanh`・`log(base)`・`copysign(sign)`・`mul_add(b, c)`・`is_sign_negative`・`is_sign_positive`。超越関数は [ADR 0135](0135-shared-transcendental-functions.md) の共通実装を使い、ターゲット間でビット列が一致する。`acosh` は 1 未満で `NaN`。`fract` は `x - x.trunc()`（Rust と同じく整数値では負の数でも `+0`）。`mul_add` は IEEE 754 の融合積和（丸め 1 回）で、プラットフォームの fma は使わない。WASM の fma は 0 に丸まる結果の符号を失い、JavaScript には fma がないため、`fmath.rs` の整数演算による実装（積と加数を 128 ビット整数で正確に足し、結果の精度、非正規化数ではより少ないビット数で 1 回だけ丸める）をすべての Rust ターゲットで使い、`fmath.mjs` は同じ丸めを BigInt で行う。有限の積と無限大の加数は加数を返す（積が桁あふれしても `NaN` にしない）。JavaScript では積が正確な場合（Dekker の誤差が 0）だけ `x * y + z` で済ませる。
- 自動微分の追跡中の `F64` 値に対する新しい `F64` メソッドは、既存の未対応メソッドと同じく自動微分の未対応エラーになる。

issue #219 のうち次のものはこの ADR では追加しない。`Iterator` の `peekable`・`inspect`・`intersperse`・`map_while`・`to_set`・`to_map`・`counts`、`Iterator[Quantity].sum`、`@derive(Hash)` 型の `to_sorted_set`、`Array` の `retain`・`starts_with`・`ends_with`・`last_index_of`・`chunks_exact`・`dedup_by_key`・`unique_by_key`・`set`・汎用の `join`、`Map`・`Set` の `retain`・`contains_value`・`entry`・`pop_first`・`extend`・`from_array`、`String` の `char_indices`・`bytes`・`count`・`matches`・`rsplit`・`trim_*_matches`・`to_f32`・`from_chars`、固定幅整数の相互変換、`semver.Version` の `Ord`。これらは型検査器のコールバック規則やネイティブ・WASM のコレクション実装の変更を伴うので、別に扱う。

## 実装

- `crates/shiki-interpreter/src/prelude.rs` の `METHODS` と `signature` に型を追加し、コールバックを取るメソッドを `check.rs` のコールバック一覧に加える。
- インタープリターは `operations.rs`（`Option`・`Result`・`Int`）と `basics.rs`（`F64`）に実装する。ネイティブと WASM は同じソースを取り込むので、同じ実装を使う。
- JavaScript は `lower.rs` のメソッド名一覧に加え、`runtime.mjs` で実装する。`Int` は BigInt で計算し、`fmath.mjs` に `log1p`・`asinh`・`acosh`・`atanh` と正確な積和 `fmaF64` を移植する。インタープリター・ネイティブ・WASM は `fmath::fma` を使う。

## 互換性

追加のみで、既存のプログラムの動作は変わらない。

## 試験

`tests/conformance/api-additions.shiki` で全メソッドの結果と `mul_add` の端の値（桁あふれ、打ち消し、非正規化数、符号付きゼロ）を確かめ、`crates/shiki-cli/tests/javascript.rs` でインタープリターと JavaScript の出力を比較する。`tests/conformance/numeric-review.shiki` で `mul_add` の非正規化数の丸め、符号付きゼロ、無限大の加数を 4 つのターゲットで照合する。`fmath::fma` は 2,000 万組の乱数（非正規化数・桁あふれ・打ち消しの範囲を含む）でハードウェアの fma とビット単位で一致し、`fmaF64` はそのうち 200 万組で一致することを確かめた。`crates/shiki-cli/tests/compatibility.rs` が型表との一致を確かめる。
