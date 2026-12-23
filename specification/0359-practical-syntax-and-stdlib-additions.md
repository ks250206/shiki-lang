# ADR 0359 — 実用で不足する小さな構文と標準 API

採用。Issue #662。124 種の小さな書き方を試した結果から、繰り返し必要になる 9 候補を採用し、15 候補の採否と代わりの書き方を決める。実装は 2 段階に分ける。

- **Part 1（この ADR と同時に実装）**: ライブラリ、書式指定、診断。対象はインタープリター、Native Core、`js`、`wasm-gc`、`wasip2`。
- **Part 2（別の PR）**: 構文を変える 3 候補。1 候補ずつ実装する。#662 はその完了まで閉じない。

```shiki
struct Row { name: String, team: String, score: Int }

fn main() effects { Console } {
  let rows = [
    Row { name: "ana", team: "red", score: 7 },
    Row { name: "bo", team: "blue", score: 1200 },
    Row { name: "cy", team: "red", score: 950 },
  ]
  let ranked = rows.sort_by(fn(a, b) { a.team.cmp(b.team).then(b.score.cmp(a.score)) })
  println(ranked.iter().map(fn(r) { r.name }).collect())
  let teams = rows.group_by(fn(r) { r.team })
  for (team, members) in teams.iter() { println(f"{team:<6}{members.len():>3}") }
  println(rows.iter().map(fn(r) { (r.name, r.score) }).to_map())
  println([3, 1, 2].sorted_desc())
  println(Deque.from([1, 2]).push_front(0))
  println(f"[{1234.5:>10,.2}] [{-1000:,}] [{3.14159:08.2}]")
}
```

```text title="実行結果"
["bo", "cy", "ana"]
blue    1
red     2
Map{"ana": 7, "bo": 1200, "cy": 950}
[3, 2, 1]
Deque[0, 1, 2]
[  1,234.50] [-1,000] [00003.14]
```

## 選び方

既存の書き方が誤解を招くか、式を何度も重ねることになるものだけを採用する。同じ処理に名前を増やすだけの候補は採らない。

Stage 0 の凍結（[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)）は変えない。`specification/stage0-seed.json` の 33 ファイルに変更はない。Part 1 は凍結の対象外にあるメソッド表、評価器、prelude と Stage 2 だけで実装する。自己ホストのソース（`compiler/*.shiki`）は、Stage 0 が読める書き方に限る。新しい構文と f-string の新しい指定子は、シードを更新するまでそこで使わない。

## 採用した 9 候補

| # | 候補 | 判断 | 実装 |
| --- | --- | --- | --- |
| 1 | 同時代入 `(a, b) = (b, a)` | 採用 | Part 2 |
| 2 | 端を省く範囲 `a[2..]`、`a[..<2]` | 採用 | Part 2 |
| 3 | 配列の展開 `[0, ..a, 3]` | 採用 | Part 2 |
| 4 | `pairs.to_map()` | 採用 | Part 1 |
| 5 | `xs.group_by(f)` | 採用 | Part 1 |
| 6 | `xs.sorted_desc()` | 採用 | Part 1 |
| 7 | 比較の連結 `then` | 採用（`Int` のメソッド） | Part 1 |
| 8 | `Deque.from(xs)` | 採用 | Part 1 |
| 9 | 幅と精度の併用、桁区切り | 採用 | Part 1 |

### 1. 同時代入（Part 2）

```text
assignment = '(' place (',' place)+ ','? ')' '=' expression
```

