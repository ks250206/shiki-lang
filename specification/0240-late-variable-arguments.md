# ADR 0240 — 関数の呼び出しで、変数の引数をほかの引数の後に読む

採用。対象は一意性の推論（`crates/shiki-interpreter/src/uniqueness.rs`、[ADR 0105](0105-uniqueness-inference.md)）と、その結果に従うすべての評価器である。言語の意味、構文、プログラムの出力は変えない。

```shiki
struct Net { syn: Array[Int], ins: Array[Int] }

fn connect(net: Net, sources: Array[Int], k: Int) -> Net {
  let mut nn = net
  for s in sources {
    nn.syn = nn.syn.push(s * 10 + k)
  }
  nn
}

fn main() effects { Console } {
  let mut nn = Net { syn: [], ins: [1, 2] }
  for k in 0..<3 {
    nn = connect(nn, nn.ins, k)
  }
  println(nn.syn)
}
```

```text title="実行結果"
[10, 20, 11, 21, 12, 22]
```

## 背景

LangArena の `neural_net.shiki` の `nn = connect(nn, r, nn.input_layer, nn.hidden_layer)` は、`nn` を渡した後で `nn.input_layer` を読む。引数を左から読むと `nn` はまだ最後の使用ではないので移動せず、呼び出し先の最初の更新（`nn.synapses = nn.synapses.push(..)` など）がネットワーク全体をコピーしていた。`--explain` もこの 3 件を `SHK-B005` として報告していた。

メソッドの受け手には同じ問題への規則がすでにある。受け手が変数で、引数がどれも局所変数に代入できない式なら、引数を評価してから受け手を読む（ADR 0105 の `late_receiver`）。変数の読み取りには効果がないので、順序の違いは観測できない。

## 決定

- プログラムで定義した関数の呼び出し `f(args)` で、次の条件をすべて満たすものは、変数でない引数を左から評価し、その後で変数の引数を左から読む。
  - `f` を局所変数（クロージャーや関数を持つ引数）が隠していない。
  - どの引数も局所変数に代入できない（`late_receiver` と同じ判定）。
  - 変数の引数の後に、変数でない引数がある。
- 推論はこの順で最後の使用を求め、順序を変えた呼び出しの位置を記録する（`Moves::late_calls`、検査器の `Globals::late_calls`）。
- 評価器は記録した呼び出しだけをこの順で評価する。変数の引数のどれかが移動するときに限って順序を変え、移動しなければ左からのまま評価する（どちらの順でも同じ値を読む）。
  - 対象の評価器は、インタープリターの同期の評価器（`eval.rs`）、`await f(..)` のタスクの準備（`eval/tasks.rs`）、ブラウザ用の非同期の評価器（`eval/browser.rs`）、ネイティブの完全ランタイム（`backend.rs` の `f{i}_p(..)` と `task(..)`）、ネイティブの直接経路（`backend/direct.rs`）である。
  - インタープリターの数値の高速経路は値を移動しないので、順序に関係しない。
- JavaScript の出力は引数を左から評価したまま、最後の使用の変数は印（`OWNED`）ごと渡す（[ADR 0171](0171-javascript-handed-values.md)）。
  - 後の引数が同じ値の部分を読むと、その部分の印は外れる。
  - 呼び出し先が借りるだけの引数は、前にある変数の引数が同じ束縛を指すときは貸さない（`hand_args`）。貸すと、呼び出し先が印の付いた値をその場で書き換えたとき、借りた側にも変更が見えてしまう。
- 健全性：入れ替えるのは代入できない式と変数の読み取りだけである。
  - 変数でない引数の効果（出力、`Cell` の更新、トラップ、`?` や `break` による脱出）は、互いに同じ順で起きる。
  - 変数の読み取りより前に脱出しても、読まなかったことは観測できない。
  - 変わるのは、どの読み取りが最後の使用になるかだけである。

### 対象外としたもの

- 組み込みの関数、タプル、タプル構造体、列挙子、配列のリテラル、局所変数の関数の呼び出し。各評価器はこれらを別々の経路で評価するので、すべてに同じ順序を入れるのは大きな変更になる。
  - 推論はこれらを左からの順で解析する。評価器も左から評価しなければならない。
  - 例えばタプル `(n, xs, n + 1)` では `n` の最後の使用は `n + 1` の中にある。変数を後に読むと、移動した `n` を読んでしまう。
  - そのため評価器は、推論と同じ構文の判定ではなく、推論が記録した呼び出しの集合に従う。
- `f(self.m, g(self.m.a))` のようなフィールドの引数。フィールドの移動（[ADR 0228](0228-field-moves.md)）との組み合わせが要るので、この ADR では扱わない。LangArena の `matmul.shiki` 84 行の注記はこの形で、残る。

### 検討した案

- すべての呼び出しで変数の引数を後に読む案。組み込みの関数や構築子を、すべての評価器のすべての経路で並べ替える必要があり、変更が大きいので採らなかった。
- 評価器が推論と同じ構文の判定（`late_arguments` と関数名）で順序を決める案。局所変数による隠蔽や、メソッドを関数に書き換えた呼び出しで両者がずれると、移動した変数を読む。そのため、推論が記録した集合を唯一の根拠とした。

## 計測

- 20 万要素の配列を持つ構造体を `nn = bump(nn, nn.ins, k)` で 5,000 回更新するプログラム：
  - ネイティブ（直接経路）は 0.75 秒から 0.005 秒になった。
  - インタープリターは前後とも 0.01 秒だった。数値の高速経路が呼び出しを展開するためである。
  - JavaScript は前後とも 7.5〜7.9 秒だった。引数の構造体のフィールドの要素を更新するとき、ADR 0171 の印の規則で常にコピーするためで、この ADR とは別の問題である。
- LangArena：
  - `--explain` の `SHK-B005` は 22 件から 19 件になった（`neural_net` の 3 件が消えた）。
  - `Etc::NeuralNet` の `run.js` の時間は前後とも 236 秒で変わらない。`connect` はネットワークを作るときにしか呼ばないためである。

## 試験

- `crates/shiki-interpreter/tests/uniqueness.rs` の `variable_arguments_are_read_after_the_other_arguments` は次のことを確かめる。
  - `nn = connect(nn, nn.ins, k)` と `grow(xs, xs.len())` が注記を出さない。
  - 変数を後でもう一度使う `grow(zs, zs.len())` には `argument` の注記が出る。
  - タプル `(n, tail, n + 1)` は左から読み、正しい値を出力する。
- `tests/conformance/late-arguments.shiki`（直接経路）と `tests/conformance/late-arguments-full.shiki`（完全ランタイム、`await` のタスク、JavaScript の借りる引数）は次の呼び出しを含む。
  - 移動する変数の引数、同じ変数を 2 回渡す呼び出し、スカラー、クロージャー、`?`。
  - タプル、タプル構造体、列挙子、配列のリテラル。
  - 前の引数と記憶域を共有する引数。
- インタープリター、ネイティブ、WASM（`golden_output`、`differential_execution`）と JavaScript（`compare_execution_and_trap_spans`）で同じ出力を確かめる。
