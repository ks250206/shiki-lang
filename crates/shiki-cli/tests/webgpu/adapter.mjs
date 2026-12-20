// CPU WebGPU contract double for Node CI. Emulate the shader storage ABI,
// not Shiki values. The Rust test checks every source against the catalogue.
import assert from "node:assert/strict";
import { isMainThread } from "node:worker_threads";

const mode = process.env.SHIKI_TEST_WEBGPU;
const U = { MAP_READ: 1, COPY_SRC: 4, COPY_DST: 8, STORAGE: 128 };
const scalar = (words, index) => new Float32Array(words.buffer)[index];

function execute({ label, compute }, entries, groups) {
  const [, op] = label.split(".");
  const T = label.startsWith("F64.") ? Float64Array : Float32Array;
  const read = (i, Type = T) => new Type(entries.find(x => x.binding === i).resource.buffer.bytes);
  const out = read(2), a = read(0), b = entries.length === 3 ? read(1) : [];
  const { k, n, width } = compute.constants;
  assert.equal(groups, label === "Inference" ? 1 : label === "Attention" ? read(1, Uint32Array)[0] * read(1, Uint32Array)[2]
    : width && op !== "RowMul" ? a.length / width : Math.ceil(out.length / 64));
  if (op === "Matmul") {
    for (let i = 0; i < out.length; i++)
      for (let j = 0; j < k; j++) out[i] += a[Math.floor(i / n) * k + j] * b[j * n + i % n];
    return;
  }
  function softmax(v) {
    const max = Math.max(...v);
    const exp = v.map(x => Math.exp(x - max));
    const sum = exp.reduce((x,y) => x + y);
    return exp.map(x => x / sum);
  }
  if (label === "Attention") {
    const [rows, w, heads, causal] = read(1, Uint32Array), d = w / heads;
    assert.equal(a.length, 3 * out.length);
    for (let i = 0; i < out.length; i++) {
      const base = i - i % d, row = Math.floor(i / w);
      const p = softmax(Array.from({ length: causal ? row + 1 : rows }, (_, j) => {
        let sum = 0;
        for (let x = 0; x < d; x++) sum += a[base+x] * a[out.length + j*w + base%w + x];
        return sum / Math.sqrt(d);
      }));
      out[i] = p.reduce((x,y,j) => x + y * a[2*out.length + j*w + i%w], 0);
    }
    return;
  }
  if (label === "Inference") {
    const params = read(1, Uint32Array), [vocab,w,rows,split,,,packed] = params;
    const ids = Array.from(params.slice(7));
    assert.equal(rows, ids.length);
    assert.equal(split, Math.ceil(w * vocab / (packed ? 4 : 1)));
    const signed = new Int8Array(a.buffer);
    const weight = (m,i) => packed ? signed[m*split*4 + i] * scalar(params, 4+m) : a[m*split + i];
    const p = softmax(ids.map(id => {
      let sum = 0;
      for (let j = 0; j < w; j++) sum += weight(0,id*w+j) * weight(0,ids.at(-1)*w+j);
      return sum / Math.sqrt(w);
    }));
    for (let i = 0; i < vocab; i++)
      for (let j = 0; j < w; j++)
        for (let t = 0; t < rows; t++) out[i] += p[t] * weight(0,ids[t]*w+j) * weight(1,j*vocab+i);
    return;
  }
  if (width && op !== "RowMul") {
    for (let i = 0; i < a.length; i += width) {
      const xs = Array.from(a.slice(i, i+width)), max = Math.max(...xs);
      if (op === "Softmax") out.set(softmax(xs), i);
      else if (op === "SoftmaxGrad") {
        const dot = xs.reduce((s,x,j) => s + x*b[i+j], 0);
        out.set(xs.map((x,j) => x*(b[i+j]-dot)), i);
      } else if (op === "MaxWeight") {
        const count = xs.filter(x => x === max).length;
        out.set(xs.map(x => x === max ? 1 / count : 0), i);
      } else {
        assert.ok(["Sum","Mean","Max"].includes(op));
        out[i/width] = op === "Max" ? max : xs.reduce((x,y) => x+y) / (op === "Mean" ? width : 1);
      }
    }
    return;
  }
  for (const [i,x] of a.entries()) {
    const fn = {
      Add: () => x+b[i], Sub: () => x-b[i], Mul: () => x*b[i], Div: () => x/b[i],
      RowMul: () => x*b[Math.floor(i/width)], Relu: () => Math.max(x,0), ReluSlope: () => +(x>0),
      Tanh: () => Math.tanh(x), TanhSlope: () => 1-Math.tanh(x)**2, Exp: () => Math.exp(x),
      Log: () => Math.log(x), Sqrt: () => Math.sqrt(x), SqrtSlope: () => 0.5/x,
    }[op];
    assert.ok(fn, op);
    out[i] = fn();
  }
}