- **型**: 右辺は左辺と同じ個数のタプル。各場所は [ADR 0088](0088-struct-field-updates.md) の代入先と同じ規則で検査する。個数の違いと型の違いは `SHK-T001`、`let mut` でない変数は `SHK-T004`。入れ子の組と複合代入（`+=` など）は認めない。
- **評価順**: 左辺の添字を左から評価し、評価するたびに範囲を確かめる。次に右辺をすべて評価し、最後に左の場所から順に書き込む。右辺が同じ変数を代入し直した場合は、ADR 0088 と同じく書き込む前に範囲を再度確かめる。範囲外は `SHK-R007` で、どの場所も変わらない。
- **重複した場所**: 同じ変数やフィールドを 2 度書いたものは `SHK-N002`。添字だけが違う場所は静的に区別できないので認め、値が等しければ右の代入が残る。
- **複製**: `(xs[i], xs[j]) = (xs[j], xs[i])` は、右辺の 2 要素を読み終えてから書き込む。`xs` が一意なら配列を複製しない。Part 2 で複製の回数を試験する。
- **曖昧さ**: `(a, b)` で始まる文は現在はタプルの式で、直後の `=` は `expected a variable, field or element to assign` になる。式を読んだ後に `=` があるときだけ場所の組と読み替えるので、既存の正しいプログラムの意味は変わらない。
- **今の書き方**: `xs = xs.swap(i, j)`、または `let t = a` を挟む。

### 2. 端を省く範囲（Part 2）

```text
index = expression '[' (expression '..' | ('..<' | '..=') expression) ']'
```

- **型と意味**: `a[i..]` は `a[i..<a.len()]`、`a[..<j]` は `a[0..<j]`、`a[..=j]` は `a[0..=j]` と同じ。対象は範囲の添字を受け付ける型だけ。`a` は一度だけ評価し、次に書いた端を評価する。範囲外の扱いは既存の範囲の添字と同じ。
- **曖昧さ**: `..` は更新構文 `S { ..base }`、既定値の `S { .. }`、可変長のパターンで使う。いずれも波括弧かパターンの中にあり、添字の角括弧の中には現れない。`a[2..]` は `..` の直後が `]` のときだけ端の省略と読む。`a[2..5]` は従来どおり構文エラーとし、`..<` か `..=` を案内する。`a[..]` は複製に見えて意味がないので認めない。
- **範囲の値**: `let r = 2..` のような端のない `Iterator` は作らない。終わらない走査は `count` と `take_while` の組で書く範囲を超えるため。
- **今の書き方**: `a[2..<a.len()]`、`a.skip(2)`、`a.take(2)`。

### 3. 配列の展開（Part 2）

```text
array   = '[' (element (',' element)* ','?)? ']'
element = expression | '..' expression
```

- **型と意味**: `..e` の `e` は `Array[T]`。イテレータは `collect()` で配列にしてから渡す。要素を左から順に評価し、展開する配列の長さの合計が分かってから 1 つの配列を作る。`[..a]` は `a` と等しい。
- **曖昧さ**: 式は `..` で始まらないので、配列リテラルの要素の先頭にある `..` は必ず展開になる。配列のパターン `[first, ..rest]` と同じ形になり、作る側と分解する側が揃う。
- **今の書き方**: `[0].concat(a).push(3)`。

### 4. `Iterator[(K, V)].to_map() -> Map[K, V]`

- 同じキーは最後の値が残る。`Map.from(配列)` と `to_sorted_map()` も同じ規則で、3 つの結果は等しい。`Map` はどれもキーの昇順で反復するので、`to_sorted_map` は順序を強調する別名として残す。
- キーは `Map` のキーにできる型。それ以外は `SHK-T008`。組でない要素のイテレータにはなく、`SHK-T001`。
- 配列には置かない。配列からは `Map.from(pairs)` か `pairs.iter().to_map()` と書く。配列で呼ぶと `.iter()` を案内する。
- `collect()` の集め先を代入先の型で変える案は採らない。`collect()` は常に配列を返す（[ADR 0115](0115-collection-and-numeric-api-additions.md)）。

### 5. `group_by(f) -> Map[K, Array[T]]`

- `Array[T]` と `Iterator[T]` の両方に置く。1 回の走査で配列を作る操作を両方に置く [ADR 0091](0091-sorting-helpers.md) の規則に従う。
- 離れた位置にある要素も、キーが等しければ同じ組に入る。組の中は入力順。空の入力は空の `Map`。
- `f` は各要素に 1 度、入力順に呼ぶ。イテレータでは要素を 1 つ取り出すたびに呼ぶ。コールバックのエフェクトは呼び出し元に移る。
- キーは `Map` のキーにできる型（`SHK-T008`）。

