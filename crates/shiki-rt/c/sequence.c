/* Whole-array forms of the prelude's ordering and traversal functions
   (ADR 0282). `native_codegen/sequence.rs` selects them at function entry
   by name; SIMD_FALLBACK runs the verified Core body instead. */
enum { SEQ_SORTED = 1, SEQ_KEYED, SEQ_REVERSE, SEQ_RANGE, SEQ_KEYS, SEQ_VALUES,
       SEQ_CONCAT, SEQ_JOIN, SEQ_PARSE_F64, SEQ_SPLIT, SEQ_REPLACE,
       SEQ_FFT, SEQ_IFFT, SEQ_RFFT, SEQ_IRFFT, SEQ_SORT_BY, SEQ_PAR_MAP, SEQ_PAR_PARTIALS,
       SEQ_PACK_INT, SEQ_PACK_REAL, SEQ_UNPACK_INT, SEQ_UNPACK_REAL,
       SEQ_IS_MATCH, SEQ_FIND, SEQ_FIND_ALL, SEQ_REPLACE_ALL, SEQ_CRC32,
       SEQ_MATMUL, SEQ_QR, SEQ_TRIDIAGONAL, SEQ_ROTATE, SEQ_LU, SEQ_SUBSTITUTE,
       SEQ_FFT_AXES, SEQ_FFT_REAL, SEQ_REAL_PARTS,
       SEQ_TREE_RANGE, SEQ_SPLITN, SEQ_REPLACEN, SEQ_TEXT_REVERSE,
       SEQ_UNIQUE, SEQ_UNIQUE_KEYED, SEQ_PERMUTATION,
       SEQ_HEAP_DIRECTION, SEQ_HEAP_RISE, SEQ_HEAP_SINK, SEQ_HEAP_SORTED,
       SEQ_HEAP_KEY_DIRECTION, SEQ_HEAP_PUSH_KEYED, SEQ_CHECKED_ARRAY,
       SEQ_JSON_DOM, SEQ_JSON_QUOTE, SEQ_REGEX_GROUPS,
       SEQ_RESERVE_TEXT, SEQ_RESERVE_ARRAY, SEQ_SORTED_BY_LOOKUP,
       SEQ_REGEX_SPAN };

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
static SeqKey *seq_digits(SeqKey *src, SeqKey *tmp, size_t n, size_t digits[8][256]) {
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
  return src;
}

static SeqKey *seq_radix(Counts *counts, SeqKey *src, SeqKey *tmp, size_t n) {
  size_t(*digits)[256] = rt_calloc(counts, 8, sizeof *digits);
  if (!digits) return NULL;
  src = seq_digits(src, tmp, n, digits);
  free(digits);
  return src;
}

// Tuples have the empty display name. Exclude named rows, enum schemas,
// complex lanes and any layout with references or words that are neither
// Int nor F64. seq_key orders both as value_compare does.
static int seq_scalar_pairs(Slot xs) {
  const Desc *d = description(xs.owner);
  return xs.kind == ARRAY && d && d->storage == ROWS && d->name && !*d->name &&
         d->arity == 2 && !d->refs && d->stride == 16 &&
         (d->kinds[0] == INTEGER || d->kinds[0] == FLOAT64) &&
         (d->kinds[1] == INTEGER || d->kinds[1] == FLOAT64);
}

static SeqKey *seq_pair_order(Counts *counts, Slot xs, SeqKey *src, SeqKey *tmp, size_t n) {
  size_t(*digits)[256] = rt_calloc(counts, 8, sizeof *digits);
  if (!digits) return NULL;
  const Desc *d = description(xs.owner);
  int first = d->kinds[0] == FLOAT64, second = d->kinds[1] == FLOAT64;
  // Stable secondary order becomes the input order for equal primaries.
  // Read from the view, which can start in the middle of its owner.
  for (size_t i = 0; i < n; ++i) {
    int64_t word;
    memcpy(&word, (const char *)xs.ptr + 16 * i + 8, 8);
    src[i] = (SeqKey){seq_key(word, second), i};
  }
  SeqKey *order = seq_digits(src, tmp, n, digits);
  for (size_t i = 0; i < n; ++i) {
    int64_t word;
    memcpy(&word, (const char *)xs.ptr + 16 * order[i].at, 8);
    order[i].key = seq_key(word, first);
  }
  memset(digits, 0, 8 * sizeof *digits);
  order = seq_digits(order, order == src ? tmp : src, n, digits);
  free(digits);
  return order;
}

/* Stable bottom-up merge sort of `n` keys between the same two buffers.
   Elements are compared as (earlier, later), like `sort_indices`. Returns
   the sorted buffer, or NULL if a comparison ran out of memory. */
