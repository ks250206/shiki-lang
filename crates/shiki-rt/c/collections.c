#ifdef SHIKI_PROVIDERS
static U shiki_provider_v1_packet(const unsigned char *, size_t, ProviderBuffer *);
#endif

// F64 slots use inner as a one-based tape index. A zero index is constant.
// The active tape belongs to the adapter frame and follows its chunk chain,
// including calls whose frames spill into another chunk. No TLS or ABI change.
typedef struct {
  // At most 65536 inputs + 262144 operations. Reachability is distinct
  // from a nonzero adjoint: even a zero-weight path can be singular.
  U first : 31, reachable : 1;
  U other;
  double slope[2], adjoint;
} AdNode;
typedef struct {
  AdNode node;
  double change[2], tangent, second;
} AdHvpNode;
// Only inner derivatives need replay data. The outer adjoint of each
// returned gradient supplies the direction for the child's HVP.
typedef struct {
  U op;
  double x, y;
  int64_t b;
} AdReplay;
#if !defined(SHIKI_NO_AD_PRODUCT) && !defined(SHIKI_COMPILER_NUMBERS)
#define SHIKI_AD_PRODUCT
// First-order matrix products keep one adjoint per output. Copy the
// primals and parent indices together so the operands can go out of scope.
typedef struct {
  double value;
  U parent;
} AdLane;
typedef struct AdProduct {
  struct AdProduct *next;
  size_t end, rows, inner, cols;
  AdLane lanes[];
} AdProduct;
#endif
struct AdTape {
#ifdef SHIKI_AD_PRODUCT
  AdProduct *products;
#endif
  Frame *owner;
  void *nodes;
  size_t n, inputs, capacity;
  int mode;
  const char *error;
  Slot shape;
  struct AdTape *parent, *children, *next;
  size_t offset, saved;
  U *base, root;
  AdReplay *replay;
};
static const char ad_limit[] = "gradient tape limit exceeded";
static const char ad_nonfinite[] = "non-finite value or derivative";
static const char ad_unsupported[] =
    "unsupported operation on a differentiated F64; use stop_gradient() to detach";

static void ad_free(Frame *f, struct AdTape *t) {
#ifdef SHIKI_AD_PRODUCT
  while (t->products) {
    AdProduct *product = t->products;
    t->products = product->next;
    free(product);
  }
#endif
  while (t->children) {
    struct AdTape *child = t->children;
    t->children = child->next;
    ad_free(f, child);
  }
  if (t->shape.owner) release(f, &t->shape);
  free(t->base);
  free(t->replay);
  free(t->nodes);
  free(t);
}

static void ad_leave(Frame *f) {
  struct AdTape *t = f->chunk->tape;
  if (t && t->owner == f) {
    f->chunk->tape = t->parent;
    ad_free(f, t);
  }
}

#ifndef SHIKI_COMPILER_NUMBERS
static size_t ad_stride(const struct AdTape *t) {
  return t->mode == 3 || t->parent ? sizeof(AdHvpNode) : sizeof(AdNode);
}
static AdNode *ad_node(struct AdTape *t, size_t k) {
  return t->mode == 3 || t->parent ? &((AdHvpNode *)t->nodes)[k].node
                                  : &((AdNode *)t->nodes)[k];
}
static double ad_float(Slot x) {
  double y;
  memcpy(&y, &x.word, 8);
  return y;
}
static Slot ad_real(double x) {
  return (Slot){.kind = FLOAT64, .word = (int64_t)fmBits(x)};
}
// Consume the payload even when allocation fails.
static U boxed_result(Context *ctx, Frame *f, const Site *s, Slot payload,
                      int err) {
  Header *h = allocate_fixed(f, 1);
  if (!h) {
    release(f, &payload);
    return report(ctx, s, 7, "allocation failed");
  }
  h->len = 1;
  h->fields[0] = payload;
  h->depth = depth(payload) + 1;
  h->desc->name = err ? "Err" : "Ok";
  h->tag = err;
  f->slots[s->dst] = (Slot){
      .kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 1, .word = err};
  return 0;
}
// Only AD sites use the low two bits for the tape and bit 2 for the
// owner-backed representation of Result[heap payload, String].
enum { AD_UNBOXED = 4 };
static U ad_result(Context *ctx, Frame *f, const Site *s, Slot payload,
                   int err) {
  if (!(s->imm & AD_UNBOXED)) return boxed_result(ctx, f, s, payload, err);
  assert(payload.owner);
  payload.inner = payload.kind;
  payload.kind = err ? NICHE_ERR : NICHE_OK;
  payload.word = err;
  f->slots[s->dst] = payload;
  return 0;
}
static U ad_error(Context *ctx, Frame *f, const Site *s, const char *message) {
  size_t n = strlen(message);
  Header *h = allocate(f, n, 1);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  rt_copy(f->counts, h->fields, message, n);
  return ad_result(
      ctx, f, s, (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n},
      1);
}
// Core has verified a finite tree of records, tuples and numeric leaves.
// Read through logical_field so packed arrays and compact rows work too.
static int ad_dense(Slot v) { return v.kind == ARRAY || v.kind == TENSOR; }
// Half tensors store rounded values in wide lanes. Keep tape indices intact.
static void ad_round_lane(Slot *lane, int format) {
  if (format == REAL_F32)
    lane->word = (int64_t)fmBits((double)dense_single(ad_float(*lane)));
  else if (format == REAL_F16 || format == REAL_BF16)
    lane->word = (int64_t)fmBits(round_half(ad_float(*lane), format));
}
static const char *ad_check(Slot v, const Slot *dir, size_t *count) {
  if (v.kind == FLOAT64) {
    if (++*count > 65536) return "gradient input exceeds 65536 elements";
    return isfinite(ad_float(v)) ? NULL : ad_nonfinite;
  }
  if (dir && v.u.len != dir->u.len) return "direction length mismatch";
  if (ad_dense(v) && v.u.len > 65536 - *count)
    return "gradient input exceeds 65536 elements";
  for (size_t i = 0; i < v.u.len; ++i) {
    Slot d = dir ? logical_field(*dir, i) : (Slot){0};
    const char *bad = ad_check(logical_field(v, i), dir ? &d : NULL, count);
    if (bad) return bad;
  }
  return NULL;
}

// Use fresh Slots for tracked inputs and inner gradients. Only the final
// gradient can be packed, since a packed lane has no tape index.
static int ad_rebuild(Frame *f, struct AdTape *t, Slot shape, Slot dir,
                      size_t *at, int gradient, Slot *out) {
  if (shape.kind == FLOAT64) {
    size_t k = ++*at;
    if (gradient) {
      *out = ad_real(t->mode == 3 ? ((AdHvpNode *)t->nodes)[k].second
                                  : ad_node(t, k)->adjoint);
      if (t->parent) out->inner = (U)k;
    } else {
      if (t->parent) t->base[k - t->offset - 1] = shape.inner;
      if (t->mode == 3) ((AdHvpNode *)t->nodes)[k].tangent = ad_float(dir);
      *out = ad_real(ad_float(shape));
      out->inner = (U)k;
    }
    return 1;
  }
  size_t n = shape.u.len;
  int dense = ad_dense(shape), packed = dense && gradient && !t->parent;
  int format = shape.kind == TENSOR ? tensor_format((const char *)(intptr_t)shape.word) : REAL_F64;
  int narrow = format == REAL_F32;
  Header *h = dense ? allocate(f, n, packed ? (narrow ? 4 : 8) : sizeof(Slot))
                    : allocate_fixed(f, n);
  if (!h) return 0;
  h->depth = 1;
  if (!dense) h->desc->name = display_name(shape.owner);
  if (packed) h->desc->storage = narrow ? narrow_lanes : wide_lanes;
  *out = (Slot){.kind = shape.kind, .owner = h, .ptr = h->fields,
                .word = shape.word, .u.len = n};
  for (size_t i = 0; i < n; ++i) {
    Slot item = dense && gradient ? (Slot){.kind = FLOAT64} : logical_field(shape, i);
    Slot direction = !gradient && t->mode == 3 ? logical_field(dir, i) : (Slot){0};
    Slot v;
    if (!ad_rebuild(f, t, item, direction, at, gradient, &v)) {
      release(f, out);
      return 0;
    }
    if (gradient && format != REAL_F64) {
      ad_round_lane(&v, format);
      if (!isfinite(ad_float(v))) t->error = ad_nonfinite;
    }
    if (packed) write_real(h, i, v.word);
    else h->fields[i] = v;
    if (!dense && depth(v) >= h->depth) h->depth = depth(v) + 1;
    if (!packed) ++h->len;
  }
  return 1;
}

static U ad_begin(Context *ctx, Frame *f, const Site *s) {
  Slot *base = &f->slots[s->ids[0]];
  int mode = (int)s->imm & 3;
  struct AdTape *parent = f->chunk->tape;
  size_t n = 0;
  const char *bad = parent && (parent->parent || parent->mode == 3 || mode == 3)
                        ? "differentiation is limited to second order"
                        : ad_check(*base, NULL, &n);
  Slot dir = {0};
  if (!bad && mode == 3) {
    // second_derivative is the scalar Hessian applied to the unit vector.
    dir = s->n == 2 ? ad_real(1) : f->slots[s->ids[2]];
    size_t length = 0;
    bad = ad_check(dir, base, &length);
  }
  if (bad) {
    if (parent && !parent->error) parent->error = bad;
    return ad_error(ctx, f, s, bad) ? 1 : 2;
  }
  struct AdTape *t = rt_calloc(f->counts, 1, sizeof(*t));
  if (!t) goto oom;
  f->chunk->tape = t;
  t->owner = f;
  t->parent = parent;
  // Captures keep their outer indices. Fresh leaves follow this prefix,
  // even when a capture aliases the inner parameter.
  t->offset = parent ? parent->n : 0;
  t->inputs = t->n = t->offset + n;
  t->mode = mode;
  t->capacity = t->n + 16;
  t->nodes = rt_calloc(f->counts, t->capacity, ad_stride(t));
  if (!t->nodes) goto oom;
  if (parent) {
    t->base = rt_calloc(f->counts, n + 1, sizeof(U));
    t->replay = rt_calloc(f->counts, 16, sizeof(AdReplay));
    if (!t->base || !t->replay) goto oom;
  }
  size_t at = t->offset;
  Slot point;
  if (!ad_rebuild(f, t, *base, dir, &at, 0, &point)) goto oom;
  if (base->kind == RECORD || base->kind == VARIANT) {
    t->shape = retain(f, *base);
  } else {
    t->shape = (Slot){.kind = base->kind, .word = base->word, .u.len = base->u.len};
  }
  release(f, base);
  *base = point;
  return 0;
oom:
  return report(ctx, s, 7, "allocation failed");
}

static int ad_reserve(Frame *f, struct AdTape *t, size_t count) {
  if (t->n + count < t->capacity) return 1;
  size_t cap = 2 * t->capacity + count;
  void *next = rt_realloc(f->counts, t->nodes, cap * ad_stride(t));
  if (!next) return 0;
  t->nodes = next;
  if (t->parent) {
    next = rt_realloc(f->counts, t->replay, (cap - t->inputs) * sizeof(AdReplay));
    if (!next) return 0;
    t->replay = next;
  }
  t->capacity = cap;
  return 1;
}

enum AdOrder { AD_FIRST, AD_HVP, AD_REPLAY };

// A captured input has no direction in a nested pullback. Skip its term
// even when the other input moves and the inactive partial is singular.
static double ad_term(double partial, double direction, enum AdOrder order) {
  return order == AD_REPLAY && direction == 0 ? 0 : partial * direction;
}

// Mirror autodiff.rs: first partials and their directional changes. A dead
// singular derivative is inspected only if the reverse pass reaches it.
static int ad_rule(U op, Slot a, Slot b, Slot *out, enum AdOrder order, double u,
                   double v, AdHvpNode *step) {
  // Direct HVP is strict, including when the supplied direction is zero.
  int hvp = order == AD_HVP || (order == AD_REPLAY && (u != 0 || v != 0));
  U i = a.kind == FLOAT64 ? a.inner : 0, j = b.kind == FLOAT64 ? b.inner : 0;
  double x = ad_float(a), z = ad_float(b), y = ad_float(*out);
  double p = 0, q = 0, dp = 0, dq = 0;
  switch (op) {
  // Predicates select a branch without creating a differentiable value.
  case 29:
  case 65:
  case 73:
  case 78:
    return 0;
  case 66:
    p = q = 1;
    break;
  case 67:
    p = 1;
    q = -1;
    break;
  case 68:
    p = z;
    q = x;
    if (hvp) {
      dp = v;
      dq = u;
    }
    break;
  case 69: {
    p = 1 / z;
    q = -y / z;
    if (hvp) {
      double dy = (i ? p : 0) * u + (j ? q : 0) * v;
      if (i && j)
        dp = -(v / z) / z;
      if (j)
        dq = -(dy + q * v) / z;
    }
    break;
  }
  case 71:
    p = -1;
    break;
  case 72: {
    if (!j && z == 0)
      return 0;
    if (!j && z == 1) {
      *out = a;
      return 0;
    }
    double l = j ? fmLog(x) : 0;
    p = i ? z * fmPow(x, z - 1) : 0;
    q = y * l;
    if (hvp) {
      double mixed = i && j ? fmPow(x, z - 1) * (1 + z * l) : 0;
      if (i)
        dp = ad_term(z * (z - 1) * fmPow(x, z - 2), u, order) + ad_term(mixed, v, order);
      if (j)
        dq = ad_term(mixed, u, order) + ad_term(y * l * l, v, order);
    }
    break;
  }
  case 82:
    p = x == 0 ? NAN : copysign(1, x);
    break;
  case 83:
    p = 0.5 / y;
    if (hvp)
      dp = -p * ((p * u) / y);
    break;
  case 84:
  case 85:
  case 86:
  case 87:
    return 0;
  case 88:
  case 89:
    *out = isnan(x) || (op == 88 ? z < x : z > x) ? b : a;
    return 0;
  case 90: {
    int64_t k = b.word;
    if (!k)
      return 0;
    double n = (double)k;
    if (k < 0) {
      p = n * y / x;
      if (hvp)
        dp = (n - 1) * p / x * u;
    } else if (k == 1)
      p = 1;
    else {
      p = n * fmPowi(x, k - 1);
      if (hvp)
        dp = n * (n - 1) * fmPowi(x, k - 2) * u;
    }
    break;
  }
  case 91: {
    double scale = fmax(fabs(x), fabs(z));
    double r = x / scale, w = z / scale, d = r * r + w * w;
    p = w / d / scale;
    q = -r / d / scale;
    if (hvp) {
      double mixed = i && j ? (r * r - w * w) / (d * d) / scale / scale : 0;
      dp = ad_term(2 * p * q, u, order) + ad_term(mixed, v, order);
      dq = ad_term(mixed, u, order) - ad_term(2 * p * q, v, order);
    }
    break;
  }
  case 92: {
    p = x / y;
    q = z / y;
    if (hvp) {
      double mixed = i && j ? -p * q / y : 0;
      dp = ad_term(q * q / y, u, order) + ad_term(mixed, v, order);
      dq = ad_term(mixed, u, order) + ad_term(p * p / y, v, order);
    }
    break;
  }
  case 93:
    p = fmCos(x);
    if (hvp)
      dp = -y * u;
    break;
  case 94:
    p = -fmSin(x);
    if (hvp)
      dp = -y * u;
    break;
  case 95:
    p = 1 + y * y;
    if (hvp)
      dp = 2 * y * (p * u);
    break;
  case 96:
  case 97:
    p = (op == 96 ? 1 : -1) / sqrt(1 - x * x);
    if (hvp)
      dp = x * p * p * p * u;
    break;
  case 98:
    p = 1 / (1 + x * x);
    if (hvp)
      dp = -2 * x * p * p * u;
    break;
  case 99:
    p = y;
    if (hvp)
      dp = p * u;
    break;
  case 100:
    p = 1 / x;
    if (hvp)
      dp = -(p * u) / x;
    break;
  case 101:
  case 102:
    p = 1 / (x * (op == 101 ? 2.302585092994046 : 0.6931471805599453));
    if (hvp)
      dp = -p * u / x;
    break;
  case 103:
    p = fmCosh(x);
    if (hvp)
      dp = y * u;
    break;
  case 104:
    p = fmSinh(x);
    if (hvp)
      dp = y * u;
    break;
  case 105: {
    double e = fmExp(-2 * fabs(x));
    p = 4 * e / ((1 + e) * (1 + e));
    if (hvp)
      dp = -2 * y * (p * u);
    break;
  }
  default:
    return -1;
  }
  step->node = (AdNode){.first = i, .other = j, .slope = {p, q}};
  if (order != AD_FIRST) {
    step->change[0] = dp;
    step->change[1] = dq;
    step->tangent = (i ? p : 0) * u + (j ? q : 0) * v;
    step->second = 0;
  }
  return 1;
}
static U ad_record(Context *ctx, Frame *f, const Site *s, U op, Slot a, Slot b,
                   Slot *out) {
  struct AdTape *t = f->chunk->tape;
  U i = a.kind == FLOAT64 ? a.inner : 0, j = b.kind == FLOAT64 ? b.inner : 0;
  if (!t || t->error || (!i && !j))
    return 0;
  double y = ad_float(*out);
  const int hvp = t->mode == 3;
  double u = 0, v = 0;
  if (hvp) {
    const AdHvpNode *nodes = t->nodes;
    u = nodes[i].tangent;
    v = nodes[j].tangent;
  }
  AdHvpNode step = {0};
  int recorded = ad_rule(op, a, b, out, hvp ? AD_HVP : AD_FIRST, u, v, &step);
  if (recorded <= 0) {
    if (recorded < 0) t->error = ad_unsupported;
    return 0;
  }
  if (!isfinite(y)) {
    t->error = ad_nonfinite;
    return 0;
  }
  if (t->n - t->inputs >= 262144) {
    t->error = ad_limit;
    return 0;
  }
  if (!ad_reserve(f, t, 1)) return report(ctx, s, 7, "allocation failed");
  out->inner = (U)++t->n;
  if (t->parent)
    t->replay[t->n - t->inputs] = (AdReplay){op, ad_float(a), y, b.word};
  if (hvp || t->parent) ((AdHvpNode *)t->nodes)[t->n] = step;
  else ((AdNode *)t->nodes)[t->n] = step.node;
  return 0;
}

static const char *ad_reverse(struct AdTape *t, int second, double seed);

static size_t ad_outputs(const struct AdTape *t) {
  return t->inputs - t->offset + (t->mode == 2);
}

// Replay numerical rules, never user code. The child's parameter and the
// captured prefix have distinct tangents but may contribute to the same
// parent. The optional value result seeds the ordinary gradient term.
static const char *ad_pullback(struct AdTape *t) {
  struct AdTape *parent = t->parent;
  AdHvpNode *nodes = t->nodes;
  int live = 0;
  for (size_t i = t->offset + 1; i <= t->offset + ad_outputs(t); ++i)
    live |= ad_node(parent, i)->reachable;
  if (!live) return NULL;
  memset(nodes, 0, (t->inputs + 1) * sizeof(*nodes));
  for (size_t i = t->offset + 1; i <= t->inputs; ++i)
    nodes[i].tangent = ad_node(parent, i)->adjoint;
  for (size_t i = t->inputs + 1; i <= t->n; ++i) {
    AdReplay r = t->replay[i - t->inputs];
    Slot a = ad_real(r.x), b = {.kind = FLOAT64, .word = r.b}, y = ad_real(r.y);
    a.inner = nodes[i].node.first;
    b.inner = nodes[i].node.other;
    ad_rule(r.op, a, b, &y, AD_REPLAY, nodes[a.inner].tangent,
            nodes[b.inner].tangent, &nodes[i]);
  }
  double seed = t->mode == 2 ? ad_node(parent, t->inputs + 1)->adjoint : 0;
  const char *bad = ad_reverse(t, 1, seed);
  if (bad) return bad;
  for (size_t i = 1; i <= t->inputs; ++i) {
    size_t k = i <= t->offset ? i : t->base[i - t->offset - 1];
    if (!k || !nodes[i].node.reachable) continue;
    AdNode *n = ad_node(parent, k);
    n->reachable = 1;
    n->adjoint += nodes[i].second;
    if (!isfinite(n->adjoint)) return ad_nonfinite;
  }
  return NULL;
}

