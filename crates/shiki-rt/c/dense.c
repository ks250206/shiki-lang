/* Issue #613: contiguous F64 loops shared by Tensor and Simd[T, N].

   A dense operand is a window of `n` lanes stored as F64, F32 or 48-byte
   Slots. `dense_lanes` borrows F64 windows and widens everything else into a
   caller buffer, so each kernel below has one loop over `const double *`.

   Every kernel performs the same IEEE 754 operations as the lane-by-lane
   loop. Vector code only runs independent lanes side by side: one element of
   an elementwise operation, or the separate accumulators of different matmul
   cells. A reduction is never split, reordered or contracted to a fused
   multiply-add. Sums stay a single left-to-right chain. */

/* numbers.c normally sets this first. The compiler host replaces that file,
   so repeat it before the first `a * b + c`. */
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#elif defined(_MSC_VER)
#pragma float_control(precise, on)
#endif

/* Vector types of the baseline ISA (NEON on arm64, SSE2 on x86-64), or AVX
   when the C compiler was told that the target has it. Nothing is detected at
   run time and no -m flag is required. Other compilers and architectures, and
   -DSHIKI_RT_DISABLE_SIMD, use the C99 loops, which give the same bits. */
#if !defined(SHIKI_RT_DISABLE_SIMD) && (defined(__GNUC__) || defined(__clang__))
#if defined(__AVX__)
#define DENSE_LANES 4
#elif defined(__aarch64__) || defined(__SSE2__)
#define DENSE_LANES 2
#endif
#endif

/* cl.exe builds the JIT helpers and has no C99 `restrict` by default. */
#if defined(_MSC_VER) && !defined(__clang__)
#define DENSE_RESTRICT __restrict
#else
#define DENSE_RESTRICT restrict
#endif
/* F64 lanes are `double` and F32 lanes are `float` for the whole runtime. See
   put_wide_word in memory.c. No kernel relies on a may_alias extension, so
   every compiler sees the same accesses. */
#if defined(__GNUC__) || defined(__clang__)
#define DENSE_RARE __attribute__((noinline, cold))
#else
#define DENSE_RARE
#endif

#ifdef DENSE_LANES
#if DENSE_LANES == 4
#include <immintrin.h>
#elif defined(__aarch64__)
#include <arm_neon.h>
#else
#include <emmintrin.h>
#endif
typedef double DenseVec __attribute__((vector_size(DENSE_LANES * 8)));
typedef int64_t DenseMask __attribute__((vector_size(DENSE_LANES * 8)));
static inline DenseVec dense_load(const double *p) {
  DenseVec v;
  memcpy(&v, p, sizeof v);
  return v;
}
static inline void dense_store(double *p, DenseVec v) { memcpy(p, &v, sizeof v); }
static inline DenseVec dense_splat(double x) {
#if DENSE_LANES == 4
  return (DenseVec){x, x, x, x};
#else
  return (DenseVec){x, x};
#endif
}
#endif

/* Lanes per step of a widening or narrowing kernel (2 KiB of scratch). */
#define DENSE_CHUNK 256

static double dense_slot(Slot v, size_t i) {
  int64_t bits = is_real(v) ? v.word : logical_field(v, i).word;
  double x;
  memcpy(&x, &bits, sizeof x);
  return x;
}
static int dense_wide(Slot v) {
  return real_storage(v) && v.owner->descriptor == wide_lanes;
}
static void dense_widen(double *DENSE_RESTRICT out, Slot v, size_t base, size_t n) {
  if (real_storage(v) && single_lanes(v.owner)) {
    const float *x = (const float *)v.ptr + base;
    for (size_t i = 0; i < n; ++i) out[i] = x[i];
  } else {
    for (size_t i = 0; i < n; ++i) out[i] = dense_slot(v, base + i);
  }
}
/* Lanes [base, base + n) as contiguous F64. A scalar broadcasts. The result
   is either the array itself or `scratch`, which holds n lanes. */
static const double *dense_lanes(Slot v, size_t base, size_t n, double *scratch) {
  if (dense_wide(v)) return (const double *)v.ptr + base;
  dense_widen(scratch, v, base, n);
  return scratch;
}

