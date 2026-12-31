# ADR 0039 — JavaScript modules and TypeScript bindings

## Decision

The native CLI lowers the linked, checked Shiki program to an ES module. The [lowerer](../crates/shiki-cli/src/backend/javascript/lower.rs) emits functions, lexical bindings, branches, loops, calls and labelled exits. A small [runtime](../crates/shiki-cli/src/backend/javascript/runtime.mjs) implements checked operations. Building uses no JavaScript toolchain and embeds no Shiki interpreter. Node.js 24 runs the result. Existing native and WASI executable ABI 3 records remain independent of this format.

- `shiki run FILE --target js` invokes a temporary module with Node and translates traps back to Shiki diagnostics with the original file ID and UTF-8 byte offsets. It requires a zero-argument `main`. The CLI runner writes synchronously to stdout so a failed write retains the calling span. If `fn main() -> Result[Unit, String]` or `async fn main() -> Result[Unit, String]` returns `Err`, command execution fails with `SHK-R011`. Calling the imported function still yields the tagged result.
- `shiki build FILE --target js -o FILE.js` emits ESM and a v3 `FILE.js.map`. A `.mjs` suffix is also accepted. The entry file's `pub fn` declarations and `main` are named exports. Linked module members are internal. Importing the module has no application side effects. Direct execution uses `import.meta.main` (Node 24.2+).
- `shiki build FILE --target js --bindings typescript -o DIR` writes `index.js`, `index.js.map`, `index.d.ts` and `package.json`. This library supports a program without `main`. Writes require an empty, new or previously generated directory. The manifest uses a private, local version `0.0.0`, the `esm-v1` marker and an ESM-only exports map. `index.js` holds only the runtime declarations that the exported program can reach, and only the conversion arms of its boundary types (issue #1139). Publishing is separate. TypeScript 5.6+ supports quoted export aliases, including JS keywords.
- The source map records a UTF-16 source column for each lowered line and includes all original source texts. Treat the map as source code when distributing a package. The build's `--format=json` digest identifies the ES module alone.

[ADR 0483](0483-javascript-reachable-runtime-and-opaque-handles.md) applies to every output, `-o FILE.js` included. A module holds only the runtime declarations that its program reaches. `--minify` leaves out comments and unneeded whitespace. `std.js.Opaque[T]` crosses the boundary as a handle instead of a converted value.

## Semantics

Fresh names and ordered argument temporaries preserve shadowing, short-circuit evaluation and immutable snapshots. Each call carries a depth-limited context. Preconditions run before the body. All ordinary exits including `return` and `?` run postconditions with the original parameters and result. Loop checks and recursive decrease checks are executable. Generated identifiers are compiler-controlled, and source strings are quoted as JSON.

All integers, including signed and unsigned fixed widths through 128 bits, are represented by `bigint`. Normal arithmetic traps on overflow, division by zero, signed minimum divided or reduced modulo −1 and invalid shift counts. Checked methods yield `None` on failure. Width-specific wrapping and saturating addition are explicit. `F64` uses a JS `number`. Shiki's explicit `to_f64()` can round large integers. Host math functions and decimal formatting can differ in the last digit across engines.

The [binding generator](../crates/shiki-cli/src/backend/javascript/bindings.rs) derives the runtime descriptor and both TypeScript directions from one checked signature.

| Shiki | Host to Shiki | Shiki to host |
| --- | --- | --- |
| `Int`, `I64`, fixed integers | In-range `bigint` or safe integral `number` | `bigint` |
| `F64`, `F32`, `F16`, `BF16`, `Bool` | `number`, `boolean` | Same, rounded to the target precision |
| `Iterator[T]` | Array checked recursively | Replayable `Iterable<T>` |
| `Quantity` | Checked `{unit, value}` with canonical SI unit | Fresh object |
| `Tensor` | Checked `{dtype, shape, data}` with row-major numeric array | Fresh object and arrays |
| `String`, `Char` | Well-formed UTF-16, one scalar for `Char` | `string` |
| `Unit` | `undefined` | `undefined` |
| Array, tuple | Arrays checked recursively, exact tuple arity | Fresh arrays |
| `Option[T]` | Tagged value, or `null`/`undefined` for `None` | `{tag:"None"}` or `{tag:"Some",value}` |
| `Result[T,E]` | Tagged value | `{tag:"Ok",value}` or `{tag:"Err",error}` |
| `fn(A) -> B` | Explicit synchronous callback | Checked callable wrapper |

A callback argument grants access to that function for the call and any returned closures capturing it. Arguments and returns cross the same checked boundary in opposite directions. Callbacks are trusted to respect their declared purity. A host exception propagates to the host. Use `Result` for recoverable failures. The emitted library has no static imports. The runtime does not sandbox user-supplied JS.

An exported `async fn` accepts a value or a promise-like value at each argument. It resolves these dependencies together before checking and invoking the function, and returns a `Promise`. An input rejection or Shiki trap rejects it. Shiki `await` and `Task.join` accept direct Shiki async calls. Join evaluates arguments first, preserves result and buffered Console order and enforces the 32-task group product. The implementation uses the JS event loop, waits for all jobs and reports the first failure in input order. It does not provide parallel CPU workers, sibling cancellation or timeouts.

## Iteration, scientific values and hosts

A generator call checks contracts and builds a reusable recipe. Each traversal creates a fresh ES generator with its own mutable locals. Iterator close, early return, ordinary completion and traps run pending `defer` blocks in reverse order. The original trap takes precedence over cleanup errors.

The checked program supplies canonical product units. Tensor operations use binary64 intermediates and round on storage, including direct ties-to-even conversion for F16 and BF16. The interpreter shape bounds apply. Dense linear systems use column-pivoted QR.

The pure [std.random](0059-crypto.md) builtins lower to [random.mjs](../crates/shiki-cli/src/backend/javascript/random.mjs), which repeats the SplitMix64 kernel and the fdlibm `log`, `exp` and `cos` of the shared Rust runtime with BigInt state, so seeded streams match the other targets bit for bit. `Random.bytes` remains a host operation.

The [host adapter](../crates/shiki-cli/src/backend/javascript/host.mjs) grants no ambient file or network access. A host-enabled async export takes optional per-call options. Direct execution and the CLI accept `--policy FILE` followed by optional `-- ARG...`. File roots are relative to the policy file. No policy is embedded at build time. A `network` grant lists numeric IP and port pairs. `Http.get` uses trusted host fetch, checks the exact origin, omits credentials, disables redirects and bounds the response to 64 KiB and 10 seconds.

### Node.js file access

[ADR 0451](0451-js-nodejs-cross-os-fs.md) requires Linux with a working `/proc/self/fd`. The adapter opens the granted root once per invocation. Each subsequent lookup uses one component relative to a pinned directory descriptor. Intermediate directories must be readable and cannot be symlinks. Descriptors stay open until pending operations finish.

[Unified grants](0068-unified-file-root.md) share one root. The legacy alternatives are `read_root`, `create_root` and `modify_root`.

- `read` permits `Fs.read_text`, `Fs.read_bytes`, `Fs.list` and `Fs.exists`. Existence checks inspect a final link itself, even a dangling one. A trailing `/` or `/.` requires a directory and rejects links. Only a missing entry or component under a valid parent returns `Ok(false)`. Other lookup failures return `Err`, including an ambiguous procfs ` (deleted)` suffix when checking parent validity.
- `create` permits exclusive creation with `Fs.write_text`, `Fs.write_bytes` and `Fs.create_dir`.
- `modify` permits `Fs.replace_text` and `Fs.replace_bytes` via a sibling temporary file. Creating a missing entry through replacement also requires `create` on the unified root.

The [file_limit](0015-file-access.md) default is 4 MiB. File byte arrays are also capped at 16 MiB. Listings allow 16384 entries. With no applicable grant, a file operation returns `Err` unless a scoped handler supplies it. On macOS, Windows and other unsupported hosts, a file grant fails host setup before guest execution. The CLI and standalone module report `SHK-B002` with `FileSystem requires Node.js on Linux with /proc/self/fd`. An exported function rejects its promise with the same code and message.

## Scope and checks

Supported internals include scalar operations, records, variants, pattern matching, closures, arrays, maps, sets, ranges and selected iterator and text methods. Effects include `Console`, `Async`, `Clock` for sleep, and the listed file and network operations. Unsupported features fail at build time with `SHK-B001`, including complex numbers, automatic differentiation, unlisted host tasks, nonportable public types and an exported `then` (which would interfere with dynamic import). Module and package I/O or runner failures use `SHK-B002`.

JavaScript cannot choose the type or effect arguments of a generic `pub fn`, so the module leaves it out and the build warns with `SHK-B009`. Calls inside the module still reach it. If no concrete `pub fn` and no `main` remain, the build fails with `SHK-B001`, because the module would be empty.

A TypeScript type keeps its short Shiki name unless another bound type, or its generated `Input` type, has the same name. Then each of them outside the entry module takes its module path: `x.Model` becomes `x_Model` and `a.b.Model` becomes `a_b_Model`. If a name still collides, the separator is `$` (`a$b$Model`), which no Shiki name contains.

[Integration tests](../crates/shiki-cli/tests/javascript.rs) compare interpreter output and diagnostics, decode linked Unicode source maps with Node, exercise callbacks and promised arguments and run a strict TypeScript consumer after offline installation from an npm tarball. With Node 24.2+, npm and `tsc` on PATH, run `cargo test --locked --test javascript -- --include-ignored`.
