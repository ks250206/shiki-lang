#include "../c/shiki_rt.h"
#include <stdlib.h>
// How many more allocations succeed, or a negative number for all of them.
static long allocations = -1;
static int allocation_fails(void) { return allocations >= 0 && !allocations--; }
static void *test_malloc(size_t n) { return allocation_fails() ? NULL : malloc(n); }
static void *test_realloc(void *p, size_t n) { return allocation_fails() ? NULL : realloc(p, n); }
#define malloc test_malloc
#define realloc test_realloc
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

// The code of the one trap that a check expects next, or 0.
static U expected_trap;
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  if (!expected_trap || t->code != expected_trap) abort();
  expected_trap = 0;
  return 1;
}

static Slot bytes(Frame *f, const char *s, size_t n) {
  Header *h = allocate_text(f, n);
  assert(h);
  memcpy(h->fields, s, n);
  return (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
}

static Slot text(Frame *f, const char *s) { return bytes(f, s, strlen(s)); }

static void dense_arrays(Context *ctx, Frame *f, U kind) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 4 * sizeof(U));
  assert(s);
  s->dst = 3;
  s->ids[1] = 1;
  s->ids[2] = 2;
  assert(!shiki_rt_value(ctx, f, s, ARRAY));
  r[0] = take(&r[3]);
  s->n = 2;
  s->imm = 1;
  ((unsigned char *)(s->ids + 2))[0] = 1;
  size_t width = kind == INTEGER ? 8 : 1;
  Header *owner = NULL;
  for (int i = 0; i < 1024; ++i) {
    r[1] = (Slot){.kind = kind, .word = kind == INTEGER ? INT64_MIN + i : i % 2};
    assert(!shiki_rt_value(ctx, f, s, 128 | 18));
    if (!i) {
      release(f, &r[0]);
      owner = r[3].owner;
    }
    assert(!r[0].owner && r[3].owner == owner && !owner->len);
    assert(lane_width(r[3]) == width && depth(r[3]) == 1);
    r[0] = take(&r[3]);
  }
  r[1] = (Slot){.kind = INTEGER, .word = 1023};
  r[2] = (Slot){.kind = INTEGER, .word = 1024};
  s->n = 3;
  s->ids[2] = 2; // Restore the operand overwritten by the two-argument move mask.
  assert(!shiki_rt_value(ctx, f, s, 16));
  assert(r[3].ptr == (const char *)r[0].ptr + 1023 * width);
  r[2] = take(&r[3]);
  r[1].word = 0;
  assert(!shiki_rt_value(ctx, f, s, 17)); // mixed, non-scalar payload
  assert(lane_width(r[3]) == sizeof(Slot) && depth(r[3]) == 2);
  assert(logical_field(r[3], 1).kind == kind);
  release(f, &r[3]);
  r[1] = take(&r[2]);
  s->n = 1;
  s->ids[0] = 1;
  assert(!shiki_rt_value(ctx, f, s, 21));
  int64_t cmp;
  assert(lane_width(r[3]) == width && r[3].owner != owner);
  assert(value_compare(NULL, r[1], r[3], 1, &cmp) && !cmp);
  release(f, &r[3]);
  release(f, &r[1]);
  s->ids[0] = 0;
  s->n = 2;
  r[1] = (Slot){.kind = kind == INTEGER ? BOOLEAN : INTEGER, .word = 1};
  assert(!shiki_rt_value(ctx, f, s, 18));
  assert(lane_width(r[3]) == sizeof(Slot) && logical_field(r[3], 1024).kind == r[1].kind);
  release(f, &r[3]);
  release(f, &r[0]);
  free(s);
}

static Slot number(int64_t n) { return (Slot){.kind = INTEGER, .word = n}; }

// Force serial exhaustion with gaps, a shared snapshot and a physical order
// different from FIFO. Each item has a live string reference.
static void keyed_heaps(Frame *f, int64_t direction) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 4 * sizeof(U));
  assert(s);
  s->dst = 3;
  s->ids[1] = 1;
  r[0] = (Slot){.kind = ARRAY};
  Slot snapshot = {0};
  const int64_t keys[] = {0, INT64_MIN, INT64_MAX, 0, INT64_MIN};
  for (size_t i = 0; i < 512; ++i) {
    Header *row = allocate_fixed(f, 3);
    assert(row);
    row->len = 3;
    row->depth = 1;
    row->fields[0] = number(keys[i % 5]);
    row->fields[1] = number((int64_t)i);
    row->fields[2] = text(f, "ref");
    r[1] = (Slot){.kind = RECORD, .owner = row, .ptr = row->fields, .u.len = 3};
    if (i == 511) {
      HeapRanks *ranks = (HeapRanks *)buffer(r[0].owner)->index;
      for (size_t j = 0; j < i; ++j)
        ranks->at[j].seq = UINT64_MAX - 2 * (i - ranks->at[j].seq);
      ranks->next = UINT64_MAX;
      snapshot = retain(f, r[0]);
    }
    assert(heap_rise_keyed(f, s, direction) == 1);
    release(f, &r[1]);
    r[0] = take(&r[3]);
    assert(depth(r[0]) == 2);
  }
  assert(((HeapRanks *)buffer(snapshot.owner)->index)->next == UINT64_MAX);
  assert(((HeapRanks *)buffer(r[0].owner)->index)->next == 512);
  for (int branch = 0; branch < 2; ++branch) {
    if (branch) r[0] = take(&snapshot);
    Slot kept = retain(f, r[0]);
    assert(heap_sorted_keyed(f, s, kept, direction) == 1);
    Slot sorted = take(&r[3]);
    int64_t prev = direction > 0 ? INT64_MIN : INT64_MAX, serial = -1;
    for (size_t i = 0; i < sorted.u.len; ++i) {
      Slot top = logical_field(r[0], 0);
      int64_t key = project(top, 0).word, id = project(top, 1).word;
      assert(project(logical_field(sorted, i), 1).word == id);
      assert(key == prev ? serial < id : direction > 0 ? key > prev : key < prev);
      prev = key;
      serial = id;
      assert(heap_sink_keyed(f, s, direction) == 1);
      r[0] = take(&r[3]);
      assert(kept.u.len == 512 - (size_t)branch && kept.owner != r[0].owner);
    }
    assert(!r[0].u.len && depth(r[0]) == 1);
    release(f, &r[0]);
    release(f, &kept);
    release(f, &sorted);
  }
  free(s);
}

static Slot empty_heap(Frame *f, int64_t direction) {
  Header *h = allocate_fixed(f, 5);
  assert(h);
  h->len = 5;
  h->depth = 1;
  for (size_t i = 0; i < 3; ++i) h->fields[i] = number(0);
  h->fields[3] = number(direction);
  h->fields[4] = (Slot){.kind = ARRAY};
  return (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 5};
}

// An edit in place leaves the heap as deep as a record built from its fields.
static void built_depth(Context *ctx, Slot heap) {
  Counts counts = {0};
  Site params = {.imm = 6};
  Frame *f = shiki_rt_frame(ctx, NULL, NULL, &counts, &params);
  Site *s = calloc(1, sizeof(Site) + 5 * sizeof(U) + 16);
  assert(f && s);
  s->dst = s->n = 5;
  for (U i = 0; i < 5; ++i) {
    s->ids[i] = i;
    f->slots[i] = retain(f, heap.owner->fields[i]);
  }
  memcpy(s->ids + 5, "@WgKeyHeap", 11);
  assert(!shiki_rt_value(ctx, f, s, RECORD));
  assert(depth(heap) == depth(f->slots[5]));
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  free(s);
}

// #1246. A flat record from registers is staged on the stack of shiki_rt_heap.
// An array of Slots has to get a block of its own instead. `first` is the item
// that makes it such an array: a record without a descriptor for an empty heap,
// or one that does not match the rows. Each allocation of a push fails once.
static void staged_items(Context *ctx, int64_t direction, int first) {
  Counts counts = {0};
  Site params = {.imm = 4};
  Frame *f = shiki_rt_frame(ctx, NULL, NULL, &counts, &params);
  struct { Desc d; char name[8]; } *shape;
  size_t at = sizeof(Site) + 4 * sizeof(U);
  Site *s = calloc(1, at + sizeof *shape);
  assert(f && s);
  shape = (void *)((char *)s + at);
  shape->d = (Desc){.stride = 16, .storage = TYPED, .arity = 2, .static_depth = 1,
                    .alignment = 8, .kinds = {INTEGER, INTEGER}};
  memcpy(shape->name, "Boxed", 6);
  Slot *r = f->slots;
  r[0] = empty_heap(f, direction);
  Header *heap = r[0].owner;
  built_depth(ctx, r[0]);
  const int64_t keys[] = {5, 3, 9, 3, 1, 9};
  size_t failures = 0;
  for (size_t i = 0; i < 6; ++i) {
    s->n = 3;
    s->ids[0] = 0;
    s->ids[1] = 1;
    s->ids[2] = 2;
    int64_t lanes[] = {keys[i], (int64_t)i};
    int slot = i == (size_t)first;
    if (slot) {
      Header *row = allocate_fixed(f, 2);
      assert(row);
      row->len = 2;
      row->depth = 1;
      row->desc->name = "Boxed";
      for (size_t k = 0; k < 2; ++k) row->fields[k] = number(lanes[k]);
      r[2] = (Slot){.kind = RECORD, .owner = row, .ptr = row->fields, .u.len = 2};
    }
    s->imm = slot ? 0 : (int64_t)at;
    s->dst = slot;
    for (long n = 0;; ++n) {
      size_t len = heap->fields[4].u.len;
      assert(len == i && r[0].owner == heap);
      expected_trap = 7;
      allocations = n;
      U code = shiki_rt_heap(ctx, f, s, slot ? NULL : lanes, HEAP_PUSH);
      allocations = -1;
      if (!code) { expected_trap = 0; break; }
      assert(code != HEAP_MISS && !expected_trap && !r[1].owner);
      assert(!len || ((HeapRanks *)buffer(heap->fields[4].owner)->index)->next == len);
      assert(slot == !!r[2].owner);
      ++failures;
    }
    assert(r[1].owner == heap && !r[0].owner && !r[2].owner);
    r[0] = take(&r[1]);
    built_depth(ctx, r[0]);
    Header *items = heap->fields[4].owner;
    assert(storage(items) == (i < (size_t)first ? ROWS : SLOT_STORAGE));
    for (size_t j = 0; storage(items) != ROWS && j <= i; ++j)
      assert(!staged_record(items->fields[j]));
  }
  assert(failures > 6);
  const size_t order[2][6] = {{4, 1, 3, 0, 2, 5}, {2, 5, 0, 1, 3, 4}};
  s->imm = (int64_t)at;
  s->dst = 0;
  for (size_t i = 0; i < 6; ++i) {
    size_t from = order[direction < 0][i];
    // Alternately into registers and into the Slot of the item.
    int64_t lanes[2] = {0};
    assert(!shiki_rt_heap(ctx, f, s, i & 1 ? NULL : lanes, HEAP_POP));
    for (size_t k = 0; i & 1 && k < 2; ++k) lanes[k] = project(r[2], k).word;
    assert(lanes[0] == keys[from] && lanes[1] == (int64_t)from);
    release(f, &r[2]);
    r[0] = take(&r[1]);
    built_depth(ctx, r[0]);
  }
  assert(shiki_rt_heap(ctx, f, s, NULL, HEAP_POP) == HEAP_EMPTY && !r[0].owner);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  free(s);
  assert(counts.alloc_count == counts.free_count);
  assert(counts.alloc_count + counts.retain_count == counts.release_count);
}

// #1246. A whole heap in place: its record and its items keep their storage,
// an item moves with its reference, and a shared heap stays as it is.
static void heap_edits(Context *ctx, Frame *f, int64_t direction) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s);
  s->n = 3;
  s->ids[0] = 0;
  s->ids[1] = 1;
  s->ids[2] = 2;
  r[0] = empty_heap(f, direction);
  Header *heap = r[0].owner;
  Slot key = text(f, "ref");
  for (int64_t i = 0; i < 40; ++i) {
    Header *row = allocate_fixed(f, 2);
    assert(row);
    row->len = 2;
    row->depth = 1;
    row->fields[0] = number(i * 7 % 10);
    row->fields[1] = retain(f, key);
    r[2] = (Slot){.kind = RECORD, .owner = row, .ptr = row->fields, .u.len = 2};
    s->dst = (U)(i & 1); // keep the item, or move it
    assert(!shiki_rt_heap(ctx, f, s, NULL, HEAP_PUSH));
    assert(!r[0].owner && r[1].owner == heap && !r[2].owner == (i & 1));
    release(f, &r[2]);
    r[0] = take(&r[1]);
    assert(depth(r[0]) == 2 && heap->fields[4].u.len == (size_t)i + 1);
    built_depth(ctx, r[0]);
  }
  Slot snapshot = retain(f, r[0]);
  s->dst = 0;
  assert(shiki_rt_heap(ctx, f, s, NULL, HEAP_POP) == HEAP_MISS);
  assert(r[0].owner == heap && !r[1].owner && !r[2].owner && heap->fields[4].u.len == 40);
  release(f, &snapshot);
  int64_t last = direction > 0 ? INT64_MIN : INT64_MAX;
  for (size_t n = 40; n--;) {
    s->ids[2] = n % 3 ? 2 : HEAP_NONE;
    assert(!shiki_rt_heap(ctx, f, s, NULL, HEAP_POP));
    assert(!r[0].owner && r[1].owner == heap && heap->fields[4].u.len == n);
    if (n % 3) {
      int64_t top = project(r[2], 0).word;
      assert(direction > 0 ? top >= last : top <= last);
      assert(project(r[2], 1).owner == key.owner);
      last = top;
      release(f, &r[2]);
    }
    r[0] = take(&r[1]);
  }
  assert(sole(&key) && depth(r[0]) == 1);
  built_depth(ctx, r[0]);
  s->ids[2] = 2;
  s->dst = 1; // the empty branch still has the heap
  assert(shiki_rt_heap(ctx, f, s, NULL, HEAP_POP) == HEAP_EMPTY && r[0].owner == heap);
  s->dst = INTEGER;
  for (int64_t i = 0; i < 3; ++i) {
    // The heap orders scalars by themselves.
    heap->fields[3] = number(direction > 0 ? 3 : -3);
    int64_t lane = i;
    assert(!shiki_rt_heap(ctx, f, s, &lane, HEAP_PUSH));
    r[0] = take(&r[1]);
  }
  int64_t lane = -1;
  assert(!shiki_rt_heap(ctx, f, s, &lane, HEAP_POP) && lane == (direction > 0 ? 0 : 2));
  r[0] = take(&r[1]);
  s->ids[1] = HEAP_NONE; // nobody reads the rest
  assert(!shiki_rt_heap(ctx, f, s, &lane, HEAP_POP) && lane == 1 && !r[0].owner);
  release(f, &key);
  free(s);
}

