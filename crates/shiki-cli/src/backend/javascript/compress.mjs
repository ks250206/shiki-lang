// Pure, zero-dependency RFC 1951 (Deflate/Inflate), RFC 1950 (Zlib), and
// RFC 1952 (Gzip, multi-member) compression matching standard/compress.rs (#432).
const COMP_BYTE_LIMIT = 16 << 20;
class CompressError extends Error {}
function compFail(msg) { throw new CompressError(msg); }

const COMP_CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    t[i] = c >>> 0;
  }
  return t;
})();

function compCrc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = COMP_CRC_TABLE[(c ^ buf[i]) & 255] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function compAdler32(buf) {
  let a = 1, b = 0;
  for (let i = 0; i < buf.length; i++) {
    a = (a + buf[i]) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}

const COMP_LEN_BASE = [
  3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,
  35,43,51,59,67,83,99,115,131,163,195,227,258,
];
const COMP_LEN_EXTRA = [
  0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,
  3,3,3,3,4,4,4,4,5,5,5,5,0,
];
const COMP_DIST_BASE = [
  1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,
  257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577,
];
const COMP_DIST_EXTRA = [
  0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,
  7,7,8,8,9,9,10,10,11,11,12,12,13,13,
];
const COMP_CL_ORDER = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15];

function compBuildTree(lengths, maxSym) {
  const counts = new Int32Array(16);
  let maxBits = 0;
  for (let i = 0; i < maxSym; i++) {
    const l = lengths[i];
    if (l > 0) { counts[l]++; if (l > maxBits) maxBits = l; }
  }
  if (maxBits === 0) return { table: new Int32Array(1), maxBits: 0 };
  const offsets = new Int32Array(16);
  let code = 0, left = 1;
  for (let bits = 1; bits <= maxBits; bits++) {
    left <<= 1;
    left -= counts[bits];
    if (left < 0) compFail("invalid compressed data");
    offsets[bits] = code;
    code = (code + counts[bits]) << 1;
  }
  const tableSize = 1 << maxBits;
  const table = new Int32Array(tableSize);
  table.fill(-1);
  for (let sym = 0; sym < maxSym; sym++) {
    const l = lengths[sym];
    if (l === 0) continue;
    let c = offsets[l]++;
    // Reverse l bits for LSB-first lookup.
    let rev = 0;
    for (let b = 0; b < l; b++) { rev = (rev << 1) | (c & 1); c >>>= 1; }
    const entry = (sym << 4) | l;
    const step = 1 << l;
    for (let idx = rev; idx < tableSize; idx += step) table[idx] = entry;
  }
  return { table, maxBits };
}

const COMP_FIXED_LIT = (() => {
  const lens = new Uint8Array(288);
  for (let i = 0; i <= 143; i++) lens[i] = 8;
  for (let i = 144; i <= 255; i++) lens[i] = 9;
  for (let i = 256; i <= 279; i++) lens[i] = 7;
  for (let i = 280; i <= 287; i++) lens[i] = 8;
  return compBuildTree(lens, 288);
})();

const COMP_FIXED_DIST = (() => {
  const lens = new Uint8Array(32);
  lens.fill(5);
  return compBuildTree(lens, 32);
})();

