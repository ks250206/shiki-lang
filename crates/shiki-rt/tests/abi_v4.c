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
  Header *h = allocate_shape(f, &d, NULL);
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
  s->dst = 7;
  assert(seq_reverse(f, s, r[2], 2) == 1);
  assert(storage(r[7].owner) == expected && value_compare(NULL, logical_field(r[7], 0), y, 0, &cmp) && !cmp);
  release(f, &r[7]);
  int64_t keys[] = {2, 1};
  Desc words = describe(8);
  words.storage = int_lanes;
  Header kh = {.desc = &words};
  Slot order = {.kind = ARRAY, .owner = &kh, .ptr = keys, .u.len = 2};
  assert(seq_sort(f, s, r[2], order) == 1);
  assert(storage(r[7].owner) == expected && value_compare(NULL, logical_field(r[7], 1), x, 0, &cmp) && !cmp);
  release(f, &r[7]);
  assert(seq_concat(f, s, r[5], r[2]) == 1);
  assert(storage(r[7].owner) == expected && value_compare(NULL, logical_field(r[7], 1), x, 0, &cmp) && !cmp);
  release(f, &r[7]);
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

static void scaling(Frame *f) {
  enum { N = 20000 };
  Slot *r = f->slots;
  Context ctx = {0};
  Site *s = calloc(1, sizeof(Site) + 32);
  assert(s);
  s->dst = 1;
  s->n = 1;
  ((unsigned char *)&s->ids[1])[0] = 1;
  Desc d;
  assert(element_desc(text(3), &d));
  Header *h = new_elements(f, d, N);
  assert(h);
  for (size_t i = 0; i < N; ++i) {
    write_element(f, h, i, text(i % 4));
    ++h->len;
  }
  size_t copies = f->counts->copy_bytes, cow = f->counts->cow_count;
  r[0] = array_view(h);
  for (size_t i = N; i; --i) {
    --r[0].u.len;
    assert(!shiki_rt_value(&ctx, f, s, 21 | 128));
    release(f, &r[0]); // CoW leaves the moved source for frame cleanup.
    r[0] = take(&r[1]);
    assert(r[0].u.len == i - 1 && r[0].owner->len == i - 1);
  }
  assert(f->counts->copy_bytes - copies <= N * sizeof(View));
  release(f, &r[0]);

  // A deeper sentinel makes every replacement except the last irrelevant
  // to the maximum. Shorten the deepest element too, then verify the cache.
  Slot shallow = make_row(f, 1, text(3));
  Slot mid = make_row(f, 2, shallow);
  Slot deep = make_row(f, 3, mid);
  Slot a = make_row(f, 4, shallow), b = make_row(f, 5, mid), c = make_row(f, 6, deep);
  assert(element_desc(a, &d));
  h = new_elements(f, d, N);
  assert(h);
  for (size_t i = 0; i < N; ++i) {
    write_element(f, h, i, i == N - 1 ? c : b);
    ++h->len;
  }
  s->n = 3;
  s->imm = 1;
  r[0] = array_view(h);
  for (size_t i = 0; i < N; ++i) {
    Slot out = {0};
    assert(write_compact(f, s, &out, r[0], a, i, 0, NULL) == 1);
    assert(out.owner == h && h->depth == (i + 1 == N ? 3 : 5));
    release(f, &out);
  }
  assert(buffer(h)->text_len > N / 2 && f->counts->cow_count == cow);
  release(f, &r[0]);
  release(f, &a);
  release(f, &b);
  release(f, &c);
  release(f, &deep);
  release(f, &mid);
  release(f, &shallow);
  free(s);
}

