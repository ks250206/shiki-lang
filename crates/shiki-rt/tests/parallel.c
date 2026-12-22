// ADR 0327, issue #608. Drive shiki_rt_parallel with hand-written kernels
// that follow the compiled frame protocol. Checks owned input windows, the
// logical copy fallback, CoW of a shared input, earliest-range traps and
// balanced teardown after setup, spawn and worker failures.
// Build: cc -std=c99 -I $OUT_DIR tests/parallel.c -lm -lpthread
#define _DARWIN_C_SOURCE
#define _DEFAULT_SOURCE
#define SHIKI_PARALLEL
#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

// Fault injection. The n-th allocation after arming returns NULL once.
static long budget = -1;
static int armed(void) {
  if (__atomic_load_n(&budget, __ATOMIC_ACQUIRE) < 0) return 0;
  return __atomic_fetch_sub(&budget, 1, __ATOMIC_ACQ_REL) == 0;
}
static void *test_malloc(size_t n) { return armed() ? NULL : (malloc)(n); }
static void *test_calloc(size_t n, size_t s) { return armed() ? NULL : (calloc)(n, s); }
#define malloc(n) test_malloc(n)
#define calloc(n, s) test_calloc(n, s)

// Spawn failures, by worker index within one shiki_rt_parallel call.
static unsigned long spawn_fail_mask;
static unsigned spawn_index;
static int test_pthread_create(pthread_t *t, const pthread_attr_t *a,
                               void *(*fn)(void *), void *arg) {
  if (spawn_index < 64 && (spawn_fail_mask >> spawn_index++) & 1) return EAGAIN;
  return (pthread_create)(t, a, fn, arg);
}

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

// The thread-local subset of startup.c used by parallel.c.
static __thread int in_worker;
static __thread U callers[DEPTH];
static __thread int failed;
typedef struct {
  U count, frames[LIMIT];
  char code[16];
  const void *loc;
  char *message;
  size_t len;
} Pending;
static __thread Pending pending;

U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  if (failed) return 1;
  failed = 1;
  pending.count = 1;
  pending.frames[0] = t->span.start;
  snprintf(pending.code, sizeof pending.code, "%u", t->code);
  pending.message = (malloc)(t->len ? t->len : 1);
  if (pending.message) {
    memcpy(pending.message, t->message, t->len);
    pending.len = t->len;
  }
  return 1;
}

// Eight CPUs on every host, so 512 elements use two ranges and larger
// inputs up to eight, also on a one-CPU runner.
#define CPUS 8
#define pthread_create test_pthread_create
#define sysconf(key) CPUS
#include "../c/parallel.c"
#undef sysconf
#undef pthread_create

enum { MAP, RETURN_INPUT, MUTATE, TRAP };

// What the kernels observed. A window keeps the source owner.
static Header *source;
static U source_kind;
static size_t windows, copies, cows;

static int ns_sleep(long ns) {
  struct timespec t = {0, ns};
  return nanosleep(&t, NULL);
}

static void observe(Slot xs) {
  if (xs.owner == source) {
    assert(xs.kind == source_kind && !xs.borrowed);
    const char *base = (const char *)source->fields;
    assert((const char *)xs.ptr >= base);
    assert((size_t)((const char *)xs.ptr - base) % source->stride == 0);
    __atomic_add_fetch(&windows, 1, __ATOMIC_RELAXED);
  } else {
    assert(xs.kind == ARRAY && lane_width(xs) == sizeof(Slot));
    __atomic_add_fetch(&copies, 1, __ATOMIC_RELAXED);
  }
}

// The compiled kernels' frame protocol: retain both arguments, write slot
// 2 to the caller's destination on success and release the frame on every
// edge. A negative Int traps at site -value; an odd site first waits so
// that later ranges finish first.
static const struct {
  int64_t imm;
  Span span;
  U dst, n, ids[2];
  unsigned char borrows[4];
} params = {6, {0}, 0, 2, {0, 1}, {0}};
static const struct {
  int64_t imm;
  Span span;
  U dst, n, ids[3];
  unsigned char moves[4];
} set_first = {1, {0}, 5, 3, {0, 3, 4}, {1, 0, 0, 0}};

