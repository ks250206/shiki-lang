---
title: パターンマッチ
description: match のパターン、ガード、網羅性検査と到達不能な分岐。
---

`match 値 { パターン => 式, ... }` は上から順に照合し、最初に一致した分岐の式を評価します。どの分岐からも同じ型の値を返します。

## ガードを使う

パターンの後ろの `if` はガードです。パターンで取り出した値を使って、追加の条件を指定できます。

```shiki
fn classify(x: Int) -> String {
  match x {
    0 => "zero",
    n if n > 0 => "positive",
    _ => "negative",
  }
}

fn main() effects { Console } {
  println(21 |> classify)
}
```

```text title="実行結果"
positive
```

| パターン | 一致する値 |
| --- | --- |
| `0`、`true`、`"ok"`、`'A'`、`()` | 指定した値 |
| `n` | 任意の値。分岐内で `n` として使える |
| `_` | 任意の値。名前は付けない |
| `Some(n)` | `Some` の中身を `n` に束縛できる値 |
| `Ok(Some(true))` | 入れ子の形と中身の両方が一致する値 |
| `(a, (b, _))` | タプルの各要素が一致する値 |
| `P { x, y: 0, .. }` | 構造体 `P` のうち `y` が `0` の値。`x` を束縛する |
| `1..=9`、`0..<10`、`'a'..='z'` | 範囲に入る整数・固定幅整数・文字 |
| `[]`、`[x]`、`[first, ..rest]`、`[.., last]` | 長さと要素が一致する配列 |
| `n @ 1..=9` | 右側に一致した値全体を `n` に束縛する |
| `mut n` | 任意の値。分岐内で書き換えられる `n` として使える |
| `.Variant`、`.Variant(x)` | 照合対象の列挙型から型名を省略した列挙子 |
| `"Bearer " .. token` | 指定した接頭辞で始まる文字列。残りを `token` に束縛する |

浮動小数点のリテラルはパターンに使えません。比較が必要ならガードを使います。

## ガードの評価順序

照合対象の式は最初に一度だけ評価されます。ガードは上の分岐から順に、その分岐のパターンが一致して名前を束縛した後にだけ評価されます。ガードが偽なら、すでに取り出した値のまま次の分岐へ進みます。先に選ばれた分岐より下のガードは評価されないので、下のガードが `0` で割る式を含んでいても `SHK-R002` にはなりません。ガードの式がトラップする場合は、そのガードの式の位置が報告されます。

```shiki
fn pick(o: Option[Result[Int, Int]], k: Int) -> Int {
  match o {
    Some(Ok(x)) if x > 100 => 1,
    Some(Ok(x)) if x / k > 2 => 2,
    Some(Ok(x)) => 3 + x,
    Some(Err(e)) => -e,
    None => 0,
  }
}

fn main() effects { Console } {
  println(pick(Some(Ok(200)), 0))
  println(pick(Some(Ok(9)), 1))
  println(pick(Some(Err(4)), 0))
}
```

```text title="実行結果"
1
2
-4
```

1 行目では最初の分岐が選ばれるため、2 番目のガードの `x / k`（`k` は `0`）は評価されません。`pick(Some(Ok(9)), 0)` なら 1 番目のガードが偽になり、2 番目のガードが `x / k` の位置で `SHK-R002` を報告します。

Core が対応する範囲では、`shiki run --pipeline core` は `match` を Core IR の決定木に変換します（ADR 0266、0428）。列挙型は 1 回の `switch` でペイロードをブロック引数として受け取り、構造体とタプルはフィールドを読むだけで、`Bool` と整数リテラルは分岐で調べます。

`Some(1 | 2) | None` のように or パターンを入れ子にできます。各選択肢では同じ名前を同じ型で束縛します。最初に一致した選択肢の値でガードを 1 回だけ評価し、偽なら次のアームに進みます。`shiki build <file> --target core-ir` で決定木を確認できます。範囲、`名前 @ パターン`、スライス、文字列の前方一致など、Core が対応していないパターンでは、`--pipeline auto` が従来の評価器を使います。

