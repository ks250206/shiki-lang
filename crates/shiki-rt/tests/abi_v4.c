// Exercise the ABI used by generated sites, including cross-thread last release.
#define SHIKI_PARALLEL
#include <pthread.h>
#include "runtime_values.h"

static U trapped;
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  trapped = t->code;
  return 1;
}

static const struct { Buffer b; char bytes[4]; } literal = {
  {.h = {.strong = SIZE_MAX, .layout = PAYLOAD_IMMORTAL},
   .desc = {.stride = 1}, .capacity = 3, .text_len = 3, .ascii_prefix = 3}, "abc"
};

static Slot text(size_t n) {
  return (Slot){.kind = TEXT, .owner = (Header *)&literal.b.h, .ptr = literal.bytes, .u.len = n};
}

static Slot make_row(Frame *f, int64_t x, Slot y) {
  Desc d;
  const U ids[] = {0, 1};
  Slot fields[] = {{.kind = INTEGER, .word = x}, y};
  assert(typed_desc(&d, "Row", fields, ids, 2));
  Header *h = allocate_typed(f, d, NULL);
  assert(h);
  pack_fields(f, h, fields, ids, NULL);
  h->depth = depth(y) + 1;
  return (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 2};
}

static void chain(Frame *f) {
  Slot child = {.kind = INTEGER};
  Context ctx = {0};
  U id = 0;
  Site *s = calloc(1, sizeof(Site) + 16);
  assert(s);
  s->n = 1;
  s->dst = 1;
  s->ids[0] = id;
  memcpy(&s->ids[1], "Link", 5);
  for (size_t i = 1; i <= SHIKI_VALUE_DEPTH; ++i) {
    f->slots[0] = child;
    assert(!shiki_rt_value(&ctx, f, s, VARIANT | TYPED_VALUE));
    release(f, &f->slots[0]);
    child = take(&f->slots[1]);
    assert(storage(child.owner) == TYPED && depth(child) == i);
  }
  f->slots[0] = child;
  assert(shiki_rt_value(&ctx, f, s, VARIANT | TYPED_VALUE) && trapped == 4);
  release(f, &f->slots[0]);
  free(s);
}

static void arrays(Frame *f, Slot x, Slot y, Storage expected) {
  Slot *r = f->slots;
  Context ctx = {0};
  Site *s = calloc(1, sizeof(Site) + 32);
  assert(s);
  r[0] = x;
  r[1] = y;
  s->ids[1] = 1;
  s->n = 2;
  s->dst = 2;
  assert(!shiki_rt_value(&ctx, f, s, ARRAY | TYPED_VALUE));
  Header *h = r[2].owner;
  assert(storage(h) == expected && lane_width(r[2]) < sizeof(Slot));
  Slot a = logical_field(r[2], 0);
  if (expected == ROWS) {
    assert(a.owner == h && project(a, 0).word == 10);
    assert(depth(a) == depth(x) && depth(logical_field(r[2], 1)) == depth(y));
  }
  int64_t cmp;
  assert(value_compare(NULL, a, x, 0, &cmp) && !cmp);
  // Nonzero-offset view and owned copy.
  r[3] = (Slot){.kind = INTEGER, .word = 1};
  r[4] = (Slot){.kind = INTEGER, .word = 2};
  s->n = 3;
  s->dst = 5;
  s->ids[0] = 2;
  s->ids[1] = 3;
  s->ids[2] = 4;
  assert(!shiki_rt_value(&ctx, f, s, 16));
  assert(value_compare(NULL, logical_field(r[5], 0), y, 0, &cmp) && !cmp);
  s->ids[0] = 5;
  s->dst = 6;
  s->n = 1;
  assert(!shiki_rt_value(&ctx, f, s, 21));
  assert(r[6].owner != h && storage(r[6].owner) == expected);
  // A live view requires CoW, including its embedded references.
  s->imm = 1;
  s->n = 3;
  s->ids[0] = 2;
  s->ids[2] = 0;
  s->dst = 7;
  assert(!shiki_rt_value(&ctx, f, s, 17 | TYPED_VALUE));
  assert(r[7].owner != h && value_compare(NULL, logical_field(r[5], 0), y, 0, &cmp) && !cmp);
  release(f, &r[5]);
  release(f, &r[7]);
  size_t allocated = f->counts->alloc_count;
  assert(!shiki_rt_value(&ctx, f, s, 17 | TYPED_VALUE));
  assert(r[7].owner == h && f->counts->alloc_count == allocated);
  assert(depth(r[7]) == depth(x) + 1);
  assert(value_compare(NULL, logical_field(r[7], 1), x, 0, &cmp) && !cmp);
  release(f, &r[7]);
  s->n = 2;
  s->ids[1] = 1;
  s->dst = 5;
  assert(!shiki_rt_value(&ctx, f, s, 18 | TYPED_VALUE));
  assert(r[5].owner == h && r[5].u.len == 3);
  assert(value_compare(NULL, logical_field(r[5], 2), y, 0, &cmp) && !cmp);
  for (size_t i = 0; i < 8; ++i) release(f, &r[i]);
  free(s);
}

