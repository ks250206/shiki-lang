// ADR 0354 (#660). Scalar positions of immutable UTF-8 text.
//
// Every query below looks only at published bytes, which never change, so
// what it learns is cached in the allocation and stays true for all views:
//  - `ascii_prefix`: this many leading bytes are known to be ASCII. Inside
//    the prefix a scalar index is a byte offset.
//  - `pending`: a rank directory, built only when a view longer than
//    TEXT_BLOCK bytes leaves the ASCII prefix. The slot is otherwise unused
//    until the last release (see `drop_index`).
// Both only grow. Readers in several workers may extend them at once.
#ifndef SHIKI_TEXT_SCAN
#define SHIKI_TEXT_SCAN(bytes) ((void)0) // The C tests count scanned bytes.
#endif
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
#define text_load(p) \
  ((size_t)_InterlockedCompareExchange64((volatile __int64 *)(p), 0, 0))
#define text_store(p, v) \
  ((void)_InterlockedExchange64((volatile __int64 *)(p), (__int64)(v)))
#elif defined(SHIKI_PARALLEL)
#define text_load(p) __atomic_load_n(p, __ATOMIC_ACQUIRE)
#define text_store(p, v) __atomic_store_n(p, v, __ATOMIC_RELAXED)
#else
#define text_load(p) (*(p))
#define text_store(p, v) ((void)(*(p) = (v)))
#endif
// Raise a monotone counter. The release makes the marks below it visible.
static void text_raise(size_t *p, size_t value) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  size_t seen = text_load(p);
  while (seen < value) {
    size_t old = (size_t)_InterlockedCompareExchange64(
        (volatile __int64 *)p, (__int64)value, (__int64)seen);
    if (old == seen) return;
    seen = old;
  }
#elif defined(SHIKI_PARALLEL)
  size_t seen = __atomic_load_n(p, __ATOMIC_RELAXED);
  while (seen < value &&
         !__atomic_compare_exchange_n(p, &seen, value, 0, __ATOMIC_RELEASE, __ATOMIC_RELAXED)) {}
#else
  if (*p < value) *p = value;
#endif
}

// The input is a verified Char (a Unicode scalar, including U+0000).
static size_t char_width(U c) {
  return c < 128 ? 1 : c < 2048 ? 2 : c < 65536 ? 3 : 4;
}
static size_t encode_char(U c, unsigned char *out) {
  size_t n = char_width(c);
  for (size_t i = n; --i; c >>= 6) out[i] = (unsigned char)(128 | (c & 63));
  out[0] = (unsigned char)((n == 1 ? 0 : n == 2 ? 192 : n == 3 ? 224 : 240) | c);
  return n;
}

#define TEXT_ONES UINT64_C(0x0101010101010101)
static uint64_t text_word(const unsigned char *p) {
  uint64_t w;
  memcpy(&w, p, sizeof w);
  return w;
}
// Continuation bytes are 10xxxxxx. The result is independent of endianness.
static size_t text_starts(uint64_t w) {
  uint64_t tail = (w >> 7) & ~(w >> 6) & TEXT_ONES;
  return 8 - (size_t)((tail * TEXT_ONES) >> 56);
}
static size_t scalars(const unsigned char *p, size_t len) {
  size_t n = 0, i = 0;
  SHIKI_TEXT_SCAN(len);
  for (; len - i >= 8; i += 8) n += text_starts(text_word(p + i));
  for (; i < len; ++i) n += (p[i] & 192) != 128;
  return n;
}
// The byte offset of scalar `index` in p[0..len), or `len` past the end.
static size_t scalar_at(const unsigned char *p, size_t len, size_t index) {
  size_t i = 0;
  while (len - i >= 8) {
    size_t n = text_starts(text_word(p + i));
    if (n > index) break;
    index -= n;
    i += 8;
  }
  for (; i < len; ++i)
    if ((p[i] & 192) != 128 && !index--) break;
  SHIKI_TEXT_SCAN(i);
  return i;
}

// Is the range [base, base + n) of a view of `len` bytes ASCII? Extends the
// shared prefix, so each byte is examined once however many views ask. A
// short view that starts beyond the prefix is left to a direct scan.
#define TEXT_BLOCK ((size_t)256)
static int text_ascii(Header *h, size_t base, size_t n, size_t len) {
  // Literal headers have a complete prefix, no writable cache.
  if (immortal(h)) return base + n <= buffer(h)->ascii_prefix;
  size_t prefix = text_load(&buffer(h)->ascii_prefix), end = base + n;
  if (end <= prefix) return 1;
  if (base > prefix && len <= TEXT_BLOCK) return 0;
  const unsigned char *p = (const unsigned char *)h->fields;
  size_t at = prefix;
  while (end - at >= 8 && !(text_word(p + at) & (TEXT_ONES << 7))) at += 8;
  while (at < end && p[at] < 128) ++at;
  SHIKI_TEXT_SCAN(at - prefix);
  if (at > prefix) text_raise(&buffer(h)->ascii_prefix, at);
  return at == end;
}

