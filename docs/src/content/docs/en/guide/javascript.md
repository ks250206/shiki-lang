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
- Supports `Json`, `Csv`, `Toml`, `Yaml`, `std.exact`, `std.regex`, `std.time`, `std.hash`, `std.crypto`, `std.linalg`, `Channel`/`Mutex`/`Semaphore`/`Atomic`, and `Cli.args`. Node.js also supports basic `Fs` operations on Linux and RS256 and ES256 signing and verification via `node:crypto`.
- `std.parquet` can `decode` and `encode` bytes in memory on every JavaScript runtime. Its `read`, `write`, `read_frame` and `write_frame` call `Fs.read_bytes` and `Fs.write_bytes`, so they need Node.js on Linux with `/proc/self/fd` and a `files` grant in `--policy`. They do not work on macOS, Windows or in browsers. `--pipeline core` rejects programs that use `std.parquet` with `SHK-B001`; use the default `auto`.
- `std.image` reads and writes PNG, JPEG, WebP and GIF, and supports cropping, flipping, rotation, tiling and pixel operations. `nchw`, which makes batches for CNNs, fails at build time with `SHK-B001`.
- `std.tiff` works on bytes in memory, including `decode_page` and `decode_roi`. `read_index`, `read_page` and `read_roi` fail at build time with `SHK-B001`; use `read`, which needs a file grant.

Pass a policy file with `--policy` to the CLI or the built program. For async ES module exports, pass host options as the last argument on each call.

- `random: true` enables `Random.bytes` and `Uuid.v4` through Web Crypto.
- `environment` lists the names that `Env.get` and `Env.list` can read in Node.js.
- `network` lists numeric IP addresses with ports for `Http.get` and Node.js `Http.request`. The latter preserves duplicate headers and returns the encoded body without following redirects.

The built program also contains the codecs and solvers that it calls: zstd, `std.pde`, sparse Cholesky and LU, `std.zarr`, `std.netcdf`, `std.tiff`, `std.hdf5`, `std.safetensors` and `std.image`. Reading or writing their files needs a file grant in Node.js.

Calls to `Https.request` fail at build time with `SHK-B001`. So do the training functions of `std.nn` and fits of `std.eis`.

### File access in Node.js

File grants require Linux with a working `/proc/self/fd`. The host keeps directory descriptors open and looks up one path component at a time. Absolute paths, `..` and traversal through symlinks are rejected. On macOS, Windows and other unsupported systems, a file grant stops execution before the program runs with `SHK-B002` and the message `FileSystem requires Node.js on Linux with /proc/self/fd`. Imported async functions reject their promises with the same code and message.

Pass `{"files":{"root":"input","allow":["read"]}}` in a JSON file with `--policy FILE` or as the final argument to an exported async function. The CLI resolves the root relative to the policy file. The imported function resolves it relative to the working directory.

- `read` permits `Fs.read_text`, `Fs.read_bytes`, `Fs.list` and `Fs.exists`. A bare final symlink counts as an entry even if its target is missing. A trailing `/` or `/.` requires a directory and rejects links. Missing entries return `Ok(false)` from `Fs.exists`. Invalid paths and missing permissions return `Err`. If the parent name ends in the literal suffix ` (deleted)`, Linux can make it indistinguishable from a removed directory. In that case the host returns `Err` instead of reporting absence.
- `create` permits new files and directories through `Fs.write_text`, `Fs.write_bytes` and `Fs.create_dir`.
- `modify` permits `Fs.replace_text` and `Fs.replace_bytes`. Replacing a missing file also requires `create` on the same `files` grant.

### Smaller modules

A module contains only the parts of the runtime that its program uses. A function that returns an integer takes less than 20 KB, and typed `Json` decoding about 60 KB. Add `--minify` to leave out comments and unneeded whitespace as well:

```sh
shiki build src/app.shiki --target js --minify -o dist/app.mjs
```

Names and strings stay the same, and so do source maps and the Shiki positions in errors. `--minify` works with `--bindings typescript`, but not with `--webgpu`.

### Passing a state without converting it

A public struct is checked and copied field by field on every call. Wrap a value that JavaScript does not need to read in `Opaque[T]` from `std.js`. It crosses the boundary in constant time, whatever its size.

