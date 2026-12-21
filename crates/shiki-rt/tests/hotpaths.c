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
#include "../c/collections.c"

U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  (void)t;
  abort();
}

static Slot text(Frame *f, const char *s) {
  size_t n = strlen(s);
  Header *h = allocate_text(f, n);
  assert(h);
  memcpy(h->fields, s, n);
  return (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
}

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
  assert(value_compare(r[1], r[3], 1, &cmp) && !cmp);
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

static void change(Frame *f, Slot *tree, Slot k, Slot v, int remove) {
  Slot result;
  assert(edit_tree(f, *tree, 1, k, v, remove, &result) == 1);
  release(f, tree);
  *tree = result;
}

static void maps(Frame *f) {
  Slot root = {0}, v;
  for (int i = 2047; i >= 0; --i) change(f, &root, number(i), number(-i), 0);
  assert(tree_size(root) == 2048 && !depth(root));
  Header *owner = root.owner;
  assert(prepare_order(root));
  assert(project(root, 2).word == 1024);
  assert(project(project(root, 4), 2).word == 512);
  assert(project(project(root, 5), 2).word == 1536);
  Slot snap = retain(f, root);
  change(f, &root, number(5), number(33), 0);
  assert(root.owner != owner && snap.owner == owner);
  assert(get_tree(f, snap, number(5), 32, &v) && project(v, 0).word == -5);
  owner = root.owner;
  for (int i = 0; i < 2048; i += 2) change(f, &root, number(i), number(0), 1);
  for (int i = 0; i < 2048; ++i) {
    assert(get_tree(f, root, number(i), 32, &v));
    assert(v.word == (i & 1));
    change(f, &root, number(i), number(-i), 0);
  }
  assert(root.owner == owner && prepare_order(root));
  Header a = {.descriptor = "@WgMap", .fields = &root};
  Header b = {.descriptor = "@WgMap", .fields = &snap};
  Slot m = {.kind = RECORD, .u.len = 1, .owner = &a};
  Slot n = {.kind = RECORD, .u.len = 1, .owner = &b};
  int64_t cmp;
  assert(value_compare(m, n, 0, &cmp) && !cmp);
  assert(value_compare(m, n, 1, &cmp) && !cmp);
  uint64_t x, y;
  assert(hash_key(m, &x) && hash_key(n, &y) && x == y);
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
  Header packed_owner = {.descriptor = int_lanes, .strong = 1};
  Header plain_owner = {.strong = 1};
  Slot p = {.kind = ARRAY, .owner = &packed_owner, .ptr = packed, .u.len = 2};
  Slot q = {.kind = ARRAY, .owner = &plain_owner, .ptr = slots, .u.len = 2};
  change(f, &root, p, number(99), 0);
  assert(get_tree(f, root, q, 32, &v) && project(v, 0).word == 99);
  release(f, &root);
  assert(packed_owner.strong == 1);
  Slot real = {.kind = FLOAT64, .word = INT64_C(0x7ff8000000000001)};
  change(f, &root, real, number(1), 0);
  real.word++;
  change(f, &root, real, number(2), 0);
  assert(tree_size(root) == 1 && get_tree(f, root, real, 32, &v) && project(v, 0).word == 2);
  real.word = 0;
  change(f, &root, real, number(3), 0);
  real.word = INT64_MIN;
  change(f, &root, real, number(4), 0);
  assert(tree_size(root) == 3 && prepare_order(root));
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
  assert(char_offset(r[0], 3) == 3 && r[0].owner->ascii_prefix == 3);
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

int main(void) {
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
  Frame *root = shiki_rt_frame(&ctx, NULL, NULL, &counts, &params);
  maps(root);
  text_views(&ctx, root);
  dense_arrays(&ctx, root, INTEGER);
  dense_arrays(&ctx, root, BOOLEAN);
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
    assert(r[2].owner == h && h->capacity >= r[2].u.len);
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
  for (int pass = 0; pass < 2; pass++) {
    for (int i = 1; i <= 2048; i++) {
      params.imm = i == 1024 ? 20000 : 17;
      Frame *f = shiki_rt_frame(&ctx, frames[i - 1], NULL, &counts, &params);
      assert(f && !f->slots[0].word && !f->slots[f->n - 1].owner);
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
  }
  shiki_rt_finish(root, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(counts.alloc_count == counts.free_count);
}
