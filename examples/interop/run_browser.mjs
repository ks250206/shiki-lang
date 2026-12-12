// Exercise the browser module from Node without starting an HTTP server.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { instantiate, url } from "./calibration.mjs";

const bytes = readFileSync(url);
assert.deepEqual(WebAssembly.Module.imports(new WebAssembly.Module(bytes)), []);
const api = instantiate(bytes);
assert.equal(api.correct, undefined);
assert.equal(api.label("測定🧪"), "sample 測定🧪");
assert.equal(api.combine(9007199254740993n, 1n), 9007199254740994n);
assert.equal(api.positive(0n), false);
assert.throws(() => api.combine(42, 1n), TypeError);
assert.throws(() => api.combine(2n ** 63n, 1n), TypeError);
assert.throws(() => api.label("\ud800"), TypeError);
assert.throws(() => api.ratio(1, 0), WebAssembly.RuntimeError);
assert.equal(api.ratio(3, 2), 1.5);
const samples = Float64Array.of(0, 1.25, 2.5).subarray(1);
const corrected = api.calibrate(samples, 0.25);
for (let i = 0; i < 100; ++i) api.calibrate(samples, i);
assert.deepEqual(api.calibrate(new Float64Array(), 1), new Float64Array());
assert.deepEqual(corrected, Float64Array.of(1, 2.25));
assert.deepEqual(samples, Float64Array.of(1.25, 2.5));
console.log(corrected);
