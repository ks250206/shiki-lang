// The HDF5 reader of crates/shiki-interpreter/src/standard/hdf5.rs (ADR 0379):
// superblock versions 0 to 3, groups, links, attributes and numeric or text
// datasets with every chunk index and the deflate, shuffle and fletcher32
// filters. The structures, budgets, checks and messages follow that file.
//
// Every address, count and size comes from the file. One of 64 bits is a
// number while that is exact and a bigint above. Comparisons take both, so
// that a large value fails the same bounds and budget checks as in Rust.
// `h5Sum`, `h5Less` and `h5Divide` do the arithmetic that may leave the exact range.
const H5_RANK = 32, H5_DEPTH = 64, H5_OBJECTS = 16384, H5_MESSAGES = 65536;
const H5_METADATA = 4 * SCI_BYTES, H5_CHUNKS = 4 * SCI_DECODED;
const H5_U64 = (1n << 64n) - 1n, H5_EMPTY = new Uint8Array(0);

const h5Invalid = what => sciFail("invalid " + what);
const h5Exact = n => n <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(n) : n;
/** The checked sum of products in 64 bits. */
function h5Sum(...terms) {
  let sum = 0;
  for (const [a, b] of terms) sum += typeof a === "number" && typeof b === "number" ? a * b : NaN;
  if (sum <= Number.MAX_SAFE_INTEGER) return sum;
  let exact = 0n;
  for (const [a, b] of terms) exact += BigInt(a) * BigInt(b);
  return exact > H5_U64 ? sciFail("size overflow") : h5Exact(exact);
}
function h5Less(a, b) { return typeof a === "number" && typeof b === "number" ? a - b : h5Exact(BigInt(a) - BigInt(b)); }
/** The quotient and the remainder. */
function h5Divide(a, b) {
  if (typeof a === "number" && typeof b === "number") {
    const rest = a % b;
    return [(a - rest) / b, rest];
  }
  const [x, y] = [BigInt(a), BigInt(b)];
  return [h5Exact(x / y), h5Exact(x % y)];
}
function h5Ceil(a, b) {
  const [q, rest] = h5Divide(a, b);
  return rest ? h5Sum([q, 1], [1, 1]) : q;
}
function h5Product(factors) {
  if (factors.includes(0)) return 0;
  let n = 1n;
  for (const x of factors) if ((n *= BigInt(x)) > H5_U64) sciFail("dimensions are too large");
  return h5Exact(n);
}
function h5Log2(n) { return BigInt(n).toString(2).length - 1; }
function h5Power(n) { return n > 0 && (BigInt(n) & (BigInt(n) - 1n)) === 0n; }
// Bytes that hold every count up to `limit` (`H5VM_limit_enc_size`).
function h5Width(limit) { return limit < 256 ? 1 : (h5Log2(limit) >> 3) + 1; }
function h5Pad(n) { return (8 - n % 8) % 8; }
function h5Ints(items) {
  return items.map(n => {
    const x = BigInt(n);
    return x >> 63n ? sciFail("dimensions are too large") : x;
  });
}
const h5Name = bytes => sciUtf8(bytes, "name is not UTF-8");
function h5UntilNul(bytes) {
  const end = bytes.indexOf(0);
  return end < 0 ? bytes : bytes.subarray(0, end);
}
function h5Starts(bytes, text) {
  if (bytes.length < text.length) return false;
  for (let i = 0; i < text.length; i++) if (bytes[i] !== text.charCodeAt(i)) return false;
  return true;
}
// The byte order of UTF-8, where a surrogate pair follows every other unit.
function h5Order(a, b) {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const x = a.charCodeAt(i), y = b.charCodeAt(i);
    if (x === y) continue;
    const [p, q] = [x >= 0xd800 && x < 0xe000, y >= 0xd800 && y < 0xe000];
    return p === q ? x - y : p ? 1 : -1;
  }
  return a.length - b.length;
}

// Bob Jenkins' lookup3 `hashlittle`, the metadata checksum of HDF5.
function h5Lookup3(data) {
  const rotate = (x, k) => x << k | x >>> (32 - k);
  let a = 0xdeadbeef + data.length | 0, b = a, c = a, at = 0;
  const word = i => data[i] | data[i + 1] << 8 | data[i + 2] << 16 | data[i + 3] << 24;
  for (; data.length - at > 12; at += 12) {
    a = a + word(at) | 0; b = b + word(at + 4) | 0; c = c + word(at + 8) | 0;
    a = a - c ^ rotate(c, 4); c = c + b | 0;
    b = b - a ^ rotate(a, 6); a = a + c | 0;
    c = c - b ^ rotate(b, 8); b = b + a | 0;
    a = a - c ^ rotate(c, 16); c = c + b | 0;
    b = b - a ^ rotate(a, 19); a = a + c | 0;
    c = c - b ^ rotate(b, 4); b = b + a | 0;
  }
  if (at === data.length) return c >>> 0;
  // Absent bytes count as zero.
  a = a + word(at) | 0; b = b + word(at + 4) | 0; c = c + word(at + 8) | 0;
  c = (c ^ b) - rotate(b, 14) | 0;
  a = (a ^ c) - rotate(c, 11) | 0;
  b = (b ^ a) - rotate(a, 25) | 0;
  c = (c ^ b) - rotate(b, 16) | 0;
  a = (a ^ c) - rotate(c, 4) | 0;
  b = (b ^ a) - rotate(a, 14) | 0;
  c = (c ^ b) - rotate(b, 24) | 0;
  return c >>> 0;
}
// The checksum of the fletcher32 filter over big-endian 16-bit words.
function h5Fletcher32(data) {
  let a = 0, b = 0;
  for (let i = 0; i < data.length; i += 2) {
    a = (a + (data[i] << 8 | data[i + 1])) % 65535;
    b = (b + a) % 65535;
  }
  // The library folds 65535 to itself and zero only to zero.
  const fold = x => x === 0 && data.some(v => v !== 0) ? 65535 : x;
  return (fold(b) << 16 | fold(a)) >>> 0;
}
function h5Stored(bytes) { return new DataView(bytes.buffer, bytes.byteOffset, 4).getUint32(0, true); }

/** Little-endian fields of 1 to 8 bytes. */
class H5Cursor extends SciCursor {
  constructor(data, at = 0) { super(data, false); this.at = at; }
  uint(n) {
    const bytes = this.take(n);
    let low = 0, high = 0;
    for (let i = Math.min(n, 4) - 1; i >= 0; i--) low = low * 256 + bytes[i];
    for (let i = n - 1; i >= 4; i--) high = high * 256 + bytes[i];
    return high < 0x200000 ? high * 0x100000000 + low : BigInt(high) << 32n | BigInt(low);
  }
  rest() { return this.data.length - this.at; }
}

