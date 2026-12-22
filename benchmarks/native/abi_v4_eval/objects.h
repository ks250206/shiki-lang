// Object model of one DESIGN: allocation, typed or Slot payloads, iterative
// release. It follows crates/shiki-rt/c/memory.c wherever a design does not
// say otherwise (calloc for objects, first field released first, logical counters).
#include "layout.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(__APPLE__)
#include <malloc/malloc.h>
#define usable_size malloc_size
#else
#include <malloc.h>
#define usable_size malloc_usable_size
#endif
#define NOINLINE __attribute__((noinline))

// Counting changes timing, so benchmark binaries are built without it.
//   written  payload fields stored, each at its full stored width (a Slot is 48)
//   copied   payload bytes moved by memcpy or memmove. What realloc moves is up
//            to the allocator and is not counted; neither are cleared words.
typedef struct {
  size_t objects, requests, frees, requested, copied, written, retains, releases;
  size_t live, live_usable, peak, peak_usable, drops;
} Stats;
#ifdef COUNT
static Stats stats;
#ifdef SHIKI_PARALLEL
#define ADD(field, n) __atomic_add_fetch(&stats.field, (n), __ATOMIC_RELAXED)
#else
#define ADD(field, n) (stats.field += (n))
#endif
#define TALLY(field, n) ((void)ADD(field, n))
#else
#define TALLY(field, n) ((void)0)
#endif

#ifdef COUNT
// Fail one request on demand (checks only).
static size_t request_seen, fail_at = SIZE_MAX;
#endif
static void note(void *p, size_t bytes) {
#ifdef COUNT
  ++stats.requests;
  if (!p) return;
  stats.requested += bytes;
  stats.live += bytes;
  stats.live_usable += usable_size(p);
  if (stats.live > stats.peak) stats.peak = stats.live;
  if (stats.live_usable > stats.peak_usable) stats.peak_usable = stats.live_usable;
#else
  (void)p; (void)bytes;
#endif
}
static void *request(size_t bytes) {
#ifdef COUNT
  if (request_seen++ == fail_at) return NULL;
#endif
  void *p = calloc(1, bytes);
  note(p, bytes);
  return p;
}
static void give_back(void *p, size_t bytes) {
#ifdef COUNT
  if (p) {
    TALLY(live, -bytes);
    TALLY(live_usable, -usable_size(p));
    TALLY(frees, 1);
  }
#endif
  (void)bytes;
  free(p);
}

// Same three spellings as memory.c.
#if !COMPACT
#define RC(h) ((h)->strong)
#define PENDING(h) ((h)->pending)
#else
#define RC(h) ((h)->rc.strong)
#define PENDING(h) ((h)->rc.pending)
#endif
#ifdef SHIKI_PARALLEL
#define inc_ref(h) __atomic_add_fetch(&RC(h), 1, __ATOMIC_RELAXED)
#define dec_ref(h) __atomic_sub_fetch(&RC(h), 1, __ATOMIC_ACQ_REL)
#define unique(h) (__atomic_load_n(&RC(h), __ATOMIC_ACQUIRE) == 1)
#else
#define inc_ref(h) (++RC(h))
#define dec_ref(h) (--RC(h))
#define unique(h) (RC(h) == 1)
#endif

// The host resource table: a dropped handle is counted, never freed twice.
static unsigned resource_drops[64];
#ifdef COUNT
static int64_t drop_order[128]; // the order is visible to the program
#endif
static void host_drop(int64_t handle) {
  assert(handle >= 0 && handle < 64);
  ++resource_drops[handle];
#ifdef COUNT
  drop_order[stats.drops % 128] = handle;
#endif
  TALLY(drops, 1);
}

static U depth(Slot v) { return v.owner ? v.owner->depth : 0; }
static Slot retain(Slot v) {
  v.borrowed = 0;
  if (v.owner) { inc_ref(v.owner); TALLY(retains, 1); }
  return v;
}
static Slot take(Slot *v) {
  Slot out = *v;
  memset(v, 0, sizeof *v);
  return out;
}

