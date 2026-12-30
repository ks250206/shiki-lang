// Zstandard for std.compress, as ruzstd 0.9.1 reads and writes it: the encoder
// gives the bytes of its Fastest level, and the decoder takes what it takes
// (one frame, no dictionary, the checksum read but not verified).
const ZSTD_BLOCK = 1 << 17, ZSTD_WINDOW = 1 << 27;
const ZSTD_LL = [[], []], ZSTD_ML = [[], []];
{
  const fill = ([base, extra], first, bits) => { for (const b of bits) { base.push(first); extra.push(b); first += 2 ** b; } };
  fill(ZSTD_LL, 0, [...Array(16).fill(0), 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
  fill(ZSTD_ML, 3, [...Array(32).fill(0), 1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
}
const ZSTD_LL_DEFAULT = [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const ZSTD_ML_DEFAULT = [1, 4, 3, 2, 2, 2, 2, 2, 2, ...Array(37).fill(1), -1, -1, -1, -1, -1, -1, -1];
const ZSTD_OF_DEFAULT = [1, 1, 1, 1, 1, 1, 2, 2, 2, ...Array(15).fill(1), -1, -1, -1, -1, -1];
const zstdLog = x => 31 - Math.clz32(x);
const zstdStep = (p, size) => (p + (size >> 1) + (size >> 3) + 3) & (size - 1);
const zstdBad = () => compFail("invalid compressed data");

// --- Decoder ---

/** Reads a bit stream from its end; bits before its start are zero. */
class ZstdBack {
  constructor(bytes) {
    this.bytes = bytes;
    this.left = bytes.length * 8;
    let skipped = 0;
    while (this.get(1) === 0) if (++skipped > 7) zstdBad();
  }
  get(n) {
    let value = 0;
    for (let at = this.left, need = n; need > 0;) {
      const low = at - 1 & 7, take = Math.min(need, low + 1);
      const byte = at > 0 ? this.bytes[at - 1 >> 3] : 0;
      value = value * 2 ** take + (byte >> low + 1 - take & (1 << take) - 1);
      at -= take; need -= take;
    }
    this.left -= n;
    return value;
  }
}

function zstdFseTable(probs, log, symbols) {
  if (probs.length > symbols) zstdBad();
  const size = 1 << log, table = { log, symbol: new Uint8Array(size), bits: new Uint8Array(size), base: new Uint16Array(size) };
  let high = size, at = 0;
  probs.forEach((p, s) => { if (p === -1) { table.symbol[--high] = s; table.bits[high] = log; } });
  probs.forEach((p, s) => {
    for (let k = 0; k < p; k++) {
      table.symbol[at] = s;
      do at = zstdStep(at, size); while (at >= high);
    }
  });
  const next = probs.map(p => p);
  for (let i = 0; i < high; i++) {
    const n = next[table.symbol[i]]++, bits = log - zstdLog(n);
    table.bits[i] = bits; table.base[i] = (n << bits) - size;
  }
  return table;
}

/** An FSE table description at the start of `src`: [table, bytes used]. */
function zstdReadFse(src, limit, symbols) {
  let at = 0;
  const get = n => {
    if (src.length * 8 - at < n) zstdBad();
    let v = 0;
    for (let i = 0; i < n; i++, at++) v |= (src[at >> 3] >> (at & 7) & 1) << i;
    return v;
  };
  const log = 5 + get(4), probs = [];
  if (log > limit) zstdBad();
  for (let left = 1 << log; left > 0;) {
    const most = left + 1, bits = zstdLog(most) + 1, low = (1 << bits) - 1 - most, mask = (1 << bits - 1) - 1;
    let value = get(bits);
    if ((value & mask) < low) { at--; value &= mask; } else if (value > mask) value -= low;
    probs.push(value - 1);
    if (value === 1) {
      let skip;
      do { skip = get(2); for (let i = 0; i < skip; i++) probs.push(0); } while (skip === 3);
    } else left -= Math.abs(value - 1);
  }
  return [zstdFseTable(probs, log, symbols), at + 7 >> 3];
}

/** A Huffman table description at the start of `src`: [table, bytes used]. */
function zstdReadHuffman(src) {
  if (!src.length) zstdBad();
  const head = src[0], weights = [];
  let used;
  if (head < 128) {
    if (head > src.length - 1) zstdBad();
    const [table, size] = zstdReadFse(src.subarray(1), 6, 256);
    if (size > head) zstdBad();
    const bits = new ZstdBack(src.subarray(1 + size, 1 + head)), states = [bits.get(table.log), bits.get(table.log)];
    for (let turn = 0; ; turn ^= 1) {
      const s = states[turn];
      weights.push(table.symbol[s]);
      states[turn] = table.base[s] + bits.get(table.bits[s]);
      if (bits.left < 0) { weights.push(table.symbol[states[turn ^ 1]]); break; }
      if (turn && weights.length > 255) zstdBad();
    }
    used = 1 + head;
  } else {
    const n = head - 127;
    used = 1 + (n + 1 >> 1);
    if (src.length < used) zstdBad();
    for (let i = 0; i < n; i++) weights.push(i & 1 ? src[1 + (i >> 1)] & 15 : src[1 + (i >> 1)] >> 4);
  }
  let sum = 0;
  for (const w of weights) { if (w > 11) zstdBad(); if (w) sum += 1 << w - 1; }
  if (!sum) zstdBad();
  const most = zstdLog(sum) + 1, rest = (1 << most) - sum;
  if (rest & rest - 1 || most > 11) zstdBad();
  weights.push(zstdLog(rest) + 1);
  const table = { bits: most, symbol: new Uint8Array(1 << most), length: new Uint8Array(1 << most) };
  let at = 0;
  for (let w = 1; w <= most; w++) weights.forEach((x, s) => {
    if (x !== w) return;
    const span = 1 << w - 1;
    table.symbol.fill(s, at, at + span); table.length.fill(most + 1 - w, at, at + span);
    at += span;
  });
  return [table, used];
}

function zstdLiterals(raw, state) {
  if (!raw.length) zstdBad();
  const kind = raw[0] & 3, format = raw[0] >> 2 & 3;
  if (kind < 2) {
    const head = [1, 2, 1, 3][format];
    if (raw.length < head) zstdBad();
    const size = head === 1 ? raw[0] >> 3 : (raw[0] >> 4) + (raw[1] << 4) + (head === 3 ? raw[2] << 12 : 0);
    const used = head + (kind ? 1 : size);
    if (raw.length < used) zstdBad();
    return [kind ? new Uint8Array(size).fill(raw[head]) : raw.subarray(head, used), used];
  }
  const head = [3, 3, 4, 5][format], bits = [10, 10, 14, 18][format];
  if (raw.length < head) zstdBad();
  let packed = 0;
  for (let i = head; i-- > 0;) packed = packed * 256 + raw[i];
  packed = Math.floor(packed / 16);
  const size = packed % 2 ** bits, used = head + Math.floor(packed / 2 ** bits);
  if (raw.length < used) zstdBad();
  let src = raw.subarray(head, used);
  if (kind === 2) {
    const [table, n] = zstdReadHuffman(src);
    state.huffman = table; src = src.subarray(n);
  } else if (!state.huffman) zstdBad();
  const table = state.huffman, streams = [];
  if (format) {
    if (src.length < 6) zstdBad();
    const a = src[0] + (src[1] << 8), b = a + src[2] + (src[3] << 8), c = b + src[4] + (src[5] << 8);
    src = src.subarray(6);
    if (src.length < c) zstdBad();
    streams.push(src.subarray(0, a), src.subarray(a, b), src.subarray(b, c), src.subarray(c));
  } else streams.push(src);
  const out = new Uint8Array(size), mask = (1 << table.bits) - 1;
  let at = 0;
  for (const stream of streams) {
    const reader = new ZstdBack(stream);
    let s = reader.get(table.bits);
    while (reader.left > -table.bits) {
      if (at === size) zstdBad();
      out[at++] = table.symbol[s];
      const n = table.length[s];
      s = s << n & mask | reader.get(n);
    }
    if (format && reader.left !== -table.bits) zstdBad();
  }
  if (at !== size) zstdBad();
  return [out, used];
}

function zstdSequences(raw, state) {
  if (!raw.length) zstdBad();
  let count = raw[0], at = 1;
  if (count === 255) { count = raw[1] + (raw[2] << 8) + 0x7f00; at = 3; }
  else if (count > 127) { count = (count - 128 << 8) + raw[1]; at = 2; }
  if (raw.length < at + (count === 0 ? 0 : 1)) zstdBad();
  if (count === 0) { if (raw.length > at) zstdBad(); return []; }
  const modes = raw[at++];
  const pick = (slot, mode, most, log, defaults, defaultLog) => {
    if (mode === 0) state[slot] = zstdFseTable(defaults, defaultLog, most + 1);
    else if (mode === 1) {
      if (at >= raw.length || raw[at] > most) zstdBad();
      state[slot] = { log: 0, symbol: [raw[at++]], bits: [0], base: [0] };
    } else if (mode === 2) {
      const [table, used] = zstdReadFse(raw.subarray(at), log, most + 1);
      state[slot] = table; at += used;
    } else if (!state[slot]) zstdBad();
    return state[slot];
  };
  const ll = pick("ll", modes >> 6, 35, 9, ZSTD_LL_DEFAULT, 6);
  const of = pick("of", modes >> 4 & 3, 31, 8, ZSTD_OF_DEFAULT, 5);
  const ml = pick("ml", modes >> 2 & 3, 52, 9, ZSTD_ML_DEFAULT, 6);
  const bits = new ZstdBack(raw.subarray(at)), out = [];
  let l = bits.get(ll.log), o = bits.get(of.log), m = bits.get(ml.log);
  for (let i = 1; i <= count; i++) {
    const code = of.symbol[o], offset = 2 ** code + bits.get(code), mc = ml.symbol[m], lc = ll.symbol[l];
    const match = ZSTD_ML[0][mc] + bits.get(ZSTD_ML[1][mc]);
    out.push(ZSTD_LL[0][lc] + bits.get(ZSTD_LL[1][lc]), match, offset);
    if (i < count) {
      l = ll.base[l] + bits.get(ll.bits[l]); m = ml.base[m] + bits.get(ml.bits[m]); o = of.base[o] + bits.get(of.bits[o]);
    }
    if (bits.left < 0) zstdBad();
  }
  if (bits.left > 0) zstdBad();
  return out;
}

function zstdDecompress(src, limit) {
  let at = 0;
  const take = n => { if (src.length - at < n) zstdBad(); at += n; return src.subarray(at - n, at); };
  const number = bytes => bytes.reduceRight((n, b) => n * 256 + b, 0);
  if (number(take(4)) !== 0xfd2fb528) zstdBad();
  const flags = take(1)[0], single = flags >> 5 & 1;
  let window = 0;
  if (!single) { const w = take(1)[0]; window = 2 ** (10 + (w >> 3)); window += window / 8 * (w & 7); }
  if (number(take([0, 1, 2, 4][flags & 3])) !== 0) zstdBad();
  const sized = [single, 2, 4, 8][flags >> 6], content = number(take(sized)) + (sized === 2 ? 256 : 0);
  if (single) window = content;
  if (window > ZSTD_WINDOW) zstdBad();
  const most = Math.min(window, ZSTD_BLOCK), state = {}, history = [1, 4, 8];
  // `size` counts every decoded byte, but only the first `limit` are kept: the
  // rest of the frame can still be invalid, which is another error than being
  // too long, and no check depends on the bytes themselves.
  let out = new Uint8Array(Math.min(limit, Math.max(1024, src.length * 4))), size = 0;
  // The end of the next n bytes within the limit, with room for them.
  const room = n => {
    const end = Math.min(size + n, limit);
    if (end > out.length) {
      const wider = new Uint8Array(Math.min(limit, Math.max(end, out.length * 2)));
      wider.set(out.subarray(0, Math.min(size, limit)));
      out = wider;
    }
    return end;
  };
  const put = bytes => {
    const end = room(bytes.length);
    if (end > size) out.set(bytes.subarray(0, end - size), size);
    size += bytes.length;
  };
  for (let last = 0; !last;) {
    const head = number(take(3)), length = head >> 3, kept = size - Math.min(size, window);
    last = head & 1;
    const kind = head >> 1 & 3;
    if (kind === 3 || length > ZSTD_BLOCK || kind < 2 && length > most) zstdBad();
    if (kind === 0) put(take(length));
    else if (kind === 1) {
      const end = room(length), byte = take(1)[0];
      if (end > size) out.fill(byte, size, end);
      size += length;
    }
    else {
      const raw = take(length), [literals, used] = zstdLiterals(raw, state), sequences = zstdSequences(raw.subarray(used), state);
      let lit = 0, made = 0;
      for (let i = 0; i < sequences.length; i += 3) {
        const ll = sequences[i], ml = sequences[i + 1], code = sequences[i + 2];
        if (lit + ll > literals.length) zstdBad();
        put(literals.subarray(lit, lit + ll));
        lit += ll;
        const pick = ll ? code - 1 : code, offset = code > 3 ? code - 3 : pick < 3 ? history[pick] : history[0] - 1;
        if (offset <= 0) zstdBad();
        if (code > 3 || pick > 1) history[2] = history[1];
        if (code > 3 || pick > 0) { history[1] = history[0]; history[0] = offset; }
        if (offset > size - kept) zstdBad();
        const end = room(ml);
        for (let k = size; k < end; k++) out[k] = out[k - offset];
        size += ml;
        made += ll + ml;
        if (made > most) zstdBad();
      }
      put(literals.subarray(lit));
    }
    if (last && flags & 4) take(4);
    if (size - (last ? 0 : window) > limit) compFail("decompressed data exceeds limit");
  }
  if (at < src.length) compFail("trailing compressed data");
  return out.slice(0, size);
}

// --- Encoder ---

/** Index of the last largest (or the first smallest) entry that passes `ok`. */
const zstdMax = (list, ok = () => true) => list.reduce((best, x, i) => ok(x) && (best < 0 || x >= list[best]) ? i : best, -1);
const zstdMin = (list, ok) => list.reduce((best, x, i) => ok(x) && (best < 0 || x < list[best]) ? i : best, -1);

function zstdFseEncoder(data, limit) {
  const probs = [];
  for (const s of data) { while (probs.length <= s) probs.push(0); probs[s]++; }
  const least = probs.reduce((m, x) => x && (!m || x < m) ? x : m, 0) - 1;
  for (let i = 0; i < probs.length; i++) if (probs[i]) probs[i] -= least;
  const top = Math.max(...probs);
  if (top > probs.length) {
    const by = Math.floor(top / probs.length);
    for (let i = 0; i < probs.length; i++) if (probs[i]) probs[i] = Math.max(1, Math.floor(probs[i] / by));
  }
  const sum = probs.reduce((x, y) => x + y, 0), log = Math.min(limit, Math.max(5, zstdLog(sum) + 1)), size = 1 << log;
  if (sum < size) probs[zstdMax(probs)] += size - sum;
  else for (let over = sum - size; over > 0;) {
    const i = zstdMin(probs, x => x > 1), by = Math.min(probs[i] - 1, over);
    probs[i] -= by; over -= by;
  }
  const first = zstdMax(probs), extra = probs[first] - (size >> 1);
  if (extra > 0) {
    probs[first] -= extra;
    const most = probs[first], second = Math.max(...probs.filter(x => x !== most));
    probs[probs.indexOf(second)] += extra;
  }
  let at = 0;
  const states = probs.map(p => {
    const list = [];
    for (let k = 0; k < p; k++) { list.push({ index: at, bits: 0, base: 0 }); at = zstdStep(at, size); }
    list.sort((x, y) => x.index - y.index);
    const round = p ? zstdLog(p) + (p & p - 1 ? 1 : 0) : 0, double = (1 << round) - p, bits = log - round;
    let base = ((p - double) << bits) % size;
    list.forEach((state, i) => {
      state.bits = bits + (i < double ? 1 : 0); state.base = base;
      base += 1 << state.bits;
      if (i < double) base %= size;
    });
    return list.sort((x, y) => x.base - y.base);
  });
  return { probs, log, states };
}

function zstdNext(out, table, symbol, state) {
  const list = table.states[symbol];
  let i = Math.floor(state.index * list.length / (1 << table.log));
  while (state.index < list[i].base || state.index >= list[i].base + (1 << list[i].bits)) i++;
  out.put(state.index - list[i].base, list[i].bits);
  return list[i];
}

function zstdWriteFse(out, { probs, log }) {
  out.put(log - 5, 4);
  for (let left = 1 << log, i = 0; left > 0;) {
    const most = left + 1, bits = zstdLog(most) + 1, low = (1 << bits) - 1 - most, mask = (1 << bits - 1) - 1;
    const prob = probs[i++], value = prob + 1;
    if (value < low) out.put(value, bits - 1); else out.put(value > mask ? value + low : value, bits);
    left -= prob;
    if (!prob) {
      let zeros = 0;
      while (probs[i] === 0) { i++; if (++zeros === 3) { out.put(3, 2); zeros = 0; } }
      out.put(zeros, 2);
    }
  }
  out.align();
}

const zstdEnd = out => out.put(1, 8 - out.count);

function zstdWeights(n) {
  const weights = [1, 1];
  for (let target = 1, counter = 2; weights.length < n; counter++) {
    let add = 2 ** (counter - target);
    if (add > n - weights.length) { target = counter; add = 1; }
    while (add-- > 0) weights.push(target);
  }
  const over = zstdLog(weights.reduce((s, w) => s + 2 ** w, 0)) - (zstdLog(n) + 2);
  if (over >= 0) {
    const least = over + 1;
    let added = 0;
    for (let i = 0; i < n; i++) for (; weights[i] < least; weights[i]++) added += 2 ** weights[i];
    while (added > 0) {
      let at = 0, weight = 0;
      for (let i = 0; i < n && 2 ** (weights[i] - 1) <= added; i++) if (weights[i] > weight) { weight = weights[i]; at = i; }
      added -= 2 ** (weight - 1); weights[at]--;
    }
    const offset = weights[0] - 1;
    if (offset > 0) for (let i = 0; i < n; i++) weights[i] -= offset;
  }
  return weights;
}

function zstdHuffman(data) {
  const counts = [];
  for (const s of data) { while (counts.length <= s) counts.push(0); counts[s]++; }
  const order = counts.map((_, i) => i).filter(i => counts[i]).sort((x, y) => counts[x] - counts[y] || x - y);
  const given = zstdWeights(order.length), weights = counts.map(() => 0);
  order.forEach((s, i) => { weights[s] = given[i]; });
  const most = zstdLog(weights.reduce((s, w) => s + (w ? 2 ** (w - 1) : 0), 0)), codes = counts.map(() => 0);
  let code = 0;
  for (let w = 1; w <= most + 1; w++) { code >>= 1; weights.forEach((x, s) => { if (x === w) codes[s] = code++; }); }
  return { weights, codes, sizes: weights.map(w => w ? most + 1 - w : 0) };
}

function zstdHuffmanTable(out, table) {
  const most = Math.max(...table.sizes), weights = table.sizes.slice(0, -1).map(n => n ? most - n + 1 : 0), n = weights.length;
  if (n <= 16) {
    out.byte(n + 127);
    for (let i = 0; i < n; i += 2) out.byte(weights[i] << 4 | (weights[i + 1] ?? 0));
    return;
  }
  const at = out.length;
  out.byte(0);
  const fse = zstdFseEncoder(weights, 6);
  zstdWriteFse(out, fse);
  const states = [fse.states[weights[n - 1]][0], fse.states[weights[n - 2]][0]];
  for (let i = n - 3, turn = 0; i >= 0; i--, turn ^= 1) states[turn] = zstdNext(out, fse, weights[i], states[turn]);
  if (n & 1) states.reverse();
  out.put(states[0].index, fse.log); out.put(states[1].index, fse.log);
  zstdEnd(out);
  out.bytes[at] = out.length - at - 1;
}

function zstdPutLiterals(out, literals, state) {
  const n = literals.length;
  if (n > 1024) {
    const fresh = zstdHuffman(literals), old = state.huffman;
    let table = fresh;
    if (old && fresh.sizes.length <= old.sizes.length && fresh.sizes.every((b, i) => !b || old.sizes[i]) &&
      fresh.sizes.reduce((s, b, i) => s + Math.abs(b - old.sizes[i]), 0) <= 5) table = old;
    const start = out.length, bits = n < 16384 ? 14 : 18, head = bits === 14 ? 4 : 5;
    for (let i = 0; i < head; i++) out.byte(0);
    if (table === fresh) zstdHuffmanTable(out, table);
    const jump = out.length, part = Math.ceil(n / 4);
    for (let i = 0; i < 6; i++) out.byte(0);
    for (let k = 0; k < 4; k++) {
      const from = out.length;
      for (let i = Math.min(n, (k + 1) * part); i-- > k * part;) out.put(table.codes[literals[i]], table.sizes[literals[i]]);
      zstdEnd(out);
      if (k < 3) { out.bytes[jump + 2 * k] = out.length - from; out.bytes[jump + 2 * k + 1] = out.length - from >> 8; }
    }
    let field = (table === fresh ? 2 : 3) + (bits === 14 ? 8 : 12) + n * 16 + (out.length - start - head) * 2 ** (4 + bits);
    for (let i = 0; i < head; i++) { out.bytes[start + i] = field % 256; field = Math.floor(field / 256); }
    if (out.length - start < n) { state.huffman = table; return; }
    out.length = start;
  }
  out.put(12 | n << 4, 24);
  for (const b of literals) out.byte(b);
}

const ZSTD_KEYS = (() => {
  // The high words of (byte << 24 + 8k) * 0xCF3BCCDCAB modulo 2^64.
  const keys = [];
  for (let k = 0; k < 5; k++) keys.push(Int32Array.from({ length: 256 }, (_, b) =>
    Number(BigInt.asIntN(32, (BigInt(b) << BigInt(24 + 8 * k)) * 0xcf3bccdcabn >> 32n))));
  return keys;
})();

function zstdSearch(data, log) {
  const slots = new Int32Array(1 << log).fill(-1), n = data.length, [a, b, c, d, e] = ZSTD_KEYS, sequences = [];
  const key = i => (a[data[i]] ^ b[data[i + 1]] ^ c[data[i + 2]] ^ d[data[i + 3]] ^ e[data[i + 4]]) >>> 32 - log;
  const literals = new Uint8Array(n);
  let used = 0, done = 0, at = 0;
  const copy = to => { literals.set(data.subarray(done, to), used); used += to - done; };
  while (at + 5 <= n) {
    const slot = key(at), from = slots[slot];
    let same = 0;
    if (from >= 0) { const most = Math.min(at - from, n - at); while (same < most && data[from + same] === data[at + same]) same++; }
    if (same < 5) { if (from < 0) slots[slot] = at; at++; continue; }
    for (let i = at; i + 5 <= at + same; i++) { const k = key(i); if (slots[k] < 0) slots[k] = i; }
    copy(at);
    sequences.push([at - done, same, at - from + 3]);
    at += same; done = at;
  }
  copy(n);
  return [literals.subarray(0, used), sequences];
}

function zstdBlock(out, data, log, state) {
  const [literals, sequences] = zstdSearch(data, log), n = sequences.length;
  zstdPutLiterals(out, literals, state);
  if (n < 128) out.byte(n); else { out.byte(n >> 8 | 128); out.byte(n & 255); }
  if (!n) return;
  const code = (base, value) => { let c = base.length - 1; while (base[c] > value) c--; return c; };
  const coded = sequences.map(([l, m, o]) => {
    const lc = code(ZSTD_LL[0], l), mc = code(ZSTD_ML[0], m), oc = zstdLog(o);
    return [lc, mc, oc, l - ZSTD_LL[0][lc], m - ZSTD_ML[0][mc], o - (1 << oc)];
  });
  const [ll, ml, of] = [9, 9, 8].map((limit, i) => zstdFseEncoder(coded.map(x => x[i]), limit));
  out.byte(0xa8);
  for (const table of [ll, of, ml]) zstdWriteFse(out, table);
  let l, m, o;
  for (let i = n - 1; i >= 0; i--) {
    const [lc, mc, oc, la, ma, oa] = coded[i];
    if (i === n - 1) [l, m, o] = [ll.states[lc][0], ml.states[mc][0], of.states[oc][0]];
    else { o = zstdNext(out, of, oc, o); m = zstdNext(out, ml, mc, m); l = zstdNext(out, ll, lc, l); }
    out.put(la, ZSTD_LL[1][lc]); out.put(ma, ZSTD_ML[1][mc]); out.put(oa, oc);
  }
  out.put(m.index, ml.log); out.put(o.index, of.log); out.put(l.index, ll.log);
  zstdEnd(out);
}

/** The low 32 bits of XXH64 with seed 0. */
function zstdHash(data) {
  const P = [0x9e3779b185ebca87n, 0xc2b2ae3d27d4eb4fn, 0x165667b19e3779f9n, 0x85ebca77c2b2ae63n, 0x27d4eb2f165667c5n];
  const u = x => BigInt.asUintN(64, x), rot = (x, r) => u(x << r) | x >> 64n - r;
  const round = (acc, lane) => u(rot(u(acc + lane * P[1]), 31n) * P[0]);
  const view = new DataView(data.buffer, data.byteOffset, data.length), n = data.length;
  let at = 0, h = P[4];
  if (n >= 32) {
    let v = [u(P[0] + P[1]), P[1], 0n, u(-P[0])];
    for (; at + 32 <= n; at += 32) for (let k = 0; k < 4; k++) v[k] = round(v[k], view.getBigUint64(at + 8 * k, true));
    h = u(rot(v[0], 1n) + rot(v[1], 7n) + rot(v[2], 12n) + rot(v[3], 18n));
    for (const x of v) h = u((h ^ round(0n, x)) * P[0] + P[3]);
  }
  h = u(h + BigInt(n));
  for (; at + 8 <= n; at += 8) h = u(rot(h ^ round(0n, view.getBigUint64(at, true)), 27n) * P[0] + P[3]);
  if (at + 4 <= n) { h = u(rot(h ^ u(BigInt(view.getUint32(at, true)) * P[0]), 23n) * P[1] + P[2]); at += 4; }
  for (; at < n; at++) h = u(rot(h ^ u(BigInt(data[at]) * P[4]), 11n) * P[0]);
  h = u((h ^ h >> 33n) * P[1]); h = u((h ^ h >> 29n) * P[2]);
  return Number((h ^ h >> 32n) & 0xffffffffn);
}

function zstdCompress(src) {
  const out = new CompBits(Math.max(64, src.length >> 1)), state = {};
  const word = (x, n) => { for (let i = 0; i < n; i++) out.byte(x >>> 8 * i & 255); };
  word(0xfd2fb528, 4); word(0x3804, 2);
  for (let at = 0, index = 0, last = 0; !last; at += ZSTD_BLOCK, index++) {
    const data = src.subarray(at, at + ZSTD_BLOCK), n = data.length, header = (kind, size) => word(size << 3 | kind << 1 | last, 3);
    last = n < ZSTD_BLOCK ? 1 : 0;
    if (n && data.every(x => x === data[0])) { header(1, n); out.byte(data[0]); continue; }
    const start = out.length;
    word(0, 3);
    // The third block and later ones reuse the match table of a full block.
    if (n) zstdBlock(out, data, index > 1 ? 17 : Math.max(10, Math.ceil(Math.log2(n))), state);
    const size = out.length - start - 3;
    out.length = start;
    if (!n || size >= n) { header(0, n); for (const b of data) out.byte(b); }
    else { header(2, size); out.length += size; }
  }
  word(zstdHash(src), 4);
  return out.done();
}

function zstdOp(op, args) {
  try {
    const input = compReadBytes(args[0]);
    const out = op === "Compress.zstd_compress" ? zstdCompress(input) : zstdDecompress(input, compCheckLimit(args[1]));
    if (out.length > COMP_BYTE_LIMIT) compFail("byte limit exceeded");
    return variant("Ok", [out]);
  } catch (e) {
    if (e instanceof CompressError) return variant("Err", [e.message]);
    throw e;
  }
}

export { zstdCompress, zstdDecompress, zstdOp };
import { COMP_BYTE_LIMIT, CompBits, CompressError, compCheckLimit, compFail, compReadBytes } from "../javascript/compress.mjs";
import { variant } from "./values.mjs";
