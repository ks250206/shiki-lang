// Reverse-mode differentiation of pure callbacks (ADR 0024, 0025, 0165,
// 0184): a port of the interpreter's autodiff.rs with the same tape, limits,
// error texts and order of floating-point operations, so that gradients
// match it bit for bit. Leaves occupy 0..inputs, followed by operations in
// evaluation order. A tracked F64 is an AdTracked; a tracked tensor carries
// the tape index of each element in `nodes` (AD_CONSTANT for a constant).
// Only programs that differentiate load this file, and their F64 operators
// go through the runtime (lower.rs `autodiff`). It replaces the runtime
// functions that meet F64 values with versions that follow tracked ones;
// while no derivative is recorded they defer to the originals unchanged.
const AD_CONSTANT = -1;
const AD_MAX_INPUTS = 65536;
const AD_MAX_OPS = 262144;
const AD_MAX_SAVED = 1048576;
const AD_NONFINITE = "non-finite value or derivative";
const AD_NESTED = "differentiation is limited to second order";
const AD_LIMIT = "gradient tape limit exceeded";
const AD_SINGULAR = "undefined or non-finite local derivative";
const AD_UNSUPPORTED = "unsupported operation on a differentiated F64; use stop_gradient() to detach";
// The tape being recorded, or null. Tracked values exist only meanwhile.
let adTape = null;
// Set only inside an isolated ADR 0340 worker. The tape and reachability
// rules remain common to CPU and device execution.
let adDevice = null;
function adCompute(dtype, op, a, b, width) {
  return adDevice ? adDevice.compute(dtype, op, a, b, width) : tensorKernel(op, a, b, width);
}

class AdTracked {
  constructor(x, node) { this.x = x; this.node = node; }
  // A runtime path that reads the number without following it detaches
  // it, and the derivative reports that, as unsupported() does.
  [Symbol.toPrimitive](hint) {
    if (adTape !== null) adUnsupported();
    return hint === "string" ? numberText(this.x) : this.x;
  }
}
// A failed derivative inside the tape code: its message becomes the Err.
class AdFailure { constructor(message) { this.message = message; } }
function adFail(message) { throw new AdFailure(message); }
function adCatch(e) { if (e instanceof AdFailure) return e.message; throw e; }

function adReject(message) { adTape.error ??= message; }
function adUnsupported() { adReject(AD_UNSUPPORTED); }
function adFloat(v) { return v instanceof AdTracked ? v.x : v; }
function adNode(v) { return v instanceof AdTracked ? v.node : AD_CONSTANT; }
function adRange(start, end) {
  const out = new Array(end - start);
  for (let i = 0; i < out.length; i++) out[i] = start + i;
  return out;
}
function adFilled(n, x) { return new Float64Array(n).fill(x); }
function adAppend(target, items) { for (const x of items) target.push(x); }
// Rust's f64::max: a NaN operand yields the other one.
function adMax(a, b) { return Number.isNaN(a) ? b : Number.isNaN(b) ? a : a > b ? a : b; }

// Forward-over-reverse, allocated only for a Hessian-vector product.
// Tangents are indexed by value, directional partials by operation.
class AdDirection {
  constructor(tangent) { this.tangent = tangent; this.partials = []; }
  get(i) { return i === AD_CONSTANT ? 0 : this.tangent[i]; }
  tensor(a) {
    const n = a.data.length, out = new Float64Array(n);
    if (!a.nodes) return out;
    for (let i = 0; i < n; i++) out[i] = this.get(a.nodes[i]);
    return out;
  }
}

class AdScalar {
  constructor(a, pa, b, pb) { this.a = a; this.pa = pa; this.b = b; this.pb = pb; }
}
const AD_FLAT = () => [0, 0];

class AdTape {
  constructor(direction, inputs, curves) {
    this.direction = direction;
    this.curves = curves;
    this.inputs = inputs;
    this.ops = [];
    this.outputs = 0;
    this.saved = 0;
    this.error = null;
  }

  // Replay only saved numerical operations, never the guest callback.
  replay(tangent) {
    const d = new AdDirection(tangent);
    let curve = 0;
    for (const op of this.ops) {
      let s0 = 0, s1 = 0;
      if (op instanceof AdScalar) {
        const da = d.get(op.a), db = d.get(op.b);
        d.tangent.push(da * op.pa + db * op.pb);
        const [left, right] = this.curves[curve++];
        // An inactive direction contributes exactly zero, even when a
        // disconnected second derivative is singular.
        if (da !== 0) s0 += da * left[0];
        if (db !== 0) s0 += db * right[0];
        if (da !== 0) s1 += da * left[1];
        if (db !== 0) s1 += db * right[1];
      } else if (op instanceof AdNested) adFail(AD_NESTED);
      else adAppend(d.tangent, op.tangent(d));
      d.partials.push([s0, s1]);
    }
    return d;
  }

  saveNested(child) {
    const count = child.count();
    if (count === 0) return;
    // Include the mirrored input prefix and every retained child result
    // so repeated inner gradients cannot hide unbounded tapes.
    const saved = child.tape.saved + child.tape.inputs + child.tape.outputs;
    if (this.outputs + count > AD_MAX_OPS || this.saved + saved > AD_MAX_SAVED) adFail(AD_LIMIT);
    this.saved += saved;
    this.outputs += count;
    this.ops.push(child);
  }

  // The adjoints, whose entries below `inputs` are those of the inputs.
  backward(root, direction, valueSeed) {
    if (this.error !== null) adFail(this.error);
    if (root === AD_CONSTANT) return new AdAdjoints(this.inputs);
    let end = this.inputs + this.outputs;
    const adjoints = new AdAdjoints(end);
    adjoints.put(root, 1);
    let second = null;
    if (direction !== null) {
      second = new AdAdjoints(end);
      second.put(root, valueSeed);
    }
    for (let i = this.ops.length - 1; i >= 0; i--) {
      const op = this.ops[i], next = end;
      if (op instanceof AdNested) {
        end -= op.count();
        op.pullback(adjoints, end, adjoints, end);
        continue;
      }
      if (op instanceof AdLayer) {
        end -= op.output.length;
        if (second !== null) {
          op.backward(second, end);
          op.pullback(second, adjoints, end, direction, direction.tangent.slice(end, next));
        }
        op.backward(adjoints, end);
        continue;
      }
      if (op instanceof AdProduct) {
        end -= op.dims[0] * op.dims[2];
        if (second !== null) {
          // D(G Bᵀ) = (DG) Bᵀ + G (DB)ᵀ, similarly for Aᵀ G.
          op.backward(second, end);
          op.directionalPullback(second, adjoints, end, direction);
        }
        op.backward(adjoints, end);
        continue;
      }
      end -= 1;
      if (!adjoints.set[end]) continue;
      const dy = adjoints.value[end];
      for (let j = 0; j < 2; j++) {
        const index = j === 0 ? op.a : op.b, partial = j === 0 ? op.pa : op.pb;
        if (index === AD_CONSTANT) continue;
        if (!Number.isFinite(partial)) adFail(AD_SINGULAR);
        if (second !== null) {
          const delta = second.value[end] * partial + dy * direction.partials[i][j];
          adAccumulate(second, index, delta);
        }
        adAccumulate(adjoints, index, dy * partial);
      }
    }
    return second ?? adjoints;
  }
}

