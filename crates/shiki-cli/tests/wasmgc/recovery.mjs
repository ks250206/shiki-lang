import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { instantiate } from "../../src/backend/wasmgc/host.mjs";

const guest = await WebAssembly.compile(readFileSync("guest.wasm"));
const { instance: foreign } = await WebAssembly.instantiate(readFileSync("foreign.wasm"));
function overflow() { overflow(); }

// Both errors bypass V8's catch_all_ref. Exercise raw and managed entry,
// including the first admission after a different kind of entry failed.
for (const [fail, error] of [[overflow, RangeError], [foreign.exports.crash, WebAssembly.RuntimeError]]) {
  const lines = [];
  let interrupt = true;
  const { instance, host } = await instantiate(guest, { stdout(text) {
    assert.ok(site(1000) >= 0);
    assert.equal(site(1001), -1);
    if (interrupt) fail();
    lines.push(text);
  } });
  const { main, __shiki_site: site } = instance.exports;
  assert.throws(main, error);
  assert.equal(site(0), -1);
  interrupt = false;
  await host.main();
  interrupt = true;
  await assert.rejects(host.main(), error);
  assert.equal(site(0), -1);
  interrupt = false;
  main();
  assert.deepEqual(lines, ["42\n", "42\n"]);
  assert.equal(host.trapReport, null);
}

// Re-entry from a caller-supplied import must be rejected even for a raw
// invocation. Its rejection cannot erase the outer call's live sites.
let entries = 0, prints = 0, reentry;
const callbacks = Object.freeze({
  enter() { assert.equal(site(0), -1); entries++; return 0; },
  trap() { assert.fail("unexpected Shiki trap"); },
  print(_op, type) {
    if (type !== 5) return;
    const caller = site(0);
    assert.ok(caller >= 0);
    assert.throws(main, { code: "SHK-B002" });
    reentry = assert.rejects(host.main(), { code: "SHK-B002" });
    assert.equal(site(0), caller);
    if (++prints === 1) overflow();
  },
});
const { instance, host } = await instantiate(guest, { imports: { "shiki:host": callbacks } });
const { main, __shiki_site: site } = instance.exports;
assert.throws(main, RangeError);
await reentry;
assert.equal(site(0), -1);
main();
await reentry;
assert.equal(entries, 2);
assert.equal(prints, 2);

// Unwind enough JS frames to admit main, but too few for the guest's
// thousand recursive calls. Only catch the initial JS probe overflow.
let started = false;
function deep() {
  let frames;
  try { frames = deep() + 1; }
  catch (error) {
    if (started) throw error;
    return 0;
  }
  if (frames === 64) {
    started = true;
    main();
  }
  return frames;
}
assert.throws(deep, RangeError);
assert.equal(entries, 3);
assert.equal(prints, 2);
assert.equal(site(0), -1);
await host.main();
await reentry;
assert.equal(entries, 4);
assert.equal(prints, 3);
