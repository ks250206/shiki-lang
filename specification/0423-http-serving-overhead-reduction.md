# ADR 0423 — HTTP serving overhead

Decision for #789, 2026-12-26.

## Request-only serving

The callbacks of `serve`, `serve_async`, `serve_concurrent` and
`serve_until_signal` see only an `http.Request`. The private
[`accept_request`](../crates/shiki-syntax/std/web.shiki) retains the exchange
for delivery and builds the same request from `Http.accept`. This saves one
host operation, a resource lookup and formatting and copying a socket address.
Delivery goes directly through `Http.respond`, including the empty 500 fallback.
A failed request still counts and the first failure is reported as before.

Public `accept` still populates `Incoming.remote_addr`. Streaming handlers also
receive their peer because they see the full `StreamIncoming`. Applications
that use the peer for rate limiting can keep doing so. The host still checks
the actual TCP peer against the listener grants before dispatch. Forwarding
headers cannot grant access. Neither request bodies nor admission, queueing,
the acceptance signal that starts the response timeout, cancellation, draining
or the shared request budget change. See [ADR 0069](0069-http-server-concurrency.md)
and [ADR 0392](0392-http-server-extensions.md).

The [HTTP provider](../crates/shiki-host-providers/src/http.rs) reads the
borrowed header pairs directly, avoiding one temporary vector per nonempty
list. It checks the 100-header cap before allocating the map, rejects incomplete
pairs, and retains the byte limit, reserved-name checks and duplicate handling.
Header values and response bytes still have to outlive the borrowed arguments.
The [C adapter](../crates/shiki-rt/c/host_net.c) and all ABI layouts are unchanged.

## Rendering

A small [HTML template](../crates/shiki-syntax/std/html.shiki) with up to two
values uses at most four concatenations. Larger templates retain the chunk
builder and final join. After the existing 128 KiB argument check, a UTF-8
scan can return plain text immediately. Any of the five ASCII delimiters
selects the existing escape function, with ampersand first. Template literals
are never escaped. Argument count is still checked before interpolation and
the 512 KiB output limit after each escaped argument and following literal,
before inspecting the next argument. The interpreter's bundled renderer and
the public escape function are unchanged.

## Linux Native Core measurements

The base was `57a612056e2195931b680b448c0849219378e15e`. Each build used
the corresponding Stage 1 compiler, release host archive and
`build --target native --pipeline core`. Both used the same
[TechEmpower handlers](../crates/shiki-cli/tests/fixtures/native_net/techempower.shiki)
and the [base test seed](../crates/shiki-cli/tests/selfhost_net.rs) of
10,000 worlds and 12 fortunes. The loopback driver selected serial or
concurrent serving at startup and used `listen_with` and a policy cap of
64 connections for both. The policy granted the two SQLite transactions,
the clock and the listener. SQLite connection management remains separate
work in #776.

The Go load generator from #765 (`5e9798a38`, with mean latency added)
ran 32 closed-loop HTTP/1.1 clients with keep-alive and no compression.
The server and driver shared 12 logical CPUs. `SHIKI_ASYNC_WORKERS=12`,
two I/O threads, `count=0`. Three rounds per cell, alternating build order,
each used a 0.5 s warmup and 1.5 s measurement. Each column reports the
median across rounds. Mean, p50 and p99 include queueing and reading the
response body. Counters and probes were disabled for timed runs.

All 5,342,092 measured requests passed the status, content type and body
checks. The server and client ran unpinned on a shared machine. Small
changes are sensitive to scheduling. Serial means `serve_async`. The
other two rows per route use `serve_concurrent` with the indicated limit.

