#ifdef SHIKI_PROVIDERS
typedef struct { unsigned char *data; size_t len; } ProviderBuffer;
static U shiki_provider_v1_packet(const unsigned char *, size_t, ProviderBuffer *);
#endif

// Prepare a normal indirect call. Keep unrelated operations visible while
// forwarding, even when the selected binding is below another handler.
// Action 2 always runs before the caller takes its success or unwind edge.
U shiki_rt_effect(Context *ctx, Frame *f, const Site *s, Evidence *e, U action) {
  Evidence **head = &f->chunk->effects;
  Slot *callee = &f->slots[s->dst];
  if (action == 2) {
    if (e->masked) e->masked->busy = 0;
    else {
      assert(*head == e);
      *head = e->next;
    }
    memset(callee, 0, sizeof(*callee));
    return 0;
  }
  assert(!callee->owner);
  if (action == 0) {
    *e = (Evidence){*head, NULL, &f->slots[s->ids[1]], (U)s->imm, 0};
    *head = e;
    *callee = f->slots[s->ids[0]];
  } else {
    Evidence *h = *head;
    while (h && (h->busy || h->operation != (U)s->imm)) h = h->next;
    if (!h) return report(ctx, s, 11, (const char *)(s->ids + s->n));
    h->busy = 1;
    e->masked = h;
    *callee = *h->handler;
  }
  callee->borrowed = 1;
  return 0;
}

