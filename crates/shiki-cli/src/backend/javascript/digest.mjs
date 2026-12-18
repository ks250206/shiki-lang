// std.hash primitives (ADR 0179): a port of the interpreter's digest.rs
// and of Hash.* in binary.rs. Streaming hasher states use the same byte
// layout, so a state made on one backend continues on another.
class DigestError extends Error {}
function digestFail(message) { throw new DigestError(message); }
const DG_M64 = (1n << 64n) - 1n;
const DG_STREAM_LIMIT = (1n << 61n) - 1n;
const DG_BAD_STATE = "invalid hasher state";
const DG_ALGS = ["md5", "sha1", "sha256", "sha512", "sha3-256", "sha3-512", "blake3", "xxh64", "xxh3-128"];
const dgRotl = (x, n) => ((x << n) | (x >>> (32 - n))) >>> 0;
const dgRotr = (x, n) => ((x >>> n) | (x << (32 - n))) >>> 0;
const dgRotl64 = (x, n) => ((x << BigInt(n)) | (x >> BigInt(64 - n))) & DG_M64;
const dgRotr64 = (x, n) => ((x >> BigInt(n)) | (x << BigInt(64 - n))) & DG_M64;
const dgMul64 = (a, b) => (a * b) & DG_M64;
const dgAdd64 = (a, b) => (a + b) & DG_M64;
const dgLe32 = (b, at) => (b[at] | b[at + 1] << 8 | b[at + 2] << 16 | b[at + 3] << 24) >>> 0;
const dgBe32 = (b, at) => (b[at] << 24 | b[at + 1] << 16 | b[at + 2] << 8 | b[at + 3]) >>> 0;
const dgLe64 = (b, at) => BigInt(dgLe32(b, at)) | BigInt(dgLe32(b, at + 4)) << 32n;
const dgBe64 = (b, at) => BigInt(dgBe32(b, at)) << 32n | BigInt(dgBe32(b, at + 4));
function dgPut32(out, w, little) {
  for (let k = 0; k < 4; k++) out.push(little ? (w >>> (8 * k)) & 255 : (w >>> (24 - 8 * k)) & 255);
}
function dgPut64(out, w, little) {
  for (let k = 0; k < 8; k++) out.push(Number((w >> BigInt(little ? 8 * k : 56 - 8 * k)) & 255n));
}
// Rust's `{:?}` of a string.
function dgDebug(text) {
  let out = '"';
  for (const c of text) {
    const named = { '"': '\\"', "\\": "\\\\", "\n": "\\n", "\r": "\\r", "\t": "\\t", "\0": "\\0" }[c];
    if (named) out += named;
    else if (c !== " " && /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Cn}\p{Zl}\p{Zp}\p{Zs}\p{Grapheme_Extend}]/u.test(c))
      out += "\\u{" + c.codePointAt(0).toString(16) + "}";
    else out += c;
  }
  return out + '"';
}
// The bytes of a Shiki byte array, with the interpreter's limits.
function dgBytes(value) {
  try { return checkedBytes(value); } catch (e) { digestFail(e.message); }
}
function dgAlgorithm(name) {
  const k = DG_ALGS.indexOf(name);
  if (k < 0) digestFail(`unknown hash algorithm ${dgDebug(name)}`);
  return k + 1;
}
function dgSeed(alg, seed) {
  if (seed !== 0n && alg !== 8 && alg !== 9) digestFail("only xxh64 and xxh3-128 accept a seed");
  return BigInt.asUintN(64, seed);
}
// Block buffering shared by the Merkle-Damgard and sponge constructions.
function dgAbsorb(state, block, data, f) {
  let at = 0;
  if (state.buf.length > 0) {
    const take = Math.min(block - state.buf.length, data.length);
    state.buf = state.buf.concat(Array.from(data.subarray(0, take)));
    at = take;
    if (state.buf.length === block) { f(Uint8Array.from(state.buf)); state.buf = []; }
  }
  for (; data.length - at >= block; at += block) f(data.subarray(at, at + block));
  state.buf = state.buf.concat(Array.from(data.subarray(at)));
}

// ---- MD5, SHA-1, SHA-256 ---------------------------------------------------
const DG_MD5_K = Array.from({ length: 64 }, (_, i) => Math.floor(Math.abs(Math.sin(i + 1)) * 2 ** 32) >>> 0);
const DG_MD5_S = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
const DG_SHA256_K = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
const DG_SHA256_IV = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
function dgMd5(h, block) {
  const m = Array.from({ length: 16 }, (_, k) => dgLe32(block, 4 * k));
  let [a, b, c, d] = h;
  for (let i = 0; i < 64; i++) {
    const r = i >> 4;
    const [f, g] = r === 0 ? [(b & c) | (~b & d), i] : r === 1 ? [(d & b) | (~d & c), (5 * i + 1) % 16]
      : r === 2 ? [b ^ c ^ d, (3 * i + 5) % 16] : [c ^ (b | ~d), (7 * i) % 16];
    const rotated = dgRotl((a + (f >>> 0) + DG_MD5_K[i] + m[g]) >>> 0, DG_MD5_S[r * 4 + i % 4]);
    a = d; d = c; c = b; b = (b + rotated) >>> 0;
  }
  [a, b, c, d].forEach((y, k) => { h[k] = (h[k] + y) >>> 0; });
}
function dgSha1(h, block) {
  const w = new Array(80);
  for (let k = 0; k < 16; k++) w[k] = dgBe32(block, 4 * k);
  for (let k = 16; k < 80; k++) w[k] = dgRotl((w[k - 3] ^ w[k - 8] ^ w[k - 14] ^ w[k - 16]) >>> 0, 1);
  let [a, b, c, d, e] = h;
  for (let i = 0; i < 80; i++) {
    const r = Math.floor(i / 20);
    const [f, k] = r === 0 ? [(b & c) | (~b & d), 0x5a827999] : r === 1 ? [b ^ c ^ d, 0x6ed9eba1]
      : r === 2 ? [(b & c) | (b & d) | (c & d), 0x8f1bbcdc] : [b ^ c ^ d, 0xca62c1d6];
    const t = (dgRotl(a, 5) + (f >>> 0) + e + k + w[i]) >>> 0;
    e = d; d = c; c = dgRotl(b, 30); b = a; a = t;
  }
  [a, b, c, d, e].forEach((y, k) => { h[k] = (h[k] + y) >>> 0; });
}
function dgSha256(h, block) {
  const w = new Array(64);
  for (let k = 0; k < 16; k++) w[k] = dgBe32(block, 4 * k);
  for (let i = 16; i < 64; i++) {
    const s0 = dgRotr(w[i - 15], 7) ^ dgRotr(w[i - 15], 18) ^ (w[i - 15] >>> 3);
    const s1 = dgRotr(w[i - 2], 17) ^ dgRotr(w[i - 2], 19) ^ (w[i - 2] >>> 10);
    w[i] = (w[i - 16] + (s0 >>> 0) + w[i - 7] + (s1 >>> 0)) >>> 0;
  }
  let s = h.slice(0, 8);
  for (let i = 0; i < 64; i++) {
    const s1 = dgRotr(s[4], 6) ^ dgRotr(s[4], 11) ^ dgRotr(s[4], 25);
    const ch = (s[4] & s[5]) ^ (~s[4] & s[6]);
    const t1 = (s[7] + (s1 >>> 0) + (ch >>> 0) + DG_SHA256_K[i] + w[i]) >>> 0;
    const s0 = dgRotr(s[0], 2) ^ dgRotr(s[0], 13) ^ dgRotr(s[0], 22);
    const maj = (s[0] & s[1]) ^ (s[0] & s[2]) ^ (s[1] & s[2]);
    const t2 = ((s0 >>> 0) + (maj >>> 0)) >>> 0;
    s = [(t1 + t2) >>> 0, s[0], s[1], s[2], (s[3] + t1) >>> 0, s[4], s[5], s[6]];
  }
  s.forEach((y, k) => { h[k] = (h[k] + y) >>> 0; });
}

