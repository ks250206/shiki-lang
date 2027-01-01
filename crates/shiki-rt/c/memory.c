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
  // Not a union: GCC then splits a Slot into registers. It copies a structure
  // that holds a union in blocks of 16 bytes, and such a load has to wait if
  // the fields were just written one by one.
  struct { size_t len; } u;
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
  // Niche Option stores presence in inner, independently of ownership.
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
  PAYLOAD_BYTES = 4,
  PAYLOAD_TEMP = 5,
  PAYLOAD_IMMORTAL = 3  // read-only Header followed by literal bytes (ADR 0420)
};
// A name is diagnostic data only. Private representation and finalization
// never depend on interning strings or on the address of a code site.
typedef enum {
  SLOT_STORAGE, int_lanes, bool_lanes, wide_lanes, narrow_lanes, f32_lanes,
  complex_lanes, opt_int, opt_bool, opt_float, opt_text, selected_text,
  short_text, hash_tree, hash_node, TYPED, ROWS, STRINGS, OPTIONS, LIMBS,
  char_lanes // Unicode scalars in words, like int_lanes (#1247)
} Storage;
enum { FINAL_NONE, FINAL_HOST, FINAL_TASK, FINAL_NET, FINAL_STREAM };
typedef struct {
  uint16_t stride;
  uint8_t storage, refs, arity, static_depth, alignment, finalizer;
  uint8_t kinds[8];
  const char *name;
} Desc;
struct Header {
  union { size_t strong; Header *pending; };
  U tag;
  unsigned depth : 24, layout : 8;
  size_t len; // fully initialized fields or rows
  Desc *desc;
  Slot *fields;
};
typedef struct {
  Header h;
  Desc desc;
  size_t capacity, text_len, ascii_prefix;
  Header *index;
} Buffer;
typedef struct { Header h; Desc desc; Slot slots[]; } FixedObject;
// A Slot has six words. Passed by value through a call it goes to memory and
// back, and GCC keeps even the smallest helper out of line in a large caller.
// RT_HOT is for functions whose many cases each look rare: GCC compiles rare
// code for size, with string instructions for every copy of a Slot.
#if defined(__GNUC__) || defined(__clang__)
#define RT_INLINE inline __attribute__((always_inline))
#define RT_NOINLINE __attribute__((noinline))
#define RT_HOT __attribute__((hot))
#elif defined(_MSC_VER)
#define RT_INLINE __forceinline
#define RT_NOINLINE __declspec(noinline)
#define RT_HOT
#else
#define RT_INLINE inline
#define RT_NOINLINE
#define RT_HOT
#endif
static RT_INLINE Buffer *buffer(const Header *h) { return (Buffer *)(void *)h; }
// Read-only literals have no relocations. Their descriptor follows Header.
static const Desc *description(const Header *h) {
  if (!h) return NULL;
  return h->layout == PAYLOAD_IMMORTAL ? &buffer(h)->desc : h->desc;
}
static Storage storage(const Header *h) {
  const Desc *d = description(h);
  return d ? (Storage)d->storage : SLOT_STORAGE;
}
// Keep ABI checks at compile time even in C99 and MSVC's default C mode.
#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
#define RT_ASSERT_NAMED(cond, msg, name) _Static_assert(cond, msg)
#else
#define RT_ASSERT_NAMED(cond, msg, name) typedef char name[(cond) ? 1 : -1]
#endif
#define RT_ASSERT_NAME_(line) shiki_rt_assert_##line
#define RT_ASSERT_NAME(line) RT_ASSERT_NAME_(line)
#define RT_STATIC_ASSERT(cond, msg) RT_ASSERT_NAMED(cond, msg, RT_ASSERT_NAME(__LINE__))
RT_STATIC_ASSERT(offsetof(Desc, refs) == SHIKI_LAYOUT_DESC_REFS && offsetof(Desc, arity) == SHIKI_LAYOUT_DESC_ARITY &&
               offsetof(Desc, static_depth) == SHIKI_LAYOUT_DESC_DEPTH && offsetof(Desc, alignment) == SHIKI_LAYOUT_DESC_ALIGN &&
               offsetof(Desc, kinds) == SHIKI_LAYOUT_DESC_KINDS && offsetof(Desc, name) == 16, "static Desc");
