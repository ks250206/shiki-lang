// Phase 13.1a (#605): tensor kernels dispatch once per call and preserve
// rounding, signed zero, NaN, shape order and diagnostic spans.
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
// Generated programs build the runtime with NDEBUG. The checks below stay on.
#undef NDEBUG
#include <assert.h>

static Trap last_trap;
static char trap_message[256];
static int traps;

U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  last_trap = *t;
  size_t n = t->len < sizeof trap_message - 1 ? t->len : sizeof trap_message - 1;
  memcpy(trap_message, t->message, n);
  trap_message[n] = 0;
  traps++;
  return 1;
}

static int64_t bits(double x) {
  int64_t b;
  memcpy(&b, &x, sizeof b);
  return b;
}
static double from_bits(int64_t b) {
  double x;
  memcpy(&x, &b, sizeof x);
  return x;
}
static int64_t rounded_bits(double x, int narrow) {
  int64_t b = bits(x);
  return narrow ? rt_number(NULL, 62, b, 0, 0, NULL, 0) : b;
}
static int is_narrow(const char *desc) { return desc[8] == '3'; }

static Slot make_tensor(Frame *f, const char *desc, const double *xs, size_t n) {
  int narrow = is_narrow(desc);
  Header *h = allocate(f, n, narrow ? sizeof(float) : sizeof(double));
  assert(h);
  h->depth = 1;
  h->desc->storage = narrow ? narrow_lanes : wide_lanes;
  for (size_t i = 0; i < n; ++i)
    write_real(h, i, rounded_bits(xs[i], narrow));
  return (Slot){.kind = TENSOR, .word = (intptr_t)desc, .owner = h,
                .ptr = h->fields, .u.len = n};
}

static Slot make_array(Frame *f, const double *xs, size_t n) {
  Header *h = allocate(f, n, sizeof(double));
  assert(h);
  h->depth = 1;
  h->desc->storage = wide_lanes;
  for (size_t i = 0; i < n; ++i) put_wide_word(h->fields, i, bits(xs[i]));
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}

static U call_site(Context *ctx, Frame *f, const char *op, const char *type,
                   U n, Span span) {
  size_t op_len = strlen(op) + 1, type_len = strlen(type) + 1;
  Site *s = calloc(1, sizeof(Site) + n * sizeof(U) + op_len + type_len);
  assert(s);
  s->dst = 2;
  s->n = n;
  s->span = span;
  for (U i = 0; i < n; ++i) s->ids[i] = i;
  char *data = (char *)(s->ids + n);
  memcpy(data, op, op_len);
  memcpy(data + op_len, type, type_len);
  U status = shiki_rt_value(ctx, f, s, TENSOR);
  if (!status && f->slots[2].kind == TENSOR)
    f->slots[2].word = (intptr_t)type;
  free(s);
  return status;
}
static U tense(Context *ctx, Frame *f, const char *op, const char *type, U n) {
  return call_site(ctx, f, op, type, n, (Span){0});
}
static Slot take_result(Frame *f) { return take(&f->slots[2]); }

static void expect_values(Slot t, const double *xs, size_t n, int narrow) {
  assert(t.kind == TENSOR || t.kind == ARRAY);
  assert(t.u.len == n);
  assert(storage(t.owner) == (narrow ? narrow_lanes : wide_lanes));
  assert(description(t.owner)->stride == (narrow ? sizeof(float) : sizeof(double)));
  for (size_t i = 0; i < n; ++i) {
    int64_t want = rounded_bits(xs[i], narrow);
    assert(logical_field(t, i).word == want);
    if (narrow) {
      float got_float = ((const float *)t.ptr)[i];
      uint32_t got, expected;
      memcpy(&got, &got_float, sizeof got);
      float f = (float)from_bits(want);
      memcpy(&expected, &f, sizeof expected);
      assert(got == expected);
      if (isnan(xs[i])) assert(got == UINT32_C(0x7fc00000));
    }
  }
}

static void expect_scalar(Slot s, double x) {
  assert(s.kind == FLOAT64);
  assert(s.word == bits(x));
}

