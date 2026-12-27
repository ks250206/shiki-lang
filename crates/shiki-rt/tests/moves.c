// #659: children moved out of uniquely owned containers and written back.
// Run under ASan and UBSan as well. Encodings as in emit/slots.rs.
// Generated programs build the runtime with NDEBUG, so the checks here do not
// use assert: both kinds of build run every one of them.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "runtime_values.h"

#define CHECK(x) ((x) ? (void)0 : failed(#x, __LINE__))
static void failed(const char *what, int line) {
  fprintf(stderr, "moves.c:%d: %s\n", line, what);
  abort();
}
static U last_trap;
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  last_trap = t->code;
  return 1;
}
static Context ctx;
enum { FIELD = 11, INDEX = 15, VIEW = 16, SET = 17, PUSH = 18, OWN = 21, TREE = 124, MOVE = 128, TAKEN = 1024 };

// One operation with its own site, freed at once: no result keeps a pointer
// into it, except the descriptors of records, which use `names`.
static U run(Frame *f, U dst, U op, int64_t imm, U n, const U *ids, const unsigned char *moves) {
  Site *s = calloc(1, sizeof(Site) + n * sizeof(U) + 8);
  CHECK(s);
  s->dst = dst;
  s->n = n;
  s->imm = imm;
  for (U i = 0; i < n; ++i) s->ids[i] = ids[i];
  if (moves) memcpy(s->ids + n, moves, n);
  U status = shiki_rt_value(&ctx, f, s, op);
  free(s);
  return status;
}
static Frame *root(Counts *counts) {
  Site params = {.imm = 16};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, counts, &params);
  CHECK(f);
  return f;
}
static void finish(Frame *f, const Counts *c) {
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  CHECK(c->alloc_count == c->free_count);
  CHECK(c->alloc_count + c->retain_count == c->release_count);
}
static Slot number(int64_t x) { return (Slot){.kind = INTEGER, .word = x}; }
static Slot array(Frame *f, size_t n, Slot (*item)(Frame *, size_t)) {
  Header *h = allocate(f, n, sizeof(Slot));
  h->depth = 1;
  for (size_t i = 0; i < n; ++i) {
    h->fields[h->len++] = item(f, i);
    U d = depth(h->fields[i]) + 1;
    if (d > h->depth) h->depth = d;
  }
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}
static Slot row(Frame *f, size_t i) {
  (void)i;
  Header *h = allocate(f, 1, sizeof(int64_t));
  h->depth = 1;
  h->desc->storage = int_lanes;
  *(int64_t *)h->fields = 1;
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 1};
}
static Slot word(Frame *f, size_t i) {
  Header *h = allocate_text(f, 1);
  *(char *)h->fields = (char)('a' + i % 26);
  return (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = 1};
}
static Slot record(Frame *f, Slot x, Slot y) {
  Header *h = allocate_fixed(f, 2);
  h->fields[0] = x;
  h->fields[1] = y;
  h->len = 2;
  h->depth = 1 + (depth(x) > depth(y) ? depth(x) : depth(y));
  h->desc->name = "R";
  return (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 2};
}
static const U zero_one[] = {0, 1}, only[] = {0};
static const unsigned char both[] = {1, 1}, last[] = {1};

// The shared Slot parent and the numeric row both detach. Neither buffer
// needs zeroing. Dropping the old parent must leave the new children alive.
static void shared_buffers(void) {
  Counts c = {0};
  Frame *f = root(&c);
  Slot *r = f->slots;
  r[0] = array(f, 3, row);
  r[1] = number(1);
  r[2] = number(7);
  r[3] = retain(f, r[0]);
  CHECK(!run(f, 4, INDEX | TAKEN, 0, 2, zero_one, NULL));
  size_t zeroed = c.zero_init_bytes;
  r[5] = number(0);
  CHECK(!run(f, 6, SET, 1, 3, (const U[]){4, 5, 2}, NULL));
  CHECK(!run(f, 7, SET, 1, 3, (const U[]){0, 1, 6}, NULL));
  CHECK(c.cow_count == 2 && c.cow_bytes == 8 + 2 * sizeof(Slot));
  CHECK(c.zero_init_bytes == zeroed);
  CHECK(logical_field(logical_field(r[3], 1), 0).word == 1);
  release(f, &r[0]);
  release(f, &r[3]);
  release(f, &r[4]);
  release(f, &r[6]);
  for (size_t i = 0; i < 3; ++i)
    CHECK(logical_field(logical_field(r[7], i), 0).word == (i == 1 ? 7 : 1));
  finish(f, &c);
}

