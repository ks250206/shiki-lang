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

## Portable Standard Library Dependencies (`shiki runtime fetch`)

Pure core Shiki compiles with `rustc` alone. Programs using portable runtime crates (images, `std.time`, TOML/YAML, `std.regex`, `std.crypto`, `std.compress`, `std.plot`, `std.parquet`, or native `Fs`/`Env`) fetch locked build dependencies once:

```sh
shiki runtime fetch
```

## Inspecting Direct Path & Copy Elision (`--explain`)

Native and WASM AOT use an unboxed **direct path** whenever the program stays within scalars, `Quantity`, flat arrays, tuples, value structs, range `for` loops, and non-escaping closures, falling back to the full runtime otherwise. The direct path also covers methods and associated functions in a struct's `impl`, iterator chains over ranges, arrays, `Map` and `Set` (`map`, `filter`, `take`, `enumerate`, ... ending in `collect`, `count`, `sum`, `fold`, `any` or `all`), `Option`, `Result`, `?`, `match`, `return`, `break` and `continue`, `Map`/`Set` keyed by `Int`, `Bool`, `Char` or `String`, and printing compound values. Enums, generic functions, contracts, generators, async functions and `String.len` keep the full runtime. Inspect optimization decisions with `--explain`:

```sh
shiki build app.shiki --target native --explain -o app
```

- `SHK-B004`: shows why a program took the full runtime path instead of the direct path.
- `SHK-B005`: shows where a collection/struct update had to copy instead of mutating in place (with exact reason: `used-later`, `shared`, `argument`, `iterated`, etc.).

## Native Build Cache

`shiki build --target native` caches unchanged builds under `~/.cache/shiki/native-v1`. Override with `SHIKI_BUILD_CACHE=/abs/path` or force a clean rebuild with `SHIKI_BUILD_CACHE=off`.

## Optimized Runtime Library

A program on the full runtime path links a runtime library that is compiled once with optimizations and kept in the same cache directory, under `runtime-v1` (usually `~/.cache/shiki/runtime-v1` on Linux). Later builds compile only the program's own part, so they take about a second and the program runs faster. This applies to `shiki run` and `shiki build` with `--target native` and `--target wasm`; output, runtime errors and depth limits stay the same ([ADR 0220](https://github.com/ks250206/shiki-lang/blob/main/specification/0220-optimized-runtime-library.md)).

- There is one library per target (about 16 MB). Building it the first time takes about 20 seconds, and it is rebuilt when Shiki or `rustc` changes. Builds running at the same time do not wait for it and build the usual way. `--target mir` and foreign-language bindings build the usual way.
- Programs that use Cargo dependencies (files, OS randomness, environment variables, TOML, YAML, regular expressions, ...) do not link `runtime-v1`, but reuse a shared Cargo target directory under `cargo-v1` in the same cache directory (keeping up to 4 entries, which can be several hundred MB each) so third-party dependencies are compiled once per toolchain and target.
- `runtime-v1` and `cargo-v1` are the only compiled artifacts read from the cache. On Unix they are used only when their directory chain is owned by the current user and not writable by others (created `0700`); on Windows the per-user permissions of `%LOCALAPPDATA%` apply. `runtime-v1` also verifies its saved SHA-256 and links a verified copy; `cargo-v1` builds under an exclusive lock and copies the finished binary out before releasing the lock (without per-rlib hashing).
- When a check fails, the build still succeeds in an isolated temporary directory. Neither cache protects against another process running as the same user. Do not point `SHIKI_BUILD_CACHE` at a shared directory, and set `SHIKI_BUILD_CACHE=off` to disable both caches.

See the full [Target & Environment Support Matrix](../../reference/targets/) for all 107 standard modules.
