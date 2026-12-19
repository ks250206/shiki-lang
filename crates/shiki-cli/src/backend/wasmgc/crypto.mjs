// Portable synchronous browser/edge cryptographic primitives for WasmGC (ADR 0290).
// Zero Node-only runtime APIs: uses only standard ES2020+ typed arrays and BigInt,
// running identically in browsers, Cloudflare Workers, Deno, Bun, and Node.js 24+,
// matching `standard/crypto.rs` (`aws-lc-rs`) and `standard/crypto_portable.rs` byte for byte.

const CR_LIMIT = 65536;
const CR_TAG_LEN = 16;
const CR_PBKDF2_ROUNDS = 600000;

class CryptoFail extends Error {}

function crTimingSafeEqual(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

// ---- SHA-256 (FIPS 180-4) --------------------------------------------------

const CR_SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);
const CR_SHA256_IV = new Uint32Array([
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
]);

function crSha256Compress(h, w) {
  for (let i = 16; i < 64; i++) {
    const a = w[i - 15], b = w[i - 2];
    const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3);
    const s1 = ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10);
    w[i] = (w[i - 16] + s0 + w[i - 7] + s1) | 0;
  }
  let a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
  for (let i = 0; i < 64; i++) {
    const s1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
    const ch = (e & f) ^ (~e & g);
    const t1 = (hh + s1 + ch + CR_SHA256_K[i] + w[i]) | 0;
    const s0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const t2 = (s0 + maj) | 0;
    hh = g; g = f; f = e; e = (d + t1) | 0; d = c; c = b; b = a; a = (t1 + t2) | 0;
  }
  h[0] = (h[0] + a) | 0; h[1] = (h[1] + b) | 0; h[2] = (h[2] + c) | 0; h[3] = (h[3] + d) | 0;
  h[4] = (h[4] + e) | 0; h[5] = (h[5] + f) | 0; h[6] = (h[6] + g) | 0; h[7] = (h[7] + hh) | 0;
}

function crSha256Blocks(h, data) {
  const w = new Uint32Array(64);
  for (let off = 0; off < data.length; off += 64) {
    for (let k = 0; k < 16; k++) {
      const p = off + k * 4;
      w[k] = (data[p] << 24) | (data[p + 1] << 16) | (data[p + 2] << 8) | data[p + 3];
    }
    crSha256Compress(h, w);
  }
}

function crSha256(parts) {
  let total = 0;
  for (const p of parts) total += p.length;
  const padLen = ((total + 9 + 63) & ~63);
  const buf = new Uint8Array(padLen);
  let off = 0;
  for (const p of parts) { buf.set(p, off); off += p.length; }
  buf[total] = 0x80;
  const bitsHi = Math.floor(total / 0x20000000);
  const bitsLo = (total << 3) >>> 0;
  const dv = new DataView(buf.buffer);
  dv.setUint32(padLen - 8, bitsHi);
  dv.setUint32(padLen - 4, bitsLo);
  const h = new Uint32Array(CR_SHA256_IV);
  crSha256Blocks(h, buf);
  const out = new Uint8Array(32);
  const odv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) odv.setUint32(i * 4, h[i]);
  buf.fill(0);
  return out;
}

// ---- SHA-512 (FIPS 180-4) --------------------------------------------------

