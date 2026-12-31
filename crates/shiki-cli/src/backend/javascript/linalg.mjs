// Dense factorizations of a square or rectangular F* tensor (ADR 0180):
// follow the operation order of linear.rs `factor`. Cross-target tests
// use spectra and residuals with the tolerances in ADR 0456.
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
  const a = Array.from(values, x => linalgScaled(x, 0));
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
// Partial row pivoting, P A = L U, with L stored below U. Compare each
// pivot with the largest entry of its original column (ADR 0486). A column
// that would underflow at the common scale gets its own.
function linalgLu(values, n, scale, tol) {
  const a = values.slice(), scales = [], limits = [];
  for (let j = 0; j < n; j++) {
    let peak = 0;
    for (let i = 0; i < n; i++) peak = Math.max(peak, Math.abs(a[i * n + j]));
    scales[j] = peak !== 0 && peak / scale < 2 ** -512 ? peak : scale;
    limits[j] = tol * (peak / scales[j]);
    for (let i = 0; i < n; i++) a[i * n + j] /= scales[j];
  }
  const order = Array.from({ length: n }, (_, i) => i);
  for (let k = 0; k < n; k++) {
    let pivot = k;
    for (let i = k + 1; i < n; i++) if (Math.abs(a[i * n + k]) > Math.abs(a[pivot * n + k])) pivot = i;
    const size = Math.abs(a[pivot * n + k]);
    if (!Number.isFinite(size)) return LINALG_NONFINITE;
    if (size <= limits[k]) return "rank-deficient matrix";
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
      else a[i * n + j] *= scales[j];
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
      for (let i = 0; i < n; i++) right.push(vt[k * n + i]);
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
        ut.push(u[i]);
      }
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
  if (op === "lu") result = linalgLu(data, n, scale, tol);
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
// checks and messages, on the factorizations here and science.mjs solve.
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
const LINEAR_NNZ = 2097152;
const LINEAR_WORK = 1000000000;
function linFinite(x) {
  if (!Number.isFinite(x)) throw new LinearError("non-finite linear algebra result");
  return x;
}
function linValidateCsr(rows, cols, p, j, x) {
  if (p.length !== rows + 1 || p[0] !== 0 || p[rows] !== x.length || j.length !== x.length)
    throw new LinearError("invalid CSR dimensions, offsets or columns");
  for (let i = 0; i < rows; i++) {
    if (p[i] > p[i + 1]) throw new LinearError("invalid CSR dimensions, offsets or columns");
  }
  for (let k = 0; k < j.length; k++) {
    if (j[k] >= cols) throw new LinearError("invalid CSR dimensions, offsets or columns");
  }
}
function linRows(rows, cols, fill) {
  const offsets = [0], columns = [], values = [];
  const pushRow = pairs => {
    pairs.sort((a, b) => a[0] - b[0]);
    let k = 0;
    while (k < pairs.length) {
      const c = pairs[k][0];
      if (c >= cols) throw new LinearError("column outside sparse matrix");
      let sum = 0;
      while (k < pairs.length && pairs[k][0] === c) { sum = linFinite(sum + pairs[k][1]); k++; }
      if (sum !== 0) { columns.push(c); values.push(sum); }
    }
    if (values.length > LINEAR_NNZ) throw new LinearError("sparse entry limit exceeded");
    offsets.push(values.length);
  };
  for (let i = 0; i < rows; i++) {
    const row = [];
    fill(i, row);
    pushRow(row);
  }
  return { rows, cols, offsets, columns, values };
}
function linAssembleSparse(rows, cols, idx, colsIn, valsIn, isCoo) {
  if (colsIn.length !== valsIn.length) throw new LinearError("sparse value count mismatch");
  if (isCoo) {
    if (idx.length !== colsIn.length) throw new LinearError("COO length mismatch");
    const buckets = Array.from({ length: rows }, () => []);
    for (let k = 0; k < idx.length; k++) {
      const r = idx[k];
      if (r >= rows) throw new LinearError("row outside sparse matrix");
      buckets[r].push([colsIn[k], valsIn[k]]);
    }
    return linRows(rows, cols, (i, row) => { for (const pair of buckets[i]) row.push(pair); });
  }
  linValidateCsr(rows, cols, idx, colsIn, valsIn);
  return linRows(rows, cols, (i, row) => {
    for (let k = idx[i]; k < idx[i + 1]; k++) row.push([colsIn[k], valsIn[k]]);
  });
}
function linReadCsr(partsTuple) {
  const f = partsTuple.fields;
  const rows = linearDimension(f[0]), cols = linearDimension(f[1]);
  const offsets = linearIndices(f[2], LINEAR_N + 1);
  const columns = linearIndices(f[3], LINEAR_NNZ);
  const values = linearValues(f[4], LINEAR_NNZ);
  linValidateCsr(rows, cols, offsets, columns, values);
  for (let i = 0; i < rows; i++) {
    for (let k = offsets[i]; k + 1 < offsets[i + 1]; k++) {
      if (columns[k] >= columns[k + 1])
        throw new LinearError("expected canonical CSR, construct with sparse.csr or coo");
    }
  }
  return { rows, cols, offsets, columns, values };
}
function linEntry(a, i, j) {
  let lo = a.offsets[i], hi = a.offsets[i + 1] - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const c = a.columns[mid];
    if (c === j) return a.values[mid];
    if (c < j) lo = mid + 1; else hi = mid - 1;
  }
  return 0;
}
function linSpmv(a, x, out) {
  if (a.cols !== x.length || a.rows !== out.length) throw new LinearError("matrix/vector size mismatch");
  for (let i = 0; i < a.rows; i++) {
    let s = 0;
    for (let k = a.offsets[i]; k < a.offsets[i + 1]; k++) s += a.values[k] * x[a.columns[k]];
    out[i] = linFinite(s);
  }
}
function linDot(a, b) {
  let s = 0;
  for (let i = 0; i < a.length; i++) s += a[i] * b[i];
  return linFinite(s);
}
function linNorm(x) {
  let scale = 0;
  for (let i = 0; i < x.length; i++) scale = Math.max(scale, Math.abs(x[i]));
  if (scale === 0) return 0;
  let s = 0;
  for (let i = 0; i < x.length; i++) { const t = x[i] / scale; s += t * t; }
  return linFinite(scale * Math.sqrt(s));
}
function linMean(x) {
  let sum = 0, corr = 0;
  for (let i = 0; i < x.length; i++) {
    const y = x[i] - corr, next = linFinite(sum + y);
    corr = (next - sum) - y;
    sum = next;
  }
  return sum / x.length;
}
function linProject(x) {
  const m = linMean(x);
  for (let i = 0; i < x.length; i++) x[i] = linFinite(x[i] - m);
}
function linSymmetric(a) {
  for (let i = 0; i < a.rows; i++) {
    for (let k = a.offsets[i]; k < a.offsets[i + 1]; k++) {
      const j = a.columns[k];
      if (j === i) continue;
      const x = a.values[k], y = linEntry(a, j, i);
      if (Math.abs(x - y) > 1e-12 * Math.max(Math.abs(x), Math.abs(y)))
        throw new LinearError("expected symmetric matrix");
    }
  }
}
function linBuildPrecond(a, mode, method) {
  const isCg = method !== "bicgstab";
  if (a.rows !== a.cols) throw new LinearError("expected square sparse matrix");
  if (isCg || mode === 2) linSymmetric(a);
  const diag = new Array(a.cols);
  for (let i = 0; i < a.cols; i++) diag[i] = linEntry(a, i, i);
  if (method === "mean_zero_cg" && a.cols === 1) diag[0] = 1;
  if (isCg && diag.some(x => x <= 0)) throw new LinearError("CG requires positive definite input");
  if (mode === 0) return { kind: 0 };
  if (mode === 1) {
    if (diag.includes(0)) throw new LinearError("zero Jacobi diagonal");
    return { kind: 1, diag };
  }
  if (mode === 2) {
    if (method === "mean_zero_cg") diag[0] = linFinite(2 * diag[0]);
    const offsets = [0], cols = [], vals = [];
    let work = 0;
    for (let i = 0; i < a.cols; i++) {
      const rowStart = cols.length;
      let d = diag[i];
      for (let k = a.offsets[i]; k < a.offsets[i + 1]; k++) {
        const j = a.columns[k];
        if (j >= i) break;
        let v = a.values[k];
        const prevStart = offsets[j], prevEnd = offsets[j + 1];
        work += (cols.length - rowStart) + (prevEnd - prevStart);
        if (work > LINEAR_WORK) throw new LinearError("IC(0) work limit exceeded");
        let p = rowStart, q = prevStart;
        const rowEnd = cols.length;
        while (p < rowEnd && q < prevEnd) {
          const l = cols[p], r = cols[q];
          if (l === r) v -= vals[p] * vals[q];
          if (l <= r) p++;
          if (r <= l) q++;
        }
        v = linFinite(v / diag[j]);
        d -= v * v;
        cols.push(j); vals.push(v);
      }
      if (d <= 0) throw new LinearError("nonpositive incomplete Cholesky pivot");
      diag[i] = linFinite(Math.sqrt(d));
      offsets.push(cols.length);
    }
    return { kind: 2, offsets, cols, vals, diag };
  }
  throw new LinearError("unknown preconditioner");
}
function linApplyPrecond(pc, r, z) {
  if (pc.kind === 0) { for (let i = 0; i < r.length; i++) z[i] = r[i]; return; }
  if (pc.kind === 1) { for (let i = 0; i < r.length; i++) z[i] = linFinite(r[i] / pc.diag[i]); return; }
  for (let i = 0; i < r.length; i++) {
    let x = r[i];
    for (let k = pc.offsets[i]; k < pc.offsets[i + 1]; k++) x -= pc.vals[k] * z[pc.cols[k]];
    z[i] = linFinite(x / pc.diag[i]);
  }
  for (let i = r.length - 1; i >= 0; i--) {
    const zi = linFinite(z[i] / pc.diag[i]);
    z[i] = zi;
    for (let k = pc.offsets[i]; k < pc.offsets[i + 1]; k++) z[pc.cols[k]] -= pc.vals[k] * zi;
  }
}
function linBanded(lower, upper, aIn, bIn) {
  const a = aIn.slice(), b = bIn.slice(), n = b.length;
  if (n === 0 || lower >= n || upper >= n) throw new LinearError("invalid bandwidth");
  const width = lower + upper + 1;
  if (n * width !== a.length || a.length * (upper + 1) > LINEAR_WORK)
    throw new LinearError("invalid or excessive band storage");
  const at = (i, j) => i * width + lower + j - i;
  for (let i = 0; i < n; i++) {
    const pivot = a[at(i, i)], end = Math.min(i + upper + 1, n);
    let scale = 0;
    for (let j = i; j < end; j++) scale = Math.max(scale, Math.abs(a[at(i, j)]));
    if (Math.abs(pivot) <= Number.EPSILON * scale)
      throw new LinearError("unsafe band pivot, use a pivoted solve");
    const jEnd = Math.min(i + lower + 1, n);
    for (let j = i + 1; j < jEnd; j++) {
      const mult = linFinite(a[at(j, i)] / pivot);
      for (let k = i + 1; k < end; k++) {
        const t = at(j, k);
        a[t] = linFinite(a[t] - mult * a[at(i, k)]);
      }
      b[j] = linFinite(b[j] - mult * b[i]);
    }
  }
  for (let i = n - 1; i >= 0; i--) {
    let x = b[i], end = Math.min(i + upper + 1, n);
    for (let j = i + 1; j < end; j++) x -= a[at(i, j)] * b[j];
    b[i] = linFinite(x / a[at(i, i)]);
  }
  return b;
}
function linSolver(a, tol, maxIter, mode, method) {
  if (!(0 < tol && tol < 1) || maxIter < 1 || maxIter > 1000000)
    throw new LinearError("invalid relative tolerance or iteration limit");
  const pc = linBuildPrecond(a, mode, method);
  let remaining = Math.floor(LINEAR_WORK / (a.cols + a.values.length));
  const step = () => { if (--remaining < 0) throw new LinearError("sparse work limit exceeded"); };
  return (b, x = new Array(a.cols).fill(0)) => linIterate(a, b, x, tol, maxIter, method, pc, step);
}
function linIterate(a, b, x, tol, maxIter, method, pc, step) {
  if (b.length !== a.cols) throw new LinearError("right-hand side size mismatch");
  const n = b.length, length = linNorm(b);
  if (length === 0) return { x: new Array(n).fill(0), iterations: 0, relative: 0 };
  if (method === "mean_zero_cg" && Math.abs(linMean(b)) * Math.sqrt(n) > 1e-12 * length)
    throw new LinearError("Poisson source plus boundary load must have zero mean");
  const residual = (x, out) => {
    linSpmv(a, x, out);
    for (let i = 0; i < n; i++) out[i] = linFinite(b[i] - out[i]);
    return linNorm(out);
  };
  const r = new Array(n).fill(0);
  const initRel = residual(x, r) / length;
  if (initRel <= tol) return { x, iterations: 0, relative: initRel };
  if (method !== "bicgstab") {
    const p = new Array(n).fill(0), ap = new Array(n).fill(0), z = new Array(n).fill(0);
    let prev = null;
    for (let iter = 1; iter <= maxIter; iter++) {
      step();
      if (method === "mean_zero_cg") linProject(r);
      linApplyPrecond(pc, r, z);
      if (method === "mean_zero_cg") linProject(z);
      const rho = linDot(r, z);
      if (rho <= 0) throw new LinearError("CG breakdown");
      if (prev !== null) {
        const beta = rho / prev;
        for (let i = 0; i < n; i++) p[i] = z[i] + beta * p[i];
      } else {
        for (let i = 0; i < n; i++) p[i] = z[i];
      }
      linSpmv(a, p, ap);
      const curv = linDot(p, ap);
      if (curv <= 0) throw new LinearError("nonpositive CG curvature");
      const alpha = linFinite(rho / curv);
      for (let i = 0; i < n; i++) {
        x[i] = linFinite(x[i] + alpha * p[i]);
        r[i] = linFinite(r[i] - alpha * ap[i]);
      }
      prev = rho;
      if (linNorm(r) / length <= tol) {
        if (method === "mean_zero_cg") linProject(x);
        const rel = residual(x, r) / length;
        if (rel <= tol) return { x, iterations: iter, relative: rel };
        prev = null;
      }
    }
    throw new LinearError("CG iteration limit reached");
  }
  const shadow = r.slice(), p = new Array(n).fill(0), v = new Array(n).fill(0);
  const z = new Array(n).fill(0), t = new Array(n).fill(0), work = new Array(n).fill(0);
  let last = 1, alpha = 1, omega = 1;
  for (let iter = 1; iter <= maxIter; iter++) {
    step();
    const rho = linDot(shadow, r);
    if (rho === 0 || omega === 0) throw new LinearError("BiCGSTAB breakdown");
    const beta = linFinite((rho / last) * (alpha / omega));
    for (let i = 0; i < n; i++) p[i] = r[i] + beta * (p[i] - omega * v[i]);
    linApplyPrecond(pc, p, z);
    linSpmv(a, z, v);
    alpha = linFinite(rho / linDot(shadow, v));
    for (let i = 0; i < n; i++) {
      x[i] = linFinite(x[i] + alpha * z[i]);
      r[i] = linFinite(r[i] - alpha * v[i]);
    }
    if (linNorm(r) / length <= tol) {
      const rel = residual(x, work) / length;
      if (rel <= tol) return { x, iterations: iter, relative: rel };
    }
    linApplyPrecond(pc, r, z);
    linSpmv(a, z, t);
    omega = linFinite(linDot(t, r) / linDot(t, t));
    for (let i = 0; i < n; i++) {
      x[i] = linFinite(x[i] + omega * z[i]);
      r[i] = linFinite(r[i] - omega * t[i]);
    }
    if (linNorm(r) / length <= tol) {
      const rel = residual(x, work) / length;
      if (rel <= tol) return { x, iterations: iter, relative: rel };
    }
    last = rho;
  }
  throw new LinearError("BiCGSTAB iteration limit reached");
}
// Cell-centred -Laplacian and boundary load (standard/evolution.rs).
// Canonicalise duplicate neighbours, including periodic two-cell axes.
function linLaplacian(args) {
  const dims = linearIndices(args[0], 3), h = linearValues(args[1], 3);
  const modes = linearIndices(args[2], 6), g = linearValues(args[3], 6);
  const rank = dims.length;
  if (!rank || h.length !== rank || modes.length !== 2 * rank || g.length !== 2 * rank)
    throw new LinearError("expected two boundary faces per axis");
  let cells = 1;
  const weights = dims.map((n, axis) => {
    cells *= n;
    if (!n || cells > LINEAR_N) throw new LinearError(`expected 1..${LINEAR_N} grid cells`);
    const lo = modes[2 * axis], hi = modes[2 * axis + 1];
    if (lo > 2 || hi > 2 || (lo === 2) !== (hi === 2))
      throw new LinearError("periodic faces must come in pairs");
    const w = linFinite((1 / h[axis]) ** 2);
    if (h[axis] <= 0 || !w) throw new LinearError("invalid cell spacing");
    return w;
  });
  const load = new Array(cells).fill(0);
  const a = linRows(cells, cells, (i, row) => {
    let stride = 1, diagonal = 0;
    for (let axis = 0; axis < rank; axis++) {
      const n = dims[axis], w = weights[axis];
      if (n === 1 && modes[2 * axis] === 2) continue;
      const k = Math.floor(i / stride) % n;
      for (let side = 0; side < 2; side++) {
        const face = 2 * axis + side;
        if (side ? k + 1 < n : k > 0) {
          row.push([side ? i + stride : i - stride, -w]);
          diagonal += w;
        } else if (modes[face] === 0) {
          diagonal += 2 * w;
          load[i] = linFinite(load[i] + 2 * w * g[face]);
        } else if (modes[face] === 1) {
          load[i] = linFinite(load[i] + g[face] / h[axis]);
        } else {
          const shift = (n - 1) * stride;
          row.push([side ? i - shift : i + shift, -w]);
          diagonal += w;
        }
      }
      stride *= n;
    }
    row.push([i, diagonal]);
  });
  return [a.offsets.map(BigInt), a.columns.map(BigInt), a.values, load];
}

