// Match Dtype::round, including ties at the subnormal boundary. F16 and
// BF16 are rounded once, directly from the original binary64 value.
function rounded(dtype, x) {
  if (dtype === "F64" || !Number.isFinite(x)) return x;
  if (dtype === "F32") return Math.fround(x);
  const [fraction, limit] = dtype === "F16" ? [10, 15] : [7, 127];
  const exponent = Number((floatBits(x) >> 52n) & 2047n) - 1023;
  const unit = 2 ** (Math.max(exponent, 1 - limit) - fraction);
  const scaled = Math.abs(x) / unit;
  const floor = Math.floor(scaled);
  const nearest = scaled - floor === 0.5 ? floor + floor % 2 : Math.round(scaled);
  const result = nearest * unit;
  return Math.sign(x) * (result >= 2 ** (limit + 1) ? Infinity : result);
}

// The nearest decimal may miss the wider upper interval at a power
// of two. Try its neighbour at the same precision before adding a digit.
function shortestF32(x) {
  const a = Math.abs(x);
  for (let n = 0; n < 9; n++) {
    const text = a.toExponential(n);
    const y = Number(text);
    if (Math.fround(y) === a) return Math.sign(x) * y;
    const [m, e] = text.split("e");
    const up = Number((Number(m.replace(".", "")) + 1) + "e" + (Number(e) - n));
    if (Math.fround(up) === a) return Math.sign(x) * up;
  }
  return x;
}

// Dtype::shortest: the shortest decimal that rounds back to x at the
// width, using round-half-to-even (`scientificText`) to match Rust's
// `Dtype::shortest` (#419).
function dtypeShortest(dtype, x) {
  if (dtype === "F64" || !Number.isFinite(x) || x === 0) return x;
  if (dtype === "F32") return shortestF32(x);
  for (let n = 0; n < 17; n++) {
    const y = Number(scientificText(x, n, "e"));
    if (rounded(dtype, y) === x) return y;
  }
  return x;
}

// A value whose narrow floats are in shortest form, so that display shows
// them as their own width does (the Core dtype specifies the width).
function shown(v, d) {
  if (d === null || v === undefined || v === null) return v;
  if (typeof d === "string") return typeof v === "number" ? dtypeShortest(d, v) : v;
  if (d[0] === "a" && Array.isArray(v)) return v.map(x => shown(x, d[1]));
  if (!Array.isArray(v.fields)) return v;
  const field = d[0] === "v" ? () => d[1]
    : d[0] === "r" ? () => (v.tag.endsWith("Ok") ? d[1] : d[2])
    : i => d[1][i];
  return { ...v, fields: v.fields.map((x, i) => shown(x, field(i))) };
}

function elementCount(shape) {
  return shape.reduce((a, b) => a * b, 1);
}
function tensor(dtype, shape, values) {
  // Keep immutable kernel results in their native buffer. Quantize from
  // binary64 exactly once, including F16 and BF16 halfway cases.
  const data = dtype !== "F64" ? Float64Array.from(values, x => rounded(dtype, x))
    : values instanceof Float64Array ? values : new Float64Array(values);
  return { dtype, shape, data };
}
function construct([kind, dtype, shape], input, csv, span) {
  if (kind === "quantity") return { unit: dtype, value: input };
  const count = elementCount(shape);
  if (!csv) {
    if (input.length !== count) fail(span, "SHK-R008", "tensor element count mismatch");
    return tensor(dtype, shape, input);
  }
  const values = [];
  const bad = message => variant("Err", [message], span);
  for (const row of method(null, input, "lines", [], 0, span)) {
    let cols = 0;
    for (const field of row.split(",")) {
      const cell = method(null, field, "trim", [], 0, span);
      if (/^[+-]?(?:nan|inf(?:inity)?)$/iu.test(cell)) return bad("non-finite numeric cell");
      if (!/^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$/u.test(cell))
        return bad("invalid numeric cell");
      const x = Number(cell);
      if (!Number.isFinite(rounded(dtype, x))) return bad("non-finite numeric cell");
      if (++cols > shape[1]) return bad("wrong column count");
      values.push(x);
    }
    if (cols !== shape[1]) return bad("wrong column count");
    if (values.length > count) return bad("wrong row count");
  }
  if (values.length !== count) return bad("wrong row count");
  return variant("Ok", [tensor(dtype, shape, values)], span);
}

