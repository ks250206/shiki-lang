# ADR 0449 — Windows Native Core basic hosts and network CI

2026-12-27 · #821 · v0.14.0 · Epic #818

## Decision

Windows MSVC programs built with `--target native --pipeline core` can use
the following operations. The [runtime table](../crates/shiki-rt/c/host_ops.c)
and [object validation](../crates/shiki-interpreter/src/native_codegen/mod.rs)
agree on this boundary.

| Operations | Grant | Implementation |
| --- | --- | --- |
| `Env.get`, `Env.list` | Exact names in `environment` | `GetEnvironmentVariableW` for each authorized name |
| `Random.bytes`, `Uuid.v4` | `random` | `BCryptGenRandom` with `BCRYPT_USE_SYSTEM_PREFERRED_RNG` |
| `Sys.platform` | `system` contains `platform` | OS and family are `windows`, architecture follows the target, CPU count comes from `GetActiveProcessorCount(ALL_PROCESSOR_GROUPS)` |
| `Sys.hostname`, `Sys.pid` | Each fact separately | `GetComputerNameExW` with the DNS hostname and `GetCurrentProcessId` |
| `Sys.cwd`, `Sys.temp_dir` | Each fact separately | `GetCurrentDirectoryW` and `GetTempPathW` |
| `Sys.home_dir` | `home_dir` | `USERPROFILE`, then `GetUserProfileDirectoryW` using a query token, or `None` |

[ADR 0209](0209-native-cli-and-environment.md) forbids enumerating the
process environment. Listing walks the sorted, deduplicated grants and
omits missing values. It preserves empty values. This avoids acquiring
an environment block containing ungranted values with `GetEnvironmentStringsW`.
The UTF-8 and UTF-16 conversions use `MultiByteToWideChar` and
`WideCharToMultiByte` with invalid-character checks. The 64 KiB limits
count UTF-8 bytes. Paths must be absolute and grant no file access.

Both the interpreter and Native Core report the DNS hostname from
`GetComputerNameExW(ComputerNameDnsHostname)` even if the caller overrides
`COMPUTERNAME`. Both count active logical processors across all groups.
The Windows tests compare these values exactly between the two runtimes.

Entropy requests keep the inclusive 0..65536 byte bound. UUID generation
sets the version and variant bits after a successful draw. MSVC-compatible
object directives link bcrypt, userenv and advapi32 even for a standalone
runtime without a provider archive. Both archive linkers already supply
these libraries and ws2_32. The development and embedded compiler paths
stage the same MSVC archive names.

`Process.run`, `Process.spawn`, `Signal.listen` and `Signal.next` all
fail at build time with **SHK-B001** on Windows. No executable is published.
The Windows file operation allowlist remains unchanged pending #822.
There are no changes to the self-hosted compiler or the frozen seed.

## Windows network behavior

[host_net.c](../crates/shiki-rt/c/host_net.c) marshals calls to the Rust
provider. Rust and Tokio own Winsock initialization and socket lifetimes.
The interpreter explicitly sets cloned listener and stream sockets to
nonblocking mode. This lets cancellation run after a rejected peer or a
partial exact read. Closing a local alias can leave a Winsock read or write
waiting until the host deadline. The interpreter and provider use a
[shared adapter](../crates/shiki-interpreter/src/host/network/windows_io.rs)
with independent wake slots for the reader and writer. Close drops both
senders before shutting down the socket. The reader retains the partial
byte count and remembers EOF. The writer returns `stream closed`.
Neither direction polls a completed receiver again. A regression test
fills a socket while the peer never reads and closes it after 500 ms.
Both directions must finish within four seconds of startup under a
six-second host timeout, with the interpreter and with one or four native
workers.

The HTTP test peers bound each connection attempt during server startup
so that a refused connection cannot consume the entire accept deadline.
The listener test checks WSAEADDRINUSE by number because Windows localizes
the message. An empty symbol listing no longer prevents the TechEmpower
server from running.

## Verification

The dedicated `windows-host-net` job runs on Windows Server 2025 outside
the 60-minute `platform-native` matrix. Both use `platform_native` scope
and the draft guard. Changes confined to the runtime or host provider
sources and headers select this gate. `ci-required` checks its result.
The bootstrap job publishes a Linux Stage 1 executable. `windows-stage1` builds
a Windows one with `stage1-builder` ([ADR 0461](0461-ci-scheduling.md)).
`windows-host-net` downloads it and shares it via `SHIKI_TEST_STAGE1`
between [basic hosts](../crates/shiki-cli/tests/windows_native_hosts.rs)
and [selfhost_net](../crates/shiki-cli/tests/selfhost_net.rs). It downloads
the native provider archives from `candidate-prepare-windows` and the WASI
bundle to `target`, where a compiler without embedded archives reads them.
`candidate-windows` packages and tests the compiler that embeds them.

On x86_64 Windows MSVC we ran both suites with development archives and
again with embedded archives. Each run passed all five basic-host tests.
Each network run registered **36 tests, 32 passed, 0 failed, 4 ignored**. These
counts include 22 passing top-level tests, all 9 registered protocol
tests and the compressed socket test. They cover Winsock TCP and UDP,
HTTP/1.1 through HTTP/3, TLS, WebSockets, WebRTC, SQLite, Db, PostgreSQL
and the TechEmpower server. The native HTTP/3 and WebRTC fixture checks
its expected transcript even when those interpreter features are off.

| Test | Windows disposition |
| --- | --- |
| `binaries_hold_only_the_providers_they_use` | Ignored on MSVC because the PE image has no COFF symbol table for nm |
| `streaming::streams_print_what_the_interpreter_prints` | Ignored pending native `Fs.create_writer` in #822 |
| `streaming::errors_of_a_small_file_limit_agree` | Ignored pending native `Fs.create_writer` in #822 |
| `streaming::a_small_file_limit_gives_the_same_results` | Ignored pending native `Fs.remove` and `Fs.write_bytes` in #822 |
| `protocols::a_serial_device_matches_the_interpreter` | Compiled only on Linux for its pseudo-terminal |
| `streaming::memory_does_not_follow_the_size_of_the_stream` | Compiled only on macOS for its resident-memory measurement |

The two platform-specific tests are outside the 36 registered tests.
The optional ASan and UBSan runs are Linux-only. All other Windows
cases run without a test filter.
