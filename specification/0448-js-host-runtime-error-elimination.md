# ADR 0448 — JavaScript host operations and policy checks

2026-12-27 · #820

## Decision

The JS lowerer enumerates the primitives implemented by each runtime adapter.
A reachable call without an adapter produces `SHK-B001` at the caller during
the build. This includes zstd compression and decompression. Importing a module that also defines these
functions remains valid. DEFLATE, zlib, gzip and the Node crypto operations
in ADR 0187 keep their existing implementations.

Node also signs and verifies RS256 and ES256 through `node:crypto`. This
keeps the shared asymmetric JWT verifier reachable for Ed25519 and JWKS.
ES256 uses the 64-byte IEEE P1363 signature format. Node chooses a fresh
nonce, so compare verification results across targets instead of signature
bytes.

An implemented effect may still fail. Resolve scoped handlers first, then
check the current invocation's grants. Return a Shiki `Err` for denial or
host I/O failure. The CLI and async ESM exports use the same host options.
Importing an ESM module reads no arguments and retains no grants.

* `random: true` permits Web Crypto draws of 0 through 65,536 bytes and
  UUID v4 generation. Set the version and variant bits on 16 random bytes.
  Omission and `false` deny both operations. Seeded draws remain pure.
* `environment` lists readable names. A granted but missing name gives
  `Ok(None)`. With an empty grant, both reads and listing are denied.
  Listing reads only granted keys, in sorted order, once each. Apply the
  interpreter's 64 KiB UTF-8 budget to a value or the combined keys and
  values of a list. Node supplies decoded strings through `process.env`.
  Invalid UTF-8 bytes may already have become replacement characters.
  The interpreter can detect the original bytes and report an error.
* `clock: false` denies both wall and monotonic readings. Omission preserves
  clock access. Sleep and internal cancellation timers remain available.
* `Http.request` takes a numeric socket address in `network` and a separate
  origin-form target. Node's HTTP/1 client connects to that address even
  when a virtual Host is supplied. It preserves duplicate header pairs,
  status and encoded bytes without following redirects or decompressing.
  Apply `body_limit` and `receive_limit` independently (64 KiB each by
  default), the policy deadline and task cancellation. HTTPS requires the
  separate `Https.request` operation and TLS grants described in ADR 0384.
  That operation remains outside the JS adapter.

## Shared policies

Unknown fields are errors. A known grant for an unavailable capability
(such as `sqlite: true`) emits a warning naming the field and grants nothing.
Empty collections for unavailable grants, including `processes: []`,
`listen: []` and `databases: {}`, follow the same warning rule.
For optional JS fields (`clock`, `body_limit`, `files` and the three legacy
file roots), JSON `null` has the same effect as omission.
Unsupported limits and explicit denials are errors because silently dropping
them could change the intended restrictions. Check supplied CLI policies
even when the entry point performs no host operations. Invalid CLI policy
values produce `SHK-I005`. ESM callers receive a rejected promise. Async JS
benchmarks include the same policy helpers as host-enabled programs.

## Verification

The JavaScript integration tests exercise emitted modules and declarations,
CLI and ESM grants, a loopback transport, and unsupported calls through std
wrappers. The timeout and virtual clock suite covers scoped substitutions
and ungranted requests. No Stage 2 compiler changes are needed.
