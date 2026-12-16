# ADR 0201 — `std.http` の非同期のルートとミドルウェア、ハンドラーの状態

採用。対象は `std.http`、文書、試験。新しい構文、予約語、prelude の名前は追加しない。`std.http` に `route_async`、`route_params_async`、`wrap_async`、`proceed`、`unchanged` を加える。Issue #251 の「`web.serve_async` と `serve_concurrent` のハンドラーに状態を渡せない」「`std.http` のルーターとミドルウェアが同期の関数にしか使えない」に対応する。

```shiki
import std.http

struct Config {
  prefix: String,
  token: String,
}

async fn list(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "notes")
}

async fn missing(req: http.Request) -> Result[http.Response, String] effects { Async } {
  Ok(http.empty(404))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let config = Config { prefix: "/api", token: "secret" }
  let hits = (await Atomic.new(0))?
  let app = async fn(req: http.Request) -> Result[http.Response, String] effects { Async } {
    let _ = (await Atomic.fetch_add(hits, 1))?
    await http.route_async(req, "GET", config.prefix + "/notes", list, missing)
  }
  let auth = async fn(req: http.Request) -> Result[http.Request, http.Response] effects { Async } {
    match req.header("authorization") {
      Some(value) if value == "Bearer " + config.token => Ok(req),
      _ => Err(http.empty(401)),
    }
  }
  let signed = fn(path: String) -> http.Request { http.get(path).with_header("authorization", "Bearer secret") }
  for req in [signed("/api/notes"), http.get("/api/notes"), signed("/api/other")] {
    let res = (await http.wrap_async(req, auth, app, http.unchanged))?
    println(res.status)
  }
  println((await Atomic.load(hits))?)
  Ok(())
}
```

```text title="実行結果"
200
401
404
2
```

## 背景

`web.serve_async` と `web.serve_concurrent` は名前付きの `async fn` しか受け取らず（[ADR 0069](0069-http-server-concurrency.md)）、設定の値や `Atomic`・`Mutex` のハンドルをハンドラーに渡す手段がなかった。`std.http` の `route`・`route_params`・`wrap` は同期の関数 `fn(Request) -> Response` を組み合わせる関数で、ファイルやデータベースを読むハンドラーには使えなかった。

## 決定

### 状態は非同期クロージャーで取り込む

[ADR 0199](0199-async-closures-and-nested-async-functions.md) の非同期クロージャーは async コールバックの引数に渡せるので、`web.serve_async(server, handler, count)` と `web.serve_concurrent(server, handler, options)` のハンドラーにそのまま使える。設定の構造体は作った時点の値として、`Atomic`・`Mutex`・`Channel` はハンドルとして取り込み、要求ごとのタスクが同じ状態を共有する。取り込みは Send でなければならないので、同時に動くハンドラーが `Cell` を共有することはない。`std.web` に新しい関数は加えない。

### 非同期のルートとミドルウェア

| 関数 | 動作 |
| --- | --- |
| `route_async(req, method, path, handle, fallback)` | メソッドと最初の `?` より前のパスが一致すれば `await handle(req)`、そうでなければ `await fallback(req)`。照合は `route` と同じ |
| `route_params_async(req, method, pattern, handle, fallback)` | `path_params` で照合し、一致すれば `await handle(req, params)`、一致しなければ `fallback`、不正なエンコードなら `Ok(empty(400))`。`route_params` と同じ |
| `wrap_async(req, before, handle, after)` | `before(req)` が `Ok(next)` なら `handle(next)` の応答を、`Err(res)` ならその応答を `after` に渡して返す。`handle` の `Err` はそのまま返す |
| `proceed(req)`、`unchanged(req, res)` | 何もしない `before` と `after` |

`handle` と `fallback` の型は `async fn(Request) -> Result[Response, String] effects { Async | e }` で、`web.serve_async` のハンドラーと同じ。`before` は `async fn(Request) -> Result[Request, Response] effects { Async | e }`、`after` は `async fn(Request, Response) -> Response effects { Async | e }`。結果の効果は引数の効果の和で、呼び出し側の行で数える。

ルーターは `route_async` を呼ぶ `async fn` か非同期クロージャーとして書き、あるルートの `fallback` に次のルートを渡してつなぐ。

### 同期版と形が違う理由

同期の `route(method, path, handle, fallback)` はハンドラーを返し、`wrap(handler, middleware)` の `middleware` は次のハンドラー `next` を引数に受け取る。非同期版を同じ形にするには、async コールバックの型を結果の型と、コールバックの引数の型の中に書く必要がある。

- 結果の位置の `-> async fn(Request) -> ... effects { Async | e }` は、効果の行の尾 `e` を返す関数の側で束縛することになり、返したハンドラーを渡す先（`serve_concurrent` など）の行と一致させる規則が別に要る。
- `middleware: async fn(Request, async fn(Request) -> ...) -> ...` のように async コールバックを受け取る async コールバックは、関数型の効果の行が不変（[ADR 0050](0050-effects.md)）なので、`next` の効果を外側の行と一致させる書き方を利用者に強いる。

要求を引数に取る形なら、すべてのコールバックが直接の引数になり、既存の async コールバックの規則（直接の引数の位置だけで行を広げる）だけで型が付く。ミドルウェアの前後の処理は、`next` を呼ぶ 1 つの関数ではなく `before` と `after` に分ける。

## 対象外とした項目

- **効果について多相な `route`・`wrap`**（同期と非同期の両方に使える 1 つの関数）: 上記の理由で型が付かない。
- **非同期のハンドラーを返す `route_async`**: 同上。
- **`std.web` の状態用の引数**（`serve_with_state(server, state, handler)` など）: 非同期クロージャーの取り込みで足りる。

## バックエンド

`route_async`、`wrap_async`、`proceed`、`unchanged` はインタープリター、ネイティブ、WASM、JavaScript で同じ出力になる。`route_params_async` は `route_params` と同じく `WebFormat.decode` を使うので、JavaScript では `SHK-B001` で、ほかの 3 つで動く。`web.serve_async`・`web.serve_concurrent` で待ち受けるのは従来どおりインタープリターだけ。

## 互換性

- `std.http` に公開の関数が 5 つ増える。同名の利用者の関数とは、従来どおりモジュールの名前で区別する。
- `shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

- `tests/conformance/http-async-routes.shiki`（インタープリター、ネイティブ、WASM と `javascript.rs` の JavaScript）: 取り込んだ設定と `Atomic`、`route_async` の連結、`wrap_async` の認証（通過と即答）、`after` に渡る即答の応答、`handle` の `Err`、`proceed` と `unchanged`。
- `crates/shiki-interpreter/tests/web.rs`: `async_closure_handlers_keep_shared_state_in_their_captures`（`web.serve_concurrent` に `Config`・`Atomic`・`Mutex` を取り込んだ非同期クロージャーを渡し、`route_params_async` の一致・400・404 を確かめる）。
