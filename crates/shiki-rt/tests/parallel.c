// ADR 0327, issue #608. Drive shiki_rt_parallel with hand-written kernels
// that follow the compiled frame protocol. Checks owned input windows, the
// logical copy fallback, CoW of a shared input, earliest-range traps and
// balanced teardown after setup, spawn and worker failures. Issue #614:
// the measured split, the thread budget, nested and concurrent sections,
// dense results and reuse of the caller's thread after a failure.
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
static size_t requests; // malloc and calloc calls of the runtime
static int armed(void) {
  __atomic_add_fetch(&requests, 1, __ATOMIC_RELAXED);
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
static size_t spawned, joined, most_leased;
static size_t data_leased;
static int test_pthread_create(pthread_t *t, const pthread_attr_t *a,
                               void *(*fn)(void *), void *arg) {
  extern unsigned int shiki_rt_workers_started;
  assert(__atomic_load_n(&shiki_rt_workers_started, __ATOMIC_ACQUIRE));
  unsigned index = __atomic_fetch_add(&spawn_index, 1, __ATOMIC_RELAXED);
  if (index < 64 && (spawn_fail_mask >> index) & 1) return EAGAIN;
  size_t leased = __atomic_load_n(&data_leased, __ATOMIC_RELAXED);
  size_t most = __atomic_load_n(&most_leased, __ATOMIC_RELAXED);
  while (leased > most && !__atomic_compare_exchange_n(&most_leased, &most, leased, 0,
                                                       __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {}
  int e = (pthread_create)(t, a, fn, arg);
  if (!e) __atomic_add_fetch(&spawned, 1, __ATOMIC_RELAXED);
  return e;
}
static int test_pthread_join(pthread_t t, void **out) {
  __atomic_add_fetch(&joined, 1, __ATOMIC_RELAXED);
  return (pthread_join)(t, out);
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
// Eight CPUs on every host, so 512 elements use two ranges and larger
// inputs up to eight, also on a one-CPU runner.
#define CPUS 8
#define sysconf(key) CPUS
#include "../c/columnar.c"
#include "../c/sequence.c"
#undef sysconf

// The thread-local subset of startup.c used by parallel.c.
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

#define pthread_create test_pthread_create
#define pthread_join test_pthread_join
#include "../c/parallel.c"
#undef pthread_create
#undef pthread_join
// Generated programs build the runtime with NDEBUG. The checks below stay on.
#undef NDEBUG
#include <assert.h>

enum { MAP, RETURN_INPUT, MUTATE, TRAP, SPIN, NEST, MIXED, SPARSE };

// What the kernels observed. A window keeps the source owner.
static Header *source;
static U source_kind;
static size_t windows, copies, cows;

static int ns_sleep(long ns) {
  struct timespec t = {0, ns};
  return nanosleep(&t, NULL);
}

static void spin(int64_t ns) {
  int64_t end = data_clock() + ns;
  while (data_clock() < end) {}
}
static Slot nested;
static int64_t nested_trap = -1;

static void observe(Slot xs) {
  if (xs.owner && xs.owner == nested.owner) return;
  if (xs.owner == source) {
    assert(xs.kind == source_kind && !xs.borrowed);
    const char *base = (const char *)source->fields;
    assert((const char *)xs.ptr >= base);
    assert((size_t)((const char *)xs.ptr - base) % description(source)->stride == 0);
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
  if (mode == MIXED) {
    // A compiled map keeps F64 lanes narrow until a value needs more bits.
    int64_t base = logical_field(r[0], 0).word;
    int wide = base / 512 % 2;
    Header *h = allocate(f, n, wide ? sizeof(double) : sizeof(float));
    assert(h);
    h->desc->storage = wide ? wide_lanes : narrow_lanes;
    h->depth = 1;
    for (size_t i = 0; i < n; ++i) {
      double x = (double)(base + (int64_t)i) + (wide ? 0.1 : 0.5);
      int64_t bits;
      memcpy(&bits, &x, 8);
      write_real(h, i, bits);
    }
    r[2] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    shiki_rt_finish(f, parent, call, NULL, 2, 1);
    return 0;
  }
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
    if (mode == SPARSE && v.word % 1500) continue; // most ranges stay empty
    if (mode == SPIN) spin(20000);
    if (mode == NEST) {
      // A section inside a section, on the caller or on a helper.
      r[3] = retain(f, nested);
      r[4] = (Slot){.kind = CLOSURE, .word = v.word == nested_trap ? TRAP : SPIN};
      static const struct { int64_t imm; Span span; U dst, n, ids[2]; unsigned char m[4]; }
          inner = {ELEMENTWISE, {0}, 5, 2, {3, 4}, {0}};
      U status = shiki_rt_parallel(ctx, f, (const Site *)&inner, kernel, counts);
      release(f, &r[3]);
      if (status) goto fail;
      v.word += (int64_t)r[5].u.len + logical_field(r[5], r[5].u.len - 1).word;
      release(f, &r[5]);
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

// Ranges of a forced split: at most one per CPU, whole leaves, equal sizes.
static size_t range_size(size_t n) {
  size_t blocks = (n + 255) / 256, width = blocks < CPUS ? blocks : CPUS;
  return (blocks + width - 1) / width * 256;
}
static size_t width_for(size_t n) {
  return n < 512 ? 1 : (n + range_size(n) - 1) / range_size(n);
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

static const struct {
  int64_t imm;
  Span span;
  U dst, n, ids[2];
  unsigned char moves[4];
} elements = {ELEMENTWISE, {0}, 2, 2, {0, 1}, {0}};

static U run_site(Frame *p, Slot xs, int64_t mode, const void *site) {
  windows = copies = cows = 0;
  spawn_index = 0;
  p->slots[0] = retain(p, xs);
  p->slots[1] = (Slot){.kind = CLOSURE, .word = mode};
  U status = shiki_rt_parallel(&ctx, p, site, kernel, &counts);
  release(p, &p->slots[0]);
  assert(spawned == joined && !data_leased);
  return status;
}
// Run the call on a fresh parent frame. Slots 0 and 1 are the arguments.
static U run(Frame *p, Slot xs, int64_t mode, int serial) {
  data_limit = serial ? 1 : CPUS;
  U status = run_site(p, xs, mode, &call);
  data_limit = CPUS;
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
  Storage storage;
  Slot *fields;
  unsigned char *bytes;
  size_t size;
} Snapshot;
static Snapshot snapshot(Header *h, size_t size) {
  Snapshot s = {h->strong, h->len, buffer(h)->capacity, description(h)->stride, h->depth, storage(h), h->fields,
                (malloc)(size), size};
  assert(s.bytes);
  memcpy(s.bytes, h->fields, size);
  return s;
}
static void unchanged(Header *h, Snapshot *s) {
  assert(h->strong == s->strong && h->len == s->len && buffer(h)->capacity == s->capacity);
  assert(description(h)->stride == s->stride && h->depth == s->depth && storage(h) == s->storage);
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
    // Dense ranges of the input stay dense in the joined result.
    if (mode == RETURN_INPUT && window && xs.kind == ARRAY && dense(storage(h)))
      assert(storage(b.owner) == storage(h) && description(b.owner)->stride == description(h)->stride);
    shiki_rt_finish(par, NULL, NULL, NULL, UINT32_MAX, 0);
    shiki_rt_finish(serial, NULL, NULL, NULL, UINT32_MAX, 0);
  }
  unchanged(h, &before);
  printf("%-12s n=%-5zu width=%-2zu %s\n", name, n, width,
         width < 2 ? "serial" : window ? "window" : "copy");
}

static Slot packed(Frame *f, size_t n, Storage descriptor, size_t stride, U depth_) {
  Header *h = allocate(f, n, stride);
  assert(h);
  h->desc->storage = descriptor;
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
    a = packed(f, n, SLOT_STORAGE, sizeof(Slot), 2);
    a.owner->desc->name = site;
    for (size_t i = 0; i < n; ++i) {
      char s[64];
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
    base = packed(f, n + 5, SLOT_STORAGE, sizeof(Slot), 1);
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
    buffer(a.owner)->capacity = n;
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

// Results of the dense kernels (#613). They carry no layout of their own, so
// each splits into windows and joins again with the same lanes.
static Slot tensor_op(Frame *f, const char *op, const char *type, U n) {
  size_t a = strlen(op) + 1, b = strlen(type) + 1;
  Site *s = calloc(1, sizeof(Site) + n * sizeof(U) + a + b);
  assert(s);
  s->dst = 2;
  s->n = n;
  for (U i = 0; i < n; ++i) s->ids[i] = i;
  memcpy((char *)(s->ids + n), op, a);
  memcpy((char *)(s->ids + n) + a, type, b);
  U status = shiki_rt_value(&ctx, f, s, TENSOR);
  assert(!status);
  free(s);
  Slot v = take(&f->slots[2]);
  v.kind = ARRAY; // what `data()` returns
  v.word = 0;
  return v;
}

static void kernels(void) {
  static const char *types[] = {"Tensor[F64, 64, 64]", "Tensor[F32, 64, 64]"};
  static const struct { const char *name; U n; } ops[] = {
    {"add", 2}, {"div", 2}, {"relu", 1}, {"sqrt", 1}, {"transpose", 1}, {"matmul", 2},
  };
  Site frame = {.imm = 3};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
  assert(f);
  for (int narrow = 0; narrow < 2; ++narrow)
    for (size_t k = 0; k < sizeof ops / sizeof *ops; ++k) {
      for (U s = 0; s < 2; ++s) {
        f->slots[s] = packed(f, 4096, wide_lanes, sizeof(double), 1);
        for (size_t i = 0; i < 4096; ++i)
          ((double *)f->slots[s].owner->fields)[i] = (double)(i % 97) * 0.25 + s + 1;
        f->slots[s].kind = TENSOR;
        f->slots[s].word = (int64_t)(intptr_t)types[narrow];
      }
      Slot out = tensor_op(f, ops[k].name, types[narrow], ops[k].n);
      Storage d = storage(out.owner);
      assert(out.u.len == 4096 && dense(d) && windowed(out));
      assert(d == wide_lanes || d == narrow_lanes || d == f32_lanes);
      check(ops[k].name, out, 4096 * description(out.owner)->stride, 1);
      release(f, &out);
      release(f, &f->slots[0]);
      release(f, &f->slots[1]);
    }
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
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
      if (next < width && i == next * range_size(n)) {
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
  Slot xs = packed(f, n, SLOT_STORAGE, sizeof(Slot), 2);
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
      buffer(xs.owner)->capacity = n;
      xs.u.len = n;
    }
    source = xs.owner;
    source_kind = ARRAY;
    for (long k = 0; k < 40; ++k) {
      size_t allocs = counts.alloc_count, frees = counts.free_count;
      size_t counted = counts.malloc_count + counts.calloc_count, made = requests;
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
      // Also those of a helper that got no frame.
      assert(counts.malloc_count + counts.calloc_count - counted == requests - made);
    }
    release(f, &xs);
  }
}

// The result of a call that moves its input may take the input's slot.
static void moved(Frame *f) {
  Site frame = {.imm = 3};
  struct { int64_t imm; Span span; U dst, n, ids[2]; unsigned char moves[4]; }
      site = {ELEMENTWISE, {0}, 0, 2, {0, 1}, {1, 0}};
  size_t n = 4096, frees = counts.free_count;
  Frame *p = shiki_rt_frame(&ctx, f, NULL, &counts, &frame);
  p->slots[0] = ints(p, n, 0);
  source = p->slots[0].owner;
  source_kind = ARRAY;
  p->slots[1] = (Slot){.kind = CLOSURE, .word = MAP};
  size_t before = spawned;
  assert(!shiki_rt_parallel(&ctx, p, (const Site *)&site, kernel, &counts));
  assert(spawned > before && spawned == joined && counts.free_count > frees);
  assert(p->slots[0].kind == ARRAY && p->slots[0].u.len == n);
  for (size_t i = 0; i < n; ++i) assert(logical_field(p->slots[0], i).word == (int64_t)i);
  assert(unique(p->slots[0].owner));
  shiki_rt_finish(p, f, NULL, NULL, UINT32_MAX, 0);
}

// Only a decimal number in range replaces the default grain.
static void grains(void) {
  static const struct { const char *text; size_t ns; } cases[] = {
    {NULL, GRAIN_NS}, {"", GRAIN_NS}, {"abc", GRAIN_NS}, {"-1", GRAIN_NS}, {"-0", GRAIN_NS},
    {"+5", GRAIN_NS}, {" 5", GRAIN_NS}, {"5us", GRAIN_NS}, {"0x10", GRAIN_NS},
    {"18446744073709551615", GRAIN_NS}, {"99999999999999999999999", GRAIN_NS},
    {"0", 0}, {"1", 1}, {"10000", 10000}, {"2500000", 2500000},
  };
  char *outer = getenv("SHIKI_DATA_GRAIN_NS"), *saved = outer ? strdup(outer) : NULL;
  size_t grain = data_grain;
  for (size_t i = 0; i < sizeof cases / sizeof *cases; ++i) {
    if (cases[i].text) assert(!setenv("SHIKI_DATA_GRAIN_NS", cases[i].text, 1));
    else assert(!unsetenv("SHIKI_DATA_GRAIN_NS"));
    data_grain = 0;
    assert(grain_ns() == cases[i].ns && data_grain == cases[i].ns + 1);
  }
  if (saved) assert(!setenv("SHIKI_DATA_GRAIN_NS", saved, 1));
  else assert(!unsetenv("SHIKI_DATA_GRAIN_NS"));
  free(saved);
  data_grain = grain;
}

// Dense results of several ranges: F64 lanes of both widths widen, empty
// ranges of a filter do not matter.
static void joins(Frame *f) {
  Site frame = {.imm = 3};
  size_t n = 4096;
  Slot xs = ints(f, n, 0);
  source = xs.owner;
  source_kind = ARRAY;
  Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
  assert(!run(p, xs, MIXED, 0));
  Slot out = p->slots[2];
  assert(out.u.len == n && storage(out.owner) == wide_lanes && depth(out) == 1);
  for (size_t i = 0; i < n; ++i) {
    double x;
    memcpy(&x, &(int64_t){logical_field(out, i).word}, 8);
    double low = (double)i + 0.5, high = (double)i + 0.1;
    assert(x == (i / range_size(n) * range_size(n) / 512 % 2 ? high : low));
  }
  release(p, &p->slots[2]);
  assert(!run(p, xs, SPARSE, 0));
  out = p->slots[2];
  assert(out.u.len == 3);
  for (int64_t i = 0; i < 3; ++i) assert(logical_field(out, (size_t)i).word == i * 1500);
  shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
  release(f, &xs);
}

// #943. Model four workers reaching the last 5% of a map together.
// The sample still describes the cheap prefix. Assign the next claim to
// the first worker to finish, using simulated costs instead of wall time.
static void skewed_tail(void) {
  Section map = {.n = 200000, .unit = 1};
  size_t finish[4] = {0};
  size_t left = map.n / 20;
  double each = 25; // nanoseconds per item before the tail
  while (left) {
    size_t worker = 0;
    for (size_t i = 1; i < 4; ++i)
      if (finish[i] < finish[worker]) worker = i;
    size_t claim = measured_grain(&map, 4, left, 0, each);
    assert(claim && claim <= left);
    finish[worker] += claim * 20000;
    left -= claim;
    each = 20000;
  }
  // Ideal time is 50 ms. A floor derived from the initial size would
  // give one worker all 200 ms of the costly tail on its first claim.
  for (size_t i = 0; i < 4; ++i) assert(finish[i] <= 60000000);
}

// The measured split. Light callbacks stay on the caller for every length,
// slow ones use helpers from two elements on.
static void measured(Frame *f) {
  Site frame = {.imm = 3};
  data_grain = 0;
  static const size_t light[] = {2, 16, 511, 512, 4097};
  for (size_t k = 0; k < sizeof light / sizeof *light; ++k) {
    Slot xs = ints(f, light[k], 0);
    source = xs.owner;
    int quiet = 0;
    for (int round = 0; round < 20; ++round) {
      size_t before = spawned;
      Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
      assert(!run_site(p, xs, MAP, round % 2 ? (const void *)&call : &elements));
      assert(p->slots[2].u.len == light[k]);
      for (size_t i = 0; i < light[k]; ++i)
        assert(logical_field(p->slots[2], i).word == (int64_t)i);
      shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
      quiet += spawned == before;
    }
    // A sanitizer or a preempted sample may make a callback look slow.
    if (light[k] < 512) assert(quiet > 0);
    release(f, &xs);
  }
  static const size_t slow[] = {8, 100, 600};
  for (size_t k = 0; k < sizeof slow / sizeof *slow; ++k) {
    Slot xs = ints(f, slow[k], 0);
    source = xs.owner;
    for (int fails = 0; fails < 3; ++fails) {
      spawn_fail_mask = fails == 1 ? ~0UL : fails == 2 ? 4 : 0;
      size_t before = spawned;
      Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
      assert(!run_site(p, xs, SPIN, &elements));
      assert(fails == 1 ? spawned == before : spawned > before);
      assert(p->slots[2].u.len == slow[k]);
      for (size_t i = 0; i < slow[k]; ++i)
        assert(logical_field(p->slots[2], i).word == (int64_t)i);
      shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
    }
    spawn_fail_mask = 0;
    release(f, &xs);
  }
}

// Sections inside the ranges of a section end for any number of threads,
// also when no thread starts, and never exceed the budget. Failures alternate
// with successes on the same calling thread, so nothing may be left over.
static void nesting(Frame *f) {
  Site frame = {.imm = 3};
  static const unsigned long masks[] = {0, ~0UL, 0xaaaa};
  nested = ints(f, 40, 100);
  Slot xs = ints(f, 12, 0);
  source = xs.owner;
  for (size_t limit = 1; limit <= CPUS; limit *= 2) {
    for (size_t m = 0; m < 3; ++m) {
      for (int fail = 0; fail < 2; ++fail) {
        // Element 7 traps at once in a nested section. No element before it
        // fails, whichever thread runs them.
        nested_trap = fail ? 7 : -1;
        ((int64_t *)nested.owner->fields)[39] = fail ? -139 : 139;
        data_limit = limit;
        most_leased = 0;
        spawn_fail_mask = masks[m];
        Frame *p = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
        U status = run_site(p, xs, NEST, &elements);
        assert(status == (U)fail && failed == fail && most_leased < limit);
        if (fail) {
          assert(pending.frames[0] == 139 && !p->slots[2].owner);
          reset_trap();
        } else {
          for (int64_t i = 0; i < 12; ++i)
            assert(logical_field(p->slots[2], (size_t)i).word == i + 40 + 139);
        }
        shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
      }
    }
  }
  spawn_fail_mask = 0;
  data_limit = CPUS;
  release(f, &xs);
  release(f, &nested);
  assert(!nested.owner);
}

// Independent threads that all start sections share one budget.
static void *client(void *arg) {
  Slot *xs = arg;
  Context own = {0};
  Site frame = {.imm = 3};
  for (int round = 0; round < 6; ++round) {
    Counts local = {0};
    Frame *p = shiki_rt_frame(&own, NULL, NULL, &local, &frame);
    p->slots[0] = retain(p, *xs);
    p->slots[1] = (Slot){.kind = CLOSURE, .word = round % 3 == 2 ? TRAP : SPIN};
    U status = shiki_rt_parallel(&own, p, (const Site *)&elements, kernel, &local);
    assert(status == (round % 3 == 2) && failed == (int)status);
    if (status) {
      assert(pending.frames[0] == 21);
      reset_trap();
    } else {
      assert(p->slots[2].u.len == xs->u.len);
    }
    shiki_rt_finish(p, NULL, NULL, NULL, UINT32_MAX, 0);
    assert(local.alloc_count == local.free_count);
  }
  return NULL;
}
static void contention(Frame *f) {
  Slot xs = ints(f, 60, 0);
  ((int64_t *)xs.owner->fields)[20] = -21;
  ((int64_t *)xs.owner->fields)[50] = -50;
  source = xs.owner;
  // Next to computing tasks, sections use four of the eight CPUs. Two tasks
  // leave room for two helpers, four for none.
  for (size_t tasks = 2; tasks <= 4; tasks += 2) {
    for (size_t limit = 2; limit <= CPUS; limit *= 2) {
      pthread_t t[4];
      data_limit = limit;
      data_polling = tasks;
      most_leased = 0;
      start_workers();
      for (int i = 0; i < 4; ++i) assert(!(pthread_create)(&t[i], NULL, client, &xs));
      for (int i = 0; i < 4; ++i) assert(!(pthread_join)(t[i], NULL));
      assert(most_leased < limit && most_leased <= 4 - tasks && !data_leased);
      assert(spawned == joined && (tasks == 4 || most_leased));
    }
  }
  data_polling = 0;
  data_limit = CPUS;
  assert(unique(xs.owner));
  release(f, &xs);
}

int main(void) {
  Site frame = {.imm = 2};
  Frame *root = shiki_rt_frame(&ctx, NULL, NULL, &counts, &frame);
  assert(root);
  data_grain = 1; // Split at once.
  assert(data_width() <= CPUS);
  data_limit = CPUS;
  assert(!workers_started());
  representations(root);
  kernels();
  updates(root);
  traps(root);
  failures(root);
  moved(root);
  grains();
  joins(root);
  skewed_tail();
  measured(root);
  nesting(root);
  // Every helper was joined, and none counts that could not start.
  assert(spawned && !workers_started());
  contention(root);
  assert(workers_started()); // by the threads of contention itself
  shiki_rt_finish(root, NULL, NULL, NULL, UINT32_MAX, 0);
  printf("alloc_count=%zu free_count=%zu retain_count=%zu release_count=%zu\n",
         counts.alloc_count, counts.free_count, counts.retain_count, counts.release_count);
  assert(counts.alloc_count == counts.free_count);
  return 0;
}
