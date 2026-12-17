# ADR 0247 — データだけが当てはまる型引数を最後の使用で移動し、ネイティブで列挙型の値と照合を軽くする

採用。対象は一意性推論で移動を型で絞る段（`crates/shiki-interpreter/src/check.rs`・`types.rs`、[ADR 0105](0105-uniqueness-inference.md)）、完全な実行時の経路でネイティブと WASM に生成する Rust のコード（`backend.rs`・`compiled.rs.in`、[ADR 0231](0231-full-runtime-scalar-code.md)・[ADR 0233](0233-full-runtime-records-and-places.md)）、組み込みメソッドの振り分け（`operations.rs`）と、インタプリタの数値の命令列（`eval/numeric.rs`）である。構文、型、出力、実行時エラーのコード・メッセージ・位置、評価の順序は変えない。

```shiki
trait Step {
  fn step(self: Self, i: Int) -> Self
}

struct Grid { cells: Array[Int] }

impl Step for Grid {
  fn step(self: Self, i: Int) -> Self {
    let mut g = self
    g.cells[i % g.cells.len()] += i
    g
  }
}

fn run[B: Step](start: B, n: Int) -> B {
  let mut b = start
  for i in 0..<n { b = b.step(i) }
  b
}

fn main() effects { Console } {
  let g = Grid { cells: [0, 0, 0] }
  println(run(g, 5).cells)
  println(g.cells)
}
```

```text title="実行結果"
[3, 5, 2]
[0, 0, 0]
```

## 背景

LangArena（`benchmarks/langarena`）の `run.js` の大きさで、ネイティブは Go の 17〜69 倍かかるベンチマークが残っていた（`Compress::HuffDecode` 69、`Binarytrees::Arena` 53、`Calculator::Ast` 51、`Brainfuck::Recursion` 43、`Etc::GameOfLife` 42、`Etc::NeuralNet` 32、`Binarytrees::Obj` 22、`Graph::DFS` 20、`Calculator::Interpreter` 19、`Maze::Generator` 17）。小さな入力のネイティブの実行ファイルを callgrind で測ると（命令数の割合、関数自身）、次の原因が複数のベンチマークに共通していた。

- **型引数の値を移動しない**。ベンチマークを測る `measure[B: h.Bench]` の `b = b.run(r, i)` で、ADR 0105 は型引数の値を移動しない（解放が観測できる値が当てはまるかもしれないため）。`run` の間は古い `b` が状態を共有し、`Etc::GameOfLife` は毎回 25 万個のセルの配列と各セルの構造体を写していた。`malloc`・`free` が 36%、構造体の複製が 4%。
- **列挙型の値とタプルの確保が 2 回**。生成コードは `V::tagged(tag, vec![..])` でヴァリアントを作り、`Vec` を確保してから `Arc<[V]>` に写して `Vec` を解放していた。`Binarytrees::Obj` の `Some(..)`、関数が返すタプル（`Binarytrees::Arena`）、`Calculator` の構文木、配列の `pop` の結果がこれを通る。`Binarytrees` で `malloc`・`free` が 41%。
- **照合する変数を毎回複製する**。`current_node = match current_node { Inner(_, l, r) => .., Leaf(..) => current_node }` のように腕が照合する変数を移動・代入すると、変数を借りずに複製してから照合していた。`Compress::HuffDecode` で値の複製が 29%、解放が 25%。
- **組み込みメソッドの名前の比較**。`Char` の判定（`is_ascii_digit` など）、配列の `is_empty`・`pop`・`swap`、`Some` の `unwrap` は、実行時の振り分けで約 200 個の名前と比べてから着いていた。`Graph::DFS`・`Calculator::Ast`・`Calculator::Interpreter` で関数自身が 8〜13%。

## 決定

### 1. データだけが当てはまる型引数を移動する

型引数 `T` が次のトレイト `Tr` で制約されている定義（関数、impl のメソッド）の中では、`T` を ADR 0105 のデータ（`plain_data`）とみなし、最後の使用で移動する。

- `Tr` はソースのトレイトで、標準のトレイトではなく、包括的な実装（`impl[T: ..] Tr for T`）を持たない。
- `Tr` の実装が 1 つ以上あり、どれも型引数のない構造体か列挙型のためのもので、その型の値がデータである。

境界を満たすのは `Tr` の実装がある型だけである。`Tr` の部分トレイトで制約した型引数やトレイトオブジェクトが当てはまっても、その値はやはり実装のある型の値である。したがってこの型引数の値を早く手放しても、具体的な型の値と同じく観測できない。メソッドが impl と同じ名前の型引数を宣言したときは、メソッドの型引数が impl のものを隠す。トレイトの既定のメソッドの本体は従来どおり解析しない。

非同期のメソッドの呼び出しでタスクを作るときも、移動する受け手は引数の後に読む（同期の呼び出しと同じ規則、ADR 0105）。

