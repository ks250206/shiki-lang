// Issue #613: contiguous, blocked and vector kernels against lane-by-lane
// references. The same program is built with and without the vector paths, and
// prints a digest of every result, so both builds must agree bit for bit.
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

#if defined(SHIKI_RT_DISABLE_SIMD) && defined(DENSE_LANES)
#error "the scalar build must not use vector types"
#endif
#if !defined(SHIKI_RT_DISABLE_SIMD) && !defined(DENSE_LANES) && \
    (defined(__aarch64__) || defined(__SSE2__))
#error "the default build must use the baseline vector ISA"
#endif

U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  fprintf(stderr, "unexpected trap: %s\n", t->message);
  abort();
}

#define CHECK(x)                                                    \
  do {                                                              \
    if (!(x)) {                                                     \
      fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #x);       \
      abort();                                                      \
    }                                                               \
  } while (0)

static int64_t bits(double x) {
  int64_t w;
  memcpy(&w, &x, sizeof w);
  return w;
}
static double number(uint64_t w) {
  double x;
  memcpy(&x, &w, sizeof x);
  return x;
}
static uint64_t digest = UINT64_C(1469598103934665603);
static void mix(uint64_t w) { digest = (digest ^ w) * UINT64_C(1099511628211); }

static uint64_t state = UINT64_C(88172645463325252);
static uint64_t next(void) {
  state ^= state << 13;
  state ^= state >> 7;
  state ^= state << 17;
  return state;
}
static const uint64_t specials[] = {
    0, UINT64_C(0x8000000000000000),                                 // +-0
    UINT64_C(0x7ff0000000000000), UINT64_C(0xfff0000000000000),      // +-inf
    UINT64_C(0x7ff8000000000000), UINT64_C(0xfff8000000000000),      // quiet NaN
    UINT64_C(0x7ff8000000000123), UINT64_C(0xfff800000000beef),      // payloads
    UINT64_C(0x7ff0000000000001), UINT64_C(0xfff4000000000007),      // signaling
    1, UINT64_C(0x000fffffffffffff), UINT64_C(0x7fefffffffffffff),   // subnormal, max
    UINT64_C(0x47efffffe0000000), UINT64_C(0x47efffffefffffff),      // F32 max, below inf
    UINT64_C(0x47effffff0000000), UINT64_C(0x3690000000000000),      // to inf, F32 min / 2
    UINT64_C(0x3690000000000001), UINT64_C(0x380fffffffffffff),
    UINT64_C(0x3ff0000010000000), UINT64_C(0x3ff0000030000000),      // F32 ties
    UINT64_C(0x4341c37937e08000), UINT64_C(0xc341c37937e08000)};     // +-1e16
enum { FINITE, MIXED, SPECIAL, MODES };
static double value(int mode) {
  if (mode == SPECIAL || (mode == MIXED && next() % 24 == 0))
    return number(specials[next() % (sizeof specials / sizeof *specials)]);
  double x = (double)(int64_t)next() * 0x1p-60;
  return next() % 4 ? x : x * 1e16;  // Cancellation loses low bits.
}

// Storage layouts of the same logical F64 lanes. VIEW starts inside a larger
// F64 allocation, at an address that is not 16-byte aligned.
enum { WIDE, NARROW, SLOTS, VIEW, LAYOUTS };
static Slot array(Frame *f, const double *xs, size_t n, int layout) {
  size_t skip = layout == VIEW;
  Header *h = allocate(f, n + 2 * skip, layout == NARROW ? 4 : layout == SLOTS ? sizeof(Slot) : 8);
  CHECK(h);
  h->depth = 1;
  h->desc->storage = layout == NARROW ? narrow_lanes : layout == SLOTS ? SLOT_STORAGE : wide_lanes;
  if (layout == SLOTS) h->len = n;
  if (skip) {
    put_wide_word(h->fields, 0, bits(-99.0));
    put_wide_word(h->fields, n + 1, bits(-99.0));
  }
  for (size_t i = 0; i < n; ++i) {
    if (layout == SLOTS) h->fields[i] = (Slot){.kind = FLOAT64, .word = bits(xs[i])};
    else write_real(h, i + skip, bits(xs[i]));
  }
  return (Slot){.kind = ARRAY, .owner = h, .ptr = (double *)h->fields + skip, .u.len = n};
}
static double lane(Slot v, size_t i) { return number((uint64_t)logical_field(v, i).word); }

static double quiet(double x) { return number((uint64_t)bits(x) | UINT64_C(1) << 51); }
// `x op y` with operands in source order, including which NaN survives.
static double scalar_op(const char *op, double x, double y) {
  if (isnan(x) && isnan(y)) {
#if defined(__aarch64__)
    int x_quiet = (bits(x) >> 51 & 1) != 0, y_quiet = (bits(y) >> 51 & 1) != 0;
    if (x_quiet && !y_quiet) return quiet(y);
#endif
    return quiet(x);
  }
  switch (op[0]) {
  case 'a': return x + y;
  case 's': return x - y;
  case 'm': return x * y;
  default: return x / y;
  }
}
static uint64_t stored(double x, int narrow) {
  return (uint64_t)(narrow ? rt_number(NULL, 62, bits(x), 0, 0, NULL, 0) : bits(x));
}
static void expect(Slot v, size_t i, double x, int narrow) {
  uint64_t got = (uint64_t)logical_field(v, i).word, want = stored(x, narrow);
  if (got != want) {
    fprintf(stderr, "lane %zu of %zu: %016" PRIx64 " != %016" PRIx64 "\n", i, v.u.len, got, want);
    abort();
  }
  mix(got);
}

static void clear(Frame *f) {
  for (U i = 0; i < f->n; ++i)
    if (f->slots[i].owner) release(f, &f->slots[i]);
    else f->slots[i] = (Slot){0};
}
static Slot tensor(Context *ctx, Frame *f, const char *op, const char *type, U n) {
  size_t a = strlen(op) + 1, b = strlen(type) + 1;
  Site *s = calloc(1, sizeof(Site) + n * sizeof(U) + a + b);
  CHECK(s);
  s->dst = 3;
  s->n = n;
  for (U i = 0; i < n; ++i) s->ids[i] = i;
  memcpy((char *)(s->ids + n), op, a);
  memcpy((char *)(s->ids + n) + a, type, b);
  CHECK(!shiki_rt_value(ctx, f, s, TENSOR));
  free(s);
  if (f->slots[3].kind == TENSOR) f->slots[3].word = 0;  // The type was in s.
  return f->slots[3];
}
static void retype(Slot *v, const char *type) {
  v->kind = TENSOR;
  v->word = (int64_t)(intptr_t)type;
}

static const size_t lengths[] = {0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17,
                                 31, 32, 33, 255, 256, 257, 511, 513};
#define COUNT(xs) (sizeof(xs) / sizeof *(xs))

