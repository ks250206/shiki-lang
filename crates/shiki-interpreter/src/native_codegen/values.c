// Shared C99 value primitives. CLIF owns control flow and selects the
// live registers on each edge. No process-global JIT state.
#include <assert.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef SHIKI_JIT
typedef uint32_t U;
typedef struct {
  U file, start, end;
} Span;
typedef struct {
  U code;
  Span span;
  const char *message;
  size_t len;
  U frame;
} Trap;
typedef struct {
  U depth;
  const void *cancel;
  U frame;
} Context;
#define shiki_rt_trap shiki_jit_trap
extern U shiki_rt_trap(Context *, const Trap *);
#endif
typedef struct Header Header;
typedef struct Slot Slot;
struct Slot {
  int64_t word;
  U kind, borrowed, inner;
  Header *owner;
  const void *ptr;
  union {
    size_t len;
    int64_t payload;
  } u;
};
enum {
  UNIT,
  INTEGER,
  BOOLEAN,
  TEXT,
  ARRAY,
  RECORD,
  VARIANT,
  ENV,
  CLOSURE,
  DYN,
  TAG,
  INLINE,
  /* Null-pointer niche `Option[T]` (T: String/Array/non-Option boxed ADT).
     No discriminant is stored: `owner == NULL` is `None` and
     `owner != NULL` is `Some(x)`, with x's own fields kept in place. */
  NICHE_OPT,
  NICHE_OK,
  NICHE_ERR
};
struct Header {
  size_t strong;
  U tag, depth;
  size_t len, capacity;
  const char *descriptor;
  Header *pending;
  Slot *fields;
};
typedef struct {
  size_t alloc_count, free_count, retain_count, release_count;
} Counts;
typedef struct {
  Counts *counts;
  size_t n;
  Slot slots[];
} Frame;
// A constant site record in the module. Operand ids precede literal bytes.
typedef struct {
  int64_t imm;
  Span span;
  U dst, n;
  U ids[];
} Site;

