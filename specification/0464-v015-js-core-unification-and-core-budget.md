# ADR 0464 — Unify JavaScript on Core IR within the Stage 2 budget

**Proposed** · 2026-12-28 · #834 (14.11) · v0.14.0 release evidence and v0.15.0 roadmap

## 1. v0.14.0 final release gate evidence

The measured revision is `0a7c478aa31e38e5b311972aa320e12429de883a`.
One Linux x86-64 release [bootstrap](../scripts/selfhost_bootstrap.py)
compiled `compiler/main.shiki` through Stage 3. The two independent builds
agreed on Core text, Core JSON, program and runtime objects and executable.
`cmp` and `sha256sum` confirmed the final binaries independently.

| Artifact | Bytes each | SHA-256 of both copies |
| --- | ---: | --- |
| Stage 2 and Stage 3 executables | 79,654,640 | `1a0611dd56d95ba46e2c2b24693af9ec26adca37d0d8440885b9788eeae0268a` |
| Captured `core.json` | 99,476,601 | `5c6e16289e5085bb62c1c3aede6df8f5ecd7b84961a5d1d4964c3c0e71f82ed3` |

Each of Stages 0, 1, 2 and 3 passed **16/16** LF conformance cases.
The four `conformance.cases` dictionaries agree on every case name and
digest. These hashes identify one Linux toolchain. The fixed point compares
builds within a toolchain. It does not require identical binaries across OSes.

The Stage 2 request and capture manifest both count **6,678 / 7,000** Core
functions. This leaves 322 to the threshold, with `coreGrowthReviewed=false`
and no waiver. The [Stage 0 inventory](stage0-seed.json) verified **33/33**.
This handoff changes no compiler input or workspace lockfile. Provider ABI v1,
Host ABI v2 and Runtime/Slot ABI v4 are unchanged. The bootstrap profile's
`host_abi: 1` identifies the separate [compiler bridge](0349-host-provider-abi-v2.md).

