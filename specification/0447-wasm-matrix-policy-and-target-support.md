# ADR 0447 — Wasm matrix policy and target support

Accepted for v0.14.0, Wave 1 ([#819](https://github.com/ks250206/shiki-lang/issues/819)).

## Reproduce the command policy

The [matrix runner](../scripts/wasm_matrix_run.py) runs a published artifact separately
from its build so it can inspect the artifact and its route. It must reconstruct the
[CLI policy snapshot](../crates/shiki-cli/src/backend/wasi_policy.rs) at that boundary.
The earlier runner preopened the same directory three times for the audio example,
but omitted the unified-root marker required by `Fs.replace_bytes`.

- A `files` grant sets `SHIKI_WASI_UNIFIED=1`. Independent roots do not.
  Assign descriptors starting at 3 in read, create, modify order. Normalize
  `files.temp` inside the root and reject traversal, mixed roots and duplicates.
- Only the platform system fact is available. File limits are 1 through 64 MiB
  in bytes and timeouts are 1 through 600,000 ms. Clock and random grants are independent.
- Both executions use the same environment fixtures. Sort and deduplicate granted
  names. Pass present values through the process environment, keeping the CLI markers
  for absent, present, oversized and non-Unicode values. Accept the CLI aliases
  `env` and `write_root`.
- Preview 1 cannot grant network access. For Preview 2 the CLI validates and embeds
  destinations at build time. Wasmtime gets HTTP for HTTP imports, inherited networking
  for socket imports with TCP or UDP grants, and name lookup only for a DNS import
  with a DNS grant. A proxy carries its settings in the component.

The matrix tests compare accepted keys with the Rust declaration and exercise grant
translation, invalid values and the two audio rows. A change to either hashed harness
file requires a new measurement under [ADR 0363](0363-wasm-target-matrix.md).

## Baseline

The [report](../tests/wasm-matrix/baseline/report.json) and
[summary](../tests/wasm-matrix/baseline/summary.md) measure v0.13.0
`4035eef42f653e2b321ab59a91e9a6ecc896c72f`. The standalone Stage 2 and the CLI
contain the same object. The captured request has 6,584 Core functions (delta 0).
The measurement covers 613 inputs, 112 public module probes and 1,819 rows.

Compared with the previous report based on `bb38c5fc`, 1,437 passes became
1,490 (+53), with no lost pass or automatic fallback. Required successes changed
as follows, with the same denominators.

| Target | Previous | Current | Total |
| --- | ---: | ---: | ---: |
| Wasm-GC | 373 | 389 | 486 |
| WASI P1 | 398 | 413 | 476 |
| WASI P2 CLI | 401 | 416 | 486 |
| WASI P2 HTTP | 5 | 5 | 5 |

The two audio runs now reproduce the interpreter's WAV and SVG files. The other
gains include compiler changes since the previous measurement, such as trait
methods, re-exports and Wasm-GC clock support. Preview 2 now rejects the
`system: ["cwd"]` grant during policy validation. Its row remains a WASI host
gap. The report retains six scheduling timeouts and two reference permission
errors for `Cli.stderr`.

## Release gate

[The v0.14 list](../tests/wasm-matrix/required-pass-v0.14.json) starts with the
two audio rows. Append exact entry IDs as fixes land. `check --report --required-pass`
uses this list by default and accepts a candidate report and an alternate list.
The combined CI gate applies it alongside `--no-fallback` and `--no-regressions`.
A new commitment may still be unmet in the historical baseline, so CI enforces
the list on the freshly measured combined report. Empty lists, duplicates, missing
IDs, non-required categories and any verdict other than `pass` fail the gate.
The denominator pins remain independent.

## Documentation contract

[Target support](../docs/src/target-support.mjs) resolves explicit cells before
shared defaults, including explicit refusals. A module with a usable subset is
partial. For example, SQL row helpers work even where database connections are
excluded. `no` means unsupported by the current implementation. `out_of_scope`
records a deliberate exclusion under [#818](https://github.com/ks250206/shiki-lang/issues/818).
`impossible` means the target lacks the necessary interface, as with Preview 1
socket connections. These labels do not reclassify required matrix entries.

The [scope check](../scripts/check_target_support.mjs) reads the cells rendered
by the docs for every public module. A successful required program with a profiled
operation contradicts a blanket refusal. It cannot prove the entire module works.
Specific checks pair the probe with a passing target run, including the
`std.net.tcp_exchange` wrapper on Preview 2. Separate crypto fixtures exercise
supplied keys and random generation. Stream rejection tests constrain compression
and archive support. For Native and JS the check verifies dispatch and regression
fixtures in the tree. The [unit tests](../scripts/test_target_support.mjs) also
execute JS sparse multiplication, gzip and UUID parsing. Native execution remains
in the integration jobs. Update the evidence and localized cells together when
an operation changes.
