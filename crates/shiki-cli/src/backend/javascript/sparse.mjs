// The sparse direct solvers of standard/sparse.rs: orderings, up-looking
// Cholesky, left-looking LU with partial pivoting and the mean-zero solve.
// Every loop keeps the order of the operations there, so that the factors,
// the solutions, the limits and the messages agree with the interpreter.
// linalg.mjs supplies the CSR checks and dense helpers.
const spFail = message => { throw new LinearError(message); };
const spLists = n => Array.from({ length: n }, () => []);

// Sorted neighbours of the graph of A + Aᵀ without its diagonal.
function spAdjacency(a) {
  const adj = spLists(a.cols);
  for (let i = 0; i < a.cols; i++) {
    for (let k = a.offsets[i]; k < a.offsets[i + 1]; k++) {
      const j = a.columns[k];
      if (i !== j) { adj[i].push(j); adj[j].push(i); }
    }
  }
  return adj.map(xs => xs.sort((x, y) => x - y).filter((x, k) => k === 0 || x !== xs[k - 1]));
}

// Reverse Cuthill-McKee from a George-Liu pseudo-peripheral start node.
function spRcm(adj) {
  const n = adj.length, visited = new Uint8Array(n), dist = new Int32Array(n), seen = new Int32Array(n);
  const queue = new Int32Array(n), perm = [];
  let stamp = 0;
  for (let seed = 0; seed < n; seed++) {
    if (visited[seed]) continue;
    let start = seed, best = 0;
    for (let round = 0; round < 6; round++) {
      stamp++;
      seen[start] = stamp;
      dist[start] = 0;
      queue[0] = start;
      let tail = 1, depth = 0, candidate = start, degree = Infinity;
      for (let head = 0; head < tail; head++) {
        const u = queue[head], du = dist[u], size = adj[u].length;
        if (du > depth || (du === depth && (size < degree || (size === degree && u < candidate)))) {
          depth = du;
          candidate = u;
          degree = size;
        }
        for (const v of adj[u]) {
          if (visited[v] || seen[v] === stamp) continue;
          seen[v] = stamp;
          dist[v] = du + 1;
          queue[tail++] = v;
        }
      }
      if (depth <= best) break;
      best = depth;
      start = candidate;
    }
    visited[start] = 1;
    const order = [start];
    for (let head = 0; head < order.length; head++) {
      const next = [];
      for (const v of adj[order[head]]) {
        if (!visited[v]) { visited[v] = 1; next.push(v); }
      }
      next.sort((x, y) => adj[x].length - adj[y].length || x - y);
      for (const v of next) order.push(v);
    }
    for (let k = order.length - 1; k >= 0; k--) perm.push(order[k]);
  }
  return perm;
}

// Minimum degree. The heap holds (degree, node) as degree × n + node.
function spMinDegree(adj) {
  const n = adj.length, eliminated = new Uint8Array(n), heap = [], perm = [];
  const push = key => {
    let i = heap.push(key) - 1;
    for (let up; i > 0 && heap[up = (i - 1) >> 1] > key; i = up) heap[i] = heap[up];
    heap[i] = key;
  };
  const pop = () => {
    const top = heap[0], key = heap.pop(), size = heap.length;
    if (size === 0) return top;
    let i = 0;
    for (let k; (k = 2 * i + 1) < size; i = k) {
      if (k + 1 < size && heap[k + 1] < heap[k]) k++;
      if (heap[k] >= key) break;
      heap[i] = heap[k];
    }
    heap[i] = key;
    return top;
  };
  for (let u = 0; u < n; u++) push(adj[u].length * n + u);
  let work = 0;
  while (heap.length) {
    const key = pop(), u = key % n, degree = (key - u) / n;
    if (eliminated[u] || adj[u].length !== degree) continue;
    if (degree > 512 || work > LINEAR_WORK / 16) {
      // Too much fill: append the remaining nodes by degree.
      const rest = [];
      for (let i = 0; i < n; i++) if (!eliminated[i]) rest.push(i);
      rest.sort((x, y) => adj[x].length - adj[y].length || x - y);
      for (const v of rest) perm.push(v);
      break;
    }
    eliminated[u] = 1;
    perm.push(u);
    const around = adj[u];
    adj[u] = [];
    for (const v of around) {
      if (eliminated[v]) continue;
      const old = adj[v], merged = [];
      work += old.length + around.length + 1;
      let i = 0, j = 0;
      while (i < old.length || j < around.length) {
        const x = i < old.length ? old[i] : n, y = j < around.length ? around[j] : n;
        if (x < n && eliminated[x]) { i++; continue; }
        if (y < n && (y === v || eliminated[y])) { j++; continue; }
        merged.push(Math.min(x, y));
        if (x <= y) i++;
        if (y <= x) j++;
      }
      adj[v] = merged;
      push(merged.length * n + v);
    }
  }
  return perm;
}

