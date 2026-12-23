// The compute-only standard builtins of `wasm-gc` (#643, ADR 0357).
//
// `compiler/compute_std.shiki` packs the arguments of a builtin into one byte
// packet and sends it through the capability of its domain. Each capability
// is one import, `call(op, value) -> i32`:
//   call(0, n)  starts a packet of n bytes,
//   call(1, w)  appends the next four bytes, little-endian,
//   call(2, 0)  runs the operation and returns the reply length,
//   call(3, i)  returns the four reply bytes at i.
// The reply is a status byte (0), a result tag (0 Ok, 1 Err) and the payload.
//
// The compiler host replaces the marker line below with the shared modules in
// `backend/javascript/` and the codecs beside this file. They stay inside one
// function, so a program without these builtins never evaluates them.
import { createRegexHost } from "./regex.mjs";
import { createCryptoHost } from "./crypto.mjs";

export const COMPUTE_CAPABILITIES = [
  "calendar", "compress", "crypto", "digest", "encoding", "exact", "random", "raster", "regex", "science",
];

const COMPUTE_OWNERS = {
  BigFloat: "exact", BigInt: "exact", Decimal: "exact", Interval: "exact", Rational: "exact",
  Bytes: "encoding", Calendar: "calendar", Compress: "compress", Crypto: "crypto", Digest: "digest",
  Hash: "crypto", Random: "random", Raster: "raster", Regex: "regex", SciFormat: "science", Uuid: "digest",
};

function computeDomains() {
  // The value shapes of the JavaScript target, which the shared modules use.
  const variant = (tag, fields) => ({ tag, fields });
  const array = values => values;
  const record = (name, fields) => ({ name, fields });
  const fail = (_span, code, message) => { throw new Error(code + " " + message); };
  const textSize = s => new TextEncoder().encode(s).length;
  const floatBits = x => new BigUint64Array(new Float64Array([x]).buffer)[0];

  //@modules

  // The names of the crypto host's operations, in its own order.
  const cryptoOps = ["hmac_sha256", "hmac_sha256_verify", "hmac_sha512", "hmac_sha512_verify", "hkdf_sha256",
    "aes256gcm_seal", "aes256gcm_open", "ed25519_public", "ed25519_sign", "ed25519_verify", "password_hash", "password_verify"];
  const regexOps = ["escape", "is_match", "find", "find_all", "find_span", "find_all_spans", "replace", "replace_all",
    "replace_expand", "replace_all_expand", "segments", "capture", "capture_named", "captures", "captures_all", "split"];
  const bridge = { useJsStrings: true };
  const regex = createRegexHost(bridge), crypto = createCryptoHost(bridge);
  const ok = value => variant("Ok", [value]), err = message => variant("Err", [message]);
  const words = value => value instanceof Uint8Array ? Array.from(value, BigInt) : value;

  function regexCall(name, args, result) {
    const op = regexOps.indexOf(name);
    const [a, b, c] = args;
    const status = regex.exec(op, a, b, typeof c === "string" ? c : "", typeof c === "bigint" ? c : 0n);
    if (status === 0) return err(regex.next_str());
    // Captures inside the reply carry their own presence flag.
    const take = type => {
      if (type === "s") return regex.next_str();
      if (type === "i") return regex.next_int();
      if (type[0] === "[") return Array.from({ length: Number(regex.next_int()) }, () => take(type.slice(1, -1)));
      if (type[0] === "?") return regex.next_int() ? variant("Some", [take(type.slice(1))]) : variant("None", []);
      return variant("@tuple", computeItems(type.slice(1, -1)).map(take));
    };
    if (result === "b") return ok(status === 2);
    if (result[0] === "?") return ok(status === 2 ? variant("Some", [take(result.slice(1))]) : variant("None", []));
    return ok(take(result));
  }

  function cryptoCall(name, args) {
    const op = cryptoOps.indexOf(name);
    if (op < 0) return joseCall(name, args);
    let n = 0n;
    for (const a of args) {
      if (typeof a === "bigint") { n = a; continue; }
      crypto.arg(-1, 0n);
      for (const b of words(a)) crypto.arg(0, b);
    }
    const status = crypto.exec(op, n);
    if (status === 0) return err(crypto.error());
    if (name.endsWith("_verify")) return ok(status === 2);
    const out = new Uint8Array(crypto.take_byte(-1));
    for (let i = 0; i < out.length; i++) out[i] = crypto.take_byte(i);
    return ok(out);
  }

  function compressCall(op, args) {
    try {
      let out;
      if (op === "Compress.zstd_compress") out = zstdCompress(compReadBytes(args[0]));
      else if (op === "Compress.zstd_decompress") out = zstdDecompress(compReadBytes(args[0]), compCheckLimit(args[1]));
      else out = compressBytes(op, args);
      return out.length > COMP_BYTE_LIMIT ? err("byte limit exceeded") : ok(out);
    } catch (e) {
      if (e instanceof CompressError) return err(e.message);
      throw e;
    }
  }

  return (op, args, result) => {
    const [owner, name] = op.split(".");
    switch (COMPUTE_OWNERS[owner]) {
      case "regex": return regexCall(name, args, result);
      case "exact": return exactOp(op, args);
      case "calendar": return calendarOp(op, args);
      case "compress": return compressCall(op, args);
      case "digest": return digestOp(op, args);
      case "encoding": return byteMethod(op, args[0]);
      case "random": return randomOp(op, args);
      case "raster": return rasterOp(op, args);
      case "science": return scienceOp(op, args);
      default: return owner === "Hash" ? digestOp(op, args) : cryptoCall(name, args);
    }
  };
}

