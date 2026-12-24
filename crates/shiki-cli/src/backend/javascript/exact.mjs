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
function intervalOp(op, a, span) {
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

export { exactOp };
import { fail, floatBits, record, textSize, variant } from "../wasmgc/values.mjs";