function device() {
  const buffers = new Set(), modules = new Set(), pipelines = new Set(), calls = [];
  let scopes = 0;
  return {
    pushErrorScope(kind) { assert.equal(kind, "validation"); scopes++; },
    async popErrorScope() { assert.equal(scopes--, 1); return null; },
    createShaderModule({ label, code }) {
      assert.ok(code.includes("@compute") && code.includes("fn kernel("));
      assert.ok(!modules.has(label), "module was recompiled");
      modules.add(label);
      return { label };
    },
    async createComputePipelineAsync({ label, layout, compute }) {
      assert.equal(compute.module.label, label);
      assert.equal(compute.entryPoint, "kernel");
      assert.equal(layout, "auto");
      const key = label + JSON.stringify(compute.constants);
      assert.ok(!pipelines.has(key), "pipeline was recompiled");
      pipelines.add(key);
      return { label, compute, getBindGroupLayout(i) { assert.equal(i,0); return label; } };
    },
    createBuffer({ size, usage }) {
      assert.ok(size > 0 && size % 4 === 0);
      const buffer = {
        usage, bytes: new ArrayBuffer(size), mapped: false,
        async mapAsync(modeValue) {
          assert.equal(modeValue, 1);
          assert.equal(usage, U.MAP_READ | U.COPY_DST);
          assert.ok(this.copied && !this.mapped);
          if (mode === "map-error") throw Error("readback failed");
          this.mapped = true;
        },
        getMappedRange() { assert.ok(this.mapped); return this.bytes; },
        unmap() { assert.ok(this.mapped); this.mapped = false; this.bytes.transfer(); },
        destroy() { assert.ok(!this.mapped && buffers.delete(this)); },
      };
      buffers.add(buffer);
      return buffer;
    },
    createBindGroup({ layout, entries }) {
      const binary = /\.(Add|Sub|Div|Mul|RowMul|SoftmaxGrad|Matmul)$|^(Attention|Inference)$/.test(layout);
      assert.deepEqual(entries.map(x => x.binding), binary ? [0,1,2] : [0,2]);
      return { layout, entries };
    },
    createCommandEncoder() {
      let pipeline, group, groups, ended = false, copy;
      return {
        beginComputePass() {
          return {
            setPipeline(p) { pipeline = p; },
            setBindGroup(i, g) { assert.equal(i,0); group = g; },
            dispatchWorkgroups(x,y,z) { assert.deepEqual([y,z],[1,1]); groups = x; },
            end() { ended = true; },
          };
        },
        copyBufferToBuffer(src,i,dst,j,n) {
          assert.ok(ended && i === 0 && j === 0);
          assert.equal(src.usage, U.STORAGE | U.COPY_SRC);
          assert.equal(n, src.bytes.byteLength);
          copy = () => { new Uint8Array(dst.bytes).set(new Uint8Array(src.bytes)); dst.copied = true; };
        },
        finish() {
          return () => {
            assert.equal(pipeline.label, group.layout);
            execute(pipeline, group.entries, groups);
            calls.push(group.layout);
            copy();
          };
        },
      };
    },
    queue: {
      writeBuffer(dst, offset, src) {
        assert.equal(dst.usage, U.STORAGE | U.COPY_DST);
        new Uint8Array(dst.bytes).set(new Uint8Array(src.buffer, src.byteOffset, src.byteLength), offset);
      },
      submit(commands) { commands.forEach(f => f()); },
    },
    destroy() {
      assert.equal(scopes, 0);
      assert.equal(buffers.size, 0);
      if (mode === "workload") {
        for (const key of ["F32.Matmul","F32.SoftmaxGrad","F32.ReluSlope","F32.RowMul","Attention","Inference"])
          assert.ok(calls.includes(key), key);
        assert.ok(calls.filter(key => key === "F32.Matmul").length >= 3);
        assert.equal(calls.filter(key => key === "Inference").length, 2);
        assert.ok(calls.length > pipelines.size);
      }
    },
  };
}

if (isMainThread) {
  Object.assign(globalThis, { GPUBufferUsage: U, GPUMapMode: { READ: 1 } });
  if (mode === "unisolated") globalThis.SharedArrayBuffer = undefined;
  const f64 = mode === "f64";
  const gpu = { async requestAdapter() {
    if (mode === "null") return null;
    return {
      features: new Set(f64 ? ["shader-f64"] : []),
      async requestDevice({ requiredFeatures }) {
        assert.deepEqual(requiredFeatures, f64 ? ["shader-f64"] : []);
        if (mode === "rejected") throw new Error("device denied");
        return device();
      },
    };
  }};
  Object.defineProperty(globalThis.navigator, "gpu", { value: mode === "missing" ? undefined : gpu });
}
