---
title: Wasm・Python・Rust から Shiki を呼ぶ
description: 測定値を補正するブラウザ用ライブラリ、WIT と Wasm コンポーネント、NumPy とテンソルを交換する Python・Rust バインディングを生成します。
---

測定値の処理を Shiki に書き、ブラウザや Python から関数として呼び出せます。ライブラリの入口はファイルに書いた `pub fn` です。`main` は不要です。ここではリポジトリのルートで、ネイティブ版の `shiki` と Rust の安定版を使います。

## ブラウザで測定値を補正する

`examples/interop/calibration.shiki` の次の関数は、測定値から一定のずれを引きます。`correct` はライブラリの内部だけで使えます。

```shiki
fn correct(x: F64, bias: F64) -> F64 {
  x - bias
}

pub fn calibrate(samples: Array[F64], bias: F64) -> Array[F64] {
  samples.iter().map(fn(x: F64) { correct(x, bias) }).collect()
}
```

```sh
rustup target add wasm32-unknown-unknown
mkdir -p out
shiki build examples/interop/calibration.shiki --target browser -o out/calibration.mjs
```

`out` に ES モジュールと `shiki-….wasm` ができます。2つを同じ場所に配信します。次のコードを同じディレクトリの HTML の `<script type="module">` に書き、HTTP 経由で開きます。

```js
import { instantiate, url } from "./calibration.mjs";

const response = await fetch(url);
if (!response.ok) throw new Error(response.statusText);
const api = instantiate(await response.arrayBuffer());
const samples = Float64Array.of(1.25, 2.5);
console.log(api.calibrate(samples, 0.25)); // Float64Array [1, 2.25]
console.log(api.combine(9007199254740993n, 1n)); // 9007199254740994n
```

`Int` と `I64` は符号付き64ビット範囲の `bigint` です。`F32` と `F64` は `number`、`Bool` は `boolean`、`String` は正しい Unicode 文字列です。数値配列は順に `BigInt64Array`、`Float32Array`、`Float64Array` に対応します。返った配列は次の呼び出し後も読めます。引数は最大16個で、文字列と配列はそれぞれ2個分です。契約違反は `WebAssembly.RuntimeError` となり、次回は新しいインスタンスで実行します。

Node.js 24 でも同じモジュールを試せます。

```sh
cp examples/interop/run_browser.mjs out/
node out/run_browser.mjs
```

## WIT を確認してコンポーネントを実行する

`reading.shiki` の `reading` は、指定した位置の測定値を返します。範囲外なら `Err` で理由を伝えます。

```sh
shiki build examples/interop/reading.shiki --target wit -o out/reading.wit
shiki build examples/interop/reading.shiki --target component -o out/reading.wasm
```

`reading.wit` には、引数や戻り値の型が次のように出ます。

```text
package shiki:library;

world library {
  export reading: func(index: s64, samples: list<f64>) -> result<f64, string>;
  export fallback: func(value: option<s64>, default-value: s64) -> s64;
  export readings: func(indices: list<s64>, samples: list<f64>) -> list<option<f64>>;
}
```

`--target component` は Component Model に対応したホストから呼ぶ形式です。ここでは Python 3.11 以降の仮想環境で Wasmtime と、次の例で使う NumPy を準備します。

```sh
python3 -m pip install wasmtime==51.0.0 numpy==2.3.5
(cd out && python3 ../examples/interop/run_component.py)
```

この例は正常な値、範囲外のエラー、`Option` の両方の場合を検査し、最後に `1.25` と表示します。呼び出し後はホストの `post_return` でゲスト側の戻り値領域を解放します。トラップしたインスタンスは破棄します。通常の `--target wasm` では従来どおり WASI Preview 1 のコマンドができます。

## NumPy から行列を渡す

`examples/interop/tensor.shiki` の `gram` は、行列とその転置の積を計算します。

```shiki
pub fn gram(x: Tensor[F64, 2, 3]) -> Tensor[F64, 2, 2] {
  x.matmul(x.transpose())
}
```

```sh
shiki build examples/interop/tensor.shiki --bindings python -o out/tensor.py
cp examples/interop/run_python.py out/
python3 out/run_python.py
```

生成した `tensor.py` と共有ライブラリを同じディレクトリに置きます。次のように使えます。

```python
import numpy as np
from tensor import gram

x = np.arange(1, 7, dtype=np.float64).reshape(2, 3)
y = gram(x)
print(y)
# [[14. 32.]
#  [32. 77.]]
```

`gram(x.T)` のように形状やメモリ配置が変わるとエラーになります。必要なら `np.ascontiguousarray` で連続した配列に変換し、形状と型を確認します。Shiki の `requires` も毎回検査され、違反は `SHK-R004` を含む `RuntimeError` になります。

## Rust から同じテンソル関数を呼ぶ

```sh
shiki build examples/interop/tensor.shiki --bindings rust -o out/tensor.rs
rustc --edition=2024 --crate-type=rlib out/tensor.rs -o out/libtensor.rlib
rustc --edition=2024 examples/interop/run_rust.rs --extern tensor=out/libtensor.rlib -o out/run_rust
out/run_rust
```

生成したクレートの `tensor::api::gram` は `tensor::dlpack::Tensor` を引数に取ります。戻り値の外側の `Result` が契約違反や型・形状の不一致を伝えます。Shiki の関数自体が `Result` を返す場合、その値は内側に残ります。コンパイルには Rust 標準の `panic=unwind` を使います。

### DLPack の所有権

Python と Rust のテンソル連携は、同期済みの CPU デバイス `(1, 0)`、`F32` または `F64`、オフセット 0 の行優先連続配置に対応します。次元数は1〜8で、要素数の上限は1,048,576です。

- 信頼できる提供元だけを使います。DLPack には生ポインターが含まれます。外部の入力を借りている間は変更せず、Shiki に渡す時点で値をコピーします。
- `Tensor::into_dlpack` はバッファの所有権を移します。Rust の受け手は最後の参照を使い終えた時点で `deleter` を1回だけ呼びます。`run_rust.rs` でその手順を確認できます。
- Python は NumPy が出力バッファを共有し、最後のビューを破棄したときに解放します。出力は読み取り専用の場合があります。`F32` は出力時に内部表現から変換します。

## 公開できる範囲

入口の公開関数は、型引数がなく、同期的で、効果を持たないものに限ります。名前は英小文字で始まる ASCII の `snake_case` にすると全形式で使えます。WIT では `_` を `-` に変換します。インポートしたモジュールの関数は公開されません。非同期関数や Cargo の追加実行時機能を含むプログラムは対象外です。

| 出力 | 主な境界型 |
| --- | --- |
| WIT・コンポーネント | `Int`・`I64`・`F32`・`F64`・`Bool`・`Char`・`String`・`Array`・`Option`・`Result` |
| ブラウザ | 数値・真偽値・文字列・数値配列 |
| [C#](../csharp/) | 数値・真偽値・文字・文字列・数値配列 |
| Python | 数値・真偽値・固定形状のテンソル |
| Rust | コンポーネントの型と、引数または戻り値として直接渡す固定形状のテンソル |

戻り値なしの関数も使えます。未対応の公開型は `SHK-B001` でビルドを止めます。`--format json` を加えると生成ファイルと公開関数名を確認できます。
