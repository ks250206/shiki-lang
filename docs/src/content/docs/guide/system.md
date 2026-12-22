---
title: OS の情報・一時ファイル・シグナル
description: ポリシーで許可したプラットフォームやディレクトリの情報を読み、自動で片付く一時ファイルを使い、Ctrl-C や SIGTERM を受けてサーバーを段階的に止めます。
---

`std.sys` は実行中のホストに関する情報、一時ファイルと一時ディレクトリ、プロセスのシグナルを扱います。どれもホストによって結果が変わるため純粋な関数ではなく、エフェクトの宣言に加えてポリシーで項目ごとに許可します。既定ではすべて拒否されます。設計の詳細は [ADR 0081](https://github.com/ks250206/shiki-lang/blob/main/specification/0081-os-system-signals.md) にあります。

| 操作 | 戻り値 | エフェクトと許可 |
| --- | --- | --- |
| `Sys.platform()` | `Platform`（`os`・`arch`・`family`・`cpu_count`） | Environment と `system` の `"platform"` |
| `Sys.hostname()` | `String` | Environment と `"hostname"` |
| `Sys.pid()` | `Int` | Environment と `"pid"` |
| `Sys.cwd()` | `String`（絶対パス） | Environment と `"cwd"` |
| `Sys.home_dir()` | `Option[String]` | Environment と `"home_dir"` |
| `Sys.temp_dir()` | `String`（絶対パス） | Environment と `"temp_dir"` |
| `Fs.create_temp_dir(prefix)` | `String`（`files.root` からの相対パス） | FileSystem と `files.temp`、`create`、`modify` |
| `Fs.create_temp_file(prefix, suffix)` | `String` | FileSystem と `files.temp`、`create`、`modify` |
| `Fs.remove_temp(path)` | `Unit` | FileSystem と `modify` |
| `Signal.listen()` / `Signal.next()` | `Unit` / `String` | Process と `signals` |
| `Http.shutdown(server)` | `Unit` | Network |
| `Http.drain(server, timeout_ms)` | `Bool` | Network |

これらは標準インタプリタ（`shiki run`）で使えます。`Http` の 2 つを除き、Linux と macOS のネイティブビルド（Stage 2）でも同じポリシーで動きます。[ホスト操作とポリシー](../build/#ホスト操作とポリシー)に渡し方と違いをまとめています。Wasm、JavaScript、ブラウザーのビルドでは、ビルド時に `SHK-B001` で拒否します。

## ホストの情報を読む

```shiki
import std.sys

async fn main() effects { Async, Console, Environment } {
  match await sys.platform() {
    Ok(p) => println(p.os + "/" + p.arch + " " + p.cpu_count.to_string() + " CPUs, unix: " + sys.is_unix(p).to_string()),
    Err(e) => println(e),
  }
  println(await sys.hostname())
  println(await sys.home_dir())
}
```

```text title="実行結果"
permission denied: Sys.platform
Err("permission denied: Sys.hostname")
Err("permission denied: Sys.home_dir")
```

ポリシーの `system` に、読みたい項目だけを並べます。未知の名前や重複は読み込み時のエラーです。

```json
{"system": ["platform", "hostname", "home_dir"]}
```

```text title="許可した場合の出力例"
macos/aarch64 10 CPUs, unix: true
Ok("build-01")
Ok(Some("/Users/me"))
```

- `os` は `"linux"`・`"macos"`・`"windows"` など、`arch` は `"x86_64"`・`"aarch64"` など、`family` は `"unix"` か `"windows"` です。
- `cwd`・`home_dir`・`temp_dir` はホストの絶対パスで、表示やログのためのものです。`HOME` や `TMPDIR` が相対パスや空の値なら `Err("… is not an absolute path")` になります。`Fs` の操作は絶対パスを拒否し、常に `files.root` から解決するので、これらを渡してもファイルを扱える範囲は広がりません。`Fs` に「現在のディレクトリ」はありません。

## 一時ファイルと一時ディレクトリ

ポリシーの `files` に `temp` を加えると、`files.root` の中のそのディレクトリに一時項目を作れます。`temp` は root からの相対パスで、`"."` なら root 自体です。作成には後片付けのための `modify` も必要です。

```json
{"files": {"root": "workspace", "allow": ["read", "create", "modify"], "temp": ".tmp"}}
```

`sys.with_temp_dir(prefix, body)` は一時ディレクトリを作って `body` に渡し、終わったら中身ごと削除します。`body` が `Err` を返しても、タスクが中止されても削除します。

```shiki
import std.sys

async fn count_rows(dir: String) -> Result[Int, String] effects { Async, FileSystem } {
  let path = dir + "/rows.csv"
  (await Fs.write_text(path, "a,b\n1,2\n3,4\n"))?
  let text = await Fs.read_text(path)?
  Ok(text.lines().len())
}

async fn main() effects { Async, Console, FileSystem } {
  println(await sys.with_temp_dir("report-", count_rows))
}
```

```text title="実行結果"
Err("permission denied: Fs.create_temp_dir")
```

```text title="許可した場合の出力"
Ok(3)
```

- 名前は `prefix + 連番 + suffix`（例：`.tmp/report-1`）です。作成は排他的で、既存のファイルやシンボリックリンクを開くことはありません。Unix では他のユーザーから読めない権限（ディレクトリ `0700`、ファイル `0600`）で作ります。
- `Fs.create_temp_file(prefix, suffix)` は空のファイルを作ります。中身は `Fs.replace_text` で書き込みます。
- 自分で消すときは `defer { let _ = await Fs.remove_temp(path) }` と書きます。`Fs.remove_temp` はこの実行で作った一時項目のパスだけを受け付け、ディレクトリは中身ごと削除します（リンクの先はたどりません）。
- 消し忘れた一時項目は、`main` が終わったとき（`Err` や `Cli.exit` でも）に削除されます。同時に存在できるのは 4096 個までです。
- 一時項目は実行ごとに管理します。同じポリシーで並行して動く別の実行の項目は、`Fs.remove_temp` でも終了時の削除でも消えません。

## シグナルを受け取る

ポリシーの `signals` に `"interrupt"`（Ctrl-C、SIGINT）、`"terminate"`（SIGTERM）、`"hangup"`（SIGHUP）から受け取るものを指定します。`sys.listen_signals()` 以後、それらのシグナルでプロセスは終了せず、`sys.next_signal()` が名前を返すまで保留されます。`sys.wait_for_shutdown()` は `hangup` を読み飛ばし、`interrupt` か `terminate` を待ちます。

```shiki
import std.sys

async fn wait() -> Result[String, String] effects { Async, Process } {
  await sys.listen_signals()?
  await sys.wait_for_shutdown()
}

async fn main() effects { Async, Console, Process } {
  match await wait() {
    Ok(name) => {
      println("stopping after " + name)
      await Cli.exit(sys.exit_status(name))
    }
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
permission denied: Signal.listen
```

```json
{"signals": ["interrupt", "terminate"]}
```

この設定で実行して Ctrl-C を押すと `stopping after interrupt` を表示し、終了コード 130 で終わります（`terminate` なら 143）。

- 待ちには通信のような既定の期限がありません。期限を付けるなら `await Task.timeout(5000, Signal.next())` と書きます。`Task.select` で他のタスクが先に終わったときも、待ちは数ミリ秒以内に中止されます。中止された待ちはシグナルを取らないので、届いたシグナルは次の `Signal.next()` が返します。
- 停止処理が止まっても、同じシグナルを重ねて送ればプロセスは既定の動作で終了します（このとき一時項目は残ることがあります）。
- 許可していないシグナルは既定の動作（終了）のままです。シグナルは Linux、Android、macOS、iOS、BSD 系で使えます。Windows やその他の OS では `Signal.listen`・`Signal.next` が `Err` を返します。

## HTTP サーバーを段階的に止める

`web.serve_until_signal(server, handle, options, grace_ms)` は `web.serve_concurrent` と同じように要求を処理し、`interrupt` か `terminate` を受けると新しい接続の受け付けをやめ、処理中の要求が終わるのを最大 `grace_ms` ミリ秒（0〜600000）待ちます。期限内に終われば `Ok(Some(シグナル名))`、`options.count` 件を処理し終えたときは `Ok(None)`、期限を過ぎると残りのハンドラーを中止して `Err` を返します。途中でハンドラーが失敗していれば、その最初の `Err` を返します。何も処理していなければ `grace_ms` が 0 でもすぐに `Ok(Some(シグナル名))` で止まります。引数の誤りや呼び出し側の中止を含め、どの終わり方でも必ずサーバーを閉じます。

```shiki
import std.http
import std.sys
import std.web

async fn hello(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "hello " + req.path)
}

async fn serve() -> Result[Option[String], String] effects { Async, Clock, Network, Process } {
  let server = await Http.listen("127.0.0.1:8080")?
  await web.serve_until_signal(server, hello, web.serve_options(), 5000)
}

async fn main() effects { Async, Clock, Console, Network, Process } {
  match await serve() {
    Ok(Some(name)) => await Cli.exit(sys.exit_status(name)),
    Ok(None) => println("served all requests"),
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
permission denied: Http.listen
```

```json
{"listen": ["127.0.0.1:8080"], "signals": ["interrupt", "terminate"]}
```

- 直接書くときは `await Http.shutdown(server)` を使います。待ち受けのソケットを閉じてから戻るので、同じアドレスをすぐ待ち受け直せます。受け取り済みの要求は `Http.accept` から返し続け、処理中の要求がなくなると `Err("HTTP server closed")` を返します。ハンドラーは中止しません。続く `Http.close` は残りを中止して閉じます。
- `await Http.drain(server, ms)` は、処理中の要求（受信中・待機中・ハンドラーの実行中）がなくなるまで最大 `ms` ミリ秒（0〜10000）待ち、なくなれば `Ok(true)` を返します。何もしていない持続接続は数えません。
- `signals` の許可がなければ、`serve_until_signal` は待ち受けを始めずに `Err("permission denied: Signal.listen")` を返します。