// ABI v4 keeps Desc unchanged. An unused kind in a TYPED variant
// identifies its schema. ROWS uses a tag word followed by raw scalar words.
#define ENUM_ROW 255
static int enum_rows(const Desc *d) {
  return d && d->storage == ROWS && d->kinds[0] == ENUM_ROW;
}
static int enum_shape(const Desc *d) {
  return d && d->storage == TYPED && d->arity < 8 && d->kinds[7] == ENUM_ROW;
}
static const char *enum_case(const char *schema, size_t tag) {
  const char *entry = schema + 3;
  while (tag--) entry += 9 + strlen(entry + 8);
  return entry;
}
static const char *display_name(const Header *h) {
  // A ROWS schema is binary. Only its active Slot has a variant name.
  if (enum_rows(h->desc)) return "@enum";
  if (enum_shape(h->desc) && h->desc->name)
    return enum_case(h->desc->name, h->tag) + 8;
  if (h->desc && h->desc->storage == TYPED && !h->desc->name)
    return (const char *)(h->desc + 1);
  if (storage(h) == complex_lanes) return "Complex";
  return h->layout == PAYLOAD_IMMORTAL ? (const char *)(buffer(h) + 1) :
         h->desc ? h->desc->name : NULL;
}
static Desc describe(size_t width) {
  assert(width <= UINT16_MAX);
  return (Desc){.stride = (uint16_t)width, .alignment = width % 8 == 0 ? 8 :
                width % 4 == 0 ? 4 : width % 2 == 0 ? 2 : 1};
}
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
  return h->desc && h->desc->finalizer == FINAL_TASK;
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
  return h->desc && h->desc->finalizer == FINAL_NET ? (int)h->tag : -1;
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
  return h->desc && h->desc->finalizer == FINAL_STREAM;
}
#endif


