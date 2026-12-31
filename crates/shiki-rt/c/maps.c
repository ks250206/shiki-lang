// Native implementation of the prelude's WgTree primitives. An empty
// WgEmpty needs no table. Keys use the same total order as tree_put,
// including signed zero and a single equivalence class for all NaNs.
static uint64_t mix_word(uint64_t x) {
  x = (x ^ (x >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
  x = (x ^ (x >> 27)) * UINT64_C(0x94d049bb133111eb);
  return x ^ (x >> 31);
}

// Bound recursion and work even for deep or heavily shared keys. A hash
// collision always falls back to full iterative value_compare. With
// `nested`, stop at a Map, Set or heap and report it there: its fields have
// no order before hash_structural_key prepares one. `zeros` gives -0.0 the
// hash of 0.0: they are equal by `==`, but different Map keys.
static uint64_t slot_hash(Slot v, size_t *budget, int *nested, int zeros) {
  if (!*budget) return 0;
  --*budget;
  if (v.kind == TEXT || v.kind == OCTETS) {
    const unsigned char *p = v.ptr;
    size_t n = v.u.len;
    uint64_t h = n;
    // Unaligned views need no padding. Include the length to distinguish
    // tails ending in zero bytes. Iteration uses the sorted key index.
    while (n >= sizeof(uint64_t)) {
      uint64_t word;
      memcpy(&word, p, sizeof word);
      h = (h ^ word) * UINT64_C(0x9e3779b185ebca87);
      h = (h << 27) | (h >> 37);
      p += sizeof word;
      n -= sizeof word;
    }
    if (n) {
      uint64_t tail = 0;
      memcpy(&tail, p, n);
      h ^= tail;
    }
    return mix_word(h);
  }
  if (is_real(v)) {
    double x;
    memcpy(&x, &v.word, sizeof x);
    if (isnan(x)) return UINT64_C(0x7ff8000000000000);
    if (zeros && x == 0) v.word = 0;
  }
  if (v.kind == NICHE_OPT)
    return v.inner ? mix_word(1 + slot_hash(project(v, 0), budget, nested, zeros)) : 0;
  uint64_t h = v.kind == TENSOR ? 0 : (uint64_t)v.word;
  if (is_niche(v.kind))
    h ^= mix_word(slot_hash(project(v, 0), budget, nested, zeros));
  // A Some captured outside AD can be INLINE while the same key on
  // the tape is boxed. Hash the same tag, arity and projected child,
  // including when the traversal budget ends before that child.
  if (v.kind == ARRAY || v.kind == BYTE_ARRAY || v.kind == RECORD ||
      v.kind == VARIANT || v.kind == INLINE || v.kind == TENSOR) {
    if (nested && tree_width(v)) {
      *nested = 1;
      *budget = 0;
      return 0;
    }
    // Fields of a plain record or variant need no logical view.
    int plain = v.kind == INLINE || ((v.kind == RECORD || v.kind == VARIANT) &&
                                     (nested || !tree_width(v)) && !is_deque(v));
    size_t n = v.kind == INLINE ? 1 : plain ? v.u.len : logical_len(v);
    h ^= mix_word(n);
    // The order of a nested collection was prepared when the key was
    // checked, independently of insertion order and physical storage.
    for (size_t i = 0; i < n && *budget; ++i) {
      Slot child = plain ? project(v, i) : logical_field(v, i);
      h = mix_word(h ^ slot_hash(child, budget, nested, zeros));
    }
  }
  return mix_word(h);
}
static uint64_t key_hash(Slot v, size_t *budget, int *nested) {
  return slot_hash(v, budget, nested, 0);
}

static int hash_structural_key(Counts *counts, Slot key, uint64_t *hash) {
  enum { HASH_BUDGET = 64 };
  size_t budget = HASH_BUDGET;
  int nested = 0;
  *hash = key_hash(key, &budget, &nested);
  // Prepare all nested collection indices iteratively before the key
  // can participate in sorting. Comparing stored keys cannot recurse
  // into another sort, even for very deeply nested Map keys. A key whose
  // whole value was hashed without meeting a collection has none to prepare.
  if (!budget && key.owner && key.kind != TEXT && key.kind != OCTETS) {
    int64_t ignored;
    if (!value_compare(counts, key, key, 1, &ignored)) return 0;
    if (nested) {
      budget = HASH_BUDGET;
      *hash = key_hash(key, &budget, NULL);
    }
  }
  if (!*hash) *hash = 1;
  return 1;
}

static int hash_key(Counts *counts, Slot key, uint64_t *hash) {
  if (key.kind == INTEGER) {
    uint64_t h = mix_word((uint64_t)key.word);
    *hash = h ? h : 1;
    return 1;
  }
  return hash_structural_key(counts, key, hash);
}

// Each branch consumes five low bits. A leaf holds all pairs with one
// full hash. Thus even adversarial keys need at most 13 branch frames.
static uint32_t hamt_bit(uint64_t hash, unsigned shift) {
  return UINT32_C(1) << ((hash >> shift) & 31);
}
static unsigned hamt_index(uint32_t bitmap, uint64_t hash, unsigned shift) {
  if (bitmap == UINT32_MAX) return (unsigned)(hash >> shift) & 31;
  uint32_t x = bitmap & (hamt_bit(hash, shift) - 1);
#if defined(__GNUC__) || defined(__clang__)
  return __builtin_popcount(x);
#else
  x -= (x >> 1) & UINT32_C(0x55555555);
  x = (x & UINT32_C(0x33333333)) + ((x >> 2) & UINT32_C(0x33333333));
  return (((x + (x >> 4)) & UINT32_C(0x0f0f0f0f)) * UINT32_C(0x01010101)) >> 24;
#endif
}
static Hamt *hamt_leaf(Table *t, uint64_t hash) {
  Hamt *node = (Hamt *)t->trie.owner;
  if (!node) return NULL;
  for (unsigned shift = 0; node->bitmap; shift += 5) {
    uint32_t bit = hamt_bit(hash, shift);
    if (!(node->bitmap & bit)) return NULL;
    unsigned index = hamt_index(node->bitmap, hash, shift);
    node = (Hamt *)node->slots[index].owner;
  }
  return node->hash == hash ? node : NULL;
}
// TEXT and OCTETS use their current byte ranges, including interior
// offsets. Keep structural, numeric and mixed representations on the
// canonical comparator (including INLINE/VARIANT and NaN parity).
static int equal_key(Counts *counts, Slot a, Slot b, int64_t *cmp) {
  if (a.kind == b.kind && (a.kind == TEXT || a.kind == OCTETS)) {
    *cmp = a.u.len != b.u.len || (a.u.len && memcmp(a.ptr, b.ptr, a.u.len));
    return 1;
  }
  return value_compare(counts, a, b, 1, cmp);
}

static int leaf_index(Counts *counts, Hamt *leaf, Slot key, size_t *at) {
  for (*at = 0; *at < leaf->h.len; *at += 2) {
    // Integer counters need only the same word comparison as value_compare.
    if (key.kind == INTEGER && leaf->slots[*at].word == key.word) break;
    int64_t cmp;
    if (!equal_key(counts, leaf->slots[*at], key, &cmp)) return 0;
    if (!cmp) break;
  }
  return 1;
}

// Keep allocation and conversion code out of the probe and update loops.
#if defined(__GNUC__) || defined(__clang__)
#define MAP_RARE __attribute__((noinline, cold))
#else
#define MAP_RARE
#endif

// One H2 byte and a cached full hash per bucket.
// Column encoding is independent of probing, ordering and HAMT promotion.
// Only live buckets have initialized hashes and payloads.
enum { FLAT_EMPTY = 128, FLAT_DELETED = 129, FLAT_SLOT = 256 };
typedef struct { Header *owner; const void *ptr; size_t len; } FlatText;
typedef struct { U kind; void *data; } FlatColumn;
typedef struct {
  size_t capacity;
  uint64_t top;
  // Counts followed by two levels of nonempty bitmaps, all in one block.
  uint64_t counts[];
} Depths;
typedef struct {
  size_t capacity, used; // used includes tombstones
  uint64_t *hashes;
  FlatColumn keys, values;
  Depths *depths;
  unsigned char *ctrl;
} Flat;

static Flat *flat_of(Table *t) { return (Flat *)t->trie.ptr; }

static U flat_kind(Slot v, int key) {
  if (key && v.kind == TEXT) return TEXT;
  // A tracked real's inner word is its tape index. Keep the whole Slot.
  if (v.kind == INTEGER || v.kind == BOOLEAN || v.kind == CHARACTER ||
      (is_real(v) && !v.inner)) return v.kind;
  return FLAT_SLOT;
}
static size_t flat_width(U kind) {
  if (kind == FLAT_SLOT) return sizeof(Slot);
  if (kind == TEXT) return sizeof(FlatText);
  return kind == BOOLEAN ? 1 : sizeof(int64_t);
}
static Slot flat_read(FlatColumn c, size_t i) {
  if (c.kind == FLAT_SLOT) return ((Slot *)c.data)[i];
  if (c.kind == TEXT) {
    FlatText s = ((FlatText *)c.data)[i];
    return (Slot){.kind = TEXT, .owner = s.owner, .ptr = s.ptr, .u.len = s.len};
  }
  return (Slot){.kind = c.kind, .word = c.kind == BOOLEAN ?
                ((uint8_t *)c.data)[i] : ((int64_t *)c.data)[i]};
}
// Transfers one owned entry, including when widening/rebuilding a column.
static void flat_write(FlatColumn c, size_t i, Slot v) {
  if (c.kind == FLAT_SLOT) ((Slot *)c.data)[i] = v;
  else if (c.kind == TEXT) ((FlatText *)c.data)[i] = (FlatText){v.owner, v.ptr, v.u.len};
  else if (c.kind == BOOLEAN) ((uint8_t *)c.data)[i] = (uint8_t)v.word;
  else ((int64_t *)c.data)[i] = v.word;
}
static Header *release_flat(Frame *f, Table *t, Header *next) {
  Flat *a = flat_of(t);
  if (!a) return next;
  int keys = a->keys.kind == FLAT_SLOT || a->keys.kind == TEXT;
  int values = a->values.kind == FLAT_SLOT;
  if (keys || values) {
    for (size_t i = 0; i < a->capacity; ++i) {
      if (a->ctrl[i] >= FLAT_EMPTY) continue;
      if (values) next = queue_child(f, next, flat_read(a->values, i).owner);
      if (keys) next = queue_child(f, next, flat_read(a->keys, i).owner);
    }
  }
  free(a->depths);
  free(a);
  return next;
}

static Flat *flat_alloc(Counts *counts, size_t cap, U keys, U values) {
  // Powers of two >= 8 align every column, even after a byte column.
  size_t width = 1 + sizeof(uint64_t) + flat_width(keys) + flat_width(values);
  if (cap > (SIZE_MAX - sizeof(Flat)) / width) return NULL;
  size_t bytes = sizeof(Flat) + cap * width;
  Flat *a = rt_malloc(counts, bytes);
  if (!a) return NULL;
  if (counts) counts->payload_bytes += bytes;
  *a = (Flat){.capacity = cap};
  a->ctrl = (unsigned char *)(a + 1);
  memset(a->ctrl, FLAT_EMPTY, cap);
  a->hashes = (uint64_t *)(a->ctrl + cap);
  a->keys = (FlatColumn){keys, a->hashes + cap};
  a->values = (FlatColumn){values, (char *)a->keys.data + cap * flat_width(keys)};
  return a;
}

static unsigned char h2(uint64_t hash) { return (unsigned char)(hash >> 57); }

// Never place an entry at displacement >= this limit, even while rebuilding.
// A lookup can then report a miss at the bound without mutating a snapshot.
// A writer that runs out of probes switches to the persistent trie.
enum { FLAT_PROBES = 1024 };

// Reusing the first tombstone before checking the rest of the cluster
// would insert duplicate keys.
static int flat_find(Counts *counts, Flat *a, uint64_t hash, const Slot *key, size_t *at) {
  size_t mask = a->capacity - 1, deleted = SIZE_MAX;
  for (size_t i = hash & mask, n = 0; n < FLAT_PROBES; i = (i + 1) & mask, ++n) {
    unsigned char c = a->ctrl[i];
    if (c == FLAT_EMPTY) {
      *at = deleted == SIZE_MAX ? i : deleted;
      return 0;
    }
    if (c == FLAT_DELETED && deleted == SIZE_MAX) deleted = i;
    if (c != h2(hash) || a->hashes[i] != hash) continue;
    if (a->keys.kind == INTEGER && key->kind == INTEGER) {
      if (((int64_t *)a->keys.data)[i] != key->word) continue;
    } else {
      int64_t cmp;
      if (!equal_key(counts, flat_read(a->keys, i), *key, &cmp)) return -1;
      if (cmp) continue;
    }
    *at = i;
    return 1;
  }
  *at = SIZE_MAX;
  return 0;
}
static size_t flat_empty(Flat *a, uint64_t hash) {
  size_t mask = a->capacity - 1, i = hash & mask;
  for (size_t n = 0; n < FLAT_PROBES; ++n, i = (i + 1) & mask)
    if (a->ctrl[i] >= FLAT_EMPTY) return i;
  return SIZE_MAX;
}
static void flat_insert(Flat *a, size_t i, uint64_t hash, Slot key) {
  a->used += a->ctrl[i] == FLAT_EMPTY;
  a->ctrl[i] = h2(hash);
  a->hashes[i] = hash;
  flat_write(a->keys, i, key);
}

// Only positive depths need counts. 64^3 covers the entire permitted
// range, so finding the next maximum always takes at most three bit scans.
typedef char check_flat_depth[SHIKI_VALUE_DEPTH <= 64 * 64 * 64 ? 1 : -1];
static uint64_t *depth_blocks(Depths *d) { return d->counts + d->capacity; }
static uint64_t *depth_groups(Depths *d) { return depth_blocks(d) + d->capacity / 64; }
static MAP_RARE Depths *grow_depths(Counts *counts, Depths *old, U depth) {
  size_t cap = 64;
  while (cap <= depth) cap *= 2;
  size_t words = cap + cap / 64 + (cap + 4095) / 4096;
  size_t bytes = sizeof(Depths) + words * sizeof(uint64_t);
  Depths *d = rt_calloc(counts, 1, bytes);
  if (!d) return NULL;
  if (counts) counts->payload_bytes += bytes;
  d->capacity = cap;
  if (old) {
    size_t n = old->capacity;
    d->top = old->top;
    rt_copy(counts, d->counts, old->counts, n * sizeof(uint64_t));
    rt_copy(counts, depth_blocks(d), depth_blocks(old), n / 64 * sizeof(uint64_t));
    rt_copy(counts, depth_groups(d), depth_groups(old), (n + 4095) / 4096 * sizeof(uint64_t));
  }
  return d;
}
static U high_bit(uint64_t bits) {
#if defined(__GNUC__) || defined(__clang__)
  return 63 - (U)__builtin_clzll(bits);
#else
  U n = 0;
  while (bits >>= 1) ++n;
  return n;
#endif
}
static uint64_t depth_bit(U i) { return UINT64_C(1) << (i % 64); }
static void flat_depth(Header *h, Depths *d, U prev, U next) {
  if (prev == next) return;
  if (next && !d->counts[next]++) {
    depth_blocks(d)[next / 64] |= depth_bit(next);
    depth_groups(d)[next / 4096] |= depth_bit(next / 64);
    d->top |= depth_bit(next / 4096);
  }
  if (next > h->depth) h->depth = next;
  if (!prev || --d->counts[prev]) return;
  if (!(depth_blocks(d)[prev / 64] &= ~depth_bit(prev)) &&
      !(depth_groups(d)[prev / 4096] &= ~depth_bit(prev / 64)))
    d->top &= ~depth_bit(prev / 4096);
  if (prev != h->depth) return;
  if (!d->top) { h->depth = 0; return; }
  U group = high_bit(d->top);
  U block = 64 * group + high_bit(depth_groups(d)[group]);
  h->depth = 64 * block + high_bit(depth_blocks(d)[block]);
}

// Rehash moves ownership. Preserve bucket numbers when only widening a
// column, so a cached order survives a value replacement.
static MAP_RARE Flat *flat_rebuild(Counts *counts, Flat *a, size_t cap, U keys, U values,
                          int rehash, int *overflow) {
  Flat *b = flat_alloc(counts, cap, keys, values);
  if (!b) return NULL;
  if (!a) return b;
  b->depths = a->depths;
  for (size_t i = 0; i < a->capacity; ++i) {
    if (a->ctrl[i] >= FLAT_EMPTY) {
      if (!rehash && a->ctrl[i] == FLAT_DELETED) {
        b->ctrl[i] = FLAT_DELETED;
        ++b->used;
      }
      continue;
    }
    uint64_t hash = a->hashes[i];
    size_t j = rehash ? flat_empty(b, hash) : i;
    if (j == SIZE_MAX) {
      *overflow = 1;
      free(b); // Entries and depths still belong to a.
      return NULL;
    }
    flat_insert(b, j, hash, flat_read(a->keys, i));
    flat_write(b->values, j, flat_read(a->values, i));
    if (counts) counts->copy_bytes += flat_width(keys) + flat_width(values);
  }
  return b;
}

// A tournament over groups of eight buckets. Only maps queried for an
// endpoint pay for this index. Rebuild one path after a unique edit, or
// discard the whole index if rehashing changed bucket numbers. The two
// root ranks also back the borrowed one-element ranges of extreme_*.
enum { END_GROUP = 8 };
typedef struct { size_t lo, hi; } Ends;
struct EndIndex {
  Rank ranks[2];
  Ends nodes[];
};

static int earlier(Counts *counts, Slot a, Slot b, int *less) {
  if (a.kind == INTEGER && b.kind == INTEGER) {
    *less = a.word < b.word;
    return 1;
  }
  int64_t cmp;
  if (!value_compare(counts, a, b, 1, &cmp)) return 0;
  *less = cmp < 0;
  return 1;
}

static int combine_ends(Counts *counts, Flat *a, Ends *dst, Ends src) {
  if (src.lo == SIZE_MAX) return 1;
  if (dst->lo == SIZE_MAX) { *dst = src; return 1; }
  int less;
  if (!earlier(counts, flat_read(a->keys, src.lo), flat_read(a->keys, dst->lo), &less)) return 0;
  if (less) dst->lo = src.lo;
  if (!earlier(counts, flat_read(a->keys, dst->hi), flat_read(a->keys, src.hi), &less)) return 0;
  if (less) dst->hi = src.hi;
  return 1;
}

static int build_ends(Counts *counts, Flat *a, EndIndex *index, size_t node) {
  size_t groups = a->capacity / END_GROUP;
  Ends pair = {SIZE_MAX, SIZE_MAX};
  if (node >= groups) {
    size_t start = (node - groups) * END_GROUP;
    for (size_t i = start; i < start + END_GROUP; ++i)
      if (a->ctrl[i] < FLAT_EMPTY && !combine_ends(counts, a, &pair, (Ends){i, i})) return 0;
  } else {
    pair = index->nodes[node * 2];
    if (!combine_ends(counts, a, &pair, index->nodes[node * 2 + 1])) return 0;
  }
  index->nodes[node] = pair;
  if (node == 1) {
    index->ranks[0] = (Rank){.offset = pair.lo};
    index->ranks[1] = (Rank){.offset = pair.hi};
  }
  return 1;
}

static void discard_ends(Table *t) {
  free(t->trie.u.ends);
  t->trie.u.ends = NULL;
}

static void refresh_ends(Counts *counts, Table *t, size_t i) {
  if (!t->trie.u.ends) return;
  Flat *a = flat_of(t);
  for (size_t node = (a->capacity + i) / END_GROUP; node; node /= 2) {
    // Comparisons of deep keys can fail to allocate scratch. The edit
    // has already committed, so just forget this optional cache.
    if (!build_ends(counts, a, t->trie.u.ends, node)) { discard_ends(t); break; }
  }
}

static void invalidate_order(Table *t) {
  drop_order(t->order);
  t->order = NULL;
}

// A probe lives in a non-owning scratch Slot in the caller's frame. The
// emitter proves the same SSA map and key reach the write. No bucket pointer
// survives a call. Sharing and publication are checked again at the write.
static int flat_edit(Frame *f, Table *t, uint64_t hash, Slot key, Slot value,
                     int remove, const Slot *probe) {
  Flat *a = flat_of(t);
  size_t i = probe ? probe->u.len : 0;
  int found = probe ? (int)probe->inner : a ? flat_find(f->counts, a, hash, &key, &i) : 0;
  if (found < 0) return 0;
  if (remove && !found) return 1;
  if (i == SIZE_MAX) return -1;
  // The common scalar overwrite changes no ownership, order or depth.
  if (found && !remove && a->values.kind != FLAT_SLOT &&
      a->values.kind == flat_kind(value, 0)) {
    flat_write(a->values, i, value);
    return 1;
  }
  Slot old = found ? flat_read(a->values, i) : (Slot){0};
  if (remove) {
    Slot stored = flat_read(a->keys, i);
    a->ctrl[i] = FLAT_DELETED;
    --t->count;
    refresh_ends(f->counts, t, i);
    invalidate_order(t);
    if (a->values.kind == FLAT_SLOT) flat_depth(&t->h, a->depths, depth(old), 0);
    release(f, &stored);
    release(f, &old);
    return 1;
  }
  U keys = flat_kind(key, 1), values = flat_kind(value, 0);
  if (a) {
    if (found) keys = a->keys.kind;
    if (keys != a->keys.kind) keys = FLAT_SLOT;
    if (values != a->values.kind) values = FLAT_SLOT;
  }
  U next = values == FLAT_SLOT ? depth(value) : 0;
  Depths *d = a ? a->depths : NULL;
  Depths *grown = NULL;
  if (next && (!d || next >= d->capacity)) {
    grown = grow_depths(f->counts, d, next);
    if (!grown) return 0;
  }

  // At 7/8 occupancy, purge tombstones if <= 3/4 live, otherwise
  // double. Both choices buy at least capacity/8 more empty buckets.
  size_t cap = a ? a->capacity : 8;
  int rehash = !a || (!found && a->ctrl[i] == FLAT_EMPTY && a->used >= cap - cap / 8);
  if (rehash && t->count > cap - cap / 4) {
    if (cap > SIZE_MAX / 2) { free(grown); return 0; }
    cap *= 2;
  }
  if (rehash || keys != a->keys.kind || values != a->values.kind) {
    int overflow = 0;
    Flat *b = flat_rebuild(f->counts, a, cap, keys, values, rehash, &overflow);
    if (!b) { free(grown); return -overflow; }
    if (rehash && (i = flat_empty(b, hash)) == SIZE_MAX) {
      free(b);
      free(grown);
      return -1;
    }
    if (rehash) discard_ends(t);
    free(a);
    t->trie.ptr = a = b;
  }
  if (grown) { free(d); a->depths = grown; }
  if (!found) {
    invalidate_order(t);
    flat_insert(a, i, hash, retain(f, key));
    ++t->count;
    refresh_ends(f->counts, t, i);
  }
  if (values == FLAT_SLOT) flat_depth(&t->h, a->depths, depth(old), next);
  flat_write(a->values, i, retain(f, value));
  if (old.owner) release(f, &old);
  return 1;
}

// Flat ranks are bucket indices. HAMT ranks use a hash and collision
// offset, so replacements in path-copied versions can share the order.
static Slot ordered_field(Slot root, Rank rank, size_t field) {
  Table *t = (Table *)root.owner;
  Flat *a = flat_of(t);
  if (a) return flat_read(field ? a->values : a->keys, rank.offset);
  return hamt_leaf(t, rank.key.hash)->slots[rank.offset + field];
}
static Slot rank_key(Table *t, Rank rank) {
  Flat *a = flat_of(t);
  if (a) return flat_read(a->keys, rank.offset);
  return rank.key.leaf->slots[rank.offset];
}
static Rank *collect_ranks(Hamt *node, Rank *next) {
  if (node->bitmap) {
    for (size_t i = 0; i < node->h.len; ++i)
      next = collect_ranks((Hamt *)node->slots[i].owner, next);
  } else {
    for (size_t i = 0; i < node->h.len; i += 2)
      *next++ = (Rank){.key.leaf = node, .offset = i};
  }
  return next;
}

static void table_ranks(Table *t, Rank *next) {
  Flat *a = flat_of(t);
  if (!a) {
    collect_ranks((Hamt *)t->trie.owner, next);
    return;
  }
  for (size_t i = 0; i < a->capacity; ++i)
    if (a->ctrl[i] < FLAT_EMPTY) *next++ = (Rank){.offset = i};
}

static void publish_order(Table *t, Order *order, size_t n) {
  Rank *ranks = order->ranks;
  if (!flat_of(t))
    for (size_t i = 0; i < n; ++i) ranks[i].key.hash = ranks[i].key.leaf->hash;
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  if (_InterlockedCompareExchangePointer((void *volatile *)&t->order, order, NULL))
    free(order);
#elif defined(SHIKI_PARALLEL)
  Order *expected = NULL;
  if (!__atomic_compare_exchange_n(&t->order, &expected, order, 0,
                                    __ATOMIC_RELEASE, __ATOMIC_RELAXED))
    free(order);
#else
  t->order = order;
#endif
}

// Cache a one-based child number per endpoint in each HAMT branch.
// Path copies start uncached, so reads revisit only changed branches and
// their siblings' winning paths. Concurrent readers compute the same bits.
// Full-hash collisions still compare the actual keys within a leaf.
static int hamt_end(Counts *counts, Hamt *node, int high, Rank *result) {
  unsigned shift = high ? 8 : 0;
  if (node->bitmap) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    U cached = (U)_InterlockedCompareExchange((volatile long *)&node->ends, 0, 0);
#elif defined(SHIKI_PARALLEL)
    U cached = __atomic_load_n(&node->ends, __ATOMIC_RELAXED);
#else
    U cached = node->ends;
#endif
    U child = (cached >> shift) & 255;
    if (child) return hamt_end(counts, (Hamt *)node->slots[child - 1].owner, high, result);
  }
  U winner = 0;
  for (size_t i = 0; i < node->h.len; i += node->bitmap ? 1 : 2) {
    Rank next = {.key.leaf = node, .offset = i};
    if (node->bitmap && !hamt_end(counts, (Hamt *)node->slots[i].owner, high, &next)) return 0;
    if (i) {
      int less;
      if (!earlier(counts, next.key.leaf->slots[next.offset],
                   result->key.leaf->slots[result->offset], &less)) return 0;
      if (less == high) continue;
    }
    *result = next;
    winner = (U)i + 1;
  }
  if (node->bitmap) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    _InterlockedOr((volatile long *)&node->ends, (long)(winner << shift));
#elif defined(SHIKI_PARALLEL)
    __atomic_fetch_or(&node->ends, winner << shift, __ATOMIC_RELAXED);
#else
    node->ends |= winner << shift;
#endif
  }
  return 1;
}