static Slot take(Slot *src) {
  Slot v = *src;
  memset(src, 0, sizeof(*src));
  return v;
}
static Slot retain(Frame *f, Slot v) {
  v.borrowed = 0;
  if (v.owner) {
    ++v.owner->strong;
    if (f->counts)
      ++f->counts->retain_count;
  }
  return v;
}
static void release(Frame *f, Slot *v) {
  Header *h = v->borrowed ? NULL : v->owner;
  if (h && f->counts)
    ++f->counts->release_count;
  memset(v, 0, sizeof(*v));
  if (!h || --h->strong)
    return;
  while (h) {
    Header *next = h->pending;
    for (size_t i = h->len; i; --i) {
      Header *child = h->fields[i - 1].owner;
      if (child && f->counts)
        ++f->counts->release_count;
      if (child && !--child->strong) {
        child->pending = next;
        next = child;
      }
    }
    free(h->fields);
    free(h);
    if (f->counts)
      ++f->counts->free_count;
    h = next;
  }
}
static Header *allocate(Frame *f, size_t n, size_t stride) {
  Header *h = calloc(1, sizeof(*h));
  if (!h)
    return NULL;
  h->fields = calloc(n ? n : 1, stride);
  if (!h->fields) {
    free(h);
    return NULL;
  }
  if (f->counts)
    ++f->counts->alloc_count;
  h->strong = 1;
  h->capacity = n;
  return h;
}
static int is_niche(U kind) {
  return kind == NICHE_OK || kind == NICHE_ERR;
}
/* `Some(x)` of a null-pointer niche option: decided by the owner alone. */
static int niche_some(Slot v) { return v.kind == NICHE_OPT && v.owner; }
static U depth(Slot v) {
  if (v.kind == NICHE_OPT)
    return v.owner ? v.owner->depth + 1 : 1;
  if (is_niche(v.kind))
    return v.owner->depth + 1;
  if (v.owner)
    return v.owner->depth;
  return v.kind == TAG || v.kind == INLINE;
}
static Slot project(Slot v, size_t i) {
  Slot out = {0};
  if (v.kind == INLINE) {
    out.kind = v.inner;
    out.word = v.u.payload;
    return out;
  }
  if (v.kind == NICHE_OPT) {
    /* The payload's own word is untouched by `Some`, so it is moved back. */
    out = v;
    out.kind = v.inner;
    out.inner = 0;
    return out;
  }
  if (is_niche(v.kind)) {
    out.kind = v.inner;
    out.word = (int64_t)v.owner->tag;
    out.owner = v.owner;
    out.ptr = v.ptr;
    out.u.len = v.u.len;
    return out;
  }
  return v.owner->fields[i];
}
static U report(Context *ctx, const Site *s, U code, const char *msg) {
  Trap t = {code, s->span, msg, strlen(msg), ctx->frame};
  return shiki_rt_trap(ctx, &t);
}
static size_t offset(Slot v, size_t i) {
  if (v.kind != TEXT)
    return i;
  const unsigned char *p = v.ptr;
  size_t k = 0;
  while (k < v.u.len && i) {
    do {
      ++k;
    } while (k < v.u.len && (p[k] & 192) == 128);
    --i;
  }
  return k;
}
static size_t length(Slot v) {
  if (v.kind != TEXT)
    return v.u.len;
  const unsigned char *p = v.ptr;
  size_t n = 0;
  for (size_t i = 0; i < v.u.len; i++)
    n += (p[i] & 192) != 128;
  return n;
}
typedef struct {
  Context *ctx;
  FILE *stream;
} Sink;
#ifdef SHIKI_JIT
extern void shiki_jit_write(Context *, const void *, size_t);
extern void shiki_jit_write_err(const void *, size_t);
#endif
static void write_bytes(Sink *sink, const void *p, size_t len) {
#ifdef SHIKI_JIT
  if (sink->stream == stdout) {
    shiki_jit_write(sink->ctx, p, len);
    return;
  }
  // Rust's stderr, like its stdout, writes raw bytes: the CRT's text-mode
  // stream would turn "\n" into "\r\n" on Windows.
  if (sink->stream == stderr) {
    shiki_jit_write_err(p, len);
    return;
  }
#endif
  fwrite(p, 1, len, sink->stream);
}
static void put_byte(int c, Sink *sink) {
  unsigned char b = (unsigned char)c;
  write_bytes(sink, &b, 1);
}
static void put_string(const char *s, Sink *sink) {
  write_bytes(sink, s, strlen(s));
}
static void put_control(Sink *sink, unsigned c) {
  char text[16];
  snprintf(text, sizeof text, "\\u{%x}", c);
  put_string(text, sink);
}
static void put_int(Sink *sink, int64_t i) {
  char text[32];
  snprintf(text, sizeof text, "%" PRId64, i);
  put_string(text, sink);
}
static void print_text(Sink *file, Slot v, int nested) {
  const unsigned char *p = v.ptr;
  if (!nested) {
    write_bytes(file, p, v.u.len);
    return;
  }
  put_byte('"', file);
  for (size_t i = 0; i < v.u.len; i++) {
    unsigned c = p[i];
    switch (c) {
    case '\\':
    case '"':
      put_byte('\\', file);
      put_byte((int)c, file);
      break;
    case '\n':
      put_string("\\n", file);
      break;
    case '\r':
      put_string("\\r", file);
      break;
    case '\t':
      put_string("\\t", file);
      break;
    case 0:
      put_string("\\0", file);
      break;
    default:
      if (c == 194 && i + 1 < v.u.len && p[i + 1] < 160)
        c = p[++i];
      if (c < 32 || c == 127 || (c >= 128 && c < 160 && i && p[i - 1] == 194))
        put_control(file, c);
      else
        put_byte((int)c, file);
    }
  }
  put_byte('"', file);
}
// Iterative traversal also handles a value near the depth limit.
static int show(Sink *file, Slot root) {
  typedef struct {
    Slot v;
    size_t i;
    const char *name;
  } Cursor;
  Cursor *stack = calloc((size_t)depth(root) + 2, sizeof(Cursor));
  if (!stack)
    return 0;
  size_t top = 0;
  stack[0].v = root;
  for (;;) {
    Cursor *c = &stack[top];
    Slot v = c->v;
    if (!c->i)
      switch (v.kind) {
      case UNIT:
        put_string("()", file);
        break;
      case INTEGER:
        put_int(file, v.word);
        break;
      case BOOLEAN:
        put_string(v.word ? "true" : "false", file);
        break;
      case TEXT:
        print_text(file, v, top != 0);
        break;
      case CLOSURE:
        put_string("<function>", file);
        break;
      case TAG:
        put_string(v.ptr, file);
        break;
      case INLINE:
        put_string(v.ptr, file);
        put_byte('(', file);
        break;
      case NICHE_OPT:
        put_string(v.owner ? "Some(" : "None", file);
        break;
      case NICHE_OK:
        put_string("Ok(", file);
        break;
      case NICHE_ERR:
        put_string("Err(", file);
        break;
      case ARRAY:
        put_byte('[', file);
        break;
      case VARIANT:
      case RECORD:
        c->name = v.owner->descriptor;
        put_string(c->name, file);
        c->name += strlen(c->name) + 1;
        if (v.kind == RECORD)
          put_string(v.u.len ? " { " : " {}", file);
        else if (v.u.len)
          put_byte('(', file);
        break;
      default:
        break;
      }
    if (v.kind == DYN) {
      c->v = v.owner->fields[0];
      continue;
    }
    if ((v.kind == INLINE || is_niche(v.kind) || niche_some(v)) && !c->i) {
      c->i = 1;
      Cursor child = {project(v, 0), 0, NULL};
      stack[++top] = child;
      continue;
    }
    if ((v.kind == ARRAY || v.kind == RECORD || v.kind == VARIANT) &&
        c->i < v.u.len) {
      size_t k = c->i++;
      if (k)
        put_string(", ", file);
      if (v.kind == RECORD) {
        k = strtoul(c->name, NULL, 10);
        c->name += strlen(c->name) + 1;
        put_string(c->name, file);
        put_string(": ", file);
        c->name += strlen(c->name) + 1;
      }
      Cursor child = {((const Slot *)v.ptr)[k], 0, NULL};
      stack[++top] = child;
      continue;
    }
    if (v.kind == ARRAY)
      put_byte(']', file);
    if ((v.kind == VARIANT && v.u.len) || v.kind == INLINE || is_niche(v.kind) ||
        niche_some(v))
      put_byte(')', file);
    if (v.kind == RECORD && v.u.len)
      put_string(" }", file);
    if (!top)
      break;
    --top;
  }
  free(stack);
  return 1;
}