// Adjoints by tape index. An unset entry is unreachable, distinct from a
// reached zero, so a disconnected sqrt(0) cannot pollute a derivative. Its
// value stays +0, as reading it as zero gives.
class AdAdjoints {
  constructor(n) { this.value = new Float64Array(n); this.set = new Uint8Array(n); }
  put(i, x) { this.set[i] = 1; this.value[i] = x; }
  reached(start, count) {
    for (let i = start; i < start + count; i++) if (this.set[i]) return true;
    return false;
  }
  // The adjoints from `start`, unset ones as zero. Pullbacks write only
  // below `start`.
  seeds(start, count) { return this.value.subarray(start, start + count); }
}
function adAccumulate(adjoints, index, delta) {
  if (index === AD_CONSTANT) return;
  adjoints.set[index] = 1;
  const dx = adjoints.value[index] += delta;
  if (!Number.isFinite(dx)) adFail(AD_NONFINITE);
}

function adRecord(value, a, pa, b, pb, change) {
  const index = adRecordNode(value, a, pa, b, pb, change);
  return index === AD_CONSTANT ? value : new AdTracked(value, index);
}
// The tape index of a recorded scalar, or AD_CONSTANT once the tape failed.
function adRecordNode(value, a, pa, b, pb, change) {
  const tape = adTape;
  if (!Number.isFinite(value)) tape.error ??= AD_NONFINITE;
  if (tape.outputs >= AD_MAX_OPS) tape.error ??= AD_LIMIT;
  if (tape.error !== null) return AD_CONSTANT;
  const index = tape.inputs + tape.outputs;
  tape.outputs++;
  const d = tape.direction;
  if (d !== null) {
    const da = d.get(a), db = d.get(b);
    const dy = pa * da + pb * db;
    d.tangent.push(dy);
    d.partials.push(change(da, db, dy));
  }
  if (tape.curves !== null) tape.curves.push([change(1, 0, pa), change(0, 1, pb)]);
  tape.ops.push(new AdScalar(a, pa, b, pb));
  return index;
}

// The second-order change of a sum with zero Hessian, by which operands
// are tracked (adBinary's "+").
function adSumChange(ta, tb) {
  return (u, v) => {
    if (!ta) u = 0;
    if (!tb) v = 0;
    return [ta ? 0 * u + 0 * v : 0, tb ? 0 * u + 0 * v : 0];
  };
}
const AD_SUMS = [null, adSumChange(false, true), adSumChange(true, false), adSumChange(true, true)];

function adUnary(y, index, partial) {
  return adRecord(y, index, partial, AD_CONSTANT, 0, AD_FLAT);
}

const AD_FUNCTIONS = {
  sin: fmSin, cos: fmCos, abs: Math.abs, sqrt: Math.sqrt, exp: fmExp, ln: fmLog, tanh: fmTanh,
  tan: fmTan, asin: fmAsin, acos: fmAcos, atan: fmAtan, sinh: fmSinh, cosh: fmCosh, log2: fmLog2, log10: fmLog10,
};
// The F64 methods with their derivative (autodiff.rs `function`).
function adFunction(op, v) {
  const x = adFloat(v);
  if (op === "stop_gradient") return x;
  const y = AD_FUNCTIONS[op](x);
  if (!(v instanceof AdTracked)) return y;
  let partial;
  switch (op) {
    case "sin": partial = fmCos(x); break;
    case "cos": partial = -fmSin(x); break;
    case "abs": partial = x === 0 ? NaN : Number.isNaN(x) ? NaN : x > 0 ? 1 : -1; break;
    case "sqrt": partial = 0.5 / y; break;
    case "exp": partial = y; break;
    case "ln": partial = 1 / x; break;
    case "tanh": {
      // 1 - tanh(x)^2 rounds to zero prematurely for large |x|.
      const t = fmExp(-2 * Math.abs(x));
      partial = 4 * t / ((1 + t) * (1 + t));
      break;
    }
    case "tan": partial = 1 + y * y; break;
    case "asin": partial = 1 / Math.sqrt(1 - x * x); break;
    case "acos": partial = -1 / Math.sqrt(1 - x * x); break;
    case "atan": partial = 1 / (1 + x * x); break;
    case "sinh": partial = fmCosh(x); break;
    case "cosh": partial = fmSinh(x); break;
    case "log2": partial = 1 / (x * Math.LN2); break;
    case "log10": partial = 1 / (x * Math.LN10); break;
  }
  return adRecord(y, v.node, partial, AD_CONSTANT, 0, (dx, _, dy) => {
    // Directional derivative of `partial`, where dy = partial * dx.
    switch (op) {
      case "sin": case "cos": return [-y * dx, 0];
      case "abs": return [0, 0];
      case "sqrt": return [-partial * (dy / y), 0];
      case "exp": return [dy, 0];
      case "ln": return [-dy / x, 0];
      case "tanh": return [-2 * y * dy, 0];
      case "tan": return [2 * y * dy, 0];
      case "asin": case "acos": return [x * partial * partial * partial * dx, 0];
      case "atan": return [-2 * x * partial * partial * dx, 0];
      case "sinh": case "cosh": return [y * dx, 0];
      default: return [-partial * dx / x, 0];
    }
  });
}

// `x.powi(n)` with an integer exponent that is never differentiated.
function adPowi(v, n) {
  const x = adFloat(v);
  const y = scalarPower(x, n);
  if (!(v instanceof AdTracked) || n === 0n) return y;
  const k = Number(n);
  // For negative n, n - 1 and n - 2 need not fit in i64. For positive
  // powers evaluate the lowered exponents directly, including at x = 0.
  let partial, curvature;
  if (n < 0n) {
    partial = k * y / x;
    curvature = (k - 1) * partial / x;
  } else if (n === 1n) {
    partial = 1;
    curvature = 0;
  } else {
    partial = k * scalarPower(x, n - 1n);
    curvature = k * (k - 1) * scalarPower(x, n - 2n);
  }
  return adRecord(y, v.node, partial, AD_CONSTANT, 0, dx => [curvature * dx, 0]);
}