static void elementwise(Context *ctx, Frame *f) {
  static const char *binary[] = {"add", "sub", "mul", "div"};
  static const char *unary[] = {"neg", "relu", "sqrt", "from_array"};
  double xs[513], ys[513];
  char type[64];
  for (int mode = 0; mode < MODES; ++mode)
    for (int left = 0; left < LAYOUTS; ++left)
      for (size_t z = 0; z < COUNT(lengths); ++z)
        for (int narrow = 0; narrow < 2; ++narrow) {
          size_t n = lengths[z];
          snprintf(type, sizeof type, "Tensor[%s, %zu]", narrow ? "F32" : "F64", n);
          for (int right = 0; right <= LAYOUTS; ++right)  // The last one broadcasts.
            for (size_t k = 0; k < COUNT(binary); ++k) {
              double scalar = value(mode);
              for (size_t i = 0; i < n; ++i) xs[i] = value(mode), ys[i] = value(mode);
              f->slots[0] = array(f, xs, n, left);
              f->slots[1] = right < LAYOUTS ? array(f, ys, n, right)
                                            : (Slot){.kind = FLOAT64, .word = bits(scalar)};
              Slot out = tensor(ctx, f, binary[k], type, 2);
              for (size_t i = 0; i < n; ++i) {
                double y = right < LAYOUTS ? lane(f->slots[1], i) : scalar;
                expect(out, i, scalar_op(binary[k], lane(f->slots[0], i), y), narrow);
              }
              clear(f);
            }
          for (size_t k = 0; k < COUNT(unary); ++k) {
            for (size_t i = 0; i < n; ++i) xs[i] = value(mode);
            f->slots[0] = array(f, xs, n, left);
            Slot out = tensor(ctx, f, unary[k], type, 1);
            for (size_t i = 0; i < n; ++i) {
              double x = lane(f->slots[0], i);
              double y = k == 0 ? -x : k == 1 ? (x <= 0 ? 0 : x) : k == 2 ? sqrt(x) : x;
              expect(out, i, y, narrow);
            }
            clear(f);
          }
        }
}

// Maxima by explicit bits: NaNs are skipped and the last equal value stays.
static void maxima(Context *ctx, Frame *f) {
  static const uint64_t zero = 0, minus = UINT64_C(0x8000000000000000),
      three = UINT64_C(0x4008000000000000), low = UINT64_C(0xfff0000000000000),
      q1 = UINT64_C(0x7ff8000000000000), q2 = UINT64_C(0xfff8000000000123),
      s1 = UINT64_C(0x7ff0000000000001), s2 = UINT64_C(0xfff4000000000007);
  const struct { uint64_t x, y, want; } cases[] = {
      {zero, minus, minus}, {minus, zero, zero}, {q1, three, three},
      {three, q1, three},   {s1, three, three},  {three, s1, three},
      {q1, q2, low},        {s1, s2, low},       {q1, s2, low},
      {s2, q1, low},        {low, low, low},     {low, q1, low},
      {q2, minus, minus},   {minus, s1, minus}};
  static const size_t pads[] = {0, 1, 7, 255, 256};  // Both sides of a chunk.
  double xs[258];
  for (int layout = 0; layout < LAYOUTS; ++layout) {
    f->slots[0] = array(f, xs, 0, layout);
    CHECK((uint64_t)tensor(ctx, f, "max", "Tensor[F64, 0]", 1).word == low);
    clear(f);
    for (size_t c = 0; c < COUNT(cases); ++c)
      for (size_t p = 0; p < COUNT(pads); ++p) {
        size_t n = pads[p];
        for (size_t i = 0; i < n; ++i) xs[i] = -INFINITY;
        xs[n] = number(cases[c].x), xs[n + 1] = number(cases[c].y);
        f->slots[0] = array(f, xs, n + 2, layout);
        uint64_t got = (uint64_t)tensor(ctx, f, "max", "Tensor[F64, 0]", 1).word;
        CHECK(got == cases[c].want);
        mix(got);
        clear(f);
      }
  }
}

// Sums of two NaNs by explicit bits. C may swap the operands of `x + y[i]`,
// which only shows when both are NaN. The payloads fit in F32 storage.
static void nan_sums(Context *ctx, Frame *f) {
  static const uint64_t q1 = UINT64_C(0x7ff8000000000000), q2 = UINT64_C(0xfff8000060000000),
      s1 = UINT64_C(0x7ff0000020000000), s2 = UINT64_C(0xfff4000040000000),
      quieted1 = UINT64_C(0x7ff8000020000000), quieted2 = UINT64_C(0xfffc000040000000);
  // x86-64 keeps the left NaN. arm64 prefers a signaling one, and only the
  // right one can be: the chain has already quieted the left one.
  const struct { uint64_t x, y, left, signaling; } cases[] = {
      {q1, q2, q1, q1},       {q2, q1, q2, q2},
      {s1, q2, quieted1, quieted1}, {q2, s1, q2, quieted1},
      {s1, s2, quieted1, quieted2}, {s2, s1, quieted2, quieted1},
      {q1, s2, q1, quieted2}, {s2, q1, quieted2, quieted2}};
  static const size_t pads[] = {0, 1, 7, 254, 255, 256};  // Both sides of a chunk.
  static const size_t gaps[] = {0, 1, 256};               // Lanes between the NaNs.
  static const char *ops[] = {"sum", "mean"};
  double xs[256 + 256 + 5];
  for (int layout = 0; layout < LAYOUTS; ++layout)
    for (size_t c = 0; c < COUNT(cases); ++c)
      for (size_t p = 0; p < COUNT(pads); ++p)
        for (size_t g = 0; g < COUNT(gaps); ++g)
          for (size_t tail = 0; tail < 4; tail += 3) {
            size_t x = pads[p], y = x + 1 + gaps[g], n = y + 1 + tail;
            for (size_t i = 0; i < n; ++i) xs[i] = 1.5;
            xs[x] = number(cases[c].x), xs[y] = number(cases[c].y);
            f->slots[0] = array(f, xs, n, layout);
            uint64_t want = cases[c].left;
#if defined(__aarch64__)
            // Narrowing to F32 quiets a NaN when it is stored.
            if (layout != NARROW) want = cases[c].signaling;
#endif
            for (size_t k = 0; k < COUNT(ops); ++k) {
              uint64_t got = (uint64_t)tensor(ctx, f, ops[k], "Tensor[F64, 0]", 1).word;
              if (got != want)
                fprintf(stderr, "%s: layout %d, case %zu, lanes %zu and %zu of %zu: %016" PRIx64
                        " != %016" PRIx64 "\n", ops[k], layout, c, x, y, n, got, want);
              CHECK(got == want);
              mix(got);
            }
            clear(f);
          }
}