// ADR 0452. Two independent owners and a shared snapshot. A nontrivial
// parity path distinguishes logical order from tree traversal order.
static Slot braun(Context *ctx, Frame *f, Site *s, Slot tip, int i, int step, int n) {
  if (!n) return retain(f, tip);
  Slot left = braun(ctx, f, s, tip, i + step, 2 * step, n / 2);
  Slot right = braun(ctx, f, s, tip, i + 2 * step, 2 * step, (n - 1) / 2);
  f->slots[0] = number(i);
  f->slots[1] = number(n);
  f->slots[2] = left;
  f->slots[3] = right;
  assert(!shiki_rt_value(ctx, f, s, VARIANT));
  release(f, &f->slots[2]);
  release(f, &f->slots[3]);
  Slot result = take(&f->slots[4]);
  assert(!depth(result));
  return result;
}

static void deques(Context *ctx) {
  Counts counts = {0};
  Site params = {.imm = 5};
  Frame *f = shiki_rt_frame(ctx, NULL, NULL, &counts, &params);
  Site *s = calloc(1, sizeof(Site) + sizeof(U) + 16);
  assert(f && s);
  s->dst = s->n = 1;
  memcpy(s->ids + 1, "@WgDeque", 9);
  Site *branch = calloc(1, sizeof(Site) + 4 * sizeof(U) + 8);
  assert(branch);
  branch->imm = 1;
  branch->n = branch->dst = 4;
  for (U k = 0; k < 4; ++k) branch->ids[k] = k;
  memcpy(branch->ids + 4, "@braun", 7);
  Site *empty = calloc(1, sizeof(Site) + 8);
  assert(empty);
  memcpy(empty->ids, "@braun", 7);
  assert(!shiki_rt_value(ctx, f, empty, VARIANT));
  Slot tip = take(&f->slots[0]);
  assert(!depth(tip));
  Slot q[2];
  for (int j = 0; j < 2; ++j) {
    f->slots[0] = braun(ctx, f, branch, tip, 0, 1, 9);
    assert(!shiki_rt_value(ctx, f, s, RECORD));
    release(f, &f->slots[0]);
    q[j] = take(&f->slots[1]);
    assert(depth(q[j]) == 1 && logical_len(q[j]) == 9);
    for (int i = 0; i < 9; ++i) assert(logical_field(q[j], i).word == i);
  }
  release(f, &tip);
  Slot snapshot = retain(f, q[0]);
  release(f, &q[0]);
  int64_t cmp;
  uint64_t x, y;
  assert(value_compare(&counts, snapshot, q[1], 0, &cmp) && !cmp);
  assert(hash_key(&counts, &snapshot, &x) && hash_key(&counts, &q[1], &y) && x == y);
  Sink sink = {.counts = &counts};
  const char expected[] = "Deque[0, 1, 2, 3, 4, 5, 6, 7, 8]";
  assert(show(&sink, snapshot) && sink.used == sizeof(expected) - 1);
  assert(!memcmp(sink.buffer, expected, sink.used));
  free(sink.buffer);
  release(f, &snapshot);
  release(f, &q[1]);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  free(s);
  free(branch);
  free(empty);
  assert(counts.alloc_count == counts.free_count);
  assert(counts.alloc_count + counts.retain_count == counts.release_count);
}

static void change(Frame *f, Slot *tree, Slot k, Slot v, int remove) {
  Slot result;
  assert(edit_tree(f, *tree, 1, k, v, remove, &result) == 1);
  release(f, tree);
  *tree = result;
}

static void check_ends(Frame *f, Slot root, int64_t min, int64_t max) {
  for (int first = 0; first <= 1; ++first) {
    Slot item;
    assert(extreme_entry(f, root, first, &item));
    assert(prepare_order(f->counts, item));
    assert(project(item, 2).word == (first ? min : max));
    release(f, &item);
  }
}

static void map_ends(Frame *f) {
  Slot root = {0}, held;
  for (int i = 0; i < 512; ++i) {
    change(f, &root, number(-i), number(i), 0);
    check_ends(f, root, -i, 0);
  }
  // Monotonic sequence keys, repeated min eviction, and tombstone purges.
  Counts before = *f->counts;
  for (int i = 1; i <= 2048; ++i) {
    change(f, &root, number(i - 512), number(0), 1);
    change(f, &root, number(i), number(-i), 0);
    check_ends(f, root, i - 511, i);
    assert(!sorted_buckets((Table *)root.owner));
  }
  assert(f->counts->copy_bytes - before.copy_bytes < 1024 * 1024);
  assert(f->counts->malloc_count - before.malloc_count < 128);
  // An outstanding endpoint pins the old flat storage. Both a replacement
  // and a series of path copies must leave its cached index intact.
  assert(extreme_entry(f, root, 0, &held));
  change(f, &root, number(2048), number(42), 0);
  assert(project(held, 3).word == -2048);
  assert(!flat_of((Table *)root.owner));
  check_ends(f, root, 1537, 2048);
  for (int i = 2048; i > 1537; --i) {
    Slot snap = retain(f, root);
    change(f, &root, number(i), number(0), 1);
    check_ends(f, root, 1537, i - 1);
    check_ends(f, snap, 1537, i);
    release(f, &snap);
  }
  release(f, &held);
  release(f, &root);
  // Signed zero and all NaN payloads use value_compare's total order.
  change(f, &root, ad_real(0.0), number(1), 0);
  change(f, &root, ad_real(-0.0), number(2), 0);
  check_ends(f, root, INT64_MIN, 0);
  Slot nan = ad_real(NAN);
  change(f, &root, nan, number(3), 0);
  check_ends(f, root, INT64_MIN, nan.word);
  change(f, &root, ad_real(-0.0), number(0), 1);
  check_ends(f, root, 0, nan.word);
  release(f, &root);
}

// Exercise both WgMap[Int, Int] and WgSet[Int] (a Bool value) across
// repeated clusters of deletes, overwrites and fresh insertions.
static void flat_cycles(Frame *f) {
  enum { N = 512 };
  for (int set = 0; set <= 1; ++set) {
    Slot root = {0}, v;
    Header *owner = NULL;
    for (int round = 0; round < 16; ++round) {
      int first = round * N;
      for (int i = 0; i < N; ++i) {
        Slot k = number(first + (i * 211) % N);
        Slot value = set ? (Slot){.kind = BOOLEAN, .word = 1} : number(-k.word);
        change(f, &root, k, value, 0);
        if (!owner) owner = root.owner;
        assert(owner == root.owner);
      }
      Flat *a = flat_of((Table *)owner);
      assert(a && a->keys.kind == INTEGER && a->values.kind == (set ? BOOLEAN : INTEGER));
      assert(a->capacity == 1024 && !a->depths && a->used <= 896);
      for (int i = 0; i < N; i += 2) change(f, &root, number(first + i), number(0), 1);
      assert(tree_size(root) == N / 2 && seq_index(f->counts, root));
      const Rank *order = tree_order(root);
      for (int i = 0; i < N; ++i) {
        Slot k = number(first + i);
        assert(get_tree(f, &root, 0, k, 32, &v) == 1 && v.word == i % 2);
        if (!(i % 2)) continue;
        assert(project(v, 0).word == (set ? 1 : -k.word));
        assert(ordered_field(root, order[i / 2], 0).word == k.word);
        change(f, &root, k, set ? project(v, 0) : k, 0);
        assert(tree_order(root) == order);
        assert(ordered_field(root, order[i / 2], 1).word == (set ? 1 : k.word));
      }
      for (int i = 1; i < N; i += 2) change(f, &root, number(first + i), number(0), 1);
      assert(!tree_size(root) && prepare_order(NULL, root) && !sorted_buckets((Table *)owner));
    }
    release(f, &root);
  }
}

static void flat_owners(Frame *f) {
  Slot root = {0}, key = text(f, "key"), value = text(f, "value");
  change(f, &root, key, value, 0);
  Header *owner = root.owner;
  for (int i = 0; i < 2048; ++i) {
    char buf[16];
    snprintf(buf, sizeof buf, "%d", i);
    Slot k = text(f, buf);
    change(f, &root, k, value, 0);
    assert(k.owner->strong == 2);
    release(f, &k);
  }
  assert(flat_of((Table *)owner)->keys.kind == TEXT && value.owner->strong == 2050);
  Slot equal = text(f, "key");
  change(f, &root, equal, key, 0);
  assert(root.owner == owner && key.owner->strong == 3 && equal.owner->strong == 1);
  assert(value.owner->strong == 2049);
  change(f, &root, equal, key, 1);
  assert(key.owner->strong == 1);
  Slot snapshot = retain(f, root);
  change(f, &root, key, value, 0);
  Table *t = (Table *)snapshot.owner;
  Header *base = flat_base(t);
  assert(base && !flat_of((Table *)root.owner));
  size_t before = f->counts->alloc_count;
  for (int i = 0; i < 128; ++i) {
    Slot fork;
    assert(edit_tree(f, snapshot, 1, key, number(i), 0, &fork) == 1);
    assert(flat_base(t) == base && tree_size(fork) == 2049 && !flat_of((Table *)fork.owner));
    release(f, &fork);
    change(f, &root, key, number(i), 0);
    assert(!flat_of((Table *)root.owner));
  }
  assert(f->counts->alloc_count - before < 128 * 16);
  assert(tree_size(snapshot) == 2048 && tree_size(root) == 2049);
  release(f, &root);
  change(f, &snapshot, key, value, 0);
  assert(!flat_of((Table *)snapshot.owner));
  release(f, &snapshot);
  assert(key.owner->strong == 1 && value.owner->strong == 1);
  release(f, &key);
  release(f, &equal);
  release(f, &value);
}

static void flat_depths(Frame *f) {
  Slot root = {0}, out;
  Header h[] = {{.strong = 1, .depth = 1}, {.strong = 1, .depth = 65},
                {.strong = 1, .depth = 4096}, {.strong = 1, .depth = SHIKI_VALUE_DEPTH - 1},
                {.strong = 1, .depth = SHIKI_VALUE_DEPTH}};
  change(f, &root, number(-1), number(0), 0);
  for (int i = 0; i < 4; ++i) {
    Slot v = {.kind = ARRAY, .owner = &h[i]};
    change(f, &root, number(i), v, 0);
    change(f, &root, number(i + 4), v, 0);
    assert(depth(root) == h[i].depth);
  }
  Slot limit = {.kind = ARRAY, .owner = &h[4]};
  assert(edit_tree(f, root, 1, number(3), limit, 0, &out) == -1 && h[4].strong == 1);
  for (int i = 3; i >= 0; --i) {
    change(f, &root, number(i), number(0), 1);
    assert(depth(root) == h[i].depth && h[i].strong == 2);
    change(f, &root, number(i + 4), number(0), 0);
    assert(depth(root) == (i ? h[i - 1].depth : 0) && h[i].strong == 1);
  }
  release(f, &root);
}

static void nan_keys(Frame *f) {
  Slot raw = {.kind = FLOAT64, .word = INT64_C(0x7ff0000000000042)};
  Slot sum = {.kind = FLOAT64, .word = rt_number(f->counts, 66, raw.word, 0, 0, NULL, 0)};
  assert(sum.word == INT64_C(0x7ff8000000000000));
  uint64_t a, b;
  assert(hash_key(NULL, &raw, &a) && hash_key(NULL, &sum, &b) && a == b);
  for (int set = 0; set <= 1; ++set) {
    Slot root = {0}, v, value = set ? (Slot){.kind = BOOLEAN, .word = 1} : number(42);
    change(f, &root, raw, value, 0);
    change(f, &root, sum, value, 0);
    raw.word ^= INT64_MIN;
    assert(tree_size(root) == 1 && get_tree(f, &root, 0, raw, 32, &v) == 1 && v.word);
    assert(project(v, 0).word == value.word);
    release(f, &v);
    change(f, &root, raw, number(0), 1);
    assert(!tree_size(root));
    release(f, &root);
  }
}

// A captured immediate and an Option built on a tape can meet in one set.
static uint64_t option_key(Frame *f, int some, double value) {
  Slot root = {0}, immediate, boxed, x = ad_real(value);
  if (some) change(f, &root, number(1), x, 0);
  assert(get_tree(f, &root, 0, number(1), 32, &immediate) == 1);
  assert(immediate.kind == (some ? INLINE : TAG));
  if (some) {
    x.inner = 42;
    if (isnan(value)) x.word = INT64_C(0x7ff8000000000042);
    change(f, &root, number(1), x, 0);
  }
  assert(get_tree(f, &root, 0, number(1), 6, &boxed) == 1);
  assert(boxed.kind == VARIANT && (!some || project(boxed, 0).inner == 42));
  int64_t cmp;
  assert(depth(immediate) == depth(boxed));
  assert(value_compare(f->counts, immediate, boxed, 1, &cmp) && !cmp);
  assert(value_compare(f->counts, boxed, immediate, 1, &cmp) && !cmp);
  uint64_t a, b;
  assert(hash_key(f->counts, &immediate, &a) && hash_key(f->counts, &boxed, &b) && a == b);
  // Deep keys may exhaust the budget just before the payload.
  for (size_t n = 1; n <= 2; ++n) {
    for (int checked = 0; checked <= 1; ++checked) {
      int nested = 0;
      size_t left = n, right = n;
      assert(key_hash(immediate, &left, checked ? &nested : NULL) ==
             key_hash(boxed, &right, checked ? &nested : NULL));
      assert(left == right && !nested);
    }
  }
  release(f, &boxed);
  release(f, &root);
  return a;
}