// Synchronous Core uses the same checked tensor kernels as the JS frontend.
function hostTensor(ctx, name, [a, b], span, spec) {
  const op = name.slice(7);
  switch (op) {
    case "from_csv": return construct(["tensor", ...spec], a, true, span);
    case "from_array": return construct(["tensor", ...spec], a, false, span);
    case "reshape": return construct(["tensor", ...spec], a.data, false, span);
    case "ones": case "zeros": case "filled":
      return tensor(...spec, Array(elementCount(spec[1])).fill(op === "filled" ? a : Number(op === "ones")));
    case "item": return a.data[0];
    case "neg": return tensor(...spec, a.data.map(x => -x));
    case "add": case "sub": case "mul": case "div":
      return scientificBinary(a, {add:"+", sub:"-", mul:"*", div:"/"}[op], b);
    case "map": return tensorMap(ctx, a, b, span);
    default: return scientificMethod(a, op, [b], span);
  }
}

function displayTensor({dtype, shape, data}) {
  // Tensor display uses Rust's Debug form of individual F64 elements.
  const debug = x => {
    const size = Math.abs(x);
    if (Number.isFinite(x) && size && (size < 1e-4 || size >= 1e16))
      return x.toExponential().replace("e+", "e");
    return numberText(x) + (Number.isInteger(x) ? ".0" : "");
  };
  return "Tensor[" + [dtype, ...shape].join(", ") + "] [" + Array.from(data, x => debug(dtypeShortest(dtype, x))).join(", ") + "]";
}

