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

/** A decoding table, or undefined for lengths that zlib does not take. */
function compBuildTree(lengths, complete = false) {
  const counts = new Int32Array(16), maxSym = lengths.length;
  let maxBits = 0;
  for (const l of lengths) if (l > 0) { counts[l]++; if (l > maxBits) maxBits = l; }
  const offsets = new Int32Array(16);
  let code = 0, left = 1;
  for (let bits = 1; bits <= maxBits; bits++) {
    left = 2 * left - counts[bits];
    if (left < 0) return undefined;
    offsets[bits] = code;
    code = (code + counts[bits]) << 1;
  }
  if (left > 0 && (complete || maxBits > 1)) return undefined;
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
  return compBuildTree(lens);
})();

const COMP_FIXED_DIST = (() => {
  const lens = new Uint8Array(32);
  lens.fill(5);
  return compBuildTree(lens);
})();

/**
 * The DEFLATE stream at `pos`, as flate2 with miniz_oxide 0.9.1 reads it. That
 * reader takes a distance before the start as zero bytes, and it hands output
 * over at every 32 KiB of output or input: only bytes already handed over
 * count against `limit` when the stream is damaged. `zlib` also reads and
 * checks the Adler-32 trailer.
 */
function compInflateRaw(src, pos, limit, zlib = false) {
  let bitBuf = 0, bitLen = 0, size = 0, handed = 0;
  let out = new Uint8Array(Math.min(limit, Math.max(1024, src.length * 4)));
  const over = () => compFail("decompressed data exceeds limit");
  const bad = () => Math.max(handed, (size - 1) & ~32767) > limit ? over() : compFail("invalid compressed data");
  const room = more => {
    if (((size + more - 1) & ~32767) > limit) over();
    if (size + more <= out.length) return;
    const wider = new Uint8Array(Math.max(size + more, Math.min(limit, out.length * 2)));
    wider.set(out.subarray(0, size));
    out = wider;
  };
  const next = () => {
    if (pos >= src.length || (pos & 32767) === 0) handed = size;
    if (pos >= src.length) bad();
    return src[pos++];
  };
  const readBits = n => {
    while (bitLen < n) { bitBuf |= next() << bitLen; bitLen += 8; }
    const v = bitBuf & ((1 << n) - 1);
    bitBuf >>>= n;
    bitLen -= n;
    return v;
  };
  const decodeSym = tree => {
    while (bitLen < tree.maxBits && pos < src.length) { bitBuf |= next() << bitLen; bitLen += 8; }
    const entry = tree.table[bitBuf & ((1 << tree.maxBits) - 1)];
    if (entry >= 0 && (entry & 15) > bitLen) next();
    if (entry < 0) bad();
    bitBuf >>>= entry & 15;
    bitLen -= entry & 15;
    return entry >>> 4;
  };
  const tree = (lengths, code) => compBuildTree(lengths, code) ?? bad();

  for (let last = 0; !last;) {
    last = readBits(1);
    const kind = readBits(2);
    if (kind === 3) bad();
    if (kind === 0) {
      readBits(bitLen & 7);
      const len = readBits(16);
      if ((readBits(16) ^ 0xffff) !== len) bad();
      room(len);
      for (let i = 0; i < len; i++) out[size++] = bitLen ? readBits(8) : next();
      continue;
    }
    let lit = COMP_FIXED_LIT, dist = COMP_FIXED_DIST;
    if (kind === 2) {
      const lits = readBits(5) + 257, dists = readBits(5) + 1, codes = readBits(4) + 4;
      if (lits > 286 || dists > 30) bad();
      const lengths = new Uint8Array(19), all = new Uint8Array(lits + dists);
      for (let i = 0; i < codes; i++) lengths[COMP_CL_ORDER[i]] = readBits(3);
      const packed = tree(lengths, true);
      for (let i = 0; i < all.length;) {
        const sym = decodeSym(packed);
        if (sym < 16) { all[i++] = sym; continue; }
        if (sym === 16 && i === 0) bad();
        const value = sym === 16 ? all[i - 1] : 0, end = i + (sym === 18 ? 11 + readBits(7) : 3 + readBits(sym - 14));
        if (end > all.length) bad();
        all.fill(value, i, end);
        i = end;
      }
      lit = tree(all.subarray(0, lits), false);
      dist = tree(all.subarray(lits), false);
    }
    for (;;) {
      const sym = decodeSym(lit);
      if (sym < 256) { room(1); out[size++] = sym; continue; }
      if (sym === 256) break;
      if (sym > 285) bad();
      const length = COMP_LEN_BASE[sym - 257] + readBits(COMP_LEN_EXTRA[sym - 257]), code = decodeSym(dist);
      if (code > 29) bad();
      const back = COMP_DIST_BASE[code] + readBits(COMP_DIST_EXTRA[code]);
      room(length);
      for (let k = 0; k < length; k++, size++) out[size] = back > size ? 0 : out[size - back];
    }
  }
  pos -= bitLen >>> 3;
  if (zlib) {
    let sum = 0;
    for (let i = 0; i < 4; i++) sum = (sum << 8 | next()) >>> 0;
    if (sum !== compAdler32(out.subarray(0, size))) bad();
  }
  if (size > limit) over();
  return { data: out.slice(0, size), nextPos: pos };
}

