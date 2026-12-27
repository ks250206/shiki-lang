# ADR 0446 — v0.13.0 final gate and measurements

2026-12-27 · #813 · [Full tables](../benchmarks/v013/final.md) · [Samples, counters and digests](../benchmarks/v013/final.json)

## Decision

Keep correctness, reproducibility, routing and structural limits in CI.
Report speed against Go separately. The integrated compiler passes the
fixed point and the structural checks. External 11 missed the 2.0–2.3×
goal at **3.90×**. LangArena missed both the ≤5× and zero-timeout goals.
It completed **47/50** at **12.65×** Go. #801 completed a different
47/50 at 14.23×. On the same 45 tasks the geometric mean fell from
12.77× to **12.30×**.

Count the functions in the captured Stage 2 Core request for
`compiler/main.shiki`. The [bootstrap](../scripts/selfhost_bootstrap.py)
uses the request already parsed by [capture](../scripts/selfhost_determinism.py).
The report records the count and review flag. A successful build with a
missing count cannot pass the check.

| Stage 2 Core functions | Bootstrap decision |
| --- | --- |
| 1–7,000 | Pass quietly |
| 7,001–7,500 | Warn and pass |
| 7,501–8,192 | Warn and require explicit review |
| 8,193 or more | Fail even with review |

For an intentional increase, review the generated specializations and
the remaining headroom first. Locally, set `SHIKI_CORE_GROWTH_REVIEWED=1`
for that invocation. In CI the repository variable `SHIKI_CORE_REVIEWED_SHA`
must match the complete commit SHA under test. A new SHA needs its own
review. The compiler limit in ADR 0265 and ADR 0296 remains 8,192.

For sustained WASI work, use Wasmtime `-C collector=copying`. The release
defaults are unchanged. On the same artifacts, dividing DRC by copying
steady time gives 8.04× and 8.11× for Map and 4.85× and 4.88× for the
database on Preview 1 and Preview 2 respectively. Measure startup
separately for short commands. [ADR 0435](0435-wasm-cross-target-benchmark-harness.md)
defines the original workload and collector comparison.

## Fixed point and verification

One release bootstrap, based on Wave 1 `635a6dcd`, produced **6,584**
Core functions, leaving 416 before the warning threshold and 1,608
before the compiler limit. No review override was set. Stage 2 and
Stage 3 matched in Core, object files and executable. Independent
`cmp` and SHA-256 checks confirmed the two 76,669,112-byte executables
were identical.

`cbbe2820a2874ecafafa7d3bd01791e025d4ad42b4d3469b81bc16d320ea88c2`

All four stages passed 16/16 LF conformance cases. The Stage 0 seed,
33 frozen files and workspace lockfile were unchanged. Provider ABI 1,
Host ABI 2 and Runtime and Slot ABI 4 are unchanged. The bootstrap
manifest's `host_abi` 1 names the separate compiler bridge described in
[ADR 0349](0349-host-provider-abi-v2.md).

The [Linux budgets](../benchmarks/regression/budgets.json) now track
six cases with changed counters. All 21 Linux `binary_bytes` budgets
start from the `shiki-native-check` artifact of PR #815, measured on
GitHub Actions `ubuntu-latest` with `cc (Ubuntu 15.2.0-16ubuntu1) 15.2.0`
and glibc 2.43. Its linked ELF files are about 32–41 KB larger than local
Wave 1 builds with the same C compiler and glibc. Each budget adds the
size change from Wave 1 to Wave 2 measured locally, plus 4 KiB. JSON
shrank by 3,912 bytes, so it keeps the CI size without a margin. The
Wave 2 sizes on `ubuntu-latest` are not measured yet. Windows and the
shared tolerances are unchanged.
The first check found one overrun. JSON frame initialization grew from
25,139,136 to 25,715,136 bytes (+2.29%) while frames fell from 107,344
to 105,344. This accepts higher initialization volume per frame. The new
check passed 21/21 outputs, 42/42 Core routes, zero fallbacks and both
diagnostics. The JSON report gives every changed counter as `[old, new]`.

| Case | Allocations, old → new | Retains, old → new | Releases, old → new |
| --- | ---: | ---: | ---: |
| `native/baseline/slots` | 2 (unchanged) | 2 → 1 | 4 → 3 |
| `native/value_adt` | 75,883 → 75,819 | 1,486,144 → 1,354,144 | 1,562,027 → 1,429,963 |
| `native/value_text` | 65,625 → 56,814 | 22,045 → 4,456 | 87,670 → 61,270 |
| `regression/containers` | 120,320 → 100,320 | 124,342 → 44,377 | 244,662 → 144,697 |
| `regression/text` | 53,785 → 45,785 | 91,564 → 68,673 | 145,349 → 114,458 |
| `regression/json` | 81,343 → 79,343 | 251,019 → 138,346 | 332,362 → 217,689 |