`group_by_key` の名前、型、動作は変えない。違いは次のとおり。

| | `group_by(f)` | `group_by_key(f)` |
| --- | --- | --- |
| まとめる範囲 | 全体 | 隣り合う要素だけ |
| 結果 | `Map[K, Array[T]]`（キーの昇順） | `Array[(K, Array[T])]`（入力順） |
| キーの条件 | `Map` のキーにできる型 | `==` で比べられる型 |
| `["a", "bb", "c"]` を長さで分けた結果 | `Map{1: ["a", "c"], 2: ["bb"]}` | `[(1, ["a"]), (2, ["bb"]), (1, ["c"])]` |

`group_by_key` の結果をそのまま `Map` にすると、同じキーの前の組が失われる。`shiki lint` はこの形（`xs.group_by_key(f).iter().to_map()`、`Map.from(xs.group_by_key(f))` など）を `SHK-W010` で警告し、`group_by` を案内する。同じ式の中で先に並べ替えているものと、連の長さを数えるような `Map` にしない使い方には警告しない。レシーバーの型も確かめ、組み込みの `Array` と `Iterator` だけを対象にする。利用者の型が定義した同名のメソッドには警告しない。

### 6. `Array[T].sorted_desc() -> Array[T]`

- `sorted()` と同じ順序を逆にした安定な整列。等しい要素は入力順のまま残るので、等しい要素を区別できるときは `sorted().reverse()` と異なる。`xs.top_k(xs.len())` と同じ並びになる。
- 浮動小数点数は `sorted()` の逆順で、NaN が先頭、`0.0` が `-0.0` の前に来る。文字列は Unicode スカラー値の順の逆。
- 要素が順序を持たなければ `SHK-T001`（`T does not implement Ord, which 'sorted_desc' needs to compare its elements`）。総称型の導出した `Ord` は型引数にも `Ord` を求めるので、`struct Boxed[T]` に `@derive(Ord)` があっても `Boxed[F64]` は並べられない。
- 手書きの `Ord` は、タプル、導出した構造体と列挙型、配列、`Option`、`order.Reverse` のどの深さにあっても使う。導出した `Ord` は宣言の順で比べる。
- イテレータには置かない。`sorted` もイテレータになく、`.collect()` を案内する。
- `sort_desc` という名前は使わない。この言語の整列は新しい配列を返し、`sorted` と対になる名前が読みやすい。キーで降順にするときは `sort_by_key(fn(x) { order.Reverse(x.score) })`。

### 7. `Int.then(other: Int) -> Int`

- この言語に `Ordering` 型はなく、`cmp`、`total_cmp`、`sort_by` の比較関数は負・0・正の `Int` で順序を表す。そのため `then` は `Int` のメソッドとする。自身が 0 以外なら自身を、0 なら `other` を返す。`(-3).then(5)` は `-3` で、値を -1・0・1 に丸めない。
- 引数は通常のメソッドと同じく先に評価する。比較の式は短く、エフェクトもないので、遅延版の `then_with(fn)` は置かない。重い比較を避けるときは `let c = a.x.cmp(b.x)` と `if c != 0 { c } else { ... }` で書く。
- `Ordering` 型の追加は採らない。`sort_by` と `Ord` の型が変わり、既存のプログラムが動かなくなる。
- `F64` に `cmp` はない。`a.x.total_cmp(b.x).then(...)` と書く。

### 8. `Deque.from(xs: Array[T]) -> Deque[T]`

- 先頭の要素が前になる。`xs` は変わらない。要素の型は引数か代入先から決まる。空の配列で決まらないときは `SHK-T003`。
- 型を明示する `Deque.from[T](xs)`（[ADR 0320](0320-explicit-type-arguments-on-builtin-polymorphic-calls.md)）はそのまま使える。
- 引数が配列でなければ `SHK-T001`。`Some(1)` やイテレータのように `iter` や `to_deque` を持つ値も受け付けない。個数が違えば `SHK-T002`。利用者が `Deque` という型を宣言した場合はその型を優先する。