static U kernel(Context *ctx, Frame *parent, const Site *call, int64_t *out, Counts *counts) {
  (void)out;
  Frame *f = shiki_rt_frame(ctx, parent, call, counts, (const Site *)&params);
  if (!f) return 1;
  Slot *r = f->slots;
  observe(r[0]);
  int64_t mode = r[1].word;
  if (mode == RETURN_INPUT) {
    r[2] = take(&r[0]);
    shiki_rt_finish(f, parent, call, NULL, 2, 1);
    return 0;
  }
  if (mode == MUTATE) {
    Header *before = r[0].owner;
    r[3] = (Slot){.kind = INTEGER};
    r[4] = (Slot){.kind = INTEGER, .word = 99};
    if (shiki_rt_value(ctx, f, (const Site *)&set_first, 128 | 17)) goto fail;
    // The input is shared with the caller, so the update must copy.
    assert(r[5].owner && r[5].owner != before);
    __atomic_add_fetch(&cows, 1, __ATOMIC_RELAXED);
    r[2] = take(&r[5]);
    shiki_rt_finish(f, parent, call, NULL, 2, 1);
    return 0;
  }
  size_t n = r[0].u.len;
  Header *h = allocate(f, n, sizeof(Slot));
  if (!h) {
    report(ctx, call, 7, "allocation failed");
    goto fail;
  }
  h->depth = depth(r[0]);
  r[2] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
  for (size_t i = 0; i < n; ++i) {
    Slot v = logical_field(r[0], i);
    if (mode == TRAP && v.kind == INTEGER && v.word < 0) {
      U site = (U)-v.word;
      if (site & 1) ns_sleep(30 * 1000 * 1000);
      Trap t = {2, {0, site, site}, "division by zero", 16, 0};
      shiki_rt_trap(ctx, &t);
      goto fail;
    }
    h->fields[h->len++] = retain(f, v);
  }
  r[2].u.len = h->len;
  shiki_rt_finish(f, parent, call, NULL, 2, 1);
  return 0;
fail:
  shiki_rt_finish(f, parent, call, NULL, UINT32_MAX, 0);
  return 1;
}

static size_t width_for(size_t n) {
  long cpus = CPUS;
  size_t blocks = (n + 255) / 256;
  size_t width = cpus > 64 ? 64 : cpus > 1 ? (size_t)cpus : 1;
  return n < 512 ? 1 : width > blocks ? blocks : width;
}
static size_t range_start(size_t i, size_t width, size_t n) {
  return (i * ((n + 255) / 256) / width) * 256;
}

static const struct {
  int64_t imm;
  Span span;
  U dst, n, ids[2];
  unsigned char moves[4];
} call = {0, {0}, 2, 2, {0, 1}, {0}};

static Context ctx;
static Counts counts;

static void reset_trap(void) {
  (free)(pending.message);
  memset(&pending, 0, sizeof pending);
  failed = 0;
}

// Run the call on a fresh parent frame. Slots 0 and 1 are the arguments.
static U run(Frame *p, Slot xs, int64_t mode, int serial) {
  windows = copies = cows = 0;
  spawn_index = 0;
  p->slots[0] = retain(p, xs);
  p->slots[1] = (Slot){.kind = CLOSURE, .word = mode};
  in_worker = serial;
  U status = shiki_rt_parallel(&ctx, p, (const Site *)&call, kernel, &counts);
  in_worker = 0;
  release(p, &p->slots[0]);
  return status;
}

static int same(Slot a, Slot b) {
  if (a.kind != b.kind) return 0;
  if (a.kind == VARIANT && pair_storage(a))
    return pair_storage(b) && !memcmp(a.ptr, b.ptr, sizeof(ComplexPair));
  return a.word == b.word && a.owner == b.owner && a.ptr == b.ptr && a.u.len == b.u.len &&
         a.inner == b.inner;
}

typedef struct {
  size_t strong, len, capacity, stride;
  U depth;
  const char *descriptor;
  Slot *fields;
  unsigned char *bytes;
  size_t size;
} Snapshot;
static Snapshot snapshot(Header *h, size_t size) {
  Snapshot s = {h->strong, h->len, h->capacity, h->stride, h->depth, h->descriptor, h->fields,
                (malloc)(size), size};
  assert(s.bytes);
  memcpy(s.bytes, h->fields, size);
  return s;
}
static void unchanged(Header *h, Snapshot *s) {
  assert(h->strong == s->strong && h->len == s->len && h->capacity == s->capacity);
  assert(h->stride == s->stride && h->depth == s->depth && h->descriptor == s->descriptor);
  assert(h->fields == s->fields && !memcmp(h->fields, s->bytes, s->size));
  (free)(s->bytes);
}

