# ADR 0142 — 仕様書のコード例の検査と、特殊化した固有の impl

採用。対象は SPECIFICATION.md、文書の試験、構文解析器と型検査器。新しい予約語は追加しない。Issue #214 のうち SPECIFICATION.md の部分と、Issue #215 の特殊化した impl に対応する。

```shiki
struct Point[T] { x: T, y: T }

impl Point[F64] {
  fn norm2(self: Self) -> F64 { self.x * self.x + self.y * self.y }
  fn origin() -> Self { Point { x: 0.0, y: 0.0 } }
}

impl Point[Int] {
  fn manhattan(self: Self) -> Int { self.x.abs() + self.y.abs() }
}

fn main() effects { Console } {
  println(Point { x: 3.0, y: 4.0 }.norm2())
  println(Point.origin())
  println(Point { x: -1, y: 2 }.manhattan())
}
```

```text title="実行結果"
25
Point { x: 0, y: 0 }
3
```

## 決定

### 仕様書のコード例

- SPECIFICATION.md の `~~~shiki` のコード例は、すべて現在の参照実装で型検査を通る。`main` を持つ例は実行もする。試験 `crates/shiki-interpreter/tests/guide.rs` の `specification_examples` が、文書の例と同じ手順で確かめる。
- 未実装の機能を使っていた例は、同じ意図を現在の構文で書き直した。`Nat` の関数は `Int` と範囲の `requires`、`std.fs.read_text`・`std.http.get` は `Fs.read_text`・`Http.get`、`std.ai.generate[T]` は期待される型から決まる `Ai.generate`、定数ジェネリクスは `const M: Nat` と `Tensor`、`induction`・`omega`・`auto` の証明は `simp` か `ensures` とした。prelude の `Option`・`Result` の概念定義は再宣言できないのでコメントにし、型付き Hole の例は本体を書いて Hole の扱いを本文で説明する。
- 未実装の設計は、コード例ではなく本文で将来の案として述べる。

### 特殊化した固有の impl

- `impl Point[F64] { ... }` のように、型引数を宣言しない固有の `impl` の対象に具体的な型引数を書ける。メソッドの `self` と `Self` は `Point[F64]` を指し、`Point[Int]` の値で呼ぶと SHK-T001 になる。`self` のない関連関数（`Point.origin()`）も持てる。
- 同じ型の固有の `impl` は、総称・特殊化を問わずメソッドの名前空間を共有する。`impl Point[F64]` と `impl Point[Int]` に同名のメソッドを書くと SHK-T007（duplicate member）である。
- トレイトの実装（`impl Display for Point[F64]`）と、型引数の一部だけを具体化する `impl[T] Pair[T, Int]` は扱わない。宣言していない型引数の名前（`impl Box[T]`）は未知の型として SHK-N001 になる。
- 構文解析器は対象の型引数を隠れた型引数に置き換え、型検査器はメソッドの `self` が対象の具体的な実体であることを確かめる。各ターゲットは通常のメソッドと同じ経路でコンパイルする。

## 互換性

これまで SHK-T007（impl target must use each declared type parameter in order）だった `impl Point[F64]` が通るようになる。

## 試験

`specification_examples` と、`tests/conformance/specialized-impls.shiki` をインタープリター、ネイティブ、WASM と JavaScript で照合する。