## `is` 式と文字列プレフィックスパターン

`expr is pattern` は値がパターンに一致するかを `Bool` で返します。`"Bearer " .. token` は文字列の先頭一致と残りの切り出しを同時に行います。

```shiki
enum State { Idle, Running(Int), Done }

fn parse_auth(header: String) -> String {
  match header {
    "Bearer " .. token => token,
    "Basic " .. _ => "basic",
    _ => "none",
  }
}

fn main() effects { Console } {
  let s = State.Running(3)
  println(s is .Running(1..=5))
  println(s is .Idle | .Done)
  println(parse_auth("Bearer secret-123"))
}
```

```text title="実行結果"
true
false
secret-123
```

## 構造体・範囲・配列のパターン

構造体のパターン `P { x, y: 0, .. }` はフィールドを名前で照合します。`x` だけを書くと `x: x` と同じで、フィールドの値を同じ名前で束縛します。`..` を書かない場合はすべてのフィールドを並べます（足りないと `SHK-T002`）。範囲のパターン `lo..=hi`（両端を含む）と `lo..<hi`（上端を含まない）は整数、固定幅整数、文字に使え、両端にはリテラル、定数、`Int.MIN` や `U8.MAX` のような整数型の上限・下限を書けます。配列のパターンは長さも照合し、`..rest` は途中の要素を新しい配列として束縛します。

```shiki
struct Point { x: Int, y: Int }

fn place(p: Point) -> String {
  match p {
    Point { x: 0, y: 0 } => "原点",
    Point { x: 0, .. } => "y 軸",
    Point { x, y: 1..=9 } => format("x = {}、y は 1 桁", x),
    _ => "その他",
  }
}

fn total(xs: Array[Int]) -> Int {
  match xs {
    [] => 0,
    [first, ..rest] => first + total(rest),
  }
}

fn ends(xs: Array[String]) -> String {
  match xs {
    [] => "空",
    [only] => only,
    [first, .., last] => first + "…" + last,
  }
}

fn grade(score: Int) -> String {
  match score {
    s @ 90..=100 => format("A ({})", s),
    60..<90 => "B",
    _ => "C",
  }
}

fn main() effects { Console } {
  println(place(Point { x: 0, y: 5 }))
  println(place(Point { x: 3, y: 4 }))
  println(total([1, 2, 3, 4]))
  println(ends(["月", "火", "水"]))
  println(grade(95))
  let Point { x, y: mut height } = Point { x: 2, y: 10 }
  height += x
  println(height)
}
```

```text title="実行結果"
y 軸
x = 3、y は 1 桁
10
月…水
A (95)
12
```

- 整数と固定幅整数のリテラルと範囲は、型の最小値から最大値までをすべて覆えば網羅的です（`v: U8` に対する `0..=127` と `128..=255`、`0u8..=255u8`）。覆っていない値があると、診断がその値（`255` など）を示します。文字と文字列のリテラル、文字の範囲を並べても網羅的にはならないので、最後に `_` などで残りを扱います。下限が上限を超える範囲（`9..=1`、`1..<1`）は `SHK-T001` です。
- 配列のパターンは長さの場合分けとして網羅性を調べます。`[]` と `[first, ..rest]` の 2 つで全ての配列を扱えます。
- `名前 @ パターン` は右側に一致した値全体を名前に束縛します。`(1 | 2)` のように括弧でパターンをまとめられます。
- パターンの名前は書き換えられません。`mut x` と書くと、分岐やブロックの中で書き換えられる複製として束縛します（`let (mut a, mut b) = (1, 2)`）。

## フィールドに名前を付けた列挙子

列挙子のペイロードは `Circle(F64)` のような位置で並べる形のほかに、`Rect { w: F64, h: F64 }` のように名前を付けたフィールドでも宣言できます。構築も分解も構造体と同じ書き方です。