The Wasm gate verified 31 direct artifacts and both expected HTTP
refusals. The matrix reported zero problems across 613 inputs.
Native IR, JIT and AOT checks included the interactions between text
fusion, borrowed keys, row updates and loop specialization. The cache
test now measures the shared five-byte prefix independently. The
128 concatenations account for all 640 CoW bytes with row moves on.
Runtime checks included strict C99, ASan, UBSan, leak detection and TSan.

The Once fixture passed 100/100 release runs across targets using the
Rust frontend with five concurrent test processes, and 30/30 standalone
interpreter runs. In a separate Stage 2 run the Wasmtime process for
`--target wasm` was stopped at 120 seconds. This matches the symptom
reported in [ADR 0442](0442-string-concat-fusion-and-once-determinism.md).
That additional path remains unverified. It is outside the 16 bootstrap cases.

## Measurement conditions

The measured revision is `ee26c6bc8e45d5faea361cd4fb24d44f1de637de`.
The release CLI and compiler bridge matched the seed and the standalone
Stage 2 binary matched the fixed point. The machine ran Ubuntu 26.04.1
LTS, Linux 7.0.0-56-generic x86-64, glibc 2.43, AMD Ryzen 9 9955HX
(16 cores, 32 threads, 59.5 GiB visible RAM), Rust 1.101.0, GCC 15.2.0,
Go 1.27.5, Node 26.15.1 and Wasmtime 52.0.1.

The machine reported the `powersave` governor and a 2.50 GHz maximum.
The earlier reports do not establish a matched frequency. Both Go and
Shiki absolute times shifted. [ADR 0441](0441-native-abiv4-baseline-and-perf-attribution.md)
also measured concurrent work. Here all builds and tests outside the
harness ended before timing. Suites ran serially. Each task finished on
both sides before the next task started. Compare paired ratios alongside
absolute results. These runs cannot isolate the effect of any one pass.

### Native