static void clear_slots(Frame *f) {
  for (U i = 0; i < f->n; ++i)
    if (f->slots[i].owner) release(f, &f->slots[i]);
}

static Frame *frame(Context *ctx, Counts *counts) {
  Site params = {.imm = 4};
  Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &params);
  assert(f);
  return f;
}

static void operations(Context *ctx, Counts *counts) {
  Frame *f = frame(ctx, counts);
  const double a_vals[6] = {1.0, -2.0, -0.0, 0.0, 3.4028234663852886e38,
                            1.0000000002328306};
  const double b_vals[6] = {0.5, 4.0, 0.0, -0.0, 2.0, 1.0};
  int64_t expected[6];
  f->slots[0] = make_tensor(f, "Tensor[F64, 2, 3]", a_vals, 6);
  f->slots[1] = make_tensor(f, "Tensor[F64, 2, 3]", b_vals, 6);

  const char *binary[] = {"add", "sub", "mul", "div"};
  for (int k = 0; k < 4; ++k) {
    for (size_t i = 0; i < 6; ++i) {
      // Volatile: a folded -0.0 / 0.0 has another NaN sign than the hardware.
      volatile double x = a_vals[i], y = b_vals[i];
      double r = k == 0 ? x + y : k == 1 ? x - y : k == 2 ? x * y : x / y;
      expected[i] = bits(r);
    }
    assert(!tense(ctx, f, binary[k], "Tensor[F64, 2, 3]", 2));
    Slot out = take_result(f);
    for (size_t i = 0; i < 6; ++i)
      assert(logical_field(out, i).word == expected[i]);
    release(f, &out);
  }

  // Scalar right-hand broadcast for add/sub/mul/div.
  release(f, &f->slots[1]);
  f->slots[1] = (Slot){.kind = FLOAT64, .word = bits(2.0)};
  const char *scalar_ops[] = {"add", "sub", "mul", "div"};
  for (int k = 0; k < 4; ++k) {
    for (size_t i = 0; i < 6; ++i) {
      double x = a_vals[i];
      double r = k == 0 ? x + 2.0 : k == 1 ? x - 2.0 : k == 2 ? x * 2.0 : x / 2.0;
      expected[i] = bits(r);
    }
    assert(!tense(ctx, f, scalar_ops[k], "Tensor[F64, 2, 3]", 2));
    Slot out = take_result(f);
    for (size_t i = 0; i < 6; ++i)
      assert(logical_field(out, i).word == expected[i]);
    release(f, &out);
  }

  // Unary operations including signed zeros, infinities and NaN.
  const double unary[6] = {-1.5, -0.0, 0.0, 4.0, INFINITY, NAN};
  release(f, &f->slots[0]);
  f->slots[0] = make_tensor(f, "Tensor[F64, 2, 3]", unary, 6);
  assert(!tense(ctx, f, "neg", "Tensor[F64, 2, 3]", 1));
  Slot neg = take_result(f);
  const double neg_expected[6] = {1.5, 0.0, -0.0, -4.0, -INFINITY, NAN};
  for (size_t i = 0; i < 6; ++i) {
    if (i == 5) assert(isnan(from_bits(logical_field(neg, i).word)));
    else assert(logical_field(neg, i).word == bits(neg_expected[i]));
  }
  release(f, &neg);

  assert(!tense(ctx, f, "relu", "Tensor[F64, 2, 3]", 1));
  Slot relu = take_result(f);
  const double relu_expected[6] = {0.0, 0.0, 0.0, 4.0, INFINITY, NAN};
  for (size_t i = 0; i < 6; ++i) {
    if (i == 5) assert(isnan(from_bits(logical_field(relu, i).word)));
    else assert(logical_field(relu, i).word == bits(relu_expected[i]));
  }
  release(f, &relu);

  assert(!tense(ctx, f, "sqrt", "Tensor[F64, 2, 3]", 1));
  Slot sq = take_result(f);
  assert(isnan(from_bits(logical_field(sq, 0).word)));
  assert(logical_field(sq, 1).word == bits(-0.0));
  assert(logical_field(sq, 2).word == bits(0.0));
  assert(logical_field(sq, 3).word == bits(2.0));
  assert(logical_field(sq, 4).word == bits(INFINITY));
  assert(isnan(from_bits(logical_field(sq, 5).word)));
  release(f, &sq);

  // NaN stays a NaN through relu and arithmetic; signed zeros are kept.
  const double specials[3] = {NAN, -0.0, 0.0};
  release(f, &f->slots[0]);
  f->slots[0] = make_tensor(f, "Tensor[F64, 3]", specials, 3);
  f->slots[1] = make_tensor(f, "Tensor[F64, 3]", specials, 3);
  assert(!tense(ctx, f, "relu", "Tensor[F64, 3]", 1));
  Slot sr = take_result(f);
  assert(isnan(from_bits(logical_field(sr, 0).word)));
  assert(logical_field(sr, 1).word == bits(0.0));
  assert(logical_field(sr, 2).word == bits(0.0));
  release(f, &sr);
  for (int k = 0; k < 4; ++k) {
    assert(!tense(ctx, f, binary[k], "Tensor[F64, 3]", 2));
    Slot out = take_result(f);
    if (k == 3 || k == 1) assert(isnan(from_bits(logical_field(out, 0).word)));
    release(f, &out);
  }

  // F32 rounding, canonical NaN and narrow storage.
  const double f32_vals[4] = {NAN, 1.0000000002328306, 16777217.0, -0.0};
  release(f, &f->slots[1]);
  release(f, &f->slots[0]);
  f->slots[0] = make_tensor(f, "Tensor[F32, 2, 2]", f32_vals, 4);
  f->slots[1] = make_tensor(f, "Tensor[F32, 2, 2]", f32_vals, 4);
  assert(!tense(ctx, f, "relu", "Tensor[F32, 2, 2]", 1));
  Slot fr = take_result(f);
  const double fr_expected[4] = {NAN, 1.0, 16777216.0, 0.0};
  expect_values(fr, fr_expected, 4, 1);
  release(f, &fr);
  assert(!tense(ctx, f, "sqrt", "Tensor[F32, 2, 2]", 1));
  Slot fsq = take_result(f);
  const double fsq_expected[4] = {NAN, 1.0, 4096.0, -0.0};
  expect_values(fsq, fsq_expected, 4, 1);
  release(f, &fsq);
  assert(!tense(ctx, f, "div", "Tensor[F32, 2, 2]", 2));
  Slot fdiv = take_result(f);
  const double fdiv_expected[4] = {NAN, 1.0, 1.0, NAN};
  expect_values(fdiv, fdiv_expected, 4, 1);
  release(f, &fdiv);
  const double f32_rhs[4] = {3.0, 3.0, 3.0, 3.0};
  release(f, &f->slots[1]);
  f->slots[1] = make_tensor(f, "Tensor[F32, 2, 2]", f32_rhs, 4);
  assert(!tense(ctx, f, "div", "Tensor[F32, 2, 2]", 2));
  Slot fdiv2 = take_result(f);
  const double fdiv2_expected[4] = {NAN, 1.0 / 3.0, 16777216.0 / 3.0, -0.0};
  expect_values(fdiv2, fdiv2_expected, 4, 1);
  release(f, &fdiv2);

  // Constructors and filled copies, including narrow rounding.
  release(f, &f->slots[1]);
  release(f, &f->slots[0]);
  assert(!tense(ctx, f, "zeros", "Tensor[F64, 2, 3]", 0));
  Slot z = take_result(f);
  const double zeros[6] = {0};
  expect_values(z, zeros, 6, 0);
  release(f, &z);
  assert(!tense(ctx, f, "ones", "Tensor[F32, 3]", 0));
  Slot o = take_result(f);
  const double ones[3] = {1.0, 1.0, 1.0};
  expect_values(o, ones, 3, 1);
  release(f, &o);
  f->slots[0] = (Slot){.kind = FLOAT64, .word = bits(1.0000000002328306)};
  assert(!tense(ctx, f, "filled", "Tensor[F32, 2, 2]", 1));
  Slot fil = take_result(f);
  const double filled[4] = {1.0, 1.0, 1.0, 1.0};
  expect_values(fil, filled, 4, 1);
  release(f, &fil);
  f->slots[0] = (Slot){.kind = FLOAT64, .word = bits(2.25)};
  assert(!tense(ctx, f, "filled", "Tensor[F64, 3]", 1));
  Slot fil64 = take_result(f);
  const double filled64[3] = {2.25, 2.25, 2.25};
  expect_values(fil64, filled64, 3, 0);
  release(f, &fil64);
  clear_slots(f);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
}