// ---- SHA-512 ---------------------------------------------------------------
const DG_SHA512_K = [
  "428a2f98d728ae22", "7137449123ef65cd", "b5c0fbcfec4d3b2f", "e9b5dba58189dbbc", "3956c25bf348b538",
  "59f111f1b605d019", "923f82a4af194f9b", "ab1c5ed5da6d8118", "d807aa98a3030242", "12835b0145706fbe",
  "243185be4ee4b28c", "550c7dc3d5ffb4e2", "72be5d74f27b896f", "80deb1fe3b1696b1", "9bdc06a725c71235",
  "c19bf174cf692694", "e49b69c19ef14ad2", "efbe4786384f25e3", "0fc19dc68b8cd5b5", "240ca1cc77ac9c65",
  "2de92c6f592b0275", "4a7484aa6ea6e483", "5cb0a9dcbd41fbd4", "76f988da831153b5", "983e5152ee66dfab",
  "a831c66d2db43210", "b00327c898fb213f", "bf597fc7beef0ee4", "c6e00bf33da88fc2", "d5a79147930aa725",
  "06ca6351e003826f", "142929670a0e6e70", "27b70a8546d22ffc", "2e1b21385c26c926", "4d2c6dfc5ac42aed",
  "53380d139d95b3df", "650a73548baf63de", "766a0abb3c77b2a8", "81c2c92e47edaee6", "92722c851482353b",
  "a2bfe8a14cf10364", "a81a664bbc423001", "c24b8b70d0f89791", "c76c51a30654be30", "d192e819d6ef5218",
  "d69906245565a910", "f40e35855771202a", "106aa07032bbd1b8", "19a4c116b8d2d0c8", "1e376c085141ab53",
  "2748774cdf8eeb99", "34b0bcb5e19b48a8", "391c0cb3c5c95a63", "4ed8aa4ae3418acb", "5b9cca4f7763e373",
  "682e6ff3d6b2b8a3", "748f82ee5defb2fc", "78a5636f43172f60", "84c87814a1f0ab72", "8cc702081a6439ec",
  "90befffa23631e28", "a4506cebde82bde9", "bef9a3f7b2c67915", "c67178f2e372532b", "ca273eceea26619c",
  "d186b8c721c0c207", "eada7dd6cde0eb1e", "f57d4f7fee6ed178", "06f067aa72176fba", "0a637dc5a2c898a6",
  "113f9804bef90dae", "1b710b35131c471b", "28db77f523047d84", "32caab7b40c72493", "3c9ebe0a15c9bebc",
  "431d67c49c100d4c", "4cc5d4becb3e42b6", "597f299cfc657e2a", "5fcb6fab3ad6faec", "6c44198c4a475817",
].map(x => BigInt("0x" + x));
const DG_SHA512_IV = ["6a09e667f3bcc908", "bb67ae8584caa73b", "3c6ef372fe94f82b", "a54ff53a5f1d36f1",
  "510e527fade682d1", "9b05688c2b3e6c1f", "1f83d9abfb41bd6b", "5be0cd19137e2179"].map(x => BigInt("0x" + x));
function dgSha512(h, block) {
  const w = new Array(80);
  for (let k = 0; k < 16; k++) w[k] = dgBe64(block, 8 * k);
  for (let i = 16; i < 80; i++) {
    const s0 = dgRotr64(w[i - 15], 1) ^ dgRotr64(w[i - 15], 8) ^ (w[i - 15] >> 7n);
    const s1 = dgRotr64(w[i - 2], 19) ^ dgRotr64(w[i - 2], 61) ^ (w[i - 2] >> 6n);
    w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & DG_M64;
  }
  let [a, b, c, d, e, f, g, hh] = h;
  for (let i = 0; i < 80; i++) {
    const s1 = dgRotr64(e, 14) ^ dgRotr64(e, 18) ^ dgRotr64(e, 41);
    const ch = (e & f) ^ (~e & DG_M64 & g);
    const t1 = (hh + s1 + ch + DG_SHA512_K[i] + w[i]) & DG_M64;
    const s0 = dgRotr64(a, 28) ^ dgRotr64(a, 34) ^ dgRotr64(a, 39);
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const t2 = (s0 + maj) & DG_M64;
    hh = g; g = f; f = e; e = (d + t1) & DG_M64; d = c; c = b; b = a; a = (t1 + t2) & DG_M64;
  }
  [a, b, c, d, e, f, g, hh].forEach((y, k) => { h[k] = (h[k] + y) & DG_M64; });
}

// ---- SHA-3 -----------------------------------------------------------------
const DG_KECCAK_RC = ["1", "8082", "800000000000808a", "8000000080008000", "808b", "80000001",
  "8000000080008081", "8000000000008009", "8a", "88", "80008009", "8000000a", "8000808b",
  "800000000000008b", "8000000000008089", "8000000000008003", "8000000000008002", "8000000000000080",
  "800a", "800000008000000a", "8000000080008081", "8000000000008080", "80000001", "8000000080008008"].map(x => BigInt("0x" + x));
const DG_KECCAK_RHO = [1, 3, 6, 10, 15, 21, 28, 36, 45, 55, 2, 14, 27, 41, 56, 8, 25, 43, 62, 18, 39, 61, 20, 44];
const DG_KECCAK_PI = [10, 7, 11, 17, 18, 3, 5, 16, 8, 21, 24, 4, 15, 23, 19, 13, 12, 2, 20, 14, 22, 9, 6, 1];
function dgKeccak(a) {
  for (const rc of DG_KECCAK_RC) {
    const c = [0, 1, 2, 3, 4].map(x => a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20]);
    for (let x = 0; x < 5; x++) {
      const d = c[(x + 4) % 5] ^ dgRotl64(c[(x + 1) % 5], 1);
      for (let y = 0; y < 5; y++) a[x + 5 * y] ^= d;
    }
    let last = a[1];
    for (let k = 0; k < 24; k++) {
      const j = DG_KECCAK_PI[k], next = a[j];
      a[j] = dgRotl64(last, DG_KECCAK_RHO[k]);
      last = next;
    }
    for (let y = 0; y < 5; y++) {
      const row = a.slice(5 * y, 5 * y + 5);
      for (let x = 0; x < 5; x++) a[5 * y + x] = row[x] ^ (~row[(x + 1) % 5] & DG_M64 & row[(x + 2) % 5]);
    }
    a[0] ^= rc;
  }
}

