# ADR 0461 — CI scheduling by measured time

2026-12-27 · #844 (Epic #818)

## Decision

Shorten a pull request's CI without removing a check. The run of #817
took 69 minutes, and 101 with one repeated job. Its slowest paths waited
for work they did not need, or ran one process on a machine with four cores.

**Start on Stage 2.** `selfhost-bootstrap` builds through Stage 2 and
uploads the compilers, packaging inputs and `shiki-bootstrap-state`.
Jobs that use Stage 2 start as soon as this job finishes. `ci-required`
and Pages wait for the fixed point. A tagged release still builds and
verifies all stages in one job before it packages anything.

**Keep JavaScript on Core.** The development and release shards use the
standalone Stage 2 and its matching compiler bridge as soon as bootstrap
finishes. The selfhost shards reuse that pair too. `SHIKI_TEST_JS_STAGE2`
selects the external compiler for JS requests only, so mixed suites still
exercise the seed on other targets. Interop uses the standalone compiler
directly. When draft or Rust-only scope skips bootstrap, `wasi-artifacts`
also produces one Stage 1 from the same compiler sources. This keeps
the complete nextest lists and time-based partitions in both profiles.
A failed bootstrap never selects Stage 1.

**Build both sides of the fixed point on one VM** (#1193). Two
`ubuntu-latest` runners can have different versions of `ld` during an
image rollout. [`selfhost-fixed-point`](../scripts/selfhost_bootstrap.py)
checks the commit and each saved file's digest, then uses the saved
Stage 1 and bridge to rebuild Stage 2. Both Stage 2 builds enforce the
same Core instance limits and must produce byte-identical `core.txt`
and `core.json`. Only these Core files are compared across VMs.

The rebuilt Stage 2 builds Stage 3 on the same VM. Their full
`manifest.json` toolchain records, including `linker_sha256`, must match.
The job compares both Core files, `program.o`, `runtime.o` and the executable
byte for byte and runs conformance on the saved Stages 0 and 1 and the
locally built Stages 2 and 3.

**Split by time.** [`shard_tests.py`](../scripts/shard_tests.py) lists a
nextest suite, gives the longest test to the least loaded shard and starts
the longest tests of a shard first. It replaces the hash partition of
`selfhost`, `backends` and `rust` and splits `release`. The times are in
[`ci_test_durations.json`](../scripts/ci_test_durations.json). `rust` runs in
the development profile, where the times of the same tests have other
proportions, so it has
[its own file](../scripts/ci_test_durations_dev.json), which `interop`
shares (v0.15.2). An unknown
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

The port of a peer can be busy although its inputs never overlap (v0.15.0).
A process that another worker starts holds a copy of the listening socket
until it calls `exec`, so the next peer on that port can fail to bind with
`peer: [Errno 98] Address already in use`. The driver retries this error
under the same rule. No other process is starting by then.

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

**Run Windows in parallel** (v0.14.3, 2026-12-31). A pull request took 46 to
50 minutes, and Windows ran the longest jobs. Every check still runs once.

- `platform-native` has two Windows shards. Each step runs in exactly one,
  and macOS originally ran all. Shard 2/2 writes the `win-dev` cache. The unit graphs
  of Cargo show that its commands build every dependency of shard 1/2, while
  shard 1/2 misses those of the GPU check, of the tests of
  `shiki-interpreter` alone and of the Stage 1 builder. With 1/2 as the
  writer, two jobs would compile them again in every run.
- `windows-stage1` builds the Windows Stage 1 while
  `candidate-prepare-windows` builds the archives. `windows-host-net` waited
  for the archives first and then built the compiler. The compiler no longer
  embeds them. It reads the same files from `target/release` when it links a
  program, as the Linux Stage 1 does. `candidate-windows` tests the
  embedded ones.
- The builder stays in the development profile. In that profile on Linux,
  `rustc` took 341 of 350 seconds, on 24 MB of generated source and with
  flags that no profile changes. Checking and lowering took 6 seconds. A
  release build would save only those and compile 25 more dependencies.

On Linux, `selfhost-wasi` grew from two hash shards to four.
`numerical_standard_modules` ran for up to 13.5 minutes, so no number of
shards could make `backends` shorter. It is now one test for each of its four
modules. The recorded times include two more runs. With them the slowest
`selfhost` shard would have needed about 15 minutes of tests instead of 21.

## v0.15.0 critical path

[Run 53036566684](https://github.com/ks250206/shiki-lang/actions/runs/53036566684)
on #1208 took 49.3 minutes. Scope finished at minute 2.1, the WASI artifacts
at 5.1 and bootstrap at 17.3. The last Rust shard spent over ten minutes
compiling after bootstrap. Interop compiled for another 5.6 minutes on its
own runner, then spent 11.4 minutes on components and 10.1 on JavaScript
in sequence. These measurements include a failed run. In particular, one
WASI shard stopped early.

**Build development tests during bootstrap.** After `wasi-artifacts`,
`dev-build` archives the workspace tests once for four Rust shards. It
also supplies both native provider archives. Its workspace runner writes
`linux-dev` on main and runs rustfmt, Clippy, doctests, the all-features
runtime tests and the Shiki formatting check when proof is out of scope.
The default-feature tests of `shiki-providers` and `shiki-rt` launch Cargo
and run there as in `release-build`. The other 3,669 of the original
3,777 development tests run from the archive.

On non-draft changes in interop scope, a second runner of `dev-build`
archives just the six CLI test binaries with the original CLI-only Cargo
feature selection. A workspace build also enables GPU dependencies through
`shiki-gpu`. The first interop shard ran the 30 ignored component tests
and the second the 55 other ignored binding tests until v0.15.2 (below).
The latter also runs Chromium and the conditional plot check.
Both shards discover the full binding list on every run. The same JUnit
gate checks the two sets and the time-based shards for missing, duplicate
and unexpected tests.

Interop scope implies Rust and selfhost scope. Drafts with Rust changes
still build and run the four Rust shards with Stage 1. Rust-only changes
also use Stage 1. A skipped or failed development build cannot activate
the fallback. Drafts still fail `ci-required`.

**Start independent work after scope.**

- `candidate-prepare-linux` builds the native providers and GPU-enabled
  bridge. As on Windows, packaging validates the prepared bundle against
  the revision, host and Cargo metadata before linking the embedded CLI.
  Six backend shards and two portable shards still unpack the candidate ZIP
  and remove the archive's unpackaged CLI before discovery. A standalone
  compiler cannot verify the packaged installation.
- `gpu-build` runs all-feature Clippy, builds the static GPU provider,
  checks tensor lifetime and runs the seeded science command. `gpu` puts
  the provider next to its CLI and retains the embedded Stage 2 integration
  tests and CPU/GPU comparison on Lavapipe.
- `wasi-https-host` builds the separate loopback host. The WASI archive
  still needs Stage 2, the WASI modules and the native providers from
  `linux-test-build`. The CLI build script links the object and sets
  compile-time configuration that changes which route tests exist.
  Four hash shards run the normal tests. Two more run the ignored
  JavaScript tests concurrently. The first normal shard checks budgets.
- Both macOS and Windows run each platform check once across two shards.
  Shard 2/2 writes the platform's development cache on main.

**Estimate before the next full run.** For each suite, run
`shard_tests.plan` on the full test list with the checked-in times and
one second per unknown test. Simulate four free workers by assigning the
next test to the first worker to finish. The replay column keeps that
order and substitutes individual elapsed times from #1208, including
failed tests. All times below are seconds. The sum column counts work
across workers, while the last two columns estimate elapsed test time.

| Suite | Shards | Tests | Largest sum | Four workers | Replay |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust | 4 | 3,669 | 2,087 | 522 | 551 |
| Selfhost | 16 | 1,362 | 2,558 | 661 | 931 |
| Release | 3 | 3,724 | 2,760 | 690 | 624 |
| Backends | 6 | 73 | 809 | 405 | 630 |

The same replay took 1,266 seconds for the slowest of 12 selfhost shards.
Release finished between minutes 29.6 and 33.0 with three shards. For
backends, eight shards gave the same maximum as six because one test took
630 seconds. Across the 1,822 Wasm matrix rows, moving from 12 to 16
shards reduces the largest sum of baseline build, run and per-shard
reference times from 2,119 to 1,392 seconds. The matrix gate still requires
every shard, row and probe and checks fallback and regression policy.

The target is 30–33 minutes. With the same bootstrap, selfhost projects
to about minute 34 including a minute of setup. Rust and interop can
finish around minutes 28–33 if the development build finishes by minute
20. The package path is less certain. A package at minute 22 followed by
the slowest backend test and setup would finish near minute 34. Rebuilding
dependencies on the final packaging runner and slower machines can add
time. GitHub Actions allows 40 concurrent jobs for this repository. With
shards waiting for runners at that limit, the projected full run takes
36–38 minutes. Only another full run can establish the wall time.

## v0.15.2 single tests on the critical path

[Run 53185546689](https://github.com/ks250206/shiki-lang/actions/runs/53185546689)
on #1259 had shards that waited for one test. A shard cannot end before its
longest test does, so neither more shards nor better times could help.

**Emit with the compiled emitter in `pipeline_fallback`.** One test of `rust`
took 729 seconds and another 229. Each WASI build of a CLI without an
embedded Stage 2 interprets `compiler/main.shiki`, and these tests build the
same few programs about 30 times. They now name the compiled emitter as the
suites above do. In the `rust` and `release` shards it is the compiler of
`SHIKI_TEST_JS_STAGE2`. The front end, the host, the cache and the route are
still those of Stage 0, and every assertion stays. Four tests interpret the
emitter for a plain module, a module with a provider and both refusals, and
compare the bytes, the diagnostics and the route with the compiled one. On a
Mac the two tests went from 205 and 123 seconds to less than one each, and the
suite with four workers from 205 to 26.

**Split the JavaScript comparisons.** Three tests compared 131 conformance
programs, 42 examples and about 70 programs of their own, one after the other.
They took 615, 299 and 278 seconds in `interop` and also ran in
`selfhost-wasi`. They are 20 tests now. The macro `parts!` derives the part of
a test from the list of all names, so no program can be left out. The longest
part takes about 90 seconds.

**Split `interop` by time.** It was split by binary and its tests had no
recorded times, so nextest could start the longest one late. It now uses the
same plan as the other suites. A shard still fails before it runs anything if
the list has no component tests or no other binding tests: the gate compares
with that list and would not miss the group. All recorded times include two
more runs.

The replay below gives each shard four workers and uses the seconds of that
run. The new tests take the share of the old ones that they had on the Mac.
Columns show the slowest shard in seconds.

| Suite | Before | After |
| --- | ---: | ---: |
| Rust | 729 | 380 |
| Release | 853 | 705 |
| Interop | 656 | 515 |

**Compare growth, not seconds.** `format_grows_a_text_in_linear_time` allowed
five seconds. Quadratic work took 1.4 seconds on an idle machine and passed,
and took 5.4 in a busy shard and failed. This test and the one for field
updates now require that four times the input takes less than eight times as
long in the same process. Linear work takes about four times as long and
quadratic work sixteen. Both sizes repeat equally often, so often that the
small one takes at least 10 ms, and the median of five alternating rounds
decides. A test of its own checks that quadratic work of less than a
millisecond is found. A limit of 30 seconds stays as a backstop.

## Pure Shiki standard library changes (#1200)

On pull requests, [ci_scope.py](../scripts/ci_scope.py) compares the tested
merge with its first parent. The fast route accepts changes to `std.battery`,
`std.constants`, `std.crystal`, `std.semver` and standalone tests under
`crates/shiki-syntax/tests/std/`. These suites use the test runner. They
live with the library because [ADR 0363](0363-wasm-target-matrix.md)
reserves the top-level `tests/` corpus for measured inputs and their
modules. Mixed guide and library changes take the full route so `guide`
still checks the documentation. Changes to sensitive pages, registrations
or other modules take the normal route, as do deleted or redirected sources.
Pushes to main and manual runs still verify the embedded library.

The list is closed under reverse imports. Scope scans all standard modules,
so an outside importer rules out the fast route. For example, `std.email`
imports `std.mime`. The [scope tests](../scripts/test_ci_scope.py) also
check compiler, syntax, interpreter, CLI, provider, runtime and proof
references outside the two registries. Scope checks host calls and admits
only reviewed pure imports. The two additional dependencies, `std.math`
and `std.spectroscopy`, can be staged for `std.crystal`. Changes to those
dependencies still require full CI.

For a ready pull request, `stdlib-fast` installs the SHA-256-verified Linux
release pinned to `v0.15.2`. The release embeds its own `std.*` modules.
[stdlib_fast.py](../scripts/stdlib_fast.py) stages the working tree sources
and their pure dependencies under `cistd/`, rewriting module declarations,
imports and qualified references in code. A separate workspace changes the
body of the existing `Version.compare` method. The job requires `shiki test`
and all four run targets to observe the changed result.

Write zero-argument `@test` functions under `crates/shiki-syntax/tests/std/`
that call the imported module and assert expected results. Scope also discovers
standalone programs under `tests/`, `examples/` and `crates/` that use the
module and need no external fixtures or arguments. Every changed module
must have behavioural coverage or scope selects full CI. The runner
independently fails if coverage is missing. It checks formatting on changed Shiki files,
follows reverse imports, type-checks affected modules and tests, and runs
the dedicated tests first. It replays the cases reported by `shiki test`
on the interpreter, Native, JavaScript and WasmGC. Returning `Err` or
`None` fails replay. Unsupported signatures also fail. Standalone programs
run on the same targets and their standard output must agree.

When bumping the release, update the `setup-shiki` version in the
[workflow](../.github/workflows/ci.yml), its assertion in the
[workflow tests](../scripts/test_ci_workflow.py) and the pin here.
Run the new binary against all listed modules, including the local-source
probe. Check that a broken major-version comparison and tests returning
`Err` or `None` still fail.

[ci_gate.py](../scripts/ci_gate.py) requires `stdlib-fast` on this route
and accepts only the three jobs `scope`, `stdlib-fast` and `ci-required`.
All other jobs, including `audit` and `editor`, skip. Drafts cannot pass
the gate. Documentation-only PRs still require `audit`, `editor` and `guide`.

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
