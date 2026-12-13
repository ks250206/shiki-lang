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

// Non-overlapping matches from the left, as UTF-16 offsets. Like Rust, the
// empty pattern matches at every scalar boundary, including both ends.
function* matchOffsets(s, pat) {
  if (pat === "") {
    for (let i = 0; i <= s.length; i += s.codePointAt(i) > 0xffff ? 2 : 1) yield i;
    return;
  }
  for (let i = s.indexOf(pat); i >= 0; i = s.indexOf(pat, i + pat.length)) yield i;
}
// A non-negative count; anything beyond 2^53 behaves as unbounded.
function countLimit(n, op, span) {
  if (n < 0n) fail(span, "SHK-R007", "invalid " + op + " count");
  return n > 9007199254740991n ? Infinity : Number(n);
}
function splitText(s, pat, n) {
  const parts = [];
  if (n === 0) return parts;
  let start = 0;
  for (const i of matchOffsets(s, pat)) {
    if (parts.length + 1 >= n) break;
    parts.push(s.slice(start, i));
    start = i + pat.length;
  }
  parts.push(s.slice(start));
  return parts;
}
function replaceText(s, from, to, n, span) {
  const parts = splitText(s, from, n === Infinity ? Infinity : n + 1);
  if ((parts.length - 1) * textSize(to) > textLimit)
    fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  return checkedText(parts.join(to), span);
}
function trimMatches(s, set) {
  const chars = Array.from(s), drop = new Set(set);
  let start = 0, end = chars.length;
  while (start < end && drop.has(chars[start])) start++;
  while (end > start && drop.has(chars[end - 1])) end--;
  return chars.slice(start, end).join("");
}
// Char is a one-scalar string. Classification follows the Unicode
// properties used by Rust's char methods.
function charFromInt(n, span) {
  const ok = n >= 0n && n <= 0x10ffffn && !(n >= 0xd800n && n <= 0xdfffn);
  return variant(ok ? "Some" : "None", ok ? [String.fromCodePoint(Number(n))] : [], span);
}
function charRadix(r, span) {
  if (r < 2n || r > 36n) fail(span, "SHK-R007", "invalid radix: expected 2..=36");
  return Number(r);
}
function charDigit(c, radix) {
  const code = c.codePointAt(0);
  const d = code >= 48 && code <= 57 ? code - 48
    : code >= 97 && code <= 122 ? code - 87
    : code >= 65 && code <= 90 ? code - 55 : 99;
  return d < radix ? d : -1;
}
function charMethod(c, op, [a], span) {
  const code = c.codePointAt(0);
  switch (op) {
    case "is_alphabetic": return /\p{Alphabetic}/u.test(c);
    case "is_alphanumeric": return /[\p{Alphabetic}\p{N}]/u.test(c);
    case "is_whitespace": return /\p{White_Space}/u.test(c);
    case "is_uppercase": return /\p{Uppercase}/u.test(c);
    case "is_lowercase": return /\p{Lowercase}/u.test(c);
    case "is_numeric": return /\p{N}/u.test(c);
    case "is_ascii": return code < 128;
    case "is_ascii_alphabetic": return /^[A-Za-z]$/u.test(c);
    case "is_ascii_alphanumeric": return /^[0-9A-Za-z]$/u.test(c);
    case "is_ascii_digit": return /^[0-9]$/u.test(c);
    case "is_ascii_whitespace": return /^[\t\n\f\r ]$/u.test(c);
    case "is_ascii_uppercase": return /^[A-Z]$/u.test(c);
    case "is_ascii_lowercase": return /^[a-z]$/u.test(c);
    case "is_ascii_hexdigit": return /^[0-9A-Fa-f]$/u.test(c);
    case "is_digit": return charDigit(c, charRadix(a, span)) >= 0;
    case "to_digit": {
      const d = charDigit(c, charRadix(a, span));
      return d < 0 ? variant("None", [], span) : variant("Some", [BigInt(d)], span);
    }
    case "to_int": return BigInt(code);
    case "to_upper": return c.toUpperCase();
    case "to_lower": return c.toLowerCase();
  }
  fail(span, "SHK-B001", "unsupported Char method " + op);
}
