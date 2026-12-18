// Shared C99 value primitives. CLIF owns control flow and selects the
// live registers on each edge. No process-global JIT state.
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
U shiki_rt_version(void) { return SHIKI_RT_ABI_VERSION; }
U shiki_rt_check_abi(U expected) { return expected == SHIKI_RT_ABI_VERSION; }
typedef struct Header Header;
typedef struct Slot Slot;
struct Slot {
  int64_t word;
  U kind;
  Header *owner;
  const void *ptr;
  size_t len;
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
  TAG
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
  size_t alloc_count, free_count;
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

static Slot retain(Slot v) {
  if (v.owner)
    ++v.owner->strong;
  return v;
}
static void release(Frame *f, Slot *v) {
  Header *h = v->owner;
  memset(v, 0, sizeof(*v));
  if (!h || --h->strong)
    return;
  while (h) {
    Header *next = h->pending;
    for (size_t i = h->len; i; --i) {
      Header *child = h->fields[i - 1].owner;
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
static U depth(Slot v) { return v.owner ? v.owner->depth : (v.kind == TAG); }
static U report(Context *ctx, const Site *s, U code, const char *msg) {
  Trap t = {code, s->span, msg, strlen(msg), ctx->frame};
  return shiki_rt_trap(ctx, &t);
}
