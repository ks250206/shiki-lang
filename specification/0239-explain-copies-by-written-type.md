# ADR 0239 — `--explain` のコピーの注記を、更新が書き換える型の共有だけに絞る

採用。対象は一意性の推論（`crates/shiki-interpreter/src/uniqueness.rs`、[ADR 0105](0105-uniqueness-inference.md)）が `shiki build --explain` に返す `SHK-B005` の注記である。[ADR 0232](0232-explain-copies-without-storage.md) の続きにあたる。実行時のコピーと上書きの規則、生成するコード、プログラムの出力は変えない。

## 背景

ADR 0232 の後も、LangArena の移植（`benchmarks/langarena`）に対する `shiki build main.shiki --target native --explain` は、起きないコピーを報告していた。

- `matmul.shiki` の `c = c.push(row_times(a[i], b_t))` と `rows = rows.push(..)` に「'c' shares its value with 'a'」。`push` した行は `a` の行と記憶域を共有しうるが、`push` が書き換えるのは `c` の外側の配列だけで、`a` はその配列を持たない。
- `compress.shiki` の `s.byte_pos += 1` など 4 件（`BitInputStream` のスカラーのフィールドの更新）に「the call at line 482 passes 'input' ... 'self.encoded' is used again」。共有しているのは `bytes` フィールドの配列で、更新が書き換える `BitInputStream` の構造体そのものは共有していない。
- `helper.shiki` の `r.set(..)` 3 件（`Cell[Int]` の更新）に「'r' holds closures, iterators, tasks or host resources」。`Cell` は共有される参照で、`set` は値を置き換えるだけでコピーしない。

推論は共有を「束縛どうし」で記録しており、どの型の部分を共有しているかを持たなかった。そのため、一部（行や `bytes` の配列）を共有するだけの値の更新も、値全体の共有として報告していた。

## 決定

- 共有の記録（ある束縛がどの束縛の値を持ちうるか）に、共有しうる記憶域の型の集合を付ける。集合がないものは従来どおりすべての型を共有しうるとみなす。
  - 式が運ぶ共有は、その式の型が含みうる記憶域の型（ADR 0232 の `parts`）に制限する。`a[i]` は `a` と、`Array[F64]` とその部分だけを共有する。
  - 束縛どうしの共有は、両方の型の記憶域の型の共通部分に制限する。
  - 引数として渡した値の共有も同じ集合を持ち、呼び出し元の理由を関数の中の更新へ伝えるとき（`Fact::Forward`）にも集合を引き継ぐ。
- 更新がコピーすると報告するのは、共有しうる型の集合が、更新が書き換える型（ADR 0232：更新する値と、代入する場所までの途中の値の型）と交わるときだけとする。`c = c.push(row)` が書き換えるのは `Array[Array[F64]]` だけで、`a` から運ばれた `Array[F64]` の共有とは交わらない。`c[0][0] = 9.0` は `Array[F64]` も書き換えるので、従来どおり注記が出る。
- `Cell` などの共有される参照（`Ty::Shared`）と資源（`Ty::Resource`）のメソッドによる更新は報告しない。値を置き換えるだけでコピーは起きない。
- 引数の理由を解決する手順は、型の集合ごとに固定点まで繰り返し、同じ入力から同じ注記を同じ順で返す。

### 検討した案

- `push` や `insert` の引数を個別に例外とする案。同じ誤りが利用者の関数の結果や構造体のフィールドで残るので採らなかった。
- 関数の結果が引数のどの部分を共有するかを関数本体から求める（関数をまたぐ別名の要約）案。下記の `sort.shiki` の 1 件はこれで消えるが、要約の推論と固定点が要るので、この ADR では扱わない。

## 計測

`benchmarks/langarena` で `shiki build main.shiki --target native --explain` の `SHK-B005` は、基点（95d48f4）の 31 件からこの ADR で 22 件になった（[ADR 0240](0240-late-variable-arguments.md) を合わせると 19 件）。消えたのは上の 9 件（`matmul` 2、`compress` 4、`helper` 3）である。残る注記は次のとおりである。

- `nbody` の 13 件：`let mut p = bodies[i]` の後の `p.vx -= ..` など（実際の構造体のコピー）。
- `sort` の 6 件のうち 5 件：`self.data` がまだ使われるので、配列を渡した先の最初の更新がコピーする（実際のコピー）。残る 1 件（65 行の `temp[x] = arr[x]`）は、`let (a2, t2) = merge_sort_helper(a1, t1, ..)` がタプルの各要素をすべての引数と共有しうるとみなすための保守的な誤りで、上の関数をまたぐ要約が要る。
- `matmul` の 1 件（84 行の `Matmul { .., ..m }`）：呼び出し元が `self.m` を渡した後で `self.m.a` を読むので、構造体の更新がコピーする（実際のコピー。フィールドの読み取りは ADR 0240 の対象外）。
- `neural_net` の 3 件は ADR 0240 で消える。

## 影響

`--explain` の注記が減るだけで、生成するコード、実行時のコピー、出力は変わらない。`--format json` の `copy` フィールドの形も変わらない。

## 試験

- `crates/shiki-interpreter/tests/uniqueness.rs` の `copy_report_counts_only_the_storage_an_update_writes` は次のことを確かめる。
  - 行を `push` する `c = c.push(row_times(a[i], b))` と `c = c.push(a[i])` に注記が出ない。
  - 共有した行の中を書き換える `c[0][0] = 9.0` には `argument` の注記が出る。
  - 配列のフィールドを共有する構造体のスカラーのフィールドの更新に注記が出ない。
  - 共有する配列のフィールドの要素の更新（`s.bytes[0] = 7`）には注記が出る。
  - `Cell.set` に注記が出ない。
  - いずれの場合も実行結果は変わらない。
- ADR 0232 の `copy_report_*` の試験は、そのまま通る。