static EndIndex *table_ends(Counts *counts, Table *t) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  EndIndex *index = _InterlockedCompareExchangePointer((void *volatile *)&t->trie.u.ends, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  EndIndex *index = __atomic_load_n(&t->trie.u.ends, __ATOMIC_ACQUIRE);
#else
  EndIndex *index = t->trie.u.ends;
#endif
  if (index) return index;
  Flat *a = flat_of(t);
  size_t n = a ? 2 * (a->capacity / END_GROUP) : 0;
  if (n > (SIZE_MAX - sizeof(EndIndex)) / sizeof(Ends)) return NULL;
  index = rt_malloc(counts, sizeof(EndIndex) + n * sizeof(Ends));
  if (!index) return NULL;
  if (a) {
    while (--n)
      if (!build_ends(counts, a, index, n)) { free(index); return NULL; }
  } else {
    for (int j = 0; j < 2; ++j) {
      Rank *rank = &index->ranks[j];
      if (!hamt_end(counts, (Hamt *)t->trie.owner, j, rank)) { free(index); return NULL; }
      rank->key.hash = rank->key.leaf->hash;
    }
  }
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  EndIndex *prev = _InterlockedCompareExchangePointer((void *volatile *)&t->trie.u.ends, index, NULL);
  if (prev) { free(index); return prev; }
#elif defined(SHIKI_PARALLEL)
  EndIndex *prev = NULL;
  if (!__atomic_compare_exchange_n(&t->trie.u.ends, &prev, index, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
    free(index);
    return prev;
  }
#else
  t->trie.u.ends = index;
#endif
  return index;
}

// Only extreme_key and extreme_item consume this projection: they read
// the key/value and ignore both subtrees. Retain the range owner until
// the caller has finished projecting, including on an unwind.
static int extreme_entry(Frame *f, Slot root, int first, Slot *out) {
  if (root.word && hashed(root)) {
    Table *t = (Table *)root.owner;
    if (root.ptr || sorted_buckets(t)) {
      root.ptr = tree_order(root) + (first ? 0 : root.u.len - 1);
    } else {
      EndIndex *index = table_ends(f->counts, t);
      if (!index) return 0;
      root.ptr = &index->ranks[!first];
    }
    root.u.len = 1;
  } else {
    while (root.word) {
      Slot child = project(root, first ? 4 : 5);
      if (!child.word) break;
      root = child;
    }
  }
  *out = retain(f, root);
  return 1;
}

// Stable bottom-up merge sort with explicit allocation failure propagation.
// Concurrent readers publish only a fully constructed permutation.
static int prepare_order(Counts *counts, Slot root) {
  if (!hashed(root) || !root.word || root.ptr) return 1;
  Table *t = (Table *)root.owner;
  if (sorted_buckets(t)) return 1;
  size_t n = t->count;
  if (n > (SIZE_MAX - sizeof(Order)) / sizeof(Rank)) return 0;
  Order *order = rt_malloc(counts, sizeof(Order) + n * sizeof(Rank));
  if (!order) return 0;
  order->strong = 1;
  Rank *ranks = order->ranks, *tmp = rt_malloc(counts, n * sizeof(Rank));
  if (!tmp) { free(order); return 0; }
  table_ranks(t, ranks);
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = start + step < n ? start + step : n;
      size_t end = mid + step < n ? mid + step : n;
      size_t l = start, r = mid;
      for (size_t j = start; j < end; ++j) {
        int64_t cmp = 0;
        if (l < mid && r < end &&
            !value_compare(counts, rank_key(t, ranks[l]), rank_key(t, ranks[r]), 1, &cmp)) {
          free(tmp);
          free(order);
          return 0;
        }
        tmp[j] = r == end || (l < mid && cmp <= 0) ? ranks[l++] : ranks[r++];
      }
    }
    rt_copy(counts, ranks, tmp, n * sizeof(Rank));
  }
  free(tmp);
  publish_order(t, order, n);
  return 1;
}

