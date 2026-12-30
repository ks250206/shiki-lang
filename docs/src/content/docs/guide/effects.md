---
title: 多相エフェクトとハンドラー
description: コールバックのエフェクトを呼び出し元に伝え、出力を文字列として検査したり、書き込みごとに加工したりします。
---

[全エフェクトと実行権限の早見表](../../reference/effects/)

## コールバックに合わせてエフェクトを決める

<!-- shiki-guide effects: コールバックのエフェクトを伝える -->

`twice` は同じ関数を 2 回呼びます。`effects { | e }` の `e` は渡した関数のエフェクトを表します。数値に 1 を足すだけなら純粋に計算できます。途中の値を表示する関数を渡したときは、呼び出し元にも `Console` が必要です。

```shiki
fn twice[T](f: fn(T) -> T effects { | e }, x: T) -> T effects { | e } {
  f(f(x))
}

fn answer() -> Int {
  twice(fn(n: Int) { n + 1 }, 40)
}

fn step(n: Int) -> Int effects { Console } {
  println(n)
  n + 1
}

fn main() effects { Console } {
  assert answer() == twice(step, 40)
}
```

```text title="実行結果"
40
41
```

`e` はエフェクトの集合を表す**行変数**です。引数と関数の宣言に同じ変数を書くと、呼び出しごとに `e` が決まります。`answer` では空集合、`twice(step, 40)` では `{ Console }` です。複数の引数に同じ行変数を付けると、それぞれが必要とするエフェクトの和集合になります。

関数自身も出力する場合は `effects { Console | e }` と書きます。これで、純粋な関数を渡しても `Console` が残ります。エフェクトを省いた関数型やクロージャは純粋です。`step` を `fn(Int) -> Int` に代入したり、純粋な `Iterator.map` のコールバックとして渡したりすると `SHK-E001` になります。

