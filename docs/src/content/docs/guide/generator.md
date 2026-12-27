---
title: ジェネレータと後始末
description: yield で必要な分だけ値を作り、defer でブロックを抜けるときの処理を登録します。
---

## 必要な分だけ二乗を計算する

1 から順に整数を二乗して、最初の 5 個だけを表示します。リポジトリのルートで `shiki run examples/generator.shiki` を実行してください。[Playground](../../playground/?example=generator) でも試せます。コマンドの末尾に `--target native` または `--target wasm` を付けると、同じ例をコンパイルして実行できます。

Native の Core では、`for x in squares() { ... }` や `squares().take(5).collect()` のように、呼び出し結果をその場で一度だけ走査する場合、ジェネレータと走査側を一つのループにまとめられます。この場合、`yield` をまたぐ `defer` も使えます。走査側が `break` や `return` で途中終了した場合も、ジェネレータの `defer` は実行されます。走査側だけでエラーが起きても、ジェネレータの `errdefer` は実行されません。

次の例のように列を変数に保存して繰り返し使う場合や、別の関数に渡す場合は、`yield` ごとに状態を保存します。この方式では Native は途中で捨てた列の本体を再開できないため、`yield` の時点で `defer` や `errdefer` が登録されていると `SHK-B001` で拒否します。インタープリターと Wasm では、捨てた列の `defer` も実行されます。

```shiki title="examples/generator.shiki"
generator fn squares() -> Iterator[Int] {
  let mut n = 1
  while true {
    yield n * n
    n += 1
  }
}

fn main() effects { Console } {
  defer { println("done") }
  let series = squares()
  println(series.take(5).collect())
  println(series.first())
}
```

```text title="実行結果"
[1, 4, 9, 16, 25]
Some(1)
done
```

`squares()` は `Iterator[Int]` を返します。最初の値を要求すると、本体が `yield n * n` まで進み、1 を渡して一時停止します。次の要求で `n += 1` から再開します。`take(5)` は 25 を受け取ったところで走査を終えるため、36 は計算しません。

同じ `series` に対して `first()` を呼ぶと、新しい走査が始まります。もう一度 1 が返るのはそのためです。終了条件のない列には、`collect()` の前に `take` などで上限を設けましょう。

## 次の値を一つだけ読む

`let (item, rest) = series.next()` は最初の値 `Some(1)` と残りの列を返します。`rest.next().0` は `Some(4)`、元の `series.next().0` は再び `Some(1)` です。

処理に効果がある場合は `generator fn` の戻り値を `Stream[T]` にします。チャネルなどの待機を含む場合は `async generator fn` で `AsyncStream[T]` を返します。いずれもローカル変数に束縛し、`s.next()` または `await s.next()` で一度ずつ進めます。終了時の値は `None` です。残りを集めるには `collect()`、途中で後始末をするには `close()` を使い、非同期の場合はどちらにも `await` を付けます。

## 途中で列を終える

`return` でその走査を終えられます。次の例では負の値を見つけた時点で読み取りを終えます。

```shiki
generator fn readings(xs: Array[Int]) -> Iterator[Int] {
  for x in xs {
    if x < 0 { return }
    if x > 0 { yield x }
  }
}

fn main() effects { Console } {
  println(readings([0, 7, 3, -1, 9]).collect())
}
```

```text title="実行結果"
[7, 3]
```

`Iterator[T]` を返す `generator fn` は純粋な関数です。引数と要素には複製できる型を使います。`yield` は文として書き、`if` や `match` の分岐、`while` や `for` の中にも置けます。`match` の腕では `return` や `break` と同じく、波括弧なしで `Some(x) => yield x,` と書けます。代入の右辺、条件式、クロージャ、後始末の中では使えません。

```shiki
enum Token { Word(String), Number(Int), Space }

generator fn words(tokens: Array[Token]) -> Iterator[String] {
  for t in tokens {
    match t {
      Word(w) => yield w,
      Number(n) => yield n.to_string(),
      Space => {},
    }
  }
}

fn main() effects { Console } {
  println(words([Word("a"), Space, Number(3), Word("b")]).collect())
}
```

```text title="実行結果"
["a", "3", "b"]
```

## ブロックを抜けるときに処理する

`defer { ... }` に到達すると、現在のブロックを抜けるときの処理を登録します。複数あれば、最後に登録したものから実行します。次の例では `?` で `None` を返す場合にも両方の処理が動きます。

```shiki
fn next(x: Option[Int]) -> Option[Int] effects { Console } {
  defer { println("end") }
  let mut read = 0
  defer { println(read) }
  let n = x?
  read += 1
  Some(n + 1)
}

fn main() effects { Console } {
  println(next(Some(4)))
  println(next(None))
}
```

```text title="実行結果"
1
end
Some(5)
0
end
None
```

後始末は登録時に見えていた変数を参照し、その後の更新も読み取れます。戻り値は後始末の前に計算します。`break`、`continue`、実行時エラー、[タスクの中止](../async/) でも、抜けるブロックごとに後始末を実行します。中止を検知したとき、実行中の後始末には最大 250 ミリ秒の猶予があります。

`yield` で一時停止している間、ジェネレータ内の登録は残ります。`first()` や `take` で途中までしか読まなくても、その走査を終えるときに登録済みの後始末が動きます。
