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

// Dtype::shortest: the shortest decimal that rounds back to x at the
// width, using round-half-to-even (`scientificText`) to match Rust's
// `Dtype::shortest` (#419).
function dtypeShortest(dtype, x) {
  if (dtype === "F64" || !Number.isFinite(x) || x === 0) return x;
  for (let n = 0; n < 17; n++) {
    const y = Number(scientificText(x, n, "e"));
    if (rounded(dtype, y) === x) return y;
  }
  return x;
}

// A value whose narrow floats are in shortest form, so that display shows
// them as their own width does (lower.rs narrow_shape describes where).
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
  return { dtype, shape, data: dtype === "F64" ? values : values.map(x => rounded(dtype, x)) };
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

function displayTensor({dtype, shape, data}) {
  // Tensor display uses Rust's Debug form of individual F64 elements.
  const debug = x => {
    const size = Math.abs(x);
    if (Number.isFinite(x) && size && (size < 1e-4 || size >= 1e16))
      return x.toExponential().replace("e+", "e");
    return numberText(x) + (Number.isInteger(x) ? ".0" : "");
  };
  return "Tensor[" + [dtype, ...shape].join(", ") + "] [" + data.map(x => debug(dtypeShortest(dtype, x))).join(", ") + "]";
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
function scientificBinary(a, op, b, unit) {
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
function matrixProduct(a, b, m, k, n) {
  const out = new Float64Array(m * n);
  for (let i = 0; i < m; i++) {
    const row = i * k, base = i * n;
    for (let j = 0; j < n; j++) {
      let sum = 0;
      for (let t = 0; t < k; t++) sum += a[row + t] * b[t * n + j];
      out[base + j] = sum;
    }
  }
  return out;
}

function scientificMethod(v, op, [a], span) {
  if (op === "value") return v.value;
  if (op === "abs") return { unit: v.unit, value: Math.abs(v.value) };
  const {dtype, shape, data} = v;
  if (op === "is_finite") return data ? data.every(Number.isFinite) : Number.isFinite(v.value);
  const [m, k] = shape;
  switch (op) {
    case "shape": return array(shape.map(BigInt), span);
    case "data": return array(data.slice(), span);
    case "stop_gradient": return v;
    case "sum": case "mean": {
      const sum = data.reduce((x, y) => x + y, -0);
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
        rows.push(data.slice(i, i + k).map(numberText).join(","));
      return rows.join("\n");
    }
    case "transpose":
      return tensor(dtype, [k, m], data.map((_, i) => data[(i % m) * k + Math.floor(i / m)]));
    case "matmul": {
      const n = a.shape[1];
      if (m * n > 1048576) fail(span, "SHK-T009", "expected 1–8 positive dimensions and at most 1048576 elements");
      return tensor(dtype, [m, n], floatArray(matrixProduct(new Float64Array(data), new Float64Array(a.data), m, k, n)));
    }
    case "solve": case "least_squares": return solve(v, a, span);
    default: throw new Error("invalid scientific method");
  }
}

// Column-pivoted Householder QR with the same rank test and order of
// operations as the interpreter. Work on copies of the two inputs.
function solve({dtype, shape: [m, n], data}, rhs, span) {
  const nonfinite = () => variant("Err", ["non-finite linear system or solution"], span);
  const deficient = () => variant("Err", ["rank-deficient linear system"], span);
  if (!data.every(Number.isFinite) || !rhs.data.every(Number.isFinite)) return nonfinite();
  const max = data.reduce((x, y) => Math.max(x, Math.abs(y)), 0);
  if (max === 0) return deficient();
  const scale = max < 2 ** -768 ? 2 ** 256 : max > 2 ** 768 ? 2 ** -256 : 1;
  const columns = xs => Array.from({length: xs.length / m}, (_, j) =>
    Array.from({length: m}, (_, i) => xs[i * (xs.length / m) + j] * scale));
  const a = columns(data), b = columns(rhs.data);
  if (!b.every(col => col.every(Number.isFinite))) return nonfinite();
  const order = a.map((_, i) => i);
  const epsilon = {F16: 2 ** -10, BF16: 2 ** -7, F32: 2 ** -23, F64: Number.EPSILON}[dtype];
  let largest;
  for (let k = 0; k < n; k++) {
    let best = k, size = 0;
    for (let j = k; j < n; j++) {
      const col = a[j];
      let peak = 0, sum = 0;
      for (let i = k; i < m; i++) peak = Math.max(peak, Math.abs(col[i]));
      if (peak === 0) continue;
      for (let i = k; i < m; i++) sum += (col[i] / peak) ** 2;
      const length = peak * Math.sqrt(sum);
      if (!Number.isFinite(length)) return nonfinite();
      if (length > size) { size = length; best = j; }
    }
    if (k === 0) largest = size;
    if (!size || size / largest <= epsilon * m) return deficient();
    [a[k], a[best]] = [a[best], a[k]];
    [order[k], order[best]] = [order[best], order[k]];
    const x = a[k], sign = x[k] < 0 || Object.is(x[k], -0) ? -1 : 1;
    const c = Math.abs(x[k]) / size;
    x[k] = -sign * size;
    for (let i = k + 1; i < m; i++) x[i] = (x[i] / size) * sign / (1 + c);
    const reflect = y => {
      let dot = -0;
      for (let i = k + 1; i < m; i++) dot += x[i] * y[i];
      const next = -c * y[k] - (1 + c) * dot;
      for (let i = k + 1; i < m; i++) y[i] = (y[i] - x[i] * y[k]) + x[i] * next;
      y[k] = next;
    };
    for (let j = k + 1; j < n; j++) reflect(a[j]);
    b.forEach(reflect);
  }
  const out = Array(n * b.length);
  for (let j = 0; j < b.length; j++) {
    for (let i = n - 1; i >= 0; i--) {
      let y = b[j][i];
      for (let t = i + 1; t < n; t++) y -= a[t][i] * out[order[t] * b.length + j];
      const value = y / a[i][i];
      if (!Number.isFinite(rounded(dtype, value))) return nonfinite();
      out[order[i] * b.length + j] = value;
    }
  }
  return variant("Ok", [tensor(dtype, [n, ...rhs.shape.slice(1)], out)], span);
}
