# ADR 0337 — HTTP handlers and outbound sockets in WASI 0.2 components

Accepted for #549, following ADRs 0312, 0335 and 0336. The release milestone
is v0.8.0, together with the Phase 10 integration.

## Entry points

A program with `main` keeps the command ABI from ADR 0335. For an entry
module without `main`, `shiki build handler.shiki --target wasip2 -o handler.wasm`
accepts a public, non-generic `handle` using the existing `std.http` types.

```shiki
import std.http

pub fn handle(req: http.Request) -> http.Response {
  if req.path == "/echo" {
    return http.Response { status: 200, headers: [], body: req.body }
  }
  http.empty(404)
}
```

A second signature adds `scheme: String, authority: String` after the request.
Either can return `Result[http.Response, String]`. An async handler can await
outbound operations with `effects { Async, Network }`. A returned error or
invalid response before publication yields an empty 500. A trap requires host
recovery. If the body cannot be written after publication, for example because
the client left, the adapter drops it and returns. There is no second response.

The component exports only `wasi:http/incoming-handler@0.2.0` from the
`wasi:http/proxy@0.2.0` world. Use `wasmtime serve -S cli=n --addr 127.0.0.1:8080 handler.wasm`.
The host owns the listener, connection scheduling and TLS termination.
The guest needs no listen grant. The portable proxy subset requires a host
with Wasm GC, function references, exceptions and the imported WASI 0.2
interfaces. Using socket operations adds imports outside the proxy world.
For those handlers use a host with socket support, for example Wasmtime 51
with `-S cli,inherit-network,allow-ip-name-lookup`. Test the engine and
host grants before deploying on Spin or wasmCloud.

## Generation and resource ownership

The Stage 2 compiler checks the entry signature and effects, lowers reachable
functions and emits the GC wrapper with the program. Stage 0 drives that
same emitter with a snapshot containing the resolved import key, optional
package-local name, filename and text. A dependency imported as `mydep` can
declare `module lib`. Local files can omit their module declaration.

The host inspects the direct module's imports, links providers, assembles the
embedded network adapter with the locked `wat` library and validates the
component with `wit-component`. Unused imports and resources are removed.
Commands without networking keep the preassembled adapter. User builds run
offline without rustc, Cargo or wasm-tools. The Preview 1 target cannot
publish an unresolved network import. The `component` target keeps its
library ABI.

* The wire between Shiki and the adapter uses memory zero. Slots start at
  byte 128. Integers occupy eight bytes. Strings and lists use pointer and
  length pairs. Records concatenate slots. Header pairs have a 16-byte
  stride and four-byte alignment. Byte arrays validate each Int before
  packing. Text is checked for UTF-8. The scratch cursor returns to 128
  before console output. Zero signals failure, one signals denial and a
  larger return value points to a successful result.
* The adapter starts each call above the guest page recorded at byte 120.
  Its arena is reused by the next call. An operation that waits keeps its
  state in GC values between two calls, see
  [ADR 0367](0367-wasm-core-lowering-and-ownership.md). The handler receives the method, including extension methods,
  path with query, ordered header pairs and body bytes. Absent optional
  strings become empty strings. Header values must be UTF-8.
* Read the stream returned by `incoming-body.stream` in blocks of up to
  32 KiB, drop the stream, finish the body and drop the future trailers.
  Input is buffered up to 16 MiB, subject to the host's memory budget.
  The Shiki response body is an array. Set the response outparam before
  streaming. Write what `check-write` permits, wait for the stream when that
  is nothing, and flush at the end. Drop the output stream before finishing
  the body. A body that fails or is cancelled is dropped without finishing. Starting the consumer
  first also applies to `outgoing-handler.handle`, which takes ownership of
  the request before its body is written.