// ---- datatypes, filters and fill values ------------------------------------
const h5Other = what => ({ kind: "other", why: what + " are unsupported" });
const h5Floats = { 2: "0,16,10,5,0,10,15", 4: "0,32,23,8,0,23,127", 8: "0,64,52,11,0,52,1023" };
function h5Type(c, depth = 0) {
  const head = c.uint(1), bits = c.uint(3), size = c.uint(4), version = head >> 4;
  if (version < 1 || version > 5 || size === 0 || depth > 1) h5Invalid("datatype");
  const number = kind => ({ kind: "number", dtype: { kind, size, big: (bits & 1) !== 0 } });
  const read = () => {
    switch (head & 15) {
      case 0: {
        const offset = c.uint(2), precision = c.uint(2);
        return offset === 0 && precision === 8 * size && [1, 2, 4, 8].includes(size) ? number(bits & 8 ? "int" : "uint")
          : h5Other("integers with a partial or unusual width");
      }
      case 1: {
        // Offset, precision, exponent and mantissa position, bias. An IEEE
        // type has an implied leading bit, no padding and the sign on top.
        const shape = [2, 2, 1, 1, 1, 1, 4].map(n => c.uint(n)).join();
        return shape === h5Floats[size] && (bits & 0xfe) === 0x20 && bits >> 8 === 8 * size - 1 ? number("float")
          : h5Other("floating-point types other than IEEE 754 binary16, 32 and 64");
      }
      case 3: return (bits & 15) < 3 ? { kind: "text", padding: bits & 15 } : h5Invalid("datatype");
      case 8: {
        const base = h5Type(c, depth + 1);
        if (base.size !== size) h5Invalid("datatype");
        return base.kind === "number" && base.dtype.kind !== "float" ? base : h5Other("enumerations of this type");
      }
      case 9: return (bits & 15) === 1 ? { kind: "vartext" } : h5Other("variable-length sequences");
      case 2: return h5Other("time datatypes");
      case 4: return h5Other("bit fields");
      case 5: return h5Other("opaque datatypes");
      case 6: return h5Other("compound datatypes");
      case 7: return h5Other("references");
      case 10: return h5Other("array datatypes");
      case 11: return h5Other("complex datatypes");
      default: return h5Invalid("datatype");
    }
  };
  return { ...read(), size };
}
function h5TypeName(t) {
  return t.kind === "number" ? t.dtype.kind + 8 * t.size : t.kind === "other" ? "other" : "text";
}
const h5Filters = {
  1: "deflate", 2: "shuffle", 3: "fletcher32", 4: "szip", 5: "nbit", 6: "scaleoffset", 32000: "lzf", 32001: "blosc",
  32004: "lz4", 32008: "bitshuffle", 32015: "zstd", 32026: "blosc2",
};
const h5FilterName = f => h5Filters[f.id] ?? "filter " + f.id;
function h5ReadFilters(body) {
  const c = new H5Cursor(body), version = c.uint(1), count = c.uint(1);
  if (version < 1 || version > 2 || count > 32) h5Invalid("filter pipeline");
  c.take(version === 1 ? 6 : 0);
  return Array.from({ length: count }, () => {
    const id = c.uint(2), name = version === 1 || id >= 256 ? c.uint(2) : 0;
    c.take(2);
    const values = c.uint(2);
    c.take(version === 1 ? name + h5Pad(name) : name);
    const client = [];
    for (let i = 0; i < values; i++) client.push(c.uint(4));
    c.take(version === 1 ? values % 2 * 4 : 0);
    return { id, client };
  });
}
function h5ReadFill(body) {
  const c = new H5Cursor(body), version = c.uint(1);
  let defined = true;
  if (version === 1) c.take(3);
  else if (version === 2) { c.take(2); defined = c.uint(1) !== 0; }
  else if (version === 3) defined = (c.uint(1) & 0x20) !== 0;
  else h5Invalid("fill value");
  if (!defined) return null;
  // The default fill value has no size, or -1 in old files.
  const size = c.uint(4);
  return size === 0 || size >= 0x80000000 ? null : c.take(size);
}

// ---- chunk helpers -----------------------------------------------------------
// The last stored dimension is the element size.
function h5Chunks(all, index, addr, rawEdges) {
  if (all.length < 2) h5Invalid("data layout");
  const dims = all.slice(0, -1), element = all[all.length - 1];
  if (dims.length > H5_RANK || element === 0 || dims.includes(0)) h5Invalid("chunk dimensions");
  return { kind: "chunked", dims, element, index, addr, rawEdges };
}
// Strides of the linear chunk index over the maximum extent. The unlimited
// dimension of an extensible array varies slowest.
function h5Grid(space, dims, unlimited) {
  if (dims.length !== space.dims.length) h5Invalid("chunk dimensions");
  let stride = 1;
  const out = new Array(dims.length).fill(0);
  for (let i = dims.length - 1; i >= 0; i--) {
    if (i === unlimited) continue;
    out[i] = stride;
    const limit = space.limits[i];
    if (limit === null) h5Invalid("chunk index");
    stride = h5Product([stride, h5Ceil(limit, dims[i]) || 1]);
  }
  if (unlimited >= 0) out[unlimited] = stride;
  return out;
}
/** Step a row-major position. False after the last one. */
function h5Advance(at, counts) {
  for (let i = at.length - 1; i >= 0; i--) {
    if (++at[i] < counts[i]) return true;
    at[i] = 0;
  }
  return false;
}
function h5Unshuffle(data, size) {
  if (size <= 1) return data;
  const count = Math.floor(data.length / size), out = new Uint8Array(data);
  for (let part = 0, from = 0; part < size && count > 0; part++)
    for (let i = 0; i < count; i++) out[i * size + part] = data[from++];
  return out;
}
function h5Inflate(data, limit) {
  try { return compUnzlib(data, limit); } catch (e) { throw e instanceof CompressError ? new SciError(e.message) : e; }
}

const h5IsGroup = messages => messages.some(m => m.kind === 2 || m.kind === 6 || m.kind === 0x0a || m.kind === 0x11);
const h5LimitLinks = count => { if (count > H5_OBJECTS) sciFail("group has too many links"); };
const h5PlainNode = (path, kind, detail, attributes) => sciTuple(path, kind, "", [], [], "", [], [], attributes, detail);

