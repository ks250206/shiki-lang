// Issue #1268. The probe loops of flat tables take 16 control bytes at once.
// This compares them, after every edit, with the loop over single buckets that
// defines the order of the probes. It prints a digest of all tables, and the
// builds with and without SIMD have to print the same one.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static size_t requests, fail_at = SIZE_MAX;
static void *test_calloc(size_t n, size_t size) { return requests++ == fail_at ? NULL : calloc(n, size); }
static void *test_malloc(size_t size) { return requests++ == fail_at ? NULL : malloc(size); }
static void *test_realloc(void *p, size_t size) { return requests++ == fail_at ? NULL : realloc(p, size); }
#define realloc test_realloc
#define malloc test_malloc
#define calloc test_calloc
#include "../c/shiki_rt.h"
#include "../c/memory.c"
#include "../c/utf8.c"
#include "../c/math.c"
#include "../c/numbers.c"
#include "../c/io.c"
typedef struct { U code; const char *upper, *lower; } CaseMapping;
#include "case.inc"
#include "../c/values.c"
#include "../c/maps.c"
#include "../c/dense.c"
#include "../c/collections.c"
#include "../c/simd.c"
#include "../c/columnar.c"
#include "../c/sequence.c"
#undef NDEBUG
#include <assert.h>
#undef calloc
#undef malloc
#undef realloc
#if defined(SHIKI_RT_DISABLE_SIMD) && defined(FLAT_SIMD)
#error "-DSHIKI_RT_DISABLE_SIMD has to select the portable loops"
#endif
#if !defined(SHIKI_RT_DISABLE_SIMD) && !defined(FLAT_SIMD) && (defined(__SSE2__) || defined(__aarch64__))
#error "the baseline ISA has to select the group loops"
#endif

U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  (void)t;
  abort();
}

static uint64_t digest = UINT64_C(0xcbf29ce484222325);
static void record(uint64_t x) { digest = (digest ^ x) * UINT64_C(0x100000001b3) ^ digest >> 29; }

static uint64_t seed = 20268;
static uint64_t next(uint64_t n) {
  seed = seed * UINT64_C(6364136223846793005) + UINT64_C(1442695040888963407);
  return (seed >> 33) % n;
}

static uint64_t unshift(uint64_t x, unsigned k) {
  uint64_t y = x;
  for (unsigned i = k; i < 64; i += k) y = x ^ y >> k;
  return y;
}
static uint64_t inverse(uint64_t a) {
  uint64_t x = a;
  for (int i = 0; i < 6; ++i) x *= 2 - a * x;
  return x;
}
// The integer key with this hash: mix_word is a bijection.
static Slot key_of(uint64_t hash) {
  uint64_t x = unshift(hash, 31) * inverse(UINT64_C(0x94d049bb133111eb));
  x = unshift(x, 27) * inverse(UINT64_C(0xbf58476d1ce4e5b9));
  x = unshift(x, 30);
  assert(mix_word(x) == hash);
  return (Slot){.kind = INTEGER, .word = (int64_t)x};
}
static Slot number(int64_t n) { return (Slot){.kind = INTEGER, .word = n}; }

// One bucket after the other, without the copies behind the table.
static int plain_find(const Flat *a, uint64_t hash, Slot key, size_t *at) {
  size_t cap = a->capacity, deleted = SIZE_MAX;
  for (size_t n = 0; n < FLAT_PROBES; ++n) {
    size_t i = (hash + n) % cap;
    if (a->ctrl[i] == FLAT_EMPTY) {
      *at = deleted == SIZE_MAX ? i : deleted;
      return 0;
    }
    if (a->ctrl[i] == FLAT_DELETED) {
      if (deleted == SIZE_MAX) deleted = i;
      continue;
    }
    if (a->ctrl[i] != hash >> 57 || flat_hash(a, a->rows[i]) != hash) continue;
    int64_t cmp;
    assert(value_compare(NULL, flat_read(a->keys, a->rows[i]), key, 1, &cmp));
    if (cmp) continue;
    *at = i;
    return 1;
  }
  *at = SIZE_MAX;
  return 0;
}
static size_t plain_empty(const Flat *a, uint64_t hash) {
  for (size_t n = 0; n < FLAT_PROBES; ++n)
    if (a->ctrl[(hash + n) % a->capacity] >= FLAT_EMPTY) return (hash + n) % a->capacity;
  return SIZE_MAX;
}

