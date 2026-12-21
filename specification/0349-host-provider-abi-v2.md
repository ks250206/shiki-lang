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

## Migration and linking

[PR #595](https://github.com/ks250206/shiki-lang/pull/595) supplies the
reference FileReader behavior. Its private reader owner holds a `FILE *`,
a shared closed flag and a last-reference cleanup path. In
[#583](https://github.com/ks250206/shiki-lang/issues/583), move the file
into the provider table at `Fs.open_reader` and keep one handle in the
private runtime wrapper. Preserve root and size checks. `Io.read` borrows a
runtime destination and returns the byte count. EOF can close the OS file
early while repeated reads still yield None. Explicit close or read failure
marks all aliases closed, so subsequent reads report `stream closed`.
Replace the wrapper's final fclose with release, including unwind. Switch
open, read, close and destruction together so only one layer owns the file.

[#589](https://github.com/ks250206/shiki-lang/issues/589) will bind tickets
and cleanup to task suspension and destruction.
[#590](https://github.com/ks250206/shiki-lang/issues/590) will add direct
network and database operations and package the host archive. Select that
archive only for emitted v2 calls, independently of v1 domain selection.
Keep the runtime standalone and stage neither archive for pure computation.
Link objects before archives and system libraries last. Avoid whole-archive
loading. The [existing linker](../compiler/link.shiki) continues to stage
only existing dependencies until real host operations are lowered.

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
