---
title: CLI Commands & Diagnostics Reference
description: Complete command reference, flags, exit codes, JSON diagnostics, environment variables, and SHK-* diagnostic codes.
---

Once the ZIP and local dependencies are in place, you can build and run Shiki programs offline without an internet connection or a Rust toolchain (`rustc`, `cargo`, `rustup`). This covers Native, JIT (run only), WASI, WasmGC and JS. The release includes extended standard library providers and typed Serde for Native and WASI. Native linking needs a C toolchain and system SDK. Install Wasmtime 51 for `shiki run --target wasm` and Node.js 24+ for JS and WasmGC.

## Commands Quick Reference

| Command | Description |
| :--- | :--- |
| `shiki new NAME [--lib] [--name NAME]` / `shiki init [DIR] [--lib] [--name NAME]` | Create or initialize a Shiki package |
| `shiki check [PATH] [--all] [--policy FILE] [--profile typed\|checked\|verified\|strict] [--watch] [--format json]` | Static type, effect, contract, and SQL policy checking |
| `shiki build app.shiki --target wasip2` | Emit a WASI 0.2 command or HTTP handler |
| `shiki run app.shiki --target wasip2 --timeout-ms 5000` | Run a command with Wasmtime 51+ and a five-second timeout (`--timeout-ms N` with `N >= 1` on `shiki run` is only supported with `--target wasip2`) |
| `shiki build model.shiki --target gpu` | Link a standalone executable with the packaged GPU provider |
| `shiki build app.shiki --target js --minify -o app.mjs` | Generate an ES module without comments and unneeded whitespace. Also works with `--bindings typescript` |
| `shiki build model.shiki --target js --webgpu` | Generate a WebGPU program for JS or use `--target wasm-gc --webgpu` for WasmGC |
| `shiki build file.shiki --target wasm-gc -o app.wasm` | Emit and validate Core with ADTs, arrays, strings, views, closures and `dyn` calls as WebAssembly |
| `shiki wasm-gc-bundle app.wasm -o bundle` | Package the emitted command in a new directory with `main.wasm`, portable `host.mjs`, `fetch.mjs` and `manifest.json`. Review required permissions and JSPI support before deployment. See the [browser and Worker template](https://github.com/ks250206/shiki-lang/tree/main/templates/wasm-gc). |
| `shiki run file.shiki --target wasm-gc` | Run in Node.js 24+ with `auto` or `core`. Unsupported programs and `legacy` produce `SHK-B001` |
| `shiki run [PATH] [--no-dbg] [--target interpreter\|jit\|native\|wasm\|wasip2\|wasm-gc\|js\|gpu] [--policy FILE] [--stdin \| --watch] [-- ARGS...]` | Check and execute `main` (including optional GPU tensor execution); `--no-dbg` (or `SHIKI_NO_DBG=1`) suppresses `dbg!(...)` output across `run`, `test`, `build`, and `bench` (`--timeout-ms` on `run` requires `--target wasip2`) |
| `shiki build PATH [--no-dbg] --target TARGET [--release] [--bindings LANG] [--explain] [-o OUT]` | Build Native, WASI Wasm, WasmGC, JS/TS, Browser, Component, WIT, Core IR, or Python/Rust/C# FFI |
| `shiki build app.shiki --target component --wit FILE.wit\|directory [--world NAME] [--policy FILE] [-o OUT]` | [Build a component for an existing WIT](../../guide/wit/#build-a-component-for-an-existing-wit). Use `--world` if there are several worlds. Imported functions can be called if they only use numbers, `bool` and `char` |
| `shiki plot FILE.shiki\|- -o FILE.svg\|pdf\|eps\|png\|tiff [--dpi N] [--force]` | Export a plot scene to SVG, PDF, EPS, PNG, or TIFF (`--dpi N` sets raster resolution; `--force` overwrites an existing output file) |
| `shiki wit-bindings FILE.wit\|directory [--world NAME] [-o FILE.shiki]` | [Generate typed calls from WIT](../../guide/wit/) on standard output or in a new file |
| `shiki test [PATH] [--no-dbg] [--list] [--filter TEXT] [--failed] [-u\|--update-snapshots] [--watch] [--timeout-ms N] [--junit FILE] [--no-capture] [--policy FILE]` | [List and run Stage 2 tests with snapshots and JUnit XML](../../guide/tools/#run-stage-2-tests-in-ci). `--policy` [allows host operations](../../guide/tools/#test-code-that-uses-a-database-or-the-network) and runs the tests on the interpreter. LCOV requires `--frontend stage0 --coverage-lcov FILE` |
| `shiki test tests/foo.shiki` / `shiki test src/bar.shiki` / `shiki test tests/` | For a path inside a package, [find the enclosing `shiki.toml`, resolve its dependencies and run only the tests under that path](#test-part-of-a-package) |
| `shiki run -p NAME` / `shiki run --package NAME` | Run one member of a [workspace](../../next/packages/#workspace-batch-execution-workspace) |
| `shiki run PATH --target jit` / `shiki test [PATH] --target jit` | [Compile in-process with Cranelift and run](#cranelift-jit); the whole program is checked first, and anything unsupported exits with `SHK-B001` before it runs |
| `shiki science [--seed N] [--target cpu\|gpu] [--format json]` | Measure numerical error across tensor operations on CPU or GPU |
| `shiki fmt [PATH] [--check] [--stdout]` | Canonical code formatter |
| `shiki lint [PATH] [--fix] [--deny-warnings] [--format json]` | Stage 2 static lint checks (`SHK-W001`–`SHK-W013`, including Phase 17 syntax, `// shiki-allow`, `[lint]` severity) and safe auto-fixes (`--fix` refuses non-exact/synthetic/transformed spans instead of corrupting source). A package includes `tests/`. Warnings exit with 1, except that a formatting difference (`SHK-W002`) alone exits with 0 unless `--deny-warnings` is given |
| `shiki doc [PATH\|std.module] [--format json]` | Stage 2 query-backed Markdown/JSON API documentation (`pub` items, traits, effects, `invariant`/`requires`/`ensures` contracts, re-exports & associated constants) |
| `shiki show NAME [--impls] [--json\|--format json]` | Look up a type, function, method or trait and its implementations |
| `shiki repl` / `shiki lsp` / `shiki mcp [--stdio]` | Interactive REPL, Language Server, and Model Context Protocol server over stdio |
| `shiki inspect FILE [--format json]` / `shiki patch FILE PATCH.json [--format json]` | List typed holes (`?name`) and revisions, or fill every hole and re-check the program. Write `PATCH.json` from the JSON output of `inspect`; `shiki patch --help` shows its two forms |
| `shiki notebook FILE [--html \| --ipynb] [-o FILE] [--modules FILE.json] [--policy FILE] [--approve NAME ...] [--timeout-ms N]` | Reactive notebook execution & self-contained HTML / Jupyter `.ipynb` export. Each function without parameters is a cell, and statements outside a function are not allowed (`shiki notebook --stdio` starts JSON-RPC stdio mode) |
| `shiki notebook serve FILE [--port N] [--app] [--policy FILE] [--approve NAME ...] [--modules FILE.json] [--timeout-ms N]` | Serve a token-authenticated interactive notebook bound to `127.0.0.1` (`--app` hides source cells for dashboard mode) |
| `shiki prove [PATH] [--timeout-ms N] [--format json]` | Generate verification conditions from contracts and verify with Z3/cvc5 |
| `shiki <check\|prove> FILE --profile verified\|strict [--proof-terms] [--emit-certificate \| --certificate FILE]` | Check or prove with proof terms, emitting (`--emit-certificate`) or independently replaying (`--certificate FILE`) certificates (`shiki check` requires `--profile verified\|strict` for proof-term/certificate flags; `shiki prove` accepts them directly) |
| `shiki prove FILE --proof-terms [--certificate FILE] --emit-lean` | Export verification conditions and proof terms for Lean 4 checking (cannot be combined with `--emit-certificate` or `--format json`) |
| `shiki prove FILE --proof-terms --trust kernel\|checked\|solver [--solver z3\|cvc5\|z3,cvc5] [--timeout-ms N]` | Select proof-term trust level (`--trust`) and SMT solver(s) (`--solver`). For `shiki check`, add `--profile verified\|strict`. The default `--trust kernel` cannot be combined with `--solver` or `--timeout-ms` (use `--trust checked\|solver`) |
| `shiki kernel FILE [--emit-certificate \| --certificate JSON]` / `shiki model MACHINE.json` | Dependent equality proof kernel (with certificate emission/replay) and finite-state model checker. `shiki model --help` shows the input; a transition is `["draft", "review"]` or `{"from", "event", "to"}` as in `std.fsm` |
| `shiki debug [PATH] [--break LINE] [--steps N] [--interactive] [--format json]` | Step debugger (`--steps N` stops after N steps and exits with 0; `--break LINE` beyond EOF reports `SHK-D002`) |
| `shiki fuzz [PATH] [--seed N] [--iterations N] [--format json]` | Parser recovery and source-span fuzzer |
| `shiki bench [PATH\|--suite arrays] [--no-dbg] [--filter TEXT] [--warmup N] [--iterations N] [--target ...] [--baseline FILE.json] [--check-budget] [--format json\|--json]` | Measure mean, median, p95 and calls/sec for `@bench` functions (or `--suite arrays`); `--check-budget` validates Native `@budget` limits |
| `shiki profile [PATH] [--policy FILE] [--loops] [--format json]` | [Profile execution time and heap allocations by function and optionally by loop](../../guide/profile/) |
| `shiki add ALIAS --path DIR` / `shiki add ALIAS [--package NAME] --version REQ [--registry DIR]` | Add a local path or registry dependency |
| `shiki add ALIAS --git URL [--tag TAG \| --rev SHA \| --branch NAME \| --version REQ] [--subdir PATH]` | Add a Git repository dependency |
| `shiki remove ALIAS` / `shiki lock [DIR] [--registry DIR]` / `shiki update [DIR] [--registry DIR]` | Remove dependencies, resolve/update `shiki.lock`, or upgrade locked versions |
| `shiki publish [DIR] --registry DIR` / `shiki mirror URL NAME VERSION ED25519_HEX --registry DIR` / `shiki sbom [DIR] [--offline]` | Publish packages, verify and mirror signed archives, or generate a CycloneDX SBOM |
| `shiki <fmt\|check\|lint\|test\|doc\|build> [--workspace \| -p\|--package NAME]` | Batch-execute `[workspace]` members in deterministic topological order with independent per-member `shiki.lock` and cross-member version-drift reporting |
| `shiki doctor [--format json]` | List enabled features, Stage 2 embedding status (warns on Stage 0 builds), and external toolchain availability (including Wasmtime 51+ and Node.js 24.2+) |
| `shiki -V\|--version [-v\|--verbose] [--format json\|--json]` | Print version (`-v` / `--verbose` / `--json` also report commit SHA, `stage2Embedded`, and effective `primaryPipeline`) |
| `shiki compat [--against FILE] [--format json]` / `shiki abi [ARTIFACT --metadata FILE [--compatible]]` | Edition 2026 compatibility snapshot/diff and ABI 4/hash verification (`--compatible` accepts earlier stable same-major ABI 4 records such as `0.12.0`; historical ABI 3 records are rejected with `SHK-B002`) |
| `shiki cache info [--format json]` | Inspect build, legacy-generation, dependency (global & workspace), and failed-test cache paths, entry counts, and byte sizes |
| `shiki cache clean [--build] [--legacy] [--deps] [--failed-tests] [--all] [--dry-run] [--format json]` | Safely clean build, legacy-generation, and failed-test caches while preserving offline dependencies by default |
| `shiki policy explain [PATH] [--json\|--format json]` | Non-executing static inspection of required capabilities, call sites, and dependency effects (reports non-literal targets explicitly as `unknown`) |
| `shiki policy check [PATH] --policy FILE [--target interpreter\|native\|wasm\|wasm-gc\|wasip2] [--json\|--format json]` | Validate a policy file before execution using target-specific validators (Native / WASI / WasmGC / Interpreter), reporting missing capabilities, target rejections, `unknown` targets, and unused grants |
| `shiki policy bundle --policy FILE [-o FILE]` | Write one complete policy that includes the SQL of the libraries in `statements_from`, for programs that run without their packages ([ADR 0474](https://github.com/ks250206/shiki-lang/blob/main/specification/0474-library-sql-policy.md)) |
| `shiki guide [list\|TOPIC] [--lang en\|ja]` | Read the built-in language guide in English or Japanese |
| `shiki explain CODE [--format json]` | Show detailed explanation and fix guidance for a diagnostic code |
| `shiki help [COMMAND \| --all]` / `shiki <COMMAND> --help` | Print categorized CLI overview, full synopsis (`--all`), or per-command help (`-h` is equivalent; arguments after `--` go to the program) |

## Look up a declaration with `shiki show`

```sh
shiki show std.linalg.solve
shiki show std.linalg.Matrix.transpose
shiki show Array.map
shiki show dep.api.Widget
shiki show MyType.method
shiki show MyType --impls
shiki show MyTrait --impls --json
```

The distributed CLI checks the sources through Stage 2 without running `main` or tests. From a package, use a short name, a module path under `src/`, or a direct dependency alias. For example, `dep.Item` names a declaration exported by the dependency's `lib` module. Package lookup is read-only and uses locally available dependencies. Use `std.module.Item` to search a bundled module from any directory. `Array.map` is a lookup shortcut for `Iterator.map`. Write `xs.iter().map(f)` and append `.collect()` to get an array.

The default text includes the declaration, its location and documentation. `--impls` lists checked implementation declarations for a type or trait in the analyzed graph. A private item is inaccessible. A `pub(pkg)` item is visible within the current package. When several declarations match, retry with a qualified name from the diagnostic.

If a short name also matches an inaccessible package declaration, lookup fails and lists only visible candidates. Private standard-library helpers are excluded from short-name searches. For a type alias, `--impls` follows the resolved target. Byte types and their implementations appear under `std.bytes`, also when the package does not import it. Built-in types such as `Complex`, `Soa`, `Tensor`, `Channel` and `AsyncStream`, and members such as `Complex.real`, appear under `prelude`. A declaration in your sources takes precedence over a built-in one when you search by a single name.

When `Cat.name` matches both an inherent method and a trait method, `main.Cat.name` selects the inherent method. Use `shiki show '<main.Cat as Named>.name'` for the trait method. The names in `qualifiedName` and `error.candidates` preserve type arguments on both the target and the trait, as in `<main.Box[Int] as Tag>.tag` and `<main.X as From[Int]>.from`. Quote the whole name so the shell passes it as one argument.

### JSON schema version 1

`--json` writes one object to stdout. Every response has `schemaVersion: 1`, `query` (the supplied name) and `ok` (boolean).

| Field on success (exit 0) | Meaning |
| --- | --- |
| `symbol` | `name`, `qualifiedName`, `kind`, `visibility` (`public` or `package`), `module`, `package` (dependency alias for dependencies), `signature`, `documentation` and `location` |
| `symbol.location` | `path`, half-open UTF-8 byte offsets `start` and `end`, one-based `line` and Unicode character `column`. Built-ins have a null location. |
| Signature fields in `symbol` | `typeParameters`, `bounds`, `effects`, `requires` and `ensures` are string arrays. `parameters` contains objects with `name` and `type`. Unnamed built-in arguments have empty names. `returnType`, `receiver` (built-in receiver pattern) and `effectRow` (open row variable) are nullable strings. |
| `impls` | Empty unless requested. Each entry has `target`, `trait`, `signature`, `typeParameters`, `bounds`, `package`, `module`, `location` and `origin` (`handwritten`, `builtin-derive` or `external-derive`). A derive points to its application. The qualified trait identifies the template's owner. |

On failure, `ok` is false and `error` contains `code`, `message` and a sorted `candidates` array of qualified names (empty unless ambiguous). Lookup errors such as `private`, `unresolved`, `ambiguous`, `invalidTarget` and analysis failures exit 1. Invalid arguments exit 2.

## Offline language guide

`shiki guide` and `shiki guide list` list the topics in this executable. Choose
`generics`, `traits`, `effects`, `contracts`, `testing` or `performance`. Each
entry includes a complete example. Save it as `main.shiki` and run the command
shown below it. No project, repository checkout or network connection is needed.
Pipes receive plain text.

```sh
shiki guide list
shiki guide effects --lang en
shiki guide --lang ja testing
```

An explicit `--lang en` or `--lang ja` wins. Otherwise the first nonempty value
of `SHIKI_LANG`, `LC_ALL`, `LC_MESSAGES`, then `LANG` decides. Locale names such
as `ja_JP.UTF-8` and `ja-JP` select Japanese. Missing or unsupported locales
fall back to English. An invalid flag value or unknown topic exits with
status `2`. The CLI suggests a topic if it finds a close match.

Use `shiki doc` for API documentation, `shiki explain SHK-T001` for a diagnostic
and `shiki show Array.map` for a symbol.

To update a topic, find its `shiki-guide` comment in both language trees
under `docs/src/content/docs/` (English under `en/`). Edit the summary in the
comment, the following paragraph and the first Shiki code block together.
Cargo embeds these excerpts at build time. Run
`cargo test --locked -p shiki-cli --test suite cli_guide -- --test-threads=1`
to check the text and execute the examples in both languages.

### Fields of `shiki doc --format json`

The top level has `schemaVersion` (`2`) and the arrays `functions`, `types`,
`constants`, `reexports` and `theorems`. Every element except a theorem has
these three fields:

| Field | Example | Meaning |
| --- | --- | --- |
| `name` | `"el"`, `"Point.area"` | Name inside the module. Methods and variants have the name of their type |
| `module` | `"lib"`, `"shapes.core"` | Module that declares the item, or re-exports it in `reexports` |
| `qualifiedName` | `"lib.el"` | `module` and `name` joined with `.` |

They do not depend on how many modules the package has, or on whether you
pass a file, a directory or `--workspace`. For a file outside a package,
`module` is the file name without `.shiki`. For a standard module such as
`std.web` it is that name.

`schemaVersion` 1 (up to v0.14.2) had neither `module` nor `qualifiedName`, and
`name` became `lib.el` when a package had two or more modules. Read
`qualifiedName` where you need that form. Markdown headings are unchanged.

## Function benchmarks and Stage 1 tools

Mark a zero-argument function returning Unit with `@bench`. Use `--filter TEXT` to select qualified names by substring. Pass inputs and results through `bench.black_box` to discourage constant folding and removal of unused computations.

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

Use `--target cpu,gpu` for the examples in `benchmarks/gpu/`. They use Stage 2 constructors such as `.filled()` and `.ones()`. For `interpreter,gpu`, construct tensors from arrays, for example `Tensor[F32, 2]([1.0, -2.0])`. Use `native,gpu` for shared operations such as scalar arithmetic. Native AOT does not support tensors.

Choose one or more comma-separated targets from `interpreter` (default), `cpu`, `gpu`, `jit`, `native`, `wasm`, `wasip2`, `wasm-gc` and `js`. After `--warmup N` calls (0–10000, default 3), each case calibrates its own batch size toward 1 ms. Set `--iterations N` (1–10000) to fix calls per sample. The ten timed samples exclude calibration, compilation and process startup.

JSON contains `schemaVersion` 1, `target` and `benchmarks`. Each row gives `target`, `name`, `warmup`, `iterations`, `samples`, per-call `minNs`, `meanNs`, `medianNs`, `p95Ns`, `maxNs` and `opsPerSec`. A matching target and name in `--baseline FILE.json` adds `baselineMedianNs`, `deltaPercent` and `regression`. A positive delta means slower execution and does not fail the command.

Build the experimental driver with `cargo run --locked -p shiki-cli --example stage1 -- ./stage1`. Run `./stage1 test main.shiki --format json` for plain zero-argument native tests with diagnostics on stderr and the summary on stdout. Both this command and `./stage1 bench main.shiki` support `--filter`. Stage 1/2 time native calls in one process by default. For a standalone stage binary, targets outside `native`, `cpu`, `gpu` and the CPU/GPU pair require the Rust `shiki` executable beside the stage binary or its path in `SHIKI_BENCH_DRIVER`. Only run trusted inputs.

Use `./stage1 lsp` or `shiki run compiler/main.shiki -- lsp` over stdio for diagnostics, go-to-definition and hover. Unsaved buffers take precedence and incremental edits use UTF-16 positions. The interpreter needs read access for dependencies on disk. [ADR 0300](https://github.com/ks250206/shiki-lang/blob/main/specification/0300-self-hosted-test-bench-and-lsp.md)

In the Stage 0 interpreter, `Cli.read_frame` has the `Console` effect and requires `cli_input` for live stdin unless input was supplied in advance. Headers are limited to 8 KiB and payloads to 16 MiB. Native Stages 1–3 expose it only under `compiler-bootstrap`. The `user` profile omits it from `shiki-rt`.

### Incremental builds

The Stage 2 driver reuses module types and resolved references for `check`, `build`, `run`, `test` and the self-hosted LSP. Editing an ordinary function body can leave other modules valid. Native builds reuse Core only when all inputs match. Verification, optimization, object emission and linking still run. Each invocation runs the requested program or tests.

- Use `shiki check main.shiki --no-cache` or set `SHIKI_NO_CACHE=1` to bypass compiler and C runtime caches. Package downloads have a separate cache.
- Set `SHIKI_CACHE_TRACE=1` for `hit` and `miss` records on stderr. A graph hit skips individual module lookups.
- Set `SHIKI_CACHE_DIR` to an absolute directory only you can write. The defaults are `SHIKI_BUILD_CACHE`, then the user cache. Keep the `stage2-v1` subdirectory private because entries can contain source text. Remove it while the compiler is idle to rebuild the cache.
- `stage2-v1` holds at most 1 GiB by default. Above that, the entries unused for the longest time are removed automatically. Set `SHIKI_CACHE_MAX_SIZE` to change the limit (for example `512M` or `4G`; `0` or `unlimited` removes it). A result larger than the limit is not stored. `shiki lsp` only reads the cache and never removes or updates entries.
- `--save-temps` and `--policy` bypass the incremental cache. A normal user capture may still reuse the C runtime. Compilation continues if storage is unavailable. The public `--emit core` and `--emit core-json` formats are unchanged.

#### Reading a cache report

```sh
shiki check . --cache-report
shiki test . --filter selected --cache-report=json
shiki check . --format json --cache-report=json
shiki run . --target native --cache-report=json
```

The first command prints a summary to stderr. The second adds one JSON line with a `cacheReport` object (schemaVersion 1) to stderr. Select that line separately from test results and `SHIKI_CACHE_TRACE=1` lines. With `--format json`, either report flag writes the object wrapped in `cacheReport` to `.shiki/cache-report.json` in the working directory instead. This keeps diagnostic and test JSON intact. The file is replaced atomically on success. A failed write can leave a previous report in place. For automation, use a fresh writable directory for each run or remove the old file first. Reporting is best effort and leaves stdout and the exit status alone.

Use the flag for one Stage 2 check, test or run. Host-only routes such as Stage 0, `--watch`, `--all` and workspace batches (including `--workspace`, `-p` and `--package`) reject it.

Read `import`, `graph` and `module` in order. The additional `adapted` stage counts module lookups across passes that rewrite arguments and trait object conversions. Its counters stay at zero when checking finds no rewrite is needed. Each counts `hit`, `miss`, `not_queried` and `restore_failed` separately. A `store_skipped` counts a write decision and can accompany a miss. Look under `reasons` for counts by outcome and cause.

- A warm check can show `graph.hit = 1` and `module.reasons.not_queried.graph_hit = 60`. All 60 module lookups and body checks were skipped. In this case, `adapted.reasons.not_queried.graph_hit = 1` counts one bypass of the entire rewrite stage. The graph entry does not record how many modules would have been rewritten. `host_replay` marks a hit that also restored host translations from the entry, again without checking. After a graph hit, `check` only loads sources, makes keys and restores the result. Tests skip the graph (`test`), consult module tables and execute the selection. Interpreter and JIT runs skip the executable graph (`in_process`) and consult module tables.
- An absent key has cause `unknown`. A body edit may miss one table and a declaration edit may miss many, but the current key alone cannot explain why a previous entry is absent. The legacy trace records raw reads, so its counts can differ.
- A restore can fail because the path is not a regular file (`not_file`), the read failed (`read_failed`), the entry is truncated (`truncated`), the checksum differs (`checksum`), or the payload is empty (`empty`), invalid UTF-8 (`invalid_utf8`) or incompatible (`schema`).
- If one table fails to decode (`decode`), that module is checked again. Valid tables remain reusable. A successful check can replace the broken entry.
- `full_check` counts fallbacks, including `no_cache`, `policy`, `cache_unavailable`, mismatched module counts or paths (`module_count`, `module_path`), and `prelude_retry`. A key generation failure identifies the key as `source_key`, `graph_key`, `interface_key`, `context_key` or `module_key`. The last three trigger a full check. `implicit_imports` bypasses import lookup. `not_reached` means the driver never reached that stage.
- If package-wide move checking fails before module lookup, `not_queried.check_failed` counts the skipped lookups. `store_skipped.check_failed` counts uncached modules that could not be saved after type checking failed, and the graph if a check would have saved it. The graph of a package that hands over to the host has no entry either (`host_requirement`). Tests never store a graph.
- A module with a method body dependency (`reread`) or pending warnings (`warnings`) is checked again. An unencodable declaration reference gives `declaration_reference`. A failed write gives `write_failed`.
- A public edit invalidates transitive importers. Changes affecting global lookup, including entry file declarations, trait implementations and macro or derive helpers, can invalidate the whole graph. A change to move checking’s `strict` flag, even from using `MustConsume` in a function body, also invalidates all modules. The compiler checks `@no_alloc` and `local` against the merged tables on every inference pass.

`timings_us` gives wall-clock microseconds for source loading and traversal (`load`), import discovery on reparse (`parse`), the choice between Stage 2 and the host (`route`), module loading and name resolution (`resolve`, including parsing inside the resolver), inference and adaptation (`typecheck`), cache reads and decoding (`restore`), host key generation (`key`, including compiler identity), host translations (`host`) and cache writes (`store`). Everything else, such as linking and running tests, is `other`. Each moment counts once, so the phases add up to `total` apart from rounding. A zero can mean a skipped phase or less than one microsecond.

To reproduce the comparison, run `python3 scripts/bench_incremental.py PATH_TO_STAGE2 --report-modules 60` from the repository root. It includes a synthetic directory root and one module with a default argument call. Use `--mixed-modules 64` to include native execution, generic kernels, default arguments, trait conversions and derives.

### Cache Management (`shiki cache`)

Shiki separates caches into four categories so you can reclaim disk space without breaking offline builds (`--offline` / `--locked`):

- **Build cache**: active incremental compilation cache (`stage2-v1`) and C99 runtime object cache (`dev-rt-v1`, `runtime-locks`).
- **Legacy generations**: confirmed retired cache directories no longer referenced by the current toolchain (`cargo-v1`, `runtime-v1`, `native-v1`, `incremental-v1`) and strictly older numeric generations of active families (`stage2-v*`, `dev-rt-v*`, `test-v*`). Future generations and unrelated directories are preserved.
- **Dependency cache**: global Git bare mirrors and verified bundles (`$SHIKI_CACHE_DIR/git` or `~/.shiki/cache/git`) and, when inside a package, workspace registry bundles (`.shiki/cache`).
- **Failed-test records**: state files used by `shiki test --failed` (`$SHIKI_TEST_CACHE/test-v1`, else `$XDG_CACHE_HOME/shiki/test-v1`, `~/.cache/shiki/test-v1`, or `%LOCALAPPDATA%\shiki\test-v1`).

```sh
shiki cache info
shiki cache info --format json
shiki cache clean --dry-run
shiki cache clean                 # removes build, legacy, and failed-test caches; preserves dependencies
shiki cache clean --legacy        # removes only obsolete legacy generations
shiki cache clean --build         # removes active build cache and legacy generations
shiki cache clean --failed-tests  # removes only failed-test records
shiki cache clean --deps          # removes global and workspace dependency caches
shiki cache clean --all           # removes all four cache categories
```

`shiki cache info` never creates missing directories. Its `incremental limit` line (`categories.build.incrementalLimitBytes` in JSON, `null` for none) shows the limit from `SHIKI_CACHE_MAX_SIZE`. Both `info` and `clean` check `symlink_metadata` and never follow symlinks outside the cache.

### Policy Diagnostics (`shiki policy explain` / `shiki policy check` / `shiki policy bundle`)

Shiki provides fail-closed static policy inspection and pre-execution verification without auto-generating permissive allowlists (there is intentionally no `policy init` command):

- **`shiki policy explain [PATH] [--json|--format json]`**: Uses the strictly non-executing Stage 2 `module-info` query and static host-call analysis across the target source/package and all resolved dependencies to list every required capability kind, declaring module, and call site. Any target value (URL/address, filesystem path, environment variable name, SQL statement, command arguments) that cannot be statically determined is explicitly reported as `unknown` rather than guessed.
- **`shiki policy check [PATH] --policy FILE [--target interpreter|native|wasm|wasm-gc|wasip2] [--json|--format json]`**: Reuses the target-specific policy validators in `compiler_host.rs` (`native`, `wasm`/`wasip2`, `wasm-gc`, and `interpreter`) to validate `FILE` before execution, diagnosing target-specific incompatibilities, unsupported target operations, missing capabilities or denied concrete targets (non-zero exit), statically `unknown` dynamic targets (fail-closed warning), and overly broad/unused grants in `FILE`.
- **`shiki policy bundle --policy FILE [-o FILE]`**: Reads the SQL of the libraries in `statements_from`, verifies it against `shiki.lock`, and writes the policy with all of it in `statements`, to stdout or to the `-o` file. `--target native` and standalone executables refuse a policy with `statements_from`, so give them this output. The source policy is never overwritten.
- **JSON streams & conservative handler analysis**: With `--json` / `--format json`, policy reports (including failing `policy check` diagnostics with exit code `1`) are written to `stdout`, while CLI usage errors (exit code `2`) and source-loading/parse errors emit structured JSON on `stderr`. Host-handler scoping is conservative and intraprocedural: direct handled task calls (such as `Fs.handle_read(Fs.read_text(...), cb)` or `Db.handle(Db.begin(...), cb)`) are discharged, whereas eagerly evaluated argument expressions inside handled calls are never discharged and helper functions invoked under `Clock.handle(tick(), ...)` / `Db.handle(txn(), cb)` remain conservatively reported.

```sh
shiki policy explain app.shiki
shiki policy explain . --json
shiki policy check app.shiki --policy policy.json --target native
shiki policy check app.shiki --policy policy.json --target wasm --json
shiki policy check . --policy policy.json --target interpreter --locked --offline
shiki policy bundle --policy policy.json -o policy.bundle.json
```

### Stage 2 Unified CLI (ADR 0309)

Pass command arguments after `--`. For example, `shiki run examples/cli-tool.shiki --target js -- --help` uses Node.js. Stage 2 builds a static schema for `std.cli.parse` on Node.js, Native and both WASI commands. See [target support](../targets/) for host requirements and Core optimization switches such as `SHIKI_OPT_DISABLE=tail-rec`.

Stage 2 accepts a source file, package directory or `shiki.toml`. Use `--locked` to require a current lockfile for local path dependencies. Native is the default. JIT runs in process and has no build artifact. JS emits a source map alongside the module. JS and WasmGC use Node.js, direct WASI uses Wasmtime 51 or later, and proofs use Z3. Run trusted inputs only.

Stage 2 emits Preview 1 directly without rustc. Use `--policy FILE` with
`run`, `build` or `bench --target wasm`. Build validates the policy and
leaves grants out of the module. Supply the policy again at run time.
Paths are relative to the policy. Only listed environment names are visible.
Use `--` before guest arguments.

```json
{"files":{"root":"data","allow":["read","create"]},"environment":["LANG"],"clock":true,"random":true}
```


```sh
./stage2 check . --locked --format json
./stage2 build src/main.shiki --target js -o app.js
./stage2 run . --target jit
./stage2 run . --target wasm-gc
./stage2 run . --target wasm
./stage2 prove . --timeout-ms 5000 --filter inc
```

[ADR 0309](https://github.com/ks250206/shiki-lang/blob/main/specification/0309-stage2-unified-cli-packages-and-prove.md)

## Self-Hosted Lexer

The `compiler/` directory of the repository holds the first stage of the compiler written in Shiki: a lexer ([ADR 0259](https://github.com/ks250206/shiki-lang/blob/main/specification/0259-selfhost-shiki-lexer.md)). It produces the same tokens, UTF-8 byte spans and `SHK-L001`/`SHK-L002` diagnostics as the `shiki_syntax` lexer.

```sh
shiki run compiler/main.shiki --stdin < examples/hello.shiki
```

Each token is printed as one `Kind start end` line, with byte offsets. A literal is followed by ` = value | negated value`. Diagnostics come last, as `! code start end message`. `compiler/` passes `shiki check`, `shiki fmt --check` and `shiki test compiler/lexer.shiki`. `cargo test -p shiki-cli --test selfhost_lexer` checks that it matches the Rust lexer. Add `-- --ignored` to also check the native, JavaScript and WASM targets.

### Experimental parser and formatter

The repository driver accepts three additional stages ([ADR 0278](https://github.com/ks250206/shiki-lang/blob/main/specification/0278-self-hosted-shiki-parser-and-formatter.md)). Each reads one source file from standard input.

```sh
shiki run compiler/main.shiki --stdin -- parse < examples/hello.shiki
shiki run compiler/main.shiki --stdin -- recover < examples/hello.shiki
shiki run compiler/main.shiki --stdin -- fmt < examples/hello.shiki
```

`parse` prints the CST in postorder, then `--` and the normalized program from `ast.describe_program`. Declarations precede bodies. Expressions follow their children. Source spans are half-open UTF-8 byte ranges. Macro calls, constant initializers and `comptime` blocks remain unevaluated. `recover` keeps error nodes and appends diagnostics. `fmt` writes formatted source or a diagnostic. The regular CLI uses the Rust parser. Run `cargo test -p shiki-cli --test selfhost_parser` to compare both implementations across the repository corpus.

### Experimental Compile-Time Evaluation

The `comptime` stage applies macro expansion, `const` evaluation and `comptime` block folding to the result of `parse` ([ADR 0293](https://github.com/ks250206/shiki-lang/blob/main/specification/0293-self-hosted-shiki-comptime-evaluation.md)).

```sh
shiki run compiler/main.shiki --stdin -- comptime < examples/comptime.shiki
```

The CLI runs both passes. The first expands macros, substitutes constants and folds closed blocks in up to 16,384 steps. The second checks deferred blocks, including untaken branches, then evaluates pure local functions. A block cannot capture runtime locals or perform effects. Successful output contains the materialized expressions followed by constant initializers, macro expansions and array uses. The first diagnostic appears as `! code start end message`.

Each deferred block gets 200,000 steps and a call depth of 64. Arrays may contain up to 4,096 elements, strings up to 65,536 UTF-8 bytes and a value up to 262,144 bytes in total. Limit errors point to the block. Arithmetic and assertion failures point to the failing expression. The evaluator supports a single-file subset and does not resolve generic traits or run host code. Run `cargo test -p shiki-cli --test selfhost_comptime` to compare the syntax pass and the checked results with Rust.

### Experimental Name Resolution and Type Inference

The `check` stage applies name resolution and type inference to the result of `comptime` ([ADR 0294](https://github.com/ks250206/shiki-lang/blob/main/specification/0294-self-hosted-name-resolution-and-type-inference.md)).

```sh
shiki run compiler/main.shiki --stdin -- check < examples/hello.shiki
```

The output has two kinds of lines, each sorted by span. A `def site declaration` line gives the declaration of each name use. A `type span Ty` line gives the type of each expression and binding. Spans are `file:start:end` in UTF-8 bytes. If type checking fails, the stage prints only the first diagnostic, as `! code span message`. The code, the span and the message, including any "did you mean" hint, are the same as in the Rust checker.

The stage covers scopes and shadowing, imports and visibility, duplicate declarations, written types and type aliases, generics and explicit type arguments, closures, patterns, records, inherent methods and built-in methods. It also checks effect rows, scoped handlers, async tasks, trait implementations and bounds, contracts, ghost expressions and record invariants ([ADR 0295](https://github.com/ks250206/shiki-lang/blob/main/specification/0295-self-hosted-effects-traits-and-contracts.md)). It checks unit arithmetic, Complex component types, Tensor shapes and dtypes, and parameters and loss functions for automatic differentiation, including struct parameters ([ADR 0308](https://github.com/ks250206/shiki-lang/blob/main/specification/0308-self-hosted-units-tensor-and-autodiff-checking.md)). It checks bitfield widths and overlap, packet byte order, generic `Codec` conversions, `@serde` field options and `Soa[T]` row and column operations ([ADR 0307](https://github.com/ks250206/shiki-lang/blob/main/specification/0307-self-hosted-layouts-codecs-and-soa.md)). Pass a package of several files to `check.check_package` in `compiler/check.shiki`. Run `cargo test -p shiki-cli --test selfhost_check` to compare it with Rust on every module of `compiler/` and on the repository examples. All 193 programs without imports match Rust (100%, zero entries in `KNOWN_GAPS`). The checker covers type-qualified calls such as `Box[U8].of(200)`, optional chaining, nested `dyn Trait` conversions, local views and collection builders. Core supports explicit function type arguments and ordinary `?` propagation. Generic inherent impls and optional-chain rewrites remain outside Rust Core ([ADR 0306](https://github.com/ks250206/shiki-lang/blob/main/specification/0306-self-hosted-associated-calls-optional-chaining-and-collections.md)).

The self-hosted checker runs without a solver. `check.obligations(sources)` returns source descriptors after successful checking. `solver.encode` writes one UTF-8 record per clause as `vc1 file owner kind expression start end`. The expression index refers to the same module arena. The Rust `shiki prove` command builds verification conditions separately. Its default Z3 path runs `z3 -smt2 <file>` with an SMT-LIB timeout and a shared wall-clock budget. It reads at most 1 MiB of stdout. A timeout, an error or `unknown` cannot prove a condition. This process boundary provides no memory sandbox. See ADR 0295 for the protocol and trust assumptions.

### Experimental HIR and Core lowering

The self-hosted `lower` stage expands and checks one source file, specializes functions, and verifies the resulting Core program before printing its unoptimized `shiki-core v1` dump.

```sh
shiki run compiler/main.shiki --stdin -- lower < tests/conformance/option.shiki
cargo test --locked -p shiki-cli --test selfhost_lower
```

Use `lower.package` with an array of path and source pairs for imports. The entry path is `@`. A failure prints one `! code file:start:end message` line. Unsupported lowering reports `SHK-B001`. The #497 suite compares exact dumps, runs both verifiers and compares CoreVm output and traps for executable cases. [ADR 0296](https://github.com/ks250206/shiki-lang/blob/main/specification/0296-self-hosted-hir-and-core-lowering.md)

### Experimental JS and WasmGC Output

The self-hosted `emit-js` and `emit-wasmgc` stages generate output from the Core program that `lower` builds. `emit-js` prints ESM with a Source Map v3. `emit-wasmgc` prints the module in hex, in the portable UTF-8 bridge form that `SHIKI_WASMGC_JS_STRING=off` selects. Both stages aim for the same bytes as `shiki build --target js --pipeline core` and `--target wasm-gc`. An async `main` becomes a state machine before WasmGC emission.

```sh
shiki run compiler/main.shiki --stdin --policy policy.json -- emit-js main.shiki out.mjs 0 math=math.shiki < main.shiki
shiki run compiler/main.shiki --stdin --policy policy.json -- emit-wasmgc math=math.shiki < main.shiki
cargo test --locked -p shiki-cli --test selfhost_web
```

The fourth `emit-js` argument is the line count of the shared runtime prefix. The output is the JS, a line with only NUL, and then the map. Map columns count UTF-16 code units, including for a BOM, CRLF, Japanese text and astral characters. Each `NAME=PATH` adds an imported module in file id order. The policy must grant `read_root`. A failure prints one `! code file:start:end message` line.

The #499 suite checks byte-for-byte agreement with Rust for JS, source maps and WasmGC across transitive and diamond imports. It exercises array updates, qualified enum variants, `Array[dyn Val]` and string `match` alongside the 68 exact Core dumps and 59 paired CoreVm runs from #497. Bare `Channel` means `Channel[String]`. WasmGC reports SHK-R003 for failed assertions and shows both operands for comparisons. Core JS rejects `assert` as Rust does. See [ADR 0298](https://github.com/ks250206/shiki-lang/blob/main/specification/0298-self-hosted-js-and-wasmgc-codegen.md).
### Core IR Dump and Verifier

`compiler/` also holds a Core IR reader, dumper and verifier ([ADR 0264](https://github.com/ks250206/shiki-lang/blob/main/specification/0264-selfhost-core-ir-dump-and-verifier.md)). It reads the `shiki-core v1` text that `shiki_interpreter::ir::dump_core` prints from standard input and prints it again. A `--` line and the verification report follow.

```sh
shiki run compiler/main.shiki --stdin -- core < program.core
```

`shiki build <file> --target core-ir` produces that input. It does not run the program; it writes the canonical dump of the lowered and verified Core IR to standard output, or to `-o FILE` ([ADR 0263](https://github.com/ks250206/shiki-lang/blob/main/specification/0263-executing-verified-core-ir-on-phase0-vm.md)). A program outside the Core subset, `--pipeline legacy` and `--bindings` all exit with `SHK-B001` without writing the `-o` file. The output can be piped straight into the Shiki reader:

```sh
shiki build app.shiki --target core-ir | shiki run compiler/main.shiki --stdin -- core
```

A program that verifies prints one `ok` line. Otherwise each violation is one `function declaration block instruction value span kind` line, for example `f1 - b3 i0 v5 @2:39..82 TypeMismatch(Int, Bool)`. A missing part is `-`. The order and the kinds are those of `ir::verify`. Text that is not a dump prints `! line N: reason`. `cargo test -p shiki-cli --test selfhost_ir` checks that the dump matches the Rust one byte for byte and that the rejection reasons match on every case of the shared corpus `compiler/ir_corpus.shiki`. Run the same test with `SHIKI_BLESS=1` to regenerate the corpus. `shiki test compiler` checks every corpus case in Shiki alone.

### Linking Core from Shiki

```sh
shiki run /path/to/compiler/main.shiki --stdin --policy policy.json -- link OUTPUT CC TARGET PREFIX < core.json
```

Run in the output directory with `files.root` set to that directory and `files.temp` set to `.`. The Shiki driver stages `core.json` and calls `shiki_emit_v1(Array[Int]) -> Int` with the directory as Unicode scalars. Grant the matching trusted library (`libshiki_compiler.dylib`, `libshiki_compiler.so` or `shiki_compiler.dll`), file read/create/modify and the exact linker argv and environment. Use an absolute CC and target `msvc` or `host`. For input above 4 MiB, omit `--stdin`, append a relative JSON path after PREFIX and raise `file_limit` (up to 64 MiB). The [policy example](https://github.com/ks250206/shiki-lang/tree/main/crates/shiki-cli/examples/link_core) accepts that path after OUTPUT.

### Experimental Stage 1 native compiler

Build the trusted Shiki compiler with the Stage 0 builder. The resulting executable reads imports relative to the entry directory and accepts a single file on standard input (`--stdin` or `-`).

```sh
cargo run --locked -p shiki-cli --example stage1 -- ./stage1
./stage1 check examples/modules/main.shiki
./stage1 build examples/modules/main.shiki -o ./points
./points
./stage1 run examples/modules/main.shiki
printf 'fn main() effects { Console } { println(42) }\n' | ./stage1 build --stdin -o ./answer
./stage1 build examples/modules/main.shiki --emit clif
./stage1 fmt --check examples/modules/main.shiki
```

The module example prints 25. Choose `--emit core|core-json|clif|obj|exe` (default `exe`). CLIF includes the Shiki ABI plan followed by the host Cranelift listing. Executables and objects require `-o`. Use `--cc`, `--target-env host|msvc` and `--staging-prefix` to configure linking on the host. Keep staging on the output filesystem. This compiler runs with the caller’s privileges. Use trusted sources and linker commands. [ADR 0297](https://github.com/ks250206/shiki-lang/blob/main/specification/0297-self-hosted-native-codegen-and-cli.md)

In Stage 2, the opening comments of `--emit clif` show the ownership plan before Core optimization and reference count elision. Read the following Cranelift instructions to see the generated code. [ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md) explains which values must survive a call, unwind or suspension and how to compare the Rust and Shiki plans.

### Compare Stage 1 builds

`stage1 build ENTRY -o OUT --save-temps DIR` retains Core JSON including source text, the Core dump, object, C runtime and target in a new directory on the output filesystem. From the repository root, use two fresh directories for the captures.

```sh
python3 scripts/selfhost_determinism.py capture ./stage1 examples/modules/main.shiki a --name out_a
python3 scripts/selfhost_determinism.py capture ./stage1 examples/modules/main.shiki b --name out_b
python3 scripts/selfhost_determinism.py compare a b
```

The JSON report gives byte counts and SHA-256 hashes or the earliest differing stage and zero-based byte offset. A mismatch exits with status 1.

For trusted compiler sources, pass both `--profile compiler-bootstrap` and `--compiler-host LIB` to `build`. Only this profile accepts immediately awaited host calls. The default user profile does not link the compiler library. Keep the matching shared library beside the resulting compiler. The capture tool does this automatically.

On macOS, after building Stage 1, run the following commands. On Linux use `libshiki_compiler.so` instead.

```sh
python3 scripts/selfhost_determinism.py capture ./stage1 compiler/main.shiki bootstrap-a --name stage2 --compiler-host target/debug/libshiki_compiler.dylib
./bootstrap-a/stage2 build examples/modules/main.shiki -o ./example
./example
```

Comparison checks the toolchain first, then Core, program object, runtime object and executable. For different producers, `compare A B --ignore-producer` skips only the producer identity check. [ADR 0301](https://github.com/ks250206/shiki-lang/blob/main/specification/0301-self-hosted-build-determinism.md)

### Four-stage bootstrap

From the workspace root, use stable Rust, a C toolchain, Python 3 and Node 24 or later. The Rust builder produces Stage 1. Each successive compiler rebuilds the same source tree in a fresh directory.

```sh
python3 scripts/selfhost_bootstrap.py --release --report target/selfhost-bootstrap/report.json --failure-artifacts target/selfhost-bootstrap/failure-repro
```

The CI selfhost job checks 16 cases per stage, including native trap spans and WasmGC execution. Inspect `stages` for counts, case digests, build times and sizes, and `parity.stage2EqualsStage3` for byte equality. A mismatch exits with status 1. Use `parity.firstDifference` to locate the first differing artifact and zero-based offset. Failure captures include source text. See [ADR 0302](https://github.com/ks250206/shiki-lang/blob/main/specification/0302-stage2-stage3-bootstrap-byte-parity.md) for measurements and scope.

Map and Set now use persistent AVL trees for O(log N) insertion and removal. On an Apple M4 Max running macOS 27.2.1, Stage 2 took 115.450 s and Stage 3 took 311.043 s including capture. Stage 3 was about 1.51× as fast as the 468.711 s run in ADR 0302. All four stages passed 16/16 cases. Both Core files, both objects and the 28,361,704-byte executable matched byte for byte. See [ADR 0303](https://github.com/ks250206/shiki-lang/blob/main/specification/0303-persistent-balanced-tree-map-set.md) for measurement conditions and hashes.

## Test part of a package

<span id="パッケージの一部をテストする"></span>

```sh
shiki test                    # every test in src/ and tests/
shiki test tests/foo.shiki    # only the tests in this file
shiki test src/bar.shiki
shiki test tests/             # only the tests under tests/
```

Given a file or directory, `shiki test` looks for `shiki.toml` there and in the directories above. If it finds one, it resolves the dependencies of that package and runs only the tests under the path. A file in `tests/` can import its own package (`import req.m`) and the dependencies in `shiki.toml`. Tests of imported modules outside the path do not run. Pass `shiki.toml` itself or the package directory to test the whole package. This also works with `--target jit`, `--filter`, `--list` and `--watch`.

Without a `shiki.toml`, the file or directory is tested on its own. If the manifest is broken or a dependency cannot be resolved, only a file without imports still runs on its own. Anything else reports the error, such as `SHK-I004`.

## Cranelift JIT

`shiki run --target jit` and `shiki test --target jit` lower the whole checked program to Core IR, verify it, compile it to machine code with Cranelift and only then run it ([ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md)). The default `shiki run` and `shiki test` are unchanged. The shared JIT and development object generator supports checked Int arithmetic, scalar comparisons and assertions, records, enums, guarded matches, closures, dynamic calls, arrays, strings, views, contracts, `?`, `defer`, `errdefer` and Console output within Core IR. Plain `@test` functions accept `--timeout-ms`. Exit codes, text and `--format json` diagnostics (code, message, UTF-8 byte span, and the `SHIKI_BACKTRACE` backtrace) and `shiki test` reports match the interpreter. The self-hosted compiler lowers tests with forms that the host lowering does not support, such as `Soa[T]` and struct literals with defaults (`Cfg { a: 10, .. }`).

```sh
shiki run app.shiki --target jit
shiki test app.shiki --target jit --format json
```

If any construct is outside the subset (F64, tensors, async, OS effects, `@test(...)` and so on), nothing runs, not even the supported tests: the first one is reported as `SHK-B001`, and there is no fallback to the interpreter. `--pipeline legacy`, `--coverage-lcov`, `--watch`, `--policy`, `--stdin`, program arguments after `--` and `shiki build --target jit` are rejected.

Native builds use Cranelift and the C99 runtime. Extended standard library calls link bundled providers.

With `SHIKI_JIT_TIMINGS=FILE`, each run appends one JSON line with the time spent loading and type checking (`frontendUs`), lowering and verifying Core IR (`lowerUs`), compiling with Cranelift (`codegenUs`), in the first execution (`executionUs`) and since the process started (`processUs`). With `SHIKI_JIT_ITERATIONS=N`, `run` also calls the same compiled `main` N more times and records the per-iteration median and p95. `python3 -B scripts/bench_jit.py` measures fresh processes and summarizes medians and p95s.

## Diagnostic Code Families

Run `shiki explain CODE` (or `shiki explain CODE --format json`) for targeted fix guidance on any code below.

| Code | What to check |
| :--- | :--- |
| `SHK-L001` / `SHK-L002` | Lexer errors: unterminated delimiters, invalid escape sequences, or out-of-range numeric literals |
| `SHK-F001` | Formatter aborted because formatting could not preserve the token stream; check syntax first |
| `SHK-P001` | Parser syntax errors: delimiters, separators, and enclosing declaration syntax |
| `SHK-C001` / `SHK-C002` / `SHK-C003` | Compile-time `const` / `comptime` / `macro` purity (`SHK-C001`), size or nesting limits (`SHK-C002`), and division, shift, or `Int` overflow (`SHK-C003`) |
| `SHK-C004` | Cycle between `const` initializers; break the cycle with a literal value |
| `SHK-N001` / `SHK-N002` | Undefined name / spelling / import (`SHK-N001`) or duplicate declaration / binding (`SHK-N002`) |
| `SHK-N003` | Enum variant names must start with an uppercase letter |
| `SHK-N004` | Visibility violation: private or `pub(pkg)` item, field, or method is not accessible here |
| `SHK-N005` | Notebook cell cycle or unsupported top-level declaration |
| `SHK-I001` | Source/cache I/O error: missing path, invalid UTF-8, or unwritable file/directory |
| `SHK-I002` / `SHK-I003` | Module resolution path mismatch (`SHK-I002`) or cycle/depth limit in the import graph (`SHK-I003`) |
| `SHK-I004` | Project manifest (`shiki.toml`), dependency path, or `shiki.lock` error |
| `SHK-I005` | Runtime policy file (`--policy`) syntax, path, or disallowed operation |
| `SHK-I006` | Static SQL policy mismatch in `shiki check --policy`: database name, statement name, parameter count, or row struct fields |
| `SHK-T001` | Type mismatch between expected and inferred types (a trailing semicolon produces `Unit`) |
| `SHK-T002` | Wrong argument count, missing struct fields, or invalid `main` return type. If an omitted field has a default, the message is `missing field 'c'; it has a default, add '..' to use it`. End the literal with `..`, as in `P { a: 1, .. }`. Defaults never apply without it |
| `SHK-T003` | Ambiguous type inference; add an explicit type annotation (e.g. `let x: Option[Int] = None`) |
| `SHK-T004` | Reassignment to an immutable binding; declare the variable `let mut` |
| `SHK-T005` | Early exit (`return` / `?`) incompatible with enclosing return type or contract context |
| `SHK-T006` | Registered in `shiki explain` (closures capture `let mut` variables by value; return new values instead); assigning to a captured `let mut` variable currently emits `SHK-T004` in the checker |
| `SHK-T007` | Trait bound not satisfied, missing trait method, or mismatched impl signature |
| `SHK-T008` | Invalid `Map` key or `Set` element type |
| `SHK-T009` / `SHK-T010` | Tensor shape/precision mismatch (`SHK-T009`) or physical unit dimension mismatch (`SHK-T010`) |
| `SHK-T011` | Unsupported field or value type for a codec (`Csv`, `Json`, `Toml`, `Yaml`, `@serde`) |
| `SHK-T012` | Direct mutation or unchecked literal bypassing a record `invariant`; construct via `Type.try_from` |
| `SHK-T013` | Ownership violation: an `affine` value was moved more than once, or a `linear` value was not consumed exactly once on every path |
| `SHK-T014` | `@no_alloc` violation: the function or one of its callees may allocate on the heap |
| `SHK-T015` | Pure value discarded as a statement (e.g. `xs.push(x)` returns a new value; assign `xs = xs.push(x)` or discard with `let _ = ...`) |
| `SHK-T016` | A `local` value or borrowed view escapes its scope; copy it (`to_string()` / `to_array()`), mark the parameter `local`, or bind `let local mut` |
| `SHK-M001` / `SHK-M002` | Non-exhaustive pattern match or refutable `let` (`SHK-M001`; use `let ... else`), or unreachable pattern arm (`SHK-M002`). For a `match`, `SHK-M001` names one missing case when it can: ``non-exhaustive match: missing `C`; add the case or an unguarded wildcard``. Both Stage 0 and Stage 2 report it from `check`, `lint`, the language server, `run` and `build` |
| `SHK-M003` | Pattern exhaustiveness analysis exceeded its complexity limit; simplify or split the `match` |
| `SHK-M004` | Or-pattern alternatives must bind the same names with matching mutability |
| `SHK-M005` | `shiki model` finite-state machine error: state names, transition targets, or temporal properties |
| `SHK-K001` / `SHK-K002` | Dependent equality proof goal / index type error (`SHK-K001`) or stale proof certificate revision (`SHK-K002`) |
| `SHK-H001` / `SHK-H002` | Unresolved typed hole (`?name`, `SHK-H001`) or patch target/revision mismatch (`SHK-H002`) |
| `SHK-E001` | Undeclared effect: caller `effects { ... }` does not cover callee effects |
| `SHK-E002` | Invalid `await` or async context |
| `SHK-R001` / `SHK-R002` | Runtime integer overflow, narrowing conversion, or invalid shift count (`SHK-R001`), or integer division/remainder by zero (`SHK-R002`) |
| `SHK-R003` | Failed runtime `assert` or explicit unwrap/expect/clamp trap |
| `SHK-R004` | Failed runtime contract (`requires`, `ensures`, `invariant`, or `decreases`) |
| `SHK-R005` | Call recursion depth or value nesting depth limit exceeded |
| `SHK-R006` | Runtime I/O failure (console, files, sockets, processes); check message, paths, and permissions |
| `SHK-R007` / `SHK-R008` | Out-of-bounds index, negative capacity, or missing `Map` key in update (`SHK-R007`); array/tensor length or shape mismatch (`SHK-R008`) |
| `SHK-R009` / `SHK-R010` / `SHK-R011` | Task cancellation (`SHK-R009`), worker startup failure (`SHK-R010`), or `main` returned `Err(e)` / `None` (`SHK-R011`) |
| `SHK-R012` | Program called `panic`, `todo`, or `unreachable` |
| `SHK-B001` | Construct or operation unsupported on the selected target or pipeline |
| `SHK-B002` | Missing required compiler, runtime, linker, or GPU adapter, or build/launch failure |
| `SHK-B003` | Compatibility baseline unreadable or incompatible differences detected by `shiki compat --against` |
| `SHK-B004` | `--explain` note: which code generator produced the Native or WASI (`--target wasm`) output. Not an error. An unsupported program stops with `SHK-B001` instead of switching to another one |
| `SHK-B005` | `--explain` note: collection or struct update copies instead of mutating in place due to aliasing (not an error) |
| `SHK-B006` | Internal compiler error: the Core verifier rejected generated code. The message names the function, value and rule. Never handed to another pipeline, also under `--pipeline auto` |
| `SHK-B007` | Warning: a native or WASI Preview 1 (`--target wasm`, including omitted `--target`) build with the deprecated `--pipeline legacy` (or `SHIKI_PIPELINE=legacy`), which bundles the interpreter and source. See [Build](../../guide/build/#bundling-the-interpreter-is-deprecated) |
| `SHK-B008` | `--explain` note: whether the runtime check of a `newtype` or `invariant` was removed, and why. See [Checks the compiler removes](../../guide/data/#checks-the-compiler-removes) |
| `SHK-B009` | Warning: `--target js` left a generic `pub fn` out of the exports, because JavaScript cannot choose its type arguments. Add a concrete `pub fn` wrapper to export it. Without any concrete export or `main`, the build fails with `SHK-B001` instead |
| `SHK-W001`–`SHK-W013` | `shiki lint` warnings: unused parameter (`SHK-W001`), formatting diff (`SHK-W002`), unused local (`SHK-W003`), unnecessary `let mut` (`SHK-W004`), unused import (`SHK-W005`), unused private function (`SHK-W006`), unreachable code (`SHK-W007`), invalid `// shiki-allow` (`SHK-W008`), shadowed integer match arm (`SHK-W009`), adjacent-only `group_by_key` hint (`SHK-W010`), Stage 2 discarded `Result` (`SHK-W011` / `unused_result`), a `Task.sleep` whose result is discarded, by `let _ =` or as a statement (`SHK-W012` / `discarded_sleep`; see [wait limits](../../guide/concurrency/#wait-limits-and-deadlocks)), and a nested prefix `await` that postfix `.await` writes without parentheses (`SHK-W013` / `nested_await`) |
| `SHK-D001` / `SHK-D002` | `shiki debug` reached the default limit of 10,000 steps (`SHK-D001`) or `--break LINE` lies outside the entry file (`SHK-D002`) |
| `SHK-X000` | Expression, statement or assignment target that the self-hosted (Stage 2) checker does not support, or an unexpected syntax node inside it. Rewrite the code at the reported position; if it is valid Shiki, report the whole message with the program |

## Exit Codes & Environment Variables

- Exit codes: `0` success, `1` diagnostic/runtime error, `2` CLI usage error. An unknown `--target` is a usage error that is reported before the source is read. There is no target `wasi`: use `wasm` (WASI Preview 1) or `wasip2` (WASI Preview 2).
- JSON: every command with `--format json` also accepts `--json`. The result is one JSON document on stdout, including the summary of `shiki test` and the list of `shiki test --list`, so `shiki test --format json | jq .` works. Diagnostics, including those of failed tests, are JSON lines on stderr. A successful `shiki check --format json` prints `{"command":"check","diagnostics":[],"schemaVersion":1,"status":"ok"}`; a failed one leaves stdout empty.
- `SHIKI_BACKTRACE=1|always|full|0|never`: control runtime trap backtraces (`run`, `test`, `--watch`, `--format json`).
- `SHIKI_EXCERPT=1|0`: force-enable or suppress source caret excerpts.
- `SHIKI_NO_DBG=1`: suppress `dbg!(...)` debug output (equivalent to `--no-dbg` on `run`, `test`, `build`, and `bench`).
- `SHIKI_JIT_TIMINGS=<path>` / `SHIKI_JIT_ITERATIONS=N`: append separated frontend, lowering, Cranelift and execution timings of `--target jit` runs, and repeat `main` N times for warm timings.
- `SHIKI_BUILD_CACHE=/abs/path|off`: configure or disable native AOT build caching.
- `SHIKI_REGISTRY=<url-or-path>`: default package registry when `--registry` is omitted.
- `SHIKI_CACHE_DIR=/abs/path`: cache directory for incremental/runtime builds and Git dependencies.
- `SHIKI_CACHE_MAX_SIZE=2G`: size limit of the incremental cache (default 1 GiB; `0` or `unlimited` for none).
- `SHIKI_TEST_CACHE=/abs/path|off`: configure or disable `shiki test --failed` records (defaults to `$XDG_CACHE_HOME/shiki/test-v1`, `~/.cache/shiki/test-v1`, or `%LOCALAPPDATA%\shiki\test-v1`).
- `SHIKI_LEAN=<path>`: path to the `lean` executable for Lean-assisted proofs.

## Which compiler runs?

The distributed `shiki` embeds Stage 2 in one executable. Check `commit`, `stage2Embedded`, and `primaryPipeline` with `shiki --version --verbose`, `shiki --version --json`, `shiki doctor --format=json`, or `shiki abi`. A plain Cargo build starts with Stage 0 and `shiki doctor` warns that it differs from the official distributed CLI. For recovery use `shiki --frontend stage0 check app.shiki` or set `SHIKI_FRONTEND=stage0`. Developers can select a trusted external Stage 2 with `SHIKI_STAGE2_BIN`.

Stage 2 checks source before the Rust Host Bridge handles the default interpreter, explicit pipelines and tracing, policy, watch, strict proofs, bindings and extended runtime operations. These paths can repeat checking in Rust. `mcp` (`shiki_inspect` / `shiki_patch`), `inspect`, `patch`, and `repl` `:type` queries run through the Stage 2 `analysis` Query API so Phase 17 syntax works without falling back to Stage 0. `prove` VC generation, `repl` evaluation, `notebook`, `playground` (Stage 0 Wasm), `debug`, `profile`, and `fuzz` are migrated in stages: unmigrated `requires_stage2` paths never silently fall back to the frozen Stage 0 checker and instead fail closed (`SHK-B001` when Stage 2 is active, `SHK-B002` on Stage 0-only builds and the Stage 0 Wasm Playground). Package editing and environment commands run on the host. Standalone Stage 2 defaults to native execution.

[ADR 0310](https://github.com/ks250206/shiki-lang/blob/main/specification/0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) / [ADR 0389](https://github.com/ks250206/shiki-lang/blob/main/specification/0389-requires-stage2-routing-and-diagnostics.md) / [ADR 0390](https://github.com/ks250206/shiki-lang/blob/main/specification/0390-stage2-versioned-query-api-and-bundle-effects.md) / [ADR 0408](https://github.com/ks250206/shiki-lang/blob/main/specification/0408-phase17-remaining-subcommands-stage2.md)