static Flat *flat(Slot root) { return hashed(root) ? flat_of((Table *)root.owner) : NULL; }
static void copies(const Flat *a) {
  for (size_t i = 0; i < FLAT_GROUP; ++i) assert(a->ctrl[a->capacity + i] == a->ctrl[i % a->capacity]);
}
static int probe(Slot root, Slot key) {
  Flat *a = flat(root);
  uint64_t hash;
  assert(hash_key(NULL, &key, &hash));
  size_t i = 0, j = 0;
  int found = flat_find(NULL, a, hash, &key, &i);
  assert(found == plain_find(a, hash, key, &j) && i == j);
  assert(flat_empty(a, hash) == plain_empty(a, hash));
  record((uint64_t)found);
  record(i);
  return found;
}
static void snapshot(Slot root) {
  Flat *a = flat(root);
  copies(a);
  record(a->capacity);
  record(a->used);
  for (size_t i = 0; i < a->capacity; ++i) record(a->ctrl[i]);
}
static void change(Frame *f, Slot *root, Slot key, Slot value, int remove) {
  Slot out;
  assert(edit_tree(f, *root, 1, key, value, remove, &out) == 1);
  release(f, root);
  *root = take(&out);
}
static int present(Frame *f, Slot root, Slot key, int64_t *value) {
  Slot got;
  assert(get_tree(f, &root, 0, key, 32, &got) == 1);
  *value = (int64_t)got.u.len;
  return got.word != 0;
}

// Edits of a few keys that share their first buckets, next to the end of the
// table and with few distinct H2. `spread` is the width of that range.
static void clusters(Frame *f, size_t cap, size_t spread, int tags, int bools) {
  enum { KEYS = 1024 };
  size_t n = cap - cap / 4;
  assert(n <= KEYS);
  Slot keys[KEYS], root = {0};
  int64_t model[KEYS];
  for (size_t i = 0; i < n; ++i) {
    // The bits in between keep the hashes apart.
    uint64_t start = cap - 1 - i % spread;
    keys[i] = key_of((uint64_t)next((uint64_t)tags) << 57 | (uint64_t)(i + 1) << 24 | start);
    model[i] = -1;
  }
  size_t largest = 0;
  for (int round = 0; round < 6; ++round) {
    for (size_t step = 0; step < 2 * n; ++step) {
      size_t i = (size_t)next(n);
      int remove = next(8) < (round % 2 ? 5u : 2u);
      int64_t v = bools ? (int64_t)next(2) : (int64_t)next(1000);
      Slot value = {.kind = bools ? BOOLEAN : INTEGER, .word = v};
      if (flat(root)) assert(probe(root, keys[i]) == (model[i] >= 0));
      change(f, &root, keys[i], value, remove);
      model[i] = remove ? -1 : v;
      if (!flat(root)) continue;
      assert(probe(root, keys[i]) == !remove);
      copies(flat(root));
      if (flat(root)->capacity > largest) largest = flat(root)->capacity;
    }
    size_t live = 0;
    for (size_t i = 0; i < n; ++i) {
      int64_t v;
      assert(present(f, root, keys[i], &v) == (model[i] >= 0) && (model[i] < 0 || v == model[i]));
      live += model[i] >= 0;
      if (flat(root)) probe(root, keys[i]);
    }
    assert((size_t)tree_size(root) == live);
    if (flat(root)) snapshot(root);
  }
  assert(largest >= cap);
  release(f, &root);
}

