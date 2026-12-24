// RS256 and ES256 for std.crypto and std.jwt, as crates/shiki-jose. BigInt is
// not constant time: sign only on hosts that the key holder trusts.
const joseText = "invalid JOSE key or signature";
class JoseError extends Error {}
function joseRefuse() { throw new JoseError(joseText); }
function joseInt(bytes) {
  let hex = "";
  for (const b of bytes) hex += b.toString(16).padStart(2, "0");
  return hex === "" ? 0n : BigInt("0x" + hex);
}
function joseBytes(x, n) {
  const hex = x.toString(16).padStart(2 * n, "0");
  return Uint8Array.from({ length: n }, (_, i) => parseInt(hex.slice(2 * i, 2 * i + 2), 16));
}
function josePow(b, e, m) {
  let r = 1n;
  b %= m;
  for (; e > 0n; e >>= 1n) {
    if (e & 1n) r = r * b % m;
    b = b * b % m;
  }
  return r;
}
function joseInverse(a, m) {
  let [r, s, x, y] = [((a % m) + m) % m, m, 1n, 0n];
  while (r > 1n) {
    const q = s / r;
    [r, s, x, y] = [s - q * r, r, y - q * x, x];
  }
  return ((x % m) + m) % m;
}
function joseHash(bytes) { return Uint8Array.from(dgDigest(3, 0n, bytes)); }
function joseHmac(key, ...parts) {
  return Uint8Array.from(dgHmac(3, key, Uint8Array.from(parts.flatMap(p => [...p]))));
}

// EMSA-PKCS1-v1_5 with SHA-256.
function joseEncoded(msg, size) {
  const info = [0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20];
  const out = new Uint8Array(size).fill(0xff);
  out[0] = 0;
  out[1] = 1;
  out[size - 52] = 0;
  out.set(info, size - 51);
  out.set(joseHash(msg), size - 32);
  return joseInt(out);
}
function joseCheckPublic(n, e) {
  if (n % 2n === 0n || e < 2n || e % 2n === 0n || e > (1n << 33n) - 1n) joseRefuse();
}
function joseRsaVerify(modulus, exponent, msg, sig) {
  if (modulus.length < 256 || modulus.length > 512 || exponent.length > 8 || sig.length !== modulus.length) joseRefuse();
  if (exponent.length === 0 || modulus[0] === 0 || exponent[0] === 0) joseRefuse();
  const n = joseInt(modulus), e = joseInt(exponent), s = joseInt(sig);
  joseCheckPublic(n, e);
  if (n >> 2047n === 0n || s >= n) joseRefuse();
  return josePow(s, e, n) === joseEncoded(msg, modulus.length);
}
// Strict DER: one element with a minimal length, or a refusal.
class JoseDer {
  constructor(bytes) { this.bytes = bytes; this.at = 0; }
  get done() { return this.at === this.bytes.length; }
  take(tag) {
    const b = this.bytes;
    if (b[this.at++] !== tag) joseRefuse();
    let n = b[this.at++];
    if (n === undefined || n === 0x80) joseRefuse();
    if (n > 0x80) {
      const size = n - 0x80;
      if (size > 4 || this.at + size > b.length || b[this.at] === 0) joseRefuse();
      n = 0;
      for (let i = 0; i < size; i++) n = n * 256 + b[this.at++];
      if (n < 0x80) joseRefuse();
    }
    if (this.at + n > b.length) joseRefuse();
    this.at += n;
    return b.subarray(this.at - n, this.at);
  }
  uint() {
    const b = this.take(2);
    if (b.length === 0 || b[0] >= 0x80 || (b[0] === 0 && b.length > 1 && b[1] < 0x80)) joseRefuse();
    return joseInt(b);
  }
  end() { if (!this.done) joseRefuse(); }
}
function joseRsaSign(der, msg) {
  if (der.length > 4096) joseRefuse();
  const file = new JoseDer(der), outer = new JoseDer(file.take(0x30));
  file.end();
  if (outer.uint() > 1n) joseRefuse();
  const algorithm = new JoseDer(outer.take(0x30));
  const oid = algorithm.take(6).join();
  if (oid === "42,134,72,134,247,13,1,1,1") {
    if (algorithm.take(5).length !== 0) joseRefuse();
  } else if (oid !== "42,134,72,134,247,13,1,1,10") joseRefuse();
  algorithm.end();
  const wrapped = new JoseDer(outer.take(4)), key = new JoseDer(wrapped.take(0x30));
  wrapped.end();
  if (key.uint() !== 0n) joseRefuse();
  const [n, e, d, p, q] = [key.uint(), key.uint(), key.uint(), key.uint(), key.uint()];
  key.uint(); key.uint(); key.uint();
  key.end();
  joseCheckPublic(n, e);
  const bits = n.toString(2).length;
  if (bits < 2048 || bits > 4096 || p <= 1n || q <= 1n || p * q !== n) joseRefuse();
  if (d * e % (p - 1n) !== 1n || d * e % (q - 1n) !== 1n) joseRefuse();
  const size = Math.ceil(bits / 8), m = joseEncoded(msg, size);
  // Garner's recombination of the two half-size powers.
  const a = josePow(m, d % (p - 1n), p), b = josePow(m, d % (q - 1n), q);
  const s = b + q * ((((a - b) * joseInverse(q, p)) % p + p) % p);
  if (josePow(s, e, n) !== m) joseRefuse();
  return joseBytes(s, size);
}

