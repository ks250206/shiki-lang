// std.random: the SplitMix64 kernel of shiki-interpreter's standard/random.rs,
// operation for operation, so every backend draws the same values.
const randomCountLimit = 16777216;
const randomRejections = 128;
const randomPoissonLimit = 4503599627370496;
const mask64 = (1n << 64n) - 1n;
class RandomError extends Error {}
function randomFail(message) { throw new RandomError(message); }
class SplitMix64 {
  constructor(seed) { this.state = BigInt.asUintN(64, seed); }
  next() {
    this.state = (this.state + 0x9e3779b97f4a7c15n) & mask64;
    let x = this.state;
    x = ((x ^ (x >> 30n)) * 0xbf58476d1ce4e5b9n) & mask64;
    x = ((x ^ (x >> 27n)) * 0x94d049bb133111ebn) & mask64;
    return x ^ (x >> 31n);
  }
  unit() { return Number(this.next() >> 11n) / 9007199254740992; }
  belowWithThreshold(bound, threshold) {
    for (let i = 0; i < randomRejections; i++) {
      const x = this.next();
      if (x >= threshold) return x % bound;
    }
    randomFail("random rejection limit exceeded");
  }
  below(bound) {
    if ((bound & (bound - 1n)) === 0n) return this.next() & (bound - 1n);
    return this.belowWithThreshold(bound, ((1n << 64n) - bound) % bound);
  }
  normal(mean, deviation) {
    const radius = Math.sqrt(-2 * fdlibmLn(1 - this.unit()));
    const x = mean + deviation * radius * fdlibmCos(2 * Math.PI * this.unit());
    if (!Number.isFinite(x)) randomFail("non-finite normal sample");
    return x;
  }
  exponential(rate) {
    const x = -fdlibmLn(1 - this.unit()) / rate;
    if (!Number.isFinite(x)) randomFail("non-finite exponential sample");
    return x;
  }
  poisson(lambda) {
    if (lambda < 10) {
      const u = this.unit();
      let p = fdlibmExp(-lambda), s = p, k = 0;
      while (u > s) {
        k += 1;
        p *= lambda / k;
        s += p;
        if (p === 0) break;
      }
      return BigInt(k);
    }
    const slam = Math.sqrt(lambda), loglam = fdlibmLn(lambda);
    const b = 0.931 + 2.53 * slam;
    const a = -0.059 + 0.02483 * b;
    const invalpha = 1.1239 + 1.1328 / (b - 3.4);
    const vr = 0.9277 - 3.6224 / (b - 2);
    for (let i = 0; i < randomRejections; i++) {
      const u = this.unit() - 0.5;
      const v = this.unit();
      const us = 0.5 - Math.abs(u);
      const k = Math.floor((2 * a / us + b) * u + lambda + 0.43);
      if (!(k >= 0 && k <= 2 * randomPoissonLimit)) continue;
      if (us >= 0.07 && v <= vr) return BigInt(k);
      if (us < 0.013 && v > us) continue;
      if (fdlibmLn(v) + fdlibmLn(invalpha) - fdlibmLn(a / (us * us) + b)
          <= randomPoissonLogPmf(k, lambda, loglam)) return BigInt(k);
    }
    randomFail("random rejection limit exceeded");
  }
  integer([low, width]) { return BigInt.asIntN(64, low + this.below(width)); }
  real([low, high, width]) {
    for (let i = 0; i < randomRejections; i++) {
      const x = low + width * this.unit();
      if (x < high) return x;
    }
    randomFail("random rejection limit exceeded");
  }
  weighted(cumulative) {
    const total = cumulative[cumulative.length - 1];
    const x = this.unit() * total;
    const i = randomPartition(cumulative, c => c <= x);
    if (i < cumulative.length) return i;
    return Math.min(randomPartition(cumulative, c => c < total), cumulative.length - 1);
  }
}
function randomPartition(xs, before) {
  let lo = 0, hi = xs.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (before(xs[mid])) lo = mid + 1; else hi = mid;
  }
  return lo;
}
const randomGammaSeries = [8.333333333333333e-02, -2.777777777777778e-03,
  7.936507936507937e-04, -5.952380952380952e-04, 8.417508417508418e-04,
  -1.917526917526918e-03, 6.410256410256410e-03, -2.955065359477124e-02,
  1.796443723688307e-01, -1.39243221690590e+00];
