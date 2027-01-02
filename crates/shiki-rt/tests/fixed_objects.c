// #606: fixed-arity owners share one block with their Header. Excluded
// owners keep the separate payload. Run under ASan/UBSan as well.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
// Fail the runtime's allocation requests on demand. Test code below the
// runtime includes calls the real allocator.
static size_t requests, fail_at = SIZE_MAX;
static void *test_calloc(size_t n, size_t size) {
  return requests++ == fail_at ? NULL : calloc(n, size);
}
static void *test_malloc(size_t size) {
  return requests++ == fail_at ? NULL : malloc(size);
}
static void *test_realloc(void *p, size_t size) {
  return requests++ == fail_at ? NULL : realloc(p, size);
}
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
// Generated programs build the runtime with NDEBUG. The checks below stay on.
#undef NDEBUG
#include <assert.h>
#undef calloc
#undef malloc
#undef realloc

static U last_trap;
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  last_trap = t->code;
  return 1;
}

static Frame *root(Context *ctx, Counts *counts, int64_t slots) {
  Site params = {.imm = slots};
  Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &params);
  assert(f && f->counts == counts);
  return f;
}

// Constructors keep a pointer to the literal inside the Site as the owner's
// descriptor. As with a module's constant records, every Site outlives the
// owners built from it: only `finish` on the root frame frees them.
static Site *sites[16];
static size_t site_count;
// Operand ids, then an optional move mask padded to four bytes, then data.
static Site *site(U dst, U n, const U *ids, const unsigned char *moves,
                  const char *data, int64_t imm) {
  size_t mask = moves ? ((size_t)n + 3) & ~(size_t)3 : 0;
  size_t len = data ? strlen(data) + 1 : 1;
  Site *s = calloc(1, sizeof(Site) + n * sizeof(U) + mask + len);
  assert(s && site_count < sizeof sites / sizeof *sites);
  sites[site_count++] = s;
  s->dst = dst;
  s->n = n;
  s->imm = imm;
  for (U i = 0; i < n; ++i) s->ids[i] = ids[i];
  char *tail = (char *)(s->ids + n);
  if (moves) memcpy(tail, moves, n);
  if (data) memcpy(tail + mask, data, len);
  return s;
}
static U run(Context *ctx, Frame *f, const Site *s, U op) {
  return shiki_rt_value(ctx, f, s, op);
}
static void finish(Frame *f) {
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  while (site_count) free(sites[--site_count]);
}
static void text(Context *ctx, Frame *f, U dst, const char *bytes) {
  assert(!run(ctx, f, site(dst, 0, NULL, NULL, bytes, (int64_t)strlen(bytes)), TEXT));
}
static void inline_owner(const Header *h, size_t n, size_t base) {
  assert(h->strong == 1);
  if (h->layout == PAYLOAD_BYTES) assert(buffer(h)->capacity == n);
  else assert(h->layout == PAYLOAD_INLINE);
  assert((const char *)h->fields == (const char *)h + base);
  assert((uintptr_t)h->fields % sizeof(int64_t) == 0);
}

#define SNAP(c) before = c
#define DELTA(c, name) ((c).name - before.name)

// 0, 1 and 3 fields for each fixed kind. One malloc request, one logical
// owner, the same payload bytes as before, and one free.
static void fixed_kinds(void) {
  static const U kinds[] = {RECORD, VARIANT, ENV, DYN};
  for (size_t k = 0; k < sizeof kinds / sizeof *kinds; ++k) {
    for (U n = 0; n <= 3; n += n ? 2 : 1) {
      Context ctx = {0};
      Counts c = {0};
      Counts before = {0};
      Frame *f = root(&ctx, &c, 5);
      for (U i = 0; i < n; ++i) f->slots[i] = (Slot){.kind = INTEGER, .word = 10 + i};
      SNAP(c);
      U ids[] = {0, 1, 2};
      assert(!run(&ctx, f, site(4, n, ids, NULL, "P", 7), kinds[k]));
      Slot v = f->slots[4];
      Header *h = v.owner;
      assert(v.kind == kinds[k] && v.ptr == h->fields && v.u.len == n);
      inline_owner(h, n, offsetof(FixedObject, slots));
      assert(h->len == n && description(h)->stride == sizeof(Slot) && h->tag == 7);
      assert(h->depth == (kinds[k] == DYN ? 0u : 1u));
      for (U i = 0; i < n; ++i) assert(h->fields[i].word == 10 + i);
      assert(DELTA(c, alloc_count) == 1 && DELTA(c, inline_count) == 1);
      assert(DELTA(c, malloc_count) == 1 && !DELTA(c, calloc_count));
      assert(DELTA(c, malloc_bytes) == sizeof(FixedObject) + n * sizeof(Slot));
      assert(!DELTA(c, zero_init_bytes));
      assert(DELTA(c, payload_bytes) == n * sizeof(Slot));
      finish(f);
      assert(c.free_count == c.alloc_count);
    }
  }
}

// A mutable Cell owns one private slot even when a take empties it.
static void cell_payload(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 6);
  text(&ctx, f, 0, "value");
  U value[] = {0}, cell[] = {1}, update[] = {1, 2};
  assert(!run(&ctx, f, site(1, 1, value, NULL, "$Cell", 0), RECORD));
  Header *h = f->slots[1].owner;
  assert(h->layout == PAYLOAD_SEPARATE && h->len == 1 && !f->slots[1].u.len);
  release(f, &f->slots[0]);
  assert(!run(&ctx, f, site(2, 1, cell, NULL, NULL, 0), 258));
  assert(h->len == 1 && !h->fields[0].owner && f->slots[2].u.len == 5);
  assert(!run(&ctx, f, site(3, 2, update, NULL, NULL, 0), 257));
  assert(!run(&ctx, f, site(4, 1, cell, NULL, NULL, 0), 256));
  assert(f->slots[4].owner == f->slots[2].owner && h->fields[0].owner == f->slots[4].owner);
  finish(f);
  assert(c.free_count == c.alloc_count);
}

