// Dense factorizations of a square or rectangular F* tensor (ADR 0180):
// linear.rs `factor` with the same operation order, so the floats agree
// with the interpreter bit for bit.
const LINALG_NONFINITE = "non-finite linear system or solution";
const LINALG_CONVERGENCE = "Jacobi iteration did not converge";
const linalgIdentity = n => Array.from({ length: n * n }, (_, i) => i % (n + 1) === 0 ? 1 : 0);
const linalgSignum = x => x > 0 || Object.is(x, 0) ? 1 : x < 0 || Object.is(x, -0) ? -1 : NaN;
// f64::total_cmp for the finite values reaching a sort.
const linalgOrder = (x, y) => x < y ? -1 : x > y ? 1 : Object.is(x, y) ? 0 : Object.is(x, -0) ? -1 : 1;
function linalgColumns(values, rows) {
  const width = values.length / rows, out = Array(values.length).fill(0);
  for (let i = 0; i < rows; i++)
    for (let j = 0; j < width; j++) out[j * rows + i] = values[i * width + j];
  return out;
}
function linalgNorm(x) {
  const scale = x.reduce((max, t) => Math.max(max, Math.abs(t)), 0);
  if (scale === 0) return 0;
  let sum = -0;
  for (const v of x) sum += (v / scale) ** 2;
  return scale * Math.sqrt(sum);
}
function linalgDot(a, b) {
  let sum = -0;
  for (let i = 0; i < a.length; i++) sum += a[i] * b[i];
  return sum;
}
// The Jacobi rotation that diagonalizes [a b; b d].
function linalgRotation(a, d, b) {
  const tau = (d - a) / (2 * b);
  const t = linalgSignum(tau) / (Math.abs(tau) + fmHypot(tau, 1));
  const c = 1 / Math.sqrt(1 + t * t);
  return [c, c * t, t];
}
// Rotate rows p and q of a row-major block with `width` columns.
function linalgRotate(a, p, q, width, c, s) {
  for (let i = 0; i < width; i++) {
    const x = a[p * width + i], y = a[q * width + i];
    a[p * width + i] = c * x - s * y;
    a[q * width + i] = s * x + c * y;
  }
}

