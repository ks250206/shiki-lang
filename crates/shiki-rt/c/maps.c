// Native implementation of the prelude's WgTree primitives. An empty
// WgEmpty needs no table. Keys use the same total order as tree_put,
// including signed zero and a single equivalence class for all NaNs.
static uint64_t mix_word(uint64_t x) {
  x = (x ^ (x >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
  x = (x ^ (x >> 27)) * UINT64_C(0x94d049bb133111eb);
  return x ^ (x >> 31);
}

// Bound recursion and work even for deep or heavily shared keys. A hash
// collision always falls back to full iterative value_compare.
static uint64_t key_hash(Slot v, size_t *budget) {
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
  }
  if (v.kind == NICHE_OPT)
    return v.owner ? mix_word(1 + key_hash(project(v, 0), budget)) : 0;
  uint64_t h = v.kind == TENSOR ? 0 : (uint64_t)v.word;
  if (is_niche(v.kind) || v.kind == INLINE)
    h ^= mix_word(key_hash(project(v, 0), budget));
  if (v.kind == ARRAY || v.kind == BYTE_ARRAY || v.kind == RECORD ||
      v.kind == VARIANT || v.kind == TENSOR) {
    size_t n = logical_len(v);
    h ^= mix_word(n);
    // The order of a nested collection was prepared when the key was
    // checked, independently of insertion order and physical storage.
    for (size_t i = 0; i < n && *budget; ++i)
      h = mix_word(h ^ key_hash(logical_field(v, i), budget));
  }
  return mix_word(h);
}
static int hash_key(Counts *counts, Slot key, uint64_t *hash) {
  // Prepare all nested collection indices iteratively before the key
  // can participate in sorting. Comparing stored keys cannot recurse
  // into another sort, even for very deeply nested Map keys.
  if (key.owner && key.kind != TEXT && key.kind != OCTETS) {
    int64_t ignored;
    if (!value_compare(counts, key, key, 1, &ignored)) return 0;
  }
  size_t budget = 64;
  *hash = key_hash(key, &budget);
  if (!*hash) *hash = 1;
  return 1;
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
static int leaf_index(Counts *counts, Hamt *leaf, Slot key, size_t *at) {
  for (*at = 0; *at < leaf->h.len; *at += 2) {
    // Integer counters need only the same word comparison as value_compare.
    if (key.kind == INTEGER && leaf->slots[*at].word == key.word) break;
    int64_t cmp;
    if (!value_compare(counts, leaf->slots[*at], key, 1, &cmp)) return 0;
    if (!cmp) break;
  }
  return 1;
}

// Ranks name a hash and an offset within its collision leaf, never a
// physical address in a particular version. Replacements share the sort.
static Slot *ordered_pair(Slot root, Rank rank) {
  return hamt_leaf((Table *)root.owner, rank.key.hash)->slots + rank.offset;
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

// Publish a complete permutation, with each rank naming its leaf by hash.
static void publish_order(Table *t, Order *order, size_t n) {
  Rank *ranks = order->ranks;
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

// Stable bottom-up merge sort with explicit allocation failure propagation.
// Concurrent readers publish only a fully constructed permutation.
static int prepare_order(Counts *counts, Slot root) {
  if (!hashed(root) || !root.word) return 1;
  Table *t = (Table *)root.owner;
  if (sorted_buckets(t)) return 1;
  size_t n = t->count;
  if (n > (SIZE_MAX - sizeof(Order)) / sizeof(Rank)) return 0;
  Order *order = rt_malloc(counts, sizeof(Order) + n * sizeof(Rank));
  if (!order) return 0;
  order->strong = 1;
  Rank *ranks = order->ranks, *tmp = rt_malloc(counts, n * sizeof(Rank));
  if (!tmp) { free(order); return 0; }
  collect_ranks((Hamt *)t->trie.owner, ranks);
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = start + step < n ? start + step : n;
      size_t end = mid + step < n ? mid + step : n;
      size_t l = start, r = mid;
      for (size_t j = start; j < end; ++j) {
        int64_t cmp = 0;
        if (l < mid && r < end &&
            !value_compare(counts, ranks[l].key.leaf->slots[ranks[l].offset],
                           ranks[r].key.leaf->slots[ranks[r].offset], 1, &cmp)) {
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
  t->h.descriptor = hash_tree;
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
  node->h = (Header){.strong = 1, .capacity = capacity, .fields = node->slots,
                     .descriptor = hash_node, .layout = PAYLOAD_INLINE};
  node->bitmap = 0;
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
  size_t n = old->h.len, cap = old->h.capacity;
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
    if (f->counts) f->counts->copy_bytes += n * sizeof(Slot);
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
  if (!hamt_edit(f, &t->trie, 0, &edit)) return 0;
  if (edit.delta) {
    t->count += edit.delta;
    drop_order(t->order);
    t->order = NULL;
  }
  t->h.depth = depth(t->trie);
  return 1;
}

// tree_map_values builds ordinary WgNodes. Index these and sorted range
// views on their first edit. Full trie roots only copy the edited path.
static int index_tree(Frame *f, Table *t, Slot root) {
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

static int edit_tree(Frame *f, Slot root, int consume, Slot key, Slot value,
                     int remove, Slot *out) {
  uint64_t hash;
  if (!hash_key(f->counts, key, &hash)) return 0;
  if (remove && !tree_size(root)) { *out = retain(f, root); return 1; }
  if (!remove && depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  Table *old = hashed(root) && !root.ptr ? (Table *)root.owner : NULL;
  int reuse = old && consume && !root.borrowed && unique(root.owner);
  Table *t = reuse ? old : new_table(f);
  if (!t) return 0;
  if (!reuse && old) {
    t->count = old->count;
    t->trie = retain(f, old->trie);
    t->order = sorted_buckets(old);
    if (t->order) inc_ref(t->order);
  }
  if ((!old && !index_tree(f, t, root)) ||
      !table_edit(f, t, hash, key, value, remove)) {
    if (!reuse) {
      Slot tmp = table_root(t);
      release(f, &tmp);
    }
    return 0;
  }
  // The caller releases the consumed register after committing the edit.
  *out = reuse ? retain(f, table_root(t)) : table_root(t);
  return 1;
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

// `repr` + 64 reads through the record of a Map instead of its tree. With
// `taken`, the plan writes this key back next: move the value out of the leaf
// if the source is the only way to reach it (#659).
static int get_tree(Frame *f, Slot *source, int taken, Slot key, int repr, Slot *out) {
  Slot value = {0}, root = *source, *entry = NULL;
  int found = 0;
  taken = taken && sole(source);
  if (repr >= 64) {
    repr -= 64;
    taken = taken && fixed_slots(source);
    root = project(root, 0);
  }
  if (hashed(root) && !root.ptr) {
    Table *t = (Table *)root.owner;
    uint64_t hash;
    size_t at;
    if (!hash_key(f->counts, key, &hash)) return 0;
    Hamt *leaf = hamt_leaf(t, hash);
    if (leaf && !leaf_index(f->counts, leaf, key, &at)) return 0;
    found = leaf && at < leaf->h.len;
    if (found) {
      value = leaf->slots[at+1];
      if (taken && value.owner && unique(&t->h) && sole_path(t, hash))
        entry = &leaf->slots[at+1];
    }
  } else {
    while (root.word) {
      int64_t cmp;
      if (!value_compare(f->counts, key, project(root, 2), 1, &cmp)) return 0;
      if (!cmp) { found = 1; value = project(root, 3); break; }
      root = project(root, cmp < 0 ? 4 : 5);
    }
  }
  if (depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  const char *name = found ? "Some" : "None";
  if (repr == 33) {
    *out = entry ? vacate(entry) : retain(f, value);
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
    h->descriptor = name;
    if (found) h->fields[0] = entry ? vacate(entry) : retain(f, value);
    *out = (Slot){.kind = VARIANT, .word = found, .owner = h,
                  .ptr = h->fields, .u.len = found};
  }
  return 1;
}
