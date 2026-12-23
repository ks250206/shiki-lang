import { Worker, isMainThread, workerData } from "node:worker_threads";

const STACK_MB = 256;

if (isMainThread) {
  new Worker(new URL(import.meta.url), {
    workerData: process.argv.slice(2),
    resourceLimits: { stackSizeMb: STACK_MB },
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
    // Node keeps a part of the worker's stack for itself.
    stackSize: (STACK_MB - 1) * 1024 * 1024,
    stdout: text => fs.writeSync(1, text),
    stderr: text => fs.writeSync(2, text),
  });
  if (!result.ok && result.trap) {
    fs.writeFileSync(report, JSON.stringify(result.trap));
  }
}