function spOrdering(a, mode) {
  if (a.rows !== a.cols) spFail("expected square sparse matrix");
  if (mode === 0n) return Array.from({ length: a.cols }, (_, i) => i);
  if (mode === 1n) return spRcm(spAdjacency(a));
  if (mode === 2n) return spMinDegree(spAdjacency(a));
  return spFail("unknown sparse ordering");
}
function spInverse(perm) {
  const out = new Int32Array(perm.length);
  perm.forEach((old, i) => { out[old] = i; });
  return out;
}
function spCheckPermutation(perm, n) {
  if (perm.length !== n) spFail("sparse permutation length mismatch");
  const seen = new Uint8Array(n);
  for (const p of perm) {
    if (p >= n || seen[p]) spFail("invalid sparse permutation");
    seen[p] = 1;
  }
}

// P A Pᵀ = L Lᵀ, one row of L at a time.
function spCholesky(a, ordering) {
  if (a.rows !== a.cols) spFail("sparse Cholesky requires a square matrix");
  linSymmetric(a);
  const n = a.cols, perm = spOrdering(a, ordering), inverse = spInverse(perm);
  // The upper triangle of P A Pᵀ by columns, and its diagonal.
  const upper = spLists(n), diagonal = new Float64Array(n);
  for (let old = 0; old < n; old++) {
    const i = inverse[old];
    for (let k = a.offsets[old]; k < a.offsets[old + 1]; k++) {
      const j = inverse[a.columns[k]];
      if (i === j) diagonal[i] = a.values[k];
      else if (i < j) upper[j].push([i, a.values[k]]);
    }
  }
  for (const column of upper) column.sort((x, y) => x[0] - y[0]);
  if (diagonal.some(d => d <= 0)) spFail("matrix is not positive definite");
  // The elimination tree (Liu 1990). -1 is no parent.
  const parent = new Int32Array(n).fill(-1), ancestor = new Int32Array(n).fill(-1);
  for (let k = 0; k < n; k++) {
    for (const [i] of upper[k]) {
      for (let r = i; r !== -1 && r < k;) {
        const next = ancestor[r];
        ancestor[r] = k;
        if (next === -1) parent[r] = k;
        r = next;
      }
    }
  }
  const rowsOf = spLists(n), valuesOf = spLists(n), pivots = new Float64Array(n);
  const offsets = [0], columns = [], values = [];
  const x = new Float64Array(n), mark = new Int32Array(n);
  let work = 0;
  for (let k = 0; k < n; k++) {
    const pattern = [], stamp = k + 1;
    for (const [i, value] of upper[k]) {
      x[i] = value;
      for (let r = i; r !== -1 && r < k && mark[r] !== stamp; r = parent[r]) {
        mark[r] = stamp;
        pattern.push(r);
      }
    }
    pattern.sort((p, q) => p - q);
    let d = diagonal[k];
    for (const j of pattern) {
      const entry = linFinite(x[j] / pivots[j]), rows = rowsOf[j], below = valuesOf[j];
      x[j] = 0;
      work += rows.length + 1;
      if (work > LINEAR_WORK) spFail("sparse Cholesky work limit exceeded");
      for (let p = 0; p < rows.length; p++) x[rows[p]] -= below[p] * entry;
      d -= entry * entry;
      if (entry !== 0) {
        rows.push(k);
        below.push(entry);
        columns.push(j);
        values.push(entry);
      }
    }
    if (!Number.isFinite(d) || d <= 0) spFail("matrix is not positive definite");
    pivots[k] = Math.sqrt(d);
    columns.push(k);
    values.push(pivots[k]);
    if (values.length > LINEAR_NNZ) spFail("sparse Cholesky fill-in limit exceeded");
    offsets.push(values.length);
  }
  return { l: { rows: n, cols: n, offsets, columns, values }, perm };
}