static void flat_tracking(Frame *f) {
  Slot root = {0}, v;
  Slot real = {.kind = FLOAT64}, tracked = {.kind = FLOAT64, .inner = 17, .word = INT64_MIN};
  // Widening a mixed value column must also disable integer-only gather.
  Site site = {.dst = 0};
  change(f, &root, number(0), number(1), 0);
  change(f, &root, number(1), tracked, 0);
  assert(seq_tree(f, &site, root, 1) == 1);
  assert(logical_field(f->slots[0], 1).inner == tracked.inner);
  release(f, &f->slots[0]);
  release(f, &root);
  change(f, &root, real, real, 0);
  assert(prepare_order(NULL, root));
  change(f, &root, real, tracked, 0);
  assert(project(root, 3).inner == 17);
  change(f, &root, tracked, tracked, 0);
  Flat *a = flat_of((Table *)root.owner);
  assert(a->keys.kind == FLAT_SLOT && a->values.kind == FLAT_SLOT);
  Slot nan = {.kind = FLOAT64, .word = INT64_C(0x7ff8000000000001)};
  change(f, &root, nan, real, 0);
  nan.word++;
  change(f, &root, nan, tracked, 0);
  Slot snap = retain(f, root);
  change(f, &root, nan, tracked, 0);
  for (int j = 0; j < 2; ++j) {
    Slot r = j ? root : snap;
    assert(prepare_order(NULL, r) && tree_size(r) == 3);
    assert(project(project(r, 4), 2).inner == 17 && project(r, 2).word == 0);
    assert(project(project(r, 5), 2).word == nan.word - 1);
    assert(get_tree(f, &r, 0, nan, 6, &v) == 1 && project(v, 0).inner == 17);
    release(f, &v);
  }
  release(f, &snap);
  release(f, &root);
}

static void persistent_maps(Frame *f) {
  enum { N = 20000 };
  Counts before = *f->counts;
  Slot root = {0}, v;
  for (int i = 0; i < N; ++i) {
    Slot snap = retain(f, root);
    Header *h = allocate(f, 1, sizeof(Slot));
    assert(h);
    h->len = h->depth = 1;
    h->fields[0] = number(-i);
    Slot value = {.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 1};
    change(f, &root, number(i), value, 0);
    release(f, &value);
    assert(!!flat_of((Table *)root.owner) == (i == 0));
    assert(tree_size(snap) == (size_t)i && tree_size(root) == (size_t)i + 1);
    assert(get_tree(f, &snap, 0, number(i), 33, &v) == 1 && !v.owner);
    if (i) {
      assert(get_tree(f, &snap, 0, number(i-1), 33, &v) == 1 && v.owner);
      assert(logical_field(project(v, 0), 0).word == 1-i);
      release(f, &v);
    }
    release(f, &snap);
  }
  // Bound work instead of wall time. A full copy retains ~200M payloads.
  assert(f->counts->retain_count - before.retain_count < 128 * N);
  assert(f->counts->alloc_count - before.alloc_count < 8 * N);
  for (int i = 0; i < N; ++i) {
    assert(get_tree(f, &root, 0, number(i), 33, &v) == 1 && v.owner);
    assert(logical_field(project(v, 0), 0).word == -i);
    release(f, &v);
  }
  size_t allocs = f->counts->alloc_count;
  for (int i = 0; i < N; ++i) change(f, &root, number(i), number(i), 0);
  assert(!depth(root) && f->counts->alloc_count == allocs);
  for (int i = 1; i < N; ++i) change(f, &root, number(i), number(0), 1);
  Hamt *only = (Hamt *)((Table *)root.owner)->trie.owner;
  assert(tree_size(root) == 1 && only && !only->bitmap);
  assert(get_tree(f, &root, 0, number(0), 32, &v) == 1 && v.word);
  change(f, &root, number(0), number(0), 1);
  assert(!tree_size(root) && !((Table *)root.owner)->trie.owner);
  change(f, &root, number(1), number(2), 0);
  assert(!flat_of((Table *)root.owner) && ((Table *)root.owner)->trie.owner);
  release(f, &root);
  size_t allocated = f->counts->alloc_count - before.alloc_count;
  assert(allocated == f->counts->free_count - before.free_count);
  assert(allocated + f->counts->retain_count - before.retain_count ==
         f->counts->release_count - before.release_count);
}

static void map_collisions(Frame *f) {
  // These arrays differ beyond the structural hash budget. They still
  // compare distinctly, and key depth never contributes to map depth.
  int64_t words[3][65] = {{0}};
  Header owners[3] = {0};
  Slot keys[3], root = {0}, v;
  uint64_t hashes[3];
  for (int i = 0; i < 3; ++i) {
    words[i][64] = 2-i;
    static Desc ints = {.storage = int_lanes, .stride = 8};
    owners[i] = (Header){.strong = 1, .depth = SHIKI_VALUE_DEPTH, .desc = &ints};
    keys[i] = (Slot){.kind = ARRAY, .owner = &owners[i], .ptr = words[i], .u.len = 65};
    assert(hash_key(NULL, &keys[i], &hashes[i]) && hashes[i] == hashes[0]);
    change(f, &root, keys[i], number(i), 0);
  }
  Slot endpoint;
  assert(extreme_entry(f, root, 1, &endpoint) && project(endpoint, 3).word == 2);
  release(f, &endpoint);
  assert(tree_size(root) == 3 && !depth(root) && prepare_order(NULL, root));
  const Rank *order = tree_order(root);
  Slot snap = retain(f, root);
  change(f, &root, keys[1], number(99), 0);
  assert(tree_order(snap) == order && prepare_order(NULL, root));
  assert(project(root, 3).word == 99);
  Slot branch = retain(f, root);
  change(f, &root, keys[1], number(99), 0);
  assert(tree_order(branch) == tree_order(root)); // HAMT ranks survive path copies.
  release(f, &branch);
  assert(project(snap, 3).word == 1);
  change(f, &root, keys[0], number(0), 1);
  assert(!sorted_buckets((Table *)root.owner) && tree_size(root) == 2);
  assert(extreme_entry(f, root, 0, &endpoint) && project(endpoint, 3).word == 99);
  release(f, &endpoint);
  assert(get_tree(f, &root, 0, keys[0], 32, &v) == 1 && !v.word);
  assert(get_tree(f, &root, 0, keys[1], 32, &v) == 1 && project(v, 0).word == 99);
  assert(get_tree(f, &snap, 0, keys[0], 32, &v) == 1 && v.word);
  assert(prepare_order(NULL, root) && project(project(root, 4), 3).word == 2);
  change(f, &root, keys[0], number(77), 0);
  assert(!sorted_buckets((Table *)root.owner) && prepare_order(NULL, root));
  assert(project(project(root, 5), 3).word == 77);
  release(f, &snap);
  release(f, &root);
  for (int i = 0; i < 3; ++i) assert(owners[i].strong == 1);
}

static void map_views(Frame *f) {
  Slot root = {0}, v, copy;
  Header a = {.depth = SHIKI_VALUE_DEPTH - 1, .strong = 1};
  Header b = {.depth = 7, .strong = 1};
  Slot deep = {.kind = ARRAY, .owner = &a}, shallow = {.kind = ARRAY, .owner = &b};
  for (int i = 0; i < 7; ++i) change(f, &root, number(i), number(i), 0);
  change(f, &root, number(1), deep, 0);
  change(f, &root, number(4), deep, 0);
  change(f, &root, number(6), shallow, 0);
  assert(prepare_order(NULL, root));
  assert(edit_tree(f, root, 0, number(1), number(11), 0, &copy) == 1);
  assert(copy.owner != root.owner && prepare_order(NULL, copy));
  assert(project(copy, 2).word == project(root, 2).word);
  assert(depth(copy) == a.depth);
  change(f, &copy, number(4), number(0), 1);
  assert(depth(copy) == b.depth && depth(root) == a.depth);
  change(f, &copy, number(6), number(0), 1);
  assert(!depth(copy));
  release(f, &copy);
  Slot right = project(root, 5);
  Header map = {.desc = &(Desc){.name = "@WgMap"}, .fields = &right};
  Slot m = {.kind = RECORD, .u.len = 1, .owner = &map};
  assert(logical_field(m, 0).word == 4 && logical_field(m, 4).word == 6);
  assert(edit_tree(f, right, 1, number(4), number(44), 0, &copy) == 1);
  assert(tree_size(copy) == 3 && depth(copy) == b.depth);
  assert(get_tree(f, &copy, 0, number(3), 32, &v) == 1 && !v.word);
  assert(get_tree(f, &copy, 0, number(4), 32, &v) == 1 && project(v, 0).word == 44);
  release(f, &copy);
  Slot borrowed = root;
  borrowed.borrowed = 1;
  assert(edit_tree(f, borrowed, 1, number(7), number(7), 0, &copy) == 1);
  assert(copy.owner != root.owner && tree_size(copy) == 8 && tree_size(root) == 7);
  release(f, &copy);
  release(f, &root);
  assert(a.strong == 1 && b.strong == 1);
}

#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
#include <pthread.h>

// Readers racing to branch from a wrapped ring must see the same tree.
static void *deque_worker(void *arg) {
  Frame f = {0};
  Slot ring = *(Slot *)arg, tree;
  assert(braun_snapshot(&f, ring, &tree));
  for (int i = 0; i < 1024; ++i) assert(deque_at(tree, i).word == i);
  release(&f, &ring);
  return tree.owner; // The parent still pins the ring.
}

static void parallel_deques(void) {
  Frame f = {0};
  Header *h = allocate(&f, 1025, sizeof(Slot));
  assert(h);
  h->len = 1025;
  Slot ring = {.kind = ARRAY, .owner = h, .ptr = h->fields, .word = 91, .u.len = 1024};
  for (int i = 0; i < 1024; ++i) h->fields[(91 + i) % 1024] = number(i);
  Slot pins[4];
  pthread_t threads[4];
  start_workers();
  for (int i = 0; i < 4; ++i) {
    pins[i] = retain(&f, ring);
    assert(!pthread_create(&threads[i], NULL, deque_worker, &pins[i]));
  }
  for (int i = 0; i < 4; ++i) {
    void *root;
    assert(!pthread_join(threads[i], &root));
    assert(root == h->fields[1024].owner);
  }
  assert(unique(h) && unique(h->fields[1024].owner));
  release(&f, &ring);
}

static void *map_worker(void *arg) {
  Frame local = {0};
  Slot root = *(Slot *)arg;
  check_ends(&local, root, 0, 1023);
  assert(prepare_order(NULL, root));
  for (int i = 0; i < 1024; ++i) change(&local, &root, number(i), number(-i), 0);
  assert(prepare_order(NULL, root) && project(root, 3).word == -512);
  for (int i = 0; i < 512; ++i) change(&local, &root, number(i), number(0), 1);
  assert(prepare_order(NULL, root) && project(root, 3).word == -768);
  release(&local, &root);
  return NULL;
}

static void parallel_maps(void) {
  Frame local = {0};
  Slot root = {0}, pins[4];
  pthread_t threads[4];
  for (int i = 0; i < 1024; ++i) change(&local, &root, number(i), number(i), 0);
  for (int i = 0; i < 4; ++i) {
    pins[i] = retain(&local, root);
    start_workers();
    assert(!pthread_create(&threads[i], NULL, map_worker, &pins[i]));
  }
  for (int i = 0; i < 4; ++i) assert(!pthread_join(threads[i], NULL));
  assert(project(root, 3).word == 512 && unique(root.owner));
  release(&local, &root);
}
#endif

