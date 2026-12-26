/* Whole-array forms of the prelude's ordering and traversal functions
   (ADR 0282). `native_codegen/sequence.rs` selects them at function entry
   by name; SIMD_FALLBACK runs the verified Core body instead. */
enum { SEQ_SORTED = 1, SEQ_KEYED, SEQ_REVERSE, SEQ_RANGE, SEQ_KEYS, SEQ_VALUES };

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
  const Slot *from = xs.owner->stride == sizeof(Slot) ? xs.ptr : NULL;
  for (size_t i = 0; i < n; ++i) {
    if (from && n - i > 16) {
      SEQ_FETCH(from + order[i + 16].at);
      SEQ_FETCH(from[order[i + 8].at].owner);
    }
    out[i] = retain(f, logical_field(xs, order[i].at));
  }
}

/* `xs` in the order of `keys`. 1: stored in the frame, -1: allocation failed. */
static int seq_sort(Frame *f, const Site *s, Slot xs, Slot keys) {
  size_t n = xs.u.len;
  SeqKey *block = NULL, *order = n ? seq_order(f->counts, keys, n, &block) : NULL;
  Header *h = NULL;
  if (n && !order) goto done;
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

static int seq_reverse(Frame *f, const Site *s, Slot xs, size_t n) {
  const char *d = simd_layout(xs);
  Header *h = d ? simd_packed(f, n, xs.owner->stride, d) : simd_new(f, n);
  if (!h) return -1;
  if (!d) {
    for (size_t i = 0; i < n; ++i) h->fields[i] = retain(f, logical_field(xs, n - 1 - i));
    simd_result(f, s, h);
    return 1;
  }
  if (h->stride == 1) {
    const uint8_t *from = xs.ptr;
    uint8_t *to = (uint8_t *)h->fields;
    for (size_t i = 0; i < n; ++i) to[i] = from[n - 1 - i];
  } else if (h->stride == sizeof(int64_t) && d == int_lanes) {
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
    collect_ranks((Hamt *)t->trie.owner, found);
    for (size_t i = 0; i < n; ++i) keys[i] = found[i].key.leaf->slots[found[i].offset];
    Header h = {.descriptor = "", .fields = keys, .len = n, .stride = sizeof(Slot)};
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
  if (ordered_pair(root, order[0])[field].kind == INTEGER) {
    int64_t *out = seq_words(f, &h, n);
    if (!out) return -1;
    for (size_t i = 0; i < n; ++i) out[i] = ordered_pair(root, order[i])[field].word;
    simd_array(f, s, h, n);
    return 1;
  }
  h = simd_new(f, n);
  if (!h) return -1;
  for (size_t i = 0; i < n; ++i) h->fields[i] = retain(f, ordered_pair(root, order[i])[field]);
  simd_result(f, s, h);
  return 1;
}

/* Packed complex and binary32 lanes keep their own storage rules. */
static int seq_covers(Slot v) {
  return v.kind == ARRAY && v.owner && !pair_storage(v) && v.owner->descriptor != f32_lanes;
}

static U sequence(Context *ctx, Frame *f, const Site *s, U op) {
  if (!s->n) return SIMD_FALLBACK;
  Slot a = f->slots[s->ids[0]];
  size_t n;
  int ok = 0;
  if (op == SEQ_RANGE) {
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
  } else if (seq_covers(a)) {
    Slot keys = op == SEQ_KEYED ? f->slots[s->ids[1]] : a;
    if (op == SEQ_REVERSE) ok = seq_reverse(f, s, a, a.u.len);
    else if (seq_covers(keys) && keys.u.len == a.u.len) ok = seq_sort(f, s, a, keys);
  }
  if (ok > 0) return 0;
  return ok < 0 ? report(ctx, s, 7, "allocation failed") : SIMD_FALLBACK;
}
