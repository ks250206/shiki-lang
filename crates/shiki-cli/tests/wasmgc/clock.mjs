import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createHost, instantiate, requiredCapabilities, run } from "../../src/backend/wasmgc/host.mjs";

const [module, immediate, sync, nested] = await Promise.all(process.argv.slice(2).map(path =>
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
  const readings = [0, 0.1, 5.1, 10000000000.125, 1];
  globalThis.performance = { now: () => readings.shift() };
  const read = createHost({ permissions }).imports["shiki:clock"].monotonic_nanos;
  assert.equal(read(), 0n);
  const before = read();
  assert.equal(read() - before, 5000000n);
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
  assert.throws(() => loaded.instance.exports.main(), { code: "SHK-B002" });
  await work;
  assert.deepEqual(lines.splice(0), ["start\n", "328351\n"]);
  assert.equal(live.size, 0);
}
assert.throws(() => loaded.instance.exports.main(), { code: "SHK-B002" });

// A guest failure after resumption must not survive the next entry.
let reads = 0;
const retry = await instantiate(module, {
  permissions, stdout: s => lines.push(s),
  imports: { "shiki:clock": {
    ...clocks, monotonic_nanos: () => ++reads === 2 ? -1n : clocks.monotonic_nanos(),
  } },
});
await assert.rejects(retry.host.main(), WebAssembly.Exception);
assert.equal(retry.host.trapReport[0][4], "SHK-R011");
await retry.host.main();
assert.equal(retry.host.trapReport, null);
assert.deepEqual(lines.splice(0), ["start\n", "start\n", "328351\n"]);
assert.equal(live.size, 0);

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

// A lifted closure and a function value wait on live stacks. The guest
// checks elapsed time on both sides of joins with different deadlines.
assert.ok(WebAssembly.Module.imports(nested).some(i => i.name === "wait_nested"));
// Only a promising entry runs on the smaller secondary stack.
const workerStack = 255 * 1024 * 1024;
const budget = async (source, stackSize) =>
  (await instantiate(source, { permissions, stackSize })).instance.exports.__shiki_stack.value;
assert.equal(await budget(module, workerStack), workerStack - 160 * 1024);
const suspending = WebAssembly.Suspending;
if (suspending && WebAssembly.promising) {
  assert.equal(await budget(nested, workerStack), 608 * 1024);
  assert.equal(await budget(nested, 512 * 1024), 352 * 1024);
  await assert.rejects(budget(nested, Infinity), { code: "SHK-B002" });
  const task = await instantiate(nested, { permissions, stdout: s => lines.push(s) });
  const done = task.host.main();
  assert.equal(live.size, 1);
  assert.throws(() => task.instance.exports.main(), { code: "SHK-B002" });
  await done;
  assert.deepEqual(lines.splice(0), ["5\n", "3\n", "[Ok(5), Ok(8)]\n", "[Ok(8), Ok(5)]\n"]);
  assert.equal(live.size, 0);
  const stop = new AbortController();
  const abortable = await instantiate(nested, { permissions, signal: stop.signal });
  const pending = abortable.host.main();
  assert.equal(live.size, 1);
  stop.abort();
  await assert.rejects(pending, { name: "AbortError" });
  assert.equal(live.size, 0);
}
try {
  WebAssembly.Suspending = undefined;
  assert.equal(await budget(nested, workerStack), workerStack - 160 * 1024);
  await assert.rejects(run(nested, { permissions }), { code: "SHK-B002" });
  assert.ok((await run(module, { permissions })).ok);
} finally {
  WebAssembly.Suspending = suspending;
}
