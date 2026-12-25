# ADR 0349 — Native Host Provider ABI v2 and resource ownership

Accepted for Phase 13.0b ([#599](https://github.com/ks250206/shiki-lang/issues/599),
[#582](https://github.com/ks250206/shiki-lang/issues/582)), 2026-12-21.

## Boundary

Use direct native C calls for stateful host operations. The
[C99 header](../crates/shiki-providers/include/shiki_host_v2.h) and
[Rust types](../crates/shiki-providers/include/shiki_host_v2.rs) define the
boundary. Only the [test provider](../crates/shiki-providers/tests/host_v2/provider.rs)
implements it here. Symbols containing `_test_` are fixture operations.
The CLI gains no host services or distribution dependency in this phase.
[Phase 13.1](#phase-131-native-host-operations) applies the same ownership
rules inside the runtime.

* Native Runtime ABI v3 and [Slot v3](0333-native-slots-hybrid-ssa.md)
  stay private to the existing compiler/runtime pair. Only the runtime
  adapter converts Shiki values, owns wrapper references and maps errors
  to the original operation and span. Never pass Header, Slot, Frame,
  Context, their addresses or offsets, or a Rust object layout to a provider.
* [Computational ABI v1](0313-prebuilt-stdlib-provider-archives.md), including
  packet dispatch, buffer free and the WASI reactor, remains independent.
  The compiler bootstrap profile's `host_abi` identifies a separate bridge.
* Use `shiki_host_v2_*` and the platform C calling convention. Before first
  use call `shiki_host_v2_check_abi(SHIKI_HOST_V2_ABI_VERSION)`. Only exact
  equality with `shiki_host_v2_abi_version()` (2) succeeds. On mismatch
  diagnose expected and actual versions and stop before creation. Missing
  symbols fail at link time. Add operations under new names. Incompatible
  changes require a new prefix and version.

Use `uint32_t` for version, status and flags, `uint64_t` for handles, tickets,
byte lengths and capacities, and `uint8_t` for bytes. Use native pointers,
natural C alignment and Rust `#[repr(C)]` for descriptors. No packed data,
platform-sized integers, enum discriminants or exceptions cross the boundary.
The following status names have the prefix `SHIKI_HOST_V2_`.

| Value | Name | Meaning |
| --- | --- | --- |
| 0 | OK | Operation committed |
| 1 | VERSION | ABI mismatch |
| 2 | ARGUMENT | Invalid descriptor, range, null required pointer or unknown ticket |
| 3 | INVALID | Zero, wrong kind, unallocated, released or stale handle |
| 4 | CLOSED | Operation attempted after close |
| 5 | BUSY | No capacity or an exclusive operation is pending |
| 6 | FINISHED | Completion or cancellation already won for this ticket |
| 7 | DENIED | Policy rejected the operation |
| 8 | FAILED | Initialization, OS or provider failure |
| 9 | OFFERED | A send at capacity 0 waits as for BUSY, but the provider owns the message ([ADR 0352](0352-native-task-executor.md)). Only a channel from `shiki_host_v2_rendezvous_channel_new` gives it |

The caller supplies fresh, writable, aligned, disjoint out storage and valid
regions for the stated lengths. A null required out returns ARGUMENT.
Initialize each valid out to zero or empty before fallible work and publish
only on success. On read failure the byte destination stays untouched and
the written length is zero. A moved buffer is an in/out parameter with
separate rules below. Validate lengths against the addressable range and
operation limits before access. Arbitrary bad pointers are outside the
contract. Contain recoverable failures within the provider. Neither side
may unwind through C. Process aborts including allocator aborts cannot
return a status.

## Resource state and ownership

A handle is an opaque process-local token valid only in its issuing
provider instance. It cannot be serialized for reuse, interpreted as a
pointer or OS descriptor, or used as proof of permission. Resolve every
operation through a synchronized table. Check occupancy, kind and generation
before touching the resource. The single-kind fixture uses a nonzero 32-bit
generation and a one-based 32-bit index. The encoding is private. Reuse
advances the generation, retiring exhausted entries permanently. Multiple
kinds must share a namespace or encode a checked kind to prevent collisions.

The following rules apply to **every row** in the resource table.

| Transition | Owner and required action |
| --- | --- |
| Create → open | Provider owns partial state and rolls back all allocations, registrations and OS resources in reverse order on failure. Transfer one release obligation only after success. On wrapper construction failure the adapter immediately releases it. |
| Borrow, move, share | A borrow ends before its protecting owner can be destroyed. Move transfers that obligation and clears the source. Copying the integer grants no ownership. Permitted aliases retain one runtime wrapper, sharing close state and a single finalizer. A cloned independent endpoint needs its own handle. |
| Open → closed | Explicit close rejects new work, cancels pending work and closes the underlying resource once safe. Repeat close on this generation returns OK. Other operations return CLOSED. A close error still leaves the resource closed. |
| Open or closed → released | Final owner calls release exactly once on return, failure, unwind, cancellation or abandoned continuation. Implicitly close if needed, invalidate the entry and defer physical destruction until outstanding users drain. All subsequent calls including close and release return INVALID, even after reuse. |
| Cross-thread use | Default is thread-confined. Send permits synchronized ownership transfer. Concurrent aliases require explicit sharing permission. Route destruction of confined objects back to their owning thread. No runtime borrow crosses a suspension or thread boundary. |

The trusted runtime loads and validates `--policy` for each invocation. It
checks the operation and supplies only authorized capabilities and limits.
The provider binds those grants to the resource and enforces them at the
actual OS action, including deferred work, redirects and child creation.
A missing required grant fails closed before side effects. Moving or
sharing cannot widen grants. Cleanup never requires new permission.

| Resource and creation | Borrow, move and sharing | Close, pending work and final cleanup | Policy at use |
| --- | --- | --- | --- |
| Fixture byte cell, test_create | Send, shared serialized calls. Read borrows destination, submit moves one buffer. | Close discards pending data. Release drops the cell. | No OS authority |
| #583 reader, writer, file or temporary directory, open/create | Single cursor or owner, serialized aliases for streams. Move only when idle and Send. | End reads/writes, drain I/O before closing the descriptor. Remove owned temporary paths. Never close process-owned standard descriptors. | Root, resolved path, mode, byte limits |
| #583 child and pipe endpoints, spawn | Move child ownership, separate stream handles. Send when idle. | Close pipes, cancel as allowed, reap each owned child once even on partial spawn failure. | Executable, arguments, environment, working directory, time limits |
| #589 task, timer, executor, spawn/register | Single join owner, Send only with transferable captures. Shared scheduling uses synchronized references. | Stop admission, cancel, unregister timers, drain workers and drop pending frames once. | Inherit invocation grants and worker limits |
| #589 channel, watch, broadcast, lock, semaphore, atomic, create/subscribe | Synchronized shared state, independent endpoints. Send requires transferable payloads. Guards and affine messages have one owner. | Wake waiters, return permits and destroy undelivered payloads once. Last endpoint releases shared storage. | Inherit grants, enforce queue and memory limits |
| #590 socket, listener, HTTP client, exchange or stream, bind/connect/accept | Send idle streams, serialize I/O. Share synchronized pools/listeners. One owner per exchange. | Stop accepts, cancel requests, drain retained buffers, close transports after dependent operations finish. | Address, port, protocol, DNS, redirects and quotas |
| #590 database, connection, transaction, statement or cursor, open/prepare | Share synchronized pools only. Pin dependent handles to their parent and owning executor. | Stop new queries, cancel/drain, finalize statements, roll back uncommitted work before connection destruction. | File roots or network grants, access mode, time and result limits |

Stateless operations such as reading a clock or environment variable still
check their grants. They need no persistent handle.

## Buffers and races

* A synchronous caller owns and frees both input and output storage. The
  provider borrows only for the call, with exclusive access to writable
  bytes. Copy into separate owned storage before suspending if necessary.
* For async submission supply an exclusively owned nonempty allocation,
  length and matching `release(data, len)` callback. Never submit a view
  into a runtime value. On failure the descriptor stays unchanged and the
  caller frees or retries. On success the provider clears it to
  `(NULL, 0, NULL)` and owns the allocation. The originating allocator's
  callback must remain callable from any thread until it returns. Invoke
  it exactly once outside provider locks after the last access, including
  on cancellation, error, close and implicit release.
* Identify each submission by (handle, nonzero ticket). Never reuse a
  ticket within a generation. Serialize completion, cancel, close and
  release. One winner detaches the pending operation and owns cleanup.
  Only successful completion publishes data. A late completion or cancel
  sees FINISHED, CLOSED or INVALID and cannot affect the next operation.
  Logical cancellation does not prove that OS I/O has stopped. Keep private
  references to storage and parents until the last kernel or worker access
  ends. Teardown may return while another winner finishes its callback.

## Phase 13.1 native host operations

[#583](https://github.com/ks250206/shiki-lang/issues/583), 2026-12-22.
Files, streams, processes, signals, environment and host facts need only
C99 and POSIX, so `shiki-rt` implements them and gains no dependency. It
applies the ownership rules above with its own table. The exported ABI, the
Runtime and Slot ABI versions and `shiki_host_v2.h` stay unchanged. The
packaged archive remains part of #590, for resources that need external
libraries.

* `Header` no longer holds a reader pointer. A FileReader, FileWriter,
  FileLines, CsvRecords, ByteBuffer or standard stream value is a wrapper
  around one u64: a 32-bit generation and a one-based index. Every operation
  checks occupancy, generation and kind before it touches the resource.
* One table serves all kinds. Copies of a value share the wrapper, cursor and
  closed state. The last release closes the descriptor and retires the
  generation. Close is idempotent, and later operations report
  `stream closed`. A failed read or write also closes the stream.
* Tasks perform host operations on several threads (#589). A program that uses
  tasks guards the table, streams and temporary entries with one lock, which
  it never holds while it waits for input, a process or a signal
  ([ADR 0352](0352-native-task-executor.md)). Other programs and the parallel
  collection kernels, which perform no host operation, need no lock.
* A writer flushes on `Io.flush`, on close and on the last release. A failed
  implicit flush is not reported, as in the interpreter. Standard descriptors
  are never closed.
* The run owns temporary entries and removes them after `defer` and `errdefer`
  on success, `Err`, trap and `Cli.exit`. `Fs.remove_temp` ends that
  ownership early.
* The runtime serves the three pipes of a child together. On `timeout_ms`, the
  output limit or an I/O error it kills the child, and it reaps the child on
  every path. Processes started by the child are not tracked, as in the
  interpreter. Descriptors other than the standard ones close on exec, and
  the child gets all three even if the program was started without them.
* `Signal.listen` and `Signal.next` install handlers for the granted signals
  only. A handler records one pending signal of each kind. A second one of the
  same kind restores the default action and is sent again, so repeated signals
  always end the program.

The type checker keeps handles opaque: equality, ordering, `to_string`,
codecs and collection keys are type errors, and `Reader` and `Writer` bounds
select the stream operations. A generic stream function needs only `Async`.
The caller that supplies a concrete handle declares its effect.
Core rows are exact here: lowering finds every function that reaches a stream
operation and adds the operations to its row.

### Policy

`host_policy.c` parses the document once, before `main`. Each key is one row
of a table naming its reader, so a new grant adds a row without changing the
others. The native runtime accepts `files`, `read_root`, `create_root`,
`modify_root`, `file_limit`, `clock`, `random`, `environment`, `system`,
`signals`, `processes`, `spawns`, `starts`, `timeout_ms`, `receive_limit` and
`c_functions`. The grants of the last belong to
[ADR 0350](0350-user-extern-c-ffi.md), those of `starts` to
[ADR 0376](0376-process-long-running-and-scoped-policy.md).
Unknown or duplicate keys and invalid values exit with status 2. Unlike the
interpreter, the parser also rejects `null` for an optional field and a JSON
array as the document.

Every operation checks its grant immediately before the OS call. The build
never reads a policy and generated code never omits a check. Paths resolve
component by component from the root descriptor without following symbolic
links. Creation and replacement use exclusive creation and rename. A path
that ends in `/.` names an entry of an existing directory, so creating,
replacing, moving or removing it is an error. A process
grant matches the complete argument list, and `spawns` also matches the
environment, directory and use of standard input.

### Linking

Programs without `Process` or `Signal` compile the runtime without
`SHIKI_HOST_PROCESS`, so their executables import no `fork`, `execve`,
`waitpid` or `sigaction`. No host operation links a provider archive.
Container formats, seeded random numbers and digests use the `science`
domain of [Computational ABI v1](0313-prebuilt-stdlib-provider-archives.md).
The [integration suite](../crates/shiki-cli/tests/selfhost/host_ops.rs)
inspects the symbols of both kinds of executables and compares output,
diagnostics, remaining files and resource counts with the interpreter.

### Limits

* On Windows only file reading, clocks, arguments and Console operations are
  available. Other host operations report SHK-B001 instead of weaker checks.
* `Cli.stdin`, `Cli.read_frame`, `cli.parse`, `Fs.lines` with an encoding and
  the open effect row of `std.sys.with_temp_dir` remain SHK-B001.
  `Process.exit` is not part of the language, use `Cli.exit`.
* `cpu_count` counts usable CPUs and ignores cgroup quotas. An unknown color
  has no spelling suggestion.
* A stream that two tasks use at the same time serves them one after the
  other. The interpreter may report `stream busy` instead.
* `Cli.stderr` and `Io.stderr` also work with `--format=json`. The interpreter
  rejects them there to keep its diagnostics separate.
* TcpStream, network and database resources are in
  [Phase 13.4](#phase-134-network-and-database-operations).

## Phase 13.4 network and database operations

[#590](https://github.com/ks250206/shiki-lang/issues/590), Tier 1 on 2026-12-22
and Tier 2 on 2026-12-23. All network, database and device operations run in
`crates/shiki-host-providers`, so these modules compile with
`--target native --pipeline core`:

| Tier | Operations | Standard modules |
| --- | --- | --- |
| 1 | `Tcp`, `Udp`, `Dns`, `Http`, `Https`, `WebSocket`, `Sql`, `Db` | `std.net`, `std.http`, `std.web`, `std.sql`, `std.db`, and over `Tcp`: `std.mqtt`, `std.modbus`, `std.opcua`, `std.scpi` |
| 2 | `Http2`, `Http3`, `EventStore`, `Smtp`, `Serial`, `Rpc`, `WebRtc`, `Ai` | `std.email`, `std.eventstore`, `std.ai`, and `std.modbus` and `std.scpi` over `Serial` |

The archive is the one that already holds the task executor. The
[C99 header](../crates/shiki-host-providers/include/shiki_host_net.h) adds
`shiki_host_v2_*` names only. ABI versions, existing symbols and
`sizeof(Header)` (80 bytes) stay as they are, and `shiki-rt` stays C99 without
a dependency.

### One operation

Each operation has an entry point of its own that starts it:

```c
uint32_t begin(uint64_t task, const uint32_t *cancel,
               const ShikiHostV2Arg *args, uint64_t count, ShikiHostV2Op **out);
```

* Arguments are **synchronous borrows** that end when `begin` returns. An
  operation that continues later copies what it needs before that. It never
  holds a view into a Shiki value, so no buffer crosses a suspension.
* The operation belongs to the calling task. The adapter calls `op_wait`,
  reads `op_reply` and calls `op_drop` once. `op_wait` registers the task and
  returns BUSY, and the task suspends as for a channel (ADR 0352). Only the
  thread that runs the task polls the operation. Outside a coroutine, and in
  `defer`, the thread waits and the executor starts a replacement.
* `op_drop` on a pending operation **is** its cancellation. The socket call,
  its registration and its buffers are gone when it returns. No late
  completion exists, so the ticket protocol above is not needed here.
  `Task.timeout`, a lost `select` and a cancelled parent all take this path.
* The runtime drops the pending operation at the moment a cancellation takes
  effect, before `defer` and `errdefer` run. A cleanup starts its own
  operations: only the `await` that suspended continues the pending one.
* The event of a parked operation exists only while its task can suspend. The
  scheduler interrupts a waiting thread while it holds its lock, so that waker
  only unparks the thread and never takes the lock again.
* A reply stays in provider memory until `op_drop`. The adapter copies it once
  into Shiki values. A result handle becomes the caller's in `op_reply` only.
  Dropping an unread reply releases it.
* Every entry point runs inside `catch_unwind`. A panic becomes a status code
  and the text of an `Err`, and never unwinds through C.
* A missing output, or an argument array that is null, misaligned or longer
  than `isize::MAX` bytes, returns ARGUMENT and starts nothing. The same
  defect in the `items` or `cells` of an argument, or in a text, fails the
  operation. `op_reply` checks its outputs before it gives up the handle.

A program that links these operations ignores `SIGPIPE` from its start, as the
interpreter does. hyper writes with `writev`, which cannot suppress the signal,
so a client that left before its reply would otherwise end the server. The
write fails with `EPIPE` and closes that connection only. Child processes start
with the default action.

A handle value is an opaque record whose `fields[0].word` holds the
generational `u64`. `memory.c` recognizes its private descriptor and calls
`resource_release` with the last reference. Copies of a handle share one state,
as in the interpreter. Stale, closed and unknown handles report an error and
reach no other resource.

### Features

| Feature | Operations | Crates | Policy keys | Handles and their owner |
| --- | --- | --- | --- | --- |
| `tasks` | Tasks, channels, locks (ADR 0352) | none | `timeout_ms` | Task, group, channel: the executor |
| `net` | `Tcp`, `Udp`, `Dns`, `Io` on a `TcpStream` | tokio, socket2, ipnet, serde_json, rustls-pki-types | `network`, `dns`, `udp`, `tcp_listen` (ADR 0377), `timeout_ms` | `TcpStream`, `TcpChunks`, `UdpSocket`, `TcpListener`: the last reference closes the socket |
| `http` | `Http` | `net`, hyper, hyper-util, http-body-util | `network`, `listen`, `http_clients`, `body_limit`, `receive_limit` | `HttpClient`: one connection. `HttpServer`: listener, connections and queue. `HttpExchange`: one reply, 500 if it is dropped unanswered |
| `tls` | `Tcp.connect_tls` | `net`, tokio-rustls (aws-lc), webpki-roots | `tls`, `tls_listen` | as `net` |
| `https` | `Https`, HTTP/2 by ALPN | `http`, `tls` | those of `http` and `tls` | as `http` |
| `websocket` | `WebSocket` | `net`, tokio-tungstenite, futures-util | `network`, `listen`, with `_tls` also `tls` and `tls_listen` | `WebSocket`, `WebSocketMessages`: the last reference closes the connection |
| `sql` | `Sql` | rusqlite with bundled SQLite | `sqlite`, `database` | none, one connection for each call |
| `db` | `Db` | `sql`, `tls`, sha2, base64, hex, jiff, zeroize, getrandom | `databases` | `DbTransaction`: the last reference rolls back |
| `http2` | `Http2` | `https` | those of `https` | as `http` |
| `http3` | `Http3` | `http`, `tls`, quinn, h3, h3-quinn | `http3`, `network`, `tls`, `body_limit`, `receive_limit` | none, one connection for each call |
| `eventstore` | `EventStore` | `sql` | `event_store` | none, one connection for each call |
| `smtp` | `Smtp` | `tls`, base64, zeroize | `smtp`, `network` | none |
| `serial` | `Serial` | serial2 | `serial_ports`, `timeout_ms`, `receive_limit` | `SerialPort`: the last reference closes the device |
| `rpc` | `Rpc` | `http` | `network`, `body_limit`, `receive_limit` | none |
| `webrtc` | `WebRtc` | `net`, str0m (aws-lc) | `webrtc` | none, both peers live for one call |
| `ai` | `Ai` | `http`, `tls`, base64, zeroize | `ai`, `ai_embed`, `ai_rerank`, `ai_stream`, `ai_tools`, each with `network`; `tls` for generation over TLS | `AiStream`: the last reference closes the connection |

The archive needs `-ldl -lpthread -lm` on Linux, libSystem on macOS and the
libraries of ADR 0313 on Windows. SQLite, aws-lc and the trust roots are part of
the archive. No feature needs an OpenSSL or SQLite of the system. `tls` names
aws-lc-rs only for its feature `prebuilt-nasm`, which rustls enables too, so
that a build of this crate on Windows never depends on NASM.

### Policy and limits

The provider compiles the interpreter's own policy, address, TLS, datagram and
SQLite guard sources (`crates/shiki-interpreter/src/host/`), so grants, checks
and messages have one definition. `host_policy.c` rejects unknown keys, then
hands the whole document to the loaders of the policies that the program uses.
An invalid policy ends the program with status 2 before `main`. Without
`--policy` every operation of this section is denied.

* A check runs in `begin`, before a socket, a lookup or a database file is
  opened. A peer is an exact `IP:port` in `network`. Private and loopback
  addresses have no exception: they too are reached only by an exact grant.
  `Dns.resolve` returns granted addresses only and a name is never
  connected to, which closes DNS rebinding. HTTP clients do not follow
  redirects.
* `listen`, `tls_listen` and `udp` bind exact addresses. `http_clients` limits
  the peers of a listener by network. The certificate name in `tls` is checked
  for every TLS connection.
* `Sql.transaction` and `Db` accept registered statement names only. SQLite
  runs with an authorizer, a progress handler that observes the deadline and
  the cancel flag, and the result limits of the interpreter.
* `Http3` needs its address in `http3` and `network` and its name in `tls`.
  `Smtp` needs the server in `smtp` and its address in `network`, with
  credentials named by environment variables that never appear in an error.
  `EventStore` opens only the file of `event_store`, `Serial` only the paths of
  `serial_ports`, `WebRtc` only a listed pair of loopback addresses.
* Each kind of `Ai` call has its own grant with an address and a model.
  Embeddings, rankings, streams and tools are loopback services. A tool runs
  only if `ai_tools` lists it.
* `timeout_ms` bounds each I/O operation and is 10 seconds by default. A
  failed or late read closes its stream. A server holds at most 32 connections
  and bounds the header, the body and the queue as the interpreter does.

### Linking and size

The CLI selects the archive when a program performs one of the operations. It
generates a table with one row for each operation **the program uses** and
compiles `host_net.c` against it. No table names all entry points, so
`--gc-sections`, `-dead_strip` and `/OPT:REF` drop every other protocol with
its libraries. HTTP reaches TLS only through the entry points of `https`.

Linux x86-64, gcc 15.2, GNU ld, one executable for each program:

| Program | Size | Stripped | `gzip -9` | `shiki_host_v2_*` | hyper | TLS | SQLite |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Hello World | 460,448 | 452,664 | 148,372 | 0 | 0 | 0 | 0 |
| `par_map` over integers | 490,048 | 481,408 | 159,111 | 0 | 0 | 0 | 0 |
| HTTP only | 6,791,032 | 2,078,992 | 876,441 | 40 | 401 | 0 | 0 |
| HTTP and SQLite (TechEmpower) | 9,337,064 | 4,474,376 | 2,063,463 | 43 | 401 | 0 | 302 |

The last four columns count symbols of `nm`. TLS stands for the client and
server code of rustls, webpki and the `EVP` and `AES` functions of aws-lc.
Hello World has the size that it had before #590. The two HTTP programs keep 16
symbols of aws-lc: the CPU detection and the cleanup that its object runs as
constructor and destructor. `selfhost_net.rs` checks the symbols and an upper
bound of each size.

macOS arm64 after Tier 2, Apple clang and `-dead_strip`, one operation for each
protocol (2026-12-23):

| Program | Size | Stripped | `gzip -9` | Protocol entry points | Libraries |
| --- | ---: | ---: | ---: | --- | --- |
| Hello World | 303,224 | 300,008 | 120,077 | none | none |
| `par_map` over integers | 321,016 | 317,080 | 129,869 | none | none |
| `Tcp` | 2,237,864 | 1,857,512 | 835,051 | `tcp_*` | tokio |
| HTTP only | 3,098,200 | 2,476,296 | 1,073,380 | `http_*` | hyper |
| HTTP and SQLite (TechEmpower) | 5,288,776 | 4,523,720 | 2,089,808 | `http_*`, `sql_*` | hyper, SQLite |
| `Http2.connect` | 6,266,104 | 4,983,096 | 2,275,250 | `http2_*` | hyper, rustls, aws-lc |
| `Http3.request` | 6,231,832 | 5,043,336 | 2,336,758 | `http3_*` | quinn, h3, rustls, aws-lc |
| `EventStore.append` | 3,726,232 | 3,378,912 | 1,648,492 | `event_*` | SQLite |
| `Smtp.send` | 4,838,184 | 4,015,864 | 1,906,594 | `smtp_*` | rustls, aws-lc |
| `Serial.open` | 1,741,384 | 1,513,560 | 692,001 | `serial_*` | serial2 |
| `Rpc.call_int` | 3,082,152 | 2,443,608 | 1,061,008 | `rpc_*` | hyper |
| `WebRtc.loopback` | 6,924,824 | 5,673,048 | 2,599,506 | `webrtc_*` | str0m, aws-lc |
| `Ai.generate` | 5,696,568 | 4,603,752 | 2,137,936 | `ai_*` | hyper, rustls, aws-lc |
| `Ai.embed` | 3,122,248 | 2,461,080 | 1,071,755 | `ai_*` | hyper |

Each program holds the entry points of its own protocol and those of the
executor. Against Tier 1, built with the same tools:

| Program | Tier 1 | Tier 2 | Difference | New entry points |
| --- | ---: | ---: | ---: | --- |
| Hello World | 303,224 | 303,224 | 0 | none |
| `par_map` over integers | 321,016 | 321,016 | 0 | none |
| `Tcp` | 2,222,216 | 2,237,864 | +15,648 | none |
| HTTP only | 3,064,584 | 3,098,200 | +33,616 | none |
| HTTP and SQLite | 5,250,680 | 5,288,776 | +38,096 | none |

The last three link no code of Tier 2 but grow by up to 1.1 %. rustc cuts the
larger provider crate into other codegen units, so the same functions of hyper
and tokio are inlined and split in other places, and macOS rounds each segment
to 16 KiB. One codegen unit for the crate makes HTTP only 1 MB larger, 64 or 256
also make it larger, so the default stays. `host_net.c` compiles the lists and
tuples of Tier 2 only for a program that uses them.

### Copies

Per request of the TechEmpower server, from `SHIKI_NATIVE_COUNTS=full` of a
build with `SHIKI_NATIVE_INSTRUMENT=1` (300 requests less 100, one connection):

| Path | Response body | Bytes copied | Allocations |
| --- | ---: | ---: | ---: |
| `/plaintext` | 13 B | 201 B | 39 |
| `/json` | 27 B | 324 B | 75 |
| `/db` | 31 B | 350 B | 79 |
| `/fortunes` | 1,226 B | 6,820 B | 369 |

`copy_bytes` holds the copies of the program and of the adapter: request line
and headers, database cells and the string work of the handler. The copy that
`begin` makes of the response, the buffers of hyper and SQLite and the socket
calls of the kernel are outside this count. Text and byte arrays are lent to
`begin` without a copy by the adapter; an `Array[Int]` that is not dense is
packed first.

### Measured server

[techempower.shiki](../crates/shiki-cli/tests/fixtures/native_net/techempower.shiki)
is one 9.3 MB executable (4.5 MB stripped). The interpreter needs the 76 MB CLI
and the source. The Go server is 15.7 MB. Requests per second, with p50 and p99
in milliseconds, medians of three interleaved rounds of 2 seconds after 0.5
seconds of warm-up, 32 kept connections, a fresh copy of the same SQLite file
for each server:

| Server | `/plaintext` | `/json` | `/db` | `/fortunes` | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native AOT | 126,124 (0.2 / 0.5) | 85,172 (0.4 / 0.5) | 9,891 (3.1 / 4.3) | 4,693 (6.7 / 8.3) | 9 MiB |
| Native AOT, 8 lanes | 77,039 (0.4 / 0.8) | 80,774 (0.4 / 0.8) | 22,729 (1.4 / 2.2) | 18,696 (1.7 / 2.5) | 13 MiB |
| Interpreter | 73,536 (0.4 / 0.7) | 70,915 (0.4 / 0.7) | 8,530 (3.6 / 5.0) | 7,028 (4.5 / 5.4) | 34 MiB |
| Interpreter, 8 lanes | 63,118 (0.5 / 0.8) | 61,433 (0.5 / 0.8) | 23,290 (1.4 / 1.8) | 17,847 (1.8 / 2.7) | 37 MiB |
| Go 1.27 `net/http` | 241,508 (0.1 / 1.0) | 227,686 (0.1 / 1.0) | 102,442 (0.2 / 1.7) | 38,362 (0.6 / 3.4) | 33 MiB |
| CPython 3.14 | 13,884 (1.5 / 8.5) | 12,330 (1.7 / 9.6) | 6,830 (4.4 / 10.7) | 2,520 (12.6 / 18.8) | 37 MiB |

No request failed. The load generator and the servers shared one Ryzen 7 8745H
(12 threads available) with some other work, at a load average of 5 to 11. The
rounds differ by up to about 20 %. A server that writes a
fixed reply reached 322,258 requests per second, the ceiling of this
generator.

* Against the interpreter, one binary uses a quarter of the memory, and is
  about 1.7 times as fast for `/plaintext` and 1.2 times for `/json` and `/db`.
  The gain is small because HTTP and SQLite are the same Rust and C code in
  both. With 8 lanes `/db` and `/fortunes` are level.
* `/fortunes` is **slower** than in the interpreter with one lane, about 0.7
  times. The interpreter has a Rust fast path for `std.html.render`. Native code
  runs the Shiki source: outside the server, 12 rows take about 70 µs to render,
  of which escaping is 30 µs and splitting the template 13 µs, and 16 µs to sort.
* `web.serve_async` handles one request at a time, as the original benchmark
  does. The rows with 8 lanes use `web.serve_concurrent` with `limit: 8`.
* `Sql` opens the database for each call. On this host that costs about 110 µs
  against 10 µs for a query on an open connection (measured from CPython). The
  Go server prepares its statements once and keeps its connections.

### Tests

* [selfhost_net.rs](../crates/shiki-cli/tests/selfhost_net.rs) compares each
  program with the interpreter under one policy, with one and four workers and,
  on Linux, under ASan and UBSan, and requires every counter to return to zero.
  It covers every operation, directly or through `std.web`, 21 denials without a
  grant, faulty peers, cleanups of cancelled waits, a loopback PostgreSQL
  server, the four TechEmpower endpoints with a silent client, a disconnect and
  a database error, and the symbols and sizes above.
* [protocols.rs](../crates/shiki-cli/tests/selfhost/protocols.rs) does the same
  for Tier 2: HTTP/3, SMTP and model servers, SCPI, Modbus, MQTT and OPC UA
  peers and a WebRTC pair on this computer, a SQLite file, and on Linux a
  pseudo-terminal. It compares every request body and mail with those of the
  interpreter. 27 calls are denied without a grant and again when each grant
  names something else, and no peer sees a connection.
* On macOS both files were also run once by hand under ASan and UBSan, without
  leak detection, which Apple clang does not have. No report was made.
* [protocols.rs](../crates/shiki-host-providers/tests/protocols.rs) of the
  provider calls the C ABI of Tier 2 directly.
* [host.rs](../crates/shiki-host-providers/tests/host.rs) calls the C ABI
  directly: grants, a dropped wait, stale handles, missing outputs, impossible
  pointers and lengths, and targets that are refused before a connection.
* [executor.rs](../crates/shiki-host-providers/tests/executor.rs) cancels a
  task whose thread waits for an operation, also after it had suspended.
* [net_tasks.c](../crates/shiki-rt/tests/net_tasks.c) cancels a task at each
  point around its wait, under a scripted provider, and requires its cleanups
  to run their own operations.
* The socket programs and the server with 8 lanes were run by hand under
  ThreadSanitizer with an instrumented Rust standard library, without TLS and
  `Db`. One report is suppressed (`RegistrationSet::allocate`): tokio hands a
  registration to its I/O thread through epoll, which TSan does not see. This
  run is not part of CI.

### Typed calls

`Ai.generate`, `Ai.chat`, `Ai.tool`, `Rpc.call` and `Rpc.call_json` depend on
the type the program expects. The provider does not know Shiki types. The
compiler replaces such a call with a function that holds the JSON schema, encodes
the arguments with the static codec of their type
([native_formats.shiki](../compiler/native_formats.shiki)), awaits an operation on JSON text
(`Ai.generate_json`, `Rpc.value_json` and so on) and decodes the answer. A type
parameter of the caller as the result type is SHK-T011, as in the interpreter.

Three standard modules use built-ins that native programs do not have.
`compiler_host.rs` replaces those lines when it compiles the module: the queue
of `std.binary`, the byte helpers of `std.email`, and the inference arithmetic
of `std.ai`, which is Shiki source in
[ai.shiki](../crates/shiki-cli/src/providers/ai.shiki) and gives the bits of
the interpreter. A replacement whose text is no longer found stops the build.

### What remains

Tier 1 and Tier 2 are complete. These forms have no native counterpart. The
compiler reports SHK-B001 at the call, unless another code is named:

| Form | Reason | Instead |
| --- | --- | --- |
| `Http.handle`, `Http.handle_request`, `Db.handle` and the handlers of `Fs`, `Clock`, `Random` and `Console` | They replace a host operation inside one process, for tests. Native programs call the entry point directly and have no handler stack | Run these tests with the interpreter |
| `Http.serve_once` | It serves one request on a thread of its own and is kept for old examples | `web.serve_async` or `Http.accept` |
| `WebFormat.*` called directly | They are the host half of a module | `std.webformat` |
| `Quantity.to` | Core has no unit conversion. This is not a host operation | `.value()` |

* `Sql`, `Db`, `EventStore` and `Serial` occupy their worker until they return.
  A cancel or a deadline still interrupts them. PostgreSQL ends with its own
  deadline.
* `Io` on a `TcpStream` keeps its thread while it waits. `Tcp` operations
  suspend.
* A row type must be a concrete struct with fields that a database value can
  fill.
* The native PostgreSQL test talks to a loopback server without a password that
  speaks the wire protocol. SCRAM and TLS towards PostgreSQL run the same source
  and are tested with the interpreter only. No real PostgreSQL server was used.
* The serial exchange is tested on Linux only, with a pseudo-terminal: one of
  macOS refuses a baud rate. macOS covers the grant and a missing device. No real
  device was used.
* `Http3` and `WebRtc` are optional features of the CLI's interpreter. The
  archive always contains them.
* Tier 2 was built and run on macOS arm64 only, and Tier 1 on Linux x86-64 and
  macOS arm64. Windows uses the same sources and was not run.

HTTP/3 did not work on macOS before Tier 2, in the interpreter either. quinn
names the destination of each datagram, and macOS and the BSDs refuse that on a
connected UDP socket (`EISCONN`). Windows may refuse it too (`WSAEISCONN`). So
the socket is connected on Linux only. On every platform, datagrams from any
other sender are dropped before quinn reads them.

## Migration and linking

[PR #595](https://github.com/ks250206/shiki-lang/pull/595) supplies the
reference FileReader behavior. Its private reader owner holds a `FILE *`,
a shared closed flag and a last-reference cleanup path. The
migration in #583 covers that reader and every other file, stream and
process resource. One layer owns each descriptor: open, read, close and
destruction moved to the table together. EOF closes the OS file early while
repeated reads still yield None. Explicit close or read failure marks all
aliases closed.

The [linker](../compiler/link.shiki) stages the archive only for emitted v2
calls, independently of v1 domain selection. The runtime stays standalone and
pure computation links neither archive. Link objects before archives and
system libraries last. Avoid whole-archive loading.

| Native target (64-bit) | Host archive and dead stripping |
| --- | --- |
| Linux | `libshiki_host_providers.a -Wl,--gc-sections -ldl -lpthread -lm` |
| macOS | `libshiki_host_providers.a -Wl,-dead_strip` and libSystem |
| Windows MSVC | `shiki_host_providers.lib`, matching DLL CRT and `/OPT:REF` per ADR 0313 |

Build for the matching target and toolchain. Platform-specific services
must diagnose unavailable capabilities before use. The fixture has no
Wasm ABI. Run `cargo test --locked -p shiki-providers --test abi_and_deadstrip -- --test-threads=1`.
Rust exercises concurrent terminal paths. Linux and macOS also compile the
[C client](../crates/shiki-providers/tests/host_v2/client.c), compare C and
Rust layouts and codes, and inspect pure, v1-only and v2-only binaries with
`nm`. Windows C link verification remains separate.
