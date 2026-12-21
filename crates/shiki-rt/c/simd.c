/* ADR 0328: packed fixed-lane kernels of Simd[T, N].
   CLIF calls shiki_rt_simd at the entry of each portable `#simd_*` Core
   kernel with F64, Int or Bool lanes. The lanes are copied into packed
   buffers of SIMD_CHUNK elements, computed by loops the C compiler maps to
   128-bit vector instructions, and stored as packed lanes. Results equal the
   Core body bit for bit: the same IEEE 754 operations in the same order,
   with float reductions strictly left to right and no contraction of
   `a * b + c`. A lane that would trap (integer overflow, division by zero,
   an index out of bounds) returns SIMD_FALLBACK, and the verified Core body
   runs instead, so every diagnostic is the portable kernel's own. */
#include <math.h>

/* This source is also embedded in AOT builds driven by Stage 2. */
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#elif defined(_MSC_VER)
#pragma float_control(precise, on)
#endif

#define SIMD_FALLBACK 0xfffffff0u
#define SIMD_CHUNK 64
#define SIMD_LIMIT ((size_t)1 << 20)

static int simd_add_overflow(int64_t x, int64_t y, int64_t *out) {
#if (defined(__clang__) || defined(__GNUC__)) && !defined(SHIKI_PORTABLE_OVERFLOW)
  return __builtin_add_overflow(x, y, out);
#else
  int64_t z = (int64_t)((uint64_t)x + (uint64_t)y);
  *out = z;
  return ((x ^ z) & (y ^ z)) < 0;
#endif
}
static int simd_sub_overflow(int64_t x, int64_t y, int64_t *out) {
#if (defined(__clang__) || defined(__GNUC__)) && !defined(SHIKI_PORTABLE_OVERFLOW)
  return __builtin_sub_overflow(x, y, out);
#else
  int64_t z = (int64_t)((uint64_t)x - (uint64_t)y);
  *out = z;
  return ((x ^ y) & (x ^ z)) < 0;
#endif
}
static int simd_mul_overflow(int64_t x, int64_t y, int64_t *out) {
#if (defined(__clang__) || defined(__GNUC__)) && !defined(SHIKI_PORTABLE_OVERFLOW)
  return __builtin_mul_overflow(x, y, out);
#else
  uint64_t u = (uint64_t)x, v = (uint64_t)y;
  uint64_t ax = x < 0 ? 0 - u : u, ay = y < 0 ? 0 - v : v;
  *out = (int64_t)(u * v);
  return ay && ax > ((uint64_t)INT64_MAX + ((x < 0) != (y < 0))) / ay;
#endif
}

enum {
  SIMD_ADD = 1, SIMD_SUB, SIMD_MUL, SIMD_DIV, SIMD_FMA, SIMD_MIN, SIMD_MAX,
  SIMD_NEG, SIMD_ABS, SIMD_SQRT, SIMD_EQ, SIMD_NE, SIMD_LT, SIMD_LE, SIMD_GT,
  SIMD_GE, SIMD_RADD, SIMD_RMUL, SIMD_RMIN, SIMD_RMAX, SIMD_AND, SIMD_OR,
  SIMD_XOR, SIMD_NOT, SIMD_ANY, SIMD_ALL, SIMD_SPLAT, SIMD_LOAD, SIMD_STORE,
  SIMD_STORE_AT, SIMD_SELECT, SIMD_REPLACE
};
enum { SIMD_ANY_LANE, SIMD_F64, SIMD_INT };