Frame *shiki_rt_frame(Context *ctx, Frame *parent, const Site *call,
                      Counts *counts, const Site *params) {
  size_t n = (size_t)params->imm;
  if (n > (SIZE_MAX - sizeof(Chunk) - sizeof(Frame)) / sizeof(Slot))
    goto oom;
  size_t bytes = sizeof(Frame) + n * sizeof(Slot);
  Chunk *chunk = parent ? parent->chunk : NULL;
  if (!chunk || bytes > chunk->capacity - chunk->used) {
    Chunk *next = chunk ? chunk->next : NULL;
    if (!next || next->capacity < bytes) {
      size_t cap = bytes < 256 * 1024 ? 256 * 1024 : bytes;
      Chunk *fresh = malloc(sizeof(Chunk) + cap);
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
      next = fresh;
    }
    // A reused segment must inherit the current dynamic scope anew.
    next->effects = chunk ? chunk->effects : NULL;
    chunk = next;
  }
  Frame *f = (Frame *)((char *)chunk->data + chunk->used);
  chunk->used += bytes;
  memset(f->slots, 0, n * sizeof(Slot));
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
#if defined(SHIKI_MAIN_RESULT) || defined(SHIKI_MAIN_OPTION)
static void check_main_result(Slot v);
#endif
void shiki_rt_finish(Frame *f, Frame *parent, const Site *call, int64_t *out,
                     U id, U move_result) {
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
      check_main_result(v);
#endif
    }
  }
  for (size_t i = f->n; i; --i)
    if (f->slots[i - 1].owner) release(f, &f->slots[i - 1]);
  chunk->used -= bytes;
  if (!parent) {
    while (chunk) {
      Chunk *next = chunk->next;
      free(chunk);
      chunk = next;
    }
  }
}
// Stage all parameters before dropping anything, including switch payloads.
// ids = [sources..., destinations..., dead registers...].
U shiki_rt_edge(Frame *f, const Site *s) {
  size_t n = (size_t)s->imm, payload = s->dst;
  Slot *tmp = f->slots + f->n - n;
  const unsigned char *moves = (const unsigned char *)(s->ids + s->n);
  // A single move can stage its value locally, even on a self-edge.
  if (n == 1 && !payload && moves[0]) {
    Slot v = take(&f->slots[s->ids[0]]);
    for (size_t i = 2; i < s->n; i++)
      if (f->slots[s->ids[i]].owner) release(f, &f->slots[s->ids[i]]);
    Slot *dest = &f->slots[s->ids[1]];
    if (dest->owner) release(f, dest);
    *dest = v;
    return 0;
  }
  for (size_t i = 0; i < n; i++) {
    Slot v = f->slots[s->ids[i]];
    tmp[i] = moves[i] ? v : retain(f, i < payload ? project(v, i) : v);
  }
  for (size_t i = 0; i < n; i++) {
    if (moves[i])
      memset(&f->slots[s->ids[i]], 0, sizeof(Slot));
  }
  for (size_t i = n * 2; i < s->n; i++)
    if (f->slots[s->ids[i]].owner) release(f, &f->slots[s->ids[i]]);
  for (size_t i = 0; i < n; i++) {
    Slot *dest = &f->slots[s->ids[n + i]];
    if (dest->owner) release(f, dest);
    *dest = tmp[i];
    memset(tmp + i, 0, sizeof(Slot));
  }
  return 0;
}
int64_t shiki_rt_word(Frame *f, U id, U method) {
  Slot v = f->slots[id];
  /* Niche option discriminant: derived from the owner, never a stored tag. */
  if (method == UINT32_MAX - 1)
    return v.owner != NULL;
  if (method != UINT32_MAX)
    return ((const U *)v.owner->descriptor)[method];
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
static double tensor_lane(Slot v, size_t i) {
  int64_t bits = is_real(v) ? v.word : logical_field(v, i).word;
  double x;
  memcpy(&x, &bits, sizeof x);
  return x;
}
static U tensor_kernel(Context *ctx, Frame *f, const Site *s, const char *op,
                       Slot *out, Slot a, Slot b) {
  size_t axes[8] = {0}, dims[8] = {0};
  size_t rank = a.kind == TENSOR ? tensor_axes((const char *)(intptr_t)a.word, axes) : 0;
  if (!strcmp(op, "data")) {
    *out = retain(f, a);
    out->kind = ARRAY;
    out->word = 0;
    return 0;
  }
  if (!strcmp(op, "shape")) {
    Header *h = allocate(f, rank, sizeof(Slot));
    if (!h) goto oom;
    h->depth = 1;
    h->len = rank;
    for (size_t i = 0; i < rank; ++i)
      h->fields[i] = (Slot){.kind = INTEGER, .word = (int64_t)axes[i]};
    *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = rank};
    return 0;
  }
  if (!strcmp(op, "sum") || !strcmp(op, "mean") || !strcmp(op, "max") || !strcmp(op, "item")) {
    int maximum = !strcmp(op, "max");
    double x = maximum ? -INFINITY : -0.0;
    for (size_t i = 0; i < a.u.len; ++i) {
      double y = tensor_lane(a, i);
      x = maximum ? fmax(x, y) : x + y;
    }
    if (!strcmp(op, "mean")) x /= (double)a.u.len;
    *out = (Slot){.kind = FLOAT64};
    memcpy(&out->word, &x, sizeof x);
    return 0;
  }
  const char *name = op + strlen(op) + 1;
  size_t count = 1, result_rank = tensor_axes(name, dims);
  for (size_t i = 0; i < result_rank; ++i) count *= dims[i];
  int narrow = name[8] == '3', input = !strcmp(op, "from_array");
  if (input && a.u.len != count)
    return report(ctx, s, 9, "SHK-R008 tensor element count mismatch");
  if ((input && !narrow) || !strcmp(op, "reshape") || !strcmp(op, "stop_gradient")) {
    *out = retain(f, a);
    out->kind = TENSOR;
    out->word = (intptr_t)name;
    return 0;
  }
  Header *h = allocate(f, count, narrow ? sizeof(float) : sizeof(double));
  if (!h) goto oom;
  h->depth = 1;
  h->descriptor = narrow ? narrow_lanes : wide_lanes;
  for (size_t i = 0; i < count; ++i) {
    double x;
    if (!strcmp(op, "zeros") || !strcmp(op, "ones")) x = !strcmp(op, "ones");
    else if (!strcmp(op, "transpose")) x = tensor_lane(a, (i % axes[0]) * axes[1] + i / axes[0]);
    else if (!strcmp(op, "matmul")) {
      x = 0.0;
      for (size_t j = 0; j < axes[1]; ++j)
        x += tensor_lane(a, i / dims[1] * axes[1] + j) * tensor_lane(b, j * dims[1] + i % dims[1]);
    } else {
      x = tensor_lane(a, i);
      if (!strcmp(op, "add")) x += tensor_lane(b, i);
      else if (!strcmp(op, "sub")) x -= tensor_lane(b, i);
      else if (!strcmp(op, "mul")) x *= tensor_lane(b, i);
      else if (!strcmp(op, "div")) x /= tensor_lane(b, i);
      else if (!strcmp(op, "neg")) x = -x;
      else if (!strcmp(op, "relu")) x = x <= 0 ? 0 : x;
      else if (!strcmp(op, "sqrt")) x = sqrt(x);
    }
    int64_t bits;
    memcpy(&bits, &x, sizeof bits);
    if (narrow) bits = SHIKI_BOOTSTRAP_NUMBERS(62, bits, 0, 0, NULL, 0);
    write_real(h, i, bits);
  }
  *out = (Slot){.kind = TENSOR, .word = (intptr_t)name, .owner = h,
                .ptr = h->fields, .u.len = count};
  return 0;
oom:
  return report(ctx, s, 7, "allocation failed");
}

