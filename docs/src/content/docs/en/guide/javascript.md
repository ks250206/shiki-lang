---
title: JavaScript, TypeScript & FFI Interop
description: Export Shiki libraries as ES Modules with TypeScript declarations, Browser Wasm, Wasm Components (WIT), or Python, Rust, and C# native bindings.
---

## ES Modules & TypeScript (`--target js`)

Compile a Shiki library into a ready-to-import npm package with full `.d.ts` type declarations:

```sh
shiki build src/lib.shiki --target js --bindings typescript -o dist/pkg
shiki build src/app.shiki --target js -o dist/app.mjs
shiki run src/app.shiki --target js
```

- Requires Node.js 24.2+ for CLI execution; pure ES Modules run in Node.js, Deno, Bun, and modern browsers.
- Supports `Json`, `Csv`, `Toml`, `Yaml`, `std.exact`, `std.regex`, `std.time`, `std.hash`, `std.crypto`, `std.linalg`, `Channel`/`Mutex`/`Semaphore`/`Atomic`, and basic Node.js `Fs`/`Http.get`/`Cli.args`.

## Browser Wasm & Wasm Component Model (WIT)

```sh
rustup target add wasm32-unknown-unknown
shiki build src/lib.shiki --target browser -o dist/web.mjs
shiki build src/lib.shiki --target component -o dist/api.component.wasm
shiki build src/lib.shiki --target wit -o dist/api.wit
```

## Native FFI Bindings (Python, Rust, C#)

```sh
shiki build src/lib.shiki --bindings python -o dist/lib.py
shiki build src/lib.shiki --bindings rust -o dist/lib.rs
shiki build src/lib.shiki --bindings csharp -o dist/lib.cs
```

See the [Target & Environment Support Matrix](../../reference/targets/) for per-module availability.
