// std.exact (ADR 0173): the primitives of standard/exact.rs on canonical
// strings, with JavaScript BigInt for the arithmetic. Results, rounding,
// limits and messages are those of the interpreter.
class ExactRefusal {
  constructor(message) { this.message = message; }
}
const EXACT_LIMIT = 1048576;
const EXACT_LIMIT_BITS = 3483295n;
const EXACT_OVER = "exact number exceeds 1048576 bytes";
const EXACT_MAX_SCALE = 1024n;
const FLOAT_INPUT_LIMIT = 16384;
const FLOAT_MAX_BITS = 4096n;
const FLOAT_EXP_LIMIT = 8192;
function refuse(message) { throw new ExactRefusal(message); }
function exactBounded(s) {
  // UTF-8 needs at most three bytes per UTF-16 unit.
  if (s.length > EXACT_LIMIT / 3 && textSize(s) > EXACT_LIMIT) refuse(EXACT_OVER);
  return s;
}
function exactEncode(s) { return exactBounded(s); }
const exactDigits = s => /^[0-9]+$/u.test(s);
const unsigned = s => s.startsWith("-") || s.startsWith("+") ? s.slice(1) : s;
function exactInteger(s) {
  exactBounded(s);
  if (!exactDigits(unsigned(s))) refuse("invalid integer");
  return BigInt(s);
}
const magnitude = x => x < 0n ? -x : x;
function bitLength(x) {
  x = magnitude(x);
  if (x === 0n) return 0;
  // Base-16 conversion avoids allocating a binary string 4x longer on 1 MiB integers.
  const hex = x.toString(16);
  const top = parseInt(hex[0], 16);
  return (hex.length - 1) * 4 + (32 - Math.clz32(top));
}
function trailingZeros(x) {
  const bits = magnitude(x).toString(2);
  return bits.length - 1 - bits.lastIndexOf("1");
}
const order = (x, y) => x < y ? -1n : x > y ? 1n : 0n;
const HGCD_THRESHOLD = 4096;
function matMul(a, b) {
  return {
    u0: a.u0 * b.u0 + a.u1 * b.v0,
    u1: a.u0 * b.u1 + a.u1 * b.v1,
    v0: a.v0 * b.u0 + a.v1 * b.v0,
    v1: a.v0 * b.u1 + a.v1 * b.v1,
    even: a.even === b.even,
  };
}
function matApplyInv(m, a, b) {
  const c = m.even ? m.v1 * a - m.u1 * b : m.u1 * b - m.v1 * a;
  const d = m.even ? m.u0 * b - m.v0 * a : m.v0 * a - m.u0 * b;
  return c >= d && d >= 0n ? [c, d] : null;
}
function lehmerStepJs(a, b, limitBits) {
  const bits = bitLength(a);
  if (bits <= 52 || bitLength(b) <= limitBits) return null;
  const shift = BigInt(bits - 52);
  let u = Number(a >> shift), v = Number(b >> shift);
  const minV = limitBits > bits - 52 ? 2 ** (limitBits - (bits - 52)) : 0;
  let a0 = 1, a1 = 0, b0 = 0, b1 = 1;
  const BOUND = 2 ** 50;
  for (;;) {
    const aLo = u + Math.min(a0, a1), aHi = u + Math.max(a0, a1);
    const bLo = v + Math.min(b0, b1), bHi = v + Math.max(b0, b1);
    if (bLo <= minV || aLo < 0) break;
    const qLo = Math.floor(aLo / bHi), qHi = Math.floor(aHi / bLo);
    if (qLo !== qHi || qLo <= 0) break;
    const nextU = u - qLo * v;
    const nextA0 = a0 - qLo * b0, nextA1 = a1 - qLo * b1;
    if (Math.abs(nextA0) >= BOUND || Math.abs(nextA1) >= BOUND) break;
    u = v; v = nextU;
    a0 = b0; b0 = nextA0;
    a1 = b1; b1 = nextA1;
  }
  return a0 === 1 && a1 === 0 && b0 === 0 && b1 === 1 ? null : [a0, a1, b0, b1];
}
function hgcdBaseJs(a, b, limitBits) {
  let u0 = 1n, u1 = 0n, v0 = 0n, v1 = 1n, even = true;
  while (bitLength(b) > limitBits) {
    const step = lehmerStepJs(a, b, limitBits);
    if (step) {
      const [a0, a1, b0, b1] = step;
      const na = BigInt(a0) * a + BigInt(a1) * b;
      const nb = BigInt(b0) * a + BigInt(b1) * b;
      const l00 = BigInt(Math.abs(b1)), l01 = BigInt(Math.abs(a1));
      const l10 = BigInt(Math.abs(b0)), l11 = BigInt(Math.abs(a0));
      const nu0 = u0 * l00 + u1 * l10, nu1 = u0 * l01 + u1 * l11;
      const nv0 = v0 * l00 + v1 * l10, nv1 = v0 * l01 + v1 * l11;
      u0 = nu0; u1 = nu1; v0 = nv0; v1 = nv1;
      even = even === (a0 * b1 - a1 * b0 > 0);
      a = na; b = nb;
    } else {
      const q = a / b, r = a - q * b;
      const nu0 = u0 * q + u1, nv0 = v0 * q + v1;
      u1 = u0; u0 = nu0; v1 = v0; v0 = nv0;
      even = !even;
      a = b; b = r;
    }
  }
  return { u0, u1, v0, v1, even };
}
function hgcdJs(a, b) {
  const n = bitLength(a), m = n >> 1;
  if (bitLength(b) <= m) return { u0: 1n, u1: 0n, v0: 0n, v1: 1n, even: true };
  if (n <= HGCD_THRESHOLD) return hgcdBaseJs(a, b, m);
  const shift = BigInt(m);
  let r = hgcdJs(a >> shift, b >> shift);
  const cd = matApplyInv(r, a, b);
  if (!cd) return { u0: 1n, u1: 0n, v0: 0n, v1: 1n, even: true };
  let [c, d] = cd;
  if (bitLength(d) <= m) return r;
  const q = c / d, rem = c - q * d;
  const nu0 = r.u0 * q + r.u1, nv0 = r.v0 * q + r.v1;
  r = { u0: nu0, u1: r.u0, v0: nv0, v1: r.v0, even: !r.even };
  c = d; d = rem;
  if (bitLength(d) <= m) return r;
  const l = bitLength(c), k = Math.max(0, 2 * m - l);
  if (k === 0 || l - k >= n || bitLength(d) <= k) return r;
  const ks = BigInt(k);
  return matMul(r, hgcdJs(c >> ks, d >> ks));
}
// Subquadratic half-GCD + Lehmer GCD matching standard/exact.rs (ADR 0248).
function exactGcd(x, y) {
  let a = magnitude(x), b = magnitude(y);
  if (a === 0n || b === 0n) return a + b;
  if (a < b) [a, b] = [b, a];
  while (bitLength(b) > HGCD_THRESHOLD) {
    if (bitLength(a) > bitLength(b) + 52) {
      [a, b] = [b, a % b];
      continue;
    }
    const m = hgcdJs(a, b);
    const next = matApplyInv(m, a, b);
    if (next && next[0] < a) [a, b] = next;
    if (b !== 0n) [a, b] = [b, a % b];
  }
  while (bitLength(b) > 104) {
    if (bitLength(a) > bitLength(b) + 52) {
      [a, b] = [b, a % b];
      continue;
    }
    const step = lehmerStepJs(a, b, 0);
    if (step) {
      const [a0, a1, b0, b1] = step;
      [a, b] = [BigInt(a0) * a + BigInt(a1) * b, BigInt(b0) * a + BigInt(b1) * b];
    } else {
      [a, b] = [b, a % b];
    }
  }
  while (b !== 0n) [a, b] = [b, a % b];
  return a;
}
function exactSqrt(n) {
  if (n < 2n) return n;
  let x = 1n << BigInt(Math.ceil(bitLength(n) / 2));
  for (;;) {
    const y = (x + n / x) >> 1n;
    if (y >= x) return x;
    x = y;
  }
}
// Reject an exponent from the bit length of the base before multiplying.
function exactPower(x, e) {
  if (e < 0n) refuse("negative exponent");
  if (bitLength(x) <= 1) return e === 0n || (x < 0n && e % 2n === 0n) ? 1n : x;
  if (BigInt(bitLength(x) - 1) * e > EXACT_LIMIT_BITS) refuse(EXACT_OVER);
  return x ** e;
}
function integerOp(op, a) {
  const x = exactInteger(a[0]);
  switch (op) {
    case "parse": return exactEncode(String(x));
    case "isqrt":
      if (x < 0n) refuse("isqrt of a negative number");
      return exactEncode(String(exactSqrt(x)));
    case "pow": return exactEncode(String(exactPower(x, a[1])));
  }
  return integerBinary(op, x, exactInteger(a[1]));
}
function integerBinary(op, x, y) {
  switch (op) {
    case "compare": return order(x, y);
    case "add": return exactEncode(String(x + y));
    case "sub": return exactEncode(String(x - y));
    case "mul": return exactEncode(String(x * y));
    case "gcd": return exactEncode(String(exactGcd(x, y)));
  }
  if (y === 0n) refuse("division by zero");
  return exactEncode(String(op === "div" ? x / y : x % y));
}
// Rationals are reduced `{ n, d }` with a positive denominator.
function ratio(n, d) {
  if (d < 0n) { n = -n; d = -d; }
  const g = exactGcd(n, d);
  return g > 1n ? { n: n / g, d: d / g } : { n, d };
}
const ratioText = r => r.d === 1n ? String(r.n) : r.n + "/" + r.d;
const ratioOrder = (x, y) => order(x.n * y.d, y.n * x.d);
function ratioArith(op, x, y) {
  switch (op) {
    case "add": return ratio(x.n * y.d + y.n * x.d, x.d * y.d);
    case "sub": return ratio(x.n * y.d - y.n * x.d, x.d * y.d);
    case "mul": return ratio(x.n * y.n, x.d * y.d);
    case "div": return ratio(x.n * y.d, x.d * y.n);
  }
}
function exactRational(s) {
  exactBounded(s);
  const slash = s.indexOf("/");
  const [numer, denom] = slash < 0 ? [s, "1"] : [s.slice(0, slash), s.slice(slash + 1)];
  const d = exactInteger(denom);
  if (d === 0n) refuse("zero denominator");
  return ratio(exactInteger(numer), d);
}
function exactScale(n) {
  if (n >= 0n && n <= EXACT_MAX_SCALE) return Number(n);
  refuse("expected scale in 0..1024");
}
const tenTo = n => 10n ** BigInt(n);
function decimalParts(s) {
  const dot = s.indexOf(".");
  let whole = s, fraction = "";
  if (dot >= 0) {
    whole = s.slice(0, dot);
    fraction = s.slice(dot + 1);
    if (!exactDigits(fraction)) refuse("invalid decimal");
  }
  if (!exactDigits(unsigned(whole))) refuse("invalid decimal");
  return [BigInt(whole + fraction), fraction.length];
}
function decimalScaled(s) {
  const [mantissa, n] = decimalParts(exactBounded(s));
  exactScale(BigInt(n));
  return [mantissa, n];
}
function alignDecimals(mx, sx, my, sy) {
  if (sx < sy) return [mx * tenTo(sy - sx), my, sy];
  if (sy < sx) return [mx, my * tenTo(sx - sy), sx];
  return [mx, my, sx];
}
function decimalBinary(op, left, right) {
  const [mx, sx] = decimalScaled(left);
  const [my, sy] = decimalScaled(right);
  if (op === "mul") return exactEncode(formatDecimal(mx * my, exactScale(BigInt(sx + sy))));
  const [x, y, n] = alignDecimals(mx, sx, my, sy);
  if (op === "compare") return order(x, y);
  return exactEncode(formatDecimal(op === "add" ? x + y : x - y, n));
}
// Round once, after the exact operation. The remainder has the sign of the
// numerator. This handles negative ties and avoids a negative zero.
function roundInteger(units, denom, mode) {
  let q = units / denom;
  const rem = units - q * denom;
  let step;
  switch (mode) {
    case "toward_zero": step = false; break;
    case "floor": step = rem < 0n; break;
    case "ceil": step = rem > 0n; break;
    case "half_even": {
      const twice = magnitude(rem) * 2n;
      step = twice > denom || (twice === denom && q % 2n !== 0n);
      break;
    }
    default: refuse("unknown rounding mode");
  }
  if (step) q += units > 0n ? 1n : units < 0n ? -1n : 0n;
  return q;
}
function formatDecimal(q, n) {
  let s = String(magnitude(q)).padStart(n + 1, "0");
  if (n > 0) s = s.slice(0, s.length - n) + "." + s.slice(s.length - n);
  return q < 0n ? "-" + s : s;
}
function quantize(value, n, mode) {
  return exactEncode(formatDecimal(roundInteger(value.n * tenTo(n), value.d, mode), n));
}
function floatInput(s) {
  if (s.length > FLOAT_INPUT_LIMIT && textSize(s) > FLOAT_INPUT_LIMIT) refuse("BigFloat input exceeds 16384 bytes");
  const at = s.search(/[eE]/u);
  const [mantissa, exponent] = at < 0 ? [s, "0"] : [s.slice(0, at), s.slice(at + 1)];
  // Rust's i32 parse: an optional sign and ASCII digits.
  if (!/^[+-]?[0-9]+$/u.test(exponent)) refuse("invalid BigFloat decimal exponent");
  const exp = Number(exponent);
  if (!(exp >= -FLOAT_EXP_LIMIT && exp <= FLOAT_EXP_LIMIT)) refuse("invalid BigFloat decimal exponent");
  const [n, places] = decimalParts(mantissa);
  const shift = exp - places;
  return shift >= 0 ? ratio(n * tenTo(shift), 1n) : ratio(n, tenTo(-shift));
}
function roundFloat(value, bits, mode) {
  if (!(bits >= 2n && bits <= FLOAT_MAX_BITS)) refuse("expected BigFloat precision in 2..4096 bits");
  // Normalize the exact fraction to [1, 2) in magnitude.
  let { n, d } = value;
  let exp = bitLength(n) - bitLength(d);
  if (exp < 0) n <<= BigInt(-exp);
  else d <<= BigInt(exp);
  if (magnitude(n) < d) { n <<= 1n; exp -= 1; }
  const places = Number(bits) - 1;
  const q = roundInteger(n << BigInt(places), d, mode);
  if (q === 0n) return "0";
  // Account for a carry into the next exponent after rounding.
  const shift = exp - places;
  const rounded = shift + bitLength(q) - 1;
  if (!(rounded >= -FLOAT_EXP_LIMIT && rounded < FLOAT_EXP_LIMIT)) refuse("BigFloat exponent out of range");
  if (shift >= 0) return String(q << BigInt(shift));
  const cancel = Math.min(trailingZeros(q), -shift);
  const k = -shift - cancel;
  return formatDecimal((q >> BigInt(cancel)) * 5n ** BigInt(k), k);
}
const ROUNDING_MODES = ["toward_zero", "floor", "ceil", "half_even"];
function decimalOp(op, a) {
  switch (op) {
    case "parse": {
      const [mx, sx] = decimalScaled(a[0]);
      return exactEncode(formatDecimal(mx, sx));
    }
    case "round":
    case "to_decimal": {
      const [mx, sx] = decimalScaled(a[0]);
      const target = exactScale(a[1]);
      if (!ROUNDING_MODES.includes(a[2])) refuse("unknown rounding mode");
      if (target >= sx) return exactEncode(formatDecimal(mx * tenTo(target - sx), target));
      return exactEncode(formatDecimal(roundInteger(mx, tenTo(sx - target), a[2]), target));
    }
    case "to_bigfloat": {
      const [mx, sx] = decimalScaled(a[0]);
      return roundFloat(ratio(mx, tenTo(sx)), a[1], a[2]);
    }
    case "div": {
      let [mx, sx] = decimalScaled(a[0]);
      let [my, sy] = decimalScaled(a[1]);
      if (my === 0n) refuse("division by zero");
      const target = exactScale(a[2]);
      if (my < 0n) { mx = -mx; my = -my; }
      const shift = target + sy - sx;
      const q = shift >= 0 ? roundInteger(mx * tenTo(shift), my, a[3]) : roundInteger(mx, my * tenTo(-shift), a[3]);
      return exactEncode(formatDecimal(q, target));
    }
  }
  return decimalBinary(op, a[0], a[1]);
}
function ratioOp(kind, op, a) {
  if (kind === "Decimal") return decimalOp(op, a);
  const parse = s => kind === "Rational" ? exactRational(s) : floatInput(s);
  const x = parse(a[0]);
  let value;
  switch (op) {
    case "parse":
      if (kind !== "BigFloat") return exactEncode(ratioText(x));
      return roundFloat(x, a[1], a[2]);
    case "to_bigfloat": return roundFloat(x, a[1], a[2]);
    case "round":
    case "to_decimal": return quantize(x, exactScale(a[1]), a[2]);
    default: {
      const y = parse(a[1]);
      if (op === "compare") return ratioOrder(x, y);
      if (op === "div" && y.n === 0n) refuse("division by zero");
      value = ratioArith(op, x, y);
    }
  }
  return kind === "BigFloat" ? roundFloat(value, a[2], a[3]) : exactEncode(ratioText(value));
}
// The exact value of a finite binary64.
function floatRatio(x) {
  const bits = floatBits(x);
  const exponent = Number((bits >> 52n) & 2047n);
  let significand = bits & ((1n << 52n) - 1n);
  if (exponent) significand |= 1n << 52n;
  if (bits >> 63n) significand = -significand;
  const shift = (exponent || 1) - 1075;
  return shift >= 0 ? ratio(significand << BigInt(shift), 1n) : ratio(significand, 1n << BigInt(-shift));
}
// The nearest binary64 of a rational, ties to even, as num-rational does.
function ratioFloat({ n, d }) {
  if (n === 0n) return 0;
  const negative = n < 0n;
  if (negative) n = -n;
  let e = bitLength(n) - bitLength(d) - 53;
  const quotient = e => e >= 0 ? [n, d << BigInt(e)] : [n << BigInt(-e), d];
  let [a, b] = quotient(e);
  if (a / b >= 1n << 53n) [a, b] = quotient(++e);
  else if (a / b < 1n << 52n) [a, b] = quotient(--e);
  if (e < -1074) [a, b] = quotient(e = -1074);
  let q = a / b;
  const twice = 2n * (a - q * b);
  if (twice > b || (twice === b && q % 2n !== 0n)) q++;
  const x = e > 1023 ? Infinity : Number(q) * 2 ** e;
  return negative ? -x : x;
}
function nextFloat(x, up) {
  if (Number.isNaN(x) || x === (up ? Infinity : -Infinity)) return x;
  if (x === 0) return up ? Number.MIN_VALUE : -Number.MIN_VALUE;
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, x);
  const bits = view.getBigUint64(0);
  view.setBigUint64(0, (x > 0) === up ? bits + 1n : bits - 1n);
  return view.getFloat64(0);
}
// Round outward unless the bound is exact.
function outward(r, lower) {
  const x = ratioFloat(r);
  if (!Number.isFinite(x)) refuse("interval has no finite enclosure");
  const nearest = ratioOrder(floatRatio(x), r);
  const bound = lower && nearest > 0n ? nextFloat(x, false) : !lower && nearest < 0n ? nextFloat(x, true) : x;
  if (!Number.isFinite(bound)) refuse("interval has no finite enclosure");
  return bound;
}
// Certified elementary interval arithmetic matching standard/interval_math.rs (ADR 0391).
const IV_EXP_SCALE = 160;
const IV_TRIG_SCALE = 200;
const IV_POW_BITS = 192;
const IV_LN2_160 = 0xb17217f7d1cf79abc9e3b39803f2f6af40f34326n;
const IV_PI_HALF_200 = 0x1921fb54442d18469898cc51701b839a252049c1114cf98e804n;
const IV_PI_HALF_160 = IV_PI_HALF_200 >> 40n;
const IV_TWO_OVER_PI_1280 = 0xa2f9836e4e441529fc2757d1f534ddc0db6295993c439041fe5163abdebbc561b7246e3a424dd2e006492eea09d1921cfe1deb1cb129a73ee88235f52ebb4484e99c7026b45f7e413991d639835339f49c845f8bbdf9283b1ff897ffde05980fef2f118b5a0a6d1f6d367ecf27cb09b74f463f669e5fea2d7527bac7ebe5f17b3d0739f78a5292ea6bfb5fb11f8d5d0856033046fc7b6babf0cfbc209af4361dn;
const ivView = new DataView(new ArrayBuffer(8));
function ivFromBits(bits) {
  ivView.setBigUint64(0, bits, false);
  return ivView.getFloat64(0, false);
}
const ivCanonZero = x => x === 0 ? 0 : x;
const ivShrFloor = (x, s) => x >> BigInt(s);
const ivShrCeil = (x, s) => -((-x) >> BigInt(s));
function ivShrCeilU(x, s) {
  if (s === 0) return x;
  const sh = BigInt(s);
  const q = x >> sh;
  return (q << sh) < x ? q + 1n : q;
}
function ivDivCeilU(a, d) {
  const q = a / d;
  return q * d < a ? q + 1n : q;
}
function ivDecompose(x) {
  const bits = floatBits(x);
  const neg = (bits >> 63n) !== 0n;
  const rawExp = Number((bits >> 52n) & 0x7ffn);
  const frac = bits & ((1n << 52n) - 1n);
  if (rawExp === 0) {
    const shift = 53 - bitLength(frac);
    return [neg, frac << BigInt(shift), -1074 - shift];
  }
  return [neg, (1n << 52n) | frac, rawExp - 1075];
}
function ivExactFixed(x, scale) {
  if (x === 0) return 0n;
  const [neg, m, e] = ivDecompose(x);
  const mag = m << BigInt(e + scale);
  return neg ? -mag : mag;
}
function ivRoundPos(m, e, up) {
  if (m === 0n) return 0;
  const p = e + BigInt(bitLength(m)) - 1n;
  if (p > 1023n) refuse("interval has no finite enclosure");
  if (p < -1074n) return up ? Number.MIN_VALUE : 0;
  let eTarget = p - 52n > -1074n ? p - 52n : -1074n;
  const shift = eTarget - e;
  let s;
  if (shift <= 0n) {
    s = m << (-shift);
  } else {
    const q = m >> shift;
    const hasRem = (q << shift) < m;
    s = up && hasRem ? q + 1n : q;
  }
  if (s === (1n << 53n)) { s = 1n << 52n; eTarget += 1n; }
  if (eTarget > 971n) refuse("interval has no finite enclosure");
  const bits = eTarget === -1074n && s < (1n << 52n)
    ? s
    : ((eTarget + 1075n) << 52n) | (s & ((1n << 52n) - 1n));
  return ivFromBits(bits);
}
function ivDyadicToF64(q, e, up) {
  if (q === 0n) return 0;
  if (q > 0n) return ivRoundPos(q, BigInt(e), up);
  const mag = ivRoundPos(-q, BigInt(e), !up);
  return mag === 0 ? 0 : -mag;
}
function ivValidate(lo, hi) {
  if (!Number.isFinite(lo) || !Number.isFinite(hi)) refuse("non-finite interval endpoint");
  if (lo > hi) refuse("reversed interval");
  return [ivCanonZero(lo), ivCanonZero(hi)];
}
function ivSqrPoint(x, up) {
  if (x === 0) return 0;
  const [, m, e] = ivDecompose(x);
  return ivRoundPos(m * m, BigInt(2 * e), up);
}
function ivSqr(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  if (a <= 0 && b >= 0) return [0, ivSqrPoint(Math.max(-a, b), true)];
  if (a > 0) return [ivSqrPoint(a, false), ivSqrPoint(b, true)];
  return [ivSqrPoint(b, false), ivSqrPoint(a, true)];
}
function ivSqrtPoint(x, up) {
  if (x === 0) return 0;
  const [, m, e] = ivDecompose(x);
  const p = e + 52;
  const q = Math.floor(p / 2);
  const r = p - 2 * q;
  const bigM = m << BigInt(52 + r);
  const t = exactSqrt(bigM);
  const s = up && t * t !== bigM ? t + 1n : t;
  return ivRoundPos(s, BigInt(q - 52), up);
}
function ivSqrt(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  if (a < 0) refuse("sqrt of negative interval");
  return [ivSqrtPoint(a, false), ivSqrtPoint(b, true)];
}
function ivNormDown(m, e) {
  const b = bitLength(m);
  if (b > IV_POW_BITS) { const s = b - IV_POW_BITS; return [m >> BigInt(s), e + BigInt(s)]; }
  if (b < IV_POW_BITS) { const s = IV_POW_BITS - b; return [m << BigInt(s), e - BigInt(s)]; }
  return [m, e];
}
function ivNormUp(m, e) {
  const b = bitLength(m);
  if (b > IV_POW_BITS) {
    const s = BigInt(b - IV_POW_BITS);
    let q = m >> s, ne = e + s;
    if ((q << s) < m) {
      q += 1n;
      if (bitLength(q) > IV_POW_BITS) { q >>= 1n; ne += 1n; }
    }
    return [q, ne];
  }
  if (b < IV_POW_BITS) { const s = IV_POW_BITS - b; return [m << BigInt(s), e - BigInt(s)]; }
  return [m, e];
}
function ivBallMul(a, b) {
  const [loM, loE] = ivNormDown(a[0] * b[0], a[1] + b[1]);
  const [hiM, hiE] = ivNormUp(a[2] * b[2], a[3] + b[3]);
  return [loM, loE, hiM, hiE];
}
function ivPowPosBall(x, k) {
  const [, m, e] = ivDecompose(x);
  const [loM, loE] = ivNormDown(m, BigInt(e));
  const [hiM, hiE] = ivNormUp(m, BigInt(e));
  let base = [loM, loE, hiM, hiE];
  const oneM = 1n << BigInt(IV_POW_BITS - 1), oneE = -BigInt(IV_POW_BITS - 1);
  let acc = [oneM, oneE, oneM, oneE];
  let rem = k;
  while (rem > 0n) {
    if ((rem & 1n) === 1n) acc = ivBallMul(acc, base);
    rem >>= 1n;
    if (rem > 0n) base = ivBallMul(base, base);
  }
  return acc;
}
function ivPowPos(x, k, up) {
  if (x === 0) return 0;
  if (x === 1) return 1;
  const [, m, e] = ivDecompose(x);
  if (m === (1n << 52n)) return ivRoundPos(1n, BigInt(e + 52) * k, up);
  const ball = ivPowPosBall(x, k);
  return up ? ivRoundPos(ball[2], ball[3], true) : ivRoundPos(ball[0], ball[1], false);
}
function ivInvPowPos(x, k, up) {
  if (x === 1) return 1;
  const [, m, e] = ivDecompose(x);
  if (m === (1n << 52n)) return ivRoundPos(1n, -BigInt(e + 52) * k, up);
  const ball = ivPowPosBall(x, k);
  const num = 1n << BigInt(2 * IV_POW_BITS);
  if (up) return ivRoundPos(ivDivCeilU(num, ball[0]), -BigInt(2 * IV_POW_BITS) - ball[1], true);
  return ivRoundPos(num / ball[2], -BigInt(2 * IV_POW_BITS) - ball[3], false);
}
function ivPowSignedPos(x, k, up) {
  if (x === 0) return 0;
  if (x > 0) return ivPowPos(x, k, up);
  return ivCanonZero(-ivPowPos(-x, k, !up));
}
function ivPowi(lo, hi, n) {
  const [a, b] = ivValidate(lo, hi);
  if (n === 0n) return [1, 1];
  if (n === 1n) return [a, b];
  if (n === 2n) return ivSqr(a, b);
  const even = (n & 1n) === 0n;
  if (n > 0n) {
    if (even) {
      if (a <= 0 && b >= 0) return [0, ivPowPos(Math.max(-a, b), n, true)];
      if (a > 0) return [ivPowPos(a, n, false), ivPowPos(b, n, true)];
      return [ivPowPos(-b, n, false), ivPowPos(-a, n, true)];
    }
    return [ivPowSignedPos(a, n, false), ivPowSignedPos(b, n, true)];
  }
  if (a <= 0 && b >= 0) refuse("negative power of interval containing zero");
  const k = -n;
  if (a > 0) return [ivInvPowPos(b, k, false), ivInvPowPos(a, k, true)];
  if (even) return [ivInvPowPos(-a, k, false), ivInvPowPos(-b, k, true)];
  return [ivCanonZero(-ivInvPowPos(-b, k, true)), ivCanonZero(-ivInvPowPos(-a, k, false))];
}
function ivExpSmallPoint(t) {
  const one = 1n << BigInt(IV_EXP_SCALE);
  if (t === 0n) return [one, one];
  const neg = t < 0n;
  const a = neg ? -t : t;
  let termLo = one, termHi = one, sumLo = one, sumHi = one;
  for (let j = 1n; j <= 18n; j++) {
    const denom = j << BigInt(IV_EXP_SCALE);
    termLo = (termLo * a) / denom;
    termHi = ivDivCeilU(termHi * a, denom);
    if (neg && (j & 1n) === 1n) { sumLo -= termHi; sumHi -= termLo; }
    else { sumLo += termLo; sumHi += termHi; }
  }
  if (neg) sumLo -= 1n; else sumHi += 1n;
  return [sumLo, sumHi];
}
function ivExpDyadic(x) {
  const bigX = ivExactFixed(x, IV_EXP_SCALE);
  const twoLn2 = IV_LN2_160 << 1n;
  const num = bigX < 0n ? (bigX << 1n) - IV_LN2_160 : (bigX << 1n) + IV_LN2_160;
  const k = num / twoLn2;
  const ln2Hi = IV_LN2_160 + 1n;
  const [rLo, rHi] = k >= 0n
    ? [bigX - ln2Hi * k, bigX - IV_LN2_160 * k]
    : [bigX - IV_LN2_160 * k, bigX - ln2Hi * k];
  const tLo = ivShrFloor(rLo, 8);
  const tHi = ivShrCeil(rHi, 8);
  let sLo = ivExpSmallPoint(tLo)[0];
  let sHi = ivExpSmallPoint(tHi)[1];
  for (let i = 0; i < 8; i++) {
    sLo = (sLo * sLo) >> BigInt(IV_EXP_SCALE);
    sHi = ivShrCeilU(sHi * sHi, IV_EXP_SCALE);
  }
  return [sLo, sHi, k];
}
function ivExpPoint(x, up) {
  if (x === 0) return 1;
  if (x >= 710) refuse("interval has no finite enclosure");
  if (x <= -746) return up ? Number.MIN_VALUE : 0;
  if (Math.abs(x) <= 2 ** -60) {
    return x > 0 ? (up ? nextFloat(1, true) : 1) : (up ? 1 : nextFloat(1, false));
  }
  const [sLo, sHi, k] = ivExpDyadic(x);
  const exp = k - BigInt(IV_EXP_SCALE);
  return up ? ivRoundPos(sHi, exp, true) : ivRoundPos(sLo, exp, false);
}
function ivExp(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  return [ivExpPoint(a, false), ivExpPoint(b, true)];
}
function ivAtanhNonneg(aLo, aHi) {
  const a2Lo = (aLo * aLo) >> BigInt(IV_EXP_SCALE);
  const a2Hi = ivShrCeilU(aHi * aHi, IV_EXP_SCALE);
  let pLo = aLo, pHi = aHi, sLo = aLo, sHi = aHi;
  for (let j = 1n; j <= 35n; j++) {
    pLo = (pLo * a2Lo) >> BigInt(IV_EXP_SCALE);
    pHi = ivShrCeilU(pHi * a2Hi, IV_EXP_SCALE);
    const d = 2n * j + 1n;
    sLo += pLo / d;
    sHi += ivDivCeilU(pHi, d);
  }
  sHi += 1n;
  return [sLo, sHi];
}
function ivLnPoint(x, up) {
  if (x === 1) return 0;
  const [, m, e] = ivDecompose(x);
  const p = BigInt(e + 52);
  const SQRT2_52 = 6369051672525773n;
  const [k, uNum, uDen] = m >= SQRT2_52 ? [p + 1n, m, 1n << 53n] : [p, m, 1n << 52n];
  const negY = uNum < uDen;
  const numAbs = negY ? uDen - uNum : uNum - uDen;
  const den = uNum + uDen;
  let lnULo = 0n, lnUHi = 0n;
  if (numAbs !== 0n) {
    const scaled = numAbs << BigInt(IV_EXP_SCALE);
    const yLo = scaled / den;
    const yHi = ivDivCeilU(scaled, den);
    const [aLo, aHi] = ivAtanhNonneg(yLo, yHi);
    const twoLo = aLo << 1n, twoHi = aHi << 1n;
    if (negY) { lnULo = -twoHi; lnUHi = -twoLo; }
    else { lnULo = twoLo; lnUHi = twoHi; }
  }
  const ln2Hi = IV_LN2_160 + 1n;
  const [resLo, resHi] = k >= 0n
    ? [IV_LN2_160 * k + lnULo, ln2Hi * k + lnUHi]
    : [ln2Hi * k + lnULo, IV_LN2_160 * k + lnUHi];
  return up ? ivDyadicToF64(resHi, -IV_EXP_SCALE, true) : ivDyadicToF64(resLo, -IV_EXP_SCALE, false);
}
function ivLn(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  if (a <= 0) refuse("ln of non-positive interval");
  return [ivLnPoint(a, false), ivLnPoint(b, true)];
}
function ivSinhPos(x, up) {
  if (x === 0) return 0;
  if (x <= 2 ** -30) return up ? nextFloat(x, true) : x;
  if (x >= 712) refuse("interval has no finite enclosure");
  const [eLo, eHi, k] = ivExpDyadic(x);
  if (k > 100n) {
    const exp = k - BigInt(IV_EXP_SCALE) - 1n;
    return up ? ivRoundPos(eHi, exp, true) : ivRoundPos(eLo - 1n, exp, false);
  }
  const [mLo, mHi, mk] = ivExpDyadic(-x);
  const diff = k - mk;
  const numLo = (eLo << diff) - mHi;
  const numHi = (eHi << diff) - mLo;
  const exp = mk - BigInt(IV_EXP_SCALE) - 1n;
  return up ? ivRoundPos(numHi, exp, true) : ivRoundPos(numLo, exp, false);
}
function ivSinhPoint(x, up) {
  if (x === 0) return 0;
  if (x > 0) return ivSinhPos(x, up);
  return ivCanonZero(-ivSinhPos(-x, !up));
}
function ivSinh(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  return [ivSinhPoint(a, false), ivSinhPoint(b, true)];
}
function ivCoshPos(x, up) {
  if (x === 0) return 1;
  if (x <= 2 ** -30) return up ? nextFloat(1, true) : 1;
  if (x >= 712) refuse("interval has no finite enclosure");
  const [eLo, eHi, k] = ivExpDyadic(x);
  let val;
  if (k > 100n) {
    const exp = k - BigInt(IV_EXP_SCALE) - 1n;
    val = up ? ivRoundPos(eHi + 1n, exp, true) : ivRoundPos(eLo, exp, false);
  } else {
    const [mLo, mHi, mk] = ivExpDyadic(-x);
    const diff = k - mk;
    const numLo = (eLo << diff) + mLo;
    const numHi = (eHi << diff) + mHi;
    const exp = mk - BigInt(IV_EXP_SCALE) - 1n;
    val = up ? ivRoundPos(numHi, exp, true) : ivRoundPos(numLo, exp, false);
  }
  return up ? val : Math.max(val, 1);
}
function ivCosh(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  if (a <= 0 && b >= 0) return [1, ivCoshPos(Math.max(-a, b), true)];
  if (a > 0) return [ivCoshPos(a, false), ivCoshPos(b, true)];
  return [ivCoshPos(-b, false), ivCoshPos(-a, true)];
}
function ivAtanSmallNonneg(v) {
  const v2Lo = (v * v) >> BigInt(IV_EXP_SCALE);
  const v2Hi = ivShrCeilU(v * v, IV_EXP_SCALE);
  let pLo = v, pHi = v, sLo = v, sHi = v;
  for (let j = 1n; j <= 25n; j++) {
    pLo = (pLo * v2Lo) >> BigInt(IV_EXP_SCALE);
    pHi = ivShrCeilU(pHi * v2Hi, IV_EXP_SCALE);
    const d = 2n * j + 1n;
    const qLo = pLo / d, qHi = ivDivCeilU(pHi, d);
    if ((j & 1n) === 1n) { sLo -= qHi; sHi -= qLo; }
    else { sLo += qLo; sHi += qHi; }
  }
  sHi += 1n;
  return [sLo, sHi];
}
function ivAtanPos(x, up) {
  if (x === 0) return 0;
  if (x <= 2 ** -30) return up ? x : nextFloat(x, false);
  if (x >= 2 ** 60) return ivFromBits(up ? 0x3ff921fb54442d19n : 0x3ff921fb54442d18n);
  const one = 1n << BigInt(IV_EXP_SCALE);
  const oneSq = 1n << BigInt(2 * IV_EXP_SCALE);
  const bigX = ivExactFixed(x, IV_EXP_SCALE);
  const invert = bigX > one;
  let [uLo, uHi] = invert ? [oneSq / bigX, ivDivCeilU(oneSq, bigX)] : [bigX, bigX];
  for (let i = 0; i < 3; i++) {
    const sHi = exactSqrt(oneSq + uLo * uLo) + 1n;
    const nextLo = (uLo << BigInt(IV_EXP_SCALE)) / (one + sHi);
    const sLo = exactSqrt(oneSq + uHi * uHi);
    const nextHi = ivDivCeilU(uHi << BigInt(IV_EXP_SCALE), one + sLo);
    uLo = nextLo; uHi = nextHi;
  }
  const aLo = ivAtanSmallNonneg(uLo)[0] << 3n;
  const aHi = ivAtanSmallNonneg(uHi)[1] << 3n;
  const [resLo, resHi] = invert ? [IV_PI_HALF_160 - aHi, (IV_PI_HALF_160 + 1n) - aLo] : [aLo, aHi];
  return up ? ivDyadicToF64(resHi, -IV_EXP_SCALE, true) : ivDyadicToF64(resLo, -IV_EXP_SCALE, false);
}
function ivAtanPoint(x, up) {
  if (x === 0) return 0;
  if (x > 0) return ivAtanPos(x, up);
  return ivCanonZero(-ivAtanPos(-x, !up));
}
function ivAtan(lo, hi) {
  const [a, b] = ivValidate(lo, hi);
  return [ivAtanPoint(a, false), ivAtanPoint(b, true)];
}
function ivTwoOverPiScaled(x) {
  if (x === 0) return [0n, 0n];
  if (Math.abs(x) <= 2 ** -30) {
    // Sound enclosure: 0 < |x * (2/pi)| < 2^-30 for 0 < |x| <= 2^-30.
    const bound = 1n << BigInt(IV_TRIG_SCALE - 30);
    return x > 0 ? [0n, bound] : [-bound, 0n];
  }
  const [neg, m, e] = ivDecompose(x);
  const prodLo = m * IV_TWO_OVER_PI_1280;
  const prodHi = m * (IV_TWO_OVER_PI_1280 + 1n);
  const shift = 1280 - IV_TRIG_SCALE - e;
  const uAbsLo = prodLo >> BigInt(shift);
  const uAbsHi = ivShrCeilU(prodHi, shift);
  return neg ? [-uAbsHi, -uAbsLo] : [uAbsLo, uAbsHi];
}
function ivMulIntervalScaled(aLo, aHi, bLo, bHi, scale) {
  const p1 = aLo * bLo, p2 = aLo * bHi, p3 = aHi * bLo, p4 = aHi * bHi;
  let minP = p1, maxP = p1;
  for (const p of [p2, p3, p4]) { if (p < minP) minP = p; if (p > maxP) maxP = p; }
  return [ivShrFloor(minP, scale), ivShrCeil(maxP, scale)];
}
function ivSinSmallNonneg(v) {
  if (v === 0n) return [0n, 0n];
  const v2Lo = (v * v) >> BigInt(IV_TRIG_SCALE);
  const v2Hi = ivShrCeilU(v * v, IV_TRIG_SCALE);
  let termLo = v, termHi = v, sLo = v, sHi = v;
  for (let j = 1n; j <= 25n; j++) {
    const fact = (2n * j * (2n * j + 1n)) << BigInt(IV_TRIG_SCALE);
    termLo = (termLo * v2Lo) / fact;
    termHi = ivDivCeilU(termHi * v2Hi, fact);
    if ((j & 1n) === 1n) { sLo -= termHi; sHi -= termLo; }
    else { sLo += termLo; sHi += termHi; }
  }
  sHi += 1n;
  return [sLo, sHi];
}
function ivSinSmallSigned(v) {
  if (v < 0n) { const [lo, hi] = ivSinSmallNonneg(-v); return [-hi, -lo]; }
  return ivSinSmallNonneg(v);
}
function ivCosSmallNonneg(v) {
  const one = 1n << BigInt(IV_TRIG_SCALE);
  if (v === 0n) return [one, one];
  const v2Lo = (v * v) >> BigInt(IV_TRIG_SCALE);
  const v2Hi = ivShrCeilU(v * v, IV_TRIG_SCALE);
  let termLo = one, termHi = one, sLo = one, sHi = one;
  for (let j = 1n; j <= 25n; j++) {
    const fact = ((2n * j - 1n) * (2n * j)) << BigInt(IV_TRIG_SCALE);
    termLo = (termLo * v2Lo) / fact;
    termHi = ivDivCeilU(termHi * v2Hi, fact);
    if ((j & 1n) === 1n) { sLo -= termHi; sHi -= termLo; }
    else { sLo += termLo; sHi += termHi; }
  }
  sHi += 1n;
  return [sLo, sHi];
}
function ivTrigPoint(x, isCos, uLo, uHi) {
  if (x === 0) return isCos ? [1, 1] : [0, 0];
  if (Math.abs(x) <= 2 ** -30) {
    if (isCos) return [nextFloat(1, false), 1];
    return x > 0 ? [nextFloat(x, false), x] : [x, nextFloat(x, true)];
  }
  const half = 1n << BigInt(IV_TRIG_SCALE - 1);
  const q = ivShrFloor(uLo + half, IV_TRIG_SCALE);
  const qScaled = q << BigInt(IV_TRIG_SCALE);
  const fLo = uLo - qScaled, fHi = uHi - qScaled;
  const [rLo, rHi] = ivMulIntervalScaled(fLo, fHi, IV_PI_HALF_200, IV_PI_HALF_200 + 1n, IV_TRIG_SCALE);
  const qMod = Number(q & 3n);
  const phase = isCos ? (qMod + 1) & 3 : qMod;
  let valLo, valHi;
  if (phase === 0) {
    valLo = ivSinSmallSigned(rLo)[0];
    valHi = ivSinSmallSigned(rHi)[1];
  } else if (phase === 2) {
    const lo = ivSinSmallSigned(rLo)[0], hi = ivSinSmallSigned(rHi)[1];
    valLo = -hi; valHi = -lo;
  } else {
    const absLo = magnitude(rLo), absHi = magnitude(rHi);
    const absMax = absLo > absHi ? absLo : absHi;
    const absMin = rLo <= 0n && rHi >= 0n ? 0n : (absLo < absHi ? absLo : absHi);
    const cLo = ivCosSmallNonneg(absMax)[0], cHi = ivCosSmallNonneg(absMin)[1];
    if (phase === 1) { valLo = cLo; valHi = cHi; }
    else { valLo = -cHi; valHi = -cLo; }
  }
  const lo = Math.max(-1, Math.min(1, ivDyadicToF64(valLo, -IV_TRIG_SCALE, false)));
  const hi = Math.max(-1, Math.min(1, ivDyadicToF64(valHi, -IV_TRIG_SCALE, true)));
  return [ivCanonZero(lo), ivCanonZero(hi)];
}
function ivTrig(lo, hi, isCos) {
  const [a, b] = ivValidate(lo, hi);
  const width = b - a;
  if (!Number.isFinite(width) || width >= 6.29) return [-1, 1];
  const [uaLo, uaHi] = ivTwoOverPiScaled(a);
  const [ubLo, ubHi] = ivTwoOverPiScaled(b);
  const [aLo, aHi] = ivTrigPoint(a, isCos, uaLo, uaHi);
  const [bLo, bHi] = a === b ? [aLo, aHi] : ivTrigPoint(b, isCos, ubLo, ubHi);
  let outLo = Math.min(aLo, bLo), outHi = Math.max(aHi, bHi);
  const nStart = ivShrCeil(uaLo, IV_TRIG_SCALE);
  const nEnd = ivShrFloor(ubHi, IV_TRIG_SCALE);
  const maxRes = isCos ? 0 : 1, minRes = isCos ? 2 : 3;
  for (let n = nStart; n <= nEnd; n++) {
    const rem = Number(n & 3n);
    if (rem === maxRes) outHi = 1;
    if (rem === minRes) outLo = -1;
    if (outLo === -1 && outHi === 1) break;
  }
  return [ivCanonZero(Math.max(-1, Math.min(1, outLo))), ivCanonZero(Math.max(-1, Math.min(1, outHi)))];
}
function intervalOp(op, a, span) {
  switch (op) {
    case "sqr": return variant("@tuple", ivSqr(a[0], a[1]), span);
    case "sqrt": return variant("@tuple", ivSqrt(a[0], a[1]), span);
    case "exp": return variant("@tuple", ivExp(a[0], a[1]), span);
    case "ln": return variant("@tuple", ivLn(a[0], a[1]), span);
    case "sin": return variant("@tuple", ivTrig(a[0], a[1], false), span);
    case "cos": return variant("@tuple", ivTrig(a[0], a[1], true), span);
    case "atan": return variant("@tuple", ivAtan(a[0], a[1]), span);
    case "sinh": return variant("@tuple", ivSinh(a[0], a[1]), span);
    case "cosh": return variant("@tuple", ivCosh(a[0], a[1]), span);
    case "powi": return variant("@tuple", ivPowi(a[0], a[1], a[2]), span);
  }
  const bounds = (lo, hi) => {
    if (!Number.isFinite(lo) || !Number.isFinite(hi)) refuse("non-finite interval endpoint");
    const pair = [floatRatio(lo), floatRatio(hi)];
    if (ratioOrder(pair[0], pair[1]) > 0n) refuse("reversed interval");
    return pair;
  };
  const [x, y] = bounds(a[0], a[1]);
  let lo, hi;
  if (op === "new") [lo, hi] = [x, y];
  else {
    const [u, v] = bounds(a[2], a[3]);
    if (op === "add") [lo, hi] = [ratioArith("add", x, u), ratioArith("add", y, v)];
    else if (op === "sub") [lo, hi] = [ratioArith("sub", x, v), ratioArith("sub", y, u)];
    else {
      if (op === "div" && u.n <= 0n && v.n >= 0n) refuse("divisor interval contains zero");
      const candidates = [ratioArith(op, x, u), ratioArith(op, x, v), ratioArith(op, y, u), ratioArith(op, y, v)];
      candidates.sort((p, q) => Number(ratioOrder(p, q)));
      [lo, hi] = [candidates[0], candidates[3]];
    }
  }
  return variant("@tuple", [outward(lo, true), outward(hi, false)], span);
}
// `BigInt.add(left, right)` and the other primitives: Ok(value) or Err(message).
function exactOp(name, args, span) {
  const [kind, op] = name.split(".");
  try {
    const value = kind === "BigInt" ? integerOp(op, args)
      : kind === "Interval" ? intervalOp(op, args, span)
      : ratioOp(kind, op, args);
    return variant("Ok", [value], span);
  } catch (e) {
    if (e instanceof ExactRefusal) return variant("Err", [e.message], span);
    throw e;
  }
}
// An operator on two std.exact records: division by zero traps with
// SHK-R002, a result over the size cap with SHK-R001.
function exactBinary(kind, a, op, b, span) {
  const method = { "+": "add", "-": "sub", "*": "mul", "/": "div", "%": "rem" }[op] ?? "compare";
  const [left, right] = [a.fields.canonical, b.fields.canonical];
  let value;
  try {
    value = kind === "BigInt" ? integerBinary(method, exactInteger(left), exactInteger(right))
      : kind === "Decimal" ? decimalBinary(method, left, right)
      : ratioOp("Rational", method, [left, right]);
  } catch (e) {
    if (!(e instanceof ExactRefusal)) throw e;
    fail(span, e.message === "division by zero" && method !== "compare" ? "SHK-R002" : "SHK-R001", e.message);
  }
  if (method === "compare")
    return op === "<" ? value < 0n : op === "<=" ? value <= 0n : op === ">" ? value > 0n : value >= 0n;
  return record(a.name, { canonical: value }, span);
}

export { exactOp, exactInteger, exactPower, exactGcd, exactSqrt, ExactRefusal, EXACT_OVER, EXACT_LIMIT };
import { fail, floatBits, record, textSize, variant } from "../wasmgc/values.mjs";