* Operations never block their thread. `wasi:io/poll.poll` waits for the
  subscriptions of all tasks and the next timer together (#649, ADR 0367).
  Each subscription is dropped before its parent. TCP writes UTF-8, shuts down the send side and reads until EOF.
  UDP supports one open socket per instance. A generation
  guards against using a closed handle after a new bind. Close drops both
  streams and the socket. Handler return also closes an outstanding bind.
  There are no TCP listeners inside the component, and no task outlives the
  entry point.

## Policy and operations

```json
{
  "network": ["127.0.0.1:9000"],
  "dns": ["localhost"],
  "http": ["api.example.org:80"],
  "udp": [{"bind": "127.0.0.1:0", "peers": ["127.0.0.1:9001"]}]
}
```

| Operation | Permission and result |
| --- | --- |
| `Http.get(address, path)` | Exact numeric `network` endpoint or HTTP-only `http` authority. Returns UTF-8 text. |
| `Http.request(address, method, path, headers, body)`, `Http.post(address, path, headers, body)` | Same permission. Plain HTTP, no automatic redirects. Returns status, header pairs and bytes. |
| `Tcp.exchange(address, text)` | Numeric `network` endpoint. Send up to 64 KiB. |
| `Dns.resolve(name, port)` | Exact `dns` name and a port in `network`. Return only resolved addresses present in `network`. |
| `Udp.bind`, `Udp.send_to`, `Udp.recv_from`, `Udp.close` | Exact bind and peer list under `udp`. Port zero requests an ephemeral bind. Discard datagrams from unlisted peers. |

Addresses match canonical numeric spellings including ports, with brackets
for IPv6. The optional HTTP-only grant names a host and explicit nonzero
port. Name resolution for an HTTP authority belongs to the HTTP host.
A name grant trusts its resolver. Use numeric grants when IP restrictions
are required. There are no wildcards.

A missing policy denies outbound access. Invalid policy files fail with
`SHK-I005`. Each operation checks the destination inside the guest before
calling the network host. A denied call returns `Err("permission denied: OP")`.
Propagating it out of a command reports `SHK-R011` and exits with status 1.
The static `Network` effect is still required.

Build and run use the same decoded snapshot for adapter generation and
host configuration. Network records are embedded as integer constants
after the Core cache lookup. Changing grants requires rebuilding a published
component. Commands continue to receive file roots, environment values,
random and clock grants at runtime.

HTTP handlers cannot use filesystem or environment operations, command
arguments, stdin or process exit. These fail at build time with `SHK-B001`.
File and environment grants in a shared policy do not enter the proxy.
Without a policy, handlers can use both clocks and random bytes. With a
policy, the component embeds each permission independently and enables
it only when the corresponding `clock` or `random` field is true.

A standalone host must enable HTTP or sockets separately. For example, use `wasmtime run -S http,inherit-network,allow-ip-name-lookup app.wasm`.
Host grants can further restrict access. Only give broad ambient network
access to trusted compiler output.

## Verification

[Interruption tests](../crates/shiki-cli/tests/wasip2_interruptible_net.rs)
cover concurrent operations, deadlines, `Task.select`, disconnects and single
responses in both worlds under a limit of 40 handles.
[Network integration tests](../crates/shiki-cli/tests/wasi_http_sockets.rs)
exercise real Wasmtime servers and commands with unavailable Rust tools,
including nested requests, binary bodies, more than 2,000 sequential
requests under memory and handle limits, loopback DNS/TCP/UDP and policy
changes. [Command regressions](../crates/shiki-cli/tests/wasip2.rs) cover
resolved package names and the exit-code boundary. Shiki checks the full
64-bit integer before narrowing. The adapter also maps out-of-range
unsigned codes to failure when using the numeric exit extension.

On Linux x86-64 with Wasmtime 51.0.0, the five network tests and seven
command tests passed using both frontends. The server test sets an 8 MiB
linear-memory limit, 64 resources and 64 component handles, with an instance
reuse limit of 4096. A socket relay also handled 32 requests while leaving
cleanup of each UDP binding to the adapter. The bootstrap passed 16 of 16
cases at each of four stages. Stage 2 and Stage 3 produced identical Core
text, Core JSON, program object, runtime object and executable.