const CR_M64 = (1n << 64n) - 1n;
const crRotr64 = (x, n) => ((x >> BigInt(n)) | (x << BigInt(64 - n))) & CR_M64;
const CR_SHA512_K = [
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
const CR_SHA512_IV = [
  "6a09e667f3bcc908", "bb67ae8584caa73b", "3c6ef372fe94f82b", "a54ff53a5f1d36f1",
  "510e527fade682d1", "9b05688c2b3e6c1f", "1f83d9abfb41bd6b", "5be0cd19137e2179",
].map(x => BigInt("0x" + x));

function crSha512(parts) {
  let total = 0;
  for (const p of parts) total += p.length;
  const padLen = ((total + 17 + 127) & ~127);
  const buf = new Uint8Array(padLen);
  let off = 0;
  for (const p of parts) { buf.set(p, off); off += p.length; }
  buf[total] = 0x80;
  const dv = new DataView(buf.buffer);
  dv.setBigUint64(padLen - 8, BigInt(total) << 3n);
  const h = CR_SHA512_IV.slice();
  const w = new Array(80);
  for (let b = 0; b < padLen; b += 128) {
    for (let k = 0; k < 16; k++) w[k] = dv.getBigUint64(b + k * 8);
    for (let i = 16; i < 80; i++) {
      const s0 = crRotr64(w[i - 15], 1) ^ crRotr64(w[i - 15], 8) ^ (w[i - 15] >> 7n);
      const s1 = crRotr64(w[i - 2], 19) ^ crRotr64(w[i - 2], 61) ^ (w[i - 2] >> 6n);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & CR_M64;
    }
    let [a, bb, c, d, e, f, g, hh] = h;
    for (let i = 0; i < 80; i++) {
      const s1 = crRotr64(e, 14) ^ crRotr64(e, 18) ^ crRotr64(e, 41);
      const ch = (e & f) ^ ((~e & CR_M64) & g);
      const t1 = (hh + s1 + ch + CR_SHA512_K[i] + w[i]) & CR_M64;
      const s0 = crRotr64(a, 28) ^ crRotr64(a, 34) ^ crRotr64(a, 39);
      const maj = (a & bb) ^ (a & c) ^ (bb & c);
      const t2 = (s0 + maj) & CR_M64;
      hh = g; g = f; f = e; e = (d + t1) & CR_M64; d = c; c = bb; bb = a; a = (t1 + t2) & CR_M64;
    }
    h[0] = (h[0] + a) & CR_M64; h[1] = (h[1] + bb) & CR_M64; h[2] = (h[2] + c) & CR_M64; h[3] = (h[3] + d) & CR_M64;
    h[4] = (h[4] + e) & CR_M64; h[5] = (h[5] + f) & CR_M64; h[6] = (h[6] + g) & CR_M64; h[7] = (h[7] + hh) & CR_M64;
  }
  const out = new Uint8Array(64);
  const odv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) odv.setBigUint64(i * 8, h[i]);
  buf.fill(0);
  return out;
}

// ---- HMAC & HKDF & PBKDF2 --------------------------------------------------

function crHmac(hashFn, blockSize, key, parts) {
  const k = new Uint8Array(blockSize);
  k.set(key.length > blockSize ? hashFn([key]) : key);
  const ipad = new Uint8Array(blockSize);
  const opad = new Uint8Array(blockSize);
  for (let i = 0; i < blockSize; i++) {
    ipad[i] = k[i] ^ 0x36;
    opad[i] = k[i] ^ 0x5c;
  }
  const inner = hashFn([ipad, ...parts]);
  const out = hashFn([opad, inner]);
  k.fill(0); ipad.fill(0); opad.fill(0); inner.fill(0);
  return out;
}

function crHkdfSha256(ikm, salt, info, length) {
  const prk = crHmac(crSha256, 64, salt.length ? salt : new Uint8Array(32), [ikm]);
  const out = new Uint8Array(length);
  let block = new Uint8Array(0);
  for (let off = 0, i = 1; off < length; i++) {
    block = crHmac(crSha256, 64, prk, [block, info, Uint8Array.of(i)]);
    out.set(block.subarray(0, Math.min(32, length - off)), off);
    off += 32;
  }
  prk.fill(0);
  block.fill(0);
  return out;
}