// Arithmetic and the binary F64 methods (autodiff.rs `binary`).
function adBinary(op, lhs, rhs) {
  const a = adFloat(lhs), b = adFloat(rhs);
  let y;
  switch (op) {
    case "+": y = a + b; break;
    case "-": y = a - b; break;
    case "*": y = a * b; break;
    case "/": y = a / b; break;
    case "%": y = a % b; break;
    case "**": case "pow": y = fmPow(a, b); break;
    case "atan2": y = fmAtan2(a, b); break;
    case "hypot": y = fmHypot(a, b); break;
    default: throw new Error("invalid operation");
  }
  const ta = lhs instanceof AdTracked, tb = rhs instanceof AdTracked;
  if (!ta && !tb) return y;
  const ia = ta ? lhs.node : AD_CONSTANT, ib = tb ? rhs.node : AD_CONSTANT;
  if (op === "/") {
    // Differentiate the quotient directionally. Squaring the denominator
    // can underflow even when both the slope and curvature are finite.
    const db = -y / b;
    return adRecord(y, ia, ta ? 1 / b : 0, ib, tb ? db : 0, (_, v, dy) => [
      ta && tb ? -(v / b) / b : 0,
      tb ? -(dy + db * v) / b : 0,
    ]);
  }
  // First partials, then the symmetric Hessian [[aa, ab], [ab, bb]].
  // Terms for an untracked operand stay zero, so a constant base or
  // exponent outside the real domain does not poison the tape.
  let da, db, aa, ab, bb;
  switch (op) {
    case "+": [da, db, aa, ab, bb] = [1, 1, 0, 0, 0]; break;
    case "-": [da, db, aa, ab, bb] = [1, -1, 0, 0, 0]; break;
    case "*": [da, db, aa, ab, bb] = [b, a, 0, 1, 0]; break;
    case "**": case "pow": {
      // Do not evaluate 0 * 0^(-1) for constant powers at the origin.
      if (!tb && b === 0) return y;
      if (!tb && b === 1) return lhs;
      const lna = tb ? fmLog(a) : 0;
      const pa = ta ? b * fmPow(a, b - 1) : 0;
      aa = ta ? b * (b - 1) * fmPow(a, b - 2) : 0;
      ab = ta && tb ? fmPow(a, b - 1) * (1 + b * lna) : 0;
      [da, db, bb] = [pa, y * lna, y * lna * lna];
      break;
    }
    case "atan2": {
      const scale = adMax(Math.abs(a), Math.abs(b));
      const x = a / scale, z = b / scale;
      const r = x * x + z * z;
      da = z / r / scale;
      db = -x / r / scale;
      [aa, ab, bb] = [2 * da * db, (x * x - z * z) / (r * r) / scale / scale, -2 * da * db];
      break;
    }
    case "hypot": {
      da = a / y;
      db = b / y;
      [aa, ab, bb] = [db * db / y, -da * db / y, da * da / y];
      break;
    }
    default:
      adUnsupported();
      return y;
  }
  if (!ta) da = 0;
  if (!tb) db = 0;
  if (!(ta && tb)) ab = 0;
  return adRecord(y, ia, da, ib, db, (u, v) => {
    if (!ta) u = 0;
    if (!tb) v = 0;
    return [ta ? aa * u + ab * v : 0, tb ? ab * u + bb * v : 0];
  });
}

// A tensor of the given values, rounded to its dtype, tracked by `nodes`
// (science.rs `tracked`).
function adTensor(dtype, shape, values, nodes) {
  const t = { dtype, shape, data: dtype === "F64" ? values : values.map(x => adPlain.rounded(dtype, x)) };
  if (nodes) {
    t.nodes = nodes;
    if (!t.data.every(Number.isFinite)) adReject(AD_NONFINITE);
  }
  return t;
}
function adElement(t, i) {
  const node = t.nodes ? t.nodes[i] : AD_CONSTANT;
  return node === AD_CONSTANT ? t.data[i] : new AdTracked(t.data[i], node);
}
// A tensor of F64 elements, tracked or not (science.rs `elements`).
function adElements(dtype, shape, items) {
  const values = new Array(items.length), ids = new Array(items.length);
  let active = false;
  for (let i = 0; i < items.length; i++) {
    values[i] = adFloat(items[i]);
    ids[i] = adNode(items[i]);
    if (ids[i] !== AD_CONSTANT) active = true;
  }
  return adTensor(dtype, shape, values, active ? ids : null);
}
function adScale(t, op, k) {
  const items = new Array(t.data.length);
  for (let i = 0; i < items.length; i++) items[i] = adBinary(op, adElement(t, i), k);
  return adElements(t.dtype, t.shape, items);
}

function adTranspose(a, m, n) {
  const out = a.slice();
  for (let i = 0; i < m; i++) for (let j = 0; j < n; j++) out[j * m + i] = a[i * n + j];
  return out;
}
function adMatmul(a, b, [m, k, n], dtype) {
  if (adDevice) return adDevice.matmul(dtype, a, b, [m, k, n]);
  return matrixProduct(adFloats(a), adFloats(b), m, k, n);
}
// One array kind keeps the product loops monomorphic.
function adFloats(xs) { return xs instanceof Float64Array ? xs : new Float64Array(xs); }

class AdLayer {
  constructor(op, a, b, output, width) {
    this.op = op; this.a = a; this.b = b; this.output = output; this.width = width;
  }
  run(op, x, y) { return adCompute(this.a.dtype, op, x, y, this.width); }
  reduction() { return this.op === "Sum" || this.op === "Mean" || this.op === "Max"; }

  // One diagonal per operand. Reductions combine rows after their
  // diagonal; the transpose broadcasts the incoming row adjoint.
  slope(right) {
    const a = this.a.data, fill = x => adFilled(a.length, x);
    switch (this.op) {
      case "Add": case "Sum": return fill(1);
      case "Mean": return fill(1 / this.width);
      case "Sub": return fill(right ? -1 : 1);
      case "Mul": return right ? a.slice() : this.b.data.slice();
      case "Div":
        return right ? this.run("Div", this.run("Mul", this.output, fill(-1)), this.b.data)
          : this.run("Div", fill(1), this.b.data);
      case "Relu": return this.run("ReluSlope", a, []);
      case "Tanh": return this.run("TanhSlope", a, []);
      case "Exp": return this.output.slice();
      case "Log": return this.run("Div", fill(1), a);
      case "Sqrt": return this.run("SqrtSlope", this.output, []);
      case "Max": return this.run("MaxWeight", a, []);
      default: throw new Error("non-diagonal layer");
    }
  }