static void reductions(Context *ctx, Counts *counts) {
  Frame *f = frame(ctx, counts);
  const double order[3] = {1e16, 1.0, -1e16};
  f->slots[0] = make_tensor(f, "Tensor[F64, 3]", order, 3);
  assert(!tense(ctx, f, "sum", "Tensor[F64, 0]", 1));
  Slot sum = take_result(f);
  // Left-to-right order loses the 1.0: ((1e16 + 1) - 1e16) == 0.
  expect_scalar(sum, 0.0);
  release(f, &sum);
  assert(!tense(ctx, f, "mean", "Tensor[F64, 0]", 1));
  Slot mean = take_result(f);
  expect_scalar(mean, 0.0);
  release(f, &mean);
  const double mmax[3] = {1.0, -2.0, 3.5};
  release(f, &f->slots[0]);
  f->slots[0] = make_tensor(f, "Tensor[F64, 3]", mmax, 3);
  assert(!tense(ctx, f, "max", "Tensor[F64, 0]", 1));
  Slot max = take_result(f);
  expect_scalar(max, 3.5);
  release(f, &max);
  assert(!tense(ctx, f, "mean", "Tensor[F64, 0]", 1));
  Slot m1 = take_result(f);
  expect_scalar(m1, (1.0 - 2.0 + 3.5) / 3.0);
  release(f, &m1);

  const double negzero[1] = {-0.0};
  release(f, &f->slots[0]);
  f->slots[0] = make_tensor(f, "Tensor[F64, 1]", negzero, 1);
  assert(!tense(ctx, f, "sum", "Tensor[F64, 0]", 1));
  Slot nsum = take_result(f);
  expect_scalar(nsum, -0.0);
  release(f, &nsum);
  assert(!tense(ctx, f, "item", "Tensor[F64, 0]", 1));
  Slot item = take_result(f);
  expect_scalar(item, -0.0);
  release(f, &item);

  const double f32[3] = {0.1, 0.2, 0.3};
  release(f, &f->slots[0]);
  f->slots[0] = make_tensor(f, "Tensor[F32, 3]", f32, 3);
  double rounded[3];
  for (int i = 0; i < 3; ++i) rounded[i] = from_bits(rounded_bits(f32[i], 1));
  assert(!tense(ctx, f, "sum", "Tensor[F64, 0]", 1));
  Slot fsum = take_result(f);
  expect_scalar(fsum, (rounded[0] + rounded[1]) + rounded[2]);
  release(f, &fsum);
  clear_slots(f);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
}