function compInflateRaw(src, startOffset, limit) {
  let pos = startOffset, bitBuf = 0, bitLen = 0;
  const needBits = n => {
    while (bitLen < n) {
      if (pos >= src.length) compFail("invalid compressed data");
      bitBuf |= src[pos++] << bitLen;
      bitLen += 8;
    }
  };
  const readBits = n => {
    if (n === 0) return 0;
    needBits(n);
    const v = bitBuf & ((1 << n) - 1);
    bitBuf >>>= n;
    bitLen -= n;
    return v;
  };
  const decodeSym = tree => {
    if (tree.maxBits === 0) compFail("invalid compressed data");
    while (bitLen < tree.maxBits && pos < src.length) {
      bitBuf |= src[pos++] << bitLen;
      bitLen += 8;
    }
    const mask = (1 << tree.maxBits) - 1;
    const entry = tree.table[bitBuf & mask];
    if (entry < 0) compFail("invalid compressed data");
    const len = entry & 15;
    if (len > bitLen) compFail("invalid compressed data");
    bitBuf >>>= len;
    bitLen -= len;
    return entry >>> 4;
  };

  const out = [];
  let bfinal = 0;
  while (!bfinal) {
    bfinal = readBits(1);
    const btype = readBits(2);
    if (btype === 0) {
      // Stored block: discard remaining bits in current byte.
      const drop = bitLen & 7;
      bitBuf >>>= drop;
      bitLen -= drop;
      const bytesLeft = bitLen >>> 3;
      pos -= bytesLeft;
      bitBuf = 0; bitLen = 0;
      if (pos + 4 > src.length) compFail("invalid compressed data");
      const len = src[pos] | (src[pos + 1] << 8);
      const nlen = src[pos + 2] | (src[pos + 3] << 8);
      pos += 4;
      if ((len ^ 0xffff) !== nlen || pos + len > src.length) compFail("invalid compressed data");
      if (out.length + len > limit) compFail("decompressed data exceeds limit");
      for (let i = 0; i < len; i++) out.push(src[pos++]);
    } else if (btype === 1 || btype === 2) {
      let litTree = COMP_FIXED_LIT, distTree = COMP_FIXED_DIST;
      if (btype === 2) {
        const hlit = readBits(5) + 257;
        const hdist = readBits(5) + 1;
        const hclen = readBits(4) + 4;
        if (hlit > 286 || hdist > 30) compFail("invalid compressed data");
        const clLens = new Uint8Array(19);
        for (let i = 0; i < hclen; i++) clLens[COMP_CL_ORDER[i]] = readBits(3);
        const clTree = compBuildTree(clLens, 19);
        const allLens = new Uint8Array(hlit + hdist);
        let idx = 0;
        while (idx < hlit + hdist) {
          const sym = decodeSym(clTree);
          if (sym < 16) {
            allLens[idx++] = sym;
          } else if (sym === 16) {
            if (idx === 0) compFail("invalid compressed data");
            const rep = readBits(2) + 3, prev = allLens[idx - 1];
            if (idx + rep > hlit + hdist) compFail("invalid compressed data");
            for (let k = 0; k < rep; k++) allLens[idx++] = prev;
          } else if (sym === 17) {
            const rep = readBits(3) + 3;
            if (idx + rep > hlit + hdist) compFail("invalid compressed data");
            idx += rep;
          } else if (sym === 18) {
            const rep = readBits(7) + 11;
            if (idx + rep > hlit + hdist) compFail("invalid compressed data");
            idx += rep;
          } else {
            compFail("invalid compressed data");
          }
        }
        if (allLens[256] === 0) compFail("invalid compressed data");
        litTree = compBuildTree(allLens.subarray(0, hlit), hlit);
        distTree = compBuildTree(allLens.subarray(hlit), hdist);
      }
      while (true) {
        const sym = decodeSym(litTree);
        if (sym < 256) {
          if (out.length >= limit) compFail("decompressed data exceeds limit");
          out.push(sym);
        } else if (sym === 256) {
          break;
        } else if (sym <= 285) {
          const li = sym - 257;
          const length = COMP_LEN_BASE[li] + readBits(COMP_LEN_EXTRA[li]);
          const di = decodeSym(distTree);
          if (di >= 30) compFail("invalid compressed data");
          const dist = COMP_DIST_BASE[di] + readBits(COMP_DIST_EXTRA[di]);
          if (dist > out.length) compFail("invalid compressed data");
          if (out.length + length > limit) compFail("decompressed data exceeds limit");
          for (let k = 0; k < length; k++) out.push(out[out.length - dist]);
        } else {
          compFail("invalid compressed data");
        }
      }
    } else {
      compFail("invalid compressed data");
    }
  }
  // Rewind whole unread bytes from bitBuf.
  const unreadBytes = bitLen >>> 3;
  return { data: Uint8Array.from(out), nextPos: pos - unreadBytes };
}

function compRevBits(val, bits) {
  let r = 0;
  for (let i = 0; i < bits; i++) { r = (r << 1) | (val & 1); val >>>= 1; }
  return r;
}

const COMP_FIX_CODE = new Uint16Array(288);
const COMP_FIX_BITS = new Uint8Array(288);
(() => {
  for (let i = 0; i <= 143; i++) { COMP_FIX_CODE[i] = compRevBits(0x30 + i, 8); COMP_FIX_BITS[i] = 8; }
  for (let i = 144; i <= 255; i++) { COMP_FIX_CODE[i] = compRevBits(0x190 + (i - 144), 9); COMP_FIX_BITS[i] = 9; }
  for (let i = 256; i <= 279; i++) { COMP_FIX_CODE[i] = compRevBits(i - 256, 7); COMP_FIX_BITS[i] = 7; }
  for (let i = 280; i <= 287; i++) { COMP_FIX_CODE[i] = compRevBits(0xc0 + (i - 280), 8); COMP_FIX_BITS[i] = 8; }
})();