static Table *new_table(Frame *f) {
  Table *t = rt_calloc(f->counts, 1, sizeof(Table));
  if (!t) return NULL;
  static Desc tree = {.storage = hash_tree, .name = "@hash_tree"};
  t->h.desc = &tree;
  t->h.layout = PAYLOAD_TABLE;
  t->h.strong = 1;
  t->h.fields = &t->trie;
  t->h.len = 1;
  t->h.tag = 1;
  if (f->counts) {
    ++f->counts->alloc_count;
    ++f->counts->inline_count;
    f->counts->payload_bytes += sizeof(Table) - sizeof(Header);
  }
  return t;
}
static Slot table_root(Table *t) {
  return (Slot){.kind = VARIANT, .word = t->count != 0,
                .owner = &t->h, .u.len = t->count};
}

static Hamt *new_node(Frame *f, size_t capacity) {
  if (capacity > (SIZE_MAX - sizeof(Hamt)) / sizeof(Slot)) return NULL;
  Hamt *node = rt_malloc(f->counts, sizeof(Hamt) + capacity * sizeof(Slot));
  if (!node) return NULL;
  static Desc trie = {.storage = hash_node, .name = "@hash_node"};
  node->capacity = capacity;
  node->h = (Header){.strong = 1, .fields = node->slots,
                     .desc = &trie, .layout = PAYLOAD_INLINE};
  node->bitmap = 0;
  node->ends = 0;
  node->hash = 0;
  if (f->counts) {
    ++f->counts->alloc_count;
    ++f->counts->inline_count;
    f->counts->payload_bytes += capacity * sizeof(Slot);
  }
  return node;
}

