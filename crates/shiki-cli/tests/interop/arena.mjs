import { url } from "./arena.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const module = new WebAssembly.Module(readFileSync(url));
assert.deepEqual(WebAssembly.Module.imports(module), []);
const fresh = () => new WebAssembly.Instance(module, {}).exports;
const w = fresh();
const alloc = (align, bytes) => w.cabi_realloc(0, 0, align, bytes);
const view = () => new DataView(w.memory.buffer);
const bytes = new TextEncoder().encode("日本語 🌃");
function string() {
  const p = alloc(1, bytes.length);
  new Uint8Array(w.memory.buffer, p, bytes.length).set(bytes);
  return p;
}
function check(p) {
  assert.equal(view().getUint32(p + 4, true), bytes.length);
  const data = view().getUint32(p, true);
  assert.deepEqual(new Uint8Array(w.memory.buffer, data, bytes.length), bytes);
}
function cycle() {
  const s = w.echo(string(), bytes.length);
  check(s);
  w.cabi_post_echo(s);

  const list = alloc(4, 16);
  for (const at of [list, list + 8]) {
    const data = string();
    view().setUint32(at, data, true);
    view().setUint32(at + 4, bytes.length, true);
  }
  const result = w.strings(list, 2);
  const base = view().getUint32(result, true);
  assert.equal(view().getUint32(result + 4, true), 2);
  check(base);
  check(base + 8);
  w.cabi_post_strings(result);
}
// ADR 0364. Without a Core import the arena still starts at byte 32.
assert.equal(fresh().cabi_realloc(0, 0, 1, 1), 32);
cycle();
const pages = w.memory.buffer.byteLength;
for (let i = 0; i < 10_000; i++) cycle();
assert.equal(w.memory.buffer.byteLength, pages);
// A post-return must reclaim both the returned value and all its children.
// Compare with a fresh instance to detect a reset delayed until the next lift.
const a = alloc(8, 8);
assert.equal(a, fresh().cabi_realloc(0, 0, 8, 8));
view().setBigUint64(a, 42n, true);
assert.equal(alloc(64, 1) % 64, 0);
const b = w.cabi_realloc(a, 8, 8, 100000);
assert.equal(b % 8, 0);
assert.equal(view().getBigUint64(b, true), 42n);
w.cabi_realloc(b, 100000, 8, 0);
w.unit();
assert.throws(() => fresh().cabi_realloc(0, 0, 8, -1), WebAssembly.RuntimeError);
assert.throws(() => fresh().cabi_realloc(0, 0, 3, 2), WebAssembly.RuntimeError);
assert.throws(() => fresh().scalar(0xd800), WebAssembly.RuntimeError);
for (const bad of [[0xc0, 0x80], [0xed, 0xa0, 0x80], [0xf4, 0x90, 0x80, 0x80], [0xef]]) {
  const guest = fresh();
  const p = guest.cabi_realloc(0, 0, 1, bad.length);
  new Uint8Array(guest.memory.buffer, p, bad.length).set(bad);
  assert.throws(() => guest.echo(p, bad.length), WebAssembly.RuntimeError);
}
