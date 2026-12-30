// Same bounded, whole-file validation as standard/safetensors.rs. Use the
// JSON tape so duplicate escaped names and floating-point sizes cannot be
// silently accepted by JSON.parse. Tensor names are data, never JS properties.
class WeightError extends Error {}
function weightFail(message) { throw new WeightError(message); }

// Rust keeps each entry as raw text at first. A number that no size can hold,
// or an escape that is no text, is a fault of its entry, not of the header.
class WeightReader extends JsonTapeReader {
  // Only sizes matter, u64 without a sign: a JSON -0 is not one.
  number(i) {
    const token = this.match(/-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/y, i), end = i + token.length;
    const size = /^\d{1,20}$/.test(token) ? BigInt(token) : 1n << 64n;
    return [size < 1n << 64n ? { k: 2, v: size } : { k: 3 }, end];
  }
  // The text is null when an escape is half of a surrogate pair.
  string(i) {
    try {
      return super.string(i);
    } catch (e) {
      if (!(e instanceof JsonValueError)) throw e;
      return [null, i + this.match(/"(?:[^"\\\0-\x1f]|\\(?:["\\/bfnrt]|u[\da-fA-F]{4}))*"/y, i).length];
    }
  }
  match(token, i) {
    token.lastIndex = i;
    return token.exec(this.text)?.[0] ?? this.fail("invalid token");
  }
  // Nested duplicates are diagnosed by the descriptor or metadata decoder.
  checkKeys(entries, depth) {
    if (depth !== 0) return;
    if (entries.some(([key]) => key === null)) this.fail("invalid key");
    super.checkKeys(entries);
  }
}

function weightHeader(text) {
  if (!text.startsWith("{") || !text.endsWith("}")) weightFail("expected Safetensors header object");
  const reader = new WeightReader(text);
  try {
    const [root, end] = reader.value(0, 0);
    if (end === text.length) return root.v;
  } catch (e) {
    if (!(e instanceof JsonValueError)) throw e;
  }
  weightFail("invalid or duplicate header field");
}

function weightDescriptor(node) {
  if (node.k !== 6) weightFail("expected tensor descriptor object");
  const fields = new Map(node.v);
  const dtype = fields.get("dtype"), shape = fields.get("shape"), offsets = fields.get("data_offsets");
  const invalid = () => weightFail("invalid tensor descriptor");
  if (node.v.length !== 3 || dtype?.k !== 4 || dtype.v === null || shape?.k !== 5 || offsets?.k !== 5 || offsets.v.length !== 2)
    invalid();
  const size = x => x.k === 2 ? x.v : invalid();
  const [start, end] = offsets.v.map(size);
  return { dtype: dtype.v, shape: shape.v.map(d => Number(size(d))), start, end };
}

// The order of a BTreeMap<String, _>: by UTF-8 bytes, so by code points.
function weightOrder([a], [b]) {
  for (let i = 0; i < a.length && i < b.length; i++) {
    if (a.charCodeAt(i) === b.charCodeAt(i)) continue;
    const wide = c => c >= 0xd800 && c < 0xe000 ? c + 0x10000 : c;
    return wide(a.charCodeAt(i)) - wide(b.charCodeAt(i));
  }
  return a.length - b.length;
}

function weightLoad(bytes, wanted, cnn) {
  if (bytes.length > 16777216) weightFail("byte limit exceeded");
  if (!(bytes instanceof Uint8Array)) {
    if (bytes.some(x => x < 0n || x > 255n)) weightFail("byte outside 0..255");
    bytes = Uint8Array.from(bytes, Number);
  }
  if (bytes.length < 8) weightFail("truncated Safetensors prefix");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const len = Number(view.getBigUint64(0, true));
  if (len < 2 || len > 65536 || bytes.length < 8 + len) weightFail("invalid Safetensors header length");
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes.subarray(8, 8 + len));
  } catch { weightFail("invalid header encoding"); }
  let endText = text.length;
  while (text[endText - 1] === " ") endText--;
  const tensors = [];
  let architecture;
  for (const [name, node] of weightHeader(text.slice(0, endText)).sort(weightOrder)) {
    if (name === "__metadata__") {
      if (node.k !== 6 || node.v.some(([key, v]) => key === null || v.k !== 4 || v.v === null)) weightFail("invalid Safetensors metadata");
      const metadata = new Map(node.v);
      if (metadata.size !== node.v.length) weightFail("invalid Safetensors metadata");
      architecture = metadata.get("shiki.cnn")?.v;
    } else {
      tensors.push({ name, ...weightDescriptor(node) });
    }
  }
  if (cnn && tensors.length !== 1) weightFail("expected one CNN parameter tensor");
  const order = (a, b) => a < b ? -1 : a > b ? 1 : 0;
  tensors.sort((a, b) => order(a.start, b.start) || order(a.end, b.end));
  let cursor = 0, found;
  const base = 8 + len;
  for (const { name, dtype, shape, ...offsets } of tensors) {
    // Rounding above 2^53 cannot bring an offset into the file.
    const start = Number(offsets.start), end = Number(offsets.end);
    const width = dtype === "F32" ? 4 : dtype === "F64" ? 8 : weightFail("expected F32 or F64 weights");
    if (shape.length > 16 || shape.some(d => d > 65536)) weightFail("invalid tensor dimensions");
    let count = shape.includes(0) ? 0 : 1;
    for (const d of shape) {
      count *= d;
      if (count > 65536) weightFail("tensor exceeds element limit");
    }
    if (start !== cursor || end > bytes.length - base || end !== start + count * width)
      weightFail("tensor offset or byte count mismatch");
    cursor = end;
    const values = [];
    for (let at = base + start; at < base + end; at += width) {
      const x = width === 4 ? view.getFloat32(at, true) : view.getFloat64(at, true);
      if (!Number.isFinite(x)) weightFail("non-finite weight");
      if (name === wanted) values.push(x);
    }
    if (name === wanted) found = { dtype, shape, values };
  }
  if (cursor !== bytes.length - base) weightFail("unreferenced Safetensors data");
  if (!found) weightFail("tensor name not found");
  const { dtype, shape, values } = found;
  if (!cnn) return variant("@tuple", [dtype, shape.map(BigInt), values]);
  if (dtype !== "F64" || shape.length !== 1 || shape[0] !== values.length)
    weightFail("expected a flat F64 parameter tensor");
  if (architecture === undefined) weightFail("missing shiki.cnn metadata");
  return variant("@tuple", [architecture, values]);
}