// A standalone pair is inline. A pair array keeps a growable payload.
static void complex_pairs(void) {
  Context ctx = {0};
  Counts c = {0};
  Counts before = {0};
  Frame *f = root(&ctx, &c, 8);
  double re = 1.5, im = -2.0;
  f->slots[0] = (Slot){.kind = FLOAT64};
  f->slots[1] = (Slot){.kind = FLOAT64};
  memcpy(&f->slots[0].word, &re, 8);
  memcpy(&f->slots[1].word, &im, 8);
  U ids[] = {0, 1, 2, 3, 4};
  SNAP(c);
  assert(!run(&ctx, f, site(2, 2, ids, NULL, "@Complex", 0), VARIANT));
  Header *pair = f->slots[2].owner;
  inline_owner(pair, 1, offsetof(PairObject, pair));
  assert(pair_storage(f->slots[2]) && description(pair)->stride == sizeof(ComplexPair));
  Slot part = pair_part(f->slots[2], 1);
  assert(!memcmp(&part.word, &im, 8));
  assert(DELTA(c, malloc_count) == 1 && DELTA(c, inline_count) == 1);
  assert(DELTA(c, malloc_bytes) == sizeof(PairObject));
  f->slots[3] = retain(f, f->slots[2]);
  SNAP(c);
  U array_ids[] = {2, 3};
  assert(!run(&ctx, f, site(4, 2, array_ids, NULL, "", 0), ARRAY));
  Header *lanes = f->slots[4].owner;
  assert(lanes->layout == PAYLOAD_SEPARATE && storage(lanes) == complex_lanes);
  assert(description(lanes)->stride == sizeof(ComplexPair) && !lanes->len);
  assert(DELTA(c, calloc_count) == 1 && DELTA(c, malloc_count) == 1 && !DELTA(c, inline_count));
  // Push in place: the separate payload may still be reallocated.
  U push[] = {4, 2};
  unsigned char moved[] = {1, 0};
  SNAP(c);
  assert(!run(&ctx, f, site(5, 2, push, moved, NULL, 1), 18 | 128));
  assert(f->slots[5].owner == lanes && f->slots[5].u.len == 3);
  assert(DELTA(c, realloc_count) == 1 && !DELTA(c, calloc_count));
  finish(f);
  assert(c.free_count == c.alloc_count);
}

// Never realloc or free an inline payload, even if a header were seen
// through an array view. Slot and packed lanes take the copying path.
static void inline_payload_is_never_grown(void) {
  Context ctx = {0};
  Counts c = {0};
  Counts before = {0};
  Frame *f = root(&ctx, &c, 6);
  Header *h = allocate_fixed(f, 2);
  text(&ctx, f, 0, "child");
  h->fields[h->len++] = take(&f->slots[0]);
  h->fields[h->len++] = (Slot){.kind = INTEGER, .word = 3};
  h->depth = 1;
  f->slots[1] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 2};
  f->slots[2] = (Slot){.kind = INTEGER, .word = 4};
  U push[] = {1, 2};
  unsigned char moved[] = {1, 0};
  SNAP(c);
  assert(!run(&ctx, f, site(3, 2, push, moved, NULL, 1), 18 | 128));
  assert(f->slots[3].owner != h && f->slots[3].owner->layout == PAYLOAD_SEPARATE);
  assert(!DELTA(c, realloc_count) && f->slots[3].u.len == 3);
  // The copying path leaves the source in its register.
  release(f, &f->slots[1]);
  Header *words = allocate_inline(f, offsetof(FixedObject, slots), 2, sizeof(int64_t), 0);
  words->desc->storage = int_lanes;
  write_integer(words, 0, 1);
  write_integer(words, 1, 2);
  words->depth = 1;
  f->slots[1] = (Slot){.kind = ARRAY, .owner = words, .ptr = words->fields, .u.len = 2};
  SNAP(c);
  assert(!run(&ctx, f, site(4, 2, push, moved, NULL, 1), 18 | 128));
  assert(f->slots[4].owner != words && !DELTA(c, realloc_count));
  release(f, &f->slots[1]);
  // Short text grows once by copying out, then reallocates its own block.
  text(&ctx, f, 1, "ab");
  Header *t = f->slots[1].owner;
  inline_owner(t, 24, sizeof(Buffer));
  assert(storage(t) == short_text);
  release(f, &f->slots[2]);
  text(&ctx, f, 2, "0123456789abcdef0123456789");
  U cat[] = {1, 2};
  unsigned char first[] = {1, 0};
  SNAP(c);
  assert(!run(&ctx, f, site(5, 2, cat, first, NULL, 1), 20 | 128));
  assert(f->slots[5].owner == t && t->layout == PAYLOAD_SEPARATE && !storage(t));
  assert(DELTA(c, malloc_count) == 1 && !DELTA(c, realloc_count));
  finish(f);
  assert(c.free_count == c.alloc_count);
}