// Hash table. A node states its element count in len, like a growable array.
typedef struct {
  Header h;
  uint64_t hash;
  uint32_t bitmap, capacity; // v3 has 4 bytes of padding here
} Node;
typedef struct {
  Header h;
  Header *trie;
  size_t count;
  void *order;
} TypedTable;
typedef struct {
  Header h;
  Slot trie;
  size_t count;
  void *order;
} SlotTable;

// Bytes of the second block, for the accounting only.
static size_t separate_bytes(const Header *h) {
#if COMPACT
  const Growable *g = (const Growable *)h->fields - 1;
  return sizeof(Growable) + g->capacity * h->descriptor->size;
#else
  return (h->capacity ? h->capacity : 1) * h->stride;
#endif
}
static size_t object_bytes(const Header *h);

static void drop_child(Header *child, Header **next) {
  if (!child) return;
  TALLY(releases, 1);
  if (!dec_ref(child)) {
    PENDING(child) = *next;
    *next = child;
  }
}
// Owners inside one element, last word first, exactly as v3 walks its Slots
// from the last field. The pending list is a stack, so the first field is
// released first. The order in which host resources close is visible.
static void drop_words(const Desc *d, char *p, Header **next) {
  size_t groups = d->more ? (d->size + 511) / 512 : 1;
  for (size_t g = groups; g; --g) {
    uint64_t bits = g == 1 ? d->refs : d->more[g - 2];
    while (bits) {
      int w = 63 - __builtin_clzll(bits);
      bits ^= UINT64_C(1) << w;
      drop_child(((Header **)p)[(g - 1) * 64 + (size_t)w], next);
    }
  }
}

static void release(Slot *v) {
  Header *h = v->borrowed ? NULL : v->owner;
  if (h) TALLY(releases, 1);
  memset(v, 0, sizeof *v);
  if (!h || dec_ref(h)) return;
  // COMPACT: the count is now zero, so the shared word reads as a null link.
  while (h) {
    Header *next = PENDING(h);
    const Desc *d = h->descriptor;
#if TYPED
    if (d->refs || d->more) {
      // Only fully initialized elements are covered by len.
      for (size_t i = h->len; i; --i)
        drop_words(d, (char *)h->fields + (i - 1) * d->size, &next);
    }
#else
    // v3 keeps text_len apart, so len is always a number of child Slots. With
    // the shared word only the descriptor can tell bytes from children.
    for (size_t i = COMPACT && !d->fields ? 0 : h->len; i; --i)
      drop_child(((Slot *)h->fields)[i - 1].owner, &next);
#endif
    // Independent of the placement, before any memory is returned.
    if (d->finalize) host_drop(*(int64_t *)h->fields);
    switch (h->layout) {
    case PAYLOAD_SEPARATE:
#if COMPACT
      give_back((Growable *)h->fields - 1, separate_bytes(h));
#else
      give_back(h->fields, separate_bytes(h));
#endif
      break;
    case PAYLOAD_TABLE:
      free(TYPED ? ((TypedTable *)h)->order : ((SlotTable *)h)->order);
      break;
    default: break;
    }
    give_back(h, object_bytes(h));
    h = next;
  }
}

// Fixed objects.
static size_t fixed_payload(const Desc *d) {
  return TYPED ? d->size : d->nfields * sizeof(Slot);
}
static size_t fixed_base(const Desc *d) { return TYPED ? BASE(d->align) : sizeof(Header); }
extern const Desc SHORT_TEXT, LONG_TEXT, BRANCH_NODE, TABLE;
static int is_node(const Desc *d) { return d->kind == NODE; }
static size_t node_stride(const Desc *d) {
  return TYPED ? d->size : (d == &BRANCH_NODE ? 1 : 2) * sizeof(Slot);
}
static size_t object_bytes(const Header *h) {
  const Desc *d = h->descriptor;
  if (h->layout == PAYLOAD_TABLE) return TYPED ? sizeof(TypedTable) : sizeof(SlotTable);
  if (is_node(d)) return sizeof(Node) + ((const Node *)h)->capacity * node_stride(d);
  // A text that outgrew its block keeps the 24 bytes until it is released.
  if (d->kind == TEXT) return sizeof(Header) + (h->layout == PAYLOAD_INLINE || h->tag ? 24 : 0);
  if (h->layout == PAYLOAD_SEPARATE) return sizeof(Header);
  return fixed_base(d) + fixed_payload(d);
}

