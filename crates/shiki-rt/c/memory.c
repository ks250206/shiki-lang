#include <assert.h>
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
#include <intrin.h>
#endif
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
#if defined(SHIKI_TASKS) || defined(SHIKI_NET)
#include <shiki_host_tasks.h>
#endif
#ifdef SHIKI_NET
#include <shiki_host_net.h>
#endif
#ifdef SHIKI_STREAMS
#include <shiki_providers.h>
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
  NICHE_ERR,
  OCTETS,
  BYTE_ARRAY, // Array[Int] retaining an immutable OCTETS view
  SPENT, // #617: the slot of a dead owner, holding only its empty storage
  VACANT, // #659: a child moved out of its container, `word` is its depth
  CHARACTER = 35, FLOAT64 = 79, FLOAT32 = 122, TENSOR = 121
};
// ADR 0333 (#606). Where an owner's payload lives. Every constructor
// sets it explicitly and release dispatches on it alone; neither the kind
// nor the descriptor implies a placement. Zero is the historical layout.
enum {
  PAYLOAD_SEPARATE = 0, // `fields` is its own heap block: freed, may be realloc'd
  PAYLOAD_INLINE = 1,   // `fields` lies inside the header's block: never freed alone
  PAYLOAD_TABLE = 2,    // hash_tree Table: inline trie link plus a shared Order
  PAYLOAD_IMMORTAL = 3  // read-only Header followed by literal bytes (ADR 0420)
};
struct Header {
  size_t strong;
  U tag;
  // One 32-bit word as before. Depth stays below SHIKI_VALUE_DEPTH + 2.
  unsigned depth : 24, layout : 8;
  // len counts owned child slots only. Text has no children. An owner of
  // Slots uses text_len and ascii_prefix for update_array_depth.
  size_t len, capacity, text_len;
  const char *descriptor;
  // Next dead owner during release. A live text allocation keeps its lazily
  // built rank directory here (utf8.c, ADR 0354). NULL for any other owner.
  Header *pending;
  Slot *fields;
  size_t stride; // Physical width, also used by CLIF for array windows.
  size_t ascii_prefix; // Verified bytes from the start of a text allocation.
};
#ifdef SHIKI_USER_HOST
// Private wrappers of host handles (ADR 0349). The only field is the opaque
// handle word. Its owner count is the wrapper's, so the last release, also
// while unwinding, gives the handle back exactly once.
static const char handle_types[][16] = {
  "<FileReader>", "<FileWriter>", "<ByteBuffer>", "<Stdin>",
  "<Stdout>", "<Stderr>", "<FileLines>", "<CsvRecords>"
};
static void host_drop(uint64_t handle);
#endif
#ifdef SHIKI_TASKS
// Private wrappers of task provider handles (ADR 0352). fields[0].word is the
// handle, which is no child slot. The last release, also while unwinding,
// gives it back.
static const char task_types[][20] = {
  "<Channel>", "<Watch>", "<Broadcast>", "<BroadcastReceiver>", "<Mutex>",
  "<Semaphore>", "<Atomic>"
};
static int task_owned(const Header *h) {
  return (uintptr_t)h->descriptor - (uintptr_t)task_types < sizeof task_types;
}
#endif

#ifdef SHIKI_NET
// The same for the resources of host_net.c. The order of NET_HANDLES.
static const char net_types[][24] = {
  "<TcpStream>", "<TcpChunks>", "<UdpSocket>", "<HttpClient>", "<HttpServer>",
  "<HttpExchange>", "<WebSocket>", "<WebSocketMessages>", "<DbTransaction>",
  "<SerialPort>", "<AiStream>", "<TcpListener>"
};
static int net_kind(const Header *h) {
  uintptr_t at = (uintptr_t)h->descriptor - (uintptr_t)net_types;
  return at < sizeof net_types ? (int)(at / sizeof net_types[0]) : -1;
}
#endif

#ifdef SHIKI_STREAMS
// Wrapped streams of host_streams.c (ADR 0382). They display like the handle
// inside them, but every operation tells them apart by the address.
enum { STREAM_TYPES = 7 };
static const char stream_types[STREAM_TYPES][16] = {
  "<FileReader>", "<FileWriter>", "<ByteBuffer>", "<Stdin>", "<Stdout>",
  "<Stderr>", "<TcpStream>"
};
static int stream_owned(const Header *h) {
  return (uintptr_t)h->descriptor - (uintptr_t)stream_types < sizeof stream_types;
}
#endif

static const char short_text[] = "@short_text";

