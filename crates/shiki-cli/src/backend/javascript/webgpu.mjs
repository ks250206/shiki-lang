// ADR 0340. The asynchronous device owner never blocks. Only the dedicated
// program worker waits for readback, so synchronous callbacks (including a
// nested AD tape and WasmGC imports) execute once, in program order.
function webError(reason) {
  const message = "WebGPU: " + reason + ". For CPU execution omit --webgpu or use --target interpreter.";
  return Object.assign(new Error("SHK-B002: " + message), { code: "SHK-B002", detail: message });
}

async function webDevice() {
  const gpu = globalThis.navigator?.gpu;
  if (!gpu) throw webError("navigator.gpu is unavailable");
  const adapter = await gpu.requestAdapter();
  if (!adapter) throw webError("requestAdapter() returned no compatible adapter");
  const f64 = adapter.features.has("shader-f64");
  const device = await adapter.requestDevice({ requiredFeatures: f64 ? ["shader-f64"] : [] });
  if (!device) throw webError("requestDevice() returned no device");
  // This cache belongs to precisely one device and one program invocation.
  const modules = new Map(), pipelines = new Map();
  async function dispatch({ key, constants, a, b, groups, length }) {
    if (!Object.hasOwn(webShaders, key)) throw webError("unknown kernel");
    const Type = key.startsWith("F64.") ? Float64Array : Float32Array;
    if (Type === Float64Array && !f64) throw webError("F64 requires shader-f64");
    const size = length * Type.BYTES_PER_ELEMENT;
    const U = GPUBufferUsage;
    const buffers = [];
    function allocate(size, usage) {
      const buffer = device.createBuffer({ size, usage });
      buffers.push(buffer);
      return buffer;
    }
    function input(data) {
      const buffer = allocate(data.byteLength, U.STORAGE | U.COPY_DST);
      device.queue.writeBuffer(buffer, 0, data);
      return buffer;
    }
    device.pushErrorScope("validation");
    let scoped = true;
    try {
      const signature = key + JSON.stringify(constants);
      let pipeline = pipelines.get(signature);
      if (!pipeline) {
        let module = modules.get(key);
        if (!module) {
          // The source is selected verbatim from the Rust catalogue. All
          // dimensions go into overrides, all guest data into storage.
          module = device.createShaderModule({ label: key, code: webShaders[key] });
          modules.set(key, module);
        }
        pipeline = await device.createComputePipelineAsync({
          label: key, layout: "auto", compute: { module, entryPoint: "kernel", constants },
        });
        pipelines.set(signature, pipeline);
      }
      const out = allocate(size, U.STORAGE | U.COPY_SRC);
      const read = allocate(size, U.MAP_READ | U.COPY_DST);
      // Auto layouts omit a statically unused second operand.
      const entries = [{ binding: 0, resource: { buffer: input(a) } }];
      if (b?.length) entries.push({ binding: 1, resource: { buffer: input(b) } });
      entries.push({ binding: 2, resource: { buffer: out } });
      const group = device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries });
      const encoder = device.createCommandEncoder();
      const pass = encoder.beginComputePass();
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, group);
      pass.dispatchWorkgroups(Math.min(groups, 65535), Math.ceil(groups / 65535), 1);
      pass.end();
      encoder.copyBufferToBuffer(out, 0, read, 0, size);
      device.queue.submit([encoder.finish()]);
      scoped = false;
      const validation = await device.popErrorScope();
      if (validation) throw webError(validation.message);
      await read.mapAsync(GPUMapMode.READ);
      try { return new Type(read.getMappedRange()).slice(); }
      finally { read.unmap(); }
    } finally {
      for (const buffer of buffers) buffer.destroy();
      if (scoped) await device.popErrorScope();
    }
  }
  return { device, dispatch, f64 };
}

const webThreads = globalThis.process?.release?.name === "node" ? await import("node:worker_threads") : null;
const webWorker = webThreads ? webThreads.workerData?.shikiWebGPU
  : typeof WorkerGlobalScope !== "undefined" && globalThis instanceof WorkerGlobalScope &&
    new URL(import.meta.url).searchParams.has("shiki-worker");
