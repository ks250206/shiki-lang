# ADR 0165 — 不変条件を持つ構造体のリテラル、`Task.zip`、タスク出力の逐次表示、読める反例

採用。対象はインタープリター（同期・非同期）、ネイティブ AOT（完全なランタイムと direct 経路）、WASM AOT、Playground、JavaScript、型検査、`shiki prove`。新しい構文、予約語、演算子は追加しない。prelude の `Task` に `zip` を追加する。

```shiki
import std.optimize as opt

struct Range {
  lo: Int,
  hi: Int,
  invariant lo <= hi,
}

fn widen(r: Range, by: Int) -> Range { Range { hi: r.hi + by, ..r } }

async fn size(r: Range) -> Int effects { Async } { r.hi - r.lo }

async fn name(r: Range) -> String effects { Async } { "range" }

async fn main() effects { Async, Console } {
  let r = widen(Range { lo: 1, hi: 3 }, 2)
  let (n, label) = await Task.zip(size(r), name(r))
  println((n, label))
  let o = opt.MinimizeOptions { tol: 1e-10, max_iter: 2000 }
  println((o.tol, o.max_iter, opt.MinimizeOptions { tol: 1e-4, .. }.max_iter))
}
```

```text title="実行結果"
(4, "range")
(0.0000000001, 2000, 500)
```

## 背景

issue #222 は、[ADR 0145](0145-tensor-scalar-operators.md) が対象外とした項目のうち次を挙げた（`Tensor.map` と構造体の微分は [ADR 0164](0164-tensor-map-and-structured-gradients.md)）。

- 不変条件を持つ構造体は、定義したモジュールの中でもリテラルで作れず、`T.try_from(...)` の `Result` を毎回取り出す必要があった。`MinimizeOptions` のような標準ライブラリの設定の構造体も、`try_from` に全フィールドを位置で渡すしかなかった。
- `Task.join` は同じ型の結果しか待てない。
- タスクの Console 出力は join の終わりまで保留され、長いタスクの途中経過が見えない。
- `shiki prove` の反例はバイト位置と SMT ソルバーの生のモデルで、どの値で失敗するのか読み取りにくい。

## 決定

### 不変条件を持つ構造体のリテラルと更新構文

- フィールドが見える場所（定義したモジュール、または他のモジュールの `pub` のフィールド）では、不変条件を持つ構造体を構造体リテラル `S { a: x, b: y }`、既定値を使うリテラル `S { a: x, .. }`、更新構文 `S { a: x, ..s }` で作れる。従来はいずれも `SHK-T012` だった。
- 値を作るとき、生成された `S.try_from` と同じ検査を宣言順のフィールドで行う。条件が偽なら `SHK-R004` で停止し、メッセージは `try_from` の `Err` と同じ（`Range invariant failed`、ビットフィールドは `Flags: a field does not fit in its bits (...)`）。条件の評価中のトラップはそのまま報告する。
- フィールドの式がすべて定数（リテラルと、整数・浮動小数点数のリテラルの符号反転）のリテラルは、コンパイル時に同じ検査を行い、偽なら `SHK-T012`（`this literal violates the invariant of S`）。総称の構造体と、定数でないフィールドを含むリテラルは実行時に検査する。
- フィールドへの代入 `s.a = x` は他のフィールドとの条件を確かめずに値を変えるので、従来どおり `SHK-T012`。メッセージは、リテラル・更新構文・`try_from` を案内する。
- 既定値だけのリテラル `S { .. }` の検査は従来どおりコンパイル時（[ADR 0111](0111-struct-default-field-values.md)）。
- `Err` で失敗を受け取りたい場合は `try_from` を使う。リテラルは、条件を満たすことが呼び出し側の責任である箇所（設定の定数、検査済みの値からの更新）を短く書くためのもの。
- `shiki prove` は、リテラルと更新構文で作る値について条件を `invariant` の検証条件にする。総称の構造体のリテラルは検証の対象外（`unknown`）とする。
- 標準ライブラリの設定の構造体（`MinimizeOptions`、`RootOptions` など、フィールドが `pub` で既定値を持つもの）は、名前付きのフィールドで作れる。名前付き引数の構文は追加しない。構造体リテラルが同じ役割を果たし、省略したフィールドは既定値で埋まるためである。

### `Task.zip`

- `Task.zip(t1, t2, ...)` は 2〜32 個のタスクを `Task.join` と同じ規則（引数の評価順、中止、タスク数の上限、子タスクの出力の順序）で待ち、結果を引数の順のタプルで返す。各タスクの戻り値の型は異なってよい。
- `Task.join` の型は変えない。同じ型のタスクを待つときは従来どおり配列を返す。`Task.join` の結果の型を引数の型の一致・不一致で配列とタプルに切り替えると、型推論の途中の型変数で結果の型が決まらず、読み手にも分かりにくいので、別の名前にした。
- インタープリター、ネイティブ、WASM、Playground では `Task.timeout` の中でも使える。JavaScript では `Task.join` と同じく、`await` で直接待つ場合だけ使える（`Task.timeout` は JavaScript で未対応のまま）。

### タスクの出力の逐次表示