class H5File {
  constructor(data) {
    if (data.length > SCI_BYTES) sciFail("byte limit exceeded");
    // A user block of 512 × 2^n bytes may precede the superblock.
    let start = 0;
    while (start < data.length && !h5Starts(data.subarray(start, start + 8), "\x89HDF\r\n\x1a\n")) start = start ? 2 * start : 512;
    if (start >= data.length) sciFail("HDF5 signature not found");
    // From the base address to the end of file address.
    this.data = data.subarray(start);
    this.left = { metadata: H5_METADATA, "chunk size": H5_CHUNKS, element: SCI_ELEMENTS, decoded: SCI_DECODED };
    /** The lengths of the checked blocks at an address. */
    this.checked = new Map();
    this.collections = new Map();
    const c = this.cursor(8);
    this.version = c.uint(1);
    if (this.version > 3) sciFail("superblock version " + this.version + " is unsupported");
    if (this.version < 2) c.take(4);
    this.offsets = c.uint(1);
    this.lengths = c.uint(1);
    if (![2, 4, 8].includes(this.offsets) || ![2, 4, 8].includes(this.lengths)) sciFail("offset or length size is unsupported");
    let base, end, root;
    if (this.version < 2) {
      c.take(this.version === 0 ? 9 : 13);
      base = this.address(c);
      this.address(c);
      end = this.address(c);
      this.address(c);
      c.take(this.offsets);
      root = this.address(c);
    } else {
      c.take(1);
      base = this.address(c);
      this.address(c);
      end = this.address(c);
      root = this.address(c);
      this.sealed(0, 16 + 4 * this.offsets, "\x89HDF");
    }
    if (end === null || base === null || end < base) h5Invalid("superblock");
    end = h5Less(end, base);
    if (end > this.data.length) sciFail("file is truncated");
    this.data = this.data.subarray(0, end);
    this.root = root ?? sciFail("file has no root group");
  }

  // ---- primitives
  charge(budget, n, what = budget) { if (n > this.left[budget]) sciFail(what + " limit exceeded"); this.left[budget] -= n; }
  chargeBytes(n) { this.charge("decoded", n, "decoded size"); }
  chargeName(text) { this.charge("decoded", new TextEncoder().encode(text).length, "name"); }
  cursor(at) { return new H5Cursor(this.data, at); }
  /** `null` is the undefined address. */
  address(c) { return this.limited(c, this.offsets); }
  limited(c, n) {
    const raw = c.uint(n);
    return raw === (n === 2 ? 0xffff : n === 4 ? 0xffffffff : H5_U64) ? null : raw;
  }
  present(c) { return this.address(c) ?? sciFail("missing address"); }
  length(c) { return c.uint(this.lengths); }
  at(addr, n) {
    if (addr > this.data.length || n > this.data.length - addr) sciFail("address is outside the file");
    return this.data.subarray(addr, addr + n);
  }
  /** Metadata bytes, counted against the budget of the call. */
  block(addr, n) {
    this.charge("metadata", n || 1);
    return this.at(addr, n);
  }
  /** A block with a signature and a final checksum, without the checksum and
   * positioned after the signature. */
  sealed(addr, n, signature) {
    const data = this.block(addr, n), body = data.subarray(0, Math.max(0, data.length - 4));
    if (data.length < 4 || !h5Starts(body, signature)) h5Invalid(signature.replace("\x89", ""));
    if (h5Lookup3(body) !== h5Stored(data.subarray(body.length))) sciFail("checksum mismatch at address " + addr);
    return new H5Cursor(body, signature.length);
  }
  known(addr, n) { return this.checked.get(addr)?.has(n) ?? false; }
  know(addr, n) {
    const lengths = this.checked.get(addr);
    if (lengths) lengths.add(n); else this.checked.set(addr, new Set([n]));
  }
  /** `sealed` for a block that many lookups share. */
  once(addr, n, signature) {
    if (this.known(addr, n)) return new H5Cursor(this.at(addr, n - 4), signature.length);
    const c = this.sealed(addr, n, signature);
    this.know(addr, n);
    return c;
  }

  // ---- object headers
  messages(addr) {
    const first = this.block(addr, 6), second = h5Starts(first, "OHDR"), blocks = [];
    let prefix = 8;
    if (second) {
      if (first[4] !== 2) sciFail("object header version is unsupported");
      const flags = first[5], c = this.cursor(addr + 6);
      prefix = flags & 4 ? 6 : 4;
      c.take(flags & 0x20 ? 16 : 0);
      c.take(flags & 0x10 ? 4 : 0);
      const size = c.uint(1 << (flags & 3)), head = c.at - addr;
      blocks.push(this.sealed(addr, h5Sum([head, 1], [size, 1], [4, 1]), "OHDR").data.subarray(head));
    } else {
      if (first[0] !== 1) h5Invalid("object header");
      const c = this.cursor(addr);
      c.take(8);
      blocks.push(this.block(addr + 16, c.uint(4)));
    }
    const out = [];
    for (let next = 0; next < blocks.length; next++) {
      const c = new H5Cursor(blocks[next]);
      while (c.rest() >= prefix) {
        const kind = c.uint(second ? 1 : 2), size = c.uint(2), flags = c.uint(1);
        c.take(prefix - (second ? 4 : 5));
        const body = c.take(size);
        if (out.length + blocks.length > H5_MESSAGES) sciFail("object header has too many messages");
        if (kind === 0x10) {
          const c = new H5Cursor(body), at = this.present(c), n = this.length(c);
          blocks.push(second ? this.sealed(at, n, "OCHK").data.subarray(4) : this.block(at, n));
          continue;
        }
        // Bit 1 is a shared message, which only a datatype supports.
        if (flags & 2 && kind !== 0 && kind !== 3) sciFail("shared object header messages are unsupported");
        if (kind > 0x18 && flags & 0x80) sciFail("object header message " + kind + " is unsupported");
        out.push({ kind, flags, body });
      }
    }
    return out;
  }
  /** Dimensions, and their limits where `null` is unlimited. */
  space(body) {
    const c = new H5Cursor(body), version = c.uint(1), rank = c.uint(1), flags = c.uint(1), kind = c.uint(1);
    if (version === 1) c.take(4);
    else if (version !== 2 || kind > 2) h5Invalid("dataspace");
    if (rank > H5_RANK) sciFail("dataspace rank is too large");
    // A null dataspace has no elements.
    if (version === 2 && kind === 2) return { dims: [0], limits: [0] };
    const sizes = () => Array.from({ length: rank }, () => this.limited(c, this.lengths));
    const dims = sizes();
    if (dims.includes(null)) sciFail("dimension is too large");
    const limits = flags & 1 ? sizes() : dims;
    if (dims.some((d, i) => limits[i] !== null && d > limits[i])) sciFail("dimension exceeds its maximum");
    return { dims, limits };
  }
  datatype(body, shared) {
    const c = new H5Cursor(body);
    if (!shared) return h5Type(c);
    const version = c.uint(1), kind = c.uint(1);
    if (version !== 2 && (version !== 3 || kind !== 2)) sciFail("shared object header messages are unsupported");
    const found = this.messages(this.present(c)).find(m => m.kind === 3);
    return found && !(found.flags & 2) ? h5Type(new H5Cursor(found.body)) : h5Invalid("committed datatype");
  }
  layout(body) {
    const c = new H5Cursor(body), version = c.uint(1);
    const dims = (rank, n) => Array.from({ length: rank }, () => c.uint(n));
    const compact = n => ({ kind: "compact", data: c.take(c.uint(n)) });
    if (version < 3) {
      const rank = c.uint(1), kind = c.uint(1);
      c.take(5);
      if (version === 0 || rank === 0 || rank > H5_RANK + 1 || kind > 2) h5Invalid("data layout");
      const addr = kind === 0 ? null : this.address(c), sizes = dims(rank, 4);
      return kind === 0 ? compact(4) : kind === 1 ? { kind: "contiguous", addr, stored: null } : h5Chunks(sizes, "tree1", addr, false);
    }
    if (version > 5) return { kind: "other", why: "data layout version " + version + " is unsupported" };
    const kind = c.uint(1);
    if (kind === 0) return compact(2);
    if (kind === 1) return { kind: "contiguous", addr: this.address(c), stored: this.length(c) };
    if (kind === 3) return { kind: "other", why: "virtual datasets are unsupported" };
    if (kind !== 2) h5Invalid("data layout");
    if (version === 3) {
      const rank = c.uint(1), addr = this.address(c);
      return h5Chunks(dims(rank, 4), "tree1", addr, false);
    }
    const flags = c.uint(1), rank = c.uint(1), bytes = c.uint(1);
    if (bytes < 1 || bytes > 8) h5Invalid("data layout");
    const sizes = dims(rank, bytes), code = c.uint(1);
    const index = [null, "single", "implicit", "fixed", "extensible", "tree2"][code];
    if (!index) return { kind: "other", why: "chunk index " + code + " is unsupported" };
    let filtered = null;
    if (index === "single" && flags & 2) filtered = { size: this.length(c), mask: c.uint(4) };
    c.take({ fixed: 1, extensible: 5, tree2: 6 }[index] ?? 0);
    return { ...h5Chunks(sizes, index, this.address(c), (flags & 1) !== 0), filtered };
  }
  dataset(messages) {
    const find = kind => messages.find(m => m.kind === kind);
    const found = [find(1), find(3), find(8)];
    if (!found.every(Boolean)) sciFail("dataset has no dataspace, datatype or layout");
    const space = this.space(found[0].body), type = this.datatype(found[1].body, (found[1].flags & 2) !== 0);
    const layout = this.layout(found[2].body), pipeline = find(0x0b);
    const filters = pipeline ? h5ReadFilters(pipeline.body) : [], fills = [find(5), find(4)];
    let fill = null;
    if (fills[0]) fill = h5ReadFill(fills[0].body);
    else if (fills[1]) {
      const c = new H5Cursor(fills[1].body), value = c.take(c.uint(4));
      if (value.length) fill = value;
    }
    const filter = filters.find(f => f.id < 1 || f.id > 3);
    // Why the values cannot be read.
    const unsupported = type.why ?? layout.why ?? (find(7) ? "external data files are unsupported"
      : filter ? h5FilterName(filter) + " compression is unsupported" : "");
    return { space, type, layout, filters, fill, unsupported };
  }