function randomStirlingRemainder(x) {
  const x2 = (1 / x) * (1 / x);
  let gl0 = randomGammaSeries[9];
  for (let k = 8; k >= 0; k--) { gl0 *= x2; gl0 += randomGammaSeries[k]; }
  return gl0 / x;
}
function randomLogGamma(x) {
  if (x === 1 || x === 2) return 0;
  const n = x < 7 ? Math.floor(7 - x) : 0;
  let x0 = x + n;
  let gl = randomStirlingRemainder(x0) + 0.5 * 1.8378770664093453 + (x0 - 0.5) * fdlibmLn(x0) - x0;
  for (let i = 0; i < n; i++) { gl -= fdlibmLn(x0 - 1); x0 -= 1; }
  return gl;
}
function randomPoissonLogPmf(k, lambda, loglam) {
  if (k < 10) return -lambda + k * loglam - randomLogGamma(k + 1);
  const d = k - lambda;
  const sum = k + lambda;
  let deviance;
  if (Math.abs(d) < 0.1 * sum) {
    const v = d / sum;
    const v2 = v * v;
    let ej = 2 * k * v;
    let s = d * v;
    for (let j = 1; j < 20; j++) {
      ej *= v2;
      const next = s + ej / (2 * j + 1);
      if (next === s) break;
      s = next;
    }
    deviance = s;
  } else {
    deviance = k * fdlibmLn(k / lambda) - d;
  }
  return -deviance - 0.5 * (1.8378770664093453 + fdlibmLn(k)) - randomStirlingRemainder(k);
}
function randomCount(n) {
  if (n < 0n || n > BigInt(randomCountLimit)) randomFail("expected a count in 0..=16777216");
  return Number(n);
}
function randomFinite(x) {
  if (!Number.isFinite(x)) randomFail("expected a finite F64");
  return x;
}
function randomProbability(x) {
  if (!(randomFinite(x) >= 0 && x <= 1)) randomFail("expected a probability in [0, 1]");
  return x;
}
function randomDeviation(x) {
  if (randomFinite(x) <= 0) randomFail("expected positive standard deviation");
  return x;
}
function randomRate(x) {
  if (randomFinite(x) <= 0) randomFail("expected a positive rate");
  return x;
}
function randomLambda(x) {
  if (!(x >= 0 && x <= randomPoissonLimit)) randomFail("expected a lambda in [0, 2^52]");
  return x;
}
function randomSpan(low, high) {
  if (high <= low) randomFail("expected low < high");
  return [low, high - low];
}
function randomRealSpan(low, high) {
  randomFinite(low); randomFinite(high);
  if (high <= low) randomFail("expected low < high");
  const width = high - low;
  if (!Number.isFinite(width)) randomFail("expected a finite range width");
  return [low, high, width];
}
function randomCumulative(weights) {
  if (!weights.length) randomFail("expected at least one weight");
  if (weights.length > randomCountLimit) randomFail("expected at most 16777216 weights");
  let total = 0;
  const out = new Array(weights.length);
  for (let i = 0; i < weights.length; i++) {
    const w = weights[i];
    if (!(Number.isFinite(w) && w >= 0)) randomFail("expected finite non-negative weights");
    total += w;
    out[i] = total;
  }
  if (!(Number.isFinite(total) && total > 0)) randomFail("expected a finite positive weight sum");
  return out;
}
function randomRepeat(n, f) {
  const out = new Array(n);
  for (let i = 0; i < n; i++) out[i] = f();
  return out;
}
function randomSampleIndices(rng, n, take) {
  if (take > n) randomFail("sample exceeds population");
  if (n > 256 && take * 16 < n) {
    const swapped = new Map(), out = new Array(take);
    for (let i = 0; i < take; i++) {
      const j = i + Number(rng.below(BigInt(n - i)));
      const vi = swapped.get(i) ?? i;
      let picked = vi;
      if (j !== i) {
        picked = swapped.get(j) ?? j;
        swapped.set(j, vi);
      }
      out[i] = BigInt(picked);
    }
    return out;
  }
  const pool = Array.from({ length: n }, (_, i) => i);
  for (let i = 0; i < take; i++) {
    const j = i + Number(rng.below(BigInt(n - i)));
    const t = pool[i]; pool[i] = pool[j]; pool[j] = t;
  }
  return pool.slice(0, take).map(BigInt);
}
function randomFill(rng, kind, n, args) {
  switch (kind) {
    case "uniform": return randomRepeat(n, () => rng.unit());
    case "integers": {
      const range = randomSpan(args[0], args[1]);
      return randomRepeat(n, () => rng.integer(range));
    }
    case "bernoulli": {
      const p = randomProbability(args[0]);
      return randomRepeat(n, () => rng.unit() < p);
    }
    case "normal": {
      const mean = randomFinite(args[0]), deviation = randomDeviation(args[1]);
      return randomRepeat(n, () => rng.normal(mean, deviation));
    }
    case "exponential": {
      const rate = randomRate(args[0]);
      return randomRepeat(n, () => rng.exponential(rate));
    }
    case "poisson": {
      const lambda = randomLambda(args[0]);
      return randomRepeat(n, () => rng.poisson(lambda));
    }
    case "weighted": {
      const cumulative = randomCumulative(args[0]);
      return randomRepeat(n, () => BigInt(rng.weighted(cumulative)));
    }
    case "sample_indices": return randomSampleIndices(rng, n, randomCount(args[0]));
  }
  throw new Error("unknown random operation " + kind);
}
function randomNext(rng, kind, args) {
  switch (kind) {
    case "u64": return BigInt.asIntN(64, rng.next());
    case "f64": return rng.unit();
    case "int": return rng.integer(randomSpan(args[0], args[1]));
    case "range": return rng.real(randomRealSpan(args[0], args[1]));
    case "bernoulli": return rng.unit() < randomProbability(args[0]);
    case "normal": {
      const mean = randomFinite(args[0]), deviation = randomDeviation(args[1]);
      return rng.normal(mean, deviation);
    }
    case "exponential": return rng.exponential(randomRate(args[0]));
    case "poisson": return rng.poisson(randomLambda(args[0]));
    case "weighted": return BigInt(rng.weighted(randomCumulative(args[0])));
  }
  throw new Error("unknown random operation " + kind);
}
function randomOp(op, args, span) {
  const member = op.slice("Random.".length);
  try {
    const rng = new SplitMix64(args[0]);
    let value, stateful = true;
    if (member.startsWith("next_")) value = randomNext(rng, member.slice(5), args.slice(1));
    else if (member.startsWith("fill_"))
      value = array(randomFill(rng, member.slice(5), randomCount(args[1]), args.slice(2)), span);
    else {
      stateful = false;
      value = array(randomFill(rng, member, randomCount(args[1]), args.slice(2)), span);
    }
    if (stateful) value = variant("@tuple", [value, BigInt.asIntN(64, rng.state)], span);
    return variant("Ok", [value], span);
  } catch (e) {
    if (e instanceof RandomError) return variant("Err", [e.message], span);
    throw e;
  }
}
// fdlibm's log, exp and cos (musl kernels) as in random.rs, so results do not
// depend on the engine's Math implementation.
const fdlibmView = new DataView(new ArrayBuffer(8));
function fdlibmHi(x) { fdlibmView.setFloat64(0, x); return fdlibmView.getUint32(0); }
function fdlibmWithHi(x, hi) {
  fdlibmView.setFloat64(0, x);
  fdlibmView.setUint32(0, hi >>> 0);
  return fdlibmView.getFloat64(0);
}
const fdlibmLn2Hi = 6.93147180369123816490e-01, fdlibmLn2Lo = 1.90821492927058770002e-10;
const fdlibmLg = [6.666666666666735130e-01, 3.999999999940941908e-01,
  2.857142874366239149e-01, 2.222219843214978396e-01, 1.818357216161805012e-01,
  1.531383769920937332e-01, 1.479819860511658591e-01];