### 9. 書式の幅と精度、桁区切り

[ADR 0318](0318-string-interpolation.md) の `spec` を次に置き換える。

```text
spec      = 'x' | 'X' | 'b' | 'o' | width? ','? precision?   （空は不可）
width     = [<>]? digits
precision = '.' digits 'f'?
```

- 書く順は `format` の書式（[ADR 0123](0123-format-every-value.md)）と同じ。`{x:8.2}`、`{x:<8.2}`、`{x:>8.2}`、`{x:08.2}`、`{n:,}`、`{n:>10,}`、`{x:,.2}` が使える。
- 処理の順は、精度で丸める、整数部を 3 桁ごとに区切る、幅まで埋める。幅は区切りと符号を含む文字数（Unicode スカラー値の個数）で数える。寄せ方を書かなければ右寄せ。
- 精度は `F64`、`,` は `Int` と `F64` だけ。ほかの型は `SHK-T001`。
- `08` のゼロは符号の後ろに入る（`-0003.14`）。寄せ方を書いたときは先頭のゼロを無視して空白で埋める ADR 0318 の規則は変えない。
- 次は構文エラー `SHK-P001`: ゼロ埋めと `,` の併用（`08,`）、基数と幅・精度・`,` の併用、幅のない寄せ方（`<`、`>.2`）、精度の数字の欠落（`8.`）、1,048,576 を超える幅、18 を超える精度。ゼロ埋めと桁区切りの併用は、埋めたゼロを区切るかどうかが言語によって違うので認めない。
- `NaN` と `inf` には精度と `,` を適用せず、幅だけを適用する。ゼロ埋めでは `NaN` も `00000NaN` のようにゼロで埋める。これは `format("{:08}", x)` と Core の既存の結果に揃える。変更前のインタープリターは、`f"{x:.2}"` の `x` が `NaN` か無限大のとき `SHK-R003` で止まり、Native Core と一致していなかった。
- 指数表記で表示される `F64` は区切らない。

公開メソッド `x.format(spec)` の書式と結果は変えない。`42.format("~>4")` は `~` で埋めた `Some("~~42")`、`(1.0 / 0.0).format("~.2")` は `None` のまま。

## `for (k, v) in m` の診断

`Map` と `EnumMap` を `for` で走査すると、キーだけが得られる。2 要素のタプルで受けると型エラーになるので、次の案内を加える。

```text
expected String, found (_, _); a for loop over a map yields only its keys; use .iter() for (key, value) pairs
```

対象の型は組み込みの `Map` と `EnumMap` だけで、利用者のトレイトが `entries()` を定義した型には案内を付けない。コードは `SHK-T001` のままで、位置は従来と同じくパターン。キー自体が 2 要素のタプルなら正しい書き方なので、エラーにも警告にもしない。`Map` の走査を組に変える案は、既存のプログラムを壊すので採らない。

## 採否を決めた 15 候補

`let mut (a, b)` だけを将来の候補として残し、ほかは採らない。すでに同じことができるものは「追加しない」とする。