// A chain at the value depth limit is released without recursion.
static void deep_chain(void) {
  Context ctx = {0};
  Counts c = {0};
  Counts before = {0};
  Frame *f = root(&ctx, &c, 2);
  U ids[] = {0};
  unsigned char moved[] = {1};
  f->slots[0] = (Slot){.kind = INTEGER, .word = 1};
  // Every level shares one immutable Site, as in a compiled loop.
  const Site *node = site(1, 1, ids, moved, "Node", 0);
  for (U d = 1; d <= SHIKI_VALUE_DEPTH; ++d) {
    assert(!run(&ctx, f, node, VARIANT | 128));
    f->slots[0] = take(&f->slots[1]);
    assert(f->slots[0].owner->depth == d);
  }
  // One more level is rejected before any request; the operand survives.
  SNAP(c);
  assert(run(&ctx, f, node, VARIANT | 128));
  assert(f->slots[0].owner && !DELTA(c, malloc_count));
  assert(c.alloc_count == SHIKI_VALUE_DEPTH && c.inline_count == SHIKI_VALUE_DEPTH);
  assert(c.malloc_count == 1 + SHIKI_VALUE_DEPTH);
  release(f, &f->slots[0]);
  assert(c.free_count == SHIKI_VALUE_DEPTH);
  finish(f);
}

// The same child twice in one owner, and in two separate arrays.
static void shared_children(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 6);
  text(&ctx, f, 0, "x");
  U one[] = {0};
  assert(!run(&ctx, f, site(1, 1, one, NULL, "Leaf", 0), RECORD));
  Header *leaf = f->slots[1].owner;
  U twice[] = {1, 1};
  assert(!run(&ctx, f, site(2, 2, twice, NULL, "Pair", 0), VARIANT));
  assert(leaf->strong == 3 && f->slots[2].owner->depth == 2);
  U arrays[] = {1, 1};
  assert(!run(&ctx, f, site(3, 2, arrays, NULL, "", 0), ARRAY));
  assert(!run(&ctx, f, site(4, 1, arrays, NULL, "", 0), ARRAY));
  assert(f->slots[3].owner->layout == PAYLOAD_SEPARATE && leaf->strong == 6);
  release(f, &f->slots[1]);
  release(f, &f->slots[2]);
  assert(leaf->strong == 3 && c.free_count == 1);
  release(f, &f->slots[3]);
  release(f, &f->slots[4]);
  assert(c.free_count == 4 && f->slots[0].owner->strong == 1);
  finish(f);
  assert(c.free_count == c.alloc_count && c.alloc_count == 5);
}

// Empty and nested owners: ENV inside RECORD inside VARIANT.
static void nested(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 4);
  U ids[] = {0};
  unsigned char moved[] = {1};
  assert(!run(&ctx, f, site(0, 0, NULL, NULL, "", 0), ENV));
  assert(f->slots[0].owner->depth == 1 && !f->slots[0].owner->len);
  assert(!run(&ctx, f, site(1, 1, ids, moved, "R", 0), RECORD | 128));
  assert(!f->slots[0].owner);
  ids[0] = 1;
  assert(!run(&ctx, f, site(2, 1, ids, moved, "V", 1), VARIANT | 128));
  Header *v = f->slots[2].owner;
  assert(v->depth == 3 && depth(f->slots[2]) == 3);
  assert(project(project(f->slots[2], 0), 0).kind == ENV);
  release(f, &f->slots[2]);
  assert(c.alloc_count == 3 && c.free_count == 3 && c.inline_count == 3);
  finish(f);
}

// Partial construction: allocation failure leaves every operand owned,
// arithmetic overflow makes no request, and release reads only `len`.
static void failures(void) {
  Context ctx = {0};
  Counts c = {0};
  Counts before = {0};
  Frame *f = root(&ctx, &c, 4);
  text(&ctx, f, 0, "owned");
  f->slots[1] = (Slot){.kind = INTEGER, .word = 2};
  U ids[] = {0, 1};
  unsigned char moved[] = {1, 1};
  SNAP(c);
  fail_at = requests;
  assert(run(&ctx, f, site(2, 2, ids, moved, "R", 0), RECORD | 128) && last_trap == 7);
  fail_at = SIZE_MAX;
  assert(f->slots[0].owner && f->slots[0].owner->strong == 1 && !f->slots[2].owner);
  assert(DELTA(c, malloc_count) == 1 && !DELTA(c, alloc_count) && !DELTA(c, zero_init_bytes));
  SNAP(c);
  assert(!allocate_fixed(f, SIZE_MAX / sizeof(Slot) + 1));
  assert(!allocate_fixed(f, (SIZE_MAX - offsetof(FixedObject, slots)) / sizeof(Slot) + 1));
  assert((SIZE_MAX - offsetof(FixedObject, slots)) / sizeof(Slot) + 1 <= SIZE_MAX / sizeof(Slot));
  assert(!DELTA(c, malloc_count) && !DELTA(c, alloc_count));
  // A separate owner may fail at either the header or its zeroed payload.
  for (size_t i = 0; i < 2; ++i) {
    fail_at = requests + i;
    assert(!allocate(f, 2, sizeof(Slot)));
  }
  fail_at = SIZE_MAX;
  assert(!DELTA(c, alloc_count) && DELTA(c, calloc_count) == 1);
  // Three fields reserved, one published. Poison the unpublished two.
  Header *h = allocate_fixed(f, 3);
  h->fields[0] = take(&f->slots[0]);
  h->len = 1;
  h->fields[1] = h->fields[2] = (Slot){.kind = RECORD, .owner = (Header *)(uintptr_t)1};
  f->slots[2] = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 3};
  finish(f);
  assert(c.free_count == c.alloc_count && c.alloc_count == 2);
}