static void maps(Frame *f) {
  Slot root = {0}, v;
  for (int i = 2047; i >= 0; --i) change(f, &root, number(i), number(-i), 0);
  assert(tree_size(root) == 2048 && !depth(root));
  Header *owner = root.owner;
  assert(prepare_order(NULL, root));
  assert(project(root, 2).word == 1024);
  assert(project(project(root, 4), 2).word == 512);
  assert(project(project(root, 5), 2).word == 1536);
  Slot snap = retain(f, root);
  change(f, &root, number(5), number(33), 0);
  assert(root.owner != owner && snap.owner == owner);
  assert(get_tree(f, &snap, 0, number(5), 32, &v) && project(v, 0).word == -5);
  owner = root.owner;
  for (int i = 0; i < 2048; i += 2) change(f, &root, number(i), number(0), 1);
  for (int i = 0; i < 2048; ++i) {
    assert(get_tree(f, &root, 0, number(i), 32, &v));
    assert(v.word == (i & 1));
    change(f, &root, number(i), number(-i), 0);
  }
  assert(root.owner == owner && prepare_order(NULL, root));
  Header a = {.desc = &(Desc){.name = "@WgMap"}, .fields = &root};
  Header b = {.desc = &(Desc){.name = "@WgMap"}, .fields = &snap};
  Slot m = {.kind = RECORD, .u.len = 1, .owner = &a};
  Slot n = {.kind = RECORD, .u.len = 1, .owner = &b};
  int64_t cmp;
  assert(value_compare(NULL, m, n, 0, &cmp) && !cmp);
  assert(value_compare(NULL, m, n, 1, &cmp) && !cmp);
  uint64_t x, y;
  assert(hash_key(NULL, &m, &x) && hash_key(NULL, &n, &y) && x == y);
  // The two logical maps also represent one composite key, even though
  // one has a flat table and the other has a trie.
  a.strong = b.strong = 1;
  Slot outer = {0};
  change(f, &outer, n, number(1), 0);
  change(f, &outer, m, number(2), 0);
  assert(tree_size(outer) == 1 && get_tree(f, &outer, 0, n, 32, &v) == 1);
  assert(project(v, 0).word == 2);
  release(f, &outer);
  assert(a.strong == 1 && b.strong == 1);
  for (int i = 0; i < 2048; ++i) {
    assert(logical_field(m, 2*i).word == i);
    assert(logical_field(m, 2*i+1).word == -i);
  }
  Header near = {.depth = SHIKI_VALUE_DEPTH, .strong = 1};
  Slot deep = {.kind = ARRAY, .owner = &near};
  assert(edit_tree(f, root, 1, number(3), deep, 0, &v) == -1);
  --near.depth;
  change(f, &root, number(3), deep, 0);
  assert(depth(root) == SHIKI_VALUE_DEPTH - 1);
  change(f, &root, number(3), number(0), 0);
  assert(!depth(root) && near.strong == 1);
  release(f, &root);
  release(f, &snap);

  int64_t packed[] = {5, 7};
  Slot slots[] = {number(5), number(7)};
  Header packed_owner = {.desc = &(Desc){.storage = int_lanes, .stride = 8}, .strong = 1};
  Header plain_owner = {.strong = 1};
  Slot p = {.kind = ARRAY, .owner = &packed_owner, .ptr = packed, .u.len = 2};
  Slot q = {.kind = ARRAY, .owner = &plain_owner, .ptr = slots, .u.len = 2};
  change(f, &root, p, number(99), 0);
  assert(get_tree(f, &root, 0, q, 32, &v) && project(v, 0).word == 99);
  release(f, &root);
  assert(packed_owner.strong == 1);
  Slot real = {.kind = FLOAT64, .word = INT64_C(0x7ff8000000000001)};
  change(f, &root, real, number(1), 0);
  real.word++;
  change(f, &root, real, number(2), 0);
  assert(tree_size(root) == 1 && get_tree(f, &root, 0, real, 32, &v) && project(v, 0).word == 2);
  real.word = 0;
  change(f, &root, real, number(3), 0);
  real.word = INT64_MIN;
  change(f, &root, real, number(4), 0);
  assert(tree_size(root) == 3 && prepare_order(NULL, root));
  assert(project(project(root, 4), 2).word == INT64_MIN);
  release(f, &root);
}

static void text_views(Context *ctx, Frame *f) {
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s);
  s->n = 3;
  s->dst = 3;
  s->ids[1] = 1;
  s->ids[2] = 2;
  Slot *r = f->slots;
  r[0] = text(f, "abc式🙂end");
  assert(char_offset(r[0], 3) == 3 && buffer(r[0].owner)->ascii_prefix == 3);
  assert(char_offset(r[0], 5) == 10 && char_offset(r[0], 9) == -1);
  r[1] = number(3);
  r[2] = number(10);
  assert(!shiki_rt_value(ctx, f, s, 46));
  assert(r[0].owner == r[3].owner && r[3].u.len == 7);
  release(f, &r[0]);
  assert(char_offset(r[3], 2) == 7 && !memcmp(r[3].ptr, "式🙂", 7));
  r[0] = take(&r[3]);
  r[1] = r[2] = number(7);
  assert(!shiki_rt_value(ctx, f, s, 46));
  assert(!r[3].u.len && char_offset(r[3], 0) == 0);
  release(f, &r[3]);
  release(f, &r[0]);
  free(s);
}

static double slot_f64(Slot v) {
  double x;
  memcpy(&x, &v.word, sizeof x);
  return x;
}

// Issue #611. The entry points without a Site do what operations 11, 15 and
// 42 do: result, source, reference counts and Counts.
static void dedicated_projections(Context *ctx, Frame *f) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 4 * sizeof(U));
  assert(s && f->counts);
  for (int last = 0; last < 2; ++last) {
    for (int shared = 0; shared < 2; ++shared) {
      Counts seen[2];
      for (int direct = 0; direct < 2; ++direct) {
        Counts before = *f->counts;
        // A record {name, count} built by operation 5.
        r[0] = text(f, "projected field, longer than a short text");
        r[1] = number(7);
        s->n = 2;
        s->dst = 2;
        s->imm = 0;
        s->ids[0] = 0;
        s->ids[1] = 1;
        assert(!shiki_rt_value(ctx, f, s, RECORD));
        Header *name = r[0].owner;
        release(f, &r[0]);
        if (shared) r[1] = retain(f, r[2]);
        size_t base = f->counts->opcode_count;
        if (direct) {
          shiki_rt_project(f, &r[3], (const Slot *)r[2].ptr, last ? &r[2] : NULL);
          assert(f->counts->opcode_count == base);
        } else {
          s->n = 1;
          s->dst = 3;
          s->ids[0] = 2;
          s->ids[1] = last; // The move mask follows the only operand.
          assert(!shiki_rt_value(ctx, f, s, last ? 128 | 11 : 11));
          assert(f->counts->opcode_count == base + 1);
        }
        assert(r[3].kind == TEXT && r[3].owner == name && !r[3].borrowed);
        assert((!r[2].owner) == last);
        // The projected value outlives its aggregate.
        assert(name->strong == (size_t)(last && !shared ? 1 : 2));
        if (shared) release(f, &r[1]);
        release(f, &r[2]);
        assert(name->strong == 1 && !memcmp(r[3].ptr, "projected field", 15));
        release(f, &r[3]);
        memset(&r[1], 0, sizeof(Slot));
        seen[direct] = *f->counts;
        seen[direct].alloc_count -= before.alloc_count;
        seen[direct].free_count -= before.free_count;
        seen[direct].retain_count -= before.retain_count;
        seen[direct].release_count -= before.release_count;
      }
      assert(seen[0].alloc_count == 2 && seen[0].free_count == 2);
      assert(seen[1].alloc_count == 2 && seen[1].free_count == 2);
      assert(seen[0].retain_count == seen[1].retain_count);
      assert(seen[0].release_count == seen[1].release_count);
    }
  }
  // Issue #606 keeps the children of a record or an environment inside the
  // block of its header, while an array of Slots has a block of its own. The
  // address in `ptr` serves both, also for a view and as the last owner.
  static const U kinds[] = {RECORD, ENV, ARRAY};
  for (size_t k = 0; k < 3; ++k) {
    for (int view = 0; view < (kinds[k] == ARRAY ? 2 : 1); ++view) {
      r[0] = text(f, "first");
      r[1] = text(f, "second child, longer than a short text");
      s->n = 2;
      s->dst = 2;
      s->imm = 0;
      s->ids[0] = 0;
      s->ids[1] = 1;
      assert(!shiki_rt_value(ctx, f, s, kinds[k]));
      Header *h = r[2].owner, *child = r[1].owner;
      release(f, &r[0]);
      release(f, &r[1]);
      assert(sizeof(Header) == 40 && r[2].ptr == h->fields && h->len == 2);
      if (kinds[k] == ARRAY)
        assert(h->layout == PAYLOAD_SEPARATE && description(h)->stride == sizeof(Slot));
      else
        assert(h->layout == PAYLOAD_INLINE && (char *)h->fields == (char *)h + sizeof(FixedObject));
      if (view) {
        r[2].ptr = h->fields + 1;
        r[2].u.len = 1;
      }
      // A reused destination holds the bits of an earlier scalar (#609).
      memset(&r[3], 0xa5, sizeof(Slot));
      r[3].owner = NULL;
      const Slot *src = (const Slot *)r[2].ptr + !view;
      Slot whole = *src;
      size_t freed = f->counts->free_count;
      shiki_rt_project(f, &r[3], src, &r[2]);
      // The aggregate and its other child.
      assert(f->counts->free_count == freed + 2 && !r[2].owner);
      assert(r[3].word == whole.word && r[3].kind == TEXT && !r[3].borrowed &&
             r[3].inner == whole.inner && r[3].owner == child &&
             r[3].ptr == whole.ptr && r[3].u.len == whole.u.len);
      assert(child->strong == 1 && !memcmp(r[3].ptr, "second child", 12));
      release(f, &r[3]);
    }
  }
  // A borrowed aggregate is cleared, not released.
  r[0] = text(f, "x");
  r[1] = r[0];
  r[1].borrowed = 1;
  shiki_rt_project(f, &r[2], &r[1], &r[1]);
  assert(!r[1].owner && !r[2].borrowed && r[0].owner->strong == 2);
  release(f, &r[2]);
  release(f, &r[0]);
  // A NUL byte is ordinary content: the length alone ends a String.
#define WORD(s) {s, sizeof(s) - 1}
  static const struct {
    const char *s;
    size_t n;
  } words[] = {WORD(""),     WORD("a"),     WORD("b"),     WORD("ab"),
               WORD("雪"),   WORD("雪月"),  WORD("\0"),    WORD("\0\0"),
               WORD("a\0"),  WORD("a\0b"),  WORD("a\0c"),  WORD("\0a")};
#undef WORD
  enum { WORDS = sizeof words / sizeof *words };
  for (size_t i = 0; i < WORDS; ++i) {
    for (size_t j = 0; j < WORDS; ++j) {
      r[0] = bytes(f, words[i].s, words[i].n);
      r[1] = bytes(f, words[j].s, words[j].n);
      s->n = 2;
      s->dst = 2;
      s->ids[0] = 0;
      s->ids[1] = 1;
      assert(!shiki_rt_value(ctx, f, s, 42));
      assert(shiki_rt_text_eq(&r[0], &r[1]) == r[2].word && r[2].word == (i == j));
      assert(shiki_rt_text_eq(&r[0], &r[0]) == 1);
      release(f, &r[0]);
      release(f, &r[1]);
    }
  }
  // An empty view may have no address at all.
  Slot none = {.kind = TEXT};
  assert(shiki_rt_text_eq(&none, &none) == 1);
  free(s);
  memset(r, 0, 4 * sizeof(Slot));
}

// #1185: a checked view retains its owner, not the beginning of the
// allocation. An invalid Int never publishes a partially narrowed result.
static void checked_array(Frame *f) {
  Context ctx = {.depth = 1, .limit = DEPTH};
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + sizeof(U));
  assert(s);
  s->dst = 1;
  s->n = 1;
  Slot owner = bytes(f, "x\0\xffy", 4);
  r[0] = borrow_slot(owner);
  r[0].kind = BYTE_ARRAY;
  r[0].ptr = (const char *)owner.ptr + 1;
  r[0].u.len = 2;
  size_t copied = f->counts->copy_bytes;
  assert(!shiki_rt_simd(&ctx, f, s, 0x1132));
  assert(r[1].kind == NICHE_OK && r[1].inner == RECORD && depth(r[1]) == 2);
  Slot raw = project(project(r[1], 0), 0);
  assert(raw.kind == OCTETS && raw.owner == owner.owner && raw.ptr == r[0].ptr);
  assert(raw.u.len == 2 && !unique(owner.owner) && f->counts->copy_bytes == copied);
  release(f, &r[1]);
  assert(unique(owner.owner));
  ctx.depth = DEPTH;
  assert(shiki_rt_simd(&ctx, f, s, 0x1132) == SIMD_FALLBACK);
  ctx.depth = 1;
  ctx.limit = 0;
  assert(shiki_rt_simd(&ctx, f, s, 0x1132) == SIMD_FALLBACK);
  ctx.limit = DEPTH;
  release(f, &owner);

  r[0] = (Slot){.kind = ARRAY, .u.len = 1}; // Unpacked storage.
  assert(shiki_rt_simd(&ctx, f, s, 0x1132) == SIMD_FALLBACK);
  Header *h = allocate(f, 1027, 8);
  assert(h);
  h->desc->storage = int_lanes;
  int64_t *words = (int64_t *)h->fields;
  words[0] = -1;
  words[1025] = 255;
  words[1026] = 256;
  r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = words + 1, .u.len = 1025};
  assert(!shiki_rt_simd(&ctx, f, s, 0x1132));
  raw = project(project(r[1], 0), 0);
  assert(raw.kind == OCTETS && raw.u.len == 1025 && raw.owner != h);
  assert(!((const unsigned char *)raw.ptr)[0] && ((const unsigned char *)raw.ptr)[1024] == 255);
  assert(f->counts->copy_bytes == copied + 1025);
  release(f, &r[1]);
  int64_t invalid[] = {-1, 256, INT64_MIN, INT64_MAX};
  for (size_t i = 0; i < 4; ++i) {
    words[1025] = invalid[i];
    assert(shiki_rt_simd(&ctx, f, s, 0x1132) == SIMD_FALLBACK);
    assert(!r[1].owner && unique(h) && words[1025] == invalid[i]);
  }
  release(f, &r[0]);
  free(s);
}