static double simd_f(const Slot *v) {
  double d;
  memcpy(&d, &v->word, 8);
  return d;
}
static int64_t simd_bits(double d) {
  int64_t w;
  memcpy(&w, &d, 8);
  return w;
}
static double simd_canonical(double d) {
  if (!isnan(d))
    return d;
  uint64_t w = UINT64_C(0x7ff8000000000000);
  memcpy(&d, &w, 8);
  return d;
}
// A SIMD argument is a logical window. Never treat packed bytes as Slots.
static void simd_gather(Counts *counts, Slot src, size_t base, size_t n, double *dst) {
  if (src.owner->descriptor == wide_lanes) {
    rt_copy(counts, dst, (const int64_t *)src.ptr + base, n * sizeof(double));
  } else if (single_lanes(src.owner)) {
    const float *lanes = (const float *)src.ptr + base;
    for (size_t i = 0; i < n; ++i) dst[i] = lanes[i];
  } else {
    const Slot *lanes = (const Slot *)src.ptr + base;
    for (size_t i = 0; i < n; ++i) dst[i] = simd_f(&lanes[i]);
  }
}
static void simd_integers(Counts *counts, Slot src, size_t base, size_t n, int64_t *dst) {
  if (src.owner->descriptor == int_lanes) {
    rt_copy(counts, dst, (const int64_t *)src.ptr + base, n * sizeof(int64_t));
  } else if (src.owner->descriptor == bool_lanes) {
    const uint8_t *lanes = (const uint8_t *)src.ptr + base;
    for (size_t i = 0; i < n; ++i) dst[i] = lanes[i];
  } else {
    const Slot *lanes = (const Slot *)src.ptr + base;
    for (size_t i = 0; i < n; ++i) dst[i] = lanes[i].word;
  }
}
/* A new array of n zeroed slots. */
static Header *simd_new(Frame *f, size_t n) {
  Header *h = allocate(f, n, sizeof(Slot));
  if (h) {
    h->len = n;
    h->depth = 1;
  }
  return h;
}
static void simd_result(Frame *f, const Site *s, Header *h) {
  U d = 1;
  for (size_t i = 0; i < h->len; ++i) {
    U k = depth(h->fields[i]) + 1;
    if (k > d)
      d = k;
  }
  h->depth = d;
  f->slots[s->dst] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
}
static void simd_scalar(Frame *f, const Site *s, U kind, int64_t word) {
  f->slots[s->dst] = (Slot){.kind = kind, .word = word};
}
/* An array argument whose elements are all of `kind` (any kind for 0). */
static int simd_arg(Slot v, U kind, Slot *p, size_t *n) {
  if (v.kind != ARRAY || !v.owner || v.u.len > SIMD_LIMIT)
    return 0;
  *p = v;
  *n = v.u.len;
  if (!kind) return 1;
  if (lane_width(v) != sizeof(Slot))
    return kind == FLOAT64 ? real_storage(v) && v.owner->descriptor != f32_lanes
                           : v.owner->descriptor == integer_lanes(kind);
  for (size_t i = 0; i < *n; ++i)
    if (((const Slot *)v.ptr)[i].kind != kind) return 0;
  return 1;
}
/* The array in `slot`, uniquely owned and not a view, for an update in
   place: the caller moved it, so no alias can observe the change. */
static int simd_unique(Slot v) {
  return v.kind == ARRAY && !v.borrowed && v.owner && unique(v.owner) &&
         v.ptr == v.owner->fields && lane_width(v) == sizeof(Slot) && v.owner->len == v.u.len;
}

