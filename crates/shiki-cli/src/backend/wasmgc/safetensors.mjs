// Same bounded, whole-file validation as standard/safetensors.rs. Use the
// JSON tape so duplicate escaped names and floating-point sizes cannot be
// silently accepted by JSON.parse. Tensor names are data, never JS properties.
class WeightError extends Error {}
function weightFail(message) { throw new WeightError(message); }

// A JSON -0 is not an unsigned integer. Preserve this distinction before
// the general JSON reader converts both spellings to the bigint 0n.
class WeightReader extends JsonTapeReader {
  number(i) {
    const [node, end] = super.number(i);
    if (this.text[i] === "-" && node.v === 0n) return [{ k: 3, v: -0 }, end];
    return [node, end];
  }
  // Nested duplicates are diagnosed by the descriptor or metadata decoder.
  checkKeys(entries, depth) {
    if (depth === 0) super.checkKeys(entries);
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
  if (node.v.length !== 3 || dtype?.k !== 4 || shape?.k !== 5 || offsets?.k !== 5 || offsets.v.length !== 2)
    invalid();
  const size = x => x.k === 2 && x.v >= 0n && x.v <= 0xffffffffn ? Number(x.v) : invalid();
  const [start, end] = offsets.v.map(size);
  return { dtype: dtype.v, shape: shape.v.map(size), start, end };
}

function weightLoad(bytes, wanted, cnn) {
  if (bytes.length > 16777216) weightFail("byte limit exceeded");
  if (!(bytes instanceof Uint8Array)) weightFail("byte outside 0..255");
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
  for (const [name, node] of weightHeader(text.slice(0, endText))) {
    if (name === "__metadata__") {
      if (node.k !== 6 || node.v.some(([, v]) => v.k !== 4)) weightFail("invalid Safetensors metadata");
      const metadata = new Map(node.v);
      if (metadata.size !== node.v.length) weightFail("invalid Safetensors metadata");
      architecture = metadata.get("shiki.cnn")?.v;
    } else {
      tensors.push({ name, ...weightDescriptor(node) });
    }
  }
  if (cnn && tensors.length !== 1) weightFail("expected one CNN parameter tensor");
  tensors.sort((a, b) => a.start - b.start || a.end - b.end);
  let cursor = 0, found;
  const base = 8 + len;
  for (const { name, dtype, shape, start, end } of tensors) {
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
