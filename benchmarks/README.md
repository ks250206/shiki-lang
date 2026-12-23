# Benchmarks

**English** · [日本語](README.ja.md)

One harness, [`scripts/bench_regression.py`](../scripts/bench_regression.py), answers two different questions about Stage 2 Native Core:

| | `check` | `record` |
| --- | --- | --- |
| Question | Does it still take the right route, print the right answer and do the same amount of work? | How long does it take, and how much memory? |
| Runs | on every pull request | weekly, or by hand |
| Decides on | routes, output, diagnostics, counters and sizes | medians of interleaved runs |
| Reads a clock | never, except to end a hung process | yes |
| Can fail because the machine is busy | no | no: it reports "inconclusive" |

The rules and their reasons are in [ADR 0369](../specification/0369-phase14-benchmark-and-regression-policy.md). The first measurement is in [`regression/results/windows-x86_64.md`](regression/results/windows-x86_64.md), and the same compiler with the Phase 14 passes switched off in [`windows-x86_64-passes.md`](regression/results/windows-x86_64-passes.md).

## Running

```sh
cargo build --release --locked -p shiki-cli
# Only for the cases that are measured, not gated: LangArena and the web server link these.
cargo build --release --locked -p shiki-providers -p shiki-host-providers
python3 scripts/selfhost_bootstrap.py --release --report target/bootstrap.json \
  --keep-stage2-standalone target/selfhost-bootstrap/standalone
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2 SHIKI_DATA_THREADS=2

# The gate
python3 -B scripts/bench_regression.py check --json target/check.json

# Everything that this machine can measure
python3 -B scripts/bench_regression.py record --json target/record.json --markdown target/record.md

# Against an earlier revision, in the same run
python3 -B scripts/bench_regression.py record --baseline-cli OLD/shiki --baseline-stage2 OLD/stage2 \
  --baseline-revision SHA --fail-on-regression

# What single passes contribute, alone and together
python3 -B scripts/bench_regression.py record --case native/ --without slot-compression \
  --without slot-sync,value-ops --without slot-compression,composite-calls,slot-sync,value-ops,reuse
```

On Windows use `python` and `stage2.exe`. A CLI with an embedded Stage 2 works without `SHIKI_STAGE2_BIN`. `--case` selects by name or group, and in `record` also `cli-check`, `self-build` and `web`. `check` works on three cases at a time (`--jobs`), which cannot change its answer. `record` runs one thing at a time, so do not run anything else beside it. On a CPU with fast and slow cores, `--cpus 0-15` keeps the runs on the fast ones.

## Cases

[`regression/suite.json`](regression/suite.json) lists them. It reuses the programs and expected outputs of the existing suites and adds a few for what had none.