static U simd_f64(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *r = f->slots;
  Slot a, b = {0}, c = {0};
  size_t n, nb = 0, nc = 0;
  if (!s->n || !simd_arg(r[s->ids[0]], FLOAT64, &a, &n))
    return SIMD_FALLBACK;
  if (s->n > 1 && (!simd_arg(r[s->ids[1]], FLOAT64, &b, &nb) || nb != n))
    return SIMD_FALLBACK;
  if (s->n > 2 && (!simd_arg(r[s->ids[2]], FLOAT64, &c, &nc) || nc != n))
    return SIMD_FALLBACK;
  if (op >= SIMD_RADD && op <= SIMD_RMAX) {
    if (!n)
      return SIMD_FALLBACK;
    Slot first = logical_field(a, 0);
    double acc = simd_f(&first);
    for (size_t i = 1; i < n; ++i) {
      Slot item = logical_field(a, i);
      double x = simd_f(&item);
      acc = op == SIMD_RADD ? acc + x : op == SIMD_RMUL ? acc * x
          : op == SIMD_RMIN ? (isnan(acc) || x < acc ? x : acc)
          : (isnan(acc) || x > acc ? x : acc);
    }
    if (n > 1 && (op == SIMD_RADD || op == SIMD_RMUL))
      acc = simd_canonical(acc);
    simd_scalar(f, s, FLOAT64, simd_bits(acc));
    return 0;
  }
  int compare = op >= SIMD_EQ && op <= SIMD_GE;
  U result_kind = compare ? BOOLEAN : FLOAT64;
  Header *h = allocate(f, n, result_kind == BOOLEAN ? 1 : 8);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  double x[SIMD_CHUNK], y[SIMD_CHUNK], z[SIMD_CHUNK], p[SIMD_CHUNK];
  int64_t m[SIMD_CHUNK];
  for (size_t base = 0; base < n; base += SIMD_CHUNK) {
    size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK, i;
    simd_gather(f->counts, a, base, k, x);
    if (b.owner)
      simd_gather(f->counts, b, base, k, y);
    if (c.owner)
      simd_gather(f->counts, c, base, k, z);
    switch (op) {
    case SIMD_ADD: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] + y[i]); break;
    case SIMD_SUB: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] - y[i]); break;
    case SIMD_MUL: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] * y[i]); break;
    case SIMD_DIV: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] / y[i]); break;
    case SIMD_FMA:
      /* Two roundings, as the portable kernel: never a fused multiply-add. */
      for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] * y[i]);
      for (i = 0; i < k; ++i) p[i] = simd_canonical(p[i] + z[i]);
      break;
    case SIMD_MIN: for (i = 0; i < k; ++i) p[i] = isnan(x[i]) || y[i] < x[i] ? y[i] : x[i]; break;
    case SIMD_MAX: for (i = 0; i < k; ++i) p[i] = isnan(x[i]) || y[i] > x[i] ? y[i] : x[i]; break;
    case SIMD_NEG: for (i = 0; i < k; ++i) p[i] = -x[i]; break;
    case SIMD_ABS: for (i = 0; i < k; ++i) p[i] = fabs(x[i]); break;
    case SIMD_SQRT: for (i = 0; i < k; ++i) p[i] = sqrt(x[i]); break;
    case SIMD_EQ: for (i = 0; i < k; ++i) m[i] = x[i] == y[i]; break;
    case SIMD_NE: for (i = 0; i < k; ++i) m[i] = x[i] != y[i]; break;
    case SIMD_LT: for (i = 0; i < k; ++i) m[i] = x[i] < y[i]; break;
    case SIMD_LE: for (i = 0; i < k; ++i) m[i] = x[i] <= y[i]; break;
    case SIMD_GT: for (i = 0; i < k; ++i) m[i] = x[i] > y[i]; break;
    case SIMD_GE: for (i = 0; i < k; ++i) m[i] = x[i] >= y[i]; break;
    default:
      release(f, &(Slot){.owner = h});
      return SIMD_FALLBACK;
    }
    if (result_kind == BOOLEAN) {
      for (i = 0; i < k; ++i)
        ((uint8_t *)h->fields)[base + i] = (uint8_t)m[i];
    } else {
      for (i = 0; i < k; ++i)
        ((int64_t *)h->fields)[base + i] = simd_bits(p[i]);
    }
  }
  h->descriptor = result_kind == FLOAT64 ? wide_lanes : integer_lanes(result_kind);
  h->depth = 1;
  f->slots[s->dst] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 0;
}

