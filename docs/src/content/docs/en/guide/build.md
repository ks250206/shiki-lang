---
title: Build & Multi-Target Execution
description: Compile and run Shiki programs on Interpreter, Native AOT, WASI Preview 1 WebAssembly, JavaScript/TypeScript, Browser, Component Model, and FFI targets.
---

Shiki compiles the same checked source code to multiple targets with identical overflow checks, contract checks, and structured error reporting (`file:line:column: error[CODE]: message`).

## Running Across Four Core Targets

```sh
shiki run app.shiki                  # Interpreter (default)
shiki run app.shiki --target native  # Native AOT binary
shiki run app.shiki --target wasm    # WASI Preview 1 WebAssembly
shiki run app.shiki --target js      # JavaScript (Node.js 24.2+)
```

### Selecting the JavaScript pipeline

Use `shiki run app.shiki --target js --pipeline core` to run verified Core IR. The same option works for `build` and TypeScript packages. The default `auto` checks the whole program before execution. Programs using F64, automatic differentiation or other features outside Core use the legacy generator. In that case `core` stops with `SHK-B001` before execution or file output. Use `--pipeline legacy` for comparison.

Importing the ES module leaves `main` idle. Call `main()` explicitly or run a standalone build directly with Node.js. Source map columns use UTF-16 units. JSON diagnostic spans use the original UTF-8 byte offsets.

## Saving Build Artifacts

```sh
shiki build app.shiki --target native -o app
shiki build app.shiki --target wasm -o app.wasm
shiki build app.shiki --target js -o app.mjs
shiki build lib.shiki --target js --bindings typescript -o pkg
shiki build lib.shiki --target browser -o web.mjs
shiki build lib.shiki --target component -o comp.component.wasm
shiki build app.shiki --target mir -o app.mir
```

## Build a development executable with Cranelift

```sh
shiki build app.shiki --target native --pipeline core -o app
shiki build app.shiki --target native --pipeline core -o app.o
```

