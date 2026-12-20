// Paired with compiler/wasmgc.shiki's WebGPU module. The exported accessors
// are the only way to read and write its opaque GC arrays of externrefs.
let webInstance;
async function linkWebGC(bytes) {
  const registers = new WeakMap();
  function apply(id, ctx, frame) {
    let r = registers.get(frame);
    if (!r) {
      r = new Proxy(Object.create(null), {
        get: (_, key) => webInstance.get(frame, Number(key)),
        set: (_, key, value) => { webInstance.set(frame, Number(key), value); return true; },
      });
      registers.set(frame, r);
    }
    return webHooks[id](ctx, r);
  }
  const module = await WebAssembly.compile(bytes);
  const instance = await WebAssembly.instantiate(module, { "shiki:webgpu": { apply, test: apply } });
  webInstance = instance.exports;
}