```shiki title="counter.shiki"
import std.js.{Opaque}

pub struct Row { pub id: Int, pub title: String }
struct Model { rows: Array[Row], query: String }

pub fn start(count: Int) -> Opaque[Model] {
  let rows = (0..<count).map(fn(i) { Row { id: i, title: "row " + i.to_string() } }).collect()
  Opaque.new(Model { rows: rows, query: "" })
}

pub fn update(model: Opaque[Model], query: String) -> Opaque[Model] {
  Opaque.new(Model { rows: model.value().rows, query: query })
}

pub fn visible(model: Opaque[Model]) -> Array[Row] {
  let state = model.value()
  state.rows.iter().filter(fn(row) { row.title.contains(state.query) }).collect()
}

pub fn size(model: Opaque[Model]) -> Int {
  model.value().rows.len()
}
```

```js title="use.mjs"
import { size, start, update, visible } from "./app/index.js";

const first = start(10_000);
const next = update(first, "99");
console.log(size(next), visible(first).length, visible(next).length);
console.log(Object.keys(first), first === next);
try { size({ rows: [] }); } catch (e) { console.log(e.message); }
```

After `shiki build counter.shiki --target js --bindings typescript -o app`, `node use.mjs` prints:

```text
10000n 10000 280
[] false
expected an opaque Shiki Model, got an object that this module did not make
```

JavaScript receives an empty object. To show part of the state, export a function that returns that part, as `visible` does. `Model` itself can stay private. `update` returns a new value and leaves the contents of `first` as they were.

A function that returns the same `Opaque` returns the same object, so `===` tells whether the state changed. `Opaque.new` always makes a new object, even for equal contents. Passing `null`, a plain object, an `Opaque` of another type or one from another module throws a `TypeError`. TypeScript sees `Opaque<"Model">` and reports such mistakes at compile time.

Programs that export functions with `Opaque` need the default `--pipeline auto`. `core` rejects them with `SHK-B001`. On other targets, `Opaque` is a struct with one field. See [ADR 0479](https://github.com/ks250206/shiki-lang/blob/main/specification/0479-javascript-reachable-runtime-and-opaque-handles.md).

## Browser Wasm & Wasm Component Model (WIT)

The distributed CLI builds these libraries offline without rustc, Cargo or a Rust Wasm target. Export pure, synchronous, non-generic `pub fn` declarations from the entry module. Shiki emits the Core Wasm and Canonical ABI conversions directly. The library has no WASI imports.

```sh
shiki build src/lib.shiki --target browser -o dist/web.mjs
shiki build src/lib.shiki --target component -o dist/api.component.wasm
shiki build src/lib.shiki --target wit -o dist/api.wit
```

Serve the browser loader beside its generated `shiki-….wasm` file. Use a browser with Wasm GC, function references and exceptions, or Node.js 24.2+. For a component host such as Wasmtime 51, use the `library` world in `api.wit`. Call the host's post-return API after copying each result if the host exposes that step.

## Native FFI Bindings (Python, Rust, C#)

Generating native bindings requires stable Rust and a native linker.

```sh
shiki build src/lib.shiki --bindings python -o dist/lib.py
shiki build src/lib.shiki --bindings rust -o dist/lib.rs
shiki build src/lib.shiki --bindings csharp -o dist/lib.cs
```

See the [Target & Environment Support Matrix](../../reference/targets/) for per-module availability.

## Passing structured values

For a public struct `User`, TypeScript emits `UserInput` for arguments and a readonly `User` interface for results. An integer field accepts safe integers or bigints and returns a bigint. Nested records also run their Shiki invariants. Enum cases use a `tag`, with a `value` for data. For example, `Pair(Int, Int)` returns `{ tag: "Pair", value: [1n, 2n] }`. A named payload uses an object in `value`.

Pass JavaScript `Map` and `Set` instances. The binding copies them, checks their elements and applies Shiki structural key equality. Returned copies have TypeScript types `ReadonlyMap` and `ReadonlySet`. Native bindings and WIT use sequences of pairs for maps and sequences of elements for sets.

Types of the same name from different modules take their module path in TypeScript: `x.Model` becomes `x_Model` and `a.b.Model` becomes `a_b_Model`. Other types keep their short names.

JavaScript cannot choose the type arguments of a generic `pub fn`. The module leaves it out and the build prints the warning `SHK-B009`. Add a concrete `pub fn` that calls it to export it. If nothing concrete remains, the build fails with `SHK-B001`.

A tuple such as `(U8, I128)` becomes `tuple[int, int]` in Python, `(u8, i128)` in Rust and `(byte, Int128)` in C#. Python rejects out-of-range integers before calling the library. WIT uses `tuple<u64, u64>` for both 128-bit types, low word first, with two’s complement for signed values. Shiki rounds `F16` and `BF16` on entry from Python floats, Rust and WIT `f32`, or C# `float`. See the [full mapping in ADR 0330](https://github.com/ks250206/shiki-lang/blob/main/specification/0330-cross-target-ffi-boundary-type-unification.md).
