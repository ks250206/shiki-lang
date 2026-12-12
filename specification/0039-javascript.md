# ADR 0039 — JavaScript modules and TypeScript bindings

## Decision

The native CLI lowers the linked, checked Shiki program to an ES module. The [lowerer](../crates/shiki-cli/src/backend/javascript/lower.rs) emits functions, lexical bindings, branches, loops, calls and labelled exits. A small [runtime](../crates/shiki-cli/src/backend/javascript/runtime.mjs) implements checked operations. Building uses no JavaScript toolchain and embeds no Shiki interpreter. Node.js 24 runs the result. Existing native and WASI executable ABI 3 records remain independent of this format.

- `shiki run FILE --target js` invokes a temporary module with Node and translates traps back to Shiki diagnostics with the original file ID and UTF-8 byte offsets. It requires a zero-argument `main`. The CLI runner writes synchronously to stdout so a failed write retains the calling span. If `async fn main() -> Result[Unit, String]` returns `Err`, command execution fails with `SHK-R011`. Calling the imported function still yields the tagged result.
- `shiki build FILE --target js -o FILE.js` emits ESM and a v3 `FILE.js.map`. A `.mjs` suffix is also accepted. The entry file's `pub fn` declarations and `main` are named exports. Linked module members are internal. Importing the module has no application side effects. Direct execution uses `import.meta.main` (Node 24.2+).
- `shiki build FILE --target js --bindings typescript -o DIR` writes `index.js`, `index.js.map`, `index.d.ts` and `package.json`. This library supports a program without `main`. Writes require an empty, new or previously generated directory. The manifest uses a private, local version `0.0.0`, the `esm-v1` marker and an ESM-only exports map. Publishing is separate. TypeScript 5.6+ supports quoted export aliases, including JS keywords.
- The source map records a UTF-16 source column for each lowered line and includes all original source texts. Treat the map as source code when distributing a package. The build's `--format=json` digest identifies the ES module alone.

## Semantics

Fresh names and ordered argument temporaries preserve shadowing, short-circuit evaluation and immutable snapshots. Each call carries a depth-limited context. Preconditions run before the body. All ordinary exits including `return` and `?` run postconditions with the original parameters and result. Loop checks and recursive decrease checks are executable. Generated identifiers are compiler-controlled, and source strings are quoted as JSON.

All integers, including signed and unsigned fixed widths through 128 bits, are represented by `bigint`. Normal arithmetic traps on overflow, division by zero, signed minimum divided or reduced modulo −1 and invalid shift counts. Checked methods yield `None` on failure. Width-specific wrapping and saturating addition are explicit. `F64` uses a JS `number`. Shiki's explicit `to_f64()` can round large integers. Host math functions and decimal formatting can differ in the last digit across engines.

The [binding generator](../crates/shiki-cli/src/backend/javascript/bindings.rs) derives the runtime descriptor and both TypeScript directions from one checked signature.

| Shiki | Host to Shiki | Shiki to host |
| --- | --- | --- |
| `Int`, `I64`, fixed integers | In-range `bigint` or safe integral `number` | `bigint` |
| `F64`, `Bool` | `number`, `boolean` | Same |
| `String`, `Char` | Well-formed UTF-16, one scalar for `Char` | `string` |
| `Unit` | `undefined` | `undefined` |
| Array, tuple | Arrays checked recursively, exact tuple arity | Fresh arrays |
| `Option[T]` | Tagged value, or `null`/`undefined` for `None` | `{tag:"None"}` or `{tag:"Some",value}` |
| `Result[T,E]` | Tagged value | `{tag:"Ok",value}` or `{tag:"Err",error}` |
| `fn(A) -> B` | Explicit synchronous callback | Checked callable wrapper |

A callback argument grants access to that function for the call and any returned closures capturing it. Arguments and returns cross the same checked boundary in opposite directions. Callbacks are trusted to respect their declared purity. A host exception propagates to the host. Use `Result` for recoverable failures. The emitted library imports no JS modules and has no DOM or filesystem bindings. The runtime does not sandbox user-supplied JS.

An exported `async fn` accepts a value or a promise-like value at each argument. It resolves these dependencies together before checking and invoking the function, and returns a `Promise`. An input rejection or Shiki trap rejects it. Shiki `await` and `Task.join` accept direct Shiki async calls. Join evaluates arguments first, preserves result and buffered Console order and enforces the 32-task group product. The implementation uses the JS event loop, waits for all jobs and reports the first failure in input order. It does not provide parallel CPU workers, sibling cancellation or timeouts.

## Scope and checks

Supported internals include scalar operations, records, variants, pattern matching, closures, arrays, maps, sets, ranges and selected iterator and text methods. Effects are limited to `Console` and `Async`. Unsupported features fail at build time with `SHK-B001`, including scientific tensors, privileged host tasks, generic exports, nonportable public types and an exported `then` (which would interfere with dynamic import). Module and package I/O or runner failures use `SHK-B002`.

[Integration tests](../crates/shiki-cli/tests/javascript.rs) compare interpreter output and diagnostics, decode linked Unicode source maps with Node, exercise callbacks and promised arguments and run a strict TypeScript consumer after offline installation from an npm tarball. With Node 24.2+, npm and `tsc` on PATH, run `cargo test --locked --test javascript -- --include-ignored`.
