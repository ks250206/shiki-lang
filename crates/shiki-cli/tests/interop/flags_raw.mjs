// The Canonical ABI of a core module: node flags_raw.mjs MODULE.wasm
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const module = new WebAssembly.Module(readFileSync(process.argv[2]));
const fresh = () => new WebAssembly.Instance(module, {}).exports;
let wasm = fresh();
// A trap can leave the arena in use, so every check starts with a new instance.
const traps = f => {
  assert.throws(() => f(), WebAssembly.RuntimeError);
  wasm = fresh();
};
const list = (width, values) => {
  const at = wasm.cabi_realloc(0, 0, width, width * values.length);
  const view = new DataView(wasm.memory.buffer);
  values.forEach((v, i) => view["setUint" + 8 * width](at + i * width, v, true));
  return [at, values.length];
};

for (const n of [1, 8, 9, 16, 17, 32]) {
  const width = n <= 8 ? 1 : n <= 16 ? 2 : 4;
  const all = n === 32 ? 0xffffffff : 2 ** n - 1;
  const read = at => new DataView(wasm.memory.buffer)["getUint" + 8 * width](at, true);
  const top = 2 ** (n - 1);
  // Bits without a label are ignored in flat slots and written as zero.
  assert.equal(wasm["flip" + n](-1), 0);
  assert.equal(wasm["flip" + n](~all) >>> 0, all);
  assert.equal(wasm["flip" + n](~top) >>> 0, top);
  assert.equal(wasm["flip" + n](0) >>> 0, all);
  // The stride is exactly 1, 2 or 4 bytes, and memory can be dirty too.
  const dirty = (2 ** (8 * width) - 1 - all) >>> 0;
  assert.equal(wasm["size" + n](...list(width, [all + dirty, dirty, top + dirty, 0])), BigInt(n + 1));
  wasm = fresh();
  let at = wasm["opt" + n](1, -1);
  assert.deepEqual([new Uint8Array(wasm.memory.buffer)[at], read(at + width)], [0, 0]);
  wasm["cabi_post_opt" + n](at);
  at = wasm["opt" + n](0, -1);
  assert.deepEqual([new Uint8Array(wasm.memory.buffer)[at], read(at + width)], [1, all]);
  wasm["cabi_post_opt" + n](at);
  // The slot of the flags is joined with an f64, so its upper half is unused.
  at = wasm["var" + n](1, -1n);
  assert.equal(read(at + 8), 0);
  wasm["cabi_post_var" + n](at);
  traps(() => wasm["opt" + n](2, 0));
  traps(() => wasm["var" + n](3, 0n));
}

for (const n of [1, 256, 257]) {
  const width = n <= 256 ? 1 : 2;
  for (const i of [0, n - 1]) assert.equal(wasm["id" + n](i), i);
  for (const i of [n, n + 1, 65535, 65536, -1]) {
    traps(() => wasm["id" + n](i));
    traps(() => wasm["var" + n + "e"](0, BigInt(i)));
  }
  traps(() => wasm["var" + n + "e"](2, 0n));
  const [at, length] = list(width, [n - 1, 0]);
  const area = wasm["items" + n](at, length);
  const view = new DataView(wasm.memory.buffer);
  assert.equal(view["getUint" + 8 * width](view.getUint32(area, true), true), n - 1);
  wasm["cabi_post_items" + n](area);
  // One byte has no invalid value for 256 cases.
  if (n !== 256) for (const bad of [n, 2 ** (8 * width) - 1]) traps(() => wasm["items" + n](...list(width, [0, bad])));
}