static void reductions(Context *ctx, Frame *f) {
  double xs[513];
  for (int mode = 0; mode < MODES; ++mode)
    for (int layout = 0; layout < LAYOUTS; ++layout)
      for (size_t z = 0; z < COUNT(lengths); ++z) {
        size_t n = lengths[z];
        for (size_t i = 0; i < n; ++i) xs[i] = value(mode);
        f->slots[0] = array(f, xs, n, layout);
        double sum = -0.0, max = -INFINITY;
        for (size_t i = 0; i < n; ++i) {
          double x = lane(f->slots[0], i);
          sum = scalar_op("add", sum, x);
          if (x >= max) max = x;  // Rust: fold(-inf, |a, b| if b >= a { b } else { a })
        }
        CHECK(tensor(ctx, f, "sum", "Tensor[F64, 0]", 1).word == bits(sum));
        CHECK(tensor(ctx, f, "mean", "Tensor[F64, 0]", 1).word == bits(sum / (double)n));
        int64_t got = tensor(ctx, f, "max", "Tensor[F64, 0]", 1).word;
        CHECK(got == bits(max));
        mix((uint64_t)bits(sum));
        mix((uint64_t)got);
        clear(f);
      }
  // The 1 is lost only from left to right. Lane-split sums would give 1 or 2.
  for (size_t n = 3; n <= 33; ++n) {
    for (size_t i = 0; i < n; ++i) xs[i] = 0;
    xs[0] = 1.0, xs[1] = 1e16, xs[n - 1] = -1e16;
    f->slots[0] = array(f, xs, n, WIDE);
    CHECK(tensor(ctx, f, "sum", "Tensor[F64, 0]", 1).word == bits(0.0));
    clear(f);
  }
}

static double cell(Slot a, Slot b, size_t i, size_t j, size_t k, size_t n) {
  double x = 0.0;
  for (size_t t = 0; t < k; ++t)
    x = scalar_op("add", x, scalar_op("mul", lane(a, i * k + t), lane(b, t * n + j)));
  return x;
}
static void product(Context *ctx, Frame *f, int mode, int left, int right, int narrow,
                    size_t m, size_t k, size_t n) {
  static double xs[40 * 40], ys[40 * 40];
  char a[64], b[64], type[64];
  for (size_t i = 0; i < m * k; ++i) xs[i] = value(mode);
  for (size_t i = 0; i < k * n; ++i) ys[i] = value(mode);
  snprintf(a, sizeof a, "Tensor[F64, %zu, %zu]", m, k);
  snprintf(b, sizeof b, "Tensor[F64, %zu, %zu]", k, n);
  snprintf(type, sizeof type, "Tensor[%s, %zu, %zu]", narrow ? "F32" : "F64", m, n);
  f->slots[0] = array(f, xs, m * k, left);
  f->slots[1] = array(f, ys, k * n, right);
  retype(&f->slots[0], a);
  retype(&f->slots[1], b);
  // SLOTS and VIEW lanes keep their array layout below the tensor shape.
  Slot out = tensor(ctx, f, "matmul", type, 2);
  for (size_t i = 0; i < m * n; ++i)
    expect(out, i, cell(f->slots[0], f->slots[1], i / n, i % n, k, n), narrow);
  release(f, &f->slots[3]);
  snprintf(type, sizeof type, "Tensor[%s, %zu, %zu]", narrow ? "F32" : "F64", k, m);
  out = tensor(ctx, f, "transpose", type, 1);
  for (size_t i = 0; i < k * m; ++i)
    expect(out, i, lane(f->slots[0], (i % m) * k + i / m), narrow);
  clear(f);
}
static void matrices(Context *ctx, Frame *f) {
  // Around the 2x4 and 4x8 register blocks, 8x8 tiles and 32 widened rows.
  static const size_t d[] = {1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33};
  for (size_t m = 1; m <= 9; ++m)
    for (size_t n = 1; n <= 17; ++n) product(ctx, f, FINITE, WIDE, WIDE, 0, m, 3, n);
  for (int mode = 0; mode < MODES; ++mode)
    for (int left = 0; left < LAYOUTS; ++left)
      for (int right = 0; right < LAYOUTS; ++right)
        for (int narrow = 0; narrow < 2; ++narrow)
          for (int i = 0; i < 24; ++i) {
            // Arguments have no evaluation order, so draw the shape first.
            size_t m = d[next() % COUNT(d)], k = d[next() % COUNT(d)], n = d[next() % COUNT(d)];
            product(ctx, f, mode, left, right, narrow, m, k, n);
          }
  // (1 + 2^-27)(1 - 2^-27) - 1 is 0 with two roundings, -2^-54 when fused.
  double xs[2 * 9], ys[2 * 9];
  for (int i = 0; i < 9; ++i) xs[2 * i] = -1.0, xs[2 * i + 1] = 1.0 + 0x1p-27;
  for (int i = 0; i < 9; ++i) ys[i] = 1.0, ys[9 + i] = 1.0 - 0x1p-27;
  f->slots[0] = array(f, xs, 18, WIDE);
  f->slots[1] = array(f, ys, 18, WIDE);
  retype(&f->slots[0], "Tensor[F64, 9, 2]");
  retype(&f->slots[1], "Tensor[F64, 2, 9]");
  Slot out = tensor(ctx, f, "matmul", "Tensor[F64, 9, 9]", 2);
  for (size_t i = 0; i < 81; ++i) expect(out, i, 0.0, 0);
  clear(f);
}

// Blocks of 256 steps, 72 rows and 1,024 columns continue the same chains.
static void large_product(Context *ctx, Frame *f, int narrow, size_t m, size_t k, size_t n) {
  double *xs = malloc((m * k + k * n) * sizeof *xs), *ys = xs + m * k;
  char a[64], b[64], type[64];
  CHECK(xs);
  for (size_t i = 0; i < m * k + k * n; ++i) xs[i] = value(FINITE);
  f->slots[0] = array(f, xs, m * k, WIDE);
  f->slots[1] = array(f, ys, k * n, WIDE);
  snprintf(a, sizeof a, "Tensor[F64, %zu, %zu]", m, k);
  snprintf(b, sizeof b, "Tensor[F64, %zu, %zu]", k, n);
  retype(&f->slots[0], a);
  retype(&f->slots[1], b);
  snprintf(type, sizeof type, "Tensor[%s, %zu, %zu]", narrow ? "F32" : "F64", m, n);
  Slot out = tensor(ctx, f, "matmul", type, 2);
  for (size_t i = 0; i < m; ++i)
    for (size_t j = 0; j < n; ++j) {
      double x = 0.0;
      for (size_t t = 0; t < k; ++t) x += xs[i * k + t] * ys[t * n + j];
      expect(out, i * n + j, x, narrow);
    }
  clear(f);
  free(xs);
}
static void large_products(Context *ctx, Frame *f) {
  for (int narrow = 0; narrow < 2; ++narrow) {
    large_product(ctx, f, narrow, 73, 257, 9);
    large_product(ctx, f, narrow, 145, 30, 17);
    large_product(ctx, f, narrow, 7, 513, 8);
    large_product(ctx, f, narrow, 5, 3, 1027);
    large_product(ctx, f, narrow, 71, 255, 7);
  }
}