function linEvolve(args) {
  const k = linFinite(args[3]), dt = linFinite(args[4]), steps = linearIndex(args[5]);
  const implicit = args[6], tol = linFinite(args[7]), limit = linearIndex(args[8]), mode = Number(args[9]);
  const a = linReadCsr(args[0]), load = linearValues(args[1], LINEAR_N);
  let u = linearValues(args[2], LINEAR_N);
  const n = u.length;
  if (n !== a.rows || n !== a.cols || load.length !== n) throw new LinearError("field size mismatch");
  if (k < 0 || dt <= 0 || steps > 1000000 || steps * (n + a.values.length) > LINEAR_WORK)
    throw new LinearError("invalid or excessive diffusion steps");
  const scale = linFinite(k * dt);
  if (steps === 0 || !scale) return u;
  const rhs = new Array(n).fill(0);
  if (!implicit) {
    for (let i = 0; i < n; i++) {
      let bound = 0;
      for (let j = a.offsets[i]; j < a.offsets[i + 1]; j++) bound += Math.abs(a.values[j]);
      if (scale * bound > 2 + 1e-14) throw new LinearError("explicit step exceeds stability bound");
    }
    for (let step = 0; step < steps; step++) {
      linSpmv(a, u, rhs);
      for (let i = 0; i < n; i++) u[i] = linFinite(u[i] + scale * (load[i] - rhs[i]));
    }
    return u;
  }
  const left = linRows(n, n, (i, row) => {
    for (let j = a.offsets[i]; j < a.offsets[i + 1]; j++) row.push([a.columns[j], scale * 0.5 * a.values[j]]);
    row.push([i, 1]);
  });
  // Keep the same preconditioner and remaining work across all time steps.
  const solveStep = linSolver(left, tol, limit, mode, "cg");
  for (let step = 0; step < steps; step++) {
    linSpmv(a, u, rhs);
    for (let i = 0; i < n; i++) rhs[i] = linFinite(u[i] + scale * (load[i] - 0.5 * rhs[i]));
    u = solveStep(rhs, u).x;
  }
  return u;
}