function quantityMethod(v, op, [a, offset, symbol, digits], span, unit) {
  const x = v.value;
  switch (op) {
    case "pow": case "powi": return { unit, value: scalarPower(x, a, span) };
    case "sqrt": return { unit, value: Math.sqrt(x) };
    case "min": case "max": {
      const choose = Number.isNaN(x) || (op === "min" ? a.value < x : a.value > x);
      return choose ? a : v;
    }
  }
  const converted = (x - offset) / a.value;
  if (op === "@to") return converted;
  if (digits < 1n || digits > 17n) fail(span, "SHK-R007", "expected 1..17 significant digits");
  let result = numberText(converted);
  if (Number.isFinite(converted)) {
    const scientific = scientificText(converted, Number(digits) - 1, "e");
    const e = BigInt(scientific.split("e")[1]);
    result = -4n <= e && e < digits ? fixed(converted, digits - 1n - e) : scientific;
  }
  return result + " " + symbol;
}
function makeComplex(re, im, unit) {
  return unit !== undefined ? { complex: true, unit, re, im } : { complex: true, re, im };
}
// The dimensional Core ABI stores a complex pair of quantity records.
// Reuse the scalar kernels and restore the checked result dimension.
function coreComplexQuantity(op, [x, y], name, span) {
  const scalar = v => v?.name === "@ComplexQuantity"
    ? makeComplex(v.fields[0].fields.value, v.fields[1].fields.value)
    : v?.fields?.value ?? v;
  const a = scalar(x), b = scalar(y);
  const quantity = value => record(name, {value}, span);
  if (op === "abs") return quantity(Math.hypot(a.re, a.im));
  const z = op === "conj" ? makeComplex(a.re, -a.im) : scientificBinary(a, op, b);
  if (name === "@Complex") return z;
  return record("@ComplexQuantity", {0:quantity(z.re), 1:quantity(z.im)}, span);
}
function complexValue(a, b) {
  if (a?.unit !== undefined) return makeComplex(a.value, b.value, a.unit);
  return makeComplex(a, b, undefined);
}
function complexDivide(a, b, c, d) {
  const scale = Math.max(Math.abs(c), Math.abs(d));
  const x = c / scale, y = d / scale;
  const den = x * x + y * y;
  const prescale = scale >= 1 || Math.max(Math.abs(a), Math.abs(b)) <= scale;
  const ar = prescale ? a / scale : a;
  const bi = prescale ? b / scale : b;
  const re = ar * (x / den) + bi * (y / den);
  const im = bi * (x / den) - ar * (y / den);
  return prescale ? [re, im] : [re / scale, im / scale];
}
function scientificBinary(a, op, b, unit) {
  if (a?.complex || b?.complex) {
    const aScalar = !a?.complex, bScalar = !b?.complex;
    const ar = a?.complex ? a.re : (a?.unit !== undefined ? a.value : a);
    const ai = a?.complex ? a.im : 0;
    const cr = b?.complex ? b.re : (b?.unit !== undefined ? b.value : b);
    const ci = b?.complex ? b.im : 0;
    const outUnit = op === "+" || op === "-"
      ? (a?.complex ? a.unit : b.unit)
      : (unit !== undefined ? unit : (a?.complex ? a.unit : b.unit));
    let re, im;
    switch (op) {
      case "+": re = ar + cr; im = ai + ci; break;
      case "-": re = ar - cr; im = ai - ci; break;
      case "*":
        if (bScalar) { re = ar * cr; im = ai * cr; }
        else if (aScalar) { re = ar * cr; im = ar * ci; }
        else { re = ar * cr - ai * ci; im = ar * ci + ai * cr; }
        break;
      case "/":
        if (bScalar) { re = ar / cr; im = ai / cr; }
        else { [re, im] = complexDivide(ar, ai, cr, ci); }
        break;
      default: throw new Error("invalid complex operator");
    }
    return makeComplex(re, im, outUnit);
  }
  if (op === "**") return { unit, value: scalarPower(a.value, b) };
  // The checker has already computed the normalized dimension of products.
  const v = typeof a === "number" ? b : a;
  const other = v === a ? b : a;
  if (v.dtype)
    return tensor(v.dtype, v.shape, v.data.map((x, i) => binary(x, op, other.data?.[i] ?? other)));
  // Keep the operand order: `1.0 / r` is not `r / 1.0`.
  return { unit: unit ?? v.unit, value: binary(a.value ?? a, op, b.value ?? b) };
}
// tensor.rs `compute`: elementwise kernels, a row multiplier for Mul, and
// row reductions over `width` elements, in the same order of operations.
// Results are not rounded to the dtype; the caller rounds them.
const TENSOR_ROWS = new Set(["Sum", "Mean", "Max", "Softmax", "MaxWeight", "SoftmaxGrad"]);
function tensorKernel(op, a, b, width) {
  const pair = op === "Add" || op === "Sub" || op === "Mul" || op === "Div" || op === "SoftmaxGrad";
  if (width === 0 || a.length === 0 || a.length % width !== 0
    || (pair && b.length !== a.length && !(op === "Mul" && b.length === a.length / width))
    || (!pair && b.length !== 0))
    throw new Error("invalid tensor kernel dimensions");
  const reduces = op === "Sum" || op === "Mean" || op === "Max";
  const out = new Array(reduces ? a.length / width : a.length);
  if (pair && op !== "SoftmaxGrad" && a.length === b.length) {
    for (let i = 0; i < a.length; i++) {
      const x = a[i], y = b[i];
      out[i] = op === "Add" ? x + y : op === "Sub" ? x - y : op === "Mul" ? x * y : x / y;
    }
    return out;
  }
  if (!TENSOR_ROWS.has(op)) {
    for (let i = 0; i < a.length; i++) {
      const x = a[i];
      switch (op) {
        case "Mul": out[i] = x * b[Math.floor(i / width)]; break;
        case "Relu": out[i] = x <= 0 ? 0 : x; break;
        case "Tanh": out[i] = fmTanh(x); break;
        case "Exp": out[i] = fmExp(x); break;
        case "Sqrt": out[i] = Math.sqrt(x); break;
        case "ReluSlope": out[i] = x > 0 ? 1 : 0; break;
        case "TanhSlope": {
          const t = fmExp(-2 * Math.abs(x));
          out[i] = 4 * t / ((1 + t) * (1 + t));
          break;
        }
        case "SqrtSlope": out[i] = 0.5 / x; break;
        default: throw new Error("invalid tensor kernel");
      }
    }
    return out;
  }
  for (let start = 0, row = 0; start < a.length; start += width, row++) {
    const end = start + width;
    if (op === "Sum" || op === "Mean") {
      let sum = -0;
      for (let i = start; i < end; i++) sum += a[i];
      out[row] = op === "Mean" ? sum / width : sum;
    } else if (op === "SoftmaxGrad") {
      let dot = -0;
      for (let i = start; i < end; i++) dot += a[i] * b[i];
      for (let i = start; i < end; i++) out[i] = a[i] * (b[i] - dot);
    } else {
      // f64::max(max, x): a NaN element is skipped, and an element equal
      // to the maximum (-0 after 0) replaces it.
      let max = -Infinity;
      for (let i = start; i < end; i++) if (!(max > a[i] || Number.isNaN(a[i]))) max = a[i];
      if (op === "Max") out[row] = max;
      else if (op === "MaxWeight") {
        let n = 0;
        for (let i = start; i < end; i++) if (a[i] === max) n++;
        for (let i = start; i < end; i++) out[i] = a[i] === max ? 1 / n : 0;
      } else {
        for (let i = start; i < end; i++) out[i] = fmExp(a[i] - max);
        let sum = -0;
        for (let i = start; i < end; i++) sum += out[i];
        for (let i = start; i < end; i++) out[i] /= sum;
      }
    }
  }
  return out;
}
// The kernel methods of science.rs: a whole reduction is an F64, a row
// reduction a tensor of the leading dimension.
const TENSOR_KERNELS = { relu: "Relu", tanh: "Tanh", exp: "Exp", sqrt: "Sqrt", softmax: "Softmax",
  sum: "Sum", row_sum: "Sum", mean: "Mean", row_mean: "Mean", max: "Max", row_max: "Max" };