// Prepending a non-ASCII literal invalidates even a cached ASCII prefix.
// Moving a shared or borrowed suffix must still leave its bytes intact.
static void prepend(void) {
  static const struct { Buffer b; char bytes[4]; } prefix = {
    {.h = {.strong = SIZE_MAX, .layout = PAYLOAD_IMMORTAL},
     .desc = {.stride = 1}, .capacity = 3, .text_len = 3}, "式"
  };
  Counts c = {0};
  Frame *f = root(&c);
  Slot *r = f->slots;
  r[0] = (Slot){.kind = TEXT, .owner = (Header *)&prefix.b, .ptr = prefix.bytes, .u.len = 3};
  Header *h = allocate_text(f, 5);
  memcpy(h->fields, "12345", 5);
  buffer(h)->ascii_prefix = 5;
  r[1] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = 5};
  for (int mode = 2; mode >= 0; --mode) {
    if (mode == 2) r[3] = retain(f, r[1]);
    r[1].borrowed = mode == 1;
    CHECK(!run(f, 2, 20 | MOVE, 1, 2, zero_one, both));
    CHECK(r[2].u.len == 8 && !memcmp(r[2].ptr, "式12345", 8));
    if (mode) {
      CHECK(r[2].owner != h && r[1].owner == h && !memcmp(r[1].ptr, "12345", 5));
      release(f, &r[3]);
    } else {
      CHECK(r[2].owner == h && !r[1].owner && !buffer(h)->ascii_prefix);
    }
    release(f, &r[2]);
  }
  CHECK(c.cow_count == 2);
  finish(f, &c);
}

static void fields(void) {
  Counts c = {0};
  Frame *f = root(&c);
  Slot *r = f->slots;
  r[0] = record(f, row(f, 0), row(f, 0));
  Header *h = r[0].owner, *child = h->fields[0].owner;
  // Unique: the child moves, the cached depth stays exact.
  CHECK(!run(f, 1, FIELD | TAKEN, 0, 1, only, NULL));
  CHECK(r[1].owner == child && child->strong == 1 && !c.retain_count);
  CHECK(h->fields[0].kind == VACANT && !h->fields[0].owner && depth(h->fields[0]) == 1);
  CHECK(h->len == 2 && h->depth == 2 && r[0].owner == h);
  // Shared or borrowed: another value could see the hole.
  child = h->fields[1].owner;
  r[2] = retain(f, r[0]);
  CHECK(!run(f, 3, FIELD | TAKEN, 1, 1, only, NULL));
  CHECK(r[3].owner == child && child->strong == 2 && h->fields[1].owner == child);
  release(f, &r[2]);
  release(f, &r[3]);
  r[0].borrowed = 1;
  CHECK(!run(f, 3, FIELD | TAKEN, 1, 1, only, NULL));
  CHECK(child->strong == 2 && h->fields[1].owner == child);
  r[0].borrowed = 0;
  // Other layouts retain: a separate block, a pair and a niche.
  Header *cell = allocate(f, 1, sizeof(Slot));
  cell->fields[0] = row(f, 0);
  cell->len = 1;
  Slot v = {.kind = RECORD, .owner = cell, .ptr = cell->fields, .u.len = 1};
  Slot out = take_field(f, &v, 0);
  CHECK(out.owner->strong == 2);
  release(f, &out);
  release(f, &v);
  v = row(f, 0);
  v.kind = NICHE_OPT;
  v.inner = ARRAY;
  out = take_field(f, &v, 0);
  CHECK(out.kind == ARRAY && out.owner == v.owner && v.owner->strong == 2);
  release(f, &out);
  release(f, &v);
  finish(f, &c); // Releases a record with a hole.
}