// A nonzero value as a fraction in [1, 2) and a separate exponent, so a
// determinant survives products beyond the binary64 range.
function linalgScaled(fraction, exponent) {
  if (fraction === 0) return { fraction, exponent: -(2 ** 31) };
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, fraction);
  if ((view.getUint32(0) & 0x7ff00000) === 0) {
    fraction *= 2 ** 52;
    exponent -= 52;
    view.setFloat64(0, fraction);
  }
  const high = view.getUint32(0);
  exponent += ((high >>> 20) & 0x7ff) - 1023;
  view.setUint32(0, (high & 0x800fffff) | (1023 << 20));
  return { fraction: view.getFloat64(0), exponent };
}
function linalgProduct(a, b) {
  if (a.fraction === 0) return a;
  if (b.fraction === 0) return b;
  return linalgScaled(a.fraction * b.fraction, a.exponent + b.exponent);
}
function linalgSubtract(a, b) {
  if (b.fraction === 0) return a;
  if (a.fraction === 0) return { fraction: -b.fraction, exponent: b.exponent };
  const exp2 = e => 2 ** Math.max(e, -60);
  if (a.exponent >= b.exponent) {
    const diff = b.exponent - a.exponent;
    return linalgScaled(a.fraction - (diff === 0 ? b.fraction : b.fraction * exp2(diff)), a.exponent);
  }
  return linalgScaled(a.fraction * exp2(a.exponent - b.exponent) - b.fraction, b.exponent);
}
function linalgValue({ fraction, exponent }) {
  if (exponent < -1075) return 0;
  if (exponent > 1023) return Infinity;
  if (exponent < -1022) return fraction * 2 ** (exponent + 1022) * 2 ** -1022;
  return fraction * 2 ** exponent;
}
function linalgDeterminant(values, n) {
  const a = values.map(x => linalgScaled(x, 0));
  let product = linalgScaled(1, 0);
  const larger = (x, y) => x.exponent > y.exponent || (x.exponent === y.exponent && Math.abs(x.fraction) > Math.abs(y.fraction));
  for (let k = 0; k < n; k++) {
    let pivot = k;
    for (let i = k + 1; i < n; i++) if (larger(a[i * n + k], a[pivot * n + k])) pivot = i;
    const diagonal = a[pivot * n + k];
    if (diagonal.fraction === 0) return 0;
    product = linalgProduct(product, diagonal);
    if (pivot !== k) {
      product = { fraction: -product.fraction, exponent: product.exponent };
      for (let j = k; j < n; j++) [a[k * n + j], a[pivot * n + j]] = [a[pivot * n + j], a[k * n + j]];
    }
    for (let i = k + 1; i < n; i++) {
      const x = a[i * n + k];
      if (x.fraction === 0) continue;
      const multiplier = linalgScaled(x.fraction / diagonal.fraction, x.exponent - diagonal.exponent);
      for (let j = k + 1; j < n; j++) a[i * n + j] = linalgSubtract(a[i * n + j], linalgProduct(multiplier, a[k * n + j]));
    }
  }
  return linalgValue(product);
}
// Partial row pivoting, P A = L U, with L stored below U.
function linalgLu(a, n, scale, tol) {
  const order = Array.from({ length: n }, (_, i) => i);
  for (let k = 0; k < n; k++) {
    let pivot = k;
    for (let i = k + 1; i < n; i++) if (Math.abs(a[i * n + k]) > Math.abs(a[pivot * n + k])) pivot = i;
    const size = Math.abs(a[pivot * n + k]);
    if (!Number.isFinite(size)) return LINALG_NONFINITE;
    if (size <= tol) return "rank-deficient matrix";
    if (pivot !== k) {
      for (let j = 0; j < n; j++) [a[k * n + j], a[pivot * n + j]] = [a[pivot * n + j], a[k * n + j]];
      [order[pivot], order[k]] = [order[k], order[pivot]];
    }
    for (let i = k + 1; i < n; i++) {
      a[i * n + k] /= a[k * n + k];
      for (let j = k + 1; j < n; j++) a[i * n + j] -= a[i * n + k] * a[k * n + j];
    }
  }
  const p = Array(n * n).fill(0), l = linalgIdentity(n);
  for (let i = 0; i < n; i++) {
    p[i * n + order[i]] = 1;
    for (let j = 0; j < n; j++) {
      if (j < i) { l[i * n + j] = a[i * n + j]; a[i * n + j] = 0; }
      else a[i * n + j] *= scale;
    }
  }
  return [p, l, a];
}
function linalgCholesky(a, n, scale, tol) {
  const l = Array(n * n).fill(0);
  for (let i = 0; i < n; i++) {
    for (let j = 0; j <= i; j++) {
      let x = a[i * n + j];
      for (let k = 0; k < j; k++) x -= l[i * n + k] * l[j * n + k];
      if (i === j) {
        if (x <= tol) return "expected a positive definite matrix";
        l[i * n + j] = Math.sqrt(x);
      } else l[i * n + j] = x / l[j * n + j];
    }
  }
  const root = Math.sqrt(scale);
  return l.map(v => v * root);
}
// Cyclic Jacobi rotations; eigenvectors accumulate as rows.
function linalgEigh(a, n, scale) {
  const vectors = linalgIdentity(n);
  for (let sweep = 0; sweep < 64; sweep++) {
    let changed = false;
    for (let p = 0; p < n; p++) {
      for (let q = p + 1; q < n; q++) {
        const b = a[p * n + q];
        if (Math.abs(b) <= Number.EPSILON) continue;
        changed = true;
        const [c, s, t] = linalgRotation(a[p * n + p], a[q * n + q], b);
        a[p * n + p] -= t * b;
        a[q * n + q] += t * b;
        a[p * n + q] = 0;
        a[q * n + p] = 0;
        for (let i = 0; i < n; i++) {
          if (i === p || i === q) continue;
          const x = a[i * n + p], y = a[i * n + q];
          a[i * n + p] = c * x - s * y;
          a[i * n + q] = s * x + c * y;
          a[p * n + i] = a[i * n + p];
          a[q * n + i] = a[i * n + q];
        }
        linalgRotate(vectors, p, q, n, c, s);
      }
    }
    if (!changed) {
      const order = Array.from({ length: n }, (_, i) => i).sort((i, j) => linalgOrder(a[i * n + i], a[j * n + j]));
      const values = order.map(k => a[k * n + k] * scale);
      const out = Array(n * n);
      for (let i = 0; i < n; i++) order.forEach((k, j) => { out[i * n + j] = vectors[k * n + i]; });
      return [values, out];
    }
  }
  return LINALG_CONVERGENCE;
}
// One-sided Jacobi on the columns (or on Aᵀ for wide input).
function linalgSvd(a, rows, cols, scale) {
  const m = Math.max(rows, cols), n = Math.min(rows, cols), wide = cols > rows;
  const b = wide ? a : linalgColumns(a, m);
  const vt = linalgIdentity(n), tol = Number.EPSILON * m;
  const column = k => b.slice(k * m, (k + 1) * m);
  const norms = Array.from({ length: n }, (_, k) => { const col = column(k); return linalgDot(col, col); });
  for (let sweep = 0; sweep < 64; sweep++) {
    let changed = false;
    for (let p = 0; p < n; p++) {
      for (let q = p + 1; q < n; q++) {
        const xx = norms[p], yy = norms[q];
        if (Math.min(xx, yy) <= tol * tol) continue;
        const xy = linalgDot(column(p), column(q));
        if (Math.abs(xy) <= tol * Math.sqrt(xx * yy)) continue;
        changed = true;
        const [c, s] = linalgRotation(xx, yy, xy);
        linalgRotate(b, p, q, m, c, s);
        const x = column(p), y = column(q);
        norms[p] = linalgDot(x, x);
        norms[q] = linalgDot(y, y);
        linalgRotate(vt, p, q, n, c, s);
      }
    }
    if (changed) continue;
    const sizes = Array.from({ length: n }, (_, k) => linalgNorm(column(k)));
    const order = Array.from({ length: n }, (_, i) => i).sort((i, j) => linalgOrder(sizes[j], sizes[i]));
    const ut = [], singular = [], right = [], energy = Array(m).fill(0);
    for (const k of order) {
      right.push(...vt.slice(k * n, (k + 1) * n));
      const u = column(k);
      let size;
      if (sizes[k] <= tol) {
        // Complete an orthonormal basis for deficient inputs.
        singular.push(0);
        u.fill(0);
        let axis = 0;
        for (let i = 1; i < m; i++) if (linalgOrder(energy[i], energy[axis]) < 0) axis = i;
        u[axis] = 1;
        for (let round = 0; round < 2; round++) {
          for (let start = 0; start < ut.length; start += m) {
            const prev = ut.slice(start, start + m), projection = linalgDot(u, prev);
            for (let i = 0; i < m; i++) u[i] -= projection * prev[i];
          }
        }
        size = linalgNorm(u);
      } else {
        singular.push(sizes[k] * scale);
        size = sizes[k];
      }
      for (let i = 0; i < m; i++) {
        u[i] /= size;
        energy[i] += u[i] * u[i];
      }
      ut.push(...u);
    }
    return wide ? [linalgColumns(right, n), singular, ut] : [linalgColumns(ut, n), singular, right];
  }
  return LINALG_CONVERGENCE;
}