function tensorKernelMethod({dtype, shape, data}, op) {
  const kernel = TENSOR_KERNELS[op], rows = op === "softmax" || op.startsWith("row_");
  const values = tensorKernel(kernel, data, [], rows ? shape.at(-1) : data.length);
  if (TENSOR_ROWS.has(kernel) && kernel !== "Softmax")
    return rows ? tensor(dtype, [shape[0]], values) : values[0];
  return tensor(dtype, shape, values);
}
function tensorMap(ctx, {dtype, shape, data}, f, span) {
  return tensor(dtype, shape, data.map(x => invoke(ctx, f, span, x)));
}
// A plain array of a Float64Array's elements, without Array.from's
// iterator.
function floatArray(xs) {
  const out = new Array(xs.length);
  for (let i = 0; i < xs.length; i++) out[i] = xs[i];
  return out;
}
// science.rs `matmul`: each element sums its products in order of k,
// starting from +0, so a register accumulator rounds the same way. The
// operands are Float64Arrays, which keeps the loop monomorphic.
// Each element is the sum of its products in order of t from +0, so the loop
// can walk rows of `b`, 64 at a time, without changing a rounding (ADR 0473).
function matrixProduct(a, b, m, k, n) {
  const out = new Float64Array(m * n);
  for (let first = 0; first < k; first += 64) {
    const last = Math.min(first + 64, k);
    for (let i = 0; i < m; i++) {
      const base = i * n;
      for (let t = first; t < last; t++) {
        const x = a[i * k + t], from = t * n;
        for (let j = 0; j < n; j++) out[base + j] += x * b[from + j];
      }
    }
  }
  return out;
}

function scientificMethod(v, op, [a], span) {
  if (v?.complex) {
    if (op === "is_finite") return Number.isFinite(v.re) && Number.isFinite(v.im);
    if (op === "arg") return fmAtan2(v.im, v.re);
    if (op === "conj") return makeComplex(v.re, -v.im, v.unit);
    const part = op === "real" ? v.re : op === "imag" ? v.im : fmHypot(v.re, v.im);
    return v.unit !== undefined ? { unit: v.unit, value: part } : part;
  }
  if (op === "value") return v.value;
  if (op === "abs") return { unit: v.unit, value: Math.abs(v.value) };
  const {dtype, shape, data} = v;
  if (op === "is_finite") return data ? data.every(Number.isFinite) : Number.isFinite(v.value);
  const [m, k] = shape;
  switch (op) {
    case "shape": return array(shape.map(BigInt), span);
    case "linear_data": case "data": return array(data, span);
    case "with_data":
      if (a.length !== data.length) fail(span,"SHK-R008","tensor element count mismatch");
      return tensor(dtype, shape, a);
    case "stop_gradient": return v;
    case "sum": case "mean": {
      let sum = -0;
      for (let i = 0; i < data.length; i++) sum += data[i];
      return op === "sum" ? sum : sum / data.length;
    }
    case "relu": return tensor(dtype, shape, data.map(x => x <= 0 ? 0 : x));
    case "tanh": return tensor(dtype, shape, data.map(fmTanh));
    case "exp": case "sqrt": case "softmax": case "max": case "row_sum": case "row_mean": case "row_max":
      return tensorKernelMethod(v, op);
    case "add_bias": return tensor(dtype, shape, data.map((x, i) => x + a.data[i % k]));
    case "to_csv": {
      const rows = [];
      for (let i = 0; i < data.length; i += k)
        rows.push(Array.from(data.subarray(i, i + k), numberText).join(","));
      return rows.join("\n");
    }
    case "transpose":
      return tensor(dtype, [k, m], data.map((_, i) => data[(i % m) * k + Math.floor(i / m)]));
    case "matmul": {
      const n = a.shape[1];
      if (m * n > 1048576) fail(span, "SHK-T009", "expected 1–8 positive dimensions and at most 1048576 elements");
      return tensor(dtype, [m, n], matrixProduct(data, a.data, m, k, n));
    }
    case "solve": case "least_squares": return solve(v, a, span);
    default: throw new Error("invalid scientific method");
  }
}