static void packed_simd(Context *ctx, Frame *f) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s);
  s->dst = 3;
  s->n = 2;
  s->ids[1] = 1;
  s->ids[2] = 2;
  // One full chunk plus one tail element, starting inside an allocation.
  for (U k = 0; k < 4; k++) {
    Storage desc = k == 0 ? int_lanes : k == 1 ? bool_lanes :
                       k == 2 ? narrow_lanes : wide_lanes;
    size_t width = k == 1 ? 1 : k == 2 ? 4 : 8;
    Header *h = allocate(f, 66, width);
    assert(h);
    h->desc->storage = desc;
    h->depth = 1;
    for (size_t i = 0; i < 66; i++) {
      if (k < 2) write_integer(h, i, k ? i % 2 : i);
      else write_real(h, i, simd_bits(i == 1 ? -0.0 : i == 2 ? INFINITY :
                                       i == 3 ? NAN : (double)i));
    }
    r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = (char *)h->fields + width, .u.len = 65};
    r[1] = retain(f, r[0]);
    U code = k == 0 ? SIMD_ADD * 4 + SIMD_INT :
             k == 1 ? SIMD_AND * 4 : SIMD_ADD * 4 + SIMD_F64;
    assert(!shiki_rt_simd(ctx, f, s, code));
    assert(lane_width(r[3]) == (k == 1 ? 1 : 8));
    for (size_t i = 0; i < 65; i++) {
      Slot x = logical_field(r[3], i);
      if (k < 2) assert(x.word == (int64_t)(k ? (i + 1) % 2 : 2 * (i + 1)));
      else if (i == 0) assert(x.word == simd_bits(-0.0));
      else if (i == 1) assert(slot_f64(x) == INFINITY);
      else if (i == 2) assert(isnan(slot_f64(x)));
      else assert(slot_f64(x) == 2.0 * (i + 1));
    }
    release(f, &r[3]);
    r[1].u.len--;
    assert(shiki_rt_simd(ctx, f, s, code) == SIMD_FALLBACK);
    r[1].u.len++;
    if (!k) {
      write_integer(h, 65, INT64_MAX);
      assert(shiki_rt_simd(ctx, f, s, code) == SIMD_FALLBACK);
      assert(!r[3].owner);
    }
    release(f, &r[1]);
    r[1] = (Slot){.kind = INTEGER, .word = 64};
    r[2] = (Slot){.kind = INTEGER, .word = 1};
    s->n = 3;
    assert(!shiki_rt_simd(ctx, f, s, SIMD_LOAD * 4));
    s->n = 2;
    assert(logical_field(r[3], 0).word == logical_field(r[0], 64).word);
    release(f, &r[3]);
    release(f, &r[0]);
  }
  free(s);
}

static void columnar_views(Frame *f) {
  Slot a = {0}, groups = {0}, totals = {0};
  assert(df_array(f, &a, 131, opt_int));
  df_put(a, 63, -5);
  df_put(a, 64, 17);
  df_put(a, 129, -5);
  Slot view = a;
  view.ptr = df_data(a) + 63;
  view.u.len = 67;
  assert(project(logical_field(view, 0), 0).word == -5);
  assert(project(logical_field(view, 1), 0).word == 17);
  assert(!logical_field(view, 2).word);
  assert(df_groups(f, &groups, view, DF_INT));
  Slot keys = project(groups, 0), ids = project(groups, 1);
  assert(keys.u.len == 2 && df_word(keys, 0) == -5 && df_word(keys, 1) == 17);
  assert(df_index(ids, 2) == -1 && df_index(ids, 66) == 0);
  assert(df_totals(f, &totals, DF_INTS, view, ids, 2, DF_SUM));
  assert(df_word(project(totals, 0), 0) == -10);
  release(f, &totals);
  release(f, &groups);
  release(f, &a);
}

// Arrays report the depth of the elements they still hold, whichever of
// them were dropped or replaced, in place or by copying a shared buffer.
static Header leaves[8];
static Slot leaf(Frame *f, U depth) {
  leaves[depth].depth = depth;
  if (!leaves[depth].strong) leaves[depth].strong = 1;
  return retain(f, (Slot){.kind = VARIANT, .owner = &leaves[depth]});
}
static U scan(Slot v) {
  U d = 0;
  for (size_t i = 0; i < v.u.len; ++i)
    if (depth(logical_field(v, i)) > d) d = depth(logical_field(v, i));
  return d + 1;
}
static void array_op(Context *ctx, Frame *f, Site *s, U op) {
  s->n = op == 21 ? 1 : op == 18 ? 2 : 3;
  s->imm = op != 21;
  unsigned char *moves = (unsigned char *)(s->ids + s->n);
  s->ids[0] = 0;
  if (op == 18) s->ids[1] = 2;
  if (op == 17) s->ids[1] = 1, s->ids[2] = 2;
  moves[0] = 1;
  if (s->n > 1) moves[s->n - 1] = 1;
  if (s->n > 2) moves[1] = 0;
  assert(!shiki_rt_value(ctx, f, s, 128 | op));
  // The dispatcher releases an operand that the operation left in place.
  release(f, &f->slots[0]);
  f->slots[0] = take(&f->slots[3]);
}
static void array_range(Context *ctx, Frame *f, Site *s, size_t lo, size_t hi) {
  Slot *xs = &f->slots[0];
  xs->ptr = (const Slot *)xs->ptr + lo;
  xs->u.len = hi - lo;
  array_op(ctx, f, s, 21);
}
// store_at(xs, at, v) and replace(xs, at, x) take the array and borrow r[2].
static void array_simd(Context *ctx, Frame *f, Site *s, size_t at, U op) {
  Header *h = f->slots[0].owner;
  s->n = 3;
  for (U i = 0; i < 3; ++i) s->ids[i] = i;
  f->slots[1] = number((int64_t)at);
  assert(!shiki_rt_simd(ctx, f, s, op * 4) && f->slots[3].owner == h);
  release(f, &f->slots[2]);
  f->slots[0] = take(&f->slots[3]);
}
// A lane store below the known prefix must show in the depth after a pop.
static void simd_depths(Context *ctx, Frame *f, Site *s, U op) {
  Slot *r = f->slots;
  Header *h = allocate(f, 302, sizeof(Slot));
  assert(h);
  h->len = 302;
  h->depth = 8;
  for (size_t i = 0; i < 302; ++i) h->fields[i] = leaf(f, i < 300 ? 1 : 7);
  r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 302};
  array_range(ctx, f, s, 0, 301);
  assert(buffer(h)->text_len == 237 && buffer(h)->ascii_prefix == 1 && depth(r[0]) == 8);
  for (U next = 6; next; next -= 5) { // deeper, then back to 1
    r[2] = leaf(f, next);
    if (op == SIMD_STORE_AT) {
      Header *lane = allocate(f, 1, sizeof(Slot));
      assert(lane);
      lane->len = 1;
      lane->depth = next + 1;
      lane->fields[0] = take(&r[2]);
      r[2] = (Slot){.kind = ARRAY, .owner = lane, .ptr = lane->fields, .u.len = 1};
    }
    array_simd(ctx, f, s, 0, op);
    if (next == 6) {
      assert(depth(r[0]) == 8);
      array_range(ctx, f, s, 0, 300);
    }
    assert(depth(r[0]) == next + 1 && depth(r[0]) == scan(r[0]));
    if (next == 1) break;
  }
  release(f, &r[0]);
}
// The depth cache uses the text fields of the array's own header. Inline
// records and short texts (#606) held by that array keep theirs.
static void inline_children(Context *ctx, Frame *f, Site *s) {
  Slot *r = f->slots;
  enum { N = 300 };
  Header *h = allocate(f, N, sizeof(Slot));
  assert(h && h->layout == PAYLOAD_SEPARATE);
  h->len = N;
  h->depth = 6;
  for (size_t i = 0; i < N; ++i) {
    if (i % 2 && i < N - 2) {
      h->fields[i] = text(f, "a式");
      continue;
    }
    Header *record = allocate_fixed(f, 1);
    assert(record);
    record->fields[0] = leaf(f, i < N - 2 ? 1 : 4);
    record->len = 1;
    record->depth = i < N - 2 ? 2 : 5;
    h->fields[i] = (Slot){.kind = RECORD, .owner = record, .ptr = record->fields, .u.len = 1};
  }
  r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = N};
  assert(depth(r[0]) == scan(r[0]));
  array_range(ctx, f, s, 0, N - 1);
  assert(depth(r[0]) == 6 && buffer(h)->text_len && buffer(h)->ascii_prefix == 2);
  r[1] = number(0);
  r[2] = retain(f, h->fields[N - 2]); // deeper, below the known prefix
  array_op(ctx, f, s, 17);
  array_range(ctx, f, s, 0, N - 2);
  assert(r[0].owner == h && depth(r[0]) == 6 && depth(r[0]) == scan(r[0]));
  r[1] = number(0);
  r[2] = retain(f, h->fields[2]);
  array_op(ctx, f, s, 17);
  assert(r[0].owner == h && depth(r[0]) == 3 && depth(r[0]) == scan(r[0]));
  for (size_t i = 0; i < r[0].u.len; ++i) {
    Header *child = h->fields[i].owner;
    assert(child->layout == (h->fields[i].kind == TEXT ? PAYLOAD_BYTES : PAYLOAD_INLINE));
    if (h->fields[i].kind == TEXT)
      assert(buffer(child)->text_len == 4 && length(h->fields[i]) == 2);
    else
      assert(child->depth == 2);
  }
  release(f, &r[0]);
}
static void array_depths(Context *ctx, Frame *f) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 4 * sizeof(U));
  assert(s);
  s->dst = 3;
  simd_depths(ctx, f, s, SIMD_STORE_AT);
  simd_depths(ctx, f, s, SIMD_REPLACE);
  inline_children(ctx, f, s);
  uint32_t seed = 1;
#define RANDOM(n) ((seed = seed * 1103515245u + 12345u) >> 16) % (U)(n)
  for (int round = 0; round < 64; ++round) {
    U kinds = 1 + round % 8;
    Slot shared = {0};
    Header *h = allocate(f, 0, sizeof(Slot));
    assert(h);
    h->depth = 1;
    r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
    for (int i = 0; i < 4000; ++i) {
      size_t n = r[0].u.len;
      U op = RANDOM(16), grow = i / 500 % 2 ? 5 : 11;
      if (!n || op < grow) {
        U d = RANDOM(kinds);
        r[2] = leaf(f, RANDOM(4) ? 0 : d);
        array_op(ctx, f, s, 18);
      } else if (op == 15) {
        size_t at = RANDOM(n);
        r[1] = number((int64_t)at);
        r[2] = leaf(f, RANDOM(kinds));
        if (n <= SIMD_LIMIT && (!shared.owner || shared.owner != r[0].owner) && RANDOM(2))
          array_simd(ctx, f, s, at, SIMD_REPLACE);
        else
          array_op(ctx, f, s, 17);
      } else if (op == 14 && RANDOM(16) == 0) {
        size_t lo = RANDOM(n + 1), hi = lo + RANDOM(n - lo + 1);
        array_range(ctx, f, s, lo, hi);
      } else if (op == 13 && RANDOM(16) == 0) {
        release(f, &shared);
        shared = retain(f, r[0]);
      } else {
        array_range(ctx, f, s, 0, n - 1);
      }
      assert(depth(r[0]) == scan(r[0]));
      assert(!shared.owner || depth(shared) == scan(shared));
    }
    release(f, &shared);
    release(f, &r[0]);
  }
#undef RANDOM

  // Count the elements each pop visits: the ones after the known prefix, or
  // all of them when it starts over. Neither a deep element that comes and
  // goes nor a stack of ever deeper elements makes pops linear.
  enum { N = 50000 };
  Header *stairs = calloc(N, sizeof(Header));
  assert(stairs);
  for (int deeper = 0; deeper < 2; ++deeper) {
    r[2] = leaf(f, 1);
    Header *h = allocate(f, 0, sizeof(Slot));
    assert(h);
    h->depth = 1;
    r[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
    array_op(ctx, f, s, 18);
    for (U i = 1; i < N; ++i) {
      stairs[i] = (Header){.strong = 1, .depth = deeper ? i + 1 : 1};
      r[2] = retain(f, (Slot){.kind = VARIANT, .owner = &stairs[i]});
      array_op(ctx, f, s, 18);
    }
    size_t visits = 0;
    for (U i = 0; i < N; ++i) {
      if (!deeper) {
        r[2] = leaf(f, 7);
        array_op(ctx, f, s, 18);
        assert(depth(r[0]) == 8);
      }
      size_t before = buffer(r[0].owner)->text_len, n = r[0].u.len - 1;
      array_range(ctx, f, s, 0, n);
      assert(depth(r[0]) == (deeper ? n : n > 0) + 1);
      size_t known = buffer(r[0].owner)->text_len;
      visits += known < before ? n : n - before;
    }
    assert(visits < (size_t)N * 2000);
    release(f, &r[0]);
  }
  free(stairs);
  free(s);
}

// Force a segment boundary and reuse it under different bindings.
static void effects(Context *ctx, Frame *root) {
  Site *site = calloc(1, sizeof(Site) + 2 * sizeof(U));
  assert(site);
  site->n = 2;
  site->ids[1] = 1;
  site->imm = 42;
  site->dst = 2;
  Site params = {.imm = 20000};
  // A generated indirect call uses a zero move mask for its scratch closure,
  // even if the callee could otherwise borrow its environment.
  Site *call = calloc(1, sizeof(Site) + 2 * sizeof(U));
  Site *entry = calloc(1, sizeof(Site) + 2 * sizeof(U));
  assert(call && entry);
  entry->imm = entry->n = call->n = 1;
  call->ids[0] = 3;
  *(unsigned char *)(entry->ids + 1) = 1;
  for (int pass = 0; pass < 2; pass++) {
    Counts before = *root->counts;
    Evidence outer, inner, mask, forward;
    root->slots[1] = text(root, "outer");
    assert(!shiki_rt_effect(ctx, root, site, &outer, 0));
    Frame *f = shiki_rt_frame(ctx, root, NULL, root->counts, &params);
    assert(f && f->chunk != root->chunk);
    // ADR 0348 handler: two fields share the same captured owner.
    Header *env = allocate(f, 2, sizeof(Slot));
    assert(env);
    env->len = 2;
    env->fields[0] = text(f, "inner");
    env->fields[1] = retain(f, env->fields[0]);
    f->slots[1] = (Slot){.kind = CLOSURE, .owner = env};
    assert(!shiki_rt_effect(ctx, f, site, &inner, 0));
    site->dst = 3;
    assert(!shiki_rt_effect(ctx, f, site, &mask, 1));
    assert(f->slots[3].owner == f->slots[1].owner && f->slots[3].borrowed);
    assert(env->strong == 1 && env->fields[0].owner->strong == 2);
    Frame *clause = shiki_rt_frame(ctx, f, call, root->counts, entry);
    assert(clause && !clause->slots[0].borrowed && env->strong == 2);
    shiki_rt_finish(clause, f, call, NULL, UINT32_MAX, 0);
    assert(env->strong == 1);
    site->dst = 4;
    assert(!shiki_rt_effect(ctx, f, site, &forward, 1));
    assert(f->slots[4].owner == root->slots[1].owner);
    assert(!shiki_rt_effect(ctx, f, site, &forward, 2));
    site->dst = 3;
    assert(!shiki_rt_effect(ctx, f, site, &mask, 2));
    site->dst = 2;
    assert(!shiki_rt_effect(ctx, f, site, &inner, 2));
    shiki_rt_finish(f, root, NULL, NULL, UINT32_MAX, 0);
    assert(!root->chunk->next->effects && !outer.busy);
    assert(!shiki_rt_effect(ctx, root, site, &outer, 2));
    assert(!root->chunk->effects);
    release(root, &root->slots[1]);
    Counts after = *root->counts;
    assert(after.alloc_count - before.alloc_count == 3);
    assert(after.free_count - before.free_count == 3);
    assert(after.retain_count - before.retain_count == 2);
    assert(after.release_count - before.release_count == 5);
  }
  free(call);
  free(entry);
  free(site);
}