// Precomputed ipad/opad SHA-256 states for fast 600,000-round PBKDF2-HMAC-SHA256.
function crPbkdf2Sha256(password, salt, rounds) {
  const k = new Uint8Array(64);
  k.set(password.length > 64 ? crSha256([password]) : password);
  const ipadBlock = new Uint8Array(64), opadBlock = new Uint8Array(64);
  for (let i = 0; i < 64; i++) { ipadBlock[i] = k[i] ^ 0x36; opadBlock[i] = k[i] ^ 0x5c; }
  const ipadState = new Uint32Array(CR_SHA256_IV);
  const opadState = new Uint32Array(CR_SHA256_IV);
  crSha256Blocks(ipadState, ipadBlock);
  crSha256Blocks(opadState, opadBlock);
  k.fill(0); ipadBlock.fill(0); opadBlock.fill(0);

  // U1 = HMAC(password, salt || INT(1))
  const first = crHmac(crSha256, 64, password, [salt, Uint8Array.of(0, 0, 0, 1)]);
  const u = new Uint32Array(8), acc = new Uint32Array(8);
  const fdv = new DataView(first.buffer);
  for (let i = 0; i < 8; i++) { u[i] = fdv.getUint32(i * 4); acc[i] = u[i]; }
  first.fill(0);

  const w = new Uint32Array(64);
  w[8] = 0x80000000;
  w[15] = 768; // (64 + 32) * 8 bits
  for (let r = 1; r < rounds; r++) {
    for (let i = 0; i < 8; i++) w[i] = u[i];
    u.set(ipadState);
    crSha256Compress(u, w);
    for (let i = 0; i < 8; i++) w[i] = u[i];
    u.set(opadState);
    crSha256Compress(u, w);
    for (let i = 0; i < 8; i++) acc[i] ^= u[i];
  }
  const out = new Uint8Array(32);
  const odv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) odv.setUint32(i * 4, acc[i]);
  ipadState.fill(0); opadState.fill(0); u.fill(0); acc.fill(0); w.fill(0);
  return out;
}

// ---- AES-256-GCM (FIPS 197 + NIST SP 800-38D) ------------------------------

const CR_SBOX = new Uint8Array([
  0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
  0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
  0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
  0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
  0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
  0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
  0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
  0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
  0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
  0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
  0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
  0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
  0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
  0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
  0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
  0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
]);
const CR_RCON = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40];

function crAes256Expand(key) {
  const rk = new Uint8Array(240);
  rk.set(key);
  let r = 0;
  for (let i = 32; i < 240; i += 4) {
    let t0 = rk[i - 4], t1 = rk[i - 3], t2 = rk[i - 2], t3 = rk[i - 1];
    if ((i & 31) === 0) {
      const tmp = t0;
      t0 = CR_SBOX[t1] ^ CR_RCON[r++];
      t1 = CR_SBOX[t2];
      t2 = CR_SBOX[t3];
      t3 = CR_SBOX[tmp];
    } else if ((i & 31) === 16) {
      t0 = CR_SBOX[t0]; t1 = CR_SBOX[t1]; t2 = CR_SBOX[t2]; t3 = CR_SBOX[t3];
    }
    rk[i] = rk[i - 32] ^ t0;
    rk[i + 1] = rk[i - 31] ^ t1;
    rk[i + 2] = rk[i - 30] ^ t2;
    rk[i + 3] = rk[i - 29] ^ t3;
  }
  return rk;
}

const crXtime = a => ((a << 1) ^ ((a & 0x80) ? 0x1b : 0)) & 0xff;