// Map every supported (window) or fallback (copy) input in parallel and
// serially. Both must produce the same logical elements, the parallel
// kernels must see the expected representation and the source must be
// untouched. `size` is the source buffer's byte size.
static void check(const char *name, Slot xs, size_t size, int window) {
  size_t n = xs.u.len, width = width_for(n);
  Header *h = xs.owner;
  Site frame = {.imm = 3};
  Snapshot before = snapshot(h, size);
  source = h;
  source_kind = xs.kind;
  for (int64_t mode = MAP; mode <= RETURN_INPUT; ++mode) {
    Frame *serial = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
    Frame *par = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
    assert(!run(serial, xs, mode, 1));
    assert(windows == 1 && !copies);
    size_t allocs = counts.alloc_count;
    assert(!run(par, xs, mode, 0));
    allocs = counts.alloc_count - allocs;
    if (width > 1) {
      assert(window ? windows == width && !copies : copies == width && !windows);
      // A window adds no allocation. A map allocates each range's output
      // and the combined result; a copy also allocates each range's input.
      size_t outputs = mode == MAP ? width : 0;
      assert(allocs == outputs + 1 + (window ? 0 : width));
    }
    Slot a = serial->slots[2], b = par->slots[2];
    assert(logical_len(a) == n && logical_len(b) == n);
    for (size_t i = 0; i < n; ++i) assert(same(logical_field(a, i), logical_field(b, i)));
    assert(depth(a) == depth(b));
    shiki_rt_finish(par, NULL, NULL, NULL, UINT32_MAX, 0);
    shiki_rt_finish(serial, NULL, NULL, NULL, UINT32_MAX, 0);
  }
  unchanged(h, &before);
  printf("%-12s n=%-5zu width=%-2zu %s\n", name, n, width,
         width < 2 ? "serial" : window ? "window" : "copy");
}

static Slot packed(Frame *f, size_t n, const char *descriptor, size_t stride, U depth_) {
  Header *h = allocate(f, n, stride);
  assert(h);
  h->descriptor = descriptor;
  h->depth = depth_;
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}

static Slot ints(Frame *f, size_t n, int64_t base) {
  Slot a = packed(f, n, int_lanes, sizeof(int64_t), 1);
  for (size_t i = 0; i < n; ++i) ((int64_t *)a.owner->fields)[i] = base + (int64_t)i;
  return a;
}