  // ---- groups
  /** Leaf entries [key, child] of a version 1 B-tree. */
  tree1(root, kind, key) {
    const out = [], seen = new Set(), open = [[root, -1]];
    while (open.length) {
      const [addr, expected] = open.pop();
      if (seen.has(addr)) sciFail("B-tree node is used twice");
      seen.add(addr);
      const head = this.block(addr, 8 + 2 * this.offsets);
      if (!h5Starts(head, "TREE") || head[4] !== kind) h5Invalid("B-tree node");
      // Levels fall by one, so a cycle cannot continue.
      const level = head[5], used = head[6] | head[7] << 8;
      if (expected >= 0 && expected !== level) h5Invalid("B-tree level");
      const c = new H5Cursor(this.block(addr + head.length, used * (key + this.offsets) + key)), entries = [];
      for (let i = 0; i < used; i++) entries.push([c.take(key), this.present(c)]);
      if (level === 0) {
        if (out.length + used > SCI_ELEMENTS) sciFail("B-tree has too many entries");
        for (const e of entries) out.push(e);
      } else for (const e of entries.reverse()) open.push([e[1], level - 1]);
    }
    return out;
  }
  /** All records of a version 2 B-tree, in order, with their type. */
  tree2(addr, kinds) {
    const c = this.sealed(addr, 22 + this.offsets + this.lengths, "BTHD");
    const version = c.uint(1), kind = c.uint(1), node = c.uint(4), size = c.uint(2), depth = c.uint(2);
    c.take(2);
    const root = this.address(c), count = c.uint(2), all = this.length(c);
    if (version !== 0 || !kinds.includes(kind) || size < 7 || depth > H5_DEPTH) h5Invalid("B-tree header");
    if (all > SCI_ELEMENTS) sciFail("B-tree has too many entries");
    const out = [], miscounted = () => sciFail("B-tree has the wrong number of records");
    if (root === null) return all === 0 ? { kind, records: out } : miscounted();
    // Capacity of the nodes of each level, which fixes the pointer sizes.
    const space = node - 10;
    if (space < 0) h5Invalid("B-tree header");
    const leaf = Math.floor(space / size), below = [0], own = h5Width(leaf);
    let capacity = leaf;
    for (let i = 0; i < depth; i++) {
      const pointer = this.offsets + own + below[i], records = Math.floor(Math.max(0, space - pointer) / (size + pointer));
      capacity = h5Sum([capacity, records + 1], [records, 1]);
      below.push(h5Width(capacity));
    }
    // The stack holds nodes and the records between them.
    const seen = new Set(), open = [{ at: root, count, level: depth }];
    while (open.length) {
      const step = open.pop();
      if (step instanceof Uint8Array) { out.push(step); continue; }
      const { at, count, level } = step;
      if (seen.has(at)) sciFail("B-tree node is used twice");
      seen.add(at);
      // An inner node has one pointer more than records.
      const pointer = level === 0 ? 0 : this.offsets + own + below[level - 1];
      const c = this.sealed(at, h5Sum([10, 1], [count, size + pointer], [pointer, 1]), level === 0 ? "BTLF" : "BTIN");
      if (c.uint(1) !== 0 || c.uint(1) !== kind) h5Invalid("B-tree node");
      const records = [];
      for (let i = 0; i < count; i++) records.push(c.take(size));
      if (out.length + open.length + count > SCI_ELEMENTS) sciFail("B-tree has too many entries");
      if (level === 0) { for (const r of records) out.push(r); continue; }
      const steps = [];
      for (let i = 0; i <= count; i++) {
        steps.push({ at: this.present(c), count: c.uint(own), level: level - 1 });
        c.take(below[level - 1]);
        if (i < count) steps.push(records[i]);
      }
      for (const s of steps.reverse()) open.push(s);
    }
    return out.length === all ? { kind, records: out } : miscounted();
  }
  heap(addr) {
    const filters = this.block(addr, 9);
    if (filters[7] || filters[8]) sciFail("filtered fractal heaps are unsupported");
    const c = this.sealed(addr, 26 + 3 * this.offsets + 12 * this.lengths, "FRHP");
    if (c.uint(1) !== 0) h5Invalid("fractal heap");
    const idLength = c.uint(2);
    c.take(2);
    const checksummed = (c.uint(1) & 2) !== 0, largest = c.uint(4);
    c.take(this.lengths);
    const huge = this.address(c);
    c.take(9 * this.lengths + this.offsets);
    const width = c.uint(2), start = this.length(c), maxDirect = this.length(c), bits = c.uint(2);
    c.take(2);
    const root = this.address(c), rows = c.uint(2);
    if (!h5Power(width) || !h5Power(start) || !h5Power(maxDirect) || maxDirect < start || bits < 1 || bits > 64 || rows > 64)
      h5Invalid("fractal heap");
    return {
      idLength, checksummed, huge, width, start, maxDirect, root, rows,
      offsetBytes: Math.ceil(bits / 8), lengthBytes: Math.min(h5Width(maxDirect), h5Width(largest)),
    };
  }
  heapObject(h, record) {
    const bad = () => h5Invalid("heap object");
    if (record.length < h.idLength || h.idLength < 2) bad();
    const c = new H5Cursor(record.subarray(0, h.idLength)), head = c.uint(1);
    switch (head >> 4) {
      case 0: {
        const offset = c.uint(h.offsetBytes);
        return this.managed(h, offset, c.uint(h.lengthBytes));
      }
      case 1: {
        if (h.idLength > this.offsets + this.lengths) {
          const at = this.present(c);
          return this.block(at, this.length(c));
        }
        const key = c.uint(Math.min(h.idLength - 1, this.lengths));
        for (const r of this.tree2(h.huge ?? bad(), [1]).records) {
          const c = new H5Cursor(r), at = this.present(c), n = this.length(c);
          if (c.uint(this.lengths) === key) return this.block(at, n);
        }
        return bad();
      }
      // Short IDs hold the length in the first byte.
      case 2: return c.take((h.idLength > 17 ? (head & 15) << 8 | c.uint(1) : head & 15) + 1);
      default: return bad();
    }
  }
  /** Find the direct block of a managed object in the doubling table. */
  managed(h, position, n) {
    let at = h.root ?? h5Invalid("heap object"), rows = h.rows, offset = BigInt(position);
    // The root is a direct block of the starting size without rows.
    const start = BigInt(h.start), width = BigInt(h.width), firstRow = start * width;
    if (firstRow > H5_U64) h5Invalid("fractal heap");
    const directRows = h5Log2(h.maxDirect) - h5Log2(h.start) + 2, prefix = 5 + this.offsets + h.offsetBytes;
    let size = start;
    while (rows > 0) {
      const c = this.once(at, prefix + rows * h.width * this.offsets + 4, "FHIB");
      let row = 0, inner = offset;
      size = start;
      if (offset >= firstRow) {
        const high = h5Log2(offset);
        row = high - h5Log2(firstRow) + 1;
        size = (1n << BigInt(high)) / width;
        inner = offset - (1n << BigInt(high));
      }
      if (row >= rows) h5Invalid("heap object");
      c.at = prefix + (row * h.width + Number(inner / size)) * this.offsets;
      at = this.present(c);
      offset = inner % size;
      // Each level is smaller than the one above it.
      rows = row < directRows || size < firstRow ? 0 : h5Log2(size / firstRow) + 1;
      if (row >= directRows && rows === 0) h5Invalid("fractal heap");
    }
    this.directBlock(h, at, h5Exact(size), prefix);
    if (offset < prefix || offset + BigInt(n) > size) h5Invalid("heap object");
    return this.block(at + Number(offset), n);
  }
  directBlock(h, at, size, prefix) {
    if (this.known(at, size)) return;
    const block = this.block(at, size);
    if (!h5Starts(block, "FHDB")) h5Invalid("FHDB");
    if (h.checksummed) {
      // The checksum covers the block with its own field cleared.
      const copy = new Uint8Array(block), field = copy.subarray(prefix, prefix + 4);
      if (field.length < 4) h5Invalid("FHDB");
      const sum = h5Stored(field);
      field.fill(0);
      if (h5Lookup3(copy) !== sum) sciFail("checksum mismatch at address " + at);
    }
    this.know(at, size);
  }
  /** The links of a group, sorted by name. */
  links(messages) {
    const out = [];
    for (const m of messages) {
      const c = new H5Cursor(m.body);
      if (m.kind === 0x06) out.push(this.link(m.body));
      else if (m.kind === 0x02) {
        if (c.uint(1) !== 0) h5Invalid("link information");
        c.take(c.uint(1) & 1 ? 8 : 0);
        const heap = this.address(c), index = this.address(c);
        if (heap === null || index === null) continue;
        const h = this.heap(heap), records = this.tree2(index, [5]).records;
        h5LimitLinks(records.length);
        // A record is a hash and the heap ID.
        for (const r of records) out.push(this.link(this.heapObject(h, r.subarray(4))));
      } else if (m.kind === 0x11) {
        const tree = this.present(c);
        this.symbols(tree, this.present(c), out);
      }
      h5LimitLinks(out.length);
    }
    out.sort((a, b) => h5Order(a.name, b.name));
    for (let i = 1; i < out.length; i++) if (out[i].name === out[i - 1].name) sciFail("group has two links named " + out[i].name);
    return out;
  }
  symbols(tree, heap, out) {
    const head = this.block(heap, 8 + 2 * this.lengths + this.offsets);
    if (!h5Starts(head, "HEAP\0")) h5Invalid("local heap");
    let c = new H5Cursor(head, 8);
    const size = this.length(c);
    c.take(this.lengths);
    const names = this.block(this.present(c), size);
    const text = at => {
      if (at > names.length) h5Invalid("local heap");
      const name = h5Name(h5UntilNul(names.subarray(at)));
      this.chargeName(name);
      return name;
    };
    for (const [, node] of this.tree1(tree, 0, this.lengths)) {
      const head = this.block(node, 8);
      if (!h5Starts(head, "SNOD")) h5Invalid("symbol table node");
      const count = head[6] | head[7] << 8;
      c = new H5Cursor(this.block(node + 8, count * (2 * this.offsets + 24)));
      h5LimitLinks(out.length + count);
      for (let i = 0; i < count; i++) {
        const name = text(c.uint(this.offsets)), at = this.address(c), cache = c.uint(4);
        c.take(4);
        const link = c.uint(4);
        c.take(12);
        if (cache === 2) out.push({ name, kind: "soft", to: text(link) });
        else out.push({ name, kind: "hard", at: at ?? h5Invalid("symbol table entry") });
      }
    }
  }
  link(body) {
    const c = new H5Cursor(body);
    if (c.uint(1) !== 1) h5Invalid("link");
    const flags = c.uint(1), kind = flags & 8 ? c.uint(1) : 0;
    c.take(flags & 4 ? 8 : 0);
    c.take(flags & 16 ? 1 : 0);
    const name = h5Name(c.take(c.uint(1 << (flags & 3))));
    if (kind === 0) return { name, kind: "hard", at: this.present(c) };
    if (kind === 1) return { name, kind: "soft", to: h5Name(c.take(c.uint(2))) };
    if (kind !== 64) return { name, kind: "user", to: "" };
    const data = c.take(c.uint(2)).subarray(1), file = h5UntilNul(data);
    return { name, kind: "external", to: h5Name(file) + ":" + h5Name(h5UntilNul(data.subarray(file.length + 1))) };
  }