static SeqKey *seq_merge(Counts *counts, Slot xs, SeqKey *src, SeqKey *tmp, size_t n) {
  for (size_t step = 1; step < n; step *= 2) {
    size_t copied = 0;
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = step < n - start ? start + step : n;
      size_t end = step < n - mid ? mid + step : n;
      if (mid == end) break;
      int64_t boundary;
      if (!value_compare(counts, logical_field(xs, src[mid - 1].at),
                         logical_field(xs, src[mid].at), 1, &boundary)) return NULL;
      if (boundary <= 0) continue;
      // Copy adjacent ordered runs together. A fully ordered pass moves nothing.
      if (start > copied) rt_copy(counts, tmp + copied, src + copied, (start - copied) * sizeof *src);
      copied = end;
      if (step == 1) {
        tmp[start] = src[mid];
        tmp[mid] = src[start];
        continue;
      }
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
    if (!copied) continue;
    if (copied < n) rt_copy(counts, tmp + copied, src + copied, (n - copied) * sizeof *src);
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
  if (n >= 64 && seq_scalar_pairs(xs)) return seq_pair_order(counts, xs, src, tmp, n);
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

// The `n` elements of `xs` that `order` names. Consume the order workspace
// on every path, including failed allocation.
static int seq_permute(Frame *f, const Site *s, Slot xs, SeqKey *order, size_t n, SeqKey *block) {
  Header *h = NULL;
  if (n && !order) goto done;
  if (compact(storage(xs.owner))) {
    h = seq_rows(f, xs, order, n);
    free(block);
    if (!h) return -1;
    f->slots[s->dst] = array_view(h);
    return 1;
  }
  if (pair_storage(xs) || storage(xs.owner) == f32_lanes) {
    size_t width = lane_width(xs);
    h = simd_packed(f, n, width, storage(xs.owner));
    if (!h) goto done;
    if (n && pair_storage(xs)) h->depth = 2;
    for (size_t i = 0; i < n; ++i)
      memcpy((char *)h->fields + i * width, (const char *)xs.ptr + order[i].at * width, width);
  } else if (n && logical_field(xs, 0).kind == INTEGER) {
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
  return seq_permute(f, s, xs, order, xs.u.len, block);
}

static int seq_items(Slot v) { return (v.kind == ARRAY || v.kind == BYTE_ARRAY) && v.owner; }

#ifndef SHIKI_NO_DISTINCT
/* Groups of items that are equal under `==` (#1117). That is not the order of
   Map keys: both zeros are one value, and a NaN at any depth equals nothing.
   `at` is the first item of the group in the array it was entered from. `n` is
   0 for a free bucket, else one more than the occurrences left. */
typedef struct { uint64_t hash; size_t at, n; } SeqGroup;
typedef struct { SeqGroup *groups; size_t mask, used; SeqGroup first[32]; } SeqGroups;

/* The hash of an item, or 0 if the item differs from itself. */
static int seq_hash(Counts *counts, Slot v, uint64_t *hash) {
  if (v.kind != INTEGER && v.kind != TEXT) {
    // This also prepares nested collections, as in hash_structural_key.
    int64_t differs;
    if (!value_compare(counts, v, v, 0, &differs)) return 0;
    if (differs) { *hash = 0; return 1; }
  }
  size_t budget = 64;
  *hash = slot_hash(v, &budget, NULL, 1);
  if (!*hash) *hash = 1;
  return 1;
}

/* The group of `v`, or the free bucket for it. NULL if out of memory. */
static SeqGroup *seq_group(Counts *counts, SeqGroups *t, Slot items, Slot v, uint64_t hash) {
  for (size_t i = hash & t->mask;; i = (i + 1) & t->mask) {
    SeqGroup *g = t->groups + i;
    if (!g->n) return g;
    if (g->hash != hash) continue;
    Slot item = logical_field(items, g->at);
    int64_t differs = item.word != v.word;
    if (v.kind != INTEGER && !value_compare(counts, item, v, 0, &differs)) return NULL;
    if (!differs) return g;
  }
}

static int seq_enter(Counts *counts, SeqGroups *t, SeqGroup *g, uint64_t hash, size_t at) {
  *g = (SeqGroup){hash, at, 2};
  if (2 * ++t->used <= t->mask) return 1;
  size_t mask = 4 * t->mask + 3;
  if (mask > SIZE_MAX / sizeof *g - 1) return 0;
  SeqGroup *next = rt_calloc(counts, mask + 1, sizeof *next);
  if (!next) return 0;
  for (size_t i = 0; i <= t->mask; ++i) {
    if (!t->groups[i].n) continue;
    size_t j = t->groups[i].hash & mask;
    while (next[j].n) j = (j + 1) & mask;
    next[j] = t->groups[i];
  }
  if (t->groups != t->first) free(t->groups);
  t->groups = next;
  t->mask = mask;
  return 1;
}

/* The items of `xs` whose key equals no earlier key, in their order. */
static int seq_unique(Frame *f, const Site *s, Slot xs, Slot keys) {
  size_t n = xs.u.len, kept = 0;
  if (n > SIZE_MAX / sizeof(SeqKey)) return -1;
  SeqKey *order = n > 1 ? rt_malloc(f->counts, n * sizeof *order) : NULL;
  SeqGroups t = {.mask = sizeof t.first / sizeof *t.first - 1};
  t.groups = t.first;
  int ok = n < 2 || order;
  for (size_t i = 0; ok && order && i < n; ++i) {
    Slot v = logical_field(keys, i);
    uint64_t hash;
    ok = seq_hash(f->counts, v, &hash);
    if (ok && hash) {
      SeqGroup *g = seq_group(f->counts, &t, keys, v, hash);
      if (g && g->n) continue;
      ok = g && seq_enter(f->counts, &t, g, hash, i);
    }
    order[kept++].at = i;
  }
  if (t.groups != t.first) free(t.groups);
  if (ok && order && kept < n) return seq_permute(f, s, xs, order, kept, order);
  free(order);
  if (ok) f->slots[s->dst] = retain(f, xs);
  return ok ? 1 : -1;
}

/* Whether equal items pair off. A NaN has no partner on either side. */
static int seq_permutation(Frame *f, const Site *s, Slot xs, Slot ys) {
  size_t n = xs.u.len;
  int same = n == ys.u.len, ok = 1;
  SeqGroups t = {.mask = sizeof t.first / sizeof *t.first - 1};
  t.groups = t.first;
  for (int side = 0; side < 2; ++side) {
    for (size_t i = 0; ok && same && i < n; ++i) {
      Slot v = logical_field(side ? xs : ys, i);
      uint64_t hash;
      ok = seq_hash(f->counts, v, &hash);
      same = ok && hash;
      if (!same) break;
      SeqGroup *g = seq_group(f->counts, &t, ys, v, hash);
      if (!g) ok = 0;
      else if (side) same = g->n > 1 && g->n--;
      else if (g->n) ++g->n;
      else ok = seq_enter(f->counts, &t, g, hash, i);
    }
  }
  if (t.groups != t.first) free(t.groups);
  if (ok) simd_scalar(f, s, BOOLEAN, same);
  return ok ? 1 : -1;
}
#endif

#ifndef SHIKI_NO_HEAP
/* The items of a WgKeyHeap (#1118). They move as whole elements of the
   buffer, so their references need no counting. */
typedef struct {
  Counts *counts;
  Slot items, moved; /* `moved` is the one item outside of the buffer. */
  size_t width;
  int64_t direction;
  int counted;
  HeapRanks *ranks;
  HeapRank moving;
  union { Slot slot; unsigned char bytes[SHIKI_LAYOUT_MAX_ROW]; } hole;
} SeqHeap;

static int heap_open(SeqHeap *h, Frame *f, Slot xs, int64_t direction) {
  Header *own = xs.owner;
  if (!direction || xs.kind != ARRAY || xs.borrowed || !unique(own) || xs.ptr != own->fields ||
      nullable_words(xs) || text_options(xs) || text_selection(xs) ||
      lane_width(xs) > sizeof h->hole) return 0;
  /* Only a buffer with references counts its items in the header. */
  h->counted = compact(storage(own)) || lane_width(xs) == sizeof(Slot);
  if (own->layout != PAYLOAD_SEPARATE && (h->counted || own->layout != PAYLOAD_BYTES)) return 0;
  if (h->counted && own->len != xs.u.len) return 0;
  h->counts = f->counts;
  h->items = h->moved = xs;
  h->moved.ptr = &h->hole;
  h->moved.u.len = 1;
  h->width = lane_width(xs);
  h->direction = direction;
  h->ranks = keyed_heap(direction) ? (HeapRanks *)buffer(own)->index : NULL;
  return 1;
}

static void *heap_at(SeqHeap *h, size_t i) { return (char *)h->items.owner->fields + i * h->width; }

/* Whether item `i` of `xs` leaves after item `j` of `ys`; -1 if out of memory. */
static int heap_after(SeqHeap *h, Slot xs, size_t i, Slot ys, size_t j) {
  const Desc *d = xs.owner->desc;
  int64_t cmp = 0;
  if (storage(xs.owner) == int_lanes) {
    int64_t x = ((const int64_t *)xs.ptr)[i], y = ((const int64_t *)ys.ptr)[j];
    return h->direction > 0 ? x > y : x < y;
  }
  if (storage(xs.owner) == ROWS && !enum_rows(d)) {
    Slot x = array_item(xs, i), y = array_item(ys, j);
    for (size_t k = 0; !cmp && k < d->arity; ++k) {
      if (d->kinds[k] == INTEGER) {
        int64_t v, w;
        memcpy(&v, (const char *)x.ptr + 8 * k, sizeof v);
        memcpy(&w, (const char *)y.ptr + 8 * k, sizeof w);
        cmp = (v > w) - (v < w);
      } else if (!value_compare(h->counts, project(x, k), project(y, k), 1, &cmp)) return -1;
    }
  } else if (!value_compare(h->counts, logical_field(xs, i), logical_field(ys, j), 1, &cmp)) return -1;
  return h->direction > 0 ? cmp > 0 : cmp < 0;
}

/* Fill the free place `i` with `moved`, or with the parents that leave after
   it. The buffer is whole again even if a comparison runs out of memory. */
static int heap_place(SeqHeap *h, size_t i) {
  int after = 0;
  while (i) {
    size_t parent = (i - 1) / 2;
    after = h->ranks ? rank_after(h->ranks->at[parent], h->moving, h->direction)
                     : heap_after(h, h->items, parent, h->moved, 0);
    if (after <= 0) break;
    if (h->ranks) h->ranks->at[i] = h->ranks->at[parent];
    memcpy(heap_at(h, i), heap_at(h, parent), h->width);
    i = parent;
  }
  if (h->ranks) h->ranks->at[i] = h->moving;
  memcpy(heap_at(h, i), &h->hole, h->width);
  return after < 0 ? -1 : 1;
}

static int heap_rise(SeqHeap *h) {
  size_t last = h->items.u.len - 1;
  /* The known depth of a prefix does not survive a move (update_array_depth). */
  if (h->counted) buffer(h->items.owner)->text_len = buffer(h->items.owner)->ascii_prefix = 0;
  if (h->ranks) h->moving = h->ranks->at[last];
  memcpy(&h->hole, heap_at(h, last), h->width);
  return heap_place(h, last);
}

/* The last item fills the place of the first. It mostly belongs near a leaf:
   go down along the first child to leave, which takes one comparison for
   each level, and place it from there. The first item moves to `top`, with
   its references, or else dies. */
static int heap_sink(Frame *f, SeqHeap *h, Slot *top) {
  Header *own = h->items.owner;
  size_t n = h->items.u.len - 1, i = 0;
  int ok = 1;
  U popped = h->counted ? child_depth(own, 0) + 1 : 0;
  if (top) {
    Slot first = array_item(h->items, 0);
    if (!compact(storage(own))) *top = h->counted ? take(&own->fields[0]) : first;
    else if (!detach_row(f, top, first, 1)) return -1;
  }
  if (compact(storage(own))) drop_row(f, own, 0);
  else if (h->counted) release(f, &own->fields[0]);
  if (h->ranks) h->moving = h->ranks->at[n];
  memcpy(&h->hole, heap_at(h, n), h->width);
  if (h->counted) own->len = n;
  if (n) {
    for (size_t child; (child = 2 * i + 1) < n; i = child) {
      int after = 0;
      if (child + 1 < n)
        after = h->ranks ? rank_after(h->ranks->at[child], h->ranks->at[child + 1], h->direction)
                         : heap_after(h, h->items, child, h->items, child + 1);
      if (after < 0) { ok = -1; break; }
      child += (size_t)after;
      if (h->ranks) h->ranks->at[i] = h->ranks->at[child];
      memcpy(heap_at(h, i), heap_at(h, child), h->width);
    }
    if (ok > 0) ok = heap_place(h, i);
    else memcpy(heap_at(h, i), &h->hole, h->width);
  } else own->depth = 1;
  if (h->counted || buffer(own)->text_len > n) buffer(own)->text_len = buffer(own)->ascii_prefix = 0;
  if (n && popped >= own->depth && !(compact(storage(own)) && own->desc->static_depth)) update_array_depth(own);
  size_t cap = buffer(own)->capacity;
  if (own->layout == PAYLOAD_SEPARATE && cap > 64 && n < cap / 4) { /* As for a range, return unused memory. */
    void *fields = rt_realloc(f->counts, own->fields, cap / 2 * h->width);
    if (fields) {
      own->fields = fields;
      buffer(own)->capacity = cap / 2;
      if (h->ranks) {
        void *r = rt_realloc(f->counts, h->ranks, sizeof(HeapRanks) + cap / 2 * sizeof(HeapRank));
        if (r) buffer(own)->index = r;
      }
    }
  }
  h->items = (Slot){.kind = ARRAY, .owner = own, .ptr = own->fields, .u.len = n};
  return ok;
}

/* The items leave the Slot of the argument for that of the result. */
static int heap_result(Frame *f, const Site *s, int ok) {
  if (ok > 0) f->slots[s->dst] = take(&f->slots[s->ids[0]]);
  return ok;
}

/* Only keyed heaps use this private array. Its Buffer.index is one allocation
   with no references (drop_index). The rows/Slots keep the normal descriptor,
   depth and iterative release. Copy both halves on a shared or borrowed input,
   including the next serial. A layout change materializes general Slots. */
static int heap_edit_keyed(Frame *f, Slot *items, const Slot *push) {
  Slot xs = *items;
  size_t n = xs.u.len, need = n + (push != NULL);
  Header *own = xs.owner;
  HeapRanks *old = n ? (HeapRanks *)buffer(own)->index : NULL;
  size_t limit = (SIZE_MAX - sizeof(HeapRanks)) / sizeof(HeapRank);
  if (need > limit || need < n) return 0;
  int rows = n && storage(own) == ROWS;
  int convert = rows && push && !element_matches(own->desc, *push);
  if (n && !convert && !xs.borrowed && unique(own) && (!push || push->owner != own)) {
    if (need <= buffer(own)->capacity) return 1;
    size_t cap = need + need / 2, width = lane_width(xs);
    if (cap > limit || cap > SIZE_MAX / width) return 0;
    HeapRanks *grown = rt_realloc(f->counts, old, sizeof *old + cap * sizeof(HeapRank));
    if (!grown) return 0;
    buffer(own)->index = (Header *)grown;
    void *data = rt_realloc(f->counts, own->fields, cap * width);
    if (!data) return 0;
    if (f->counts) f->counts->payload_bytes += (cap - buffer(own)->capacity) * width;
    buffer(own)->capacity = cap;
    items->ptr = own->fields = data;
    return 1;
  }
  Desc d = describe(sizeof(Slot));
  if (rows && !convert) d = *own->desc;
  if (!n && push) {
    Desc candidate;
    if (element_desc(*push, &candidate) && candidate.storage == ROWS &&
        candidate.stride <= SHIKI_LAYOUT_MAX_ROW) d = candidate;
  }
  Header *copy = new_elements(f, d, need);
  if (!copy) return 0;
  HeapRanks *ranks = rt_malloc(f->counts, sizeof *ranks + need * sizeof(HeapRank));
  if (!ranks) { shiki_rt_release(f->counts, copy); return 0; }
  buffer(copy)->index = (Header *)ranks;
  ranks->next = old ? old->next : 0;
  if (n) {
    rt_copy(f->counts, ranks->at, old->at, n * sizeof(HeapRank));
    if (d.storage == ROWS) clone_elements(f, copy, xs, n, 1);
    else {
      for (size_t i = 0; i < n; ++i) copy->fields[i] = retain(f, logical_field(xs, i));
      cow(f->counts, n * sizeof(Slot));
    }
    copy->depth = own->depth;
    copy->len = n;
  }
  release(f, items);
  *items = array_view(copy);
  return 1;
}

/* Compress the live serials in insertion order before the next one wraps.
   The heap order is unchanged, including when a snapshot has a different
   set of live serials. */
static int heap_renumber(Counts *counts, HeapRanks *ranks, size_t n) {
  if (n > SIZE_MAX / 2 / sizeof(SeqKey)) return 0;
  SeqKey *block = rt_malloc(counts, 2 * n * sizeof(SeqKey));
  if (!block) return 0;
  for (size_t i = 0; i < n; ++i) block[i] = (SeqKey){ranks->at[i].seq, i};
  SeqKey *order = seq_radix(counts, block, block + n, n);
  if (!order) { free(block); return 0; }
  for (size_t i = 0; i < n; ++i) ranks->at[order[i].at].seq = i;
  ranks->next = n;
  free(block);
  return 1;
}

/* Both keep `items` current, so that it can be the field of a heap. A moved
   `x` gives up its reference, and its Slot is then empty. So does a staged
   record that the heap has to keep in a Slot. */
static int heap_push_keyed(Frame *f, Slot *items, Slot *x, int moved, int64_t direction) {
  size_t n = items->u.len;
  if (!heap_edit_keyed(f, items, x)) return -1;
  Header *own = items->owner;
  HeapRanks *ranks = (HeapRanks *)buffer(own)->index;
  if (ranks->next == UINT64_MAX && !heap_renumber(f->counts, ranks, n)) return -1;
  /* The last step that can fail before the heap has the item. */
  if (storage(own) != ROWS && staged_record(*x)) {
    if (!own_staged(f, x)) return -1;
    moved = 1;
  }
  size_t column = (size_t)(direction < 0 ? -direction : direction) - 3;
  Slot key = column ? project(*x, column - 1) : *x;
  ranks->at[n] = (HeapRank){seq_key(key.word, is_real(key)), ranks->next++};
  if (storage(own) == ROWS) {
    write_element(f, own, n, *x);
    if (moved) release(f, x);
  } else {
    if (depth(*x) + 1 > own->depth) own->depth = depth(*x) + 1;
    own->fields[n] = moved && !x->borrowed ? take(x) : retain(f, *x);
  }
  items->u.len = own->len = n + 1;
  SeqHeap h;
  return heap_open(&h, f, *items, direction) ? heap_rise(&h) : -1;
}

static int heap_pop_keyed(Frame *f, Slot *items, Slot *top, int64_t direction) {
  SeqHeap h;
  if (!heap_edit_keyed(f, items, NULL) || !heap_open(&h, f, *items, direction)) return -1;
  int ok = heap_sink(f, &h, top);
  *items = h.items;
  return ok;
}

static int heap_rise_keyed(Frame *f, const Site *s, int64_t direction) {
  Slot *r = f->slots;
  return heap_result(f, s, heap_push_keyed(f, &r[s->ids[0]], &r[s->ids[1]], 0, direction));
}

static int heap_sink_keyed(Frame *f, const Site *s, int64_t direction) {
  return heap_result(f, s, heap_pop_keyed(f, &f->slots[s->ids[0]], NULL, direction));
}

/* `push` and `pop` of a whole WgKeyHeap (#1246), called in place of the prelude
   functions. A keyed heap that nothing else refers to keeps its record, and
   the caller takes the item and the heap without a tuple or an option.
   ids = [heap, result, item], where HEAP_NONE is an item or a result that
   nobody reads. The fields of a flat record pass through `lanes`, and then
   `imm` is the distance of its descriptor from the Site. So does a scalar,
   with its kind in `dst`. An item in its Slot moves into the heap if `dst`
   is not 0. For a pop, `dst` tells that an empty heap stays with its owner.
   HEAP_MISS leaves the heap alone and asks for the portable body. A record in
   `lanes` then has a box in its Slot. */
enum { HEAP_PUSH, HEAP_POP, HEAP_BOX };
#define HEAP_NONE UINT32_MAX
#define HEAP_MISS SIMD_FALLBACK
#define HEAP_EMPTY (SIMD_FALLBACK + 1)

static Slot *heap_in_place(Frame *f, Slot *heap) {
  if (heap->kind != RECORD || heap->u.len != 5 || !fixed_slots(heap) || !sole(heap) ||
      f->chunk->tape) return NULL;
  Slot *fields = heap->owner->fields;
  return keyed_heap(fields[3].word) && fields[4].kind == ARRAY && !fields[4].borrowed ? fields : NULL;
}

/* The record is as deep as if it had just been built. */
static Slot heap_moved(Slot *heap) {
  Header *h = heap->owner;
  /* As for "@WgKeyHeap" in shiki_rt_value: an array counts its own level. */
  U flat = depth(h->fields[4]), d = depth(h->fields[0]) + 1;
  h->depth = flat > d ? flat : d;
  return take(heap);
}

static Slot heap_boxed(Header *h, const Desc *d, const int64_t *lanes) {
  memcpy(h->fields, lanes, d->stride);
  h->len = d->arity;
  h->depth = 1;
  return (Slot){.kind = *display_name(h) ? RECORD : VARIANT, .owner = h, .ptr = h->fields,
                .u.len = h->len};
}

RT_HOT U shiki_rt_heap(Context *ctx, Frame *f, const Site *s, int64_t *lanes, U op) {
  Slot *heap = &f->slots[s->ids[0]];
  Slot *item = s->ids[2] == HEAP_NONE ? NULL : &f->slots[s->ids[2]];
  const Desc *d = s->imm ? (const Desc *)((const char *)s + s->imm) : NULL;
  Slot *fields = op == HEAP_BOX ? NULL : heap_in_place(f, heap);
  if (f->counts) ++f->counts->opcode_count;
  if (op == HEAP_POP) {
    if (!fields) return HEAP_MISS;
    Slot *items = &fields[4];
    if (!items->u.len) {
      if (!s->dst) release(f, heap);
      return HEAP_EMPTY;
    }
    if (lanes) {
      Slot top = array_item(*items, 0);
      if (!d) lanes[0] = top.word;
      else for (size_t i = 0; i < d->arity; ++i) lanes[i] = project(top, i).word;
    }
    Slot top = {0};
    if (heap_pop_keyed(f, items, item && !lanes ? &top : NULL, fields[3].word) < 0) {
      release(f, &top);
      return report(ctx, s, 7, "allocation failed");
    }
    Slot rest = heap_moved(heap);
    if (s->ids[1] == HEAP_NONE) release(f, &rest);
    else f->slots[s->ids[1]] = rest;
    if (item && !lanes) *item = top;
    return 0;
  }
  Slot x;
  union { FixedObject o; char bytes[sizeof(FixedObject) + SHIKI_LAYOUT_MAX_ROW]; } shell;
  if (!lanes) x = *item;
  else if (d) x = heap_boxed(allocate_shape(f, d, &shell.o.h), d, lanes);
  else x = (Slot){.kind = s->dst, .word = lanes[0]};
  /* The portable body words the error for an item that nests too deeply. */
  if (!fields || depth(x) + 2 >= SHIKI_VALUE_DEPTH) {
    if (lanes && d) {
      Header *h = allocate_shape(f, d, NULL);
      if (!h) return report(ctx, s, 7, "allocation failed");
      *item = heap_boxed(h, d, lanes);
    }
    return HEAP_MISS;
  }
  Slot *from = lanes ? &x : item;
  if (heap_push_keyed(f, &fields[4], from, !lanes && s->dst, fields[3].word) < 0)
    return report(ctx, s, 7, "allocation failed");
  Slot rest = heap_moved(heap);
  if (s->ids[1] == HEAP_NONE) release(f, &rest);
  else f->slots[s->ids[1]] = rest;
  return 0;
}

static int heap_sorted_keyed(Frame *f, const Site *s, Slot xs, int64_t direction) {
  size_t n = xs.u.len;
  if (!n) { f->slots[s->dst] = retain(f, xs); return 1; }
  size_t *indices = heap_order(f->counts, xs, direction);
  if (!indices) return -1;
  SeqKey *order = rt_malloc(f->counts, n * sizeof *order);
  if (order) for (size_t i = 0; i < n; ++i) order[i].at = indices[i];
  free(indices);
  return seq_permute(f, s, xs, order, n, order);
}

/* The direction for a heap whose last item is new, or 0 if it needs a tree:
   the ties of a NaN keep their order of insertion. A tree also knows the depth
   of what is left after a deep item without a search. In a buffer the search
   is short as long as the first item is as deep as the new one. */
static int heap_direction(Frame *f, const Site *s, Slot xs, int64_t direction) {
  int64_t differs = 0;
  if (xs.u.len) {
    Slot x = logical_field(xs, xs.u.len - 1);
    if (x.kind != INTEGER && x.kind != TEXT && !value_compare(f->counts, x, x, 0, &differs)) return -1;
    if (depth(x) > 8 || (xs.u.len > 64 && depth(x) > depth(logical_field(xs, 0)))) differs = 1;
  }
  simd_scalar(f, s, INTEGER, differs ? 0 : direction);
  return 1;
}

/* All items in the order they would leave. */
static int heap_sorted(Frame *f, const Site *s, Slot xs, int64_t direction) {
  size_t n = xs.u.len;
  if (n < 2) {
    f->slots[s->dst] = retain(f, xs);
    return 1;
  }
  SeqKey *block = NULL, *order = seq_order(f->counts, xs, n, &block);
  for (size_t i = 0; order && direction < 0 && i < n / 2; ++i) {
    SeqKey swap = order[i];
    order[i] = order[n - 1 - i];
    order[n - 1 - i] = swap;
  }
  return seq_permute(f, s, xs, order, n, block);
}
#endif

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
  } else if (d == int_lanes || d == char_lanes) {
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

/* The nodes of a hashed WgTree between two keys: a slice of its ordered index,
   found by two binary searches. */
static int seq_tree_range(Frame *f, const Site *s, Slot root, Slot lo, Slot hi, int inclusive) {
  if (!hashed(root)) return 0;
  if (root.word && !seq_index(f->counts, root)) return -1;
  size_t at[2] = {0, root.word ? root.u.len : 0};
  const Rank *order = root.word ? tree_order(root) : NULL;
  size_t n = at[1];
  for (int k = 0; k < 2; ++k) {
    // The first rank not before `lo`, then from there the first one past `hi`.
    size_t l = at[0], r = n;
    while (l < r) {
      size_t mid = l + (r - l) / 2;
      Slot key = ordered_field(root, order[mid], 0), bound = k ? hi : lo;
      int64_t cmp;
      if (key.kind == INTEGER && bound.kind == INTEGER)
        cmp = (key.word > bound.word) - (key.word < bound.word);
      else if (!value_compare(f->counts, key, bound, 1, &cmp)) return -1;
      if (cmp < 0 || (k && inclusive && !cmp)) l = mid + 1;
      else r = mid;
    }
    at[k] = l;
  }
  size_t len = at[1] - at[0];
  f->slots[s->dst] = retain(f, (Slot){.kind = VARIANT, .word = len != 0, .owner = root.owner,
                                      .ptr = order ? order + at[0] : NULL, .u.len = len});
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
  size_t width = !d ? sizeof(Slot) : d == int_lanes || d == char_lanes ? sizeof(int64_t) :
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
    if (a.owner && !unique(a.owner)) cow(f->counts, a.u.len * width);
    seq_append(f, h, 0, a);
  }
  // Lanes have no child Slots for seq_append to see. `b` is not empty.
  if (d == complex_lanes) h->depth = 2;
  seq_append(f, h, a.u.len, b);
  simd_array(f, s, h, n);
  return 1;
}

#if defined(SHIKI_NO_SPLIT) && defined(SHIKI_NO_SPLITN)
#define SEQ_NO_SPLIT
#endif
#if defined(SHIKI_NO_REPLACE) && defined(SHIKI_NO_REPLACEN)
#define SEQ_NO_REPLACE
#endif
#if !defined(SEQ_NO_SPLIT) || !defined(SEQ_NO_REPLACE)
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

// The matches, but at most `limit`: the search ends at the last one.
static size_t seq_matches(Slot text, Slot sep, size_t limit) {
  if (!sep.u.len && limit == SIZE_MAX) return scalars(text.ptr, text.u.len) + 1;
  size_t cursor = 0, count = 0;
  while (count < limit && seq_match(text, sep, &cursor) != SIZE_MAX) ++count;
  return count;
}

// Store `WgOk(value)`, taking over the reference to `value`.
static int seq_ok(Frame *f, const Site *s, Slot value) {
  Header *ok = allocate_fixed(f, 1);
  if (!ok) { release(f, &value); return -1; }
  ok->desc->name = "WgOk";
  ok->fields[0] = value;
  ok->depth = depth(value) + 1;
  ok->len = 1;
  f->slots[s->dst] = (Slot){.kind = VARIANT, .owner = ok, .ptr = ok->fields, .u.len = 1};
  return 1;
}
#endif

#ifndef SEQ_NO_SPLIT
static int seq_split(Frame *f, const Site *s, Slot text, Slot sep, size_t limit, int checked) {
  Desc d;
  if (!element_desc(text, &d)) return 0;
  size_t count = seq_matches(text, sep, limit), cursor = 0, last = 0;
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
  if (checked) return seq_ok(f, s, array_view(h));
  f->slots[s->dst] = array_view(h);
  return 1;
}
#endif

#ifndef SEQ_NO_REPLACE
static int seq_replace(Frame *f, const Site *s, Slot text, Slot sep, Slot to, size_t limit) {
  enum { SEQ_TEXT_LIMIT = 16777216 };
  size_t count = seq_matches(text, sep, limit), cursor = 0, last = 0;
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
  return seq_ok(f, s, result);
}
#endif

/* The scalars of `text` in the opposite order, each with its own bytes. */
static int seq_text_reverse(Frame *f, const Site *s, Slot text) {
  size_t n = text.u.len;
  if (n < 2) {
    f->slots[s->dst] = retain(f, text);
    return 1;
  }
  Header *h = allocate_text(f, n);
  if (!h) return -1;
  const unsigned char *p = text.ptr;
  unsigned char *out = (unsigned char *)h->fields;
  for (size_t i = 0; i < n;) {
    size_t start = i++;
    while (i < n && (p[i] & 0xc0) == 0x80) ++i;
    for (size_t j = start; j < i; ++j) out[n - i + j - start] = p[j];
  }
  if (f->counts) f->counts->copy_bytes += n;
  f->slots[s->dst] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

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
// The roots of unity of a forward transform of n = 2^b points, b > 0, as in
// complex_radix with exact quarter turns. Stage `width` uses every
// (n / width)-th one. The inverse negates the sines: fmSin is odd and fmCos is
// even, bit for bit.
static void seq_roots(double *roots, size_t n) {
  for (size_t k = 0; k < n / 2; ++k) {
    double angle = -1.0 * 6.283185307179586 * (double)k / (double)n;
    roots[2*k] = !k ? 1 : 4*k == n ? 0 : fmCos(angle);
    roots[2*k+1] = !k ? 0 : 4*k == n ? -1 : fmSin(angle);
  }
}
static size_t seq_reversed(size_t n, size_t j) {
  size_t bit = n / 2;
  while (j >= bit && bit) { j -= bit; bit /= 2; }
  return j + bit;
}

// Keep the operation order of complex_radix, including inverse scaling
// before (not after) each butterfly.
static void seq_radix2(double *x, size_t n, int inverse, const double *roots) {
  double scale = inverse ? 0.5 : 1.0;
  for (size_t i = 1, j = 0; i < n; ++i) {
    j = seq_reversed(n, j);
    if (i < j) {
      for (size_t k = 0; k < 2; ++k) {
        double t = x[2*i+k];
        x[2*i+k] = x[2*j+k];
        x[2*j+k] = t;
      }
    }
  }
  for (size_t width = 2; width <= n; width *= 2) {
    size_t step = n / width;
    for (size_t base = 0; base < 2*n; base += 2*width) {
      for (size_t k = 0; k < width / 2; ++k) {
        double wr = roots[2*k*step], wi = inverse && k ? -roots[2*k*step+1] : roots[2*k*step+1];
        size_t i = base + 2*k;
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
  double *a = rt_calloc(counts, 5*size, sizeof(double));
  if (!a) return 0;
  double *b = a + 2*size, *roots = b + 2*size, sign = inverse ? 1.0 : -1.0, peak = 0;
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
  seq_roots(roots, size);
  seq_radix2(a, size, 0, roots);
  seq_radix2(b, size, 0, roots);
  for (size_t i = 0; i < 2*size; i += 2) {
    double r = a[i]*b[i] - a[i+1]*b[i+1];
    a[i+1] = a[i]*b[i+1] + a[i+1]*b[i];
    a[i] = r;
  }
  seq_radix2(a, size, 1, roots);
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
  double *x = rt_malloc(f->counts, 3*n*sizeof(double)); // and the roots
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
  if (!(n & (n-1))) {
    seq_roots(x + 2*n, n);
    seq_radix2(x, n, inverse, x + 2*n);
  } else if (!seq_bluestein(f->counts, x, n, inverse)) { ok = -1; goto done; }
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

#if !defined(SHIKI_COMPILER_NUMBERS) && !defined(SHIKI_NO_FFT) && !defined(SHIKI_NO_FFT_AXES)
// Transforms along one axis of a packed volume (std.fft::transform_axes and
// transform_real). SEQ_LINES lines run side by side in split form, so one
// table of roots serves every line of the axis and each step is a loop over
// independent lanes. Every lane rounds as complex_spectrum does.
enum { SEQ_LINES = 8 };
DENSE_INLINE void seq_stages_loops(double *re, double *im, size_t n, int inverse,
                                   const double *roots) {
  double scale = inverse ? 0.5 : 1.0;
  for (size_t width = 2; width <= n; width *= 2) {
    size_t half = width / 2, step = n / width;
    for (size_t base = 0; base < n; base += width)
      for (size_t k = 0; k < half; ++k) {
        double wr = roots[2*k*step], wi = inverse && k ? -roots[2*k*step+1] : roots[2*k*step+1];
        double *DENSE_RESTRICT ar = re + (base+k)*SEQ_LINES, *DENSE_RESTRICT ai = im + (base+k)*SEQ_LINES;
        double *DENSE_RESTRICT br = ar + half*SEQ_LINES, *DENSE_RESTRICT bi = ai + half*SEQ_LINES;
        for (size_t l = 0; l < SEQ_LINES; ++l) {
          double pr = ar[l] * scale, pi = ai[l] * scale, qr = br[l] * scale, qi = bi[l] * scale;
          double xr = wr*qr - wi*qi, xi = wr*qi + wi*qr;
          ar[l] = pr + xr;
          ai[l] = pi + xi;
          br[l] = pr - xr;
          bi[l] = pi - xi;
        }
      }
  }
}
DENSE_CLONES(seq_stages, (double *re, double *im, size_t n, int inverse, const double *roots),
             (re, im, n, inverse, roots))
static void seq_lines_radix2(double *re, double *im, size_t n, int inverse, const double *roots) {
  for (size_t i = 1, j = 0; i < n; ++i) {
    j = seq_reversed(n, j);
    for (size_t l = 0; i < j && l < SEQ_LINES; ++l) {
      size_t p = i*SEQ_LINES + l, q = j*SEQ_LINES + l;
      double x = re[p], y = im[p];
      re[p] = re[q]; im[p] = im[q];
      re[q] = x; im[q] = y;
    }
  }
  seq_stages(re, im, n, inverse, roots);
}

// Everything that the lines of one axis share. For lengths other than a
// power of two, `chirp` and the transformed `kernel` are those of
// seq_bluestein, and lines are convolved in `size` points.
typedef struct {
  size_t n, size;
  int inverse;
  double *block, *roots, *chirp, *kernel, *re, *im;
} SeqAxis;
static int seq_axis_open(Counts *counts, SeqAxis *t, size_t n, int inverse) {
  size_t size = 1;
  while (size < n) size *= 2;
  int direct = size == n;
  if (!direct) size *= 2;
  size_t extra = direct ? 0 : 2*n + 2*size;
  *t = (SeqAxis){.n = n, .size = size, .inverse = inverse};
  t->block = rt_malloc(counts, (size + extra + 2*size*SEQ_LINES) * sizeof(double));
  if (!t->block) return 0;
  t->re = t->block;
  t->im = t->re + size*SEQ_LINES;
  t->roots = t->im + size*SEQ_LINES;
  seq_roots(t->roots, size);
  if (direct) return 1;
  t->chirp = t->roots + size;
  t->kernel = t->chirp + 2*n;
  double sign = inverse ? 1.0 : -1.0;
  for (size_t i = 0; i < 2*size; ++i) t->kernel[i] = 0.0;
  for (size_t k = 0; k < n; ++k) {
    double theta = sign * 3.141592653589793 * (double)(k*k % (2*n)) / (double)n;
    double wr = fmCos(theta), wi = fmSin(theta);
    t->chirp[2*k] = wr;
    t->chirp[2*k+1] = wi;
    t->kernel[2*k] = wr;
    t->kernel[2*k+1] = -wi;
    if (k) { t->kernel[2*(size-k)] = wr; t->kernel[2*(size-k)+1] = -wi; }
  }
  seq_radix2(t->kernel, size, 0, t->roots);
  return 1;
}
static void seq_axis_run(const SeqAxis *t) {
  size_t n = t->n, size = t->size;
  double *re = t->re, *im = t->im;
  if (size == n) {
    seq_lines_radix2(re, im, n, t->inverse, t->roots);
    return;
  }
  double peak[SEQ_LINES] = {0}, scale[SEQ_LINES];
  for (size_t i = 0; i < n*SEQ_LINES; ++i) {
    double x = fabs(re[i]), y = fabs(im[i]), *p = peak + i % SEQ_LINES;
    if (x > *p) *p = x;
    if (y > *p) *p = y;
  }
  for (size_t l = 0; l < SEQ_LINES; ++l) scale[l] = peak[l] == 0 ? 1 : peak[l];
  for (size_t k = 0; k < n; ++k) {
    double wr = t->chirp[2*k], wi = t->chirp[2*k+1];
    for (size_t l = 0; l < SEQ_LINES; ++l) {
      size_t i = k*SEQ_LINES + l;
      double x = re[i] / scale[l], y = im[i] / scale[l];
      re[i] = x*wr - y*wi;
      im[i] = x*wi + y*wr;
    }
  }
  for (size_t i = n*SEQ_LINES; i < size*SEQ_LINES; ++i) re[i] = im[i] = 0.0;
  seq_lines_radix2(re, im, size, 0, t->roots);
  for (size_t k = 0; k < size; ++k) {
    double hr = t->kernel[2*k], hi = t->kernel[2*k+1];
    for (size_t l = 0; l < SEQ_LINES; ++l) {
      size_t i = k*SEQ_LINES + l;
      double x = re[i], y = im[i];
      re[i] = x*hr - y*hi;
      im[i] = x*hi + y*hr;
    }
  }
  seq_lines_radix2(re, im, size, 1, t->roots);
  double divisor = t->inverse ? (double)n : 1;
  for (size_t k = 0; k < n; ++k) {
    double wr = t->chirp[2*k], wi = t->chirp[2*k+1];
    for (size_t l = 0; l < SEQ_LINES; ++l) {
      size_t i = k*SEQ_LINES + l;
      double x = re[i], y = im[i];
      re[i] = (wr*x - wi*y) / divisor * scale[l];
      im[i] = (wr*y + wi*x) / divisor * scale[l];
      if (peak[l] == 0) { re[i] += 0.0; im[i] += 0.0; }
    }
  }
}

// Transform the lines of length n that step by `stride` numbers through
// `total` interleaved complex numbers. 0 if out of memory.
static int seq_axis(Counts *counts, double *x, size_t total, size_t n, size_t stride, int inverse) {
  SeqAxis t;
  if (!seq_axis_open(counts, &t, n, inverse)) return 0;
  size_t lines = total / n, at[SEQ_LINES];
  for (size_t first = 0; first < lines; first += SEQ_LINES) {
    size_t used = lines - first < SEQ_LINES ? lines - first : SEQ_LINES;
    for (size_t l = 0; l < used; ++l)
      at[l] = 2 * ((first + l) / stride * n * stride + (first + l) % stride);
    for (size_t k = 0; k < n; ++k)
      for (size_t l = 0; l < SEQ_LINES; ++l) {
        t.re[k*SEQ_LINES + l] = l < used ? x[at[l] + 2*k*stride] : 0.0;
        t.im[k*SEQ_LINES + l] = l < used ? x[at[l] + 2*k*stride + 1] : 0.0;
      }
    seq_axis_run(&t);
    for (size_t k = 0; k < n; ++k)
      for (size_t l = 0; l < used; ++l) {
        x[at[l] + 2*k*stride] = t.re[k*SEQ_LINES + l];
        x[at[l] + 2*k*stride + 1] = t.im[k*SEQ_LINES + l];
      }
  }
  free(t.block);
  return 1;
}
// Rows of n reals to the bins 0 ..= n / 2 of each.
static int seq_axis_real(Counts *counts, double *out, const double *x, size_t rows, size_t n) {
  SeqAxis t;
  if (!seq_axis_open(counts, &t, n, 0)) return 0;
  size_t half = n/2 + 1;
  for (size_t first = 0; first < rows; first += SEQ_LINES) {
    size_t used = rows - first < SEQ_LINES ? rows - first : SEQ_LINES;
    for (size_t k = 0; k < n; ++k)
      for (size_t l = 0; l < SEQ_LINES; ++l) {
        t.re[k*SEQ_LINES + l] = l < used ? x[(first+l)*n + k] : 0.0;
        t.im[k*SEQ_LINES + l] = 0.0;
      }
    seq_axis_run(&t);
    for (size_t l = 0; l < used; ++l) {
      double *row = out + 2*(first+l)*half;
      for (size_t k = 0; k < half; ++k) {
        row[2*k] = t.re[k*SEQ_LINES + l];
        row[2*k+1] = t.im[k*SEQ_LINES + l];
      }
    }
    // As rfft, but only after its check for a non-finite result.
    for (size_t l = 0; l < used; ++l) {
      double *row = out + 2*(first+l)*half;
      if (row[1] - row[1] == 0) row[1] = 0;
      if (!(n & 1) && row[n+1] - row[n+1] == 0) row[n+1] = 0;
    }
  }
  free(t.block);
  return 1;
}

// Shapes, non-finite numbers and tape-backed data that the portable body
// rejects or differentiates are left to it.
static int seq_fft_axes(Frame *f, const Site *s, Slot shape, Slot xs, U op) {
  int real = op == SEQ_FFT_REAL, inverse = !real && f->slots[s->ids[3]].word;
  size_t rank = shape.u.len, dims[3], total = 1;
  if (f->chunk->tape || shape.kind != ARRAY || xs.kind != ARRAY || rank < 1 || rank > 3) return 0;
  for (size_t i = 0; i < rank; ++i) {
    int64_t d = array_item(shape, i).word;
    if (d < 1 || d > 65536 || total > 1048576 / (size_t)d) return 0;
    dims[i] = (size_t)d;
    total *= dims[i];
  }
  if (xs.u.len != total || (!real && !pair_storage(xs)) ||
      (real && !(real_storage(xs) && !single_lanes(xs.owner)))) return 0;
  size_t w = dims[rank-1], half = w/2 + 1, bins = real ? total/w*half : total;
  double *work = NULL;
  if (real) {
    work = rt_malloc(f->counts, 2*bins*sizeof(double));
    if (!work) return -1;
  }
  Header *h = simd_packed(f, total, sizeof(ComplexPair), complex_lanes);
  if (!h) { free(work); return -1; }
  h->depth = 2;
  double *out = (double *)h->fields, *x = real ? work : out;
  int ok = -1;
  if (real) {
    if (!dense_finite(xs.ptr, total)) { ok = 0; goto done; }
    if (!seq_axis_real(f->counts, x, xs.ptr, total/w, w)) goto done;
  } else {
    memcpy(x, xs.ptr, total*sizeof(ComplexPair));
  }
  size_t stride = 1, skip = real || f->slots[s->ids[2]].word;
  for (size_t i = rank; i-- > 0;) {
    size_t d = i == rank-1 && real ? half : dims[i];
    if (!dense_finite(x, 2*bins)) { ok = 0; goto done; }
    if ((i != rank-1 || !skip) && !seq_axis(f->counts, x, bins, d, stride, inverse)) goto done;
    stride *= d;
  }
  if (!dense_finite(x, 2*bins)) { ok = 0; goto done; }
  if (real) {
    // Bin (-i, -j, -k) of real input is the conjugate of bin (i, j, k).
    size_t rows = rank > 1 ? dims[rank-2] : 1, planes = total/w/rows;
    for (size_t p = 0; p < planes; ++p)
      for (size_t i = 0; i < rows; ++i) {
        const double *direct = x + 2*(p*rows + i)*half;
        const double *mirror = x + 2*((planes - p) % planes * rows + (rows - i) % rows)*half;
        double *row = out + 2*(p*rows + i)*w;
        memcpy(row, direct, 2*half*sizeof(double));
        for (size_t j = half; j < w; ++j) {
          row[2*j] = mirror[2*(w-j)];
          row[2*j+1] = 0.0 - mirror[2*(w-j)+1];
        }
      }
  }
  f->slots[s->dst] = (Slot){.kind = NICHE_OK, .inner = ARRAY, .owner = h, .ptr = h->fields, .u.len = total};
  ok = 1;
done:
  free(work);
  if (ok != 1) release(f, &(Slot){.owner = h});
  return ok;
}

static int seq_real_parts(Frame *f, const Site *s, Slot xs) {
  if (f->chunk->tape || xs.kind != ARRAY || !xs.u.len || !pair_storage(xs)) return 0;
  Header *h = simd_packed(f, xs.u.len, 8, wide_lanes);
  if (!h) return -1;
  const ComplexPair *x = xs.ptr;
  for (size_t i = 0; i < xs.u.len; ++i) put_wide_word(h->fields, i, x[i].re);
  simd_array(f, s, h, xs.u.len);
  return 1;
}
#endif

#ifndef SHIKI_NO_DENSE
// Whole loops of std.numpy and std.linalg over F64 lanes (ADR 0473). Their
// bodies give the same bits. A NaN is left to them, so that the payload that
// survives is the one of the portable code.
static int seq_reals(Slot v, size_t n) {
  return v.kind == ARRAY && v.u.len == n && (!n || (v.owner && real_storage(v) && storage(v.owner) != f32_lanes));
}
static int seq_dense(Frame *f, const Site *s, Slot a, U op) {
  static const U arity[] = {5, 3, 3, 4, 3, 3};
  if (f->chunk->tape || s->n != arity[op - SEQ_MATMUL]) return 0;
  enum { CELLS = 1048576 };
  Slot arg[4];
  for (U i = 1; i < s->n; ++i) arg[i-1] = f->slots[s->ids[i]];
  uint64_t m, n, k = 0;
  size_t cells, room = 0;
  if (op == SEQ_MATMUL) {
    m = (uint64_t)arg[1].word, k = (uint64_t)arg[2].word, n = (uint64_t)arg[3].word;
    if (!m || !k || !n || m > CELLS || k > CELLS || n > CELLS || m*k > CELLS || k*n > CELLS || m*n > CELLS ||
        !seq_reals(a, m*k) || !seq_reals(arg[0], k*n)) return 0;
    cells = m*n;
  } else if (op == SEQ_ROTATE) {
    n = (uint64_t)arg[0].word;
    size_t turns = arg[1].u.len;
    if (!n || n > CELLS || a.u.len % n || !seq_reals(a, a.u.len) || arg[1].kind != ARRAY ||
        !seq_reals(arg[2], 2*turns)) return 0;
    m = a.u.len / n;
    for (size_t i = 0; i < turns; ++i) {
      uint64_t row = (uint64_t)array_item(arg[1], i).word;
      if (row >= m || row + 1 >= m) return 0;
    }
    cells = m*n;
    room = 2*turns;
  } else if (op >= SEQ_LU) {
    m = n = (uint64_t)arg[op == SEQ_SUBSTITUTE].word;
    if (!n || n > 256 || !seq_reals(a, op == SEQ_LU ? n*n : n*n + n + 1) ||
        !seq_reals(arg[op == SEQ_LU], op == SEQ_LU ? 2*n : n*n)) return 0;
    cells = op == SEQ_LU ? n*n + n + 1 : n*n;
    room = op == SEQ_LU ? 3*n : cells + 2*n + 1;
  } else {
    m = (uint64_t)arg[0].word, n = op == SEQ_QR ? (uint64_t)arg[1].word : m;
    /* Both use a square matrix of m rows, which is 8 MiB at most. */
    if (!m || !n || m > 1024 || n > m || m*n > 65536 || !seq_reals(a, m*n)) return 0;
    int vectors = op == SEQ_TRIDIAGONAL && arg[1].word;
    cells = op == SEQ_QR ? m*n + n*n : 2*n + (vectors ? n*n : 0);
    room = op == SEQ_QR ? m*n + m*m + 2*m : n*n + 3*n + (vectors ? n*n : 0);
  }
  double *work = NULL;
  if (room > SIZE_MAX / sizeof(double)) return 0;
  if (room && !(work = rt_malloc(f->counts, room*sizeof(double)))) return -1;
  Header *h = simd_packed(f, cells, 8, wide_lanes);
  int ok = -1;
  if (!h) goto done;
  double *out = (double *)h->fields;
  if (op == SEQ_MATMUL) {
    if (!dense_matmul(f->counts, h, 0, a, arg[0], m, k, n)) goto done;
  } else if (op == SEQ_ROTATE) {
    const double *x = dense_lanes(a, 0, cells, out), *turn = dense_lanes(arg[2], 0, room, work);
    if (x != out) memcpy(out, x, cells*sizeof(double));
    // A block of columns goes through every rotation while it is in L1.
    enum { COLUMNS = 64 };
    for (size_t j = 0; j < n; j += COLUMNS) {
      size_t count = n - j < COLUMNS ? n - j : COLUMNS;
      for (size_t i = 0; i < arg[1].u.len; ++i) {
        double *low = out + (size_t)array_item(arg[1], i).word*n + j;
        dense_rotate(low, low + n, turn[2*i], turn[2*i+1], count);
      }
    }
  } else if (op == SEQ_LU) {
    const double *x = dense_lanes(a, 0, n*n, out);
    if (x != out) memcpy(out, x, n*n*sizeof(double));
    const double *scales = dense_lanes(arg[1], 0, 2*n, work + n);
    if (!dense_finite(out, n*n) || !dense_lu(out, work, n, scales)) { ok = 0; goto done; }
  } else if (op == SEQ_SUBSTITUTE) {
    const double *lu = dense_lanes(a, 0, n*n + n + 1, work + n), *x = dense_lanes(arg[0], 0, cells, out);
    if (x != out) memcpy(out, x, cells*sizeof(double));
    dense_substitute(out, lu, work, n);
  } else {
    const double *x = dense_lanes(a, 0, m*n, work);
    if (x != work) memcpy(work, x, m*n*sizeof(double));
    if (!dense_finite(work, m*n)) { ok = 0; goto done; }
    if (op == SEQ_QR) dense_qr(out, work, work + m*n, m, n);
    else dense_tridiagonal(out, work, work + n*n, n, arg[1].word != 0);
  }
  ok = 1;
  int nan = 0;
  for (size_t i = 0; i < cells; ++i) nan |= out[i] != out[i];
  if (nan) ok = 0;
done:
  free(work);
  if (ok == 1) simd_array(f, s, h, cells);
  else if (h) release(f, &(Slot){.owner = h});
  return ok;
}
#endif

/* Packed complex and binary32 lanes keep their own storage rules. */
static int seq_covers(Slot v) {
  return v.kind == ARRAY && v.owner && !pair_storage(v) && storage(v.owner) != f32_lanes;
}

#ifndef SHIKI_NO_SORTED_BY_LOOKUP
/* `xs.sort_by_key(fn(i) { ys[i] })`, where the closure holds `ys` in field
   `column - 1` (native_codegen/sequence.rs). Take the keys from `ys` at once,
   without a call and a boxed key for each item. An index out of bounds is
   left to the portable body, which traps in the closure. */
static int seq_sorted_by_lookup(Frame *f, const Site *s, Slot xs, Slot closure, int64_t column) {
  size_t n = xs.u.len;
  if (!column || closure.kind != CLOSURE || !seq_covers(xs)) return 0;
  Slot ys = project(closure, (size_t)column - 1);
  if (!seq_covers(ys) || n > SIZE_MAX / sizeof(SeqKey)) return 0;
  if (n < 2) {
    if (n && (uint64_t)array_item(xs, 0).word >= ys.u.len) return 0;
    f->slots[s->dst] = retain(f, xs);
    return 1;
  }
  SeqKey *at = rt_malloc(f->counts, n * sizeof *at);
  if (!at) return -1;
  for (size_t i = 0; i < n; ++i) {
    uint64_t k = (uint64_t)array_item(xs, i).word;
    if (k >= ys.u.len) { free(at); return 0; }
    at[i].at = (size_t)k;
  }
  if (seq_permute(f, s, ys, at, n, at) < 0) return -1;
  Slot keys = take(&f->slots[s->dst]);
  int ok = seq_sort(f, s, xs, keys);
  release(f, &keys);
  return ok;
}
#endif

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
        if (seq_permute(f, s, xs, order, n, block) < 0) goto oom;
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
    if (seq_permute(f, s, xs, src, n, block) < 0) goto oom;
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

#ifndef SHIKI_NO_CRC32
// IEEE 802.3, reflected polynomial 0xedb88320. ARM crc32b implements
// this polynomial (unlike x86 CRC32, which implements Castagnoli).
#if defined(__ARM_FEATURE_CRC32)
#include <arm_acle.h>
#else
static const uint32_t crc32_table[256] = {
  0x00000000, 0x77073096, 0xee0e612c, 0x990951ba, 0x076dc419, 0x706af48f, 0xe963a535, 0x9e6495a3,
  0x0edb8832, 0x79dcb8a4, 0xe0d5e91e, 0x97d2d988, 0x09b64c2b, 0x7eb17cbd, 0xe7b82d07, 0x90bf1d91,
  0x1db71064, 0x6ab020f2, 0xf3b97148, 0x84be41de, 0x1adad47d, 0x6ddde4eb, 0xf4d4b551, 0x83d385c7,
  0x136c9856, 0x646ba8c0, 0xfd62f97a, 0x8a65c9ec, 0x14015c4f, 0x63066cd9, 0xfa0f3d63, 0x8d080df5,
  0x3b6e20c8, 0x4c69105e, 0xd56041e4, 0xa2677172, 0x3c03e4d1, 0x4b04d447, 0xd20d85fd, 0xa50ab56b,
  0x35b5a8fa, 0x42b2986c, 0xdbbbc9d6, 0xacbcf940, 0x32d86ce3, 0x45df5c75, 0xdcd60dcf, 0xabd13d59,
  0x26d930ac, 0x51de003a, 0xc8d75180, 0xbfd06116, 0x21b4f4b5, 0x56b3c423, 0xcfba9599, 0xb8bda50f,
  0x2802b89e, 0x5f058808, 0xc60cd9b2, 0xb10be924, 0x2f6f7c87, 0x58684c11, 0xc1611dab, 0xb6662d3d,
  0x76dc4190, 0x01db7106, 0x98d220bc, 0xefd5102a, 0x71b18589, 0x06b6b51f, 0x9fbfe4a5, 0xe8b8d433,
  0x7807c9a2, 0x0f00f934, 0x9609a88e, 0xe10e9818, 0x7f6a0dbb, 0x086d3d2d, 0x91646c97, 0xe6635c01,
  0x6b6b51f4, 0x1c6c6162, 0x856530d8, 0xf262004e, 0x6c0695ed, 0x1b01a57b, 0x8208f4c1, 0xf50fc457,
  0x65b0d9c6, 0x12b7e950, 0x8bbeb8ea, 0xfcb9887c, 0x62dd1ddf, 0x15da2d49, 0x8cd37cf3, 0xfbd44c65,
  0x4db26158, 0x3ab551ce, 0xa3bc0074, 0xd4bb30e2, 0x4adfa541, 0x3dd895d7, 0xa4d1c46d, 0xd3d6f4fb,
  0x4369e96a, 0x346ed9fc, 0xad678846, 0xda60b8d0, 0x44042d73, 0x33031de5, 0xaa0a4c5f, 0xdd0d7cc9,
  0x5005713c, 0x270241aa, 0xbe0b1010, 0xc90c2086, 0x5768b525, 0x206f85b3, 0xb966d409, 0xce61e49f,
  0x5edef90e, 0x29d9c998, 0xb0d09822, 0xc7d7a8b4, 0x59b33d17, 0x2eb40d81, 0xb7bd5c3b, 0xc0ba6cad,
  0xedb88320, 0x9abfb3b6, 0x03b6e20c, 0x74b1d29a, 0xead54739, 0x9dd277af, 0x04db2615, 0x73dc1683,
  0xe3630b12, 0x94643b84, 0x0d6d6a3e, 0x7a6a5aa8, 0xe40ecf0b, 0x9309ff9d, 0x0a00ae27, 0x7d079eb1,
  0xf00f9344, 0x8708a3d2, 0x1e01f268, 0x6906c2fe, 0xf762575d, 0x806567cb, 0x196c3671, 0x6e6b06e7,
  0xfed41b76, 0x89d32be0, 0x10da7a5a, 0x67dd4acc, 0xf9b9df6f, 0x8ebeeff9, 0x17b7be43, 0x60b08ed5,
  0xd6d6a3e8, 0xa1d1937e, 0x38d8c2c4, 0x4fdff252, 0xd1bb67f1, 0xa6bc5767, 0x3fb506dd, 0x48b2364b,
  0xd80d2bda, 0xaf0a1b4c, 0x36034af6, 0x41047a60, 0xdf60efc3, 0xa867df55, 0x316e8eef, 0x4669be79,
  0xcb61b38c, 0xbc66831a, 0x256fd2a0, 0x5268e236, 0xcc0c7795, 0xbb0b4703, 0x220216b9, 0x5505262f,
  0xc5ba3bbe, 0xb2bd0b28, 0x2bb45a92, 0x5cb36a04, 0xc2d7ffa7, 0xb5d0cf31, 0x2cd99e8b, 0x5bdeae1d,
  0x9b64c2b0, 0xec63f226, 0x756aa39c, 0x026d930a, 0x9c0906a9, 0xeb0e363f, 0x72076785, 0x05005713,
  0x95bf4a82, 0xe2b87a14, 0x7bb12bae, 0x0cb61b38, 0x92d28e9b, 0xe5d5be0d, 0x7cdcefb7, 0x0bdbdf21,
  0x86d3d2d4, 0xf1d4e242, 0x68ddb3f8, 0x1fda836e, 0x81be16cd, 0xf6b9265b, 0x6fb077e1, 0x18b74777,
  0x88085ae6, 0xff0f6a70, 0x66063bca, 0x11010b5c, 0x8f659eff, 0xf862ae69, 0x616bffd3, 0x166ccf45,
  0xa00ae278, 0xd70dd2ee, 0x4e048354, 0x3903b3c2, 0xa7672661, 0xd06016f7, 0x4969474d, 0x3e6e77db,
  0xaed16a4a, 0xd9d65adc, 0x40df0b66, 0x37d83bf0, 0xa9bcae53, 0xdebb9ec5, 0x47b2cf7f, 0x30b5ffe9,
  0xbdbdf21c, 0xcabac28a, 0x53b39330, 0x24b4a3a6, 0xbad03605, 0xcdd70693, 0x54de5729, 0x23d967bf,
  0xb3667a2e, 0xc4614ab8, 0x5d681b02, 0x2a6f2b94, 0xb40bbe37, 0xc30c8ea1, 0x5a05df1b, 0x2d02ef8d,
};
#endif
static Slot seq_crc32(Slot bytes) {
  const char *error = "byte limit exceeded";
  if (bytes.u.len <= 16777216) {
    uint32_t crc = UINT32_MAX;
    error = "byte outside 0..255";
    const int64_t *words = bytes.kind == ARRAY && bytes.owner &&
        storage(bytes.owner) == int_lanes ? bytes.ptr : NULL;
    size_t i = 0;
#if defined(__ARM_FEATURE_CRC32) && defined(__aarch64__) && defined(__AARCH64EL__)
    if (bytes.kind == BYTE_ARRAY) {
      const unsigned char *src = bytes.ptr;
      for (; bytes.u.len - i >= 8; i += 8) {
        uint64_t block;
        memcpy(&block, src + i, sizeof block);
        crc = __crc32d(crc, block);
      }
    } else if (words) {
      // Validate all high bits before narrowing a group of Int lanes.
      for (; bytes.u.len - i >= 8; i += 8) {
        uint64_t check = 0, block = 0;
        for (unsigned j = 0; j < 8; ++j) {
          uint64_t value = (uint64_t)words[i + j];
          check |= value;
          block |= value << (8 * j);
        }
        if (check > 255) goto invalid;
        crc = __crc32d(crc, block);
      }
    }
#endif
    for (; i < bytes.u.len; ++i) {
      uint64_t b = (uint64_t)(words ? words[i] : array_item(bytes, i).word);
      if (b > 255) goto invalid;
#if defined(__ARM_FEATURE_CRC32)
      crc = __crc32b(crc, (uint8_t)b);
#else
      crc = (crc >> 8) ^ crc32_table[(uint8_t)(crc ^ b)];
#endif
    }
    return (Slot){.kind = INLINE, .inner = INTEGER, .ptr = "Ok", .u.len = (size_t)~crc};
  }
invalid:
  return (Slot){.kind = NICHE_ERR, .word = 1, .inner = TEXT, .ptr = error, .u.len = strlen(error)};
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
    result = (Slot){.kind = INLINE, .inner = BOOLEAN, .ptr = "Ok", .u.len = (size_t)reply.data[0]};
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

// #1256. Whole-function forms of the JSON and regex facades in Shiki.
//
// A kernel accepts only input for which the portable body returns a plain
// value. For everything else (a syntax error, a duplicate key, a limit, an
// active tape, too little call depth, cancellation, no memory) it releases
// what it built and answers SIMD_FALLBACK. The body in serde.shiki or
// regex.shiki then runs from the start and alone words every diagnostic.
// The bootstrap compiler has no parse_f64 and leaves json_dom out.
#if !defined(SHIKI_NO_CHECKED_ARRAY) || !defined(SHIKI_NO_JSON_QUOTE) || \
    !defined(SHIKI_NO_REGEX_GROUPS) || !defined(SHIKI_NO_REGEX_SPAN) || \
    !defined(SHIKI_NO_SORTED_BY_LOOKUP) || \
    (!defined(SHIKI_NO_JSON_DOM) && !defined(SHIKI_COMPILER_NUMBERS))
#ifdef SHIKI_TASKS
static int seq_can_pack(const Context *ctx);
#else
static int seq_can_pack(const Context *ctx) {
  return ctx->depth < ctx->limit;
}
#endif
#endif

#if !defined(SHIKI_NO_JSON_QUOTE) || !defined(SHIKI_NO_REGEX_GROUPS) || \
    !defined(SHIKI_NO_REGEX_SPAN) || !defined(SHIKI_NO_SORTED_BY_LOOKUP) || \
    (!defined(SHIKI_NO_JSON_DOM) && !defined(SHIKI_COMPILER_NUMBERS))
// Whether the calls of the portable body, `frames` deep, could not trap.
static int format_headroom(const Context *ctx, const Frame *f, U frames) {
  // A task context has no fast entry limit, but the same call depth.
  U limit = ctx->limit ? ctx->limit : DEPTH;
  return !f->chunk->tape && seq_can_pack(ctx) && ctx->depth + frames < limit;
}
#endif

#if !defined(SHIKI_NO_JSON_QUOTE) || \
    (!defined(SHIKI_NO_JSON_DOM) && !defined(SHIKI_COMPILER_NUMBERS))
// The first quote, backslash or control character at or after `i`. In the
// word test a borrow can only flag bytes above a true hit, so a word without
// a flag has none, on either byte order.
static size_t json_plain(const unsigned char *p, size_t i, size_t n) {
  const uint64_t high = TEXT_ONES << 7;
  for (; n - i >= 8; i += 8) {
    uint64_t w = text_word(p + i), q = w ^ (TEXT_ONES * 34), b = w ^ (TEXT_ONES * 92);
    uint64_t hit = ((w - TEXT_ONES * 32) & ~w) | ((q - TEXT_ONES) & ~q) | ((b - TEXT_ONES) & ~b);
    if (hit & high) break;
  }
  while (i < n && p[i] >= 32 && p[i] != 34 && p[i] != 92) ++i;
  return i;
}
#endif

#if !defined(SHIKI_NO_JSON_DOM) && !defined(SHIKI_COMPILER_NUMBERS)
// The limits of std.serde::read.
enum { DOM_BYTES = 16777216, DOM_VALUES = 1048576, DOM_DEPTH = 64, DOM_FRAMES = 96 };
enum { DOM_NULL, DOM_BOOL, DOM_INT, DOM_FLOAT, DOM_TEXT, DOM_LIST, DOM_OBJECT };
typedef struct { Desc d; char name[8]; } StaticShape;
#define DOM_SCALAR(k, text) {{.storage = TYPED, .stride = 8, .arity = 1, .static_depth = 1, \
                              .alignment = 8, .kinds = {k}}, text}
#define DOM_VIEW(k, levels, text) {{.storage = TYPED, .stride = sizeof(View), .arity = 1, .refs = 1, \
                                    .static_depth = levels, .alignment = 8, .kinds = {k}}, text}
// The same descriptors as those of a generated constructor.
static const StaticShape dom_shapes[] = {
  {{0}, ""}, DOM_SCALAR(BOOLEAN, "Bool"), DOM_SCALAR(INTEGER, "Int"), DOM_SCALAR(FLOAT64, "Float"),
  DOM_VIEW(TEXT, 1, "Text"), DOM_VIEW(ARRAY, 0, "List"), DOM_VIEW(ARRAY, 0, "Object")
};
static const struct { Buffer b; char name[8]; } dom_null = {
  {.h = {.strong = SIZE_MAX, .depth = 1, .layout = PAYLOAD_IMMORTAL},
   .desc = {.stride = sizeof(Slot)}}, "Null"
};

// Every finished value waits in `stack`, which owns its references, until its
// container takes it. A failure therefore has one place to release.
typedef struct {
  const Context *ctx;
  Frame *f;
  Slot text, *stack;
  const unsigned char *p;
  size_t n, at, top, cap, values, bytes_cap;
  unsigned char *bytes; // the decoded form of a string with escapes
} Dom;

static Slot *dom_push(Dom *d) {
  if (d->top == d->cap) {
    size_t cap = d->cap ? 2 * d->cap : 64;
    Slot *next = rt_realloc(d->f->counts, d->stack, cap * sizeof(Slot));
    if (!next) return NULL;
    d->stack = next;
    d->cap = cap;
  }
  return &d->stack[d->top++];
}
static void dom_space(Dom *d) {
  const unsigned char *p = d->p;
  size_t i = d->at;
  while (i < d->n && (p[i] == 32 || p[i] == 10 || p[i] == 13 || p[i] == 9)) ++i;
  d->at = i;
}
static int dom_hex(const unsigned char *p, U *out) {
  U x = 0;
  for (size_t i = 0; i < 4; ++i) {
    U c = p[i], v = c - '0';
    if (v > 9) {
      v = (c | 32) - 'a';
      if (v > 5) return 0;
      v += 10;
    }
    x = x << 4 | v;
  }
  *out = x;
  return 1;
}
// The string that starts after the quote at `at`. Its slot is pushed.
static int dom_string(Dom *d) {
  const unsigned char *p = d->p;
  size_t start = d->at + 1, i = json_plain(p, start, d->n);
  if (i == d->n) return 0;
  if (p[i] == 34) {
    Slot *out = dom_push(d);
    if (!out) return 0;
    if (!text_part(d->f, d->text, start, i, out)) { --d->top; return 0; }
    d->at = i + 1;
    return 1;
  }
  size_t used = 0, from = start;
  for (;;) {
    // An escape never decodes to more bytes than it takes in the source.
    size_t run = i - from;
    if (d->bytes_cap - used < run + 4) {
      size_t cap = 2 * d->bytes_cap + run + 64;
      unsigned char *next = rt_realloc(d->f->counts, d->bytes, cap);
      if (!next) return 0;
      d->bytes = next;
      d->bytes_cap = cap;
    }
    memcpy(d->bytes + used, p + from, run);
    used += run;
    if (p[i] == 34) break;
    if (p[i] != 92 || ++i == d->n) return 0;
    U c = p[i++];
    switch (c) {
    case 34: case 92: case 47: break;
    case 'n': c = 10; break;
    case 'r': c = 13; break;
    case 't': c = 9; break;
    case 'b': c = 8; break;
    case 'f': c = 12; break;
    case 'u': {
      if (d->n - i < 4 || !dom_hex(p + i, &c)) return 0;
      i += 4;
      if (c >= 0xd800 && c <= 0xdfff) {
        U low;
        if (c > 0xdbff || d->n - i < 6 || p[i] != 92 || p[i+1] != 'u' ||
            !dom_hex(p + i + 2, &low) || low < 0xdc00 || low > 0xdfff) return 0;
        c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
        i += 6;
      }
      break;
    }
    default: return 0;
    }
    used += encode_char(c, d->bytes + used);
    from = i;
    i = json_plain(p, i, d->n);
    if (i == d->n) return 0;
  }
  Slot *out = dom_push(d);
  if (!out) return 0;
  if (!copy_text_part(d->f, (Slot){.kind = TEXT, .ptr = d->bytes, .u.len = used}, out)) {
    --d->top;
    return 0;
  }
  d->at = i + 1;
  return 1;
}
static size_t dom_digits(const Dom *d, size_t i) {
  while (i < d->n && (unsigned)(d->p[i] - '0') < 10) ++i;
  return i;
}
// A JSON number, as an Int when it is written as one and fits.
static int dom_number(Dom *d, int *tag, int64_t *word) {
  const unsigned char *p = d->p;
  size_t start = d->at, first = start + (p[start] == '-'), end = dom_digits(d, first);
  if (end == first || (end > first + 1 && p[first] == '0')) return 0;
  int real = 0;
  size_t whole = end;
  if (end < d->n && p[end] == '.') {
    real = 1;
    size_t fraction = ++end;
    end = dom_digits(d, end);
    if (end == fraction) return 0;
  }
  if (end < d->n && (p[end] | 32) == 'e') {
    real = 1;
    if (++end < d->n && (p[end] == '+' || p[end] == '-')) ++end;
    size_t exponent = end;
    end = dom_digits(d, end);
    if (end == exponent) return 0;
  }
  if (!real && whole - first <= 19) {
    uint64_t x = 0; // 19 digits fit in 64 bits
    for (size_t i = first; i < whole; ++i) x = 10 * x + (uint64_t)(p[i] - '0');
    if (x <= (uint64_t)INT64_MAX + (first != start)) {
      *tag = DOM_INT;
      *word = (int64_t)(first != start ? 0 - x : x);
      d->at = end;
      return 1;
    }
  }
  double v;
  if (!parse_f64(d->f->counts, p + start, end - start, &v) || !isfinite(v)) return 0;
  *tag = DOM_FLOAT;
  *word = (int64_t)fmBits(v);
  d->at = end;
  return 1;
}
static Slot dom_node(int tag, Header *h) {
  return (Slot){.kind = VARIANT, .word = tag, .owner = h, .ptr = h->fields, .u.len = 1};
}
static Header *dom_variant(Dom *d, int tag, U levels) {
  Header *h = allocate_shape(d->f, &dom_shapes[tag].d, NULL);
  if (!h) return NULL;
  h->tag = (U)tag;
  h->len = 1;
  h->depth = levels & 0xffffff;
  return h;
}
// Move the values above `base` into an array and replace them by its variant.
static int dom_close(Dom *d, int tag, size_t base) {
  size_t n = d->top - base;
  Header *h = allocate_lanes(d->f, n, sizeof(Slot));
  if (!h) return 0;
  U levels = 0;
  for (size_t i = base; i < d->top; ++i) {
    U k = d->stack[i].owner->depth;
    if (k > levels) levels = k;
  }
  Header *v = dom_variant(d, tag, levels + 2);
  Slot items = {.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  if (!v) { release(d->f, &items); return 0; }
  if (n) rt_copy(d->f->counts, h->fields, d->stack + base, n * sizeof(Slot));
  h->len = n;
  h->depth = (levels + 1) & 0xffffff;
  d->top = base;
  *(View *)v->fields = (View){h, h->fields, n};
  Slot *out = dom_push(d);
  if (!out) { // Only an empty container at the capacity of the stack.
    Slot node = dom_node(tag, v);
    release(d->f, &node);
    return 0;
  }
  *out = dom_node(tag, v);
  return 1;
}
// Replace a key and its value by their tuple.
static int dom_pair(Dom *d) {
  Header *h = allocate_fixed(d->f, 2);
  if (!h) return 0;
  Slot *pair = &d->stack[d->top - 2];
  h->desc->name = "";
  h->fields[0] = pair[0];
  h->fields[1] = pair[1];
  h->len = 2;
  h->depth = pair[1].owner->depth + 1;
  --d->top;
  *pair = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 2};
  return 1;
}
// Whether the tuples above `base` have distinct keys. A long probe, which only
// chosen keys cause, is left to the Set of the portable body.
static int dom_distinct(Dom *d, size_t base) {
  size_t n = d->top - base;
  const Slot *items = d->stack + base;
  if (n <= 8) {
    for (size_t i = 1; i < n; ++i) {
      const Slot *a = &items[i].owner->fields[0];
      for (size_t j = 0; j < i; ++j) {
        const Slot *b = &items[j].owner->fields[0];
        if (a->u.len == b->u.len && equal_text(a->ptr, b->ptr, a->u.len)) return 0;
      }
    }
    return 1;
  }
  size_t cap = 32;
  while (cap < 2 * n) cap *= 2;
  U *table = rt_calloc(d->f->counts, cap, sizeof *table);
  if (!table) return 0;
  int distinct = 1;
  for (size_t i = 0; distinct && i < n; ++i) {
    const Slot *a = &items[i].owner->fields[0];
    size_t at = (size_t)text_hash(a->ptr, a->u.len) & (cap - 1), steps = 0;
    for (; table[at]; at = (at + 1) & (cap - 1)) {
      const Slot *b = &items[table[at] - 1].owner->fields[0];
      if (++steps > 64 || (a->u.len == b->u.len && equal_text(a->ptr, b->ptr, a->u.len))) {
        distinct = 0;
        break;
      }
    }
    if (distinct) table[at] = (U)(i + 1);
  }
  free(table);
  return distinct;
}
static int dom_word(Dom *d, const char *word, size_t n) {
  if (d->n - d->at < n || memcmp(d->p + d->at, word, n)) return 0;
  d->at += n;
  return 1;
}
// Push the value at `at`. The nesting limit bounds the recursion.
static int dom_value(Dom *d, U level) {
  if (level > DOM_DEPTH) return 0;
  dom_space(d);
  if (d->at == d->n || !d->values) return 0;
  // Stop early for a request that the portable loop would also see.
  if (!(--d->values & 1023) && !seq_can_pack(d->ctx)) return 0;
  const unsigned char *p = d->p;
  U c = p[d->at];
  int tag = DOM_BOOL;
  int64_t word = 0;
  if (c == 34) {
    if (!dom_string(d)) return 0;
    Header *h = dom_variant(d, DOM_TEXT, 1);
    if (!h) return 0;
    Slot *v = &d->stack[d->top - 1];
    *(View *)h->fields = (View){v->owner, v->ptr, v->u.len};
    *v = dom_node(DOM_TEXT, h);
    return 1;
  }
  if (c == '[' || c == '{') {
    int object = c == '{';
    U close = c + 2; // both pairs are two code points apart
    size_t base = d->top;
    ++d->at;
    dom_space(d);
    if (d->at == d->n) return 0;
    if (p[d->at] == close) {
      ++d->at;
      return dom_close(d, object ? DOM_OBJECT : DOM_LIST, base);
    }
    for (;;) {
      if (object) {
        dom_space(d);
        if (d->at == d->n || p[d->at] != 34 || !dom_string(d)) return 0;
        dom_space(d);
        if (d->at == d->n || p[d->at] != ':') return 0;
        ++d->at;
      }
      if (!dom_value(d, level + 1) || (object && !dom_pair(d))) return 0;
      dom_space(d);
      if (d->at == d->n) return 0;
      c = p[d->at++];
      if (c == close) break;
      if (c != ',') return 0;
    }
    return (!object || dom_distinct(d, base)) && dom_close(d, object ? DOM_OBJECT : DOM_LIST, base);
  }
  if (c == 'n') {
    if (!dom_word(d, "null", 4)) return 0;
    Slot *out = dom_push(d);
    if (!out) return 0;
    *out = (Slot){.kind = VARIANT, .owner = (Header *)(void *)&dom_null, .ptr = dom_null.name};
    return 1;
  }
  if (c == 't') {
    if (!dom_word(d, "true", 4)) return 0;
    word = 1;
  } else if (c == 'f') {
    if (!dom_word(d, "false", 5)) return 0;
  } else if (c != '-' && c - '0' > 9) {
    return 0;
  } else if (!dom_number(d, &tag, &word)) {
    return 0;
  }
  Slot *out = dom_push(d);
  if (!out) return 0;
  Header *h = dom_variant(d, tag, 1);
  if (!h) { --d->top; return 0; }
  memcpy(h->fields, &word, sizeof word);
  *out = dom_node(tag, h);
  return 1;
}
// std.serde::native_parse
static U json_dom(Context *ctx, Frame *f, const Site *s, Slot text) {
  if (s->n != 1 || text.kind != TEXT || text.u.len > DOM_BYTES ||
      !format_headroom(ctx, f, DOM_FRAMES)) return SIMD_FALLBACK;
  Dom d = {.ctx = ctx, .f = f, .text = text, .p = text.ptr, .n = text.u.len, .values = DOM_VALUES};
  int ok = dom_value(&d, 0);
  if (ok) {
    dom_space(&d);
    ok = d.at == d.n;
  }
  if (ok) {
    Slot v = d.stack[--d.top];
    assert(!d.top);
    v.inner = VARIANT; // The tag of the payload is also in its header.
    v.kind = NICHE_OK;
    v.word = 0;
    f->slots[s->dst] = v;
  }
  while (d.top) release(f, &d.stack[--d.top]);
  free(d.stack);
  free(d.bytes);
  return ok ? 0 : SIMD_FALLBACK;
}
#endif

#ifndef SHIKI_NO_JSON_QUOTE
// std.serde::j_append_quote. Write the quoted text at the end of the
// accumulator, in place when this call owns it alone.
static U json_quote(Context *ctx, Frame *f, const Site *s) {
  if (s->n != 2 || !format_headroom(ctx, f, 16)) return SIMD_FALLBACK;
  Slot *out = &f->slots[s->ids[0]], text = f->slots[s->ids[1]];
  if (out->kind != TEXT || text.kind != TEXT) return SIMD_FALLBACK;
  const unsigned char *p = text.ptr;
  size_t n = text.u.len, left = out->u.len, plain = json_plain(p, 0, n), extra = 2;
  for (size_t i = plain; i < n; ++i) {
    unsigned char c = p[i];
    extra += c < 32 ? (c == 9 || c == 10 || c == 13 ? 1 : 5) : c == 34 || c == 92;
  }
  if (n > INT32_MAX || left > INT32_MAX) return SIMD_FALLBACK;
  size_t total = left + n + extra;
  Header *h = out->owner;
  if (!out->borrowed && h && unique(h) && out->ptr == h->fields &&
      left == buffer(h)->text_len && text.owner != h) {
    // A longer text than the buffer holds is often the longest of its value.
    // Leave room for the rest: an exact fit would double at the next comma.
    size_t size = total > buffer(h)->capacity ? total + total / 8 + 64 : total;
    if (!grow_text(f, h, left, size)) return SIMD_FALLBACK;
    buffer(h)->text_len = total;
    (void)take(out);
  } else {
    h = allocate_built(f, total);
    if (!h) return SIMD_FALLBACK;
    if (left) rt_copy(f->counts, h->fields, out->ptr, left);
    if (f->counts && out->owner && !unique(out->owner)) cow(f->counts, left);
  }
  unsigned char *to = (unsigned char *)h->fields + left;
  *to++ = 34;
  for (size_t i = 0;;) {
    size_t run = plain - i;
    if (run > 16 || f->counts) rt_copy(f->counts, to, p + i, run);
    else copy_short((char *)to, (const char *)p + i, run);
    to += run;
    if (plain == n) break;
    unsigned char c = p[plain];
    i = plain + 1;
    *to++ = 92;
    if (c == 34 || c == 92) *to++ = c;
    else if (c == 9) *to++ = 't';
    else if (c == 10) *to++ = 'n';
    else if (c == 13) *to++ = 'r';
    else {
      memcpy(to, "u00", 3);
      to[3] = (unsigned char)('0' + c / 16);
      to[4] = (unsigned char)"0123456789abcdef"[c % 16];
      to += 5;
    }
    plain = json_plain(p, i, n);
  }
  *to++ = 34;
  assert(to == (unsigned char *)h->fields + total);
  f->slots[s->dst] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = total};
  return 0;
}
#endif

#if !defined(SHIKI_NO_REGEX_GROUPS) || !defined(SHIKI_NO_REGEX_SPAN)
// One decimal offset of a span, followed by `stop`.
static int span_offset(const unsigned char *p, size_t n, size_t *at, unsigned char stop, size_t *out) {
  size_t i = *at, x = 0;
  for (; i < n && (unsigned)(p[i] - '0') < 10; ++i) {
    if (x > INT32_MAX) return 0;
    x = 10 * x + (size_t)(p[i] - '0');
  }
  if (i == *at || i == n || p[i] != stop) return 0;
  *at = i + 1;
  *out = x;
  return 1;
}
#endif

#ifndef SHIKI_NO_REGEX_SPAN
// std.regex::span. The offsets of `[start,end]` at `pos`, and the position
// after it (#1265). Every match of a facade loop reads one.
static U regex_span(Context *ctx, Frame *f, const Site *s) {
  static const struct { Desc d; char name[8]; } triple = {
    {.storage = TYPED, .stride = 24, .arity = 3, .static_depth = 1, .alignment = 8,
     .kinds = {INTEGER, INTEGER, INTEGER}}, ""
  };
  if (s->n != 2 || !format_headroom(ctx, f, 16)) return SIMD_FALLBACK;
  Slot data = f->slots[s->ids[0]];
  int64_t pos = f->slots[s->ids[1]].word;
  if (data.kind != RECORD || data.u.len != 1) return SIMD_FALLBACK;
  data = project(data, 0);
  if (data.kind != OCTETS || pos < 0 || (uint64_t)pos >= data.u.len) return SIMD_FALLBACK;
  const unsigned char *p = data.ptr;
  size_t at = (size_t)pos + 1, start, end;
  if (p[pos] != '[' || !span_offset(p, data.u.len, &at, ',', &start) ||
      !span_offset(p, data.u.len, &at, ']', &end)) return SIMD_FALLBACK;
  Header *row = allocate_shape(f, &triple.d, NULL);
  if (!row) return SIMD_FALLBACK;
  const int64_t fields[3] = {(int64_t)start, (int64_t)end, (int64_t)at};
  memcpy(row->fields, fields, sizeof fields);
  row->len = 3;
  row->depth = 1;
  f->slots[s->dst] = (Slot){.kind = VARIANT, .owner = row, .ptr = row->fields, .u.len = 3};
  return 0;
}
#endif

#ifndef SHIKI_NO_REGEX_GROUPS
// std.regex::groups. The groups of one match from its compact JSON row
// `[[start,end],null,...]`, and the position after the row.
static U regex_groups(Context *ctx, Frame *f, const Site *s) {
  static const struct { Desc d; char name[8]; } pair = {
    {.storage = TYPED, .stride = 32, .arity = 2, .refs = 1, .alignment = 8,
     .kinds = {ARRAY, INTEGER}}, ""
  };
  if (s->n != 3 || !format_headroom(ctx, f, 16)) return SIMD_FALLBACK;
  Slot data = f->slots[s->ids[0]], input = f->slots[s->ids[2]];
  int64_t pos = f->slots[s->ids[1]].word;
  if (data.kind != RECORD || data.u.len != 1 || input.kind != RECORD || input.u.len != 1) return SIMD_FALLBACK;
  data = project(data, 0);
  input = project(input, 0);
  if (data.kind != OCTETS || input.kind != OCTETS || pos < 0 || (uint64_t)pos >= data.u.len) return SIMD_FALLBACK;
  const unsigned char *p = data.ptr;
  size_t n = data.u.len, at = (size_t)pos + 1, count = 0;
  // Each group but the last ends in a comma outside the spans.
  for (size_t i = at; i < n && p[i] != ']'; ++count) {
    if (p[i] == '[') while (i < n && p[i] != ']') ++i;
    else i += 3;
    if (++i < n && p[i] == ',') ++i;
  }
  if (!count) return SIMD_FALLBACK;
  Desc d = {.storage = OPTIONS, .stride = sizeof(OptionalView), .alignment = 8, .refs = 1};
  Header *h = new_elements(f, d, count);
  if (!h) return SIMD_FALLBACK;
  h->depth = 2;
  OptionalView *out = (OptionalView *)h->fields;
  input.kind = TEXT;
  while (at < n && p[at] != ']') {
    OptionalView v = {0};
    if (h->len == count) goto fallback;
    if (p[at] == 'n') {
      at += 4;
    } else {
      size_t start, end;
      Slot part;
      if (p[at++] != '[' || !span_offset(p, n, &at, ',', &start) ||
          !span_offset(p, n, &at, ']', &end) || start > end || end > input.u.len ||
          !text_part(f, input, start, end, &part)) goto fallback;
      v.view = (View){part.owner, part.ptr, part.u.len};
      v.inner = TEXT;
    }
    out[h->len++] = v;
    if (at < n && p[at] == ',') ++at;
  }
  if (at >= n) goto fallback;
  Header *row = allocate_shape(f, &pair.d, NULL);
  if (!row) goto fallback;
  row->len = 2;
  row->depth = 3;
  struct { Header *owner; int64_t next; const void *ptr; size_t len; } fields = {
    h, (int64_t)at + 1, h->fields, h->len
  };
  memcpy(row->fields, &fields, sizeof fields);
  f->slots[s->dst] = (Slot){.kind = NICHE_OK, .inner = VARIANT, .owner = row,
                            .ptr = row->fields, .u.len = 2};
  return 0;
fallback:;
  Slot partial = array_view(h);
  release(f, &partial);
  return SIMD_FALLBACK;
}
#endif

#ifndef SHIKI_NO_CHECKED_ARRAY
// The public codecs check their own 16 MiB limit before this conversion.
// Preserve the loop (including valid's call frame) whenever it can trap
// or observe cancellation. No partial buffer escapes on a late bad byte.
static U seq_checked_array(Context *ctx, Frame *f, const Site *s, Slot a) {
  size_t n = a.u.len;
  if (s->n != 1 || f->chunk->tape || n > INT32_MAX ||
      (n && !seq_can_pack(ctx))) return SIMD_FALLBACK;
  Slot raw;
  if (a.kind == BYTE_ARRAY) {
    raw = retain(f, a);
    raw.kind = OCTETS;
  } else {
    if (a.kind != ARRAY || (n && storage(a.owner) != int_lanes)) return SIMD_FALLBACK;
    Header *h = allocate_lanes(f, n, 1);
    if (!h) return SIMD_FALLBACK;
    raw = (Slot){.kind = OCTETS, .owner = h, .ptr = h->fields, .u.len = n};
    const int64_t *src = a.ptr;
    unsigned char *dst = (unsigned char *)h->fields;
    for (size_t i = 0; i < n;) {
      size_t end = n - i > 1024 ? i + 1024 : n;
      for (; i < end; ++i) {
        uint64_t x = (uint64_t)src[i];
        if (x > 255) {
          release(f, &raw);
          return SIMD_FALLBACK;
        }
        dst[i] = (unsigned char)x;
      }
      if (i < n && !seq_can_pack(ctx)) {
        release(f, &raw);
        return SIMD_FALLBACK;
      }
    }
    record_copy(f->counts, n);
  }
  Header *bytes = allocate_fixed(f, 1);
  if (!bytes) {
    release(f, &raw);
    return SIMD_FALLBACK;
  }
  bytes->desc->name = "Bytes\0" "0\0raw";
  bytes->fields[0] = raw;
  bytes->len = 1;
  bytes->depth = depth(raw) + 1;
  f->slots[s->dst] = (Slot){.kind = NICHE_OK, .inner = RECORD, .owner = bytes,
                            .ptr = bytes->fields, .u.len = 1};
  return 0;
}
#endif

#ifndef SHIKI_NO_RESERVE
/* `String.with_capacity` and `Array.with_capacity` after their bounds check
   (issue #1258). The result is an ordinary empty value with one owner, so an
   append finds the room and nothing else can tell it from "" or []. The hint
   never fails: without memory the prelude returns the plain empty value. */
static int seq_reserve_text(Frame *f, const Site *s, size_t n) {
  Header *h = allocate_built(f, n);
  if (!h) return 0;
  buffer(h)->text_len = 0;
  f->slots[s->dst] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields};
  return 1;
}

/* `layout` has the stride of an element above its Slot kind, or above zero
   if only the element itself selects its storage. Such an array starts with
   Slots and `write_compact` adopts the block for the first element. */
static int seq_reserve_array(Frame *f, const Site *s, size_t n, int64_t layout) {
  size_t stride = (size_t)layout >> 8;
  U kind = (U)layout & 255;
  // Values on a derivative tape are Slots with an index, never lanes.
  if (!stride || n > SIZE_MAX / stride - sizeof(Slot) || f->chunk->tape) return 0;
  Header *h;
  if (!kind) {
    h = allocate_lanes(f, (n * stride + sizeof(Slot) - 1) / sizeof(Slot), sizeof(Slot));
  } else {
    h = allocate_lanes(f, n, stride);
    if (h && kind == TEXT)
      *h->desc = (Desc){.storage = STRINGS, .stride = sizeof(View), .alignment = 8, .refs = 1};
    else if (h)
      h->desc->storage = integer_lanes(kind) ? integer_lanes(kind) :
          kind == FLOAT64 ? wide_lanes : kind == FLOAT32 ? f32_lanes : complex_lanes;
  }
  if (!h) return 0;
  buffer(h)->text_len = 0;
  h->depth = 1;
  f->slots[s->dst] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
  return 1;
}
#endif

static U sequence(Context *ctx, Frame *f, const Site *s, U op) {
  if (!s->n) return SIMD_FALLBACK;
  Slot a = f->slots[s->ids[0]];
#ifndef SHIKI_NO_CHECKED_ARRAY
  if (op == SEQ_CHECKED_ARRAY) return seq_checked_array(ctx, f, s, a);
#endif
#if !defined(SHIKI_NO_JSON_DOM) && !defined(SHIKI_COMPILER_NUMBERS)
  if (op == SEQ_JSON_DOM) return json_dom(ctx, f, s, a);
#endif
#ifndef SHIKI_NO_JSON_QUOTE
  if (op == SEQ_JSON_QUOTE) return json_quote(ctx, f, s);
#endif
#ifndef SHIKI_NO_REGEX_GROUPS
  if (op == SEQ_REGEX_GROUPS) return regex_groups(ctx, f, s);
#endif
#ifndef SHIKI_NO_REGEX_SPAN
  if (op == SEQ_REGEX_SPAN) return regex_span(ctx, f, s);
#endif
  size_t n;
  int ok = 0;
#ifndef SHIKI_NO_SORTED_BY_LOOKUP
  if (op == SEQ_SORTED_BY_LOOKUP) {
    int64_t column = f->slots[s->dst].word;
    f->slots[s->dst] = (Slot){0};
    if (s->n != 2 || !format_headroom(ctx, f, 16)) return SIMD_FALLBACK;
    ok = seq_sorted_by_lookup(f, s, a, f->slots[s->ids[1]], column);
    return ok > 0 ? 0 : ok < 0 ? report(ctx, s, 7, "allocation failed") : SIMD_FALLBACK;
  }
#endif
#ifndef SHIKI_NO_RESERVE
  if (op == SEQ_RESERVE_TEXT || op == SEQ_RESERVE_ARRAY) {
    // Zero needs no buffer, and the prelude has rejected everything else.
    if (s->n != 1 || a.word <= 0 || a.word > 16777216) return SIMD_FALLBACK;
    n = (size_t)a.word;
    ok = op == SEQ_RESERVE_TEXT ? seq_reserve_text(f, s, n)
                                : seq_reserve_array(f, s, n, f->slots[s->dst].word);
    return ok ? 0 : SIMD_FALLBACK;
  }
#endif
#ifndef SHIKI_NO_CRC32
  if (op == SEQ_CRC32 && s->n == 1 && (a.kind == ARRAY || a.kind == BYTE_ARRAY)) {
    f->slots[s->dst] = seq_crc32(a);
    return 0;
  }
#endif
#ifdef SHIKI_PROVIDERS
#ifdef SHIKI_REGEX_NATIVE
  if (op >= SEQ_IS_MATCH && op <= SEQ_REPLACE_ALL) return seq_regex(ctx, f, s, op);
#endif
  // The wire is always little endian. Read logical lanes (including
  // sliced and narrow arrays), never the representation of a Slot.
  if (op == SEQ_PACK_INT || op == SEQ_PACK_REAL) {
    if (s->n != 2 || a.kind != RECORD || a.u.len != 2 || f->chunk->tape) return SIMD_FALLBACK;
    Slot raw = project(a, 0), used = project(a, 1), values = f->slots[s->ids[1]];
    if (raw.kind != OCTETS || (uint64_t)used.word > raw.u.len ||
        (values.kind != ARRAY && values.kind != BYTE_ARRAY) ||
        values.u.len > INT32_MAX / 8) return SIMD_FALLBACK;
    size_t bytes = values.u.len * 8;
    if ((uint64_t)used.word > INT32_MAX - bytes) return SIMD_FALLBACK;
    if (!bytes) {
      f->slots[s->dst] = retain(f, a);
      return 0;
    }
    size_t total = (size_t)used.word + bytes;
    Header *buf = allocate_fixed(f, 2);
    if (!buf) return report(ctx, s, 7, "allocation failed");
    Slot result = {.kind = RECORD, .owner = buf, .ptr = buf->fields, .u.len = 2};
    // Leave room for trailing metadata after a large field.
    size_t cap = total <= INT32_MAX - 64 ? total + 64 : total;
    Header *h = reserve_octets(f, raw, (size_t)used.word, total, cap, &buf->fields[0]);
    if (!h) {
      release(f, &result);
      return report(ctx, s, 7, "allocation failed");
    }
    unsigned char *dst = (unsigned char *)h->fields + used.word;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    if (values.kind == ARRAY && (storage(values.owner) == int_lanes ||
                                storage(values.owner) == wide_lanes)) {
      rt_copy(f->counts, dst, values.ptr, bytes);
    } else
#endif
    for (size_t i = 0; i < values.u.len; ++i) {
      Slot value = op == SEQ_PACK_REAL && real_storage(values) ? real_at(values, i) : array_item(values, i);
      uint64_t v = (uint64_t)value.word;
      for (unsigned j = 0; j < 8; ++j) *dst++ = (unsigned char)(v >> (8 * j));
    }
    buf->len = 2;
    buf->depth = depth(a);
    buf->desc->name = display_name(a.owner);
    buf->fields[0].u.len = total;
    buf->fields[1] = (Slot){.kind = INTEGER, .word = (int64_t)total};
    f->slots[s->dst] = result;
    return 0;
  }
  if (op == SEQ_UNPACK_INT || op == SEQ_UNPACK_REAL) {
    if (s->n != 3 || a.kind != RECORD || a.u.len != 1 || f->chunk->tape) return SIMD_FALLBACK;
    a = project(a, 0);
    if (a.kind != OCTETS) return SIMD_FALLBACK;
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
               .u.len = (size_t)fmBits(v)}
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
#if !defined(SHIKI_COMPILER_NUMBERS) && !defined(SHIKI_NO_FFT) && !defined(SHIKI_NO_FFT_AXES)
  } else if ((op == SEQ_FFT_AXES && s->n == 4) || (op == SEQ_FFT_REAL && s->n == 2)) {
    ok = seq_fft_axes(f, s, a, f->slots[s->ids[1]], op);
  } else if (op == SEQ_REAL_PARTS && s->n == 1) {
    ok = seq_real_parts(f, s, a);
#endif
#ifndef SHIKI_NO_DENSE
  } else if (op >= SEQ_MATMUL && op <= SEQ_SUBSTITUTE) {
    ok = seq_dense(f, s, a, op);
#endif
#ifndef SEQ_NO_SPLIT
  } else if (op == SEQ_SPLIT && s->n == 2 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]];
    if (sep.kind == TEXT) ok = seq_split(f, s, a, sep, SIZE_MAX, 0);
  } else if (op == SEQ_SPLITN && s->n == 3 && a.kind == TEXT) {
    // Zero parts, and the error of a negative count, stay with the prelude.
    Slot parts = f->slots[s->ids[1]], sep = f->slots[s->ids[2]];
    if (sep.kind == TEXT && parts.word > 0) ok = seq_split(f, s, a, sep, (size_t)parts.word - 1, 1);
#endif
#ifndef SEQ_NO_REPLACE
  } else if (op == SEQ_REPLACE && s->n == 3 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]], to = f->slots[s->ids[2]];
    if (sep.kind == TEXT && to.kind == TEXT) ok = seq_replace(f, s, a, sep, to, SIZE_MAX);
  } else if (op == SEQ_REPLACEN && s->n == 4 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]], to = f->slots[s->ids[2]], count = f->slots[s->ids[3]];
    if (sep.kind == TEXT && to.kind == TEXT && count.word >= 0)
      ok = seq_replace(f, s, a, sep, to, (size_t)count.word);