#ifdef SHIKI_AD_PRODUCT
// Match Product::pullback: finish each F64 dot before accumulating it into
// a possibly shared parent. A reachable zero still propagates singularities.
static const char *ad_product_reverse(struct AdTape *t, const AdProduct *p) {
  const AdLane *right = p->lanes + p->rows * p->inner;
  const AdNode *g = ad_node(t, p->end + 1 - p->rows * p->cols);
  for (size_t i = 0; i < p->rows; ++i) {
    const AdNode *row = g + i * p->cols;
    size_t j = 0;
    while (j < p->cols && !row[j].reachable) ++j;
    if (j == p->cols) continue;
    for (size_t k = 0; k < p->inner; ++k) {
      U id = p->lanes[i * p->inner + k].parent;
      if (!id) continue;
      double delta = 0;
      for (size_t col = j; col < p->cols; ++col)
        if (row[col].reachable)
          delta += row[col].adjoint * right[col * p->inner + k].value;
      AdNode *a = ad_node(t, id);
      a->reachable = 1;
      a->adjoint += delta;
      if (!isfinite(a->adjoint)) return ad_nonfinite;
    }
  }
  for (size_t j = 0; j < p->cols; ++j) {
    size_t i = 0;
    while (i < p->rows && !g[i * p->cols + j].reachable) ++i;
    if (i == p->rows) continue;
    for (size_t k = 0; k < p->inner; ++k) {
      U id = right[j * p->inner + k].parent;
      if (!id) continue;
      double delta = 0;
      for (size_t row = i; row < p->rows; ++row) {
        const AdNode *x = g + row * p->cols + j;
        if (x->reachable)
          delta += p->lanes[row * p->inner + k].value * x->adjoint;
      }
      AdNode *b = ad_node(t, id);
      b->reachable = 1;
      b->adjoint += delta;
      if (!isfinite(b->adjoint)) return ad_nonfinite;
    }
  }
  return NULL;
}
#endif

static const char *ad_reverse(struct AdTape *t, int second, double seed) {
  AdHvpNode *hvp = second ? t->nodes : NULL;
  if (!t->root) return NULL;
  ad_node(t, t->root)->reachable = 1;
  ad_node(t, t->root)->adjoint = 1;
  if (hvp) hvp[t->root].second = seed;
  struct AdTape *child = t->children;
#ifdef SHIKI_AD_PRODUCT
  AdProduct *product = t->products;
#endif
  for (size_t k = t->n; k > t->inputs; k--) {
#ifdef SHIKI_AD_PRODUCT
    if (product && k == product->end) {
      const char *bad = ad_product_reverse(t, product);
      if (bad) return bad;
      k -= product->rows * product->cols - 1;
      product = product->next;
      continue;
    }
#endif
    if (child && k == child->offset + ad_outputs(child)) {
      const char *bad = ad_pullback(child);
      if (bad) return bad;
      k = child->offset + 1;
      child = child->next;
      continue;
    }
    AdNode *n = ad_node(t, k);
    if (!n->reachable)
      continue;
    for (int e = 0; e < 2; e++) {
      U parent = e ? n->other : n->first;
      if (!parent)
        continue;
      AdNode *a = ad_node(t, parent);
      if (!isfinite(n->slope[e]))
        return "undefined or non-finite local derivative";
      a->reachable = 1;
      if (hvp)
        hvp[parent].second +=
            hvp[k].second * n->slope[e] + n->adjoint * hvp[k].change[e];
      a->adjoint += n->adjoint * n->slope[e];
      if (!isfinite(a->adjoint) || (hvp && !isfinite(hvp[parent].second)))
        return ad_nonfinite;
    }
  }
  return NULL;
}

static U ad_end(Context *ctx, Frame *f, const Site *s) {
  struct AdTape *t = f->chunk->tape, *parent = t->parent;
  Slot root = f->slots[s->ids[0]];
  t->root = root.inner;
  const char *bad = !isfinite(ad_float(root)) ? ad_nonfinite : t->error;
  if (!bad) bad = ad_reverse(t, t->mode == 3, 0);
  size_t count = ad_outputs(t);
  if (!bad && parent && count) {
    if (parent->n - parent->inputs + count > 262144 ||
        parent->saved + t->n > 1048576) bad = ad_limit;
    else if (!ad_reserve(f, parent, count)) goto oom;
  }
  if (bad) goto error;
  Slot grad;
  size_t at = t->offset;
  if (!ad_rebuild(f, t, t->shape, (Slot){0}, &at, 1, &grad)) goto oom;
  if (t->error) {
    release(f, &grad);
    bad = t->error;
    goto error;
  }
  if (t->mode == 2) {
    Header *h = allocate_fixed(f, 2);
    if (!h) {
      release(f, &grad);
      goto oom;
    }
    h->depth = 1 + depth(grad);
    h->len = 2;
    h->desc->name = "";
    root.inner = parent ? (U)t->inputs + 1 : 0;
    h->fields[0] = root;
    h->fields[1] = grad;
    grad = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 2};
  }
  if (parent && count) {
    // The outer frame now owns the child, including on a later trap.
    memset(ad_node(parent, parent->n + 1), 0, count * sizeof(AdNode));
    parent->n += count;
    parent->saved += t->n;
    t->next = parent->children;
    parent->children = t;
    f->chunk->tape = parent;
    if (t->shape.owner) release(f, &t->shape);
    t->owner = NULL;
  }
  return ad_result(ctx, f, s, grad, 0);
error:
  if (parent && !parent->error) parent->error = bad;
  return ad_error(ctx, f, s, bad);
oom:
  return report(ctx, s, 7, "allocation failed");
}
#endif

// The handler that visible evidence has for an operation, or NULL.
static const Slot *effect_clause(const Evidence *h, U operation) {
  if (h->busy) return NULL;
  size_t i = (U)(operation - h->operation);
  if (h->handler) return i ? NULL : h->handler;
  const GroupEvidence *g = (const GroupEvidence *)h;
  return i < g->count ? &g->slots[g->clauses[i]] : NULL;
}

// Prepare a normal indirect call. Keep unrelated operations visible while
// forwarding, even when the selected binding is below another handler.
// Action 2 always runs before the caller takes its success or unwind edge.
// Action 3 installs a group: `e` is a GroupEvidence, `s->imm` is its first
// operation, and `s->ids` has the body and then one clause for each operation.
// Action 4 stores an Int and calls nothing: 1 if the innermost visible
// evidence has a clause for `s->imm`, 2 if it has one for the operation after
// it, and 0 if there is no such evidence. It has no `e`.
U shiki_rt_effect(Context *ctx, Frame *f, const Site *s, Evidence *e, U action) {
  Evidence **head = &f->chunk->effects;
  Slot *callee = &f->slots[s->dst];
  if (action == 2) {
    if (e->masked) e->masked->busy = 0;
    else {
      assert(*head == e);
      *head = e->next;
    }
    *e = (Evidence){0};
    memset(callee, 0, sizeof(*callee));
    return 0;
  }
  assert(!callee->owner);
  if (action == 4) {
    int64_t route = 0;
    for (const Evidence *h = *head; h && !route; h = h->next)
      route = effect_clause(h, (U)s->imm) ? 1 : effect_clause(h, (U)s->imm + 1) ? 2 : 0;
    *callee = (Slot){.kind = INTEGER, .word = route};
    return 0;
  }
  if (action == 0) {
    *e = (Evidence){*head, NULL, &f->slots[s->ids[1]], (U)s->imm, 0};
    *head = e;
    *callee = f->slots[s->ids[0]];
  } else if (action == 3) {
    *(GroupEvidence *)e = (GroupEvidence){
        {*head, NULL, NULL, (U)s->imm, 0}, f->slots, s->ids + 1, s->n - 1};
    *head = e;
    *callee = f->slots[s->ids[0]];
  } else {
    Evidence *h = *head;
    const Slot *clause = NULL;
    while (h && !(clause = effect_clause(h, (U)s->imm))) h = h->next;
    if (!h) return report(ctx, s, 11, (const char *)(s->ids + s->n));
    h->busy = 1;
    e->masked = h;
    *callee = *clause;
  }
  callee->borrowed = 1;
  return 0;
}

static Frame *frame_begin(Context *ctx, Frame *parent, const Site *call,
                          Counts *counts, const Site *params, Chunk *chunk) {
  size_t n = (size_t)params->imm;
  if (n > (SIZE_MAX - sizeof(Chunk) - sizeof(Frame)) / sizeof(Slot))
    goto oom;
  size_t bytes = sizeof(Frame) + n * sizeof(Slot);
  int fresh_chunk = 0;
  if (!chunk || bytes > chunk->capacity - chunk->used) {
    Chunk *next = chunk ? chunk->next : NULL;
    if (!next || next->capacity < bytes) {
      size_t cap = bytes < 256 * 1024 ? 256 * 1024 : bytes;
      Chunk *fresh = rt_malloc(counts, sizeof(Chunk) + cap);
      if (!fresh)
        goto oom;
      // Only a popped successor may be replaced by a wider segment.
      assert(!next || !next->used);
      fresh->next = next ? next->next : NULL;
      fresh->capacity = cap;
      fresh->used = 0;
      free(next);
      if (chunk)
        chunk->next = fresh;
      fresh_chunk = 1;
      next = fresh;
    }
    next->tape = chunk ? chunk->tape : NULL;
    // A reused segment must inherit the current dynamic scope anew.
    next->effects = chunk ? chunk->effects : NULL;
    chunk = next;
  }
  Frame *f = (Frame *)((char *)chunk->data + chunk->used);
  if (counts) {
    ++counts->frame_count;
    if (fresh_chunk) ++counts->chunk_count;
    else ++counts->chunk_reuse_count;
    counts->frame_init_bytes += n * sizeof(Slot);
  }
  chunk->used += bytes;
  memset(f->slots, 0, n * sizeof(Slot));
  if (!parent) cache_begin();
  f->parent = parent;
  f->chunk = chunk;
  f->counts = counts;
  f->n = n;
  for (U i = 0; i < params->n; i++) {
    Slot v = parent->slots[call->ids[i]];
    if (!i && v.kind == DYN && call->imm == 2)
      v = v.owner->fields[0];
    // Caller: 0 retain, 1 move, 2 pinned Borrow. Callee: 1 entry borrow.
    // Alias without a reference only when both sides agree (ADR 0287).
    const unsigned char *moves = (const unsigned char *)(call->ids + call->n);
    const unsigned char *borrows = (const unsigned char *)(params->ids + params->n);
    if (moves[i] == 1) {
      f->slots[params->ids[i]] = v;
      memset(&parent->slots[call->ids[i]], 0, sizeof(Slot));
    } else if (moves[i] == 2 && borrows[i]) {
      v.borrowed = 1;
      f->slots[params->ids[i]] = v;
    } else
      f->slots[params->ids[i]] = retain(f, v);
  }
  return f;
oom:
  report(ctx, params, 7, "allocation failed");
  return NULL;
}
Frame *shiki_rt_frame(Context *ctx, Frame *parent, const Site *call,
                      Counts *counts, const Site *params) {
  return frame_begin(ctx, parent, call, counts, params, parent ? parent->chunk : NULL);
}
#if defined(SHIKI_MAIN_RESULT) || defined(SHIKI_MAIN_OPTION)
static void check_main_result(Counts *counts, Slot v);
#endif
static void frame_finish(Frame *f, Frame *parent, const Site *call, int64_t *out,
                         U id, U move_result, Chunk **cache) {
  ad_leave(f);
  Chunk *chunk = f->chunk;
  size_t bytes = sizeof(Frame) + f->n * sizeof(Slot);
  assert(parent == f->parent && (!chunk->next || !chunk->next->used));
  assert((char *)f + bytes == (char *)chunk->data + chunk->used);
  if (id != UINT32_MAX) {
    Slot v = f->slots[id];
    if (parent)
      parent->slots[call->dst] = move_result ? take(&f->slots[id]) : retain(f, v);
    else if (out) {
      *out = v.word;
#if defined(SHIKI_MAIN_RESULT) || defined(SHIKI_MAIN_OPTION)
      check_main_result(f->counts, v);
#endif
    }
  }
  for (size_t i = f->n; i; --i)
    if (f->slots[i - 1].owner) release(f, &f->slots[i - 1]);
  chunk->used -= bytes;
  // A cached spill chunk must not point into a popped dynamic scope.
  if (!chunk->used) {
    chunk->tape = NULL;
    chunk->effects = NULL;
  }
  if (!parent) {
    cache_end();
    if (cache) {
      assert(!chunk->used);
      *cache = chunk;
      chunk = chunk->next;
      (*cache)->next = NULL;
    }
    while (chunk) {
      Chunk *next = chunk->next;
      free(chunk);
      chunk = next;
    }
  }
}
void shiki_rt_finish(Frame *f, Frame *parent, const Site *call, int64_t *out,
                     U id, U move_result) {
  frame_finish(f, parent, call, out, id, move_result, NULL);
}
// An edge on which the storage of dying owners becomes reuse tokens (#617).
// ids = [sources..., destinations..., dead..., (slot, fields)..., pairs].
// An owner that projects this edge's payload comes last. Its fields move out
// of it. Nothing here can fail.
static U reuse_edge(Frame *f, const Site *s, size_t payload) {
  size_t n = (size_t)s->imm, pairs = s->ids[s->n - 1], end = s->n - 1 - 2 * pairs;
  const U *token = s->ids + end;
  const unsigned char *moves = (const unsigned char *)(s->ids + s->n);
  Slot *r = f->slots, *tmp = r + f->n - n;
  int moved = payload && token[2 * (pairs - 1)] == s->ids[0];
  for (size_t i = moved ? payload : 0; i < n; i++) {
    Slot v = r[s->ids[i]];
    tmp[i] = moves[i] ? v : retain(f, i < payload ? project(v, i) : v);
  }
  for (size_t i = payload; i < n; i++)
    if (moves[i]) memset(&r[s->ids[i]], 0, sizeof(Slot));
  for (size_t i = n * 2; i < end; i++)
    if (r[s->ids[i]].owner) release(f, &r[s->ids[i]]);
  for (size_t i = 0; i < pairs - (size_t)moved; i++)
    detach(f, &r[token[2 * i]], token[2 * i + 1]);
  if (moved) {
    Slot *v = &r[s->ids[0]];
    // The target trusts the size in the token, so it must match the payload.
    int exact = token[2 * pairs - 1] == payload;
    if (claim(f, v, exact ? payload : SIZE_MAX)) {
      for (size_t i = 0; i < payload; i++)
        tmp[i] = storage(v->owner) == TYPED ? project(*v, i) : take(&v->owner->fields[i]);
      spend(v);
    } else {
      for (size_t i = 0; i < payload; i++) tmp[i] = retain(f, project(*v, i));
      release(f, v);
    }
  }
  for (size_t i = 0; i < n; i++) {
    Slot *dest = &r[s->ids[n + i]];
    if (dest->owner) release(f, dest);
    *dest = take(&tmp[i]);
  }
  return 0;
}
// Stage all parameters before dropping anything, including switch payloads.
// ids = [sources..., destinations..., dead registers...].
// The value that one edge carries. 0 retains, 1 moves, 2 moves the payload of
// a dying niche and 3 borrows it. The source of a move is empty afterwards.
// Move 4 is an owned sparse projection. Original field indices follow
// the n move bytes (possibly unaligned). Never steal a niche from this path.
static RT_INLINE Slot edge_value(Frame *f, Slot *src, const unsigned char *moves,
                                 size_t n, int payload, size_t i) {
  int move = moves[i];
  if (move == 4) {
    U field;
    memcpy(&field, moves + n + i * sizeof(U), sizeof field);
    return retain(f, project(*src, field));
  }
  if (move == 1) return take(src);
  if (!payload) return retain(f, *src);
  // A last-use niche projection can transfer its owner's reference.
  // A borrowed source or a boxed representation needs promotion.
  int niche = src->kind == NICHE_OPT || is_niche(src->kind);
  Slot child = src->kind == NICHE_OPT
                   ? (Slot){.word = src->word, .kind = src->inner, .owner = src->owner,
                            .ptr = src->ptr, .u.len = src->u.len}
                   : project(*src, i);
  // A single-predecessor key chain has a separate, dominating pin.
  if (move == 3 && src->borrowed) return borrow_slot(child);
  if (move && niche && !src->borrowed) {
    memset(src, 0, sizeof(*src));
    return child;
  }
  return retain(f, child);
}
RT_HOT U shiki_rt_edge(Frame *f, const Site *s) {
  size_t n = (size_t)s->imm, payload = s->dst;
  if (payload & REUSE_EDGE) return reuse_edge(f, s, payload & ~(size_t)REUSE_EDGE);
  Slot *slots = f->slots;
  // Most edges only drop the registers that die on them.
  if (!n) {
    for (size_t i = 0; i < s->n; i++)
      if (slots[s->ids[i]].owner) release(f, &slots[s->ids[i]]);
    return 0;
  }
  const unsigned char *moves = (const unsigned char *)(s->ids + s->n);
  // A single value can be staged locally, even on a self-edge.
  if (n == 1) {
    Slot v = edge_value(f, &slots[s->ids[0]], moves, n, payload != 0, 0);
    for (size_t i = 2; i < s->n; i++)
      if (slots[s->ids[i]].owner) release(f, &slots[s->ids[i]]);
    Slot *dest = &slots[s->ids[1]];
    if (dest->owner) release(f, dest);
    *dest = v;
    return 0;
  }
  Slot *tmp = slots + f->n - n;
  for (size_t i = 0; i < n; i++) {
    // Two inputs can name one source, so empty the moved ones afterwards.
    Slot *src = &slots[s->ids[i]];
    tmp[i] = moves[i] == 1 ? *src : edge_value(f, src, moves, n, i < payload, i);
  }
  for (size_t i = 0; i < n; i++) {
    if (moves[i] == 1)
      memset(&slots[s->ids[i]], 0, sizeof(Slot));
  }
  for (size_t i = n * 2; i < s->n; i++)
    if (slots[s->ids[i]].owner) release(f, &slots[s->ids[i]]);
  for (size_t i = 0; i < n; i++) {
    Slot *dest = &slots[s->ids[n + i]];
    if (dest->owner) release(f, dest);
    *dest = tmp[i];
    memset(tmp + i, 0, sizeof(Slot));
  }
  return 0;
}
// Issue #611. Projections whose Slot address CLIF computed from a verified
// type: same reads, retain and release as operations 11 and 15 below, without
// a Site or a failure. src may point into the payload that drop releases.
void shiki_rt_project(Frame *f, Slot *out, const Slot *src, Slot *drop) {
  // A record that nobody else can see gives its child away as it dies.
  if (f && drop && src->owner && fixed_slots(drop) && sole(drop)) {
    *out = vacate((Slot *)src);
    release(f, drop);
    return;
  }
  // A null frame requests a read under a static parent pin.
  *out = f ? retain(f, *src) : borrow_slot(*src);
  if (drop) release(f, drop);
}
// Operation 259 for a record whose last field CLIF has moved out (#1245).
void shiki_rt_detach(Frame *f, Slot *src, U n) { detach(f, src, n); }
// CLIF checked the index against the view length, including for packed
// arrays. The address is relative to that view, not the owner's first row.
void shiki_rt_index(Frame *f, Slot *out, const Slot *src, size_t i) {
  Slot item = logical_field(*src, i);
  *out = f ? retain(f, item) : borrow_slot(item);
}
// Operation 42 on two String slots.
int64_t shiki_rt_text_eq(const Slot *a, const Slot *b) {
  return a->u.len == b->u.len && (!a->u.len || !memcmp(a->ptr, b->ptr, a->u.len));
}
int64_t shiki_rt_word(Frame *f, U id, U method) {
  Slot v = f->slots[id];
  /* The owner is optional even for Some. */
  if (method == UINT32_MAX - 1)
    return v.inner != 0;
  if (method != UINT32_MAX)
    return ((const U *)display_name(v.owner))[method];
  return v.word;
}
const int64_t *shiki_rt_seq(Frame *f, U id, size_t *len, size_t *stride) {
  Slot v = f->slots[id];
  // The speculative word-at-a-time sum must fall back to normal indexing.
  *stride = lane_width(v);
  *len = *stride < sizeof(int64_t) ? 0 : v.u.len;
  if (!*len) return NULL;
  return (const int64_t *)v.ptr;
}
void shiki_rt_set_int(Frame *f, U id, int64_t word) {
  Slot zero = {0};
  f->slots[id] = zero;
  f->slots[id].kind = INTEGER;
  f->slots[id].word = word;
}