function compRevBits(val, bits) {
  let r = 0;
  for (let i = 0; i < bits; i++) { r = (r << 1) | (val & 1); val >>>= 1; }
  return r;
}

// DEFLATE at level 6, byte for byte what flate2 with miniz_oxide 0.9.1 writes,
// so std.compress gives the same bytes on every target.
const COMP_PROBES = [44, 12];

/** Code lengths and reversed codes for counts, limited to `limit` bits. */
function compHuffman(counts, limit) {
  const used = [], sizes = new Uint8Array(counts.length);
  for (let i = 0; i < counts.length; i++) if (counts[i]) used.push([counts[i], i]);
  used.sort((x, y) => x[0] - y[0] || x[1] - y[1]);
  const n = used.length, key = used.map(x => x[0]);
  if (n === 1) key[0] = 1;
  if (n > 1) {
    // Moffat and Katajainen: in-place minimum redundancy code.
    key[0] += key[1];
    let root = 0, leaf = 2;
    for (let next = 1; next < n - 1; next++) {
      const take = first => {
        const value = leaf >= n || (first || root < next) && key[root] < key[leaf] ? key[root] : -1;
        if (value < 0) return key[leaf++];
        key[root++] = next;
        return value;
      };
      const a = take(true);
      key[next] = a;
      key[next] = (a + take(false)) & 0xffff;
    }
    key[n - 2] = 0;
    for (let next = n - 3; next >= 0; next--) key[next] = key[key[next]] + 1;
    let avail = 1, inner = 0, depth = 0, next = n - 1;
    root = n - 2;
    while (avail > 0) {
      while (root >= 0 && key[root] === depth) { inner++; root--; }
      while (avail > inner) { key[next--] = depth; avail--; }
      avail = 2 * inner; depth++; inner = 0;
    }
  }
  const lengths = new Int32Array(64);
  for (const k of key) lengths[k]++;
  if (n > 1) {
    for (let i = limit + 1; i < 64; i++) { lengths[limit] += lengths[i]; lengths[i] = 0; }
    let total = 0;
    for (let i = 1; i <= limit; i++) total += lengths[i] << (limit - i);
    for (; total > 1 << limit; total--) {
      lengths[limit]--;
      for (let i = limit - 1; i > 0; i--) if (lengths[i]) { lengths[i]--; lengths[i + 1] += 2; break; }
    }
  }
  let last = n;
  for (let i = 1; i <= limit; i++) for (let k = lengths[i]; k > 0; k--) sizes[used[--last][1]] = i;
  return { sizes, codes: compCodes(sizes) };
}

function compCodes(sizes) {
  const lengths = new Int32Array(17), next = new Int32Array(17), codes = new Uint16Array(sizes.length);
  for (const s of sizes) lengths[s]++;
  lengths[0] = 0;
  for (let i = 2; i < 17; i++) next[i] = (next[i - 1] + lengths[i - 1]) << 1;
  for (let i = 0; i < sizes.length; i++) if (sizes[i]) codes[i] = compRevBits(next[sizes[i]]++, sizes[i]);
  return codes;
}