  // ---- attributes
  attributes(messages) {
    const bodies = [];
    for (const m of messages) {
      if (m.kind === 0x0c) bodies.push(m.body);
      if (m.kind !== 0x15) continue;
      const c = new H5Cursor(m.body);
      if (c.uint(1) !== 0) h5Invalid("attribute information");
      c.take(c.uint(1) & 1 ? 2 : 0);
      const heap = this.address(c), index = this.address(c);
      if (heap === null || index === null) continue;
      const h = this.heap(heap);
      for (const r of this.tree2(index, [8]).records) {
        // A record is the heap ID, message flags, order and hash.
        if (r.length < 9) h5Invalid("attribute index");
        if (r[8] & 2) sciFail("shared object header messages are unsupported");
        bodies.push(this.heapObject(h, r));
      }
    }
    return bodies.map(body => this.attribute(body)).sort((a, b) => h5Order(a.fields[0], b.fields[0]));
  }
  /** (name, type, shape, values, integers, texts, reason) */
  attribute(body) {
    const c = new H5Cursor(body), version = c.uint(1);
    let flags = c.uint(1);
    if (version < 1 || version > 3) h5Invalid("attribute");
    if (version === 1) flags = 0;
    if (flags & 2) sciFail("shared object header messages are unsupported");
    const sizes = [c.uint(2), c.uint(2), c.uint(2)];
    c.take(version === 3 ? 1 : 0);
    const part = n => {
      const s = c.take(n);
      c.take(version === 1 ? h5Pad(n) : 0);
      return s;
    };
    const name = h5Name(h5UntilNul(part(sizes[0]))), typeBody = part(sizes[1]), spaceBody = part(sizes[2]);
    const type = this.datatype(typeBody, (flags & 1) !== 0), space = this.space(spaceBody);
    let why = type.why ?? "", values = [[], [], []];
    if (!why) {
      const count = h5Product(space.dims);
      this.charge("element", count);
      const size = h5Sum([count, type.size]);
      this.chargeBytes(size);
      const found = this.values(type, c.take(size));
      if (typeof found === "string") why = found; else values = found;
    }
    return sciTuple(name, h5TypeName(type), h5Ints(space.dims), ...values, why);
  }