function fdlibmLn(x) {
  let hx = fdlibmHi(x) | 0, k = 0;
  if (hx < 0x00100000) {
    if (x === 0) return -Infinity;
    if (hx < 0) return NaN;
    k -= 54;
    x *= 1.80143985094819840000e+16;
    hx = fdlibmHi(x) | 0;
  }
  if (hx >= 0x7ff00000) return x + x;
  k += (hx >> 20) - 1023;
  hx &= 0x000fffff;
  const i = (hx + 0x95f64) & 0x100000;
  x = fdlibmWithHi(x, hx | (i ^ 0x3ff00000));
  k += i >> 20;
  const f = x - 1, dk = k;
  if ((0x000fffff & (2 + hx)) < 3) {
    if (f === 0) return k === 0 ? 0 : dk * fdlibmLn2Hi + dk * fdlibmLn2Lo;
    const r = f * f * (0.5 - 0.33333333333333333 * f);
    return k === 0 ? f - r : dk * fdlibmLn2Hi - ((r - dk * fdlibmLn2Lo) - f);
  }
  const s = f / (2 + f), z = s * s, w = z * z;
  const t1 = w * (fdlibmLg[1] + w * (fdlibmLg[3] + w * fdlibmLg[5]));
  const t2 = z * (fdlibmLg[0] + w * (fdlibmLg[2] + w * (fdlibmLg[4] + w * fdlibmLg[6])));
  const r = t2 + t1;
  if (((hx - 0x6147a) | (0x6b851 - hx)) > 0) {
    const hfsq = 0.5 * f * f;
    return k === 0 ? f - (hfsq - s * (hfsq + r))
      : dk * fdlibmLn2Hi - ((hfsq - (s * (hfsq + r) + dk * fdlibmLn2Lo)) - f);
  }
  return k === 0 ? f - s * (f - r) : dk * fdlibmLn2Hi - ((s * (f - r) - dk * fdlibmLn2Lo) - f);
}
const fdlibmP = [1.66666666666666019037e-01, -2.77777777770155933842e-03,
  6.61375632143793436117e-05, -1.65339022054652515390e-06, 4.13813679705723846039e-08];