// A tensor slot borrows the immutable shape descriptor from its code site.
// The owner and window are exactly those of its row-major Array[F64].
static size_t tensor_axes(const char *name, size_t axes[8]) {
  size_t rank = 0;
  while ((name = strchr(name, ',')) != NULL && rank < 8)
    axes[rank++] = (size_t)strtoull(++name, NULL, 10);
  return rank;
}
enum {
  TENSOR_DATA, TENSOR_SHAPE, TENSOR_SUM, TENSOR_MEAN, TENSOR_MAX, TENSOR_ITEM,
  TENSOR_FROM_ARRAY, TENSOR_RESHAPE, TENSOR_STOP_GRADIENT, TENSOR_ZEROS,
  TENSOR_ONES, TENSOR_FILLED, TENSOR_TRANSPOSE, TENSOR_MATMUL, TENSOR_ADD,
  TENSOR_SUB, TENSOR_MUL, TENSOR_DIV, TENSOR_NEG, TENSOR_RELU, TENSOR_SQRT,
  TENSOR_BIAS, TENSOR_EXP, TENSOR_LOG, TENSOR_TANH, TENSOR_OTHER
};
static int tensor_trace_enabled(void) {
  static int enabled = -1;
#if defined(__GNUC__) || defined(__clang__)
  int value = __atomic_load_n(&enabled, __ATOMIC_ACQUIRE);
  if (value < 0) {
    value = getenv("SHIKI_TENSOR_TRACE") != NULL;
    __atomic_store_n(&enabled, value, __ATOMIC_RELEASE);
  }
  return value;
#else
  if (enabled < 0) enabled = getenv("SHIKI_TENSOR_TRACE") != NULL;
  return enabled;
#endif
}
// The Site stores the operation name once. Resolve it before any element
// loop so the inner loops contain no string comparisons.
static U tensor_opcode(const char *op) {
  switch (op[0]) {
  case 'a': return !strcmp(op, "add") ? TENSOR_ADD :
                   !strcmp(op, "add_bias") ? TENSOR_BIAS : TENSOR_OTHER;
  case 'e': return !strcmp(op, "exp") ? TENSOR_EXP : TENSOR_OTHER;
  case 'l': return !strcmp(op, "log") ? TENSOR_LOG : TENSOR_OTHER;
  case 'd': return !strcmp(op, "data") ? TENSOR_DATA :
                   !strcmp(op, "div") ? TENSOR_DIV : TENSOR_OTHER;
  case 'f': return !strcmp(op, "filled") ? TENSOR_FILLED :
                   !strcmp(op, "from_array") ? TENSOR_FROM_ARRAY : TENSOR_OTHER;
  case 'i': return !strcmp(op, "item") ? TENSOR_ITEM : TENSOR_OTHER;
  case 'm': return !strcmp(op, "max") ? TENSOR_MAX :
                   !strcmp(op, "mean") ? TENSOR_MEAN :
                   !strcmp(op, "matmul") ? TENSOR_MATMUL :
                   !strcmp(op, "mul") ? TENSOR_MUL : TENSOR_OTHER;
  case 'n': return !strcmp(op, "neg") ? TENSOR_NEG : TENSOR_OTHER;
  case 'o': return !strcmp(op, "ones") ? TENSOR_ONES : TENSOR_OTHER;
  case 'r': return !strcmp(op, "relu") ? TENSOR_RELU :
                   !strcmp(op, "reshape") ? TENSOR_RESHAPE : TENSOR_OTHER;
  case 's': return !strcmp(op, "sum") ? TENSOR_SUM :
                   !strcmp(op, "sub") ? TENSOR_SUB :
                   !strcmp(op, "sqrt") ? TENSOR_SQRT :
                   !strcmp(op, "shape") ? TENSOR_SHAPE :
                   !strcmp(op, "stop_gradient") ? TENSOR_STOP_GRADIENT : TENSOR_OTHER;
  case 't': return !strcmp(op, "transpose") ? TENSOR_TRANSPOSE :
                   !strcmp(op, "tanh") ? TENSOR_TANH : TENSOR_OTHER;
  case 'z': return !strcmp(op, "zeros") ? TENSOR_ZEROS : TENSOR_OTHER;
  default: return TENSOR_OTHER;
  }
}
// Elementwise lanes of one chunk. x and y are contiguous (scalars were
// broadcast), so each case is one loop over independent lanes. Results keep
// the hardware NaN until conversion to the result dtype.
static void tensor_lanes(Counts *counts, U kind, double *DENSE_RESTRICT out, const double *x,
                         const double *y, size_t n) {
  switch (kind) {
  case TENSOR_ADD: dense_add(out, x, y, n); break;
  case TENSOR_SUB: for (size_t i = 0; i < n; ++i) out[i] = x[i] - y[i]; break;
  case TENSOR_MUL: dense_mul(out, x, y, n); break;
  case TENSOR_DIV: for (size_t i = 0; i < n; ++i) out[i] = x[i] / y[i]; break;
  case TENSOR_NEG: for (size_t i = 0; i < n; ++i) out[i] = -x[i]; break;
  case TENSOR_RELU:
    // Preserve NaN and map both zeros to +0, including under MSVC optimization.
    for (size_t i = 0; i < n; ++i) out[i] = x[i] > 0 || x[i] != x[i] ? x[i] : 0;
    break;
  case TENSOR_SQRT: dense_sqrt(out, x, n); break;
  default: rt_copy(counts, out, x, n * sizeof *out); break;
  }
}
#ifndef SHIKI_COMPILER_NUMBERS
// Tensor elements are ordinary F64 Slots while recording. Views preserve
// their indices, and all arithmetic shares the scalar reverse and HVP rules.
static U ad_math(Context *ctx, Frame *f, const Site *s, U op, Slot a, Slot b,
                 Slot *out) {
  *out = (Slot){.kind = FLOAT64,
                .word = rt_number(f->counts, op, a.word, b.word, 0, NULL, 0)};
  return ad_record(ctx, f, s, op, a, b, out);
}

static U ad_reduce(Context *ctx, Frame *f, const Site *s, U kind, Slot a,
                   Slot *out) {
  Slot sum = ad_real(-0.0);
  size_t count = a.u.len;
  if (kind == TENSOR_MAX) {
    double peak = -INFINITY;
    size_t ties = 0;
    for (size_t i = 0; i < count; ++i) {
      double x = ad_float(logical_field(a, i));
      if (x > peak) ties = 0;
      if (x >= peak) { peak = x; ++ties; } // Last equal lane sets the zero sign.
    }
    // Average the derivative of tied maxima without summing their primals.
    sum = ad_real(peak);
    for (size_t i = 0; i < count; ++i) {
      Slot x = logical_field(a, i);
      if (ad_float(x) != peak) continue;
      Slot weight = ad_real(peak), next = sum;
      if (ad_record(ctx, f, s, 69, x, ad_real((double)ties), &weight) ||
          ad_record(ctx, f, s, 66, sum, weight, &next)) return 1;
      sum = next;
    }
  } else {
    for (size_t i = 0; i < count; ++i)
      if (ad_math(ctx, f, s, 66, sum, logical_field(a, i), &sum)) return 1;
    if (kind == TENSOR_MEAN &&
        ad_math(ctx, f, s, 69, sum, ad_real((double)count), &sum)) return 1;
  }
  *out = sum;
  return 0;
}

#ifdef SHIKI_AD_PRODUCT
// A fully tracked operand makes every output active. Leave partially
// tracked products, nested differentiation and HVP on the scalar path.
static int ad_all_tracked(Slot a) {
  if (real_storage(a)) return 0;
  for (size_t i = 0; i < a.u.len; ++i)
    if (!logical_field(a, i).inner) return 0;
  return 1;
}

static U ad_product(Context *ctx, Frame *f, const Site *s, const char *name,
                    size_t rows, size_t inner, size_t cols, Slot a, Slot b,
                    Slot *out) {
  struct AdTape *t = f->chunk->tape;
  size_t count = rows * cols, saved = a.u.len + b.u.len;
  if (!ad_reserve(f, t, count)) return report(ctx, s, 7, "allocation failed");
  AdProduct *p = rt_malloc(f->counts, sizeof(*p) + saved * sizeof(AdLane));
  if (!p) return report(ctx, s, 7, "allocation failed");
  Header *h = allocate(f, count, sizeof(Slot));
  if (!h) {
    free(p);
    return report(ctx, s, 7, "allocation failed");
  }
  memset(ad_node(t, t->n + 1), 0, count * sizeof(AdNode));
  t->n += count;
  t->saved += saved;
  *p = (AdProduct){t->products, t->n, rows, inner, cols};
  t->products = p;
  int format = tensor_format(name);
  // Pack B transposed so forward dots walk two contiguous vectors.
  AdLane *right = p->lanes + a.u.len;
  for (size_t i = 0; i < a.u.len; ++i) {
    Slot x = logical_field(a, i);
    p->lanes[i] = (AdLane){ad_float(x), x.inner};
  }
  for (size_t i = 0; i < b.u.len; ++i) {
    Slot x = logical_field(b, i);
    right[(i % cols) * inner + i / cols] = (AdLane){ad_float(x), x.inner};
  }
  for (size_t i = 0; i < count; ++i) {
    const AdLane *row = p->lanes + (i / cols) * inner;
    const AdLane *col = right + (i % cols) * inner;
    double value = 0;
    for (size_t k = 0; k < inner; ++k)
      value += row[k].value * col[k].value;
    Slot z = ad_real(value);
    ad_round_lane(&z, format);
    if (!isfinite(ad_float(z))) t->error = ad_nonfinite;
    z.inner = (U)(p->end - count + 1 + i);
    h->fields[i] = z;
  }
  h->depth = 1;
  h->len = count;
  *out = (Slot){.kind = TENSOR, .word = (intptr_t)name, .owner = h,
                .ptr = h->fields, .u.len = count};
  return 0;
}

#endif

static U ad_tensor(Context *ctx, Frame *f, const Site *s, U kind,
                   const char *name, size_t count, size_t cols,
                   Slot a, Slot b, Slot *out) {
  size_t axes[8] = {0};
  if (kind == TENSOR_MATMUL || kind == TENSOR_TRANSPOSE)
    tensor_axes((const char *)(intptr_t)a.word, axes);
  int format = tensor_format(name);
#ifdef SHIKI_AD_PRODUCT
  struct AdTape *t = f->chunk->tape;
  if (kind == TENSOR_MATMUL && t && !t->parent && t->mode != 3 && !t->error &&
      count && axes[1] && (ad_all_tracked(a) || ad_all_tracked(b))) {
    if (t->n - t->inputs + count <= 262144 &&
        t->saved + a.u.len + b.u.len <= 1048576)
      return ad_product(ctx, f, s, name, axes[0], axes[1], cols, a, b, out);
    // Still compute the primal, but never resume recording on this tape.
    t->error = ad_limit;
  }
#endif
  int narrow = format == REAL_F32, packed = !f->chunk->tape;
  int tracked = 0, nonfinite = 0;
  Header *h = allocate(f, count, packed ? (narrow ? 4 : 8) : sizeof(Slot));
  if (!h) return report(ctx, s, 7, "allocation failed");
  h->depth = 1;
  if (packed) h->desc->storage = narrow ? narrow_lanes : wide_lanes;
  // The reverse pass visits lanes in ascending order. This matters for
  // repeated inputs and broadcasts, where contributions can cancel.
  for (size_t i = count; i-- > 0;) {
    Slot x = a, y = b, z;
    if (kind == TENSOR_MATMUL) {
      z = ad_real(0);
      for (size_t j = 0; j < axes[1]; ++j) {
        Slot l = logical_field(a, i / cols * axes[1] + j);
        Slot r = logical_field(b, j * cols + i % cols);
        tracked |= l.inner || r.inner;
        Slot product;
        if (ad_math(ctx, f, s, 68, l, r, &product) ||
            ad_math(ctx, f, s, 66, z, product, &z)) goto failed;
      }
    } else if (kind == TENSOR_TRANSPOSE) {
      z = logical_field(a, (i % axes[0]) * axes[1] + i / axes[0]);
      tracked |= z.inner != 0;
    } else {
      if (ad_dense(a)) x = logical_field(a, i);
      if (ad_dense(b)) y = logical_field(b, kind == TENSOR_BIAS ? i % cols : i);
      tracked |= x.inner || y.inner;
      U op = 0;
      z = x;
      switch (kind) {
      case TENSOR_ADD: case TENSOR_BIAS: op = 66; break;
      case TENSOR_SUB: op = 67; break;
      case TENSOR_MUL: op = 68; break;
      case TENSOR_DIV: op = 69; break;
      case TENSOR_NEG: op = 71; break;
      case TENSOR_SQRT: op = 83; break;
      case TENSOR_EXP: op = 99; break;
      case TENSOR_LOG: op = 100; break;
      case TENSOR_TANH: op = 105; break;
      case TENSOR_RELU: if (ad_float(x) <= 0) z = ad_real(0); break;
      case TENSOR_STOP_GRADIENT: z.inner = 0; break;
      default: break; // filled or from_array
      }
      if (op && ad_math(ctx, f, s, op, x, y, &z)) goto failed;
    }
    ad_round_lane(&z, format);
    if (packed) write_real(h, i, z.word);
    else {
      h->fields[i] = z;
      nonfinite |= !isfinite(ad_float(z));
    }
  }
  // Tracking applies to the whole tensor. A different lane can overflow,
  // including during the final conversion to F32.
  if (!packed && tracked && nonfinite && !f->chunk->tape->error)
    f->chunk->tape->error = ad_nonfinite;
  if (!packed) h->len = count;
  *out = (Slot){.kind = TENSOR, .word = (intptr_t)name, .owner = h,
                .ptr = h->fields, .u.len = count};
  return 0;
failed:
  release(f, &(Slot){.owner = h});
  return 1;
}
#endif

static U tensor_kernel(Context *ctx, Frame *f, const Site *s, const char *op,
                       Slot *out, Slot a, Slot b) {
  U kind = tensor_opcode(op);
  if (tensor_trace_enabled()) fprintf(stderr, "tensor op=%s\n", op);
  if (kind == TENSOR_DATA) {
    *out = retain(f, a);
    out->kind = ARRAY;
    out->word = 0;
    return 0;
  }
  if (kind == TENSOR_SHAPE) {
    size_t axes[8] = {0};
    size_t rank = a.kind == TENSOR ? tensor_axes((const char *)(intptr_t)a.word, axes) : 0;
    Header *h = allocate(f, rank, sizeof(Slot));
    if (!h) goto oom;
    h->depth = 1;
    h->len = rank;
    for (size_t i = 0; i < rank; ++i)
      h->fields[i] = (Slot){.kind = INTEGER, .word = (int64_t)axes[i]};
    *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = rank};
    return 0;
  }
  if (kind == TENSOR_SUM || kind == TENSOR_MEAN || kind == TENSOR_MAX ||
      kind == TENSOR_ITEM) {
#ifndef SHIKI_COMPILER_NUMBERS
    if (f->chunk->tape) return ad_reduce(ctx, f, s, kind, a, out);
#endif
    int maximum = kind == TENSOR_MAX;
    double x = maximum ? -INFINITY : -0.0;
    // One chain in index order: the rounding of a sum and the zero kept by
    // a maximum depend on it.
    double lanes[DENSE_CHUNK];
    for (size_t base = 0; base < a.u.len; base += DENSE_CHUNK) {
      size_t n = a.u.len - base < DENSE_CHUNK ? a.u.len - base : DENSE_CHUNK;
      const double *y = dense_lanes(a, base, n, lanes);
      x = maximum ? dense_max(x, y, n) : dense_sum(x, y, n);
    }
    if (kind == TENSOR_MEAN) x /= (double)a.u.len;
    *out = (Slot){.kind = FLOAT64};
    memcpy(&out->word, &x, sizeof x);
    return 0;
  }
  const char *name = op + strlen(op) + 1;
  int format = tensor_format(name);
  int narrow = format == REAL_F32;
  if (kind == TENSOR_RESHAPE || (kind == TENSOR_STOP_GRADIENT && !f->chunk->tape)) {
    *out = retain(f, a);
    out->kind = TENSOR;
    out->word = (intptr_t)name;
    return 0;
  }
  size_t dims[8] = {0};
  size_t count = 1, result_rank = tensor_axes(name, dims);
  for (size_t i = 0; i < result_rank; ++i) count *= dims[i];
  if (kind == TENSOR_FROM_ARRAY) {
    if (a.u.len != count)
      return report(ctx, s, 9, "SHK-R008 tensor element count mismatch");
    if (format == REAL_F64) {
#ifndef SHIKI_COMPILER_NUMBERS
      // The zero-copy path bypasses ad_tensor. Packed lanes have no nodes.
      struct AdTape *t = f->chunk->tape;
      if (t && !t->error && !real_storage(a)) {
        int tracked = 0, nonfinite = 0;
        for (size_t i = 0; i < count; ++i) {
          Slot x = logical_field(a, i);
          tracked |= x.inner != 0;
          nonfinite |= !isfinite(ad_float(x));
        }
        if (tracked && nonfinite) t->error = ad_nonfinite;
      }
#endif
      *out = retain(f, a);
      out->kind = TENSOR;
      out->word = (intptr_t)name;
      return 0;
    }
  }
#ifndef SHIKI_COMPILER_NUMBERS
  if ((f->chunk->tape && kind != TENSOR_ONES && kind != TENSOR_ZEROS) ||
      kind == TENSOR_BIAS || kind == TENSOR_EXP || kind == TENSOR_LOG || kind == TENSOR_TANH)
    return ad_tensor(ctx, f, s, kind, name, count, dims[1], a, b, out);
#endif
  size_t axes[8] = {0};
  if (kind == TENSOR_TRANSPOSE || kind == TENSOR_MATMUL)
    if (a.kind == TENSOR)
      tensor_axes((const char *)(intptr_t)a.word, axes);
  size_t width = narrow ? sizeof(float) : sizeof(double);
  Header *h = kind == TENSOR_ZEROS ? allocate(f, count, width) : allocate_lanes(f, count, width);
  if (!h) goto oom;
  h->depth = 1;
  h->desc->storage = narrow ? narrow_lanes : wide_lanes;
  switch (kind) {
  case TENSOR_ZEROS: // calloc already wrote +0.0.
    break;
  case TENSOR_ONES:
    for (size_t i = 0; i < count; ++i) {
      if (narrow) ((float *)h->fields)[i] = 1.0f;
      else ((double *)h->fields)[i] = 1.0;
    }
    break;
  case TENSOR_TRANSPOSE: {
    size_t rows = axes[0], cols = axes[1];
    int single = real_storage(a) && single_lanes(a.owner);
    if (dense_wide(a) && !narrow)
      dense_transpose64((double *)h->fields, a.ptr, rows, cols);
    else if (single && narrow)
      dense_transpose32((float *)h->fields, a.ptr, rows, cols);
    else if (single)
      dense_transpose_widen((double *)h->fields, a.ptr, rows, cols);
    else
      for (size_t i = 0; i < count; ++i) {
        double x = dense_slot(a, (i % rows) * cols + i / rows);
        if (narrow) ((float *)h->fields)[i] = dense_single(x);
        else ((double *)h->fields)[i] = x;
      }
    break;
  }
  case TENSOR_MATMUL:
    if (!dense_matmul(f->counts, h, narrow, a, b, axes[0], axes[1], dims[1])) {
      release(f, &(Slot){.owner = h});
      goto oom;
    }
    break;
  default: {
    int binary = kind >= TENSOR_ADD && kind <= TENSOR_DIV;
    double xs[DENSE_CHUNK], ys[DENSE_CHUNK], zs[DENSE_CHUNK];
    for (size_t base = 0; base < count; base += DENSE_CHUNK) {
      size_t n = count - base < DENSE_CHUNK ? count - base : DENSE_CHUNK;
      const double *x = dense_lanes(a, base, n, xs);
      const double *y = binary ? dense_lanes(b, base, n, ys) : NULL;
      tensor_lanes(f->counts, kind, narrow ? zs : (double *)h->fields + base, x, y, n);
      if (narrow) dense_narrow((float *)h->fields + base, zs, n);
    }
    break;
  }
  }
  // Half tensors share the wide lane layout with data(). Round once after
  // construction or arithmetic, including the complete F64 dot product.
  if (format == REAL_F16 || format == REAL_BF16) {
    double *lanes = (double *)h->fields;
    for (size_t i = 0; i < count; ++i) lanes[i] = round_half(lanes[i], format);
  }
  *out = (Slot){.kind = TENSOR, .word = (intptr_t)name, .owner = h,
                .ptr = h->fields, .u.len = count};
  return 0;