// A trap in a callee unwinds a frame holding inline and shared owners.
static void trap_unwind(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 3);
  text(&ctx, f, 0, "kept");
  U ids[] = {0};
  assert(!run(&ctx, f, site(1, 1, ids, NULL, "Box", 0), RECORD));
  Site params = {.imm = 2};
  Frame *inner = shiki_rt_frame(&ctx, f, NULL, &c, &params);
  inner->slots[0] = retain(inner, f->slots[1]);
  inner->slots[1] = (Slot){.kind = INTEGER, .word = 9};
  U index[] = {0, 1};
  last_trap = 0;
  assert(run(&ctx, inner, site(1, 2, index, NULL, NULL, 0), 15) && last_trap == 3);
  shiki_rt_finish(inner, f, NULL, NULL, UINT32_MAX, 0);
  assert(f->slots[1].owner->strong == 1 && !c.free_count);
  finish(f);
  assert(c.free_count == 2 && c.alloc_count == 2);
}

// Map owners keep their own explicit layouts.
static void tables(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 2);
  Table *t = new_table(f);
  assert(t && t->h.layout == PAYLOAD_TABLE && t->h.fields == &t->trie);
  Hamt *node = new_node(f, 2);
  assert(node && node->h.layout == PAYLOAD_INLINE && node->h.fields == node->slots);
  t->trie.owner = &node->h;
  f->slots[0] = table_root(t);
  assert(c.alloc_count == 2 && c.inline_count == 2);
  finish(f);
  assert(c.free_count == 2);
}

// Separate owners need two requests and inline owners one, so the object
// request count is 2 * alloc_count - inline_count.
static void accounting(void) {
  Context ctx = {0};
  Counts c = {0};
  Counts before = {0};
  Frame *f = root(&ctx, &c, 3);
  SNAP(c);
  text(&ctx, f, 0, "a string longer than twenty-four bytes");
  U ids[] = {0, 0};
  assert(!run(&ctx, f, site(1, 2, ids, NULL, "R", 0), RECORD));
  assert(!run(&ctx, f, site(2, 2, ids, NULL, "", 0), ARRAY));
  assert(c.alloc_count == 3 && c.inline_count == 1);
  assert(DELTA(c, malloc_count) + c.calloc_count == 2 * c.alloc_count - c.inline_count);
  // Three owners and the fully written text payload use malloc. Only
  // the array's Slot payload needs calloc.
  assert(DELTA(c, malloc_count) == 4 && c.calloc_count == 1);
  finish(f);
  assert(c.free_count == 3);
}

// Exercise the private dispatch directly, including layouts that are hard
// to force from source and failures before any result can be published.
static void bulk_sequences(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 5);
  Slot *r = f->slots;
  U ids[] = {0, 1};
  Site *s = site(2, 2, ids, NULL, NULL, 0);
  // Exact f32 values must not opt an ordinary F64 array into compression.
  for (int single = 0; single <= 1; ++single) {
    Counts before = c;
    r[0] = r[1] = (Slot){.kind = single ? FLOAT32 : FLOAT64, .word = fmBits(0.5)};
    assert(!run(&ctx, f, s, ARRAY));
    assert(storage(r[2].owner) == (single ? f32_lanes : wide_lanes));
    assert(DELTA(c, payload_bytes) == 2 * (single ? sizeof(float) : sizeof(double)));
    assert(real_at(r[2], 1).word == r[1].word);
    release(f, &r[2]);
  }
  Header *h = simd_packed(f, 1, sizeof(float), narrow_lanes);
  write_real(h, 0, fmBits(-0.0));
  r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 1};
  r[1] = retain(f, r[0]);
  for (size_t i = 0; i < 2; ++i) {
    fail_at = requests + i;
    assert(sequence(&ctx, f, s, SEQ_CONCAT) && last_trap == 7);
    assert(h->strong == 2 && !r[2].owner);
  }
  fail_at = SIZE_MAX;
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(r[2].owner != h && storage(r[2].owner) == narrow_lanes);
  assert((uint64_t)real_at(r[2], 1).word == fmBits(-0.0));
  release(f, &r[2]);
  release(f, &r[1]);
  Header *wide = simd_packed(f, 1, sizeof(double), wide_lanes);
  write_real(wide, 0, fmBits(0.1));
  r[1] = (Slot){.kind = ARRAY, .owner = wide, .ptr = wide->fields, .u.len = 1};
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(storage(r[2].owner) == wide_lanes);
  assert((uint64_t)real_at(r[2], 0).word == fmBits(-0.0));
  assert((uint64_t)real_at(r[2], 1).word == fmBits(0.1));
  release(f, &r[2]);
  release(f, &r[1]);
  Header *tracked = simd_new(f, 1);
  tracked->fields[0] = (Slot){.kind = FLOAT64, .inner = 17, .word = fmBits(0.25)};
  r[1] = (Slot){.kind = ARRAY, .owner = tracked, .ptr = tracked->fields, .u.len = 1};
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(logical_field(r[2], 1).inner == 17);
  release(f, &r[2]);
  release(f, &r[1]);
  h->desc->storage = f32_lanes;
  r[1] = retain(f, r[0]);
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(logical_field(r[2], 1).kind == FLOAT32);
  release(f, &r[2]);
  release(f, &r[1]);
  release(f, &r[0]);

  Header *left = simd_packed(f, 1, sizeof(int64_t), int_lanes);
  Header *right = simd_packed(f, 1, sizeof(int64_t), int_lanes);
  write_integer(left, 0, 3);
  write_integer(right, 0, 7);
  r[0] = (Slot){.kind = ARRAY, .owner = left, .ptr = left->fields, .u.len = 1};
  r[1] = (Slot){.kind = ARRAY, .owner = right, .ptr = right->fields, .u.len = 1};
  fail_at = requests;
  assert(sequence(&ctx, f, s, SEQ_CONCAT) && last_trap == 7);
  assert(r[0].owner == left && array_item(r[0], 0).word == 3);
  fail_at = SIZE_MAX;
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(!r[0].owner && r[2].owner == left && array_item(r[2], 1).word == 7);
  release(f, &r[2]);
  release(f, &r[1]);

  text(&ctx, f, 1, "-");
  Header *parts = simd_new(f, 2);
  parts->fields[0] = retain(f, r[1]);
  parts->fields[1] = retain(f, r[1]);
  r[0] = (Slot){.kind = ARRAY, .owner = parts, .ptr = parts->fields, .u.len = 2};
  fail_at = requests;
  assert(sequence(&ctx, f, s, SEQ_JOIN) && last_trap == 7);
  fail_at = SIZE_MAX;
  assert(!sequence(&ctx, f, s, SEQ_JOIN));
  assert(r[2].u.len == 3 && !memcmp(r[2].ptr, "---", 3));
  release(f, &r[2]);
  release(f, &r[1]);
  Header *nested = simd_new(f, 1);
  nested->fields[0] = retain(f, r[0]);
  nested->depth = 2;
  r[1] = (Slot){.kind = ARRAY, .owner = nested, .ptr = nested->fields, .u.len = 1};
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(depth(r[2]) == 2 && parts->strong == 3);
  finish(f);
  assert(c.free_count == c.alloc_count);
}

