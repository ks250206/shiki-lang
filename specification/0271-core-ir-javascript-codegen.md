# 0271 — JavaScript generation from verified Core IR

Accepted 2026-12-19 for [#470](https://github.com/ks250206/shiki-lang/issues/470) in [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 1c.

## Decision

The CLI prepares a complete module in memory before invoking Node or staging files.
For JS run, build and TypeScript packages, `auto` tries checked lowering,
verification and ESM generation. The emitter takes a verified program. An unsupported feature
selects the legacy generator once under `auto` and reports `SHK-B001` at the
unsupported span under `core`. Export signature errors retain their original diagnostic.
Execution errors never restart the program.
The trace records the selected route before the first effect (ADR 0262).

Each monomorphic body has a register array and a loop switching on the block
number. Each SSA definition becomes one assignment in instruction order, so a
failing argument prevents evaluation of later arguments. Edge destructuring
evaluates all incoming values before writing parameters, including exchanged
loop variables. A switch prepends the selected variant's payload.
Closures use the same `(ctx, ...args)` ABI as JS callbacks.
Each lambda binds its environment before the user arguments of its lifted body.
`aggregate` counts the captures once at construction. Named function values
call their targets without a forwarding frame.
Dynamic calls select the declaration's method slot
and pass the underlying receiver. The wrapper preserves its display and depth.
Direct calls use the specialized function.

Core supplies the normal cleanup and contract edges, including early returns
and question-mark exits (ADR 0269). The active block sets the exceptional
successor. A catch saves the first fault and its Shiki call sites, then continues
at that successor. Later failures advance through the remaining cleanup edges
without replacing the fault. Resume rethrows it through any outer handler
before leaving the frame. The CLI worker
passes frames separately from stderr so printed output cannot become a frame.
The shared runtime checks signed 64-bit BigInt arithmetic and call depth, and
provides Console, record, tuple, variant, slice and string operations. Array
update and push copy the outer array. Retained aliases and slices keep the old
values. Repeated growth can therefore cost quadratic time.

The existing export adapters supply declarations and documentation. Bare imports
are silent. Standalone builds keep the direct-entry guard and source/relocation
tables. Each instruction and terminator records its span with its generated line.
Source Map v3 encodes UTF-16 columns. Diagnostics retain file and UTF-8 byte
bounds. Tests decode an actual mapping after a BOM, CRLF and Japanese and
supplementary characters, and compare trap spans and frames with the Core VM.

## F64 and measurements

Core v1 has no F64 type. Keep ADR 0184's tracked operators and autodiff runtime
together on the legacy path. Even a plain F64 comparison remains unsupported.
For x²y + y² at (2, 3), gradient [12, 10], value 21 and Hessian product
[2, 2] along [1, -1] agree exactly across JS auto and legacy, native legacy
and the evaluator. The second derivative of t³ at 2 is 12 on all four runs.
The absolute error is zero for these inputs (tolerance 1e-11).

On arm64 macOS with Node 26.13.0, one local sample of 100 explicit main calls
with 101 array swaps per call and two printed arrays gave the following results.
Timing includes output and JIT warm-up and excludes import and compilation.
Size includes the runtime and excludes the source map.

| Pipeline | ESM bytes | Elapsed ms |
| --- | ---: | ---: |
| Core | 216885 | 8.425 |
| Legacy | 216231 | 2.692 |

The switch and register implementation is slower on this sample. Keep the
legacy generator for comparison and unsupported programs. These timings are
observations, with no pass threshold.

## Reproduction

```sh
cargo test -p shiki-cli --test core_js --test selfhost_ir -- --nocapture
cargo test -p shiki-cli --test suite pipeline_fallback
cargo build -p shiki-cli --bin shiki
python3 -B scripts/test_conformance_fallback.py
cargo build -p shiki-cli --bin shiki --release
python3 -B scripts/conformance.py --cli target/release/shiki --backends-only
```

The four registered cases run on both the interpreter and JS under strict Core,
auto and legacy. Each strict run must report Core. The two Phase 1c fixtures
exercise argument order, generics, dispatch, captures, views, guarded matches,
cleanup and the failing early-return postcondition. The unsupported probe uses
formatting. The forced-fallback self-test must detect all four targets.
