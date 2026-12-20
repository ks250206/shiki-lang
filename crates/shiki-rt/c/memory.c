#include <assert.h>
// Shared C99 value primitives. CLIF owns control flow and selects the
// live registers on each edge. No process-global JIT state.
#include <errno.h>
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
  NICHE_ERR,
  OCTETS,
  BYTE_ARRAY, // Array[Int] retaining an immutable OCTETS view
  CHARACTER = 35, FLOAT64 = 79
};
struct Header {
  size_t strong;
  U tag, depth;
  // len counts owned child slots only. Text has no children.
  size_t len, capacity, text_len;
  const char *descriptor;
  Header *pending;
  Slot *fields;
};
typedef struct {
  size_t alloc_count, free_count, retain_count, release_count;
} Counts;
// Each root invocation owns its chain, including JIT and embedded entries.
// Keep Context ABI v3 unchanged. Frame and Slot have 8-byte alignment.
typedef struct Chunk {
  struct Chunk *next;
  size_t used, capacity;
  int64_t data[];
} Chunk;
typedef struct Frame {
  struct Frame *parent;
  Chunk *chunk;
  Counts *counts;
  size_t n;
  Slot slots[];
} Frame;
// ADR 0333. Native Slots CLIF accesses these fields directly on 64-bit
// hosts. Reject incompatible C packing, pointer widths and kind changes.
typedef char check_hybrid_slots[
    SHIKI_RT_ABI_VERSION == 3 && SHIKI_SLOT_VERSION == 2 &&
    sizeof(void *) == 8 && sizeof(size_t) == 8 && sizeof(double) == 8 &&
    offsetof(Frame, slots) == 32 && sizeof(Slot) == 48 &&
    offsetof(Slot, word) == 0 && offsetof(Slot, kind) == 8 &&
    offsetof(Slot, owner) == 24 && offsetof(Slot, ptr) == 32 &&
    offsetof(Slot, u) == 40 && UNIT == 0 && INTEGER == 1 && BOOLEAN == 2 &&
    BYTE_ARRAY == 16 && CHARACTER == 35 && FLOAT64 == 79 ? 1 : -1];
// A constant site record in the module. Operand ids precede literal bytes.
typedef struct {
  int64_t imm;
  Span span;
  U dst, n;
  U ids[];
} Site;

// Parallel programs share immutable payloads only. Every worker owns its
// slots and pins shared headers. An in-place update still requires the
// unique owner, including when a callback returns an input or a capture.
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
#include <intrin.h>
#define inc_ref(h) _InterlockedIncrement64((volatile __int64 *)&(h)->strong)
#define dec_ref(h) _InterlockedDecrement64((volatile __int64 *)&(h)->strong)
#define unique(h) (_InterlockedCompareExchange64((volatile __int64 *)&(h)->strong, 0, 0) == 1)
#elif defined(SHIKI_PARALLEL)
#define inc_ref(h) __atomic_add_fetch(&(h)->strong, 1, __ATOMIC_RELAXED)
#define dec_ref(h) __atomic_sub_fetch(&(h)->strong, 1, __ATOMIC_ACQ_REL)
#define unique(h) (__atomic_load_n(&(h)->strong, __ATOMIC_ACQUIRE) == 1)
#else
#define inc_ref(h) (++(h)->strong)
#define dec_ref(h) (--(h)->strong)
#define unique(h) ((h)->strong == 1)
#endif

static Slot take(Slot *src) {
  Slot v = *src;
  memset(src, 0, sizeof(*src));
  return v;
}
static Slot retain(Frame *f, Slot v) {
  v.borrowed = 0;
  if (v.owner) {
    inc_ref(v.owner);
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
  if (!h || dec_ref(h))
    return;
  while (h) {
    Header *next = h->pending;
    for (size_t i = h->len; i; --i) {
      Header *child = h->fields[i - 1].owner;
      if (child && f->counts)
        ++f->counts->release_count;
      if (child && !dec_ref(child)) {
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
  h->text_len = stride == 1 ? n : 0;
  return h;
}
static int is_niche(U kind) {
  return kind == NICHE_OK || kind == NICHE_ERR;
}
/* `Some(x)` of a null-pointer niche option: decided by the owner alone. */
static int niche_some(Slot v) { return v.kind == NICHE_OPT && v.owner; }
// The byte owner has no child slots, even when viewed as an array.
static Slot array_item(Slot a, size_t i) {
  if (a.kind == BYTE_ARRAY) {
    Slot v = {0};
    v.kind = INTEGER;
    v.word = ((const unsigned char *)a.ptr)[i];
    return v;
  }
  return ((const Slot *)a.ptr)[i];
}
static U depth(Slot v) {
  if (v.kind == BYTE_ARRAY)
    return 1;
  if ((v.kind == NICHE_OPT || is_niche(v.kind)) && v.inner == BYTE_ARRAY)
    return 2;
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
