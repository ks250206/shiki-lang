# ADR 0232 — `--explain` のコピーの注記から、記憶域を持たない値の共有を除く

採用。対象は一意性の推論（`crates/shiki-interpreter/src/uniqueness.rs`、[ADR 0105](0105-uniqueness-inference.md)）が `shiki build --explain` に返す `SHK-B005` の注記と、CLI の理由の表示である。実行時のコピーと上書きの規則、プログラムの意味と出力は変えない。

## 背景

LangArena の移植（`benchmarks/langarena`）で `shiki build --explain` を使うと、コピーが起きない更新に `SHK-B005` が 131 件出ていた。例えば次のものである。

- `let mut xs = Array.filled(n, false); xs[0] = true` に「'xs' shares its value with 'n'」。
- `let p = arr[0]; arr[1] = p` に「'arr' shares its value with 'p'」。
- `let mut counts = Array.filled(n, 1)` の後の `positions[i] = total` に、`counts` との共有。
- スカラーの `tmp = nn.ns[n].t` の後の `nn.ns[n].t += 1.0` に、`tmp` との共有。
- `game_of_life.shiki` の注記「the task started at line 29 passes 'cfg'」。行番号は別のファイルのもので、ファイル名がなかった。

推論は、ある束縛の値を読んだ式から作った値をすべて「同じ記憶域を共有しうる」とみなしていた。`Int` や `Bool`、`String` のように、更新がその場で書き換える記憶域（配列、構造体、列挙型のペイロード、クロージャー、反復子、資源）を持たない値は、ほかの値と記憶域を共有できない。また、`await f(g(x))` では `g(x)` も「タスクに渡す引数」として扱い、理由の行番号を常に更新と同じファイルの行として表示していた。

## 決定

- 型が記憶域を持たない値（スカラー、`String`、`Unit`、`Never`、固定小数点・幅付き整数などの数値型、ペイロードのない列挙型、それらの `Option`・`Result`）は、どの束縛とも記憶域を共有しない。
  - そのような値を作る式（`xs[i]`、`p.t`、`cfg.w.unwrap()`、`n + 1` など）は、読んだ束縛の記憶域を運ばない。
  - そのような型の束縛には共有元を記録せず、その型の引数は呼び出し元と共有しない。
- 2 つの束縛が記憶域を共有しうるのは、両方の型に共通の記憶域の型（それ自身か、要素・フィールド・ペイロードとして含む型）があるときだけとする。型の引数、クロージャー、反復子、トレイトオブジェクトを含む型は、どの型とも共有しうるとみなす（従来どおり）。
- 更新が書き換えるのは、更新する値と、代入する場所までの途中の値の型だけである（`p.items[i] = v` なら `p` と `p.items`。要素そのものは置き換えるので含めない）。共有相手の値がそのどれも含みえないなら、更新はコピーしない。
- `for s in nn.neurons[0].ins` のように値の一部を走査するループは、その部分だけを保持する。ループの中の更新は、走査中の値が更新の書き換える型を含みうるときだけ `iterated` の注記を出す。走査中の配列とは型の異なるフィールドや要素の更新（`for s in nn.neurons[0].ins` の中の `nn.syns[s].w += 1.0` など）はその場で書き換える。
- `await f(g(x))` で新しいタスクを始めるのは `f(..)` の呼び出しだけで、引数の `g(x)` は呼び出し元が先に評価する通常の呼び出しとして扱う。
- 理由の位置が更新と別のファイルにあるとき、CLI は `line 29` ではなく `src/helper.shiki:29` のようにファイルのパスを付けて表示する。`CopyReason::describe_at` は位置を文字列にする関数を受け取り、従来の `describe` は行番号だけを表示する。

### 検討した案

- 型を見ずに、`Array.filled` や要素の読み取りなど個々の構文を例外にする案。同じ誤りが関数の結果や構造体のフィールドで残るため採らなかった。
- 利用者の関数の結果が引数と記憶域を共有しうるという保守的な扱いを、関数本体の解析で外す案。関数をまたぐ別名の推論が要るので、この ADR では扱わない（後述）。

## 計測

LangArena の `main.shiki` と `bench/*.shiki` に対する `shiki build --target native --explain` の `SHK-B005` は、131 件から 20 件に減った。残る注記は次のとおりである。

- `nbody` の 13 件：`let mut p = bodies[i]` の後の `p.vx -= ..` などで、`bodies` がまだ同じ構造体を持つので最初の更新が構造体をコピーする（実際のコピー）。
- `neural_net` の 3 件：`connect(nn, r, nn.input_layer, ..)` は `nn` を渡した後で `nn.input_layer` を読むので、呼び出しの中の最初の更新が `nn` をコピーする（実際のコピー）。
- `helper` の 3 件：資源を持つ値の更新（従来どおり）。
- `matmul` の 2 件：`c = c.push(row_times(a[i], b_t))` で、利用者の関数の結果が引数 `a[i]` と記憶域を共有しうるとみなし、`c` の要素が `a` の要素と共有するので `c` 自体も `a` と共有するとみなす（保守的な誤り。`push` が書き換えるのは `c` の外側の配列だけである）。共有の記録は、どの型の部分を共有するかを持たないので、この ADR では扱わない。

`game_of_life.shiki` の誤った注記はなくなり、別のファイルの理由はファイル名付きで表示される。

## 影響

`--explain` の注記が減るだけで、生成するコード、実行時のコピー、出力は変わらない。`--format json` の `copy` フィールドの形も変わらない（`related` は従来どおり位置を持つ）。

## 試験

- `crates/shiki-interpreter/tests/uniqueness.rs` の `copy_report_ignores_values_without_storage` は、上の 4 つの例と、文字列・`Option`・構造体の要素の読み取り、タプルを返す関数、型の異なる配列の束縛で注記が出ないことを確かめる。共有する配列への要素の代入、要素の構造体のフィールドへの代入、入れ子の配列への代入には従来どおり `shared` の注記が出る。
- `copy_report_keeps_updates_beside_an_iterated_part_in_place` は、`for s in nn.neurons[0].ins` の中の `nn.syns[s].w += 1.0` に注記が出ず、`for n in nn.neurons` の中の `nn.neurons[0].ins[0] = ..` には `iterated` の注記が出ることを確かめる。
- `copy_report_starts_a_task_only_at_the_awaited_call` は、`await total(fill(xs))` の `fill` の引数を通常の呼び出しとして説明することを確かめる。
- `crates/shiki-cli/tests/backends.rs` の `explain_names_the_file_of_a_reason_in_another_file` は、別のファイルの理由がパス付きで表示されることを確かめる。
