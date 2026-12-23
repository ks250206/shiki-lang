import { Worker, isMainThread, workerData } from "node:worker_threads";

// As in the JavaScript runner, neither thread opens `process.stdout` or
// `process.stderr`: Node would make a pipe non-blocking, and a large write
// would then fail with EAGAIN. `writeFileSync` also completes partial writes.
if (isMainThread) {
  new Worker(new URL(import.meta.url), {
    stdout: true,
    stderr: true,
    workerData: process.argv.slice(2),
    resourceLimits: { stackSizeMb: 256 },
  });
} else {
  const fs = await import("node:fs");
  const { run } = await import("./host.mjs");
  const [path, report, jsStringMode] = workerData;
  const mode = jsStringMode === "polyfill" ? "off" : (jsStringMode || "auto");
  const allowPolyfill = jsStringMode !== "no-polyfill";
  const result = await run(fs.readFileSync(path), {
    jsStringBuiltins: mode,
    allowJsStringPolyfill: allowPolyfill,
    stdout: text => fs.writeFileSync(1, text),
    stderr: text => fs.writeFileSync(2, text),
  });
  if (!result.ok && result.trap) {
    fs.writeFileSync(report, JSON.stringify(result.trap));
  }
}