// ---- P-256 -------------------------------------------------------------------
const joseP = 0xffffffff00000001000000000000000000000000ffffffffffffffffffffffffn;
const joseN = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551n;
const joseB = 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604bn;
const joseG = [0x6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296n,
  0x4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5n, 1n];
function joseMod(x) { const r = x % joseP; return r < 0n ? r + joseP : r; }
// Jacobian coordinates; z = 0 is the point at infinity.
function joseDouble([x, y, z]) {
  if (z === 0n || y === 0n) return [1n, 1n, 0n];
  const zz = z * z % joseP, yy = y * y % joseP, s = 4n * x * yy % joseP;
  const m = 3n * (x - zz) * (x + zz) % joseP;
  const u = joseMod(m * m - 2n * s);
  return [u, joseMod(m * (s - u) - 8n * yy * yy), joseMod(2n * y * z)];
}
function joseAdd(a, b) {
  if (a[2] === 0n) return b;
  if (b[2] === 0n) return a;
  const zz = a[2] * a[2] % joseP, ww = b[2] * b[2] % joseP;
  const u = a[0] * ww % joseP, s = a[1] * ww * b[2] % joseP;
  const h = joseMod(b[0] * zz - u), r = joseMod(b[1] * zz * a[2] - s);
  if (h === 0n) return r === 0n ? joseDouble(a) : [1n, 1n, 0n];
  const hh = h * h % joseP, hhh = h * hh % joseP, v = u * hh % joseP;
  const x = joseMod(r * r - hhh - 2n * v);
  return [x, joseMod(r * (v - x) - s * hhh), a[2] * b[2] * h % joseP];
}
function joseMul(k, point) {
  let r = [1n, 1n, 0n];
  for (let i = 255n; i >= 0n; i--) {
    r = joseDouble(r);
    if (k >> i & 1n) r = joseAdd(r, point);
  }
  return r;
}
function joseX([x, , z]) {
  const w = joseInverse(z, joseP);
  return x * w * w % joseP;
}
function joseEcVerify(key, msg, sig) {
  if (key.length !== 65 || key[0] !== 4 || sig.length !== 64) joseRefuse();
  const x = joseInt(key.subarray(1, 33)), y = joseInt(key.subarray(33));
  if (x >= joseP || y >= joseP || joseMod(y * y - x * x * x + 3n * x - joseB) !== 0n) joseRefuse();
  const r = joseInt(sig.subarray(0, 32)), s = joseInt(sig.subarray(32));
  if (r === 0n || s === 0n || r >= joseN || s >= joseN) joseRefuse();
  const w = joseInverse(s, joseN), z = joseInt(joseHash(msg));
  const point = joseAdd(joseMul(z * w % joseN, joseG), joseMul(r * w % joseN, [x, y, 1n]));
  return point[2] !== 0n && joseX(point) % joseN === r;
}
// Deterministic nonces of RFC 6979.
function joseEcSign(scalar, msg) {
  if (scalar.length !== 32) joseRefuse();
  const d = joseInt(scalar);
  if (d === 0n || d >= joseN) joseRefuse();
  const z = joseInt(joseHash(msg)), h = joseBytes(z % joseN, 32);
  let k = new Uint8Array(32), v = new Uint8Array(32).fill(1);
  for (const tag of [0, 1]) {
    k = joseHmac(k, v, [tag], scalar, h);
    v = joseHmac(k, v);
  }
  for (;;) {
    v = joseHmac(k, v);
    const nonce = joseInt(v);
    if (nonce > 0n && nonce < joseN) {
      const r = joseX(joseMul(nonce, joseG)) % joseN;
      const s = joseInverse(nonce, joseN) * (z + r * d) % joseN;
      if (r !== 0n && s !== 0n) {
        const out = new Uint8Array(64);
        out.set(joseBytes(r, 32));
        out.set(joseBytes(s, 32), 32);
        return out;
      }
    }
    k = joseHmac(k, v, [0]);
    v = joseHmac(k, v);
  }
}
function joseCall(name, args) {
  try {
    const input = args.map(a => {
      if (a.length > 65536) throw new JoseError("invalid cryptographic input length");
      if (!(a instanceof Uint8Array)) throw new JoseError("byte outside 0..255");
      return a;
    });
    const run = { rs256_verify: joseRsaVerify, rs256_sign: joseRsaSign, es256_verify: joseEcVerify, es256_sign: joseEcSign }[name];
    return variant("Ok", [run(...input)]);
  } catch (e) {
    if (e instanceof JoseError) return variant("Err", [e.message]);
    throw e;
  }
}

export { joseCall };
import { dgDigest, dgHmac } from "../javascript/digest.mjs";
import { variant } from "./values.mjs";