組み込みのメソッドのうち、呼び出しの中でコールバックを使い終えるもの（`for_each`、`fold`、`any`、`find`、`sort_by`、`Option.map`、`Map.update` など）は `twice` と同じく行変数を持ち、`step` のような関数を渡すと呼び出し元に `Console` が必要になります。後で走査するときに呼ばれる遅延アダプタ（`Iterator.map`、`filter`、`scan` など）は純粋なコールバックだけを受け付けます。一覧は[イテレータの検索と集約](../../next/iterator-search/#エフェクトを持つコールバック)にあります。

## 画面に出さずに出力を検査する

`Console.capture` に引数のない関数を渡すと、その関数の戻り値と出力の組が得られます。関数内から呼んだ別の関数による出力も含まれます。

```shiki
fn report() -> Int effects { Console } {
  print("件数 ")
  println(3)
  3
}

fn main() {
  let (count, text) = Console.capture(report)
  assert count == 3
  assert text == "件数 3\n"
}
```

`main` の外に出る出力はないので、`Console` の宣言は不要です。`report()` と書くと、引数を評価する段階で実行されてしまいます。ここでは関数そのものを `report` と書いて渡します。1 回の捕捉で保存できる量は UTF-8 で 64 KiB までです。

## 書き込みごとに処理を変える

`Console.handle(body, write)` は `body` の実行中に `print` や `println` が呼ばれるたびに、出力文字列を `write` に渡します。`println` の文字列には末尾の改行も入ります。

```shiki
fn main() effects { Console } {
  let body = fn() effects { Console } {
    println("開始")
    println("完了")
    42
  }
  let write = fn(text: String) effects { Console } {
    print("[計測] " + text)
  }
  let n = Console.handle(body, write)
  println(n)
}
```

```text title="実行結果"
[計測] 開始
[計測] 完了
42
```

`write` 自身の出力は、ひとつ外側のハンドラーに届きます。外側にハンドラーがなければ通常の出力先に届くので、この例の `main` には `Console` が必要です。`body` が終了した後の `println(n)` は元の出力先を使います。

`Console.capture` と `Console.handle` の対象は同期関数の `Console` です。`FileSystem` や `Network` などは呼び出し側に残り、外部操作には引き続きホストの許可が必要です。

[独自の操作とタスクのハンドラー](../host-effects/)では、価格の問い合わせを自分で定義し、時刻や通信をテスト時だけ差し替えます。

[2 つのハンドラーを組み合わせた例](https://github.com/ks250206/shiki-lang/blob/main/examples/effects.shiki)は `shiki run examples/effects.shiki` で実行できます。

## 操作の後でどこから再開するか

`Ask.handle(body, handler)` の本体が `Ask(10)` を呼ぶと、その位置で本体が止まります。ハンドラーが 12 を返すと、呼び出しの結果が 12 になり、本体が一度だけ続きます。

```shiki
effect Ask(x: Int) -> Int

fn body() -> Int effects { Ask, Console } {
  defer { println("body done") }
  Ask(10) + 1
}

fn main() effects { Console } {
  println(Ask.handle(body, fn(x: Int) effects { Console } {
    defer { println("handler done") }
    x + 2
  }))
}
```

出力は `handler done`、`body done`、`13` の順です。ハンドラーの実行中はその対応だけが外れ、同じ操作は外側へ転送されます。本体の `defer` からも操作を呼べます。継続を保存したり、明示的に再開したりはできません。

ハンドラーが `return` で代替値を返しても本体は続きます。`Err` を返した場合、本体側で `?` を使うと早期終了します。ハンドラーがトラップすると本体は再開せず、ハンドラーから本体、呼び出し元へと登録の逆順に後始末します。`errdefer` はそのスコープが `Err` またはトラップで終わるときだけ実行します。

中断と再開の規則は [ADR 0280](https://github.com/ks250206/shiki-lang/blob/main/specification/0280-effect-handler-suspension-cleanup-and-stack-switching.md) を参照してください。

## 操作をまとめて扱う

次の構文には Stage 2 を含む配布版の CLI が必要です。

値の読み書きのように組で使う操作は、1 つのエフェクトにまとめられます。`Store[T]` は型引数を取るので、`Store[Int]` と `Store[String]` は別のエフェクトになります。

```text title="store.shiki"
effect Store[T] {
  fn get() -> T
  fn put(v: T)
}

fn add(n: Int) -> Int effects { Store[Int] } {
  Store[Int].put(Store[Int].get() + n)
  Store[Int].get()
}

fn with_cell[R](start: Int, body: fn() -> R effects { Store[Int] | e }) -> R effects { State | e } {
  let cell = Cell.new(start)
  Store[Int].handle(body, {
    get: fn() effects { State } { cell.get() },
    put: fn(v: Int) effects { State } { cell.set(v) },
  })
}

fn main() effects { Console, State } {
  println(with_cell(40, fn() effects { Store[Int] } { add(2) }))
}
```

```text title="実行結果"
42
```

`Store[Int].handle` には全操作の節を渡します。`put` を忘れたり、同じ名前を 2 度書いたりすると `SHK-E001` になります。変数名が操作名と同じなら `{ get, put }` と略せます。節の書き方の省略形はこれだけで、`handle ... with` のような専用の構文はありません。

操作が 1 つでも `effect Log { fn say(s: String) }` のようにブロックで宣言できます。この場合も操作は `Log.say(...)` と呼び、`Log.handle(body, { say: ... })` で処理します。`effect Log(s: String)` と宣言した操作は `Log(...)` と呼び、`Log.handle(body, handler)` に関数を直接渡します。後者は Stage 2 を含まない CLI でも使えます。

節の実行中は組全体のハンドラーが外れます。`put` の節から `Store[Int].get()` を呼ぶと、同じハンドラーの `get` ではなく外側の `Store[Int]` のハンドラーに届きます。外側にハンドラーがなければ、エフェクトが `main` まで残り、コンパイルエラーになります。

グループのハンドラーは同期関数だけで使えます。操作が 1 つなら `effect Ask[T](prompt: String) -> T` と書き、`Ask[Int]("n")` と呼びます。

## エフェクトの列に名前を付ける

`effect group` は、よく一緒に使うエフェクトの別名です。

```text
effect group Audit = { Console, Store[Int] }

fn audited(n: Int) -> Int effects { Audit } {
  println(n)
  add(n)
}
```

`audited` の型に `Audit` は残らず、`Console` と `Store[Int]` を宣言したのと同じ扱いになります。`shiki.lock`、SBOM、`shiki add` も展開した名前を示すので、`Network` を含む別名を使う依存パッケージには `Network` と表示されます。

設計は [ADR 0398](https://github.com/ks250206/shiki-lang/blob/main/specification/0398-generic-effects-and-effect-groups.md) にあります。

## トレイトにエフェクトのパラメータを付ける

この節の構文には、Stage 2 を含む配布版の CLI が必要です。

ルーターは、中身を知らないハンドラーを受け取ります。データベースを読むものも、定数を返すだけのものもあります。`trait Handler[effect e]` と書くと、エフェクトを実装ごとに決められます。`dyn Handler[Database]` は、一覧に入れたハンドラーが使えるエフェクトを表します。

```text title="routes.shiki"
struct Context { path: String }
struct Response { status: Int, body: String }

trait Handler[effect e] {
  async fn handle(self: Self, ctx: Context) -> Response effects { Async | e }
}

// Stands for a query of your database library.
fn find_user(id: Int) -> String effects { Database } { "user " + id.to_string() }

struct User { id: Int }
impl Handler[Database] for User {
  async fn handle(self: Self, ctx: Context) -> Response effects { Async, Database } {
    Response { status: 200, body: find_user(self.id) }
  }
}

struct Health {}
impl Handler for Health {
  async fn handle(self: Self, ctx: Context) -> Response effects { Async } {
    Response { status: 200, body: "up" }
  }
}

async fn serve(routes: Array[dyn Handler[Database]], ctx: Context) effects { Async, Database, Console } {
  for r in routes {
    let response = await r.handle(ctx)
    println(response.status.to_string() + " " + response.body)
  }
}

async fn count[effect e, H: Handler[e]](routes: Array[H], ctx: Context) -> Int effects { Async | e } {
  let mut ok = 0
  for r in routes {
    if (await r.handle(ctx)).status == 200 { ok += 1 }
  }
  ok
}

async fn main() effects { Async, Database, Console } {
  let ctx = Context { path: "/" }
  let routes: Array[dyn Handler[Database]] = [User { id: 7 }, Health {}]
  await serve(routes, ctx)
  println(await count(routes, ctx))
}
```

```text title="実行結果"
200 user 7
200 up
2
```

`serve` は `dyn Handler[Database]` の `r.handle(ctx)` を呼ぶので、`Async` と `Database` を宣言します。`Health` はデータベースを使いませんが、`serve` の行から `Database` を消すと `SHK-E001` になります。

- `Handler[Database, Clock]` と `Handler[{ Database, Clock }]` は同じ意味です。引数を省いた `Handler` は `Handler[{}]`、つまりエフェクトなしです。`Async` は引数に書けません。トレイトの `async fn` がすでに宣言しているからです。
- 実装が使うエフェクトは、引数より少なくてもかまいません。多ければ `SHK-E001` になります。
- エフェクトの少ないハンドラーは、多いエフェクトを許す場所で使えます。`Health` を `dyn Handler[Database]` の一覧に入れられるのはこのためです。ただし `next: dyn Handler[e]` のように、`e` を引数や戻り値に使うトレイトでは、エフェクトが等しくなければなりません。
- `[effect e, H: Handler[e]]` の `e` は `H` から決まります。`count` では `H` が `dyn Handler[Database]` なので、呼び出し元に `Database` が必要です。制約やコールバックが複数あれば、`e` はその和集合になります。
- エフェクトのパラメータは小文字で始めます。トレイトには 1 つだけ、型引数の後に書けます（`trait Service[Req, Res, effect e]`）。
- 関数では `dyn Handler[e]` の代わりに `H: Handler[e]` と書きます。オブジェクトのエフェクトは具体的に決まっている必要があります。

詳しい規則は [ADR 0470](https://github.com/ks250206/shiki-lang/blob/main/specification/0470-trait-effect-parameters.md) にあります。