/** The code lengths of a dynamic block, run-length packed; returns [symbols, counts]. */
function compPackSizes(sizes) {
  const packed = [], counts = new Int32Array(19);
  let zeros = 0, repeat = 0, prev = 255;
  const put = (symbol, extra) => { counts[symbol]++; packed.push(symbol); if (extra !== undefined) packed.push(extra); };
  const flushRepeat = () => {
    if (repeat >= 3) put(16, repeat - 3); else while (repeat > 0) { put(prev); repeat--; }
    repeat = 0;
  };
  const flushZeros = () => {
    if (zeros > 10) put(18, zeros - 11); else if (zeros >= 3) put(17, zeros - 3); else while (zeros > 0) { put(0); zeros--; }
    zeros = 0;
  };
  for (const size of sizes) {
    if (size === 0) {
      flushRepeat();
      if (++zeros === 138) flushZeros();
    } else {
      flushZeros();
      if (size !== prev) { flushRepeat(); put(size); } else if (++repeat === 6) flushRepeat();
    }
    prev = size;
  }
  if (repeat) flushRepeat(); else flushZeros();
  return [packed, counts];
}

class CompBits {
  constructor(size) { this.bytes = new Uint8Array(size); this.length = 0; this.buffer = 0; this.count = 0; }
  put(value, bits) {
    this.buffer |= value << this.count;
    this.count += bits;
    while (this.count >= 8) { this.byte(this.buffer & 255); this.buffer >>>= 8; this.count -= 8; }
  }
  byte(value) {
    if (this.length === this.bytes.length) {
      const wider = new Uint8Array(this.length * 2);
      wider.set(this.bytes);
      this.bytes = wider;
    }
    this.bytes[this.length++] = value;
  }
  align() { if (this.count) this.put(0, 8 - this.count); }
  done() { return this.bytes.slice(0, this.length); }
}

const COMP_LEN_SYM = new Uint8Array(259), COMP_DIST_SYM = new Uint8Array(32769);
for (let len = 3, s = 0; len < 259; len++) { while (s < 28 && COMP_LEN_BASE[s + 1] <= len) s++; COMP_LEN_SYM[len] = s; }
for (let dist = 1, s = 0; dist < 32769; dist++) { while (s < 29 && COMP_DIST_BASE[s + 1] <= dist) s++; COMP_DIST_SYM[dist] = s; }
const COMP_STATIC = [new Uint8Array(288), new Uint8Array(32).fill(5)];
COMP_STATIC[0].fill(8).fill(9, 144, 256).fill(7, 256, 280);