// The caller already owns the parent exclusively. Copying a branch pins
// its children before descending, so no shared descendant can look unique.
static Hamt *writable_node(Frame *f, Slot *link, size_t extra) {
  Hamt *old = (Hamt *)link->owner;
  size_t n = old->h.len, cap = old->capacity;
  int reuse = unique(&old->h);
  if (reuse && n + extra <= cap) return old;
  if (n + extra > cap) cap *= 2;
  Hamt *node = new_node(f, cap);
  if (!node) return NULL;
  node->bitmap = old->bitmap;
  node->hash = old->hash;
  node->h.len = n;
  node->h.depth = old->h.depth;
  if (reuse) {
    rt_copy(f->counts, node->slots, old->slots, n * sizeof(Slot));
    old->h.len = 0;
  } else {
    cow(f->counts, n * sizeof(Slot));
    record_copy(f->counts, n * sizeof(Slot));
    for (size_t i = 0; i < n; ++i) node->slots[i] = retain(f, old->slots[i]);
  }
  release(f, link);
  link->owner = &node->h;
  return node;
}

static Hamt *new_leaf(Frame *f, uint64_t hash, Slot key, Slot value) {
  Hamt *leaf = new_node(f, 2);
  if (!leaf) return NULL;
  leaf->hash = hash;
  leaf->slots[0] = retain(f, key);
  leaf->slots[1] = retain(f, value);
  leaf->h.len = 2;
  leaf->h.depth = depth(value);
  return leaf;
}