// ---- BLAKE3 ----------------------------------------------------------------
const DG_B3_SCHEDULE = [
  [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8],
  [3, 4, 10, 12, 13, 2, 7, 14, 6, 5, 9, 0, 11, 15, 8, 1], [10, 7, 12, 9, 14, 3, 13, 15, 4, 0, 11, 2, 5, 8, 1, 6],
  [12, 13, 9, 11, 15, 10, 14, 8, 7, 2, 5, 3, 0, 1, 6, 4], [9, 14, 11, 5, 8, 12, 15, 1, 13, 3, 0, 10, 2, 6, 4, 7],
  [11, 15, 5, 0, 1, 9, 8, 6, 14, 10, 2, 12, 3, 4, 7, 13],
];
const DG_B3 = { start: 1, end: 2, parent: 4, root: 8, keyed: 16, context: 32, material: 64 };
function dgB3G(s, a, b, c, d, x, y) {
  s[a] = (s[a] + s[b] + x) >>> 0; s[d] = dgRotr((s[d] ^ s[a]) >>> 0, 16);
  s[c] = (s[c] + s[d]) >>> 0; s[b] = dgRotr((s[b] ^ s[c]) >>> 0, 12);
  s[a] = (s[a] + s[b] + y) >>> 0; s[d] = dgRotr((s[d] ^ s[a]) >>> 0, 8);
  s[c] = (s[c] + s[d]) >>> 0; s[b] = dgRotr((s[b] ^ s[c]) >>> 0, 7);
}
function dgB3Compress(cv, block, counter, len, flags) {
  const s = [...cv, ...DG_SHA256_IV.slice(0, 4), Number(counter & 0xffffffffn), Number(counter >> 32n), len, flags];
  for (const m of DG_B3_SCHEDULE) {
    dgB3G(s, 0, 4, 8, 12, block[m[0]], block[m[1]]); dgB3G(s, 1, 5, 9, 13, block[m[2]], block[m[3]]);
    dgB3G(s, 2, 6, 10, 14, block[m[4]], block[m[5]]); dgB3G(s, 3, 7, 11, 15, block[m[6]], block[m[7]]);
    dgB3G(s, 0, 5, 10, 15, block[m[8]], block[m[9]]); dgB3G(s, 1, 6, 11, 12, block[m[10]], block[m[11]]);
    dgB3G(s, 2, 7, 8, 13, block[m[12]], block[m[13]]); dgB3G(s, 3, 4, 9, 14, block[m[14]], block[m[15]]);
  }
  for (let i = 0; i < 8; i++) { s[i] = (s[i] ^ s[i + 8]) >>> 0; s[i + 8] = (s[i + 8] ^ cv[i]) >>> 0; }
  return s;
}
const dgB3Words = block => Array.from({ length: 16 }, (_, k) => dgLe32(block, 4 * k));
class DigestBlake3 {
  constructor(key, flags) {
    this.key = key; this.flags = flags; this.cv = key.slice(); this.counter = 0n;
    this.block = new Uint8Array(64); this.blockLen = 0; this.compressed = 0; this.stack = [];
  }
  chunkLen() { return 64 * this.compressed + this.blockLen; }
  startFlag() { return this.compressed === 0 ? DG_B3.start : 0; }
  chunkOutput() {
    return { cv: this.cv, block: dgB3Words(this.block), counter: this.counter, len: this.blockLen,
      flags: this.flags | this.startFlag() | DG_B3.end };
  }
  parent(left, right) {
    return { cv: this.key, block: [...left, ...right], counter: 0n, len: 64, flags: this.flags | DG_B3.parent };
  }
  static chain(o) { return dgB3Compress(o.cv, o.block, o.counter, o.len, o.flags).slice(0, 8); }
  pushChunk(cv, total) {
    while ((total & 1n) === 0n && this.stack.length > 0) {
      cv = DigestBlake3.chain(this.parent(this.stack.pop(), cv));
      total >>= 1n;
    }
    this.stack.push(cv);
  }
  feed(data) {
    let at = 0;
    while (at < data.length) {
      if (this.chunkLen() === 1024) {
        const cv = DigestBlake3.chain(this.chunkOutput()), total = this.counter + 1n;
        this.pushChunk(cv, total);
        this.cv = this.key.slice(); this.counter = total; this.block = new Uint8Array(64);
        this.blockLen = 0; this.compressed = 0;
      }
      if (this.blockLen === 64) {
        this.cv = dgB3Compress(this.cv, dgB3Words(this.block), this.counter, 64, this.flags | this.startFlag()).slice(0, 8);
        this.compressed++; this.block = new Uint8Array(64); this.blockLen = 0;
      }
      const take = Math.min(1024 - this.chunkLen(), 64 - this.blockLen, data.length - at);
      this.block.set(data.subarray(at, at + take), this.blockLen);
      this.blockLen += take;
      at += take;
    }
  }
  finish(length) {
    let o = this.chunkOutput();
    for (let k = this.stack.length - 1; k >= 0; k--) o = this.parent(this.stack[k], DigestBlake3.chain(o));
    const out = [];
    for (let counter = 0n; out.length < length; counter++) {
      for (const w of dgB3Compress(o.cv, o.block, counter, o.len, o.flags | DG_B3.root))
        for (let k = 0; k < 4 && out.length < length; k++) out.push((w >>> (8 * k)) & 255);
    }
    return out;
  }
}
const dgB3Key = key => Array.from({ length: 8 }, (_, k) => dgLe32(key, 4 * k));