### 2. ネイティブの生成コード

- ヴァリアントとタプルは、値の固定長の並びから 1 回の確保で作る（`V::tagged_array`）。`Option` の `Some` は `V::wrap`、配列の `pop` が返す組と `Some` も 1 回ずつ確保する。
- `match` が局所変数（または局所変数の配列の要素）を借りる条件（ADR 0243）のうち、腕の本体がその変数を移動・代入しないという条件を外す。腕の束縛は本体の前に値を持つので、本体では借用が終わっている。ガードは従来どおり変数を移動・代入してはならない。
- 引数のない `Char` の判定（`is_alphabetic`・`is_ascii_digit` など 17 個）は、利用者が同じ名前のメソッドを定義していなければ `basics::char_method` と同じ Rust の `char` のメソッドで計算する。局所変数の配列の `is_empty()` は `len()` と同じく長さを読む。
- スカラーの型のフィールドへの代入は、古い値の解放を呼ばずにスカラーを書き換える（`int_set` など）。局所変数の構造体のフィールドを移動する読み取りは、構造体のリテラルの配置のスロットで読む（`take_field_in`）。

### 3. 組み込みメソッドの振り分け

`Char` のメソッド、配列の `is_empty`・`len`・`pop`・`insert`・`remove_at`・`swap`・`rotate_left`・`rotate_right`・`set`、`Some` と `Ok` の `unwrap` は、`Map` と `String` のメソッドと同じく名前の長い比較の前に振り分ける。`unwrap` はほかに持ち主のない値から中身を移動する。インタプリタも同じ振り分けを使う。

インタプリタがクロージャーを数値の命令列で実行するとき、引数と結果を固定してよいかを確かめるたびに、`Int`（各幅）・`F64`・`Bool`・`Char` がトレイトオブジェクトになりうるかをトレイトの実装の表で引いていた（ADR 0080）。実装の表は評価の前に決まるので、最初の問い合わせで 4 つの答えを `Globals` に覚える。`Compress::BWTEncode` の `sort_by_key` のように小さなクロージャーを何度も呼ぶプログラムで、命令数が約 3 割減る。

## 計測

4 コアの共有の計算機（ほかの作業も動き、負荷は 2〜4）での、ネイティブの壁時計時間である。反復数は `run.js` の 1/10（`Graph::DFS` は 2/15、`Brainfuck::Recursion` はプログラムの入れ子を 1 段減らしたもの）で、各 1 回。「変更前」は d937993 のビルドである。チェックサムはすべて一致した。

| ベンチマーク | 変更前 | 変更後 |
| --- | ---: | ---: |
| Compress::HuffDecode | 12.40 秒 | 7.38 秒 |
| Binarytrees::Arena | 3.30 秒 | 2.86 秒 |
| Calculator::Ast | 3.68 秒 | 3.21 秒 |
| Brainfuck::Recursion | 8.81 秒 | 8.06 秒 |
| Etc::GameOfLife | 5.10 秒 | 1.43 秒 |
| Etc::NeuralNet | 6.66 秒 | 5.64 秒 |
| Binarytrees::Obj | 4.63 秒 | 4.10 秒 |
| Graph::DFS | 5.33 秒 | 4.04 秒 |
| Calculator::Interpreter | 1.81 秒 | 1.64 秒 |
| Maze::Generator | 3.72 秒 | 3.42 秒 |

## 試験

- `crates/shiki-cli/tests/backends.rs` の `native_lowering_moves_plain_type_parameters_and_builds_variants_once` は、データだけが当てはまる型引数の受け手が移動し、関数を持つ構造体が実装するトレイトの型引数は移動しないこと、ヴァリアントを 1 回の確保で作ること、腕が代入する変数を借りて照合すること、`Char` の判定・`is_empty`・スカラーのフィールドの書き込み・スロットでのフィールドの移動の生成コードを確かめる。
- 同じファイルの `native_plain_type_parameters_and_borrowed_matches_match_interpreter`（rustc が要る）は、同じプログラムのネイティブの出力がインタプリタと同じで、移動した型引数の値を共有していた値が変わらないことを確かめる。
- 既存の `native_lowering_shares_record_layouts_and_writes_scalar_places` と `native_lowering_moves_fields_that_are_not_read_again` は、新しい生成コード（`V::tagged_array`、`take_field_in`）に合わせた。

## 影響

- 汎用の関数（ベンチマークの測定のような）を通して状態を更新するプログラムが、具体的な型と同じく上書きで更新する。インタプリタと WASM・JavaScript の経路も同じ移動の集合を使う。
- 移動するかどうかはトレイトの実装の集合で決まるので、関数やクロージャーを持つ型にトレイトを実装すると、そのトレイトで制約した型引数は従来どおり移動しなくなる。出力は変わらず、速さだけが変わる。