| Mode | Route | Base req/s | Changed req/s | Base mean µs | Changed mean µs | Base p50 / p99 ms | Changed p50 / p99 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Serial | /plaintext | 119,539 | 124,029 | 265.9 | 256.3 | 0.241 / 0.848 | 0.223 / 0.868 |
| Serial | /json | 101,656 | 107,961 | 313.0 | 294.7 | 0.300 / 0.886 | 0.276 / 0.877 |
| Serial | /db | 12,389 | 12,470 | 2,579.2 | 2,561.7 | 2.507 / 3.437 | 2.473 / 3.572 |
| Serial | /fortunes | 6,630 | 7,830 | 4,817.2 | 4,079.4 | 4.716 / 6.044 | 4.016 / 5.199 |
| Limit 8 | /plaintext | 69,591 | 69,498 | 458.2 | 458.4 | 0.438 / 1.085 | 0.439 / 1.087 |
| Limit 8 | /json | 69,930 | 70,771 | 455.5 | 450.3 | 0.435 / 1.078 | 0.428 / 1.069 |
| Limit 8 | /db | 24,343 | 24,020 | 1,312.4 | 1,330.3 | 1.301 / 1.924 | 1.320 / 1.992 |
| Limit 8 | /fortunes | 22,478 | 23,076 | 1,420.6 | 1,384.5 | 1.397 / 2.277 | 1.369 / 2.190 |
| Limit 32 | /plaintext | 57,637 | 57,975 | 553.7 | 550.3 | 0.541 / 1.145 | 0.540 / 1.139 |
| Limit 32 | /json | 56,112 | 57,118 | 568.5 | 558.4 | 0.557 / 1.174 | 0.549 / 1.150 |
| Limit 32 | /db | 22,918 | 22,375 | 1,393.4 | 1,427.8 | 1.356 / 2.555 | 1.390 / 2.668 |
| Limit 32 | /fortunes | 21,319 | 21,459 | 1,498.7 | 1,488.6 | 1.430 / 2.936 | 1.414 / 3.086 |

### /fortunes minus /db

The latency delta subtracts the median mean client times above before
rounding. The completion interval uses the difference of reciprocal
throughputs. With concurrent work this interval is an aggregate throughput
measure and cannot be interpreted as handler execution time.

| Mode | Base latency µs | Changed latency µs | Base interval µs | Changed interval µs |
| --- | ---: | ---: | ---: | ---: |
| Serial | 2,238.1 | 1,517.6 | 70.12 | 47.53 |
| Limit 8 | 108.3 | 54.3 | 3.41 | 1.70 |
| Limit 32 | 105.3 | 60.7 | 3.27 | 1.91 |

Serial /fortunes throughput rose 18.1%. The concurrent latency gap also
narrowed, partly because /db throughput fell 1.3% at limit 8 and 2.4%
at limit 32. Limit 32 also had a higher /fortunes p99. Limit 8 remained
faster than 32 on all four routes.

## Attribution

Three separate native runs used the same SQL and row-building code with
monotonic timestamps around each phase. Each run discarded 100 iterations
and took the median of the next 1,400. The table gives the median of those
runs, in µs per operation. Adjacent clock reads cost 0.12 µs. These are
single-handler measurements outside the transport. The escape control
repeats ID conversion and public `html.escape` on both fields, so it overlaps
the work of rendering and must not be added to it.

| Phase | Base µs | Changed µs |
| --- | ---: | ---: |
| World transaction through typed rows | 76.75 | 69.87 |
| World JSON and response with Server header | 4.44 | 4.04 |
| Fortune transaction through typed rows | 72.20 | 61.54 |
| Append and sort | 3.37 | 3.29 |
| Render 13 rows, including ID conversion and escaping | 55.67 | 39.92 |
| Join and wrap table | 1.55 | 1.62 |
| HTML response with Server header | 1.45 | 1.13 |
| Escape control | 30.73 | 31.50 |

Rendering saved about 16 µs per page. The standalone escape control still
runs the original five searches. SQLite times varied even for the unchanged
query and cannot be counted as a rendering improvement.

Separate 4,096-request serial runs with `SHIKI_NATIVE_COUNTS=full` showed
the following runtime costs per request. Native allocation counts exclude
Rust and SQLite. Copy counts include intermediate strings and row text.

| Route | Allocations, base → changed | Frames, base → changed | Frame bytes, base → changed | Copy bytes, base → changed |
| --- | ---: | ---: | ---: | ---: |
| /plaintext | 32 → 31 | 19 → 18 | 3,840 → 3,673 | 160 → 145 |
| /db | 56 → 55 | 30 → 29 | 5,907 → 5,714 | 291 → 276 |
| /fortunes | 348 → 227 | 494 → 372 | 95,138 → 62,066 | 5,566 → 5,431 |