  tangent(d) {
    if (this.op === "Softmax") return this.run("SoftmaxGrad", this.output, d.tensor(this.a));
    const term = (arg, right) => {
      if (!arg.nodes) return adFilled(arg.data.length, 0);
      const p = this.slope(right), dx = d.tensor(arg);
      for (let i = 0; i < arg.nodes.length; i++) {
        // A constant entry, e.g. sqrt(0) in a mixed tensor, has no
        // derivative edge. Keep infinity * 0 out of later sums.
        if (arg.nodes[i] === AD_CONSTANT) p[i] = 0;
        if ((this.op === "Relu" || this.op === "Max") && p[i] === 0) dx[i] = 0;
      }
      return this.run("Mul", p, dx);
    };
    let t = term(this.a, false);
    if (this.b) t = this.run("Add", t, term(this.b, true));
    return this.reduction() ? this.run("Sum", t, []) : t;
  }

  slopeChange(right, d, dy, slope) {
    const neg = v => this.run("Mul", v, adFilled(v.length, -1));
    switch (this.op) {
      case "Mul": return right ? d.tensor(this.a) : d.tensor(this.b);
      case "Div": {
        const v = this.run("Mul", slope, d.tensor(this.b));
        const num = right ? this.run("Add", dy, v) : v;
        return this.run("Div", neg(num), this.b.data);
      }
      case "Exp": return dy.slice();
      case "Log": return neg(this.run("Mul", slope, dy));
      case "Sqrt": return this.run("Mul", slope, neg(this.run("Div", dy, this.output)));
      case "Tanh": return this.run("Mul", this.run("Mul", this.output, dy), adFilled(dy.length, -2));
      default: return null;
    }
  }

  // d(P * (g - sum(P*g))) with g fixed. The separate pullback on
  // second-order adjoints accounts for the variation in g.
  softmaxChange(g, dp) {
    const p = this.output;
    const dot = v => this.run("Sum", this.run("Mul", v, g), []);
    const direct = this.run("Mul", dp, g);
    const left = this.run("Mul", dp, dot(p));
    const right = this.run("Mul", p, dot(dp));
    return this.run("Sub", this.run("Sub", direct, left), right);
  }

  // Adjoints flow from incoming[start..] to parents. With a direction, the
  // directional change of the local derivatives is pulled back instead.
  pullback(parents, incoming, start, d = null, dy = null) {
    const count = this.output.length;
    if (!incoming.reached(start, count)) return;
    const g = incoming.seeds(start, count);
    if (this.op === "Softmax") {
      const dx = d === null ? this.run("SoftmaxGrad", this.output, g) : this.softmaxChange(g, dy);
      const ids = this.a.nodes;
      for (let row = 0; row * this.width < count; row++) {
        const first = row * this.width;
        if (incoming.reached(start + first, this.width))
          for (let i = first; i < first + this.width; i++) adAccumulate(parents, ids[i], dx[i]);
      }
      return;
    }
    const stride = this.reduction() ? this.width : 1;
    for (const [right, operand] of [[false, this.a], [true, this.b]]) {
      const ids = operand?.nodes;
      if (!ids) continue;
      let p = this.slope(right);
      if (d !== null) {
        const dp = this.slopeChange(right, d, dy, p);
        if (dp === null) continue;
        p = dp;
      }
      const dx = this.run("Mul", p, g);
      for (let i = 0; i < ids.length; i++) {
        if (!incoming.set[start + Math.floor(i / stride)]
          || ((this.op === "Relu" || this.op === "Max") && p[i] === 0)) continue;
        if (ids[i] !== AD_CONSTANT && !Number.isFinite(p[i])) adFail(AD_SINGULAR);
        adAccumulate(parents, ids[i], dx[i]);
      }
    }
  }

  backward(adjoints, start) { this.pullback(adjoints, adjoints, start); }
}

class AdProduct {
  constructor(left, right, dims) { this.left = left; this.right = right; this.dims = dims; }

  tangent(d) {
    // D(AB) = (DA)B + A(DB), without materializing a Jacobian.
    const left = adMatmul(d.tensor(this.left), this.right.data, this.dims, this.left.dtype);
    const right = adMatmul(this.left.data, d.tensor(this.right), this.dims, this.left.dtype);
    return left.map((x, i) => x + right[i]);
  }

  backward(adjoints, start) {
    this.pullback(adjoints, adjoints, start, this.left.data, this.right.data);
  }

  directionalPullback(parents, incoming, start, d) {
    const [m, k, n] = this.dims;
    if (!incoming.reached(start, m * n)) return;
    // An unused row or column can contain a singular tangent such as
    // D sqrt(0). Zero it before the dense multiply to avoid 0 * infinity.
    // A reached zero still denotes a reachable path and is not masked.
    const a = d.tensor(this.left), b = d.tensor(this.right);
    for (let row = 0; row < m; row++)
      if (!incoming.reached(start + row * n, n)) a.fill(0, row * k, (row + 1) * k);
    for (let col = 0; col < n; col++) {
      let used = false;
      for (let i = col; i < m * n; i += n) if (incoming.set[start + i]) used = true;
      if (!used) for (let i = col; i < b.length; i += n) b[i] = 0;
    }
    this.pullback(parents, incoming, start, a, b);
  }

  pullback(parents, incoming, start, a, b) {
    const [m, k, n] = this.dims;
    if (!incoming.reached(start, m * n)) return;
    const g = incoming.seeds(start, m * n);
    // For C = A B, dA = dC Bᵀ, dB = Aᵀ dC. Skip unreachable rows and
    // columns so unrelated singular scalar derivatives stay disconnected.
    // Each entry sums the same products in the same order as the dense
    // product with a transposed operand, without the transpose.
    if (this.left.nodes) {
      const ids = this.left.nodes, right = adFloats(b);
      const dx = adDevice?.matmul(this.left.dtype, g, adTranspose(right, k, n), [m, n, k]);
      for (let row = 0; row < m; row++) {
        if (!incoming.reached(start + row * n, n)) continue;
        const base = row * n;
        for (let col = 0; col < k; col++) {
          let sum = 0;
          const at = col * n;
          if (dx) sum = dx[row * k + col];
          else for (let j = 0; j < n; j++) sum += g[base + j] * right[at + j];
          adAccumulate(parents, ids[row * k + col], sum);
        }
      }
    }
    if (this.right.nodes) {
      const ids = this.right.nodes, left = adFloats(a);
      const dx = adDevice?.matmul(this.left.dtype, adTranspose(left, m, k), g, [k, m, n]);
      for (let col = 0; col < n; col++) {
        let used = false;
        for (let i = col; i < m * n; i += n) if (incoming.set[start + i]) used = true;
        if (!used) continue;
        for (let row = 0; row < k; row++) {
          let sum = 0;
          if (dx) sum = dx[row * n + col];
          else for (let i = 0; i < m; i++) sum += left[i * k + row] * g[i * n + col];
          adAccumulate(parents, ids[row * n + col], sum);
        }
      }
    }
  }
}