/* The NaN that hardware returns for `x op y` when both are NaN. C compilers
   may swap the operands of + and *, which changes the payload, so kernels
   that can meet two NaNs ask for it by name. arm64 prefers a signaling NaN,
   x86-64 always takes the left operand. Both quiet it. */
static DENSE_RARE double dense_first_nan(double x, double y) {
#if defined(__aarch64__) || defined(_M_ARM64) || defined(__x86_64__) || defined(_M_X64)
  uint64_t l, r, quiet = UINT64_C(1) << 51;
  memcpy(&l, &x, sizeof l);
  memcpy(&r, &y, sizeof r);
#if defined(__aarch64__) || defined(_M_ARM64)
  if ((l & quiet) && !(r & quiet)) l = r;
#endif
  l |= quiet;
  memcpy(&x, &l, sizeof x);
  return x;
#else
  return x + y;
#endif
}
/* x + y or x * y for n independent lanes. */
#define DENSE_COMMUTATIVE(name, OP)                                         \
  static void name(double *DENSE_RESTRICT out, const double *x,             \
                   const double *y, size_t n) {                             \
    int nan = 0;                                                            \
    for (size_t i = 0; i < n; ++i) {                                        \
      double z = x[i] OP y[i];                                              \
      nan |= z != z;                                                        \
      out[i] = z;                                                           \
    }                                                                       \
    for (size_t i = 0; nan && i < n; ++i)                                   \
      if (isnan(x[i]) && isnan(y[i])) out[i] = dense_first_nan(x[i], y[i]); \
  }
DENSE_COMMUTATIVE(dense_add, +)
DENSE_COMMUTATIVE(dense_mul, *)
#undef DENSE_COMMUTATIVE

/* x + y[0] + y[1] + ... in index order. `x + y[i]` may be compiled as
   `y[i] + x` (GCC -O0 does so when AVX is on), so a chain that ends in a NaN
   runs again and names the NaN wherever two of them meet. */
static double dense_sum(double x, const double *y, size_t n) {
  double start = x;
  for (size_t i = 0; i < n; ++i) x = x + y[i];
  if (isnan(x)) {
    x = start;
    for (size_t i = 0; i < n; ++i)
      x = isnan(x) && isnan(y[i]) ? dense_first_nan(x, y[i]) : x + y[i];
  }
  return x;
}

/* The maximum in index order, as in the interpreter (tensor.rs): a NaN of
   either kind is skipped and the last of equal values stays, so the sign of a
   zero is defined. fmax leaves both open. Starting from -INFINITY, x is never
   a NaN, and strict IEEE 754 comparisons keep this one chain. */
static double dense_max(double x, const double *y, size_t n) {
  for (size_t i = 0; i < n; ++i) {
    double z = y[i];
    if (z >= x) x = z;
  }
  return x;
}

/* sqrt sets errno in C, so GCC and Linux Clang keep one checked call per
   lane. The vector instruction is the same correctly rounded operation. NaN
   lanes still come from sqrt itself. */
static void dense_sqrt(double *DENSE_RESTRICT out, const double *DENSE_RESTRICT x,
                       size_t n) {
  size_t i = 0;
#ifdef DENSE_LANES
  DenseMask nan = {0};
  int64_t any = 0;
  for (; n - i >= DENSE_LANES; i += DENSE_LANES) {
#if DENSE_LANES == 4
    DenseVec v = (DenseVec)_mm256_sqrt_pd((__m256d)dense_load(x + i));
#elif defined(__aarch64__)
    DenseVec v = (DenseVec)vsqrtq_f64((float64x2_t)dense_load(x + i));
#else
    DenseVec v = (DenseVec)_mm_sqrt_pd((__m128d)dense_load(x + i));
#endif
    nan |= (DenseMask)(v != v);
    dense_store(out + i, v);
  }
  for (int w = 0; w < DENSE_LANES; ++w) any |= nan[w];
  for (size_t j = 0; any && j < i; ++j)
    if (isnan(out[j])) out[j] = sqrt(x[j]);
#endif
  for (; i < n; ++i) out[i] = sqrt(x[i]);
}