static void selected_options(Frame *f) {
  enum { N = 4096 };
  Slot some = text(3), none = {.kind = NICHE_OPT};
  some.kind = NICHE_OPT;
  some.inner = TEXT;
  Desc d;
  assert(element_desc(some, &d));
  Header *data = new_elements(f, d, N + 1);
  Header *ids = allocate_lanes(f, N, sizeof(int64_t));
  assert(data && ids);
  ids->desc->storage = int_lanes;
  ids->len = 0;
  for (size_t i = 0; i <= N; ++i) {
    write_element(f, data, i, i % 3 ? some : none);
    ++data->len;
    if (i < N) ((int64_t *)ids->fields)[i] = N - 1 - i;
  }
  Slot source = array_view(data), order = array_view(ids), out = {0};
  source.ptr = element_at(data, 1);
  source.u.len = order.u.len = N;
  assert(df_kernel(f, &out, DF_TAKE, DF_TEXT, source, order, none, none) == 1);
  assert(text_selection(out));
  release(f, &source);
  release(f, &order);
  for (size_t i = 0; i < N; ++i) {
    Slot value = retain(f, array_item(out, i));
    assert(value.kind == NICHE_OPT && niche_some(value) == ((N - i) % 3 != 0));
    if (value.inner) assert(value.u.len == 3 && !memcmp(value.ptr, "abc", 3));
    release(f, &value);
  }
  release(f, &out);
}

// Compare both sides of the radix threshold to the structural comparator.
// The sentinels are outside the view, and equal keys must keep their indices.
static void tuple_order(void) {
  const int64_t limits[] = {INT64_MIN, INT64_MAX, -1, 0, 1};
  // Both zeros, and NaNs of each sign and kind, which tie after infinity.
  const int64_t reals[] = {0, INT64_MIN, fmBits(1.5), fmBits(-INFINITY), fmBits(INFINITY),
                           INT64_C(0x7ff8000000000000), -1, INT64_C(0x7ff0000000000001)};
  int64_t rows[133][2] = {{0}};
  Desc d = {.storage = ROWS, .stride = 16, .arity = 2, .static_depth = 1,
            .kinds = {INTEGER, INTEGER}, .name = ""};
  Header h = {.desc = &d, .fields = (Slot *)(void *)rows, .len = 133};
  Slot xs = {.kind = ARRAY, .owner = &h, .ptr = rows + 1};
  assert(seq_scalar_pairs(xs));
  d.kinds[1] = FLOAT64;
  assert(seq_scalar_pairs(xs));
  d.kinds[1] = CHARACTER;
  assert(!seq_scalar_pairs(xs));
  d.kinds[1] = INTEGER;
  d.name = "Row";
  assert(!seq_scalar_pairs(xs));
  d.name = "";
  for (size_t kinds = 0; kinds < 4; ++kinds)
  for (size_t pattern = 0; pattern < 4; ++pattern) {
    d.kinds[0] = kinds & 1 ? FLOAT64 : INTEGER;
    d.kinds[1] = kinds & 2 ? FLOAT64 : INTEGER;
    for (size_t i = 1; i <= 131; ++i) {
      rows[i][0] = pattern == 0 ? limits[i % 5] : pattern == 1 ? (int64_t)(i % 3) : 0;
      rows[i][1] = pattern == 0 ? limits[(i / 5) % 5] : pattern == 1 ? (int64_t)(i % 7)
                 : pattern == 2 ? (int64_t)(i / 4) : 0;
      if (!pattern && kinds & 1) rows[i][0] = reals[i % 8];
      if (!pattern && kinds & 2) rows[i][1] = reals[i / 8 % 8];
    }
    const size_t sizes[] = {1, 3, 63, 64, 65, 131};
    for (size_t k = 0; k < sizeof sizes / sizeof *sizes; ++k) {
      Counts c = {0};
      size_t n = xs.u.len = sizes[k];
      SeqKey *block, *order = seq_order(&c, xs, n, &block);
      assert(order && c.calloc_count == (n >= 64));
      if (pattern >= 2 && n < 64) assert(order == block && !c.copy_bytes);
      for (size_t j = 1; j < n; ++j) {
        size_t a = order[j - 1].at, b = order[j].at;
        int64_t cmp;
        assert(a < n && b < n && value_compare(NULL, array_item(xs, a), array_item(xs, b), 1, &cmp));
        assert(cmp < 0 || (!cmp && a < b));
      }
      free(block);
    }
  }
}

int main(void) {
  tuple_order();
  Counts counts = {0};
  Context ctx = {0};
  Site params = {.imm = 8};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &counts, &params);
  chain(f);
  selected_options(f);
  scaling(f);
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
  arrays(f, (Slot){.kind = INLINE, .ptr = "Some", .inner = INTEGER, .word = 1, .u.len = 7},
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
