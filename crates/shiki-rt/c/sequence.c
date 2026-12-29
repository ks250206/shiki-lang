/* Whole-array forms of the prelude's ordering and traversal functions
   (ADR 0282). `native_codegen/sequence.rs` selects them at function entry
   by name; SIMD_FALLBACK runs the verified Core body instead. */
enum { SEQ_SORTED = 1, SEQ_KEYED, SEQ_REVERSE, SEQ_RANGE, SEQ_KEYS, SEQ_VALUES,
       SEQ_CONCAT, SEQ_JOIN, SEQ_PARSE_F64, SEQ_SPLIT, SEQ_REPLACE,
       SEQ_FFT, SEQ_IFFT, SEQ_RFFT, SEQ_IRFFT, SEQ_SORT_BY, SEQ_PAR_MAP, SEQ_PAR_PARTIALS,
       SEQ_PACK_INT, SEQ_PACK_REAL, SEQ_UNPACK_INT, SEQ_UNPACK_REAL,
       SEQ_IS_MATCH, SEQ_FIND, SEQ_FIND_ALL, SEQ_REPLACE_ALL };

typedef struct { uint64_t key, at; } SeqKey;

/* An order-preserving word for Int and F64. As in cmp_f64, -0 precedes +0
   and every NaN is the same key after all numbers. */
static uint64_t seq_key(int64_t word, int real) {
  uint64_t x = (uint64_t)word, sign = UINT64_C(1) << 63;
  if (!real) return x ^ sign;
  if ((x & ~sign) > UINT64_C(0x7ff0000000000000)) return UINT64_MAX;
  return x & sign ? ~x : x | sign;
}

/* The first eight bytes, first byte highest. Equal words need a full
   comparison: the padding is not told apart from a NUL. */
static uint64_t seq_prefix(Slot v) {
  const unsigned char *p = v.ptr;
  uint64_t x = 0;
  for (size_t i = 0; i < 8; ++i) x = x << 8 | (i < v.u.len ? p[i] : 0);
  return x;
}

/* Stable LSD radix sort between two fixed buffers. A digit shared by all
   keys needs no pass, so small ranges take few of them. */
static SeqKey *seq_radix(Counts *counts, SeqKey *src, SeqKey *tmp, size_t n) {
  size_t(*digits)[256] = rt_calloc(counts, 8, sizeof *digits);
  if (!digits) return NULL;
  for (size_t i = 0; i < n; ++i)
    for (unsigned d = 0; d < 8; ++d) ++digits[d][src[i].key >> (8 * d) & 255];
  for (unsigned d = 0; d < 8; ++d) {
    size_t *count = digits[d], sum = 0;
    if (count[src[0].key >> (8 * d) & 255] == n) continue;
    for (unsigned k = 0; k < 256; ++k) {
      size_t next = sum + count[k];
      count[k] = sum;
      sum = next;
    }
    for (size_t i = 0; i < n; ++i) tmp[count[src[i].key >> (8 * d) & 255]++] = src[i];
    SeqKey *swap = src;
    src = tmp;
    tmp = swap;
  }
  free(digits);
  return src;
}

/* Stable bottom-up merge sort of `n` keys between the same two buffers.
   Elements are compared as (earlier, later), like `sort_indices`. Returns
   the sorted buffer, or NULL if a comparison ran out of memory. */
static SeqKey *seq_merge(Counts *counts, Slot xs, SeqKey *src, SeqKey *tmp, size_t n) {
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = step < n - start ? start + step : n;
      size_t end = step < n - mid ? mid + step : n;
      size_t l = start, r = mid, j = start;
      while (l < mid && r < end) {
        int64_t cmp;
        if (!value_compare(counts, logical_field(xs, src[l].at), logical_field(xs, src[r].at), 1, &cmp))
          return NULL;
        tmp[j++] = cmp <= 0 ? src[l++] : src[r++];
      }
      while (l < mid) tmp[j++] = src[l++];
      while (r < end) tmp[j++] = src[r++];
    }
    SeqKey *swap = src;
    src = tmp;
    tmp = swap;
  }
  return src;
}

/* The stable ascending order of `xs`, in `*block`. NULL if out of memory. */
static SeqKey *seq_order(Counts *counts, Slot xs, size_t n, SeqKey **block) {
  if (n > SIZE_MAX / 2 / sizeof(SeqKey)) return NULL;
  SeqKey *src = *block = rt_malloc(counts, 2 * n * sizeof(SeqKey)), *tmp;
  if (!src) return NULL;
  tmp = src + n;
  U kind = logical_field(xs, 0).kind;
  int real = kind == FLOAT64, text = kind == TEXT;
  if (!real && !text && kind != INTEGER) {
    for (size_t i = 0; i < n; ++i) src[i] = (SeqKey){0, i};
    return seq_merge(counts, xs, src, tmp, n);
  }
  int rising = 1;
  for (size_t i = 0; i < n; ++i) {
    Slot v = real && real_storage(xs) ? real_at(xs, i) : array_item(xs, i);
    src[i] = (SeqKey){text ? seq_prefix(v) : seq_key(v.word, real), i};
    if (i && src[i].key < src[i - 1].key) rising = 0;
  }
  if (!rising && n < 64) {
    for (size_t i = 1; i < n; ++i) {
      SeqKey x = src[i];
      size_t j = i;
      for (; j && src[j - 1].key > x.key; --j) src[j] = src[j - 1];
      src[j] = x;
    }
  } else if (!rising) {
    src = seq_radix(counts, src, tmp, n);
    if (!src) return NULL;
    tmp = src == *block ? *block + n : *block;
  }
  for (size_t i = 0; text && i < n;) {
    size_t end = i + 1;
    while (end < n && src[end].key == src[i].key) ++end;
    if (end - i > 1) {
      SeqKey *run = seq_merge(counts, xs, src + i, tmp + i, end - i);
      if (!run) return NULL;
      if (run != src + i) rt_copy(counts, src + i, run, (end - i) * sizeof(SeqKey));
    }
    i = end;
  }
  return src;
}