oom:
  return report(ctx, s, 7, "allocation failed");
}

#ifdef SHIKI_USER_C
static U user_c_call(Context *, Frame *, const Site *);
#endif
// Flags on verified Core sites. A staged record has exactly one consuming
// update immediately after it. No reference to its stack block may escape.
#define TYPED_VALUE SHIKI_LAYOUT_TYPED_VALUE
#define STAGE_ROW SHIKI_LAYOUT_STAGE_ROW

static int element_desc(Slot item, Desc *d) {
  if (item.kind == VARIANT && item.owner && enum_rows(item.owner->desc)) {
    *d = *item.owner->desc;
    return 1;
  }
  const Desc *src = description(item.owner);
  if (item.kind == VARIANT && (enum_shape(src) ||
      (item.owner && immortal(item.owner) && src->kinds[7] == ENUM_ROW))) {
    const char *name = display_name(item.owner);
    const char *schema = src->name ? src->name : name + strlen(name) + 1;
    uint8_t count = 1 + (uint8_t)schema[2];
    *d = (Desc){.storage = ROWS, .static_depth = 1, .alignment = 8,
                .arity = count, .stride = (uint16_t)(8 * count),
                .kinds = {ENUM_ROW}, .name = schema};
    if (d->stride == sizeof(Slot)) d->stride += 8;
    return 1;
  }
  // Tuple Slots keep the VARIANT kind and the empty display name.
  if (item.owner && (storage(item.owner) == TYPED || storage(item.owner) == ROWS) &&
      (item.kind == RECORD || (item.kind == VARIANT && display_name(item.owner) && !*display_name(item.owner)))) {
    *d = *item.owner->desc;
    d->name = display_name(item.owner);
    // Dynamic rows cache their exact depth after the payload.
    if (!d->static_depth && d->storage == TYPED) d->stride += 8;
    d->storage = ROWS;
    // Width 48 is the Slot fast path in CLIF and in the generic kernels.
    if (d->stride == sizeof(Slot)) d->stride += 8;
    return 1;
  }
  if (item.kind == TEXT && !item.word) {
    *d = (Desc){.storage = STRINGS, .stride = sizeof(View), .alignment = 8, .refs = 1};
    return 1;
  }
  if (item.kind == NICHE_OPT) {
    *d = (Desc){.storage = OPTIONS, .stride = sizeof(OptionalView), .alignment = 8, .refs = 1};
    return 1;
  }
  if ((item.kind == TAG && item.ptr && !strcmp(item.ptr, "None")) ||
      (item.kind == INLINE && item.ptr && !strcmp(item.ptr, "Some"))) {
    *d = (Desc){.storage = OPTIONS, .stride = sizeof(OptionalWord),
                .alignment = 8, .static_depth = 1};
    return 1;
  }
  return 0;
}
static int element_matches(const Desc *d, Slot item) {
  if (d->storage == ROWS && item.kind == RECORD && item.owner &&
      storage(item.owner) == TYPED && !item.owner->desc->name &&
      d->name == (const char *)(item.owner->desc + 1)) {
    // Dynamic fallbacks (e.g. byte views) may share the display name.
    uint64_t a, b;
    memcpy(&a, d->kinds, 8);
    memcpy(&b, item.owner->desc->kinds, 8);
    return a == b && d->arity == item.owner->desc->arity;
  }
  Desc other;
  if (!element_desc(item, &other)) return 0;
  if (enum_rows(d) || enum_rows(&other)) {
    if (!enum_rows(d) || !enum_rows(&other)) return 0;
    uint16_t size;
    memcpy(&size, d->name, sizeof size);
    return !memcmp(d->name, other.name, 2) && !memcmp(d->name, other.name, size);
  }
  return d->storage == other.storage &&
         d->stride == other.stride && (d->storage != ROWS ||
         (d->arity == other.arity && !memcmp(d->kinds, other.kinds, d->arity) &&
          (d->name == other.name || !strcmp(d->name, other.name))));
}
// A record in the stack frame of its caller. Only a copy of its fields may stay
// behind in a collection (#1246).
static int staged_record(Slot v) { return v.owner && v.owner->layout == PAYLOAD_TEMP; }
// Move it to a block of its own, with its references. `v` stays as it is if
// there is no memory.
static int own_staged(Frame *f, Slot *v) {
  Header *h = allocate_shape(f, v->owner->desc, NULL);
  if (!h) return 0;
  h->tag = v->owner->tag;
  h->len = v->u.len;
  h->depth = v->owner->depth;
  rt_copy(f->counts, h->fields, v->ptr, h->desc->stride);
  v->ptr = h->fields;
  v->owner = h;
  return 1;
}
static Header *new_elements(Frame *f, Desc d, size_t n) {
  Header *h = allocate_lanes(f, n, d.stride);
  if (h) {
    *h->desc = d;
    h->depth = 1;
  }
  return h;
}
static void *element_at(Header *h, size_t i) {
  return (char *)h->fields + i * h->desc->stride;
}
static void pin_row(Frame *f, const Desc *d, const void *p) {
  if (!d->refs) return;
  if (d->storage != ROWS) {
    (void)retain(f, unpack_item(d, NULL, p));
    return;
  }
  for (size_t j = 0; j < d->arity; ++j)
    if (d->refs & (1u << j)) shiki_rt_retain(f->counts, row_owner(p, j));
}
// A row returned by Index may outlive, or be written back into, its source.
// Copy the payload only, excluding stride padding and cached dynamic depth.
// `vacant` moves the references out and leaves NULL owners, which dropping
// the row skips, for the update that writes the row back (#1123).
static int detach_row(Frame *f, Slot *out, Slot row, int vacant) {
  const Desc *d = row.owner->desc;
  if (enum_rows(d)) {
    const char *entry = enum_case(d->name, (size_t)row.word);
    size_t arity = (uint8_t)*entry;
    Header *h = allocate_row(f, d, arity ? 8 * arity : 8, 1);
    if (!h) return 0;
    h->desc->arity = (uint8_t)arity;
    memcpy(h->desc->kinds, entry + 1, 7);
    h->desc->kinds[7] = ENUM_ROW;
    h->tag = (U)row.word;
    h->len = arity;
    if (arity) rt_copy(f->counts, h->fields, row.ptr, arity * 8);
    *out = (Slot){.kind = VARIANT, .word = row.word, .owner = h,
                  .ptr = h->fields, .u.len = arity};
    return 1;
  }
  size_t stride = 0;
  for (size_t j = 0; j < d->arity; ++j) stride += field_size(d->kinds[j]);
  Header *h = allocate_row(f, d, stride, depth(row));
  if (!h) return 0;
  h->len = d->arity;
  rt_copy(f->counts, h->fields, row.ptr, stride);
  if (vacant) {
    Header *none = NULL;
    for (size_t j = 0; j < d->arity; ++j)
      if (d->refs & (1u << j)) memcpy((char *)row.ptr + 8 * j, &none, sizeof none);
  } else pin_row(f, d, row.ptr);
  *out = (Slot){.kind = row.kind, .ptr = h->fields, .owner = h, .u.len = h->len};
  return 1;
}
static void drop_row(Frame *f, Header *h, size_t i) {
  const Desc *d = h->desc;
  if (!d->refs) return;
  void *p = element_at(h, i);
  if (d->storage != ROWS) {
    Slot x = unpack_item(d, h, p);
    release(f, &x);
    return;
  }
  for (size_t j = 0; j < d->arity; ++j) {
    if (!(d->refs & (1u << j))) continue;
    shiki_rt_release(f->counts, row_owner(p, j));
  }
}
static void write_element(Frame *f, Header *h, size_t i, Slot v) {
  const Desc *d = h->desc;
  void *p = element_at(h, i);
  if (enum_rows(d)) {
    memcpy(p, &v.word, 8);
    if (v.u.len) memmove((char *)p + 8, v.ptr, 8 * v.u.len);
    size_t used = 8 + 8 * v.u.len;
    memset((char *)p + used, 0, d->stride - used);
  } else if (d->storage == ROWS) {
    size_t bytes = v.owner->desc->stride;
    if (p != v.ptr) rt_copy(f->counts, p, v.ptr, bytes);
    if (bytes != d->stride) {
      uint64_t padding = 0;
      for (size_t j = bytes; j < d->stride; j += 8)
        memcpy((char *)p + j, &padding, sizeof padding);
      if (!d->static_depth) {
        U k = depth(v);
        memcpy((char *)p + d->stride - sizeof k, &k, sizeof k);
      }
    }
  } else if (d->storage == STRINGS) {
    *(View *)p = (View){v.owner, v.ptr, v.u.len};
  } else if (d->stride == sizeof(OptionalWord)) {
    *(OptionalWord *)p = (OptionalWord){(int64_t)v.u.len, v.inner, v.kind == INLINE};
  } else {
    *(OptionalView *)p = (OptionalView){v.word, {v.owner, v.ptr, v.u.len}, v.inner};
  }
  pin_row(f, d, p);
  U k = depth(v) + 1;
  if (k > h->depth) h->depth = k;
}
static void compact_depth(Header *h) {
  h->depth = 1;
  if (!h->len) return;
  if (h->desc->static_depth) {
    h->depth += h->desc->static_depth;
  } else if (storage(h) == OPTIONS || storage(h) == ROWS) {
    for (size_t i = 0; i < h->len; ++i) {
      U k = depth(unpack_item(h->desc, h, element_at(h, i))) + 1;
      if (k > h->depth) h->depth = k;
    }
  }
}
static void clone_elements(Frame *f, Header *h, Slot a, size_t skip, int shared) {
  size_t n = a.u.len, width = h->desc->stride;
  size_t first = skip < n ? skip : n;
  if (first) rt_copy(f->counts, h->fields, a.ptr, first * width);
  if (first + 1 < n)
    rt_copy(f->counts, element_at(h, first + 1), (const char *)a.ptr + (first + 1) * width,
            (n - first - 1) * width);
  if (h->desc->refs)
    for (size_t i = 0; i < n; ++i)
      if (i != skip) pin_row(f, h->desc, element_at(h, i));
  if (shared) cow(f->counts, (n - (skip < n)) * width);
}
static Slot array_view(Header *h) {
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
}
static int write_compact(Frame *f, const Site *s, Slot *out, Slot a, Slot item,
                         size_t at, int push, const unsigned char *moves) {
  Header *h = a.owner;
  Desc d;
  if (a.u.len) {
    if (!compact(storage(h)) || !element_matches(h->desc, item)) return 0;
    d = *h->desc;
  } else if (!element_desc(item, &d)) return 0;
  size_t n = a.u.len + (size_t)push;
  if (!n || n > SIZE_MAX / d.stride) return -1;
  // An empty buffer that nothing else refers to takes the layout of its first
  // element. `Array.with_capacity` reserves it before that layout is known.
  if (!a.u.len && s->imm && a.kind == ARRAY && !a.borrowed && h && storage(h) == SLOT_STORAGE &&
      h->layout == PAYLOAD_SEPARATE && a.ptr == h->fields && !h->len && h->desc->stride == sizeof(Slot) &&
      buffer(h)->capacity && unique(h)) {
    buffer(h)->capacity = buffer(h)->capacity * sizeof(Slot) / d.stride;
    buffer(h)->text_len = buffer(h)->ascii_prefix = 0;
    *h->desc = d;
    h->depth = 1;
  }
  int inplace = s->imm && !a.borrowed && h && storage(h) == d.storage &&
                h->layout == PAYLOAD_SEPARATE && a.ptr == h->fields &&
                a.u.len == h->len && unique(h) && item.owner != h &&
                (a.u.len || element_matches(h->desc, item));
  int rescan = !inplace;
  if (inplace) {
    if (n > buffer(h)->capacity) {
      size_t cap = n + n / 2;
      if (cap < n || cap > SIZE_MAX / d.stride) return -1;
      void *p = rt_realloc(f->counts, h->fields, cap * d.stride);
      if (!p) return -1;
      if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * d.stride;
      buffer(h)->capacity = cap;
      h->fields = p;
    }
    if (!push) {
      if (!d.static_depth && d.storage != STRINGS) {
        U next = depth(item);
        rescan = next + 1 < h->depth && child_depth(h, at) + 1 == h->depth;
        replace_child_depth(h, at, next);
      }
      drop_row(f, h, at);
    }
    if (moves && moves[0]) (void)take(&f->slots[s->ids[0]]);
    else (void)retain(f, a);
  } else {
    h = new_elements(f, d, n);
    if (!h) return -1;
    clone_elements(f, h, a, at, a.u.len && !unique(a.owner));
  }
  write_element(f, h, at, item);
  h->len = n;
  if (rescan && inplace) update_array_depth(h);
  else if (rescan) compact_depth(h);
  if (moves && moves[s->n - 1]) release(f, &f->slots[s->ids[s->n - 1]]);
  *out = array_view(h);
  return 1;
}

// Only runtime-polymorphic representations need a fallback. In particular,
// never discard an AD index, an inline option, or an interior variant view.
static int matches_shape(const Desc *d, const Slot *r, const U *ids) {
  for (size_t i = 0; i < d->arity; ++i) {
    const Slot *v = &r[ids[i]];
    if (v->kind != d->kinds[i] || (v->kind == FLOAT64 && v->inner)) return 0;
    if (v->kind == VARIANT) {
      if (!v->owner || hashed(*v) || v->word != v->owner->tag ||
          v->u.len != v->owner->len || (!immortal(v->owner) && v->ptr != v->owner->fields))
        return 0;
    } else if ((d->refs & (1u << i)) && v->word) return 0;
  }
  return 1;
}

static int grow_text(Frame *f, Header *h, size_t left, size_t total) {
  if (total > buffer(h)->capacity) {
    size_t cap = buffer(h)->capacity <= SIZE_MAX / 2 ? 2 * buffer(h)->capacity : total;
    if (cap < total)
      cap = total;
    // Inline short text moves its bytes to a separate block once.
    int small = h->layout == PAYLOAD_BYTES;
    void *p = small ? rt_malloc(f->counts, cap) : rt_realloc(f->counts, h->fields, cap);
    if (!p)
      return 0;
    if (small) {
      rt_copy(f->counts, p, h->fields, left);
      h->desc->storage = SLOT_STORAGE;
      h->layout = PAYLOAD_SEPARATE;
    }
    h->fields = p;
    drop_index(h); // Sized for the old capacity.
    if (f->counts) f->counts->payload_bytes += cap - buffer(h)->capacity;
    buffer(h)->capacity = cap;
  }
  return 1;
}

// ADR 0442. One bounded scratch area irrespective of the number of parts.
// Write decimal digits backwards using unsigned magnitude even for INT64_MIN.
static Slot display_part(Slot v, unsigned char *scratch) {
  if (v.kind == TEXT) return v;
  if (v.kind == CHARACTER) {
    v.ptr = scratch;
    v.u.len = encode_char((U)v.word, scratch);
  } else if (v.kind == INTEGER) {
    unsigned char *end = scratch + 20, *p = end;
    uint64_t mag = v.word < 0 ? 0 - (uint64_t)v.word : (uint64_t)v.word;
    do {
      *--p = (unsigned char)('0' + mag % 10);
      mag /= 10;
    } while (mag);
    if (v.word < 0) *--p = '-';
    v.ptr = p;
    v.u.len = (size_t)(end - p);
  } else {
    assert(v.kind == FLOAT64 || v.kind == FLOAT32);
    v.ptr = scratch;
    v.u.len = decimal_text(v.word, scratch, 384, v.kind == FLOAT32, 0);
  }
  return v;
}

// Up to 16 bytes as two loads of one width that may overlap.
static RT_INLINE void copy_short(char *to, const char *from, size_t n) {
  if (n >= 8) {
    uint64_t head, tail;
    memcpy(&head, from, 8);
    memcpy(&tail, from + n - 8, 8);
    memcpy(to, &head, 8);
    memcpy(to + n - 8, &tail, 8);
  } else if (n >= 4) {
    uint32_t head, tail;
    memcpy(&head, from, 4);
    memcpy(&tail, from + n - 4, 4);
    memcpy(to, &head, 4);
    memcpy(to + n - 4, &tail, 4);
  } else {
    for (size_t i = 0; i < n; ++i) to[i] = from[i];
  }
}

// The constants fold the general layout away.
static Header *allocate_built(Frame *f, size_t n) {
  Header *h = allocate_payload(f, sizeof(Buffer), n < 24 ? 24 : n, 1, 0);
  if (h) {
    h->desc->storage = short_text;
    buffer(h)->text_len = n;
  }
  return h;
}

// A single Array[Char] part comes from array.iter().collect_string().
// Size the result exactly, even for ASCII, and borrow only the visible
// range of a shared array. An array with other lanes holds Slots.
static int collect_chars(Frame *f, Slot xs, Slot *out) {
  const int64_t *words = xs.owner && storage(xs.owner) == char_lanes ? xs.ptr : NULL;
  size_t total = 0, n = xs.u.len;
  if (n > SIZE_MAX / 4) return 0;
  if (words) {
    for (size_t i = 0; i < n; ++i) total += char_width((U)words[i]);
  } else {
    for (size_t i = 0; i < n; ++i) {
      assert(array_item(xs, i).kind == CHARACTER);
      total += char_width((U)array_item(xs, i).word);
    }
  }
  Header *h = allocate_built(f, total);
  if (!h) return 0;
  unsigned char *dst = (unsigned char *)h->fields;
  if (words && total == n) {
    for (size_t i = 0; i < n; ++i) dst[i] = (unsigned char)words[i];
  } else {
    for (size_t i = 0; i < n; ++i)
      dst += encode_char((U)(words ? words[i] : array_item(xs, i).word), dst);
  }
  record_copy(f->counts, total);
  *out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = total};
  return 1;
}

// `text += char` into a buffer with room that nothing else refers to.
// Anything else, a run with counters included, returns 0 untouched.
static RT_INLINE int append_char(Frame *f, const Site *s, Slot *out) {
  if (s->n != 2 || !s->imm || f->counts) return 0;
  Slot *a = &f->slots[s->ids[0]];
  const Slot *c = &f->slots[s->ids[1]];
  Header *h = a->owner;
  size_t n = a->u.len;
  if (c->kind != CHARACTER || a->kind != TEXT || a->borrowed || !h || !unique(h) ||
      a->ptr != h->fields || n != buffer(h)->text_len ||
      buffer(h)->capacity < n || buffer(h)->capacity - n < 4) return 0;
  unsigned char *to = (unsigned char *)h->fields + n;
  U x = (U)c->word;
  if (x < 128) { *to = (unsigned char)x; ++n; }
  else n += encode_char(x, to);
  buffer(h)->text_len = n;
  memset(a, 0, sizeof(*a));
  *out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static int build_text(Frame *f, const Site *s, Slot *out) {
  if (append_char(f, s, out)) return 1;
  Slot *r = f->slots;
  Slot first = r[s->ids[0]];
  if (first.kind == ARRAY) return collect_chars(f, first, out);
  Header *h = first.owner;
  int append = first.kind == TEXT && s->imm && !first.borrowed && h &&
               unique(h) && first.ptr == h->fields && first.u.len == buffer(h)->text_len;
  unsigned char scratch[384];
  size_t total = 0, cached = SIZE_MAX;
  Slot part = {0};
  for (size_t i = 0; i < s->n; ++i) {
    Slot v = r[s->ids[i]];
    if (i && v.owner == h) append = 0; // Self-append or an interior view.
    size_t len = v.u.len;
    if (v.kind != TEXT) {
      part = display_part(v, scratch);
      cached = i;
      len = part.u.len;
    }
    if (len > SIZE_MAX - total) return 0;
    total += len;
  }
  size_t at = 0;
  if (append) {
    at = first.u.len;
    if (!grow_text(f, h, at, total)) return 0;
    buffer(h)->text_len = total;
    (void)take(&r[s->ids[0]]);
  } else {
    h = allocate_built(f, total);
    if (!h) return 0;
    if (f->counts && first.kind == TEXT && first.owner && !unique(first.owner))
      cow(f->counts, first.u.len);
  }
  for (size_t i = append ? 1 : 0; i < s->n; ++i) {
    Slot v = r[s->ids[i]];
    if (v.kind != TEXT) {
      // The common single-scalar case formats only once.
      if (i == cached) v = part;
      else {
        v = display_part(v, scratch);
        cached = SIZE_MAX;
      }
    }
    if (v.u.len > 16 || f->counts) {
      rt_copy(f->counts, (char *)h->fields + at, v.ptr, v.u.len);
    } else {
      copy_short((char *)h->fields + at, v.ptr, v.u.len);
    }
    at += v.u.len;
  }
  assert(at == total);
  *out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = total};
  return 1;
}