  // ---- values
  /** Numbers, integers and texts in file order, or why Shiki cannot represent
   * a stored value. */
  values(type, raw) {
    if (type.kind === "other") return type.why;
    if (type.kind === "number") {
      const floats = sciUnpackFloats(type.dtype, raw);
      if (type.dtype.kind === "float") return [floats, [], []];
      try { return [floats, sciUnpackInts(type.dtype, raw), []]; } catch (e) {
        if (e instanceof SciError) return e.message;
        throw e;
      }
    }
    const texts = [];
    for (let at = 0; at + type.size <= raw.length; at += type.size) {
      const s = raw.subarray(at, at + type.size);
      texts.push(type.kind === "vartext" ? this.variable(s) : type.padding === 0 ? h5UntilNul(s) : h5Trim(s, type.padding === 1 ? 0 : 32));
    }
    try { return [[], [], texts.map(s => sciUtf8(s, "text is not UTF-8"))]; } catch (e) {
      if (e instanceof SciError) return e.message;
      throw e;
    }
  }
  /** The text of a reference to the global heap. */
  variable(s) {
    const c = new H5Cursor(s), n = c.uint(4), at = this.address(c), index = c.uint(4);
    if (n === 0) return H5_EMPTY;
    if (!at) h5Invalid("global heap address");
    if (index > 0xffff) h5Invalid("global heap object");
    this.chargeBytes(n);
    const object = this.collection(at).get(index);
    return !object || object.length < n ? h5Invalid("global heap object") : h5UntilNul(object.subarray(0, n));
  }
  collection(at) {
    let objects = this.collections.get(at);
    if (objects) return objects;
    const head = this.block(at, 8 + this.lengths);
    if (!h5Starts(head, "GCOL\x01")) h5Invalid("global heap");
    const c = new H5Cursor(this.block(at, this.length(new H5Cursor(head, 8))));
    c.take(8 + this.lengths);
    objects = new Map();
    while (c.rest() >= 8 + this.lengths) {
      const index = c.uint(2);
      c.take(6);
      const n = this.length(c);
      // Index zero is the free space at the end.
      if (index === 0) break;
      objects.set(index, c.take(n));
      c.take(Math.min(h5Pad(n), c.rest()));
    }
    this.collections.set(at, objects);
    return objects;
  }
  read(d) {
    const count = h5Product(d.space.dims), { layout } = d;
    this.charge("element", count);
    const size = h5Sum([count, d.type.size]);
    this.chargeBytes(size);
    if (count === 0) return H5_EMPTY;
    const filled = () => {
      const out = new Uint8Array(size);
      if (!d.fill) return out;
      if (d.fill.length !== d.type.size) h5Invalid("fill value");
      for (let at = 0; at < size; at += d.fill.length) out.set(d.fill, at);
      return out;
    };
    switch (layout.kind) {
      case "compact": return layout.data.length < size ? sciFail("dataset is truncated") : layout.data.subarray(0, size);
      case "contiguous":
        if (layout.addr === null) return filled();
        if (layout.stored !== null && layout.stored < size) sciFail("dataset is truncated");
        return this.at(layout.addr, size);
      case "chunked": {
        const out = filled();
        this.chunked(d, layout, out);
        return out;
      }
      default: return sciFail(layout.why);
    }
  }

