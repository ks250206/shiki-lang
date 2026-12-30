---
title: 非同期処理と外部アクセス
description: async 関数を並行実行し、期限を設定します。必要な権限だけを実行時に渡して SQLite や通信を使います。
---

[Playground で非同期処理を試す](../../playground/?example=portable-async)

## 実行先を変えて同じ計算を試す

<!-- shiki-guide async: async 関数を並行実行し期限を設ける -->

`async fn` は `await` で待つと宣言した型の値を返します。次の例では、2 個のタスクを開始してから、両方の結果を受け取ります。2 番目のタスクの待ち時間を短くしても、`Task.join` は出力と結果を引数の順に並べます。最後の行では 100 ミリ秒の待機に 5 ミリ秒の期限を設けます。

```shiki title="examples/portable_async.shiki"
async fn square(n: Int, delay: Int) -> Int effects { Async, Clock, Console } {
  defer { println(n) }
  let _ = await Task.sleep(delay)
  n * n
}

async fn main() effects { Async, Clock, Console } {
  let squares = await Task.join(square(4, 20), square(5, 1))
  println(squares)
  println(await Task.timeout(5, Task.sleep(100)))
}
```

```text title="実行結果"
4
5
[16, 25]
Err("timeout")
```

リポジトリのルートから、[実行先](../build/) を切り替えて確かめられます。

```sh
shiki run examples/portable_async.shiki
shiki run examples/portable_async.shiki --target native
shiki run examples/portable_async.shiki --target wasm
```

