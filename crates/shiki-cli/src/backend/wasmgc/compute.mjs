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
// A direct import resolves the modules below (ADR 0290). The compiler host
// drops the imports and puts the same modules at the marker line instead. They
// stay inside one function there, so a program without these builtins never
// evaluates them.
import { createRegexHost } from "./regex.mjs";
import { createCryptoHost } from "./crypto.mjs";
import { variant } from "./values.mjs";
import { exactOp, exactInteger, exactPower, exactGcd, exactSqrt, ExactRefusal, EXACT_OVER, EXACT_LIMIT } from "../javascript/exact.mjs";
import { calendarOp } from "../javascript/calendar.mjs";
import { digestOp } from "../javascript/digest.mjs";
import { byteMethod } from "../javascript/bytes.mjs";
import { randomOp } from "../javascript/random.mjs";
import { COMP_BYTE_LIMIT, CompressError, compressBytes } from "../javascript/compress.mjs";
import { joseCall } from "./jose.mjs";
import { zstdOp } from "./zstd.mjs";
import { rasterOp } from "./raster.mjs";
import { linearOp } from "../javascript/linalg.mjs";
import { sparseOp } from "../javascript/sparse.mjs";
import { safetensorsOp } from "./safetensors.mjs";
import { fmHypot } from "../javascript/fmath.mjs";
import { JsonValueError, JsonTapeReader } from "./json.mjs";
import { scienceOp } from "./science.mjs";
import { hdf5Op } from "./hdf5.mjs";

export const COMPUTE_CAPABILITIES = [
  "calendar", "compress", "crypto", "digest", "encoding", "exact", "random", "raster", "regex", "science",
];

const COMPUTE_OWNERS = {
  BigFloat: "exact", BigInt: "exact", Decimal: "exact", Interval: "exact", Rational: "exact",
  Bytes: "encoding", Calendar: "calendar", Compress: "compress", Crypto: "crypto", Digest: "digest",
  Hash: "crypto", Random: "random", Raster: "raster", Regex: "regex", Linear: "science", Safetensors: "science", SciFormat: "science", Uuid: "digest",
};

function computeDomains() {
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
    if (op.startsWith("Compress.zstd_")) return zstdOp(op, args);
    try {
      const out = compressBytes(op, args);
      return out.length > COMP_BYTE_LIMIT ? err("byte limit exceeded") : ok(out);
    } catch (e) {
      if (e instanceof CompressError) return err(e.message);
      throw e;
    }
  }

  function run(op, args, result) {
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
      case "science":
        if (name.startsWith("sparse_") || name === "mean_zero_direct") return sparseOp(op, args);
        if (owner === "Linear") return linearOp(op, args);
        if (name.startsWith("hdf5_")) return hdf5Op(op, args);
        if (owner === "Safetensors") return safetensorsOp(op, args);
        return scienceOp(op, args);
      default: return owner === "Hash" ? digestOp(op, args) : cryptoCall(name, args);
    }
  }
  return { run, exactInteger, exactPower, exactGcd, exactSqrt, ExactRefusal, EXACT_OVER, EXACT_LIMIT };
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

const COMPUTE_TEXT = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const COMPUTE_UTF8 = new TextEncoder();
// Above every packet of arguments within the limits of the operations.
const COMPUTE_PACKET_LIMIT = 1 << 29;

// The packet comes from the module: a bad length is an error before it is a
// size to allocate, and never a shorter argument.
function computeMalformed(capability = "compute") {
  throw new RangeError("shiki:" + capability + " received a malformed packet");
}

// The fewest bytes that a value of this type takes.
function computeLeast(type) {
  if (type[0] === "b") return 1;
  return type[0] === "(" ? computeItems(type.slice(1, -1)).reduce((n, t) => n + computeLeast(t), 0) : 8;
}

