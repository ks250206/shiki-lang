// Issue #614. Phases of one shiki_rt_parallel call, measured around the real
// runtime source with a hand-written map kernel. Nothing in the runtime is
// instrumented: the driver interposes pthread_create, pthread_join and the
// kernel. scripts/bench_parallel.py builds it against any revision's
// parallel.c, with -DPOOL to replace thread creation by parked threads.
//   phases N COST CPUS CALLS [SKEW]
// COST is the number of dependent multiply-add rounds per element (0 is
// x * 3 + 1). SKEW=1 makes the cost of element i proportional to i.
#define _DARWIN_C_SOURCE
#define _DEFAULT_SOURCE
#define SHIKI_PARALLEL
#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

static long host_cpus;
#define sysconf(key) host_cpus

#include "shiki_rt.h"
#include "memory.c"
#include "utf8.c"
#include "math.c"
#include "numbers.c"
#include "io.c"
typedef struct { U code; const char *upper, *lower; } CaseMapping;
#include "case.inc"
#include "values.c"
#include "maps.c"
#include "collections.c"
#include "simd.c"
#include "columnar.c"

static __thread int in_worker;
static __thread U callers[DEPTH];
static __thread int failed;
typedef struct { U count, frames[LIMIT]; char code[16]; const void *loc; char *message; size_t len; } Pending;
static __thread Pending pending;
U shiki_rt_trap(Context *ctx, const Trap *t) { (void)ctx; (void)t; return failed = 1; }