/* An array of `n` words as packed lanes. */
static int64_t *seq_words(Frame *f, Header **h, size_t n) {
  *h = simd_packed(f, n, sizeof(int64_t), int_lanes);
  return *h ? (int64_t *)(*h)->fields : NULL;
}

#if defined(__GNUC__) || defined(__clang__)
#define SEQ_FETCH(p) __builtin_prefetch(p)
#else
#define SEQ_FETCH(p) ((void)(p))
#endif

/* Share the elements of `xs` in `order`. The reads jump around memory:
   fetch each Slot, and then the header it retains, a few elements ahead. */
static void seq_gather(Frame *f, Slot *out, Slot xs, const SeqKey *order, size_t n) {
  const Slot *from = description(xs.owner)->stride == sizeof(Slot) ? xs.ptr : NULL;
  for (size_t i = 0; i < n; ++i) {
    if (from && n - i > 16) {
      SEQ_FETCH(from + order[i + 16].at);
      SEQ_FETCH(from[order[i + 8].at].owner);
    }
    out[i] = retain(f, logical_field(xs, order[i].at));
  }
}

// A permutation of a compact view owns its embedded references, not the
// source column. Rebuild the depth from the selected rows only.
static Header *seq_rows(Frame *f, Slot xs, const SeqKey *order, size_t n) {
  const Desc *d = xs.owner->desc;
  Header *h = new_elements(f, *d, n);
  if (!h) return NULL;
  for (size_t i = 0; i < n; ++i) {
    size_t from = order ? order[i].at : n - 1 - i;
    void *row = element_at(h, i);
    rt_copy(f->counts, row, (const char *)xs.ptr + from * d->stride, d->stride);
    pin_row(f, d, row);
  }
  h->len = n;
  compact_depth(h);
  return h;
}

// Consume the order workspace on every path, including failed allocation.
static int seq_permute(Frame *f, const Site *s, Slot xs, SeqKey *order, SeqKey *block) {
  size_t n = xs.u.len;
  Header *h = NULL;
  if (n && !order) goto done;
  if (compact(storage(xs.owner))) {
    h = seq_rows(f, xs, order, n);
    free(block);
    if (!h) return -1;
    f->slots[s->dst] = array_view(h);
    return 1;
  }
  if (n && logical_field(xs, 0).kind == INTEGER) {
    int64_t *out = seq_words(f, &h, n);
    if (!out) goto done;
    for (size_t i = 0; i < n; ++i) out[i] = array_item(xs, order[i].at).word;
  } else if (real_storage(xs)) {
    h = simd_packed(f, n, 8, wide_lanes);
    if (!h) goto done;
    for (size_t i = 0; i < n; ++i) put_wide_word(h->fields, i, real_at(xs, order[i].at).word);
  } else {
    h = simd_new(f, n);
    if (!h) goto done;
    seq_gather(f, h->fields, xs, order, n);
    free(block);
    simd_result(f, s, h);
    return 1;
  }
  free(block);
  simd_array(f, s, h, n);
  return 1;
done:
  free(block);
  return -1;
}

static int seq_sort(Frame *f, const Site *s, Slot xs, Slot keys) {
  SeqKey *block = NULL;
  SeqKey *order = xs.u.len ? seq_order(f->counts, keys, xs.u.len, &block) : NULL;
  return seq_permute(f, s, xs, order, block);
}

static int seq_reverse(Frame *f, const Site *s, Slot xs, size_t n) {
  if (compact(storage(xs.owner))) {
    Header *rows = seq_rows(f, xs, NULL, n);
    if (!rows) return -1;
    f->slots[s->dst] = array_view(rows);
    return 1;
  }
  Storage d = simd_layout(xs);
  Header *h = d ? simd_packed(f, n, description(xs.owner)->stride, d) : simd_new(f, n);
  if (!h) return -1;
  if (!d) {
    for (size_t i = 0; i < n; ++i) h->fields[i] = retain(f, logical_field(xs, n - 1 - i));
    simd_result(f, s, h);
    return 1;
  }
  if (description(h)->stride == 1) {
    const uint8_t *from = xs.ptr;
    uint8_t *to = (uint8_t *)h->fields;
    for (size_t i = 0; i < n; ++i) to[i] = from[n - 1 - i];
  } else if (description(h)->stride == sizeof(int64_t) && d == int_lanes) {
    const int64_t *from = xs.ptr;
    int64_t *to = (int64_t *)h->fields;
    for (size_t i = 0; i < n; ++i) to[i] = from[n - 1 - i];
  } else {
    for (size_t i = 0; i < n; ++i) write_real(h, i, real_at(xs, n - 1 - i).word);
  }
  simd_array(f, s, h, n);
  return 1;
}

/* The ordered index of a map version, through the same keys as `sorted`. */
static int seq_index(Counts *counts, Slot root) {
  Table *t = (Table *)root.owner;
  size_t n = t->count;
  if (sorted_buckets(t)) return 1;
  if (n < 64 || n > (SIZE_MAX - sizeof(Order)) / 2 / sizeof(Slot)) return prepare_order(counts, root);
  Order *order = rt_malloc(counts, sizeof(Order) + n * sizeof(Rank));
  Rank *found = rt_malloc(counts, n * sizeof(Rank));
  Slot *keys = rt_malloc(counts, n * sizeof(Slot));
  SeqKey *block = NULL, *sorted = NULL;
  if (order && found && keys) {
    table_ranks(t, found);
    for (size_t i = 0; i < n; ++i) keys[i] = rank_key(t, found[i]);
    Desc desc = describe(sizeof(Slot));
    Header h = {.desc = &desc, .fields = keys, .len = n};
    sorted = seq_order(counts, (Slot){.kind = ARRAY, .owner = &h, .ptr = keys, .u.len = n}, n, &block);
  }
  if (sorted) {
    order->strong = 1;
    for (size_t i = 0; i < n; ++i) order->ranks[i] = found[sorted[i].at];
    publish_order(t, order, n);
  } else {
    free(order);
  }
  free(block);
  free(keys);
  free(found);
  return sorted != NULL;
}