The [last integration run](https://github.com/ks250206/shiki-lang/actions/runs/52182437035)
on `8fd5ab2d` and the measured main commit have the same Git tree
`ac7d08e56326477808d874de62f20bcd782b24ce`. The Linux, macOS and Windows
candidate jobs, both `platform-native` jobs, `windows-host-net` and
`ci-required` passed. Windows ran `windows_native_hosts` and `selfhost_net`
with a Windows Stage 1. The fixed-point measurement above is Linux only.

The [committed Wasm report](../tests/wasm-matrix/baseline/report.json)
was captured at `496b3eb9` during Wave B and records **1,549 passes in
1,819 rows**. The local one-shard replay checked completeness and policy
against that baseline. The [12-shard CI gate](https://github.com/ks250206/shiki-lang/actions/runs/52182437035/job/161374253880)
in run `52182437035` supplied the full remeasurement of the final
`0a7c478a` tree for #834. It reproduced the baseline's `required_ok` counts
of 409/485 (`wasm-gc`), 430/476 (`wasm`), 436/486 (`wasip2:cli`) and
5/5 (`wasip2:http`). All **57/57** entries in the narrower
[v0.14 required list](../tests/wasm-matrix/required-pass-v0.14.json) passed,
with zero problems, zero automatic fallbacks and zero regressions.
Keep `tests/plot-scene/fonts.shiki@wasm-gc` classified as a
`wasmgc-host-bytes` mismatch. Host compression can change the exact bytes.

With the proved Stage 2, [Wasm budgets](../scripts/bench_wasm.py) verified
31 outputs and both expected HTTP refusals (GC and Preview 1).
[Native budgets](../scripts/bench_regression.py) passed on 42/42 Core routes,
zero fallbacks, matching output, both diagnostic checks and structural limits.

### Reproduction

Run from the measured checkout with the native and WASI provider artifacts
available as in [CI](../.github/workflows/ci.yml). Use a fresh output directory.

```sh
p=target/v014-final-gate-proof
ulimit -s 65536
SHIKI_CORE_GROWTH_REVIEWED=0 python3 scripts/selfhost_bootstrap.py --release \
  --report "$p/report.json" --keep-stage1 "$p/stage1" --keep-stage2 "$p/stage2" \
  --keep-stage2-standalone "$p/standalone" --keep-stage3 "$p/stage3" \
  --keep-stage2-artifacts "$p/artifacts"
cmp "$p/standalone/stage2" "$p/stage3"
wc -c "$p/standalone/stage2" "$p/stage3"
sha256sum "$p/standalone/stage2" "$p/stage3" "$p/artifacts/core.json"
python3 scripts/check_stage0_freeze.py
b=tests/wasm-matrix/baseline/report.json
python3 -c 'import json, sys
r = json.load(sys.stdin)
r["shard"] = {"index": 1, "total": 1}
json.dump(r, sys.stdout)' < "$b" > "$p/shard.json"
python3 -B scripts/wasm_matrix_gate.py "$p/shard.json" --baseline "$b" \
  --no-fallback --no-regressions --required-pass tests/wasm-matrix/required-pass-v0.14.json
export SHIKI_STAGE2_BIN="$PWD/$p/standalone/stage2" LD_LIBRARY_PATH="$PWD/$p/standalone"
python3 -B scripts/bench_wasm.py --check
SHIKI_DATA_THREADS=2 python3 -B scripts/bench_regression.py check
```

## 2. Deferred item 11 — JavaScript on Core IR and retirement of `lower.rs`

The proposal is to feed one verified Core program to JS code generation for
commands, ES modules, TypeScript packages and benchmarks. First meet the
budget in §3. Keep runtime services and the JS boundary explicit.

### Current dispatch

1. [Frontend request selection](../crates/shiki-cli/src/frontend.rs) can choose
   the host before code generation. Explicit legacy, policy, run timeout,
   TypeScript bindings and JS benchmarks can use a host request or Stage 2
   preflight. With embedded Stage 2, ordinary standalone JS can go directly
   to the checked Rust driver. Its fast path exempts `Soa`, `par_` and
   `Parallel` hints. An external `SHIKI_STAGE2_BIN` bypasses that shortcut.
   [WebGPU](../compiler/core_js.shiki) uses a separate `web_program` entry.
2. In the [package driver](../compiler/cli.shiki), `host_requirement` and
   `extended_host` handle generator syntax, `@describe`, `std.sync`, built-in
   `Simd`, `Watch`, Broadcast types and the combination of `Channel` and
   `affine`. Translation and registration precede host compilation.
   [Typed CLI](../compiler/cli_schema.shiki) separately expands and checks
   schemas, then sends the adapted sources to the async Node driver under
   `auto`. Both `core` and `legacy` reject typed JS parsing today.
3. Checking and generation can call `prepare_handoff` for `SHK-B001`,
   `SHK-T001`, `SHK-T002`, `SHK-N001`, `SHK-E002`, `SHK-M001` or the
   imported-constants case of `SHK-I002`. A Stage 2 requirement or a final
   backend limit blocks delegation. For errors other than `SHK-B001` and
   `SHK-I002`, the driver also protects `dyn` and map-read diagnostics,
   adapted files and Stage 2 syntax. The host rechecks the package.
   A compiler invariant failure must remain final.
4. [Stage 2 JS](../compiler/core_js.shiki) rejects async declarations before
   HIR selection. It lowers synchronous code, protects public entries during
   optimization and emits source-mapped ESM. A missing prelude triggers a
   linked retry. Both the initial generation and retry can hand off.
   JS adds the ordinal `EnumMap` prelude and omits `EnumSet`. The `js_maps`
   source test also enables [codec specialization](../compiler/native_formats.shiki)
   using the Wasm codec sources. Failure can return the original package
   to the host.
   Portable subset, assertion, intrinsic, operation, logical tail-jump and
   export checks can reject a program. Synchronous user handlers already
   have Core support. The missing cases include async and host operations.
5. [Rust JS dispatch](../crates/shiki-cli/src/backend/javascript.rs) calls
   [pipeline::prepare](../crates/shiki-cli/src/pipeline.rs). A specialized
   numeric Core program goes to [core_js::emit](../crates/shiki-cli/src/backend/javascript/core_js.rs).
   Otherwise `core_js::generate` checks async functions, impl and trait
   methods, lowers the checked AST, checks the supported subset and verifies
   Core. A host handoff can therefore still produce Core. Explicit legacy
   or an eligible unsupported result under `auto` selects the AST emitter.
   Under `core` a rejection is final. Errors after route selection stay final.

[features.js()](../compiler/features.shiki#L113) enables just `effect_rows`
and `members` on the portable configuration. Audit each remaining switch
before replacing its AST path. The suspension group covers `coroutines`,
`closing`, `tasks`, `console_handlers` and `cells`. The synchronous group
covers `operators`, `conversions`, `formatting`, `collections`, `records`,
`matching`, `diverging`, `test_functions` and `codecs`. Host services and
streams have separate gates. A disabled switch alone cannot establish
that a specific call falls back. Shared lowering, prelude code and source
specialization can resolve it before the switch is reached.

### Measured JS routes

These probes used the external Stage 2 above, `shiki run --target js --no-cache`
and [pipeline traces](0262-pipeline-route-accounting-and-fallback-detection.md).
Read `actualRoute` and `events` as well as `frontend`. The
[enum fixtures](../crates/shiki-cli/tests/selfhost_wasm_enum_map.rs)
include a helper named `js_with_handoff` that asserts only the frontend.

| Input | `auto` | `core` |
| --- | --- | --- |
| `operations_and_order` and [synchronous Soa](../tests/conformance/soa-direct.shiki) | Core, no handoff | Core |
| `js_struct_variant_codec`, JSON of `Q { m: EnumMap[K, Int] }` | Core, no handoff | Core |
| Same variant with `m: Int` and value `2` instead of `EnumMap.filled(2)` | Legacy fallback | Unsupported |
| `EnumSet` alone or as an `EnumMap` value | Legacy fallback | Unsupported |
| Async main, including reading a column of `Soa.from_array` | Legacy fallback | Unsupported |
| [Typed CLI](../examples/cli-tool.shiki) with `-- --help` | Legacy fallback | Unsupported |

### Deletion dependencies and sequence

The only Rust calls into [lower.rs](../crates/shiki-cli/src/backend/javascript/lower.rs)
are `compile` and `benchmark` calling `lower::generate` and
[bindings::binding](../crates/shiki-cli/src/backend/javascript/bindings.rs)
calling `lower::width` for `Int` and fixed-width integer shapes. The latter
also affects Core exports. The [benchmark driver](../crates/shiki-cli/src/backend.rs)
wraps the selected main in `benchCall`. The JS module declares `mod lower`.
The [support audit](../scripts/check_target_support.mjs) and its
[negative tests](../scripts/test_target_support.mjs) read the file for
dispatch evidence. Update those probes and the runtime, science and autodiff
comments when ownership moves.

1. **Record parity and extract the boundary.** Move width metadata to bindings.
   Freeze fixtures for reachable roots, generated functions, trait hooks,
   generic statics, closures, places, copy-on-write updates, shape-aware
   display, depth checks, checked arithmetic, contracts and cleanup. Compare
   the interpreter and explicit legacy output with both JS Core emitters.
   Include silent imports, `import.meta.main`, host arguments, Promise results,
   constructor wrappers, JSDoc, `.d.ts` and package exports.
2. **Close synchronous gaps.** Select collections and codecs by checked type.
   Cover declaration order, nested sets, named and positional variants,
   strict and lenient decoding and JSON, TOML, YAML and CSV diagnostics.
   Keep Soa column lowering shared. Replace the AST emitter's conditional
   runtime assembly with dependencies derived from reachable Core operations.
   Cover inference, bytes, random, database, codecs and document formats,
   calendar, regex, serde, digest, linear algebra, compression, exact arithmetic,
   crypto and the second, tracked autodiff emission. Test both grants and
   refusals against [JS host policies](0448-js-host-runtime-error-elimination.md)
   and [file grants](0451-js-nodejs-cross-os-fs.md).
3. **Lower suspension and handlers.** Reuse task state machines where semantics
   agree. Preserve Promise scheduling, cooperative loops, generator cursors,
   host policy, scoped handlers, channel transfer, cancellation and cleanup,
   [select order](0462-select-order.md), CLI help, stderr and exit codes.
   Exercise the same fixtures through embedded and external Stage 2.
4. **Cut over and delete.** Require all previously supported fixtures to pass
   under `auto` and `core` with Core output, no JS host compilation handoff
   and no legacy fallback, including packages and benchmarks. Keep negative
   fixtures negative with matching code and authored span. Compare stdout,
   stderr, exit status, value shapes, effects and trap order. Decode Source
   Map v3 VLQs against original `sourcesContent`, UTF-16 columns and moved
   generic bodies. Check byte-based diagnostics separately. Runtime and
   synthetic lines stay unmapped. Include non-ASCII and escaped filenames.
   Replace legacy oracle runs with reviewed fixtures, explicitly retire
   `--pipeline legacy` for JS with a diagnostic, remove the three references
   and module declaration, then delete the file. Require JS, TypeScript,
   WebGPU, conformance, target-support, fixed-point and budget gates to pass.

## 3. Stage 2 Core inventory and reduction plan

Count every entry in `core.functions`, including lifted bodies. Attribute
each to `sources[signature.item.span.file][0]`, so closures retain their
source file. Group non-null `instance` records by `instance.source` and
label them with `signature.item.name`. These two views overlap.

| Origin | Ordinary | Lambda | Function item | Generic instances | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compiler | 3,913 | 369 | 11 | 33 | 4,326 |
| Prelude | 67 | 66 | 0 | 2,219 | 2,352 |
| Total | 3,980 | 435 | 11 | 2,252 | 6,678 |

### Compiler files

Each cell gives the source stem and function count. Three of the 81
compiler sources contribute no body. The shared `<prelude>` is separate.

| Source and count | Source and count | Source and count | Source and count |
| --- | --- | --- | --- |
| `lower` 544 | `wasmgc` 399 | `infer` 355 | `parser` 228 |
| `resolve` 211 | `native_formats` 160 | `comptime` 129 | `query` 129 |
| `types` 119 | `moves` 111 | `verify` 107 | `ad` 89 |
| `component` 86 | `cli` 80 | `refine` 73 | `stage2_req` 69 |
| `ir` 68 | `core_opt` 64 | `wasm_tasks` 58 | `core_js` 55 |
| `lexer` 53 | `shapes` 48 | `units` 45 | `wasm_code` 45 |
| `mono` 43 | `derive` 40 | `core_json` 39 | `local` 39 |
| `async_legacy` 39 | `codec` 38 | `layout` 36 | `hir` 36 |
| `ad_flow` 34 | `incremental` 33 | `wasm_sync` 32 | `async_sm` 31 |
| `ast` 30 | `arguments` 30 | `no_alloc` 28 | `check` 28 |
| `owners` 28 | `core_bin` 25 | `sourcemap` 23 | `origins` 22 |
| `upcast` 20 | `native_clif` 20 | `lsp` 20 | `wasm_opt` 18 |
| `testing` 18 | `dump` 16 | `borrows` 16 | `tensor` 15 |
| `wasm_iters` 15 | `template` 13 | `places` 13 | `wasm_io` 12 |
| `format` 12 | `compute_std` 11 | `wire_json` 11 | `test_rules` 10 |
| `cfg` 10 | `cli_schema` 10 | `wasi_host` 9 | `native_abi` 9 |
| `origin` 8 | `features` 8 | `drafts` 8 | `link` 8 |
| `main` 6 | `bench` 6 | `suggest` 4 | `solver` 4 |
| `package` 4 | `compute_prelude` 4 | `signatures` 3 | `compute_host` 3 |
| `prove` 2 | `determinism` 1 | `ad_runtime` 0 | `compute_collections` 0 |
| `compute_tables` 0 |  |  |  |

### Generic families

The six compiler families are `ir::updated` 11, `infer::replaced` 7,
`resolve::grouped` 6, `ad::refuse` 5, `cli::linked` 3 and `cli::retried` 1.
The other 83 belong to the [prelude](../crates/shiki-interpreter/src/ir/prelude.shiki).

| Prelude group | Families | Instances | Largest contributors |
| --- | ---: | ---: | --- |
| Tree | 10 | 647 | `tree_put`, `size`, `node`, `balance`, `height` 92 each, `tree_get` 90 |
| Map | 13 | 593 | `map_insert`, `map_new`, `map_put` 90 each, `map_get` 88 |
| Array and sorting | 19 | 406 | `array_is_empty` 102, `array_concat` 57, `array_slice` 46 |
| Option | 10 | 325 | `option_is_some` 77, `option_unwrap` 62, `option_unwrap_or` 47 |
| Depth and count checks | 2 | 102 | `nested` 100, `count_error` 2 |
| Result | 7 | 63 | `result_map_err` 31 |
| Iteration | 13 | 60 | `iter_pull`, `iter_collect`, `iter_from`, `range_of` 9 each |
| Set | 9 | 23 | `set_new`, `set_insert`, `set_contains` 4 each |
| Total | 83 | 2,219 | |

The tree group includes `extreme`, `node`, `balance`, `size`, `height` and
`tree_*`. Count `sorted_keys` and `sorted_values` with maps. Count `keyed`,
`sort_keyed` and `merge_sort` with arrays. Iteration includes `range_of`,
`chain_next` and `flat_next`. The other groups follow the name prefixes.

Reproduce the inventory from the release capture. The distinct-pair check
finds **2,252 different type applications**. Interning an existing
`(source, types)` key again would save zero functions.

```python
from collections import Counter
from pathlib import Path
import json

p = Path("target/v014-final-gate-proof")
r = json.loads((p / "artifacts/core.json").read_bytes())
stages = json.loads((p / "report.json").read_bytes())["stages"]
fs = r["core"]["functions"]
assert len(fs) == stages["stage2"]["coreInstances"] == 6678
assert not stages["stage2"]["coreGrowthReviewed"]
cases = [stages[f"stage{i}"]["conformance"]["cases"] for i in range(4)]
assert len(cases[0]) == 16 and all(c == cases[0] for c in cases)
files = Counter({name: 0 for name, _ in r["sources"]})
kinds, families, keys = Counter(), Counter(), set()
for f in fs:
    item, inst = f["signature"]["item"], f["instance"]
    name = r["sources"][item["span"]["file"]][0]
    files[name] += 1
    origin = "prelude" if name == "<prelude>" else "compiler"
    kinds[origin, "generic" if inst else f["lifted"] or "ordinary"] += 1
    if inst:
        families[inst["source"], item["name"]] += 1
        keys.add((inst["source"], json.dumps(inst["types"], sort_keys=True)))
assert len(families) == 89 and len(keys) == sum(families.values()) == 2252
print(files.most_common(), kinds, families.most_common())
```

### Growth during v0.14.0

Use the final `selfhost-bootstrap` job for each integration. Earlier
feature-branch measurements have different input trees.

| Checkpoint | Functions | Change |
| --- | ---: | ---: |
| [v0.13.0](0446-v013-final-gate-and-measurements.md) | 6,584 | — |
| [Wave 1](https://github.com/ks250206/shiki-lang/actions/runs/52082681121/job/161043406745) | 6,584 | 0 |
| [CI scheduling](https://github.com/ks250206/shiki-lang/actions/runs/52102054366/job/161105621238) | 6,584 | 0 |
| [Wave 2](https://github.com/ks250206/shiki-lang/actions/runs/52108033518/job/161124968569) | 6,590 | +6 |
| [Select order](https://github.com/ks250206/shiki-lang/actions/runs/52122143446/job/161169787031) | 6,590 | 0 |
| [Wave 3](https://github.com/ks250206/shiki-lang/actions/runs/52153287663/job/161269474610) | 6,634 | +44 |
| [Perf A](https://github.com/ks250206/shiki-lang/actions/runs/52165481092/job/161329909607) | 6,634 | 0 |
| [Perf B](https://github.com/ks250206/shiki-lang/actions/runs/52182437035/job/161363466778) and this capture | 6,678 | +44 |

Net growth was **94**. This documentation handoff adds zero.

### Prerequisite for JS work

Require **fewer than 6,200** functions before adding JS lowering. That
requires at least 479 net removals. The following are engineering targets
to validate separately, with all new helper bodies charged to the same step.

| Change | Measured candidates | Net saving goal |
| --- | ---: | ---: |
| Lower simple length and variant tests directly before [mono requests](../compiler/mono.shiki). Cover `array_is_empty`, `option_is_some` and `option_is_none`. | 102 + 77 + 30 | 180 |
| Construct empty maps directly and fuse `map_put` and `map_get` wrappers into callers. Preserve evaluation order and the failing depth path of `map_insert`. | 90 + 90 + 88 | 210 |
| Share depth failure generation and project tree metadata directly for `nested`, `size` and `height`. Keep empty-tree cases and `SHK-R005` spans. | 100 + 92 + 92 | 90 |
| Factor common field walks and dispatch tables in `native_formats`, `codec` and `wasmgc`. Keep format-specific errors and Wasm types distinct. | 160 + 38 + 399 | 20 |

A net 500 would yield **6,178**, leaving 822 to 7,000. Count before
emission. Linker folding and inlining that retains function IDs earn no
credit. Compare the request and family histograms after every step, check
object size and bootstrap time for expansion, and repeat the fixed point,
diagnostic, matrix and budget checks. Preserve type identity, ownership,
source locations and the frozen seed. If the measured total misses the
target, continue reduction before integrating JS. Keep the existing
[8,192 hard limit](0265-monomorphization-and-trait-dispatch.md).

### Wave 0 implementation (#1183)

The v0.15.0 Wave 0 gate is **at most 6,600** functions, starting from
**7,126** in the [integration capture](https://github.com/ks250206/shiki-lang/actions/runs/52913020206).
The earlier 6,200 goal above used the v0.14.0 inventory.

[Lowering](../compiler/lower.shiki) recognizes resolved prelude declarations
after argument evaluation and before requesting an instance. Map operations
use the original key and value types for tree dispatch. The Wasm compute
map keeps its version cell. Public native Map and Set length queries keep
the size kernel so reading a count does not sort the hash table. The
[regressions](../crates/shiki-cli/tests/selfhost_core_verify.rs) check the
Core inventory, evaluation order, persistent snapshots, key ordering and
the location of depth failures on both insertion paths.

## 4. Non-blocking v0.14.0 review follow-ups for v0.15.0

**Status, 2026-12-28 (v0.14.0 Batch 2a).** Six items are resolved and two
stay open. The Stage 2 request holds 6,691 functions before and after them
(main at `26a5b584`), and the frozen seed is unchanged.

### Resolved

- **#829.** [cli_schema.shiki](../compiler/cli_schema.shiki#L374) sorts the
  parse sites of a file by authored `at.start` before it assigns IDs and
  rewrites text. The arena holds impl methods after functions. A method that
  parsed before `main` therefore garbled the source and failed with
  `SHK-P001`. The [method test](../crates/shiki-cli/tests/selfhost_cli.rs)
  covers Native, JS and both WASI targets in the `selfhost` CI job.
- **Wave 3, BigInt keys.** [derived_fields](../compiler/infer.shiki#L8255)
  applies the BigInt exemption of `@derive(Hash)` to record fields and to
  positional and named enum payloads. BigInt itself, a tuple that holds one
  and the other exact numbers are still rejected. The
  [payload tests](../crates/shiki-cli/tests/wasm_compute.rs) have both kinds.
  The frozen Stage 0 checker still rejects BigInt in either position.
- **Wave 3, `--test wasmgc`.** The embedded Stage 2 archive in
  [CI](../.github/workflows/ci.yml) contains the suite, and `selfhost-wasi`
  runs it. `platform-native` keeps its macOS and Windows runs.
- **#869.** The AXPY [overlap guard](../crates/shiki-interpreter/src/native_codegen/emit/slots/scalar.rs)
  runs once, on entry to the cloned loop. The header tests its result. The
  guard also admits `d <= s`: a pair loads both lanes before it stores them,
  so a store reaches a later load only for `s < d < s + n`. The
  [direction tests](../crates/shiki-cli/tests/selfhost_slots.rs) compare equal
  starts, both overlaps and disjoint slices with the interpreter and check
  whether pairs ran.
- **#858.** [JS edge moves](../compiler/core_js.shiki#L378) keep the ownership
  of an array passed to a parameter that nothing reads. For
  `a[i] = if c { x } else { y }` over 1,000 elements, the copied elements fall
  from 1,000,000 to 1,000. The [choice fixture](../crates/shiki-cli/tests/fixtures/core-js-choices.shiki)
  covers shared arrays and duplicate arguments.
- **#859.** The [prelude comment](../compiler/cli.shiki#L699) says that the
  component retry adds the EnumSet prelude and that EnumMap has no boundary
  representation.

The audit of `EnumSet[K]` found no clash for a declared `EnumSet`. The fault
was in the preludes that the Rust host links. The frozen checker read a type
`K`, `V`, `T`, `U` or `E` of the entry module as shadowing the type parameter
of a prelude function. A program with `enum K` and `Bytes`, or `enum T` and
`par_map`, failed with `SHK-T002` in `<std.wasmgc_prelude>` even under the
default `shiki run`. [prelude::beside](../crates/shiki-interpreter/src/ir/prelude.rs)
renames the parameters that the entry declares as types, and nothing else. It
takes a letter that is no type of the entry, which keeps the byte offsets of
trap sites. An entry with a type for every letter gets `ShikiPreludeT0` and so on.

### Open

- **#850.** Tune the generator fusion consumer-copy limit
  [MAX_COPIES](../compiler/lower.shiki#L2940), currently eight. Measure
  nested loops, consecutive yields and `flat_map` for code growth and time.
- **#864.** Reduce `Repr::EnumTag` sync/reload traffic in `red_black`.
  Extend compact rows to enums mixing named and positional variants and
  check layout, mutation and aliasing against the general representation.
