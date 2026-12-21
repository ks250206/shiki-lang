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
    uint64_t h = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < v.u.len; ++i)
      h = (h ^ p[i]) * UINT64_C(1099511628211);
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
static int hash_key(Slot key, uint64_t *hash) {
  // Prepare all nested collection indices iteratively before the key
  // can participate in sorting. Comparing stored keys cannot recurse
  // into another sort, even for very deeply nested Map keys.
  if (key.owner && key.kind != TEXT && key.kind != OCTETS) {
    int64_t ignored;
    if (!value_compare(key, key, 1, &ignored)) return 0;
  }
  size_t budget = 64;
  *hash = key_hash(key, &budget);
  if (!*hash) *hash = 1;
  return 1;
}

// Stable bottom-up merge sort with explicit allocation failure propagation.
// Concurrent readers publish only a fully constructed permutation.
static int prepare_order(Slot root) {
  if (!hashed(root) || !root.word) return 1;
  Table *t = (Table *)root.owner;
  if (sorted_buckets(t)) return 1;
  size_t n = t->count;
  size_t *order = malloc(2 * n * sizeof(size_t));
  if (!order) return 0;
  size_t *tmp = order + n;
  for (size_t i = 0, j = 0; i < t->h.capacity; ++i)
    if (t->hashes[i]) order[j++] = i;
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = start + step < n ? start + step : n;
      size_t end = mid + step < n ? mid + step : n;
      size_t l = start, r = mid;
      for (size_t j = start; j < end; ++j) {
        int64_t cmp = 0;
        if (l < mid && r < end &&
            !value_compare(t->h.fields[2 * order[l]], t->h.fields[2 * order[r]], 1, &cmp)) {
          free(order);
          return 0;
        }
        tmp[j] = r == end || (l < mid && cmp <= 0) ? order[l++] : order[r++];
      }
    }
    memcpy(order, tmp, n * sizeof(size_t));
  }
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  if (_InterlockedCompareExchangePointer((void *volatile *)&t->order, order, NULL))
    free(order);
#elif defined(SHIKI_PARALLEL)
  size_t *expected = NULL;
  if (!__atomic_compare_exchange_n(&t->order, &expected, order, 0,
                                    __ATOMIC_RELEASE, __ATOMIC_RELAXED))
    free(order);
#else
  t->order = order;
#endif
  return 1;
}

static Table *new_table(Frame *f, size_t capacity) {
  if (capacity > SIZE_MAX / (2 * sizeof(Slot)) ||
      capacity > (SIZE_MAX - sizeof(Table)) / sizeof(uint64_t)) return NULL;
  Table *t = calloc(1, sizeof(Table) + capacity * sizeof(uint64_t));
  if (!t) return NULL;
  t->h.fields = calloc(2 * capacity, sizeof(Slot));
  if (!t->h.fields) { free(t); return NULL; }
  t->h.descriptor = hash_tree;
  t->h.strong = 1;
  t->h.capacity = capacity;
  t->h.len = 2 * capacity;
  t->h.tag = 1;
  if (f->counts) ++f->counts->alloc_count;
  return t;
}
static Slot table_root(Table *t) {
  return (Slot){.kind = VARIANT, .word = t->count != 0,
                .owner = &t->h, .u.len = t->count};
}

static int lookup(Table *t, Slot key, uint64_t hash, size_t *at) {
  size_t mask = t->h.capacity - 1;
  size_t i = hash & mask;
  while (t->hashes[i]) {
    if (t->hashes[i] == hash) {
      int64_t cmp;
      if (!value_compare(t->h.fields[2*i], key, 1, &cmp)) return 0;
      if (!cmp) break;
    }
    i = (i + 1) & mask;
  }
  *at = i;
  return 1;
}

static void add_depth(Table *t, U d) {
  if (d > t->h.depth) {
    t->h.depth = d;
    t->deepest = 1;
  } else if (d == t->h.depth) ++t->deepest;
}
static void drop_depth(Table *t, U d) {
  if (d != t->h.depth || --t->deepest) return;
  t->h.depth = 0;
  for (size_t i = 0; i < t->h.capacity; ++i)
    if (t->hashes[i]) add_depth(t, depth(t->h.fields[2*i+1]));
}
static void add_bucket(Frame *f, Table *t, uint64_t hash, Slot key, Slot value) {
  size_t mask = t->h.capacity - 1, i = hash & mask;
  while (t->hashes[i]) i = (i + 1) & mask;
  t->hashes[i] = hash;
  t->h.fields[2*i] = retain(f, key);
  t->h.fields[2*i+1] = retain(f, value);
  ++t->count;
  add_depth(t, depth(value));
}