function compDeflateRaw(src) {
  if (src.length === 0) return Uint8Array.from([3, 0]);
  const out = [];
  let bitBuf = 0, bitLen = 0;
  const writeBits = (val, n) => {
    bitBuf |= val << bitLen;
    bitLen += n;
    while (bitLen >= 8) { out.push(bitBuf & 255); bitBuf >>>= 8; bitLen -= 8; }
  };
  writeBits(1, 1); // BFINAL = 1
  writeBits(1, 2); // BTYPE = 01 (fixed Huffman)

  const HASH_SIZE = 1 << 15;
  const head = new Int32Array(HASH_SIZE).fill(-1);
  const prev = new Int32Array(32768).fill(-1);
  const hash3 = p => ((src[p] << 10) ^ (src[p + 1] << 5) ^ src[p + 2]) & (HASH_SIZE - 1);
  const n = src.length;
  let i = 0;
  while (i < n) {
    let bestLen = 0, bestDist = 0;
    if (i + 2 < n) {
      const h = hash3(i);
      let cand = head[h];
      prev[i & 32767] = cand;
      head[h] = i;
      let chain = 0;
      const maxLen = Math.min(258, n - i);
      while (cand >= 0 && i - cand <= 32768 && chain++ < 32) {
        if (src[cand + bestLen] === src[i + bestLen]) {
          let l = 0;
          while (l < maxLen && src[cand + l] === src[i + l]) l++;
          if (l >= 3 && l > bestLen) {
            bestLen = l; bestDist = i - cand;
            if (l === maxLen) break;
          }
        }
        const nextCand = prev[cand & 32767];
        if (nextCand >= cand) break;
        cand = nextCand;
      }
    }
    if (bestLen >= 3) {
      let li = 0;
      while (li < 28 && COMP_LEN_BASE[li + 1] <= bestLen) li++;
      const lsym = 257 + li;
      writeBits(COMP_FIX_CODE[lsym], COMP_FIX_BITS[lsym]);
      if (COMP_LEN_EXTRA[li] > 0) writeBits(bestLen - COMP_LEN_BASE[li], COMP_LEN_EXTRA[li]);
      let di = 0;
      while (di < 29 && COMP_DIST_BASE[di + 1] <= bestDist) di++;
      writeBits(compRevBits(di, 5), 5);
      if (COMP_DIST_EXTRA[di] > 0) writeBits(bestDist - COMP_DIST_BASE[di], COMP_DIST_EXTRA[di]);
      for (let k = 1; k < bestLen; k++) {
        if (i + k + 2 < n) {
          const hk = hash3(i + k);
          prev[(i + k) & 32767] = head[hk];
          head[hk] = i + k;
        }
      }
      i += bestLen;
    } else {
      const b = src[i++];
      writeBits(COMP_FIX_CODE[b], COMP_FIX_BITS[b]);
    }
  }
  writeBits(COMP_FIX_CODE[256], COMP_FIX_BITS[256]);
  if (bitLen > 0) out.push(bitBuf & 255);
  return Uint8Array.from(out);
}

function compReadBytes(arr) {
  if (arr.length > COMP_BYTE_LIMIT) compFail("byte limit exceeded");
  const out = new Uint8Array(arr.length);
  for (let i = 0; i < arr.length; i++) {
    const x = arr[i];
    if (x < 0n || x > 255n) compFail("byte outside 0..255");
    out[i] = Number(x);
  }
  return out;
}

function compCheckLimit(raw) {
  if (raw < 0n) compFail("invalid decompression limit");
  if (raw === 0n || raw > BigInt(COMP_BYTE_LIMIT)) compFail("decompression limit out of range");
  return Number(raw);
}

