// The retry rules of launch.mjs, with this file as the browser.
import assert from "node:assert/strict";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { runBrowser } from "./launch.mjs";

const [, self, dir, mode, ...flags] = process.argv;
if (mode) {
  const url = flags.at(-1), count = join(dir, mode), started = existsSync(count) ? readFileSync(count, "utf8") : "";
  writeFileSync(count, started + "x");
  assert.ok(flags.some(flag => flag.startsWith("--user-data-dir=")));
  const first = started === "";
  console.error("Network service crashed, start " + (started.length + 1));
  if (mode === "hang" || mode === "recover" && first) setInterval(() => {}, 1000);
  else if (mode === "exit") process.exit(3);
  else {
    await fetch(url);
    if (mode === "silent") setInterval(() => {}, 1000);
    else if (mode === "crash") process.exit(4);
    else await fetch(url + (mode === "fail" ? "/fail" : "/pass"));
  }
} else {
  const handle = (req, res, resolve, reject) => {
    res.end();
    if (req.url === "/pass") resolve("passed");
    if (req.url === "/fail") reject(new Error("assertion failed"));
  };
  const check = async (mode, starts, verify) => {
    const command = [process.execPath, fileURLToPath(import.meta.url), dir, mode];
    await verify(runBrowser(command, join(dir, "profile-" + mode), handle, 8000));
    assert.equal(readFileSync(join(dir, mode), "utf8").length, starts, mode);
  };
  const twice = message => error => {
    assert.match(error.message, new RegExp(message + "[^]*start 2"));
    assert.match(error.cause.message, new RegExp(message + "[^]*start 1"));
    return true;
  };
  await Promise.all([
    check("pass", 1, async run => assert.equal(await run, "passed")),
    check("recover", 2, async run => assert.equal(await run, "passed")),
    check("hang", 2, run => assert.rejects(run, twice("Browser timed out"))),
    check("exit", 2, run => assert.rejects(run, twice("Browser exited 3"))),
    // The page was requested, so these are results.
    check("fail", 1, run => assert.rejects(run, /^Error: assertion failed$/)),
    check("crash", 1, run => assert.rejects(run, /Browser exited 4: \//)),
    check("silent", 1, run => assert.rejects(run, /Browser timed out: \//)),
  ]);
  await assert.rejects(runBrowser([join(dir, "missing")], join(dir, "profile"), handle), { code: "ENOENT" });
}