// The private link has room for both a flat allocation (ptr) and the
// persistent trie (owner). A flat snapshot may cache its immutable trie.
// Both representations feed the same iterative release chain.
static const char hash_tree[] = "@hash_tree", hash_node[] = "@hash_node";
typedef struct {
  Header h;
  uint64_t hash;   // common hash of a collision leaf
  uint32_t bitmap; // zero for leaves, otherwise one bit per child
  Slot slots[];
} Hamt;
typedef struct {
  union { Hamt *leaf; uint64_t hash; } key;
  size_t offset;
} Rank;
typedef struct {
  size_t strong;
  Rank ranks[];
} Order;
typedef struct {
  Header h;
  Slot trie;
  size_t count;
  Order *order;
} Table;
static int hashed(Slot t) {
  return t.owner && t.owner->descriptor == hash_tree;
}
static Order *sorted_buckets(Table *t) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  return _InterlockedCompareExchangePointer((void *volatile *)&t->order, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  return __atomic_load_n(&t->order, __ATOMIC_ACQUIRE);
#else
  return t->order;
#endif
}
// Private counters only. The JIT test compares every offset against this
// list. Workers fold the same list exactly once, after releasing their root.
#define SHIKI_COUNTS(X) \
  X(alloc_count) X(free_count) X(retain_count) X(release_count) \
  X(malloc_count) X(malloc_bytes) X(calloc_count) X(calloc_bytes) \
  X(realloc_count) X(realloc_bytes) X(payload_bytes) X(zero_init_bytes) \
  X(frame_count) X(chunk_count) X(chunk_reuse_count) X(frame_init_bytes) \
  X(copy_bytes) X(cow_count) X(cow_bytes) X(opcode_count) X(worker_count) \
  X(frameless_count) X(sync_count) X(reload_count) X(vector_checks_elided) \
  X(inline_count) X(reuse_candidate_count) X(reuse_hit_count) \
  X(reuse_shared_count) X(reuse_incompatible_count) X(reuse_abandoned_count)
#define COUNT_FIELD(name) size_t name;
typedef struct { SHIKI_COUNTS(COUNT_FIELD) } Counts;
#undef COUNT_FIELD

#ifdef SHIKI_JIT
size_t shiki_jit_counts_layout(const char *field) {
  struct Aligned { char tag; Counts value; };
  if (!strcmp(field, "size")) return sizeof(Counts);
  if (!strcmp(field, "align")) return offsetof(struct Aligned, value);
#define COUNT_OFFSET(name) if (!strcmp(field, #name)) return offsetof(Counts, name);
  SHIKI_COUNTS(COUNT_OFFSET)
#undef COUNT_OFFSET
  return SIZE_MAX;
}
#endif

static void merge_counts(Counts *dst, const Counts *src) {
#define COUNT_ADD(name) dst->name += src->name;
  SHIKI_COUNTS(COUNT_ADD)
#undef COUNT_ADD
}