function crAes256Block(rk, input, out) {
  const s = new Uint8Array(16);
  for (let i = 0; i < 16; i++) s[i] = input[i] ^ rk[i];
  for (let round = 1; round <= 14; round++) {
    // SubBytes + ShiftRows
    const t0 = CR_SBOX[s[0]], t1 = CR_SBOX[s[5]], t2 = CR_SBOX[s[10]], t3 = CR_SBOX[s[15]];
    const t4 = CR_SBOX[s[4]], t5 = CR_SBOX[s[9]], t6 = CR_SBOX[s[14]], t7 = CR_SBOX[s[3]];
    const t8 = CR_SBOX[s[8]], t9 = CR_SBOX[s[13]], t10 = CR_SBOX[s[2]], t11 = CR_SBOX[s[7]];
    const t12 = CR_SBOX[s[12]], t13 = CR_SBOX[s[1]], t14 = CR_SBOX[s[6]], t15 = CR_SBOX[s[11]];
    const o = round * 16;
    if (round < 14) {
      const cols = [[t0, t1, t2, t3], [t4, t5, t6, t7], [t8, t9, t10, t11], [t12, t13, t14, t15]];
      for (let c = 0; c < 4; c++) {
        const [a0, a1, a2, a3] = cols[c];
        const xr = a0 ^ a1 ^ a2 ^ a3;
        s[c * 4] = a0 ^ xr ^ crXtime(a0 ^ a1) ^ rk[o + c * 4];
        s[c * 4 + 1] = a1 ^ xr ^ crXtime(a1 ^ a2) ^ rk[o + c * 4 + 1];
        s[c * 4 + 2] = a2 ^ xr ^ crXtime(a2 ^ a3) ^ rk[o + c * 4 + 2];
        s[c * 4 + 3] = a3 ^ xr ^ crXtime(a3 ^ a0) ^ rk[o + c * 4 + 3];
      }
    } else {
      const vals = [t0, t1, t2, t3, t4, t5, t6, t7, t8, t9, t10, t11, t12, t13, t14, t15];
      for (let i = 0; i < 16; i++) out[i] = vals[i] ^ rk[o + i];
    }
  }
}

// GHASH multiplication in GF(2^128) with polynomial x^128 + x^7 + x^2 + x + 1.
function crGhashMul(x, h) {
  let vHi = h[0], vLo = h[1];
  let zHi = 0n, zLo = 0n;
  for (let word = 0; word < 2; word++) {
    const bits = x[word];
    for (let bit = 63; bit >= 0; bit--) {
      if ((bits >> BigInt(bit)) & 1n) {
        zHi ^= vHi;
        zLo ^= vLo;
      }
      const lsb = vLo & 1n;
      vLo = ((vLo >> 1n) | ((vHi & 1n) << 63n)) & CR_M64;
      vHi >>= 1n;
      if (lsb) vHi ^= 0xe100000000000000n;
    }
  }
  x[0] = zHi;
  x[1] = zLo;
}

function crGhash(hBytes, aad, ct) {
  const hdv = new DataView(hBytes.buffer, hBytes.byteOffset, 16);
  const h = [hdv.getBigUint64(0), hdv.getBigUint64(8)];
  const y = [0n, 0n];
  const block = new Uint8Array(16);
  const bdv = new DataView(block.buffer);
  const feed = data => {
    for (let off = 0; off < data.length; off += 16) {
      block.fill(0);
      block.set(data.subarray(off, Math.min(off + 16, data.length)));
      y[0] ^= bdv.getBigUint64(0);
      y[1] ^= bdv.getBigUint64(8);
      crGhashMul(y, h);
    }
  };
  feed(aad);
  feed(ct);
  y[0] ^= BigInt(aad.length) << 3n;
  y[1] ^= BigInt(ct.length) << 3n;
  crGhashMul(y, h);
  const out = new Uint8Array(16);
  const odv = new DataView(out.buffer);
  odv.setBigUint64(0, y[0]);
  odv.setBigUint64(8, y[1]);
  return out;
}