// ADR 0398. One record binds a whole group. A clause sees neither its own
// operation nor a sibling, but the clauses of the next record of the group.
static void effect_groups(Context *ctx, Frame *root) {
  Site params = {.imm = 12};
  Frame *f = shiki_rt_frame(ctx, root, NULL, root->counts, &params);
  assert(f);
  Site *site = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(site);
  GroupEvidence outer, inner;
  Evidence other, first, second;
  const char *names[] = {"outer get", "outer put", "inner get", "inner put", "other"};
  for (size_t i = 0; i < 5; i++) f->slots[i + 1] = text(f, names[i]);
  // Slot 0 stands for each body. The operations 7 and 8 are the group.
  site->n = 3;
  site->imm = 7;
  site->dst = 6;
  site->ids[1] = 1;
  site->ids[2] = 2;
  assert(!shiki_rt_effect(ctx, f, site, &outer.e, 3));
  // Generated code reads the operand slots from the site of each handler.
  Site *nested = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(nested);
  memcpy(nested, site, sizeof(Site) + 3 * sizeof(U));
  nested->ids[1] = 3;
  nested->ids[2] = 4;
  nested->dst = 7;
  assert(!shiki_rt_effect(ctx, f, nested, &inner.e, 3));
  Site *single = calloc(1, sizeof(Site) + 2 * sizeof(U));
  assert(single);
  single->n = 2;
  single->imm = 9;
  single->ids[1] = 5;
  single->dst = 8;
  assert(!shiki_rt_effect(ctx, f, single, &other, 0));
  Site *perform = calloc(1, sizeof(Site) + sizeof("unhandled"));
  assert(perform);
  strcpy((char *)perform->ids, "unhandled");
  for (int pass = 0; pass < 2; pass++) {
    for (U k = 0; k < 2; k++) {
      perform->imm = 7 + k;
      perform->dst = 9;
      assert(!shiki_rt_effect(ctx, f, perform, &first, 1));
      assert(f->slots[9].owner == f->slots[3 + k].owner);
      assert(f->slots[9].borrowed && inner.e.busy && !outer.e.busy);
      // The sibling skips the inner record too.
      perform->imm = 8 - k;
      perform->dst = 10;
      assert(!shiki_rt_effect(ctx, f, perform, &second, 1));
      assert(f->slots[10].owner == f->slots[2 - k].owner && outer.e.busy);
      // No third handler. The operations beside the range are not in it.
      for (int64_t op = 6; op <= 10; op++) {
        if (op == 9) continue;
        Evidence none = {0};
        perform->imm = op;
        perform->dst = 11;
        expected_trap = 11;
        assert(shiki_rt_effect(ctx, f, perform, &none, 1));
        assert(!expected_trap && !none.masked && !f->slots[11].owner);
      }
      perform->dst = 10;
      assert(!shiki_rt_effect(ctx, f, perform, &second, 2));
      assert(!outer.e.busy && inner.e.busy);
      perform->dst = 9;
      assert(!shiki_rt_effect(ctx, f, perform, &first, 2));
      assert(!inner.e.busy);
    }
  }
  perform->imm = 9;
  assert(!shiki_rt_effect(ctx, f, perform, &first, 1));
  assert(f->slots[9].owner == f->slots[5].owner && other.busy);
  assert(!shiki_rt_effect(ctx, f, perform, &first, 2));
  assert(!shiki_rt_effect(ctx, f, single, &other, 2));
  assert(!shiki_rt_effect(ctx, f, nested, &inner.e, 2));
  assert(!shiki_rt_effect(ctx, f, site, &outer.e, 2));
  assert(!f->chunk->effects);
  for (size_t i = 1; i <= 5; i++) release(f, &f->slots[i]);
  shiki_rt_finish(f, root, NULL, NULL, UINT32_MAX, 0);
  free(perform);
  free(single);
  free(nested);
  free(site);
}

// ADR 0148. Cell.new builds a private `$Cell` record that counts as one
// value level whatever its payload. Opcodes 256-258 get, set and take its
// only field; replace and update are a take followed by a set.
static void cells(Context *ctx, Frame *f) {
  Slot *r = f->slots;
  Counts before = *f->counts;
  Site *s = calloc(1, sizeof(Site) + 2 * sizeof(U) + sizeof("$Cell"));
  assert(s);
  s->n = 1;
  s->dst = 1;
  strcpy((char *)(s->ids + 1), "$Cell");
  Header *nested = allocate(f, 1, sizeof(Slot));
  assert(nested);
  nested->depth = 7;
  nested->len = 1;
  nested->fields[0] = text(f, "value");
  r[0] = (Slot){.kind = RECORD, .owner = nested, .ptr = nested->fields, .u.len = 1};
  assert(!shiki_rt_value(ctx, f, s, RECORD));
  assert(depth(r[1]) == 1 && r[1].owner->len == 1 && !r[1].owner->tag);
  assert(r[1].owner->layout == PAYLOAD_SEPARATE);
  assert(!r[1].u.len); // No structural children, even while full.
  assert(nested->strong == 2);
  release(f, &r[0]);
  Slot alias = retain(f, r[1]);
  s->ids[0] = 1;
  s->dst = 2;
  assert(!shiki_rt_value(ctx, f, s, 258));
  assert(r[2].owner == nested && nested->strong == 1 && alias.owner->tag);
  // Comparing a full cell with the emptied one must not reach its payload.
  r[0] = text(f, "x");
  s->ids[0] = 0;
  s->dst = 3;
  assert(!shiki_rt_value(ctx, f, s, RECORD));
  release(f, &r[0]);
  int64_t cmp = 1;
  assert(value_compare(NULL, r[3], r[1], 1, &cmp) && !cmp);
  release(f, &r[3]);
  s->ids[0] = 1;
  // A set refills the emptied cell and releases nothing it did not own.
  s->n = 2;
  s->ids[1] = 3;
  r[3] = text(f, "next");
  s->dst = 0;
  assert(!shiki_rt_value(ctx, f, s, 257));
  assert(!alias.owner->tag && depth(alias) == 1);
  release(f, &r[3]);
  s->n = 1;
  s->dst = 3;
  assert(!shiki_rt_value(ctx, f, s, 256));
  assert(r[3].kind == TEXT && r[3].u.len == 4 && r[3].owner->strong == 2);
  release(f, &r[3]);
  release(f, &r[2]);
  release(f, &r[1]);
  release(f, &alias);
  Counts after = *f->counts;
  assert(after.alloc_count - before.alloc_count == 6);
  assert(after.free_count - before.free_count == 6);
  free(s);
}

// The low eleven bits select the same bucket through the last resize.
static void bounded_probes(Frame *f) {
  Slot root = {0}, result;
  int64_t keys[FLAT_PROBES + 1], k = 1;
  for (int i = 0; i <= FLAT_PROBES; ++i) {
    while ((mix_word((uint64_t)k) & 2047) != 2047) ++k;
    keys[i] = k++;
    if (i == FLAT_PROBES) {
      Table *t = (Table *)root.owner;
      assert(flat_of(t) && !flat_base(t));
      assert(flat_empty(flat_of(t), 2047) == SIZE_MAX);
      Slot snapshot = retain(f, root);
      size_t before = f->counts->alloc_count;
      assert(edit_tree(f, root, 1, number(keys[i]), number(0), 1, &result) == 1);
      assert(result.owner == snapshot.owner && !flat_base(t) && before == f->counts->alloc_count);
      release(f, &snapshot);
      release(f, &result);
    }
    change(f, &root, number(keys[i]), number(i), 0);
  }
  assert(!flat_of((Table *)root.owner));
  for (int i = 0; i <= FLAT_PROBES; ++i) {
    assert(get_tree(f, &root, 0, number(keys[i]), 32, &result) == 1);
    assert(result.word && project(result, 0).word == i);
  }
  release(f, &root);
}

static void substring_probes(Frame *f) {
  char data[8192];
  memset(data, 'A', sizeof data);
  memcpy(data + 5, "雪🙂", 7);
  Slot src = bytes(f, data, sizeof data);
  assert(!substring_key(f, src, -1, 3).owner);
  assert(!substring_key(f, src, 7, 6).owner);
  assert(!substring_key(f, src, 0, 8188).owner);
  Slot end = substring_key(f, src, 8187, 8187);
  assert(end.owner == src.owner && !end.u.len);
  release(f, &end);
  Slot root = {0}, out, probe = {0}, got;
  for (int i = 0; i < 2; ++i) {
    int start = i ? 5 : 0;
    size_t before = f->counts->alloc_count;
    Slot part = substring_key(f, src, start, start + 2);
    Slot key = project(part, 0);
    assert(key.owner == src.owner && key.u.len == (i ? 7u : 2u));
    assert(!memcmp(key.ptr, i ? "雪🙂" : "AA", key.u.len));
    assert(buffer(src.owner)->ascii_prefix <= 5);
    assert(get_probed(f, &root, 0, &key, 32, &probe, &got) == 1 && !got.word);
    assert(f->counts->alloc_count == before);
    assert(edit_probed(f, root, 1, key, number(i), 0, &probe, &out) == 1);
    release(f, &root);
    root = take(&out);
    assert(prepare_order(f->counts, root));
    assert(ordered_field(root, tree_order(root)[i], 0).owner != src.owner);
    before = f->counts->alloc_count;
    assert(get_probed(f, &root, 0, &key, 32, &probe, &got) == 1 && got.word);
    assert(edit_probed(f, root, 1, key, number(i+1), 0, &probe, &out) == 1);
    assert(out.owner == root.owner && f->counts->alloc_count == before);
    release(f, &out);
    release(f, &part);
    assert(unique(src.owner));
  }
  release(f, &src);
  release(f, &root);
}

// `xs.push(x)`. The short path for a String and for an option of a word must
// leave the array, its depth and every count as the general path does. A run
// with counters always takes the general one.
static void push_one(Context *ctx, Frame *f, Site *s, Slot item, int move) {
  unsigned char *moves = (unsigned char *)(s->ids + s->n);
  moves[0] = 1;
  moves[1] = (unsigned char)move;
  f->slots[1] = item;
  assert(!shiki_rt_value(ctx, f, s, 18 | 128 | TYPED_VALUE));
  assert(!move || !f->slots[1].owner);
  // The next edge drops an operand that did not move.
  release(f, &f->slots[0]);
  release(f, &f->slots[1]);
  f->slots[0] = take(&f->slots[2]);
}
static void packed_pushes(Context *ctx, Frame *f) {
  enum { N = 90, WORDS = 60 };
  Counts counts = {0}, *saved = f->counts;
  Slot arrays[2][2] = {{{0}}}, kept[2], old[2];
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s);
  *s = (Site){.n = 2, .dst = 2, .imm = 1};
  s->ids[1] = 1;
  for (int general = 0; general < 2; ++general) {
    f->counts = general ? &counts : NULL;
    kept[general] = text(f, "kept by the caller");
    f->slots[0] = (Slot){.kind = ARRAY};
    for (int i = 0; i < N; ++i) {
      char word[16];
      snprintf(word, sizeof word, "w%d", i);
      if (i % 5 == 3) push_one(ctx, f, s, retain(f, kept[general]), 0);
      else if (i % 5 == 4) push_one(ctx, f, s, borrow_slot(kept[general]), 1);
      else push_one(ctx, f, s, i % 7 ? text(f, word) : (Slot){.kind = TEXT, .ptr = "", .u.len = 0}, 1);
      // A second owner forbids the update in place.
      if (i == N / 2) old[general] = retain(f, f->slots[0]);
    }
    assert(old[general].u.len == N / 2 + 1 && old[general].owner->strong == 1);
    arrays[general][0] = take(&f->slots[0]);
    f->slots[0] = (Slot){.kind = ARRAY};
    for (int i = 0; i < WORDS; ++i) {
      Slot some = {.kind = INLINE, .word = 1, .inner = FLOAT64, .ptr = "Some", .u.len = (size_t)i};
      push_one(ctx, f, s, i % 4 ? some : (Slot){.kind = TAG, .ptr = "None"}, i & 1);
    }
    assert(storage(f->slots[0].owner) == OPTIONS);
    // Another enum may share the name None, but not the layout.
    push_one(ctx, f, s, (Slot){.kind = INLINE, .word = 2, .inner = INTEGER, .ptr = "Other", .u.len = 7}, 1);
    assert(storage(f->slots[0].owner) != OPTIONS);
    arrays[general][1] = take(&f->slots[0]);
  }
  assert(kept[0].owner->strong == kept[1].owner->strong);
  assert(kept[0].owner->strong > N / 5);
  for (int k = 0; k < 2; ++k) {
    Slot x = arrays[0][k], y = arrays[1][k];
    assert(x.u.len == y.u.len && x.u.len == (size_t)(k ? WORDS + 1 : N));
    assert(x.owner->len == y.owner->len && x.owner->depth == y.owner->depth);
    for (size_t i = 0; i < x.u.len; ++i) {
      Slot a = array_item(x, i), b = array_item(y, i);
      assert(a.kind == b.kind && a.word == b.word && a.inner == b.inner && a.u.len == b.u.len);
      if (a.kind == TEXT) assert(!memcmp(a.ptr, b.ptr, a.u.len));
      else assert(!strcmp(a.ptr, b.ptr));
    }
  }
  for (int general = 0; general < 2; ++general) {
    f->counts = general ? &counts : NULL;
    release(f, &old[general]);
    release(f, &arrays[general][0]);
    release(f, &arrays[general][1]);
    assert(kept[general].owner->strong == 1);
    release(f, &kept[general]);
  }
  f->counts = saved;
  free(s);
}