// The loops of std.linalg in their written order (ADR 0473).
static void same(const double *got, const double *want, size_t n) {
  for (size_t i = 0; i < n; ++i) {
    if (bits(got[i]) != bits(want[i])) {
      fprintf(stderr, "number %zu of %zu: %a != %a\n", i, n, got[i], want[i]);
      abort();
    }
    mix((uint64_t)bits(got[i]));
  }
}
static double *numbers(size_t n, double x) {
  double *xs = malloc((n + 1) * sizeof *xs);
  CHECK(xs);
  for (size_t i = 0; i < n; ++i) xs[i] = isnan(x) ? (double)(int64_t)next() * 0x1p-60 : x;
  return xs;
}
static void written_qr(double *out, const double *a, size_t m, size_t n) {
  double *r = numbers(m * n, 0.0), *q = numbers(m * m, 0.0), *v = numbers(m, 0.0);
  memcpy(r, a, m * n * sizeof *r);
  for (size_t i = 0; i < m; ++i) q[i * m + i] = 1.0;
  for (size_t k = 0; k < n; ++k) {
    double peak = 0.0, squares = 0.0, length = 1.0;
    for (size_t i = k; i < m; ++i) if (fabs(r[i * n + k]) > peak) peak = fabs(r[i * n + k]);
    if (!(peak > 0.0)) continue;
    for (size_t i = k; i < m; ++i) {
      double x = r[i * n + k] / peak;
      squares += x * x;
    }
    double head = r[k * n + k] / peak, root = sqrt(squares);
    double lead = head >= 0.0 ? head + root : head - root;
    v[k] = 1.0;
    for (size_t i = k + 1; i < m; ++i) {
      v[i] = r[i * n + k] / peak / lead;
      length += v[i] * v[i];
    }
    double beta = 2.0 / length;
    for (size_t j = k; j < n; ++j) {
      double dot = 0.0;
      for (size_t i = k; i < m; ++i) dot += v[i] * r[i * n + j];
      for (size_t i = k; i < m; ++i) r[i * n + j] = r[i * n + j] - beta * v[i] * dot;
    }
    for (size_t i = 0; i < m; ++i) {
      double dot = 0.0;
      for (size_t j = k; j < m; ++j) dot += q[i * m + j] * v[j];
      for (size_t j = k; j < m; ++j) q[i * m + j] = q[i * m + j] - beta * dot * v[j];
    }
  }
  for (size_t i = 0; i < m; ++i) for (size_t j = 0; j < n; ++j) out[i * n + j] = q[i * m + j];
  memcpy(out + m * n, r, n * n * sizeof *r);
  free(r), free(q), free(v);
}
static void written_tridiagonal(double *out, const double *input, size_t n, int vectors) {
  double *a = numbers(n * n, 0.0), *tau = numbers(n, 0.0), *v = numbers(n, 0.0);
  double *w = numbers(n, 0.0), *d = out, *e = out + n, *q = out + 2 * n;
  memcpy(a, input, n * n * sizeof *a);
  for (size_t i = 0; i < n; ++i) e[i] = 0.0;
  for (size_t k = 0; k + 1 < n; ++k) {
    double *top = a + k * n, x0 = top[k + 1], unit = 0.0, dot = 0.0;
    d[k] = top[k];
    for (size_t j = k + 2; j < n; ++j) if (fabs(top[j]) > unit) unit = fabs(top[j]);
    if (unit == 0.0) { e[k] = x0; continue; }
    if (fabs(x0) > unit) unit = fabs(x0);
    double first = x0 / unit, sum = first * first;
    for (size_t j = k + 2; j < n; ++j) v[j] = top[j] / unit, sum += v[j] * v[j];
    double alpha = x0 >= 0.0 ? -sqrt(sum) : sqrt(sum), t = (alpha - first) / alpha;
    e[k] = alpha * unit, tau[k] = t, v[k + 1] = 1.0;
    for (size_t j = k + 2; j < n; ++j) v[j] = v[j] / (first - alpha);
    for (size_t i = k + 1; i < n; ++i) {
      double x = 0.0;
      for (size_t j = k + 1; j < n; ++j) x += a[i * n + j] * v[j];
      w[i] = t * x, dot += w[i] * v[i];
    }
    double half = 0.5 * t * dot;
    for (size_t i = k + 1; i < n; ++i) w[i] = w[i] - half * v[i];
    for (size_t i = k + 1; i < n; ++i)
      for (size_t j = k + 1; j < n; ++j) a[i * n + j] = a[i * n + j] - v[i] * w[j] - w[i] * v[j];
    if (vectors) for (size_t j = k + 1; j < n; ++j) top[j] = v[j];
  }
  d[n - 1] = a[n * n - 1];
  if (vectors) {
    for (size_t i = 0; i < n * n; ++i) q[i] = i % (n + 1) ? 0.0 : 1.0;
    for (size_t k = n > 2 ? n - 2 : 0; k-- > 0;) {
      if (tau[k] == 0.0) continue;
      for (size_t i = k + 1; i < n; ++i) {
        double x = 0.0;
        for (size_t j = k + 1; j < n; ++j) x += q[i * n + j] * a[k * n + j];
        x = tau[k] * x;
        for (size_t j = k + 1; j < n; ++j) q[i * n + j] = q[i * n + j] - x * a[k * n + j];
      }
    }
  }
  free(a), free(tau), free(v), free(w);
}
static int written_lu(double *a, size_t n, const double *scales) {
  double *pivots = a + n * n, sign = 1.0;
  for (size_t i = 0; i < n; ++i) pivots[i] = (double)i;
  for (size_t k = 0; k < n; ++k) {
    size_t at = k;
    for (size_t i = k + 1; i < n; ++i) if (fabs(a[i * n + k]) > fabs(a[at * n + k])) at = i;
    double limit = fmax(scales[(size_t)pivots[at]] * scales[n + k], 0x1p-1022) * ((double)n * 1e-15);
    if (fabs(a[at * n + k]) <= limit) return 0;
    if (at != k) {
      double x = pivots[k];
      sign = -sign, pivots[k] = pivots[at], pivots[at] = x;
      for (size_t j = 0; j < n; ++j) x = a[k * n + j], a[k * n + j] = a[at * n + j], a[at * n + j] = x;
    }
    for (size_t i = k + 1; i < n; ++i) {
      double factor = a[i * n + k] = a[i * n + k] / a[k * n + k];
      for (size_t j = k + 1; j < n; ++j) a[i * n + j] = a[i * n + j] - factor * a[k * n + j];
    }
  }
  pivots[n] = sign;
  return 1;
}
// `row_scales` and `column_scales` of std.linalg (ADR 0471).
static void written_scales(double *scales, const double *a, size_t n) {
  for (size_t i = 0; i < 2 * n; ++i) scales[i] = 0.0;
  for (size_t i = 0; i < n; ++i)
    for (size_t j = 0; j < n; ++j) scales[i] = fmax(scales[i], fabs(a[i * n + j]));
  for (size_t i = 0; i < n; ++i)
    for (size_t j = 0; scales[i] > 0.0 && j < n; ++j)
      scales[n + j] = fmax(scales[n + j], fabs(a[i * n + j]) / scales[i]);
}
static void written_substitute(double *x, const double *lu, size_t n) {
  for (size_t c = 0; c < n; ++c) {
    for (size_t i = 0; i < n; ++i)
      for (size_t j = 0; j < i; ++j) x[i * n + c] -= lu[i * n + j] * x[j * n + c];
    for (size_t i = n; i-- > 0;) {
      for (size_t j = i + 1; j < n; ++j) x[i * n + c] -= lu[i * n + j] * x[j * n + c];
      x[i * n + c] = x[i * n + c] / lu[i * n + i];
    }
  }
}
static void factorizations(Context *ctx, Frame *f) {
  static const size_t sizes[] = {1, 2, 3, 4, 5, 15, 16, 17, 32, 33, 50};
  (void)ctx, (void)f;
  for (size_t s = 0; s < COUNT(sizes); ++s) {
    size_t n = sizes[s], cells = 3 * n * n + 4 * n + 1;
    double *a = numbers(n * n, NAN), *got = numbers(cells, 0.0), *want = numbers(cells, 0.0);
    double *work = numbers(cells, 0.0), *r = numbers(4 * n * n, 0.0), *scales = numbers(2 * n, 0.0);
    for (size_t m = n; m <= 2 * n; m += n ? (n + 1) / 2 : 1) {
      double *b = numbers(m * n, NAN), *room = numbers(m * m + 2 * m, 0.0);
      if (n > 3) for (size_t i = 0; i < m; ++i) b[i * n + 2] = 0.0;  // no reflection
      written_qr(want, b, m, n);
      dense_qr(got, b, room, m, n);
      same(got, want, m * n + n * n);
      free(b), free(room);
    }
    for (int tied = 0; tied < 2; ++tied) {
      memcpy(got, a, n * n * sizeof *a), memcpy(want, a, n * n * sizeof *a);
      // Equal candidates keep the first pivot.
      for (size_t i = 0; tied && i < n; ++i) got[i * n] = want[i * n] = i % 2 ? -2.0 : 2.0;
      written_scales(scales, got, n);
      CHECK(dense_lu(got, work, n, scales) && written_lu(want, n, scales));
      same(got, want, n * n + n + 1);
      memcpy(r, a, n * n * sizeof *a), memcpy(work, a, n * n * sizeof *a);
      double *minus = numbers(n, 0.0);
      dense_substitute(r, got, minus, n);
      written_substitute(work, got, n);
      same(r, work, n * n);
      free(minus);
    }
    memcpy(got, a, n * n * sizeof *a);
    for (size_t i = 0; i < n; ++i) got[i * n + n - 1] = 0.0;
    written_scales(scales, got, n);
    CHECK(!dense_lu(got, work, n, scales));
    // The units of the rows and columns decide the pivots, but not whether
    // there is one. Row n - 1 becomes a multiple of row 0 in the last round.
    for (int singular = 0; singular < (n > 1 ? 2 : 1); ++singular) {
      for (size_t i = 0; i < n; ++i)
        for (size_t j = 0; j < n; ++j)
          got[i * n + j] = ldexp(a[(singular && i == n - 1 ? 0 : i) * n + j],
                                 (int)(i * 37 % 121) - 60 + (int)(j * 53 % 121) - 60);
      memcpy(want, got, n * n * sizeof *a);
      written_scales(scales, got, n);
      int found = dense_lu(got, work, n, scales);
      CHECK(found == !singular && found == written_lu(want, n, scales));
      if (found) same(got, want, n * n + n + 1);
    }
    for (size_t i = 0; i < n; ++i)
      for (size_t j = 0; j < i; ++j) a[i * n + j] = a[j * n + i];
    if (n > 4) for (size_t j = 0; j < n; ++j) if (j != 3) a[3 * n + j] = a[j * n + 3] = 0.0;
    for (int vectors = 0; vectors < 2; ++vectors) {
      written_tridiagonal(want, a, n, vectors);
      memcpy(r, a, n * n * sizeof *a);
      dense_tridiagonal(got, r, work, n, vectors);
      same(got, want, 2 * n + (vectors ? n * n : 0));
    }
    free(a), free(got), free(want), free(work), free(r), free(scales);
  }
}