static U simd_int(Context *ctx, Frame *f, const Site *s, U op, U kind) {
  Slot *r = f->slots;
  Slot a, b = {0}, c = {0};
  size_t n, nb = 0, nc = 0;
  if (!s->n || !simd_arg(r[s->ids[0]], kind, &a, &n))
    return SIMD_FALLBACK;
  if (s->n > 1 && (!simd_arg(r[s->ids[1]], kind, &b, &nb) || nb != n))
    return SIMD_FALLBACK;
  if (s->n > 2 && (!simd_arg(r[s->ids[2]], kind, &c, &nc) || nc != n))
    return SIMD_FALLBACK;
  if (op >= SIMD_RADD && op <= SIMD_RMAX) {
    if (!n || kind != INTEGER)
      return SIMD_FALLBACK;
    int64_t acc = logical_field(a, 0).word;
    for (size_t i = 1; i < n; ++i) {
      int64_t x = logical_field(a, i).word;
      if (op == SIMD_RADD) {
        if (simd_add_overflow(acc, x, &acc))
          return SIMD_FALLBACK;
      } else if (op == SIMD_RMUL) {
        if (simd_mul_overflow(acc, x, &acc))
          return SIMD_FALLBACK;
      } else if (op == SIMD_RMIN) {
        acc = x < acc ? x : acc;
      } else {
        acc = x > acc ? x : acc;
      }
    }
    simd_scalar(f, s, INTEGER, acc);
    return 0;
  }
  if (op == SIMD_ANY || op == SIMD_ALL) {
    int any = 0, all = 1;
    for (size_t i = 0; i < n; ++i) {
      any |= logical_field(a, i).word != 0;
      all &= logical_field(a, i).word != 0;
    }
    simd_scalar(f, s, BOOLEAN, op == SIMD_ANY ? any : all);
    return 0;
  }
  int compare = op >= SIMD_EQ && op <= SIMD_GE;
  int logic = op >= SIMD_AND && op <= SIMD_NOT;
  U result_kind = compare || logic ? BOOLEAN : kind;
  Header *h = allocate(f, n, result_kind == BOOLEAN ? 1 : 8);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  int64_t x[SIMD_CHUNK], y[SIMD_CHUNK], z[SIMD_CHUNK], p[SIMD_CHUNK];
  for (size_t base = 0; base < n; base += SIMD_CHUNK) {
    size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK, i;
    int bad = 0;
    simd_integers(f->counts, a, base, k, x);
    if (b.owner) simd_integers(f->counts, b, base, k, y);
    if (c.owner) simd_integers(f->counts, c, base, k, z);
    switch (op) {
    case SIMD_ADD: for (i = 0; i < k; ++i) bad |= simd_add_overflow(x[i], y[i], &p[i]); break;
    case SIMD_SUB: for (i = 0; i < k; ++i) bad |= simd_sub_overflow(x[i], y[i], &p[i]); break;
    case SIMD_MUL: for (i = 0; i < k; ++i) bad |= simd_mul_overflow(x[i], y[i], &p[i]); break;
    case SIMD_FMA:
      for (i = 0; i < k; ++i) {
        int64_t t;
        bad |= simd_mul_overflow(x[i], y[i], &t);
        bad |= simd_add_overflow(t, z[i], &p[i]);
      }
      break;
    case SIMD_DIV:
      for (i = 0; i < k; ++i) {
        if (!y[i] || (x[i] == INT64_MIN && y[i] == -1)) {
          bad = 1;
          break;
        }
        p[i] = x[i] / y[i];
      }
      break;
    case SIMD_NEG:
    case SIMD_ABS:
      for (i = 0; i < k; ++i) {
        bad |= x[i] == INT64_MIN;
        p[i] = op == SIMD_ABS && x[i] >= 0 ? x[i] : (int64_t)(0 - (uint64_t)x[i]);
      }
      break;
    case SIMD_MIN: for (i = 0; i < k; ++i) p[i] = y[i] < x[i] ? y[i] : x[i]; break;
    case SIMD_MAX: for (i = 0; i < k; ++i) p[i] = y[i] > x[i] ? y[i] : x[i]; break;
    case SIMD_EQ: for (i = 0; i < k; ++i) p[i] = x[i] == y[i]; break;
    case SIMD_NE: for (i = 0; i < k; ++i) p[i] = x[i] != y[i]; break;
    case SIMD_LT: for (i = 0; i < k; ++i) p[i] = x[i] < y[i]; break;
    case SIMD_LE: for (i = 0; i < k; ++i) p[i] = x[i] <= y[i]; break;
    case SIMD_GT: for (i = 0; i < k; ++i) p[i] = x[i] > y[i]; break;
    case SIMD_GE: for (i = 0; i < k; ++i) p[i] = x[i] >= y[i]; break;
    case SIMD_AND: for (i = 0; i < k; ++i) p[i] = (x[i] != 0) & (y[i] != 0); break;
    case SIMD_OR: for (i = 0; i < k; ++i) p[i] = (x[i] != 0) | (y[i] != 0); break;
    case SIMD_XOR: for (i = 0; i < k; ++i) p[i] = (x[i] != 0) != (y[i] != 0); break;
    case SIMD_NOT: for (i = 0; i < k; ++i) p[i] = x[i] == 0; break;
    default: bad = 1;
    }
    if (bad) {
      release(f, &(Slot){.owner = h});
      return SIMD_FALLBACK;
    }
    if (result_kind == BOOLEAN) {
      for (i = 0; i < k; ++i)
        ((uint8_t *)h->fields)[base + i] = (uint8_t)p[i];
    } else {
      rt_copy(f->counts, (int64_t *)h->fields + base, p, k * sizeof(*p));
    }
  }
  h->descriptor = result_kind == FLOAT64 ? wide_lanes : integer_lanes(result_kind);
  h->depth = 1;
  f->slots[s->dst] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 0;
}

