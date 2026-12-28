---
title: ゼロコピーのビューと local
description: 配列や文字列の一部を複写せずに読む Slice[T]・StrView と、値が関数やブロックの外へ出ないことを型検査で確かめる local を説明します。
---

字句解析や CSV の行の分割のように入力の一部分を何度も読む処理では、`substring` や `slice` のたびに新しい文字列や配列を作ると、複写と割り当ての費用が積み重なります。ビュー `Slice[T]` と `StrView` は、元の `Array[T]`・`String` の記憶域を共有したまま範囲だけを持つ読み取り専用の値です。`local` を付けた引数と束縛は、その値とそこから借りた値が宣言したスコープの外へ出ないことを、型検査器が確かめます。

## ビューを作って読む

<!-- shiki-guide views: 複写せずに配列や文字列を読む Slice と StrView -->

`as_view()`・`as_slice()` は全体の、`view(lo, hi)` は位置 `lo..<hi` のビューを作ります。狭める・切り詰める・分割する操作の結果もビューで、要素も文字も複写しません。

```shiki
fn main() effects { Console } {
  let line = "  alpha, beta ,gamma  "
  let v = line.as_view().trim()
  println((v, v.len(), v[0], v.view(0, 5)))
  for part in v.split(",") {
    println(part.trim())
  }
  let xs = [3, 1, 4, 1, 5, 9]
  let s = xs.view(1, 5)
  println((s, s.len(), s[0], s.contains(5)))
  let (head, tail) = s.split_at(2)
  println((head, tail, s.iter().fold(0, fn(acc: Int, x: Int) -> Int { acc + x })))
}
```

```text title="実行結果"
("alpha, beta ,gamma", 18, 'a', "alpha")
alpha
beta
gamma
([1, 4, 1, 5], 4, 1, true)
([1, 4], [1, 5], 11)
```

- `StrView` は `String` と同じく文字の位置で数え、`len`・`find`・`trim`・`split_once`・`strip_prefix`・`lines`・`split_whitespace` などの探索と分割は同名の `String` のメソッドと同じ結果を返します。探索の引数には `String`・`StrView`・`Char` のどれでも渡せます。
- `Slice[T]` は `len`・`v[i]`・`get`・`first`・`last`・`contains`・`index_of`・`starts_with`・`ends_with`・`split_at`・`iter` と `for x in v` を持ちます。
- `to_string()`・`to_array()` だけが複写を作ります。ビューは元の値の記憶域全体を保持し続けるので、大きな入力の小さな部分を長く持つときは複写して元を手放します。
- `view(lo, hi)` の範囲外は `SHK-R007` で止まり、`slice(lo, hi)` は `None` を返します。
- 表示と `==` は元の型と同じです。`StrView` は `<` や `sorted()` で `String` と同じ順序に並びます。ビューは `Map`・`Set` のキーにも、JSON などのデータ交換の型にもならず、タスクや `Cell` にも渡せません。

## local で外へ出ないことを示す

引数に `local 名前: 型`、束縛に `let local 名前 = 式`（書き換えるなら `let local mut`）と書くと、その値とそこから借りた値（ビューの部分、捕捉したクロージャー、それらを含む構造体やタプル）が、関数やブロックの外へ出ないことを型検査器が確かめます。数値や `String` のように借用を含みえない値、`len()` や `to_string()` の結果は自由に返せます。

```shiki
struct Field { name: StrView, value: StrView }

fn parse(local line: StrView) -> Int {
  let local mut total = 0
  for part in line.split(";") {
    match part.split_once("=") {
      Some((k, v)) => {
        let f = Field { name: k.trim(), value: v.trim() }
        total += f.value.to_int().unwrap_or(0)
      },
      None => {},
    }
  }
  total
}

fn main() effects { Console } {
  let local input = "a = 1; b = 20; c = 300".as_view()
  println(parse(input))
}
```

```text title="実行結果"
321
```

`local` の値を返す、`local` でない変数へ代入する、`local` でない引数に渡すと `SHK-T016` で拒否されます。

```text
fn first(local xs: Slice[Int]) -> Slice[Int] { xs }
```

```text
error[SHK-T016]: local 'xs' cannot be returned from 'first': a local value must not outlive the call
```

```text
error[SHK-T016]: a value borrowed from local 'v' cannot be stored in 'out', which is not local; declare it with `let local mut out`
error[SHK-T016]: local 'v' is passed to parameter 'v' of 'keep', which is not local; declare it `local v`
error[SHK-T016]: local 't' escapes the block that declares 't'
```