/* The keys or values of a hashed WgTree in key order. The index is shared
   by later traversals of the same version. */
static int seq_tree(Frame *f, const Site *s, Slot root, size_t field) {
  if (!hashed(root) || !root.word) return 0;
  if (!seq_index(f->counts, root)) return -1;
  const Rank *order = tree_order(root);
  size_t n = root.u.len;
  Header *h;
  if (ordered_field(root, order[0], field).kind == INTEGER) {
    int64_t *out = seq_words(f, &h, n);
    if (!out) return -1;
    size_t i = 0;
    for (; i < n; ++i) {
      Slot item = ordered_field(root, order[i], field);
      if (item.kind != INTEGER) break;
      out[i] = item.word;
    }
    if (i == n) {
      simd_array(f, s, h, n);
      return 1;
    }
    // A widened column can contain tracked reals or owned values.
    Slot partial = {.owner = h};
    release(f, &partial);
  }
  h = simd_new(f, n);
  if (!h) return -1;
  for (size_t i = 0; i < n; ++i) h->fields[i] = retain(f, ordered_field(root, order[i], field));
  simd_result(f, s, h);
  return 1;
}

static Storage seq_layout(Slot v) {
  if (v.kind == BYTE_ARRAY) return int_lanes;
  return pair_storage(v) ? complex_lanes : simd_layout(v);
}

/* Append to an initialized prefix. Only the new children contribute to
   this scan, even when the prefix contains deeply nested values. */
static void seq_append(Frame *f, Header *h, size_t at, Slot src) {
  size_t n = src.u.len;
  if (!n) return;
  if (description(h)->stride == sizeof(Slot)) {
    for (size_t i = 0; i < n; ++i) {
      Slot child = retain(f, logical_field(src, i));
      h->fields[at + i] = child;
      U d = depth(child) + 1;
      if (d > h->depth) h->depth = d;
    }
    h->len = at + n;
  } else if (src.kind == BYTE_ARRAY) {
    const unsigned char *bytes = src.ptr;
    for (size_t i = 0; i < n; ++i) write_integer(h, at + i, bytes[i]);
  } else {
    simd_put(f->counts, h, at, src, 0, n);
    return;
  }
  if (f->counts) f->counts->copy_bytes += n * description(h)->stride;
}

/* A binary32 tensor view mixed with wide F64 widens once. Other mixed
   layouts go through logical Slots, including AD values whose inner word
   identifies a tape entry. */
static int seq_concat(Frame *f, const Site *s, Slot a, Slot b) {
  if ((a.kind != ARRAY && a.kind != BYTE_ARRAY) ||
      (b.kind != ARRAY && b.kind != BYTE_ARRAY)) return 0;
  if (!b.u.len || (!a.u.len && b.kind != BYTE_ARRAY)) {
    f->slots[s->dst] = retain(f, b.u.len ? b : a);
    return 1;
  }
  if (b.u.len > SIZE_MAX - a.u.len) return -1;
  size_t n = a.u.len + b.u.len;
  /* Keep a partial line plus the next chunk byte-addressable. Copy only
     the visible ranges, even for overlapping views of the same owner.
     Bound copying to twice the appended length: repeated small appends
     switch to the geometrically growing integer buffer below. */
  if (a.kind == BYTE_ARRAY && b.kind == BYTE_ARRAY && a.u.len <= b.u.len) {
    Header *h = allocate_text(f, n);
    if (!h) return -1;
    if (a.u.len) rt_copy(f->counts, h->fields, a.ptr, a.u.len);
    rt_copy(f->counts, (char *)h->fields + a.u.len, b.ptr, b.u.len);
    if (a.owner && !unique(a.owner)) cow(f->counts, a.u.len);
    f->slots[s->dst] = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
  }
  if (a.u.len && compact(storage(a.owner)) && storage(a.owner) == storage(b.owner) &&
      element_matches(a.owner->desc, array_item(b, 0))) {
    Header *h = a.owner;
    size_t width = h->desc->stride;
    if (n > SIZE_MAX / width) return -1;
    if (h != b.owner && !a.borrowed && unique(h) && a.ptr == h->fields &&
        a.u.len == h->len && h->layout == PAYLOAD_SEPARATE) {
      if (n > buffer(h)->capacity) {
        size_t cap = n + n / 2;
        if (cap < n || cap > SIZE_MAX / width) return -1;
        void *next = rt_realloc(f->counts, h->fields, cap * width);
        if (!next) return -1;
        if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * width;
        h->fields = next;
        buffer(h)->capacity = cap;
      }
      (void)take(&f->slots[s->ids[0]]);
    } else {
      h = new_elements(f, *a.owner->desc, n);
      if (!h) return -1;
      clone_elements(f, h, a, a.u.len, !unique(a.owner));
      h->len = a.u.len;
      compact_depth(h);
    }
    rt_copy(f->counts, element_at(h, a.u.len), b.ptr, b.u.len * width);
    for (size_t i = a.u.len; i < n; ++i) {
      pin_row(f, h->desc, element_at(h, i));
      U k = child_depth(h, i) + 1;
      if (k > h->depth) h->depth = k;
    }
    h->len = n;
    f->slots[s->dst] = array_view(h);
    return 1;
  }
  Storage other = seq_layout(b), d = a.u.len ? seq_layout(a) : other;
  if (d != other)
    d = (d == narrow_lanes && other == wide_lanes) ||
        (d == wide_lanes && other == narrow_lanes) ? wide_lanes : SLOT_STORAGE;
  size_t width = !d ? sizeof(Slot) : d == int_lanes ? sizeof(int64_t) :
                 d == wide_lanes ? sizeof(double) : lane_width(a);
  Header *h = a.owner;
  /* As for push, a Slot view must cover every owned child. Never invalidate
     a borrowed source or a self-extension by reallocating its owner. */
  if (a.kind == ARRAY && h && h != b.owner && !a.borrowed && unique(h) &&
      h->layout == PAYLOAD_SEPARATE && a.ptr == h->fields && description(h)->stride == width &&
      (d ? storage(h) == d : !text_options(a) && a.u.len == h->len)) {
    if (n > buffer(h)->capacity) {
      size_t cap = n + n / 2;
      if (cap < n || cap > SIZE_MAX / width) return -1;
      void *next = rt_realloc(f->counts, h->fields, cap * width);
      if (!next) return -1;
      if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * width;
      h->fields = next;
      buffer(h)->capacity = cap;
    }
    (void)take(&f->slots[s->ids[0]]);
  } else {
    h = d ? simd_packed(f, n, width, d) : simd_new(f, n);
    if (!h) return -1;
    if (d == complex_lanes) h->depth = 2;
    if (a.owner && !unique(a.owner)) cow(f->counts, a.u.len * width);
    seq_append(f, h, 0, a);
  }
  seq_append(f, h, a.u.len, b);
  simd_array(f, s, h, n);
  return 1;
}