function spCholeskySolve(l, perm, b) {
  if (l.rows !== l.cols) spFail("sparse Cholesky factor must be square");
  const n = l.cols;
  spCheckPermutation(perm, n);
  if (b.length !== n) spFail("right-hand side size mismatch");
  const y = perm.map(p => b[p]);
  const { offsets, columns, values } = l;
  for (let i = 0; i < n; i++) {
    const last = offsets[i + 1] - 1;
    if (last < offsets[i] || columns[last] !== i) spFail("expected lower triangular sparse Cholesky factor with diagonal");
    let sum = y[i];
    for (let k = offsets[i]; k < last; k++) sum -= values[k] * y[columns[k]];
    if (values[last] === 0) spFail("singular sparse Cholesky factor");
    y[i] = linFinite(sum / values[last]);
  }
  for (let i = n - 1; i >= 0; i--) {
    const last = offsets[i + 1] - 1, z = linFinite(y[i] / values[last]);
    y[i] = z;
    for (let k = offsets[i]; k < last; k++) y[columns[k]] -= values[k] * z;
  }
  const x = new Array(n);
  for (let i = 0; i < n; i++) x[perm[i]] = linFinite(y[i]);
  return x;
}

// Columns of [row, value] pairs, sorted by row, to CSR.
function spToCsr(n, columnsOf) {
  const offsets = new Array(n + 1).fill(0);
  let total = 0;
  for (const column of columnsOf) for (const [r] of column) { offsets[r + 1]++; total++; }
  if (total > LINEAR_NNZ) spFail("sparse LU fill-in limit exceeded");
  for (let i = 0; i < n; i++) offsets[i + 1] += offsets[i];
  const at = offsets.slice(0, n), columns = new Array(total), values = new Array(total);
  columnsOf.forEach((column, j) => {
    for (const [r, v] of column) { columns[at[r]] = j; values[at[r]++] = v; }
  });
  return { rows: n, cols: n, offsets, columns, values };
}

