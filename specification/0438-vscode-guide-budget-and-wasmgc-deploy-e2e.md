# ADR 0438 — VS Code guide and budgets, WasmGC deployment and browser tests

Accepted 2026-12-27 for [#810](https://github.com/ks250206/shiki-lang/issues/810).

## Trusted editor commands

[Shiki for VS Code](../editors/vscode/README.md) uses the configured executable
and the existing trusted-workspace boundary. **Open Language Guide** reads
`shiki guide list --lang en|ja`, searches names and summaries, and opens
`shiki guide TOPIC --lang en|ja` in a read-only document. The language is part
of the URI. With `shiki.guide.language` set to `auto`, a Japanese UI selects
Japanese and all other UIs select English. Explicit `en` and `ja` override it.

Quick Fix uses the LSP diagnostic code in saved and untitled Shiki documents.
For example, SHK-E002 opens effects, SHK-T007 traits, SHK-T014 performance,
SHK-R004 contracts and SHK-R003 testing. Diagnostics without a topic open
the picker. In particular, SHK-T001, SHK-T002 and SHK-T004 alone do not
identify a generics problem. The CLI remains the source of both translations.

[ADR 0429](0429-native-bench-budget.md) defines the two completion keys,
`allocs` and `copy_bytes`. A CodeLens above the attribute group of a benchmark
offers a manual budget check. Only a click on a current, saved local document
runs `shiki bench FILE --target native --filter NAME --check-budget --json`.
Opening, editing, saving, listing completions and requesting lenses never run it.
The Native toolchain and a CLI with Stage 2 are required for measurement.
One check runs at a time per extension host. Another click reveals the active
output. The progress notification offers cancellation and the extension stops
the CLI after 120 seconds. A missing executable prompts installation or path
configuration. If a failed run emits invalid JSON, the extension shows stderr.

The filter matches substrings. The Shiki Budgets channel lists every matching
row and each named metric's pass/fail, observed value and limit. An unbudgeted
row is labeled separately. Exit 1 with a schemaVersion 1 overrun is a measured
failure. Execution errors and unusable output surface as errors.

## Packaging a command

Run the [browser and Worker template](../templates/wasm-gc/README.md) or use
the following two steps on a Shiki command.

```sh
shiki build main.shiki --target wasm-gc -o app.wasm
shiki wasm-gc-bundle app.wasm -o bundle
```

The second step validates the module and checks for an exported main function.
It stages a fresh directory alongside the destination and refuses an existing
destination. Packaging runs no guest code. Ordinary builds retain single-file
output and their existing JSON schema.

| File | Contract |
| --- | --- |
| main.wasm | Unmodified guest including custom sections |
| host.mjs | Single-file portable host with the existing instantiate, run and requiredCapabilities APIs |
| manifest.json | Schema version 1, target, module and host filenames, sorted requiredPermissions and requiresJSPI |
| fetch.mjs | Standard Web Request and Response adapter importing the adjacent host |

`requiredPermissions` inventories permission-gated namespaces. As in
[ADR 0432](0432-wasmgc-clock-and-async.md), a clock import requires both
`clock` and `async`. A timer import or the `shiki.async` marker alone requires
`async`. The base host and JS string bridge require no grant. A nested wait
import sets `requiresJSPI`. This flags an engine requirement for that operation.
The manifest does not authorize anything. The embedder reviews it, selects
grants independently, and the host checks the actual module at link time.
Packaging rejects unknown host namespaces, including unknown `shiki:*` names.

## Fetch prototype

`createFetchHandler(compiledModule, permissions)` returns an asynchronous
`fetch(request)`. Each GET / creates a fresh instance and output buffer,
passes the request signal to the host, and returns stdout as UTF-8 text with
caching disabled. Other paths return 404 and other methods return 405 with
Allow GET. Guest traps return a generic 500 without partial output. The optional
third argument `{ onError }` receives a callback that observes `{ trap, stderr }`
on a guest trap or stderr output. These details stay with the embedder even
if the callback fails. Permission,
link and cancellation failures reject the promise for the embedder to handle.
The prototype buffers small responses and passes no headers, URL or body to
the guest. It introduces no HTTP imports or provider dependencies.

## Verification

Run `cargo test -p shiki-cli --test wasmgc deploy:: -- --nocapture`.
The harness compiles the template through the CLI. It interprets the Shiki
emitter for the existing nested-sleep fixture because the seed frontend rejects
indirect async calls. There is no compiler bootstrap. The Node harness uses a
loopback HTTP server with an explicit file list, a temporary browser profile
and a bounded wait for the page's result. Set `SHIKI_BROWSER` to an executable
to require a specific browser. Otherwise the harness looks for Chrome, Edge
or Chromium and reports a skip if absent. CI can set `SHIKI_REQUIRE_BROWSER=1`
to fail when no browser is found. On Linux, Chrome takes precedence over
Chromium across PATH directories. Browser launch and assertion failures
fail the test.

On Windows, Node 24.24.0 verified Fetch routing, permission denial,
concurrency and cancellation. Headless Chrome 159 and Edge 159 ran the template in a
window and a module Worker. The tests checked wall and monotonic readings,
root sleep, sequential calls, rejected overlapping and raw entry, independent
concurrent responses and cancellation. Nested sleeps and joins passed with
JSPI. With JSPI disabled, nested sleep reported SHK-B002 and root sleep still
worked. Runtime and Slot ABI v3, Provider ABI v1 and Host Provider ABI v2
remain unchanged.