#if !defined(SHIKI_NO_SPLIT) || !defined(SHIKI_NO_REPLACE)
// Valid UTF-8 needles can start only at scalar boundaries. The empty
// needle visits every boundary, including both ends and the sole one of "".
static size_t seq_match(Slot text, Slot sep, size_t *cursor) {
  const unsigned char *p = text.ptr, *q = sep.ptr;
  size_t i = *cursor, n = text.u.len, m = sep.u.len;
  if (!m) {
    if (i > n) return SIZE_MAX;
    do { ++*cursor; } while (*cursor < n && (p[*cursor] & 0xc0) == 0x80);
    return i;
  }
  while (m <= n - i) {
    const unsigned char *hit = memchr(p + i, *q, n - i - m + 1);
    if (!hit) break;
    i = (size_t)(hit - p);
    if (m == 1 || !memcmp(hit + 1, q + 1, m - 1)) {
      *cursor = i + m;
      return i;
    }
    ++i;
  }
  return SIZE_MAX;
}

static size_t seq_matches(Slot text, Slot sep) {
  if (!sep.u.len) return scalars(text.ptr, text.u.len) + 1;
  size_t cursor = 0, count = 0;
  while (seq_match(text, sep, &cursor) != SIZE_MAX) ++count;
  return count;
}
#endif

#ifndef SHIKI_NO_SPLIT
static int seq_split(Frame *f, const Site *s, Slot text, Slot sep) {
  Desc d;
  if (!element_desc(text, &d)) return 0;
  size_t count = seq_matches(text, sep), cursor = 0, last = 0;
  Header *h = new_elements(f, d, count + 1);
  if (!h) return -1;
  View *parts = (View *)h->fields;
  for (size_t i = 0; i <= count; ++i) {
    size_t end = i == count ? text.u.len : seq_match(text, sep, &cursor);
    Slot v;
    if (!text_part(f, text, last, end, &v)) {
      Slot partial = array_view(h);
      release(f, &partial);
      return -1;
    }
    parts[h->len++] = (View){v.owner, v.ptr, v.u.len};
    last = end + sep.u.len;
  }
  f->slots[s->dst] = array_view(h);
  return 1;
}
#endif

#ifndef SHIKI_NO_REPLACE
static int seq_replace(Frame *f, const Site *s, Slot text, Slot sep, Slot to) {
  enum { SEQ_TEXT_LIMIT = 16777216 };
  size_t count = seq_matches(text, sep), cursor = 0, last = 0;
  size_t kept = text.u.len - count * sep.u.len;
  // Leave the precise (potentially wider than Int) diagnostic to WgFail.
  if (kept > SEQ_TEXT_LIMIT || (count && to.u.len > (SEQ_TEXT_LIMIT - kept) / count)) return 0;
  Slot result;
  if (!count) result = retain(f, text);
  else {
    size_t n = kept + count * to.u.len;
    Header *h = allocate_text(f, n);
    if (!h) return -1;
    char *p = (char *)h->fields;
    for (size_t i = 0; i <= count; ++i) {
      size_t end = i == count ? text.u.len : seq_match(text, sep, &cursor);
      if (end > last) {
        memcpy(p, (const char *)text.ptr + last, end - last);
        p += end - last;
      }
      if (i < count && to.u.len) {
        memcpy(p, to.ptr, to.u.len);
        p += to.u.len;
      }
      last = end + sep.u.len;
    }
    if (f->counts) f->counts->copy_bytes += n;
    result = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
  }
  Header *ok = allocate_fixed(f, 1);
  if (!ok) { release(f, &result); return -1; }
  ok->desc->name = "WgOk";
  ok->fields[0] = result;
  ok->depth = ok->len = 1;
  f->slots[s->dst] = (Slot){.kind = VARIANT, .owner = ok, .ptr = ok->fields, .u.len = 1};
  return 1;
}
#endif

