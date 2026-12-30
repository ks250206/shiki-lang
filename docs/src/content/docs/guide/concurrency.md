---
title: チャネル・同期とネットワーク
description: 容量付きのチャネルで値を渡し、複数のタスクを待ちます。ローカルで HTTP サーバーを動かし、DNS・HTTPS・TCP に必要な権限を確認します。
---

[HTTP・ネットワークの対応表とクライアント例](../../reference/http/)

[非同期処理と外部アクセス](../async/) の続きです。CLI のインタプリタで実行します。タスク間の共有には `Async`、通信には `Async` と `Network` が必要です。接続先や待受先は実行時のポリシーで別々に許可します。

## 送る側と受け取る側を分ける

`Channel.new(1)` は文字列を1件置けるキューを作ります。送信側が先に2件目を送ろうとすると、受信側が1件目を取り出すまで待ちます。この仕組みで、受信側に合わせて送信の速さを調節できます。

```shiki title="examples/concurrency.shiki"
async fn send(out: Channel) -> Result[Unit, String] effects { Async } {
  await Channel.send(out, "A")?
  (await Channel.send(out, "B"))?
  await Channel.close(out)
}

async fn receive(input: Channel) -> Result[Unit, String] effects { Async, Console } {
  println(await Channel.recv(input)?)
  println(await Channel.recv(input)?)
  println(await Channel.recv(input)?)
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let queue = await Channel.new(1)?
  let jobs = await Task.join(send(queue), receive(queue))
  jobs[0]?
  jobs[1]
}
```

```text title="実行結果"
Some("A")
Some("B")
None
```

容量は0〜1024件で、キュー内の文字列は UTF-8 で合計64 KiBまでです。`Channel.close` の後も、受信側は残った分を送信順に取り出せます。空になると `Ok(None)` が返り、それ以降の送信は `Err` になります。

`Channel.new(0)` は値をためません。`Channel.send` は受信側が値を受け取るまで待つので、送信が終わった時点で相手に渡ったことがわかります。`Channel.try_send` は、受信側が既に待っているときだけ成功します。`Channel.try_recv` は、送信側が既に待っているときに成功します。値を渡された受信側が受け取る前に取り消されると、その値はチャネルに残り、送信側が待っていなくても次の受信で受け取れます。

## 構造体や列挙型をそのまま送る

`Channel.new[T](容量)` で、`T` 型の値を送受信する `Channel[T]` を作ります。次の例では、測定地点と値をまとめた構造体と、送信の終わりを表す印を同じ列挙型で送ります。

```shiki title="examples/typed-channels.shiki"
struct Reading { station: String, value: Int }
enum Event { Sample(Reading), Stop }

async fn publish(out: Channel[Event]) -> Result[Unit, String] effects { Async } {
  await Channel.send(out, Sample(Reading { station: "北", value: 21 }))?
  await Channel.send(out, Stop)
}

async fn collect(input: Channel[Event]) -> Result[Unit, String] effects { Async, Console } {
  while true {
    match await Channel.recv(input)? {
      Some(Sample(reading)) => {
        println(reading.station)
        println(reading.value)
      },
      Some(Stop) => break,
      None => break,
    }
  }
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let events = await Channel.new[Event](1)?
  let jobs = await Task.join(publish(events), collect(events))
  jobs[0]?
  jobs[1]
}
```

```text title="実行結果"
北
21
```

`Channel` は `Channel[String]` と同じ型です。`Channel.new(1)` も引き続き文字列用です。`Channel.send` の成功値は `Unit`、`Channel.recv` は `Option[T]` を返します。型が異なる値を送ると型検査で失敗します。

型引数にはタスク間で移動できる [`Send`](../transfer/) が必要です。たとえば `async fn send_one[T: Send](q: Channel[T], x: T)` と書けます。関数やイテレーター、管理ヒープのハンドルを含む値は送れません。アフィンな値を送ると、送信側はその値を再利用できません。

キュー全体の上限は型付きでも 64 KiB です。文字列は UTF-8 のバイト数、数値などのスカラーとハンドルは各8バイト、配列や構造体では中身に加えて要素やフィールドごとに1バイトを数えます。1件だけで上限を超えると `Err` を返します。チャネルや値を持つロックを入れ子にするときは、循環参照や深すぎる参照を作る操作も `Err` になります。

## 待たずに試す操作と購読

開いているチャネルが満杯なら `await Channel.try_send(ch, value)` は `Ok(false)`、空なら `await Channel.try_recv(ch)` は `Ok(None)` を返します。送信の成否にかかわらず値の所有権は移ります。閉じた後も残りを受信でき、空になると `try_recv` は `Err("channel closed")` を返します。`Channel.len` と `Channel.is_closed` は呼び出し時点の状態を返します。