| 候補 | 判断 | 理由 | 代わりの書き方 |
| --- | --- | --- | --- |
| `let mut (a, b)` | 保留 | 一部の変数だけを可変にする書き方と、フィールドのパターンでの意味を先に決める必要がある。Part 2 の同時代入の後に改めて決める | `let (x, y) = pair` の後に `let mut a = x` |
| `Map`・`Set` のリテラル | 採らない | `{ ... }` はブロック、構造体、クロージャの本体と見分けにくい。空のリテラルの型も決まらない | `Map.from([("a", 1)])`、`Set.from([1, 2])` |
| `try { }` | 採らない | `?` の戻り先が関数以外に増え、`return` や `defer` との関係が複雑になる | 小さな関数に分ける。`and_then`、`let Some(x) = e else { ... }` |
| 短いクロージャ `\|x\|` | 採らない | 同じものの書き方が 2 つになり、`\|\|` や `\|>` とも紛らわしい。引数の型は既に省略できる | `fn(x) { x + 1 }` |
| 内包表記 | 採らない | イテレータの連鎖と同じ処理で、評価順の規則がもう 1 組増える | `xs.iter().filter(p).map(f).collect()` |
| メソッドの参照 `String.len` | 採らない | 列挙子や関連関数の `T.name` と同じ形になり、総称メソッドの型引数も書けない | `fn(s) { s.len() }`。関数は名前をそのまま渡せる |
| 部分適用 | 採らない | 名前付き引数と既定値のある呼び出しで、引数の不足との区別がつかない | `fn(x) { add(1, x) }`、`x \|> add(1, _)` |
| `println` の複数の引数 | 採らない | 区切り文字の規則が必要になり、補間と役割が重なる | `println(f"{a} {b}")` |
| 書式の中央揃え・デバッグ・指数 | 補間には追加しない | `format` にある。補間は表の出力に必要な指定だけに絞る | `format("{:^9} {:?} {:.3e}", a, b, x)` |
| `round_to` | 採らない | 2 進数の `F64` では 10 進の桁に正確に丸められない。表示の丸めは書式で足りる | 表示は `f"{x:.2}"`、値は `(x * 100.0).round() / 100.0`、正確な 10 進数は `Decimal` |
| 基数を指定する整数の解析 | 追加しない | `Int.parse_radix` がある | `Int.parse_radix("ff", 16)` |
| `char_at` | 追加しない | `String.get` がある | `s.get(1)` は `Option[Char]` を返す |
| `to_title` | 採らない | 語の区切りと大文字の規則が言語によって違い、1 つの正しい結果がない | `split_whitespace` の各語に `w[0..<1].to_upper() + w[1..<w.len()].to_lower()` |
| ヒープから整列済みの配列への変換 | 採らない | 整列だけが目的ならヒープは要らない | `xs.sorted()`、`xs.top_k(k)`、`heap.iter().collect().sorted()` |
| `assert_eq` | 採らない | `assert a == b` が失敗時に両辺の値を示す | `assert a == b` |

既にある `f"{42:>6}"`、`f"{x:.2}"`、`f"{255:x}"`、`"abca".chars().counts()`、`for (k, v) in m.iter()`、`remove_at` には手を加えない。

## 実装

- **メソッド表**: `prelude.rs` の `signature` と `compiler/signatures.shiki` に `group_by`、`sorted_desc`、`then`、`to_map` を加える。凍結した検査器は要素とキーの条件を知らないので、型推論の後に `method_checks.rs` が検査する。Stage 2 は `finish_checked` で同じ条件を検査する。
- **Core**: `ir/prelude.shiki` の末尾に Shiki で書いた実装を置く。表明の失敗を示す `assertion_prelude` の UTF-8 の位置は、`pad_start` と `pad_end` の変更に合わせて直す。`group_by` はキーで安定に整列してから組を作るので、O(n log n) で終わり、組の配列を途中で複製しない。
- **`Deque.from`**: Stage 0 にはない。`builtin_args` が `((xs).iter().to_deque())` に変換してから渡す。Stage 2 の Core には `Deque` の型がなく、`wasip2` では `Deque` を使うプログラムをコンパイルできなかった。`wasm-gc` と `wasip2` では Core のプレリュードの `Deque` に変換する。この実装は `pop_front` のたびに残りの要素を複製するので、`native` と `js` では先頭を O(1) で取り出す従来の経路を使い続ける。
- **書式**: `lexer.shiki` の `format_spec` が指定子を 1 か所で解析し、検査、Core、インタープリター向けの変換が共有する。インタープリター向けには、式の値を 1 度だけ束縛し、公開メソッドの `format` を呼ぶ `match` 式に変換する。`format` は `NaN` と無限大に `None` を返すので、その場合は `to_string` と `pad_start` か `pad_end` で幅だけを整える。補間専用のメソッドや書式の印は作らない。プログラムから呼べる隠れた名前はなく、`~` を埋め文字に使う書式とも衝突しない。
- **`for` の案内**: 凍結した検査器は走査した値の型を報告しない。ホストは同じ式を `m.entries()` に置き換えて検査し直す。組み込みでは `Map` と `EnumMap` にだけあるメソッドなので、エラーが消えたときに限って案内を付ける。プログラム自身が `entries` という名前を宣言しているときは、検査した式の型が `Map` か `EnumMap` であることも確かめ、確かめられなければ案内を付けない。追加の検査はエラーの後だけに行う。