// Runtime copy counters exclude realloc's implementation-dependent moves.
// Bound the number of growth requests separately from the appended bytes.
static void repeated_extend(void) {
  Context ctx = {0};
  Counts c = {0}, before;
  Frame *f = root(&ctx, &c, 4);
  Slot *r = f->slots;
  U ids[] = {0, 1};
  Site *s = site(2, 2, ids, NULL, NULL, 0);
  Header *acc = simd_new(f, 1), *one = simd_new(f, 1);
  text(&ctx, f, 3, "s");
  acc->fields[0] = retain(f, r[3]);
  one->fields[0] = take(&r[3]);
  r[0] = (Slot){.kind = ARRAY, .owner = acc, .ptr = acc->fields, .u.len = 1};
  r[1] = (Slot){.kind = ARRAY, .owner = one, .ptr = one->fields, .u.len = 1};
  fail_at = requests;
  assert(sequence(&ctx, f, s, SEQ_CONCAT) && last_trap == 7);
  fail_at = SIZE_MAX;
  assert(r[0].owner == acc && acc->len == 1 && !r[2].owner);
  SNAP(c);
  for (size_t i = 0; i < 1024; ++i) {
    assert(!sequence(&ctx, f, s, SEQ_CONCAT));
    assert(!r[0].owner && r[2].owner == acc && acc->len == i + 2);
    r[0] = take(&r[2]);
  }
  assert(DELTA(c, copy_bytes) == 1024 * sizeof(Slot) && DELTA(c, realloc_count) < 20);
  assert(acc->fields[1024].owner == one->fields[0].owner && acc->depth == 1);
  release(f, &r[0]);
  release(f, &r[1]);

  unsigned char bytes[] = {0, 128, 255};
  Header *chunk = allocate(f, sizeof bytes, 1);
  memcpy(chunk->fields, bytes, sizeof bytes);
  r[1] = (Slot){.kind = BYTE_ARRAY, .owner = chunk, .ptr = chunk->fields, .u.len = sizeof bytes};
  r[0] = retain(f, r[1]);
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(r[2].kind == BYTE_ARRAY && lane_width(r[2]) == 1 && r[2].u.len == 6);
  release(f, &r[0]);
  r[0] = take(&r[2]);
  // Once the prefix is larger, widen once and grow in place thereafter.
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  acc = r[2].owner;
  assert(storage(acc) == int_lanes && description(acc)->stride == 8 && r[2].u.len == 9);
  release(f, &r[0]);
  r[0] = take(&r[2]);
  SNAP(c);
  for (size_t i = 0; i < 1024; ++i) {
    assert(!sequence(&ctx, f, s, SEQ_CONCAT));
    assert(!r[0].owner && r[2].owner == acc);
    r[0] = take(&r[2]);
  }
  assert(DELTA(c, copy_bytes) == 1024 * sizeof bytes * sizeof(int64_t));
  assert(DELTA(c, realloc_count) < 20 && r[0].u.len == 3081);
  for (size_t i = 0; i < r[0].u.len; ++i)
    assert(array_item(r[0], i).word == bytes[i % sizeof bytes]);
  finish(f);
  assert(c.free_count == c.alloc_count);
}

static void complex_concat(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 4);
  Slot *r = f->slots;
  U ids[] = {0, 1};
  Site *s = site(2, 2, ids, NULL, NULL, 0);
  Header *pair = simd_packed(f, 1, sizeof(ComplexPair), complex_lanes);
  pair->depth = 2;
  ((ComplexPair *)pair->fields)[0] = (ComplexPair){11, 22};
  r[0] = (Slot){.kind = ARRAY, .owner = pair, .ptr = pair->fields, .u.len = 1};
  r[1] = retain(f, r[0]);
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  Header *acc = r[2].owner;
  assert(acc != pair && pair_storage(r[2]) && description(acc)->stride == 16 && !acc->len);
  assert(acc->depth == 2 && pair->strong == 2);
  release(f, &r[0]);
  r[0] = take(&r[2]);
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(!r[0].owner && r[2].owner == acc && r[2].u.len == 3);
  r[0] = take(&r[2]);
  r[3] = retain(f, r[0]);
  assert(!sequence(&ctx, f, s, SEQ_CONCAT));
  assert(r[2].owner != acc && pair_storage(r[2]) && r[2].u.len == 4);
  assert(r[3].u.len == 3 && acc->strong == 2 && pair->strong == 1);
  for (size_t i = 0; i < 4; ++i)
    assert(!memcmp((const ComplexPair *)r[2].ptr + i, pair->fields, sizeof(ComplexPair)));
  finish(f);
  assert(c.free_count == c.alloc_count);
}