// The child's prefix mirrors the parent tape indices. Captured values keep
// their old indices. Only fresh input leaves are differentiated by the inner
// grad, even when its argument and a captured value alias one another.
class AdNested {
  constructor(tape, base, root, value) { this.tape = tape; this.base = base; this.root = root; this.value = value; }
  count() { return this.base.length + (this.value ? 1 : 0); }

  // `parents` are the adjoints below `end`; the gradient (and value) of
  // the inner grad receive incoming[start..].
  pullback(parents, end, incoming, start) {
    if (!incoming.reached(start, this.count())) return;
    const n = this.base.length;
    const valueSeed = this.value ? incoming.value[start + n] : 0;
    // The incoming adjoints of the gradient are the direction in H v.
    // Captures have zero direction but can receive mixed partials.
    const tangent = new Array(this.tape.inputs).fill(0);
    for (let j = 0; end + j < tangent.length && j < n; j++) tangent[end + j] = incoming.value[start + j];
    const direction = this.tape.replay(tangent);
    const pull = this.tape.backward(this.root, direction, valueSeed);
    for (let i = 0; i < this.tape.inputs; i++) {
      if (pull.set[i]) adAccumulate(parents, i < end ? i : this.base[i - end], pull.value[i]);
    }
  }
}

// Reserve one index per output, but record a single matrix operation.
// The separate bound on saved operands covers tall, narrow products.
function adProduct(a, b, dims) {
  if (!a.nodes && !b.nodes) return null;
  const tape = adTape;
  if (tape.error !== null) return null;
  const count = dims[0] * dims[2], saved = a.data.length + b.data.length;
  if (tape.outputs + count > AD_MAX_OPS || tape.saved + saved > AD_MAX_SAVED) {
    tape.error ??= AD_LIMIT;
    return null;
  }
  const start = tape.inputs + tape.outputs;
  tape.outputs += count;
  tape.saved += saved;
  const product = new AdProduct(a, b, dims);
  if (tape.direction !== null) {
    adAppend(tape.direction.tangent, product.tangent(tape.direction));
    tape.direction.partials.push([0, 0]);
  }
  tape.ops.push(product);
  return adRange(start, start + count);
}

function adLayer(op, a, b, values, width) {
  if (!a.nodes && !b?.nodes) return null;
  if (!values.every(Number.isFinite)) adReject(AD_NONFINITE);
  const tape = adTape;
  const saved = a.data.length + (b ? b.data.length : 0) + values.length;
  if (tape.outputs + values.length > AD_MAX_OPS || tape.saved + saved > AD_MAX_SAVED) tape.error ??= AD_LIMIT;
  if (tape.error !== null) return null;
  const layer = new AdLayer(op, a, b, values, width);
  if (tape.direction !== null) {
    let t;
    try { t = layer.tangent(tape.direction); }
    catch (e) { tape.error ??= adCatch(e); return null; }
    adAppend(tape.direction.tangent, t);
    tape.direction.partials.push([0, 0]);
  }
  const start = tape.inputs + tape.outputs;
  tape.outputs += values.length;
  tape.saved += saved;
  tape.ops.push(layer);
  return adRange(start, start + values.length);
}

// science.rs `kernel` on a tensor that may be tracked.
function adKernel(t, op, rhs, rows) {
  const width = rows ? t.shape.at(-1) : t.data.length;
  const values = adCompute(t.dtype, op, t.data, rhs ? rhs.data : [], width);
  const nodes = adLayer(op, t, rhs, values, width);
  const reduction = op === "Sum" || op === "Mean" || op === "Max";
  if (reduction && !rows) return nodes ? new AdTracked(values[0], nodes[0]) : values[0];
  return adTensor(t.dtype, reduction ? [t.shape[0]] : t.shape, values, nodes);
}

// One differentiable part of a gradient input: an F64, an Array[F64] or a
// tensor, with its values and their tape nodes.
function adLeaf(v) {
  if (v?.dtype !== undefined)
    return { values: v.data, nodes: v.nodes ?? new Array(v.data.length).fill(AD_CONSTANT), array: false, tensor: v };
  if (Array.isArray(v)) return { values: v.map(adFloat), nodes: v.map(adNode), array: true, tensor: null };
  return { values: [adFloat(v)], nodes: [adNode(v)], array: false, tensor: null };
}
function adFieldNames(fields) { return Object.keys(fields).sort((a, b) => adPlain.compare(a, b)); }
// Visit the leaves of a gradient input in order: the fields of a struct by
// name, the items of a tuple by position.
function adLeaves(v, visit) {
  if (v?.tag === "@tuple") for (const item of v.fields) adLeaves(item, visit);
  else if (v?.name !== undefined && v.fields !== undefined)
    for (const key of adFieldNames(v.fields)) adLeaves(v.fields[key], visit);
  else visit(adLeaf(v));
}
// A value of the same shape as `v` with each leaf replaced, in the order
// of adLeaves.
function adRebuild(v, span, replace) {
  if (v?.tag === "@tuple") return variant("@tuple", v.fields.map(item => adRebuild(item, span, replace)), span);
  if (v?.name !== undefined && v.fields !== undefined) {
    const out = Object.create(null);
    for (const key of Object.keys(v.fields)) out[key] = undefined;
    for (const key of adFieldNames(v.fields)) out[key] = adRebuild(v.fields[key], span, replace);
    return record(v.name, out, span);
  }
  return replace(adLeaf(v));
}

