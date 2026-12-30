---
title: HTTP & Networking Reference
description: Pure HTTP helpers (std.http), persistent servers & clients (std.web), TCP/DNS/WebSocket (std.net), and flat async routing.
---

## Module Split

- **[`std.http`](../std/http/) (Pure)**: Request/Response construction, headers, status codes, JSON/HTML/redirect builders, query/cookie/form decoding, in-memory `CookieJar` & RFC 9110 `parse_http_date`, flat async routing (`try_route_async`, `try_route_params_async`, `matches`, `path_only`), and fallible middleware (`Middleware`, `try_wrap_async`, `pass`, `keep`).
- **[`std.web`](../std/web/) (Host Network)**: Persistent HTTP/1.1 & HTTP/2 servers and clients (`web.request`, `web.https`, `web.send`), [same-port WebSocket upgrade, `remote_addr`, and configurable limits/timeouts](../../guide/http-server/) ([ADR 0392](https://github.com/ks250206/shiki-lang/blob/main/specification/0392-http-server-extensions.md); note that `web.ServeOptions` struct literals omitting the new optional fields require a trailing `..`, while pure `http.Request` is unchanged), [streamed bodies](../../guide/http-streaming/) with server-sent events, plus the configurable HTTP client (`web.client`, `web.ClientOptions`, `web.fetch`, `web.client_request`, `web.client_https`) with opt-in redirects, gzip auto-decompression, cookie jar, and explicit HTTP proxy (Interpreter & Native Core `--pipeline core` + `--policy`).
- **[`std.net`](../std/net/) (Host Network)**: Policy-gated DNS resolution, TCP streams, TLS, and WebSocket connections (CLI interpreter + `--policy`).
- **[`std.url`](../std/url/) / [`std.mime`](../std/mime/) / [`std.ip`](../std/ip/) / [`std.cache`](../std/cache/) / [`std.session`](../std/session/)**: Supporting web primitives.

## Flat Async Router Pattern

```shiki
import std.http

async fn ping(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "pong")
}

async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async } {
  if let Some(res) = (await http.try_route_async(req, "GET", "/ping", ping))? {
    return Ok(res)
  }
  Ok(http.empty(404))
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let res = (await handle(http.request("GET", "/ping")))?
  println(res.status)
  Ok(())
}
```

```text title="Output"
200
```

## TCP servers

`Tcp.listen` opens a port and `Tcp.accept` returns one connection at a time. The `TcpStream` works like one from `Tcp.connect`. This server receives one message with its length in the first four bytes and returns the content in reverse order.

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

With port 0 the system chooses a free port. `net.tcp_local_port(l)` returns its number and `Tcp.local_address(l)` the whole address. Connect from another terminal and replace `PORT` with the printed number.

```sh
python3 -c 'import socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
s.sendall(bytes([0, 0, 0, 3, 1, 2, 3]))
print(list(s.recv(16)))' PORT
```

```text
[0, 0, 0, 3, 3, 2, 1]
```

`Tcp.read_exact(s, n)` waits until exactly `n` bytes have arrived, however the peer splits them. `n` is 0 to 16,777,216. If the peer disconnects early, the error tells how much arrived, for example `Err("unexpected end of stream: 3 of 8 bytes")`. After a disconnect, a timeout or a cancellation the partial data is lost and the stream is closed. For files and other inputs use `io.read_exact(r, n)` of `std.io`.

Listening needs a grant in `tcp_listen`, which is separate from `listen` for HTTP and `network` for outbound connections. Other addresses return `Err("permission denied: Tcp.listen")`. To accept clients from other computers, list their networks in `allow`. Clients outside them are disconnected and never reach the program.

```json
{
  "tcp_listen": [
    {"address": "0.0.0.0:31415", "allow": ["10.1.0.0/16"], "max_connections": 8}
  ]
}
```

- `Tcp.accept` waits for `timeout_ms`, 10 seconds by default, and returns `Err("timeout or cancellation")`. `Task.timeout` and `Task.select` can end it earlier. The listener stays open in each case and the next `Tcp.accept` can receive a client.
- A listener has at most `max_connections` open streams, 32 by default and 1024 at most. At the limit `Tcp.accept` returns `Err("TCP connection limit exceeded")` without waiting. A program has at most 16 listeners.
- `Tcp.close(l)` closes only the listener. Waiting accepts end with `Err("listener closed")` and accepted streams stay usable. Listeners and streams that are not closed explicitly close with their last reference.

The interpreter and `--target native --pipeline core` support TCP servers. Other targets fail to build with `SHK-B001`. The connection is not encrypted, so use it on trusted networks. [ADR 0377](https://github.com/ks250206/shiki-lang/blob/main/specification/0377-tcp-server-listen-accept.md) has the complete rules.

## HTTPS by hostname

The addresses of a public API change without notice. Grant its hostname in `https_hosts` and pass `https://` with that name as the address. `shiki run`, `--target native` and `--target wasip2` take the same grant.

```shiki title="status.shiki"
import std.http
import std.web

async fn main() effects { Async, Console, Network } {
  let reply = await web.request("https://example.com", http.get("/"))
  println(reply.map(fn(r: http.Response) { r.status }))
}
```

```json title="policy.json"
{"https_hosts": ["example.com"]}
```

```sh
shiki run status.shiki --policy policy.json
shiki policy check status.shiki --policy policy.json
```

- An entry is an exact ASCII hostname with an optional port. The port defaults to 443 and case does not matter. Wildcards, IP addresses, schemes and paths are refused with `SHK-I005`.
- One operation resolves the name, connects and verifies the certificate for that name. The program neither sees nor replaces the address.
- It works for `Http.get`, `Http.post`, `Http.request` and `Http.connect`, for the functions of `std.web` that take such an address or client, and for `web.fetch`. `Https.*`, `web.https`, `Tcp.connect_tls` and WebSocket keep an IP address and need `network` and `tls`.
- `web.fetch` checks each redirect again. Every hostname and port on the way needs its own entry. A redirect from HTTPS to HTTP is refused.
- Proxies, including those of environment variables, are not used.

On the interpreter and Native, a name that resolves to an internal address such as `127.0.0.1`, `10.0.0.5` or `169.254.169.254` is refused, so a granted name cannot lead into your network. For an internal server, also grant its exact address and port in `network`. If a private CA signed the certificate, add a `tls` entry with the same name and address and the certificate in `ca_der`.

```json
{
  "https_hosts": ["api.corp.example:8443"],
  "network": ["10.0.0.5:8443"]
}
```

On WASI 0.2 the host resolves the name and controls egress. [ADR 0472](https://github.com/ks250206/shiki-lang/blob/main/specification/0472-hostname-https-on-interpreter-and-native.md) has the complete rules.

## Configurable HTTP Client

`web.request`, `web.https`, and `web.send` remain single-round-trip low-level operations with no automatic redirects, decompression, cookies, or proxy handling. For higher-level client workflows, construct a `web.Client` with `web.ClientOptions` where each capability is independent and disabled by default ([ADR 0384](https://github.com/ks250206/shiki-lang/blob/main/specification/0384-http-client-extensions.md)):

```shiki
import std.bytes
import std.http
import std.web

async fn fetch_example() -> Result[String, String] effects { Async, Clock, Network } {
  let c = web.client(web.ClientOptions {
    max_redirects: 5,
    auto_decompress: true,
    max_response_bytes: 65536,
    use_cookies: true,
    proxy: None,
  })?
  let first = await web.fetch(c, "https://localhost:8443/login", http.post("/").with_text_body("u=a")?)?
  let second = await web.fetch(first.client, "https://localhost:8443/me", http.get("/"))?
  bytes.from_utf8(second.response.body)
}
```

| Capability | Option (default) | Behavior & Security Invariants |
| --- | --- | --- |
| Redirects | `max_redirects: Int` (`0`, range `0..=20`) | Follows `301`/`302` (`POST` -> `GET`, drops body), `303` (non-`GET`/`HEAD` -> `GET`, drops body), and `307`/`308` (preserves method and body). Re-checks every hop against `Policy` (`https_hosts`, or `network`/`tls`/`dns`), preserves the URL authority in `Host` for direct HTTP, strips `Authorization`, `Proxy-Authorization`, `Cookie`, and `Host` on cross-origin hops, rejects `https` -> `http` downgrades, and returns `Err` on loops or exceeding `max_redirects`. |
| Auto-decompression | `auto_decompress: Bool` (`false`), `max_response_bytes: Int` (`65536`, range `1..=524288`) | Sends `Accept-Encoding: gzip` when not set by caller and decodes `Content-Encoding: gzip` / `x-gzip`. Enforces `max_response_bytes` on the **decompressed** output so small compressed responses expanding past the cap fail cleanly without OOM. |
| Cookie Jar | `use_cookies: Bool` (`false`), pure `http.CookieJar` | Honors `Domain`, `Path`, `Secure`, `Max-Age`, and `Expires` (and returns updated state in `FetchResult.client`), refreshing the clock per hop on `fetch`/`client_request`/`client_https`. Without a public suffix list, `Domain` is restricted strictly to the issuing host; `__Host-` requires an explicit `Path=/`. Combined outgoing `Cookie` headers are capped at 8,192 bytes. Use `*_at(..., now_ms)` variants for deterministic single-timestamp tests without `Clock`. |
| HTTP Proxy | `proxy: Option[String]` (`None`) | Explicit `http://host:port` only; **never** reads `HTTP_PROXY` / `HTTPS_PROXY` environment variables. Authorizes **both** the proxy endpoint (`network`/`dns`) and every target destination hop (`dns` + `network`, rejecting bare numeric IPs) against `Policy`. Plaintext HTTP proxies reject `https://` targets rather than falling back to cleartext. |

All four capabilities produce identical outputs and errors on both the reference Interpreter and Native Core (`shiki build --target native --pipeline core`).

## WASI 0.2 HTTP handlers

[Build a handler](../../guide/build/#serve-an-http-handler-with-wasmtime) with `--target wasip2`. A public `handle(req: http.Request)` can also take `scheme: String, authority: String` after the request. Missing values become empty strings. Return `http.Response` or `Result[http.Response, String]`. An `Err` produces an empty 500. Header values must be UTF-8. The adapter buffers up to 16 MiB of input, subject to host memory limits. It writes the response byte array to the host stream as fast as the client takes it. An async handler can run several requests at once and limit them with `Task.timeout`. For this buffered signature, the host sets the time limits for receiving and sending the body.

For example, run an HTTP upstream on port 9000 and forward the method, path with query and body. This handler deliberately omits the original headers.

```shiki title="relay.shiki"
import std.http

pub async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Network } {
  let (status, headers, body) = await Http.request("127.0.0.1:9000", req.method, req.path, [], req.body)?
  Ok(http.Response { status: status, headers: [], body: body })
}
```

```json title="policy.json"
{"network":["127.0.0.1:9000"]}
```

```sh
shiki build relay.shiki --target wasip2 --policy policy.json -o relay.wasm
wasmtime serve -S common --addr 127.0.0.1:8080 relay.wasm
```

Outbound calls require `await` and both `Async` and `Network`. The component checks the destinations embedded by `build --policy` or `run --policy`. Rebuild to change them. Omitting the policy denies all destinations. A denial returns `Err("permission denied: Http.request")` or the corresponding operation name.

- `Http.get(address, path)` returns UTF-8 text. `Http.request(address, method, path, headers, body)` and `Http.post(address, path, headers, body)` return status, header pairs and bytes. These calls make a single request. Use a bare authority for plain HTTP or prefix it with `https://` for HTTPS. The HTTP-only grant `{"http":["api.example.org:80"]}` trusts the host resolver for that exact authority.
- `Tcp.exchange(address, text)` sends up to 64 KiB, closes the write side and reads until EOF. TCP and HTTP accept exact numeric `network` entries including the port. `Dns.resolve(name, port)` also requires a `dns` entry such as `"localhost"` and only returns addresses in `network`.
- `Udp.bind(address)`, `Udp.send_to(socket, peer, bytes)`, `Udp.recv_from(socket)` and `Udp.close(socket)` use a separate grant such as `{"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9001"]}]}`. Port zero selects a free local port. Only one binding can be active per instance. Datagrams from unlisted peers are discarded.

Socket imports extend the HTTP proxy world. For trusted output using sockets and DNS, enable them with `wasmtime serve -S common,inherit-network,allow-ip-name-lookup`. See [target support](../targets/) for command components.

### Outbound TCP and HTTPS

Commands and socket-enabled handlers can keep a `Tcp.connect("127.0.0.1:9000")` stream open across reads and writes. Grant the exact numeric IP and port in `network`. A write sends up to 64 KiB and keeps the send side open. Reads and chunk iterators share a cursor. `Tcp.close` closes all aliases and is safe to repeat. The default `max_connections` is 32 per instance. Guest listeners, socket TLS and WebSockets remain unavailable. Preview 1 reports `SHK-B001` for network calls.

Use this policy for a local TCP service and an upstream HTTP or HTTPS API.

```json
{
  "network": ["127.0.0.1:9000"],
  "http": ["api.example.org:80"],
  "https_hosts": ["api.example.org", "api.example.org:8443"],
  "stream_limit": 67108864,
  "idle_timeout_ms": 30000
}
```

Pass `https://api.example.org` and a separate path to `Http.get` or `Http.request`. Each `https_hosts` entry is an exact ASCII hostname with an optional port. Names ignore ASCII case and the default port is 443. Omit the scheme and path from the grant. IP literals and wildcards are rejected. Only this grant authorizes HTTPS. The host resolves DNS, controls egress and verifies TLS certificates. IP-pinned calls such as `web.https` and `web.https_stream` report `SHK-B001`.

`Http.connect` creates a virtual client. Each `web.send` issues a request through the host, with no guarantee of socket reuse. Release it with `Http.disconnect`. For cookies, gzip or redirects use `web.fetch`. Redirects default to zero. With `max_redirects` set to 1–20, each hop must be authorized and retain the scheme, hostname and effective port. HTTP proxies and HTTPS downgrades are rejected.

### Streamed bodies and server-sent events

For bodies larger than the 16 MiB buffered limit, use `web.request_stream` or `web.send_stream` and read chunks with `Io.read`. For an upload, call `web.start_upload`, write up to 64 KiB at a time, then call `web.finish_upload` for the response. Defer `web.abort_stream` to release an unfinished exchange. The default `stream_limit` is 64 MiB per direction (maximum 1 GiB). The idle timeout defaults to 30 seconds and the response head timeout to 10 seconds. Use `idle_timeout_ms` and `timeout_ms` to change them.

A streaming proxy exports `pub async fn handle(req: web.StreamIncoming) -> Result[Unit, String] effects { Async, Network }`. Read `req.body`, send the response head once with `web.respond_stream`, and finish the writer with `Io.close`. For SSE, use `web.event_source` and `web.next_event` to read complete events before EOF, or `web.respond_events` and `web.send_event` to publish them.