static void parse_views(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c, 2);
  U ids[] = {0};
  Site *s = site(1, 1, ids, NULL, NULL, 0);
  Slot *r = f->slots;
  char bytes[128];
  memset(bytes, '1', sizeof bytes);
  r[0] = (Slot){.kind = TEXT, .ptr = bytes, .u.len = 127};
  fail_at = requests;
  assert(!sequence(&ctx, f, s, SEQ_PARSE_F64) && r[1].kind == INLINE);
  r[0].u.len = sizeof bytes;
  assert(!sequence(&ctx, f, s, SEQ_PARSE_F64) && r[1].kind == TAG);
  fail_at = SIZE_MAX;
  assert(!sequence(&ctx, f, s, SEQ_PARSE_F64) && r[1].kind == INLINE);
  r[0] = (Slot){.kind = TEXT, .ptr = "-0.25more", .u.len = 5};
  assert(!sequence(&ctx, f, s, SEQ_PARSE_F64) && r[1].kind == INLINE);
  assert((uint64_t)r[1].u.len == fmBits(-0.25));
  finish(f);
}

// Fail each request in a transaction, including the last HAMT path copy
// after building the base. Retrying must see exactly the old version.
static void map_failures(void) {
  Counts c = {0};
  Frame f = {.counts = &c};
  Slot tree = {0}, out = {0}, k = {.kind = INTEGER}, v = {.kind = INTEGER};
  for (int i = 0; i < 128; ++i) {
    k.word = i;
    v.word = -i;
    if (i == 0 || i == 7) {
      Slot payload = {.kind = ARRAY, .owner = allocate_fixed(&f, 0)};
      payload.owner->depth = 64;
      for (size_t n = 0; n < (i ? 2u : 3u); ++n) {
        fail_at = requests + n;
        assert(!edit_tree(&f, tree, 1, k, payload, 0, &out));
        assert(!out.owner && tree_size(tree) == (size_t)i && !depth(tree));
        assert(payload.owner->strong == 1);
        if (i) {
          Flat *a = flat_of((Table *)tree.owner);
          assert(a->capacity == 8 && !a->depths && a->values.kind == INTEGER);
        }
      }
      release(&f, &payload);
    }
    fail_at = SIZE_MAX;
    assert(edit_tree(&f, tree, 1, k, v, 0, &out) == 1);
    release(&f, &tree);
    tree = take(&out);
  }
  Table *t = (Table *)tree.owner;
  for (int seq = 0; seq < 2; ++seq) {
    for (size_t n = 0;; ++n) {
      fail_at = requests + n;
      if (seq ? seq_index(&c, tree) : prepare_order(&c, tree)) break;
      assert(!sorted_buckets(t));
    }
    fail_at = SIZE_MAX;
    for (size_t j = 0; j < 128; ++j)
      assert(ordered_field(tree, tree_order(tree)[j], 1).word == -(int64_t)j);
    if (!seq) invalidate_order(t);
  }
  // The promoted base will retain this child even when the final path
  // allocation fails. Every failed attempt must give it back.
  Slot child = {.kind = ARRAY, .owner = allocate_fixed(&f, 0)};
  child.owner->depth = 7;
  Slot zero = {.kind = INTEGER};
  assert(edit_tree(&f, tree, 1, zero, child, 0, &out) == 1);
  release(&f, &tree);
  tree = take(&out);
  Slot snap = retain(&f, tree);
  const Rank *order = tree_order(tree);
  for (size_t n = 0;; ++n) {
    fail_at = requests + n;
    if (edit_tree(&f, tree, 1, k, k, 0, &out)) break;
    assert(!flat_base(t) && !out.owner && tree_order(tree) == order);
    assert(tree_size(tree) == 128 && ordered_field(tree, order[127], 1).word == -127);
    assert(c.alloc_count == c.free_count + 2);
    assert(child.owner->strong == 2 && depth(tree) == 7);
  }
  fail_at = SIZE_MAX;
  assert(flat_base(t) && prepare_order(&c, out) && depth(out) == 7);
  assert(ordered_field(out, tree_order(out)[127], 1).word == 127);
  release(&f, &out);
  release(&f, &snap);
  release(&f, &tree);
  assert(unique(child.owner));
  release(&f, &child);

  Header *h = allocate_text(&f, 8192);
  memcpy(h->fields, "a\0b", 3);
  Slot view = {.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = 3};
  uint64_t hash;
  assert(hash_key(&c, &view, &hash));
  fail_at = requests;
  assert(!upsert_view(&f, tree, 1, hash, view, v, NULL, &out) && unique(h));
  fail_at = SIZE_MAX;
  assert(upsert_view(&f, tree, 1, hash, view, v, NULL, &tree) == 1 && unique(h));
  assert(prepare_order(&c, tree) && project(tree, 2).owner != h);
  release(&f, &view);
  char bytes[] = "a\0b";
  Slot raw = {.kind = TEXT, .ptr = bytes, .u.len = 3, .borrowed = 1};
  Slot found, *entry = NULL;
  size_t before = requests;
  assert(find_hashed(&c, &tree, hash, &raw, 0, &found, &entry, NULL) == 1 && found.word == -127);
  assert(upsert_view(&f, tree, 1, hash, raw, k, NULL, &out) == 1 && requests == before);
  assert(tree_size(out) == 1 && project(out, 3).word == 127);
  release(&f, &out);
  release(&f, &tree);
  assert(upsert_view(&f, tree, 1, hash, raw, v, NULL, &out) == 1);
  bytes[0] = 'z';
  assert(prepare_order(&c, out) && !memcmp(project(out, 2).ptr, "a\0b", 3));
  release(&f, &out);
  assert(c.alloc_count == c.free_count && c.alloc_count + c.retain_count == c.release_count);
}

