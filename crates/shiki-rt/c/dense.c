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
   when the C compiler was told that the target has it. No -m flag is required.
   The matrix kernels below also choose AVX2 at run time. Other compilers and
   architectures, and -DSHIKI_RT_DISABLE_SIMD, use the C99 loops, which give the
   same bits. */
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
  return real_storage(v) && storage(v.owner) == wide_lanes;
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

/* Kernels below also have an AVX2 form on x86-64, chosen at run time (ADR
   0473). It widens the vectors only: AVX2 without FMA rounds every product and
   every sum exactly as SSE2 and C99 do. */
#if defined(DENSE_LANES) && DENSE_LANES == 2 && defined(__x86_64__)
#include <cpuid.h>
#define DENSE_WIDE __attribute__((target("avx2")))
static int dense_avx2(void) {
  static int known; /* 0 before the first call, then 1 (no) or 2 (yes) */
  int state = __atomic_load_n(&known, __ATOMIC_RELAXED);
  if (!state) {
    unsigned a, b, c, d;
    state = 1;
    /* The CPU has AVX and XGETBV, the system saves YMM, the CPU has AVX2. */
    if (__get_cpuid(1, &a, &b, &c, &d) && (c >> 27 & 1) && (c >> 28 & 1)) {
      unsigned low, high;
      __asm__ volatile(".byte 0x0f, 0x01, 0xd0" : "=a"(low), "=d"(high) : "c"(0));
      if ((low & 6) == 6 && __get_cpuid_count(7, 0, &a, &b, &c, &d) && (b >> 5 & 1)) state = 2;
    }
    __atomic_store_n(&known, state, __ATOMIC_RELAXED);
  }
  return state == 2;
}
#endif
#if defined(__GNUC__) || defined(__clang__)
#define DENSE_INLINE static inline __attribute__((always_inline))
#else
#define DENSE_INLINE static inline
#endif
/* `name` runs `name##_loops`, compiled for the baseline and for AVX2. The
   loops only combine independent lanes, so both give the same bits. */
#ifdef DENSE_WIDE
#define DENSE_CLONES(name, PARAMS, ARGS)                          \
  static DENSE_WIDE void name##_avx2 PARAMS { name##_loops ARGS; } \
  static void name PARAMS {                                       \
    if (dense_avx2()) name##_avx2 ARGS;                           \
    else name##_loops ARGS;                                       \
  }