// Reads the arguments, which are bytes[at..end].
class ComputeReader {
  constructor(bytes, at, end) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
    this.at = at;
    this.end = end;
  }
  // The offset of the next n bytes.
  skip(n) {
    if (!(n >= 0 && n <= this.end - this.at)) computeMalformed();
    this.at += n;
    return this.at - n;
  }
  int() { return this.view.getBigInt64(this.skip(8), true); }
  take(n) { const at = this.skip(n); return this.bytes.subarray(at, at + n); }
  // A number of items that the rest of the arguments can hold.
  count(n, least) {
    if (!(n >= 0 && n * least <= this.end - this.at)) computeMalformed();
    return n;
  }
  value(type) {
    switch (type[0]) {
      case "i": return this.int();
      case "f": return this.view.getFloat64(this.skip(8), true);
      case "b": return this.bytes[this.skip(1)] !== 0;
      case "s": return COMPUTE_TEXT.decode(this.take(Number(this.int())));
      case "y": {
        // A negative length marks words: some value is outside 0..255.
        const n = Number(this.int());
        return n >= 0 ? this.take(n) : Array.from({ length: this.count(-1 - n, 8) }, () => this.int());
      }
      case "[": {
        const inner = type.slice(1, -1), out = new Array(this.count(Number(this.int()), computeLeast(inner)));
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

let domains;
function compute() { return domains ??= computeDomains(); }
let computeTable = null;

function computePacket(capability, packet) {
  // Three fields after u32 lengths: the domain, the operation, the arguments.
  const view = new DataView(packet.buffer, packet.byteOffset, packet.length), fields = [];
  let end = 0;
  while (fields.length < 3) {
    if (packet.length - end < 4) computeMalformed(capability);
    const at = end + 4, n = view.getUint32(end, true);
    if (n > packet.length - at) computeMalformed(capability);
    end = at + n;
    fields.push([at, end]);
  }
  if (end !== packet.length) computeMalformed(capability);
  if (COMPUTE_TEXT.decode(packet.subarray(...fields[0])) !== "science") computeMalformed(capability);
  const op = COMPUTE_TEXT.decode(packet.subarray(...fields[1]));
  computeTable ??= new Map(COMPUTE_TABLE.trim().split("\n").map(line => {
    const [name, args, result] = line.split(" ");
    return [name, [computeItems(args), result]];
  }));
  const signature = computeTable.get(op);
  if (!signature || COMPUTE_OWNERS[op.split(".")[0]] !== capability) {
    throw new Error("shiki:" + capability + " has no operation " + op);
  }
  const reader = new ComputeReader(packet, ...fields[2]);
  const args = signature[0].map(t => reader.value(t));
  if (reader.at !== reader.end) computeMalformed(capability);
  const reply = compute().run(op, args, signature[1]);
  const out = new ComputeWriter();
  out.byte(0);
  out.byte(reply.tag === "Ok" ? 0 : 1);
  out.value(reply.tag === "Ok" ? signature[1] : "s", reply.fields[0]);
  return out;
}

// ADR 0440. A non-null externref is the JS bigint itself, including 0n.
// A failed operation stages its message for the immediately following take.
// The Wasm record owns the reference, so there is no handle table to clear.
function bigintImports(bridge) {
  function error(message) {
    bridge.stage(message);
    return null;
  }
  function checked(fn) {
    try { return fn(); }
    catch (e) {
      if (!(e instanceof compute().ExactRefusal)) throw e;
      return error(e.message);
    }
  }
  // 2^3483290 < 10^(1048576-1). Only near the signed decimal
  // limit do we need the exact thresholds, computed once per host.
  let positiveLimit, negativeLimit;
  function bounded(x) {
    const high = x >> 3483290n;
    if (high === 0n || high === -1n) return x;
    const { EXACT_LIMIT, EXACT_OVER } = compute();
    positiveLimit ??= 10n ** BigInt(EXACT_LIMIT);
    negativeLimit ??= -(positiveLimit / 10n);
    return x >= positiveLimit || x <= negativeLimit ? error(EXACT_OVER) : x;
  }
  // V8 normalizes and copies both operands of a division, even for a
  // quotient of one digit. The leading bits of a long divisor give such a
  // quotient, and one product checks it (ADR 0479). Null: divide as usual.
  // `cut` keeps 65 to 192 bits of the last long divisor.
  let cut = 0n;
  function short(x, y) {
    const a = x < 0n ? -x : x, b = y < 0n ? -y : y;
    if (b >> 1024n === 0n) return null;
    let top = b >> cut;
    if (top >> 64n === 0n || top >> 192n !== 0n) {
      cut = BigInt(4 * b.toString(16).length - 128);
      top = b >> cut;
    }
    const high = a >> cut;
    if (high >> 48n >= top) return null;
    // high / (top + 1) <= a / b < (high + 1) / top. The two ends differ
    // by less than one here, so at most one step is missing.
    let quotient = high / (top + 1n);
    let rest = a - quotient * b;
    if (rest >= b) { quotient += 1n; rest -= b; }
    return [x < 0n !== y < 0n ? -quotient : quotient, x < 0n ? -rest : rest];
  }
  return {
    "bigint.parse": () => checked(() => compute().exactInteger(bridge.capture())),
    "bigint.print": x => bridge.printInteger(String(x)),
    "bigint.from_int": x => x,
    "bigint.fits": x => x >= -9223372036854775808n && x <= 9223372036854775807n,
    "bigint.to_int": x => x,
    "bigint.compare": (x, y) => x < y ? -1 : x > y ? 1 : 0,
    // Compatibility for pre-v0.15 modules that requested lexical key order.
    "bigint.compare_text": (x, y) => x === y ? 0 : String(x) < String(y) ? -1 : 1,
    "bigint.add": (x, y) => bounded(x + y),
    "bigint.sub": (x, y) => bounded(x - y),
    "bigint.mul": (x, y) => bounded(x * y),
    "bigint.div": (x, y) => y === 0n ? error("division by zero") : bounded(short(x, y)?.[0] ?? x / y),
    "bigint.rem": (x, y) => y === 0n ? error("division by zero") : short(x, y)?.[1] ?? x % y,
    "bigint.neg": x => bounded(-x),
    "bigint.abs": x => x < 0n ? -x : x,
    "bigint.pow": (x, e) => checked(() => bounded(compute().exactPower(x, e))),
    "bigint.gcd": (x, y) => compute().exactGcd(x, y),
    "bigint.isqrt": x => x < 0n ? error("isqrt of a negative number") : compute().exactSqrt(x),
  };
}

/** The import object of one capability. A packet belongs to one call. */
export function createComputeHost(capability, bridge) {
  let packet = null, size = 0, at = 0, reply = null;
  return {
    ...(capability === "exact" && bridge ? bigintImports(bridge) : {}),
    call(op, value) {
      switch (op) {
        case 0:
          // The size is unsigned. Words arrive whole, so the buffer rounds up.
          size = value >>> 0;
          if (size > COMPUTE_PACKET_LIMIT) computeMalformed(capability);
          packet = new DataView(new ArrayBuffer((size + 3) & ~3));
          at = 0;
          return 0;
        case 1:
          if (!packet || at === packet.byteLength) computeMalformed(capability);
          packet.setInt32(at, value, true);
          at += 4;
          return 0;
        case 2: {
          if (!packet || at !== packet.byteLength) computeMalformed(capability);
          const bytes = new Uint8Array(packet.buffer, 0, size);
          packet = null;
          try { reply = computePacket(capability, bytes); } finally { if (capability === "crypto") bytes.fill(0); }
          reply.room(3);
          return reply.at;
        }
        default: {
          if (!reply || !(value >= 0 && value < reply.at)) computeMalformed(capability);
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
const COMPUTE_TABLE = `Bytes.from_shift_jis y s
Bytes.from_windows1252 y s
Bytes.to_shift_jis s y
Bytes.to_windows1252 s y
BigFloat.add ssis s
BigFloat.compare ss i
BigFloat.div ssis s
BigFloat.mul ssis s
BigFloat.parse sis s
BigFloat.sub ssis s
BigFloat.to_decimal sis s
BigInt.add ss s
BigInt.compare ss i
BigInt.div ss s
BigInt.gcd ss s
BigInt.isqrt s s
BigInt.mul ss s
BigInt.parse s s
BigInt.pow si s
BigInt.rem ss s
BigInt.sub ss s
Calendar.date s s
Calendar.format is s
Calendar.format_millis is s
Calendar.parse s i
Calendar.parts is (iiiiiii)
Calendar.resolve ss [i]
Calendar.strftime iss s
Calendar.strptime sss [i]
Compress.deflate_compress y y
Compress.deflate_decompress yi y
Compress.gzip_compress y y
Compress.gzip_decompress yi y
Compress.zlib_compress y y
Compress.zlib_decompress yi y
Compress.zstd_compress y y
Compress.zstd_decompress yi y
Crypto.aes256gcm_open yyyy y
Crypto.aes256gcm_seal yyyy y
Crypto.ed25519_public y y
Crypto.ed25519_sign yy y
Crypto.ed25519_verify yyy b
Crypto.es256_sign yy y
Crypto.es256_verify yyy b
Crypto.hkdf_sha256 yyyi y
Crypto.hmac_sha256 yy y
Crypto.hmac_sha256_verify yyy b
Crypto.hmac_sha512 yy y
Crypto.hmac_sha512_verify yyy b
Crypto.password_hash yy y
Crypto.password_verify yyy b
Crypto.rs256_sign yy y
Crypto.rs256_verify yyyy b
Decimal.add ss s
Decimal.compare ss i
Decimal.div ssis s
Decimal.mul ss s
Decimal.parse s s
Decimal.round sis s
Decimal.sub ss s
Digest.algorithm y s
Digest.blake3_derive_key sy y
Digest.blake3_keyed yy y
Digest.blake3_xof yi y
Digest.finish y y
Digest.hash siy y
Digest.hmac syy y
Digest.hmac_verify syyy b
Digest.init si y
Digest.length y i
Digest.siphash24 yy i
Digest.update yy y
Hash.sha256 y s
Hash.sha256_bytes y y
Hash.sha512 y s
Hash.sha512_bytes y y
Interval.add ffff (ff)
Interval.atan ff (ff)
Interval.cos ff (ff)
Interval.cosh ff (ff)
Interval.div ffff (ff)
Interval.exp ff (ff)
Interval.ln ff (ff)
Interval.mul ffff (ff)
Interval.new ff (ff)
Interval.powi ffi (ff)
Interval.sin ff (ff)
Interval.sinh ff (ff)
Interval.sqr ff (ff)
Interval.sqrt ff (ff)
Interval.sub ffff (ff)
Linear.banded ii[f][f] [f]
Linear.bicgstab (ii[i][i][f])[f]fii ([f]if)
Linear.cg (ii[i][i][f])[f]fii ([f]if)
Linear.coo ii[i][i][f] ([i][i][f])
Linear.csr ii[i][i][f] ([i][i][f])
Linear.eig i[f]b ([f][f][f][f])
Linear.evolve (ii[i][i][f])[f][f]ffibfii [f]
Linear.laplacian [i][f][i][f] ([i][i][f][f])
Linear.least_squares [i][f][i][f] [f]
Linear.mean_zero_cg (ii[i][i][f])[f]fii ([f]if)
Linear.mean_zero_direct (ii[i][i][f])[f]i [f]
Linear.solve [i][f][i][f] [f]
Linear.sparse_cholesky (ii[i][i][f])i ([i][i][f][i])
Linear.sparse_cholesky_solve (ii[i][i][f])[i][f] [f]
Linear.sparse_lu (ii[i][i][f])i ([i][i][f][i][i][f][i][i])
Linear.sparse_lu_solve (ii[i][i][f])(ii[i][i][f])[i][i][f] [f]
Linear.sparse_ordering (ii[i][i][f])i [i]
Linear.spmv (ii[i][i][f])[f] [f]
Linear.svd ii[f] ([f][f][f])
Linear.tridiagonal [f][f][f][f] [f]
Random.bernoulli iif [b]
Random.fill_bernoulli iif ([b]i)
Random.fill_exponential iif ([f]i)
Random.fill_integers iiii ([i]i)
Random.fill_normal iiff ([f]i)
Random.fill_poisson iif ([i]i)
Random.fill_sample_indices iii ([i]i)
Random.fill_uniform ii ([f]i)
Random.fill_weighted ii[f] ([i]i)
Random.integers iiii [i]
Random.next_bernoulli if (bi)
Random.next_exponential if (fi)
Random.next_f64 i (fi)
Random.next_int iii (ii)
Random.next_normal iff (fi)
Random.next_poisson if (ii)
Random.next_range iff (fi)
Random.next_u64 i (ii)
Random.next_weighted i[f] (ii)
Random.normal iiff [f]
Random.sample_indices iii [i]
Random.uniform ii [f]
Raster.decode y (iiy)
Raster.jpeg iiy y
Raster.png iiy y
Rational.add ss s
Rational.compare ss i
Rational.div ss s
Rational.mul ss s
Rational.parse s s
Rational.sub ss s
Rational.to_bigfloat sis s
Rational.to_decimal sis s
Regex.capture ssi ?s
Regex.capture_named sss ?s
Regex.captures ss ?[?s]
Regex.captures_all ss [[?s]]
Regex.escape s s
Regex.find ss ?s
Regex.find_all ss [s]
Regex.find_all_spans ss [(siiii)]
Regex.find_span ss ?(siiii)
Regex.is_match ss b
Regex.replace sss s
Regex.replace_all sss s
Regex.replace_all_expand sss s
Regex.replace_expand sss s
Regex.segments ss ([(s[?s])]s)
Regex.split ss [s]
Safetensors.load ys (s[i][f])
Safetensors.load_cnn y (s[f])
Safetensors.save_cnn s[f] y
SciFormat.hdf5_decode ys ((sss[i][i]s[i][s][(ss[i][f][i][s]s)]s)[f][i][s])
SciFormat.hdf5_inspect y (i[(sss[i][i]s[i][s][(ss[i][f][i][s]s)]s)])
SciFormat.netcdf_decode y (i[(sib)][(ss[f]s)][(s[i][i][(ss[f]s)]s[f]s)])
SciFormat.netcdf_encode i[(sib)][(ss[f]s)][(s[i][(ss[f]s)]s[f]s)] y
SciFormat.pack [f]s y
SciFormat.pack_int [i]s y
SciFormat.parquet_decode y (i[(ssssb[b][i][f][s][b])][(ss)]s)
SciFormat.parquet_encode [(ssb[b][i][f][s][b])]sb[(ss)] y
SciFormat.tiff_decode yi [(iiiisiii[(ii[f]s)][f])]
SciFormat.tiff_decode_raw yi [(iiiisiii[(ii[f]s)]y)]
SciFormat.tiff_encode [(iiiiss[f])]sb y
SciFormat.tiff_encode_raw [(iiiissyiff)]sb y
SciFormat.tiff_encode_strips [(iiiiss[f]iff)]sb y
SciFormat.unpack ys [f]
SciFormat.unpack_int ys [i]
Uuid.bytes s y
Uuid.from_bytes y s
Uuid.parse s s
Uuid.v7 iy s
`;
