// Reference check of #678: calls a composed component that jco transpiled.
//   node check.mjs <direction> <composed.js>
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const [direction, file] = process.argv.slice(2);
const { report, audit } = await import(pathToFileURL(file));

const flags = (...on) =>
  Object.fromEntries(["red", "green", "blue", "infrared"].map((k) => [k, on.includes(k)]));

// jco throws the error of a WIT `result` as `payload`.
function payload(call) {
  try {
    call();
  } catch (error) {
    if ("payload" in error) return error.payload;
    throw error;
  }
  assert.fail("expected an error");
}

const checks = {
  "rust-to-shiki"() {
    assert.deepEqual(report.summarize({ tag: "named", val: "炉🌙" }), {
      title: "炉🌙…",
      lines: [{ label: "炉🌙[infrared]", total: -10n, peak: 9223372036854775806n, on: flags("infrared") }],
      mean: 2.25,
      seen: flags("infrared"),
    });
    const problem = payload(() => report.summarize({ tag: "named", val: "x" }));
    assert.deepEqual(problem, { tag: "rejected", val: "no sensor x" });
    assert.equal(report.shift(-1n), 36n);
    assert.deepEqual(payload(() => report.shift(1n)).counts, new BigInt64Array([4n, 0n, 41n]));
    assert.deepEqual(report.repeat(300), [4000n, [""]]);
  },
  "shiki-to-rust"() {
    assert.deepEqual(audit.settle(), [
      "rent -925 [-900, -50, 25] 3",
      "food 0 [0] 0",
      "給与🌙 4294967295 [4294967295] 0",
    ]);
    assert.equal(audit.verify(), 6);
    assert.equal(audit.repeat(200), 858993274000n);
  },
};
checks[direction]();
console.log(`Node.js ${process.versions.node}`);
