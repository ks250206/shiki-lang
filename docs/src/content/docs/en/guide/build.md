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

Native and WASM AOT use an unboxed **direct path** whenever the program stays within scalars, `Quantity`, flat arrays, tuples, value structs, range `for` loops, and non-escaping closures, falling back to the full runtime otherwise. Inspect optimization decisions with `--explain`:

```sh
shiki build app.shiki --target native --explain -o app
```

- `SHK-B004`: shows why a program took the full runtime path instead of the direct path.
- `SHK-B005`: shows where a collection/struct update had to copy instead of mutating in place (with exact reason: `used-later`, `shared`, `argument`, `iterated`, etc.).

## Native Build Cache

`shiki build --target native` caches unchanged builds under `~/.cache/shiki/native-v1`. Override with `SHIKI_BUILD_CACHE=/abs/path` or force a clean rebuild with `SHIKI_BUILD_CACHE=off`.

See the full [Target & Environment Support Matrix](../../reference/targets/) for all 107 standard modules.