U shiki_rt_value(Context *ctx, Frame *f, const Site *s, U op) {
  // Static traps have no operands or result and also serve frameless calls.
  if (op == 30) return report(ctx, s, (U)s->imm, (const char *)(s->ids + s->n));
  Slot *r = f->slots, *out = &r[s->dst];
  // Value operations (op < 30) write to an unowned SSA destination slot;
  // explicit trap operations (op >= 30) pass dst = 0 without touching *out.
  assert(op >= 30 || !out->owner);
  const char *data = (const char *)(s->ids + s->n);
  // Only consuming operations carry a mask. Commit moves after all checks.
  const unsigned char *moves = NULL;
  if (op & 128) {
    op &= ~128u;
    moves = (const unsigned char *)data;
    data += ((size_t)s->n + 3) & ~(size_t)3;
  }
  // Field reads and indexing arrays of records need no other operands.
  if (op == 11) {
    Slot *source = &r[s->ids[0]];
    *out = retain(f, project(*source, s->imm));
    if (moves && moves[0]) release(f, source);
    return 0;
  }
  if (op == 15) {
    Slot *array = &r[s->ids[0]];
    size_t at = (size_t)r[s->ids[1]].word;
    if (at < array->u.len && array->kind == ARRAY && lane_width(*array) == sizeof(Slot)) {
      *out = retain(f, ((const Slot *)array->ptr)[at]);
      return 0;
    }
  }
  Slot zero = {0}, a = s->n ? r[s->ids[0]] : zero,
       b = s->n > 1 ? r[s->ids[1]] : zero, c = s->n > 2 ? r[s->ids[2]] : zero;
  int64_t x = a.word, y = b.word, z = 0;
  size_t n = s->n;
  Header *h;
  char msg[864];
  if ((op >= 82 && op <= 106) || (op >= 60 && op <= 78) || (op == 29 && is_real(a))) {
    *out = zero;
    out->kind = op == 60 || op == 77 ? INTEGER :
        op == 29 || op == 65 || op == 73 || op == 75 || op == 78 ? BOOLEAN : FLOAT64;
    out->word = SHIKI_BOOTSTRAP_NUMBERS(op, x, y, s->imm, a.ptr, a.u.len);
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
    if (op == 110) h->text_len = 0;
    if (op == 119)
      for (size_t i = 0; i < len; i++)
        bytes[i] = (unsigned char)array_item(a, i).word;
    *out = zero;
    out->kind = OCTETS;
    out->owner = h;
    out->ptr = bytes;
    out->u.len = h->text_len;
    return 0;
  }
  case 111: z = (int64_t)a.u.len; break;
  case 112:
    if ((uint64_t)y >= a.u.len) goto bounds;
    z = ((const unsigned char *)a.ptr)[y];
    break;
  case 113:
    if (y < 0 || c.word < y || (uint64_t)c.word > a.u.len) goto bounds;
    *out = retain(f, a);
    out->ptr = (const unsigned char *)a.ptr + y;
    out->u.len = (size_t)(c.word - y);
    return 0;
  case 114: case 115: {
    if ((uint64_t)y > a.u.len) goto bounds;
    size_t used = (size_t)y, add = op == 114 ? 1 : c.u.len;
    if (add > INT32_MAX || used > INT32_MAX - add) goto oom;
    size_t total = used + add;
    h = a.owner;
    // Reserve only the unpublished suffix. A branch from a previously
    // extended prefix detaches, even when it has the same capacity.
    int reuse = h && a.ptr == h->fields && total <= h->capacity;
    if (reuse) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
      reuse = (size_t)_InterlockedCompareExchange64((volatile __int64 *)&h->text_len, total, used) == used;
#elif defined(SHIKI_PARALLEL)
      size_t expected = used;
      reuse = __atomic_compare_exchange_n(&h->text_len, &expected, total, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
#else
      reuse = h->text_len == used;
      if (reuse) h->text_len = total;
#endif
    }
    if (reuse) {
      *out = retain(f, a);
    } else {
      size_t cap = used < 8 ? 16 : used * 2;
      if (cap < total) cap = total;
      h = allocate(f, cap, 1);
      if (!h) goto oom;
      h->text_len = total;
      if (used) memcpy(h->fields, a.ptr, used);
      *out = zero;
      out->kind = OCTETS;
      out->owner = h;
      out->ptr = h->fields;
    }
    unsigned char *dst = (unsigned char *)h->fields + used;
    if (op == 114) *dst = (unsigned char)c.word;
    else if (add) memmove(dst, c.ptr, add);
    out->u.len = total;
    return 0;
  }
  case 116: case 117:
    *out = retain(f, a);
    out->kind = op == 116 ? OCTETS : TEXT;
    return 0;
  case 118:
    *out = retain(f, a);
    out->kind = BYTE_ARRAY;
    return 0;
#ifdef SHIKI_PROVIDERS
  case 120: {
    extern void shiki_provider_v1_free(ProviderBuffer *);
    ProviderBuffer reply = {0};
    U status = shiki_provider_v1_packet(a.ptr, a.u.len, &reply);
    h = reply.len < SIZE_MAX ? allocate(f, reply.len + 1, 1) : NULL;
    if (h) {
      unsigned char *dst = (unsigned char *)h->fields;
      dst[0] = (unsigned char)status;
      if (reply.len) memcpy(dst + 1, reply.data, reply.len);
    }
    shiki_provider_v1_free(&reply);
    if (!h) goto oom;
    *out = zero;
    out->kind = OCTETS;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = h->text_len;
    return 0;
  }
#endif
  case TENSOR: return tensor_kernel(ctx, f, s, data, out, a, b);
  case 108: exit(x >= 0 && x <= 255 ? (int)x : 1);
#ifdef SHIKI_PROVIDERS
  case 107: {
    extern void shiki_provider_v1_free(ProviderBuffer *);
    unsigned char *input = malloc(a.u.len ? a.u.len : 1);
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
    if (op == 21 && a.kind == BYTE_ARRAY) {
      *out = retain(f, a);
      return 0;
    }
    if (op == 21 && a.kind == ARRAY && lane_width(a) != sizeof(Slot)) {
      h = allocate(f, left, lane_width(a));
      if (!h) goto oom;
      h->descriptor = a.owner->descriptor;
      h->depth = a.owner->depth;
      memcpy(h->fields, a.ptr, left * lane_width(a));
      out->kind = ARRAY;
    } else if (op == 21 && a.kind == ARRAY) {
      h = allocate(f, left, sizeof(Slot));
      if (!h)
        goto oom;
      for (size_t i = 0; i < left; i++)
        h->fields[i] = retain(f, logical_field(a, i));
      h->depth = depth(a);
      h->len = left;
      out->kind = ARRAY;
    } else {
      if (right > SIZE_MAX - left)
        goto oom;
      h = a.owner;
      size_t total = left + right;
      if (op == 20 && (s->imm || (moves && moves[0])) && !a.borrowed &&
          h && unique(h) && a.ptr == h->fields && left == h->text_len) {
        // Save a self/view offset before realloc invalidates either pointer.
        int alias = right && b.owner == h;
        size_t off = alias ? (size_t)((const char *)b.ptr - (char *)h->fields) : 0;
        if (total > h->capacity) {
          size_t cap = h->capacity <= SIZE_MAX / 2 ? 2 * h->capacity : total;
          if (cap < total)
            cap = total;
          void *p = realloc(h->fields, cap);
          if (!p)
            goto oom;
          h->fields = p;
          h->capacity = cap;
        }
        if (right)
          memcpy((char *)h->fields + left,
                 alias ? (char *)h->fields + off : b.ptr, right);
        h->text_len = total;
        memset(&r[s->ids[0]], 0, sizeof(Slot));
      } else {
        h = allocate(f, total, 1);
        if (!h)
          goto oom;
        if (left)
          memcpy(h->fields, op == TEXT ? data : a.ptr, left);
        if (right)
          memcpy((char *)h->fields + left, b.ptr, right);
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
    if (op == VARIANT && n == 2 && !strcmp(data, "@Complex") &&
        a.kind == FLOAT64 && b.kind == FLOAT64) {
      h = allocate(f, 1, sizeof(ComplexPair));
      if (!h) goto oom;
      h->depth = 1;
      h->descriptor = complex_lanes;
      *(ComplexPair *)h->fields = (ComplexPair){x, y};
      *out = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 2};
      return 0;
    }
    int homogeneous = op == ARRAY && n &&
        (integer_lanes(a.kind) || is_real(a) || (a.kind == VARIANT && pair_storage(a)));
    for (size_t i = 1; homogeneous && i < n; ++i) {
      Slot v = r[s->ids[i]];
      homogeneous = v.kind == a.kind && (v.kind != VARIANT || pair_storage(v));
    }
    if (homogeneous && integer_lanes(a.kind)) {
      h = allocate(f, n, integer_width(a.kind));
      if (!h) goto oom;
      h->descriptor = integer_lanes(a.kind);
      h->depth = 1;
      for (size_t i = 0; i < n; ++i) write_integer(h, i, r[s->ids[i]].word);
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    if (homogeneous && is_real(a)) {
      int narrow = 1;
      for (size_t i = 0; i < n; ++i)
        if (!fits_narrow(r[s->ids[i]].word)) { narrow = 0; break; }
      h = allocate(f, n, narrow ? sizeof(float) : sizeof(double));
      if (!h) goto oom;
      h->descriptor = a.kind == FLOAT32 ? f32_lanes : narrow ? narrow_lanes : wide_lanes;
      h->depth = 1;
      for (size_t i = 0; i < n; ++i) write_real(h, i, r[s->ids[i]].word);
      *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
      return 0;
    }
    if (homogeneous && a.kind == VARIANT) {
      h = allocate(f, n, sizeof(ComplexPair));
      if (!h) goto oom;
      h->depth = 2;
      h->descriptor = complex_lanes;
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
    int tree = op == VARIANT && !strcmp(data, "@tree");
    U d = 0;
    for (size_t i = tree ? 3 : 0; i < n; i++) {
      U k = depth(r[s->ids[i]]);
      if (k > d)
        d = k;
    }
    if (op == RECORD && !strcmp(data, "$Cell"))
      d = 0;
    else if (op == RECORD && !strcmp(data, "@WgSet"))
      d = 1;
    else if (op != DYN && !tree && !(op == VARIANT && !strcmp(data, "@result")))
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
      h->fields[i] = moves && moves[i] ? take(&r[s->ids[i]])
                                      : retain(f, r[s->ids[i]]);
    *out = zero;
    out->kind = op;
    out->word = s->imm;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = n;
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
    *out = retain(f, logical_field(a, (size_t)y));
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
    *out = retain(f, a);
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
    const char *integer = integer_lanes(item.kind);
    int pair = item.kind == VARIANT && pair_storage(item);
    int real = is_real(item);
    // A different kind must materialize the old logical elements as Slots.
    // Width alone cannot distinguish Int from F64, or Bool from a byte view.
    if ((integer && (!a.u.len || h->descriptor == integer ||
                     (a.kind == BYTE_ARRAY && item.kind == INTEGER))) ||
        (pair && (!a.u.len || pair_storage(a))) ||
        (real && (!a.u.len || (real_storage(a) &&
                  (h->descriptor == f32_lanes) == (item.kind == FLOAT32))))) {
      ComplexPair value = {0};
      if (pair) value = *(const ComplexPair *)item.ptr;
      int narrow = real && (!a.u.len || single_lanes(h)) && fits_narrow(item.word);
      const char *desc = integer ? integer : pair ? complex_lanes :
          item.kind == FLOAT32 ? f32_lanes : narrow ? narrow_lanes : wide_lanes;
      size_t width = integer ? integer_width(item.kind) : pair ? sizeof(ComplexPair) :
          narrow ? sizeof(float) : sizeof(double);
      if (s->imm && !a.borrowed && h->descriptor == desc && unique(h) && a.ptr == h->fields) {
        if (n > h->capacity) {
          size_t cap = n + n / 2;
          if (cap < n || cap > SIZE_MAX / width) goto oom;
          void *next = realloc(h->fields, cap * width);
          if (!next) goto oom;
          h->fields = next;
          h->capacity = cap;
        }
        if (moves && moves[0]) (void)take(&r[s->ids[0]]);
        else (void)retain(f, a);
      } else {
        h = allocate(f, n, width);
        if (!h) goto oom;
        h->descriptor = desc;
        h->depth = pair ? 2 : 1;
        if (h->descriptor == a.owner->descriptor) {
          memcpy(h->fields, a.ptr, a.u.len * width);
        } else if (integer) {
          for (size_t i = 0; i < a.u.len; ++i) write_integer(h, i, array_item(a, i).word);
        } else {
          for (size_t i = 0; i < a.u.len; ++i) write_real(h, i, real_at(a, i).word);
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
    if (a.kind == ARRAY && lane_width(a) == sizeof(Slot) && s->imm && !a.borrowed &&
        unique(h) && a.ptr == h->fields && a.u.len == h->len) {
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
      if (moves && moves[0])
        (void)take(&r[s->ids[0]]);
      else
        (void)retain(f, a);
    } else {
      h = allocate(f, n, sizeof(Slot));
      if (!h)
        goto oom;
      // Shared arrays of records already contain Slots. Decode only when
      // materializing a mixed array from packed lanes.
      if (lane_width(a) == sizeof(Slot)) {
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
    *out = zero;
    out->kind = ARRAY;
    out->owner = h;
    out->ptr = h->fields;
    out->u.len = n;
    return 0;
  }
  // ADR 0148. A shared cell is opaque to the value printer. Only the
  // pure update callback owns the payload between take and write-back.
  case 124: case 125: case 126: {
    assert(a.kind == RECORD && a.owner && a.owner->len == 1);
    Slot *value = a.owner->fields;
    if (op == 125) {
      Slot next = retain(f, b);
      release(f, value);
      *value = next;
      a.owner->tag = 0;
      *out = zero;
    } else {
      if (a.owner->tag)
        return report(ctx, s, 9, "the Cell lost its value when an earlier update callback failed");
      *out = op == 126 ? take(value) : retain(f, *value);
      a.owner->tag = op == 126;
    }
    return 0;
  }
  case 19: {
    if (s->imm == 3) {
      const char *disabled = getenv("SHIKI_NO_DBG");
      if (disabled && !strcmp(disabled, "1"))
        return 0;
    }
    FILE *file = s->imm >= 2 ? stderr : stdout;
    Sink sink = {.ctx = ctx, .stream = file};
    errno = 0;
    if (!show(&sink, a) || (s->imm == 3 && n == 2 && !show(&sink, b)))
      goto oom;
    if (s->imm)
      put_byte('\n', &sink);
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
    if (!a.owner) {
      *out = zero;
      out->kind = INLINE;
      out->inner = a.kind;
      out->word = s->imm;
      out->ptr = data;
      out->u.payload = a.word;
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
    /* Null-pointer niche option: `None` is just a null owner and `Some(x)`
       moves x's slot unchanged (owner verified non-null by the ABI plan);
       neither writes a discriminant. */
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
    out->word = (x >= 9 && x <= 13) || x == 32 || x == 0x85 || x == 0xa0 ||
                x == 0x1680 || (x >= 0x2000 && x <= 0x200a) ||
                x == 0x2028 || x == 0x2029 || x == 0x202f ||
                x == 0x205f || x == 0x3000;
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
    if (!value_compare(a, b, op == 43, &z)) goto oom;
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
      len = (size_t)(c.word - y);
    }
    h = allocate(f, len, 1);
    if (!h)
      goto oom;
    unsigned char *bytes = (unsigned char *)h->fields;
    if (op == 46) {
      memcpy(bytes, (const unsigned char *)a.ptr + y, len);
    } else {
      for (size_t i = 0; i < len; ++i)
        bytes[i] = (unsigned char)array_item(a, i).word;
    }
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
  case 123: { // f64.fixed
    char text[FIXED_CAP];
    size_t len = op == 59 ? (size_t)snprintf(text, sizeof text, "%" PRIu64, (uint64_t)x)
                          : fixed_text(x, y, text);
    if (!len) return report(ctx, s, 9, "SHK-R008 invalid Core primitive argument");
    h = allocate(f, len, 1);
    if (!h) goto oom;
    memcpy(h->fields, text, len);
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
    Sink sink = {.ctx = ctx};
    int ok = op == 48 ? show(&sink, a) : change_case(&sink, a, op == 49);
    h = ok && !sink.failed ? allocate(f, sink.used, 1) : NULL;
    if (h && sink.used) memcpy(h->fields, sink.buffer, sink.used);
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
