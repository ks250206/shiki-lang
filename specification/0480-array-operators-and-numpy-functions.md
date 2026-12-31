# ADR 0480 — `NDArray` と `linalg.Matrix` の演算子、`a[(i, j)]`、`std.numpy` の関数の追加

- **状態** 採択
- **日付** 2026-12-31
- **対象** [#1161](https://github.com/ks250206/shiki-lang/issues/1161)
- **関連** [ADR 0104](0104-standard-traits-and-derive.md)、[ADR 0145](0145-tensor-scalar-operators.md)、[ADR 0473](0473-blocked-dense-kernels-and-accuracy.md)、[ADR 0475](0475-non-finite-arrays-and-float-order.md)

## 背景

`(a - mean) / sd * 2.0 + 1.0` を `NDArray` で計算するには、関数呼び出しを 5 つ入れ子にし、定数ごとに要素が 1 つの配列を作る必要があった。`Tensor` にある演算子が `NDArray` と `linalg.Matrix` にはなく、`std`、`concat` などの関数もなかった。

## 決定

すべて標準ライブラリの Shiki のコードで実装する。コンパイラ、ランタイム、ABI は変えない。

### 1. 演算子は、形が合わなければ実行時エラーにする

`Tensor` は形を型で検査するが、`NDArray` と `Matrix` の形は実行時に決まる。演算子が `Result` を返すと式をつなげられないので、`SHK-R012` で停止する。

| 書き方 | `NDArray` | `Matrix` | 形が合わないとき |
| --- | --- | --- | --- |
| `a + b`、`a - b`、`a * b`、`a / b` | ブロードキャストする | 同じ形だけ | 停止 |
| `a.add(b)`、`a.sub(b)`、`a.mul(b)`、`a.div(b)` | 同上 | 同上 | `Err` |
| `np.add` など | 同上 | — | `Err` |
| `a + 1.0`、`a - 1.0`、`a * 2.0`、`a / 2.0`、`-a` | できる | できる | 起きない |
| `1.0 + a`、`2.0 * a` | できる | できる | 起きない |

- `*` は `Tensor` と同じく要素ごとの積である。行列積は `matmul` を使う。
- スカラーを左に置けるのは `+` と `*` だけで、ADR 0145 の規則に合わせる。
- 値を理由に停止することはない。0 での除算などは ADR 0475 のとおり IEEE 754 の結果になる。

### 2. 添字は `a[(i, j)]` と書く

`Index[(Int, Int)]` を `NDArray` と `Matrix` に実装する。範囲外の添字と、2 階でない `NDArray` は実行時エラーになる。`Err` や `None` で受け取るには `a.at([i, j])` と `m.get(i, j)` を使う。

- `a[i, j]` は書けない。角括弧の中のカンマの並びは、構文解析器が型引数の並びとして読み、型検査が `SHK-T002` で拒否する。
- `Tensor` には実装できない。組み込みの型に標準ライブラリから実装できるのは、二項演算と変換のトレイトだけである（ADR 0104、ADR 0174）。`np.NDArray.from_tensor(t)?[(i, j)]` か `t.data()[i * cols + j]` を使う。

どちらもコンパイラの変更が要るので、ここでは扱わない。

### 3. 関数

| 関数 | 決めたこと |
| --- | --- |
| `var`、`std` | 要素数で割る（NumPy の既定の `ddof = 0`）。`var_with`、`std_with` は `ddof` を受け取る。平均を求めてから偏差を足し、平均の丸め誤差を引く。二乗和があふれたら、2^-600 倍して計算し直す。`std` は二乗和が小さすぎるときも 2^600 倍して計算し直す |
| `log` | 0 は負の無限大、負の数は NaN |
| `where_else(condition, x, y)` | 0 以外を真とする。NaN も真。3 つともブロードキャストする |
| `concat`、`stack` | 軸は負の値も取る。空のリストは `Err`。結果の大きさは、ビューをコピーする前に調べる |
| `cumsum` | `None` は行優先に並べた 1 次元、軸を指定すると元の形 |
| `arange` | `stop` は決して含まない。要素は `start + i * step` で、丸めた値が `stop` に届かないものをすべて含む |
| `linspace` | 両端は指定した値そのもの。1 点なら `start` |

`where` は Shiki の予約語で、関数名にできない。`select` は軸の選択に使っているので、`where_else` とした。

NumPy の `arange(1, 1.3, 0.1)` は丸め誤差のために 1.3 を含むが、ここでは含まない。

### 4. `argmax` は変えず、`Int` を返す関数を加える

`argmax` は軸ごとの位置を `NDArray` で返すので、要素は F64 になる。戻り値の型を変えると既存のプログラムが壊れる。そこで `argmin` と、`Int` を返す `argmax_index`、`argmin_index`、`argmax_indices`、`argmin_indices` を加える。

### 5. 変換と上限

- `NDArray` に `from_tensor1`、`to_tensor1`、`from_tensor3`、`to_tensor3` を加える。
- `sparse.from_dense(rows, cols, data)` と `CSR.to_dense()` を加える。行優先の `Array[F64]` を介するので、`std.sparse` はほかのモジュールを読み込まない。
- `lu`、`solve`、`det`、`inv`、`cholesky` は、`Matrix` と同じ 1,048,576 要素（1,024 × 1,024）まで扱う。256 × 256 を超える LU は、Native でも専用カーネルではなく Shiki のコードで計算する。結果のビットは変わらない。
- `qr`、固有値、SVD の上限は 65,536 要素のままにする。反復や作業領域が大きいので、別に検討する。`least_squares` には、もともとこの上限がない。

行列を表す 5 つの型は統合しない。

## 検証

`crates/shiki-cli/tests/numeric_targets.rs` の `array_operators_and_functions`、`array_operators_trap_on_a_mismatch`、`tensors_convert_to_arrays_of_every_rank`、`sparse_matrices_convert_to_dense_and_back` が、Interpreter、Native、JS、WasmGC、WASI で確かめる。