function crAes256Gcm(seal, key, nonce, aad, data) {
  const rk = crAes256Expand(key);
  const h = new Uint8Array(16);
  const j0 = new Uint8Array(16);
  const ctr = new Uint8Array(16);
  const ks = new Uint8Array(16);
  try {
    crAes256Block(rk, new Uint8Array(16), h);
    j0.set(nonce, 0);
    j0[15] = 1;
    const tagMask = new Uint8Array(16);
    crAes256Block(rk, j0, tagMask);

    const incCtr = () => {
      for (let i = 15; i >= 12; i--) {
        ctr[i] = (ctr[i] + 1) & 0xff;
        if (ctr[i] !== 0) break;
      }
    };
    const gctr = input => {
      ctr.set(j0);
      const out = new Uint8Array(input.length);
      for (let off = 0; off < input.length; off += 16) {
        incCtr();
        crAes256Block(rk, ctr, ks);
        const take = Math.min(16, input.length - off);
        for (let i = 0; i < take; i++) out[off + i] = input[off + i] ^ ks[i];
      }
      return out;
    };

    if (seal) {
      const ct = gctr(data);
      const s = crGhash(h, aad, ct);
      const out = new Uint8Array(ct.length + CR_TAG_LEN);
      out.set(ct, 0);
      for (let i = 0; i < CR_TAG_LEN; i++) out[ct.length + i] = s[i] ^ tagMask[i];
      return out;
    }
    const ct = data.subarray(0, data.length - CR_TAG_LEN);
    const givenTag = data.subarray(data.length - CR_TAG_LEN);
    const s = crGhash(h, aad, ct);
    const expectedTag = new Uint8Array(CR_TAG_LEN);
    for (let i = 0; i < CR_TAG_LEN; i++) expectedTag[i] = s[i] ^ tagMask[i];
    if (!crTimingSafeEqual(expectedTag, givenTag)) {
      throw new CryptoFail("AES-GCM authentication failed");
    }
    return gctr(ct);
  } finally {
    rk.fill(0); h.fill(0); j0.fill(0); ctr.fill(0); ks.fill(0);
  }
}

// ---- Ed25519 (RFC 8032, cofactorless verification matching aws-lc/dalek) ---