// ADR 0480. Short keys cut from a long text share blocks. An append to a key
// and a second table that holds the block must leave the other keys alone, and
// a removed row must be ready for a new key.
static void packed_keys(Context *ctx, Frame *f) {
  enum { N = 400 };
  char data[8192], want[N][8];
  for (size_t i = 0; i < sizeof data; ++i) data[i] = (char)('a' + i * i / 7 % 26);
  Slot src = bytes(f, data, sizeof data), one = number(1);
  Header *h = allocate_fixed(f, 1);
  assert(h);
  h->desc->name = "WgMap";
  h->len = 1;
  h->depth = 1;
  Slot map = {.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1}, out;
  h->fields[0] = (Slot){0};
  size_t blocks = 0;
  Slot last = {0};
  for (int i = 0; i < N; ++i) {
    memcpy(data, "00000", 5);
    for (int d = 4, v = i; v; v /= 10) data[d--] = (char)('0' + v % 10);
    memcpy(((char *)src.owner->fields) + 5 * i, data, 5);
    memcpy(want[i], data, 5);
    Slot key = {.kind = TEXT, .owner = src.owner, .ptr = (char *)src.owner->fields + 5 * i, .u.len = 5};
    assert(text_detached(key));
    assert(edit_collection(f, &map, 1, &key, &one, 6, NULL, &out) == 1);
    map = out;
    assert(unique(src.owner));
    const Flat *a = flat_of((Table *)map.owner->fields[0].owner);
    Slot stored = flat_read(a->keys, a->used - 1);
    assert(stored.owner != src.owner && buffer(stored.owner)->capacity <= PACKED_BLOCK);
    if (!last.owner || last.owner != stored.owner) ++blocks;
    release(f, &last);
    last = retain(f, stored);
  }
  assert(blocks < N / 40);
  // `last` ends the open block, but its neighbours forbid an append in place.
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s);
  *s = (Site){.n = 2, .dst = 2, .imm = 1};
  s->ids[1] = 1;
  f->slots[0] = take(&last);
  f->slots[1] = text(f, "tail");
  assert(!shiki_rt_value(ctx, f, s, 20));
  Slot longer = take(&f->slots[2]);
  assert(longer.u.len == 9 && !memcmp(longer.ptr, "00399tail", 9));
  Table *t = (Table *)map.owner->fields[0].owner;
  size_t cap = flat_of(t)->capacity;
  for (int round = 0; round < 4 * N; ++round) {
    int i = round * 7 % N;
    Slot key = {.kind = TEXT, .owner = src.owner, .ptr = (char *)src.owner->fields + 5 * i, .u.len = 5};
    assert(edit_collection(f, &map, 1, &key, &one, 8, NULL, &out) == 1);
    map = out;
    assert(t->count == N - 1);
    assert(edit_collection(f, &map, 1, &key, &one, 6, NULL, &out) == 1);
    map = out;
    assert(t->count == N && flat_of(t)->capacity == cap);
  }
  assert(longer.u.len == 9 && !memcmp(longer.ptr, "00399tail", 9));
  assert(prepare_order(f->counts, map.owner->fields[0]));
  for (int i = 0; i < N; ++i) {
    Slot root = map.owner->fields[0], key = ordered_field(root, tree_order(root)[i], 0);
    assert(key.u.len == 5 && !memcmp(key.ptr, want[i], 5));
  }
  release(f, &f->slots[0]);
  release(f, &f->slots[1]);
  release(f, &longer);
  release(f, &map);
  release(f, &src);
  free(s);
}

// ADR 0444: the key and the niche result have different parents. Releasing
// either loan must leave its parent alone, including on the bounds trap.
static void static_borrows(Context *ctx, Frame *f) {
  Site *s = calloc(1, sizeof(Site) + 4 * sizeof(U));
  Slot *r = f->slots;
  assert(s);
  s->n = 3;
  s->ids[1] = 1;
  s->ids[2] = 2;
  s->dst = 3;
  // The v4 niche discriminant is inner, even for an ownerless empty key.
  r[0] = substring_key(NULL, (Slot){.kind = TEXT, .ptr = ""}, 0, 0);
  s->imm = 11;
  s->n = 1;
  assert(!shiki_rt_value(ctx, f, s, 124 | BORROW_VALUE));
  assert(r[3].kind == NICHE_OK && r[3].inner == TEXT && !r[3].u.len);
  release(f, &r[3]);
  s->n = 3;
  for (int bytes_key = 0; bytes_key < 2; ++bytes_key) {
    r[0] = bytes(f, "xA\0By", 5);
    r[1] = number(1);
    r[2] = number(4);
    Counts start = *f->counts;
    if (bytes_key) {
      r[0].kind = OCTETS;
      assert(!shiki_rt_value(ctx, f, s, 113 | BORROW_VALUE));
    } else {
      Slot part = substring_key(NULL, r[0], 1, 4);
      r[3] = project(part, 0);
    }
    Slot root = {0}, got, probe = {0};
    assert(r[3].borrowed && r[3].owner == r[0].owner && r[3].u.len == 3);
    assert(get_probed(f, &root, 0, &r[3], 34, &probe, &got) == 1 && !got.inner);
    release(f, &got);
    assert(start.alloc_count == f->counts->alloc_count && start.retain_count == f->counts->retain_count);
    Slot val = text(f, "value");
    change(f, &root, r[3], val, 0);
    release(f, &val);
    Slot same = bytes(f, "A\0B", 3);
    same.kind = r[3].kind;
    start = *f->counts;
    assert(get_tree(f, &root, 0, same, 35, &got) == 1 && got.word);
    assert(get_probed(f, &root, 0, &r[3], 34, &probe, &got) == 1 && got.inner);
    assert(got.borrowed && got.owner && !memcmp(got.ptr, "value", 5));
    assert(start.alloc_count == f->counts->alloc_count && start.retain_count == f->counts->retain_count);
    Slot published = retain(f, project(got, 0));
    release(f, &got);
    release(f, &same);
    release(f, &r[3]);
    release(f, &root);
    assert(!published.borrowed && unique(published.owner) && !memcmp(published.ptr, "value", 5));
    release(f, &published);
    assert(unique(r[0].owner));
    if (bytes_key) {
      r[2] = number(6);
      expected_trap = 3;
      assert(shiki_rt_value(ctx, f, s, 113 | BORROW_VALUE) && !expected_trap && !r[3].owner);
    }
    release(f, &r[0]);
  }
  free(s);
}

static void hash_views(void) {
  unsigned char data[33];
  for (size_t i = 0; i < sizeof data; ++i) data[i] = (unsigned char)i;
  for (size_t n = 0; n < sizeof data; ++n) {
    unsigned char copy[32];
    memcpy(copy, data + sizeof data - n, n);
    Slot a = {.kind = TEXT, .ptr = data + sizeof data - n, .u.len = n};
    Slot b = {.kind = OCTETS, .ptr = copy, .u.len = n};
    uint64_t x, y;
    assert(hash_key(NULL, &a, &x) && hash_key(NULL, &b, &y) && x == y);
  }
}

// The input does not count against the operation limit. Repeated growth
// exercises both strides, including the last valid parent on each tape.
static void ad_tapes(Context *ctx, Frame *f) {
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s && sizeof(AdNode) == 32 && sizeof(AdHvpNode) == 64);
  Slot *r = f->slots;
  s->dst = 3;
  s->ids[2] = 2;
  for (int mode = 1; mode <= 3; mode++) {
    s->imm = mode;
    for (int extra = 0; extra <= 1; extra++) {
      r[0] = ad_real(2);
      r[2] = ad_real(3);
      assert(!ad_begin(ctx, f, s));
      struct AdTape *t = f->chunk->tape;
      assert(ad_stride(t) == (mode == 3 ? 64 : 32));
      Slot y = ad_real(4);
      assert(!ad_record(ctx, f, s, 68, r[0], r[0], &y));
      for (int k = 1; k < 262144 + extra; k++) {
        Slot next = ad_real(4 + k);
        assert(!ad_record(ctx, f, s, 66, y, ad_real(1), &next));
        y = next;
      }
      assert(t->n == 262145 && !!t->error == extra);
      r[0] = y;
      assert(!ad_end(ctx, f, s));
      Slot payload = project(r[3], 0);
      assert(r[3].word == extra);
      if (extra) {
        const char *limit = "gradient tape limit exceeded";
        assert(payload.u.len == strlen(limit) && !memcmp(payload.ptr, limit, strlen(limit)));
      } else if (mode == 2) {
        assert(ad_float(project(payload, 0)) == 262147);
        assert(ad_float(project(payload, 1)) == 4);
      } else {
        assert(ad_float(payload) == (mode == 3 ? 6 : 4));
      }
      release(f, &r[3]);
      ad_leave(f);
      assert(!f->chunk->tape);
    }
    // An unselected sqrt(0) is harmless. Multiplication by zero still
    // reaches its infinite local derivative during the reverse pass.
    for (int live = 0; live <= 1; live++) {
      r[0] = ad_real(0);
      assert(!ad_begin(ctx, f, s));
      Slot singular = ad_real(0);
      assert(!ad_record(ctx, f, s, 83, r[0], (Slot){0}, &singular));
      if (live) {
        Slot zero = ad_real(0);
        assert(!ad_record(ctx, f, s, 68, singular, zero, &r[0]));
      }
      assert(!f->chunk->tape->error && !ad_end(ctx, f, s));
      assert(r[3].word == live);
      if (live) {
        Slot error = project(r[3], 0);
        const char *msg = "undefined or non-finite local derivative";
        assert(error.u.len == strlen(msg) && !memcmp(error.ptr, msg, strlen(msg)));
      }
      release(f, &r[3]);
      ad_leave(f);
    }
  }
  free(s);
}

static void byte_concat(Context *ctx, Frame *f) {
  Slot *r = f->slots;
  Site *s = calloc(1, sizeof(Site) + 4 * sizeof(U));
  assert(s);
  s->dst = 3;
  s->ids[1] = 1;
  s->ids[2] = 2;
  s->n = 3;
  Slot raw = bytes(f, "x\0\xff\xe9\x9b\xaa\r\ny", 9);
  raw.kind = BYTE_ARRAY;
  Slot left = retain(f, raw), right = borrow_slot(raw);
  left.ptr = (const char *)raw.ptr + 1;
  left.u.len = 3;
  right.ptr = (const char *)raw.ptr + 4;
  right.u.len = 4;
  Slot empty = {.kind = BYTE_ARRAY};
  assert(seq_concat(f, s, left, empty) == 1);
  assert(r[3].ptr == left.ptr && r[3].u.len == 3);
  release(f, &r[3]);
  assert(seq_concat(f, s, empty, right) == 1);
  assert(r[3].kind == BYTE_ARRAY && r[3].u.len == 4 && !memcmp(r[3].ptr, right.ptr, 4));
  release(f, &r[3]);
  U copied = f->counts->copy_bytes;
  assert(seq_concat(f, s, left, right) == 1);
  assert(f->counts->copy_bytes == copied + 7);
  r[0] = take(&r[3]);
  assert(r[0].kind == BYTE_ARRAY && lane_width(r[0]) == 1 && r[0].u.len == 7);
  assert(!r[0].borrowed && unique(r[0].owner) && r[0].owner != raw.owner);
  assert(buffer(r[0].owner)->capacity >= 7 && !r[0].owner->len);
  assert(!memcmp(r[0].ptr, left.ptr, 7) && valid_utf8((const char *)r[0].ptr + 2, 5));
  Slot snapshot = retain(f, r[0]);
  s->imm = 1;
  for (int i = 0; i < 2; ++i) {
    r[1] = number(i);
    r[2] = number(i ? 256 : -1);
    assert(!shiki_rt_value(ctx, f, s, 17));
    assert(r[3].kind == ARRAY && array_item(r[3], i).word == r[2].word);
    assert(array_item(r[3], 1-i).word == (i ? 0 : 255));
    release(f, &r[3]);
    assert(!memcmp(snapshot.ptr, left.ptr, 7));
  }
  release(f, &snapshot);
  release(f, &r[0]);
  release(f, &left);
  release(f, &raw);
  free(s);
}

// Records and variants as keys of a Map with one owner. The probe of the
// single-owner path is read again when the general path takes over.
static void record_keys(Frame *f) {
  Counts before = *f->counts;
  enum { N = 40 };
  Header *h = allocate_fixed(f, 1);
  assert(h);
  h->desc->name = "WgMap";
  h->len = 1;
  h->depth = 1;
  h->fields[0] = (Slot){0};
  Slot map = {.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1}, out, v;
  for (int step = 0; step < 4 * N; ++step) {
    int i = step * 7 % N, remove = step / N % 2;
    Slot key = {.kind = TAG, .word = 1}, value = number(step);
    if (i) {
      Header *k = allocate_fixed(f, 1);
      assert(k);
      k->desc->name = "Key";
      k->len = 1;
      k->depth = 1;
      k->fields[0] = number(i);
      key = (Slot){.kind = i % 2 ? RECORD : VARIANT, .word = i % 2 ? 0 : 2, .owner = k,
                   .ptr = k->fields, .u.len = 1};
    }
    assert(edit_collection(f, &map, 1, &key, &value, remove ? 8 : 6, NULL, &out) == 1);
    map = out;
    assert(tree_size(map.owner->fields[0]) == (size_t)(remove ? N - 1 - step % N : step % N + 1));
    assert(get_tree(f, &map.owner->fields[0], 0, key, 32, &v) == 1);
    assert(remove ? !v.word : project(v, 0).word == step);
    release(f, &v);
    release(f, &key);
  }
  release(f, &map);
  assert(f->counts->alloc_count - before.alloc_count == f->counts->free_count - before.free_count);
}

