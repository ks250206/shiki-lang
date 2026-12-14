# 0119 — 関連関数

採用。実際のプログラムを書く中で、値を作る関数を型の外にばらばらの名前（`new_counter`、`counter_starting`）で置くことが多かった。組込みの型は `Regex.new(...)`、`Set.from(...)`、`@bitfield` の構造体は `Header.from_bits(...)` と型の名前から呼べるのに、利用者の型にはその書き方がなかった。この ADR は固有の `impl` に関連関数を書けるようにする。対象は構文、リンカー、型検査、インタープリター、ネイティブ AOT、WASM AOT、JavaScript、LSP。新しい予約語・演算子・字句は追加しない。Edition 2026 のプログラムの意味は変わらない（従来は `self` のない関数を固有の `impl` に書くと `SHK-T007` だった）。

```shiki
struct Counter { n: Int }

impl Counter {
  fn new() -> Counter { Counter { n: 0 } }
  fn starting(n: Int) -> Self { Self.new().add(n) }
  fn add(self: Self, k: Int) -> Counter { Counter { n: self.n + k } }
}

fn main() effects { Console } {
  println(Counter.starting(5).n)   // 5
  let make = Counter.new           // 関数値としても使える
  println(make().n)                // 0
}
```

## 規則

- 固有の `impl P`（`for` のない `impl`）に書いた関数のうち、最初の引数が `self` でないものを関連関数とする。構文は通常の関数と同じで、型引数・制約は `impl[T: A] P[T]` から受け継ぐ。
- 関連関数は `P.name(...)` で呼び、`P.name` だけなら関数値になる。`impl` の中では `Self.name(...)` とも書ける。`P` が同じ名前のローカル変数なら従来どおりフィールド・メソッドの参照。
- `pub fn` の関連関数は取り込んだモジュールから `geo.Point.new(3, 4)` で呼べる。`pub` のないものを他のモジュールから呼ぶと `SHK-N004`（`'math.geometry.Point.hidden' is private`）。
- 関連関数はメソッドではない。`c.new()` は従来どおり未定義のメソッドの誤り。同じ名前の関連関数とメソッドを 1 つの型に置ける。
- トレイトの実装（`impl T for P`）に書けるのはトレイトが要求するメンバーだけで、従来どおり最初の引数は `self: Self`。トレイトの宣言に `self` のない関数は書けない（次節）。

## 実装

ADR 0108 の `T.from_bits` と同じ方式をとる。構文解析は固有の `impl` の関連関数を、名前を `P@new` に変えたモジュールの関数として宣言する。字句を先読みして同じファイルの関連関数の組（型名、関数名）を集めておき、式の位置の `P.new` と `Self.new` を `P@new` の参照に書き換える。先読みなので、`impl` が呼び出しより後ろにあってもよい。他のモジュールの `geo.Point.new(...)` はメソッド呼び出しとして読み、リンカーが `geo` の公開名に `Point@new` があるときだけ関数呼び出しに置き換える。名前だけで判断しないので、他のモジュールの列挙子のメソッド呼び出し（`http.StatusOk.text(...)`）は変わらない。

生成した名前は `@` を含むので利用者の名前と衝突せず、JavaScript の公開名にも出ない。型検査・各バックエンドからは通常のジェネリック関数に見えるため、インタープリター、ネイティブ AOT、WASM AOT、JavaScript で同じ結果になる（`tests/conformance/associated-functions.shiki`、`examples/modules`）。

## 採らなかった案

- **トレイトの関連関数**（`trait Make { fn make() -> Self }` と `T.make()`）。Shiki は型検査の後に型引数を消し、トレイトのメソッドは受け取り側の値の実行時の型で選ぶ（ADR 0031）。受け取り側のない `T.make()` を選ぶには型ごとの辞書を隠れた引数で渡す必要があり、今は標準トレイトの `T.default()`・`T.parse(...)` だけがその仕組みを持つ。利用者のトレイトへ広げるのは別の ADR とする。ADR 0080 のオブジェクト安全の表も、受け取り側のない関数がないことを前提にしている。
- **`P::new` の綴り**。Shiki の名前空間はドット区切りで、組込みの型の関連関数も `Regex.new` と書く。
- **名前だけで `geo.P.new` を書き換える**。ADR 0108 の `from_bytes` は名前が決まっているので名前だけで判断できるが、関連関数の名前は任意で、他のモジュールの列挙子や定数のメソッド呼び出しと区別できない。

## 検証

`tests/conformance/associated-functions.shiki`（ジェネリックな `impl[T]`、列挙型の `impl`、`Self.new`、関数値）と `examples/modules`（モジュールをまたぐ `pub` の関連関数）を、インタープリター・ネイティブ・WASM・JavaScript で比べる。
