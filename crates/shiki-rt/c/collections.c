Frame *shiki_rt_frame(Frame *parent, const Site *call, Counts *counts,
                      const Site *params) {
  if (params->imm < 0 ||
      (uint64_t)params->imm > (SIZE_MAX - sizeof(Frame)) / sizeof(Slot))
    return NULL;
  size_t n = (size_t)params->imm;
  Frame *f = calloc(1, sizeof(Frame) + n * sizeof(Slot));
  if (!f)
    return NULL;
  f->counts = counts;
  f->n = n;
  for (U i = 0; i < params->n; i++) {
    Slot v = parent->slots[call->ids[i]];
    if (!i && v.kind == DYN && call->imm == 2)
      v = v.owner->fields[0];
    const unsigned char *moves = (const unsigned char *)(call->ids + call->n);
    if (moves[i]) {
      f->slots[params->ids[i]] = v;
      memset(&parent->slots[call->ids[i]], 0, sizeof(Slot));
    } else
      f->slots[params->ids[i]] = retain(v);
  }
  return f;
}
void shiki_rt_finish(Frame *f, Frame *parent, const Site *call, int64_t *out,
                     U id) {
  if (id != UINT32_MAX) {
    Slot v = f->slots[id];
    if (parent)
      parent->slots[call->dst] = retain(v);
    else if (out)
      *out = v.word;
  }
  for (size_t i = f->n; i; --i)
    release(f, &f->slots[i - 1]);
  free(f);
}
// Stage all parameters before dropping anything, including switch payloads.
// ids = [sources..., destinations..., dead registers...].
U shiki_rt_edge(Frame *f, const Site *s) {
  size_t n = (size_t)s->imm, payload = s->dst;
  Slot *tmp = f->slots + f->n - n;
  for (size_t i = 0; i < n; i++) {
    Slot v = f->slots[s->ids[i]];
    tmp[i] = retain(i < payload ? v.owner->fields[i] : v);
  }
  for (size_t i = n * 2; i < s->n; i++)
    release(f, &f->slots[s->ids[i]]);
  for (size_t i = 0; i < n; i++) {
    Slot *dest = &f->slots[s->ids[n + i]];
    release(f, dest);
    *dest = tmp[i];
    memset(tmp + i, 0, sizeof(Slot));
  }
  return 0;
}
int64_t shiki_rt_word(Frame *f, U id, U method) {
  Slot v = f->slots[id];
  if (method != UINT32_MAX)
    return ((const U *)v.owner->descriptor)[method];
  return v.word;
}

