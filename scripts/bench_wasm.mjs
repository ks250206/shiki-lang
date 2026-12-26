// Node side of bench_wasm.py. One process is one cold sample.
//   node bench_wasm.mjs compile MODULE REPORT
//   node bench_wasm.mjs run|external MODULE REPORT WARMUP ITERATIONS
// The program's own output goes to stdout. Times go to REPORT, in nanoseconds.
import { readFileSync, writeFileSync, writeSync } from "node:fs";
import { instantiate } from "../crates/shiki-cli/src/backend/wasmgc/host.mjs";

const [mode, path, report, warmup = "0", iterations = "0"] = process.argv.slice(2);
const now = process.hrtime.bigint;
const timed = async action => {
  const start = now();
  const value = await action();
  return [value, Number(now() - start)];
};

// A pending compilation does not keep Node alive by itself.
const alive = setInterval(() => {}, 1000);
const bytes = readFileSync(path);
// The host's own `auto` mode compiles with these options first.
const [module, compileNs] = await timed(() => WebAssembly.compile(bytes, { builtins: ["js-string"] }));
const result = { compileNs, node: process.versions.node, v8: process.versions.v8, execArgv: process.execArgv };

if (mode === "run" || mode === "external") {
  let text = "";
  const [loaded, instantiateNs] = await timed(() => instantiate(module, {
    permissions: { async: true, clock: true },
    stdout: s => { text += s; },
    stderr: s => writeSync(2, s),
  }));
  const call = async () => {
    text = "";
    const [, ns] = await timed(() => loaded.host.main());
    return [text, ns];
  };
  const [first, firstNs] = await call();
  // Mask printed elapsed times only in external mode. Keep stdout raw for
  // the suite's own oracle and preserve rates (including SciMark scores).
  const normalize = s => s.replace(/-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?(?=\s?(?:ms|s)\b)/g, "#");
  if (mode === "external") result.outputs = [normalize(first)];
  const steadyNs = [];
  for (let i = 0; i < Number(warmup) + Number(iterations); i++) {
    const [output, ns] = await call();
    if (result.outputs) result.outputs.push(normalize(output));
    else if (output !== first) throw new Error(`run ${i + 2} printed ${JSON.stringify(output)}`);
    if (i >= Number(warmup)) steadyNs.push(ns);
  }
  Object.assign(result, { instantiateNs, firstNs, steadyNs, jsStringMode: loaded.jsStringMode });
  writeSync(1, first);
}
writeFileSync(report, JSON.stringify(result));
clearInterval(alive);