A separate compiler wrapper timed the generated runtime's `net_headers`,
`net_rows` and provider begin calls with a monotonic clock. Medians of
three run averages over 4,096 serial requests per route follow. The
timestamp control was about 0.02 µs.

| Probe | Base /db | Base /fortunes | Changed /db | Changed /fortunes |
| --- | ---: | ---: | ---: | ---: |
| Incoming header tuples, µs | 0.15 | 0.15 | 0.15 | 0.14 |
| Typed row conversion in C, µs | 0.32 | 0.92 | 0.29 | 0.92 |
| Peer lookup begin, µs | 0.45 | 0.48 | absent | absent |
| Respond begin, µs | 4.69 | 5.10 | 4.59 | 4.98 |

The last row includes validating the two response headers, copying about
30 or 1,226 payload bytes into owned `Bytes`, and handing off the reply.
It does not isolate memcpy or measure socket flush time. The C side borrows
the packed byte array in `net_view`. The provider cannot retain that borrow
after return. The sub-microsecond difference and the ownership contract
favor leaving the body copy and shared request text allocation intact.

## Width and contention

The root `Http.worker_limit` reported 32 on each run. Serial serving has
no limit option and runs one handler. Concurrent serving requested 8
(the default) or 32 lanes under the same 32-handler policy. A separate
4,096-request run per endpoint with 32 clients and native counters reported
peak `async_workers` of 1, 8 and 12 respectively in both builds. The executor
cap applies to running workers. More lanes can be outstanding waiting for
I/O. These results do not justify raising the default for short handlers.

A separate 1.5 s Linux sample of task threads every millisecond matched
futex addresses to the executor `STATE` and resource `TABLE` symbol ranges.
On plaintext, about 17% and 21% of baseline task samples at 8 and 32 lanes
were in an executor-state futex call (18% and 20% after). Fewer than 0.1%
were on the resource table. On both SQL endpoints, fewer than 1.1% were
on either of those locks, in both builds. These are fractions of sampled
thread states including idle workers. They do not measure lock hold times.

The two I/O workers together used 13.7 → 13.3 µs of CPU per serial
plaintext response, 19.5 → 19.5 µs at 8 lanes and 22.1 → 22.0 µs at
32 lanes (Linux thread scheduling counters). The changed serial /db and
/fortunes figures were 31.6 and 34.4 µs. At limit 32 they were 27.1 and
27.4 µs. For a control with the executor restricted to a single worker
and limit 32, plaintext reached 117,172 → 121,914 req/s. Extra workers
can increase synchronization costs for short handlers while still helping
overlap SQL operations. No runtime widths or lock semantics changed.

### Finite request budgets

Serial serving decrements a local counter. Concurrent lanes share an
atomic claim before each request when `count > 0`. Each lane also makes a
terminal claim on exhaustion. Idle accept retries do not claim again.
An uncontended native loop of 100,000 awaited `Atomic.fetch_add` calls,
including loop and result checks, took 53 → 51 ns per iteration
(median of three runs). This is a lower-contention control.

Separate runs with `count=100000000` kept the claim active throughout
the load window. The one-worker control and these runs used 0.25 s warmup
and 1 s load, three rounds per cell. With 12 workers, plaintext reached
74,595 → 74,838 req/s at limit 8 and 56,071 → 55,595 at limit 32.
An extra claim can change scheduling, so a throughput difference does
not isolate the latency of that operation.

## Regression coverage

The [native tests](../crates/shiki-cli/tests/selfhost_net.rs) check the
linked host entry points, both modes against exact sorted HTML, response
fallback, repeated headers, keep-alive, policy bounds and timeouts.
The [interpreter tests](../crates/shiki-interpreter/tests/web.rs) compare
the returned address with the actual client socket after both serving
loops, and cover the escaping and size checks on both rendering paths.
The [documentation test](../crates/shiki-cli/tests/development.rs) keeps the
private helper out of `shiki doc std.web`.