/* Lane moves of any element kind: splat, load, store, select, replace. */
static U simd_move(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *r = f->slots;
  Slot a, b, m;
  size_t n, nb, nm;
  Header *h;
  switch (op) {
  case SIMD_SPLAT: {
    if (s->n != 2 || r[s->ids[1]].kind != INTEGER)
      return SIMD_FALLBACK;
    int64_t count = r[s->ids[1]].word;
    if (count < 0 || (uint64_t)count > SIMD_LIMIT)
      return SIMD_FALLBACK;
    h = simd_new(f, (size_t)count);
    if (!h)
      return report(ctx, s, 7, "allocation failed");
    for (size_t i = 0; i < (size_t)count; ++i)
      h->fields[i] = retain(f, r[s->ids[0]]);
    break;
  }
  case SIMD_LOAD: {
    if (s->n != 3 || !simd_arg(r[s->ids[0]], 0, &a, &n) ||
        r[s->ids[1]].kind != INTEGER || r[s->ids[2]].kind != INTEGER)
      return SIMD_FALLBACK;
    int64_t at = r[s->ids[1]].word, count = r[s->ids[2]].word;
    if (at < 0 || count < 0 || (uint64_t)at > n || (uint64_t)count > n - (size_t)at)
      return SIMD_FALLBACK;
    h = simd_new(f, (size_t)count);
    if (!h)
      return report(ctx, s, 7, "allocation failed");
    for (size_t i = 0; i < (size_t)count; ++i)
      h->fields[i] = retain(f, logical_field(a, (size_t)at + i));
    break;
  }
  case SIMD_STORE:
  case SIMD_STORE_AT:
  case SIMD_REPLACE: {
    /* store(v, xs, at), store_at(xs, at, v) and replace(v, at, x). */
    U target = op == SIMD_STORE ? 1 : 0, offset = op == SIMD_STORE ? 2 : 1;
    if (s->n != 3 || !simd_arg(r[s->ids[target]], 0, &a, &n) ||
        r[s->ids[offset]].kind != INTEGER)
      return SIMD_FALLBACK;
    Slot src;
    size_t count = 1;
    if (op == SIMD_REPLACE) {
      src = r[s->ids[2]];
    } else {
      U from = op == SIMD_STORE ? 0 : 2;
      if (!simd_arg(r[s->ids[from]], 0, &src, &count))
        return SIMD_FALLBACK;
    }
    int64_t at = r[s->ids[offset]].word;
    if (at < 0 || (uint64_t)at > n || count > n - (size_t)at)
      return SIMD_FALLBACK;
    Slot *dst = &r[s->ids[target]];
    if (simd_unique(*dst)) {
      /* O(count): the depth stays an upper bound, as in place updates do. */
      Slot moved = take(dst);
      h = moved.owner;
      U d = h->depth;
      for (size_t i = 0; i < count; ++i) {
        Slot item = retain(f, (op == SIMD_REPLACE ? src : logical_field(src, i)));
        U k = depth(item) + 1;
        if (k > d)
          d = k;
        release(f, &h->fields[(size_t)at + i]);
        h->fields[(size_t)at + i] = item;
      }
      h->depth = d;
      f->slots[s->dst] = moved;
      return 0;
    } else {
      h = simd_new(f, n);
      if (!h)
        return report(ctx, s, 7, "allocation failed");
      for (size_t i = 0; i < n; ++i) {
        size_t j = i - (size_t)at;
        h->fields[i] = retain(f, i >= (size_t)at && j < count ? (op == SIMD_REPLACE ? src : logical_field(src, j)) : logical_field(a, i));
      }
    }
    break;
  }
  case SIMD_SELECT: {
    if (s->n != 3 || !simd_arg(r[s->ids[0]], BOOLEAN, &m, &nm) ||
        !simd_arg(r[s->ids[1]], 0, &a, &n) || !simd_arg(r[s->ids[2]], 0, &b, &nb) ||
        nm != n || nb != n)
      return SIMD_FALLBACK;
    h = simd_new(f, n);
    if (!h)
      return report(ctx, s, 7, "allocation failed");
    for (size_t i = 0; i < n; ++i)
      h->fields[i] = retain(f, logical_field(m, i).word ? logical_field(a, i) : logical_field(b, i));
    break;
  }
  default:
    return SIMD_FALLBACK;
  }
  simd_result(f, s, h);
  return 0;
}