#endif
  } else if (op == SEQ_TEXT_REVERSE && s->n == 1 && a.kind == TEXT) {
    ok = seq_text_reverse(f, s, a);
  } else if (op == SEQ_TREE_RANGE && s->n == 4) {
    ok = seq_tree_range(f, s, a, f->slots[s->ids[1]], f->slots[s->ids[2]], f->slots[s->ids[3]].word != 0);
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
#ifndef SHIKI_NO_DISTINCT
  } else if (op >= SEQ_UNIQUE && op <= SEQ_PERMUTATION && seq_items(a)) {
    Slot b = s->n > 1 ? f->slots[s->ids[1]] : a;
    if (op == SEQ_PERMUTATION) {
      if (seq_items(b)) ok = seq_permutation(f, s, a, b);
    } else if (seq_items(b) && b.u.len == a.u.len) {
      ok = seq_unique(f, s, a, b);
    }
#endif
#ifndef SHIKI_NO_HEAP
  } else if (op == SEQ_HEAP_KEY_DIRECTION && s->n == 2) {
    int64_t key = f->slots[s->dst].word;
    simd_scalar(f, s, INTEGER, f->slots[s->ids[1]].word < 0 ? -key : key);
    return 0;
  } else if (op == SEQ_HEAP_PUSH_KEYED && s->n == 4) {
    if (depth(f->slots[s->ids[1]]) >= SHIKI_VALUE_DEPTH)
      return report(ctx, s, 4, "value depth limit exceeded");
    ok = heap_rise_keyed(f, s, f->slots[s->ids[2]].word);
  } else if (op >= SEQ_HEAP_DIRECTION && op <= SEQ_HEAP_SORTED && s->n == 3 &&
             (a.kind == ARRAY || a.kind == BYTE_ARRAY)) {
    int64_t direction = f->slots[s->ids[2]].word;
    SeqHeap h;
    if (op == SEQ_HEAP_DIRECTION) ok = heap_direction(f, s, a, direction);
    else if (keyed_heap(direction) && op == SEQ_HEAP_SORTED) ok = heap_sorted_keyed(f, s, a, direction);
    else if (keyed_heap(direction) && op == SEQ_HEAP_SINK && a.u.len) ok = heap_sink_keyed(f, s, direction);
    else if (op == SEQ_HEAP_SORTED) ok = direction && a.owner ? heap_sorted(f, s, a, direction) : 0;
    else if (a.u.len && heap_open(&h, f, a, direction)) {
      ok = op == SEQ_HEAP_RISE ? heap_rise(&h) : heap_sink(f, &h, NULL);
      f->slots[s->ids[0]] = h.items;
      ok = heap_result(f, s, ok);
    }
#endif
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
