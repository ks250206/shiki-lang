---
title: CLI Commands & Diagnostics Reference
description: Complete command reference, flags, exit codes, JSON diagnostics, environment variables, and SHK-* diagnostic codes.
---

## Commands Quick Reference

| Command | Description |
| :--- | :--- |
| `shiki new NAME [--lib]` / `shiki init [--name NAME]` | Create or initialize a Shiki package |
| `shiki check [PATH] [--all] [--policy FILE] [--profile strict] [--watch]` | Static type, effect, contract, and SQL policy checking |
| `shiki build file.shiki --target wasm-gc -o app.wasm` | Emit and validate Core with ADTs, arrays, strings, views, closures and `dyn` calls as WebAssembly |
| `shiki run file.shiki --target wasm-gc` | Run in Node.js 24+ with `auto` or `core`. Unsupported programs and `legacy` produce `SHK-B001` |
| `shiki run [PATH] [--target interpreter\|jit\|native\|wasm\|wasm-gc\|js\|gpu] [--policy FILE] [--watch] [-- ARGS...]` | Check and execute `main` (including optional GPU tensor execution) |
| `shiki build PATH --target TARGET [--bindings LANG] [--explain] [-o OUT]` | Build Native, WASI Wasm, WasmGC, JS/TS, Browser, Component, WIT, MIR, or Python/Rust/C# FFI |
| `shiki test [PATH] [--filter TEXT] [--failed] [-u] [--watch] [--timeout-ms N] [--coverage-lcov FILE] [--junit FILE] [--no-capture]` | Run `@test` functions with snapshots, LCOV coverage, and JUnit XML |
| `shiki run PATH --target jit` / `shiki test [PATH] --target jit` | [Compile in-process with Cranelift and run](#cranelift-jit); the whole program is checked first, and anything unsupported exits with `SHK-B001` before it runs |
| `shiki fmt [PATH] [--check] [--stdout]` | Canonical code formatter |
| `shiki lint [PATH] [--fix]` | Static lint checks (`SHK-W001`–`W009`) and auto-formatting |
| `shiki doc [PATH] [--format json]` | Generate Markdown/JSON API documentation (`pub` items & associated constants) |
| `shiki repl` / `shiki lsp` / `shiki mcp` | Interactive REPL, Language Server, and Model Context Protocol server |
| `shiki notebook FILE [serve \| --html \| --ipynb]` | Reactive notebook execution & export |
| `shiki prove FILE` / `shiki kernel FILE` / `shiki model JSON` | SMT verification (Z3/cvc5), equality proof kernel, finite-state model checker |
| `shiki debug FILE --interactive [--break LINE]` | Interactive step debugger |
| `shiki bench FILE` / `shiki profile FILE` | Latency benchmarking & allocation profiling |
| `shiki add` / `remove` / `lock` / `update` / `publish` / `mirror` / `sbom` | Dependency, lockfile, registry, and CycloneDX SBOM management |
| `shiki runtime fetch` | Pre-fetch locked portable runtime dependencies for AOT builds |
| `shiki doctor [--format json]` | List enabled features and external toolchain availability |
| `shiki compat [--against FILE]` / `shiki abi` | Edition 2026 compatibility & ABI verification |
| `shiki explain CODE` | Show detailed explanation and fix guidance for a diagnostic code |

## Self-Hosted Lexer

The `compiler/` directory of the repository holds the first stage of the compiler written in Shiki: a lexer ([ADR 0259](https://github.com/ks250206/shiki-lang/blob/main/specification/0259-selfhost-shiki-lexer.md)). It produces the same tokens, UTF-8 byte spans and `SHK-L001`/`SHK-L002` diagnostics as the `shiki_syntax` lexer.

```sh
shiki run compiler/main.shiki --stdin < examples/hello.shiki
```

Each token is printed as one `Kind start end` line, with byte offsets. A literal is followed by ` = value | negated value`. Diagnostics come last, as `! code start end message`. `compiler/` passes `shiki check`, `shiki fmt --check` and `shiki test compiler/lexer.shiki`. `cargo test -p shiki-cli --test selfhost_lexer` checks that it matches the Rust lexer. Add `-- --ignored` to also check the native, JavaScript and WASM targets.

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

## Cranelift JIT

`shiki run --target jit` and `shiki test --target jit` lower the whole checked program to Core IR, verify it, compile it to machine code with Cranelift and only then run it ([ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md)). The default `shiki run` and `shiki test` are unchanged. The shared JIT and development object generator supports checked Int arithmetic, scalar comparisons and assertions, records, enums, guarded matches, closures, dynamic calls, arrays, strings, views, contracts, `?`, `defer`, `errdefer` and Console output within Core IR. Plain `@test` functions accept `--timeout-ms`. Exit codes, text and `--format json` diagnostics (code, message, UTF-8 byte span, and the `SHIKI_BACKTRACE` backtrace) and `shiki test` reports match the interpreter.

```sh
shiki run app.shiki --target jit
shiki test app.shiki --target jit --format json
```

If any construct is outside the subset (F64, tensors, async, OS effects, `@test(...)` and so on), nothing runs, not even the supported tests: the first one is reported as `SHK-B001`, and there is no fallback to the interpreter. `--pipeline legacy`, `--coverage-lcov`, `--watch`, `--policy`, `--stdin`, program arguments after `--` and `shiki build --target jit` are rejected.

Use `shiki build --target native --pipeline core` for this development backend; a program outside its range is built through the Core IR to Rust path (ADR 0270) instead. Default native builds and `--release` keep Rust/LLVM. WASI is unchanged. ([ADR 0277](https://github.com/ks250206/shiki-lang/blob/main/specification/0277-native-composites-cleanup-and-switchover.md))

With `SHIKI_JIT_TIMINGS=FILE`, each run appends one JSON line with the time spent loading and type checking (`frontendUs`), lowering and verifying Core IR (`lowerUs`), compiling with Cranelift (`codegenUs`), in the first execution (`executionUs`) and since the process started (`processUs`). With `SHIKI_JIT_ITERATIONS=N`, `run` also calls the same compiled `main` N more times and records the per-iteration median and p95. `python3 -B scripts/bench_jit.py` measures fresh processes and summarizes medians and p95s.

## Diagnostic Code Families

| Code Range | Category |
| :--- | :--- |
| `SHK-L001`–`L002` | Lexer errors (unterminated strings/escapes, out-of-range numeric literals) |
| `SHK-P001` | Parser syntax errors (brackets, separators, unsupported visibility modifiers) |
| `SHK-N001`–`N005` | Name resolution, duplicate declarations, uppercase variant rule, privacy/`pub(pkg)` violations, notebook cycles |
| `SHK-T001`–`T016` | Type mismatches, arity, inference annotations, mutability, `?` conversion, trait bounds/coherence, `@serde`, invariants, affine moves, `@no_alloc`, discarded pure values, `local` values escaping their scope (`T016`) |
| `SHK-M001`–`M005` | Pattern exhaustiveness, unreachable arms, or-pattern binding consistency, model checks |
| `SHK-C001`–`C004` | Compile-time `const` and `macro` purity, bounds, arithmetic, and cycles |
| `SHK-D001`–`D003` | Proof verification (Z3/cvc5 counterexamples, timeouts, unsupported verification constructs) |
| `SHK-E001`–`E002` | Missing `effects { ... }` declarations and `async`/`await` rules |
| `SHK-F001`–`F002` | Formatting check differences (`shiki fmt --check`) |
| `SHK-H001` | Typed holes (`?name`) and candidate type synthesis |
| `SHK-I001`–`I006` | File/module loading, `shiki.toml` manifest, runtime policy parsing, static SQL policy violations (`check --policy`) |
| `SHK-K001`–`K003` | Dependent equality proof kernel (`shiki kernel`) and axiom/certificate checks |
| `SHK-R001`–`R012` | Runtime traps: overflow, div-by-zero, assertions/contracts, call/value depth (`R005`), I/O, index bounds, task cancellation, `Err`/`None` from `main` (`R011`), `panic`/`todo`/`unreachable` (`R012`) |
| `SHK-B001`–`B005` | Backend unsupported ops, toolchain errors, compat diffs, `--explain` direct-path (`B004`) and copy-elision (`B005`) notes |
| `SHK-W001`–`W009` | `shiki lint` warnings |

## Exit Codes & Environment Variables

- Exit codes: `0` success, `1` diagnostic/runtime error, `2` CLI usage error.
- `SHIKI_BACKTRACE=1|always|full|0|never`: control runtime trap backtraces (`run`, `test`, `--watch`, `--format json`).
- `SHIKI_EXCERPT=1|0`: force-enable or suppress source caret excerpts.
- `SHIKI_JIT_TIMINGS=<path>` / `SHIKI_JIT_ITERATIONS=N`: append separated frontend, lowering, Cranelift and execution timings of `--target jit` runs, and repeat `main` N times for warm timings.
- `SHIKI_BUILD_CACHE=/abs/path|off`: configure or disable native AOT build caching.
- `SHIKI_REGISTRY=<url-or-path>`: default package registry when `--registry` is omitted.
- `SHIKI_CACHE_DIR=/abs/path`: cache directory for Git dependencies and downloaded archives.
- `SHIKI_LEAN=<path>`: path to the `lean` executable for Lean-assisted proofs.
