import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { rmSync } from "node:fs";
import { createServer } from "node:http";

// Chrome on Windows CI sometimes loses its network service at startup and then
// hangs without opening the page. Only that is retried: once a request has
// arrived, the page may have run, so every failure is a result of the test.
class StartupError extends Error {}

// Serve one page to a headless browser. `handle(req, res, resolve, reject)`
// answers the requests and settles the result.
export async function runBrowser(command, profile, handle, timeout = 45000) {
  try {
    return await attempt(command, profile + "-1", handle, timeout);
  } catch (error) {
    if (!(error instanceof StartupError)) throw error;
    console.warn("Browser made no request. Retrying once. " + error.message);
    try {
      return await attempt(command, profile + "-2", handle, timeout);
    } catch (second) {
      second.cause = error;
      throw second;
    }
  }
}

// Every attempt has its own server, so a late request of a killed browser
// cannot reach the next one.
async function attempt([executable, ...args], profile, handle, timeout) {
  const { promise, resolve, reject } = Promise.withResolvers();
  const requests = [];
  const server = createServer((req, res) => {
    requests.push(req.url);
    return handle(req, res, resolve, reject);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const child = spawn(executable, [
    ...args, "--headless", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
    "--user-data-dir=" + profile, "http://127.0.0.1:" + server.address().port,
  ], { windowsHide: true, stdio: ["ignore", "ignore", "pipe"] });
  let log = "";
  child.stderr.on("data", data => { log = (log + data).slice(-2000); });
  const fail = message => {
    const Kind = requests.length === 0 ? StartupError : Error;
    reject(new Kind(message + ": " + requests.join(" ") + "\n" + log));
  };
  // The executable itself cannot run, so another attempt would not help.
  child.on("error", reject);
  // The last output, and a request sent just before, can arrive after the exit.
  child.on("exit", (code, signal) => setTimeout(fail, 250, "Browser exited " + (code ?? signal)));
  const timer = setTimeout(() => fail("Browser timed out"), timeout);
  try {
    return await promise;
  } finally {
    clearTimeout(timer);
    await stop(child);
    server.close();
    server.closeAllConnections();
    // A helper process may still hold a file. The caller removes the directory.
    try { rmSync(profile, { recursive: true, force: true, maxRetries: 5 }); } catch {}
  }
}

async function stop(child) {
  if (child.pid !== undefined && child.exitCode === null && child.signalCode === null) {
    const exited = once(child, "exit", { signal: AbortSignal.timeout(5000) }).catch(() => {});
    // Terminating the main process alone leaves the helpers of a hung Chrome.
    if (process.platform === "win32") spawnSync("taskkill", ["/pid", String(child.pid), "/t", "/f"], { stdio: "ignore" });
    child.kill("SIGKILL");
    await exited;
  }
  child.stderr.destroy();
  child.unref();
}
