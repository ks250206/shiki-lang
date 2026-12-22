// Issue #614. Where splitting a Columnar kernel starts to pay. Built by
// scripts/bench_parallel.py with DF_GRAIN lowered to 2048, so that every
// length below can be split, and run with one and with four threads.
//   columnar_split THREADS -> "rows group count join" in us, one line per length
#define _DARWIN_C_SOURCE
#define _DEFAULT_SOURCE
#define SHIKI_PARALLEL
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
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
#include "columnar_low.c"

U shiki_rt_trap(Context *ctx, const Trap *t) { (void)ctx; (void)t; abort(); }

static double now(void) {
  struct timespec t;
#ifdef __APPLE__
  clock_gettime(CLOCK_UPTIME_RAW, &t);
#else
  clock_gettime(CLOCK_MONOTONIC, &t);
#endif
  return (double)t.tv_sec * 1e6 + (double)t.tv_nsec / 1e3;
}
static int order(const void *a, const void *b) {
  double x = *(const double *)a, y = *(const double *)b;
  return (x > y) - (x < y);
}

int main(int argc, char **argv) {
  assert(argc == 2);
  setenv("SHIKI_DATA_THREADS", argv[1], 1);
  Context ctx = {0};
  static const Site params = {.imm = 1};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, NULL, &params);
  for (size_t n = 8192; n <= 1048576; n *= 2) {
    Slot a = {0}, b = {0};
    assert(df_array(f, &a, n, opt_int) && df_array(f, &b, 1000, opt_int));
    for (size_t i = 0; i < n; ++i) df_put(a, i, (int64_t)(i * 7919 % 1000) * 1000003);
    for (size_t i = 0; i < 1000; ++i) df_put(b, i, (int64_t)i * 1000003);
    enum { RUNS = 41 };
    double t[3][RUNS];
    for (int r = 0; r < RUNS; ++r) {
      Slot out = {0}, joined = {0}, counts = {0};
      double t0 = now();
      assert(df_groups(f, &out, a, DF_INT) == 1);
      t[0][r] = now() - t0;
      Slot ids = out.owner->fields[1];
      t0 = now();
      assert(df_counts(f, &counts, DF_ROWS, ids, ids, 1000) == 1);
      t[1][r] = now() - t0;
      t0 = now();
      assert(df_join(f, &joined, a, b, 0, SIZE_MAX, DF_INT) == 1);
      t[2][r] = now() - t0;
      release(f, &out);
      release(f, &counts);
      release(f, &joined);
    }
    printf("%zu", n);
    for (int k = 0; k < 3; ++k) {
      qsort(t[k], RUNS, sizeof(double), order);
      printf(" %.1f", t[k][RUNS / 2]);
    }
    putchar('\n');
    release(f, &a);
    release(f, &b);
  }
  return 0;
}