The shared JIT and development object generator supports checked Int arithmetic, scalar comparisons and assertions, records, enums, guarded matches, closures, dynamic calls, arrays, strings, views, contracts, `?`, `defer`, `errdefer` and Console output within Core IR. ([ADR 0277](https://github.com/ks250206/shiki-lang/blob/main/specification/0277-native-composites-cleanup-and-switchover.md)) A program outside that range is built through the Core IR to Rust path below instead, and stops with SHK-B001 only when that path cannot take it either. An `.o` or `.obj` output always needs Cranelift. An output ending in `.o` or `.obj` skips linking. Artifacts contain diagnostic file paths. Pass `--format=json` to the executable for JSON diagnostics.

Development executables link the C99 runtime from `shiki-rt`. Only the compiler uses Cranelift. Console output requires no Regex or crypto libraries. The linker wrapper and executable startup both check the ABI version. If you see `SHK-B002` reporting an ABI mismatch, rebuild older objects with the same compiler. Pass `--format=json` to the executable for a JSON startup diagnostic. ([ADR 0286](https://github.com/ks250206/shiki-lang/blob/main/specification/0286-shiki-rt-separation-and-abi-versioning.md))

The first build compiles the bundled C99 runtime. Subsequent builds reuse its object. Neither needs rustc or Cargo. Linux requires cc (GCC or Clang), a linker and libc development files. Install Xcode Command Line Tools on macOS. Windows requires clang.exe, MSVC link.exe, the CRT and Windows SDK. Set `CC` to the driver executable and `SHIKI_CACHE_DIR` to an absolute cache path to override the defaults.

On an Apple M4 Max running macOS 27.2.1, 25 builds per condition of a small example took a median of 99.5 ms (p95 163.0 ms) with an empty runtime cache and 64.1 ms (p95 123.3 ms) with reuse, including CLI startup and linking. See [ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md) for reproduction steps.

Default native builds and `--target native --release` retain the Rust/LLVM path. Combining `--release` with `--pipeline core` is unsupported. WASI builds are unchanged.

### Link Core from Shiki

The developer example prepares a one-use policy and launches the Shiki `link` stage. Shiki writes `core.json`, passes only the staging directory to `shiki_emit_v1`, runs the C99 linker driver, then atomically replaces the output on success. Python is unnecessary. Use a trusted checkout, output directory and compiler library (`libshiki_compiler.dylib` on macOS, `libshiki_compiler.so` on Linux, `shiki_compiler.dll` on Windows). Set `CC` to a single executable, defaulting to `cc` or Windows `clang`. Use `demo.exe` on Windows. Core failures report `SHK-B001`, ABI, linker and filesystem failures report `SHK-B002`. ([ADR 0292](https://github.com/ks250206/shiki-lang/blob/main/specification/0292-compiler-c-abi-and-shiki-linker-driver.md))

```sh
cargo build -p shiki-cli
cargo run -p shiki-cli --example link_core -- ./demo < crates/shiki-cli/tests/selfhost_link/minimal.json
./demo
```

## Portable Standard Library Dependencies (`shiki runtime fetch`)

Pure core Shiki compiles with `rustc` alone. Programs using portable runtime crates (images, `std.time`, TOML/YAML, `std.regex`, `std.crypto`, `std.compress`, `std.plot`, `std.parquet`, or native `Fs`/`Env`) fetch locked build dependencies once:

```sh
shiki runtime fetch
```

## Choosing a Rust or WASI pipeline

For `run` and `build` with `--target native` or `--target wasm`, the default `--pipeline auto` generates Rust from verified Core IR for functions reachable from `main`. Views retain the original array across updates. Contract failures and bounds errors run `defer` and `errdefer` in reverse order.

```sh
shiki run app.shiki --target native --pipeline core
shiki build app.shiki --target wasm --pipeline legacy -o app.wasm
```

For unsupported features such as `F64`, `auto` selects the legacy pipeline for the entire program before execution. Strict `core` stops with `SHK-B001` without writing an artifact. Runtime traps never cause a retry. Bindings and MIR still use the legacy pipeline. Set `SHIKI_PIPELINE_TRACE=route.jsonl` to record the actual route.

## Inspecting legacy optimizations (`--explain`)

The following `--explain` output describes the legacy generator. Use `--pipeline legacy` to build with the path it describes.

Native and WASM AOT use an unboxed **direct path** whenever the program stays within scalars, `Quantity`, flat arrays, tuples, value structs, range `for` loops, and non-escaping closures, falling back to the full runtime otherwise. The direct path also covers methods and associated functions in a struct's `impl`, iterator chains over ranges, arrays, `Map` and `Set` (`map`, `filter`, `take`, `enumerate`, ... ending in `collect`, `count`, `sum`, `fold`, `any` or `all`), `Option`, `Result`, `?`, `match`, `return`, `break` and `continue`, `Map`/`Set` keyed by `Int`, `Bool`, `Char` or `String`, `Array.filled`, the shifts `<<` and `>>`, and printing compound values. It also covers enums whose payloads are such values (struct-like variants included): building them, `match`, `==`, printing and `impl` methods; the `Option` and `Result` methods `map`, `map_err`, `and_then`, `ok_or`, `unwrap_or_else` and the like; `String.to_int`, `to_f64` and `lines`; and assertions comparing structs or enums. A function returning `Result[Struct, String]` and propagating errors with `?` stays on the direct path ([ADR 0252](https://github.com/ks250206/shiki-lang/blob/main/specification/0252-direct-enums-and-result-methods.md)). Generic enums, enums that contain themselves, generic functions, contracts, generators, async functions and `String.len` keep the full runtime. Inspect optimization decisions with `--explain`:

```sh
shiki build app.shiki --target native --explain -o app
```

- `SHK-B004`: shows why a program took the full runtime path instead of the direct path.
- `SHK-B005`: shows where a collection/struct update had to copy instead of mutating in place (with exact reason: `used-later`, `shared`, `argument`, `iterated`, etc.). A reason in another file than the update is shown with its path, such as `src/helper.shiki:29`. Values with nothing an update writes in place, such as `Int`, `F64`, `Bool`, `String` and enums without payloads, share no storage and are never a reason ([ADR 0232](https://github.com/ks250206/shiki-lang/blob/main/specification/0232-explain-copies-without-storage.md)). A shared value is a reason only when the update writes the shared part: `c = c.push(a[i])` writes only the outer array of `c`, so a row it shares with `a` is not copied ([ADR 0239](https://github.com/ks250206/shiki-lang/blob/main/specification/0239-explain-copies-by-written-type.md)).
- A call of a function of the program reads its plain variable arguments after the others. In `nn = connect(nn, nn.ins, k)` the call is the last use of `nn`, so `nn` moves into `connect` and its updates there do not copy ([ADR 0240](https://github.com/ks250206/shiki-lang/blob/main/specification/0240-late-variable-arguments.md)). Reading a variable has no effect, so the order does not change the result.
- To read parts of an array or string, use the views `Slice[T]` and `StrView`, which share the original storage instead of copying like `substring` or `slice`. `local` parameters and bindings are checked never to escape, and on Native and WASI view methods and indexes on local variables run without reference-count traffic ([Zero-Copy Views & local](../local-views/)). Updating the original array while a view is alive copies it, since its storage is shared.

## Native Build Cache

`shiki build --target native` caches unchanged builds under `~/.cache/shiki/native-v1`. Override with `SHIKI_BUILD_CACHE=/abs/path` or force a clean rebuild with `SHIKI_BUILD_CACHE=off`.

## Optimized Runtime Library

A program on the full runtime path links a runtime library that is compiled once with optimizations and kept in the same cache directory, under `runtime-v1` (usually `~/.cache/shiki/runtime-v1` on Linux). Later builds compile only the program's own part, at optimization level 1, so a small program builds in about a second and runs faster. Locals and arithmetic of `Int`, `F64`, `Bool` and `Char`, `for` loops over ranges and scalar arrays, and element reads and writes of scalar arrays run unboxed. Struct literals and enum variants share their field names and tags across the program, reads of a local's places (such as `w.bodies[i].vel.x`) borrow the values on the way instead of copying them, and assignments to places that hold a scalar write the field without looking it up by name. This applies to `shiki run` and `shiki build` with `--target native` and `--target wasm`; output, runtime errors and depth limits stay the same ([ADR 0220](https://github.com/ks250206/shiki-lang/blob/main/specification/0220-optimized-runtime-library.md), [ADR 0231](https://github.com/ks250206/shiki-lang/blob/main/specification/0231-full-runtime-scalar-code.md), [ADR 0233](https://github.com/ks250206/shiki-lang/blob/main/specification/0233-full-runtime-records-and-places.md)).

- There is one library per target and set of Cargo dependencies the program uses (files, OS randomness, environment variables, TOML, YAML, regular expressions, ...). A library without Cargo dependencies is about 16 MB and takes about 20 seconds to build the first time. Cargo builds a library with dependencies from those of `shiki runtime fetch` and keeps their libraries too (about 30 seconds and 64 MB for files, binary data and regular expressions) ([ADR 0230](https://github.com/ks250206/shiki-lang/blob/main/specification/0230-runtime-libraries-for-cargo-features.md)). Libraries are rebuilt when Shiki, `rustc` or `cargo` changes, and the 8 most recent are kept. Builds running at the same time do not wait for one and build the usual way.
- A native program that links a library skips an unchanged build like one built by `rustc` alone. `--target mir` and foreign-language bindings build the usual way.
- Builds that link no library (programs on the direct path, `--target mir`, or before a library can be used) and use Cargo dependencies reuse a shared Cargo target directory under `cargo-v1` in the same cache directory (keeping up to 4 entries, which can be several hundred MB each), so third-party dependencies are compiled once per toolchain and target.
- `runtime-v1`, `cargo-v1`, and `dev-rt-v1` (which stores the C99 development runtime object for Cranelift builds) are the only compiled artifacts read from the cache. On Unix they are used only when their directory chain is owned by the current user and not writable by others (created `0700`); on Windows the per-user permissions of `%LOCALAPPDATA%` apply. `runtime-v1` also verifies the SHA-256 of the library, and that of each Cargo dependency's library, saved when it was built, and links verified copies; `dev-rt-v1` likewise verifies the saved SHA-256 of `runtime.o` and links a verified copy; `cargo-v1` builds under an exclusive lock and copies the finished binary out before releasing the lock (without per-rlib hashing).
- When a check fails, the build still succeeds in an isolated temporary directory, and damaged `runtime-v1` or `dev-rt-v1` entries are rebuilt. The hash detects damaged files; none of these caches protects against another process running as the same user. Do not point `SHIKI_BUILD_CACHE` or `SHIKI_CACHE_DIR` at a shared directory, and set `SHIKI_BUILD_CACHE=off` to disable `runtime-v1` and `cargo-v1`.

See the full [Target & Environment Support Matrix](../../reference/targets/) for all 109 standard modules.

## Native ABI under development

The Cranelift JIT and object backends share a Native pass that assigns layouts and cleanup steps after Core IR verification. The caller keeps borrowed arguments alive. The callee takes responsibility for transferred arguments even on failure. Current build commands and execution paths are unchanged. Run `cargo test -p shiki-interpreter --test native_abi` from the repository root to check the sharing and early failure examples in [ADR 0272](https://github.com/ks250206/shiki-lang/blob/main/specification/0272-native-abi-and-ownership-conventions.md).

The shared generator in [ADR 0273](https://github.com/ks250206/shiki-lang/blob/main/specification/0273-shared-cranelift-clif-generator.md) originally translated functions over Int, Bool and Unit to Cranelift IR (CLIF). Run `cargo test -p shiki-interpreter --test native_clif` on the host to check JIT results and error locations alongside object symbols and relocations for the same programs. `shiki run --target jit` and `shiki test --target jit` compile with this generator in-process and run the result ([ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md), [CLI reference](../../reference/cli/#cranelift-jit)). `shiki build --target native --pipeline core` emits a host object with the same generator and links it against the cached C99 development runtime ([ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md), [Build a development executable with Cranelift](#build-a-development-executable-with-cranelift)). Playground wasm builds exclude Cranelift.

## WasmGC (experimental)

```sh
echo 'fn main() effects { Console } { println(6 * 7) }' > scalar.shiki
shiki build scalar.shiki --target wasm-gc -o scalar.wasm
shiki run scalar.shiki --target wasm-gc --pipeline core
```

The program prints `42`. Build directly encodes verified Core and validates the binary. Run executes through a portable, zero-Node-API ES module host (`shiki:host` plus capability-gated `shiki:json`, `shiki:regex`, and `shiki:crypto`) that works in Node.js 24+, modern browsers, Cloudflare Workers, Deno, and Bun. Neither command requires rustc or WASI. The module exports `main`, and `main() -> Result[T, E]` or `Option[T]` returning `Err`/`None` reports `SHK-R011` (exit code `1`) matching the interpreter.

Verified Core supports checked integers (including bitwise operations), `F64`, `Char`, booleans, Unit, loops, recursion, contracts, structs, tuples, enums (including Option and Result), guarded matches, arrays, UTF-8 strings, views, closures, `dyn` calls, cleanup handlers and Console. Updates preserve existing aliases and views. String ranges count Unicode scalars. For `--target wasm-gc` only, `run` and `build` link a built-in prelude implementing `Map`, `Set`, `Deque`, `BinaryHeap`, iterators, ranges, units of measure, `Bytes.utf8`/`from_utf8`, string/number/collection methods, and the `Json`/`Regex`/`Crypto` host boundaries. Unmodified programs using `std.geometry`, `std.graph`, `std.units`, `std.fsm`, `std.markdown`, `std.schema`, `std.serde` (dynamic `Value`), `std.regex`, and `std.crypto` therefore run with the same output and diagnostics as the interpreter ([ADR 0288](https://github.com/ks250206/shiki-lang/blob/main/specification/0288-wasmgc-pure-standard-library.md), [ADR 0290](https://github.com/ks250206/shiki-lang/blob/main/specification/0290-wasmgc-browser-and-edge-host-interop.md)):

```sh
shiki run examples/units.shiki --target wasm-gc
```

Only what `main` reaches must be supported. When strings cross the host boundary, builds default to `wasm:js-string` builtins (with an automatic JS polyfill fallback on runtimes without `{ builtins: ["js-string"] }`), and `SHIKI_WASMGC_JS_STRING=off` emits a pure UTF-8 byte bridge with zero `wasm:js-string` imports. `shiki:host.math`, `shiki:json`, `shiki:regex`, and `shiki:crypto` are imported only when reached, and denying a required capability fails deterministically with `SHK-B002` before `main` runs. Note that `Regex` on `wasm-gc` delegates to host JS `RegExp` for fast-path patterns, which uses backtracking execution and does not share Rust `regex`'s linear-time worst-case complexity guarantee on untrusted patterns. Unsupported features such as typed `@serde` codecs or OS I/O are rejected before execution with `SHK-B001`. There is no legacy route. Choose distinct output names when building both WASI and WasmGC because both default to `.wasm`.

## Which compiler runs?

The distributed `shiki` embeds Stage 2 in one executable. Check `primaryPipeline` with `shiki doctor --format=json` or `shiki abi`. A plain Cargo build starts with Stage 0. For recovery use `shiki --frontend stage0 check app.shiki` or set `SHIKI_FRONTEND=stage0`. Developers can select a trusted external Stage 2 with `SHIKI_STAGE2_BIN`.

Stage 2 checks source before the Rust Host Bridge handles the default interpreter, explicit pipelines and tracing, policy, watch, strict proofs, bindings and extended runtime operations. These paths can repeat checking in Rust. Package editing, notebooks and environment commands run on the host. Standalone Stage 2 defaults to native execution.

### Updating the frozen bootstrap seed

1. Document a bootstrap blocker or an explicit seed promotion. Implement new language features in `compiler/*.shiki`.
2. Review the minimal Rust fix, run `python3 scripts/check_stage0_freeze.py --refresh` and review the SHA-256 changes in `specification/stage0-seed.json`.
3. Run `python3 -B scripts/test_stage0_freeze.py`, `python3 scripts/check_stage0_freeze.py` and `python3 scripts/selfhost_bootstrap.py --release`. Verify all stages, byte parity and candidate conformance. Commit the manifest with the reviewed code.

[ADR 0310](https://github.com/ks250206/shiki-lang/blob/main/specification/0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)