// `grad`, `value_and_grad`, `hvp` and `second_derivative` of a pure
// callback (autodiff.rs `differentiate`).
function differentiate(ctx, base, op, args, span) {
  const parentTape = adTape;
  const parent = parentTape === null ? null
    : { n: parentTape.inputs + parentTape.outputs, nested: parentTape.direction !== null || parentTape.curves !== null };
  const bad = message => {
    // An unsupported higher order operation cannot silently become a
    // constant via unwrap_or in the surrounding differentiated callback.
    if (parent !== null) adReject(message);
    return variant("Err", [message], span);
  };
  const higher = op === "hvp" || op === "second_derivative";
  if (parent !== null && (parent.nested || higher)) return bad(AD_NESTED);
  const offset = parent === null ? 0 : parent.n;
  // A struct or tuple of parameters is differentiated as the sequence of
  // its scalars, field by field in name order (ADR 0165).
  const values = [], nodes = [], shape = [];
  adLeaves(base, leaf => {
    shape.push(leaf.values.length);
    adAppend(values, leaf.values);
    adAppend(nodes, leaf.nodes);
  });
  const len = values.length;
  if (len > AD_MAX_INPUTS) return bad("gradient input exceeds 65536 elements");
  if (!values.every(Number.isFinite)) return bad(AD_NONFINITE);
  let direction = null;
  if (higher) {
    let tangent = [1];
    if (args.length > 1) {
      // Each leaf of the direction matches the parameter's leaf, not only
      // the total length.
      tangent = [];
      const lengths = [];
      adLeaves(args[1], leaf => {
        lengths.push(leaf.values.length);
        adAppend(tangent, leaf.values);
      });
      if (lengths.length !== shape.length || lengths.some((n, i) => n !== shape[i])) return bad("direction length mismatch");
    }
    if (!tangent.every(Number.isFinite)) return bad(AD_NONFINITE);
    direction = new AdDirection(tangent);
  }
  let next = offset;
  const point = adRebuild(base, span, leaf => {
    const start = next;
    next += leaf.values.length;
    if (leaf.tensor) return adTensor(leaf.tensor.dtype, leaf.tensor.shape, leaf.values.slice(), adRange(start, next));
    if (leaf.array) return array(leaf.values.map((x, i) => new AdTracked(x, start + i)), span);
    return new AdTracked(leaf.values[0], start);
  });
  const tape = new AdTape(direction, offset + len, parent === null ? null : []);
  let output;
  adTape = tape;
  try { output = invoke(ctx, args[0], span, point); }
  finally { adTape = parentTape; }
  const y = adFloat(output);
  if (!Number.isFinite(y)) return bad(AD_NONFINITE);
  const root = adNode(output);
  let gradient;
  try { gradient = tape.backward(root, tape.direction, 0); }
  catch (e) { return bad(adCatch(e)); }
  gradient = floatArray(gradient.value.subarray(offset, offset + len));
  let position = 0, finite = true;
  adLeaves(base, leaf => {
    const n = leaf.values.length;
    if (leaf.tensor) {
      for (let i = position; i < position + n; i++)
        if (!Number.isFinite(adPlain.rounded(leaf.tensor.dtype, gradient[i]))) finite = false;
    }
    position += n;
  });
  if (!finite) return bad(AD_NONFINITE);
  const value = op === "value_and_grad";
  if (parent !== null) {
    try { parentTape.saveNested(new AdNested(tape, nodes, root, value)); }
    catch (e) { return bad(adCatch(e)); }
  }
  const wrap = (x, i) => parent === null ? x : new AdTracked(x, offset + i);
  next = 0;
  const grad = adRebuild(base, span, leaf => {
    const start = next;
    next += leaf.values.length;
    const part = gradient.slice(start, next);
    if (leaf.tensor) return adTensor(leaf.tensor.dtype, leaf.tensor.shape, part, parent === null ? null : adRange(offset + start, offset + next));
    if (leaf.array) return array(part.map((x, i) => wrap(x, start + i)), span);
    return wrap(part[0], start);
  });
  const result = value ? variant("@tuple", [wrap(y, len), grad], span) : grad;
  return variant("Ok", [result], span);
}

// The runtime functions as they were before this file replaced them.
// F64 operators of a differentiating program (lower.rs `tracked`): plain
// JavaScript arithmetic unless an operand is tracked.
function adAdd(a, b, span) { return typeof a === "number" && typeof b === "number" ? canonF64(a + b) : binary(a, "+", b, 0, span); }
function adSub(a, b, span) { return typeof a === "number" && typeof b === "number" ? canonF64(a - b) : binary(a, "-", b, 0, span); }
function adMul(a, b, span) { return typeof a === "number" && typeof b === "number" ? canonF64(a * b) : binary(a, "*", b, 0, span); }
function adDiv(a, b, span) { return typeof a === "number" && typeof b === "number" ? canonF64(a / b) : binary(a, "/", b, 0, span); }
function adRem(a, b, span) { return typeof a === "number" && typeof b === "number" ? canonF64(a % b) : binary(a, "%", b, 0, span); }
function adLt(a, b, span) { return typeof a === "number" && typeof b === "number" ? a < b : binary(a, "<", b, 0, span); }
function adLe(a, b, span) { return typeof a === "number" && typeof b === "number" ? a <= b : binary(a, "<=", b, 0, span); }
function adGt(a, b, span) { return typeof a === "number" && typeof b === "number" ? a > b : binary(a, ">", b, 0, span); }
function adGe(a, b, span) { return typeof a === "number" && typeof b === "number" ? a >= b : binary(a, ">=", b, 0, span); }
function adEq(a, b, span) { return typeof a === "number" && typeof b === "number" ? a === b : binary(a, "==", b, 0, span); }
function adNe(a, b, span) { return typeof a === "number" && typeof b === "number" ? a !== b : binary(a, "!=", b, 0, span); }

