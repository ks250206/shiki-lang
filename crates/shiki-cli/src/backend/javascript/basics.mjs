// The Rust scalar/text runtime limits each newly produced string to 1 MiB.
const textLimit = 1048576;
// A replacement or a case conversion follows its input (ADR 0221): 16 MiB.
// The WasmGC host of WebGPU sets 1 MiB.
let mappedLimit = 16777216;
// What the last few long texts measure, the most recent first. One operation
// reads at most four: a text, a pattern, a replacement and the result.
function recall(entries, text) {
  for (let i = 0; i < entries.length; i++) {
    const found = entries[i];
    if (found.text !== text) continue;
    // An equal text takes the place: comparing two objects reads them all.
    found.text = text;
    for (let k = i; k > 0; k--) entries[k] = entries[k - 1];
    entries[0] = found;
    return found;
  }
}
function remember(entries, text, value) {
  entries.unshift({ text, value });
  if (entries.length > 4) entries.pop();
  return value;
}
// The UTF-8 length of s, as TextEncoder would encode it (a lone surrogate
// becomes U+FFFD, three bytes), without allocating the encoding. A search in
// the Core prelude asks for the sizes of its text and pattern at every match.
const sizedTexts = [];
function textSize(s) {
  const n = s.length;
  if (n >= 256) { const known = recall(sizedTexts, s); if (known) return known.value; }
  let size = n;
  for (let i = 0; i < n; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) continue;
    if (c < 0x800) size += 1;
    else if (c <= 0xdbff && c >= 0xd800 && i + 1 < n && (s.charCodeAt(i + 1) & 0xfc00) === 0xdc00) { size += 2; i++; }
    else size += 2;
  }
  if (n >= 256) remember(sizedTexts, s, size);
  return size;
}
// Stands for the UTF-8 length of s where it is only compared with a limit that
// it may reach: three bytes a code unit if they stay in the limit, otherwise
// the exact length.
function textBound(s, limit) {
  const most = s.length * 3;
  return most <= limit ? most : textSize(s);
}
// The parts as one text. `textBound` has to measure it if it is long. Reading
// all of it again after each `format` that extends a text takes quadratic time,
// so add up the lengths of the parts, one of which is then the text before.
function joinText(...parts) {
  let text = "";
  for (const part of parts) text += part;
  if (text.length > textLimit / 3) {
    let size = 0;
    for (const part of parts) size += textSize(part);
    remember(sizedTexts, text, size);
  }
  return text;
}
function checkedText(s, span) {
  // A UTF-16 code unit takes at most three UTF-8 bytes.
  if (s.length > textLimit / 3 && (s.length > textLimit || textSize(s) > textLimit))
    fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  return s;
}
function tooLarge(op, size, span) {
  fail(span, "SHK-R007", `String.${op} output is ${size} bytes, over the limit of ${mappedLimit} bytes (${mappedLimit / 1048576} MiB)`);
}
function mapCase(s, op, span) {
  const out = op === "to_upper" ? s.toUpperCase() : s.toLowerCase();
  // A UTF-16 code unit takes at most three UTF-8 bytes.
  if (out.length > mappedLimit / 3) {
    const size = textSize(out);
    if (size > mappedLimit) tooLarge(op, size, span);
  }
  return out;
}
function sizedString(s, op, a, b, span) {
  const invalid = () => fail(span, "SHK-R007", "invalid string count or output exceeds 1 MiB");
  if (op === "replace") {
    // Split on scalar boundaries for the empty needle. Do not interpret
    // dollar signs in the replacement as JavaScript substitution syntax.
    return replaceText(s, op, a, b, Infinity, span);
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
function formatField(value, spec, args = [], rendered = false) {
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
    s = rendered ? value : value?.shaped !== undefined ? nested(value.shaped, value.shape)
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
      if (!float) return null;
      s = split(!Number.isFinite(value) ? display(value) : generalText(value, Number(precision ?? 6), mode === "G", !!alternate));
    } else if (precision !== undefined || mode === "f" || mode === "e" || mode === "E") {
      if (!float) return null;
      s = split(!Number.isFinite(value) ? display(value) : mode === "e" || mode === "E" ? scientificText(value, n, mode) : fixed(value, BigInt(n)));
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
function formatValues([template, ...args], span, widths = "") {
  for (let i = 0; i < widths.length; ++i) {
    if (widths[i] === "h" || widths[i] === "b")
      args[i] = { narrow: args[i], dtype: widths[i] === "h" ? "F16" : "BF16" };
  }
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
      part = formatField(args[index], match[2] ?? "", args, widths[index] === "t");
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
  // The next call may extend this text. Do not read all of it again.
  if (exact && result.length >= 256) remember(sizedTexts, result, size);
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
// Like the Rust runtime, fail as soon as the output would exceed 16 MiB,
// before allocating the oversized result.
function replaceText(s, op, from, to, n, span) {
  const toSize = utf8Length(to, 0, to.length);
  // Only a failure counts the remaining matches.
  const invalid = () => {
    let count = 0;
    for (const _ of matchOffsets(s, from)) {
      if (count >= n) break;
      count++;
    }
    // The size can pass 2^53.
    tooLarge(op, BigInt(textSize(s)) + BigInt(count) * BigInt(toSize - textSize(from)), span);
  };
  let size = 0, start = 0, count = 0;
  const pieces = [];
  for (const i of matchOffsets(s, from)) {
    if (count++ >= n) break;
    size += utf8Length(s, start, i) + toSize;
    if (size > mappedLimit) invalid();
    pieces.push(s.slice(start, i), to);
    start = i + from.length;
  }
  size += utf8Length(s, start, s.length);
  if (size > mappedLimit) invalid();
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
function arrayWithCapacity(n, span) {
  if (n < 0n || n > 16777216n) fail(span, "SHK-R007", "invalid array length: expected 0..=16777216");
  return array([], span);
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
  totalBits.setBigUint64(0, bits);
  return totalBits.getFloat64(0);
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
// Packed change points generated by shiki-syntax/tests/selfhost_unicode.rs.
const xidRanges = [0,194,232,263,364,382,384,391,492,683,684,727,728,734,736,747,748,771,860,867,988,995,2824,2843,2888,2947,2964,2995,2996,3003,3004,3074,3523,3540,3547,3552,3567,3576,3583,3584,3611,3614,3619,3628,3635,3636,3643,3720,3727,4056,4063,4616,4622,4640,4651,5312,5319,5468,5475,5480,5507,5668,5679,5684,5702,5880,5886,5888,5894,5900,5906,5912,5918,5928,5955,6060,6079,6092,6210,6252,6275,6446,6568,6587,6594,6599,6992,6999,7002,7028,7038,7063,7070,7076,7082,7099,7106,7147,7156,7167,7168,7235,7238,7243,7362,7468,7479,7834,7879,7880,7938,7979,8110,8147,8152,8171,8172,8182,8184,8195,8282,8299,8302,8339,8342,8355,8358,8376,8451,8550,8560,8579,8620,8643,8736,8743,8768,8798,8835,9002,9096,9102,9235,9450,9463,9466,9539,9542,9571,9610,9616,9626,9664,9671,9734,9744,9751,9780,9791,9796,9807,9892,9899,9924,9931,9932,9947,9960,9970,9975,9978,10004,10014,10020,10030,10043,10044,10078,10080,10099,10104,10111,10122,10128,10138,10179,10184,10227,10228,10234,10236,10246,10256,10263,10284,10303,10308,10319,10404,10411,10436,10443,10448,10455,10460,10467,10472,10482,10484,10490,10508,10526,10532,10542,10552,10566,10568,10599,10612,10619,10620,10650,10699,10710,10712,10758,10768,10775,10808,10815,10824,10831,10916,10923,10948,10955,10960,10967,10984,10994,10999,11002,11032,11038,11048,11054,11064,11075,11076,11139,11146,11152,11162,11200,11239,11242,11264,11270,11280,11287,11316,11327,11332,11343,11428,11435,11460,11467,11472,11479,11496,11506,11511,11514,11540,11550,11556,11566,11576,11598,11616,11635,11640,11647,11658,11664,11674,11712,11719,11720,11786,11791,11792,11799,11820,11835,11844,11851,11864,11879,11884,11891,11892,11899,11904,11919,11924,11939,11948,11963,12008,12026,12044,12058,12068,12074,12088,12099,12100,12126,12128,12186,12224,12290,12311,12340,12347,12356,12363,12452,12459,12520,12530,12535,12538,12564,12570,12580,12586,12600,12630,12636,12643,12652,12659,12664,12675,12682,12688,12698,12736,12803,12806,12816,12823,12852,12859,12868,12875,12964,12971,13008,13015,13032,13042,13047,13050,13076,13082,13092,13098,13112,13142,13148,13171,13180,13187,13194,13200,13210,13248,13255,13262,13264,13314,13331,13364,13371,13380,13387,13550,13559,13562,13588,13594,13604,13610,13627,13628,13651,13662,13664,13695,13706,13712,13722,13760,13803,13824,13830,13840,13847,13916,13931,14024,14031,14064,14071,14072,14083,14108,14122,14124,14142,14164,14170,14172,14178,14208,14234,14272,14282,14288,14343,14534,14539,14542,14572,14595,14622,14652,14658,14696,14855,14860,14867,14868,14875,14892,14899,14992,14999,15000,15007,15046,15051,15054,15095,15096,15107,15124,15131,15132,15138,15164,15170,15208,15219,15232,15363,15364,15458,15464,15490,15528,15574,15576,15582,15584,15590,15592,15610,15619,15648,15655,15796,15814,15892,15898,15907,15926,15968,15974,16116,16154,16156,16387,16558,16639,16642,16680,16707,16730,16747,16762,16775,16778,16791,16798,16827,16838,16855,16906,16955,16958,17016,17027,17176,17183,17184,17207,17208,17219,17388,17395,18724,18731,18744,18755,18780,18787,18788,18795,18808,18819,18980,18987,19000,19011,19140,19147,19160,19171,19196,19203,19204,19211,19224,19235,19292,19299,19524,19531,19544,19555,19820,19830,19840,19878,19912,19971,20032,20099,20440,20451,20472,20487,22964,22975,23040,23047,23148,23171,23468,23483,23524,23555,23626,23640,23679,23754,23764,23811,23882,23888,23939,23988,23995,24004,24010,24016,24067,24274,24400,24415,24416,24435,24438,24440,24450,24488,24622,24632,24638,24680,24707,25060,25091,25254,25259,25260,25283,25560,25603,25724,25730,25776,25794,25840,25882,25923,26040,26051,26068,26115,26288,26307,26408,26434,26476,26627,26718,26736,26755,26966,27004,27010,27124,27134,27176,27202,27240,27295,27296,27330,27384,27390,27588,27650,27671,27858,27927,27956,27970,28008,28078,28112,28162,28175,28294,28347,28354,28395,28570,28624,28675,28818,28896,28930,28968,28983,28994,29035,29176,29187,29228,29251,29420,29431,29440,29506,29516,29522,29607,29622,29627,29650,29655,29662,29675,29676,29699,30466,30723,31832,31843,31864,31875,32024,32035,32056,32067,32096,32103,32104,32111,32112,32119,32120,32127,32248,32259,32468,32475,32500,32507,32508,32523,32532,32539,32564,32579,32592,32603,32624,32643,32692,32715,32724,32731,32756,32818,32824,33022,33028,33106,33108,33223,33224,33279,33280,33343,33408,33602,33652,33670,33672,33686,33732,33803,33804,33823,33824,33835,33872,33879,33880,33891,33912,33939,33940,33947,33948,33955,33956,33963,34024,34035,34048,34071,34088,34107,34108,34179,34340,45059,45972,45999,46014,46027,46032,46083,46232,46239,46240,46263,46264,46275,46496,46527,46528,46590,46595,46684,46723,46748,46755,46780,46787,46812,46819,46844,46851,46876,46883,46908,46915,46940,46947,46972,46978,47104,49175,49184,49287,49322,49344,49351,49368,49379,49396,49415,49756,49766,49772,49783,49792,49799,50158,50163,50176,50199,50368,50375,50748,50819,50944,51139,51200,53251,79616,79875,168500,168771,168952,168963,170036,170051,170114,170155,170160,170243,170430,170432,170450,170488,170495,170618,170627,170946,170952,171103,171136,171147,171556,171567,171896,171915,171916,171975,172042,172047,172058,172063,172078,172083,172174,172192,172210,172212,172291,172496,172546,172555,172754,172824,172866,172904,172930,173003,173024,173039,173040,173047,173054,173099,173210,173240,173251,173342,173392,173443,173556,173570,173587,173774,173828,173887,173890,173928,173955,173974,173979,174018,174059,174076,174083,174246,174300,174339,174350,174355,174386,174392,174402,174440,174467,174556,174571,174574,174587,174786,174791,174794,174807,174814,174823,174842,174851,174854,174859,174860,174959,174968,174979,175022,175040,175051,175062,175068,175111,175132,175143,175164,175175,175196,175235,175260,175267,175292,175299,175468,175475,175528,175539,175544,175555,176014,176044,176050,176056,176066,176104,176131,220816,220867,220956,220975,221168,254979,256440,256451,256872,257027,257052,257103,257120,257143,257146,257151,257188,257195,257244,257251,257268,257275,257276,257283,257288,257295,257300,257307,257736,257871,258424,258451,259320,259395,259648,259659,259872,260035,260072,260098,260160,260226,260288,260302,260308,260406,260416,260551,260552,260559,260560,260575,260576,260583,260584,260591,260592,260599,260600,260607,261108,261186,261224,261255,261356,261374,261376,261383,261484,261526,261531,261754,261763,261884,261899,261920,261931,261952,261963,261984,261995,262004,262147,262192,262199,262300,262307,262380,262387,262392,262399,262456,262467,262520,262659,263148,263427,263636,264182,264184,264707,264820,264835,265028,265090,265092,265219,265344,265399,265516,265539,265690,265708,265731,265848,265859,266000,266019,266048,266055,266072,266243,266872,266882,266920,266947,267088,267107,267248,267267,267424,267459,267664,267715,267756,267763,267820,267827,267852,267859,267864,267871,267912,267919,267976,267983,268008,268015,268020,268035,268240,268291,269532,269571,269656,269699,269728,269827,269848,269855,270020,270027,270080,270339,270360,270371,270372,270379,270552,270559,270564,270579,270580,270591,270680,270723,270812,270851,270972,271235,271308,271315,271320,271363,271448,271491,271592,271619,271720,271875,272096,272123,272128,272387,272390,272400,272406,272412,272434,272451,272464,272471,272480,272487,272600,272610,272620,272638,272640,272771,272884,272899,273012,273155,273184,273191,273302,273308,273411,273624,273667,273752,273795,273868,273923,273992,274435,274724,274947,275148,275203,275404,275459,275602,275616,275650,275688,275714,275755,275864,275878,275896,275903,275992,276995,277160,277166,277172,277187,277192,277259,277280,277294,277312,277351,277436,277442,277507,277620,277663,277664,277699,277786,277828,277955,278026,278040,278211,278292,278403,278492,278530,278543,278754,278812,278938,278983,278990,278999,279000,279038,279055,279234,279276,279306,279308,279363,279460,279490,279528,279554,279567,279710,279764,279770,279808,279827,279830,279839,279840,279875,280014,280016,280027,280028,280066,280079,280270,280327,280340,280358,280372,280378,280427,280428,280435,280436,280579,280648,280655,280754,280800,280826,280831,280838,280840,281091,281116,281123,281124,281131,281144,281151,281208,281215,281252,281283,281470,281516,281538,281576,281602,281616,281623,281652,281663,281668,281679,281764,281771,281796,281803,281808,281815,281832,281838,281847,281850,281876,281886,281892,281902,281912,281923,281924,281950,281952,281975,281994,282000,282010,282036,282050,282068,282115,282152,282159,282160,282171,282172,282179,282328,282335,282338,282372,282378,282380,282390,282392,282398,282412,282418,282439,282442,282447,282448,282502,282508,282627,282838,282911,282924,282946,282984,283002,283007,283016,283139,283330,283411,283416,283423,283424,283458,283496,284163,284350,284376,284386,284420,284515,284530,284536,284675,284866,284932,284947,284948,284994,285032,285187,285358,285411,285412,285442,285480,285506,285584,285699,285804,285814,285872,285890,285928,285955,285980,286723,286898,286956,287363,287618,287656,287743,287772,287783,287784,287795,287824,287831,287836,287843,287938,287960,287966,287972,287982,287999,288002,288007,288010,288016,288066,288104,288387,288416,288427,288582,288608,288618,288647,288648,288655,288658,288660,288771,288774,288815,288974,289003,289006,289020,289054,289056,289091,289094,289139,289322,289384,289399,289400,289475,289764,289835,289836,290178,290208,290563,290692,290754,290792,290819,290852,290859,291006,291036,291042,291075,291076,291138,291176,291275,291392,291402,291488,291494,291548,291843,291868,291875,291880,291887,292038,292060,292074,292076,292082,292088,292094,292123,292126,292128,292162,292200,292227,292248,292255,292260,292267,292394,292412,292418,292424,292430,292451,292452,292482,292520,292547,292720,292738,292776,292802,292807,292808,293763,293838,293852,293890,293899,293902,293907,293956,293963,294098,294124,294138,294156,294210,294252,294595,294596,294915,298600,299011,299456,299479,300304,300355,301596,310851,311236,311299,315584,315650,315655,315678,315736,315779,331756,331779,334108,361475,361594,361704,368643,370916,370947,371068,371074,371112,371139,371452,371458,371496,371523,371640,371650,371668,371715,371906,371932,371971,371984,372034,372072,372111,372192,372215,372288,374019,374196,374210,374248,375043,375296,375427,375524,375535,375632,375811,376108,376126,376131,376134,376352,376382,376399,376448,376707,376712,376719,376722,376724,376770,376779,376796,376835,406380,406527,406660,407043,407500,407555,411208,411267,411468,442307,442320,442327,442352,442359,442364,442371,443556,443595,443596,443715,443724,443735,443736,443795,443812,443843,445424,454659,455084,455107,455156,455171,455204,455235,455272,455286,455292,472002,472040,474114,474296,474306,474396,476318,476324,476566,476584,476598,476620,476654,476684,476694,476720,476842,476856,477450,477460,477506,477516,477550,477556,477566,477568,477698,477704,479235,479572,479579,479860,479867,479872,479883,479884,479895,479900,479911,479924,479931,479976,479983,479984,479991,480016,480023,480280,480287,480300,480311,480340,480347,480372,480379,480488,480495,480508,480515,480532,480539,480540,480555,480580,480587,481948,481955,482052,482059,482156,482163,482284,482291,482388,482395,482516,482523,482620,482627,482748,482755,482852,482859,482980,482987,483084,483091,483120,483130,483328,485378,485596,485614,485812,485846,485848,485906,485908,485998,486016,486022,486080,490499,491016,491075,491100,491319,491522,491548,491554,491620,491630,491656,491662,491668,491674,491692,491715,491960,492094,492096,492547,492724,492738,492767,492792,492802,492840,492859,492860,494147,494266,494268,494339,494514,494568,496451,496562,496616,497475,497594,497603,497606,497644,498435,498556,498563,498574,498579,498586,498591,498618,498627,498646,498648,498683,498688,499587,499612,499619,499632,499639,499644,499651,499708,499715,500500,500546,500572,500739,501010,501039,501040,501058,501096,505859,505872,505879,505984,505991,505996,506003,506004,506015,506016,506023,506060,506067,506080,506087,506088,506095,506096,506123,506124,506143,506144,506151,506152,506159,506160,506167,506176,506183,506188,506195,506196,506207,506208,506215,506216,506223,506224,506231,506232,506239,506240,506247,506252,506259,506260,506271,506284,506291,506316,506323,506336,506343,506356,506363,506364,506371,506408,506415,506480,506503,506512,506519,506536,506543,506608,520130,520168,524291,695168,695299,712828,712835,735928,735939,765828,765891,768376,778243,780408,786435,806188,806211,840168,999427,1044736,3671042,3672000];
function xid(code, bit) {
  let lo = 0, hi = xidRanges.length;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >>> 1;
    if ((xidRanges[mid] >>> 2) <= code) lo = mid;
    else hi = mid;
  }
  return (xidRanges[lo] & bit) !== 0;
}

function charMethod(c, op, [a], span) {
  const code = c.codePointAt(0);
  switch (op) {
    case "is_xid_start": return xid(code, 1);
    case "is_xid_continue": return xid(code, 2);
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
