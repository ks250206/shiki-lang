import assert from "node:assert/strict";
import { users, tree, groups, pairs, signed, halves } from "./pkg/index.js";

const max = (1n << 128n) - 1n;
const user = { id: max, name: "Shiki" };
const input = new Map([["group", [user]]]);
const output = users(input);
assert.deepEqual(output, input);
assert.notEqual(output.get("group")[0], user);
const some = value => ({ tag: "Some", value });
const leaf = { tag: "Leaf", value: user };
const label = { tag: "Label", value: { text: "hello", count: 2n } };
const nested = some({ tag: "Pair", value: [leaf, { tag: "Pair", value: [label, { tag: "Empty" }] }] });
assert.deepEqual(tree(nested), nested);
assert.deepEqual(tree(null), { tag: "None" });
assert.deepEqual(groups({ tag: "Ok", value: new Set([1n, 1, 2]) }).value, new Set([1n, 2n]));
assert.deepEqual(groups({ tag: "Err", error: { tag: "Green" } }).error, { tag: "Green" });
assert.deepEqual([...pairs(new Map([[[1,2], "a"], [[1n,2n], "b"]]))], [[[1n,2n], "b"]]);
const cycle = { tag: "Pair" };
cycle.value = [leaf, cycle];
for (const bad of [cycle, { tag: "Missing" }, { tag: "Pair", value: [leaf] },
                   { tag: "Leaf", value: { ...user, name: "" } }, { tag: "Empty", value: 1 }])
  assert.throws(() => tree(some(bad)), TypeError);
for (const bad of [{}, [], new Map([[0, []]]), new Map([["g", [{ id: 1 }]]])])
  assert.throws(() => users(bad), TypeError);
assert.throws(() => groups({ tag: "Ok", value: [1] }), TypeError);
assert.throws(() => users(new Map([["g", [{ ...user, id: max + 1n }]]])), RangeError);
assert.equal(signed(-(1n << 127n)), -(1n << 127n));
assert.throws(() => signed(1n << 127n), RangeError);
assert.deepEqual(halves([1 + 2**-11, 1 + 2**-8]), [1, 1]);
assert.deepEqual(halves([-0, NaN]), [-0, NaN]);