static int64_t clock_ns(void) {
  struct timespec t;
#ifdef __APPLE__
  clock_gettime(CLOCK_UPTIME_RAW, &t); // CLOCK_MONOTONIC has 1 us steps here
#else
  clock_gettime(CLOCK_MONOTONIC, &t);
#endif
  return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

// One call's marks. Kernels run on several threads.
static int64_t begin, spawn_begin, spawn_end, compute_begin, compute_end, join_end, busy;
static size_t spawned, live, peak, kernels;
static void low(int64_t *at, int64_t v) {
  int64_t old = __atomic_load_n(at, __ATOMIC_RELAXED);
  while (v < old && !__atomic_compare_exchange_n(at, &old, v, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {}
}
static void high(int64_t *at, int64_t v) {
  int64_t old = __atomic_load_n(at, __ATOMIC_RELAXED);
  while (v > old && !__atomic_compare_exchange_n(at, &old, v, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {}
}

#ifdef POOL
// The cheapest reuse a runtime could reach: parked threads that are never
// reset or stopped. A lower bound for a persistent pool, not a proposal.
typedef struct {
  pthread_mutex_t m;
  pthread_cond_t wake, done;
  void *(*fn)(void *);
  void *arg;
  int state; // 0 idle, 1 posted, 2 finished
  pthread_t thread;
} Parked;
static Parked parked[64];
static void *park(void *p) {
  Parked *w = p;
  pthread_mutex_lock(&w->m);
  for (;;) {
    while (w->state != 1) pthread_cond_wait(&w->wake, &w->m);
    pthread_mutex_unlock(&w->m);
    w->fn(w->arg);
    pthread_mutex_lock(&w->m);
    w->state = 2;
    pthread_cond_signal(&w->done);
  }
  return NULL;
}
static int start(pthread_t *t, const pthread_attr_t *a, void *(*fn)(void *), void *arg) {
  Parked *w = parked + spawned;
  if (!w->thread) {
    pthread_mutex_init(&w->m, NULL);
    pthread_cond_init(&w->wake, NULL);
    pthread_cond_init(&w->done, NULL);
    if (pthread_create(&w->thread, a, park, w)) return 1;
    high((int64_t *)&peak, (int64_t)++live);
  }
  pthread_mutex_lock(&w->m);
  w->fn = fn;
  w->arg = arg;
  w->state = 1;
  pthread_cond_signal(&w->wake);
  pthread_mutex_unlock(&w->m);
  *t = (pthread_t)w;
  return 0;
}
static void finish(pthread_t t) {
  Parked *w = (Parked *)t;
  pthread_mutex_lock(&w->m);
  while (w->state != 2) pthread_cond_wait(&w->done, &w->m);
  w->state = 0;
  pthread_mutex_unlock(&w->m);
}
#else
static int start(pthread_t *t, const pthread_attr_t *a, void *(*fn)(void *), void *arg) {
  int e = pthread_create(t, a, fn, arg);
  if (!e && ++live > peak) peak = live;
  return e;
}
static void finish(pthread_t t) { pthread_join(t, NULL); --live; }
#endif
static int bench_create(pthread_t *t, const pthread_attr_t *a, void *(*fn)(void *), void *arg) {
  if (!spawned) spawn_begin = clock_ns();
  int e = start(t, a, fn, arg);
  spawn_end = clock_ns();
  if (!e) ++spawned;
  return e;
}
static int bench_join(pthread_t t, void **out) {
  (void)out;
  finish(t);
  join_end = clock_ns();
  return 0;
}
#define pthread_create bench_create
#define pthread_join bench_join
#include "parallel.c"
#undef pthread_create
#undef pthread_join

static int64_t rounds, skew, total;
static int64_t element(int64_t x) {
  uint64_t v = (uint64_t)x * 3 + 1;
  int64_t k = skew ? rounds * 2 * x / total : rounds;
  for (int64_t i = 0; i < k; ++i) v = v * UINT64_C(6364136223846793005) + 1442695040888963407u;
  return (int64_t)v;
}
// The compiled map: one frame, one growing Int lane array.
static U kernel(Context *ctx, Frame *parent, const Site *call, int64_t *out, Counts *counts) {
  static const struct { int64_t imm; Span span; U dst, n, ids[2]; unsigned char b[4]; }
      params = {6, {0}, 0, 2, {0, 1}, {0}};
  (void)out;
  int64_t t0 = clock_ns();
  low(&compute_begin, t0);
  Frame *f = shiki_rt_frame(ctx, parent, call, counts, (const Site *)&params);
  if (!f) return 1;
  Header *h = allocate(f, 0, sizeof(int64_t));
  h->descriptor = int_lanes;
  h->depth = 1;
  Slot xs = f->slots[0];
  for (size_t i = 0; i < xs.u.len; ++i) {
    if (i == h->capacity) {
      size_t cap = i + 1 + (i + 1) / 2;
      h->fields = rt_realloc(counts, h->fields, cap * sizeof(int64_t));
      h->capacity = cap;
    }
    ((int64_t *)h->fields)[i] = element(((const int64_t *)xs.ptr)[i]);
  }
  f->slots[2] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = xs.u.len};
  shiki_rt_finish(f, parent, call, NULL, 2, 1);
  int64_t t1 = clock_ns();
  high(&compute_end, t1);
  __atomic_add_fetch(&busy, t1 - t0, __ATOMIC_RELAXED);
  __atomic_add_fetch(&kernels, 1, __ATOMIC_RELAXED);
  return 0;
}

static int order(const void *a, const void *b) {
  int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
  return (x > y) - (x < y);
}
static double at(int64_t *v, size_t n, double q) {
  qsort(v, n, sizeof *v, order);
  size_t i = (size_t)(q * (double)n);
  return (double)v[i < n ? i : n - 1] / 1000.0;
}
static double cpu_ms(void) {
  struct rusage u;
  getrusage(RUSAGE_SELF, &u);
  return (double)(u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1e3 +
         (double)(u.ru_utime.tv_usec + u.ru_stime.tv_usec) / 1e3;
}

int main(int argc, char **argv) {
  assert(argc >= 5);
  size_t n = strtoul(argv[1], NULL, 10), calls = strtoul(argv[4], NULL, 10);
  rounds = atoll(argv[2]);
  host_cpus = atol(argv[3]);
  skew = argc > 5 && atoi(argv[5]);
  total = (int64_t)n;
  static const struct { int64_t imm; Span span; U dst, n, ids[2]; unsigned char moves[4]; }
      call = {1, {0}, 2, 2, {0, 1}, {0}};
  static const Site frame = {.imm = 3};
  Context ctx = {0};
  Frame *p = shiki_rt_frame(&ctx, NULL, NULL, NULL, &frame);
  Header *h = allocate(p, n, sizeof(int64_t));
  h->descriptor = int_lanes;
  h->depth = 1;
  for (size_t i = 0; i < n; ++i) ((int64_t *)h->fields)[i] = (int64_t)i;
  p->slots[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  enum { WALL, PREPARE, SPAWN, COMPUTE, WAIT, MERGE, PHASES };
  int64_t *v[PHASES];
  for (int k = 0; k < PHASES; ++k) v[k] = calloc(calls, sizeof(int64_t));
  size_t threads = 0, parts = 0, warm = calls / 10 + 1;
  double work = 0, cpu = 0;
  for (size_t c = 0; c < calls + warm; ++c) {
    if (c == warm) cpu = cpu_ms();
    spawned = kernels = 0;
    spawn_begin = spawn_end = compute_end = join_end = busy = 0;
    compute_begin = INT64_MAX;
    begin = clock_ns();
    assert(!shiki_rt_parallel(&ctx, p, (const Site *)&call, kernel, NULL));
    int64_t end = clock_ns();
    Slot out = p->slots[2];
    assert(out.u.len == n);
    if (c % 97 == 0)
      for (size_t i = 0; i < n; ++i) assert(logical_field(out, i).word == element((int64_t)i));
    release(p, &p->slots[2]);
    if (c < warm) continue;
    size_t j = c - warm;
    int64_t first = spawned && spawn_begin < compute_begin ? spawn_begin : compute_begin;
    v[WALL][j] = end - begin;
    v[PREPARE][j] = first - begin;
    v[SPAWN][j] = spawned ? spawn_end - spawn_begin : 0;
    v[COMPUTE][j] = compute_end - compute_begin;
    v[WAIT][j] = join_end > compute_end ? join_end - compute_end : 0;
    v[MERGE][j] = end - (join_end > compute_end ? join_end : compute_end);
    threads += spawned;
    parts += kernels;
    work += (double)busy / 1000.0;
  }
  cpu = cpu_ms() - cpu;
  struct rusage u;
  getrusage(RUSAGE_SELF, &u);
  double p99 = at(v[WALL], calls, 0.99);
  printf("n=%zu cost=%lld cpus=%ld wall_p50=%.1f wall_p99=%.1f prepare=%.1f spawn=%.1f "
         "compute=%.1f wait=%.1f merge=%.1f busy=%.1f cpu_us=%.1f threads=%.1f peak=%zu "
         "parts=%.1f rss_mib=%.1f\n",
         n, (long long)rounds, host_cpus, at(v[WALL], calls, 0.5), p99, at(v[PREPARE], calls, 0.5),
         at(v[SPAWN], calls, 0.5), at(v[COMPUTE], calls, 0.5), at(v[WAIT], calls, 0.5),
         at(v[MERGE], calls, 0.5), work / (double)calls, cpu * 1000 / (double)calls,
         (double)threads / (double)calls, peak, (double)parts / (double)calls,
#ifdef __APPLE__
         (double)u.ru_maxrss / 1048576.0
#else
         (double)u.ru_maxrss / 1024.0
#endif
  );
  return 0;
}
