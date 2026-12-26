import { createFetchHandler } from "./bundle/fetch.mjs";

// The deployment chooses the grants. Never grant permissions from a downloaded manifest.
const permissions = { clock: true, async: true };
const response = await fetch(new URL("./bundle/main.wasm", import.meta.url));
if (!response.ok) throw new Error(`Loading main.wasm failed (${response.status})`);
const module = await WebAssembly.compile(await response.arrayBuffer());

export const handle = createFetchHandler(module, permissions);

export async function sample() {
  const result = await handle(new Request(new URL("/", import.meta.url)));
  if (!result.ok) throw new Error(`Guest failed (${result.status})`);
  const [wall, elapsed] = (await result.text()).trim().split("\n");
  return { wall, elapsed };
}
