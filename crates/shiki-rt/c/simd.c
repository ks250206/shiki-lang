/* ADR 0328: packed fixed-lane kernels of Simd[T, N].
   CLIF calls shiki_rt_simd at the entry of each portable `#simd_*` Core
   kernel with F64, Int or Bool lanes. The lanes are copied into packed
   buffers of SIMD_CHUNK elements, computed by loops the C compiler maps to
   128-bit vector instructions, and stored back as slots. Results equal the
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
static void simd_gather(const Slot *src, size_t n, double *dst) {
  for (size_t i = 0; i < n; ++i)
    dst[i] = simd_f(&src[i]);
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
static int simd_arg(Slot v, U kind, const Slot **p, size_t *n) {
  if (v.kind != ARRAY || v.u.len > SIMD_LIMIT || real_storage(v) || pair_storage(v))
    return 0;
  *p = v.ptr;
  *n = v.u.len;
  if (kind)
    for (size_t i = 0; i < *n; ++i)
      if ((*p)[i].kind != kind)
        return 0;
  return 1;
}
/* The array in `slot`, uniquely owned and not a view, for an update in
   place: the caller moved it, so no alias can observe the change. */
static int simd_unique(Slot v) {
  return v.kind == ARRAY && !v.borrowed && v.owner && unique(v.owner) &&
         v.ptr == v.owner->fields && v.owner->len == v.u.len;
}

static U simd_f64(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *r = f->slots;
  const Slot *a, *b = NULL, *c = NULL;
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
    double acc = simd_f(&a[0]);
    for (size_t i = 1; i < n; ++i) {
      double x = simd_f(&a[i]);
      acc = op == SIMD_RADD ? acc + x : op == SIMD_RMUL ? acc * x
          : op == SIMD_RMIN ? fmin(acc, x) : fmax(acc, x);
    }
    simd_scalar(f, s, FLOAT64, simd_bits(acc));
    return 0;
  }
  int compare = op >= SIMD_EQ && op <= SIMD_GE;
  Header *h = simd_new(f, n);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  double x[SIMD_CHUNK], y[SIMD_CHUNK], z[SIMD_CHUNK], p[SIMD_CHUNK];
  int64_t m[SIMD_CHUNK];
  for (size_t base = 0; base < n; base += SIMD_CHUNK) {
    size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK, i;
    simd_gather(a + base, k, x);
    if (b)
      simd_gather(b + base, k, y);
    if (c)
      simd_gather(c + base, k, z);
    switch (op) {
    case SIMD_ADD: for (i = 0; i < k; ++i) p[i] = x[i] + y[i]; break;
    case SIMD_SUB: for (i = 0; i < k; ++i) p[i] = x[i] - y[i]; break;
    case SIMD_MUL: for (i = 0; i < k; ++i) p[i] = x[i] * y[i]; break;
    case SIMD_DIV: for (i = 0; i < k; ++i) p[i] = x[i] / y[i]; break;
    case SIMD_FMA:
      /* Two roundings, as the portable kernel: never a fused multiply-add. */
      for (i = 0; i < k; ++i) p[i] = x[i] * y[i];
      for (i = 0; i < k; ++i) p[i] = p[i] + z[i];
      break;
    case SIMD_MIN: for (i = 0; i < k; ++i) p[i] = fmin(x[i], y[i]); break;
    case SIMD_MAX: for (i = 0; i < k; ++i) p[i] = fmax(x[i], y[i]); break;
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
    for (i = 0; i < k; ++i) {
      Slot *o = &h->fields[base + i];
      o->kind = compare ? BOOLEAN : FLOAT64;
      o->word = compare ? m[i] : simd_bits(p[i]);
    }
  }
  simd_result(f, s, h);
  return 0;
}

static U simd_int(Context *ctx, Frame *f, const Site *s, U op, U kind) {
  Slot *r = f->slots;
  const Slot *a, *b = NULL, *c = NULL;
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
    int64_t acc = a[0].word;
    for (size_t i = 1; i < n; ++i) {
      int64_t x = a[i].word;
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
      any |= a[i].word != 0;
      all &= a[i].word != 0;
    }
    simd_scalar(f, s, BOOLEAN, op == SIMD_ANY ? any : all);
    return 0;
  }
  int compare = op >= SIMD_EQ && op <= SIMD_GE;
  int logic = op >= SIMD_AND && op <= SIMD_NOT;
  Header *h = simd_new(f, n);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  int64_t x[SIMD_CHUNK], y[SIMD_CHUNK], z[SIMD_CHUNK], p[SIMD_CHUNK];
  for (size_t base = 0; base < n; base += SIMD_CHUNK) {
    size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK, i;
    int bad = 0;
    for (i = 0; i < k; ++i) {
      x[i] = a[base + i].word;
      y[i] = b ? b[base + i].word : 0;
      z[i] = c ? c[base + i].word : 0;
    }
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
    for (i = 0; i < k; ++i) {
      Slot *o = &h->fields[base + i];
      o->kind = compare || logic ? BOOLEAN : kind;
      o->word = p[i];
    }
  }
  simd_result(f, s, h);
  return 0;
}

/* Lane moves of any element kind: splat, load, store, select, replace. */
static U simd_move(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *r = f->slots;
  const Slot *a, *b, *m;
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
      h->fields[i] = retain(f, a[(size_t)at + i]);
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
    const Slot *src;
    size_t count = 1;
    if (op == SIMD_REPLACE) {
      src = &r[s->ids[2]];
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
        Slot item = retain(f, src[i]);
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
        h->fields[i] = retain(f, i >= (size_t)at && j < count ? src[j] : a[i]);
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
      h->fields[i] = retain(f, m[i].word ? a[i] : b[i]);
    break;
  }
  default:
    return SIMD_FALLBACK;
  }
  simd_result(f, s, h);
  return 0;
}

U shiki_rt_simd(Context *ctx, Frame *f, const Site *s, U code) {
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