static Slot text(Frame *f, const char *s) {
  size_t n = strlen(s);
  Header *h = allocate_text(f, n);
  assert(h);
  memcpy(h->fields, s, n);
  return (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
}

static void representations(Frame *f) {
  static const size_t sizes[] = {511, 512, 513, 4095, 4096, 4097, 65536};
  for (size_t k = 0; k < sizeof sizes / sizeof *sizes; ++k) {
    size_t n = sizes[k];
    int window = n >= 512;
    Slot a = ints(f, n, -7);
    check("Int", a, n * 8, window);
    release(f, &a);

    a = packed(f, n, bool_lanes, 1, 1);
    for (size_t i = 0; i < n; ++i) ((uint8_t *)a.owner->fields)[i] = (i * 7) % 3 == 0;
    check("Bool", a, n, window);
    release(f, &a);

    a = packed(f, n, wide_lanes, sizeof(double), 1);
    for (size_t i = 0; i < n; ++i) ((double *)a.owner->fields)[i] = (double)i / 3.0 - 1.5;
    check("F64", a, n * 8, window);
    release(f, &a);

    a = packed(f, n, narrow_lanes, sizeof(float), 1);
    for (size_t i = 0; i < n; ++i) ((float *)a.owner->fields)[i] = (float)i * 0.5f;
    check("F64 narrow", a, n * 4, window);
    release(f, &a);

    a = packed(f, n, f32_lanes, sizeof(float), 1);
    for (size_t i = 0; i < n; ++i) ((float *)a.owner->fields)[i] = (float)i * -0.25f;
    check("F32", a, n * 4, window);
    release(f, &a);

    a = packed(f, n, complex_lanes, sizeof(ComplexPair), 2);
    for (size_t i = 0; i < n; ++i) {
      double re = (double)i, im = -(double)i;
      memcpy(&((ComplexPair *)a.owner->fields)[i].re, &re, 8);
      memcpy(&((ComplexPair *)a.owner->fields)[i].im, &im, 8);
    }
    check("Complex", a, n * sizeof(ComplexPair), window);
    release(f, &a);

    // Slot elements, including one composite element shared by every
    // position and distinct texts. Each range pins the element owners.
    // A literal keeps its site's descriptor; the address is not private.
    static const char site[] = "";
    Slot shared = ints(f, 3, 100);
    a = packed(f, n, site, sizeof(Slot), 2);
    for (size_t i = 0; i < n; ++i) {
      char s[32];
      snprintf(s, sizeof s, "text-%zu-with-a-long-tail", i);
      a.owner->fields[i] = i % 2 ? retain(f, shared) : text(f, s);
    }
    a.owner->len = n;
    size_t pins = shared.owner->strong;
    check("Slot", a, n * sizeof(Slot), window);
    assert(shared.owner->strong == pins);
    release(f, &a);
    assert(unique(shared.owner));
    release(f, &shared);

    // An existing view with a nonzero base, over Int lanes and Slots.
    Slot base = ints(f, n + 37, 1000);
    a = retain(f, base);
    a.ptr = (const int64_t *)base.ptr + 37;
    a.u.len = n;
    check("Int slice", a, (n + 37) * 8, window);
    release(f, &a);
    release(f, &base);
    base = packed(f, n + 5, NULL, sizeof(Slot), 1);
    for (size_t i = 0; i < n + 5; ++i)
      base.owner->fields[i] = (Slot){.kind = INTEGER, .word = (int64_t)i * 3};
    base.owner->len = n + 5;
    a = retain(f, base);
    a.ptr = (const Slot *)base.ptr + 5;
    a.u.len = n;
    check("Slot slice", a, (n + 5) * sizeof(Slot), window);
    release(f, &a);
    release(f, &base);

    // A byte view over a text owner.
    Header *t = allocate(f, n + 11, 1);
    assert(t);
    for (size_t i = 0; i < n + 11; ++i) ((unsigned char *)t->fields)[i] = (unsigned char)(i * 13);
    a = (Slot){.kind = BYTE_ARRAY, .owner = t, .ptr = (const char *)t->fields + 11, .u.len = n};
    check("Bytes", a, n + 11, window);
    release(f, &a);

    // Fallbacks: numeric options read a validity bitmap from the owner
    // base, and text options change the element kind. Both keep the copy.
    size_t words = (n + 63) / 64;
    a = packed(f, n + words, opt_int, sizeof(int64_t), 2);
    a.owner->capacity = n;
    a.u.len = n;
    for (size_t i = 0; i < n; ++i) {
      ((int64_t *)a.owner->fields)[i] = (int64_t)i;
      if (i % 3) validity(a.owner)[i / 64] |= UINT64_C(1) << (i % 64);
    }
    check("Option[Int]", a, (n + words) * 8, 0);
    release(f, &a);
    a = packed(f, n, opt_text, sizeof(Slot), 2);
    for (size_t i = 0; i < n; ++i) a.owner->fields[i] = text(f, i % 2 ? "some" : "other");
    a.owner->len = n;
    check("Option[Str]", a, n * sizeof(Slot), 0);
    release(f, &a);
  }
}

// Kernels that update their (shared) input must copy it. The source stays
// intact and each range sees its own first element replaced.
static void updates(Frame *f) {
  size_t n = 4097, width = width_for(n);
  Site frame = {.imm = 3};
  for (int slice = 0; slice < 2; ++slice) {
    // Without a base offset the first window starts at the owner's fields
    // and is shorter than the owner: only the shared count prevents reuse.
    size_t skip = slice ? 9 : 0;
    Slot base = ints(f, n + skip, 0), xs = retain(f, base);
    xs.ptr = (const int64_t *)base.ptr + skip;
    xs.u.len = n;
    Snapshot before = snapshot(base.owner, (n + skip) * 8);
    source = base.owner;
    source_kind = ARRAY;
    Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
    assert(!run(p, xs, MUTATE, 0));
    assert(cows == width && windows == width);
    Slot out = p->slots[2];
    assert(out.u.len == n);
    size_t next = 0;
    for (size_t i = 0; i < n; ++i) {
      int64_t expect = logical_field(xs, i).word;
      if (next < width && i == range_start(next, width, n)) {
        expect = 99;
        ++next;
      }
      assert(logical_field(out, i).word == expect);
    }
    shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
    unchanged(base.owner, &before);
    release(f, &xs);
    assert(unique(base.owner));
    release(f, &base);
  }
}

// Two ranges fail. The first range sleeps before trapping, so the later
// one finishes first. The caller must still report the earlier site, with
// threads, with some spawns failing (synchronous fallback) and serially.
static void traps(Frame *f) {
  size_t n = 4096, width = width_for(n);
  Site frame = {.imm = 3};
  Slot shared = ints(f, 4, 0);
  Slot xs = packed(f, n, NULL, sizeof(Slot), 2);
  for (size_t i = 0; i < n; ++i)
    xs.owner->fields[i] = i % 5 ? (Slot){.kind = INTEGER, .word = (int64_t)i} : retain(f, shared);
  xs.owner->len = n;
  static const size_t at[] = {10, 4000, 2100};
  static const int64_t site[] = {-11, -4002, -2100};
  for (size_t k = 0; k < (width > 2 ? 3 : 2); ++k) {
    release(f, &xs.owner->fields[at[k]]);
    xs.owner->fields[at[k]] = (Slot){.kind = INTEGER, .word = site[k]};
  }
  source = xs.owner;
  source_kind = ARRAY;
  static const unsigned long masks[] = {0, 1, 2, ~0UL, 0x5};
  for (int round = 0; round < 3; ++round) {
    for (size_t m = 0; m < sizeof masks / sizeof *masks; ++m) {
      Snapshot before = snapshot(xs.owner, n * sizeof(Slot));
      size_t pins = shared.owner->strong, allocs = counts.alloc_count, frees = counts.free_count;
      spawn_fail_mask = masks[m];
      Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
      assert(run(p, xs, TRAP, 0) == 1);
      spawn_fail_mask = 0;
      assert(failed && pending.frames[0] == 11 && !strcmp(pending.code, "2"));
      assert(!memcmp(pending.message, "division by zero", 16));
      assert(!p->slots[2].owner);
      shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
      reset_trap();
      unchanged(xs.owner, &before);
      assert(shared.owner->strong == pins);
      assert(counts.alloc_count - allocs == counts.free_count - frees);
    }
  }
  release(f, &xs);
  release(f, &shared);
}

// Allocation failures while preparing ranges (before any thread starts) or
// inside running workers. Either way every root, window and partial result
// is released and the source is untouched.
static void failures(Frame *f) {
  size_t n = 4096;
  Site frame = {.imm = 3};
  for (int window = 0; window < 2; ++window) {
    Slot xs;
    if (window) {
      xs = ints(f, n, 0);
    } else {
      size_t words = (n + 63) / 64;
      xs = packed(f, n + words, opt_int, sizeof(int64_t), 2);
      xs.owner->capacity = n;
      xs.u.len = n;
    }
    source = xs.owner;
    source_kind = ARRAY;
    for (long k = 0; k < 40; ++k) {
      size_t allocs = counts.alloc_count, frees = counts.free_count;
      Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
      __atomic_store_n(&budget, k, __ATOMIC_RELEASE);
      U status = run(p, xs, MAP, 0);
      __atomic_store_n(&budget, -1, __ATOMIC_RELEASE);
      assert(status == (U)failed);
      if (status) {
        assert(!p->slots[2].owner && !strcmp(pending.code, "7"));
        reset_trap();
      }
      shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
      assert(unique(xs.owner));
      assert(counts.alloc_count - allocs == counts.free_count - frees);
    }
    release(f, &xs);
  }
}

int main(void) {
  Site frame = {.imm = 2};
  Frame *root = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
  assert(root);
  representations(root);
  updates(root);
  traps(root);
  failures(root);
  shiki_rt_finish(root, NULL, NULL, NULL, UINT32_MAX, 0);
  printf("alloc_count=%zu free_count=%zu retain_count=%zu release_count=%zu\n",
         counts.alloc_count, counts.free_count, counts.retain_count, counts.release_count);
  assert(counts.alloc_count == counts.free_count);
  return 0;
}