// Column-pivoted Householder QR with the same rank test and order of
// operations as the interpreter. Work on copies of the two inputs.
function solve({dtype, shape: [m, n], data}, rhs, span) {
  const nonfinite = () => variant("Err", ["non-finite linear system or solution"], span);
  if (!data.every(Number.isFinite) || !rhs.data.every(Number.isFinite)) return nonfinite();
  const columns = xs => Array.from({length: xs.length / m}, (_, j) =>
    Array.from({length: m}, (_, i) => xs[i * (xs.length / m) + j]));
  // An exact factor that moves a column away from the exponent limits.
  const guard = (col, high) => {
    const peak = col.reduce((x, y) => Math.max(x, Math.abs(y)), 0);
    return peak < 2 ** -768 ? 2 ** 512 : peak > 2 ** 768 ? high : 1;
  };
  const norm = (col, k) => {
    let peak = 0, sum = 0;
    for (let i = k; i < m; i++) peak = Math.max(peak, Math.abs(col[i]));
    if (peak === 0) return 0;
    for (let i = k; i < m; i++) sum += (col[i] / peak) ** 2;
    return peak * Math.sqrt(sum);
  };
  const reflect = (x, k, c, y) => {
    let dot = -0;
    for (let i = k + 1; i < m; i++) dot += x[i] * y[i];
    const next = -c * y[k] - (1 + c) * dot;
    for (let i = k + 1; i < m; i++) y[i] = (y[i] - x[i] * y[k]) + x[i] * next;
    y[k] = next;
  };
  const a = columns(data), b = columns(rhs.data);
  // Pivot on the independent fraction of each column (ADR 0486).
  const scales = a.map(col => guard(col, 2 ** -512));
  a.forEach((col, j) => col.forEach((x, i) => { col[i] = x * scales[j]; }));
  const full = a.map(col => norm(col, 0)), order = a.map((_, i) => i), coefficients = [];
  const tol = {F16: 2 ** -10, BF16: 2 ** -7, F32: 2 ** -23, F64: Number.EPSILON}[dtype] * m;
  for (let k = 0; k < n; k++) {
    let best = k, size = 0, share = 0;
    for (let j = k; j < n; j++) {
      // A zero column gives NaN, which is never larger.
      const length = norm(a[j], k), part = length / full[order[j]];
      if (part > share) { best = j; size = length; share = part; }
    }
    if (share <= tol) return variant("Err", ["rank-deficient linear system"], span);
    [a[k], a[best]] = [a[best], a[k]];
    [order[k], order[best]] = [order[best], order[k]];
    const x = a[k], sign = x[k] < 0 || Object.is(x[k], -0) ? -1 : 1;
    const c = Math.abs(x[k]) / size;
    x[k] = -sign * size;
    for (let i = k + 1; i < m; i++) x[i] = (x[i] / size) * sign / (1 + c);
    for (let j = k + 1; j < n; j++) reflect(x, k, c, a[j]);
    coefficients.push(c);
  }
  const out = Array(n * b.length);
  for (let j = 0; j < b.length; j++) {
    // Scale down only after an overflow. It can erase a tiny entry.
    for (let shift = guard(b[j], 1); ; shift = 2 ** -128) {
      const y = b[j].map(v => v * shift);
      coefficients.forEach((c, k) => reflect(a[k], k, c, y));
      let finite = true;
      for (let i = n - 1; i >= 0; i--) {
        for (let t = i + 1; t < n; t++) y[i] -= a[t][i] * y[t];
        y[i] /= a[i][i];
        const value = y[i] * (scales[order[i]] / shift);
        finite = finite && Number.isFinite(rounded(dtype, value));
        out[order[i] * b.length + j] = value;
      }
      if (finite) break;
      if (shift !== 1) return nonfinite();
    }
  }
  return variant("Ok", [tensor(dtype, [n, ...rhs.shape.slice(1)], out)], span);
}