// A miss detaches one row, even when a shared flat table promotes to a
// trie. Fail every allocation in turn, including after retaining the label.
static void row_key_failures(void) {
  Counts c = {0};
  Context ctx = {0};
  Frame *f = root(&ctx, &c, 5);
  Slot *r = f->slots;
  text(&ctx, f, 1, "label");
  for (U i = 0; i < 2; ++i) {
    r[0] = (Slot){.kind = INTEGER, .word = i};
    Site *row = site(i + 2, 2, (U[]){0, 1}, NULL, "Row", 0);
    assert(!run(&ctx, f, row, RECORD | TYPED_VALUE));
  }
  Site *array = site(4, 2, (U[]){2, 3}, NULL, NULL, 0);
  assert(!run(&ctx, f, array, ARRAY | TYPED_VALUE));
  assert(storage(r[4].owner) == ROWS);
  // Nested comparisons spill the first cursor. Exercise the failed
  // allocation before checking the successful traversal.
  int64_t cmp;
  fail_at = requests;
  assert(!value_compare(&c, r[4], r[4], 1, &cmp));
  fail_at = SIZE_MAX;
  assert(value_compare(&c, r[4], r[4], 1, &cmp) && !cmp);
  Slot tree = {0}, out = {0}, value = {.kind = INTEGER, .word = 7};
  for (size_t i = 0; i < 2; ++i) {
    Slot key = borrow_slot(logical_field(r[4], i)), probe = {0}, got;
    assert(get_probed(f, &tree, 0, &key, 35, &probe, &got) == 1 && !got.word);
    size_t live = c.alloc_count - c.free_count, refs = r[1].owner->strong;
    for (size_t n = 0;; ++n) {
      fail_at = requests + n;
      if (edit_probed(f, tree, 0, key, value, 0, &probe, &out) == 1) break;
      assert(!out.owner && tree_size(tree) == i && unique(r[4].owner));
      assert(c.alloc_count - c.free_count == live && r[1].owner->strong == refs);
    }
    fail_at = SIZE_MAX;
    release(f, &tree);
    tree = take(&out);
    assert(unique(r[4].owner) && tree_size(tree) == i + 1);
    // A hit, including an unpaired overwrite, must not allocate a row.
    size_t before = requests;
    assert(get_tree(f, &tree, 0, key, 35, &got) == 1 && got.word);
    assert(edit_tree(f, tree, 1, key, value, 0, &out) == 1);
    assert(requests == before && unique(r[4].owner));
    release(f, &tree);
    tree = take(&out);
  }
  assert(prepare_order(&c, tree));
  for (size_t i = 0; i < 2; ++i) {
    Slot key = ordered_field(tree, tree_order(tree)[i], 0);
    assert(storage(key.owner) == TYPED && project(key, 0).word == (int64_t)i);
    assert(project(key, 1).owner == r[1].owner);
  }
  Slot key = borrow_slot(logical_field(r[4], 1));
  size_t before = requests;
  assert(edit_tree(f, tree, 1, key, value, 1, &out) == 1);
  assert(requests == before && unique(r[4].owner) && tree_size(out) == 1);
  release(f, &r[4]);
  release(f, &tree);
  assert(prepare_order(&c, out) && project(project(out, 2), 0).word == 0);
  release(f, &out);
  finish(f);
  assert(c.alloc_count == c.free_count && c.alloc_count + c.retain_count == c.release_count);
}