// Gilbert-Peierls with partial pivoting: P_r A P_c = L U.
function spLu(a, ordering) {
  if (a.rows !== a.cols) spFail("sparse LU requires a square matrix");
  const n = a.cols;
  let largest = 0;
  for (const v of a.values) largest = Math.max(largest, Math.abs(v));
  if (largest === 0) spFail("sparse matrix is singular");
  // As the dense LU of std.linalg: judge a pivot against its row and column.
  const rowScale = new Float64Array(n), columnScale = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    for (let k = a.offsets[i]; k < a.offsets[i + 1]; k++) rowScale[i] = Math.max(rowScale[i], Math.abs(a.values[k]));
  }
  for (let i = 0; i < n; i++) {
    for (let k = a.offsets[i]; k < a.offsets[i + 1]; k++) {
      const c = a.columns[k], ratio = Math.abs(a.values[k]) / rowScale[i];
      if (ratio > columnScale[c]) columnScale[c] = ratio;
    }
  }
  const perm = spOrdering(a, ordering), inverse = spInverse(perm);
  const input = spLists(n);
  for (let old = 0; old < n; old++) {
    for (let k = a.offsets[old]; k < a.offsets[old + 1]; k++) input[inverse[a.columns[k]]].push([inverse[old], a.values[k]]);
  }
  // Entries of L keep their rows of P A Pᵀ until every pivot is known.
  const lower = spLists(n), upper = spLists(n);
  const pivotOf = new Int32Array(n).fill(-1), rowOf = new Int32Array(n);
  const x = new Float64Array(n), inX = new Int32Array(n).fill(-1);
  const mark = new Int32Array(n).fill(-1), step = new Int32Array(n);
  let work = 0, inLower = n, inUpper = 0;
  for (let k = 0; k < n; k++) {
    const touched = [], reach = [], stack = [];
    const touch = r => { if (inX[r] !== k) { inX[r] = k; touched.push(r); } };
    const visit = r => {
      const p = pivotOf[r];
      if (p === -1 || mark[p] === k) return false;
      mark[p] = k;
      step[p] = 0;
      stack.push(p);
      return true;
    };
    for (const [r, v] of input[k]) {
      touch(r);
      x[r] += v;
      // A depth-first search of the finished columns that r reaches.
      visit(r);
      while (stack.length) {
        const top = stack[stack.length - 1], column = lower[top];
        let deeper = false;
        while (!deeper && step[top] < column.length) deeper = visit(column[step[top]++][0]);
        if (!deeper) reach.push(stack.pop());
      }
    }
    for (let i = reach.length - 1; i >= 0; i--) {
      const j = reach[i], xj = x[rowOf[j]];
      if (xj === 0) continue;
      work += lower[j].length + 1;
      if (work > LINEAR_WORK) spFail("sparse LU work limit exceeded");
      for (const [r, v] of lower[j]) {
        touch(r);
        x[r] -= v * xj;
      }
    }
    let row = -1, size = 0;
    for (const r of touched) {
      if (pivotOf[r] !== -1) continue;
      const magnitude = Math.abs(x[r]);
      if (magnitude > size || (magnitude === size && r === k)) { size = magnitude; row = r; }
    }
    if (row === -1 || !Number.isFinite(size) || size <= rowScale[perm[row]] * columnScale[perm[k]] * n * 1e-15)
      spFail("sparse matrix is singular");
    const pivot = x[row];
    pivotOf[row] = k;
    rowOf[k] = row;
    for (const r of touched) {
      const value = x[r];
      x[r] = 0;
      if (r === row) upper[k].push([k, pivot]);
      else if (value === 0) continue;
      else if (pivotOf[r] !== -1) upper[k].push([pivotOf[r], linFinite(value)]);
      else lower[k].push([r, linFinite(value / pivot)]);
    }
    upper[k].sort((p, q) => p[0] - q[0]);
    inUpper += upper[k].length;
    inLower += lower[k].length;
    if (inUpper > LINEAR_NNZ || inLower > LINEAR_NNZ) spFail("sparse LU fill-in limit exceeded");
  }
  const unit = lower.map((column, k) =>
    [[k, 1], ...column.map(([r, v]) => [pivotOf[r], v])].sort((p, q) => p[0] - q[0]));
  return { l: spToCsr(n, unit), u: spToCsr(n, upper), rows: Array.from(rowOf, r => perm[r]), columns: perm };
}