// Split two different hashes at their first differing chunk. Ownership
// of both leaves moves only after all required branches are allocated.
static int split_leaf(Frame *f, Slot *link, Hamt *leaf, unsigned shift) {
  Hamt *old = (Hamt *)link->owner;
  uint32_t a = hamt_bit(old->hash, shift), b = hamt_bit(leaf->hash, shift);
  Hamt *node = new_node(f, 2);
  if (!node) return 0;
  node->bitmap = a | b;
  node->h.depth = old->h.depth > leaf->h.depth ? old->h.depth : leaf->h.depth;
  if (a == b) {
    if (!split_leaf(f, link, leaf, shift + 5)) {
      Slot tmp = {.owner = &node->h};
      release(f, &tmp);
      return 0;
    }
    node->h.len = 1;
  } else {
    node->slots[b > a] = (Slot){.owner = &leaf->h};
    node->h.len = 2;
  }
  node->slots[a > b] = *link;
  link->owner = &node->h;
  return 1;
}

// Only values contribute to logical WgTree depth. A decrease of the
// maximum scans just the current branch or full-hash collision group.
static void update_depth(Hamt *node, U prev, U next) {
  if (next >= node->h.depth) node->h.depth = next;
  else if (prev == node->h.depth) {
    U max = 0;
    for (size_t i = !node->bitmap; i < node->h.len; i += node->bitmap ? 1 : 2) {
      U d = depth(node->slots[i]);
      if (d > max) max = d;
    }
    node->h.depth = max;
  }
}

