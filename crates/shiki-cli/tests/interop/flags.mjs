// The browser loader of flags and enums.
import { instantiate, url } from "./app.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const api = instantiate(readFileSync(url));
const nested = (value, items, variant) => ({
  rec: { before: 255, item: value, after: 254 }, items, opt: { tag: "some", value },
  res: { tag: "ok", value }, var: variant, tup: [253, value],
});

for (const n of [1, 8, 9, 16, 17, 32]) {
  const names = Array.from({ length: n }, (_, i) => "L" + i);
  const set = f => Object.fromEntries(names.map((name, i) => [name, f(i)]));
  const all = n === 32 ? 0xffffffff : 2 ** n - 1;
  for (const f of [() => false, () => true, i => i === 0, i => i === n - 1, i => i % 3 === 0]) {
    const value = set(f), rest = set(i => !f(i));
    const bits = names.reduce((sum, _, i) => sum + (f(i) ? 2 ** i : 0), 0);
    assert.deepEqual(api["flip" + n](value), rest);
    // A bitmask, also as a signed integer or with bits that have no label.
    assert.deepEqual(api["flip" + n](bits), rest);
    assert.deepEqual(api["flip" + n](bits | ~all), rest);
    // A missing label is false.
    assert.deepEqual(api["flip" + n](Object.fromEntries(names.filter((_, i) => f(i)).map(k => [k, true]))), rest);
    assert.deepEqual(api["opt" + n]({ tag: "some", value }), { tag: "ok", value: rest });
    assert.deepEqual(api["var" + n]({ tag: "Item", value }), { tag: "Item", value: rest });
    for (const v of [{ tag: "Item", value }, { tag: "Empty" }, { tag: "Num", value: -1.5 }]) {
      const all = nested(value, [value, rest, value], v);
      assert.deepEqual(api["echo" + n](all), all);
    }
  }
  assert.deepEqual(api["opt" + n](null), { tag: "err", value: set(() => true) });
  for (const bad of [{ Other: true }, { L0: 1 }, [], null, 0.5, 2 ** 32, -(2 ** 31) - 1, 1n, "L0", true]) {
    assert.throws(() => api["flip" + n](bad), TypeError);
  }
}

for (const n of [1, 256, 257]) {
  const every = Array.from({ length: n }, (_, i) => ({ tag: "C" + i }));
  assert.deepEqual(api["items" + n](every), every);
  for (const value of [every[0], every[n - 1]]) {
    assert.deepEqual(api["id" + n](value), value);
    const all = nested(value, every, { tag: "Item", value });
    assert.deepEqual(api["echo" + n + "e"](all), all);
  }
  assert.throws(() => api["id" + n]({ tag: "C" + n }), TypeError);
}

const operations = [0, 1234, 24, 12, 23, 124, 2, 4, 14, 1, 0, 1, 0, 2, 1, 0, 0, 1, 1, 2, 1, 24];
assert.deepEqual([...api.operations()].map(Number), operations);

// Results of a guest that does not follow the declarations.
const broken = instantiate(readFileSync("broken.wasm"));
assert.deepEqual(broken.flip1(0), { L0: true });
assert.equal(Object.values(broken.flip9(0)).filter(Boolean).length, 9);
assert.equal(Object.keys(broken.flip9(0)).length, 9);
for (const n of [1, 256, 257]) assert.throws(() => broken["id" + n]({ tag: "C0" }), TypeError);