```shiki
enum Shape {
  Circle(F64),
  Rect { w: F64, h: F64 },
}

fn area(s: Shape) -> F64 {
  match s {
    Shape.Circle(r) => 3.0 * r * r,
    Shape.Rect { w, h } => w * h,
  }
}

fn main() effects { Console } {
  let r = Shape.Rect { h: 3.0, w: 2.0 }
  println(area(r))
  println(r)
  if let Rect { w, .. } = r {
    println(w)
  }
}
```

```text title="実行結果"
6
Rect { h: 3, w: 2 }
2
```

- 同じファイルの列挙型なら `Rect { .. }` のように列挙型の名前を省けます。他のモジュールの列挙子は `geo.Shape.Rect { w: 1.0, h: 2.0 }` と書きます。
- フィールドは構造体と同じく全て指定して構築し、パターンでは `..` で残りを無視できます。`s.w` のようにフィールドを直接読むことはできないので、パターンで取り出します。

## 網羅性を確認する

ガードが偽になる可能性があるため、ガード付きの分岐だけではそのパターン全体を扱ったことになりません。次の例では `Some(0)` や `Some(-1)` を受け取る2番目の分岐が必要です。

```shiki
fn describe(x: Option[Int]) -> String {
  match x {
    Some(n) if n > 0 => "positive",
    Some(_) => "not positive",
    None => "missing",
  }
}

fn main() effects { Console } {
  println(describe(Some(0)))
}
```

```text title="実行結果"
not positive
```

分岐を削除して値の扱いが漏れると `SHK-M001`、先頭に `_` を置くなどして後続の分岐に到達できなくなると `SHK-M002` が報告されます。`SHK-M001` は足りない分岐の例を示します。上の例から `None` の分岐を消すと、``non-exhaustive match: missing `None`; add the case or an unguarded wildcard`` になります。`shiki check`、`shiki lint`、エディターでも、実行する前に報告されます。

## 一つのパターンに注目する

`if let` では一致したときだけ変数を束縛します。`while let` は反復ごとに値を一度だけ取り出し、一致しないと終了します。次の例では、文字列の配列を先頭から調べて整数だけを足します。配列の末尾で `get` が `None` になり、反復が終わります。

```shiki
fn main() effects { Console } {
  let data = ["12", "?", "30"]
  let mut i = 0
  let mut total = 0
  while let Some(text) = data.get(i) {
    if let Some(n) = text.to_int() {
      total += n
    }
    i += 1
  }
  let first = if let Some(text) = data.first() { text } else { "なし" }
  println(first)
  println(total)
}
```

```text title="実行結果"
12
42
```