typedef struct {
  uint64_t hash;
  Slot key, value;
  int remove, delta;
} HamtEdit;

static int hamt_edit(Frame *f, Slot *link, unsigned shift, HamtEdit *edit) {
  uint64_t hash = edit->hash;
  int remove = edit->remove;
  Hamt *node = (Hamt *)link->owner;
  if (!node || (!node->bitmap && node->hash != hash)) {
    if (remove) return 1;
    Hamt *leaf = new_leaf(f, hash, edit->key, edit->value);
    if (!leaf) return 0;
    if (!node) link->owner = &leaf->h;
    else if (!split_leaf(f, link, leaf, shift)) {
      Slot tmp = {.owner = &leaf->h};
      release(f, &tmp);
      return 0;
    }
    edit->delta = 1;
    return 1;
  }
  if (!node->bitmap) {
    size_t at;
    if (!leaf_index(f->counts, node, edit->key, &at)) return 0;
    int found = at < node->h.len;
    if (remove && !found) return 1;
    if (remove && node->h.len == 2) {
      release(f, link);
      edit->delta = -1;
      return 1;
    }
    node = writable_node(f, link, found ? 0 : 2);
    if (!node) return 0;
    Slot *pair = node->slots + at;
    U prev = found ? depth(pair[1]) : 0;
    if (remove) {
      release(f, pair);
      release(f, pair + 1);
      node->h.len -= 2;
      rt_move(f->counts, pair, pair + 2, (node->h.len - at) * sizeof(Slot));
      edit->delta = -1;
    } else {
      Slot next = retain(f, edit->value);
      if (found) release(f, pair + 1);
      else {
        pair[0] = retain(f, edit->key);
        node->h.len += 2;
        edit->delta = 1;
      }
      pair[1] = next;
    }
    update_depth(node, prev, remove ? 0 : depth(edit->value));
    return 1;
  }

  uint32_t bit = hamt_bit(hash, shift);
  size_t at = hamt_index(node->bitmap, hash, shift);
  int found = (node->bitmap & bit) != 0;
  if (remove && !found) return 1;
  node = writable_node(f, link, !found);
  if (!node) return 0;
  node->ends = 0;
  Slot *child = &node->slots[at];
  if (!found) {
    Hamt *leaf = new_leaf(f, hash, edit->key, edit->value);
    if (!leaf) return 0;
    rt_move(f->counts, child + 1, child, (node->h.len - at) * sizeof(Slot));
    *child = (Slot){.owner = &leaf->h};
    node->bitmap |= bit;
    ++node->h.len;
    edit->delta = 1;
    update_depth(node, 0, leaf->h.depth);
    return 1;
  }
  U prev = child->owner->depth;
  if (!hamt_edit(f, child, shift + 5, edit)) return 0;
  U next = child->owner ? child->owner->depth : 0;
  if (!child->owner) {
    node->bitmap ^= bit;
    --node->h.len;
    rt_move(f->counts, child, child + 1, (node->h.len - at) * sizeof(Slot));
  }
  // A leaf can skip arbitrary chunks. An internal child still needs its
  // parent's chunk, even if there is only one remaining child.
  if (remove && node->h.len == 1 && !((Hamt *)node->slots[0].owner)->bitmap) {
    Slot only = take(node->slots);
    release(f, link);
    *link = only;
  } else if (prev != next) update_depth(node, prev, next);
  return 1;
}

static int table_edit(Frame *f, Table *t, uint64_t hash, Slot key, Slot value,
                      int remove) {
  HamtEdit edit = {hash, key, value, remove, 0};
  // Only the owner participates in path copying. Never move the
  // table-local endpoint cache into a child or another snapshot.
  Slot link = {.owner = t->trie.owner};
  int ok = hamt_edit(f, &link, 0, &edit);
  t->trie.owner = link.owner;
  if (!ok) return 0;
  if (edit.delta) {
    t->count += edit.delta;
    discard_ends(t);
    invalidate_order(t);
  }
  t->h.depth = depth(t->trie);
  return 1;
}

// tree_map_values builds ordinary WgNodes. Index these and sorted range
// views on their first edit. Full trie roots only copy the edited path.
static MAP_RARE int index_tree(Frame *f, Table *t, Slot root) {
  for (size_t j = 0; j < tree_size(root); ++j) {
    Slot node = root;
    for (size_t rank = j;;) {
      Slot left = project(node, 4);
      size_t n = tree_size(left);
      if (n == rank) break;
      node = rank < n ? left : project(node, 5);
      if (rank > n) rank -= n + 1;
    }
    uint64_t hash;
    Slot key = project(node, 2);
    if (!hash_key(f->counts, key, &hash) ||
        !table_edit(f, t, hash, key, project(node, 3), 0)) return 0;
  }
  return 1;
}

// Cache the immutable base on the flat snapshot as well. Branching from
// the same snapshot repeatedly must cost one conversion, not one per fork.
// A pinned reader keeps both allocations alive, even if another thread
// wins publication. No write ever converts a trie back to flat storage.
static Header *flat_base(Table *t) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  return _InterlockedCompareExchangePointer((void *volatile *)&t->trie.owner, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  return __atomic_load_n(&t->trie.owner, __ATOMIC_ACQUIRE);
#else
  return t->trie.owner;
#endif
}
static void publish_base(Frame *f, Table *t, Slot base) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  if (_InterlockedCompareExchangePointer((void *volatile *)&t->trie.owner, base.owner, NULL))
    release(f, &base);
#elif defined(SHIKI_PARALLEL)
  Header *expected = NULL;
  if (!__atomic_compare_exchange_n(&t->trie.owner, &expected, base.owner, 0,
                                    __ATOMIC_RELEASE, __ATOMIC_RELAXED))
    release(f, &base);
#else
  (void)f;
  t->trie.owner = base.owner;
#endif
}