調べる中で見つかった次の不一致も直した。いずれも新しい API の結果に現れる。

- Stage 2 の Core に `cmp` の変換がなく、`a.cmp(b)` を含むプログラムは従来の経路に切り替わっていた。整数、`Bool`、`Char`、`String` とそれらのタプルを Core の比較に変換する。F64 の `total_cmp` も Core で計算する。JavaScript の数値は NaN の符号を保つとは限らないので、`js` の `total_cmp` は従来の経路のままにする。
- Core は、利用者が書いた `Ord` の実装を使わず構造の順に比べていた。`cmp`、`<`、`sorted`、`sorted_desc`、`sort_by_key`、`min_by_key`、`max_by_key` などが使う Core の比較 `value.cmp` を、型ごとの比較関数に展開する。展開は型の中を再帰的に調べ、手書きの `cmp` を持つ型があれば必ずそれを呼ぶ。比較関数は型ごとに 1 つ作り、再帰する列挙型も扱う。どの比較を使うかは宣言だけで決まるので、各宣言を型引数を代入せずに 1 度だけ調べる。`enum Nest[T] { End(T), More(Nest[(T, T)]) }` のように自身を別の型引数で含む型は、具体化した型に終わりがないからである。`order.Reverse` も同じで、`sort_by_key(fn(x) { order.Reverse(x) })` が昇順になっていた。
- `js` の従来の経路は、[ADR 0121](0121-nested-string-display.md) の表示の形を型ごとに 1 つずつ作っていた。`enum Nest[T] { End(T), Left(Nest[Array[T]]), Right(Nest[Option[T]]) }` のように自身を別の型引数で含む型では終わらない。宣言ごとに、型引数の形から表示の形を作る関数を 1 つ出力し、フィールドとヴァリアントの形は値を表示するたびに作る。具体化した型は値の数だけ増えうるので、作った形は保持しない。深さに上限はなく、`Char` はどの深さでも `'x'` と表示する。Core の経路と同じ方式である。
- Core から生成した JavaScript の値は宣言の順を持たないので、導出した `Ord` が名前の順で比べていた。`js` でも宣言の順で比べる関数に展開する。
- Core の `Map` と `Set` は、列挙型と構造体のキーを宣言の順で反復していた。[ADR 0104](0104-standard-traits-and-derive.md) は、`Ord` と関係なく型・ヴァリアント・フィールドの名前と値で決まる順序を定めている。`Map`、`Set`、`group_by` のキーの比較を `value.cmp` から分ける。名前の順が宣言の順と同じ型では `value.cmp` のままで、違う型では、Stage 2 は型ごとの比較関数に展開し、Rust 版の変換は Core の比較 `value.key` を使う。Native のハッシュ表は宣言の順で並べるので、そのような型のキーには使わない。`enum Key { Z, A }` のキーは、どの環境でも `A`、`Z` の順になる。
- Stage 2 の検査器は、総称型の `Ord` の実装があれば型引数の条件を確かめずに `sorted` などと、値どうしの `cmp`、`min`、`max` を認めていた。
- Core から生成した JavaScript が `Map` と `Set` を内部の木（`WgMap { ... }`）として表示し、同じ要素でも挿入順が違うと等しくないと判定することがあった。
- `wasip2` には小数点以下の桁数を指定する整形がなく、`{x:.2}` と `to_fixed` をコンパイルできなかった。WASI には書式のホスト関数がないので、書式用プレリュードの `format_fixed` が F64 の正確な値を整数で計算し、ほかの環境と同じく偶数への丸めで整形する。精度のない `{x:,}` や `{x:30}` では `format_shortest` が、読み戻すと同じ値になる最短の 10 進表記を整数の計算で求める。
- Core の `pad_start` と `pad_end` は、負の幅や 1 MiB を超える結果を受け付け、`Int.MIN` では引き算がオーバーフローしていた。インタープリターと同じ `SHK-R007` で停止する。
- Stage 2 の `wasm-gc` は文字列の大小を比べられず、文字列をキーに持つ `Map` や文字列の整列を Rust 版の変換に任せていた。

