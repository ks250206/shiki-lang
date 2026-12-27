# Wasm size, startup and speed

**English** · [日本語](README.ja.md)

This suite records what Stage 2 generates for `wasm-gc`, `wasm` (WASI Preview 1) and `wasip2`. Sizes, routes and output are checked on every pull request that builds Stage 2. Times are only recorded, in a weekly run. It covers [#651](https://github.com/ks250206/shiki-lang/issues/651). [ADR 0372](../../specification/0372-wasm-gc-and-size-optimizations.md) describes the optimizations of [#652](https://github.com/ks250206/shiki-lang/issues/652).

- [`budgets.json`](budgets.json): the expected route, events and section sizes of every case on every target.
- [`baseline/macos-arm64.md`](baseline/macos-arm64.md): the first measurement, with all raw samples in the [JSON file](baseline/macos-arm64.json).

## Cases

| Case | Area | `wasm-gc` | `wasm` | `wasip2` |
| --- | --- | --- | --- | --- |
| `hello` | smallest program | direct | direct | direct |
| `numeric` | `F64` and checked `Int` loop | direct | direct | direct |
| `strings` | build, split and scan text | direct | direct | direct |
| `adt` | recursive enums and matching | direct | direct | direct |
| `tak` | recursive calls | direct | direct | direct |
| `map` | insert, lookup and update | direct | direct | direct |
| `bigint` | multiply-add with std.exact.BigInt | direct | direct | direct |
| `db` | std.data inner join and grouped sum | direct | direct | direct |
| `async_direct` | `await` without suspension | direct | direct | direct |
| `async_tasks` | `Task.join`, `sleep`, `timeout`, `defer` | direct | direct | direct |
| `http` | request handler | refused | refused by design | direct |

“Direct” means Stage 2 published the module. On `wasm-gc` the Node harness grants `async` and `clock` and awaits `host.main()` for each sample. The sleep and timeout in `async_tasks` use host timers. Its output must match the interpreter in argument order.

`http` on `wasip2` is a `wasi:http` proxy component. [#649](https://github.com/ks250206/shiki-lang/issues/649) will let other tasks, deadlines and cancellation progress while it waits. Preview 1 has no network, and the `wasm-gc` JavaScript host has no request handler.

A gap is part of the expectation. `budgets.json` pins the exit code, diagnostic code, artifact and events of `core` and `auto`, and every rejection of Stage 2 and the host with its code, phase, reason and position. If any of them changes, or the gap closes, the check fails until the file records the new state.

## Running

Build a CLI with Stage 2 embedded. Put Node 24 or later and Wasmtime 51 on `PATH`.

```sh
python3 scripts/selfhost_bootstrap.py --release --keep-stage2 target/stage2
python3 scripts/candidate.py --export-wasi-dir target/wasi
cargo build --release --locked -p shiki-providers -p shiki-host-providers
SHIKI_STAGE2_DIR=$PWD/target/stage2 SHIKI_PROVIDERS_DIR=$PWD/target \
  cargo build --release --locked -p shiki-cli --bin shiki

python3 -B scripts/bench_wasm.py --check
python3 -B scripts/bench_wasm.py --json wasm.json --markdown wasm.md
```

`SHIKI_STAGE2_BIN` with a standalone Stage 2 also works. A development build without Stage 2 is refused. `--case` limits the cases, and `--compare old.json` adds the change from an earlier report. Reports from another operating system, CPU, engine version or setting are declared incompatible. Another system release, a missing case or a different number of samples is listed with the comparison.

## Cross-target measurements

Use the same CLI as above, plus Go, a C compiler and GNU time at `/usr/bin/time` on Linux. WASI `bigint` needs the exact-domain provider. The runner probes Wasmtime with `-C collector=copying` and `drc` and reports the reason for any unavailable setting.

```sh
python3 -B scripts/bench_wasm_cross.py --json target/cross.json --markdown target/cross.md
python3 -B scripts/bench_wasm_cross.py --case tak --case map --case bigint --case db
# benchmarks-shiki @ 5c9e6c6
python3 -B scripts/bench_wasm_cross.py --external ../benchmarks-shiki \
  --rounds 1 --warmup 1 --iterations 2 --json target/external.json
```

The four new cases also check [Go and JS references](references/) against the interpreter. External mode checks every V8 call using the clean pinned checkout’s normalizer and expected files. It runs `pidigits` at 10,000 digits ([ADR 0440](../../specification/0440-wasmgc-exact-bigint.md)) and skips `1brc` because it needs filesystem access.

The local suite defaults to three rounds with 10 warmups after the first call and 20 measured repeats. External mode defaults to one round, one warmup and two repeats. The report separates median cold, first-run and steady times, peak RSS, module bytes and host bytes. See [ADR 0435](../../specification/0435-wasm-cross-target-benchmark-harness.md) for measurement boundaries, results and collector guidance.

## The check

`--check` fails if one of these does not hold:

- `budgets.json` itself is valid: known fields, types and ranges, possible routes, and sections that add up. A damaged file fails before the first build.
- Each build left exactly one route record. It obeys [ADR 0262](../../specification/0262-pipeline-route-accounting-and-fallback-detection.md) (names, order and origin of the events, reasons and positions, adapter and `world`, permission to fall back) and matches `budgets.json`, for both `core` and `auto`.
- The build did what its record says. A success exits with 0, prints nothing to standard error and leaves one file. A refusal exits with 1, prints one diagnostic and leaves none. A crash is no refusal.
- Stage 2 compiled the program, and `core` and `auto` built the same bytes. They may differ only where `auto` falls back after the same rejections.
- The file is a component for `wasip2` and a core module for the other targets. Wasmtime runs either, so the output cannot tell.
- The file is not the bundled interpreter. This is read from the file itself, not from the record: the runner exports `SHIKI_BUNDLE`, and direct output stays below `maxDirectBytes` (1 MiB).
- Standard output equals the interpreter's. For `http`, `wasmtime serve` has to answer two requests as the interpreter's call of `handle` does, and may print nothing but its address.
- The total and each section stay within the limit.
- All cases, targets and budget entries exist, and the source has not changed since the budget was recorded.

The limit of a size is its budget plus 1% or 64 bytes, whichever is larger. A section without a budget has a budget of zero. The budget is a fixed number, so small increases do not add up over several pull requests. Sizes below the limit pass. A clearly smaller one prints a note, because the old budget would hide the next increase.

Builds use a fixed file name in a private folder, so neither the path nor the cache changes the bytes. `gzip` sizes are reported without a limit, since they depend on the zlib version.

### Updating the budgets

1. Find out which section grew, and why. `--json` lists all sections.
2. Run `python3 -B scripts/bench_wasm.py --update-budgets`.
3. Review the diff of `budgets.json` and give the reason in the pull request.

The command refuses a wrong output, a build that contradicts its record and a CLI without Stage 2. It also refuses a case that Stage 2 no longer generates. To accept that, edit the entry by hand and add an `issue` or a `note`. Change `tolerance` or `maxDirectBytes` only in a pull request of its own.

#### WASI `bigint` after a Rust update

CI follows stable Rust. A change in the linked exact reactor alone can trip a budget. The usual tolerance (1% or 64 bytes, whichever is larger) applies separately to each section and the total. [ADR 0435](../../specification/0435-wasm-cross-target-benchmark-harness.md) records the measured allowances.

1. Rebuild the WASI artifacts and CLI with both Rust versions at the same revision and lockfile. Record `rustc -Vv` and the size and SHA-256 of each `shiki_providers_exact.wasm`.
2. Run `python3 -B scripts/bench_wasm.py --case bigint --check --json report.json` with each CLI. Save separate reports and compare sections. Verify `provider_linked` and matching output on both WASI targets. Investigate a switch to the full reactor or a guest change separately.
3. Once the toolchain delta is confirmed, run `python3 -B scripts/bench_wasm.py --case bigint --update-budgets` with the new CLI. Review only the affected WASI entries and rerun `--check`. Keep the tolerance and ceiling unchanged.

## Measurements

Each sample comes from a new process. Engine starts are repeated for 20 rounds, and every second round reverses the order. The report has the median, the nearest-rank p95, the interquartile range and all samples. A missing sample or a broken engine fails the run. A slow one never does.

| Name | `wasm`, `wasip2` in Wasmtime | `wasm-gc` in Node |
| --- | --- | --- |
| `build` | `shiki build --no-cache`, five times. For `wasip2` this includes the component step. | the same |
| `engineCompile` | `wasmtime compile`, the whole process | `WebAssembly.compile` in the process, with lazy compilation off |
| `coldPrecompiled` | process start, instantiation and first run of the compiled file | not available |
| `coldUncached` | the same with compilation, `-C cache=n` | the whole process with Node's defaults |
| `instantiate` | part of the cold times | host setup and `WebAssembly.instantiate` |
| `firstRun` | first call of `work` | first call of `main` |
| `steady` | 20 calls after 10 warmup calls | the same |

- Compare the Wasmtime times with those of an empty module in the same report. For small programs most of the time is the process start.
- `engineCompile` differs between the engines: a whole process in Wasmtime, one call in Node. Compare it only within one engine.
- Wasmtime runs `work` in a driver that prints a line per call. The time between two lines is one sample. The driver is a separate artifact, and its route is checked too.
- If the reader is late, two lines arrive in one read, and nobody can tell when the first was printed. The whole run is then discarded and repeated, up to 20 times. The report counts these runs. After that the measurement fails. A smaller delay cannot be seen: it makes one sample longer and the next one shorter. A driver that waits for a request before each call would avoid this, but reading standard input needs the async code of #638.
- Node compiles functions lazily, so `firstRun` contains their compilation. V8 may still optimize code after the warmup.
- For `http`, a cold time ends with the first response, `firstRun` is the first request and `steady` later ones on the same connection. Wasmtime creates an instance for each request.
- Peak memory is that of the measured process, read with `wait4`. It includes the engine.
- The size of `wasm-gc` does not include the JavaScript host. In a component, `Adapter` is the Preview 1 adapter and `Wrapper` is what `wit-component` adds.

Times from different machines cannot be compared. [`wasm-perf.yml`](../../.github/workflows/wasm-perf.yml) measures the packaged CLI of the last successful `main` run each week and compares it with the previous report. Start it by hand for a single measurement.

## Self-tests

```sh
python3 -B scripts/test_bench_wasm.py
SHIKI_BENCH_WASM_CLI=target/release/shiki python3 -B scripts/test_bench_wasm.py Live
```

The first command uses a fake compiler and fake engines. The second repeats the important failures with real ones: a program that grew, a wrong output, a bundled interpreter or a Preview 1 module with a forged route record, a real fallback, a refusal that crashes, a fallback without a file, a changed known output, a closed gap and an engine that cannot load the module.
