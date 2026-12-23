// The worker-side counterpart of gpu.rs and standard/inference.rs. Only
// fixed operation names cross the bridge. Tensor data has no device handles.
function webType(dtype) {
  if (dtype === "F32") return Float32Array;
  if (dtype !== "F64") throw webError("Tensor operations require F32 or F64");
  if (!webF64) throw webError("F64 Tensor requires shader-f64");
  return Float64Array;
}

adDevice = {
  compute(dtype, op, a, b, width) {
    const Type = webType(dtype);
    const rows = TENSOR_ROWS.has(op);
    const broadcast = op === "Mul" && b.length !== a.length;
    const length = ["Sum", "Max", "Mean"].includes(op) ? a.length / width : a.length;
    const groups = rows ? a.length / width : Math.ceil(length / 64);
    const constants = rows || broadcast ? { width } : {};
    return webCompute(dtype + "." + (broadcast ? "RowMul" : op), constants,
      new Type(a), new Type(b), groups, length);
  },
  matmul(dtype, a, b, [m, k, n]) {
    const Type = webType(dtype);
    return webCompute(dtype + ".Matmul", { k, n }, new Type(a), new Type(b), Math.ceil(m * n / 64), m * n);
  },
};

function webTensor(ctx, op, a, b, span, spec) {
  if (spec) webType(spec[0]);
  switch (op) {
    case "zeros": case "ones": case "filled": case "from_array": {
      const [dtype, shape] = spec;
      const value = op === "ones" ? 1 : op === "zeros" ? 0 : a;
      const data = op === "from_array" ? a : Array(elementCount(shape)).fill(value);
      return construct(["tensor", dtype, shape], data, false, span);
    }
    case "reshape": return { ...a, shape: spec[1] };
    case "item": return adElement(a, 0);
    case "data": case "shape": case "stop_gradient": case "transpose":
      return scientificMethod(a, op, [], span);
    case "map": return tensorMap(ctx, a, b, span);
    case "matmul": {
      const dims = [a.shape[0], a.shape[1], b.shape[1]];
      const values = adDevice.matmul(a.dtype, a.data, b.data, dims);
      return adTensor(a.dtype, spec[1], values, adProduct(a, b, dims));
    }
    case "add_bias": {
      const rhs = adElements(a.dtype, a.shape, a.data.map((_, i) => adElement(b, i % b.data.length)));
      return adKernel(a, "Add", rhs, false);
    }
    case "neg": case "add": case "sub": case "mul": case "div": {
      const t = a?.dtype ? a : b;
      const expand = x => x?.dtype ? x : adElements(t.dtype, t.shape, Array(t.data.length).fill(x));
      if (op === "neg") return adKernel(a, "Mul", expand(-1), false);
      return adKernel(expand(a), op[0].toUpperCase() + op.slice(1), expand(b), false);
    }
    case "log": return adKernel(a, "Log", null, false);
    default:
      if (!Object.hasOwn(TENSOR_KERNELS, op)) fail(span, "SHK-B001", "unsupported WebGPU Tensor method " + op);
      return adKernel(a, TENSOR_KERNELS[op], null, op === "softmax" || op.startsWith("row_"));
  }
}

const webMax = 3.4028234663852886e38;
function webPeak(xs) {
  let peak = 0;
  for (const x of xs) peak = Math.max(peak, Math.abs(x));
  return peak;
}

function webLogits(op, args, ids, ok, err, span) {
  const packed = op === "Ai.logits_i8";
  const n = Number(args[2]), width = Number(args[3]);
  const split = args[0].length;
  const weights = packed ? Uint32Array.from(args[0].concat(args[1]), Number)
    : new Float32Array(args[0].concat(args[1]));
  const params = new Uint32Array([n, width, ids.length, split, 0, 0, +packed, ...ids]);
  const scales = new Float32Array(params.buffer, 16, 2);
  scales.set(packed ? [args[5], args[6]] : [1, 1]);
  if (scales.some(x => x < 2 ** -126 || !Number.isFinite(Math.fround(x * 127))))
    return err("scale outside GPU F32 range");
  if (!weights.every(Number.isFinite)) return err("weight outside GPU F32 range");
  const e = packed ? scales[0] * 127 : webPeak(weights.subarray(0, split));
  const p = packed ? scales[1] * 127 : webPeak(weights.subarray(split));
  if (e * Math.max(e, p) * width > webMax / 4) return err("attention or projection may exceed GPU F32 range");
  const logits = webCompute("Inference", {}, weights, params, 1, n);
  return logits.every(Number.isFinite) ? ok(array(logits, span)) : err("non-finite logit");
}

