// `Raster.decode`, `Raster.png` and `Raster.jpeg` for `wasm-gc`. The pixels
// and the file bytes are those of the interpreter, so each part follows the
// crate that the interpreter calls through `image` 0.25.10: `png` 0.18.1 with
// `fdeflate` 0.3.7, the JPEG encoder of `image` itself, and the scalar paths
// of `zune-jpeg` 0.5.15. The forward DCT follows libjpeg 9a: this software is
// based in part on the work of the Independent JPEG Group.
class RasterError extends Error {}
const rasterFail = message => { throw new RasterError(message); };

function rasterSize(w, h) {
  if (w === 0 || h === 0 || w > 4096 || h > 4096 || w * h > 65536)
    rasterFail("expected positive dimensions up to 4096, at most 65536 pixels");
}

function rasterDimension(value) {
  if (value < 0n || value > 0xffffffffn) rasterFail("invalid pixel coordinate");
  return Number(value);
}

function rasterBytes(values) {
  try { return compReadBytes(values); } catch (e) { throw e instanceof CompressError ? new RasterError(e.message) : e; }
}

/** The bytes behind a magic number; `?` matches any byte. */
const RASTER_OTHER = ["GIF89a", "GIF87a", "RIFF????WEBP", "MM\0*", "II*\0", "DDS ", "BM", "\0\0\x01\0", "#?RADIANCE",
  "\0\0??ftypavif", "\x76\x2f\x31\x01", "qoif", "P1", "P2", "P3", "P4", "P5", "P6", "P7", "farbfeld"];
const PNG_MAGIC = "\x89PNG\r\n\x1a\n";

function rasterStarts(src, magic) {
  if (src.length < magic.length) return false;
  for (let i = 0; i < magic.length; i++) {
    const c = magic.charCodeAt(i);
    if (c !== src[i] && (c !== 63 || magic === "#?RADIANCE")) return false;
  }
  return true;
}

function rasterDecode(src) {
  const png = rasterStarts(src, PNG_MAGIC);
  if (!png && !rasterStarts(src, "\xff\xd8\xff"))
    rasterFail(RASTER_OTHER.some(m => rasterStarts(src, m)) ? "expected PNG or JPEG" : "invalid image format");
  const attempt = (message, run) => {
    try { return run(); } catch (e) {
      if (e instanceof RasterError || e instanceof CompressError || e instanceof RangeError || e instanceof TypeError)
        rasterFail(message);
      throw e;
    }
  };
  const image = attempt("invalid image header", () => {
    const image = png ? pngOpen(src) : new JpegDecoder(src);
    if (image.width > 4096 || image.height > 4096) rasterFail("too large");
    return image;
  });
  rasterSize(image.width, image.height);
  const rgb = attempt("image decode failed", () => png ? pngPixels(src, image) : image.decode());
  return [image.width, image.height, rgb];
}

// PNG -----------------------------------------------------------------------

/** `fdeflate`'s fixed code lengths of the literals and lengths, as runs. */
const PNG_LENGTHS = Uint8Array.from([[1, 2], [1, 3], [1, 4], [2, 5], [2, 6], [3, 7], [5, 8], [7, 9], [9, 10], [12, 11], [171, 12],
  [10, 11], [1, 10], [1, 11], [9, 10], [5, 9], [1, 8], [1, 9], [5, 8], [3, 7], [3, 6], [1, 5], [1, 4], [1, 3], [3, 12], [2, 9],
  [1, 11], [1, 10], [2, 11], [1, 10], [6, 11], [1, 12], [1, 11], [11, 12], [1, 9]].flatMap(([n, len]) => new Array(n).fill(len)));
const PNG_CODES = compCodes(PNG_LENGTHS);
const PNG_HEADER = [120, 1, 237, 192, 3, 160, 36, 89, 150, 198, 241, 255, 119, 238, 141, 200, 204, 167, 114, 75, 99, 174,
  109, 219, 182, 109, 219, 182, 109, 219, 182, 109, 105, 140, 158, 150, 74, 175, 158, 50, 51, 34, 238, 249, 118, 183, 106,
  122, 166, 135, 59, 107, 213];

function pngWriteRow(bits, row) {
  const literal = b => bits.put(PNG_CODES[b], PNG_LENGTHS[b]);
  const writeRun = run => {
    literal(0);
    for (run--; run >= 258; run -= 258) bits.put(PNG_CODES[285], PNG_LENGTHS[285] + 1);
    if (run <= 4) return bits.put(0, 2 * run);
    const s = COMP_LEN_SYM[run];
    literal(257 + s);
    bits.put(run - COMP_LEN_BASE[s], COMP_LEN_EXTRA[s] + 1);
  };
  let run = 0, at = 0;
  for (; at + 8 <= row.length; at += 8) {
    let from = at, to = at + 8;
    while (to > at && row[to - 1] === 0) to--;
    if (to === at) { run += 8; continue; }
    if (run > 0) {
      while (row[from] === 0) from++;
      writeRun(run + from - at);
    }
    while (from < to) literal(row[from++]);
    run = at + 8 - to;
  }
  if (run > 0) writeRun(run);
  while (at < row.length) literal(row[at++]);
}