const ED_P = (1n << 255n) - 19n;
const ED_L = (1n << 252n) + 27742317777372353535851937790883648493n;
const edMod = a => ((a % ED_P) + ED_P) % ED_P;
function edPow(b, e) {
  let r = 1n;
  b = edMod(b);
  for (; e > 0n; e >>= 1n, b = (b * b) % ED_P) if (e & 1n) r = (r * b) % ED_P;
  return r;
}
const edInv = a => edPow(a, ED_P - 2n);
const ED_D = edMod(-121665n * edInv(121666n));
const ED_I = edPow(2n, (ED_P - 1n) / 4n);
function edRecoverX(y, sign) {
  if (y >= ED_P) return null;
  const x2 = edMod((y * y - 1n) * edInv(ED_D * y * y + 1n));
  if (x2 === 0n) return sign ? null : 0n;
  let x = edPow(x2, (ED_P + 3n) / 8n);
  if (edMod(x * x - x2) !== 0n) x = (x * ED_I) % ED_P;
  if (edMod(x * x - x2) !== 0n) return null;
  if (Number(x & 1n) !== sign) x = ED_P - x;
  return x;
}
function edAdd([x1, y1, z1, t1], [x2, y2, z2, t2]) {
  const a = edMod((y1 - x1) * (y2 - x2));
  const b = edMod((y1 + x1) * (y2 + x2));
  const c = edMod((2n * t1 * t2) % ED_P * ED_D);
  const d = edMod(2n * z1 * z2);
  const e = b - a, f = d - c, g = d + c, h = b + a;
  return [edMod(e * f), edMod(g * h), edMod(f * g), edMod(e * h)];
}
function edMul(k, point) {
  let r = [0n, 1n, 1n, 0n];
  for (let q = point; k > 0n; k >>= 1n, q = edAdd(q, q)) if (k & 1n) r = edAdd(r, q);
  return r;
}
function edLittle(bytes) {
  let n = 0n;
  for (let i = bytes.length - 1; i >= 0; i--) n = (n << 8n) | BigInt(bytes[i]);
  return n;
}
function edToLittle(n, len) {
  const out = new Uint8Array(len);
  for (let i = 0; i < len; i++, n >>= 8n) out[i] = Number(n & 0xffn);
  return out;
}
function edCompress([x, y, z]) {
  const zi = edInv(z);
  const n = edMod(y * zi) | ((edMod(x * zi) & 1n) << 255n);
  return edToLittle(n, 32);
}
let edBasePoint = null;
function edBase() {
  if (!edBasePoint) {
    const y = (4n * edInv(5n)) % ED_P;
    const x = edRecoverX(y, 0);
    edBasePoint = [x, y, 1n, (x * y) % ED_P];
  }
  return edBasePoint;
}
function edCanonical(bytes) {
  const negative = (bytes[31] & 0x80) !== 0;
  const top = bytes[31] & 0x7f;
  const middle = bytes.subarray(1, 31);
  const full = top === 0x7f && middle.every(b => b === 0xff);
  if (full && bytes[0] >= 0xed) return false;
  const one = bytes[0] === 1 && top === 0 && middle.every(b => b === 0);
  const minusOne = full && bytes[0] === 0xec;
  return !(negative && (one || minusOne));
}
function edSecretScalar(seed) {
  const h = crSha512([seed]);
  h[0] &= 248;
  h[31] &= 127;
  h[31] |= 64;
  return [edLittle(h.subarray(0, 32)), h.subarray(32, 64), h];
}
function crEd25519Public(seed) {
  const [a, , h] = edSecretScalar(seed);
  try { return edCompress(edMul(a, edBase())); }
  finally { h.fill(0); }
}
function crEd25519Sign(seed, msg) {
  const [a, prefix, h] = edSecretScalar(seed);
  try {
    const pub = edCompress(edMul(a, edBase()));
    const rDigest = crSha512([prefix, msg]);
    const r = edLittle(rDigest) % ED_L;
    rDigest.fill(0);
    const R = edCompress(edMul(r, edBase()));
    const k = edLittle(crSha512([R, pub, msg])) % ED_L;
    const S = (r + k * a) % ED_L;
    const sig = new Uint8Array(64);
    sig.set(R, 0);
    sig.set(edToLittle(S, 32), 32);
    return sig;
  } finally {
    h.fill(0);
  }
}
function crEd25519Verify(pub, msg, sig) {
  if (!edCanonical(pub)) return false;
  const s = edLittle(sig.subarray(32));
  if (s >= ED_L) return false;
  const encoded = edLittle(pub);
  const y = encoded & ((1n << 255n) - 1n);
  const x = edRecoverX(y, Number(encoded >> 255n));
  if (x === null) return false;
  const negated = [edMod(-x), y, 1n, edMod(-x * y)];
  const k = edLittle(crSha512([sig.subarray(0, 32), pub, msg])) % ED_L;
  const r = edCompress(edAdd(edMul(s, edBase()), edMul(k, negated)));
  return crTimingSafeEqual(r, sig.subarray(0, 32));
}

// ---- Host boundary adapter -------------------------------------------------

function crCheckBytes(raw, min, max) {
  if (raw.length < min || raw.length > max) {
    throw new CryptoFail("invalid cryptographic input length");
  }
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) {
    const v = raw[i];
    if (v < 0n || v > 255n) throw new CryptoFail("byte outside 0..255");
    out[i] = Number(v);
  }
  return out;
}

