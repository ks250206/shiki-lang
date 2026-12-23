---
title: Wasm・Python・Rust から Shiki を呼ぶ
description: 測定値を補正するブラウザ用ライブラリ、WIT と Wasm コンポーネント、NumPy とテンソルを交換する Python・Rust バインディングを生成します。
---

測定値の処理を Shiki に書き、ブラウザや Python から関数として呼び出せます。ライブラリの入口はファイルに書いた `pub fn` です。`main` は不要です。リポジトリのルートで配布版の `shiki` を使います。`wit`・`component`・`browser` の生成には Rust ツールチェーンもネットワーク接続も不要です。Python・Rust・C# のネイティブバインディングを生成する場合は安定版 Rust とリンカーを用意してください。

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
mkdir -p out
shiki build examples/interop/calibration.shiki --target browser -o out/calibration.mjs
```

`out` に ES モジュールと `shiki-….wasm` ができます。2つを同じ場所に配信します。Wasm はホストから何もインポートしません。実行には Wasm GC・関数参照・例外処理に対応したブラウザが必要です。次のコードを同じディレクトリの HTML の `<script type="module">` に書き、HTTP 経由で開きます。

```js
import { instantiate, url } from "./calibration.mjs";

const response = await fetch(url);
if (!response.ok) throw new Error(response.statusText);
const api = instantiate(await response.arrayBuffer());
const samples = Float64Array.of(1.25, 2.5);
console.log(api.calibrate(samples, 0.25)); // Float64Array [1, 2.25]
console.log(api.combine(9007199254740993n, 1n)); // 9007199254740994n
```

`Int` と `I64` は符号付き64ビット範囲の `bigint` です。`F32` と `F64` は `number`、`Bool` は `boolean`、`String` は正しい Unicode 文字列です。数値配列は順に `BigInt64Array`、`Float32Array`、`Float64Array` に対応します。返った配列は次の呼び出し後も読めます。契約違反は `WebAssembly.RuntimeError` となり、次回は新しいインスタンスで実行します。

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

`--target component` は、この WIT の関数を公開するライブラリです。Shiki がブラウザ版と共通の Core Wasm と Canonical ABI の変換処理を直接生成し、コンポーネントを検証してから書き出します。WASI のコマンドを作るには `--target wasip2` を使います。実行には Wasm GC に対応したホストが必要です。Shiki の `Wit.call` は、[文字列の連結だけのライブラリ](../wit/)を除いて、このコンポーネントを実行できません。

ここでは Python 3.11 以降の仮想環境で Wasmtime と、次の例で使う NumPy を準備します。

```sh
python3 -m pip install wasmtime==51.0.0 numpy==2.3.5
(cd out && python3 ../examples/interop/run_component.py)
```

この例は正常な値、範囲外のエラー、`Option` の両方の場合を検査し、最後に `1.25` と表示します。呼び出し後はホストの `post_return` でゲスト側の戻り値領域を解放します。トラップしたインスタンスは破棄します。通常の `--target wasm` では従来どおり WASI Preview 1 のコマンドができます。

## 構造体と列挙型を受け渡す

`examples/interop/observations.shiki`では、観測所の番号を正の整数に限定します。測定値がない場合は `None` とし、ラベルには空でない文字列を使います。

```shiki
pub newtype Station = Int where self > 0

pub struct Reading {
  pub station: Station,
  pub label: String,
  pub value: Option[F64],
  invariant !label.is_empty()
}

pub enum Report {
  Pending,
  Observed(Array[Reading]),
  Rejected(Int, String),
}

pub fn relay(report: Report) -> Report {
  report
}
```

```sh
mkdir -p out
shiki build examples/interop/observations.shiki --target wit -o out/observations.wit
shiki build examples/interop/observations.shiki --target browser -o out/observations.mjs
shiki build examples/interop/observations.shiki --bindings python -o out/observations.py
shiki build examples/interop/observations.shiki --bindings rust -o out/observations.rs
```

WIT の `station` は `value: s64` を持つ `record`、`reading` は `station` と `label` と `value` を持つ `record` です。`report` は `variant` で、`observed` は `list<reading>`、`rejected` は `tuple<s64, string>` を伴います。

### ブラウザ

構造体の各フィールドをオブジェクトの同名のプロパティにします。`Option` は `null` または `{ tag: "some", value: ... }` です。`Result` のタグは `"ok"` と `"err"` で、自分で定義した列挙型は Shiki の綴りを使います。値のない場合は `value` を省き、複数の値がある場合は配列にまとめます。`Char` は Unicode スカラー値1個の文字列、文字列や構造体の配列は通常の JavaScript 配列です。

```js
import { instantiate, url } from "./observations.mjs";
const obs = instantiate(await (await fetch(url)).arrayBuffer());
const row = { station: { value: 5n }, label: "北", value: null };
console.log(obs.relay({ tag: "Observed", value: [row] }));
console.log(obs.review([])); // { tag: "err", value: "no readings" }
```

### Python

`out` で Python を実行します。構造体は frozen な dataclass、列挙型は `tag` と位置順の `values` を持つクラスです。`Option` は `None` または `Some(x)`、`Result` は `Ok(x)` または `Err(e)` として受け渡します。`Unit` は `None`、`Array` は `list` です。

```python
import observations as obs

