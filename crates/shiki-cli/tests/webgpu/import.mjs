// Exercise the same ES module entry points as a browser page.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

const [, , host, wasm] = process.argv;
const ns = await import(pathToFileURL(host));
assert.deepEqual(Object.keys(ns), [wasm ? "run" : "main"]);
let output = "";
const options = { stdout: text => { output += text; }, stderr: assert.fail };
if (wasm) await ns.run(await readFile(wasm), options);
else await ns.main(options);
assert.ok(output.length > 0);
process.stdout.write(output);