// Partition live bucket indices by the same five-bit chunks as hamt_edit.
// Allocate each branch once at its exact size. Full-hash collisions are
// already distinct keys, so building a leaf needs no pairwise comparisons.
static Hamt *build_trie(Frame *f, Flat *a, size_t *ids, size_t *tmp, size_t n,
                        unsigned shift) {
  uint64_t first = a->hashes[ids[0]];
  size_t same = 1;
  while (same < n && a->hashes[ids[same]] == first) ++same;
  if (same == n) {
    Hamt *leaf = new_node(f, 2 * n);
    if (!leaf) return NULL;
    leaf->hash = first;
    for (size_t j = 0; j < n; ++j) {
      Slot key = flat_read(a->keys, ids[j]), value = flat_read(a->values, ids[j]);
      leaf->slots[leaf->h.len++] = retain(f, key);
      leaf->slots[leaf->h.len++] = retain(f, value);
      U d = depth(value);
      if (d > leaf->h.depth) leaf->h.depth = d;
    }
    return leaf;
  }

  size_t end[32] = {0}, total = 0, children = 0;
  uint32_t bitmap = 0;
  for (size_t j = 0; j < n; ++j) ++end[(a->hashes[ids[j]] >> shift) & 31];
  for (unsigned k = 0; k < 32; ++k) {
    size_t count = end[k];
    if (count) { bitmap |= UINT32_C(1) << k; ++children; }
    end[k] = total;
    total += count;
  }
  for (size_t j = 0; j < n; ++j) {
    unsigned k = (unsigned)(a->hashes[ids[j]] >> shift) & 31;
    tmp[end[k]++] = ids[j];
  }
  Hamt *node = new_node(f, children);
  if (!node) return NULL;
  node->bitmap = bitmap;
  size_t start = 0;
  for (unsigned k = 0; k < 32; ++k) {
    if (end[k] == start) continue;
    Hamt *child = build_trie(f, a, tmp + start, ids + start, end[k] - start, shift + 5);
    if (!child) {
      Slot partial = {.owner = &node->h};
      release(f, &partial);
      return NULL;
    }
    node->slots[node->h.len++] = (Slot){.owner = &child->h};
    if (child->h.depth > node->h.depth) node->h.depth = child->h.depth;
    start = end[k];
  }
  return node;
}
static MAP_RARE int promote_flat(Frame *f, Flat *a, size_t n, Slot *base) {
  if (!n) return 1;
  if (n > SIZE_MAX / 2 / sizeof(size_t)) return 0;
  size_t *ids = rt_malloc(f->counts, 2 * n * sizeof(size_t));
  if (!ids) return 0;
  size_t j = 0;
  for (size_t i = 0; i < a->capacity; ++i)
    if (a->ctrl[i] < FLAT_EMPTY) ids[j++] = i;
  Hamt *node = build_trie(f, a, ids, ids + n, n, 0);
  free(ids);
  if (!node) return 0;
  base->owner = &node->h;
  return 1;
}

#undef MAP_RARE