function tensorFactor(v, op, span) {
  const { dtype, shape: [m, n], data } = v;
  const err = message => variant("Err", [message], span);
  if (!data.every(Number.isFinite)) return err(LINALG_NONFINITE);
  if (op === "inverse") return solve(v, { shape: [n, n], data: linalgIdentity(n) }, span);
  if (op === "determinant") {
    const value = linalgDeterminant(data, n);
    return Number.isFinite(value) ? variant("Ok", [value], span) : err(LINALG_NONFINITE);
  }
  // The homogeneous factorizations run on entries of magnitude <= 1.
  const max = data.reduce((x, y) => Math.max(x, Math.abs(y)), 0);
  const scale = max === 0 ? 1 : max;
  const a = data.map(x => x / scale);
  const epsilon = { F16: 2 ** -10, BF16: 2 ** -7, F32: 2 ** -23, F64: Number.EPSILON }[dtype];
  const tol = epsilon * n;
  let result;
  if (op === "lu") result = linalgLu(a, n, scale, tol);
  else if (op === "svd") result = linalgSvd(a, m, n, scale);
  else {
    for (let i = 0; i < n; i++) {
      for (let j = 0; j < i; j++) {
        const x = a[i * n + j], y = a[j * n + i];
        if (Math.abs(x - y) > tol) return err("expected a symmetric matrix");
        a[i * n + j] = (x + y) * 0.5;
        a[j * n + i] = a[i * n + j];
      }
    }
    result = op === "cholesky" ? linalgCholesky(a, n, scale, tol) : linalgEigh(a, n, scale);
  }
  if (typeof result === "string") return err(result);
  const parts = op === "cholesky" ? [result] : result;
  if (!parts.every(xs => xs.every(x => Number.isFinite(rounded(dtype, x))))) return err(LINALG_NONFINITE);
  const square = xs => tensor(dtype, [n, n], xs);
  const tuple = xs => variant("@tuple", xs, span);
  const k = Math.min(m, n);
  let value;
  if (op === "cholesky") value = square(result);
  else if (op === "lu") value = tuple(result.map(square));
  else if (op === "eigh") value = tuple([tensor(dtype, [n], result[0]), square(result[1])]);
  else value = tuple([tensor(dtype, [m, k], result[0]), tensor(dtype, [k], result[1]), tensor(dtype, [k, n], result[2])]);
  return variant("Ok", [value], span);
}