static void transpose_cases(Context *ctx, Counts *counts, int narrow) {
  Frame *f = frame(ctx, counts);
  const char *dtype = narrow ? "F32" : "F64";
  char input_type[32], output_type[32];
  struct {
    size_t m, n;
    double a[12];
  } cases[] = {
      {1, 1, {7.25}},
      {2, 3, {1.0, 2.0, 3.0, 4.0, 5.0, 6.0}},
      {3, 2, {-1.0, 0.0, 2.5, 4.0, -0.0, 9.0}},
      {4, 1, {1.0, 2.0, 3.0, 4.0}},
      {1, 4, {1.0, 2.0, 3.0, 4.0}},
      {2, 2, {1.25, -2.5, 0.1, 0.2}},
  };
  for (size_t c = 0; c < sizeof cases / sizeof *cases; ++c) {
    size_t m = cases[c].m, n = cases[c].n;
    snprintf(input_type, sizeof input_type, "Tensor[%s, %zu, %zu]", dtype, m, n);
    snprintf(output_type, sizeof output_type, "Tensor[%s, %zu, %zu]", dtype, n, m);
    f->slots[0] = make_tensor(f, input_type, cases[c].a, m * n);
    assert(!tense(ctx, f, "transpose", output_type, 1));
    Slot out = take_result(f);
    out.word = (intptr_t)output_type;
    double expected[12];
    for (size_t i = 0; i < n; ++i)
      for (size_t j = 0; j < m; ++j)
        expected[i * m + j] = cases[c].a[j * n + i];
    expect_values(out, expected, m * n, narrow);
    release(f, &out);
    release(f, &f->slots[0]);
  }
  clear_slots(f);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
}

