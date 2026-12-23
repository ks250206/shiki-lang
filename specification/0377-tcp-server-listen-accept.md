# ADR 0377 — TCP servers: listen, accept and exact reads

- **Status:** Accepted and implemented
  ([#686](https://github.com/ks250206/shiki-lang/issues/686), part of
  [#682](https://github.com/ks250206/shiki-lang/issues/682))
- **Date:** 2026-12-24
- **Extends:** [ADR 0326](0326-nonblocking-channels-fair-select-watch-and-broadcast.md),
  [ADR 0349](0349-host-provider-abi-v2.md)
- **Routes:** the interpreter and `--target native --pipeline core`

## Context

A Shiki program could connect to a TCP peer but not be one. Simulation codes
such as i-PI start a server, wait for clients and exchange messages whose
length is known before their content. This needs a listener, a port that the
system may choose, and a read that returns all of a message or an error.

Two constraints shaped the design:

* The Rust checker is part of the frozen Stage 0. It knows neither a
  `TcpListener` nor a `Tcp.close` that takes two types.
* A listening socket is reachable by others. The grant for an HTTP listener
  must not become one for arbitrary bytes.

## Decisions

### 1. Operations

All are asynchronous, need `Async` and `Network` and return a `Result` with a
`String` error.

| Operation | Success | Notes |
| --- | --- | --- |
| `Tcp.listen(address)` | `TcpListener` | `address` is a numeric `IP:port`. Port 0 lets the system choose |
| `Tcp.local_address(listener)` | `String` | The bound `IP:port`, with the chosen port. The name is that of `Udp.local_address` |
| `Tcp.accept(listener)` | `TcpStream` | The same type as from `Tcp.connect`, so every `Tcp` and `Io` operation on a stream applies |
| `Tcp.close(listener)` | `Unit` | The existing `Tcp.close` also takes a listener |
| `Tcp.read_exact(stream, count)` | `Array[Int]` | Exactly `count` bytes |

`std.net` wraps them as `tcp_listen`, `tcp_local_address`, `tcp_accept`,
`tcp_close_listener` and `tcp_read_exact`. `net.tcp_local_port(listener)`
returns the port as an `Int`. `std.io.read_exact(reader, count)` does the same
as `Tcp.read_exact` for any `Reader`.

`TcpListener` is a handle: copies refer to one socket, and it is `Send` and
`Sync`. It has no equality. A program that declares a `TcpListener` of its own
keeps that name, and the operations still work.

### 2. Grants

A new policy key names the addresses. Without it every bind fails.

```json
{
  "tcp_listen": [
    { "address": "127.0.0.1:0" },
    { "address": "0.0.0.0:31415", "allow": ["10.1.0.0/16"], "max_connections": 8 }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `address` | The exact address that `Tcp.listen` may bind. Port 0 is a grant for a port of the system's choice only. It permits no port that the program names |
| `allow` | Networks (CIDR) whose clients are accepted. Without it, only a loopback address can be bound and only loopback clients are accepted |
| `max_connections` | Accepted streams that may be open at once, 1 to 1024, 32 by default |

* An address without a grant, and an address other than loopback without
  `allow`, fail with `permission denied: Tcp.listen` before a socket exists.
  These are the rules of `listen` and `http_clients`.
* The key is separate from `listen`, `http_clients` and `network`. None of
  them implies another. A server that also connects to itself needs both
  `tcp_listen` and `network`.
* A client outside `allow` is disconnected. `Tcp.accept` goes on waiting and
  the program does not see it.
* An unknown field, an empty `allow`, a CIDR with host bits, a repeated
  address and a limit out of range make the policy invalid. The program does
  not start.

### 3. Waiting and closing

* `Tcp.accept` waits for `timeout_ms`, 10 seconds by default, and then returns
  `timeout or cancellation`. `Task.timeout`, `Task.select` and the end of a
  task group interrupt it at once. In each case the listener stays open and
  the next `Tcp.accept` receives the next client. A client that is already in
  the queue of the system is not lost.
* Several tasks may accept on one listener. They take turns.
* `Tcp.close` on a listener ends its waiting accepts with `listener closed`.
  The address is free when it returns. Accepted streams stay open. A second
  close succeeds, and other operations report `listener closed`.
* The last reference closes a listener or a stream, including on an early
  return, a failed task or a cancellation. An accept that
  is cancelled after a client arrived closes that client.
* The two routes differ in when that is, as for every other handle. Native
  Core releases a reference after its last use, the interpreter at the end of
  its scope. A program that needs a socket open for longer closes it
  explicitly at that point, for example with `defer`.

### 4. Limits

| Limit | Value | Error |
| --- | --- | --- |
| Open listeners of a program | 16 | `TCP listener limit exceeded` |
| Open accepted streams of a listener | `max_connections` | `TCP connection limit exceeded` |

Both errors are immediate, like `WebSocket connection limit exceeded`. An
accept in progress counts as one stream. A place becomes free when the stream
closes or loses its last reference. `Tcp.close` frees it before it returns, also
while another task still reads or writes the stream. Clients beyond the limit wait in the queue
of the system, so a server that waits for a stream to end before it accepts
again loses none of them.

### 5. Exact reads

| Case | Result of `Tcp.read_exact` |
| --- | --- |
| `count` is 0 | `Ok([])` without a read, also on a closed stream or while another task reads |
| `count` is negative or above 16,777,216 | `expected a byte count of 0..16777216`. The stream stays open |
| The peer ends after `n` bytes | `unexpected end of stream: n of count bytes` |
| `timeout_ms` passes, or the task is cancelled | `timeout or cancellation`, or the result of the combinator |

* Bytes of an incomplete read are lost and the position in the protocol is
  unknown. Every failure other than an invalid count therefore closes the
  stream, as for `Tcp.recv`.
* `count` often comes from the peer. Memory grows with the bytes that arrive,
  not with the count.
* `receive_limit` bounds a single read, not a message. An exact read asks the
  system for at most that many bytes at a time, and its `count` may exceed it.
* Bytes that `Io.read_until` and `Io.read_line` read ahead come first.
* `std.io.read_exact` has the same range and the same message for an early
  end. It is written in Shiki on `Io.read`, so it cannot close a reader when
  its task is cancelled.

### 6. Implementation

* The interpreter adds the signatures to a program that uses them, before the
  frozen checker runs, as ADR 0326 does for `Watch`. `Tcp.close` is checked
  once with a declaration that takes any type. Its calls on a listener then
  get a name of their own. This is the last step before the check, after the
  declarations of ADR 0326 and every other rewrite of the loader. No file of the seed changes. Stage 2 has the
  operations in its own tables.
* [peers.rs](../crates/shiki-interpreter/src/host/network/peers.rs) holds the
  grants and limits for both routes.
* The provider has `shiki_host_v2_tcp_listen`, `_tcp_accept`, `_tcp_address`,
  `_tcp_unlisten` and `_tcp_read_exact`. `TcpListener` is the last network
  handle and has the letter `L` in the operand table. A program that never
  calls `Tcp.listen` links the check of the policy key but not the operations.
* `Tcp.accept` and `Tcp.read_exact` suspend their task and release its worker.

## Targets

| Target | Behavior |
| --- | --- |
| Interpreter, native with `--pipeline core` | Supported |
| Native with `--pipeline legacy`, `js`, `wasm`, `wasip1`, `wasip2`, `wasm-gc`, browser | The build fails with `SHK-B001` |

## Not included

UNIX domain sockets, TLS on accepted streams and the i-PI protocol itself.

## Verification

* `crates/shiki-cli/tests/selfhost_net.rs` compares four programs on both
  routes: length-prefixed messages in both directions with fragmented writes,
  every refusal and limit above with 600 cancelled servers, exact reads beside
  other tasks with a `receive_limit` of 4, and a port chosen by the system that
  an outside client uses. It repeats all but the last with
  several workers and, where the C compiler has them, the sanitizers, and
  checks that no handle or operation is left.
* `crates/shiki-cli/tests/tcp_server.rs` covers the checker, invalid grants,
  `allow`, the other targets and 200 abandoned servers with 64 open files.
* `crates/shiki-host-providers/tests/host.rs` drives the entry points as the C
  adapter does.
* The Stage 2 build with these operations has 3,396 Core instances of the
  8,192 that the compiler permits.
