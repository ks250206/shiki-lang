# ADR 0135 — 超越関数をすべてのターゲットで同じ実装にする

採用。対象は `F64` の `sin`・`cos`・`tan`・`asin`・`acos`・`atan`・`atan2`・`sinh`・`cosh`・`tanh`・`exp`・`ln`・`log2`・`log10`・`pow`・`hypot`・`cbrt` と、自動微分・`Tensor`・複素数・線形代数（特異値分解・固有値）・`std.inference` の内部で使う同じ関数。インタープリター、ネイティブ AOT（完全なランタイムと direct 経路）、WASM AOT、JavaScript が対象。新しい構文、予約語、演算子、prelude の名前は追加しない。

```shiki
fn main() effects { Console } {
  println(1000000.0.hypot(2.5))
  println(10.5.sinh())
  println(123.456.tan())
}
```

```text title="実行結果"
1000000.000003125
18157.751323355093
1.3518050821917635
```

## 背景

これまで各ターゲットはプラットフォームの数学ライブラリを呼んでいた。インタープリターとネイティブは Rust の `f64::sin` など（Linux では glibc）、WASM は wasi-libc（musl）、JavaScript は実行エンジンの `Math`（V8、SpiderMonkey、JavaScriptCore でそれぞれ別の実装）である。これらは正しく丸めた結果を保証せず、最後の 1 ビットが異なることがある。`println` は値を一意に表す最短の 10 進数で表示するので、1 ULP の違いが表示の違いになる。`1000000.0.hypot(2.5)` は JavaScript で `1000000.0000031248`、ほかのターゲットで `1000000.000003125` と表示され、`std.math.gamma(10.3)` の最後の桁も JavaScript だけ違っていた（issue #205）。同じプログラムの出力がターゲットで変わると、適合試験や `shiki test` の期待値をターゲットごとに書き分ける必要がある。

## 決定

- **共通の実装**: 対象の関数は、FreeBSD msun（fdlibm）と musl に由来する実装（Rust の `libm` クレート、MIT ライセンス）を移植した `crates/shiki-interpreter/src/fmath.rs` で計算する。IEEE 754 の四則演算と平方根、ビット操作だけを使い、プラットフォームの数学ライブラリを呼ばない。JavaScript のランタイム `crates/shiki-cli/src/backend/javascript/fmath.mjs` は同じコードを 1 行ずつ移植したもので、`Math.sin` などを使わない。
- **ビット単位の一致**: 同じ入力に対してすべてのターゲットが同じビット列を返す。精度は従来のプラットフォームの実装と同程度（多くの関数で 1 ULP 未満）で、正しく丸めた結果は保証しない。
- **変わらないもの**: `sqrt`・`abs`・`floor`・`ceil`・`round`・`trunc`・四則演算・`powi`（整数乗）は IEEE 754 で結果が一意なので従来どおり。`std.random` の分布は従来から独自の fdlibm 移植（`ln`・`exp`・`cos`）を使っている。

## 実装

- `fmath.rs` は依存クレートなしで書き、ネイティブの完全なランタイムと direct 経路（`backend/direct.rs`）へソースのまま埋め込む。direct 経路は `x.sin()` を `fmath::sin(x)`、`x.pow(y)` を `fmath::pow(x, y)` に下ろす。`F64` の `**` 演算子も `pow` と同じ実装を使う（JavaScript でもエンジンの `**` を使わない）。
- JavaScript は `fmath.mjs` をランタイムに連結し、`F64` のメソッド、`scalarPower`、`Tensor.tanh`、`std.inference` の softmax から呼ぶ。上位 32 ビットと下位 32 ビットの読み書きには `DataView` を使い、エンディアンに依存しない。
- 移植の検証では、`x` と `y` に 40 万組の入力（非正規化数、負数、`|x| > 2^20·π/2` の大きな引数を含む）を与え、Rust の移植と `libm` クレート、JavaScript の移植と Rust の移植がすべてのビットで一致することを確かめた。

## 互換性

対象の関数の結果が、ターゲットによっては最後の 1 ビット変わる。表示の最後の桁が変わることがある。型検査、終了コード、`NaN`・無限大・符号付きゼロの扱いは変わらない。性能はプラットフォームの実装と同程度で、JavaScript では `Math` の組み込み関数より遅い。

## 試験

`tests/conformance/transcendental-bits.shiki` で、対象の関数を大小・正負・非正規化に近い入力で呼んだ結果と累積和を、インタープリター（`cli.rs`）、ネイティブ・WASM（`backends.rs`）、JavaScript（`javascript.rs`）で照合する。

## Native Core の照合（#585）

Stage 2 の `native_clif.shiki` とホストの `native_codegen/emit/slots.rs` は次の番号を共有する。
Linux・macOS・Windows のユーザープログラムはすべて `shiki-rt/c/numbers.c` の
`user_number` に静的リンクする。コンパイラ自身の字句解析用コールバックはこの経路に入らない。

| F64 | tan | asin | acos | atan | sinh | cosh | tanh | cbrt |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 操作番号 | 95 | 96 | 97 | 98 | 103 | 104 | 105 | 106 |
| C | fmTan | fmAsin | fmAcos | fmAtan | fmSinh | fmCosh | fmTanh | fmCbrt |

`tan(±∞)` と `|x| > 1` の `asin(x)`・`acos(x)` は正準 NaN
`0x7ff8000000000000` を返す。無効演算で NaN を生成すると x86-64 と
AArch64 で符号が異なるため。入力が NaN の場合は従来の伝播を保つ。

標準ビルドと `SHIKI_NATIVE_OPT_ENABLE=simd` の C コンパイルは共通で
`-std=c99 -O3 -DNDEBUG -DSHIKI_EXPECTED_ABI=3` を使う。分割コンパイル時は
`-g0 -fno-ident -c` も指定する。Linux は GCC または Clang、macOS は Apple Clang、
Windows は clang.exe を使い、fast-math は指定しない。`numbers.c` と `simd.c` で
Clang の `STDC FP_CONTRACT OFF`、GCC の `fp-contract=off` を指定する。
SIMD スイッチは Cranelift のループ最適化に作用する。明示的な Simd の積和は
ADR 0328 に従い 2 回丸める。

`native_object` と `selfhost_native` が `tests/selfhost/math_bits.rs` の入力を共有する。
`tests/selfhost/native_order.shiki` は #605・#613 用の左からの加算と積和の比較例で、
ホストと Stage 2 でスカラーと内積を照合する。明示的な Simd はホストの prelude を
使うため、同じ入力を `tests/selfhost/native_order_simd.shiki` でも試す。
いずれも加算は 1、積和は 0 になる。