// The pivot limit neither overflows nor vanishes at the ends of F64.
static void extreme_pivots(Context *ctx, Frame *f) {
  (void)ctx, (void)f;
  static const struct { double a[4]; int found; } cases[] = {
    {{1e308, 0.0, 0.0, 1e-308}, 1},
    {{0.0, 1e-308, 1e308, 0.0}, 1},
    {{1e-310, 3e-310, 1e-310 / 3.0, 1e-310}, 0},
    {{1e-310, 3e-310, -1e-310, 3e-310}, 1},
    {{1.0, 1e-310, 1.0 / 3.0, 1e-310 / 3.0}, 0},
    {{1e308, 1.5e308, 5e307, 7.5e307}, 0},
    {{0.0, 0.0, 0.0, 0.0}, 0},
  };
  for (size_t c = 0; c < COUNT(cases); ++c) {
    double got[7], want[7], scales[4], work[2];
    memcpy(got, cases[c].a, sizeof cases[c].a), memcpy(want, got, sizeof cases[c].a);
    written_scales(scales, got, 2);
    CHECK(dense_lu(got, work, 2, scales) == cases[c].found);
    CHECK(written_lu(want, 2, scales) == cases[c].found);
    if (cases[c].found) same(got, want, 7);
  }
  enum { N = 200 };
  double *a = numbers(N * N + N + 1, 0.0), *scales = numbers(2 * N, 0.0), *work = numbers(N, 0.0);
  for (size_t i = 0; i < N * N; ++i) a[i] = i % (N + 1) ? 0.0 : 1e306;
  written_scales(scales, a, N);
  CHECK(dense_lu(a, work, N, scales));
  for (size_t i = 0; i < N; ++i) CHECK(a[i * (N + 1)] == 1e306 && a[N * N + i] == (double)i);
  free(a), free(scales), free(work);
}

// Both forms of each loop, whichever the machine would choose.
static void clones(Context *ctx, Frame *f) {
  enum { ROWS = 9, WIDTH = 37 };
  (void)ctx, (void)f;
  for (size_t rows = 0; rows <= ROWS; ++rows)
    for (size_t n = 0; n <= WIDTH; ++n) {
      double *a = numbers(ROWS * WIDTH, NAN), *s = numbers(ROWS, NAN), *w = numbers(WIDTH, NAN);
      double *x = numbers(ROWS * WIDTH, 0.0), *y = numbers(WIDTH, 0.0);
      memcpy(x, a, ROWS * WIDTH * sizeof *a), memcpy(y, w, WIDTH * sizeof *w);
      dense_gather(w, a, WIDTH, s, rows, n), dense_gather_loops(y, a, WIDTH, s, rows, n);
      same(w, y, WIDTH);
      dense_reflect(a, WIDTH, s, w, rows, n), dense_reflect_loops(x, WIDTH, s, w, rows, n);
      same(a, x, ROWS * WIDTH);
      if (n <= ROWS) {
        dense_reflect_both(a, WIDTH, s, w, n), dense_reflect_both_loops(x, WIDTH, s, w, n);
        same(a, x, ROWS * WIDTH);
      }
      dense_rotate(a, a + WIDTH, 0.6, 0.8, n), dense_rotate_loops(x, x + WIDTH, 0.6, 0.8, n);
      same(a, x, ROWS * WIDTH);
      free(a), free(s), free(w), free(x), free(y);
    }
#ifdef DENSE_WIDE
  for (size_t k = 0; dense_avx2() && k <= 20; ++k) {
    double *a = numbers(DENSE_MR * 20, NAN), *b = numbers(DENSE_NR * 20, NAN);
    double *x = numbers(DENSE_MR * 11, NAN), *y = numbers(DENSE_MR * 11, 0.0);
    memcpy(y, x, DENSE_MR * 11 * sizeof *x);
    dense_block(x, 11, a, b, k), dense_block_avx2(y, 11, a, b, k);
    // Not mixed into the digest, which every build shares.
    CHECK(!memcmp(x, y, DENSE_MR * 11 * sizeof *x));
    free(a), free(b), free(x), free(y);
  }
#endif
}