function compDeflateRaw(src) {
  const n = src.length, out = new CompBits(Math.max(64, n >> 1));
  const next = new Uint16Array(32768), heads = new Uint16Array(32768);
  const tokens = new Uint32Array(65536), counts = [new Int32Array(286), new Int32Array(30)];
  let used = 0, position = 1, slots = 8, total = 0, blockStart = 0;
  const planted = () => { if (--slots === 0) { slots = 8; position++; } };
  const literal = byte => { total++; position++; planted(); counts[0][byte]++; tokens[used++] = byte; };
  const match = (length, distance) => {
    total += length; position += 3; planted();
    counts[1][COMP_DIST_SYM[distance]]++;
    counts[0][257 + COMP_LEN_SYM[length]]++;
    tokens[used++] = distance << 9 | length;
  };
  const flush = (last, windowSize, at) => {
    out.put(last ? 1 : 0, 1);
    const start = out.length, buffer = out.buffer, count = out.count;
    let sizes, codes;
    if (total < 48) {
      out.put(1, 2);
      sizes = COMP_STATIC; codes = sizes.map(compCodes);
    } else {
      counts[0][256] = 1;
      const lit = compHuffman(counts[0], 15), dist = compHuffman(counts[1], 15);
      let lits = 286, dists = 30;
      while (lits > 257 && !lit.sizes[lits - 1]) lits--;
      while (dists > 1 && !dist.sizes[dists - 1]) dists--;
      const [packed, freq] = compPackSizes([...lit.sizes.subarray(0, lits), ...dist.sizes.subarray(0, dists)]);
      const table = compHuffman(freq, 7);
      let lengths = 19;
      while (lengths > 4 && !table.sizes[COMP_CL_ORDER[lengths - 1]]) lengths--;
      out.put(2, 2); out.put(lits - 257, 5); out.put(dists - 1, 5); out.put(lengths - 4, 4);
      for (let i = 0; i < lengths; i++) out.put(table.sizes[COMP_CL_ORDER[i]], 3);
      for (let i = 0; i < packed.length; i++) {
        const s = packed[i];
        out.put(table.codes[s], table.sizes[s]);
        if (s > 15) out.put(packed[++i], [2, 3, 7][s - 16]);
      }
      sizes = [lit.sizes, dist.sizes]; codes = [lit.codes, dist.codes];
    }
    for (let i = 0; i < used; i++) {
      const token = tokens[i];
      if (token < 256) { out.put(codes[0][token], sizes[0][token]); continue; }
      const length = token & 511, distance = token >>> 9, l = COMP_LEN_SYM[length], d = COMP_DIST_SYM[distance];
      out.put(codes[0][257 + l], sizes[0][257 + l]); out.put(length - COMP_LEN_BASE[l], COMP_LEN_EXTRA[l]);
      out.put(codes[1][d], sizes[1][d]); out.put(distance - COMP_DIST_BASE[d], COMP_DIST_EXTRA[d]);
    }
    out.put(codes[0][256], sizes[0][256]);
    if (total > 32 && out.length - start + 1 >= total && at - blockStart <= windowSize) {
      out.length = start; out.buffer = buffer; out.count = count;
      out.put(0, 2); out.align();
      out.put(total & 0xffff, 16); out.put(~total & 0xffff, 16);
      for (let i = 0; i < total; i++) out.byte(src[blockStart + i]);
    }
    if (last) out.align();
    counts[0].fill(0); counts[1].fill(0);
    blockStart += total;
    used = 0; position = 1; slots = 8; total = 0;
  };

  let loaded = 0, at = 0, size = 0, savedByte = 0, savedDistance = 0, savedLength = 0;
  while (at < n) {
    for (const end = Math.min(n, at + 258); loaded < end; loaded++) {
      if (loaded < 2) continue;
      const p = loaded - 2, h = (src[p] << 10 ^ src[p + 1] << 5 ^ src[loaded]) & 32767;
      next[p & 32767] = heads[h];
      heads[h] = p;
    }
    const ahead = loaded - at;
    size = Math.min(32768 - ahead, size);
    let distance = 0, length = savedLength || 2, move = 1;
    if (ahead > length) {
      let probe = at & 32767, probes = COMP_PROBES[length < 32 ? 0 : 1];
      search: for (;;) {
        let dist = 0;
        for (let step = 0; ; step++) {
          if (step % 3 === 0 && --probes === 0) break search;
          const link = next[probe];
          dist = (at - link) & 0xffff;
          if (link === 0 || dist > size) break search;
          probe = link & 32767;
          const q = at - dist + length;
          if (src[q] === src[at + length] && src[q - 1] === src[at + length - 1]) break;
        }
        if (dist === 0) break;
        const from = at - dist;
        if (src[from] !== src[at] || src[from + 1] !== src[at + 1]) continue;
        let same = 2;
        while (same < ahead && src[from + same] === src[at + same]) same++;
        if (same > length) {
          distance = dist; length = same;
          if (same >= ahead) break;
        }
      }
    }
    if (length === 3 && distance >= 8192 || (at & 32767) === distance) { distance = 0; length = 0; }
    if (savedLength) {
      if (length > savedLength) {
        literal(savedByte);
        if (length >= 128) { match(length, distance); savedLength = 0; move = length; }
        else { savedByte = src[at]; savedDistance = distance; savedLength = length; }
      } else {
        match(savedLength, savedDistance);
        move = savedLength - 1; savedLength = 0;
      }
    } else if (distance === 0) literal(src[at]);
    else if (length >= 128) { match(length, distance); move = length; }
    else { savedByte = src[at]; savedDistance = distance; savedLength = length; }
    at += move;
    size = Math.min(size + move, 32768);
    if (position > 65528 || total > 31744 && (position * 115 >> 7) >= total) flush(false, size, at);
  }
  flush(true, size, at);
  return out.done();
}