// The items of a type list, such as ["i", "[f]"] for "i[f]".
function computeItems(types) {
  const out = [];
  let depth = 0, item = "";
  for (const c of types) {
    item += c;
    if (c === "[" || c === "(") depth++;
    if (c === "]" || c === ")") depth--;
    if (depth === 0 && c !== "?") { out.push(item); item = ""; }
  }
  return out;
}

const COMPUTE_TEXT = new TextDecoder("utf-8", { ignoreBOM: true });
const COMPUTE_UTF8 = new TextEncoder();

class ComputeReader {
  constructor(bytes, at) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
    this.at = at;
  }
  int() { this.at += 8; return this.view.getBigInt64(this.at - 8, true); }
  take(n) { this.at += n; return this.bytes.subarray(this.at - n, this.at); }
  value(type) {
    switch (type[0]) {
      case "i": return this.int();
      case "f": this.at += 8; return this.view.getFloat64(this.at - 8, true);
      case "b": return this.bytes[this.at++] !== 0;
      case "s": return COMPUTE_TEXT.decode(this.take(Number(this.int())));
      case "y": {
        // A negative length marks words: some value is outside 0..255.
        const n = Number(this.int());
        return n >= 0 ? this.take(n) : Array.from({ length: -1 - n }, () => this.int());
      }
      case "[": {
        const inner = type.slice(1, -1), out = new Array(Number(this.int()));
        for (let i = 0; i < out.length; i++) out[i] = this.value(inner);
        return out;
      }
      default: return { tag: "@tuple", fields: computeItems(type.slice(1, -1)).map(t => this.value(t)) };
    }
  }
}

class ComputeWriter {
  constructor() { this.bytes = new Uint8Array(256); this.view = new DataView(this.bytes.buffer); this.at = 0; }
  room(n) {
    if (this.at + n <= this.bytes.length) return;
    const grown = new Uint8Array(Math.max(2 * this.bytes.length, this.at + n));
    grown.set(this.bytes);
    this.bytes = grown;
    this.view = new DataView(grown.buffer);
  }
  byte(x) { this.room(1); this.bytes[this.at++] = x; }
  int(x) { this.room(8); this.view.setBigInt64(this.at, x, true); this.at += 8; }
  raw(bytes) { this.int(BigInt(bytes.length)); this.room(bytes.length); this.bytes.set(bytes, this.at); this.at += bytes.length; }
  value(type, x) {
    switch (type[0]) {
      case "i": this.int(BigInt(x)); break;
      case "f": this.room(8); this.view.setFloat64(this.at, x, true); this.at += 8; break;
      case "b": this.byte(x ? 1 : 0); break;
      case "s": this.raw(COMPUTE_UTF8.encode(x)); break;
      case "y": this.raw(x instanceof Uint8Array ? x : Uint8Array.from(x, Number)); break;
      case "[": {
        const inner = type.slice(1, -1);
        this.int(BigInt(x.length));
        for (let i = 0; i < x.length; i++) this.value(inner, x[i]);
        break;
      }
      case "?":
        this.byte(x.tag === "Some" ? 1 : 0);
        if (x.tag === "Some") this.value(type.slice(1), x.fields[0]);
        break;
      default: computeItems(type.slice(1, -1)).forEach((t, i) => this.value(t, x.fields[i]));
    }
  }
}

let computeRun = null;
let computeTable = null;

function computePacket(capability, packet) {
  // Three fields after u32 lengths: the domain, the operation, the arguments.
  const view = new DataView(packet.buffer), fields = [];
  for (let at = 0; fields.length < 3;) {
    const n = view.getUint32(at, true);
    fields.push([at + 4, n]);
    at += 4 + n;
  }
  const op = COMPUTE_TEXT.decode(packet.subarray(fields[1][0], fields[1][0] + fields[1][1]));
  computeTable ??= new Map(COMPUTE_TABLE.trim().split("\n").map(line => {
    const [name, args, result] = line.split(" ");
    return [name, [computeItems(args), result]];
  }));
  const signature = computeTable.get(op);
  if (!signature || COMPUTE_OWNERS[op.split(".")[0]] !== capability) {
    throw new Error("shiki:" + capability + " has no operation " + op);
  }
  const reader = new ComputeReader(packet, fields[2][0]);
  const args = signature[0].map(t => reader.value(t));
  computeRun ??= computeDomains();
  const reply = computeRun(op, args, signature[1]);
  const out = new ComputeWriter();
  out.byte(0);
  out.byte(reply.tag === "Ok" ? 0 : 1);
  out.value(reply.tag === "Ok" ? signature[1] : "s", reply.fields[0]);
  return out;
}

/** The import object of one capability. A packet belongs to one call. */
export function createComputeHost(capability) {
  let packet = null, at = 0, reply = null;
  return {
    call(op, value) {
      switch (op) {
        case 0:
          packet = new DataView(new ArrayBuffer((value + 3) & ~3));
          at = 0;
          return 0;
        case 1:
          packet.setInt32(at, value, true);
          at += 4;
          return 0;
        case 2: {
          const bytes = new Uint8Array(packet.buffer);
          packet = null;
          try { reply = computePacket(capability, bytes); } finally { if (capability === "crypto") bytes.fill(0); }
          reply.room(3);
          return reply.at;
        }
        default: {
          const word = reply.view.getInt32(value, true);
          if (value + 4 >= reply.at) {
            if (capability === "crypto") reply.bytes.fill(0);
            reply = null;
          }
          return word;
        }
      }
    },
  };
}

// The signatures of crates/shiki-providers/src/science/builtins.txt.
//@table