static Header *new_object(const Desc *d) {
  size_t payload = fixed_payload(d);
#if DESIGN == 1
  Header *h = request(sizeof *h);
  if (!h) return NULL;
  h->fields = request(payload ? payload : sizeof(Slot)); // v3 kept one Slot for zero fields
  if (!h->fields) { give_back(h, sizeof *h); return NULL; }
  h->layout = PAYLOAD_SEPARATE;
  h->capacity = d->nfields;
  h->stride = sizeof(Slot);
#else
  size_t base = fixed_base(d);
  Header *h = request(base + payload);
  if (!h) return NULL;
  h->layout = PAYLOAD_INLINE;
  h->fields = (char *)h + base;
#if !COMPACT
  h->capacity = d->nfields;
  h->stride = TYPED ? d->size : sizeof(Slot);
#endif
#endif
  RC(h) = 1;
  h->descriptor = d;
  TALLY(objects, 1);
  return h;
}

// One typed field from and to the dynamic Slot. This is the dyn boundary:
// display, comparison, hashing, closures and generic helpers go through it.
static void store_field(Header *h, const Field *f, const Slot *v) {
  char *p = (char *)h->fields + f->offset;
  switch ((Code)f->code) {
  case F_BOOL: *(uint8_t *)p = (uint8_t)v->word; break;
  case F_INT: case F_F64: *(int64_t *)p = v->word; break;
  case F_REF: *(Header **)p = v->owner; break;
  case F_VIEW:
    ((Header **)p)[0] = v->owner;
    ((const void **)p)[1] = v->ptr;
    ((size_t *)p)[2] = v->u.len;
    break;
  }
}
static Slot object_slot(Header *h) {
  const Desc *d = h->descriptor;
  return (Slot){.word = h->tag, .kind = d->kind, .owner = h, .ptr = h->fields,
                .u.len = d->nfields};
}
// Written in place: a returned struct would add a failed store forward.
static void load_field(const Header *h, const Field *f, Slot *out) {
  const char *p = (const char *)h->fields + f->offset;
  switch ((Code)f->code) {
  case F_BOOL: *out = (Slot){.kind = BOOLEAN, .word = *(const uint8_t *)p}; return;
  case F_INT: case F_F64: *out = (Slot){.kind = f->kind, .word = *(const int64_t *)p}; return;
  // Kind, tag, payload address and arity all follow from the child itself.
  // A null owner is the `None` of a niche option.
  case F_REF: {
    Header *child = *(Header *const *)p;
    if (child) *out = object_slot(child);
    else *out = (Slot){.kind = f->kind};
    return;
  }
  case F_VIEW:
    *out = (Slot){.kind = f->kind, .owner = ((Header *const *)p)[0],
                  .ptr = ((const void *const *)p)[1], .u.len = ((const size_t *)p)[2]};
  }
}

// Dynamic construction, the counterpart of `case RECORD` in collections.c.
// Rejects a value beyond the depth limit before any request (SHK-R005) and
// leaves every operand owned when it fails. Returns 0, 5 (depth) or 7 (memory).
NOINLINE int construct(const Desc *d, Slot *args, int moved, U tag, Slot *out) {
  U deep = 0;
  for (U i = 0; i < d->nfields; ++i) {
    U k = depth(args[i]);
    if (k > deep) deep = k;
  }
  if (++deep > VALUE_DEPTH) return 5;
  Header *h = new_object(d);
  if (!h) return 7;
  h->tag = tag;
  h->depth = deep;
#if TYPED
  for (U i = 0; i < d->nfields; ++i) {
    store_field(h, &d->fields[i], &args[i]);
    if (moved) memset(&args[i], 0, sizeof(Slot));
    else if (args[i].owner) { inc_ref(args[i].owner); TALLY(retains, 1); }
  }
  h->len = 1;
#else
  for (U i = 0; i < d->nfields; ++i)
    ((Slot *)h->fields)[h->len++] = moved ? take(&args[i]) : retain(args[i]);
#endif
  TALLY(written, fixed_payload(d));
  *out = object_slot(h);
  return 0;
}
// Borrowed, like project(). The runtime writes the whole Slot into a frame
// register. Out of line in every design, so no compiler can elide that copy.
NOINLINE void project(const Slot *v, size_t i, Slot *out) {
#if TYPED
  load_field(v->owner, &v->owner->descriptor->fields[i], out);
#else
  *out = ((const Slot *)v->owner->fields)[i];
#endif
}