function spLuSolve(l, u, rowPerm, columnPerm, b) {
  if (l.rows !== l.cols || u.rows !== u.cols || l.cols !== u.cols) spFail("sparse LU factors must be square and matching size");
  const n = l.cols;
  spCheckPermutation(rowPerm, n);
  spCheckPermutation(columnPerm, n);
  if (b.length !== n) spFail("right-hand side size mismatch");
  const y = rowPerm.map(p => b[p]);
  for (let i = 0; i < n; i++) {
    const last = l.offsets[i + 1] - 1;
    if (last < l.offsets[i] || l.columns[last] !== i) spFail("expected lower triangular sparse L factor");
    let sum = y[i];
    for (let k = l.offsets[i]; k < last; k++) sum -= l.values[k] * y[l.columns[k]];
    if (l.values[last] === 0) spFail("singular sparse L factor");
    y[i] = linFinite(sum / l.values[last]);
  }
  for (let i = n - 1; i >= 0; i--) {
    const first = u.offsets[i], end = u.offsets[i + 1];
    if (first === end || u.columns[first] !== i) spFail("expected upper triangular sparse U factor");
    let sum = y[i];
    for (let k = first + 1; k < end; k++) sum -= u.values[k] * y[u.columns[k]];
    if (u.values[first] === 0) spFail("singular sparse U factor");
    y[i] = linFinite(sum / u.values[first]);
  }
  const x = new Array(n);
  for (let i = 0; i < n; i++) x[columnPerm[i]] = y[i];
  return x;
}

// A singular operator with a constant null space: pin cell 0, solve for the
// others and subtract the mean.
function spMeanZero(a, b, ordering) {
  if (a.rows !== a.cols) spFail("expected square sparse matrix");
  const n = a.cols;
  if (b.length !== n) spFail("right-hand side size mismatch");
  linSymmetric(a);
  if (ordering < 0n || ordering > 2n) spFail("unknown sparse ordering");
  const length = linNorm(b);
  if (length === 0) return new Array(n).fill(0);
  if (Math.abs(linMean(b)) * Math.sqrt(n) > 1e-12 * length)
    spFail("Poisson source plus boundary load must have zero mean");
  if (n === 1) return [0];
  const rest = linRows(n - 1, n - 1, (i, row) => {
    for (let k = a.offsets[i + 1]; k < a.offsets[i + 2]; k++) {
      if (a.columns[k] > 0) row.push([a.columns[k] - 1, a.values[k]]);
    }
  });
  const { l, perm } = spCholesky(rest, ordering);
  const u = [0].concat(spCholeskySolve(l, perm, b.slice(1)));
  linProject(u);
  return u;
}

function sparseRun(name, args, span) {
  const floats = xs => array(xs, span), ints = xs => array(xs.map(BigInt), span);
  const csr = m => [ints(m.offsets), ints(m.columns), floats(m.values)];
  const tuple = (...parts) => variant("@tuple", parts, span);
  const a = linReadCsr(args[0]);
  switch (name) {
    case "Linear.sparse_ordering": return ints(spOrdering(a, args[1]));
    case "Linear.sparse_cholesky": {
      const { l, perm } = spCholesky(a, args[1]);
      return tuple(...csr(l), ints(perm));
    }
    case "Linear.sparse_cholesky_solve":
      return floats(spCholeskySolve(a, linearIndices(args[1], LINEAR_N), linearValues(args[2], LINEAR_N)));
    case "Linear.sparse_lu": {
      const { l, u, rows, columns } = spLu(a, args[1]);
      return tuple(...csr(l), ...csr(u), ints(rows), ints(columns));
    }
    case "Linear.sparse_lu_solve": {
      const u = linReadCsr(args[1]), rows = linearIndices(args[2], LINEAR_N), columns = linearIndices(args[3], LINEAR_N);
      return floats(spLuSolve(a, u, rows, columns, linearValues(args[4], LINEAR_N)));
    }
    case "Linear.mean_zero_direct": return floats(spMeanZero(a, linearValues(args[1], LINEAR_N), args[2]));
  }
  throw new Error("unknown sparse primitive " + name);
}
function sparseOp(name, args, span) {
  try {
    return variant("Ok", [sparseRun(name, args, span)], span);
  } catch (e) {
    if (e instanceof LinearError) return variant("Err", [e.message], span);
    throw e;
  }
}

export { sparseOp };
import { array, variant } from "../wasmgc/values.mjs";
import {
  LINEAR_N, LINEAR_NNZ, LINEAR_WORK, LinearError, linFinite, linMean, linNorm, linProject, linReadCsr, linRows,
  linSymmetric, linearIndices, linearValues,
} from "./linalg.mjs";
