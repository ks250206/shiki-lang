// ADR 0354, issue #660. Scalar positions, substring retention, the lazily
// built rank directory and its concurrent readers, against naive references.
// Build: cc -std=c99 -I $OUT_DIR tests/text.c -lm -pthread
#define _DARWIN_C_SOURCE
#define _DEFAULT_SOURCE
#ifndef TEXT_SERIAL // The JIT and single-threaded objects use plain accesses.
#define SHIKI_PARALLEL
#endif
#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static size_t scanned; // Bytes examined by position queries.
#define SHIKI_TEXT_SCAN(n) ((void)__atomic_fetch_add(&scanned, (n), __ATOMIC_RELAXED))
static int fail_malloc;
static void *test_malloc(size_t n) { return fail_malloc ? NULL : (malloc)(n); }
#define malloc(n) test_malloc(n)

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

static char trapped[256];
static U trap_code;
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  trap_code = t->code;
  snprintf(trapped, sizeof trapped, "%.*s", (int)t->len, t->message);
  return 1;
}

static Slot bytes_text(Frame *f, const char *s, size_t n) {
  Header *h = allocate_text(f, n);
  assert(h);
  if (n) memcpy(h->fields, s, n);
  return (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
}
static Slot repeated(Frame *f, const char *head, const char *unit, size_t size) {
  size_t a = strlen(head), b = strlen(unit), n = a;
  while (n + b <= size) n += b;
  char *s = (malloc)(n + 1);
  assert(s);
  memcpy(s, head, a);
  for (size_t i = a; i < n; i += b) memcpy(s + i, unit, b);
  Slot v = bytes_text(f, s, n);
  free(s);
  return v;
}
static Slot number(int64_t n) { return (Slot){.kind = INTEGER, .word = n}; }

typedef union { Site s; unsigned char room[sizeof(Site) + 8 * sizeof(U)]; } Call;
static Call call3(void) {
  Call c;
  memset(&c, 0, sizeof c);
  c.s.n = 3;
  c.s.dst = 3;
  c.s.ids[1] = 1;
  c.s.ids[2] = 2;
  return c;
}

// starts[k] is the byte offset of scalar k, starts[n] the byte length.
static size_t reference(Slot v, size_t *starts) {
  const unsigned char *p = v.ptr;
  size_t n = 0;
  for (size_t i = 0; i < v.u.len; ++i)
    if ((p[i] & 192) != 128) starts[n++] = i;
  starts[n] = v.u.len;
  return n;
}

static void slice_check(Context *ctx, Frame *f, Call *c, Slot v, const size_t *starts,
                        size_t n, int64_t i, int64_t j) {
  Slot *r = f->slots;
  r[0] = v;
  r[1] = number(i);
  r[2] = number(j);
  int valid = i >= 0 && j >= i && (uint64_t)j <= n;
  U status = shiki_rt_value(ctx, f, &c->s, 16);
  assert(status == !valid);
  if (valid) {
    assert(r[3].kind == TEXT && r[3].u.len == starts[j] - starts[i]);
    assert(!memcmp(r[3].ptr, (const char *)v.ptr + starts[i], r[3].u.len));
    assert(r[3].owner == v.owner || r[3].ptr == r[3].owner->fields);
    release(f, &r[3]);
  } else {
    char expected[256];
    snprintf(expected, sizeof expected,
             "view %" PRId64 "..<%" PRId64 " out of bounds for length %zu", i, j, n);
    assert(trap_code == 3 && !strcmp(trapped, expected));
  }
  memset(r, 0, 3 * sizeof *r);
}

// All positions of a view, and its slices with ends at most `reach` apart.
static void positions(Context *ctx, Frame *f, Slot v, size_t step) {
  size_t *starts = (malloc)((v.u.len + 1) * sizeof *starts);
  assert(starts);
  size_t n = reference(v, starts);
  Call c = call3();
  assert(length(v) == n);
  for (size_t k = 0; k <= n; ++k) {
    assert(offset(v, k) == starts[k]);
    assert(char_offset(v, (int64_t)k) == (int64_t)starts[k]);
  }
  for (size_t k = n + 1; k < n + 10; ++k)
    assert(offset(v, k) == v.u.len && char_offset(v, (int64_t)k) == -1);
  assert(char_offset(v, -1) == -1 && char_offset(v, INT64_MAX) == -1);
  for (size_t i = 0; i <= n; i += step) {
    if (n <= 64) {
      for (size_t j = 0; j <= n + 1; ++j)
        slice_check(ctx, f, &c, v, starts, n, (int64_t)i, (int64_t)j);
    } else {
      const size_t spans[] = {0, 1, 2, 63, 64, 65, 300, 1000};
      for (size_t k = 0; k < sizeof spans / sizeof *spans; ++k)
        slice_check(ctx, f, &c, v, starts, n, (int64_t)i, (int64_t)(i + spans[k]));
      slice_check(ctx, f, &c, v, starts, n, (int64_t)i, (int64_t)n);
    }
  }
  slice_check(ctx, f, &c, v, starts, n, -1, 0);
  slice_check(ctx, f, &c, v, starts, n, 1, 0);
  slice_check(ctx, f, &c, v, starts, n, 0, (int64_t)n + 1);
  slice_check(ctx, f, &c, v, starts, n, 0, INT64_MAX);
  slice_check(ctx, f, &c, v, starts, n, INT64_MIN, INT64_MAX);
  free(starts);
}

static void correctness(Context *ctx, Frame *f) {
  static const char *units[] = {
      "a", "ab\n", "\xe6\x97\xa5\xe6\x9c\xac", "\xe3\x81\x82\x62", "\xf0\x9f\x98\x80",
      // A ZWJ family, a flag, and combining marks count scalars, not clusters.
      "\xf0\x9f\x91\xa8\xe2\x80\x8d\xf0\x9f\x91\xa9\xe2\x80\x8d\xf0\x9f\x91\xa7",
      "\xf0\x9f\x87\xaf\xf0\x9f\x87\xb5", "e\xcc\x81", "a\xc3\xa9\xe3\x81\x82\xf0\x9f\x98\x80z"};
  static const size_t sizes[] = {0, 1, 7, 8, 9, 23, 24, 25, 31, 32, 255, 256, 257, 511, 512, 513,
                                 767, 4095, 4096, 4097, 5000};
  for (size_t u = 0; u < sizeof units / sizeof *units; ++u)
    for (size_t k = 0; k < sizeof sizes / sizeof *sizes; ++k)
      for (int head = 0; head < 3; ++head) {
        // The first non-ASCII byte is at the start, late, or as in the unit.
        static char lead[301];
        memset(lead, 'x', 300);
        const char *first = head == 0 ? "" : head == 1 ? "\xe3\x81\x82" : lead;
        if (head && strlen(first) > sizes[k]) continue;
        Slot v = repeated(f, first, units[u], sizes[k]);
        size_t step = sizes[k] < 600 ? 1 : 97;
        // A view first, while neither cache exists.
        size_t *starts = (malloc)((v.u.len + 1) * sizeof *starts);
        assert(starts);
        size_t n = reference(v, starts);
        for (size_t from = n; from > 0; from = from > 211 ? from - 211 : from / 2) {
          Slot w = v;
          w.ptr = (const char *)v.ptr + starts[from];
          w.u.len = v.u.len - starts[from];
          if (from % 2 && w.u.len) w.u.len = starts[from + (n - from) / 2] - starts[from];
          positions(ctx, f, w, 97);
        }
        free(starts);
        positions(ctx, f, v, step);
        assert(sizes[k] > TEXT_BLOCK || !buffer(v.owner)->index); // Never for a small text.
        release(f, &v);
      }
  // Without memory for the directory the answers are the same.
  Slot v = repeated(f, "", "\xe3\x81\x82\x62", 3000);
  fail_malloc = 1;
  assert(length(v) == 1500 && offset(v, 1001) == 2003 && !buffer(v.owner)->index);
  fail_malloc = 0;
  assert(length(v) == 1500 && buffer(v.owner)->index);
  release(f, &v);
  // A text without an owner (static data in host calls).
  Slot s = {.kind = TEXT, .ptr = "\xe3\x81\x82\x62", .u.len = 4};
  assert(length(s) == 2 && offset(s, 1) == 3 && offset(s, 2) == 4 && char_offset(s, 3) == -1);
}

// The deterministic form of the complexity test. The bytes examined by a
// loop over all positions grow with the text, not with its square.
static size_t walk(Context *ctx, Frame *f, const char *unit, size_t size, int op) {
  Slot v = repeated(f, "", unit, size), *r = f->slots;
  size_t n = length(v);
  Call c = call3();
  scanned = 0;
  for (size_t i = 0; i < n; ++i) {
    if (op == 0) {
      assert(length(v) == n);
    } else if (op == 1) {
      assert(char_offset(v, (int64_t)i) >= 0);
    } else {
      r[0] = v;
      r[1] = number((int64_t)i);
      r[2] = number((int64_t)i + 1);
      assert(!shiki_rt_value(ctx, f, &c.s, 16));
      release(f, &r[3]);
      memset(r, 0, 3 * sizeof *r);
    }
  }
  release(f, &v);
  return scanned;
}
static void linear(Context *ctx, Frame *f) {
  for (int op = 0; op < 3; ++op) {
    // Once the first query has verified the prefix nothing is scanned.
    assert(!walk(ctx, f, "abcdefgh", 1 << 16, op));
    size_t small = walk(ctx, f, "\xe3\x81\x82\x62", (1 << 14) + 100, op);
    size_t large = walk(ctx, f, "\xe3\x81\x82\x62", (1 << 17) + 100, op);
    assert(large <= 9 * small); // 8 times the positions, never 64.
    printf("scan op=%d %zu %zu\n", op, small, large);
  }
}

// `s += x` with a length query after every step: the prefix, and the
// directory across reallocations, are extended and not rebuilt each time.
static void growth(Context *ctx, Frame *f) {
  static const char *units[] = {"x", "\xe3\x81\x82"};
  for (int k = 0; k < 2; ++k) {
    Call c = call3();
    c.s.n = 2;
    c.s.imm = 1;
    Slot *r = f->slots;
    r[0] = bytes_text(f, "", 0);
    size_t unit = strlen(units[k]), steps = 40000;
    scanned = 0;
    for (size_t i = 1; i <= steps; ++i) {
      r[1] = bytes_text(f, units[k], unit);
      assert(!shiki_rt_value(ctx, f, &c.s, 20));
      release(f, &r[1]);
      assert(length(r[3]) == i);
      if (i > 5) assert(offset(r[3], i - 5) == (i - 5) * unit);
      r[0] = take(&r[3]);
    }
    assert(scanned < 4096 * steps);
    // A copy keeps its value and its own positions across an append.
    Slot before = retain(f, r[0]);
    r[1] = bytes_text(f, "\xf0\x9f\x98\x80", 4);
    assert(!shiki_rt_value(ctx, f, &c.s, 20));
    assert(before.owner != r[3].owner && length(before) == steps && length(r[3]) == steps + 1);
    assert(before.u.len == steps * unit && r[3].u.len == steps * unit + 4);
    release(f, &before);
    release(f, &r[3]);
    release(f, &r[1]);
    release(f, &r[0]);
  }
}

// Issue #660: a small part must not keep a large text alive.
static void retention(Context *ctx, Frame *f) {
  Counts counts = {0}, *saved = f->counts;
  f->counts = &counts;
  Slot *r = f->slots;
  static const char *units[] = {"abcdefgh", "\xe3\x81\x82\x62"};
  for (int k = 0; k < 2; ++k)
    for (U op = 46; op <= 117; op += 71) {
      Slot big = repeated(f, "", units[k], 1 << 20);
      Header *owner = big.owner;
      Call c = call3();
      r[0] = big;
      r[1] = number(8);
      r[2] = number(16);
      if (op == 117) {
        r[0].kind = OCTETS;
        r[0].ptr = (const char *)big.ptr + 8;
        r[0].u.len = 8;
      }
      assert(!shiki_rt_value(ctx, f, &c.s, op));
      assert(r[3].kind == TEXT && r[3].owner != owner && unique(owner));
      size_t freed = counts.free_count;
      r[0] = (Slot){0};
      release(f, &big); // The large text goes at once, the part remains.
      assert(counts.free_count == freed + 1);
      assert(!memcmp(r[3].ptr, units[k], strlen(units[k])));
      assert(buffer(r[3].owner)->capacity <= 64);
      release(f, &r[3]);
    }
  // Large parts, and parts of small texts, still share their bytes.
  for (int k = 0; k < 2; ++k) {
    Slot v = repeated(f, "", "abcdefgh", k ? 4096 : 1 << 20);
    Call c = call3();
    r[0] = v;
    r[1] = number(0);
    r[2] = number(k ? 1 : 1 << 14);
    assert(!shiki_rt_value(ctx, f, &c.s, 46));
    assert(r[3].owner == v.owner);
    release(f, &r[3]);
    // A borrowed view never allocates, however small.
    size_t made = counts.alloc_count;
    r[2] = number(1);
    assert(!shiki_rt_value(ctx, f, &c.s, 16));
    assert(r[3].owner == v.owner && counts.alloc_count == made);
    release(f, &r[3]);
    memset(r, 0, 3 * sizeof *r);
    release(f, &v);
  }
  f->counts = saved;
}

#ifndef TEXT_SERIAL
// Workers index one shared text whose caches are still empty, while another
// appends to the unpublished suffix of the same byte buffer.
typedef struct { Slot v; Context ctx; Frame *f; size_t n, seed; int writer; } Reader;
static void *concurrent(void *arg) {
  Reader *w = arg;
  Frame *f = w->f;
  Slot *r = f->slots;
  if (w->writer) {
    Call c = call3();
    r[0] = retain(f, w->v);
    r[0].kind = OCTETS;
    for (size_t i = 0; i < 2000; ++i) {
      r[1] = number((int64_t)r[0].u.len);
      r[2] = number('z');
      assert(!shiki_rt_value(&w->ctx, f, &c.s, 114));
      release(f, &r[0]);
      r[0] = take(&r[3]);
    }
    release(f, &r[0]);
    return NULL;
  }
  Call c = call3();
  for (size_t k = 0; k < 3000; ++k) {
    size_t i = (k * 7919 + w->seed) % w->n;
    r[0] = retain(f, w->v);
    if (k % 3 == 0) assert(length(r[0]) == w->n);
    if (w->seed) assert(char_offset(r[0], (int64_t)i) == (int64_t)(i / 2 * 4 + i % 2 * 3));
    r[1] = number((int64_t)i);
    r[2] = number((int64_t)i + 1);
    assert(!shiki_rt_value(&w->ctx, f, &c.s, 16));
    if (w->seed) assert(!memcmp(r[3].ptr, i % 2 ? "b" : "\xe3\x81\x82", i % 2 ? 1 : 3));
    release(f, &r[3]);
    release(f, &r[0]);
  }
  return NULL;
}
// ADR 0420. These live in read-only storage, including the prefix and
// rank-cache fields. Both static and dynamic parents may own static children.
static const struct { Buffer h; char text[521]; size_t marks[3]; } literal = {
  {.h = {.strong = SIZE_MAX, .layout = PAYLOAD_IMMORTAL}, .capacity = sizeof literal - sizeof(Buffer), .text_len = 520,
   .desc.stride = 1, .ascii_prefix = 1}, "a雪", {0, 254, 510}
};
static const struct { Buffer h; char name[5]; } leaf = {
  {.h = {.strong = SIZE_MAX, .layout = PAYLOAD_IMMORTAL, .depth = 1}, .desc.stride = sizeof(Slot)}, "Leaf"
};

static void *share_literals(void *arg) {
  Slot *shared = arg;
  Counts counts = {0};
  Frame f = {.counts = &counts};
  assert(workers_started());
  for (int i = 0; i < 5000; ++i) {
    Slot text = retain(&f, shared[0]), tree = retain(&f, shared[1]);
    assert(!sole(&text) && !sole(&tree));
    assert(length(text) == 518 && offset(text, 2) == 4);
    assert(!buffer(text.owner)->index && depth(tree) == 1);
    Slot part;
    assert(text_part(&f, text, 1, 4, &part) && length(part) == 1);
    release(&f, &part);
    release(&f, &text);
    release(&f, &tree);
    Slot x = retain(&f, shared[2]), y = retain(&f, shared[3]);
    release(&f, &x);
    release(&f, &y);
  }
  assert(!counts.alloc_count && !counts.free_count);
  assert(counts.retain_count == 10000 && counts.release_count == 10000);
  return NULL;
}

static void transition(Frame *f) {
  assert(!workers_started());
  Slot shared[] = {
    {.kind = TEXT, .owner = (Header *)&literal.h, .ptr = literal.text, .u.len = 520},
    {.kind = VARIANT, .owner = (Header *)&leaf.h, .ptr = leaf.name},
    bytes_text(f, "before", 6), {0}
  };
  // The first ABI v3 literal format ended after the NUL.
  static const struct { Buffer h; char text[521]; } old = {
    {.h = {.strong = SIZE_MAX, .layout = PAYLOAD_IMMORTAL}, .capacity = 520, .text_len = 520,
     .desc.stride = 1, .ascii_prefix = 1}, "a雪"
  };
  Slot unindexed = {.kind = TEXT, .owner = (Header *)&old.h, .ptr = old.text, .u.len = 520};
  assert(length(unindexed) == 518 && offset(unindexed, 517) == 519);
  // The remaining NULs are scalars too. Every offset query must scan
  // at most one block, even near the end of the read-only allocation.
  for (size_t i = 0; i < 518; ++i) {
    scanned = 0;
    assert(offset(shared[0], i) == (i < 2 ? i : i + 2));
    assert(scanned <= TEXT_BLOCK);
  }
  Slot view;
  assert(text_part(f, shared[0], 259, 520, &view));
  assert(view.owner == shared[0].owner && length(view) == 261 && offset(view, 258) == 258);
  release(f, &view);
  Slot copy = retain(f, shared[2]);
  assert(!sole(&copy));
  release(f, &copy);
  assert(sole(&shared[2]) && !workers_started());
  start_workers();
  shared[3] = bytes_text(f, "after", 5);
  pthread_t jobs[4];
  for (int i = 0; i < 4; ++i) assert(!pthread_create(&jobs[i], NULL, share_literals, shared));
  for (int i = 0; i < 4; ++i) assert(!pthread_join(jobs[i], NULL));
  start_workers();
  assert(workers_started() && sole(&shared[2]) && sole(&shared[3]));
  Header *container = allocate_fixed(f, 2);
  assert(container);
  container->len = 2;
  container->fields[0] = shared[0];
  container->fields[1] = shared[1];
  release(f, &(Slot){.owner = container});
  for (int i = 0; i < 4; ++i) release(f, &shared[i]);
}

static void threads(Context *ctx, Frame *f) {
  enum { WIDTH = 6 };
  for (int round = 0; round < 40; ++round) {
    int ascii = round % 4 == 3;
    size_t n = 20000;
    Header *h = allocate(f, 1 << 16, 1);
    assert(h);
    for (size_t i = 0; i < n / 2; ++i)
      memcpy((char *)h->fields + 4 * i, ascii ? "abcd" : "\xe3\x81\x82\x62", 4);
    buffer(h)->text_len = 2 * n;
    Slot v = {.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = 2 * n};
    Reader workers[WIDTH];
    pthread_t ids[WIDTH];
    Site params = {.imm = 4};
    for (int i = 0; i < WIDTH; ++i) {
      workers[i] = (Reader){.v = v, .n = ascii ? 2 * n : n, .seed = ascii ? 0 : (size_t)i + 1,
                            .writer = i == 0};
      workers[i].f = shiki_rt_frame(ctx, NULL, NULL, NULL, &params);
    }
    for (int i = 0; i < WIDTH; ++i) assert(!pthread_create(ids + i, NULL, concurrent, workers + i));
    for (int i = 0; i < WIDTH; ++i) {
      assert(!pthread_join(ids[i], NULL));
      shiki_rt_finish(workers[i].f, NULL, NULL, NULL, UINT32_MAX, 0);
    }
    assert(unique(h) && length(v) == (ascii ? 2 * n : n));
    release(f, &v);
  }
}

#endif

static void utf8_validation(Context *ctx, Frame *f) {
  static const struct { const unsigned char bytes[16]; size_t len; int valid; } cases[] = {
      {{0}, 0, 1},
      {{0x00, 0x41, 0x00}, 3, 1},
      {{'0','1','2','3','4','5','6','7','8'}, 9, 1},
      {{0xef, 0xbb, 0xbf, 'A'}, 4, 1},
      {{0xc2, 0x80}, 2, 1},
      {{0xdf, 0xbf}, 2, 1},
      {{0xe0, 0xa0, 0x80}, 3, 1},
      {{0xed, 0x9f, 0xbf}, 3, 1},
      {{0xee, 0x80, 0x80}, 3, 1},
      {{0xef, 0xbf, 0xbf}, 3, 1},
      {{0xf0, 0x90, 0x80, 0x80}, 4, 1},
      {{0xf4, 0x8f, 0xbf, 0xbf}, 4, 1},
      {{0x80}, 1, 0},
      {{0xbf}, 1, 0},
      {{0xc0}, 1, 0},
      {{0xc1}, 1, 0},
      {{0xc0, 0xaf}, 2, 0},
      {{0xc1, 0xbf}, 2, 0},
      {{0xe0, 0x80, 0xaf}, 3, 0},
      {{0xe0, 0x9f, 0xbf}, 3, 0},
      {{0xf0, 0x80, 0x80, 0xaf}, 4, 0},
      {{0xf0, 0x8f, 0xbf, 0xbf}, 4, 0},
      {{0xed, 0xa0, 0x80}, 3, 0},
      {{0xed, 0xbf, 0xbf}, 3, 0},
      {{0xf4, 0x90, 0x80, 0x80}, 4, 0},
      {{0xc2}, 1, 0},
      {{0xe2, 0x82}, 2, 0},
      {{0xf0, 0x9f, 0x98}, 3, 0},
      {{0xf5, 0x80, 0x80, 0x80}, 4, 0},
      {{0xff}, 1, 0},
  };
  Call c = call3();
  c.s.n = 1;
  Slot *r = f->slots;
  for (size_t i = 0; i < sizeof cases / sizeof *cases; ++i) {
    assert(valid_utf8(cases[i].bytes, cases[i].len) == cases[i].valid);
    Header *h = allocate(f, cases[i].len, 1);
    assert(h);
    if (cases[i].len) memcpy(h->fields, cases[i].bytes, cases[i].len);
    r[0] = (Slot){.kind = OCTETS, .owner = h, .ptr = h->fields, .u.len = cases[i].len};
    assert(!shiki_rt_value(ctx, f, &c.s, 263));
    assert(r[3].kind == BOOLEAN && r[3].word == cases[i].valid);
    r[3] = (Slot){0};
    release(f, &r[0]);
  }
  // Sliced OCTETS view starting inside a buffer with invalid outer bytes.
  unsigned char wrapped[16] = {0xff, 'a','b','c','d','e','f','g','h','i', 0xe6, 0x9d, 0xb1, 0x80};
  Header *h = allocate(f, 14, 1);
  assert(h);
  memcpy(h->fields, wrapped, 14);
  r[0] = (Slot){.kind = OCTETS, .owner = h, .ptr = (const unsigned char *)h->fields + 1, .u.len = 12};
  assert(!shiki_rt_value(ctx, f, &c.s, 263));
  assert(r[3].kind == BOOLEAN && r[3].word == 1);
  r[3] = (Slot){0};
  r[0].u.len = 11; // Truncates final 3-byte char.
  assert(!shiki_rt_value(ctx, f, &c.s, 263));
  assert(r[3].kind == BOOLEAN && r[3].word == 0);
  r[3] = (Slot){0};
  release(f, &r[0]);
}

// ADR 0442. Count physical requests too: an owner count alone would miss
// a temporary printer buffer, traversal stack or separate payload.
static void fused_text(Context *ctx, Frame *f) {
  Counts counts = {0}, *saved = f->counts;
  f->counts = &counts;
  Call c = call3();
  Slot *r = f->slots;
  r[0] = number(INT64_MIN);
  r[1] = (Slot){.kind = TEXT, .ptr = ":", .u.len = 1};
  r[2] = number(INT64_MAX);
  const char expected[] = "-9223372036854775808:9223372036854775807";
  assert(!shiki_rt_value(ctx, f, &c.s, 264));
  assert(counts.alloc_count == 1 && counts.malloc_count == 1);
  assert(!counts.calloc_count && !counts.realloc_count);
  assert(counts.copy_bytes == sizeof expected - 1);
  assert(r[3].u.len == sizeof expected - 1 && !memcmp(r[3].ptr, expected, r[3].u.len));

  // A failed growth leaves the original slot and its contents untouched.
  r[0] = take(&r[3]);
  c.s.imm = 1;
  fail_malloc = 1;
  assert(shiki_rt_value(ctx, f, &c.s, 264));
  fail_malloc = 0;
  assert(r[0].owner && !memcmp(r[0].ptr, expected, r[0].u.len));
  assert(!shiki_rt_value(ctx, f, &c.s, 264));
  assert(!r[0].owner && counts.alloc_count == 1);
  assert(r[3].u.len == sizeof expected - 1 + 20);
  // A duplicate operand must remain readable through the final copy.
  r[0] = take(&r[3]);
  c.s.ids[2] = 0;
  assert(!shiki_rt_value(ctx, f, &c.s, 264));
  assert(r[3].u.len == 2 * r[0].u.len + 1);
  assert(!memcmp(r[3].ptr, r[0].ptr, r[0].u.len));
  assert(!memcmp((const char *)r[3].ptr + r[0].u.len + 1, r[0].ptr, r[0].u.len));
  release(f, &r[3]);
  release(f, &r[0]);
  assert(counts.free_count == counts.alloc_count);
  f->counts = saved;
}

static void char_parts(Context *ctx, Frame *f) {
  Slot *r = f->slots;
  Call c = call3();
  r[0] = (Slot){.kind = CHARACTER, .word = 0};
  r[1] = (Slot){.kind = CHARACTER, .word = 0x1f600};
  r[2] = (Slot){.kind = CHARACTER, .word = 0x10ffff};
  const char expected[] = "\0\xf0\x9f\x98\x80\xf4\x8f\xbf\xbf";
  assert(!shiki_rt_value(ctx, f, &c.s, 264));
  assert(r[3].u.len == sizeof expected - 1 && !memcmp(r[3].ptr, expected, r[3].u.len));
  release(f, &r[3]);

  c.s.n = 1;
  Slot chars[9];
  for (size_t i = 0; i < 9; ++i) chars[i] = r[i % 3];
  r[0] = (Slot){.kind = ARRAY, .ptr = chars, .u.len = 9};
  fail_malloc = 1;
  assert(shiki_rt_value(ctx, f, &c.s, 264) && trap_code == 7);
  fail_malloc = 0;
  assert(!r[3].owner && r[0].ptr == chars);
  assert(!shiki_rt_value(ctx, f, &c.s, 264));
  assert(r[3].u.len == 27 && length(r[3]) == 9);
  for (size_t i = 0; i < 27; i += 9)
    assert(!memcmp((const char *)r[3].ptr + i, expected, 9));
  release(f, &r[3]);
  r[0].u.len = SIZE_MAX;
  assert(shiki_rt_value(ctx, f, &c.s, 264) && trap_code == 7);
  memset(r, 0, 3 * sizeof *r);
}

int main(void) {
  assert(sizeof(Header) == 40);
  Context ctx = {0};
  Site params = {.imm = 4};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, NULL, &params);
  assert(f);
  fused_text(&ctx, f);
  char_parts(&ctx, f);
  correctness(&ctx, f);
  utf8_validation(&ctx, f);
  linear(&ctx, f);
  growth(&ctx, f);
  retention(&ctx, f);
#ifndef TEXT_SERIAL
  transition(f);
  threads(&ctx, f);
#endif
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  puts("text ok");
  return 0;
}