export function createCryptoHost(bridge) {
  let pendingArgs = [];
  let currentArg = null;
  let outBytes = new Uint8Array(0);
  let errorText = "";

  function compute(op, args, n) {
    switch (op) {
      case 0: // hmac_sha256
      case 1: // hmac_sha256_verify
      case 2: // hmac_sha512
      case 3: { // hmac_sha512_verify
        const wide = op >= 2;
        const key = crCheckBytes(args[0], 1, CR_LIMIT);
        const msg = crCheckBytes(args[1], 0, CR_LIMIT);
        const fn = wide ? crSha512 : crSha256;
        const bs = wide ? 128 : 64;
        try {
          if (op === 0 || op === 2) return crHmac(fn, bs, key, [msg]);
          const tag = crCheckBytes(args[2], wide ? 64 : 32, wide ? 64 : 32);
          const mac = crHmac(fn, bs, key, [msg]);
          const ok = crTimingSafeEqual(mac, tag);
          mac.fill(0);
          return ok;
        } finally {
          key.fill(0);
        }
      }
      case 4: { // hkdf_sha256
        const ikm = crCheckBytes(args[0], 1, CR_LIMIT);
        const salt = crCheckBytes(args[1], 0, CR_LIMIT);
        const info = crCheckBytes(args[2], 0, CR_LIMIT);
        try {
          if (n < 1n || n > 8160n) throw new CryptoFail("expected HKDF output length in 1..8160");
          return crHkdfSha256(ikm, salt, info, Number(n));
        } finally {
          ikm.fill(0);
        }
      }
      case 5: // aes256gcm_seal
      case 6: { // aes256gcm_open
        const seal = op === 5;
        const key = crCheckBytes(args[0], 32, 32);
        const nonce = crCheckBytes(args[1], 12, 12);
        const aad = crCheckBytes(args[2], 0, CR_LIMIT);
        const data = seal
          ? crCheckBytes(args[3], 0, CR_LIMIT - CR_TAG_LEN)
          : crCheckBytes(args[3], CR_TAG_LEN, CR_LIMIT);
        try {
          return crAes256Gcm(seal, key, nonce, aad, data);
        } finally {
          key.fill(0);
        }
      }
      case 7: // ed25519_public
      case 8: { // ed25519_sign
        const seed = crCheckBytes(args[0], 32, 32);
        try {
          if (op === 7) return crEd25519Public(seed);
          const msg = crCheckBytes(args[1], 0, CR_LIMIT);
          return crEd25519Sign(seed, msg);
        } finally {
          seed.fill(0);
        }
      }
      case 9: { // ed25519_verify
        const pub = crCheckBytes(args[0], 32, 32);
        const msg = crCheckBytes(args[1], 0, CR_LIMIT);
        const sig = crCheckBytes(args[2], 64, 64);
        return crEd25519Verify(pub, msg, sig);
      }
      case 10: // password_hash
      case 11: { // password_verify
        const password = crCheckBytes(args[0], 1, 1024);
        const salt = crCheckBytes(args[1], 16, 16);
        const digest = op === 11 ? crCheckBytes(args[2], 32, 32) : null;
        try {
          const derived = crPbkdf2Sha256(password, salt, CR_PBKDF2_ROUNDS);
          if (!digest) return derived;
          const ok = crTimingSafeEqual(derived, digest);
          derived.fill(0);
          return ok;
        } finally {
          password.fill(0);
        }
      }
      default:
        throw new Error("unknown crypto op " + op);
    }
  }

  return {
    arg(op, val) {
      if (op === -1) {
        currentArg = [];
        pendingArgs.push(currentArg);
      } else {
        currentArg.push(val);
      }
    },
    exec(op, n) {
      const args = pendingArgs;
      pendingArgs = [];
      currentArg = null;
      outBytes.fill(0);
      outBytes = new Uint8Array(0);
      errorText = "";
      try {
        const res = compute(op, args, n);
        if (typeof res === "boolean") return res ? 2 : 1;
        outBytes = res;
        return 1;
      } catch (e) {
        if (e instanceof CryptoFail) {
          errorText = e.message;
          return 0;
        }
        throw e;
      }
    },
    take_byte(i) {
      if (i < 0) return outBytes.length;
      const b = outBytes[i];
      if (i + 1 === outBytes.length) outBytes.fill(0);
      return b;
    },
    error() {
      if (bridge.useJsStrings) return errorText;
      bridge.stage(errorText);
    },
  };
}