function pngPaeth(a, b, c) {
  const pa = Math.abs(b - c), pb = Math.abs(a - c), pc = Math.abs(a + b - 2 * c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

/** The sample that a filter type predicts from left, up and up-left. */
const PNG_PREDICT = [() => 0, a => a, (a, b) => b, (a, b) => (a + b) >> 1, pngPaeth];

function pngEncode(w, h, rgb) {
  const stride = 3 * w, bits = new CompBits(1024), row = new Uint8Array(stride + 1), best = new Uint8Array(stride + 1);
  for (const b of PNG_HEADER) bits.byte(b);
  bits.put(15, 5);
  let a = 1, b = 0;
  const sum = row => { for (const x of row) { a = (a + x) % 65521; b = (b + a) % 65521; } };
  for (let y = 0; y < h; y++) {
    const at = y * stride;
    let least = Infinity;
    // The last of equally good filters wins; a perfect one ends the search.
    for (const kind of [2, 1, 3, 4]) {
      if (least === 0) break;
      const predict = PNG_PREDICT[kind];
      let cost = 0;
      row[0] = kind;
      for (let i = 0; i < stride; i++) {
        const left = i < 3 ? 0 : rgb[at + i - 3], up = y ? rgb[at + i - stride] : 0, corner = y && i >= 3 ? rgb[at + i - stride - 3] : 0;
        const x = (rgb[at + i] - predict(left, up, corner)) & 255;
        row[i + 1] = x;
        cost += x < 128 ? x : 256 - x;
      }
      if (cost <= least) { least = cost; best.set(row); }
    }
    pngWriteRow(bits, best);
    sum(best);
  }
  bits.put(PNG_CODES[256], PNG_LENGTHS[256]);
  bits.align();
  const raw = (stride + 1) * h;
  if (bits.length + 4 > Math.floor((raw - 1) / 65535) * 65540 + raw % 65535 + 11) {
    // Stored blocks are smaller: keep the rows as they are.
    bits.length = 2;
    a = 1; b = 0;
    const plain = new Uint8Array(raw);
    for (let y = 0; y < h; y++) plain.set(rgb.subarray(y * stride, (y + 1) * stride), y * (stride + 1) + 1);
    for (let at = 0; at < raw; at += 65535) {
      const block = plain.subarray(at, at + 65535), n = block.length;
      for (const x of [at + n === raw ? 1 : 0, n & 255, n >> 8, ~n & 255, ~n >> 8 & 255]) bits.byte(x);
      for (const x of block) bits.byte(x);
    }
    sum(plain);
  }
  for (const x of [b >> 8, b & 255, a >> 8, a & 255]) bits.byte(x);

  const out = new CompBits(bits.length + 64);
  const word = x => { for (let s = 24; s >= 0; s -= 8) out.byte(x >>> s & 255); };
  const chunk = (kind, data) => {
    word(data.length);
    const start = out.length;
    for (const c of kind) out.byte(c.charCodeAt(0));
    for (const x of data) out.byte(x);
    word(compCrc32(out.bytes.subarray(start, out.length)));
  };
  for (const c of PNG_MAGIC) out.byte(c.charCodeAt(0));
  chunk("IHDR", [w >>> 24, w >> 16 & 255, w >> 8 & 255, w & 255, h >>> 24, h >> 16 & 255, h >> 8 & 255, h & 255, 8, 2, 0, 0, 0]);
  chunk("IDAT", bits.done());
  chunk("IEND", []);
  return out.done();
}

const PNG_DEPTHS = { 0: [1, 2, 4, 8, 16], 2: [8, 16], 3: [1, 2, 4, 8], 4: [8, 16], 6: [8, 16] };
const PNG_CHANNELS = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 };

/** The lengths of the optional chunks that `png` reads; others are skipped. */
const PNG_OPTIONAL = { tRNS: [1, 256], cICP: [4, 4], bKGD: [1, 6], fcTL: [26, 26],
  eXIf: [0, Infinity], iCCP: [0, Infinity], tEXt: [0, Infinity], zTXt: [0, Infinity], iTXt: [0, Infinity] };

/** Everything before the first IDAT chunk. */
function pngOpen(src) {
  const view = new DataView(src.buffer, src.byteOffset, src.length);
  const image = { at: 8, width: 0, height: 0, depth: 0, type: 0, interlaced: false, palette: undefined, alpha: undefined };
  let color = false, frame = 0;
  // `png` buffers a chunk and keeps text within 8 MiB in all.
  let room = 128, left = 8 << 20;
  const spend = n => { if (n > left) rasterFail("limit"); left -= n; };
  for (;;) {
    const { at } = image;
    if (at + 8 > src.length) rasterFail("end of file");
    const n = view.getUint32(at), kind = String.fromCharCode(...src.subarray(at + 4, at + 8)), critical = (src[at + 4] & 32) === 0;
    if (!image.width && kind !== "IHDR") rasterFail("missing IHDR");
    if (kind === "IDAT") return image;
    if (kind === "fdAT" || (critical && kind !== "IHDR" && kind !== "PLTE") || (kind === "fcTL" && n !== 26)) rasterFail("unexpected chunk");
    if (at + 12 + n > src.length) rasterFail("end of file");
    const data = src.subarray(at + 8, at + 8 + n), range = PNG_OPTIONAL[kind] ?? [Infinity, 0];
    const used = critical || (n >= range[0] && n <= range[1]);
    image.at = at + 12 + n;
    while (used && room < n) { const more = Math.min(room, left); if (!more) rasterFail("limit"); spend(more); room += more; }
    if (compCrc32(src.subarray(at + 4, at + 8 + n)) !== view.getUint32(at + 8 + n)) { if (critical) rasterFail("checksum"); continue; }
    if (!used) continue;
    if (kind.endsWith("Xt")) spend(n);
    if (kind === "IHDR") {
      if (image.width || n !== 13) rasterFail("IHDR");
      image.width = view.getUint32(at + 8);
      image.height = view.getUint32(at + 12);
      [image.depth, image.type] = data.subarray(8);
      image.interlaced = data[12] === 1;
      if (image.width === 0 || image.height === 0 || !PNG_DEPTHS[image.type]?.includes(image.depth) || data[10] || data[11] || data[12] > 1)
        rasterFail("IHDR");
    } else if (kind === "PLTE") {
      if (image.palette || n < 3 || n > 768) rasterFail("PLTE");
      image.palette = data;
    } else if (kind === "tRNS") {
      if (!image.alpha && n >= { 0: 2, 2: 6, 3: 0 }[image.type] && (image.type !== 3 || image.palette)) image.alpha = data;
    } else if (kind === "cICP") {
      if (color || image.palette) continue;
      if (data[2] !== 0 || data[3] > 1) rasterFail("cICP");
      color = true;
    } else if (kind === "bKGD") {
      if (image.type === 3 && !image.palette) rasterFail("bKGD");
    } else if (kind === "fcTL") {
      const u32 = i => view.getUint32(at + 8 + i);
      if (u32(0) !== frame++ || u32(4) !== image.width || u32(8) !== image.height || u32(12) || u32(16) || data[24] > 2 || data[25] > 1)
        rasterFail("fcTL");
    }
  }
}

/**
 * The first `wanted` bytes of a zlib stream as fdeflate gives them to `png`.
 * It is stricter than `compInflateRaw`, and it ignores the checksum. After the
 * last byte it still reads what needs no room for output, up to the end of the
 * IDAT chunk it is in (`ends`), so damage there counts.
 */
function pngInflate(src, ends, wanted) {
  if (src.length < 2 || (src[0] << 8 | src[1]) % 31 || (src[0] & 15) !== 8 || src[0] > 127 || src[1] & 32) rasterFail("zlib");
  const out = new Uint8Array(wanted), stop = {};
  let size = 0, pos = 2, buffer = 0, bits = 0, end = src.length;
  const full = () => {
    if (size < wanted) return false;
    if (end === src.length) end = ends.find(e => 8 * e >= 8 * pos - bits) ?? end;
    return true;
  };
  const read = n => {
    while (bits < n) {
      if (pos >= end) throw size < wanted ? new RasterError("end of data") : stop;
      buffer |= src[pos++] << bits;
      bits += 8;
    }
    const v = buffer & (1 << n) - 1;
    buffer >>>= n;
    bits -= n;
    return v;
  };
  // Beyond the last byte a step runs only with this many bits at hand.
  const need = n => { if (full() && 8 * (end - pos) + bits < n) throw stop; };
  const peek = tree => {
    while (bits < tree.maxBits && pos < end) { buffer |= src[pos++] << bits; bits += 8; }
    return tree.table[buffer & (1 << tree.maxBits) - 1];
  };
  const symbol = tree => {
    const entry = peek(tree);
    if (entry < 0) rasterFail("code");
    read(entry & 15);
    return entry >> 4;
  };
  const table = (lengths, complete) => compBuildTree(lengths, complete) ?? rasterFail("code lengths");
  try {
    for (let last = 0; !last;) {
      need(10);
      last = read(1);
      const kind = read(2);
      if (kind === 3) rasterFail("block");
      if (kind === 0) {
        read(bits & 7);
        const n = read(16);
        if ((read(16) ^ 0xffff) !== n) rasterFail("stored block");
        for (let i = 0; i < n; i++) { if (full()) throw stop; out[size++] = read(8); }
        continue;
      }
      let lit = COMP_FIXED_LIT, dist = COMP_FIXED_DIST, least = kind === 1 ? 7 : 15;
      if (kind === 2) {
        need(14);
        const lits = read(5) + 257, dists = read(5) + 1, codes = read(4) + 4, lengths = new Uint8Array(19), all = new Uint8Array(lits + dists);
        if (lits > 286 || dists > 30) rasterFail("block");
        for (let i = 0; i < codes; i++) lengths[COMP_CL_ORDER[i]] = read(3);
        const packed = table(lengths, true);
        for (let i = 0; i < all.length;) {
          need(7);
          const s = symbol(packed), extra = s < 16 ? 0 : read([2, 3, 7][s - 16]), n = s < 16 ? 1 : (s === 18 ? 11 : 3) + extra;
          if ((s === 16 && i === 0) || i + n > all.length) rasterFail("code lengths");
          all.fill(s < 16 ? s : s === 16 ? all[i - 1] : 0, i, i + n);
          i += n;
        }
        if (all[256] === 0) rasterFail("code lengths");
        lit = table(all.subarray(0, lits), true);
        dist = table(all.subarray(lits), false);
      }
      for (;; least = 15) {
        if (full()) { need(least); if (peek(lit) >> 4 !== 256) throw stop; }
        const s = symbol(lit);
        if (s < 256) { out[size++] = s; continue; }
        if (s === 256) break;
        if (s > 285) rasterFail("length");
        const length = COMP_LEN_BASE[s - 257] + read(COMP_LEN_EXTRA[s - 257]), d = symbol(dist);
        if (d > 29) rasterFail("distance");
        const back = COMP_DIST_BASE[d] + read(COMP_DIST_EXTRA[d]);
        if (back > size) rasterFail("distance");
        if (length > wanted - size) { for (; size < wanted; size++) out[size] = out[size - back]; throw stop; }
        for (let k = 0; k < length; k++, size++) out[size] = out[size - back];
      }
    }
  } catch (e) { if (e !== stop) throw e; }
  // A shorter stream must be whole, with its checksum present.
  if (size < wanted && 8 * (src.length - pos) + (bits & ~7) < 32) rasterFail("end of data");
  return out.subarray(0, size);
}

/** The pixels as RGB on white. */
function pngPixels(src, image) {
  const { width, height, depth, type } = image, channels = PNG_CHANNELS[type], bpp = Math.max(1, channels * depth >> 3);
  if (type === 3 && !image.palette) rasterFail("missing palette");
  const view = new DataView(src.buffer, src.byteOffset, src.length), parts = [];
  let at = image.at, total = 0;
  while (at + 8 <= src.length && view.getUint32(at + 4) === 0x49444154) {
    const n = view.getUint32(at), end = Math.min(at + 8 + n, src.length);
    parts.push([src.subarray(at + 8, end), end + 4 <= src.length && compCrc32(src.subarray(at + 4, end)) === view.getUint32(end)]);
    total += end - at - 8;
    at += 12 + n;
  }
  const packed = new Uint8Array(total), ends = [];
  total = 0;
  for (const [part] of parts) { packed.set(part, total); ends.push(total += part.length); }
  // Every IDAT must be intact, and another chunk must follow.
  if (parts.some(p => !p[1]) || at + 8 > src.length) rasterFail("IDAT");

  const passes = image.interlaced
    ? [[0, 0, 8, 8], [4, 0, 8, 8], [0, 4, 4, 8], [2, 0, 4, 4], [0, 2, 2, 4], [1, 0, 2, 2], [0, 1, 1, 2]] : [[0, 0, 1, 1]];
  const sized = passes.map(([x, y, dx, dy]) => {
    const w = Math.ceil((width - x) / dx), h = Math.ceil((height - y) / dy);
    return { x, y, dx, dy, w, h, stride: Math.ceil(w * channels * depth / 8) };
  });
  // `png` also counts a filter byte for each line of a pass without columns.
  const raw = pngInflate(packed, ends, sized.reduce((n, p) => n + Math.max(0, p.h) * (p.stride + 1), 0));
  const { palette, alpha } = image, key = i => depth === 16 ? alpha[2 * i] << 8 | alpha[2 * i + 1] : alpha[2 * i + 1];
  const keyed = alpha && type !== 3 ? (type === 0 ? [key(0)] : [key(0), key(1), key(2)]) : undefined;
  const opacity = type === 3 && alpha && alpha.length <= Math.floor(palette.length / 3) ? alpha : undefined;
  const out = new Uint8Array(width * height * 3), top = (1 << depth) - 1;
  const narrow = x => depth === 16 ? Math.floor((x + 128) / 257) : depth < 8 ? Math.floor(x * 255 / top) : x;
  let from = 0;
  for (const { x, y, dx, dy, w, h, stride } of sized) {
    if (w <= 0 || h <= 0) continue;
    if (from + h * (stride + 1) > raw.length) rasterFail("end of data");
    let last = new Uint8Array(stride);
    for (let j = 0; j < h; j++) {
      const kind = raw[from++], row = raw.subarray(from, from + stride), predict = PNG_PREDICT[kind];
      if (!predict) rasterFail("filter");
      if (kind) for (let i = 0; i < stride; i++)
        row[i] += predict(i < bpp ? 0 : row[i - bpp], last[i], i < bpp ? 0 : last[i - bpp]);
      last = row;
      from += stride;
      const sample = i => depth === 8 ? row[i] : depth === 16 ? row[2 * i] << 8 | row[2 * i + 1]
        : row[i * depth >> 3] >> (8 - depth - (i * depth & 7)) & top;
      for (let i = 0; i < w; i++) {
        let r, g, b, a = 255;
        if (type === 3) {
          const s = sample(i);
          r = palette[3 * s] ?? 0; g = palette[3 * s + 1] ?? 0; b = palette[3 * s + 2] ?? 0;
          if (3 * s + 2 >= palette.length) r = g = b = 0;
          if (opacity) a = opacity[s] ?? 255;
        } else {
          const at = i * channels, s = sample(at);
          const color = channels > 2;
          const t = color ? sample(at + 1) : s, u = color ? sample(at + 2) : s;
          if (channels === 2) a = narrow(sample(at + 1));
          else if (channels === 4) a = narrow(sample(at + 3));
          else if (keyed && s === keyed[0] && (!color || (t === keyed[1] && u === keyed[2]))) a = 0;
          r = narrow(s); g = narrow(t); b = narrow(u);
        }
        const to = 3 * ((y + j * dy) * width + x + i * dx), white = 255 * (255 - a) + 127;
        out[to] = Math.floor((r * a + white) / 255);
        out[to + 1] = Math.floor((g * a + white) / 255);
        out[to + 2] = Math.floor((b * a + white) / 255);
      }
    }
  }
  return out;
}

// JPEG ----------------------------------------------------------------------

const JPEG_ZIGZAG = Uint8Array.of(0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
  13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60,
  61, 54, 47, 55, 62, 63);
const jpegHex = text => Uint8Array.from(text.match(/../g), x => parseInt(x, 16));

/** The tables of the JPEG standard, annex K: code counts by length, values. */
const JPEG_HUFFMAN = [
  ["00010501010101010100000000000000", "000102030405060708090a0b"],
  ["0002010303020403050504040000017d", "01020300041105122131410613516107227114328191a1082342b1c11552d1f02433627282090a161718191a25262728292a34"
    + "35363738393a434445464748494a535455565758595a636465666768696a737475767778797a838485868788898a92939495969798999aa2a3a4a5a6a7a8a9"
    + "aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae1e2e3e4e5e6e7e8e9eaf1f2f3f4f5f6f7f8f9fa"],
  ["00030101010101010101010000000000", "000102030405060708090a0b"],
  ["00020102040403040705040400010277", "000102031104052131061241510761711322328108144291a1b1c109233352f0156272d10a162434e125f11718191a262728292a35"
    + "363738393a434445464748494a535455565758595a636465666768696a737475767778797a82838485868788898a92939495969798999aa2a3a4a5a6a7a8a9"
    + "aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae2e3e4e5e6e7e8e9eaf2f3f4f5f6f7f8f9fa"],
].map(pair => pair.map(jpegHex));
const JPEG_QUANTISERS = [
  [16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99],
  [17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99,
    ...new Array(32).fill(99)],
].map(t => Uint8Array.from(t, v => Math.floor((v * 50 + 50) / 100))); // quality 75

/** One pass of the forward DCT over eight values, `step` apart. */
function jpegForward(c, at, step, first) {
  const v = i => c[at + i * step];
  const a = v(0) + v(7), b = v(1) + v(6), d = v(2) + v(5), e = v(3) + v(4);
  const s0 = a + e + (first ? 0 : 2), s1 = b + d, d0 = a - e, d1 = b - d;
  const t0 = v(0) - v(7), t1 = v(1) - v(6), t2 = v(2) - v(5), t3 = v(3) - v(4), shift = first ? 11 : 15;
  const z = (d0 + d1) * 4433 + (1 << (shift - 1));
  // The odd part rounds as in the first pass both times.
  const y = (t0 + t2 + t1 + t3) * 9633 + 1024, p = (t0 + t2) * -3196 + y, q = (t1 + t3) * -16069 + y;
  const m = (t0 + t3) * -7373, n = (t1 + t2) * -20995;
  c[at] = first ? (s0 + s1 - 1024) * 4 : (s0 + s1) >> 2;
  c[at + 4 * step] = first ? (s0 - s1) * 4 : (s0 - s1) >> 2;
  c[at + 2 * step] = (z + d0 * 6270) >> shift;
  c[at + 6 * step] = (z - d1 * 15137) >> shift;
  c[at + step] = (t0 * 12299 + m + p) >> shift;
  c[at + 3 * step] = (t1 * 25172 + n + q) >> shift;
  c[at + 5 * step] = (t2 * 16819 + n + p) >> shift;
  c[at + 7 * step] = (t3 * 2446 + m + q) >> shift;
}

function jpegEncode(w, h, rgb) {
  const out = new CompBits(1024), tables = JPEG_HUFFMAN.map(([counts, values]) => {
    const table = new Map();
    let code = 0, k = 0;
    counts.forEach((n, i) => { for (; n > 0; n--) table.set(values[k++], [code++, i + 1]); code <<= 1; });
    return table;
  });
  const segment = (marker, data) => { for (const x of [255, marker, data.length + 2 >> 8, data.length + 2 & 255, ...data]) out.byte(x); };
  out.byte(255); out.byte(0xd8);
  segment(0xe0, [0x4a, 0x46, 0x49, 0x46, 0, 1, 2, 0, 0, 1, 0, 1, 0, 0]);
  segment(0xc0, [8, h >> 8, h & 255, w >> 8, w & 255, 3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
  JPEG_QUANTISERS.forEach((t, i) => segment(0xdb, [i, ...Array.from(JPEG_ZIGZAG, k => t[k])]));
  JPEG_HUFFMAN.forEach(([counts, values], i) => segment(0xc4, [(i & 1) << 4 | i >> 1, ...counts, ...values]));
  segment(0xda, [3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);

  let buffer = 0, count = 0;
  const put = (value, bits) => {
    buffer = buffer << bits | value;
    count += bits;
    while (count >= 8) {
      const byte = buffer >> (count - 8) & 255;
      out.byte(byte);
      if (byte === 255) out.byte(0);
      count -= 8;
    }
    buffer &= (1 << count) - 1;
  };
  const code = (table, symbol) => put(...table.get(symbol));
  const previous = [0, 0, 0], block = new Int32Array(64), planes = [0, 1, 2].map(() => new Int32Array(64));
  const coefficient = (table, run, value) => {
    const bits = 32 - Math.clz32(Math.abs(value));
    code(table, run << 4 | bits);
    if (bits) put(value < 0 ? value + (1 << bits) - 1 : value, bits);
  };
  for (let y = 0; y < h; y += 8) for (let x = 0; x < w; x += 8) {
    for (let i = 0; i < 64; i++) {
      const at = 3 * (Math.min(y + (i >> 3), h - 1) * w + Math.min(x + (i & 7), w - 1)), r = rgb[at], g = rgb[at + 1], b = rgb[at + 2];
      planes[0][i] = (19595 * r + 38469 * g + 7471 * b + 32767) >> 16;
      planes[1][i] = (-11059 * r - 21709 * g + 32768 * b + 8421375) >> 16;
      planes[2][i] = (32768 * r - 27439 * g - 5329 * b + 8421375) >> 16;
    }
    planes.forEach((samples, p) => {
      block.set(samples);
      for (let i = 0; i < 8; i++) jpegForward(block, 8 * i, 1, true);
      for (let i = 0; i < 8; i++) jpegForward(block, i, 8, false);
      const quantiser = JPEG_QUANTISERS[p ? 1 : 0], dc = tables[p ? 2 : 0], ac = tables[p ? 3 : 1];
      for (let i = 0; i < 64; i++) {
        const q = Math.fround(Math.trunc(block[i] / 8) / quantiser[i]);
        block[i] = q < 0 ? -Math.floor(0.5 - q) : Math.floor(q + 0.5);
      }
      coefficient(dc, 0, block[0] - previous[p]);
      previous[p] = block[0];
      let run = 0;
      for (let i = 1; i < 64; i++) {
        const value = block[JPEG_ZIGZAG[i]];
        if (value === 0) { run++; continue; }
        for (; run > 15; run -= 16) code(ac, 0xf0);
        coefficient(ac, run, value);
        run = 0;
      }
      if (run) code(ac, 0);
    });
  }
  put(127, 7);
  out.byte(255); out.byte(0xd9);
  return out.done();
}

function jpegTable(counts, values, dc) {
  const table = { values: new Uint8Array(256), most: new Int32Array(18), offset: new Int32Array(18), look: new Int32Array(512).fill(10 << 9), fast: new Int16Array(512) };
  table.values.set(values);
  let code = 0, k = 0;
  for (let l = 1; l <= 16; l++) {
    const n = counts[l - 1];
    table.offset[l] = n ? k - code : 0;
    for (let i = 0; i < n; i++, k++, code++) {
      if (l > 9) continue;
      const from = code << (9 - l), to = from + (1 << (9 - l)), value = values[k], run = value >> 4, bits = value & 15;
      for (let j = from; j < to; j++) {
        table.look[j] = l << 9 | value;
        if (k > 254 || bits === 0 || l + bits > 9) continue;
        let x = (j << l & 511) >> (9 - bits);
        if (x < 1 << (bits - 1)) x += (-1 << bits) + 1;
        if (x >= -128 && x <= 127) table.fast[j] = (x << 8) + (run << 4) + l + bits;
      }
    }
    table.most[l] = n ? code << (16 - l) : -1;
    if (code >= 1 << l && k > 0) rasterFail("bad Huffman table");
    code <<= 1;
  }
  if (dc && values.some(v => v > 15)) rasterFail("bad Huffman table");
  return table;
}

/** The inverse DCT of `t` into `out` at `pos`. */
function jpegInverse(t, out, pos, stride) {
  for (let pass = 0; pass < 2; pass++) {
    const step = pass ? 1 : 8, round = pass ? 16843264 : 512;
    for (let k = 0; k < 8; k++) {
      const i = pass ? 8 * k : k;
      let a = t[i + 2 * step], b = t[i + 6 * step];
      const m = Math.imul(a + b, 2217), t2 = m + Math.imul(b, -7567) | 0, t3 = m + Math.imul(a, 3135) | 0;
      a = t[i]; b = t[i + 4 * step];
      const s = (a + b << 12) + round | 0, d = (a - b << 12) + round | 0;
      const x0 = s + t3 | 0, x3 = s - t3 | 0, x1 = d + t2 | 0, x2 = d - t2 | 0;
      const o7 = t[i + 7 * step], o5 = t[i + 5 * step], o3 = t[i + 3 * step], o1 = t[i + step];
      const p5 = Math.imul(o7 + o3 + o5 + o1, 4816);
      const p1 = p5 + Math.imul(o7 + o1, -3685) | 0, p2 = p5 + Math.imul(o5 + o3, -10497) | 0;
      const p3 = Math.imul(o7 + o3, -8034), p4 = Math.imul(o5 + o1, -1597);
      const y3 = Math.imul(o1, 6149) + p1 + p4 | 0, y2 = Math.imul(o3, 12586) + p2 + p3 | 0;
      const y1 = Math.imul(o5, 8410) + p2 + p4 | 0, y0 = Math.imul(o7, 1223) + p1 + p3 | 0;
      if (!pass) {
        t[i] = (x0 + y3 | 0) >> 10; t[i + 8] = (x1 + y2 | 0) >> 10; t[i + 16] = (x2 + y1 | 0) >> 10; t[i + 24] = (x3 + y0 | 0) >> 10;
        t[i + 32] = (x3 - y0 | 0) >> 10; t[i + 40] = (x2 - y1 | 0) >> 10; t[i + 48] = (x1 - y2 | 0) >> 10; t[i + 56] = (x0 - y3 | 0) >> 10;
        continue;
      }
      const at = pos + k * stride, put = (j, v) => { out[at + j] = v < 0 ? 0 : v > 255 ? 255 : v; };
      put(0, (x0 + y3 | 0) >> 17); put(1, (x1 + y2 | 0) >> 17); put(2, (x2 + y1 | 0) >> 17); put(3, (x3 + y0 | 0) >> 17);
      put(4, (x3 - y0 | 0) >> 17); put(5, (x2 - y1 | 0) >> 17); put(6, (x1 - y2 | 0) >> 17); put(7, (x0 - y3 | 0) >> 17);
    }
  }
}

/** The inverse DCT of a block with a mean only. */
function jpegFlat(mean, out, pos, stride) {
  const value = Math.min(255, Math.max(0, (mean + 1028 | 0) >> 3));
  for (let k = 0; k < 8; k++) out.fill(value, pos + k * stride, pos + k * stride + 8);
}

const jpegUpH = (input, out, at) => {
  const n = input.length;
  out[at] = input[0];
  out[at + 1] = (3 * input[0] + input[1] + 2) >> 2;
  for (let i = 1; i < n - 1; i++) {
    const s = 3 * input[i] + 2;
    out[at + 2 * i] = (s + input[i - 1]) >> 2;
    out[at + 2 * i + 1] = (s + input[i + 1]) >> 2;
  }
  out[at + 2 * n - 2] = (3 * input[n - 1] + input[n - 2] + 2) >> 2;
  out[at + 2 * n - 1] = input[n - 1];
};
const jpegUpV = (input, near, out, at) => { for (let i = 0; i < input.length; i++) out[at + i] = (3 * input[i] + 2 + near[i]) >> 2; };
const JPEG_COMPONENTS = { YCbCr: 3, RGB: 3, CMYK: 4, YCCK: 4, Luma: 1 };
const JPEG_KNOWN = [0xfe, 0xc0, 0xc1, 0xc2, 0xc4, 0xcc, 0xd0, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xdb, 0xdc,
  0xdd, 0xe0, 0xe1, 0xe2, 0xed, 0xee];
const SOS = 0xda, EOI = 0xd9;
const jpegRestart = m => m >= 0xd0 && m <= 0xd7;
const jpegBetween = m => [0xc4, 0xdb, 0xdd, 0xe0, 0xe1, 0xe2, 0xed, 0xee, 0xfe].includes(m); // DHT, DQT, DRI, APPn, COM

/** `zune-jpeg`: lenient, so many damaged files still give pixels. */
class JpegDecoder {
  constructor(src) {
    this.src = src; this.at = 0;
    this.quantisers = []; this.dc = []; this.ac = []; this.parts = []; this.order = [];
    this.color = "YCbCr"; this.width = 0; this.height = 0; this.progressive = false; this.motion = false;
    this.restart = 0; this.todo = 0x7fffffff; this.scans = 0; this.sampled = false;
    this.from = 0; this.to = 0; this.high = 0; this.low = 0;
    this.headers();
    // The output has one channel for a gray file and three for every other.
    this.gray = this.color === "Luma";
  }

  byte() { if (this.at >= this.src.length) rasterFail("end of file"); return this.src[this.at++]; }
  word() { if (this.at + 2 > this.src.length) rasterFail("end of file"); this.at += 2; return this.src[this.at - 2] << 8 | this.src[this.at - 1]; }
  take(n) { if (this.at + n > this.src.length) rasterFail("end of file"); this.at += n; return this.src.subarray(this.at - n, this.at); }
  starts(text) { const at = this.at, found = this.take(text.length); this.at = at; return rasterStarts(found, text); }

  headers() {
    if (this.word() !== 0xffd8) rasterFail("magic");
    for (let last = 0;;) {
      let m = this.byte();
      if ((m === 255 || m === 0) && last === 255) while (m === 255 || m === 0) { last = m; m = this.byte(); }
      if (last === 255) {
        this.marker(m);
        if (m === SOS) {
          if (this.parts.length === 3 && this.parts.every((p, i) => p.id === "RGB".charCodeAt(i))) this.color = "RGB";
          return;
        }
      }
      last = m;
    }
  }

  marker(m) {
    if (m >= 0xc0 && m <= 0xc2) { if (m === 0xc2) this.progressive = true; return this.frame(); }
    if (m === EOI || m === 0xcc || m === 0xdc) rasterFail("unexpected marker");
    if (m === 0xc4) return this.huffman();
    if (m === 0xdb) return this.quantiser();
    if (m === SOS) return this.scan();
    if (m === 0xdd) {
      if (this.word() !== 4) rasterFail("DRI");
      this.todo = this.restart = this.word();
      return;
    }
    if (m === 0xe1 || m === 0xe2 || m === 0xed || m === 0xee) return this.application(m);
    let n = this.word();
    if (n < 2) rasterFail("marker length");
    if (m === 0xe0 && n > 5) {
      if (rasterStarts(this.take(5), "AVI1\0")) this.motion = true;
      n = Math.max(2, n - 5);
    }
    this.at += n - 2;
  }

  application(m) {
    const left = this.src.length - this.at;
    let n = left >= 2 ? this.word() : left === 1 ? this.byte() << 8 : 0;
    if (n < 2) rasterFail("marker length");
    if (m === 0xee) {
      if (this.starts("Adobe")) {
        if (n < 14) rasterFail("APP14");
        this.at += 11;
        const color = ["CMYK", "YCbCr", "YCCK"][this.src[this.at++] ?? 0];
        if (!color) rasterFail("APP14");
        this.color = color;
        n -= 12;
      }
      this.at += n - 2;
      return;
    }
    n -= 2;
    const whole = (text, least) => {
      if (n <= Math.max(text.length, least) || !this.starts(text)) return false;
      if (this.at + n > this.src.length) rasterFail("end of file");
      return true;
    };
    if (m === 0xe1) {
      if (!whole("Exif\0\0", 0) && !whole("http://ns.adobe.com/xap/1.0/\0", 0) && whole("http://ns.adobe.com/xmp/extension/\0", 0) && n < 75) rasterFail("APP1");
    } else if (m === 0xe2) {
      if (!whole("ICC_PROFILE\0", 14)) {
        const hdr = "urn:iso:std:iso:ts:21496:-1\0";
        if (n > hdr.length && this.starts(hdr)) { if (n > hdr.length + 4) whole(hdr, 0); } else whole("MPF\0", 0);
      }
    } else whole("Photoshop 3.0\0", 0);
    this.at += n;
  }

  frame() {
    if (this.parts.length) rasterFail("two frames");
    const n = this.word();
    if (this.byte() !== 8) rasterFail("precision");
    this.height = this.word(); this.width = this.word();
    const count = this.byte();
    if (!this.width || !this.height || !count || n !== 8 + 3 * count || count > 4) rasterFail("frame");
    if (count === 1) this.color = "Luma";
    if (count === 4 && this.color === "YCbCr") this.color = "CMYK";
    const parts = [];
    for (let i = 0; i < count; i++) {
      const id = this.byte(), hv = this.byte(), q = this.byte(), h = hv >> 4, v = hv & 15;
      if (![1, 2, 4].includes(h) || v < 1 || v > 4 || q > 3) rasterFail("component");
      parts.push({ id, h, v, q, dc: 0, ac: 0, quantiser: undefined, mean: 0, stride: h, raw: new Int16Array(0), up: new Int16Array(0),
        row: undefined, above: undefined, first: new Int16Array(0), ratio: "none", across: 1, down: 1, twice: 1 });
    }
    this.parts = parts;
    this.across = Math.max(...parts.map(p => p.h));
    this.down = Math.max(...parts.map(p => p.v));
  }

  huffman() {
    let n = this.word() - 2;
    if (n < 0) rasterFail("DHT");
    while (n > 16) {
      const info = this.byte(), counts = this.take(16), total = counts.reduce((a, b) => a + b, 0);
      n -= 17;
      if ((info & 15) > 3 || info > 31 || total > 256 || total > n) rasterFail("DHT");
      n -= total;
      (info >> 4 ? this.ac : this.dc)[info & 15] = jpegTable(counts, this.take(total), info < 16);
    }
    if (n > 0) rasterFail("DHT");
  }

  quantiser() {
    let n = this.word() - 2;
    if (n < 0) rasterFail("DQT");
    while (n > 0) {
      const info = this.byte(), wide = info >> 4, table = new Int32Array(64);
      if (wide > 1 || (info & 15) > 3 || 64 * (wide + 1) + 1 > n) rasterFail("DQT");
      for (let i = 0; i < 64; i++) table[JPEG_ZIGZAG[i]] = wide ? this.word() : this.byte();
      n -= 64 * (wide + 1) + 1;
      this.quantisers[info & 15] = table;
    }
  }

  scan() {
    const n = this.word(), count = this.byte(), seen = [];
    if (n !== 6 + 2 * count || count < 1 || count > 4 || !this.parts.length) rasterFail("SOS");
    this.scans = count;
    this.sampled = false;
    for (let i = 0; i < count; i++) {
      const id = this.byte(), tables = this.byte(), j = this.parts.findIndex(p => p.id === id);
      if (seen.includes(id) || j < 0) rasterFail("SOS");
      seen.push(id);
      const part = this.parts[j];
      part.dc = tables >> 4;
      part.ac = tables & 15;
      this.order[i] = j;
      if (part.v !== 1 || part.h !== 1) this.sampled = true;
    }
    this.from = this.byte(); this.to = this.byte();
    const bits = this.byte();
    this.high = bits >> 4; this.low = bits & 15;
    if (this.from > 63 || this.to > 63 || this.high > 13 || this.low > 13) rasterFail("SOS");
  }

  // Bits. `hi` and `lo` are the last 64 bits read; `ahead` and `behind` are
  // the same with the next bit first.
  begin() { this.reset(); this.over = 0; this.ended = false; }
  reset() { this.hi = this.lo = this.ahead = this.behind = this.bits = this.run = 0; this.stop = 0; }
  align() {
    const n = 64 - this.bits;
    if (n >= 32) { this.ahead = n === 64 ? this.hi : this.lo << (n - 32); this.behind = n === 64 ? this.lo : 0; }
    else if (n > 0) { this.ahead = this.hi << n | this.lo >>> (32 - n); this.behind = this.lo << n; }
    else { this.ahead = this.hi; this.behind = this.lo; }
  }
  push(byte) { this.hi = this.hi << 8 | this.lo >>> 24; this.lo = this.lo << 8 | byte; this.bits += 8; }
  refill() {
    if (this.bits >= 32) return;
    if (this.stop || this.ended) { this.hi = this.lo; this.lo = 0; this.bits += 32; this.align(); return; }
    if (this.over > 0) { if (this.bits === 0) rasterFail("end of data"); return; }
    const { src, at } = this;
    if (at + 4 <= src.length && src[at] !== 255 && src[at + 1] !== 255 && src[at + 2] !== 255 && src[at + 3] !== 255) {
      this.hi = this.lo;
      this.lo = src[at] << 24 | src[at + 1] << 16 | src[at + 2] << 8 | src[at + 3];
      this.at += 4;
      this.bits += 32;
      this.align();
      return;
    }
    for (let i = 0; i < 4; i++) {
      const byte = src[this.at++] ?? 0;
      // Read one by one, the last byte of the file counts as beyond the data.
      if (this.at >= src.length) this.over++;
      this.push(byte);
      if (byte !== 255) continue;
      let next = src[this.at++] ?? 0;
      while (next === 255) next = src[this.at++] ?? 0;
      if (next === 0) continue;
      this.lo = this.lo >>> 8 | this.hi << 24; this.hi >>>= 8; this.bits -= 8;
      if (this.bits) this.align();
      this.stop = next;
      if (!JPEG_KNOWN.includes(next)) rasterFail("unknown marker");
      if (next === EOI) { this.push(0); this.align(); }
      return;
    }
    this.align();
  }
  drop(n) {
    this.bits = Math.max(0, this.bits - n);
    if (n) { this.ahead = this.ahead << n | this.behind >>> (32 - n); this.behind <<= n; }
  }
  read(n) {
    this.bits = this.bits - n & 255;
    if (n === 0) return 0;
    const ahead = this.ahead;
    this.ahead = ahead << n | this.behind >>> (32 - n);
    this.behind = this.behind << n | ahead >>> (32 - n);
    return this.behind & (1 << n) - 1;
  }
  bit() { const b = this.ahead >>> 31; this.drop(1); return b; }
  signed(n) { const x = this.read(n); return x + ((x - (1 << (n - 1))) >> 31 & (-1 << n) + 1); }
  symbol(table) {
    let symbol = table.look[this.ahead >>> 23], n = symbol >> 9;
    symbol &= 511;
    if (n > 9) {
      symbol = this.ahead >>> 16;
      while (n < 17 && symbol >= table.most[n]) n++;
      if (n === 17) rasterFail("bad code");
      symbol = table.values[(symbol >> (16 - n)) + table.offset[n] & 255];
    }
    if (n > this.bits) rasterFail("no bits left");
    this.drop(n);
    return symbol;
  }
  mean(part, table) {
    this.refill();
    const n = this.symbol(table);
    if (n) part.mean = part.mean + this.signed(n) | 0;
    return part.mean;
  }

  /** One baseline block, dequantised; returns how far the values reach. */
  block(part, dc, ac, block) {
    const { quantiser } = part;
    if (this.bits < 1 && this.stop) rasterFail("no bits left");
    block[0] = Math.imul(this.mean(part, dc), quantiser[0]);
    for (let k = 1; k < 64;) {
      this.refill();
      const fast = ac.fast[this.ahead >>> 23];
      if (fast) {
        k += fast >> 4 & 15;
        const at = JPEG_ZIGZAG[Math.min(k, 63)];
        block[at] = Math.imul(fast >> 8, quantiser[at]);
        this.drop(fast & 15);
        k++;
        continue;
      }
      const symbol = this.symbol(ac), run = symbol >> 4, n = symbol & 15;
      if (n) {
        k += run;
        const at = JPEG_ZIGZAG[k & 63];
        block[at] = Math.imul(this.signed(n), quantiser[at]);
        k++;
      } else if (run !== 15) return k;
      else k += 16;
    }
    return 64;
  }

  /** The next marker, from the bits or by searching the file. */
  nextMarker() {
    if (this.stop) { const m = this.stop; this.stop = 0; return m; }
    while (this.at < this.src.length) {
      if (this.byte() !== 255) continue;
      let m = this.byte();
      while (m === 255) m = this.byte();
      if (m) return m;
    }
    return rasterFail("end of file");
  }
  /** The same, or 0 at the end of the file. */
  findMarker() { try { return this.nextMarker(); } catch { return 0; } }

  restarted() {
    if (this.todo !== 0) return;
    this.refill();
    if (this.restart && !this.stop && !this.ended) this.stop = this.findMarker();
    this.resume();
  }
  resume() {
    this.todo = this.restart;
    if (jpegRestart(this.stop)) { this.reset(); for (const p of this.parts) p.mean = 0; }
  }

  setup() {
    if (this.parts.length === 3 && this.color === "CMYK") this.color = "RGB";
    let across = 1, down = 1;
    this.interleaved = false;
    for (const p of this.parts) {
      across = Math.max(across, p.h); down = Math.max(down, p.v);
      this.columns = Math.ceil(this.width / (8 * across));
      this.rows = Math.ceil(this.height / (8 * down));
      if (across !== 1 || down !== 1) this.interleaved = true;
      p.quantiser = this.quantisers[p.q] ?? rasterFail("missing quantiser");
      p.stride *= this.columns * 8;
    }
    if (this.parts[0].h === 2 || this.parts[0].v === 2) this.parts.forEach((p, i) => { if (i && (p.h !== 1 || p.v !== 1)) p.twice = 2; });
    if (this.motion) JPEG_HUFFMAN.forEach(([counts, values], i) => { (i & 1 ? this.ac : this.dc)[i >> 1] ??= jpegTable(counts, values, !(i & 1)); });
    if (JPEG_COMPONENTS[this.color] > this.parts.length) this.color = this.color === "YCCK" ? "YCbCr" : "bands";
  }
  bands() { return JPEG_COMPONENTS[this.color] ?? this.parts.length; }
  single() {
    // A gray file has nothing to share its samples with.
    this.across = this.down = 1;
    this.interleaved = false;
    const [p] = this.parts;
    p.h = p.v = 1;
    p.stride = Math.ceil(this.width / 8) * 8;
  }
  upsampling() {
    if (this.across === 1 && this.down === 1) return;
    for (const p of this.parts) {
      const h = p.across = Math.floor(this.across / p.h), v = p.down = Math.floor(this.down / p.v);
      p.ratio = h === 1 && v === 1 ? "none" : h === 2 && v === 1 ? "h" : h === 1 && v === 2 ? "v" : h === 2 && v === 2 ? "hv" : "any";
      p.row = new Int16Array(p.stride * p.v);
      p.above = new Int16Array(p.stride * p.v);
      p.first = new Int16Array(p.v * p.stride * h * v).fill(128);
      p.up = new Int16Array(p.stride * h * v * p.twice * 8);
    }
  }

  decode() {
    this.setup();
    this.pixels = new Uint8Array(this.width * this.height * (this.gray ? 1 : 3));
    this.written = 0;
    this.begin();
    if (this.progressive) this.decodeProgressive(); else this.decodeBaseline();
    if (!this.gray) return this.pixels;
    const out = new Uint8Array(this.pixels.length * 3);
    this.pixels.forEach((v, i) => out.fill(v, 3 * i, 3 * i + 3));
    return out;
  }

  decodeBaseline() {
    const { parts } = this;
    for (const p of parts) if (!this.dc[p.dc] || !this.ac[p.ac]) rasterFail("missing Huffman table");
    let columns = Math.ceil(this.width / 8), rows = Math.ceil(this.height / 8);
    if (this.interleaved && this.color !== "Luma") { this.upsampling(); columns = this.columns; rows = this.rows; }
    if (this.interleaved && this.color === "Luma") this.single();
    for (const p of parts) p.raw = new Int16Array(p.stride * p.v * 8);
    const together = this.scans === parts.length, whole = together ? undefined : parts.map(p => new Int16Array(columns * p.v * p.h * rows * 64));
    const grey = () => this.pixels.fill(128, this.written);
    scans: for (;;) {
      for (let i = 0; i < rows; i++) {
        if (this.over > 0) { grey(); break; }
        const end = this.decodeRow(columns, i, whole);
        if (together) this.finishRow(i, rows);
        if (end === "end") { grey(); return; }
        if (end === "scan") { if (together) return; continue scans; }
        if (end) { if (this.nextScan(end)) continue scans; break; }
      }
      break;
    }
    if (together) return;
    for (let i = 0; i < this.rows; i++) {
      parts.forEach((p, k) => {
        const step = Math.floor(whole[k].length / this.rows);
        p.raw.set(whole[k].subarray(i * step, (i + 1) * step));
      });
      this.finishRow(i, this.rows);
    }
  }

  /** One row of units; returns undefined, "end", "scan" or a marker. */
  decodeRow(columns, row, whole) {
    const order = this.order.slice(0, this.scans), { parts } = this, block = new Int32Array(64);
    if (whole) {
      columns = Math.floor((this.width * parts[order[0]].h + this.across * 8 - 1) / (this.across * 8));
      if (order.length > 1) columns = Math.min(columns, ...order.map(k => parts[k].stride / 8));
    }
    for (let j = 0; j < columns; j++) {
      for (const k of order) {
        const p = parts[k], dc = this.dc[p.dc & 3], ac = this.ac[p.ac & 3];
        if (!dc || !ac) rasterFail("missing Huffman table");
        const out = whole ? whole[k] : p.raw, base = whole ? row * p.stride * 8 * p.v : 0;
        if (whole && base >= out.length) rasterFail("row");
        const down = whole ? 1 : p.v, across = whole ? 1 : p.h;
        for (let v = 0; v < down; v++) for (let h = 0; h < across; h++) {
          block.fill(0);
          let reach;
          try { reach = this.block(p, dc, ac, block); } catch (e) { if (e instanceof RasterError) return "end"; throw e; }
          const at = base + p.stride * v * 8 + (j * across + h) * 8;
          if (reach <= 1 || (reach > 10 && block.every((x, i) => i === 0 || x === 0))) jpegFlat(block[0], out, at, p.stride);
          else jpegInverse(block, out, at, p.stride);
        }
      }
      this.todo--;
      if (this.todo === 0) { this.restarted(); continue; }
      if (this.stop && this.bits === 0) break;
    }
    const m = this.stop;
    if (m === 0) return undefined;
    if (m === EOI) { this.stop = 0; this.ended = true; return undefined; }
    if (jpegRestart(m)) { if (this.todo === 0) this.resume(); return undefined; }
    if (m !== SOS && jpegBetween(m)) { this.stop = 0; return m; }
    this.marker(m);
    this.reset();
    return m === SOS ? "scan" : "end";
  }

  nextScan(first) {
    this.marker(first);
    this.reset();
    for (let i = 0; i < 64; i++) {
      const m = this.nextMarker();
      if (m === EOI) { this.ended = true; return false; }
      if (m === SOS || jpegBetween(m)) this.marker(m);
      else { const n = this.word(); if (n >= 2) this.at += n - 2; }
      if (m === SOS) { this.reset(); return true; }
    }
    return rasterFail("too many markers");
  }

  decodeProgressive() {
    if (this.color === "Luma" && this.interleaved) this.single();
    if (this.interleaved) this.upsampling();
    const columns = this.interleaved ? this.columns : Math.ceil(this.width / 8), rows = this.interleaved ? this.rows : Math.ceil(this.height / 8);
    const whole = this.parts.map((p, i) => new Int16Array(i < this.bands() ? columns * 64 * p.v * p.h * rows : 0));
    const scan = () => { try { this.decodeScan(whole); return true; } catch (e) { if (e instanceof RasterError) return false; throw e; } };
    if (scan()) {
      let m = this.stop, scans = 1;
      this.stop = 0;
      if (!m) rasterFail("missing marker");
      while (m !== EOI) {
        if (m === SOS) {
          this.scan();
          if (!scan()) break;
          m = this.findMarker();
          if (!m) break;
          if (++scans > 100) rasterFail("too many scans");
          this.reset();
          continue;
        }
        if (jpegRestart(m)) this.resume(); else this.marker(m);
        m = this.findMarker();
        if (!m) break;
      }
    }
    const block = new Int32Array(64);
    for (const p of this.parts) p.raw = new Int16Array(p.stride * p.v * 8);
    for (let i = 0; i < rows; i++) {
      this.parts.forEach((p, k) => {
        const step = Math.floor(whole[k].length / rows);
        for (let v = 0; v < p.v; v++) for (let j = 0; j < p.stride / 8; j++) {
          const start = 64 * j + v * 8 * p.stride;
          if (start + 64 > step) rasterFail("block");
          let flat = true;
          for (let n = 0; n < 64; n++) { block[n] = Math.imul(whole[k][i * step + start + n], p.quantiser[n]); if (n && block[n]) flat = false; }
          const at = v * 8 * p.stride + 8 * j;
          if (flat) jpegFlat(block[0], p.raw, at, p.stride); else jpegInverse(block, p.raw, at, p.stride);
        }
      });
      this.finishRow(i, rows);
    }
  }

  decodeScan(whole) {
    this.reset();
    for (const p of this.parts) p.mean = 0;
    this.todo = this.restart || Infinity;
    if (this.scans > this.bands()) rasterFail("too many components");
    const bit = 1 << this.low, tick = () => { this.todo--; this.restarted(); };
    const meanBit = (out, at) => {
      if (this.bits < 1) { this.refill(); if (this.bits < 1) rasterFail("no bits left"); }
      if (this.bit()) out[at] += bit;
    };
    if (this.scans > 1) {
      if (this.to !== 0) rasterFail("spectral selection");
      const order = this.order.slice(0, this.scans);
      for (const k of order) if (!this.dc[this.parts[k].dc]) rasterFail("missing Huffman table");
      for (let i = 0; i < this.rows; i++) for (let j = 0; j < this.columns; j++) {
        for (const k of order) {
          const p = this.parts[k], out = whole[k], dc = this.dc[p.dc];
          for (let v = 0; v < p.v; v++) for (let h = 0; h < p.h; h++) {
            const at = 64 * (j * p.h + h + Math.floor((i * p.v + v) * p.stride / 8));
            if (at >= out.length) rasterFail("block");
            if (this.high === 0) out[at] = Math.imul(this.mean(p, dc), bit); else meanBit(out, at);
          }
        }
        tick();
      }
      return;
    }
    if (this.to !== 0 && this.from === 0) rasterFail("spectral selection");
    const k = this.order[0], p = this.parts[k], out = whole[k];
    const columns = Math.ceil(this.width * p.h / (this.across * 8)), rows = Math.ceil(this.height * p.v / (this.down * 8));
    for (let i = 0; i < rows; i++) for (let j = 0; j < columns; j++) {
      if (this.from !== 0 && this.high === 0 && this.run > 0) { this.run--; tick(); continue; }
      const at = 64 * (j + i * (p.stride / 8));
      if (at + 64 > out.length) rasterFail("block");
      if (this.from === 0) {
        const dc = this.dc[p.dc & 3] ?? rasterFail("missing Huffman table");
        if (this.high === 0) out[at] = Math.imul(this.mean(p, dc), bit); else meanBit(out, at);
      } else {
        const ac = this.ac[p.ac] ?? rasterFail("missing Huffman table");
        if (this.high === 0) this.first(ac, out, at, bit); else this.refine(ac, out, at, bit);
      }
      tick();
    }
  }

  first(ac, out, at, bit) {
    let k = this.from;
    // A damaged range from > to still reads one code.
    do {
      this.refill();
      const fast = ac.fast[this.ahead >>> 23];
      if (fast) {
        k += fast >> 4 & 15;
        out[at + JPEG_ZIGZAG[Math.min(k, 63)]] = Math.imul(fast >> 8, bit);
        this.drop(fast & 15);
        k++;
        continue;
      }
      const symbol = this.symbol(ac), run = symbol >> 4, n = symbol & 15;
      if (n) {
        k += run;
        out[at + JPEG_ZIGZAG[k & 63]] = Math.imul(this.signed(n), bit);
        k++;
      } else if (run !== 15) { this.run = (1 << run) + this.read(run) - 1; return; }
      else k += 16;
    } while (k <= this.to);
  }

  refine(ac, out, at, bit) {
    let k = this.from;
    const grow = i => { out[i] += out[i] >= 0 ? bit : -bit; };
    if (this.run === 0) do {
      this.refill();
      const symbol = this.symbol(ac);
      let run = symbol >> 4, value = 0;
      if (symbol & 15) value = this.bit() ? bit : -bit;
      else if (run !== 15) { this.run = (1 << run) + this.read(run); break; }
      while (k <= this.to) {
        const i = at + JPEG_ZIGZAG[k & 63];
        if (out[i] !== 0) {
          if (this.bits < 1) { this.refill(); if (this.bits < 1 && this.stop) rasterFail("no bits left"); }
          if (this.bit() && (out[i] & bit) === 0) grow(i);
        } else if (--run < 0) break;
        if (k === this.to) break;
        k++;
      }
      if (value) out[at + JPEG_ZIGZAG[k & 63]] = value;
      k++;
    } while (k <= this.to);
    if (this.run === 0) return;
    let any = false;
    for (let i = 1; i < 64; i++) if (out[at + i]) { any = true; break; }
    if (any) {
      this.refill();
      for (; k <= this.to; k++) {
        const i = at + JPEG_ZIGZAG[k & 63];
        if (out[i] !== 0 && this.bit() && (out[i] & bit) === 0) grow(i);
        if (this.bits < 1) this.refill();
      }
    }
    this.run--;
  }

  upsample(p, i, rows, vertical) {
    const { stride, raw } = p, line = n => raw.subarray(n * stride, (n + 1) * stride);
    if (p.ratio === "v" || p.ratio === "hv") {
      const size = stride * p.across * p.down, count = raw.length / stride, scratch = new Int16Array(stride);
      if (p.v !== 1) rasterFail("component dimensions");
      const grow = (row, near, far, out, at) => {
        if (p.ratio === "v") { jpegUpV(row, near, out, at); jpegUpV(row, far, out, at + stride); return; }
        jpegUpV(row, near, scratch, 0); jpegUpH(scratch, out, at);
        jpegUpV(row, far, scratch, 0); jpegUpH(scratch, out, at + 2 * stride);
      };
      if (i > 0) grow(p.row, p.above, line(0), p.first, 0);
      for (let n = 0; n < count; n++) {
        const last = n === count - 1;
        if (last && i !== rows - 1) { p.above.set(line(n - 1)); p.row.set(line(n)); break; }
        const near = n ? line(n - 1) : i ? p.row : line(0);
        grow(line(n), near, line(last ? n : n + 1), p.up, n * size);
      }
    } else if (p.ratio === "h") {
      if (p.up.length !== 2 * raw.length) { const up = new Int16Array(2 * raw.length); up.set(p.up.subarray(0, up.length)); p.up = up; }
      if (vertical) p.first.set(p.up.subarray(p.up.length - p.first.length));
      for (let n = 0; n * stride < raw.length; n++) jpegUpH(line(n), p.up, 2 * n * stride);
    } else if (p.ratio === "any") {
      const wide = stride * p.across;
      for (let n = 0; n * stride < raw.length && (n + 1) * wide * p.down <= p.up.length; n++) for (let v = 0; v < p.down; v++)
        for (let x = 0; x < stride; x++) p.up.fill(raw[n * stride + x], (n * p.down + v) * wide + x * p.across, (n * p.down + v) * wide + (x + 1) * p.across);
    }
  }

  /** Turns the samples of one row of units into pixels. */
  finishRow(i, rows) {
    const { parts } = this;
    if (!this.interleaved || this.gray) {
      this.convert(8 * (this.across > 2 || this.down > 2 ? this.down : 1), parts.map(p => p.raw));
      return;
    }
    // Lines beside the next row of units wait for it.
    const vertical = parts.some(p => p.ratio === "hv" || p.ratio === "v");
    for (const p of parts) this.upsample(p, i, rows, vertical);
    if (vertical) {
      if (i > 0) this.convert(this.down, parts.map(p => p.first));
      for (const p of parts) if (p.ratio !== "h") {
        if (p.first.length > p.raw.length) rasterFail("component dimensions");
        p.first.set(p.raw.subarray(p.raw.length - p.first.length));
      }
    }
    this.convert((vertical && i !== rows - 1 ? 7 : 8) * this.down, parts.map(p => p.ratio === "none" ? p.raw : p.up));
  }

  convert(lines, samples) {
    const { width, pixels, color, gray } = this, unit = 8 * this.across, padded = Math.ceil(width / unit) * unit;
    const size = width * (gray ? 1 : 3), used = gray ? 1 : samples.length;
    const clamp = v => v < 0 ? 0 : v > 255 ? 255 : v;
    const scale = (a, b) => { const t = a * b + 128; return t + (t >> 8) >> 8; };
    for (let n = 0; n < lines && this.written + size <= pixels.length; n++, this.written += size) {
      const from = n * padded, [y, cb, cr, k] = samples;
      for (let j = 0; j < used; j++) if (samples[j].length < from + padded) rasterFail("missing samples");
      if (gray) {
        if (color !== "Luma" && color !== "YCbCr") rasterFail("color");
        for (let x = 0; x < width; x++) pixels[this.written + x] = y[from + x];
        continue;
      }
      if (color === "bands") {
        if (used !== 2) rasterFail("color");
        for (let x = 0; x < width; x++) { pixels[this.written + 2 * x] = y[from + x]; pixels[this.written + 2 * x + 1] = cb[from + x]; }
        continue;
      }
      if (used < 3) continue;
      for (let x = 0, to = this.written; x < width; x++, to += 3) {
        const at = from + x;
        let r = y[at], g = cb[at], b = cr[at];
        if (color === "YCbCr" || color === "YCCK") {
          const base = r * 16384 + 8191, v = g - 128, u = b - 128;
          r = clamp((base + u * 22970) >> 14);
          g = clamp((base - u * 11700 - v * 5638) >> 14);
          b = clamp((base + v * 29032) >> 14);
        }
        if (color === "YCCK") { r = scale(255 - r, k[at]); g = scale(255 - g, k[at]); b = scale(255 - b, k[at]); }
        if (color === "CMYK") { r = scale(r, k[at]); g = scale(g, k[at]); b = scale(b, k[at]); }
        pixels[to] = r; pixels[to + 1] = g; pixels[to + 2] = b;
      }
    }
  }
}

function rasterOp(name, args) {
  try {
    if (name === "Raster.decode") return variant("Ok", [variant("@tuple", rasterDecode(rasterBytes(args[0])))]);
    const w = rasterDimension(args[0]), h = rasterDimension(args[1]);
    rasterSize(w, h);
    const rgb = rasterBytes(args[2]);
    if (rgb.length < 3 * w * h) rasterFail("incomplete RGB data");
    if (rgb.length > 3 * w * h) rasterFail("unexpected RGB length");
    return variant("Ok", [name === "Raster.png" ? pngEncode(w, h, rgb) : jpegEncode(w, h, rgb)]);
  } catch (e) {
    if (e instanceof RasterError) return variant("Err", [e.message]);
    throw e;
  }
}

export { rasterOp };
import {
  COMP_CL_ORDER, COMP_DIST_BASE, COMP_DIST_EXTRA, COMP_FIXED_DIST, COMP_FIXED_LIT, COMP_LEN_BASE,
  COMP_LEN_EXTRA, COMP_LEN_SYM, CompBits, CompressError, compBuildTree, compCodes, compCrc32,
  compReadBytes,
} from "../javascript/compress.mjs";
import { variant } from "./values.mjs";