function linearRun(name, args, span) {
  if (name === "Linear.laplacian") {
    const parts = linLaplacian(args).map(xs => array(xs, span));
    return variant("Ok", [variant("@tuple", parts, span)], span);
  }
  if (name === "Linear.evolve") return variant("Ok", [array(linEvolve(args), span)], span);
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
  if (name === "Linear.eig") {
    const n = linearDimension(args[0]);
    const a = linearValues(args[1], LINEAR_N);
    if (n * n !== a.length) throw new LinearError("invalid matrix dimensions");
    const out = linalgEig(a, n, args[2]);
    if (typeof out === "string") return variant("Err", [out], span);
    return variant("Ok", [variant("@tuple", out.map(xs => array(xs, span)), span)], span);
  }
  if (name === "Linear.csr" || name === "Linear.coo") {
    const rows = linearDimension(args[0]), cols = linearDimension(args[1]);
    const idx = linearIndices(args[2], LINEAR_NNZ);
    const colArr = linearIndices(args[3], LINEAR_NNZ);
    const valArr = linearValues(args[4], LINEAR_NNZ);
    const a = linAssembleSparse(rows, cols, idx, colArr, valArr, name === "Linear.coo");
    return variant("Ok", [variant("@tuple", [
      array(a.offsets.map(BigInt), span),
      array(a.columns.map(BigInt), span),
      array(a.values, span),
    ], span)], span);
  }
  if (name === "Linear.spmv") {
    const a = linReadCsr(args[0]);
    const x = linearValues(args[1], LINEAR_N);
    const y = new Array(a.rows).fill(0);
    linSpmv(a, x, y);
    return variant("Ok", [array(y, span)], span);
  }
  if (name === "Linear.tridiagonal") {
    const lo = linearValues(args[0], LINEAR_N);
    const diag = linearValues(args[1], LINEAR_N);
    const up = linearValues(args[2], LINEAR_N);
    const b = linearValues(args[3], LINEAR_N);
    const n = b.length;
    if (diag.length !== n || lo.length + 1 !== n || up.length + 1 !== n)
      throw new LinearError("expected tridiagonal lengths n-1,n,n-1 and n");
    if (n === 1) return variant("Ok", [array(linBanded(0, 0, diag, b), span)], span);
    const bands = new Array(3 * n).fill(0);
    for (let i = 0; i < n; i++) {
      if (i > 0) bands[3 * i] = lo[i - 1];
      bands[3 * i + 1] = diag[i];
      if (i + 1 < n) bands[3 * i + 2] = up[i];
    }
    return variant("Ok", [array(linBanded(1, 1, bands, b), span)], span);
  }
  if (name === "Linear.banded") {
    const lower = linearIndex(args[0]), upper = linearIndex(args[1]);
    const bands = linearValues(args[2], LINEAR_NNZ);
    const b = linearValues(args[3], LINEAR_N);
    return variant("Ok", [array(linBanded(lower, upper, bands, b), span)], span);
  }
  if (name === "Linear.cg" || name === "Linear.mean_zero_cg" || name === "Linear.bicgstab") {
    const a = linReadCsr(args[0]);
    const tol = linFinite(args[2]);
    const maxIter = linearIndex(args[3]);
    const mode = Number(args[4]);
    const method = name === "Linear.cg" ? "cg" : name === "Linear.mean_zero_cg" ? "mean_zero_cg" : "bicgstab";
    const solve = linSolver(a, tol, maxIter, mode, method);
    const s = solve(linearValues(args[1], LINEAR_N));
    return variant("Ok", [variant("@tuple", [array(s.x, span), BigInt(s.iterations), s.relative], span)], span);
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

// linear.rs eig: balancing, Householder Hessenberg reduction, Francis
// double-shift QR to real Schur form and Schur back substitution, in the
// interpreter's order of operations so that the floats agree.
function linalgCdiv(a, b, c, d) {
  if (Math.abs(c) >= Math.abs(d)) {
    const r = d / c, den = c + d * r;
    return [(a + b * r) / den, (b - a * r) / den];
  }
  const r = c / d, den = d + c * r;
  return [(a * r + b) / den, (b * r - a) / den];
}
function linalgDlanv2(a, b, c, d) {
  if (c === 0) return [1, 0, true];
  if (b === 0) return [0, 1, true];
  if (a === d && (b >= 0) !== (c >= 0)) return [1, 0, false];
  const temp = a - d, p = 0.5 * temp;
  const bcmax = Math.max(Math.abs(b), Math.abs(c));
  const bcmis = Math.min(Math.abs(b), Math.abs(c)) * (b >= 0 ? 1 : -1) * (c >= 0 ? 1 : -1);
  const scale = Math.max(Math.abs(p), bcmax);
  const z = (p / scale) * p + (bcmax / scale) * bcmis;
  if (z >= 4 * Number.EPSILON) {
    const root = Math.sqrt(scale) * Math.sqrt(z);
    const z1 = p + (p >= 0 ? root : -root);
    const tau = fmHypot(c, z1);
    return [z1 / tau, c / tau, true];
  }
  const sigma = b + c;
  const tau = fmHypot(sigma, temp);
  let cs = Math.sqrt(0.5 * (1 + Math.abs(sigma) / tau));
  let sn = -(p / (tau * cs)) * (sigma >= 0 ? 1 : -1);
  const aa = a * cs + b * sn, bb = -a * sn + b * cs;
  const cc = c * cs + d * sn, dd = -c * sn + d * cs;
  const b1 = bb * cs + dd * sn, c1 = -aa * sn + cc * cs;
  if (c1 !== 0 && (b1 === 0 || (b1 > 0) === (c1 > 0))) {
    let cs2, sn2;
    if (b1 === 0) [cs2, sn2] = [0, 1];
    else {
      const ab = Math.abs(b1), ac = Math.abs(c1), denom = Math.sqrt(ab + ac);
      [cs2, sn2] = [Math.sqrt(ab) / denom, Math.sqrt(ac) / denom * (b1 >= 0 ? 1 : -1)];
    }
    const ncs = cs * cs2 - sn * sn2, nsn = sn * cs2 + cs * sn2;
    return [ncs, nsn, true];
  }
  return [cs, sn, c1 === 0];
}
function linalgGivensSchur(h, q, n, lo, hi, cs, sn) {
  for (let j = lo; j < n; j++) {
    const x = h[lo * n + j], y = h[hi * n + j];
    h[lo * n + j] = cs * x + sn * y;
    h[hi * n + j] = -sn * x + cs * y;
  }
  for (let i = 0; i <= hi; i++) {
    const x = h[i * n + lo], y = h[i * n + hi];
    h[i * n + lo] = cs * x + sn * y;
    h[i * n + hi] = -sn * x + cs * y;
  }
  if (q) {
    for (let i = 0; i < n; i++) {
      const x = q[i * n + lo], y = q[i * n + hi];
      q[i * n + lo] = cs * x + sn * y;
      q[i * n + hi] = -sn * x + cs * y;
    }
  }
}
function linalgEig(values, n, vectors) {
  if (n === 0 || values.length !== n * n) return "expected a square matrix";
  if (!values.every(Number.isFinite)) return LINALG_NONFINITE;
  if (n === 1) return [[values[0]], [0], vectors ? [1] : [], vectors ? [0] : []];
  const maxAbs = values.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
  if (maxAbs === 0) {
    return [Array(n).fill(0), Array(n).fill(0), vectors ? linalgIdentity(n) : [], vectors ? Array(n * n).fill(0) : []];
  }
  const h = values.map(v => v / maxAbs);
  const bal = Array(n).fill(1);
  for (let sweep = 0; sweep < 64; sweep++) {
    let changed = false;
    for (let i = 0; i < n; i++) {
      let c = 0, r = 0;
      for (let j = 0; j < n; j++) {
        if (i !== j) {
          c += Math.abs(h[j * n + i]);
          r += Math.abs(h[i * n + j]);
        }
      }
      if (c === 0 || r === 0) continue;
      let g = r * 0.5, f = 1;
      const s = c + r;
      while (c < g && f < 2 ** 256 && c < 2 ** 512) { f *= 2; c *= 4; }
      g = r * 2;
      while (c >= g && f > 2 ** -256 && c > 2 ** -512) { f *= 0.5; c *= 0.25; }
      const next = bal[i] * f;
      if ((c + r) / f < 0.95 * s && Number.isFinite(next) && next > 2 ** -512 && next < 2 ** 512) {
        changed = true;
        const inv = 1 / f;
        bal[i] = next;
        for (let j = 0; j < n; j++) {
          if (j !== i) {
            h[i * n + j] *= inv;
            h[j * n + i] *= f;
          }
        }
      }
    }
    if (!changed) break;
  }
  const q = vectors ? linalgIdentity(n) : null;
  const work = Array(n).fill(0);
  for (let k = 0; k + 2 < n; k++) {
    const m = n - k - 1;
    let colNorm = 0, colMax = 0;
    for (let i = k + 1; i < n; i++) colMax = Math.max(colMax, Math.abs(h[i * n + k]));
    if (colMax === 0) continue;
    for (let i = k + 1; i < n; i++) {
      const s = h[i * n + k] / colMax;
      colNorm += s * s;
    }
    const sigma = colMax * Math.sqrt(colNorm);
    if (sigma === 0) continue;
    const x0 = h[(k + 1) * n + k];
    const u0 = x0 + (x0 >= 0 ? 1 : -1) * sigma;
    work[0] = 1;
    let vSq = 1;
    for (let i = 1; i < m; i++) {
      const vi = h[(k + 1 + i) * n + k] / u0;
      work[i] = vi;
      vSq += vi * vi;
    }
    const beta = 2 / vSq;
    for (let j = k; j < n; j++) {
      let acc = 0;
      for (let i = 0; i < m; i++) acc += work[i] * h[(k + 1 + i) * n + j];
      const factor = beta * acc;
      for (let i = 0; i < m; i++) h[(k + 1 + i) * n + j] -= factor * work[i];
    }
    for (let i = k + 2; i < n; i++) h[i * n + k] = 0;
    for (const target of q ? [h, q] : [h]) {
      for (let i = 0; i < n; i++) {
        const row = i * n + (k + 1);
        let acc = 0;
        for (let j = 0; j < m; j++) acc += target[row + j] * work[j];
        const factor = beta * acc;
        for (let j = 0; j < m; j++) target[row + j] -= factor * work[j];
      }
    }
  }
  const normH = Math.max(h.reduce((a, v) => a + Math.abs(v), 0), 1);
  let hi = n - 1, sinceDeflate = 0, total = 0;
  const maxIter = 60 * Math.max(n, 10);
  while (hi > 0) {
    let lo = 0;
    for (let l = hi; l >= 1; l--) {
      let s = Math.abs(h[(l - 1) * n + (l - 1)]) + Math.abs(h[l * n + l]);
      if (s === 0) s = normH;
      if (Math.abs(h[l * n + (l - 1)]) <= Number.EPSILON * s) {
        h[l * n + (l - 1)] = 0;
        lo = l;
        break;
      }
    }
    if (lo === hi) {
      hi -= 1;
      sinceDeflate = 0;
      continue;
    }
    if (lo === hi - 1) {
      const [cs, sn, real] = linalgDlanv2(h[lo * n + lo], h[lo * n + hi], h[hi * n + lo], h[hi * n + hi]);
      if (sn !== 0 || cs !== 1) linalgGivensSchur(h, q, n, lo, hi, cs, sn);
      if (real) h[hi * n + lo] = 0;
      else {
        const mid = 0.5 * (h[lo * n + lo] + h[hi * n + hi]);
        h[lo * n + lo] = mid;
        h[hi * n + hi] = mid;
      }
      if (lo === 0) break;
      hi = lo - 1;
      sinceDeflate = 0;
      continue;
    }
    total += 1;
    sinceDeflate += 1;
    if (total > maxIter) return "QR eigenvalue iteration did not converge";
    let s, t;
    if (sinceDeflate % 10 === 0) {
      const w = Math.abs(h[hi * n + (hi - 1)]) + Math.abs(h[(hi - 1) * n + (hi - 2)]);
      const [c1, c2] = Math.floor(sinceDeflate / 10) % 2 === 1 ? [0.75, -0.4375] : [0.964, -0.371];
      const diag = c1 * w + h[hi * n + hi];
      [s, t] = [2 * diag, diag * diag - c2 * w * w];
    } else {
      const a = h[(hi - 1) * n + (hi - 1)], b = h[(hi - 1) * n + hi];
      const c = h[hi * n + (hi - 1)], d = h[hi * n + hi];
      [s, t] = [a + d, a * d - b * c];
    }
    let m = hi - 2, p, qv, rv;
    for (;;) {
      const hmm = h[m * n + m], hm1m = h[(m + 1) * n + m], hmm1 = h[m * n + (m + 1)];
      const hm1m1 = h[(m + 1) * n + (m + 1)], hm2m1 = h[(m + 2) * n + (m + 1)];
      p = hmm * (hmm - s) + t + hmm1 * hm1m;
      qv = hm1m * (hmm + hm1m1 - s);
      rv = hm1m * hm2m1;
      const sc = Math.abs(p) + Math.abs(qv) + Math.abs(rv);
      if (sc !== 0) {
        p /= sc;
        qv /= sc;
        rv /= sc;
      }
      if (m === lo) break;
      const lhs = Math.abs(h[m * n + (m - 1)]) * (Math.abs(qv) + Math.abs(rv));
      const rhs = Number.EPSILON * Math.abs(p)
        * (Math.abs(h[(m - 1) * n + (m - 1)]) + Math.abs(hmm) + Math.abs(hm1m1));
      if (lhs <= rhs) break;
      m -= 1;
    }
    for (let i = m + 2; i <= hi; i++) {
      h[i * n + (i - 2)] = 0;
      if (i > m + 2) h[i * n + (i - 3)] = 0;
    }
    for (let k = m; k < hi; k++) {
      const notLast = k !== hi - 1;
      if (k > m) {
        p = h[k * n + (k - 1)];
        qv = h[(k + 1) * n + (k - 1)];
        rv = notLast ? h[(k + 2) * n + (k - 1)] : 0;
      }
      const x = Math.abs(p) + Math.abs(qv) + Math.abs(rv);
      if (x === 0) continue;
      p /= x;
      qv /= x;
      rv /= x;
      let sNorm = Math.sqrt(p * p + qv * qv + rv * rv);
      if (p < 0) sNorm = -sNorm;
      if (k > m) {
        h[k * n + (k - 1)] = -sNorm * x;
        h[(k + 1) * n + (k - 1)] = 0;
        if (notLast) h[(k + 2) * n + (k - 1)] = 0;
      } else if (lo !== m) {
        h[k * n + (k - 1)] = -h[k * n + (k - 1)];
      }
      p += sNorm;
      const vp = p / sNorm, vq = qv / sNorm, vr = rv / sNorm;
      const qq = qv / p, rr = rv / p;
      for (let j = k; j < n; j++) {
        let tv = h[k * n + j] + qq * h[(k + 1) * n + j];
        if (notLast) {
          tv += rr * h[(k + 2) * n + j];
          h[(k + 2) * n + j] -= tv * vr;
        }
        h[k * n + j] -= tv * vp;
        h[(k + 1) * n + j] -= tv * vq;
      }
      const rEnd = Math.min(k + 3, hi);
      for (const [target, rows] of q ? [[h, rEnd + 1], [q, n]] : [[h, rEnd + 1]]) {
        for (let i = 0; i < rows; i++) {
          let tv = vp * target[i * n + k] + vq * target[i * n + (k + 1)];
          if (notLast) {
            tv += vr * target[i * n + (k + 2)];
            target[i * n + (k + 2)] -= tv * rr;
          }
          target[i * n + k] -= tv;
          target[i * n + (k + 1)] -= tv * qq;
        }
      }
    }
  }
  const valsRe = Array(n).fill(0), valsIm = Array(n).fill(0), pair = Array(n).fill(false);
  for (let idx = 0; idx < n;) {
    if (idx + 1 < n && h[(idx + 1) * n + idx] !== 0) {
      const a = h[idx * n + idx], b = h[idx * n + (idx + 1)];
      const c = h[(idx + 1) * n + idx], d = h[(idx + 1) * n + (idx + 1)];
      const mu = 0.5 * (a + d);
      const disc = 0.25 * (a - d) * (a - d) + b * c;
      if (disc < 0) {
        const nu = Math.sqrt(-disc);
        valsRe[idx] = mu;
        valsIm[idx] = nu;
        valsRe[idx + 1] = mu;
        valsIm[idx + 1] = -nu;
        pair[idx] = true;
      } else {
        const [cs, sn] = linalgDlanv2(a, b, c, d);
        if (sn !== 0 || cs !== 1) linalgGivensSchur(h, q, n, idx, idx + 1, cs, sn);
        h[(idx + 1) * n + idx] = 0;
        valsRe[idx] = h[idx * n + idx];
        valsIm[idx] = 0;
        valsRe[idx + 1] = h[(idx + 1) * n + (idx + 1)];
        valsIm[idx + 1] = 0;
      }
      idx += 2;
    } else {
      valsRe[idx] = h[idx * n + idx];
      valsIm[idx] = 0;
      idx += 1;
    }
  }
  const vecsRe = vectors ? Array(n * n).fill(0) : [];
  const vecsIm = vectors ? Array(n * n).fill(0) : [];
  if (vectors) linalgEigVectors(h, q, n, bal, normH, valsRe, valsIm, pair, vecsRe, vecsIm);
  for (let i = 0; i < n; i++) {
    valsRe[i] *= maxAbs;
    valsIm[i] *= maxAbs;
    if (!Number.isFinite(valsRe[i]) || !Number.isFinite(valsIm[i])) return LINALG_NONFINITE;
  }
  const order = Array.from({ length: n }, (_, i) => i);
  order.sort((i, j) => linalgOrder(fmHypot(valsRe[j], valsIm[j]), fmHypot(valsRe[i], valsIm[i]))
    || linalgOrder(valsRe[j], valsRe[i]) || linalgOrder(valsIm[j], valsIm[i]));
  const outRe = order.map(i => valsRe[i]), outIm = order.map(i => valsIm[i]);
  const outVre = vectors ? order.flatMap(i => vecsRe.slice(i * n, (i + 1) * n)) : [];
  const outVim = vectors ? order.flatMap(i => vecsIm.slice(i * n, (i + 1) * n)) : [];
  return [outRe, outIm, outVre, outVim];
}
function linalgEigVectors(h, q, n, bal, normH, valsRe, valsIm, pair, vecsRe, vecsIm) {
  const epsNorm = Math.max(Number.EPSILON * normH, 2.2250738585072014e-308);
  const eps2 = epsNorm * epsNorm;
  const yRe = Array(n).fill(0), yIm = Array(n).fill(0);
  for (let k = 0; k < n;) {
    if (!pair[k]) {
      const lam = valsRe[k];
      yRe.fill(0);
      yRe[k] = 1;
      for (let i = k; i > 0;) {
        i -= 1;
        if (i > 0 && pair[i - 1]) {
          const m0 = i - 1, m1 = i;
          let r0 = 0, r1 = 0;
          for (let j = m1 + 1; j <= k; j++) {
            r0 -= h[m0 * n + j] * yRe[j];
            r1 -= h[m1 * n + j] * yRe[j];
          }
          const a00 = h[m0 * n + m0] - lam, a01 = h[m0 * n + m1];
          const a10 = h[m1 * n + m0], a11 = h[m1 * n + m1] - lam;
          let det = a00 * a11 - a01 * a10;
          if (Math.abs(det) < eps2) det = det >= 0 ? eps2 : -eps2;
          yRe[m0] = (a11 * r0 - a01 * r1) / det;
          yRe[m1] = (-a10 * r0 + a00 * r1) / det;
          const mx = Math.max(Math.abs(yRe[m0]), Math.abs(yRe[m1]));
          if (mx > 1e100) {
            const inv = 1 / mx;
            for (let j = m0; j <= k; j++) yRe[j] *= inv;
          }
          i = m0;
        } else {
          let rhs = 0;
          for (let j = i + 1; j <= k; j++) rhs -= h[i * n + j] * yRe[j];
          let denom = h[i * n + i] - lam;
          if (Math.abs(denom) < epsNorm) denom = epsNorm;
          yRe[i] = rhs / denom;
          if (Math.abs(yRe[i]) > 1e100) {
            const inv = 1 / Math.abs(yRe[i]);
            for (let j = i; j <= k; j++) yRe[j] *= inv;
          }
        }
      }
      const base = k * n;
      for (let r = 0; r < n; r++) {
        let acc = 0;
        for (let j = 0; j <= k; j++) acc += q[r * n + j] * yRe[j];
        vecsRe[base + r] = acc * bal[r];
      }
      const vnorm = linalgNorm(vecsRe.slice(base, base + n));
      if (vnorm > 0) {
        let bestR = 0, bestA = 0;
        for (let r = 0; r < n; r++) {
          const a = Math.abs(vecsRe[base + r]);
          if (a > bestA) {
            bestA = a;
            bestR = r;
          }
        }
        const inv = (vecsRe[base + bestR] < 0 ? -1 : 1) / vnorm;
        for (let r = 0; r < n; r++) vecsRe[base + r] *= inv;
      }
      k += 1;
      continue;
    }
    const mu = valsRe[k], nu = valsIm[k], k1 = k + 1;
    yRe.fill(0);
    yIm.fill(0);
    const b = h[k * n + k1], c = h[k1 * n + k];
    if (Math.abs(b) >= Math.abs(c)) {
      yRe[k] = -b;
      yIm[k] = 0;
      yRe[k1] = h[k * n + k] - mu;
      yIm[k1] = -nu;
    } else {
      yRe[k] = h[k1 * n + k1] - mu;
      yIm[k] = -nu;
      yRe[k1] = -c;
      yIm[k1] = 0;
    }
    for (let i = k; i > 0;) {
      i -= 1;
      if (i > 0 && pair[i - 1]) {
        const m0 = i - 1, m1 = i;
        let r0Re = 0, r0Im = 0, r1Re = 0, r1Im = 0;
        for (let j = m1 + 1; j <= k1; j++) {
          const h0 = h[m0 * n + j], h1 = h[m1 * n + j];
          r0Re -= h0 * yRe[j];
          r0Im -= h0 * yIm[j];
          r1Re -= h1 * yRe[j];
          r1Im -= h1 * yIm[j];
        }
        const a00Re = h[m0 * n + m0] - mu, a00Im = -nu, a01Re = h[m0 * n + m1];
        const a10Re = h[m1 * n + m0], a11Re = h[m1 * n + m1] - mu, a11Im = -nu;
        let detRe = a00Re * a11Re - a00Im * a11Im - a01Re * a10Re;
        let detIm = a00Re * a11Im + a00Im * a11Re;
        if (Math.abs(detRe) + Math.abs(detIm) < eps2) {
          detRe = eps2;
          detIm = 0;
        }
        const n0Re = a11Re * r0Re - a11Im * r0Im - a01Re * r1Re;
        const n0Im = a11Re * r0Im + a11Im * r0Re - a01Re * r1Im;
        const n1Re = -a10Re * r0Re + (a00Re * r1Re - a00Im * r1Im);
        const n1Im = -a10Re * r0Im + (a00Re * r1Im + a00Im * r1Re);
        const [z0Re, z0Im] = linalgCdiv(n0Re, n0Im, detRe, detIm);
        const [z1Re, z1Im] = linalgCdiv(n1Re, n1Im, detRe, detIm);
        yRe[m0] = z0Re;
        yIm[m0] = z0Im;
        yRe[m1] = z1Re;
        yIm[m1] = z1Im;
        const mx = Math.max(Math.abs(z0Re), Math.abs(z0Im), Math.abs(z1Re), Math.abs(z1Im));
        if (mx > 1e100) {
          const inv = 1 / mx;
          for (let j = m0; j <= k1; j++) {
            yRe[j] *= inv;
            yIm[j] *= inv;
          }
        }
        i = m0;
      } else {
        let rhsRe = 0, rhsIm = 0;
        for (let j = i + 1; j <= k1; j++) {
          const hij = h[i * n + j];
          rhsRe -= hij * yRe[j];
          rhsIm -= hij * yIm[j];
        }
        let dRe = h[i * n + i] - mu;
        const dIm = -nu;
        if (Math.abs(dRe) + Math.abs(dIm) < epsNorm) dRe = epsNorm;
        const [ziRe, ziIm] = linalgCdiv(rhsRe, rhsIm, dRe, dIm);
        yRe[i] = ziRe;
        yIm[i] = ziIm;
        const mx = Math.max(Math.abs(ziRe), Math.abs(ziIm));
        if (mx > 1e100) {
          const inv = 1 / mx;
          for (let j = i; j <= k1; j++) {
            yRe[j] *= inv;
            yIm[j] *= inv;
          }
        }
      }
    }
    const base0 = k * n, base1 = k1 * n;
    let maxElem = 0, bestR = 0;
    for (let r = 0; r < n; r++) {
      let ar = 0, ai = 0;
      for (let j = 0; j <= k1; j++) {
        const qrj = q[r * n + j];
        ar += qrj * yRe[j];
        ai += qrj * yIm[j];
      }
      ar *= bal[r];
      ai *= bal[r];
      vecsRe[base0 + r] = ar;
      vecsIm[base0 + r] = ai;
      const mag = fmHypot(ar, ai);
      if (mag > maxElem) {
        maxElem = mag;
        bestR = r;
      }
    }
    if (maxElem > 0) {
      let sumSq = 0;
      for (let r = 0; r < n; r++) {
        const ar = vecsRe[base0 + r] / maxElem, ai = vecsIm[base0 + r] / maxElem;
        sumSq += ar * ar + ai * ai;
      }
      const invNorm = 1 / (maxElem * Math.sqrt(sumSq));
      const br = vecsRe[base0 + bestR], bi = vecsIm[base0 + bestR];
      const bmag = fmHypot(br, bi);
      const pr = (br / bmag) * invNorm, pi = (-bi / bmag) * invNorm;
      for (let r = 0; r < n; r++) {
        const ar = vecsRe[base0 + r], ai = vecsIm[base0 + r];
        const nr = ar * pr - ai * pi, ni = ar * pi + ai * pr;
        vecsRe[base0 + r] = nr;
        vecsIm[base0 + r] = ni;
        vecsRe[base1 + r] = nr;
        vecsIm[base1 + r] = -ni;
      }
    }
    k += 2;
  }
}

export {
  LINEAR_N, LINEAR_NNZ, LINEAR_WORK, LinearError, linFinite, linMean, linNorm, linProject, linReadCsr, linRows,
  linSymmetric, linearIndices, linearOp, linearValues,
};
import { array, variant } from "../wasmgc/values.mjs";
import { rounded, solve, tensor } from "./science.mjs";
import { fmHypot } from "./fmath.mjs";