/* binary64 to binary32 storage. The cast rounds to nearest even once, as
   rt_number(62) does, and NaN becomes the canonical NaN. C99 6.3.1.5 leaves a
   finite value beyond the float range undefined. The runtime relies on IEEE
   754 conversion (Annex F), which gives an infinity, on every supported target.
   tests/dense.c compares both forms at that boundary. */
static float dense_single(double x) {
  float y = (float)x;
  if (isnan(x)) {
    uint32_t word = UINT32_C(0x7fc00000);
    memcpy(&y, &word, sizeof y);
  }
  return y;
}
static void dense_narrow(float *DENSE_RESTRICT out, const double *DENSE_RESTRICT x,
                         size_t n) {
  for (size_t i = 0; i < n; ++i) out[i] = dense_single(x[i]);
}

/* ---- Transpose ---------------------------------------------------------- */

/* Square tiles keep one cache line of each of DENSE_TILE rows and columns
   live, for any stride. Partial tiles use the same loops. F64 lanes move
   unchanged, including NaN payloads. */
#define DENSE_TILE 8
#define DENSE_TRANSPOSE(name, Out, In, MOVE)                             \
  static void name(Out *DENSE_RESTRICT out, const In *DENSE_RESTRICT in, \
                   size_t m, size_t n) {                                 \
    for (size_t j0 = 0; j0 < m; j0 += DENSE_TILE) {                      \
      size_t j1 = m - j0 < DENSE_TILE ? m : j0 + DENSE_TILE;             \
      for (size_t i0 = 0; i0 < n; i0 += DENSE_TILE) {                    \
        size_t i1 = n - i0 < DENSE_TILE ? n : i0 + DENSE_TILE;           \
        for (size_t i = i0; i < i1; ++i)                                 \
          for (size_t j = j0; j < j1; ++j) {                             \
            In x = in[j * n + i];                                        \
            out[i * m + j] = MOVE;                                       \
          }                                                              \
      }                                                                  \
    }                                                                    \
  }
DENSE_TRANSPOSE(dense_transpose64, double, double, x)
DENSE_TRANSPOSE(dense_transpose_widen, double, float, x)
DENSE_TRANSPOSE(dense_transpose32, float, float, dense_single(x))
#undef DENSE_TRANSPOSE

/* ---- Matrix product ----------------------------------------------------- */

/* One NaN cell in source order. A finite, infinite or zero sum is unique,
   but blocking and compilers may swap the operands of an accumulation whose
   two sides are NaN. The first NaN product or sum is the one that stays. */
static DENSE_RARE double dense_nan_cell(const double *a, const double *b,
                                        size_t step, size_t k) {
  double x = 0.0;
  for (size_t t = 0; t < k; ++t) {
    double l = a[t], r = b[t * step], p = l * r;
    if (isnan(l) && isnan(r)) return dense_first_nan(l, r);
    x += p;
    if (isnan(x)) return x;
  }
  return x;
}

/* Rows and columns of the register block. arm64 has 32 vector registers,
   x86-64 has 16. */
#if defined(__aarch64__)
#define DENSE_MR 4
#define DENSE_NR 8
#elif defined(DENSE_LANES) && DENSE_LANES == 4
#define DENSE_MR 4
#define DENSE_NR 8
#else
#define DENSE_MR 2
#define DENSE_NR 4
#endif

/* acc[r][c] = sum over t of a[r * k + t] * b[t * step + c], each cell its own
   left-to-right chain. */
