# WasmGC clocks in a browser and Worker

Use the Shiki CLI from this revision. From this directory, build the guest,
package it into a new directory, then serve the example over HTTP.

```sh
shiki build main.shiki --target wasm-gc -o app.wasm
shiki wasm-gc-bundle app.wasm -o bundle
python3 -m http.server 8080 --bind 127.0.0.1
```

Open <http://127.0.0.1:8080/> in a browser with WasmGC and WebAssembly
exception handling. Both Window and Worker print an epoch timestamp and
elapsed nanoseconds after a five millisecond sleep. Serve `.mjs` files as
JavaScript. Deploy `index.html`, `app.mjs`, `worker.mjs` and the complete
`bundle/` directory together. Move the previous bundle aside before rebuilding.

Keep `host.mjs` paired with the `main.wasm` from the same bundle. The CLI
selects host code from the guest's imports. If you change the guest, run
`shiki wasm-gc-bundle` again and deploy the new directory as a unit.
Granting a permission cannot restore a helper omitted from an older bundle.

Review `bundle/manifest.json` before deploying. The application explicitly grants
`clock` and `async` in [app.mjs](app.mjs). For direct execution, use
`await run(module, { permissions, stdout })` from `./bundle/host.mjs`.
For a Fetch API host, supply your compiled module at startup.

```js
import { createFetchHandler } from "./bundle/fetch.mjs";

export function start(module) {
  return createFetchHandler(module, { async: true, clock: true });
}
```

The returned asynchronous function accepts a standard Request. GET / returns
the guest's console output as plain text. Each request has a fresh guest and
its own cancellation signal. See [ADR 0438](../../specification/0438-vscode-guide-budget-and-wasmgc-deploy-e2e.md)
for status codes, failure handling and JSPI requirements.
