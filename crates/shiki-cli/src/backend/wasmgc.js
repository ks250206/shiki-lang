import { Worker, isMainThread, workerData } from "node:worker_threads";

if (isMainThread) {
  new Worker(new URL(import.meta.url), {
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
    stdout: text => fs.writeSync(1, text),
    stderr: text => fs.writeSync(2, text),
  });
  if (!result.ok && result.trap) {
    fs.writeFileSync(report, JSON.stringify(result.trap));
  }
}
