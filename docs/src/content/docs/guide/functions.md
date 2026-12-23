---
title: 関数と制御フロー
description: 関数の定義、条件分岐、再帰、while と副作用の宣言。
---

## 引数と戻り値

`fn` の後に関数名、引数と型、`->` の後に戻り型を書きます。戻り型を省略すると `Unit` になります。トップレベルの関数は宣言順に関係なく呼び出せます。

```shiki
fn abs(n: Int) -> Int
  requires n != Int.MIN
{
  if n < 0 { -n } else { n }
}

fn main() effects { Console } {
  println(abs(-7))
}
```

```text title="実行結果"
7
```

`if` は式です。条件には `Bool` が必要で、値を返す両分岐の型は一致させます。`else` のない `if` は `Unit` を返します。上の例の `requires` は符号を反転できない最小値を除く[事前条件](../../guide/contracts/)です。

## 再帰と早期リターン

`return` はその関数の実行を直ちに終えます。次の例はユークリッドの互除法で最大公約数を計算します。

```shiki title="gcd.shiki"
fn gcd(a: Int, b: Int) -> Int
  requires a >= 0 && b >= 0
{
  if b == 0 { return a }
  gcd(b, a % b)
}

fn main() effects { Console } {
  println(gcd(48, 18))
}
```

```text title="実行結果"
6
```

関数の呼び出しの深さは、インタプリタ・ネイティブ・WASM・JavaScript のどれでも 10,000 までです。超えると `SHK-R005` で止まります。JavaScript ではエンジンのスタックが先に尽きることがあり、そのときも `SHK-R005` になります。ネイティブでも、局所変数の多い関数を数千段再帰するとスタックが先に尽き、`SHK-R005` になることがあります。反復回数が大きい処理には `while` を使えます。