複数のキューを順番に読むには、`Channel.select_from(channels, start)` の受信結果の添字に 1 を加えて次の `start` に渡します。末尾に達すると先頭に戻ります。

最新の状態だけが必要なら `Watch.changed(w, seen)` で新しい世代と値を読み、受け取った世代を次の `seen` にします。更新を順に受け取るには購読者ごとに `Broadcast.subscribe(bus)` を呼びます。読み取りが遅れて未読の値が上書きされると、次に残っている値を読む前に `Lagged(k)` で失った件数がわかります。

## 件数が実行時に決まるタスクをまとめて待つ

`Task.join` は書いた数だけタスクを受け取ります。配列の要素ごとに同じ処理を走らせる場合は `await Task.all(items, limit, worker)` を使います。`worker` は引数1個の名前付き `async fn`、[非同期クロージャー](#値を取り込む非同期の関数)、または後述のクロージャーで、各要素を一度ずつ受け取ります。`limit` は同時に動かすタスクの上限で、1〜32を指定します。範囲外の値は実行時に `SHK-R005` で停止します。

```shiki
async fn fetch_size(id: Int) -> Result[Int, String] effects { Async, Clock } {
  await Task.sleep(5 * (4 - id))?
  if id == 2 { Err("not found") } else { Ok(id * 100) }
}

async fn main() effects { Async, Clock, Console } {
  let sizes = await Task.all([1, 2, 3], 2, fetch_size)
  for size in sizes {
    println(size)
  }
  println(await Task.all([], 4, fetch_size))
}
```

```text title="実行結果"
Ok(100)
Err("not found")
Ok(300)
[]
```

`limit` 件ずつ組にして実行し、組がすべて終わってから次の組を始めます。完了の順序にかかわらず、戻り値と標準出力は入力の順に並びます。空の配列には空の配列を返します。

- `Err` は通常の戻り値として集め、ほかの要素の処理は続けます。
- アサーション違反などで1つが異常終了すると、ほかのタスクに中止を伝え、全体が同じ診断で終わります。
- ワーカーの効果（上の例では `Clock`）は呼び出し元でも宣言します。
- 全体に期限を付けるときは `await Task.timeout(5000, Task.all(ids, 4, fetch_size))` のように包みます。

インタープリター、ネイティブ、WASI、Playground、JavaScript の出力で使えます。

### ワーカーをクロージャーで書く

要素のほかに値を渡したいときは、`worker` の位置にクロージャーを直接書きます。本体は非同期関数の呼び出し1つで、要素1個分のタスクを表します。クロージャーは外側の変数を取り込めます。

```shiki
async fn scale(n: Int, factor: Int) -> Int effects { Async, Console } {
  println(n)
  n * factor
}

async fn main() effects { Async, Console } {
  let factor = 10
  println(await Task.all([1, 2, 3], 2, fn(n) { scale(n, factor) }))
  println(await Task.all([4, 5], 1, fn(n: Int) { scale(n + 1, factor) }))
}
```

```text title="実行結果"
1
2
3
[10, 20, 30]
5
6
[50, 60]
```

- クロージャーは組ごとに、その組を始める直前に要素の順で呼ばれ、呼び出しの引数を評価します。引数の評価は `Task.all` を待っているタスクで行い、`Task.join` の引数と同じく、タスクの開始前に済みます。
- 呼び出すタスクの効果は呼び出し元で宣言します。クロージャーに `effects` は書きません。
- 要素がタプルや構造体なら、ほかのクロージャーと同じく引数にパターンを書けます。`fn((id, size)) { fetch(id, size) }` は各要素を分解してから呼び出しの引数を評価します（[ADR 0223](https://github.com/ks250206/shiki-lang/blob/main/specification/0223-task-all-worker-patterns.md)）。
- 本体に書けるのは `Task.join` の引数に書けるタスク1つだけです。文を並べる、同期関数を呼ぶ、`await`・`?`・`return` を使うと `SHK-E002` または `SHK-T005` で拒否されます。前処理が必要なら、それも呼び出す `async fn` の中に書きます。
- 取り込む値はタスク間で移動できる [`Send`](../transfer/) の型に限ります。関数や `Cell` は取り込めません。
- クロージャーを変数に入れてから渡すことはできません。保留中のタスクを値として持ち歩けないためです（[ADR 0170](https://github.com/ks250206/shiki-lang/blob/main/specification/0170-task-all-worker-closures.md)）。変数に入れて使い回すワーカーや、文を並べるワーカーは、次の節の[非同期クロージャー](#値を取り込む非同期の関数)で書きます。

| 使い分け | 操作 |
| --- | --- |
| 異なる処理を決まった数だけ並べて待つ | `Task.join(f(), g())` |
| 同じ処理を配列の要素ごとに、同時実行数を抑えて待つ | `Task.all(items, limit, worker)` |
| 最初に終わった1件だけを使う | `Task.select(f(), g())` |

[コマンドラインツール](../cli-tools/#件数が実行時に決まる処理) でも、ファイルの一覧を処理する例で `Task.all` を使います。

## 値を取り込む非同期の関数

`async fn(引数) -> 結果 effects { Async, ... } { ... }` は非同期クロージャーです。本体には `await`・`?`・`return`・`defer` を書け、外側の変数を取り込めます。`async fn(Int) -> Int effects { Async }` 型の引数、`Task.all` のワーカー、[HTTP サーバーのハンドラー](../http-server/#ハンドラーに状態を渡す)に渡せます。関数の中には名前付きの `async fn` も宣言できます。

```shiki
async fn twice(f: async fn(Int) -> Int effects { Async }, n: Int) -> Int effects { Async } {
  let a = await f(n)
  await f(a)
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let mut step = 3
  let add = async fn(x: Int) -> Int effects { Async } { x + step }
  step = 1000
  println(await add(1))
  println(await twice(add, 1))
  let calls = (await Atomic.new(0))?
  let checked = async fn(n: Int) -> Result[Int, String] effects { Async } {
    let _ = (await Atomic.fetch_add(calls, 1))?
    if n < 0 {
      return Err("negative")
    }
    Ok(n * 10)
  }
  println(await Task.all([1, -2, 3], 2, checked))
  println(await Task.join(checked(4), checked(5)))
  println((await Atomic.load(calls))?)
  println(await countdown(3))

  async fn countdown(n: Int) -> Int effects { Async } {
    if n == 0 { 0 } else { n + await countdown(n - 1) }
  }
  Ok(())
}
```

```text title="実行結果"
4
7
[Ok(10), Err("negative"), Ok(30)]
[Ok(40), Ok(50)]
5
6
```

- 効果の節は必須で、`Async` を含めます。本体で使う効果（`Console` など）もここに書きます。
- 取り込みは同期のクロージャーと同じく、作った時点の値の複製です。上の `add` は `step` を書き換えた後も `3` を足します。取り込んだ `let mut` の変数には代入できません。
- 取り込む値はタスク間で移動できる [`Send`](../transfer/) の型に限ります。共有して更新する値は `Atomic`・`Mutex`・`Channel` で取り込みます。
- 呼び出し `add(1)` はまだ動いていないタスクです。`await` するか、`Task.join` などに直接渡します。変数に入れると `SHK-E002` です。
- 関数の中の `async fn` は外側の局所変数を取り込みません。宣言より前から呼べ、再帰もできます。

## メソッドを非同期にする

`impl` のメソッドと関連関数、`trait` のメソッドも `async fn` にできます。呼び出しは `await store.find(1)` と書くか、`Task.join` などに直接渡します。

```shiki
struct Store {
  items: Array[String],
}

impl Store {
  async fn open(items: Array[String]) -> Store effects { Async } {
    Store { items: items }
  }

  async fn find(self: Self, id: Int) -> Result[String, String] effects { Async } {
    match self.items.get(id) {
      Some(item) => Ok(item),
      None => Err("missing " + id.to_string()),
    }
  }
}

trait Repository {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async }
}

impl Repository for Store {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async } {
    self.items.get(id)
  }
}

struct Fixed {
  value: String,
}

impl Repository for Fixed {
  async fn load(self: Self, id: Int) -> Option[String] effects { Async } {
    Some(self.value + id.to_string())
  }
}

async fn main() effects { Async, Console } {
  let store = await Store.open(["a", "b"])
  println(await Task.join(store.find(1), store.find(5)))
  let repos: Array[dyn Repository] = [store, Fixed { value: "test" }]
  for repo in repos {
    println(await repo.load(0))
  }
}
```

```text title="実行結果"
[Ok("b"), Err("missing 5")]
Some("a")
Some("test0")
```

- トレイトの実装は、宣言と同じく `async fn` で書きます。宣言より少ない効果を使えます。既定の本体も書け、その中で `await self.load(id)` のように他のメソッドを待てます。
- 制約 `[R: Repository]` と `dyn Repository` からも呼べます。テストでは固定の値を返す実装に差し替えられます。
- トレイトには `self` のない `async fn` を宣言できません。固有の `impl` の関連関数にします。

インタープリター、ネイティブ、WASI、Playground、JavaScript で使えます（[ADR 0199](https://github.com/ks250206/shiki-lang/blob/main/specification/0199-async-closures-and-nested-async-functions.md)、[ADR 0200](https://github.com/ks250206/shiki-lang/blob/main/specification/0200-async-methods.md)）。

## 複数の入力から1つ選ぶ

`Channel.select` は同じ型のチャネルを1〜32個受け取り、先頭から調べて受信できた1件だけを取り出します。たとえば `Array[Channel[Event]]` を渡すと、成功時に `(Int, Option[Event])` が得られます。先頭の整数は0から始まる位置です。閉じたチャネルの `None` を受け取ったら、次の候補から外してください。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let a = await Channel.new(1)?
  let b = await Channel.new(1)?
  (await Channel.send(b, "ready"))?
  println(await Channel.select([a, b]))
  println(await Task.timeout(10, Channel.recv(a)))
  Ok(())
}
```

```text title="実行結果"
Ok((1, Some("ready")))
Err("timeout")
```

`Task.select(f(), g())` は同じ戻り値型のタスクを2〜32個開始し、最初に完了したタスクの位置と結果を返します。タスクは引数の順に始まり、待たずに完了するタスクが複数あれば、先頭に近いものが選ばれます。待ちに入ったタスクどうしは、先に完了したものが選ばれます。他のタスクには中止を伝えて終了を待ちます。完了済みの送信や書き込みは取り消せません。複数のチャネルで受信を競わせると、複数の値を取り出す可能性があります。1件だけ取り出す用途には `Channel.select` を使います。

## 共有する処理に上限を設ける

`Mutex.with` は同じロックを使う処理を1つずつ実行します。`Semaphore.with` は同時に処理できる数を指定できます。対象は第2引数のタスク本体です。引数はロックを取る前に評価します。

```shiki
async fn count(n: Atomic) -> Result[Unit, String] effects { Async } {
  let _ = await Atomic.fetch_add(n, 1)?
  Ok(())
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let n = await Atomic.new(0)?
  let gate = await Semaphore.new(2)?
  let jobs = await Task.join(
    Semaphore.with(gate, count(n)),
    Semaphore.with(gate, count(n)),
    Semaphore.with(gate, count(n))
  )
  for job in jobs { job?? }
  println(await Atomic.load(n))
  Ok(())
}
```

```text title="実行結果"
Ok(3)
```

`with` は待機の失敗も表すため、タスクが `Result` を返す場合は二重の `Result` になります。成功・失敗・中止のどの場合も終了時にロックを解放します。待機は標準で最長10秒です。短い期限は `Task.timeout(ms, Mutex.with(lock, work()))` のように指定します。

| 操作 | 成功時の値 |
| --- | --- |
| `await Mutex.new()` | 1つのタスクだけを通すロック |
| `await Mutex.new(initial)` | `initial` で初期化した `Mutex[T]` |
| `await Semaphore.new(n)` | 最大 `n` 個のタスクを通すセマフォ。1〜1024を指定 |
| `await Atomic.new(n)` | `Int`、`Bool`、`F64` のいずれかの共有値 |
| `await Atomic.store(counter, value)` | 新しい値を格納し、`Unit` を返す |
| `await Atomic.load(counter)` | 現在値 |
| `await Atomic.fetch_add(counter, delta)` | `Int` 専用。加算前の値。オーバーフロー時は変更せず `Err` |
| `await Atomic.compare_exchange(counter, old, next)` | 現在値が `old` で、`next` に変更できたら `true` |

## 値をロックして更新する

`Mutex.new(initial)` で作ったロックに対し、`Mutex.with(m, update)` は現在値を純粋な関数 `update` に渡します。関数は `(次の値, 呼び出し元に返す値)` を返します。たとえば合計を増やしながら、増やす前の値を取得できます。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let total: Mutex[Int] = await Mutex.new(10)?
  let add = 3
  println(await Mutex.with(total, fn(n: Int) { (n + add, n) }))
  println(await Mutex.with(total, fn(n: Int) { (n, n) }))
  let ready = await Atomic.new(false)?
  println(await Atomic.compare_exchange(ready, false, true))
  let scale: Atomic[F64] = await Atomic.new(1.0)?
  (await Atomic.store(scale, 1.25))?
  println(await Atomic.load(scale))
  Ok(())
}
```

```text title="実行結果"
Ok(10)
Ok(13)
Ok(true)
Ok(1.25)
```

`update` の型が `fn(T) -> (T, R)` のとき、`await Mutex.with(m, update)` は `Result[R, String]` です。保護する値は再利用可能な `Send` 型で、チャネル1件と同じサイズ制限があります。更新関数が途中で中止されたときは元の値を保ちます。`Task.join` や `Task.select` の直下で使うときは、名前付き関数またはクロージャーを直接渡します。クロージャーが取り込む値もタスク間で共有できる必要があります。

`Atomic` は `Atomic[Int]` の略です。各アトミック操作は逐次一貫性を持ちます。`Atomic[F64]` の比較交換はビット列が一致したときだけ成功するため、`0.0` と `-0.0` を区別します。

## 1回だけ初期化する

`sync.once[T]()` は `sync.Once[T]` を作ります。`sync.once_get_or_try_init(once, init)` は、まだ初期化されていなければ `init` を1回だけ実行して `Ok` の値を保存し、初期化済みなら保存した値を返します。`init` は `async fn() -> Result[T, String] effects { Async | e }` で、`Task.sleep` やファイル読み込み、`Console` など効果を含められます。`sync.once_get_or_init` は `T` を返す効果付きの非同期関数を渡す版です。`T` はタスク間で共有できる `Send + Sync` の値です。値は `Mutex[Option[T]]` に `Some(v)` として保存されるため、所有権の計測では `Option` のタグに 1 バイトが加わります。64 KiB の上限は `String` では 65,535 バイトまで成功し、65,536 バイトは `Err("message exceeds 64 KiB")` になります。保存に失敗した場合、値はキャッシュされず `Once` は未初期化のまま残るので、次の呼び出しが再試行します。

```shiki
import std.sync

async fn load(calls: Atomic) -> Result[Int, String] effects { Async, Clock, Console } {
  let n = (await Atomic.fetch_add(calls, 1))?
  await Task.sleep(20)?
  println("read once")
  Ok(42)
}

async fn get(o: sync.Once[Int], calls: Atomic, _i: Int) -> Result[Int, String] effects { Async, Clock, Console } {
  await sync.once_get_or_try_init(o, async fn() -> Result[Int, String] effects { Async, Clock, Console } {
    await load(calls)
  })
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let o = (await sync.once[Int]())?
  let calls = (await Atomic.new(0))?
  println(await Task.all([1, 2, 3, 4], 4, fn(i: Int) { get(o, calls, i) }))
  println(await Atomic.load(calls))
  Ok(())
}
```

```text title="実行結果"
read once
[Ok(42), Ok(42), Ok(42), Ok(42)]
Ok(1)
```

- **失敗**: `get_or_try_init` の `init` が `Err` を返した場合、そのエラーは保存されません。待っていたタスクは順に引き継いで初期化を再試行し、その後の呼び出しも再試行できます。値の保存が 64 KiB の上限などで失敗した場合も同じで、`Once` は未初期化のまま残ります。
- **中止**: 初期化は1許可のゲートの内側で動きます。初期化中のタスクが `Task.timeout` や `Task.select` で中止されるとゲートが解放され、待っていたタスクが引き継いで初期化します。値を公開する前にキャンセルされた枝（`Task.select` の敗北枝を含む）は値を保存せず、`Ok` を保存した後に呼び出し側が中止されても保存済みの値は残ります。
- **再入**: 初期化の中から同じ `Once` をもう一度求める（`Task.all` などで開始した子タスクから求める場合を含む）と、`Err("once: re-entrant initialization")` を即座に返します。ほかのタスクが眠っていてもデッドロック検出を待たず、再入エラーの後は同じ `Once` を再試行できます。別のタスクが初期化中に空のチャネルなどで止まり、無関係な待ち手がゲートを待っている場合は、待ち手は再入ではなく、条件がそろえば本来のデッドロックエラーを受け取ります。
- 初期化済みの値は、その後の呼び出しすべてに同じものが返ります。初期化は同時に呼ばれても成功時は1回だけ実行されます。初期化を待っていたタスク自体が中止された場合、その待ちは場所を離れ、ゲートの許可を消費しません。

## ほかの言語の同期機能との対応

| ほかの言語の機能 | Shiki での書き方 | 使いどころ |
| --- | --- | --- |
| `sync.Once`・`OnceLock` | `sync.once` と `sync.once_get_or_try_init` / `sync.once_get_or_init` | 効果のある非同期初期化を1回だけ行い、結果をタスク間で共有する |
| `RwLock` | 読み取り専用の共有値は `Watch` と `Watch.get`、更新と読み取りは `Mutex[T]` と `Mutex.with` | 専用の `RwLock` は今は持たない。読み取りの並行性が必要かを [ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md) で評価した |
| `WaitGroup` | `Task.all(items, limit, worker)` または `Task.join(...)` | 構造化されたタスクの完了を待つ。親が子の終了と後始末を待つ |
| `Condvar` | `Channel` の `send` / `recv`、最新値の変化待ちは `Watch.changed(w, seen)` | 条件を満たすまで待つ。状態と通知は `Watch` や `Channel` で明示する |

`RwLock` の代わりに、読み取りが多い共有値は `Watch` に置くと、読者はロックを取らずに `Watch.get` で最新の値を読めます。複数のフィールドを一貫して更新したり、読み取りと更新を互いに排他したりする場合は `Mutex[T]` と `Mutex.with` を使います。読み取り専用のタスクを多数並行させたときに `Mutex` の待ちが測定できるほど性能の妨げになる場合や、世代付きのスナップショットでは要件を表せない場合が、`RwLock` を再検討する条件です（[ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md)）。

## 待ち時間の上限とデッドロック

`Channel.send`・`Channel.recv`・`Channel.select`・`Mutex`・`Semaphore` の待ちと `Task.sleep` には上限があります。既定は 10 秒で、ポリシーの `timeout_ms`（[実行時間と受信量を調整する](../async/#実行時間と受信量を調整する)）を 10000 より大きくすると、その値（最大 600000 ミリ秒）まで延びます。10000 より小さい `timeout_ms` は通信や子プロセスの待ちを短くしますが、この上限は 10 秒のままです。上限を超えた待ちは `Err("timeout or cancellation")`、上限より長い `Task.sleep` はすぐに `Err("duration exceeds 10 seconds; raise timeout_ms in the policy")` を返します。`Task.timeout(ms, task)` 自身の期限切れは、タスクの戻り値とは別の外側の `Err("timeout")` を返します。

`let _ = await Task.sleep(ms)` や、文としての `await Task.sleep(ms)` のように結果を捨てると、上限を超えた待ちが何も待たずに終わったことに気づけません。`shiki lint` はこの書き方を `SHK-W012`（`discarded_sleep`）で警告し、待ち時間が 10000 を超える定数なら、`timeout_ms` を上げない限り待たずに `Err` を返すことも伝えます。`await Task.sleep(ms)?` で呼び出し元に返すか、`match` で扱ってください。失敗しても構わない場合は、直前の行に `// shiki-allow SHK-W012 理由` と書きます。

どのタスクも進めない状態、つまりすべてのタスクがチャネルかロックか子タスクを待っていて、どの送受信も成功しないまま約 0.2 秒経つと、待っているすべての操作が `Err("deadlock: every task is waiting on a channel or lock")` を返します。上限まで待たずに原因がわかります。`Task.sleep` や通信を待っているタスク、計算中のタスク、`Task.timeout` の中で待っているタスクがあるあいだはデッドロックとみなしません。時間切れで先に進めるからです。送受信やロックの解放で起こされたタスクも、実際に動いて再び待つまでは進めるタスクに数えるので、起こされたばかりのタスクを待っている他のタスクが誤ってデッドロックを報告することはありません。デッドロックでは待っているすべての操作がこのエラーを返すことがあり、どれが先に返すかは決まっていません。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let c = await Channel.new[Int](1)?
  println(await Channel.recv(c))
  Ok(())
}
```

```text title="実行結果"
Err("deadlock: every task is waiting on a channel or lock")
```

チャネル・`Mutex`・`Semaphore`・`Atomic`・`std.sync` の `Once` はネイティブ CLI の標準インタプリタで使えます。ネイティブと WASI の生成コード、Playground でも同じ結果と待ちの規則で使えます（[ADR 0186](https://github.com/ks250206/shiki-lang/blob/main/specification/0186-aot-locks-and-atomics.md)、[ADR 0386](https://github.com/ks250206/shiki-lang/blob/main/specification/0386-sync-once-and-rwlock.md)）。これらは JavaScript の出力でも使え、待ちの上限と `deadlock` の報告もインタプリタと同じです。JavaScript の `Task.sleep`、チャネル・`Mutex`・`Semaphore` の待ちも同じ上限で、`--policy` の `timeout_ms` を読みます。WASM と Playground の `Task.sleep` の上限は 10 秒です。

`shiki build --target native --pipeline core` で作った実行ファイルでは、タスクが複数のスレッドで動きます。チャネルやロックの待ちに 10 秒の上限はなく、デッドロックは猶予を置かずに報告します。待ちを区切るには `Task.timeout` を使います。同時に動くタスクの数は[環境変数で変えられます](../async/)。値の所有権と競合の規則は [ADR 0352](https://github.com/ks250206/shiki-lang/blob/main/specification/0352-native-task-executor.md) にあります。

## ローカルで1件だけ HTTP に応答する

次のサーバーはループバックで1件の HTTP/1.1 リクエストを受け付け、応答後に終了します。ハンドラーはメソッド、クエリを含むパス、本文を受け取る純粋な関数です。本文は UTF-8 の文字列で、既定では送受信とも64 KiBまでです。

```shiki title="examples/http-server.shiki"
fn respond(method: String, path: String, body: String) -> String {
  if path == "/echo" { body } else { method + " " + path }
}

async fn main() effects { Async, Network, Console } {
  println(await Http.serve_once("127.0.0.1:8080", respond))
}
```

```text title="実行結果"
Err("permission denied: Http.serve_once")
```

既定では待受が許可されていません。リポジトリの `examples/loopback.json` は `{"listen":["127.0.0.1:8080"]}` だけを許可します。1つ目の端末で実行します。

```sh
shiki run examples/http-server.shiki --policy examples/loopback.json
```

10秒以内に、別の端末から次のリクエストを送ると `hello` が返ります。

```sh
curl --data 'hello' http://127.0.0.1:8080/echo
```

GET と POST を受け付けます。`listen` だけを指定した場合はループバックでしか待ち受けられません。同じコンピューター上のほかのプロセスも接続できる点に注意してください。

## HTTP の接続元を限定する

LAN 内の端末から接続を受け付けるには、待受先と許可する接続元を分けて指定します。たとえば、サーバーのアドレスが `192.0.2.10` で、同じサブネットの端末だけに応答する場合は次のように `host.json` を設定します。例のアドレスは実際の値に置き換えてください。

```json
{
  "listen": ["192.0.2.10:8080"],
  "http_clients": [
    {"address": "192.0.2.10:8080", "allow": ["192.0.2.0/24"]}
  ]
}
```

- `Http.serve_once`、`Http.listen`、`Https.listen` に渡すアドレスは、ポートも含めて `listen` と `http_clients` の `address` に一致させます。HTTPS ではさらに [TLS の設定](../http-server/) が必要です。
- `allow` には IPv4 または IPv6 の CIDR を列挙します。端末1台だけなら `192.0.2.25/32` や `2001:db8::25/128` のように指定します。指定した範囲にループバックは自動で追加されません。
- 判定に使うのは直接接続した相手の IP アドレスです。リバースプロキシ経由ならプロキシのアドレスになります。転送ヘッダーは判定に使いません。WebSocket の待受と外向きの通信にはこの許可は適用されません。

## DNS・HTTPS・TCP を使う

次のポリシーは、開発用サーバーが `localhost` の証明書を持ち、ローカルの8443番で待っている場合の例です。

```json
{
  "dns": ["localhost"],
  "network": ["127.0.0.1:8443"],
  "tls": [{ "name": "localhost", "address": "127.0.0.1:8443" }]
}
```

- `await Dns.resolve("localhost", 8443)` は OS の名前解決を使い、`network` にも含まれる接続先を `Array[String]` で返します。許可先が1つもなければ `Err` です。
- `await Https.get("localhost", "127.0.0.1:8443", "/")` は指定したアドレスに直接接続し、証明書の信頼性とホスト名を検証します。信頼の起点は既定で WebPKI の公開ルートです。開発用の独自 CA を使う場合は `tls` の項目に `ca_der` としてその CA 証明書の DER バイト配列を指定します。その接続では指定した CA だけを信頼します。リダイレクトは追いません。
- `await Tcp.connect(addr)` は `network` で許可された宛先に平文で接続し、`TcpStream` を返します。接続を閉じるまで何度でも送受信できます。

## TCP を少しずつ読み取る

先ほどの1件だけ応答するサーバーを起動し直し、もう一方の端末で次の例を実行します。クライアント用の `client.json` に `{"network":["127.0.0.1:8080"]}` を保存してください。

```sh
shiki run examples/tcp-chunks.shiki --policy client.json
```

`Tcp.chunks` は非同期イテレーター `TcpChunks` を作ります。`Tcp.next` を呼ぶたびに最大1024バイトを読み取り、相手が送信を終えると `Ok(None)` を返します。この例では HTTP ヘッダーも含めて受信バイト数を数えます。

```shiki title="examples/tcp-chunks.shiki"
async fn download(addr: String) -> Result[Int, String] effects { Async, Network } {
  let socket = await Tcp.connect(addr)?
  defer {
    let _ = await Tcp.close(socket)
  }
  let chunks = await Tcp.chunks(socket, 1024)?
  (await Tcp.send(socket, "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"))?
  let mut total = 0
  while true {
    match await Tcp.next(chunks)? {
      Some(data) => { total += data.len() },
      None => break,
    }
  }
  Ok(total)
}

async fn main() effects { Async, Network, Console } {
  println(await download("127.0.0.1:8080"))
}
```

`Tcp.send` には UTF-8 で送る文字列か、0〜255 の整数の配列を渡します。送信は1回64 KiBまでです。直接受信する場合は `Tcp.recv(socket, n)` を使います。`Tcp.recv_text(socket, n)` は UTF-8 の文字の途中で区切らないように読み取ります。`n` は最大バイト数です。省略するとポリシーの `receive_limit`（既定64 KiB）になります。日本語や絵文字を読む場合は4以上にしてください。

TCP の1回の送信が、受信側で複数回に分かれたり、他の送信とまとまったりします。メッセージの区切りが必要なら、長さや区切り文字を決めるか、[WebSocket](../websocket/) を使います。

`Tcp.close` は接続を共有するすべての変数とイテレーターに作用します。送信や `recv`、`recv_text`、`next` の途中で期限切れや中止が起きた場合も接続が閉じます。送信済みの部分は取り消せません。従来の `Tcp.read(socket, n)` は EOF で空の配列を返し、待機がタイムアウトしても同じ接続で読み直せます。

## TCP サーバーを作る

`Tcp.listen` でポートを開き、`Tcp.accept` で接続を1つずつ受け取ります。受け取った `TcpStream` は `Tcp.connect` のものと同じように読み書きできます。次のサーバーは、先頭4バイトに長さを付けたメッセージを1件受け取り、中身を逆順にして返します。

```shiki title="tcp-server.shiki"
import std.net

fn frame(body: Array[Int]) -> Array[Int] {
  let n = body.len()
  [n / 16777216 % 256, n / 65536 % 256, n / 256 % 256, n % 256].concat(body)
}

async fn message(s: TcpStream) -> Result[Array[Int], String] effects { Async, Network } {
  let head = await Tcp.read_exact(s, 4)?
  await Tcp.read_exact(s, head.iter().fold(0, fn(n: Int, b: Int) { n * 256 + b }))
}

async fn serve(l: TcpListener) -> Result[Unit, String] effects { Async, Network } {
  let s = await Tcp.accept(l)?
  defer {
    let _ = await Tcp.close(s)
  }
  let request = await message(s)?
  await Tcp.write(s, frame(request.reverse()))
}

async fn run() -> Result[Unit, String] effects { Async, Console, Network } {
  let l = await Tcp.listen("127.0.0.1:0")?
  println(await net.tcp_local_port(l)?)
  let served = await serve(l)
  (await Tcp.close(l))?
  served
}

async fn main() effects { Async, Console, Network } {
  println(await run())
}
```

```json title="policy.json"
{"tcp_listen":[{"address":"127.0.0.1:0"}],"timeout_ms":60000}
```

```sh
shiki run tcp-server.shiki --policy policy.json
```

ポート 0 を指定すると、OS が空いているポートを選びます。番号は `net.tcp_local_port(l)`、アドレス全体は `Tcp.local_address(l)` で調べられます。表示された番号を `PORT` に入れて、別の端末から接続します。

```sh
python3 -c 'import socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
s.sendall(bytes([0, 0, 0, 3, 1, 2, 3]))
print(list(s.recv(16)))' PORT
```

```text
[0, 0, 0, 3, 3, 2, 1]
```

`Tcp.read_exact(s, n)` は、相手が何回に分けて送っても、ちょうど `n` バイトが届くまで待ちます。`n` は 0〜16,777,216 です。途中で相手が切断すると `Err("unexpected end of stream: 3 of 8 bytes")` のように、届いた量を示します。切断、期限切れ、取り消しのどれでも読みかけの分は失われ、接続は閉じます。ファイルなど他の入力には `std.io` の `io.read_exact(r, n)` を使います。

待ち受けには、HTTP の `listen` や接続先の `network` とは別に `tcp_listen` の許可が必要です。許可のないアドレスは `Err("permission denied: Tcp.listen")` になります。自分のコンピューター以外からの接続を受けるには、`allow` に相手のネットワークを書きます。範囲外の相手は切断され、プログラムには渡りません。

```json
{
  "tcp_listen": [
    {"address": "0.0.0.0:31415", "allow": ["10.1.0.0/16"], "max_connections": 8}
  ]
}
```

- `Tcp.accept` は `timeout_ms`（既定10秒）まで待ち、`Err("timeout or cancellation")` を返します。`Task.timeout` や `Task.select` でも打ち切れます。どの場合も待ち受けは続き、次の `Tcp.accept` で接続を受け取れます。
- 1つの待ち受けで同時に開ける接続は `max_connections`（既定32、最大1024）までです。上限に達している間の `Tcp.accept` は、待たずに `Err("TCP connection limit exceeded")` を返します。待ち受けはプログラム全体で16個までです。
- `Tcp.close(l)` は待ち受けだけを閉じます。待機中の `Tcp.accept` は `Err("listener closed")` で終わり、受け取った接続はそのまま使えます。閉じ忘れた待ち受けと接続も、最後の参照がなくなると閉じます。

インタプリタと `--target native --pipeline core` で使えます。他のターゲットではビルドエラー（`SHK-B001`）になります。暗号化は行わないため、信頼できるネットワークで使ってください。規則の全体は [ADR 0377](https://github.com/ks250206/shiki-lang/blob/main/specification/0377-tcp-server-listen-accept.md) にあります。