const webGC = typeof linkWebGC === "function";
let webSend, webF64;

function webCompute(key, constants, a, b, groups, length) {
  const response = new SharedArrayBuffer(8 + length * 8);
  const state = new Int32Array(response, 0, 1);
  webSend({ key, constants, a, b, groups, length, response });
  Atomics.wait(state, 0, 0);
  return Array.from(new Float64Array(response, 8));
}

async function webRun(bytes, options) {
  let session, worker;
  try {
    session = await webDevice();
    if (typeof SharedArrayBuffer !== "function")
      throw webError("SharedArrayBuffer requires a cross-origin isolated page (COOP/COEP)");
    const url = new URL(import.meta.url);
    url.searchParams.set("shiki-worker", "1");
    worker = webThreads
      ? new webThreads.Worker(url, { workerData: { shikiWebGPU: true }, resourceLimits: { stackSizeMb: PROGRAM_STACK_MB } })
      : new Worker(url, { type: "module" });
    await new Promise((resolve, reject) => {
      async function receive(msg) {
        try {
          if (msg.done) return resolve();
          if (msg.error) return reject(Object.assign(new Error(msg.error), { code: msg.code, detail: msg.detail }));
          if (msg.stdout !== undefined) return (options.stdout ?? writeOutput)(msg.stdout);
          if (msg.stderr !== undefined) return (options.stderr ?? writeError)(msg.stderr);
          const values = await session.dispatch(msg);
          new Float64Array(msg.response, 8).set(values);
          const state = new Int32Array(msg.response, 0, 1);
          Atomics.store(state, 0, 1);
          Atomics.notify(state, 0);
        } catch (e) { reject(e); }
      }
      if (webThreads) {
        worker.on("message", receive);
        worker.on("error", reject);
        worker.on("exit", code => reject(webError("worker exited early (" + code + ")")));
      } else {
        worker.onmessage = e => receive(e.data);
        worker.onerror = e => reject(webError(e.message));
      }
      worker.postMessage({ bytes, f64: session.f64 });
    });
  } catch (e) {
    if (e?.code?.startsWith?.("SHK-")) throw e;
    throw webError(e?.message ?? String(e));
  } finally {
    worker?.terminate();
    session?.device.destroy();
  }
}

async function webStart({ bytes, f64 }) {
  webSend = message => webThreads ? webThreads.parentPort.postMessage(message) : globalThis.postMessage(message);
  webF64 = f64;
  try {
    if (webGC) await linkWebGC(bytes);
    const ctx = { ...root(), emit: stdout => webSend({ stdout }), error: stderr => webSend({ stderr }) };
    const result = webEntry(ctx);
    if (result?.tag === "Err") fail("0:0:0", "SHK-R011", result.fields[0]);
    webSend({ done: true });
  } catch (e) {
    webSend({ error: e?.message ?? String(e), code: e?.code, detail: e?.detail });
  }
}

// Importing an artifact does not run guest code or request a device.
/** @param {{stdout?: (text: string) => void, stderr?: (text: string) => void}} [options] */
async function main(options = {}) { await webRun(undefined, options); }
/**
 * @param {BufferSource} bytes
 * @param {{stdout?: (text: string) => void, stderr?: (text: string) => void}} [options]
 */
async function run(bytes, options = {}) { await webRun(bytes, options); }

if (webWorker) {
  if (webThreads) webThreads.parentPort.once("message", webStart);
  else globalThis.onmessage = e => webStart(e.data);
} else if (import.meta.main && webThreads) {
  try {
    if (webGC) await run((await import("node:fs")).readFileSync(process.argv[2]));
    else await main();
  } catch (e) {
    const message = e.detail ?? e.message;
    writeError((process.env.SHIKI_DIAGNOSTIC_FORMAT === "json"
      ? JSON.stringify({ schemaVersion: 1, severity: "error", code: e.code, message }) : e.message) + "\n");
    process.exitCode = 1;
  }
}
