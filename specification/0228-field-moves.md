# ADR 0228 — 以降で読まないフィールドの移動

採用。対象は一意性の推論（ADR 0105）とインタープリターとネイティブの完全な実行時（ADR 0220）のフィールド読み取り、`--explain` のコピーの報告。構文、型、API、出力は変えない。

```shiki
struct Holder { xs: Array[Int], n: Int }

fn bump(mut xs: Array[Int], i: Int) -> Array[Int] {
  xs[i] = xs[i] + 1
  xs
}

impl Holder {
  fn add(self: Self, i: Int) -> Self {
    let mut xs = self.xs
    xs[i] = xs[i] + 2
    Holder { xs: xs, ..self }
  }
}

fn main() effects { Console } {
  let mut p = Holder { xs: Array.filled(1000000, 0), n: 1 }
  for i in 0..<4000 {
    p.xs = bump(p.xs, i % 10)
    p = p.add(i % 10)
  }
  println((p.xs[0], p.n))
}
```

```text title="実行結果"
(1200, 1)
```

## 背景

ADR 0105 は局所変数を最後に読む箇所で値を移動する。フィールドの読み取り `p.xs` は `p` の読み取りなので、`p` を後で使う限り移動せず、取り出した配列は `p` と共有される。そのため次のような書き方は、呼び出しのたびに配列全体をコピーしていた。

- `p.xs = bump(p.xs, i)`：右辺の後で `p` に代入するので `p` は生きている。100 万要素の配列で 1 回 0.65 ms。
- `o.c = o.c.method()`（利用者定義のメソッド）。組み込みの `push` などは ADR 0105 の特別扱いで上書きしていた。
- `let mut xs = self.xs; xs[i] = ..; S { xs: xs, ..self }`：`self` は `..self` まで生きている。
- `if let Some(l) = t.left { .. }` の後で `t.right` を読む木の走査。

`--explain` はこのコピーを報告しなかった。

## 決定

生存解析は、生きている束縛ごとに「以降で読むフィールド」を記録する。束縛全体を読むと全フィールドが生き、フィールドへの代入 `p.f = e`（右辺の後で書く）と構造体の更新 `S { f: e, ..p }`（`p` から `f` を読まない）はそのフィールドの古い値を殺す。最後の使用であるフィールドの読み取り `p.f` は `p` のうち `f` だけを読む。分岐の合流では、どちらかの経路で読むフィールドを生きているとみなす。ループは ADR 0105 と同じく、外側の束縛を次の反復で丸ごと読むとみなす。

`p` を後でまた読むが、読み取り `p.f` の値を以降のどの読み取りも見ない場合、その読み取りはフィールドの移動である。実行時、`p` の値を他に持ち主がいなければフィールドを取り出して空の値を残し、共有されていれば従来どおり共有する。空の値は以降で読まれないことを解析が保証する。

次の場合は移動しない（ADR 0105 と同じ）。

- `defer` の本体や事後条件が `p` を読む、クロージャーが `p` を捕捉している、契約の中の読み取り。
- 同じ位置を持つ別の読み取りがある（マクロ展開などで位置を共有する式）。
- フィールドの型が関数、反復子、セル、リソースを含む（データだけの型に限る）。

ネイティブも同じ情報を使う。

- 完全な実行時：局所変数 `p` が以降も生きるとき、`p.f` は `p` を複製せずに参照から読み、フィールドの移動では `p.take_field("f")` でフィールドを取り出す。`p` の最後の使用は従来どおり `p` ごと移動する。
- 直接経路（ADR 0217）：構造体は Rust のタプルなので、フィールドの移動は配列・文字列・マップ・集合・`Option`・構造体・タプルのフィールドを `std::mem::take` で取り出す。ADR 0105 の移動も、配列・文字列・マップ・集合に加えて、これらからなる 12 個以下のフィールドの構造体とタプル、`Option` に広げる（`Default` で空の値を残せる型）。`p` の最後の使用である `p.f` は `p` を移動してフィールドを取り出す。移動する受け手のメソッド呼び出しは、ADR 0105 のとおり引数を先に評価する。名前 1 つのパターン（`mut` 引数 `fn f(mut xs: Array[Int])` を含む）は値をそのまま束縛し、複製しない。`p.f = p.f.push(x)` など ADR 0105 がその場で更新する形（配列の `push`・`concat`・`extend`、マップと集合の `insert`・`remove`）は、インタープリターと完全な実行時と同じく、引数を評価してからフィールドをその場で更新する。フィールドは共有されているときだけコピーする。

`--explain` は、フィールドを呼び出しに渡し、そのフィールドが移動できない（レコードを後で使う）ために呼び出し先の更新がコピーになる場合、`the call at line N passes 'p.xs', and 'p' is used again at line M` の形で報告する。移動したフィールドは共有とみなさない。

### 検討した代案

- `p.xs = f(p.xs)` の形だけを特別扱いする：メソッド、`..self`、木の走査を拾えない。
- 実行時に参照の数が 2 で、相手が束縛の中のフィールドだけなら上書きする：誰が相手かを実行時に知る手段がない。

## 影響

上の例は 6.8 秒から 0.02 秒になった（リリースビルド）。`r2` の再現（`p.xs = bump_arr(p.xs, i)`、100 万要素、2000 回）は 1.86 秒から 0.07 秒、`..self` の再現は 0.34 秒から 0.07 秒になった。

ネイティブでは、上の例（直接経路）が 5.6 秒から 0.002 秒になった。それまでは `mut xs` の引数が呼び出し元の値を複製し、`p = p.add(..)` が構造体を複製していたので、呼び出しのたびに配列をコピーしていた。直接経路でのフィールドのその場の更新は、`b.items = b.items.push(i)` を 10 万回繰り返す例で 4.0 秒から 0.003 秒になった（インタープリターは 0.044 秒）。それまでは右辺でフィールドを複製したので、更新のたびに配列全体をコピーしていた。完全な実行時では、LangArena の Etc::CacheSimulation（`s.cache.get(key)` の後で `s.cache` に代入する LRU キャッシュ）が test.js で 0.142 秒から 0.007 秒になった（インタープリターは 0.026 秒）。

## 互換性

値の意味と出力は変わらない。移動の有無は実行時間とメモリ使用量だけに影響する。

## 試験

`crates/shiki-interpreter/tests/uniqueness.rs` の `field_reads_move_fields_that_are_not_read_again`、`moved_fields_leave_other_bindings_and_later_reads_intact`、`copy_report_names_fields_passed_while_their_record_is_used`。`crates/shiki-cli/tests/backends.rs` の `native_lowering_moves_fields_that_are_not_read_again` は生成コードがフィールドを移動し、生きている記録を複製しないことを、`native_direct_path_updates_struct_fields_in_place` は直接経路がフィールドをその場で更新することを、`tests/conformance/full-runtime-field-moves.shiki` と `tests/conformance/direct-field-updates.shiki` はすべてのターゲットが同じ値を出すことを確かめる。