The [#801 harness](../scripts/bench_v013.py) used CPUs 12–15 for external
programs. It checked the pinned outputs, alternated language order and
took the median of three process times after one warmup. Instrumented
counter runs were separate. Only 100,000 rows enter the 11-program mean.
The 1,000,000-row extension used seed 42 and compared full station output.
It took **1,288.737 ms vs 45.661 ms** (28.22×), compared with #801's
737.266 vs 25.984 ms (28.37×). The ratio barely moved. Database time
fell relative to Go from 3.97× to 2.69×, with allocations down from
6,000,583 to 3,000,426.

SciMark uses Go/Shiki MFLOPS since iteration counts depend on elapsed
time. The composite fell from 563.72 to **374.51 MFLOPS** and Go fell
from 2,672.98 to 1,547.94. The ratio improved from 4.74× to 4.13×.
LU narrowed from 28.57× to 7.51×. SparseMatMult widened from 6.84×
to 7.29×. CoW volume in the separately instrumented runs fell from
7,201,991,722 to 81,038,122 bytes. Those counts depend on run length.

LangArena used the pinned `run.js` and Go reference. Ordinary pairs
used CPUs 0 and 1, Matmul used CPUs 0–15. Each process had a 300 s
deadline including warmup. Completed ratios use one checksum-verified
internal time per language. Timeouts contribute only to the separate
process-time lower bound. The common set is the intersection of successful
pairs in this run and #801.

| Task | #801 Shiki s | Final Shiki s | Final Go s | #801 → final ratio |
| --- | ---: | ---: | ---: | ---: |
| Nbody | 43.816 | 34.158 | 1.780 | 42.79× → 19.19× |
| TextRaytracer | 90.253 | 148.905 | 1.966 | 90.43× → 75.74× |
| Binarytrees::Arena | 12.976 | 20.836 | 0.510 | 35.85× → 40.85× |
| CacheSimulation | timeout | 31.408 | 1.788 | — → 17.57× |
| Maze::Generator | timeout | 43.640 | 1.347 | — → 32.40× |
| NeuralNet | timeout | timeout | 2.230 | — |
| CSV::Parse | 183.404 | timeout | 2.948 | 101.67× → — |
| HuffDecode | 152.142 | timeout | 1.116 | 262.31× → — |

CSV and HuffDecode prevent an exact internal mean for the original
47. On that set the process wall-time ratio was 14.81× in #801 and is
at least 14.11× here. Across all 50 the lower bound is 14.98×, compared
with 17.45× in #801. A lower bound alone cannot establish an improvement.
TextRaytracer took longer despite a smaller ratio. Nbody improved on
both measures.

Ratios widened on GameOfLife (72.13× → 112.52×), Maze::AStar
(10.10× → 15.40×) and Graph::AStar (52.13× → 62.00×). A supplementary
comparison ran the Wave 1 base `635a6dcd` and final builds together on
the same host at the 2.50 GHz cap, then swapped cores. Up to eight
processes ran at once, each on its own two cores.

| Task | Runs per build | Wave 1 s | Final s | Change |
| --- | ---: | ---: | ---: | ---: |
| GameOfLife | 2 | 87.07 | 81.50 | −6.4% |
| Maze::AStar | 2 | 67.60 | 68.53 | +1.4% |
| Graph::AStar | 3 | 208.70 | 225.69 | +8.1% |

These are mean internal times. Wave 2 does not explain the wider ratios
on GameOfLife and Maze::AStar. They are consistent with different
measurement conditions, including the frequency cap. #801 measured an
earlier revision, so this does not isolate the frequency effect.
Graph::AStar is a Wave 2 regression. Every final run was slower than
every Wave 1 run. Its cause is not identified yet.

The same comparison ran three serial samples of external programs after
one warmup. SciMark rose from 322.76 to 375.70 MFLOPS and LU from 69.80
to 275.93. Database time fell from 1,712.9 to 1,215.6 ms and 1BRC with
1,000,000 rows from 1,370.1 to 1,276.7 ms. SparseMatMult fell from
321.43 to 301.10 MFLOPS.

### Wasm

All 70 local rows passed. Each of three alternating rounds measured a
cold process, first call and 20 steady calls after 10 warmups. WASI used
`-C cache=n` with both collectors. V8 timed the portable host call
including output. The clock drivers timed the kernel before printing
on Native and WASI. Go and JS have independent references for four cases.
See the [tables](../benchmarks/v013/final.md) for every baseline and
final steady median. V8 improved from 1.847 to 0.276 ms on `tak`,
4.303 to 1.972 ms on `map`, 6.679 to 0.124 ms on `bigint` and 1.147 to
0.768 ms on `db`. The WASI steady times increased on all four, as did
the independent Go and JS times.

The external V8 harness verified ten programs against the pinned
normalizer. It used one round with one warmup and two steady calls.
1BRC requires filesystem access and arguments. SciMark scored 541.60
MFLOPS against #802's 1,044.54. The external `pidigits` completed in
10.267 s steady. #802 omitted this case after a prior timeout.
The external oracle only checks the exposed first and last digits.

The [supplement](../scripts/bench_v013_pidigits.py) uses the synchronous
fixture from [ADR 0440](0440-wasmgc-exact-bigint.md) at 10,000 digits,
the pinned Go spigot with a full-output wrapper and an independent JS
BigInt implementation. Each target ran three cold processes, reversing
order in the middle round, with a 300 s limit per process. Each stdout
matched the published SHA-256 including the final LF. These medians include
startup and are separate from the external steady measurements.

| Cold pidigits | WasmGC | P1 copying | P2 copying | Native | Go | JS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Median ms | 10,373.952 | 66,354.911 | 66,196.783 | 2,574.746 | 2,614.806 | 10,764.510 |

## Reproduction

Use a clean work directory `$W` containing LangArena at `d16f6f6`
and benchmarks-shiki at `5c9e6c6`. Use the pinned toolchains above and
install the Rust `wasm32-wasip1` target. Run each command to completion.

```sh
P=target/v013-wave2-proof
mkdir -p "$P"
python3 -B scripts/candidate.py --export-wasi-dir "$P/wasi"
cargo build --locked --release -p shiki-providers -p shiki-host-providers
python3 -B scripts/selfhost_bootstrap.py --release --report "$P/report.json" \
  --keep-stage1 "$P/stage1" --keep-stage2-standalone "$P/standalone" \
  --keep-stage2-artifacts "$P/artifacts" --keep-stage3 "$P/stage3"
cmp "$P/standalone/stage2" "$P/stage3"
sha256sum "$P/standalone/stage2" "$P/stage3"
export SHIKI_STAGE2_BIN="$PWD/$P/standalone/stage2"
export LD_LIBRARY_PATH="$PWD/$P/standalone${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CARGO_BUILD_JOBS=8 RAYON_NUM_THREADS=4 SHIKI_DATA_THREADS=4
ulimit -s 65536
python3 -B scripts/bench_regression.py check --json "$P/reg-final.json"
python3 -B scripts/bench_wasm.py --check --json "$P/wasm.json"
python3 -B scripts/bench_v013.py external --work "$W" --stage2 "$SHIKI_STAGE2_BIN"
python3 -B scripts/bench_wasm_cross.py --json "$P/cross.json"
python3 -B scripts/bench_wasm_cross.py --external "$W/benchmarks-shiki" --json "$P/v8.json"
python3 -B scripts/bench_v013_pidigits.py --external "$W/benchmarks-shiki" --json "$P/pi.json"
python3 -B scripts/bench_v013.py arena-serial --work "$W" --stage2 "$SHIKI_STAGE2_BIN"
```