  // ---- chunks
  chunked(d, k, out) {
    const rank = d.space.dims.length;
    if (k.dims.length !== rank || k.element !== d.type.size) h5Invalid("chunk dimensions");
    const bytes = h5Sum([h5Product(k.dims), k.element]);
    if (bytes > SCI_DECODED) sciFail("decoded size limit exceeded");
    if (k.addr === null) return;
    const plan = { d, dims: d.space.dims, chunk: k.dims, rawEdges: k.rawEdges, bytes, out }, root = k.addr;
    // Both trees hold their chunks in order, and each chunk once.
    let last = null;
    const ordered = at => {
      const i = last ? at.findIndex((x, i) => x !== last[i]) : 0;
      if (last && (i < 0 || at[i] < last[i])) sciFail("chunks are out of order");
      last = at;
    };
    switch (k.index) {
      case "tree1":
        for (const [key, addr] of this.tree1(root, 1, 16 + 8 * rank)) {
          const c = new H5Cursor(key), size = c.uint(4), mask = c.uint(4);
          const at = k.dims.map(n => {
            const [q, rest] = h5Divide(c.uint(8), n);
            return rest ? h5Invalid("chunk offset") : q;
          });
          ordered(at);
          this.place(plan, at, { addr, filtered: { size, mask } });
        }
        break;
      case "tree2": {
        const { kind, records } = this.tree2(root, [10, 11]);
        for (const r of records) {
          const entry = r.length - 8 * rank;
          if (entry < 0) h5Invalid("chunk record");
          const stored = this.entry(r.subarray(0, entry), kind === 11), c = new H5Cursor(r, entry);
          const at = k.dims.map(() => c.uint(8));
          ordered(at);
          if (stored) this.place(plan, at, stored);
        }
        break;
      }
      case "single": this.place(plan, k.dims.map(() => 0), { addr: root, filtered: k.filtered }); break;
      case "implicit":
        this.eachChunk(plan, h5Grid(d.space, k.dims, -1), i => ({ addr: h5Sum([root, 1], [i, bytes]), filtered: null }));
        break;
      case "fixed": {
        const grid = h5Grid(d.space, k.dims, -1), c = this.sealed(root, 12 + this.offsets + this.lengths, "FAHD");
        const version = c.uint(1), filtered = c.uint(1) === 1, entry = c.uint(1), bits = c.uint(1);
        const count = c.uint(this.lengths), block = this.address(c);
        if (version !== 0 || bits > 30) h5Invalid("fixed array");
        if (block === null) return;
        this.eachChunk(plan, grid, i => {
          const found = this.fixed(block, entry, 2 ** bits, count, i);
          return found && this.entry(found, filtered);
        });
        break;
      }
      case "extensible": {
        const axis = d.space.limits.indexOf(null);
        if (axis < 0) h5Invalid("extensible array");
        const grid = h5Grid(d.space, k.dims, axis), array = this.extensible(root);
        this.eachChunk(plan, grid, i => {
          const found = this.element(array, i);
          return found && this.entry(found, array.filtered);
        });
      }
    }
  }
  /** Place every chunk of the current extent, found by its linear index. */
  eachChunk(plan, strides, find) {
    const counts = plan.dims.map((d, i) => h5Ceil(d, plan.chunk[i])), at = counts.map(() => 0);
    do {
      const stored = find(h5Sum(...at.map((x, i) => [x, strides[i]])));
      if (stored) this.place(plan, at, stored);
    } while (h5Advance(at, counts));
  }
  /** An address, and for filtered chunks the stored size and filter mask. */
  entry(e, filtered) {
    const c = new H5Cursor(e), addr = this.address(c);
    let how = null;
    if (filtered) {
      const bytes = e.length - this.offsets - 4;
      if (bytes < 1 || bytes > 8) h5Invalid("chunk record");
      how = { size: c.uint(bytes), mask: c.uint(4) };
    }
    return addr === null ? null : { addr, filtered: how };
  }
  /** Element `i` of a fixed array with `count` elements, or `null`. */
  fixed(block, entry, page, count, i) {
    if (i >= count) h5Invalid("fixed array");
    const prefix = 6 + this.offsets;
    if (count <= page) {
      const c = this.once(block, h5Sum([prefix, 1], [count, entry], [4, 1]), "FADB");
      c.at = prefix + i * entry;
      return c.take(entry);
    }
    const head = h5Sum([prefix, 1], [h5Ceil(h5Ceil(count, page), 8), 1], [4, 1]);
    const c = this.once(block, head, "FADB"), [n, rest] = h5Divide(i, page);
    if (!(c.data[prefix + Math.floor(n / 8)] & 0x80 >> n % 8)) return null;
    const at = h5Sum([block, 1], [head, 1], [n, h5Sum([page, entry], [4, 1])]);
    const items = h5Less(count, h5Sum([n, page]));
    const p = this.once(at, h5Sum([items < page ? items : page, entry], [4, 1]), "");
    p.at = rest * entry;
    return p.take(entry);
  }
  extensible(addr) {
    const c = this.sealed(addr, 16 + 6 * this.lengths + this.offsets, "EAHD"), version = c.uint(1);
    const filtered = c.uint(1) === 1, entry = c.uint(1), bits = c.uint(1), inIndex = c.uint(1);
    const min = c.uint(1), pointers = c.uint(1), pageBits = c.uint(1);
    c.take(6 * this.lengths);
    const block = this.address(c), bad = () => h5Invalid("extensible array");
    if (version !== 0 || bits < 1 || bits > 64 || !h5Power(min) || !h5Power(pointers) || pageBits > 30) bad();
    // Super blocks whose data blocks the index block addresses itself.
    const direct = 2 * h5Log2(pointers), superBlocks = 1 + bits - h5Log2(min) - direct;
    if (superBlocks < 0) bad();
    return { block, filtered, entry, offsetBytes: Math.ceil(bits / 8), inIndex, min, dataBlocks: 2 * (pointers - 1), superBlocks, direct, page: 2 ** pageBits };
  }
  /** Element `i` of an extensible array, or `null`. */
  element(a, position) {
    if (a.block === null) return null;
    const { entry } = a, bad = () => h5Invalid("extensible array");
    let prefix = 6 + this.offsets;
    const blocks = prefix + a.inIndex * entry;
    let c = this.once(a.block, blocks + (a.dataBlocks + a.superBlocks) * this.offsets + 4, "EAIB");
    if (position < a.inIndex) {
      c.at = prefix + position * entry;
      return c.take(entry);
    }
    // Super block s has 2^(s/2) data blocks and min × 2^s elements.
    let i = h5Less(position, a.inIndex);
    const order = BigInt(h5Divide(i, a.min)[0]) + 1n;
    if (order > H5_U64) bad();
    const s = h5Log2(order);
    if (s >= a.direct + a.superBlocks) bad();
    i = h5Less(i, h5Exact(BigInt(a.min) * ((1n << BigInt(s)) - 1n)));
    const elements = a.min * 2 ** Math.ceil(s / 2), [block, inner] = h5Divide(i, elements);
    const pages = Math.floor(elements / a.page), [pageOf, inPage] = h5Divide(inner, a.page);
    prefix += a.offsetBytes;
    if (s < a.direct) {
      let before = 0;
      for (let k = 0; k < s; k++) before += 2 ** (k >> 1);
      c.at = blocks + (before + block) * this.offsets;
    } else {
      c.at = blocks + (a.dataBlocks + s - a.direct) * this.offsets;
      const at = this.address(c);
      if (at === null) return null;
      const count = 2 ** (s >> 1), bitmaps = pages > 1 ? h5Sum([count, Math.ceil(pages / 8)]) : 0;
      c = this.once(at, h5Sum([prefix, 1], [bitmaps, 1], [count, this.offsets], [4, 1]), "EASB");
      if (pages > 1) {
        const page = h5Sum([block, pages], [pageOf, 1]);
        if (!(c.data[prefix + Math.floor(page / 8)] & 0x80 >> page % 8)) return null;
      }
      c.at = prefix + bitmaps + block * this.offsets;
    }
    const data = this.address(c);
    if (data === null) return null;
    if (pages <= 1) {
      c = this.once(data, h5Sum([prefix, 1], [elements, entry], [4, 1]), "EADB");
      c.at = prefix + inner * entry;
      return c.take(entry);
    }
    this.once(data, prefix + 4, "EADB");
    const n = h5Sum([a.page, entry], [4, 1]);
    c = this.once(h5Sum([data, 1], [prefix + 4, 1], [pageOf, n]), n, "");
    c.at = inPage * entry;
    return c.take(entry);
  }
  /** Undo the filters of one chunk and copy the part inside the extent. */
  place(p, at, stored) {
    const { dims, chunk, bytes } = p, rank = dims.length, start = [], extent = [];
    for (let i = 0; i < rank; i++) {
      // Chunks outside the extent remain after a dataset shrinks.
      const first = Number(at[i]) * chunk[i];
      if (first >= dims[i]) return;
      start.push(first);
      extent.push(Math.min(chunk[i], dims[i] - first));
    }
    const { size, mask } = stored.filtered ?? { size: bytes, mask: 0xffffffff }, { filters, type } = p.d;
    this.charge("chunk size", size);
    this.charge("chunk size", bytes);
    let data = this.at(stored.addr, size);
    const edge = p.rawEdges && extent.some((n, i) => n !== chunk[i]);
    for (let i = filters.length - 1; i >= 0; i--) {
      const f = filters[i];
      if (edge || mask >>> i & 1) continue;
      if (f.id === 1) {
        // Checksums of earlier filters follow the elements, so the data may
        // exceed the limit here, but not at the end.
        data = h5Inflate(data, bytes + 4 * filters.slice(0, i).filter(f => f.id === 3).length);
      } else if (f.id === 2) data = h5Unshuffle(data, f.client[0] ?? type.size);
      else if (f.id === 3) {
        if (data.length < 4) h5Invalid("chunk checksum");
        const body = data.subarray(0, data.length - 4);
        if (h5Fletcher32(body) !== h5Stored(data.subarray(body.length))) sciFail("chunk checksum mismatch at address " + stored.addr);
        data = body;
      } else sciFail(h5FilterName(f) + " compression is unsupported");
    }
    if (data.length !== bytes) sciFail("chunk has the wrong size");
    // Copy runs along the last dimension.
    const run = extent[rank - 1] * type.size, row = new Array(rank - 1).fill(0), rows = extent.slice(0, -1);
    do {
      let from = 0, to = 0;
      for (let i = 0; i < rank; i++) {
        const inner = row[i] ?? 0;
        from = from * chunk[i] + inner;
        to = to * dims[i] + start[i] + inner;
      }
      from *= type.size;
      p.out.set(data.subarray(from, from + run), to * type.size);
    } while (h5Advance(row, rows));
  }