static void matmul_cases(Context *ctx, Counts *counts, int narrow) {
  Frame *f = frame(ctx, counts);
  const char *dtype = narrow ? "F32" : "F64";
  char left_type[32], right_type[32], output_type[32];
  struct {
    size_t m, k, n;
    double a[12], b[12];
  } cases[] = {
      {1, 1, 1, {3.5}, {2.0}},
      {2, 3, 4,
       {1.0, -2.0, 0.5, 3.0, 0.25, -1.5},
       {1.0, 2.0, -1.0, 0.5, 0.0, 3.0, 2.0, -0.5, -2.0, 1.0, 4.0, 0.25}},
      {3, 1, 2, {2.0, -0.5, 4.0}, {3.0, -1.0}},
      {1, 3, 1, {1e16, 1.0, -1e16}, {1.0, 1.0, 1.0}},
      {2, 2, 2, {0.1, 0.2, 0.3, 0.4}, {0.5, -0.25, 1.25, 2.0}},
  };
  for (size_t c = 0; c < sizeof cases / sizeof *cases; ++c) {
    size_t m = cases[c].m, k = cases[c].k, n = cases[c].n;
    snprintf(left_type, sizeof left_type, "Tensor[%s, %zu, %zu]", dtype, m, k);
    snprintf(right_type, sizeof right_type, "Tensor[%s, %zu, %zu]", dtype, k, n);
    snprintf(output_type, sizeof output_type, "Tensor[%s, %zu, %zu]", dtype, m, n);
    f->slots[0] = make_tensor(f, left_type, cases[c].a, m * k);
    f->slots[1] = make_tensor(f, right_type, cases[c].b, k * n);
    assert(!tense(ctx, f, "matmul", output_type, 2));
    Slot out = take_result(f);
    out.word = (intptr_t)output_type;
    double expected[12];
    for (size_t i = 0; i < m; ++i)
      for (size_t j = 0; j < n; ++j) {
        double x = 0.0;
        for (size_t t = 0; t < k; ++t) {
          double av = from_bits(rounded_bits(cases[c].a[i * k + t], narrow));
          double bv = from_bits(rounded_bits(cases[c].b[t * n + j], narrow));
          x += av * bv;
        }
        expected[i * n + j] = x;
      }
    expect_values(out, expected, m * n, narrow);
    release(f, &out);
    release(f, &f->slots[1]);
    release(f, &f->slots[0]);
  }
  clear_slots(f);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
}

