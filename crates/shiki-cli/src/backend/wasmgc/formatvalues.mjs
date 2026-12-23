// The names that documents.mjs and yamlread.mjs take from the JavaScript
// target's runtime, for the `shiki:formats` host (ADR 0368). There is no
// decoded type here: a YAML hint of `compiler/native_formats.shiki` stands in
// for the shape that guides plain scalars (ADR 0144).
class CodecData {
  constructor(message) { this.message = message; }
}
function dataError(message) { throw new CodecData(message); }

const formatEncoder = new TextEncoder();
const utf8Size = s => formatEncoder.encode(s).length;
// UTF-8 byte order, which is code point order.
function codeOrder(a, b) {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    let x = a.charCodeAt(i), y = b.charCodeAt(i);
    if (x === y) continue;
    if (x >= 0xd800 && y >= 0xd800) {
      x = x >= 0xe000 ? x - 0x800 : x + 0x2000;
      y = y >= 0xe000 ? y - 0x800 : y + 0x2000;
    }
    return x - y;
  }
  return a.length - b.length;
}

// The shortest digits that read back as x. When two of that length are
// equally near, Rust takes the larger one and JavaScript the even one.
function shortest(x) {
  const text = String(x);
  if (!Number.isFinite(x) || x === 0) return text;
  const [m, e] = x.toExponential().split("e");
  const digits = m.replace(".", "");
  const last = Number(digits.at(-1));
  if (last === 9) return text;
  const up = digits.slice(0, -1) + (last + 1);
  const candidate = up[0] + (up.length > 1 ? "." + up.slice(1) : "") + "e" + e;
  if (Number(candidate) !== x) return text;
  // x = mant * 2^exp exactly; the tie is x = (2 * digits + 1) * 10^k / 2.
  const bits = new BigUint64Array(new Float64Array([x]).buffer)[0];
  const biased = Number((bits >> 52n) & 0x7ffn);
  const fraction = bits & 0xfffffffffffffn;
  const exp = (biased || 1) - 1075;
  const k = Number(e) - (digits.length - 1);
  let left = 2n * (biased ? fraction | (1n << 52n) : fraction), right = 2n * BigInt(digits) + 1n;
  if (exp >= 0) left <<= BigInt(exp); else right <<= BigInt(-exp);
  if (k >= 0) right *= 10n ** BigInt(k); else left *= 10n ** BigInt(-k);
  return left === right ? candidate : text;
}
function numberText(value) {
  if (Object.is(value, -0)) return "-0";
  const [mantissa, exponent] = shortest(Math.abs(value)).split("e");
  if (!exponent) return String(value);
  const digits = mantissa.replace(".", "");
  const point = 1 + Number(exponent);
  return (value < 0 ? "-" : "") + (point <= 0 ? "0." + "0".repeat(-point) + digits :
    point >= digits.length ? digits.padEnd(point, "0") : digits.slice(0, point) + "." + digits.slice(point));
}

const hintAny = { k: "any" };
const hintRest = Symbol("rest");
let hintNames = [];
const prepared = shape => shape;
const codecNamed = index => {
  let shape = { k: "ref", name: index };
  for (let i = 0; i < 64 && shape?.k === "ref"; i++) shape = hintNames[shape.name];
  return shape === undefined || shape.k === "ref" ? hintAny : shape;
};
const fieldFor = (shape, key) => shape.shapes.has(key) ? key : shape.shapes.has(hintRest) ? hintRest : undefined;

// A hint as a shape: "*" any, "s" text, ["?", t], ["a", t], ["m", t],
// ["t", [t, ...]], ["r", {key: t}, rest?] and ["#", index] of a named hint.
function hintShape(v) {
  if (v === "s") return "Text";
  if (!Array.isArray(v)) return hintAny;
  const [tag, t, rest] = v;
  switch (tag) {
    case "?": return { k: "maybe", t: hintShape(t) };
    case "a": return { k: "array", t: hintShape(t) };
    case "m": return { k: "map", t: hintShape(t) };
    case "t": return { k: "tuple", ts: t.map(hintShape) };
    case "#": return { k: "ref", name: t };
    default: {
      const shapes = new Map(Object.entries(t).map(([key, field]) => [key, hintShape(field)]));
      if (rest !== undefined) shapes.set(hintRest, hintShape(rest));
      return { k: "record", shapes };
    }
  }
}
// The root shape of a hint, whose named hints stay in effect until the next.
function yamlHint(text) {
  hintNames = [];
  if (!text) return hintAny;
  const v = JSON.parse(text);
  if (v === null || typeof v !== "object" || Array.isArray(v)) return hintShape(v);
  hintNames = (v.d ?? []).map(hintShape);
  return hintShape(v.r);
}

export { CodecData, codeOrder, codecNamed, dataError, fieldFor, numberText, prepared, shortest, utf8Size, yamlHint };