次の制限は以前からあり、この ADR では変えない。

- `wasip2` の `println(x)`、`f"{x}"`、`to_string` は、`F64` を最大 16 桁ほどで打ち切る。書式指定のある補間だけが正確な最短表記になる。
- `wasm-gc` と `wasip2` は公開メソッド `format` をコンパイルできない（`SHK-B001`）。
- Core には要素を直接比べる `is_sorted`、`min`、`max`、`top_k` がない。`native` と `js` は従来の経路で処理し、`wasm-gc` と `wasip2` は `SHK-B001` で断る。
- `wasm-gc` と `wasip2` は型引数ごとに Wasm の型を作るので、`Nest[(T, T)]` を含む `Nest[T]` のように具体化に終わりがない型をコンパイルできない（`SHK-B001`）。Stage 2 は、この型の `==` や表示でも検査が終わらなかった。Rust 版と同じ深さ 32、大きさ 256 の上限で断る。
- `wasip2` は、名前付きのフィールドを持つヴァリアント（`Named { y: Int }`）を含むプログラムをコンパイルできない。
- `F64` の最短表記が 2 つあるとき（`1000000000000000.25` の `.2` と `.3`）、Native の表示はほかの環境と違うことがある。
- Stage 2 の検査器は、`<`、`sort_by_key`、`top_k` の条件をホストより緩く調べる。
- Stage 2 の検査器は、`@derive(Eq, Ord)` などを付けた型のフィールドが、そのトレイトを実装するかを調べない。ホストは `SHK-T007` で拒否する。
- `wasm-gc` と `wasip2` の `async fn main` は、プレリュードを必要とする操作（整列、`Map`、幅の指定など）をコンパイルできない。
- `wasm-gc` と `wasip2` は、`sort_by_key` や `group_by` のようなプレリュードのメソッドにエフェクトを持つ関数を渡せない。

## 互換性

削除や型の変更はない。`shiki compat --against specification/edition-2026.json` は追加だけを示す。次の 2 点は変わる。

- 組み込みの型に対して利用者のトレイトが `group_by`、`sorted_desc`、`then`、`to_map` を定義していた場合、[ADR 0174](0174-traits-for-built-in-types.md) の規則により組み込みのメソッドを優先する。`Trait.group_by(xs, f)` の形で利用者の実装を呼べる。
- 補間でこれまで構文エラーだった指定子が意味を持つ。正しかった指定子の結果は、`NaN` と無限大の停止を除いて変わらない。

ランタイム ABI v3、スロット ABI v3、プロバイダー ABI v1、ホストプロバイダー ABI v2 は変えない。

## 試験

`crates/shiki-cli/tests/selfhost_practical_additions.rs` で、各 API と指定子をインタープリター、Native Core、`js`、`wasm-gc`、`wasip2` で実行し、出力をバイト単位で比べる。空の入力、重複したキー、離れた同じキー、NaN と負のゼロ、安定性、文字列、手書きの `Ord` とその入れ子、列挙型のキーの反復順、`then` の 3 通りの連結、`Int.MIN`、UTF-8 を含む幅、65,536 文字を超える幅を含める。不正な指定子、型の誤り、`for (k, v) in m` の案内は、ホストと Stage 2 の両方で確かめる。