static void items(void) {
  Counts c = {0};
  Frame *f = root(&c);
  Slot *r = f->slots;
  r[0] = array(f, 3, row);
  Header *h = r[0].owner;
  void *buffer = h->fields;
  for (int64_t i = 0; i < 300; ++i) {
    // r[0][i % 3] .= push(i), as the plan emits it.
    r[1] = number(i % 3);
    r[2] = number(i);
    U item[] = {3, 2}, write[] = {0, 1, 4};
    CHECK(!run(f, 3, INDEX | TAKEN, 0, 2, zero_one, NULL));
    CHECK(r[3].owner->strong == 1 && h->fields[i % 3].kind == VACANT);
    CHECK(!run(f, 4, PUSH | MOVE, 1, 2, item, both));
    CHECK(!run(f, 5, SET | MOVE, 1, 3, write, (const unsigned char[]){1, 0, 1}));
    CHECK(r[5].owner == h && h->fields == buffer && h->depth == 2);
    r[0] = take(&r[5]);
  }
  CHECK(!c.cow_count && h->fields[0].u.len == 101);
  // A shared array keeps its element, and so does an index out of range.
  r[6] = retain(f, r[0]);
  r[1] = number(1);
  CHECK(!run(f, 3, INDEX | TAKEN, 0, 2, zero_one, NULL));
  CHECK(r[3].owner->strong == 2 && h->fields[1].owner == r[3].owner);
  release(f, &r[3]);
  release(f, &r[6]);
  r[1] = number(3);
  CHECK(run(f, 3, INDEX | TAKEN, 0, 2, zero_one, NULL) && last_trap == 3);
  // A window does not cover its buffer: no write could fill the hole.
  Slot window = r[0];
  window.u.len = 2;
  Slot out = take_item(f, &window, 0);
  CHECK(out.owner->strong == 2);
  release(f, &out);
  // The deepest element leaves, and a shallow one takes its place.
  r[1] = number(0);
  CHECK(!run(f, 3, INDEX | TAKEN, 0, 2, zero_one, NULL));
  r[4] = record(f, take(&r[3]), number(0));
  r[2] = number(2);
  CHECK(!run(f, 5, SET | MOVE, 1, 3, (const U[]){0, 1, 4}, (const unsigned char[]){1, 0, 1}));
  CHECK(h->depth == 3);
  r[0] = take(&r[5]);
  CHECK(!run(f, 3, INDEX | TAKEN, 0, 2, zero_one, NULL) && h->depth == 3);
  CHECK(!run(f, 5, SET | MOVE, 1, 3, (const U[]){0, 1, 2}, (const unsigned char[]){1, 0, 1}));
  CHECK(h->depth == 2);
  finish(f, &c);
}

static Slot map(Frame *f, int64_t n) {
  Slot m = {.kind = VARIANT, .owner = allocate_fixed(f, 0)};
  for (int64_t i = 0; i < n; ++i) {
    Slot value = row(f, 0), next;
    CHECK(edit_tree(f, m, 1, number(i), value, 0, &next) == 1);
    release(f, &value);
    release(f, &m);
    m = next;
  }
  return m;
}
static Slot boxed(Frame *f, Slot tree) {
  Header *h = allocate_fixed(f, 1);
  h->fields[0] = tree;
  h->len = 1;
  h->depth = depth(tree) + 1;
  h->desc->name = "@WgMap";
  return (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1};
}