// ---- xxHash ----------------------------------------------------------------
const DG_P32 = [0x9E3779B1n, 0x85EBCA77n, 0xC2B2AE3Dn];
const DG_P64 = [0x9E3779B185EBCA87n, 0xC2B2AE3D27D4EB4Fn, 0x165667B19E3779F9n, 0x85EBCA77C2B2AE63n, 0x27D4EB2F165667C5n];
const DG_MX1 = 0x165667919E3779F9n, DG_MX2 = 0x9FB21C651E98DF25n;
const dgXRound = (acc, input) => dgMul64(dgRotl64(dgAdd64(acc, dgMul64(input, DG_P64[1])), 31), DG_P64[0]);
const dgXMerge = (acc, v) => dgAdd64(dgMul64(acc ^ dgXRound(0n, v), DG_P64[0]), DG_P64[3]);
function dgXAvalanche(h) {
  h ^= h >> 33n; h = dgMul64(h, DG_P64[1]); h ^= h >> 29n; h = dgMul64(h, DG_P64[2]);
  return h ^ (h >> 32n);
}
function dgXxh64Init(seed) {
  return [dgAdd64(dgAdd64(seed, DG_P64[0]), DG_P64[1]), dgAdd64(seed, DG_P64[1]), seed, (seed - DG_P64[0]) & DG_M64];
}
function dgXxh64Finish(st, total) {
  let h;
  if (total >= 32n) {
    const [v1, v2, v3, v4] = st.v;
    h = (dgRotl64(v1, 1) + dgRotl64(v2, 7) + dgRotl64(v3, 12) + dgRotl64(v4, 18)) & DG_M64;
    for (const v of st.v) h = dgXMerge(h, v);
  } else h = dgAdd64(st.seed, DG_P64[4]);
  h = dgAdd64(h, total);
  const rest = Uint8Array.from(st.buf);
  let at = 0;
  for (; rest.length - at >= 8; at += 8) {
    h ^= dgXRound(0n, dgLe64(rest, at));
    h = dgAdd64(dgMul64(dgRotl64(h, 27), DG_P64[0]), DG_P64[3]);
  }
  if (rest.length - at >= 4) {
    h ^= dgMul64(BigInt(dgLe32(rest, at)), DG_P64[0]);
    h = dgAdd64(dgMul64(dgRotl64(h, 23), DG_P64[1]), DG_P64[2]);
    at += 4;
  }
  for (; at < rest.length; at++) {
    h ^= dgMul64(BigInt(rest[at]), DG_P64[4]);
    h = dgMul64(dgRotl64(h, 11), DG_P64[0]);
  }
  return dgXAvalanche(h);
}
const DG_XXH3_SECRET = Uint8Array.from([
  0xb8, 0xfe, 0x6c, 0x39, 0x23, 0xa4, 0x4b, 0xbe, 0x7c, 0x01, 0x81, 0x2c, 0xf7, 0x21, 0xad, 0x1c,
  0xde, 0xd4, 0x6d, 0xe9, 0x83, 0x90, 0x97, 0xdb, 0x72, 0x40, 0xa4, 0xa4, 0xb7, 0xb3, 0x67, 0x1f,
  0xcb, 0x79, 0xe6, 0x4e, 0xcc, 0xc0, 0xe5, 0x78, 0x82, 0x5a, 0xd0, 0x7d, 0xcc, 0xff, 0x72, 0x21,
  0xb8, 0x08, 0x46, 0x74, 0xf7, 0x43, 0x24, 0x8e, 0xe0, 0x35, 0x90, 0xe6, 0x81, 0x3a, 0x26, 0x4c,
  0x3c, 0x28, 0x52, 0xbb, 0x91, 0xc3, 0x00, 0xcb, 0x88, 0xd0, 0x65, 0x8b, 0x1b, 0x53, 0x2e, 0xa3,
  0x71, 0x64, 0x48, 0x97, 0xa2, 0x0d, 0xf9, 0x4e, 0x38, 0x19, 0xef, 0x46, 0xa9, 0xde, 0xac, 0xd8,
  0xa8, 0xfa, 0x76, 0x3f, 0xe3, 0x9c, 0x34, 0x3f, 0xf9, 0xdc, 0xbb, 0xc7, 0xc7, 0x0b, 0x4f, 0x1d,
  0x8a, 0x51, 0xe0, 0x4b, 0xcd, 0xb4, 0x59, 0x31, 0xc8, 0x9f, 0x7e, 0xc9, 0xd9, 0x78, 0x73, 0x64,
  0xea, 0xc5, 0xac, 0x83, 0x34, 0xd3, 0xeb, 0xc3, 0xc5, 0x81, 0xa0, 0xff, 0xfa, 0x13, 0x63, 0xeb,
  0x17, 0x0d, 0xdd, 0x51, 0xb7, 0xf0, 0xda, 0x49, 0xd3, 0x16, 0x55, 0x26, 0x29, 0xd4, 0x68, 0x9e,
  0x2b, 0x16, 0xbe, 0x58, 0x7d, 0x47, 0xa1, 0xfc, 0x8f, 0xf8, 0xb8, 0xd1, 0x7a, 0xd0, 0x31, 0xce,
  0x45, 0xcb, 0x3a, 0x8f, 0x95, 0x16, 0x04, 0x28, 0xaf, 0xd7, 0xfb, 0xca, 0xbb, 0x4b, 0x40, 0x7e,
]);
const DG_XXH3_INIT = [DG_P32[2], DG_P64[0], DG_P64[1], DG_P64[2], DG_P64[3], DG_P32[1], DG_P64[4], DG_P32[0]];
function dgMul128(a, b) { const p = a * b; return [p & DG_M64, p >> 64n]; }
function dgFold64(a, b) { const [lo, hi] = dgMul128(a, b); return lo ^ hi; }
function dgX3Avalanche(h) { h ^= h >> 37n; h = dgMul64(h, DG_MX1); return h ^ (h >> 32n); }
const dgSwap32 = x => ((x & 0xff) << 24 | (x & 0xff00) << 8 | (x >>> 8) & 0xff00 | x >>> 24) >>> 0;
function dgSwap64(x) { let r = 0n; for (let k = 0; k < 8; k++) { r = (r << 8n) | (x & 255n); x >>= 8n; } return r; }
function dgMix16(input, at, secret, s, seed) {
  return dgFold64(dgLe64(input, at) ^ dgAdd64(dgLe64(secret, s), seed),
    dgLe64(input, at + 8) ^ ((dgLe64(secret, s + 8) - seed) & DG_M64));
}
function dgMix32(acc, input, a, b, s, seed) {
  let lo = dgAdd64(acc[0], dgMix16(input, a, DG_XXH3_SECRET, s, seed));
  lo ^= dgAdd64(dgLe64(input, b), dgLe64(input, b + 8));
  let hi = dgAdd64(acc[1], dgMix16(input, b, DG_XXH3_SECRET, s + 16, seed));
  hi ^= dgAdd64(dgLe64(input, a), dgLe64(input, a + 8));
  return [lo, hi];
}
function dgFinishMid(acc, len, seed) {
  const lo = dgAdd64(acc[0], acc[1]);
  const hi = (dgMul64(acc[0], DG_P64[0]) + dgMul64(acc[1], DG_P64[3]) + dgMul64((len - seed) & DG_M64, DG_P64[1])) & DG_M64;
  return [dgX3Avalanche(lo), (0n - dgX3Avalanche(hi)) & DG_M64];
}
function dgXxh3Short(input, seed) {
  const s = DG_XXH3_SECRET, len = input.length, len64 = BigInt(len);
  if (len === 0) {
    return [dgXAvalanche(seed ^ (dgLe64(s, 64) ^ dgLe64(s, 72))), dgXAvalanche(seed ^ (dgLe64(s, 80) ^ dgLe64(s, 88)))];
  }
  if (len <= 3) {
    const combinedl = ((input[0] << 16) | (input[len >> 1] << 24) | input[len - 1] | (len << 8)) >>> 0;
    const combinedh = dgRotl(dgSwap32(combinedl), 13);
    const bitflipl = dgAdd64(BigInt((dgLe32(s, 0) ^ dgLe32(s, 4)) >>> 0), seed);
    const bitfliph = (BigInt((dgLe32(s, 8) ^ dgLe32(s, 12)) >>> 0) - seed) & DG_M64;
    return [dgXAvalanche(BigInt(combinedl) ^ bitflipl), dgXAvalanche(BigInt(combinedh) ^ bitfliph)];
  }
  if (len <= 8) {
    const seed2 = seed ^ (BigInt(dgSwap32(Number(seed & 0xffffffffn))) << 32n);
    const input64 = dgAdd64(BigInt(dgLe32(input, 0)), BigInt(dgLe32(input, len - 4)) << 32n);
    const keyed = input64 ^ dgAdd64(dgLe64(s, 16) ^ dgLe64(s, 24), seed2);
    let [lo, hi] = dgMul128(keyed, dgAdd64(DG_P64[0], len64 << 2n));
    hi = dgAdd64(hi, (lo << 1n) & DG_M64);
    lo ^= hi >> 3n;
    lo ^= lo >> 35n;
    lo = dgMul64(lo, DG_MX2);
    lo ^= lo >> 28n;
    return [lo, dgX3Avalanche(hi)];
  }
  if (len <= 16) {
    const bitflipl = ((dgLe64(s, 32) ^ dgLe64(s, 40)) - seed) & DG_M64;
    const bitfliph = dgAdd64(dgLe64(s, 48) ^ dgLe64(s, 56), seed);
    const inputLo = dgLe64(input, 0);
    let inputHi = dgLe64(input, len - 8);
    let [lo, hi] = dgMul128(inputLo ^ inputHi ^ bitflipl, DG_P64[0]);
    lo = dgAdd64(lo, ((len64 - 1n) << 54n) & DG_M64);
    inputHi ^= bitfliph;
    hi = (hi + inputHi + dgMul64(inputHi & 0xffffffffn, DG_P32[1] - 1n)) & DG_M64;
    lo ^= dgSwap64(hi);
    const [hLo, hHi0] = dgMul128(lo, DG_P64[1]);
    const hHi = dgAdd64(hHi0, dgMul64(hi, DG_P64[1]));
    return [dgX3Avalanche(hLo), dgX3Avalanche(hHi)];
  }
  let acc = [dgMul64(len64, DG_P64[0]), 0n];
  if (len <= 128) {
    if (len > 32) {
      if (len > 64) {
        if (len > 96) acc = dgMix32(acc, input, 48, len - 64, 96, seed);
        acc = dgMix32(acc, input, 32, len - 48, 64, seed);
      }
      acc = dgMix32(acc, input, 16, len - 32, 32, seed);
    }
    acc = dgMix32(acc, input, 0, len - 16, 0, seed);
    return dgFinishMid(acc, len64, seed);
  }
  for (let i = 32; i < 160; i += 32) acc = dgMix32(acc, input, i - 32, i - 16, i - 32, seed);
  acc = [dgX3Avalanche(acc[0]), dgX3Avalanche(acc[1])];
  for (let i = 160; i <= len; i += 32) acc = dgMix32(acc, input, i - 32, i - 16, 3 + i - 160, seed);
  acc = dgMix32(acc, input, len - 16, len - 32, 136 - 17 - 16, (0n - seed) & DG_M64);
  return dgFinishMid(acc, len64, seed);
}
function dgXxh3Secret(seed) {
  const secret = DG_XXH3_SECRET.slice();
  if (seed !== 0n) {
    const view = new DataView(secret.buffer);
    for (let i = 0; i < 12; i++) {
      view.setBigUint64(16 * i, dgAdd64(dgLe64(DG_XXH3_SECRET, 16 * i), seed), true);
      view.setBigUint64(16 * i + 8, (dgLe64(DG_XXH3_SECRET, 16 * i + 8) - seed) & DG_M64, true);
    }
  }
  return secret;
}
function dgXAccumulate(acc, stripe, secret, at) {
  for (let lane = 0; lane < 8; lane++) {
    const data = dgLe64(stripe, lane * 8), key = data ^ dgLe64(secret, at + lane * 8);
    acc[lane ^ 1] = dgAdd64(acc[lane ^ 1], data);
    acc[lane] = dgAdd64(acc[lane], (key & 0xffffffffn) * (key >> 32n));
  }
}
function dgXScramble(acc, secret) {
  for (let lane = 0; lane < 8; lane++) {
    let v = acc[lane];
    v ^= v >> 47n;
    v ^= dgLe64(secret, 128 + lane * 8);
    acc[lane] = dgMul64(v, DG_P32[0]);
  }
}
function dgXMergeAcc(acc, secret, at, start) {
  let result = start;
  for (let i = 0; i < 4; i++)
    result = dgAdd64(result, dgFold64(acc[2 * i] ^ dgLe64(secret, at + 16 * i), acc[2 * i + 1] ^ dgLe64(secret, at + 16 * i + 8)));
  return dgX3Avalanche(result);
}
// One stripe into the accumulators, scrambling after each full block.
function dgXStripe(st, stripe) {
  dgXAccumulate(st.acc, stripe, st.secret, st.stripes * 8);
  if (++st.stripes === 16) { dgXScramble(st.acc, st.secret); st.stripes = 0; }
}
function dgXxh3Feed(st, data, totalAfter) {
  if (totalAfter <= 240n) { st.buf = st.buf.concat(Array.from(data)); return; }
  let last = null, rest = data;
  if (st.buf.length > 0) {
    if (st.buf.length + rest.length > 64) {
      if (st.buf.length <= 64) {
        const take = 64 - st.buf.length;
        st.buf = st.buf.concat(Array.from(rest.subarray(0, take)));
        rest = rest.subarray(take);
        last = Uint8Array.from(st.buf);
        dgXStripe(st, last);
        st.buf = [];
      } else {
        let offset = 0;
        while (st.buf.length - offset + rest.length > 64 && st.buf.length - offset >= 64) {
          last = Uint8Array.from(st.buf.slice(offset, offset + 64));
          dgXStripe(st, last);
          offset += 64;
        }
        st.buf = st.buf.slice(offset);
        if (st.buf.length > 0 && st.buf.length + rest.length > 64) {
          const take = 64 - st.buf.length;
          st.buf = st.buf.concat(Array.from(rest.subarray(0, take)));
          rest = rest.subarray(take);
          last = Uint8Array.from(st.buf);
          dgXStripe(st, last);
          st.buf = [];
        }
      }
    } else { st.buf = st.buf.concat(Array.from(rest)); return; }
  }
  let lastRef = null;
  while (rest.length > 64) {
    lastRef = rest.subarray(0, 64);
    dgXStripe(st, lastRef);
    rest = rest.subarray(64);
  }
  if (lastRef) st.prev = Uint8Array.from(lastRef);
  else if (last) st.prev = last;
  st.buf = st.buf.concat(Array.from(rest));
}
function dgXxh3Finish(st, total) {
  if (total <= 240n) return dgXxh3Short(Uint8Array.from(st.buf), st.seed);
  const acc = st.acc.slice();
  const tail = Uint8Array.from([...st.prev, ...st.buf]);
  dgXAccumulate(acc, tail.subarray(tail.length - 64), st.secret, 192 - 64 - 7);
  const lo = dgXMergeAcc(acc, st.secret, 11, dgMul64(total, DG_P64[0]));
  const hi = dgXMergeAcc(acc, st.secret, 192 - 64 - 11, ~dgMul64(total, DG_P64[1]) & DG_M64);
  return [lo, hi];
}