static void dense_block(double acc[DENSE_MR][DENSE_NR], const double *a,
                        const double *b, size_t step, size_t k) {
#ifdef DENSE_LANES
  enum { W = DENSE_NR / DENSE_LANES };
  DenseVec v[DENSE_MR][W];
  for (int r = 0; r < DENSE_MR; ++r)
    for (int w = 0; w < W; ++w) v[r][w] = dense_splat(0.0);
  for (size_t t = 0; t < k; ++t) {
    DenseVec y[W];
    for (int w = 0; w < W; ++w) y[w] = dense_load(b + t * step + w * DENSE_LANES);
    for (int r = 0; r < DENSE_MR; ++r) {
      DenseVec x = dense_splat(a[(size_t)r * k + t]);
      for (int w = 0; w < W; ++w) v[r][w] = v[r][w] + x * y[w];
    }
  }
  for (int r = 0; r < DENSE_MR; ++r)
    for (int w = 0; w < W; ++w) dense_store(&acc[r][w * DENSE_LANES], v[r][w]);
#else
  for (int r = 0; r < DENSE_MR; ++r)
    for (int c = 0; c < DENSE_NR; ++c) acc[r][c] = 0.0;
  for (size_t t = 0; t < k; ++t)
    for (int r = 0; r < DENSE_MR; ++r) {
      double x = a[(size_t)r * k + t];
      for (int c = 0; c < DENSE_NR; ++c) acc[r][c] += x * b[t * step + (size_t)c];
    }
#endif
}

/* Columns [j, j + nr) of the rows in `a`. `b` addresses column j. */
static void dense_panel(Header *h, int narrow, size_t row, size_t rows, size_t n,
                        size_t j, size_t nr, const double *a, const double *b,
                        size_t step, size_t k) {
  for (size_t i = 0; i < rows;) {
    double acc[DENSE_MR][DENSE_NR];
    size_t mr = rows - i < DENSE_MR ? rows - i : DENSE_MR;
    if (nr == DENSE_NR && mr == DENSE_MR) {
      dense_block(acc, a + i * k, b, step, k);
    } else {
      /* Partial blocks at the last rows and columns. */
      for (size_t r = 0; r < mr; ++r)
        for (size_t c = 0; c < nr; ++c) acc[r][c] = 0.0;
      for (size_t t = 0; t < k; ++t)
        for (size_t r = 0; r < mr; ++r) {
          double x = a[(i + r) * k + t];
          for (size_t c = 0; c < nr; ++c) acc[r][c] += x * b[t * step + c];
        }
    }
    for (size_t r = 0; r < mr; ++r)
      for (size_t c = 0; c < nr; ++c) {
        double x = acc[r][c];
        size_t at = (row + i + r) * n + j + c;
        if (narrow) {
          ((float *)h->fields)[at] = dense_single(x);
        } else {
          if (isnan(x)) x = dense_nan_cell(a + (i + r) * k, b + c, step, k);
          ((double *)h->fields)[at] = x;
        }
      }
    i += mr;
  }
}

/* Row-major m x k by k x n. F64 operands are read in place. Otherwise the
   current panel of B and DENSE_ROWS rows of A are widened into scratch. */
#define DENSE_ROWS 32
static int dense_matmul(Counts *counts, Header *h, int narrow, Slot a, Slot b,
                        size_t m, size_t k, size_t n) {
  int wide_a = dense_wide(a), wide_b = dense_wide(b);
  size_t rows = wide_a || m < DENSE_ROWS ? m : DENSE_ROWS;
  size_t width = n < DENSE_NR ? n : DENSE_NR;
  size_t cells = (wide_b ? 0 : k * width) + (wide_a ? 0 : rows * k);
  double small[DENSE_CHUNK], *scratch = small;
  if (cells > DENSE_CHUNK) {
    scratch = cells <= SIZE_MAX / sizeof(double) ? rt_malloc(counts, cells * sizeof(double)) : NULL;
    if (!scratch) return 0;
  }
  double *rows_f64 = scratch + (wide_b ? 0 : k * width);
  for (size_t i = 0; i < m; i += rows) {
    size_t count = m - i < rows ? m - i : rows;
    const double *left = dense_lanes(a, i * k, count * k, rows_f64);
    for (size_t j = 0; j < n; j += DENSE_NR) {
      size_t nr = n - j < DENSE_NR ? n - j : DENSE_NR, step = n;
      const double *right = scratch;
      if (wide_b) {
        right = (const double *)b.ptr + j;
      } else {
        for (size_t t = 0; t < k; ++t) dense_widen(scratch + t * nr, b, t * n + j, nr);
        step = nr;
      }
      dense_panel(h, narrow, i, count, n, j, nr, left, right, step, k);
    }
  }
  if (scratch != small) free(scratch);
  return 1;
}
