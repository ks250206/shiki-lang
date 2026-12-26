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

The size gate checks 31 direct publications and the two expected HTTP
refusals. Refresh only the old `numeric` WasmGC limit alongside the new
budgets. The pinned base already contains the arithmetic NaN helper from
`640e6ca5`. It adds 5 type bytes, 1 function byte and 79 code bytes
(1,092 → 1,177 total). The tolerance and direct module ceiling are unchanged.

## Measurement protocol

- Use the release CLI with standalone Stage 2, `--pipeline core --no-cache`
  and `--release` for native executables. Time execution separately from
  builds. The runner checks direct Wasm publication and component type.
- Each round visits the targets in alternating order. **Cold** is a fresh
  process through exit for a single invocation. It includes the loader,
  compilation and instantiation on Wasm. Wasmtime uses `-C cache=n`.
  **First run** is the first call within a process. **Steady** pools the
  repeated calls after the first call and warmup. Report medians in ms.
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
Compiler revision `f9026036`. Use a clean checkout of
[benchmarks-shiki at 5c9e6c6](https://github.com/ks250206/benchmarks-shiki/tree/5c9e6c6)
for the external run.

```sh
export CARGO_BUILD_JOBS=8 RAYON_NUM_THREADS=4 SHIKI_DATA_THREADS=4
python3 -B scripts/bench_wasm.py --check
python3 -B scripts/bench_wasm_cross.py --rounds 3 --warmup 2 --iterations 5 \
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
show the clearest difference. The numeric loop changes by less than 2%.
For short commands, startup can reverse the result. For example, Preview
1 `tak` took 5.50 ms cold with DRC and 6.84 ms with copying. In contrast,
Preview 1 `db` also reduced peak RSS from 97.8 to 81.2 MiB with copying.
Small differences on this shared machine need more runs before drawing
conclusions.

| Case | wasm copying | wasm drc | Ratio | wasip2 copying | wasip2 drc | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| hello | 0.00109 | 0.00088 | 0.81× | 0.00110 | 0.00111 | 1.01× |
| numeric | 0.78250 | 0.77975 | 1.00× | 0.78703 | 0.77629 | 0.99× |
| strings | 0.08478 | 0.26151 | 3.08× | 0.08497 | 0.25470 | 3.00× |
| adt | 0.20694 | 4.16797 | 20.14× | 0.20445 | 4.27782 | 20.92× |
| tak | 0.32983 | 0.32974 | 1.00× | 0.32826 | 0.36945 | 1.13× |
| map | 2.59042 | 20.76798 | 8.02× | 2.63263 | 21.15552 | 8.04× |
| bigint | 0.54013 | 1.67458 | 3.10× | 0.54196 | 1.72613 | 3.18× |
| db | 0.69488 | 3.53864 | 5.09× | 0.71166 | 3.43829 | 4.83× |
| async_direct | 0.86174 | 0.83229 | 0.97× | 0.83178 | 0.89102 | 1.07× |
| async_tasks | 0.00374 | 0.00452 | 1.21× | 0.00466 | 0.00546 | 1.17× |
| http | — | — | — | 0.06261 | 0.06301 | 1.01× |

## Cross-target baseline

All 70 rows passed output checks. The four new cases have eight rows each,
including both collectors for each WASI target. The remaining commands
have no Go or JS reference. The [raw samples](../benchmarks/wasm/baseline/linux-x86_64-cross.json)
include environment, tool and input digests, three cold and first-run
observations per row and 15 steady observations per row.

| Case | Target | Cold ms | First run ms | Steady ms | Peak MiB | Module B | Host B |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| hello | wasm-gc | 37.7026 | 0.2125 | 0.0055 | 70.5 | 456 | 946429 |
| hello | wasm copying | 5.4354 | 0.0359 | 0.0011 | 32.6 | 4401 | 0 |
| hello | wasm drc | 4.4722 | 0.0305 | 0.0009 | 32.8 | 4401 | 0 |
| hello | wasip2 copying | 6.6714 | 0.0341 | 0.0011 | 34.9 | 9719 | 0 |
| hello | wasip2 drc | 7.2071 | 0.0356 | 0.0011 | 34.5 | 9719 | 0 |
| hello | native | 0.5830 | 0.0236 | 0.0005 | 2.2 | 556632 | 0 |
| numeric | wasm-gc | 42.1567 | 2.2061 | 0.7862 | 72.5 | 1177 | 946429 |
| numeric | wasm copying | 6.8393 | 0.7923 | 0.7825 | 33.2 | 6982 | 0 |
| numeric | wasm drc | 5.9133 | 0.7741 | 0.7797 | 33.3 | 6982 | 0 |
| numeric | wasip2 copying | 7.1435 | 0.7962 | 0.7870 | 35.3 | 12300 | 0 |
| numeric | wasip2 drc | 6.8142 | 0.7782 | 0.7763 | 35.5 | 12300 | 0 |
| numeric | native | 1.3837 | 0.9400 | 0.9356 | 2.4 | 564864 | 0 |
| strings | wasm-gc | 38.2661 | 1.5217 | 0.2831 | 72.0 | 7380 | 946429 |
| strings | wasm copying | 8.3445 | 0.1156 | 0.0848 | 36.2 | 21441 | 0 |
| strings | wasm drc | 7.9024 | 0.2158 | 0.2615 | 35.6 | 21441 | 0 |
| strings | wasip2 copying | 10.2913 | 0.1158 | 0.0850 | 38.4 | 26760 | 0 |
| strings | wasip2 drc | 9.7402 | 0.2248 | 0.2547 | 37.3 | 26760 | 0 |
| strings | native | 0.7239 | 0.2634 | 0.2251 | 2.7 | 589752 | 0 |
| adt | wasm-gc | 33.7233 | 1.6015 | 0.4530 | 73.8 | 9536 | 946429 |
| adt | wasm copying | 10.5823 | 0.5269 | 0.2069 | 38.5 | 30837 | 0 |
| adt | wasm drc | 15.2778 | 3.9884 | 4.1680 | 38.2 | 30837 | 0 |
| adt | wasip2 copying | 10.8485 | 0.5206 | 0.2045 | 40.4 | 36156 | 0 |
| adt | wasip2 drc | 17.0892 | 4.1887 | 4.2778 | 40.4 | 36156 | 0 |
| adt | native | 3.0124 | 2.4583 | 2.2961 | 3.4 | 581352 | 0 |
| tak | wasm-gc | 38.2049 | 2.6918 | 1.8459 | 72.4 | 1198 | 946429 |
| tak | wasm copying | 6.8357 | 0.3525 | 0.3298 | 33.2 | 6991 | 0 |
| tak | wasm drc | 5.5046 | 0.3364 | 0.3297 | 33.8 | 6991 | 0 |
| tak | wasip2 copying | 7.0117 | 0.3300 | 0.3283 | 35.0 | 12309 | 0 |
| tak | wasip2 drc | 6.8110 | 0.3711 | 0.3695 | 35.1 | 12309 | 0 |
| tak | native | 0.6411 | 0.2125 | 0.2099 | 2.5 | 564896 | 0 |
| tak | go | 1.0281 | 0.0604 | 0.0591 | 2.3 | 2607316 | 0 |
| tak | js | 14.5887 | 0.3479 | 0.1217 | 61.1 | 1460 | 0 |
| map | wasm-gc | 45.4502 | 7.6954 | 4.4504 | 75.4 | 10261 | 946429 |
| map | wasm copying | 13.5715 | 2.9751 | 2.5904 | 37.0 | 28331 | 0 |
| map | wasm drc | 37.5664 | 21.0541 | 20.7680 | 39.4 | 28331 | 0 |
| map | wasip2 copying | 14.3933 | 2.9622 | 2.6326 | 39.4 | 33650 | 0 |
| map | wasip2 drc | 39.7796 | 22.0198 | 21.1555 | 41.5 | 33650 | 0 |
| map | native | 1.6382 | 1.1496 | 1.1155 | 2.4 | 593960 | 0 |
| map | go | 0.9882 | 0.0802 | 0.0704 | 2.3 | 2607316 | 0 |
| map | js | 13.6731 | 0.2847 | 0.0899 | 55.5 | 1460 | 0 |
| bigint | wasm-gc | 44.9923 | 10.4655 | 6.8583 | 76.3 | 16995 | 946429 |
| bigint | wasm copying | 75.5810 | 0.5886 | 0.5401 | 53.5 | 448463 | 0 |
| bigint | wasm drc | 76.7074 | 1.7748 | 1.6746 | 55.6 | 448463 | 0 |
| bigint | wasip2 copying | 74.8880 | 0.5887 | 0.5420 | 55.4 | 453782 | 0 |
| bigint | wasip2 drc | 79.7260 | 1.8562 | 1.7261 | 58.1 | 453782 | 0 |
| bigint | native | 0.9748 | 0.3708 | 0.3157 | 3.2 | 5749776 | 0 |
| bigint | go | 0.9821 | 0.0261 | 0.0057 | 2.3 | 2607316 | 0 |
| bigint | js | 12.8453 | 0.0779 | 0.0281 | 55.4 | 1460 | 0 |
| db | wasm-gc | 43.0409 | 4.5534 | 1.4740 | 75.1 | 136653 | 946429 |
| db | wasm copying | 137.1580 | 1.0227 | 0.6949 | 81.2 | 383299 | 0 |
| db | wasm drc | 169.3460 | 3.3544 | 3.5386 | 97.8 | 383299 | 0 |
| db | wasip2 copying | 120.9446 | 1.0333 | 0.7117 | 82.2 | 388618 | 0 |
| db | wasip2 drc | 173.8002 | 3.4274 | 3.4383 | 97.2 | 388618 | 0 |
| db | native | 1.0704 | 0.5363 | 0.4571 | 3.2 | 1034360 | 0 |
| db | go | 0.9265 | 0.0432 | 0.0280 | 2.3 | 2607316 | 0 |
| db | js | 16.9818 | 1.2017 | 0.3945 | 57.5 | 1460 | 0 |
| async_direct | wasm-gc | 38.4727 | 3.7636 | 2.6203 | 71.5 | 1127 | 946429 |
| async_direct | wasm copying | 8.0488 | 0.8647 | 0.8617 | 33.3 | 7097 | 0 |
| async_direct | wasm drc | 6.3276 | 0.8193 | 0.8323 | 33.6 | 7097 | 0 |
| async_direct | wasip2 copying | 7.4119 | 0.8304 | 0.8318 | 35.3 | 12415 | 0 |
| async_direct | wasip2 drc | 7.1872 | 0.8850 | 0.8910 | 35.1 | 12415 | 0 |
| async_direct | native | 1.0194 | 0.5738 | 0.5715 | 2.4 | 564928 | 0 |
| async_tasks | wasm-gc | 61.3024 | 27.6499 | 25.6075 | 71.8 | 12947 | 946429 |
| async_tasks | wasm copying | 16.3301 | 0.0435 | 0.0037 | 39.2 | 38183 | 0 |
| async_tasks | wasm drc | 26.2559 | 0.0490 | 0.0045 | 42.7 | 38183 | 0 |
| async_tasks | wasip2 copying | 16.3068 | 0.0480 | 0.0047 | 40.7 | 43502 | 0 |
| async_tasks | wasip2 drc | 27.0767 | 0.0467 | 0.0055 | 44.3 | 43502 | 0 |
| async_tasks | native | 26.3469 | 25.2047 | 25.7925 | 3.5 | 5721712 | 0 |
| http | wasip2 copying | 14.9009 | 0.5668 | 0.0626 | 38.6 | 26716 | 0 |
| http | wasip2 drc | 12.5094 | 0.6247 | 0.0630 | 38.1 | 26716 | 0 |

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