function compGzipDecompress(src, limit) {
  if (src.length === 0) compFail("invalid compressed data");
  let pos = 0;
  const chunks = [];
  let total = 0;
  while (pos < src.length) {
    const memberStart = pos;
    if (pos + 10 > src.length || src[pos] !== 0x1f || src[pos + 1] !== 0x8b || src[pos + 2] !== 8)
      compFail("invalid compressed data");
    const flg = src[pos + 3];
    if ((flg & 0xe0) !== 0) compFail("invalid compressed data");
    pos += 10;
    if (flg & 4) { // FEXTRA
      if (pos + 2 > src.length) compFail("invalid compressed data");
      const xlen = src[pos] | (src[pos + 1] << 8);
      pos += 2 + xlen;
      if (pos > src.length) compFail("invalid compressed data");
    }
    if (flg & 8) { // FNAME
      while (pos < src.length && src[pos] !== 0) pos++;
      if (pos >= src.length) compFail("invalid compressed data");
      pos++;
    }
    if (flg & 16) { // FCOMMENT
      while (pos < src.length && src[pos] !== 0) pos++;
      if (pos >= src.length) compFail("invalid compressed data");
      pos++;
    }
    if (flg & 2) { // FHCRC
      if (pos + 2 > src.length) compFail("invalid compressed data");
      const expectedHeaderCrc = src[pos] | (src[pos + 1] << 8);
      const actualHeaderCrc = compCrc32(src.subarray(memberStart, pos)) & 0xffff;
      if (actualHeaderCrc !== expectedHeaderCrc) compFail("invalid compressed data");
      pos += 2;
    }
    const { data, nextPos } = compInflateRaw(src, pos, limit - total);
    if (nextPos + 8 > src.length) compFail("invalid compressed data");
    const expectedCrc = (src[nextPos] | (src[nextPos + 1] << 8) | (src[nextPos + 2] << 16) | (src[nextPos + 3] << 24)) >>> 0;
    const expectedSize = (src[nextPos + 4] | (src[nextPos + 5] << 8) | (src[nextPos + 6] << 16) | (src[nextPos + 7] << 24)) >>> 0;
    if (compCrc32(data) !== expectedCrc || (data.length >>> 0) !== expectedSize)
      compFail("invalid compressed data");
    chunks.push(data);
    total += data.length;
    pos = nextPos + 8;
  }
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) { out.set(c, off); off += c.length; }
  return out;
}

function compressOp(name, args, span) {
  try {
    const input = compReadBytes(args[0]);
    let out;
    switch (name) {
      case "Compress.deflate_compress":
        out = compDeflateRaw(input);
        break;
      case "Compress.deflate_decompress": {
        const limit = compCheckLimit(args[1]);
        out = compInflateRaw(input, 0, limit).data;
        break;
      }
      case "Compress.zlib_compress": {
        const body = compDeflateRaw(input);
        const adler = compAdler32(input);
        out = new Uint8Array(2 + body.length + 4);
        out[0] = 0x78; out[1] = 0x9c;
        out.set(body, 2);
        const t = 2 + body.length;
        out[t] = (adler >>> 24) & 255; out[t + 1] = (adler >>> 16) & 255;
        out[t + 2] = (adler >>> 8) & 255; out[t + 3] = adler & 255;
        break;
      }
      case "Compress.zlib_decompress": {
        const limit = compCheckLimit(args[1]);
        if (input.length < 6) compFail("invalid compressed data");
        const cmf = input[0], flg = input[1];
        if (((cmf << 8) | flg) % 31 !== 0 || (cmf & 15) !== 8 || (cmf >>> 4) > 7 || (flg & 32) !== 0)
          compFail("invalid compressed data");
        const { data, nextPos } = compInflateRaw(input, 2, limit);
        if (nextPos + 4 > input.length) compFail("invalid compressed data");
        const expected = ((input[nextPos] << 24) | (input[nextPos + 1] << 16) | (input[nextPos + 2] << 8) | input[nextPos + 3]) >>> 0;
        if (compAdler32(data) !== expected) compFail("invalid compressed data");
        out = data;
        break;
      }
      case "Compress.gzip_compress": {
        const body = compDeflateRaw(input);
        const crc = compCrc32(input);
        const sz = input.length >>> 0;
        out = new Uint8Array(10 + body.length + 8);
        out[0] = 0x1f; out[1] = 0x8b; out[2] = 8; out[9] = 255;
        out.set(body, 10);
        const t = 10 + body.length;
        out[t] = crc & 255; out[t + 1] = (crc >>> 8) & 255;
        out[t + 2] = (crc >>> 16) & 255; out[t + 3] = (crc >>> 24) & 255;
        out[t + 4] = sz & 255; out[t + 5] = (sz >>> 8) & 255;
        out[t + 6] = (sz >>> 16) & 255; out[t + 7] = (sz >>> 24) & 255;
        break;
      }
      case "Compress.gzip_decompress": {
        const limit = compCheckLimit(args[1]);
        out = compGzipDecompress(input, limit);
        break;
      }
      default: throw new Error("unknown Compress primitive " + name);
    }
    if (out.length > COMP_BYTE_LIMIT) compFail("byte limit exceeded");
    return variant("Ok", [array(Array.from(out, BigInt), span)], span);
  } catch (e) {
    if (e instanceof CompressError) return variant("Err", [e.message], span);
    throw e;
  }
}
