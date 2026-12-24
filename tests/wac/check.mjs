// Reference check of #678 and #679: calls a composed component that jco transpiled.
//   node check.mjs <direction> <composed.js>
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const [direction, file] = process.argv.slice(2);
const { report, audit, teller, census } = await import(pathToFileURL(file));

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

const north = {
  label: "north[red+blue]",
  total: 420n,
  peak: 40n,
  on: flags("red", "blue"),
};
const moon = {
  label: "炉🌙[infrared]",
  total: -10n,
  peak: 9223372036854775806n,
  on: flags("infrared"),
};
const empty = { label: "[]", total: 0n, peak: undefined, on: flags() };
const summarize = (tag, val) => report.summarize(val === undefined ? { tag } : { tag, val });

const outcome = (value, ...events) => ({ value, live: 0, events });

// The same calls and results as in run.py.
const checks = {
  "rust-to-shiki": [
    [
      () => summarize("all"),
      {
        title: "north…",
        lines: [north, moon, empty],
        mean: 2.25,
        seen: flags("red", "blue", "infrared"),
      },
    ],
    [() => summarize("above", 3), { title: "…", lines: [empty], mean: 4, seen: flags() }],
    [
      () => summarize("named", "炉🌙"),
      { title: "炉🌙…", lines: [moon], mean: 2.25, seen: flags("infrared") },
    ],
    [
      () => payload(() => summarize("named", "x🌙")),
      { tag: "rejected", val: "no sensor x🌙" },
    ],
    [() => payload(() => summarize("above", 1000)), { tag: "nothing" }],
    [() => payload(() => summarize("between", [3, 3])), { tag: "nothing" }],
    [() => payload(() => summarize("between", [1, 4])), { tag: "too-many", val: 3 }],
    [() => report.shift(-1n), 36n],
    [
      () => payload(() => report.shift(1n)),
      {
        id: 0,
        label: "north!",
        level: 0.5,
        on: flags("red", "blue"),
        counts: new BigInt64Array([4n, 0n, 41n]),
      },
    ],
    [() => report.repeat(3000), [40000n, [""]]],
  ],
  "shiki-to-rust": [
    [
      () => audit.settle(),
      [
        "rent -925 [-900, -50, 25] 3",
        "food 0 [0] 0",
        "給与🌙 4294967295 [4294967295] 0",
      ],
    ],
    [() => audit.verify(), 6],
    [() => audit.repeat(2000), 8589932740000n],
  ],
  "rust-resource": [
    [
      () => teller.run("early", 0n),
      outcome(1n, "new a", "new b", "drop b 0", "new b", "drop b 0", "new c", "new d", "drop c 0",
        "new unused", "drop unused 0", "drop d 1", "drop a 0"),
    ],
    [
      () => teller.run("early", 2n),
      outcome(3n, "new a", "new b", "drop b 0", "new b", "drop b 1", "drop a 3"),
    ],
    [
      () => teller.run("tried", 3n),
      outcome(3n, "new first", "new second", "close", "drop first 0", "drop second 3"),
    ],
    [() => teller.run("tried", 0n), outcome(-7n, "new first", "drop first 0")],
    [
      () => teller.run("ordered", 7n),
      outcome(7n, "new a", "new b", "new c", "drop c 0", "drop b 7", "drop a 107"),
    ],
    [
      () => teller.run("moved", 5n),
      outcome(16n, "new 炉🌙", "new b", "drop b 10", "drop 炉🌙 16"),
    ],
    [() => teller.run("rounds", 3000n), outcome(4498500n)],
  ],
  "shiki-resource": [
    [
      () => census.tour(),
      ["add 15 20", "total 17", "same 40", "join 17", "split 7 10", "refused only a part", "finish 10",
        "drop below zero 月🌙", "drop north", "drop north'", "late 2"],
    ],
    [() => census.churn(3000), 45015001n],
  ],
};

console.log(`Node.js ${process.versions.node}`);
let passed = 0;
for (const [call, wanted] of checks[direction]) {
  assert.deepEqual(call(), wanted);
  passed += 1;
}
// run.py requires this last line.
console.log(`JCO_OK ${direction} ${passed}`);