// Every distance from the start to a hit, a tombstone and an empty bucket, at
// every start of a group around the end of the table.
static void distances(Frame *f) {
  enum { CAP = 128, RUN = 40 };
  for (size_t start = CAP - 20; start < CAP + 4; ++start) {
    Slot root = {0}, keys[RUN + 1];
    for (size_t i = 0; i <= RUN; ++i)
      keys[i] = key_of((uint64_t)(i % 3) << 57 | (uint64_t)(i + 1) << 24 | start % CAP);
    // Grow with other keys first, so that the run is in the final table.
    for (int i = 0; i < 80; ++i) change(f, &root, number(i), number(0), 0);
    for (int i = 0; i < 80; ++i) change(f, &root, number(i), number(0), 1);
    for (size_t i = 0; i < RUN; ++i) {
      assert(!probe(root, keys[i]));
      change(f, &root, keys[i], number((int64_t)i), 0);
    }
    assert(flat(root)->capacity == CAP);
    for (size_t i = 0; i < RUN; ++i) assert(probe(root, keys[i]) == 1);
    for (size_t i = RUN; i-- > 0;) {
      size_t at, again, used;
      uint64_t hash = mix_word((uint64_t)keys[i].word), fresh = mix_word((uint64_t)keys[RUN].word);
      assert(plain_find(flat(root), hash, keys[i], &at) == 1);
      change(f, &root, keys[i], number(0), 1);
      assert(flat(root)->ctrl[at] == FLAT_DELETED && !probe(root, keys[i]) && !probe(root, keys[RUN]));
      // A new key takes over the bucket and the row of the first tombstone.
      assert(!plain_find(flat(root), fresh, keys[RUN], &again));
      used = flat(root)->used;
      change(f, &root, keys[RUN], number(7), 0);
      assert(flat(root)->used == used && flat(root)->ctrl[again] == fresh >> 57);
      assert(probe(root, keys[RUN]) == 1);
      change(f, &root, keys[RUN], number(7), 1);
      change(f, &root, keys[i], number((int64_t)i), 0);
      snapshot(root);
    }
    release(f, &root);
  }
}

// Two integers can share their full hash only with the one that stands for 0.
static void equal_hashes(Frame *f) {
  Slot root = {0}, a = key_of(0), b = key_of(1);
  int64_t v;
  change(f, &root, a, number(1), 0);
  assert(!probe(root, b));
  change(f, &root, b, number(2), 0);
  assert(probe(root, a) == 1 && probe(root, b) == 1 && tree_size(root) == 2);
  change(f, &root, a, number(0), 1);
  assert(!probe(root, a) && probe(root, b) == 1 && present(f, root, b, &v) && v == 2);
  change(f, &root, a, number(3), 0);
  assert(present(f, root, a, &v) && v == 3 && flat(root)->used == 2);
  snapshot(root);
  release(f, &root);
}

// The displacement limit: 1024 keys from one bucket, across the end of the
// table. The next one leaves the table for a trie.
static void promotion(Frame *f) {
  for (size_t back = 0; back < 40; back += 13) {
    Slot root = {0};
    int64_t v;
    for (size_t i = 0; i < FLAT_PROBES; ++i) {
      change(f, &root, key_of((uint64_t)(i % 128) << 57 | (uint64_t)(i + 1) << 24 | (2047 - back)),
             number((int64_t)i), 0);
      if (i % 64 == 63) snapshot(root);
    }
    Slot last = key_of((uint64_t)(FLAT_PROBES + 1) << 24 | (2047 - back));
    Flat *a = flat(root);
    size_t at;
    uint64_t hash = mix_word((uint64_t)last.word);
    assert(a && a->capacity == 2048 && flat_empty(a, hash) == SIZE_MAX);
    assert(!probe(root, last) && !flat_find(NULL, a, hash, &last, &at) && at == SIZE_MAX);
    // The last bucket inside the limit still counts for a hit. A tombstone
    // there, without an empty bucket after it, does not prove a miss.
    Slot end = key_of((uint64_t)((FLAT_PROBES - 1) % 128) << 57 | (uint64_t)FLAT_PROBES << 24 | (2047 - back));
    assert(probe(root, end) == 1);
    change(f, &root, end, number(0), 1);
    assert(a->ctrl[(2047 - back + FLAT_PROBES - 1) % 2048] == FLAT_DELETED);
    assert(!probe(root, last) && !flat_find(NULL, a, hash, &last, &at) && at == SIZE_MAX);
    assert(flat(root) == a && tree_size(root) == FLAT_PROBES - 1);
    change(f, &root, last, number(-5), 0);
    assert(!flat(root) && tree_size(root) == FLAT_PROBES);
    assert(present(f, root, last, &v) && v == -5 && !present(f, root, end, &v));
    for (size_t i = 0; i + 1 < FLAT_PROBES; i += 31)
      assert(present(f, root, key_of((uint64_t)(i % 128) << 57 | (uint64_t)(i + 1) << 24 | (2047 - back)), &v) &&
             v == (int64_t)i);
    release(f, &root);
  }
}