// Issue #1122. A key that holds a collection hashes and compares by content,
// whether the hash meets the collection or stops before it. A flat key runs no
// comparison with itself, so it reads no order.
static void nested_keys(Frame *f) {
  Counts before = *f->counts;
  enum { WIDE = 80, N = 9 };
  for (int far = 0; far <= 1; ++far) {
    Slot fields[3][WIDE + 1], maps[3] = {{0}, {0}, {0}};
    Desc named = {.name = "Key"}, map = {.name = "@WgMap"};
    Header owner[3], held[3];
    Slot keys[3];
    size_t at = far ? WIDE : 0;
    // The third has the entries of the others but for one value.
    for (int k = 0; k < 3; ++k) {
      owner[k] = (Header){.desc = &named, .strong = 1};
      held[k] = (Header){.desc = &map, .strong = 1};
      for (int i = 0; i < N; ++i) {
        int64_t x = k ? N - 1 - i : i * 4 % N;
        change(f, &maps[k], number(x), number(k == 2 && x == 3 ? -1 : x * x), 0);
      }
      for (size_t i = 0; i < at; ++i) fields[k][i] = number((int64_t)i);
      held[k].fields = &maps[k];
      held[k].len = 1;
      held[k].depth = depth(maps[k]) + 1;
      fields[k][at] = (Slot){.kind = RECORD, .owner = &held[k], .ptr = &maps[k], .u.len = 1};
      owner[k].fields = fields[k];
      owner[k].len = at + 1;
      owner[k].depth = held[k].depth + 1;
      keys[k] = (Slot){.kind = RECORD, .owner = &owner[k], .ptr = fields[k], .u.len = at + 1};
    }
    uint64_t a, b;
    for (int k = 0; k < 2; ++k) assert(!sorted_buckets((Table *)maps[k].owner));
    assert(hash_key(f->counts, &keys[0], &a) && hash_key(f->counts, &keys[1], &b) && a == b);
    for (int k = 0; k < 2; ++k) assert(sorted_buckets((Table *)maps[k].owner));
    // The hash reads the collection if it gets that far.
    assert(hash_key(f->counts, &keys[2], &b) && (a != b) == !far);
    Slot root = {0}, v;
    change(f, &root, keys[0], number(5), 0);
    assert(get_tree(f, &root, 0, keys[1], 32, &v) == 1 && project(v, 0).word == 5);
    release(f, &v);
    change(f, &root, keys[1], number(6), 0);
    assert(tree_size(root) == 1);
    assert(get_tree(f, &root, 0, keys[2], 32, &v) == 1 && !v.word);
    change(f, &root, keys[2], number(7), 0);
    assert(tree_size(root) == 2 && prepare_order(f->counts, root));
    release(f, &root);
    for (int k = 0; k < 3; ++k) release(f, &maps[k]);
  }
  assert(f->counts->alloc_count - before.alloc_count == f->counts->free_count - before.free_count);
}

// Issue #1120. Each range of a flat table, a HAMT and a tree with removed keys
// against a scan, and the work of one: nothing is copied.
static void tree_ranges(Frame *f) {
  Slot root = {0};
  Site site = {.dst = 0};
  assert(seq_tree_range(f, &site, root, number(0), number(9), 1) != 1 || !tree_size(f->slots[0]));
  release(f, &f->slots[0]);
  int size = 0;
  for (int step = 0; step < 3; ++step) {
    for (int limit = step == 2 ? 0 : step ? 1500 : 40; size < limit; ++size)
      change(f, &root, number(size * 733 % 1500 * 2), number(size), 0);
    if (step == 2)
      for (int i = 0; i < 1500; i += 3) change(f, &root, number(i * 2), number(0), 1);
    assert(prepare_order(f->counts, root));
    size_t copied = f->counts->copy_bytes, made = f->counts->alloc_count;
    for (int64_t lo = -3; lo <= 3003; lo += 97) {
      for (int64_t len = -5; len <= 700; len = len * 3 + 16) {
        for (int inclusive = 0; inclusive <= 1; ++inclusive) {
          int64_t hi = lo + len, previous = INT64_MIN;
          assert(seq_tree_range(f, &site, root, number(lo), number(hi), inclusive) == 1);
          Slot part = f->slots[0];
          size_t expected = 0;
          for (int64_t k = lo; k < hi + inclusive; ++k) {
            Slot v;
            if (k < 0 || k % 2 || k >= 3000) continue;
            assert(get_tree(f, &root, 0, number(k), 32, &v) == 1);
            expected += v.word != 0;
            release(f, &v);
          }
          assert(tree_size(part) == expected);
          const Rank *order = part.ptr;
          for (size_t i = 0; i < expected; ++i) {
            int64_t k = ordered_field(part, order[i], 0).word;
            assert(k >= lo && k < hi + inclusive && k > previous);
            previous = k;
          }
          release(f, &f->slots[0]);
        }
      }
    }
    assert(f->counts->copy_bytes == copied && f->counts->alloc_count == made);
  }
  release(f, &root);
}

// A function without a frame reports its static trap through the same entry.
static void frameless_trap(Context *ctx) {
  Site trap = {.imm = 8};
  expected_trap = 8;
  assert(shiki_rt_value(ctx, NULL, &trap, 30) && !expected_trap);
}

// The two positive magnitudes differ in the opposite direction at the
// low byte. The extra high word dominates every byte of a shorter value.
static void bigint_keys(void) {
  static const unsigned char neg[] = {1,1,0,0,0,0,0,0,128};
  static const unsigned char pos[] = {0,255,0,0,0,0,0,0,128};
  static const unsigned char next[] = {0,0,1,0,0,0,0,0,128};
  static const unsigned char wide[] = {0,0,0,0,0,0,0,0,0,1,0,0,0,0,0,0,0};
  Slot keys[] = {
    {.kind = OCTETS, .ptr = neg, .u.len = sizeof neg},
    {.kind = OCTETS, .ptr = "-9223372036854775808", .u.len = 20},
    {.kind = OCTETS, .ptr = "-10", .u.len = 3},
    {.kind = OCTETS, .ptr = "-9", .u.len = 2},
    {.kind = OCTETS, .ptr = "0", .u.len = 1},
    {.kind = OCTETS, .ptr = "9", .u.len = 1},
    {.kind = OCTETS, .ptr = "10", .u.len = 2},
    {.kind = OCTETS, .ptr = "9223372036854775807", .u.len = 19},
    {.kind = OCTETS, .ptr = pos, .u.len = sizeof pos},
    {.kind = OCTETS, .ptr = next, .u.len = sizeof next},
    {.kind = OCTETS, .ptr = wide, .u.len = sizeof wide},
  };
  for (size_t i = 0; i < sizeof keys / sizeof *keys; ++i)
    for (size_t j = 0; j < sizeof keys / sizeof *keys; ++j)
      assert(bigint_order(keys[i], keys[j]) == (i > j) - (i < j));
  assert(bigint_order((Slot){.kind = INTEGER, .word = INT64_MIN},
                      (Slot){.kind = INTEGER, .word = INT64_MAX}) == -1);
}

int main(void) {
  bigint_keys();
  hash_views();
  Slot crc = seq_crc32((Slot){.kind = BYTE_ARRAY, .ptr = "123456789", .u.len = 9});
  assert(crc.kind == INLINE && crc.inner == INTEGER && crc.u.len == 0xcbf43926);
  crc = seq_crc32((Slot){.kind = ARRAY, .u.len = 16777217});
  assert(crc.kind == NICHE_ERR && !strcmp(crc.ptr, "byte limit exceeded"));
  // Direct Core formatting can exceed the public to_fixed limit of 18.
  char fixed[FIXED_CAP];
  double largest = -0x1.fffffffffffffp1023;
  int64_t bits;
  memcpy(&bits, &largest, sizeof bits);
  assert(fixed_text(bits, 1024, fixed) == 1335);
  assert(fixed[0] == '-' && fixed[310] == '.' && fixed[1334] == '0');
  assert(!fixed_text(bits, 1025, fixed) && !fixed_text(bits, -1, fixed));

  Context ctx = {0};
  Counts counts = {0};
  Site params = {.imm = 4};
  frameless_trap(&ctx);
  Frame *root = shiki_rt_frame(&ctx, NULL, NULL, &counts, &params);
  // F32 and F64 Slots both carry binary64 words. Distinct NaN signs and
  // payloads tie above infinity. The two zeroes have different priorities.
  assert(seq_key(INT64_MIN, 1) < seq_key(0, 1));
  assert(seq_key(INT64_C(0x7ff0000000000000), 1) < seq_key(INT64_C(0x7ff8000000000001), 1));
  assert(seq_key(INT64_C(0x7ff8000000000001), 1) == seq_key(-1, 1));
  keyed_heaps(root, 4);
  keyed_heaps(root, -4);
  heap_edits(&ctx, root, 4);
  heap_edits(&ctx, root, -4);
  for (int first = 0; first < 4; ++first) {
    staged_items(&ctx, 4, first);
    staged_items(&ctx, -4, first);
  }
  byte_concat(&ctx, root);
  deques(&ctx);
  ad_tapes(&ctx, root);
  maps(root);
  bounded_probes(root);
  substring_probes(root);
  packed_keys(&ctx, root);
  packed_pushes(&ctx, root);
  static_borrows(&ctx, root);
  map_ends(root);
  flat_cycles(root);
  flat_owners(root);
  flat_depths(root);
  nan_keys(root);
  option_key(root, 0, 0.0);
  option_key(root, 1, 1.0);
  option_key(root, 1, NAN);
  uint64_t zero = option_key(root, 1, 0.0);
  assert(option_key(root, 1, -0.0) != zero);
  flat_tracking(root);
  persistent_maps(root);
  map_collisions(root);
  map_views(root);
  record_keys(root);
  nested_keys(root);
  tree_ranges(root);
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  parallel_maps();
  parallel_deques();
#endif
  text_views(&ctx, root);
  dedicated_projections(&ctx, root);
  checked_array(root);
  packed_simd(&ctx, root);
  columnar_views(root);
  effects(&ctx, root);
  effect_groups(&ctx, root);
  cells(&ctx, root);
  dense_arrays(&ctx, root, INTEGER);
  dense_arrays(&ctx, root, BOOLEAN);
  array_depths(&ctx, root);
  Slot *r = root->slots;
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s);
  s->n = 2;
  s->dst = 2;
  s->imm = 1;
  r[0] = text(root, "a式");
  Header *h = r[0].owner;
  // Both ids refer to the same dying register.
  assert(!shiki_rt_value(&ctx, root, s, 20));
  assert(!r[0].owner && r[2].owner == h && length(r[2]) == 4);
  assert(!memcmp(r[2].ptr, "a式a式", 8) && offset(r[2], 3) == 5);
  r[0] = take(&r[2]);
  r[1] = r[0];
  r[1].borrowed = 1;
  r[1].ptr = (const char *)r[0].ptr + 1;
  r[1].u.len = 3;
  s->ids[1] = 1;
  s->imm = 0;
  *(unsigned char *)(s->ids + 2) = 1;
  assert(!shiki_rt_value(&ctx, root, s, 128 | 20));
  assert(r[2].owner == h && length(r[2]) == 5);
  assert(!memcmp(r[2].ptr, "a式a式式", 11));
  r[0] = take(&r[2]);
  r[1] = text(root, "🙂");
  s->imm = 1;
  for (int i = 0; i < 4096; i++) {
    assert(!shiki_rt_value(&ctx, root, s, 20));
    assert(r[2].owner == h && buffer(h)->capacity >= r[2].u.len);
    r[0] = take(&r[2]);
  }
  assert(length(r[0]) == 4101 && offset(r[0], 6) == 15);
  r[3] = retain(root, r[0]);
  assert(!shiki_rt_value(&ctx, root, s, 20));
  assert(r[2].owner != h && length(r[3]) == 4101);
  release(root, &r[2]);
  release(root, &r[3]);
  r[0].borrowed = 1;
  assert(!shiki_rt_value(&ctx, root, s, 20));
  assert(r[2].owner != h);
  release(root, &r[2]);
  r[0].borrowed = 0;
  r[0].u.len = 4; // Unique prefix view must not grow the backing string.
  assert(!shiki_rt_value(&ctx, root, s, 20));
  assert(r[2].owner != h && length(r[2]) == 3);
  free(s);

  Frame *frames[2049] = {root};
  Chunk *cached = NULL;
  // The first pass spills an active tape. The next reuses the chunks.
  struct AdTape *tape = calloc(1, sizeof(*tape));
  assert(tape);
  tape->owner = root;
  root->chunk->tape = tape;
  for (int pass = 0; pass < 2; pass++) {
    for (int i = 1; i <= 2048; i++) {
      params.imm = i == 1024 ? 20000 : 17;
      Frame *f = shiki_rt_frame(&ctx, frames[i - 1], NULL, &counts, &params);
      assert(f && !f->slots[0].word && !f->slots[f->n - 1].owner);
      assert(f->chunk->tape == (pass ? NULL : tape));
      shiki_rt_set_int(f, 0, i);
      f->slots[f->n - 1] = text(f, "live");
      frames[i] = f;
    }
    assert(root->chunk->next && (!cached || cached == root->chunk->next));
    cached = root->chunk->next;
    for (int i = 2048; i; i--) {
      assert(frames[i]->slots[0].word == i);
      shiki_rt_finish(frames[i], frames[i - 1], NULL, NULL, UINT32_MAX, 0);
    }
    for (Chunk *c = cached; c; c = c->next) assert(!c->used && !c->tape);
    if (!pass) {
      assert(root->chunk->tape == tape);
      ad_leave(root);
      assert(!root->chunk->tape);
    }
  }
  shiki_rt_finish(root, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(counts.alloc_count == counts.free_count);
}
