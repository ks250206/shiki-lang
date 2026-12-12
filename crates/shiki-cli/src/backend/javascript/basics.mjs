// The Rust scalar/text runtime limits each newly produced string to 1 MiB.
const textLimit = 1048576;
function textSize(s) { return new TextEncoder().encode(s).length; }
function checkedText(s, span) {
  if (s.length > textLimit || textSize(s) > textLimit)
    fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  return s;
}
function sizedString(s, op, a, b, span) {
  const invalid = () => fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  if (op === "replace") {
    // Split on scalar boundaries for the empty needle. Do not interpret
    // dollar signs in the replacement as JavaScript substitution syntax.
    const parts = a === "" ? ["", ...s, ""] : s.split(a);
    if ((parts.length - 1) * textSize(b) > textLimit) invalid();
    return checkedText(parts.join(b), span);
  }
  if (a < 0n || a > BigInt(textLimit)) invalid();
  const n = Number(a);
  if (op === "repeat") {
    if (n * textSize(s) > textLimit) invalid();
    return s.repeat(n);
  }
  const count = Math.max(0, n - Array.from(s).length);
  const fill = Array.from(b);
  const pad = fill.length ? b.repeat(Math.floor(count / fill.length)) +
    fill.slice(0, count % fill.length).join("") : "";
  return checkedText(op === "pad_start" ? pad + s : s + pad, span);
}

function scalarPower(x, n, span) {
  if (typeof n === "number") {
    if (x === 1 || (x === -1 && Math.abs(n) === Infinity)) return 1;
    return Math.pow(x, n);
  }
  if (typeof x === "bigint") {
    if (n < 0n) fail(span, "SHK-R007", "negative integer exponent");
    const y = x ** (n < 64n ? n : 64n + (n & 1n));
    if (BigInt.asIntN(64, y) !== y) fail(span, "SHK-R001", "integer overflow");
    return y;
  }
  if (n < 0n) { n = -n; x = 1 / x; }
  let result = 1;
  while (n) {
    if (n & 1n) result *= x;
    n >>= 1n;
    if (n) x *= x;
  }
  return result;
}

// Decimal scientific formatting from the exact binary64 ratio. Rounding
// occurs once, with ties to even, including a carry into the next decade.
function scientificText(x, precision, symbol) {
  const bits = floatBits(x);
  const exponent = (bits >> 52n) & 2047n;
  const sig = (bits & ((1n << 52n) - 1n)) + (exponent ? 1n << 52n : 0n);
  const shift = (exponent || 1n) - 1075n;
  let p = sig << (shift > 0n ? shift : 0n);
  let q = 1n << (shift < 0n ? -shift : 0n);
  let e = sig ? String(p).length - String(q).length : 0;
  if (e < 0) p *= 10n ** BigInt(-e); else q *= 10n ** BigInt(e);
  if (sig && p < q) { --e; p *= 10n; }
  p *= 10n ** BigInt(precision);
  let rounded = p / q;
  const remainder = 2n * (p % q);
  if (remainder > q || (remainder === q && rounded % 2n)) ++rounded;
  if (rounded === 10n ** BigInt(precision + 1)) { rounded /= 10n; ++e; }
  const digits = String(rounded).padStart(precision + 1, "0");
  return (bits >> 63n ? "-" : "") + digits[0] + (precision ? "." + digits.slice(1) : "") + symbol + e;
}
function formatField(value, spec) {
  const parts = /^([0-9]*)(?:\.([0-9]+))?([eEf])?$/u.exec(spec);
  if (!parts) return null;
  const [, width, precision, mode] = parts;
  const n = Number(precision ?? 6);
  let s;
  if (precision !== undefined || mode) {
    if (!Number.isFinite(value) || n > 18) return null;
    s = mode === "e" || mode === "E" ? scientificText(value, n, mode) : fixed(value, BigInt(n));
  } else s = display(value);
  const pad = Math.max(0, Number(width) - Array.from(s).length);
  return pad + textSize(s) > textLimit ? null : " ".repeat(pad) + s;
}
function formatValues([template, ...args], span) {
  const invalid = () => fail(span, "SHK-R007", "invalid format, argument count or output length");
  let result = "", index = 0, offset = 0;
  for (const match of template.matchAll(/\{\{|\}\}|\{(?::([^{}]*))?\}|[{}]|[^{}]+/gu)) {
    const token = match[0];
    if (token === "{" || token === "}") invalid();
    let part = token;
    if (token === "{{" || token === "}}") part = token[0];
    else if (token.startsWith("{")) {
      if (index >= args.length) invalid();
      part = formatField(args[index++], match[1] ?? "");
      if (part === null) invalid();
    }
    offset += textSize(part);
    if (offset > textLimit) invalid();
    result += part;
  }
  if (index !== args.length) invalid();
  return result;
}
