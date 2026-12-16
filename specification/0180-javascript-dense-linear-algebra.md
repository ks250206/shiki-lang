# ADR 0180 — JavaScript で密行列の分解と `Linear.*` をインタプリタと同じ浮動小数点数で計算する

採用。対象は JavaScript の出力（`crates/shiki-cli/src/backend/javascript`）。言語の意味、構文、予約語、演算子、prelude の名前、ほかのターゲットは変えない。Issue #221 の残りのうち、線形代数に対応する。

```shiki
fn main() -> Result[Unit, String] effects { Console } {
  let a = Tensor[F64, 2, 2]([2.0, 1.0, 1.0, 3.0])
  println(a.eigh()?)
  println(Linear.eig(2, [0.0, -1.0, 1.0, 0.0], false)?)
  println(Linear.solve([2, 2], [2.0, 1.0, 1.0, 3.0], [2], [3.0, 5.0])?)
  Ok(())
}
```

```text title="実行結果（インタプリタと JavaScript で同じ）"
(Tensor[F64, 2] [1.381966011250105, 3.6180339887498945], Tensor[F64, 2, 2] [0.8506508083520399, 0.5257311121191335, -0.5257311121191335, 0.8506508083520399])
([0, 0], [1, -1], [], [])
[0.7999999999999998, 1.4000000000000001]
```

## 背景

テンソルの `inverse`・`determinant`・`lu`・`cholesky`・`eigh`・`svd` と、`std.linalg`・`std.numpy` が使う `Linear.solve`・`Linear.least_squares`・`Linear.svd`・`Linear.eig` は、JavaScript では `SHK-B001` だった。固有値や特異値は計算の手順で末尾の桁が変わるため、一般的な数値計算ライブラリでは結果がインタプリタと一致しない。

## 決定

- `linalg.mjs` に、インタプリタの `linear.rs` の手順をそのまま移植する。行列式は仮数と指数を分けて保つ消去、LU は部分ピボット、Cholesky、`eigh` は巡回 Jacobi 法（64 掃引）、`svd` は片側 Jacobi 法、`Linear.eig` は平衡化・Householder による Hessenberg 化・Francis の二重シフト QR・Schur 形からの後退代入で、加算の順序・スケーリング・収束判定・符号の決め方・固有値の並べ方まで同じにする。`hypot` は既存の `fmHypot`（musl の移植）を使う。`inverse` と `Linear.solve`・`Linear.least_squares` は既存の列ピボット付き Householder QR（`science.mjs` の `solve`）を使う。
- 入力の検査とエラーの文言（`expected 1..262144 rows or columns`、`invalid size or index`、`linear algebra input limit exceeded`、`invalid matrix dimensions`、`invalid matrix or right-hand side shape`、`expected rank-two coefficient matrix`、`non-finite linear algebra result`、`rank-deficient linear system`、`expected a symmetric matrix`、`Jacobi iteration did not converge`、`QR eigenvalue iteration did not converge`）と、`F16`・`BF16`・`F32` の丸めと許容誤差はインタプリタの `standard/discrete.rs` と `linear.rs` と同じにする。

## 制限

疎行列の `Linear.*`（`Linear.csr`・`Linear.cg`・`Linear.sparse_lu` など、`std.sparse` や `std.pde` が使うもの）と、`Complex` を返す `std.linalg.eig`・`eigvals`（JavaScript は複素数の型に未対応）は、引き続き `SHK-B001` になる。

## 互換性

これまで `SHK-B001` だったプログラムが JavaScript でビルドできるようになる。ほかのターゲットの出力は変わらない。`shiki compat` の結果は変わらない。

## 試験

適合試験 `tensor-factorizations` と `std-linalg-dense`（大きさ 1〜24 の乱数の行列、`1e-200` と `1e200` の倍率、複素共役の固有値、欠陥行列、零行列、入力の誤り）を、インタプリタ・ネイティブ・WASM と JavaScript で照合する。開発時には、40×40 までの行列でも固有値・固有ベクトルのビットの一致を確かめた。