static void *worker(void *arg) {
  Frame f = {0};
  cache_begin();
  Slot *input = arg;
  for (size_t i = 0; i < 1024; ++i) {
    release(&f, &input[i]);
    Slot v = make_row(&f, i, text(3));
    assert(project(v, 1).owner == &literal.b.h);
    release(&f, &v);
  }
  cache_end();
  return NULL;
}

int main(void) {
  Counts counts = {0};
  Context ctx = {0};
  Site params = {.imm = 8};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &counts, &params);
  chain(f);
  Slot none = {.kind = NICHE_OPT};
  for (size_t n = 0; n <= 3; n += 3) {
    Slot some = text(n);
    some.kind = NICHE_OPT;
    some.inner = TEXT;
    for (int owned = 1; owned >= 0; --owned) {
      if (!owned) some.owner = NULL;
      f->slots[0] = some;
      assert(shiki_rt_word(f, 0, UINT32_MAX - 1) == 1);
      assert(niche_some(some) && !niche_some(none));
      int64_t cmp;
      assert(value_compare(NULL, some, none, 1, &cmp) && cmp == 1);
      arrays(f, some, none, OPTIONS);
    }
  }
  arrays(f, (Slot){.kind = INLINE, .ptr = "Some", .inner = INTEGER, .word = 1, .u.payload = 7},
         (Slot){.kind = TAG, .ptr = "None"}, OPTIONS);
  Header *bytes = allocate_text(f, 3);
  memcpy(bytes->fields, "abc", 3);
  Slot dynamic = {.kind = TEXT, .owner = bytes, .ptr = bytes->fields, .u.len = 3};
  arrays(f, make_row(f, 10, dynamic), make_row(f, 20, text(0)), ROWS);
  Slot child = make_row(f, 3, dynamic);
  Slot deeper = make_row(f, 4, child);
  arrays(f, make_row(f, 10, child), make_row(f, 20, deeper), ROWS);
  release(f, &deeper);
  release(f, &child);
  arrays(f, dynamic, text(0), STRINGS);
  Desc d;
  Slot tracked = {.kind = FLOAT64, .inner = 7};
  assert(!typed_desc(&d, "Dual", &tracked, (U[]){0}, 1));
  // Even without a tape on this frame, a tracked argument cannot lose its index.
  Site *site = calloc(1, sizeof(Site) + 16);
  assert(site);
  site->n = 1;
  site->dst = 1;
  f->slots[0] = tracked;
  assert(!shiki_rt_value(&ctx, f, site, ARRAY | TYPED_VALUE));
  assert(logical_field(f->slots[1], 0).inner == 7);
  release(f, &f->slots[1]);
  free(site);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(counts.alloc_count == counts.free_count && counts.cow_count);
  start_workers();
  pthread_t threads[4];
  Slot *items = malloc(4096 * sizeof(Slot));
  assert(items);
  Frame local = {0};
  for (size_t i = 0; i < 4096; ++i) items[i] = make_row(&local, i, text(3));
  for (size_t i = 0; i < 4; ++i) assert(!pthread_create(&threads[i], NULL, worker, items + i * 1024));
  for (size_t i = 0; i < 4; ++i) assert(!pthread_join(threads[i], NULL));
  free(items);
  assert(literal.b.h.strong == SIZE_MAX);
  puts("abi v4 ok");
}
