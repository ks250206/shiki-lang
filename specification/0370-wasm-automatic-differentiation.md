# ADR 0370 — Wasm の自動微分は Core から Core への変換で生成する

- **状態** 採択
- **日付** 2026-12-24
- **対象** [#646](https://github.com/ks250206/shiki-lang/issues/646)（Epic [#634](https://github.com/ks250206/shiki-lang/issues/634)、Phase 15.2e）。`ad.*` の Core 命令と型は [ADR 0338](0338-core-ir-tensor-autodiff-and-stage2-gpu.md)、微分の意味は [ADR 0024](0024-autodiff.md)、Wasm の所有権は [ADR 0367](0367-wasm-core-lowering-and-ownership.md) に従う。

## 問題

`ad.grad` などの命令は Core まで下降するが、Wasm の emitter はどれも拒否していた。
Native は `native_codegen/ad.rs` でコールバックをアダプターに包み、記録と逆伝播を Rust で書いた
C ABI の実行時ライブラリに任せる。Wasm にはこの実行時ライブラリがない。

## 決定

最適化済みの Core を受け取り、`ad.*` を普通の関数呼び出しに置き換えた Core を返す変換
`compiler/ad.shiki` を置く。`wasmgc.object` が型表を作る前に 1 度だけ呼ぶため、`wasm-gc`、
`wasm`（wasip1）、`wasip2` の 3 つが同じ結果を使う。微分則とテープは Shiki で書いた
`compiler/ad_runtime.shiki` を同じ lowering に通し、使うプログラムにだけ連結する。

微分しないプログラムでは、変換は入力をそのまま返す。公開の API、`features.Features`、
Core の wire 形式、ABI の版、Stage 0 の凍結ファイルは変えない。`ad.*` はもともと無条件に
Core になるので、ADR 0367 が候補に挙げた `Language` のフィールドも加えない。

### 比較した案

| 案 | 利点 | 採らなかった理由 |
| --- | --- | --- |
| **Core から Core への変換（採用）** | 分岐、ループ、クロージャー、`defer`、トラップの位置を既存の emitter がそのまま扱う。微分則を Shiki で書ける。二階微分も同じ変換で済む | — |
| Wasm 専用の emitter に記録の命令を足す | Core を変えない | F64 の表現が微分の内外で変わり、配列、ADT、クロージャーの全命令に 2 通りの生成が要る |
| Native と同じく実行中のテープを大域変数に置き、F64 に番号を埋め込む | 変換が小さい | トラップの後に古いテープが残る。NaN の値と番号を区別できない。GC の参照を線形メモリの番号で管理することになる |
| Native も同時に新しい変換へ移す | 実装が 1 つになる | Native の結果と速度が変わる危険がある。Native は Cranelift 側の記録と GPU のテープを共有しており、本 Issue の範囲を超える |

Native の経路は変更しない。

## 変換

微分されるコールバックから到達できる関数ごとに、追跡用の写しを 1 つ作る。元の関数は残すので、
微分の外の実行は遅くならない。

| 元の型 | 追跡用の型 |
| --- | --- |
| `F64` | `AdScalar { value, node }`。`node` が -1 なら定数 |
| `Tensor[_, …]` | `AdTensor { data, nodes }`。`nodes` が空なら定数 |
| `fn(A) -> R` | `fn(T(A), AdTape) -> T(R)` |
| 上を含む配列、ADT、`dyn Trait` | 要素を置き換えた型。必要な宣言だけ複製する |
| その他（`Int`、`Bool`、`String`、`F32` など） | そのまま |

型の置き換えは一様なので、レコード、`match`、配列、ループなどの命令は変えずに写せる。変えるのは
F64 と Tensor の演算、比較、定数、関数の呼び出しと生成だけである。

- **捕捉した値** はコールバックに入るときに定数へ持ち上げる。勾配は引数だけに流れる。入れ子の微分では、外側で追跡中の捕捉値を外側のノードのまま使うので、`x.grad(fn(y) { x * y })` を外側から微分できる。
- **関数値** が微分のコールバックになりうるときは、クロージャーの `struct` に 3 つ目のフィールドとして「環境から追跡用の写しを作る関数」を持たせる。対象は、その型の値が実際に微分へ渡る関数型だけで、ほかのクロージャーの形は変わらない。
- **到達しない元の本体** は `unreachable` に置き換える。微分だけが使うコールバックの元の本体を生成しないため、微分の外では未対応の演算を含んでいてもビルドできる。

emitter だけが知る補助命令は `ad.buffer`（ゼロの配列）、`ad.set`（その場の書き込み）、
`ad.lift`（関数値の写し）の 3 つで、変換より前の Core には現れない。`ad.set` が書く配列は、
実行時関数が自分で確保し、書き終えるまで外へ渡さないものに限る。

## 対象の演算

| 命令 | 状態 |
| --- | --- |
| `ad.grad`、`ad.value_and_grad` | 対応。入力は F64、`Array[F64]`、F64 と F32 の Tensor、それらのタプルと構造体 |
| `ad.hvp`、`ad.second_derivative` | 対応。前進方向の微分を記録と同時に計算する |
| 微分の中の `ad.grad`、`ad.value_and_grad` | 対応。2 階まで。3 階はエラーの値 |
| `ad.stop_gradient`、`tensor.stop_gradient` | 対応。F64 の `stop_gradient` は本 ADR で Core の命令にした。使うのは Wasm だけで、Native の lowering は従来どおり拒否する |

微分の中の演算は次のとおり。

| 種類 | 命令 |
| --- | --- |
| 微分する F64 | `add` `sub` `mul` `div` `neg` `abs` `sqrt` `exp` `ln` `sin` `cos` `tan` `asin` `acos` `atan` `atan2` `sinh` `cosh` `tanh` `log2` `log10` `pow` `powi` `hypot` `min` `max`、`clamp` |
| 定数として扱う F64 | `floor` `ceil` `round` `trunc` `signum`、比較、`is_nan` などの述語 |
| 微分する Tensor | 構築（`from_array` `zeros` `ones` `filled`）、`item` `data` `shape` `reshape` `transpose`、四則、スカラーとの四則、`neg` `relu` `tanh` `exp` `log` `sqrt`、`matmul` `add_bias` `map`、`sum` `mean` `max` `row_sum` `row_mean` `row_max` `softmax` |
| 使うとエラーの値 | 文字列化、`Int` への変換、剰余、`recip` や `copysign` などプレリュードの F64 メソッド |
| ビルドで拒否 | `tensor.solve`、`tensor.least_squares`、`tensor.mul_add` などの融合演算、F16・BF16 の Tensor、エフェクトハンドラー、捕捉した trait オブジェクト |

エラーの文言、微分できない点の判定、上限（入力 65,536、演算 262,144、保存する数 1,048,576）は
インタプリタに合わせる。F32 の Tensor は値も勾配も演算ごとに F32 へ丸める。

## テープの所有権とメモリ

テープ `AdTape` は GC の `struct` で、追跡用の関数の**最後の引数**として渡す。大域変数、線形メモリ、
ホストのハンドルには置かない。演算は直前の演算への参照を持つ単方向のリストで、循環を作らない。

- `grad` が返ると、テープへの参照は呼び出しのフレームとともになくなる。結果は普通の数だけで、テープを参照しない。
- コールバックの中でトラップすると、例外がフレームを巻き戻し、テープへの参照も消える。実行中の `defer` が別の微分を始めても新しいテープを使うので、前の状態は見えない。後始末の命令も不要である。
- 1 つのテープの大きさは上の上限で決まる。繰り返しは最大でも「1 回分のテープと GC の回収前のごみ」で動く。
- 入れ子の微分は自分のテープを持ち、終わるときに外側のテープへ演算を 1 つだけ残す。

実行時関数（`<autodiff>::ad_*`）はトラップも深い再帰もしないため、呼び出しの深さを数えない。
利用者の関数とコールバックは従来どおり数え、トラップの位置と呼び出し履歴も元の式を指す。

## ほかの経路との差

- 変換は最適化の後に行う。結果に使わない演算は先に消えることがあり、その演算だけが原因のエラーは起きない。値に直した単位付きの数も同じ理由で微分できる。インタプリタの既定の経路も Core を使う場合は同じ結果になる。
- `fft` と `ifft` はプレリュードの Shiki の関数なので、Core を使うインタプリタと Native と同様に中の演算を微分する。従来の評価器はエラーの値を返す。
- 超越関数は Wasm の emitter の実装を使うため、最後の桁がインタプリタと異なることがある。試験は相対誤差 1e-10 で比べる。
- 微分の外で `tanh` `asin` `log10` などを使うと、同じプログラムに微分があるときに限り `ad_runtime` の値の関数で計算する。損失の値を微分の外でも求められるようにするためで、微分のないプログラムでの対応は変えない。
- Native の Core 経路の対象は F64 と `Array[F64]` だけで、Tensor、入れ子、`second_derivative`、`stop_gradient` を拒否し、`signum` はエラーの値にする。Wasm はこれらをインタプリタに合わせる。Native が扱う残りの微分則では、`wasm` と Native の値が一致することを手元で確かめた。
- 微分の**外**の Tensor の演算は emitter の対応に従う。[#645](https://github.com/ks250206/shiki-lang/issues/645) の実装を含まない版では、`p - g * 0.1` のような更新を Wasm でビルドできない。

## 検証

`crates/shiki-cli/tests/wasip2/autodiff.rs` が `wasm-gc`、`wasm`、`wasip2` の結果をインタプリタと比べる。
試料は自分の中でも中心差分と照合する。

- スカラーの全微分則の 1 階と 2 階、捕捉、分岐、ループ、再帰、タプルと構造体、エラーの値
- `hvp`、二階微分、入れ子、外側の値の捕捉
- Tensor の損失と `examples/tensor_grad.shiki`、`examples/curvature.shiki`
- コールバック（1 段と 2 段）の途中のトラップの後に、`defer` の中で行う微分
- 64 MiB の上限の下での 360 回の微分と、テープの上限