ネイティブと WASI の生成コード、ブラウザの Playground では、1 つのスレッドがタスクを順に進めます。待機中には別のタスクが進み、Playground はタイマーを待つ間にブラウザに制御を返します。`Task.join`、`Task.zip`、`Task.select`、`Task.all`、`Task.timeout`、`Task.sleep`、`Clock.now_millis`、`Clock.monotonic_nanos`、`Channel` が使えます。`Mutex`・`Semaphore`・`Atomic` も使えます。チャネルの容量と 64 KiB の上限、10 秒の待ちの上限、ロックを来た順に渡すこと、すべてのタスクが待って進めないときの `Err("deadlock: …")` もインタプリタと同じです（[ADR 0181](https://github.com/ks250206/shiki-lang/blob/main/specification/0181-aot-channels.md)、[ADR 0186](https://github.com/ks250206/shiki-lang/blob/main/specification/0186-aot-locks-and-atomics.md)）。中止したタスクの [後始末](../generator/) も、呼び出し元に結果を返す前に実行します。値を取り込む[非同期クロージャー](../concurrency/#値を取り込む非同期の関数)と、`impl`・`trait` の[非同期のメソッド](../concurrency/#メソッドを非同期にする)もすべての実行先で使えます。長い同期処理があると、ほかのタスクの開始や中止の検知が遅れることがあります。

## 後置の `.await` でつなぐ

`await` は式の後にも書けます。`e.await` は、直前までの呼び出し、メンバー、添字、`?` の連なり `e` を待ちます。`?` の後に非同期の呼び出しが続く式を、括弧なしで左から右へ読めます。

```shiki stage2
struct Wallet { n: Int }

impl Wallet {
  async fn go(self: Self) -> Result[Int, String] effects { Async } { Ok(self.n) }
}

fn make(n: Int) -> Result[Wallet, String] { Ok(Wallet { n }) }

async fn fetch(n: Int) -> Result[Wallet, String] effects { Async } { Ok(Wallet { n }) }

async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(make(1)?.go().await?)
  println(fetch(2).await?.go().await?)
  let n = fetch(3)
    .await?
    .go()
    .await?
  println(-n)
  Ok(())
}
```

```text title="実行結果"
1
2
-3
```

- `.await` は `?` と同じ強さで結び付きます。`-f().await` は `-(f().await)` と読み、後に `?`、`.field`、`.method()`、`[i]` を続けられます。行頭にも置けます。
- 前置の `await` は最初の `?` の手前までを待ちます。`await fetch(1)?.go()` は `(await fetch(1))?.go()` と読むので、`go` の結果も待つなら `fetch(1).await?.go().await?` と書きます。
- 1 つの値に両方は付けられません。`await f().await` は `SHK-E002` です。
- `shiki fmt` は前置と後置を互いに変換しません。`await (await fetch(1)?).go()?` のように括弧が要る前置の入れ子には、`shiki lint` が `SHK-W013` で後置の書き方を案内し、`--fix` で書き換えます。

## CLI でデータベースを使う

次の例は [CLI](../start/) の標準インタプリタで実行します。データベースやネットワークなどの外部アクセスはネイティブと WASI の生成コードや Playground では利用できません。ファイルと子プロセスは[ネイティブビルド](../build/#ホスト操作とポリシー)でも、ファイルは [WASI](../../reference/targets/#wasi-のファイルストリーム端末) でも使えます。未対応の操作には、呼び出し位置を示す `SHK-B001` が出ます。

```shiki title="examples/async.shiki"
async fn square(n: Int) -> Int effects { Async } {
  n * n
}

async fn main() effects { Async, Console, Database } {
  let pair = await Task.join(square(4), square(5))
  println(pair)
  println(await Sql.query_int("SELECT ?1 + ?2", [pair[0], pair[1]]))
}
```

```text title="実行結果"
[16, 25]
Err("permission denied: Sql.query_int")
```

`Task.join` は戻り値が同じ型のタスクを2〜32個受け取ります。引数は左から順に一度だけ評価し、子タスクの出力と結果を引数順にまとめます。アサーション違反などで1つが異常終了すると、ほかのタスクにも中止を伝え、すべてのタスクの終了を待ちます。`Err` は通常の戻り値なので、ほかのタスクは処理を続けます。

出力は、まだ終わっていない最初のタスクの分を実行中に書き出します。後ろのタスクの出力は、それより前のタスクがすべて終わるまで保留します。並びは各タスクを順に実行したときと同じで、長いタスクの途中経過もすぐに表示されます。

戻り値の型が異なるタスクは `Task.zip` で待ちます。結果は引数の順のタプルです。中止、タスク数の上限、引数の評価順は `Task.join` と同じです。

```shiki
async fn count(text: String) -> Int effects { Async } {
  text.len()
}

async fn label(n: Int) -> String effects { Async } {
  "item-" + n.to_string()
}

async fn main() effects { Async, Console } {
  let (n, name) = await Task.zip(count("shiki"), label(7))
  println((n, name))
}
```

```text title="実行結果"
(5, "item-7")
```

`Task.zip` はインタプリタ、ネイティブ、WASI、Playground、JavaScript の出力で `Task.timeout` の中でも使えます。

タスクは `await square(4)` のように直接待つか、`Task.join` や `Task.timeout` に直接渡します。変数への保存や再利用はできません。`Task.all` のワーカーに直接書くクロージャー `fn(x) { square(x) }` は、要素ごとにタスクを1つ表すだけで、タスクを値として保存しません（[並行処理](../concurrency/#ワーカーをクロージャーで書く)）。`Result` を `?` で伝播するときは `(await fetch())?` と書きます。

複数のタスクのうち最初に完了したものを選ぶ方法や、タスク間でデータを受け渡す方法は [チャネル・同期とネットワーク](../concurrency/) を参照してください。

## 実行時の権限を渡す

`effects` は関数が行う操作の宣言です。外部アクセスは実行者が JSON ファイルで許可します。次を `local.json` に保存します。

```json
{ "sqlite": true }
```

```sh
shiki run examples/async.shiki --policy local.json
```

今度は `[16, 25]` と `Ok(41)` が表示されます。SQL の `?1` と `?2` に整数を束縛しています。問い合わせごとに新しいメモリ内データベースを開きます。読み取り専用です。`Sql.query_int` は整数1行1列を受け取ります。

## 待ち時間を制限する

```shiki
async fn main() effects { Async, Clock, Console } {
  println(await Task.timeout(10, Task.sleep(1000)))
}
```

```text title="実行結果"
Err("timeout")
```

時間はミリ秒で指定します。期限に達するとタスクに中止を伝え、後始末を待ちます。終了までの時間は指定値を超えることがあります。成功時の戻り値は `Ok(タスクの戻り値)` です。

3つの処理に共通の期限を設ける場合は、`Task.join` を `Task.timeout` に直接渡します。次の例では、3つの待機をまとめて中止します。

```shiki
async fn main() effects { Async, Clock, Console } {
  let group = await Task.timeout(20, Task.join(
    Task.sleep(1000), Task.sleep(2000), Task.sleep(3000)
  ))
  println(group)
}
```

```text title="実行結果"
Err("timeout")
```

成功時は `Ok` の中に結果の配列が入ります。子タスクの関数内からさらに `Task.join` を呼ぶときは、経路に沿ったタスク数の積が32以下になるようにします。

## 同じ接続から何度も受け取る

[TCP](../concurrency/) の `Tcp.chunks(socket, n)` や [WebSocket](../websocket/) の `WebSocket.messages(socket)` で受信用のイテレーターを作れます。1件ずつ待つので、受信した値を処理してから次の値を要求できます。

```shiki
async fn read_chunk(chunks: TcpChunks) -> Result[Option[Array[Int]], String] effects { Async, Network } {
  await Task.timeout(500, Tcp.next(chunks))?
}
```

`Ok(Some(bytes))` は受信したデータ、`Ok(None)` は相手の送信終了、`Err` は失敗です。上の例の500ミリ秒は1回の読み取りの期限です。通信中の `next` が期限切れや `Task.select` で中止されると、元の接続を共有しているタスクもその接続を使えなくなります。

## SQL と RPC の結果を構造体で受け取る

戻り値の型を書くと、処理系が受信したデータをその型に照らして検査します。次の例はどちらも同じ `Reading` 型を使います。権限を渡さずに実行したときは、どちらも `Err` になります。

```shiki
struct Reading { label: String, voltage: F64 }

async fn main() effects { Async, Database, Network, Console } {
  let rows: Result[Array[Reading], String] = await Sql.query(
    "SELECT 'A' AS label, ?1 * 0.1 AS voltage", [25]
  )
  println(rows)
  let reading: Result[Reading, String] = await Rpc.call(
    "127.0.0.1:8080", "read", [1]
  )
  println(reading)
}
```

```text title="実行結果"
Err("permission denied: Sql.query")
Err("permission denied: Rpc.call")
```

- `Sql.query` は列名とフィールド名を照合し、0行以上の配列を返します。前の `local.json` を使うと1行目に `Ok([Reading { label: A, voltage: 2.5 }])` と表示されます。列の順序は自由です。重複・過不足・型違いが1つでもあると、結果全体が `Err` になります。型名・列名・値を合わせた結果の上限は64 KiBです。
- SQLite の整数は `Int`、実数は有限な `F64`、テキストは `String` か1文字の `Char` に対応します。`Bool` は整数の0か1だけを受け取ります。`NULL` を受け取る列は `Option` で包みます。
- `Rpc.call` は JSON-RPC 2.0 の応答の `result` を [JSON の変換規則](../data-exchange/) に従って検査します。例えば `{"jsonrpc":"2.0","id":1,"result":{"label":"A","voltage":2.5}}` は上の `Reading` に変換できます。

## JSON-RPC に名前付き引数を送る

`Rpc.call_json` は [JSON 変換](../data-exchange/) に対応した値を受け付けます。構造体は名前付き引数、配列やタプルは位置引数になります。JSON の値が真偽値や文字列などの単一値なら、1要素の配列で送ります。送信前に非有限の数値を拒否し、リクエスト全体を 64 KiB に制限します。

```shiki
struct Query { station: String, values: Array[F64], note: Option[String] }

async fn submit() -> Result[String, String] effects { Async, Network } {
  let q = Query { station: "北", values: [1.25, 2.5], note: None }
  await Rpc.call_json("127.0.0.1:8080", "submit", q)
}
```

この例の `params` は `{"station":"北","values":[1.25,2.5],"note":null}` です。結果は `String` として検査し、型が違う場合は `Err` になります。

## C 関数を宣言する

`extern "C" fn` に C 側の戻り値と `Unsafe` 効果を書きます。呼び出し側は `Async` と `Unsafe` を宣言し、`await` で `Result[T, String]` を受け取ります。次の例を `total.shiki` に保存します。

```shiki
extern "C" fn total(xs: Array[F64], bias: F64) -> F64 effects { Unsafe }

async fn main() effects { Async, Unsafe, Console } {
  println(await total([1.5, 2.0], 0.25))
}
```

Linux での例です。次を `total.c` として保存し、`cc -shared -fPIC total.c -o total.so` で共有ライブラリを作ります。

```c
#include <stddef.h>

double total(const double *xs, size_t n, double bias) {
    for (size_t i = 0; i < n; ++i) bias += xs[i];
    return bias;
}
```

同じディレクトリに次の `policy.json` を置きます。関数名、引数の型と順番、戻り値の型が一致したときだけ、ホストが指定した共有ライブラリを読み込みます。`shiki run total.shiki --policy policy.json` の結果は `Ok(3.75)` です。

```json
{
  "c_functions": {
    "total": { "library": "total.so", "params": ["Array[F64]", "F64"], "result": "F64" }
  }
}
```

- 引数は8個までです。`Int` と `I64`（ポリシーでは `Int`）は `int64_t`、`F64` は `double`、`F32` は `float`、`Bool` は0か1の `uint8_t`、`std.ffi` の `CInt` は `int` に対応します。戻り値はこれらのスカラーです。
- 引数には `Int`・`F64`・`F32`・`Bool` の1次元配列も使えます。C 側では読み取り専用の先頭ポインターと `size_t` の要素数をこの順で受け取ります。上限は既定で65,536要素です。長さ0のときはポインターを読み出さず、呼び出し終了後まで保持しないでください。
- ホストは共有ライブラリと依存先、配置場所、実際の C シグネチャを管理します。Shiki は C 側の宣言を検証できません。ライブラリは全入力と並行実行を安全に扱い、呼び出し元に制御を返す必要があります。ネイティブコードは同じプロセスの権限で実行され、実行中の C 関数は期限を過ぎても強制停止できません。
- 相対パスはポリシーファイルのあるディレクトリを基準に解決します。Rust 側で直接ポリシーをデシリアライズするときは絶対パスを指定します。

### 配列を受け取り、状態コードを調べる

数値計算ライブラリでは、呼び出し側が結果の置き場所を渡し、関数が `int` の状態コードを返す形がよく使われます。`std.ffi` の `Out[T]` が出力配列、`CInt` が C の `int` に対応します。次を `forces.c` として保存し、共有ライブラリ `forces.so` を作ります。

```c
#include <stddef.h>

int forces(const double *x, size_t n, double *out, size_t m) {
    if (m != n) return 3;
    for (size_t i = 0; i < n; ++i) out[i] = -2.0 * x[i];
    return 0;
}
```

```shiki
import std.ffi as ffi

extern "C" fn forces(x: Array[F64], out: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }

async fn run(x: Array[F64], n: Int) -> Result[Array[F64], String] effects { Async, Unsafe } {
  ffi.success(await forces(x, ffi.out(n))?)
}

async fn main() effects { Async, Unsafe, Console } {
  println(await run([1.5, -2.0], 2))
  println(await run([1.5, -2.0], 3))
}
```

```json
{
  "c_functions": {
    "forces": {
      "library": "forces.so",
      "params": ["Array[F64]", "Out[F64]"],
      "result": "CInt",
      "array_limit": 1000000
    }
  }
}
```

出力は `Ok([-3, 4])` と `Err("C status 3")` です。

- `ffi.out(n)` で長さを決めます。C には、全要素を0（`Bool` は `false`）で初期化した領域へのポインターと要素数 `n` が渡ります。C が書かなかった要素は0のままです。
- 戻り値の型は、C の戻り値を先頭に、`Out` 引数と同じ順番で配列を並べたタプルです。ポリシーの `result` には C の戻り値だけを書きます。
- 状態コードの意味はライブラリごとに異なります。`ffi.success` は0を成功とみなし、それ以外を `Err("C status N")` にします。値を直接調べるには `status.value` を使います。
- `ffi.success` の引数は `(CInt, T)` の組です。`Out` 引数が2個以上あるときは、`let (status, a, b) = await f(...)?` で分解し、`let (a, b) = ffi.success((status, (a, b)))?` のように配列を1つの値へまとめ直して渡します。
- 入力配列はコピーを渡すので、C 側が誤って書き換えても元の配列は変わりません。
- `array_limit` は配列1個あたりの要素数の上限です。省略時は65,536で、1から16,777,216まで指定できます。

負の長さ、`int` に収まらない `CInt`、上限を超えた配列は、C を呼ぶ前に `Err` になります。

### C 側のオブジェクトを使う

ポインターを `Int` で受け取り、`defer` で解放します。C 側の `potential_new` は、作ったポインターを `int64_t` として出力配列に書きます。

```shiki
import std.ffi as ffi

extern "C" fn potential_new(k: F64, handle: ffi.Out[Int]) -> (ffi.CInt, Array[Int]) effects { Unsafe }
extern "C" fn potential_eval(handle: Int, x: Array[F64], f: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }
extern "C" fn potential_free(handle: Int) -> ffi.CInt effects { Unsafe }

async fn forces(k: F64, x: Array[F64]) -> Result[Array[F64], String] effects { Async, Unsafe } {
  let handle = ffi.success(await potential_new(k, ffi.out(1))?)?
  let p = handle[0]
  defer {
    let _ = await potential_free(p)
  }
  ffi.success(await potential_eval(p, x, ffi.out(x.len()))?)
}
```

`defer` が登録された後は、関数の終わりに達したとき、`?` で抜けたとき、`Task.timeout` で中断されたときのいずれでも、`potential_free` が1回だけ呼ばれます。`defer` を書かなければ解放されません。

実行中の C 関数は中断できません。`potential_new` の実行中に期限が過ぎても、呼び出し元はポインターを受け取り、`defer` を登録します。`extern "C"` の呼び出しと `std.ffi` の関数では、タスクが中断されないためです。この保証を保つには、オブジェクトを作ってから `defer` までの間に、`?`、`match`、添字、`std.ffi` の関数だけを置いてください。ループ、ほかの `await`、ほかの関数の呼び出しを挟むと、`defer` の前にタスクが中断され、オブジェクトが解放されないことがあります。`potential_new(...)` 自体を `Task.timeout` に渡した場合や、期限のある処理の中で `async` の補助関数にオブジェクトを作らせた場合も同様です。

関数の外へオブジェクトを渡す場合は、`Int` を [`affine struct`](../typestate/) で包み、値を消費する関数で解放すると、二重解放がコンパイルエラーになります。詳細は [ADR 0375](https://github.com/ks250206/shiki-lang/blob/main/specification/0375-extern-c-output-arrays-and-handles.md) にあります。

### Native AOT で実行する

上の例を Linux でコンパイルすると、次のコマンドで `Ok(3.75)` を確認できます。

```sh
shiki build total.shiki --target native --pipeline core -o total
./total --policy policy.json
```

実行時のポリシーで共有ライブラリを選びます。x86-64 Linux と arm64 macOS で動作を確認しました。Windows MSVC での検証は別途行います。許可がない場合は `Err("permission denied: C.total")` を返します。`--` の後ろに置いたプログラム引数で権限を付与することはできません。

Linux・macOS で静的リンクするには、`cc -fPIC -c total.c -o total.o` と `ar rcs total.a total.o` を実行し、ポリシー内のライブラリ名を `total.a` に変えます。`--policy policy.json` を**ビルド時と実行時の両方**に指定してください。ビルド時にシンボルが見つからない場合は宣言位置に `SHK-B002` が出ます。

実行時にはアーカイブを開き直さず、`std::path::absolute` で字句的に正規化した絶対パスを比較します。同じファイルを指すシンボリックリンクなどでも、正規化後のパスが異なると呼び出しを拒否します。内部用の接頭辞 `shiki_` は、インポート名にもアーカイブの公開シンボルにも使用できません。

C 側で配列のコピーを書き換えたり解放したりしないでください。文字列、生ポインター、`void` 戻り値、可変長引数、境界を越える例外やパニックには対応していません。詳細は [ADR 0350](https://github.com/ks250206/shiki-lang/blob/main/specification/0350-user-extern-c-ffi.md) と [ADR 0375](https://github.com/ks250206/shiki-lang/blob/main/specification/0375-extern-c-output-arrays-and-handles.md) を参照してください。

## 外部操作の一覧

すべて `Async` と次の表の effect が必要です。成功値を `Ok` で、拒否や外部エラーを `Err(String)` で返します。

| 呼び出し | effect | 許可する JSON のキー |
| --- | --- | --- |
| [`Ai.generate(prompt)`、`Ai.generate_int(prompt)`](../assist/) | LLM・Network | `ai`・`network` |
| `Http.get(addr, "/")` | Network | `network` |
| `Tcp.exchange(addr, "ping")`、`Tcp.connect(addr)` | Network | `network` |
| `Tcp.listen(addr)` | Network | `tcp_listen` |
| `WebSocket.exchange(addr, "/", "hello")`、`WebSocket.connect(addr, "/")` | Network | `network` |
| `Http.listen(addr)`、`Http.serve_once(addr, handler)` | Network | `listen`、ループバック以外ではさらに `http_clients` |
| `Rpc.call(addr, "read", [1])` | Network | `network` |
| `Rpc.call_json(addr, "submit", q)` | Network | `network` |
| `Rpc.call_int(addr, "add", [40, 2])` | Network | `network` |
| `Sql.query("SELECT ?1 AS id", [42])` | Database | `sqlite` |
| `Sql.query_int("SELECT ?1", [42])` | Database | `sqlite` |
| [`Sql.query_params`](../database/) | Database | `sqlite` |
| [`Sql.transaction`・`Sql.transaction_params`](../database/) | Database | `database` |
| `Process.run("/bin/echo", ["hello"])` | Process | `processes` |
| `Process.spawn(path, args, stdin, env, cwd)` | Process | `spawns` |
| [`process.start(command, files)`](../process/) | FileSystem と Process | `starts` |
| `C.abs(-42)` | Unsafe | `c_abs` |
| `extern "C" fn` の呼び出し | Unsafe | `c_functions` |
| [`Wit.call`・`Wit.call_unit`](../wit/) | Unsafe | `wit_modules` |
| `Wit.apply(21)` | Unsafe | `wit` |

通信先は `"network": ["127.0.0.1:8080"]` のように IP アドレスとポートを組にして指定します。平文の HTTP/1.1、TCP、WebSocket クライアントを使います。RPC は `/` 宛ての JSON-RPC 2.0 です。従来の `Rpc.call` と `Rpc.call_int` は整数配列を送ります。`Rpc.call_int` は整数1個、`Rpc.call` は指定した型の値を受け取ります。通信や子プロセスの既定の待ち時間は 10 秒、受信は 64 KiB までです。

`"processes": [["/bin/echo", "hello"]]` は実行ファイルの絶対パスと引数が一致した場合だけ起動を許可します。シェルは自動起動しません。許可したプログラム自体は OS の権限で動くため、信頼できるものだけ指定してください。

`examples/host.json` には `C.abs` の許可と、[サンプルの WIT 定義](https://github.com/ks250206/shiki-lang/blob/main/examples/apply.wit) に対応する `examples/apply.wat` の指定もあります。リポジトリのルートから実行してください。`Wit.apply` は符号付き64ビット整数1個を受け渡します。複数引数・文字列・構造体の受け渡しは [WIT の型付き連携](../wit/) を参照してください。

## 終了コードと標準エラーを受け取る

ネイティブ CLI の標準インタプリタで `Process.spawn` を使います。次は Unix 系 OS の `/usr/bin/grep` に標準入力を渡し、該当する行がない場合の終了コード 1 を確認する例です。

```json title="host.json"
{
  "spawns": [{
    "argv": ["/usr/bin/grep", "blue"],
    "stdin": true,
    "env": {"LC_ALL": "C"},
    "cwd": "/tmp"
  }],
  "timeout_ms": 2000,
  "receive_limit": 8192
}
```

```shiki title="search.shiki"
async fn main() effects { Async, Process, Console } {
  let result: Result[ProcessOutput, String] = await Process.spawn(
    "/usr/bin/grep", ["blue"], "red\n", [("LC_ALL", "C")], "/tmp"
  )
  match result {
    Ok(output) => println((output.code, output.stdout, output.stderr)),
    Err(message) => println(message),
  }
}
```

`shiki run search.shiki --policy host.json` は `(1, , )` を表示します。終了コードが 0 以外でも、正常に終了コードを受け取れれば `Ok` です。`Process.run` は従来どおり、成功時は標準出力の文字列、終了コードが 0 以外なら `Err` を返します。

- `spawns` には実行ファイルの絶対パスに続けて全引数を `argv` に書きます。引数の順序、環境変数の名前と値、作業ディレクトリがすべて一致した場合だけ起動できます。`processes` と `spawns` は独立した許可です。
- 親の環境変数は渡しません。空の環境には `[]`、現在の作業ディレクトリには `""` を渡し、設定では `env` と `cwd` を省けます。指定する作業ディレクトリは絶対パスです。
- `stdin: true` で最大 64 KiB の任意の文字列を入力できます。省略すると空文字だけを受け付けます。入力を命令として実行するプログラムには任意入力を許可しないでください。
- 10 分を超える処理、512 KiB を超える出力、実行中の監視と停止には [`process.start`](../process/) を使います。

### 実行時間と受信量を調整する

`host.json` の最上位に指定します。上限を変更しても操作の許可は増えません。

| キー | 既定値 | 指定範囲 |
| --- | --- | --- |
| `timeout_ms` | 10000 | 1〜600000 ミリ秒 |
| `receive_limit` | 65536 | 1〜524288 バイト |
| `body_limit` | なし | 1〜1048576 バイト |
| `stream_limit` | 67108864 | 1〜1073741824 バイト |
| `idle_timeout_ms` | 30000 | 1〜600000 ミリ秒 |

`timeout_ms` が 10000 より大きいときは、`Task.sleep` とチャネル・ロックの待ちの上限もその値まで延びます（[待ち時間の上限とデッドロック](../concurrency/#待ち時間の上限とデッドロック)）。`receive_limit` は TCP の読み取り、HTTP 本文、WebSocket メッセージ、子プロセスの標準出力と標準エラーに個別に適用します。超過やタイムアウトは `Err` になり、子プロセスは停止して終了を待ちます。`Task.timeout` による短い期限も引き続き有効です。HTTP ヘッダーや送信データ、ファイルの上限は別です。`body_limit` を指定すると、HTTP サーバーの受信と送信、HTTP クライアントの送信の本文はこの上限になります（[HTTP サーバー](../http-server/)）。`stream_limit` と `idle_timeout_ms` は[少しずつ送受信する HTTP の本文](../http-streaming/)だけに適用し、本文 1 つの合計サイズと、次のデータを待つ時間を制限します。

## 期限とデータの受け渡し

`await Task.timeout(200, Task.timeout(20, work()))` では、内側だけが期限切れになると `Ok(Err("timeout"))` が返ります。外側が先か同時なら `Err("timeout")` です。`Task.join` や `Task.zip` の各引数にも個別の期限を付けられます。

- [時計を差し替える](../host-effects/)と、成功した `Task.sleep(n)` で仮想時間を進められます。JavaScript でも `Clock.handle`、`Random.handle`、ファイル読み取り、HTTP、データベースのハンドラーを使えます。
- [ジェネレータ](../generator/)から一度ずつ受け取るには `Stream[T]`、待機を伴う場合は `AsyncStream[T]` と `await s.next()` を使います。
- [チャネル](../concurrency/)の空きを待たずに試すには `Channel.try_send`、最新値の共有には `Watch`、購読者ごとに順番に届けるには `Broadcast` を使います。
- `Task.sleep` や I/O など効果のある初期化を1回だけ行うには [`std.sync` の `Once`](../concurrency/#1回だけ初期化する) を使います。

## Core VM と WasmGC の待機とキャンセル

リポジトリのルートで次の両方を試せます。どちらも `Some("A")`、`Some("B")`、`None` の順に表示します。

```sh
shiki run examples/concurrency.shiki --pipeline core
shiki run examples/concurrency.shiki --target wasm-gc
```

Core VM は直線的な非同期関数を最大 32 フレーム、補助スロット 128 個に展開します。チャネルの容量は 1〜1024 の整数リテラルで指定します（[ADR 0289](https://github.com/ks250206/shiki-lang/blob/main/specification/0289-async-await-and-channel-state-machines.md)）。全タスクが待機すると論理時計が次の期限に進みます。WasmGC では容量 0 のチャネルで送信側と受信側が揃ったときに値を渡せます。タスクをキャンセルすると、未確定の待機を取り消し、登録済みの後始末を逆順に実行します。

`wasm-gc` の `await Task.sleep(n)?` はホストのタイマーを待ちます。期限だけなら論理時計をすぐに進められます。環境を問わずスリープするには名前付きの非同期関数を直接呼びます。非同期クロージャーや関数値の中で待機するには JSPI が必要です。時計を読むには `Async` と `Clock` を宣言します。詳しくは [WasmGC の時計と非同期処理](../../reference/targets/#wasmgc-の時計と非同期処理) を参照してください。

`wasm-gc` で OS 乱数を使う関数には `Async` と `Random` を宣言します。`policy.json` に `{"random":true}` を書き、`shiki run examples/crypto.shiki --target wasm-gc --policy policy.json` を実行してください。`await Random.bytes(n)`（0〜65,536 バイト）、`await Uuid.v4()`、`std.nanoid` が使えます。`ulid.new()` には `"clock":true` も必要です。組み込み先では `permissions.async` と `permissions.entropy` を明示的に許可します。シードを指定する `std.random` にはどちらの権限も不要です。

## Native の Core パイプラインで実行する

`shiki build FILE --target native --pipeline core` は、`async fn`、非同期クロージャー、`async trait` のメソッド、`generator fn` を Core IR の状態機械として直接コンパイルします。各 `await` と `yield` で関数を分け、再開後にも使う値と、`defer` や `errdefer` が参照する値だけをフレームに保存します。

`Task.join`、`zip`、`select`、`timeout`、`all` の子は、CPU の数を上限とする複数のスレッドで実際に並行して動きます。`Channel`、`Watch`、`Broadcast`、`Mutex`、`Semaphore`、`Atomic` と [std.sync](../concurrency/)、`std.retry` も同じ実行器で動きます。上限は環境変数 `SHIKI_ASYNC_WORKERS`（1〜64）で変えられます。

```bash
shiki build main.shiki --target native --pipeline core -o main
SHIKI_ASYNC_WORKERS=4 SHIKI_NATIVE_COUNTS=1 ./main
```

2 行目は終了時に、同時に動いたタスクの最大数 `async_workers`、作ったスレッドの数 `async_threads`、残ったタスクや待機者の数を標準エラーに書きます。タスクの中の `par_map` や表の集計は、ほかのタスクや配列の計算が使っていない CPU の分だけスレッドを増やします。タスクの数だけスレッドが掛け合わされることはありません。CPU の 5 分の 2 は空けておき、タイマーや入出力を待つタスクがすぐに進めるようにします。`SHIKI_DATA_THREADS=N` は、1 つの配列の計算が使うスレッドと、配列の計算が追加するスレッドの合計を N までに抑えます。

親は、すべての子が終わるか、取り消された子の後始末が済んでから進みます。子の `print`・`println` と `Io.stdout()` への `Io.write` は、どの子が先に終わっても引数の順に出力します。`Task.timeout` は、await を含まない無限ループも止めます。どのタスクも進めなくなると、待っている操作はすぐに `Err("deadlock: every task is waiting on a channel or lock")` を返します。チャネルやロックの待ちに 10 秒の上限はありません。区切るには `Task.timeout` を使います。

タスクも同期の型も使わないプログラムには、実行器のアーカイブをリンクしません。

Native AOT と WASI 0.2 では、`dyn Handler + Send + Sync` などのトレイトオブジェクトを通じて `await h.handle(req)` と呼び出せます。実装が中断すると、再開時にはその実装のフレームから処理を続けます（[ADR 0411](https://github.com/ks250206/shiki-lang/blob/main/specification/0411-dyn-trait-async-methods-core.md)）。

次の形はコンパイル時に `SHK-B001` で拒否します。待機を含む `defer` または `errdefer` の本体と、`generator fn` の `yield` の時点で登録済みの `defer` または `errdefer` です。最後まで回さずに捨てた列の `defer` を、インタープリターは実行しますが、Native のフレームは実行しないためです。`local` 引数を持つ非同期関数、`Stream`・`AsyncStream` を返すジェネレータも拒否します。フレームの形は [ADR 0351](https://github.com/ks250206/shiki-lang/blob/main/specification/0351-native-core-coroutines.md)、実行器と所有権の規則は [ADR 0352](https://github.com/ks250206/shiki-lang/blob/main/specification/0352-native-task-executor.md) にまとめています。

## 型付き JSON ハンドラーを登録する

Stage 2 では非同期関数を直接ルーターに渡せます。[実行例](https://github.com/ks250206/shiki-lang/blob/main/crates/shiki-cli/tests/typed_handlers/router.shiki) の `App` は登録用メソッドを定義し、すべての経路を 1 つの配列に格納します。

```text
let app = app.post_json[Input]("/users", create_user)
let app = app.put_json[Update]("/users", update_user)
let app = app.patch_json[Patch]("/users", patch_user)
```

最初の行で `create_user` の引数が `Input` か検査します。共通のアダプターは `ctx.json_body[Input]()` が成功したときだけ、復号した値をコールバックに渡します。`[T: Codec]` を持つメソッドからは JSON・TOML・YAML の変換を使えます。`Map[Int, Int]` などは呼び出し位置で制約違反になります。

フィールドに `async fn(Input) -> String effects { Async }` を保持し、`await route.handle(input)` で呼び出せます。クロージャーが取り込む値には Send が必要で、効果はフィールドの型に合わせます。取り込みがなくても、非同期関数のフィールドを持つ構造体は Send・Sync の対象外です。Channel で送信したり、`dyn Handler + Send` に変換したりすることはできません。

Codec 制約付きメソッドは Core VM と Native AOT で実行できます。格納したコールバックが `Task.sleep` などで中断する場合は Native AOT を使います。Core VM の `shiki run` はこの操作を拒否します。この例では中断する処理をコールバックにまとめ、動的メソッド自身が中断用フレームを必要としないようにしています。