// #1265. A closure over `keys` sorts `xs` without calls. Fail every request
// in turn: the operands keep their references and nothing leaks.
static void lookup_sorts(void) {
  Counts c = {0};
  Context ctx = {.limit = DEPTH};
  Frame *f = root(&ctx, &c, 4);
  Slot *r = f->slots;
  enum { N = 70 };
  text(&ctx, f, 0, "a label that does not fit into a word");
  Site *s = site(3, 2, (U[]){1, 2}, NULL, NULL, 0);
  for (int layout = 0; layout < 3; ++layout) {
    Header *ids = simd_packed(f, N, 8, int_lanes), *env = allocate_fixed(f, 2), *keys;
    assert(ids && env);
    simd_array(f, &(Site){.dst = 1}, ids, N);
    for (size_t i = 0; i < N; ++i) ((int64_t *)ids->fields)[i] = (int64_t)(i * 37 % N);
    Desc d = {.storage = ROWS, .stride = 16, .arity = 2, .static_depth = 1, .alignment = 8,
              .kinds = {INTEGER, FLOAT64}, .name = ""};
    if (layout == 2) assert(element_desc(r[0], &d));
    keys = layout ? new_elements(f, d, N) : simd_packed(f, N, 8, wide_lanes);
    assert(keys);
    for (size_t i = 0; i < N; ++i) {
      int64_t row[2] = {(int64_t)(i % 3), i % 2 ? 0 : INT64_MIN};
      if (!layout) write_real(keys, i, row[1]);
      else if (layout == 1) memcpy(element_at(keys, i), row, sizeof row);
      else write_element(f, keys, i, r[0]);
      if (layout) ++keys->len;
    }
    // Lanes of words count no elements in the header.
    Slot lookup = {.kind = ARRAY, .owner = keys, .ptr = keys->fields, .u.len = N};
    env->fields[0] = (Slot){.kind = INTEGER, .word = 5};
    env->fields[1] = lookup;
    env->len = 2;
    env->depth = keys->depth + 1;
    r[2] = (Slot){.kind = CLOSURE, .owner = env, .ptr = env->fields, .u.len = 2};
    size_t live = c.alloc_count - c.free_count, refs = r[0].owner->strong;
    for (size_t n = 0;; ++n) {
      r[3] = (Slot){.word = 2};
      fail_at = requests + n;
      U status = sequence(&ctx, f, s, SEQ_SORTED_BY_LOOKUP);
      fail_at = SIZE_MAX;
      if (!status) { assert(n > 2); break; }
      assert(status == 1 && last_trap == 7 && !r[3].owner);
      assert(c.alloc_count - c.free_count == live && r[0].owner->strong == refs);
      assert(unique(ids) && unique(keys) && unique(env));
    }
    assert(c.alloc_count - c.free_count == live + 1 && r[0].owner->strong == refs);
    for (size_t i = 1; i < N; ++i) {
      int64_t a = array_item(r[3], i - 1).word, b = array_item(r[3], i).word, cmp;
      assert(value_compare(&c, logical_field(lookup, (size_t)a),
                           logical_field(lookup, (size_t)b), 1, &cmp));
      assert(cmp < 0 || (!cmp && a * 53 % N < b * 53 % N)); // 37 * 53 % 70 == 1
    }
    release(f, &r[3]);
    // No descriptor, no headroom for the calls, and an index out of bounds.
    size_t before = requests;
    r[3] = (Slot){0};
    assert(sequence(&ctx, f, s, SEQ_SORTED_BY_LOOKUP) == SIMD_FALLBACK && requests == before);
    ctx.depth = DEPTH - 1;
    r[3] = (Slot){.word = 2};
    assert(sequence(&ctx, f, s, SEQ_SORTED_BY_LOOKUP) == SIMD_FALLBACK && requests == before);
    ctx.depth = 0;
    const int64_t bad[] = {-1, N, INT64_MIN};
    for (size_t i = 0; i < 3; ++i) {
      ((int64_t *)ids->fields)[N - 1] = bad[i];
      r[3] = (Slot){.word = 2};
      assert(sequence(&ctx, f, s, SEQ_SORTED_BY_LOOKUP) == SIMD_FALLBACK);
      assert(!r[3].owner && !r[3].word && c.alloc_count - c.free_count == live);
    }
    release(f, &r[1]);
    release(f, &r[2]);
  }
  finish(f);
  assert(c.alloc_count == c.free_count && c.alloc_count + c.retain_count == c.release_count);
}

// #1265. One `[start,end]` of a packet. Anything else stays with the facade.
static void regex_spans(void) {
  Counts c = {0};
  Context ctx = {.limit = DEPTH};
  Frame *f = root(&ctx, &c, 3);
  Slot *r = f->slots;
  Header *bytes = allocate_fixed(f, 1);
  assert(bytes);
  bytes->len = 1;
  r[0] = (Slot){.kind = RECORD, .owner = bytes, .ptr = bytes->fields, .u.len = 1};
  Site *s = site(2, 2, (U[]){0, 1}, NULL, NULL, 0);
  static const struct { const char *data; int64_t pos, want[3]; } cases[] = {
    {"[0,0]", 0, {0, 0, 5}}, {"[[12,345],null]", 1, {12, 345, 9}},
    {"[16777215,16777216]", 0, {16777215, 16777216, 19}},
    {"null", 0, {-1}}, {"[1,2", 0, {-1}}, {"[1", 0, {-1}}, {"[,2]", 0, {-1}}, {"[1,]", 0, {-1}},
    {"[1 ,2]", 0, {-1}}, {"[-1,2]", 0, {-1}}, {"[99999999999,2]", 0, {-1}}, {"[1,2]", 5, {-1}},
    {"[1,2]", -1, {-1}}, {"", 0, {-1}},
  };
  for (size_t i = 0; i < sizeof cases / sizeof *cases; ++i) {
    bytes->fields[0] = (Slot){.kind = OCTETS, .ptr = cases[i].data, .u.len = strlen(cases[i].data)};
    r[1] = (Slot){.kind = INTEGER, .word = cases[i].pos};
    if (cases[i].want[0] < 0) {
      assert(sequence(&ctx, f, s, SEQ_REGEX_SPAN) == SIMD_FALLBACK && !r[2].owner);
      continue;
    }
    // Later rows take the block that the first one gave back.
    fail_at = requests;
    if (!i) assert(sequence(&ctx, f, s, SEQ_REGEX_SPAN) == SIMD_FALLBACK && !r[2].owner);
    fail_at = SIZE_MAX;
    assert(!sequence(&ctx, f, s, SEQ_REGEX_SPAN));
    for (size_t k = 0; k < 3; ++k) {
      Slot field = project(r[2], k);
      assert(field.kind == INTEGER && field.word == cases[i].want[k]);
    }
    release(f, &r[2]);
  }
  finish(f);
  assert(c.alloc_count == c.free_count && c.alloc_count + c.retain_count == c.release_count);
}

int main(void) {
  lookup_sorts();
  regex_spans();
  row_key_failures();
  map_failures();
  bulk_sequences();
  repeated_extend();
  complex_concat();
  parse_views();
  fixed_kinds();
  cell_payload();
  complex_pairs();
  inline_payload_is_never_grown();
  deep_chain();
  shared_children();
  nested();
  failures();
  trap_unwind();
  tables();
  accounting();
  return 0;
}