#ifndef SHIKI_NO_JOIN
static int seq_join(Frame *f, const Site *s, Slot xs, Slot sep) {
  if (xs.kind != ARRAY || sep.kind != TEXT) return 0;
  size_t n = xs.u.len, total = 0;
  if (n == 1) {
    f->slots[s->dst] = retain(f, logical_field(xs, 0));
    return 1;
  }
  if (n > 1 && sep.u.len > SIZE_MAX / (n - 1)) return -1;
  if (n) total = (n - 1) * sep.u.len;
  for (size_t i = 0; i < n; ++i) {
    Slot part = array_item(xs, i);
    if (part.kind != TEXT) return 0;
    if (part.u.len > SIZE_MAX - total) return -1;
    total += part.u.len;
  }
  Header *h = allocate_text(f, total);
  if (!h) return -1;
  char *p = (char *)h->fields;
  for (size_t i = 0; i < n; ++i) {
    Slot part = array_item(xs, i);
    if (i && sep.u.len) {
      rt_copy(f->counts, p, sep.ptr, sep.u.len);
      p += sep.u.len;
    }
    if (part.u.len) {
      rt_copy(f->counts, p, part.ptr, part.u.len);
      p += part.u.len;
    }
  }
  f->slots[s->dst] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = total};
  return 1;
}
#endif

#if !defined(SHIKI_COMPILER_NUMBERS) && !defined(SHIKI_NO_FFT)
// Keep the operation order of complex_radix, including exact quarter
// turns and inverse scaling before (not after) each butterfly.
static void seq_radix2(double *x, size_t n, int inverse) {
  double sign = inverse ? 1.0 : -1.0, scale = inverse ? 0.5 : 1.0;
  for (size_t i = 1, j = 0; i < n; ++i) {
    size_t bit = n / 2;
    while (j >= bit) { j -= bit; bit /= 2; }
    j += bit;
    if (i < j) {
      for (size_t k = 0; k < 2; ++k) {
        double t = x[2*i+k];
        x[2*i+k] = x[2*j+k];
        x[2*j+k] = t;
      }
    }
  }
  for (size_t width = 2; width <= n; width *= 2) {
    for (size_t k = 0; k < width / 2; ++k) {
      double angle = sign * 6.283185307179586 * (double)(k * (n / width)) / (double)n;
      double wr = !k ? 1 : 4*k == width ? 0 : fmCos(angle);
      double wi = !k ? 0 : 4*k == width ? sign : fmSin(angle);
      for (size_t i = 2*k; i < 2*n; i += 2*width) {
        double ar = x[i] * scale, ai = x[i+1] * scale;
        double xr = x[i+width] * scale, xi = x[i+width+1] * scale;
        double br = wr*xr - wi*xi, bi = wr*xi + wi*xr;
        x[i] = ar + br;
        x[i+1] = ai + bi;
        x[i+width] = ar - br;
        x[i+width+1] = ai - bi;
      }
    }
  }
}

// Bluestein convolution. Store the chirp over the consumed input. The
// length guard below bounds the workspace at two 131072-point transforms.
static int seq_bluestein(Counts *counts, double *x, size_t n, int inverse) {
  size_t size = 1;
  while (size < 2*n) size *= 2;
  double *a = rt_calloc(counts, 4*size, sizeof(double));
  if (!a) return 0;
  double *b = a + 2*size, sign = inverse ? 1.0 : -1.0, peak = 0;
  for (size_t i = 0; i < 2*n; ++i) if (fabs(x[i]) > peak) peak = fabs(x[i]);
  double scale = peak == 0 ? 1 : peak;
  for (size_t k = 0; k < n; ++k) {
    size_t i = 2*k;
    double theta = sign * 3.141592653589793 * (double)(k*k % (2*n)) / (double)n;
    double wr = fmCos(theta), wi = fmSin(theta);
    double r = x[i] / scale, im = x[i+1] / scale;
    x[i] = b[i] = wr;
    x[i+1] = wi;
    b[i+1] = -wi;
    a[i] = r*wr - im*wi;
    a[i+1] = r*wi + im*wr;
    if (k) { b[2*size-i] = wr; b[2*size-i+1] = -wi; }
  }
  seq_radix2(a, size, 0);
  seq_radix2(b, size, 0);
  for (size_t i = 0; i < 2*size; i += 2) {
    double r = a[i]*b[i] - a[i+1]*b[i+1];
    a[i+1] = a[i]*b[i+1] + a[i+1]*b[i];
    a[i] = r;
  }
  seq_radix2(a, size, 1);
  double divisor = inverse ? (double)n : 1;
  for (size_t i = 0; i < 2*n; i += 2) {
    double r = x[i]*a[i] - x[i+1]*a[i+1];
    x[i+1] = (x[i]*a[i+1] + x[i+1]*a[i]) / divisor * scale;
    x[i] = r / divisor * scale;
  }
  if (peak == 0) for (size_t i = 0; i < 2*n; ++i) x[i] += 0.0;
  free(a);
  return 1;
}