// Close the hole without tombstones. A bucket can move back iff the
// hole lies on its probe path (including wraparound).
static void erase_bucket(Frame *f, Table *t, size_t hole) {
  size_t mask = t->h.capacity - 1;
  Slot *slots = t->h.fields;
  U d = depth(slots[2*hole+1]);
  release(f, &slots[2*hole]);
  release(f, &slots[2*hole+1]);
  for (size_t i = (hole + 1) & mask; t->hashes[i]; i = (i + 1) & mask) {
    size_t home = t->hashes[i] & mask;
    if (((hole - home) & mask) < ((i - home) & mask)) {
      t->hashes[hole] = t->hashes[i];
      slots[2*hole] = take(&slots[2*i]);
      slots[2*hole+1] = take(&slots[2*i+1]);
      hole = i;
    }
  }
  t->hashes[hole] = 0;
  --t->count;
  drop_depth(t, d);
}

// tree_map_values builds ordinary WgNodes. They remain valid inputs for
// display and comparison and are indexed on the next edit.
static Table *copy_table(Frame *f, Slot root, size_t cap) {
  Table *t = new_table(f, cap);
  if (!t) return NULL;
  if (hashed(root) && !root.ptr) {
    Table *old = (Table *)root.owner;
    for (size_t i = 0; i < old->h.capacity; ++i)
      if (old->hashes[i])
        add_bucket(f, t, old->hashes[i], old->h.fields[2*i], old->h.fields[2*i+1]);
  } else {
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
      if (!hash_key(key, &hash)) {
        Slot tmp = table_root(t);
        release(f, &tmp);
        return NULL;
      }
      add_bucket(f, t, hash, key, project(node, 3));
    }
  }
  return t;
}

static int edit_tree(Frame *f, Slot root, int consume, Slot key, Slot value,
                     int remove, Slot *out) {
  Table *t = hashed(root) && !root.ptr ? (Table *)root.owner : NULL;
  size_t n = tree_size(root), cap = t ? t->h.capacity : 8, at = 0;
  uint64_t hash;
  if (!hash_key(key, &hash) || (t && !lookup(t, key, hash, &at))) return 0;
  int found = t && t->hashes[at];
  if (remove && (!n || (t && !found))) { *out = retain(f, root); return 1; }
  if (!remove && depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  if (remove && cap > 8 && n <= cap / 8) cap /= 2;
  while (n + (!remove && !found) > cap - cap / 4) {
    if (cap > SIZE_MAX / 2) return 0;
    cap *= 2;
  }
  int reuse = t && cap == t->h.capacity && consume && !root.borrowed && unique(root.owner);
  if (!reuse) {
    t = copy_table(f, root, cap);
    if (!t) return 0;
    if (!lookup(t, key, hash, &at)) {
      Slot tmp = table_root(t);
      release(f, &tmp);
      return 0;
    }
    found = t->hashes[at] != 0;
  }
  if (remove || !found) {
    free(t->order);
    t->order = NULL;
  }
  if (remove) {
    if (found) erase_bucket(f, t, at);
  } else if (found) {
    Slot *slot = &t->h.fields[2*at+1];
    Slot prev = *slot;
    *slot = retain(f, value);
    add_depth(t, depth(value));
    drop_depth(t, depth(prev));
    release(f, &prev);
  } else add_bucket(f, t, hash, key, value);
  // The caller releases the consumed register after committing the edit.
  *out = reuse ? retain(f, table_root(t)) : table_root(t);
  return 1;
}

static int get_tree(Frame *f, Slot root, Slot key, int repr, Slot *out) {
  Slot value = {0};
  int found = 0;
  if (hashed(root) && !root.ptr) {
    Table *t = (Table *)root.owner;
    uint64_t hash;
    size_t at;
    if (!hash_key(key, &hash) || !lookup(t, key, hash, &at)) return 0;
    found = t->hashes[at] != 0;
    if (found) value = t->h.fields[2*at+1];
  } else {
    while (root.word) {
      int64_t cmp;
      if (!value_compare(key, project(root, 2), 1, &cmp)) return 0;
      if (!cmp) { found = 1; value = project(root, 3); break; }
      root = project(root, cmp < 0 ? 4 : 5);
    }
  }
  if (depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  const char *name = found ? "Some" : "None";
  if (repr == 33) {
    *out = retain(f, value);
    out->inner = value.kind;
    out->kind = NICHE_OPT;
  } else if (repr == 32) {
    *out = (Slot){.kind = found ? INLINE : TAG, .word = found,
                  .ptr = name, .inner = value.kind, .u.payload = value.word};
  } else {
    Header *h = allocate(f, found, sizeof(Slot));
    if (!h) return 0;
    h->tag = found;
    h->len = found;
    h->depth = depth(value) + 1;
    h->descriptor = name;
    if (found) h->fields[0] = retain(f, value);
    *out = (Slot){.kind = VARIANT, .word = found, .owner = h,
                  .ptr = h->fields, .u.len = found};
  }
  return 1;
}
