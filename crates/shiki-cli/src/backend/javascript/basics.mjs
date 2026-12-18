// The Rust scalar/text runtime limits each newly produced string to 1 MiB.
const textLimit = 1048576;
// The UTF-8 length of s, as TextEncoder would encode it (a lone surrogate
// becomes U+FFFD, three bytes), without allocating the encoding.
function textSize(s) {
  const n = s.length;
  let size = n;
  for (let i = 0; i < n; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) continue;
    if (c < 0x800) size += 1;
    else if (c <= 0xdbff && c >= 0xd800 && i + 1 < n && (s.charCodeAt(i + 1) & 0xfc00) === 0xdc00) { size += 2; i++; }
    else size += 2;
  }
  return size;
}
function checkedText(s, span) {
  // A UTF-16 code unit takes at most three UTF-8 bytes.
  if (s.length > textLimit / 3 && (s.length > textLimit || textSize(s) > textLimit))
    fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  return s;
}
function sizedString(s, op, a, b, span) {
  const invalid = () => fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  if (op === "replace") {
    // Split on scalar boundaries for the empty needle. Do not interpret
    // dollar signs in the replacement as JavaScript substitution syntax.
    return replaceText(s, a, b, Infinity, span);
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
    return fmPow(x, n);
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
// `{:g}` as basics::general: significant digits, the shorter notation and
// no trailing zeros unless `#` keeps them.
function generalText(x, precision, upper, keep) {
  const p = Math.max(1, precision);
  const sci = scientificText(x, p - 1, "e");
  const [mantissa, e] = sci.split("e");
  const exponent = Number(e);
  const trim = t => keep || !t.includes(".") ? t : t.replace(/0+$/u, "").replace(/\.$/u, "");
  if (exponent < -4 || exponent >= p) return trim(mantissa) + (upper ? "E" : "e") + exponent;
  return trim(fixed(x, BigInt(Math.max(0, p - 1 - exponent))));
}
// Separators between groups of the integer part (basics::grouped).
function groupedText(s, separator, size) {
  const prefix = /^0[xbo]/u.test(s) ? 2 : 0;
  const rest = s.slice(prefix);
  const match = (size === 3 ? /^[0-9]*/u : /^[0-9a-fA-F]*/u).exec(rest)[0];
  let out = "";
  for (let i = 0; i < match.length; i++) {
    if (i > 0 && (match.length - i) % size === 0) out += separator;
    out += match[i];
  }
  return s.slice(0, prefix) + out + rest.slice(match.length);
}
// `[[fill]align][+][#][0][width][,|_][.precision][type]`, as basics::FormatSpec;
// width and precision may be `N$`, taken from argument N (ADR 0123).
function formatField(value, spec, args = []) {
  // `{}`: the display text, as the general path below produces it.
  if (spec === "") {
    const s = value?.shaped !== undefined ? display(value.shaped, value.shape)
      : display(value?.narrow !== undefined ? shown(value.narrow, value.dtype) : value);
    return s.length > textLimit / 3 && textSize(s) > textLimit ? null : s;
  }
  const parts = /^(?:(.)?([<>^]))?(\+)?(#)?(0)?(?:([0-9]+)(\$)?)?([,_])?(?:\.([0-9]+)(\$)?)?([eEfxXbogG?])?$/su.exec(spec);
  if (!parts) return null;
  let [, fill = " ", align, plus, alternate, zero, width = "", widthArg, group, precision, precisionArg, mode] = parts;
  if (align === undefined && fill !== " ") return null;
  const argument = (i, limit) => {
    const n = args[Number(i)];
    return typeof n === "bigint" && n >= 0n && n <= BigInt(limit) ? String(n) : null;
  };
  if (widthArg && (width = argument(width, textLimit)) === null) return null;
  if (precisionArg && (precision = argument(precision, 18)) === null) return null;
  if (Number(width) > textLimit || (precision !== undefined && Number(precision) > 18)) return null;
  const radix = { x: 16, X: 16, b: 2, o: 8 }[mode];
  if (radix && precision !== undefined) return null;
  if (group && (zero || mode === "e" || mode === "E" || mode === "?" || (radix && group === ","))) return null;
  const n = Number(precision ?? 6);
  let negative = false, s;
  const split = text => text.startsWith("-") ? (negative = true, text.slice(1)) : text;
  if (mode === "?") {
    if (precision !== undefined || plus || alternate || zero) return null;
    s = value?.shaped !== undefined ? nested(value.shaped, value.shape)
      : nested(value?.narrow !== undefined ? shown(value.narrow, value.dtype) : value);
  } else if (value?.shaped !== undefined
    && !(typeof value.shaped === "number" && typeof value.shape === "string" && value.shape !== "c")) {
    if (precision !== undefined || plus || alternate || zero || group || mode) return null;
    s = display(value.shaped, value.shape);
  } else {
    if (value?.shaped !== undefined) value = { narrow: value.shaped, dtype: value.shape };
    // A narrow float shows its shortest form; precision uses its exact value.
    if (value?.narrow !== undefined)
      value = precision !== undefined || mode ? value.narrow : shown(value.narrow, value.dtype);
    const integer = typeof value === "bigint", float = typeof value === "number";
    if (mode === "g" || mode === "G") {
      if (!float || !Number.isFinite(value)) return null;
      s = split(generalText(value, Number(precision ?? 6), mode === "G", !!alternate));
    } else if (precision !== undefined || mode === "f" || mode === "e" || mode === "E") {
      if (!float || !Number.isFinite(value)) return null;
      s = split(mode === "e" || mode === "E" ? scientificText(value, n, mode) : fixed(value, BigInt(n)));
    } else if (radix) {
      if (!integer) return null;
      s = split(value.toString(radix));
      if (mode === "X") s = s.toUpperCase();
      if (alternate) s = { 16: "0x", 2: "0b", 8: "0o" }[radix] + s;
    } else {
      if (alternate || ((plus || zero || group) && !integer && !float)) return null;
      s = integer || float ? split(display(value)) : display(value);
    }
    if (group && (radix === 16 || !/[eE]/u.test(s))) s = groupedText(s, group, radix ? 4 : 3);
  }
  const sign = negative ? "-" : plus && s !== "NaN" ? "+" : "";
  const pad = Math.max(0, Number(width) - Array.from(sign + s).length);
  if (pad * textSize(fill) + textSize(sign + s) > textLimit) return null;
  if (zero) {
    const at = alternate && radix ? 2 : 0;
    return sign + s.slice(0, at) + "0".repeat(pad) + s.slice(at);
  }
  const before = align === "<" ? 0 : align === "^" ? Math.floor(pad / 2) : pad;
  return fill.repeat(before) + sign + s + fill.repeat(pad - before);
}
function formatValues([template, ...args], span) {
  const invalid = () => fail(span, "SHK-R007", "invalid format, argument count or output length");
  // `size` bounds the UTF-8 length of the result by three bytes a code
  // unit, and is exact once that bound passes the limit, so a long text
  // is measured at most once.
  let result = "", next = 0, size = 0, exact = false;
  const used = args.map(() => false);
  for (const match of template.matchAll(/\{\{|\}\}|\{([0-9]*)(?::([^{}]*))?\}|[{}]|[^{}]+/gu)) {
    const token = match[0];
    if (token === "{" || token === "}") invalid();
    let part = token;
    if (token === "{{" || token === "}}") part = token[0];
    else if (token.startsWith("{")) {
      const index = match[1] === "" ? next++ : Number(match[1]);
      if (index >= args.length) invalid();
      used[index] = true;
      // Arguments named as a width or precision (`{:1$}`) count as used.
      for (const m of (match[2] ?? "").matchAll(/([0-9]+)\$/gu)) {
        if (Number(m[1]) >= args.length) invalid();
        used[Number(m[1])] = true;
      }
      part = formatField(args[index], match[2] ?? "", args);
      if (part === null) invalid();
    }
    if (exact) size += textSize(part);
    else if ((size += part.length * 3) > textLimit) {
      size = textSize(result) + textSize(part);
      exact = true;
    }
    if (size > textLimit) invalid();
    result += part;
  }
  if (used.includes(false)) invalid();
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
// UTF-8 length of s[start..end) without allocating.
function utf8Length(s, start, end) {
  let n = 0;
  for (let i = start; i < end; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xd800 && c <= 0xdbff) { n += 4; i++; }
    else n += 3;
  }
  return n;
}
// Like the Rust runtime, fail as soon as the output would exceed 1 MiB,
// before allocating the oversized result.
function replaceText(s, from, to, n, span) {
  const invalid = () => fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  const toSize = utf8Length(to, 0, to.length);
  let size = 0, start = 0, count = 0;
  const pieces = [];
  for (const i of matchOffsets(s, from)) {
    if (count++ >= n) break;
    size += utf8Length(s, start, i) + toSize;
    if (size > textLimit) invalid();
    pieces.push(s.slice(start, i), to);
    start = i + from.length;
  }
  size += utf8Length(s, start, s.length);
  if (size > textLimit) invalid();
  pieces.push(s.slice(start));
  return pieces.join("");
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
// Static builtins (ADR 0115).
function arrayFilled(n, value, span) {
  if (n < 0n || n > 16777216n) fail(span, "SHK-R007", "invalid array length: expected 0..=16777216");
  return array(Array.from({ length: Number(n) }, () => value), span);
}
function arrayFromFn(ctx, n, f, span) {
  if (n < 0n || n > 16777216n) fail(span, "SHK-R007", "invalid array length: expected 0..=16777216");
  const items = [];
  for (let i = 0n; i < n; i++) items.push(invoke(ctx, f, span, i));
  return array(items, span);
}
function parseRadix(s, r, span) {
  if (r < 2n || r > 36n) fail(span, "SHK-R007", "invalid radix: expected 2..=36");
  const radix = Number(r), body = s.replace(/^[+-]/u, "");
  const valid = body.length > 0 && Array.from(body).every(c => {
    const d = parseInt(c, 36);
    return /^[0-9a-zA-Z]$/u.test(c) && d < radix;
  });
  if (!valid) return variant("None", [], span);
  let n = 0n;
  for (const c of body) n = n * r + BigInt(parseInt(c, 36));
  if (s.startsWith("-")) n = -n;
  return BigInt.asIntN(64, n) === n ? variant("Some", [n], span) : variant("None", [], span);
}
function floatFromBits(bits) {
  const view = new DataView(new ArrayBuffer(8));
  view.setBigUint64(0, bits);
  return view.getFloat64(0);
}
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
    case "is_ascii_control": return code < 0x20 || code === 0x7f;
    case "is_ascii_graphic": return code >= 0x21 && code <= 0x7e;
    case "is_ascii_punctuation": return /^[!-\/:-@\[-`{-~]$/u.test(c);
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

// The record a checked constructor built for a literal or `..` update of a
// record with an invariant, or the trap of the violated invariant (ADR 0166).
function invariantResult(result, span) {
  if (result.tag === "Ok") return result.fields[0];
  fail(span, "SHK-R004", result.fields[0]);
}