// Invalid shapes, non-finite values and tape-backed data retain the
// portable body's diagnostics and derivatives. No partial output escapes.
static int seq_fft(Frame *f, const Site *s, Slot xs, U op) {
  int real = op == SEQ_RFFT, restore = op == SEQ_IRFFT;
  if (f->chunk->tape || xs.kind != ARRAY || s->n != (real || restore ? 2u : 1u)) return 0;
  size_t n = restore ? (size_t)f->slots[s->ids[1]].word : xs.u.len;
  if (!n || n > 65536 || (restore && xs.u.len != n/2 + 1)) return 0;
  int half = real && f->slots[s->ids[1]].word;
  double *x = rt_malloc(f->counts, 2*n*sizeof(double));
  if (!x) return -1;
  int ok = 0;
  for (size_t i = 0; i < xs.u.len; ++i) {
    Slot z = logical_field(xs, i);
    if (!real && (z.kind != VARIANT || z.u.len != 2)) goto done;
    x[2*i] = ad_float(real ? z : logical_field(z, 0));
    x[2*i+1] = real ? 0 : ad_float(logical_field(z, 1));
    if (!isfinite(x[2*i]) || !isfinite(x[2*i+1])) goto done;
  }
  for (size_t i = xs.u.len; i < n; ++i) {
    x[2*i] = x[2*(n-i)];
    x[2*i+1] = -x[2*(n-i)+1];
  }
  int inverse = restore || op == SEQ_IFFT;
  if (!(n & (n-1))) seq_radix2(x, n, inverse);
  else if (!seq_bluestein(f->counts, x, n, inverse)) { ok = -1; goto done; }
  for (size_t i = 0; i < 2*n; ++i) if (!isfinite(x[i])) goto done;
  if (half) {
    x[1] = 0;
    if (!(n & 1)) x[n+1] = 0;
    n = n/2 + 1;
  }
  Header *h = simd_packed(f, n, restore ? 8 : sizeof(ComplexPair),
                          restore ? wide_lanes : complex_lanes);
  if (!h) { ok = -1; goto done; }
  if (restore) {
    for (size_t i = 0; i < n; ++i) put_wide_word(h->fields, i, simd_bits(x[2*i]));
  } else {
    h->depth = 2;
    for (size_t i = 0; i < n; ++i)
      ((ComplexPair *)h->fields)[i] = (ComplexPair){simd_bits(x[2*i]), simd_bits(x[2*i+1])};
  }
  f->slots[s->dst] = (Slot){.kind = NICHE_OK, .inner = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  ok = 1;
done:
  free(x);
  return ok;
}
#endif

/* Packed complex and binary32 lanes keep their own storage rules. */
static int seq_covers(Slot v) {
  return v.kind == ARRAY && v.owner && !pair_storage(v) && storage(v.owner) != f32_lanes;
}

#if !defined(SHIKI_NO_SORT_BY) || !defined(SHIKI_NO_PAR_CALLBACK)
// The caller pins the closure and source for the whole invocation. A
// non-leaf callback can still request owned arguments in shiki_rt_frame.
// Reserve two borrowed arguments after the result, never in the source.
typedef U (*SeqCallback)(Context *, Frame *, const Site *, int64_t *, Counts *);
typedef struct {
  int64_t imm;
  Span span;
  U dst, n, ids[3];
  unsigned char moves[4];
} SeqCall;

static U seq_callback(Context *ctx, Frame *f, const Site *s, Slot xs, U op) {
  if (s->n != 2 || s->dst >= f->n || f->n - s->dst < 3 || f->slots[s->ids[1]].kind != CLOSURE)
    return SIMD_FALLBACK;
  Slot *r = f->slots + s->dst;
  SeqCallback callback;
  memcpy(&callback, &r->word, sizeof callback);
  r->word = 0;
  if (!callback || !seq_covers(xs)) return SIMD_FALLBACK;
  SeqCall call = {0, s->span, s->dst, 3, {s->ids[1], s->dst+1, s->dst+2}, {2, 2, 2, 0}};
  size_t n = xs.u.len;
  if (op == SEQ_SORT_BY) {
#ifdef SHIKI_NO_SORT_BY
    return SIMD_FALLBACK;
#else
    if (n < 2) { *r = retain(f, xs); return 0; }
    if (n > SIZE_MAX / 2 / sizeof(SeqKey)) goto oom;
    SeqKey *block = rt_malloc(f->counts, 2*n*sizeof(SeqKey));
    if (!block) goto oom;
    SeqKey *src = block, *tmp = block + n;
    // See native_codegen/sequence.rs. A zero limit requires polling at
    // every logical entry. Complementing keys reverses order, not ties.
    uint64_t spec = ctx->depth < ctx->limit ? (uint64_t)r[1].word : 0;
    size_t column = (uint32_t)spec;
    int descending = (spec >> 32) & 1, checked = (spec >> 33) & 1, text = (spec >> 34) & 1;
    if (column && !text) {
      uint64_t lo = UINT64_MAX, hi = 0;
      for (size_t i = 0; i < n; ++i) {
        Slot item = logical_field(xs, i);
        Slot value = column == 1 ? item : logical_field(item, column - 2);
        uint64_t key = seq_key(value.word, 0);
        src[i] = (SeqKey){descending ? ~key : key, i};
        if (key < lo) lo = key;
        if (key > hi) hi = key;
      }
      if (!checked || hi - lo <= INT64_MAX) {
        SeqKey *order = seq_radix(f->counts, src, tmp, n);
        if (seq_permute(f, s, xs, order, block) < 0) goto oom;
        return 0;
      }
    }
    for (size_t i = 0; i < n; ++i) src[i].at = i;
    // Match sort_between's comparison order and left-biased ties. A
    // failed callback has already reported its own trap and source span.
    for (size_t step = 1; step < n; step *= 2) {
      for (size_t start = 0; start < n; start += 2*step) {
        size_t mid = step < n-start ? start+step : n;
        size_t end = step < n-mid ? mid+step : n;
        size_t l = start, j = mid, k = start;
        while (l < mid && j < end) {
          r[1] = borrow_slot(logical_field(xs, src[l].at));
          r[2] = borrow_slot(logical_field(xs, src[j].at));
          if (text) {
            Slot a = r[1], b = r[2];
            if (column != 1) {
              a = logical_field(a, column - 2);
              b = logical_field(b, column - 2);
            }
            if (!value_compare(f->counts, a, b, 1, &r->word)) { free(block); goto oom; }
            if (descending) r->word = -r->word;
          } else {
            U status = callback(ctx, f, (const Site *)&call, NULL, f->counts);
            if (status) { free(block); return status; }
          }
          tmp[k++].at = r->word <= 0 ? src[l++].at : src[j++].at;
        }
        while (l < mid) tmp[k++].at = src[l++].at;
        while (j < end) tmp[k++].at = src[j++].at;
      }
      SeqKey *swap = src; src = tmp; tmp = swap;
    }
    if (seq_permute(f, s, xs, src, block) < 0) goto oom;
    return 0;
#endif
  }

#ifdef SHIKI_NO_PAR_CALLBACK
  return SIMD_FALLBACK;
#else
  // The parallel scheduler already partitions reductions at multiples of
  // 256. Emit exactly one left fold per leaf, leaving the upper tree alone.
  Storage d = storage(xs.owner);
  if (d != int_lanes && d != wide_lanes) return SIMD_FALLBACK;
  int map = op == SEQ_PAR_MAP;
  size_t count = map ? n : (n + 255) / 256;
  Header *h = simd_packed(f, count, 8, d);
  if (!h) goto oom;
  if (map) {
    call.n = 2;
    // Move flags immediately follow the last id, even for unary calls.
    memset(&call.ids[2], 2, sizeof(U));
  }
  r[1].kind = r[2].kind = d == int_lanes ? INTEGER : FLOAT64;
  const char *input = xs.ptr;
  for (size_t i = 0; i < count; ++i) {
    U status = 0;
    if (map) {
      memcpy(&r[1].word, input + 8*i, 8);
      status = callback(ctx, f, (const Site *)&call, NULL, f->counts);
    } else {
      size_t first = i*256, end = n-first < 256 ? n : first+256;
      memcpy(&r->word, input + 8*first, 8);
      for (size_t j = first+1; j < end; ++j) {
        r[1].word = r->word;
        memcpy(&r[2].word, input + 8*j, 8);
        status = callback(ctx, f, (const Site *)&call, NULL, f->counts);
        if (status) break;
      }
    }
    if (status) {
      Slot partial = {.owner = h};
      release(f, &partial);
      return status;
    }
    if (d == int_lanes) write_integer(h, i, r->word);
    else put_wide_word(h->fields, i, r->word);
  }
  simd_array(f, s, h, count);
  return 0;
#endif
oom:
  return report(ctx, s, 7, "allocation failed");
}
#endif

#ifdef SHIKI_REGEX_NATIVE
// Only AOT objects using std.regex and a matching provider archive include
// this entry. No pointers into the reply may survive shiki_provider_v1_free.
static U seq_regex(Context *ctx, Frame *f, const Site *s, U op) {
#ifdef SHIKI_STREAMS
  typedef ShikiProviderInput Input;
#else
  typedef struct { const void *data; size_t len; } Input;
#endif
  extern U shiki_regex_native(const Input *, size_t, ProviderBuffer *);
  static const char *const names[] = {"is_match", "find", "find_all", "replace_all"};
  const char *name = names[op - SEQ_IS_MATCH];
  if (s->n != (op == SEQ_REPLACE_ALL ? 3u : 2u)) return SIMD_FALLBACK;
  Input args[4] = {{(const void *)name, strlen(name)}};
  for (U i = 0; i < s->n; ++i) {
    Slot v = f->slots[s->ids[i]];
    if (v.kind != TEXT) return SIMD_FALLBACK;
    args[i + 1] = (Input){v.ptr, v.u.len};
  }
  ProviderBuffer reply = {0};
  // Let the original facade retrieve exact diagnostics on the cold path.
  if (shiki_regex_native(args, s->n + 1, &reply)) return SIMD_FALLBACK;
  Slot text = f->slots[s->ids[1]], result = {0};
  U status = 0;
  if (op == SEQ_IS_MATCH) {
    result = (Slot){.kind = INLINE, .inner = BOOLEAN, .ptr = "Ok", .u.payload = reply.data[0]};
  } else if (op == SEQ_REPLACE_ALL) {
    Slot raw = {.kind = TEXT, .ptr = reply.data, .u.len = reply.len};
    if (!copy_text_part(f, raw, &result)) goto oom;
    result.inner = TEXT;
    result.kind = NICHE_OK;
  } else {
    // Native-endian u32 pairs from pattern.rs, already on UTF-8 boundaries.
    size_t count = reply.len / 8;
    Header *h = NULL;
    if (op == SEQ_FIND_ALL) {
      Desc d;
      if (!element_desc(text, &d)) { status = SIMD_FALLBACK; goto done; }
      h = new_elements(f, d, count);
      if (!h) goto oom;
    } else {
      result.kind = NICHE_OPT;
    }
    for (size_t i = 0; i < count; ++i) {
      uint32_t span[2];
      memcpy(span, reply.data + 8*i, 8);
      Slot part;
      if (!text_part(f, text, span[0], span[1], &part)) {
        if (h) { Slot partial = array_view(h); release(f, &partial); }
        goto oom;
      }
      if (h) {
        ((View *)h->fields)[h->len++] = (View){part.owner, part.ptr, part.u.len};
      } else {
        result = part;
        result.kind = NICHE_OPT;
        result.inner = TEXT;
      }
    }
    if (!h) {
      // Nested Option payloads require a boxed outer Result.
      status = boxed_result(ctx, f, s, result, 0);
      goto done;
    }
    result = array_view(h);
    result.inner = ARRAY;
    result.kind = NICHE_OK;
  }
  f->slots[s->dst] = result;
  goto done;
oom:
  status = report(ctx, s, 7, "allocation failed");
done:
  shiki_provider_v1_free(&reply);
  return status;
}
#endif

static U sequence(Context *ctx, Frame *f, const Site *s, U op) {
  if (!s->n) return SIMD_FALLBACK;
  Slot a = f->slots[s->ids[0]];
  size_t n;
  int ok = 0;
#ifdef SHIKI_PROVIDERS
#ifdef SHIKI_REGEX_NATIVE
  if (op >= SEQ_IS_MATCH && op <= SEQ_REPLACE_ALL) return seq_regex(ctx, f, s, op);
#endif
  // The wire is always little endian. Read logical lanes (including
  // sliced and narrow arrays), never the representation of a Slot.
  if (op == SEQ_PACK_INT || op == SEQ_PACK_REAL) {
    if (s->n != 1 || (a.kind != ARRAY && a.kind != BYTE_ARRAY) ||
        a.u.len > INT32_MAX / 8 || f->chunk->tape) return SIMD_FALLBACK;
    size_t bytes = a.u.len * 8;
    Header *h = allocate_text(f, bytes);
    if (!h) return report(ctx, s, 7, "allocation failed");
    unsigned char *dst = (unsigned char *)h->fields;
    for (size_t i = 0; i < a.u.len; ++i) {
      Slot value = op == SEQ_PACK_REAL && real_storage(a) ? real_at(a, i) : array_item(a, i);
      uint64_t v = (uint64_t)value.word;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
      memcpy(dst, &v, sizeof v);
      dst += sizeof v;
#else
      for (unsigned j = 0; j < 8; ++j) *dst++ = (unsigned char)(v >> (8 * j));
#endif
    }
    f->slots[s->dst] = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields, .u.len = bytes};
    return 0;
  }
  if (op == SEQ_UNPACK_INT || op == SEQ_UNPACK_REAL) {
    if (s->n != 3 || a.kind != BYTE_ARRAY || f->chunk->tape) return SIMD_FALLBACK;
    uint64_t start = (uint64_t)f->slots[s->ids[1]].word;
    uint64_t end = (uint64_t)f->slots[s->ids[2]].word;
    if (end > a.u.len || start >= end || (end - start) % 8) return SIMD_FALLBACK;
    n = (end - start) / 8;
    Header *h = simd_packed(f, n, 8, op == SEQ_UNPACK_REAL ? wide_lanes : int_lanes);
    if (!h) return report(ctx, s, 7, "allocation failed");
    const unsigned char *src = (const unsigned char *)a.ptr + start;
    for (size_t i = 0; i < n; ++i) {
      uint64_t bits = 0;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
      memcpy(&bits, src, sizeof bits);
      src += sizeof bits;
#else
      for (unsigned j = 0; j < 8; ++j) bits |= (uint64_t)*src++ << (8 * j);
#endif
      if (op == SEQ_UNPACK_REAL) put_wide_word(h->fields, i, (int64_t)bits);
      else ((int64_t *)h->fields)[i] = (int64_t)bits;
    }
    simd_array(f, s, h, n);
    return 0;
  }
#endif
  if (op == SEQ_PARSE_F64 && a.kind == TEXT) {
#ifdef SHIKI_COMPILER_NUMBERS
    // The bootstrap host owns numeric conversions. Use its portable hooks.
    return SIMD_FALLBACK;
#else
    double v;
    int some = parse_f64(f->counts, a.ptr, a.u.len, &v) && isfinite(v);
    f->slots[s->dst] = some
      ? (Slot){.kind = INLINE, .word = 1, .ptr = "Some", .inner = FLOAT64,
               .u.payload = (int64_t)fmBits(v)}
      : (Slot){.kind = TAG, .ptr = "None"};
    return 0;
#endif
  }
#if !defined(SHIKI_NO_SORT_BY) || !defined(SHIKI_NO_PAR_CALLBACK)
  if (op >= SEQ_SORT_BY && op <= SEQ_PAR_PARTIALS) return seq_callback(ctx, f, s, a, op);
#endif
  if (op >= SEQ_FFT && op <= SEQ_IRFFT) {
#if !defined(SHIKI_COMPILER_NUMBERS) && !defined(SHIKI_NO_FFT)
    ok = seq_fft(f, s, a, op);
#endif
#ifndef SHIKI_NO_SPLIT
  } else if (op == SEQ_SPLIT && s->n == 2 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]];
    if (sep.kind == TEXT) ok = seq_split(f, s, a, sep);