row = obs.Reading(obs.Station(5), "北", obs.Some(2.5))
report = obs.Report.Observed([row])
assert obs.relay(report) == report
assert obs.review([row]) == obs.Ok(row)
assert obs.review([]) == obs.Err("no readings")
```

### Rust

生成したクレートを `observations` としてリンクします。構造体と列挙型は `api` モジュールで公開されます。外側の `Result` が呼び出しの成功・失敗を示します。

```rust
use observations::api::{Reading, Report, Station, relay, review};

let row = Reading { station: Station { value: 5 }, label: "北".into(), value: None };
let report = Report::Observed(vec![row.clone()]);
assert_eq!(relay(report.clone()).unwrap(), report);
assert_eq!(review(vec![row.clone()]).unwrap(), Ok(row));
```

どの形式でも、入力を Shiki に戻す際、入れ子の要素まで `where` と `invariant` を検査してから公開関数を呼びます。例えば観測所番号が 0 の場合と、`review` の事前条件に反して3件の観測を渡した場合は、Python の `RuntimeError`、Rust の外側の `Err`、Wasm のトラップになります。空の一覧に対する `review` の `Err("no readings")` は通常の戻り値です。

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

入口の公開関数は、型引数がなく、同期的で、効果を持たないものに限ります。名前は英小文字で始まる ASCII の `snake_case` にすると全形式で使えます。WIT では `_` を `-` に変換します。インポートしたモジュールの関数は公開されません。Wasm ライブラリの関数本体は、ホスト呼び出しなしで Core Wasm に変換できる範囲に限ります。テンソルや外部プロバイダへの依存は扱えません。[ADR 0336](https://github.com/ks250206/shiki-lang/blob/main/specification/0336-pure-shiki-canonical-abi-components.md) に詳細があります。

| 出力 | 主な境界型 |
| --- | --- |
| WIT・コンポーネント | 整数・浮動小数点数・`Bool`・`Char`・`String`・配列・タプル・`Map`・`Set`・`Option`・`Result`・構造体・列挙型 |
| ブラウザ | コンポーネントと同じ型 |
| [C#](../csharp/) | 数値・真偽値・文字・文字列・配列・タプル・`Map`・`Set`・構造体・列挙型・`Option`・`Result` |
| Python | コンポーネントの型と `Unit`、引数または戻り値として直接渡す固定形状のテンソル |
| Rust | コンポーネントの型と、引数または戻り値として直接渡す固定形状のテンソル |

型名とケース名は英大文字で始まる ASCII の `PascalCase`、フィールドは英小文字で始まる `snake_case` にします。入れ子は24段までで、再帰型、アフィン型、同名の型を異なる型引数で同時に公開する場合は対象外です。WIT では空の構造体も対象外です。戻り値なしの関数も使えます。未対応の公開型は `SHK-B001` でビルドを止めます。`--format json` を加えると生成ファイルと公開関数名を確認できます。

## 固定幅の数値とタプル

`(U8, I128)` は Python では `tuple[int, int]`、Rust では `(u8, i128)`、C# では `(byte, Int128)` です。Python で `U8` に 256 を渡すと呼び出し前に `OverflowError` になります。WIT の `I128` と `U128` は下位、上位の順の `tuple<u64, u64>` で、負数は2の補数で表します。

`F16` と `BF16` は Python の `float`、Rust と WIT の `f32`、C# の `float` で渡し、入力時に指定の精度に最近接偶数丸めします。`Map` はキーと値のペアの列、`Set` は要素の列で渡します。同じキーが複数あれば最後の値が残ります。[型の対応表（ADR 0330）](https://github.com/ks250206/shiki-lang/blob/main/specification/0330-cross-target-ffi-boundary-type-unification.md)も参照してください。