// ---- SipHash-2-4 -----------------------------------------------------------
function dgSiphash(key, data) {
  const k0 = dgLe64(key, 0), k1 = dgLe64(key, 8);
  const v = [k0 ^ 0x736f6d6570736575n, k1 ^ 0x646f72616e646f6dn, k0 ^ 0x6c7967656e657261n, k1 ^ 0x7465646279746573n];
  const round = () => {
    v[0] = dgAdd64(v[0], v[1]); v[1] = dgRotl64(v[1], 13) ^ v[0]; v[0] = dgRotl64(v[0], 32);
    v[2] = dgAdd64(v[2], v[3]); v[3] = dgRotl64(v[3], 16) ^ v[2];
    v[0] = dgAdd64(v[0], v[3]); v[3] = dgRotl64(v[3], 21) ^ v[0];
    v[2] = dgAdd64(v[2], v[1]); v[1] = dgRotl64(v[1], 17) ^ v[2]; v[2] = dgRotl64(v[2], 32);
  };
  const full = data.length - data.length % 8;
  const absorb = m => { v[3] ^= m; round(); round(); v[0] ^= m; };
  for (let at = 0; at < full; at += 8) absorb(dgLe64(data, at));
  const last = new Uint8Array(8);
  last.set(data.subarray(full));
  last[7] = data.length & 255;
  absorb(dgLe64(last, 0));
  v[2] ^= 0xffn;
  for (let k = 0; k < 4; k++) round();
  return v[0] ^ v[1] ^ v[2] ^ v[3];
}