// A failed allocation leaves the table, its copies and its owners alone.
static void failures(Frame *f) {
  Slot root = {0}, out;
  for (size_t i = 0; i < 300; ++i) {
    Slot key = key_of((uint64_t)(i % 5) << 57 | (uint64_t)(i + 1) << 24 | (4095 - i % 7));
    Slot value = {.kind = INTEGER, .word = (int64_t)i};
    if (i == 100) value = (Slot){.kind = ARRAY, .owner = allocate_fixed(f, 0)}; // widens the values
    size_t live = f->counts->alloc_count - f->counts->free_count;
    for (size_t n = 0;; ++n) {
      fail_at = requests + n;
      if (edit_tree(f, root, 1, key, value, 0, &out)) break;
      assert(f->counts->alloc_count - f->counts->free_count == live && (size_t)tree_size(root) == i);
      if (flat(root)) assert(!probe(root, key));
      if (flat(root)) copies(flat(root));
    }
    fail_at = SIZE_MAX;
    release(f, &root);
    root = take(&out);
    release(f, &value);
    assert(probe(root, key) == 1);
  }
  snapshot(root);
  release(f, &root);
}

// Text keys have a comparison of their own. A table with several owners stays
// as it is when one of them gets a new version.
static void texts_and_snapshots(Frame *f) {
  Slot root = {0}, keys[200];
  for (int i = 0; i < 200; ++i) {
    char buf[40];
    int n = snprintf(buf, sizeof buf, i % 2 ? "%d" : "a longer key, number %d", i / 2);
    Header *h = allocate_text(f, (size_t)n);
    assert(h);
    memcpy(h->fields, buf, (size_t)n);
    keys[i] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = (size_t)n};
    if (root.owner) assert(!probe(root, keys[i]));
    change(f, &root, keys[i], number(i), 0);
    assert(probe(root, keys[i]) == 1);
  }
  for (int i = 0; i < 200; i += 3) change(f, &root, keys[i], number(0), 1);
  for (int i = 0; i < 200; ++i) assert(probe(root, keys[i]) == (i % 3 != 0));
  snapshot(root);
  Slot before = retain(f, root);
  uint64_t seen = digest;
  for (int i = 0; i < 200; ++i) change(f, &root, keys[i], number(-i), i % 5 == 0);
  digest = UINT64_C(1);
  snapshot(before);
  uint64_t first = digest;
  for (int i = 0; i < 200; ++i) {
    int64_t v;
    assert(present(f, before, keys[i], &v) == (i % 3 != 0) && (i % 3 == 0 || v == i));
    assert(present(f, root, keys[i], &v) == (i % 5 != 0) && (i % 5 == 0 || v == -i));
  }
  digest = UINT64_C(1);
  snapshot(before);
  assert(digest == first);
  digest = seen;
  record(first);
  release(f, &before);
  release(f, &root);
  for (int i = 0; i < 200; ++i) {
    assert(unique(keys[i].owner));
    release(f, &keys[i]);
  }
}

int main(void) {
  Counts c = {0};
  Context ctx = {0};
  Site params = {.imm = 4};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &c, &params);
  assert(f);
  for (size_t cap = 8; cap <= 1024; cap *= 2)
    for (size_t spread = 1; spread <= 16; spread += 5)
      for (int bools = 0; bools <= 1; ++bools) {
        clusters(f, cap, spread < cap ? spread : cap - 1, 2, bools);
        clusters(f, cap, spread < cap ? spread : cap - 1, 128, bools);
      }
  distances(f);
  equal_hashes(f);
  promotion(f);
  failures(f);
  texts_and_snapshots(f);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(c.alloc_count == c.free_count && c.alloc_count + c.retain_count == c.release_count);
  printf("%016" PRIx64 "\n", digest);
  return 0;
}