// Keep the scalar opcode inline even in programs with no view scanners.
// The macro takes a local variable, never a decoding expression.
#define SHIKI_WHITE_SPACE(x) (((x) >= 9 && (x) <= 13) || (x) == 32 || (x) == 0x85 || \
    (x) == 0xa0 || (x) == 0x1680 || ((x) >= 0x2000 && (x) <= 0x200a) || \
    (x) == 0x2028 || (x) == 0x2029 || (x) == 0x202f || (x) == 0x205f || (x) == 0x3000)

#if !defined(SHIKI_NO_VIEW) || !defined(SHIKI_NO_TEXT)
static int white_space(int64_t x) { return SHIKI_WHITE_SPACE(x); }
#endif

#ifndef SHIKI_NO_DEQUE
// A Deque owns one root, either a persistent Braun tree or a private
// ring with its head in word and its logical length in u.len.
static int deque_option(Frame *f, int repr, int found, Slot value, Slot *out) {
  if (found && depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  const char *name = found ? "Some" : "None";
  if (repr == 33) {
    *out = found ? retain(f, value) : (Slot){0};
    out->inner = found ? value.kind : 0;
    out->kind = NICHE_OPT;
  } else if (repr == 32) {
    *out = (Slot){.kind = found ? INLINE : TAG, .word = found,
                  .ptr = name, .inner = value.kind, .u.len = (size_t)value.word};
  } else {
    Header *h = allocate_fixed(f, found);
    if (!h) return 0;
    h->desc->name = name;
    h->tag = h->len = found;
    h->depth = found ? depth(value) + 1 : 1;
    if (found) h->fields[0] = retain(f, value);
    *out = (Slot){.kind = VARIANT, .word = found, .owner = h, .ptr = h->fields, .u.len = found};
  }
  return 1;
}

// WgTip and WgBranch have no logical depth of their own. The two
// recursive builders borrow inputs and return one owned root. Their
// stack depth is bounded by the number of bits in a size_t.
static Slot braun_tip(void) { return (Slot){.kind = TAG, .ptr = "@braun"}; }

static int braun_node(Frame *f, Slot item, size_t n, Slot left, Slot right, Slot *out) {
  Header *h = allocate_fixed(f, 4);
  if (!h) return 0;
  h->desc->name = "@braun";
  h->tag = 1;
  h->len = 4;
  h->fields[0] = retain(f, item);
  h->fields[1] = (Slot){.kind = INTEGER, .word = (int64_t)n};
  h->fields[2] = retain(f, left);
  h->fields[3] = retain(f, right);
  h->depth = depth(item);
  if (left.word && depth(left) > h->depth) h->depth = depth(left);
  if (right.word && depth(right) > h->depth) h->depth = depth(right);
  *out = (Slot){.kind = VARIANT, .word = 1, .owner = h, .ptr = h->fields, .u.len = 4};
  return 1;
}

static int braun_build(Frame *f, Slot ring, size_t i, size_t step, size_t n, Slot *out) {
  if (!n) { *out = braun_tip(); return 1; }
  Slot left, right;
  if (!braun_build(f, ring, i + step, step * 2, n / 2, &left)) return 0;
  int ok = braun_build(f, ring, i + step * 2, step * 2, (n - 1) / 2, &right);
  if (ok) {
    ok = braun_node(f, deque_at(ring, i), n, left, right, out);
    release(f, &right);
  }
  release(f, &left);
  return ok;
}

// The last slot is outside the power-of-two ring. It owns the cached
// immutable root and is dropped by the normal iterative Slot walker.
// Only promotion needs synchronization. Ring reads never touch the cache.
static int braun_snapshot(Frame *f, Slot ring, Slot *out) {
  Slot *cache = &ring.owner->fields[ring.owner->len - 1];
#ifdef SHIKI_PARALLEL
#ifdef _MSC_VER
  while (_InterlockedExchange((volatile long *)&ring.owner->tag, 1)) {}
#else
  while (__atomic_exchange_n(&ring.owner->tag, 1, __ATOMIC_ACQUIRE)) {}
#endif
#endif
  int ok = cache->owner || braun_build(f, ring, 0, 1, ring.u.len, cache);
  if (ok) *out = *cache;
#ifdef SHIKI_PARALLEL
#ifdef _MSC_VER
  _InterlockedExchange((volatile long *)&ring.owner->tag, 0);
#else
  __atomic_store_n(&ring.owner->tag, 0, __ATOMIC_RELEASE);
#endif
#endif
  return ok;
}

// ADR 0452. Front edits exchange the two halves. Back edits follow the
// parity of the last index. All off-path branches remain shared.
static int braun_edit(Frame *f, Slot tree, size_t n, Slot x, int pop, int front, Slot *out) {
  if (!n) return braun_node(f, x, 1, tree, tree, out);
  if (pop && n == 1) { *out = braun_tip(); return 1; }
  Slot item = project(tree, 0), l = project(tree, 2), r = project(tree, 3);
  int left = front ? pop : (int)((n - pop) & 1);
  Slot changed;
  if (!braun_edit(f, left ? l : r, left ? n / 2 : (n - 1) / 2,
                  front ? item : x, pop, front, &changed)) return 0;
  if (front) item = pop ? project(l, 0) : x;
  if (left) l = changed;
  else r = changed;
  int ok = braun_node(f, item, pop ? n - 1 : n + 1, front ? r : l, front ? l : r, out);
  release(f, &changed);
  return ok;
}

// A ring has no text index. Its auxiliary allocation holds the same
// depth histogram as a flat map and is reclaimed by drop_index.
static int ring_insert(Frame *f, Header *h, size_t at, Slot value) {
  U d = depth(value);
  if (d) {
    Depths *counts = (Depths *)buffer(h)->index;
    if (!counts || d >= counts->capacity) {
      Depths *grown = grow_depths(f->counts, counts, d);
      if (!grown) return 0;
      free(counts);
      buffer(h)->index = (Header *)grown;
      counts = grown;
    }
    flat_depth(h, counts, 0, d);
  }
  h->fields[at] = retain(f, value);
  return 1;
}

static int deque_edit(Frame *f, Slot *src, int move, Slot x, int op, Slot *out) {
  int pop = op >= 22, front = op & 1;
  int repr = op >= 24 ? 6 : 33;
  size_t n = logical_len(*src);
  if (pop && !n) return deque_option(f, repr, 0, (Slot){0}, out);
  if (!pop && depth(x) >= SHIKI_VALUE_DEPTH) return -1;
  Slot old = project(*src, 0), removed = {0}, root;
  int reuse = move && sole(src) && fixed_slots(src);
  size_t cap = old.kind == ARRAY ? old.owner->len - 1 : 0;
  size_t next = pop ? n - 1 : n + 1;
  int inplace = 0;
  // Never flatten a nonempty Braun tree. A promoted ring stays frozen,
  // even if its last alias subsequently becomes the sole reference.
  if (n && (!cap || !reuse || !sole(&old) || old.owner->fields[cap].owner)) {
    Slot tree = old;
    if (cap && !braun_snapshot(f, old, &tree)) return 0;
    if (!braun_edit(f, tree, n, x, pop, front, &root)) return 0;
    if (pop) removed = retain(f, deque_at(tree, front ? 0 : n - 1));
  } else {
    size_t room = cap ? cap : 8;
    if (next > room) room *= 2;
    if (room > 8 && next <= room / 4) room /= 2;
    inplace = reuse && cap == room && sole(&old);
    Header *h = inplace ? old.owner : allocate(f, room + 1, sizeof(Slot));
    if (!h) return 0;
    size_t head = inplace ? (size_t)old.word : 0;
    root = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = next};
    if (!inplace) {
      h->len = room + 1;
      for (size_t i = 0; i < n; ++i) {
        if (!ring_insert(f, h, i, deque_at(old, i))) { release(f, &root); return 0; }
      }
    }
    if (pop) {
      size_t at = front ? head : (head + n - 1) & (room - 1);
      removed = take(&h->fields[at]);
      if (front) head = (head + 1) & (room - 1);
      if (depth(removed)) flat_depth(h, (Depths *)buffer(h)->index, depth(removed), 0);
    } else {
      if (front) head = (head - 1) & (room - 1);
      if (!ring_insert(f, h, front ? head : (head + n) & (room - 1), x)) {
        if (!inplace) release(f, &root);
        return 0;
      }
    }
    root.word = (int64_t)head;
  }
  Header *box = reuse ? src->owner : allocate_fixed(f, 1);
  if (!box) { release(f, &root); release(f, &removed); return 0; }
  if (!reuse) {
    box->desc->name = display_name(src->owner);
    box->len = 1;
  } else if (!inplace) release(f, &box->fields[0]);
  box->fields[0] = root;
  box->depth = root.owner ? root.owner->depth + 1 : 1;
  Slot result = reuse ? take(src) :
      (Slot){.kind = RECORD, .owner = box, .ptr = box->fields, .u.len = 1};
  if (!pop) {
    *out = result;
    out->kind = NICHE_OK;
    out->inner = RECORD;
    return 1;
  }
  Header *pair = allocate_fixed(f, 2);
  if (!pair) { release(f, &removed); release(f, &result); return 0; }
  pair->desc->name = "";
  pair->len = 2;
  pair->fields[0] = removed;
  pair->fields[1] = result;
  pair->depth = 1 + (depth(removed) > box->depth ? depth(removed) : box->depth);
  Slot tuple = {.kind = VARIANT, .owner = pair, .ptr = pair->fields, .u.len = 2};
  int ok = deque_option(f, repr, 1, tuple, out);
  release(f, &tuple);
  return ok;
}
#endif

#ifndef SHIKI_NO_HEX
static int hex_digit(unsigned b) {
  if (b >= '0' && b <= '9') return (int)b - '0';
  b |= 32;
  return b >= 'a' && b <= 'f' ? (int)b - 'a' + 10 : -1;
}
static int hex_result(Frame *f, Slot a, int decode, Slot *out) {
  size_t n = a.u.len;
  const char *error = NULL;
  if (n > (decode ? 33554432 : 16777216)) error = "byte limit exceeded";
  else if (decode && n % 2) error = "invalid hex";
  else if (decode) {
    const unsigned char *src = a.ptr;
    Header *h = allocate_lanes(f, n / 2, sizeof(int64_t));
    if (!h) return 0;
    h->desc->storage = int_lanes;
    h->depth = 1;
    int64_t *dst = (int64_t *)h->fields;
    *out = (Slot){.kind = NICHE_OK, .inner = ARRAY, .owner = h, .ptr = dst, .u.len = n / 2};
    for (size_t i = 0; i < n; i += 2) {
      int hi = hex_digit(src[i]), lo = hex_digit(src[i + 1]);
      if (hi < 0 || lo < 0) { error = "invalid hex"; break; }
      dst[i / 2] = hi * 16 + lo;
    }
    if (!error) return 1;
    release(f, out);
  } else {
    static const char digits[] = "0123456789abcdef";
    Header *h = allocate_text(f, n * 2);
    if (!h) return 0;
    char *dst = (char *)h->fields;
    *out = (Slot){.kind = NICHE_OK, .inner = TEXT, .owner = h, .ptr = dst, .u.len = n * 2};
    for (size_t i = 0; i < n; ++i) {
      uint64_t b = (uint64_t)array_item(a, i).word;
      if (b > 255) { error = "byte outside 0..255"; break; }
      dst[2 * i] = digits[b >> 4];
      dst[2 * i + 1] = digits[b & 15];
    }
    if (!error) return 1;
    release(f, out);
  }
  *out = (Slot){.kind = NICHE_ERR, .inner = TEXT, .word = 1, .ptr = error, .u.len = strlen(error)};
  return 1;
}
#endif

// Claim room for a complete dense append. Only the published length
// participates in branch detection, never the spare capacity.
// Keep the original single call site inline in programs without packets.
#if defined(__GNUC__) || defined(__clang__)
__attribute__((always_inline))
#endif
static inline Header *reserve_octets(Frame *f, Slot a, size_t used, size_t total,
                                     size_t minimum, Slot *out) {
  Header *h = a.owner;
  // Reserve only the unpublished suffix. A branch from a previously
  // extended prefix detaches, even when it has the same capacity.
  int reuse = h && a.ptr == h->fields && total <= buffer(h)->capacity;
  if (reuse) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    reuse = (size_t)_InterlockedCompareExchange64((volatile __int64 *)&buffer(h)->text_len, total, used) == used;
#elif defined(SHIKI_PARALLEL)
    size_t expected = used;
    reuse = __atomic_compare_exchange_n(&buffer(h)->text_len, &expected, total, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
#else
    reuse = buffer(h)->text_len == used;
    if (reuse) buffer(h)->text_len = total;
#endif
  }
  if (reuse) {
    *out = retain(f, a);
  } else {
    size_t cap = used < 8 ? 16 : used * 2;
    if (cap < total) cap = total;
    if (cap < minimum) cap = minimum;
    // Only [0, total) is published, after writing both parts.
    h = allocate_lanes(f, cap, 1);
    if (!h) return NULL;
    buffer(h)->text_len = total;
    if (f->counts && a.owner && !unique(a.owner)) cow(f->counts, used);
    if (used) rt_copy(f->counts, h->fields, a.ptr, used);
    *out = (Slot){0};
    out->kind = OCTETS;
    out->owner = h;
    out->ptr = h->fields;
  }
  return h;
}

#ifndef SHIKI_NO_TEXT
// The text kernels of the prelude (#1247). A String is valid UTF-8, so a
// scalar starts at every index these scanners stop at.
static RT_INLINE size_t scalar_width(unsigned char c) {
  return c < 128 ? 1 : c < 224 ? 2 : c < 240 ? 3 : 4;
}
static RT_INLINE int space_from(const unsigned char *p) {
  return *p < 128 ? *p == 32 || (*p >= 9 && *p <= 13) : white_space(decoded(p));
}
static void trim_range(Slot s, int start, int end, size_t *from, size_t *to) {
  const unsigned char *p = s.ptr;
  size_t lo = 0, hi = s.u.len;
  while (start && lo < hi && space_from(p + lo)) lo += scalar_width(p[lo]);
  while (end && hi > lo) {
    size_t i = hi - 1;
    while ((p[i] & 192) == 128) --i;
    if (!space_from(p + i)) break;
    hi = i;
  }
  *from = lo;
  *to = hi;
}
// A whole operand passes its reference on. `text_part` decides whether a
// shorter result may share the buffer. A key never outlives its probe.
static int trim_text(Frame *f, Slot *a, int kernel, int moved, int loan, Slot *out) {
  size_t lo, hi, key = kernel >= 57;
  int side = key ? kernel - 57 : kernel - 49;
  trim_range(*a, side != 2, side != 1, &lo, &hi);
  if (loan || key || (!lo && hi == a->u.len)) {
    *out = loan ? borrow_slot(*a) : moved && !a->borrowed ? take(a) : retain(f, *a);
    if (lo) out->ptr = (const char *)out->ptr + lo;
    out->u.len = hi - lo;
    return 1;
  }
  return text_part(f, *a, lo, hi, out);
}
// Count the words first: the array has its final size.
static int split_words(Frame *f, Slot text, Slot *out) {
  const unsigned char *p = text.ptr;
  size_t n = text.u.len, count = 0;
  Desc d;
  for (size_t i = 0, space = 1; i < n; i += scalar_width(p[i])) {
    size_t now = (size_t)space_from(p + i);
    count += space && !now;
    space = now;
  }
  Header *h = count && element_desc(text, &d) ? new_elements(f, d, count) : allocate(f, count, sizeof(Slot));
  if (!h) return 0;
  h->depth = 1;
  int views = compact(storage(h));
  for (size_t i = 0; h->len < count;) {
    while (space_from(p + i)) i += scalar_width(p[i]);
    size_t from = i;
    while (i < n && !space_from(p + i)) i += scalar_width(p[i]);
    Slot word;
    if (!text_part(f, text, from, i, &word)) {
      Slot partial = array_view(h);
      release(f, &partial);
      return 0;
    }
    if (views) ((View *)h->fields)[h->len++] = (View){word.owner, word.ptr, word.u.len};
    else h->fields[h->len++] = word;
    if (depth(word) >= h->depth) h->depth = depth(word) + 1;
  }
  *out = array_view(h);
  return 1;
}
static int text_scalars(Frame *f, Slot text, Slot *out) {
  const unsigned char *p = text.ptr;
  size_t bytes = text.u.len, n = scalars(p, bytes);
  Header *h = allocate_lanes(f, n, sizeof(int64_t));
  if (!h) return 0;
  h->desc->storage = char_lanes;
  h->depth = 1;
  int64_t *to = (int64_t *)h->fields;
  if (n == bytes) {
    for (size_t i = 0; i < n; ++i) to[i] = p[i];
  } else {
    for (size_t i = 0; i < n; ++i, p += scalar_width(*p)) to[i] = decoded(p);
  }
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}
static Slot text_scalar(Slot text, int64_t index) {
  int64_t at = char_offset(text, index);
  if (at < 0 || (size_t)at == text.u.len) return (Slot){.kind = TAG, .ptr = "None"};
  return (Slot){.kind = INLINE, .inner = CHARACTER, .word = 1, .ptr = "Some",
                .u.len = decoded((const unsigned char *)text.ptr + at)};
}
static int text_slice(Frame *f, Slot text, int64_t start, int64_t end, Slot *out) {
  size_t lo, hi, count;
  if (!text_range(text, start, end, &lo, &hi, &count)) *out = (Slot){0};
  else if (!text_part(f, text, lo, hi, out)) return 0;
  else out->inner = TEXT;
  out->kind = NICHE_OPT;
  return 1;
}
#endif