- 利用者の関数の呼び出しの結果は、引数を借りません（関数は `local` の引数を返せないため）。
- 関数値・作用の操作・`Cell` などの共有値・`yield` には `local` の値を渡せません。`async fn`・`generator fn`・`extern "C" fn` の引数は `local` にできません。
- トレイトのメソッドの引数を `local` にすると、すべての実装も同じ引数を `local` にします。型の制約やトレイトオブジェクトを通した呼び出しは、宣言の `local` を使います。
- 検査は保守的です。拒否されたら `to_string()`・`to_array()` で複写するか、受け手の引数や変数に `local` を足します。`local` は検査だけで、実行結果は変わりません。

`local` は予約語ではありません。`let local = 1` や `fn f(local: Int)` のように、名前としても使えます。

## @no_alloc の中で使う

ビューを作る・狭める・切り詰める操作は割り当てないので、[ヒープに割り当てない関数](../no-alloc/) の中でも使えます。

```shiki
@no_alloc
fn count(local text: StrView, c: Char) -> Int {
  let mut n = 0
  for x in text.trim() {
    if x == c { n += 1 }
  }
  n
}

@no_alloc
fn sum(local xs: Slice[Int]) -> Int {
  let mut s = 0
  for x in xs { s += x }
  s
}

fn main() effects { Console } {
  let text = "  banana  "
  let xs = [1, 2, 3, 4, 5]
  println((count(text.as_view(), 'a'), sum(xs.view(1, 4))))
}
```

```text title="実行結果"
(3, 9)
```

`Option` や配列を返す `get`・`find`・`split` などは、従来どおり割り当てとみなします。インタプリタ・ネイティブ・WASI・JavaScript のどのターゲットでも結果は同じです。規則の詳細は [ADR 0252](https://github.com/ks250206/shiki-lang/blob/main/specification/0252-local-borrows-and-zero-copy-views.md) を参照してください。

## Core の経路でのビュー

`shiki run --pipeline core` は、出力を伴わないプログラムの配列・文字列・ビューを Core の中間表現に変換し、検証したうえで実行します。`local` の脱出は型検査（`SHK-T016`）で先に止まるため、どの経路を選んでも同じ診断になります。Core の検証器も、`local` の引数から借りた値を返したり、`local` でない引数に渡したりする中間表現を拒否します。`view(lo, hi)` は範囲外のとき `SHK-R007`「view lo..<hi out of bounds for length n」で止まり、位置は呼び出し全体です。位置は文字単位で数えるので、`"🍎式ABC".view(1, 3)` は `"式A"`（4 バイト）になります。詳しくは [ADR 0268](https://github.com/ks250206/shiki-lang/blob/main/specification/0268-core-arrays-strings-and-views.md) を参照してください。

## `affine` 値の直接同期 `local` 借用（Stage 2）

Stage 2 では、直接同期呼び出しの `local` 引数（`local s: Session` や `local self: Self`）を使って `affine` 構造体を消費せずに読み取り専用で借用できます。借用した引数からの move、非コピーフィールドの取り出し、再代入、非 `local` 引数への転送、脱出、および同一呼び出し内の借用・消費競合（`inspect(h, consume(h))` 等）は型検査と Core 検証器の両方で拒否されます。`async`・`extern`・`dyn` は対象外です。詳しくは [型で操作の順序を守る](../typestate/) および [ADR 0401](https://github.com/ks250206/shiki-lang/blob/main/specification/0401-affine-invariant-local-borrow-result-lint.md) を参照してください。

## `local` のコールバックは外側のハンドルを借用できる（Stage 2）

関数型の引数を `local f: fn(..) -> T` と宣言すると、「脱出せず、呼び出しの間だけ同期に呼ばれる」という約束になります。直接呼び出しに書いたクロージャと `use x <- f(..)` の後続は、外側の `affine`・`linear` 値を `local` 引数へ渡したり、コピー可能なフィールドを読んだりできます。消費もさせたい場合は、ちょうど 1 回呼ぶことを約束する `local once f: fn(..) -> T` にします。`async`・`dyn`・`extern "C"` のコールバックは対象外です。例と規則は [型で操作の順序を守る](../typestate/#コールバックと-use---の中で借用するstage-2) および [ADR 0405](https://github.com/ks250206/shiki-lang/blob/main/specification/0405-linear-types-and-non-escaping-use-borrow.md) を参照してください。