// Direct access: what CLIF emits when the static type fixes the constructor.
// Offsets are constants in every inline design, v3 included, because #606
// already put field i at sizeof(Header) + 48 * i.
#if DESIGN == 1
#define WORD_AT(h, i, off) (((Slot *)(h)->fields)[i].word)
#define OWNER_AT(h, i, off) (((Slot *)(h)->fields)[i].owner)
#elif !TYPED
#define WORD_AT(h, i, off) (*(int64_t *)((char *)(h) + sizeof(Header) + 48 * (i)))
#define OWNER_AT(h, i, off) (*(Header **)((char *)(h) + sizeof(Header) + 48 * (i) + 24))
#else
#define WORD_AT(h, i, off) (*(int64_t *)((char *)(h) + sizeof(Header) + (off)))
#define OWNER_AT(h, i, off) (*(Header **)((char *)(h) + sizeof(Header) + (off)))
#endif
static void put_word(Header *h, U i, size_t off, U kind, int64_t word) {
  (void)i; (void)off; (void)kind;
  WORD_AT(h, i, off) = word;
#if !TYPED
  ((Slot *)h->fields)[i].kind = kind;
#endif
}
static void put_ref(Header *h, U i, size_t off, Header *child) {
  (void)off;
#if TYPED
  (void)i;
  OWNER_AT(h, i, off) = child;
#else
  ((Slot *)h->fields)[i] = object_slot(child);
#endif
}
static void seal(Header *h, const Desc *d, U tag, U deep) {
  h->tag = tag;
  h->depth = deep;
  h->len = TYPED ? 1 : d->nfields;
  TALLY(written, fixed_payload(d));
}

// Growable buffers: arrays of scalar lanes and text.
static size_t buffer_capacity(const Header *h) {
#if COMPACT
  return h->layout == PAYLOAD_INLINE ? 24 : ((const Growable *)h->fields)[-1].capacity;
#else
  return h->capacity;
#endif
}
static size_t lane_width(const Header *h) {
#if COMPACT
  return h->descriptor->size;
#else
  return h->stride;
#endif
}
static size_t published(const Header *h) { // text_len in v3
#if COMPACT
  return h->len;
#else
  return h->text_len;
#endif
}
static void publish(Header *h, size_t n) {
#if COMPACT
  h->len = n;
#else
  h->text_len = n;
#endif
}
static Header *new_buffer(const Desc *d, size_t n) {
  size_t width = d->size;
  Header *h = request(sizeof *h);
  if (!h) return NULL;
#if COMPACT
  Growable *g = request(sizeof *g + n * width);
  if (!g) { give_back(h, sizeof *h); return NULL; }
  g->capacity = n;
  h->fields = g + 1;
#else
  h->fields = request((n ? n : 1) * width);
  if (!h->fields) { give_back(h, sizeof *h); return NULL; }
  h->capacity = n;
  h->stride = width;
#endif
  RC(h) = 1;
  h->layout = PAYLOAD_SEPARATE;
  h->descriptor = d;
  TALLY(objects, 1);
  return h;
}
static int grow_buffer(Header *h, size_t n) {
  size_t width = lane_width(h), before = separate_bytes(h);
#if COMPACT
  Growable *old = (Growable *)h->fields - 1;
  size_t bytes = sizeof(Growable) + n * width;
#else
  void *old = h->fields;
  size_t bytes = n * width;
#endif
#ifdef COUNT
  size_t used = usable_size(old);
#endif
#ifdef COUNT
  if (request_seen++ == fail_at) return 0; // the old block stays valid
#endif
  void *p = realloc(old, bytes);
  if (!p) return 0;
#ifdef COUNT
  stats.live -= before;
  stats.live_usable -= used;
#endif
  (void)before;
  note(p, bytes);
#if COMPACT
  ((Growable *)p)->capacity = n;
  h->fields = (Growable *)p + 1;
#else
  h->fields = p;
  h->capacity = n;
#endif
  return 1;
}