static void sharing_and_errors(Context *ctx, Counts *counts) {
  Frame *f = frame(ctx, counts);
  const double xs[3] = {1.0, 2.0, 3.0};
  f->slots[0] = make_array(f, xs, 3);
  Header *owner = f->slots[0].owner;
  const void *ptr = f->slots[0].ptr;
  assert(!tense(ctx, f, "from_array", "Tensor[F64, 3]", 1));
  Slot t = take_result(f);
  assert(t.kind == TENSOR && t.owner == owner && t.ptr == ptr);
  assert(t.u.len == 3 && t.word != 0);
  expect_values(t, xs, 3, 0);
  release(f, &f->slots[0]);
  f->slots[0] = t;
  assert(!tense(ctx, f, "reshape", "Tensor[F64, 1, 3]", 1));
  Slot r = take_result(f);
  assert(r.kind == TENSOR && r.owner == owner && r.ptr == ptr && r.u.len == 3);
  release(f, &r);
  assert(!tense(ctx, f, "stop_gradient", "Tensor[F64, 3]", 1));
  Slot sg = take_result(f);
  assert(sg.kind == TENSOR && sg.owner == owner && sg.ptr == ptr);
  release(f, &sg);
  assert(!tense(ctx, f, "data", "Tensor[F64, 3]", 1));
  Slot data = take_result(f);
  assert(data.kind == ARRAY && data.owner == owner && data.word == 0);
  release(f, &data);
  release(f, &f->slots[0]);

  const double six[6] = {1.0, 2.0, 3.0, 4.0, 5.0, 6.0};
  f->slots[0] = make_tensor(f, "Tensor[F64, 2, 3]", six, 6);
  assert(!tense(ctx, f, "shape", "Tensor[F64, 0]", 1));
  Slot shape = take_result(f);
  assert(shape.kind == ARRAY && shape.u.len == 2);
  assert(((Slot *)shape.ptr)[0].kind == INTEGER && ((Slot *)shape.ptr)[0].word == 2);
  assert(((Slot *)shape.ptr)[1].kind == INTEGER && ((Slot *)shape.ptr)[1].word == 3);
  release(f, &shape);
  release(f, &f->slots[0]);

  const double narrow_vals[2] = {1.0000000002328306, 2.5};
  f->slots[0] = make_array(f, narrow_vals, 2);
  owner = f->slots[0].owner;
  assert(!tense(ctx, f, "from_array", "Tensor[F32, 2]", 1));
  Slot ft = take_result(f);
  assert(ft.kind == TENSOR && ft.owner != owner && ft.u.len == 2);
  double rounded[2] = {1.0, 2.5};
  expect_values(ft, rounded, 2, 1);
  release(f, &ft);
  release(f, &f->slots[0]);

  // A noncanonical NaN is observable through data(). Check the bits and
  // ensure conversion leaves the original wide array untouched.
  const char *halves[] = {"Tensor[F16, 4]", "Tensor[BF16, 4]"};
  for (int i = 0; i < 2; ++i) {
    double step = i ? 0x1p-133 : 0x1p-24;
    double input[] = {from_bits(INT64_C(0x7ff8000000000123)), -step / 2, step, step * 1.5};
    double expected[] = {from_bits(INT64_C(0x7ff8000000000000)), -0.0, step, step * 2};
    f->slots[0] = make_array(f, input, 4);
    assert(!tense(ctx, f, "from_array", halves[i], 1));
    Slot half = take_result(f);
    expect_values(half, expected, 4, 0);
    expect_values(f->slots[0], input, 4, 0);
    release(f, &half);
    release(f, &f->slots[0]);
  }

  // Wrong element count keeps the exact SHK-R008 message and source span.
  const double one[1] = {1.0};
  f->slots[0] = make_array(f, one, 1);
  Span span = {.file = 7, .start = 11, .end = 17};
  int before = traps;
  assert(call_site(ctx, f, "from_array", "Tensor[F64, 2]", 1, span) == 1);
  assert(traps == before + 1);
  assert(last_trap.code == 9);
  assert(last_trap.span.file == 7 && last_trap.span.start == 11 &&
         last_trap.span.end == 17);
  assert(!strcmp(trap_message, "SHK-R008 tensor element count mismatch"));
  assert(f->slots[2].owner == NULL);
  assert(call_site(ctx, f, "from_array", "Tensor[F32, 2]", 1, span) == 1);
  assert(traps == before + 2);
  assert(last_trap.code == 9 && last_trap.span.start == 11 &&
         last_trap.span.end == 17);
  assert(!strcmp(trap_message, "SHK-R008 tensor element count mismatch"));
  release(f, &f->slots[0]);
  clear_slots(f);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
}

int main(void) {
  Context ctx = {0};
  Counts counts = {0};
  operations(&ctx, &counts);
  reductions(&ctx, &counts);
  transpose_cases(&ctx, &counts, 0);
  transpose_cases(&ctx, &counts, 1);
  matmul_cases(&ctx, &counts, 0);
  matmul_cases(&ctx, &counts, 1);
  sharing_and_errors(&ctx, &counts);
  assert(traps == 2);
  assert(counts.alloc_count == counts.free_count);
  return 0;
}