#endif
#ifndef SHIKI_NO_REPLACE
  } else if (op == SEQ_REPLACE && s->n == 3 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]], to = f->slots[s->ids[2]];
    if (sep.kind == TEXT && to.kind == TEXT) ok = seq_replace(f, s, a, sep, to);
#endif
#ifndef SHIKI_NO_JOIN
  } else if (op == SEQ_JOIN && s->n == 2) {
    ok = seq_join(f, s, a, f->slots[s->ids[1]]);
#endif
  } else if (op == SEQ_CONCAT && s->n == 2) {
    ok = seq_concat(f, s, a, f->slots[s->ids[1]]);
  } else if (op == SEQ_RANGE) {
    int64_t lo = a.word, hi = s->n > 1 ? f->slots[s->ids[1]].word : lo;
    uint64_t count = lo < hi ? (uint64_t)hi - (uint64_t)lo : 0;
    if (count > (UINT64_C(1) << 32)) return SIMD_FALLBACK;
    n = (size_t)count;
    Header *h;
    int64_t *out = seq_words(f, &h, n);
    ok = out ? 1 : -1;
    for (size_t i = 0; out && i < n; ++i) out[i] = lo + (int64_t)i;
    if (out) simd_array(f, s, h, n);
  } else if (op == SEQ_KEYS || op == SEQ_VALUES) {
    ok = seq_tree(f, s, a, op == SEQ_VALUES);
  } else if ((op == SEQ_SORTED || op == SEQ_KEYED || op == SEQ_REVERSE) && seq_covers(a)) {
    Slot keys = op == SEQ_KEYED ? f->slots[s->ids[1]] : a;
    if (op == SEQ_REVERSE) ok = seq_reverse(f, s, a, a.u.len);
    else if (seq_covers(keys) && keys.u.len == a.u.len) ok = seq_sort(f, s, a, keys);
  }
  if (ok > 0) return 0;
  return ok < 0 ? report(ctx, s, 7, "allocation failed") : SIMD_FALLBACK;
}