- タスク群（`Task.join`、`Task.zip`、`Task.select`。インタープリターでは `Task.all` も）の出力は、まだ終わっていない最初のタスクの分を実行中に書き出す。後ろのタスクの出力は、それより前のタスクがすべて終わるまで保留し、終わった時点でまとめて書き出す。
- 出力のバイト列と並びは従来と同じで、各タスクを引数の順に続けて実行したときの出力になる。変わるのは書き出す時刻だけで、ADR 0145 が理由に挙げた決定性は保たれる。
- インタープリターは最初のタスクを呼び出し側のスレッドで実行して直接書き出し、ほかのタスクはスレッドで実行して共有の中継（`Relay`）に書く。呼び出し側は最初のタスクが終わった後、書き出せる出力が届くたびに起きて書き出す。この待ちは子タスクの待ちと同じくデッドロックの検出（[ADR 0136](0136-wait-limits-and-deadlock-detection.md)）では進展と数えない。従来は最後のタスクを呼び出し側のスレッドで実行していた。
- ネイティブ、WASM、Playground の協調的なスケジューラーは、タスクを 1 回進めるたびに先頭のタスクの出力を書き出す。JavaScript は先頭のタスクの出力をそのまま親の出力に渡す。
- 標準エラー（`eprintln`）は従来どおり保留せずに書く。

### 読める反例

- `shiki prove` の違反（`violations`）、`unknown` の範囲（`span`）、`ghost fn` の呼び出し（`counterexample.calls`）に、`startByte` に加えて 1 から数える `line` と `column`（文字単位）を入れる。
- `counterexample.values` に引数ごとの `{"name": ..., "value": ...}` を引数の順で入れる。値は Shiki の書き方で、整数、真偽値、文字列、`F64`・`F32`（`NaN`・`inf` を含む）、固定幅整数（符号を考慮）、構造体（`Range { lo: -3, hi: 4 }`）、タプル、列挙型（`Some(7)`、`None`）、配列（先頭の 16 要素と、それを超える長さ）を表示する。表せない値（`Map`、`Set` など）は SMT の項のまま。
- テキストの出力は `overflow may fail at file.shiki:4:3` と `counterexample: x = 9223372036854775807` の形にする。従来の JSON の行は出さない。`--format json` の既存のフィールド（`parameters`、`constructors`、`model`、`startByte`）は残す。

## 対象外とした項目

- **JavaScript の `Task.timeout`**: JavaScript の非同期ランタイムは中止をまだ持たず、`Task.zip` も `Task.timeout` の中では使えない（ビルド時の `SHK-B001`）。
- **`Map` と `Set` の反例の表示**: モデルの配列を有限のキーの集合として読み直す必要があり、[ADR 0092](0092-prove-rich-types.md) の「実在する有限の表」の検査と合わせて別に扱う。
- **関数の引数の名前付き指定**: 構造体リテラルで設定を渡せるので、関数呼び出しに名前付き引数の構文は追加しない。

## 互換性

- 従来 `SHK-T012` だった不変条件を持つ構造体のリテラル・更新構文の多くがコンパイルできるようになる。定数だけのリテラルで条件を満たさないものは引き続き `SHK-T012`。`tests/compile-fail/update_invariant.shiki` は `literal_invariant.shiki`（定数のリテラル）に置き換えた。
- `@bitfield` の構造体のリテラルと更新構文も、幅の検査付きで作れるようになる（[ADR 0108](0108-bitfields-and-endian-integers.md) では `SHK-T012`）。
- タスク群の出力の時刻が早くなる。並びと内容は変わらない。インタープリターでどのタスクが呼び出し側のスレッドで動くかが変わる（最後から最初へ）。
- `shiki prove` のテキスト出力の形式が変わる。JSON にはフィールドが増えるだけで、既存のフィールドは残る。
- `shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

- `tests/conformance/invariant-literals.shiki`（4 ターゲット）: 定義したモジュールのリテラル、更新構文、総称の構造体、ループの中のリテラル、`MinimizeOptions` の名前付きフィールドと既定値。
- `tests/conformance/task-zip.shiki`（4 ターゲット）: 型の異なる 2・3 個のタスク、入れ子の `Task.zip`、出力の順序。
- `backends.rs`: リテラルと更新構文の `SHK-R004` をインタープリターとネイティブで、`task_groups_stream_output_in_argument_order` で 4 ターゲットの逐次表示（先頭のタスクの 2 行目がタスク群の終了前に届くこと）と出力の並びを照合する。`javascript.rs` は同じトラップを JavaScript で照合する。
- `crates/shiki-interpreter/tests`: `packages.rs`（他モジュールのリテラル、実行時とコンパイル時の検査）、`semantics.rs`、`struct_defaults.rs`、`generics.rs`、`layouts.rs`（ビットフィールド）、`async.rs`（`Task.zip` と `Task.timeout`、型の誤り）。
- `proof.rs` の `counterexamples_show_positions_and_values_and_literals_check_invariants`: `invariant` の検証条件、行と列、引数ごとの値、テキストの出力。`prove/counterexample.rs` の単体試験は値の表示を確かめる。
