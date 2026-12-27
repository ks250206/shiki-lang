import assert from "node:assert/strict";
import { createHost } from "../../src/backend/wasmgc/host.mjs";

const calls = [];
Object.defineProperty(globalThis, "crypto", { configurable: true, value: {
  getRandomValues(bytes) { calls.push(bytes.length); return bytes.fill(0xff); },
} });
for (const permissions of [{}, { random: true }, { entropy: false }, { entropy: 1 }, { entropy: "true" }]) {
  const { imports } = createHost({ permissions });
  assert.ok(imports["shiki:random"]);
  assert.equal(imports["shiki:entropy"], undefined);
}
const denied = createHost({ permissions: { entropy: true }, denyEntropyReads: true }).imports["shiki:entropy"];
for (const n of [-1, 0, 4, 65537]) assert.equal(denied.bytes(n), 2);
assert.equal(denied.v4(), 2);
assert.throws(() => denied.byte(0), RangeError);
assert.deepEqual(calls, []);
const { imports } = createHost({ permissions: { entropy: true, random: false } });
const entropy = imports["shiki:entropy"];
assert.equal(imports["shiki:random"], undefined);
assert.equal(entropy.bytes(0), 0);
assert.throws(() => entropy.byte(0), RangeError);
for (const n of [-1, 65537, 2 ** 32, 0.5]) assert.throws(() => entropy.bytes(n), RangeError);
assert.deepEqual(calls, []);
assert.equal(entropy.bytes(65536), 0);
for (let i = 0; i < 65536; i++) assert.equal(entropy.byte(i), 255);
assert.throws(() => entropy.byte(65536), RangeError);
assert.equal(entropy.v4(), 0);
assert.equal(imports["shiki:host"].take_str(), "ffffffff-ffff-4fff-bfff-ffffffffffff");
assert.deepEqual(calls, [65536, 16]);
delete globalThis.crypto;
assert.equal(entropy.bytes(1), 1);
assert.equal(entropy.v4(), 1);
assert.throws(() => entropy.byte(0), RangeError);
