// ADR 0438. Share compiled code, never a running guest or its output.
import { run } from "./host.mjs";

export function createFetchHandler(module, permissions, { onError } = {}) {
  const grants = { ...permissions };
  return async function fetch(request) {
    if (request.method !== "GET") {
      return new Response(null, { status: 405, headers: { Allow: "GET" } });
    }
    if (new URL(request.url).pathname !== "/") {
      return new Response(null, { status: 404 });
    }
    const output = [];
    const stderr = [];
    const { ok, trap } = await run(module, {
      permissions: grants,
      signal: request.signal,
      stdout: text => output.push(text),
      stderr: onError ? text => stderr.push(text) : undefined,
    });
    if (onError && (!ok || stderr.length)) {
      // Diagnostics belong to the embedder. A broken logger must not change the response.
      try { await onError({ trap, stderr: stderr.join("") }); } catch { /* best effort */ }
    }
    return new Response(ok ? output.join("") : "Guest failed\n", {
      status: ok ? 200 : 500,
      headers: { "Content-Type": "text/plain; charset=utf-8", "Cache-Control": "no-store" },
    });
  };
}
