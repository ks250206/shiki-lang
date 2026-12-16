# ADR 0184 — JavaScript で自動微分を動かし、結果をインタプリタとビット単位で揃える

採用。[ADR 0165](0165-tensor-map-and-structured-gradients.md) のうち「JavaScript は `grad` を持たないので、構造体とタプルの `grad`・`value_and_grad`・`hvp` はビルド時に `SHK-B001` とする」という項を置き換える。微分の規則・上限・エラーの文言（[ADR 0145](0145-tensor-scalar-operators.md) と ADR 0165、`crates/shiki-interpreter/src/autodiff.rs`）は変えない。新しい構文や API は追加しない。

## 背景

`grad`・`value_and_grad`・`hvp`・`second_derivative` は、インタプリタ・ネイティブ・WASM では `F64`、`Array[F64]`、テンソルと、それらを入れた構造体・タプルを微分できるが、`--target js` ではすべて呼び出し位置の `SHK-B001` だった（#222 の最後の項目）。JavaScript の出力は `F64` を JavaScript の数値として扱い、演算子をそのまま `+` や `*` に下ろすため、微分に必要な値の追跡ができなかった。

インタプリタは逆伝播のテープを使う。追跡中の `F64` は値とテープ上の番号を持ち、四則演算・数学関数・比較・テンソルの演算が、それぞれ局所微分をテープに記録する。二階微分（`hvp`・`second_derivative`）は方向微分を前向きに運び（forward-over-reverse）、入れ子の `grad` は内側のテープを外側のテープに 1 つの演算として埋め込む。テープの長さ（262,144 演算）、入力の要素数（65,536）、保存するオペランドの総数（1,048,576）に上限があり、超えると `Err("gradient tape limit exceeded")` などの決まった文言を返す。

## 決定

- 新しい実行時ライブラリ `autodiff.mjs` に、`autodiff.rs` のテープを移植する。スカラー演算・行列積・テンソルのカーネル（要素ごとの演算・行ごとの縮約・ソフトマックス）・入れ子の `grad` の 4 種類の記録、方向微分、局所微分と二階の変化の式、上限とエラーの文言、構造体のフィールドを名前のバイト順に並べる規則まで、インタプリタと同じ順序・同じ式で計算する。浮動小数点数の丸めの順序を変えないためである。
- 追跡中の `F64` は `AdTracked`（値とテープ上の番号）、追跡中のテンソルは要素ごとの番号（定数は -1）を持つ。`autodiff.mjs` は実行時ライブラリの演算子とメソッド（`binary`・`negate`・`method`・`equal`・`compare`・`showValue`・`rounded`・`construct`・`scientificBinary`・`scientificMethod`・`tensorMap` など）を、追跡中の値を扱う関数で置き換える。微分の外（テープがないとき）は元の関数をそのまま呼ぶ。
- `autodiff.mjs` は、`grad` などを呼ぶプログラムにだけ、ほかの実行時ライブラリの後に含める。そのようなプログラムは 2 回目の下ろしで `F64` の演算子（`+ - * / %`、比較、複合代入）を `adAdd(a, b, 位置)` のような小さな関数にする。2 つの引数が数値なら JavaScript の演算子で計算し、追跡中の値なら `binary` を通る。微分しないプログラムの出力は変わらない。
- インタプリタが追跡を外す演算（`to_string`、`format`、`F32` などへの変換、`solve`、`to_csv`、`Json.encode` など）は、インタプリタと同じく `Err("unsupported operation on a differentiated F64; use stop_gradient() to detach")` にする。追跡中の値が置き換えていない経路で数値として使われた場合も、`Symbol.toPrimitive` で同じ失敗として記録する。`floor`・`round`・`signum` などの段差の関数と `is_nan`・`total_cmp` などの問い合わせはインタプリタと同じく失敗にしない。
- テンソルのメソッド `exp`・`sqrt`・`softmax`・`max`・`row_sum`・`row_mean`・`row_max` を JavaScript にも下ろす。`science.mjs` の `tensorKernel` は `tensor.rs` の CPU カーネルの移植で、総和は -0 から始め、`max` は Rust の `f64::max` と同じく NaN を飛ばし、等しい値（0 の後の -0）では後の要素を採る。F32・F16・BF16 のテンソルは、インタプリタと同じ位置で各精度に丸める。
- 行列積は各要素を内側の添字の順に +0 から足す。`science.rs` の `matmul` と同じ順序なので、1 要素ずつレジスタに足しても結果は同じである。逆伝播の dA = G Bᵀ と dB = Aᵀ G は転置を作らず、転置した積と同じ順序で同じ積を足す。

## 影響

- `F64`、`Array[F64]`、テンソル（F64・F32・F16・BF16）、それらを入れた構造体とタプルの `grad`・`value_and_grad`・`hvp` と `F64` の `second_derivative` が JavaScript で使え、値・`Err` の文言・テープの上限がインタプリタとビット単位で一致する。インタプリタの `crates/shiki-interpreter/tests/autodiff.rs` の 53 個のプログラム、`crates/shiki-cli/tests/science.rs` の 12 個のテンソルのプログラム（4 つの精度）で照合した。
- 複素数と FFT は微分の有無によらず JavaScript では `SHK-B001` のままである。インタプリタで `Complex` や `fft` を通る微分を含むプログラムは、JavaScript ではビルドできない。
- 微分するプログラムでは `F64` の演算子が関数呼び出しになる。2,000 万回の `F64` の演算のループは 0.28 秒から 0.42 秒になった（Node.js 22）。
- 64×16→32→4 の多層パーセプトロン（tanh・ソフトマックス、構造体のパラメータ、`value_and_grad` で 2,000 回更新）は、JavaScript が 1.6 秒ほど、リリースビルドのインタプリタが 0.35〜0.5 秒である。テープは演算の数に比例し、随伴は `Float64Array` に持つ。4 万演算のスカラーのテープは 0.15 秒（インタプリタは 0.03 秒）で、8 万演算でも時間はほぼ比例する。
- インタプリタと同じく、`add_bias` と `Tensor.map` は要素ごとのスカラー演算として記録するため、大きなテンソルではテープの上限に早く達する。

## 試験

- `tests/conformance/autodiff-parity.shiki`: スカラーの規則（`powi`・`pow`・`atan2`・`hypot`・三角関数・双曲線関数・対数）、分岐・ループ・再帰・クロージャー・ジェネリック関数、配列の並べ替えと検索、構造体・タプル、表示と変換による失敗、二階微分と `hvp`、F32・F16・BF16 のテンソルのカーネル・行列積・入れ子の `grad`、`max` の ±0、`Vector`・`Matrix` の `dot`・`norm`・`mul_vec`、テープの上限と入力の要素数の上限を、4 ターゲットで照合する。
- `javascript.rs` の `compare_execution_and_trap_spans` に `struct-grad`・`tensor-scalar-grad`・`autodiff-parity` と、`examples/autodiff/main`・`tensor_grad`・`curvature`・`neural/main`・`classification` を加え、JavaScript の出力・エラー・終了コードをインタプリタと照合する。
