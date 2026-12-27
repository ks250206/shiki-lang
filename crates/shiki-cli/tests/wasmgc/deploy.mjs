import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dir = process.argv[2];
// Some Windows development hosts still use Node 22 for the test runner.
// Enable the exception-reference opcodes there, never in the deployed host.
if (process.versions.node.startsWith("22.")) {
  const { setFlagsFromString } = await import("node:v8");
  setFlagsFromString("--experimental-wasm-exnref");
}
const bundle = pathToFileURL(join(dir, "bundle") + "/");
const { createFetchHandler } = await import(new URL("fetch.mjs", bundle));
const module = await WebAssembly.compile(readFileSync(new URL("main.wasm", bundle)));
const request = new Request("https://example.org/");
const handle = createFetchHandler(module, { clock: true, async: true });
const entropy = await WebAssembly.compile(readFileSync(join(dir, "entropy/main.wasm")));
const grants = { async: true, clock: true };
await assert.rejects(createFetchHandler(entropy, grants)(request), /shiki:entropy/);
const ids = await createFetchHandler(entropy, { ...grants, entropy: true })(request);
assert.equal(ids.status, 200);
assert.match(await ids.text(), /^[0-9a-f-]{14}4[0-9a-f-]{4}[89ab]/);

await assert.rejects(createFetchHandler(module, {})(request), { code: "SHK-B002" });
for (const result of await Promise.all([handle(request), handle(request)])) {
  assert.equal(result.status, 200);
  assert.match(result.headers.get("Content-Type"), /^text\/plain/);
  assert.match(await result.text(), /^\d+\n\d+\n$/);
}
assert.equal((await handle(new Request(request, { method: "POST" }))).status, 405);
assert.equal((await handle(new Request(new URL("/missing", request.url)))).status, 404);
const controller = new AbortController();
const pending = handle(new Request(request, { signal: controller.signal }));
controller.abort();
await assert.rejects(pending, { name: "AbortError" });
const failed = await WebAssembly.compile(readFileSync(join(dir, "fail.wasm")));
const errors = [];
const report = createFetchHandler(failed, {}, { onError: error => errors.push(error) });
const response = await report(request);
assert.equal(response.status, 500);
assert.equal(await response.text(), "Guest failed\n");
assert.equal(errors.length, 1);
assert.equal(errors[0].stderr, "private\n");
assert.equal(errors[0].trap[0][4], "SHK-R003");
console.log("Node", process.version, "fetch passed");

function browserPath() {
  if (process.env.SHIKI_BROWSER) return process.env.SHIKI_BROWSER;
  const programs = [process.env.ProgramFiles, process.env["ProgramFiles(x86)"], process.env.LOCALAPPDATA];
  const paths = process.env.PATH.split(process.platform === "win32" ? ";" : ":");
  // Prefer the installed Chrome package across PATH directories. Ubuntu's
  // chromium wrapper may be unable to start a sandbox under AppArmor.
  const names = ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser",
    "msedge", "microsoft-edge", "chrome.exe", "msedge.exe"];
  const candidates = [
    ...programs.filter(Boolean).flatMap(root => [
      join(root, "Google/Chrome/Application/chrome.exe"),
      join(root, "Microsoft/Edge/Application/msedge.exe"),
    ]),
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ...names.flatMap(name => paths.map(root => join(root, name))),
  ];
  return candidates.find(existsSync);
}

const browser = browserPath();
if (!browser) {
  const message = "No Chrome, Chromium or Edge. Set SHIKI_BROWSER to an executable.";
  if (process.env.SHIKI_REQUIRE_BROWSER === "1") throw new Error(message);
  console.warn("SKIP WasmGC browser E2E: " + message + " Use SHIKI_REQUIRE_BROWSER=1 to require a browser.");
} else {
  await browserTest(browser);
}

async function browserTest(executable) {
  const files = new Map();
  for (const file of ["index.html", "app.mjs", "worker.mjs"]) {
    files.set("/" + file, new URL("../../../../templates/wasm-gc/" + file, import.meta.url));
  }
  files.set("/browser.mjs", new URL("./browser.mjs", import.meta.url));
  for (const folder of ["bundle", "nested", "entropy"]) {
    for (const file of ["host.mjs", "fetch.mjs", "manifest.json", "main.wasm"]) {
      files.set("/" + folder + "/" + file, join(dir, folder, file));
    }
  }
  // A loopback-only allowlist and a result POST keep real timers and Worker
  // scheduling intact. --dump-dom can finish before a suspended guest returns.
  const { promise, resolve, reject } = Promise.withResolvers();
  const requests = [];
  const server = createServer(async (req, res) => {
    requests.push(req.url);
    if (req.url === "/") {
      res.writeHead(200, { "Content-Type": "text/html" }).end(`<!doctype html><body><script type="module">
        try {
          const test = await import("./browser.mjs");
          await fetch("/pass", { method: "POST", body: await test.default() });
        } catch (error) {
          await fetch("/fail", { method: "POST", body: String(error) + "\\n" + error.stack });
        }
      </script>`);
    } else if (req.method === "POST" && ["/pass", "/fail"].includes(req.url)) {
      let result = "";
      for await (const chunk of req) result += chunk;
      res.end();
      if (req.url === "/pass") resolve(result);
      else reject(new Error(result));
    } else if (files.has(req.url)) {
      const mime = { mjs: "text/javascript", html: "text/html", json: "application/json", wasm: "application/wasm" };
      res.writeHead(200, { "Content-Type": mime[req.url.split(".").pop()] }).end(readFileSync(files.get(req.url)));
    } else res.writeHead(404).end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const child = spawn(executable, [
    "--headless", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
    "--user-data-dir=" + join(dir, "profile"), "http://127.0.0.1:" + server.address().port,
  ], { windowsHide: true, stdio: ["ignore", "ignore", "pipe"] });
  let log = "";
  child.stderr.on("data", data => { log = (log + data).slice(-2000); });
  child.on("error", reject);
  child.on("exit", code => reject(new Error("Browser exited " + code + "\n" + log)));
  const timer = setTimeout(() => reject(new Error("Browser timed out: " + requests.join(" ") + "\n" + log)), 45000);
  try {
    console.log(await promise);
  } finally {
    clearTimeout(timer);
    child.kill();
    server.close();
    server.closeAllConnections();
  }
}