// The dense Linear.* primitives of standard/discrete.rs, with its input
// checks and messages, on the factorizations above and science.mjs solve.
const LINEAR_N = 262144;
class LinearError extends Error {}
function linearIndex(x) {
  if (x < 0n || x > 18446744073709551615n) throw new LinearError("invalid size or index");
  return Number(x);
}
function linearDimension(x) {
  const n = linearIndex(x);
  if (n < 1 || n > LINEAR_N) throw new LinearError(`expected 1..${LINEAR_N} rows or columns`);
  return n;
}
function linearIndices(xs, max) {
  if (xs.length > max) throw new LinearError("linear algebra input limit exceeded");
  return Array.from(xs, linearIndex);
}
function linearValues(xs, max) {
  if (xs.length > max) throw new LinearError("linear algebra input limit exceeded");
  return Array.from(xs, x => {
    if (!Number.isFinite(x)) throw new LinearError("non-finite linear algebra result");
    return x;
  });
}
function linearRun(name, args, span) {
  if (name === "Linear.solve" || name === "Linear.least_squares") {
    const shape = linearIndices(args[0], 2);
    const rhs = linearIndices(args[2], 2);
    if (shape.length !== 2) throw new LinearError("expected rank-two coefficient matrix");
    const [m, n] = shape;
    const count = rhs.length > 1 ? rhs[1] : 1;
    const a = linearValues(args[1], LINEAR_N);
    const b = linearValues(args[3], LINEAR_N);
    if (n === 0 || count === 0 || m < n || (name === "Linear.solve" && m !== n)
      || rhs[0] !== m || m * n !== a.length || m * count !== b.length) {
      throw new LinearError("invalid matrix or right-hand side shape");
    }
    const out = solve({ dtype: "F64", shape: [m, n], data: a }, { shape: [m, count], data: b }, span);
    return out.tag === "Ok" ? variant("Ok", [array(out.fields[0].data, span)], span) : out;
  }
  if (name === "Linear.svd") {
    const m = linearDimension(args[0]);
    const n = linearDimension(args[1]);
    const a = linearValues(args[2], LINEAR_N);
    if (m * n !== a.length) throw new LinearError("invalid matrix dimensions");
    const out = tensorFactor({ dtype: "F64", shape: [m, n], data: a }, "svd", span);
    if (out.tag !== "Ok") return out;
    const parts = out.fields[0].fields.map(t => array(t.data, span));
    return variant("Ok", [variant("@tuple", parts, span)], span);
  }
  throw new Error(`unsupported linear algebra primitive ${name}`);
}
function linearOp(name, args, span) {
  try {
    return linearRun(name, args, span);
  } catch (e) {
    if (e instanceof LinearError) return variant("Err", [e.message], span);
    throw e;
  }
}
