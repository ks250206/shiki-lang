# ADR 0461 — CI scheduling by measured time

2026-12-27 · #844 (Epic #818)

## Decision

Shorten a pull request's CI without removing a check. The run of #817
took 69 minutes, and 101 with one repeated job. Its slowest paths waited
for work they did not need, or ran one process on a machine with four cores.

**Start on Stage 2.** `selfhost-bootstrap` ends after Stage 2.
[`selfhost-fixed-point`](../scripts/selfhost_bootstrap.py) builds Stage 3,
compares it with Stage 2 byte for byte and runs the conformance cases on
all four stages. It checks the digest of every file it receives and the
commit. The jobs that use Stage 2 run at the same time. `ci-required` and
the Pages artifact need the fixed point, so an unverified compiler is
neither merged nor published. A tagged release still builds and verifies
all stages in one job before it packages anything.

The two jobs run on two machines. If their C compiler or linker differs,
the comparison fails at `toolchain`. That is intended. Run the job again.

**Split by time.** [`shard_tests.py`](../scripts/shard_tests.py) lists a
nextest suite, gives the longest test to the least loaded shard and starts
the longest tests of a shard first. It replaces the hash partition of
`selfhost`, `backends` and `rust` and splits `release`. The times are in
[`ci_test_durations.json`](../scripts/ci_test_durations.json). `rust` runs in
the development profile, where the times of the same tests have other
proportions, so it has
[its own file](../scripts/ci_test_durations_dev.json). An unknown
test counts as one second. A wrong time makes a shard slower. It cannot
hide a test: `test-shards-gate` compares the tests that ran, from the
JUnit reports, with the tests that every shard listed. A missing, repeated
or unlisted test fails the gate.

Update the times with all `shiki-test-shard-*` artifacts of a run. The
command takes the mean with the recorded time, because the same test can
take twice as long in the next run:

```sh
python3 scripts/shard_tests.py durations path/to/*.json
```

**Build `release` once.** `release-build` archives the test binaries for
three shards. It also runs the documentation tests and the tests of
`shiki-providers` and `shiki-rt`, which start Cargo themselves.

**Reuse the dependencies in `package-linux`** (v0.14.0, 2026-12-28). The job
restored the `linux-release` cache of 256 codegen units and then built with
16, so Cargo compiled every dependency again. Now it uses 256 like the job
that writes the cache. The CLI is about 7% larger. On three array programs
the interpreter was as fast within 3%. The ZIP of a CI run, which Pages
offers, is therefore not the one of a tag: `release.yml` still builds the
Linux packages with 16.

**Report conformance in its own job** (v0.14.0, 2026-12-28). `guide` renders
and checks the conformance report, so it needs that report and the package.
It does not need the cleanroom test and the benchmarks, which ran before the
report in `candidate-linux`. `conformance` now runs beside that job and is
required too. Pages waits for both.

**Measure the Wasm matrix with four processes.**
[`wasm_matrix_parallel.py`](../scripts/wasm_matrix_parallel.py) calls the
measuring functions of the harness of [ADR 0363](0363-wasm-target-matrix.md)
and stores their rows where an interrupted run would. The unchanged serial
run then resumes from them, judges every row and writes the report. Inputs
with peers use fixed ports, so they never overlap. The harness files did not
change, so the baseline stays valid.

Load can change a result. The runner of the harness writes to a pipe
without a retry, so a program with more than 64 KiB of output can stop with
`EAGAIN` when the reader is late. After all workers finish, the driver logs and retries
only the individual measurements that timed out or reported a transient
`EAGAIN` I/O error. It retries each once, serially. Fallback evidence takes
precedence over a timeout. A failed comparison or compiler diagnostic never
triggers a retry. Retrying a reference leaves its target measurements intact.

**Emit with the compiled emitter in tests of Stage 0** (#878, 2026-12-28).
A source build interprets `compiler/main.shiki` for each WASI module, about
a hundred times slower than Stage 2 runs the same source. Four suites did
this for hundreds of modules, so single tests took up to 16 minutes. In
`selfhost_wasm_stack`, `selfhost_wasm_tensor`, one test of
`selfhost_core_verify` and one of `selfhost_routes`, the front end stays
Stage 0 and `SHIKI_TEST_EMITTER` names the compiled emitter. Only a build
without an embedded Stage 2 reads that variable. When that emitter is
missing, fails without a diagnostic or writes no valid module, the error is
final. The CLI then tries no evaluator and no other emitter, because either
would let the test pass without the code it is about. Reference runs on the
interpreter remove the variable. Each of these files still
interprets the emitter for a few programs and compares the modules or the
diagnostics, so the other cases hold for it too. Without a prebuilt Stage 2
every case is interpreted as before.

## Not chosen

- Keeping `results.jsonl` between runs. Its key contains the digest of the
  CLI. The last 20 merged pull requests all changed `crates/`, so nearly
  every row would be measured again.
- Starting from the Stage 2 of an earlier commit. Stage 2 needs the Rust
  bridge library of the same commit, so the Cargo build stays, and the
  chain of trust gets longer.
- Automatic retries. They would hide defects such as the `Once` deadlock
  report that [ADR 0442](0442-string-concat-fusion-and-once-determinism.md)
  corrected.