function webAttention([q, k, v, r, w, h, causal], span) {
  const err = message => variant("Err", [message], span);
  const rows = Number(r), width = Number(w), heads = Number(h);
  if (rows < 1 || rows > 128 || width < 1 || width > 256 || heads < 1 || width % heads)
    return err("invalid attention dimensions");
  const n = rows * width;
  for (const xs of [q, k, v]) {
    if (xs.length !== n) return err("model weight count mismatch");
    if (!xs.every(Number.isFinite)) return err("non-finite model weight");
  }
  const input = new Float32Array(q.concat(k, v));
  if (!input.every(Number.isFinite)) return err("weight outside GPU F32 range");
  if (Math.max(webPeak(input.subarray(0, n)) * webPeak(input.subarray(n, 2*n)) * (width / heads),
               webPeak(input.subarray(2*n))) > webMax / 4) return err("projected attention may exceed GPU F32 range");
  const params = new Uint32Array([rows, width, heads, +causal]);
  const result = webCompute("Attention", {}, input, params, rows * heads, n);
  return result.every(Number.isFinite) ? variant("Ok", [array(result, span)], span) : err("non-finite attention output");
}

function webFloat(bits) {
  const view = new DataView(new ArrayBuffer(8));
  view.setBigInt64(0, bits);
  return view.getFloat64(0);
}

function webIntrinsic(ctx, name, args, span, spec) {
  const [a, b, c] = args;
  const [group, op] = name.split(".");
  if (group === "tensor") return webTensor(ctx, op, a, b, span, spec);
  if (group === "ad") return differentiate(ctx, a, op, args.slice(1), span);
  if (group === "Ai") return op === "multi_head" ? webAttention(args, span) : localInference(name, args, span, webLogits);
  switch (name) {
    case "value.eq": return equal(a, b);
    case "value.cmp": return BigInt(compare(a, b, ctx, span));
    case "value.key": return BigInt(Math.sign(keyCompare(a, b)));
    case "value.text": return display(a);
    case "value.nests": return (a?.[depth] ?? 0) < VALUE_LIMIT;
    case "trap.text": {
      const match = /^(SHK-R[0-9]{3}) (.*)$/s.exec(a);
      fail(span, match?.[1] ?? "SHK-R001", match?.[2] ?? a);
      break;
    }
    case "int.to_f64": return Number(a);
    case "int.unsigned_text": return BigInt.asUintN(64, a).toString();
    case "int.bit_and": return a & b;
    case "int.bit_or": return a | b;
    case "int.bit_xor": return a ^ b;
    case "int.shl": return BigInt.asIntN(64, a << (b & 63n));
    case "int.shr": return a >> (b & 63n);
    case "f64.from_bits": return webFloat(a);
    case "f64.bits": return BigInt.asIntN(64, floatBits(a));
    case "f64.text": return numberText(a);
    case "f64.fixed": return Number.isFinite(a) ? fixed(a, b) : numberText(a);
    case "f64.exp_fixed": return Number.isFinite(a) ? scientificText(a, Number(b), "e") : numberText(a);
    case "f64.exp_text":
      return Number.isFinite(a)
        ? (Object.is(a, -0) ? "-0e0" : a.toExponential().replace("e+", "e"))
        : numberText(a);
    case "f64.to_f32": return Math.fround(a);
    case "f64.to_f16": return rounded("F16", a);
    case "f64.to_bf16": return rounded("BF16", a);
    case "f64.neg": return negate(a, 0, span);
    case "f64.add": case "f64.sub": case "f64.mul": case "f64.div": case "f64.rem":
      return binary(a, {add:"+", sub:"-", mul:"*", div:"/", rem:"%"}[op], b, 0, span);
    case "char.code": return BigInt(a.codePointAt(0));
    case "char.from": return String.fromCodePoint(Number(a));
    case "str.byte": return BigInt(new TextEncoder().encode(a)[Number(b)]);
    case "str.bytes": case "str.from_bytes": {
      const bytes = b === undefined ? Uint8Array.from(a, Number) : new TextEncoder().encode(a).subarray(Number(b), Number(c));
      return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    }
    case "str.upper": return a.toUpperCase();
    case "str.lower": return a.toLowerCase();
    default:
      if (group === "char") return charMethod(a, op, args.slice(1), span);
      if (group === "f64") return method(ctx, a, op, args.slice(1), 0, span);
      fail(span, "SHK-B001", "unsupported WebGPU intrinsic " + name);
  }
}