`text` や `n` は一致したブロックの中で使えます。`else` を省略するとき、成功時のブロックの値は `Unit` にします。値の移動には通常の `match` と同じ規則があり、反復の外で作ったアフィン値を `while let` の中で消費するには、`let mut` の変数に置いて反復ごとに代入し直します（[ループでハンドルを更新する](../typestate/#ループでハンドルを更新する)）。

`if let` と `while let` の値の後には `&&` で条件を続けられます。条件はパターンが一致したときだけ評価し、パターンで束縛した変数を使えます。

```shiki
fn main() effects { Console } {
  let scores = [72, 95, 40]
  if let Some(top) = scores.get(1) && top >= 90 {
    println(format("excellent {}", top))
  }
  let mut i = 0
  while let Some(s) = scores.get(i) && s >= 50 {
    i += 1
  }
  println(i)
}
```

```text title="実行結果"
excellent 95
2
```

`if let P = a && b` の `&&` より後は条件として読みます。値そのものを `a && b` にしたいときは `(a && b)` と括弧で囲みます。

`&&` の後に `let` を書くと、もう一つのパターンを続けられます。先頭に真偽値の条件を置いてもかまいません。前の `let` で束縛した変数は、後の条件と本体で使えます。どれかが一致しないか条件が偽になると、残りは評価せずに `else` 側へ進み、`while` では反復を終えます。

```shiki
fn label(name: Option[String], age: Option[Int]) -> String {
  if let Some(n) = name && n != "" && let Some(a) = age && a >= 0 {
    format("{} ({})", n, a)
  } else {
    "不明"
  }
}

fn main() effects { Console } {
  println(label(Some("Ada"), Some(36)))
  println(label(Some("Ada"), None))
  let rows = [Some(3), Some(4), None, Some(5)]
  let mut i = 0
  let mut sum = 0
  while i < rows.len() && let Some(v) = rows[i] {
    sum += v
    i += 1
  }
  println(sum)
}
```

```text title="実行結果"
Ada (36)
不明
7
```

## 終了時の値を受け取る

`loop` は `break` まで繰り返します。`break 値` を使うと、その値が `loop` の結果になります。ここでは 100 以上になる最初の 2 のべき乗を探します。

```shiki
fn main() effects { Console } {
  let mut n = 0
  let capacity = loop {
    let size = 2 ** n
    if size >= 100 { break size }
    n += 1
  }
  println(capacity)
}
```

```text title="実行結果"
128
```

複数の `break` から値を返すときは型をそろえます。値を書かない `break` は `Unit` を返します。`while`、`while let`、`for` では値なしの `break` を使います。

## 複数のパターンをまとめる

`|` で区切ったパターンは、どれか一つに一致すれば一致します。入れ子の位置にも書けます。すべての選択肢で同じ名前を同じ型で束縛します。束縛する名前がそろっていないと `SHK-M004`、型が違うと `SHK-T001` になります。

```shiki
enum Shape {
  Circle(Int),
  Square(Int),
  Point,
}

fn size(s: Shape) -> Int {
  match s {
    Shape.Circle(n) | Shape.Square(n) => n,
    Shape.Point => 0,
  }
}

fn kind(c: Char) -> String {
  match c {
    'a' | 'e' | 'i' | 'o' | 'u' => "母音",
    _ => "その他",
  }
}

fn main() effects { Console } {
  println(size(Shape.Square(3)))
  println(kind('e'))
  println(if let Some(1 | 2) = Some(2) { "小さい" } else { "大きい" })
}
```

```text title="実行結果"
3
母音
小さい
```

前の分岐や前の選択肢がすでに一致する選択肢は `SHK-M002` になります。

## 一致しなければ抜ける

`let パターン = 値 else { ... }` は、一致すればパターンの名前をブロックの残りで使え、一致しなければ `else` のブロックを実行します。`else` のブロックは `return`、`break`、`continue` などで必ず抜けます。抜けずに終わると `SHK-T005` です。

```shiki
fn add_pair(text: String) -> Int {
  let Some((left, right)) = text.split_once(",") else {
    return -1
  }
  let Some(a) = left.to_int() else {
    return -2
  }
  let Some(b) = right.to_int() else {
    return -3
  }
  a + b
}

fn main() effects { Console } {
  println(add_pair("20,22"))
  println(add_pair("20"))
  println(add_pair("x,1"))
}
```

```text title="実行結果"
42
-1
-2
```

いつも一致するパターン（`let v = x else { ... }`）は `else` を実行できないので `SHK-M002` になります。`else` のない `let` に `Some(v)` のようなパターンを書くと `SHK-M001` で let-else が案内されます。

## 外側のループを抜ける

ループの前に `'名前:` と書くと、`break '名前` と `continue '名前` で内側のループからそのループを対象にできます。途中の `defer` は通常の `break` と同じく内側から実行されます。値付きの `break '名前 値` は対象が `loop` のときに使えます。

```shiki
fn main() effects { Console } {
  let grid = [[1, 2, 0], [3, -1, 4], [5, 6, 7]]
  let mut total = 0
  'rows: for row in grid {
    for cell in row {
      if cell == 0 { continue 'rows }
      if cell < 0 { break 'rows }
      total += cell
    }
  }
  println(total)
}
```

```text title="実行結果"
6
```

ラベルは関数、クロージャー、`defer` の本体の外には届きません。存在しないラベルは `SHK-T005` で、近い名前の候補を示します。