// Storage rounding by a cast equals the arithmetic definition of F32 rounding.
static void rounding(void) {
  for (uint64_t e = 0; e < 2048; ++e)
    for (int i = 0; i < 64; ++i) {
      uint64_t half = UINT64_C(1) << 28, low = i & 3;
      uint64_t w = e << 52 | (next() >> 41) << 29 | (low == 0 ? half : low == 1 ? half - 1 : low == 2 ? half + 1 : next() >> 35);
      if (i & 4) w |= UINT64_C(1) << 63;
      double x = number(w);
      double want = number((uint64_t)rt_number(NULL, 62, bits(x), 0, 0, NULL, 0));
      float a = dense_single(x), b = (float)want;
      if (isnan(x)) {
        uint32_t nan;
        memcpy(&nan, &a, sizeof nan);
        CHECK(nan == UINT32_C(0x7fc00000));
      } else {
        CHECK(!memcmp(&a, &b, sizeof a));
      }
    }
}

static Slot integers(Frame *f, const int64_t *xs, size_t n, U kind, int slots) {
  Header *h = allocate(f, n, slots ? sizeof(Slot) : integer_width(kind));
  CHECK(h);
  h->depth = 1;
  if (slots) h->len = n;
  else h->desc->storage = integer_lanes(kind);
  for (size_t i = 0; i < n; ++i) {
    if (slots) h->fields[i] = (Slot){.kind = kind, .word = xs[i]};
    else write_integer(h, i, xs[i]);
  }
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}
static U simd(Context *ctx, Frame *f, U code, U n) {
  union { Site s; char bytes[sizeof(Site) + 3 * sizeof(U)]; } u = {0};
  u.s.dst = 3;
  u.s.n = n;
  for (U i = 0; i < n; ++i) u.s.ids[i] = i;
  return shiki_rt_simd(ctx, f, &u.s, code);
}

// The kernel of a tall QR holds m x m numbers, so it declines more than 1,024
// rows before it allocates. `std.linalg.qr` returns an Err for them.
static void tall_qr(Context *ctx, Frame *f) {
  static const size_t rows[] = {1, 1023, 1024, 1025, 4097, 65536};
  enum { QR = 0x111d };
  for (size_t i = 0; i < COUNT(rows); ++i) {
    size_t m = rows[i];
    double *a = numbers(m, NAN);
    f->slots[0] = array(f, a, m, WIDE);
    f->slots[1] = (Slot){.kind = INTEGER, .word = (int64_t)m};
    f->slots[2] = (Slot){.kind = INTEGER, .word = 1};
    size_t held = f->counts->alloc_count;
    if (m > 1024) {
      CHECK(simd(ctx, f, QR, 3) == SIMD_FALLBACK && f->counts->alloc_count == held);
    } else {
      double *want = numbers(m + 1, 0.0);
      CHECK(simd(ctx, f, QR, 3) != SIMD_FALLBACK && f->slots[3].u.len == m + 1);
      written_qr(want, a, m, 1);
      for (size_t j = 0; j <= m; ++j) expect(f->slots[3], j, want[j], 0);
      free(want);
    }
    clear(f);
    free(a);
  }
}

// Every lane position of a checked operation. An overflow publishes nothing,
// frees the partial result and leaves the operands to the Core body, which
// reports the first failing lane.
static void checked_integers(Context *ctx, Frame *f) {
  static const size_t sizes[] = {1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 63, 64, 65, 129};
  int64_t xs[129], ys[129];
  static const struct { U op; int64_t x, y; } bad[] = {
      {SIMD_ADD, INT64_MAX, 1}, {SIMD_ADD, INT64_MIN, -1}, {SIMD_SUB, INT64_MIN, 1},
      {SIMD_SUB, 0, INT64_MIN}, {SIMD_MUL, INT64_MAX, 2}, {SIMD_MUL, INT64_MIN, -1},
      {SIMD_DIV, 1, 0}, {SIMD_DIV, INT64_MIN, -1}};
  static const struct { U op; int64_t x, y, z; } edge[] = {
      {SIMD_ADD, INT64_MAX, 0, INT64_MAX}, {SIMD_ADD, INT64_MAX, INT64_MIN, -1},
      {SIMD_ADD, INT64_MIN, 0, INT64_MIN}, {SIMD_SUB, INT64_MIN, 0, INT64_MIN},
      {SIMD_SUB, -1, INT64_MIN, INT64_MAX}, {SIMD_SUB, INT64_MAX, INT64_MAX, 0},
      {SIMD_MUL, INT64_MIN, 1, INT64_MIN}, {SIMD_DIV, -7, 2, -3}};
  for (size_t z = 0; z < COUNT(sizes); ++z)
    for (int slots = 0; slots < 2; ++slots) {
      size_t n = sizes[z];
      for (size_t c = 0; c < COUNT(edge); ++c) {
        for (size_t i = 0; i < n; ++i) xs[i] = edge[c].x, ys[i] = edge[c].y;
        f->slots[0] = integers(f, xs, n, INTEGER, slots);
        f->slots[1] = integers(f, ys, n, INTEGER, 0);
        CHECK(!simd(ctx, f, edge[c].op * 4 + SIMD_INT, 2));
        for (size_t i = 0; i < n; ++i)
          CHECK(logical_field(f->slots[3], i).kind == INTEGER &&
                logical_field(f->slots[3], i).word == edge[c].z);
        clear(f);
      }
      for (size_t c = 0; c < COUNT(bad); ++c)
        for (size_t at = 0; at < n; ++at) {
          for (size_t i = 0; i < n; ++i) xs[i] = (int64_t)i, ys[i] = 1;
          xs[at] = bad[c].x, ys[at] = bad[c].y;
          f->slots[0] = integers(f, xs, n, INTEGER, slots);
          f->slots[1] = integers(f, ys, n, INTEGER, 0);
          size_t live = f->counts->alloc_count - f->counts->free_count;
          CHECK(simd(ctx, f, bad[c].op * 4 + SIMD_INT, 2) == SIMD_FALLBACK);
          CHECK(live == f->counts->alloc_count - f->counts->free_count);
          CHECK(!f->slots[3].owner && !f->slots[3].kind);
          for (size_t i = 0; i < n; ++i)
            CHECK(logical_field(f->slots[0], i).word == xs[i] &&
                  logical_field(f->slots[1], i).word == ys[i]);
          clear(f);
        }
      // A prefix overflow must fail even if the final sum fits.
      if (n < 3) continue;
      for (size_t i = 0; i < n; ++i) xs[i] = 0;
      xs[0] = INT64_MAX, xs[1] = 1, xs[n - 1] = -1;
      f->slots[0] = integers(f, xs, n, INTEGER, slots);
      CHECK(simd(ctx, f, SIMD_RADD * 4 + SIMD_INT, 1) == SIMD_FALLBACK);
      clear(f);
      xs[1] = -1, xs[n - 1] = 1;
      f->slots[0] = integers(f, xs, n, INTEGER, slots);
      CHECK(!simd(ctx, f, SIMD_RADD * 4 + SIMD_INT, 1) && f->slots[3].word == INT64_MAX);
      clear(f);
    }
}