const adPlain = {
  binary, negate, method, sizedMethod, equal, compare, partialCompare, showValue, formatField,
  rounded, construct, scientificBinary, scientificMethod, tensorMap, complexValue, fourierOp, windowOp,
};
const AD_PICKS = new Set(["min", "max", "clamp"]);
const AD_STEPS = new Set(["floor", "ceil", "round", "trunc", "signum"]);
// Methods that read a tracked F64 without differentiating or detaching it.
const AD_QUERIES = new Set(["is_nan", "is_infinite", "is_finite", "total_cmp"]);
const AD_ARRAYS = new Set(["fft", "ifft", "rfft", "window"]);
function adBulk(v, op, args, span) {
  const [a, b, c, d] = args;
  const n = v.length, out = new Array(n);
  switch (op) {
    case "add": case "sub": case "mul": case "div": {
      bulkSame(n, a.length, span);
      const bin = op === "add" ? "+" : op === "sub" ? "-" : op === "mul" ? "*" : "/";
      for (let i = 0; i < n; i++) out[i] = adBinary(bin, v[i], a[i]);
      break;
    }
    case "scale":
      for (let i = 0; i < n; i++) out[i] = adBinary("*", v[i], a);
      break;
    case "add_scaled": {
      bulkSame(n, b.length, span);
      for (let i = 0; i < n; i++) out[i] = adBinary("+", v[i], adBinary("*", a, b[i]));
      break;
    }
    case "select": {
      bulkSame(a.length, b.length, span);
      bulkSame(n, a.length, span);
      for (let i = 0; i < n; i++) out[i] = v[i] ? a[i] : b[i];
      break;
    }
    case "shift": {
      const k = bulkOffset(a, n);
      for (let i = 0; i < n; i++) out[i] = i + k >= 0 && i + k < n ? v[i + k] : b;
      break;
    }
    case "shift2d": {
      const ny = bulkRows(a, n, span), w = n / Math.max(ny, 1), dx = bulkOffset(b, w), dy = bulkOffset(c, ny);
      for (let y = 0; y < ny; y++) for (let x = 0; x < w; x++) {
        const r = y + dy, q = x + dx;
        out[y * w + x] = r >= 0 && r < ny && q >= 0 && q < w ? v[r * w + q] : d;
      }
      break;
    }
    case "roll2d": {
      const ny = bulkRows(a, n, span);
      if (n === 0) break;
      const w = n / ny;
      const sx = Number(((b % BigInt(w)) + BigInt(w)) % BigInt(w)), sy = Number(((c % BigInt(ny)) + BigInt(ny)) % BigInt(ny));
      for (let y = 0; y < ny; y++) for (let x = 0; x < w; x++) out[y * w + x] = v[((y + sy) % ny) * w + (x + sx) % w];
      break;
    }
    case "stencil2d": {
      const ny = bulkRows(a, n, span);
      if (b.length !== 9) fail(span, "SHK-R007", "expected 9 stencil weights, got " + b.length);
      const w = n / Math.max(ny, 1);
      for (let y = 0; y < ny; y++) for (let x = 0; x < w; x++) {
        if (x === 0 || y === 0 || x + 1 === w || y + 1 === ny) { out[y * w + x] = c; continue; }
        let sum;
        for (let k = 0; k < 9; k++) {
          const weight = b[k];
          if (!(weight instanceof AdTracked) && weight === 0) continue;
          const dy = Math.floor(k / 3) - 1, dx = (k % 3) - 1;
          const term = adBinary("*", weight, v[(y + dy) * w + x + dx]);
          sum = sum === undefined ? term : adBinary("+", sum, term);
        }
        out[y * w + x] = sum === undefined ? 0 : sum;
      }
      break;
    }
  }
  return array(out, span);
}
function adTracks(v) {
  if (v instanceof AdTracked) return true;
  return Array.isArray(v) && v.some(adTracks);
}
function adDetach(v) {
  if (v instanceof AdTracked) return v.x;
  return Array.isArray(v) && v.some(adTracks) ? v.map(adDetach) : v;
}
// A copy of a value to encode with its tracked F64s detached, and whether
// it held any (codec.rs `number_or_bool`).
function adEncodable(v, found) {
  if (v instanceof AdTracked) {
    found.any = true;
    return v.x;
  }
  if (v === null || typeof v !== "object" || v.dtype !== undefined) return v;
  if (Array.isArray(v)) {
    const items = v.map(x => adEncodable(x, found));
    return items.some((x, i) => x !== v[i]) ? Object.assign(items, { [depth]: v[depth] }) : v;
  }
  if (v.fields !== undefined && typeof v.fields === "object") {
    const fields = Array.isArray(v.fields)
      ? v.fields.map(x => adEncodable(x, found))
      : Object.create(null);
    if (!Array.isArray(v.fields))
      for (const key of Object.keys(v.fields)) fields[key] = adEncodable(v.fields[key], found);
    return { ...v, fields };
  }
  return v;
}

