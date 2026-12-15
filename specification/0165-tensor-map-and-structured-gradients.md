# ADR 0165 — テンソルの `map` と、構造体・タプルのパラメータの微分

採用。対象はインタープリター（同期・非同期）、ネイティブ AOT、WASM AOT、JavaScript（`map` のみ）、型検査と自動微分。新しい構文、予約語、演算子は追加しない。`Tensor.map` を追加し、`grad`・`value_and_grad`・`hvp` の受け手に構造体とタプルを許す。

```shiki
struct Params {
  w: Tensor[F64, 2],
  b: F64,
}

fn loss(p: Params) -> F64 {
  let x = Tensor[F64, 2]([1.0, 2.0])
  let h = (p.w * x).map(fn(v: F64) { v * v })
  h.sum() + p.b * p.b
}

fn main() effects { Console } {
  let p = Params { w: Tensor[F64, 2]([0.5, -1.0]), b: 3.0 }
  match p.value_and_grad(loss) {
    Ok((value, g)) => println((value, g.w.data(), g.b)),
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
(13.25, [1, -8], 6)
```

## 背景

issue #222 は、テンソルの要素に任意の関数を適用する `map` がないこと、重みとバイアスのように複数のパラメータを持つモデルを丸ごと微分できないことを挙げた。[ADR 0145](0145-tensor-scalar-operators.md) はテンソルとスカラーの演算を追加し、この 2 点を対象外とした。パラメータごとに `grad` を呼ぶと損失関数をパラメータの数だけ評価し、パラメータを配列に詰め直すコードも要る。

## 決定

- **`t.map(f)`**: `Tensor[D, ...]`（記号の形状を含む）の各要素に純粋な `fn(F64) -> F64` を適用し、同じ型のテンソルを返す。結果は精度 `D` に丸める。要素の順序は `data()` と同じ。自動微分の対象のテンソルでは、関数を要素ごとに記録し、勾配も要素ごとに伝える。
- **構造体とタプルのパラメータ**: 受け手が構造体またはタプルで、その葉が `F64`・`Array[F64]`・テンソル（入れ子の構造体とタプルを含む）なら、`x.grad(loss)`、`x.value_and_grad(loss)`、`x.hvp(loss, v)` を呼べる。`loss` は `fn(T) -> F64`、勾配は `T` と同じ型で、各葉の位置にその葉の偏微分が入る。`hvp` の方向 `v` も `T` 型。
- **葉の並び**: テープの入力は、構造体のフィールドを名前順、タプルを位置順にたどった葉を連結したもの。勾配はこの並びから同じ形の値に組み立て直す。入力の要素数の上限（65,536）、非有限値の拒否、テンソルの精度への丸めの検査は葉ごとに従来の `grad` と同じ。
- **拒否する型**（`SHK-T009`）: 不変条件を持つ構造体（勾配は不変条件を満たすとは限らない）、アフィン構造体、呼び出し位置から見えないフィールドを持つ構造体、`F64`・`Array[F64]`・テンソル以外の葉（`Int`、`String`、`Array[Int]` など）。メッセージは理由（`B contains String` など）を示す。同じ名前のフィールドを持つ構造体では、`x.grad(...)` は従来どおりフィールドの関数の呼び出し。
- **入れ子の微分**: 構造体の微分の中で別の `grad` を呼べる（内側の微分は 2 階微分として記録する）。`hvp` と同じく 2 階までである。

## 実装

- 型検査（`check/gradient.rs`）は受け手の型を葉までたどって検査し、`grad` などの型を組み立てる。
- `autodiff.rs` の `differentiate` は受け手の値を葉（`Leaf`）に平坦化してテープに記録し、勾配を `rebuild` で元の形に戻す。ネイティブと WASM は同じ `operations.rs` を使う。
- `Tensor.map` は `operations.rs` で要素ごとに関数を呼び、`science.rs` の `with_elements` で同じ型のテンソルを作る。JavaScript は `science.mjs` の `tensorMap`。
- JavaScript は従来どおり `grad` を持たないので、構造体とタプルの `grad`・`value_and_grad`・`hvp` はビルド時に呼び出し位置の `SHK-B001` とする。`map` は 4 ターゲットで使える。

## 対象外とした項目

- **任意の型の葉**: `Map[String, F64]` や列挙型の葉は、勾配の形（キーの集合、列挙子）が値ごとに変わるので扱わない。
- **`map` の関数の型**: `fn(F64) -> F64` に限り、結果の精度は入力と同じ。要素の型や精度を変える `map` は追加しない。

## 互換性

既存のプログラムの意味は変わらない。従来は構造体・タプルの `grad` は `SHK-T009` または未知のメソッドで、`Tensor.map` は未知のメソッドだった。`shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

`tests/conformance/tensor-map.shiki`（4 ターゲット）、`tests/conformance/struct-grad.shiki`（インタープリター・ネイティブ・WASM）。`crates/shiki-interpreter/tests/autodiff.rs` は、構造体の勾配がフィールドごとの `grad` と一致すること、`hvp`、入れ子の微分、非有限値、拒否する型、`map` の勾配を確かめる。