static double canonical(double x) { return isnan(x) ? number(UINT64_C(0x7ff8000000000000)) : x; }
static void vectors(Context *ctx, Frame *f) {
  static const size_t sizes[] = {1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 63, 64, 65};
  double xs[65], ys[65], zs[65];
  for (int mode = 0; mode < MODES; ++mode)
    for (int left = 0; left < LAYOUTS; ++left)
      for (int right = 0; right < LAYOUTS; ++right)
        for (size_t z = 0; z < COUNT(sizes); ++z)
          for (U op = SIMD_ADD; op <= SIMD_RMAX; ++op) {
            size_t n = sizes[z];
            for (size_t i = 0; i < n; ++i) xs[i] = value(mode), ys[i] = value(mode), zs[i] = value(mode);
            if (mode == SPECIAL && op == SIMD_SQRT) xs[0] = number(UINT64_C(0xfff8000000000000));
            U arity = op == SIMD_FMA ? 3 : (op >= SIMD_NEG && op <= SIMD_SQRT) || op >= SIMD_RADD ? 1 : 2;
            f->slots[0] = array(f, xs, n, left);
            f->slots[1] = array(f, ys, n, right);
            f->slots[2] = array(f, zs, n, left);
            CHECK(!simd(ctx, f, op * 4 + SIMD_F64, arity));
            Slot out = f->slots[3];
            double acc = lane(f->slots[0], 0);
            for (size_t i = 0; i < n; ++i) {
              double x = lane(f->slots[0], i), y = lane(f->slots[1], i), w = lane(f->slots[2], i);
              if (op >= SIMD_RADD) {
                if (!i) continue;
                acc = op == SIMD_RADD ? canonical(acc + x) : op == SIMD_RMUL ? canonical(acc * x)
                    : op == SIMD_RMIN ? (isnan(acc) || x < acc ? x : acc)
                    : (isnan(acc) || x > acc ? x : acc);
                continue;
              }
              if (op >= SIMD_EQ) {
                int want = op == SIMD_EQ ? x == y : op == SIMD_NE ? x != y : op == SIMD_LT ? x < y
                         : op == SIMD_LE ? x <= y : op == SIMD_GT ? x > y : x >= y;
                Slot got = logical_field(out, i);
                CHECK(got.kind == BOOLEAN && got.word == want);
                continue;
              }
              volatile double t = x * y;  // Two roundings, whatever the flags.
              double want = op == SIMD_ADD ? canonical(x + y) : op == SIMD_SUB ? canonical(x - y)
                  : op == SIMD_MUL ? canonical(x * y) : op == SIMD_DIV ? canonical(x / y)
                  : op == SIMD_FMA ? canonical(t + w)
                  : op == SIMD_MIN ? (isnan(x) || y < x ? y : x)
                  : op == SIMD_MAX ? (isnan(x) || y > x ? y : x)
                  : op == SIMD_NEG ? -x : op == SIMD_ABS ? fabs(x) : canonical(sqrt(x));
              expect(out, i, want, 0);
            }
            if (op >= SIMD_RADD) {
              CHECK(out.kind == FLOAT64 && out.word == bits(acc));
              mix((uint64_t)out.word);
            }
            clear(f);
          }
}

// copy_bytes has every lane written from an array. cow_bytes is the part kept
// from a destination that is still shared, as for Array updates (ADR 0333).
static void store_counts(Context *ctx, Frame *f) {
  enum { N = 9, AT = 3 };
  static const struct {
    int dst, src, shared;
    size_t n;         // Lanes stored.
    size_t width;     // Bytes per lane of the result.
    int copied, cow;  // Destination lanes kept by copying, and by copy on write.
    int in_place;
  } cases[] = {
      {WIDE, WIDE, 1, 4, 8, 5, 5, 0},      // Shared.
      {NARROW, NARROW, 1, 4, 4, 5, 5, 0},
      {SLOTS, SLOTS, 1, 4, sizeof(Slot), 5, 5, 0},
      {WIDE, NARROW, 1, 4, 8, 5, 5, 0},
      {WIDE, WIDE, 0, 4, 8, 0, 0, 1},      // Unique, in place.
      {NARROW, NARROW, 0, 4, 4, 0, 0, 1},
      {WIDE, NARROW, 0, 4, 8, 0, 0, 1},
      {NARROW, WIDE, 0, 4, 8, 5, 0, 0},    // Unique, widened.
      {NARROW, WIDE, 1, 4, 8, 5, 5, 0},    // Shared and widened.
      {VIEW, WIDE, 0, 4, 8, 5, 0, 0},      // A unique view is copied, not shared.
      {WIDE, WIDE, 1, 6, 8, 3, 3, 0},      // Only a prefix is kept.
  };
  double xs[N], ys[N];
  for (int i = 0; i < N; ++i) xs[i] = i * 0.5, ys[i] = -i;  // Exact as F32.
  for (size_t c = 0; c < COUNT(cases); ++c) {
    f->slots[0] = array(f, ys, cases[c].n, cases[c].src);
    f->slots[1] = array(f, xs, N, cases[c].dst);
    f->slots[2] = (Slot){.kind = INTEGER, .word = AT};
    Slot pin = cases[c].shared ? retain(f, f->slots[1]) : (Slot){0};
    Header *owner = f->slots[1].owner;
    Counts before = *f->counts;
    CHECK(!simd(ctx, f, SIMD_STORE * 4, 3));
    Counts *after = f->counts;
    size_t kept = (size_t)cases[c].cow * cases[c].width;
    CHECK((f->slots[3].owner == owner) == cases[c].in_place);
    CHECK(lane_width(f->slots[3]) == cases[c].width);
    CHECK(after->cow_count - before.cow_count == (kept != 0));
    CHECK(after->cow_bytes - before.cow_bytes == kept);
    // Stored lanes are a buffer copy, but plain assignments between Slots.
    size_t stored = cases[c].dst == SLOTS ? 0 : cases[c].n;
    CHECK(after->copy_bytes - before.copy_bytes ==
          ((size_t)cases[c].copied + stored) * cases[c].width);
    if (cases[c].shared) release(f, &pin);
    clear(f);
  }
  // A replaced scalar is no copy. A store over every lane keeps none.
  for (int shared = 0; shared < 2; ++shared) {
    f->slots[0] = array(f, xs, N, WIDE);
    f->slots[1] = (Slot){.kind = INTEGER, .word = AT};
    f->slots[2] = (Slot){.kind = FLOAT64, .word = bits(7.0)};
    Slot pin = shared ? retain(f, f->slots[0]) : (Slot){0};
    Counts before = *f->counts;
    CHECK(!simd(ctx, f, SIMD_REPLACE * 4, 3));
    size_t kept = shared ? (N - 1) * 8 : 0;
    CHECK(f->counts->cow_count - before.cow_count == (size_t)shared);
    CHECK(f->counts->cow_bytes - before.cow_bytes == kept);
    CHECK(f->counts->copy_bytes - before.copy_bytes == kept);
    if (shared) release(f, &pin);
    clear(f);
  }
  f->slots[0] = array(f, ys, N, WIDE);
  f->slots[1] = array(f, xs, N, WIDE);
  f->slots[2] = (Slot){.kind = INTEGER, .word = 0};
  Slot pin = retain(f, f->slots[1]);
  Counts before = *f->counts;
  CHECK(!simd(ctx, f, SIMD_STORE * 4, 3));
  CHECK(f->counts->cow_count == before.cow_count);
  CHECK(f->counts->copy_bytes - before.copy_bytes == N * 8);
  release(f, &pin);
  clear(f);
}

