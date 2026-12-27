import { Worker, isMainThread, workerData } from "node:worker_threads";

const STACK_MB = 256;

// As in the JavaScript runner, neither thread opens `process.stdout` or
// `process.stderr`: Node would make a pipe non-blocking.
if (isMainThread) {
  new Worker(new URL(import.meta.url), {
    stdout: true,
    stderr: true,
    workerData: process.argv.slice(2),
    resourceLimits: { stackSizeMb: STACK_MB },
  }).on("error", error => {
    if (error.code !== "SHK-B002") throw error;
    console.error("error[SHK-B002]: " + error.message);
    process.exitCode = 1;
  });
} else {
  const fs = await import("node:fs");
  const { run } = await import("./host.mjs");
  const [path, report, jsStringMode, clock, entropy] = workerData;
  const mode = jsStringMode === "polyfill" ? "off" : (jsStringMode || "auto");
  const allowPolyfill = jsStringMode !== "no-polyfill";
  // A pipe can take only a part of the text, or none of it for now.
  const wait = new Int32Array(new SharedArrayBuffer(4));
  const write = (fd, text) => {
    const bytes = Buffer.from(text);
    for (let at = 0; at < bytes.length; ) {
      try {
        at += fs.writeSync(fd, bytes, at);
      } catch (e) {
        if (e.code !== "EAGAIN") throw e;
        Atomics.wait(wait, 0, 0, 1);
      }
    }
  };
  const result = await run(fs.readFileSync(path), {
    // As on the interpreter, an explicit policy must grant clock reads.
    // Task scheduling is intrinsic and requires the checked Async effect.
    permissions: { async: true, clock: true, entropy: entropy === "allow" },
    denyClockReads: clock !== "allow",
    jsStringBuiltins: mode,
    allowJsStringPolyfill: allowPolyfill,
    // Node keeps a part of the worker's stack for itself.
    stackSize: (STACK_MB - 1) * 1024 * 1024,
    stdout: text => write(1, text),
    stderr: text => write(2, text),
  });
  if (!result.ok && result.trap) {
    fs.writeFileSync(report, JSON.stringify(result.trap));
  }
}