static int edit_hashed(Frame *f, Slot root, int consume, uint64_t hash, Slot key,
                       Slot value, int remove, const Slot *probe, Slot *out) {
  if (remove && !tree_size(root)) { *out = retain(f, root); return 1; }
  if (!remove && depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  Table *old = hashed(root) && !root.ptr ? (Table *)root.owner : NULL;
  Flat *a = old ? flat_of(old) : NULL;
  int reuse = old && consume && sole(&root);
  Header *base = a ? flat_base(old) : NULL;
  if (base) reuse = 0;
  if (remove && a && !reuse) {
    size_t at;
    int found = flat_find(f->counts, a, hash, &key, &at);
    if (found < 0) return 0;
    if (!found) { *out = retain(f, root); return 1; }
  }
  if (a && reuse) {
    int ok = flat_edit(f, old, hash, key, value, remove, probe);
    if (!ok) return 0;
    if (ok > 0) { *out = retain(f, table_root(old)); return 1; }
    reuse = 0; // Displacement limit. Promote the unchanged table below.
  }
  Table *t = reuse ? old : new_table(f);
  if (!t) return 0;
  Slot built = {0};
  if (!hashed(root) && !root.word) {
    if (flat_edit(f, t, hash, key, value, remove, NULL) != 1) goto fail;
  } else {
    if (!reuse && old) {
      t->count = old->count;
      if (a) {
        if (!base) {
          if (!promote_flat(f, a, old->count, &built)) goto fail;
          base = built.owner;
        }
        t->trie = retain(f, (Slot){.owner = base});
      } else {
        t->trie = retain(f, (Slot){.owner = old->trie.owner});
        t->order = sorted_buckets(old);
        if (t->order) inc_ref(t->order);
      }
    }
    if ((!old && !index_tree(f, t, root)) ||
        !table_edit(f, t, hash, key, value, remove)) goto fail;
    if (built.owner) publish_base(f, old, built);
  }
  // The caller releases the consumed register after committing the edit.
  *out = reuse ? retain(f, table_root(t)) : table_root(t);
  return 1;
fail:
  release(f, &built);
  if (!reuse) {
    Slot tmp = table_root(t);
    release(f, &tmp);
  }
  return 0;
}

// Whether a write of `hash` would change every node on its path in place.
static int sole_path(Table *t, uint64_t hash) {
  Hamt *node = (Hamt *)t->trie.owner;
  for (unsigned shift = 0; node; shift += 5) {
    if (!unique(&node->h)) return 0;
    if (!node->bitmap) return 1;
    if (!(node->bitmap & hamt_bit(hash, shift))) return 0;
    node = (Hamt *)node->slots[hamt_index(node->bitmap, hash, shift)].owner;
  }
  return 0;
}

// Return a borrowed value and, only for a proven last use, its movable
// Slot. The caller must finish reading before the next edit. A TEXT probe
// needs only ptr and len, so a parser can pass a byte slice without an owner
// and reuse its hash for a subsequent edit.
static int find_hashed(Counts *counts, const Slot *root, uint64_t hash, const Slot *key,
                       int taken, Slot *value, Slot **entry, size_t *bucket) {
  if (hashed(*root) && !root->ptr) {
    Table *t = (Table *)root->owner;
    Flat *a = flat_of(t);
    size_t at;
    if (a) {
      int found = flat_find(counts, a, hash, key, &at);
      if (found >= 0 && bucket) *bucket = at;
      if (found != 1) return found;
      *value = flat_read(a->values, at);
      if (taken && value->owner && unique(&t->h) && !flat_base(t))
        *entry = &((Slot *)a->values.data)[at];
    } else {
      Hamt *leaf = hamt_leaf(t, hash);
      if (!leaf) return 0;
      if (!leaf_index(counts, leaf, *key, &at)) return -1;
      if (at == leaf->h.len) return 0;
      *value = leaf->slots[at + 1];
      if (taken && value->owner && unique(&t->h) && sole_path(t, hash))
        *entry = &leaf->slots[at + 1];
    }
    return 1;
  }
  Slot node = *root;
  while (node.word) {
    int64_t cmp;
    if (!value_compare(counts, *key, project(node, 2), 1, &cmp)) return -1;
    if (!cmp) { *value = project(node, 3); return 1; }
    node = project(node, cmp < 0 ? 4 : 5);
  }
  return 0;
}

static int detach_row(Frame *f, Slot *out, Slot row, int vacant); // collections.c

// A hit keeps the original stored key. On a miss, detach before editing
// either table representation so allocation failure leaves the source intact.
// Retaining a ROWS view directly would pin the entire array on every update.
static int upsert_view(Frame *f, Slot root, int consume, uint64_t hash,
                       Slot view, Slot value, const Slot *probe, Slot *out) {
  if (depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  Slot ignored, *entry = NULL;
  Slot local = {0};
  if (!probe) {
    int found = find_hashed(f->counts, &root, hash, &view, 0, &ignored, &entry, &local.u.len);
    if (found < 0) return 0;
    local.inner = (U)found;
    probe = &local;
  }
  if (probe->inner) return edit_hashed(f, root, consume, hash, view, value, 0, probe, out);
  Slot owned;
  if (view.kind == RECORD || view.kind == VARIANT) {
    if (!detach_row(f, &owned, view, 0)) return 0;
  } else if (view.owner) {
    if (!text_part(f, view, 0, view.u.len, &owned)) return 0;
  } else if (!copy_text_part(f, view, &owned)) return 0;
  int ok = edit_hashed(f, root, consume, hash, owned, value, 0, probe, out);
  release(f, &owned);
  return ok;
}

static int edit_probed(Frame *f, Slot root, int consume, Slot key, Slot value,
                       int remove, const Slot *probe, Slot *out) {
  uint64_t hash;
  if (probe) hash = (uint64_t)probe->word;
  else if (!hash_key(f->counts, key, &hash)) return 0;
  if (!remove && ((key.kind == TEXT && (key.owner || key.borrowed)) ||
                  ((key.kind == RECORD || key.kind == VARIANT) && key.owner && storage(key.owner) == ROWS)))
    return upsert_view(f, root, consume, hash, key, value, probe, out);
  return edit_hashed(f, root, consume, hash, key, value, remove, probe, out);
}

static int edit_tree(Frame *f, Slot root, int consume, Slot key, Slot value,
                     int remove, Slot *out) {
  return edit_probed(f, root, consume, key, value, remove, NULL, out);
}

// `repr` + 64 reads through the record of a Map instead of its tree. With
// `taken`, the plan writes this key back next: move the value out of the leaf
// if the source is the only way to reach it (#659).
static int get_probed(Frame *f, Slot *source, int taken, Slot key, int repr, Slot *probe, Slot *out) {
  Slot value = {0}, root = *source, *entry = NULL;
  taken = taken && sole(source);
  if (repr >= 64) {
    repr -= 64;
    taken = taken && fixed_slots(source);
    root = source->owner->fields[0];
  }
  uint64_t hash = 0;
  if ((probe || (hashed(root) && !root.ptr)) && !hash_key(f->counts, key, &hash)) return 0;
  int found = find_hashed(f->counts, &root, hash, &key, taken, &value, &entry,
                          probe ? &probe->u.len : NULL);
  if (probe) {
    probe->word = (int64_t)hash;
    probe->inner = found == 1;
  }
  if (found < 0) return 0;
  if (depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  if (repr == 36) {
    // The caller supplies the default only on a miss.
    *out = found ? retain(f, value) : (Slot){0};
    return found ? 1 : 2;
  }
  if (repr == 35) {
    *out = (Slot){.kind = BOOLEAN, .word = found};
    return 1;
  }
  const char *name = found ? "Some" : "None";
  if (repr == 33 || repr == 34) {
    *out = repr == 34 ? borrow_slot(value) : entry ? vacate(entry) : retain(f, value);
    out->inner = value.kind;
    out->kind = NICHE_OPT;
  } else if (repr == 32) {
    *out = (Slot){.kind = found ? INLINE : TAG, .word = found,
                  .ptr = name, .inner = value.kind, .u.payload = value.word};
  } else {
    Header *h = allocate_fixed(f, found);
    if (!h) return 0;
    h->tag = found;
    h->len = found;
    h->depth = depth(value) + 1;
    h->desc->name = name;
    if (found) h->fields[0] = entry ? vacate(entry) : retain(f, value);
    *out = (Slot){.kind = VARIANT, .word = found, .owner = h,
                  .ptr = h->fields, .u.len = found};
  }
  return 1;
}

static int get_tree(Frame *f, Slot *source, int taken, Slot key, int repr, Slot *out) {
  return get_probed(f, source, taken, key, repr, NULL, out);
}

// WgMap and WgSet have a single root field. Reuse the record only when
// the caller transferred its last reference. The table can still be shared.
static int edit_collection(Frame *f, Slot *source, int consume, Slot key, Slot value,
                           int op, const Slot *probe, Slot *out) {
  Slot map = *source;
  int reuse = consume && sole(&map) && fixed_slots(&map);
  Slot root;
  if (op == 9) value = (Slot){.kind = BOOLEAN, .word = 1};
  Slot *previous = &map.owner->fields[0];
  Header *h = map.owner;
  // On the single-owner flat path the table and its wrapper never
  // change hands. Avoid a retain/release round trip for each of them.
  // A proven hit keeps the stored key. New text and row keys must
  // go through upsert_view before publication.
  if (reuse && (key.kind == INTEGER || (probe && probe->inner)) && !previous->ptr && hashed(*previous) && sole(previous)) {
    Table *t = (Table *)previous->owner;
    if (flat_of(t) && !flat_base(t)) {
      if (op != 8 && depth(value) >= SHIKI_VALUE_DEPTH) return -1;
      uint64_t hash = probe ? (uint64_t)probe->word : mix_word((uint64_t)key.word);
      int ok = flat_edit(f, t, hash ? hash : 1, key, value, op == 8, probe);
      if (!ok) return 0;
      if (ok > 0) {
        *previous = table_root(t);
        h->depth = t->h.depth + 1;
        goto commit;
      }
      // A displacement limit leaves the table untouched for promotion.
    }
  }
  int ok = edit_probed(f, *previous, reuse, key, value, op == 8, probe, &root);
  if (ok != 1) return ok;
  if (reuse) {
    release(f, previous);
  } else {
    h = allocate_fixed(f, 1);
    if (!h) { release(f, &root); return 0; }
    h->desc->name = display_name(map.owner);
    h->tag = map.owner->tag;
    h->len = 1;
  }
  h->depth = depth(root) + 1;
  h->fields[0] = root;
commit:
  *out = reuse ? take(source) :
      (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .word = map.word, .u.len = 1};
  if (op == 7) {
    // WgOk(map) projects the existing record via the result niche.
    out->inner = RECORD;
    out->kind = NICHE_OK;
    out->word = 0;
  }
  return 1;
}