// `repr` as in get_tree: a niche option or a boxed one, directly or through
// the record of a Map.
static void entries(int repr, int through, int persistent) {
  Counts c = {0};
  Frame *f = root(&c);
  Slot *r = f->slots;
  Slot initial = map(f, 100 + persistent);
  if (persistent) {
    Slot copy;
    CHECK(edit_tree(f, initial, 0, number(100), number(0), 1, &copy) == 1);
    release(f, &initial);
    initial = copy;
  }
  CHECK(!!flat_of((Table *)initial.owner) != persistent);
  r[0] = through ? boxed(f, initial) : initial;
  size_t initial_copies = c.cow_count;
  int code = repr + (through ? 64 : 0);
  for (int64_t i = 0; i < 200; ++i) {
    Slot *tree = through ? r[0].owner->fields : &r[0];
    r[1] = number(i % 100);
    CHECK(!run(f, 2, TREE | TAKEN, code, 2, zero_one, (const unsigned char[]){0, 0}));
    Slot value = repr == 6 ? take(r[2].owner->fields) : take(&r[2]);
    value.kind = ARRAY;
    CHECK(value.owner->strong == 1);
    release(f, &r[2]);
    Slot next;
    CHECK(edit_tree(f, *tree, 1, r[1], value, 0, &next) == 1);
    CHECK(next.owner == tree->owner);
    release(f, &next);
    release(f, &value);
  }
  CHECK(c.cow_count == initial_copies);
  // Anything that shares the record, the table or one node keeps the entry.
  Slot *tree = through ? r[0].owner->fields : &r[0];
  Table *t = (Table *)tree->owner;
  Slot links[] = {r[0], *tree, t->trie};
  for (size_t i = 0; i < (persistent ? 3u : 2u); ++i) {
    r[3] = retain(f, links[i]);
    r[1] = number(7);
    CHECK(!run(f, 2, TREE | TAKEN, code, 2, zero_one, (const unsigned char[]){0, 0}));
    Slot found = repr == 6 ? r[2].owner->fields[0] : r[2];
    CHECK(found.owner->strong == 2);
    release(f, &r[2]);
    release(f, &r[3]);
  }
  // An absent key, and an entry whose write never comes.
  r[1] = number(1000);
  CHECK(!run(f, 2, TREE | TAKEN, code, 2, zero_one, (const unsigned char[]){0, 0}));
  CHECK(repr == 6 ? !r[2].word : !r[2].owner);
  release(f, &r[2]);
  r[1] = number(8);
  CHECK(!run(f, 2, TREE | TAKEN, code, 2, zero_one, (const unsigned char[]){0, 0}));
  finish(f, &c);
}

// a = a.view(lo, hi).to_array()
static void shrink(Frame *f, int64_t lo, int64_t hi) {
  Slot *r = f->slots;
  r[1] = number(lo);
  r[2] = number(hi);
  CHECK(!run(f, 3, VIEW | TAKEN, 0, 3, (const U[]){0, 1, 2}, NULL));
  CHECK(!r[0].owner);
  CHECK(!run(f, 4, OWN | MOVE, 0, 1, (const U[]){3}, last));
  release(f, &r[3]);
  r[0] = take(&r[4]);
}
static void ranges(void) {
  size_t copied[2];
  for (size_t k = 0; k < 2; ++k) {
    Counts c = {0};
    Frame *f = root(&c);
    size_t n = 1000 << k;
    f->slots[0] = array(f, n, word);
    for (; n; --n) {
      CHECK(f->slots[0].u.len == n);
      shrink(f, 0, (int64_t)n - 1);
    }
    CHECK(!c.cow_count);
    copied[k] = c.copy_bytes;
    finish(f, &c);
  }
  CHECK(copied[1] <= 2 * copied[0] + 1024);
  Counts c = {0};
  Frame *f = root(&c);
  Slot *r = f->slots;
  r[0] = array(f, 8, word);
  Header *h = r[0].owner;
  shrink(f, 2, 7);
  CHECK(r[0].owner == h && r[0].u.len == 5 && *(const char *)h->fields[0].ptr == 'c');
  // A failed range leaves the source alone.
  r[1] = number(1);
  r[2] = number(9);
  CHECK(run(f, 3, VIEW | TAKEN, 0, 3, (const U[]){0, 1, 2}, NULL) && r[0].owner == h);
  // A shared source is copied and stays complete.
  r[5] = retain(f, r[0]);
  shrink(f, 1, 5);
  CHECK(r[0].owner != h && r[5].u.len == 5 && h->len == 5 && h->fields[0].owner);
  finish(f, &c);
}

int main(void) {
  shared_buffers();
  prepend();
  fields();
  items();
  for (int persistent = 0; persistent <= 1; ++persistent) {
    entries(33, 0, persistent);
    entries(33, 1, persistent);
    entries(6, 0, persistent);
    entries(6, 1, persistent);
  }
  ranges();
  return 0;
}