// Count requests even on failure. Only successful calloc requests imply
// zero initialization. No allocator implementation's copy cost is assumed.
static void *rt_malloc(Counts *c, size_t bytes) {
  if (c) { ++c->malloc_count; c->malloc_bytes += bytes; }
  return malloc(bytes);
}
static void *rt_calloc(Counts *c, size_t n, size_t stride) {
  void *p = calloc(n, stride);
  if (c) {
    ++c->calloc_count;
    c->calloc_bytes += n * stride;
    if (p) c->zero_init_bytes += n * stride;
  }
  return p;
}
static void *rt_realloc(Counts *c, void *p, size_t bytes) {
  if (c) { ++c->realloc_count; c->realloc_bytes += bytes; }
  return realloc(p, bytes);
}
// ADR 0333/0429. Count destination bytes once, including element-wise
// clones. CoW classifies part of this total. realloc internals are opaque.
static void record_copy(Counts *c, size_t bytes) {
  if (c) c->copy_bytes += bytes;
}
static void rt_copy(Counts *c, void *dst, const void *src, size_t bytes) {
  record_copy(c, bytes);
  memcpy(dst, src, bytes);
}
static void rt_move(Counts *c, void *dst, const void *src, size_t bytes) {
  record_copy(c, bytes);
  memmove(dst, src, bytes);
}
// CoW is a subset of copies. Includes element-wise materialization.
static void cow(Counts *c, size_t bytes) {
  if (c && bytes) { ++c->cow_count; c->cow_bytes += bytes; }
}
// Each root invocation owns its chain, including JIT and embedded entries.
// Keep Context ABI v3 unchanged. Frame and Slot have 8-byte alignment.
// ADR 0060. Each active handle or perform owns one CLIF stack record.
// The closure stays pinned in the installing frame until the body returns.
typedef struct Evidence {
  struct Evidence *next, *masked;
  const Slot *handler;
  U operation, busy;
} Evidence;
typedef char check_evidence[sizeof(Evidence) == 32 ? 1 : -1];
// ADR 0398. One record binds the operations of a whole effect group, so
// `busy` hides all of them. Its handler is NULL. The clause of the operation
// `e.operation + i` is `slots[clauses[i]]`, for `i < count`.
typedef struct GroupEvidence {
  Evidence e;
  const Slot *slots;
  const U *clauses;
  size_t count;
} GroupEvidence;
typedef char check_group_evidence[sizeof(GroupEvidence) == 56 ? 1 : -1];
typedef struct Chunk {
  Evidence *effects;
  struct Chunk *next;
  struct AdTape *tape;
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
// The layout marker shares the old 32-bit depth word: the Header keeps its
// 80 bytes and every offset (checked for CLIF below) on 64-bit hosts.
typedef char check_payload_layout[
    offsetof(Header, len) == 16 && offsetof(Header, ascii_prefix) == 72 &&
    sizeof(Header) == 80 &&
    SHIKI_VALUE_DEPTH + 2 < (1u << 24) ? 1 : -1];
// ADR 0333. Native Slots CLIF accesses these fields directly on 64-bit
// hosts. Reject incompatible C packing, pointer widths and kind changes.
typedef char check_hybrid_slots[
    SHIKI_RT_ABI_VERSION == 3 && SHIKI_SLOT_VERSION == 3 &&
    sizeof(void *) == 8 && sizeof(size_t) == 8 && sizeof(double) == 8 &&
    TEXT == 3 && ARRAY == 4 && RECORD == 5 && VARIANT == 6 &&
    offsetof(Header, tag) == 8 && offsetof(Header, len) == 16 &&
    offsetof(Header, capacity) == 24 &&
    offsetof(Header, strong) == 0 && offsetof(Header, fields) == 56 &&
    offsetof(Header, stride) == 64 && offsetof(Slot, borrowed) == 12 &&
    offsetof(Frame, chunk) == 8 && offsetof(Frame, counts) == 16 &&
    offsetof(Frame, n) == 24 && offsetof(Frame, slots) == 32 && sizeof(Slot) == 48 &&
    offsetof(Slot, word) == 0 && offsetof(Slot, kind) == 8 &&
    offsetof(Slot, owner) == 24 && offsetof(Slot, ptr) == 32 &&
    offsetof(Slot, u) == 40 && offsetof(Slot, inner) == 16 &&
    CLOSURE == 8 && TAG == 10 && INLINE == 11 && NICHE_OPT == 12 &&
    UNIT == 0 && INTEGER == 1 && BOOLEAN == 2 &&
    OCTETS == 15 && BYTE_ARRAY == 16 && CHARACTER == 35 && FLOAT64 == 79 &&
    TENSOR == 121 && FLOAT32 == 122 ? 1 : -1];
// A constant site record in the module. Operand ids precede literal bytes.
typedef struct {
  int64_t imm;
  Span span;
  U dst, n;
  U ids[];
} Site;
typedef char check_literal_site[offsetof(Site, ids) == 28 && offsetof(Header, tag) == 8 &&
                                offsetof(Header, text_len) == 32 ? 1 : -1];

// Parallel programs share immutable payloads only. Every worker owns its
// slots and pins shared headers. An in-place update still requires the
// unique owner, including when a callback returns an input or a capture.
// A static owner has strong == SIZE_MAX. Test its immutable layout, never
// race a mutable count or issue even a compare-exchange against read-only data.
static int immortal(const Header *h) { return h->layout == PAYLOAD_IMMORTAL; }

#ifdef SHIKI_PARALLEL
// Also imported by CLIF. Only the initial thread can see zero: publish the
// transition before creating *any* worker, even on a failed launch. Threads
// created by embedders must follow the same rule before sharing Slots.
U shiki_rt_workers_started;
#ifdef _MSC_VER
#define workers_started() _InterlockedCompareExchange((volatile long *)&shiki_rt_workers_started, 0, 0)
#define publish_workers() _InterlockedExchange((volatile long *)&shiki_rt_workers_started, 1)
#define atomic_inc(h) _InterlockedIncrement64((volatile __int64 *)&(h)->strong)
#define atomic_dec(h) _InterlockedDecrement64((volatile __int64 *)&(h)->strong)
#define atomic_unique(h) (_InterlockedCompareExchange64((volatile __int64 *)&(h)->strong, 0, 0) == 1)
#else
#define workers_started() __atomic_load_n(&shiki_rt_workers_started, __ATOMIC_ACQUIRE)
#define publish_workers() __atomic_store_n(&shiki_rt_workers_started, 1, __ATOMIC_SEQ_CST)
#define atomic_inc(h) __atomic_add_fetch(&(h)->strong, 1, __ATOMIC_RELAXED)
#define atomic_dec(h) __atomic_sub_fetch(&(h)->strong, 1, __ATOMIC_ACQ_REL)
#define atomic_unique(h) (__atomic_load_n(&(h)->strong, __ATOMIC_ACQUIRE) == 1)
#endif
#define start_workers() do { if (!workers_started()) publish_workers(); } while (0)
#define inc_ref(h) (workers_started() ? atomic_inc(h) : ++(h)->strong)
#define dec_ref(h) (workers_started() ? atomic_dec(h) : --(h)->strong)
#define unique(h) (!immortal(h) && (workers_started() ? atomic_unique(h) : (h)->strong == 1))
#else
#define inc_ref(h) (++(h)->strong)
#define dec_ref(h) (--(h)->strong)
#define unique(h) ((h)->strong == 1)
#endif

static void drop_order(Order *order) {
  if (order && !dec_ref(order)) free(order);
}
static const Rank *tree_order(Slot root) {
  return root.ptr ? root.ptr : sorted_buckets((Table *)root.owner)->ranks;
}
static Slot ordered_field(Slot root, Rank rank, size_t field);

static Slot take(Slot *src) {
  Slot v = *src;
  memset(src, 0, sizeof(*src));
  return v;
}
static Slot retain(Frame *f, Slot v) {
  v.borrowed = 0;
  if (v.owner && !immortal(v.owner)) {
    inc_ref(v.owner);
    if (f->counts)
      ++f->counts->retain_count;
  }
  return v;
}
// The rank directory dies with its text, or when unique growth moves it.
static void drop_index(Header *h) {
  if (h->pending) {
    free(h->pending);
    h->pending = NULL;
  }
}
static Header *queue_child(Frame *f, Header *next, Header *child) {
  if (child && immortal(child)) return next;
  if (child && f->counts) ++f->counts->release_count;
  if (child && !dec_ref(child)) {
    drop_index(child);
    child->pending = next;
    return child;
  }
  return next;
}
static Header *release_flat(Frame *f, Table *t, Header *next);
static void release(Frame *f, Slot *v) {
  Header *h = v->borrowed ? NULL : v->owner;
  if (h && immortal(h)) h = NULL;
  if (h && f->counts) {
    ++f->counts->release_count;
    if (v->kind == SPENT) ++f->counts->reuse_abandoned_count;
  }
  memset(v, 0, sizeof(*v));
  if (!h || dec_ref(h))
    return;
  drop_index(h);
  while (h) {
    Header *next = h->pending;
    for (size_t i = h->len; i; --i)
      next = queue_child(f, next, h->fields[i - 1].owner);
    // A host resource closes independently of where its payload lives.
#ifdef SHIKI_USER_HOST
    if ((uintptr_t)h->descriptor - (uintptr_t)handle_types < sizeof handle_types)
      host_drop((uint64_t)h->fields[0].word);
#endif
#ifdef SHIKI_TASKS
    if (task_owned(h)) shiki_host_v2_release((uint64_t)h->fields[0].word);
#endif
#ifdef SHIKI_NET
    if (net_kind(h) >= 0) shiki_host_v2_resource_release((uint64_t)h->fields[0].word);
#endif
#ifdef SHIKI_STREAMS
    // The loop above released the stream inside. The codec writes nothing.
    if (stream_owned(h)) shiki_provider_v1_stream_drop((ShikiProviderStream *)(uintptr_t)h->fields[0].word);
#endif
    switch (h->layout) {
    case PAYLOAD_SEPARATE: free(h->fields); break;
    case PAYLOAD_TABLE:
      next = release_flat(f, (Table *)h, next);
      drop_order(((Table *)h)->order);
      break;
    default: break; // PAYLOAD_INLINE: released with h itself
    }
    free(h);
    if (f->counts)
      ++f->counts->free_count;
    h = next;
  }
}
// ADR 0425. The two pointer arguments are the optional counter block and
// the owner. Share the exact immortal, worker and iterative-drop paths.
void shiki_rt_retain(Counts *counts, Header *owner) {
  Frame f = {.counts = counts};
  (void)retain(&f, (Slot){.owner = owner});
}
void shiki_rt_release(Counts *counts, Header *owner) {
  Frame f = {.counts = counts};
  Slot v = {.owner = owner};
  release(&f, &v);
}

static Header *allocate_fields(Frame *f, size_t n, size_t stride, int zero) {
  if (n > SIZE_MAX / stride) return NULL;
  Header *h = rt_malloc(f->counts, sizeof(*h));
  if (!h)
    return NULL;
  *h = (Header){.strong = 1, .layout = PAYLOAD_SEPARATE, .capacity = n,
                .stride = stride, .text_len = stride == 1 ? n : 0};
  h->fields = zero ? rt_calloc(f->counts, n ? n : 1, stride)
                   : rt_malloc(f->counts, (n ? n : 1) * stride);
  if (!h->fields) {
    free(h);
    return NULL;
  }
  if (f->counts) {
    ++f->counts->alloc_count;
    f->counts->payload_bytes += n * stride;
  }
  return h;
}
static Header *allocate(Frame *f, size_t n, size_t stride) {
  return allocate_fields(f, n, stride, 1);
}
// Numeric lanes that the caller writes in full before publishing the array.
// They own no child slots, so releasing an unfinished array is also safe.
static Header *allocate_lanes(Frame *f, size_t n, size_t stride) {
  return allocate_fields(f, n, stride, 0);
}
// One block: the header, then `n` units of `stride` bytes at the
// aligned offset `base`. Both the product and the sum are checked. The
// caller either initializes every published child or requests zeroed storage.
static Header *allocate_inline(Frame *f, size_t base, size_t n, size_t stride, int zero) {
  if (stride && n > SIZE_MAX / stride) return NULL;
  size_t payload = n * stride;
  if (payload > SIZE_MAX - base) return NULL;
  Header *h = zero ? rt_calloc(f->counts, 1, base + payload)
                   : rt_malloc(f->counts, base + payload);
  if (!h) return NULL;
  if (f->counts) {
    ++f->counts->alloc_count;
    ++f->counts->inline_count;
    f->counts->payload_bytes += payload;
  }
  *h = (Header){.strong = 1, .layout = PAYLOAD_INLINE, .capacity = n,
                .stride = stride, .fields = (Slot *)((char *)h + base)};
  return h;
}
// Fixed-arity RECORD, VARIANT, ENV and DYN owners. Never grown in place.
typedef struct { Header h; Slot slots[]; } FixedObject;
static Header *allocate_fixed(Frame *f, size_t n) {
  return allocate_inline(f, offsetof(FixedObject, slots), n, sizeof(Slot), 0);
}
#if defined(SHIKI_USER_HOST) || defined(SHIKI_NET)
// SQL rows and environment pairs publish their length before fallible writes.
static Header *allocate_fixed_zeroed(Frame *f, size_t n) {
  return allocate_inline(f, offsetof(FixedObject, slots), n, sizeof(Slot), 1);
}
#endif
// ADR 0348, #617. Encodings shared with native_codegen/emit/slots.rs: an edge
// that keeps the storage of dying owners, and a value operation with a token.
#define REUSE_EDGE 0x80000000u
#define REUSE_VALUE 512u
// Whether the last reference in `src` owns storage for exactly `n` Slots that
// a new object may take over. The verified plan already excludes borrows and
// special types. Check the physical block and the owner count here, on the
// same terms as release. No other thread can gain a reference to a unique
// owner, and the acquire load orders every earlier decrement before reuse.
static int claim(Frame *f, const Slot *src, size_t n) {
  const Header *h = src->borrowed ? NULL : src->owner;
  Counts *c = f->counts;
  if (c) ++c->reuse_candidate_count;
  if (!h || (src->kind != RECORD && src->kind != VARIANT) ||
      h->layout != PAYLOAD_INLINE || h->stride != sizeof(Slot) ||
      h->capacity != n || h->len != n || h->text_len || h->pending ||
      h->fields != ((const FixedObject *)h)->slots) {
    if (c) ++c->reuse_incompatible_count;
    return 0;
  }
  if (!unique(h)) {
    if (c) ++c->reuse_shared_count;
    return 0;
  }
  return 1;
}
// The caller has moved or released every child. What remains is an owner
// without children, so release frees an abandoned one like any other.
static void spend(Slot *src) {
  Header *h = src->owner;
  h->len = 0;
  *src = (Slot){.kind = SPENT, .owner = h};
}
// The last use of `src` is over and its live fields hold their own
// references. Drop the children in the order of release.
static void detach(Frame *f, Slot *src, size_t n) {
  if (!claim(f, src, n)) {
    release(f, src);
    return;
  }
  Slot *fields = src->owner->fields;
  for (size_t i = 0; i < n; ++i) {
    if (fields[i].owner) release(f, &fields[i]);
    else memset(&fields[i], 0, sizeof(Slot));
  }
  spend(src);
}
// Consume a token after every fallible check of the constructor. An empty
// token, from a shared or incompatible owner, allocates. The plan verifier
// excludes every other mismatch, but the caller writes `n` fields, so release
// builds check it too: free a token of another layout, and leave anything
// that is not a token to its own release.
static Header *reuse_fixed(Frame *f, Slot *token, size_t n) {
  Header *h = token->owner;
  if (!h || token->kind != SPENT) return allocate_fixed(f, n);
  if (!unique(h) || h->len || h->capacity != n || h->layout != PAYLOAD_INLINE ||
      h->stride != sizeof(Slot) || h->fields != ((FixedObject *)h)->slots) {
    release(f, token);
    return allocate_fixed(f, n);
  }
  take(token);
  *h = (Header){.strong = 1, .layout = PAYLOAD_INLINE, .capacity = n,
                .stride = sizeof(Slot), .fields = ((FixedObject *)h)->slots};
  if (f->counts) ++f->counts->reuse_hit_count;
  return h;
}
// Keep small text bytes in the same allocation as the header. Unlike a
// slot-relative pointer this stays valid across moves and niche wrapping.
// Growth copies the bytes out and switches to PAYLOAD_SEPARATE.
static Header *allocate_text(Frame *f, size_t n) {
  if (n > 24) return allocate(f, n, 1);
  Header *h = allocate_inline(f, sizeof(Header), 24, 1, 0);
  if (!h) return NULL;
  h->descriptor = short_text;
  h->text_len = n;
  return h;
}
static int is_niche(U kind) {
  return kind == NICHE_OK || kind == NICHE_ERR;
}
/* `Some(x)` of a null-pointer niche option: decided by the owner alone. */
static int niche_some(Slot v) { return v.kind == NICHE_OPT && v.owner; }
// Packed owners have no child slots. Keep ARRAY as the logical kind so
// projections, comparisons and niche wrappers see exactly the same value.
static const char int_lanes[] = "@i64";
static const char bool_lanes[] = "@bool";
// ADR 0329. Numeric options own words followed by a validity bitmap. The
// capacity is the original lane count, including for nonzero-offset views.
// A required text column pins its original Array[String] as its only child.
static const char opt_int[] = "@option_int", opt_bool[] = "@option_bool",
                  opt_float[] = "@option_float", opt_text[] = "@option_text",
                  selected_text[] = "@selected_text";
static int nullable_words(Slot v) {
  if (v.kind != ARRAY) return 0;
  const char *d = v.owner->descriptor;
  return d == opt_int || d == opt_float || d == opt_bool;
}
static int text_options(Slot v) {
  return v.kind == ARRAY && v.owner->descriptor == opt_text;
}
static int text_selection(Slot v) {
  return v.kind == ARRAY && v.owner->descriptor == selected_text;
}
static uint64_t *validity(Header *h) {
  return (uint64_t *)h->fields + h->capacity;
}
static int valid_word(Slot v, size_t i) {
  size_t j = ((const int64_t *)v.ptr - (const int64_t *)v.owner->fields) + i;
  return (validity(v.owner)[j / 64] >> (j % 64)) & 1;
}
static Slot option_word(Slot v, size_t i) {
  if (!valid_word(v, i)) return (Slot){.kind = TAG, .ptr = "None"};
  const char *d = v.owner->descriptor;
  return (Slot){.word = 1, .kind = INLINE, .ptr = "Some",
                .inner = d == opt_int ? INTEGER : d == opt_float ? FLOAT64 : BOOLEAN,
                .u.payload = ((const int64_t *)v.ptr)[i]};
}
static Slot array_item(Slot a, size_t i) {
  if (nullable_words(a)) return option_word(a, i);
  if (text_selection(a)) {
    int64_t row = ((const int64_t *)a.ptr)[i];
    if (row < 0) return (Slot){.kind = NICHE_OPT};
    a = a.owner->fields[0];
    i = (size_t)row;
  }
  if (text_options(a)) {
    Slot item = ((const Slot *)a.ptr)[i];
    item.kind = NICHE_OPT;
    item.inner = TEXT;
    return item;
  }
  if (a.kind == BYTE_ARRAY) {
    Slot v = {0};
    v.kind = INTEGER;
    v.word = ((const unsigned char *)a.ptr)[i];
    return v;
  }
  if (a.kind == ARRAY && a.owner->descriptor == int_lanes)
    return (Slot){.kind = INTEGER, .word = ((const int64_t *)a.ptr)[i]};
  if (a.kind == ARRAY && a.owner->descriptor == bool_lanes)
    return (Slot){.kind = BOOLEAN, .word = ((const uint8_t *)a.ptr)[i]};
  return ((const Slot *)a.ptr)[i];
}
// ADR 0343. Packed pairs own no child Slots. The address of this private
// descriptor distinguishes a numeric window from a record with the same name.
static const char complex_lanes[] = "Complex";
typedef struct { int64_t re, im; } ComplexPair;
static int pair_storage(Slot v) {
  return v.owner && v.owner->descriptor == complex_lanes;
}
// A standalone pair shares its block with the header. Array-backed pairs
// (several lanes, growable) keep the separate allocation of `allocate`.
typedef struct { Header h; ComplexPair pair; } PairObject;
static Header *allocate_pair(Frame *f) {
  return allocate_inline(f, offsetof(PairObject, pair), 1, sizeof(ComplexPair), 0);
}
// Only explicitly binary32 tensors promote their lanes to F64 on read.
// Array[F32] keeps its own kind. Ordinary Array[F64] always uses wide_lanes.
static const char narrow_lanes[] = "@compressed_f64";
static const char f32_lanes[] = "@f32";
static int is_real(Slot v) { return v.kind == FLOAT64 || v.kind == FLOAT32; }
static int single_lanes(const Header *h) {
  return h->descriptor == narrow_lanes || h->descriptor == f32_lanes;
}
static const char wide_lanes[] = "@f64";
static int real_storage(Slot v) {
  return (v.kind == ARRAY || v.kind == TENSOR) && v.owner &&
         (single_lanes(v.owner) || v.owner->descriptor == wide_lanes);
}
static size_t lane_width(Slot v) {
  return v.owner->stride;
}
static const char *integer_lanes(U kind) {
  return kind == INTEGER ? int_lanes : kind == BOOLEAN ? bool_lanes : NULL;
}
static size_t integer_width(U kind) {
  return kind == INTEGER ? sizeof(int64_t) : sizeof(uint8_t);
}
static void write_integer(Header *h, size_t i, int64_t word) {
  if (h->descriptor == int_lanes) ((int64_t *)h->fields)[i] = word;
  else ((uint8_t *)h->fields)[i] = (uint8_t)word;
}
// Every reader and writer of packed real lanes uses one effective type, float
// or double. Slot words are int64_t, and memcpy from an int64_t object would
// give allocated lanes that type (C99 6.5p6). The word therefore crosses in a
// double object. Only bytes move, so signaling NaNs survive.
static int64_t wide_word(const void *lanes, size_t i) {
  int64_t word;
  memcpy(&word, (const double *)lanes + i, sizeof word);
  return word;
}
static void put_wide_word(void *lanes, size_t i, int64_t word) {
  double x;
  memcpy(&x, &word, sizeof x);
  memcpy((double *)lanes + i, &x, sizeof x);
}
static Slot real_at(Slot v, size_t i) {
  Slot part = {.kind = v.owner->descriptor == f32_lanes ? FLOAT32 : FLOAT64};
  if (single_lanes(v.owner)) {
    double x = ((const float *)v.ptr)[i];
    memcpy(&part.word, &x, sizeof(x));
  } else {
    part.word = wide_word(v.ptr, i);
  }
  return part;
}
static void write_real(Header *h, size_t i, int64_t bits) {
  if (single_lanes(h)) {
    double x;
    memcpy(&x, &bits, sizeof(x));
    ((float *)h->fields)[i] = (float)x;
  } else {
    put_wide_word(h->fields, i, bits);
  }
}
static Slot pair_part(Slot v, size_t i) {
  const ComplexPair *p = v.ptr;
  return (Slot){.kind = FLOAT64, .word = i ? p->im : p->re};
}
static Slot pair_at(Slot v, size_t i) {
  return (Slot){.kind = VARIANT, .owner = v.owner,
                .ptr = (const ComplexPair *)v.ptr + i, .u.len = 2};
}
static U depth(Slot v) {
  if (v.kind == BYTE_ARRAY)
    return 1;
  if ((v.kind == NICHE_OPT || is_niche(v.kind)) && v.inner == BYTE_ARRAY)
    return 2;
  if (v.kind == VARIANT && pair_storage(v)) return 1;
  if (v.kind == NICHE_OPT)
    return v.owner ? v.owner->depth + 1 : 1;
  if (is_niche(v.kind))
    return v.owner->depth + 1;
  if (v.owner)
    return v.owner->depth;
  // The container keeps its cached depth until the write fills the hole.
  if (v.kind == VACANT) return (U)v.word;
  return v.kind == TAG || v.kind == INLINE;
}
// Exact depth of an array of Slots after an element that reached h->depth was
// dropped or replaced. h->depth is still an upper bound, so reaching it ends
// the search. The first text_len elements are known to be at most ascii_prefix
// deep. That prefix ends about sqrt(len) elements before the end: repeated
// pops visit only the rest, and start over after sqrt(len) pops at the
// earliest. A new owner starts with the empty prefix.
static void update_array_depth(Header *h) {
  size_t n = h->len, step = 64, i = h->text_len;
  U limit = h->depth, d = (U)h->ascii_prefix + 1;
  while (step < n / step) step *= 2;
  if (i > n) {
    i = 0;
    d = 1;
  }
  if (n - i > 2 * step)
    for (; i < n - step && d < limit; ++i) {
      U k = depth(h->fields[i]) + 1;
      if (k > d) d = k;
    }
  h->text_len = i;
  h->ascii_prefix = d - 1;
  for (; i < n && d < limit; ++i) {
    U k = depth(h->fields[i]) + 1;
    if (k > d) d = k;
  }
  h->depth = d;
}
// Keep the known depth of the prefix before fields[at] is replaced in place by
// a child of depth `next`. The caller then updates h->depth.
static void replace_child_depth(Header *h, size_t at, U next) {
  if (at >= h->text_len) return;
  if (next >= h->ascii_prefix) h->ascii_prefix = next;
  else if (depth(h->fields[at]) == h->ascii_prefix)
    h->text_len = h->ascii_prefix = 0;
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
  if (v.kind == VARIANT && pair_storage(v)) return pair_part(v, i);
  // Ordered prelude consumers see a balanced WgNode over a range of
  // sorted buckets. The switch has already prepared the immutable index.
  if (hashed(v)) {
    size_t n = v.u.len, mid = n / 2;
    if (!i) {
      int64_t height = 0;
      for (; n; n >>= 1) ++height;
      return (Slot){.kind = INTEGER, .word = height};
    }
    if (i == 1) return (Slot){.kind = INTEGER, .word = (int64_t)n};
    const Rank *order = tree_order(v);
    if (i < 4) return ordered_field(v, order[mid], i - 2);
    size_t len = i == 4 ? mid : n - mid - 1;
    return (Slot){.kind = VARIANT, .word = len != 0, .owner = v.owner,
                  .ptr = order + (i == 4 ? 0 : mid + 1), .u.len = len};
  }
  return v.owner->fields[i];
}
// #659. A read whose child the plan writes back, or never reads again. The
// plan proves that no code can name the hole. Here the container must also be
// the only reference to its owner, or another value could see the hole. Every
// other case, and every layout without child Slots, retains the child.
#define TAKE_VALUE 1024u
static int sole(const Slot *v) {
  return v->owner && !v->borrowed && unique(v->owner);
}
static Slot vacate(Slot *child) {
  Slot v = *child;
  *child = (Slot){.kind = VACANT, .word = (int64_t)depth(v)};
  return v;
}
static int fixed_slots(const Slot *v) {
  const Header *h = v->owner;
  return (v->kind == RECORD || v->kind == VARIANT) && h &&
         h->layout == PAYLOAD_INLINE && h->stride == sizeof(Slot) &&
         h->fields == ((const FixedObject *)h)->slots;
}
static Slot take_field(Frame *f, Slot *src, size_t i) {
  if (fixed_slots(src) && i < src->owner->len && src->owner->fields[i].owner &&
      sole(src))
    return vacate(&src->owner->fields[i]);
  return retain(f, project(*src, i));
}
static Slot take_item(Frame *f, Slot *src, size_t i) {
  Slot *child = (Slot *)src->ptr + i;
  Header *h = src->owner;
  // The write must be able to fill the hole in the same buffer.
  if (child->owner && h->layout == PAYLOAD_SEPARATE && src->ptr == h->fields &&
      src->u.len == h->len && sole(src))
    return vacate(child);
  return retain(f, *child);
}
static U report(Context *ctx, const Site *s, U code, const char *msg) {
  Trap t = {code, s->span, msg, strlen(msg), ctx->frame};
  return shiki_rt_trap(ctx, &t);
}