| Group | Covers | In the gate |
| --- | --- | --- |
| baseline | slots, arrays, ADTs and `par_map` of #598 | yes |
| direct calls, fixed ADT, SROA, reuse, values | #606, #609–#611, #615–#617 | yes |
| SIMD | the scalar loop of [`simd/`](simd). Programs with `Simd[T, N]` do not take the Core route (#652) | yes |
| practical | iterators and sorts (#658), nested updates (#659), text (#660), typed JSON (#661) | yes |
| diagnostics | one trap and one type error, with exact text and exit status | yes |
| arrays, collections | the larger workloads of `bench_arrays.py` and `bench_collections.py` | measured only |
| LangArena | all 50 tasks with `test.js`, a **reduced** input | measured only |
| web | `/plaintext` and `/json` of a native server | measured only |

To add a case, write the source and its exact output to `suite.json`, take the output from the interpreter or another program and never from the native build, and run `update-budgets`.

## The gate

`check` gives four separate verdicts. One of them never stands in for another.

- **routes** ([#591](https://github.com/ks250206/shiki-lang/issues/591)): `--pipeline core` and `auto` both leave exactly one trace record with `frontend == stage2` and `actualRoute == core`, no fallback happens, and both build the same executable. A missing record is a failure, not a pass.
- **output**: every program prints its expected output and ends in time.
- **diagnostics**: message, position, code and exit status are exact.
- **structure**: allocations, retains, copies, Slot traffic, frame bytes, executable size and the number of Core functions (Stage 2 instances) stay within the budget. All allocations are freed.

[`regression/budgets.json`](regression/budgets.json) has fixed numbers for each platform. A limit is the budget plus 1%, or 16 for counts and 4 KiB for bytes if that is more. Small increases therefore cannot add up over several pull requests. The counted executable runs twice. Both runs have to succeed, and a counter that differs between them is a failure too. Only the programs under `scheduled` in `suite.json`, which compute on several threads, are held to the metrics that do not depend on the schedule.

`--allow-missing-budget` accepts a platform that has no entry yet, or a missing file. It covers nothing else: a file that is damaged or incomplete, or that contains `null` or `NaN` where a number belongs, stops `check` with an error.

### When it fails

| Kind | Meaning | First step |
| --- | --- | --- |
| `route_missing` | no trace, or more than one | Look for a crash of the build, then for a second writer of `SHIKI_PIPELINE_TRACE` |
| `fallback`, `route_refused`, `wrong_frontend` | Stage 2 did not build or check the program | Read the reason. This is a coverage bug for #591, whatever the speed |
| `route_difference` | `core` and `auto` built different files | Compare both builds with `--save-temps` |
| `output_mismatch`, `execution_failed`, `diagnostic_mismatch` | wrong result | Run the interpreter. Ignore every number until this is fixed |
| `timeout` | a build or run passed `--timeout` | Run it alone. A program that is quadratic again often ends here |
| `leak` | `alloc_count` differs from `free_count` | See [ADR 0348](../specification/0348-liveness-and-ownership.md) |
| `structure_regression` | more work than the budget allows | See the next table |
| `unstable` | a counter differs between two runs of one executable | Look for a dependence on time, addresses or threads. Add the program to `scheduled` only if it uses threads on purpose |
| `missing_metric` | a counter or time is gone or invalid | Look at `native_counts` in the runtime |
| `no_budget`, `stale_budget` | the case or its source is new | Run `update-budgets` |
| `request_errors` (`record`) | the web server gave a wrong answer or none under load | Read the detail for the endpoint and the phase. All numbers of that compiler are dropped |
| `invalid_sample` (`record`) | a time or size of zero | Look at `native_measure.py`. Such a value was not measured |
| `check_failed` (`record`) | `shiki check` rejected the compiler | Read the message. A baseline may be too old for the current sources |
| `no_fixed_point` (`record`) | Stage 2 did not reproduce itself | Check that `--stage2` was built from the checked-out sources |

| Metric that grew | Look at | Switch off to compare |
| --- | --- | --- |
| `frame_init_bytes` | Slot assignment (#609) | `SHIKI_OPT_DISABLE=slot-compression` |
| `frame_count` | frameless calls (#610) | `SHIKI_OPT_DISABLE=composite-calls` |
| `opcode_count`, `sync_count`, `reload_count` | dispatch and Slot traffic (#611) | `SHIKI_NATIVE_OPT_DISABLE=value-ops,slot-sync` |
| `alloc_count` | SROA (#615), reuse (#617), iterators (#658), JSON (#661) | `SHIKI_OPT_DISABLE=escape-analysis` or `reuse`. Iterators and JSON are lowered directly and have no switch |
| `requests` without `alloc_count` | single allocation of fixed ADTs (#606) | none |
| `retain_count`, `release_count` | borrow analysis (#616) | `SHIKI_OPT_DISABLE=rc-elision` |
| `cow_count`, `cow_bytes`, `copy_bytes` | moves out of containers (#659), text (#660) | `SHIKI_OPT_DISABLE=rc-elision` for containers. Text has no switch |
| `core_functions` | new instances in `std` or the lowering | `shiki build X --pipeline core --save-temps DIR`, then compare `DIR/core.txt` |
| `binary_bytes` only | the C runtime or the C compiler | the `cc` in the report and in `budgets.json` |

If a pass explains the change, the metric returns to the old value with the pass switched off in both versions. Otherwise bisect with `check --case NAME`: it needs one run per commit, because nothing in it is noise.

An intended increase is accepted with `update-budgets`. Give the reason and the diff of `budgets.json` in the pull request.

## Measurements

`record` first runs the same probes as the gate. If one compiler fails the probe of a case, the case has no times and no verdict. Then:

- Every compiler ("arm") builds its own executable. `control` is the current compiler a second time, so the report shows how much two identical arms differ.
- Each round runs all arms once, and the order rotates. Verdicts use the ratio within a round, so a slow minute hits all arms alike.
- A regression needs a median ratio beyond the threshold and a 95% interval that excludes 1. The threshold is 5% or twice the bound of the control, whichever is larger. If the control differs by more than 15%, the result is "inconclusive", however small the difference is.
- A case that looks slower is built and measured again. It counts only if both runs agree.

One table holds one kind of measurement. The harness refuses to compare series that differ in kind, unit, input, target, route, threads, cache or input size:

| Kind | Contains |
| --- | --- |
| `aot-run` | `main` of the executable |
| `aot-process` | the whole process, and its peak memory |
| `build-cold`, `build-warm` | `shiki build` with an empty cache, and again |
| `cli-check` | `shiki check compiler/main.shiki`, without code generation. The cache has to show that Stage 2 finished it |
| `self-build` | Stage 2 compiles Stage 3 as `selfhost_bootstrap.py --release` does. Both must be identical |
| `web` | requests per second, p50, p99 and error rate |

The server has to answer six requests exactly right before any load. During the warmup and the load every answer is compared. One wrong answer fails the run, and that compiler gets no numbers. The load generator is written in Python and is itself the limit at high rates, so compare its numbers only with each other. For absolute numbers use wrk with [`bench_web.py`](../scripts/bench_web.py).

`compare OLD.json NEW.json` reads two reports. Structure is exact, so any increase fails. A different time only tells you to measure again with `--baseline-cli`: two runs on different days prove nothing.

What a report does not contain is listed under "Not measured", with the reason.

## CI

The jobs below are not wired up yet. Add the first two steps to the `scope` and `selfhost-bootstrap` jobs of `ci.yml`, and the last block as `.github/workflows/native-perf.yml`.

```yaml
      # ci.yml, job `scope`
      - run: python3 -B scripts/test_bench_regression.py

      # ci.yml, job `selfhost-bootstrap`, after "Verify Stage 2 native routes and outputs"
      - name: Check native routes, output and structural budgets
        env:
          SHIKI_STAGE2_BIN: ${{ github.workspace }}/target/selfhost-bootstrap/standalone/stage2
          SHIKI_DATA_THREADS: 2
        run: |
          mkdir -p target/native-perf
          # Remove --allow-missing-budget once budgets.json has linux-x86_64.
          python3 -B scripts/bench_regression.py check --allow-missing-budget --json target/native-perf/check.json
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7
        if: always()
        with:
          name: shiki-native-check
          path: target/native-perf/check.json
          if-no-files-found: ignore
```

`budgets.json` only has the platform it was measured on. For Linux, download `check.json` of the first run, then:

```sh
python3 -B scripts/bench_regression.py update-budgets --report check.json
```

```yaml
# .github/workflows/native-perf.yml
name: Native timing
# Times never decide a pull request. The routes, output and structure are checked in ci.yml.
on:
  schedule:
    - cron: '47 18 * * 6'
  workflow_dispatch:
    inputs:
      baseline:
        description: Commit to compare with
        default: HEAD~20

permissions:
  contents: read

concurrency:
  group: native-perf

jobs:
  measure:
    runs-on: ubuntu-latest
    timeout-minutes: 180
    env:
      SHIKI_DATA_THREADS: 2
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7
        with:
          fetch-depth: 0
      - run: rustup toolchain install stable --profile minimal
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
        with:
          cache-bin: false
      - name: Build both compilers
        env:
          BASELINE: ${{ inputs.baseline || 'HEAD~20' }}
        run: |
          git worktree add ../baseline "$(git rev-parse --verify "$BASELINE^{commit}")"
          for tree in . ../baseline; do
            # LangArena and the web server link the provider archives next to their compiler.
            (cd "$tree" && cargo build --release --locked -p shiki-providers -p shiki-host-providers &&
              python3 scripts/selfhost_bootstrap.py --release --report target/bootstrap.json \
                --keep-stage2-standalone target/selfhost-bootstrap/standalone)
          done
      - name: Measure
        env:
          SHIKI_STAGE2_BIN: ${{ github.workspace }}/target/selfhost-bootstrap/standalone/stage2
        run: |
          python3 -B scripts/bench_regression.py record --fail-on-regression \
            --baseline-cli ../baseline/target/release/shiki \
            --baseline-stage2 ../baseline/target/selfhost-bootstrap/standalone/stage2 \
            --baseline-revision "$(git -C ../baseline rev-parse HEAD)" \
            --json target/native-perf/record.json --markdown target/native-perf/record.md
      - if: always()
        run: cat target/native-perf/record.md >> "$GITHUB_STEP_SUMMARY" || true
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7
        if: always()
        with:
          name: shiki-native-perf
          path: target/native-perf
          if-no-files-found: ignore
          retention-days: 90
```

A failed weekly run does not block anything. Open an issue with the report, name the case and the first slow commit, and link the issue of the optimization (`issues` in `suite.json`).

## Other harnesses

| Script | Measures |
| --- | --- |
| [`bench_external.py`](../scripts/bench_external.py) | 12 programs against Go and CPython, `run.js` of LangArena ([Phase 12](native/phase-12.md)) |
| [`bench_web.py`](../scripts/bench_web.py) | TechEmpower endpoints with wrk |
| [`bench_wasm.py`](../scripts/bench_wasm.py) | WasmGC and WASI ([its own gate](wasm/README.md)) |
| [`bench_tensor.py`](../scripts/bench_tensor.py), [`bench_parallel.py`](../scripts/bench_parallel.py) | Tensor kernels, thread scheduling |
| [`bench_stage2_native.py`](../scripts/bench_stage2_native.py) | one manifest of programs, the building block of this harness |

## Self-tests

```sh
python3 -B scripts/test_bench_regression.py
SHIKI_BENCH_REGRESSION_CLI=target/release/shiki python3 -B scripts/test_bench_regression.py Live
```

The first command needs no compiler. It feeds the harness a missing route, a fallback, a wrong output, a wrong unit, a hung build and program, a leak, a program that allocates more, one that is 30% slower, a second run that crashes, damaged budgets and a compiler that crashes after a correct message, and requires each to be reported by name. The second repeats the important ones with a real compiler.
