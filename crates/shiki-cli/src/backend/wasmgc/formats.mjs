// The `shiki:formats` host of `wasm-gc`: TOML and YAML text for the static
// codecs (#644, ADR 0357, ADR 0371). The module keeps the typed conversion and
// sends one packet for each document, as the WASI targets send it to their
// provider. The import is `call(op, value) -> i32`:
//   call(0, n)  starts a packet of n bytes,
//   call(1, w)  appends the next four bytes, little-endian,
//   call(2, 0)  runs the operation and returns the reply length,
//   call(3, i)  returns the four reply bytes at i, from 0 in steps of 4.
// Any other call, or one of these out of turn, is an error of the module.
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
  const operations = new Map([
    ["encode_toml", { args: 1, run: text => encode(text, "TOML") }],
    ["encode_yaml", { args: 1, run: text => encode(text, "YAML") }],
    ["decode_toml", { args: 1, run: text => decode(text, "", "TOML") }],
    ["decode_yaml", { args: 2, run: (text, hint) => decode(text, hint, "YAML") }],
  ]);
  // Undefined for an operation that does not exist.
  return (name, args) => {
    const operation = operations.get(name);
    if (operation?.args !== args.length) return undefined;
    try {
      return [0, operation.run(...args)];
    } catch (e) {
      if (e instanceof CodecData) return [1, e.message];
      throw e;
    }
  };
}

let formatRun = null;

function malformedPacket() { throw new RangeError("shiki:formats received a malformed packet"); }

function formatPacket(packet) {
  const view = new DataView(packet.buffer, packet.byteOffset, packet.length);
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const fields = [];
  for (let at = 0; at < packet.length;) {
    if (packet.length - at < 4 || fields.length === 4) malformedPacket();
    const n = view.getUint32(at, true);
    at += 4;
    if (n > packet.length - at) malformedPacket();
    try { fields.push(decoder.decode(packet.subarray(at, at + n))); } catch { malformedPacket(); }
    at += n;
  }
  const [domain, op, ...args] = fields;
  if (domain !== "formats" || op === undefined) malformedPacket();
  const reply = (formatRun ??= formatDomain())(op, args);
  if (reply === undefined) return Uint8Array.of(1);
  const text = new TextEncoder().encode(reply[1]);
  const out = new Uint8Array(text.length + 2);
  out[1] = reply[0];
  out.set(text, 2);
  return out;
}

export function createFormatsHost() {
  return createPacketHost(formatPacket, FORMATS_PACKET_LIMIT, malformedPacket);
}

// Shared transport for the packed formats and Unicode domains (ADR 0453).
export function createPacketHost(exchange, limit, malformed) {
  // A packet is written in full before it runs, and its reply is read in full
  // before the next packet starts.
  const none = new Uint8Array(0);
  let state = "idle", bytes = none, at = 0;
  const enter = (next, buffer) => { state = next; bytes = buffer; at = 0; };
  return {
    call(op, value) {
      if (op === 0 && state === "idle") {
        if (!Number.isInteger(value) || value < 0 || value > limit) malformed();
        enter("write", new Uint8Array(value));
        return 0;
      }
      if (op === 1 && state === "write" && at < bytes.length) {
        for (let k = 0; k < 4 && at < bytes.length; k++) bytes[at++] = value >>> (8 * k);
        return 0;
      }
      if (op === 2 && state === "write" && at === bytes.length) {
        const packet = bytes;
        enter("idle", none);
        const reply = exchange(packet);
        enter("read", reply);
        return reply.length;
      }
      if (op === 3 && state === "read" && value === at) {
        const word = bytes[at] | (bytes[at + 1] ?? 0) << 8 | (bytes[at + 2] ?? 0) << 16 | (bytes[at + 3] ?? 0) << 24;
        at += 4;
        if (at >= bytes.length) enter("idle", none);
        return word;
      }
      enter("idle", none);
      return malformed();
    },
  };
}