値の入れ子にも上限があります。`Cons(Int, List)` のような再帰的な `enum` を 100,000 段を超えてつなげると、同じ `SHK-R005`（`value depth limit exceeded`）で止まります。長い列には `Array` を使ってください。上限の理由は [ADR 0117](https://github.com/ks250206/shiki-lang/blob/main/specification/0117-depth-limits.md) と [ADR 0354](https://github.com/ks250206/shiki-lang/blob/main/specification/0354-linear-string-positions-and-accumulation.md) にあります。

## 繰り返し

`while 条件 { ... }` は条件が真の間、本体を繰り返します。条件を毎回評価し、本体とループ全体の型は `Unit` です。

```shiki
fn sum(n: Int) -> Int {
  let mut i = 1
  let mut total = 0
  while i <= n {
    total += i
    i += 1
  }
  total
}

fn main() effects { Console } {
  println(sum(10))
}
```

```text title="実行結果"
55
```

## 引数の型を省略したクロージャー

`fn(x) { ... }` のように、クロージャーの引数の型は期待される関数型があれば省略できます。メソッドや関数の引数、型注釈付きの `let`、フィールド、戻り値などから型が決まります。

```shiki
fn apply(f: fn(Int, Int) -> Int, a: Int, b: Int) -> Int {
  f(a, b)
}

fn main() effects { Console } {
  let squares = [1, 2, 3, 4].iter().map(fn(x) { x * x }).collect()
  println(squares)
  println([1, 2, 3].iter().fold(0, fn(acc, x) { acc + x }))
  println(apply(fn(a, b) { a * b }, 6, 7))
  let double: fn(Int) -> Int = fn(x) { x * 2 }
  println(double(21))
}
```

```text title="実行結果"
[1, 4, 9, 16]
6
42
42
```

期待される型がない `let f = fn(x) { x + 1 }` は `SHK-T003` になり、`fn(x: Int)` のような注釈を案内します。作用は推論しないので、`effects { ... }` は従来どおり書きます。

## 可変変数の捕捉

クロージャーは `let mut` の変数も使えます。捕捉するのはクロージャーを作った時点の値で、後から変数に代入してもクロージャーの中の値は変わりません。

```shiki
fn main() effects { Console } {
  let mut rate = 3
  let scale = fn(x: Int) -> Int { x * rate }
  rate = 10
  println((scale(2), rate))
  let mut total = 0
  for v in [1, 2, 3] {
    total += v
  }
  let report = fn() -> String { format("total {}", total) }
  println(report())
}
```

```text title="実行結果"
(6, 10)
total 6
```

クロージャーの中から捕捉した変数へ代入すると `SHK-T004` になります。外側の変数を更新したいときは、新しい値をクロージャーから返して外側で代入するか、`for` ループで書くか、次の `Cell` を使います。詳しくは [ADR 0139](https://github.com/ks250206/shiki-lang/blob/main/specification/0139-closure-capture-by-value.md) にあります。

## 共有される可変状態（Cell）

クロージャーと外側で同じ値を読み書きしたいときは、`Cell[T]` に入れます。`Cell.new(v)` で作り、`get()` で読み、`set(v)` で書き、`update(f)` で今の値に関数を適用して書き戻し、`replace(v)` で書き込んで前の値を受け取ります。`Cell` の値を複製（代入、引数、捕捉）しても同じ記憶域を指します。どの操作も `State` エフェクトを行うので、使う関数とクロージャーに `effects { State }` を書きます。

```shiki
type Counter = fn() -> Int effects { State }

fn counter() -> Counter effects { State } {
  let n = Cell.new(0)
  fn() effects { State } {
    n.update(fn(x: Int) { x + 1 })
    n.get()
  }
}

fn main() effects { Console, State } {
  let total = Cell.new(0)
  [1, 2, 3].iter().for_each(fn(x: Int) effects { State } { total.set(total.get() + x) })
  println(total.get())
  let next = counter()
  println((next(), next(), next()))
  let log: Cell[Array[String]] = Cell.new([])
  for w in ["a", "b"] {
    log.update(fn(xs: Array[String]) { xs.push(w) })
  }
  println((log.get(), log))
}
```

```text title="実行結果"
6
(1, 2, 3)
(["a", "b"], <Cell>)
```

- `Cell` に入れられるのはデータだけです。関数、イテレーター、別の `Cell`、トレイトオブジェクト、ホストのハンドルを含む型は `SHK-T007` になります。
- `Cell` 同士は `==` で比べられず、JSON などに直列化できません。表示は中身を読まずに `<Cell>` です。
- `Cell` はタスクやワーカーに渡せません（`Send` ではありません）。タスク間の共有には `Atomic` や `Mutex` を使います。
- `update(f)` の `f` は純粋な関数で、今の値を受け取り新しい値を返します。中の配列や Map をほかから参照していなければ、その場で更新します。JavaScript への出力では、`f` をクロージャーとして `update` の引数に直接書き、引数を本体の末尾で 1 回だけ更新するか（`fn(xs) { xs.push(w) }`）、そのまま返す場合に限ります。大きな値を `c.set(c.get().push(x))` と更新すると、そのたびに複製します。`get` と `set` の間は `Cell` と取り出した値の両方が中身を持つためです。`c.update(fn(xs) { xs.push(x) })` と書いてください。

詳しくは [ADR 0148](https://github.com/ks250206/shiki-lang/blob/main/specification/0148-shared-mutable-cells.md) にあります。

## 引数をパターンで受け取る

関数とクロージャーの引数には、名前の代わりに必ず一致するパターンを書けます。タプルや構造体を受け取ってすぐに分解でき、`mut n` と書くと関数の中で書き換えられる引数になります。

```shiki
struct Point { x: Int, y: Int }

fn manhattan(Point { x, y }: Point) -> Int { x.abs() + y.abs() }

fn countdown(mut n: Int) -> Int {
  let mut steps = 0
  while n > 0 {
    n -= 2
    steps += 1
  }
  steps
}

fn main() effects { Console } {
  println(manhattan(Point { x: -3, y: 4 }))
  println(countdown(7))
  let products: Array[Int] = [(2, 3), (4, 5)].iter().map(fn((a, b)) { a * b }).collect()
  println(products)
}
```

```text title="実行結果"
7
4
[6, 20]
```

`Some(x)` のように一致しない値があるパターンは `SHK-M001` です。パターンで取り出した名前は関数の本体で使い、`requires` などの契約からは引数全体を名前で参照します。

## 関数の中で関数を宣言する

一つの関数だけが使う補助関数は、その関数の本体の中に `fn` で宣言できます。宣言したブロックの中なら、宣言より前からも呼べ、互いに呼び合えます。

```shiki
fn collatz_steps(n: Int) -> Int {
  fn next(n: Int) -> Int {
    if n % 2 == 0 { n / 2 } else { 3 * n + 1 }
  }
  let mut x = n
  let mut steps = 0
  while x != 1 {
    x = next(x)
    steps += 1
  }
  steps
}

fn main() effects { Console } {
  println(collatz_steps(27))
  println(is_even(10))
  fn is_even(n: Int) -> Bool { if n == 0 { true } else { is_odd(n - 1) } }
  fn is_odd(n: Int) -> Bool { if n == 0 { false } else { is_even(n - 1) } }
}
```

```text title="実行結果"
111
true
```

内側の関数は外側の局所変数を捕捉しません。外側の値を使うときは引数で渡すか、クロージャーを使います。同じ名前の局所変数を後から宣言すると、そこから先はその変数を指します。内側にも `async fn` を宣言でき、値を取り込む非同期の関数は `async fn(x: Int) -> Int effects { Async } { ... }` のクロージャーで書きます（[値を取り込む非同期の関数](../concurrency/#値を取り込む非同期の関数)）。

## 副作用を宣言する

`print` は値をそのまま出力し、`println` は末尾に改行を加えます。どちらも `effects { Console }` が必要です。その関数を呼ぶ側にも宣言を付けます。ローカル変数の更新だけなら宣言は不要です。
