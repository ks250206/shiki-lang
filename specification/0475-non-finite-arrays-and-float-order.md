# ADR 0475 — `std.numpy` の非有限値の伝播、浮動小数点の `cmp`、標準ライブラリの対称性

- **状態** 採択
- **日付** 2026-12-30
- **対象** [#1114](https://github.com/ks250206/shiki-lang/issues/1114)、[#1133](https://github.com/ks250206/shiki-lang/issues/1133)、[#1162](https://github.com/ks250206/shiki-lang/issues/1162)、[#1130](https://github.com/ks250206/shiki-lang/issues/1130) の 1 と 2。#1130 の 3 は対象外（末尾を参照）。

## 背景

`std.numpy` は、`add` と `multiply` では NaN と無限大を通し、`divide`、`exp`、`sum` などでは `Err` にしていた。同じ配列でも、どの関数を先に呼ぶかで失敗の有無が変わった。

`"ab".repeat(Int.MAX)` は、Native と JS では上限の検査に使う積があふれ、`<prelude>` の位置の `SHK-R001` になった。`1.0.cmp(2.0)` は Stage 2 では動き、Stage 0 では `SHK-T001` だった。

## 決定

### 1. `std.numpy` は非有限値を伝える

- 要素ごとの演算、行列積、集計は IEEE 754 の結果をそのまま返す。値を理由に `Err` を返さない。`Err` は形状、軸、要素数の誤りを表す。
- `max` と `min` は、範囲に NaN があれば NaN を返す。`argmax` は最初の NaN の位置を返す。NumPy と同じである。
- `np.all_finite(a) -> Bool` と `a.all_finite()` を加える。空の配列は `true`。
- `solve` と `least_squares` は、これまでどおり非有限の入力と解を `Err` にする。ピボットの比較と特異性の判定は、NaN があると意味を持たないためである。
- 有限の入力から有限の結果を得る計算は、結果のビットまで変わらない。

`Err` を値の検査に使っていたプログラムは、`all_finite` を呼ぶように直す。

### 2. 浮動小数点の `cmp`

Stage 0 も `F64`、`F32`、`F16`、`BF16` の `cmp` を受け付ける。順序は `sorted()` と同じで、`-0.0` は `0.0` より前、NaN は符号によらず互いに等しく最後になる。`total_cmp` は NaN を符号で両端に分けるので、両者は異なる。浮動小数点型は、引き続き `Ord` を実装しない。

### 3. `repeat` の上限

回数は 0〜1,048,576、結果は 1 MiB までとし、範囲外は呼び出しの位置の `SHK-R007` にする。回数を先に調べるので、積はあふれない。空文字列の繰り返しにも回数の上限がかかる。以前の Native と JS は、空文字列なら回数を制限しなかった。回数だけループするので、制限がなければ `"".repeat(Int.MAX)` は終わらない。

### 4. `to_exponential`

`std.math` のトレイト `Exponential` のメソッドにする。組み込みメソッドにすると Stage 2 の署名表 `compiler/signatures.shiki` を変えることになる。組み込みはトレイトより優先されるので、後で組み込みに移しても、`import std.math` を書いた既存のプログラムはそのまま動く。

小数点以下の桁数は 0〜18。範囲外の桁数、NaN、無限大は `None` で、`to_fixed` と同じ条件である。

### 5. 追加した関数

どれも既存の関数はそのまま残す。

| モジュール | 追加 |
| --- | --- |
| `std.html` | `unescape` の数値文字参照。名前は `amp`・`lt`・`gt`・`quot`・`apos` |
| `std.binary` | `reader_bytes`、`to_cbor_bytes`、`from_cbor_bytes` |
| `std.protobuf` | `encode_fields_bytes`、`decode_fields_bytes`、`encode_message_bytes`、`decode_message_bytes`、`varint_to_bytes`、`bytes_field` |
| `std.session` | `sign_bytes`、`verify_bytes` |
| `std.exact` | `BigFloat` の `add_default`、`sub_default`、`mul_default`、`div_default`。精度は左右の大きい方、丸めは `HalfEven` |
| `std.expr` | `Expr.eval_map`。変数を `Map[String, F64]` で受け取る |
| `std.msgpack` | `object`。文字列のキーを持つ `Dict` を作る |

`std.compress` には `gzip_bytes` などがすでにあり、変更しない。

`html.unescape` は 1 回の走査で変換するので、`&amp;lt;` は `&lt;` になる。番号 0、サロゲート、U+10FFFF を超える番号は U+FFFD、128〜159 は windows-1252 の文字に読み替える。HTML の規格と同じである。`;` のない参照と、ほかの名前は元のまま残す。

`BigFloat` に演算子は加えない。精度と丸めが式から見えなくなるためである。

## 対象外

`format("{:.2}", x)` の `x` が非有限のときの表示は、まだターゲットの間でそろわない。Native と Wasm の検査は `compiler/lower.shiki` の `finite` が、Wasm の幅つきの書式は `compiler/compute_prelude.shiki` の `format_float` が行う。どちらも自己ホストコンパイラの一部なので、#1130 の残りとしてコンパイラの変更で直す。

## 検証

`crates/shiki-cli/tests/selfhost_practical_additions.rs` の `repeat_limits`、`float_cmp`、`html_unescape_references`、`bytes_forms_of_binary_modules`、`bigfloat_defaults_and_expression_maps`、`numpy_propagates_non_finite_values`、`exponential_notation` が、Interpreter、Native、JS、WasmGC で同じ出力を確かめる。Wasmtime があれば WASI 0.2 でも実行する。`numpy_broadcast.shiki` は 20 種類のビューの組を、要素を 1 つずつ読む参照実装と比べる。