function fdlibmExp(x) {
  const full = fdlibmHi(x), negative = full >>> 31 !== 0, hx = full & 0x7fffffff;
  if (hx >= 0x40862e42) {
    if (Number.isNaN(x)) return x + x;
    if (x === Infinity) return x;
    if (x === -Infinity) return 0;
    if (x > 7.09782712893383973096e+02) return Infinity;
    if (x < -7.45133219101941108420e+02) return 0;
  }
  let hi = 0, lo = 0, k = 0;
  if (hx > 0x3fd62e42) {
    if (hx < 0x3ff0a2b2) {
      if (negative) { hi = x + fdlibmLn2Hi; lo = -fdlibmLn2Lo; k = -1; }
      else { hi = x - fdlibmLn2Hi; lo = fdlibmLn2Lo; k = 1; }
    } else {
      k = Math.trunc(1.44269504088896338700e+00 * x + (negative ? -0.5 : 0.5));
      hi = x - k * fdlibmLn2Hi;
      lo = k * fdlibmLn2Lo;
    }
    x = hi - lo;
  } else if (hx < 0x3e300000) return 1 + x;
  const t = x * x;
  const c = x - t * (fdlibmP[0] + t * (fdlibmP[1] + t * (fdlibmP[2] + t * (fdlibmP[3] + t * fdlibmP[4]))));
  if (k === 0) return 1 - ((x * c) / (c - 2) - x);
  const y = 1 - ((lo - (x * c) / (2 - c)) - hi);
  if (k >= -1021) return fdlibmWithHi(y, (fdlibmHi(y) + (k << 20)) >>> 0);
  return fdlibmWithHi(y, (fdlibmHi(y) + ((k + 1000) << 20)) >>> 0) * 9.33263618503218878990e-302;
}
function fdlibmKernelCos(x, y) {
  const z = x * x, w = z * z;
  const r = z * (4.16666666666666019037e-02 + z * (-1.38888888888741095749e-03 + z * 2.48015872894767294178e-05))
    + w * w * (-2.75573143513906633035e-07 + z * (2.08757232129817482790e-09 + z * -1.13596475577881948265e-11));
  const hz = 0.5 * z, v = 1 - hz;
  return v + (((1 - v) - hz) + (z * r - x * y));
}
function fdlibmKernelSin(x, y) {
  const z = x * x, w = z * z;
  const r = 8.33333333332248946124e-03 + z * (-1.98412698298579493134e-04 + z * 2.75573137070700676789e-06)
    + z * w * (-2.50507602534068634195e-08 + z * 1.58969099521155010221e-10);
  const v = z * x;
  return x - ((z * (0.5 * y - v * r) - y) - v * -1.66666666666666324348e-01);
}
function fdlibmExponent(x) { return (fdlibmHi(x) >>> 20) & 0x7ff; }
function fdlibmCos(x) {
  const ix = fdlibmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb) return fdlibmKernelCos(x, 0);
  const toint = 6755399441055744;
  const fnum = x * 6.36619772367581382433e-01 + toint - toint;
  const n = fnum | 0;
  let r = x - fnum * 1.57079632673412561417e+00;
  let w = fnum * 6.07710050650619224932e-11;
  let y0 = r - w;
  const ex = ix >>> 20;
  if (ex - fdlibmExponent(y0) > 16) {
    let t = r;
    w = fnum * 6.07710050630396597660e-11;
    r = t - w;
    w = fnum * 2.02226624879595063154e-21 - ((t - r) - w);
    y0 = r - w;
    if (ex - fdlibmExponent(y0) > 49) {
      t = r;
      w = fnum * 2.02226624871116645580e-21;
      r = t - w;
      w = fnum * 8.47842766036889956997e-32 - ((t - r) - w);
      y0 = r - w;
    }
  }
  const y1 = (r - y0) - w;
  switch (n & 3) {
    case 0: return fdlibmKernelCos(y0, y1);
    case 1: return -fdlibmKernelSin(y0, y1);
    case 2: return -fdlibmKernelCos(y0, y1);
    default: return fdlibmKernelSin(y0, y1);
  }
}

export { randomOp };
import { array, variant } from "../wasmgc/values.mjs";