function weightSave(architecture, values) {
  const n = values.length, encoder = new TextEncoder();
  if (n > 65536 || architecture.length > 65536 || encoder.encode(architecture).length > 65536)
    weightFail("CNN checkpoint too large");
  const header = encoder.encode(JSON.stringify({
    __metadata__: { "shiki.cnn": architecture },
    parameters: { data_offsets: [0, n * 8], dtype: "F64", shape: [n] },
  }));
  const len = Math.ceil(header.length / 8) * 8;
  if (len > 65536) weightFail("CNN checkpoint exceeds Safetensors limit");
  const out = new Uint8Array(8 + len + n * 8), view = new DataView(out.buffer);
  view.setBigUint64(0, BigInt(len), true);
  out.set(header, 8);
  out.fill(32, 8 + header.length, 8 + len);
  for (let i = 0; i < n; i++) {
    if (!Number.isFinite(values[i])) weightFail("non-finite weight");
    view.setFloat64(8 + len + i * 8, values[i], true);
  }
  return out;
}

function safetensorsOp(op, [first, second]) {
  try {
    const cnn = op === "Safetensors.load_cnn";
    const value = op === "Safetensors.save_cnn" ? weightSave(first, second)
      : weightLoad(first, cnn ? "parameters" : second, cnn);
    return variant("Ok", [value]);
  } catch (e) {
    if (e instanceof WeightError) return variant("Err", [e.message]);
    throw e;
  }
}

export { safetensorsOp };
import { variant } from "./values.mjs";
import { JsonTapeReader, JsonValueError } from "./json.mjs";