function compZlib(src) {
  const body = compDeflateRaw(src), adler = compAdler32(src), out = new Uint8Array(body.length + 6);
  out.set([0x78, 0x9c]); out.set(body, 2);
  out.set([adler >>> 24, adler >>> 16 & 255, adler >>> 8 & 255, adler & 255], body.length + 2);
  return out;
}

function compGzip(src) {
  const body = compDeflateRaw(src), crc = compCrc32(src), n = src.length, out = new Uint8Array(body.length + 18);
  out.set([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255]); out.set(body, 10);
  out.set([crc & 255, crc >>> 8 & 255, crc >>> 16 & 255, crc >>> 24, n & 255, n >>> 8 & 255, n >>> 16 & 255, n >>> 24], body.length + 10);
  return out;
}

/** One zlib stream at the start of `src`; bytes after it are ignored. */
function compUnzlib(src, limit) {
  if (src.length < 6 || ((src[0] << 8) | src[1]) % 31 !== 0 || (src[0] & 15) !== 8 || src[0] >>> 4 > 7 || src[1] & 32)
    compFail("invalid compressed data");
  return compInflateRaw(src, 2, limit, true).data;
}

function compReadBytes(arr) {
  if (arr.length > COMP_BYTE_LIMIT) compFail("byte limit exceeded");
  if (arr instanceof Uint8Array) return arr;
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

/** The gzip member at `pos`: its data and where the next one starts. */
function compGunzipMember(src, pos, limit) {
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
  const { data, nextPos } = compInflateRaw(src, pos, limit);
  if (nextPos + 8 > src.length) compFail("invalid compressed data");
  const expectedCrc = (src[nextPos] | (src[nextPos + 1] << 8) | (src[nextPos + 2] << 16) | (src[nextPos + 3] << 24)) >>> 0;
  const expectedSize = (src[nextPos + 4] | (src[nextPos + 5] << 8) | (src[nextPos + 6] << 16) | (src[nextPos + 7] << 24)) >>> 0;
  if (compCrc32(data) !== expectedCrc || (data.length >>> 0) !== expectedSize)
    compFail("invalid compressed data");
  return { data, next: nextPos + 8 };
}

function compGzipDecompress(src, limit) {
  if (src.length === 0) compFail("invalid compressed data");
  const chunks = [];
  let total = 0;
  for (let pos = 0; pos < src.length;) {
    const { data, next } = compGunzipMember(src, pos, limit - total);
    chunks.push(data);
    total += data.length;
    pos = next;
  }
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) { out.set(c, off); off += c.length; }
  return out;
}

function compressBytes(name, args) {
  const input = compReadBytes(args[0]);
  switch (name) {
    case "Compress.deflate_compress": return compDeflateRaw(input);
    case "Compress.deflate_decompress": return compInflateRaw(input, 0, compCheckLimit(args[1])).data;
    case "Compress.zlib_compress": return compZlib(input);
    case "Compress.zlib_decompress": return compUnzlib(input, compCheckLimit(args[1]));
    case "Compress.gzip_compress": return compGzip(input);
    case "Compress.gzip_decompress": return compGzipDecompress(input, compCheckLimit(args[1]));
    default: throw new Error("unknown Compress primitive " + name);
  }
}

function compressOp(name, args, span) {
  try {
    const out = compressBytes(name, args);
    if (out.length > COMP_BYTE_LIMIT) compFail("byte limit exceeded");
    return variant("Ok", [array(Array.from(out, BigInt), span)], span);
  } catch (e) {
    if (e instanceof CompressError) return variant("Err", [e.message], span);
    throw e;
  }
}

export {
  COMP_BYTE_LIMIT, COMP_CL_ORDER, COMP_DIST_BASE, COMP_DIST_EXTRA, COMP_FIXED_DIST, COMP_FIXED_LIT,
  COMP_LEN_BASE, COMP_LEN_EXTRA, COMP_LEN_SYM, CompBits, CompressError, compBuildTree, compCodes,
  compCrc32, compReadBytes, compCheckLimit, compFail, compGunzipMember, compGzip, compInflateRaw, compUnzlib,
  compZlib, compressBytes,
};
import { array, variant } from "../wasmgc/values.mjs";
