---
title: Editor, LSP, REPL & Developer Tools
description: Set up VS Code, shiki lsp, shiki repl, shiki notebook, shiki mcp, check --all --policy, and runtime backtraces.
---

- **VS Code & LSP**: Install the extension from `editors/vscode` or point any LSP-capable editor to `shiki lsp` for diagnostics, navigation, and completion. The [LSP guide](../lsp/) shows how to enable type hints and compares the Stage 2 and Stage 0 backends.
- **Interactive REPL**: `shiki repl` evaluates expressions, shows types, and supports multi-line declarations. Enter `import std.math` on a line of its own to use a standard module or a `.shiki` file in the current directory. Interpolated strings such as `f"{1 + 1}"` need the distributed Stage 2 CLI; a Stage 0-only build reports `SHK-B002`.
- **Multi-error & SQL Policy Checking**:
  ```sh
  shiki check src/ --all --format json
  shiki check app.shiki --all --policy db-policy.json
  ```
- **Runtime Trap Backtraces**: set `SHIKI_BACKTRACE=1` (or `full`) to include full call stacks (including dependency aliases, methods, associated constants, closures, and async tasks) in `shiki run`, `shiki test`, `--watch`, and `--format json`.
- **Reactive Notebooks**: `shiki notebook serve analysis.shiki` opens a token-protected local notebook UI; export static HTML with `--html` or Jupyter `.ipynb` with `--ipynb`.
- **Linter, `--fix` Safety & `[lint]` Severities**: With the distributed Stage 2 CLI, `shiki lint [PATH] [--fix]` performs Stage 2 semantic lint checks (`SHK-W001`–`SHK-W013`, including Phase 17 syntax such as `affine struct ... invariant`, `local` borrows, `const N: Nat`, and `dyn Generic[Int]`). Packages can configure per-rule severities in `shiki.toml` under `[lint]` using rule codes (`SHK-W001`–`SHK-W013`) or names (`unused_parameter`, `formatting`, `unused_variable`, `unused_mut`, `unused_import`, `dead_function`, `unreachable_code`, `invalid_allow`, `unreachable_arm`, `lost_groups`, `unused_result`, `discarded_sleep`, `nested_await`) set to `"allow"` (suppress), `"warn"` (emit warning, exit 0), or `"deny"` (emit error, exit 1). A formatting difference (`SHK-W002`) alone exits with 0. Add `--deny-warnings` to fail on every warning. `--fix` safely applies fixes on exact authored spans and refuses non-exact synthetic (macro-expanded) or transformed spans—reporting `note[lint-fix-skipped]` (text) or `skippedFixes` (JSON)—instead of corrupting source files. Stage 0-only builds fail closed with `SHK-B002` on Phase 17 packages.
- **API Documentation (`shiki doc`)**: `shiki doc [PATH] [--format json]` uses Stage 2's versioned query API to emit Markdown or JSON API docs for `pub` types (including `affine struct` with `invariant` and private-field masking), traits (including generic traits), effects, functions with `requires`/`ensures`/`decreases` contracts, constants, theorems, and `pub import` re-exports. Each JSON item has `name`, `module` and `qualifiedName`, whatever the number of modules ([CLI reference](../../reference/cli/#fields-of-shiki-doc---format-json)). Stage 0-only builds fail closed with `SHK-B002` on Phase 17 packages.
- **AI Agent Integration**: `shiki mcp` exposes compiler checking, inspection (`shiki inspect`), and typed-hole patching (`shiki patch`) over stdio MCP.
- **Core IR verifier & dump (contributors)**: inside `shiki-interpreter`, `ir::verify` checks a typed Core IR program ([ADR 0258](https://github.com/ks250206/shiki-lang/blob/main/specification/0258-two-stage-typed-ir.md)) before anything executes it. It returns `Verified` only when every check passes, and otherwise a list of `Violation`s sorted by function, block and instruction. The checks cover undefined or non-dominating uses, mismatched block-argument counts or types, non-`Bool` conditions, wrong return types, duplicate or missing `Switch` cases, open blocks and edges into the entry block. `ir::dump_core` prints the same program as the same byte-identical text every time:
  ```text
    b1 @2:50..70
      v4: Int = checked_add v1, v2 [trap] @2:59..64
      jump b3(v4) @2:66..67
  ```
  `[trap]` marks an instruction that may fail, and `@2:59..64` is a byte range in source file 2. The format is described in [ADR 0261](https://github.com/ks250206/shiki-lang/blob/main/specification/0261-core-ir-verifier-and-deterministic-dump.md). From the CLI, `shiki build app.shiki --target core-ir` prints the same dump for a program within the Core subset without running it ([ADR 0263](https://github.com/ks250206/shiki-lang/blob/main/specification/0263-executing-verified-core-ir-on-phase0-vm.md)).

## Write a test

<!-- shiki-guide testing: Check behavior with @test and assert -->

Mark a function with `@test` and use `assert` to check each expected result. Run the file with `shiki test`. No `main` function is required.

```shiki
fn square(x: Int) -> Int { x * x }

@test
fn negative_input() {
  assert square(-3) == 9
}

@test
fn zero_input() {
  assert square(0) == 0
}
```

Inside a package, pass a path such as `shiki test tests/foo.shiki` or `shiki test tests/` to [run only those tests](../../reference/cli/#test-part-of-a-package). Dependencies come from the enclosing `shiki.toml`.

## Test code that uses a database or the network

Tests may not touch the host by default: `Db.query`, for example, returns `Err("permission denied: Db.query")`. Pass a policy with `--policy` to allow what they need. It is read like the one of `shiki run`.

```shiki policy title="jobs.shiki"
struct Job { name: String }

@before_each
async fn clear() effects { Async, Database } {
  let cleared = await Db.execute("app", "clear", ())
  assert cleared.is_ok()
}

@test
async fn stores_a_job_once() effects { Async, Database } {
  assert await Db.execute("app", "add", "mail") == Ok(1)
  assert (await Db.execute("app", "add", "mail")).is_err()
  let jobs: Result[Array[Job], String] = await Db.query("app", "all", ())
  assert jobs == Ok([Job { name: "mail" }])
}
```

```json title="test-policy.json"
{
  "databases": {
    "app": {
      "driver": "sqlite",
      "path": "test.db",
      "statements": {
        "clear": "DELETE FROM job",
        "add": "INSERT INTO job VALUES (?)",
        "all": "SELECT name FROM job"
      }
    }
  }
}
```

```sh
python3 -c 'import sqlite3; sqlite3.connect("test.db").execute("CREATE TABLE job (name TEXT PRIMARY KEY)")'
shiki test jobs.shiki --policy test-policy.json
```

```text title="Output"
1 test(s) passed
```

- Tests run one after another, in the order they are written. What one leaves in a database or file is there for the next, so clear it in `@before_each`. Use a database made for tests.
- Files made by `Fs.create_temp_file` or `Fs.create_temp_dir`, also in `@before_each`, last until the `@after_each` of that test has run.
- With `--workspace`, every member gets the same policy. Test a member with `-p NAME` to give it one of its own.
- Such tests run on the interpreter. `--target jit` does not take a policy. `--filter`, `--failed`, `--watch` and `--junit` work as usual.

## Run Stage 2 tests in CI

The Stage 2 compiler expands `@test` declarations into a versioned `TestPlan` (`schemaVersion: 1`). List cases before running them to see IDs, names, locations, hooks, parameters, snapshot flags and timeout overrides. Listing includes `@test(ignore)` and `@test(skip)` and never runs a case. With `--format json`, the list and the summary go to stdout and the diagnostics of failed tests to stderr.

```sh
shiki test . --list --format json
shiki test . --filter account --timeout-ms 30000 --format json --junit results.xml
shiki test . --failed
shiki test . --filter receipt --update-snapshots
```

Selection matches a substring of the qualified name. `--failed` reads the previous failures for this entry and can be combined with the filter. The compiler links one dispatcher for the selected suite. Each case runs in a fresh child selected by ID. A failure leaves subsequent cases runnable and never restarts the suite on Stage 0.

The default limit is 10,000 ms per child, including hooks. `@test(timeout_ms = 500)` overrides `--timeout-ms`. On timeout the runner terminates the process tree and reports `SHK-R009`. Text mode shows failed output. Use `--no-capture` to show passing output too. For each stream, the runner keeps up to 1 MiB and marks any omitted middle section. If truncation affects a snapshot value, the runner reports a failure and leaves the saved value intact. A late JUnit or snapshot write error still leaves the latest failures available to `--failed`.

Read JSON lines from stderr. Failure diagnostics precede the final `summary` event. Its `tests` array contains ordered `test` events with ID, status, location and, for executed cases, duration, stdout and stderr. JUnit includes both streams. A `@test(snapshot)` function returns a String. The first run saves it beside the source in `__snapshots__/<stem>.snap.json`. Review differences before accepting them with `-u`. A filtered update keeps unrelated entries.

Stage 2 rejects `--coverage`, `--lcov` and `--coverage-lcov` with `SHK-B001` before running tests. For sources supported by Stage 0, request interpreter coverage explicitly with `shiki test . --frontend stage0 --coverage-lcov coverage.info`.

## Compare a microbenchmark

Mark a zero-argument function returning Unit with `@bench`. Use `--filter TEXT` to select qualified names by substring. Pass inputs and results through `bench.black_box` to discourage constant folding and removal of unused computations.

Save this example as `main.shiki`. The first command records a baseline. After changing the function, repeat the comparison on the same machine. Check the median change for each target and repeat noisy results. The last command fixes the batch size for a reproducible call count.

```shiki
import std.bench

@bench fn lookup() {
  let x = bench.black_box(41)
  let _ = bench.black_box(x + 1)
}
```

```sh
shiki bench main.shiki --filter lookup --target interpreter,jit --format json > base.json
shiki bench main.shiki --target interpreter,jit --baseline base.json
shiki bench main.shiki --target native --warmup 5 --iterations 100
shiki bench benchmarks/gpu/mlp.shiki --target gpu
shiki bench benchmarks/gpu/chain.shiki --target cpu,gpu --format json
```

In v0.8.0, `cpu` selects the CPU Core VM. A GPU-enabled Stage 2 CLI can measure `gpu` and `cpu,gpu` offline. Each GPU iteration waits for completion, even when the result only goes to `bench.black_box`. Use `SHIKI_OPT_DISABLE=tensor_fusion` to time separate dispatches. Comparisons require code supported by every selected target. A missing GPU adapter reports `SHK-B002`.

Stage 1/2 time native calls in one process by default. For a standalone stage binary, targets outside `native`, `cpu`, `gpu` and the CPU/GPU pair require the Rust `shiki` executable beside the stage binary or its path in `SHIKI_BENCH_DRIVER`.

### Check a Native memory budget

Use the Stage 2 CLI with a synchronous, single-threaded benchmark. Save this example as `scalar.shiki`. Set either limit or both.

- `allocs` counts each new owning runtime header once, even when its payload needs a separate allocator call. HAMT tables and nodes each count. Growing an existing object with `realloc`, retaining a reference, allocating frames or scratch space, and building a `Map` order index or a text rank directory add zero.
- `copy_bytes` counts explicit runtime buffer transfers, including string construction and growth, formatting and sorting buffers, and network argument packing and result copies at the runtime boundary. Array ranges, updates, appends, flattening and HAMT node copies count at the destination width. Copy-on-write counts once. `StrFromBytes` and `DensePack` count one per byte written and zero when sharing a byte array.
- SIMD array loads and stores into packed numeric lanes count at the destination lane width. Plain Slot-to-Slot SIMD moves and scalar writes are excluded. Unchanged elements copied into a new array still count at the destination width (48 bytes per Slot).
- Collecting `Map` keys or values and gathering or packing `std.data` columns do not count as element copies. Separate buffer transfers such as sorting the order index still count. Other exclusions include internal `realloc` moves, zeroing, bit casts, ordinary Slot assignments, computed results (including sorting and reversal), and transfers inside the host, providers or external libraries.

```shiki stage2
@bench
@budget(allocs = 0, copy_bytes = 0)
fn scalar() { assert 6 * 7 == 42 }
```

```sh
shiki bench scalar.shiki --target native --check-budget
shiki bench scalar.shiki --target native --check-budget --json
```

After warmup, calibration and timing, `--check-budget` runs ten extra calls with fresh counters. Use repeatable inputs. The report shows the highest single-call value for each limit and its probe number. Equality passes. One extra allocation or byte makes the command exit with status 1. Omit the flag for timing alone. Static `@no_alloc` checks remain independent.
