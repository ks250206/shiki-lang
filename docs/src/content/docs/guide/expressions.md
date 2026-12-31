---
title: 式と演算子
description: ブロックの値、セミコロン、パイプラインと演算子の優先順位を確認します。
---

## ブロックの値

`{ ... }` は式です。最後の式をセミコロンなしで書くと、その値がブロック全体の値になります。末尾の改行は値に影響しません。

```shiki
fn main() effects { Console } {
  let total = {
    let subtotal = 100 * 3
    subtotal + 30
  }
  println(total)
}
```

```text title="実行結果"
330
```

最後の式の後にセミコロンを書くと、その式は文になり、ブロックの値は `()` になります。

## 値を捨てる文

配列や `Map` の `push`・`insert`・`remove`、`sorted` などは元の値を変えず、新しい値を返します。戻り値を使わない `xs.push(2)` は何もしないので、型検査で `SHK-T015` になります。結果を同じ変数に代入してください。

```shiki
fn main() effects { Console } {
  let mut xs = [1]
  xs = xs.push(2)
  let _ = xs.len() + 1
  println(xs)
}
```

```text title="実行結果"
[1, 2]
```

```text
error[SHK-T015]: the result of xs.push(...) is discarded: push returns a new Array[Int] and does not change xs; write `xs = xs.push(...)` to keep it
```

対象は、エフェクトを持たない組み込みの演算・メソッド・構築子・リテラルの値を文として捨てた場合です。`println` のようにエフェクトを持つ呼び出し、`Unit` を返す式、`?`・`return`・`break` や代入を含む式、アフィン型の値を消費する呼び出し、利用者が宣言した関数とメソッドの呼び出し（本体の契約や `assert` を確かめるためにも呼ぶため）は対象外です。意図して捨てるときは `let _ = 式` と書きます。

文は改行かセミコロンで区切ります。括弧の中や、演算子の後のように式が続く位置では改行できます。`.` で始まる行は前の行の式を続けるので、メソッドの呼び出しやフィールドの参照を一行ずつ並べられます。間にコメントだけの行があってもかまいません。

`+` や `&&` などの二項演算子は、続きの行の先頭ではなく前の行の末尾に置きます。行の先頭に置くと、前の行で式が終わっているため `SHK-P001` になり、演算子を移す位置を示します。行頭の `-` と `!` は新しい式の前置演算子です。

```shiki
fn main() effects { Console } {
  let words = "b a c a"
    .split(" ")
    // 重複を除いてから並べる
    .iter()
    .filter(fn(w: String) { w != "c" })
    .collect()
  println(words)
  println(words
      .len())
}
```

```text title="実行結果"
["b", "a", "a"]
3
```

`shiki fmt` は `.` で始まる行を文より一段深く字下げします。

## パイプライン

`x |> f` は `f(x)`、`x |> f(a)` は `f(x, a)` と書くのと同じです。第 2 引数以降に渡したいときはプレースホルダ `_` を 1 つ置けます（`x |> f(a, _, b)`）。左の式は最初に一度だけ評価されます。

```shiki
fn add(x: Int, y: Int) -> Int { x + y }
fn sub(x: Int, y: Int) -> Int { x - y }
fn square(x: Int) -> Int { x * x }

fn main() effects { Console } {
  let result = 3 |> add(2) |> square
  let diff = 3 |> sub(10, _)
  println(result)
  println(diff)
}
```

```text title="実行結果"
25
7
```

## 暗黙ドット・オプショナルチェーン・null 合体

期待型が列挙型・`Option`・`Result` の位置では、型名を省いて `.Variant` と書けます。`Option[T]` に対しては `?.` で入れ子の `Option` を平坦化しながら安全にアクセスでき、`??` で `None` のときだけ右辺を遅延評価できます。

