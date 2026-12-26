---
title: WebSocket Messaging
description: Exchange text and binary messages over ws:// and wss://, or upgrade HTTP/1.1 routes to WebSockets on the same port.
---

WebSocket operations require `effects { Async, Network }` and explicit policy
grants (`network` for outbound clients, `listen` for servers, plus `tls` /
`tls_listen` for `wss://`). Both the reference interpreter and Native Core
(`shiki build --target native --pipeline core`) support these APIs.

## Client and Standalone Server

`WebSocket.connect(address, path)` and `WebSocket.accept(address, path)` return
a `WebSocket` handle for bidirectional text and binary messaging:

```shiki
async fn greet(socket: WebSocket) -> Result[Option[String], String] effects { Async, Network } {
  await WebSocket.send_text(socket, "Hello")?
  await WebSocket.recv_text(socket)
}
```

| Call | Example received value |
| --- | --- |
| `await WebSocket.recv_text(socket)` | `Ok(Some("Hello"))` |
| `await WebSocket.recv_binary(socket)` | `Ok(Some([0, 255]))` |
| `await WebSocket.recv(socket)` | `Ok(Some(("binary", [0, 255])))` or `Ok(Some(("text", [72, 105])))` |

Use `WebSocket.messages(socket)` and `WebSocket.next(messages)` to iterate
until peer close (`Ok(None)`). Outgoing messages are bounded at 64 KiB;
incoming messages are bounded by `receive_limit` (default 64 KiB). For TLS, use
`WebSocket.connect_tls(name, address, path)` and
`WebSocket.accept_tls(address, path)`.

## Same-Port Upgrade on an HTTP / HTTPS Server

`WebSocket.accept` accepts a single loopback connection per call. To serve
multiple concurrent WebSockets alongside ordinary HTTP routes on the same port,
listen with `Http.listen`, `Https.listen`, `web.listen_stream`, or
`web.listen_stream_tls` and upgrade matching requests with
`web.upgrade_websocket` or `web.upgrade_stream_websocket`
([ADR 0392](https://github.com/ks250206/shiki-lang/blob/main/specification/0392-http-server-extensions.md)):

```shiki
import std.http
import std.web

async fn handle(item: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network } {
  if item.path == "/ws" && item.is_websocket_upgrade() {
    let ws = (await web.upgrade_stream_websocket(item))?
    while let Some(text) = (await WebSocket.recv_text(ws))? {
      (await WebSocket.send_text(ws, "echo:" + text))?
    }
    return await WebSocket.close(ws)
  }
  await web.respond_whole(item, http.text(200, "ok")?)
}
```

- The returned value is a standard `WebSocket` handle compatible with every
  `WebSocket.*` operation (`send`, `send_text`, `send_binary`, `recv`,
  `recv_text`, `recv_binary`, `messages`, `next`, `close`).
- To include extra response headers (such as `Sec-WebSocket-Protocol`), use
  `web.upgrade_websocket_with_headers` or
  `web.upgrade_stream_websocket_with_headers`. Reserved hop-by-hop headers and
  `Sec-WebSocket-Accept` remain controlled exclusively by the host.
- Same-port upgrades inherit the HTTP server's `listen`, `http_clients`, and
  `tls_listen` grants, enforce RFC 6455 §4.2.1 handshake validation, reject
  HTTP/2 requests cleanly (`"WebSocket upgrade requires HTTP/1.1"`), and share
  the WebSocket connection quota (`max(32, http_max_connections)`). On
  `Https.listen`, `WebSocket.connect_tls` negotiates HTTP/1.1 via ALPN and
  upgrades on the same TLS port as HTTP/2 clients.