Frame *shiki_rt_frame(Context *ctx, Frame *parent, const Site *call,
                      Counts *counts, const Site *params) {
  size_t n = (size_t)params->imm;
  Frame *f = n <= (SIZE_MAX - sizeof(Frame)) / sizeof(Slot)
                 ? calloc(1, sizeof(Frame) + n * sizeof(Slot))
                 : NULL;
  if (!f) {
    report(ctx, params, 7, "allocation failed");
    return NULL;
  }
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
}
void shiki_rt_finish(Frame *f, Frame *parent, const Site *call, int64_t *out,
                     U id, U move_result) {
  if (id != UINT32_MAX) {
    Slot v = f->slots[id];
    if (parent)
      parent->slots[call->dst] = move_result ? take(&f->slots[id]) : retain(f, v);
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
  const unsigned char *moves = (const unsigned char *)(s->ids + s->n);
  for (size_t i = 0; i < n; i++) {
    Slot v = f->slots[s->ids[i]];
    tmp[i] = moves[i] ? v : retain(f, i < payload ? project(v, i) : v);
  }
  for (size_t i = 0; i < n; i++) {
    if (moves[i])
      memset(&f->slots[s->ids[i]], 0, sizeof(Slot));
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
  /* Niche option discriminant: derived from the owner, never a stored tag. */
  if (method == UINT32_MAX - 1)
    return v.owner != NULL;
  if (method != UINT32_MAX)
    return ((const U *)v.owner->descriptor)[method];
  return v.word;
}
const int64_t *shiki_rt_seq(Frame *f, U id, size_t *len, size_t *stride) {
  Slot v = f->slots[id];
  *len = v.u.len;
  *stride = sizeof(Slot);
  return (const int64_t *)v.ptr;
}
void shiki_rt_set_int(Frame *f, U id, int64_t word) {
  Slot zero = {0};
  f->slots[id] = zero;
  f->slots[id].kind = INTEGER;
  f->slots[id].word = word;
}

U shiki_rt_value(Context *ctx, Frame *f, const Site *s, U op) {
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
  Slot zero = {0}, a = s->n ? r[s->ids[0]] : zero,
       b = s->n > 1 ? r[s->ids[1]] : zero, c = s->n > 2 ? r[s->ids[2]] : zero;
  int64_t x = a.word, y = b.word, z = 0;
  size_t n = s->n;
  Header *h;
  char msg[160];
  switch (op) {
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
    if (op == 21 && a.kind == ARRAY) {
      h = allocate(f, left, sizeof(Slot));
      if (!h)
        goto oom;
      for (size_t i = 0; i < left; i++)
        h->fields[i] = retain(f, ((const Slot *)a.ptr)[i]);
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
    out->u.len = left + right;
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
    if (d > 100000)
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
  case 11:
    *out = retain(f, a.owner->fields[s->imm]);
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
    *out = retain(f, ((const Slot *)a.ptr)[y]);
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
    out->ptr = (const char *)a.ptr + lo * (a.kind == TEXT ? 1 : sizeof(Slot));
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
    if (d > 100000)
      goto deep;
    n = a.u.len + (size_t)push;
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
      if (moves && moves[0])
        (void)take(&r[s->ids[0]]);
      else
        (void)retain(f, a);
    } else {
      h = allocate(f, n, sizeof(Slot));
      if (!h)
        goto oom;
      for (size_t i = 0; i < a.u.len; i++)
        if (i != at)
          h->fields[i] = retain(f, a.owner->fields[i]);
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
  case 22:
  case 23:
  case 24: {
    uint64_t u = (uint64_t)x, v = (uint64_t)y;
    if (op == 22) {
      z = (int64_t)(u + v);
      if (((x ^ z) & (y ^ z)) < 0)
        goto overflow;
    }
    if (op == 23) {
      z = (int64_t)(u - v);
      if (((x ^ y) & (x ^ z)) < 0)
        goto overflow;
    }
    if (op == 24) {
      uint64_t ax = x < 0 ? 0 - u : u, ay = y < 0 ? 0 - v : v;
      if (ay && ax > ((uint64_t)INT64_MAX + ((x < 0) != (y < 0))) / ay)
        goto overflow;
      z = (int64_t)(u * v);
    }
    break;
  }
  case 25:
  case 26:
    if (!y)
      return report(ctx, s, 2, "division by zero");
    if (x == INT64_MIN && y == -1)
      goto overflow;
    z = op == 25 ? x / y : x % y;
    break;
  case 27:
    if (x == INT64_MIN)
      goto overflow;
    z = -x;
    break;
  case 28:
    *out = zero;
    out->kind = BOOLEAN;
    out->word = !x;
    return 0;
  case 29:
    *out = zero;
    out->kind = BOOLEAN;
    out->word = s->imm == 0   ? x == y
                : s->imm == 1 ? x != y
                : s->imm == 2 ? x < y
                : s->imm == 3 ? x <= y
                : s->imm == 4 ? x > y
                              : x >= y;
    return 0;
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
    if (d > 100000)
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
      if (d > 100000)
        goto deep;
      *out = retain(f, a);
      out->inner = a.kind;
      out->kind = NICHE_OPT;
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
overflow:
  return report(ctx, s, 1, "integer overflow");
deep:
  return report(ctx, s, 4, "value depth limit exceeded");
oom:
  return report(ctx, s, 7, "allocation failed");
}