// marks[i] is the number of scalars that start before byte i * TEXT_BLOCK
// of the allocation, for i <= ready. One word per 256 bytes of capacity.
typedef struct {
  size_t ready;
  size_t marks[];
} TextIndex;
// Complete blocks up to byte `end`. Returns NULL when memory is short: the
// caller then scans, and no text operation gains a new failure.
static const size_t *text_index(Header *h, size_t end) {
  if (immortal(h)) {
    // literal_header emits complete marks after the 8-byte-aligned
    // NUL-terminated payload. Only long non-ASCII text reaches here.
    size_t padded = (buffer(h)->text_len + 8) & ~(size_t)7;
    // Earlier ABI v3 literals have capacity == text_len and no table.
    if (buffer(h)->capacity < padded + (buffer(h)->text_len / TEXT_BLOCK + 1) * sizeof(size_t)) return NULL;
    return (const size_t *)((const unsigned char *)(buffer(h) + 1) + padded);
  }
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  TextIndex *t = _InterlockedCompareExchangePointer((void *volatile *)&buffer(h)->index, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  TextIndex *t = (TextIndex *)__atomic_load_n(&buffer(h)->index, __ATOMIC_ACQUIRE);
#else
  TextIndex *t = (TextIndex *)buffer(h)->index;
#endif
  if (!t) {
    // The capacity is fixed while the allocation can be shared.
    t = malloc(sizeof *t + (buffer(h)->capacity / TEXT_BLOCK + 1) * sizeof(size_t));
    if (!t) return NULL;
    t->ready = t->marks[0] = 0;
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    TextIndex *seen = _InterlockedCompareExchangePointer((void *volatile *)&buffer(h)->index, t, NULL);
    if (seen) { free(t); t = seen; }
#elif defined(SHIKI_PARALLEL)
    Header *seen = NULL;
    if (!__atomic_compare_exchange_n(&buffer(h)->index, &seen, (Header *)t, 0,
                                     __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
      free(t);
      t = (TextIndex *)seen;
    }
#else
    buffer(h)->index = (Header *)t;
#endif
  }
  size_t i = text_load(&t->ready), last = end / TEXT_BLOCK;
  if (i < last) {
    // Concurrent builders store equal marks.
    const unsigned char *p = (const unsigned char *)h->fields;
    size_t n = text_load(&t->marks[i]);
    for (; i < last; ++i) {
      n += scalars(p + i * TEXT_BLOCK, TEXT_BLOCK);
      text_store(&t->marks[i + 1], n);
    }
    text_raise(&t->ready, last);
  }
  return t->marks;
}
static const unsigned char *text_bytes(const Header *h) {
  return immortal(h) ? (const unsigned char *)(buffer(h) + 1) : (const unsigned char *)h->fields;
}
static size_t text_mark(const Header *h, const size_t *marks, size_t i) {
  // Even a read via InterlockedCompareExchange64 requires writable memory.
  return immortal(h) ? marks[i] : text_load(&marks[i]);
}
static size_t text_rank(const Header *h, const size_t *marks, size_t at) {
  size_t block = at / TEXT_BLOCK;
  return text_mark(h, marks, block) +
         scalars(text_bytes(h) + block * TEXT_BLOCK, at % TEXT_BLOCK);
}
// The byte where scalar `rank` of the allocation starts, or `end`. The
// index covers `end`, and `rank` is at or after byte `base`.
static size_t text_select(const Header *h, const size_t *marks, size_t base, size_t end, size_t rank) {
  size_t lo = base / TEXT_BLOCK, hi = end / TEXT_BLOCK + 1;
  while (lo + 1 < hi) {
    size_t mid = lo + (hi - lo) / 2;
    if (text_mark(h, marks, mid) <= rank) lo = mid;
    else hi = mid;
  }
  size_t from = lo * TEXT_BLOCK, len = end - from;
  if (len > TEXT_BLOCK) len = TEXT_BLOCK;
  return from + scalar_at(text_bytes(h) + from, len, rank - text_mark(h, marks, lo));
}
static size_t text_base(Slot v) {
  return (size_t)((const unsigned char *)v.ptr - text_bytes(v.owner));
}

static size_t length(Slot v) {
  if (v.kind != TEXT) return v.u.len;
  size_t len = v.u.len;
  if (v.owner) {
    size_t base = text_base(v);
    if (text_ascii(v.owner, base, len, len)) return len;
    const size_t *t = len > TEXT_BLOCK ? text_index(v.owner, base + len) : NULL;
    if (t) return text_rank(v.owner, t, base + len) - text_rank(v.owner, t, base);
  }
  return scalars(v.ptr, len);
}
// The offset of element `i`, or the end for any larger index.
static size_t offset(Slot v, size_t i) {
  size_t len = v.u.len;
  if (v.kind != TEXT) return i;
  if (i >= len) return len; // A scalar takes at least one byte.
  if (v.owner) {
    size_t base = text_base(v);
    if (text_ascii(v.owner, base, i, len)) return i;
    const size_t *t = len > TEXT_BLOCK ? text_index(v.owner, base + len) : NULL;
    if (t) return text_select(v.owner, t, base, base + len, text_rank(v.owner, t, base) + i) - base;
  }
  return scalar_at(v.ptr, len, i);
}
// The byte offset of scalar `index`, the byte length for the scalar count,
// or -1. Only this form reports an index beyond the end.
static int64_t char_offset(Slot v, int64_t index) {
  if (index < 0 || (uint64_t)index > v.u.len) return -1;
  size_t at = offset(v, (size_t)index);
  return at == v.u.len && length(v) != (size_t)index ? -1 : (int64_t)at;
}
// Scalars start..<end of a text as a byte range. False when out of bounds,
// after setting `count` to the length for the diagnostic.
static int text_range(Slot v, int64_t start, int64_t end, size_t *from, size_t *to, size_t *count) {
  if (start >= 0 && end >= start && (uint64_t)end <= v.u.len && v.owner &&
      text_ascii(v.owner, text_base(v), (size_t)end, v.u.len)) {
    *from = (size_t)start;
    *to = (size_t)end;
    return 1;
  }
  *count = length(v);
  if (start < 0 || end < start || (uint64_t)end > *count) return 0;
  *from = offset(v, (size_t)start);
  size_t rest = v.u.len - *from, n = (size_t)(end - start);
  // A short range ends close to its start.
  *to = n <= TEXT_BLOCK / 4
            ? *from + scalar_at((const unsigned char *)v.ptr + *from, rest, n)
            : offset(v, (size_t)end);
  return 1;
}

// An owned String result. A small part must not keep a large allocation
// alive, so it gets its own bytes. Parts of at least 1/64 of the allocation
// still share it, as do all parts of an allocation up to 4 KiB. A part
// therefore retains at most 4 KiB or 64 times its own length.
static int text_detached(Slot v) {
  return v.owner && !immortal(v.owner) && buffer(v.owner)->capacity > 4096 && v.u.len < buffer(v.owner)->capacity / 64;
}
static int copy_text_part(Frame *f, Slot v, Slot *out) {
  Header *h = allocate_text(f, v.u.len);
  if (!h) return 0;
  if (v.u.len) rt_copy(f->counts, h->fields, v.ptr, v.u.len);
  *out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = v.u.len};
  return 1;
}
static int text_part(Frame *f, Slot a, size_t from, size_t to, Slot *out) {
  Slot v = a;
  v.ptr = (const char *)a.ptr + from;
  v.u.len = to - from;
  if (!text_detached(v)) {
    *out = retain(f, v);
    return 1;
  }
  return copy_text_part(f, v, out);
}

// Strict RFC 3629 UTF-8 validation with an 8-byte ASCII fast path (#780).
static int valid_utf8(const unsigned char *p, size_t n) {
  size_t i = 0;
  while (i < n) {
    while (n - i >= 8 && !(text_word(p + i) & (TEXT_ONES << 7))) i += 8;
    if (i >= n) break;
    unsigned c = p[i];
    if (c < 128) {
      ++i;
    } else if (c >= 194 && c <= 223) {
      if (n - i < 2 || (p[i + 1] & 192) != 128) return 0;
      i += 2;
    } else if (c >= 224 && c <= 239) {
      if (n - i < 3) return 0;
      unsigned b1 = p[i + 1], b2 = p[i + 2];
      if ((b1 & 192) != 128 || (b2 & 192) != 128) return 0;
      if ((c == 224 && b1 < 160) || (c == 237 && b1 >= 160)) return 0;
      i += 3;
    } else if (c >= 240 && c <= 244) {
      if (n - i < 4) return 0;
      unsigned b1 = p[i + 1], b2 = p[i + 2], b3 = p[i + 3];
      if ((b1 & 192) != 128 || (b2 & 192) != 128 || (b3 & 192) != 128) return 0;
      if ((c == 240 && b1 < 144) || (c == 244 && b1 >= 144)) return 0;
      i += 4;
    } else {
      return 0;
    }
  }
  return 1;
}

// A temporary Option[String] for a map key. Use the same scalar boundaries
// as string_substring, including end == length and an empty suffix. Only
// the probe may keep a short view of a large buffer; upsert_view applies
// text_part before publishing a new key.
static RT_INLINE Slot substring_key(Frame *f, Slot text, int64_t start, int64_t end) {
  size_t lo, hi, count;
  if (!text_range(text, start, end, &lo, &hi, &count)) return (Slot){.kind = NICHE_OPT};
  Slot v = f ? retain(f, text) : borrow_slot(text);
  v.kind = NICHE_OPT;
  v.inner = TEXT;
  v.ptr = (const char *)text.ptr + lo;
  v.u.len = hi - lo;
  return v;
}
