import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createHost, instantiate, requiredCapabilities, run } from "../../src/backend/wasmgc/host.mjs";

const [module, immediate, sync] = await Promise.all(process.argv.slice(2).map(path =>
  WebAssembly.compile(readFileSync(path))));
const pure = requiredCapabilities(immediate);
assert.equal(pure.capabilities.async, true);
assert.equal(pure.capabilities.clock, undefined);
assert.ok(!pure.imports.some(i => i.module === "shiki:async"));
await assert.rejects(instantiate(immediate), { code: "SHK-B002" });
const values = [];
const stdout = s => values.push(s);
assert.ok((await run(immediate, { permissions: { async: true }, stdout })).ok);
assert.ok((await run(sync, { stdout })).ok);
assert.deepEqual(values, ["42\n", "42\n"]);

const { imports, capabilities } = requiredCapabilities(module);
assert.equal(capabilities.clock, true);
assert.equal(capabilities.async, true);
assert.deepEqual(imports.filter(i => i.module === "shiki:clock").map(i => i.name).sort(),
  ["monotonic_nanos", "now_millis"]);
assert.deepEqual(imports.filter(i => i.module === "shiki:async").map(i => i.name), ["wait"]);
for (const permissions of [{}, { clock: true }, { async: true }, { async: true, clock: "false" }]) {
  await assert.rejects(instantiate(module, { permissions, imports: { "shiki:clock": {} } }),
    { code: "SHK-B002" });
}

const permissions = { clock: true, async: true };
const clocks = createHost({ permissions }).imports["shiki:clock"];
const wall = Date.now();
assert.ok(clocks.now_millis() >= BigInt(wall) && clocks.now_millis() <= BigInt(Date.now()));
assert.equal(clocks.monotonic_nanos(), 0n);
const original = globalThis.performance;
try {
  // Simulate a long-running host, and a backwards sample.
  const readings = [0, 10000000000.125, 1];
  globalThis.performance = { now: () => readings.shift() };
  const read = createHost({ permissions }).imports["shiki:clock"].monotonic_nanos;
  assert.equal(read(), 0n);
  assert.equal(read(), 10000000000125000n);
  assert.equal(read(), 10000000000125000n);
} finally {
  globalThis.performance = original;
}

const live = new Set();
const schedule = globalThis.setTimeout;
const clear = globalThis.clearTimeout;
globalThis.setTimeout = (callback, ms) => {
  const timer = schedule(callback, ms);
  live.add(timer);
  return timer;
};
globalThis.clearTimeout = timer => {
  live.delete(timer);
  clear(timer);
};
const lines = [];
const loaded = await instantiate(module, { permissions, stdout: s => lines.push(s) });
for (let i = 0; i < 2; i++) {
  const work = loaded.host.main();
  await Promise.resolve();
  assert.deepEqual(lines, ["start\n"]);
  await assert.rejects(loaded.host.main(), { code: "SHK-B002" });
  await work;
  assert.deepEqual(lines.splice(0), ["start\n", "328351\n"]);
  assert.equal(live.size, 0);
}
const controller = new AbortController();
const cancelled = await instantiate(module, { permissions, signal: controller.signal });
const work = cancelled.host.main();
assert.equal(live.size, 1);
controller.abort();
await assert.rejects(work, { name: "AbortError" });
assert.equal(live.size, 0);
const failure = await run(module, { permissions, denyClockReads: true });
assert.equal(failure.ok, false);
assert.equal(failure.trap[0][4], "SHK-R011");
assert.match(failure.trap[0][5], /permission denied: Clock.now_millis/);