#else
#define DENSE_CLONES(name, PARAMS, ARGS) \
  static void name PARAMS { name##_loops ARGS; }
#endif

/* One NaN cell in source order. A finite, infinite or zero sum is unique,
   but blocking and compilers may swap the operands of an accumulation whose
   two sides are NaN. The first NaN product or sum is the one that stays. */
static DENSE_RARE double dense_nan_cell(Slot a, size_t row, Slot b, size_t col,
                                        size_t step, size_t k) {
  double x = 0.0;
  for (size_t t = 0; t < k; ++t) {
    double l = dense_slot(a, row + t), r = dense_slot(b, col + t * step), p = l * r;
    if (isnan(l) && isnan(r)) return dense_first_nan(l, r);
    x += p;
    if (isnan(x)) return x;
  }
  return x;
}

/* The register block: 6 rows by 8 columns fills the 16 registers of AVX2. The
   other blocks fit the caches. DENSE_KC steps of a packed panel of B stay in
   L1, DENSE_MC packed rows of A in L2 and DENSE_NC packed columns of B in L3. */
#define DENSE_MR 6
#define DENSE_NR 8
#define DENSE_KC 256
#define DENSE_MC 72
#define DENSE_NC 1024

/* c[r][j] += sum over t of a[t][r] * b[t][j]. Each cell is its own chain in
   order of t and continues from c, so splitting k into blocks of DENSE_KC
   does not change any rounding. `T` is a vector of `L` lanes. A pass over k
   updates two of them per row. The sums have names because GCC keeps an array
   of them in memory, which is half as fast. */
#define DENSE_ROWS(DO) DO(0) DO(1) DO(2) DO(3) DO(4) DO(5)
#define DENSE_READ(r)                      \
  memcpy(&p##r, out + r * step, sizeof y); \
  memcpy(&q##r, out + r * step + sizeof y / sizeof(double), sizeof y);
#define DENSE_STEP(r)     \
  p##r = p##r + x[r] * y; \
  q##r = q##r + x[r] * z;
#define DENSE_WRITE(r)                     \
  memcpy(out + r * step, &p##r, sizeof y); \
  memcpy(out + r * step + sizeof y / sizeof(double), &q##r, sizeof y);
#define DENSE_KERNEL(name, ATTR, T, L)                               \
  static ATTR void name(double *DENSE_RESTRICT c, size_t step,       \
                        const double *DENSE_RESTRICT a,              \
                        const double *DENSE_RESTRICT b, size_t k) {  \
    for (size_t j = 0; j < DENSE_NR; j += 2 * (L)) {                 \
      T y, z, p0, p1, p2, p3, p4, p5, q0, q1, q2, q3, q4, q5;        \
      const double *x = a, *from = b + j;                            \
      double *out = c + j;                                           \
      DENSE_ROWS(DENSE_READ)                                         \
      for (size_t t = 0; t < k; ++t, x += DENSE_MR, from += DENSE_NR) { \
        memcpy(&y, from, sizeof y);                                  \
        memcpy(&z, from + (L), sizeof z);                            \
        DENSE_ROWS(DENSE_STEP)                                       \
      }                                                              \
      DENSE_ROWS(DENSE_WRITE)                                        \
    }                                                                \
  }
#if defined(DENSE_LANES)
DENSE_KERNEL(dense_block, , DenseVec, DENSE_LANES)
#ifdef DENSE_WIDE
typedef double DenseVec4 __attribute__((vector_size(32)));
DENSE_KERNEL(dense_block_avx2, DENSE_WIDE, DenseVec4, 4)
#endif
#else
static void dense_block(double *DENSE_RESTRICT c, size_t step, const double *DENSE_RESTRICT a,
                        const double *DENSE_RESTRICT b, size_t k) {
  for (size_t t = 0; t < k; ++t)
    for (size_t r = 0; r < DENSE_MR; ++r)
      for (size_t j = 0; j < DENSE_NR; ++j)
        c[r * step + j] += a[t * DENSE_MR + r] * b[t * DENSE_NR + j];
}
#endif
#undef DENSE_KERNEL
#undef DENSE_WRITE
#undef DENSE_STEP
#undef DENSE_READ
#undef DENSE_ROWS

/* Row t of B, columns [j, j + n), into panels of DENSE_NR columns that are k
   rows long. Row i of A, steps [t, t + k), into strips of DENSE_MR rows. */
static void dense_pack_b(double *DENSE_RESTRICT out, const double *DENSE_RESTRICT row,
                         size_t t, size_t k, size_t n) {
  for (size_t j = 0; j < n; j += DENSE_NR) {
    double *p = out + j * k + t * DENSE_NR;
    size_t nr = n - j < DENSE_NR ? n - j : DENSE_NR;
    for (size_t c = 0; c < nr; ++c) p[c] = row[j + c];
    for (size_t c = nr; c < DENSE_NR; ++c) p[c] = 0.0;
  }
}
static void dense_pack_a(double *DENSE_RESTRICT out, const double *DENSE_RESTRICT row,
                         size_t i, size_t k) {
  double *p = out + i / DENSE_MR * DENSE_MR * k + i % DENSE_MR;
  for (size_t t = 0; t < k; ++t) p[t * DENSE_MR] = row[t];
}

/* Doubles in one packed block of A, in one of B and in one widened row. */
typedef struct { size_t left, right, line; } DenseRoom;
static DenseRoom dense_room(size_t m, size_t k, size_t n) {
  size_t kc = k < DENSE_KC ? k : DENSE_KC, mc = m < DENSE_MC ? m : DENSE_MC;
  size_t nc = n < DENSE_NC ? n : DENSE_NC;
  mc = (mc + DENSE_MR - 1) / DENSE_MR * DENSE_MR;
  nc = (nc + DENSE_NR - 1) / DENSE_NR * DENSE_NR;
  return (DenseRoom){mc * kc, nc * kc, kc > nc ? kc : nc};
}

/* Row-major m x k by k x n, added to `c`. Operands that are not F64 lanes are
   widened one row at a time while they are packed. */
static void dense_product(double *DENSE_RESTRICT c, Slot a, Slot b, size_t m,
                          size_t k, size_t n, double *scratch) {
  void (*block)(double *, size_t, const double *, const double *, size_t) = dense_block;
#ifdef DENSE_WIDE
  if (dense_avx2()) block = dense_block_avx2;
#endif
  DenseRoom room = dense_room(m, k, n);
  double *left = scratch, *right = left + room.left, *line = right + room.right;
  for (size_t j0 = 0; j0 < n; j0 += DENSE_NC) {
    size_t cols = n - j0 < DENSE_NC ? n - j0 : DENSE_NC;
    for (size_t t0 = 0; t0 < k; t0 += DENSE_KC) {
      size_t steps = k - t0 < DENSE_KC ? k - t0 : DENSE_KC;
      for (size_t t = 0; t < steps; ++t)
        dense_pack_b(right, dense_lanes(b, (t0 + t) * n + j0, cols, line), t, steps, cols);
      for (size_t i0 = 0; i0 < m; i0 += DENSE_MC) {
        size_t rows = m - i0 < DENSE_MC ? m - i0 : DENSE_MC;
        for (size_t i = 0; i < rows; ++i)
          dense_pack_a(left, dense_lanes(a, (i0 + i) * k + t0, steps, line), i, steps);
        /* The rows of the last strip that do not exist. */
        for (size_t i = rows; i % DENSE_MR; ++i)
          for (size_t t = 0; t < steps; ++t)
            left[i / DENSE_MR * DENSE_MR * steps + t * DENSE_MR + i % DENSE_MR] = 0.0;
        for (size_t j = 0; j < cols; j += DENSE_NR)
          for (size_t i = 0; i < rows; i += DENSE_MR) {
            double *cell = c + (i0 + i) * n + j0 + j;
            const double *x = left + i * steps, *y = right + j * steps;
            size_t mr = rows - i < DENSE_MR ? rows - i : DENSE_MR;
            size_t nr = cols - j < DENSE_NR ? cols - j : DENSE_NR;
            if (mr == DENSE_MR && nr == DENSE_NR) {
              block(cell, n, x, y, steps);
              continue;
            }
            double part[DENSE_MR * DENSE_NR] = {0};
            for (size_t r = 0; r < mr; ++r)
              for (size_t s = 0; s < nr; ++s) part[r * DENSE_NR + s] = cell[r * n + s];
            block(part, DENSE_NR, x, y, steps);
            for (size_t r = 0; r < mr; ++r)
              for (size_t s = 0; s < nr; ++s) cell[r * n + s] = part[r * DENSE_NR + s];
          }
      }
    }
  }
}

/* The product in `h`, rounded once to F32 for `narrow`. 0 if out of memory. */
static int dense_matmul(Counts *counts, Header *h, int narrow, Slot a, Slot b,
                        size_t m, size_t k, size_t n) {
  DenseRoom parts = dense_room(m, k, n);
  size_t cells = m * n;
  size_t room = parts.left + parts.right + parts.line + (narrow ? cells : 0);
  double fixed[4 * DENSE_CHUNK], *scratch = fixed;
  if (room > sizeof fixed / sizeof *fixed) {
    scratch = room <= SIZE_MAX / sizeof(double) ? rt_malloc(counts, room * sizeof(double)) : NULL;
    if (!scratch) return 0;
  }
  double *out = narrow ? scratch + (room - cells) : (double *)h->fields;
  for (size_t i = 0; i < cells; ++i) out[i] = 0.0;
  dense_product(out, a, b, m, k, n, scratch);
  if (narrow) {
    dense_narrow((float *)h->fields, out, cells);
  } else {
    int nan = 0;
    for (size_t i = 0; i < cells; ++i) nan |= out[i] != out[i];
    for (size_t i = 0; nan && i < cells; ++i)
      if (isnan(out[i])) out[i] = dense_nan_cell(a, i / n * k, b, i % n, n, k);
  }
  if (scratch != fixed) free(scratch);
  return 1;
}

/* ---- Householder reflections and plane rotations ------------------------ */

/* Every sum of a reflection runs over rows, so one pass over the contiguous
   rows advances the independent sums of all columns together. The sums are
   the ones that `std.linalg` computes, in the same order (ADR 0473). */

/* w[j] += sum over i of s[i] * a[i * step + j]. */
DENSE_INLINE void dense_gather_loops(double *DENSE_RESTRICT w, const double *DENSE_RESTRICT a,
                                     size_t step, const double *DENSE_RESTRICT s,
                                     size_t rows, size_t n) {
  size_t i = 0;
  for (; rows - i >= 4; i += 4) {
    const double *x = a + i * step, *y = x + step, *z = y + step, *u = z + step;
    double p = s[i], q = s[i + 1], r = s[i + 2], t = s[i + 3];
    for (size_t j = 0; j < n; ++j)
      w[j] = w[j] + p * x[j] + q * y[j] + r * z[j] + t * u[j];
  }
  for (; i < rows; ++i) {
    const double *x = a + i * step;
    double p = s[i];
    for (size_t j = 0; j < n; ++j) w[j] = w[j] + p * x[j];
  }
}
DENSE_CLONES(dense_gather, (double *DENSE_RESTRICT w, const double *DENSE_RESTRICT a, size_t step,
                            const double *DENSE_RESTRICT s, size_t rows, size_t n),
             (w, a, step, s, rows, n))

/* a[i * step + j] -= s[i] * w[j]. */
DENSE_INLINE void dense_reflect_loops(double *DENSE_RESTRICT a, size_t step,
                                      const double *DENSE_RESTRICT s,
                                      const double *DENSE_RESTRICT w, size_t rows, size_t n) {
  for (size_t i = 0; i < rows; ++i) {
    double *DENSE_RESTRICT x = a + i * step;
    double p = s[i];
    for (size_t j = 0; j < n; ++j) x[j] = x[j] - p * w[j];
  }
}
DENSE_CLONES(dense_reflect, (double *DENSE_RESTRICT a, size_t step, const double *DENSE_RESTRICT s,
                             const double *DENSE_RESTRICT w, size_t rows, size_t n),
             (a, step, s, w, rows, n))

/* a[i * step + j] -= w[i] * v[j], then -= v[i] * w[j]. */
DENSE_INLINE void dense_reflect_both_loops(double *DENSE_RESTRICT a, size_t step,
                                           const double *DENSE_RESTRICT v,
                                           const double *DENSE_RESTRICT w, size_t n) {
  for (size_t i = 0; i < n; ++i) {
    double *DENSE_RESTRICT x = a + i * step;
    double p = w[i], q = v[i];
    for (size_t j = 0; j < n; ++j) x[j] = x[j] - p * v[j] - q * w[j];
  }
}
DENSE_CLONES(dense_reflect_both, (double *DENSE_RESTRICT a, size_t step,
                                  const double *DENSE_RESTRICT v,
                                  const double *DENSE_RESTRICT w, size_t n),
             (a, step, v, w, n))

/* The n numbers of a row pair after a plane rotation. */
DENSE_INLINE void dense_rotate_loops(double *DENSE_RESTRICT low, double *DENSE_RESTRICT high,
                                     double c, double s, size_t n) {
  for (size_t j = 0; j < n; ++j) {
    double y = low[j], z = high[j];
    low[j] = c * y - s * z;
    high[j] = s * y + c * z;
  }
}
DENSE_CLONES(dense_rotate, (double *DENSE_RESTRICT low, double *DENSE_RESTRICT high, double c,
                            double s, size_t n),
             (low, high, c, s, n))

static int dense_finite(const double *x, size_t n) {
  int bad = 0;
  for (size_t i = 0; i < n; ++i) bad |= x[i] - x[i] != 0.0;
  return !bad;
}

/* `householder_qr` of std.linalg: m x n in `r`, which is overwritten, into the
   thin Q (m x n) and R (n x n) in `out`. `q` holds m x m + 2 m doubles. */
static void dense_qr(double *DENSE_RESTRICT out, double *DENSE_RESTRICT r,
                     double *DENSE_RESTRICT q, size_t m, size_t n) {
  double *v = q + m * m, *w = v + m;
  for (size_t i = 0; i < m * m; ++i) q[i] = 0.0;
  for (size_t i = 0; i < m; ++i) q[i * m + i] = 1.0;
  for (size_t k = 0; k < n; ++k) {
    double peak = 0.0, squares = 0.0, length = 1.0;
    for (size_t i = k; i < m; ++i) {
      double x = fabs(r[i * n + k]);
      if (x > peak) peak = x;
    }
    if (!(peak > 0.0)) continue;
    for (size_t i = k; i < m; ++i) {
      double x = r[i * n + k] / peak;
      squares += x * x;
    }
    double head = r[k * n + k] / peak;
    double lead = head + (head >= 0.0 ? 1.0 : -1.0) * sqrt(squares);
    v[k] = 1.0;
    for (size_t i = k + 1; i < m; ++i) {
      v[i] = r[i * n + k] / peak / lead;
      length += v[i] * v[i];
    }
    double beta = 2.0 / length;
    for (size_t j = k; j < n; ++j) w[j] = 0.0;
    dense_gather(w + k, r + k * n + k, n, v + k, m - k, n - k);
    double *scaled = out; /* m <= m * n doubles that are written last */
    for (size_t i = k; i < m; ++i) scaled[i] = beta * v[i];
    dense_reflect(r + k * n + k, n, scaled + k, w + k, m - k, n - k);
    /* q[j * m + i] is entry (i, j) of Q. */
    for (size_t i = 0; i < m; ++i) w[i] = 0.0;
    dense_gather(w, q + k * m, m, v + k, m - k, m);
    for (size_t i = 0; i < m; ++i) w[i] = beta * w[i];
    dense_reflect(q + k * m, m, v + k, w, m - k, m);
  }
  for (size_t i = 0; i < m; ++i)
    for (size_t j = 0; j < n; ++j) out[i * n + j] = q[j * m + i];
  for (size_t i = 0; i < n * n; ++i) out[m * n + i] = r[i];
}

/* `eliminate` of std.linalg: n x n in `a` into L and U, then the pivots and
   the sign behind them. 0 for a singular matrix. `scales` holds the n largest
   magnitudes of the rows, then those of the columns (ADR 0471). A block of
   columns is factored first. Then each row takes its updates in order of the
   pivots. `minus` holds n doubles. */
static int dense_lu(double *a, double *DENSE_RESTRICT minus, size_t n, const double *scales) {
  enum { BLOCK = 16 };
  double *pivots = a + n * n, sign = 1.0;
  for (size_t i = 0; i < n; ++i) pivots[i] = (double)i;
  for (size_t k0 = 0; k0 < n; k0 += BLOCK) {
    size_t k1 = n - k0 < BLOCK ? n : k0 + BLOCK;
    for (size_t k = k0; k < k1; ++k) {
      double *top = a + k * n, peak = fabs(top[k]);
      size_t at = k;
      for (size_t i = k + 1; i < n; ++i) {
        double x = fabs(a[i * n + k]);
        if (x > peak) peak = x, at = i;
      }
      /* The pivot is still at `at`, and its own row is pivots[at]. */
      /* The spacing of subnormal numbers is constant, hence the second limit. */
      double limit = (double)n * 1e-15;
      if (peak <= scales[(size_t)pivots[at]] * scales[n + k] * limit || peak <= 0x1p-1022 * limit) return 0;
      if (at != k) {
        double *other = a + at * n, x = pivots[k];
        sign = -sign;
        pivots[k] = pivots[at], pivots[at] = x;
        for (size_t j = 0; j < n; ++j) x = top[j], top[j] = other[j], other[j] = x;
      }
      for (size_t i = k + 1; i < n; ++i) {
        double *row = a + i * n, factor = row[k] / top[k];
        row[k] = factor;
        for (size_t j = k + 1; j < k1; ++j) row[j] = row[j] - factor * top[j];
      }
    }
    if (k1 == n) break;
    /* x + (-p) * q rounds as x - p * q. */
    for (size_t i = k0 + 1; i < n; ++i) {
      size_t steps = (i < k1 ? i : k1) - k0;
      for (size_t t = 0; t < steps; ++t) minus[t] = -a[i * n + k0 + t];
      dense_gather(a + i * n + k1, a + k0 * n + k1, n, minus, steps, n - k1);
    }
  }
  pivots[n] = sign;
  return 1;
}

/* `substitute_rows` of std.linalg on the n x n rows of `x`. `minus` holds n
   doubles. */
static void dense_substitute(double *x, const double *DENSE_RESTRICT lu,
                             double *DENSE_RESTRICT minus, size_t n) {
  for (size_t i = 1; i < n; ++i) {
    for (size_t k = 0; k < i; ++k) minus[k] = -lu[i * n + k];
    dense_gather(x + i * n, x, n, minus, i, n);
  }
  for (size_t i = n; i-- > 0;) {
    double *row = x + i * n, diag = lu[i * n + i];
    for (size_t k = i + 1; k < n; ++k) minus[k] = -lu[i * n + k];
    if (i + 1 < n) dense_gather(row, x + (i + 1) * n, n, minus + i + 1, n - i - 1, n);
    for (size_t j = 0; j < n; ++j) row[j] = row[j] / diag;
  }
}

/* `reduce_symmetric` of std.linalg: the diagonal, the entries beside it and,
   for `vectors`, the n x n basis in `out`. `a` is overwritten. `q` holds
   3 n doubles, and n x n more for `vectors`. */
static void dense_tridiagonal(double *DENSE_RESTRICT out, double *DENSE_RESTRICT a,
                              double *DENSE_RESTRICT q, size_t n, int vectors) {
  double *d = out, *e = out + n, *tau = q, *v = tau + n, *w = v + n;
  for (size_t i = 0; i < n; ++i) e[i] = tau[i] = 0.0;
  for (size_t k = 0; k + 1 < n; ++k) {
    /* a[j * n + i] is entry (i, j), so row k is read from column k. */
    size_t from = k + 1, rest = n - from;
    double x0 = a[from * n + k], unit = 0.0, dot = 0.0;
    d[k] = a[k * n + k];
    for (size_t j = k + 2; j < n; ++j) {
      double x = fabs(a[j * n + k]);
      if (x > unit) unit = x;
    }
    if (unit == 0.0) {
      e[k] = x0;
      continue;
    }
    if (fabs(x0) > unit) unit = fabs(x0);
    double first = x0 / unit, sum = first * first;
    for (size_t j = k + 2; j < n; ++j) {
      double x = a[j * n + k] / unit;
      v[j] = x;
      sum += x * x;
    }
    double size = sqrt(sum), alpha = x0 >= 0.0 ? -size : size;
    double t = (alpha - first) / alpha, lead = first - alpha;
    e[k] = alpha * unit;
    tau[k] = t;
    v[from] = 1.0;
    for (size_t j = k + 2; j < n; ++j) v[j] = v[j] / lead;
    for (size_t i = from; i < n; ++i) w[i] = 0.0;
    dense_gather(w + from, a + from * n + from, n, v + from, rest, rest);
    for (size_t i = from; i < n; ++i) {
      w[i] = t * w[i];
      dot += w[i] * v[i];
    }
    double half = 0.5 * t * dot;
    for (size_t i = from; i < n; ++i) w[i] = w[i] - half * v[i];
    dense_reflect_both(a + from * n + from, n, v + from, w + from, rest);
    /* Column k is finished. Keep the reflection in row k. */
    if (vectors)
      for (size_t j = from; j < n; ++j) a[k * n + j] = v[j];
  }
  d[n - 1] = a[n * n - 1];
  if (!vectors) return;
  double *basis = w + n;
  for (size_t i = 0; i < n * n; ++i) basis[i] = 0.0;
  for (size_t i = 0; i < n; ++i) basis[i * n + i] = 1.0;
  for (size_t k = n > 2 ? n - 2 : 0; k-- > 0;) {
    size_t from = k + 1, rest = n - from;
    double t = tau[k];
    if (t == 0.0) continue;
    for (size_t i = from; i < n; ++i) w[i] = 0.0;
    dense_gather(w + from, basis + from * n + from, n, a + k * n + from, rest, rest);
    for (size_t i = from; i < n; ++i) w[i] = t * w[i];
    dense_reflect(basis + from * n + from, n, a + k * n + from, w + from, rest, rest);
  }
  for (size_t i = 0; i < n; ++i)
    for (size_t j = 0; j < n; ++j) out[2 * n + i * n + j] = basis[j * n + i];
}
