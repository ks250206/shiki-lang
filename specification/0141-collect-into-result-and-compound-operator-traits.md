# ADR 0141 — Result・Option への collect と、演算子トレイトの複合代入

採用。対象は型検査器、インタープリター・ネイティブ AOT・WASM AOT が共有する実行時の補助関数、JavaScript の実行時ライブラリ。新しい予約語、演算子、prelude の名前は追加しない。Issue #215 の一部に対応する。

```shiki
@derive(Eq)
struct V { x: Int, y: Int }

impl Add for V {
  type Output = V
  fn add(self: Self, o: V) -> V { V { x: self.x + o.x, y: self.y + o.y } }
}

fn main() effects { Console } {
  let ok: Result[Array[Int], String] = ["1", "2"].iter().map(fn(s) { s.parse[Int]().map_err(fn(e) { "bad" }) }).collect()
  let none: Option[Array[Int]] = [1, -1].iter().map(fn(x) { if x > 0 { Some(x) } else { None } }).collect()
  let mut v = V { x: 1, y: 2 }
  v += V { x: 10, y: 20 }
  println((ok, none, v))
}
```

```text title="実行結果"
(Ok([1, 2]), None, V { x: 11, y: 22 })
```

## 決定

### collect（FromIterator 相当）

- `Iterator[Result[T, E]]` の `collect()` は、期待される型が `Result[Array[T], E]` なら、最初の `Err` か、すべての中身の配列を包んだ `Ok` を返す。`Iterator[Option[T]]` と `Option[Array[T]]` も同様に最初の `None` か `Some(配列)` を返す。
- 期待される型は `let` の注釈、関数の戻り値（ブロックの末尾を含む）、関数の引数、構造体のフィールド、`if` と `match` の各分岐から決まる。`xs.iter().collect()?` は、`?` の後に `Array[T]` が期待され、関数の戻り値が `Result[_, E]`（`Option[_]`）なら、`Result[Array[T], E]`（`Option[Array[T]]`）に集めてから `?` を適用する。期待される型がなければ従来どおり `Array[Result[T, E]]` を返す。
- 型検査器は呼び出しを、反復子のメソッド `@sequence` の呼び出しに置き換える。`@sequence` は反復子を先頭から一つずつ進め、最初の `Err`（`None`）でただちに止まってそれを返す（Rust の `FromIterator` と同じ）。そのため、失敗より後の要素に対する `map` のコールバックは呼ばれず、`cycle()` のような終わらない反復子も最初の失敗で止まる。各ターゲットはこの規則を同じように実装する。
- 利用者が `FromIterator` を実装する仕組みは設けない。

### 演算子トレイトの複合代入

- 演算子のトレイト（`Add`・`Sub`・`Mul`・`Div`・`Rem`）を実装した利用者の型の変数とフィールドへの `+=`・`-=`・`*=`・`/=`・`%=` は、`v = v + w` と同じ意味である。結果の型（`Output`）は代入先の型と一致しなければならない。
- 型検査器は右辺を `v + w` 全体に置き換え、コード生成器はその代入を `=` として扱う。
- 添字を含む代入先（`vs[i] += w`）は添字を二度評価しないよう SHK-T001 とし、`vs[i] = vs[i] + w` を案内する。

## 見送った項目

Issue #215 の次の項目は、この変更に含めない。

- 型引数を持つ利用者のトレイト（`trait Conv[T]`）と、型引数付きの制約（`T: Add[T, Output = T]` の等式制約を含む）。総称関数の中の `acc += x`（`[T: Add]`）は、結果が `T.Output` になるため型エラーのままである。
- 利用者のトレイトの関連関数（`fn zero() -> Self`）と、総称関数からの `T.zero()`。標準の `Default`・`Parse` だけが使える。
- 固定幅整数を総称の演算子トレイトに使うこと、同名のメソッドを持つ 2 つのトレイトの実装、dyn からの親トレイトのメソッド呼び出し、宣言より少ないエフェクトの実装、トレイトのメソッドの型引数。特殊化した固有の impl（`impl Point[F64]`）は [ADR 0142](0142-specification-examples-and-specialized-impls.md) で扱う。

## 互換性

これまで型エラーだったプログラムだけが通るようになる。

## 試験

`tests/conformance/trait-collect-compound.shiki` と、失敗で止まることと期待される型の伝わり方を確かめる `tests/conformance/review-regressions.shiki` をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。