```shiki
enum Status { Pending, Done(Int) }
struct Profile { nickname: Option[String] }
struct User { profile: Option[Profile] }

fn label(s: Status) -> String {
  if s == .Pending { "waiting" } else { "done" }
}

fn main() effects { Console } {
  let s: Status = .Pending
  let guest = User { profile: None }
  let alice = User { profile: Some(Profile { nickname: Some("ali") }) }
  println(label(s))
  println(guest.profile?.nickname ?? "anonymous")
  println(alice.profile?.nickname ?? "anonymous")
}
```

```text title="実行結果"
waiting
anonymous
ali
```

## 比較の連鎖と `in` 演算子

`0 <= i < n` や `a == b == c` のように比較演算子を連鎖できます。途中の式は左から右に 1 回だけ評価され、短絡評価されます。

`x in container` は範囲（`0..<10`・`0..=10`・`'a'..='z'`）、`Array`、`Set`、`EnumSet`、`Map`（キー）、`String`（部分文字列）の所属を判定します。

```shiki
enum Role { Admin, Editor, Guest }

fn main() effects { Console } {
  let i = 5
  let role: Role = .Admin
  println(0 <= i < 10)
  println('m' in 'a'..='z')
  println(role in [.Admin, .Editor])
  println("ell" in "hello")
}
```

```text title="実行結果"
true
true
true
true
```

## 演算子の優先順位

上ほど強く結合します。同じ優先順位の二項演算子は比較、範囲、べき乗、null 合体、含意を除いて左から結合します。

| 演算 | 記号 |
| --- | --- |
| 呼び出し、フィールド、オプショナルチェーン、早期返却 | `()`、`.`、`?.`、`?` |
| 単項 | `-`、`!`、`~` |
| べき乗（右結合） | `**` |
| 乗除・剰余 | `*`、`/`、`%` |
| 加減算 | `+`、`-` |
| ビットシフト | `<<`、`>>` |
| ビット AND | `&` |
| ビット XOR | `^` |
| ビット OR | `\|` |
| 所属判定 | `in` |
| 大小比較・等値比較（連鎖可）、パターン判定 | `<`、`<=`、`>`、`>=`、`==`、`!=`、`is` |
| 論理 AND | `&&` |
| 論理 OR | `\|\|` |
| null 合体（右結合・遅延評価） | `??` |
| [整数範囲](../../next/collections/)（開発版）、[含意](../proof/#配列全体の性質を書く)（右結合） | `..<`、`..=`、`==>` |
| パイプライン | `\|>` |

前置の `await` は後置の呼び出し・フィールド・添字を対象にし、最初の `?` の手前で止まります。`await f()?` は `(await f())?`、`await f().g()?` は `(await f().g())?` と同じです。

代入は文として `=`、`+=`、`-=`、`*=`、`/=`、`%=` を使います。`0 <= x < 10` のような比較連鎖は途中の式を 1 回だけ評価する短絡 `&&` として動作し、`shiki prove` の契約にも書けます。`&&` と `||` は左辺で結果が決まると右辺を評価しません。`a ==> b` は `!a || b` と同じで、`a` が偽なら `b` を評価しません。

## べき乗を計算する

`2 ** 3 ** 2` は `2 ** (3 ** 2)` と同じで、512 です。単項の負号は先に結合するため、`-2 ** 2` は 4、`-(2 ** 2)` は -4 です。ビット XOR は `^`、ビット反転は単項の `~` を使います。`!` は `Bool` 専用です。

```shiki
fn main() effects { Console } {
  println(2 ** 3 ** 2)
  println(2.0 ** -2.0)
  println(2 ^ 3)
}
```

```text title="実行結果"
512
0.25
1
```

両辺は `Int` 同士または `F64` 同士にそろえます。`Int` では指数が負なら `SHK-R007`、結果が範囲外なら `SHK-R001` になります。`0 ** 0` は 1 です。

## 数値の境界

整数の除算はゼロ方向への切り捨てです。`-7 / 2` は `-3`、`-7 % 2` は `-1` です。整数のオーバーフローとゼロ除算は実行時エラーになります。シフト数は 0 から 63 までです。浮動小数点数は IEEE 754 の比較規則に従い、NaN は自分自身とも等しくなりません。
