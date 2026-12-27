import { instantiate, requiredCapabilities, run } from "./bundle/host.mjs";
import { handle } from "./app.mjs";

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function rejects(work, expected) {
  try {
    await work();
  } catch (error) {
    if (error.code === expected || error.name === expected) return;
    throw error;
  }
  throw new Error("Expected " + expected);
}

async function load(dir, requiresJSPI) {
  const manifest = await (await fetch(dir + "/manifest.json")).json();
  const module = await WebAssembly.compile(await (await fetch(dir + "/" + manifest.module)).arrayBuffer());
  const { imports, capabilities } = requiredCapabilities(module);
  check(manifest.requiredPermissions.join() === "async,clock" && capabilities.clock && capabilities.async,
    "clock and async grants");
  check(manifest.requiresJSPI === requiresJSPI &&
    imports.some(i => i.module === "shiki:async" && i.name === "wait_nested") === requiresJSPI,
    "nested sleep metadata");
  return module;
}

async function test() {
  const permissions = { async: true, clock: true };
  const entropy = await WebAssembly.compileStreaming(fetch("entropy/main.wasm"));
  const manifest = await (await fetch("entropy/manifest.json")).json();
  check(manifest.requiredPermissions.join() === "async,clock,entropy", "entropy manifest");
  check(requiredCapabilities(entropy).capabilities.entropy, "entropy capability");
  for (const grant of [undefined, false, "true"]) {
    await rejects(() => instantiate(entropy, {
      permissions: { ...permissions, random: true, entropy: grant }, imports: { "shiki:entropy": {} },
    }), "SHK-B002");
  }
  let ids = "";
  check((await run(entropy, {
    permissions: { ...permissions, entropy: true, random: false }, stdout: s => { ids += s; },
  })).ok, "Web Crypto entropy");
  check(/^([a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}\n){2}[a-zA-Z0-9_-]{21}\n[0-7][0-9A-HJKMNP-TV-Z]{25}\n$/.test(ids), ids);
  const module = await load("bundle", false);
  const nested = await load("nested", true);
  for (const grants of [{}, { async: true }, { clock: true }]) {
    await rejects(() => instantiate(module, { permissions: grants }), "SHK-B002");
  }
  const lines = [];
  const stdout = text => lines.push(text);
  const { host, instance } = await instantiate(module, { permissions, stdout });
  for (let i = 0; i < 2; i++) {
    const before = Date.now();
    const work = host.main();
    check(lines.length === 0, "sleep must yield");
    await rejects(() => host.main(), "SHK-B002");
    await rejects(() => instance.exports.main(), "SHK-B002");
    await work;
    const [wall, elapsed] = lines.splice(0);
    check(Number(wall) >= before && Number(wall) <= Date.now(), "wall clock");
    check(BigInt(elapsed) >= 5000000n, "monotonic clock / sleep");
  }
  async function cancel(source) {
    const controller = new AbortController();
    const loaded = await instantiate(source, { permissions, signal: controller.signal, stdout });
    const pending = loaded.host.main();
    controller.abort();
    await rejects(() => pending, "AbortError");
    // Both fixtures sleep for 5 ms before their first print. Catch a
    // cancelled continuation that still resumes at the original deadline.
    await new Promise(resolve => setTimeout(resolve, 20));
    check(lines.length === 0, "cancelled output");
  }
  await cancel(module);
  const jspi = Boolean(WebAssembly.Suspending && WebAssembly.promising);
  if (jspi) {
    check((await run(nested, { permissions, stdout })).ok, "JSPI guest");
    check(lines.splice(0).join("") === "5\n3\n[Ok(5), Ok(8)]\n[Ok(8), Ok(5)]\n", "nested joins");
    await cancel(nested);
  }
  const saved = WebAssembly.Suspending;
  try {
    if (jspi) WebAssembly.Suspending = undefined;
    await rejects(() => run(nested, { permissions }), "SHK-B002");
    check((await run(module, { permissions })).ok, "root sleep without JSPI");
  } finally {
    if (jspi) WebAssembly.Suspending = saved;
  }

  const requests = await Promise.all([handle(new Request(location.origin)), handle(new Request(location.origin))]);
  for (const response of requests) {
    check(response.ok && /^\d+\n\d+\n$/.test(await response.text()), "concurrent fetch");
  }
  const controller = new AbortController();
  const pending = handle(new Request(location.origin, { signal: controller.signal }));
  controller.abort();
  await rejects(() => pending, "AbortError");

  // Exercise the unmodified template in both the Window and module Worker.
  const frame = document.createElement("iframe");
  frame.src = "/index.html";
  await new Promise(resolve => {
    frame.onload = resolve;
    document.body.append(frame);
  });
  const output = frame.contentDocument.querySelector("#output");
  const ready = () => ["Window", "Worker"].every(label => output.textContent.includes(label + ": "));
  if (!ready()) await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Template timed out: " + output.textContent)), 10000);
    const observer = new MutationObserver(() => {
      if (ready()) { clearTimeout(timeout); observer.disconnect(); resolve(); }
    });
    observer.observe(output, { childList: true });
  });
  check(output.textContent.match(/Unix \d+ ms, elapsed \d+ ns/g)?.length === 2, output.textContent);
  return navigator.userAgent + " JSPI=" + jspi + " fallback=true Worker=true";
}

export default test;
