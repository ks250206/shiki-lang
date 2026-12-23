// The `shiki:formats` host of `wasm-gc`: TOML and YAML text for the static
// codecs (#644, ADR 0357, ADR 0368). The module keeps the typed conversion and
// sends one packet for each document, as the WASI targets send it to their
// provider. The import is `call(op, value) -> i32`:
//   call(0, n)  starts a packet of n bytes,
//   call(1, w)  appends the next four bytes, little-endian,
//   call(2, 0)  runs the operation and returns the reply length,
//   call(3, i)  returns the four reply bytes at i.
// A packet is a list of fields after u32 lengths: "formats", the operation and
// its arguments. The reply is a status byte (0 for a known operation), then
// 0 and the text, or 1 and the error message.
//
// A direct import resolves the modules below (ADR 0290). The bundler drops the
// imports and puts the same modules at the marker line instead, inside a
// function, so a program without TOML and YAML never evaluates them.
import { CodecData, dataError, utf8Size, yamlHint } from "./formatvalues.mjs";
import { TomlDatetime, fmtIsMap, fmtKeys, tomlFromTree, tomlParse, tomlWrite, yamlWrite, zmijText } from "../javascript/documents.mjs";
import { yamlDocument } from "../javascript/yamlread.mjs";

const FORMATS_TEXT_LIMIT = 4 << 20;
const FORMATS_WIRE_LIMIT = 16 << 20;
// Above every packet that the limits admit.
const FORMATS_PACKET_LIMIT = 1 << 26;

function formatDomain() {
  //@modules

  // The JSON between the module and the host. Integers are bigints, and
  // floats keep a fraction or an exponent, as serde_json writes both.
  function readJson(text, format) {
    let i = 0, depth = 0;
    const fail = message => dataError(format + ": " + message + " at line 1 column " + utf8Size(text.slice(0, i + 1)));
    const string = () => {
      let end = i + 1;
      while (text[end] !== '"') {
        if (end >= text.length) { i = end - 1; fail("EOF while parsing a string"); }
        end += text[end] === "\\" ? 2 : 1;
      }
      const token = text.slice(i, end + 1);
      i = end + 1;
      return token.includes("\\") ? JSON.parse(token) : token.slice(1, -1);
    };
    const enter = () => { if (++depth === 128) fail("recursion limit exceeded"); i++; };
    const value = () => {
      const c = text[i];
      if (c === '"') return string();
      if (c === "[") {
        const out = [];
        enter();
        while (text[i] !== "]") {
          out.push(value());
          if (text[i] === ",") i++; else if (text[i] !== "]") fail("expected `,` or `]`");
        }
        i++, depth--;
        return out;
      }
      if (c === "{") {
        const out = new Map();
        enter();
        while (text[i] !== "}") {
          if (text[i] !== '"') fail("key must be a string");
          const key = string();
          if (text[i] !== ":") fail("expected `:`");
          i++;
          out.set(key, value());
          if (text[i] === ",") i++; else if (text[i] !== "}") fail("expected `,` or `}`");
        }
        i++, depth--;
        return out;
      }
      for (const [word, v] of [["null", null], ["true", true], ["false", false]]) {
        if (text.startsWith(word, i)) { i += word.length; return v; }
      }
      const at = i;
      while (i < text.length && "+-.0123456789eE".includes(text[i])) i++;
      const token = text.slice(at, i);
      if (token === "") fail("expected value");
      if (/[.eE]/.test(token)) return Number(token);
      const n = BigInt(token);
      return n >= -(2n ** 63n) && n < 2n ** 64n ? n : Number(token);
    };
    const out = value();
    if (i !== text.length) fail("trailing characters");
    return out;
  }
  function writeJson(v) {
    if (v === null || typeof v === "boolean" || typeof v === "bigint") return String(v);
    if (typeof v === "number") return zmijText(v);
    if (typeof v === "string") return JSON.stringify(v);
    if (Array.isArray(v)) return "[" + v.map(writeJson).join(",") + "]";
    return "{" + fmtKeys(v).map(key => JSON.stringify(key) + ":" + writeJson(v.get(key))).join(",") + "}";
  }
  // The estimated size of a tree, which the interpreter limits as well.
  function charge(tree) {
    let total = 0;
    const add = n => { total += n; if (total > FORMATS_TEXT_LIMIT) dataError("output exceeds 4 MiB"); };
    const visit = v => {
      if (v === null) add(4);
      else if (typeof v === "boolean") add(v ? 4 : 5);
      else if (typeof v === "string") add(utf8Size(v));
      else if (Array.isArray(v)) { add(Math.max(v.length + 1, 2)); v.forEach(visit); }
      else if (fmtIsMap(v)) {
        add(2);
        for (const [key, item] of v) { add(utf8Size(key) + 2); visit(item); }
      } else add(typeof v === "bigint" && v < 0n ? 2 : 1);
    };
    visit(tree);
  }
  // TOML has signed 64-bit integers; a larger one is a float.
  const signed = v => typeof v === "bigint" && v >= 2n ** 63n ? Number(v)
    : Array.isArray(v) ? v.map(signed) : fmtIsMap(v) ? new Map([...v].map(([key, item]) => [key, signed(item)])) : v;
  function encode(text, format) {
    if (utf8Size(text) > FORMATS_WIRE_LIMIT) dataError("output exceeds 4 MiB");
    const tree = readJson(text, format);
    charge(tree);
    const out = format === "TOML" ? tomlWrite(tomlFromTree(signed(tree))) : yamlWrite(tree);
    if (utf8Size(out) > FORMATS_TEXT_LIMIT) dataError("encoded document exceeds 4 MiB");
    return out;
  }
  function decode(text, hint, format) {
    if (utf8Size(text) > FORMATS_TEXT_LIMIT) dataError("input exceeds 4 MiB");
    if (format === "YAML") return writeJson(yamlDocument(text, yamlHint(hint)));
    const doc = tomlParse(text);
    const pending = [...doc.values()];
    while (pending.length) {
      const item = pending.pop();
      if (typeof item === "number" && !Number.isFinite(item)) dataError("TOML: non-finite number");
      if (item instanceof TomlDatetime) dataError("TOML: quote dates and times");
      if (Array.isArray(item)) for (const x of item) pending.push(x);
      else if (fmtIsMap(item)) for (const x of item.values()) pending.push(x);
    }
    return writeJson(doc);
  }
  // Undefined for an operation that does not exist.
  return (op, args) => {
    const [action, name] = op.split("_"), format = name?.toUpperCase();
    if (format !== "TOML" && format !== "YAML" || action !== "encode" && action !== "decode") return undefined;
    if (args.length !== 1 && !(op === "decode_yaml" && args.length === 2)) return undefined;
    try {
      return [0, action === "encode" ? encode(args[0], format) : decode(args[0], args[1], format)];
    } catch (e) {
      if (e instanceof CodecData) return [1, e.message];
      throw e;
    }
  };
}