// The Map, Set and substring kernels of operation 124. They read their
// operands in place: value_general copies three Slots before it looks at the
// operation. NOT_PRELUDE leaves everything untouched. Otherwise the result is
// that of edit_collection: 1, 0 without memory, or -1 beyond the depth limit.
enum { NOT_PRELUDE = 2 };
static RT_HOT int prelude_value(Frame *f, const Site *s, U op) {
  Slot *r = f->slots, *out = &r[s->dst], *a = &r[s->ids[0]];
  const unsigned char *transfer = (const unsigned char *)(s->ids + s->n);
  size_t scratch = (size_t)s->imm >> 8;
  Slot *probe = scratch ? &r[scratch - 1] : NULL;
  int kernel = (int)(s->imm & 255), loan = (op & BORROW_VALUE) != 0, ok = 1;
  switch (kernel) {
  case 5: case 7: case 8: case 9:
    ok = edit_collection(f, a, transfer[0] == 1, &r[s->ids[1]],
                         s->n > 2 ? &r[s->ids[2]] : NULL, kernel, probe, out);
    break;
  case 10: // Non-escaping substring key.
    *out = substring_key(loan ? NULL : f, *a, r[s->ids[1]].word, r[s->ids[2]].word);
    break;
  case 11: // The substring's option_unwrap. Keep the caller's WgFail edge.
    if (niche_some(*a)) {
      *out = loan && a->borrowed ? borrow_slot(*a) :
             transfer[0] == 1 && !a->borrowed ? take(a) : retain(f, *a);
      out->kind = NICHE_OK;
      out->word = 0;
    } else {
      static const char message[] = "SHK-R003 called unwrap on None";
      Slot text = {.kind = TEXT, .ptr = message, .u.len = sizeof message - 1};
      if (!(ok = copy_text_part(f, text, out))) break;
      out->inner = TEXT;
      out->kind = NICHE_ERR;
      out->word = 1;
    }
    break;
#ifndef SHIKI_NO_TEXT
  case 48: ok = split_words(f, *a, out); break;
  case 49: case 50: case 51: case 57: case 58: case 59:
    ok = trim_text(f, a, kernel, transfer[0] == 1, loan, out);
    break;
  case 52: ok = text_scalars(f, *a, out); break;
  case 53: *out = text_scalar(*a, r[s->ids[1]].word); break;
  case 54: ok = text_slice(f, *a, r[s->ids[1]].word, r[s->ids[2]].word, out); break;
#endif
  default:
    if (kernel < 64 && kernel != 6 && (kernel < 32 || kernel > 36)) return NOT_PRELUDE;
    if (loan && kernel == 64 + 33) ++kernel; // borrowed niche payload
    ok = get_probed(f, a, (op & TAKE_VALUE) != 0, &r[s->ids[1]], kernel, probe, out);
    if (ok == 2) {
      *out = retain(f, r[s->ids[2]]);
      ok = 1;
    }
    break;
  }
  if (f->counts) ++f->counts->opcode_count;
  for (size_t i = 0; i < s->n; ++i)
    if (transfer[i] == 1 && r[s->ids[i]].kind) release(f, &r[s->ids[i]]);
  return ok;
}

// Whether an array that shrinks to `left` elements keeps its room. A small
// stack would otherwise move on almost every pop. `truncate` in
// emit/slots/stack.rs makes the same decision inline.
enum { KEEP_CAPACITY = 32 };
static RT_INLINE int keeps_buffer(const Header *h, size_t left) {
  size_t capacity = buffer(h)->capacity;
  return left >= capacity / 2 || capacity <= KEEP_CAPACITY;
}

// `xs.push(x)` of a String, or of an option of a word, to a packed array with
// room that nothing else refers to. A last use moves into the array without a
// change of its count. Anything else, a run with counters included, returns 0
// untouched and takes the general path.
static RT_NOINLINE RT_HOT int push_packed(Frame *f, const Site *s) {
  Slot *a = &f->slots[s->ids[0]], *item = &f->slots[s->ids[1]];
  const unsigned char *moves = (const unsigned char *)(s->ids + s->n);
  Header *h = a->owner;
  if (f->counts || !s->imm || !moves[0] || a->kind != ARRAY || a->borrowed ||
      !a->u.len || !h || h->layout != PAYLOAD_SEPARATE || a->ptr != h->fields ||
      a->u.len != h->len || h->len >= buffer(h)->capacity || !unique(h)) return 0;
  const Desc *d = h->desc;
  U below = 0;
  if (d->storage == STRINGS && item->kind == TEXT && !item->word) {
    View *to = (View *)h->fields + h->len;
    if (item->owner) below = item->owner->depth;
    *to = (View){item->owner, item->ptr, item->u.len};
    if (!moves[1] || item->borrowed) (void)retain(f, *item);
  } else if (d->storage == OPTIONS && d->stride == sizeof(OptionalWord) && item->ptr &&
             ((item->kind == INLINE && !strcmp(item->ptr, "Some")) ||
              (item->kind == TAG && !strcmp(item->ptr, "None")))) {
    OptionalWord *to = (OptionalWord *)h->fields + h->len;
    *to = (OptionalWord){(int64_t)item->u.len, item->inner, item->kind == INLINE};
    below = 1;
  } else {
    return 0;
  }
  if (moves[1]) memset(item, 0, sizeof(*item));
  if (below + 1 > h->depth) h->depth = below + 1;
  ++h->len;
  memset(a, 0, sizeof(*a));
  f->slots[s->dst] = array_view(h);
  return 1;
}