U shiki_rt_value(Context *ctx, Frame *f, const Site *s, U op) {
  if (!f)
    return report(ctx, s, 7, "allocation failed");
  Slot *r = f->slots, *out = &r[s->dst];
  const char *data = (const char *)(s->ids + s->n);
  Slot zero = {0}, a = s->n ? r[s->ids[0]] : zero,
       b = s->n > 1 ? r[s->ids[1]] : zero, c = s->n > 2 ? r[s->ids[2]] : zero;
  int64_t x = a.word, y = b.word, z;
  size_t n = s->n;
  Header *h;
  char msg[160];
  if (op >= 22 && op <= 29)
    return scalar(ctx, s, out, op, x, y);
  switch (op) {
  case UNIT:
  case INTEGER:
  case BOOLEAN:
  case TAG:
    out->kind = op;
    out->word = s->imm;
    out->ptr = data;
    return 0;
  case TEXT:
  case 20:
  case 21: {
    size_t left = op == TEXT ? (size_t)s->imm : a.len,
           right = op == 20 ? b.len : 0;
    if (op == 21 && a.kind == ARRAY) {
      h = allocate(f, left, sizeof(Slot));
      if (!h)
        goto oom;
      for (size_t i = 0; i < left; i++)
        h->fields[i] = retain(((const Slot *)a.ptr)[i]);
      h->depth = depth(a);
      h->len = left;
      out->kind = ARRAY;
    } else {
      if (right > SIZE_MAX - left)
        goto oom;
      h = allocate(f, left + right, 1);
      if (!h)
        goto oom;
      memcpy(h->fields, op == TEXT ? data : a.ptr, left);
      if (right)
        memcpy((char *)h->fields + left, b.ptr, right);
      out->kind = TEXT;
    }
    out->ptr = h->fields;
    out->len = left + right;
    out->owner = h;
    return 0;
  }
  case ARRAY:
  case RECORD:
  case VARIANT:
  case ENV:
  case DYN: {
    U d = 0;
    for (size_t i = 0; i < n; i++) {
      U k = depth(r[s->ids[i]]);
      if (k > d)
        d = k;
    }
    if (op != DYN)
      ++d;
    if (d > SHIKI_VALUE_DEPTH)
      goto deep;
    h = allocate(f, n, sizeof(Slot));
    if (!h)
      goto oom;
    h->depth = d;
    h->len = n;
    h->descriptor = data;
    h->tag = (U)s->imm;
    for (size_t i = 0; i < n; i++)
      h->fields[i] = retain(r[s->ids[i]]);
    out->kind = op;
    out->word = s->imm;
    out->owner = h;
    out->ptr = h->fields;
    out->len = n;
    return 0;
  }
  case CLOSURE:
    *out = retain(a);
    out->kind = CLOSURE;
    out->word = s->imm;
    return 0;
  case 11:
    *out = retain(a.owner->fields[s->imm]);
    return 0;
  case 12:
    out->kind = BOOLEAN;
    out->word = x == s->imm;
    return 0;
  case 13:
    z = (int64_t)length(a);
    break;
  case 14:
    z = (int64_t)a.len;
    break;
  case 15:
    if ((uint64_t)y >= a.len)
      goto bounds;
    *out = retain(((const Slot *)a.ptr)[y]);
    return 0;
  case 16: {
    size_t len = length(a);
    if (y < 0 || c.word < y || (uint64_t)c.word > len) {
      snprintf(msg, sizeof msg,
               "view %" PRId64 "..<%" PRId64 " out of bounds for length %zu", y,
               c.word, len);
      return report(ctx, s, 3, msg);
    }
    size_t lo = offset(a, (size_t)y), hi = offset(a, (size_t)c.word);
    *out = retain(a);
    out->ptr = (const char *)a.ptr + lo * (a.kind == TEXT ? 1 : sizeof(Slot));
    out->len = hi - lo;
    return 0;
  }
  case 17:
  case 18: {
    int push = op == 18;
    if (!push && (uint64_t)y >= a.len)
      goto bounds;
    size_t at = push ? a.len : (size_t)y;
    Slot item = push ? b : c;
    U d = depth(item) + 1;
    if (d > SHIKI_VALUE_DEPTH)
      goto deep;
    n = a.len + (size_t)push;
    h = a.owner;
    int rescan = !push && d < h->depth && depth(h->fields[at]) + 1 == h->depth;
    if (s->imm && h->strong == 1) {
      if (n > h->capacity) {
        size_t cap = n + n / 2;
        if (cap < n || cap > SIZE_MAX / sizeof(Slot))
          goto oom;
        Slot *p = realloc(h->fields, cap * sizeof(Slot));
        if (!p)
          goto oom;
        h->fields = p;
        h->capacity = cap;
      }
      if (!push)
        release(f, &h->fields[at]);
      ++h->strong;
    } else {
      h = allocate(f, n, sizeof(Slot));
      if (!h)
        goto oom;
      for (size_t i = 0; i < a.len; i++)
        if (i != at)
          h->fields[i] = retain(a.owner->fields[i]);
      h->depth = depth(a);
    }
    h->fields[at] = retain(item);
    h->len = n;
    if (rescan) {
      h->depth = 1;
      for (size_t i = 0; i < n; i++) {
        U child = depth(h->fields[i]) + 1;
        if (child > h->depth)
          h->depth = child;
      }
    }
    if (d > h->depth)
      h->depth = d;
    out->kind = ARRAY;
    out->owner = h;
    out->ptr = h->fields;
    out->len = n;
    return 0;
  }
  case 19: {
    FILE *file = s->imm == 2 ? stderr : stdout;
    Sink sink = {ctx, file};
    if (!show(&sink, a))
      goto oom;
    if (s->imm)
      put_byte('\n', &sink);
    fflush(file);
    return 0;
  }
  case 31: {
    const char *ops[] = {"==", "!=", "<", "<=", ">", ">="};
    char lhs[32], rhs[32];
    snprintf(lhs, sizeof lhs, "%" PRId64, x);
    snprintf(rhs, sizeof rhs, "%" PRId64, y);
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
  default:
    return report(ctx, s, (U)s->imm, data);
  }
  out->kind = INTEGER;
  out->word = z;
  return 0;
bounds:
  snprintf(msg, sizeof msg, "index %" PRId64 " out of bounds for length %zu", y,
           a.len);
  return report(ctx, s, 3, msg);
deep:
  return report(ctx, s, 4, "value depth limit exceeded");
oom:
  return report(ctx, s, 7, "allocation failed");
}