let formatRun = null;

function formatPacket(packet) {
  const malformed = () => { throw new RangeError("shiki:formats received a malformed packet"); };
  const view = new DataView(packet.buffer, packet.byteOffset, packet.length);
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const fields = [];
  for (let at = 0; at < packet.length;) {
    if (packet.length - at < 4 || fields.length === 4) malformed();
    const n = view.getUint32(at, true);
    at += 4;
    if (n > packet.length - at) malformed();
    fields.push(decoder.decode(packet.subarray(at, at + n)));
    at += n;
  }
  const [domain, op, ...args] = fields;
  if (domain !== "formats" || op === undefined) malformed();
  const reply = (formatRun ??= formatDomain())(op, args);
  if (reply === undefined) return Uint8Array.of(1);
  const text = new TextEncoder().encode(reply[1]);
  const out = new Uint8Array(text.length + 2);
  out[1] = reply[0];
  out.set(text, 2);
  return out;
}

export function createFormatsHost() {
  let packet = new Uint8Array(0), at = 0, reply = packet;
  return {
    call(op, value) {
      if (op === 0) {
        if (value < 0 || value > FORMATS_PACKET_LIMIT) throw new RangeError("shiki:formats received a malformed packet");
        packet = new Uint8Array(value);
        at = 0;
      } else if (op === 1) {
        for (let k = 0; k < 4 && at < packet.length; k++) packet[at++] = value >>> (8 * k);
      } else if (op === 2) {
        const input = packet;
        packet = new Uint8Array(0);
        reply = formatPacket(input);
        return reply.length;
      } else {
        const word = (reply[value] ?? 0) | (reply[value + 1] ?? 0) << 8 | (reply[value + 2] ?? 0) << 16 | (reply[value + 3] ?? 0) << 24;
        if (value + 4 >= reply.length) reply = new Uint8Array(0);
        return word;
      }
      return 0;
    },
  };
}