  // ---- objects
  walk(addr, path, parents, out) {
    if (parents.includes(addr)) sciFail("group " + path + " links back to one of its parents");
    // The parents of an object are as many as the parts of its path.
    if (parents.length > H5_DEPTH) sciFail("groups are nested too deeply");
    const messages = this.messages(addr);
    this.emit(path, h5Within("HDF5 " + path, () => this.node(path, messages)), out);
    if (!h5IsGroup(messages)) return;
    parents.push(addr);
    for (const link of this.links(messages)) {
      const inner = path.replace(/\/+$/u, "") + "/" + link.name;
      if (link.kind === "hard") this.walk(link.at, inner, parents, out);
      else this.emit(inner, h5PlainNode(inner, link.kind, link.to, []), out);
    }
    parents.pop();
  }
  emit(path, node, out) {
    if (out.length >= H5_OBJECTS) sciFail("file has too many objects");
    this.chargeName(path);
    out.push(node);
  }
  node(path, messages) {
    const attributes = this.attributes(messages);
    if (messages.some(m => m.kind === 8)) return this.datasetNode(path, this.dataset(messages), attributes);
    return h5PlainNode(path, h5IsGroup(messages) ? "group" : "datatype", "", attributes);
  }
  /** (path, node, type, shape, limits, layout, chunk, filters, attributes,
   * reason or link target) */
  datasetNode(path, d, attributes) {
    const { space, type, layout, filters, unsupported } = d;
    const limits = space.limits.map(n => n === null ? -1n : h5Ints([n])[0]);
    return sciTuple(path, "dataset", h5TypeName(type), h5Ints(space.dims), limits, layout.kind,
      h5Ints(layout.kind === "chunked" ? layout.dims : []), filters.map(h5FilterName), attributes, unsupported);
  }
  datasetAt(path) {
    const parts = path.split("/").filter(p => p !== "");
    if (parts.length > H5_DEPTH) sciFail("groups are nested too deeply");
    let messages = this.messages(this.root);
    for (const part of parts) {
      const link = this.links(messages).find(l => l.name === part);
      if (!link) sciFail("unknown HDF5 dataset: " + path);
      if (link.kind === "soft") sciFail("HDF5 link " + part + " to " + link.to + " is not followed");
      if (link.kind !== "hard") sciFail("HDF5 external link " + part + " is unsupported");
      messages = this.messages(link.at);
    }
    if (!messages.some(m => m.kind === 8)) sciFail("HDF5 object " + path + " is not a dataset");
    return h5Within("HDF5 dataset " + path, () => {
      const attributes = this.attributes(messages), d = this.dataset(messages);
      if (d.unsupported) sciFail(d.unsupported);
      // The attributes have their own allowance.
      this.left.element = SCI_ELEMENTS;
      this.left.decoded = SCI_DECODED;
      const values = this.values(d.type, this.read(d));
      return typeof values === "string" ? sciFail(values) : sciTuple(this.datasetNode(path, d, attributes), ...values);
    });
  }
}
function h5Trim(s, pad) {
  let end = s.length;
  while (end > 0 && s[end - 1] === pad) end--;
  return s.subarray(0, end);
}
/** Name the object that an error belongs to. */
function h5Within(what, run) {
  try { return run(); } catch (e) { throw e instanceof SciError ? new SciError(what + ": " + e.message) : e; }
}

function hdf5Op(op, [data, path]) {
  let bytes;
  try {
    bytes = sciBytes(data);
    const file = new H5File(bytes);
    if (op === "SciFormat.hdf5_decode") return variant("Ok", [file.datasetAt(path)]);
    const nodes = [];
    file.walk(file.root, "/", [], nodes);
    return variant("Ok", [sciTuple(BigInt(file.version), nodes)]);
  } catch (e) {
    if (e instanceof SciError) return variant("Err", [!bytes || e.message.includes("HDF5") ? e.message : "HDF5: " + e.message]);
    throw e;
  }
}

export { hdf5Op };
import { CompressError, compUnzlib } from "../javascript/compress.mjs";
import {
  SCI_BYTES, SCI_DECODED, SCI_ELEMENTS, SciCursor, SciError, sciBytes, sciFail, sciTuple, sciUnpackFloats, sciUnpackInts,
  sciUtf8,
} from "./science.mjs";
import { variant } from "./values.mjs";