// ---- unified streaming state -------------------------------------------------
class DigestHasher {
  constructor(alg, seed) {
    this.alg = alg; this.total = 0n; this.buf = [];
    if (alg <= 3) this.h = alg === 1 ? [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0, 0, 0, 0]
      : alg === 2 ? [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0, 0, 0, 0] : DG_SHA256_IV.slice();
    else if (alg === 4) this.h = DG_SHA512_IV.slice();
    else if (alg <= 6) { this.out = alg === 5 ? 32 : 64; this.rate = 200 - 2 * this.out; this.a = new Array(25).fill(0n); }
    else if (alg === 7) this.b3 = new DigestBlake3(DG_SHA256_IV.slice(), 0);
    else if (alg === 8) { this.seed = seed; this.v = dgXxh64Init(seed); }
    else Object.assign(this, { seed, secret: dgXxh3Secret(seed), acc: DG_XXH3_INIT.slice(), stripes: 0, prev: new Uint8Array(64) });
  }
  words() { return this.alg === 1 ? 4 : this.alg === 2 ? 5 : 8; }
  feed(data) {
    const alg = this.alg;
    if (alg <= 3) dgAbsorb(this, 64, data, block => (alg === 1 ? dgMd5 : alg === 2 ? dgSha1 : dgSha256)(this.h, block));
    else if (alg === 4) dgAbsorb(this, 128, data, block => dgSha512(this.h, block));
    else if (alg <= 6) dgAbsorb(this, this.rate, data, block => {
      for (let k = 0; k < this.rate / 8; k++) this.a[k] ^= dgLe64(block, 8 * k);
      dgKeccak(this.a);
    });
    else if (alg === 7) this.b3.feed(data);
    else if (alg === 8) dgAbsorb(this, 32, data, stripe => {
      for (let k = 0; k < 4; k++) this.v[k] = dgXRound(this.v[k], dgLe64(stripe, 8 * k));
    });
  }
  update(data) {
    const total = this.total + BigInt(data.length);
    if (total > DG_STREAM_LIMIT) digestFail("hash input exceeds 2^61 - 1 bytes");
    if (this.alg === 9) dgXxh3Feed(this, data, total);
    else this.feed(data);
    this.total = total;
  }
  finish() {
    const alg = this.alg, total = this.total, out = [];
    if (alg <= 3) {
      const pad = new Uint8Array(1 + (119 - Number(total % 64n)) % 64 + 8);
      pad[0] = 0x80;
      const bits = (total << 3n) & DG_M64;
      for (let k = 0; k < 8; k++) pad[pad.length - 8 + k] = Number((bits >> BigInt(alg === 1 ? 8 * k : 56 - 8 * k)) & 255n);
      this.feed(pad);
      for (const w of this.h.slice(0, this.words())) dgPut32(out, w, alg === 1);
    } else if (alg === 4) {
      const pad = new Uint8Array(1 + (239 - Number(total % 128n)) % 128 + 16);
      pad[0] = 0x80;
      const bits = total << 3n;
      for (let k = 0; k < 16; k++) pad[pad.length - 1 - k] = Number((bits >> BigInt(8 * k)) & 255n);
      this.feed(pad);
      for (const w of this.h) dgPut64(out, w, false);
    } else if (alg <= 6) {
      const pad = new Uint8Array(this.rate - this.buf.length);
      pad[0] = 0x06;
      pad[pad.length - 1] |= 0x80;
      this.feed(pad);
      for (const w of this.a) dgPut64(out, w, true);
      out.length = this.out;
    } else if (alg === 7) return this.b3.finish(32);
    else if (alg === 8) dgPut64(out, dgXxh64Finish(this, total), false);
    else {
      const [lo, hi] = dgXxh3Finish(this, total);
      dgPut64(out, hi, false);
      dgPut64(out, lo, false);
    }
    return out;
  }
  // Layout: magic, version, algorithm, total (u64 LE), engine fields.
  encode() {
    const out = [0x53, 1, this.alg];
    dgPut64(out, this.total, true);
    const putBuf = buf => { out.push(buf.length); out.push(...buf); };
    const alg = this.alg;
    if (alg <= 3) { for (const w of this.h.slice(0, this.words())) dgPut32(out, w, true); putBuf(this.buf); }
    else if (alg === 4) { for (const w of this.h) dgPut64(out, w, true); putBuf(this.buf); }
    else if (alg <= 6) { for (const w of this.a) dgPut64(out, w, true); putBuf(this.buf); }
    else if (alg === 7) {
      const b = this.b3;
      for (const w of b.cv) dgPut32(out, w, true);
      dgPut64(out, b.counter, true);
      out.push(b.compressed);
      putBuf(Array.from(b.block.subarray(0, b.blockLen)));
      out.push(b.stack.length);
      for (const cv of b.stack) for (const w of cv) dgPut32(out, w, true);
    } else if (alg === 8) {
      dgPut64(out, this.seed, true);
      for (const w of this.v) dgPut64(out, w, true);
      putBuf(this.buf);
    } else {
      dgPut64(out, this.seed, true);
      for (const w of this.acc) dgPut64(out, w, true);
      out.push(this.stripes);
      out.push(...this.prev);
      putBuf(this.buf);
    }
    return out;
  }
  static decode(state) {
    let at = 0;
    const take = n => {
      if (state.length - at < n) digestFail(DG_BAD_STATE);
      at += n;
      return state.subarray(at - n, at);
    };
    const u32 = () => dgLe32(take(4), 0), u64 = () => dgLe64(take(8), 0);
    const buf = limit => {
      const len = take(1)[0];
      if (len >= limit) digestFail(DG_BAD_STATE);
      return Array.from(take(len));
    };
    if (take(1)[0] !== 0x53 || take(1)[0] !== 1) digestFail(DG_BAD_STATE);
    const alg = take(1)[0];
    if (alg < 1 || alg > 9) digestFail(DG_BAD_STATE);
    const total = u64();
    if (total > DG_STREAM_LIMIT) digestFail(DG_BAD_STATE);
    let h = new DigestHasher(alg, 0n);
    if (alg <= 3) {
      for (let k = 0; k < h.words(); k++) h.h[k] = u32();
      h.buf = buf(64);
      if (BigInt(h.buf.length) !== total % 64n) digestFail(DG_BAD_STATE);
    } else if (alg === 4) {
      for (let k = 0; k < 8; k++) h.h[k] = u64();
      h.buf = buf(128);
      if (BigInt(h.buf.length) !== total % 128n) digestFail(DG_BAD_STATE);
    } else if (alg <= 6) {
      for (let k = 0; k < 25; k++) h.a[k] = u64();
      h.buf = buf(h.rate);
      if (BigInt(h.buf.length) !== total % BigInt(h.rate)) digestFail(DG_BAD_STATE);
    } else if (alg === 7) {
      const b = h.b3;
      for (let k = 0; k < 8; k++) b.cv[k] = u32();
      b.counter = u64();
      b.compressed = take(1)[0];
      const block = buf(65);
      if (b.compressed > 15 || block.length > 64 || b.counter >= 1n << 54n) digestFail(DG_BAD_STATE);
      b.block.set(block);
      b.blockLen = block.length;
      const depth = take(1)[0];
      let ones = 0;
      for (let c = b.counter; c > 0n; c >>= 1n) ones += Number(c & 1n);
      if (depth > 54 || depth !== ones) digestFail(DG_BAD_STATE);
      if (b.counter * 1024n + BigInt(b.chunkLen()) !== total || (b.counter > 0n && b.chunkLen() === 0)) digestFail(DG_BAD_STATE);
      for (let d = 0; d < depth; d++) b.stack.push(Array.from({ length: 8 }, u32));
    } else if (alg === 8) {
      h = new DigestHasher(8, u64());
      for (let k = 0; k < 4; k++) h.v[k] = u64();
      h.buf = buf(32);
      if (BigInt(h.buf.length) !== total % 32n) digestFail(DG_BAD_STATE);
    } else {
      h = new DigestHasher(9, u64());
      for (let k = 0; k < 8; k++) h.acc[k] = u64();
      h.stripes = take(1)[0];
      h.prev = Uint8Array.from(take(64));
      h.buf = buf(241);
      const valid = total <= 240n ? BigInt(h.buf.length) === total : h.buf.length >= 1 && h.buf.length <= 64;
      if (h.stripes >= 16 || !valid) digestFail(DG_BAD_STATE);
    }
    if (at !== state.length) digestFail(DG_BAD_STATE);
    h.total = total;
    return h;
  }
}
function dgDigest(alg, seed, data) {
  const h = new DigestHasher(alg, seed);
  h.update(data);
  return h.finish();
}
function dgHmac(alg, key, msg) {
  const block = alg <= 3 ? 64 : alg === 4 ? 128 : alg === 5 ? 136 : alg === 6 ? 72
    : digestFail("HMAC requires md5, sha1, sha256, sha512, sha3-256 or sha3-512");
  const k = new Uint8Array(block);
  k.set(key.length > block ? dgDigest(alg, 0n, key) : key);
  const inner = new DigestHasher(alg, 0n);
  inner.update(k.map(x => x ^ 0x36));
  inner.update(msg);
  const outer = new DigestHasher(alg, 0n);
  outer.update(k.map(x => x ^ 0x5c));
  outer.update(Uint8Array.from(inner.finish()));
  return outer.finish();
}
const DG_CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function dgFixed(value, n, what) {
  const data = dgBytes(value);
  if (data.length !== n) digestFail(`expected ${n} ${what} bytes`);
  return data;
}
const dgHex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
function dgUuidParse(text) {
  if (text.length !== 36) digestFail("expected UUID in 8-4-4-4-12 notation");
  if (text[8] !== "-" || text[13] !== "-" || text[18] !== "-" || text[23] !== "-")
    digestFail("invalid UUID");
  const hex = text.slice(0, 8) + text.slice(9, 13) + text.slice(14, 18) + text.slice(19, 23) + text.slice(24, 36);
  if (!/^[0-9a-fA-F]{32}$/.test(hex)) digestFail("invalid UUID");
  const out = new Uint8Array(16);
  for (let i = 0; i < 16; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}
function dgUuidFormat(b) {
  const h = dgHex(b);
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20, 32)}`;
}
function dgUuidStamp(raw, version) {
  const b = Uint8Array.from(raw);
  b[6] = (b[6] & 0x0f) | ((version & 0x0f) << 4);
  b[8] = (b[8] & 0x3f) | 0x80;
  return b;
}
const DG_ULID_ALPHA = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
function dgUlidEncode(val) {
  let v = val, out = "";
  for (let i = 0; i < 26; i++) {
    out = DG_ULID_ALPHA[Number(v & 31n)] + out;
    v >>= 5n;
  }
  return out;
}
function dgUlidDecode(s) {
  if (s.length !== 26 || !/^[\x00-\x7f]{26}$/.test(s))
    digestFail("expected a 26-character ULID");
  let v = 0n;
  for (let i = 0; i < 26; i++) {
    let c = s.charCodeAt(i);
    if (c >= 97 && c <= 122) c -= 32;
    const idx = DG_ULID_ALPHA.indexOf(String.fromCharCode(c));
    if (idx < 0) digestFail("ULID contains a character outside Crockford Base32");
    if (i === 0 && idx > 7) digestFail("ULID exceeds 128 bits");
    v = (v << 5n) | BigInt(idx);
  }
  return v;
}
function dgUlidMillis(ms) {
  if (ms < 0n || ms >= (1n << 48n)) digestFail("expected unsigned 48-bit Unix milliseconds");
  return ms << 80n;
}
function dgUlidRandom(arr) {
  const raw = dgFixed(arr, 10, "ULID random");
  let r = 0n;
  for (let i = 0; i < 10; i++) r = (r << 8n) | BigInt(raw[i]);
  return r;
}
function dgNanoidParams(alphabet, size) {
  const chars = Array.from(alphabet);
  if (chars.length < 2 || chars.length > 256)
    digestFail("expected a nanoid alphabet of 2..256 characters");
  if (new Set(chars).size !== chars.length)
    digestFail("nanoid alphabet characters must be unique");
  if (size < 1n || size > 1024n) digestFail("expected a nanoid length of 1..1024");
  const n = Number(size);
  let mask = 1;
  while (mask < chars.length) mask <<= 1;
  mask -= 1;
  const step = Math.ceil((1.6 * mask * n) / chars.length);
  return { chars, size: n, mask, step };
}
function digestRun(name, a, span) {
  const list = bytes => array(Array.from(bytes, BigInt), span);
  switch (name) {
    case "Hash.sha256": return dgHex(dgDigest(3, 0n, dgBytes(a[0])));
    case "Hash.sha512": return dgHex(dgDigest(4, 0n, dgBytes(a[0])));
    case "Hash.sha256_bytes": return list(dgDigest(3, 0n, dgBytes(a[0])));
    case "Hash.sha512_bytes": return list(dgDigest(4, 0n, dgBytes(a[0])));
    case "Hash.crc32": {
      let c = 0xffffffff;
      for (const b of dgBytes(a[0])) c = DG_CRC_TABLE[(c ^ b) & 255] ^ (c >>> 8);
      return BigInt((c ^ 0xffffffff) >>> 0);
    }
    case "Digest.hash": {
      const alg = dgAlgorithm(a[0]);
      return list(dgDigest(alg, dgSeed(alg, a[1]), dgBytes(a[2])));
    }
    case "Digest.init": {
      const alg = dgAlgorithm(a[0]);
      return list(new DigestHasher(alg, dgSeed(alg, a[1])).encode());
    }
    case "Digest.update": {
      const h = DigestHasher.decode(dgBytes(a[0]));
      h.update(dgBytes(a[1]));
      return list(h.encode());
    }
    case "Digest.finish": return list(DigestHasher.decode(dgBytes(a[0])).finish());
    case "Digest.algorithm": return DG_ALGS[DigestHasher.decode(dgBytes(a[0])).alg - 1];
    case "Digest.length": return DigestHasher.decode(dgBytes(a[0])).total;
    case "Digest.hmac": case "Digest.hmac_verify": {
      const alg = dgAlgorithm(a[0]);
      const key = dgBytes(a[1]);
      if (key.length === 0) digestFail("expected a non-empty HMAC key");
      const tag = dgHmac(alg, key, dgBytes(a[2]));
      if (name === "Digest.hmac") return list(tag);
      const expected = dgBytes(a[3]);
      if (expected.length !== tag.length) digestFail(`expected a ${tag.length}-byte HMAC tag`);
      return tag.reduce((acc, x, k) => acc | (x ^ expected[k]), 0) === 0;
    }
    case "Digest.siphash24": {
      const key = dgFixed(a[0], 16, "SipHash key");
      return BigInt.asIntN(64, dgSiphash(key, dgBytes(a[1])));
    }
    case "Digest.blake3_keyed": {
      const key = dgFixed(a[0], 32, "BLAKE3 key");
      const h = new DigestBlake3(dgB3Key(key), DG_B3.keyed);
      h.feed(dgBytes(a[1]));
      return list(h.finish(32));
    }
    case "Digest.blake3_derive_key": {
      const context = new DigestBlake3(DG_SHA256_IV.slice(), DG_B3.context);
      context.feed(new TextEncoder().encode(a[0]));
      const h = new DigestBlake3(dgB3Key(Uint8Array.from(context.finish(32))), DG_B3.material);
      h.feed(dgBytes(a[1]));
      return list(h.finish(32));
    }
    case "Digest.blake3_xof": {
      const length = a[1];
      if (length < 1n || length > 65536n) digestFail("expected a BLAKE3 output length of 1..65536");
      const h = new DigestBlake3(DG_SHA256_IV.slice(), 0);
      h.feed(dgBytes(a[0]));
      return list(h.finish(Number(length)));
    }
    case "Uuid.parse": return dgUuidFormat(dgUuidParse(a[0]));
    case "Uuid.bytes": return list(dgUuidParse(a[0]));
    case "Uuid.from_bytes": return dgUuidFormat(dgFixed(a[0], 16, "UUID"));
    case "Uuid.v7": {
      const ms = a[0];
      if (ms < 0n || ms >= (1n << 48n)) digestFail("expected unsigned 48-bit Unix milliseconds");
      const rnd = dgFixed(a[1], 10, "UUIDv7 random");
      const b = new Uint8Array(16);
      b[0] = Number((ms >> 40n) & 255n);
      b[1] = Number((ms >> 32n) & 255n);
      b[2] = Number((ms >> 24n) & 255n);
      b[3] = Number((ms >> 16n) & 255n);
      b[4] = Number((ms >> 8n) & 255n);
      b[5] = Number(ms & 255n);
      for (let i = 0; i < 10; i++) b[6 + i] = rnd[i];
      return dgUuidFormat(dgUuidStamp(b, 7));
    }
    case "Ident.uuid_stamp": {
      const raw = dgFixed(a[0], 16, "UUID");
      const ver = a[1];
      if (ver < 1n || ver > 8n) digestFail("expected a UUID version of 1..8");
      return list(dgUuidStamp(raw, Number(ver)));
    }
    case "Ident.uuid_name": {
      const ver = a[0];
      const alg = ver === 3n ? 1 : ver === 5n ? 2 : digestFail("expected name-based UUID version 3 or 5");
      const ns = dgFixed(a[1], 16, "UUID namespace");
      const msg = dgBytes(a[2]);
      const combined = new Uint8Array(16 + msg.length);
      combined.set(ns, 0);
      combined.set(msg, 16);
      const hash = dgDigest(alg, 0n, combined);
      return list(dgUuidStamp(Uint8Array.from(hash.slice(0, 16)), Number(ver)));
    }
    case "Ident.ulid_encode": {
      const raw = dgFixed(a[0], 16, "ULID");
      let v = 0n;
      for (let i = 0; i < 16; i++) v = (v << 8n) | BigInt(raw[i]);
      return dgUlidEncode(v);
    }
    case "Ident.ulid_decode": {
      let v = dgUlidDecode(a[0]);
      const out = new Uint8Array(16);
      for (let i = 15; i >= 0; i--) { out[i] = Number(v & 255n); v >>= 8n; }
      return list(out);
    }
    case "Ident.ulid_new": return dgUlidEncode(dgUlidMillis(a[0]) | dgUlidRandom(a[1]));
    case "Ident.ulid_next": {
      const prev = dgUlidDecode(a[0]);
      const now = dgUlidMillis(a[1]);
      const rnd = dgUlidRandom(a[2]);
      const mask = (1n << 80n) - 1n;
      let v;
      if (now > (prev & ~mask)) v = now | rnd;
      else if ((prev & mask) === mask) digestFail("ULID random component overflowed within one millisecond");
      else v = prev + 1n;
      return dgUlidEncode(v);
    }
    case "Ident.nanoid_step": return BigInt(dgNanoidParams(a[0], a[1]).step);
    case "Ident.nanoid": {
      const { chars, size, mask, step } = dgNanoidParams(a[0], a[1]);
      const rnd = dgBytes(a[2]);
      let id = "";
      for (let off = 0; off + step <= rnd.length; off += step) {
        for (let k = step - 1; k >= 0; k--) {
          const idx = rnd[off + k] & mask;
          if (idx < chars.length) {
            id += chars[idx];
            if (id.length === size) return variant("Some", [id], span);
          }
        }
      }
      return variant("None", [], span);
    }
  }
  throw new Error(`unknown digest primitive ${name}`);
}
function digestOp(name, args, span) {
  try {
    return variant("Ok", [digestRun(name, args, span)], span);
  } catch (e) {
    if (e instanceof DigestError) return variant("Err", [e.message], span);
    throw e;
  }
}