static U columnar(Context *, Frame *, const Site *, U);
U shiki_rt_simd(Context *ctx, Frame *f, const Site *s, U code) {
  if (code >= 0x1000 && code < 0x1100)
    return columnar(ctx, f, s, code - 0x1000);
  U op = code / 4, lane = code % 4;
  if (op >= SIMD_SPLAT)
    return simd_move(ctx, f, s, op);
  /* Lane moves check their own signatures. Arithmetic must validate every
     argument before gathering lanes or reading a slot. */
  U arity;
  switch (op) {
  case SIMD_NEG: case SIMD_ABS: case SIMD_SQRT:
  case SIMD_RADD: case SIMD_RMUL: case SIMD_RMIN: case SIMD_RMAX:
  case SIMD_NOT: case SIMD_ANY: case SIMD_ALL:
    arity = 1;
    break;
  case SIMD_ADD: case SIMD_SUB: case SIMD_MUL: case SIMD_DIV:
  case SIMD_MIN: case SIMD_MAX: case SIMD_EQ: case SIMD_NE:
  case SIMD_LT: case SIMD_LE: case SIMD_GT: case SIMD_GE:
  case SIMD_AND: case SIMD_OR: case SIMD_XOR:
    arity = 2;
    break;
  case SIMD_FMA:
    arity = 3;
    break;
  default:
    return SIMD_FALLBACK;
  }
  if (s->n != arity)
    return SIMD_FALLBACK;
  if (lane == SIMD_F64)
    return simd_f64(ctx, f, s, op);
  return simd_int(ctx, f, s, op, lane == SIMD_INT ? INTEGER : BOOLEAN);
}