binary = function (a, op, b, bits, span, unit, dtype) {
  if (adTape !== null && (a instanceof AdTracked || b instanceof AdTracked) && !Array.isArray(a) && !Array.isArray(b)) {
    if (a?.complex || b?.complex || a?.dtype !== undefined || b?.dtype !== undefined) return scientificBinary(a, op, b, unit);
    switch (op) {
      case "==": return adFloat(a) === adFloat(b);
      case "!=": return adFloat(a) !== adFloat(b);
      case "<": return adFloat(a) < adFloat(b);
      case "<=": return adFloat(a) <= adFloat(b);
      case ">": return adFloat(a) > adFloat(b);
      case ">=": return adFloat(a) >= adFloat(b);
      default: return adBinary(op, a, b);
    }
  }
  return adPlain.binary(a, op, b, bits, span, unit, dtype);
};
negate = function (value, bits, span) {
  if (adTape !== null && value instanceof AdTracked) return adUnary(-value.x, value.node, -1);
  return adPlain.negate(value, bits, span);
};
method = function (ctx, v, op, args, bits, span) {
  if (adTape === null) return adPlain.method(ctx, v, op, args, bits, span);
  if (v instanceof AdTracked || (typeof v === "number" && args.some(x => x instanceof AdTracked))) {
    const tracked = v instanceof AdTracked;
    if (AD_PICKS.has(op)) {
      const x = adFloat(v), lo = adFloat(args[0]);
      if (op === "min") return Number.isNaN(x) || lo < x ? args[0] : v;
      if (op === "max") return Number.isNaN(x) || lo > x ? args[0] : v;
      const hi = adFloat(args[1]);
      if (Number.isNaN(lo) || Number.isNaN(hi) || lo > hi) return adPlain.method(ctx, x, op, [lo, hi], bits, span);
      return x < lo ? args[0] : x > hi ? args[1] : v;
    }
    if (op === "powi") return adPowi(v, args[0]);
    if (op === "pow" || op === "atan2" || op === "hypot") return adBinary(op, v, args[0]);
    if (tracked && op in AD_FUNCTIONS || op === "stop_gradient") return adFunction(op, v);
    if (!AD_STEPS.has(op) && !AD_QUERIES.has(op)) adUnsupported();
    return adPlain.method(ctx, adFloat(v), op, args.map(adFloat), bits, span);
  }
  // Differentiable bulk Array[F64] kernels (#390).
  if (Array.isArray(v) && BULK.has(op) && (adTracks(v) || args.some(adTracks))) {
    return adBulk(v, op, args, span);
  }
  // Spectral array methods detach their elements on JS (operations.rs).
  if (Array.isArray(v) && AD_ARRAYS.has(op) && (adTracks(v) || args.some(adTracks))) {
    adUnsupported();
    return adPlain.method(ctx, adDetach(v), op, args.map(adDetach), bits, span);
  }
  return adPlain.method(ctx, v, op, args, bits, span);
};
// `v.norm()` is the F64 method sqrt of `v.dot(v)` (operations.rs).
sizedMethod = function (v, op, args, bits, span, unit, dtype) {
  if (adTape !== null && op === "norm" && unit === undefined) {
    const squares = adPlain.sizedMethod(v, "dot", [v], bits, span, unit, dtype);
    if (squares instanceof AdTracked) return adFunction("sqrt", squares);
  }
  return adPlain.sizedMethod(v, op, args, bits, span, unit, dtype);
};
equal = function (a, b) {
  if (adTape !== null && (a instanceof AdTracked || b instanceof AdTracked)) return adFloat(a) === adFloat(b);
  return adPlain.equal(a, b);
};
compare = function (a, b, ctx, span) {
  if (adTape !== null && (a instanceof AdTracked || b instanceof AdTracked)) return adPlain.compare(adFloat(a), adFloat(b), ctx, span);
  return adPlain.compare(a, b, ctx, span);
};
partialCompare = function (a, b) {
  if (adTape !== null && (a instanceof AdTracked || b instanceof AdTracked)) return adPlain.partialCompare(adFloat(a), adFloat(b));
  return adPlain.partialCompare(a, b);
};
showValue = function (out, value, shape) {
  return adPlain.showValue(out, adFloat(value), shape);
};
formatField = function (value, spec, args) {
  if (value instanceof AdTracked) {
    adUnsupported();
    value = value.x;
  }
  return adPlain.formatField(value, spec, args);
};
// A conversion to a narrow float detaches (`x.to_f32()`); F64 keeps it.
rounded = function (dtype, x) {
  if (x instanceof AdTracked) {
    if (dtype === "F64") return x;
    adUnsupported();
    x = x.x;
  }
  return adPlain.rounded(dtype, x);
};
construct = function (spec, input, csv, span) {
  if (adTape !== null && !csv && Array.isArray(input) && input.some(x => x instanceof AdTracked)) {
    if (input.length !== elementCount(spec[2])) fail(span, "SHK-R008", "tensor element count mismatch");
    return adElements(spec[1], spec[2], input);
  }
  if (adTape !== null && input instanceof AdTracked) {
    adUnsupported();
    input = input.x;
  }
  return adPlain.construct(spec, input, csv, span);
};
scientificBinary = function (a, op, b, unit) {
  if (adTape !== null && (a?.complex || b?.complex)) {
    if (a instanceof AdTracked || b instanceof AdTracked) {
      adUnsupported();
      return adPlain.scientificBinary(a instanceof AdTracked ? a.x : a, op, b instanceof AdTracked ? b.x : b, unit);
    }
    return adPlain.scientificBinary(a, op, b, unit);
  }
  if (adTape !== null && (a?.dtype !== undefined || b?.dtype !== undefined)) {
    const [t, k] = a?.dtype !== undefined ? [a, b] : [b, a];
    if (k?.dtype !== undefined) {
      if (a.nodes || b.nodes) return adKernel(a, { "+": "Add", "-": "Sub", "*": "Mul", "/": "Div" }[op], b, false);
    } else if (k instanceof AdTracked) {
      // A tracked scalar would lose its derivative: report it.
      adUnsupported();
      return adPlain.scientificBinary(t, op, k.x, unit);
    } else if (t.nodes) {
      return adScale(t, op, k);
    }
  }
  return adPlain.scientificBinary(a, op, b, unit);
};
// The dense factorizations (linalg.mjs, only in programs that call them)
// read the tensor's values without its derivative, so a tracked tensor is
// unsupported, as in the interpreter's science.rs.
if (typeof tensorFactor === "function") {
  const adPlainFactor = tensorFactor;
  tensorFactor = function (v, op, span) {
    if (adTape !== null && v.nodes) adUnsupported();
    return adPlainFactor(v, op, span);
  };
}
complexValue = function (a, b) {
  if (adTape !== null && (a instanceof AdTracked || b instanceof AdTracked)) {
    adUnsupported();
    return adPlain.complexValue(a instanceof AdTracked ? a.x : a, b instanceof AdTracked ? b.x : b);
  }
  return adPlain.complexValue(a, b);
};
fourierOp = function (xs, op, span) {
  if (adTape !== null && xs.some(x => x instanceof AdTracked || x?.nodes)) {
    adUnsupported();
    return adPlain.fourierOp(xs.map(x => x instanceof AdTracked ? x.x : x), op, span);
  }
  return adPlain.fourierOp(xs, op, span);
};
windowOp = function (xs, kind, dtype, span) {
  if (adTape !== null && xs.some(x => x instanceof AdTracked || x?.nodes)) {
    adUnsupported();
    return adPlain.windowOp(xs.map(x => x instanceof AdTracked ? x.x : x), kind, dtype, span);
  }
  return adPlain.windowOp(xs, kind, dtype, span);
};
scientificMethod = function (v, op, args, span) {
  const [a] = args;
  if (adTape === null || !(v.nodes || a?.nodes || a instanceof AdTracked))
    return adPlain.scientificMethod(v, op, args, span);
  const {dtype, shape} = v;
  switch (op) {
    case "data": return array(v.data.map((_, i) => adElement(v, i)), span);
    case "stop_gradient": return adTensor(dtype, shape, v.data.slice(), null);
    case "add_bias": {
      // Element by element, as adBinary("+", ...) records each sum.
      const k = shape[1], n = v.data.length, values = new Array(n), ids = new Array(n);
      let active = false;
      for (let i = 0; i < n; i++) {
        const ia = v.nodes ? v.nodes[i] : AD_CONSTANT, ib = a.nodes ? a.nodes[i % k] : AD_CONSTANT;
        const ta = ia !== AD_CONSTANT, tb = ib !== AD_CONSTANT, y = v.data[i] + a.data[i % k];
        values[i] = y;
        ids[i] = ta || tb ? adRecordNode(y, ia, ta ? 1 : 0, ib, tb ? 1 : 0, AD_SUMS[+ta * 2 + +tb]) : AD_CONSTANT;
        if (ids[i] !== AD_CONSTANT) active = true;
      }
      return adTensor(dtype, shape, values, active ? ids : null);
    }
    case "transpose": {
      const [m, n] = shape;
      return adTensor(dtype, [n, m], adTranspose(v.data, m, n), v.nodes ? adTranspose(v.nodes, m, n) : null);
    }
    case "matmul": {
      const result = adPlain.scientificMethod(v, op, args, span);
      const nodes = adProduct(v, a, [shape[0], shape[1], a.shape[1]]);
      return nodes ? adTensor(dtype, result.shape, result.data, nodes) : result;
    }
    case "is_finite": case "shape": return adPlain.scientificMethod(v, op, args, span);
  }
  if (op in TENSOR_KERNELS) {
    const kernel = TENSOR_KERNELS[op];
    return adKernel(v, kernel, null, op === "softmax" || op.startsWith("row_"));
  }
  // A tensor that would lose its derivative (to_csv, solve, ...).
  adUnsupported();
  return adPlain.scientificMethod(v, op, args, span);
};
tensorMap = function (ctx, t, f, span) {
  if (adTape === null) return adPlain.tensorMap(ctx, t, f, span);
  // Each element goes through the callback as an F64; a tracked element
  // records its own operations (ADR 0165).
  const items = new Array(t.data.length);
  for (let i = 0; i < items.length; i++) items[i] = invoke(ctx, f, span, adElement(t, i));
  return adElements(t.dtype, t.shape, items);
};
if (typeof dataCodec === "function") {
  const plainCodec = dataCodec;
  dataCodec = function (ctx, shape, op, args, span) {
    if (adTape !== null) {
      const found = { any: false };
      args = args.map(x => adEncodable(x, found));
      if (found.any) adUnsupported();
    }
    return plainCodec(ctx, shape, op, args, span);
  };
}