static RT_NOINLINE RT_HOT U value_general(Context *ctx, Frame *f, const Site *s, U op);
static RT_NOINLINE RT_HOT U value_prelude(Context *ctx, Frame *f, const Site *s, U op) {
  assert(!f->slots[s->dst].owner);
  int ok = prelude_value(f, s, op);
  if (ok == 1) return 0;
  if (ok < 0) return report(ctx, s, 4, "value depth limit exceeded");
  if (!ok) return report(ctx, s, 7, "allocation failed");
  return value_general(ctx, f, s, op);
}
// The common operations need no frame here.
RT_HOT U shiki_rt_value(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *out; // A trap (30) can have no frame.
  switch (op & ~(U)TYPED_VALUE) {
  case 18 | 128:
    if (push_packed(f, s)) return 0;
    break;
  case 261: { // A text literal (ADR 0420).
    if (f->counts) ++f->counts->opcode_count;
    Header *literal = (Header *)(void *)(s->ids + 1);
    out = &f->slots[s->dst];
    *out = (Slot){.kind = TEXT, .owner = literal, .word = literal->tag,
                  .ptr = buffer(literal) + 1, .u.len = buffer(literal)->text_len};
    return 0;
  }
  case 264:
    if (f->counts) ++f->counts->opcode_count;
    return build_text(f, s, &f->slots[s->dst]) ? 0 : report(ctx, s, 7, "allocation failed");
  case 32: { // An option or a result of a word.
    if (s->n != 1) break;
    const Slot *a = &f->slots[s->ids[0]];
    if (a->owner || a->kind == TEXT || a->kind == OCTETS || a->kind == ARRAY) break;
    if (f->counts) ++f->counts->opcode_count;
    out = &f->slots[s->dst];
    *out = (Slot){.kind = INLINE, .inner = a->kind, .word = s->imm,
                  .ptr = s->ids + 1, .u.len = (size_t)a->word};
    return 0;
  }
  default: break;
  }
  if ((op & ~(BORROW_VALUE | TAKE_VALUE)) == 124 && s->n) return value_prelude(ctx, f, s, op);
  return value_general(ctx, f, s, op);
}
static RT_NOINLINE RT_HOT U value_general(Context *ctx, Frame *f, const Site *s, U op) {
  // Static traps have no operands or result and also serve frameless calls.
  if (op == 30) return report(ctx, s, (U)s->imm, (const char *)(s->ids + s->n));
  if (f->counts) ++f->counts->opcode_count;
  Slot *r = f->slots, *out = &r[s->dst];
  // A zero-operand collect site carries the capacity in the low bits of
  // the operation word. Decode it before interpreting ordinary Slot flags.
  U hint = 0;
  if (op & 0x80000000u) {
    assert(!s->n && s->imm >= 14 && s->imm <= 19 && s->imm != 18);
    hint = op & 0x7fffffffu;
    op = 124;
  }
  // Value operations (op < 30) write to an unowned SSA destination slot;
  // explicit trap operations (op >= 30) pass dst = 0 without touching *out.
  assert(op >= 30 || !out->owner);
  const char *data = (const char *)(s->ids + s->n);
  // Only consuming operations carry a mask. Commit moves after all checks.
  const unsigned char *moves = NULL;
  const U *token = NULL;
  int loan = (op & BORROW_VALUE) != 0;
  int tagged = (op & REUSE_VALUE) != 0, taken = (op & TAKE_VALUE) != 0;
  int typed = (op & TYPED_VALUE) != 0, staged = (op & STAGE_ROW) != 0;
  int direct = (op & SHIKI_LAYOUT_DIRECT_ROW) != 0;
  int known = (op & SHIKI_LAYOUT_STATIC_DESC) != 0;
  op &= ~(BORROW_VALUE | REUSE_VALUE | TAKE_VALUE | TYPED_VALUE | STAGE_ROW |
          SHIKI_LAYOUT_STATIC_DESC | SHIKI_LAYOUT_DIRECT_ROW);
  if (op & 128) {
    op &= ~128u;
    moves = (const unsigned char *)data;
    data += ((size_t)s->n + 3) & ~(size_t)3;
  }
  // The source's field count for a read, the token's slot for a constructor.
  if (tagged) {
    token = (const U *)data;
    data += sizeof(U);
  }
  const Desc *shape = NULL;
  if (known) {
    int64_t offset;
    memcpy(&offset, data, sizeof offset);
    shape = (const Desc *)((const char *)s + offset);
    data = (const char *)(shape + 1);
    if (f->chunk->tape || !matches_shape(shape, r, s->ids)) shape = NULL;
  }
  // ADR 0420. A zero-argument Site ends at byte 28. A token or padding
  // completes the aligned prefix. No absolute relocations in the JIT pool.
  if (op == 261 || op == 262) {
    Header *literal = (Header *)(void *)(s->ids + 1);
    assert(!s->n && immortal(literal) && literal->strong == SIZE_MAX);
    if (token) release(f, &r[*token]);
    *out = (Slot){.kind = op == 261 ? TEXT : VARIANT, .owner = literal,
                  .word = literal->tag, .ptr = buffer(literal) + 1, .u.len = buffer(literal)->text_len};
    return 0;
  }
  // Field reads and indexing arrays of records need no other operands.
  if (op == 11) {
    Slot *source = &r[s->ids[0]];
    if (loan) {
      // A container around the source keeps the child. The next owner may get
      // the Slot of a source that dies here, so it must not stay behind.
      Slot child = borrow_slot(project(*source, s->imm));
      if (moves && moves[0]) release(f, source);
      *out = child;
      return 0;
    }
    if (token) {
      // Move the field out before its siblings and the owner go away.
      *out = take_field(f, source, (size_t)s->imm);
      detach(f, source, *token);
      return 0;
    }
    if (taken) {
      *out = take_field(f, source, (size_t)s->imm);
      return 0;
    }
    if (moves && moves[0]) {
      *out = take_field(f, source, (size_t)s->imm);
      release(f, source);
      return 0;
    }
    *out = retain(f, project(*source, s->imm));
    return 0;
  }
  if (op == 259) {
    detach(f, &r[s->ids[0]], (size_t)s->imm);
    return 0;
  }
  if (op == 15) {
    Slot *array = &r[s->ids[0]];
    size_t at = (size_t)r[s->ids[1]].word;
    if (at < array->u.len && array->kind == ARRAY && compact(storage(array->owner))) {
      const Desc *d = array->owner->desc;
      const char *p = (const char *)array->ptr + at * d->stride;
      Slot child = unpack_item(d, array->owner, p);
      // Nobody else can see a hole, and the update writes to this buffer.
      int whole = sole(array) && array->ptr == array->owner->fields &&
                  array->u.len == array->owner->len;
      if (loan) {
        *out = borrow_slot(child);
      } else if (d->storage == ROWS) {
        if (!detach_row(f, out, child, taken && whole)) goto oom;
      } else if (taken && d->storage == STRINGS && child.owner && whole) {
        // The consuming update fills this hole. A trap drops an empty view.
        ((View *)array->ptr)[at] = (View){0};
        *out = child;
      } else {
        *out = retain(f, child);
      }
      return 0;
    }
    if (at < array->u.len && array->kind == ARRAY && !text_options(*array) && lane_width(*array) == sizeof(Slot)) {
      const Slot *item = (const Slot *)array->ptr + at;
      *out = loan ? borrow_slot(*item) : taken ? take_item(f, array, at) : retain(f, *item);
      return 0;
    }
  }
  Slot zero = {0}, a = s->n ? r[s->ids[0]] : zero,
       b = s->n > 1 ? r[s->ids[1]] : zero, c = s->n > 2 ? r[s->ids[2]] : zero;
  int64_t x = a.word, y = b.word, z = 0;
  size_t n = s->n;
  Header *h;
  char msg[864];
#ifndef SHIKI_COMPILER_NUMBERS
  // 124/125 dispatch prelude trees. Bit 7 is the move mask.
  if (op == 126) return ad_begin(ctx, f, s);
  if (op == 127) return ad_end(ctx, f, s);
  if ((op == 48 || op == 123) && a.kind == FLOAT64 && a.inner &&
      f->chunk->tape && !f->chunk->tape->error)
    f->chunk->tape->error = ad_unsupported;
#endif
  if (op == 265) { // ad.stop_gradient preserves the primal bits only.
    *out = (Slot){.kind = FLOAT64, .word = a.word};
    return 0;
  }
  if (op == 79) {
    *out = (Slot){.kind = FLOAT64, .word = s->imm};
    return 0;
  }
  if ((op >= 82 && op <= 106) || (op >= 60 && op <= 78) || (op == 29 && is_real(a))) {
    *out = zero;
    out->kind = op == 60 || op == 77 ? INTEGER :
        op == 29 || op == 65 || op == 73 || op == 75 || op == 78 ? BOOLEAN : FLOAT64;
    out->word = rt_number(f->counts, op, x, y, s->imm, a.ptr, a.u.len);
#ifndef SHIKI_COMPILER_NUMBERS
    // The fallback materializes a Slot immediately. Preserve the original
    // sqrt result on tape, including its sign and payload.
    if (op == 83 && !a.inner) out->word = (int64_t)fmBits(canonical_nan(ad_float(*out)));
    if (f->chunk->tape) return ad_record(ctx, f, s, op, a, b, out);
#endif
    return 0;
  }
  if (op >= 22 && op <= 29) {
    *out = zero;
    return scalar(ctx, s, out, op, x, y);
  }
  switch (op) {
  // ADR 0342. A view owns a reference to the allocation, and ptr may
  // start inside it. No operation resizes a shared allocation.
  case 109: case 110: case 119: {
    if (op == 119 && a.kind == BYTE_ARRAY) {
      *out = retain(f, a);
      out->kind = OCTETS;
      return 0;
    }
    size_t len = op == 119 ? a.u.len : (size_t)x;
    if (len > INT32_MAX) goto oom;
    h = allocate(f, len, 1);
    if (!h) goto oom;
    unsigned char *bytes = (unsigned char *)h->fields;
    if (op == 109) memset(bytes, (unsigned char)y, len);
    if (op == 110) buffer(h)->text_len = 0;
    if (op == 119) {
      for (size_t i = 0; i < len; i++)
        bytes[i] = (unsigned char)array_item(a, i).word;
      record_copy(f->counts, len);
    }
    *out = zero;
    out->kind = OCTETS;
    out->owner = h;
    out->ptr = bytes;
    out->u.len = buffer(h)->text_len;
    return 0;
  }
  case 111: z = (int64_t)a.u.len; break;
  case 112:
    if ((uint64_t)y >= a.u.len) goto bounds;
    z = ((const unsigned char *)a.ptr)[y];
    break;
  case 113:
    if (y < 0 || c.word < y || (uint64_t)c.word > a.u.len) goto bounds;
    *out = loan ? borrow_slot(a) : retain(f, a);
    out->ptr = (const unsigned char *)a.ptr + y;
    out->u.len = (size_t)(c.word - y);
    return 0;
  case 114: case 115: {
    if ((uint64_t)y > a.u.len) goto bounds;
    size_t used = (size_t)y, add = op == 114 ? 1 : c.u.len;
    if (add > INT32_MAX || used > INT32_MAX - add) goto oom;
    size_t total = used + add;
    h = reserve_octets(f, a, used, total, total, out);
    if (!h) goto oom;
    unsigned char *dst = (unsigned char *)h->fields + used;
    if (op == 114) *dst = (unsigned char)c.word;
    else if (add) rt_move(f->counts, dst, c.ptr, add);
    out->u.len = total;
    return 0;
  }
  case 264:
    if (!build_text(f, s, out)) goto oom;
    return 0;
  case 263:
    *out = zero;
    out->kind = BOOLEAN;
    out->word = valid_utf8((const unsigned char *)a.ptr, a.u.len);
    return 0;
  case 117:
    if (loan) *out = borrow_slot(a);
    else if (!text_part(f, a, 0, a.u.len, out)) goto oom;
    out->kind = TEXT;
    return 0;
  case 116:
    *out = loan ? borrow_slot(a) : retain(f, a);
    out->kind = OCTETS;
    return 0;
  case 118:
    *out = loan ? borrow_slot(a) : retain(f, a);
    out->kind = BYTE_ARRAY;
    return 0;
#if defined(SHIKI_EXACT) || defined(SHIKI_JIT)
  case 108: {
#if defined(SHIKI_BIGINT_BINARY) || defined(SHIKI_JIT)
    // ADR 0431. Operands can be the same slot or overlapping views. A
    // fresh inline owner receives the result without mutating either input.
    extern size_t shiki_bigint_binary(const void *, size_t, const void *, size_t,
                                      const void *, size_t, void *, size_t);
    size_t left = b.u.len, right = c.u.len;
    if (left > (1u << 20) || right > (1u << 20)) {
      *out = (Slot){.kind = OCTETS};
      return 0;
    }
    // A product may need both magnitudes, a sum one extra limb, and
    // small results at most 20 decimal bytes including the minus sign.
    size_t cap = (left > right ? left : right) + 8;
    if (a.u.len == 3 && !memcmp(a.ptr, "mul", 3)) cap = left + right + 16;
    if (a.u.len == 7 && !memcmp(a.ptr, "compare", 7)) cap = 2;
    else if (cap < 20) cap = 20;
    // The provider borrows the entire destination as an initialized Rust slice.
    h = allocate_inline(f, sizeof(Buffer), cap, 1, 1);
    if (!h) goto oom;
    size_t len = shiki_bigint_binary(a.ptr, a.u.len, b.ptr, left, c.ptr, right, h->fields, cap);
    h->desc->storage = LIMBS;
    Slot result = {.kind = OCTETS, .owner = h, .ptr = h->fields, .u.len = len};
    // A remainder, short quotient or cancellation can be much smaller
    // than the operands. Apply the same retention bound as text slices.
    if (!len) {
      release(f, &result);
      *out = (Slot){.kind = OCTETS};
      return 0;
    }
    if (text_detached(result)) {
      Header *small = allocate_inline(f, sizeof(Buffer), len, 1, 1);
      if (small) rt_copy(f->counts, small->fields, result.ptr, len);
      release(f, &result);
      if (!small) goto oom;
      h = small;
      h->desc->storage = LIMBS;
    }
    buffer(h)->text_len = len;
    *out = (Slot){.kind = OCTETS, .owner = h, .ptr = h->fields, .u.len = len};
#else
    *out = (Slot){.kind = OCTETS};
#endif
    return 0;
  }
#endif
#ifdef SHIKI_PROVIDERS
  case 120: {
    ProviderBuffer reply = {0};
    U status = shiki_provider_v1_packet(a.ptr, a.u.len, &reply);
    h = reply.len < SIZE_MAX ? allocate(f, reply.len + 1, 1) : NULL;
    if (h) {
      unsigned char *dst = (unsigned char *)h->fields;
      dst[0] = (unsigned char)status;
      if (reply.len) rt_copy(f->counts, dst + 1, reply.data, reply.len);
    }
    shiki_provider_v1_free(&reply);
    if (!h) goto oom;
    *out = zero;
    out->kind = OCTETS;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = buffer(h)->text_len;
    return 0;
  }
#endif
  case 124: {
    // Direct prelude call. Only a moved, unborrowed root can be edited.
    // As with shiki_rt_frame, the callee consumes every transferred slot.
    const unsigned char *transfer = (const unsigned char *)data;
    int ok = 1;
    int kernel = (int)(s->imm & 255);
    switch (kernel) {
    case 1: case 2:
      ok = edit_tree(f, a, transfer[0] == 1, b, c, kernel == 2, out);
      break;
    case 3: *out = (Slot){.kind = INTEGER, .word = (int64_t)tree_size(a)}; break;
#ifndef SHIKI_NO_DEQUE
    case 20: case 21: case 22: case 23: case 24: case 25:
      ok = deque_edit(f, &r[s->ids[0]], transfer[0] == 1, b, kernel, out);
      break;
    case 26: *out = (Slot){.kind = INTEGER, .word = (int64_t)logical_len(a)}; break;
    case 27: case 28: case 29: {
      int found = y >= 0 && (uint64_t)y < logical_len(a);
      ok = deque_option(f, kernel == 27 ? 6 : kernel + 4, found,
                        found ? logical_field(a, (size_t)y) : zero, out);
      break;
    }
    case 30: {
      size_t count = (size_t)c.word;
      if ((uint64_t)y > logical_len(a) || count > logical_len(a) - (size_t)y) goto bounds;
      h = allocate(f, count, sizeof(Slot));
      if (!h) { ok = 0; break; }
      h->depth = 1;
      for (size_t j = 0; j < count; ++j) {
        Slot item = logical_field(a, (size_t)y + j);
        h->fields[h->len++] = retain(f, item);
        if (depth(item) >= h->depth) h->depth = depth(item) + 1;
      }
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = count};
      break;
    }
#endif
#ifndef SHIKI_NO_HEX
    case 40: case 41: ok = hex_result(f, a, kernel == 41, out); break;
#endif
#ifndef SHIKI_NO_VIEW
    case 42:
      if ((uint64_t)y >= a.u.len) goto bounds;
      *out = (Slot){.kind = INTEGER, .word = ((const unsigned char *)a.ptr)[y]};
      break;
    case 43:
      *out = (Slot){.kind = BOOLEAN, .word = (uint64_t)c.word <= a.u.len &&
          b.u.len <= a.u.len - (size_t)c.word &&
          (!b.u.len || !memcmp((const char *)a.ptr + c.word, b.ptr, b.u.len))};
      break;
    case 46: *out = retain(f, a); break;
    case 47:
      if (y < 0 || c.word < y || (uint64_t)c.word > a.u.len) goto bounds;
      *out = retain(f, a);
      if (y) out->ptr = (const unsigned char *)a.ptr + y;
      out->u.len = (size_t)(c.word - y);
      break;
    case 45: {
      const unsigned char *p = a.ptr;
      size_t lo = 0, hi = a.u.len;
      while (b.word && lo < hi && white_space(decoded(p + lo))) {
        do ++lo; while (lo < hi && (p[lo] & 0xc0) == 0x80);
      }
      while (c.word && hi > lo) {
        size_t j = hi - 1;
        while (j > lo && (p[j] & 0xc0) == 0x80) --j;
        if (!white_space(decoded(p + j))) break;
        hi = j;
      }
      *out = retain(f, a);
      if (lo) out->ptr = p + lo;
      out->u.len = hi - lo;
      break;
    }
    case 44: {
      const unsigned char *bytes = a.ptr;
      int64_t hit = -1;
      for (size_t j = 0; j <= a.u.len && b.u.len <= a.u.len - j; ++j) {
        if (!b.u.len || !memcmp(bytes + j, b.ptr, b.u.len)) {
          hit = (int64_t)j;
          if (!c.word) break;
        }
      }
      *out = (Slot){.kind = INTEGER, .word = hit < 0 ? -1 : (int64_t)scalars(bytes, (size_t)hit)};
      break;
    }
#endif
    case 18: ok = extreme_entry(f, a, y != 0, out); break;
    case 4: *out = (Slot){.kind = INTEGER, .word = char_offset(a, y)}; break;
    case 14: case 15: case 16: case 17: case 19: {
      // collect_buffer(lo, hi). Unsigned subtraction handles windows
      // spanning Int.MIN..Int.MAX without introducing an earlier trap.
      uint64_t count = !s->n ? hint : y > x ? (uint64_t)y - (uint64_t)x : 0;
      size_t cap = count <= 16777216 ? (size_t)count : 0;
      if (f->chunk->tape && (kernel == 15 || kernel == 16)) cap = 0;
      size_t width = kernel == 17 ? 1 : kernel == 16 ? sizeof(float) : sizeof(int64_t);
      h = cap ? allocate_lanes(f, cap, width) : NULL;
      if (h) {
        h->desc->storage = kernel == 14 ? int_lanes : kernel == 15 ? wide_lanes :
                           kernel == 16 ? f32_lanes : kernel == 17 ? bool_lanes : char_lanes;
      } else {
        // A hint is optional. A tight memory limit may still allow
        // incremental growth or a trap in the first callback.
        h = allocate(f, 0, sizeof(Slot));
        if (!h) goto oom;
      }
      h->depth = 1;
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
      break;
    }
    case 12: case 13: {
      // Map-only UTF-8 conversion. A miss here invokes the original decoder
      // (including all validation diagnostics) before any ownership transfer.
      Slot raw = kernel == 12 ? a : project(a, 0);
      if ((kernel == 12 && (raw.kind != BYTE_ARRAY || raw.u.len > 16777216)) ||
          (kernel == 13 && raw.kind != OCTETS) || !raw.owner ||
          !valid_utf8(raw.ptr, raw.u.len)) return 1;
      *out = loan ? borrow_slot(raw) : retain(f, raw);
      out->kind = NICHE_OK;
      out->inner = TEXT;
      out->word = 0;
      break;
    }
    default: assert(0); // prelude_value has the others.
    }
    for (size_t i = 0; i < n; ++i)
      if (transfer[i] == 1) release(f, &r[s->ids[i]]);
    if (!ok) goto oom;
    if (ok < 0) goto deep;
    return 0;
  }
  case 125:
    if (!prepare_order(f->counts, a)) goto oom;
    return 0;
  case TENSOR:
    return tensor_kernel(ctx, f, s, data, out, a, b);
#ifdef SHIKI_PROVIDERS
  case 107: {
    unsigned char *input = rt_malloc(f->counts, a.u.len ? a.u.len : 1);
    if (!input) goto oom;
    U status = 0;
    for (size_t i = 0; i < a.u.len; ++i) {
      int64_t byte = array_item(a, i).word;
      if ((uint64_t)byte > 255) status = 1;
      input[i] = (unsigned char)byte;
    }
    ProviderBuffer reply = {0};
    if (!status) status = shiki_provider_v1_packet(input, a.u.len, &reply);
    for (size_t i = 0; i < a.u.len; ++i) ((volatile unsigned char *)input)[i] = 0;
    free(input);
    h = reply.len < SIZE_MAX ? allocate(f, reply.len + 1, sizeof(Slot)) : NULL;
    if (h) {
      h->len = reply.len + 1;
      h->depth = 1;
      for (size_t i = 0; i < h->len; ++i) {
        h->fields[i] = zero;
        h->fields[i].kind = INTEGER;
        h->fields[i].word = i ? reply.data[i-1] : status;
      }
    }
    shiki_provider_v1_free(&reply);
    if (!h) goto oom;
    *out = zero;
    out->kind = ARRAY;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = h->len;
    return 0;
  }
#endif
  case FLOAT64:
  case CHARACTER:
  case UNIT:
  case INTEGER:
  case BOOLEAN:
  case TAG:
    *out = zero;
    out->kind = op;
    out->word = s->imm;
    out->ptr = data;
    return 0;
  case TEXT:
  case 20:
  case 21: {
    size_t left = op == TEXT ? (size_t)s->imm : a.u.len,
           right = op == 20 ? b.u.len : 0;
    *out = zero;
    if (op == 21 && (a.kind == BYTE_ARRAY || nullable_words(a) || text_options(a) || text_selection(a))) {
      *out = retain(f, a);
      return 0;
    }
    // The last reference to a range keeps its buffer: drop what lies outside
    // and close the gap. If that leaves most of a large buffer unused, a prefix
    // returns the rest (#1242), and any other range is copied instead. Both
    // keep repeated pops linear. Such a copy, or the copy of a range whose
    // buffer is shared, builds a new value: it counts as copy_bytes but not as
    // copy-on-write (ADR 0333).
    if (op == 21 && a.kind == ARRAY && moves && moves[0] && !a.borrowed && a.owner &&
        a.owner->layout == PAYLOAD_SEPARATE && unique(a.owner) &&
        (a.ptr == a.owner->fields || keeps_buffer(a.owner, left))) {
      h = a.owner;
      size_t width = lane_width(a),
             lo = (size_t)((const char *)a.ptr - (const char *)h->fields) / width;
      int packed = compact(storage(h));
      if (packed || width == sizeof(Slot)) {
        U dropped = 0;
        for (size_t i = 0; i < h->len; i++) {
          if (i == lo) i += left;
          if (i >= h->len) break;
          U k = child_depth(h, i) + 1;
          if (k > dropped) dropped = k;
          if (packed) drop_row(f, h, i);
          else release(f, &h->fields[i]);
        }
        h->len = left;
        if (lo || buffer(h)->text_len > left) buffer(h)->text_len = buffer(h)->ascii_prefix = 0;
        if (lo && left) rt_move(f->counts, h->fields, a.ptr, left * width);
        if (!left) h->depth = 1;
        else if (dropped >= h->depth && !(packed && h->desc->static_depth)) update_array_depth(h);
      } else {
        if (lo && left) rt_move(f->counts, h->fields, a.ptr, left * width);
        if (!left) h->depth = 1;
      }
      if (!keeps_buffer(h, left)) {
        // Without memory for a move, the larger buffer is still valid.
        size_t cap = left ? left : 1;
        void *fields = rt_realloc(f->counts, h->fields, cap * width);
        if (fields) {
          h->fields = fields;
          buffer(h)->capacity = cap;
        }
      }
      (void)take(&r[s->ids[0]]);
      out->kind = ARRAY;
      out->owner = h;
      out->ptr = h->fields;
      out->u.len = left;
      return 0;
    }
    if (op == 21 && a.kind == ARRAY && compact(storage(a.owner))) {
      h = new_elements(f, *a.owner->desc, left);
      if (!h) goto oom;
      clone_elements(f, h, a, left, 0);
      h->len = left;
      compact_depth(h);
      *out = array_view(h);
      return 0;
    }
    if (op == 21 && a.kind == ARRAY && lane_width(a) != sizeof(Slot)) {
      h = allocate(f, left, lane_width(a));
      if (!h) goto oom;
      h->desc->storage = storage(a.owner);
      h->depth = left ? a.owner->depth : 1;
      rt_copy(f->counts, h->fields, a.ptr, left * lane_width(a));
      out->kind = ARRAY;
    } else if (op == 21 && a.kind == ARRAY) {
      h = allocate(f, left, sizeof(Slot));
      if (!h)
        goto oom;
      // The elements left out may be the deepest ones.
      U d = 1;
      for (size_t i = 0; i < left; i++) {
        h->fields[i] = retain(f, logical_field(a, i));
        U k = depth(h->fields[i]) + 1;
        if (k > d) d = k;
      }
      record_copy(f->counts, left * sizeof(Slot));
      h->depth = d;
      h->len = left;
      out->kind = ARRAY;
    } else {
      if (right > SIZE_MAX - left)
        goto oom;
      h = a.owner;
      size_t total = left + right;
      if (op == 20 && (s->imm || (moves && moves[0])) && !a.borrowed &&
          h && unique(h) && a.ptr == h->fields && left == buffer(h)->text_len) {
        // Save a self/view offset before realloc invalidates either pointer.
        int alias = right && b.owner == h;
        size_t off = alias ? (size_t)((const char *)b.ptr - (char *)h->fields) : 0;
        if (!grow_text(f, h, left, total)) goto oom;
        if (right)
          rt_copy(f->counts, (char *)h->fields + left,
                 alias ? (char *)h->fields + off : b.ptr, right);
        buffer(h)->text_len = total;
        memset(&r[s->ids[0]], 0, sizeof(Slot));
      } else if (op == 20 && moves && moves[1] && h && immortal(h) &&
                 sole(&b) && b.owner->layout == PAYLOAD_BYTES &&
                 storage(b.owner) == short_text && b.ptr == b.owner->fields &&
                 right == buffer(b.owner)->text_len && total <= buffer(b.owner)->capacity) {
        // A literal prefix plus a fresh short string (e.g. a cache key).
        // Prepend in the moved suffix's inline space. The immortal prefix
        // cannot alias it. No allocation or other failure can follow.
        h = take(&r[s->ids[1]]).owner;
        if (right) rt_move(f->counts, (char *)h->fields + left, h->fields, right);
        if (left) rt_copy(f->counts, h->fields, a.ptr, left);
        // Every byte moved: forget what was known of the old positions.
        drop_index(h);
        buffer(h)->ascii_prefix = 0;
        buffer(h)->text_len = total;
      } else {
        h = allocate_text(f, total);
        if (!h)
          goto oom;
        if (f->counts && op == 20 && a.owner && !unique(a.owner)) cow(f->counts, left);
        if (left)
          rt_copy(f->counts, h->fields, op == TEXT ? data : a.ptr, left);
        if (right)
          rt_copy(f->counts, (char *)h->fields + left, b.ptr, right);
      }
      out->kind = TEXT;
    }
    out->ptr = h->fields;
    out->u.len = left + right;
    out->owner = h;
    return 0;
  }
  case ARRAY:
  case RECORD:
  case VARIANT:
  case ENV:
  case DYN: {
    // Scalar projections share the same two-word representation. Do not
    // retain an element owner after copying its lanes into an array.
    if (!f->chunk->tape && op == VARIANT && n == 2 && !strcmp(data, "@Complex") &&
        a.kind == FLOAT64 && b.kind == FLOAT64 && !a.inner && !b.inner) {
      h = allocate_pair(f);
      if (!h) goto oom;
      h->depth = 1;
      h->desc->storage = complex_lanes;
      *(ComplexPair *)h->fields = (ComplexPair){x, y};
      *out = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 2};
      return 0;
    }
    int homogeneous = op == ARRAY && n && !(a.kind == FLOAT64 && a.inner) &&
        (integer_lanes(a.kind) || is_real(a) || (a.kind == VARIANT && pair_storage(a)));
    for (size_t i = 1; homogeneous && i < n; ++i) {
      Slot v = r[s->ids[i]];
      homogeneous = v.kind == a.kind && !(v.kind == FLOAT64 && v.inner) &&
                    (v.kind != VARIANT || pair_storage(v));
    }
    if (homogeneous && integer_lanes(a.kind)) {
      // Small literal arrays are common as Map values. All lanes are
      // initialized here. One allocation suffices until the first growth.
      h = typed && n <= 8 ? allocate_inline(f, sizeof(Buffer), n, integer_width(a.kind), 0)
                          : allocate(f, n, integer_width(a.kind));
      if (!h) goto oom;
      h->desc->storage = integer_lanes(a.kind);
      h->depth = 1;
      for (size_t i = 0; i < n; ++i) write_integer(h, i, r[s->ids[i]].word);
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    if (homogeneous && is_real(a) && !f->chunk->tape) {
      int narrow = a.kind == FLOAT32;
      h = allocate(f, n, narrow ? sizeof(float) : sizeof(double));
      if (!h) goto oom;
      h->desc->storage = narrow ? f32_lanes : wide_lanes;
      h->depth = 1;
      for (size_t i = 0; i < n; ++i) write_real(h, i, r[s->ids[i]].word);
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    if (homogeneous && a.kind == VARIANT) {
      h = allocate(f, n, sizeof(ComplexPair));
      if (!h) goto oom;
      h->depth = 2;
      h->desc->storage = complex_lanes;
      for (size_t i = 0; i < n; ++i) {
        Slot *v = &r[s->ids[i]];
        ((ComplexPair *)h->fields)[i] = *(const ComplexPair *)v->ptr;
      }
      // A later operand can still refer to an earlier pair's owner.
      for (size_t i = 0; moves && i < n; ++i)
        if (moves[i]) release(f, &r[s->ids[i]]);
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    // WgTree caches only the maximum payload depth. WgMap adds
    // the collection level once, and prelude results are transparent.
    // WgBraun includes its item and both children without adding depth.
    // WgDeque and WgKeyHeap (or the array of its items) add one level.
    int tree = !shape && op == VARIANT && !strcmp(data, "@tree");
    U d = 0;
    for (size_t i = tree ? 3 : 0; i < n && !(shape && shape->static_depth); i++) {
      U k = depth(r[s->ids[i]]);
      if (k > d)
        d = k;
    }
    // ADR 0148. A cell is an opaque shared handle: count it as one level,
    // never its payload, which can change after construction.
    int cell = !shape && op == RECORD && !strcmp(data, "$Cell");
    if (!shape && op == RECORD && !strcmp(data, "@WgKeyHeap")) {
      // Its items are in one of the two. The array counts its own level.
      U flat = depth(r[s->ids[4]]);
      d = depth(r[s->ids[0]]) + 1;
      if (flat > d) d = flat;
    }
    else if (!shape && op == RECORD && !strcmp(data, "@WgEnumMap"))
      d = depth(r[s->ids[1]]);
    else if (shape) ++d;
    else if (cell || (op == RECORD && (!strcmp(data, "@WgSet") || !strcmp(data, "@WgEnumSet"))))
      d = 1;
    else if (op != DYN && !tree && !(op == VARIANT && (!strcmp(data, "@result") || !strcmp(data, "@braun"))))
      ++d;
    // Named cases count their logical payload record even when flattened.
    if (op == VARIANT && *data == ':') ++d;
    if (d > SHIKI_VALUE_DEPTH)
      goto deep;
    Desc desc;
    if (typed && !f->chunk->tape && op == ARRAY && n && element_desc(a, &desc)) {
      int same = 1;
      for (size_t i = 1; i < n && same; ++i) same = element_matches(&desc, r[s->ids[i]]);
      if (same) {
        h = new_elements(f, desc, n);
        if (!h) goto oom;
        for (size_t i = 0; i < n; ++i) {
          write_element(f, h, i, r[s->ids[i]]);
          ++h->len;
        }
        for (size_t i = 0; moves && i < n; ++i)
          if (moves[i]) release(f, &r[s->ids[i]]);
        *out = array_view(h);
        return 0;
      }
    }
    if (typed && !f->chunk->tape && (op == RECORD || op == VARIANT) &&
        (shape || typed_desc(&desc, data, r, s->ids, n))) {
      const Desc *layout = shape ? shape : &desc;
      Header *tmp = staged && (op == RECORD || (shape && (!*data || enum_shape(shape)))) ? (Header *)out->ptr : NULL;
      Slot *spent = token ? &r[*token] : NULL;
      if (spent && spent->kind == SPENT && spent->owner &&
          storage(spent->owner) == TYPED && spent->owner->desc->stride == layout->stride &&
          spent->owner->tag == n && !spent->owner->len && unique(spent->owner)) {
        h = take(spent).owner;
        set_shape(h, layout);
        if (f->counts) ++f->counts->reuse_hit_count;
      } else {
        h = allocate_shape(f, layout, tmp);
        if (!h) goto oom;
        if (spent && spent->kind == SPENT) release(f, spent);
      }
      h->depth = d;
      h->tag = (U)s->imm;
      if (direct && tmp == h && shape && !shape->refs) {
        // The next instruction consumes this array and this temporary.
        // No mutation before checking the view, bounds, shape and RC.
        const Slot *array = (const Slot *)(intptr_t)out->word;
        Header *dst = array->owner;
        if (out->u.len < array->u.len && array->kind == ARRAY && !array->borrowed &&
            dst && dst->layout == PAYLOAD_SEPARATE && dst->fields == array->ptr &&
            array->u.len == dst->len && storage(dst) == ROWS &&
            dst->desc->name == data && dst->desc->arity == shape->arity &&
            !dst->desc->refs && unique(dst))
          h->fields = element_at(dst, out->u.len);
      }
      pack_fields(f, h, r, s->ids, moves);
      *out = (Slot){.kind = op, .word = s->imm, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    // Keep mutable cells and growable arrays separate from fixed owners (#606).
    h = (op == ARRAY || cell) ? allocate(f, n, sizeof(Slot))
        : token ? reuse_fixed(f, &r[*token], n) : allocate_fixed(f, n);
    if (!h)
      goto oom;
    h->depth = d;
    h->desc->name = data;
    h->tag = (U)s->imm;
    for (size_t i = 0; i < n; i++)
      h->fields[h->len++] = moves && moves[i] ? take(&r[s->ids[i]])
                                             : retain(f, r[s->ids[i]]);
    *out = zero;
    out->kind = op;
    out->word = s->imm;
    out->owner = h;
    out->ptr = h->fields;
    // ADR 0148. A cell is a handle without structural children: equality,
    // ordering and traversal never descend into a payload that a take may
    // have emptied. Its header still owns the field for opcodes 256-258.
    out->u.len = cell ? 0 : n;
    return 0;
  }
  case CLOSURE:
    *out = moves && moves[0] ? take(&r[s->ids[0]]) : retain(f, a);
    out->kind = CLOSURE;
    out->word = s->imm;
    return 0;
  case 12:
    *out = zero;
    out->kind = BOOLEAN;
    out->word = x == s->imm;
    return 0;
  case 13:
    z = (int64_t)length(a);
    break;
  case 14:
    z = (int64_t)a.u.len;
    break;
  case 15:
    if ((uint64_t)y >= a.u.len)
      goto bounds;
    Slot item = logical_field(a, (size_t)y);
    *out = loan ? borrow_slot(item) : retain(f, item);
    return 0;
  case 16: {
    size_t lo = (size_t)y, hi = (size_t)c.word, len = a.u.len;
    int ok = a.kind == TEXT ? text_range(a, y, c.word, &lo, &hi, &len)
                            : y >= 0 && c.word >= y && (uint64_t)c.word <= len;
    if (!ok) {
      snprintf(msg, sizeof msg,
               "view %" PRId64 "..<%" PRId64 " out of bounds for length %zu", y,
               c.word, len);
      return report(ctx, s, 3, msg);
    }
    // A borrowed view (ADR 0252). It must not allocate: @no_alloc allows it.
    // `s[a..<b]` takes ownership with a separate copy. The last use of the
    // source moves its reference into the view (#659).
    *out = loan ? borrow_slot(a) : taken && !a.borrowed ? take(&r[s->ids[0]]) : retain(f, a);
    out->ptr = (const char *)a.ptr + lo * (a.kind == TEXT ? 1 : lane_width(a));
    out->u.len = hi - lo;
    return 0;
  }
  case 17:
  case 18: {
    int push = op == 18;
    if (!push && (uint64_t)y >= a.u.len)
      goto bounds;
    size_t at = push ? a.u.len : (size_t)y;
    Slot item = push ? b : c;
    U d = depth(item) + 1;
    if (d > SHIKI_VALUE_DEPTH)
      goto deep;
    n = a.u.len + (size_t)push;
    h = a.owner;
    if (typed || (h && compact(storage(h)))) {
      int done = write_compact(f, s, out, a, item, at, push, moves);
      if (done < 0) goto oom;
      if (done) return 0;
    }
    // A staged record must become an ordinary owner on the Slot fallback.
    if (staged_record(item)) {
      if (!own_staged(f, &item)) goto oom;
      r[s->ids[s->n - 1]] = item;
    }
    Storage integer = integer_lanes(item.kind);
    int pair = item.kind == VARIANT && pair_storage(item);
    int real = is_real(item) && !item.inner && !f->chunk->tape;
    // A different kind must materialize the old logical elements as Slots.
    // Width alone cannot distinguish Int from F64, or Bool from a byte view.
    if ((integer && (!a.u.len || storage(h) == integer ||
                     (a.kind == BYTE_ARRAY && item.kind == INTEGER))) ||
        (pair && (!a.u.len || pair_storage(a))) ||
        (real && (!a.u.len || (real_storage(a) &&
                  (storage(h) == f32_lanes) == (item.kind == FLOAT32))))) {
      ComplexPair value = {0};
      if (pair) value = *(const ComplexPair *)item.ptr;
      int narrow = item.kind == FLOAT32;
      Storage desc = integer ? integer : pair ? complex_lanes :
          narrow ? f32_lanes : wide_lanes;
      size_t width = integer ? integer_width(item.kind) : pair ? sizeof(ComplexPair) :
          narrow ? sizeof(float) : sizeof(double);
      if (s->imm && !a.borrowed && storage(h) == desc &&
          (h->layout == PAYLOAD_SEPARATE || h->layout == PAYLOAD_BYTES) &&
          unique(h) && a.ptr == h->fields) {
        if (n > buffer(h)->capacity) {
          size_t cap = n + n / 2;
          if (cap < n || cap > SIZE_MAX / width) goto oom;
          int small = h->layout == PAYLOAD_BYTES;
          void *next = small ? rt_malloc(f->counts, cap * width)
                             : rt_realloc(f->counts, h->fields, cap * width);
          if (!next) goto oom;
          if (small) {
            rt_copy(f->counts, next, h->fields, a.u.len * width);
            h->layout = PAYLOAD_SEPARATE;
          }
          h->fields = next;
          if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * width;
          buffer(h)->capacity = cap;
        }
        // The first element of an empty buffer.
        if (pair && h->depth < 2) h->depth = 2;
        if (moves && moves[0]) (void)take(&r[s->ids[0]]);
        else (void)retain(f, a);
      } else {
        // Copy or convert every old lane, then write the replacement or
        // appended lane before publishing. No spare capacity is exposed.
        h = allocate_lanes(f, n, width);
        if (!h) goto oom;
        h->desc->storage = desc;
        h->depth = pair ? 2 : 1;
        size_t copied = a.u.len * width;
        if (f->counts && a.u.len && !unique(a.owner)) cow(f->counts, copied);
        if (storage(h) == storage(a.owner)) {
          rt_copy(f->counts, h->fields, a.ptr, copied);
        } else {
          record_copy(f->counts, copied);
          if (integer) {
            for (size_t i = 0; i < a.u.len; ++i) write_integer(h, i, array_item(a, i).word);
          } else {
            for (size_t i = 0; i < a.u.len; ++i) write_real(h, i, real_at(a, i).word);
          }
        }
      }
      if (integer) write_integer(h, at, item.word);
      else if (pair) ((ComplexPair *)h->fields)[at] = value;
      else write_real(h, at, item.word);
      if (moves && moves[s->n - 1]) release(f, &r[s->ids[s->n - 1]]);
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    int rescan = !push && d < depth(a) && depth(logical_field(a, at)) + 1 == depth(a);
    // Only a separate payload may be reallocated in place.
    if (a.kind == ARRAY && !text_options(a) && lane_width(a) == sizeof(Slot) && s->imm && !a.borrowed &&
        h->layout == PAYLOAD_SEPARATE && unique(h) && a.ptr == h->fields && a.u.len == h->len) {
      if (n > buffer(h)->capacity) {
        size_t cap = n + n / 2;
        if (cap < n || cap > SIZE_MAX / sizeof(Slot))
          goto oom;
        Slot *p = rt_realloc(f->counts, h->fields, cap * sizeof(Slot));
        if (!p)
          goto oom;
        h->fields = p;
        if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * sizeof(Slot);
        buffer(h)->capacity = cap;
      }
      if (!push) {
        replace_child_depth(h, at, d - 1);
        release(f, &h->fields[at]);
      }
      if (moves && moves[0])
        (void)take(&r[s->ids[0]]);
      else
        (void)retain(f, a);
    } else {
      // All fallible work precedes the first retain. len stays zero
      // until the skipped Slot is installed below. Never scan capacity.
      h = allocate_fields(f, n, sizeof(Slot), 0);
      if (!h)
        goto oom;
      size_t copied = (n - 1) * sizeof(Slot);
      record_copy(f->counts, copied);
      if (f->counts && copied && !unique(a.owner)) cow(f->counts, copied);
      // Shared arrays of records already contain Slots. Decode only when
      // materializing a mixed array from packed lanes.
      if (!text_options(a) && lane_width(a) == sizeof(Slot)) {
        const Slot *src = a.ptr;
        for (size_t i = 0; i < a.u.len; i++)
          if (i != at) h->fields[i] = retain(f, src[i]);
      } else {
        for (size_t i = 0; i < a.u.len; i++)
          if (i != at) h->fields[i] = retain(f, logical_field(a, i));
      }
      h->depth = depth(a);
    }
    h->fields[at] = moves && moves[s->n - 1] ? take(&r[s->ids[s->n - 1]])
                                            : retain(f, item);
    h->len = n;
    if (rescan) update_array_depth(h);
    if (d > h->depth)
      h->depth = d;
    *out = zero;
    out->kind = ARRAY;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = n;
    return 0;
  }
  // array.flatten (ADR 0359): each operand is one part. Add up the
  // lengths, then allocate once. The parts are never put in an array, so
  // the result is exactly as deep as its deepest part.
  case 260: {
    size_t total = 0, at = 0;
    Slot head = zero;
    int same = 1;
    U d = 1;
    for (size_t i = 0; i < n; i++) {
      Slot row = r[s->ids[i]];
      if (!row.u.len) continue;
      if (row.u.len > SIZE_MAX - total) goto oom;
      if (!total) head = row;
      total += row.u.len;
      same = same && row.kind == ARRAY && head.kind == ARRAY && !nullable_words(row) &&
             !text_options(row) && !text_selection(row) && lane_width(row) == lane_width(head) &&
             storage(row.owner) == storage(head.owner);
      if (depth(row) > d) d = depth(row);
    }
    // Rows can hold one element type in different lanes: bytes and Int, or
    // F64 values that do and do not fit 32 bits. The widest lane holds both.
    Slot item = total ? logical_field(head, 0) : zero;
    int packed = same && total && !compact(storage(head.owner)) && lane_width(head) != sizeof(Slot);
    Storage integer = total && !packed ? integer_lanes(item.kind) : SLOT_STORAGE;
    int real = total && !packed && is_real(item) && !f->chunk->tape;
    size_t width = packed ? lane_width(head) : integer ? integer_width(item.kind)
        : real ? (item.kind == FLOAT32 ? sizeof(float) : sizeof(double)) : sizeof(Slot);
    h = allocate(f, total, width);
    if (!h) goto oom;
    h->depth = d;
    if (packed) h->desc->storage = storage(head.owner);
    else if (integer) h->desc->storage = integer;
    else if (real) h->desc->storage = item.kind == FLOAT32 ? f32_lanes : wide_lanes;
    for (size_t i = 0; i < n; i++) {
      Slot row = r[s->ids[i]];
      if (packed) {
        if (row.u.len) rt_copy(f->counts, (char *)h->fields + at * width, row.ptr, row.u.len * width);
        at += row.u.len;
        continue;
      }
      for (size_t j = 0; j < row.u.len; j++, at++) {
        Slot v = logical_field(row, j);
        if (integer) write_integer(h, at, v.word);
        else if (real) write_real(h, at, v.word);
        else h->fields[h->len++] = retain(f, v);
      }
    }
    if (!packed) record_copy(f->counts, total * width);
    *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = total};
    return 0;
  }
  // ADR 0148. A shared cell is opaque to the value printer. Only the
  // pure update callback owns the payload between take and write-back.
  case 256: case 257: case 258: {
    assert(a.kind == RECORD && a.owner && a.owner->len == 1);
    Slot *value = a.owner->fields;
    if (op == 257) {
      Slot next = retain(f, b);
      cell_lock();
      Slot old = *value;
      *value = next;
      a.owner->tag = 0;
      cell_unlock();
      release(f, &old);
      *out = zero;
    } else {
      cell_lock();
      int empty = a.owner->tag != 0;
      if (!empty) *out = op == 258 ? take(value) : retain(f, *value);
      if (op == 258) a.owner->tag = 1;
      cell_unlock();
      if (empty)
        return report(ctx, s, 9, "the Cell lost its value when an earlier update callback failed");
    }
    return 0;
  }
  case 19: {
#ifdef SHIKI_USER_C
    if (s->imm >= 4) return user_c_call(ctx, f, s);
#else
    if (s->imm >= 4) return report(ctx, s, 8, "invalid C operation");
#endif
    if (s->imm == 3) {
      const char *disabled = getenv("SHIKI_NO_DBG");
      if (disabled && !strcmp(disabled, "1"))
        return 0;
    }
    FILE *file = s->imm >= 2 ? stderr : stdout;
    Sink sink = {.counts = f->counts, .ctx = ctx, .stream = file};
    errno = 0;
#ifdef SHIKI_TASKS
    int relayed = file == stdout && task_running();
    if (relayed) sink.stream = NULL;
#endif
    if (!show(&sink, a) || (s->imm == 3 && n == 2 && !show(&sink, b))) {
      free(sink.buffer);
      goto oom;
    }
    if (s->imm)
      put_byte('\n', &sink);
#ifdef SHIKI_TASKS
    if (relayed) {
      int bad = task_print(&sink);
      free(sink.buffer);
      return bad ? report(ctx, s, 8, "console write failed") : 0;
    }
#endif
#ifndef SHIKI_JIT
    if (fflush(file) || ferror(file))
      sink.failed = 1;
#endif
    if (sink.failed) {
      int e = errno;
      clearerr(file);
      return report(ctx, s, 8, e ? strerror(e) : "console write failed");
    }
    return 0;
  }
  case 31: {
    const char *ops[] = {"==", "!=", "<", "<=", ">", ">="};
    char lhs[385], rhs[385];
    snprintf(lhs, sizeof lhs, "%" PRId64, x);
    snprintf(rhs, sizeof rhs, "%" PRId64, y);
#ifdef SHIKI_BOOTSTRAP_TEXT
    if (a.kind == FLOAT64)
      lhs[SHIKI_BOOTSTRAP_TEXT(x, (unsigned char *)lhs, sizeof lhs - 1)] = 0;
    if (b.kind == FLOAT64)
      rhs[SHIKI_BOOTSTRAP_TEXT(y, (unsigned char *)rhs, sizeof rhs - 1)] = 0;
#endif
    snprintf(msg, sizeof msg,
             "assertion failed: left %s right; left: %s, right: %s",
             ops[s->imm],
             a.kind == UNIT      ? "()"
             : a.kind == BOOLEAN ? (x ? "true" : "false")
                                 : lhs,
             b.kind == UNIT      ? "()"
             : b.kind == BOOLEAN ? (y ? "true" : "false")
                                 : rhs);
    return report(ctx, s, 9, msg);
  }
  case 32: {
    if (!n) {
      *out = zero;
      out->kind = TAG;
      out->word = s->imm;
      out->ptr = data;
      return 0;
    }
    if (!a.owner && a.kind != TEXT && a.kind != OCTETS && a.kind != ARRAY) {
      *out = zero;
      out->kind = INLINE;
      out->inner = a.kind;
      out->word = s->imm;
      out->ptr = data;
      out->u.len = (size_t)a.word;
      return 0;
    }
    U d = depth(a) + 1;
    if (d > SHIKI_VALUE_DEPTH)
      goto deep;
    *out = retain(f, a);
    out->kind = s->imm == 0 ? NICHE_OK : NICHE_ERR;
    out->inner = a.kind;
    out->word = s->imm;
    return 0;
  }
  case 33:
    // inner is the presence tag, even for a static ownerless string.
    if (!n) {
      *out = zero;
      out->kind = NICHE_OPT;
      return 0;
    } else {
      U d = depth(a) + 1;
      if (d > SHIKI_VALUE_DEPTH)
        goto deep;
      *out = retain(f, a);
      out->inner = a.kind;
      out->kind = NICHE_OPT;
      return 0;
    }
  case 36: // char.code
    z = x;
    break;
  case 37: // char.from
    if (x < 0 || x > 0x10ffff || (x >= 0xd800 && x <= 0xdfff))
      return report(ctx, s, 3, "invalid Unicode scalar");
    *out = zero;
    out->kind = CHARACTER;
    out->word = x;
    return 0;
  case 38: // Unicode White_Space
    *out = zero;
    out->kind = BOOLEAN;
    out->word = SHIKI_WHITE_SPACE(x);
    return 0;
  case 39:
    z = (int64_t)((uint64_t)x << ((uint64_t)y & 63));
    break;
  case 40:
    z = x >> ((uint64_t)y & 63);
    break;
  case 41:
    if (y < 0 || (uint64_t)y >= a.u.len)
      goto bounds;
    z = ((const unsigned char *)a.ptr)[y];
    break;
  case 42:
  case 43: {
    if (!value_compare(f->counts, a, b, op == 43, &z)) goto oom;
    if (op == 43)
      break;
    *out = zero;
    out->kind = BOOLEAN;
    out->word = z == 0;
    return 0;
  }
  case 44:
    *out = zero;
    out->kind = BOOLEAN;
    out->word = depth(a) < SHIKI_VALUE_DEPTH;
    return 0;
  case 45: {
    // WgFail carries the diagnostic code and the complete message.
    const char *text = a.ptr;
    U code = 9;
    if (a.u.len >= 9 && !memcmp(text, "SHK-R005 ", 9))
      code = 4;
    size_t skip = code == 4 ? 9 : 0;
    Trap trap = {code, s->span, text + skip, a.u.len - skip, ctx->frame};
    return shiki_rt_trap(ctx, &trap);
  }
  case 46:
  case 47: {
    size_t len = a.u.len;
    if (op == 46) {
      if (y < 0 || c.word < y || (uint64_t)c.word > len)
        goto bounds;
      if (loan) {
        *out = borrow_slot(a);
        out->ptr = (const char *)a.ptr + y;
        out->u.len = (size_t)(c.word - y);
      } else if (!text_part(f, a, (size_t)y, (size_t)c.word, out)) goto oom;
      return 0;
    }
    if (a.kind == BYTE_ARRAY) {
      *out = retain(f, a);
      out->kind = TEXT;
      return 0;
    }
    h = allocate_text(f, len);
    if (!h)
      goto oom;
    unsigned char *bytes = (unsigned char *)h->fields;
    for (size_t i = 0; i < len; ++i)
      bytes[i] = (unsigned char)array_item(a, i).word;
    record_copy(f->counts, len);
    *out = zero;
    out->kind = TEXT;
    out->owner = h;
    out->ptr = bytes;
    out->u.len = len;
    return 0;
  }
  case 51: z = x & y; break;
  case 52: z = x | y; break;
  case 53: z = x ^ y; break;
  case 54: case 55: case 56: case 57: case 58: case 80: case 81: {
    size_t lo = 0, hi = sizeof properties / sizeof properties[0];
    while (lo + 1 < hi) {
      size_t mid = lo + (hi - lo) / 2;
      if (properties[mid].start <= (uint32_t)x) lo = mid;
      else hi = mid;
    }
    *out = zero;
    out->kind = BOOLEAN;
    out->word = (properties[lo].mask >> (op >= 80 ? op - 75 : op - 54)) & 1;
    return 0;
  }
  case 59: // int.unsigned_text
  case 123: { // f64.fixed, or f64.exp_fixed when imm is 1
    char text[FIXED_CAP];
    size_t len = op == 59 ? (size_t)snprintf(text, sizeof text, "%" PRIu64, (uint64_t)x)
                 : s->imm ? scientific_text(x, y, text)
                          : fixed_text(x, y, text);
    if (!len) return report(ctx, s, 9, "SHK-R008 invalid Core primitive argument");
    h = allocate_text(f, len);
    if (!h) goto oom;
    rt_copy(f->counts, h->fields, text, len);
    *out = zero;
    out->kind = TEXT;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = len;
    return 0;
  }
  case 48:
  case 49:
  case 50: {
    /* `console.text` of a capture (imm 1, route 2) needs no more than shows
       that the text is over the 64 KiB of `Console.collect`. */
    Sink sink = {.counts = f->counts, .ctx = ctx, .limit = op == 48 && s->imm && b.word == 2 ? 65536 : 0};
    /* A case conversion makes at most 16 MiB, as in the interpreter. */
    const size_t limit = (size_t)16 << 20;
    size_t size = 0;
    int ok = op == 48 ? show(&sink, a) : change_case(&sink, a, op == 49, limit, &size);
    if (ok && !sink.failed && size > limit) {
      free(sink.buffer);
      snprintf(msg, sizeof msg, "String.%s output is %zu bytes, over the limit of %zu bytes (%zu MiB)",
               op == 49 ? "to_upper" : "to_lower", size, limit, limit >> 20);
      return report(ctx, s, 3, msg);
    }
    h = ok && !sink.failed ? allocate_text(f, sink.used) : NULL;
    if (h && sink.used) rt_copy(f->counts, h->fields, sink.buffer, sink.used);
    free(sink.buffer);
    if (!h) goto oom;
    *out = zero;
    out->kind = TEXT;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = sink.used;
    return 0;
  }
  case 34:
    /* IsVariant on a niche option: imm is 1 for `Some`, 0 for `None`. */
    *out = zero;
    out->kind = BOOLEAN;
    out->word = (a.owner != NULL) == (s->imm != 0);
    return 0;
  default:
    return report(ctx, s, (U)s->imm, data);
  }
  *out = zero;
  out->kind = INTEGER;
  out->word = z;
  return 0;
bounds:
  snprintf(msg, sizeof msg, "index %" PRId64 " out of bounds for length %zu", y,
           a.u.len);
  return report(ctx, s, 3, msg);
deep:
  return report(ctx, s, 4, "value depth limit exceeded");
oom:
  return report(ctx, s, 7, "allocation failed");
}