// The private link has room for both a flat allocation (ptr) and the
// persistent trie (owner). A flat snapshot may cache its immutable trie.
// Both representations feed the same iterative release chain.
typedef struct {
  Header h;
  size_t capacity;
  uint64_t hash;   // common hash of a collision leaf
  uint32_t bitmap; // zero for leaves, otherwise one bit per child
  U ends; // cached min/max child indices, or zero
  Slot slots[];
} Hamt;
typedef struct EndIndex EndIndex;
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
// The trie link has no length. The word holds an EndIndex, or zero.
static EndIndex *ends_of(const Table *t) { return (EndIndex *)t->trie.u.len; }
static int hashed(Slot t) {
  return t.owner && storage(t.owner) == hash_tree;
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
// Frame and Slot have 8-byte alignment.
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
// The producer parses these same macros in build.rs.
#define CHECK_OFFSET(type, field, key) \
  RT_ASSERT_NAMED(offsetof(type, field) == SHIKI_LAYOUT_##key, #type "." #field, shiki_rt_offset_##type##_##field)
CHECK_OFFSET(Header, tag, H_TAG);
CHECK_OFFSET(Header, len, H_LEN);
CHECK_OFFSET(Header, desc, H_DESC);
CHECK_OFFSET(Header, fields, FIELDS);
CHECK_OFFSET(Buffer, desc, LANE_WIDTH);
CHECK_OFFSET(Buffer, capacity, CAPACITY);
CHECK_OFFSET(Slot, kind, KIND);
CHECK_OFFSET(Slot, borrowed, BORROWED);
CHECK_OFFSET(Slot, inner, INNER);
CHECK_OFFSET(Slot, owner, OWNER);
CHECK_OFFSET(Slot, ptr, PTR);
CHECK_OFFSET(Slot, u, LEN);
CHECK_OFFSET(Frame, slots, SLOTS);
CHECK_OFFSET(Context, depth, DEPTH_OFFSET);
CHECK_OFFSET(Context, limit, LIMIT_OFFSET);
CHECK_OFFSET(Context, frame, FRAME_OFFSET);
CHECK_OFFSET(Context, callers, CALLERS);
#undef CHECK_OFFSET
RT_STATIC_ASSERT(sizeof(Header) == SHIKI_LAYOUT_H_SIZE && sizeof(Desc) == SHIKI_LAYOUT_DESC_SIZE &&
               offsetof(Desc, storage) == SHIKI_LAYOUT_STORAGE &&
               TYPED == SHIKI_LAYOUT_TYPED && ROWS == SHIKI_LAYOUT_ROWS &&
               sizeof(FixedObject) == SHIKI_LAYOUT_FIXED_SIZE &&
               sizeof(Buffer) == SHIKI_LAYOUT_BUFFER_SIZE && offsetof(Desc, stride) == 0 &&
               sizeof(Slot) == SHIKI_LAYOUT_STRIDE && offsetof(Slot, word) == 0 &&
               offsetof(Header, strong) == 0 && SHIKI_VALUE_DEPTH + 2 < (1u << 24) &&
               offsetof(Frame, chunk) == 8 && offsetof(Frame, counts) == 16 &&
               offsetof(Frame, n) == 24 && sizeof(double) == 8, "ABI v4");
#ifdef _MSC_VER
#define RT_ALIGNOF(T) __alignof(T)
#else
#define RT_ALIGNOF(T) _Alignof(T)
#endif
RT_STATIC_ASSERT(RT_ALIGNOF(Header) <= 16 && RT_ALIGNOF(Desc) <= 16 &&
               RT_ALIGNOF(Slot) <= 8 && RT_ALIGNOF(Buffer) <= 16 &&
               offsetof(FixedObject, slots) % RT_ALIGNOF(Slot) == 0, "payload alignment");
RT_STATIC_ASSERT(SHIKI_RT_ABI_VERSION == 4 && SHIKI_SLOT_VERSION == 4 &&
               TEXT == 3 && ARRAY == 4 && RECORD == 5 && VARIANT == 6 &&
               CLOSURE == 8 && TAG == 10 && INLINE == 11 && NICHE_OPT == 12 &&
               UNIT == 0 && INTEGER == 1 && BOOLEAN == 2 &&
               OCTETS == 15 && BYTE_ARRAY == 16 && CHARACTER == 35 && FLOAT64 == 79 &&
               TENSOR == 121 && FLOAT32 == 122, "Slot kinds");
// A constant site record in the module. Operand ids precede literal bytes.
typedef struct {
  int64_t imm;
  Span span;
  U dst, n;
  U ids[];
} Site;
RT_STATIC_ASSERT(offsetof(Site, dst) == 20 && offsetof(Site, ids) == 28, "Site");

// Parallel programs share immutable payloads only. Every worker owns its
// slots and pins shared headers. An in-place update still requires the
// unique owner, including when a callback returns an input or a capture.
// A static owner has strong == SIZE_MAX. Test its immutable layout, never
// race a mutable count or issue even a compare-exchange against read-only data.
static int immortal(const Header *h) { return h->layout == PAYLOAD_IMMORTAL; }

#ifdef SHIKI_PARALLEL
// Also imported by CLIF. How many threads or task groups may now use the
// objects of the program next to the running one. While it is zero, that
// thread is alone, and counts and Cells need no atomic access.
//
// Add one before creating *any* worker. Take it back only after an acquire of
// everything that the worker released: a join, or the counters of tasks.c.
// Only the one thread that runs the program can change zero, by its own calls,
// so no operation ever straddles such a change. Embedders must add one before
// sharing Slots with a thread. They may keep it.
U shiki_rt_workers_started;
#ifdef _MSC_VER
#define workers_started() _InterlockedCompareExchange((volatile long *)&shiki_rt_workers_started, 0, 0)
#define start_workers() ((void)_InterlockedExchangeAdd((volatile long *)&shiki_rt_workers_started, 1))
#define stop_workers() ((void)_InterlockedExchangeAdd((volatile long *)&shiki_rt_workers_started, -1))
#define atomic_inc(h) _InterlockedIncrement64((volatile __int64 *)&(h)->strong)
#define atomic_dec(h) _InterlockedDecrement64((volatile __int64 *)&(h)->strong)
#define atomic_unique(h) (_InterlockedCompareExchange64((volatile __int64 *)&(h)->strong, 0, 0) == 1)
#else
#define workers_started() __atomic_load_n(&shiki_rt_workers_started, __ATOMIC_ACQUIRE)
#define start_workers() ((void)__atomic_fetch_add(&shiki_rt_workers_started, 1, __ATOMIC_SEQ_CST))
#define stop_workers() ((void)__atomic_fetch_sub(&shiki_rt_workers_started, 1, __ATOMIC_ACQ_REL))
#define atomic_inc(h) __atomic_add_fetch(&(h)->strong, 1, __ATOMIC_RELAXED)
#define atomic_dec(h) __atomic_sub_fetch(&(h)->strong, 1, __ATOMIC_ACQ_REL)
#define atomic_unique(h) (__atomic_load_n(&(h)->strong, __ATOMIC_ACQUIRE) == 1)
#endif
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

static RT_INLINE Slot take(Slot *src) {
  Slot v = *src;
  memset(src, 0, sizeof(*src));
  return v;
}
// ADR 0444. Only a proven live parent may back this Slot. All ordinary
// publication paths call retain, which also clears the borrow marker.
static RT_INLINE Slot borrow_slot(Slot v) {
  v.borrowed = 1;
  return v;
}
static RT_INLINE Slot retain(Frame *f, Slot v) {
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
  if ((h->layout == PAYLOAD_SEPARATE || h->layout == PAYLOAD_BYTES) && buffer(h)->index) {
    free(buffer(h)->index);
    buffer(h)->index = NULL;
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
// Typed values have up to eight fields. Kinds determine the byte offsets.
// An owner-only field is legal only if its tag, address and length are
// recoverable from the header. A view always carries all three words.
typedef struct { Header *owner; const void *ptr; size_t len; } View;
RT_STATIC_ASSERT(sizeof(View) == SHIKI_LAYOUT_VIEW_SIZE, "inline view");
typedef struct { int64_t word; View view; U inner; } OptionalView;
typedef struct { int64_t word; U kind, present; } OptionalWord;
static size_t field_size(U kind) {
  return kind == TEXT || kind == OCTETS || kind == ARRAY || kind == BYTE_ARRAY ||
         kind == RECORD ? sizeof(View) : 8;
}
// Leading words are indexed directly by scalar CLIF loads. Extra words
// for interior pointers and lengths follow in declaration order.
static size_t view_offset(const Desc *d, size_t at) {
  size_t offset = d->arity * 8;
  for (size_t i = 0; i < at; ++i)
    if (field_size(d->kinds[i]) == sizeof(View)) offset += 16;
  return offset;
}
static Slot unpack_field(const Desc *d, const void *ptr, size_t i) {
  const char *p = (const char *)ptr + i * 8;
  Slot v = {.kind = d->kinds[i]};
  if (field_size(v.kind) == sizeof(View)) {
    const char *tail = (const char *)ptr + view_offset(d, i);
    memcpy(&v.owner, p, sizeof v.owner);
    memcpy(&v.ptr, tail, sizeof v.ptr);
    memcpy(&v.u.len, tail + 8, sizeof v.u.len);
  } else if (v.kind == VARIANT) {
    memcpy(&v.owner, p, sizeof v.owner);
    if (!v.owner) return (Slot){0}; // taken field
    v.word = v.owner->tag;
    v.ptr = immortal(v.owner) ? (const void *)(buffer(v.owner) + 1) : v.owner->fields;
    v.u.len = v.owner->len;
  } else {
    memcpy(&v.word, p, sizeof v.word);
  }
  return v;
}
static int typed_desc(Desc *d, const char *name, const Slot *slots, const U *ids, size_t n) {
  if (!n || n > sizeof d->kinds || !name || !*name || *name == '@' ||
      *name == '$' || *name == '<') return 0;
  *d = (Desc){.storage = TYPED, .arity = (uint8_t)n, .name = name,
              .static_depth = 1, .alignment = 8};
  for (size_t i = 0; i < n; ++i) {
    Slot v = slots[ids[i]];
    switch (v.kind) {
    case INTEGER: case BOOLEAN: case CHARACTER: case FLOAT32: case FLOAT64: case UNIT:
      if (v.kind == FLOAT64 && v.inner) return 0;
      break;
    case VARIANT:
      if (!v.owner || hashed(v) || v.word != v.owner->tag ||
          v.u.len != v.owner->len || (!immortal(v.owner) && v.ptr != v.owner->fields))
        return 0;
      d->static_depth = 0;
      d->refs |= 1u << i;
      break;
    case RECORD: case OCTETS: case TEXT: case ARRAY: case BYTE_ARRAY:
      if (v.word) return 0;
      if (v.kind != TEXT && v.kind != OCTETS) d->static_depth = 0;
      d->refs |= 1u << i;
      break;
    default: return 0;
    }
    d->kinds[i] = (uint8_t)v.kind;
    d->stride += (uint16_t)field_size(v.kind);
  }
  return 1;
}
static void pack_fields(Frame *f, Header *h, Slot *slots, const U *ids,
                        const unsigned char *moves) {
  char *p = (char *)h->fields;
  if (!h->desc->refs) {
    // Scalar moves have no owner to transfer or clear.
    for (size_t i = 0; i < h->desc->arity; ++i)
      memcpy(p + 8 * i, &slots[ids[i]].word, 8);
    h->len = h->desc->arity;
    return;
  }
  char *tail = p + h->desc->arity * 8;
  for (size_t i = 0; i < h->desc->arity; ++i) {
    Slot v = moves && moves[i] ? take(&slots[ids[i]]) : retain(f, slots[ids[i]]);
    if (field_size(v.kind) == sizeof(View)) {
      memcpy(p, &v.owner, sizeof v.owner);
      memcpy(tail, &v.ptr, sizeof v.ptr);
      memcpy(tail + 8, &v.u.len, sizeof v.u.len);
      tail += 16;
    } else if (v.kind == VARIANT) {
      memcpy(p, &v.owner, sizeof v.owner);
    } else {
      memcpy(p, &v.word, sizeof v.word);
    }
    p += 8;
    ++h->len;
  }
}
static RT_INLINE int compact(Storage k) { return k == ROWS || k == STRINGS || k == OPTIONS; }
static Slot unpack_item(const Desc *d, Header *h, const void *p) {
  if (enum_rows(d)) {
    int64_t tag;
    memcpy(&tag, p, 8);
    const char *entry = enum_case(d->name, (size_t)tag);
    return (Slot){.kind = VARIANT, .word = tag, .owner = h,
                  .ptr = (const char *)p + 8, .u.len = (uint8_t)*entry};
  }
  if (d->storage == ROWS)
    return (Slot){.kind = d->name && !*d->name ? VARIANT : RECORD,
                  .owner = h, .ptr = p, .u.len = d->arity};
  if (d->storage == STRINGS) {
    const View *x = p;
    return (Slot){.kind = TEXT, .owner = x->owner, .ptr = x->ptr, .u.len = x->len};
  }
  if (d->stride == sizeof(OptionalWord)) {
    const OptionalWord *x = p;
    if (!x->present) return (Slot){.kind = TAG, .ptr = "None"};
    return (Slot){.kind = INLINE, .word = 1, .inner = x->kind,
                  .u.len = (size_t)x->word, .ptr = "Some"};
  }
  const OptionalView *x = p;
  return (Slot){.kind = NICHE_OPT, .inner = x->inner, .owner = x->view.owner,
                .word = x->word, .ptr = x->view.ptr, .u.len = x->view.len};
}
// All references occupy the leading word of their field, including views.
static Header *row_owner(const void *ptr, size_t i) {
  Header *child;
  memcpy(&child, (const char *)ptr + 8 * i, sizeof child);
  return child;
}
static Header *queue_row(Frame *f, Header *next, Header *h, const void *ptr, size_t n) {
  const Desc *d = h->desc;
  if (!d->refs) return next;
  if (d->storage == STRINGS || d->storage == OPTIONS)
    return queue_child(f, next, unpack_item(d, h, ptr).owner);
  while (n) {
    --n;
    if (d->refs & (1u << n))
      next = queue_child(f, next, row_owner(ptr, n));
  }
  return next;
}

// Cache only fixed-size typed allocations. The descriptor's stride is
// immutable until the last decrement. Its class travels with the object,
// including when a different thread performs the last release.
RT_STATIC_ASSERT(sizeof(View) * sizeof(((Desc *)0)->kinds) == SHIKI_LAYOUT_MAX_ROW, "row scratch");
#undef RT_STATIC_ASSERT
#undef RT_ASSERT_NAME
#undef RT_ASSERT_NAME_
#undef RT_ASSERT_NAMED
enum { CACHE_CLASSES = SHIKI_LAYOUT_MAX_ROW / 8, CACHE_BYTES = 512 * 1024 };
#ifdef _MSC_VER
#define RT_TLS __declspec(thread)
#else
#define RT_TLS __thread
#endif
static RT_TLS struct {
  unsigned roots;
  Header *head[CACHE_CLASSES];
  unsigned count[CACHE_CLASSES];
} recycle;
static void cache_begin(void) { ++recycle.roots; }
static void cache_end(void) {
  assert(recycle.roots);
  if (--recycle.roots) return;
  for (size_t i = 0; i < CACHE_CLASSES; ++i) {
    Header *h = recycle.head[i];
    while (h) {
      Header *next = h->pending;
      free(h);
      h = next;
    }
    recycle.head[i] = NULL;
    recycle.count[i] = 0;
  }
}
static void recycle_typed(Header *h) {
  size_t bin = h->desc->stride / 8 - 1;
  assert(bin < CACHE_CLASSES);
  if (recycle.roots && recycle.count[bin] < CACHE_BYTES / (sizeof(FixedObject) + h->desc->stride)) {
    h->pending = recycle.head[bin];
    recycle.head[bin] = h;
    ++recycle.count[bin];
  } else free(h);
}
static void set_shape(Header *h, const Desc *d) {
  if (d->name) {
    FixedObject *o = (FixedObject *)h;
    o->desc = *d;
    h->desc = &o->desc;
  } else {
    // Immutable descriptor in the generated Site pool.
    h->desc = (Desc *)(void *)d;
  }
}
// The caller still has to set the descriptor.
static Header *allocate_block(Frame *f, size_t stride, U levels, Header *scratch) {
  size_t bin = stride / 8 - 1;
  assert(bin < CACHE_CLASSES);
  Header *h = scratch;
  if (!h) {
    h = recycle.head[bin];
    if (h) {
      recycle.head[bin] = h->pending;
      --recycle.count[bin];
    } else {
      h = rt_malloc(f->counts, sizeof(FixedObject) + stride);
      if (!h) return NULL;
    }
    if (f->counts) {
      ++f->counts->alloc_count;
      ++f->counts->inline_count;
      f->counts->payload_bytes += stride;
    }
  }
  FixedObject *o = (FixedObject *)h;
  o->h = (Header){.strong = 1, .depth = levels & 0xffffff,
                  .layout = scratch ? PAYLOAD_TEMP : PAYLOAD_INLINE,
                  .fields = o->slots};
  return h;
}
static Header *allocate_shape(Frame *f, const Desc *d, Header *scratch) {
  Header *h = allocate_block(f, d->stride, 0, scratch);
  if (h) set_shape(h, d);
  return h;
}
// A standalone row with the fields of `d`, the descriptor of its array. Copy
// that whole and correct it in place. A copy built on the stack field by field
// would be read back in wider pieces, and such a load waits for the stores.
static Header *allocate_row(Frame *f, const Desc *d, size_t stride, U levels) {
  assert(d->name);
  Header *h = allocate_block(f, stride, levels, NULL);
  if (!h) return NULL;
  set_shape(h, d);
  h->desc->storage = TYPED;
  h->desc->stride = (uint16_t)stride;
  return h;
}

static Header *release_flat(Frame *f, Table *t, Header *next);
static void release(Frame *f, Slot *v) {
  Header *h = v->borrowed ? NULL : v->owner;
  if (!h || immortal(h)) {
    memset(v, 0, sizeof(*v));
    return;
  }
  if (h->layout == PAYLOAD_TEMP) {
    assert(h->strong == 1);
    if (!h->desc->refs) { memset(v, 0, sizeof(*v)); return; }
  } else if (f->counts) {
    ++f->counts->release_count;
    if (v->kind == SPENT) ++f->counts->reuse_abandoned_count;
  }
  memset(v, 0, sizeof(*v));
  if (dec_ref(h))
    return;
  drop_index(h);
  h->pending = NULL;
  while (h) {
    Header *next = h->pending;
    Storage k = h->desc ? (Storage)h->desc->storage : SLOT_STORAGE;
    if (k == TYPED) {
      next = queue_row(f, next, h, h->fields, h->len);
    } else if (k == STRINGS) {
      const View *views = (const View *)h->fields;
      for (size_t i = h->len; i; --i) next = queue_child(f, next, views[i - 1].owner);
    } else if (compact(k)) {
      if (h->desc->refs) for (size_t i = h->len; i; --i)
        next = queue_row(f, next, h, (char *)h->fields + (i - 1) * h->desc->stride,
                         h->desc->arity);
    } else {
      for (size_t i = h->len; i; --i)
        next = queue_child(f, next, h->fields[i - 1].owner);
    }
    // A host resource closes independently of where its payload lives.
#ifdef SHIKI_USER_HOST
    if (h->desc && h->desc->finalizer == FINAL_HOST)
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
      free(ends_of((Table *)h));
      break;
    default: break; // PAYLOAD_INLINE: released with h itself
    }
    if (h->layout == PAYLOAD_TEMP) { h = next; continue; }
    if (k == TYPED) recycle_typed(h);
    else free(h);
    if (f->counts) ++f->counts->free_count;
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
  Header *h = rt_malloc(f->counts, sizeof(Buffer));
  if (!h)
    return NULL;
  Buffer *b = buffer(h);
  *b = (Buffer){.h = {.strong = 1, .desc = &b->desc}, .desc = describe(stride),
                .capacity = n, .text_len = stride == 1 ? n : 0};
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
static RT_INLINE Header *allocate_payload(Frame *f, size_t base, size_t n, size_t stride, int zero) {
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
  Desc *d = (Desc *)(h + 1);
  *d = describe(stride);
  *h = (Header){.strong = 1, .desc = d, .layout = PAYLOAD_INLINE,
                .fields = (Slot *)((char *)h + base)};
  if (base == sizeof(Buffer)) {
    h->layout = PAYLOAD_BYTES;
    buffer(h)->capacity = n;
    buffer(h)->index = NULL;
    buffer(h)->ascii_prefix = 0;
    buffer(h)->text_len = n;
  }
  return h;
}
static Header *allocate_inline(Frame *f, size_t base, size_t n, size_t stride, int zero) {
  return allocate_payload(f, base, n, stride, zero);
}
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
      h->layout != PAYLOAD_INLINE ||
      (storage(h) != TYPED && (storage(h) != SLOT_STORAGE || description(h)->stride != sizeof(Slot))) ||
      h->len != n || n > UINT32_MAX ||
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
  // SPENT has no children. Preserve capacity in the now private tag.
  h->tag = (U)h->len;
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
    if (storage(src->owner) == TYPED) {
      if (src->owner->desc->refs & (1u << i)) {
        Slot child = unpack_field(src->owner->desc, fields, i);
        release(f, &child);
      }
    } else if (fields[i].owner) release(f, &fields[i]);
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
  if (!unique(h) || h->len || h->tag != n || h->layout != PAYLOAD_INLINE || storage(h) != SLOT_STORAGE ||
      description(h)->stride != sizeof(Slot) || h->fields != ((FixedObject *)h)->slots) {
    release(f, token);
    return allocate_fixed(f, n);
  }
  take(token);
  h->tag = h->depth = 0;
  *h->desc = describe(sizeof(Slot));
  if (f->counts) ++f->counts->reuse_hit_count;
  return h;
}
// Keep small text bytes in the same allocation as the header. Unlike a
// slot-relative pointer this stays valid across moves and niche wrapping.
// Growth copies the bytes out and switches to PAYLOAD_SEPARATE.
static Header *allocate_text(Frame *f, size_t n) {
  // As for inline text, callers fill the complete byte range.
  if (n > 24) return allocate_lanes(f, n, 1);
  Header *h = allocate_inline(f, sizeof(Buffer), 24, 1, 0);
  if (!h) return NULL;
  h->desc->storage = short_text;
  buffer(h)->text_len = n;
  return h;
}
static RT_INLINE int is_niche(U kind) {
  return kind == NICHE_OK || kind == NICHE_ERR;
}
// UNIT is never a niche payload.
static RT_INLINE int niche_some(Slot v) { return v.kind == NICHE_OPT && v.inner; }
// Packed owners have no child slots. Keep ARRAY as the logical kind so
// projections, comparisons and niche wrappers see exactly the same value.
// ADR 0329. Numeric options own words followed by a validity bitmap. The
// capacity is the original lane count, including for nonzero-offset views.
// A required text column pins its original Array[String] as its only child.
static int nullable_words(Slot v) {
  if (v.kind != ARRAY) return 0;
  Storage d = storage(v.owner);
  return d == opt_int || d == opt_float || d == opt_bool;
}
static int text_options(Slot v) {
  return v.kind == ARRAY && storage(v.owner) == opt_text;
}
static int text_selection(Slot v) {
  return v.kind == ARRAY && storage(v.owner) == selected_text;
}
static uint64_t *validity(Header *h) {
  return (uint64_t *)h->fields + buffer(h)->capacity;
}
static int valid_word(Slot v, size_t i) {
  size_t j = ((const int64_t *)v.ptr - (const int64_t *)v.owner->fields) + i;
  return (validity(v.owner)[j / 64] >> (j % 64)) & 1;
}
static Slot option_word(Slot v, size_t i) {
  if (!valid_word(v, i)) return (Slot){.kind = TAG, .ptr = "None"};
  Storage d = storage(v.owner);
  return (Slot){.word = 1, .kind = INLINE, .ptr = "Some",
                .inner = d == opt_int ? INTEGER : d == opt_float ? FLOAT64 : BOOLEAN,
                .u.len = (size_t)((const int64_t *)v.ptr)[i]};
}
static RT_INLINE size_t lane_width(Slot v);
static Slot array_item(Slot a, size_t i) {
  if (a.kind == ARRAY && compact(storage(a.owner))) {
    const Desc *d = a.owner->desc;
    return unpack_item(d, a.owner, (const char *)a.ptr + d->stride * i);
  }
  if (nullable_words(a)) return option_word(a, i);
  if (text_selection(a)) {
    int64_t row = ((const int64_t *)a.ptr)[i];
    if (row < 0) return (Slot){.kind = NICHE_OPT};
    // The selected source can itself be a compact nullable column.
    return array_item(a.owner->fields[0], (size_t)row);
  }
  if (text_options(a)) {
    // Required columns can borrow either a Slot lane or a compact View.
    Slot item;
    if (lane_width(a) == sizeof(View)) {
      Desc text = {.storage = STRINGS};
      item = unpack_item(&text, NULL, (const View *)a.ptr + i);
    } else {
      item = ((const Slot *)a.ptr)[i];
    }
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
  if (a.kind == ARRAY && storage(a.owner) == int_lanes)
    return (Slot){.kind = INTEGER, .word = ((const int64_t *)a.ptr)[i]};
  if (a.kind == ARRAY && storage(a.owner) == bool_lanes)
    return (Slot){.kind = BOOLEAN, .word = ((const uint8_t *)a.ptr)[i]};
  if (a.kind == ARRAY && storage(a.owner) == char_lanes)
    return (Slot){.kind = CHARACTER, .word = ((const int64_t *)a.ptr)[i]};
  return ((const Slot *)a.ptr)[i];
}
// ADR 0343. Packed pairs own no child Slots. The address of this private
// descriptor distinguishes a numeric window from a record with the same name.
typedef struct { int64_t re, im; } ComplexPair;
static int pair_storage(Slot v) {
  return v.owner && storage(v.owner) == complex_lanes;
}
// A standalone pair shares its block with the header. Array-backed pairs
// (several lanes, growable) keep the separate allocation of `allocate`.
typedef struct { Header h; Desc desc; ComplexPair pair; } PairObject;
static Header *allocate_pair(Frame *f) {
  return allocate_inline(f, offsetof(PairObject, pair), 1, sizeof(ComplexPair), 0);
}
// Only explicitly binary32 tensors promote their lanes to F64 on read.
// Array[F32] keeps its own kind. Ordinary Array[F64] always uses wide_lanes.
static int is_real(Slot v) { return v.kind == FLOAT64 || v.kind == FLOAT32; }
static int single_lanes(const Header *h) {
  return storage(h) == narrow_lanes || storage(h) == f32_lanes;
}
static int real_storage(Slot v) {
  return (v.kind == ARRAY || v.kind == TENSOR) && v.owner &&
         (single_lanes(v.owner) || storage(v.owner) == wide_lanes);
}
static RT_INLINE size_t lane_width(Slot v) {
  return description(v.owner)->stride;
}
static Storage integer_lanes(U kind) {
  return kind == INTEGER ? int_lanes : kind == BOOLEAN ? bool_lanes :
         kind == CHARACTER ? char_lanes : SLOT_STORAGE;
}
static size_t integer_width(U kind) {
  return kind == BOOLEAN ? sizeof(uint8_t) : sizeof(int64_t);
}
static void write_integer(Header *h, size_t i, int64_t word) {
  if (storage(h) == bool_lanes) ((uint8_t *)h->fields)[i] = (uint8_t)word;
  else ((int64_t *)h->fields)[i] = word;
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
  Slot part = {.kind = storage(v.owner) == f32_lanes ? FLOAT32 : FLOAT64};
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
// An empty named case uses the unit-tag representation with its
// display suffix. Other named cases have a field descriptor.
static int named_case(Slot v) {
  if (v.kind == TAG) return v.ptr && strchr(v.ptr, ' ') != NULL;
  if (v.kind != VARIANT || !v.owner) return 0;
  const char *name = display_name(v.owner);
  return name && *name == ':';
}
static U composite_depth(Slot v);
static inline U depth(Slot v) {
  if (v.kind <= ARRAY || v.kind == OCTETS) return v.owner ? v.owner->depth : 0;
  return composite_depth(v);
}
static U composite_depth(Slot v) {
  if ((v.kind == RECORD || v.kind == VARIANT) && v.owner && storage(v.owner) == ROWS) {
    const Desc *d = v.owner->desc;
    if (d->static_depth) return d->static_depth;
    U k;
    memcpy(&k, (const char *)v.ptr + d->stride - sizeof k, sizeof k);
    return k;
  }
  if (v.kind == BYTE_ARRAY)
    return 1;
  if ((v.kind == NICHE_OPT || is_niche(v.kind)) && v.inner == BYTE_ARRAY)
    return 2;
  if (v.kind == VARIANT && pair_storage(v)) return 1;
  if (v.kind == NICHE_OPT)
    return v.inner ? depth((Slot){.kind = v.inner, .owner = v.owner, .ptr = v.ptr}) + 1 : 1;
  if (is_niche(v.kind))
    return depth((Slot){.kind = v.inner, .owner = v.owner, .ptr = v.ptr}) + 1;
  if (v.owner)
    return v.owner->depth;
  // The container keeps its cached depth until the write fills the hole.
  if (v.kind == VACANT) return (U)v.word;
  return v.kind == TAG ? 1 + named_case(v) : v.kind == INLINE;
}
// Rows have a cached depth. Read it without expanding a temporary Slot.
static U child_depth(const Header *h, size_t i) {
  const Desc *d = h->desc;
  if (!compact(d->storage)) return depth(h->fields[i]);
  if (d->static_depth) return d->static_depth;
  if (d->storage == STRINGS) return 0;
  const char *p = (const char *)h->fields + i * d->stride;
  return depth(unpack_item(d, (Header *)h, p));
}
// Exact depth of an array after an element that reached h->depth was
// dropped or replaced. h->depth is still an upper bound, so reaching it ends
// the search. The first text_len elements are known to be at most ascii_prefix
// deep. That prefix ends about sqrt(len) elements before the end: repeated
// pops visit only the rest, and start over after sqrt(len) pops at the
// earliest. A new owner starts with the empty prefix.
static void update_array_depth(Header *h) {
  size_t n = h->len, step = 64, i = buffer(h)->text_len;
  U limit = h->depth, d = (U)buffer(h)->ascii_prefix + 1;
  while (step < n / step) step *= 2;
  if (i > n) {
    i = 0;
    d = 1;
  }
  if (n - i > 2 * step)
    for (; i < n - step && d < limit; ++i) {
      U k = child_depth(h, i) + 1;
      if (k > d) d = k;
    }
  buffer(h)->text_len = i;
  buffer(h)->ascii_prefix = d - 1;
  for (; i < n && d < limit; ++i) {
    U k = child_depth(h, i) + 1;
    if (k > d) d = k;
  }
  h->depth = d;
}
// Keep the known depth of the prefix before fields[at] is replaced in place by
// a child of depth `next`. The caller then updates h->depth.
static void replace_child_depth(Header *h, size_t at, U next) {
  if (at >= buffer(h)->text_len) return;
  if (next >= buffer(h)->ascii_prefix) buffer(h)->ascii_prefix = next;
  else if (child_depth(h, at) == buffer(h)->ascii_prefix)
    buffer(h)->text_len = buffer(h)->ascii_prefix = 0;
}
static Slot project(Slot v, size_t i) {
  Slot out = {0};
  if (v.kind == INLINE) {
    out.kind = v.inner;
    out.word = (int64_t)v.u.len;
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
    out.word = v.inner == VARIANT ? (int64_t)v.owner->tag : 0;
    if (v.inner == VARIANT && enum_rows(v.owner->desc))
      memcpy(&out.word, (const char *)v.ptr - 8, 8);
    out.owner = v.owner;
    out.ptr = v.ptr;
    out.u.len = v.u.len;
    return out;
  }
  if (v.kind == VARIANT && pair_storage(v)) return pair_part(v, i);
  if (v.kind == VARIANT && v.owner && enum_rows(v.owner->desc)) {
    const char *entry = enum_case(v.owner->desc->name, (size_t)v.word);
    Slot field = {.kind = (uint8_t)entry[1 + i]};
    memcpy(&field.word, (const char *)v.ptr + 8 * i, 8);
    return field;
  }
  if (storage(v.owner) == TYPED || storage(v.owner) == ROWS)
    return unpack_field(v.owner->desc, v.ptr, i);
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
#define BORROW_VALUE 32768u
static RT_INLINE int sole(const Slot *v) {
  return v->owner && !v->borrowed && unique(v->owner);
}
static RT_INLINE Slot vacate(Slot *child) {
  Slot v = *child;
  *child = (Slot){.kind = VACANT, .word = (int64_t)depth(v)};
  return v;
}
static RT_INLINE int fixed_slots(const Slot *v) {
  const Header *h = v->owner;
  return (v->kind == RECORD || v->kind == VARIANT) && h &&
         h->layout == PAYLOAD_INLINE && storage(h) == SLOT_STORAGE && description(h)->stride == sizeof(Slot) &&
         h->fields == ((const FixedObject *)h)->slots;
}
static Slot take_field(Frame *f, Slot *src, size_t i) {
  if (src->owner && storage(src->owner) == TYPED && i < src->owner->len &&
      (src->owner->desc->refs & (1u << i)) && sole(src)) {
    Slot child = project(*src, i);
    Header *empty = NULL;
    memcpy((char *)src->owner->fields + i * 8, &empty, sizeof empty);
    return child;
  }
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
const Slot *shiki_rt_field(Slot *tmp, Header *h, const void *ptr, U i) {
  if (storage(h) == TYPED || storage(h) == ROWS) {
    *tmp = unpack_field(h->desc, ptr, i);
    return tmp;
  }
  return (const Slot *)ptr + i;
}
static U report(Context *ctx, const Site *s, U code, const char *msg) {
  Trap t = {code, s->span, msg, strlen(msg), ctx->frame};
  return shiki_rt_trap(ctx, &t);
}