// Radix-2 Cooley-Tukey and Bluestein FFT matching science.rs.
function fftRadix2(re, im, inverse) {
  const n = re.length;
  if (n <= 1) return;
  let bits = 0;
  for (let m = n; m > 1; m >>= 1) bits++;
  for (let i = 0; i < n; i++) {
    let j = 0, x = i;
    for (let b = 0; b < bits; b++) { j = (j << 1) | (x & 1); x >>= 1; }
    if (i < j) {
      let t = re[i]; re[i] = re[j]; re[j] = t;
      t = im[i]; im[i] = im[j]; im[j] = t;
    }
  }
  const sign = inverse ? 1 : -1;
  const scale = inverse ? 0.5 : 1;
  const halfN = n >> 1;
  const twRe = new Float64Array(halfN), twIm = new Float64Array(halfN);
  const tau = 2 * Math.PI;
  for (let j = 0; j < halfN; j++) {
    if (j === 0) { twRe[j] = 1; twIm[j] = 0; }
    else if (4 * j === n) { twRe[j] = 0; twIm[j] = sign; }
    else {
      const angle = sign * tau * j / n;
      twRe[j] = fmCos(angle);
      twIm[j] = fmSin(angle);
    }
  }
  for (let width = 2; width <= n; width <<= 1) {
    const half = width >> 1, stride = n / width;
    for (let base = 0; base < n; base += width) {
      for (let j = 0; j < half; j++) {
        const cos = twRe[j * stride], sin = twIm[j * stride];
        const lo = base + j, hi = lo + half;
        const a = re[lo] * scale, b = im[lo] * scale;
        const c = re[hi] * scale, d = im[hi] * scale;
        const wr = cos * c - sin * d, wi = sin * c + cos * d;
        re[lo] = a + wr; im[lo] = b + wi;
        re[hi] = a - wr; im[hi] = b - wi;
      }
    }
  }
}

function fftBluestein(re, im, inverse) {
  const n = re.length;
  let size = 1;
  while (size < 2 * n - 1) size <<= 1;
  let scale = 0;
  for (let k = 0; k < n; k++) scale = Math.max(scale, Math.abs(re[k]), Math.abs(im[k]));
  if (scale === 0) return;
  const sigRe = new Float64Array(size), sigIm = new Float64Array(size);
  const kerRe = new Float64Array(size), kerIm = new Float64Array(size);
  const sign = inverse ? 1 : -1;
  for (let k = 0; k < n; k++) {
    const phase = (k * k) % (2 * n);
    const angle = sign * Math.PI * phase / n;
    const c = fmCos(angle), s = fmSin(angle);
    const a = re[k] / scale, b = im[k] / scale;
    re[k] = c; im[k] = s;
    sigRe[k] = a * c - b * s;
    sigIm[k] = a * s + b * c;
    kerRe[k] = c; kerIm[k] = -s;
    if (k > 0) { kerRe[size - k] = c; kerIm[size - k] = -s; }
  }
  fftRadix2(sigRe, sigIm, false);
  fftRadix2(kerRe, kerIm, false);
  for (let i = 0; i < size; i++) {
    const a = sigRe[i], b = sigIm[i], c = kerRe[i], d = kerIm[i];
    sigRe[i] = a * c - b * d;
    sigIm[i] = a * d + b * c;
  }
  fftRadix2(sigRe, sigIm, true);
  const divisor = inverse ? n : 1;
  for (let k = 0; k < n; k++) {
    const a = re[k], b = im[k], c = sigRe[k], d = sigIm[k];
    re[k] = (a * c - b * d) / divisor * scale;
    im[k] = (a * d + b * c) / divisor * scale;
  }
}

// The FFT and window kernels operate on numbers and complex pairs. Core
// stores the dimension in the record name, including on both components.
function coreSpectrum(xs, op, kind, dtype, span) {
  const first = xs[0];
  const pair = first?.name === "@ComplexQuantity";
  const name = pair ? first.fields[0].name : first?.name;
  const dimensional = name?.startsWith("@quantity:");
  const input = dimensional ? xs.map(x => pair
    ? makeComplex(x.fields[0].fields.value, x.fields[1].fields.value)
    : x.fields.value) : xs;
  const result = op === "window" ? windowOp(input, kind, dtype, span) : fourierOp(input, op, span);
  if (!dimensional || result.tag !== "Ok") return result;
  const quantity = value => record(name, {value}, span);
  const output = result.fields[0].map(x => x?.complex
    ? record("@ComplexQuantity", {0:quantity(x.re), 1:quantity(x.im)}, span)
    : quantity(x));
  return variant("Ok", [array(output, span)], span);
}

