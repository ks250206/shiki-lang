# ADR 0435 — Cross-target Wasm benchmark harness

2026-12-27 · [#802](https://github.com/ks250206/shiki-lang/issues/802) · [Epic #800](https://github.com/ks250206/shiki-lang/issues/800)

## Decision

Keep timing informational. Extend the [Wasm gate](../benchmarks/wasm/README.md)
with four deterministic workloads. Use [the cross-target runner](../scripts/bench_wasm_cross.py)
to compare the release CLI's direct Core output with two independent
[references](../benchmarks/wasm/references/). Keep the route, size and
interpreter checks in [the existing runner](../scripts/bench_wasm.py).

| Workload | Operations per call | Expected stdout |
| --- | --- | --- |
| tak | Takeuchi recursion with arguments 18, 12, 6 | 7 |
| map | 1,024 inserts, 4,096 read-modify-writes, 1,024 weighted lookups | 1090532048 |
| bigint | 256 multiply-adds with factor 37, followed by decimal conversion | 402 digits, SHA-256 including LF `4fcedbafe1753c2dcd0dcfcbd7137601b598a556b8cfcc7c416bc8c021cbde7a` |
| db | 2,048 facts joined to 64 dimension rows, sum by 11 buckets, weighted checksum | 571441 |

The database references implement the same inner join and grouped sum with
maps. They include row generation and materialize the join. Shiki also
performs the schema and type checks of `std.data`. BigInt uses `std.exact`,
Go's `math/big` and JS BigInt. The WASI size includes the compact exact
reactor described in [ADR 0431](0431-bigint-direct-abi-and-wasi-transfer.md).

The references use each language's usual update operations. Go uses
`values[key] += ...` where Shiki reads the key and rebinds the result of
`insert`, and JS calls `get` then `set`. Go also reuses the receiver in
`value.Mul(value, factor).Add(value, ...)`. Shiki and JS produce new
BigInt values for the product and sum. The answers match, but the
implementations can differ in lookups, storage reuse and allocation.

## Size budgets

The gate checks 31 direct publications and two expected HTTP refusals.
The `numeric` WasmGC budget grew from 1,092 to 1,177 bytes. Disassembly of
`work` shows two separate NaN normalization passes on the pinned base.

- Commit `745a294c` added the Rust compiler host's
  [guest rewrite](../crates/shiki-cli/src/compiler_host/wasm_nan.rs)
  before publication on **all three targets**. Commit `bbc51c96` factored
  that path into `decode_guest`. An extra `f64` scratch local costs 2 bytes
  for the count and type. After each of two `f64.mul` and one `f64.sub`,
  the rewrite inserts `local.tee 24` (2 bytes), `f64.const` for the quiet
  NaN (9), two `local.get 24` (4), `f64.eq` (1) and `select` (1).
  This adds **2 + 3 × 17 = 53 code bytes**.
- Commit `640e6ca5` also emits `canonical_arithmetic_nan` for raw
  non-library WasmGC output. Its signature adds 5 type bytes, its function
  entry 1 byte, its length-prefixed body 20 bytes and its three calls 6
  bytes. The published module retains both checks. This adds **32 bytes**
  on WasmGC alone, bringing the code section from 563 to 642 bytes.

The WASI budgets still fit the shared 53-byte increase. Preview 1 went
from 6,929 to 6,982 bytes (limit 6,998, 16 spare) and Preview 2 from
12,247 to 12,300 (limit 12,369, 69 spare). Their `code` and `main.code`
sections both went from 3,642 to 3,695 (limit 3,706, 11 spare).

### Rust reactor in the BigInt budget

WASI `bigint` includes the [exact-domain reactor](0414-domain-split-provider-wasm.md).
With Rust 1.101.0, the stripped `shiki_providers_exact.wasm` input measured
393,248 bytes (SHA-256 `525c6a7ffd2047065480702a43c73f7e5b78796661cd06b5ec8a8318f0579299`).
Linking merges and renumbers code and data, so subtracting the input
length would not isolate the guest. The gate measures shipped bytes.
It retains the 1 MiB direct ceiling and the larger of 64 bytes or 1%
(rounded down) **independently** for totals and sections.

| WASI artifact | Budget B | Total growth allowed B | Code growth allowed B | Data growth allowed B |
| --- | ---: | ---: | ---: | ---: |
| wasm | 448,463 | 4,484 | 3,685 | 691 |
| wasip2 | 453,782 | 4,537 | 3,685 | 691 |

CI follows stable Rust. A toolchain change can exceed a section limit
even when the total fits. Follow the [controlled refresh procedure](../benchmarks/wasm/README.md#updating-the-budgets)
to isolate reactor drift and review only the affected entries.

## Measurement protocol

- Use the release CLI with standalone Stage 2, `--pipeline core --no-cache`
  and `--release` for native executables. Time execution separately from
  builds. The runner checks direct Wasm publication and component type.
- Each round visits the targets in alternating order. **Cold** is a fresh
  process through exit for a single invocation. It includes the loader,
  compilation and instantiation on Wasm. Wasmtime uses `-C cache=n`.
  **First run** is the first call within a process. **Steady** pools the
  repeated calls after the first call and warmup. For local cases discard
  10 warmups and measure 20 repeats per round, matching the weekly harness.
  This gives V8 more time to optimize Wasm and JS. It does not guarantee
  a particular JIT tier. Report medians in ms.
- V8 uses the [portable host](../crates/shiki-cli/src/backend/wasmgc/host.mjs)
  with async and clock permission per [ADR 0432](0432-wasmgc-clock-and-async.md).
  Time `await host.main()`, including the output callback. Use the cold
  process for the first call and another instance for repeated calls.
  Native and WASI time `work()` in a separate driver with monotonic clock
  reads before printing the value. The driver gets `SHIKI_WASI_CLOCK=1`
  on WASI. Go and JS time their functions with monotonic clocks. In all
  cases a wrong answer in any call, including warmup, fails the run.
- For `hello` and `async_tasks`, time the whole entry including output.
  WASI can advance the logical task clock while Node and native wait for
  real timers. Compare these cases within one engine. For the Preview 2
  HTTP proxy, cold ends at the first GET response. First and steady time
  requests over one connection, with both GET and POST verified. The
  other Wasm targets do not support this proxy.
- **Peak RSS** is the maximum over single-call runs, including the engine
  (the whole server session for HTTP). Use wait4 for Node and HTTP. On
  Linux measure WASI commands, Go and native again with GNU time to avoid
  inheriting the Python parent's RSS floor. Verify those outputs too.
- **Module** counts original artifact bytes, excluding timing drivers.
  Go and JS each use one shared four-case program, so their sizes repeat.
  **Host** counts the uncompressed portable JS host and its transitive
  static imports once. The engines, system libraries and measurement
  scripts are excluded. A zero means no separate Shiki host is deployed.

## Reproduction

Run from the repository root with the toolchain in the
[benchmark instructions](../benchmarks/wasm/README.md#cross-target-measurements).
The measured host ran Linux x86-64 on an AMD Ryzen 9 9955HX (32 logical
CPUs, shared machine), Rust 1.101.0, GCC 15.2.0, Node 26.15.1
(V8 14.6.202.34-node.59), Wasmtime 52.0.1, Go 1.27.5 and Python 3.14.4.
The local run used compiler revision `f9026036` and clean harness revision
`8c3004e5` with explicit repeat counts, now the local defaults. The
external results retain their original settings and provenance.
Use a clean checkout of
[benchmarks-shiki at 5c9e6c6](https://github.com/ks250206/benchmarks-shiki/tree/5c9e6c6)
for the external run.

```sh
export CARGO_BUILD_JOBS=8 RAYON_NUM_THREADS=4 SHIKI_DATA_THREADS=4
python3 -B scripts/bench_wasm.py --check
python3 -B scripts/bench_wasm_cross.py --rounds 3 --warmup 10 --iterations 20 \
  --json target/cross.json --markdown target/cross.md
python3 -B scripts/bench_wasm_cross.py --external ../benchmarks-shiki \
  --rounds 1 --warmup 1 --iterations 2 --json target/external.json
```

## Wasmtime collector choice

**Use `-C collector=copying` for throughput measurements of this suite.**
Keep `-C collector=drc` as an explicit comparison. Probe each setting
with a small module under the same engine flags before starting. If one
probe fails, report the reason and omit that series. If both fail, stop.
This decision leaves shipping runtime defaults unchanged.

The table gives steady median ms. The ratios divide DRC time by copying
time on the same artifact. Above 1 favors copying. Allocation-heavy cases
show the clearest difference. Copying reduced steady Map time by about
8× on both WASI targets and reduced Preview 1 database peak RSS from
98.2 to 80.8 MiB. DRC was faster on the HTTP proxy and started the
Preview 1 `tak` command in 5.40 ms versus 7.17 ms with copying. The
numeric loop differed by less than 3%. Small differences on a shared
machine need more runs before drawing conclusions.

| Case | wasm copying | wasm drc | Ratio | wasip2 copying | wasip2 drc | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| hello | 0.00116 | 0.00120 | 1.03× | 0.00152 | 0.00169 | 1.11× |
| numeric | 1.14919 | 1.17350 | 1.02× | 1.14892 | 1.14655 | 1.00× |
| strings | 0.08346 | 0.25634 | 3.07× | 0.08528 | 0.26545 | 3.11× |
| adt | 0.22195 | 4.09748 | 18.46× | 0.21990 | 4.22162 | 19.20× |
| tak | 0.33204 | 0.32621 | 0.98× | 0.30879 | 0.34519 | 1.12× |
| map | 2.59867 | 20.61935 | 7.93× | 2.59741 | 21.10086 | 8.12× |
| bigint | 0.57799 | 1.69747 | 2.94× | 0.58175 | 1.72109 | 2.96× |
| db | 0.65317 | 3.15178 | 4.83× | 0.68512 | 3.18147 | 4.64× |
| async_direct | 0.80750 | 0.86079 | 1.07× | 0.83910 | 0.83141 | 0.99× |
| async_tasks | 0.00381 | 0.00441 | 1.16× | 0.00473 | 0.00521 | 1.10× |
| http | — | — | — | 0.14018 | 0.10243 | 0.73× |

## Cross-target baseline

All 70 rows passed output checks. The four new cases have eight rows each,
including both collectors for each WASI target. The remaining commands
have no Go or JS reference. The [raw samples](../benchmarks/wasm/baseline/linux-x86_64-cross.json)
include environment, tool and input digests, three cold and first-run
observations per row and 60 steady observations per row.

| Case | Target | Cold ms | First run ms | Steady ms | Peak MiB | Module B | Host B |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| hello | wasm-gc | 56.1141 | 0.3201 | 0.0044 | 71.2 | 456 | 946429 |
| hello | wasm copying | 8.3993 | 0.0597 | 0.0012 | 33.5 | 4401 | 0 |
| hello | wasm drc | 8.0867 | 0.0637 | 0.0012 | 33.1 | 4401 | 0 |
| hello | wasip2 copying | 11.0415 | 0.0583 | 0.0015 | 35.1 | 9719 | 0 |
| hello | wasip2 drc | 11.4047 | 0.0614 | 0.0017 | 34.8 | 9719 | 0 |
| hello | native | 1.1690 | 0.0401 | 0.0007 | 2.2 | 556632 | 0 |
| numeric | wasm-gc | 66.8601 | 3.9890 | 1.1203 | 72.6 | 1177 | 946429 |
| numeric | wasm copying | 10.4416 | 1.0575 | 1.1492 | 33.1 | 6982 | 0 |
| numeric | wasm drc | 10.2275 | 1.1977 | 1.1735 | 33.4 | 6982 | 0 |
| numeric | wasip2 copying | 13.3165 | 1.0817 | 1.1489 | 35.9 | 12300 | 0 |
| numeric | wasip2 drc | 13.5135 | 1.2117 | 1.1466 | 35.4 | 12300 | 0 |
| numeric | native | 2.3682 | 1.1025 | 1.1039 | 2.2 | 564864 | 0 |
| strings | wasm-gc | 35.6493 | 1.3616 | 0.1929 | 72.7 | 7380 | 946429 |
| strings | wasm copying | 9.5096 | 0.1175 | 0.0835 | 35.8 | 21441 | 0 |
| strings | wasm drc | 8.6694 | 0.2133 | 0.2563 | 35.3 | 21441 | 0 |
| strings | wasip2 copying | 10.0916 | 0.1162 | 0.0853 | 37.4 | 26760 | 0 |
| strings | wasip2 drc | 9.6539 | 0.2157 | 0.2654 | 37.5 | 26760 | 0 |
| strings | native | 0.6848 | 0.2748 | 0.2313 | 2.7 | 589752 | 0 |
| adt | wasm-gc | 40.4952 | 1.6617 | 0.4750 | 73.5 | 9536 | 946429 |
| adt | wasm copying | 11.0559 | 0.5332 | 0.2219 | 38.1 | 30837 | 0 |
| adt | wasm drc | 15.0386 | 3.9962 | 4.0975 | 37.8 | 30837 | 0 |
| adt | wasip2 copying | 12.7251 | 0.5161 | 0.2199 | 40.1 | 36156 | 0 |
| adt | wasip2 drc | 16.0684 | 4.0334 | 4.2216 | 40.0 | 36156 | 0 |
| adt | native | 3.2693 | 2.6098 | 2.1432 | 3.7 | 581352 | 0 |
| tak | wasm-gc | 36.9784 | 2.5910 | 1.8469 | 72.9 | 1198 | 946429 |
| tak | wasm copying | 7.1714 | 0.3451 | 0.3320 | 33.5 | 6991 | 0 |
| tak | wasm drc | 5.4030 | 0.3186 | 0.3262 | 33.4 | 6991 | 0 |
| tak | wasip2 copying | 6.7976 | 0.3225 | 0.3088 | 35.1 | 12309 | 0 |
| tak | wasip2 drc | 6.9228 | 0.3705 | 0.3452 | 35.2 | 12309 | 0 |
| tak | native | 0.6533 | 0.2130 | 0.2098 | 2.4 | 564896 | 0 |
| tak | go | 0.9164 | 0.0617 | 0.0591 | 2.3 | 2607316 | 0 |
| tak | js | 14.3491 | 0.3576 | 0.1116 | 61.0 | 1460 | 0 |
| map | wasm-gc | 43.3449 | 7.6260 | 4.3028 | 74.9 | 10261 | 946429 |
| map | wasm copying | 14.0191 | 2.8194 | 2.5987 | 36.6 | 28331 | 0 |
| map | wasm drc | 37.9962 | 21.7332 | 20.6194 | 40.0 | 28331 | 0 |
| map | wasip2 copying | 14.1032 | 2.7993 | 2.5974 | 39.5 | 33650 | 0 |
| map | wasip2 drc | 41.4025 | 22.2221 | 21.1009 | 41.3 | 33650 | 0 |
| map | native | 1.9421 | 1.1377 | 1.0378 | 2.5 | 593960 | 0 |
| map | go | 1.0352 | 0.0774 | 0.0691 | 2.3 | 2607316 | 0 |
| map | js | 14.8875 | 0.2992 | 0.0686 | 55.6 | 1460 | 0 |
| bigint | wasm-gc | 47.8395 | 11.3558 | 6.6786 | 75.4 | 16995 | 946429 |
| bigint | wasm copying | 75.4638 | 0.6306 | 0.5780 | 52.2 | 448463 | 0 |
| bigint | wasm drc | 79.2487 | 1.8869 | 1.6975 | 55.9 | 448463 | 0 |
| bigint | wasip2 copying | 76.7164 | 0.6274 | 0.5818 | 56.2 | 453782 | 0 |
| bigint | wasip2 drc | 81.6170 | 1.9228 | 1.7211 | 58.3 | 453782 | 0 |
| bigint | native | 1.1993 | 0.3779 | 0.3207 | 3.3 | 5749776 | 0 |
| bigint | go | 0.8978 | 0.0229 | 0.0056 | 2.3 | 2607316 | 0 |
| bigint | js | 12.9079 | 0.0719 | 0.0226 | 55.6 | 1460 | 0 |
| db | wasm-gc | 42.8554 | 4.2797 | 1.1473 | 74.6 | 136653 | 946429 |
| db | wasm copying | 132.4876 | 0.9459 | 0.6532 | 80.8 | 383299 | 0 |
| db | wasm drc | 184.7943 | 3.1473 | 3.1518 | 98.2 | 383299 | 0 |
| db | wasip2 copying | 124.8435 | 0.9981 | 0.6851 | 80.3 | 388618 | 0 |
| db | wasip2 drc | 183.3788 | 3.1875 | 3.1815 | 96.7 | 388618 | 0 |
| db | native | 1.2740 | 0.5313 | 0.4186 | 3.0 | 1034360 | 0 |
| db | go | 1.0514 | 0.0446 | 0.0260 | 2.3 | 2607316 | 0 |
| db | js | 15.7622 | 4.0448 | 0.2028 | 57.1 | 1460 | 0 |
| async_direct | wasm-gc | 40.2314 | 3.9141 | 2.6347 | 71.8 | 1127 | 946429 |
| async_direct | wasm copying | 7.4692 | 0.8624 | 0.8075 | 33.3 | 7097 | 0 |
| async_direct | wasm drc | 5.8609 | 0.8633 | 0.8608 | 33.3 | 7097 | 0 |
| async_direct | wasip2 copying | 7.0639 | 0.8066 | 0.8391 | 35.3 | 12415 | 0 |
| async_direct | wasip2 drc | 7.3039 | 0.8946 | 0.8314 | 35.5 | 12415 | 0 |
| async_direct | native | 1.0161 | 0.5774 | 0.5685 | 2.4 | 564928 | 0 |
| async_tasks | wasm-gc | 64.7332 | 27.6265 | 25.4930 | 71.3 | 12947 | 946429 |
| async_tasks | wasm copying | 16.2078 | 0.0415 | 0.0038 | 38.9 | 38183 | 0 |
| async_tasks | wasm drc | 25.3284 | 0.0495 | 0.0044 | 42.0 | 38183 | 0 |
| async_tasks | wasip2 copying | 17.6828 | 0.0519 | 0.0047 | 40.5 | 43502 | 0 |
| async_tasks | wasip2 drc | 29.3745 | 0.0447 | 0.0052 | 44.3 | 43502 | 0 |
| async_tasks | native | 26.2862 | 25.2579 | 25.5769 | 3.4 | 5721712 | 0 |
| http | wasip2 copying | 20.9684 | 1.1035 | 0.1402 | 38.8 | 26716 | 0 |
| http | wasip2 drc | 17.9416 | 0.8870 | 0.1024 | 38.6 | 26716 | 0 |

## External V8 baseline

The nine eligible programs ran unchanged. Use one cold call and a separate
process with an initial call, one warmup and two steady calls. These short
runs establish a reproducible starting point. SciMark selects its own
loop counts to reach a minimum duration, so use its composite MFLOPS
score for throughput.

The [Node runner](../scripts/bench_wasm.mjs) preserves the first stdout
and masks printed times on each external call. The Python runner checks
every result with the pinned suite's normalization and expected text,
including its treatment of implementation labels, rates, ratios and
finite-difference error fields. This verifies the values exposed by
the upstream oracle. It does not check every generated FASTA byte or
independently validate each numerical kernel. The local suite always
compares exact stdout.

V8 scored **1,044.54 MFLOPS** on SciMark. The [external samples](../benchmarks/wasm/baseline/linux-x86_64-external.json)
record the score, normalized output digests and the two omissions.

| Case | Target | Cold ms | First run ms | Steady ms | Peak MiB | Module B | Host B |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| wasm/wasm_micro | wasm-gc | 207.5697 | 168.5544 | 117.6043 | 106.3 | 14157 | 946429 |
| scimark/scimark | wasm-gc | 13629.1948 | 13582.4967 | 13730.7607 | 139.8 | 55135 | 946429 |
| scimark/julia_micro | wasm-gc | 281.2399 | 246.0962 | 212.1418 | 91.8 | 33744 | 946429 |
| adbench/adbench | wasm-gc | 54.0527 | 17.4293 | 6.8692 | 85.4 | 162860 | 946429 |
| clbg/fasta | wasm-gc | 64.7957 | 27.8060 | 16.6261 | 82.8 | 23165 | 946429 |
| clbg/reverse_complement | wasm-gc | 88.1906 | 50.6302 | 33.6382 | 100.4 | 40290 | 946429 |
| clbg/k_nucleotide | wasm-gc | 1321.2098 | 1277.3087 | 1256.8281 | 168.9 | 54638 | 946429 |
| clbg/regex_redux | wasm-gc | 187.4507 | 142.4971 | 119.6296 | 116.7 | 37156 | 946429 |
| db-benchmark/db_benchmark | wasm-gc | 2912.9327 | 2838.8603 | 2655.8527 | 798.1 | 180345 | 946429 |

- `1brc` needs filesystem access and command-line arguments unavailable
  on the portable V8 host.
- Full `pidigits` (N = 10,000) exceeded 600 seconds in
  [ADR 0432](0432-wasmgc-clock-and-async.md). Skip it pending #807.
  Neither skipped program contributes a timing.