// Lane moves keep the packed layout, never alias a shared array, and update a
// unique one in place.
static void moves(Context *ctx, Frame *f) {
  double xs[17], ys[17];
  for (int layout = 0; layout < LAYOUTS; ++layout)
    for (int source = 0; source < LAYOUTS; ++source)
      for (int64_t at = 0; at <= 5; ++at)
        for (int shared = 0; shared < 2; ++shared) {
          for (int i = 0; i < 17; ++i) xs[i] = value(MIXED), ys[i] = value(MIXED);
          size_t n = 9, count = 4;
          Slot dst = array(f, xs, n, layout), src = array(f, ys, count, source);
          double before[9], lanes[4];
          for (size_t i = 0; i < n; ++i) before[i] = lane(dst, i);
          for (size_t i = 0; i < count; ++i) lanes[i] = lane(src, i);
          f->slots[0] = src;
          f->slots[1] = dst;
          f->slots[2] = (Slot){.kind = INTEGER, .word = at};
          Slot pin = shared ? retain(f, dst) : (Slot){0};
          CHECK(!simd(ctx, f, SIMD_STORE * 4, 3));
          Slot out = f->slots[3];
          CHECK(out.u.len == n && (!shared || out.owner != dst.owner));
          if (!shared && layout == WIDE) CHECK(out.owner == dst.owner && storage(out.owner) == wide_lanes);
          for (size_t i = 0; i < n; ++i) {
            int in = i >= (size_t)at && i < (size_t)at + count;
            CHECK(logical_field(out, i).word == bits(in ? lanes[i - (size_t)at] : before[i]));
            if (shared) CHECK(logical_field(pin, i).word == bits(before[i]));
          }
          if (shared) release(f, &pin);
          release(f, &f->slots[0]);
          if (f->slots[1].owner) release(f, &f->slots[1]);
          f->slots[0] = take(&f->slots[3]);
          f->slots[1] = (Slot){.kind = INTEGER, .word = at};
          f->slots[2] = (Slot){.kind = INTEGER, .word = (int64_t)count};
          Slot moved = f->slots[0];
          CHECK(!simd(ctx, f, SIMD_LOAD * 4, 3));
          for (size_t i = 0; i < count; ++i)
            CHECK(logical_field(f->slots[3], i).word == bits(lane(moved, (size_t)at + i)));
          CHECK(f->slots[3].owner != moved.owner);
          // Out of bounds leaves both operands to the Core body.
          release(f, &f->slots[3]);
          f->slots[1].word = 6;
          CHECK(simd(ctx, f, SIMD_LOAD * 4, 3) == SIMD_FALLBACK && !f->slots[3].owner);
          clear(f);
        }
  int64_t is[9] = {1, -2, 3, INT64_MIN, 5, INT64_MAX, 7, 8, 9}, bs[9] = {1, 0, 0, 1, 1, 0, 1, 0, 1};
  for (int slots = 0; slots < 2; ++slots) {
    f->slots[0] = integers(f, bs, 9, BOOLEAN, slots);
    f->slots[1] = integers(f, is, 9, INTEGER, slots);
    f->slots[2] = integers(f, bs, 9, INTEGER, 0);
    CHECK(!simd(ctx, f, SIMD_SELECT * 4, 3));
    for (size_t i = 0; i < 9; ++i) {
      Slot got = logical_field(f->slots[3], i);
      CHECK(got.kind == INTEGER && got.word == (bs[i] ? is[i] : bs[i]));
    }
    clear(f);
    // One replaced lane of a shared, then of a unique packed array.
    f->slots[0] = integers(f, is, 9, INTEGER, slots);
    f->slots[1] = (Slot){.kind = INTEGER, .word = 8};
    f->slots[2] = (Slot){.kind = INTEGER, .word = -1};
    Slot pin = retain(f, f->slots[0]);
    CHECK(!simd(ctx, f, SIMD_REPLACE * 4, 3) && f->slots[3].owner != pin.owner);
    CHECK(logical_field(f->slots[3], 8).word == -1 && logical_field(pin, 8).word == 9);
    release(f, &pin);
    release(f, &f->slots[3]);
    Header *owner = f->slots[0].owner;
    CHECK(!simd(ctx, f, SIMD_REPLACE * 4, 3) && f->slots[3].owner == owner && !f->slots[0].owner);
    CHECK(logical_field(f->slots[3], 8).word == -1 && logical_field(f->slots[3], 7).word == 8);
    clear(f);
  }
  store_counts(ctx, f);
  // An F64 with a tape index is not a plain lane.
  f->slots[0] = (Slot){.kind = FLOAT64, .word = bits(1.5), .inner = 7};
  f->slots[1] = (Slot){.kind = INTEGER, .word = 3};
  CHECK(!simd(ctx, f, SIMD_SPLAT * 4, 2));
  for (size_t i = 0; i < 3; ++i) CHECK(logical_field(f->slots[3], i).inner == 7);
  clear(f);
}

int main(void) {
  for (size_t i = 0; i < COUNT(specials); ++i) {
    double x = number(specials[i]);
    uint64_t expected = isnan(x) ? UINT64_C(0x7ff8000000000000) : specials[i];
    CHECK(fmBits(canonical_nan(x)) == expected);
    if (isnan(x) || x < 0)
      CHECK(fmBits(canonical_nan(sqrt(x))) == UINT64_C(0x7ff8000000000000));
  }
  Context ctx = {0};
  Counts counts = {0};
  Site params = {.imm = 4};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &counts, &params);
  CHECK(f);
  rounding();
  static void (*const sections[])(Context *, Frame *) = {
      elementwise, maxima, nan_sums, reductions, matrices, checked_integers, vectors, moves,
      large_products, factorizations, extreme_pivots, tall_qr, clones};
  for (size_t i = 0; i < COUNT(sections); ++i) {
    sections[i](&ctx, f);
    CHECK(counts.alloc_count == counts.free_count);  // Nothing outlives a section.
  }
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  CHECK(counts.alloc_count == counts.free_count);
  printf("%016" PRIx64 "\n", digest);
  return 0;
}