function fourierOp(xs, op, span) {
  const bad = msg => variant("Err", [msg], span);
  const n = xs.length;
  if (n < 1 || n > 65536) return bad("FFT length must be from 1 to 65536");
  const inverse = op === "ifft";
  const { lanes, width } = xs[numericLanes] ?? {};
  const first = lanes ? undefined : xs[0];
  const unit = first?.complex ? first.unit : (first?.unit !== undefined ? first.unit : undefined);
  const re = new Float64Array(n), im = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    if (lanes) {
      re[i] = width === 1 ? lanes[i] : lanes[2 * i];
      im[i] = width === 1 ? 0 : lanes[2 * i + 1];
      if (!Number.isFinite(re[i]) || !Number.isFinite(im[i])) return bad("non-finite FFT input");
      continue;
    }
    const v = xs[i];
    const r = v?.complex ? v.re : (v?.unit !== undefined ? v.value : v);
    const m = v?.complex ? v.im : 0;
    if (!Number.isFinite(r) || !Number.isFinite(m)) return bad("non-finite FFT input");
    re[i] = r; im[i] = m;
  }
  if ((n & (n - 1)) === 0) fftRadix2(re, im, inverse);
  else fftBluestein(re, im, inverse);
  for (let i = 0; i < n; i++) {
    if (!Number.isFinite(re[i]) || !Number.isFinite(im[i])) return bad("non-finite FFT result");
  }
  const len = op === "rfft" ? (n >> 1) + 1 : n;
  if (op === "rfft") {
    im[0] = 0;
    if ((n & 1) === 0) im[n >> 1] = 0;
  }
  if (unit === undefined) {
    const packed = new Float64Array(len * 2);
    for (let i = 0; i < len; ++i) { packed[2 * i] = re[i]; packed[2 * i + 1] = im[i]; }
    return variant("Ok", [laneArray(packed, 2, len)], span);
  }
  const out = new Array(len);
  for (let i = 0; i < len; i++) out[i] = makeComplex(re[i], im[i], unit);
  return variant("Ok", [array(out, span)], span);
}

function windowOp(xs, kind, dtype, span) {
  const bad = msg => variant("Err", [msg], span);
  const n = xs.length;
  if (n < 1 || n > 65536) return bad("window length must be from 1 to 65536");
  let a, b, c;
  switch (kind) {
    case "rectangular": a = 1; b = 0; c = 0; break;
    case "hann": a = 0.5; b = 0.5; c = 0; break;
    case "hamming": a = 0.54; b = 0.46; c = 0; break;
    case "blackman": a = 0.42; b = 0.50; c = 0.08; break;
    default: return bad("unknown window: expected rectangular, hann, hamming or blackman");
  }
  const tau = 2 * Math.PI;
  const out = new Array(n);
  for (let k = 0; k < n; k++) {
    let weight = 1;
    if (n > 1) {
      const phase = tau * k / n;
      weight = a - b * fmCos(phase) + c * fmCos(2 * phase);
      if (weight < 0) weight = 0;
      else if (weight > 1) weight = 1;
    }
    const x = xs[k];
    if (x?.complex) {
      if (!Number.isFinite(x.re) || !Number.isFinite(x.im)) return bad("non-finite window input");
      out[k] = makeComplex(x.re * weight, x.im * weight, x.unit);
    } else if (x?.unit !== undefined) {
      if (!Number.isFinite(x.value)) return bad("non-finite window input");
      out[k] = { unit: x.unit, value: x.value * weight };
    } else if (x?.dtype) {
      if (!x.data.every(Number.isFinite)) return bad("non-finite window input");
      out[k] = tensor(x.dtype, x.shape, x.data.map(v => v * weight));
    } else {
      if (!Number.isFinite(x)) return bad("non-finite window input");
      out[k] = dtype ? rounded(dtype, x * weight) : x * weight;
    }
  }
  return variant("Ok", [array(out, span)], span);
}

export { rounded, solve, tensor };
import { floatBits, variant } from "../wasmgc/values.mjs";
