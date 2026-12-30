#define SHIKI_NO_JOIN 1
#define SHIKI_NO_SPLIT 1
#define SHIKI_NO_REPLACE 1
#define SHIKI_NO_FFT 1
#define SHIKI_NO_PAR_CALLBACK 1
#define SHIKI_NO_CRC32 1
#define SHIKI_NO_AD_PRODUCT 1
#define SHIKI_NO_CSV_READER 1
#define SHIKI_NO_HEX 1
#define SHIKI_NO_VIEW 1
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#ifndef SHIKI_RT_H
#define SHIKI_RT_H
#include <stdint.h>
#include <stddef.h>
#define SHIKI_RT_ABI_VERSION 4u
#if defined(SHIKI_EXPECTED_ABI) && SHIKI_EXPECTED_ABI != SHIKI_RT_ABI_VERSION
#error "Shiki runtime ABI mismatch"
#endif
#define SHIKI_LAYOUT_SLOT_VERSION 4
#define SHIKI_LAYOUT_SLOTS 32
#define SHIKI_LAYOUT_STRIDE 48
#define SHIKI_LAYOUT_KIND 8
#define SHIKI_LAYOUT_BORROWED 12
#define SHIKI_LAYOUT_INNER 16
#define SHIKI_LAYOUT_OWNER 24
#define SHIKI_LAYOUT_PTR 32
#define SHIKI_LAYOUT_LEN 40
#define SHIKI_LAYOUT_H_SIZE 40
#define SHIKI_LAYOUT_H_TAG 8
#define SHIKI_LAYOUT_H_LEN 16
#define SHIKI_LAYOUT_H_DESC 24
#define SHIKI_LAYOUT_FIELDS 32
#define SHIKI_LAYOUT_LANE_WIDTH 40
#define SHIKI_LAYOUT_CAPACITY 64
#define SHIKI_LAYOUT_BUFFER_SIZE 96
#define SHIKI_LAYOUT_DESC_SIZE 24
#define SHIKI_LAYOUT_STORAGE 2
#define SHIKI_LAYOUT_DESC_REFS 3
#define SHIKI_LAYOUT_DESC_ARITY 4
#define SHIKI_LAYOUT_DESC_DEPTH 5
#define SHIKI_LAYOUT_DESC_ALIGN 6
#define SHIKI_LAYOUT_VIEW_SIZE 24
#define SHIKI_LAYOUT_DESC_KINDS 8
#define SHIKI_LAYOUT_TYPED 15
#define SHIKI_LAYOUT_ROWS 16
#define SHIKI_LAYOUT_FIXED_SIZE 64
#define SHIKI_LAYOUT_MAX_ROW 192
#define SHIKI_LAYOUT_TYPED_VALUE 2048
#define SHIKI_LAYOUT_STAGE_ROW 4096
#define SHIKI_LAYOUT_STATIC_DESC 8192
#define SHIKI_LAYOUT_DIRECT_ROW 16384
#define SHIKI_LAYOUT_CTX_SIZE 88
#define SHIKI_LAYOUT_DEPTH_OFFSET 0
#define SHIKI_LAYOUT_LIMIT_OFFSET 4
#define SHIKI_LAYOUT_FRAME_OFFSET 16
#define SHIKI_LAYOUT_CALLERS 80
#define SHIKI_SLOT_VERSION SHIKI_LAYOUT_SLOT_VERSION
#define DEPTH 10000
#define SHIKI_VALUE_DEPTH 100000
#define LIMIT 32
typedef uint32_t U;
typedef struct { U file, start, end; } Span;
typedef struct { U code; Span span; const char *message; size_t len; U frame; } Trap;
typedef struct {
    U depth, limit;
    const U *cancel;
    U frame;
    Trap trap;
    const void *callbacks;
    void *user;
    U *callers;
} Context;

typedef char check_span[sizeof(Span) == 12 ? 1 : -1];
typedef char check_trap[sizeof(Trap) == 40 && offsetof(Trap, message) == 16 &&
                        offsetof(Trap, frame) == 32 ? 1 : -1];
typedef char check_context[sizeof(Context) == SHIKI_LAYOUT_CTX_SIZE && offsetof(Context, cancel) == 8 &&
                           offsetof(Context, frame) == 16 && offsetof(Context, trap) == 24 &&
                           offsetof(Context, user) == 72 ? 1 : -1];
extern const U shiki_program_abi_version;
U shiki_rt_version(void);
U shiki_rt_check_abi(U expected);
#ifdef SHIKI_JIT
#define shiki_rt_trap shiki_jit_trap
#endif
U shiki_rt_trap(Context *, const Trap *);
#endif
#if defined(__GNUC__) && !defined(__clang__) && defined(NDEBUG)
#pragma GCC push_options
#pragma GCC optimize ("no-align-functions", "no-align-jumps", "no-align-loops", "no-align-labels")
#endif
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
  short_text, hash_tree, hash_node, TYPED, ROWS, STRINGS, OPTIONS, LIMBS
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
static Buffer *buffer(const Header *h) { return (Buffer *)(void *)h; }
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
  return kind == INTEGER ? int_lanes : kind == BOOLEAN ? bool_lanes : SLOT_STORAGE;
}
static size_t integer_width(U kind) {
  return kind == INTEGER ? sizeof(int64_t) : sizeof(uint8_t);
}
static void write_integer(Header *h, size_t i, int64_t word) {
  if (storage(h) == int_lanes) ((int64_t *)h->fields)[i] = word;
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
// ADR 0354 (#660). Scalar positions of immutable UTF-8 text.
//
// Every query below looks only at published bytes, which never change, so
// what it learns is cached in the allocation and stays true for all views:
//  - `ascii_prefix`: this many leading bytes are known to be ASCII. Inside
//    the prefix a scalar index is a byte offset.
//  - `pending`: a rank directory, built only when a view longer than
//    TEXT_BLOCK bytes leaves the ASCII prefix. The slot is otherwise unused
//    until the last release (see `drop_index`).
// Both only grow. Readers in several workers may extend them at once.
#ifndef SHIKI_TEXT_SCAN
#define SHIKI_TEXT_SCAN(bytes) ((void)0) // The C tests count scanned bytes.
#endif
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
#define text_load(p) \
  ((size_t)_InterlockedCompareExchange64((volatile __int64 *)(p), 0, 0))
#define text_store(p, v) \
  ((void)_InterlockedExchange64((volatile __int64 *)(p), (__int64)(v)))
#elif defined(SHIKI_PARALLEL)
#define text_load(p) __atomic_load_n(p, __ATOMIC_ACQUIRE)
#define text_store(p, v) __atomic_store_n(p, v, __ATOMIC_RELAXED)
#else
#define text_load(p) (*(p))
#define text_store(p, v) ((void)(*(p) = (v)))
#endif
// Raise a monotone counter. The release makes the marks below it visible.
static void text_raise(size_t *p, size_t value) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  size_t seen = text_load(p);
  while (seen < value) {
    size_t old = (size_t)_InterlockedCompareExchange64(
        (volatile __int64 *)p, (__int64)value, (__int64)seen);
    if (old == seen) return;
    seen = old;
  }
#elif defined(SHIKI_PARALLEL)
  size_t seen = __atomic_load_n(p, __ATOMIC_RELAXED);
  while (seen < value &&
         !__atomic_compare_exchange_n(p, &seen, value, 0, __ATOMIC_RELEASE, __ATOMIC_RELAXED)) {}
#else
  if (*p < value) *p = value;
#endif
}

#define TEXT_ONES UINT64_C(0x0101010101010101)
static uint64_t text_word(const unsigned char *p) {
  uint64_t w;
  memcpy(&w, p, sizeof w);
  return w;
}
// Continuation bytes are 10xxxxxx. The result is independent of endianness.
static size_t text_starts(uint64_t w) {
  uint64_t tail = (w >> 7) & ~(w >> 6) & TEXT_ONES;
  return 8 - (size_t)((tail * TEXT_ONES) >> 56);
}
static size_t scalars(const unsigned char *p, size_t len) {
  size_t n = 0, i = 0;
  SHIKI_TEXT_SCAN(len);
  for (; len - i >= 8; i += 8) n += text_starts(text_word(p + i));
  for (; i < len; ++i) n += (p[i] & 192) != 128;
  return n;
}
// The byte offset of scalar `index` in p[0..len), or `len` past the end.
static size_t scalar_at(const unsigned char *p, size_t len, size_t index) {
  size_t i = 0;
  while (len - i >= 8) {
    size_t n = text_starts(text_word(p + i));
    if (n > index) break;
    index -= n;
    i += 8;
  }
  for (; i < len; ++i)
    if ((p[i] & 192) != 128 && !index--) break;
  SHIKI_TEXT_SCAN(i);
  return i;
}

// Is the range [base, base + n) of a view of `len` bytes ASCII? Extends the
// shared prefix, so each byte is examined once however many views ask. A
// short view that starts beyond the prefix is left to a direct scan.
#define TEXT_BLOCK ((size_t)256)
static int text_ascii(Header *h, size_t base, size_t n, size_t len) {
  // Literal headers have a complete prefix, no writable cache.
  if (immortal(h)) return base + n <= buffer(h)->ascii_prefix;
  size_t prefix = text_load(&buffer(h)->ascii_prefix), end = base + n;
  if (end <= prefix) return 1;
  if (base > prefix && len <= TEXT_BLOCK) return 0;
  const unsigned char *p = (const unsigned char *)h->fields;
  size_t at = prefix;
  while (end - at >= 8 && !(text_word(p + at) & (TEXT_ONES << 7))) at += 8;
  while (at < end && p[at] < 128) ++at;
  SHIKI_TEXT_SCAN(at - prefix);
  if (at > prefix) text_raise(&buffer(h)->ascii_prefix, at);
  return at == end;
}

// marks[i] is the number of scalars that start before byte i * TEXT_BLOCK
// of the allocation, for i <= ready. One word per 256 bytes of capacity.
typedef struct {
  size_t ready;
  size_t marks[];
} TextIndex;
// Complete blocks up to byte `end`. Returns NULL when memory is short: the
// caller then scans, and no text operation gains a new failure.
static const size_t *text_index(Header *h, size_t end) {
  if (immortal(h)) {
    // literal_header emits complete marks after the 8-byte-aligned
    // NUL-terminated payload. Only long non-ASCII text reaches here.
    size_t padded = (buffer(h)->text_len + 8) & ~(size_t)7;
    // Earlier ABI v3 literals have capacity == text_len and no table.
    if (buffer(h)->capacity < padded + (buffer(h)->text_len / TEXT_BLOCK + 1) * sizeof(size_t)) return NULL;
    return (const size_t *)((const unsigned char *)(buffer(h) + 1) + padded);
  }
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  TextIndex *t = _InterlockedCompareExchangePointer((void *volatile *)&buffer(h)->index, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  TextIndex *t = (TextIndex *)__atomic_load_n(&buffer(h)->index, __ATOMIC_ACQUIRE);
#else
  TextIndex *t = (TextIndex *)buffer(h)->index;
#endif
  if (!t) {
    // The capacity is fixed while the allocation can be shared.
    t = malloc(sizeof *t + (buffer(h)->capacity / TEXT_BLOCK + 1) * sizeof(size_t));
    if (!t) return NULL;
    t->ready = t->marks[0] = 0;
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    TextIndex *seen = _InterlockedCompareExchangePointer((void *volatile *)&buffer(h)->index, t, NULL);
    if (seen) { free(t); t = seen; }
#elif defined(SHIKI_PARALLEL)
    Header *seen = NULL;
    if (!__atomic_compare_exchange_n(&buffer(h)->index, &seen, (Header *)t, 0,
                                     __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
      free(t);
      t = (TextIndex *)seen;
    }
#else
    buffer(h)->index = (Header *)t;
#endif
  }
  size_t i = text_load(&t->ready), last = end / TEXT_BLOCK;
  if (i < last) {
    // Concurrent builders store equal marks.
    const unsigned char *p = (const unsigned char *)h->fields;
    size_t n = text_load(&t->marks[i]);
    for (; i < last; ++i) {
      n += scalars(p + i * TEXT_BLOCK, TEXT_BLOCK);
      text_store(&t->marks[i + 1], n);
    }
    text_raise(&t->ready, last);
  }
  return t->marks;
}
static const unsigned char *text_bytes(const Header *h) {
  return immortal(h) ? (const unsigned char *)(buffer(h) + 1) : (const unsigned char *)h->fields;
}
static size_t text_mark(const Header *h, const size_t *marks, size_t i) {
  // Even a read via InterlockedCompareExchange64 requires writable memory.
  return immortal(h) ? marks[i] : text_load(&marks[i]);
}
static size_t text_rank(const Header *h, const size_t *marks, size_t at) {
  size_t block = at / TEXT_BLOCK;
  return text_mark(h, marks, block) +
         scalars(text_bytes(h) + block * TEXT_BLOCK, at % TEXT_BLOCK);
}
// The byte where scalar `rank` of the allocation starts, or `end`. The
// index covers `end`, and `rank` is at or after byte `base`.
static size_t text_select(const Header *h, const size_t *marks, size_t base, size_t end, size_t rank) {
  size_t lo = base / TEXT_BLOCK, hi = end / TEXT_BLOCK + 1;
  while (lo + 1 < hi) {
    size_t mid = lo + (hi - lo) / 2;
    if (text_mark(h, marks, mid) <= rank) lo = mid;
    else hi = mid;
  }
  size_t from = lo * TEXT_BLOCK, len = end - from;
  if (len > TEXT_BLOCK) len = TEXT_BLOCK;
  return from + scalar_at(text_bytes(h) + from, len, rank - text_mark(h, marks, lo));
}
static size_t text_base(Slot v) {
  return (size_t)((const unsigned char *)v.ptr - text_bytes(v.owner));
}

static size_t length(Slot v) {
  if (v.kind != TEXT) return v.u.len;
  size_t len = v.u.len;
  if (v.owner) {
    size_t base = text_base(v);
    if (text_ascii(v.owner, base, len, len)) return len;
    const size_t *t = len > TEXT_BLOCK ? text_index(v.owner, base + len) : NULL;
    if (t) return text_rank(v.owner, t, base + len) - text_rank(v.owner, t, base);
  }
  return scalars(v.ptr, len);
}
// The offset of element `i`, or the end for any larger index.
static size_t offset(Slot v, size_t i) {
  size_t len = v.u.len;
  if (v.kind != TEXT) return i;
  if (i >= len) return len; // A scalar takes at least one byte.
  if (v.owner) {
    size_t base = text_base(v);
    if (text_ascii(v.owner, base, i, len)) return i;
    const size_t *t = len > TEXT_BLOCK ? text_index(v.owner, base + len) : NULL;
    if (t) return text_select(v.owner, t, base, base + len, text_rank(v.owner, t, base) + i) - base;
  }
  return scalar_at(v.ptr, len, i);
}
// The byte offset of scalar `index`, the byte length for the scalar count,
// or -1. Only this form reports an index beyond the end.
static int64_t char_offset(Slot v, int64_t index) {
  if (index < 0 || (uint64_t)index > v.u.len) return -1;
  size_t at = offset(v, (size_t)index);
  return at == v.u.len && length(v) != (size_t)index ? -1 : (int64_t)at;
}
// Scalars start..<end of a text as a byte range. False when out of bounds,
// after setting `count` to the length for the diagnostic.
static int text_range(Slot v, int64_t start, int64_t end, size_t *from, size_t *to, size_t *count) {
  if (start >= 0 && end >= start && (uint64_t)end <= v.u.len && v.owner &&
      text_ascii(v.owner, text_base(v), (size_t)end, v.u.len)) {
    *from = (size_t)start;
    *to = (size_t)end;
    return 1;
  }
  *count = length(v);
  if (start < 0 || end < start || (uint64_t)end > *count) return 0;
  *from = offset(v, (size_t)start);
  size_t rest = v.u.len - *from, n = (size_t)(end - start);
  // A short range ends close to its start.
  *to = n <= TEXT_BLOCK / 4
            ? *from + scalar_at((const unsigned char *)v.ptr + *from, rest, n)
            : offset(v, (size_t)end);
  return 1;
}

// An owned String result. A small part must not keep a large allocation
// alive, so it gets its own bytes. Parts of at least 1/64 of the allocation
// still share it, as do all parts of an allocation up to 4 KiB. A part
// therefore retains at most 4 KiB or 64 times its own length.
static int text_detached(Slot v) {
  return v.owner && !immortal(v.owner) && buffer(v.owner)->capacity > 4096 && v.u.len < buffer(v.owner)->capacity / 64;
}
static int copy_text_part(Frame *f, Slot v, Slot *out) {
  Header *h = allocate_text(f, v.u.len);
  if (!h) return 0;
  if (v.u.len) rt_copy(f->counts, h->fields, v.ptr, v.u.len);
  *out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = v.u.len};
  return 1;
}
static int text_part(Frame *f, Slot a, size_t from, size_t to, Slot *out) {
  Slot v = a;
  v.ptr = (const char *)a.ptr + from;
  v.u.len = to - from;
  if (!text_detached(v)) {
    *out = retain(f, v);
    return 1;
  }
  return copy_text_part(f, v, out);
}

// Strict RFC 3629 UTF-8 validation with an 8-byte ASCII fast path (#780).
static int valid_utf8(const unsigned char *p, size_t n) {
  size_t i = 0;
  while (i < n) {
    while (n - i >= 8 && !(text_word(p + i) & (TEXT_ONES << 7))) i += 8;
    if (i >= n) break;
    unsigned c = p[i];
    if (c < 128) {
      ++i;
    } else if (c >= 194 && c <= 223) {
      if (n - i < 2 || (p[i + 1] & 192) != 128) return 0;
      i += 2;
    } else if (c >= 224 && c <= 239) {
      if (n - i < 3) return 0;
      unsigned b1 = p[i + 1], b2 = p[i + 2];
      if ((b1 & 192) != 128 || (b2 & 192) != 128) return 0;
      if ((c == 224 && b1 < 160) || (c == 237 && b1 >= 160)) return 0;
      i += 3;
    } else if (c >= 240 && c <= 244) {
      if (n - i < 4) return 0;
      unsigned b1 = p[i + 1], b2 = p[i + 2], b3 = p[i + 3];
      if ((b1 & 192) != 128 || (b2 & 192) != 128 || (b3 & 192) != 128) return 0;
      if ((c == 240 && b1 < 144) || (c == 244 && b1 >= 144)) return 0;
      i += 4;
    } else {
      return 0;
    }
  }
  return 1;
}

// A temporary Option[String] for a map key. Use the same scalar boundaries
// as string_substring, including end == length and an empty suffix. Only
// the probe may keep a short view of a large buffer; upsert_view applies
// text_part before publishing a new key.
static RT_INLINE Slot substring_key(Frame *f, Slot text, int64_t start, int64_t end) {
  size_t lo, hi, count;
  if (!text_range(text, start, end, &lo, &hi, &count)) return (Slot){.kind = NICHE_OPT};
  Slot v = f ? retain(f, text) : borrow_slot(text);
  v.kind = NICHE_OPT;
  v.inner = TEXT;
  v.ptr = (const char *)text.ptr + lo;
  v.u.len = hi - lo;
  return v;
}
static U scalar(Context *ctx, const Site *s, Slot *out, U op, int64_t x, int64_t y) {
  int64_t z;
  switch (op) {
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
    out->kind = BOOLEAN;
    out->word = !x;
    return 0;
  case 29:
    out->kind = BOOLEAN;
    out->word = s->imm == 0   ? x == y
                : s->imm == 1 ? x != y
                : s->imm == 2 ? x < y
                : s->imm == 3 ? x <= y
                : s->imm == 4 ? x > y
                              : x >= y;
    return 0;
  default:
    return report(ctx, s, 9, "invalid scalar operation");
  }
  out->kind = INTEGER;
  out->word = z;
  return 0;
overflow:
  return report(ctx, s, 1, "integer overflow");
}
#include <math.h>
#ifdef SHIKI_BOOTSTRAP_NUMBERS
#define SHIKI_COMPILER_NUMBERS
#define rt_number(counts, ...) SHIKI_BOOTSTRAP_NUMBERS(__VA_ARGS__)
#else
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// C99 port of backend/javascript/fmath.mjs and fmath.rs (ADR 0135).
// Keep their evaluation order even on machines with fused multiply-add.
// Copyright (C) 1993, 2004 by Sun Microsystems, Inc. All rights reserved.
// Developed at SunPro, a Sun Microsystems, Inc. business. Permission to use,
// copy, modify, and distribute this software is freely granted, provided
// that this notice is preserved.
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#elif defined(_MSC_VER)
#pragma float_control(precise, on)
#endif
static uint64_t fmBits(double x) {
  uint64_t b;
  memcpy(&b, &x, 8);
  return b;
}
static uint32_t fmHi(double x) { return fmBits(x) >> 32; }
static uint32_t fmLo(double x) { return (uint32_t)fmBits(x); }
static double fmWords(uint32_t hi, uint32_t lo) {
  uint64_t b = ((uint64_t)hi << 32) | lo;
  double x;
  memcpy(&x, &b, 8);
  return x;
}
static double fmWithHi(double x, uint32_t h) { return fmWords(h, fmLo(x)); }
static double fmWithLo(double x, uint32_t l) { return fmWords(fmHi(x), l); }
typedef struct {
  int n;
  double hi, lo;
} FmAngle;
typedef struct {
  double hi, lo;
} FmSquare;
typedef struct {
  double k, f, hfsq, s, r;
  int special;
} FmLog;
static double fmScalbn(double x, int n) {
  const double x1p1023 = fmWords(0x7fe00000, 0), x1p53 = fmWords(0x43400000, 0),
               x1p_1022 = fmWords(0x00100000, 0);
  double y = x;
  if (n > 1023) {
    y *= x1p1023;
    n -= 1023;
    if (n > 1023) {
      y *= x1p1023;
      n -= 1023;
      if (n > 1023)
        n = 1023;
    }
  } else if (n < -1022) {
    y *= x1p_1022 * x1p53;
    n += 1022 - 53;
    if (n < -1022) {
      y *= x1p_1022 * x1p53;
      n += 1022 - 53;
      if (n < -1022)
        n = -1022;
    }
  }
  return y * fmWords((0x3ff + n) << 20, 0);
}

static double fmCbrt(double x) {
  const uint32_t B1 = 715094163, B2 = 696219795;
  const double P0 = 1.87595182427177009643, P1 = -1.88497979543377169875,
               P2 = 1.621429720105354466140, P3 = -0.758397934778766047437,
               P4 = 0.145996192886612446982;
  uint32_t h = fmHi(x);
  uint32_t hx = h & 0x7fffffff;
  if (hx >= 0x7ff00000)
    return x + x;
  if (hx < 0x00100000) {
    const double t = x * fmWords(0x43500000, 0);
    h = fmHi(t);
    hx = h & 0x7fffffff;
    if (hx == 0)
      return x;
    hx = hx / 3 + B2;
  } else {
    hx = hx / 3 + B1;
  }
  double t = fmWords((h & 0x80000000) | hx, 0);
  double r = (t * t) * (t / x);
  t = t * ((P0 + r * (P1 + r * P2)) + ((r * r) * r) * (P3 + r * P4));
  // Round t to 34 significant bits: add 2^31 to the 64-bit pattern, then
  // clear the low 30 bits.
  uint32_t th = fmHi(t);
  uint64_t tl = (uint64_t)fmLo(t) + 0x80000000;
  if (tl > 0xffffffff) {
    tl -= 0x100000000;
    th = (th + 1);
  }
  t = fmWords(th, tl & 0xc0000000);
  const double s = t * t;
  r = x / s;
  const double w = t + t;
  r = (r - t) / (w + r);
  return t + t * r;
}

static double fmKSin(double x, double y, int iy) {
  const double S1 = -1.66666666666666324348e-01,
               S2 = 8.33333333332248946124e-03,
               S3 = -1.98412698298579493134e-04,
               S4 = 2.75573137070700676789e-06,
               S5 = -2.50507602534068634195e-08,
               S6 = 1.58969099521155010221e-10;
  const double z = x * x, w = z * z;
  const double r = S2 + z * (S3 + z * S4) + z * w * (S5 + z * S6);
  const double v = z * x;
  return iy == 0 ? x + v * (S1 + z * r)
                 : x - ((z * (0.5 * y - v * r) - y) - v * S1);
}

static double fmKCos(double x, double y) {
  const double C1 = 4.16666666666666019037e-02,
               C2 = -1.38888888888741095749e-03,
               C3 = 2.48015872894767294178e-05,
               C4 = -2.75573143513906633035e-07,
               C5 = 2.08757232129817482790e-09,
               C6 = -1.13596475577881948265e-11;
  const double z = x * x, w = z * z;
  const double r =
      z * (C1 + z * (C2 + z * C3)) + w * w * (C4 + z * (C5 + z * C6));
  const double hz = 0.5 * z;
  const double w2 = 1.0 - hz;
  return w2 + (((1.0 - w2) - hz) + (z * r - x * y));
}

static const double FM_T[] = {
    3.33333333333334091986e-01, 1.33333333333201242699e-01,
    5.39682539762260521377e-02, 2.18694882948595424599e-02,
    8.86323982359930005737e-03, 3.59207910759131235356e-03,
    1.45620945432529025516e-03, 5.88041240820264096874e-04,
    2.46463134818469906812e-04, 7.81794442939557092300e-05,
    7.14072491382608190305e-05, -1.85586374855275456654e-05,
    2.59073051863633712884e-05};
static double fmKTan(double x, double y, int odd) {
  const double *T = FM_T;
  const double PIO4 = 7.85398163397448278999e-01,
               PIO4_LO = 3.06161699786838301793e-17;
  const uint32_t hx = fmHi(x);
  const int big = (hx & 0x7fffffff) >= 0x3FE59428;
  if (big) {
    if (hx >> 31) {
      x = -x;
      y = -y;
    }
    x = (PIO4 - x) + (PIO4_LO - y);
    y = 0.0;
  }
  const double z = x * x, w = z * z;
  double r =
      T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
  double v =
      z *
      (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
  double s = z * x;
  r = y + z * (s * (r + v) + y) + s * T[0];
  const double w2 = x + r;
  if (big) {
    s = 1 - 2 * odd;
    v = s - 2.0 * (x + (r - w2 * w2 / (w2 + s)));
    return (hx >> 31) ? -v : v;
  }
  if (odd == 0)
    return w2;
  const double w0 = fmWithLo(w2, 0);
  v = r - (w0 - x);
  const double a = -1.0 / w2;
  const double a0 = fmWithLo(a, 0);
  return a0 + a * (1.0 + a0 * w0 + a0 * v);
}

static const double FM_IPIO2[] = {
    0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C,
    0x439041, 0xFE5163, 0xABDEBB, 0xC561B7, 0x246E3A, 0x424DD2, 0xE00649,
    0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129, 0xA73EE8, 0x8235F5, 0x2EBB44,
    0x84E99C, 0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C, 0x845F8B,
    0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11, 0x8B5A0A, 0x6D1F6D,
    0x367ECF, 0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5,
    0xF17B3D, 0x0739F7, 0x8A5292, 0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330,
    0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3, 0x91615E, 0xE61B08,
    0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA,
    0x73A8C9, 0x60E27B, 0xC08C6B};
static const double FM_PIO2[] = {
    1.57079625129699707031e+00, 7.54978941586159635335e-08,
    5.39030252995776476554e-15, 3.28200341580791294123e-22,
    1.27065575308067607349e-29, 1.22933308981111328932e-36,
    2.73370053816464559624e-44, 2.16741683877804819444e-51};

// k_rem_pio2 with prec = 1 (two output words), the only precision used.
static int fmRemPio2Large(const double *x, int nx, double *y, int e0) {
  const double x1p24 = fmWords(0x41700000, 0), x1p_24 = fmWords(0x3e700000, 0);
  int jk = 4, jp = jk;
  double f[20] = {0}, fq[20] = {0}, q[20] = {0};
  int iq[20] = {0};
  double fw, z;
  int n, ih;
  const int jx = nx - 1;
  int jv = (e0 - 3) / 24;
  if (jv < 0)
    jv = 0;
  int q0 = e0 - 24 * (jv + 1);
  int j = jv - jx;
  const int m = jx + jk;
  for (int i = 0; i <= m; i++, j++)
    f[i] = j < 0 ? 0 : FM_IPIO2[j];
  for (int i = 0; i <= jk; i++) {
    fw = 0;
    for (int k = 0; k <= jx; k++)
      fw += x[k] * f[jx + i - k];
    q[i] = fw;
  }
  int jz = jk;
  for (;;) {
    int i = 0;
    z = q[jz];
    for (int k = jz; k >= 1; k--) {
      fw = trunc(x1p_24 * z);
      iq[i] = trunc(z - x1p24 * fw);
      z = q[k - 1] + fw;
      i++;
    }
    z = fmScalbn(z, q0);
    z -= 8.0 * floor(z * 0.125);
    n = trunc(z);
    z -= n;
    ih = 0;
    if (q0 > 0) {
      i = iq[jz - 1] >> (24 - q0);
      n += i;
      iq[jz - 1] -= i << (24 - q0);
      ih = iq[jz - 1] >> (23 - q0);
    } else if (q0 == 0) {
      ih = iq[jz - 1] >> 23;
    } else if (z >= 0.5) {
      ih = 2;
    }
    if (ih > 0) {
      n += 1;
      int carry = 0;
      for (int k = 0; k < jz; k++) {
        int v = iq[k];
        if (carry == 0) {
          if (v != 0) {
            carry = 1;
            iq[k] = 0x1000000 - v;
          }
        } else {
          iq[k] = 0xffffff - v;
        }
      }
      if (q0 == 1)
        iq[jz - 1] &= 0x7fffff;
      else if (q0 == 2)
        iq[jz - 1] &= 0x3fffff;
      if (ih == 2) {
        z = 1 - z;
        if (carry != 0)
          z -= fmScalbn(1, q0);
      }
    }
    if (z == 0) {
      int acc = 0;
      for (int k = jz - 1; k >= jk; k--)
        acc |= iq[k];
      if (acc == 0) {
        int k = 1;
        while (iq[jk - k] == 0)
          k++;
        for (int t = jz + 1; t <= jz + k; t++) {
          f[jx + t] = FM_IPIO2[jv + t];
          fw = 0;
          for (int s = 0; s <= jx; s++)
            fw += x[s] * f[jx + t - s];
          q[t] = fw;
        }
        jz += k;
        continue;
      }
    }
    break;
  }
  if (z == 0) {
    jz -= 1;
    q0 -= 24;
    while (iq[jz] == 0) {
      jz -= 1;
      q0 -= 24;
    }
  } else {
    z = fmScalbn(z, -q0);
    if (z >= x1p24) {
      fw = trunc(x1p_24 * z);
      iq[jz] = trunc(z - x1p24 * fw);
      jz += 1;
      q0 += 24;
      iq[jz] = fw;
    } else {
      iq[jz] = trunc(z);
    }
  }
  fw = fmScalbn(1, q0);
  for (int i = jz; i >= 0; i--) {
    q[i] = fw * iq[i];
    fw *= x1p_24;
  }
  for (int i = jz; i >= 0; i--) {
    fw = 0;
    for (int k = 0; k <= jp && k <= jz - i; k++)
      fw += FM_PIO2[k] * q[i + k];
    fq[jz - i] = fw;
  }
  fw = 0;
  for (int i = jz; i >= 0; i--)
    fw += fq[i];
  y[0] = ih == 0 ? fw : -fw;
  fw = fq[0] - fw;
  for (int i = 1; i <= jz; i++)
    fw += fq[i];
  y[1] = ih == 0 ? fw : -fw;
  return n & 7;
}

static const double FM_INV_PIO2 = 6.36619772367581382433e-01,
                    FM_PIO2_1 = 1.57079632673412561417e+00,
                    FM_PIO2_1T = 6.07710050650619224932e-11,
                    FM_PIO2_2 = 6.07710050630396597660e-11,
                    FM_PIO2_2T = 2.02226624879595063154e-21,
                    FM_PIO2_3 = 2.02226624871116645580e-21,
                    FM_PIO2_3T = 8.47842766036889956997e-32,
                    FM_TO_INT = 1.5 / 2.2204460492503131e-16;
static FmAngle fmRemPio2Medium(double x, int ix) {
  const double fn = (x * FM_INV_PIO2 + FM_TO_INT) - FM_TO_INT;
  int n = (int)fn;
  double r = x - fn * FM_PIO2_1;
  double w = fn * FM_PIO2_1T;
  double y0 = r - w;
  const int ex = ix >> 20;
  int ey = (fmHi(y0) >> 20) & 0x7ff;
  if (ex - ey > 16) {
    double t = r;
    w = fn * FM_PIO2_2;
    r = t - w;
    w = fn * FM_PIO2_2T - ((t - r) - w);
    y0 = r - w;
    ey = (fmHi(y0) >> 20) & 0x7ff;
    if (ex - ey > 49) {
      t = r;
      w = fn * FM_PIO2_3;
      r = t - w;
      w = fn * FM_PIO2_3T - ((t - r) - w);
      y0 = r - w;
    }
  }
  return (FmAngle){n, y0, (r - y0) - w};
}

static FmAngle fmNear(double x, int sign, int k) {
  if (sign == 0) {
    const double z = x - k * FM_PIO2_1, y0 = z - k * FM_PIO2_1T;
    return (FmAngle){k, y0, (z - y0) - k * FM_PIO2_1T};
  }
  const double z = x + k * FM_PIO2_1, y0 = z + k * FM_PIO2_1T;
  return (FmAngle){-k, y0, (z - y0) + k * FM_PIO2_1T};
}
static FmAngle fmRemPio2(double x) {
  const uint32_t hx = fmHi(x);
  const int sign = hx >> 31;
  const uint32_t ix = hx & 0x7fffffff;

  if (ix <= 0x400f6a7a) {
    if ((ix & 0xfffff) == 0x921fb)
      return fmRemPio2Medium(x, ix);
    return fmNear(x, sign, ix <= 0x4002d97c ? 1 : 2);
  }
  if (ix <= 0x401c463b) {
    if (ix <= 0x4015fdbc) {
      if (ix == 0x4012d97c)
        return fmRemPio2Medium(x, ix);
      return fmNear(x, sign, 3);
    }
    if (ix == 0x401921fb)
      return fmRemPio2Medium(x, ix);
    return fmNear(x, sign, 4);
  }
  if (ix < 0x413921fb)
    return fmRemPio2Medium(x, ix);
  if (ix >= 0x7ff00000) {
    const double y0 = x - x;
    return (FmAngle){0, y0, y0};
  }
  double z = fmWords((hx & 0x000fffff) | ((0x3ff + 23) << 20), fmLo(x));
  const double x1p24 = fmWords(0x41700000, 0);
  double tx[] = {0, 0, 0};
  for (int i = 0; i < 2; i++) {
    tx[i] = trunc(z);
    z = (z - tx[i]) * x1p24;
  }
  tx[2] = z;
  int i = 2;
  while (i != 0 && tx[i] == 0)
    i--;
  double ty[] = {0, 0};
  const int n = fmRemPio2Large(tx, i + 1, ty, (ix >> 20) - (0x3ff + 23));
  return sign ? (FmAngle){-n, -ty[0], -ty[1]} : (FmAngle){n, ty[0], ty[1]};
}

static double fmSin(double x) {
  const uint32_t ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb)
    return ix < 0x3e500000 ? x : fmKSin(x, 0, 0);
  if (ix >= 0x7ff00000)
    return x - x;
  FmAngle angle = fmRemPio2(x);
  int n = angle.n;
  double y0 = angle.hi, y1 = angle.lo;
  switch (n & 3) {
  case 0:
    return fmKSin(y0, y1, 1);
  case 1:
    return fmKCos(y0, y1);
  case 2:
    return -fmKSin(y0, y1, 1);
  default:
    return -fmKCos(y0, y1);
  }
}

static double fmCos(double x) {
  const uint32_t ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb) {
    if (ix < 0x3e46a09e && trunc(x) == 0)
      return 1.0;
    return fmKCos(x, 0);
  }
  if (ix >= 0x7ff00000)
    return x - x;
  FmAngle angle = fmRemPio2(x);
  int n = angle.n;
  double y0 = angle.hi, y1 = angle.lo;
  switch (n & 3) {
  case 0:
    return fmKCos(y0, y1);
  case 1:
    return -fmKSin(y0, y1, 1);
  case 2:
    return -fmKCos(y0, y1);
  default:
    return fmKSin(y0, y1, 1);
  }
}

// Invalid arithmetic generates opposite NaN signs on x86 and AArch64.
// Preserve propagated NaNs, but fix the bits of a new domain error (ADR 0135).
static double fmDomainNan(double x) {
  return isnan(x) ? x + x : fmWords(0x7ff80000, 0);
}

static double fmTan(double x) {
  const uint32_t ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb)
    return ix < 0x3e400000 ? x : fmKTan(x, 0, 0);
  if (ix >= 0x7ff00000)
    return fmDomainNan(x);
  FmAngle angle = fmRemPio2(x);
  int n = angle.n;
  double y0 = angle.hi, y1 = angle.lo;
  return fmKTan(y0, y1, n & 1);
}

static const double FM_PIO2_HI = 1.57079632679489655800e+00,
                    FM_PIO2_LO = 6.12323399573676603587e-17;
static double fmAsinR(double z) {
  const double p = z * (1.66666666666666657415e-01 +
                        z * (-3.25565818622400915405e-01 +
                             z * (2.01212532134862925881e-01 +
                                  z * (-4.00555345006794114027e-02 +
                                       z * (7.91534994289814532176e-04 +
                                            z * 3.47933107596021167570e-05)))));
  const double q = 1.0 + z * (-2.40339491173441421878e+00 +
                              z * (2.02094576023350569471e+00 +
                                   z * (-6.88283971605453293030e-01 +
                                        z * 7.70381505559019352791e-02)));
  return p / q;
}

static double fmAsin(double x) {
  const uint32_t hx = fmHi(x), ix = hx & 0x7fffffff;
  if (ix >= 0x3ff00000) {
    if (((ix - 0x3ff00000) | fmLo(x)) == 0)
      return x * FM_PIO2_HI + fmWords(0x38700000, 0);
    return fmDomainNan(x);
  }
  if (ix < 0x3fe00000) {
    if (ix >= 0x00100000 && ix < 0x3e500000)
      return x;
    return x + x * fmAsinR(x * x);
  }
  const double z = (1.0 - fabs(x)) * 0.5;
  const double s = sqrt(z);
  const double r = fmAsinR(z);
  if (ix >= 0x3fef3333) {
    x = FM_PIO2_HI - (2 * (s + s * r) - FM_PIO2_LO);
  } else {
    const double f = fmWithLo(s, 0);
    const double c = (z - f * f) / (s + f);
    x = 0.5 * FM_PIO2_HI -
        (2.0 * s * r - (FM_PIO2_LO - 2.0 * c) - (0.5 * FM_PIO2_HI - 2.0 * f));
  }
  return (hx >> 31) ? -x : x;
}

static double fmAcos(double x) {
  const double tiny = fmWords(0x38700000, 0);
  const uint32_t hx = fmHi(x), ix = hx & 0x7fffffff;
  if (ix >= 0x3ff00000) {
    if (((ix - 0x3ff00000) | fmLo(x)) == 0)
      return (hx >> 31) ? 2 * FM_PIO2_HI + tiny : 0;
    return fmDomainNan(x);
  }
  if (ix < 0x3fe00000) {
    if (ix <= 0x3c600000)
      return FM_PIO2_HI + tiny;
    return FM_PIO2_HI - (x - (FM_PIO2_LO - x * fmAsinR(x * x)));
  }
  if (hx >> 31) {
    const double z = (1.0 + x) * 0.5, s = sqrt(z);
    const double w = fmAsinR(z) * s - FM_PIO2_LO;
    return 2 * (FM_PIO2_HI - (s + w));
  }
  const double z = (1.0 - x) * 0.5, s = sqrt(z);
  const double df = fmWithLo(s, 0);
  const double c = (z - df * df) / (s + df);
  const double w = fmAsinR(z) * s + c;
  return 2 * (df + w);
}

static const double FM_ATANHI[] = {
    4.63647609000806093515e-01, 7.85398163397448278999e-01,
    9.82793723247329054082e-01, 1.57079632679489655800e+00};
static const double FM_ATANLO[] = {
    2.26987774529616870924e-17, 3.06161699786838301793e-17,
    1.39033110312309984516e-17, 6.12323399573676603587e-17};
static const double FM_AT[] = {
    3.33333333333329318027e-01, -1.99999999998764832476e-01,
    1.42857142725034663711e-01, -1.11111104054623557880e-01,
    9.09088713343650656196e-02, -7.69187620504482999495e-02,
    6.66107313738753120669e-02, -5.83357013379057348645e-02,
    4.97687799461593236017e-02, -3.65315727442169155270e-02,
    1.62858201153657823623e-02};
static double fmAtan(double x) {
  const double *AT = FM_AT;
  const uint32_t hx = fmHi(x), sign = hx >> 31, ix = hx & 0x7fffffff;
  if (ix >= 0x44100000) {
    if (isnan(x))
      return x;
    const double z = FM_ATANHI[3] + fmWords(0, 0x03800000);
    return sign ? -z : z;
  }
  int id;
  if (ix < 0x3fdc0000) {
    if (ix < 0x3e400000)
      return x;
    id = -1;
  } else {
    x = fabs(x);
    if (ix < 0x3ff30000) {
      if (ix < 0x3fe60000) {
        x = (2 * x - 1) / (2 + x);
        id = 0;
      } else {
        x = (x - 1) / (x + 1);
        id = 1;
      }
    } else if (ix < 0x40038000) {
      x = (x - 1.5) / (1 + 1.5 * x);
      id = 2;
    } else {
      x = -1 / x;
      id = 3;
    }
  }
  const double z = x * x, w = z * z;
  const double s1 =
      z * (AT[0] +
           w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
  const double s2 =
      w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
  if (id < 0)
    return x - x * (s1 + s2);
  const double r = FM_ATANHI[id] - (x * (s1 + s2) - FM_ATANLO[id] - x);
  return sign ? -r : r;
}

static double fmAtan2(double y, double x) {
  const double PI = 3.1415926535897931160E+00,
               PI_LO = 1.2246467991473531772E-16;
  if (isnan(x) || isnan(y))
    return x + y;
  uint32_t ix = fmHi(x), iy = fmHi(y);
  const uint32_t lx = fmLo(x), ly = fmLo(y);
  if ((((ix - 0x3ff00000)) | lx) == 0)
    return fmAtan(y);
  const int m = ((iy >> 31) & 1) | ((ix >> 30) & 2);
  ix &= 0x7fffffff;
  iy &= 0x7fffffff;
  if ((iy | ly) == 0)
    return m == 0 || m == 1 ? y : m == 2 ? PI : -PI;
  if ((ix | lx) == 0)
    return m & 1 ? -PI / 2 : PI / 2;
  if (ix == 0x7ff00000) {
    if (iy == 0x7ff00000)
      return (double[]){PI / 4, -PI / 4, 3 * PI / 4, -3 * PI / 4}[m];
    return (double[]){0, -0.0, PI, -PI}[m];
  }
  if (ix + (64 << 20) < iy || iy == 0x7ff00000)
    return m & 1 ? -PI / 2 : PI / 2;
  const double z = (m & 2) && iy + (64 << 20) < ix ? 0 : fmAtan(fabs(y / x));
  switch (m) {
  case 0:
    return z;
  case 1:
    return -z;
  case 2:
    return PI - (z - PI_LO);
  default:
    return (z - PI_LO) - PI;
  }
}

static const double FM_LN2_HI = 6.93147180369123816490e-01,
                    FM_LN2_LO = 1.90821492927058770002e-10,
                    FM_INVLN2 = 1.44269504088896338700e+00;
static double fmExp(double x) {
  const double P1 = 1.66666666666666019037e-01,
               P2 = -2.77777777770155933842e-03,
               P3 = 6.61375632143793436117e-05,
               P4 = -1.65339022054652515390e-06,
               P5 = 4.13813679705723846039e-08;
  uint32_t hx = fmHi(x);
  const int sign = hx >> 31;
  hx &= 0x7fffffff;
  if (hx >= 0x4086232b) {
    if (isnan(x))
      return x;
    if (x > 709.782712893383973096)
      return x * fmWords(0x7fe00000, 0);
    if (x < -708.39641853226410622 && x < -745.13321910194110842)
      return 0;
  }
  double hi, lo;
  int k;
  if (hx > 0x3fd62e42) {
    k = hx >= 0x3ff0a2b2 ? trunc(FM_INVLN2 * x + (sign ? -0.5 : 0.5))
                         : 1 - sign - sign;
    hi = x - k * FM_LN2_HI;
    lo = k * FM_LN2_LO;
    x = hi - lo;
  } else if (hx > 0x3e300000) {
    k = 0;
    hi = x;
    lo = 0;
  } else {
    return 1 + x;
  }
  const double xx = x * x;
  const double c = x - xx * (P1 + xx * (P2 + xx * (P3 + xx * (P4 + xx * P5))));
  const double y = 1 + (x * c / (2 - c) - lo + hi);
  return k == 0 ? y : fmScalbn(y, k);
}

static double fmExpm1(double x) {
  const double Q1 = -3.33333333333331316428e-02,
               Q2 = 1.58730158725481460165e-03,
               Q3 = -7.93650757867487942473e-05,
               Q4 = 4.00821782732936239552e-06,
               Q5 = -2.01099218183624371326e-07;
  const uint32_t h = fmHi(x), hx = h & 0x7fffffff, sign = h >> 31;
  if (hx >= 0x4043687A) {
    if (isnan(x))
      return x;
    if (sign)
      return -1;
    if (x > 7.09782712893383973096e+02)
      return x * fmWords(0x7fe00000, 0);
  }
  double hi, lo, c;
  int k;
  if (hx > 0x3fd62e42) {
    if (hx < 0x3FF0A2B2) {
      if (sign == 0) {
        hi = x - FM_LN2_HI;
        lo = FM_LN2_LO;
        k = 1;
      } else {
        hi = x + FM_LN2_HI;
        lo = -FM_LN2_LO;
        k = -1;
      }
    } else {
      k = trunc(FM_INVLN2 * x + (sign ? -0.5 : 0.5));
      hi = x - k * FM_LN2_HI;
      lo = k * FM_LN2_LO;
    }
    x = hi - lo;
    c = (hi - x) - lo;
  } else if (hx < 0x3c900000) {
    return x;
  } else {
    c = 0;
    k = 0;
  }
  const double hfx = 0.5 * x, hxs = x * hfx;
  const double r1 =
      1.0 + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
  const double t = 3.0 - r1 * hfx;
  double e = hxs * ((r1 - t) / (6.0 - x * t));
  if (k == 0)
    return x - (x * e - hxs);
  e = x * (e - c) - c;
  e -= hxs;
  if (k == -1)
    return 0.5 * (x - e) - 0.5;
  if (k == 1)
    return x < -0.25 ? -2.0 * (e - (x + 0.5)) : 1.0 + 2.0 * (x - e);
  const double twopk = fmWords((0x3ffu + k) << 20, 0);
  double y;
  if (k < 0 || k > 56) {
    y = x - e + 1.0;
    y = k == 1024 ? y * 2.0 * fmWords(0x7fe00000, 0) : y * twopk;
    return y - 1.0;
  }
  const double uf = fmWords((0x3ff - k) << 20, 0);
  return k < 20 ? (x - e + (1.0 - uf)) * twopk : (x - (e + uf) + 1.0) * twopk;
}

// The argument reduction shared by log, log2 and log10: either a special
// result or [k, f, hfsq, s, r] with x = 2^k * (1 + f).
static FmLog fmLogReduce(double x) {
  const double LG1 = 6.666666666666735130e-01, LG2 = 3.999999999940941908e-01,
               LG3 = 2.857142874366239149e-01, LG4 = 2.222219843214978396e-01,
               LG5 = 1.818357216161805012e-01, LG6 = 1.531383769920937332e-01,
               LG7 = 1.479819860511658591e-01;
  uint32_t hx = fmHi(x), lx = fmLo(x);
  int k = 0;
  if (hx < 0x00100000 || (hx >> 31) != 0) {
    if (((hx & 0x7fffffff) | lx) == 0)
      return (FmLog){.k = -1 / (x * x), .special = 1};
    if (hx >> 31)
      return (FmLog){.k = (x - x) / 0.0, .special = 1};
    k -= 54;
    x *= fmWords(0x43500000, 0);
    hx = fmHi(x);
    lx = fmLo(x);
  } else if (hx >= 0x7ff00000) {
    return (FmLog){.k = x, .special = 1};
  } else if (hx == 0x3ff00000 && lx == 0) {
    return (FmLog){.k = 0, .special = 1};
  }
  hx += 0x3ff00000 - 0x3fe6a09e;
  k += (hx >> 20) - 0x3ff;
  hx = (hx & 0x000fffff) + 0x3fe6a09e;
  x = fmWords(hx, lx);
  const double f = x - 1.0;
  const double hfsq = 0.5 * f * f;
  const double s = f / (2.0 + f);
  const double z = s * s, w = z * z;
  const double t1 = w * (LG2 + w * (LG4 + w * LG6));
  const double t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
  return (FmLog){k, f, hfsq, s, t2 + t1, 0};
}

static double fmLog(double x) {
  FmLog l = fmLogReduce(x);
  if (l.special)
    return l.k;
  double k = l.k, f = l.f, hfsq = l.hfsq, s = l.s, r = l.r;
  return s * (hfsq + r) + k * FM_LN2_LO - hfsq + f + k * FM_LN2_HI;
}

static double fmLog2(double x) {
  const double IVLN2HI = 1.44269504072144627571e+00,
               IVLN2LO = 1.67517131648865118353e-10;
  FmLog l = fmLogReduce(x);
  if (l.special)
    return l.k;
  double k = l.k, f = l.f, hfsq = l.hfsq, s = l.s, r = l.r;
  const double hi = fmWithLo(f - hfsq, 0);
  const double lo = f - hi - hfsq + s * (hfsq + r);
  double valHi = hi * IVLN2HI;
  double valLo = (lo + hi) * IVLN2LO + lo * IVLN2HI;
  const double w = k + valHi;
  valLo += (k - w) + valHi;
  valHi = w;
  return valLo + valHi;
}

static double fmLog10(double x) {
  const double IVLN10HI = 4.34294481878168880939e-01,
               IVLN10LO = 2.50829467116452752298e-11,
               LOG10_2HI = 3.01029995663611771306e-01,
               LOG10_2LO = 3.69423907715893078616e-13;
  FmLog l = fmLogReduce(x);
  if (l.special)
    return l.k;
  double k = l.k, f = l.f, hfsq = l.hfsq, s = l.s, r = l.r;
  const double hi = fmWithLo(f - hfsq, 0);
  const double lo = f - hi - hfsq + s * (hfsq + r);
  double valHi = hi * IVLN10HI;
  const double y = k * LOG10_2HI;
  double valLo = k * LOG10_2LO + (lo + hi) * IVLN10LO + lo * IVLN10HI;
  const double w = y + valHi;
  valLo += (y - w) + valHi;
  valHi = w;
  return valLo + valHi;
}

static double fmPow(double x, double y) {
  const double BP[] = {1.0, 1.5}, DP_H[] = {0.0, 5.84962487220764160156e-01},
               DP_L[] = {0.0, 1.35003920212974897128e-08};
  const double TWO53 = 9007199254740992.0, FM_HUGE = 1.0e300, TINY = 1.0e-300;
  const double L1 = 5.99999999999994648725e-01, L2 = 4.28571428578550184252e-01,
               L3 = 3.33333329818377432918e-01, L4 = 2.72728123808534006489e-01,
               L5 = 2.30660745775561754067e-01, L6 = 2.06975017800338417784e-01;
  const double P1 = 1.66666666666666019037e-01,
               P2 = -2.77777777770155933842e-03,
               P3 = 6.61375632143793436117e-05,
               P4 = -1.65339022054652515390e-06,
               P5 = 4.13813679705723846039e-08;
  const double LG2 = 6.93147180559945286227e-01,
               LG2_H = 6.93147182464599609375e-01,
               LG2_L = -1.90465429995776804525e-09;
  const double OVT = 8.0085662595372944372e-017,
               CP = 9.61796693925975554329e-01,
               CP_H = 9.61796700954437255859e-01,
               CP_L = -7.02846165095275826516e-09,
               IVLN2 = 1.44269504088896338700e+00,
               IVLN2_H = 1.44269502162933349609e+00,
               IVLN2_L = 1.92596299112661746887e-08;
  int32_t hx = fmHi(x), hy = fmHi(y);
  uint32_t lx = fmLo(x), ly = fmLo(y);
  uint32_t ix = hx & 0x7fffffff;
  const uint32_t iy = hy & 0x7fffffff;
  if ((iy | ly) == 0)
    return 1.0;
  if (hx == 0x3ff00000 && lx == 0)
    return 1.0;
  if (ix > 0x7ff00000 || (ix == 0x7ff00000 && lx != 0) || iy > 0x7ff00000 ||
      (iy == 0x7ff00000 && ly != 0)) {
    return x + y;
  }
  int yisint = 0, k, j;
  if (hx < 0) {
    if (iy >= 0x43400000) {
      yisint = 2;
    } else if (iy >= 0x3ff00000) {
      k = (iy >> 20) - 0x3ff;
      if (k > 20) {
        j = ly >> (52 - k);
        if (((uint32_t)j << (52 - k)) == ly)
          yisint = 2 - (j & 1);
      } else if (ly == 0) {
        j = iy >> (20 - k);
        if (((uint32_t)j << (20 - k)) == iy)
          yisint = 2 - (j & 1);
      }
    }
  }
  if (ly == 0) {
    if (iy == 0x7ff00000) {
      if (((ix - 0x3ff00000) | lx) == 0)
        return 1.0;
      if (ix >= 0x3ff00000)
        return hy >= 0 ? y : 0.0;
      return hy >= 0 ? 0.0 : -y;
    }
    if (iy == 0x3ff00000)
      return hy >= 0 ? x : 1.0 / x;
    if (hy == 0x40000000)
      return x * x;
    if (hy == 0x3fe00000 && hx >= 0)
      return sqrt(x);
  }
  double ax = fabs(x);
  if (lx == 0 && (ix == 0x7ff00000 || ix == 0 || ix == 0x3ff00000)) {
    double z = ax;
    if (hy < 0)
      z = 1.0 / z;
    if (hx < 0) {
      if (((ix - 0x3ff00000) | yisint) == 0)
        z = -NAN;
      else if (yisint == 1)
        z = -z;
    }
    return z;
  }
  double s = 1.0;
  if (hx < 0) {
    if (yisint == 0)
      return -NAN;
    if (yisint == 1)
      s = -1.0;
  }
  double t1, t2;
  if (iy > 0x41e00000) {
    if (iy > 0x43f00000) {
      if (ix <= 0x3fefffff)
        return hy < 0 ? FM_HUGE * FM_HUGE : TINY * TINY;
      if (ix >= 0x3ff00000)
        return hy > 0 ? FM_HUGE * FM_HUGE : TINY * TINY;
    }
    if (ix < 0x3fefffff)
      return hy < 0 ? s * FM_HUGE * FM_HUGE : s * TINY * TINY;
    if (ix > 0x3ff00000)
      return hy > 0 ? s * FM_HUGE * FM_HUGE : s * TINY * TINY;
    const double t = ax - 1.0;
    const double w =
        (t * t) * (0.5 - t * (0.3333333333333333333333 - t * 0.25));
    const double u = IVLN2_H * t;
    const double v = t * IVLN2_L - w * IVLN2;
    t1 = fmWithLo(u + v, 0);
    t2 = v - (t1 - u);
  } else {
    int n = 0;
    if (ix < 0x00100000) {
      ax *= TWO53;
      n -= 53;
      ix = fmHi(ax);
    }
    n += (ix >> 20) - 0x3ff;
    j = ix & 0x000fffff;
    ix = j | 0x3ff00000;
    int kk;
    if (j <= 0x3988E)
      kk = 0;
    else if (j < 0xBB67A)
      kk = 1;
    else {
      kk = 0;
      n += 1;
      ix -= 0x00100000;
    }
    ax = fmWithHi(ax, ix);
    const double u = ax - BP[kk];
    const double v = 1.0 / (ax + BP[kk]);
    const double ss = u * v;
    const double sH = fmWithLo(ss, 0);
    double tH =
        fmWords((((ix >> 1) | 0x20000000) + 0x00080000 + (kk << 18)), 0);
    double tL = ax - (tH - BP[kk]);
    const double sL = v * ((u - sH * tH) - sH * tL);
    double s2 = ss * ss;
    double r = s2 * s2 *
               (L1 + s2 * (L2 + s2 * (L3 + s2 * (L4 + s2 * (L5 + s2 * L6)))));
    r += sL * (sH + ss);
    s2 = sH * sH;
    tH = fmWithLo(3.0 + s2 + r, 0);
    tL = r - ((tH - 3.0) - s2);
    const double u2 = sH * tH;
    const double v2 = sL * tH + tL * ss;
    const double pH = fmWithLo(u2 + v2, 0);
    const double pL = v2 - (pH - u2);
    const double zH = CP_H * pH;
    const double zL = CP_L * pH + pL * CP + DP_L[kk];
    const double t = n;
    t1 = fmWithLo(((zH + zL) + DP_H[kk]) + t, 0);
    t2 = zL - (((t1 - t) - DP_H[kk]) - zH);
  }
  const double y1 = fmWithLo(y, 0);
  const double pL = (y - y1) * t1 + y * t2;
  double pH = y1 * t1;
  double z = pL + pH;
  j = fmHi(z);
  int32_t i = fmLo(z);
  if (j >= 0x40900000) {
    if (((j - 0x40900000) | i) != 0)
      return s * FM_HUGE * FM_HUGE;
    if (pL + OVT > z - pH)
      return s * FM_HUGE * FM_HUGE;
  } else if ((j & 0x7fffffff) >= 0x4090cc00) {
    if (((((uint32_t)j) - 0xc090cc00) | i) != 0)
      return s * TINY * TINY;
    if (pL <= z - pH)
      return s * TINY * TINY;
  }
  i = j & 0x7fffffff;
  k = (i >> 20) - 0x3ff;
  int n = 0;
  if (i > 0x3fe00000) {
    n = j + (0x00100000 >> (k + 1));
    k = ((n & 0x7fffffff) >> 20) - 0x3ff;
    const double t = fmWords(n & ~(0x000fffff >> k), 0);
    n = ((n & 0x000fffff) | 0x00100000) >> (20 - k);
    if (j < 0)
      n = -n;
    pH -= t;
  }
  const double t = fmWithLo(pL + pH, 0);
  const double u = t * LG2_H;
  const double v = (pL - (t - pH)) * LG2 + t * LG2_L;
  z = u + v;
  const double w = v - (z - u);
  const double tt = z * z;
  const double tt1 =
      z - tt * (P1 + tt * (P2 + tt * (P3 + tt * (P4 + tt * P5))));
  const double r = (z * tt1) / (tt1 - 2.0) - (w + z * w);
  z = 1.0 - (r - z);
  j = fmHi(z);
  j = (j + ((uint32_t)n << 20));
  z = (j >> 20) <= 0 ? fmScalbn(z, n) : fmWithHi(z, j);
  return s * z;
}

static double fmExpo2(double x) {
  const double scale = fmWords((0x3ff + 1021) << 20, 0);
  return fmExp(x - fmWords(0x40962066, 0x151add8b)) * scale * scale;
}

static double fmSinh(double x) {
  const double h = fmHi(x) >> 31 ? -0.5 : 0.5;
  const double absx = fabs(x);
  const double w = fmHi(absx);
  if (w < 0x40862e42) {
    const double t = fmExpm1(absx);
    if (w < 0x3ff00000) {
      if (w < 0x3ff00000 - (26 << 20))
        return x;
      return h * (2.0 * t - t * t / (t + 1.0));
    }
    return h * (t + t / (t + 1.0));
  }
  return 2.0 * h * fmExpo2(absx);
}

static double fmCosh(double x) {
  x = fabs(x);
  const double w = fmHi(x);
  if (w < 0x3fe62e42) {
    if (w < 0x3ff00000 - (26 << 20))
      return 1;
    const double t = fmExpm1(x);
    return 1 + t * t / (2 * (1 + t));
  }
  if (w < 0x40862e42) {
    const double t = fmExp(x);
    return 0.5 * (t + 1 / t);
  }
  return fmExpo2(x);
}

static double fmTanh(double x) {
  const int sign = fmHi(x) >> 31;
  x = fabs(x);
  const double w = fmHi(x);
  double t;
  if (w > 0x3fe193ea) {
    if (w > 0x40340000) {
      t = 1.0 - 0.0 / x;
    } else {
      t = fmExpm1(2.0 * x);
      t = 1.0 - 2.0 / (t + 2.0);
    }
  } else if (w > 0x3fd058ae) {
    t = fmExpm1(2.0 * x);
    t = t / (t + 2.0);
  } else if (w >= 0x00100000) {
    t = fmExpm1(-2.0 * x);
    t = -t / (t + 2.0);
  } else {
    t = x;
  }
  return sign ? -t : t;
}

static FmSquare fmSq(double x) {
  const double xc = x * (134217728 + 1);
  const double xh = x - xc + xc;
  const double xl = x - xh;
  const double hi = x * x;
  return (FmSquare){hi, xh * xh - hi + 2 * xh * xl + xl * xl};
}

static double fmHypot(double x, double y) {
  // Order |x| >= |y| by bit pattern, so NaN sorts above infinity as in C.
  uint32_t hx = fmHi(x) & 0x7fffffff, lx = fmLo(x), hy = fmHi(y) & 0x7fffffff,
           ly = fmLo(y);
  if (hx < hy || (hx == hy && lx < ly)) {
    uint32_t h = hx, l = lx;
    hx = hy;
    lx = ly;
    hy = h;
    ly = l;
  }
  const int ex = hx >> 20, ey = hy >> 20;
  x = fmWords(hx, lx);
  y = fmWords(hy, ly);
  if (ey == 0x7ff)
    return y;
  if (ex == 0x7ff || (hy | ly) == 0)
    return x;
  if (ex - ey > 64)
    return x + y;
  double z = 1;
  if (ex > 0x3ff + 510) {
    z = fmWords(0x6bb00000, 0);
    x *= fmWords(0x14300000, 0);
    y *= fmWords(0x14300000, 0);
  } else if (ey < 0x3ff - 450) {
    z = fmWords(0x14300000, 0);
    x *= fmWords(0x6bb00000, 0);
    y *= fmWords(0x6bb00000, 0);
  }
  FmSquare a = fmSq(x);
  FmSquare b = fmSq(y);
  return z * sqrt(b.lo + a.lo + b.hi + a.hi);
}

// Match basics::powi even for exponents outside the exact integer range of F64.
static double fmPowi(double x, int64_t n) {
  uint64_t k = n < 0 ? 0 - (uint64_t)n : (uint64_t)n;
  if (n < 0) x = 1 / x;
  double y = 1;
  while (k) {
    if (k & 1) y *= x;
    k >>= 1;
    if (k) x *= x;
  }
  return y;
}

/* Round binary64 to a smaller binary format, including subnormals. */
static double narrow_number(double a, int precision, int emax) {
  if (!isfinite(a) || a == 0) return a;
  int exponent;
  double x = fabs(a);
  frexp(x, &exponent);
  int shift = (exponent < 2-emax ? 2-emax : exponent) - precision;
  double rounded = ldexp(nearbyint(ldexp(x, -shift)), shift);
  return copysign(rounded >= ldexp(1, emax+1) ? INFINITY : rounded, a);
}

static double canonical_nan(double v) {
  uint64_t bits = fmBits(v);
  if ((bits & UINT64_C(0x7fffffffffffffff)) > UINT64_C(0x7ff0000000000000))
    bits = UINT64_C(0x7ff8000000000000);
  memcpy(&v, &bits, sizeof bits);
  return v;
}

/* Views need a terminator even when their owner has more bytes.
   Keep op 74's historical zero for absent input or allocation failure.
   Callers parsing an Option must use the separate success flag. */
static int parse_f64(Counts *counts, const void *ptr, size_t len, double *value) {
  char local[128], *end;
  *value = 0;
  if (!len || !ptr || len == SIZE_MAX) return 0;
  char *s = len < sizeof local ? local : rt_malloc(counts, len + 1);
  if (!s) return 0;
  rt_copy(counts, s, ptr, len);
  s[len] = 0;
  double v = strtod(s, &end);
  int ok = end == s + len && !strchr(" \t\r\n\v\f", s[0]) && !strpbrk(s, "xX(");
  if (s != local) free(s);
  *value = ok ? v : NAN;
  return ok;
}

static int64_t rt_number(Counts *counts, U op, int64_t x, int64_t y, int64_t cmp,
                           const void *ptr, size_t len) {
  double a, b, v;
  memcpy(&a, &x, 8);
  memcpy(&b, &y, 8);
  switch (op) {
  case 29: return cmp == 0 ? a == b : cmp == 1 ? a != b : cmp == 2 ? a < b :
                  cmp == 3 ? a <= b : cmp == 4 ? a > b : a >= b;
  case 60: case 61: return x;
  case 62: v = canonical_nan(narrow_number(a, 24, 127)); break;
  case 63: v = canonical_nan(narrow_number(a, 11, 15)); break;
  case 64: v = canonical_nan(narrow_number(a, 8, 127)); break;
  case 65: return !!isinf(a);
  case 66: v = canonical_nan(a + b); break;
  case 67: v = canonical_nan(a - b); break;
  case 68: v = canonical_nan(a * b); break;
  case 69: v = canonical_nan(a / b); break;
  case 70: v = canonical_nan(fmod(a,b)); break;
  case 71: v = -a; break;
  case 72: v = fmPow(a,b); break;
  case 73: return !!isfinite(a);
  case 74: case 75: {
    int ok = parse_f64(counts, ptr, len, &v);
    if (op == 75) return ok;
    break;
  }
  case 76: v = (double)x; break;
  case 77: return isnan(a) ? 0 : a >= 0x1p63 ? INT64_MAX :
                  a <= -0x1p63 ? INT64_MIN : (int64_t)a;
  case 78: return !!isnan(a);
  case 82: v = fabs(a); break;
  case 83: v = sqrt(a); break;
  case 84: v = floor(a); break;
  case 85: v = ceil(a); break;
  case 86: v = round(a); break;
  case 87: v = trunc(a); break;
  case 88: v = isnan(a) || b < a ? b : a; break;
  case 89: v = isnan(a) || b > a ? b : a; break;
  case 90: v = fmPowi(a,y); break;
  case 91: v = fmAtan2(a,b); break;
  case 92: v = fmHypot(a,b); break;
  case 93: v = fmSin(a); break;
  case 94: v = fmCos(a); break;
  case 95: v = fmTan(a); break;
  case 96: v = fmAsin(a); break;
  case 97: v = fmAcos(a); break;
  case 98: v = fmAtan(a); break;
  case 99: v = fmExp(a); break;
  case 100: v = fmLog(a); break;
  case 101: v = fmLog10(a); break;
  case 102: v = fmLog2(a); break;
  case 103: v = fmSinh(a); break;
  case 104: v = fmCosh(a); break;
  case 105: v = fmTanh(a); break;
  case 106: v = fmCbrt(a); break;
  default: return 0;
  }
  memcpy(&x, &v, 8);
  return x;
}

#endif

/* The tensor descriptor starts with "Tensor[<dtype>,". Half formats
   use the scalar conversion opcodes, including in the bootstrap runtime. */
enum { REAL_F64 = 0, REAL_F32 = 1, REAL_F16 = 63, REAL_BF16 = 64 };
static int tensor_format(const char *name) {
  if (name[7] == 'B') return REAL_BF16;
  if (name[8] == '1') return REAL_F16;
  return name[8] == '3' ? REAL_F32 : REAL_F64;
}

static double round_half(double x, int format) {
  int64_t bits;
  memcpy(&bits, &x, sizeof bits);
  bits = rt_number(NULL, format, bits, 0, 0, NULL, 0);
  memcpy(&x, &bits, sizeof x);
  return x;
}

/* Whether `a` lies halfway between two decimals of `i` + 1 digits and
   printf, which rounds a tie to even, took the smaller one. */
static int decimal_tie(double a, int i) {
  char exact[80];
  snprintf(exact, sizeof exact, "%.60e", a);
  const char *tail = exact + i + 2;
  if (*tail++ != '5' || (exact[i ? i + 1 : 0] - '0') % 2) return 0;
  while (*tail == '0') ++tail;
  return *tail == 'e';
}

/* Find the first precision that round-trips, then expand the exponent.
   The longest finite binary64 spelling fits in the caller's 384 bytes. */
static size_t decimal_text(int64_t bits, unsigned char *out, size_t cap, int format, int debug) {
  double a;
  memcpy(&a, &bits, 8);
  if (cap < 384) return 0;
  if (isnan(a)) { memcpy(out, "NaN", 3); return 3; }
  size_t n = 0;
  if (signbit(a)) out[n++] = '-';
  if (isinf(a)) { memcpy(out+n, "inf", 3); return n+3; }
  a = fabs(a);
  char text[40];
  for (int i = 0; i <= 16; ++i) {
    snprintf(text, sizeof text, "%.*e", i, a);
    if (format == REAL_F16 || format == REAL_BF16) {
      // Dtype::shortest tests successive significant digits on the target grid.
      if (round_half(strtod(text, NULL), format) == a) break;
    } else if (format == REAL_F64) {
      int fits = strtod(text, NULL) == a;
      // The gap above a power of two is twice the gap below, so the next
      // decimal up can read back as `a` when the nearest one does not. Rust
      // also takes the larger decimal on an exact tie, which needs 17 digits.
      if (fits ? i < 15 || !decimal_tie(a, i) : (bits & INT64_C(0xfffffffffffff)) != 0) {
        if (fits) break;
        continue;
      }
      char *exponent = strchr(text, 'e');
      int64_t units = 0;
      for (char *c = text; c < exponent; ++c)
        if (*c != '.') units = 10 * units + (*c - '0');
      char next[40];
      int power = atoi(exponent + 1);
      snprintf(next, sizeof next, "%" PRId64 "e%d", units + 1, power - i);
      if (strtod(next, NULL) == a) {
        // A carry into another digit would give a shorter spelling, which
        // an earlier precision has already tried.
        snprintf(text, sizeof text, "%" PRId64 "e%d", units + 1, power);
        break;
      }
      if (fits) break;
    } else {
      // Rust Display chooses the larger decimal on an exact tie.
      // Also try the upper neighbour at asymmetric power-of-two boundaries.
      char *exponent = strchr(text, 'e');
      int power = atoi(exponent + 1) - i;
      int64_t units = 0;
      for (char *c = text; c < exponent; ++c)
        if (*c != '.') units = 10 * units + (*c - '0');
      char next[40];
      snprintf(next, sizeof next, "%" PRId64 "e%d", units + 1, power);
      double y = strtod(text, NULL), up = strtod(next, NULL);
      int fits = (double)(float)y == a;
      double scaled = power < 0 ? a * pow(10, -power) : a / pow(10, power);
      if ((double)(float)up == a && (!fits || scaled == (double)units + 0.5)) {
        snprintf(text, sizeof text, "%.*e", i, up);
        break;
      }
      if (fits) break;
    }
  }
  char *e = strchr(text, 'e');
  int point = atoi(e+1)+1;
  int digits = 0;
  for (char *c = text; c < e; ++c)
    if (*c != '.') text[digits++] = *c;
  if (((debug == 1 && (point <= -4 || point > 16)) ||
       (debug == 2 && (point <= -6 || point > 9))) && a) {
    out[n++] = text[0];
    if (digits > 1) out[n++] = '.';
    for (int i = 1; i < digits; ++i) out[n++] = text[i];
    return n + (size_t)snprintf((char *)out+n, cap-n, "e%d", point - 1);
  }
  if (point <= 0) out[n++] = '0';
  for (int i = point < 0 ? point : 0; i < digits || i < point; ++i) {
    if (i == point) out[n++] = '.';
    out[n++] = i >= 0 && i < digits ? text[i] : '0';
  }
  if (debug == 1 && digits <= point) { out[n++] = '.'; out[n++] = '0'; }
  return n;
}

/* The public to_fixed prelude checks finiteness and 0..18. Interpolation
   uses the Core primitive directly, with the evaluator's wider limit. */
enum { FIXED_DIGITS = 1024, FIXED_CAP = 1 + 309 + 1 + FIXED_DIGITS + 1 };
static inline size_t fixed_text(int64_t bits, int64_t digits, char *out) {
  double x;
  memcpy(&x, &bits, sizeof x);
  if (digits < 0 || digits > FIXED_DIGITS) return 0;
  if (!isfinite(x))
    return decimal_text(bits, (unsigned char *)out, FIXED_CAP, 0, 0);
  // Round the binary64 directly, including ties to even and signed zero.
  int n = snprintf(out, FIXED_CAP, "%.*f", (int)digits, x);
  if (n < 0 || n >= FIXED_CAP) return 0;
  if (digits) out[n - digits - 1] = '.';
  return (size_t)n;
}

/* One digit, `digits` decimals and the exponent without padding: 1.50e7.
   The caller has the capacity of fixed_text. */
static inline size_t scientific_text(int64_t bits, int64_t digits, char *out) {
  double x;
  memcpy(&x, &bits, sizeof x);
  if (digits < 0 || digits > FIXED_DIGITS) return 0;
  if (!isfinite(x))
    return decimal_text(bits, (unsigned char *)out, FIXED_CAP, 0, 0);
  int n = snprintf(out, FIXED_CAP, "%.*e", (int)digits, x);
  if (n < 0 || n >= FIXED_CAP) return 0;
  char *e = strrchr(out, 'e');
  if (digits) e[-digits - 1] = '.';
  int exponent = atoi(e + 1);
  return (size_t)(e - out) + (size_t)snprintf(e, 8, "e%d", exponent);
}

#ifndef SHIKI_BOOTSTRAP_NUMBERS
static size_t user_float_text(int64_t bits, unsigned char *out, size_t cap) {
  return decimal_text(bits, out, cap, 0, 0);
}
#define SHIKI_BOOTSTRAP_TEXT user_float_text
#endif
#ifdef SHIKI_STREAMS
typedef ShikiProviderBuffer ProviderBuffer;
#elif defined(SHIKI_PROVIDERS) || defined(SHIKI_JIT)
typedef struct { unsigned char *data; size_t len; } ProviderBuffer;
#ifdef SHIKI_JIT
extern U shiki_jit_format_bigint(const void *, size_t, ProviderBuffer *);
#endif
extern void shiki_provider_v1_free(ProviderBuffer *);
#endif
typedef struct {
  Context *ctx;
  Counts *counts;
  FILE *stream;
  unsigned char *buffer;
  size_t used, capacity;
  int failed;
} Sink;
#ifdef SHIKI_JIT
extern int shiki_jit_write(Context *, const void *, size_t);
extern int shiki_jit_write_err(const void *, size_t);
#endif
static void write_bytes(Sink *sink, const void *p, size_t len) {
  if (!sink->stream) {
    if (!len || sink->failed) return;
    if (len > SIZE_MAX - sink->used) { sink->failed = 1; return; }
    size_t n = sink->used + len;
    if (n > sink->capacity) {
      sink->capacity = n < SIZE_MAX / 2 ? 2 * n : n;
      unsigned char *bytes = rt_realloc(sink->counts, sink->buffer, sink->capacity);
      if (!bytes) { sink->failed = 1; return; }
      sink->buffer = bytes;
    }
    rt_copy(sink->counts, sink->buffer + sink->used, p, len);
    sink->used = n;
    return;
  }
#ifdef SHIKI_JIT
  if (sink->stream == stdout) {
    if (len && shiki_jit_write(sink->ctx, p, len)) sink->failed = 1;
    return;
  }
  // Rust's stderr, like its stdout, writes raw bytes: the CRT's text-mode
  // stream would turn "\n" into "\r\n" on Windows.
  if (sink->stream == stderr) {
    if (len && shiki_jit_write_err(p, len)) sink->failed = 1;
    return;
  }
#endif
  if (len && fwrite(p, 1, len, sink->stream) != len)
    sink->failed = 1;
}
#ifdef SHIKI_TASKS
// Standard output of a running task goes through its executor.
static int task_running(void);
static int task_relay(const void *, size_t);
static int task_print(const Sink *);
// Cells that several tasks can reach.
static void cell_lock(void);
static void cell_unlock(void);
#else
#define cell_lock() ((void)0)
#define cell_unlock() ((void)0)
#endif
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
  unsigned quote = v.kind == CHARACTER ? 39 : 34;
  unsigned char bytes[4];
  if (v.kind == CHARACTER) {
    U x = (U)v.word;
    size_t n = x < 128 ? 1 : x < 2048 ? 2 : x < 65536 ? 3 : 4;
    for (size_t j = n - 1; j; --j) {
      bytes[j] = 128 | (x & 63);
      x >>= 6;
    }
    bytes[0] = (unsigned char)(x | (n == 1 ? 0 : n == 2 ? 192 : n == 3 ? 224 : 240));
    v.ptr = bytes;
    v.u.len = n;
  }
  const unsigned char *p = v.ptr;
  if (!nested) {
    write_bytes(file, p, v.u.len);
    return;
  }
  put_byte((int)quote, file);
  for (size_t i = 0; i < v.u.len; i++) {
    unsigned c = p[i];
    switch (c) {
    case '\\':
    case '"':
    case 39:
      if (c == quote || c == '\\')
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
  put_byte((int)quote, file);
}
// Public sequence of a prelude collection, independent of AVL shape.
// Map compares alternating keys and values, Set only keys.
static int is_heap(Slot v) {
  return v.kind == RECORD && v.u.len == 5 && display_name(v.owner) && !strcmp(display_name(v.owner), "@WgKeyHeap");
}
// Native integer heaps expose the sorted sequence only on demand.
// Copy the lanes before sorting so every live snapshot stays unchanged.
static int heap_int_order(const void *a, const void *b) {
  int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
  return (x > y) - (x < y);
}
static int show_int_heap(Sink *file, Slot items, int64_t direction) {
  size_t n = items.u.len;
  int64_t *xs = n ? rt_calloc(file->counts, n, sizeof *xs) : NULL;
  if (n && !xs) return 0;
  for (size_t i = 0; i < n; ++i) xs[i] = array_item(items, i).word;
  if (n > 1) qsort(xs, n, sizeof *xs, heap_int_order);
  put_string("BinaryHeap[", file);
  for (size_t i = 0; i < n; ++i) {
    if (i) put_string(", ", file);
    put_int(file, xs[direction > 0 ? i : n - 1 - i]);
  }
  put_byte(']', file);
  free(xs);
  return 1;
}
static int tree_width(Slot v) {
  if (is_heap(v)) return 1;
  if (v.kind != RECORD || v.u.len != 1) return 0;
  const char *name = display_name(v.owner);
  if (!strcmp(name, "@WgMap")) return 2;
  return !strcmp(name, "@WgSet") || !strcmp(name, "@WgEnumSet");
}
// ADR 0452. WgBranch(item, size, left, right) is private storage.
// Comparison, hashing, message measurement and display see only the items.
static int is_deque(Slot v) {
  return v.kind == RECORD && v.u.len == 1 && !strcmp(display_name(v.owner), "@WgDeque");
}
static Slot deque_at(Slot t, size_t i) {
#ifndef SHIKI_NO_DEQUE
  if (t.kind == ARRAY) return t.owner->fields[((size_t)t.word + i) & (t.owner->len - 2)];
#endif
  while (i) {
    t = project(t, i % 2 ? 2 : 3);
    i = (i - 1) / 2;
  }
  return project(t, 0);
}
static int prepare_order(Counts *counts, Slot t);
static int prepare_collection(Counts *counts, Slot v) {
  return !tree_width(v) || prepare_order(counts, v.owner->fields[0]);
}
static size_t tree_size(Slot t) {
  if (hashed(t)) return t.u.len;
  return t.word ? (size_t)t.owner->fields[1].word : 0;
}
static size_t logical_len(Slot v) {
  if (is_deque(v)) {
    Slot t = project(v, 0);
#ifndef SHIKI_NO_DEQUE
    if (t.kind == ARRAY) return t.u.len;
#endif
    return t.word ? (size_t)project(t, 1).word : 0;
  }
  int width = tree_width(v);
  return width ? width * tree_size(v.owner->fields[0]) : v.u.len;
}
static Slot logical_field(Slot v, size_t i) {
  if (real_storage(v)) return real_at(v, i);
  if (pair_storage(v) && v.kind == ARRAY) return pair_at(v, i);
  if (pair_storage(v) && v.kind == VARIANT) return pair_part(v, i);
  int width = tree_width(v);
  if (is_deque(v)) return deque_at(project(v, 0), i);
  if (!width && (v.kind == RECORD || v.kind == VARIANT)) return project(v, i);
  if (!width) return array_item(v, i);
  Slot t = v.owner->fields[0];
  size_t rank = i / width;
  for (;;) {
    if (hashed(t)) return ordered_field(t, tree_order(t)[rank], i % width);
    Slot *fields = t.owner->fields;
    size_t left = tree_size(fields[4]);
    if (rank == left) return fields[is_heap(v) ? 3 : 2 + i % width];
    t = fields[rank < left ? 4 : 5];
    if (rank > left) rank -= left + 1;
  }
}

// Reverse the order bias on unsigned words. Divide the magnitude in
// base 2^32 so printing (including inside aggregates) needs no __int128.
static void put_wide(Slot v, int is_signed, Sink *file) {
  uint64_t hi = logical_field(v, 0).word, lo = logical_field(v, 1).word;
  lo ^= UINT64_C(1) << 63;
  if (!is_signed) hi ^= UINT64_C(1) << 63;
  else if (hi >> 63) {
    put_byte('-', file);
    lo = ~lo + 1;
    hi = ~hi + (lo == 0);
  }
  uint32_t limbs[] = {(uint32_t)(hi >> 32), (uint32_t)hi, (uint32_t)(lo >> 32), (uint32_t)lo};
  char buf[39];
  size_t start = sizeof buf;
  uint32_t more;
  do {
    uint64_t rem = 0;
    more = 0;
    for (size_t i = 0; i < 4; ++i) {
      uint64_t n = (rem << 32) | limbs[i];
      limbs[i] = (uint32_t)(n / 10);
      more |= limbs[i];
      rem = n % 10;
    }
    buf[--start] = (char)('0' + rem);
  } while (more);
  write_bytes(file, buf + start, sizeof buf - start);
}

// The facade stores decimal text, or a Bytes field for BigInt. Int-sized
// BigInts are ASCII and need no linked provider just to print a value.
static int show_exact(Sink *file, Slot field) {
  if (field.kind == TEXT) {
    print_text(file, field, 0);
    return 1;
  }
  if (field.kind != RECORD || field.u.len != 1) return 0;
  Slot raw = project(field, 0);
  if (raw.kind != OCTETS || !raw.u.len) return 0;
  if (*(const unsigned char *)raw.ptr > 1) {
    write_bytes(file, raw.ptr, raw.u.len);
    return 1;
  }
#if defined(SHIKI_JIT) || defined(SHIKI_EXACT)
  ProviderBuffer out = {0};
#ifdef SHIKI_JIT
  if (shiki_jit_format_bigint(raw.ptr, raw.u.len, &out)) return 0;
#else
#ifdef SHIKI_STREAMS
  typedef ShikiProviderInput Input;
#else
  typedef struct { const void *data; size_t len; } Input;
#endif
  extern U shiki_provider_v1_exact(const Input *, size_t, ProviderBuffer *);
  Input args[] = {{(const void *)"format", 6}, {(const void *)"bigint-le", 9}, {raw.ptr, raw.u.len}};
  if (shiki_provider_v1_exact(args, 3, &out)) return 0;
#endif
  write_bytes(file, out.data, out.len);
  shiki_provider_v1_free(&out);
  return 1;
#else
  return 0;
#endif
}

// Iterative traversal also handles a value near the depth limit.
// Keep the formatting dispatcher compact when linking the full runtime.
// Otherwise GCC duplicates conversion and traversal code at each arm.
#if defined(__GNUC__) && !defined(__clang__) && defined(NDEBUG)
__attribute__((optimize("Os")))
#endif
static int show(Sink *file, Slot root) {
  typedef struct {
    Slot v;
    size_t i;
    const char *name;
  } Cursor;
  size_t cap = (size_t)depth(root) + 2;
  Cursor *stack = rt_calloc(file->counts, cap, sizeof(Cursor));
  if (!stack)
    return 0;
  size_t top = 0;
  stack[0].v = root;
  for (;;) {
    // Logical collection depth excludes keys. Leave room for a child
    // before taking any pointer into the possibly relocated stack.
    if (top + 1 >= cap) {
      Cursor *next = cap <= SIZE_MAX / sizeof(Cursor) / 2
                         ? rt_realloc(file->counts, stack, 2 * cap * sizeof(Cursor)) : NULL;
      if (!next) { free(stack); return 0; }
      stack = next;
      cap *= 2;
    }
    Cursor *c = &stack[top];
    Slot v = c->v;
    // A flat named variant has the same sorted field descriptor as a
    // record. Keep its variant kind for projections and ownership.
    int named = v.kind == VARIANT && display_name(v.owner) && *display_name(v.owner) == ':';
    // Legacy Core wraps the named payload in a synthetic record (ADR 0120).
    if (v.kind == VARIANT && v.u.len == 1 && display_name(v.owner) &&
        !strcmp(display_name(v.owner), "@record")) {
      c->v = logical_field(v, 0);
      continue;
    }
    if (v.kind == RECORD && v.u.len && display_name(v.owner) &&
        !strcmp(display_name(v.owner), "@exact")) {
      if (!show_exact(file, project(v, 0))) { free(stack); return 0; }
      if (!top) break;
      --top;
      continue;
    }
    if (v.kind == RECORD && display_name(v.owner) && !strcmp(display_name(v.owner), "$Cell")) {
      put_string("<Cell>", file);
      if (!top) break;
      --top;
      continue;
    }
    // A generator's state and the thunks of a pipeline are not data.
    if (v.kind == RECORD && display_name(v.owner) && !strcmp(display_name(v.owner), "@WgIter")) {
      put_string("<iterator>", file);
      if (!top) break;
      --top;
      continue;
    }
    if (v.kind == RECORD && display_name(v.owner)) {
      const char *name = display_name(v.owner);
      if (v.u.len == 2 && (!strcmp(name, "@WgU128") || !strcmp(name, "@WgI128"))) {
        put_wide(v, !strcmp(name, "@WgI128"), file);
        if (!top) break;
        --top;
        continue;
      }
      // The word of a U64 is stored with its top bit flipped.
      if (!strcmp(display_name(v.owner), "@WgU64")) {
        char text[24];
        snprintf(text, sizeof text, "%llu",
                 (unsigned long long)logical_field(v, 0).word ^ (1ull << 63));
        put_string(text, file);
        if (!top) break;
        --top;
        continue;
      }
    }
    // The two arrays share declaration order. Visit their elements as
    // alternating keys and values so nested values use the ordinary printer.
    if (v.kind == RECORD && v.u.len == 2 && display_name(v.owner) && !strcmp(display_name(v.owner), "@WgEnumMap")) {
      if (!c->i) put_string("EnumMap{", file);
      if (c->i / 2 < project(v, 0).u.len) {
        if (c->i) put_string(c->i % 2 ? ": " : ", ", file);
        Slot item = logical_field(project(v, c->i % 2), c->i / 2);
        ++c->i;
        stack[++top] = (Cursor){item, 0, NULL};
        continue;
      }
      put_byte('}', file);
      if (!top) break;
      --top;
      continue;
    }
    if (is_heap(v) && project(v, 3).word) {
      if (!show_int_heap(file, project(v, 4), project(v, 3).word)) { free(stack); return 0; }
      if (!top) break;
      --top;
      continue;
    }
    int deque = is_deque(v);
    int width = deque ? 1 : tree_width(v);
    if (width) {
      if (!c->i && !prepare_collection(file->counts, v)) { free(stack); return 0; }
      if (!c->i) put_string(deque ? "Deque[" : is_heap(v) ? "BinaryHeap[" : width == 2 ? "Map{" :
          !strcmp(display_name(v.owner), "@WgEnumSet") ? "EnumSet{" : "Set{", file);
      if (c->i < logical_len(v)) {
        if (c->i) put_string(c->i % width ? ": " : ", ", file);
        Cursor child = {logical_field(v, c->i++), 0, NULL};
        stack[++top] = child;
        continue;
      }
      put_byte(deque || is_heap(v) ? ']' : '}', file);
      if (!top) break;
      --top;
      continue;
    }
    if (!c->i)
      switch (v.kind) {
      case UNIT:
        put_string("()", file);
        break;
#ifdef SHIKI_BOOTSTRAP_TEXT
      case FLOAT32:
      case FLOAT64: {
        unsigned char text[384];
        size_t n = v.kind == FLOAT32 ? decimal_text(v.word, text, sizeof text, 1, 0)
                                     : SHIKI_BOOTSTRAP_TEXT(v.word, text, sizeof text);
        write_bytes(file, text, n);
        break;
      }
#endif
      case INTEGER:
        put_int(file, v.word);
        break;
      case BOOLEAN:
        put_string(v.word ? "true" : "false", file);
        break;
      case BYTE_ARRAY:
      case OCTETS:
        put_byte('[', file);
        for (size_t i = 0; i < v.u.len; i++) {
          if (i) put_string(", ", file);
          put_int(file, ((const unsigned char *)v.ptr)[i]);
        }
        put_byte(']', file);
        break;
      case CHARACTER:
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
        put_string(v.inner ? "Some(" : "None", file);
        break;
      case NICHE_OK:
        put_string("Ok(", file);
        break;
      case NICHE_ERR:
        put_string("Err(", file);
        break;
      case TENSOR: {
        const char *name = (const char *)(intptr_t)v.word;
        int format = tensor_format(name);
        put_string(name, file);
        put_string(" [", file);
        for (size_t i = 0; i < v.u.len; ++i) {
          if (i) put_string(", ", file);
          unsigned char text[384];
          size_t n = decimal_text(logical_field(v, i).word, text, sizeof text, format, 1);
          write_bytes(file, text, n);
        }
        put_byte(']', file);
        break;
      }
      case ARRAY:
        put_byte('[', file);
        break;
      case VARIANT:
      case RECORD:
        c->name = enum_rows(v.owner->desc)
            ? enum_case(v.owner->desc->name, (size_t)v.word) + 8
            : display_name(v.owner) + named;
        if (v.kind == RECORD && v.u.len == 1 &&
            (!strncmp(c->name, "quantity:", 9) || !strncmp(c->name, "@quantity:", 10) ||
             !strncmp(c->name, "quantity_f32:", 13) || !strncmp(c->name, "@quantity_f32:", 14))) {
#ifdef SHIKI_BOOTSTRAP_TEXT
          const char *qdim = !strncmp(c->name, "@quantity_f32:", 14) ? c->name + 14
                             : !strncmp(c->name, "quantity_f32:", 13) ? c->name + 13
                             : c->name[0] == '@' ? c->name + 10 : c->name + 9;
          Slot mag = project(v, 0);
          unsigned char text[384];
          size_t n = decimal_text(mag.word, text, sizeof text, mag.kind == FLOAT32, 2);
          write_bytes(file, text, n);
          if (qdim[0]) {
            put_byte(' ', file);
            put_string(qdim, file);
          }
#endif
          if (!top) {
            free(stack);
            return 1;
          }
          --top;
          continue;
        }
#ifdef SHIKI_BOOTSTRAP_TEXT
        // One unit follows both parts: Complex(3, -4) Ohm.
        if (v.kind == VARIANT && v.u.len == 2 &&
            !strcmp(c->name + (*c->name == '@'), "ComplexQuantity")) {
          Slot part = logical_field(v, 0);
          for (size_t i = 0; i < 2; ++i) {
            unsigned char text[384];
            put_string(i ? ", " : "Complex(", file);
            write_bytes(file, text,
                        decimal_text(logical_field(logical_field(v, i), 0).word,
                                     text, sizeof text, 0, 0));
          }
          const char *qdim = strchr(display_name(part.owner), ':') + 1;
          put_byte(')', file);
          if (qdim[0]) {
            put_byte(' ', file);
            put_string(qdim, file);
          }
          if (!top) {
            free(stack);
            return 1;
          }
          --top;
          continue;
        }
#endif
        put_string(c->name, file);
        c->name += strlen(c->name) + 1;
        if (v.kind == RECORD && *display_name(v.owner) == '<') break; // a handle
        if (v.kind == RECORD || named)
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
      if (v.kind == RECORD || named) {
        k = strtoul(c->name, NULL, 10);
        c->name += strlen(c->name) + 1;
        put_string(c->name, file);
        put_string(": ", file);
        c->name += strlen(c->name) + 1;
      }
      Cursor child = {logical_field(v, k), 0, NULL};
      stack[++top] = child;
      continue;
    }
    if (v.kind == ARRAY)
      put_byte(']', file);
    if ((v.kind == VARIANT && !named && v.u.len) || v.kind == INLINE || is_niche(v.kind) ||
        niche_some(v))
      put_byte(')', file);
    if ((v.kind == RECORD || named) && v.u.len)
      put_string(" }", file);
    if (!top)
      break;
    --top;
  }
  free(stack);
  return 1;
}
typedef struct { U code; const char *upper, *lower; } CaseMapping;
static const CaseMapping case_map[] = {
{65,"\x41","\x61"},
{66,"\x42","\x62"},
{67,"\x43","\x63"},
{68,"\x44","\x64"},
{69,"\x45","\x65"},
{70,"\x46","\x66"},
{71,"\x47","\x67"},
{72,"\x48","\x68"},
{73,"\x49","\x69"},
{74,"\x4a","\x6a"},
{75,"\x4b","\x6b"},
{76,"\x4c","\x6c"},
{77,"\x4d","\x6d"},
{78,"\x4e","\x6e"},
{79,"\x4f","\x6f"},
{80,"\x50","\x70"},
{81,"\x51","\x71"},
{82,"\x52","\x72"},
{83,"\x53","\x73"},
{84,"\x54","\x74"},
{85,"\x55","\x75"},
{86,"\x56","\x76"},
{87,"\x57","\x77"},
{88,"\x58","\x78"},
{89,"\x59","\x79"},
{90,"\x5a","\x7a"},
{97,"\x41","\x61"},
{98,"\x42","\x62"},
{99,"\x43","\x63"},
{100,"\x44","\x64"},
{101,"\x45","\x65"},
{102,"\x46","\x66"},
{103,"\x47","\x67"},
{104,"\x48","\x68"},
{105,"\x49","\x69"},
{106,"\x4a","\x6a"},
{107,"\x4b","\x6b"},
{108,"\x4c","\x6c"},
{109,"\x4d","\x6d"},
{110,"\x4e","\x6e"},
{111,"\x4f","\x6f"},
{112,"\x50","\x70"},
{113,"\x51","\x71"},
{114,"\x52","\x72"},
{115,"\x53","\x73"},
{116,"\x54","\x74"},
{117,"\x55","\x75"},
{118,"\x56","\x76"},
{119,"\x57","\x77"},
{120,"\x58","\x78"},
{121,"\x59","\x79"},
{122,"\x5a","\x7a"},
{181,"\xce\x9c","\xc2\xb5"},
{192,"\xc3\x80","\xc3\xa0"},
{193,"\xc3\x81","\xc3\xa1"},
{194,"\xc3\x82","\xc3\xa2"},
{195,"\xc3\x83","\xc3\xa3"},
{196,"\xc3\x84","\xc3\xa4"},
{197,"\xc3\x85","\xc3\xa5"},
{198,"\xc3\x86","\xc3\xa6"},
{199,"\xc3\x87","\xc3\xa7"},
{200,"\xc3\x88","\xc3\xa8"},
{201,"\xc3\x89","\xc3\xa9"},
{202,"\xc3\x8a","\xc3\xaa"},
{203,"\xc3\x8b","\xc3\xab"},
{204,"\xc3\x8c","\xc3\xac"},
{205,"\xc3\x8d","\xc3\xad"},
{206,"\xc3\x8e","\xc3\xae"},
{207,"\xc3\x8f","\xc3\xaf"},
{208,"\xc3\x90","\xc3\xb0"},
{209,"\xc3\x91","\xc3\xb1"},
{210,"\xc3\x92","\xc3\xb2"},
{211,"\xc3\x93","\xc3\xb3"},
{212,"\xc3\x94","\xc3\xb4"},
{213,"\xc3\x95","\xc3\xb5"},
{214,"\xc3\x96","\xc3\xb6"},
{216,"\xc3\x98","\xc3\xb8"},
{217,"\xc3\x99","\xc3\xb9"},
{218,"\xc3\x9a","\xc3\xba"},
{219,"\xc3\x9b","\xc3\xbb"},
{220,"\xc3\x9c","\xc3\xbc"},
{221,"\xc3\x9d","\xc3\xbd"},
{222,"\xc3\x9e","\xc3\xbe"},
{223,"\x53\x53","\xc3\x9f"},
{224,"\xc3\x80","\xc3\xa0"},
{225,"\xc3\x81","\xc3\xa1"},
{226,"\xc3\x82","\xc3\xa2"},
{227,"\xc3\x83","\xc3\xa3"},
{228,"\xc3\x84","\xc3\xa4"},
{229,"\xc3\x85","\xc3\xa5"},
{230,"\xc3\x86","\xc3\xa6"},
{231,"\xc3\x87","\xc3\xa7"},
{232,"\xc3\x88","\xc3\xa8"},
{233,"\xc3\x89","\xc3\xa9"},
{234,"\xc3\x8a","\xc3\xaa"},
{235,"\xc3\x8b","\xc3\xab"},
{236,"\xc3\x8c","\xc3\xac"},
{237,"\xc3\x8d","\xc3\xad"},
{238,"\xc3\x8e","\xc3\xae"},
{239,"\xc3\x8f","\xc3\xaf"},
{240,"\xc3\x90","\xc3\xb0"},
{241,"\xc3\x91","\xc3\xb1"},
{242,"\xc3\x92","\xc3\xb2"},
{243,"\xc3\x93","\xc3\xb3"},
{244,"\xc3\x94","\xc3\xb4"},
{245,"\xc3\x95","\xc3\xb5"},
{246,"\xc3\x96","\xc3\xb6"},
{248,"\xc3\x98","\xc3\xb8"},
{249,"\xc3\x99","\xc3\xb9"},
{250,"\xc3\x9a","\xc3\xba"},
{251,"\xc3\x9b","\xc3\xbb"},
{252,"\xc3\x9c","\xc3\xbc"},
{253,"\xc3\x9d","\xc3\xbd"},
{254,"\xc3\x9e","\xc3\xbe"},
{255,"\xc5\xb8","\xc3\xbf"},
{256,"\xc4\x80","\xc4\x81"},
{257,"\xc4\x80","\xc4\x81"},
{258,"\xc4\x82","\xc4\x83"},
{259,"\xc4\x82","\xc4\x83"},
{260,"\xc4\x84","\xc4\x85"},
{261,"\xc4\x84","\xc4\x85"},
{262,"\xc4\x86","\xc4\x87"},
{263,"\xc4\x86","\xc4\x87"},
{264,"\xc4\x88","\xc4\x89"},
{265,"\xc4\x88","\xc4\x89"},
{266,"\xc4\x8a","\xc4\x8b"},
{267,"\xc4\x8a","\xc4\x8b"},
{268,"\xc4\x8c","\xc4\x8d"},
{269,"\xc4\x8c","\xc4\x8d"},
{270,"\xc4\x8e","\xc4\x8f"},
{271,"\xc4\x8e","\xc4\x8f"},
{272,"\xc4\x90","\xc4\x91"},
{273,"\xc4\x90","\xc4\x91"},
{274,"\xc4\x92","\xc4\x93"},
{275,"\xc4\x92","\xc4\x93"},
{276,"\xc4\x94","\xc4\x95"},
{277,"\xc4\x94","\xc4\x95"},
{278,"\xc4\x96","\xc4\x97"},
{279,"\xc4\x96","\xc4\x97"},
{280,"\xc4\x98","\xc4\x99"},
{281,"\xc4\x98","\xc4\x99"},
{282,"\xc4\x9a","\xc4\x9b"},
{283,"\xc4\x9a","\xc4\x9b"},
{284,"\xc4\x9c","\xc4\x9d"},
{285,"\xc4\x9c","\xc4\x9d"},
{286,"\xc4\x9e","\xc4\x9f"},
{287,"\xc4\x9e","\xc4\x9f"},
{288,"\xc4\xa0","\xc4\xa1"},
{289,"\xc4\xa0","\xc4\xa1"},
{290,"\xc4\xa2","\xc4\xa3"},
{291,"\xc4\xa2","\xc4\xa3"},
{292,"\xc4\xa4","\xc4\xa5"},
{293,"\xc4\xa4","\xc4\xa5"},
{294,"\xc4\xa6","\xc4\xa7"},
{295,"\xc4\xa6","\xc4\xa7"},
{296,"\xc4\xa8","\xc4\xa9"},
{297,"\xc4\xa8","\xc4\xa9"},
{298,"\xc4\xaa","\xc4\xab"},
{299,"\xc4\xaa","\xc4\xab"},
{300,"\xc4\xac","\xc4\xad"},
{301,"\xc4\xac","\xc4\xad"},
{302,"\xc4\xae","\xc4\xaf"},
{303,"\xc4\xae","\xc4\xaf"},
{304,"\xc4\xb0","\x69\xcc\x87"},
{305,"\x49","\xc4\xb1"},
{306,"\xc4\xb2","\xc4\xb3"},
{307,"\xc4\xb2","\xc4\xb3"},
{308,"\xc4\xb4","\xc4\xb5"},
{309,"\xc4\xb4","\xc4\xb5"},
{310,"\xc4\xb6","\xc4\xb7"},
{311,"\xc4\xb6","\xc4\xb7"},
{313,"\xc4\xb9","\xc4\xba"},
{314,"\xc4\xb9","\xc4\xba"},
{315,"\xc4\xbb","\xc4\xbc"},
{316,"\xc4\xbb","\xc4\xbc"},
{317,"\xc4\xbd","\xc4\xbe"},
{318,"\xc4\xbd","\xc4\xbe"},
{319,"\xc4\xbf","\xc5\x80"},
{320,"\xc4\xbf","\xc5\x80"},
{321,"\xc5\x81","\xc5\x82"},
{322,"\xc5\x81","\xc5\x82"},
{323,"\xc5\x83","\xc5\x84"},
{324,"\xc5\x83","\xc5\x84"},
{325,"\xc5\x85","\xc5\x86"},
{326,"\xc5\x85","\xc5\x86"},
{327,"\xc5\x87","\xc5\x88"},
{328,"\xc5\x87","\xc5\x88"},
{329,"\xca\xbc\x4e","\xc5\x89"},
{330,"\xc5\x8a","\xc5\x8b"},
{331,"\xc5\x8a","\xc5\x8b"},
{332,"\xc5\x8c","\xc5\x8d"},
{333,"\xc5\x8c","\xc5\x8d"},
{334,"\xc5\x8e","\xc5\x8f"},
{335,"\xc5\x8e","\xc5\x8f"},
{336,"\xc5\x90","\xc5\x91"},
{337,"\xc5\x90","\xc5\x91"},
{338,"\xc5\x92","\xc5\x93"},
{339,"\xc5\x92","\xc5\x93"},
{340,"\xc5\x94","\xc5\x95"},
{341,"\xc5\x94","\xc5\x95"},
{342,"\xc5\x96","\xc5\x97"},
{343,"\xc5\x96","\xc5\x97"},
{344,"\xc5\x98","\xc5\x99"},
{345,"\xc5\x98","\xc5\x99"},
{346,"\xc5\x9a","\xc5\x9b"},
{347,"\xc5\x9a","\xc5\x9b"},
{348,"\xc5\x9c","\xc5\x9d"},
{349,"\xc5\x9c","\xc5\x9d"},
{350,"\xc5\x9e","\xc5\x9f"},
{351,"\xc5\x9e","\xc5\x9f"},
{352,"\xc5\xa0","\xc5\xa1"},
{353,"\xc5\xa0","\xc5\xa1"},
{354,"\xc5\xa2","\xc5\xa3"},
{355,"\xc5\xa2","\xc5\xa3"},
{356,"\xc5\xa4","\xc5\xa5"},
{357,"\xc5\xa4","\xc5\xa5"},
{358,"\xc5\xa6","\xc5\xa7"},
{359,"\xc5\xa6","\xc5\xa7"},
{360,"\xc5\xa8","\xc5\xa9"},
{361,"\xc5\xa8","\xc5\xa9"},
{362,"\xc5\xaa","\xc5\xab"},
{363,"\xc5\xaa","\xc5\xab"},
{364,"\xc5\xac","\xc5\xad"},
{365,"\xc5\xac","\xc5\xad"},
{366,"\xc5\xae","\xc5\xaf"},
{367,"\xc5\xae","\xc5\xaf"},
{368,"\xc5\xb0","\xc5\xb1"},
{369,"\xc5\xb0","\xc5\xb1"},
{370,"\xc5\xb2","\xc5\xb3"},
{371,"\xc5\xb2","\xc5\xb3"},
{372,"\xc5\xb4","\xc5\xb5"},
{373,"\xc5\xb4","\xc5\xb5"},
{374,"\xc5\xb6","\xc5\xb7"},
{375,"\xc5\xb6","\xc5\xb7"},
{376,"\xc5\xb8","\xc3\xbf"},
{377,"\xc5\xb9","\xc5\xba"},
{378,"\xc5\xb9","\xc5\xba"},
{379,"\xc5\xbb","\xc5\xbc"},
{380,"\xc5\xbb","\xc5\xbc"},
{381,"\xc5\xbd","\xc5\xbe"},
{382,"\xc5\xbd","\xc5\xbe"},
{383,"\x53","\xc5\xbf"},
{384,"\xc9\x83","\xc6\x80"},
{385,"\xc6\x81","\xc9\x93"},
{386,"\xc6\x82","\xc6\x83"},
{387,"\xc6\x82","\xc6\x83"},
{388,"\xc6\x84","\xc6\x85"},
{389,"\xc6\x84","\xc6\x85"},
{390,"\xc6\x86","\xc9\x94"},
{391,"\xc6\x87","\xc6\x88"},
{392,"\xc6\x87","\xc6\x88"},
{393,"\xc6\x89","\xc9\x96"},
{394,"\xc6\x8a","\xc9\x97"},
{395,"\xc6\x8b","\xc6\x8c"},
{396,"\xc6\x8b","\xc6\x8c"},
{398,"\xc6\x8e","\xc7\x9d"},
{399,"\xc6\x8f","\xc9\x99"},
{400,"\xc6\x90","\xc9\x9b"},
{401,"\xc6\x91","\xc6\x92"},
{402,"\xc6\x91","\xc6\x92"},
{403,"\xc6\x93","\xc9\xa0"},
{404,"\xc6\x94","\xc9\xa3"},
{405,"\xc7\xb6","\xc6\x95"},
{406,"\xc6\x96","\xc9\xa9"},
{407,"\xc6\x97","\xc9\xa8"},
{408,"\xc6\x98","\xc6\x99"},
{409,"\xc6\x98","\xc6\x99"},
{410,"\xc8\xbd","\xc6\x9a"},
{411,"\xea\x9f\x9c","\xc6\x9b"},
{412,"\xc6\x9c","\xc9\xaf"},
{413,"\xc6\x9d","\xc9\xb2"},
{414,"\xc8\xa0","\xc6\x9e"},
{415,"\xc6\x9f","\xc9\xb5"},
{416,"\xc6\xa0","\xc6\xa1"},
{417,"\xc6\xa0","\xc6\xa1"},
{418,"\xc6\xa2","\xc6\xa3"},
{419,"\xc6\xa2","\xc6\xa3"},
{420,"\xc6\xa4","\xc6\xa5"},
{421,"\xc6\xa4","\xc6\xa5"},
{422,"\xc6\xa6","\xca\x80"},
{423,"\xc6\xa7","\xc6\xa8"},
{424,"\xc6\xa7","\xc6\xa8"},
{425,"\xc6\xa9","\xca\x83"},
{428,"\xc6\xac","\xc6\xad"},
{429,"\xc6\xac","\xc6\xad"},
{430,"\xc6\xae","\xca\x88"},
{431,"\xc6\xaf","\xc6\xb0"},
{432,"\xc6\xaf","\xc6\xb0"},
{433,"\xc6\xb1","\xca\x8a"},
{434,"\xc6\xb2","\xca\x8b"},
{435,"\xc6\xb3","\xc6\xb4"},
{436,"\xc6\xb3","\xc6\xb4"},
{437,"\xc6\xb5","\xc6\xb6"},
{438,"\xc6\xb5","\xc6\xb6"},
{439,"\xc6\xb7","\xca\x92"},
{440,"\xc6\xb8","\xc6\xb9"},
{441,"\xc6\xb8","\xc6\xb9"},
{444,"\xc6\xbc","\xc6\xbd"},
{445,"\xc6\xbc","\xc6\xbd"},
{447,"\xc7\xb7","\xc6\xbf"},
{452,"\xc7\x84","\xc7\x86"},
{453,"\xc7\x84","\xc7\x86"},
{454,"\xc7\x84","\xc7\x86"},
{455,"\xc7\x87","\xc7\x89"},
{456,"\xc7\x87","\xc7\x89"},
{457,"\xc7\x87","\xc7\x89"},
{458,"\xc7\x8a","\xc7\x8c"},
{459,"\xc7\x8a","\xc7\x8c"},
{460,"\xc7\x8a","\xc7\x8c"},
{461,"\xc7\x8d","\xc7\x8e"},
{462,"\xc7\x8d","\xc7\x8e"},
{463,"\xc7\x8f","\xc7\x90"},
{464,"\xc7\x8f","\xc7\x90"},
{465,"\xc7\x91","\xc7\x92"},
{466,"\xc7\x91","\xc7\x92"},
{467,"\xc7\x93","\xc7\x94"},
{468,"\xc7\x93","\xc7\x94"},
{469,"\xc7\x95","\xc7\x96"},
{470,"\xc7\x95","\xc7\x96"},
{471,"\xc7\x97","\xc7\x98"},
{472,"\xc7\x97","\xc7\x98"},
{473,"\xc7\x99","\xc7\x9a"},
{474,"\xc7\x99","\xc7\x9a"},
{475,"\xc7\x9b","\xc7\x9c"},
{476,"\xc7\x9b","\xc7\x9c"},
{477,"\xc6\x8e","\xc7\x9d"},
{478,"\xc7\x9e","\xc7\x9f"},
{479,"\xc7\x9e","\xc7\x9f"},
{480,"\xc7\xa0","\xc7\xa1"},
{481,"\xc7\xa0","\xc7\xa1"},
{482,"\xc7\xa2","\xc7\xa3"},
{483,"\xc7\xa2","\xc7\xa3"},
{484,"\xc7\xa4","\xc7\xa5"},
{485,"\xc7\xa4","\xc7\xa5"},
{486,"\xc7\xa6","\xc7\xa7"},
{487,"\xc7\xa6","\xc7\xa7"},
{488,"\xc7\xa8","\xc7\xa9"},
{489,"\xc7\xa8","\xc7\xa9"},
{490,"\xc7\xaa","\xc7\xab"},
{491,"\xc7\xaa","\xc7\xab"},
{492,"\xc7\xac","\xc7\xad"},
{493,"\xc7\xac","\xc7\xad"},
{494,"\xc7\xae","\xc7\xaf"},
{495,"\xc7\xae","\xc7\xaf"},
{496,"\x4a\xcc\x8c","\xc7\xb0"},
{497,"\xc7\xb1","\xc7\xb3"},
{498,"\xc7\xb1","\xc7\xb3"},
{499,"\xc7\xb1","\xc7\xb3"},
{500,"\xc7\xb4","\xc7\xb5"},
{501,"\xc7\xb4","\xc7\xb5"},
{502,"\xc7\xb6","\xc6\x95"},
{503,"\xc7\xb7","\xc6\xbf"},
{504,"\xc7\xb8","\xc7\xb9"},
{505,"\xc7\xb8","\xc7\xb9"},
{506,"\xc7\xba","\xc7\xbb"},
{507,"\xc7\xba","\xc7\xbb"},
{508,"\xc7\xbc","\xc7\xbd"},
{509,"\xc7\xbc","\xc7\xbd"},
{510,"\xc7\xbe","\xc7\xbf"},
{511,"\xc7\xbe","\xc7\xbf"},
{512,"\xc8\x80","\xc8\x81"},
{513,"\xc8\x80","\xc8\x81"},
{514,"\xc8\x82","\xc8\x83"},
{515,"\xc8\x82","\xc8\x83"},
{516,"\xc8\x84","\xc8\x85"},
{517,"\xc8\x84","\xc8\x85"},
{518,"\xc8\x86","\xc8\x87"},
{519,"\xc8\x86","\xc8\x87"},
{520,"\xc8\x88","\xc8\x89"},
{521,"\xc8\x88","\xc8\x89"},
{522,"\xc8\x8a","\xc8\x8b"},
{523,"\xc8\x8a","\xc8\x8b"},
{524,"\xc8\x8c","\xc8\x8d"},
{525,"\xc8\x8c","\xc8\x8d"},
{526,"\xc8\x8e","\xc8\x8f"},
{527,"\xc8\x8e","\xc8\x8f"},
{528,"\xc8\x90","\xc8\x91"},
{529,"\xc8\x90","\xc8\x91"},
{530,"\xc8\x92","\xc8\x93"},
{531,"\xc8\x92","\xc8\x93"},
{532,"\xc8\x94","\xc8\x95"},
{533,"\xc8\x94","\xc8\x95"},
{534,"\xc8\x96","\xc8\x97"},
{535,"\xc8\x96","\xc8\x97"},
{536,"\xc8\x98","\xc8\x99"},
{537,"\xc8\x98","\xc8\x99"},
{538,"\xc8\x9a","\xc8\x9b"},
{539,"\xc8\x9a","\xc8\x9b"},
{540,"\xc8\x9c","\xc8\x9d"},
{541,"\xc8\x9c","\xc8\x9d"},
{542,"\xc8\x9e","\xc8\x9f"},
{543,"\xc8\x9e","\xc8\x9f"},
{544,"\xc8\xa0","\xc6\x9e"},
{546,"\xc8\xa2","\xc8\xa3"},
{547,"\xc8\xa2","\xc8\xa3"},
{548,"\xc8\xa4","\xc8\xa5"},
{549,"\xc8\xa4","\xc8\xa5"},
{550,"\xc8\xa6","\xc8\xa7"},
{551,"\xc8\xa6","\xc8\xa7"},
{552,"\xc8\xa8","\xc8\xa9"},
{553,"\xc8\xa8","\xc8\xa9"},
{554,"\xc8\xaa","\xc8\xab"},
{555,"\xc8\xaa","\xc8\xab"},
{556,"\xc8\xac","\xc8\xad"},
{557,"\xc8\xac","\xc8\xad"},
{558,"\xc8\xae","\xc8\xaf"},
{559,"\xc8\xae","\xc8\xaf"},
{560,"\xc8\xb0","\xc8\xb1"},
{561,"\xc8\xb0","\xc8\xb1"},
{562,"\xc8\xb2","\xc8\xb3"},
{563,"\xc8\xb2","\xc8\xb3"},
{570,"\xc8\xba","\xe2\xb1\xa5"},
{571,"\xc8\xbb","\xc8\xbc"},
{572,"\xc8\xbb","\xc8\xbc"},
{573,"\xc8\xbd","\xc6\x9a"},
{574,"\xc8\xbe","\xe2\xb1\xa6"},
{575,"\xe2\xb1\xbe","\xc8\xbf"},
{576,"\xe2\xb1\xbf","\xc9\x80"},
{577,"\xc9\x81","\xc9\x82"},
{578,"\xc9\x81","\xc9\x82"},
{579,"\xc9\x83","\xc6\x80"},
{580,"\xc9\x84","\xca\x89"},
{581,"\xc9\x85","\xca\x8c"},
{582,"\xc9\x86","\xc9\x87"},
{583,"\xc9\x86","\xc9\x87"},
{584,"\xc9\x88","\xc9\x89"},
{585,"\xc9\x88","\xc9\x89"},
{586,"\xc9\x8a","\xc9\x8b"},
{587,"\xc9\x8a","\xc9\x8b"},
{588,"\xc9\x8c","\xc9\x8d"},
{589,"\xc9\x8c","\xc9\x8d"},
{590,"\xc9\x8e","\xc9\x8f"},
{591,"\xc9\x8e","\xc9\x8f"},
{592,"\xe2\xb1\xaf","\xc9\x90"},
{593,"\xe2\xb1\xad","\xc9\x91"},
{594,"\xe2\xb1\xb0","\xc9\x92"},
{595,"\xc6\x81","\xc9\x93"},
{596,"\xc6\x86","\xc9\x94"},
{598,"\xc6\x89","\xc9\x96"},
{599,"\xc6\x8a","\xc9\x97"},
{601,"\xc6\x8f","\xc9\x99"},
{603,"\xc6\x90","\xc9\x9b"},
{604,"\xea\x9e\xab","\xc9\x9c"},
{608,"\xc6\x93","\xc9\xa0"},
{609,"\xea\x9e\xac","\xc9\xa1"},
{611,"\xc6\x94","\xc9\xa3"},
{612,"\xea\x9f\x8b","\xc9\xa4"},
{613,"\xea\x9e\x8d","\xc9\xa5"},
{614,"\xea\x9e\xaa","\xc9\xa6"},
{616,"\xc6\x97","\xc9\xa8"},
{617,"\xc6\x96","\xc9\xa9"},
{618,"\xea\x9e\xae","\xc9\xaa"},
{619,"\xe2\xb1\xa2","\xc9\xab"},
{620,"\xea\x9e\xad","\xc9\xac"},
{623,"\xc6\x9c","\xc9\xaf"},
{625,"\xe2\xb1\xae","\xc9\xb1"},
{626,"\xc6\x9d","\xc9\xb2"},
{629,"\xc6\x9f","\xc9\xb5"},
{631,"\xea\x9f\x9d","\xc9\xb7"},
{636,"\xea\x9f\xa2","\xc9\xbc"},
{637,"\xe2\xb1\xa4","\xc9\xbd"},
{640,"\xc6\xa6","\xca\x80"},
{642,"\xea\x9f\x85","\xca\x82"},
{643,"\xc6\xa9","\xca\x83"},
{647,"\xea\x9e\xb1","\xca\x87"},
{648,"\xc6\xae","\xca\x88"},
{649,"\xc9\x84","\xca\x89"},
{650,"\xc6\xb1","\xca\x8a"},
{651,"\xc6\xb2","\xca\x8b"},
{652,"\xc9\x85","\xca\x8c"},
{658,"\xc6\xb7","\xca\x92"},
{669,"\xea\x9e\xb2","\xca\x9d"},
{670,"\xea\x9e\xb0","\xca\x9e"},
{837,"\xce\x99","\xcd\x85"},
{880,"\xcd\xb0","\xcd\xb1"},
{881,"\xcd\xb0","\xcd\xb1"},
{882,"\xcd\xb2","\xcd\xb3"},
{883,"\xcd\xb2","\xcd\xb3"},
{886,"\xcd\xb6","\xcd\xb7"},
{887,"\xcd\xb6","\xcd\xb7"},
{891,"\xcf\xbd","\xcd\xbb"},
{892,"\xcf\xbe","\xcd\xbc"},
{893,"\xcf\xbf","\xcd\xbd"},
{895,"\xcd\xbf","\xcf\xb3"},
{902,"\xce\x86","\xce\xac"},
{904,"\xce\x88","\xce\xad"},
{905,"\xce\x89","\xce\xae"},
{906,"\xce\x8a","\xce\xaf"},
{908,"\xce\x8c","\xcf\x8c"},
{910,"\xce\x8e","\xcf\x8d"},
{911,"\xce\x8f","\xcf\x8e"},
{912,"\xce\x99\xcc\x88\xcc\x81","\xce\x90"},
{913,"\xce\x91","\xce\xb1"},
{914,"\xce\x92","\xce\xb2"},
{915,"\xce\x93","\xce\xb3"},
{916,"\xce\x94","\xce\xb4"},
{917,"\xce\x95","\xce\xb5"},
{918,"\xce\x96","\xce\xb6"},
{919,"\xce\x97","\xce\xb7"},
{920,"\xce\x98","\xce\xb8"},
{921,"\xce\x99","\xce\xb9"},
{922,"\xce\x9a","\xce\xba"},
{923,"\xce\x9b","\xce\xbb"},
{924,"\xce\x9c","\xce\xbc"},
{925,"\xce\x9d","\xce\xbd"},
{926,"\xce\x9e","\xce\xbe"},
{927,"\xce\x9f","\xce\xbf"},
{928,"\xce\xa0","\xcf\x80"},
{929,"\xce\xa1","\xcf\x81"},
{931,"\xce\xa3","\xcf\x83"},
{932,"\xce\xa4","\xcf\x84"},
{933,"\xce\xa5","\xcf\x85"},
{934,"\xce\xa6","\xcf\x86"},
{935,"\xce\xa7","\xcf\x87"},
{936,"\xce\xa8","\xcf\x88"},
{937,"\xce\xa9","\xcf\x89"},
{938,"\xce\xaa","\xcf\x8a"},
{939,"\xce\xab","\xcf\x8b"},
{940,"\xce\x86","\xce\xac"},
{941,"\xce\x88","\xce\xad"},
{942,"\xce\x89","\xce\xae"},
{943,"\xce\x8a","\xce\xaf"},
{944,"\xce\xa5\xcc\x88\xcc\x81","\xce\xb0"},
{945,"\xce\x91","\xce\xb1"},
{946,"\xce\x92","\xce\xb2"},
{947,"\xce\x93","\xce\xb3"},
{948,"\xce\x94","\xce\xb4"},
{949,"\xce\x95","\xce\xb5"},
{950,"\xce\x96","\xce\xb6"},
{951,"\xce\x97","\xce\xb7"},
{952,"\xce\x98","\xce\xb8"},
{953,"\xce\x99","\xce\xb9"},
{954,"\xce\x9a","\xce\xba"},
{955,"\xce\x9b","\xce\xbb"},
{956,"\xce\x9c","\xce\xbc"},
{957,"\xce\x9d","\xce\xbd"},
{958,"\xce\x9e","\xce\xbe"},
{959,"\xce\x9f","\xce\xbf"},
{960,"\xce\xa0","\xcf\x80"},
{961,"\xce\xa1","\xcf\x81"},
{962,"\xce\xa3","\xcf\x82"},
{963,"\xce\xa3","\xcf\x83"},
{964,"\xce\xa4","\xcf\x84"},
{965,"\xce\xa5","\xcf\x85"},
{966,"\xce\xa6","\xcf\x86"},
{967,"\xce\xa7","\xcf\x87"},
{968,"\xce\xa8","\xcf\x88"},
{969,"\xce\xa9","\xcf\x89"},
{970,"\xce\xaa","\xcf\x8a"},
{971,"\xce\xab","\xcf\x8b"},
{972,"\xce\x8c","\xcf\x8c"},
{973,"\xce\x8e","\xcf\x8d"},
{974,"\xce\x8f","\xcf\x8e"},
{975,"\xcf\x8f","\xcf\x97"},
{976,"\xce\x92","\xcf\x90"},
{977,"\xce\x98","\xcf\x91"},
{981,"\xce\xa6","\xcf\x95"},
{982,"\xce\xa0","\xcf\x96"},
{983,"\xcf\x8f","\xcf\x97"},
{984,"\xcf\x98","\xcf\x99"},
{985,"\xcf\x98","\xcf\x99"},
{986,"\xcf\x9a","\xcf\x9b"},
{987,"\xcf\x9a","\xcf\x9b"},
{988,"\xcf\x9c","\xcf\x9d"},
{989,"\xcf\x9c","\xcf\x9d"},
{990,"\xcf\x9e","\xcf\x9f"},
{991,"\xcf\x9e","\xcf\x9f"},
{992,"\xcf\xa0","\xcf\xa1"},
{993,"\xcf\xa0","\xcf\xa1"},
{994,"\xcf\xa2","\xcf\xa3"},
{995,"\xcf\xa2","\xcf\xa3"},
{996,"\xcf\xa4","\xcf\xa5"},
{997,"\xcf\xa4","\xcf\xa5"},
{998,"\xcf\xa6","\xcf\xa7"},
{999,"\xcf\xa6","\xcf\xa7"},
{1000,"\xcf\xa8","\xcf\xa9"},
{1001,"\xcf\xa8","\xcf\xa9"},
{1002,"\xcf\xaa","\xcf\xab"},
{1003,"\xcf\xaa","\xcf\xab"},
{1004,"\xcf\xac","\xcf\xad"},
{1005,"\xcf\xac","\xcf\xad"},
{1006,"\xcf\xae","\xcf\xaf"},
{1007,"\xcf\xae","\xcf\xaf"},
{1008,"\xce\x9a","\xcf\xb0"},
{1009,"\xce\xa1","\xcf\xb1"},
{1010,"\xcf\xb9","\xcf\xb2"},
{1011,"\xcd\xbf","\xcf\xb3"},
{1012,"\xcf\xb4","\xce\xb8"},
{1013,"\xce\x95","\xcf\xb5"},
{1015,"\xcf\xb7","\xcf\xb8"},
{1016,"\xcf\xb7","\xcf\xb8"},
{1017,"\xcf\xb9","\xcf\xb2"},
{1018,"\xcf\xba","\xcf\xbb"},
{1019,"\xcf\xba","\xcf\xbb"},
{1021,"\xcf\xbd","\xcd\xbb"},
{1022,"\xcf\xbe","\xcd\xbc"},
{1023,"\xcf\xbf","\xcd\xbd"},
{1024,"\xd0\x80","\xd1\x90"},
{1025,"\xd0\x81","\xd1\x91"},
{1026,"\xd0\x82","\xd1\x92"},
{1027,"\xd0\x83","\xd1\x93"},
{1028,"\xd0\x84","\xd1\x94"},
{1029,"\xd0\x85","\xd1\x95"},
{1030,"\xd0\x86","\xd1\x96"},
{1031,"\xd0\x87","\xd1\x97"},
{1032,"\xd0\x88","\xd1\x98"},
{1033,"\xd0\x89","\xd1\x99"},
{1034,"\xd0\x8a","\xd1\x9a"},
{1035,"\xd0\x8b","\xd1\x9b"},
{1036,"\xd0\x8c","\xd1\x9c"},
{1037,"\xd0\x8d","\xd1\x9d"},
{1038,"\xd0\x8e","\xd1\x9e"},
{1039,"\xd0\x8f","\xd1\x9f"},
{1040,"\xd0\x90","\xd0\xb0"},
{1041,"\xd0\x91","\xd0\xb1"},
{1042,"\xd0\x92","\xd0\xb2"},
{1043,"\xd0\x93","\xd0\xb3"},
{1044,"\xd0\x94","\xd0\xb4"},
{1045,"\xd0\x95","\xd0\xb5"},
{1046,"\xd0\x96","\xd0\xb6"},
{1047,"\xd0\x97","\xd0\xb7"},
{1048,"\xd0\x98","\xd0\xb8"},
{1049,"\xd0\x99","\xd0\xb9"},
{1050,"\xd0\x9a","\xd0\xba"},
{1051,"\xd0\x9b","\xd0\xbb"},
{1052,"\xd0\x9c","\xd0\xbc"},
{1053,"\xd0\x9d","\xd0\xbd"},
{1054,"\xd0\x9e","\xd0\xbe"},
{1055,"\xd0\x9f","\xd0\xbf"},
{1056,"\xd0\xa0","\xd1\x80"},
{1057,"\xd0\xa1","\xd1\x81"},
{1058,"\xd0\xa2","\xd1\x82"},
{1059,"\xd0\xa3","\xd1\x83"},
{1060,"\xd0\xa4","\xd1\x84"},
{1061,"\xd0\xa5","\xd1\x85"},
{1062,"\xd0\xa6","\xd1\x86"},
{1063,"\xd0\xa7","\xd1\x87"},
{1064,"\xd0\xa8","\xd1\x88"},
{1065,"\xd0\xa9","\xd1\x89"},
{1066,"\xd0\xaa","\xd1\x8a"},
{1067,"\xd0\xab","\xd1\x8b"},
{1068,"\xd0\xac","\xd1\x8c"},
{1069,"\xd0\xad","\xd1\x8d"},
{1070,"\xd0\xae","\xd1\x8e"},
{1071,"\xd0\xaf","\xd1\x8f"},
{1072,"\xd0\x90","\xd0\xb0"},
{1073,"\xd0\x91","\xd0\xb1"},
{1074,"\xd0\x92","\xd0\xb2"},
{1075,"\xd0\x93","\xd0\xb3"},
{1076,"\xd0\x94","\xd0\xb4"},
{1077,"\xd0\x95","\xd0\xb5"},
{1078,"\xd0\x96","\xd0\xb6"},
{1079,"\xd0\x97","\xd0\xb7"},
{1080,"\xd0\x98","\xd0\xb8"},
{1081,"\xd0\x99","\xd0\xb9"},
{1082,"\xd0\x9a","\xd0\xba"},
{1083,"\xd0\x9b","\xd0\xbb"},
{1084,"\xd0\x9c","\xd0\xbc"},
{1085,"\xd0\x9d","\xd0\xbd"},
{1086,"\xd0\x9e","\xd0\xbe"},
{1087,"\xd0\x9f","\xd0\xbf"},
{1088,"\xd0\xa0","\xd1\x80"},
{1089,"\xd0\xa1","\xd1\x81"},
{1090,"\xd0\xa2","\xd1\x82"},
{1091,"\xd0\xa3","\xd1\x83"},
{1092,"\xd0\xa4","\xd1\x84"},
{1093,"\xd0\xa5","\xd1\x85"},
{1094,"\xd0\xa6","\xd1\x86"},
{1095,"\xd0\xa7","\xd1\x87"},
{1096,"\xd0\xa8","\xd1\x88"},
{1097,"\xd0\xa9","\xd1\x89"},
{1098,"\xd0\xaa","\xd1\x8a"},
{1099,"\xd0\xab","\xd1\x8b"},
{1100,"\xd0\xac","\xd1\x8c"},
{1101,"\xd0\xad","\xd1\x8d"},
{1102,"\xd0\xae","\xd1\x8e"},
{1103,"\xd0\xaf","\xd1\x8f"},
{1104,"\xd0\x80","\xd1\x90"},
{1105,"\xd0\x81","\xd1\x91"},
{1106,"\xd0\x82","\xd1\x92"},
{1107,"\xd0\x83","\xd1\x93"},
{1108,"\xd0\x84","\xd1\x94"},
{1109,"\xd0\x85","\xd1\x95"},
{1110,"\xd0\x86","\xd1\x96"},
{1111,"\xd0\x87","\xd1\x97"},
{1112,"\xd0\x88","\xd1\x98"},
{1113,"\xd0\x89","\xd1\x99"},
{1114,"\xd0\x8a","\xd1\x9a"},
{1115,"\xd0\x8b","\xd1\x9b"},
{1116,"\xd0\x8c","\xd1\x9c"},
{1117,"\xd0\x8d","\xd1\x9d"},
{1118,"\xd0\x8e","\xd1\x9e"},
{1119,"\xd0\x8f","\xd1\x9f"},
{1120,"\xd1\xa0","\xd1\xa1"},
{1121,"\xd1\xa0","\xd1\xa1"},
{1122,"\xd1\xa2","\xd1\xa3"},
{1123,"\xd1\xa2","\xd1\xa3"},
{1124,"\xd1\xa4","\xd1\xa5"},
{1125,"\xd1\xa4","\xd1\xa5"},
{1126,"\xd1\xa6","\xd1\xa7"},
{1127,"\xd1\xa6","\xd1\xa7"},
{1128,"\xd1\xa8","\xd1\xa9"},
{1129,"\xd1\xa8","\xd1\xa9"},
{1130,"\xd1\xaa","\xd1\xab"},
{1131,"\xd1\xaa","\xd1\xab"},
{1132,"\xd1\xac","\xd1\xad"},
{1133,"\xd1\xac","\xd1\xad"},
{1134,"\xd1\xae","\xd1\xaf"},
{1135,"\xd1\xae","\xd1\xaf"},
{1136,"\xd1\xb0","\xd1\xb1"},
{1137,"\xd1\xb0","\xd1\xb1"},
{1138,"\xd1\xb2","\xd1\xb3"},
{1139,"\xd1\xb2","\xd1\xb3"},
{1140,"\xd1\xb4","\xd1\xb5"},
{1141,"\xd1\xb4","\xd1\xb5"},
{1142,"\xd1\xb6","\xd1\xb7"},
{1143,"\xd1\xb6","\xd1\xb7"},
{1144,"\xd1\xb8","\xd1\xb9"},
{1145,"\xd1\xb8","\xd1\xb9"},
{1146,"\xd1\xba","\xd1\xbb"},
{1147,"\xd1\xba","\xd1\xbb"},
{1148,"\xd1\xbc","\xd1\xbd"},
{1149,"\xd1\xbc","\xd1\xbd"},
{1150,"\xd1\xbe","\xd1\xbf"},
{1151,"\xd1\xbe","\xd1\xbf"},
{1152,"\xd2\x80","\xd2\x81"},
{1153,"\xd2\x80","\xd2\x81"},
{1162,"\xd2\x8a","\xd2\x8b"},
{1163,"\xd2\x8a","\xd2\x8b"},
{1164,"\xd2\x8c","\xd2\x8d"},
{1165,"\xd2\x8c","\xd2\x8d"},
{1166,"\xd2\x8e","\xd2\x8f"},
{1167,"\xd2\x8e","\xd2\x8f"},
{1168,"\xd2\x90","\xd2\x91"},
{1169,"\xd2\x90","\xd2\x91"},
{1170,"\xd2\x92","\xd2\x93"},
{1171,"\xd2\x92","\xd2\x93"},
{1172,"\xd2\x94","\xd2\x95"},
{1173,"\xd2\x94","\xd2\x95"},
{1174,"\xd2\x96","\xd2\x97"},
{1175,"\xd2\x96","\xd2\x97"},
{1176,"\xd2\x98","\xd2\x99"},
{1177,"\xd2\x98","\xd2\x99"},
{1178,"\xd2\x9a","\xd2\x9b"},
{1179,"\xd2\x9a","\xd2\x9b"},
{1180,"\xd2\x9c","\xd2\x9d"},
{1181,"\xd2\x9c","\xd2\x9d"},
{1182,"\xd2\x9e","\xd2\x9f"},
{1183,"\xd2\x9e","\xd2\x9f"},
{1184,"\xd2\xa0","\xd2\xa1"},
{1185,"\xd2\xa0","\xd2\xa1"},
{1186,"\xd2\xa2","\xd2\xa3"},
{1187,"\xd2\xa2","\xd2\xa3"},
{1188,"\xd2\xa4","\xd2\xa5"},
{1189,"\xd2\xa4","\xd2\xa5"},
{1190,"\xd2\xa6","\xd2\xa7"},
{1191,"\xd2\xa6","\xd2\xa7"},
{1192,"\xd2\xa8","\xd2\xa9"},
{1193,"\xd2\xa8","\xd2\xa9"},
{1194,"\xd2\xaa","\xd2\xab"},
{1195,"\xd2\xaa","\xd2\xab"},
{1196,"\xd2\xac","\xd2\xad"},
{1197,"\xd2\xac","\xd2\xad"},
{1198,"\xd2\xae","\xd2\xaf"},
{1199,"\xd2\xae","\xd2\xaf"},
{1200,"\xd2\xb0","\xd2\xb1"},
{1201,"\xd2\xb0","\xd2\xb1"},
{1202,"\xd2\xb2","\xd2\xb3"},
{1203,"\xd2\xb2","\xd2\xb3"},
{1204,"\xd2\xb4","\xd2\xb5"},
{1205,"\xd2\xb4","\xd2\xb5"},
{1206,"\xd2\xb6","\xd2\xb7"},
{1207,"\xd2\xb6","\xd2\xb7"},
{1208,"\xd2\xb8","\xd2\xb9"},
{1209,"\xd2\xb8","\xd2\xb9"},
{1210,"\xd2\xba","\xd2\xbb"},
{1211,"\xd2\xba","\xd2\xbb"},
{1212,"\xd2\xbc","\xd2\xbd"},
{1213,"\xd2\xbc","\xd2\xbd"},
{1214,"\xd2\xbe","\xd2\xbf"},
{1215,"\xd2\xbe","\xd2\xbf"},
{1216,"\xd3\x80","\xd3\x8f"},
{1217,"\xd3\x81","\xd3\x82"},
{1218,"\xd3\x81","\xd3\x82"},
{1219,"\xd3\x83","\xd3\x84"},
{1220,"\xd3\x83","\xd3\x84"},
{1221,"\xd3\x85","\xd3\x86"},
{1222,"\xd3\x85","\xd3\x86"},
{1223,"\xd3\x87","\xd3\x88"},
{1224,"\xd3\x87","\xd3\x88"},
{1225,"\xd3\x89","\xd3\x8a"},
{1226,"\xd3\x89","\xd3\x8a"},
{1227,"\xd3\x8b","\xd3\x8c"},
{1228,"\xd3\x8b","\xd3\x8c"},
{1229,"\xd3\x8d","\xd3\x8e"},
{1230,"\xd3\x8d","\xd3\x8e"},
{1231,"\xd3\x80","\xd3\x8f"},
{1232,"\xd3\x90","\xd3\x91"},
{1233,"\xd3\x90","\xd3\x91"},
{1234,"\xd3\x92","\xd3\x93"},
{1235,"\xd3\x92","\xd3\x93"},
{1236,"\xd3\x94","\xd3\x95"},
{1237,"\xd3\x94","\xd3\x95"},
{1238,"\xd3\x96","\xd3\x97"},
{1239,"\xd3\x96","\xd3\x97"},
{1240,"\xd3\x98","\xd3\x99"},
{1241,"\xd3\x98","\xd3\x99"},
{1242,"\xd3\x9a","\xd3\x9b"},
{1243,"\xd3\x9a","\xd3\x9b"},
{1244,"\xd3\x9c","\xd3\x9d"},
{1245,"\xd3\x9c","\xd3\x9d"},
{1246,"\xd3\x9e","\xd3\x9f"},
{1247,"\xd3\x9e","\xd3\x9f"},
{1248,"\xd3\xa0","\xd3\xa1"},
{1249,"\xd3\xa0","\xd3\xa1"},
{1250,"\xd3\xa2","\xd3\xa3"},
{1251,"\xd3\xa2","\xd3\xa3"},
{1252,"\xd3\xa4","\xd3\xa5"},
{1253,"\xd3\xa4","\xd3\xa5"},
{1254,"\xd3\xa6","\xd3\xa7"},
{1255,"\xd3\xa6","\xd3\xa7"},
{1256,"\xd3\xa8","\xd3\xa9"},
{1257,"\xd3\xa8","\xd3\xa9"},
{1258,"\xd3\xaa","\xd3\xab"},
{1259,"\xd3\xaa","\xd3\xab"},
{1260,"\xd3\xac","\xd3\xad"},
{1261,"\xd3\xac","\xd3\xad"},
{1262,"\xd3\xae","\xd3\xaf"},
{1263,"\xd3\xae","\xd3\xaf"},
{1264,"\xd3\xb0","\xd3\xb1"},
{1265,"\xd3\xb0","\xd3\xb1"},
{1266,"\xd3\xb2","\xd3\xb3"},
{1267,"\xd3\xb2","\xd3\xb3"},
{1268,"\xd3\xb4","\xd3\xb5"},
{1269,"\xd3\xb4","\xd3\xb5"},
{1270,"\xd3\xb6","\xd3\xb7"},
{1271,"\xd3\xb6","\xd3\xb7"},
{1272,"\xd3\xb8","\xd3\xb9"},
{1273,"\xd3\xb8","\xd3\xb9"},
{1274,"\xd3\xba","\xd3\xbb"},
{1275,"\xd3\xba","\xd3\xbb"},
{1276,"\xd3\xbc","\xd3\xbd"},
{1277,"\xd3\xbc","\xd3\xbd"},
{1278,"\xd3\xbe","\xd3\xbf"},
{1279,"\xd3\xbe","\xd3\xbf"},
{1280,"\xd4\x80","\xd4\x81"},
{1281,"\xd4\x80","\xd4\x81"},
{1282,"\xd4\x82","\xd4\x83"},
{1283,"\xd4\x82","\xd4\x83"},
{1284,"\xd4\x84","\xd4\x85"},
{1285,"\xd4\x84","\xd4\x85"},
{1286,"\xd4\x86","\xd4\x87"},
{1287,"\xd4\x86","\xd4\x87"},
{1288,"\xd4\x88","\xd4\x89"},
{1289,"\xd4\x88","\xd4\x89"},
{1290,"\xd4\x8a","\xd4\x8b"},
{1291,"\xd4\x8a","\xd4\x8b"},
{1292,"\xd4\x8c","\xd4\x8d"},
{1293,"\xd4\x8c","\xd4\x8d"},
{1294,"\xd4\x8e","\xd4\x8f"},
{1295,"\xd4\x8e","\xd4\x8f"},
{1296,"\xd4\x90","\xd4\x91"},
{1297,"\xd4\x90","\xd4\x91"},
{1298,"\xd4\x92","\xd4\x93"},
{1299,"\xd4\x92","\xd4\x93"},
{1300,"\xd4\x94","\xd4\x95"},
{1301,"\xd4\x94","\xd4\x95"},
{1302,"\xd4\x96","\xd4\x97"},
{1303,"\xd4\x96","\xd4\x97"},
{1304,"\xd4\x98","\xd4\x99"},
{1305,"\xd4\x98","\xd4\x99"},
{1306,"\xd4\x9a","\xd4\x9b"},
{1307,"\xd4\x9a","\xd4\x9b"},
{1308,"\xd4\x9c","\xd4\x9d"},
{1309,"\xd4\x9c","\xd4\x9d"},
{1310,"\xd4\x9e","\xd4\x9f"},
{1311,"\xd4\x9e","\xd4\x9f"},
{1312,"\xd4\xa0","\xd4\xa1"},
{1313,"\xd4\xa0","\xd4\xa1"},
{1314,"\xd4\xa2","\xd4\xa3"},
{1315,"\xd4\xa2","\xd4\xa3"},
{1316,"\xd4\xa4","\xd4\xa5"},
{1317,"\xd4\xa4","\xd4\xa5"},
{1318,"\xd4\xa6","\xd4\xa7"},
{1319,"\xd4\xa6","\xd4\xa7"},
{1320,"\xd4\xa8","\xd4\xa9"},
{1321,"\xd4\xa8","\xd4\xa9"},
{1322,"\xd4\xaa","\xd4\xab"},
{1323,"\xd4\xaa","\xd4\xab"},
{1324,"\xd4\xac","\xd4\xad"},
{1325,"\xd4\xac","\xd4\xad"},
{1326,"\xd4\xae","\xd4\xaf"},
{1327,"\xd4\xae","\xd4\xaf"},
{1329,"\xd4\xb1","\xd5\xa1"},
{1330,"\xd4\xb2","\xd5\xa2"},
{1331,"\xd4\xb3","\xd5\xa3"},
{1332,"\xd4\xb4","\xd5\xa4"},
{1333,"\xd4\xb5","\xd5\xa5"},
{1334,"\xd4\xb6","\xd5\xa6"},
{1335,"\xd4\xb7","\xd5\xa7"},
{1336,"\xd4\xb8","\xd5\xa8"},
{1337,"\xd4\xb9","\xd5\xa9"},
{1338,"\xd4\xba","\xd5\xaa"},
{1339,"\xd4\xbb","\xd5\xab"},
{1340,"\xd4\xbc","\xd5\xac"},
{1341,"\xd4\xbd","\xd5\xad"},
{1342,"\xd4\xbe","\xd5\xae"},
{1343,"\xd4\xbf","\xd5\xaf"},
{1344,"\xd5\x80","\xd5\xb0"},
{1345,"\xd5\x81","\xd5\xb1"},
{1346,"\xd5\x82","\xd5\xb2"},
{1347,"\xd5\x83","\xd5\xb3"},
{1348,"\xd5\x84","\xd5\xb4"},
{1349,"\xd5\x85","\xd5\xb5"},
{1350,"\xd5\x86","\xd5\xb6"},
{1351,"\xd5\x87","\xd5\xb7"},
{1352,"\xd5\x88","\xd5\xb8"},
{1353,"\xd5\x89","\xd5\xb9"},
{1354,"\xd5\x8a","\xd5\xba"},
{1355,"\xd5\x8b","\xd5\xbb"},
{1356,"\xd5\x8c","\xd5\xbc"},
{1357,"\xd5\x8d","\xd5\xbd"},
{1358,"\xd5\x8e","\xd5\xbe"},
{1359,"\xd5\x8f","\xd5\xbf"},
{1360,"\xd5\x90","\xd6\x80"},
{1361,"\xd5\x91","\xd6\x81"},
{1362,"\xd5\x92","\xd6\x82"},
{1363,"\xd5\x93","\xd6\x83"},
{1364,"\xd5\x94","\xd6\x84"},
{1365,"\xd5\x95","\xd6\x85"},
{1366,"\xd5\x96","\xd6\x86"},
{1377,"\xd4\xb1","\xd5\xa1"},
{1378,"\xd4\xb2","\xd5\xa2"},
{1379,"\xd4\xb3","\xd5\xa3"},
{1380,"\xd4\xb4","\xd5\xa4"},
{1381,"\xd4\xb5","\xd5\xa5"},
{1382,"\xd4\xb6","\xd5\xa6"},
{1383,"\xd4\xb7","\xd5\xa7"},
{1384,"\xd4\xb8","\xd5\xa8"},
{1385,"\xd4\xb9","\xd5\xa9"},
{1386,"\xd4\xba","\xd5\xaa"},
{1387,"\xd4\xbb","\xd5\xab"},
{1388,"\xd4\xbc","\xd5\xac"},
{1389,"\xd4\xbd","\xd5\xad"},
{1390,"\xd4\xbe","\xd5\xae"},
{1391,"\xd4\xbf","\xd5\xaf"},
{1392,"\xd5\x80","\xd5\xb0"},
{1393,"\xd5\x81","\xd5\xb1"},
{1394,"\xd5\x82","\xd5\xb2"},
{1395,"\xd5\x83","\xd5\xb3"},
{1396,"\xd5\x84","\xd5\xb4"},
{1397,"\xd5\x85","\xd5\xb5"},
{1398,"\xd5\x86","\xd5\xb6"},
{1399,"\xd5\x87","\xd5\xb7"},
{1400,"\xd5\x88","\xd5\xb8"},
{1401,"\xd5\x89","\xd5\xb9"},
{1402,"\xd5\x8a","\xd5\xba"},
{1403,"\xd5\x8b","\xd5\xbb"},
{1404,"\xd5\x8c","\xd5\xbc"},
{1405,"\xd5\x8d","\xd5\xbd"},
{1406,"\xd5\x8e","\xd5\xbe"},
{1407,"\xd5\x8f","\xd5\xbf"},
{1408,"\xd5\x90","\xd6\x80"},
{1409,"\xd5\x91","\xd6\x81"},
{1410,"\xd5\x92","\xd6\x82"},
{1411,"\xd5\x93","\xd6\x83"},
{1412,"\xd5\x94","\xd6\x84"},
{1413,"\xd5\x95","\xd6\x85"},
{1414,"\xd5\x96","\xd6\x86"},
{1415,"\xd4\xb5\xd5\x92","\xd6\x87"},
{4256,"\xe1\x82\xa0","\xe2\xb4\x80"},
{4257,"\xe1\x82\xa1","\xe2\xb4\x81"},
{4258,"\xe1\x82\xa2","\xe2\xb4\x82"},
{4259,"\xe1\x82\xa3","\xe2\xb4\x83"},
{4260,"\xe1\x82\xa4","\xe2\xb4\x84"},
{4261,"\xe1\x82\xa5","\xe2\xb4\x85"},
{4262,"\xe1\x82\xa6","\xe2\xb4\x86"},
{4263,"\xe1\x82\xa7","\xe2\xb4\x87"},
{4264,"\xe1\x82\xa8","\xe2\xb4\x88"},
{4265,"\xe1\x82\xa9","\xe2\xb4\x89"},
{4266,"\xe1\x82\xaa","\xe2\xb4\x8a"},
{4267,"\xe1\x82\xab","\xe2\xb4\x8b"},
{4268,"\xe1\x82\xac","\xe2\xb4\x8c"},
{4269,"\xe1\x82\xad","\xe2\xb4\x8d"},
{4270,"\xe1\x82\xae","\xe2\xb4\x8e"},
{4271,"\xe1\x82\xaf","\xe2\xb4\x8f"},
{4272,"\xe1\x82\xb0","\xe2\xb4\x90"},
{4273,"\xe1\x82\xb1","\xe2\xb4\x91"},
{4274,"\xe1\x82\xb2","\xe2\xb4\x92"},
{4275,"\xe1\x82\xb3","\xe2\xb4\x93"},
{4276,"\xe1\x82\xb4","\xe2\xb4\x94"},
{4277,"\xe1\x82\xb5","\xe2\xb4\x95"},
{4278,"\xe1\x82\xb6","\xe2\xb4\x96"},
{4279,"\xe1\x82\xb7","\xe2\xb4\x97"},
{4280,"\xe1\x82\xb8","\xe2\xb4\x98"},
{4281,"\xe1\x82\xb9","\xe2\xb4\x99"},
{4282,"\xe1\x82\xba","\xe2\xb4\x9a"},
{4283,"\xe1\x82\xbb","\xe2\xb4\x9b"},
{4284,"\xe1\x82\xbc","\xe2\xb4\x9c"},
{4285,"\xe1\x82\xbd","\xe2\xb4\x9d"},
{4286,"\xe1\x82\xbe","\xe2\xb4\x9e"},
{4287,"\xe1\x82\xbf","\xe2\xb4\x9f"},
{4288,"\xe1\x83\x80","\xe2\xb4\xa0"},
{4289,"\xe1\x83\x81","\xe2\xb4\xa1"},
{4290,"\xe1\x83\x82","\xe2\xb4\xa2"},
{4291,"\xe1\x83\x83","\xe2\xb4\xa3"},
{4292,"\xe1\x83\x84","\xe2\xb4\xa4"},
{4293,"\xe1\x83\x85","\xe2\xb4\xa5"},
{4295,"\xe1\x83\x87","\xe2\xb4\xa7"},
{4301,"\xe1\x83\x8d","\xe2\xb4\xad"},
{4304,"\xe1\xb2\x90","\xe1\x83\x90"},
{4305,"\xe1\xb2\x91","\xe1\x83\x91"},
{4306,"\xe1\xb2\x92","\xe1\x83\x92"},
{4307,"\xe1\xb2\x93","\xe1\x83\x93"},
{4308,"\xe1\xb2\x94","\xe1\x83\x94"},
{4309,"\xe1\xb2\x95","\xe1\x83\x95"},
{4310,"\xe1\xb2\x96","\xe1\x83\x96"},
{4311,"\xe1\xb2\x97","\xe1\x83\x97"},
{4312,"\xe1\xb2\x98","\xe1\x83\x98"},
{4313,"\xe1\xb2\x99","\xe1\x83\x99"},
{4314,"\xe1\xb2\x9a","\xe1\x83\x9a"},
{4315,"\xe1\xb2\x9b","\xe1\x83\x9b"},
{4316,"\xe1\xb2\x9c","\xe1\x83\x9c"},
{4317,"\xe1\xb2\x9d","\xe1\x83\x9d"},
{4318,"\xe1\xb2\x9e","\xe1\x83\x9e"},
{4319,"\xe1\xb2\x9f","\xe1\x83\x9f"},
{4320,"\xe1\xb2\xa0","\xe1\x83\xa0"},
{4321,"\xe1\xb2\xa1","\xe1\x83\xa1"},
{4322,"\xe1\xb2\xa2","\xe1\x83\xa2"},
{4323,"\xe1\xb2\xa3","\xe1\x83\xa3"},
{4324,"\xe1\xb2\xa4","\xe1\x83\xa4"},
{4325,"\xe1\xb2\xa5","\xe1\x83\xa5"},
{4326,"\xe1\xb2\xa6","\xe1\x83\xa6"},
{4327,"\xe1\xb2\xa7","\xe1\x83\xa7"},
{4328,"\xe1\xb2\xa8","\xe1\x83\xa8"},
{4329,"\xe1\xb2\xa9","\xe1\x83\xa9"},
{4330,"\xe1\xb2\xaa","\xe1\x83\xaa"},
{4331,"\xe1\xb2\xab","\xe1\x83\xab"},
{4332,"\xe1\xb2\xac","\xe1\x83\xac"},
{4333,"\xe1\xb2\xad","\xe1\x83\xad"},
{4334,"\xe1\xb2\xae","\xe1\x83\xae"},
{4335,"\xe1\xb2\xaf","\xe1\x83\xaf"},
{4336,"\xe1\xb2\xb0","\xe1\x83\xb0"},
{4337,"\xe1\xb2\xb1","\xe1\x83\xb1"},
{4338,"\xe1\xb2\xb2","\xe1\x83\xb2"},
{4339,"\xe1\xb2\xb3","\xe1\x83\xb3"},
{4340,"\xe1\xb2\xb4","\xe1\x83\xb4"},
{4341,"\xe1\xb2\xb5","\xe1\x83\xb5"},
{4342,"\xe1\xb2\xb6","\xe1\x83\xb6"},
{4343,"\xe1\xb2\xb7","\xe1\x83\xb7"},
{4344,"\xe1\xb2\xb8","\xe1\x83\xb8"},
{4345,"\xe1\xb2\xb9","\xe1\x83\xb9"},
{4346,"\xe1\xb2\xba","\xe1\x83\xba"},
{4349,"\xe1\xb2\xbd","\xe1\x83\xbd"},
{4350,"\xe1\xb2\xbe","\xe1\x83\xbe"},
{4351,"\xe1\xb2\xbf","\xe1\x83\xbf"},
{5024,"\xe1\x8e\xa0","\xea\xad\xb0"},
{5025,"\xe1\x8e\xa1","\xea\xad\xb1"},
{5026,"\xe1\x8e\xa2","\xea\xad\xb2"},
{5027,"\xe1\x8e\xa3","\xea\xad\xb3"},
{5028,"\xe1\x8e\xa4","\xea\xad\xb4"},
{5029,"\xe1\x8e\xa5","\xea\xad\xb5"},
{5030,"\xe1\x8e\xa6","\xea\xad\xb6"},
{5031,"\xe1\x8e\xa7","\xea\xad\xb7"},
{5032,"\xe1\x8e\xa8","\xea\xad\xb8"},
{5033,"\xe1\x8e\xa9","\xea\xad\xb9"},
{5034,"\xe1\x8e\xaa","\xea\xad\xba"},
{5035,"\xe1\x8e\xab","\xea\xad\xbb"},
{5036,"\xe1\x8e\xac","\xea\xad\xbc"},
{5037,"\xe1\x8e\xad","\xea\xad\xbd"},
{5038,"\xe1\x8e\xae","\xea\xad\xbe"},
{5039,"\xe1\x8e\xaf","\xea\xad\xbf"},
{5040,"\xe1\x8e\xb0","\xea\xae\x80"},
{5041,"\xe1\x8e\xb1","\xea\xae\x81"},
{5042,"\xe1\x8e\xb2","\xea\xae\x82"},
{5043,"\xe1\x8e\xb3","\xea\xae\x83"},
{5044,"\xe1\x8e\xb4","\xea\xae\x84"},
{5045,"\xe1\x8e\xb5","\xea\xae\x85"},
{5046,"\xe1\x8e\xb6","\xea\xae\x86"},
{5047,"\xe1\x8e\xb7","\xea\xae\x87"},
{5048,"\xe1\x8e\xb8","\xea\xae\x88"},
{5049,"\xe1\x8e\xb9","\xea\xae\x89"},
{5050,"\xe1\x8e\xba","\xea\xae\x8a"},
{5051,"\xe1\x8e\xbb","\xea\xae\x8b"},
{5052,"\xe1\x8e\xbc","\xea\xae\x8c"},
{5053,"\xe1\x8e\xbd","\xea\xae\x8d"},
{5054,"\xe1\x8e\xbe","\xea\xae\x8e"},
{5055,"\xe1\x8e\xbf","\xea\xae\x8f"},
{5056,"\xe1\x8f\x80","\xea\xae\x90"},
{5057,"\xe1\x8f\x81","\xea\xae\x91"},
{5058,"\xe1\x8f\x82","\xea\xae\x92"},
{5059,"\xe1\x8f\x83","\xea\xae\x93"},
{5060,"\xe1\x8f\x84","\xea\xae\x94"},
{5061,"\xe1\x8f\x85","\xea\xae\x95"},
{5062,"\xe1\x8f\x86","\xea\xae\x96"},
{5063,"\xe1\x8f\x87","\xea\xae\x97"},
{5064,"\xe1\x8f\x88","\xea\xae\x98"},
{5065,"\xe1\x8f\x89","\xea\xae\x99"},
{5066,"\xe1\x8f\x8a","\xea\xae\x9a"},
{5067,"\xe1\x8f\x8b","\xea\xae\x9b"},
{5068,"\xe1\x8f\x8c","\xea\xae\x9c"},
{5069,"\xe1\x8f\x8d","\xea\xae\x9d"},
{5070,"\xe1\x8f\x8e","\xea\xae\x9e"},
{5071,"\xe1\x8f\x8f","\xea\xae\x9f"},
{5072,"\xe1\x8f\x90","\xea\xae\xa0"},
{5073,"\xe1\x8f\x91","\xea\xae\xa1"},
{5074,"\xe1\x8f\x92","\xea\xae\xa2"},
{5075,"\xe1\x8f\x93","\xea\xae\xa3"},
{5076,"\xe1\x8f\x94","\xea\xae\xa4"},
{5077,"\xe1\x8f\x95","\xea\xae\xa5"},
{5078,"\xe1\x8f\x96","\xea\xae\xa6"},
{5079,"\xe1\x8f\x97","\xea\xae\xa7"},
{5080,"\xe1\x8f\x98","\xea\xae\xa8"},
{5081,"\xe1\x8f\x99","\xea\xae\xa9"},
{5082,"\xe1\x8f\x9a","\xea\xae\xaa"},
{5083,"\xe1\x8f\x9b","\xea\xae\xab"},
{5084,"\xe1\x8f\x9c","\xea\xae\xac"},
{5085,"\xe1\x8f\x9d","\xea\xae\xad"},
{5086,"\xe1\x8f\x9e","\xea\xae\xae"},
{5087,"\xe1\x8f\x9f","\xea\xae\xaf"},
{5088,"\xe1\x8f\xa0","\xea\xae\xb0"},
{5089,"\xe1\x8f\xa1","\xea\xae\xb1"},
{5090,"\xe1\x8f\xa2","\xea\xae\xb2"},
{5091,"\xe1\x8f\xa3","\xea\xae\xb3"},
{5092,"\xe1\x8f\xa4","\xea\xae\xb4"},
{5093,"\xe1\x8f\xa5","\xea\xae\xb5"},
{5094,"\xe1\x8f\xa6","\xea\xae\xb6"},
{5095,"\xe1\x8f\xa7","\xea\xae\xb7"},
{5096,"\xe1\x8f\xa8","\xea\xae\xb8"},
{5097,"\xe1\x8f\xa9","\xea\xae\xb9"},
{5098,"\xe1\x8f\xaa","\xea\xae\xba"},
{5099,"\xe1\x8f\xab","\xea\xae\xbb"},
{5100,"\xe1\x8f\xac","\xea\xae\xbc"},
{5101,"\xe1\x8f\xad","\xea\xae\xbd"},
{5102,"\xe1\x8f\xae","\xea\xae\xbe"},
{5103,"\xe1\x8f\xaf","\xea\xae\xbf"},
{5104,"\xe1\x8f\xb0","\xe1\x8f\xb8"},
{5105,"\xe1\x8f\xb1","\xe1\x8f\xb9"},
{5106,"\xe1\x8f\xb2","\xe1\x8f\xba"},
{5107,"\xe1\x8f\xb3","\xe1\x8f\xbb"},
{5108,"\xe1\x8f\xb4","\xe1\x8f\xbc"},
{5109,"\xe1\x8f\xb5","\xe1\x8f\xbd"},
{5112,"\xe1\x8f\xb0","\xe1\x8f\xb8"},
{5113,"\xe1\x8f\xb1","\xe1\x8f\xb9"},
{5114,"\xe1\x8f\xb2","\xe1\x8f\xba"},
{5115,"\xe1\x8f\xb3","\xe1\x8f\xbb"},
{5116,"\xe1\x8f\xb4","\xe1\x8f\xbc"},
{5117,"\xe1\x8f\xb5","\xe1\x8f\xbd"},
{7296,"\xd0\x92","\xe1\xb2\x80"},
{7297,"\xd0\x94","\xe1\xb2\x81"},
{7298,"\xd0\x9e","\xe1\xb2\x82"},
{7299,"\xd0\xa1","\xe1\xb2\x83"},
{7300,"\xd0\xa2","\xe1\xb2\x84"},
{7301,"\xd0\xa2","\xe1\xb2\x85"},
{7302,"\xd0\xaa","\xe1\xb2\x86"},
{7303,"\xd1\xa2","\xe1\xb2\x87"},
{7304,"\xea\x99\x8a","\xe1\xb2\x88"},
{7305,"\xe1\xb2\x89","\xe1\xb2\x8a"},
{7306,"\xe1\xb2\x89","\xe1\xb2\x8a"},
{7312,"\xe1\xb2\x90","\xe1\x83\x90"},
{7313,"\xe1\xb2\x91","\xe1\x83\x91"},
{7314,"\xe1\xb2\x92","\xe1\x83\x92"},
{7315,"\xe1\xb2\x93","\xe1\x83\x93"},
{7316,"\xe1\xb2\x94","\xe1\x83\x94"},
{7317,"\xe1\xb2\x95","\xe1\x83\x95"},
{7318,"\xe1\xb2\x96","\xe1\x83\x96"},
{7319,"\xe1\xb2\x97","\xe1\x83\x97"},
{7320,"\xe1\xb2\x98","\xe1\x83\x98"},
{7321,"\xe1\xb2\x99","\xe1\x83\x99"},
{7322,"\xe1\xb2\x9a","\xe1\x83\x9a"},
{7323,"\xe1\xb2\x9b","\xe1\x83\x9b"},
{7324,"\xe1\xb2\x9c","\xe1\x83\x9c"},
{7325,"\xe1\xb2\x9d","\xe1\x83\x9d"},
{7326,"\xe1\xb2\x9e","\xe1\x83\x9e"},
{7327,"\xe1\xb2\x9f","\xe1\x83\x9f"},
{7328,"\xe1\xb2\xa0","\xe1\x83\xa0"},
{7329,"\xe1\xb2\xa1","\xe1\x83\xa1"},
{7330,"\xe1\xb2\xa2","\xe1\x83\xa2"},
{7331,"\xe1\xb2\xa3","\xe1\x83\xa3"},
{7332,"\xe1\xb2\xa4","\xe1\x83\xa4"},
{7333,"\xe1\xb2\xa5","\xe1\x83\xa5"},
{7334,"\xe1\xb2\xa6","\xe1\x83\xa6"},
{7335,"\xe1\xb2\xa7","\xe1\x83\xa7"},
{7336,"\xe1\xb2\xa8","\xe1\x83\xa8"},
{7337,"\xe1\xb2\xa9","\xe1\x83\xa9"},
{7338,"\xe1\xb2\xaa","\xe1\x83\xaa"},
{7339,"\xe1\xb2\xab","\xe1\x83\xab"},
{7340,"\xe1\xb2\xac","\xe1\x83\xac"},
{7341,"\xe1\xb2\xad","\xe1\x83\xad"},
{7342,"\xe1\xb2\xae","\xe1\x83\xae"},
{7343,"\xe1\xb2\xaf","\xe1\x83\xaf"},
{7344,"\xe1\xb2\xb0","\xe1\x83\xb0"},
{7345,"\xe1\xb2\xb1","\xe1\x83\xb1"},
{7346,"\xe1\xb2\xb2","\xe1\x83\xb2"},
{7347,"\xe1\xb2\xb3","\xe1\x83\xb3"},
{7348,"\xe1\xb2\xb4","\xe1\x83\xb4"},
{7349,"\xe1\xb2\xb5","\xe1\x83\xb5"},
{7350,"\xe1\xb2\xb6","\xe1\x83\xb6"},
{7351,"\xe1\xb2\xb7","\xe1\x83\xb7"},
{7352,"\xe1\xb2\xb8","\xe1\x83\xb8"},
{7353,"\xe1\xb2\xb9","\xe1\x83\xb9"},
{7354,"\xe1\xb2\xba","\xe1\x83\xba"},
{7357,"\xe1\xb2\xbd","\xe1\x83\xbd"},
{7358,"\xe1\xb2\xbe","\xe1\x83\xbe"},
{7359,"\xe1\xb2\xbf","\xe1\x83\xbf"},
{7545,"\xea\x9d\xbd","\xe1\xb5\xb9"},
{7549,"\xe2\xb1\xa3","\xe1\xb5\xbd"},
{7566,"\xea\x9f\x86","\xe1\xb6\x8e"},
{7680,"\xe1\xb8\x80","\xe1\xb8\x81"},
{7681,"\xe1\xb8\x80","\xe1\xb8\x81"},
{7682,"\xe1\xb8\x82","\xe1\xb8\x83"},
{7683,"\xe1\xb8\x82","\xe1\xb8\x83"},
{7684,"\xe1\xb8\x84","\xe1\xb8\x85"},
{7685,"\xe1\xb8\x84","\xe1\xb8\x85"},
{7686,"\xe1\xb8\x86","\xe1\xb8\x87"},
{7687,"\xe1\xb8\x86","\xe1\xb8\x87"},
{7688,"\xe1\xb8\x88","\xe1\xb8\x89"},
{7689,"\xe1\xb8\x88","\xe1\xb8\x89"},
{7690,"\xe1\xb8\x8a","\xe1\xb8\x8b"},
{7691,"\xe1\xb8\x8a","\xe1\xb8\x8b"},
{7692,"\xe1\xb8\x8c","\xe1\xb8\x8d"},
{7693,"\xe1\xb8\x8c","\xe1\xb8\x8d"},
{7694,"\xe1\xb8\x8e","\xe1\xb8\x8f"},
{7695,"\xe1\xb8\x8e","\xe1\xb8\x8f"},
{7696,"\xe1\xb8\x90","\xe1\xb8\x91"},
{7697,"\xe1\xb8\x90","\xe1\xb8\x91"},
{7698,"\xe1\xb8\x92","\xe1\xb8\x93"},
{7699,"\xe1\xb8\x92","\xe1\xb8\x93"},
{7700,"\xe1\xb8\x94","\xe1\xb8\x95"},
{7701,"\xe1\xb8\x94","\xe1\xb8\x95"},
{7702,"\xe1\xb8\x96","\xe1\xb8\x97"},
{7703,"\xe1\xb8\x96","\xe1\xb8\x97"},
{7704,"\xe1\xb8\x98","\xe1\xb8\x99"},
{7705,"\xe1\xb8\x98","\xe1\xb8\x99"},
{7706,"\xe1\xb8\x9a","\xe1\xb8\x9b"},
{7707,"\xe1\xb8\x9a","\xe1\xb8\x9b"},
{7708,"\xe1\xb8\x9c","\xe1\xb8\x9d"},
{7709,"\xe1\xb8\x9c","\xe1\xb8\x9d"},
{7710,"\xe1\xb8\x9e","\xe1\xb8\x9f"},
{7711,"\xe1\xb8\x9e","\xe1\xb8\x9f"},
{7712,"\xe1\xb8\xa0","\xe1\xb8\xa1"},
{7713,"\xe1\xb8\xa0","\xe1\xb8\xa1"},
{7714,"\xe1\xb8\xa2","\xe1\xb8\xa3"},
{7715,"\xe1\xb8\xa2","\xe1\xb8\xa3"},
{7716,"\xe1\xb8\xa4","\xe1\xb8\xa5"},
{7717,"\xe1\xb8\xa4","\xe1\xb8\xa5"},
{7718,"\xe1\xb8\xa6","\xe1\xb8\xa7"},
{7719,"\xe1\xb8\xa6","\xe1\xb8\xa7"},
{7720,"\xe1\xb8\xa8","\xe1\xb8\xa9"},
{7721,"\xe1\xb8\xa8","\xe1\xb8\xa9"},
{7722,"\xe1\xb8\xaa","\xe1\xb8\xab"},
{7723,"\xe1\xb8\xaa","\xe1\xb8\xab"},
{7724,"\xe1\xb8\xac","\xe1\xb8\xad"},
{7725,"\xe1\xb8\xac","\xe1\xb8\xad"},
{7726,"\xe1\xb8\xae","\xe1\xb8\xaf"},
{7727,"\xe1\xb8\xae","\xe1\xb8\xaf"},
{7728,"\xe1\xb8\xb0","\xe1\xb8\xb1"},
{7729,"\xe1\xb8\xb0","\xe1\xb8\xb1"},
{7730,"\xe1\xb8\xb2","\xe1\xb8\xb3"},
{7731,"\xe1\xb8\xb2","\xe1\xb8\xb3"},
{7732,"\xe1\xb8\xb4","\xe1\xb8\xb5"},
{7733,"\xe1\xb8\xb4","\xe1\xb8\xb5"},
{7734,"\xe1\xb8\xb6","\xe1\xb8\xb7"},
{7735,"\xe1\xb8\xb6","\xe1\xb8\xb7"},
{7736,"\xe1\xb8\xb8","\xe1\xb8\xb9"},
{7737,"\xe1\xb8\xb8","\xe1\xb8\xb9"},
{7738,"\xe1\xb8\xba","\xe1\xb8\xbb"},
{7739,"\xe1\xb8\xba","\xe1\xb8\xbb"},
{7740,"\xe1\xb8\xbc","\xe1\xb8\xbd"},
{7741,"\xe1\xb8\xbc","\xe1\xb8\xbd"},
{7742,"\xe1\xb8\xbe","\xe1\xb8\xbf"},
{7743,"\xe1\xb8\xbe","\xe1\xb8\xbf"},
{7744,"\xe1\xb9\x80","\xe1\xb9\x81"},
{7745,"\xe1\xb9\x80","\xe1\xb9\x81"},
{7746,"\xe1\xb9\x82","\xe1\xb9\x83"},
{7747,"\xe1\xb9\x82","\xe1\xb9\x83"},
{7748,"\xe1\xb9\x84","\xe1\xb9\x85"},
{7749,"\xe1\xb9\x84","\xe1\xb9\x85"},
{7750,"\xe1\xb9\x86","\xe1\xb9\x87"},
{7751,"\xe1\xb9\x86","\xe1\xb9\x87"},
{7752,"\xe1\xb9\x88","\xe1\xb9\x89"},
{7753,"\xe1\xb9\x88","\xe1\xb9\x89"},
{7754,"\xe1\xb9\x8a","\xe1\xb9\x8b"},
{7755,"\xe1\xb9\x8a","\xe1\xb9\x8b"},
{7756,"\xe1\xb9\x8c","\xe1\xb9\x8d"},
{7757,"\xe1\xb9\x8c","\xe1\xb9\x8d"},
{7758,"\xe1\xb9\x8e","\xe1\xb9\x8f"},
{7759,"\xe1\xb9\x8e","\xe1\xb9\x8f"},
{7760,"\xe1\xb9\x90","\xe1\xb9\x91"},
{7761,"\xe1\xb9\x90","\xe1\xb9\x91"},
{7762,"\xe1\xb9\x92","\xe1\xb9\x93"},
{7763,"\xe1\xb9\x92","\xe1\xb9\x93"},
{7764,"\xe1\xb9\x94","\xe1\xb9\x95"},
{7765,"\xe1\xb9\x94","\xe1\xb9\x95"},
{7766,"\xe1\xb9\x96","\xe1\xb9\x97"},
{7767,"\xe1\xb9\x96","\xe1\xb9\x97"},
{7768,"\xe1\xb9\x98","\xe1\xb9\x99"},
{7769,"\xe1\xb9\x98","\xe1\xb9\x99"},
{7770,"\xe1\xb9\x9a","\xe1\xb9\x9b"},
{7771,"\xe1\xb9\x9a","\xe1\xb9\x9b"},
{7772,"\xe1\xb9\x9c","\xe1\xb9\x9d"},
{7773,"\xe1\xb9\x9c","\xe1\xb9\x9d"},
{7774,"\xe1\xb9\x9e","\xe1\xb9\x9f"},
{7775,"\xe1\xb9\x9e","\xe1\xb9\x9f"},
{7776,"\xe1\xb9\xa0","\xe1\xb9\xa1"},
{7777,"\xe1\xb9\xa0","\xe1\xb9\xa1"},
{7778,"\xe1\xb9\xa2","\xe1\xb9\xa3"},
{7779,"\xe1\xb9\xa2","\xe1\xb9\xa3"},
{7780,"\xe1\xb9\xa4","\xe1\xb9\xa5"},
{7781,"\xe1\xb9\xa4","\xe1\xb9\xa5"},
{7782,"\xe1\xb9\xa6","\xe1\xb9\xa7"},
{7783,"\xe1\xb9\xa6","\xe1\xb9\xa7"},
{7784,"\xe1\xb9\xa8","\xe1\xb9\xa9"},
{7785,"\xe1\xb9\xa8","\xe1\xb9\xa9"},
{7786,"\xe1\xb9\xaa","\xe1\xb9\xab"},
{7787,"\xe1\xb9\xaa","\xe1\xb9\xab"},
{7788,"\xe1\xb9\xac","\xe1\xb9\xad"},
{7789,"\xe1\xb9\xac","\xe1\xb9\xad"},
{7790,"\xe1\xb9\xae","\xe1\xb9\xaf"},
{7791,"\xe1\xb9\xae","\xe1\xb9\xaf"},
{7792,"\xe1\xb9\xb0","\xe1\xb9\xb1"},
{7793,"\xe1\xb9\xb0","\xe1\xb9\xb1"},
{7794,"\xe1\xb9\xb2","\xe1\xb9\xb3"},
{7795,"\xe1\xb9\xb2","\xe1\xb9\xb3"},
{7796,"\xe1\xb9\xb4","\xe1\xb9\xb5"},
{7797,"\xe1\xb9\xb4","\xe1\xb9\xb5"},
{7798,"\xe1\xb9\xb6","\xe1\xb9\xb7"},
{7799,"\xe1\xb9\xb6","\xe1\xb9\xb7"},
{7800,"\xe1\xb9\xb8","\xe1\xb9\xb9"},
{7801,"\xe1\xb9\xb8","\xe1\xb9\xb9"},
{7802,"\xe1\xb9\xba","\xe1\xb9\xbb"},
{7803,"\xe1\xb9\xba","\xe1\xb9\xbb"},
{7804,"\xe1\xb9\xbc","\xe1\xb9\xbd"},
{7805,"\xe1\xb9\xbc","\xe1\xb9\xbd"},
{7806,"\xe1\xb9\xbe","\xe1\xb9\xbf"},
{7807,"\xe1\xb9\xbe","\xe1\xb9\xbf"},
{7808,"\xe1\xba\x80","\xe1\xba\x81"},
{7809,"\xe1\xba\x80","\xe1\xba\x81"},
{7810,"\xe1\xba\x82","\xe1\xba\x83"},
{7811,"\xe1\xba\x82","\xe1\xba\x83"},
{7812,"\xe1\xba\x84","\xe1\xba\x85"},
{7813,"\xe1\xba\x84","\xe1\xba\x85"},
{7814,"\xe1\xba\x86","\xe1\xba\x87"},
{7815,"\xe1\xba\x86","\xe1\xba\x87"},
{7816,"\xe1\xba\x88","\xe1\xba\x89"},
{7817,"\xe1\xba\x88","\xe1\xba\x89"},
{7818,"\xe1\xba\x8a","\xe1\xba\x8b"},
{7819,"\xe1\xba\x8a","\xe1\xba\x8b"},
{7820,"\xe1\xba\x8c","\xe1\xba\x8d"},
{7821,"\xe1\xba\x8c","\xe1\xba\x8d"},
{7822,"\xe1\xba\x8e","\xe1\xba\x8f"},
{7823,"\xe1\xba\x8e","\xe1\xba\x8f"},
{7824,"\xe1\xba\x90","\xe1\xba\x91"},
{7825,"\xe1\xba\x90","\xe1\xba\x91"},
{7826,"\xe1\xba\x92","\xe1\xba\x93"},
{7827,"\xe1\xba\x92","\xe1\xba\x93"},
{7828,"\xe1\xba\x94","\xe1\xba\x95"},
{7829,"\xe1\xba\x94","\xe1\xba\x95"},
{7830,"\x48\xcc\xb1","\xe1\xba\x96"},
{7831,"\x54\xcc\x88","\xe1\xba\x97"},
{7832,"\x57\xcc\x8a","\xe1\xba\x98"},
{7833,"\x59\xcc\x8a","\xe1\xba\x99"},
{7834,"\x41\xca\xbe","\xe1\xba\x9a"},
{7835,"\xe1\xb9\xa0","\xe1\xba\x9b"},
{7838,"\xe1\xba\x9e","\xc3\x9f"},
{7840,"\xe1\xba\xa0","\xe1\xba\xa1"},
{7841,"\xe1\xba\xa0","\xe1\xba\xa1"},
{7842,"\xe1\xba\xa2","\xe1\xba\xa3"},
{7843,"\xe1\xba\xa2","\xe1\xba\xa3"},
{7844,"\xe1\xba\xa4","\xe1\xba\xa5"},
{7845,"\xe1\xba\xa4","\xe1\xba\xa5"},
{7846,"\xe1\xba\xa6","\xe1\xba\xa7"},
{7847,"\xe1\xba\xa6","\xe1\xba\xa7"},
{7848,"\xe1\xba\xa8","\xe1\xba\xa9"},
{7849,"\xe1\xba\xa8","\xe1\xba\xa9"},
{7850,"\xe1\xba\xaa","\xe1\xba\xab"},
{7851,"\xe1\xba\xaa","\xe1\xba\xab"},
{7852,"\xe1\xba\xac","\xe1\xba\xad"},
{7853,"\xe1\xba\xac","\xe1\xba\xad"},
{7854,"\xe1\xba\xae","\xe1\xba\xaf"},
{7855,"\xe1\xba\xae","\xe1\xba\xaf"},
{7856,"\xe1\xba\xb0","\xe1\xba\xb1"},
{7857,"\xe1\xba\xb0","\xe1\xba\xb1"},
{7858,"\xe1\xba\xb2","\xe1\xba\xb3"},
{7859,"\xe1\xba\xb2","\xe1\xba\xb3"},
{7860,"\xe1\xba\xb4","\xe1\xba\xb5"},
{7861,"\xe1\xba\xb4","\xe1\xba\xb5"},
{7862,"\xe1\xba\xb6","\xe1\xba\xb7"},
{7863,"\xe1\xba\xb6","\xe1\xba\xb7"},
{7864,"\xe1\xba\xb8","\xe1\xba\xb9"},
{7865,"\xe1\xba\xb8","\xe1\xba\xb9"},
{7866,"\xe1\xba\xba","\xe1\xba\xbb"},
{7867,"\xe1\xba\xba","\xe1\xba\xbb"},
{7868,"\xe1\xba\xbc","\xe1\xba\xbd"},
{7869,"\xe1\xba\xbc","\xe1\xba\xbd"},
{7870,"\xe1\xba\xbe","\xe1\xba\xbf"},
{7871,"\xe1\xba\xbe","\xe1\xba\xbf"},
{7872,"\xe1\xbb\x80","\xe1\xbb\x81"},
{7873,"\xe1\xbb\x80","\xe1\xbb\x81"},
{7874,"\xe1\xbb\x82","\xe1\xbb\x83"},
{7875,"\xe1\xbb\x82","\xe1\xbb\x83"},
{7876,"\xe1\xbb\x84","\xe1\xbb\x85"},
{7877,"\xe1\xbb\x84","\xe1\xbb\x85"},
{7878,"\xe1\xbb\x86","\xe1\xbb\x87"},
{7879,"\xe1\xbb\x86","\xe1\xbb\x87"},
{7880,"\xe1\xbb\x88","\xe1\xbb\x89"},
{7881,"\xe1\xbb\x88","\xe1\xbb\x89"},
{7882,"\xe1\xbb\x8a","\xe1\xbb\x8b"},
{7883,"\xe1\xbb\x8a","\xe1\xbb\x8b"},
{7884,"\xe1\xbb\x8c","\xe1\xbb\x8d"},
{7885,"\xe1\xbb\x8c","\xe1\xbb\x8d"},
{7886,"\xe1\xbb\x8e","\xe1\xbb\x8f"},
{7887,"\xe1\xbb\x8e","\xe1\xbb\x8f"},
{7888,"\xe1\xbb\x90","\xe1\xbb\x91"},
{7889,"\xe1\xbb\x90","\xe1\xbb\x91"},
{7890,"\xe1\xbb\x92","\xe1\xbb\x93"},
{7891,"\xe1\xbb\x92","\xe1\xbb\x93"},
{7892,"\xe1\xbb\x94","\xe1\xbb\x95"},
{7893,"\xe1\xbb\x94","\xe1\xbb\x95"},
{7894,"\xe1\xbb\x96","\xe1\xbb\x97"},
{7895,"\xe1\xbb\x96","\xe1\xbb\x97"},
{7896,"\xe1\xbb\x98","\xe1\xbb\x99"},
{7897,"\xe1\xbb\x98","\xe1\xbb\x99"},
{7898,"\xe1\xbb\x9a","\xe1\xbb\x9b"},
{7899,"\xe1\xbb\x9a","\xe1\xbb\x9b"},
{7900,"\xe1\xbb\x9c","\xe1\xbb\x9d"},
{7901,"\xe1\xbb\x9c","\xe1\xbb\x9d"},
{7902,"\xe1\xbb\x9e","\xe1\xbb\x9f"},
{7903,"\xe1\xbb\x9e","\xe1\xbb\x9f"},
{7904,"\xe1\xbb\xa0","\xe1\xbb\xa1"},
{7905,"\xe1\xbb\xa0","\xe1\xbb\xa1"},
{7906,"\xe1\xbb\xa2","\xe1\xbb\xa3"},
{7907,"\xe1\xbb\xa2","\xe1\xbb\xa3"},
{7908,"\xe1\xbb\xa4","\xe1\xbb\xa5"},
{7909,"\xe1\xbb\xa4","\xe1\xbb\xa5"},
{7910,"\xe1\xbb\xa6","\xe1\xbb\xa7"},
{7911,"\xe1\xbb\xa6","\xe1\xbb\xa7"},
{7912,"\xe1\xbb\xa8","\xe1\xbb\xa9"},
{7913,"\xe1\xbb\xa8","\xe1\xbb\xa9"},
{7914,"\xe1\xbb\xaa","\xe1\xbb\xab"},
{7915,"\xe1\xbb\xaa","\xe1\xbb\xab"},
{7916,"\xe1\xbb\xac","\xe1\xbb\xad"},
{7917,"\xe1\xbb\xac","\xe1\xbb\xad"},
{7918,"\xe1\xbb\xae","\xe1\xbb\xaf"},
{7919,"\xe1\xbb\xae","\xe1\xbb\xaf"},
{7920,"\xe1\xbb\xb0","\xe1\xbb\xb1"},
{7921,"\xe1\xbb\xb0","\xe1\xbb\xb1"},
{7922,"\xe1\xbb\xb2","\xe1\xbb\xb3"},
{7923,"\xe1\xbb\xb2","\xe1\xbb\xb3"},
{7924,"\xe1\xbb\xb4","\xe1\xbb\xb5"},
{7925,"\xe1\xbb\xb4","\xe1\xbb\xb5"},
{7926,"\xe1\xbb\xb6","\xe1\xbb\xb7"},
{7927,"\xe1\xbb\xb6","\xe1\xbb\xb7"},
{7928,"\xe1\xbb\xb8","\xe1\xbb\xb9"},
{7929,"\xe1\xbb\xb8","\xe1\xbb\xb9"},
{7930,"\xe1\xbb\xba","\xe1\xbb\xbb"},
{7931,"\xe1\xbb\xba","\xe1\xbb\xbb"},
{7932,"\xe1\xbb\xbc","\xe1\xbb\xbd"},
{7933,"\xe1\xbb\xbc","\xe1\xbb\xbd"},
{7934,"\xe1\xbb\xbe","\xe1\xbb\xbf"},
{7935,"\xe1\xbb\xbe","\xe1\xbb\xbf"},
{7936,"\xe1\xbc\x88","\xe1\xbc\x80"},
{7937,"\xe1\xbc\x89","\xe1\xbc\x81"},
{7938,"\xe1\xbc\x8a","\xe1\xbc\x82"},
{7939,"\xe1\xbc\x8b","\xe1\xbc\x83"},
{7940,"\xe1\xbc\x8c","\xe1\xbc\x84"},
{7941,"\xe1\xbc\x8d","\xe1\xbc\x85"},
{7942,"\xe1\xbc\x8e","\xe1\xbc\x86"},
{7943,"\xe1\xbc\x8f","\xe1\xbc\x87"},
{7944,"\xe1\xbc\x88","\xe1\xbc\x80"},
{7945,"\xe1\xbc\x89","\xe1\xbc\x81"},
{7946,"\xe1\xbc\x8a","\xe1\xbc\x82"},
{7947,"\xe1\xbc\x8b","\xe1\xbc\x83"},
{7948,"\xe1\xbc\x8c","\xe1\xbc\x84"},
{7949,"\xe1\xbc\x8d","\xe1\xbc\x85"},
{7950,"\xe1\xbc\x8e","\xe1\xbc\x86"},
{7951,"\xe1\xbc\x8f","\xe1\xbc\x87"},
{7952,"\xe1\xbc\x98","\xe1\xbc\x90"},
{7953,"\xe1\xbc\x99","\xe1\xbc\x91"},
{7954,"\xe1\xbc\x9a","\xe1\xbc\x92"},
{7955,"\xe1\xbc\x9b","\xe1\xbc\x93"},
{7956,"\xe1\xbc\x9c","\xe1\xbc\x94"},
{7957,"\xe1\xbc\x9d","\xe1\xbc\x95"},
{7960,"\xe1\xbc\x98","\xe1\xbc\x90"},
{7961,"\xe1\xbc\x99","\xe1\xbc\x91"},
{7962,"\xe1\xbc\x9a","\xe1\xbc\x92"},
{7963,"\xe1\xbc\x9b","\xe1\xbc\x93"},
{7964,"\xe1\xbc\x9c","\xe1\xbc\x94"},
{7965,"\xe1\xbc\x9d","\xe1\xbc\x95"},
{7968,"\xe1\xbc\xa8","\xe1\xbc\xa0"},
{7969,"\xe1\xbc\xa9","\xe1\xbc\xa1"},
{7970,"\xe1\xbc\xaa","\xe1\xbc\xa2"},
{7971,"\xe1\xbc\xab","\xe1\xbc\xa3"},
{7972,"\xe1\xbc\xac","\xe1\xbc\xa4"},
{7973,"\xe1\xbc\xad","\xe1\xbc\xa5"},
{7974,"\xe1\xbc\xae","\xe1\xbc\xa6"},
{7975,"\xe1\xbc\xaf","\xe1\xbc\xa7"},
{7976,"\xe1\xbc\xa8","\xe1\xbc\xa0"},
{7977,"\xe1\xbc\xa9","\xe1\xbc\xa1"},
{7978,"\xe1\xbc\xaa","\xe1\xbc\xa2"},
{7979,"\xe1\xbc\xab","\xe1\xbc\xa3"},
{7980,"\xe1\xbc\xac","\xe1\xbc\xa4"},
{7981,"\xe1\xbc\xad","\xe1\xbc\xa5"},
{7982,"\xe1\xbc\xae","\xe1\xbc\xa6"},
{7983,"\xe1\xbc\xaf","\xe1\xbc\xa7"},
{7984,"\xe1\xbc\xb8","\xe1\xbc\xb0"},
{7985,"\xe1\xbc\xb9","\xe1\xbc\xb1"},
{7986,"\xe1\xbc\xba","\xe1\xbc\xb2"},
{7987,"\xe1\xbc\xbb","\xe1\xbc\xb3"},
{7988,"\xe1\xbc\xbc","\xe1\xbc\xb4"},
{7989,"\xe1\xbc\xbd","\xe1\xbc\xb5"},
{7990,"\xe1\xbc\xbe","\xe1\xbc\xb6"},
{7991,"\xe1\xbc\xbf","\xe1\xbc\xb7"},
{7992,"\xe1\xbc\xb8","\xe1\xbc\xb0"},
{7993,"\xe1\xbc\xb9","\xe1\xbc\xb1"},
{7994,"\xe1\xbc\xba","\xe1\xbc\xb2"},
{7995,"\xe1\xbc\xbb","\xe1\xbc\xb3"},
{7996,"\xe1\xbc\xbc","\xe1\xbc\xb4"},
{7997,"\xe1\xbc\xbd","\xe1\xbc\xb5"},
{7998,"\xe1\xbc\xbe","\xe1\xbc\xb6"},
{7999,"\xe1\xbc\xbf","\xe1\xbc\xb7"},
{8000,"\xe1\xbd\x88","\xe1\xbd\x80"},
{8001,"\xe1\xbd\x89","\xe1\xbd\x81"},
{8002,"\xe1\xbd\x8a","\xe1\xbd\x82"},
{8003,"\xe1\xbd\x8b","\xe1\xbd\x83"},
{8004,"\xe1\xbd\x8c","\xe1\xbd\x84"},
{8005,"\xe1\xbd\x8d","\xe1\xbd\x85"},
{8008,"\xe1\xbd\x88","\xe1\xbd\x80"},
{8009,"\xe1\xbd\x89","\xe1\xbd\x81"},
{8010,"\xe1\xbd\x8a","\xe1\xbd\x82"},
{8011,"\xe1\xbd\x8b","\xe1\xbd\x83"},
{8012,"\xe1\xbd\x8c","\xe1\xbd\x84"},
{8013,"\xe1\xbd\x8d","\xe1\xbd\x85"},
{8016,"\xce\xa5\xcc\x93","\xe1\xbd\x90"},
{8017,"\xe1\xbd\x99","\xe1\xbd\x91"},
{8018,"\xce\xa5\xcc\x93\xcc\x80","\xe1\xbd\x92"},
{8019,"\xe1\xbd\x9b","\xe1\xbd\x93"},
{8020,"\xce\xa5\xcc\x93\xcc\x81","\xe1\xbd\x94"},
{8021,"\xe1\xbd\x9d","\xe1\xbd\x95"},
{8022,"\xce\xa5\xcc\x93\xcd\x82","\xe1\xbd\x96"},
{8023,"\xe1\xbd\x9f","\xe1\xbd\x97"},
{8025,"\xe1\xbd\x99","\xe1\xbd\x91"},
{8027,"\xe1\xbd\x9b","\xe1\xbd\x93"},
{8029,"\xe1\xbd\x9d","\xe1\xbd\x95"},
{8031,"\xe1\xbd\x9f","\xe1\xbd\x97"},
{8032,"\xe1\xbd\xa8","\xe1\xbd\xa0"},
{8033,"\xe1\xbd\xa9","\xe1\xbd\xa1"},
{8034,"\xe1\xbd\xaa","\xe1\xbd\xa2"},
{8035,"\xe1\xbd\xab","\xe1\xbd\xa3"},
{8036,"\xe1\xbd\xac","\xe1\xbd\xa4"},
{8037,"\xe1\xbd\xad","\xe1\xbd\xa5"},
{8038,"\xe1\xbd\xae","\xe1\xbd\xa6"},
{8039,"\xe1\xbd\xaf","\xe1\xbd\xa7"},
{8040,"\xe1\xbd\xa8","\xe1\xbd\xa0"},
{8041,"\xe1\xbd\xa9","\xe1\xbd\xa1"},
{8042,"\xe1\xbd\xaa","\xe1\xbd\xa2"},
{8043,"\xe1\xbd\xab","\xe1\xbd\xa3"},
{8044,"\xe1\xbd\xac","\xe1\xbd\xa4"},
{8045,"\xe1\xbd\xad","\xe1\xbd\xa5"},
{8046,"\xe1\xbd\xae","\xe1\xbd\xa6"},
{8047,"\xe1\xbd\xaf","\xe1\xbd\xa7"},
{8048,"\xe1\xbe\xba","\xe1\xbd\xb0"},
{8049,"\xe1\xbe\xbb","\xe1\xbd\xb1"},
{8050,"\xe1\xbf\x88","\xe1\xbd\xb2"},
{8051,"\xe1\xbf\x89","\xe1\xbd\xb3"},
{8052,"\xe1\xbf\x8a","\xe1\xbd\xb4"},
{8053,"\xe1\xbf\x8b","\xe1\xbd\xb5"},
{8054,"\xe1\xbf\x9a","\xe1\xbd\xb6"},
{8055,"\xe1\xbf\x9b","\xe1\xbd\xb7"},
{8056,"\xe1\xbf\xb8","\xe1\xbd\xb8"},
{8057,"\xe1\xbf\xb9","\xe1\xbd\xb9"},
{8058,"\xe1\xbf\xaa","\xe1\xbd\xba"},
{8059,"\xe1\xbf\xab","\xe1\xbd\xbb"},
{8060,"\xe1\xbf\xba","\xe1\xbd\xbc"},
{8061,"\xe1\xbf\xbb","\xe1\xbd\xbd"},
{8064,"\xe1\xbc\x88\xce\x99","\xe1\xbe\x80"},
{8065,"\xe1\xbc\x89\xce\x99","\xe1\xbe\x81"},
{8066,"\xe1\xbc\x8a\xce\x99","\xe1\xbe\x82"},
{8067,"\xe1\xbc\x8b\xce\x99","\xe1\xbe\x83"},
{8068,"\xe1\xbc\x8c\xce\x99","\xe1\xbe\x84"},
{8069,"\xe1\xbc\x8d\xce\x99","\xe1\xbe\x85"},
{8070,"\xe1\xbc\x8e\xce\x99","\xe1\xbe\x86"},
{8071,"\xe1\xbc\x8f\xce\x99","\xe1\xbe\x87"},
{8072,"\xe1\xbc\x88\xce\x99","\xe1\xbe\x80"},
{8073,"\xe1\xbc\x89\xce\x99","\xe1\xbe\x81"},
{8074,"\xe1\xbc\x8a\xce\x99","\xe1\xbe\x82"},
{8075,"\xe1\xbc\x8b\xce\x99","\xe1\xbe\x83"},
{8076,"\xe1\xbc\x8c\xce\x99","\xe1\xbe\x84"},
{8077,"\xe1\xbc\x8d\xce\x99","\xe1\xbe\x85"},
{8078,"\xe1\xbc\x8e\xce\x99","\xe1\xbe\x86"},
{8079,"\xe1\xbc\x8f\xce\x99","\xe1\xbe\x87"},
{8080,"\xe1\xbc\xa8\xce\x99","\xe1\xbe\x90"},
{8081,"\xe1\xbc\xa9\xce\x99","\xe1\xbe\x91"},
{8082,"\xe1\xbc\xaa\xce\x99","\xe1\xbe\x92"},
{8083,"\xe1\xbc\xab\xce\x99","\xe1\xbe\x93"},
{8084,"\xe1\xbc\xac\xce\x99","\xe1\xbe\x94"},
{8085,"\xe1\xbc\xad\xce\x99","\xe1\xbe\x95"},
{8086,"\xe1\xbc\xae\xce\x99","\xe1\xbe\x96"},
{8087,"\xe1\xbc\xaf\xce\x99","\xe1\xbe\x97"},
{8088,"\xe1\xbc\xa8\xce\x99","\xe1\xbe\x90"},
{8089,"\xe1\xbc\xa9\xce\x99","\xe1\xbe\x91"},
{8090,"\xe1\xbc\xaa\xce\x99","\xe1\xbe\x92"},
{8091,"\xe1\xbc\xab\xce\x99","\xe1\xbe\x93"},
{8092,"\xe1\xbc\xac\xce\x99","\xe1\xbe\x94"},
{8093,"\xe1\xbc\xad\xce\x99","\xe1\xbe\x95"},
{8094,"\xe1\xbc\xae\xce\x99","\xe1\xbe\x96"},
{8095,"\xe1\xbc\xaf\xce\x99","\xe1\xbe\x97"},
{8096,"\xe1\xbd\xa8\xce\x99","\xe1\xbe\xa0"},
{8097,"\xe1\xbd\xa9\xce\x99","\xe1\xbe\xa1"},
{8098,"\xe1\xbd\xaa\xce\x99","\xe1\xbe\xa2"},
{8099,"\xe1\xbd\xab\xce\x99","\xe1\xbe\xa3"},
{8100,"\xe1\xbd\xac\xce\x99","\xe1\xbe\xa4"},
{8101,"\xe1\xbd\xad\xce\x99","\xe1\xbe\xa5"},
{8102,"\xe1\xbd\xae\xce\x99","\xe1\xbe\xa6"},
{8103,"\xe1\xbd\xaf\xce\x99","\xe1\xbe\xa7"},
{8104,"\xe1\xbd\xa8\xce\x99","\xe1\xbe\xa0"},
{8105,"\xe1\xbd\xa9\xce\x99","\xe1\xbe\xa1"},
{8106,"\xe1\xbd\xaa\xce\x99","\xe1\xbe\xa2"},
{8107,"\xe1\xbd\xab\xce\x99","\xe1\xbe\xa3"},
{8108,"\xe1\xbd\xac\xce\x99","\xe1\xbe\xa4"},
{8109,"\xe1\xbd\xad\xce\x99","\xe1\xbe\xa5"},
{8110,"\xe1\xbd\xae\xce\x99","\xe1\xbe\xa6"},
{8111,"\xe1\xbd\xaf\xce\x99","\xe1\xbe\xa7"},
{8112,"\xe1\xbe\xb8","\xe1\xbe\xb0"},
{8113,"\xe1\xbe\xb9","\xe1\xbe\xb1"},
{8114,"\xe1\xbe\xba\xce\x99","\xe1\xbe\xb2"},
{8115,"\xce\x91\xce\x99","\xe1\xbe\xb3"},
{8116,"\xce\x86\xce\x99","\xe1\xbe\xb4"},
{8118,"\xce\x91\xcd\x82","\xe1\xbe\xb6"},
{8119,"\xce\x91\xcd\x82\xce\x99","\xe1\xbe\xb7"},
{8120,"\xe1\xbe\xb8","\xe1\xbe\xb0"},
{8121,"\xe1\xbe\xb9","\xe1\xbe\xb1"},
{8122,"\xe1\xbe\xba","\xe1\xbd\xb0"},
{8123,"\xe1\xbe\xbb","\xe1\xbd\xb1"},
{8124,"\xce\x91\xce\x99","\xe1\xbe\xb3"},
{8126,"\xce\x99","\xe1\xbe\xbe"},
{8130,"\xe1\xbf\x8a\xce\x99","\xe1\xbf\x82"},
{8131,"\xce\x97\xce\x99","\xe1\xbf\x83"},
{8132,"\xce\x89\xce\x99","\xe1\xbf\x84"},
{8134,"\xce\x97\xcd\x82","\xe1\xbf\x86"},
{8135,"\xce\x97\xcd\x82\xce\x99","\xe1\xbf\x87"},
{8136,"\xe1\xbf\x88","\xe1\xbd\xb2"},
{8137,"\xe1\xbf\x89","\xe1\xbd\xb3"},
{8138,"\xe1\xbf\x8a","\xe1\xbd\xb4"},
{8139,"\xe1\xbf\x8b","\xe1\xbd\xb5"},
{8140,"\xce\x97\xce\x99","\xe1\xbf\x83"},
{8144,"\xe1\xbf\x98","\xe1\xbf\x90"},
{8145,"\xe1\xbf\x99","\xe1\xbf\x91"},
{8146,"\xce\x99\xcc\x88\xcc\x80","\xe1\xbf\x92"},
{8147,"\xce\x99\xcc\x88\xcc\x81","\xe1\xbf\x93"},
{8150,"\xce\x99\xcd\x82","\xe1\xbf\x96"},
{8151,"\xce\x99\xcc\x88\xcd\x82","\xe1\xbf\x97"},
{8152,"\xe1\xbf\x98","\xe1\xbf\x90"},
{8153,"\xe1\xbf\x99","\xe1\xbf\x91"},
{8154,"\xe1\xbf\x9a","\xe1\xbd\xb6"},
{8155,"\xe1\xbf\x9b","\xe1\xbd\xb7"},
{8160,"\xe1\xbf\xa8","\xe1\xbf\xa0"},
{8161,"\xe1\xbf\xa9","\xe1\xbf\xa1"},
{8162,"\xce\xa5\xcc\x88\xcc\x80","\xe1\xbf\xa2"},
{8163,"\xce\xa5\xcc\x88\xcc\x81","\xe1\xbf\xa3"},
{8164,"\xce\xa1\xcc\x93","\xe1\xbf\xa4"},
{8165,"\xe1\xbf\xac","\xe1\xbf\xa5"},
{8166,"\xce\xa5\xcd\x82","\xe1\xbf\xa6"},
{8167,"\xce\xa5\xcc\x88\xcd\x82","\xe1\xbf\xa7"},
{8168,"\xe1\xbf\xa8","\xe1\xbf\xa0"},
{8169,"\xe1\xbf\xa9","\xe1\xbf\xa1"},
{8170,"\xe1\xbf\xaa","\xe1\xbd\xba"},
{8171,"\xe1\xbf\xab","\xe1\xbd\xbb"},
{8172,"\xe1\xbf\xac","\xe1\xbf\xa5"},
{8178,"\xe1\xbf\xba\xce\x99","\xe1\xbf\xb2"},
{8179,"\xce\xa9\xce\x99","\xe1\xbf\xb3"},
{8180,"\xce\x8f\xce\x99","\xe1\xbf\xb4"},
{8182,"\xce\xa9\xcd\x82","\xe1\xbf\xb6"},
{8183,"\xce\xa9\xcd\x82\xce\x99","\xe1\xbf\xb7"},
{8184,"\xe1\xbf\xb8","\xe1\xbd\xb8"},
{8185,"\xe1\xbf\xb9","\xe1\xbd\xb9"},
{8186,"\xe1\xbf\xba","\xe1\xbd\xbc"},
{8187,"\xe1\xbf\xbb","\xe1\xbd\xbd"},
{8188,"\xce\xa9\xce\x99","\xe1\xbf\xb3"},
{8486,"\xe2\x84\xa6","\xcf\x89"},
{8490,"\xe2\x84\xaa","\x6b"},
{8491,"\xe2\x84\xab","\xc3\xa5"},
{8498,"\xe2\x84\xb2","\xe2\x85\x8e"},
{8526,"\xe2\x84\xb2","\xe2\x85\x8e"},
{8544,"\xe2\x85\xa0","\xe2\x85\xb0"},
{8545,"\xe2\x85\xa1","\xe2\x85\xb1"},
{8546,"\xe2\x85\xa2","\xe2\x85\xb2"},
{8547,"\xe2\x85\xa3","\xe2\x85\xb3"},
{8548,"\xe2\x85\xa4","\xe2\x85\xb4"},
{8549,"\xe2\x85\xa5","\xe2\x85\xb5"},
{8550,"\xe2\x85\xa6","\xe2\x85\xb6"},
{8551,"\xe2\x85\xa7","\xe2\x85\xb7"},
{8552,"\xe2\x85\xa8","\xe2\x85\xb8"},
{8553,"\xe2\x85\xa9","\xe2\x85\xb9"},
{8554,"\xe2\x85\xaa","\xe2\x85\xba"},
{8555,"\xe2\x85\xab","\xe2\x85\xbb"},
{8556,"\xe2\x85\xac","\xe2\x85\xbc"},
{8557,"\xe2\x85\xad","\xe2\x85\xbd"},
{8558,"\xe2\x85\xae","\xe2\x85\xbe"},
{8559,"\xe2\x85\xaf","\xe2\x85\xbf"},
{8560,"\xe2\x85\xa0","\xe2\x85\xb0"},
{8561,"\xe2\x85\xa1","\xe2\x85\xb1"},
{8562,"\xe2\x85\xa2","\xe2\x85\xb2"},
{8563,"\xe2\x85\xa3","\xe2\x85\xb3"},
{8564,"\xe2\x85\xa4","\xe2\x85\xb4"},
{8565,"\xe2\x85\xa5","\xe2\x85\xb5"},
{8566,"\xe2\x85\xa6","\xe2\x85\xb6"},
{8567,"\xe2\x85\xa7","\xe2\x85\xb7"},
{8568,"\xe2\x85\xa8","\xe2\x85\xb8"},
{8569,"\xe2\x85\xa9","\xe2\x85\xb9"},
{8570,"\xe2\x85\xaa","\xe2\x85\xba"},
{8571,"\xe2\x85\xab","\xe2\x85\xbb"},
{8572,"\xe2\x85\xac","\xe2\x85\xbc"},
{8573,"\xe2\x85\xad","\xe2\x85\xbd"},
{8574,"\xe2\x85\xae","\xe2\x85\xbe"},
{8575,"\xe2\x85\xaf","\xe2\x85\xbf"},
{8579,"\xe2\x86\x83","\xe2\x86\x84"},
{8580,"\xe2\x86\x83","\xe2\x86\x84"},
{9398,"\xe2\x92\xb6","\xe2\x93\x90"},
{9399,"\xe2\x92\xb7","\xe2\x93\x91"},
{9400,"\xe2\x92\xb8","\xe2\x93\x92"},
{9401,"\xe2\x92\xb9","\xe2\x93\x93"},
{9402,"\xe2\x92\xba","\xe2\x93\x94"},
{9403,"\xe2\x92\xbb","\xe2\x93\x95"},
{9404,"\xe2\x92\xbc","\xe2\x93\x96"},
{9405,"\xe2\x92\xbd","\xe2\x93\x97"},
{9406,"\xe2\x92\xbe","\xe2\x93\x98"},
{9407,"\xe2\x92\xbf","\xe2\x93\x99"},
{9408,"\xe2\x93\x80","\xe2\x93\x9a"},
{9409,"\xe2\x93\x81","\xe2\x93\x9b"},
{9410,"\xe2\x93\x82","\xe2\x93\x9c"},
{9411,"\xe2\x93\x83","\xe2\x93\x9d"},
{9412,"\xe2\x93\x84","\xe2\x93\x9e"},
{9413,"\xe2\x93\x85","\xe2\x93\x9f"},
{9414,"\xe2\x93\x86","\xe2\x93\xa0"},
{9415,"\xe2\x93\x87","\xe2\x93\xa1"},
{9416,"\xe2\x93\x88","\xe2\x93\xa2"},
{9417,"\xe2\x93\x89","\xe2\x93\xa3"},
{9418,"\xe2\x93\x8a","\xe2\x93\xa4"},
{9419,"\xe2\x93\x8b","\xe2\x93\xa5"},
{9420,"\xe2\x93\x8c","\xe2\x93\xa6"},
{9421,"\xe2\x93\x8d","\xe2\x93\xa7"},
{9422,"\xe2\x93\x8e","\xe2\x93\xa8"},
{9423,"\xe2\x93\x8f","\xe2\x93\xa9"},
{9424,"\xe2\x92\xb6","\xe2\x93\x90"},
{9425,"\xe2\x92\xb7","\xe2\x93\x91"},
{9426,"\xe2\x92\xb8","\xe2\x93\x92"},
{9427,"\xe2\x92\xb9","\xe2\x93\x93"},
{9428,"\xe2\x92\xba","\xe2\x93\x94"},
{9429,"\xe2\x92\xbb","\xe2\x93\x95"},
{9430,"\xe2\x92\xbc","\xe2\x93\x96"},
{9431,"\xe2\x92\xbd","\xe2\x93\x97"},
{9432,"\xe2\x92\xbe","\xe2\x93\x98"},
{9433,"\xe2\x92\xbf","\xe2\x93\x99"},
{9434,"\xe2\x93\x80","\xe2\x93\x9a"},
{9435,"\xe2\x93\x81","\xe2\x93\x9b"},
{9436,"\xe2\x93\x82","\xe2\x93\x9c"},
{9437,"\xe2\x93\x83","\xe2\x93\x9d"},
{9438,"\xe2\x93\x84","\xe2\x93\x9e"},
{9439,"\xe2\x93\x85","\xe2\x93\x9f"},
{9440,"\xe2\x93\x86","\xe2\x93\xa0"},
{9441,"\xe2\x93\x87","\xe2\x93\xa1"},
{9442,"\xe2\x93\x88","\xe2\x93\xa2"},
{9443,"\xe2\x93\x89","\xe2\x93\xa3"},
{9444,"\xe2\x93\x8a","\xe2\x93\xa4"},
{9445,"\xe2\x93\x8b","\xe2\x93\xa5"},
{9446,"\xe2\x93\x8c","\xe2\x93\xa6"},
{9447,"\xe2\x93\x8d","\xe2\x93\xa7"},
{9448,"\xe2\x93\x8e","\xe2\x93\xa8"},
{9449,"\xe2\x93\x8f","\xe2\x93\xa9"},
{11264,"\xe2\xb0\x80","\xe2\xb0\xb0"},
{11265,"\xe2\xb0\x81","\xe2\xb0\xb1"},
{11266,"\xe2\xb0\x82","\xe2\xb0\xb2"},
{11267,"\xe2\xb0\x83","\xe2\xb0\xb3"},
{11268,"\xe2\xb0\x84","\xe2\xb0\xb4"},
{11269,"\xe2\xb0\x85","\xe2\xb0\xb5"},
{11270,"\xe2\xb0\x86","\xe2\xb0\xb6"},
{11271,"\xe2\xb0\x87","\xe2\xb0\xb7"},
{11272,"\xe2\xb0\x88","\xe2\xb0\xb8"},
{11273,"\xe2\xb0\x89","\xe2\xb0\xb9"},
{11274,"\xe2\xb0\x8a","\xe2\xb0\xba"},
{11275,"\xe2\xb0\x8b","\xe2\xb0\xbb"},
{11276,"\xe2\xb0\x8c","\xe2\xb0\xbc"},
{11277,"\xe2\xb0\x8d","\xe2\xb0\xbd"},
{11278,"\xe2\xb0\x8e","\xe2\xb0\xbe"},
{11279,"\xe2\xb0\x8f","\xe2\xb0\xbf"},
{11280,"\xe2\xb0\x90","\xe2\xb1\x80"},
{11281,"\xe2\xb0\x91","\xe2\xb1\x81"},
{11282,"\xe2\xb0\x92","\xe2\xb1\x82"},
{11283,"\xe2\xb0\x93","\xe2\xb1\x83"},
{11284,"\xe2\xb0\x94","\xe2\xb1\x84"},
{11285,"\xe2\xb0\x95","\xe2\xb1\x85"},
{11286,"\xe2\xb0\x96","\xe2\xb1\x86"},
{11287,"\xe2\xb0\x97","\xe2\xb1\x87"},
{11288,"\xe2\xb0\x98","\xe2\xb1\x88"},
{11289,"\xe2\xb0\x99","\xe2\xb1\x89"},
{11290,"\xe2\xb0\x9a","\xe2\xb1\x8a"},
{11291,"\xe2\xb0\x9b","\xe2\xb1\x8b"},
{11292,"\xe2\xb0\x9c","\xe2\xb1\x8c"},
{11293,"\xe2\xb0\x9d","\xe2\xb1\x8d"},
{11294,"\xe2\xb0\x9e","\xe2\xb1\x8e"},
{11295,"\xe2\xb0\x9f","\xe2\xb1\x8f"},
{11296,"\xe2\xb0\xa0","\xe2\xb1\x90"},
{11297,"\xe2\xb0\xa1","\xe2\xb1\x91"},
{11298,"\xe2\xb0\xa2","\xe2\xb1\x92"},
{11299,"\xe2\xb0\xa3","\xe2\xb1\x93"},
{11300,"\xe2\xb0\xa4","\xe2\xb1\x94"},
{11301,"\xe2\xb0\xa5","\xe2\xb1\x95"},
{11302,"\xe2\xb0\xa6","\xe2\xb1\x96"},
{11303,"\xe2\xb0\xa7","\xe2\xb1\x97"},
{11304,"\xe2\xb0\xa8","\xe2\xb1\x98"},
{11305,"\xe2\xb0\xa9","\xe2\xb1\x99"},
{11306,"\xe2\xb0\xaa","\xe2\xb1\x9a"},
{11307,"\xe2\xb0\xab","\xe2\xb1\x9b"},
{11308,"\xe2\xb0\xac","\xe2\xb1\x9c"},
{11309,"\xe2\xb0\xad","\xe2\xb1\x9d"},
{11310,"\xe2\xb0\xae","\xe2\xb1\x9e"},
{11311,"\xe2\xb0\xaf","\xe2\xb1\x9f"},
{11312,"\xe2\xb0\x80","\xe2\xb0\xb0"},
{11313,"\xe2\xb0\x81","\xe2\xb0\xb1"},
{11314,"\xe2\xb0\x82","\xe2\xb0\xb2"},
{11315,"\xe2\xb0\x83","\xe2\xb0\xb3"},
{11316,"\xe2\xb0\x84","\xe2\xb0\xb4"},
{11317,"\xe2\xb0\x85","\xe2\xb0\xb5"},
{11318,"\xe2\xb0\x86","\xe2\xb0\xb6"},
{11319,"\xe2\xb0\x87","\xe2\xb0\xb7"},
{11320,"\xe2\xb0\x88","\xe2\xb0\xb8"},
{11321,"\xe2\xb0\x89","\xe2\xb0\xb9"},
{11322,"\xe2\xb0\x8a","\xe2\xb0\xba"},
{11323,"\xe2\xb0\x8b","\xe2\xb0\xbb"},
{11324,"\xe2\xb0\x8c","\xe2\xb0\xbc"},
{11325,"\xe2\xb0\x8d","\xe2\xb0\xbd"},
{11326,"\xe2\xb0\x8e","\xe2\xb0\xbe"},
{11327,"\xe2\xb0\x8f","\xe2\xb0\xbf"},
{11328,"\xe2\xb0\x90","\xe2\xb1\x80"},
{11329,"\xe2\xb0\x91","\xe2\xb1\x81"},
{11330,"\xe2\xb0\x92","\xe2\xb1\x82"},
{11331,"\xe2\xb0\x93","\xe2\xb1\x83"},
{11332,"\xe2\xb0\x94","\xe2\xb1\x84"},
{11333,"\xe2\xb0\x95","\xe2\xb1\x85"},
{11334,"\xe2\xb0\x96","\xe2\xb1\x86"},
{11335,"\xe2\xb0\x97","\xe2\xb1\x87"},
{11336,"\xe2\xb0\x98","\xe2\xb1\x88"},
{11337,"\xe2\xb0\x99","\xe2\xb1\x89"},
{11338,"\xe2\xb0\x9a","\xe2\xb1\x8a"},
{11339,"\xe2\xb0\x9b","\xe2\xb1\x8b"},
{11340,"\xe2\xb0\x9c","\xe2\xb1\x8c"},
{11341,"\xe2\xb0\x9d","\xe2\xb1\x8d"},
{11342,"\xe2\xb0\x9e","\xe2\xb1\x8e"},
{11343,"\xe2\xb0\x9f","\xe2\xb1\x8f"},
{11344,"\xe2\xb0\xa0","\xe2\xb1\x90"},
{11345,"\xe2\xb0\xa1","\xe2\xb1\x91"},
{11346,"\xe2\xb0\xa2","\xe2\xb1\x92"},
{11347,"\xe2\xb0\xa3","\xe2\xb1\x93"},
{11348,"\xe2\xb0\xa4","\xe2\xb1\x94"},
{11349,"\xe2\xb0\xa5","\xe2\xb1\x95"},
{11350,"\xe2\xb0\xa6","\xe2\xb1\x96"},
{11351,"\xe2\xb0\xa7","\xe2\xb1\x97"},
{11352,"\xe2\xb0\xa8","\xe2\xb1\x98"},
{11353,"\xe2\xb0\xa9","\xe2\xb1\x99"},
{11354,"\xe2\xb0\xaa","\xe2\xb1\x9a"},
{11355,"\xe2\xb0\xab","\xe2\xb1\x9b"},
{11356,"\xe2\xb0\xac","\xe2\xb1\x9c"},
{11357,"\xe2\xb0\xad","\xe2\xb1\x9d"},
{11358,"\xe2\xb0\xae","\xe2\xb1\x9e"},
{11359,"\xe2\xb0\xaf","\xe2\xb1\x9f"},
{11360,"\xe2\xb1\xa0","\xe2\xb1\xa1"},
{11361,"\xe2\xb1\xa0","\xe2\xb1\xa1"},
{11362,"\xe2\xb1\xa2","\xc9\xab"},
{11363,"\xe2\xb1\xa3","\xe1\xb5\xbd"},
{11364,"\xe2\xb1\xa4","\xc9\xbd"},
{11365,"\xc8\xba","\xe2\xb1\xa5"},
{11366,"\xc8\xbe","\xe2\xb1\xa6"},
{11367,"\xe2\xb1\xa7","\xe2\xb1\xa8"},
{11368,"\xe2\xb1\xa7","\xe2\xb1\xa8"},
{11369,"\xe2\xb1\xa9","\xe2\xb1\xaa"},
{11370,"\xe2\xb1\xa9","\xe2\xb1\xaa"},
{11371,"\xe2\xb1\xab","\xe2\xb1\xac"},
{11372,"\xe2\xb1\xab","\xe2\xb1\xac"},
{11373,"\xe2\xb1\xad","\xc9\x91"},
{11374,"\xe2\xb1\xae","\xc9\xb1"},
{11375,"\xe2\xb1\xaf","\xc9\x90"},
{11376,"\xe2\xb1\xb0","\xc9\x92"},
{11378,"\xe2\xb1\xb2","\xe2\xb1\xb3"},
{11379,"\xe2\xb1\xb2","\xe2\xb1\xb3"},
{11381,"\xe2\xb1\xb5","\xe2\xb1\xb6"},
{11382,"\xe2\xb1\xb5","\xe2\xb1\xb6"},
{11390,"\xe2\xb1\xbe","\xc8\xbf"},
{11391,"\xe2\xb1\xbf","\xc9\x80"},
{11392,"\xe2\xb2\x80","\xe2\xb2\x81"},
{11393,"\xe2\xb2\x80","\xe2\xb2\x81"},
{11394,"\xe2\xb2\x82","\xe2\xb2\x83"},
{11395,"\xe2\xb2\x82","\xe2\xb2\x83"},
{11396,"\xe2\xb2\x84","\xe2\xb2\x85"},
{11397,"\xe2\xb2\x84","\xe2\xb2\x85"},
{11398,"\xe2\xb2\x86","\xe2\xb2\x87"},
{11399,"\xe2\xb2\x86","\xe2\xb2\x87"},
{11400,"\xe2\xb2\x88","\xe2\xb2\x89"},
{11401,"\xe2\xb2\x88","\xe2\xb2\x89"},
{11402,"\xe2\xb2\x8a","\xe2\xb2\x8b"},
{11403,"\xe2\xb2\x8a","\xe2\xb2\x8b"},
{11404,"\xe2\xb2\x8c","\xe2\xb2\x8d"},
{11405,"\xe2\xb2\x8c","\xe2\xb2\x8d"},
{11406,"\xe2\xb2\x8e","\xe2\xb2\x8f"},
{11407,"\xe2\xb2\x8e","\xe2\xb2\x8f"},
{11408,"\xe2\xb2\x90","\xe2\xb2\x91"},
{11409,"\xe2\xb2\x90","\xe2\xb2\x91"},
{11410,"\xe2\xb2\x92","\xe2\xb2\x93"},
{11411,"\xe2\xb2\x92","\xe2\xb2\x93"},
{11412,"\xe2\xb2\x94","\xe2\xb2\x95"},
{11413,"\xe2\xb2\x94","\xe2\xb2\x95"},
{11414,"\xe2\xb2\x96","\xe2\xb2\x97"},
{11415,"\xe2\xb2\x96","\xe2\xb2\x97"},
{11416,"\xe2\xb2\x98","\xe2\xb2\x99"},
{11417,"\xe2\xb2\x98","\xe2\xb2\x99"},
{11418,"\xe2\xb2\x9a","\xe2\xb2\x9b"},
{11419,"\xe2\xb2\x9a","\xe2\xb2\x9b"},
{11420,"\xe2\xb2\x9c","\xe2\xb2\x9d"},
{11421,"\xe2\xb2\x9c","\xe2\xb2\x9d"},
{11422,"\xe2\xb2\x9e","\xe2\xb2\x9f"},
{11423,"\xe2\xb2\x9e","\xe2\xb2\x9f"},
{11424,"\xe2\xb2\xa0","\xe2\xb2\xa1"},
{11425,"\xe2\xb2\xa0","\xe2\xb2\xa1"},
{11426,"\xe2\xb2\xa2","\xe2\xb2\xa3"},
{11427,"\xe2\xb2\xa2","\xe2\xb2\xa3"},
{11428,"\xe2\xb2\xa4","\xe2\xb2\xa5"},
{11429,"\xe2\xb2\xa4","\xe2\xb2\xa5"},
{11430,"\xe2\xb2\xa6","\xe2\xb2\xa7"},
{11431,"\xe2\xb2\xa6","\xe2\xb2\xa7"},
{11432,"\xe2\xb2\xa8","\xe2\xb2\xa9"},
{11433,"\xe2\xb2\xa8","\xe2\xb2\xa9"},
{11434,"\xe2\xb2\xaa","\xe2\xb2\xab"},
{11435,"\xe2\xb2\xaa","\xe2\xb2\xab"},
{11436,"\xe2\xb2\xac","\xe2\xb2\xad"},
{11437,"\xe2\xb2\xac","\xe2\xb2\xad"},
{11438,"\xe2\xb2\xae","\xe2\xb2\xaf"},
{11439,"\xe2\xb2\xae","\xe2\xb2\xaf"},
{11440,"\xe2\xb2\xb0","\xe2\xb2\xb1"},
{11441,"\xe2\xb2\xb0","\xe2\xb2\xb1"},
{11442,"\xe2\xb2\xb2","\xe2\xb2\xb3"},
{11443,"\xe2\xb2\xb2","\xe2\xb2\xb3"},
{11444,"\xe2\xb2\xb4","\xe2\xb2\xb5"},
{11445,"\xe2\xb2\xb4","\xe2\xb2\xb5"},
{11446,"\xe2\xb2\xb6","\xe2\xb2\xb7"},
{11447,"\xe2\xb2\xb6","\xe2\xb2\xb7"},
{11448,"\xe2\xb2\xb8","\xe2\xb2\xb9"},
{11449,"\xe2\xb2\xb8","\xe2\xb2\xb9"},
{11450,"\xe2\xb2\xba","\xe2\xb2\xbb"},
{11451,"\xe2\xb2\xba","\xe2\xb2\xbb"},
{11452,"\xe2\xb2\xbc","\xe2\xb2\xbd"},
{11453,"\xe2\xb2\xbc","\xe2\xb2\xbd"},
{11454,"\xe2\xb2\xbe","\xe2\xb2\xbf"},
{11455,"\xe2\xb2\xbe","\xe2\xb2\xbf"},
{11456,"\xe2\xb3\x80","\xe2\xb3\x81"},
{11457,"\xe2\xb3\x80","\xe2\xb3\x81"},
{11458,"\xe2\xb3\x82","\xe2\xb3\x83"},
{11459,"\xe2\xb3\x82","\xe2\xb3\x83"},
{11460,"\xe2\xb3\x84","\xe2\xb3\x85"},
{11461,"\xe2\xb3\x84","\xe2\xb3\x85"},
{11462,"\xe2\xb3\x86","\xe2\xb3\x87"},
{11463,"\xe2\xb3\x86","\xe2\xb3\x87"},
{11464,"\xe2\xb3\x88","\xe2\xb3\x89"},
{11465,"\xe2\xb3\x88","\xe2\xb3\x89"},
{11466,"\xe2\xb3\x8a","\xe2\xb3\x8b"},
{11467,"\xe2\xb3\x8a","\xe2\xb3\x8b"},
{11468,"\xe2\xb3\x8c","\xe2\xb3\x8d"},
{11469,"\xe2\xb3\x8c","\xe2\xb3\x8d"},
{11470,"\xe2\xb3\x8e","\xe2\xb3\x8f"},
{11471,"\xe2\xb3\x8e","\xe2\xb3\x8f"},
{11472,"\xe2\xb3\x90","\xe2\xb3\x91"},
{11473,"\xe2\xb3\x90","\xe2\xb3\x91"},
{11474,"\xe2\xb3\x92","\xe2\xb3\x93"},
{11475,"\xe2\xb3\x92","\xe2\xb3\x93"},
{11476,"\xe2\xb3\x94","\xe2\xb3\x95"},
{11477,"\xe2\xb3\x94","\xe2\xb3\x95"},
{11478,"\xe2\xb3\x96","\xe2\xb3\x97"},
{11479,"\xe2\xb3\x96","\xe2\xb3\x97"},
{11480,"\xe2\xb3\x98","\xe2\xb3\x99"},
{11481,"\xe2\xb3\x98","\xe2\xb3\x99"},
{11482,"\xe2\xb3\x9a","\xe2\xb3\x9b"},
{11483,"\xe2\xb3\x9a","\xe2\xb3\x9b"},
{11484,"\xe2\xb3\x9c","\xe2\xb3\x9d"},
{11485,"\xe2\xb3\x9c","\xe2\xb3\x9d"},
{11486,"\xe2\xb3\x9e","\xe2\xb3\x9f"},
{11487,"\xe2\xb3\x9e","\xe2\xb3\x9f"},
{11488,"\xe2\xb3\xa0","\xe2\xb3\xa1"},
{11489,"\xe2\xb3\xa0","\xe2\xb3\xa1"},
{11490,"\xe2\xb3\xa2","\xe2\xb3\xa3"},
{11491,"\xe2\xb3\xa2","\xe2\xb3\xa3"},
{11499,"\xe2\xb3\xab","\xe2\xb3\xac"},
{11500,"\xe2\xb3\xab","\xe2\xb3\xac"},
{11501,"\xe2\xb3\xad","\xe2\xb3\xae"},
{11502,"\xe2\xb3\xad","\xe2\xb3\xae"},
{11506,"\xe2\xb3\xb2","\xe2\xb3\xb3"},
{11507,"\xe2\xb3\xb2","\xe2\xb3\xb3"},
{11520,"\xe1\x82\xa0","\xe2\xb4\x80"},
{11521,"\xe1\x82\xa1","\xe2\xb4\x81"},
{11522,"\xe1\x82\xa2","\xe2\xb4\x82"},
{11523,"\xe1\x82\xa3","\xe2\xb4\x83"},
{11524,"\xe1\x82\xa4","\xe2\xb4\x84"},
{11525,"\xe1\x82\xa5","\xe2\xb4\x85"},
{11526,"\xe1\x82\xa6","\xe2\xb4\x86"},
{11527,"\xe1\x82\xa7","\xe2\xb4\x87"},
{11528,"\xe1\x82\xa8","\xe2\xb4\x88"},
{11529,"\xe1\x82\xa9","\xe2\xb4\x89"},
{11530,"\xe1\x82\xaa","\xe2\xb4\x8a"},
{11531,"\xe1\x82\xab","\xe2\xb4\x8b"},
{11532,"\xe1\x82\xac","\xe2\xb4\x8c"},
{11533,"\xe1\x82\xad","\xe2\xb4\x8d"},
{11534,"\xe1\x82\xae","\xe2\xb4\x8e"},
{11535,"\xe1\x82\xaf","\xe2\xb4\x8f"},
{11536,"\xe1\x82\xb0","\xe2\xb4\x90"},
{11537,"\xe1\x82\xb1","\xe2\xb4\x91"},
{11538,"\xe1\x82\xb2","\xe2\xb4\x92"},
{11539,"\xe1\x82\xb3","\xe2\xb4\x93"},
{11540,"\xe1\x82\xb4","\xe2\xb4\x94"},
{11541,"\xe1\x82\xb5","\xe2\xb4\x95"},
{11542,"\xe1\x82\xb6","\xe2\xb4\x96"},
{11543,"\xe1\x82\xb7","\xe2\xb4\x97"},
{11544,"\xe1\x82\xb8","\xe2\xb4\x98"},
{11545,"\xe1\x82\xb9","\xe2\xb4\x99"},
{11546,"\xe1\x82\xba","\xe2\xb4\x9a"},
{11547,"\xe1\x82\xbb","\xe2\xb4\x9b"},
{11548,"\xe1\x82\xbc","\xe2\xb4\x9c"},
{11549,"\xe1\x82\xbd","\xe2\xb4\x9d"},
{11550,"\xe1\x82\xbe","\xe2\xb4\x9e"},
{11551,"\xe1\x82\xbf","\xe2\xb4\x9f"},
{11552,"\xe1\x83\x80","\xe2\xb4\xa0"},
{11553,"\xe1\x83\x81","\xe2\xb4\xa1"},
{11554,"\xe1\x83\x82","\xe2\xb4\xa2"},
{11555,"\xe1\x83\x83","\xe2\xb4\xa3"},
{11556,"\xe1\x83\x84","\xe2\xb4\xa4"},
{11557,"\xe1\x83\x85","\xe2\xb4\xa5"},
{11559,"\xe1\x83\x87","\xe2\xb4\xa7"},
{11565,"\xe1\x83\x8d","\xe2\xb4\xad"},
{42560,"\xea\x99\x80","\xea\x99\x81"},
{42561,"\xea\x99\x80","\xea\x99\x81"},
{42562,"\xea\x99\x82","\xea\x99\x83"},
{42563,"\xea\x99\x82","\xea\x99\x83"},
{42564,"\xea\x99\x84","\xea\x99\x85"},
{42565,"\xea\x99\x84","\xea\x99\x85"},
{42566,"\xea\x99\x86","\xea\x99\x87"},
{42567,"\xea\x99\x86","\xea\x99\x87"},
{42568,"\xea\x99\x88","\xea\x99\x89"},
{42569,"\xea\x99\x88","\xea\x99\x89"},
{42570,"\xea\x99\x8a","\xea\x99\x8b"},
{42571,"\xea\x99\x8a","\xea\x99\x8b"},
{42572,"\xea\x99\x8c","\xea\x99\x8d"},
{42573,"\xea\x99\x8c","\xea\x99\x8d"},
{42574,"\xea\x99\x8e","\xea\x99\x8f"},
{42575,"\xea\x99\x8e","\xea\x99\x8f"},
{42576,"\xea\x99\x90","\xea\x99\x91"},
{42577,"\xea\x99\x90","\xea\x99\x91"},
{42578,"\xea\x99\x92","\xea\x99\x93"},
{42579,"\xea\x99\x92","\xea\x99\x93"},
{42580,"\xea\x99\x94","\xea\x99\x95"},
{42581,"\xea\x99\x94","\xea\x99\x95"},
{42582,"\xea\x99\x96","\xea\x99\x97"},
{42583,"\xea\x99\x96","\xea\x99\x97"},
{42584,"\xea\x99\x98","\xea\x99\x99"},
{42585,"\xea\x99\x98","\xea\x99\x99"},
{42586,"\xea\x99\x9a","\xea\x99\x9b"},
{42587,"\xea\x99\x9a","\xea\x99\x9b"},
{42588,"\xea\x99\x9c","\xea\x99\x9d"},
{42589,"\xea\x99\x9c","\xea\x99\x9d"},
{42590,"\xea\x99\x9e","\xea\x99\x9f"},
{42591,"\xea\x99\x9e","\xea\x99\x9f"},
{42592,"\xea\x99\xa0","\xea\x99\xa1"},
{42593,"\xea\x99\xa0","\xea\x99\xa1"},
{42594,"\xea\x99\xa2","\xea\x99\xa3"},
{42595,"\xea\x99\xa2","\xea\x99\xa3"},
{42596,"\xea\x99\xa4","\xea\x99\xa5"},
{42597,"\xea\x99\xa4","\xea\x99\xa5"},
{42598,"\xea\x99\xa6","\xea\x99\xa7"},
{42599,"\xea\x99\xa6","\xea\x99\xa7"},
{42600,"\xea\x99\xa8","\xea\x99\xa9"},
{42601,"\xea\x99\xa8","\xea\x99\xa9"},
{42602,"\xea\x99\xaa","\xea\x99\xab"},
{42603,"\xea\x99\xaa","\xea\x99\xab"},
{42604,"\xea\x99\xac","\xea\x99\xad"},
{42605,"\xea\x99\xac","\xea\x99\xad"},
{42624,"\xea\x9a\x80","\xea\x9a\x81"},
{42625,"\xea\x9a\x80","\xea\x9a\x81"},
{42626,"\xea\x9a\x82","\xea\x9a\x83"},
{42627,"\xea\x9a\x82","\xea\x9a\x83"},
{42628,"\xea\x9a\x84","\xea\x9a\x85"},
{42629,"\xea\x9a\x84","\xea\x9a\x85"},
{42630,"\xea\x9a\x86","\xea\x9a\x87"},
{42631,"\xea\x9a\x86","\xea\x9a\x87"},
{42632,"\xea\x9a\x88","\xea\x9a\x89"},
{42633,"\xea\x9a\x88","\xea\x9a\x89"},
{42634,"\xea\x9a\x8a","\xea\x9a\x8b"},
{42635,"\xea\x9a\x8a","\xea\x9a\x8b"},
{42636,"\xea\x9a\x8c","\xea\x9a\x8d"},
{42637,"\xea\x9a\x8c","\xea\x9a\x8d"},
{42638,"\xea\x9a\x8e","\xea\x9a\x8f"},
{42639,"\xea\x9a\x8e","\xea\x9a\x8f"},
{42640,"\xea\x9a\x90","\xea\x9a\x91"},
{42641,"\xea\x9a\x90","\xea\x9a\x91"},
{42642,"\xea\x9a\x92","\xea\x9a\x93"},
{42643,"\xea\x9a\x92","\xea\x9a\x93"},
{42644,"\xea\x9a\x94","\xea\x9a\x95"},
{42645,"\xea\x9a\x94","\xea\x9a\x95"},
{42646,"\xea\x9a\x96","\xea\x9a\x97"},
{42647,"\xea\x9a\x96","\xea\x9a\x97"},
{42648,"\xea\x9a\x98","\xea\x9a\x99"},
{42649,"\xea\x9a\x98","\xea\x9a\x99"},
{42650,"\xea\x9a\x9a","\xea\x9a\x9b"},
{42651,"\xea\x9a\x9a","\xea\x9a\x9b"},
{42786,"\xea\x9c\xa2","\xea\x9c\xa3"},
{42787,"\xea\x9c\xa2","\xea\x9c\xa3"},
{42788,"\xea\x9c\xa4","\xea\x9c\xa5"},
{42789,"\xea\x9c\xa4","\xea\x9c\xa5"},
{42790,"\xea\x9c\xa6","\xea\x9c\xa7"},
{42791,"\xea\x9c\xa6","\xea\x9c\xa7"},
{42792,"\xea\x9c\xa8","\xea\x9c\xa9"},
{42793,"\xea\x9c\xa8","\xea\x9c\xa9"},
{42794,"\xea\x9c\xaa","\xea\x9c\xab"},
{42795,"\xea\x9c\xaa","\xea\x9c\xab"},
{42796,"\xea\x9c\xac","\xea\x9c\xad"},
{42797,"\xea\x9c\xac","\xea\x9c\xad"},
{42798,"\xea\x9c\xae","\xea\x9c\xaf"},
{42799,"\xea\x9c\xae","\xea\x9c\xaf"},
{42802,"\xea\x9c\xb2","\xea\x9c\xb3"},
{42803,"\xea\x9c\xb2","\xea\x9c\xb3"},
{42804,"\xea\x9c\xb4","\xea\x9c\xb5"},
{42805,"\xea\x9c\xb4","\xea\x9c\xb5"},
{42806,"\xea\x9c\xb6","\xea\x9c\xb7"},
{42807,"\xea\x9c\xb6","\xea\x9c\xb7"},
{42808,"\xea\x9c\xb8","\xea\x9c\xb9"},
{42809,"\xea\x9c\xb8","\xea\x9c\xb9"},
{42810,"\xea\x9c\xba","\xea\x9c\xbb"},
{42811,"\xea\x9c\xba","\xea\x9c\xbb"},
{42812,"\xea\x9c\xbc","\xea\x9c\xbd"},
{42813,"\xea\x9c\xbc","\xea\x9c\xbd"},
{42814,"\xea\x9c\xbe","\xea\x9c\xbf"},
{42815,"\xea\x9c\xbe","\xea\x9c\xbf"},
{42816,"\xea\x9d\x80","\xea\x9d\x81"},
{42817,"\xea\x9d\x80","\xea\x9d\x81"},
{42818,"\xea\x9d\x82","\xea\x9d\x83"},
{42819,"\xea\x9d\x82","\xea\x9d\x83"},
{42820,"\xea\x9d\x84","\xea\x9d\x85"},
{42821,"\xea\x9d\x84","\xea\x9d\x85"},
{42822,"\xea\x9d\x86","\xea\x9d\x87"},
{42823,"\xea\x9d\x86","\xea\x9d\x87"},
{42824,"\xea\x9d\x88","\xea\x9d\x89"},
{42825,"\xea\x9d\x88","\xea\x9d\x89"},
{42826,"\xea\x9d\x8a","\xea\x9d\x8b"},
{42827,"\xea\x9d\x8a","\xea\x9d\x8b"},
{42828,"\xea\x9d\x8c","\xea\x9d\x8d"},
{42829,"\xea\x9d\x8c","\xea\x9d\x8d"},
{42830,"\xea\x9d\x8e","\xea\x9d\x8f"},
{42831,"\xea\x9d\x8e","\xea\x9d\x8f"},
{42832,"\xea\x9d\x90","\xea\x9d\x91"},
{42833,"\xea\x9d\x90","\xea\x9d\x91"},
{42834,"\xea\x9d\x92","\xea\x9d\x93"},
{42835,"\xea\x9d\x92","\xea\x9d\x93"},
{42836,"\xea\x9d\x94","\xea\x9d\x95"},
{42837,"\xea\x9d\x94","\xea\x9d\x95"},
{42838,"\xea\x9d\x96","\xea\x9d\x97"},
{42839,"\xea\x9d\x96","\xea\x9d\x97"},
{42840,"\xea\x9d\x98","\xea\x9d\x99"},
{42841,"\xea\x9d\x98","\xea\x9d\x99"},
{42842,"\xea\x9d\x9a","\xea\x9d\x9b"},
{42843,"\xea\x9d\x9a","\xea\x9d\x9b"},
{42844,"\xea\x9d\x9c","\xea\x9d\x9d"},
{42845,"\xea\x9d\x9c","\xea\x9d\x9d"},
{42846,"\xea\x9d\x9e","\xea\x9d\x9f"},
{42847,"\xea\x9d\x9e","\xea\x9d\x9f"},
{42848,"\xea\x9d\xa0","\xea\x9d\xa1"},
{42849,"\xea\x9d\xa0","\xea\x9d\xa1"},
{42850,"\xea\x9d\xa2","\xea\x9d\xa3"},
{42851,"\xea\x9d\xa2","\xea\x9d\xa3"},
{42852,"\xea\x9d\xa4","\xea\x9d\xa5"},
{42853,"\xea\x9d\xa4","\xea\x9d\xa5"},
{42854,"\xea\x9d\xa6","\xea\x9d\xa7"},
{42855,"\xea\x9d\xa6","\xea\x9d\xa7"},
{42856,"\xea\x9d\xa8","\xea\x9d\xa9"},
{42857,"\xea\x9d\xa8","\xea\x9d\xa9"},
{42858,"\xea\x9d\xaa","\xea\x9d\xab"},
{42859,"\xea\x9d\xaa","\xea\x9d\xab"},
{42860,"\xea\x9d\xac","\xea\x9d\xad"},
{42861,"\xea\x9d\xac","\xea\x9d\xad"},
{42862,"\xea\x9d\xae","\xea\x9d\xaf"},
{42863,"\xea\x9d\xae","\xea\x9d\xaf"},
{42873,"\xea\x9d\xb9","\xea\x9d\xba"},
{42874,"\xea\x9d\xb9","\xea\x9d\xba"},
{42875,"\xea\x9d\xbb","\xea\x9d\xbc"},
{42876,"\xea\x9d\xbb","\xea\x9d\xbc"},
{42877,"\xea\x9d\xbd","\xe1\xb5\xb9"},
{42878,"\xea\x9d\xbe","\xea\x9d\xbf"},
{42879,"\xea\x9d\xbe","\xea\x9d\xbf"},
{42880,"\xea\x9e\x80","\xea\x9e\x81"},
{42881,"\xea\x9e\x80","\xea\x9e\x81"},
{42882,"\xea\x9e\x82","\xea\x9e\x83"},
{42883,"\xea\x9e\x82","\xea\x9e\x83"},
{42884,"\xea\x9e\x84","\xea\x9e\x85"},
{42885,"\xea\x9e\x84","\xea\x9e\x85"},
{42886,"\xea\x9e\x86","\xea\x9e\x87"},
{42887,"\xea\x9e\x86","\xea\x9e\x87"},
{42891,"\xea\x9e\x8b","\xea\x9e\x8c"},
{42892,"\xea\x9e\x8b","\xea\x9e\x8c"},
{42893,"\xea\x9e\x8d","\xc9\xa5"},
{42896,"\xea\x9e\x90","\xea\x9e\x91"},
{42897,"\xea\x9e\x90","\xea\x9e\x91"},
{42898,"\xea\x9e\x92","\xea\x9e\x93"},
{42899,"\xea\x9e\x92","\xea\x9e\x93"},
{42900,"\xea\x9f\x84","\xea\x9e\x94"},
{42902,"\xea\x9e\x96","\xea\x9e\x97"},
{42903,"\xea\x9e\x96","\xea\x9e\x97"},
{42904,"\xea\x9e\x98","\xea\x9e\x99"},
{42905,"\xea\x9e\x98","\xea\x9e\x99"},
{42906,"\xea\x9e\x9a","\xea\x9e\x9b"},
{42907,"\xea\x9e\x9a","\xea\x9e\x9b"},
{42908,"\xea\x9e\x9c","\xea\x9e\x9d"},
{42909,"\xea\x9e\x9c","\xea\x9e\x9d"},
{42910,"\xea\x9e\x9e","\xea\x9e\x9f"},
{42911,"\xea\x9e\x9e","\xea\x9e\x9f"},
{42912,"\xea\x9e\xa0","\xea\x9e\xa1"},
{42913,"\xea\x9e\xa0","\xea\x9e\xa1"},
{42914,"\xea\x9e\xa2","\xea\x9e\xa3"},
{42915,"\xea\x9e\xa2","\xea\x9e\xa3"},
{42916,"\xea\x9e\xa4","\xea\x9e\xa5"},
{42917,"\xea\x9e\xa4","\xea\x9e\xa5"},
{42918,"\xea\x9e\xa6","\xea\x9e\xa7"},
{42919,"\xea\x9e\xa6","\xea\x9e\xa7"},
{42920,"\xea\x9e\xa8","\xea\x9e\xa9"},
{42921,"\xea\x9e\xa8","\xea\x9e\xa9"},
{42922,"\xea\x9e\xaa","\xc9\xa6"},
{42923,"\xea\x9e\xab","\xc9\x9c"},
{42924,"\xea\x9e\xac","\xc9\xa1"},
{42925,"\xea\x9e\xad","\xc9\xac"},
{42926,"\xea\x9e\xae","\xc9\xaa"},
{42928,"\xea\x9e\xb0","\xca\x9e"},
{42929,"\xea\x9e\xb1","\xca\x87"},
{42930,"\xea\x9e\xb2","\xca\x9d"},
{42931,"\xea\x9e\xb3","\xea\xad\x93"},
{42932,"\xea\x9e\xb4","\xea\x9e\xb5"},
{42933,"\xea\x9e\xb4","\xea\x9e\xb5"},
{42934,"\xea\x9e\xb6","\xea\x9e\xb7"},
{42935,"\xea\x9e\xb6","\xea\x9e\xb7"},
{42936,"\xea\x9e\xb8","\xea\x9e\xb9"},
{42937,"\xea\x9e\xb8","\xea\x9e\xb9"},
{42938,"\xea\x9e\xba","\xea\x9e\xbb"},
{42939,"\xea\x9e\xba","\xea\x9e\xbb"},
{42940,"\xea\x9e\xbc","\xea\x9e\xbd"},
{42941,"\xea\x9e\xbc","\xea\x9e\xbd"},
{42942,"\xea\x9e\xbe","\xea\x9e\xbf"},
{42943,"\xea\x9e\xbe","\xea\x9e\xbf"},
{42944,"\xea\x9f\x80","\xea\x9f\x81"},
{42945,"\xea\x9f\x80","\xea\x9f\x81"},
{42946,"\xea\x9f\x82","\xea\x9f\x83"},
{42947,"\xea\x9f\x82","\xea\x9f\x83"},
{42948,"\xea\x9f\x84","\xea\x9e\x94"},
{42949,"\xea\x9f\x85","\xca\x82"},
{42950,"\xea\x9f\x86","\xe1\xb6\x8e"},
{42951,"\xea\x9f\x87","\xea\x9f\x88"},
{42952,"\xea\x9f\x87","\xea\x9f\x88"},
{42953,"\xea\x9f\x89","\xea\x9f\x8a"},
{42954,"\xea\x9f\x89","\xea\x9f\x8a"},
{42955,"\xea\x9f\x8b","\xc9\xa4"},
{42956,"\xea\x9f\x8c","\xea\x9f\x8d"},
{42957,"\xea\x9f\x8c","\xea\x9f\x8d"},
{42958,"\xea\x9f\x8e","\xea\x9f\x8f"},
{42959,"\xea\x9f\x8e","\xea\x9f\x8f"},
{42960,"\xea\x9f\x90","\xea\x9f\x91"},
{42961,"\xea\x9f\x90","\xea\x9f\x91"},
{42962,"\xea\x9f\x92","\xea\x9f\x93"},
{42963,"\xea\x9f\x92","\xea\x9f\x93"},
{42964,"\xea\x9f\x94","\xea\x9f\x95"},
{42965,"\xea\x9f\x94","\xea\x9f\x95"},
{42966,"\xea\x9f\x96","\xea\x9f\x97"},
{42967,"\xea\x9f\x96","\xea\x9f\x97"},
{42968,"\xea\x9f\x98","\xea\x9f\x99"},
{42969,"\xea\x9f\x98","\xea\x9f\x99"},
{42970,"\xea\x9f\x9a","\xea\x9f\x9b"},
{42971,"\xea\x9f\x9a","\xea\x9f\x9b"},
{42972,"\xea\x9f\x9c","\xc6\x9b"},
{42973,"\xea\x9f\x9d","\xc9\xb7"},
{42978,"\xea\x9f\xa2","\xc9\xbc"},
{42997,"\xea\x9f\xb5","\xea\x9f\xb6"},
{42998,"\xea\x9f\xb5","\xea\x9f\xb6"},
{43851,"\xea\xad\xac","\xea\xad\x8b"},
{43852,"\xea\xad\xad","\xea\xad\x8c"},
{43859,"\xea\x9e\xb3","\xea\xad\x93"},
{43884,"\xea\xad\xac","\xea\xad\x8b"},
{43885,"\xea\xad\xad","\xea\xad\x8c"},
{43888,"\xe1\x8e\xa0","\xea\xad\xb0"},
{43889,"\xe1\x8e\xa1","\xea\xad\xb1"},
{43890,"\xe1\x8e\xa2","\xea\xad\xb2"},
{43891,"\xe1\x8e\xa3","\xea\xad\xb3"},
{43892,"\xe1\x8e\xa4","\xea\xad\xb4"},
{43893,"\xe1\x8e\xa5","\xea\xad\xb5"},
{43894,"\xe1\x8e\xa6","\xea\xad\xb6"},
{43895,"\xe1\x8e\xa7","\xea\xad\xb7"},
{43896,"\xe1\x8e\xa8","\xea\xad\xb8"},
{43897,"\xe1\x8e\xa9","\xea\xad\xb9"},
{43898,"\xe1\x8e\xaa","\xea\xad\xba"},
{43899,"\xe1\x8e\xab","\xea\xad\xbb"},
{43900,"\xe1\x8e\xac","\xea\xad\xbc"},
{43901,"\xe1\x8e\xad","\xea\xad\xbd"},
{43902,"\xe1\x8e\xae","\xea\xad\xbe"},
{43903,"\xe1\x8e\xaf","\xea\xad\xbf"},
{43904,"\xe1\x8e\xb0","\xea\xae\x80"},
{43905,"\xe1\x8e\xb1","\xea\xae\x81"},
{43906,"\xe1\x8e\xb2","\xea\xae\x82"},
{43907,"\xe1\x8e\xb3","\xea\xae\x83"},
{43908,"\xe1\x8e\xb4","\xea\xae\x84"},
{43909,"\xe1\x8e\xb5","\xea\xae\x85"},
{43910,"\xe1\x8e\xb6","\xea\xae\x86"},
{43911,"\xe1\x8e\xb7","\xea\xae\x87"},
{43912,"\xe1\x8e\xb8","\xea\xae\x88"},
{43913,"\xe1\x8e\xb9","\xea\xae\x89"},
{43914,"\xe1\x8e\xba","\xea\xae\x8a"},
{43915,"\xe1\x8e\xbb","\xea\xae\x8b"},
{43916,"\xe1\x8e\xbc","\xea\xae\x8c"},
{43917,"\xe1\x8e\xbd","\xea\xae\x8d"},
{43918,"\xe1\x8e\xbe","\xea\xae\x8e"},
{43919,"\xe1\x8e\xbf","\xea\xae\x8f"},
{43920,"\xe1\x8f\x80","\xea\xae\x90"},
{43921,"\xe1\x8f\x81","\xea\xae\x91"},
{43922,"\xe1\x8f\x82","\xea\xae\x92"},
{43923,"\xe1\x8f\x83","\xea\xae\x93"},
{43924,"\xe1\x8f\x84","\xea\xae\x94"},
{43925,"\xe1\x8f\x85","\xea\xae\x95"},
{43926,"\xe1\x8f\x86","\xea\xae\x96"},
{43927,"\xe1\x8f\x87","\xea\xae\x97"},
{43928,"\xe1\x8f\x88","\xea\xae\x98"},
{43929,"\xe1\x8f\x89","\xea\xae\x99"},
{43930,"\xe1\x8f\x8a","\xea\xae\x9a"},
{43931,"\xe1\x8f\x8b","\xea\xae\x9b"},
{43932,"\xe1\x8f\x8c","\xea\xae\x9c"},
{43933,"\xe1\x8f\x8d","\xea\xae\x9d"},
{43934,"\xe1\x8f\x8e","\xea\xae\x9e"},
{43935,"\xe1\x8f\x8f","\xea\xae\x9f"},
{43936,"\xe1\x8f\x90","\xea\xae\xa0"},
{43937,"\xe1\x8f\x91","\xea\xae\xa1"},
{43938,"\xe1\x8f\x92","\xea\xae\xa2"},
{43939,"\xe1\x8f\x93","\xea\xae\xa3"},
{43940,"\xe1\x8f\x94","\xea\xae\xa4"},
{43941,"\xe1\x8f\x95","\xea\xae\xa5"},
{43942,"\xe1\x8f\x96","\xea\xae\xa6"},
{43943,"\xe1\x8f\x97","\xea\xae\xa7"},
{43944,"\xe1\x8f\x98","\xea\xae\xa8"},
{43945,"\xe1\x8f\x99","\xea\xae\xa9"},
{43946,"\xe1\x8f\x9a","\xea\xae\xaa"},
{43947,"\xe1\x8f\x9b","\xea\xae\xab"},
{43948,"\xe1\x8f\x9c","\xea\xae\xac"},
{43949,"\xe1\x8f\x9d","\xea\xae\xad"},
{43950,"\xe1\x8f\x9e","\xea\xae\xae"},
{43951,"\xe1\x8f\x9f","\xea\xae\xaf"},
{43952,"\xe1\x8f\xa0","\xea\xae\xb0"},
{43953,"\xe1\x8f\xa1","\xea\xae\xb1"},
{43954,"\xe1\x8f\xa2","\xea\xae\xb2"},
{43955,"\xe1\x8f\xa3","\xea\xae\xb3"},
{43956,"\xe1\x8f\xa4","\xea\xae\xb4"},
{43957,"\xe1\x8f\xa5","\xea\xae\xb5"},
{43958,"\xe1\x8f\xa6","\xea\xae\xb6"},
{43959,"\xe1\x8f\xa7","\xea\xae\xb7"},
{43960,"\xe1\x8f\xa8","\xea\xae\xb8"},
{43961,"\xe1\x8f\xa9","\xea\xae\xb9"},
{43962,"\xe1\x8f\xaa","\xea\xae\xba"},
{43963,"\xe1\x8f\xab","\xea\xae\xbb"},
{43964,"\xe1\x8f\xac","\xea\xae\xbc"},
{43965,"\xe1\x8f\xad","\xea\xae\xbd"},
{43966,"\xe1\x8f\xae","\xea\xae\xbe"},
{43967,"\xe1\x8f\xaf","\xea\xae\xbf"},
{64256,"\x46\x46","\xef\xac\x80"},
{64257,"\x46\x49","\xef\xac\x81"},
{64258,"\x46\x4c","\xef\xac\x82"},
{64259,"\x46\x46\x49","\xef\xac\x83"},
{64260,"\x46\x46\x4c","\xef\xac\x84"},
{64261,"\x53\x54","\xef\xac\x85"},
{64262,"\x53\x54","\xef\xac\x86"},
{64275,"\xd5\x84\xd5\x86","\xef\xac\x93"},
{64276,"\xd5\x84\xd4\xb5","\xef\xac\x94"},
{64277,"\xd5\x84\xd4\xbb","\xef\xac\x95"},
{64278,"\xd5\x8e\xd5\x86","\xef\xac\x96"},
{64279,"\xd5\x84\xd4\xbd","\xef\xac\x97"},
{65313,"\xef\xbc\xa1","\xef\xbd\x81"},
{65314,"\xef\xbc\xa2","\xef\xbd\x82"},
{65315,"\xef\xbc\xa3","\xef\xbd\x83"},
{65316,"\xef\xbc\xa4","\xef\xbd\x84"},
{65317,"\xef\xbc\xa5","\xef\xbd\x85"},
{65318,"\xef\xbc\xa6","\xef\xbd\x86"},
{65319,"\xef\xbc\xa7","\xef\xbd\x87"},
{65320,"\xef\xbc\xa8","\xef\xbd\x88"},
{65321,"\xef\xbc\xa9","\xef\xbd\x89"},
{65322,"\xef\xbc\xaa","\xef\xbd\x8a"},
{65323,"\xef\xbc\xab","\xef\xbd\x8b"},
{65324,"\xef\xbc\xac","\xef\xbd\x8c"},
{65325,"\xef\xbc\xad","\xef\xbd\x8d"},
{65326,"\xef\xbc\xae","\xef\xbd\x8e"},
{65327,"\xef\xbc\xaf","\xef\xbd\x8f"},
{65328,"\xef\xbc\xb0","\xef\xbd\x90"},
{65329,"\xef\xbc\xb1","\xef\xbd\x91"},
{65330,"\xef\xbc\xb2","\xef\xbd\x92"},
{65331,"\xef\xbc\xb3","\xef\xbd\x93"},
{65332,"\xef\xbc\xb4","\xef\xbd\x94"},
{65333,"\xef\xbc\xb5","\xef\xbd\x95"},
{65334,"\xef\xbc\xb6","\xef\xbd\x96"},
{65335,"\xef\xbc\xb7","\xef\xbd\x97"},
{65336,"\xef\xbc\xb8","\xef\xbd\x98"},
{65337,"\xef\xbc\xb9","\xef\xbd\x99"},
{65338,"\xef\xbc\xba","\xef\xbd\x9a"},
{65345,"\xef\xbc\xa1","\xef\xbd\x81"},
{65346,"\xef\xbc\xa2","\xef\xbd\x82"},
{65347,"\xef\xbc\xa3","\xef\xbd\x83"},
{65348,"\xef\xbc\xa4","\xef\xbd\x84"},
{65349,"\xef\xbc\xa5","\xef\xbd\x85"},
{65350,"\xef\xbc\xa6","\xef\xbd\x86"},
{65351,"\xef\xbc\xa7","\xef\xbd\x87"},
{65352,"\xef\xbc\xa8","\xef\xbd\x88"},
{65353,"\xef\xbc\xa9","\xef\xbd\x89"},
{65354,"\xef\xbc\xaa","\xef\xbd\x8a"},
{65355,"\xef\xbc\xab","\xef\xbd\x8b"},
{65356,"\xef\xbc\xac","\xef\xbd\x8c"},
{65357,"\xef\xbc\xad","\xef\xbd\x8d"},
{65358,"\xef\xbc\xae","\xef\xbd\x8e"},
{65359,"\xef\xbc\xaf","\xef\xbd\x8f"},
{65360,"\xef\xbc\xb0","\xef\xbd\x90"},
{65361,"\xef\xbc\xb1","\xef\xbd\x91"},
{65362,"\xef\xbc\xb2","\xef\xbd\x92"},
{65363,"\xef\xbc\xb3","\xef\xbd\x93"},
{65364,"\xef\xbc\xb4","\xef\xbd\x94"},
{65365,"\xef\xbc\xb5","\xef\xbd\x95"},
{65366,"\xef\xbc\xb6","\xef\xbd\x96"},
{65367,"\xef\xbc\xb7","\xef\xbd\x97"},
{65368,"\xef\xbc\xb8","\xef\xbd\x98"},
{65369,"\xef\xbc\xb9","\xef\xbd\x99"},
{65370,"\xef\xbc\xba","\xef\xbd\x9a"},
{66560,"\xf0\x90\x90\x80","\xf0\x90\x90\xa8"},
{66561,"\xf0\x90\x90\x81","\xf0\x90\x90\xa9"},
{66562,"\xf0\x90\x90\x82","\xf0\x90\x90\xaa"},
{66563,"\xf0\x90\x90\x83","\xf0\x90\x90\xab"},
{66564,"\xf0\x90\x90\x84","\xf0\x90\x90\xac"},
{66565,"\xf0\x90\x90\x85","\xf0\x90\x90\xad"},
{66566,"\xf0\x90\x90\x86","\xf0\x90\x90\xae"},
{66567,"\xf0\x90\x90\x87","\xf0\x90\x90\xaf"},
{66568,"\xf0\x90\x90\x88","\xf0\x90\x90\xb0"},
{66569,"\xf0\x90\x90\x89","\xf0\x90\x90\xb1"},
{66570,"\xf0\x90\x90\x8a","\xf0\x90\x90\xb2"},
{66571,"\xf0\x90\x90\x8b","\xf0\x90\x90\xb3"},
{66572,"\xf0\x90\x90\x8c","\xf0\x90\x90\xb4"},
{66573,"\xf0\x90\x90\x8d","\xf0\x90\x90\xb5"},
{66574,"\xf0\x90\x90\x8e","\xf0\x90\x90\xb6"},
{66575,"\xf0\x90\x90\x8f","\xf0\x90\x90\xb7"},
{66576,"\xf0\x90\x90\x90","\xf0\x90\x90\xb8"},
{66577,"\xf0\x90\x90\x91","\xf0\x90\x90\xb9"},
{66578,"\xf0\x90\x90\x92","\xf0\x90\x90\xba"},
{66579,"\xf0\x90\x90\x93","\xf0\x90\x90\xbb"},
{66580,"\xf0\x90\x90\x94","\xf0\x90\x90\xbc"},
{66581,"\xf0\x90\x90\x95","\xf0\x90\x90\xbd"},
{66582,"\xf0\x90\x90\x96","\xf0\x90\x90\xbe"},
{66583,"\xf0\x90\x90\x97","\xf0\x90\x90\xbf"},
{66584,"\xf0\x90\x90\x98","\xf0\x90\x91\x80"},
{66585,"\xf0\x90\x90\x99","\xf0\x90\x91\x81"},
{66586,"\xf0\x90\x90\x9a","\xf0\x90\x91\x82"},
{66587,"\xf0\x90\x90\x9b","\xf0\x90\x91\x83"},
{66588,"\xf0\x90\x90\x9c","\xf0\x90\x91\x84"},
{66589,"\xf0\x90\x90\x9d","\xf0\x90\x91\x85"},
{66590,"\xf0\x90\x90\x9e","\xf0\x90\x91\x86"},
{66591,"\xf0\x90\x90\x9f","\xf0\x90\x91\x87"},
{66592,"\xf0\x90\x90\xa0","\xf0\x90\x91\x88"},
{66593,"\xf0\x90\x90\xa1","\xf0\x90\x91\x89"},
{66594,"\xf0\x90\x90\xa2","\xf0\x90\x91\x8a"},
{66595,"\xf0\x90\x90\xa3","\xf0\x90\x91\x8b"},
{66596,"\xf0\x90\x90\xa4","\xf0\x90\x91\x8c"},
{66597,"\xf0\x90\x90\xa5","\xf0\x90\x91\x8d"},
{66598,"\xf0\x90\x90\xa6","\xf0\x90\x91\x8e"},
{66599,"\xf0\x90\x90\xa7","\xf0\x90\x91\x8f"},
{66600,"\xf0\x90\x90\x80","\xf0\x90\x90\xa8"},
{66601,"\xf0\x90\x90\x81","\xf0\x90\x90\xa9"},
{66602,"\xf0\x90\x90\x82","\xf0\x90\x90\xaa"},
{66603,"\xf0\x90\x90\x83","\xf0\x90\x90\xab"},
{66604,"\xf0\x90\x90\x84","\xf0\x90\x90\xac"},
{66605,"\xf0\x90\x90\x85","\xf0\x90\x90\xad"},
{66606,"\xf0\x90\x90\x86","\xf0\x90\x90\xae"},
{66607,"\xf0\x90\x90\x87","\xf0\x90\x90\xaf"},
{66608,"\xf0\x90\x90\x88","\xf0\x90\x90\xb0"},
{66609,"\xf0\x90\x90\x89","\xf0\x90\x90\xb1"},
{66610,"\xf0\x90\x90\x8a","\xf0\x90\x90\xb2"},
{66611,"\xf0\x90\x90\x8b","\xf0\x90\x90\xb3"},
{66612,"\xf0\x90\x90\x8c","\xf0\x90\x90\xb4"},
{66613,"\xf0\x90\x90\x8d","\xf0\x90\x90\xb5"},
{66614,"\xf0\x90\x90\x8e","\xf0\x90\x90\xb6"},
{66615,"\xf0\x90\x90\x8f","\xf0\x90\x90\xb7"},
{66616,"\xf0\x90\x90\x90","\xf0\x90\x90\xb8"},
{66617,"\xf0\x90\x90\x91","\xf0\x90\x90\xb9"},
{66618,"\xf0\x90\x90\x92","\xf0\x90\x90\xba"},
{66619,"\xf0\x90\x90\x93","\xf0\x90\x90\xbb"},
{66620,"\xf0\x90\x90\x94","\xf0\x90\x90\xbc"},
{66621,"\xf0\x90\x90\x95","\xf0\x90\x90\xbd"},
{66622,"\xf0\x90\x90\x96","\xf0\x90\x90\xbe"},
{66623,"\xf0\x90\x90\x97","\xf0\x90\x90\xbf"},
{66624,"\xf0\x90\x90\x98","\xf0\x90\x91\x80"},
{66625,"\xf0\x90\x90\x99","\xf0\x90\x91\x81"},
{66626,"\xf0\x90\x90\x9a","\xf0\x90\x91\x82"},
{66627,"\xf0\x90\x90\x9b","\xf0\x90\x91\x83"},
{66628,"\xf0\x90\x90\x9c","\xf0\x90\x91\x84"},
{66629,"\xf0\x90\x90\x9d","\xf0\x90\x91\x85"},
{66630,"\xf0\x90\x90\x9e","\xf0\x90\x91\x86"},
{66631,"\xf0\x90\x90\x9f","\xf0\x90\x91\x87"},
{66632,"\xf0\x90\x90\xa0","\xf0\x90\x91\x88"},
{66633,"\xf0\x90\x90\xa1","\xf0\x90\x91\x89"},
{66634,"\xf0\x90\x90\xa2","\xf0\x90\x91\x8a"},
{66635,"\xf0\x90\x90\xa3","\xf0\x90\x91\x8b"},
{66636,"\xf0\x90\x90\xa4","\xf0\x90\x91\x8c"},
{66637,"\xf0\x90\x90\xa5","\xf0\x90\x91\x8d"},
{66638,"\xf0\x90\x90\xa6","\xf0\x90\x91\x8e"},
{66639,"\xf0\x90\x90\xa7","\xf0\x90\x91\x8f"},
{66736,"\xf0\x90\x92\xb0","\xf0\x90\x93\x98"},
{66737,"\xf0\x90\x92\xb1","\xf0\x90\x93\x99"},
{66738,"\xf0\x90\x92\xb2","\xf0\x90\x93\x9a"},
{66739,"\xf0\x90\x92\xb3","\xf0\x90\x93\x9b"},
{66740,"\xf0\x90\x92\xb4","\xf0\x90\x93\x9c"},
{66741,"\xf0\x90\x92\xb5","\xf0\x90\x93\x9d"},
{66742,"\xf0\x90\x92\xb6","\xf0\x90\x93\x9e"},
{66743,"\xf0\x90\x92\xb7","\xf0\x90\x93\x9f"},
{66744,"\xf0\x90\x92\xb8","\xf0\x90\x93\xa0"},
{66745,"\xf0\x90\x92\xb9","\xf0\x90\x93\xa1"},
{66746,"\xf0\x90\x92\xba","\xf0\x90\x93\xa2"},
{66747,"\xf0\x90\x92\xbb","\xf0\x90\x93\xa3"},
{66748,"\xf0\x90\x92\xbc","\xf0\x90\x93\xa4"},
{66749,"\xf0\x90\x92\xbd","\xf0\x90\x93\xa5"},
{66750,"\xf0\x90\x92\xbe","\xf0\x90\x93\xa6"},
{66751,"\xf0\x90\x92\xbf","\xf0\x90\x93\xa7"},
{66752,"\xf0\x90\x93\x80","\xf0\x90\x93\xa8"},
{66753,"\xf0\x90\x93\x81","\xf0\x90\x93\xa9"},
{66754,"\xf0\x90\x93\x82","\xf0\x90\x93\xaa"},
{66755,"\xf0\x90\x93\x83","\xf0\x90\x93\xab"},
{66756,"\xf0\x90\x93\x84","\xf0\x90\x93\xac"},
{66757,"\xf0\x90\x93\x85","\xf0\x90\x93\xad"},
{66758,"\xf0\x90\x93\x86","\xf0\x90\x93\xae"},
{66759,"\xf0\x90\x93\x87","\xf0\x90\x93\xaf"},
{66760,"\xf0\x90\x93\x88","\xf0\x90\x93\xb0"},
{66761,"\xf0\x90\x93\x89","\xf0\x90\x93\xb1"},
{66762,"\xf0\x90\x93\x8a","\xf0\x90\x93\xb2"},
{66763,"\xf0\x90\x93\x8b","\xf0\x90\x93\xb3"},
{66764,"\xf0\x90\x93\x8c","\xf0\x90\x93\xb4"},
{66765,"\xf0\x90\x93\x8d","\xf0\x90\x93\xb5"},
{66766,"\xf0\x90\x93\x8e","\xf0\x90\x93\xb6"},
{66767,"\xf0\x90\x93\x8f","\xf0\x90\x93\xb7"},
{66768,"\xf0\x90\x93\x90","\xf0\x90\x93\xb8"},
{66769,"\xf0\x90\x93\x91","\xf0\x90\x93\xb9"},
{66770,"\xf0\x90\x93\x92","\xf0\x90\x93\xba"},
{66771,"\xf0\x90\x93\x93","\xf0\x90\x93\xbb"},
{66776,"\xf0\x90\x92\xb0","\xf0\x90\x93\x98"},
{66777,"\xf0\x90\x92\xb1","\xf0\x90\x93\x99"},
{66778,"\xf0\x90\x92\xb2","\xf0\x90\x93\x9a"},
{66779,"\xf0\x90\x92\xb3","\xf0\x90\x93\x9b"},
{66780,"\xf0\x90\x92\xb4","\xf0\x90\x93\x9c"},
{66781,"\xf0\x90\x92\xb5","\xf0\x90\x93\x9d"},
{66782,"\xf0\x90\x92\xb6","\xf0\x90\x93\x9e"},
{66783,"\xf0\x90\x92\xb7","\xf0\x90\x93\x9f"},
{66784,"\xf0\x90\x92\xb8","\xf0\x90\x93\xa0"},
{66785,"\xf0\x90\x92\xb9","\xf0\x90\x93\xa1"},
{66786,"\xf0\x90\x92\xba","\xf0\x90\x93\xa2"},
{66787,"\xf0\x90\x92\xbb","\xf0\x90\x93\xa3"},
{66788,"\xf0\x90\x92\xbc","\xf0\x90\x93\xa4"},
{66789,"\xf0\x90\x92\xbd","\xf0\x90\x93\xa5"},
{66790,"\xf0\x90\x92\xbe","\xf0\x90\x93\xa6"},
{66791,"\xf0\x90\x92\xbf","\xf0\x90\x93\xa7"},
{66792,"\xf0\x90\x93\x80","\xf0\x90\x93\xa8"},
{66793,"\xf0\x90\x93\x81","\xf0\x90\x93\xa9"},
{66794,"\xf0\x90\x93\x82","\xf0\x90\x93\xaa"},
{66795,"\xf0\x90\x93\x83","\xf0\x90\x93\xab"},
{66796,"\xf0\x90\x93\x84","\xf0\x90\x93\xac"},
{66797,"\xf0\x90\x93\x85","\xf0\x90\x93\xad"},
{66798,"\xf0\x90\x93\x86","\xf0\x90\x93\xae"},
{66799,"\xf0\x90\x93\x87","\xf0\x90\x93\xaf"},
{66800,"\xf0\x90\x93\x88","\xf0\x90\x93\xb0"},
{66801,"\xf0\x90\x93\x89","\xf0\x90\x93\xb1"},
{66802,"\xf0\x90\x93\x8a","\xf0\x90\x93\xb2"},
{66803,"\xf0\x90\x93\x8b","\xf0\x90\x93\xb3"},
{66804,"\xf0\x90\x93\x8c","\xf0\x90\x93\xb4"},
{66805,"\xf0\x90\x93\x8d","\xf0\x90\x93\xb5"},
{66806,"\xf0\x90\x93\x8e","\xf0\x90\x93\xb6"},
{66807,"\xf0\x90\x93\x8f","\xf0\x90\x93\xb7"},
{66808,"\xf0\x90\x93\x90","\xf0\x90\x93\xb8"},
{66809,"\xf0\x90\x93\x91","\xf0\x90\x93\xb9"},
{66810,"\xf0\x90\x93\x92","\xf0\x90\x93\xba"},
{66811,"\xf0\x90\x93\x93","\xf0\x90\x93\xbb"},
{66928,"\xf0\x90\x95\xb0","\xf0\x90\x96\x97"},
{66929,"\xf0\x90\x95\xb1","\xf0\x90\x96\x98"},
{66930,"\xf0\x90\x95\xb2","\xf0\x90\x96\x99"},
{66931,"\xf0\x90\x95\xb3","\xf0\x90\x96\x9a"},
{66932,"\xf0\x90\x95\xb4","\xf0\x90\x96\x9b"},
{66933,"\xf0\x90\x95\xb5","\xf0\x90\x96\x9c"},
{66934,"\xf0\x90\x95\xb6","\xf0\x90\x96\x9d"},
{66935,"\xf0\x90\x95\xb7","\xf0\x90\x96\x9e"},
{66936,"\xf0\x90\x95\xb8","\xf0\x90\x96\x9f"},
{66937,"\xf0\x90\x95\xb9","\xf0\x90\x96\xa0"},
{66938,"\xf0\x90\x95\xba","\xf0\x90\x96\xa1"},
{66940,"\xf0\x90\x95\xbc","\xf0\x90\x96\xa3"},
{66941,"\xf0\x90\x95\xbd","\xf0\x90\x96\xa4"},
{66942,"\xf0\x90\x95\xbe","\xf0\x90\x96\xa5"},
{66943,"\xf0\x90\x95\xbf","\xf0\x90\x96\xa6"},
{66944,"\xf0\x90\x96\x80","\xf0\x90\x96\xa7"},
{66945,"\xf0\x90\x96\x81","\xf0\x90\x96\xa8"},
{66946,"\xf0\x90\x96\x82","\xf0\x90\x96\xa9"},
{66947,"\xf0\x90\x96\x83","\xf0\x90\x96\xaa"},
{66948,"\xf0\x90\x96\x84","\xf0\x90\x96\xab"},
{66949,"\xf0\x90\x96\x85","\xf0\x90\x96\xac"},
{66950,"\xf0\x90\x96\x86","\xf0\x90\x96\xad"},
{66951,"\xf0\x90\x96\x87","\xf0\x90\x96\xae"},
{66952,"\xf0\x90\x96\x88","\xf0\x90\x96\xaf"},
{66953,"\xf0\x90\x96\x89","\xf0\x90\x96\xb0"},
{66954,"\xf0\x90\x96\x8a","\xf0\x90\x96\xb1"},
{66956,"\xf0\x90\x96\x8c","\xf0\x90\x96\xb3"},
{66957,"\xf0\x90\x96\x8d","\xf0\x90\x96\xb4"},
{66958,"\xf0\x90\x96\x8e","\xf0\x90\x96\xb5"},
{66959,"\xf0\x90\x96\x8f","\xf0\x90\x96\xb6"},
{66960,"\xf0\x90\x96\x90","\xf0\x90\x96\xb7"},
{66961,"\xf0\x90\x96\x91","\xf0\x90\x96\xb8"},
{66962,"\xf0\x90\x96\x92","\xf0\x90\x96\xb9"},
{66964,"\xf0\x90\x96\x94","\xf0\x90\x96\xbb"},
{66965,"\xf0\x90\x96\x95","\xf0\x90\x96\xbc"},
{66967,"\xf0\x90\x95\xb0","\xf0\x90\x96\x97"},
{66968,"\xf0\x90\x95\xb1","\xf0\x90\x96\x98"},
{66969,"\xf0\x90\x95\xb2","\xf0\x90\x96\x99"},
{66970,"\xf0\x90\x95\xb3","\xf0\x90\x96\x9a"},
{66971,"\xf0\x90\x95\xb4","\xf0\x90\x96\x9b"},
{66972,"\xf0\x90\x95\xb5","\xf0\x90\x96\x9c"},
{66973,"\xf0\x90\x95\xb6","\xf0\x90\x96\x9d"},
{66974,"\xf0\x90\x95\xb7","\xf0\x90\x96\x9e"},
{66975,"\xf0\x90\x95\xb8","\xf0\x90\x96\x9f"},
{66976,"\xf0\x90\x95\xb9","\xf0\x90\x96\xa0"},
{66977,"\xf0\x90\x95\xba","\xf0\x90\x96\xa1"},
{66979,"\xf0\x90\x95\xbc","\xf0\x90\x96\xa3"},
{66980,"\xf0\x90\x95\xbd","\xf0\x90\x96\xa4"},
{66981,"\xf0\x90\x95\xbe","\xf0\x90\x96\xa5"},
{66982,"\xf0\x90\x95\xbf","\xf0\x90\x96\xa6"},
{66983,"\xf0\x90\x96\x80","\xf0\x90\x96\xa7"},
{66984,"\xf0\x90\x96\x81","\xf0\x90\x96\xa8"},
{66985,"\xf0\x90\x96\x82","\xf0\x90\x96\xa9"},
{66986,"\xf0\x90\x96\x83","\xf0\x90\x96\xaa"},
{66987,"\xf0\x90\x96\x84","\xf0\x90\x96\xab"},
{66988,"\xf0\x90\x96\x85","\xf0\x90\x96\xac"},
{66989,"\xf0\x90\x96\x86","\xf0\x90\x96\xad"},
{66990,"\xf0\x90\x96\x87","\xf0\x90\x96\xae"},
{66991,"\xf0\x90\x96\x88","\xf0\x90\x96\xaf"},
{66992,"\xf0\x90\x96\x89","\xf0\x90\x96\xb0"},
{66993,"\xf0\x90\x96\x8a","\xf0\x90\x96\xb1"},
{66995,"\xf0\x90\x96\x8c","\xf0\x90\x96\xb3"},
{66996,"\xf0\x90\x96\x8d","\xf0\x90\x96\xb4"},
{66997,"\xf0\x90\x96\x8e","\xf0\x90\x96\xb5"},
{66998,"\xf0\x90\x96\x8f","\xf0\x90\x96\xb6"},
{66999,"\xf0\x90\x96\x90","\xf0\x90\x96\xb7"},
{67000,"\xf0\x90\x96\x91","\xf0\x90\x96\xb8"},
{67001,"\xf0\x90\x96\x92","\xf0\x90\x96\xb9"},
{67003,"\xf0\x90\x96\x94","\xf0\x90\x96\xbb"},
{67004,"\xf0\x90\x96\x95","\xf0\x90\x96\xbc"},
{68736,"\xf0\x90\xb2\x80","\xf0\x90\xb3\x80"},
{68737,"\xf0\x90\xb2\x81","\xf0\x90\xb3\x81"},
{68738,"\xf0\x90\xb2\x82","\xf0\x90\xb3\x82"},
{68739,"\xf0\x90\xb2\x83","\xf0\x90\xb3\x83"},
{68740,"\xf0\x90\xb2\x84","\xf0\x90\xb3\x84"},
{68741,"\xf0\x90\xb2\x85","\xf0\x90\xb3\x85"},
{68742,"\xf0\x90\xb2\x86","\xf0\x90\xb3\x86"},
{68743,"\xf0\x90\xb2\x87","\xf0\x90\xb3\x87"},
{68744,"\xf0\x90\xb2\x88","\xf0\x90\xb3\x88"},
{68745,"\xf0\x90\xb2\x89","\xf0\x90\xb3\x89"},
{68746,"\xf0\x90\xb2\x8a","\xf0\x90\xb3\x8a"},
{68747,"\xf0\x90\xb2\x8b","\xf0\x90\xb3\x8b"},
{68748,"\xf0\x90\xb2\x8c","\xf0\x90\xb3\x8c"},
{68749,"\xf0\x90\xb2\x8d","\xf0\x90\xb3\x8d"},
{68750,"\xf0\x90\xb2\x8e","\xf0\x90\xb3\x8e"},
{68751,"\xf0\x90\xb2\x8f","\xf0\x90\xb3\x8f"},
{68752,"\xf0\x90\xb2\x90","\xf0\x90\xb3\x90"},
{68753,"\xf0\x90\xb2\x91","\xf0\x90\xb3\x91"},
{68754,"\xf0\x90\xb2\x92","\xf0\x90\xb3\x92"},
{68755,"\xf0\x90\xb2\x93","\xf0\x90\xb3\x93"},
{68756,"\xf0\x90\xb2\x94","\xf0\x90\xb3\x94"},
{68757,"\xf0\x90\xb2\x95","\xf0\x90\xb3\x95"},
{68758,"\xf0\x90\xb2\x96","\xf0\x90\xb3\x96"},
{68759,"\xf0\x90\xb2\x97","\xf0\x90\xb3\x97"},
{68760,"\xf0\x90\xb2\x98","\xf0\x90\xb3\x98"},
{68761,"\xf0\x90\xb2\x99","\xf0\x90\xb3\x99"},
{68762,"\xf0\x90\xb2\x9a","\xf0\x90\xb3\x9a"},
{68763,"\xf0\x90\xb2\x9b","\xf0\x90\xb3\x9b"},
{68764,"\xf0\x90\xb2\x9c","\xf0\x90\xb3\x9c"},
{68765,"\xf0\x90\xb2\x9d","\xf0\x90\xb3\x9d"},
{68766,"\xf0\x90\xb2\x9e","\xf0\x90\xb3\x9e"},
{68767,"\xf0\x90\xb2\x9f","\xf0\x90\xb3\x9f"},
{68768,"\xf0\x90\xb2\xa0","\xf0\x90\xb3\xa0"},
{68769,"\xf0\x90\xb2\xa1","\xf0\x90\xb3\xa1"},
{68770,"\xf0\x90\xb2\xa2","\xf0\x90\xb3\xa2"},
{68771,"\xf0\x90\xb2\xa3","\xf0\x90\xb3\xa3"},
{68772,"\xf0\x90\xb2\xa4","\xf0\x90\xb3\xa4"},
{68773,"\xf0\x90\xb2\xa5","\xf0\x90\xb3\xa5"},
{68774,"\xf0\x90\xb2\xa6","\xf0\x90\xb3\xa6"},
{68775,"\xf0\x90\xb2\xa7","\xf0\x90\xb3\xa7"},
{68776,"\xf0\x90\xb2\xa8","\xf0\x90\xb3\xa8"},
{68777,"\xf0\x90\xb2\xa9","\xf0\x90\xb3\xa9"},
{68778,"\xf0\x90\xb2\xaa","\xf0\x90\xb3\xaa"},
{68779,"\xf0\x90\xb2\xab","\xf0\x90\xb3\xab"},
{68780,"\xf0\x90\xb2\xac","\xf0\x90\xb3\xac"},
{68781,"\xf0\x90\xb2\xad","\xf0\x90\xb3\xad"},
{68782,"\xf0\x90\xb2\xae","\xf0\x90\xb3\xae"},
{68783,"\xf0\x90\xb2\xaf","\xf0\x90\xb3\xaf"},
{68784,"\xf0\x90\xb2\xb0","\xf0\x90\xb3\xb0"},
{68785,"\xf0\x90\xb2\xb1","\xf0\x90\xb3\xb1"},
{68786,"\xf0\x90\xb2\xb2","\xf0\x90\xb3\xb2"},
{68800,"\xf0\x90\xb2\x80","\xf0\x90\xb3\x80"},
{68801,"\xf0\x90\xb2\x81","\xf0\x90\xb3\x81"},
{68802,"\xf0\x90\xb2\x82","\xf0\x90\xb3\x82"},
{68803,"\xf0\x90\xb2\x83","\xf0\x90\xb3\x83"},
{68804,"\xf0\x90\xb2\x84","\xf0\x90\xb3\x84"},
{68805,"\xf0\x90\xb2\x85","\xf0\x90\xb3\x85"},
{68806,"\xf0\x90\xb2\x86","\xf0\x90\xb3\x86"},
{68807,"\xf0\x90\xb2\x87","\xf0\x90\xb3\x87"},
{68808,"\xf0\x90\xb2\x88","\xf0\x90\xb3\x88"},
{68809,"\xf0\x90\xb2\x89","\xf0\x90\xb3\x89"},
{68810,"\xf0\x90\xb2\x8a","\xf0\x90\xb3\x8a"},
{68811,"\xf0\x90\xb2\x8b","\xf0\x90\xb3\x8b"},
{68812,"\xf0\x90\xb2\x8c","\xf0\x90\xb3\x8c"},
{68813,"\xf0\x90\xb2\x8d","\xf0\x90\xb3\x8d"},
{68814,"\xf0\x90\xb2\x8e","\xf0\x90\xb3\x8e"},
{68815,"\xf0\x90\xb2\x8f","\xf0\x90\xb3\x8f"},
{68816,"\xf0\x90\xb2\x90","\xf0\x90\xb3\x90"},
{68817,"\xf0\x90\xb2\x91","\xf0\x90\xb3\x91"},
{68818,"\xf0\x90\xb2\x92","\xf0\x90\xb3\x92"},
{68819,"\xf0\x90\xb2\x93","\xf0\x90\xb3\x93"},
{68820,"\xf0\x90\xb2\x94","\xf0\x90\xb3\x94"},
{68821,"\xf0\x90\xb2\x95","\xf0\x90\xb3\x95"},
{68822,"\xf0\x90\xb2\x96","\xf0\x90\xb3\x96"},
{68823,"\xf0\x90\xb2\x97","\xf0\x90\xb3\x97"},
{68824,"\xf0\x90\xb2\x98","\xf0\x90\xb3\x98"},
{68825,"\xf0\x90\xb2\x99","\xf0\x90\xb3\x99"},
{68826,"\xf0\x90\xb2\x9a","\xf0\x90\xb3\x9a"},
{68827,"\xf0\x90\xb2\x9b","\xf0\x90\xb3\x9b"},
{68828,"\xf0\x90\xb2\x9c","\xf0\x90\xb3\x9c"},
{68829,"\xf0\x90\xb2\x9d","\xf0\x90\xb3\x9d"},
{68830,"\xf0\x90\xb2\x9e","\xf0\x90\xb3\x9e"},
{68831,"\xf0\x90\xb2\x9f","\xf0\x90\xb3\x9f"},
{68832,"\xf0\x90\xb2\xa0","\xf0\x90\xb3\xa0"},
{68833,"\xf0\x90\xb2\xa1","\xf0\x90\xb3\xa1"},
{68834,"\xf0\x90\xb2\xa2","\xf0\x90\xb3\xa2"},
{68835,"\xf0\x90\xb2\xa3","\xf0\x90\xb3\xa3"},
{68836,"\xf0\x90\xb2\xa4","\xf0\x90\xb3\xa4"},
{68837,"\xf0\x90\xb2\xa5","\xf0\x90\xb3\xa5"},
{68838,"\xf0\x90\xb2\xa6","\xf0\x90\xb3\xa6"},
{68839,"\xf0\x90\xb2\xa7","\xf0\x90\xb3\xa7"},
{68840,"\xf0\x90\xb2\xa8","\xf0\x90\xb3\xa8"},
{68841,"\xf0\x90\xb2\xa9","\xf0\x90\xb3\xa9"},
{68842,"\xf0\x90\xb2\xaa","\xf0\x90\xb3\xaa"},
{68843,"\xf0\x90\xb2\xab","\xf0\x90\xb3\xab"},
{68844,"\xf0\x90\xb2\xac","\xf0\x90\xb3\xac"},
{68845,"\xf0\x90\xb2\xad","\xf0\x90\xb3\xad"},
{68846,"\xf0\x90\xb2\xae","\xf0\x90\xb3\xae"},
{68847,"\xf0\x90\xb2\xaf","\xf0\x90\xb3\xaf"},
{68848,"\xf0\x90\xb2\xb0","\xf0\x90\xb3\xb0"},
{68849,"\xf0\x90\xb2\xb1","\xf0\x90\xb3\xb1"},
{68850,"\xf0\x90\xb2\xb2","\xf0\x90\xb3\xb2"},
{68944,"\xf0\x90\xb5\x90","\xf0\x90\xb5\xb0"},
{68945,"\xf0\x90\xb5\x91","\xf0\x90\xb5\xb1"},
{68946,"\xf0\x90\xb5\x92","\xf0\x90\xb5\xb2"},
{68947,"\xf0\x90\xb5\x93","\xf0\x90\xb5\xb3"},
{68948,"\xf0\x90\xb5\x94","\xf0\x90\xb5\xb4"},
{68949,"\xf0\x90\xb5\x95","\xf0\x90\xb5\xb5"},
{68950,"\xf0\x90\xb5\x96","\xf0\x90\xb5\xb6"},
{68951,"\xf0\x90\xb5\x97","\xf0\x90\xb5\xb7"},
{68952,"\xf0\x90\xb5\x98","\xf0\x90\xb5\xb8"},
{68953,"\xf0\x90\xb5\x99","\xf0\x90\xb5\xb9"},
{68954,"\xf0\x90\xb5\x9a","\xf0\x90\xb5\xba"},
{68955,"\xf0\x90\xb5\x9b","\xf0\x90\xb5\xbb"},
{68956,"\xf0\x90\xb5\x9c","\xf0\x90\xb5\xbc"},
{68957,"\xf0\x90\xb5\x9d","\xf0\x90\xb5\xbd"},
{68958,"\xf0\x90\xb5\x9e","\xf0\x90\xb5\xbe"},
{68959,"\xf0\x90\xb5\x9f","\xf0\x90\xb5\xbf"},
{68960,"\xf0\x90\xb5\xa0","\xf0\x90\xb6\x80"},
{68961,"\xf0\x90\xb5\xa1","\xf0\x90\xb6\x81"},
{68962,"\xf0\x90\xb5\xa2","\xf0\x90\xb6\x82"},
{68963,"\xf0\x90\xb5\xa3","\xf0\x90\xb6\x83"},
{68964,"\xf0\x90\xb5\xa4","\xf0\x90\xb6\x84"},
{68965,"\xf0\x90\xb5\xa5","\xf0\x90\xb6\x85"},
{68976,"\xf0\x90\xb5\x90","\xf0\x90\xb5\xb0"},
{68977,"\xf0\x90\xb5\x91","\xf0\x90\xb5\xb1"},
{68978,"\xf0\x90\xb5\x92","\xf0\x90\xb5\xb2"},
{68979,"\xf0\x90\xb5\x93","\xf0\x90\xb5\xb3"},
{68980,"\xf0\x90\xb5\x94","\xf0\x90\xb5\xb4"},
{68981,"\xf0\x90\xb5\x95","\xf0\x90\xb5\xb5"},
{68982,"\xf0\x90\xb5\x96","\xf0\x90\xb5\xb6"},
{68983,"\xf0\x90\xb5\x97","\xf0\x90\xb5\xb7"},
{68984,"\xf0\x90\xb5\x98","\xf0\x90\xb5\xb8"},
{68985,"\xf0\x90\xb5\x99","\xf0\x90\xb5\xb9"},
{68986,"\xf0\x90\xb5\x9a","\xf0\x90\xb5\xba"},
{68987,"\xf0\x90\xb5\x9b","\xf0\x90\xb5\xbb"},
{68988,"\xf0\x90\xb5\x9c","\xf0\x90\xb5\xbc"},
{68989,"\xf0\x90\xb5\x9d","\xf0\x90\xb5\xbd"},
{68990,"\xf0\x90\xb5\x9e","\xf0\x90\xb5\xbe"},
{68991,"\xf0\x90\xb5\x9f","\xf0\x90\xb5\xbf"},
{68992,"\xf0\x90\xb5\xa0","\xf0\x90\xb6\x80"},
{68993,"\xf0\x90\xb5\xa1","\xf0\x90\xb6\x81"},
{68994,"\xf0\x90\xb5\xa2","\xf0\x90\xb6\x82"},
{68995,"\xf0\x90\xb5\xa3","\xf0\x90\xb6\x83"},
{68996,"\xf0\x90\xb5\xa4","\xf0\x90\xb6\x84"},
{68997,"\xf0\x90\xb5\xa5","\xf0\x90\xb6\x85"},
{71840,"\xf0\x91\xa2\xa0","\xf0\x91\xa3\x80"},
{71841,"\xf0\x91\xa2\xa1","\xf0\x91\xa3\x81"},
{71842,"\xf0\x91\xa2\xa2","\xf0\x91\xa3\x82"},
{71843,"\xf0\x91\xa2\xa3","\xf0\x91\xa3\x83"},
{71844,"\xf0\x91\xa2\xa4","\xf0\x91\xa3\x84"},
{71845,"\xf0\x91\xa2\xa5","\xf0\x91\xa3\x85"},
{71846,"\xf0\x91\xa2\xa6","\xf0\x91\xa3\x86"},
{71847,"\xf0\x91\xa2\xa7","\xf0\x91\xa3\x87"},
{71848,"\xf0\x91\xa2\xa8","\xf0\x91\xa3\x88"},
{71849,"\xf0\x91\xa2\xa9","\xf0\x91\xa3\x89"},
{71850,"\xf0\x91\xa2\xaa","\xf0\x91\xa3\x8a"},
{71851,"\xf0\x91\xa2\xab","\xf0\x91\xa3\x8b"},
{71852,"\xf0\x91\xa2\xac","\xf0\x91\xa3\x8c"},
{71853,"\xf0\x91\xa2\xad","\xf0\x91\xa3\x8d"},
{71854,"\xf0\x91\xa2\xae","\xf0\x91\xa3\x8e"},
{71855,"\xf0\x91\xa2\xaf","\xf0\x91\xa3\x8f"},
{71856,"\xf0\x91\xa2\xb0","\xf0\x91\xa3\x90"},
{71857,"\xf0\x91\xa2\xb1","\xf0\x91\xa3\x91"},
{71858,"\xf0\x91\xa2\xb2","\xf0\x91\xa3\x92"},
{71859,"\xf0\x91\xa2\xb3","\xf0\x91\xa3\x93"},
{71860,"\xf0\x91\xa2\xb4","\xf0\x91\xa3\x94"},
{71861,"\xf0\x91\xa2\xb5","\xf0\x91\xa3\x95"},
{71862,"\xf0\x91\xa2\xb6","\xf0\x91\xa3\x96"},
{71863,"\xf0\x91\xa2\xb7","\xf0\x91\xa3\x97"},
{71864,"\xf0\x91\xa2\xb8","\xf0\x91\xa3\x98"},
{71865,"\xf0\x91\xa2\xb9","\xf0\x91\xa3\x99"},
{71866,"\xf0\x91\xa2\xba","\xf0\x91\xa3\x9a"},
{71867,"\xf0\x91\xa2\xbb","\xf0\x91\xa3\x9b"},
{71868,"\xf0\x91\xa2\xbc","\xf0\x91\xa3\x9c"},
{71869,"\xf0\x91\xa2\xbd","\xf0\x91\xa3\x9d"},
{71870,"\xf0\x91\xa2\xbe","\xf0\x91\xa3\x9e"},
{71871,"\xf0\x91\xa2\xbf","\xf0\x91\xa3\x9f"},
{71872,"\xf0\x91\xa2\xa0","\xf0\x91\xa3\x80"},
{71873,"\xf0\x91\xa2\xa1","\xf0\x91\xa3\x81"},
{71874,"\xf0\x91\xa2\xa2","\xf0\x91\xa3\x82"},
{71875,"\xf0\x91\xa2\xa3","\xf0\x91\xa3\x83"},
{71876,"\xf0\x91\xa2\xa4","\xf0\x91\xa3\x84"},
{71877,"\xf0\x91\xa2\xa5","\xf0\x91\xa3\x85"},
{71878,"\xf0\x91\xa2\xa6","\xf0\x91\xa3\x86"},
{71879,"\xf0\x91\xa2\xa7","\xf0\x91\xa3\x87"},
{71880,"\xf0\x91\xa2\xa8","\xf0\x91\xa3\x88"},
{71881,"\xf0\x91\xa2\xa9","\xf0\x91\xa3\x89"},
{71882,"\xf0\x91\xa2\xaa","\xf0\x91\xa3\x8a"},
{71883,"\xf0\x91\xa2\xab","\xf0\x91\xa3\x8b"},
{71884,"\xf0\x91\xa2\xac","\xf0\x91\xa3\x8c"},
{71885,"\xf0\x91\xa2\xad","\xf0\x91\xa3\x8d"},
{71886,"\xf0\x91\xa2\xae","\xf0\x91\xa3\x8e"},
{71887,"\xf0\x91\xa2\xaf","\xf0\x91\xa3\x8f"},
{71888,"\xf0\x91\xa2\xb0","\xf0\x91\xa3\x90"},
{71889,"\xf0\x91\xa2\xb1","\xf0\x91\xa3\x91"},
{71890,"\xf0\x91\xa2\xb2","\xf0\x91\xa3\x92"},
{71891,"\xf0\x91\xa2\xb3","\xf0\x91\xa3\x93"},
{71892,"\xf0\x91\xa2\xb4","\xf0\x91\xa3\x94"},
{71893,"\xf0\x91\xa2\xb5","\xf0\x91\xa3\x95"},
{71894,"\xf0\x91\xa2\xb6","\xf0\x91\xa3\x96"},
{71895,"\xf0\x91\xa2\xb7","\xf0\x91\xa3\x97"},
{71896,"\xf0\x91\xa2\xb8","\xf0\x91\xa3\x98"},
{71897,"\xf0\x91\xa2\xb9","\xf0\x91\xa3\x99"},
{71898,"\xf0\x91\xa2\xba","\xf0\x91\xa3\x9a"},
{71899,"\xf0\x91\xa2\xbb","\xf0\x91\xa3\x9b"},
{71900,"\xf0\x91\xa2\xbc","\xf0\x91\xa3\x9c"},
{71901,"\xf0\x91\xa2\xbd","\xf0\x91\xa3\x9d"},
{71902,"\xf0\x91\xa2\xbe","\xf0\x91\xa3\x9e"},
{71903,"\xf0\x91\xa2\xbf","\xf0\x91\xa3\x9f"},
{93760,"\xf0\x96\xb9\x80","\xf0\x96\xb9\xa0"},
{93761,"\xf0\x96\xb9\x81","\xf0\x96\xb9\xa1"},
{93762,"\xf0\x96\xb9\x82","\xf0\x96\xb9\xa2"},
{93763,"\xf0\x96\xb9\x83","\xf0\x96\xb9\xa3"},
{93764,"\xf0\x96\xb9\x84","\xf0\x96\xb9\xa4"},
{93765,"\xf0\x96\xb9\x85","\xf0\x96\xb9\xa5"},
{93766,"\xf0\x96\xb9\x86","\xf0\x96\xb9\xa6"},
{93767,"\xf0\x96\xb9\x87","\xf0\x96\xb9\xa7"},
{93768,"\xf0\x96\xb9\x88","\xf0\x96\xb9\xa8"},
{93769,"\xf0\x96\xb9\x89","\xf0\x96\xb9\xa9"},
{93770,"\xf0\x96\xb9\x8a","\xf0\x96\xb9\xaa"},
{93771,"\xf0\x96\xb9\x8b","\xf0\x96\xb9\xab"},
{93772,"\xf0\x96\xb9\x8c","\xf0\x96\xb9\xac"},
{93773,"\xf0\x96\xb9\x8d","\xf0\x96\xb9\xad"},
{93774,"\xf0\x96\xb9\x8e","\xf0\x96\xb9\xae"},
{93775,"\xf0\x96\xb9\x8f","\xf0\x96\xb9\xaf"},
{93776,"\xf0\x96\xb9\x90","\xf0\x96\xb9\xb0"},
{93777,"\xf0\x96\xb9\x91","\xf0\x96\xb9\xb1"},
{93778,"\xf0\x96\xb9\x92","\xf0\x96\xb9\xb2"},
{93779,"\xf0\x96\xb9\x93","\xf0\x96\xb9\xb3"},
{93780,"\xf0\x96\xb9\x94","\xf0\x96\xb9\xb4"},
{93781,"\xf0\x96\xb9\x95","\xf0\x96\xb9\xb5"},
{93782,"\xf0\x96\xb9\x96","\xf0\x96\xb9\xb6"},
{93783,"\xf0\x96\xb9\x97","\xf0\x96\xb9\xb7"},
{93784,"\xf0\x96\xb9\x98","\xf0\x96\xb9\xb8"},
{93785,"\xf0\x96\xb9\x99","\xf0\x96\xb9\xb9"},
{93786,"\xf0\x96\xb9\x9a","\xf0\x96\xb9\xba"},
{93787,"\xf0\x96\xb9\x9b","\xf0\x96\xb9\xbb"},
{93788,"\xf0\x96\xb9\x9c","\xf0\x96\xb9\xbc"},
{93789,"\xf0\x96\xb9\x9d","\xf0\x96\xb9\xbd"},
{93790,"\xf0\x96\xb9\x9e","\xf0\x96\xb9\xbe"},
{93791,"\xf0\x96\xb9\x9f","\xf0\x96\xb9\xbf"},
{93792,"\xf0\x96\xb9\x80","\xf0\x96\xb9\xa0"},
{93793,"\xf0\x96\xb9\x81","\xf0\x96\xb9\xa1"},
{93794,"\xf0\x96\xb9\x82","\xf0\x96\xb9\xa2"},
{93795,"\xf0\x96\xb9\x83","\xf0\x96\xb9\xa3"},
{93796,"\xf0\x96\xb9\x84","\xf0\x96\xb9\xa4"},
{93797,"\xf0\x96\xb9\x85","\xf0\x96\xb9\xa5"},
{93798,"\xf0\x96\xb9\x86","\xf0\x96\xb9\xa6"},
{93799,"\xf0\x96\xb9\x87","\xf0\x96\xb9\xa7"},
{93800,"\xf0\x96\xb9\x88","\xf0\x96\xb9\xa8"},
{93801,"\xf0\x96\xb9\x89","\xf0\x96\xb9\xa9"},
{93802,"\xf0\x96\xb9\x8a","\xf0\x96\xb9\xaa"},
{93803,"\xf0\x96\xb9\x8b","\xf0\x96\xb9\xab"},
{93804,"\xf0\x96\xb9\x8c","\xf0\x96\xb9\xac"},
{93805,"\xf0\x96\xb9\x8d","\xf0\x96\xb9\xad"},
{93806,"\xf0\x96\xb9\x8e","\xf0\x96\xb9\xae"},
{93807,"\xf0\x96\xb9\x8f","\xf0\x96\xb9\xaf"},
{93808,"\xf0\x96\xb9\x90","\xf0\x96\xb9\xb0"},
{93809,"\xf0\x96\xb9\x91","\xf0\x96\xb9\xb1"},
{93810,"\xf0\x96\xb9\x92","\xf0\x96\xb9\xb2"},
{93811,"\xf0\x96\xb9\x93","\xf0\x96\xb9\xb3"},
{93812,"\xf0\x96\xb9\x94","\xf0\x96\xb9\xb4"},
{93813,"\xf0\x96\xb9\x95","\xf0\x96\xb9\xb5"},
{93814,"\xf0\x96\xb9\x96","\xf0\x96\xb9\xb6"},
{93815,"\xf0\x96\xb9\x97","\xf0\x96\xb9\xb7"},
{93816,"\xf0\x96\xb9\x98","\xf0\x96\xb9\xb8"},
{93817,"\xf0\x96\xb9\x99","\xf0\x96\xb9\xb9"},
{93818,"\xf0\x96\xb9\x9a","\xf0\x96\xb9\xba"},
{93819,"\xf0\x96\xb9\x9b","\xf0\x96\xb9\xbb"},
{93820,"\xf0\x96\xb9\x9c","\xf0\x96\xb9\xbc"},
{93821,"\xf0\x96\xb9\x9d","\xf0\x96\xb9\xbd"},
{93822,"\xf0\x96\xb9\x9e","\xf0\x96\xb9\xbe"},
{93823,"\xf0\x96\xb9\x9f","\xf0\x96\xb9\xbf"},
{93856,"\xf0\x96\xba\xa0","\xf0\x96\xba\xbb"},
{93857,"\xf0\x96\xba\xa1","\xf0\x96\xba\xbc"},
{93858,"\xf0\x96\xba\xa2","\xf0\x96\xba\xbd"},
{93859,"\xf0\x96\xba\xa3","\xf0\x96\xba\xbe"},
{93860,"\xf0\x96\xba\xa4","\xf0\x96\xba\xbf"},
{93861,"\xf0\x96\xba\xa5","\xf0\x96\xbb\x80"},
{93862,"\xf0\x96\xba\xa6","\xf0\x96\xbb\x81"},
{93863,"\xf0\x96\xba\xa7","\xf0\x96\xbb\x82"},
{93864,"\xf0\x96\xba\xa8","\xf0\x96\xbb\x83"},
{93865,"\xf0\x96\xba\xa9","\xf0\x96\xbb\x84"},
{93866,"\xf0\x96\xba\xaa","\xf0\x96\xbb\x85"},
{93867,"\xf0\x96\xba\xab","\xf0\x96\xbb\x86"},
{93868,"\xf0\x96\xba\xac","\xf0\x96\xbb\x87"},
{93869,"\xf0\x96\xba\xad","\xf0\x96\xbb\x88"},
{93870,"\xf0\x96\xba\xae","\xf0\x96\xbb\x89"},
{93871,"\xf0\x96\xba\xaf","\xf0\x96\xbb\x8a"},
{93872,"\xf0\x96\xba\xb0","\xf0\x96\xbb\x8b"},
{93873,"\xf0\x96\xba\xb1","\xf0\x96\xbb\x8c"},
{93874,"\xf0\x96\xba\xb2","\xf0\x96\xbb\x8d"},
{93875,"\xf0\x96\xba\xb3","\xf0\x96\xbb\x8e"},
{93876,"\xf0\x96\xba\xb4","\xf0\x96\xbb\x8f"},
{93877,"\xf0\x96\xba\xb5","\xf0\x96\xbb\x90"},
{93878,"\xf0\x96\xba\xb6","\xf0\x96\xbb\x91"},
{93879,"\xf0\x96\xba\xb7","\xf0\x96\xbb\x92"},
{93880,"\xf0\x96\xba\xb8","\xf0\x96\xbb\x93"},
{93883,"\xf0\x96\xba\xa0","\xf0\x96\xba\xbb"},
{93884,"\xf0\x96\xba\xa1","\xf0\x96\xba\xbc"},
{93885,"\xf0\x96\xba\xa2","\xf0\x96\xba\xbd"},
{93886,"\xf0\x96\xba\xa3","\xf0\x96\xba\xbe"},
{93887,"\xf0\x96\xba\xa4","\xf0\x96\xba\xbf"},
{93888,"\xf0\x96\xba\xa5","\xf0\x96\xbb\x80"},
{93889,"\xf0\x96\xba\xa6","\xf0\x96\xbb\x81"},
{93890,"\xf0\x96\xba\xa7","\xf0\x96\xbb\x82"},
{93891,"\xf0\x96\xba\xa8","\xf0\x96\xbb\x83"},
{93892,"\xf0\x96\xba\xa9","\xf0\x96\xbb\x84"},
{93893,"\xf0\x96\xba\xaa","\xf0\x96\xbb\x85"},
{93894,"\xf0\x96\xba\xab","\xf0\x96\xbb\x86"},
{93895,"\xf0\x96\xba\xac","\xf0\x96\xbb\x87"},
{93896,"\xf0\x96\xba\xad","\xf0\x96\xbb\x88"},
{93897,"\xf0\x96\xba\xae","\xf0\x96\xbb\x89"},
{93898,"\xf0\x96\xba\xaf","\xf0\x96\xbb\x8a"},
{93899,"\xf0\x96\xba\xb0","\xf0\x96\xbb\x8b"},
{93900,"\xf0\x96\xba\xb1","\xf0\x96\xbb\x8c"},
{93901,"\xf0\x96\xba\xb2","\xf0\x96\xbb\x8d"},
{93902,"\xf0\x96\xba\xb3","\xf0\x96\xbb\x8e"},
{93903,"\xf0\x96\xba\xb4","\xf0\x96\xbb\x8f"},
{93904,"\xf0\x96\xba\xb5","\xf0\x96\xbb\x90"},
{93905,"\xf0\x96\xba\xb6","\xf0\x96\xbb\x91"},
{93906,"\xf0\x96\xba\xb7","\xf0\x96\xbb\x92"},
{93907,"\xf0\x96\xba\xb8","\xf0\x96\xbb\x93"},
{122688,"\xf0\x9d\xbd\x80","\xf0\x9d\xbd\x81"},
{122689,"\xf0\x9d\xbd\x80","\xf0\x9d\xbd\x81"},
{122696,"\xf0\x9d\xbd\x88","\xf0\x9d\xbd\x89"},
{122697,"\xf0\x9d\xbd\x88","\xf0\x9d\xbd\x89"},
{122698,"\xf0\x9d\xbd\x8a","\xf0\x9d\xbd\x8b"},
{122699,"\xf0\x9d\xbd\x8a","\xf0\x9d\xbd\x8b"},
{122701,"\xf0\x9d\xbd\x8d","\xf0\x9d\xbd\x8e"},
{122702,"\xf0\x9d\xbd\x8d","\xf0\x9d\xbd\x8e"},
{122705,"\xf0\x9d\xbd\x91","\xf0\x9d\xbd\x92"},
{122706,"\xf0\x9d\xbd\x91","\xf0\x9d\xbd\x92"},
{122728,"\xf0\x9d\xbd\xa8","\xf0\x9d\xbd\xa9"},
{122729,"\xf0\x9d\xbd\xa8","\xf0\x9d\xbd\xa9"},
{122730,"\xf0\x9d\xbd\xaa","\xf0\x9d\xbd\xab"},
{122731,"\xf0\x9d\xbd\xaa","\xf0\x9d\xbd\xab"},
{122732,"\xf0\x9d\xbd\xac","\xf0\x9d\xbd\xad"},
{122733,"\xf0\x9d\xbd\xac","\xf0\x9d\xbd\xad"},
{122734,"\xf0\x9d\xbd\xae","\xf0\x9d\xbd\xaf"},
{122735,"\xf0\x9d\xbd\xae","\xf0\x9d\xbd\xaf"},
{122738,"\xf0\x9d\xbd\xb2","\xf0\x9d\xbd\xb3"},
{122739,"\xf0\x9d\xbd\xb2","\xf0\x9d\xbd\xb3"},
{122740,"\xf0\x9d\xbd\xb4","\xf0\x9d\xbd\xb5"},
{122741,"\xf0\x9d\xbd\xb4","\xf0\x9d\xbd\xb5"},
{122742,"\xf0\x9d\xbd\xb6","\xf0\x9d\xbd\xb7"},
{122743,"\xf0\x9d\xbd\xb6","\xf0\x9d\xbd\xb7"},
{122744,"\xf0\x9d\xbd\xb8","\xf0\x9d\xbd\xb9"},
{122745,"\xf0\x9d\xbd\xb8","\xf0\x9d\xbd\xb9"},
{122746,"\xf0\x9d\xbd\xba","\xf0\x9d\xbd\xbb"},
{122747,"\xf0\x9d\xbd\xba","\xf0\x9d\xbd\xbb"},
{122748,"\xf0\x9d\xbd\xbc","\xf0\x9d\xbd\xbd"},
{122749,"\xf0\x9d\xbd\xbc","\xf0\x9d\xbd\xbd"},
{122750,"\xf0\x9d\xbd\xbe","\xf0\x9d\xbd\xbf"},
{122751,"\xf0\x9d\xbd\xbe","\xf0\x9d\xbd\xbf"},
{122773,"\x53\x53","\xf0\x9d\xbe\x95"},
{125184,"\xf0\x9e\xa4\x80","\xf0\x9e\xa4\xa2"},
{125185,"\xf0\x9e\xa4\x81","\xf0\x9e\xa4\xa3"},
{125186,"\xf0\x9e\xa4\x82","\xf0\x9e\xa4\xa4"},
{125187,"\xf0\x9e\xa4\x83","\xf0\x9e\xa4\xa5"},
{125188,"\xf0\x9e\xa4\x84","\xf0\x9e\xa4\xa6"},
{125189,"\xf0\x9e\xa4\x85","\xf0\x9e\xa4\xa7"},
{125190,"\xf0\x9e\xa4\x86","\xf0\x9e\xa4\xa8"},
{125191,"\xf0\x9e\xa4\x87","\xf0\x9e\xa4\xa9"},
{125192,"\xf0\x9e\xa4\x88","\xf0\x9e\xa4\xaa"},
{125193,"\xf0\x9e\xa4\x89","\xf0\x9e\xa4\xab"},
{125194,"\xf0\x9e\xa4\x8a","\xf0\x9e\xa4\xac"},
{125195,"\xf0\x9e\xa4\x8b","\xf0\x9e\xa4\xad"},
{125196,"\xf0\x9e\xa4\x8c","\xf0\x9e\xa4\xae"},
{125197,"\xf0\x9e\xa4\x8d","\xf0\x9e\xa4\xaf"},
{125198,"\xf0\x9e\xa4\x8e","\xf0\x9e\xa4\xb0"},
{125199,"\xf0\x9e\xa4\x8f","\xf0\x9e\xa4\xb1"},
{125200,"\xf0\x9e\xa4\x90","\xf0\x9e\xa4\xb2"},
{125201,"\xf0\x9e\xa4\x91","\xf0\x9e\xa4\xb3"},
{125202,"\xf0\x9e\xa4\x92","\xf0\x9e\xa4\xb4"},
{125203,"\xf0\x9e\xa4\x93","\xf0\x9e\xa4\xb5"},
{125204,"\xf0\x9e\xa4\x94","\xf0\x9e\xa4\xb6"},
{125205,"\xf0\x9e\xa4\x95","\xf0\x9e\xa4\xb7"},
{125206,"\xf0\x9e\xa4\x96","\xf0\x9e\xa4\xb8"},
{125207,"\xf0\x9e\xa4\x97","\xf0\x9e\xa4\xb9"},
{125208,"\xf0\x9e\xa4\x98","\xf0\x9e\xa4\xba"},
{125209,"\xf0\x9e\xa4\x99","\xf0\x9e\xa4\xbb"},
{125210,"\xf0\x9e\xa4\x9a","\xf0\x9e\xa4\xbc"},
{125211,"\xf0\x9e\xa4\x9b","\xf0\x9e\xa4\xbd"},
{125212,"\xf0\x9e\xa4\x9c","\xf0\x9e\xa4\xbe"},
{125213,"\xf0\x9e\xa4\x9d","\xf0\x9e\xa4\xbf"},
{125214,"\xf0\x9e\xa4\x9e","\xf0\x9e\xa5\x80"},
{125215,"\xf0\x9e\xa4\x9f","\xf0\x9e\xa5\x81"},
{125216,"\xf0\x9e\xa4\xa0","\xf0\x9e\xa5\x82"},
{125217,"\xf0\x9e\xa4\xa1","\xf0\x9e\xa5\x83"},
{125218,"\xf0\x9e\xa4\x80","\xf0\x9e\xa4\xa2"},
{125219,"\xf0\x9e\xa4\x81","\xf0\x9e\xa4\xa3"},
{125220,"\xf0\x9e\xa4\x82","\xf0\x9e\xa4\xa4"},
{125221,"\xf0\x9e\xa4\x83","\xf0\x9e\xa4\xa5"},
{125222,"\xf0\x9e\xa4\x84","\xf0\x9e\xa4\xa6"},
{125223,"\xf0\x9e\xa4\x85","\xf0\x9e\xa4\xa7"},
{125224,"\xf0\x9e\xa4\x86","\xf0\x9e\xa4\xa8"},
{125225,"\xf0\x9e\xa4\x87","\xf0\x9e\xa4\xa9"},
{125226,"\xf0\x9e\xa4\x88","\xf0\x9e\xa4\xaa"},
{125227,"\xf0\x9e\xa4\x89","\xf0\x9e\xa4\xab"},
{125228,"\xf0\x9e\xa4\x8a","\xf0\x9e\xa4\xac"},
{125229,"\xf0\x9e\xa4\x8b","\xf0\x9e\xa4\xad"},
{125230,"\xf0\x9e\xa4\x8c","\xf0\x9e\xa4\xae"},
{125231,"\xf0\x9e\xa4\x8d","\xf0\x9e\xa4\xaf"},
{125232,"\xf0\x9e\xa4\x8e","\xf0\x9e\xa4\xb0"},
{125233,"\xf0\x9e\xa4\x8f","\xf0\x9e\xa4\xb1"},
{125234,"\xf0\x9e\xa4\x90","\xf0\x9e\xa4\xb2"},
{125235,"\xf0\x9e\xa4\x91","\xf0\x9e\xa4\xb3"},
{125236,"\xf0\x9e\xa4\x92","\xf0\x9e\xa4\xb4"},
{125237,"\xf0\x9e\xa4\x93","\xf0\x9e\xa4\xb5"},
{125238,"\xf0\x9e\xa4\x94","\xf0\x9e\xa4\xb6"},
{125239,"\xf0\x9e\xa4\x95","\xf0\x9e\xa4\xb7"},
{125240,"\xf0\x9e\xa4\x96","\xf0\x9e\xa4\xb8"},
{125241,"\xf0\x9e\xa4\x97","\xf0\x9e\xa4\xb9"},
{125242,"\xf0\x9e\xa4\x98","\xf0\x9e\xa4\xba"},
{125243,"\xf0\x9e\xa4\x99","\xf0\x9e\xa4\xbb"},
{125244,"\xf0\x9e\xa4\x9a","\xf0\x9e\xa4\xbc"},
{125245,"\xf0\x9e\xa4\x9b","\xf0\x9e\xa4\xbd"},
{125246,"\xf0\x9e\xa4\x9c","\xf0\x9e\xa4\xbe"},
{125247,"\xf0\x9e\xa4\x9d","\xf0\x9e\xa4\xbf"},
{125248,"\xf0\x9e\xa4\x9e","\xf0\x9e\xa5\x80"},
{125249,"\xf0\x9e\xa4\x9f","\xf0\x9e\xa5\x81"},
{125250,"\xf0\x9e\xa4\xa0","\xf0\x9e\xa5\x82"},
{125251,"\xf0\x9e\xa4\xa1","\xf0\x9e\xa5\x83"},
};
static const struct { unsigned start, mask; } properties[] = {
{0,0},
{48,70},
{58,0},
{65,109},
{91,0},
{95,64},
{96,0},
{97,117},
{123,0},
{170,117},
{171,0},
{178,6},
{180,0},
{181,117},
{182,0},
{183,64},
{184,0},
{185,6},
{186,117},
{187,0},
{188,6},
{191,0},
{192,109},
{215,0},
{216,109},
{223,117},
{247,0},
{248,117},
{256,109},
{257,117},
{258,109},
{259,117},
{260,109},
{261,117},
{262,109},
{263,117},
{264,109},
{265,117},
{266,109},
{267,117},
{268,109},
{269,117},
{270,109},
{271,117},
{272,109},
{273,117},
{274,109},
{275,117},
{276,109},
{277,117},
{278,109},
{279,117},
{280,109},
{281,117},
{282,109},
{283,117},
{284,109},
{285,117},
{286,109},
{287,117},
{288,109},
{289,117},
{290,109},
{291,117},
{292,109},
{293,117},
{294,109},
{295,117},
{296,109},
{297,117},
{298,109},
{299,117},
{300,109},
{301,117},
{302,109},
{303,117},
{304,109},
{305,117},
{306,109},
{307,117},
{308,109},
{309,117},
{310,109},
{311,117},
{313,109},
{314,117},
{315,109},
{316,117},
{317,109},
{318,117},
{319,109},
{320,117},
{321,109},
{322,117},
{323,109},
{324,117},
{325,109},
{326,117},
{327,109},
{328,117},
{330,109},
{331,117},
{332,109},
{333,117},
{334,109},
{335,117},
{336,109},
{337,117},
{338,109},
{339,117},
{340,109},
{341,117},
{342,109},
{343,117},
{344,109},
{345,117},
{346,109},
{347,117},
{348,109},
{349,117},
{350,109},
{351,117},
{352,109},
{353,117},
{354,109},
{355,117},
{356,109},
{357,117},
{358,109},
{359,117},
{360,109},
{361,117},
{362,109},
{363,117},
{364,109},
{365,117},
{366,109},
{367,117},
{368,109},
{369,117},
{370,109},
{371,117},
{372,109},
{373,117},
{374,109},
{375,117},
{376,109},
{378,117},
{379,109},
{380,117},
{381,109},
{382,117},
{385,109},
{387,117},
{388,109},
{389,117},
{390,109},
{392,117},
{393,109},
{396,117},
{398,109},
{402,117},
{403,109},
{405,117},
{406,109},
{409,117},
{412,109},
{414,117},
{415,109},
{417,117},
{418,109},
{419,117},
{420,109},
{421,117},
{422,109},
{424,117},
{425,109},
{426,117},
{428,109},
{429,117},
{430,109},
{432,117},
{433,109},
{436,117},
{437,109},
{438,117},
{439,109},
{441,117},
{443,101},
{444,109},
{445,117},
{448,101},
{452,109},
{453,101},
{454,117},
{455,109},
{456,101},
{457,117},
{458,109},
{459,101},
{460,117},
{461,109},
{462,117},
{463,109},
{464,117},
{465,109},
{466,117},
{467,109},
{468,117},
{469,109},
{470,117},
{471,109},
{472,117},
{473,109},
{474,117},
{475,109},
{476,117},
{478,109},
{479,117},
{480,109},
{481,117},
{482,109},
{483,117},
{484,109},
{485,117},
{486,109},
{487,117},
{488,109},
{489,117},
{490,109},
{491,117},
{492,109},
{493,117},
{494,109},
{495,117},
{497,109},
{498,101},
{499,117},
{500,109},
{501,117},
{502,109},
{505,117},
{506,109},
{507,117},
{508,109},
{509,117},
{510,109},
{511,117},
{512,109},
{513,117},
{514,109},
{515,117},
{516,109},
{517,117},
{518,109},
{519,117},
{520,109},
{521,117},
{522,109},
{523,117},
{524,109},
{525,117},
{526,109},
{527,117},
{528,109},
{529,117},
{530,109},
{531,117},
{532,109},
{533,117},
{534,109},
{535,117},
{536,109},
{537,117},
{538,109},
{539,117},
{540,109},
{541,117},
{542,109},
{543,117},
{544,109},
{545,117},
{546,109},
{547,117},
{548,109},
{549,117},
{550,109},
{551,117},
{552,109},
{553,117},
{554,109},
{555,117},
{556,109},
{557,117},
{558,109},
{559,117},
{560,109},
{561,117},
{562,109},
{563,117},
{570,109},
{572,117},
{573,109},
{575,117},
{577,109},
{578,117},
{579,109},
{583,117},
{584,109},
{585,117},
{586,109},
{587,117},
{588,109},
{589,117},
{590,109},
{591,117},
{660,101},
{662,117},
{697,101},
{704,117},
{706,0},
{710,101},
{722,0},
{736,117},
{741,0},
{748,101},
{749,0},
{750,101},
{751,0},
{768,64},
{837,85},
{838,64},
{867,69},
{880,109},
{881,117},
{882,109},
{883,117},
{884,101},
{885,0},
{886,109},
{887,117},
{888,0},
{890,21},
{891,117},
{894,0},
{895,109},
{896,0},
{902,109},
{903,64},
{904,109},
{907,0},
{908,109},
{909,0},
{910,109},
{912,117},
{913,109},
{930,0},
{931,109},
{940,117},
{975,109},
{976,117},
{978,109},
{981,117},
{984,109},
{985,117},
{986,109},
{987,117},
{988,109},
{989,117},
{990,109},
{991,117},
{992,109},
{993,117},
{994,109},
{995,117},
{996,109},
{997,117},
{998,109},
{999,117},
{1000,109},
{1001,117},
{1002,109},
{1003,117},
{1004,109},
{1005,117},
{1006,109},
{1007,117},
{1012,109},
{1013,117},
{1014,0},
{1015,109},
{1016,117},
{1017,109},
{1019,117},
{1021,109},
{1072,117},
{1120,109},
{1121,117},
{1122,109},
{1123,117},
{1124,109},
{1125,117},
{1126,109},
{1127,117},
{1128,109},
{1129,117},
{1130,109},
{1131,117},
{1132,109},
{1133,117},
{1134,109},
{1135,117},
{1136,109},
{1137,117},
{1138,109},
{1139,117},
{1140,109},
{1141,117},
{1142,109},
{1143,117},
{1144,109},
{1145,117},
{1146,109},
{1147,117},
{1148,109},
{1149,117},
{1150,109},
{1151,117},
{1152,109},
{1153,117},
{1154,0},
{1155,64},
{1160,0},
{1162,109},
{1163,117},
{1164,109},
{1165,117},
{1166,109},
{1167,117},
{1168,109},
{1169,117},
{1170,109},
{1171,117},
{1172,109},
{1173,117},
{1174,109},
{1175,117},
{1176,109},
{1177,117},
{1178,109},
{1179,117},
{1180,109},
{1181,117},
{1182,109},
{1183,117},
{1184,109},
{1185,117},
{1186,109},
{1187,117},
{1188,109},
{1189,117},
{1190,109},
{1191,117},
{1192,109},
{1193,117},
{1194,109},
{1195,117},
{1196,109},
{1197,117},
{1198,109},
{1199,117},
{1200,109},
{1201,117},
{1202,109},
{1203,117},
{1204,109},
{1205,117},
{1206,109},
{1207,117},
{1208,109},
{1209,117},
{1210,109},
{1211,117},
{1212,109},
{1213,117},
{1214,109},
{1215,117},
{1216,109},
{1218,117},
{1219,109},
{1220,117},
{1221,109},
{1222,117},
{1223,109},
{1224,117},
{1225,109},
{1226,117},
{1227,109},
{1228,117},
{1229,109},
{1230,117},
{1232,109},
{1233,117},
{1234,109},
{1235,117},
{1236,109},
{1237,117},
{1238,109},
{1239,117},
{1240,109},
{1241,117},
{1242,109},
{1243,117},
{1244,109},
{1245,117},
{1246,109},
{1247,117},
{1248,109},
{1249,117},
{1250,109},
{1251,117},
{1252,109},
{1253,117},
{1254,109},
{1255,117},
{1256,109},
{1257,117},
{1258,109},
{1259,117},
{1260,109},
{1261,117},
{1262,109},
{1263,117},
{1264,109},
{1265,117},
{1266,109},
{1267,117},
{1268,109},
{1269,117},
{1270,109},
{1271,117},
{1272,109},
{1273,117},
{1274,109},
{1275,117},
{1276,109},
{1277,117},
{1278,109},
{1279,117},
{1280,109},
{1281,117},
{1282,109},
{1283,117},
{1284,109},
{1285,117},
{1286,109},
{1287,117},
{1288,109},
{1289,117},
{1290,109},
{1291,117},
{1292,109},
{1293,117},
{1294,109},
{1295,117},
{1296,109},
{1297,117},
{1298,109},
{1299,117},
{1300,109},
{1301,117},
{1302,109},
{1303,117},
{1304,109},
{1305,117},
{1306,109},
{1307,117},
{1308,109},
{1309,117},
{1310,109},
{1311,117},
{1312,109},
{1313,117},
{1314,109},
{1315,117},
{1316,109},
{1317,117},
{1318,109},
{1319,117},
{1320,109},
{1321,117},
{1322,109},
{1323,117},
{1324,109},
{1325,117},
{1326,109},
{1327,117},
{1328,0},
{1329,109},
{1367,0},
{1368,117},
{1369,101},
{1370,0},
{1376,117},
{1417,0},
{1419,117},
{1421,0},
{1425,64},
{1456,69},
{1470,0},
{1471,69},
{1472,0},
{1473,69},
{1475,0},
{1476,69},
{1478,0},
{1479,69},
{1482,0},
{1488,101},
{1515,0},
{1519,101},
{1523,0},
{1552,69},
{1563,0},
{1568,101},
{1611,69},
{1624,64},
{1625,69},
{1632,70},
{1642,0},
{1646,101},
{1648,69},
{1649,101},
{1748,0},
{1749,101},
{1750,69},
{1757,0},
{1759,64},
{1761,69},
{1765,101},
{1767,69},
{1769,0},
{1770,64},
{1773,69},
{1774,101},
{1776,70},
{1786,101},
{1789,0},
{1791,101},
{1792,0},
{1808,101},
{1809,69},
{1810,101},
{1840,69},
{1856,64},
{1867,0},
{1869,101},
{1958,69},
{1969,101},
{1970,0},
{1984,70},
{1994,101},
{2027,64},
{2036,101},
{2038,0},
{2042,101},
{2043,0},
{2045,64},
{2046,0},
{2048,101},
{2070,69},
{2072,64},
{2074,101},
{2075,69},
{2084,101},
{2085,69},
{2088,101},
{2089,69},
{2093,64},
{2094,0},
{2112,101},
{2137,64},
{2140,0},
{2144,101},
{2155,0},
{2160,101},
{2184,0},
{2185,101},
{2192,0},
{2199,69},
{2200,64},
{2208,101},
{2250,64},
{2260,69},
{2272,64},
{2274,0},
{2275,69},
{2282,64},
{2288,69},
{2308,101},
{2362,69},
{2364,64},
{2365,101},
{2366,69},
{2381,64},
{2382,69},
{2384,101},
{2385,64},
{2389,69},
{2392,101},
{2402,69},
{2404,0},
{2406,70},
{2416,0},
{2417,101},
{2433,69},
{2436,0},
{2437,101},
{2445,0},
{2447,101},
{2449,0},
{2451,101},
{2473,0},
{2474,101},
{2481,0},
{2482,101},
{2483,0},
{2486,101},
{2490,0},
{2492,64},
{2493,101},
{2494,69},
{2501,0},
{2503,69},
{2505,0},
{2507,69},
{2509,64},
{2510,101},
{2511,0},
{2519,69},
{2520,0},
{2524,101},
{2526,0},
{2527,101},
{2530,69},
{2532,0},
{2534,70},
{2544,101},
{2546,0},
{2548,6},
{2554,0},
{2556,101},
{2557,0},
{2558,64},
{2559,0},
{2561,69},
{2564,0},
{2565,101},
{2571,0},
{2575,101},
{2577,0},
{2579,101},
{2601,0},
{2602,101},
{2609,0},
{2610,101},
{2612,0},
{2613,101},
{2615,0},
{2616,101},
{2618,0},
{2620,64},
{2621,0},
{2622,69},
{2627,0},
{2631,69},
{2633,0},
{2635,69},
{2637,64},
{2638,0},
{2641,69},
{2642,0},
{2649,101},
{2653,0},
{2654,101},
{2655,0},
{2662,70},
{2672,69},
{2674,101},
{2677,69},
{2678,0},
{2689,69},
{2692,0},
{2693,101},
{2702,0},
{2703,101},
{2706,0},
{2707,101},
{2729,0},
{2730,101},
{2737,0},
{2738,101},
{2740,0},
{2741,101},
{2746,0},
{2748,64},
{2749,101},
{2750,69},
{2758,0},
{2759,69},
{2762,0},
{2763,69},
{2765,64},
{2766,0},
{2768,101},
{2769,0},
{2784,101},
{2786,69},
{2788,0},
{2790,70},
{2800,0},
{2809,101},
{2810,69},
{2813,64},
{2816,0},
{2817,69},
{2820,0},
{2821,101},
{2829,0},
{2831,101},
{2833,0},
{2835,101},
{2857,0},
{2858,101},
{2865,0},
{2866,101},
{2868,0},
{2869,101},
{2874,0},
{2876,64},
{2877,101},
{2878,69},
{2885,0},
{2887,69},
{2889,0},
{2891,69},
{2893,64},
{2894,0},
{2899,64},
{2902,69},
{2904,0},
{2908,101},
{2910,0},
{2911,101},
{2914,69},
{2916,0},
{2918,70},
{2928,0},
{2929,101},
{2930,6},
{2936,0},
{2946,69},
{2947,101},
{2948,0},
{2949,101},
{2955,0},
{2958,101},
{2961,0},
{2962,101},
{2966,0},
{2969,101},
{2971,0},
{2972,101},
{2973,0},
{2974,101},
{2976,0},
{2979,101},
{2981,0},
{2984,101},
{2987,0},
{2990,101},
{3002,0},
{3006,69},
{3011,0},
{3014,69},
{3017,0},
{3018,69},
{3021,64},
{3022,0},
{3024,101},
{3025,0},
{3031,69},
{3032,0},
{3046,70},
{3056,6},
{3059,0},
{3072,69},
{3077,101},
{3085,0},
{3086,101},
{3089,0},
{3090,101},
{3113,0},
{3114,101},
{3130,0},
{3132,64},
{3133,101},
{3134,69},
{3141,0},
{3142,69},
{3145,0},
{3146,69},
{3149,64},
{3150,0},
{3157,69},
{3159,0},
{3160,101},
{3163,0},
{3164,101},
{3166,0},
{3168,101},
{3170,69},
{3172,0},
{3174,70},
{3184,0},
{3192,6},
{3199,0},
{3200,101},
{3201,69},
{3204,0},
{3205,101},
{3213,0},
{3214,101},
{3217,0},
{3218,101},
{3241,0},
{3242,101},
{3252,0},
{3253,101},
{3258,0},
{3260,64},
{3261,101},
{3262,69},
{3269,0},
{3270,69},
{3273,0},
{3274,69},
{3277,64},
{3278,0},
{3285,69},
{3287,0},
{3292,101},
{3295,0},
{3296,101},
{3298,69},
{3300,0},
{3302,70},
{3312,0},
{3313,101},
{3315,69},
{3316,0},
{3328,69},
{3332,101},
{3341,0},
{3342,101},
{3345,0},
{3346,101},
{3387,64},
{3389,101},
{3390,69},
{3397,0},
{3398,69},
{3401,0},
{3402,69},
{3405,64},
{3406,101},
{3407,0},
{3412,101},
{3415,69},
{3416,6},
{3423,101},
{3426,69},
{3428,0},
{3430,70},
{3440,6},
{3449,0},
{3450,101},
{3456,0},
{3457,69},
{3460,0},
{3461,101},
{3479,0},
{3482,101},
{3506,0},
{3507,101},
{3516,0},
{3517,101},
{3518,0},
{3520,101},
{3527,0},
{3530,64},
{3531,0},
{3535,69},
{3541,0},
{3542,69},
{3543,0},
{3544,69},
{3552,0},
{3558,70},
{3568,0},
{3570,69},
{3572,0},
{3585,101},
{3633,69},
{3634,101},
{3635,69},
{3643,0},
{3648,101},
{3655,64},
{3661,69},
{3662,64},
{3663,0},
{3664,70},
{3674,0},
{3713,101},
{3715,0},
{3716,101},
{3717,0},
{3718,101},
{3723,0},
{3724,101},
{3748,0},
{3749,101},
{3750,0},
{3751,101},
{3761,69},
{3762,101},
{3763,69},
{3770,64},
{3771,69},
{3773,101},
{3774,0},
{3776,101},
{3781,0},
{3782,101},
{3783,0},
{3784,64},
{3789,69},
{3790,64},
{3791,0},
{3792,70},
{3802,0},
{3804,101},
{3808,0},
{3840,101},
{3841,0},
{3864,64},
{3866,0},
{3872,70},
{3882,6},
{3892,0},
{3893,64},
{3894,0},
{3895,64},
{3896,0},
{3897,64},
{3898,0},
{3902,64},
{3904,101},
{3912,0},
{3913,101},
{3949,0},
{3953,69},
{3972,64},
{3973,0},
{3974,64},
{3976,101},
{3981,69},
{3992,0},
{3993,69},
{4029,0},
{4038,64},
{4039,0},
{4096,101},
{4139,69},
{4151,64},
{4152,69},
{4153,64},
{4155,69},
{4159,101},
{4160,70},
{4170,0},
{4176,101},
{4182,69},
{4186,101},
{4190,69},
{4193,101},
{4194,69},
{4197,101},
{4199,69},
{4206,101},
{4209,69},
{4213,101},
{4226,69},
{4238,101},
{4239,69},
{4240,70},
{4250,69},
{4254,0},
{4256,109},
{4294,0},
{4295,109},
{4296,0},
{4301,109},
{4302,0},
{4304,117},
{4347,0},
{4348,117},
{4352,101},
{4681,0},
{4682,101},
{4686,0},
{4688,101},
{4695,0},
{4696,101},
{4697,0},
{4698,101},
{4702,0},
{4704,101},
{4745,0},
{4746,101},
{4750,0},
{4752,101},
{4785,0},
{4786,101},
{4790,0},
{4792,101},
{4799,0},
{4800,101},
{4801,0},
{4802,101},
{4806,0},
{4808,101},
{4823,0},
{4824,101},
{4881,0},
{4882,101},
{4886,0},
{4888,101},
{4955,0},
{4957,64},
{4960,0},
{4969,70},
{4978,6},
{4989,0},
{4992,101},
{5008,0},
{5024,109},
{5110,0},
{5112,117},
{5118,0},
{5121,101},
{5741,0},
{5743,101},
{5760,0},
{5761,101},
{5787,0},
{5792,101},
{5867,0},
{5870,103},
{5873,101},
{5881,0},
{5888,101},
{5906,69},
{5908,64},
{5910,0},
{5919,101},
{5938,69},
{5940,64},
{5941,0},
{5952,101},
{5970,69},
{5972,0},
{5984,101},
{5997,0},
{5998,101},
{6001,0},
{6002,69},
{6004,0},
{6016,101},
{6068,64},
{6070,69},
{6089,64},
{6100,0},
{6103,101},
{6104,0},
{6108,101},
{6109,64},
{6110,0},
{6112,70},
{6122,0},
{6128,6},
{6138,0},
{6155,64},
{6158,0},
{6159,64},
{6160,70},
{6170,0},
{6176,101},
{6265,0},
{6272,101},
{6313,69},
{6314,101},
{6315,0},
{6320,101},
{6390,0},
{6400,101},
{6431,0},
{6432,69},
{6444,0},
{6448,69},
{6457,64},
{6460,0},
{6470,70},
{6480,101},
{6510,0},
{6512,101},
{6517,0},
{6528,101},
{6572,0},
{6576,101},
{6602,0},
{6608,70},
{6619,0},
{6656,101},
{6679,69},
{6684,0},
{6688,101},
{6741,69},
{6751,0},
{6752,64},
{6753,69},
{6773,64},
{6781,0},
{6783,64},
{6784,70},
{6794,0},
{6800,70},
{6810,0},
{6823,101},
{6824,0},
{6832,64},
{6846,0},
{6847,69},
{6849,64},
{6860,69},
{6863,64},
{6897,0},
{6912,69},
{6917,101},
{6964,64},
{6965,69},
{6980,64},
{6981,101},
{6989,0},
{6992,70},
{7002,0},
{7019,64},
{7028,0},
{7040,69},
{7043,101},
{7073,69},
{7082,64},
{7084,69},
{7086,101},
{7088,70},
{7098,101},
{7142,64},
{7143,69},
{7154,64},
{7156,0},
{7168,101},
{7204,69},
{7223,64},
{7224,0},
{7232,70},
{7242,0},
{7245,101},
{7248,70},
{7258,101},
{7294,0},
{7296,117},
{7305,109},
{7306,117},
{7307,0},
{7312,109},
{7355,0},
{7357,109},
{7360,0},
{7376,64},
{7379,0},
{7380,64},
{7401,101},
{7405,64},
{7406,101},
{7412,64},
{7413,101},
{7415,64},
{7418,101},
{7419,0},
{7424,117},
{7616,64},
{7635,69},
{7669,64},
{7680,109},
{7681,117},
{7682,109},
{7683,117},
{7684,109},
{7685,117},
{7686,109},
{7687,117},
{7688,109},
{7689,117},
{7690,109},
{7691,117},
{7692,109},
{7693,117},
{7694,109},
{7695,117},
{7696,109},
{7697,117},
{7698,109},
{7699,117},
{7700,109},
{7701,117},
{7702,109},
{7703,117},
{7704,109},
{7705,117},
{7706,109},
{7707,117},
{7708,109},
{7709,117},
{7710,109},
{7711,117},
{7712,109},
{7713,117},
{7714,109},
{7715,117},
{7716,109},
{7717,117},
{7718,109},
{7719,117},
{7720,109},
{7721,117},
{7722,109},
{7723,117},
{7724,109},
{7725,117},
{7726,109},
{7727,117},
{7728,109},
{7729,117},
{7730,109},
{7731,117},
{7732,109},
{7733,117},
{7734,109},
{7735,117},
{7736,109},
{7737,117},
{7738,109},
{7739,117},
{7740,109},
{7741,117},
{7742,109},
{7743,117},
{7744,109},
{7745,117},
{7746,109},
{7747,117},
{7748,109},
{7749,117},
{7750,109},
{7751,117},
{7752,109},
{7753,117},
{7754,109},
{7755,117},
{7756,109},
{7757,117},
{7758,109},
{7759,117},
{7760,109},
{7761,117},
{7762,109},
{7763,117},
{7764,109},
{7765,117},
{7766,109},
{7767,117},
{7768,109},
{7769,117},
{7770,109},
{7771,117},
{7772,109},
{7773,117},
{7774,109},
{7775,117},
{7776,109},
{7777,117},
{7778,109},
{7779,117},
{7780,109},
{7781,117},
{7782,109},
{7783,117},
{7784,109},
{7785,117},
{7786,109},
{7787,117},
{7788,109},
{7789,117},
{7790,109},
{7791,117},
{7792,109},
{7793,117},
{7794,109},
{7795,117},
{7796,109},
{7797,117},
{7798,109},
{7799,117},
{7800,109},
{7801,117},
{7802,109},
{7803,117},
{7804,109},
{7805,117},
{7806,109},
{7807,117},
{7808,109},
{7809,117},
{7810,109},
{7811,117},
{7812,109},
{7813,117},
{7814,109},
{7815,117},
{7816,109},
{7817,117},
{7818,109},
{7819,117},
{7820,109},
{7821,117},
{7822,109},
{7823,117},
{7824,109},
{7825,117},
{7826,109},
{7827,117},
{7828,109},
{7829,117},
{7838,109},
{7839,117},
{7840,109},
{7841,117},
{7842,109},
{7843,117},
{7844,109},
{7845,117},
{7846,109},
{7847,117},
{7848,109},
{7849,117},
{7850,109},
{7851,117},
{7852,109},
{7853,117},
{7854,109},
{7855,117},
{7856,109},
{7857,117},
{7858,109},
{7859,117},
{7860,109},
{7861,117},
{7862,109},
{7863,117},
{7864,109},
{7865,117},
{7866,109},
{7867,117},
{7868,109},
{7869,117},
{7870,109},
{7871,117},
{7872,109},
{7873,117},
{7874,109},
{7875,117},
{7876,109},
{7877,117},
{7878,109},
{7879,117},
{7880,109},
{7881,117},
{7882,109},
{7883,117},
{7884,109},
{7885,117},
{7886,109},
{7887,117},
{7888,109},
{7889,117},
{7890,109},
{7891,117},
{7892,109},
{7893,117},
{7894,109},
{7895,117},
{7896,109},
{7897,117},
{7898,109},
{7899,117},
{7900,109},
{7901,117},
{7902,109},
{7903,117},
{7904,109},
{7905,117},
{7906,109},
{7907,117},
{7908,109},
{7909,117},
{7910,109},
{7911,117},
{7912,109},
{7913,117},
{7914,109},
{7915,117},
{7916,109},
{7917,117},
{7918,109},
{7919,117},
{7920,109},
{7921,117},
{7922,109},
{7923,117},
{7924,109},
{7925,117},
{7926,109},
{7927,117},
{7928,109},
{7929,117},
{7930,109},
{7931,117},
{7932,109},
{7933,117},
{7934,109},
{7935,117},
{7944,109},
{7952,117},
{7958,0},
{7960,109},
{7966,0},
{7968,117},
{7976,109},
{7984,117},
{7992,109},
{8000,117},
{8006,0},
{8008,109},
{8014,0},
{8016,117},
{8024,0},
{8025,109},
{8026,0},
{8027,109},
{8028,0},
{8029,109},
{8030,0},
{8031,109},
{8032,117},
{8040,109},
{8048,117},
{8062,0},
{8064,117},
{8072,101},
{8080,117},
{8088,101},
{8096,117},
{8104,101},
{8112,117},
{8117,0},
{8118,117},
{8120,109},
{8124,101},
{8125,0},
{8126,117},
{8127,0},
{8130,117},
{8133,0},
{8134,117},
{8136,109},
{8140,101},
{8141,0},
{8144,117},
{8148,0},
{8150,117},
{8152,109},
{8156,0},
{8160,117},
{8168,109},
{8173,0},
{8178,117},
{8181,0},
{8182,117},
{8184,109},
{8188,101},
{8189,0},
{8204,64},
{8206,0},
{8255,64},
{8257,0},
{8276,64},
{8277,0},
{8304,6},
{8305,117},
{8306,0},
{8308,6},
{8314,0},
{8319,117},
{8320,6},
{8330,0},
{8335,101},
{8336,117},
{8352,0},
{8400,64},
{8413,0},
{8417,64},
{8418,0},
{8421,64},
{8433,0},
{8450,109},
{8451,0},
{8455,109},
{8456,0},
{8458,117},
{8459,109},
{8462,117},
{8464,109},
{8467,117},
{8468,0},
{8469,109},
{8470,0},
{8472,96},
{8473,109},
{8478,0},
{8484,109},
{8485,0},
{8486,109},
{8487,0},
{8488,109},
{8489,0},
{8490,109},
{8494,96},
{8495,117},
{8496,109},
{8500,117},
{8501,101},
{8505,117},
{8506,0},
{8508,117},
{8510,109},
{8512,0},
{8517,109},
{8518,117},
{8522,0},
{8526,117},
{8527,0},
{8528,6},
{8544,111},
{8560,119},
{8576,103},
{8579,109},
{8580,117},
{8581,103},
{8585,6},
{8586,0},
{9312,6},
{9372,0},
{9398,13},
{9424,21},
{9450,6},
{9472,0},
{10102,6},
{10132,0},
{11264,109},
{11312,117},
{11360,109},
{11361,117},
{11362,109},
{11365,117},
{11367,109},
{11368,117},
{11369,109},
{11370,117},
{11371,109},
{11372,117},
{11373,109},
{11377,117},
{11378,109},
{11379,117},
{11381,109},
{11382,117},
{11390,109},
{11393,117},
{11394,109},
{11395,117},
{11396,109},
{11397,117},
{11398,109},
{11399,117},
{11400,109},
{11401,117},
{11402,109},
{11403,117},
{11404,109},
{11405,117},
{11406,109},
{11407,117},
{11408,109},
{11409,117},
{11410,109},
{11411,117},
{11412,109},
{11413,117},
{11414,109},
{11415,117},
{11416,109},
{11417,117},
{11418,109},
{11419,117},
{11420,109},
{11421,117},
{11422,109},
{11423,117},
{11424,109},
{11425,117},
{11426,109},
{11427,117},
{11428,109},
{11429,117},
{11430,109},
{11431,117},
{11432,109},
{11433,117},
{11434,109},
{11435,117},
{11436,109},
{11437,117},
{11438,109},
{11439,117},
{11440,109},
{11441,117},
{11442,109},
{11443,117},
{11444,109},
{11445,117},
{11446,109},
{11447,117},
{11448,109},
{11449,117},
{11450,109},
{11451,117},
{11452,109},
{11453,117},
{11454,109},
{11455,117},
{11456,109},
{11457,117},
{11458,109},
{11459,117},
{11460,109},
{11461,117},
{11462,109},
{11463,117},
{11464,109},
{11465,117},
{11466,109},
{11467,117},
{11468,109},
{11469,117},
{11470,109},
{11471,117},
{11472,109},
{11473,117},
{11474,109},
{11475,117},
{11476,109},
{11477,117},
{11478,109},
{11479,117},
{11480,109},
{11481,117},
{11482,109},
{11483,117},
{11484,109},
{11485,117},
{11486,109},
{11487,117},
{11488,109},
{11489,117},
{11490,109},
{11491,117},
{11493,0},
{11499,109},
{11500,117},
{11501,109},
{11502,117},
{11503,64},
{11506,109},
{11507,117},
{11508,0},
{11517,6},
{11518,0},
{11520,117},
{11558,0},
{11559,117},
{11560,0},
{11565,117},
{11566,0},
{11568,101},
{11624,0},
{11631,101},
{11632,0},
{11647,64},
{11648,101},
{11671,0},
{11680,101},
{11687,0},
{11688,101},
{11695,0},
{11696,101},
{11703,0},
{11704,101},
{11711,0},
{11712,101},
{11719,0},
{11720,101},
{11727,0},
{11728,101},
{11735,0},
{11736,101},
{11743,0},
{11744,69},
{11776,0},
{11823,5},
{11824,0},
{12293,101},
{12295,103},
{12296,0},
{12321,103},
{12330,64},
{12336,0},
{12337,101},
{12342,0},
{12344,103},
{12347,101},
{12349,0},
{12353,101},
{12439,0},
{12441,64},
{12443,0},
{12445,101},
{12448,0},
{12449,101},
{12539,64},
{12540,101},
{12544,0},
{12549,101},
{12592,0},
{12593,101},
{12687,0},
{12690,6},
{12694,0},
{12704,101},
{12736,0},
{12784,101},
{12800,0},
{12832,6},
{12842,0},
{12872,6},
{12880,0},
{12881,6},
{12896,0},
{12928,6},
{12938,0},
{12977,6},
{12992,0},
{13312,101},
{19904,0},
{19968,101},
{42125,0},
{42192,101},
{42238,0},
{42240,101},
{42509,0},
{42512,101},
{42528,70},
{42538,101},
{42540,0},
{42560,109},
{42561,117},
{42562,109},
{42563,117},
{42564,109},
{42565,117},
{42566,109},
{42567,117},
{42568,109},
{42569,117},
{42570,109},
{42571,117},
{42572,109},
{42573,117},
{42574,109},
{42575,117},
{42576,109},
{42577,117},
{42578,109},
{42579,117},
{42580,109},
{42581,117},
{42582,109},
{42583,117},
{42584,109},
{42585,117},
{42586,109},
{42587,117},
{42588,109},
{42589,117},
{42590,109},
{42591,117},
{42592,109},
{42593,117},
{42594,109},
{42595,117},
{42596,109},
{42597,117},
{42598,109},
{42599,117},
{42600,109},
{42601,117},
{42602,109},
{42603,117},
{42604,109},
{42605,117},
{42606,101},
{42607,64},
{42608,0},
{42612,69},
{42620,64},
{42622,0},
{42623,101},
{42624,109},
{42625,117},
{42626,109},
{42627,117},
{42628,109},
{42629,117},
{42630,109},
{42631,117},
{42632,109},
{42633,117},
{42634,109},
{42635,117},
{42636,109},
{42637,117},
{42638,109},
{42639,117},
{42640,109},
{42641,117},
{42642,109},
{42643,117},
{42644,109},
{42645,117},
{42646,109},
{42647,117},
{42648,109},
{42649,117},
{42650,109},
{42651,117},
{42654,69},
{42656,101},
{42726,103},
{42736,64},
{42738,0},
{42775,101},
{42784,0},
{42786,109},
{42787,117},
{42788,109},
{42789,117},
{42790,109},
{42791,117},
{42792,109},
{42793,117},
{42794,109},
{42795,117},
{42796,109},
{42797,117},
{42798,109},
{42799,117},
{42802,109},
{42803,117},
{42804,109},
{42805,117},
{42806,109},
{42807,117},
{42808,109},
{42809,117},
{42810,109},
{42811,117},
{42812,109},
{42813,117},
{42814,109},
{42815,117},
{42816,109},
{42817,117},
{42818,109},
{42819,117},
{42820,109},
{42821,117},
{42822,109},
{42823,117},
{42824,109},
{42825,117},
{42826,109},
{42827,117},
{42828,109},
{42829,117},
{42830,109},
{42831,117},
{42832,109},
{42833,117},
{42834,109},
{42835,117},
{42836,109},
{42837,117},
{42838,109},
{42839,117},
{42840,109},
{42841,117},
{42842,109},
{42843,117},
{42844,109},
{42845,117},
{42846,109},
{42847,117},
{42848,109},
{42849,117},
{42850,109},
{42851,117},
{42852,109},
{42853,117},
{42854,109},
{42855,117},
{42856,109},
{42857,117},
{42858,109},
{42859,117},
{42860,109},
{42861,117},
{42862,109},
{42863,117},
{42873,109},
{42874,117},
{42875,109},
{42876,117},
{42877,109},
{42879,117},
{42880,109},
{42881,117},
{42882,109},
{42883,117},
{42884,109},
{42885,117},
{42886,109},
{42887,117},
{42888,101},
{42889,0},
{42891,109},
{42892,117},
{42893,109},
{42894,117},
{42895,101},
{42896,109},
{42897,117},
{42898,109},
{42899,117},
{42902,109},
{42903,117},
{42904,109},
{42905,117},
{42906,109},
{42907,117},
{42908,109},
{42909,117},
{42910,109},
{42911,117},
{42912,109},
{42913,117},
{42914,109},
{42915,117},
{42916,109},
{42917,117},
{42918,109},
{42919,117},
{42920,109},
{42921,117},
{42922,109},
{42927,117},
{42928,109},
{42933,117},
{42934,109},
{42935,117},
{42936,109},
{42937,117},
{42938,109},
{42939,117},
{42940,109},
{42941,117},
{42942,109},
{42943,117},
{42944,109},
{42945,117},
{42946,109},
{42947,117},
{42948,109},
{42952,117},
{42953,109},
{42954,117},
{42955,109},
{42957,117},
{42958,109},
{42959,117},
{42960,109},
{42961,117},
{42962,109},
{42963,117},
{42964,109},
{42965,117},
{42966,109},
{42967,117},
{42968,109},
{42969,117},
{42970,109},
{42971,117},
{42972,109},
{42974,0},
{42978,109},
{42979,0},
{42993,117},
{42997,109},
{42998,117},
{42999,101},
{43000,117},
{43003,101},
{43010,69},
{43011,101},
{43014,64},
{43015,101},
{43019,69},
{43020,101},
{43043,69},
{43048,0},
{43052,64},
{43053,0},
{43056,6},
{43062,0},
{43072,101},
{43124,0},
{43136,69},
{43138,101},
{43188,69},
{43204,64},
{43205,69},
{43206,0},
{43216,70},
{43226,0},
{43232,64},
{43250,101},
{43256,0},
{43259,101},
{43260,0},
{43261,101},
{43263,69},
{43264,70},
{43274,101},
{43302,69},
{43307,64},
{43310,0},
{43312,101},
{43335,69},
{43347,64},
{43348,0},
{43360,101},
{43389,0},
{43392,69},
{43396,101},
{43443,64},
{43444,69},
{43456,64},
{43457,0},
{43471,101},
{43472,70},
{43482,0},
{43488,101},
{43493,69},
{43494,101},
{43504,70},
{43514,101},
{43519,0},
{43520,101},
{43561,69},
{43575,0},
{43584,101},
{43587,69},
{43588,101},
{43596,69},
{43598,0},
{43600,70},
{43610,0},
{43616,101},
{43639,0},
{43642,101},
{43643,69},
{43646,101},
{43696,69},
{43697,101},
{43698,69},
{43701,101},
{43703,69},
{43705,101},
{43710,69},
{43711,64},
{43712,101},
{43713,64},
{43714,101},
{43715,0},
{43739,101},
{43742,0},
{43744,101},
{43755,69},
{43760,0},
{43762,101},
{43765,69},
{43766,64},
{43767,0},
{43777,101},
{43783,0},
{43785,101},
{43791,0},
{43793,101},
{43799,0},
{43808,101},
{43815,0},
{43816,101},
{43823,0},
{43824,117},
{43867,0},
{43868,117},
{43882,0},
{43884,109},
{43886,0},
{43888,117},
{43968,101},
{44003,69},
{44011,0},
{44012,64},
{44014,0},
{44016,70},
{44026,0},
{44032,101},
{55204,0},
{55216,101},
{55239,0},
{55243,101},
{55292,0},
{63744,101},
{64110,0},
{64112,101},
{64218,0},
{64256,117},
{64263,0},
{64275,117},
{64280,0},
{64285,101},
{64286,69},
{64287,101},
{64297,0},
{64298,101},
{64311,0},
{64312,101},
{64317,0},
{64318,101},
{64319,0},
{64320,101},
{64322,0},
{64323,101},
{64325,0},
{64326,101},
{64434,0},
{64467,101},
{64606,5},
{64612,101},
{64830,0},
{64848,101},
{64912,0},
{64914,101},
{64968,0},
{65008,101},
{65018,5},
{65020,0},
{65024,64},
{65040,0},
{65056,64},
{65072,0},
{65075,64},
{65077,0},
{65101,64},
{65104,0},
{65136,5},
{65137,101},
{65138,5},
{65139,101},
{65140,5},
{65141,0},
{65142,5},
{65143,101},
{65144,5},
{65145,101},
{65146,5},
{65147,101},
{65148,5},
{65149,101},
{65150,5},
{65151,101},
{65277,0},
{65296,70},
{65306,0},
{65313,109},
{65339,0},
{65343,64},
{65344,0},
{65345,117},
{65371,0},
{65381,64},
{65382,101},
{65438,69},
{65440,101},
{65471,0},
{65474,101},
{65480,0},
{65482,101},
{65488,0},
{65490,101},
{65496,0},
{65498,101},
{65501,0},
{65536,101},
{65548,0},
{65549,101},
{65575,0},
{65576,101},
{65595,0},
{65596,101},
{65598,0},
{65599,101},
{65614,0},
{65616,101},
{65630,0},
{65664,101},
{65787,0},
{65799,6},
{65844,0},
{65856,103},
{65909,6},
{65913,0},
{65930,6},
{65932,0},
{66045,64},
{66046,0},
{66176,101},
{66205,0},
{66208,101},
{66257,0},
{66272,64},
{66273,6},
{66300,0},
{66304,101},
{66336,6},
{66340,0},
{66349,101},
{66369,103},
{66370,101},
{66378,103},
{66379,0},
{66384,101},
{66422,69},
{66427,0},
{66432,101},
{66462,0},
{66464,101},
{66500,0},
{66504,101},
{66512,0},
{66513,103},
{66518,0},
{66560,109},
{66600,117},
{66640,101},
{66718,0},
{66720,70},
{66730,0},
{66736,109},
{66772,0},
{66776,117},
{66812,0},
{66816,101},
{66856,0},
{66864,101},
{66916,0},
{66928,109},
{66939,0},
{66940,109},
{66955,0},
{66956,109},
{66963,0},
{66964,109},
{66966,0},
{66967,117},
{66978,0},
{66979,117},
{66994,0},
{66995,117},
{67002,0},
{67003,117},
{67005,0},
{67008,101},
{67060,0},
{67072,101},
{67383,0},
{67392,101},
{67414,0},
{67424,101},
{67432,0},
{67456,117},
{67457,101},
{67459,117},
{67462,0},
{67463,117},
{67505,0},
{67506,117},
{67520,0},
{67584,101},
{67590,0},
{67592,101},
{67593,0},
{67594,101},
{67638,0},
{67639,101},
{67641,0},
{67644,101},
{67645,0},
{67647,101},
{67670,0},
{67672,6},
{67680,101},
{67703,0},
{67705,6},
{67712,101},
{67743,0},
{67751,6},
{67760,0},
{67808,101},
{67827,0},
{67828,101},
{67830,0},
{67835,6},
{67840,101},
{67862,6},
{67868,0},
{67872,101},
{67898,0},
{67904,101},
{67930,0},
{67968,101},
{68024,0},
{68028,6},
{68030,101},
{68032,6},
{68048,0},
{68050,6},
{68096,101},
{68097,69},
{68100,0},
{68101,69},
{68103,0},
{68108,69},
{68112,101},
{68116,0},
{68117,101},
{68120,0},
{68121,101},
{68150,0},
{68152,64},
{68155,0},
{68159,64},
{68160,6},
{68169,0},
{68192,101},
{68221,6},
{68223,0},
{68224,101},
{68253,6},
{68256,0},
{68288,101},
{68296,0},
{68297,101},
{68325,64},
{68327,0},
{68331,6},
{68336,0},
{68352,101},
{68406,0},
{68416,101},
{68438,0},
{68440,6},
{68448,101},
{68467,0},
{68472,6},
{68480,101},
{68498,0},
{68521,6},
{68528,0},
{68608,101},
{68681,0},
{68736,109},
{68787,0},
{68800,117},
{68851,0},
{68858,6},
{68864,101},
{68900,69},
{68904,0},
{68912,70},
{68922,0},
{68928,70},
{68938,101},
{68944,109},
{68966,0},
{68969,69},
{68970,64},
{68974,0},
{68975,101},
{68976,117},
{68998,0},
{69216,6},
{69247,0},
{69248,101},
{69290,0},
{69291,69},
{69293,0},
{69296,101},
{69298,0},
{69314,101},
{69320,0},
{69323,69},
{69326,64},
{69328,0},
{69337,101},
{69359,0},
{69360,64},
{69363,69},
{69364,64},
{69365,69},
{69366,64},
{69367,69},
{69369,64},
{69370,69},
{69373,64},
{69376,101},
{69405,6},
{69415,101},
{69416,0},
{69424,101},
{69446,64},
{69457,6},
{69461,0},
{69488,101},
{69506,64},
{69510,0},
{69552,101},
{69573,6},
{69580,0},
{69600,101},
{69623,0},
{69632,69},
{69635,101},
{69688,69},
{69702,64},
{69703,0},
{69714,6},
{69734,70},
{69744,64},
{69745,101},
{69747,69},
{69749,101},
{69750,0},
{69759,64},
{69760,69},
{69763,101},
{69808,69},
{69817,64},
{69819,0},
{69826,69},
{69827,0},
{69840,101},
{69865,0},
{69872,70},
{69882,0},
{69888,69},
{69891,101},
{69927,69},
{69939,64},
{69941,0},
{69942,70},
{69952,0},
{69956,101},
{69957,69},
{69959,101},
{69960,0},
{69968,101},
{70003,64},
{70004,0},
{70006,101},
{70007,0},
{70016,69},
{70019,101},
{70067,69},
{70080,64},
{70081,101},
{70085,0},
{70089,64},
{70093,0},
{70094,69},
{70096,70},
{70106,101},
{70107,0},
{70108,101},
{70109,0},
{70113,6},
{70133,0},
{70144,101},
{70162,0},
{70163,101},
{70188,69},
{70197,64},
{70199,69},
{70200,0},
{70206,69},
{70207,101},
{70209,69},
{70210,0},
{70272,101},
{70279,0},
{70280,101},
{70281,0},
{70282,101},
{70286,0},
{70287,101},
{70302,0},
{70303,101},
{70313,0},
{70320,101},
{70367,69},
{70377,64},
{70379,0},
{70384,70},
{70394,0},
{70400,69},
{70404,0},
{70405,101},
{70413,0},
{70415,101},
{70417,0},
{70419,101},
{70441,0},
{70442,101},
{70449,0},
{70450,101},
{70452,0},
{70453,101},
{70458,0},
{70459,64},
{70461,101},
{70462,69},
{70469,0},
{70471,69},
{70473,0},
{70475,69},
{70477,64},
{70478,0},
{70480,101},
{70481,0},
{70487,69},
{70488,0},
{70493,101},
{70498,69},
{70500,0},
{70502,64},
{70509,0},
{70512,64},
{70517,0},
{70528,101},
{70538,0},
{70539,101},
{70540,0},
{70542,101},
{70543,0},
{70544,101},
{70582,0},
{70583,101},
{70584,69},
{70593,0},
{70594,69},
{70595,0},
{70597,69},
{70598,0},
{70599,69},
{70603,0},
{70604,69},
{70606,64},
{70609,101},
{70610,64},
{70611,101},
{70612,0},
{70625,64},
{70627,0},
{70656,101},
{70709,69},
{70722,64},
{70723,69},
{70726,64},
{70727,101},
{70731,0},
{70736,70},
{70746,0},
{70750,64},
{70751,101},
{70754,0},
{70784,101},
{70832,69},
{70850,64},
{70852,101},
{70854,0},
{70855,101},
{70856,0},
{70864,70},
{70874,0},
{71040,101},
{71087,69},
{71094,0},
{71096,69},
{71103,64},
{71105,0},
{71128,101},
{71132,69},
{71134,0},
{71168,101},
{71216,69},
{71231,64},
{71232,69},
{71233,0},
{71236,101},
{71237,0},
{71248,70},
{71258,0},
{71296,101},
{71339,69},
{71350,64},
{71352,101},
{71353,0},
{71360,70},
{71370,0},
{71376,70},
{71396,0},
{71424,101},
{71451,0},
{71453,69},
{71467,64},
{71468,0},
{71472,70},
{71482,6},
{71484,0},
{71488,101},
{71495,0},
{71680,101},
{71724,69},
{71737,64},
{71739,0},
{71840,109},
{71872,117},
{71904,70},
{71914,6},
{71923,0},
{71935,101},
{71943,0},
{71945,101},
{71946,0},
{71948,101},
{71956,0},
{71957,101},
{71959,0},
{71960,101},
{71984,69},
{71990,0},
{71991,69},
{71993,0},
{71995,69},
{71997,64},
{71999,101},
{72000,69},
{72001,101},
{72002,69},
{72003,64},
{72004,0},
{72016,70},
{72026,0},
{72096,101},
{72104,0},
{72106,101},
{72145,69},
{72152,0},
{72154,69},
{72160,64},
{72161,101},
{72162,0},
{72163,101},
{72164,69},
{72165,0},
{72192,101},
{72193,69},
{72203,101},
{72243,64},
{72245,69},
{72250,101},
{72251,69},
{72255,0},
{72263,64},
{72264,0},
{72272,101},
{72273,69},
{72284,101},
{72330,69},
{72344,64},
{72346,0},
{72349,101},
{72350,0},
{72368,101},
{72441,0},
{72458,101},
{72459,0},
{72544,69},
{72552,0},
{72640,101},
{72673,0},
{72688,70},
{72698,0},
{72704,101},
{72713,0},
{72714,101},
{72751,69},
{72759,0},
{72760,69},
{72767,64},
{72768,101},
{72769,0},
{72784,70},
{72794,6},
{72813,0},
{72818,101},
{72848,0},
{72850,69},
{72872,0},
{72873,69},
{72887,0},
{72960,101},
{72967,0},
{72968,101},
{72970,0},
{72971,101},
{73009,69},
{73015,0},
{73018,69},
{73019,0},
{73020,69},
{73022,0},
{73023,69},
{73026,64},
{73027,69},
{73028,64},
{73030,101},
{73031,69},
{73032,0},
{73040,70},
{73050,0},
{73056,101},
{73062,0},
{73063,101},
{73065,0},
{73066,101},
{73098,69},
{73103,0},
{73104,69},
{73106,0},
{73107,69},
{73111,64},
{73112,101},
{73113,0},
{73120,70},
{73130,0},
{73136,101},
{73180,0},
{73184,70},
{73194,0},
{73200,69},
{73201,101},
{73202,0},
{73440,101},
{73459,69},
{73463,0},
{73472,69},
{73474,101},
{73475,69},
{73476,101},
{73489,0},
{73490,101},
{73524,69},
{73531,0},
{73534,69},
{73537,64},
{73539,0},
{73552,70},
{73562,64},
{73563,0},
{73648,101},
{73649,0},
{73664,6},
{73685,0},
{73728,101},
{74650,0},
{74752,103},
{74864,0},
{74869,103},
{74880,101},
{75076,0},
{75088,103},
{75399,0},
{77712,101},
{77809,0},
{77824,101},
{78896,0},
{78912,64},
{78913,101},
{78919,64},
{78934,0},
{78944,101},
{82939,0},
{82944,101},
{83527,0},
{90368,101},
{90398,69},
{90415,64},
{90416,70},
{90426,0},
{92160,101},
{92729,0},
{92736,101},
{92767,0},
{92768,70},
{92778,0},
{92784,101},
{92863,0},
{92864,70},
{92874,0},
{92880,101},
{92910,0},
{92912,64},
{92917,0},
{92928,101},
{92976,64},
{92983,0},
{92992,101},
{92996,0},
{93008,70},
{93018,0},
{93019,6},
{93026,0},
{93027,101},
{93048,0},
{93053,101},
{93072,0},
{93504,101},
{93549,0},
{93552,70},
{93562,0},
{93760,109},
{93792,117},
{93824,6},
{93847,0},
{93856,109},
{93881,0},
{93883,117},
{93908,0},
{93952,101},
{94027,0},
{94031,69},
{94032,101},
{94033,69},
{94088,0},
{94095,69},
{94099,101},
{94112,0},
{94176,101},
{94178,0},
{94179,101},
{94180,64},
{94181,0},
{94192,69},
{94194,101},
{94196,103},
{94199,0},
{94208,101},
{101595,0},
{101631,101},
{101665,0},
{101760,101},
{101875,0},
{101888,101},
{102802,0},
{102816,101},
{102867,0},
{110576,101},
{110580,0},
{110581,101},
{110588,0},
{110589,101},
{110591,0},
{110592,101},
{110889,0},
{110898,101},
{110899,0},
{110928,101},
{110931,0},
{110933,101},
{110934,0},
{110948,101},
{110953,0},
{110960,101},
{111356,0},
{113664,101},
{113771,0},
{113776,101},
{113789,0},
{113792,101},
{113801,0},
{113808,101},
{113818,0},
{113821,64},
{113822,69},
{113823,0},
{118000,70},
{118010,0},
{118528,64},
{118574,0},
{118576,64},
{118599,0},
{119079,64},
{119081,0},
{119141,64},
{119146,0},
{119149,64},
{119155,0},
{119163,64},
{119171,0},
{119173,64},
{119180,0},
{119210,64},
{119214,0},
{119362,64},
{119365,0},
{119376,64},
{119379,0},
{119387,64},
{119389,0},
{119391,64},
{119392,0},
{119424,64},
{119426,0},
{119488,6},
{119508,0},
{119520,6},
{119540,0},
{119648,6},
{119673,0},
{119808,109},
{119834,117},
{119860,109},
{119886,117},
{119893,0},
{119894,117},
{119912,109},
{119938,117},
{119964,109},
{119965,0},
{119966,109},
{119968,0},
{119970,109},
{119971,0},
{119973,109},
{119975,0},
{119977,109},
{119981,0},
{119982,109},
{119990,117},
{119994,0},
{119995,117},
{119996,0},
{119997,117},
{120004,0},
{120005,117},
{120016,109},
{120042,117},
{120068,109},
{120070,0},
{120071,109},
{120075,0},
{120077,109},
{120085,0},
{120086,109},
{120093,0},
{120094,117},
{120120,109},
{120122,0},
{120123,109},
{120127,0},
{120128,109},
{120133,0},
{120134,109},
{120135,0},
{120138,109},
{120145,0},
{120146,117},
{120172,109},
{120198,117},
{120224,109},
{120250,117},
{120276,109},
{120302,117},
{120328,109},
{120354,117},
{120380,109},
{120406,117},
{120432,109},
{120458,117},
{120487,0},
{120488,109},
{120513,0},
{120514,117},
{120539,0},
{120540,117},
{120546,109},
{120571,0},
{120572,117},
{120597,0},
{120598,117},
{120604,109},
{120629,0},
{120630,117},
{120655,0},
{120656,117},
{120662,109},
{120687,0},
{120688,117},
{120713,0},
{120714,117},
{120720,109},
{120745,0},
{120746,117},
{120771,0},
{120772,117},
{120778,109},
{120779,117},
{120780,0},
{120782,70},
{120832,0},
{121344,64},
{121399,0},
{121403,64},
{121453,0},
{121461,64},
{121462,0},
{121476,64},
{121477,0},
{121499,64},
{121504,0},
{121505,64},
{121520,0},
{122624,117},
{122634,101},
{122635,117},
{122688,109},
{122689,117},
{122696,109},
{122697,117},
{122698,109},
{122699,117},
{122701,109},
{122702,117},
{122705,109},
{122706,117},
{122728,109},
{122729,117},
{122730,109},
{122731,117},
{122732,109},
{122733,117},
{122734,109},
{122735,117},
{122738,109},
{122739,117},
{122740,109},
{122741,117},
{122742,109},
{122743,117},
{122744,109},
{122745,117},
{122746,109},
{122747,117},
{122748,109},
{122749,117},
{122750,109},
{122751,117},
{122752,101},
{122754,0},
{122768,117},
{122775,0},
{122829,117},
{122880,69},
{122887,0},
{122888,69},
{122905,0},
{122907,69},
{122914,0},
{122915,69},
{122917,0},
{122918,69},
{122923,0},
{122928,117},
{122990,0},
{123023,69},
{123024,0},
{123136,101},
{123181,0},
{123184,64},
{123191,101},
{123198,0},
{123200,70},
{123210,0},
{123214,101},
{123215,0},
{123536,101},
{123566,64},
{123567,0},
{123584,101},
{123628,64},
{123632,70},
{123642,0},
{124112,101},
{124140,64},
{124144,70},
{124154,0},
{124368,101},
{124398,64},
{124400,101},
{124401,70},
{124411,0},
{124608,101},
{124639,0},
{124640,101},
{124643,69},
{124644,101},
{124646,69},
{124647,101},
{124654,69},
{124656,101},
{124661,69},
{124662,0},
{124670,101},
{124672,0},
{124896,101},
{124903,0},
{124904,101},
{124908,0},
{124909,101},
{124911,0},
{124912,101},
{124927,0},
{124928,101},
{125125,0},
{125127,6},
{125136,64},
{125143,0},
{125184,109},
{125218,117},
{125252,64},
{125255,69},
{125256,64},
{125259,101},
{125260,0},
{125264,70},
{125274,0},
{126065,6},
{126124,0},
{126125,6},
{126128,0},
{126129,6},
{126133,0},
{126209,6},
{126254,0},
{126255,6},
{126270,0},
{126464,101},
{126468,0},
{126469,101},
{126496,0},
{126497,101},
{126499,0},
{126500,101},
{126501,0},
{126503,101},
{126504,0},
{126505,101},
{126515,0},
{126516,101},
{126520,0},
{126521,101},
{126522,0},
{126523,101},
{126524,0},
{126530,101},
{126531,0},
{126535,101},
{126536,0},
{126537,101},
{126538,0},
{126539,101},
{126540,0},
{126541,101},
{126544,0},
{126545,101},
{126547,0},
{126548,101},
{126549,0},
{126551,101},
{126552,0},
{126553,101},
{126554,0},
{126555,101},
{126556,0},
{126557,101},
{126558,0},
{126559,101},
{126560,0},
{126561,101},
{126563,0},
{126564,101},
{126565,0},
{126567,101},
{126571,0},
{126572,101},
{126579,0},
{126580,101},
{126584,0},
{126585,101},
{126589,0},
{126590,101},
{126591,0},
{126592,101},
{126602,0},
{126603,101},
{126620,0},
{126625,101},
{126628,0},
{126629,101},
{126634,0},
{126635,101},
{126652,0},
{127232,6},
{127245,0},
{127280,13},
{127306,0},
{127312,13},
{127338,0},
{127344,13},
{127370,0},
{130032,70},
{130042,0},
{131072,101},
{173792,0},
{173824,101},
{178207,0},
{178208,101},
{183982,0},
{183984,101},
{191457,0},
{191472,101},
{192094,0},
{194560,101},
{195102,0},
{196608,101},
{201547,0},
{201552,101},
{210042,0},
{249856,101},
{261184,0},
{917760,64},
{918000,0},
};
static const struct { U first, last, kind; } case_kinds[] = {
{39,39,2},
{46,46,2},
{58,58,2},
{65,90,1},
{94,94,2},
{96,96,2},
{97,122,1},
{168,168,2},
{170,170,1},
{173,173,2},
{175,175,2},
{180,180,2},
{181,181,1},
{183,184,2},
{186,186,1},
{192,214,1},
{216,246,1},
{248,442,1},
{444,447,1},
{452,659,1},
{662,687,1},
{688,879,2},
{880,883,1},
{884,885,2},
{886,887,1},
{890,890,2},
{891,893,1},
{895,895,1},
{900,901,2},
{902,902,1},
{903,903,2},
{904,906,1},
{908,908,1},
{910,929,1},
{931,1013,1},
{1015,1153,1},
{1155,1161,2},
{1162,1327,1},
{1329,1366,1},
{1368,1369,2},
{1375,1375,2},
{1376,1416,1},
{1419,1420,2},
{1425,1469,2},
{1471,1471,2},
{1473,1474,2},
{1476,1477,2},
{1479,1481,2},
{1524,1524,2},
{1536,1541,2},
{1552,1562,2},
{1564,1564,2},
{1600,1600,2},
{1611,1631,2},
{1648,1648,2},
{1750,1757,2},
{1759,1768,2},
{1770,1773,2},
{1807,1807,2},
{1809,1809,2},
{1840,1866,2},
{1958,1968,2},
{2027,2037,2},
{2042,2042,2},
{2045,2045,2},
{2070,2093,2},
{2137,2139,2},
{2184,2184,2},
{2192,2193,2},
{2199,2207,2},
{2249,2306,2},
{2362,2362,2},
{2364,2364,2},
{2369,2376,2},
{2381,2381,2},
{2385,2391,2},
{2402,2403,2},
{2417,2417,2},
{2433,2433,2},
{2492,2492,2},
{2497,2500,2},
{2509,2509,2},
{2530,2531,2},
{2558,2558,2},
{2561,2562,2},
{2620,2620,2},
{2625,2626,2},
{2631,2632,2},
{2635,2637,2},
{2641,2641,2},
{2672,2673,2},
{2677,2677,2},
{2689,2690,2},
{2748,2748,2},
{2753,2757,2},
{2759,2760,2},
{2765,2765,2},
{2786,2787,2},
{2810,2815,2},
{2817,2817,2},
{2876,2876,2},
{2879,2879,2},
{2881,2884,2},
{2893,2893,2},
{2899,2902,2},
{2914,2915,2},
{2946,2946,2},
{3008,3008,2},
{3021,3021,2},
{3072,3072,2},
{3076,3076,2},
{3132,3132,2},
{3134,3136,2},
{3142,3144,2},
{3146,3149,2},
{3157,3158,2},
{3170,3171,2},
{3201,3201,2},
{3260,3260,2},
{3263,3263,2},
{3270,3270,2},
{3276,3277,2},
{3298,3299,2},
{3328,3329,2},
{3387,3388,2},
{3393,3396,2},
{3405,3405,2},
{3426,3427,2},
{3457,3457,2},
{3530,3530,2},
{3538,3540,2},
{3542,3542,2},
{3633,3633,2},
{3636,3642,2},
{3654,3662,2},
{3761,3761,2},
{3764,3772,2},
{3782,3782,2},
{3784,3790,2},
{3864,3865,2},
{3893,3893,2},
{3895,3895,2},
{3897,3897,2},
{3953,3966,2},
{3968,3972,2},
{3974,3975,2},
{3981,3991,2},
{3993,4028,2},
{4038,4038,2},
{4141,4144,2},
{4146,4151,2},
{4153,4154,2},
{4157,4158,2},
{4184,4185,2},
{4190,4192,2},
{4209,4212,2},
{4226,4226,2},
{4229,4230,2},
{4237,4237,2},
{4253,4253,2},
{4256,4293,1},
{4295,4295,1},
{4301,4301,1},
{4304,4346,1},
{4348,4348,2},
{4349,4351,1},
{4957,4959,2},
{5024,5109,1},
{5112,5117,1},
{5906,5908,2},
{5938,5939,2},
{5970,5971,2},
{6002,6003,2},
{6068,6069,2},
{6071,6077,2},
{6086,6086,2},
{6089,6099,2},
{6103,6103,2},
{6109,6109,2},
{6155,6159,2},
{6211,6211,2},
{6277,6278,2},
{6313,6313,2},
{6432,6434,2},
{6439,6440,2},
{6450,6450,2},
{6457,6459,2},
{6679,6680,2},
{6683,6683,2},
{6742,6742,2},
{6744,6750,2},
{6752,6752,2},
{6754,6754,2},
{6757,6764,2},
{6771,6780,2},
{6783,6783,2},
{6823,6823,2},
{6832,6896,2},
{6912,6915,2},
{6964,6964,2},
{6966,6970,2},
{6972,6972,2},
{6978,6978,2},
{7019,7027,2},
{7040,7041,2},
{7074,7077,2},
{7080,7081,2},
{7083,7085,2},
{7142,7142,2},
{7144,7145,2},
{7149,7149,2},
{7151,7153,2},
{7212,7219,2},
{7222,7223,2},
{7288,7293,2},
{7296,7306,1},
{7312,7354,1},
{7357,7359,1},
{7376,7378,2},
{7380,7392,2},
{7394,7400,2},
{7405,7405,2},
{7412,7412,2},
{7416,7417,2},
{7424,7467,1},
{7468,7530,2},
{7531,7543,1},
{7544,7544,2},
{7545,7578,1},
{7579,7679,2},
{7680,7957,1},
{7960,7965,1},
{7968,8005,1},
{8008,8013,1},
{8016,8023,1},
{8025,8025,1},
{8027,8027,1},
{8029,8029,1},
{8031,8061,1},
{8064,8116,1},
{8118,8124,1},
{8125,8125,2},
{8126,8126,1},
{8127,8129,2},
{8130,8132,1},
{8134,8140,1},
{8141,8143,2},
{8144,8147,1},
{8150,8155,1},
{8157,8159,2},
{8160,8172,1},
{8173,8175,2},
{8178,8180,1},
{8182,8188,1},
{8189,8190,2},
{8203,8207,2},
{8216,8217,2},
{8228,8228,2},
{8231,8231,2},
{8234,8238,2},
{8288,8292,2},
{8294,8303,2},
{8305,8305,2},
{8319,8319,2},
{8335,8351,2},
{8400,8432,2},
{8450,8450,1},
{8455,8455,1},
{8458,8467,1},
{8469,8469,1},
{8473,8477,1},
{8484,8484,1},
{8486,8486,1},
{8488,8488,1},
{8490,8493,1},
{8495,8500,1},
{8505,8505,1},
{8508,8511,1},
{8517,8521,1},
{8526,8526,1},
{8544,8575,1},
{8579,8580,1},
{9398,9449,1},
{11264,11387,1},
{11388,11389,2},
{11390,11492,1},
{11499,11502,1},
{11503,11505,2},
{11506,11507,1},
{11520,11557,1},
{11559,11559,1},
{11565,11565,1},
{11631,11631,2},
{11647,11647,2},
{11744,11775,2},
{11823,11823,2},
{12293,12293,2},
{12330,12333,2},
{12337,12341,2},
{12347,12347,2},
{12441,12446,2},
{12540,12542,2},
{40981,40981,2},
{42232,42237,2},
{42508,42508,2},
{42560,42605,1},
{42607,42610,2},
{42612,42621,2},
{42623,42623,2},
{42624,42651,1},
{42652,42655,2},
{42736,42737,2},
{42752,42785,2},
{42786,42863,1},
{42864,42864,2},
{42865,42887,1},
{42888,42890,2},
{42891,42894,1},
{42896,42973,1},
{42978,42978,1},
{42993,42996,2},
{42997,42998,1},
{43000,43001,2},
{43002,43002,1},
{43010,43010,2},
{43014,43014,2},
{43019,43019,2},
{43045,43046,2},
{43052,43052,2},
{43204,43205,2},
{43232,43249,2},
{43263,43263,2},
{43302,43309,2},
{43335,43345,2},
{43392,43394,2},
{43443,43443,2},
{43446,43449,2},
{43452,43453,2},
{43471,43471,2},
{43493,43494,2},
{43561,43566,2},
{43569,43570,2},
{43573,43574,2},
{43587,43587,2},
{43596,43596,2},
{43632,43632,2},
{43644,43644,2},
{43696,43696,2},
{43698,43700,2},
{43703,43704,2},
{43710,43711,2},
{43713,43713,2},
{43741,43741,2},
{43756,43757,2},
{43763,43764,2},
{43766,43766,2},
{43824,43866,1},
{43867,43871,2},
{43872,43880,1},
{43881,43883,2},
{43884,43885,1},
{43888,43967,1},
{44005,44005,2},
{44008,44008,2},
{44013,44013,2},
{64256,64262,1},
{64275,64279,1},
{64286,64286,2},
{64434,64450,2},
{65024,65039,2},
{65043,65043,2},
{65056,65071,2},
{65106,65106,2},
{65109,65109,2},
{65279,65279,2},
{65287,65287,2},
{65294,65294,2},
{65306,65306,2},
{65313,65338,1},
{65342,65342,2},
{65344,65344,2},
{65345,65370,1},
{65392,65392,2},
{65438,65439,2},
{65507,65507,2},
{65529,65531,2},
{66045,66045,2},
{66272,66272,2},
{66422,66426,2},
{66560,66639,1},
{66736,66771,1},
{66776,66811,1},
{66928,66938,1},
{66940,66954,1},
{66956,66962,1},
{66964,66965,1},
{66967,66977,1},
{66979,66993,1},
{66995,67001,1},
{67003,67004,1},
{67456,67461,2},
{67463,67504,2},
{67506,67519,2},
{68097,68099,2},
{68101,68102,2},
{68108,68111,2},
{68152,68154,2},
{68159,68159,2},
{68325,68326,2},
{68736,68786,1},
{68800,68850,1},
{68900,68903,2},
{68942,68942,2},
{68944,68965,1},
{68969,68973,2},
{68975,68975,2},
{68976,68997,1},
{69291,69292,2},
{69317,69317,2},
{69321,69327,2},
{69360,69375,2},
{69446,69456,2},
{69506,69509,2},
{69633,69633,2},
{69688,69702,2},
{69744,69744,2},
{69747,69748,2},
{69759,69761,2},
{69811,69814,2},
{69817,69818,2},
{69821,69821,2},
{69826,69826,2},
{69837,69837,2},
{69888,69890,2},
{69927,69931,2},
{69933,69940,2},
{70003,70003,2},
{70016,70017,2},
{70070,70078,2},
{70089,70092,2},
{70095,70095,2},
{70191,70193,2},
{70196,70196,2},
{70198,70199,2},
{70206,70206,2},
{70209,70209,2},
{70367,70367,2},
{70371,70378,2},
{70400,70401,2},
{70459,70460,2},
{70464,70464,2},
{70502,70508,2},
{70512,70516,2},
{70587,70592,2},
{70606,70606,2},
{70608,70608,2},
{70610,70610,2},
{70625,70626,2},
{70712,70719,2},
{70722,70724,2},
{70726,70726,2},
{70750,70750,2},
{70835,70840,2},
{70842,70842,2},
{70847,70848,2},
{70850,70851,2},
{71090,71093,2},
{71100,71101,2},
{71103,71104,2},
{71132,71133,2},
{71219,71226,2},
{71229,71229,2},
{71231,71232,2},
{71339,71339,2},
{71341,71341,2},
{71344,71349,2},
{71351,71351,2},
{71453,71453,2},
{71455,71455,2},
{71458,71461,2},
{71463,71467,2},
{71727,71735,2},
{71737,71738,2},
{71840,71903,1},
{71995,71996,2},
{71998,71998,2},
{72003,72003,2},
{72148,72151,2},
{72154,72155,2},
{72160,72160,2},
{72193,72202,2},
{72243,72248,2},
{72251,72254,2},
{72263,72263,2},
{72273,72278,2},
{72281,72283,2},
{72330,72342,2},
{72344,72345,2},
{72544,72544,2},
{72546,72548,2},
{72550,72550,2},
{72752,72758,2},
{72760,72765,2},
{72767,72767,2},
{72850,72871,2},
{72874,72880,2},
{72882,72883,2},
{72885,72886,2},
{73009,73014,2},
{73018,73018,2},
{73020,73021,2},
{73023,73029,2},
{73031,73031,2},
{73104,73105,2},
{73109,73109,2},
{73111,73111,2},
{73177,73177,2},
{73200,73200,2},
{73459,73460,2},
{73472,73473,2},
{73526,73530,2},
{73536,73536,2},
{73538,73538,2},
{73562,73562,2},
{78896,78912,2},
{78919,78933,2},
{90398,90409,2},
{90413,90415,2},
{92912,92916,2},
{92976,92982,2},
{92992,92995,2},
{93504,93506,2},
{93547,93548,2},
{93760,93823,1},
{93856,93880,1},
{93883,93907,1},
{94031,94031,2},
{94095,94111,2},
{94176,94177,2},
{94179,94180,2},
{94194,94195,2},
{110576,110579,2},
{110581,110587,2},
{110589,110590,2},
{113821,113822,2},
{113824,113827,2},
{118528,118573,2},
{118576,118598,2},
{119079,119080,2},
{119143,119145,2},
{119155,119170,2},
{119173,119179,2},
{119210,119213,2},
{119362,119364,2},
{119387,119388,2},
{119808,119892,1},
{119894,119964,1},
{119966,119967,1},
{119970,119970,1},
{119973,119974,1},
{119977,119980,1},
{119982,119993,1},
{119995,119995,1},
{119997,120003,1},
{120005,120069,1},
{120071,120074,1},
{120077,120084,1},
{120086,120092,1},
{120094,120121,1},
{120123,120126,1},
{120128,120132,1},
{120134,120134,1},
{120138,120144,1},
{120146,120486,1},
{120488,120512,1},
{120514,120538,1},
{120540,120570,1},
{120572,120596,1},
{120598,120628,1},
{120630,120654,1},
{120656,120686,1},
{120688,120712,1},
{120714,120744,1},
{120746,120770,1},
{120772,120779,1},
{121344,121398,2},
{121403,121452,2},
{121461,121461,2},
{121476,121476,2},
{121499,121503,2},
{121505,121519,2},
{122624,122633,1},
{122635,122751,1},
{122768,122774,1},
{122829,122886,2},
{122888,122904,2},
{122907,122913,2},
{122915,122916,2},
{122918,122922,2},
{122928,122989,2},
{123023,123023,2},
{123184,123197,2},
{123566,123566,2},
{123628,123631,2},
{124139,124143,2},
{124398,124399,2},
{124643,124643,2},
{124646,124646,2},
{124654,124655,2},
{124661,124661,2},
{124671,124671,2},
{125136,125142,2},
{125184,125251,1},
{125252,125259,2},
{127280,127305,1},
{127312,127337,1},
{127344,127369,1},
{127995,127999,2},
{917505,917505,2},
{917536,917631,2},
{917760,917999,2},
};
// These operations see only values of the same verified, closed Core type.
// Traverse aggregates iteratively, including the optimized Option/Result slots.
static int value_compare(Counts *counts, Slot a, Slot b, int ordering, int64_t *answer) {
  typedef struct { Slot a, b; size_t at, count; } Pair;
  // Comparing (or preparing the hash of) a flat row key needs just one
  // cursor. Keep it local so a borrowed probe makes no allocator request.
  size_t top = 0, cap = 1;
  Pair first, *stack = &first, *heap = NULL;
  int cmp = 0;
  for (;;) {
    // Some(tracked F64) needs a child Slot. A captured constant of
    // the same type can be inline on either side of the comparison.
    int wrapped = a.kind == INLINE || b.kind == INLINE ||
                  is_niche(a.kind) || a.kind == NICHE_OPT;
    if (a.kind == NICHE_OPT || b.kind == NICHE_OPT) {
      cmp = (a.inner != 0) - (b.inner != 0);
    } else if (is_real(a) && is_real(b)) {
      double x, y;
      memcpy(&x, &a.word, sizeof x);
      memcpy(&y, &b.word, sizeof y);
      // Sorting follows cmp_f64. Equality keeps IEEE NaN and zero semantics.
      if (ordering && (isnan(x) || isnan(y)))
        cmp = !!isnan(x) - !!isnan(y);
      else if (ordering && x == 0 && y == 0)
        cmp = !!signbit(y) - !!signbit(x);
      else
        cmp = x == y ? 0 : x < y ? -1 : 1;
    } else if (a.kind == TENSOR) {
      cmp = 0; // descriptor addresses are not part of the value
    } else if (a.kind == TEXT || a.kind == OCTETS) {
      size_t n = a.u.len < b.u.len ? a.u.len : b.u.len;
      cmp = n ? memcmp(a.ptr, b.ptr, n) : 0;
      if (!cmp) cmp = (a.u.len > b.u.len) - (a.u.len < b.u.len);
    } else {
      cmp = (a.word > b.word) - (a.word < b.word);
    }
    if (cmp) break;
    if (wrapped && (a.kind != NICHE_OPT || a.inner)) {
      a = project(a, 0);
      b = project(b, 0);
      continue;
    }
    if (a.kind == TENSOR || a.kind == ARRAY || a.kind == BYTE_ARRAY || a.kind == RECORD || a.kind == VARIANT) {
      if (!prepare_collection(counts, a) || !prepare_collection(counts, b)) { free(heap); return 0; }
      if (top == cap) {
        cap = top == 1 ? 8 : 2 * cap;
        Pair *next = rt_realloc(counts, heap, cap * sizeof(Pair));
        if (!next) { free(heap); return 0; }
        if (top == 1) next[0] = first;
        heap = stack = next;
      }
      stack[top++] = (Pair){a, b, 0, logical_len(a) < logical_len(b) ? logical_len(a) : logical_len(b)};
    }
    while (top && stack[top-1].at == stack[top-1].count) {
      Pair p = stack[--top];
      cmp = (logical_len(p.a) > logical_len(p.b)) - (logical_len(p.a) < logical_len(p.b));
      if (cmp) break;
    }
    if (!top || cmp) break;
    Pair *p = &stack[top-1];
    a = logical_field(p->a, p->at);
    b = logical_field(p->b, p->at++);
  }
  free(heap);
  *answer = (cmp > 0) - (cmp < 0);
  return 1;
}

// 1 for a cased character, 2 for one that case rules skip, 0 for others.
static int casing(U c) {
  size_t lo = 0, hi = sizeof case_kinds / sizeof *case_kinds;
  while (lo < hi) {
    size_t m = lo + (hi-lo)/2;
    if (case_kinds[m].last < c) lo = m+1;
    else hi = m;
  }
  if (lo == sizeof case_kinds / sizeof *case_kinds || case_kinds[lo].first > c) return 0;
  return case_kinds[lo].kind;
}
static U decoded(const unsigned char *p) {
  U c = p[0];
  size_t rest = c < 128 ? 0 : c < 224 ? 1 : c < 240 ? 2 : 3;
  if (rest) c &= 63u >> rest;
  for (size_t i = 1; i <= rest; ++i) c = (c << 6) | (p[i] & 63);
  return c;
}
// Unicode Final_Sigma: a cased character before the sigma at `start`, and
// none after it, which ends at `end`.
static int final_sigma(const unsigned char *p, size_t start, size_t end, size_t len) {
  int kind = 2;
  while (kind == 2) {
    if (!start) return 0;
    do --start; while (start && (p[start] & 192) == 128);
    kind = casing(decoded(p + start));
  }
  if (kind != 1) return 0;
  while (end < len) {
    kind = casing(decoded(p + end));
    if (kind != 2) return kind == 0;
    do ++end; while (end < len && (p[end] & 192) == 128);
  }
  return 1;
}
/* Write at most `limit` bytes, but count the whole result in `size`: an
   oversized conversion reports it without the memory for it. */
static int change_case(Sink *sink, Slot a, int upper, size_t limit, size_t *size) {
  const unsigned char *p = a.ptr;
  *size = 0;
  for (size_t i = 0; i < a.u.len;) {
    size_t start = i;
    U c = p[i++];
    if (c >= 128) {
      size_t rest = c < 224 ? 1 : c < 240 ? 2 : 3;
      c &= 63u >> rest;
      if (rest > a.u.len - i) return 0;
      while (rest--) c = (c << 6) | (p[i++] & 63);
    }
    size_t lo = 0, hi = sizeof case_map / sizeof *case_map;
    while (lo < hi) {
      size_t m = lo + (hi-lo)/2;
      if (case_map[m].code < c) lo = m+1;
      else hi = m;
    }
    const void *part = p + start;
    size_t len = i - start;
    if (c == 0x3a3 && !upper) {
      part = final_sigma(p, start, i, a.u.len) ? "\xcf\x82" : "\xcf\x83";
      len = strlen(part);
    } else if (lo < sizeof case_map / sizeof *case_map && case_map[lo].code == c) {
      part = upper ? case_map[lo].upper : case_map[lo].lower;
      len = strlen(part);
    }
    *size += len;
    if (*size <= limit) write_bytes(sink, part, len);
  }
  return 1;
}
// Native implementation of the prelude's WgTree primitives. An empty
// WgEmpty needs no table. Keys use the same total order as tree_put,
// including signed zero and a single equivalence class for all NaNs.
static uint64_t mix_word(uint64_t x) {
  x = (x ^ (x >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
  x = (x ^ (x >> 27)) * UINT64_C(0x94d049bb133111eb);
  return x ^ (x >> 31);
}
// Bytes past the last whole word are read again with their predecessors, so
// no tail needs a loop. The length keeps texts of zero bytes apart.
static RT_INLINE uint64_t text_tail(const unsigned char *p, size_t n) {
  if (n >= 4) {
    uint32_t lo, hi;
    memcpy(&lo, p, sizeof lo);
    memcpy(&hi, p + n - sizeof hi, sizeof hi);
    return lo | (uint64_t)hi << 32;
  }
  return n ? p[0] | (uint64_t)p[n / 2] << 8 | (uint64_t)p[n - 1] << 16 : 0;
}
static RT_INLINE uint64_t text_hash(const unsigned char *p, size_t n) {
  uint64_t h = n, word;
  if (n < sizeof word) return mix_word(h ^ text_tail(p, n) * UINT64_C(0x9e3779b185ebca87));
  for (size_t i = 0; i < n; i += sizeof word) {
    if (n - i < sizeof word) i = n - sizeof word;
    memcpy(&word, p + i, sizeof word);
    h = (h ^ word) * UINT64_C(0x9e3779b185ebca87);
    h = (h << 27) | (h >> 37);
  }
  return mix_word(h);
}
static RT_INLINE int equal_text(const unsigned char *p, const unsigned char *q, size_t n) {
  uint64_t a, b;
  if (n < sizeof a) return text_tail(p, n) == text_tail(q, n);
  if (n > 32) return !memcmp(p, q, n);
  for (size_t i = 0; i < n; i += sizeof a) {
    if (n - i < sizeof a) i = n - sizeof a;
    memcpy(&a, p + i, sizeof a);
    memcpy(&b, q + i, sizeof b);
    if (a != b) return 0;
  }
  return 1;
}

// Bound recursion and work even for deep or heavily shared keys. A hash
// collision always falls back to full iterative value_compare.
static uint64_t key_hash(Slot v, size_t *budget) {
  if (!*budget) return 0;
  --*budget;
  if (v.kind == TEXT || v.kind == OCTETS) return text_hash(v.ptr, v.u.len);
  if (is_real(v)) {
    double x;
    memcpy(&x, &v.word, sizeof x);
    if (isnan(x)) return UINT64_C(0x7ff8000000000000);
  }
  if (v.kind == NICHE_OPT)
    return v.inner ? mix_word(1 + key_hash(project(v, 0), budget)) : 0;
  uint64_t h = v.kind == TENSOR ? 0 : (uint64_t)v.word;
  if (is_niche(v.kind))
    h ^= mix_word(key_hash(project(v, 0), budget));
  // A Some captured outside AD can be INLINE while the same key on
  // the tape is boxed. Hash the same tag, arity and projected child,
  // including when the traversal budget ends before that child.
  if (v.kind == ARRAY || v.kind == BYTE_ARRAY || v.kind == RECORD ||
      v.kind == VARIANT || v.kind == INLINE || v.kind == TENSOR) {
    size_t n = v.kind == INLINE ? 1 : logical_len(v);
    h ^= mix_word(n);
    // The order of a nested collection was prepared when the key was
    // checked, independently of insertion order and physical storage.
    for (size_t i = 0; i < n && *budget; ++i) {
      Slot child = v.kind == INLINE ? project(v, 0) : logical_field(v, i);
      h = mix_word(h ^ key_hash(child, budget));
    }
  }
  return mix_word(h);
}
static int hash_structural_key(Counts *counts, Slot key, uint64_t *hash) {
  // Prepare all nested collection indices iteratively before the key
  // can participate in sorting. Comparing stored keys cannot recurse
  // into another sort, even for very deeply nested Map keys.
  if (key.owner && key.kind != TEXT && key.kind != OCTETS) {
    int64_t ignored;
    if (!value_compare(counts, key, key, 1, &ignored)) return 0;
  }
  size_t budget = 64;
  *hash = key_hash(key, &budget);
  if (!*hash) *hash = 1;
  return 1;
}

static int hash_general(Counts *counts, const Slot *key, uint64_t *hash) {
  return hash_structural_key(counts, *key, hash);
}
static RT_INLINE int hash_key(Counts *counts, const Slot *key, uint64_t *hash) {
  uint64_t h;
  if (key->kind == INTEGER) h = mix_word((uint64_t)key->word);
  else if (key->kind == TEXT) h = text_hash(key->ptr, key->u.len);
  else return hash_general(counts, key, hash);
  *hash = h ? h : 1;
  return 1;
}

// Each branch consumes five low bits. A leaf holds all pairs with one
// full hash. Thus even adversarial keys need at most 13 branch frames.
static uint32_t hamt_bit(uint64_t hash, unsigned shift) {
  return UINT32_C(1) << ((hash >> shift) & 31);
}
static unsigned hamt_index(uint32_t bitmap, uint64_t hash, unsigned shift) {
  if (bitmap == UINT32_MAX) return (unsigned)(hash >> shift) & 31;
  uint32_t x = bitmap & (hamt_bit(hash, shift) - 1);
#if defined(__GNUC__) || defined(__clang__)
  return __builtin_popcount(x);
#else
  x -= (x >> 1) & UINT32_C(0x55555555);
  x = (x & UINT32_C(0x33333333)) + ((x >> 2) & UINT32_C(0x33333333));
  return (((x + (x >> 4)) & UINT32_C(0x0f0f0f0f)) * UINT32_C(0x01010101)) >> 24;
#endif
}
static Hamt *hamt_leaf(Table *t, uint64_t hash) {
  Hamt *node = (Hamt *)t->trie.owner;
  if (!node) return NULL;
  for (unsigned shift = 0; node->bitmap; shift += 5) {
    uint32_t bit = hamt_bit(hash, shift);
    if (!(node->bitmap & bit)) return NULL;
    unsigned index = hamt_index(node->bitmap, hash, shift);
    node = (Hamt *)node->slots[index].owner;
  }
  return node->hash == hash ? node : NULL;
}
// TEXT and OCTETS use their current byte ranges, including interior
// offsets. Keep structural, numeric and mixed representations on the
// canonical comparator (including INLINE/VARIANT and NaN parity).
static int equal_key(Counts *counts, Slot a, Slot b, int64_t *cmp) {
  if (a.kind == b.kind && (a.kind == TEXT || a.kind == OCTETS)) {
    *cmp = a.u.len != b.u.len || (a.u.len && memcmp(a.ptr, b.ptr, a.u.len));
    return 1;
  }
  return value_compare(counts, a, b, 1, cmp);
}

static int leaf_index(Counts *counts, Hamt *leaf, Slot key, size_t *at) {
  for (*at = 0; *at < leaf->h.len; *at += 2) {
    // Integer counters need only the same word comparison as value_compare.
    if (key.kind == INTEGER && leaf->slots[*at].word == key.word) break;
    int64_t cmp;
    if (!equal_key(counts, leaf->slots[*at], key, &cmp)) return 0;
    if (!cmp) break;
  }
  return 1;
}

// Keep allocation and conversion code out of the probe and update loops.
#if defined(__GNUC__) || defined(__clang__)
#define MAP_RARE __attribute__((noinline, cold))
#else
#define MAP_RARE
#endif

// A bucket is one H2 byte and a row number. The rows are packed in the order
// of insertion: the full hash, the key and the value side by side. New keys
// therefore write memory in sequence, growth copies rows as they are, and a
// hit reads one row. Only a Bool value has a column of its own, after the rows.
// Column encoding is independent of probing, ordering and HAMT promotion.
// The hash of a removed row is zero, which no key has. Its bucket keeps the
// row number, and a new key takes over both.
enum { FLAT_EMPTY = 128, FLAT_DELETED = 129, FLAT_SLOT = 256 };
typedef struct { Header *owner; const void *ptr; size_t len; } FlatText;
typedef struct { U kind, stride; unsigned char *data; } FlatColumn;
typedef struct {
  size_t capacity;
  uint64_t top;
  // Counts followed by two levels of nonempty bitmaps, all in one block.
  uint64_t counts[];
} Depths;
typedef struct {
  size_t capacity, used; // used includes tombstones, each still has its row
  FlatColumn hashes, keys, values;
  Depths *depths;
  U *rows;
  unsigned char *ctrl;
} Flat;
// Probing stops at 7/8 occupancy, so there are never more rows than this.
static size_t flat_rows(size_t cap) { return cap - cap / 8; }
#define FLAT_CAPACITY ((size_t)1 << 31)

static Flat *flat_of(Table *t) { return (Flat *)t->trie.ptr; }

static U flat_kind(Slot v, int key) {
  if (key && v.kind == TEXT) return TEXT;
  // A tracked real's inner word is its tape index. Keep the whole Slot.
  if (v.kind == INTEGER || v.kind == BOOLEAN || v.kind == CHARACTER ||
      (is_real(v) && !v.inner)) return v.kind;
  return FLAT_SLOT;
}
static size_t flat_width(U kind) {
  if (kind == FLAT_SLOT) return sizeof(Slot);
  if (kind == TEXT) return sizeof(FlatText);
  return kind == BOOLEAN ? 1 : sizeof(int64_t);
}
static RT_INLINE void *flat_cell(FlatColumn c, size_t row) { return c.data + row * c.stride; }
static RT_INLINE uint64_t flat_hash(const Flat *a, size_t row) {
  return *(const uint64_t *)flat_cell(a->hashes, row);
}
static RT_INLINE Slot flat_read(FlatColumn c, size_t row) {
  const void *p = flat_cell(c, row);
  if (c.kind == FLAT_SLOT) return *(const Slot *)p;
  if (c.kind == TEXT) {
    const FlatText *s = p;
    return (Slot){.kind = TEXT, .owner = s->owner, .ptr = s->ptr, .u.len = s->len};
  }
  return (Slot){.kind = c.kind, .word = c.kind == BOOLEAN ? *(const uint8_t *)p : *(const int64_t *)p};
}
// Transfers one owned entry, including when widening/rebuilding a column.
static RT_INLINE void flat_write(FlatColumn c, size_t row, Slot v) {
  void *p = flat_cell(c, row);
  if (c.kind == FLAT_SLOT) *(Slot *)p = v;
  else if (c.kind == TEXT) *(FlatText *)p = (FlatText){v.owner, v.ptr, v.u.len};
  else if (c.kind == BOOLEAN) *(uint8_t *)p = (uint8_t)v.word;
  else *(int64_t *)p = v.word;
}
static Header *release_flat(Frame *f, Table *t, Header *next) {
  Flat *a = flat_of(t);
  if (!a) return next;
  int keys = a->keys.kind == FLAT_SLOT || a->keys.kind == TEXT;
  int values = a->values.kind == FLAT_SLOT;
  if (keys || values) {
    for (size_t i = 0; i < a->used; ++i) {
      if (!flat_hash(a, i)) continue;
      if (values) next = queue_child(f, next, flat_read(a->values, i).owner);
      if (keys) next = queue_child(f, next, flat_read(a->keys, i).owner);
    }
  }
  free(a->depths);
  free(a);
  return next;
}

static Flat *flat_alloc(Counts *counts, size_t cap, U keys, U values) {
  // Every row starts at a multiple of eight, even after a Bool key.
  size_t key = (flat_width(keys) + 7) & ~(size_t)7;
  size_t stride = sizeof(uint64_t) + key + (values == BOOLEAN ? 0 : flat_width(values));
  size_t rows = flat_rows(cap);
  if (rows > (SIZE_MAX - sizeof(Flat)) / (stride + 7)) return NULL;
  size_t bytes = sizeof(Flat) + rows * stride + cap * (sizeof(U) + 1) + (values == BOOLEAN ? rows : 0);
  Flat *a = rt_malloc(counts, bytes);
  if (!a) return NULL;
  if (counts) counts->payload_bytes += bytes;
  *a = (Flat){.capacity = cap};
  unsigned char *data = (unsigned char *)(a + 1);
  a->rows = (U *)(void *)(data + rows * stride);
  a->ctrl = (unsigned char *)(a->rows + cap);
  memset(a->ctrl, FLAT_EMPTY, cap);
  a->hashes = (FlatColumn){INTEGER, (U)stride, data};
  a->keys = (FlatColumn){keys, (U)stride, data + sizeof(uint64_t)};
  a->values = values == BOOLEAN ? (FlatColumn){BOOLEAN, 1, a->ctrl + cap}
                                : (FlatColumn){values, (U)stride, a->keys.data + key};
  return a;
}

static unsigned char h2(uint64_t hash) { return (unsigned char)(hash >> 57); }

// Never place an entry at displacement >= this limit, even while rebuilding.
// A lookup can then report a miss at the bound without mutating a snapshot.
// A writer that runs out of probes switches to the persistent trie.
enum { FLAT_PROBES = 1024 };

// Reusing the first tombstone before checking the rest of the cluster
// would insert duplicate keys.
// `at` is a bucket. Its row is valid for a hit only.
static int flat_find(Counts *counts, const Flat *a, uint64_t hash, const Slot *key, size_t *at) {
  size_t mask = a->capacity - 1, deleted = SIZE_MAX, i = hash & mask;
  const unsigned char tag = h2(hash);
  for (size_t n = 0; n < FLAT_PROBES; i = (i + 1) & mask, ++n) {
    unsigned char c = a->ctrl[i];
    if (c == FLAT_EMPTY) {
      *at = deleted == SIZE_MAX ? i : deleted;
      return 0;
    }
    if (c == FLAT_DELETED && deleted == SIZE_MAX) deleted = i;
    if (c != tag || flat_hash(a, a->rows[i]) != hash) continue;
    const void *p = flat_cell(a->keys, a->rows[i]);
    if (a->keys.kind == INTEGER && key->kind == INTEGER) {
      if (*(const int64_t *)p != key->word) continue;
    } else if (a->keys.kind == TEXT && key->kind == TEXT) {
      const FlatText *s = p;
      if (s->len != key->u.len || !equal_text(s->ptr, key->ptr, s->len)) continue;
    } else {
      int64_t cmp;
      if (!equal_key(counts, flat_read(a->keys, a->rows[i]), *key, &cmp)) return -1;
      if (cmp) continue;
    }
    *at = i;
    return 1;
  }
  *at = SIZE_MAX;
  return 0;
}
static size_t flat_empty(Flat *a, uint64_t hash) {
  size_t mask = a->capacity - 1, i = hash & mask;
  for (size_t n = 0; n < FLAT_PROBES; ++n, i = (i + 1) & mask)
    if (a->ctrl[i] >= FLAT_EMPTY) return i;
  return SIZE_MAX;
}
// Returns the row for the value.
static size_t flat_insert(Flat *a, size_t i, uint64_t hash, Slot key) {
  if (a->ctrl[i] == FLAT_EMPTY) a->rows[i] = (U)a->used++;
  a->ctrl[i] = h2(hash);
  size_t row = a->rows[i];
  *(uint64_t *)flat_cell(a->hashes, row) = hash;
  flat_write(a->keys, row, key);
  return row;
}

// Only positive depths need counts. 64^3 covers the entire permitted
// range, so finding the next maximum always takes at most three bit scans.
typedef char check_flat_depth[SHIKI_VALUE_DEPTH <= 64 * 64 * 64 ? 1 : -1];
static uint64_t *depth_blocks(Depths *d) { return d->counts + d->capacity; }
static uint64_t *depth_groups(Depths *d) { return depth_blocks(d) + d->capacity / 64; }
static MAP_RARE Depths *grow_depths(Counts *counts, Depths *old, U depth) {
  size_t cap = 64;
  while (cap <= depth) cap *= 2;
  size_t words = cap + cap / 64 + (cap + 4095) / 4096;
  size_t bytes = sizeof(Depths) + words * sizeof(uint64_t);
  Depths *d = rt_calloc(counts, 1, bytes);
  if (!d) return NULL;
  if (counts) counts->payload_bytes += bytes;
  d->capacity = cap;
  if (old) {
    size_t n = old->capacity;
    d->top = old->top;
    rt_copy(counts, d->counts, old->counts, n * sizeof(uint64_t));
    rt_copy(counts, depth_blocks(d), depth_blocks(old), n / 64 * sizeof(uint64_t));
    rt_copy(counts, depth_groups(d), depth_groups(old), (n + 4095) / 4096 * sizeof(uint64_t));
  }
  return d;
}
static U high_bit(uint64_t bits) {
#if defined(__GNUC__) || defined(__clang__)
  return 63 - (U)__builtin_clzll(bits);
#else
  U n = 0;
  while (bits >>= 1) ++n;
  return n;
#endif
}
static uint64_t depth_bit(U i) { return UINT64_C(1) << (i % 64); }
static void flat_depth(Header *h, Depths *d, U prev, U next) {
  if (prev == next) return;
  if (next && !d->counts[next]++) {
    depth_blocks(d)[next / 64] |= depth_bit(next);
    depth_groups(d)[next / 4096] |= depth_bit(next / 64);
    d->top |= depth_bit(next / 4096);
  }
  if (next > h->depth) h->depth = next;
  if (!prev || --d->counts[prev]) return;
  if (!(depth_blocks(d)[prev / 64] &= ~depth_bit(prev)) &&
      !(depth_groups(d)[prev / 4096] &= ~depth_bit(prev / 64)))
    d->top &= ~depth_bit(prev / 4096);
  if (prev != h->depth) return;
  if (!d->top) { h->depth = 0; return; }
  U group = high_bit(d->top);
  U block = 64 * group + high_bit(depth_groups(d)[group]);
  h->depth = 64 * block + high_bit(depth_blocks(d)[block]);
}

// Rehash moves ownership and drops removed rows. Preserve row numbers when
// only widening a column, so a cached order survives a value replacement.
static MAP_RARE Flat *flat_rebuild(Counts *counts, Flat *a, size_t cap, U keys, U values,
                          int rehash, int *overflow) {
  Flat *b = flat_alloc(counts, cap, keys, values);
  if (!b) return NULL;
  if (!a) return b;
  b->depths = a->depths;
  int same = keys == a->keys.kind && values == a->values.kind;
  if (!rehash) {
    memcpy(b->ctrl, a->ctrl, cap);
    memcpy(b->rows, a->rows, cap * sizeof(U));
  }
  for (size_t i = 0; i < a->used; ++i) {
    uint64_t hash = flat_hash(a, i);
    if (rehash) {
      if (!hash) continue;
      size_t j = flat_empty(b, hash);
      if (j == SIZE_MAX) {
        *overflow = 1;
        free(b); // Entries and depths still belong to a.
        return NULL;
      }
      b->ctrl[j] = h2(hash);
      b->rows[j] = (U)b->used;
    }
    size_t row = b->used++;
    if (same) {
      uint64_t *dst = flat_cell(b->hashes, row);
      const uint64_t *src = flat_cell(a->hashes, i);
      for (size_t j = 0; j < a->hashes.stride / sizeof(uint64_t); ++j) dst[j] = src[j];
      if (values == BOOLEAN) b->values.data[row] = a->values.data[i];
    } else {
      *(uint64_t *)flat_cell(b->hashes, row) = hash;
      if (!hash) continue;
      flat_write(b->keys, row, flat_read(a->keys, i));
      flat_write(b->values, row, flat_read(a->values, i));
    }
    if (counts) counts->copy_bytes += flat_width(keys) + flat_width(values);
  }
  return b;
}

// A tournament over groups of eight rows. Only maps queried for an
// endpoint pay for this index. Rebuild one path after a unique edit, or
// discard the whole index if rehashing changed row numbers. The two
// root ranks also back the borrowed one-element ranges of extreme_*.
enum { END_GROUP = 8 };
typedef struct { size_t lo, hi; } Ends;
struct EndIndex {
  Rank ranks[2];
  Ends nodes[];
};

static int earlier(Counts *counts, Slot a, Slot b, int *less) {
  if (a.kind == INTEGER && b.kind == INTEGER) {
    *less = a.word < b.word;
    return 1;
  }
  int64_t cmp;
  if (!value_compare(counts, a, b, 1, &cmp)) return 0;
  *less = cmp < 0;
  return 1;
}

static int combine_ends(Counts *counts, Flat *a, Ends *dst, Ends src) {
  if (src.lo == SIZE_MAX) return 1;
  if (dst->lo == SIZE_MAX) { *dst = src; return 1; }
  int less;
  if (!earlier(counts, flat_read(a->keys, src.lo), flat_read(a->keys, dst->lo), &less)) return 0;
  if (less) dst->lo = src.lo;
  if (!earlier(counts, flat_read(a->keys, dst->hi), flat_read(a->keys, src.hi), &less)) return 0;
  if (less) dst->hi = src.hi;
  return 1;
}

static int build_ends(Counts *counts, Flat *a, EndIndex *index, size_t node) {
  size_t groups = a->capacity / END_GROUP;
  Ends pair = {SIZE_MAX, SIZE_MAX};
  if (node >= groups) {
    size_t start = (node - groups) * END_GROUP;
    for (size_t i = start; i < start + END_GROUP && i < a->used; ++i)
      if (flat_hash(a, i) && !combine_ends(counts, a, &pair, (Ends){i, i})) return 0;
  } else {
    pair = index->nodes[node * 2];
    if (!combine_ends(counts, a, &pair, index->nodes[node * 2 + 1])) return 0;
  }
  index->nodes[node] = pair;
  if (node == 1) {
    index->ranks[0] = (Rank){.offset = pair.lo};
    index->ranks[1] = (Rank){.offset = pair.hi};
  }
  return 1;
}

static void discard_ends(Table *t) {
  free(ends_of(t));
  t->trie.u.len = 0;
}

static void refresh_ends(Counts *counts, Table *t, size_t row) {
  if (!ends_of(t)) return;
  Flat *a = flat_of(t);
  for (size_t node = (a->capacity + row) / END_GROUP; node; node /= 2) {
    // Comparisons of deep keys can fail to allocate scratch. The edit
    // has already committed, so just forget this optional cache.
    if (!build_ends(counts, a, ends_of(t), node)) { discard_ends(t); break; }
  }
}

static void invalidate_order(Table *t) {
  drop_order(t->order);
  t->order = NULL;
}

// A probe lives in a non-owning scratch Slot in the caller's frame. The
// emitter proves the same SSA map and key reach the write. No bucket pointer
// survives a call. Sharing and publication are checked again at the write.
// `moved` hands over the reference of a new key.
static RT_HOT int flat_edit(Frame *f, Table *t, uint64_t hash, const Slot *key, const Slot *value,
                            int remove, const Slot *probe, int moved) {
  Flat *a = flat_of(t);
  size_t i = probe ? probe->u.len : 0;
  int found = probe ? (int)probe->inner : a ? flat_find(f->counts, a, hash, key, &i) : 0;
  if (found < 0) return 0;
  if (remove && !found) return 1;
  if (i == SIZE_MAX) return -1;
  // The common scalar overwrite changes no ownership, order or depth.
  size_t row = found ? a->rows[i] : 0;
  if (found && !remove && a->values.kind != FLAT_SLOT &&
      a->values.kind == flat_kind(*value, 0)) {
    flat_write(a->values, row, *value);
    return 1;
  }
  Slot old = found ? flat_read(a->values, row) : (Slot){0};
  if (remove) {
    Slot stored = flat_read(a->keys, row);
    a->ctrl[i] = FLAT_DELETED;
    *(uint64_t *)flat_cell(a->hashes, row) = 0;
    --t->count;
    refresh_ends(f->counts, t, row);
    invalidate_order(t);
    if (a->values.kind == FLAT_SLOT) flat_depth(&t->h, a->depths, depth(old), 0);
    release(f, &stored);
    release(f, &old);
    return 1;
  }
  U keys = flat_kind(*key, 1), values = flat_kind(*value, 0);
  if (a) {
    if (found) keys = a->keys.kind;
    if (keys != a->keys.kind) keys = FLAT_SLOT;
    if (values != a->values.kind) values = FLAT_SLOT;
  }
  U next = values == FLAT_SLOT ? depth(*value) : 0;
  Depths *d = a ? a->depths : NULL;
  Depths *grown = NULL;
  if (next && (!d || next >= d->capacity)) {
    grown = grow_depths(f->counts, d, next);
    if (!grown) return 0;
  }

  // At 7/8 occupancy, purge tombstones if <= 3/4 live, otherwise
  // double. Both choices buy at least capacity/8 more empty buckets.
  size_t cap = a ? a->capacity : 8;
  int rehash = !a || (!found && a->ctrl[i] == FLAT_EMPTY && a->used >= cap - cap / 8);
  if (rehash && t->count > cap - cap / 4) {
    if (cap >= FLAT_CAPACITY) { free(grown); return -1; }
    cap *= 2;
  }
  if (rehash || keys != a->keys.kind || values != a->values.kind) {
    int overflow = 0;
    Flat *b = flat_rebuild(f->counts, a, cap, keys, values, rehash, &overflow);
    if (!b) { free(grown); return -overflow; }
    if (rehash && (i = flat_empty(b, hash)) == SIZE_MAX) {
      free(b);
      free(grown);
      return -1;
    }
    if (rehash) discard_ends(t);
    free(a);
    t->trie.ptr = a = b;
  }
  if (grown) { free(d); a->depths = grown; }
  if (!found) {
    if (t->order) invalidate_order(t);
    row = flat_insert(a, i, hash, moved ? *key : retain(f, *key));
    ++t->count;
  }
  if (values == FLAT_SLOT) flat_depth(&t->h, a->depths, depth(old), next);
  flat_write(a->values, row, retain(f, *value));
  if (!found) refresh_ends(f->counts, t, row);
  if (old.owner) release(f, &old);
  return 1;
}

// Flat ranks are row numbers. HAMT ranks use a hash and collision
// offset, so replacements in path-copied versions can share the order.
static Slot ordered_field(Slot root, Rank rank, size_t field) {
  Table *t = (Table *)root.owner;
  Flat *a = flat_of(t);
  if (a) return flat_read(field ? a->values : a->keys, rank.offset);
  return hamt_leaf(t, rank.key.hash)->slots[rank.offset + field];
}
static Slot rank_key(Table *t, Rank rank) {
  Flat *a = flat_of(t);
  if (a) return flat_read(a->keys, rank.offset);
  return rank.key.leaf->slots[rank.offset];
}
static Rank *collect_ranks(Hamt *node, Rank *next) {
  if (node->bitmap) {
    for (size_t i = 0; i < node->h.len; ++i)
      next = collect_ranks((Hamt *)node->slots[i].owner, next);
  } else {
    for (size_t i = 0; i < node->h.len; i += 2)
      *next++ = (Rank){.key.leaf = node, .offset = i};
  }
  return next;
}

static void table_ranks(Table *t, Rank *next) {
  Flat *a = flat_of(t);
  if (!a) {
    collect_ranks((Hamt *)t->trie.owner, next);
    return;
  }
  for (size_t i = 0; i < a->used; ++i)
    if (flat_hash(a, i)) *next++ = (Rank){.offset = i};
}

static void publish_order(Table *t, Order *order, size_t n) {
  Rank *ranks = order->ranks;
  if (!flat_of(t))
    for (size_t i = 0; i < n; ++i) ranks[i].key.hash = ranks[i].key.leaf->hash;
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  if (_InterlockedCompareExchangePointer((void *volatile *)&t->order, order, NULL))
    free(order);
#elif defined(SHIKI_PARALLEL)
  Order *expected = NULL;
  if (!__atomic_compare_exchange_n(&t->order, &expected, order, 0,
                                    __ATOMIC_RELEASE, __ATOMIC_RELAXED))
    free(order);
#else
  t->order = order;
#endif
}

// Cache a one-based child number per endpoint in each HAMT branch.
// Path copies start uncached, so reads revisit only changed branches and
// their siblings' winning paths. Concurrent readers compute the same bits.
// Full-hash collisions still compare the actual keys within a leaf.
static int hamt_end(Counts *counts, Hamt *node, int high, Rank *result) {
  unsigned shift = high ? 8 : 0;
  if (node->bitmap) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    U cached = (U)_InterlockedCompareExchange((volatile long *)&node->ends, 0, 0);
#elif defined(SHIKI_PARALLEL)
    U cached = __atomic_load_n(&node->ends, __ATOMIC_RELAXED);
#else
    U cached = node->ends;
#endif
    U child = (cached >> shift) & 255;
    if (child) return hamt_end(counts, (Hamt *)node->slots[child - 1].owner, high, result);
  }
  U winner = 0;
  for (size_t i = 0; i < node->h.len; i += node->bitmap ? 1 : 2) {
    Rank next = {.key.leaf = node, .offset = i};
    if (node->bitmap && !hamt_end(counts, (Hamt *)node->slots[i].owner, high, &next)) return 0;
    if (i) {
      int less;
      if (!earlier(counts, next.key.leaf->slots[next.offset],
                   result->key.leaf->slots[result->offset], &less)) return 0;
      if (less == high) continue;
    }
    *result = next;
    winner = (U)i + 1;
  }
  if (node->bitmap) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    _InterlockedOr((volatile long *)&node->ends, (long)(winner << shift));
#elif defined(SHIKI_PARALLEL)
    __atomic_fetch_or(&node->ends, winner << shift, __ATOMIC_RELAXED);
#else
    node->ends |= winner << shift;
#endif
  }
  return 1;
}

static EndIndex *table_ends(Counts *counts, Table *t) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  EndIndex *index = _InterlockedCompareExchangePointer((void *volatile *)&t->trie.u.len, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  EndIndex *index = (EndIndex *)__atomic_load_n(&t->trie.u.len, __ATOMIC_ACQUIRE);
#else
  EndIndex *index = ends_of(t);
#endif
  if (index) return index;
  Flat *a = flat_of(t);
  size_t n = a ? 2 * (a->capacity / END_GROUP) : 0;
  if (n > (SIZE_MAX - sizeof(EndIndex)) / sizeof(Ends)) return NULL;
  index = rt_malloc(counts, sizeof(EndIndex) + n * sizeof(Ends));
  if (!index) return NULL;
  if (a) {
    while (--n)
      if (!build_ends(counts, a, index, n)) { free(index); return NULL; }
  } else {
    for (int j = 0; j < 2; ++j) {
      Rank *rank = &index->ranks[j];
      if (!hamt_end(counts, (Hamt *)t->trie.owner, j, rank)) { free(index); return NULL; }
      rank->key.hash = rank->key.leaf->hash;
    }
  }
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  EndIndex *prev = _InterlockedCompareExchangePointer((void *volatile *)&t->trie.u.len, index, NULL);
  if (prev) { free(index); return prev; }
#elif defined(SHIKI_PARALLEL)
  size_t prev = 0;
  if (!__atomic_compare_exchange_n(&t->trie.u.len, &prev, (size_t)index, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
    free(index);
    return (EndIndex *)prev;
  }
#else
  t->trie.u.len = (size_t)index;
#endif
  return index;
}

// Only extreme_key and extreme_item consume this projection: they read
// the key/value and ignore both subtrees. Retain the range owner until
// the caller has finished projecting, including on an unwind.
static int extreme_entry(Frame *f, Slot root, int first, Slot *out) {
  if (root.word && hashed(root)) {
    Table *t = (Table *)root.owner;
    if (root.ptr || sorted_buckets(t)) {
      root.ptr = tree_order(root) + (first ? 0 : root.u.len - 1);
    } else {
      EndIndex *index = table_ends(f->counts, t);
      if (!index) return 0;
      root.ptr = &index->ranks[!first];
    }
    root.u.len = 1;
  } else {
    while (root.word) {
      Slot child = project(root, first ? 4 : 5);
      if (!child.word) break;
      root = child;
    }
  }
  *out = retain(f, root);
  return 1;
}

// Stable bottom-up merge sort with explicit allocation failure propagation.
// Concurrent readers publish only a fully constructed permutation.
static int prepare_order(Counts *counts, Slot root) {
  if (!hashed(root) || !root.word || root.ptr) return 1;
  Table *t = (Table *)root.owner;
  if (sorted_buckets(t)) return 1;
  size_t n = t->count;
  if (n > (SIZE_MAX - sizeof(Order)) / sizeof(Rank)) return 0;
  Order *order = rt_malloc(counts, sizeof(Order) + n * sizeof(Rank));
  if (!order) return 0;
  order->strong = 1;
  Rank *ranks = order->ranks, *tmp = rt_malloc(counts, n * sizeof(Rank));
  if (!tmp) { free(order); return 0; }
  table_ranks(t, ranks);
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = start + step < n ? start + step : n;
      size_t end = mid + step < n ? mid + step : n;
      size_t l = start, r = mid;
      for (size_t j = start; j < end; ++j) {
        int64_t cmp = 0;
        if (l < mid && r < end &&
            !value_compare(counts, rank_key(t, ranks[l]), rank_key(t, ranks[r]), 1, &cmp)) {
          free(tmp);
          free(order);
          return 0;
        }
        tmp[j] = r == end || (l < mid && cmp <= 0) ? ranks[l++] : ranks[r++];
      }
    }
    rt_copy(counts, ranks, tmp, n * sizeof(Rank));
  }
  free(tmp);
  publish_order(t, order, n);
  return 1;
}

static Table *new_table(Frame *f) {
  Table *t = rt_calloc(f->counts, 1, sizeof(Table));
  if (!t) return NULL;
  static Desc tree = {.storage = hash_tree, .name = "@hash_tree"};
  t->h.desc = &tree;
  t->h.layout = PAYLOAD_TABLE;
  t->h.strong = 1;
  t->h.fields = &t->trie;
  t->h.len = 1;
  t->h.tag = 1;
  if (f->counts) {
    ++f->counts->alloc_count;
    ++f->counts->inline_count;
    f->counts->payload_bytes += sizeof(Table) - sizeof(Header);
  }
  return t;
}
static Slot table_root(Table *t) {
  return (Slot){.kind = VARIANT, .word = t->count != 0,
                .owner = &t->h, .u.len = t->count};
}

static Hamt *new_node(Frame *f, size_t capacity) {
  if (capacity > (SIZE_MAX - sizeof(Hamt)) / sizeof(Slot)) return NULL;
  Hamt *node = rt_malloc(f->counts, sizeof(Hamt) + capacity * sizeof(Slot));
  if (!node) return NULL;
  static Desc trie = {.storage = hash_node, .name = "@hash_node"};
  node->capacity = capacity;
  node->h = (Header){.strong = 1, .fields = node->slots,
                     .desc = &trie, .layout = PAYLOAD_INLINE};
  node->bitmap = 0;
  node->ends = 0;
  node->hash = 0;
  if (f->counts) {
    ++f->counts->alloc_count;
    ++f->counts->inline_count;
    f->counts->payload_bytes += capacity * sizeof(Slot);
  }
  return node;
}

// The caller already owns the parent exclusively. Copying a branch pins
// its children before descending, so no shared descendant can look unique.
static Hamt *writable_node(Frame *f, Slot *link, size_t extra) {
  Hamt *old = (Hamt *)link->owner;
  size_t n = old->h.len, cap = old->capacity;
  int reuse = unique(&old->h);
  if (reuse && n + extra <= cap) return old;
  if (n + extra > cap) cap *= 2;
  Hamt *node = new_node(f, cap);
  if (!node) return NULL;
  node->bitmap = old->bitmap;
  node->hash = old->hash;
  node->h.len = n;
  node->h.depth = old->h.depth;
  if (reuse) {
    rt_copy(f->counts, node->slots, old->slots, n * sizeof(Slot));
    old->h.len = 0;
  } else {
    cow(f->counts, n * sizeof(Slot));
    record_copy(f->counts, n * sizeof(Slot));
    for (size_t i = 0; i < n; ++i) node->slots[i] = retain(f, old->slots[i]);
  }
  release(f, link);
  link->owner = &node->h;
  return node;
}

static Hamt *new_leaf(Frame *f, uint64_t hash, Slot key, Slot value) {
  Hamt *leaf = new_node(f, 2);
  if (!leaf) return NULL;
  leaf->hash = hash;
  leaf->slots[0] = retain(f, key);
  leaf->slots[1] = retain(f, value);
  leaf->h.len = 2;
  leaf->h.depth = depth(value);
  return leaf;
}

// Split two different hashes at their first differing chunk. Ownership
// of both leaves moves only after all required branches are allocated.
static int split_leaf(Frame *f, Slot *link, Hamt *leaf, unsigned shift) {
  Hamt *old = (Hamt *)link->owner;
  uint32_t a = hamt_bit(old->hash, shift), b = hamt_bit(leaf->hash, shift);
  Hamt *node = new_node(f, 2);
  if (!node) return 0;
  node->bitmap = a | b;
  node->h.depth = old->h.depth > leaf->h.depth ? old->h.depth : leaf->h.depth;
  if (a == b) {
    if (!split_leaf(f, link, leaf, shift + 5)) {
      Slot tmp = {.owner = &node->h};
      release(f, &tmp);
      return 0;
    }
    node->h.len = 1;
  } else {
    node->slots[b > a] = (Slot){.owner = &leaf->h};
    node->h.len = 2;
  }
  node->slots[a > b] = *link;
  link->owner = &node->h;
  return 1;
}

// Only values contribute to logical WgTree depth. A decrease of the
// maximum scans just the current branch or full-hash collision group.
static void update_depth(Hamt *node, U prev, U next) {
  if (next >= node->h.depth) node->h.depth = next;
  else if (prev == node->h.depth) {
    U max = 0;
    for (size_t i = !node->bitmap; i < node->h.len; i += node->bitmap ? 1 : 2) {
      U d = depth(node->slots[i]);
      if (d > max) max = d;
    }
    node->h.depth = max;
  }
}

typedef struct {
  uint64_t hash;
  Slot key, value;
  int remove, delta;
} HamtEdit;

static int hamt_edit(Frame *f, Slot *link, unsigned shift, HamtEdit *edit) {
  uint64_t hash = edit->hash;
  int remove = edit->remove;
  Hamt *node = (Hamt *)link->owner;
  if (!node || (!node->bitmap && node->hash != hash)) {
    if (remove) return 1;
    Hamt *leaf = new_leaf(f, hash, edit->key, edit->value);
    if (!leaf) return 0;
    if (!node) link->owner = &leaf->h;
    else if (!split_leaf(f, link, leaf, shift)) {
      Slot tmp = {.owner = &leaf->h};
      release(f, &tmp);
      return 0;
    }
    edit->delta = 1;
    return 1;
  }
  if (!node->bitmap) {
    size_t at;
    if (!leaf_index(f->counts, node, edit->key, &at)) return 0;
    int found = at < node->h.len;
    if (remove && !found) return 1;
    if (remove && node->h.len == 2) {
      release(f, link);
      edit->delta = -1;
      return 1;
    }
    node = writable_node(f, link, found ? 0 : 2);
    if (!node) return 0;
    Slot *pair = node->slots + at;
    U prev = found ? depth(pair[1]) : 0;
    if (remove) {
      release(f, pair);
      release(f, pair + 1);
      node->h.len -= 2;
      rt_move(f->counts, pair, pair + 2, (node->h.len - at) * sizeof(Slot));
      edit->delta = -1;
    } else {
      Slot next = retain(f, edit->value);
      if (found) release(f, pair + 1);
      else {
        pair[0] = retain(f, edit->key);
        node->h.len += 2;
        edit->delta = 1;
      }
      pair[1] = next;
    }
    update_depth(node, prev, remove ? 0 : depth(edit->value));
    return 1;
  }

  uint32_t bit = hamt_bit(hash, shift);
  size_t at = hamt_index(node->bitmap, hash, shift);
  int found = (node->bitmap & bit) != 0;
  if (remove && !found) return 1;
  node = writable_node(f, link, !found);
  if (!node) return 0;
  node->ends = 0;
  Slot *child = &node->slots[at];
  if (!found) {
    Hamt *leaf = new_leaf(f, hash, edit->key, edit->value);
    if (!leaf) return 0;
    rt_move(f->counts, child + 1, child, (node->h.len - at) * sizeof(Slot));
    *child = (Slot){.owner = &leaf->h};
    node->bitmap |= bit;
    ++node->h.len;
    edit->delta = 1;
    update_depth(node, 0, leaf->h.depth);
    return 1;
  }
  U prev = child->owner->depth;
  if (!hamt_edit(f, child, shift + 5, edit)) return 0;
  U next = child->owner ? child->owner->depth : 0;
  if (!child->owner) {
    node->bitmap ^= bit;
    --node->h.len;
    rt_move(f->counts, child, child + 1, (node->h.len - at) * sizeof(Slot));
  }
  // A leaf can skip arbitrary chunks. An internal child still needs its
  // parent's chunk, even if there is only one remaining child.
  if (remove && node->h.len == 1 && !((Hamt *)node->slots[0].owner)->bitmap) {
    Slot only = take(node->slots);
    release(f, link);
    *link = only;
  } else if (prev != next) update_depth(node, prev, next);
  return 1;
}

static int table_edit(Frame *f, Table *t, uint64_t hash, Slot key, Slot value,
                      int remove) {
  HamtEdit edit = {hash, key, value, remove, 0};
  // Only the owner participates in path copying. Never move the
  // table-local endpoint cache into a child or another snapshot.
  Slot link = {.owner = t->trie.owner};
  int ok = hamt_edit(f, &link, 0, &edit);
  t->trie.owner = link.owner;
  if (!ok) return 0;
  if (edit.delta) {
    t->count += edit.delta;
    discard_ends(t);
    invalidate_order(t);
  }
  t->h.depth = depth(t->trie);
  return 1;
}

// tree_map_values builds ordinary WgNodes. Index these and sorted range
// views on their first edit. Full trie roots only copy the edited path.
static MAP_RARE int index_tree(Frame *f, Table *t, Slot root) {
  for (size_t j = 0; j < tree_size(root); ++j) {
    Slot node = root;
    for (size_t rank = j;;) {
      Slot left = project(node, 4);
      size_t n = tree_size(left);
      if (n == rank) break;
      node = rank < n ? left : project(node, 5);
      if (rank > n) rank -= n + 1;
    }
    uint64_t hash;
    Slot key = project(node, 2);
    if (!hash_key(f->counts, &key, &hash) ||
        !table_edit(f, t, hash, key, project(node, 3), 0)) return 0;
  }
  return 1;
}

// Cache the immutable base on the flat snapshot as well. Branching from
// the same snapshot repeatedly must cost one conversion, not one per fork.
// A pinned reader keeps both allocations alive, even if another thread
// wins publication. No write ever converts a trie back to flat storage.
static Header *flat_base(Table *t) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  return _InterlockedCompareExchangePointer((void *volatile *)&t->trie.owner, NULL, NULL);
#elif defined(SHIKI_PARALLEL)
  return __atomic_load_n(&t->trie.owner, __ATOMIC_ACQUIRE);
#else
  return t->trie.owner;
#endif
}
static void publish_base(Frame *f, Table *t, Slot base) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  if (_InterlockedCompareExchangePointer((void *volatile *)&t->trie.owner, base.owner, NULL))
    release(f, &base);
#elif defined(SHIKI_PARALLEL)
  Header *expected = NULL;
  if (!__atomic_compare_exchange_n(&t->trie.owner, &expected, base.owner, 0,
                                    __ATOMIC_RELEASE, __ATOMIC_RELAXED))
    release(f, &base);
#else
  (void)f;
  t->trie.owner = base.owner;
#endif
}

// Partition live row numbers by the same five-bit chunks as hamt_edit.
// Allocate each branch once at its exact size. Full-hash collisions are
// already distinct keys, so building a leaf needs no pairwise comparisons.
static Hamt *build_trie(Frame *f, Flat *a, size_t *ids, size_t *tmp, size_t n,
                        unsigned shift) {
  uint64_t first = flat_hash(a, ids[0]);
  size_t same = 1;
  while (same < n && flat_hash(a, ids[same]) == first) ++same;
  if (same == n) {
    Hamt *leaf = new_node(f, 2 * n);
    if (!leaf) return NULL;
    leaf->hash = first;
    for (size_t j = 0; j < n; ++j) {
      Slot key = flat_read(a->keys, ids[j]), value = flat_read(a->values, ids[j]);
      leaf->slots[leaf->h.len++] = retain(f, key);
      leaf->slots[leaf->h.len++] = retain(f, value);
      U d = depth(value);
      if (d > leaf->h.depth) leaf->h.depth = d;
    }
    return leaf;
  }

  size_t end[32] = {0}, total = 0, children = 0;
  uint32_t bitmap = 0;
  for (size_t j = 0; j < n; ++j) ++end[(flat_hash(a, ids[j]) >> shift) & 31];
  for (unsigned k = 0; k < 32; ++k) {
    size_t count = end[k];
    if (count) { bitmap |= UINT32_C(1) << k; ++children; }
    end[k] = total;
    total += count;
  }
  for (size_t j = 0; j < n; ++j) {
    unsigned k = (unsigned)(flat_hash(a, ids[j]) >> shift) & 31;
    tmp[end[k]++] = ids[j];
  }
  Hamt *node = new_node(f, children);
  if (!node) return NULL;
  node->bitmap = bitmap;
  size_t start = 0;
  for (unsigned k = 0; k < 32; ++k) {
    if (end[k] == start) continue;
    Hamt *child = build_trie(f, a, tmp + start, ids + start, end[k] - start, shift + 5);
    if (!child) {
      Slot partial = {.owner = &node->h};
      release(f, &partial);
      return NULL;
    }
    node->slots[node->h.len++] = (Slot){.owner = &child->h};
    if (child->h.depth > node->h.depth) node->h.depth = child->h.depth;
    start = end[k];
  }
  return node;
}
static MAP_RARE int promote_flat(Frame *f, Flat *a, size_t n, Slot *base) {
  if (!n) return 1;
  if (n > SIZE_MAX / 2 / sizeof(size_t)) return 0;
  size_t *ids = rt_malloc(f->counts, 2 * n * sizeof(size_t));
  if (!ids) return 0;
  size_t j = 0;
  for (size_t i = 0; i < a->used; ++i)
    if (flat_hash(a, i)) ids[j++] = i;
  Hamt *node = build_trie(f, a, ids, ids + n, n, 0);
  free(ids);
  if (!node) return 0;
  base->owner = &node->h;
  return 1;
}

#undef MAP_RARE

static int edit_hashed(Frame *f, Slot root, int consume, uint64_t hash, Slot key,
                       Slot value, int remove, const Slot *probe, Slot *out) {
  if (remove && !tree_size(root)) { *out = retain(f, root); return 1; }
  if (!remove && depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  Table *old = hashed(root) && !root.ptr ? (Table *)root.owner : NULL;
  Flat *a = old ? flat_of(old) : NULL;
  int reuse = old && consume && sole(&root);
  Header *base = a ? flat_base(old) : NULL;
  if (base) reuse = 0;
  if (remove && a && !reuse) {
    size_t at;
    int found = flat_find(f->counts, a, hash, &key, &at);
    if (found < 0) return 0;
    if (!found) { *out = retain(f, root); return 1; }
  }
  if (a && reuse) {
    int ok = flat_edit(f, old, hash, &key, &value, remove, probe, 0);
    if (!ok) return 0;
    if (ok > 0) { *out = retain(f, table_root(old)); return 1; }
    reuse = 0; // Displacement limit. Promote the unchanged table below.
  }
  Table *t = reuse ? old : new_table(f);
  if (!t) return 0;
  Slot built = {0};
  if (!hashed(root) && !root.word) {
    if (flat_edit(f, t, hash, &key, &value, remove, NULL, 0) != 1) goto fail;
  } else {
    if (!reuse && old) {
      t->count = old->count;
      if (a) {
        if (!base) {
          if (!promote_flat(f, a, old->count, &built)) goto fail;
          base = built.owner;
        }
        t->trie = retain(f, (Slot){.owner = base});
      } else {
        t->trie = retain(f, (Slot){.owner = old->trie.owner});
        t->order = sorted_buckets(old);
        if (t->order) inc_ref(t->order);
      }
    }
    if ((!old && !index_tree(f, t, root)) ||
        !table_edit(f, t, hash, key, value, remove)) goto fail;
    if (built.owner) publish_base(f, old, built);
  }
  // The caller releases the consumed register after committing the edit.
  *out = reuse ? retain(f, table_root(t)) : table_root(t);
  return 1;
fail:
  release(f, &built);
  if (!reuse) {
    Slot tmp = table_root(t);
    release(f, &tmp);
  }
  return 0;
}

// Whether a write of `hash` would change every node on its path in place.
static int sole_path(Table *t, uint64_t hash) {
  Hamt *node = (Hamt *)t->trie.owner;
  for (unsigned shift = 0; node; shift += 5) {
    if (!unique(&node->h)) return 0;
    if (!node->bitmap) return 1;
    if (!(node->bitmap & hamt_bit(hash, shift))) return 0;
    node = (Hamt *)node->slots[hamt_index(node->bitmap, hash, shift)].owner;
  }
  return 0;
}

// Return a borrowed value and, only for a proven last use, its movable
// Slot. The caller must finish reading before the next edit. A TEXT probe
// needs only ptr and len, so a parser can pass a byte slice without an owner
// and reuse its hash for a subsequent edit.
static int find_hashed(Counts *counts, const Slot *root, uint64_t hash, const Slot *key,
                       int taken, Slot *value, Slot **entry, size_t *bucket) {
  if (hashed(*root) && !root->ptr) {
    Table *t = (Table *)root->owner;
    Flat *a = flat_of(t);
    size_t at;
    if (a) {
      int found = flat_find(counts, a, hash, key, &at);
      if (found >= 0 && bucket) *bucket = at;
      if (found != 1) return found;
      *value = flat_read(a->values, a->rows[at]);
      if (taken && value->owner && unique(&t->h) && !flat_base(t))
        *entry = flat_cell(a->values, a->rows[at]);
    } else {
      Hamt *leaf = hamt_leaf(t, hash);
      if (!leaf) return 0;
      if (!leaf_index(counts, leaf, *key, &at)) return -1;
      if (at == leaf->h.len) return 0;
      *value = leaf->slots[at + 1];
      if (taken && value->owner && unique(&t->h) && sole_path(t, hash))
        *entry = &leaf->slots[at + 1];
    }
    return 1;
  }
  Slot node = *root;
  while (node.word) {
    int64_t cmp;
    if (!value_compare(counts, *key, project(node, 2), 1, &cmp)) return -1;
    if (!cmp) { *value = project(node, 3); return 1; }
    node = project(node, cmp < 0 ? 4 : 5);
  }
  return 0;
}

static int detach_row(Frame *f, Slot *out, Slot row); // collections.c

// A hit keeps the original stored key. On a miss, detach before editing
// either table representation so allocation failure leaves the source intact.
// Retaining a ROWS view directly would pin the entire array on every update.
static int upsert_view(Frame *f, Slot root, int consume, uint64_t hash,
                       Slot view, Slot value, const Slot *probe, Slot *out) {
  if (depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  Slot ignored, *entry = NULL;
  Slot local = {0};
  if (!probe) {
    int found = find_hashed(f->counts, &root, hash, &view, 0, &ignored, &entry, &local.u.len);
    if (found < 0) return 0;
    local.inner = (U)found;
    probe = &local;
  }
  if (probe->inner) return edit_hashed(f, root, consume, hash, view, value, 0, probe, out);
  Slot owned;
  if (view.kind == RECORD || view.kind == VARIANT) {
    if (!detach_row(f, &owned, view)) return 0;
  } else if (view.owner) {
    if (!text_part(f, view, 0, view.u.len, &owned)) return 0;
  } else if (!copy_text_part(f, view, &owned)) return 0;
  int ok = edit_hashed(f, root, consume, hash, owned, value, 0, probe, out);
  release(f, &owned);
  return ok;
}

static int edit_probed(Frame *f, Slot root, int consume, Slot key, Slot value,
                       int remove, const Slot *probe, Slot *out) {
  uint64_t hash;
  if (probe) hash = (uint64_t)probe->word;
  else if (!hash_key(f->counts, &key, &hash)) return 0;
  if (!remove && ((key.kind == TEXT && (key.owner || key.borrowed)) ||
                  ((key.kind == RECORD || key.kind == VARIANT) && key.owner && storage(key.owner) == ROWS)))
    return upsert_view(f, root, consume, hash, key, value, probe, out);
  return edit_hashed(f, root, consume, hash, key, value, remove, probe, out);
}

static int edit_tree(Frame *f, Slot root, int consume, Slot key, Slot value,
                     int remove, Slot *out) {
  return edit_probed(f, root, consume, key, value, remove, NULL, out);
}

// `repr` + 64 reads through the record of a Map instead of its tree. With
// `taken`, the plan writes this key back next: move the value out of the leaf
// if the source is the only way to reach it (#659).
static int get_general(Frame *f, Slot *source, int taken, Slot key, int repr, Slot *probe, Slot *out) {
  Slot value = {0}, root = *source, *entry = NULL;
  taken = taken && sole(source);
  if (repr >= 64) {
    repr -= 64;
    taken = taken && fixed_slots(source);
    root = source->owner->fields[0];
  }
  uint64_t hash = 0;
  if ((probe || (hashed(root) && !root.ptr)) && !hash_key(f->counts, &key, &hash)) return 0;
  int found = find_hashed(f->counts, &root, hash, &key, taken, &value, &entry,
                          probe ? &probe->u.len : NULL);
  if (probe) {
    probe->word = (int64_t)hash;
    probe->inner = found == 1;
  }
  if (found < 0) return 0;
  if (depth(value) >= SHIKI_VALUE_DEPTH) return -1;
  if (repr == 36) {
    // The caller supplies the default only on a miss.
    *out = found ? retain(f, value) : (Slot){0};
    return found ? 1 : 2;
  }
  if (repr == 35) {
    *out = (Slot){.kind = BOOLEAN, .word = found};
    return 1;
  }
  const char *name = found ? "Some" : "None";
  if (repr == 33 || repr == 34) {
    *out = repr == 34 ? borrow_slot(value) : entry ? vacate(entry) : retain(f, value);
    out->inner = value.kind;
    out->kind = NICHE_OPT;
  } else if (repr == 32) {
    *out = (Slot){.kind = found ? INLINE : TAG, .word = found,
                  .ptr = name, .inner = value.kind, .u.len = (size_t)value.word};
  } else {
    Header *h = allocate_fixed(f, found);
    if (!h) return 0;
    h->tag = found;
    h->len = found;
    h->depth = depth(value) + 1;
    h->desc->name = name;
    if (found) h->fields[0] = entry ? vacate(entry) : retain(f, value);
    *out = (Slot){.kind = VARIANT, .word = found, .owner = h,
                  .ptr = h->fields, .u.len = found};
  }
  return 1;
}

// Scalars in a flat table: nothing to retain, move or measure.
static RT_HOT int get_probed(Frame *f, Slot *source, int taken, const Slot *key, int repr, Slot *probe, Slot *out) {
  if (repr == 64 + 32 || repr == 64 + 35 || repr == 64 + 36) {
    const Slot *root = source->owner->fields;
    Flat *a = hashed(*root) && !root->ptr ? flat_of((Table *)root->owner) : NULL;
    if (a && a->values.kind != FLAT_SLOT) {
      uint64_t hash;
      size_t at = 0;
      if (!hash_key(f->counts, key, &hash)) return 0;
      int found = flat_find(f->counts, a, hash, key, &at);
      if (probe) {
        probe->word = (int64_t)hash;
        probe->inner = found == 1;
        probe->u.len = at;
      }
      if (found < 0) return 0;
      Slot value = found ? flat_read(a->values, a->rows[at]) : (Slot){0};
      if (repr == 64 + 36) {
        *out = value;
        return found ? 1 : 2; // The caller supplies the default only on a miss.
      }
      *out = repr == 64 + 35 ? (Slot){.kind = BOOLEAN, .word = found}
                             : (Slot){.kind = found ? INLINE : TAG, .word = found,
                                      .ptr = found ? "Some" : "None", .inner = value.kind,
                                      .u.len = (size_t)value.word};
      return 1;
    }
  }
  return get_general(f, source, taken, *key, repr, probe, out);
}

static RT_INLINE int get_tree(Frame *f, Slot *source, int taken, Slot key, int repr, Slot *out) {
  return get_probed(f, source, taken, &key, repr, NULL, out);
}

// A new text key. text_detached decides whether it may share the allocation
// it was cut from. If not, short keys share blocks of up to PACKED_BLOCK
// bytes instead of one allocation each. The last row names the open block.
// Other tables and threads can hold it as well: claim the bytes first, as
// reserve_octets does. A key keeps at most its block alive.
enum { PACKED_BLOCK = 1024, PACKED_KEY = 64 };
static int store_text(Frame *f, Flat *a, const Slot *key, Slot *out) {
  size_t n = key->u.len, room = 24;
  if (!key->owner) return copy_text_part(f, *key, out);
  if (!text_detached(*key)) { *out = retain(f, *key); return 1; }
  if (n > PACKED_KEY) return copy_text_part(f, *key, out);
  Header *h = NULL;
  if (a->keys.kind == TEXT && a->used && flat_hash(a, a->used - 1))
    h = ((const FlatText *)flat_cell(a->keys, a->used - 1))->owner;
  if (h && h->layout == PAYLOAD_BYTES && storage(h) == short_text) {
    Buffer *b = buffer(h);
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    size_t used = (size_t)_InterlockedCompareExchange64((volatile __int64 *)&b->text_len, 0, 0);
    int ok = n <= b->capacity - used &&
        (size_t)_InterlockedCompareExchange64((volatile __int64 *)&b->text_len, used + n, used) == used;
#elif defined(SHIKI_PARALLEL)
    size_t used = __atomic_load_n(&b->text_len, __ATOMIC_ACQUIRE);
    int ok = n <= b->capacity - used &&
        __atomic_compare_exchange_n(&b->text_len, &used, used + n, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
#else
    size_t used = b->text_len;
    int ok = n <= b->capacity - used;
    if (ok) b->text_len = used + n;
#endif
    if (ok) {
      char *p = (char *)h->fields + used;
      rt_copy(f->counts, p, key->ptr, n);
      *out = retain(f, (Slot){.kind = TEXT, .owner = h, .ptr = p, .u.len = n});
      return 1;
    }
    room = b->capacity < PACKED_BLOCK / 2 ? 2 * b->capacity : PACKED_BLOCK;
  }
  if (room < n) room = n;
  h = allocate_inline(f, sizeof(Buffer), room, 1, 0);
  if (!h) return 0;
  h->desc->storage = short_text;
  buffer(h)->text_len = n;
  rt_copy(f->counts, h->fields, key->ptr, n);
  *out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

// WgMap and WgSet have a single root field. Reuse the record only when
// the caller transferred its last reference. The table can still be shared.
static RT_HOT int edit_collection(Frame *f, Slot *source, int consume, const Slot *key, const Slot *value,
                                  int op, const Slot *probe, Slot *out) {
  static const Slot unit = {.kind = BOOLEAN, .word = 1};
  int reuse = consume && sole(source) && fixed_slots(source);
  if (op >= 8) value = &unit; // a Set, or a removal, which ignores it
  Header *h = source->owner;
  Slot *previous = &h->fields[0], root;
  // On the single-owner flat path the table and its wrapper never
  // change hands. Avoid a retain/release round trip for each of them.
  if (reuse && !previous->ptr && hashed(*previous) && sole(previous)) {
    Table *t = (Table *)previous->owner;
    Flat *a = flat_of(t);
    if (a && !flat_base(t)) {
      if (op != 8 && depth(*value) >= SHIKI_VALUE_DEPTH) return -1;
      Slot local, owned;
      if (!probe) {
        uint64_t hash;
        size_t at = 0;
        if (!hash_key(f->counts, key, &hash)) return 0;
        int found = flat_find(f->counts, a, hash, key, &at);
        if (found < 0) return 0;
        local = (Slot){.word = (int64_t)hash, .inner = (U)found, .u.len = at};
        probe = &local;
      }
      // A hit keeps the stored key, and an integer needs no owner. New text
      // is detached here, a new row key in upsert_view.
      int moved = !probe->inner && op != 8 && key->kind == TEXT && (key->owner || key->borrowed);
      if (probe->inner || moved || key->kind == INTEGER) {
        if (moved && !store_text(f, a, key, &owned)) return 0;
        int ok = flat_edit(f, t, (uint64_t)probe->word, moved ? &owned : key, value, op == 8, probe, moved);
        if (ok != 1 && moved) release(f, &owned);
        if (!ok) return 0;
        if (ok > 0) {
          previous->word = t->count != 0;
          previous->u.len = t->count;
          h->depth = t->h.depth + 1;
          goto commit;
        }
        // A displacement limit leaves the table untouched for promotion.
      }
    }
  }
  int ok = edit_probed(f, *previous, reuse, *key, *value, op == 8, probe, &root);
  if (ok != 1) return ok;
  if (reuse) {
    release(f, previous);
  } else {
    h = allocate_fixed(f, 1);
    if (!h) { release(f, &root); return 0; }
    h->desc->name = display_name(source->owner);
    h->tag = source->owner->tag;
    h->len = 1;
  }
  h->depth = depth(root) + 1;
  h->fields[0] = root;
commit:
  *out = reuse ? take(source) :
      (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .word = source->word, .u.len = 1};
  if (op == 7) {
    // WgOk(map) projects the existing record via the result niche.
    out->inner = RECORD;
    out->kind = NICHE_OK;
    out->word = 0;
  }
  return 1;
}
/* Issue #613: contiguous F64 loops shared by Tensor and Simd[T, N].

   A dense operand is a window of `n` lanes stored as F64, F32 or 48-byte
   Slots. `dense_lanes` borrows F64 windows and widens everything else into a
   caller buffer, so each kernel below has one loop over `const double *`.

   Every kernel performs the same IEEE 754 operations as the lane-by-lane
   loop. Vector code only runs independent lanes side by side: one element of
   an elementwise operation, or the separate accumulators of different matmul
   cells. A reduction is never split, reordered or contracted to a fused
   multiply-add. Sums stay a single left-to-right chain. */

/* numbers.c normally sets this first. The compiler host replaces that file,
   so repeat it before the first `a * b + c`. */
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#elif defined(_MSC_VER)
#pragma float_control(precise, on)
#endif

/* Vector types of the baseline ISA (NEON on arm64, SSE2 on x86-64), or AVX
   when the C compiler was told that the target has it. Nothing is detected at
   run time and no -m flag is required. Other compilers and architectures, and
   -DSHIKI_RT_DISABLE_SIMD, use the C99 loops, which give the same bits. */
#if !defined(SHIKI_RT_DISABLE_SIMD) && (defined(__GNUC__) || defined(__clang__))
#if defined(__AVX__)
#define DENSE_LANES 4
#elif defined(__aarch64__) || defined(__SSE2__)
#define DENSE_LANES 2
#endif
#endif

/* cl.exe builds the JIT helpers and has no C99 `restrict` by default. */
#if defined(_MSC_VER) && !defined(__clang__)
#define DENSE_RESTRICT __restrict
#else
#define DENSE_RESTRICT restrict
#endif
/* F64 lanes are `double` and F32 lanes are `float` for the whole runtime. See
   put_wide_word in memory.c. No kernel relies on a may_alias extension, so
   every compiler sees the same accesses. */
#if defined(__GNUC__) || defined(__clang__)
#define DENSE_RARE __attribute__((noinline, cold))
#else
#define DENSE_RARE
#endif

#ifdef DENSE_LANES
#if DENSE_LANES == 4
#include <immintrin.h>
#elif defined(__aarch64__)
#include <arm_neon.h>
#else
#include <emmintrin.h>
#endif
typedef double DenseVec __attribute__((vector_size(DENSE_LANES * 8)));
typedef int64_t DenseMask __attribute__((vector_size(DENSE_LANES * 8)));
static inline DenseVec dense_load(const double *p) {
  DenseVec v;
  memcpy(&v, p, sizeof v);
  return v;
}
static inline void dense_store(double *p, DenseVec v) { memcpy(p, &v, sizeof v); }
static inline DenseVec dense_splat(double x) {
#if DENSE_LANES == 4
  return (DenseVec){x, x, x, x};
#else
  return (DenseVec){x, x};
#endif
}
#endif

/* Lanes per step of a widening or narrowing kernel (2 KiB of scratch). */
#define DENSE_CHUNK 256

static double dense_slot(Slot v, size_t i) {
  int64_t bits = is_real(v) ? v.word : logical_field(v, i).word;
  double x;
  memcpy(&x, &bits, sizeof x);
  return x;
}
static int dense_wide(Slot v) {
  return real_storage(v) && storage(v.owner) == wide_lanes;
}
static void dense_widen(double *DENSE_RESTRICT out, Slot v, size_t base, size_t n) {
  if (real_storage(v) && single_lanes(v.owner)) {
    const float *x = (const float *)v.ptr + base;
    for (size_t i = 0; i < n; ++i) out[i] = x[i];
  } else {
    for (size_t i = 0; i < n; ++i) out[i] = dense_slot(v, base + i);
  }
}
/* Lanes [base, base + n) as contiguous F64. A scalar broadcasts. The result
   is either the array itself or `scratch`, which holds n lanes. */
static const double *dense_lanes(Slot v, size_t base, size_t n, double *scratch) {
  if (dense_wide(v)) return (const double *)v.ptr + base;
  dense_widen(scratch, v, base, n);
  return scratch;
}

/* The NaN that hardware returns for `x op y` when both are NaN. C compilers
   may swap the operands of + and *, which changes the payload, so kernels
   that can meet two NaNs ask for it by name. arm64 prefers a signaling NaN,
   x86-64 always takes the left operand. Both quiet it. */
static DENSE_RARE double dense_first_nan(double x, double y) {
#if defined(__aarch64__) || defined(_M_ARM64) || defined(__x86_64__) || defined(_M_X64)
  uint64_t l, r, quiet = UINT64_C(1) << 51;
  memcpy(&l, &x, sizeof l);
  memcpy(&r, &y, sizeof r);
#if defined(__aarch64__) || defined(_M_ARM64)
  if ((l & quiet) && !(r & quiet)) l = r;
#endif
  l |= quiet;
  memcpy(&x, &l, sizeof x);
  return x;
#else
  return x + y;
#endif
}
/* x + y or x * y for n independent lanes. */
#define DENSE_COMMUTATIVE(name, OP)                                         \
  static void name(double *DENSE_RESTRICT out, const double *x,             \
                   const double *y, size_t n) {                             \
    int nan = 0;                                                            \
    for (size_t i = 0; i < n; ++i) {                                        \
      double z = x[i] OP y[i];                                              \
      nan |= z != z;                                                        \
      out[i] = z;                                                           \
    }                                                                       \
    for (size_t i = 0; nan && i < n; ++i)                                   \
      if (isnan(x[i]) && isnan(y[i])) out[i] = dense_first_nan(x[i], y[i]); \
  }
DENSE_COMMUTATIVE(dense_add, +)
DENSE_COMMUTATIVE(dense_mul, *)
#undef DENSE_COMMUTATIVE

/* x + y[0] + y[1] + ... in index order. `x + y[i]` may be compiled as
   `y[i] + x` (GCC -O0 does so when AVX is on), so a chain that ends in a NaN
   runs again and names the NaN wherever two of them meet. */
static double dense_sum(double x, const double *y, size_t n) {
  double start = x;
  for (size_t i = 0; i < n; ++i) x = x + y[i];
  if (isnan(x)) {
    x = start;
    for (size_t i = 0; i < n; ++i)
      x = isnan(x) && isnan(y[i]) ? dense_first_nan(x, y[i]) : x + y[i];
  }
  return x;
}

/* The maximum in index order, as in the interpreter (tensor.rs): a NaN of
   either kind is skipped and the last of equal values stays, so the sign of a
   zero is defined. fmax leaves both open. Starting from -INFINITY, x is never
   a NaN, and strict IEEE 754 comparisons keep this one chain. */
static double dense_max(double x, const double *y, size_t n) {
  for (size_t i = 0; i < n; ++i) {
    double z = y[i];
    if (z >= x) x = z;
  }
  return x;
}

/* sqrt sets errno in C, so GCC and Linux Clang keep one checked call per
   lane. The vector instruction is the same correctly rounded operation. NaN
   lanes still come from sqrt itself. */
static void dense_sqrt(double *DENSE_RESTRICT out, const double *DENSE_RESTRICT x,
                       size_t n) {
  size_t i = 0;
#ifdef DENSE_LANES
  DenseMask nan = {0};
  int64_t any = 0;
  for (; n - i >= DENSE_LANES; i += DENSE_LANES) {
#if DENSE_LANES == 4
    DenseVec v = (DenseVec)_mm256_sqrt_pd((__m256d)dense_load(x + i));
#elif defined(__aarch64__)
    DenseVec v = (DenseVec)vsqrtq_f64((float64x2_t)dense_load(x + i));
#else
    DenseVec v = (DenseVec)_mm_sqrt_pd((__m128d)dense_load(x + i));
#endif
    nan |= (DenseMask)(v != v);
    dense_store(out + i, v);
  }
  for (int w = 0; w < DENSE_LANES; ++w) any |= nan[w];
  for (size_t j = 0; any && j < i; ++j)
    if (isnan(out[j])) out[j] = sqrt(x[j]);
#endif
  for (; i < n; ++i) out[i] = sqrt(x[i]);
}

/* binary64 to binary32 storage. The cast rounds to nearest even once, as
   rt_number(62) does, and NaN becomes the canonical NaN. C99 6.3.1.5 leaves a
   finite value beyond the float range undefined. The runtime relies on IEEE
   754 conversion (Annex F), which gives an infinity, on every supported target.
   tests/dense.c compares both forms at that boundary. */
static float dense_single(double x) {
  float y = (float)x;
  if (isnan(x)) {
    uint32_t word = UINT32_C(0x7fc00000);
    memcpy(&y, &word, sizeof y);
  }
  return y;
}
static void dense_narrow(float *DENSE_RESTRICT out, const double *DENSE_RESTRICT x,
                         size_t n) {
  for (size_t i = 0; i < n; ++i) out[i] = dense_single(x[i]);
}

/* ---- Transpose ---------------------------------------------------------- */

/* Square tiles keep one cache line of each of DENSE_TILE rows and columns
   live, for any stride. Partial tiles use the same loops. F64 lanes move
   unchanged, including NaN payloads. */
#define DENSE_TILE 8
#define DENSE_TRANSPOSE(name, Out, In, MOVE)                             \
  static void name(Out *DENSE_RESTRICT out, const In *DENSE_RESTRICT in, \
                   size_t m, size_t n) {                                 \
    for (size_t j0 = 0; j0 < m; j0 += DENSE_TILE) {                      \
      size_t j1 = m - j0 < DENSE_TILE ? m : j0 + DENSE_TILE;             \
      for (size_t i0 = 0; i0 < n; i0 += DENSE_TILE) {                    \
        size_t i1 = n - i0 < DENSE_TILE ? n : i0 + DENSE_TILE;           \
        for (size_t i = i0; i < i1; ++i)                                 \
          for (size_t j = j0; j < j1; ++j) {                             \
            In x = in[j * n + i];                                        \
            out[i * m + j] = MOVE;                                       \
          }                                                              \
      }                                                                  \
    }                                                                    \
  }
DENSE_TRANSPOSE(dense_transpose64, double, double, x)
DENSE_TRANSPOSE(dense_transpose_widen, double, float, x)
DENSE_TRANSPOSE(dense_transpose32, float, float, dense_single(x))
#undef DENSE_TRANSPOSE

/* ---- Matrix product ----------------------------------------------------- */

/* One NaN cell in source order. A finite, infinite or zero sum is unique,
   but blocking and compilers may swap the operands of an accumulation whose
   two sides are NaN. The first NaN product or sum is the one that stays. */
static DENSE_RARE double dense_nan_cell(const double *a, const double *b,
                                        size_t step, size_t k) {
  double x = 0.0;
  for (size_t t = 0; t < k; ++t) {
    double l = a[t], r = b[t * step], p = l * r;
    if (isnan(l) && isnan(r)) return dense_first_nan(l, r);
    x += p;
    if (isnan(x)) return x;
  }
  return x;
}

/* Rows and columns of the register block. arm64 has 32 vector registers,
   x86-64 has 16. */
#if defined(__aarch64__)
#define DENSE_MR 4
#define DENSE_NR 8
#elif defined(DENSE_LANES) && DENSE_LANES == 4
#define DENSE_MR 4
#define DENSE_NR 8
#else
#define DENSE_MR 2
#define DENSE_NR 4
#endif

/* acc[r][c] = sum over t of a[r * k + t] * b[t * step + c], each cell its own
   left-to-right chain. */
static void dense_block(double acc[DENSE_MR][DENSE_NR], const double *a,
                        const double *b, size_t step, size_t k) {
#ifdef DENSE_LANES
  enum { W = DENSE_NR / DENSE_LANES };
  DenseVec v[DENSE_MR][W];
  for (int r = 0; r < DENSE_MR; ++r)
    for (int w = 0; w < W; ++w) v[r][w] = dense_splat(0.0);
  for (size_t t = 0; t < k; ++t) {
    DenseVec y[W];
    for (int w = 0; w < W; ++w) y[w] = dense_load(b + t * step + w * DENSE_LANES);
    for (int r = 0; r < DENSE_MR; ++r) {
      DenseVec x = dense_splat(a[(size_t)r * k + t]);
      for (int w = 0; w < W; ++w) v[r][w] = v[r][w] + x * y[w];
    }
  }
  for (int r = 0; r < DENSE_MR; ++r)
    for (int w = 0; w < W; ++w) dense_store(&acc[r][w * DENSE_LANES], v[r][w]);
#else
  for (int r = 0; r < DENSE_MR; ++r)
    for (int c = 0; c < DENSE_NR; ++c) acc[r][c] = 0.0;
  for (size_t t = 0; t < k; ++t)
    for (int r = 0; r < DENSE_MR; ++r) {
      double x = a[(size_t)r * k + t];
      for (int c = 0; c < DENSE_NR; ++c) acc[r][c] += x * b[t * step + (size_t)c];
    }
#endif
}

/* Columns [j, j + nr) of the rows in `a`. `b` addresses column j. */
static void dense_panel(Header *h, int narrow, size_t row, size_t rows, size_t n,
                        size_t j, size_t nr, const double *a, const double *b,
                        size_t step, size_t k) {
  for (size_t i = 0; i < rows;) {
    double acc[DENSE_MR][DENSE_NR];
    size_t mr = rows - i < DENSE_MR ? rows - i : DENSE_MR;
    if (nr == DENSE_NR && mr == DENSE_MR) {
      dense_block(acc, a + i * k, b, step, k);
    } else {
      /* Partial blocks at the last rows and columns. */
      for (size_t r = 0; r < mr; ++r)
        for (size_t c = 0; c < nr; ++c) acc[r][c] = 0.0;
      for (size_t t = 0; t < k; ++t)
        for (size_t r = 0; r < mr; ++r) {
          double x = a[(i + r) * k + t];
          for (size_t c = 0; c < nr; ++c) acc[r][c] += x * b[t * step + c];
        }
    }
    for (size_t r = 0; r < mr; ++r)
      for (size_t c = 0; c < nr; ++c) {
        double x = acc[r][c];
        size_t at = (row + i + r) * n + j + c;
        if (narrow) {
          ((float *)h->fields)[at] = dense_single(x);
        } else {
          if (isnan(x)) x = dense_nan_cell(a + (i + r) * k, b + c, step, k);
          ((double *)h->fields)[at] = x;
        }
      }
    i += mr;
  }
}

/* Row-major m x k by k x n. F64 operands are read in place. Otherwise the
   current panel of B and DENSE_ROWS rows of A are widened into scratch. */
#define DENSE_ROWS 32
static int dense_matmul(Counts *counts, Header *h, int narrow, Slot a, Slot b,
                        size_t m, size_t k, size_t n) {
  int wide_a = dense_wide(a), wide_b = dense_wide(b);
  size_t rows = wide_a || m < DENSE_ROWS ? m : DENSE_ROWS;
  size_t width = n < DENSE_NR ? n : DENSE_NR;
  size_t cells = (wide_b ? 0 : k * width) + (wide_a ? 0 : rows * k);
  double small[DENSE_CHUNK], *scratch = small;
  if (cells > DENSE_CHUNK) {
    scratch = cells <= SIZE_MAX / sizeof(double) ? rt_malloc(counts, cells * sizeof(double)) : NULL;
    if (!scratch) return 0;
  }
  double *rows_f64 = scratch + (wide_b ? 0 : k * width);
  for (size_t i = 0; i < m; i += rows) {
    size_t count = m - i < rows ? m - i : rows;
    const double *left = dense_lanes(a, i * k, count * k, rows_f64);
    for (size_t j = 0; j < n; j += DENSE_NR) {
      size_t nr = n - j < DENSE_NR ? n - j : DENSE_NR, step = n;
      const double *right = scratch;
      if (wide_b) {
        right = (const double *)b.ptr + j;
      } else {
        for (size_t t = 0; t < k; ++t) dense_widen(scratch + t * nr, b, t * n + j, nr);
        step = nr;
      }
      dense_panel(h, narrow, i, count, n, j, nr, left, right, step, k);
    }
  }
  if (scratch != small) free(scratch);
  return 1;
}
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
static RT_INLINE Slot edge_value(Frame *f, Slot *src, int move, int payload, size_t i) {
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
  const unsigned char *moves = (const unsigned char *)(s->ids + s->n);
  // A single value can be staged locally, even on a self-edge.
  if (n == 1) {
    Slot v = edge_value(f, &slots[s->ids[0]], moves[0], payload != 0, 0);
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
    tmp[i] = moves[i] == 1 ? *src : edge_value(f, src, moves[i], i < payload, i);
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
  // A null frame requests a read under a static parent pin.
  *out = f ? retain(f, *src) : borrow_slot(*src);
  if (drop) release(f, drop);
}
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
static int detach_row(Frame *f, Slot *out, Slot row) {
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
  pin_row(f, d, row.ptr);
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
  if (v.kind == INTEGER) {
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

static int build_text(Frame *f, const Site *s, Slot *out) {
  Slot *r = f->slots;
  Slot first = r[s->ids[0]];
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
    h = allocate_inline(f, sizeof(Buffer), total < 24 ? 24 : total, 1, 0);
    if (!h) return 0;
    h->desc->storage = short_text;
    buffer(h)->text_len = total;
    if (f->counts && first.kind == TEXT && first.owner && !unique(first.owner))
      cow(f->counts, first.u.len);
  }
  for (size_t i = append ? 1 : 0; i < s->n; ++i) {
    Slot v = r[s->ids[i]];
    if (v.kind != TEXT) {
      // The common single-number case formats only once.
      if (i == cached) v = part;
      else {
        v = display_part(v, scratch);
        cached = SIZE_MAX;
      }
    }
    if (v.u.len) rt_copy(f->counts, (char *)h->fields + at, v.ptr, v.u.len);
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

#ifndef SHIKI_NO_VIEW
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

static RT_NOINLINE RT_HOT U value_general(Context *ctx, Frame *f, const Site *s, U op);
U shiki_rt_value(Context *ctx, Frame *f, const Site *s, U op) {
  if ((op & ~(BORROW_VALUE | TAKE_VALUE)) == 124 && s->n) {
    assert(!f->slots[s->dst].owner);
    int ok = prelude_value(f, s, op);
    if (ok == 1) return 0;
    if (ok < 0) return report(ctx, s, 4, "value depth limit exceeded");
    if (!ok) return report(ctx, s, 7, "allocation failed");
  }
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
    assert(!s->n && s->imm >= 14 && s->imm <= 17);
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
      *out = borrow_slot(project(*source, s->imm));
      return 0;
    }
    if (token) {
      // Move the field out before its siblings and the owner go away.
      *out = retain(f, project(*source, s->imm));
      detach(f, source, *token);
      return 0;
    }
    if (taken) {
      *out = take_field(f, source, (size_t)s->imm);
      return 0;
    }
    *out = retain(f, project(*source, s->imm));
    if (moves && moves[0]) release(f, source);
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
      if (loan) {
        *out = borrow_slot(child);
      } else if (d->storage == ROWS) {
        if (!detach_row(f, out, child)) goto oom;
      } else if (taken && d->storage == STRINGS && child.owner && sole(array) &&
          array->ptr == array->owner->fields && array->u.len == array->owner->len) {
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
    case 14: case 15: case 16: case 17: {
      // collect_buffer(lo, hi). Unsigned subtraction handles windows
      // spanning Int.MIN..Int.MAX without introducing an earlier trap.
      uint64_t count = !s->n ? hint : y > x ? (uint64_t)y - (uint64_t)x : 0;
      size_t cap = count <= 16777216 ? (size_t)count : 0;
      if (f->chunk->tape && (kernel == 15 || kernel == 16)) cap = 0;
      size_t width = kernel == 17 ? 1 : kernel == 16 ? sizeof(float) : sizeof(int64_t);
      h = cap ? allocate_lanes(f, cap, width) : NULL;
      if (h) {
        h->desc->storage = kernel == 14 ? int_lanes : kernel == 15 ? wide_lanes :
                           kernel == 16 ? f32_lanes : bool_lanes;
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
    // and close the gap. A small range of a large buffer is copied instead, so
    // the unused memory goes back and repeated pops stay linear. That copy, or
    // the copy of a range whose buffer is shared, builds a new value: it counts
    // as copy_bytes but not as copy-on-write (ADR 0333).
    if (op == 21 && a.kind == ARRAY && moves && moves[0] && !a.borrowed && a.owner &&
        a.owner->layout == PAYLOAD_SEPARATE && unique(a.owner) && left >= buffer(a.owner)->capacity / 2) {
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
      } else if (lo && left) rt_move(f->counts, h->fields, a.ptr, left * width);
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
      h->depth = a.owner->depth;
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
    // WgDeque and WgKeyHeap add one level above the tree.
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
    if (!shape && op == RECORD && !strcmp(data, "@WgKeyHeap"))
      d = depth(r[s->ids[0]]) + 1;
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
    if (item.owner && item.owner->layout == PAYLOAD_TEMP) {
      Header *box = allocate_shape(f, item.owner->desc, NULL);
      if (!box) goto oom;
      box->tag = item.owner->tag;
      box->len = item.u.len;
      box->depth = item.owner->depth;
      rt_copy(f->counts, box->fields, item.ptr, box->desc->stride);
      item.ptr = box->fields;
      item.owner = box;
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
    Sink sink = {.counts = f->counts, .ctx = ctx};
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
/* ADR 0328: packed fixed-lane kernels of Simd[T, N].
   CLIF calls shiki_rt_simd at the entry of each portable `#simd_*` Core
   kernel with F64, Int or Bool lanes. Packed lanes are read in place (dense.c),
   others are widened into buffers of SIMD_CHUNK elements. Loops the C compiler
   maps to 128-bit vector instructions store packed lanes. Results equal the
   Core body bit for bit: the same IEEE 754 operations in the same order,
   with float reductions strictly left to right and no contraction of
   `a * b + c`. A lane that would trap (integer overflow, division by zero,
   an index out of bounds) returns SIMD_FALLBACK, and the verified Core body
   runs instead, so every diagnostic is the portable kernel's own. */
#include <math.h>

/* This source is also embedded in AOT builds driven by Stage 2. dense.c has
   already disabled FP contraction for the rest of the translation unit. */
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

static int64_t simd_bits(double d) {
  int64_t w;
  memcpy(&w, &d, 8);
  return w;
}
static double simd_canonical(double d) {
  if (!isnan(d))
    return d;
  uint64_t w = UINT64_C(0x7ff8000000000000);
  memcpy(&d, &w, 8);
  return d;
}
// A SIMD argument is a logical window. Never treat packed bytes as Slots.
static const int64_t *simd_words(Slot src, size_t base, size_t n, int64_t *scratch) {
  if (storage(src.owner) == int_lanes) return (const int64_t *)src.ptr + base;
  if (storage(src.owner) == bool_lanes) {
    const uint8_t *lanes = (const uint8_t *)src.ptr + base;
    for (size_t i = 0; i < n; ++i) scratch[i] = lanes[i];
  } else {
    const Slot *lanes = (const Slot *)src.ptr + base;
    for (size_t i = 0; i < n; ++i) scratch[i] = lanes[i].word;
  }
  return scratch;
}
/* A new packed array. The caller writes every lane. */
static Header *simd_packed(Frame *f, size_t n, size_t width, Storage lanes) {
  Header *h = allocate_lanes(f, n, width);
  if (h) {
    h->desc->storage = lanes;
    h->depth = 1;
  }
  return h;
}
static void simd_array(Frame *f, const Site *s, Header *h, size_t n) {
  f->slots[s->dst] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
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
static int simd_arg(Slot v, U kind, Slot *p, size_t *n) {
  if (v.kind != ARRAY || !v.owner || v.u.len > SIMD_LIMIT)
    return 0;
  *p = v;
  *n = v.u.len;
  if (!kind) return 1;
  if (lane_width(v) != sizeof(Slot))
    return kind == FLOAT64 ? real_storage(v) && storage(v.owner) != f32_lanes
                           : storage(v.owner) == integer_lanes(kind);
  for (size_t i = 0; i < *n; ++i)
    if (((const Slot *)v.ptr)[i].kind != kind) return 0;
  return 1;
}
/* The array in `slot`, uniquely owned and not a view, for an update in
   place: the caller moved it, so no alias can observe the change. */
static int simd_unique(Slot v) {
  return v.kind == ARRAY && !v.borrowed && v.owner &&
         v.owner->layout == PAYLOAD_SEPARATE && unique(v.owner) &&
         v.ptr == v.owner->fields && lane_width(v) == sizeof(Slot) && v.owner->len == v.u.len;
}

static U simd_f64(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *r = f->slots;
  Slot a, b = {0}, c = {0};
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
    double lanes[SIMD_CHUNK], acc = *dense_lanes(a, 0, 1, lanes);
    for (size_t base = 0; base < n; base += SIMD_CHUNK) {
      size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK;
      const double *x = dense_lanes(a, base, k, lanes);
      /* Lane 0 is the initial value. One chain, strictly left to right. */
      for (size_t i = !base; i < k; ++i)
        acc = op == SIMD_RADD ? acc + x[i] : op == SIMD_RMUL ? acc * x[i]
            : op == SIMD_RMIN ? (isnan(acc) || x[i] < acc ? x[i] : acc)
            : (isnan(acc) || x[i] > acc ? x[i] : acc);
    }
    if (n > 1 && (op == SIMD_RADD || op == SIMD_RMUL))
      acc = simd_canonical(acc);
    simd_scalar(f, s, FLOAT64, simd_bits(acc));
    return 0;
  }
  int compare = op >= SIMD_EQ && op <= SIMD_GE;
  Header *h = simd_packed(f, n, compare ? 1 : 8, compare ? bool_lanes : wide_lanes);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  double xs[SIMD_CHUNK], ys[SIMD_CHUNK], zs[SIMD_CHUNK];
  for (size_t base = 0; base < n; base += SIMD_CHUNK) {
    size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK, i;
    const double *x = dense_lanes(a, base, k, xs);
    const double *y = b.owner ? dense_lanes(b, base, k, ys) : NULL;
    const double *z = c.owner ? dense_lanes(c, base, k, zs) : NULL;
    /* The result is a new allocation. Only one of p and m is in bounds. */
    double *DENSE_RESTRICT p = (double *)h->fields + (compare ? 0 : base);
    uint8_t *DENSE_RESTRICT m = (uint8_t *)h->fields + (compare ? base : 0);
    switch (op) {
    case SIMD_ADD: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] + y[i]); break;
    case SIMD_SUB: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] - y[i]); break;
    case SIMD_MUL: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] * y[i]); break;
    case SIMD_DIV: for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] / y[i]); break;
    case SIMD_FMA:
      /* Two roundings, as the portable kernel: never a fused multiply-add. */
      for (i = 0; i < k; ++i) p[i] = simd_canonical(x[i] * y[i] + z[i]);
      break;
    case SIMD_MIN: for (i = 0; i < k; ++i) p[i] = isnan(x[i]) || y[i] < x[i] ? y[i] : x[i]; break;
    case SIMD_MAX: for (i = 0; i < k; ++i) p[i] = isnan(x[i]) || y[i] > x[i] ? y[i] : x[i]; break;
    case SIMD_NEG: for (i = 0; i < k; ++i) p[i] = -x[i]; break;
    case SIMD_ABS: for (i = 0; i < k; ++i) p[i] = fabs(x[i]); break;
    case SIMD_SQRT:
      dense_sqrt(p, x, k);
      for (i = 0; i < k; ++i) p[i] = simd_canonical(p[i]);
      break;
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
  }
  simd_array(f, s, h, n);
  return 0;
}

static U simd_int(Context *ctx, Frame *f, const Site *s, U op, U kind) {
  Slot *r = f->slots;
  Slot a, b = {0}, c = {0};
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
    int64_t lanes[SIMD_CHUNK], acc = *simd_words(a, 0, 1, lanes);
    for (size_t base = 0; base < n; base += SIMD_CHUNK) {
      size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK;
      const int64_t *x = simd_words(a, base, k, lanes);
      for (size_t i = !base; i < k; ++i) {
        if (op == SIMD_RADD) {
          if (simd_add_overflow(acc, x[i], &acc)) return SIMD_FALLBACK;
        } else if (op == SIMD_RMUL) {
          if (simd_mul_overflow(acc, x[i], &acc)) return SIMD_FALLBACK;
        } else if (op == SIMD_RMIN) {
          acc = x[i] < acc ? x[i] : acc;
        } else {
          acc = x[i] > acc ? x[i] : acc;
        }
      }
    }
    simd_scalar(f, s, INTEGER, acc);
    return 0;
  }
  if (op == SIMD_ANY || op == SIMD_ALL) {
    int any = 0, all = 1;
    for (size_t i = 0; i < n; ++i) {
      any |= logical_field(a, i).word != 0;
      all &= logical_field(a, i).word != 0;
    }
    simd_scalar(f, s, BOOLEAN, op == SIMD_ANY ? any : all);
    return 0;
  }
  int compare = op >= SIMD_EQ && op <= SIMD_GE;
  int logic = op >= SIMD_AND && op <= SIMD_NOT;
  int narrow = compare || logic || kind == BOOLEAN;
  Header *h = simd_packed(f, n, narrow ? 1 : 8, narrow ? bool_lanes : int_lanes);
  if (!h)
    return report(ctx, s, 7, "allocation failed");
  int64_t xs[SIMD_CHUNK], ys[SIMD_CHUNK], zs[SIMD_CHUNK], tmp[SIMD_CHUNK];
  for (size_t base = 0; base < n; base += SIMD_CHUNK) {
    size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK, i;
    int bad = 0;
    int64_t sign = 0;
    const int64_t *x = simd_words(a, base, k, xs);
    const int64_t *y = b.owner ? simd_words(b, base, k, ys) : NULL;
    const int64_t *z = c.owner ? simd_words(c, base, k, zs) : NULL;
    int64_t *DENSE_RESTRICT p = narrow ? tmp : (int64_t *)h->fields + base;
    switch (op) {
    /* Wrapped lanes and the sign bit of their overflow test have no branch.
       After any overflow the Core body reports the first failing lane. */
    case SIMD_ADD:
      for (i = 0; i < k; ++i) {
        int64_t w = (int64_t)((uint64_t)x[i] + (uint64_t)y[i]);
        sign |= (x[i] ^ w) & (y[i] ^ w);
        p[i] = w;
      }
      bad = sign < 0;
      break;
    case SIMD_SUB:
      for (i = 0; i < k; ++i) {
        int64_t w = (int64_t)((uint64_t)x[i] - (uint64_t)y[i]);
        sign |= (x[i] ^ y[i]) & (x[i] ^ w);
        p[i] = w;
      }
      bad = sign < 0;
      break;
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
    for (i = 0; narrow && i < k; ++i)
      ((uint8_t *)h->fields)[base + i] = (uint8_t)p[i];
  }
  simd_array(f, s, h, n);
  return 0;
}

/* Packed forms of the lane moves. Each returns 0 for a layout it does not
   cover, before any side effect, and the Slot path below runs instead. An F64
   with a tape index (inner) has to stay a Slot. */
static Storage simd_layout(Slot v) {
  if (v.kind != ARRAY || !v.owner) return SLOT_STORAGE;
  Storage d = storage(v.owner);
  return d == int_lanes || d == bool_lanes || real_storage(v) ? d : SLOT_STORAGE;
}
static int simd_scalar_is(Slot v, U kind) { return v.kind == kind && !v.inner; }
/* Lanes [base, base + n) of v, or a broadcast scalar, in the layout `d`. */
static void simd_put(Counts *counts, Header *h, size_t at, Slot v, size_t base, size_t n) {
  Storage d = storage(h);
  char *to = (char *)h->fields + at * description(h)->stride;
  if (v.kind == ARRAY && storage(v.owner) == d) {
    rt_copy(counts, to, (const char *)v.ptr + base * description(h)->stride, n * description(h)->stride);
    return;
  }
  /* Copying lanes into another layout is a copy too. A scalar is not. */
  if (counts && v.kind == ARRAY) counts->copy_bytes += n * description(h)->stride;
  if (d == wide_lanes) {
    if (n) dense_widen((double *)to, v, base, n);
  } else {
    for (size_t i = 0; i < n; ++i)
      write_integer(h, at + i, v.kind == ARRAY ? ((const Slot *)v.ptr)[base + i].word : v.word);
  }
}
static int simd_same_kind(Slot v, Storage d) {
  U kind = d == int_lanes ? INTEGER : d == bool_lanes ? BOOLEAN : FLOAT64;
  Slot ignored;
  size_t n;
  if (v.kind != ARRAY) return simd_scalar_is(v, kind);
  if (!simd_arg(v, kind, &ignored, &n)) return 0;
  for (size_t i = 0; kind == FLOAT64 && !simd_layout(v) && i < n; ++i)
    if (((const Slot *)v.ptr)[i].inner) return 0;
  return 1;
}
/* 1: stored, 0: not covered, -1: allocation failed. */
static int simd_packed_store(Frame *f, const Site *s, Slot *dst, Slot src, size_t at,
                             size_t count) {
  Storage d = simd_layout(*dst);
  size_t n = dst->u.len;
  if (!d || d == f32_lanes || !simd_same_kind(src, d)) return 0;
  /* Exact F32 storage only accepts lanes with the same storage. */
  if (d == narrow_lanes && simd_layout(src) != narrow_lanes) d = wide_lanes;
  Header *h = dst->owner;
  if (d == storage(h) && !dst->borrowed && unique(h) && dst->ptr == h->fields &&
      src.owner != h) {
    Slot moved = take(dst);
    simd_put(f->counts, h, at, src, 0, count);
    f->slots[s->dst] = moved;
    return 1;
  }
  h = simd_packed(f, n, d == wide_lanes ? 8 : description(dst->owner)->stride, d);
  if (!h) return -1;
  /* The lanes kept from a shared destination are its copy on write. */
  if (!unique(dst->owner)) cow(f->counts, (n - count) * description(h)->stride);
  simd_put(f->counts, h, 0, *dst, 0, at);
  simd_put(f->counts, h, at, src, 0, count);
  simd_put(f->counts, h, at + count, *dst, at + count, n - at - count);
  simd_array(f, s, h, n);
  return 1;
}

/* Lane moves of any element kind: splat, load, store, select, replace. */
static U simd_move(Context *ctx, Frame *f, const Site *s, U op) {
  Slot *r = f->slots;
  Slot a, b, m;
  size_t n, nb, nm;
  Header *h;
  switch (op) {
  case SIMD_SPLAT: {
    if (s->n != 2 || r[s->ids[1]].kind != INTEGER)
      return SIMD_FALLBACK;
    int64_t count = r[s->ids[1]].word;
    if (count < 0 || (uint64_t)count > SIMD_LIMIT)
      return SIMD_FALLBACK;
    Slot x = r[s->ids[0]];
    Storage d = simd_scalar_is(x, FLOAT64) ? wide_lanes : integer_lanes(x.kind);
    h = d ? simd_packed(f, (size_t)count, d == bool_lanes ? 1 : 8, d) : simd_new(f, (size_t)count);
    if (!h)
      return report(ctx, s, 7, "allocation failed");
    if (d) {
      simd_put(f->counts, h, 0, x, 0, (size_t)count);
      simd_array(f, s, h, (size_t)count);
      return 0;
    }
    for (size_t i = 0; i < (size_t)count; ++i)
      h->fields[i] = retain(f, x);
    break;
  }
  case SIMD_LOAD: {
    if (s->n != 3 || !simd_arg(r[s->ids[0]], 0, &a, &n) ||
        r[s->ids[1]].kind != INTEGER || r[s->ids[2]].kind != INTEGER)
      return SIMD_FALLBACK;
    int64_t at = r[s->ids[1]].word, count = r[s->ids[2]].word;
    if (at < 0 || count < 0 || (uint64_t)at > n || (uint64_t)count > n - (size_t)at)
      return SIMD_FALLBACK;
    Storage d = simd_layout(a);
    h = d ? simd_packed(f, (size_t)count, lane_width(a), d) : simd_new(f, (size_t)count);
    if (!h)
      return report(ctx, s, 7, "allocation failed");
    if (d) {
      simd_put(f->counts, h, 0, a, (size_t)at, (size_t)count);
      simd_array(f, s, h, (size_t)count);
      return 0;
    }
    for (size_t i = 0; i < (size_t)count; ++i)
      h->fields[i] = retain(f, logical_field(a, (size_t)at + i));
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
    Slot src;
    size_t count = 1;
    if (op == SIMD_REPLACE) {
      src = r[s->ids[2]];
    } else {
      U from = op == SIMD_STORE ? 0 : 2;
      if (!simd_arg(r[s->ids[from]], 0, &src, &count))
        return SIMD_FALLBACK;
    }
    int64_t at = r[s->ids[offset]].word;
    if (at < 0 || (uint64_t)at > n || count > n - (size_t)at)
      return SIMD_FALLBACK;
    Slot *dst = &r[s->ids[target]];
    int packed = simd_packed_store(f, s, dst, src, (size_t)at, count);
    if (packed < 0)
      return report(ctx, s, 7, "allocation failed");
    if (packed)
      return 0;
    if (simd_unique(*dst)) {
      /* O(count), unless the deepest lanes are replaced by shallower ones. */
      Slot moved = take(dst);
      h = moved.owner;
      U d = 1, dropped = 1;
      for (size_t i = 0; i < count; ++i) {
        Slot item = retain(f, (op == SIMD_REPLACE ? src : logical_field(src, i)));
        U k = depth(item) + 1, old = depth(h->fields[(size_t)at + i]) + 1;
        if (k > d)
          d = k;
        if (old > dropped)
          dropped = old;
        replace_child_depth(h, (size_t)at + i, k - 1);
        release(f, &h->fields[(size_t)at + i]);
        h->fields[(size_t)at + i] = item;
      }
      if (d >= h->depth)
        h->depth = d;
      else if (dropped == h->depth)
        update_array_depth(h);
      f->slots[s->dst] = moved;
      return 0;
    } else {
      h = simd_new(f, n);
      if (!h)
        return report(ctx, s, 7, "allocation failed");
      /* As for Array updates: kept Slots are a copy, stored ones are not. */
      if (f->counts) f->counts->copy_bytes += (n - count) * sizeof(Slot);
      if (!unique(a.owner)) cow(f->counts, (n - count) * sizeof(Slot));
      for (size_t i = 0; i < n; ++i) {
        size_t j = i - (size_t)at;
        h->fields[i] = retain(f, i >= (size_t)at && j < count ? (op == SIMD_REPLACE ? src : logical_field(src, j)) : logical_field(a, i));
      }
    }
    break;
  }
  case SIMD_SELECT: {
    if (s->n != 3 || !simd_arg(r[s->ids[0]], BOOLEAN, &m, &nm) ||
        !simd_arg(r[s->ids[1]], 0, &a, &n) || !simd_arg(r[s->ids[2]], 0, &b, &nb) ||
        nm != n || nb != n)
      return SIMD_FALLBACK;
    Storage d = simd_layout(a);
    if (d == narrow_lanes) d = wide_lanes;
    if (d && d != f32_lanes && simd_same_kind(a, d) && simd_same_kind(b, d)) {
      h = simd_packed(f, n, d == bool_lanes ? 1 : 8, d);
      if (!h)
        return report(ctx, s, 7, "allocation failed");
      int64_t mask[SIMD_CHUNK], xs[SIMD_CHUNK], ys[SIMD_CHUNK];
      double fx[SIMD_CHUNK], fy[SIMD_CHUNK];
      for (size_t base = 0; base < n; base += SIMD_CHUNK) {
        size_t k = n - base < SIMD_CHUNK ? n - base : SIMD_CHUNK;
        const int64_t *c = simd_words(m, base, k, mask);
        if (d == wide_lanes) {
          const double *x = dense_lanes(a, base, k, fx), *y = dense_lanes(b, base, k, fy);
          double *DENSE_RESTRICT p = (double *)h->fields + base;
          for (size_t i = 0; i < k; ++i) p[i] = c[i] ? x[i] : y[i];
        } else {
          const int64_t *x = simd_words(a, base, k, xs), *y = simd_words(b, base, k, ys);
          for (size_t i = 0; i < k; ++i) write_integer(h, base + i, c[i] ? x[i] : y[i]);
        }
      }
      simd_array(f, s, h, n);
      return 0;
    }
    h = simd_new(f, n);
    if (!h)
      return report(ctx, s, 7, "allocation failed");
    for (size_t i = 0; i < n; ++i)
      h->fields[i] = retain(f, logical_field(m, i).word ? logical_field(a, i) : logical_field(b, i));
    break;
  }
  default:
    return SIMD_FALLBACK;
  }
  simd_result(f, s, h);
  return 0;
}

static U columnar(Context *, Frame *, const Site *, U);
static U sequence(Context *, Frame *, const Site *, U);
U shiki_rt_simd(Context *ctx, Frame *f, const Site *s, U code) {
  if (code >= 0x1000 && code < 0x1100)
    return columnar(ctx, f, s, code - 0x1000);
  if (code >= 0x1100 && code < 0x1200)
    return sequence(ctx, f, s, code - 0x1100);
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
// ADR 0329. Called with the ordinary callee frame, before its first block.
// Only the caller creates, retains or releases Shiki objects. Workers read
// pinned inputs and write private tables or disjoint ranges of raw words.
#ifdef SHIKI_PARALLEL
#ifndef _WIN32
#include <pthread.h>
#include <unistd.h>
#endif
#ifdef _MSC_VER
#define data_load(p) ((size_t)_InterlockedCompareExchange64((volatile __int64 *)(p), 0, 0))
#define data_store(p, v) ((void)_InterlockedExchange64((volatile __int64 *)(p), (__int64)(v)))
#define data_acquire data_load // Interlocked operations are full barriers.
#define data_publish data_store
#define data_add(p, v) ((size_t)_InterlockedExchangeAdd64((volatile __int64 *)(p), (__int64)(v)))
#define data_swap(p, old, v) \
  (_InterlockedCompareExchange64((volatile __int64 *)(p), (__int64)(v), (__int64)(old)) == (__int64)(old))
#else
#define data_load(p) __atomic_load_n(p, __ATOMIC_RELAXED)
#define data_acquire(p) __atomic_load_n(p, __ATOMIC_ACQUIRE)
#define data_publish(p, v) __atomic_store_n(p, v, __ATOMIC_RELEASE)
#define data_store(p, v) __atomic_store_n(p, v, __ATOMIC_RELAXED)
#define data_add(p, v) __atomic_fetch_add(p, v, __ATOMIC_RELAXED)
#define data_swap(p, old, v) \
  __atomic_compare_exchange_n(p, &(size_t){old}, v, 0, __ATOMIC_RELAXED, __ATOMIC_RELAXED)
#endif
// Issue #614. One budget for every helper thread of par_map and Columnar in
// the process. A caller computes on its own thread and leases the others.
// A lease never waits: without a free CPU the caller does the work itself,
// so nested and concurrent sections always make progress.
enum { DATA_THREADS = 64 };
static size_t data_leased;   // helper threads now
static size_t data_polling;  // tasks that now compute (ADR 0352)
static size_t data_cpus;     // 0 until first read
static size_t data_limit;    // SHIKI_DATA_THREADS, at most data_cpus. Set after
                             // data_cpus: who sees a limit sees the CPUs too.
static size_t data_online(void);

static size_t data_width(void) {
  size_t limit = data_acquire(&data_limit);
  if (limit) return limit;
  size_t cpus = data_online();
  if (cpus < 1) cpus = 1;
  if (cpus > DATA_THREADS) cpus = DATA_THREADS;
  const char *text = getenv("SHIKI_DATA_THREADS");
  unsigned long n = text ? strtoul(text, NULL, 10) : 0;
  limit = n && n < cpus ? n : cpus;
  data_store(&data_cpus, cpus);
  data_publish(&data_limit, limit);
  return limit;
}

// How many more helpers a section that already has `mine` may start while
// `helpers` run: its share of the CPUs among the computing tasks, within
// what is free. Without tasks a section may use every free CPU. Next to
// tasks it leaves 2/5 of them idle: a task that wakes up for I/O would
// otherwise wait for a CPU (p99 2.6 ms instead of 0.4 ms on 14 CPUs).
static size_t data_share(size_t mine, size_t helpers) {
  size_t limit = data_width(), cpus = data_load(&data_cpus);
  size_t tasks = data_load(&data_polling);
  if (tasks) cpus = cpus * 3 / 5;
  else tasks = 1;
  if (helpers + 1 >= limit || tasks + helpers >= cpus) return 0;
  size_t share = cpus / tasks, more = share > mine + 1 ? share - mine - 1 : 0;
  if (more > limit - 1 - helpers) more = limit - 1 - helpers;
  if (more > cpus - tasks - helpers) more = cpus - tasks - helpers;
  return more;
}

static int data_lease(size_t mine) {
  for (;;) {
    size_t helpers = data_load(&data_leased);
    if (!data_share(mine, helpers)) return 0;
    if (data_swap(&data_leased, helpers, helpers + 1)) return 1;
  }
}
static void data_return(size_t n) { (void)data_add(&data_leased, (size_t)0 - n); }

#ifndef _WIN32
static size_t data_online(void) {
  long n = sysconf(_SC_NPROCESSORS_ONLN);
  return n > 0 ? (size_t)n : 1;
}
#endif
#endif

enum { DF_INT = 1, DF_FLOAT, DF_BOOL, DF_TEXT };
enum { DF_ALL = 1, DF_ANY, DF_MISSING, DF_FINITE, DF_PRESENT, DF_TAKE,
       DF_OUTER, DF_MASK, DF_FIRST, DF_SPLIT, DF_GROUP, DF_ROWS, DF_COUNT,
       DF_MEANS, DF_INTS, DF_FLOATS, DF_JOIN, DF_PACK, DF_CSV_RECORD, DF_CSV_STREAM };
enum { DF_SUM, DF_COUNT_OP, DF_MIN, DF_MAX, DF_MEAN };
enum { DF_WORKERS = 4, DF_GRAIN = 65536 };

static int df_array(Frame *f, Slot *out, size_t n, Storage desc) {
  int packed = desc == opt_int || desc == opt_float || desc == opt_bool;
  size_t extra = packed ? n / 64 + !!(n % 64) : 0;
  size_t width = !desc ? sizeof(Slot) : desc == bool_lanes ? 1 : 8;
  if (n > SIZE_MAX / width - extra) return 0;
  Header *h = allocate(f, n + extra, width);
  if (!h) return 0;
  h->desc->storage = desc;
  buffer(h)->capacity = n;
  h->depth = n && (packed || !desc) ? 2 : 1;
  if (!desc) h->len = n;
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static int64_t *df_data(Slot v) { return (int64_t *)v.owner->fields; }

static int df_tuple(Frame *f, Slot *out, Slot *a, Slot *b, int aligned) {
  size_t n = aligned < 0 ? 2 : 3;
  Header *h = allocate(f, n, sizeof(Slot));
  if (!h) return 0;
  h->len = n;
  h->depth = 1 + (depth(*a) > depth(*b) ? depth(*a) : depth(*b));
  h->desc->name = "";
  h->fields[0] = take(a);
  h->fields[1] = take(b);
  if (n == 3) h->fields[2] = (Slot){.kind = BOOLEAN, .word = aligned};
  *out = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static void df_ok(Slot *out) {
  out->inner = out->kind;
  out->kind = NICHE_OK;
}

static int df_error(Frame *f, Slot *out, const char *message) {
  size_t n = strlen(message);
  Header *h = allocate(f, n, 1);
  if (!h) return 0;
  rt_copy(f->counts, h->fields, message, n);
  *out = (Slot){.kind = NICHE_ERR, .word = 1, .inner = TEXT,
                .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static Storage df_desc(U lane) {
  return lane == DF_INT ? opt_int : lane == DF_FLOAT ? opt_float :
         lane == DF_BOOL ? opt_bool : SLOT_STORAGE;
}

static int df_present(Slot v, size_t i) {
  if (nullable_words(v)) return valid_word(v, i);
  if (text_selection(v)) return array_item(v, i).inner != 0;
  Slot item = array_item(v, i);
  const Slot *x = &item;
  return text_options(v) || (x->kind == NICHE_OPT ? x->inner != 0 : x->word != 0);
}

static int64_t df_word(Slot v, size_t i) {
  if (nullable_words(v)) return ((const int64_t *)v.ptr)[i];
  return project(array_item(v, i), 0).word;
}

static void df_put(Slot out, size_t j, int64_t word) {
  df_data(out)[j] = word;
  validity(out.owner)[j / 64] |= UINT64_C(1) << (j % 64);
}

static int64_t df_index(Slot ids, size_t i) {
  return storage(ids.owner) == int_lanes ? ((const int64_t *)ids.ptr)[i]
                                           : array_item(ids, i).word;
}

static double df_double(int64_t word) {
  double x;
  memcpy(&x, &word, sizeof x);
  return x;
}

static int64_t df_bits(double x) {
  int64_t word;
  memcpy(&word, &x, sizeof x);
  return word;
}

// A required string column is a view. Mutations and gathers materialize
// ordinary niche options, so updates never mutate the pinned source.
static int df_wrap_text(Frame *f, Slot *out, Slot a) {
  Header *h = allocate(f, 1, sizeof(Slot));
  if (!h) return 0;
  h->fields[0] = retain(f, a);
  h->len = 1;
  h->depth = a.u.len ? 2 : 1;
  h->desc->storage = opt_text;
  h->desc->stride = (uint16_t)lane_width(a);
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = a.ptr, .u.len = a.u.len};
  return 1;
}

// Large, dense gathers share the selection vector across text columns.
// Never chain selections, or pin a large source for a tiny head/slice.
static int df_select_text(Frame *f, Slot *out, Slot a, Slot ids, int outer) {
  for (size_t i = 0; i < ids.u.len; ++i) {
    int64_t j = df_index(ids, i);
    if (j < 0 ? !outer : (size_t)j >= a.u.len) return -1;
  }
  Header *h = allocate(f, 2, sizeof(Slot));
  if (!h) return 0;
  h->fields[0] = retain(f, a);
  h->fields[1] = retain(f, ids);
  h->len = h->depth = 2;
  h->desc->stride = sizeof(int64_t);
  h->desc->storage = selected_text;
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = ids.ptr, .u.len = ids.u.len};
  return 1;
}

static void df_copy(Frame *f, Slot out, size_t j, Slot a, int64_t i, U lane) {
  if (lane == DF_TEXT) {
    out.owner->fields[j] = i < 0 ? (Slot){.kind = NICHE_OPT} :
                                   retain(f, array_item(a, (size_t)i));
  } else if (i >= 0 && df_present(a, (size_t)i)) {
    df_put(out, j, df_word(a, (size_t)i));
  }
}

// Buckets store the first row and a dense insertion-order id, never a
// borrowed Slot. Small nonnegative integer keys need no probe at all.
typedef struct {
  size_t row, id, count;
  uint64_t hash;
} DfEntry;
typedef struct {
  Slot source;
  U lane;
  size_t size, used, capacity;
  Counts *counts;
  DfEntry direct[256], *entries;
} DfMap;

// Hash/compare only present keys. Required strings and niche options
// have the same text pointer and length. Selection views use row offsets.
static Slot df_key(Slot a, size_t i) {
  if (text_selection(a)) {
    i = (size_t)((const int64_t *)a.ptr)[i];
    a = a.owner->fields[0];
  }
  return array_item(a, i);
}

static uint64_t df_hash(Slot a, size_t i, U lane, int *exact) {
  uint64_t h;
  *exact = 1;
  if (lane == DF_TEXT) {
    Slot key = df_key(a, i);
    const Slot *v = &key;
    const unsigned char *s = v->ptr;
    if (v->u.len <= 7) {
      // Encode all bytes including embedded zeroes, with a leading 1 to
      // distinguish lengths. The high bit is reserved for long keys.
      h = 1;
      for (size_t j = 0; j < v->u.len; ++j) h = (h << 8) | s[j];
    } else {
      *exact = 0;
      h = UINT64_C(14695981039346656037);
      for (size_t j = 0; j < v->u.len; ++j)
        h = (h ^ s[j]) * UINT64_C(1099511628211);
      h |= UINT64_C(1) << 63;
    }
  } else {
    h = (uint64_t)df_word(a, i);
  }
  // Both xor-shifts and multiplication by an odd number are bijections.
  // Exact keys therefore need no second random access to the source.
  h = (h ^ (h >> 33)) * UINT64_C(0xff51afd7ed558ccd);
  return h ^ (h >> 33);
}

static int df_equal_text(Slot a, size_t i, Slot b, size_t j) {
  Slot x = df_key(a, i), y = df_key(b, j);
  return x.u.len == y.u.len && !memcmp(x.ptr, y.ptr, x.u.len);
}

static int df_grow(DfMap *m) {
  if (m->capacity > SIZE_MAX / 2 / sizeof(DfEntry)) return 0;
  size_t n = m->capacity ? 2 * m->capacity : 256;
  DfEntry *next = rt_calloc(m->counts, n, sizeof(*next));
  if (!next) return 0;
  for (size_t i = 0; i < m->capacity; ++i) {
    DfEntry e = m->entries[i];
    if (!e.count) continue;
    size_t j = e.hash & (n - 1);
    while (next[j].count) j = (j + 1) & (n - 1);
    next[j] = e;
  }
  free(m->entries);
  m->entries = next;
  m->capacity = n;
  return 1;
}

static DfEntry *df_lookup(DfMap *m, Slot a, size_t i, int insert) {
  DfEntry *e;
  uint64_t hash = 0;
  if (m->lane == DF_INT && (uint64_t)df_word(a, i) < 256) {
    e = &m->direct[df_word(a, i)];
  } else {
    if (insert && 3 * m->used >= 2 * m->capacity && !df_grow(m)) return NULL;
    if (!m->capacity) return NULL;
    int exact;
    hash = df_hash(a, i, m->lane, &exact);
    size_t j = hash & (m->capacity - 1);
    while ((e = m->entries + j)->count) {
      if (hash == e->hash && (exact || df_equal_text(a, i, m->source, e->row))) return e;
      j = (j + 1) & (m->capacity - 1);
    }
    if (insert) ++m->used;
  }
  if (!e->count && insert) *e = (DfEntry){i, m->size++, 1, hash};
  return e->count ? e : NULL;
}

typedef struct {
  Slot a, ids;
  size_t start, end, size;
  int64_t *words;
  DfMap *map;
  size_t *first;
  U op;
  int failed;
} DfTask;

static void *df_run(void *arg) {
  DfTask *t = arg;
  for (size_t i = t->start; i < t->end; ++i) {
    if (t->op == DF_GROUP || t->op == DF_JOIN) {
      int add = t->op == DF_GROUP;
      t->words[i] = -1;
      if (!df_present(t->a, i)) continue;
      DfEntry *e = df_lookup(t->map, t->a, i, add);
      if (add) {
        if (!e) { t->failed = 1; break; }
        if (e->row == i) t->first[e->id] = i;
        t->words[i] = (int64_t)e->id;
      } else if (e) t->words[i] = (int64_t)e->row;
    } else {
      int64_t j = df_index(t->ids, i);
      if (j < 0 || (t->op == DF_COUNT && !df_present(t->a, i))) continue;
      if ((size_t)j >= t->size) { t->failed = 1; break; }
      ++t->words[j];
    }
  }
  return NULL;
}

static size_t df_width(size_t n, size_t grain) {
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  if (n >= 2 * grain) {
    size_t width = n / grain, cpus = data_share(0, data_load(&data_leased)) + 1;
    if (width > DF_WORKERS) width = DF_WORKERS;
    return width < cpus ? width : cpus;
  }
#else
  (void)n;
  (void)grain;
#endif
  return 1;
}

static int df_execute(DfTask *tasks, size_t width, size_t n) {
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  pthread_t threads[DF_WORKERS];
  int started[DF_WORKERS] = {0};
  size_t helpers = 0;
#endif
  for (size_t k = 0; k < width; ++k) {
    tasks[k].start = k * n / width;
    tasks[k].end = (k + 1) * n / width;
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
    if (k + 1 < width && data_lease(helpers)) {
      start_workers();
      started[k] = !pthread_create(&threads[k], NULL, df_run, &tasks[k]);
      if (started[k]) { ++helpers; continue; }
      data_return(1);
    }
#endif
    df_run(&tasks[k]);
  }
  if (getenv("SHIKI_DATA_TRACE"))
    fprintf(stderr, "columnar partitions=%zu rows=%zu\n", width, n);
  int ok = 1;
  for (size_t k = 0; k < width; ++k) {
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
    if (started[k]) pthread_join(threads[k], NULL);
#endif
    if (tasks[k].failed) ok = 0;
  }
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  data_return(helpers);
#endif
  return ok;
}

static int df_groups(Frame *f, Slot *out, Slot a, U lane) {
  // Hash insertion and probing are heavier than counting. Use smaller
  // partitions here, keeping the cheaper operations serial for longer.
  size_t n = a.u.len, width = df_width(n, DF_GRAIN / 4);
  Counts local[DF_WORKERS];
  DfMap *maps = rt_calloc(f->counts, width, sizeof(*maps));
  size_t *first = rt_calloc(f->counts, n ? n : 1, sizeof(size_t));
  Slot keys = {0}, ids = {0};
  DfTask tasks[DF_WORKERS];
  int ok = 0;
  if (!maps || !first || !df_array(f, &ids, n, int_lanes)) goto done;
  for (size_t k = 0; k < width; ++k) {
    if (f->counts) {
      local[k] = (Counts){0};
      maps[k].counts = &local[k];
    }
    maps[k].source = a;
    maps[k].lane = lane;
    tasks[k] = (DfTask){.op = DF_GROUP, .a = a, .map = maps + k,
                        .words = df_data(ids), .first = first + k * n / width};
  }
  if (!df_execute(tasks, width, n)) goto done;
  // Merge local dictionaries in partition order. Reuse the first-row
  // workspace for the global list only after reading each local entry.
  for (size_t k = 1; k < width; ++k) {
    DfTask *t = tasks + k;
    size_t count = maps[k].size;
    size_t *remap = rt_calloc(f->counts, count ? count : 1, sizeof(size_t));
    if (!remap) goto done;
    for (size_t j = 0; j < count; ++j) {
      size_t row = t->first[j];
      DfEntry *e = df_lookup(maps, a, row, 1);
      if (!e) { free(remap); goto done; }
      if (e->row == row) first[e->id] = row;
      remap[j] = e->id;
    }
    for (size_t i = t->start; i < t->end; ++i)
      if (t->words[i] >= 0) t->words[i] = (int64_t)remap[t->words[i]];
    free(remap);
  }
  if (!df_array(f, &keys, maps->size, df_desc(lane))) goto done;
  for (size_t i = 0; i < maps->size; ++i)
    df_copy(f, keys, i, a, (int64_t)first[i], lane);
  ok = df_tuple(f, out, &keys, &ids, -1);
done:
  if (maps) for (size_t k = 0; k < width; ++k) {
    if (maps[k].counts) merge_counts(f->counts, maps[k].counts);
    free(maps[k].entries);
  }
  free(maps);
  free(first);
  release(f, &keys);
  release(f, &ids);
  return ok;
}

static int df_join(Frame *f, Slot *out, Slot a, Slot b, int outer, size_t cap, U lane) {
  // Probing costs about as much per row as inserting into a group table.
  size_t n = a.u.len, m = b.u.len, width = df_width(n, DF_GRAIN / 4);
  DfMap map = {.source = b, .lane = lane, .counts = f->counts};
  DfTask tasks[DF_WORKERS];
  Slot left = {0}, right = {0};
  int64_t *heads = rt_calloc(f->counts, n ? n : 1, sizeof(int64_t));
  int64_t *next = rt_calloc(f->counts, m ? m : 1, sizeof(int64_t));
  size_t *counts = rt_calloc(f->counts, m ? m : 1, sizeof(size_t));
  int ok = 0, aligned = 1;
  size_t rows = 0;
  if (!heads || !next || !counts) goto done;
  for (size_t i = m; i-- > 0;) {
    if (!df_present(b, i)) continue;
    DfEntry *e = df_lookup(&map, b, i, 1);
    if (!e) goto done;
    next[i] = e->row == i ? -1 : (int64_t)e->row;
    if (e->row != i) ++e->count;
    e->row = i;
    counts[i] = e->count;
  }
  for (size_t k = 0; k < width; ++k)
    tasks[k] = (DfTask){.op = DF_JOIN, .a = a, .map = &map, .words = heads};
  if (!df_execute(tasks, width, n)) goto done;
  for (size_t i = 0; i < n; ++i) {
    size_t count = heads[i] < 0 ? (size_t)outer : counts[heads[i]];
    if (count > cap - rows) {
      char msg[80];
      snprintf(msg, sizeof msg, "join exceeds %zu rows", cap);
      ok = df_error(f, out, msg);
      goto done;
    }
    if (count != 1) aligned = 0;
    rows += count;
  }
  if (!df_array(f, &left, rows, int_lanes) || !df_array(f, &right, rows, int_lanes))
    goto done;
  size_t at = 0;
  for (size_t i = 0; i < n; ++i) {
    int64_t j = heads[i];
    if (j < 0 && !outer) continue;
    do {
      df_data(left)[at] = (int64_t)i;
      df_data(right)[at++] = j;
      if (j < 0) break;
      j = next[j];
    } while (j >= 0);
  }
  ok = df_tuple(f, out, &left, &right, aligned);
  if (ok) df_ok(out);
done:
  free(map.entries);
  free(counts);
  free(next);
  free(heads);
  release(f, &left);
  release(f, &right);
  return ok;
}

static int df_counts(Frame *f, Slot *out, U op, Slot a, Slot ids, size_t size) {
  size_t n = ids.u.len;
  // Bound partial tables, including when each row has its own group.
  size_t width = size <= n / 8 ? df_width(n, DF_GRAIN) : 1;
  DfTask tasks[DF_WORKERS] = {0};
  if (!df_array(f, out, size, int_lanes)) return 0;
  int64_t *extra = width > 1 ? rt_calloc(f->counts, (width - 1) * size + 1, sizeof(int64_t)) : NULL;
  if (!extra) width = 1;
  for (size_t k = 0; k < width; ++k)
    tasks[k] = (DfTask){.op = op, .a = a, .ids = ids, .size = size,
                        .words = k ? extra + (k - 1) * size : df_data(*out)};
  int ok = df_execute(tasks, width, n);
  for (size_t k = 1; k < width; ++k)
    for (size_t i = 0; i < size; ++i) df_data(*out)[i] += tasks[k].words[i];
  free(extra);
  return ok ? 1 : -1;
}

// Left-to-right, including intermediate overflow and signed zero. Reducing
// partial sums or means across ranges would change the observable answer.
static int df_totals(Frame *f, Slot *out, U op, Slot a, Slot ids, size_t size, U agg) {
  int integers = op == DF_INTS;
  if (!df_array(f, out, size, integers ? opt_int : opt_float)) return 0;
  int64_t *data = df_data(*out);
  size_t *counts = agg == DF_MEAN ? rt_calloc(f->counts, size ? size : 1, sizeof(size_t)) : NULL;
  if (agg == DF_MEAN && !counts) return 0;
  for (size_t i = 0; i < ids.u.len; ++i) {
    int64_t j = df_index(ids, i);
    if (j < 0 || !df_present(a, i)) continue;
    if ((size_t)j >= size) { free(counts); return -1; }
    int64_t v = df_word(a, i);
    int seen = valid_word(*out, j);
    if (integers) {
      if (agg == DF_SUM) {
        if (simd_add_overflow(data[j], v, &v)) {
          release(f, out);
          free(counts);
          return df_error(f, out, "integer sum overflow");
        }
      } else if (seen && !(agg == DF_MIN ? v < data[j] : v > data[j])) continue;
      df_put(*out, j, v);
    } else {
      double x = op == DF_MEANS ? (double)v : df_double(v);
      double old = seen ? df_double(data[j]) : x;
      if (agg == DF_SUM) x = df_double(data[j]) + x;
      else if (agg == DF_MEAN) {
        double n = (double)++counts[j];
        x = (x < 0.0) != (old < 0.0) ? old * (1.0 - 1.0 / n) + x / n
                                      : old + (x - old) / n;
      } else if (seen && !(agg == DF_MIN ? x < old : x > old)) continue;
      df_put(*out, j, df_bits(x));
    }
  }
  free(counts);
  if (integers) df_ok(out);
  return 1;
}

static int df_kernel(Frame *f, Slot *out, U op, U lane, Slot a, Slot b, Slot c, Slot d) {
  size_t n = a.u.len;
  switch (op) {
  case DF_ALL:
  case DF_PACK:
    if (op == DF_PACK && (lane == DF_TEXT || nullable_words(a))) {
      *out = retain(f, a);
      return 1;
    }
    if (lane == DF_TEXT) return df_wrap_text(f, out, a);
    if (!df_array(f, out, n, df_desc(lane))) return 0;
    for (size_t i = 0; i < n; ++i) {
      if (op == DF_ALL) df_put(*out, i, logical_field(a, i).word);
      else if (df_present(a, i)) df_put(*out, i, df_word(a, i));
    }
    return 1;
  case DF_ANY:
  case DF_MISSING:
  case DF_FINITE: {
    int64_t value = op == DF_FINITE;
    if (!text_options(a)) for (size_t i = 0; i < n; ++i) {
      if (!df_present(a, i)) {
        if (op == DF_ANY) { value = 1; break; }
        if (op == DF_MISSING) ++value;
      } else if (op == DF_FINITE && !isfinite(df_double(df_word(a, i)))) {
        value = 0;
        break;
      }
    }
    *out = (Slot){.kind = op == DF_MISSING ? INTEGER : BOOLEAN, .word = value};
    return 1;
  }
  case DF_PRESENT: {
    for (size_t i = 0; i < n; ++i)
      if (!df_present(a, i)) { *out = (Slot){.kind = NICHE_OPT}; return 1; }
    Storage desc = lane == DF_INT ? int_lanes : lane == DF_BOOL ? bool_lanes :
                       lane == DF_FLOAT ? wide_lanes : SLOT_STORAGE;
    if (!df_array(f, out, n, desc)) return 0;
    out->owner->depth = 1;
    for (size_t i = 0; i < n; ++i) {
      if (lane == DF_TEXT) out->owner->fields[i] = retain(f, project(array_item(a, i), 0));
      else if (lane == DF_BOOL) write_integer(out->owner, i, df_word(a, i));
      else if (lane == DF_FLOAT) write_real(out->owner, i, df_word(a, i));
      else df_data(*out)[i] = df_word(a, i);
    }
    out->kind = NICHE_OPT;
    out->inner = ARRAY;
    return 1;
  }
  case DF_TAKE:
  case DF_OUTER:
    if (lane == DF_TEXT && b.u.len >= 4096 && b.u.len >= n / 4 &&
        storage(b.owner) == int_lanes && !text_selection(a))
      return df_select_text(f, out, a, b, op == DF_OUTER);
    if (!df_array(f, out, b.u.len, df_desc(lane))) return 0;
    for (size_t i = 0; i < b.u.len; ++i) {
      int64_t j = df_index(b, i);
      if (j < 0 ? op != DF_OUTER : (size_t)j >= n) return -1;
      df_copy(f, *out, i, a, j, lane);
    }
    return 1;
  case DF_FIRST:
  case DF_MASK:
  case DF_SPLIT: {
    Slot yes = {0}, no = {0};
    if (op == DF_FIRST) n = a.word > 0 ? (size_t)a.word : 0;
    if (!df_array(f, &yes, n, int_lanes)) return 0;
    if (op == DF_SPLIT && !df_array(f, &no, n, int_lanes)) {
      release(f, &yes);
      return 0;
    }
    size_t y = 0, z = 0;
    for (size_t i = 0; i < n; ++i) {
      if (op == DF_FIRST || (op == DF_MASK ? array_item(a, i).word : df_present(a, i)))
        df_data(yes)[y++] = (int64_t)i;
      else if (op == DF_SPLIT) df_data(no)[z++] = (int64_t)i;
    }
    yes.u.len = y;
    no.u.len = z;
    if (op != DF_SPLIT) { *out = yes; return 1; }
    if (df_tuple(f, out, &yes, &no, -1)) return 1;
    release(f, &yes);
    release(f, &no);
    return 0;
  }
  case DF_GROUP: return df_groups(f, out, a, lane);
  case DF_JOIN:
    if (d.word < 0) return -1;
    return df_join(f, out, a, b, !!c.word, (size_t)d.word, lane);
  case DF_ROWS: case DF_COUNT: case DF_MEANS: case DF_INTS: case DF_FLOATS: {
    Slot ids = op == DF_ROWS ? a : b;
    size_t size = (size_t)(op == DF_ROWS ? b.word : c.word);
    if ((op != DF_ROWS && ids.u.len > n) ||
        (size > ids.u.len && size > (1u << 24))) return -1;
    if (op <= DF_COUNT) return df_counts(f, out, op, a, ids, size);
    return df_totals(f, out, op, a, ids, size, op == DF_MEANS ? DF_MEAN : (U)d.word);
  }
  default: return -1;
  }
}

#ifndef SHIKI_NO_CSV_READER
#ifndef SHIKI_COMPILER_NUMBERS
// Input is a view of valid UTF-8. Keep the ordinary text slice retention
// bound. Only doubled quotes require a second pass over the field.
static int csv_text_cell(Frame *f, Slot bytes, size_t start, size_t end,
                         unsigned char quote, size_t doubles, int quoted, Slot *out) {
  if (!quoted && start == end) {
    *out = (Slot){.kind = NICHE_OPT};
    return 1;
  }
  if (!doubles) {
    if (!text_part(f, bytes, start, end, out)) return 0;
  } else {
    size_t n = end - start - doubles;
    Header *h = allocate_text(f, n);
    if (!h) return 0;
    const unsigned char *p = bytes.ptr;
    unsigned char *dst = (unsigned char *)h->fields;
    for (size_t i = start; i < end; ++i) {
      *dst++ = p[i];
      if (p[i] == quote) ++i;
    }
    record_copy(f->counts, n);
    *out = (Slot){.owner = h, .ptr = h->fields, .u.len = n};
  }
  out->kind = NICHE_OPT;
  out->inner = TEXT;
  return 1;
}

// See providers/csv.shiki. Fall back before consuming any arguments on
// malformed input or exhausted budgets, so the same body owns diagnostics.
static U csv_text_record(Context *ctx, Frame *f, const Site *s, int stream) {
  if (s->n != (stream ? 1u : 6u)) return SIMD_FALLBACK;
  Slot *r = f->slots, input = r[s->ids[0]];
  Slot source = stream ? project(input, 0) : input;
  Slot bytes = project(source, 0);
  size_t i = (size_t)(stream ? project(input, 1) : r[s->ids[1]]).word, n = bytes.u.len;
  const unsigned char *p = bytes.ptr;
  if (bytes.kind != OCTETS || i >= n) return SIMD_FALLBACK;
  unsigned char delimiter, quote;
  const unsigned char *sep;
  size_t width, limit;
  int64_t left;
  if (stream) {
    // The reader caches the start of the trailing CR/LF suffix.
    // Other dialects still use the inner kernel after those checks.
    Slot dialect = project(input, 5);
    if (project(input, 2).word == INT64_MAX ||
        project(dialect, 0).word != ',' || project(dialect, 1).word != '"' ||
        project(dialect, 2).word != '.' || i >= (size_t)project(input, 3).word)
      return SIMD_FALLBACK;
    delimiter = ',';
    sep = &delimiter;
    width = 1;
    quote = '"';
    limit = left = 65536;
  } else {
    Slot delim = project(r[s->ids[2]], 0);
    if (delim.kind != OCTETS || !delim.u.len || delim.u.len > 4) return SIMD_FALLBACK;
    sep = delim.ptr;
    delimiter = sep[0];
    width = delim.u.len;
    quote = (unsigned char)r[s->ids[3]].word;
    limit = (size_t)r[s->ids[4]].word;
    left = r[s->ids[5]].word;
    if (limit > 65536) return SIMD_FALLBACK;
  }

  Header *h = allocate_fields(f, 4, sizeof(Slot), 0);
  if (!h) return report(ctx, s, 7, "allocation failed");
  h->depth = 2;
  Slot row = {.kind = ARRAY, .owner = h};
  for (;;) {
    if (h->len == limit || left <= 0) goto fallback;
    --left;
    int quoted = i < n && p[i] == quote;
    size_t start = i + quoted, doubles = 0;
    if (quoted) {
      ++i;
      for (;;) {
        const unsigned char *q = memchr(p + i, quote, n - i);
        if (!q) goto fallback;
        i = (size_t)(q - p);
        if (i + 1 == n || p[i + 1] != quote) break;
        ++doubles;
        i += 2;
      }
    } else {
      while (i < n && p[i] != quote && p[i] != '\r' && p[i] != '\n' &&
             !(p[i] == delimiter && (width == 1 || (n - i >= width && !memcmp(p + i, sep, width)))))
        ++i;
    }
    // h->len counts exactly the initialized children, even on failure.
    if (h->len == buffer(h)->capacity) {
      size_t cap = h->len * 2; // bounded by the column limit
      Slot *next = rt_realloc(f->counts, h->fields, cap * sizeof(Slot));
      if (!next) goto oom;
      if (f->counts) f->counts->payload_bytes += h->len * sizeof(Slot);
      h->fields = next;
      buffer(h)->capacity = cap;
    }
    if (!csv_text_cell(f, bytes, start, i, quote, doubles, quoted, &h->fields[h->len])) goto oom;
    ++h->len;
    i += quoted;
    if (i == n) break;
    if (p[i] == delimiter && n - i >= width && !memcmp(p + i, sep, width)) {
      i += width;
      continue;
    }
    if (p[i] == '\r') ++i;
    if (i == n || p[i] != '\n') goto fallback;
    ++i;
    break;
  }

  row.ptr = h->fields;
  row.u.len = h->len;
  Slot next = {.kind = INTEGER, .word = (int64_t)i};
  if (stream) {
    // The old cursor may be used again. Only the offset and record
    // number change, so the new reader has the same descriptor and depth.
    Header *reader = allocate_fixed(f, 6);
    if (!reader) goto oom;
    reader->len = 6;
    reader->depth = depth(input);
    reader->desc->name = display_name(input.owner);
    reader->fields[0] = retain(f, source);
    reader->fields[1] = next;
    reader->fields[2] = (Slot){.kind = INTEGER, .word = project(input, 2).word + 1};
    reader->fields[3] = project(input, 3);
    reader->fields[4] = retain(f, project(input, 4));
    reader->fields[5] = retain(f, project(input, 5));
    next = (Slot){.kind = RECORD, .owner = reader, .ptr = reader->fields, .u.len = 6};
  }
  Header *tuple = allocate_fixed(f, stream ? 2 : 3);
  if (!tuple) {
    release(f, &next);
    goto oom;
  }
  tuple->len = stream ? 2 : 3;
  tuple->depth = 1 + (depth(next) > h->depth ? depth(next) : h->depth);
  tuple->desc->name = "";
  tuple->fields[0] = row;
  tuple->fields[1] = next;
  if (!stream) tuple->fields[2] = (Slot){.kind = INTEGER, .word = left};
  Slot result = {.kind = stream ? NICHE_OPT : NICHE_OK, .inner = VARIANT,
                 .owner = tuple, .ptr = tuple->fields, .u.len = tuple->len};
  if (stream) return boxed_result(ctx, f, s, result, 0);
  r[s->dst] = result;
  return 0;
fallback:
  release(f, &row);
  return SIMD_FALLBACK;
oom:
  release(f, &row);
  return report(ctx, s, 7, "allocation failed");
}
#endif
#endif

static U columnar(Context *ctx, Frame *f, const Site *s, U code) {
#if !defined(SHIKI_NO_CSV_READER) && !defined(SHIKI_COMPILER_NUMBERS)
  if (code / 8 == DF_CSV_RECORD || code / 8 == DF_CSV_STREAM)
    return csv_text_record(ctx, f, s, code / 8 == DF_CSV_STREAM);
#endif
  Slot args[4] = {0}, *out = &f->slots[s->dst];
  if (!s->n || s->n > 4) return SIMD_FALLBACK;
  for (U i = 0; i < s->n; ++i) args[i] = f->slots[s->ids[i]];
  int ok = df_kernel(f, out, code / 8, code % 8, args[0], args[1], args[2], args[3]);
  if (getenv("SHIKI_DATA_TRACE"))
    fprintf(stderr, "columnar op=%u lane=%u rows=%zu status=%d\n",
            code / 8, code % 8, args[0].u.len, ok);
  if (ok > 0) return 0;
  release(f, out);
  return ok < 0 ? SIMD_FALLBACK : report(ctx, s, 7, "allocation failed");
}
/* Whole-array forms of the prelude's ordering and traversal functions
   (ADR 0282). `native_codegen/sequence.rs` selects them at function entry
   by name; SIMD_FALLBACK runs the verified Core body instead. */
enum { SEQ_SORTED = 1, SEQ_KEYED, SEQ_REVERSE, SEQ_RANGE, SEQ_KEYS, SEQ_VALUES,
       SEQ_CONCAT, SEQ_JOIN, SEQ_PARSE_F64, SEQ_SPLIT, SEQ_REPLACE,
       SEQ_FFT, SEQ_IFFT, SEQ_RFFT, SEQ_IRFFT, SEQ_SORT_BY, SEQ_PAR_MAP, SEQ_PAR_PARTIALS,
       SEQ_PACK_INT, SEQ_PACK_REAL, SEQ_UNPACK_INT, SEQ_UNPACK_REAL,
       SEQ_IS_MATCH, SEQ_FIND, SEQ_FIND_ALL, SEQ_REPLACE_ALL, SEQ_CRC32 };

typedef struct { uint64_t key, at; } SeqKey;

/* An order-preserving word for Int and F64. As in cmp_f64, -0 precedes +0
   and every NaN is the same key after all numbers. */
static uint64_t seq_key(int64_t word, int real) {
  uint64_t x = (uint64_t)word, sign = UINT64_C(1) << 63;
  if (!real) return x ^ sign;
  if ((x & ~sign) > UINT64_C(0x7ff0000000000000)) return UINT64_MAX;
  return x & sign ? ~x : x | sign;
}

/* The first eight bytes, first byte highest. Equal words need a full
   comparison: the padding is not told apart from a NUL. */
static uint64_t seq_prefix(Slot v) {
  const unsigned char *p = v.ptr;
  uint64_t x = 0;
  for (size_t i = 0; i < 8; ++i) x = x << 8 | (i < v.u.len ? p[i] : 0);
  return x;
}

/* Stable LSD radix sort between two fixed buffers. A digit shared by all
   keys needs no pass, so small ranges take few of them. */
static SeqKey *seq_radix(Counts *counts, SeqKey *src, SeqKey *tmp, size_t n) {
  size_t(*digits)[256] = rt_calloc(counts, 8, sizeof *digits);
  if (!digits) return NULL;
  for (size_t i = 0; i < n; ++i)
    for (unsigned d = 0; d < 8; ++d) ++digits[d][src[i].key >> (8 * d) & 255];
  for (unsigned d = 0; d < 8; ++d) {
    size_t *count = digits[d], sum = 0;
    if (count[src[0].key >> (8 * d) & 255] == n) continue;
    for (unsigned k = 0; k < 256; ++k) {
      size_t next = sum + count[k];
      count[k] = sum;
      sum = next;
    }
    for (size_t i = 0; i < n; ++i) tmp[count[src[i].key >> (8 * d) & 255]++] = src[i];
    SeqKey *swap = src;
    src = tmp;
    tmp = swap;
  }
  free(digits);
  return src;
}

/* Stable bottom-up merge sort of `n` keys between the same two buffers.
   Elements are compared as (earlier, later), like `sort_indices`. Returns
   the sorted buffer, or NULL if a comparison ran out of memory. */
static SeqKey *seq_merge(Counts *counts, Slot xs, SeqKey *src, SeqKey *tmp, size_t n) {
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = step < n - start ? start + step : n;
      size_t end = step < n - mid ? mid + step : n;
      size_t l = start, r = mid, j = start;
      while (l < mid && r < end) {
        int64_t cmp;
        if (!value_compare(counts, logical_field(xs, src[l].at), logical_field(xs, src[r].at), 1, &cmp))
          return NULL;
        tmp[j++] = cmp <= 0 ? src[l++] : src[r++];
      }
      while (l < mid) tmp[j++] = src[l++];
      while (r < end) tmp[j++] = src[r++];
    }
    SeqKey *swap = src;
    src = tmp;
    tmp = swap;
  }
  return src;
}

/* The stable ascending order of `xs`, in `*block`. NULL if out of memory. */
static SeqKey *seq_order(Counts *counts, Slot xs, size_t n, SeqKey **block) {
  if (n > SIZE_MAX / 2 / sizeof(SeqKey)) return NULL;
  SeqKey *src = *block = rt_malloc(counts, 2 * n * sizeof(SeqKey)), *tmp;
  if (!src) return NULL;
  tmp = src + n;
  U kind = logical_field(xs, 0).kind;
  int real = kind == FLOAT64, text = kind == TEXT;
  if (!real && !text && kind != INTEGER) {
    for (size_t i = 0; i < n; ++i) src[i] = (SeqKey){0, i};
    return seq_merge(counts, xs, src, tmp, n);
  }
  int rising = 1;
  for (size_t i = 0; i < n; ++i) {
    Slot v = real && real_storage(xs) ? real_at(xs, i) : array_item(xs, i);
    src[i] = (SeqKey){text ? seq_prefix(v) : seq_key(v.word, real), i};
    if (i && src[i].key < src[i - 1].key) rising = 0;
  }
  if (!rising && n < 64) {
    for (size_t i = 1; i < n; ++i) {
      SeqKey x = src[i];
      size_t j = i;
      for (; j && src[j - 1].key > x.key; --j) src[j] = src[j - 1];
      src[j] = x;
    }
  } else if (!rising) {
    src = seq_radix(counts, src, tmp, n);
    if (!src) return NULL;
    tmp = src == *block ? *block + n : *block;
  }
  for (size_t i = 0; text && i < n;) {
    size_t end = i + 1;
    while (end < n && src[end].key == src[i].key) ++end;
    if (end - i > 1) {
      SeqKey *run = seq_merge(counts, xs, src + i, tmp + i, end - i);
      if (!run) return NULL;
      if (run != src + i) rt_copy(counts, src + i, run, (end - i) * sizeof(SeqKey));
    }
    i = end;
  }
  return src;
}

/* An array of `n` words as packed lanes. */
static int64_t *seq_words(Frame *f, Header **h, size_t n) {
  *h = simd_packed(f, n, sizeof(int64_t), int_lanes);
  return *h ? (int64_t *)(*h)->fields : NULL;
}

#if defined(__GNUC__) || defined(__clang__)
#define SEQ_FETCH(p) __builtin_prefetch(p)
#else
#define SEQ_FETCH(p) ((void)(p))
#endif

/* Share the elements of `xs` in `order`. The reads jump around memory:
   fetch each Slot, and then the header it retains, a few elements ahead. */
static void seq_gather(Frame *f, Slot *out, Slot xs, const SeqKey *order, size_t n) {
  const Slot *from = description(xs.owner)->stride == sizeof(Slot) ? xs.ptr : NULL;
  for (size_t i = 0; i < n; ++i) {
    if (from && n - i > 16) {
      SEQ_FETCH(from + order[i + 16].at);
      SEQ_FETCH(from[order[i + 8].at].owner);
    }
    out[i] = retain(f, logical_field(xs, order[i].at));
  }
}

// A permutation of a compact view owns its embedded references, not the
// source column. Rebuild the depth from the selected rows only.
static Header *seq_rows(Frame *f, Slot xs, const SeqKey *order, size_t n) {
  const Desc *d = xs.owner->desc;
  Header *h = new_elements(f, *d, n);
  if (!h) return NULL;
  for (size_t i = 0; i < n; ++i) {
    size_t from = order ? order[i].at : n - 1 - i;
    void *row = element_at(h, i);
    rt_copy(f->counts, row, (const char *)xs.ptr + from * d->stride, d->stride);
    pin_row(f, d, row);
  }
  h->len = n;
  compact_depth(h);
  return h;
}

// Consume the order workspace on every path, including failed allocation.
static int seq_permute(Frame *f, const Site *s, Slot xs, SeqKey *order, SeqKey *block) {
  size_t n = xs.u.len;
  Header *h = NULL;
  if (n && !order) goto done;
  if (compact(storage(xs.owner))) {
    h = seq_rows(f, xs, order, n);
    free(block);
    if (!h) return -1;
    f->slots[s->dst] = array_view(h);
    return 1;
  }
  if (n && logical_field(xs, 0).kind == INTEGER) {
    int64_t *out = seq_words(f, &h, n);
    if (!out) goto done;
    for (size_t i = 0; i < n; ++i) out[i] = array_item(xs, order[i].at).word;
  } else if (real_storage(xs)) {
    h = simd_packed(f, n, 8, wide_lanes);
    if (!h) goto done;
    for (size_t i = 0; i < n; ++i) put_wide_word(h->fields, i, real_at(xs, order[i].at).word);
  } else {
    h = simd_new(f, n);
    if (!h) goto done;
    seq_gather(f, h->fields, xs, order, n);
    free(block);
    simd_result(f, s, h);
    return 1;
  }
  free(block);
  simd_array(f, s, h, n);
  return 1;
done:
  free(block);
  return -1;
}

static int seq_sort(Frame *f, const Site *s, Slot xs, Slot keys) {
  SeqKey *block = NULL;
  SeqKey *order = xs.u.len ? seq_order(f->counts, keys, xs.u.len, &block) : NULL;
  return seq_permute(f, s, xs, order, block);
}

static int seq_reverse(Frame *f, const Site *s, Slot xs, size_t n) {
  if (compact(storage(xs.owner))) {
    Header *rows = seq_rows(f, xs, NULL, n);
    if (!rows) return -1;
    f->slots[s->dst] = array_view(rows);
    return 1;
  }
  Storage d = simd_layout(xs);
  Header *h = d ? simd_packed(f, n, description(xs.owner)->stride, d) : simd_new(f, n);
  if (!h) return -1;
  if (!d) {
    for (size_t i = 0; i < n; ++i) h->fields[i] = retain(f, logical_field(xs, n - 1 - i));
    simd_result(f, s, h);
    return 1;
  }
  if (description(h)->stride == 1) {
    const uint8_t *from = xs.ptr;
    uint8_t *to = (uint8_t *)h->fields;
    for (size_t i = 0; i < n; ++i) to[i] = from[n - 1 - i];
  } else if (description(h)->stride == sizeof(int64_t) && d == int_lanes) {
    const int64_t *from = xs.ptr;
    int64_t *to = (int64_t *)h->fields;
    for (size_t i = 0; i < n; ++i) to[i] = from[n - 1 - i];
  } else {
    for (size_t i = 0; i < n; ++i) write_real(h, i, real_at(xs, n - 1 - i).word);
  }
  simd_array(f, s, h, n);
  return 1;
}

/* The ordered index of a map version, through the same keys as `sorted`. */
static int seq_index(Counts *counts, Slot root) {
  Table *t = (Table *)root.owner;
  size_t n = t->count;
  if (sorted_buckets(t)) return 1;
  if (n < 64 || n > (SIZE_MAX - sizeof(Order)) / 2 / sizeof(Slot)) return prepare_order(counts, root);
  Order *order = rt_malloc(counts, sizeof(Order) + n * sizeof(Rank));
  Rank *found = rt_malloc(counts, n * sizeof(Rank));
  Slot *keys = rt_malloc(counts, n * sizeof(Slot));
  SeqKey *block = NULL, *sorted = NULL;
  if (order && found && keys) {
    table_ranks(t, found);
    for (size_t i = 0; i < n; ++i) keys[i] = rank_key(t, found[i]);
    Desc desc = describe(sizeof(Slot));
    Header h = {.desc = &desc, .fields = keys, .len = n};
    sorted = seq_order(counts, (Slot){.kind = ARRAY, .owner = &h, .ptr = keys, .u.len = n}, n, &block);
  }
  if (sorted) {
    order->strong = 1;
    for (size_t i = 0; i < n; ++i) order->ranks[i] = found[sorted[i].at];
    publish_order(t, order, n);
  } else {
    free(order);
  }
  free(block);
  free(keys);
  free(found);
  return sorted != NULL;
}

/* The keys or values of a hashed WgTree in key order. The index is shared
   by later traversals of the same version. */
static int seq_tree(Frame *f, const Site *s, Slot root, size_t field) {
  if (!hashed(root) || !root.word) return 0;
  if (!seq_index(f->counts, root)) return -1;
  const Rank *order = tree_order(root);
  size_t n = root.u.len;
  Header *h;
  if (ordered_field(root, order[0], field).kind == INTEGER) {
    int64_t *out = seq_words(f, &h, n);
    if (!out) return -1;
    size_t i = 0;
    for (; i < n; ++i) {
      Slot item = ordered_field(root, order[i], field);
      if (item.kind != INTEGER) break;
      out[i] = item.word;
    }
    if (i == n) {
      simd_array(f, s, h, n);
      return 1;
    }
    // A widened column can contain tracked reals or owned values.
    Slot partial = {.owner = h};
    release(f, &partial);
  }
  h = simd_new(f, n);
  if (!h) return -1;
  for (size_t i = 0; i < n; ++i) h->fields[i] = retain(f, ordered_field(root, order[i], field));
  simd_result(f, s, h);
  return 1;
}

static Storage seq_layout(Slot v) {
  if (v.kind == BYTE_ARRAY) return int_lanes;
  return pair_storage(v) ? complex_lanes : simd_layout(v);
}

/* Append to an initialized prefix. Only the new children contribute to
   this scan, even when the prefix contains deeply nested values. */
static void seq_append(Frame *f, Header *h, size_t at, Slot src) {
  size_t n = src.u.len;
  if (!n) return;
  if (description(h)->stride == sizeof(Slot)) {
    for (size_t i = 0; i < n; ++i) {
      Slot child = retain(f, logical_field(src, i));
      h->fields[at + i] = child;
      U d = depth(child) + 1;
      if (d > h->depth) h->depth = d;
    }
    h->len = at + n;
  } else if (src.kind == BYTE_ARRAY) {
    const unsigned char *bytes = src.ptr;
    for (size_t i = 0; i < n; ++i) write_integer(h, at + i, bytes[i]);
  } else {
    simd_put(f->counts, h, at, src, 0, n);
    return;
  }
  if (f->counts) f->counts->copy_bytes += n * description(h)->stride;
}

/* A binary32 tensor view mixed with wide F64 widens once. Other mixed
   layouts go through logical Slots, including AD values whose inner word
   identifies a tape entry. */
static int seq_concat(Frame *f, const Site *s, Slot a, Slot b) {
  if ((a.kind != ARRAY && a.kind != BYTE_ARRAY) ||
      (b.kind != ARRAY && b.kind != BYTE_ARRAY)) return 0;
  if (!b.u.len || (!a.u.len && b.kind != BYTE_ARRAY)) {
    f->slots[s->dst] = retain(f, b.u.len ? b : a);
    return 1;
  }
  if (b.u.len > SIZE_MAX - a.u.len) return -1;
  size_t n = a.u.len + b.u.len;
  /* Keep a partial line plus the next chunk byte-addressable. Copy only
     the visible ranges, even for overlapping views of the same owner.
     Bound copying to twice the appended length: repeated small appends
     switch to the geometrically growing integer buffer below. */
  if (a.kind == BYTE_ARRAY && b.kind == BYTE_ARRAY && a.u.len <= b.u.len) {
    Header *h = allocate_text(f, n);
    if (!h) return -1;
    if (a.u.len) rt_copy(f->counts, h->fields, a.ptr, a.u.len);
    rt_copy(f->counts, (char *)h->fields + a.u.len, b.ptr, b.u.len);
    if (a.owner && !unique(a.owner)) cow(f->counts, a.u.len);
    f->slots[s->dst] = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
  }
  if (a.u.len && compact(storage(a.owner)) && storage(a.owner) == storage(b.owner) &&
      element_matches(a.owner->desc, array_item(b, 0))) {
    Header *h = a.owner;
    size_t width = h->desc->stride;
    if (n > SIZE_MAX / width) return -1;
    if (h != b.owner && !a.borrowed && unique(h) && a.ptr == h->fields &&
        a.u.len == h->len && h->layout == PAYLOAD_SEPARATE) {
      if (n > buffer(h)->capacity) {
        size_t cap = n + n / 2;
        if (cap < n || cap > SIZE_MAX / width) return -1;
        void *next = rt_realloc(f->counts, h->fields, cap * width);
        if (!next) return -1;
        if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * width;
        h->fields = next;
        buffer(h)->capacity = cap;
      }
      (void)take(&f->slots[s->ids[0]]);
    } else {
      h = new_elements(f, *a.owner->desc, n);
      if (!h) return -1;
      clone_elements(f, h, a, a.u.len, !unique(a.owner));
      h->len = a.u.len;
      compact_depth(h);
    }
    rt_copy(f->counts, element_at(h, a.u.len), b.ptr, b.u.len * width);
    for (size_t i = a.u.len; i < n; ++i) {
      pin_row(f, h->desc, element_at(h, i));
      U k = child_depth(h, i) + 1;
      if (k > h->depth) h->depth = k;
    }
    h->len = n;
    f->slots[s->dst] = array_view(h);
    return 1;
  }
  Storage other = seq_layout(b), d = a.u.len ? seq_layout(a) : other;
  if (d != other)
    d = (d == narrow_lanes && other == wide_lanes) ||
        (d == wide_lanes && other == narrow_lanes) ? wide_lanes : SLOT_STORAGE;
  size_t width = !d ? sizeof(Slot) : d == int_lanes ? sizeof(int64_t) :
                 d == wide_lanes ? sizeof(double) : lane_width(a);
  Header *h = a.owner;
  /* As for push, a Slot view must cover every owned child. Never invalidate
     a borrowed source or a self-extension by reallocating its owner. */
  if (a.kind == ARRAY && h && h != b.owner && !a.borrowed && unique(h) &&
      h->layout == PAYLOAD_SEPARATE && a.ptr == h->fields && description(h)->stride == width &&
      (d ? storage(h) == d : !text_options(a) && a.u.len == h->len)) {
    if (n > buffer(h)->capacity) {
      size_t cap = n + n / 2;
      if (cap < n || cap > SIZE_MAX / width) return -1;
      void *next = rt_realloc(f->counts, h->fields, cap * width);
      if (!next) return -1;
      if (f->counts) f->counts->payload_bytes += (cap - buffer(h)->capacity) * width;
      h->fields = next;
      buffer(h)->capacity = cap;
    }
    (void)take(&f->slots[s->ids[0]]);
  } else {
    h = d ? simd_packed(f, n, width, d) : simd_new(f, n);
    if (!h) return -1;
    if (d == complex_lanes) h->depth = 2;
    if (a.owner && !unique(a.owner)) cow(f->counts, a.u.len * width);
    seq_append(f, h, 0, a);
  }
  seq_append(f, h, a.u.len, b);
  simd_array(f, s, h, n);
  return 1;
}

#if !defined(SHIKI_NO_SPLIT) || !defined(SHIKI_NO_REPLACE)
// Valid UTF-8 needles can start only at scalar boundaries. The empty
// needle visits every boundary, including both ends and the sole one of "".
static size_t seq_match(Slot text, Slot sep, size_t *cursor) {
  const unsigned char *p = text.ptr, *q = sep.ptr;
  size_t i = *cursor, n = text.u.len, m = sep.u.len;
  if (!m) {
    if (i > n) return SIZE_MAX;
    do { ++*cursor; } while (*cursor < n && (p[*cursor] & 0xc0) == 0x80);
    return i;
  }
  while (m <= n - i) {
    const unsigned char *hit = memchr(p + i, *q, n - i - m + 1);
    if (!hit) break;
    i = (size_t)(hit - p);
    if (m == 1 || !memcmp(hit + 1, q + 1, m - 1)) {
      *cursor = i + m;
      return i;
    }
    ++i;
  }
  return SIZE_MAX;
}

static size_t seq_matches(Slot text, Slot sep) {
  if (!sep.u.len) return scalars(text.ptr, text.u.len) + 1;
  size_t cursor = 0, count = 0;
  while (seq_match(text, sep, &cursor) != SIZE_MAX) ++count;
  return count;
}
#endif

#ifndef SHIKI_NO_SPLIT
static int seq_split(Frame *f, const Site *s, Slot text, Slot sep) {
  Desc d;
  if (!element_desc(text, &d)) return 0;
  size_t count = seq_matches(text, sep), cursor = 0, last = 0;
  Header *h = new_elements(f, d, count + 1);
  if (!h) return -1;
  View *parts = (View *)h->fields;
  for (size_t i = 0; i <= count; ++i) {
    size_t end = i == count ? text.u.len : seq_match(text, sep, &cursor);
    Slot v;
    if (!text_part(f, text, last, end, &v)) {
      Slot partial = array_view(h);
      release(f, &partial);
      return -1;
    }
    parts[h->len++] = (View){v.owner, v.ptr, v.u.len};
    last = end + sep.u.len;
  }
  f->slots[s->dst] = array_view(h);
  return 1;
}
#endif

#ifndef SHIKI_NO_REPLACE
static int seq_replace(Frame *f, const Site *s, Slot text, Slot sep, Slot to) {
  enum { SEQ_TEXT_LIMIT = 16777216 };
  size_t count = seq_matches(text, sep), cursor = 0, last = 0;
  size_t kept = text.u.len - count * sep.u.len;
  // Leave the precise (potentially wider than Int) diagnostic to WgFail.
  if (kept > SEQ_TEXT_LIMIT || (count && to.u.len > (SEQ_TEXT_LIMIT - kept) / count)) return 0;
  Slot result;
  if (!count) result = retain(f, text);
  else {
    size_t n = kept + count * to.u.len;
    Header *h = allocate_text(f, n);
    if (!h) return -1;
    char *p = (char *)h->fields;
    for (size_t i = 0; i <= count; ++i) {
      size_t end = i == count ? text.u.len : seq_match(text, sep, &cursor);
      if (end > last) {
        memcpy(p, (const char *)text.ptr + last, end - last);
        p += end - last;
      }
      if (i < count && to.u.len) {
        memcpy(p, to.ptr, to.u.len);
        p += to.u.len;
      }
      last = end + sep.u.len;
    }
    if (f->counts) f->counts->copy_bytes += n;
    result = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
  }
  Header *ok = allocate_fixed(f, 1);
  if (!ok) { release(f, &result); return -1; }
  ok->desc->name = "WgOk";
  ok->fields[0] = result;
  ok->depth = ok->len = 1;
  f->slots[s->dst] = (Slot){.kind = VARIANT, .owner = ok, .ptr = ok->fields, .u.len = 1};
  return 1;
}
#endif

#ifndef SHIKI_NO_JOIN
static int seq_join(Frame *f, const Site *s, Slot xs, Slot sep) {
  if (xs.kind != ARRAY || sep.kind != TEXT) return 0;
  size_t n = xs.u.len, total = 0;
  if (n == 1) {
    f->slots[s->dst] = retain(f, logical_field(xs, 0));
    return 1;
  }
  if (n > 1 && sep.u.len > SIZE_MAX / (n - 1)) return -1;
  if (n) total = (n - 1) * sep.u.len;
  for (size_t i = 0; i < n; ++i) {
    Slot part = array_item(xs, i);
    if (part.kind != TEXT) return 0;
    if (part.u.len > SIZE_MAX - total) return -1;
    total += part.u.len;
  }
  Header *h = allocate_text(f, total);
  if (!h) return -1;
  char *p = (char *)h->fields;
  for (size_t i = 0; i < n; ++i) {
    Slot part = array_item(xs, i);
    if (i && sep.u.len) {
      rt_copy(f->counts, p, sep.ptr, sep.u.len);
      p += sep.u.len;
    }
    if (part.u.len) {
      rt_copy(f->counts, p, part.ptr, part.u.len);
      p += part.u.len;
    }
  }
  f->slots[s->dst] = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = total};
  return 1;
}
#endif

#if !defined(SHIKI_COMPILER_NUMBERS) && !defined(SHIKI_NO_FFT)
// Keep the operation order of complex_radix, including exact quarter
// turns and inverse scaling before (not after) each butterfly.
static void seq_radix2(double *x, size_t n, int inverse) {
  double sign = inverse ? 1.0 : -1.0, scale = inverse ? 0.5 : 1.0;
  for (size_t i = 1, j = 0; i < n; ++i) {
    size_t bit = n / 2;
    while (j >= bit) { j -= bit; bit /= 2; }
    j += bit;
    if (i < j) {
      for (size_t k = 0; k < 2; ++k) {
        double t = x[2*i+k];
        x[2*i+k] = x[2*j+k];
        x[2*j+k] = t;
      }
    }
  }
  for (size_t width = 2; width <= n; width *= 2) {
    for (size_t k = 0; k < width / 2; ++k) {
      double angle = sign * 6.283185307179586 * (double)(k * (n / width)) / (double)n;
      double wr = !k ? 1 : 4*k == width ? 0 : fmCos(angle);
      double wi = !k ? 0 : 4*k == width ? sign : fmSin(angle);
      for (size_t i = 2*k; i < 2*n; i += 2*width) {
        double ar = x[i] * scale, ai = x[i+1] * scale;
        double xr = x[i+width] * scale, xi = x[i+width+1] * scale;
        double br = wr*xr - wi*xi, bi = wr*xi + wi*xr;
        x[i] = ar + br;
        x[i+1] = ai + bi;
        x[i+width] = ar - br;
        x[i+width+1] = ai - bi;
      }
    }
  }
}

// Bluestein convolution. Store the chirp over the consumed input. The
// length guard below bounds the workspace at two 131072-point transforms.
static int seq_bluestein(Counts *counts, double *x, size_t n, int inverse) {
  size_t size = 1;
  while (size < 2*n) size *= 2;
  double *a = rt_calloc(counts, 4*size, sizeof(double));
  if (!a) return 0;
  double *b = a + 2*size, sign = inverse ? 1.0 : -1.0, peak = 0;
  for (size_t i = 0; i < 2*n; ++i) if (fabs(x[i]) > peak) peak = fabs(x[i]);
  double scale = peak == 0 ? 1 : peak;
  for (size_t k = 0; k < n; ++k) {
    size_t i = 2*k;
    double theta = sign * 3.141592653589793 * (double)(k*k % (2*n)) / (double)n;
    double wr = fmCos(theta), wi = fmSin(theta);
    double r = x[i] / scale, im = x[i+1] / scale;
    x[i] = b[i] = wr;
    x[i+1] = wi;
    b[i+1] = -wi;
    a[i] = r*wr - im*wi;
    a[i+1] = r*wi + im*wr;
    if (k) { b[2*size-i] = wr; b[2*size-i+1] = -wi; }
  }
  seq_radix2(a, size, 0);
  seq_radix2(b, size, 0);
  for (size_t i = 0; i < 2*size; i += 2) {
    double r = a[i]*b[i] - a[i+1]*b[i+1];
    a[i+1] = a[i]*b[i+1] + a[i+1]*b[i];
    a[i] = r;
  }
  seq_radix2(a, size, 1);
  double divisor = inverse ? (double)n : 1;
  for (size_t i = 0; i < 2*n; i += 2) {
    double r = x[i]*a[i] - x[i+1]*a[i+1];
    x[i+1] = (x[i]*a[i+1] + x[i+1]*a[i]) / divisor * scale;
    x[i] = r / divisor * scale;
  }
  if (peak == 0) for (size_t i = 0; i < 2*n; ++i) x[i] += 0.0;
  free(a);
  return 1;
}

// Invalid shapes, non-finite values and tape-backed data retain the
// portable body's diagnostics and derivatives. No partial output escapes.
static int seq_fft(Frame *f, const Site *s, Slot xs, U op) {
  int real = op == SEQ_RFFT, restore = op == SEQ_IRFFT;
  if (f->chunk->tape || xs.kind != ARRAY || s->n != (real || restore ? 2u : 1u)) return 0;
  size_t n = restore ? (size_t)f->slots[s->ids[1]].word : xs.u.len;
  if (!n || n > 65536 || (restore && xs.u.len != n/2 + 1)) return 0;
  int half = real && f->slots[s->ids[1]].word;
  double *x = rt_malloc(f->counts, 2*n*sizeof(double));
  if (!x) return -1;
  int ok = 0;
  for (size_t i = 0; i < xs.u.len; ++i) {
    Slot z = logical_field(xs, i);
    if (!real && (z.kind != VARIANT || z.u.len != 2)) goto done;
    x[2*i] = ad_float(real ? z : logical_field(z, 0));
    x[2*i+1] = real ? 0 : ad_float(logical_field(z, 1));
    if (!isfinite(x[2*i]) || !isfinite(x[2*i+1])) goto done;
  }
  for (size_t i = xs.u.len; i < n; ++i) {
    x[2*i] = x[2*(n-i)];
    x[2*i+1] = -x[2*(n-i)+1];
  }
  int inverse = restore || op == SEQ_IFFT;
  if (!(n & (n-1))) seq_radix2(x, n, inverse);
  else if (!seq_bluestein(f->counts, x, n, inverse)) { ok = -1; goto done; }
  for (size_t i = 0; i < 2*n; ++i) if (!isfinite(x[i])) goto done;
  if (half) {
    x[1] = 0;
    if (!(n & 1)) x[n+1] = 0;
    n = n/2 + 1;
  }
  Header *h = simd_packed(f, n, restore ? 8 : sizeof(ComplexPair),
                          restore ? wide_lanes : complex_lanes);
  if (!h) { ok = -1; goto done; }
  if (restore) {
    for (size_t i = 0; i < n; ++i) put_wide_word(h->fields, i, simd_bits(x[2*i]));
  } else {
    h->depth = 2;
    for (size_t i = 0; i < n; ++i)
      ((ComplexPair *)h->fields)[i] = (ComplexPair){simd_bits(x[2*i]), simd_bits(x[2*i+1])};
  }
  f->slots[s->dst] = (Slot){.kind = NICHE_OK, .inner = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  ok = 1;
done:
  free(x);
  return ok;
}
#endif

/* Packed complex and binary32 lanes keep their own storage rules. */
static int seq_covers(Slot v) {
  return v.kind == ARRAY && v.owner && !pair_storage(v) && storage(v.owner) != f32_lanes;
}

#if !defined(SHIKI_NO_SORT_BY) || !defined(SHIKI_NO_PAR_CALLBACK)
// The caller pins the closure and source for the whole invocation. A
// non-leaf callback can still request owned arguments in shiki_rt_frame.
// Reserve two borrowed arguments after the result, never in the source.
typedef U (*SeqCallback)(Context *, Frame *, const Site *, int64_t *, Counts *);
typedef struct {
  int64_t imm;
  Span span;
  U dst, n, ids[3];
  unsigned char moves[4];
} SeqCall;

static U seq_callback(Context *ctx, Frame *f, const Site *s, Slot xs, U op) {
  if (s->n != 2 || s->dst >= f->n || f->n - s->dst < 3 || f->slots[s->ids[1]].kind != CLOSURE)
    return SIMD_FALLBACK;
  Slot *r = f->slots + s->dst;
  SeqCallback callback;
  memcpy(&callback, &r->word, sizeof callback);
  r->word = 0;
  if (!callback || !seq_covers(xs)) return SIMD_FALLBACK;
  SeqCall call = {0, s->span, s->dst, 3, {s->ids[1], s->dst+1, s->dst+2}, {2, 2, 2, 0}};
  size_t n = xs.u.len;
  if (op == SEQ_SORT_BY) {
#ifdef SHIKI_NO_SORT_BY
    return SIMD_FALLBACK;
#else
    if (n < 2) { *r = retain(f, xs); return 0; }
    if (n > SIZE_MAX / 2 / sizeof(SeqKey)) goto oom;
    SeqKey *block = rt_malloc(f->counts, 2*n*sizeof(SeqKey));
    if (!block) goto oom;
    SeqKey *src = block, *tmp = block + n;
    // See native_codegen/sequence.rs. A zero limit requires polling at
    // every logical entry. Complementing keys reverses order, not ties.
    uint64_t spec = ctx->depth < ctx->limit ? (uint64_t)r[1].word : 0;
    size_t column = (uint32_t)spec;
    int descending = (spec >> 32) & 1, checked = (spec >> 33) & 1, text = (spec >> 34) & 1;
    if (column && !text) {
      uint64_t lo = UINT64_MAX, hi = 0;
      for (size_t i = 0; i < n; ++i) {
        Slot item = logical_field(xs, i);
        Slot value = column == 1 ? item : logical_field(item, column - 2);
        uint64_t key = seq_key(value.word, 0);
        src[i] = (SeqKey){descending ? ~key : key, i};
        if (key < lo) lo = key;
        if (key > hi) hi = key;
      }
      if (!checked || hi - lo <= INT64_MAX) {
        SeqKey *order = seq_radix(f->counts, src, tmp, n);
        if (seq_permute(f, s, xs, order, block) < 0) goto oom;
        return 0;
      }
    }
    for (size_t i = 0; i < n; ++i) src[i].at = i;
    // Match sort_between's comparison order and left-biased ties. A
    // failed callback has already reported its own trap and source span.
    for (size_t step = 1; step < n; step *= 2) {
      for (size_t start = 0; start < n; start += 2*step) {
        size_t mid = step < n-start ? start+step : n;
        size_t end = step < n-mid ? mid+step : n;
        size_t l = start, j = mid, k = start;
        while (l < mid && j < end) {
          r[1] = borrow_slot(logical_field(xs, src[l].at));
          r[2] = borrow_slot(logical_field(xs, src[j].at));
          if (text) {
            Slot a = r[1], b = r[2];
            if (column != 1) {
              a = logical_field(a, column - 2);
              b = logical_field(b, column - 2);
            }
            if (!value_compare(f->counts, a, b, 1, &r->word)) { free(block); goto oom; }
            if (descending) r->word = -r->word;
          } else {
            U status = callback(ctx, f, (const Site *)&call, NULL, f->counts);
            if (status) { free(block); return status; }
          }
          tmp[k++].at = r->word <= 0 ? src[l++].at : src[j++].at;
        }
        while (l < mid) tmp[k++].at = src[l++].at;
        while (j < end) tmp[k++].at = src[j++].at;
      }
      SeqKey *swap = src; src = tmp; tmp = swap;
    }
    if (seq_permute(f, s, xs, src, block) < 0) goto oom;
    return 0;
#endif
  }

#ifdef SHIKI_NO_PAR_CALLBACK
  return SIMD_FALLBACK;
#else
  // The parallel scheduler already partitions reductions at multiples of
  // 256. Emit exactly one left fold per leaf, leaving the upper tree alone.
  Storage d = storage(xs.owner);
  if (d != int_lanes && d != wide_lanes) return SIMD_FALLBACK;
  int map = op == SEQ_PAR_MAP;
  size_t count = map ? n : (n + 255) / 256;
  Header *h = simd_packed(f, count, 8, d);
  if (!h) goto oom;
  if (map) {
    call.n = 2;
    // Move flags immediately follow the last id, even for unary calls.
    memset(&call.ids[2], 2, sizeof(U));
  }
  r[1].kind = r[2].kind = d == int_lanes ? INTEGER : FLOAT64;
  const char *input = xs.ptr;
  for (size_t i = 0; i < count; ++i) {
    U status = 0;
    if (map) {
      memcpy(&r[1].word, input + 8*i, 8);
      status = callback(ctx, f, (const Site *)&call, NULL, f->counts);
    } else {
      size_t first = i*256, end = n-first < 256 ? n : first+256;
      memcpy(&r->word, input + 8*first, 8);
      for (size_t j = first+1; j < end; ++j) {
        r[1].word = r->word;
        memcpy(&r[2].word, input + 8*j, 8);
        status = callback(ctx, f, (const Site *)&call, NULL, f->counts);
        if (status) break;
      }
    }
    if (status) {
      Slot partial = {.owner = h};
      release(f, &partial);
      return status;
    }
    if (d == int_lanes) write_integer(h, i, r->word);
    else put_wide_word(h->fields, i, r->word);
  }
  simd_array(f, s, h, count);
  return 0;
#endif
oom:
  return report(ctx, s, 7, "allocation failed");
}
#endif

#ifndef SHIKI_NO_CRC32
// IEEE 802.3, reflected polynomial 0xedb88320. ARM crc32b implements
// this polynomial (unlike x86 CRC32, which implements Castagnoli).
#if defined(__ARM_FEATURE_CRC32)
#include <arm_acle.h>
#else
static const uint32_t crc32_table[256] = {
  0x00000000, 0x77073096, 0xee0e612c, 0x990951ba, 0x076dc419, 0x706af48f, 0xe963a535, 0x9e6495a3,
  0x0edb8832, 0x79dcb8a4, 0xe0d5e91e, 0x97d2d988, 0x09b64c2b, 0x7eb17cbd, 0xe7b82d07, 0x90bf1d91,
  0x1db71064, 0x6ab020f2, 0xf3b97148, 0x84be41de, 0x1adad47d, 0x6ddde4eb, 0xf4d4b551, 0x83d385c7,
  0x136c9856, 0x646ba8c0, 0xfd62f97a, 0x8a65c9ec, 0x14015c4f, 0x63066cd9, 0xfa0f3d63, 0x8d080df5,
  0x3b6e20c8, 0x4c69105e, 0xd56041e4, 0xa2677172, 0x3c03e4d1, 0x4b04d447, 0xd20d85fd, 0xa50ab56b,
  0x35b5a8fa, 0x42b2986c, 0xdbbbc9d6, 0xacbcf940, 0x32d86ce3, 0x45df5c75, 0xdcd60dcf, 0xabd13d59,
  0x26d930ac, 0x51de003a, 0xc8d75180, 0xbfd06116, 0x21b4f4b5, 0x56b3c423, 0xcfba9599, 0xb8bda50f,
  0x2802b89e, 0x5f058808, 0xc60cd9b2, 0xb10be924, 0x2f6f7c87, 0x58684c11, 0xc1611dab, 0xb6662d3d,
  0x76dc4190, 0x01db7106, 0x98d220bc, 0xefd5102a, 0x71b18589, 0x06b6b51f, 0x9fbfe4a5, 0xe8b8d433,
  0x7807c9a2, 0x0f00f934, 0x9609a88e, 0xe10e9818, 0x7f6a0dbb, 0x086d3d2d, 0x91646c97, 0xe6635c01,
  0x6b6b51f4, 0x1c6c6162, 0x856530d8, 0xf262004e, 0x6c0695ed, 0x1b01a57b, 0x8208f4c1, 0xf50fc457,
  0x65b0d9c6, 0x12b7e950, 0x8bbeb8ea, 0xfcb9887c, 0x62dd1ddf, 0x15da2d49, 0x8cd37cf3, 0xfbd44c65,
  0x4db26158, 0x3ab551ce, 0xa3bc0074, 0xd4bb30e2, 0x4adfa541, 0x3dd895d7, 0xa4d1c46d, 0xd3d6f4fb,
  0x4369e96a, 0x346ed9fc, 0xad678846, 0xda60b8d0, 0x44042d73, 0x33031de5, 0xaa0a4c5f, 0xdd0d7cc9,
  0x5005713c, 0x270241aa, 0xbe0b1010, 0xc90c2086, 0x5768b525, 0x206f85b3, 0xb966d409, 0xce61e49f,
  0x5edef90e, 0x29d9c998, 0xb0d09822, 0xc7d7a8b4, 0x59b33d17, 0x2eb40d81, 0xb7bd5c3b, 0xc0ba6cad,
  0xedb88320, 0x9abfb3b6, 0x03b6e20c, 0x74b1d29a, 0xead54739, 0x9dd277af, 0x04db2615, 0x73dc1683,
  0xe3630b12, 0x94643b84, 0x0d6d6a3e, 0x7a6a5aa8, 0xe40ecf0b, 0x9309ff9d, 0x0a00ae27, 0x7d079eb1,
  0xf00f9344, 0x8708a3d2, 0x1e01f268, 0x6906c2fe, 0xf762575d, 0x806567cb, 0x196c3671, 0x6e6b06e7,
  0xfed41b76, 0x89d32be0, 0x10da7a5a, 0x67dd4acc, 0xf9b9df6f, 0x8ebeeff9, 0x17b7be43, 0x60b08ed5,
  0xd6d6a3e8, 0xa1d1937e, 0x38d8c2c4, 0x4fdff252, 0xd1bb67f1, 0xa6bc5767, 0x3fb506dd, 0x48b2364b,
  0xd80d2bda, 0xaf0a1b4c, 0x36034af6, 0x41047a60, 0xdf60efc3, 0xa867df55, 0x316e8eef, 0x4669be79,
  0xcb61b38c, 0xbc66831a, 0x256fd2a0, 0x5268e236, 0xcc0c7795, 0xbb0b4703, 0x220216b9, 0x5505262f,
  0xc5ba3bbe, 0xb2bd0b28, 0x2bb45a92, 0x5cb36a04, 0xc2d7ffa7, 0xb5d0cf31, 0x2cd99e8b, 0x5bdeae1d,
  0x9b64c2b0, 0xec63f226, 0x756aa39c, 0x026d930a, 0x9c0906a9, 0xeb0e363f, 0x72076785, 0x05005713,
  0x95bf4a82, 0xe2b87a14, 0x7bb12bae, 0x0cb61b38, 0x92d28e9b, 0xe5d5be0d, 0x7cdcefb7, 0x0bdbdf21,
  0x86d3d2d4, 0xf1d4e242, 0x68ddb3f8, 0x1fda836e, 0x81be16cd, 0xf6b9265b, 0x6fb077e1, 0x18b74777,
  0x88085ae6, 0xff0f6a70, 0x66063bca, 0x11010b5c, 0x8f659eff, 0xf862ae69, 0x616bffd3, 0x166ccf45,
  0xa00ae278, 0xd70dd2ee, 0x4e048354, 0x3903b3c2, 0xa7672661, 0xd06016f7, 0x4969474d, 0x3e6e77db,
  0xaed16a4a, 0xd9d65adc, 0x40df0b66, 0x37d83bf0, 0xa9bcae53, 0xdebb9ec5, 0x47b2cf7f, 0x30b5ffe9,
  0xbdbdf21c, 0xcabac28a, 0x53b39330, 0x24b4a3a6, 0xbad03605, 0xcdd70693, 0x54de5729, 0x23d967bf,
  0xb3667a2e, 0xc4614ab8, 0x5d681b02, 0x2a6f2b94, 0xb40bbe37, 0xc30c8ea1, 0x5a05df1b, 0x2d02ef8d,
};
#endif
static Slot seq_crc32(Slot bytes) {
  const char *error = "byte limit exceeded";
  if (bytes.u.len <= 16777216) {
    uint32_t crc = UINT32_MAX;
    error = "byte outside 0..255";
    const int64_t *words = bytes.kind == ARRAY && bytes.owner &&
        storage(bytes.owner) == int_lanes ? bytes.ptr : NULL;
    size_t i = 0;
#if defined(__ARM_FEATURE_CRC32) && defined(__aarch64__) && defined(__AARCH64EL__)
    if (bytes.kind == BYTE_ARRAY) {
      const unsigned char *src = bytes.ptr;
      for (; bytes.u.len - i >= 8; i += 8) {
        uint64_t block;
        memcpy(&block, src + i, sizeof block);
        crc = __crc32d(crc, block);
      }
    } else if (words) {
      // Validate all high bits before narrowing a group of Int lanes.
      for (; bytes.u.len - i >= 8; i += 8) {
        uint64_t check = 0, block = 0;
        for (unsigned j = 0; j < 8; ++j) {
          uint64_t value = (uint64_t)words[i + j];
          check |= value;
          block |= value << (8 * j);
        }
        if (check > 255) goto invalid;
        crc = __crc32d(crc, block);
      }
    }
#endif
    for (; i < bytes.u.len; ++i) {
      uint64_t b = (uint64_t)(words ? words[i] : array_item(bytes, i).word);
      if (b > 255) goto invalid;
#if defined(__ARM_FEATURE_CRC32)
      crc = __crc32b(crc, (uint8_t)b);
#else
      crc = (crc >> 8) ^ crc32_table[(uint8_t)(crc ^ b)];
#endif
    }
    return (Slot){.kind = INLINE, .inner = INTEGER, .ptr = "Ok", .u.len = (size_t)~crc};
  }
invalid:
  return (Slot){.kind = NICHE_ERR, .word = 1, .inner = TEXT, .ptr = error, .u.len = strlen(error)};
}
#endif

#ifdef SHIKI_REGEX_NATIVE
// Only AOT objects using std.regex and a matching provider archive include
// this entry. No pointers into the reply may survive shiki_provider_v1_free.
static U seq_regex(Context *ctx, Frame *f, const Site *s, U op) {
#ifdef SHIKI_STREAMS
  typedef ShikiProviderInput Input;
#else
  typedef struct { const void *data; size_t len; } Input;
#endif
  extern U shiki_regex_native(const Input *, size_t, ProviderBuffer *);
  static const char *const names[] = {"is_match", "find", "find_all", "replace_all"};
  const char *name = names[op - SEQ_IS_MATCH];
  if (s->n != (op == SEQ_REPLACE_ALL ? 3u : 2u)) return SIMD_FALLBACK;
  Input args[4] = {{(const void *)name, strlen(name)}};
  for (U i = 0; i < s->n; ++i) {
    Slot v = f->slots[s->ids[i]];
    if (v.kind != TEXT) return SIMD_FALLBACK;
    args[i + 1] = (Input){v.ptr, v.u.len};
  }
  ProviderBuffer reply = {0};
  // Let the original facade retrieve exact diagnostics on the cold path.
  if (shiki_regex_native(args, s->n + 1, &reply)) return SIMD_FALLBACK;
  Slot text = f->slots[s->ids[1]], result = {0};
  U status = 0;
  if (op == SEQ_IS_MATCH) {
    result = (Slot){.kind = INLINE, .inner = BOOLEAN, .ptr = "Ok", .u.len = (size_t)reply.data[0]};
  } else if (op == SEQ_REPLACE_ALL) {
    Slot raw = {.kind = TEXT, .ptr = reply.data, .u.len = reply.len};
    if (!copy_text_part(f, raw, &result)) goto oom;
    result.inner = TEXT;
    result.kind = NICHE_OK;
  } else {
    // Native-endian u32 pairs from pattern.rs, already on UTF-8 boundaries.
    size_t count = reply.len / 8;
    Header *h = NULL;
    if (op == SEQ_FIND_ALL) {
      Desc d;
      if (!element_desc(text, &d)) { status = SIMD_FALLBACK; goto done; }
      h = new_elements(f, d, count);
      if (!h) goto oom;
    } else {
      result.kind = NICHE_OPT;
    }
    for (size_t i = 0; i < count; ++i) {
      uint32_t span[2];
      memcpy(span, reply.data + 8*i, 8);
      Slot part;
      if (!text_part(f, text, span[0], span[1], &part)) {
        if (h) { Slot partial = array_view(h); release(f, &partial); }
        goto oom;
      }
      if (h) {
        ((View *)h->fields)[h->len++] = (View){part.owner, part.ptr, part.u.len};
      } else {
        result = part;
        result.kind = NICHE_OPT;
        result.inner = TEXT;
      }
    }
    if (!h) {
      // Nested Option payloads require a boxed outer Result.
      status = boxed_result(ctx, f, s, result, 0);
      goto done;
    }
    result = array_view(h);
    result.inner = ARRAY;
    result.kind = NICHE_OK;
  }
  f->slots[s->dst] = result;
  goto done;
oom:
  status = report(ctx, s, 7, "allocation failed");
done:
  shiki_provider_v1_free(&reply);
  return status;
}
#endif

static U sequence(Context *ctx, Frame *f, const Site *s, U op) {
  if (!s->n) return SIMD_FALLBACK;
  Slot a = f->slots[s->ids[0]];
  size_t n;
  int ok = 0;
#ifndef SHIKI_NO_CRC32
  if (op == SEQ_CRC32 && s->n == 1 && (a.kind == ARRAY || a.kind == BYTE_ARRAY)) {
    f->slots[s->dst] = seq_crc32(a);
    return 0;
  }
#endif
#ifdef SHIKI_PROVIDERS
#ifdef SHIKI_REGEX_NATIVE
  if (op >= SEQ_IS_MATCH && op <= SEQ_REPLACE_ALL) return seq_regex(ctx, f, s, op);
#endif
  // The wire is always little endian. Read logical lanes (including
  // sliced and narrow arrays), never the representation of a Slot.
  if (op == SEQ_PACK_INT || op == SEQ_PACK_REAL) {
    if (s->n != 2 || a.kind != RECORD || a.u.len != 2 || f->chunk->tape) return SIMD_FALLBACK;
    Slot raw = project(a, 0), used = project(a, 1), values = f->slots[s->ids[1]];
    if (raw.kind != OCTETS || (uint64_t)used.word > raw.u.len ||
        (values.kind != ARRAY && values.kind != BYTE_ARRAY) ||
        values.u.len > INT32_MAX / 8) return SIMD_FALLBACK;
    size_t bytes = values.u.len * 8;
    if ((uint64_t)used.word > INT32_MAX - bytes) return SIMD_FALLBACK;
    if (!bytes) {
      f->slots[s->dst] = retain(f, a);
      return 0;
    }
    size_t total = (size_t)used.word + bytes;
    Header *buf = allocate_fixed(f, 2);
    if (!buf) return report(ctx, s, 7, "allocation failed");
    Slot result = {.kind = RECORD, .owner = buf, .ptr = buf->fields, .u.len = 2};
    // Leave room for trailing metadata after a large field.
    size_t cap = total <= INT32_MAX - 64 ? total + 64 : total;
    Header *h = reserve_octets(f, raw, (size_t)used.word, total, cap, &buf->fields[0]);
    if (!h) {
      release(f, &result);
      return report(ctx, s, 7, "allocation failed");
    }
    unsigned char *dst = (unsigned char *)h->fields + used.word;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    if (values.kind == ARRAY && (storage(values.owner) == int_lanes ||
                                storage(values.owner) == wide_lanes)) {
      rt_copy(f->counts, dst, values.ptr, bytes);
    } else
#endif
    for (size_t i = 0; i < values.u.len; ++i) {
      Slot value = op == SEQ_PACK_REAL && real_storage(values) ? real_at(values, i) : array_item(values, i);
      uint64_t v = (uint64_t)value.word;
      for (unsigned j = 0; j < 8; ++j) *dst++ = (unsigned char)(v >> (8 * j));
    }
    buf->len = 2;
    buf->depth = depth(a);
    buf->desc->name = display_name(a.owner);
    buf->fields[0].u.len = total;
    buf->fields[1] = (Slot){.kind = INTEGER, .word = (int64_t)total};
    f->slots[s->dst] = result;
    return 0;
  }
  if (op == SEQ_UNPACK_INT || op == SEQ_UNPACK_REAL) {
    if (s->n != 3 || a.kind != RECORD || a.u.len != 1 || f->chunk->tape) return SIMD_FALLBACK;
    a = project(a, 0);
    if (a.kind != OCTETS) return SIMD_FALLBACK;
    uint64_t start = (uint64_t)f->slots[s->ids[1]].word;
    uint64_t end = (uint64_t)f->slots[s->ids[2]].word;
    if (end > a.u.len || start >= end || (end - start) % 8) return SIMD_FALLBACK;
    n = (end - start) / 8;
    Header *h = simd_packed(f, n, 8, op == SEQ_UNPACK_REAL ? wide_lanes : int_lanes);
    if (!h) return report(ctx, s, 7, "allocation failed");
    const unsigned char *src = (const unsigned char *)a.ptr + start;
    for (size_t i = 0; i < n; ++i) {
      uint64_t bits = 0;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
      memcpy(&bits, src, sizeof bits);
      src += sizeof bits;
#else
      for (unsigned j = 0; j < 8; ++j) bits |= (uint64_t)*src++ << (8 * j);
#endif
      if (op == SEQ_UNPACK_REAL) put_wide_word(h->fields, i, (int64_t)bits);
      else ((int64_t *)h->fields)[i] = (int64_t)bits;
    }
    simd_array(f, s, h, n);
    return 0;
  }
#endif
  if (op == SEQ_PARSE_F64 && a.kind == TEXT) {
#ifdef SHIKI_COMPILER_NUMBERS
    // The bootstrap host owns numeric conversions. Use its portable hooks.
    return SIMD_FALLBACK;
#else
    double v;
    int some = parse_f64(f->counts, a.ptr, a.u.len, &v) && isfinite(v);
    f->slots[s->dst] = some
      ? (Slot){.kind = INLINE, .word = 1, .ptr = "Some", .inner = FLOAT64,
               .u.len = (size_t)fmBits(v)}
      : (Slot){.kind = TAG, .ptr = "None"};
    return 0;
#endif
  }
#if !defined(SHIKI_NO_SORT_BY) || !defined(SHIKI_NO_PAR_CALLBACK)
  if (op >= SEQ_SORT_BY && op <= SEQ_PAR_PARTIALS) return seq_callback(ctx, f, s, a, op);
#endif
  if (op >= SEQ_FFT && op <= SEQ_IRFFT) {
#if !defined(SHIKI_COMPILER_NUMBERS) && !defined(SHIKI_NO_FFT)
    ok = seq_fft(f, s, a, op);
#endif
#ifndef SHIKI_NO_SPLIT
  } else if (op == SEQ_SPLIT && s->n == 2 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]];
    if (sep.kind == TEXT) ok = seq_split(f, s, a, sep);
#endif
#ifndef SHIKI_NO_REPLACE
  } else if (op == SEQ_REPLACE && s->n == 3 && a.kind == TEXT) {
    Slot sep = f->slots[s->ids[1]], to = f->slots[s->ids[2]];
    if (sep.kind == TEXT && to.kind == TEXT) ok = seq_replace(f, s, a, sep, to);
#endif
#ifndef SHIKI_NO_JOIN
  } else if (op == SEQ_JOIN && s->n == 2) {
    ok = seq_join(f, s, a, f->slots[s->ids[1]]);
#endif
  } else if (op == SEQ_CONCAT && s->n == 2) {
    ok = seq_concat(f, s, a, f->slots[s->ids[1]]);
  } else if (op == SEQ_RANGE) {
    int64_t lo = a.word, hi = s->n > 1 ? f->slots[s->ids[1]].word : lo;
    uint64_t count = lo < hi ? (uint64_t)hi - (uint64_t)lo : 0;
    if (count > (UINT64_C(1) << 32)) return SIMD_FALLBACK;
    n = (size_t)count;
    Header *h;
    int64_t *out = seq_words(f, &h, n);
    ok = out ? 1 : -1;
    for (size_t i = 0; out && i < n; ++i) out[i] = lo + (int64_t)i;
    if (out) simd_array(f, s, h, n);
  } else if (op == SEQ_KEYS || op == SEQ_VALUES) {
    ok = seq_tree(f, s, a, op == SEQ_VALUES);
  } else if ((op == SEQ_SORTED || op == SEQ_KEYED || op == SEQ_REVERSE) && seq_covers(a)) {
    Slot keys = op == SEQ_KEYED ? f->slots[s->ids[1]] : a;
    if (op == SEQ_REVERSE) ok = seq_reverse(f, s, a, a.u.len);
    else if (seq_covers(keys) && keys.u.len == a.u.len) ok = seq_sort(f, s, a, keys);
  }
  if (ok > 0) return 0;
  return ok < 0 ? report(ctx, s, 7, "allocation failed") : SIMD_FALLBACK;
}
#if defined(__GNUC__) && !defined(__clang__) && defined(NDEBUG)
#pragma GCC pop_options
#endif
// ADR 0275. Compiled once per runtime version and host by the C driver.
#include <stdint.h>
#include <time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
// winnt.h typedefs BOOLEAN, also a slot tag.
#define BOOLEAN WinBoolean
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#undef BOOLEAN
#undef TEXT
#include <io.h>
#include <fcntl.h>
#define terminal() _isatty(2)
#else
#include <unistd.h>
#define terminal() isatty(2)
#endif

typedef struct {
    Span span;
    U line, column, end_line, end_column;
    U path, json_path, name, json_name;
} Location;
extern const struct {
    U version, slots, frames, sites;
    Location rows[];
} shiki_program_frames;

extern U shiki_program_main(Context *, int64_t *);

#define table shiki_program_frames
#ifdef SHIKI_PARALLEL
#ifdef _MSC_VER
#define SHIKI_TLS __declspec(thread)
#else
#define SHIKI_TLS __thread
#endif
#ifdef SHIKI_TASKS
// The cancellation request of the task this thread runs, and whether the
// task consumed it.
static SHIKI_TLS U *task_cancel;
static SHIKI_TLS int task_stopped;
// Set while a resumed task walks back to the operation it waits for. Its
// coroutines have not entered the scopes of that operation again, so a
// request stays pending until shiki_rt_task performs it.
static SHIKI_TLS int task_resuming;
static void task_finish(Counts *);
// The task unwinds: what it waited for is gone before its cleanups run.
static void task_interrupted(void);
#ifdef _WIN32
#define LOCK SRWLOCK
#define LOCK_INIT SRWLOCK_INIT
#define lock(l) AcquireSRWLockExclusive(l)
#define unlock(l) ReleaseSRWLockExclusive(l)
#else
#include <pthread.h>
#define LOCK pthread_mutex_t
#define LOCK_INIT PTHREAD_MUTEX_INITIALIZER
#define lock(l) pthread_mutex_lock(l)
#define unlock(l) pthread_mutex_unlock(l)
#endif
#ifdef _MSC_VER
#define consume(p) _InterlockedExchange((volatile long *)(p), 0)
#else
#define consume(p) (__atomic_load_n(p, __ATOMIC_RELAXED) && __atomic_exchange_n(p, 0, __ATOMIC_ACQUIRE))
#endif
#endif
#else
#define SHIKI_TLS
#endif
// Array workers read the request of the task that started them (#614). This
// runs on every loop edge, so it must not write to the shared flag.
#if defined(SHIKI_TASKS) && defined(_MSC_VER)
#define requested(p) ReadNoFence((const volatile LONG *)(p))
#elif defined(SHIKI_TASKS)
#define requested(p) __atomic_load_n(p, __ATOMIC_RELAXED)
#else
#define requested(p) (*(const volatile U *)(p))
#endif
static SHIKI_TLS U callers[DEPTH], ticks;
static U timeout_ms, entry;
static clock_t started;
U shiki_rt_poll(Context *);
#define NO_FRAME UINT32_MAX // a poll that enters no function
static int json, trace, full;
static SHIKI_TLS int failed;
static const char *str(U offset) { return (const char *)&table + offset; }

static void put_json_str(const char *s, size_t n) {
    fputc('"', stderr);
    for (size_t i = 0; i < n; ++i) {
        unsigned char c = (unsigned char)s[i];
        switch (c) {
        case '"': fputs("\\\"", stderr); break;
        case '\\': fputs("\\\\", stderr); break;
        case '\b': fputs("\\b", stderr); break;
        case '\f': fputs("\\f", stderr); break;
        case '\n': fputs("\\n", stderr); break;
        case '\r': fputs("\\r", stderr); break;
        case '\t': fputs("\\t", stderr); break;
        default:
            if (c < 0x20) fprintf(stderr, "\\u%04x", (unsigned)c);
            else fputc(c, stderr);
        }
    }
    fputc('"', stderr);
}

static const char *diagnostic_code(U trap_code) {
    switch (trap_code) {
    case 1: return "SHK-R001"; // Overflow
    case 2: return "SHK-R002"; // DivideByZero
    case 3: return "SHK-R007"; // Bounds
    case 4: case 5: return "SHK-R005"; // ValueDepth, CallDepth
    case 6: return "SHK-R009"; // Cancelled
    case 8: return "SHK-R006"; // Host
    case 9: return "SHK-R003"; // Explicit
    case 11: return "SHK-E001"; // Unhandled user operation
    case 10: return "SHK-R004"; // Contract
    default: return "SHK-B002"; // Allocation (7), unknown
    }
}

// Keep the first diagnostic across cleanup calls. Their own call sites can
// overwrite callers[], and a bounds message lives only for the duration of trap.
typedef struct {
    U count, frames[LIMIT];
    char code[16];
    const Location *loc;
    char *message;
    size_t len;
} Pending;
static SHIKI_TLS Pending pending;

// How to grant an operation that the policy denied. The CLI appends the same
// text to a diagnostic (permission_hint in crates/shiki-cli/src/main.rs).
static const char *permission_hint(const char *msg, size_t len) {
    static const char DENIED[] = "permission denied: ";
    static const struct { const char *family, *hint; } HINTS[] = {
        {"Fs", "; pass --policy FILE with files.root and files.allow"},
        {"FileLines", "; pass --policy FILE with files.root and files.allow"},
        {"CsvRecords", "; pass --policy FILE with files.root and files.allow"},
        {"Hdf5", "; pass --policy FILE with files.root and files.allow"},
        {"Image", "; pass --policy FILE with files.root and files.allow"},
        {"Env", "; pass --policy FILE with environment"},
        {"Process", "; pass --policy FILE with processes"},
        {"Http", "; pass --policy FILE with network"},
        {"Tcp", "; pass --policy FILE with network"},
        {"Udp", "; pass --policy FILE with network"},
        {"Dns", "; pass --policy FILE with network"},
        {"HTTP", "; pass --policy FILE with network"},
        {"TLS", "; pass --policy FILE with network"},
        {"WebSocket", "; pass --policy FILE with network"},
        {"Http3", "; pass --policy FILE with network"},
    };
    const size_t skip = sizeof DENIED - 1;
    for (size_t i = 0; i + skip <= len; ++i) {
        if (memcmp(msg + i, DENIED, skip)) continue;
        msg += i + skip;
        len -= i + skip;
        size_t n = 0;
        while (n < len && msg[n] != '.' && msg[n] != ' ') ++n;
        for (size_t k = 0; k < sizeof HINTS / sizeof *HINTS; ++k)
            if (strlen(HINTS[k].family) == n && !memcmp(HINTS[k].family, msg, n)) return HINTS[k].hint;
        return "; grant it with --policy FILE";
    }
    return "";
}

static U fail(Counts *counts, U count, U id, const Location *loc, const char *code, const char *msg, size_t len) {
    if (failed) return 1;
    failed = 1;
    pending.count = count;
    pending.frames[0] = id;
    for (U i = 1; i < count && i < LIMIT; ++i)
        pending.frames[i] = callers[count - i - 1];
    pending.loc = loc;
    if (!strcmp(code, "SHK-R003") && len >= 9 && !memcmp(msg, "SHK-R", 5) &&
        msg[5] >= '0' && msg[5] <= '9' &&
        msg[6] >= '0' && msg[6] <= '9' &&
        msg[7] >= '0' && msg[7] <= '9' && msg[8] == ' ') {
        memcpy(pending.code, msg, 8);
        pending.code[8] = '\0';
        msg += 9;
        len -= 9;
    } else {
        snprintf(pending.code, sizeof pending.code, "%s", code);
    }
    const char *hint = permission_hint(msg, len);
    size_t extra = strlen(hint);
    pending.message = rt_malloc(counts, len + extra ? len + extra : 1);
    if (pending.message) {
        rt_copy(counts, pending.message, msg, len);
        memcpy(pending.message + len, hint, extra);
        pending.len = len + extra;
    }
    return 1;
}

#ifdef SHIKI_MAIN_RESULT
static void check_main_result(Counts *counts, Slot v) {
    if (v.word != 1) return;
    Sink sink = {.counts = counts};
    if (show(&sink, project(v, 0)) && !sink.failed)
        fail(counts, 1, entry, &table.rows[entry], "SHK-R011", (const char *)sink.buffer, sink.used);
    else
        fail(counts, 1, entry, &table.rows[entry], "SHK-B002", "allocation failed", 17);
    free(sink.buffer);
}
#elif defined(SHIKI_MAIN_OPTION)
static void check_main_result(Counts *counts, Slot v) {
    if (v.kind == NICHE_OPT ? !v.inner : !v.word)
        fail(counts, 1, entry, &table.rows[entry], "SHK-R011", "main returned None", 18);
}
#endif

static void emit_failure(void) {
    U count = pending.count;
    const char *code = pending.code;
    const Location *loc = pending.loc;
    const char *msg = pending.message ? pending.message : "allocation failed";
    size_t len = pending.message ? pending.len : strlen(msg);
    if (json) {
        fputc('{', stderr);
    } else {
        fprintf(stderr, "%s:%u:%u: error[%s]: ",
                str(loc->path), loc->line, loc->column, code);
        fwrite(msg, 1, len, stderr);
        fputc('\n', stderr);
    }
    if (trace && strcmp(code, "SHK-R009") && (json || full || count > 1)) {
        fputs(json ? "\"backtrace\":[" : "stack backtrace:\n", stderr);
        for (U i = 0; i < count && i < LIMIT; ++i) {
            const Location *frame = &table.rows[pending.frames[i]];
            const Location *at = i ? frame : loc;
            if (json) {
                fprintf(stderr, "%s{\"column\":%u,\"file\":%s,\"function\":%s,\"line\":%u}",
                        i ? "," : "", at->column, str(at->json_path), str(frame->json_name), at->line);
            } else {
                fprintf(stderr, "  %u: %s at %s:%u:%u\n", i, str(frame->name), str(at->path),
                        at->line, at->column);
            }
        }
        if (json) fputc(']', stderr);
        if (count > LIMIT)
            fprintf(stderr, json ? ",\"backtraceOmitted\":%u" : "  ... %u more frame(s) omitted\n",
                    count - LIMIT);
        if (json) fputc(',', stderr);
    }
    if (json) {
        fprintf(stderr, "\"code\":\"%s\",\"column\":%u,\"endColumn\":%u,\"endLine\":%u,"
                "\"line\":%u,\"message\":", code, loc->column, loc->end_column, loc->end_line, loc->line);
        put_json_str(msg, len);
        fprintf(stderr, ",\"schemaVersion\":1,\"severity\":\"error\","
                "\"span\":{\"endByte\":%u,\"file\":%s,\"startByte\":%u},\"suggestedFixes\":[]}\n",
                loc->span.end, str(loc->json_path), loc->span.start);
    }
    free(pending.message);
}

static U poll_call(Context *, U);

U shiki_rt_enter(Context *ctx, U id) {
    if (!ctx->depth) {
        entry = id;
#ifndef SHIKI_TASKS
        // A task can change cancellation scope on an arbitrary call.
        ctx->callers = callers;
        ctx->limit = ctx->cancel || timeout_ms ? 0 : DEPTH;
#endif
    }
    if (poll_call(ctx, id)) return 1;
    if (ctx->depth == DEPTH && !strcmp(str(table.rows[id].name), "<closure>"))
        return fail(ctx->user, DEPTH, ctx->frame, &table.rows[ctx->frame], "SHK-R005", "call depth limit exceeded", 25);
    if (ctx->depth) callers[ctx->depth - 1] = ctx->frame;
    if (ctx->depth == DEPTH)
        return fail(ctx->user, DEPTH + 1, id, &table.rows[id], "SHK-R005", "call depth limit exceeded", 25);
    ++ctx->depth;
    ctx->frame = id;
    return 0;
}

static U interrupted(Context *ctx, const char *text) {
#ifdef SHIKI_TASKS
    task_interrupted();
#endif
    return fail(ctx->user, 1, entry, &table.rows[entry], "SHK-R009", text, strlen(text));
}

// A helper of std.ffi is no cancellation point. It sits between a C call that
// created an object and the `defer` that releases it (ADR 0375).
#ifdef SHIKI_TASKS
static int bridges_c(U callee) {
    return callee != NO_FRAME && !strncmp(str(table.rows[callee].name), "std.ffi.", 8);
}
#endif

static U poll_call(Context *ctx, U callee) {
    (void)callee; // Only task-enabled programs inspect the callee.
    if (ctx->cancel && requested(ctx->cancel)) return interrupted(ctx, "cancelled");
#ifdef SHIKI_TASKS
    if (task_cancel && !task_resuming && !failed && requested(task_cancel) &&
        !bridges_c(callee) && consume(task_cancel)) {
        task_stopped = 1;
        return interrupted(ctx, "task cancelled");
    }
#else
    (void)callee;
#endif
    if (timeout_ms && !(++ticks % 1024) &&
        (double)(clock() - started) * 1000 / CLOCKS_PER_SEC >= timeout_ms) {
        char message[80];
        snprintf(message, sizeof message, "test timed out after %u ms", timeout_ms);
        return interrupted(ctx, message);
    }
    return 0;
}

U shiki_rt_poll(Context *ctx) { return poll_call(ctx, NO_FRAME); }

void shiki_rt_leave(Context *ctx, U previous) {
    if (!--ctx->depth) ctx->limit = 0;
    ctx->frame = previous;
}

U shiki_rt_trap(Context *ctx, const Trap *t) {
    for (U i = 0; i < table.frames + table.sites; ++i) {
        const Location *loc = &table.rows[i];
        if (loc->span.file == t->span.file && loc->span.start == t->span.start &&
            loc->span.end == t->span.end)
            return fail(ctx->user, ctx->depth, t->frame, loc, diagnostic_code(t->code), t->message, t->len);
    }
    fputs("missing native trap location\n", stderr);
    return 1;
}

#ifdef _WIN32
static int64_t bench_now(void) {
    LARGE_INTEGER t, hz;
    QueryPerformanceFrequency(&hz);
    QueryPerformanceCounter(&t);
    return (int64_t)((double)t.QuadPart * 1e9 / (double)hz.QuadPart);
}
#else
static int64_t bench_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
#endif

#ifndef SHIKI_BENCH
// On Linux wait4 can include the parent's pre-exec address space. Read
// the current executable's own high-water mark after stopping the timer.
static size_t image_peak_bytes(void) {
#ifdef __linux__
    FILE *file = fopen("/proc/self/status", "r");
    size_t kb = 0;
    if (file) {
        char line[256];
        while (fgets(line, sizeof(line), file))
            if (sscanf(line, "VmHWM: %zu kB", &kb) == 1) break;
        fclose(file);
    }
    return kb * 1024;
#else
    return 0;
#endif
}

#endif

#ifdef SHIKI_USER_HOST
static int host_start(int argc, char **argv);
static void host_finish(void);
static int host_exit = -1;
#endif

#ifdef SHIKI_EMBEDDED_STAGE2
int shiki_stage2_entry(void) {
    int argc = 0;
    char **argv = NULL;
#else
int main(int argc, char **argv) {
#endif
    Context ctx = {0};
    int64_t scratch;
    const char *format = getenv("SHIKI_DIAGNOSTIC_FORMAT");
    const char *bt = getenv("SHIKI_BACKTRACE");
#ifdef _WIN32
    _setmode(1, _O_BINARY);
    _setmode(2, _O_BINARY);
#endif
    json = (format && !strcmp(format, "json")) || (argc > 1 && !strcmp(argv[1], "--format=json"));
#ifdef SHIKI_USER_C
    // The guest argument suffix can never grant access to native code.
    // Match host_start's prefix-only grammar: [--format=json] [--policy FILE] [--].
    extern U shiki_user_c_policy(const char *);
    int i = 1;
    if (i < argc && !strcmp(argv[i], "--format=json")) ++i;
    if (i < argc && !strcmp(argv[i], "--policy")) {
        if (++i >= argc || shiki_user_c_policy(argv[i++])) {
            fputs(json ? "{\"code\":\"SHK-R006\",\"message\":\"invalid C policy\"}\n"
                       : "error[SHK-R006]: invalid C policy\n", stderr);
            return 1;
        }
    }
    if (i < argc && (!strcmp(argv[i], "--policy") || !strncmp(argv[i], "--policy=", 9))) {
        fputs(json ? "{\"code\":\"SHK-R006\",\"message\":\"invalid C policy\"}\n"
                   : "error[SHK-R006]: invalid C policy\n", stderr);
        return 1;
    }
#endif
    U found = shiki_program_abi_version;
    if (shiki_rt_check_abi(found)) found = table.version;
    U expected = SHIKI_RT_ABI_VERSION;
    if (shiki_rt_check_abi(found)) {
        expected = SHIKI_SLOT_VERSION;
        found = table.slots;
    }
    if (found != expected) {
        fprintf(stderr, json
            ? "{\"code\":\"SHK-B002\",\"message\":\"Shiki runtime ABI mismatch: expected %u, found %u\","
              "\"schemaVersion\":1,\"severity\":\"error\","
              "\"span\":{\"endByte\":0,\"file\":\"\",\"startByte\":0},\"suggestedFixes\":[]}\n"
            : "error[SHK-B002]: Shiki runtime ABI mismatch: expected %u, found %u\n",
            expected, found);
        return 1;
    }
    full = bt && !strcmp(bt, "full");
    trace = full || (bt && (!strcmp(bt, "1") || !strcmp(bt, "always"))) ||
            (!json && terminal() && (!bt || (strcmp(bt, "0") && strcmp(bt, "never"))));
    const char *deadline = getenv("SHIKI_NATIVE_TIMEOUT_MS");
    if (deadline) {
        timeout_ms = (U)strtoul(deadline, NULL, 10);
        started = clock();
    }
#ifdef SHIKI_USER_HOST
    if (!host_start(argc, argv)) return 2;
#endif
    const char *mode = getenv("SHIKI_NATIVE_COUNTS");
    Counts counts;
    if (mode) {
        memset(&counts, 0, sizeof(counts));
        ctx.user = &counts;
    }
#ifdef SHIKI_BENCH
    int budget = argc == 5 && !strcmp(argv[4], "--check-budget");
    if (argc != 4 && !budget) return 1;
#if defined(SHIKI_PARALLEL) || defined(SHIKI_USER_C)
    if (budget) {
        fputs("@budget requires synchronous single-threaded Native code without C imports\n", stderr);
        return 1;
    }
#endif
    int warmup = atoi(argv[2]), n = atoi(argv[3]);
    int automatic = n == 0;
    if (automatic) n = 1;
    U status = 0;
    for (int i = 0; i < warmup && !status; ++i)
        status = shiki_program_main(&ctx, &scratch);
    int64_t samples[10];
    for (int i = 0; i < 10 && !status;) {
        int64_t start = bench_now();
        for (int j = 0; j < n && !status; ++j)
            status = shiki_program_main(&ctx, &scratch);
        int64_t ns = bench_now() - start;
        if (ns < 1) ns = 1;
        if (automatic && n < 1000000) {
            if (ns >= 500000) automatic = 0;
            else {
                int factor = (int)(1000000 / ns);
                n *= factor > 16 ? 16 : factor;
                if (n > 1000000) n = 1000000;
            }
        } else samples[i++] = ns;
    }
    // ADR 0429. Isolate the probes from calibration, timed batches and
    // SHIKI_NATIVE_COUNTS. Each maximum belongs to one complete invocation.
    size_t allocs = 0, bytes = 0;
    int alloc_probe = 1, copy_probe = 1;
    if (budget) {
        for (int i = 1; i <= 10 && !status; ++i) {
            Counts probe = {0};
            ctx.user = &probe;
            status = shiki_program_main(&ctx, &scratch);
            if (probe.alloc_count > allocs) { allocs = probe.alloc_count; alloc_probe = i; }
            if (probe.copy_bytes > bytes) { bytes = probe.copy_bytes; copy_probe = i; }
        }
        ctx.user = mode ? &counts : NULL;
    }
    if (!status) {
        printf("\n%d", n);
        for (int i = 0; i < 10; ++i) printf(" %lld", (long long)samples[i]);
        if (budget) printf(" %zu %d %zu %d", allocs, alloc_probe, bytes, copy_probe);
        printf("\n");
    }
#else
    int measure = getenv("SHIKI_NATIVE_TIMINGS") != NULL;
    int64_t begin = measure ? bench_now() : 0;
    U status = shiki_program_main(&ctx, &scratch);
    if (measure) {
        int64_t end = bench_now();
        fprintf(stderr, "shiki_main_start_ns=%lld shiki_main_ns=%lld image_peak_bytes=%zu\n",
                (long long)begin, (long long)(end - begin), image_peak_bytes());
    }
#endif
#ifdef SHIKI_TASKS
    task_finish(mode ? &counts : NULL);
#endif
    if (mode)
        fprintf(stderr, "alloc_count=%zu free_count=%zu\nretain_count=%zu release_count=%zu\n", counts.alloc_count, counts.free_count, counts.retain_count, counts.release_count);
    if (mode && !strcmp(mode, "full")) {
#define COUNT_PRINT(name) fprintf(stderr, #name "=%zu ", counts.name);
        fputs("native_counts ", stderr);
        SHIKI_COUNTS(COUNT_PRINT)
#undef COUNT_PRINT
#ifdef SHIKI_FOLDED_CHECKS
        fprintf(stderr, "folded_checks=%zu", (size_t)SHIKI_FOLDED_CHECKS);
#endif
        fputc('\n', stderr);
    }
#ifdef SHIKI_USER_HOST
    host_finish();
    if (!failed && host_exit >= 0) return host_exit;
#endif
    if (failed) emit_failure();
    return failed || status != 0;
}
#ifdef SHIKI_USER_HOST
// Native Core policy. Parse the complete document before opening any root.
// Strings are decoded in place, so the document and the lists built from it
// live until host_finish.
#ifndef _WIN32
#include <unistd.h>
#endif
#define MIB (1024u * 1024u)
#define HOST_LIMIT 65536u
enum { READ_ROOT, CREATE_ROOT, MODIFY_ROOT, ROOTS };

// Policy lists are short and are compared as a whole. A name with a value is
// one environment variable of a spawn grant.
typedef struct HostName {
    struct HostName *next;
    const char *text, *value;
    struct HostScope *scope; // an argument of `starts` below a directory
} HostName;
// A directory below which one value of a `starts` grant may vary (ADR 0376).
typedef struct HostScope {
    struct HostScope *next;
    const char *path; // as written, relative to the policy
    char *full;       // absolute and without symbolic links
    int fd;
} HostScope;
typedef struct HostCommand {
    struct HostCommand *next;
    HostName *argv, *env;
    const char *cwd;
    int input; // whether the program may send standard input
    HostScope *below, *output; // of a `starts` grant
    U deadline_ms; // 0 stands for timeout_ms
} HostCommand;
typedef union HostBlock {
    union HostBlock *next;
    double align;
} HostBlock;
typedef struct {
    const char *root[ROOTS], *temp;
    int unified, clock_allowed, random_allowed;
    U limit, timeout_ms, receive_limit;
    U facts, signals; // one bit per name of host_facts and host_signals
    HostName *environment;
    HostCommand *processes, *spawns, *starts;
    HostScope *scopes;
    char *text;
    HostBlock *blocks;
} HostPolicy;

#ifdef SHIKI_NET
// The grants of host_net.c belong to the host provider. It reads the
// whole document again, with the interpreter's rules for these fields.
// The reason, or NULL.
static const char *net_policy(const char *json, size_t n, const char *path);
#endif

static const char *const host_facts[] = {
    "platform", "hostname", "pid", "cwd", "home_dir", "temp_dir", NULL
};
// Delivery order when several signals are pending.
static const char *const host_signals[] = {"terminate", "interrupt", "hangup", NULL};

static void *policy_alloc(HostPolicy *policy, size_t n) {
    HostBlock *b = calloc(1, sizeof(HostBlock) + n);
    if (!b) return NULL;
    b->next = policy->blocks;
    policy->blocks = b;
    return b+1;
}

static void policy_free(HostPolicy *policy) {
#ifndef _WIN32
    for (HostScope *s = policy->scopes; s; s = s->next) {
        if (s->fd >= 0) close(s->fd);
        free(s->full);
    }
#endif
    while (policy->blocks) {
        HostBlock *next = policy->blocks->next;
        free(policy->blocks);
        policy->blocks = next;
    }
    free(policy->text);
    memset(policy, 0, sizeof *policy);
}

// Consume one scalar, or the invalid prefix to replace with U+FFFD in argv.
// File contents and policies require strict UTF-8.
static int host_scalar(const unsigned char *p, size_t n, size_t *i) {
    unsigned c = p[(*i)++];
    if (c < 128) return 1;
    if (c < 194 || c > 244 || *i == n) return 0;
    unsigned count = c < 224 ? 1 : c < 240 ? 2 : 3;
    if ((c == 224 && p[*i] < 160) || (c == 237 && p[*i] >= 160) ||
        (c == 240 && p[*i] < 144) || (c == 244 && p[*i] >= 144)) return 0;
    while (count--) {
        if (*i == n || (p[*i] & 192) != 128) return 0;
        ++*i;
    }
    return 1;
}

static int host_utf8(const unsigned char *p, size_t n) {
    for (size_t i = 0; i < n;) if (!host_scalar(p, n, &i)) return 0;
    return 1;
}

static int relative_path(const char *path) {
    if (!*path || *path == '/' || strpbrk(path, "\\:")) return 0;
    for (const char *p = path; p; ) {
        if (p[0] == '.' && p[1] == '.' && (!p[2] || p[2] == '/')) return 0;
        p = strchr(p, '/');
        if (p) ++p;
    }
    return 1;
}

static int policy_take(char **p, char c) {
    *p += strspn(*p, " \n\r\t");
    if (**p != c) return 0;
    ++*p;
    return 1;
}

static int policy_hex(char **p) {
    int value = 0;
    for (int i = 0; i < 4; ++i) {
        int c = *(*p)++;
        if (c >= '0' && c <= '9') c -= '0';
        else if (c >= 'a' && c <= 'f') c -= 'a'-10;
        else if (c >= 'A' && c <= 'F') c -= 'A'-10;
        else return -1;
        value = value * 16 + c;
    }
    return value;
}

static char *policy_string(char **p) {
    if (!policy_take(p, '"')) return NULL;
    char *start = *p, *out = start;
    while (**p != '"') {
        unsigned char c = (unsigned char)*(*p)++;
        if (c < 32) return NULL;
        if (c != '\\') { *out++ = (char)c; continue; }
        c = (unsigned char)*(*p)++;
        if (c == 'u') {
            int u = policy_hex(p);
            if (u <= 0 || (u >= 0xdc00 && u <= 0xdfff)) return NULL;
            if (u >= 0xd800 && u <= 0xdbff) {
                if (strncmp(*p, "\\u", 2)) return NULL;
                *p += 2;
                int low = policy_hex(p);
                if (low < 0xdc00 || low > 0xdfff) return NULL;
                u = 0x10000 + ((u - 0xd800) << 10) + low - 0xdc00;
            }
            if (u < 128) *out++ = (char)u;
            else {
                if (u >= 65536) *out++ = (char)(240 | (u >> 18));
                if (u >= 2048) *out++ = (char)((u >= 65536 ? 128 : 224) | ((u >> 12) & 63));
                *out++ = (char)((u >= 2048 ? 128 : 192) | ((u >> 6) & 63));
                *out++ = (char)(128 | (u & 63));
            }
        } else {
            const char *escapes = "\"\\/bfnrt";
            const char *e = c ? strchr(escapes, c) : NULL;
            if (!e) return NULL;
            *out++ = "\"\\/\b\f\n\r\t"[e-escapes];
        }
    }
    ++*p;
    *out = 0;
    return start;
}

// Every field names its reader, so a new grant is one more table row. A
// reader consumes one JSON value and rejects everything it does not know.
typedef struct {
    HostPolicy *policy;
    HostCommand *command; // the spawn grant being read, if any
} PolicyScope;
typedef struct {
    const char *key;
    int (*read)(char **, PolicyScope *, U);
    U arg;
} PolicyField;

static int policy_fields(char **p, PolicyScope *scope, const PolicyField *fields, uint64_t *seen) {
    *seen = 0;
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        char *key = policy_string(p);
        if (!key || !policy_take(p, ':')) return 0;
        U k = 0;
        while (fields[k].key && strcmp(key, fields[k].key)) ++k;
        if (!fields[k].key || (*seen & (UINT64_C(1) << k))) return 0;
        *seen |= UINT64_C(1) << k;
        if (!fields[k].read(p, scope, fields[k].arg)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static int policy_bool(char **p, int *out) {
    *p += strspn(*p, " \n\r\t");
    *out = !strncmp(*p, "true", 4);
    if (!*out && strncmp(*p, "false", 5)) return 0;
    *p += *out ? 4 : 5;
    return 1;
}

static int policy_grant(char **p, PolicyScope *scope, U random) {
    return policy_bool(p, random ? &scope->policy->random_allowed : &scope->policy->clock_allowed);
}

static int policy_number(char **p, U max, U *out) {
    *p += strspn(*p, " \n\r\t");
    if (**p < '1' || **p > '9') return 0;
    *out = 0;
    do {
        U d = (U)(*(*p)++ - '0');
        if (d > max || *out > (max - d) / 10) return 0;
        *out = *out * 10 + d;
    } while (**p >= '0' && **p <= '9');
    return 1;
}

static int policy_file_limit(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->policy->limit);
}
static int policy_timeout(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->policy->timeout_ms);
}
static int policy_receive_limit(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->policy->receive_limit);
}
static int policy_bound(char **p, PolicyScope *scope, U max) {
    U value;
    (void)scope;
    return policy_number(p, max, &value);
}
static int policy_optional_bound(char **p, PolicyScope *scope, U max) {
    *p += strspn(*p, " \n\r\t");
    if (!strncmp(*p, "null", 4)) { *p += 4; return 1; }
    return policy_bound(p, scope, max);
}

// A closed set of names, as one bit per position in `known`.
static int policy_set(char **p, const char *const *known, U *out) {
    *out = 0;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        char *s = policy_string(p);
        U i = 0;
        if (!s) return 0;
        while (known[i] && strcmp(s, known[i])) ++i;
        if (!known[i] || (*out & (1u << i))) return 0;
        *out |= 1u << i;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_facts(char **p, PolicyScope *scope, U signals) {
    return policy_set(p, signals ? host_signals : host_facts,
                      signals ? &scope->policy->signals : &scope->policy->facts);
}

static int policy_names(char **p, HostPolicy *policy, HostName **out) {
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        HostName *n = policy_alloc(policy, sizeof *n);
        if (!n || !(n->text = policy_string(p))) return 0;
        *out = n;
        out = &n->next;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_environment(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    if (!policy_names(p, scope->policy, &scope->policy->environment)) return 0;
    for (HostName *n = scope->policy->environment; n; n = n->next)
        if (!*n->text || strchr(n->text, '=')) return 0;
    return 1;
}

static int policy_root_path(char **p, PolicyScope *scope, U root) {
    return (scope->policy->root[root] = policy_string(p)) != NULL;
}
static int policy_unified_root(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    char *path = policy_string(p);
    for (int i = 0; i < ROOTS; ++i) scope->policy->root[i] = path;
    return path != NULL;
}
static int policy_temp(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    scope->policy->temp = policy_string(p);
    return scope->policy->temp && relative_path(scope->policy->temp);
}
static int policy_allow(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const char *const known[] = {"read", "create", "modify", NULL};
    U allowed;
    if (!policy_set(p, known, &allowed) || !allowed) return 0;
    scope->policy->unified = (int)allowed; // resolved after the last field
    return 1;
}

static int policy_files(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"root", policy_unified_root, 0}, {"allow", policy_allow, 0},
        {"temp", policy_temp, 0}, {NULL, NULL, 0}
    };
    uint64_t seen;
    if (!policy_fields(p, scope, fields, &seen) || (seen & 3) != 3) return 0;
    for (int i = 0; i < ROOTS; ++i)
        if (!(scope->policy->unified & (1 << i))) scope->policy->root[i] = NULL;
    return 1;
}

static HostCommand *policy_command(PolicyScope *scope, HostCommand ***end) {
    HostCommand *c = policy_alloc(scope->policy, sizeof *c);
    if (!c) return NULL;
    c->cwd = "";
    **end = c;
    *end = &c->next;
    return c;
}

static int policy_processes(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    HostCommand **end = &scope->policy->processes;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        HostCommand *c = policy_command(scope, &end);
        if (!c || !policy_names(p, scope->policy, &c->argv)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_argv(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return policy_names(p, scope->policy, &scope->command->argv);
}
static int policy_input(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return policy_bool(p, &scope->command->input);
}
static int policy_cwd(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return (scope->command->cwd = policy_string(p)) != NULL;
}
static int policy_env(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        HostName *n = policy_alloc(scope->policy, sizeof *n);
        if (!n || !(n->text = policy_string(p)) || !policy_take(p, ':') ||
            !(n->value = policy_string(p))) return 0;
        for (HostName *e = scope->command->env; e; e = e->next)
            if (!strcmp(e->text, n->text)) return 0;
        n->next = scope->command->env;
        scope->command->env = n;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static int policy_spawns(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"argv", policy_argv, 0}, {"stdin", policy_input, 0},
        {"env", policy_env, 0}, {"cwd", policy_cwd, 0}, {NULL, NULL, 0}
    };
    HostCommand **end = &scope->policy->spawns;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        uint64_t seen;
        scope->command = policy_command(scope, &end);
        if (!scope->command || !policy_fields(p, scope, fields, &seen) || !(seen & 1)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

// {"within": DIRECTORY}: any path strictly below the directory. The program
// passes it relative to the directory.
static int policy_within(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return (scope->policy->scopes->path = policy_string(p)) != NULL;
}
static HostScope *policy_scope(char **p, PolicyScope *scope) {
    static const PolicyField fields[] = {{"within", policy_within, 0}, {NULL, NULL, 0}};
    HostScope *s = policy_alloc(scope->policy, sizeof *s);
    uint64_t seen;
    if (!s) return NULL;
    s->fd = -1;
    s->next = scope->policy->scopes;
    scope->policy->scopes = s;
    return policy_fields(p, scope, fields, &seen) && seen ? s : NULL;
}
static int policy_scoped(char **p) {
    *p += strspn(*p, " \n\r\t");
    return **p == '{';
}
static int policy_start_argv(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    HostName **end = &scope->command->argv;
    if (!policy_take(p, '[')) return 0;
    do {
        HostName *n = policy_alloc(scope->policy, sizeof *n);
        if (!n) return 0;
        // The program itself is one absolute path.
        if (policy_scoped(p) && end != &scope->command->argv) n->scope = policy_scope(p, scope);
        else n->text = policy_string(p);
        if (!n->scope && (!n->text || (end == &scope->command->argv && *n->text != '/'))) return 0;
        *end = n;
        end = &n->next;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}
static int policy_start_cwd(char **p, PolicyScope *scope, U arg) {
    if (!policy_scoped(p))
        return policy_cwd(p, scope, arg) && (!*scope->command->cwd || *scope->command->cwd == '/');
    return (scope->command->below = policy_scope(p, scope)) != NULL;
}
static int policy_start_output(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return (scope->command->output = policy_scope(p, scope)) != NULL;
}
static int policy_start_deadline(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->command->deadline_ms);
}
static int policy_starts(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"argv", policy_start_argv, 0}, {"env", policy_env, 0},
        {"cwd", policy_start_cwd, 0}, {"output", policy_start_output, 0},
        {"timeout_ms", policy_start_deadline, 604800000}, {NULL, NULL, 0}
    };
    HostCommand **end = &scope->policy->starts;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        uint64_t seen;
        scope->command = policy_command(scope, &end);
        if (!scope->command || !policy_fields(p, scope, fields, &seen) || !(seen & 1)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

// Check the shape of the C imports only. shiki_user_c_policy keeps the grants
// and compares them with each call (#601).
static int policy_params(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        if (!policy_string(p)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}
static int policy_text(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    return policy_string(p) != NULL;
}
static int policy_array_limit(char **p, PolicyScope *scope, U max) {
    U limit;
    (void)scope;
    return policy_number(p, max, &limit);
}
static int policy_grants(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"library", policy_text, 0}, {"params", policy_params, 0},
        {"result", policy_text, 0},
        {"array_limit", policy_array_limit, 1u << 24}, // optional, ADR 0375
        {NULL, NULL, 0}
    };
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        uint64_t seen;
        if (!policy_string(p) || !policy_take(p, ':') ||
            !policy_fields(p, scope, fields, &seen) || (seen & 7) != 7) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static size_t policy_digits(char **p) {
    size_t digits = strspn(*p, "0123456789");
    *p += digits;
    return digits;
}
// Any JSON value, for a grant that this module does not use itself.
// Every number is a count without a sign, except in an argument of ai_tools.
static int policy_value(char **p, U depth, int real) {
    *p += strspn(*p, " \n\r\t");
    char c = **p;
    if (c == '"') return policy_string(p) != NULL;
    if (c == '{' || c == '[') {
        char end = c == '{' ? '}' : ']';
        if (!depth) return 0;
        ++*p;
        if (policy_take(p, end)) return 1;
        do {
            if (c == '{' && (!policy_string(p) || !policy_take(p, ':'))) return 0;
            if (!policy_value(p, depth-1, real)) return 0;
        } while (policy_take(p, ','));
        return policy_take(p, end);
    }
    static const char *const words[] = {"true", "false", "null"};
    for (int i = 0; i < 3; ++i)
        if (!strncmp(*p, words[i], strlen(words[i]))) { *p += strlen(words[i]); return 1; }
    *p += real && c == '-';
    c = **p;
    size_t digits = policy_digits(p);
    if (!digits || (digits > 1 && c == '0')) return 0;
    if (!real) return 1;
    if (**p == '.' && (++*p, !policy_digits(p))) return 0;
    if (**p != 'e' && **p != 'E') return 1;
    ++*p;
    *p += **p == '-' || **p == '+';
    return policy_digits(p) != 0;
}
// The outer type of the grant is a list, an object, a number, a flag or a text.
// null is the absent grant where the interpreter has an optional field.
enum { GRANT_LIST, GRANT_OBJECT, GRANT_COUNT, GRANT_FLAG, GRANT_TEXT, GRANT_OPTIONAL = 8, GRANT_REAL = 16 };
static int policy_provider(char **p, PolicyScope *scope, U arg) {
    static const char *const first[] = {"[", "{", "0123456789", "tf", "\""};
    (void)scope;
    *p += strspn(*p, " \n\r\t");
    if (!**p || !(strchr(first[arg & 7], **p) || ((arg & GRANT_OPTIONAL) && **p == 'n'))) return 0;
    return policy_value(p, 8, arg & GRANT_REAL);
}

#ifdef SHIKI_WIT
// The bytes of arguments that decide every call, by the highest transfer_limit
// of the policy. raw_bytes in data.rs of shiki-wit is the same.
static size_t wit_raw = 1 << 20;
// Check the shape of the WIT grants only. The component provider reads them
// from the document again and also checks what depends on the engine
// (ADR 0365).
static int policy_null(char **p) {
    *p += strspn(*p, " \n\r\t");
    if (strncmp(*p, "null", 4)) return 0;
    *p += 4;
    return 1;
}
static int policy_helper(char **p, PolicyScope *scope, U arg) {
    return policy_null(p) || policy_text(p, scope, arg);
}
static int policy_fuel(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    if (policy_null(p)) return 1;
    // At most 100,000,000,000, which has 12 digits and exceeds a U.
    if (**p < '1' || **p > '9') return 0;
    uint64_t fuel = 0;
    for (int i = 0; i < 12 && **p >= '0' && **p <= '9'; ++i) fuel = fuel*10 + (uint64_t)(*(*p)++ - '0');
    return fuel <= UINT64_C(100000000000);
}
static int policy_wit_bytes(char **p, PolicyScope *scope, U arg) {
    (void)scope;
    U n;
    return policy_null(p) || policy_number(p, arg, &n);
}
static int policy_wit_transfer(char **p, PolicyScope *scope, U arg) {
    (void)scope;
    U n;
    if (policy_null(p)) return 1;
    if (!policy_number(p, arg, &n)) return 0;
    size_t raw = 4*(size_t)n + 768*1024;
    if (raw > wit_raw) wit_raw = raw;
    return 1;
}
static int policy_wit_limit(char **p, PolicyScope *scope, U arg) {
    (void)scope;
    U limit;
    if (policy_null(p)) return 1;
    return policy_take(p, '0') || policy_number(p, arg, &limit);
}
static int policy_engine(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    char *s = policy_string(p);
    return s && (!strcmp(s, "wasmi") || !strcmp(s, "wasmtime"));
}
static int policy_wit_modules(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"interface", policy_text, 0}, {"module", policy_text, 0},
        {"exports", policy_params, 0}, {"engine", policy_engine, 0},
        {"helper", policy_helper, 0}, {"fuel", policy_fuel, 0},
        {"memory_limit", policy_wit_bytes, 256*MIB},
        {"transfer_limit", policy_wit_transfer, 8*MIB},
        {"module_limit", policy_wit_bytes, 16*MIB},
        {"max_sessions", policy_wit_limit, 32}, {"max_resources", policy_wit_limit, 65535},
        {NULL, NULL, 0}
    };
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        uint64_t seen;
        if (!policy_string(p) || !policy_take(p, ':') ||
            !policy_fields(p, scope, fields, &seen) || (seen & 7) != 7) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}
#endif

static int policy_document(char **p, HostPolicy *policy) {
    static const PolicyField fields[] = {
        {"files", policy_files, 0},
        {"read_root", policy_root_path, READ_ROOT},
        {"create_root", policy_root_path, CREATE_ROOT},
        {"modify_root", policy_root_path, MODIFY_ROOT},
        {"file_limit", policy_file_limit, 64*MIB},
        {"timeout_ms", policy_timeout, 600000},
        {"receive_limit", policy_receive_limit, 524288},
        {"clock", policy_grant, 0},
        {"random", policy_grant, 1},
        {"environment", policy_environment, 0},
        {"system", policy_facts, 0},
        {"signals", policy_facts, 1},
        {"processes", policy_processes, 0},
        {"spawns", policy_spawns, 0},
        {"starts", policy_starts, 0},
        {"c_functions", policy_grants, 0},
        {"network", policy_provider, GRANT_LIST},
        {"listen", policy_provider, GRANT_LIST},
        {"http_clients", policy_provider, GRANT_LIST},
        {"tcp_listen", policy_provider, GRANT_LIST},
        {"tls", policy_provider, GRANT_LIST},
        {"tls_listen", policy_provider, GRANT_LIST},
        {"dns", policy_provider, GRANT_LIST},
        {"udp", policy_provider, GRANT_LIST},
        {"body_limit", policy_provider, GRANT_COUNT | GRANT_OPTIONAL},
        {"stream_limit", policy_provider, GRANT_COUNT},
        {"idle_timeout_ms", policy_provider, GRANT_COUNT},
        {"http_max_connections", policy_bound, 1024},
        {"http_max_h2_streams", policy_bound, 256},
        {"http_max_handlers", policy_bound, 256},
        {"http_response_timeout_ms", policy_optional_bound, 600000},
        {"sqlite", policy_provider, GRANT_FLAG},
        {"database", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"databases", policy_provider, GRANT_OBJECT},
        {"http3", policy_provider, GRANT_LIST},
        {"webrtc", policy_provider, GRANT_LIST},
        {"smtp", policy_provider, GRANT_LIST},
        {"serial_ports", policy_provider, GRANT_LIST},
        {"event_store", policy_provider, GRANT_TEXT | GRANT_OPTIONAL},
        {"ai", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_embed", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_rerank", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_stream", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_tools", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL | GRANT_REAL},
#ifdef SHIKI_WIT
        {"wit_modules", policy_wit_modules, 0},
#endif
        {NULL, NULL, 0}
    };
    PolicyScope scope = {policy, NULL};
    uint64_t seen;
    // `files` names one root for every operation. It cannot be combined
    // with the separate roots, in either order.
    return policy_fields(p, &scope, fields, &seen) && policy_take(p, 0) &&
           !((seen & 1) && (seen & 14));
}
#endif
// Long-running child processes (ADR 0376). The native runtime includes this
// file and the interpreter compiles it alone, so both use one definition of
// how a child starts, ends and is reaped. It knows no Slot and no policy.
// SHIKI_JOBS_API is empty for the interpreter.
#if (defined(SHIKI_HOST_PROCESS) || defined(SHIKI_JOBS_API)) && !defined(_WIN32)
#ifndef SHIKI_JOBS_API
#define SHIKI_JOBS_API static
#endif
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/syscall.h>
#ifndef SYS_close_range
#define SYS_close_range 436
#endif
#ifndef SYS_pidfd_open
#define SYS_pidfd_open 434
#endif
long syscall(long, ...); // strict POSIX modes hide it
#elif defined(__APPLE__)
#include <sys/event.h>
// libproc.h would bring many unrelated names into the runtime.
typedef struct { int32_t fd; uint32_t type; } JobFd;
int proc_pidinfo(int pid, int flavor, uint64_t arg, void *buffer, int size);
#define JOB_LIST_FDS 1
#ifndef F_SETNOSIGPIPE
#define F_SETNOSIGPIPE 73
#endif
#endif

enum { JOB_RUNNING, JOB_EXITED, JOB_SIGNALED, JOB_EXPIRED, JOB_KILLED };
typedef struct {
    pid_t pid, guard;  // the leader of its process group, and its guard
    int alive;         // the only lasting write end of the guard's pipe
    int note;          // what the guard reports: see job_guard
    int64_t deadline;  // CLOCK_MONOTONIC in milliseconds
    int killed, expired, state, code;
} Job;

static int64_t job_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

// Close every descriptor from 2 on. A limit can be a million, so ask the
// system for the open ones first.
static void job_close_all(int limit) {
#ifdef __linux__
    if (!syscall(SYS_close_range, 2u, ~0u, 0u)) return;
#elif defined(__APPLE__)
    JobFd open[1024];
    int n = proc_pidinfo(getpid(), JOB_LIST_FDS, 0, open, (int)sizeof open);
    if (n > 0 && n < (int)sizeof open) {
        for (n /= (int)sizeof *open; n--;) if (open[n].fd > 1) close(open[n].fd);
        return;
    }
#endif
    for (int fd = 2; fd < limit; ++fd) close(fd);
}

// A descriptor that tells when the child has ended, though it is a sibling
// and stays a zombie until the parent looks. -1 if the child is already gone.
static int job_watch(pid_t child) {
#ifdef __linux__
    return (int)syscall(SYS_pidfd_open, child, 0u);
#elif defined(__APPLE__)
    struct kevent e;
    int queue = kqueue();
    EV_SET(&e, child, EVFILT_PROC, EV_ADD, NOTE_EXIT, 0, NULL);
    if (queue < 0 || !kevent(queue, &e, 1, NULL, 0, NULL)) return queue;
    int code = errno;
    close(queue);
    errno = code;
    return -1;
#else
    (void)child;
    return -1;
#endif
}
static int job_ended(int watch) {
    // A kqueue is itself readable when it holds an event.
    struct pollfd p = {.fd = watch, .events = POLLIN};
    return watch >= 0 && poll(&p, 1, 0) > 0;
}

// Kill a process group. macOS signals the members one by one from a list, so
// a process that one of them forks meanwhile is missed. There the call fails
// once nothing but zombies is left. Linux signals the whole group at once.
static void job_end_group(pid_t group) {
#ifdef __APPLE__
    for (int i = 0; i < 2000 && !kill(-group, SIGKILL); ++i) poll(NULL, 0, 1);
#else
    kill(-group, SIGKILL);
#endif
}

// The guard is a process of its own that outlives a parent killed by any
// signal. It kills the group of the child when the parent is gone, or when the
// child still runs at the deadline. The parent dismisses it before it reaps
// the child. Other code in the parent may reap an ended child at any time and
// free its id, so the deadline alone never makes the guard signal one. It runs
// only async-signal-safe calls, because other threads may have held locks at
// the fork.
//
// A forked child always announces itself, however late. Until then only the
// end of the pipe lets the guard go, not the death of the parent.
//
// It reads process ids: first the child's, which comes before exec, and on
// macOS 0 when it is dismissed. Then only the end of the pipe follows. Its
// first note is a JobReady, the others are single bytes.
typedef struct { int code; pid_t guard; } JobReady;
enum { NOTE_DEADLINE = 1, NOTE_DISMISSED };
static int job_note(const void *data, size_t n) { return write(1, data, n) == (ssize_t)n; }
static void job_guard(int alive, int note, pid_t parent, int64_t deadline, int limit) {
    sigset_t all;
    pid_t child = 0;
    int watch = -1, ended = 0;
    JobReady ready = {0, 0};
    const char expired = NOTE_DEADLINE;
    sigfillset(&all);
    // A signal to the parent's group must not end the guard. It holds no
    // file, socket or pipe of the program open.
    if (sigprocmask(SIG_SETMASK, &all, NULL) || setpgid(0, 0)) ready.code = errno;
#ifdef __APPLE__
    // A group signal may still be on its way to this process, which was in
    // the list. One that is born in the new group never was.
    if (!ready.code) {
        pid_t guard = fork();
        if (guard > 0) _exit(0);
        if (guard < 0) ready.code = errno;
    }
    int above = -1;
#endif
    if (!ready.code && (dup2(alive, 0) < 0 || dup2(note, 1) < 0)) ready.code = errno;
    if (ready.code) {
        ssize_t ignored = write(note, &ready, sizeof ready);
        (void)ignored;
        _exit(1);
    }
    job_close_all(limit);
#ifdef __APPLE__
    const char dismissed = NOTE_DISMISSED;
    if ((above = job_watch(parent)) < 0) _exit(1);
#endif
    ready.guard = getpid();
    if (!job_note(&ready, sizeof ready)) _exit(1);
    for (;;) {
        // An ended child is looked at more often, until someone reaps it.
        int64_t left = deadline - job_now(), most = ended ? 100 : 500;
        struct pollfd p[2] = {{.fd = 0, .events = POLLIN}, {.fd = ended ? -1 : watch, .events = POLLIN}};
        poll(p, 2, (int)(left > 0 && left < most ? left : most));
        if (p[0].revents) {
            pid_t id;
            ssize_t n = read(0, &id, sizeof id);
            if (!n) break;
            if (n != (ssize_t)sizeof id) continue;
#ifdef __APPLE__
            if (!id) {
                (void)job_note(&dismissed, 1);
                _exit(0);
            }
#endif
            child = id;
            watch = job_watch(child);
            ended = watch < 0 && errno == ESRCH;
        }
        if (!child) continue;
        // A zombie still has its id. Without one the child was reaped, either
        // by the system because the parent is gone, which is asked second, or
        // by other code. Then the id may name a foreign group at any time.
        int lost = kill(child, 0) && errno == ESRCH;
        // Another child that was forked at the same time may hold the pipe.
#ifdef __APPLE__
        if (job_ended(above)) break;
#else
        if (getppid() != parent) break;
#endif
        if (lost) _exit(0);
        ended = ended || job_ended(watch);
        if (job_now() < deadline) continue;
        // The parent ends what an ended child has left behind.
        if (ended) _exit(0);
        // Before the kill, because the parent dismisses the guard after it.
        (void)job_note(&expired, 1);
        break;
    }
    if (child) job_end_group(child);
    _exit(0);
}

// A descriptor above the standard ones, which the child replaces.
static int job_high(int fd) { return fcntl(fd, F_DUPFD_CLOEXEC, 3); }
static int job_pipe(int fds[2]) {
    int raw[2];
#ifdef __linux__
    if (syscall(SYS_pipe2, raw, O_CLOEXEC)) return errno;
#else
    if (pipe(raw)) return errno;
#endif
    fds[0] = job_high(raw[0]);
    int code = fds[0] < 0 ? errno : 0;
    fds[1] = job_high(raw[1]);
    if (fds[1] < 0 && !code) code = errno;
    close(raw[0]);
    close(raw[1]);
    return code;
}
static void job_reap(pid_t pid, int *status) {
    while (waitpid(pid, status, 0) < 0)
        if (errno != EINTR) { *status = -1; return; }
}

// 1 if `pid` is an ended child of this process that nobody has reaped, 0 if
// it runs and -1 if it is not a child any more. Only the last leaves the id
// free for another process.
static int job_look(pid_t pid) {
    siginfo_t info;
    int failed;
    do {
        memset(&info, 0, sizeof info);
        failed = waitid(P_PID, (id_t)pid, &info, WEXITED | WNOHANG | WNOWAIT);
    } while (failed && errno == EINTR);
    return failed ? -1 : info.si_pid == pid;
}

// End the guard without a signal to the child. Afterwards it cannot signal
// anyone. Returns whether it had ended the child at the deadline.
static int job_dismiss(pid_t guard, int alive, int note) {
    char byte;
    int expired = 0;
#ifdef __APPLE__
    // The guard is no child of this process, so its id is not reserved. It
    // answers, or has left already and closed the pipe.
    (void)guard;
    const pid_t quit = 0;
    if (write(alive, &quit, sizeof quit) == (ssize_t)sizeof quit) {
        struct pollfd p = {.fd = note, .events = POLLIN};
        while (poll(&p, 1, 5000) > 0 && read(note, &byte, 1) == 1) {
            if (byte == NOTE_DISMISSED) break;
            expired = 1;
        }
        return expired;
    }
#else
    int ended;
    (void)alive;
    if (job_look(guard) >= 0) {
        kill(guard, SIGKILL);
        job_reap(guard, &ended);
    }
#endif
    while (read(note, &byte, 1) == 1) expired |= byte == NOTE_DEADLINE;
    return expired;
}

// A parent that ignores SIGCHLD loses its children without waiting for them,
// and with them the reservation of their ids. It may inherit that setting.
static int job_reapable(void) {
    struct sigaction act;
    int flags = 0;
#ifdef SA_NOCLDWAIT
    flags = SA_NOCLDWAIT;
#endif
    if (sigaction(SIGCHLD, NULL, &act)) return errno;
    if (act.sa_handler != SIG_IGN && !(act.sa_flags & flags)) return 0;
    if (act.sa_handler == SIG_IGN) act.sa_handler = SIG_DFL;
    act.sa_flags &= ~flags;
    return sigaction(SIGCHLD, &act, NULL) ? errno : 0;
}

// Start `argv` with exactly these variables, in the directory `cwd` and with
// the output files `out` and `err`. A negative descriptor stands for the
// current directory or /dev/null. The caller keeps its descriptors. NULL
// with the error number in `error` when nothing was started.
SHIKI_JOBS_API Job *shiki_job_start(char *const argv[], char *const envp[], int cwd,
                                    int out, int err, int64_t timeout_ms, int *error) {
    int status[2] = {-1, -1}, alive[2] = {-1, -1}, note[2] = {-1, -1}, fds[4] = {-1, -1, -1, -1};
    const int given[4] = {-1, out, err, cwd};
    pid_t parent = getpid(), pid = 0, guard = 0;
    int64_t deadline = job_now() + timeout_ms;
    long open_max = sysconf(_SC_OPEN_MAX);
    int limit = open_max < 0 || open_max > 1048576 ? 1048576 : (int)open_max;
    int null = open("/dev/null", O_RDWR | O_CLOEXEC), code = null < 0 ? errno : 0;
    Job *job = malloc(sizeof *job);
    if (!job && !code) code = ENOMEM;
    for (int i = 0; !code && i < 4; ++i)
        if ((i < 3 || cwd >= 0) && (fds[i] = job_high(given[i] < 0 ? null : given[i])) < 0) code = errno;
    if (!code) code = job_reapable();
    if (!code) code = job_pipe(alive);
    if (!code) code = job_pipe(note);
    if (!code && (guard = fork()) < 0) code = errno;
    if (!code && !guard) job_guard(alive[0], note[1], parent, deadline, limit);
    // Only the guard keeps the read end, so nobody can write to a lost one.
    if (alive[0] >= 0) close(alive[0]);
    if (note[1] >= 0) close(note[1]);
    if (!code) {
        // Without a guard in its own group there is no child to lose.
        JobReady ready;
        ssize_t n;
        while ((n = read(note[0], &ready, sizeof ready)) < 0 && errno == EINTR) {}
        if (n != (ssize_t)sizeof ready) code = n < 0 ? errno : EIO;
        else if (!(code = ready.code) && fcntl(note[0], F_SETFL, O_NONBLOCK)) code = errno;
#ifdef __APPLE__
        // The first process has left, and the system reaps the guard.
        int ended;
        job_reap(guard, &ended);
        guard = code ? 0 : ready.guard;
        if (!code && fcntl(alive[1], F_SETNOSIGPIPE, 1)) code = errno;
#endif
    }
    if (!code) code = job_pipe(status);
    if (!code && (pid = fork()) < 0) code = errno;
    if (!code && !pid) {
        struct sigaction act;
        sigset_t none;
        pid_t self = getpid();
        memset(&act, 0, sizeof act);
        sigemptyset(&none);
        close(note[0]);
        close(status[0]);
        // The guard knows the group before the program runs. It waits for this
        // message even when the parent dies in between. Without a guard the
        // write fails, and so does the start.
        act.sa_handler = SIG_IGN;
        (void)sigaction(SIGPIPE, &act, NULL);
        act.sa_handler = SIG_DFL;
        if (setpgid(0, 0) || write(alive[1], &self, sizeof self) != (ssize_t)sizeof self ||
            sigaction(SIGPIPE, &act, NULL) || sigprocmask(SIG_SETMASK, &none, NULL) ||
            dup2(fds[0], 0) < 0 || dup2(fds[1], 1) < 0 || dup2(fds[2], 2) < 0 ||
            (cwd >= 0 && fchdir(fds[3]))) code = errno;
        else { execve(argv[0], argv, envp); code = errno; }
        ssize_t ignored = write(status[1], &code, sizeof code);
        (void)ignored;
        _exit(127);
    }
    if (status[1] >= 0) close(status[1]);
    if (!code) {
        // A successful exec closes the pipe without a message.
        ssize_t n;
        int failed = 0;
        while ((n = read(status[0], &failed, sizeof failed)) < 0 && errno == EINTR) {}
        if (n == (ssize_t)sizeof failed) code = failed;
    }
    if (code) {
        int ended;
        if (guard > 0) job_dismiss(guard, alive[1], note[0]);
        if (pid > 0) job_reap(pid, &ended);
    }
    if (status[0] >= 0) close(status[0]);
    if (null >= 0) close(null);
    for (int i = 0; i < 4; ++i) if (fds[i] >= 0) close(fds[i]);
    if (code) {
        if (alive[1] >= 0) close(alive[1]);
        if (note[0] >= 0) close(note[0]);
        free(job);
        *error = code;
        return NULL;
    }
    *job = (Job){.pid = pid, .guard = guard, .alive = alive[1], .note = note[0], .deadline = deadline};
    return job;
}

// The state of the child, without waiting. The first call that finds it
// ended also ends what is left of its group and reaps child and guard.
SHIKI_JOBS_API int shiki_job_poll(Job *job, int *code) {
    if (job->state == JOB_RUNNING) {
        // The ended child stays a zombie, which reserves its group id.
        int seen = job_look(job->pid), status = -1;
        if (!seen) {
            // Repeated until it has worked, see job_end_group.
            if (job->killed) kill(-job->pid, SIGKILL);
            else if (job_now() >= job->deadline && !kill(-job->pid, SIGKILL)) job->expired = 1;
            return JOB_RUNNING;
        }
        // Other code reaped a lost child. Its id may name another group now,
        // so nothing is signalled, and the guard ends before it can signal.
        if (seen > 0) job_end_group(job->pid);
        if (job_dismiss(job->guard, job->alive, job->note)) job->expired = 1;
        if (seen > 0) job_reap(job->pid, &status);
        close(job->note);
        close(job->alive);
        if (status != -1 && WIFEXITED(status)) {
            job->state = JOB_EXITED;
            job->code = WEXITSTATUS(status);
        } else if (status == -1) job->state = JOB_SIGNALED;
        else if (job->killed) job->state = JOB_KILLED;
        else job->state = job->expired && WTERMSIG(status) == SIGKILL ? JOB_EXPIRED : JOB_SIGNALED;
    }
    *code = job->code;
    return job->state;
}

// Ask the whole group to end. shiki_job_poll tells when it has.
SHIKI_JOBS_API void shiki_job_kill(Job *job) {
    int code;
    if (shiki_job_poll(job, &code) != JOB_RUNNING) return;
    job->killed = 1;
    kill(-job->pid, SIGKILL);
}

SHIKI_JOBS_API void shiki_job_pause(int64_t ms) {
    struct timespec t = {.tv_sec = 0, .tv_nsec = (long)ms * 1000000};
    nanosleep(&t, NULL);
}

// Stop the child if it still runs, wait for its end and give up the job.
SHIKI_JOBS_API void shiki_job_free(Job *job) {
    int code;
    shiki_job_kill(job);
    while (shiki_job_poll(job, &code) == JOB_RUNNING) shiki_job_pause(1);
    free(job);
}

// Paths below a directory of the policy. Every component is opened relative
// to its parent and none may be a symbolic link, so neither a link nor a
// concurrent rename leads out of the directory. These return 0, an error
// number or one of two reasons.
enum { JOB_OUTSIDE = -1, JOB_LINK = -2 };
static int job_link(int dir, const char *name) {
    struct stat st;
    return !fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW) && S_ISLNK(st.st_mode);
}
// Open the directory `path`, or its parent and leave the last name in `leaf`.
static int job_enter(int root, const char *path, int *dir, char leaf[256]) {
    if (!*path || strpbrk(path, "\\:")) return JOB_OUTSIDE;
    for (const char *p = path;; ++p) {
        size_t n = strcspn(p, "/");
        if (!n || (n == 1 && *p == '.') || (n == 2 && p[0] == '.' && p[1] == '.')) return JOB_OUTSIDE;
        p += n;
        if (!*p) break;
    }
    int at = fcntl(root, F_DUPFD_CLOEXEC, 3), code = at < 0 ? errno : 0;
    while (!code) {
        char name[256];
        size_t n = strcspn(path, "/");
        if (n >= sizeof name) { code = ENAMETOOLONG; break; }
        memcpy(name, path, n);
        name[n] = 0;
        if (!path[n] && leaf) { memcpy(leaf, name, n + 1); break; }
        int next = openat(at, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) { code = errno; if (job_link(at, name)) code = JOB_LINK; break; }
        close(at);
        at = next;
        if (!path[n]) break;
        path += n + 1;
    }
    if (code && at >= 0) close(at);
    *dir = code ? -1 : at;
    return code;
}
SHIKI_JOBS_API int shiki_job_directory(int root, const char *path, int *fd) {
    return job_enter(root, path, fd, NULL);
}
// An argument may name an entry that the child creates.
SHIKI_JOBS_API int shiki_job_argument(int root, const char *path) {
    char leaf[256];
    int dir, code = job_enter(root, path, &dir, leaf);
    if (code) return code;
    code = job_link(dir, leaf) ? JOB_LINK : 0;
    close(dir);
    return code;
}
// Create an output file. An existing entry of any kind is an error.
SHIKI_JOBS_API int shiki_job_output(int root, const char *path, int *fd) {
    char leaf[256];
    int dir, code = job_enter(root, path, &dir, leaf);
    if (code) return code;
    *fd = openat(dir, leaf, O_WRONLY | O_CREAT | O_EXCL | O_APPEND | O_NOFOLLOW | O_CLOEXEC, 0666);
    if (*fd < 0) code = errno;
    if (code == EEXIST && job_link(dir, leaf)) code = JOB_LINK;
    close(dir);
    return code;
}
// Remove an output file of a child that did not start, if the name still
// stands for the file `fd` that was created. Another task may have moved it
// away and put a file of its own there.
SHIKI_JOBS_API void shiki_job_forget(int root, const char *path, int fd) {
    char leaf[256];
    struct stat made, now;
    int dir;
    if (fstat(fd, &made) || job_enter(root, path, &dir, leaf)) return;
    if (!fstatat(dir, leaf, &now, AT_SYMLINK_NOFOLLOW) && now.st_dev == made.st_dev && now.st_ino == made.st_ino)
        unlinkat(dir, leaf, 0);
    close(dir);
}
#endif
#ifdef SHIKI_USER_HOST
// OS resources of a standalone program. A value never holds a descriptor or a
// pointer to one: its private wrapper keeps an opaque handle with the meaning
// of Host Provider ABI v2 (ADR 0349), checked against this table on every use.
// Parallel collection kernels perform no host operation. Tasks do, on several
// threads (ADR 0352).
#include <stdarg.h>
#include <sys/stat.h>
#ifndef _WIN32
#include <fcntl.h>
#include <unistd.h>
#endif
#ifdef SHIKI_TASKS
// `host_lock` guards the resource table with its files, the temporary entries
// and the C library calls that share a buffer. Releasing a value can drop a
// handle, so a thread may take it again. It is never held while a program
// waits: standard input has its own lock, and processes and signals wait
// without one. The task provider calls back into `release`, so nothing calls
// the provider with a lock held.
static LOCK host_mutex = LOCK_INIT, input_mutex = LOCK_INIT;
static SHIKI_TLS U host_depth;
static void host_lock(void) { if (!host_depth++) lock(&host_mutex); }
static void host_unlock(void) { if (!--host_depth) unlock(&host_mutex); }
#define input_lock() lock(&input_mutex)
#define input_unlock() unlock(&input_mutex)
#else
#define host_lock() ((void)0)
#define host_unlock() ((void)0)
#define input_lock() ((void)0)
#define input_unlock() ((void)0)
#endif
#if (defined(SHIKI_HOST_PROCESS) || defined(SHIKI_NET)) && !defined(_WIN32)
#include <signal.h>
// A child or a network peer that stops reading must not end the program. The
// last of the users restores the action. A child starts with the default one.
static void host_pipes(int change) {
    static struct sigaction previous;
    static int running;
    struct sigaction ignore;
    memset(&ignore, 0, sizeof ignore);
    ignore.sa_handler = SIG_IGN;
    host_lock();
    if (change > 0 && !running) sigaction(SIGPIPE, &ignore, &previous);
    running += change;
    if (!running) sigaction(SIGPIPE, &previous, NULL);
    host_unlock();
}
#endif
// Child handles of std.process. A program without processes has none.
#if defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
#define SHIKI_JOBS
enum { JOB_NONE, JOB_READY, JOB_USED };
#endif
static HostPolicy grants;
#define HOST_CHUNK 65536u
enum { HOST_OK = 0, HOST_INVALID = 3 };
enum {
    FILE_READER, FILE_WRITER, BYTE_BUFFER, STDIN_STREAM,
    STDOUT_STREAM, STDERR_STREAM, FILE_LINES, CSV_RECORDS
};
enum { STREAM_OPEN, STREAM_END, STREAM_CLOSED };
typedef struct {
    U generation;   // of the live handle, or of the next one in a free row
    int live, kind, state;
    U next_free;    // index + 1
    int fd;         // -1 without a file of its own
    int append;     // a writer that adds to the end of the file
    uint64_t position;              // of the next byte to flush or to read ahead
    unsigned char *data;            // unread or unwritten bytes in start..end
    size_t start, end, capacity;
    U delimiter;    // CSV dialect and the number of records returned
    unsigned char quote;
    size_t records;
#ifdef SHIKI_JOBS
    int started;    // a child handle: JOB_NONE, JOB_READY or JOB_USED
    Job *job;       // its child, once started
#endif
} Resource;
static struct {
    Resource **rows;   // each at an address of its own, which never changes
    U n, capacity, free;
    size_t opened, dropped;
} resources;

// The text of this thread's last failure. The operation copies it into a
// String before it ends.
static SHIKI_TLS char *host_message;
// shiki_rt_poll reports a cancellation once. An operation that takes it while
// it waits leaves it here, and host_answer unwinds instead of returning.
static SHIKI_TLS int host_stopped;
static int host_poll(Context *ctx) { return host_stopped || (host_stopped = shiki_rt_poll(ctx) != 0); }
static const char *host_error(const char *format, ...) {
    va_list args, again;
    va_start(args, format);
    va_copy(again, args);
    int n = vsnprintf(NULL, 0, format, args);
    char *text = n < 0 ? NULL : malloc((size_t)n + 1);
    if (text) vsnprintf(text, (size_t)n + 1, format, again);
    va_end(again);
    va_end(args);
    if (!text) return "allocation failed";
    free(host_message);
    return host_message = text;
}

// Name the path the program passed, never the resolved host path. Without a
// path this is the bare platform text, as for a stream or a process. errno
// still holds the code afterwards.
static const char *host_os(int code, const char *path) {
    const char *what = code == ENOENT ? "file not found"
        : code == EACCES || code == EPERM ? "permission denied"
        : code == EEXIST ? "file already exists"
        : code == EISDIR ? "is a directory"
        : code == ENOTDIR ? "not a directory"
        : code == ENOTEMPTY ? "directory not empty" : NULL;
#ifdef ELOOP
    // Guest paths never pass through a symbolic link.
    if (code == ELOOP) what = "permission denied";
#endif
    host_lock(); // strerror may share its buffer
    const char *error = !path ? host_error("%s (os error %d)", strerror(code), code)
        : what ? host_error("%s: %s", what, path)
        : host_error("%s: %s (os error %d)", path, strerror(code), code);
    host_unlock();
    errno = code;
    return error;
}

static const char *host_text_size(uint64_t size, size_t limit) {
    if (size <= limit) return NULL;
    return limit == 4*MIB ? "text exceeds 4 MiB" : host_error("text exceeds %zu bytes", limit);
}

static char *host_copy(const void *p, size_t n) {
    char *text = malloc(n+1);
    if (!text) return NULL;
    if (n) memcpy(text, p, n);
    text[n] = 0;
    return text;
}
// A guest path as a C string, after the check every file operation shares.
static const char *host_path(Slot v, char **out) {
    *out = NULL;
    char *path = v.u.len && memchr(v.ptr, 0, v.u.len) ? NULL : host_copy(v.ptr, v.u.len);
    if (path && relative_path(path)) { *out = path; return NULL; }
    free(path);
    return "expected a relative path inside the granted directory";
}

static int host_close_fd(int fd) {
#ifdef _WIN32
    return _close(fd);
#else
    return close(fd);
#endif
}
static int64_t host_read_fd(int fd, void *p, size_t n) {
#ifdef _WIN32
    return _read(fd, p, (unsigned)n);
#else
    for (;;) {
        ssize_t got = read(fd, p, n);
        if (got >= 0 || errno != EINTR) return got;
    }
#endif
}
// Read at an offset. Windows has no pread, so the file's own cursor moves, and
// nothing relies on it: every sequential read passes its offset too. The
// caller holds the resource table.
static int64_t host_read_at(int fd, void *p, size_t n, uint64_t at) {
#ifdef _WIN32
    if (_lseeki64(fd, (__int64)at, SEEK_SET) < 0) return -1;
    return _read(fd, p, (unsigned)n);
#else
    for (;;) {
        ssize_t got = pread(fd, p, n, (off_t)at);
        if (got >= 0 || errno != EINTR) return got;
    }
#endif
}
static const char *host_file_size(int fd, uint64_t *size) {
#ifdef _WIN32
    struct _stat64 st;
    if (_fstat64(fd, &st)) return host_os(errno, NULL);
#else
    struct stat st;
    if (fstat(fd, &st)) return host_os(errno, NULL);
#endif
    *size = (uint64_t)st.st_size;
    return NULL;
}
// `base + offset` as one of the positions 0..size of a file (ADR 0381).
static const char *host_position(uint64_t base, int64_t offset, uint64_t size, uint64_t *at) {
    if (offset < 0 && base < 0 - (uint64_t)offset) return "position is before the start of the file";
    *at = base + (uint64_t)offset; // both are below 2^63
    return *at > size ? "position is past the end of the file" : NULL;
}
// Write everything or return the error number.
static int host_write_fd(int fd, const unsigned char *p, size_t n) {
    while (n) {
#ifdef _WIN32
        int done = _write(fd, p, n < 1u << 30 ? (unsigned)n : 1u << 30);
#else
        ssize_t done = write(fd, p, n);
        if (done < 0 && errno == EINTR) continue;
#endif
        if (done <= 0) return done ? errno : EIO;
        p += done;
        n -= (size_t)done;
    }
    return 0;
}

// Values. A handle displays as its name alone, like an interpreter handle.
static int host_bytes(Frame *f, Slot *v, U kind, const void *src, size_t n) {
    Header *h = allocate(f, n, 1);
    if (!h) return 0;
    if (n) memcpy(h->fields, src, n);
    *v = (Slot){.kind = kind, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}
static const char *host_some(Frame *f, Slot *v, U kind, const void *src, size_t n) {
    if (!host_bytes(f, v, kind, src, n)) return "allocation failed";
    v->inner = kind;
    v->kind = NICHE_OPT;
    return NULL;
}
static const char *host_record(Frame *f, const char *type, Slot *fields, size_t n, Slot *v) {
    Header *h = allocate_fixed(f, n);
    if (!h) {
        for (size_t i = 0; i < n; ++i) release(f, &fields[i]);
        return "allocation failed";
    }
    memcpy(h->fields, fields, n * sizeof(Slot));
    h->len = n;
    h->depth = 1;
    h->desc->name = type;
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = n};
    return NULL;
}
static const char *host_none(Slot *v) {
    v->kind = NICHE_OPT;
    return NULL;
}
static int host_kind(const Header *h) {
    return h->desc && h->desc->finalizer == FINAL_HOST ? (int)h->tag : -1;
}

static U host_lookup(uint64_t handle, Resource **out) {
    U index = (U)handle;
    if (!index || index > resources.n) return HOST_INVALID;
    Resource *r = resources.rows[index-1];
    if (!r->live || r->generation != (U)(handle >> 32)) return HOST_INVALID;
    *out = r;
    return HOST_OK;
}

// Take ownership of `fd` even on failure.
static const char *host_open(Frame *f, int kind, int fd, Slot *v, Resource **out) {
    host_lock();
    U index = resources.free;
    if (!index) {
        if (resources.n == resources.capacity) {
            U cap = resources.capacity ? resources.capacity : 4;
            Resource **rows = cap > UINT32_MAX/2 ? NULL
                : realloc(resources.rows, 2*(size_t)cap * sizeof *rows);
            if (!rows) goto failed;
            resources.rows = rows;
            resources.capacity = 2*cap;
        }
        Resource *row = malloc(sizeof *row);
        if (!row) goto failed;
        *row = (Resource){.generation = 1, .fd = -1};
        resources.rows[resources.n] = row;
        resources.free = index = ++resources.n;
    }
    Header *h = allocate(f, 1, sizeof(Slot));
    if (!h) goto failed;
    Resource *r = resources.rows[index-1];
    resources.free = r->next_free;
    *r = (Resource){.generation = r->generation, .live = 1, .kind = kind, .fd = fd};
    ++resources.opened;
    h->desc->name = handle_types[kind];
    h->desc->finalizer = FINAL_HOST;
    h->tag = (U)(kind);
    h->depth = 1;
    h->fields[0] = (Slot){.kind = INTEGER,
        .word = (int64_t)((uint64_t)r->generation << 32 | index)};
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    if (out) *out = r;
    host_unlock();
    return NULL;
failed:
    host_unlock();
    if (fd >= 0) host_close_fd(fd);
    return "allocation failed";
}

// Give up the file and the buffer. Every alias then sees the new state.
static void stream_end(Resource *r, int state) {
    if (r->fd >= 0) host_close_fd(r->fd);
    free(r->data);
    r->fd = -1;
    r->data = NULL;
    r->start = r->end = r->capacity = 0;
    r->state = state;
}

static const char *writer_spill(Resource *r, size_t limit);

// The last value holding the handle is gone, on a normal return or while a
// trap or exit unwinds. The row's next handle has another generation.
static void host_drop(uint64_t handle) {
    Resource *r;
#ifdef SHIKI_JOBS
    Job *job = NULL;
#endif
    host_lock();
    if (host_lookup(handle, &r) != HOST_OK) goto done;
    if (r->kind == FILE_WRITER && r->state == STREAM_OPEN) {
        // Nobody reads this failure, but an operation that releases a handle
        // may still need its own.
        char *message = host_message;
        host_message = NULL;
        writer_spill(r, grants.limit);
        free(host_message);
        host_message = message;
    }
    stream_end(r, STREAM_CLOSED);
#ifdef SHIKI_JOBS
    job = r->job;
    r->job = NULL;
#endif
    r->live = 0;
    ++resources.dropped;
    if (r->generation == UINT32_MAX) goto done; // retire the row
    ++r->generation;
    r->next_free = resources.free;
    resources.free = (U)handle;
done:
    host_unlock();
#ifdef SHIKI_JOBS
    // No other value holds the handle, so nothing else uses this job.
    if (job) shiki_job_free(job);
#endif
}

// Reserve `n` more bytes after `end`, reclaiming the consumed prefix.
static int stream_reserve(Resource *r, size_t n) {
    if (r->start && (r->start == r->end || r->start > HOST_CHUNK)) {
        memmove(r->data, r->data + r->start, r->end - r->start);
        r->end -= r->start;
        r->start = 0;
    }
    if (n <= r->capacity - r->end) return 1;
    if (n > SIZE_MAX/2 - r->end) return 0;
    size_t cap = r->capacity ? r->capacity : n;
    while (cap < r->end + n) cap *= 2;
    unsigned char *data = realloc(r->data, cap);
    if (!data) return 0;
    r->data = data;
    r->capacity = cap;
    return 1;
}
static const char *stream_append(Resource *r, const unsigned char *p, size_t n) {
    if (!stream_reserve(r, n)) return "allocation failed";
    if (n) memcpy(r->data + r->end, p, n);
    r->end += n;
    return NULL;
}

// Standard input is one position for the whole process: `Stdin` handles and
// Cli.read_line take whole lines from it, so a line that one of them left
// half read is finished by the next one. `console_line` counts the unread
// bytes of that line and `console` may hold later input as well.
static Resource console = {.fd = 0};
static size_t console_line;
static const char *console_fill(void) {
    size_t seen = 0;
    if (console_line) return NULL;
    fflush(stdout); // a prompt must be visible before the program waits
    for (;;) {
        unsigned char *p = console.data ? console.data + console.start : NULL;
        size_t n = console.end - console.start;
        unsigned char *lf = n > seen ? memchr(p + seen, '\n', n - seen) : NULL;
        if (lf) { console_line = (size_t)(lf - p) + 1; break; }
        seen = n;
        if (n > 64*MIB) return "line exceeds 67108864 bytes";
        if (!stream_reserve(&console, HOST_CHUNK)) return "allocation failed";
        int64_t got = host_read_fd(0, console.data + console.end, HOST_CHUNK);
        if (got < 0) return host_os(errno, NULL);
        if (!got) { console_line = n; break; }
        console.end += (size_t)got;
    }
    if (!host_utf8(console.data + console.start, console_line)) {
        console.start += console_line;
        console_line = 0;
        return "stream did not contain valid UTF-8";
    }
    return NULL;
}

// The unread bytes at hand. An empty window means the end of the stream.
static const char *stream_window(Resource *r, const unsigned char **p, size_t *n) {
    const char *error = NULL;
    if (r->kind == STDIN_STREAM) {
        error = console_fill();
        r = &console;
        *n = console_line;
    } else {
        if (r->start == r->end && r->fd >= 0) {
            if (!stream_reserve(r, HOST_CHUNK)) return "allocation failed";
            int64_t got = host_read_at(r->fd, r->data, HOST_CHUNK, r->position);
            if (got < 0) return host_os(errno, NULL);
            r->end = (size_t)got;
            r->position += (uint64_t)got;
        }
        *n = r->end - r->start;
    }
    *p = r->data + (r->data ? r->start : 0);
    return error;
}
static void stream_consume(Resource *r, size_t n) {
    if (r->kind == STDIN_STREAM) { console.start += n; console_line -= n; }
    else r->start += n;
}

typedef struct {
    unsigned char *p;
    size_t n, capacity;
} Bytes;
static int bytes_add(Bytes *b, const unsigned char *p, size_t n) {
    if (n > b->capacity - b->n) {
        size_t cap = b->capacity ? b->capacity : 256;
        while (cap < b->n + n) cap *= 2;
        unsigned char *larger = realloc(b->p, cap);
        if (!larger) return 0;
        b->p = larger;
        b->capacity = cap;
    }
    if (n) memcpy(b->p + b->n, p, n);
    b->n += n;
    return 1;
}

// Read through the delimiter without consuming more than `cap` bytes.
// `found` is 0 at the end of the stream or after `cap` bytes without one.
static const char *stream_scan(Resource *r, int delimiter, size_t cap, Bytes *out, int *found) {
    *found = 0;
    while (out->n < cap) {
        const unsigned char *p;
        size_t n;
        const char *error = stream_window(r, &p, &n);
        if (error || !n) return error;
        if (n > cap - out->n) n = cap - out->n;
        const unsigned char *hit = memchr(p, delimiter, n);
        if (hit) n = (size_t)(hit - p) + 1;
        if (!bytes_add(out, p, n)) return "allocation failed";
        stream_consume(r, n);
        if (hit) { *found = 1; return NULL; }
    }
    return NULL;
}

static size_t without_line_end(const Bytes *b) {
    size_t n = b->n;
    if (n && b->p[n-1] == '\n' && --n && b->p[n-1] == '\r') --n;
    return n;
}

static size_t chunk_limit(void) {
    return grants.limit < 16*MIB ? grants.limit : 16*MIB;
}

// Io.read, Io.read_until and Io.read_line on any readable stream. A size or
// delimiter outside its range leaves the stream open, a failed read closes it.
static const char *stream_read(Frame *f, Resource *r, const char *name, Slot a, Slot b, Slot *v) {
    size_t limit = grants.limit;
    if (!strcmp(name, "Io.read")) {
        if (a.word < 1) return "expected a positive read size";
        const unsigned char *p;
        size_t n, size = chunk_limit();
        const char *error = stream_window(r, &p, &n);
        if (error) { stream_end(r, STREAM_CLOSED); return error; }
        if (!n) return host_none(v);
        if (n > size) n = size;
        if ((uint64_t)a.word < n) n = (size_t)a.word;
        error = host_some(f, v, BYTE_ARRAY, p, n);
        if (!error) stream_consume(r, n);
        return error;
    }
    int found, line = !strcmp(name, "Io.read_line");
    size_t cap = limit+2; // two more bytes may belong to a CRLF
    if (!line) {
        if (a.word < 0 || a.word > 255) return "expected a delimiter byte of 0..255";
        cap = chunk_limit();
        if (b.word < 1 || (uint64_t)b.word > cap)
            return host_error("expected a read size of 1..%zu", cap);
        cap = (size_t)b.word;
    }
    Bytes data = {0};
    const char *error = stream_scan(r, line ? '\n' : (int)a.word, cap, &data, &found);
    size_t n = line ? without_line_end(&data) : data.n;
    if (!error && !data.n) error = host_none(v);
    else if (!error) {
        if (line && ((!found && data.n == cap) || n > limit))
            error = host_error("line exceeds %zu bytes", limit);
        else if (!line && !found && data.n == cap)
            error = host_error("delimiter not found within %zu bytes", cap);
        else if (line && !host_utf8(data.p, n)) error = "invalid UTF-8 line";
        else error = host_some(f, v, line ? TEXT : BYTE_ARRAY, data.p, n);
    }
    free(data.p);
    if (error) stream_end(r, STREAM_CLOSED);
    return error;
}

// UTF-8 text or an Array[Int] of bytes, without a copy when it is packed.
static const char *host_data(Slot v, const unsigned char **p, size_t *n, unsigned char **owned) {
    *owned = NULL;
    *p = v.ptr;
    *n = v.u.len;
    if (v.kind == TEXT) return NULL;
    if (*n > 16*MIB) return "byte limit exceeded";
    if (v.kind == BYTE_ARRAY) return NULL;
    if (!(*owned = malloc(*n ? *n : 1))) return "allocation failed";
    for (size_t i = 0; i < *n; ++i) {
        int64_t byte = array_item(v, i).word;
        if (byte < 0 || byte > 255) { free(*owned); *owned = NULL; return "byte outside 0..255"; }
        (*owned)[i] = (unsigned char)byte;
    }
    *p = *owned;
    return NULL;
}

// Compare with the file's size now, not one cached at open time, so other
// writers of the same file count.
static const char *writer_fits(Resource *r, size_t extra, size_t limit, int *fits) {
    uint64_t disk, pending = (uint64_t)r->end + extra;
    const char *error = host_file_size(r->fd, &disk);
    if (error) return error;
    uint64_t end = (r->append ? disk : r->position) + pending;
    if (end < disk) end = disk;
    *fits = end <= limit;
    return NULL;
}
static const char *writer_spill(Resource *r, size_t limit) {
    if (!r->end) return NULL;
    int fits = 0;
    const char *error = writer_fits(r, 0, limit, &fits);
    if (!error && !fits) error = host_error("file would exceed %zu bytes", limit);
    if (!error) {
        int code = host_write_fd(r->fd, r->data, r->end);
        if (code) error = host_os(code, NULL);
    }
    if (error) { // nothing retries later
        stream_end(r, STREAM_CLOSED);
        return error;
    }
    r->position += r->end;
    r->end = 0;
    return NULL;
}
static const char *writer_call(Resource *r, const char *name, Slot data) {
    size_t limit = grants.limit, n;
    if (strcmp(name, "Io.write")) return writer_spill(r, limit);
    const unsigned char *p;
    unsigned char *owned;
    int fits = 0;
    const char *error = host_data(data, &p, &n, &owned);
    if (error) return error;
    error = writer_fits(r, n, limit, &fits);
    if (error) stream_end(r, STREAM_CLOSED);
    else if (!fits) error = host_error("file would exceed %zu bytes", limit);
    else if (!(error = stream_append(r, p, n)) && r->end >= HOST_CHUNK) error = writer_spill(r, limit);
    free(owned);
    return error;
}

static const char *console_write(FILE *file, const char *name, Slot data) {
    int relayed = 0;
#ifdef SHIKI_TASKS
    relayed = file == stdout && task_running();
#endif
    if (!strcmp(name, "Io.write")) {
        const unsigned char *p;
        size_t n;
        unsigned char *owned;
        const char *error = host_data(data, &p, &n, &owned);
        if (error) return error;
        errno = 0;
#ifdef SHIKI_TASKS
        if (relayed && task_relay(p, n)) error = host_os(errno ? errno : EIO, NULL);
        if (relayed) { free(owned); return error; }
#endif
        if (n && fwrite(p, 1, n, file) != n) error = host_os(errno, NULL);
        free(owned);
        if (error || file == stdout) return error;
    }
    return !relayed && fflush(file) ? host_os(errno, NULL) : NULL;
}

static const char *host_stream(Frame *f, Resource *r, const char *name, Slot a, Slot b, Slot *v) {
    const char *error;
    if (!strcmp(name, "Io.close")) {
        error = r->kind == FILE_WRITER && r->state == STREAM_OPEN
              ? writer_spill(r, grants.limit) : NULL;
        stream_end(r, STREAM_CLOSED);
        return error;
    }
    if (r->state == STREAM_CLOSED) return "stream closed";
    switch (r->kind) {
    case FILE_WRITER: return writer_call(r, name, a);
    case STDOUT_STREAM: return console_write(stdout, name, a);
    case STDERR_STREAM: return console_write(stderr, name, a);
    case FILE_READER:
        if (r->state == STREAM_END) return host_none(v);
        error = stream_read(f, r, name, a, b, v);
        // The file stays open: a seek leaves the end again.
        if (!error && !v->owner) r->state = STREAM_END;
        return error;
    case BYTE_BUFFER:
        if (!strcmp(name, "Io.flush")) return NULL;
        if (!strcmp(name, "Io.contents")) {
            size_t n = r->end - r->start;
            if (n > 16*MIB) return "byte limit exceeded";
            return host_bytes(f, v, BYTE_ARRAY, n ? r->data + r->start : NULL, n)
                 ? NULL : "allocation failed";
        }
        if (!strcmp(name, "Io.write")) {
            const unsigned char *p;
            size_t n;
            unsigned char *owned;
            if ((error = host_data(a, &p, &n, &owned))) return error;
            if (n > grants.limit || r->end - r->start > grants.limit - n)
                error = host_error("buffer would exceed %u bytes", grants.limit);
            else error = stream_append(r, p, n);
            free(owned);
            return error;
        }
    }
    return stream_read(f, r, name, a, b, v);
}

// Fs.read_at, Fs.seek and Fs.position. No failure closes the reader.
static const char *reader_random(Frame *f, Resource *r, const char *name, Slot a, Slot b, Slot *v) {
    if (r->state == STREAM_CLOSED) return "stream closed";
    // What was read ahead has not been consumed yet.
    uint64_t current = r->position - (r->end - r->start), size, at;
    if (!strcmp(name, "Fs.position")) {
        *v = (Slot){.kind = INTEGER, .word = (int64_t)current};
        return NULL;
    }
    const char *error;
    if (!strcmp(name, "Fs.seek")) {
        if ((error = host_file_size(r->fd, &size))) return error;
        uint64_t base;
        if (a.u.len == 5 && !memcmp(a.ptr, "start", 5)) base = 0;
        else if (a.u.len == 7 && !memcmp(a.ptr, "current", 7)) base = current;
        else if (a.u.len == 3 && !memcmp(a.ptr, "end", 3)) base = size;
        else return "expected a seek origin of start, current or end";
        if ((error = host_position(base, b.word, size, &at))) return error;
        r->start = r->end = 0;
        r->position = at;
        r->state = STREAM_OPEN;
        *v = (Slot){.kind = INTEGER, .word = (int64_t)at};
        return NULL;
    }
    size_t limit = chunk_limit(), n = 0;
    if (b.word < 1 || (uint64_t)b.word > limit)
        return host_error("expected a read size of 1..%zu", limit);
    if ((error = host_file_size(r->fd, &size)) || (error = host_position(0, a.word, size, &at))) return error;
    size_t want = size-at < (uint64_t)b.word ? (size_t)(size-at) : (size_t)b.word;
    Header *h = allocate(f, want, 1);
    if (!h) return "allocation failed";
    *v = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields};
    while (n < want) {
        int64_t got = host_read_at(r->fd, (unsigned char *)h->fields + n, want-n, at+n);
        if (got < 0) return host_os(errno, NULL);
        if (!got) break;
        n += (size_t)got;
    }
    v->u.len = n;
    return NULL;
}

static const char *host_read_line(Frame *f, Slot *v) {
    // Finishing a line that a byte read split can start inside a scalar.
    const char *error = console_fill();
    if (error) return error;
    if (!console_line) return host_none(v);
    Bytes line = {console.data + console.start, console_line, 0};
    size_t n = without_line_end(&line);
    error = host_utf8(line.p, n) ? host_some(f, v, TEXT, line.p, n) : "invalid UTF-8 line";
    console.start += console_line;
    console_line = 0;
    return error;
}

// Fs.lines: at most `limit` bytes per line, before looking for its end.
static const char *lines_next(Frame *f, Resource *r, Slot *v) {
    size_t limit = grants.limit;
    int found;
    Bytes line = {0};
    const char *error = stream_scan(r, '\n', limit+2, &line, &found);
    if (!error && !line.n) { free(line.p); return host_none(v); }
    size_t n = without_line_end(&line);
    if (!error) error = host_text_size(n, limit);
    if (!error) error = host_utf8(line.p, n) ? host_some(f, v, TEXT, line.p, n) : "invalid UTF-8";
    free(line.p);
    return error;
}

// Fs.csv. The scan finds the LF that ends a record: one outside quotes, where
// a quote opens a cell only at its first byte (RFC 4180).
typedef struct {
    enum { FIELD_START, UNQUOTED, QUOTED, QUOTED_END } state;
    unsigned char delimiter[4], quote;
    size_t width, matched;
} CsvScan;
static size_t utf8_encode(U c, unsigned char *out) {
    if (c < 128) { out[0] = (unsigned char)c; return 1; }
    size_t n = c < 2048 ? 2 : c < 65536 ? 3 : 4;
    for (size_t i = n; --i; c >>= 6) out[i] = (unsigned char)(128 | (c & 63));
    out[0] = (unsigned char)((n == 2 ? 192 : n == 3 ? 224 : 240) | c);
    return n;
}
static int csv_step(CsvScan *s, unsigned char b) {
    if (s->state == QUOTED) {
        if (b == s->quote) s->state = QUOTED_END;
        return 0;
    }
    if (s->state != UNQUOTED && b == s->quote) { s->state = QUOTED; return 0; }
    if (b == '\n') return 1;
    if (s->state != UNQUOTED) s->matched = 0;
    s->state = UNQUOTED;
    if (b == s->delimiter[s->matched]) {
        if (++s->matched == s->width) { s->matched = 0; s->state = FIELD_START; }
    } else s->matched = b == s->delimiter[0];
    return 0;
}

static const char *csv_scan(Resource *r, size_t limit, Bytes *data) {
    static const unsigned char bom[] = {0xef, 0xbb, 0xbf};
    CsvScan scan = {FIELD_START, {0}, r->quote, 0, 0};
    scan.width = utf8_encode(r->delimiter, scan.delimiter);
    size_t skipped = r->records ? 3 : 0;
    // Two bytes may belong to a CRLF and three to a leading BOM.
    size_t slack = r->records ? 2 : 5;
    for (int ended = 0; !ended;) {
        const unsigned char *p;
        size_t n, used = 0;
        const char *error = stream_window(r, &p, &n);
        if (error || !n) return error;
        while (used < n && !ended) {
            unsigned char b = p[used++];
            if (skipped < 3) {
                if (b == bom[skipped]) { ++skipped; continue; }
                for (size_t i = 0; i < skipped; ++i) csv_step(&scan, bom[i]);
                skipped = 3;
            }
            ended = csv_step(&scan, b);
        }
        if (data->n + used > limit + slack)
            return host_error("CSV record %zu exceeds %zu bytes", r->records+1, limit);
        if (!bytes_add(data, p, used)) return "allocation failed";
        stream_consume(r, used);
    }
    return NULL;
}

// One cell from `*at`. A doubled quote inside quotes stands for itself; an
// unquoted empty cell is None.
static const char *csv_cell(Frame *f, const Resource *r, const unsigned char *p, size_t n,
                            size_t *at, const unsigned char *delimiter, size_t width, Slot *v) {
    size_t i = *at;
    if (i < n && p[i] == r->quote) {
        Bytes cell = {0};
        const char *error = NULL;
        for (size_t start = ++i;; ++i) {
            if (i == n) { error = "unexpected end of input"; break; }
            if (p[i] != r->quote) continue;
            int doubled = i+1 < n && p[i+1] == r->quote;
            if (!bytes_add(&cell, p+start, i-start + (size_t)doubled)) { error = "allocation failed"; break; }
            ++i;
            if (!doubled) break;
            start = i+1;
        }
        *at = i;
        if (!error) error = host_some(f, v, TEXT, cell.p, cell.n);
        free(cell.p);
        return error;
    }
    while (i < n && p[i] != '\r' && p[i] != '\n' && p[i] != r->quote &&
           !(n-i >= width && !memcmp(p+i, delimiter, width))) ++i;
    size_t start = *at;
    *at = i;
    return i == start ? host_none(v) : host_some(f, v, TEXT, p+start, i-start);
}

static const char *csv_record(Frame *f, Resource *r, const unsigned char *p, size_t n, Slot *v) {
    unsigned char delimiter[4];
    size_t width = utf8_encode(r->delimiter, delimiter), at = 0;
    Header *h = allocate(f, 8, sizeof(Slot));
    if (!h) return "allocation failed";
    h->depth = 2;
    *v = (Slot){.kind = NICHE_OPT, .inner = ARRAY, .owner = h, .ptr = h->fields};
    for (;;) {
        if (h->len == 65536) return "too many columns";
        if (h->len == buffer(h)->capacity) {
            Slot *larger = realloc(h->fields, 2*buffer(h)->capacity * sizeof(Slot));
            if (!larger) return "allocation failed";
            memset(larger + buffer(h)->capacity, 0, buffer(h)->capacity * sizeof(Slot));
            v->ptr = h->fields = larger;
            buffer(h)->capacity *= 2;
        }
        const char *error = csv_cell(f, r, p, n, &at, delimiter, width, &h->fields[h->len]);
        if (error) return error;
        v->u.len = ++h->len;
        if (n-at >= width && !memcmp(p+at, delimiter, width)) { at += width; continue; }
        if (at < n && p[at] == '\r') {
            if (++at == n || p[at] != '\n') return "expected LF after CR";
            ++at;
        } else if (at < n && p[at] == '\n') ++at;
        else if (at < n) return "unexpected quote or data after closing quote";
        return at < n ? "unexpected data after record" : NULL;
    }
}

static const char *records_next(Frame *f, Resource *r, Slot *v) {
    size_t limit = grants.limit;
    Bytes data = {0};
    const char *error = csv_scan(r, limit, &data);
    size_t start = !r->records && data.n >= 3 && !memcmp(data.p, "\xef\xbb\xbf", 3) ? 3 : 0;
    if (!error && data.n == start) error = host_none(v);
    else if (!error) {
        size_t record = ++r->records;
        Bytes body = {data.p+start, data.n-start, 0};
        if (without_line_end(&body) > limit)
            error = host_error("CSV record %zu exceeds %zu bytes", record, limit);
        else if (!host_utf8(body.p, body.n))
            error = host_error("CSV record %zu: invalid UTF-8", record);
        else if ((error = csv_record(f, r, body.p, body.n, v)))
            error = host_error("CSV record %zu: %s", record, error);
    }
    free(data.p);
    return error;
}

static const char *host_cursor(Frame *f, Resource *r, const char *name, Slot *v) {
    if (!strncmp(name, "Fs.close", 8)) { stream_end(r, STREAM_CLOSED); return NULL; }
    if (r->state == STREAM_CLOSED) return "file stream closed";
    if (r->state == STREAM_END) return host_none(v);
    const char *error = r->kind == FILE_LINES ? lines_next(f, r, v) : records_next(f, r, v);
    if (error || !v->owner) stream_end(r, error ? STREAM_CLOSED : STREAM_END);
    return error;
}

static void resources_finish(int counted) {
    if (counted && resources.opened)
        fprintf(stderr, "host_open_count=%zu host_drop_count=%zu\n", resources.opened, resources.dropped);
    for (U i = 0; i < resources.n; ++i) {
        stream_end(resources.rows[i], STREAM_CLOSED);
#ifdef SHIKI_JOBS
        if (resources.rows[i]->job) shiki_job_free(resources.rows[i]->job);
#endif
        free(resources.rows[i]);
    }
    free(resources.rows);
    memset(&resources, 0, sizeof resources);
    free(console.data);
    console = (Resource){.fd = 0};
    console_line = 0;
    free(host_message);
    host_message = NULL;
}
#endif
#if defined(SHIKI_USER_HOST) && defined(_WIN32)
// ADR 0450. Only policy roots use ambient paths. All guest names passed
// to NT are single, counted components relative to a live directory.
#define BOOLEAN WinBoolean
#define VARIANT WinVariant
#include <winternl.h>
#undef VARIANT
#undef BOOLEAN
#ifdef _MSC_VER
#pragma comment(lib, "ntdll.lib")
#endif
NTSYSAPI NTSTATUS NTAPI NtSetInformationFile(HANDLE, PIO_STATUS_BLOCK, PVOID, ULONG,
                                             FILE_INFORMATION_CLASS);
typedef struct {
    ULONG flags;
    HANDLE parent;
    ULONG bytes;
    WCHAR name[256];
} WinRename;
typedef char WinRenameOffset[offsetof(WinRename, name) == offsetof(FILE_RENAME_INFO, FileName) ? 1 : -1];

enum { WIN_RW = FILE_SHARE_READ | FILE_SHARE_WRITE, WIN_ALL = WIN_RW | FILE_SHARE_DELETE };
#define WIN_MISSING(s) ((ULONG)(s) == 0xc0000034u || (ULONG)(s) == 0xc000003au)
#define WIN_COLLISION ((NTSTATUS)0xc0000035u)
#define WIN_DENIED ((NTSTATUS)0xc0000022u)
#define WIN_SHARING ((NTSTATUS)0xc0000043u)
#define WIN_INVALID ((NTSTATUS)0xc0000033u)
#define WIN_NOT_DIR ((NTSTATUS)0xc0000103u)
static const char win_path_error[] = "expected a relative path inside the granted directory";
static const char *win_os(NTSTATUS s, const char *shown) {
    int code;
    if (!s) return NULL;
    switch ((ULONG)s) {
    case 0xc0000033u: return win_path_error;
    case 0xc0000034u: case 0xc000003au: code = ENOENT; break;
    case 0xc0000035u: code = EEXIST; break;
    case 0xc00000bau: code = EISDIR; break; // DOS translation loses this distinction
    case 0xc0000103u: code = ENOTDIR; break;
    case 0xc0000101u: code = ENOTEMPTY; break;
    case 0xc0000280u: case 0xc000050bu: // converted parent or reparse
    case 0xc0000043u: case 0xc0000056u: case 0xc0000121u:
    case 0xc00000d4u: case 0xc0000022u: code = EACCES; break;
    default:
        return host_error("%s (os error %lu)", shown ? shown : "file operation failed",
                          RtlNtStatusToDosError(s));
    }
    return shown ? host_os(code, shown) : "permission denied";
}

static HANDLE win_roots[ROOTS];
static int win_refs;
static char *normal_path(const char *);
static int host_granted(int root) { return win_roots[root] != NULL; }
static int win_name(const WCHAR *s, size_t n) {
    if (!n || n > 255 || s[n-1] == L'.' || s[n-1] == L' ') return 0;
    size_t stem = n;
    for (size_t i = 0; i < n; ++i) {
        if (s[i] < 32 || wcschr(L"<>:\"/\\|?*", s[i])) return 0;
        if (s[i] == L'.' && stem == n) stem = i;
    }
    while (stem && s[stem-1] == L' ') --stem;
    static const WCHAR *const devices[] = {L"CON", L"NUL", L"AUX", L"PRN", L"CONIN$", L"CONOUT$"};
    for (size_t i = 0; i < sizeof devices / sizeof *devices; ++i)
        if (stem && CompareStringOrdinal(s, (int)stem, devices[i], -1, TRUE) == CSTR_EQUAL) return 0;
    return !(stem == 4 && wcschr(L"123456789\xb9\xb2\xb3", s[3]) &&
        (CompareStringOrdinal(s, 3, L"COM", 3, TRUE) == CSTR_EQUAL ||
         CompareStringOrdinal(s, 3, L"LPT", 3, TRUE) == CSTR_EQUAL));
}
static WCHAR *win_path(const char *path) {
    if (!relative_path(path)) return NULL;
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    WCHAR *w = n > 0 ? malloc((size_t)n * sizeof *w) : NULL;
    if (!w || !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, w, n)) {
        free(w); return NULL;
    }
    for (WCHAR *p = w; *p;) {
        size_t len = wcscspn(p, L"/");
        if (len && !(len == 1 && *p == L'.') && !win_name(p, len)) { free(w); return NULL; }
        p += len + (p[len] != 0);
    }
    return w;
}
typedef struct {
    FILE_ATTRIBUTE_TAG_INFO attr;
    FILE_STANDARD_INFO info;
    FILE_ID_INFO id;
} WinInfo;
static int win_query_info(HANDLE h, WinInfo *a) {
    return GetFileType(h) == FILE_TYPE_DISK &&
        GetFileInformationByHandleEx(h, FileAttributeTagInfo, &a->attr, sizeof a->attr) &&
        GetFileInformationByHandleEx(h, FileStandardInfo, &a->info, sizeof a->info) &&
        GetFileInformationByHandleEx(h, FileIdInfo, &a->id, sizeof a->id);
}
static int win_info(HANDLE h, WinInfo *a) {
    return win_query_info(h, a) && !a->info.DeletePending;
}
static int win_link(const WinInfo *a) { return !!(a->attr.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT); }
static int win_same(const FILE_ID_INFO *a, const FILE_ID_INFO *b) {
    return a->VolumeSerialNumber == b->VolumeSerialNumber && !memcmp(&a->FileId, &b->FileId, sizeof a->FileId);
}

static int open_root(int root, const char *path) {
    if (grants.unified) {
        for (int i = 0; i < root; ++i)
            if (win_roots[i]) { win_roots[root] = win_roots[i]; return 1; }
    }
    if (grants.temp) {
        WCHAR *area = win_path(grants.temp);
        if (!area) return 0;
        free(area);
    }
    WCHAR wide[32768], volume[64], final[32768];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, 32768) ||
        wide[0] == L'\\' || wide[0] == L'/' ||
        (wide[0] && wide[1] == L':' && wide[2] != L'\\' && wide[2] != L'/')) return 0;
    HANDLE h = CreateFileW(wide, FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                           WIN_RW, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    WinInfo a;
    DWORD len = GetFinalPathNameByHandleW(h, final, 32768, VOLUME_NAME_GUID);
    int local = len && len < 32768 && !wcsncmp(final, L"\\\\?\\Volume{", 11) &&
        GetVolumeInformationByHandleW(h, NULL, 0, NULL, NULL, NULL, volume, 64);
    int mutate = root != READ_ROOT || (grants.unified && (grants.root[CREATE_ROOT] ||
                 grants.root[MODIFY_ROOT] || grants.temp));
    if (!local || (_wcsicmp(volume, L"NTFS") && (mutate || _wcsicmp(volume, L"ReFS"))) ||
        !win_info(h, &a) || win_link(&a) || !a.info.Directory) {
        fputs(mutate ? "Windows file mutation requires local NTFS\n" :
                       "Windows read root lacks safe handle support\n", stderr);
        CloseHandle(h);
        return 0;
    }
    if (root == READ_ROOT) win_refs = !_wcsicmp(volume, L"ReFS");
    win_roots[root] = h;
    return 1;
}
static int win_inside(HANDLE h) {
    WCHAR base[32768], dest[32768];
    DWORD n = GetFinalPathNameByHandleW(win_roots[READ_ROOT], base, 32768, VOLUME_NAME_GUID);
    DWORD m = GetFinalPathNameByHandleW(h, dest, 32768, VOLUME_NAME_GUID);
    return n && n < 32768 && m >= n && m < 32768 && !wcsncmp(base, dest, n) &&
        (n == m || base[n-1] == L'\\' || dest[n] == L'\\');
}

// The only empty name here reopens the already checked root for listing.
static NTSTATUS win_open(HANDLE parent, const WCHAR *leaf, ACCESS_MASK access, ULONG share,
                         ULONG disp, ULONG type, PSECURITY_DESCRIPTOR sd, HANDLE *out) {
    if (!parent || (*leaf ? !win_name(leaf, wcslen(leaf)) : disp != FILE_OPEN)) return WIN_INVALID;
    USHORT bytes = (USHORT)(wcslen(leaf) * sizeof(WCHAR));
    UNICODE_STRING name = {bytes, bytes, (PWSTR)leaf};
    OBJECT_ATTRIBUTES oa = {sizeof oa, parent, &name, OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE, sd, NULL};
    IO_STATUS_BLOCK io = {0};
    HANDLE h = NULL;
    NTSTATUS s = NtCreateFile(&h, access | FILE_READ_ATTRIBUTES | SYNCHRONIZE, &oa, &io,
        NULL, 0, share, disp, type | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT, NULL, 0);
    if (s) return s;
    if (io.Information != (disp == FILE_CREATE ? FILE_CREATED : FILE_OPENED)) {
        CloseHandle(h); return WIN_DENIED;
    }
    *out = h;
    return 0;
}
typedef struct {
    HANDLE root, parent;
    HANDLE *chain;
    size_t depth;
    WCHAR *path, *leaf;
    int directory, dot, read;
} WinPlace;
static void win_close(WinPlace *p) {
    while (p->depth) CloseHandle(p->chain[--p->depth]);
    free(p->chain);
    free(p->path);
}
static NTSTATUS win_existing(HANDLE parent, const WCHAR *leaf, ACCESS_MASK access, ULONG share,
                             ULONG type, int links, HANDLE *out, WinInfo *a) {
    // During a concurrent POSIX replacement NTFS can briefly report a
    // missing leaf, or unlink a file between open and the information query.
    // Only retry regular reads and replacement inspections. Each retry is
    // another no-follow open against the same pinned parent.
    int retry = type == FILE_NON_DIRECTORY_FILE && share == WIN_ALL &&
                (access == FILE_READ_DATA || access == READ_CONTROL);
    for (int attempt = 0; ; ++attempt) {
        HANDLE h;
        NTSTATUS s = win_open(parent, leaf, access, share, FILE_OPEN, type, NULL, &h);
        if (s) {
            if (!retry || attempt == 4 || !WIN_MISSING(s)) return s;
            Sleep(0);
            continue;
        }
        if (!win_query_info(h, a) || (!links && win_link(a))) { CloseHandle(h); return WIN_DENIED; }
        // A successful no-follow NTFS data open already owns a readable
        // snapshot. POSIX rename may have removed its last link before
        // this query. Reopening can starve readers under continuous writes.
        int unlinked_read = retry && access == FILE_READ_DATA && !win_refs &&
                            !a->info.Directory && !a->info.NumberOfLinks;
        if (!a->info.DeletePending || unlinked_read) { *out = h; return 0; }
        CloseHandle(h);
        if (!retry || attempt == 4) return WIN_DENIED;
        Sleep(1u << attempt);
    }
}
static NTSTATUS win_walk(int root, const char *path, WinPlace *p) {
    memset(p, 0, sizeof *p);
    p->read = root == READ_ROOT;
    p->root = p->parent = win_roots[root];
    if (!(p->path = win_path(path))) return WIN_INVALID;
    size_t count = 1;
    for (WCHAR *w = p->path; *w; ++w) count += *w == L'/';
    p->chain = calloc(count, sizeof(HANDLE));
    if (!p->chain) return WIN_DENIED;
    for (WCHAR *at = p->path; *at;) {
        WCHAR *end = at + wcscspn(at, L"/");
        p->directory = *end != 0;
        if (*end) *end++ = 0;
        if (!*at || !wcscmp(at, L".")) {
            p->directory = 1;
            p->dot |= !!*at;
        } else {
            if (p->leaf) {
                WinInfo a;
                HANDLE h;
                NTSTATUS s = win_existing(p->parent, p->leaf, FILE_TRAVERSE, WIN_RW,
                                          FILE_DIRECTORY_FILE, 0, &h, &a);
                if (s) return s;
                p->chain[p->depth++] = p->parent = h;
                if (p->read && win_refs && !win_inside(h)) return WIN_DENIED;
            }
            p->leaf = at;
            p->dot = 0;
        }
        at = end;
    }
    if (!p->leaf) p->leaf = p->path + wcslen(p->path);
    return 0;
}
static NTSTATUS win_leaf(WinPlace *p, ACCESS_MASK access, ULONG share, ULONG type, int inspect,
                         HANDLE *h, WinInfo *a) {
    NTSTATUS s = win_existing(p->parent, p->leaf, access, share, type,
                              inspect && !p->directory, h, a);
    if (s) return s;
    if (p->read && win_refs && !win_inside(*h)) s = WIN_DENIED;
    else if (p->directory && !a->info.Directory) s = WIN_NOT_DIR;
    if (s) { CloseHandle(*h); *h = NULL; }
    return s;
}
static const char *files_open(char *path, const char *shown, int *fd) {
    WinPlace p;
    WinInfo a;
    HANDLE h = NULL;
    host_lock();
    NTSTATUS s = win_walk(READ_ROOT, path, &p);
    if (!s) s = win_leaf(&p, FILE_READ_DATA, WIN_ALL, FILE_NON_DIRECTORY_FILE, 0, &h, &a);
    win_close(&p);
    host_unlock();
    if (s) return (ULONG)s == 0xc00000bau ? "expected a regular file" : win_os(s, shown);
    *fd = _open_osfhandle((intptr_t)h, _O_BINARY | _O_RDONLY | _O_NOINHERIT);
    if (*fd < 0) { CloseHandle(h); return host_os(errno, shown); }
    return NULL;
}
static const char *files_exists(char *path, const char *shown, int *found) {
    WinPlace p;
    WinInfo a;
    HANDLE h = NULL;
    host_lock();
    NTSTATUS s = win_walk(READ_ROOT, path, &p);
    if (!s) s = win_leaf(&p, 0, WIN_ALL, 0, 1, &h, &a);
    if (h) CloseHandle(h);
    win_close(&p);
    host_unlock();
    *found = !s;
    return WIN_MISSING(s) ? NULL : win_os(s, shown);
}

typedef struct {
    unsigned char *buffer;
    DWORD offset;
    int restart;
} WinCursor;
// Enumeration returns counted strings, without a terminator. A fresh
// handle per walk keeps directory cursors independent.
static const char *win_next(WinCursor *c, HANDLE h, WCHAR name[256], int *more) {
    enum { CAP = 65536 };
    *more = 0;
    if (!c->buffer) {
        if (!(c->buffer = malloc(CAP))) return "allocation failed";
        c->restart = 1;
    }
    for (;;) {
        if (!c->offset && !GetFileInformationByHandleEx(h,
                c->restart ? FileIdBothDirectoryRestartInfo : FileIdBothDirectoryInfo,
                c->buffer, CAP)) {
            DWORD e = GetLastError();
            return e == ERROR_NO_MORE_FILES ? NULL : "directory enumeration failed";
        }
        c->restart = 0;
        DWORD left = CAP - c->offset;
        size_t header = offsetof(FILE_ID_BOTH_DIR_INFO, FileName);
        if (left < header) return "invalid directory entry";
        FILE_ID_BOTH_DIR_INFO *entry = (FILE_ID_BOTH_DIR_INFO *)(c->buffer+c->offset);
        DWORD len = entry->FileNameLength, next = entry->NextEntryOffset;
        if (!len || len > 510 || len % 2 || header+len > left ||
            (next && (next < header+len || next >= left || next % 8))) return "invalid directory entry";
        c->offset = next ? c->offset+next : 0;
        memcpy(name, entry->FileName, len);
        name[len/2] = 0;
        if (wcslen(name) != len/2) return "invalid directory entry";
        if (!wcscmp(name, L".") || !wcscmp(name, L"..")) continue;
        *more = 1;
        return NULL;
    }
}
static int win_compare(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}
static const char *win_list(Frame *f, HANDLE h, Slot *v) {
    WinCursor c = {0};
    WCHAR wide[256];
    size_t n = 0;
    char **names = calloc(16384, sizeof *names);
    if (!names) return "allocation failed";
    const char *error = NULL;
    for (;;) {
        int more;
        error = win_next(&c, h, wide, &more);
        if (error || !more) break;
        if (n == 16384) { error = "directory exceeds 16384 entries"; break; }
        char text[1024];
        int len = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, text, sizeof text, NULL, NULL);
        if (!len) { error = "file name is not UTF-8"; break; }
        if (!(names[n] = host_copy(text, (size_t)len-1))) { error = "allocation failed"; break; }
        ++n;
    }
    free(c.buffer);
    if (!error) {
        qsort(names, n, sizeof *names, win_compare);
        Header *a = allocate(f, n, sizeof(Slot));
        if (!a) error = "allocation failed";
        else {
            a->depth = 1;
            a->len = n;
            *v = (Slot){.kind = ARRAY, .owner = a, .ptr = a->fields, .u.len = n};
            for (size_t i = 0; i < n && !error; ++i)
                if (!host_bytes(f, &a->fields[i], TEXT, names[i], strlen(names[i]))) error = "allocation failed";
        }
    }
    while (n) free(names[--n]);
    free(names);
    return error;
}
static const char *win_metadata(Frame *f, HANDLE h, const WinInfo *a, Slot *v) {
    static const char type[] = "FileMetadata\0000\0kind\0002\0modified_ms\0001\0size\0";
    FILE_BASIC_INFO b;
    if (!GetFileInformationByHandleEx(h, FileBasicInfo, &b, sizeof b) ||
        b.LastWriteTime.QuadPart < 0 || a->info.EndOfFile.QuadPart < 0) return "invalid file metadata";
    const char *kind = win_link(a) ? (a->attr.ReparseTag & 0x20000000 ? "symlink" : "other")
                                  : a->info.Directory ? "directory" : "file";
    int64_t ms = (b.LastWriteTime.QuadPart - INT64_C(116444736000000000)) / 10000;
    Slot fields[3] = {{0}, {.kind = INTEGER, .word = a->info.EndOfFile.QuadPart},
                      {.kind = INTEGER, .word = ms}};
    if (!host_bytes(f, &fields[0], TEXT, kind, strlen(kind))) return "allocation failed";
    return host_record(f, type, fields, 3, v);
}

// Extended disposition removes this name on close, even with an open reader.
static NTSTATUS win_delete(HANDLE h) {
    IO_STATUS_BLOCK io;
    ULONG flags = 0x13; // DELETE | POSIX_SEMANTICS | IGNORE_READONLY_ATTRIBUTE
    return NtSetInformationFile(h, &io, &flags, sizeof flags, (FILE_INFORMATION_CLASS)64);
}
static NTSTATUS win_create(HANDLE parent, const WCHAR *leaf, int dir, ULONG share,
                           PSECURITY_DESCRIPTOR sd, HANDLE *out, WinInfo *a) {
    HANDLE h;
    ACCESS_MASK access = DELETE | (dir ? FILE_TRAVERSE : FILE_WRITE_DATA) | READ_CONTROL;
    NTSTATUS s = win_open(parent, leaf, access, share, FILE_CREATE,
                          dir ? FILE_DIRECTORY_FILE : FILE_NON_DIRECTORY_FILE, sd, &h);
    if ((ULONG)s == 0xc00000bau) return WIN_COLLISION;
    if (s) return s;
    if (!win_info(h, a) || win_link(a) || !!a->info.Directory != dir) {
        win_delete(h);
        CloseHandle(h);
        return WIN_DENIED;
    }
    *out = h;
    return 0;
}
static const char *win_write(Context *ctx, HANDLE h, const unsigned char *data, size_t n) {
    while (n) {
        if (host_poll(ctx)) return "cancelled";
        DWORD done;
        if (!WriteFile(h, data, n < HOST_CHUNK ? (DWORD)n : HOST_CHUNK, &done, NULL) || !done)
            return "file write failed";
        data += done;
        n -= done;
    }
    return NULL;
}
static const char *win_writer(Frame *f, HANDLE h, int append, Slot *v) {
    // Keep the original for rollback until the table takes ownership.
    HANDLE copy;
    if (!DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &copy,
                         0, FALSE, DUPLICATE_SAME_ACCESS)) return "allocation failed";
    int fd = _open_osfhandle((intptr_t)copy, _O_BINARY | _O_WRONLY | _O_NOINHERIT);
    if (fd < 0) { CloseHandle(copy); return host_os(errno, NULL); }
    Resource *r;
    const char *error = host_open(f, FILE_WRITER, fd, v, &r);
    if (!error) r->append = append;
    return error;
}
static const char *win_output(Context *ctx, Frame *f, WinPlace *p, const char *name,
                              const char *shown, const Slot *args, Slot *v) {
    int dir = !strcmp(name, "Fs.create_dir");
    int append = !strncmp(name, "Fs.append_", 10);
    int patch = !strcmp(name, "Fs.write_at");
    int writer = !strcmp(name, "Fs.create_writer") || !strcmp(name, "Fs.append_writer");
    int create = !append && !patch;
    const unsigned char *data = NULL;
    unsigned char *owned = NULL;
    size_t n = 0;
    HANDLE h = NULL;
    WinInfo a;
    const char *error = NULL;
    if (p->dot || !*p->leaf) return host_os(EEXIST, shown);
    if (create && p->directory && !dir) return host_os(EISDIR, shown);
    if (!dir && !writer) {
        error = host_data(args[patch ? 2 : 1], &data, &n, &owned);
        if (error) return error;
        if (n > grants.limit) error = !strcmp(name, "Fs.write_text") || append ?
            host_text_size(n, grants.limit) : "byte limit exceeded";
    }
    if (!error) {
        NTSTATUS s = create ? win_create(p->parent, p->leaf, dir, writer ? WIN_ALL : dir ? WIN_RW : 0,
                                        NULL, &h, &a)
            : win_leaf(p, append ? FILE_APPEND_DATA : FILE_WRITE_DATA, WIN_ALL,
                       FILE_NON_DIRECTORY_FILE, 0, &h, &a);
        error = win_os(s, shown);
    }
    if (!error && writer) error = win_writer(f, h, append, v);
    else if (!error && !dir) {
        uint64_t size = (uint64_t)a.info.EndOfFile.QuadPart;
        if (append) error = host_text_size(size+n, grants.limit);
        if (patch) {
            uint64_t at = 0;
            error = host_position(0, args[1].word, size, &at);
            if (!error && at+n > size && at+n > grants.limit)
                error = host_error("file would exceed %zu bytes", (size_t)grants.limit);
            LARGE_INTEGER offset;
            offset.QuadPart = (LONGLONG)at;
            if (!error && !SetFilePointerEx(h, offset, NULL, FILE_BEGIN)) error = "file seek failed";
        }
        if (!error) error = win_write(ctx, h, data, n);
    }
    if (h) {
        if (error && create) win_delete(h);
        if (!CloseHandle(h) && !error) error = "file close failed";
    }
    free(owned);
    return error;
}

// Registry keys retain the returned spelling. IDs prevent cleanup of an
// unrelated entry substituted at that spelling.
enum { WIN_TEMPS = 4096 };
typedef struct { char *path; FILE_ID_INFO id; int directory; } WinTemp;
static WinTemp win_temps[WIN_TEMPS];
static char *win_retired[WIN_TEMPS];
static size_t win_retire_next;
static uint64_t win_serial;
static uint32_t win_staging;
static void win_changed(const char *path, const FILE_ID_INFO *old, const FILE_ID_INFO *replacement) {
    if (!grants.temp) return;
    char *key = normal_path(path);
    if (!key) return; // leave the old ID in place, never delete a different entry
    for (size_t i = 0; i < WIN_TEMPS; ++i) {
        WinTemp *t = &win_temps[i];
        if (!t->path || strcmp(t->path, key) || !win_same(&t->id, old)) continue;
        if (replacement) t->id = *replacement;
        else {
            size_t pos = win_retire_next++ % WIN_TEMPS;
            free(win_retired[pos]);
            win_retired[pos] = t->path;
            t->path = NULL;
        }
        break;
    }
    free(key);
}
static NTSTATUS win_move(HANDLE h, HANDLE parent, const WCHAR *leaf, int existing) {
    if (!parent || !win_name(leaf, wcslen(leaf))) return WIN_INVALID;
    WinRename r = {0};
    IO_STATUS_BLOCK io;
    r.flags = existing ? 3 : 2; // POSIX_SEMANTICS and optionally REPLACE_IF_EXISTS
    r.parent = parent;
    r.bytes = (ULONG)(wcslen(leaf)*sizeof(WCHAR));
    memcpy(r.name, leaf, r.bytes);
    return NtSetInformationFile(h, &io, &r, sizeof r, (FILE_INFORMATION_CLASS)65);
}
static const char *win_rename(WinPlace *p, const char *shown, Slot target) {
    char *path;
    const char *error = host_path(target, &path);
    if (error) return error;
    WinPlace to;
    WinInfo a, b, check;
    HANDLE src = NULL, dst = NULL, commit = NULL;
    NTSTATUS s = win_walk(MODIFY_ROOT, path, &to);
    int existing = 0, noop = 0;
    if (!s && !*to.leaf) {
        win_close(&to);
        free(path);
        return "cannot modify the granted root";
    }
    if (!s && to.dot) s = WIN_DENIED;
    if (!s) s = win_leaf(p, 0, WIN_ALL, 0, 0, &src, &a);
    if (!s && to.directory && !a.info.Directory) s = WIN_NOT_DIR;
    for (size_t i = 0; !s && a.info.Directory && i < to.depth; ++i)
        if (!win_info(to.chain[i], &check) || win_same(&check.id, &a.id)) s = WIN_DENIED;
    if (!s) {
        s = win_leaf(&to, 0, WIN_ALL, 0, 0, &dst, &b);
        if (WIN_MISSING(s)) s = 0;
        else if (!s) {
            existing = 1;
            if (win_same(&a.id, &b.id)) {
                WinInfo x, y;
                FILE_CASE_SENSITIVE_INFO mode;
                if (!win_info(p->parent, &x) || !win_info(to.parent, &y)) s = WIN_DENIED;
                else if (!win_same(&x.id, &y.id) || !wcscmp(p->leaf, to.leaf) ||
                         CompareStringOrdinal(p->leaf, -1, to.leaf, -1, TRUE) != CSTR_EQUAL) noop = 1;
                else if (!GetFileInformationByHandleEx(p->parent, FileCaseSensitiveInfo, &mode, sizeof mode))
                    s = WIN_DENIED;
                else noop = !!(mode.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR);
            } else if (a.info.Directory != b.info.Directory ||
                       (b.attr.FileAttributes & FILE_ATTRIBUTE_READONLY)) s = WIN_DENIED;
        }
    }
    if (!s && !noop) {
        s = win_leaf(p, DELETE, WIN_ALL, 0, 0, &commit, &check);
        if (!s && !win_same(&check.id, &a.id)) s = WIN_DENIED;
        if (src) { CloseHandle(src); src = NULL; }
        if (!s) s = win_move(commit, to.parent, to.leaf, existing);
        if (!s) {
            win_changed(shown, &a.id, NULL);
            if (existing) win_changed(path, &b.id, NULL);
        }
    }
    if (commit) CloseHandle(commit);
    if (src) CloseHandle(src);
    if (dst) CloseHandle(dst);
    win_close(&to);
    free(path);
    return win_os(s, shown);
}

// Raw descriptors preserve inherited ACEs even after a move. Reject absent
// and NULL DACLs rather than interpreting either as an empty ACL.
typedef struct { PSECURITY_DESCRIPTOR raw; PACL acl; int protected_acl; } WinSecurity;
static int win_security(HANDLE h, WinSecurity *out, PSID owner) {
    DWORD n = 0, revision;
    SECURITY_DESCRIPTOR_CONTROL control;
    SECURITY_INFORMATION what = DACL_SECURITY_INFORMATION | (owner ? OWNER_SECURITY_INFORMATION : 0);
    BOOL present, def;
    PSID actual;
    GetKernelObjectSecurity(h, what, NULL, 0, &n);
    if (!n || !(out->raw = malloc(n)) || !GetKernelObjectSecurity(h, what, out->raw, n, &n) ||
        !GetSecurityDescriptorControl(out->raw, &control, &revision) ||
        !GetSecurityDescriptorDacl(out->raw, &present, &out->acl, &def) ||
        !present || !out->acl || !IsValidAcl(out->acl)) return 0;
    out->protected_acl = !!(control & SE_DACL_PROTECTED);
    return !owner || (GetSecurityDescriptorOwner(out->raw, &actual, &def) && actual && EqualSid(owner, actual));
}
static int win_equal_acl(PACL a, PACL b, int fallback) {
    if (a->AceCount != b->AceCount) return 0;
    for (DWORD i = 0; i < a->AceCount; ++i) {
        ACE_HEADER *x, *y;
        if (!GetAce(a, i, (void **)&x) || !GetAce(b, i, (void **)&y) ||
            x->AceSize != y->AceSize || x->AceSize < sizeof *x || x->AceType != y->AceType ||
            ((x->AceFlags ^ y->AceFlags) & (fallback ? ~INHERITED_ACE : 0xff)) ||
            memcmp(x+1, y+1, x->AceSize-sizeof *x)) return 0;
    }
    return 1;
}
static int win_protect(SECURITY_DESCRIPTOR *sd, PACL acl, PSID owner) {
    return InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION) &&
        SetSecurityDescriptorDacl(sd, TRUE, acl, FALSE) &&
        SetSecurityDescriptorControl(sd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) &&
        (!owner || SetSecurityDescriptorOwner(sd, owner, FALSE));
}
static int win_protected_copy(SECURITY_DESCRIPTOR *sd, PACL acl) {
    for (DWORD i = 0; i < acl->AceCount; ++i) {
        ACE_HEADER *ace;
        if (!GetAce(acl, i, (void **)&ace)) return 0;
        ace->AceFlags &= (BYTE)~INHERITED_ACE;
    }
    return win_protect(sd, acl, NULL);
}
static NTSTATUS win_target(WinPlace *p, HANDLE *h, WinInfo *a, WinSecurity *security) {
    NTSTATUS s = win_leaf(p, READ_CONTROL, WIN_ALL, FILE_NON_DIRECTORY_FILE, 0, h, a);
    if (s) return s;
    if ((a->attr.FileAttributes & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_ENCRYPTED)) ||
        !win_security(*h, security, NULL)) return WIN_DENIED;
    return 0;
}
static const char *win_publish(Context *ctx, WinPlace *p, const char *shown, const char *name,
                               const unsigned char *data, size_t n, int *restage) {
    HANDLE target = NULL, stage = NULL;
    WinInfo a, b;
    WinSecurity original = {0};
    SECURITY_DESCRIPTOR sd;
    PACL copy = NULL;
    const char *error = NULL;
    NTSTATUS s = win_target(p, &target, &a, &original);
    if (WIN_MISSING(s)) {
        if (!grants.unified || !host_granted(CREATE_ROOT)) error = host_error("permission denied: %s", name);
        s = 0;
    }
    int protect = original.protected_acl;
    for (int attempt = 0; !error && !s && !stage && attempt < 17; ++attempt) {
        WCHAR leaf[40];
        swprintf(leaf, 40, L".shiki-%08lx%08x.tmp", GetCurrentProcessId(), (unsigned)++win_staging);
        if (CompareStringOrdinal(leaf, -1, p->leaf, -1, TRUE) == CSTR_EQUAL) continue;
        if (protect && !copy) {
            copy = malloc(original.acl->AclSize);
            if (!copy) { error = "allocation failed"; break; }
            memcpy(copy, original.acl, original.acl->AclSize);
            if (!win_protected_copy(&sd, copy)) { s = WIN_DENIED; break; }
        }
        s = win_create(p->parent, leaf, 0, WIN_ALL, protect ? &sd : NULL, &stage, &b);
        if (s == WIN_COLLISION) { s = 0; continue; }
        if (s || !target) break;
        WinSecurity created = {0};
        if (!win_security(stage, &created, NULL)) s = WIN_DENIED;
        else if (created.protected_acl != protect || !win_equal_acl(protect ? copy : original.acl, created.acl, protect)) {
            if (protect) s = WIN_DENIED;
            else {
                s = win_delete(stage);
                CloseHandle(stage);
                stage = NULL;
                protect = 1;
            }
        }
        free(created.raw);
    }
    if (!error && !s && !stage) s = WIN_COLLISION;
    if (!error && !s) error = win_write(ctx, stage, data, n);
    if (!error && !s && !FlushFileBuffers(stage)) error = "file flush failed";
    // Another process may have published since we staged. Reauthorize the
    // current file on every attempt, including retries after a rename conflict.
    for (int attempt = 0; !error && !s; ++attempt) {
        HANDLE current = NULL;
        WinSecurity latest = {0};
        WinInfo now;
        if (target) {
            s = win_target(p, &current, &now, &latest);
            if (!s && (latest.protected_acl != original.protected_acl ||
                       !win_equal_acl(latest.acl, original.acl, 0))) {
                *restage = 1;
                s = WIN_DENIED;
            } else if (!s && a.attr.FileAttributes != now.attr.FileAttributes) s = WIN_DENIED;
        }
        free(latest.raw);
        if (!s && host_poll(ctx)) error = "cancelled";
        int publish = !error && !s;
        if (publish) s = win_move(stage, p->parent, p->leaf, target != NULL);
        if (current) CloseHandle(current);
        if (!publish) break;
        if (!s && target) win_changed(shown, &now.id, &b.id);
        if (!target && s == WIN_COLLISION) *restage = 1;
        if ((s != WIN_SHARING && s != WIN_DENIED) || attempt == 4) break;
        Sleep(1u << attempt);
        s = 0;
    }
    if (stage) {
        if ((error || s) && win_delete(stage)) *restage = 0;
        CloseHandle(stage);
    }
    if (target) CloseHandle(target);
    free(original.raw);
    free(copy);
    return error ? error : win_os(s, shown);
}
static const char *win_replace(Context *ctx, WinPlace *p, const char *shown, const char *name, Slot arg) {
    unsigned char *owned;
    const unsigned char *data;
    size_t n;
    const char *error = host_data(arg, &data, &n, &owned);
    if (error) return error;
    if (n > grants.limit) error = arg.kind == TEXT ? host_text_size(n, grants.limit) : "byte limit exceeded";
    if (!error && p->directory) error = host_os(EISDIR, shown);
    if (!error) {
        for (int attempt = 0; attempt < 3; ++attempt) {
            int restage = 0;
            error = win_publish(ctx, p, shown, name, data, n, &restage);
            if (!restage) break;
        }
    }
    free(owned);
    return error;
}

static const char *win_file(Context *ctx, Frame *f, const char *name, int root,
                            const char *path, const Slot *args, Slot *v) {
    if (!host_granted(root)) return host_error("permission denied: %s", name);
    WinPlace p;
    HANDLE h = NULL;
    WinInfo a;
    host_lock();
    NTSTATUS s = win_walk(root, path, &p);
    const char *error = win_os(s, path);
    if (!error && root == READ_ROOT) {
        int list = !strcmp(name, "Fs.list");
        s = win_leaf(&p, list ? FILE_LIST_DIRECTORY : 0, list ? WIN_RW : WIN_ALL,
                     list ? FILE_DIRECTORY_FILE : 0, !list, &h, &a);
        error = s ? win_os(s, path) : list ? win_list(f, h, v) : win_metadata(f, h, &a, v);
    } else if (!error && root == MODIFY_ROOT && !*p.leaf) error = "cannot modify the granted root";
    else if (!error && p.dot) {
        s = win_leaf(&p, 0, WIN_ALL, 0, 0, &h, &a);
        error = s ? win_os(s, path) : host_os(root == CREATE_ROOT ? EEXIST : EISDIR, path);
    } else if (!error && !strcmp(name, "Fs.remove")) {
        s = win_leaf(&p, DELETE, WIN_ALL, 0, 0, &h, &a);
        if (!s) s = win_delete(h);
        if (!s) win_changed(path, &a.id, NULL);
        error = win_os(s, path);
    } else if (!error && !strcmp(name, "Fs.rename")) error = win_rename(&p, path, args[1]);
    else if (!error && !strncmp(name, "Fs.replace_", 11)) error = win_replace(ctx, &p, path, name, args[1]);
    else if (!error) error = win_output(ctx, f, &p, name, path, args, v);
    if (h) CloseHandle(h);
    win_close(&p);
    host_unlock();
    return error;
}

static const char *temp_name(Slot, const char *, size_t);
static NTSTATUS win_private(HANDLE parent, const WCHAR *leaf, int dir, PSID owner, HANDLE *out, WinInfo *a) {
    DWORD system[SECURITY_MAX_SID_SIZE / sizeof(DWORD)], size = sizeof system;
    DWORD acl[128];
    PACL dacl = (PACL)acl;
    DWORD flags = dir ? OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE : 0;
    SECURITY_DESCRIPTOR sd;
    if (!CreateWellKnownSid(WinLocalSystemSid, NULL, system, &size) ||
        !InitializeAcl(dacl, sizeof acl, ACL_REVISION) ||
        !AddAccessAllowedAceEx(dacl, ACL_REVISION, flags, FILE_ALL_ACCESS, owner) ||
        !AddAccessAllowedAceEx(dacl, ACL_REVISION, flags, FILE_ALL_ACCESS, system) ||
        !win_protect(&sd, dacl, owner)) return WIN_DENIED;
    HANDLE h;
    NTSTATUS s = win_create(parent, leaf, dir, WIN_RW, &sd, &h, a);
    if (s) return s;
    WinSecurity actual = {0};
    if (!win_security(h, &actual, owner) || !actual.protected_acl || !win_equal_acl(actual.acl, dacl, 0)) {
        win_delete(h);
        CloseHandle(h);
        s = WIN_DENIED;
    } else *out = h;
    free(actual.raw);
    return s;
}
static const char *win_temp_create(Frame *f, int dir, Slot prefix, Slot suffix, Slot *v) {
    const char *error = temp_name(prefix, "prefix", 64);
    if (!error) error = temp_name(suffix, "suffix", 32);
    if (error) return error;
    // Compact holes left by remove/rename so shutdown stays newest first.
    size_t slot = 0;
    for (size_t i = 0; i < WIN_TEMPS; ++i) {
        if (!win_temps[i].path) continue;
        if (slot != i) {
            win_temps[slot] = win_temps[i];
            win_temps[i].path = NULL;
        }
        ++slot;
    }
    if (slot == WIN_TEMPS) return "too many temporary entries (4096)";
    HANDLE token;
    if (!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &token) &&
        (GetLastError() != ERROR_NO_TOKEN || !OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)))
        return "permission denied";
    DWORD len;
    ULONG_PTR user[64];
    int ok = GetTokenInformation(token, TokenUser, user, sizeof user, &len);
    CloseHandle(token);
    if (!ok) return "permission denied";
    PSID owner = ((TOKEN_USER *)user)->User.Sid;
    char *area = normal_path(grants.temp);
    if (!area) return "allocation failed";
    size_t start = strlen(area);
    char *path = malloc(start + 128);
    WinPlace p = {0};
    p.parent = win_roots[CREATE_ROOT];
    p.chain = calloc(start+1, sizeof(HANDLE));
    if (!path || !p.chain || (*area && !(p.path = win_path(area)))) error = "allocation failed";
    WinInfo a;
    if (!error) {
        // Reject malformed fragments before creating even the area.
        const Slot parts[] = {prefix, suffix};
        for (int i = 0; i < 2; ++i)
            for (size_t j = 0; j < parts[i].u.len; ++j)
                if (strchr("<>\"|?*", ((const char *)parts[i].ptr)[j])) error = win_path_error;
        if (suffix.u.len && strchr(". ", ((const char *)suffix.ptr)[suffix.u.len-1])) error = win_path_error;
    }
    for (WCHAR *at = p.path; !error && at && *at;) {
        WCHAR *next = wcschr(at, L'/');
        if (next) *next++ = 0;
        HANDLE h;
        NTSTATUS s = win_private(p.parent, at, 1, owner, &h, &a);
        if (s == WIN_COLLISION)
            s = win_existing(p.parent, at, FILE_TRAVERSE, WIN_RW, FILE_DIRECTORY_FILE, 0, &h, &a);
        if (s) error = win_os(s, NULL);
        else p.chain[p.depth++] = p.parent = h;
        at = next;
    }
    if (!error) {
        memcpy(path, area, start);
        if (start) path[start++] = '/';
        if (prefix.u.len) memcpy(path+start, prefix.ptr, prefix.u.len);
    }
    for (int i = 0; !error && i < 1024; ++i) {
        size_t n = start+prefix.u.len;
        n += (size_t)snprintf(path+n, 24, "%" PRIu64, ++win_serial);
        if (suffix.u.len) memcpy(path+n, suffix.ptr, suffix.u.len);
        path[n+suffix.u.len] = 0;
        WCHAR *leaf = win_path(path+start);
        if (!leaf) continue; // a reserved stem such as COM1 consumes this serial
        HANDLE h;
        NTSTATUS s = win_private(p.parent, leaf, dir, owner, &h, &a);
        free(leaf);
        if (s == WIN_COLLISION) continue;
        if (s) { error = win_os(s, NULL); break; }
        if (!host_bytes(f, v, TEXT, path, strlen(path))) {
            win_delete(h);
            error = "allocation failed";
        } else {
            for (size_t j = 0; j < WIN_TEMPS; ++j)
                if (win_retired[j] && !strcmp(win_retired[j], path)) {
                    free(win_retired[j]); win_retired[j] = NULL;
                }
            win_temps[slot] = (WinTemp){path, a.id, dir};
            path = NULL;
        }
        CloseHandle(h);
        break;
    }
    if (path && !error) error = "no free temporary name after 1024 attempts";
    free(area);
    free(path);
    win_close(&p);
    return error;
}

// Heap stack bounds cleanup depth without recursing on untrusted trees.
typedef struct { HANDLE h; WinCursor c; } WinLevel;
static NTSTATUS win_tree(HANDLE parent, const WCHAR *leaf, const WinTemp *t) {
    WinLevel *stack = calloc(256, sizeof *stack);
    if (!stack) return WIN_DENIED;
    size_t depth = 0;
    NTSTATUS s = 0;
    WCHAR child[256];
    for (;;) {
        if (leaf) {
            WinInfo before, after;
            HANDLE inspect, h;
            s = win_existing(parent, leaf, 0, WIN_ALL, 0, 1, &inspect, &before);
            if (WIN_MISSING(s)) s = 0;
            else if (!s) {
                int dir = before.info.Directory && !win_link(&before);
                if (!depth && (!win_same(&before.id, &t->id) || win_link(&before) || dir != t->directory))
                    s = WIN_DENIED;
                if (!s) s = win_existing(parent, leaf,
                    DELETE | (dir ? FILE_TRAVERSE | FILE_LIST_DIRECTORY : 0),
                    dir ? WIN_RW : WIN_ALL, dir ? FILE_DIRECTORY_FILE : 0, !dir, &h, &after);
                CloseHandle(inspect);
                if (!s) {
                    if (!win_same(&before.id, &after.id) || before.attr.ReparseTag != after.attr.ReparseTag ||
                        before.info.Directory != after.info.Directory) s = WIN_DENIED;
                    else if (!dir) s = win_delete(h);
                    else if (depth == 256) s = WIN_DENIED;
                    else { stack[depth++] = (WinLevel){.h = h}; h = NULL; }
                    if (h) CloseHandle(h);
                }
            }
        }
        if (s || !depth) break;
        WinLevel *top = &stack[depth-1];
        int more;
        if (win_next(&top->c, top->h, child, &more)) { s = WIN_DENIED; break; }
        if (more) {
            if (!win_name(child, wcslen(child))) { s = WIN_INVALID; break; }
            parent = top->h;
            leaf = child;
        } else {
            s = win_delete(top->h);
            if (s) break;
            CloseHandle(top->h);
            free(top->c.buffer);
            --depth;
            leaf = NULL;
        }
    }
    while (depth) {
        CloseHandle(stack[--depth].h);
        free(stack[depth].c.buffer);
    }
    free(stack);
    return s;
}
static const char *win_remove_temp(WinTemp *t) {
    WinPlace p;
    NTSTATUS s = win_walk(MODIFY_ROOT, t->path, &p);
    if (WIN_MISSING(s)) s = 0;
    else if (!s) s = win_tree(p.parent, p.leaf, t);
    win_close(&p);
    if (!s) { free(t->path); t->path = NULL; }
    return win_os(s, NULL);
}
static const char *files_temporary(Frame *f, const char *name, Slot a, Slot b, Slot *v) {
    int remove = !strcmp(name, "Fs.remove_temp"), dir = !strcmp(name, "Fs.create_temp_dir");
    if (!grants.temp || !host_granted(MODIFY_ROOT) || (!remove && !host_granted(CREATE_ROOT)))
        return host_error("permission denied: %s", name);
    if (!remove) return win_temp_create(f, dir, a, dir ? (Slot){0} : b, v);
    char *path;
    const char *error = host_path(a, &path);
    if (error) return error;
    char *wanted = normal_path(path);
    free(path);
    if (!wanted) return "allocation failed";
    error = "expected a path returned by Fs.create_temp_dir or Fs.create_temp_file";
    for (size_t i = 0; i < WIN_TEMPS; ++i) {
        if (win_temps[i].path && !strcmp(win_temps[i].path, wanted)) {
            error = win_remove_temp(&win_temps[i]); break;
        }
        if (win_retired[i] && !strcmp(win_retired[i], wanted)) {
            free(win_retired[i]); win_retired[i] = NULL;
            error = NULL; break;
        }
    }
    free(wanted);
    return error;
}
static void files_finish(void) {
    for (size_t i = WIN_TEMPS; i; --i) {
        WinTemp *t = &win_temps[i-1];
        if (t->path) win_remove_temp(t);
        free(t->path);
        t->path = NULL;
        free(win_retired[i-1]);
        win_retired[i-1] = NULL;
    }
    for (int i = ROOTS-1; i >= 0; --i) {
        HANDLE h = win_roots[i];
        win_roots[i] = NULL;
        if (h && h != win_roots[READ_ROOT] && h != win_roots[CREATE_ROOT]) CloseHandle(h);
    }
    win_serial = win_staging = win_retire_next = 0;
}
#endif
#ifdef SHIKI_USER_HOST
// File operations below the roots of the policy. On POSIX every component is
// opened relative to its parent's descriptor and none of them may be a
// symbolic link, so no rename can move a path out of its root.

// Join the components of a relative path, dropping "." and repeated "/".
static char *normal_path(const char *path) {
    char *out = malloc(strlen(path)+1), *end = out;
    if (!out) return NULL;
    while (*path) {
        size_t n = strcspn(path, "/");
        if (n && !(n == 1 && *path == '.')) {
            if (end != out) *end++ = '/';
            memcpy(end, path, n);
            end += n;
        }
        path += n + (path[n] == '/');
    }
    *end = 0;
    return out;
}

static const char *temp_name(Slot part, const char *what, size_t limit) {
    const unsigned char *p = part.ptr;
    int valid = part.u.len <= limit;
    for (size_t i = 0; valid && i < part.u.len; ++i)
        valid = p[i] >= 32 && p[i] != 127 && !strchr("/\\:", p[i]) &&
                !(p[i] == 0xc2 && i+1 < part.u.len && p[i+1] < 160);
    return valid ? NULL : host_error(
        "temporary %s must be at most %zu bytes without '/', '\\', ':' or control characters", what, limit);
}

#ifndef _WIN32
#include <dirent.h>
static int roots[ROOTS] = {-1, -1, -1};

static int host_granted(int root) { return roots[root] >= 0; }
static int open_root(int root, const char *path) {
    roots[root] = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    return roots[root] >= 0;
}

typedef struct {
    int root, dir;
    char *leaf;      // "." for the root itself
    int directory;   // the path ends in "/" or "/."
    int dot;         // its last component is "."
    const char *shown;
} Place;

static int is_link(int dir, const char *name) {
    struct stat st;
    return !fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW) && S_ISLNK(st.st_mode);
}
static const char *place_error(const Place *p) { return host_os(errno, p->shown); }
static void place_close(Place *p) {
    if (p->dir != p->root) close(p->dir);
}

// Walk to the parent of the last component. `path` is modified.
static const char *place_open(int root, char *path, const char *shown, Place *p) {
    static char here[] = ".";
    *p = (Place){.root = root, .dir = root, .leaf = here, .shown = shown};
    for (char *at = path; *at;) {
        size_t n = strcspn(at, "/");
        char *next = at+n;
        p->directory = *next == '/';
        if (*next) *next++ = 0;
        if (!n || !strcmp(at, ".")) {
            p->directory = 1;
            p->dot |= n != 0;
            at = next;
            continue;
        }
        p->dot = 0;
        if (strcmp(p->leaf, ".")) {
            int dir = openat(p->dir, p->leaf, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
            if (dir < 0) {
                int code = errno;
                if (is_link(p->dir, p->leaf)) code = ELOOP;
                place_close(p);
                return host_os(code, shown);
            }
            place_close(p);
            p->dir = dir;
        }
        p->leaf = at;
        at = next;
    }
    return NULL;
}
static const char *place_stat(const Place *p, struct stat *st) {
    if (fstatat(p->dir, p->leaf, st, AT_SYMLINK_NOFOLLOW)) return place_error(p);
    if (p->directory && !S_ISDIR(st->st_mode)) {
        errno = S_ISLNK(st->st_mode) ? ELOOP : ENOTDIR;
        return place_error(p);
    }
    return NULL;
}

// "name/." is an entry of an existing directory. It cannot be created, moved
// or removed, unlike "name" and "name/". An existing one fails with `code`.
static const char *place_named(const Place *p, int code) {
    struct stat st;
    if (!p->dot) return NULL;
    const char *error = place_stat(p, &st);
    if (error) return error;
    errno = code;
    return place_error(p);
}

// Check the kind before opening, because opening a device can act on it, and
// again on the descriptor.
static const char *place_regular(const Place *p, int flags, int *fd, struct stat *st) {
    const char *error = place_stat(p, st);
    if (error) return error;
    if (!S_ISREG(st->st_mode)) return "expected a regular file";
    *fd = openat(p->dir, p->leaf, flags | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    if (*fd < 0) return place_error(p);
    if (fstat(*fd, st)) error = place_error(p);
    else if (!S_ISREG(st->st_mode)) error = "expected a regular file";
    if (error) { close(*fd); *fd = -1; }
    return error;
}
static const char *place_create(const Place *p, int *fd) {
    const char *error = place_named(p, EEXIST);
    if (error) return error;
    if (p->directory) { errno = EISDIR; return place_error(p); }
    *fd = openat(p->dir, p->leaf, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0666);
    return *fd < 0 ? place_error(p) : NULL;
}
static const char *place_write(const Place *p, int fd, const unsigned char *data, size_t n) {
    int code = host_write_fd(fd, data, n);
    if (close(fd) && !code) code = errno;
    return code ? host_os(code, p->shown) : NULL;
}

static const char *files_open(char *path, const char *shown, int *fd) {
    Place p;
    struct stat st;
    const char *error = place_open(roots[READ_ROOT], path, shown, &p);
    if (error) return error;
    error = place_regular(&p, O_RDONLY, fd, &st);
    place_close(&p);
    return error;
}
static const char *files_exists(char *path, const char *shown, int *found) {
    Place p;
    struct stat st;
    const char *error = place_open(roots[READ_ROOT], path, shown, &p);
    if (error) return errno == ENOENT ? NULL : error;
    error = place_stat(&p, &st);
    if (error && errno == ENOENT) error = NULL;
    else *found = !error;
    place_close(&p);
    return error;
}

static int compare_names(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}
static const char *files_list(Frame *f, const Place *p, Slot *v) {
    enum { ENTRIES = 16384 };
    int fd = openat(p->dir, p->leaf, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) {
        if (is_link(p->dir, p->leaf)) errno = ELOOP;
        return place_error(p);
    }
    DIR *dir = fdopendir(fd);
    char **names = malloc(ENTRIES * sizeof *names);
    size_t n = 0;
    const char *error = NULL;
    if (!dir) { error = place_error(p); close(fd); }
    else if (!names) error = "allocation failed";
    while (!error) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { if (errno) error = place_error(p); break; }
        const char *name = entry->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) continue;
        size_t len = strlen(name);
        if (n == ENTRIES) error = "directory exceeds 16384 entries";
        else if (!host_utf8((const unsigned char *)name, len)) error = "file name is not UTF-8";
        else if (!(names[n] = malloc(len+1))) error = "allocation failed";
        else memcpy(names[n++], name, len+1);
    }
    if (dir) closedir(dir);
    if (!error) {
        if (n) qsort(names, n, sizeof *names, compare_names);
        Header *h = allocate(f, n, sizeof(Slot));
        if (!h) error = "allocation failed";
        else {
            h->depth = 1;
            h->len = n;
            *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
            for (size_t i = 0; i < n && !error; ++i)
                if (!host_bytes(f, &h->fields[i], TEXT, names[i], strlen(names[i])))
                    error = "allocation failed";
        }
    }
    while (n) free(names[--n]);
    free(names);
    return error;
}

static const char *files_metadata(Frame *f, const Place *p, Slot *v) {
    // Physical field order, with the names in display order.
    static const char type[] = "FileMetadata\0000\0kind\0002\0modified_ms\0001\0size\0";
    struct stat st;
    const char *error = place_stat(p, &st);
    if (error) return error;
#ifdef __APPLE__
    struct timespec t = st.st_mtimespec;
#else
    struct timespec t = st.st_mtim;
#endif
    int64_t ms = (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
    if (t.tv_sec < 0 && t.tv_nsec % 1000000) ++ms; // toward the epoch
    const char *kind = S_ISREG(st.st_mode) ? "file" : S_ISDIR(st.st_mode) ? "directory"
        : S_ISLNK(st.st_mode) ? "symlink" : "other";
    Slot fields[3] = {{0}, {.kind = INTEGER, .word = (int64_t)st.st_size},
                      {.kind = INTEGER, .word = ms}};
    if (!host_bytes(f, &fields[0], TEXT, kind, strlen(kind))) return "allocation failed";
    return host_record(f, type, fields, 3, v);
}

static const char *files_append(const Place *p, Slot data) {
    int fd = -1;
    struct stat st;
    const char *error = place_regular(p, O_WRONLY | O_APPEND, &fd, &st);
    if (error) return error;
    error = host_text_size((uint64_t)st.st_size + data.u.len, grants.limit);
    if (error) { close(fd); return error; }
    return place_write(p, fd, data.ptr, data.u.len);
}

// Write a sibling file and rename it over the target, so a failure leaves the
// original untouched.
static const char *files_replace(const Place *p, const char *name, const unsigned char *data, size_t n) {
    static U serial;
    struct stat st;
    int missing = 0, fd = -1;
    const char *error = place_stat(p, &st);
    if (error) {
        if (errno != ENOENT) return error;
        // Creating needs both grants on the same root.
        if (!grants.unified || !host_granted(CREATE_ROOT)) return host_error("permission denied: %s", name);
        if (p->directory) return error;
        missing = 1;
    } else if (!S_ISREG(st.st_mode)) return "expected a regular file";
    size_t cap = strlen(p->leaf) + 64;
    char *temporary = malloc(cap);
    if (!temporary) return "allocation failed";
    for (int attempt = 0; fd < 0 && attempt <= 16; ++attempt) {
        host_lock();
        U number = serial++;
        host_unlock();
        snprintf(temporary, cap, ".%s.%ld-%u.shiki-tmp", p->leaf, (long)getpid(), number);
        fd = openat(p->dir, temporary, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0666);
        if (fd < 0 && errno != EEXIST) break;
    }
    int code = fd < 0 ? errno : 0;
    if (fd >= 0) {
        // Only the file created above is removed on failure.
        if (!missing && fchmod(fd, st.st_mode & 07777)) code = errno;
        if (!code) code = host_write_fd(fd, data, n);
        if (!code && fsync(fd)) code = errno;
        if (close(fd) && !code) code = errno;
        if (!code && renameat(p->dir, temporary, p->dir, p->leaf)) code = errno;
        if (code) unlinkat(p->dir, temporary, 0);
    }
    free(temporary);
    return code ? host_os(code, p->shown) : NULL;
}

static const char *files_rename(const Place *from, Slot target) {
    char *path;
    Place to;
    const char *error = host_path(target, &path);
    if (error) return error;
    error = place_open(roots[MODIFY_ROOT], path, from->shown, &to);
    if (!error) {
        struct stat st;
        if (!strcmp(to.leaf, ".")) error = "cannot modify the granted root";
        else if ((error = place_named(from, EBUSY)) || (error = place_named(&to, EBUSY))) {}
        else if (to.directory && !fstatat(from->dir, from->leaf, &st, AT_SYMLINK_NOFOLLOW)
                 && !S_ISDIR(st.st_mode)) { errno = ENOTDIR; error = place_error(from); }
        else if (renameat(from->dir, from->leaf, to.dir, to.leaf)) error = place_error(from);
        place_close(&to);
    }
    free(path);
    return error;
}

// Fs.* on one path. The caller has checked the grant and parsed the path.
static const char *files_call(Frame *f, const char *name, int root, char *path,
                              const char *shown, Slot arg, Slot *v) {
    Place p;
    struct stat st;
    int fd = -1;
    const unsigned char *data = NULL;
    size_t n = 0;
    unsigned char *owned = NULL;
    const char *error = place_open(roots[root], path, shown, &p);
    if (error) return error;
    int at_root = !strcmp(p.leaf, ".");
    if (!strcmp(name, "Fs.list")) error = files_list(f, &p, v);
    else if (!strcmp(name, "Fs.metadata")) error = files_metadata(f, &p, v);
    else if (!strcmp(name, "Fs.create_dir")) {
        error = place_named(&p, EEXIST);
        if (!error && mkdirat(p.dir, p.leaf, 0777)) error = place_error(&p);
    } else if (!strcmp(name, "Fs.create_writer")) {
        error = place_create(&p, &fd);
        if (!error) error = host_open(f, FILE_WRITER, fd, v, NULL);
    } else if (!strncmp(name, "Fs.write_", 9)) {
        error = host_data(arg, &data, &n, &owned);
        if (!error && !strcmp(name, "Fs.write_text")) error = host_text_size(n, grants.limit);
        else if (!error && n > grants.limit) error = "byte limit exceeded";
        if (!error) error = place_create(&p, &fd);
        if (!error) error = place_write(&p, fd, data, n);
    } else if (at_root) error = "cannot modify the granted root";
    else if (!strcmp(name, "Fs.append_writer")) {
        error = place_regular(&p, O_WRONLY | O_APPEND, &fd, &st);
        Resource *r;
        if (!error && !(error = host_open(f, FILE_WRITER, fd, v, &r))) r->append = 1;
    } else if (!(error = place_stat(&p, &st))) {
        if (!S_ISREG(st.st_mode) && !S_ISDIR(st.st_mode)) error = "expected a regular file or directory";
        else if (!strcmp(name, "Fs.rename")) error = files_rename(&p, arg);
        else if (!strcmp(name, "Fs.append_text")) error = files_append(&p, arg);
        else if ((error = place_named(&p, EINVAL))) {}
        else if (unlinkat(p.dir, p.leaf, S_ISDIR(st.st_mode) ? AT_REMOVEDIR : 0)) error = place_error(&p);
    }
    free(owned);
    place_close(&p);
    return error;
}

// Fs.write_at. The offset is one of the file's own positions, so a write may
// run past the end but never leaves a gap, and only growth meets the limit.
static const char *files_patch(char *path, const char *shown, int64_t offset, Slot arg) {
    const unsigned char *data;
    size_t n;
    unsigned char *owned;
    int fd = -1;
    struct stat st;
    Place p;
    const char *error = host_data(arg, &data, &n, &owned);
    if (error) return error;
    if (n > grants.limit) error = "byte limit exceeded";
    else if (!(error = place_open(roots[MODIFY_ROOT], path, shown, &p))) {
        uint64_t at = 0, size;
        if (!strcmp(p.leaf, ".")) error = "cannot modify the granted root";
        else if (!(error = place_regular(&p, O_WRONLY, &fd, &st))) {
            size = (uint64_t)st.st_size;
            error = host_position(0, offset, size, &at);
            if (!error && at+n > size && at+n > grants.limit)
                error = host_error("file would exceed %zu bytes", (size_t)grants.limit);
            for (size_t done = 0; !error && done < n;) {
                ssize_t put = pwrite(fd, data+done, n-done, (off_t)(at+done));
                if (put > 0) done += (size_t)put;
                else if (!put || errno != EINTR) error = host_os(put ? errno : EIO, shown);
            }
            if (close(fd) && !error) error = host_os(errno, shown);
        }
        place_close(&p);
    }
    free(owned);
    return error;
}

static const char *files_replacement(const char *name, char *path, const char *shown, Slot arg) {
    const unsigned char *data;
    size_t n, len = strlen(path);
    unsigned char *owned;
    int text = !strcmp(name, "Fs.replace_text");
    size_t limit = text ? grants.limit : chunk_limit();
    Place p;
    const char *error = host_data(arg, &data, &n, &owned);
    if (error) return error;
    if (!host_granted(MODIFY_ROOT)) error = host_error("permission denied: %s", name);
    else if (path[len-1] == '/') error = host_error("is a directory: %s", shown);
    else if (!(error = place_open(roots[MODIFY_ROOT], path, shown, &p))) {
        if (!strcmp(p.leaf, ".")) error = "cannot modify the granted root";
        else if (n > limit) error = text ? host_text_size(n, limit) : "byte limit exceeded";
        else error = files_replace(&p, name, data, n);
        place_close(&p);
    }
    free(owned);
    return error;
}

// Temporary entries (ADR 0081): deterministic names, created exclusively.
// Those the program leaves behind are removed when it ends, newest first,
// also after a trap or Cli.exit.
enum { TEMP_ENTRIES = 4096, TEMP_ATTEMPTS = 1024 };
static struct { char **paths; size_t n; uint64_t serial; } temporaries;

// Remove without following links. A missing entry counts as removed.
static int remove_tree(int dir, const char *name) {
    struct stat st;
    if (fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW)) return errno == ENOENT ? 0 : errno;
    if (!S_ISDIR(st.st_mode)) return unlinkat(dir, name, 0) && errno != ENOENT ? errno : 0;
    int fd = openat(dir, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC), code = 0;
    if (fd < 0) return errno;
    DIR *entries = fdopendir(fd);
    if (!entries) { code = errno; close(fd); return code; }
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(entries);
        if (!entry) { code = errno; break; }
        if (!strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..")) continue;
        if ((code = remove_tree(fd, entry->d_name))) break;
    }
    closedir(entries);
    return code ? code : unlinkat(dir, name, AT_REMOVEDIR) && errno != ENOENT ? errno : 0;
}
static const char *temp_remove(size_t i) {
    Place p;
    char *path = host_copy(temporaries.paths[i], strlen(temporaries.paths[i]));
    if (!path) return "allocation failed";
    const char *error = place_open(roots[MODIFY_ROOT], path, NULL, &p);
    if (!error) {
        int code = remove_tree(p.dir, p.leaf);
        if (code) error = host_os(code, NULL);
        place_close(&p);
    }
    free(path);
    return error;
}

// Create the policy's area with private permissions and open it.
static const char *temp_area(char *area, int *out) {
    int dir = roots[CREATE_ROOT];
    for (char *at = area; *at;) {
        size_t n = strcspn(at, "/");
        char *next = at+n;
        if (*next) *next++ = 0;
        int code = mkdirat(dir, at, 0700) ? errno : 0;
        int child = code && code != EEXIST ? -1
            : openat(dir, at, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (child < 0 && (!code || code == EEXIST)) code = errno == ENOTDIR ? EEXIST : errno;
        if (dir != roots[CREATE_ROOT]) close(dir);
        if (child < 0) return host_os(code, NULL);
        dir = child;
        at = next;
    }
    *out = dir;
    return NULL;
}

static const char *temp_create(Frame *f, int directory, const char *area, Slot prefix, Slot suffix, Slot *v) {
    char *copy = host_copy(area, strlen(area)), *path = NULL;
    int dir = roots[CREATE_ROOT];
    const char *error = copy ? temp_area(copy, &dir) : "allocation failed";
    size_t start = strlen(area), cap = start + prefix.u.len + suffix.u.len + 32;
    if (!error && !(path = malloc(cap))) error = "allocation failed";
    int made = 0;
    if (!error) {
        memcpy(path, area, start);
        if (start) path[start++] = '/';
        memcpy(path+start, prefix.ptr, prefix.u.len);
    }
    for (int i = 0; !error && !made && i < TEMP_ATTEMPTS; ++i) {
        size_t n = start + prefix.u.len;
        n += (size_t)snprintf(path+n, cap-n, "%" PRIu64, ++temporaries.serial);
        if (suffix.u.len) memcpy(path+n, suffix.ptr, suffix.u.len);
        path[n+suffix.u.len] = 0;
        int fd = directory ? mkdirat(dir, path+start, 0700)
            : openat(dir, path+start, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
        if (fd >= 0) { made = 1; if (!directory) close(fd); }
        else if (errno != EEXIST) error = host_os(errno, NULL);
    }
    if (!error && !made) error = "no free temporary name after 1024 attempts";
    if (made) {
        temporaries.paths[temporaries.n++] = path; // the slot was reserved
        if (!host_bytes(f, v, TEXT, path, strlen(path))) error = "allocation failed";
    } else free(path);
    if (dir != roots[CREATE_ROOT]) close(dir);
    free(copy);
    return error;
}

static const char *files_temporary(Frame *f, const char *name, Slot a, Slot b, Slot *v) {
    int removing = !strcmp(name, "Fs.remove_temp"), directory = !strcmp(name, "Fs.create_temp_dir");
    if (!grants.temp || !host_granted(MODIFY_ROOT) || (!removing && !host_granted(CREATE_ROOT)))
        return host_error("permission denied: %s", name);
    if (removing) {
        char *path;
        const char *error = host_path(a, &path);
        if (error) return error;
        char *wanted = normal_path(path);
        free(path);
        if (!wanted) return "allocation failed";
        size_t i = 0;
        while (i < temporaries.n && strcmp(temporaries.paths[i], wanted)) ++i;
        free(wanted);
        if (i == temporaries.n) return "expected a path returned by Fs.create_temp_dir or Fs.create_temp_file";
        if ((error = temp_remove(i))) return error;
        free(temporaries.paths[i]);
        --temporaries.n;
        memmove(temporaries.paths+i, temporaries.paths+i+1, (temporaries.n-i) * sizeof(char *));
        return NULL;
    }
    if (directory) b = (Slot){.kind = TEXT, .ptr = ""};
    const char *error = temp_name(a, "prefix", 64);
    if (!error) error = temp_name(b, "suffix", 32);
    if (error) return error;
    if (temporaries.n == TEMP_ENTRIES) return "too many temporary entries (4096)";
    if (!temporaries.paths && !(temporaries.paths = malloc(TEMP_ENTRIES * sizeof(char *))))
        return "allocation failed";
    char *area = normal_path(grants.temp);
    if (!area) return "allocation failed";
    error = temp_create(f, directory, area, a, b, v);
    free(area);
    return error;
}

static void files_finish(void) {
    while (temporaries.n) {
        temp_remove(temporaries.n-1);
        free(temporaries.paths[--temporaries.n]);
    }
    free(temporaries.paths);
    memset(&temporaries, 0, sizeof temporaries);
    for (int i = 0; i < ROOTS; ++i) {
        if (roots[i] >= 0) close(roots[i]);
        roots[i] = -1;
    }
}
#endif

#ifndef _WIN32
// Strict POSIX modes can hide realpath. Fortified glibc already defines
// an inline wrapper with compiler-specific attributes.
#if !defined(__GLIBC__) || !__USE_FORTIFY_LEVEL || !defined(__fortify_function)
char *realpath(const char *restrict, char *restrict);
#endif
// Open the directories of `starts`. One that is missing makes the policy
// invalid, like a missing file root.
static int policy_scopes(const char *policy) {
    const char *slash = strrchr(policy, '/');
    size_t base = slash ? (size_t)(slash-policy) + 1 : 0;
    for (HostScope *s = grants.scopes; s; s = s->next) {
        size_t n = *s->path == '/' ? 0 : base;
        char *joined = malloc(n + strlen(s->path) + 2);
        if (!joined) return 0;
        memcpy(joined, policy, n);
        strcpy(joined+n, *s->path ? s->path : ".");
        s->full = realpath(joined, NULL);
        free(joined);
        if (!s->full || !host_utf8((unsigned char *)s->full, strlen(s->full))) return 0;
        s->fd = open(s->full, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
        if (s->fd < 0) return 0;
    }
    return 1;
}
#endif

static int policy_root(const char *policy, int root) {
    const char *path = grants.root[root], *slash = strrchr(policy, '/');
#ifdef _WIN32
    const char *back = strrchr(policy, '\\');
    if (back && (!slash || back > slash)) slash = back;
    if (*path == '\\' || (*path && path[1] == ':')) return open_root(root, path);
#endif
    if (!slash || *path == '/') return open_root(root, path);
    size_t n = (size_t)(slash-policy) + 1;
    char *joined = malloc(n + strlen(path) + 1);
    if (!joined) return 0;
    memcpy(joined, policy, n);
    strcpy(joined+n, path);
    int ok = open_root(root, joined);
    free(joined);
    return ok;
}

static const char *read_all(Context *ctx, Frame *f, int fd, const char *shown, int text, Slot *out) {
    size_t limit = text ? grants.limit : chunk_limit();
    size_t n = 0, cap = limit < HOST_CHUNK ? limit+1 : HOST_CHUNK;
    Header *h = allocate(f, cap, 1);
    if (!h) return "allocation failed";
    *out = (Slot){.kind = text ? TEXT : BYTE_ARRAY, .owner = h};
    while (n <= limit) {
        if (host_poll(ctx)) return "cancelled";
        if (n == cap) {
            cap = cap*2 < limit+1 ? cap*2 : limit+1;
            Slot *larger = realloc(h->fields, cap);
            if (!larger) return "allocation failed";
            h->fields = larger;
            buffer(h)->capacity = cap;
        }
        int64_t got = host_read_fd(fd, (unsigned char *)h->fields + n, cap-n < HOST_CHUNK ? cap-n : HOST_CHUNK);
        if (got < 0) return host_os(errno, shown);
        if (!got) break;
        n += (size_t)got;
    }
    if (text && !host_utf8((unsigned char *)h->fields, n))
        return host_error("%s: stream did not contain valid UTF-8", shown);
    if (n > limit) return text ? host_text_size(n, limit) : "byte limit exceeded";
    buffer(h)->text_len = n;
    out->ptr = h->fields;
    out->u.len = n;
    return NULL;
}

// Char arguments of Fs.csv, checked before any record is read.
static const char *csv_dialect(Slot delimiter, Slot quote) {
    int64_t d = delimiter.word, q = quote.word;
    if (d == '\r' || d == '\n' || !d || d == 0xfeff) return "invalid CSV delimiter";
    if (q <= 32 || q >= 127 || (q >= '0' && q <= '9') || (q >= 'A' && q <= 'Z') || (q >= 'a' && q <= 'z'))
        return "CSV quote must be ASCII punctuation";
    return q == d ? "CSV quote must differ from the delimiter" : NULL;
}

// Every Fs operation that takes a path, after its grant was checked.
static const char *host_file(Context *ctx, Frame *f, const char *name, int root, const Slot *args, Slot *v) {
    char *path, *shown;
    int fd = -1;
    const char *error = host_path(args[0], &path);
    if (error) return error;
    if (!(shown = host_copy(path, strlen(path)))) { free(path); return "allocation failed"; }
    if (!strcmp(name, "Fs.exists")) {
        int found = 0;
        error = files_exists(path, shown, &found);
        *v = (Slot){.kind = BOOLEAN, .word = found};
    } else if (!strncmp(name, "Fs.read_", 8)) {
        error = files_open(path, shown, &fd);
        if (!error) {
            error = read_all(ctx, f, fd, shown, !strcmp(name, "Fs.read_text"), v);
            host_close_fd(fd);
        }
    } else if (!strcmp(name, "Fs.open_reader") || !strcmp(name, "Fs.lines") || !strcmp(name, "Fs.csv")) {
        int kind = name[3] == 'o' ? FILE_READER : name[3] == 'l' ? FILE_LINES : CSV_RECORDS;
        Resource *r;
        error = files_open(path, shown, &fd);
        if (!error && kind == CSV_RECORDS && (error = csv_dialect(args[1], args[2]))) host_close_fd(fd);
        if (!error && !(error = host_open(f, kind, fd, v, &r)) && kind == CSV_RECORDS) {
            r->delimiter = (U)args[1].word;
            r->quote = (unsigned char)args[2].word;
        }
    }
#ifndef _WIN32
    else if (!strncmp(name, "Fs.replace_", 11)) error = files_replacement(name, path, shown, args[1]);
    else if (!strcmp(name, "Fs.write_at")) error = files_patch(path, shown, args[1].word, args[2]);
    else error = files_call(f, name, root, path, shown, args[1], v);
#else
    else error = win_file(ctx, f, name, root, shown, args, v);
#endif
    free(shown);
    free(path);
    return error;
}
#endif
#if defined(SHIKI_USER_HOST) && defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
// Child processes and signals. Only a program that performs one of these
// operations defines SHIKI_HOST_PROCESS, so the others never link fork, exec
// or a signal handler. POSIX only: the compiler rejects them on Windows.
#include <poll.h>
#include <signal.h>
#include <sys/wait.h>

static int same_text(Slot v, const char *s) {
    size_t n = strlen(s);
    return v.u.len == n && (!n || !memcmp(v.ptr, s, n));
}
static int same_argv(const HostName *grant, Slot path, Slot args) {
    if (!grant || !same_text(path, grant->text)) return 0;
    grant = grant->next;
    for (size_t i = 0; i < args.u.len; ++i, grant = grant->next)
        if (!grant || !same_text(array_item(args, i), grant->text)) return 0;
    return !grant;
}

typedef struct { Slot key, value; } EnvPair;
static int compare_pairs(const void *a, const void *b) {
    const Slot *x = &((const EnvPair *)a)->key, *y = &((const EnvPair *)b)->key;
    int order = memcmp(x->ptr, y->ptr, x->u.len < y->u.len ? x->u.len : y->u.len);
    return order ? order : (x->u.len > y->u.len) - (x->u.len < y->u.len);
}
static const char *read_pairs(Slot env, EnvPair *pairs) {
    for (size_t i = 0; i < env.u.len; ++i) {
        Slot pair = array_item(env, i);
        Slot k = pairs[i].key = project(pair, 0), v = pairs[i].value = project(pair, 1);
        if (!k.u.len || memchr(k.ptr, '=', k.u.len) || memchr(k.ptr, 0, k.u.len) ||
            (v.u.len && memchr(v.ptr, 0, v.u.len)))
            return "invalid or duplicate environment variable";
    }
    if (env.u.len) qsort(pairs, env.u.len, sizeof *pairs, compare_pairs);
    for (size_t i = 1; i < env.u.len; ++i)
        if (!compare_pairs(pairs+i-1, pairs+i)) return "invalid or duplicate environment variable";
    return NULL;
}
static int same_env(const HostName *grant, const EnvPair *pairs, size_t n) {
    size_t granted = 0;
    for (; grant; grant = grant->next, ++granted) {
        size_t i = 0;
        while (i < n && !(same_text(pairs[i].key, grant->text) && same_text(pairs[i].value, grant->value))) ++i;
        if (i == n) return 0;
    }
    return granted == n;
}

static int64_t monotonic_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

// Move a descriptor above the standard ones, which the child replaces. dup2
// of a descriptor onto itself would leave it closed by exec.
static int above_standard(int raw, int *fd) {
    if (raw < 0) return errno;
    *fd = fcntl(raw, F_DUPFD_CLOEXEC, 3);
    int code = *fd < 0 ? errno : 0;
    close(raw);
    return code;
}
#ifdef __linux__
extern int pipe2(int [2], int); // strict POSIX modes hide it
#endif
static int open_pipe(int fds[2]) {
    int raw[2];
#ifdef __linux__
    if (pipe2(raw, O_CLOEXEC)) return errno;
#else
    if (pipe(raw)) return errno;
#endif
    int code = above_standard(raw[0], &fds[0]), second = above_standard(raw[1], &fds[1]);
    return code ? code : second;
}
static void close_end(int *fd) {
    if (*fd >= 0) close(*fd);
    *fd = -1;
}

typedef struct {
    pid_t pid;
    int input, output, errors; // the program's ends
} Child;

// Start the child with exactly these arguments and variables. exec failures
// come back through a pipe that a successful exec closes.
static const char *child_start(char **argv, char **envp, const char *cwd, int detailed, Child *c) {
    int in[2] = {-1,-1}, out[2] = {-1,-1}, err[2] = {-1,-1}, status[2] = {-1,-1};
    // No other child may be forked while a pipe is still inherited by it. The
    // helpers of Wit.call live long and would keep it open for as long.
#ifdef SHIKI_WIT
    if (shiki_host_v2_component_spawn_begin((uint64_t)grants.timeout_ms)) return "timeout or cancellation";
#endif
    host_lock();
    int code = open_pipe(status);
    if (!code) code = open_pipe(out);
    if (!code && detailed && !(code = open_pipe(in))) code = open_pipe(err);
    if (!code && !detailed && !(code = above_standard(open("/dev/null", O_RDONLY | O_CLOEXEC), &in[0])))
        code = above_standard(open("/dev/null", O_WRONLY | O_CLOEXEC), &err[1]);
    if (!code && (c->pid = fork()) < 0) code = errno;
    if (!code && !c->pid) {
        struct sigaction act;
        memset(&act, 0, sizeof act);
        act.sa_handler = SIG_DFL;
        if (sigaction(SIGPIPE, &act, NULL) || dup2(in[0], 0) < 0 || dup2(out[1], 1) < 0 ||
            dup2(err[1], 2) < 0 || (*cwd && chdir(cwd))) code = errno;
        else { execve(argv[0], argv, envp); code = errno; }
        ssize_t ignored = write(status[1], &code, sizeof code);
        (void)ignored;
        _exit(127);
    }
    host_unlock();
#ifdef SHIKI_WIT
    shiki_host_v2_component_spawn_end();
#endif
    close_end(&status[1]);
    if (!code) {
        int failed = 0;
        if (host_read_fd(status[0], &failed, sizeof failed) == (int64_t)sizeof failed) {
            while (waitpid(c->pid, NULL, 0) < 0 && errno == EINTR) {}
            code = failed;
        }
    }
    close_end(&status[0]);
    close_end(&in[0]);
    close_end(&out[1]);
    close_end(&err[1]);
    if (code) {
        close_end(&in[1]);
        close_end(&out[0]);
        close_end(&err[0]);
        return host_os(code, NULL);
    }
    c->input = in[1];
    c->output = out[0];
    c->errors = err[0];
    int ends[] = {c->input, c->output, c->errors};
    for (int i = 0; i < 3; ++i)
        if (ends[i] >= 0) fcntl(ends[i], F_SETFL, fcntl(ends[i], F_GETFL) | O_NONBLOCK);
    return NULL;
}

// Read what is available. At most limit + 1 bytes are ever kept.
static const char *child_drain(int *fd, Bytes *b, size_t limit) {
    unsigned char chunk[4096];
    ssize_t n = read(*fd, chunk, sizeof chunk);
    if (n < 0) return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR ? NULL : host_os(errno, NULL);
    if (!n) { close_end(fd); return NULL; }
    if (!bytes_add(b, chunk, (size_t)n)) return "allocation failed";
    if (b->n <= limit) return NULL;
    return limit == HOST_LIMIT ? "output exceeds 64 KiB" : host_error("output exceeds %zu bytes", limit);
}

// Serve the three pipes together until the child has closed them and ended,
// or until `timeout_ms`. A child that failed any step is killed and reaped.
static const char *child_run(Context *ctx, Child *c, Slot input, Bytes *out, Bytes *err, int *status) {
    int64_t deadline = monotonic_ms() + grants.timeout_ms;
    size_t sent = 0;
    const char *error = NULL;
    int ended = 0;
    if (!input.u.len) close_end(&c->input);
    while (!error && !ended) {
        int64_t left = deadline - monotonic_ms();
        if (left <= 0 || host_poll(ctx)) { error = "timeout or cancellation"; break; }
        struct pollfd fds[3] = {
            {.fd = c->input, .events = POLLOUT}, {.fd = c->output, .events = POLLIN},
            {.fd = c->errors, .events = POLLIN}
        };
        int waiting = c->input >= 0 || c->output >= 0 || c->errors >= 0;
        // Without a pipe left only the end of the child is awaited.
        int wait = waiting ? (left < 50 ? (int)left : 50) : 1;
        if (poll(fds, 3, wait) < 0 && errno != EINTR) { error = host_os(errno, NULL); break; }
        if (!waiting) {
            pid_t done = waitpid(c->pid, status, WNOHANG);
            if (done < 0 && errno != EINTR) error = host_os(errno, NULL);
            ended = done == c->pid;
            continue;
        }
        if (c->input >= 0 && fds[0].revents) {
            ssize_t n = write(c->input, (const char *)input.ptr + sent, input.u.len - sent);
            if (n > 0) sent += (size_t)n;
            // The child may consume only a prefix of its input.
            if (sent == input.u.len || (n < 0 && errno == EPIPE)) close_end(&c->input);
            else if (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR)
                error = host_os(errno, NULL);
        }
        if (!error && c->output >= 0 && fds[1].revents) error = child_drain(&c->output, out, grants.receive_limit);
        if (!error && c->errors >= 0 && fds[2].revents) error = child_drain(&c->errors, err, grants.receive_limit);
    }
    close_end(&c->input);
    close_end(&c->output);
    close_end(&c->errors);
    if (!ended) {
        kill(c->pid, SIGKILL);
        while (waitpid(c->pid, status, 0) < 0 && errno == EINTR) {}
    }
    return error;
}

static const char *utf8_error(const Bytes *b) {
    for (size_t i = 0; i < b->n;) {
        size_t start = i;
        if (host_scalar(b->p, b->n, &i)) continue;
        if (i == b->n && b->p[start] >= 194 && b->p[start] <= 244)
            return host_error("incomplete utf-8 byte sequence from index %zu", start);
        return host_error("invalid utf-8 sequence of %zu bytes from index %zu", i-start, start);
    }
    return NULL;
}

static const char *process_execute(Context *ctx, Frame *f, char **argv, char **envp, const char *cwd,
                                   int detailed, Slot input, Slot *v) {
    static const char type[] = "ProcessOutput\0000\0code\0002\0stderr\0001\0stdout\0";
    Child child = {0};
    const char *error = child_start(argv, envp, cwd, detailed, &child);
    if (error) return error;
    host_pipes(1);
    Bytes out = {0}, err = {0};
    int status = 0;
    error = child_run(ctx, &child, input, &out, &err, &status);
    host_pipes(-1);
    int code = WIFEXITED(status) ? WEXITSTATUS(status) : -1;
    if (error || (error = utf8_error(&out)) || (error = utf8_error(&err))) {}
    else if (!detailed && code) error = "nonzero exit status";
    else if (code < 0) error = "process terminated without exit code";
    else if (!detailed) error = host_bytes(f, v, TEXT, out.p, out.n) ? NULL : "allocation failed";
    else {
        Slot fields[3] = {{.kind = INTEGER, .word = code}};
        if (host_bytes(f, &fields[1], TEXT, out.p, out.n) && host_bytes(f, &fields[2], TEXT, err.p, err.n))
            error = host_record(f, type, fields, 3, v);
        else { release(f, &fields[1]); error = "allocation failed"; }
    }
    free(out.p);
    free(err.p);
    return error;
}

static const char *write_pairs(char **envp, const EnvPair *pairs, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        Slot k = pairs[i].key, w = pairs[i].value;
        if (!(envp[i] = malloc(k.u.len + w.u.len + 2))) return "allocation failed";
        memcpy(envp[i], k.ptr, k.u.len);
        envp[i][k.u.len] = '=';
        if (w.u.len) memcpy(envp[i]+k.u.len+1, w.ptr, w.u.len);
        envp[i][k.u.len+1+w.u.len] = 0;
    }
    return NULL;
}
static void free_strings(char **list) {
    for (size_t i = 0; list && list[i]; ++i) free(list[i]);
    free(list);
}

// Process.run and Process.spawn have separate grants. Both need the exact
// argument vector; spawn also needs the exact environment and directory.
static const char *host_process(Context *ctx, Frame *f, const char *name, const Slot *a, Slot *v) {
    int detailed = !strcmp(name, "Process.spawn"), granted = 0;
    Slot input = {.kind = TEXT, .ptr = ""}, cwd = input, env = {0};
    const unsigned char *path = a[0].ptr;
    if (!a[0].u.len || *path != '/') return host_error("permission denied: %s", name);
    if (detailed) {
        input = a[2];
        env = a[3];
        cwd = a[4];
        if (input.u.len > HOST_LIMIT) return "input exceeds 64 KiB";
    }
    EnvPair *pairs = env.u.len ? calloc(env.u.len, sizeof *pairs) : NULL;
    if (env.u.len && !pairs) return "allocation failed";
    const char *error = read_pairs(env, pairs);
    const HostCommand *grant = detailed ? grants.spawns : grants.processes;
    for (; !error && grant && !granted; grant = grant->next)
        granted = same_argv(grant->argv, a[0], a[1]) &&
                  (!input.u.len || grant->input) && same_env(grant->env, pairs, env.u.len) &&
                  same_text(cwd, grant->cwd) && (!*grant->cwd || *grant->cwd == '/');
    if (!error && !granted) error = host_error("permission denied: %s", name);
    if (error) { free(pairs); return error; }

    // The grant matched, so no string holds a NUL.
    size_t argc = a[1].u.len, n = env.u.len, i;
    char **argv = calloc(argc+2, sizeof *argv), **envp = calloc(n+1, sizeof *envp);
    char *dir = host_copy(cwd.ptr, cwd.u.len);
    if (!argv || !envp || !dir) error = "allocation failed";
    for (i = 0; !error && i <= argc; ++i) {
        Slot s = i ? array_item(a[1], i-1) : a[0];
        if (!(argv[i] = host_copy(s.ptr, s.u.len))) error = "allocation failed";
    }
    if (!error) error = write_pairs(envp, pairs, n);
    if (!error) error = process_execute(ctx, f, argv, envp, dir, detailed, input, v);
    free_strings(argv);
    free_strings(envp);
    free(dir);
    free(pairs);
    return error;
}

// Child handles of std.process (ADR 0376). The Rust frontend has no type for
// a process, so the module holds a FileReader that reads no file. It opens an
// empty handle, starts a child into it with Process.spawn and then uses the
// stream operations: read_line returns the number of an empty handle, read
// looks at the child, read_until waits for it and close stops it. The last
// release of the handle also stops the child.
static int same_job(Slot v, const char *name, size_t n) {
    return v.u.len == n && !memcmp(v.ptr, name, n);
}
static const char *host_job_open(Frame *f, Slot *v) {
    Resource *r;
    host_lock();
    const char *error = host_open(f, FILE_READER, -1, v, &r);
    if (!error) r->started = JOB_READY;
    host_unlock();
    return error;
}
static int host_is_job(Slot v) {
    Resource *r;
    host_lock();
    int job = v.owner && host_lookup((uint64_t)v.owner->fields[0].word, &r) == HOST_OK && r->started;
    host_unlock();
    return job;
}

static const char *host_job(Context *ctx, Frame *f, const char *name, Slot v, Slot *out) {
    uint64_t handle = (uint64_t)v.owner->fields[0].word;
    int wait = !strcmp(name, "Io.read_until"), stop = !strcmp(name, "Io.close");
    int interrupted = 0, state = JOB_RUNNING, code = 0;
    if (!strcmp(name, "Io.read_line")) {
        char text[24];
        int n = snprintf(text, sizeof text, "%" PRIu64, handle);
        return host_some(f, out, TEXT, text, (size_t)n);
    }
    if (!wait && !stop && strcmp(name, "Io.read")) return "process handle is not a stream";
    for (int64_t pause = 1;; pause = pause < 20 ? pause+1 : 20) {
        Resource *r = NULL;
        int empty = 1;
        host_lock();
        if (host_lookup(handle, &r) == HOST_OK && r->job) {
            empty = 0;
            if (stop) shiki_job_kill(r->job);
            state = shiki_job_poll(r->job, &code);
        } else if (stop && r) r->started = JOB_USED;
        host_unlock();
        if (empty) return stop ? NULL : "process not started";
        if (state != JOB_RUNNING) break;
        if (!wait && !stop) return host_none(out);
        // An interrupted wait stops the child, as in Process.spawn.
        if (wait && !stop && host_poll(ctx)) stop = interrupted = 1;
        else shiki_job_pause(pause);
    }
    if (interrupted) return "timeout or cancellation";
    if (stop) return NULL;
    unsigned char byte = (unsigned char)code;
    switch (state) {
    case JOB_EXITED: return host_some(f, out, BYTE_ARRAY, &byte, 1);
    case JOB_EXPIRED: return "process deadline exceeded";
    case JOB_KILLED: return "process killed";
    default: return "process terminated without exit code";
    }
}

// Also the text of a path that leaves its directory.
static const char *scope_error(int code, const char *path) {
    if (code == JOB_OUTSIDE) return "expected a relative path inside the permitted directory";
    if (code == JOB_LINK) return host_error("path contains a symbolic link: %s", path);
    host_lock(); // strerror may share its buffer
    const char *error = host_error("%s: %s (os error %d)", path, strerror(code), code);
    host_unlock();
    return error;
}
static const char *scope_text(Slot v, char **out) {
    int nul = v.u.len && memchr(v.ptr, 0, v.u.len);
    *out = nul ? NULL : host_copy(v.ptr, v.u.len);
    return nul ? scope_error(JOB_OUTSIDE, NULL) : *out ? NULL : "allocation failed";
}

// Compare everything of a grant that is fixed. `args` starts with the
// program at index 3.
static int start_matches(const HostCommand *grant, Slot args, const EnvPair *pairs, size_t n, Slot cwd) {
    const HostName *a = grant->argv;
    size_t i = 3;
    for (; a && i < args.u.len; a = a->next, ++i)
        if (!a->scope && !same_text(array_item(args, i), a->text)) return 0;
    return !a && i == args.u.len && same_env(grant->env, pairs, n) &&
           (grant->below || same_text(cwd, grant->cwd)) &&
           (grant->output || (!array_item(args, 1).u.len && !array_item(args, 2).u.len));
}
// Resolve what may vary: the directory, and the arguments as absolute paths.
static const char *start_resolve(const HostCommand *grant, Slot args, const char *dir, int *cwd, char **argv) {
    const char *error = NULL;
    int code = 0;
    if (grant->below) code = shiki_job_directory(grant->below->fd, dir, cwd);
    else if (*dir && (*cwd = open(dir, O_RDONLY | O_DIRECTORY | O_CLOEXEC)) < 0) code = errno;
    if (code) return scope_error(code, dir);
    size_t i = 0;
    for (const HostName *a = grant->argv; a && !error; a = a->next, ++i) {
        char *text;
        if ((error = scope_text(array_item(args, i+3), &text))) break;
        argv[i] = text;
        if (!a->scope) continue;
        if ((code = shiki_job_argument(a->scope->fd, text))) { error = scope_error(code, text); break; }
        size_t n = strlen(a->scope->full), m = strlen(text);
        char *full = malloc(n + m + 2);
        if (!full) { error = "allocation failed"; break; }
        memcpy(full, a->scope->full, n);
        n -= full[n-1] == '/'; // the root directory
        full[n] = '/';
        memcpy(full+n+1, text, m+1);
        free(text);
        argv[i] = full;
    }
    return error;
}

// Process.spawn("\0start", [handle, stdout, stderr, program, args...], stdin,
// env, cwd). An empty output name discards the stream.
static const char *host_job_start(Frame *f, const Slot *a, Slot *v) {
    static const char type[] = "ProcessOutput\0000\0code\0002\0stderr\0001\0stdout\0";
    Slot args = a[1], env = a[3];
    char *dir = NULL, *names[2] = {NULL, NULL}, **argv = NULL, **envp = NULL, *id = NULL;
    int cwd = -1, out[2] = {-1, -1}, made[2] = {0, 0}, granted = 0, code = 0;
    if (args.u.len < 4) return "invalid native host call";
    if (a[2].u.len) return "Process.start does not take standard input";
    EnvPair *pairs = env.u.len ? calloc(env.u.len, sizeof *pairs) : NULL;
    if (env.u.len && !pairs) return "allocation failed";
    const char *error = read_pairs(env, pairs);
    if (!error) error = scope_text(a[4], &dir);
    for (int i = 0; !error && i < 2; ++i) error = scope_text(array_item(args, (size_t)i+1), &names[i]);
    if (error) goto done;
    error = "permission denied: Process.start";
    for (const HostCommand *grant = grants.starts; grant && !granted; grant = grant->next) {
        if (!start_matches(grant, args, pairs, env.u.len, a[4])) continue;
        // A later grant with other directories may still fit.
        free_strings(argv);
        if (cwd >= 0) close(cwd);
        cwd = -1;
        if (!(argv = calloc(args.u.len-2, sizeof *argv))) { error = "allocation failed"; break; }
        if ((error = start_resolve(grant, args, dir, &cwd, argv))) continue;
        granted = 1;
        for (int i = 0; !error && i < 2; ++i) {
            if (!*names[i]) continue;
            // Both streams may share one file.
            if (i && *names[0] && !strcmp(names[0], names[1])) out[1] = out[0];
            else if ((code = shiki_job_output(grant->output->fd, names[i], &out[i])))
                error = scope_error(code, names[i]);
            else made[i] = 1;
        }
        if (!error && !(envp = calloc(env.u.len+1, sizeof *envp))) error = "allocation failed";
        if (!error) error = write_pairs(envp, pairs, env.u.len);
        if (!error) error = scope_text(array_item(args, 0), &id);
        if (!error) {
            U limit = grant->deadline_ms ? grant->deadline_ms : grants.timeout_ms;
            Resource *r;
            host_lock();
            if (host_lookup(strtoull(id, NULL, 10), &r) != HOST_OK || r->started != JOB_READY)
                error = "process handle already used";
            else if ((r->job = shiki_job_start(argv, envp, cwd, out[0], out[1], limit, &code)))
                r->started = JOB_USED;
            else error = host_os(code, NULL);
            host_unlock();
        }
        for (int i = 0; error && i < 2; ++i) if (made[i]) shiki_job_forget(grant->output->fd, names[i], out[i]);
    }
    if (!error) {
        Slot fields[3] = {{.kind = INTEGER}};
        // The child belongs to the handle, also if this result is lost.
        if (host_bytes(f, &fields[1], TEXT, NULL, 0) && host_bytes(f, &fields[2], TEXT, NULL, 0))
            error = host_record(f, type, fields, 3, v);
        else { release(f, &fields[1]); error = "allocation failed"; }
    }
    for (int i = 0; i < 2; ++i) if (made[i]) close(out[i]);
done:
    if (cwd >= 0) close(cwd);
    free_strings(argv);
    free_strings(envp);
    free(id);
    free(dir);
    free(names[0]);
    free(names[1]);
    free(pairs);
    return error;
}

// Signals received and not yet returned by Signal.next, in delivery order.
// Any thread may run the handler, so both sides exchange the flags.
static volatile sig_atomic_t signal_pending[3];
#define signal_swap(i, v) __atomic_exchange_n(&signal_pending[i], v, __ATOMIC_SEQ_CST)
static const int signal_numbers[3] = {SIGTERM, SIGINT, SIGHUP};
static void signal_record(int number) {
    int saved = errno;
    for (int i = 0; i < 3; ++i) if (signal_numbers[i] == number) {
        if (!signal_swap(i, 1)) continue;
        // One of this kind is still undelivered. Restore the default action
        // and send it again, so repeated signals always end a stuck program.
        // Only async-signal-safe calls are allowed here.
        struct sigaction act;
        sigemptyset(&act.sa_mask);
        act.sa_flags = 0;
        act.sa_handler = SIG_DFL;
        sigaction(number, &act, NULL);
        raise(number);
    }
    errno = saved;
}
static const char *host_signal(Context *ctx, Frame *f, const char *name, Slot *v) {
    static U installed;
    if (!grants.signals) return host_error("permission denied: %s", name);
    const char *error = NULL;
    host_lock();
    for (int i = 0; !error && i < 3; ++i) {
        if (!(grants.signals & ~installed & (1u << i))) continue;
        struct sigaction act;
        memset(&act, 0, sizeof act);
        act.sa_handler = signal_record;
        act.sa_flags = SA_RESTART;
        if (sigaction(signal_numbers[i], &act, NULL)) error = host_os(errno, NULL);
        else installed |= 1u << i;
    }
    host_unlock();
    if (error || !strcmp(name, "Signal.listen")) return error;
    fflush(stdout); // the wait has no end of its own
    for (;;) {
        if (host_poll(ctx)) return "timeout or cancellation";
        const char *taken = NULL;
        for (int i = 0; i < 3 && !taken; ++i)
            if (signal_swap(i, 0)) taken = host_signals[i];
        if (taken) return host_bytes(f, v, TEXT, taken, strlen(taken)) ? NULL : "allocation failed";
        struct timespec pause = {0, 4000000};
        nanosleep(&pause, NULL);
    }
}
#endif
#ifdef SHIKI_USER_HOST
// Only user objects that perform a sequential host operation import this
// helper. The bootstrap bridge and JIT do not share its state or symbols.
static int host_argc;
static int host_cli_json;
static char **host_argv;

#ifdef SHIKI_WIT
// `policy_document` decodes strings in place, so this reads a copy.
static int wit_policy(const char *document, size_t n, const char *path) {
    ShikiHostV2Text text = {(const uint8_t *)document, n};
    ShikiHostV2Text name = {(const uint8_t *)path, strlen(path)};
    return !shiki_host_v2_component_open(&text, &name, (uint64_t)grants.timeout_ms);
}
#endif

// `path` names the open `file`, in UTF-8 on Windows.
static int load_grants(FILE *file, const char *path) {
    size_t n = 0, cap = 4096;
    char *buf = malloc(cap+1);
    int ok = 0;
    while (buf) {
        n += fread(buf+n, 1, cap-n, file);
        if (ferror(file)) break;
        if (n < cap) {
            buf[n] = 0;
            char *p = buf;
            grants.text = buf; // the parsed names point into the document
            ok = !memchr(buf, 0, n) && host_utf8((unsigned char *)buf, n);
#if defined(SHIKI_NET) || defined(SHIKI_WIT)
            // The names are decoded in place, so the providers read a copy.
            char *json = ok ? host_copy(buf, n) : NULL;
            ok = json != NULL;
#endif
            ok = ok && policy_document(&p, &grants);
#ifdef SHIKI_NET
            if (ok) {
                const char *error = net_policy(json, n, path);
                if (error) fprintf(stderr, "error: %s\n", error);
                ok = !error;
            }
#endif
#ifdef SHIKI_WIT
            ok = ok && wit_policy(json, n, path);
#endif
#if defined(SHIKI_NET) || defined(SHIKI_WIT)
            free(json);
#endif
            for (int root = 0; ok && root < ROOTS; ++root)
                ok = !grants.root[root] || policy_root(path, root);
#ifndef _WIN32
            ok = ok && policy_scopes(path);
#endif
            fclose(file);
            return ok;
        }
        if (cap > SIZE_MAX/2-1) break;
        cap *= 2;
        char *larger = realloc(buf, cap+1);
        if (!larger) break;
        buf = larger;
    }
    free(buf);
    fclose(file);
    return 0;
}

#ifdef _WIN32
#include <corecrt_startup.h>
// Keep the SDK types distinct from the runtime slot tags (see startup.c).
#define BOOLEAN WinBoolean
#define VARIANT WinVariant
#include <bcrypt.h>
#include <userenv.h>
#undef VARIANT
#undef BOOLEAN
#ifdef _MSC_VER
// Programs without provider archives also link the user host table.
#pragma comment(lib, "bcrypt.lib")
#pragma comment(lib, "userenv.lib")
#pragma comment(lib, "advapi32.lib")
#endif

static const char *host_to_utf8(const wchar_t *wide, char **out, const char *invalid) {
    int n = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, NULL, 0, NULL, NULL);
    if (!n) return invalid;
    char *text = malloc((size_t)n);
    if (!text) return "allocation failed";
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, text, n, NULL, NULL)) {
        free(text);
        return invalid;
    }
    *out = text;
    return NULL;
}

// `argv` has the code page of the system, which cannot express every path.
// The wide arguments are split by the same rules, so the index is the same.
static int policy_argument(char **argv, int i) {
    (void)argv;
    if (_configure_wide_argv(_crt_argv_unexpanded_arguments) || !__wargv) return 0;
    const wchar_t *wide = __wargv[i];
    char *path;
    if (host_to_utf8(wide, &path, "path is not UTF-8")) return 0;
    FILE *file = _wfopen(wide, L"rb");
    int ok = file && load_grants(file, path);
    free(path);
    return ok;
}
#else
static int policy_argument(char **argv, int i) {
    FILE *file = fopen(argv[i], "rb");
    return file && load_grants(file, argv[i]);
}
#endif

#ifdef SHIKI_NET
static void net_finish(int counted);
#endif
static void host_finish(void) {
#ifdef SHIKI_NET
    net_finish(getenv("SHIKI_NATIVE_COUNTS") != NULL);
#endif
    resources_finish(getenv("SHIKI_NATIVE_COUNTS") != NULL);
    files_finish();
    policy_free(&grants);
}

static int host_start(int argc, char **argv) {
    grants = (HostPolicy){.limit = 4*MIB, .clock_allowed = 1,
                          .timeout_ms = 10000, .receive_limit = HOST_LIMIT};
#if defined(SHIKI_NET) && !defined(_WIN32)
    host_pipes(1); // for the whole run: sockets stay open between calls
#endif
    if (argc <= 0) {
        host_argc = 0;
        host_argv = NULL;
        return 1;
    }
#ifdef SHIKI_WIT
    // The policy already goes to the provider, before any task starts.
    if (shiki_host_v2_check_abi(SHIKI_HOST_V2_ABI_VERSION)) {
        fputs("error: the host provider library has another ABI version\n", stderr);
        return 0;
    }
#endif
    int i = 1;
    const char *diagnostics = getenv("SHIKI_DIAGNOSTIC_FORMAT");
    host_cli_json = diagnostics && !strcmp(diagnostics, "json");
    if (i < argc && !strcmp(argv[i], "--format=json")) { host_cli_json = 1; ++i; }
    if (i < argc && !strcmp(argv[i], "--policy")) {
        if (++i == argc || !policy_argument(argv, i++)) {
            host_finish();
            fputs("error: invalid policy or missing policy file\n", stderr);
            return 0;
        }
    }
    if (i < argc && (!strcmp(argv[i], "--policy") || !strncmp(argv[i], "--policy=", 9))) {
        host_finish();
        fputs("error: expected one --policy FILE before --\n", stderr);
        return 0;
    }
    if (i < argc && !strcmp(argv[i], "--")) ++i;
    host_argc = argc-i;
    host_argv = argv+i;
    return 1;
}

static const char *host_clock(int monotonic, Slot *out) {
    static int64_t origin;
    int64_t now;
#ifdef _WIN32
    if (monotonic) {
        LARGE_INTEGER t, hz;
        if (!QueryPerformanceFrequency(&hz) || !QueryPerformanceCounter(&t)) return "clock unavailable";
        now = t.QuadPart / hz.QuadPart * 1000000000 +
              t.QuadPart % hz.QuadPart * 1000000000 / hz.QuadPart;
    } else {
        FILETIME time;
        GetSystemTimeAsFileTime(&time);
        now = (int64_t)(((uint64_t)time.dwHighDateTime << 32) | time.dwLowDateTime)
              / 10000 - INT64_C(11644473600000);
    }
#else
    struct timespec t;
    if (clock_gettime(monotonic ? CLOCK_MONOTONIC : CLOCK_REALTIME, &t)) return "clock unavailable";
    if (t.tv_sec < 0) return "clock before UNIX epoch";
    now = monotonic ? (int64_t)t.tv_sec * 1000000000 + t.tv_nsec
                    : (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
#endif
    if (monotonic && !origin) origin = now;
    *out = (Slot){.kind = INTEGER, .word = monotonic ? now-origin : now};
    return NULL;
}

static int host_argument(Frame *f, Slot *v, const char *arg) {
    const unsigned char *p = (const unsigned char *)arg;
    size_t n = strlen(arg), used = 0;
    if (host_utf8(p, n)) return host_bytes(f, v, TEXT, p, n);
    if (n > SIZE_MAX/3) return 0;
    Header *h = allocate(f, 3*n, 1);
    if (!h) return 0;
    unsigned char *out = (unsigned char *)h->fields;
    for (size_t i = 0; i < n;) {
        size_t start = i;
        int valid = host_scalar(p, n, &i);
        size_t len = valid ? i-start : 3;
        memcpy(out+used, valid ? p+start : (const unsigned char *)"\xef\xbf\xbd", len);
        used += len;
    }
    buffer(h)->text_len = used;
    *v = (Slot){.kind = TEXT, .owner = h, .ptr = out, .u.len = used};
    return 1;
}

// Transfer a payload into a boxed variant. Io.read has an outer boxed
// Result because its Option payload can itself have a null owner.
// An ordinary fixed variant; only the resources themselves stay separate.
static int host_box(Frame *f, Slot *v, const char *name, U tag) {
    Header *h = allocate_fixed(f, 1);
    if (!h) return 0;
    h->len = 1;
    h->depth = depth(*v) + 1;
    h->desc->name = name;
    h->tag = tag;
    h->fields[0] = *v;
    *v = (Slot){.kind = VARIANT, .word = tag, .owner = h, .ptr = h->fields, .u.len = 1};
    return 1;
}

typedef struct {
    Context *ctx;
    Frame *f;
    const char *name;
    Slot a[5], out;
} HostCall;

static const char *op_clock(HostCall *c) {
    return host_clock(!strcmp(c->name, "Clock.monotonic_nanos"), &c->out);
}

static const char *op_args(HostCall *c) {
    Header *h = allocate(c->f, (size_t)host_argc, sizeof(Slot));
    if (!h) return "allocation failed";
    h->depth = 1;
    h->len = (size_t)host_argc;
    c->out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
    for (int i = 0; i < host_argc; ++i)
        if (!host_argument(c->f, &h->fields[i], host_argv[i])) return "allocation failed";
    return NULL;
}

static const char *op_stderr(HostCall *c) {
    Slot a = c->a[0];
    const char *error = NULL;
    host_lock(); // one line
    errno = 0;
    if (fwrite(a.ptr, 1, a.u.len, stderr) != a.u.len || fputc('\n', stderr) == EOF || fflush(stderr))
        error = host_os(errno, NULL);
    host_unlock();
    return error;
}

static const char *op_read_line(HostCall *c) {
    input_lock();
    const char *error = host_read_line(c->f, &c->out);
    input_unlock();
    return error;
}

static int same_name(Slot v, const char *s) {
    return v.u.len == strlen(s) && (!v.u.len || !memcmp(v.ptr, s, v.u.len));
}
static int console_terminal(int fd) {
#ifdef _WIN32
    return _isatty(fd) != 0;
#else
    return isatty(fd);
#endif
}

static const char *op_is_terminal(HostCall *c) {
    if (same_name(c->a[0], "shiki:cli:diagnostic-json")) {
        c->out = (Slot){.kind = BOOLEAN, .word = host_cli_json};
        return NULL;
    }
    int fd = same_name(c->a[0], "stdout") ? 1 : same_name(c->a[0], "stderr") ? 2 : 0;
    if (!fd) return "expected stdout or stderr";
    c->out = (Slot){.kind = BOOLEAN, .word = console_terminal(fd)};
    return NULL;
}

static const char *op_color(HostCall *c) {
    static const char *const names[] = {
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"
    };
    int color = 0;
    while (color < 8 && !same_name(c->a[1], names[color])) ++color;
    if (color == 8)
        return "unknown terminal color; expected one of 'black', 'red', 'green', "
               "'yellow', 'blue', 'magenta', 'cyan' or 'white'";
    Slot text = c->a[0];
    const char *plain = getenv("NO_COLOR");
    int styled = console_terminal(1) && (!plain || !*plain);
    Header *h = allocate(c->f, text.u.len + (styled ? 9 : 0), 1);
    if (!h) return "allocation failed";
    unsigned char *p = (unsigned char *)h->fields;
    if (styled) { memcpy(p, "\x1b[30m", 5); p[3] = (unsigned char)('0' + color); p += 5; }
    if (text.u.len) memcpy(p, text.ptr, text.u.len);
    if (styled) memcpy(p + text.u.len, "\x1b[0m", 4);
    c->out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = buffer(h)->text_len};
    return NULL;
}

static const char *op_progress(HostCall *c) {
    int64_t done = c->a[0].word, total = c->a[1].word;
    Slot label = c->a[2];
    if (total <= 0 || done < 0 || done > total) return "expected 0 <= done <= total and total > 0";
    if (!console_terminal(2)) return NULL;
    // 100 * done / total without a product that could exceed 64 bits.
    int percent = 0;
    uint64_t rest = 0;
    for (int i = 0; i < 100; ++i)
        if ((rest += (uint64_t)done) >= (uint64_t)total) { rest -= (uint64_t)total; ++percent; }
    host_lock();
    errno = 0;
    fputs("\r\x1b[2K", stderr);
    fwrite(label.ptr, 1, label.u.len, stderr);
    fprintf(stderr, " %" PRId64 "/%" PRId64 " (%3d%%)%s", done, total, percent, done == total ? "\n" : "");
    const char *error = fflush(stderr) || ferror(stderr) ? host_os(errno, NULL) : NULL;
    host_unlock();
    return error;
}

static const char *op_stream(HostCall *c) {
    static const struct { const char *name; int kind; } opened[] = {
        {"Io.stdin", STDIN_STREAM}, {"Io.stdout", STDOUT_STREAM},
        {"Io.stderr", STDERR_STREAM}, {"Io.buffer", BYTE_BUFFER}
    };
    for (size_t i = 0; i < sizeof opened / sizeof *opened; ++i)
        if (!strcmp(c->name, opened[i].name))
            return host_open(c->f, opened[i].kind, -1, &c->out, NULL);
    Resource *r;
    const char *error = "stream closed";
    int kind = -1, direct = 0;
#ifdef SHIKI_JOBS
    if (host_is_job(c->a[0])) return host_job(c->ctx, c->f, c->name, c->a[0], &c->out);
#endif
    host_lock();
    if (host_lookup((uint64_t)c->a[0].owner->fields[0].word, &r) == HOST_OK) {
        // The argument keeps the row alive after the lock is released.
        kind = r->kind;
        direct = (kind == STDOUT_STREAM || kind == STDERR_STREAM) &&
                 r->state == STREAM_OPEN && strcmp(c->name, "Io.close");
        if (kind != STDIN_STREAM && !direct)
            error = host_stream(c->f, r, c->name, c->a[1], c->a[2], &c->out);
    }
    host_unlock();
    if (kind == STDIN_STREAM) {
        input_lock();
        error = host_stream(c->f, r, c->name, c->a[1], c->a[2], &c->out);
        input_unlock();
    } else if (direct)
        error = console_write(kind == STDOUT_STREAM ? stdout : stderr, c->name, c->a[1]);
    return error;
}
static const char *op_cursor(HostCall *c) {
    Resource *r;
    host_lock();
    const char *error = host_lookup((uint64_t)c->a[0].owner->fields[0].word, &r) == HOST_OK
        ? host_cursor(c->f, r, c->name, &c->out) : "file stream closed";
    host_unlock();
    return error;
}

static const char *op_random_access(HostCall *c) {
    Resource *r;
    host_lock();
    const char *error = host_lookup((uint64_t)c->a[0].owner->fields[0].word, &r) == HOST_OK
        ? reader_random(c->f, r, c->name, c->a[1], c->a[2], &c->out) : "stream closed";
    host_unlock();
    return error;
}

static const char *op_read(HostCall *c) {
    return host_file(c->ctx, c->f, c->name, READ_ROOT, c->a, &c->out);
}
static const char *op_open_reader(HostCall *c) {
#ifdef SHIKI_JOBS
    // std.process: an empty child handle, which gives access to nothing.
    if (same_job(c->a[0], "\0process", 8)) return host_job_open(c->f, &c->out);
#endif
    return host_granted(READ_ROOT) ? op_read(c) : host_error("permission denied: %s", c->name);
}

#ifndef _WIN32
#include <pwd.h>
#include <sys/types.h>
// Declared here because strict POSIX modes hide it. At most 256 bytes a call.
int getentropy(void *, size_t);
#endif

static const char *op_create(HostCall *c) {
    return host_file(c->ctx, c->f, c->name, CREATE_ROOT, c->a, &c->out);
}
static const char *op_modify(HostCall *c) {
    return host_file(c->ctx, c->f, c->name, MODIFY_ROOT, c->a, &c->out);
}
static const char *op_temporary(HostCall *c) {
    host_lock();
    const char *error = files_temporary(c->f, c->name, c->a[0], c->a[1], &c->out);
    host_unlock();
    return error;
}

// Values never appear in a message. Only Windows needs a converted copy.
typedef struct { const char *text; char *owned; } EnvValue;

static const char *environment_value(const char *key, EnvValue *value) {
#ifdef _WIN32
    wchar_t name[32768], wide[32768];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, key, -1, name, 32768))
        return "invalid environment variable name";
    SetLastError(ERROR_SUCCESS);
    DWORD n = GetEnvironmentVariableW(name, wide, 32768);
    if (!n) {
        DWORD code = GetLastError();
        if (code == ERROR_ENVVAR_NOT_FOUND) return NULL;
        if (code != ERROR_SUCCESS) return "environment value unavailable";
        wide[0] = 0; // present but empty
    }
    if (n >= 32768) return "environment value too long";
    const char *error = host_to_utf8(wide, &value->owned, "environment value is not UTF-8");
    value->text = value->owned;
    return error;
#else
    value->text = getenv(key);
    return value->text && !host_utf8((const unsigned char *)value->text, strlen(value->text))
        ? "environment value is not UTF-8" : NULL;
#endif
}
static const char *op_env_get(HostCall *c) {
    const HostName *grant = grants.environment;
    while (grant && !same_name(c->a[0], grant->text)) grant = grant->next;
    if (!grant) return host_error("permission denied: %s", c->name);
    EnvValue value = {0};
    const char *error = environment_value(grant->text, &value);
    if (error) return error;
    if (!value.text) return host_none(&c->out);
    size_t n = strlen(value.text);
    error = n > HOST_LIMIT ? "environment value exceeds 64 KiB"
        : host_some(c->f, &c->out, TEXT, value.text, n);
    free(value.owned);
    return error;
}
// Only the granted names, sorted and once each. The process environment is
// never enumerated.
static const char *op_env_list(HostCall *c) {
    if (!grants.environment) return host_error("permission denied: %s", c->name);
    size_t count = 0, left = HOST_LIMIT;
    for (const HostName *n = grants.environment; n; n = n->next) ++count;
    Header *h = allocate(c->f, count, sizeof(Slot));
    if (!h) return "allocation failed";
    h->depth = 1;
    c->out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
    for (const char *last = NULL;;) {
        const char *key = NULL;
        for (const HostName *n = grants.environment; n; n = n->next)
            if ((!last || strcmp(n->text, last) > 0) && (!key || strcmp(n->text, key) < 0)) key = n->text;
        if (!key) return NULL;
        last = key;
        EnvValue value = {0};
        const char *error = environment_value(key, &value);
        if (error) return error;
        if (!value.text) continue;
        size_t k = strlen(key), n = strlen(value.text);
        if (k + n > left) { free(value.owned); return "environment list exceeds 64 KiB"; }
        left -= k + n;
        Header *pair = allocate_fixed_zeroed(c->f, 2);
        if (!pair) { free(value.owned); return "allocation failed"; }
        pair->len = 2;
        pair->depth = 1;
        pair->desc->name = ""; // a tuple displays no name
        h->depth = 2;
        h->fields[h->len] = (Slot){.kind = VARIANT, .owner = pair, .ptr = pair->fields, .u.len = 2};
        c->out.u.len = ++h->len;
        if (!host_bytes(c->f, &pair->fields[0], TEXT, key, k) ||
            !host_bytes(c->f, &pair->fields[1], TEXT, value.text, n)) error = "allocation failed";
        free(value.owned);
        if (error) return error;
    }
}

static const char *entropy(unsigned char *p, size_t n) {
#ifdef _WIN32
    if (n && BCryptGenRandom(NULL, p, (ULONG)n, BCRYPT_USE_SYSTEM_PREFERRED_RNG) < 0)
        return "OS entropy unavailable";
#else
    for (size_t i = 0; i < n; i += 256)
        if (getentropy(p+i, n-i < 256 ? n-i : 256)) return "OS entropy unavailable";
#endif
    return NULL;
}
static const char *op_random(HostCall *c) {
    int64_t n = c->a[0].word;
    if (n < 0 || n > HOST_LIMIT) return "expected a random byte count of 0..65536";
    Header *h = allocate(c->f, (size_t)n, 1);
    if (!h) return "allocation failed";
    c->out = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields, .u.len = (size_t)n};
    return entropy((unsigned char *)h->fields, (size_t)n);
}
static const char *op_uuid(HostCall *c) {
    unsigned char b[16];
    char text[37], *out = text;
    const char *error = entropy(b, sizeof b);
    if (error) return error;
    b[6] = (unsigned char)((b[6] & 15) | 64); // version 4
    b[8] = (unsigned char)((b[8] & 63) | 128); // RFC 9562 variant
    for (int i = 0; i < 16; ++i) {
        if (i == 4 || i == 6 || i == 8 || i == 10) *out++ = '-';
        out += snprintf(out, 3, "%02x", b[i]);
    }
    return host_bytes(c->f, &c->out, TEXT, text, 36) ? NULL : "allocation failed";
}

// Host facts are informational. Fs rejects absolute paths, so none of these
// widens file access.
#ifdef _WIN32
static int win_separator(wchar_t ch) { return ch == L'\\' || ch == L'/'; }

static int win_absolute(const wchar_t *path) {
    if ((path[0] >= L'A' && path[0] <= L'Z') || (path[0] >= L'a' && path[0] <= L'z'))
        return path[1] == L':' && win_separator(path[2]);
    if (!win_separator(path[0]) || !win_separator(path[1])) return 0;
    // UNC server and share, or an extended-length path prefix.
    const wchar_t *end = wcspbrk(path + 2, L"\\/");
    return end && end > path + 2 && end[1] && !win_separator(end[1]);
}

static const char *win_system_text(HostCall *c, const wchar_t *wide, const char *directory) {
    if (directory && !win_absolute(wide)) return host_error("%s is not an absolute path", directory);
    char *text;
    const char *error = host_to_utf8(wide, &text, directory ? "path is not UTF-8" : "hostname is not UTF-8");
    if (error) return error;
    size_t n = strlen(text);
    if (!directory && (!n || n > 255)) error = "hostname unavailable";
    else if (n > HOST_LIMIT) error = "path exceeds 64 KiB";
    else if (!host_bytes(c->f, &c->out, TEXT, text, n)) error = "allocation failed";
    free(text);
    return error;
}

static const char *win_system(HostCall *c, const char *fact) {
    wchar_t wide[32768];
    DWORD n = 32768;
    if (!strcmp(fact, "pid")) {
        c->out = (Slot){.kind = INTEGER, .word = GetCurrentProcessId()};
        return NULL;
    }
    if (!strcmp(fact, "hostname")) {
        if (!GetComputerNameExW(ComputerNameDnsHostname, wide, &n)) return "hostname unavailable";
        return win_system_text(c, wide, NULL);
    }
    if (!strcmp(fact, "cwd")) {
        n = GetCurrentDirectoryW(n, wide);
        if (!n || n >= 32768) return "working directory unavailable";
        return win_system_text(c, wide, "working directory");
    }
    if (!strcmp(fact, "temp_dir")) {
        n = GetTempPathW(n, wide);
        if (!n || n >= 32768) return "temporary directory unavailable";
        return win_system_text(c, wide, "temporary directory");
    }
    n = GetEnvironmentVariableW(L"USERPROFILE", wide, n);
    if (n >= 32768) return "home directory unavailable";
    if (!n) {
        HANDLE token;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return host_none(&c->out);
        n = 32768;
        int found = GetUserProfileDirectoryW(token, wide, &n);
        CloseHandle(token);
        if (!found || !*wide) return host_none(&c->out);
    }
    const char *error = win_system_text(c, wide, "home directory");
    if (!error) { c->out.inner = TEXT; c->out.kind = NICHE_OPT; }
    return error;
}
#else
static const char *system_path(HostCall *c, const char *what, const char *path) {
    size_t n = strlen(path);
    if (*path != '/') return host_error("%s is not an absolute path", what);
    if (!host_utf8((const unsigned char *)path, n)) return "path is not UTF-8";
    if (n > HOST_LIMIT) return "path exceeds 64 KiB";
    return host_bytes(c->f, &c->out, TEXT, path, n) ? NULL : "allocation failed";
}
#endif
static const char *system_platform(HostCall *c) {
#if defined(_WIN32)
    const char *os = "windows";
#elif defined(__APPLE__)
    const char *os = "macos";
#elif defined(__linux__)
    const char *os = "linux";
#elif defined(__FreeBSD__)
    const char *os = "freebsd";
#else
    const char *os = "unix";
#endif
#if defined(__x86_64__) || defined(_M_X64)
    const char *arch = "x86_64";
#elif defined(__aarch64__) || defined(_M_ARM64)
    const char *arch = "aarch64";
#elif defined(__riscv)
    const char *arch = "riscv64";
#else
    const char *arch = "unknown";
#endif
    static const char type[] = "Platform\0001\0arch\0003\0cpu_count\0002\0family\0000\0os\0";
#ifdef _WIN32
    const char *family = "windows";
    DWORD cpus = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
#else
    const char *family = "unix";
    long cpus = sysconf(_SC_NPROCESSORS_ONLN);
#endif
    if (cpus < 1) return "CPU count unavailable";
    Slot fields[4] = {{0}, {0}, {0}, {.kind = INTEGER, .word = cpus}};
    const char *text[] = {os, arch, family};
    for (int i = 0; i < 3; ++i) if (!host_bytes(c->f, &fields[i], TEXT, text[i], strlen(text[i]))) {
        while (i) release(c->f, &fields[--i]);
        return "allocation failed";
    }
    return host_record(c->f, type, fields, 4, &c->out);
}
static const char *op_system(HostCall *c) {
    const char *fact = c->name+4;
    U bit = 0;
    while (host_facts[bit] && strcmp(fact, host_facts[bit])) ++bit;
    if (!(grants.facts & (1u << bit))) return host_error("permission denied: %s", c->name);
    if (!strcmp(fact, "platform")) return system_platform(c);
#ifdef _WIN32
    return win_system(c, fact);
#else
    if (!strcmp(fact, "pid")) {
        c->out = (Slot){.kind = INTEGER, .word = getpid()};
        return NULL;
    }
    if (!strcmp(fact, "hostname")) {
        char name[257] = {0};
        if (gethostname(name, 256)) return host_os(errno, NULL);
        size_t n = strlen(name);
        if (!host_utf8((unsigned char *)name, n)) return "hostname is not UTF-8";
        if (!n || n > 255) return "hostname unavailable";
        return host_bytes(c->f, &c->out, TEXT, name, n) ? NULL : "allocation failed";
    }
    if (!strcmp(fact, "cwd")) {
        size_t cap = 4096;
        char *path = malloc(cap);
        while (path && !getcwd(path, cap)) {
            int code = errno;
            free(path);
            if (code != ERANGE) return host_os(code, NULL);
            path = malloc(cap *= 2);
        }
        if (!path) return "allocation failed";
        const char *error = system_path(c, "working directory", path);
        free(path);
        return error;
    }
    if (!strcmp(fact, "temp_dir")) {
        const char *path = getenv("TMPDIR");
        return system_path(c, "temporary directory", path ? path : "/tmp");
    }
    const char *home = getenv("HOME");
    host_lock(); // getpwuid returns its own buffer
    if (!home) {
        struct passwd *user = getpwuid(getuid());
        home = user ? user->pw_dir : NULL;
    }
    int known = home && *home;
    const char *error = known ? system_path(c, "home directory", home) : host_none(&c->out);
    host_unlock();
    if (known && !error) { c->out.inner = TEXT; c->out.kind = NICHE_OPT; }
    return error;
#endif
}
#if defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
static const char *op_process(HostCall *c) {
    if (!strcmp(c->name, "Process.spawn") && same_job(c->a[0], "\0start", 6))
        return host_job_start(c->f, c->a, &c->out);
    return host_process(c->ctx, c->f, c->name, c->a, &c->out);
}
static const char *op_signal(HostCall *c) { return host_signal(c->ctx, c->f, c->name, &c->out); }
#endif

// The operations of a standalone program. `grant` is checked before the
// arguments are read, `SELF` operations check a finer grant themselves.
// Argument kinds: s String, i Int, c Char, a Array, d String or Array[Int],
// h stream handle, f file reader, l line cursor, r record cursor.
enum { FREE, SELF, CLOCK, RANDOM, READ, CREATE, MODIFY };
static const struct {
    const char *name, *args;
    int grant;
    const char *(*call)(HostCall *);
} host_table[] = {
    {"Io.read", "hi", FREE, op_stream},
    {"Io.read_line", "h", FREE, op_stream},
    {"Io.write", "hd", FREE, op_stream},
    {"Io.read_until", "hii", FREE, op_stream},
    {"Io.contents", "h", FREE, op_stream},
    {"Io.flush", "h", FREE, op_stream},
    {"Io.close", "h", FREE, op_stream},
    {"Io.stdin", "", FREE, op_stream},
    {"Io.stdout", "", FREE, op_stream},
    {"Io.stderr", "", FREE, op_stream},
    {"Io.buffer", "", FREE, op_stream},
    {"Clock.monotonic_nanos", "", CLOCK, op_clock},
    {"Clock.now_millis", "", CLOCK, op_clock},
    {"Cli.args", "", FREE, op_args},
    {"Cli.stderr", "s", FREE, op_stderr},
    {"Cli.read_line", "", FREE, op_read_line},
    {"Cli.is_terminal", "s", FREE, op_is_terminal},
    {"Cli.color", "ss", FREE, op_color},
    {"Cli.progress", "iis", FREE, op_progress},
    {"Fs.next", "l", FREE, op_cursor},
    {"Fs.close", "l", FREE, op_cursor},
    {"Fs.next_record", "r", FREE, op_cursor},
    {"Fs.close_records", "r", FREE, op_cursor},
    {"Fs.read_at", "fii", FREE, op_random_access},
    {"Fs.seek", "fsi", FREE, op_random_access},
    {"Fs.position", "f", FREE, op_random_access},
    {"Fs.exists", "s", READ, op_read},
    {"Fs.read_text", "s", READ, op_read},
    {"Fs.read_bytes", "s", READ, op_read},
    {"Fs.open_reader", "s", SELF, op_open_reader},
    {"Fs.lines", "s", READ, op_read},
    {"Fs.csv", "scc", READ, op_read},
    {"Fs.list", "s", READ, op_read},
    {"Fs.metadata", "s", READ, op_read},
    {"Fs.create_dir", "s", CREATE, op_create},
    {"Fs.write_text", "ss", CREATE, op_create},
    {"Fs.write_bytes", "sa", CREATE, op_create},
    {"Fs.create_writer", "s", CREATE, op_create},
    {"Fs.remove", "s", MODIFY, op_modify},
    {"Fs.rename", "ss", MODIFY, op_modify},
    {"Fs.append_text", "ss", MODIFY, op_modify},
    {"Fs.append_writer", "s", MODIFY, op_modify},
    {"Fs.write_at", "sia", MODIFY, op_modify},
    {"Fs.replace_text", "ss", SELF, op_modify},
    {"Fs.replace_bytes", "sa", SELF, op_modify},
    {"Fs.create_temp_dir", "s", SELF, op_temporary},
    {"Fs.create_temp_file", "ss", SELF, op_temporary},
    {"Fs.remove_temp", "s", SELF, op_temporary},
    {"Env.get", "s", SELF, op_env_get},
    {"Env.list", "", SELF, op_env_list},
    {"Random.bytes", "i", RANDOM, op_random},
    {"Uuid.v4", "", RANDOM, op_uuid},
    {"Sys.platform", "", SELF, op_system},
    {"Sys.hostname", "", SELF, op_system},
    {"Sys.pid", "", SELF, op_system},
    {"Sys.cwd", "", SELF, op_system},
    {"Sys.home_dir", "", SELF, op_system},
    {"Sys.temp_dir", "", SELF, op_system},
#if defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
    {"Process.run", "sa", SELF, op_process},
    {"Process.spawn", "sasas", SELF, op_process},
    {"Signal.listen", "", SELF, op_signal},
    {"Signal.next", "", SELF, op_signal},
#endif
};

static int host_allowed(int grant) {
    switch (grant) {
    case CLOCK: return grants.clock_allowed;
    case RANDOM: return grants.random_allowed;
    case READ: return host_granted(READ_ROOT);
    case CREATE: return host_granted(CREATE_ROOT);
    case MODIFY: return host_granted(MODIFY_ROOT);
    default: return 1;
    }
}
static int host_accepts(char kind, Slot v) {
    int array = v.kind == ARRAY || v.kind == BYTE_ARRAY;
    int handle = v.kind == RECORD && v.owner ? host_kind(v.owner) : -1;
    switch (kind) {
    case 's': return v.kind == TEXT;
    case 'i': return v.kind == INTEGER;
    case 'c': return v.kind == CHARACTER;
    case 'a': return array;
    case 'd': return array || v.kind == TEXT;
    case 'h': return handle >= FILE_READER && handle <= STDERR_STREAM;
    case 'f': return handle == FILE_READER;
    case 'l': return handle == FILE_LINES;
    case 'r': return handle == CSV_RECORDS;
    default: return 0;
    }
}

// End an operation: the value or the error in the shape its site expects.
// `error` may be the text of host_error. Takes ownership of `v`.
static U host_answer(Context *ctx, Frame *f, const Site *s, Slot v, const char *error) {
    int stopped = host_poll(ctx), copied = 1;
    host_stopped = 0;
    if (stopped || error) release(f, &v);
    if (error && !stopped)
        copied = strcmp(error, "allocation failed") && host_bytes(f, &v, TEXT, error, strlen(error));
    free(host_message);
    host_message = NULL;
    if (stopped) return 1;
    if (!copied) goto oom;
    if (s->imm) {
        v.inner = v.kind;
        if (v.owner) v.kind = error ? NICHE_ERR : NICHE_OK;
        else { v.kind = INLINE; v.u.len = (size_t)v.word; v.ptr = "Ok"; }
        v.word = error != NULL;
    } else if (!host_box(f, &v, error ? "Err" : "Ok", error != NULL)) goto oom;
    f->slots[s->dst] = v;
    return 0;
oom:
    release(f, &v);
    return report(ctx, s, 7, "allocation failed");
}
#ifdef SHIKI_NET
// Returns -1 for an operation of another module.
static int net_perform(Context *ctx, Frame *f, const Site *s, const char *name);
#endif
#ifdef SHIKI_STREAMS
static int stream_wrapped(Slot v) {
    return v.kind == RECORD && v.owner && stream_owned(v.owner);
}
static int stream_perform(Context *ctx, Frame *f, const Site *s, const char *name);
#endif

U shiki_rt_perform(Context *ctx, Frame *f, const Site *s) {
    const char *name = (const char *)(s->ids+s->n);
    Slot a = s->n ? f->slots[s->ids[0]] : (Slot){0};
    if (shiki_rt_poll(ctx)) return 1;
    if (!strcmp(name, "Cli.exit") && a.kind == INTEGER) {
        if ((uint64_t)a.word > 255) return report(ctx, s, 9, "SHK-R011 exit code must be 0..255");
        host_lock();
        if (host_exit < 0) host_exit = (int)a.word;
        host_unlock();
        return 1; // Take the normal unwind edge to release frames and handles.
    }
#ifdef SHIKI_STREAMS
    int streamed = stream_perform(ctx, f, s, name);
    if (streamed >= 0) return (U)streamed;
#endif
#ifdef SHIKI_NET
    int answered = net_perform(ctx, f, s, name);
    if (answered >= 0) return (U)answered;
#endif
    size_t op = 0, count = sizeof host_table / sizeof *host_table;
    while (op < count && strcmp(name, host_table[op].name)) ++op;
    int valid = op < count && strlen(host_table[op].args) == s->n;
    HostCall call = {.ctx = ctx, .f = f, .name = name};
    for (U i = 0; valid && i < s->n; ++i) {
        call.a[i] = f->slots[s->ids[i]];
        valid = host_accepts(host_table[op].args[i], call.a[i]);
    }
    if (!valid) return report(ctx, s, 9, "invalid native host call");
    const char *error = host_allowed(host_table[op].grant) ? host_table[op].call(&call)
        : host_error("permission denied: %s", name);
    return host_answer(ctx, f, s, call.out, error);
}
#endif
// ADR 0327, issue #614. A kernel is a compiled Core function, with the same
// slot ABI as any other direct call. It maps, filters or folds one range of
// the input and returns an array in source order. Ranges of a reduction
// start at multiples of 256, ranges of a map or filter anywhere.
#ifdef SHIKI_PARALLEL
#include <limits.h>
#ifdef _WIN32
#include <process.h>
static size_t data_online(void) {
    SYSTEM_INFO info;
    GetSystemInfo(&info);
    return info.dwNumberOfProcessors;
}
#else
#include <pthread.h>
#include <time.h>
#endif

typedef U (*Kernel)(Context *, Frame *, const Site *, int64_t *, Counts *);

// `call->imm` of a map or filter.
enum { ELEMENTWISE = 1, LEAF = 256 };
// A shorter sample measures the clock and the frame, not the callback.
enum { SAMPLE_NS = 5000 };
// Work that pays for starting one thread. SHIKI_DATA_GRAIN_NS overrides it;
// 0 splits at once into ranges of whole leaves, which only tests want. Text
// that is not a decimal number in range keeps the default.
enum { GRAIN_NS = 10000 };
static size_t data_grain; // the setting + 1, or 0 until first read

static size_t grain_ns(void) {
    size_t grain = data_load(&data_grain);
    if (!grain) {
        const char *text = getenv("SHIKI_DATA_GRAIN_NS");
        char *end = NULL;
        // strtoul accepts a sign and blanks, and answers ULONG_MAX on overflow.
        unsigned long n = text && *text >= '0' && *text <= '9' ? strtoul(text, &end, 10) : 0;
        grain = (end && !*end && n < ULONG_MAX ? (size_t)n : GRAIN_NS) + 1;
        data_store(&data_grain, grain);
    }
    return grain - 1;
}

typedef struct {
    size_t start;
    Slot out;
} Part;

// Shared by the caller and its helpers until the caller has joined them.
typedef struct {
    Kernel kernel;
    const Site *call;
    Slot xs;
    const U *prefix;
    size_t n, unit;
    int window;
    size_t next;    // first element that nobody has claimed
    size_t grain;   // elements per claim, a multiple of `unit`
    size_t stopped; // a range failed
} Section;

typedef struct {
    Section *section;
    Context ctx;
    Counts counts;
    Frame *root;
    Part *parts;    // ascending
    size_t count, capacity;
    size_t taken;   // elements of the last claim
    size_t copies, copied;
    Pending trap;
    U status;
    size_t failed_at;
#ifdef _WIN32
    HANDLE thread;
#else
    pthread_t thread;
#endif
} Worker;

static int64_t data_clock(void) {
#ifdef _WIN32
    LARGE_INTEGER t, hz;
    QueryPerformanceFrequency(&hz);
    QueryPerformanceCounter(&t);
    return t.QuadPart / hz.QuadPart * 1000000000 +
           t.QuadPart % hz.QuadPart * 1000000000 / hz.QuadPart;
#else
    struct timespec t;
#ifdef CLOCK_UPTIME_RAW
    clock_gettime(CLOCK_UPTIME_RAW, &t); // Darwin's CLOCK_MONOTONIC steps by 1 us.
#else
    clock_gettime(CLOCK_MONOTONIC, &t);
#endif
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
#endif
}

// Issue #608. Element i of these representations is the lane at
// ptr + i * stride, with no state outside the lanes. A range is then the
// same Slot with one retained reference, an advanced ptr and a shorter
// len: kind, owner, descriptor, inner tag and depth stay those of the
// source, and the shared Header is never written. Its count is at least
// two while a window is live (the worker root, plus the caller's slot or,
// for a borrowed caller slot, the upstream owner pinning it), so any
// update in a kernel copies. Array elements are decoded by the address of a private
// descriptor only. A Slot array keeps its literal site's descriptor (or
// none), so any other address is a plain Slot array. Numeric options and
// text selections index side tables from the owner base and keep the
// logical copy below, as do text options and all other kinds.
static int windowed(Slot xs) {
    const Header *h = xs.owner;
    if (!h) return 0;
    if (xs.kind == BYTE_ARRAY) return description(h)->stride == 1;
    if (xs.kind != ARRAY) return 0;
    Storage d = storage(h);
    if (compact(d)) return 1;
    if (d == int_lanes || d == wide_lanes) return description(h)->stride == sizeof(int64_t);
    if (d == bool_lanes) return description(h)->stride == sizeof(uint8_t);
    if (d == narrow_lanes || d == f32_lanes) return description(h)->stride == sizeof(float);
    if (d == complex_lanes) return description(h)->stride == sizeof(ComplexPair);
    return description(h)->stride == sizeof(Slot) && d != opt_int && d != opt_bool && d != opt_float &&
           d != opt_text && d != selected_text && d != short_text && d != hash_tree &&
           d != hash_node;
}

// Point slot 0 of the worker at one range. The window keeps its reference.
static int range_input(Worker *w, size_t start, size_t end) {
    Section *s = w->section;
    Slot *in = &w->root->slots[0];
    if (s->window) {
        if (!in->owner) *in = retain(w->root, s->xs);
        in->ptr = (const char *)s->xs.ptr + start * lane_width(s->xs);
        in->u.len = end - start;
        return 1;
    }
    release(w->root, in);
    Header *h = allocate(w->root, end - start, sizeof(Slot));
    if (!h) return 0;
    h->depth = depth(s->xs);
    for (size_t j = start; j < end; ++j)
        h->fields[h->len++] = retain(w->root, logical_field(s->xs, j));
    *in = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
    if (w->root->counts) w->root->counts->copy_bytes += h->len * sizeof(Slot);
    w->copied += h->len * sizeof(Slot);
    ++w->copies;
    return 1;
}

// Compiled failure edges release frames and return a nonzero status. Never
// unwind through generated code (it has no Windows unwind tables).
static int range_run(Worker *w, size_t start, size_t end) {
    // The root pins the range and callback through both continuations.
    // Only compiled parameters with a verified entry borrow accept this.
    static const struct {
        int64_t imm;
        Span span;
        U dst, n, ids[2];
        unsigned char moves[4];
    } call = {0, {0, 0, 0}, 2, 2, {0, 1}, {2, 2, 0, 0}};
    if (!range_input(w, start, end)) return !report(&w->ctx, w->section->call, 7, "allocation failed");
    return !w->section->kernel(&w->ctx, w->root, (const Site *)&call, NULL, w->root->counts);
}

// Claim the next range and compute it. Claims ascend, so when a range fails
// every earlier one has been claimed and will finish: the smallest failing
// range is the same for any number of threads.
static int range_step(Worker *w) {
    Section *s = w->section;
    if (data_load(&s->stopped)) return 0;
    size_t grain = data_load(&s->grain), start = data_add(&s->next, grain);
    if (start >= s->n) return 0;
    size_t end = grain < s->n - start ? start + grain : s->n;
    int ok = 1;
    if (w->count == w->capacity) {
        size_t n = w->capacity ? 2 * w->capacity : 8;
        Part *more = rt_realloc(w->root->counts, w->parts, n * sizeof(Part));
        if (more) {
            w->parts = more;
            w->capacity = n;
        } else ok = !report(&w->ctx, s->call, 7, "allocation failed");
    }
    if (ok && range_run(w, start, end)) {
        w->parts[w->count++] = (Part){start, take(&w->root->slots[2])};
        w->taken = end - start;
        return 1;
    }
    w->status = 1;
    w->failed_at = start;
    data_store(&s->stopped, 1);
    return 0;
}

static void help(Worker *w) {
    // The leaf writes its own caller at depth - 1 on every thread.
    if (w->ctx.depth > 1) memcpy(callers, w->section->prefix, (w->ctx.depth - 1) * sizeof(U));
    cache_begin();
    while (range_step(w)) {}
    cache_end();
    w->trap = pending; // The thread ends here, and its TLS with it.
}
#ifdef _WIN32
static unsigned __stdcall array_thread(void *arg) {
    help(arg);
    return 0;
}
#else
static void *array_thread(void *arg) {
    help(arg);
    return NULL;
}
#endif

// The caller goes on in its own frames and counters, a helper gets new ones.
static int worker_open(Context *ctx, Frame *parent, Counts *counts, Worker *w, Section *s, Slot f) {
    static const Site params = {3, {0, 0, 0}, 0, 0};
    w->section = s;
    w->ctx = *ctx;
    w->ctx.limit = 0; // different TLS and possibly a cancellation request
    w->ctx.callers = NULL;
    w->ctx.user = counts;
    w->root = shiki_rt_frame(ctx, parent, NULL, w->ctx.user, &params);
    if (!w->root) return 0;
    w->root->slots[1] = retain(w->root, f);
    return 1;
}

static int worker_start(Worker *w) {
    start_workers();
#ifdef _WIN32
    w->thread = (HANDLE)_beginthreadex(NULL, 16 << 20, array_thread, w,
                                       STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    return w->thread != NULL;
#else
    pthread_attr_t attr;
    if (pthread_attr_init(&attr)) return 0;
    int ok = !pthread_attr_setstacksize(&attr, 16 << 20) &&
             !pthread_create(&w->thread, &attr, array_thread, w);
    pthread_attr_destroy(&attr);
    return ok;
#endif
}
static void worker_join(Worker *w) {
#ifdef _WIN32
    WaitForSingleObject(w->thread, INFINITE);
    CloseHandle(w->thread);
#else
    pthread_join(w->thread, NULL);
#endif
}

// Private descriptors of lanes that own no other object.
static int dense(Storage d) {
    return d == int_lanes || d == bool_lanes || d == wide_lanes || d == narrow_lanes ||
           d == f32_lanes || d == complex_lanes;
}
static int is_double(Storage d) { return d == wide_lanes || d == narrow_lanes; }

// Concatenate the parts in input order, `parts` of all workers together.
// Dense lanes stay dense, as in a serial call: boxing each lane into a Slot
// used to cost more than most callbacks.
static int concat(Frame *f, Worker *workers, size_t width, size_t parts, Slot *out) {
    size_t cursor[DATA_THREADS] = {0}, len = 0, filled = 0;
    Slot *only = NULL;
    Storage lanes = SLOT_STORAGE;
    int packed = 1;
    U d = 1;
    for (size_t i = 0; i < width; ++i) {
        for (size_t k = 0; k < workers[i].count; ++k) {
            Slot *part = &workers[i].parts[k].out;
            if (depth(*part) > d) d = depth(*part);
            if (!only || !only->u.len) only = part;
            if (!part->u.len) continue;
            Storage desc = part->kind == ARRAY ? storage(part->owner) : SLOT_STORAGE;
            if (!filled++) lanes = desc;
            else if (desc != lanes) {
                if (is_double(desc) && is_double(lanes)) lanes = wide_lanes;
                else packed = 0;
            }
            len += part->u.len;
        }
    }
    if (filled < 2 && only) {
        *out = take(only);
        return 1;
    }
    packed = packed && dense(lanes);
    size_t stride = !packed ? sizeof(Slot) : lanes == bool_lanes ? sizeof(uint8_t) :
        lanes == narrow_lanes || lanes == f32_lanes ? sizeof(float) :
        lanes == complex_lanes ? sizeof(ComplexPair) : sizeof(int64_t);
    Header *h = allocate(f, len, stride);
    if (!h) return 0;
    h->depth = packed ? (lanes == complex_lanes ? 2 : 1) : d;
    if (packed) h->desc->storage = lanes;
    if (f->counts) f->counts->copy_bytes += len * stride;
    size_t at = 0;
    for (size_t k = 0; k < parts; ++k) {
        // Each worker's parts ascend: the next one leads some worker's list.
        size_t best = width;
        for (size_t i = 0; i < width; ++i)
            if (cursor[i] < workers[i].count &&
                (best == width || workers[i].parts[cursor[i]].start <
                                      workers[best].parts[cursor[best]].start)) best = i;
        Slot *part = &workers[best].parts[cursor[best]++].out;
        size_t n = part->u.len;
        Header *owner = part->owner;
        if (!n) continue;
        if (packed && storage(owner) == lanes) {
            memcpy((char *)h->fields + at * stride, part->ptr, n * stride);
        } else if (packed) {
            for (size_t i = 0; i < n; ++i) write_real(h, at + i, real_at(*part, i).word);
        } else if (part->kind == ARRAY && windowed(*part) && !compact(storage(owner)) && !dense(storage(owner)) &&
                   unique(owner) && part->ptr == owner->fields && owner->len == n) {
            // Nobody else sees this array: move its elements.
            memcpy(h->fields + at, owner->fields, n * sizeof(Slot));
            owner->len = 0;
            h->len = at + n;
        } else {
            for (size_t i = 0; i < n; ++i)
                h->fields[h->len++] = retain(f, logical_field(*part, i));
        }
        at += n;
    }
    *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = len};
    return 1;
}

static size_t round_up(double items, const Section *s, size_t left) {
    if (items >= (double)left) return (left + s->unit - 1) / s->unit * s->unit;
    size_t n = items < 1 ? 1 : (size_t)items;
    return (n + s->unit - 1) / s->unit * s->unit;
}

// Shrink claims with the remaining work so a costly tail can still
// spread across the workers. The time sample bounds scheduling overhead.
static size_t measured_grain(const Section *s, size_t width, size_t left, size_t taken, double each) {
    double items = width > 1 ? (double)left / 8 / (double)width : 8 * (double)taken;
    double most = 1e6 / each, least = 2 * SAMPLE_NS / each;
    if (width == 1 && items > most) items = most;
    if (items < least) items = least;
    return round_up(items, s, left ? left : 1);
}

U shiki_rt_parallel(Context *ctx, Frame *parent, const Site *call,
                    Kernel kernel, Counts *counts) {
    Slot xs = parent->slots[call->ids[0]], f = parent->slots[call->ids[1]];
    size_t n = xs.u.len, unit = call->imm == ELEMENTWISE ? 1 : LEAF;
    // Without a free CPU now, a longer input may still get one on the way.
    if (failed || n < 2 * unit || data_width() < 2 ||
        (n < 2 * LEAF && !data_share(0, data_load(&data_leased))))
        return kernel(ctx, parent, call, NULL, counts);
    size_t cost = grain_ns();

    // The caller is worker 0. It computes growing ranges and, after each,
    // compares the measured work ahead with the cost of a thread. Light or
    // short inputs therefore never leave this thread, whatever their length.
    Section s = {.kernel = kernel, .call = call, .xs = xs, .prefix = callers,
                 .n = n, .unit = unit, .grain = unit, .window = windowed(xs)};
    Worker self = {0}, *workers = &self;
    if (!worker_open(ctx, parent, counts, &self, &s, f)) return 1;
    size_t width = 1, room = 1;
    U status = 0;
    double each = 0; // measured nanoseconds per element
    if (!cost) {
        size_t blocks = (n + LEAF - 1) / LEAF, all = data_share(0, data_load(&data_leased)) + 1;
        if (all > blocks) all = blocks;
        s.grain = (blocks + all - 1) / all * LEAF;
    } else if (unit > 1) {
        // Folding a few elements twice is cheaper than folding a whole leaf
        // of slow ones alone. The callback is pure, and a failure here is
        // the failure of the first leaf.
        enum { PROBE = 8 };
        int64_t t = data_clock();
        status = !range_run(&self, 0, PROBE);
        t = data_clock() - t;
        release(self.root, &self.root->slots[2]);
        if (t >= SAMPLE_NS) each = (double)t / PROBE;
    }
    int spawning = !status;
#ifdef SHIKI_TASKS
    // Helpers see the request of this task but only this thread consumes it,
    // after joining them.
    U *request = task_resuming ? NULL : task_cancel;
#endif
    while (!status) {
        size_t next = data_load(&s.next), left = next < n ? n - next : 0;
        double ahead = each * (double)left;
        size_t want = width;
        if (!cost) want = DATA_THREADS;
        // Starting w threads costs w grains and leaves 1/w of the work.
        else while (want < DATA_THREADS && (double)(want + 1) * (double)(want + 1) * (double)cost <= ahead)
            ++want;
        if (want > (left + unit - 1) / unit) want = (left + unit - 1) / unit;
        if (!cost && want > (left + s.grain - 1) / s.grain) want = (left + s.grain - 1) / s.grain;
        while (spawning && width < want && (room == 1 || width < room) && data_lease(width - 1)) {
            if (room == 1) {
                room = data_width();
                Worker *all = rt_calloc(counts, room, sizeof(Worker));
                if (!all) { data_return(1); spawning = 0; break; }
                all[0] = self;
                workers = all;
            }
            Worker *w = workers + width;
            if (!worker_open(ctx, NULL, counts ? &w->counts : NULL, w, &s, f)) {
                // Fewer threads can still do all of the work.
                if (counts) merge_counts(counts, &w->counts);
                memset(w, 0, sizeof *w);
                free(pending.message);
                pending = (Pending){0};
                failed = 0;
                data_return(1);
                spawning = 0;
                break;
            }
#ifdef SHIKI_TASKS
            if (request) w->ctx.cancel = request;
#endif
            if (cost && width == 1) data_store(&s.grain, round_up((double)left / 8 / (double)want, &s, left));
            if (!worker_start(w)) {
                shiki_rt_finish(w->root, NULL, NULL, NULL, UINT32_MAX, 0);
                if (counts) merge_counts(counts, &w->counts);
                memset(w, 0, sizeof *w);
                data_return(1);
                spawning = 0;
                break;
            }
            ++width;
        }
        if (cost && each > 0) {
            data_store(&s.grain, measured_grain(&s, width, left, workers->taken, each));
        } else if (cost && workers->taken) {
            data_store(&s.grain, round_up(8 * (double)workers->taken, &s, left ? left : 1));
        }
#ifdef SHIKI_TASKS
        // While a resumed task walks back (no `request`), task_cancel stays:
        // the poll of startup.c ignores it until the task has arrived.
        if (width > 1 && request) {
            workers->ctx.cancel = request;
            task_cancel = NULL;
        }
#endif
        int64_t t = data_clock();
        int more = range_step(workers);
        t = data_clock() - t;
#ifdef SHIKI_TASKS
        if (width > 1 && request) task_cancel = request;
#endif
        if (!more) break;
        if (t >= SAMPLE_NS) each = (double)t / (double)workers->taken;
    }

    // Every helper has ended after this loop. The first failing range wins,
    // irrespective of completion time. Keep its owned message and frames.
    for (size_t i = 1; i < width; ++i) worker_join(workers + i);
    data_return(width - 1);
    if (workers->status) {
        workers->trap = pending;
        pending = (Pending){0};
        failed = 0;
    }
    Worker *first = NULL;
    size_t parts = 0, copies = 0, copied = 0;
    for (size_t i = 0; i < width; ++i) {
        Worker *w = workers + i;
        if (w->status && (!first || w->failed_at < first->failed_at)) first = w;
        parts += w->count;
        copies += w->copies;
        copied += w->copied;
    }
#ifdef SHIKI_TASKS
    if (width > 1 && request && !failed && (!first || !strcmp(first->trap.code, "SHK-R009")) &&
        shiki_rt_poll(ctx)) {
        status = 1;
        first = NULL;
    }
#endif
    if (first) {
        pending = first->trap;
        first->trap.message = NULL;
        failed = status = 1;
    }
    if (width > 1 && counts) {
        counts->worker_count += width;
        // Input preparation only; kernels and the result add their own
        // copy_bytes, so these totals are kept apart from the worker counts.
        if (getenv("SHIKI_NATIVE_COUNTS"))
            fprintf(stderr, "parallel_workers=%zu parts=%zu\nparallel_input=%s input_allocs=%zu input_bytes=%zu\n",
                    width, parts, s.window ? "window" : "copy", copies, copied);
    }
    Slot out = {0};
    if (!status && !concat(parent, workers, width, parts, &out))
        status = report(ctx, call, 7, "allocation failed");
    for (size_t i = width; i-- > 0;) {
        Worker *w = workers + i;
        free(w->trap.message);
        for (size_t k = 0; k < w->count; ++k) release(w->root, &w->parts[k].out);
        free(w->parts);
        shiki_rt_finish(w->root, i ? NULL : parent, NULL, NULL, UINT32_MAX, 0);
        if (i && counts) merge_counts(counts, &w->counts);
    }
    if (workers != &self) free(workers);
    // The result may take the slot of a moved input.
    const unsigned char *moves = (const unsigned char *)(call->ids + call->n);
    for (U i = 0; i < call->n; ++i)
        if (moves[i] == 1) release(parent, &parent->slots[call->ids[i]]);
    if (!status) parent->slots[call->dst] = out;
    return status;
}
#endif
// ADR 0352. Only objects that start tasks or use a synchronization
// primitive import shiki_rt_task, and only those link the host provider
// archive. This file is the whole boundary between them: it turns Slots into
// opaque pointers and provider results into Slots.
//
// An operation returns a status word. A blocked one returns -2: the task is
// registered with the provider, so the coroutine suspends and performs the
// same operation again when it resumes. -1 is an error whose text Task.error
// returns. Compiled code builds every Option, Result and tuple itself.
#ifdef SHIKI_TASKS
extern const Kernel shiki_program_functions[];

enum { FAILED_STATUS = -1, BLOCKED_STATUS = -2 };
// `lower.BATCH`: a full batch of `Task.all`, whose results are kept.
enum { BATCH_GROUP = 3 };
// The order of native_codegen::TASK_HOST.
enum TaskOp {
    TASK_SPAWN, TASK_EACH, TASK_WAIT, TASK_RUN, TASK_GUARD, TASK_TAKE,
    TASK_RESULTS, TASK_PAYLOAD, TASK_HANDLE, TASK_ERROR, TASK_NUMBER,
    TASK_SLEEP,
    CHANNEL_NEW, CHANNEL_SEND, CHANNEL_TRY_SEND, CHANNEL_RECV,
    CHANNEL_TRY_RECV, CHANNEL_SELECT, CHANNEL_LEN, CHANNEL_IS_CLOSED,
    CHANNEL_CLOSE,
    WATCH_NEW, WATCH_GET, WATCH_VERSION, WATCH_SEND, WATCH_CHANGED,
    WATCH_CLOSE, WATCH_IS_CLOSED,
    BROADCAST_NEW, BROADCAST_SUBSCRIBE, BROADCAST_SEND, BROADCAST_CLOSE,
    BROADCAST_RECV, BROADCAST_TRY_RECV,
    MUTEX_NEW, MUTEX_READ, MUTEX_WRITE, SEMAPHORE_NEW,
    ATOMIC_NEW, ATOMIC_LOAD, ATOMIC_STORE, ATOMIC_ADD, ATOMIC_EXCHANGE,
    TASK_SUSPEND, TASK_BLOCKED, TASK_UNTIL,
    WIT_CALL, WIT_PUT, WIT_PUT_F32, WIT_COUNT, WIT_INT, WIT_F64, WIT_F32,
    WIT_BOOL, WIT_CHAR, WIT_TEXT, WIT_SIZE, WIT_END,
    TASK_OPS
};

// Task state, private to the thread that runs the task. A parent reads its
// children only after the provider reported their group as settled.
typedef struct Task {
    uint64_t id;
    Slot closure, state; // the poll function and the coroutine frame
    U cancel;            // set by the provider, consumed by shiki_rt_poll
    int started;         // the frame holds a suspended coroutine
    U depth, frame;      // call position of the spawning function
    U *callers;
    Counts counts;
    Pending trap;
    int trapped;
    struct Task **children;
    size_t count, capacity;
    size_t base;         // the first child of the current batch
    int waiting;         // a group of these children was started
    int settled;         // it ended, so the next child starts another group
    int64_t limit;
    uint64_t wake, until;
    Slot payload;
    int64_t number;
    const char *error;
    // A network operation reports a wait through `blocked`, because its own
    // result is a value (host_net.c).
    void *op;            // the pending operation
    int suspend, blocked;
    int offered;         // the provider keeps the message of a pending send
    int cancelling;      // cleanup cannot suspend
#ifdef SHIKI_WIT
    struct {
        // The arguments of the next call. `full` means that they are longer
        // than any call may send, and the rest is left out.
        unsigned char *args;
        size_t len, cap;
        int full;
        uint64_t ticket;       // the running call
        ShikiHostV2Bytes out;  // the result, or the text of the error
        size_t at;             // what was read of it
        int opens;             // the call opens a session
    } wit;
    // The sessions that this task opened or got from its children. They end
    // with the task, unless its parent takes the result.
    int64_t *sessions;
    size_t open, room;
#endif
} Task;

static Task root_task;
static SHIKI_TLS Task *current;
static int counting;
// Reference counts of messages that the provider destroyed.
static LOCK residual_lock = LOCK_INIT;
static Counts residual;

// Only channel items have a single receiver. Keep their empty boxes
// local to the poll that drops the last pin. A sent box is an independent
// allocation and can outlive both its sender and the releasing worker.
// Watch, broadcast and gate payloads can have concurrent readers.
typedef struct { Slot value; int recycle; } ShikiScalarBox;
enum { SCALAR_SLOTS = 64 };
static SHIKI_TLS Slot *scalar_free;
static SHIKI_TLS size_t scalar_count;

static Slot *scalar_box(void) {
    Slot *box = scalar_free;
    if (box) {
        scalar_free = (Slot *)box->ptr;
        --scalar_count;
    }
    return box;
}

static void scalar_clear(void) {
    while (scalar_free) free(scalar_box());
}

// Host v2 only copies the opaque data token. Malloc returns aligned boxes,
// so an odd, non-null token can carry a signed 32-bit Int without a box.
// Bias before shifting to avoid signed overflow and implementation-defined
// sign extension. Never dereference an immediate.
static int message_immediate(const void *data) { return (uintptr_t)data & 1; }

// Called only on a rejected offer or after the host drops its last pin.
static int scalar_return(void *data) {
    if (message_immediate(data)) return 1;
    if (!current || !((ShikiScalarBox *)data)->recycle) return 0;
    Slot *box = data;
    assert(!box->owner);
    if (scalar_count == SCALAR_SLOTS) free(scalar_box());
    box->ptr = scalar_free;
    scalar_free = box;
    ++scalar_count;
    return 1;
}

static void task_release(void *data) {
    if (scalar_return(data)) return;
    Counts counts = {0};
    Frame frame = {.counts = counting ? &counts : NULL};
    release(&frame, data);
    free(data);
    if (counting) {
        lock(&residual_lock);
        merge_counts(&residual, &counts);
        unlock(&residual_lock);
    }
}

static uint32_t task_output(const uint8_t *data, uint64_t len) {
    errno = 0;
    return fwrite(data, 1, len, stdout) != len || fflush(stdout) || ferror(stdout);
}

static int task_running(void) { return current && current != &root_task; }

// Standard output of a task keeps the argument order of its group.
static int task_relay(const void *data, size_t len) {
    return shiki_host_v2_task_write(current->id, data, len) != 0;
}
static int task_print(const Sink *sink) {
    return sink->failed || task_relay(sink->buffer, sink->used);
}

static LOCK cells = LOCK_INIT;
static void cell_lock(void) { if (workers_started()) lock(&cells); }
static void cell_unlock(void) { if (workers_started()) unlock(&cells); }

static void task_abandon(Task *t) {
#ifdef SHIKI_NET
    shiki_host_v2_op_drop(t->op);
#endif
    t->op = NULL;
    t->suspend = t->blocked = t->offered = 0;
}
static void task_interrupted(void) {
    if (current) task_abandon(current);
}

// Http.while_open: the child of `id` runs until the server `v` closes.
#ifdef SHIKI_NET_UNTIL
static uint32_t net_until(uint64_t id, Slot v);
#else
static uint32_t net_until(uint64_t id, Slot v) { (void)id; (void)v; return SHIKI_HOST_V2_INVALID; }
#endif

#ifdef SHIKI_WIT
// Releasing the ticket of a call that still runs cancels it.
static void wit_drop(Task *t) {
    if (t->wit.out.release) t->wit.out.release(t->wit.out.data, t->wit.out.len);
    t->wit.out = (ShikiHostV2Bytes){0};
    t->wit.at = 0;
}
static int wit_own(Task *t, const int64_t *ids, size_t n) {
    if (n > t->room - t->open) {
        size_t room = t->room ? t->room : 4;
        while (n > room - t->open) room *= 2;
        int64_t *more = realloc(t->sessions, room * sizeof *more);
        if (!more) return 0;
        t->sessions = more;
        t->room = room;
    }
    if (n) memcpy(t->sessions + t->open, ids, n * sizeof *ids);
    t->open += n;
    return 1;
}
// The parent takes the result of a child, and its sessions with it.
static int wit_adopt(Task *t, Task *child) {
    if (!wit_own(t, child->sessions, child->open)) return 0;
    child->open = 0;
    return 1;
}
static void wit_end(Task *t, int64_t id) {
    for (size_t i = t ? t->open : 0; i-- > 0;)
        if (t->sessions[i] == id) {
            t->sessions[i] = t->sessions[--t->open];
            break;
        }
    shiki_host_v2_component_end(id);
}
static void wit_clear(Task *t) {
    if (t->wit.ticket) shiki_host_v2_release(t->wit.ticket);
    wit_drop(t);
    free(t->wit.args);
    memset(&t->wit, 0, sizeof t->wit);
}

// The error of a call has its text in `wit.out`.
static const char wit_error[] = "WIT";

// OPEN of session.rs in shiki-wit.
static const char wit_open[] = "[session-open]";

static int wit_put(Task *t, const void *data, size_t n) {
    if (t->wit.full) return 1;
    // Then one more value always fits.
    if (n > wit_raw) n = wit_raw;
    if (n > t->wit.cap - t->wit.len) {
        size_t cap = t->wit.cap ? t->wit.cap : 256;
        while (n > cap - t->wit.len) cap *= 2;
        unsigned char *more = realloc(t->wit.args, cap);
        if (!more) return 0;
        t->wit.args = more;
        t->wit.cap = cap;
    }
    if (n) memcpy(t->wit.args + t->wit.len, data, n);
    t->wit.len += n;
    t->wit.full = t->wit.len >= wit_raw;
    return 1;
}

static int wit_count(Task *t, uint64_t n) {
    uint32_t x = n > UINT32_MAX ? UINT32_MAX : (uint32_t)n;
    unsigned char b[4] = {x & 255, x >> 8 & 255, x >> 16 & 255, x >> 24};
    return wit_put(t, b, 4);
}

static int wit_value(Task *t, Slot v) {
    unsigned char b[8];
    uint64_t bits = (uint64_t)v.word;
    if (v.kind == TEXT) return wit_count(t, v.u.len) && wit_put(t, v.ptr, v.u.len);
    if (v.kind == BOOLEAN) { b[0] = v.word != 0; return wit_put(t, b, 1); }
    if (v.kind == CHARACTER) return wit_count(t, bits);
    for (int i = 0; i < 8; ++i) b[i] = (unsigned char)(bits >> 8*i);
    return wit_put(t, b, 8);
}

// The provider has checked the result, so a short one is an internal error.
static int wit_take(Task *t, size_t n, uint64_t *bits) {
    if (n > t->wit.out.len - t->wit.at) return 0;
    *bits = 0;
    for (size_t i = 0; i < n; ++i) *bits |= (uint64_t)t->wit.out.data[t->wit.at++] << 8*i;
    return 1;
}
#endif

static void task_clear(Frame *f, Task *t);
static void task_free(Frame *f, Task *t) {
    task_abandon(t);
    task_clear(f, t);
    release(f, &t->closure);
    release(f, &t->state);
    release(f, &t->payload);
#ifdef SHIKI_WIT
    wit_clear(t);
    while (t->open) shiki_host_v2_component_end(t->sessions[--t->open]);
    free(t->sessions);
#endif
    if (f->counts) merge_counts(f->counts, &t->counts);
    free(t->trap.message);
    free(t->callers);
    free(t->children);
    free(t);
}

static void task_clear(Frame *f, Task *t) {
    for (size_t i = 0; i < t->count; ++i) task_free(f, t->children[i]);
    t->count = t->base = 0;
    t->waiting = t->settled = 0;
}

// The executor owns one root segment per concurrent poll. Only idle
// segments are linked here, so even a nested poll gets a distinct stack.
// No lock is held across allocation, release, or a callback.
static LOCK poll_lock = LOCK_INIT;
static Chunk *poll_chunks;

static Chunk *poll_checkout(void) {
    lock(&poll_lock);
    Chunk *chunk = poll_chunks;
    if (chunk) {
        poll_chunks = chunk->next;
        chunk->next = NULL;
    }
    unlock(&poll_lock);
    return chunk;
}

static void poll_return(Chunk *chunk) {
    lock(&poll_lock);
    chunk->next = poll_chunks;
    poll_chunks = chunk;
    unlock(&poll_lock);
}

static uint32_t task_poll(void *data, uint64_t id, int64_t mode, uint32_t serial, uint64_t *wake) {
    // The poll function, the frame by move, and the mode.
    static const struct {
        int64_t imm;
        Span span;
        U dst, n, ids[3];
        unsigned char moves[4];
    } call = {0, {0, 0, 0}, 3, 3, {0, 1, 2}, {0, 1, 0, 0}};
    static const Site params = {4, {0, 0, 0}, 0, 0};
    Task *t = data, *outer = current;
    Pending outer_trap = pending;
    int outer_failed = failed, outer_stopped = task_stopped;
    int outer_resuming = task_resuming;
    U *outer_cancel = task_cancel, *saved = NULL;
    // Only a parent that could not get a thread runs a child on its own.
    if (outer && t->depth) {
        saved = malloc(t->depth * sizeof(U));
        if (saved) memcpy(saved, callers, t->depth * sizeof(U));
    }
    t->id = id;
    t->wake = SHIKI_TASK_NEVER;
    current = t;
    pending = (Pending){0};
    failed = task_stopped = 0;
    // Siblings share the CPUs by the budget of columnar.c, not by the shape
    // of their group: a task next to sleeping ones may use the idle CPUs.
    (void)serial;
    (void)data_add(&data_polling, 1);
    task_resuming = t->started && mode != SHIKI_TASK_CANCEL;
    t->started = 1;
    task_cancel = &t->cancel;
    t->cancelling = mode == SHIKI_TASK_CANCEL;
    if (t->cancelling) task_abandon(t);
    if (t->depth) memcpy(callers, t->callers, t->depth * sizeof(U));
    Counts counts = {0};
    Context ctx = {.depth = t->depth, .frame = t->frame, .user = counting ? &counts : NULL};
    uint32_t end = SHIKI_TASK_CANCELLED;
    // The root always has four slots. A checked-out chunk always fits.
    Chunk *chunk = poll_checkout();
    Frame *f = frame_begin(&ctx, NULL, NULL, ctx.user, &params, chunk);
    U status = 1;
    if (f) {
        if (mode == SHIKI_TASK_CANCEL && t->waiting) {
            // The children of a cancelled group have settled.
            uint64_t index;
            const char *error;
            shiki_host_v2_task_outcome(id, &index, &error);
            task_clear(f, t);
        }
        f->slots[0] = retain(f, t->closure);
        f->slots[1] = take(&t->state);
        f->slots[2] = (Slot){.kind = INTEGER, .word = mode};
        Kernel poll = shiki_program_functions[t->closure.word];
        status = poll(&ctx, f, (const Site *)&call, NULL, ctx.user);
        if (!status) {
            t->state = take(&f->slots[3]);
            if (mode != SHIKI_TASK_CANCEL)
                end = t->state.word == 0 ? SHIKI_TASK_VALUE
                    : t->state.word == 1 ? SHIKI_TASK_CANCELLED : SHIKI_TASK_PENDING;
        }
        if (end != SHIKI_TASK_PENDING) {
            release(f, &t->payload);
#ifdef SHIKI_WIT
            wit_clear(t);
#endif
        }
        frame_finish(f, NULL, NULL, NULL, UINT32_MAX, 0, &chunk);
        poll_return(chunk);
    }
    if (end != SHIKI_TASK_PENDING) task_abandon(t);
    if (status && mode != SHIKI_TASK_CANCEL && !task_stopped) {
        end = SHIKI_TASK_FAILED;
        t->trap = pending;
        t->trapped = failed; // Cli.exit unwinds without a diagnostic.
    } else {
        // A failure in the cleanup of a cancelled task is not reported.
        free(pending.message);
    }
    merge_counts(&t->counts, &counts);
    *wake = t->wake;
    // Nested polls share this thread. Drain only the idle boxes when
    // control returns to the executor, including on cancellation.
    if (!outer) scalar_clear();
    current = outer;
    pending = outer_trap;
    failed = outer_failed;
    (void)data_add(&data_polling, (size_t)-1);
    task_cancel = outer_cancel;
    task_stopped = outer_stopped;
    task_resuming = outer_resuming;
    if (saved) {
        memcpy(callers, saved, t->depth * sizeof(U));
        free(saved);
    }
    return end;
}

static int task_open(Context *ctx) {
    static const ShikiHostV2Callbacks callbacks = {task_poll, task_output, task_release};
    const char *text = getenv("SHIKI_ASYNC_WORKERS");
    unsigned long workers = text ? strtoul(text, NULL, 10) : 0;
    counting = ctx->user != NULL;
#ifdef SHIKI_USER_HOST
    Slot origin; // Fix the monotonic origin before several threads read it.
    host_clock(1, &origin);
#endif
    if (workers > 64) workers = 64;
    start_workers(); // executor_open may immediately start callback threads.
    if (shiki_host_v2_check_abi(SHIKI_HOST_V2_ABI_VERSION) ||
        shiki_host_v2_executor_open(&callbacks, (uint32_t)workers, &root_task.id))
        return 0;
    current = &root_task;
    return 1;
}

// After main returned: join the threads, then account for everything.
static void task_finish(Counts *counts) {
    if (!root_task.id) return;
    Frame frame = {.counts = counts};
    task_abandon(&root_task);
    task_clear(&frame, &root_task);
    release(&frame, &root_task.payload);
    free(root_task.children);
#ifdef SHIKI_WIT
    wit_clear(&root_task);
    free(root_task.sessions);
    shiki_host_v2_component_close();
#endif
    shiki_host_v2_executor_close(root_task.id);
    while (poll_chunks) {
        Chunk *next = poll_chunks->next;
        free(poll_chunks);
        poll_chunks = next;
    }
    scalar_clear();
    root_task = (Task){0};
    current = NULL;
    if (!counts) return;
    merge_counts(counts, &residual);
    residual = (Counts){0};
    ShikiHostV2Counters c;
    if (!shiki_host_v2_counters(&c))
        fprintf(stderr, "async_workers=%" PRIu64 " async_threads=%" PRIu64
                " live_tasks=%" PRIu64 " live_waiters=%" PRIu64 " live_handles=%" PRIu64
                " live_messages=%" PRIu64 " live_timers=%" PRIu64 "\n",
                c.workers, c.threads, c.tasks, c.waiters, c.handles, c.items, c.timers);
}

static int task_add(Context *ctx, Frame *f, Task *t, Slot closure, Slot state) {
    if (t->count == t->capacity) {
        size_t n = t->capacity ? 2 * t->capacity : 4;
        Task **more = realloc(t->children, n * sizeof(*more));
        if (!more) return 0;
        t->children = more;
        t->capacity = n;
    }
    Task *c = calloc(1, sizeof(*c));
    if (!c) return 0;
    c->depth = ctx->depth;
    c->frame = ctx->frame;
    if (c->depth) {
        c->callers = malloc(c->depth * sizeof(U));
        if (!c->callers) { free(c); return 0; }
        memcpy(c->callers, callers, c->depth * sizeof(U));
    }
    if (shiki_host_v2_task_spawn(t->id, c, &c->cancel)) {
        free(c->callers);
        free(c);
        return 0;
    }
    c->closure = retain(f, closure);
    c->state = retain(f, state);
    t->children[t->count++] = c;
    return 1;
}

// Values a message holds, charged like crates/shiki-interpreter's
// ownership::measure, and the handles inside it with their depth. A closure
// or a Cell could hide a reference cycle and is refused (ADR 0327).
typedef struct {
    ShikiHostV2Item item;
    ShikiHostV2Edge *edges;
    size_t capacity;
    const char *error;
} Message;

static uint64_t handle_of(Slot v) {
    return v.kind == RECORD && v.owner && task_owned(v.owner) ? (uint64_t)v.owner->fields[0].word : 0;
}

static int transferable(Slot v) {
    // `Cell.new` is a compiled record of this name (ADR 0148).
    if (v.kind == RECORD && v.owner && display_name(v.owner) && !strcmp(display_name(v.owner), "$Cell")) return 0;
    return v.kind != CLOSURE && v.kind != ENV;
}

static int message_measure(Counts *counts, Slot value, Message *m) {
    typedef struct { Slot v; size_t depth; int key; } Entry;
    size_t top = 1, cap = 16;
    Entry *stack = malloc(cap * sizeof(*stack));
    if (!stack) return 0;
    uint64_t bytes = 0;
    stack[0] = (Entry){value, 8, 0};
    while (top && bytes <= 65536) {
        Entry e = stack[--top];
        Slot v = e.v;
        while (v.kind == DYN) v = v.owner->fields[0];
        size_t n = 0;
        int wrapped = v.kind == INLINE || is_niche(v.kind) || niche_some(v);
        if (e.key) {
            bytes += v.kind == TEXT ? v.u.len : 8;
            continue;
        }
        if (!transferable(v)) {
            m->error = "value cannot be transferred";
            break;
        }
        uint64_t handle = handle_of(v);
        if (handle) {
            bytes += 8;
            if (m->item.edge_count == m->capacity) {
                size_t more = m->capacity ? 2 * m->capacity : 4;
                ShikiHostV2Edge *edges = realloc(m->edges, more * sizeof(*edges));
                if (!edges) { free(stack); return 0; }
                m->edges = edges;
                m->capacity = more;
            }
            m->edges[m->item.edge_count++] = (ShikiHostV2Edge){handle, e.depth};
            continue;
        }
#ifdef SHIKI_USER_HOST
        if (v.kind == RECORD && v.owner && host_kind(v.owner) >= 0) {
            bytes += 8;
            continue;
        }
#endif
#ifdef SHIKI_NET
        if (v.kind == RECORD && v.owner && net_kind(v.owner) >= 0) {
            bytes += 8;
            continue;
        }
#endif
#ifdef SHIKI_STREAMS
        if (v.kind == RECORD && v.owner && stream_owned(v.owner)) {
            bytes += 8;
            continue;
        }
#endif
        if (wrapped) n = 1;
        else if (v.kind == TEXT || v.kind == BYTE_ARRAY || v.kind == OCTETS) bytes += v.u.len;
        else if (v.kind == TENSOR) bytes += v.u.len * 8;
        else if (v.kind == ARRAY || v.kind == RECORD || v.kind == VARIANT) {
            if (!prepare_collection(counts, v)) { free(stack); return 0; }
            n = logical_len(v);
        } else if (v.kind != TAG && v.kind != NICHE_OPT) bytes += 8;
        int width = tree_width(v);
        int payload = named_case(v);
        bytes += payload + (width ? n / width : n);
        if (n > 65536 || bytes > 65536) { bytes = 65537; break; }
        if (n > cap - top) {
            while (n > cap - top) cap *= 2;
            Entry *more = realloc(stack, cap * sizeof(*more));
            if (!more) { free(stack); return 0; }
            stack = more;
        }
        for (size_t i = 0; i < n; ++i) {
            // The balanced tree of a collection is no part of its value.
            Slot child = wrapped ? project(v, 0) : logical_field(v, i);
            stack[top++] = (Entry){child, e.depth + 1 + payload, width && i % width == 0};
        }
    }
    free(stack);
    m->item.cost = bytes;
    m->item.edges = m->edges;
    return 1;
}

// Returns 0 when memory is exhausted. `m->error` refuses the value.
static int message_build(Frame *f, Slot value, Message *m, int recycle) {
    *m = (Message){0};
    Slot *box = NULL;
    // An ownerless text, inline option or closure is not a scalar. Preserve
    // its ordinary variable cost, projection and transfer checks.
    if (!value.owner && (value.kind == INTEGER || value.kind == BOOLEAN ||
        value.kind == FLOAT64 || value.kind == FLOAT32 || value.kind == CHARACTER ||
        value.kind == UNIT)) {
        m->item.cost = 8; // One word in message_measure, no handle edges.
        if (recycle) box = scalar_box();
    } else {
        recycle = 0;
        if (!message_measure(f->counts, value, m)) { free(m->edges); return 0; }
    }
    if (!box) {
        ShikiScalarBox *fresh = malloc(sizeof(*fresh));
        if (!fresh) { free(m->edges); return 0; }
        fresh->recycle = recycle;
        box = &fresh->value;
    }
    *box = retain(f, value);
    m->item.data = box;
    return 1;
}

static int message_make(Frame *f, Slot value, Message *m) {
    return message_build(f, value, m, 1);
}

static void message_done(Frame *f, Message *m, int accepted) {
    free(m->edges);
    if (!accepted && !scalar_return(m->item.data)) {
        release(f, m->item.data);
        free(m->item.data);
    }
}

static void task_view(Frame *f, Task *t, ShikiHostV2View view) {
    release(f, &t->payload);
    if (message_immediate(view.data)) {
        int64_t value = (int64_t)((uintptr_t)view.data >> 1) + INT32_MIN;
        t->payload = (Slot){.kind = INTEGER, .word = value};
    } else t->payload = retain(f, *(Slot *)view.data);
    shiki_host_v2_item_drop(view.pin);
}

// The order of task_types.
enum HandleType {
    CHANNEL, WATCH, BROADCAST, BROADCAST_RECEIVER, MUTEX, SEMAPHORE, ATOMIC
};

// A handle is an opaque record. The last reference releases it, also while
// a trap unwinds.
static int task_handle(Frame *f, Task *t, uint64_t handle, enum HandleType type, U kind) {
    release(f, &t->payload);
    Header *h = allocate(f, 1, sizeof(Slot));
    if (!h) { shiki_host_v2_release(handle); return 0; }
    h->desc->name = task_types[type];
    h->desc->finalizer = FINAL_TASK;
    h->tag = (U)(type);
    h->depth = 1;
    h->fields[0] = (Slot){.word = (int64_t)handle, .kind = kind};
    t->payload = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    return 1;
}

// Read the outcome of a settled group. Its children then hold only results.
static U task_outcome(Context *ctx, Frame *f, Task *t) {
    uint64_t index = 0;
    const char *error = NULL;
    uint32_t status = shiki_host_v2_task_outcome(t->id, &index, &error);
    t->waiting = 0;
    t->settled = 1;
    if (status == SHIKI_HOST_V2_FAILED && index < t->count - t->base) {
        Task *c = t->children[t->base + index];
        int trapped = c->trapped;
        if (trapped && !failed) {
            pending = c->trap;
            c->trap.message = NULL;
            failed = 1;
        }
        task_clear(f, t);
        return 1;
    }
    if (status == SHIKI_HOST_V2_CLOSED) {
        task_clear(f, t);
        t->error = t->limit < 0 ? "negative timeout" : error;
        t->number = FAILED_STATUS;
        return 0;
    }
    if (status) return report(ctx, NULL, 9, "invalid task group");
    t->number = (int64_t)index;
    return 0;
}

// `x` is the time limit in milliseconds, or how many children may run at the
// same time, where 0 means all of them.
static uint32_t task_group(Task *t, int64_t kind, int64_t x) {
    uint64_t nanos = kind != SHIKI_GROUP_TIMEOUT || x < 0 ? 0
        : x > INT64_MAX / 1000000 ? INT64_MAX : (uint64_t)x * 1000000;
    t->limit = x;
    uint64_t width = kind == SHIKI_GROUP_TIMEOUT || x < 1 ? UINT32_MAX : (uint64_t)x;
    return shiki_host_v2_task_group(t->id, (uint32_t)kind, width, nanos, 0);
}

// ADR 0136: `timeout_ms` of the policy, but never below 10 seconds.
static const char *sleep_error(int64_t millis) {
    static SHIKI_TLS char text[80];
    int64_t limit = 10000;
#ifdef SHIKI_USER_HOST
    if (grants.timeout_ms > limit) limit = grants.timeout_ms;
#endif
    if (millis < 0) return "negative duration";
    if (millis <= limit) return NULL;
    int whole = limit % 1000 == 0;
    snprintf(text, sizeof text, "duration exceeds %" PRId64 " %s; raise timeout_ms in the policy",
             whole ? limit / 1000 : limit, whole ? "seconds" : "ms");
    return text;
}

U shiki_rt_task(Context *ctx, Frame *f, const Site *s) {
#ifdef SHIKI_WIT
    // The end of a scope: this neither waits nor stops for a cancellation.
    if (s->imm == WIT_END) {
        wit_end(current, f->slots[s->ids[0]].word);
        f->slots[s->dst] = (Slot){0};
        return 0;
    }
#endif
    task_resuming = 0;
    if (shiki_rt_poll(ctx)) return 1;
    if (!current && !task_open(ctx)) return report(ctx, s, 7, "cannot start the task executor");
    Task *t = current;
    Slot a = s->n ? f->slots[s->ids[0]] : (Slot){0};
    Slot b = s->n > 1 ? f->slots[s->ids[1]] : (Slot){0};
    Slot c = s->n > 2 ? f->slots[s->ids[2]] : (Slot){0};
    Slot *dst = &f->slots[s->dst];
    uint64_t handle = handle_of(a);
    int64_t result = 0, seen = 0;
    uint64_t made = 0, index = 0;
    uint32_t status = 0, flag = 0;
    const char *error = NULL;
    ShikiHostV2View view = {NULL, NULL};
    Message m;
    switch ((enum TaskOp)s->imm) {
    case TASK_SPAWN:
        if (t->settled) task_clear(f, t);
        if (!task_add(ctx, f, t, a, b)) goto oom;
        *dst = (Slot){0};
        return 0;
    case TASK_EACH: {
        Slot limit = f->slots[s->ids[3]];
        if (limit.word < 1 || limit.word > 32) goto width;
        if (t->settled) task_clear(f, t);
        for (int64_t i = 0; i < c.word; ++i)
            if (!task_add(ctx, f, t, a, b)) goto oom;
        *dst = (Slot){0};
        return 0;
    }
    case TASK_WAIT:
        if (a.word != BATCH_GROUP) goto group;
        if (b.word < 1 || b.word > 32) goto width;
        if (t->settled) task_clear(f, t);
        if (!t->waiting) {
            if (t->count - t->base < (uint64_t)b.word) break;
            if (task_group(t, SHIKI_GROUP_ALL, 0)) goto invalid;
            t->waiting = 1;
            result = BLOCKED_STATUS;
            break;
        }
        if (task_outcome(ctx, f, t)) return 1;
        t->base = t->count;
        t->settled = 0;
        break;
    group:
    case TASK_GUARD:
    case TASK_UNTIL:
        if (!t->waiting) {
            if (s->imm == TASK_WAIT) status = t->count > t->base ? task_group(t, a.word, b.word) : 0;
            else {
                status = s->imm == TASK_GUARD
                    ? shiki_host_v2_task_group(t->id, SHIKI_GROUP_GUARD, 1, 0, handle)
                    : net_until(t->id, a);
                t->limit = 0;
            }
            if (status) goto invalid;
            if (t->count > t->base) {
                t->waiting = 1;
                result = BLOCKED_STATUS;
            }
            break;
        }
        if (task_outcome(ctx, f, t)) return 1;
        result = t->number;
        break;
    case TASK_SUSPEND:
        // The next operation may answer without its result.
        t->suspend = 1;
        *dst = (Slot){0};
        return 0;
    case TASK_BLOCKED:
        result = t->blocked ? BLOCKED_STATUS : 0;
        t->blocked = 0;
        break;
    case TASK_RUN:
        if (!t->count) break;
        if (task_group(t, a.word, b.word)) goto invalid;
        t->waiting = 1;
        // A blocked task leaves its CPU to its children.
        if (t != &root_task) (void)data_add(&data_polling, (size_t)-1);
        status = shiki_host_v2_task_block(t->id);
        if (t != &root_task) (void)data_add(&data_polling, 1);
        if (status) goto invalid;
        if (task_outcome(ctx, f, t)) return 1;
        result = t->number;
        // The group was cancelled together with this task.
        if (shiki_rt_poll(ctx)) return 1;
        break;
    case TASK_TAKE: {
        if ((uint64_t)b.word >= t->count) goto invalid;
        Task *child = t->children[b.word];
        if (child->state.word || child->state.kind == UNIT) goto invalid;
#ifdef SHIKI_WIT
        if (!wit_adopt(t, child)) goto oom;
#endif
        *dst = retain(f, project(child->state, 0));
        release(f, &child->state);
        return 0;
    }
    case TASK_RESULTS: {
#ifdef SHIKI_WIT
        for (size_t i = 0; i < t->count; ++i)
            if (!wit_adopt(t, t->children[i])) goto oom;
#endif
        Header *h = allocate(f, t->count, sizeof(Slot));
        if (!h) goto oom;
        h->depth = 1;
        for (size_t i = 0; i < t->count; ++i) {
            Task *child = t->children[i];
            h->fields[i] = retain(f, project(child->state, 0));
            release(f, &child->state);
            if (depth(h->fields[i]) >= h->depth) h->depth = depth(h->fields[i]) + 1;
        }
        h->len = t->count;
        *dst = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
        task_clear(f, t);
        return 0;
    }
    case TASK_PAYLOAD:
    case TASK_HANDLE:
        *dst = take(&t->payload);
        return 0;
    case TASK_ERROR:
        if (!t->error) goto invalid;
        {
            const void *text = t->error;
            size_t n = strlen(t->error);
#ifdef SHIKI_WIT
            if (t->error == wit_error) {
                text = t->wit.out.data;
                n = t->wit.out.len;
            }
#endif
            Header *h = allocate(f, n, 1);
            if (!h) goto oom;
            if (n) memcpy(h->fields, text, n);
            *dst = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
        }
        return 0;
    case TASK_NUMBER:
        *dst = (Slot){.kind = INTEGER, .word = t->number};
        return 0;
    case TASK_SLEEP: {
        uint64_t now = shiki_host_v2_now();
        if (!t->until) {
            error = sleep_error(a.word);
            if (error) break;
            t->until = now + (uint64_t)a.word * 1000000;
        }
        if (now >= t->until) t->until = 0;
        else {
            t->wake = t->until;
            result = BLOCKED_STATUS;
        }
        break;
    }
    case CHANNEL_NEW:
        status = shiki_host_v2_rendezvous_channel_new(a.word, &made, &error);
        if (!error && !status && !task_handle(f, t, made, CHANNEL, 0)) goto oom;
        break;
    case CHANNEL_SEND:
    case CHANNEL_TRY_SEND:
        if (t->offered && s->imm == CHANNEL_SEND) {
            status = shiki_host_v2_channel_send(t->id, handle, NULL, 1, &error);
        } else {
            if (sizeof(uintptr_t) >= 8 && b.kind == INTEGER && !b.owner &&
                b.word >= INT32_MIN && b.word <= INT32_MAX) {
                uintptr_t bits = (uintptr_t)(b.word - INT32_MIN);
                m = (Message){.item = {.data = (void *)((bits << 1) | 1), .cost = 8}};
            } else if (!message_make(f, b, &m)) goto oom;
            error = m.error;
            if (!error) status = shiki_host_v2_channel_send(t->id, handle, &m.item, s->imm == CHANNEL_SEND, &error);
            message_done(f, &m, !error && (!status || status == SHIKI_HOST_V2_OFFERED));
        }
        t->offered = status == SHIKI_HOST_V2_OFFERED;
        result = 1;
        if (status == SHIKI_HOST_V2_BUSY || t->offered) {
            result = s->imm == CHANNEL_SEND ? BLOCKED_STATUS : 0;
            status = 0;
        }
        break;
    case CHANNEL_RECV:
    case CHANNEL_TRY_RECV:
        status = shiki_host_v2_channel_recv(t->id, &handle, 1, 0, s->imm == CHANNEL_RECV, NULL, &view, &error);
        result = view.data != NULL;
        if (status == SHIKI_HOST_V2_BUSY) {
            result = s->imm == CHANNEL_RECV ? BLOCKED_STATUS : 0;
            status = 0;
        } else if (!status && !view.data && s->imm == CHANNEL_TRY_RECV) error = "channel closed";
        break;
    case CHANNEL_SELECT: {
        uint64_t handles[32] = {0};
        for (size_t i = 0; i < a.u.len && i < 32; ++i) {
            handles[i] = handle_of(logical_field(a, i));
        }
        status = shiki_host_v2_channel_recv(t->id, handles, a.u.len, b.word, 1, &index, &view, &error);
        result = view.data != NULL;
        t->number = (int64_t)index;
        if (status == SHIKI_HOST_V2_BUSY) { result = BLOCKED_STATUS; status = 0; }
        break;
    }
    case CHANNEL_LEN:
        status = shiki_host_v2_channel_state(handle, &index, NULL);
        t->number = (int64_t)index;
        break;
    case CHANNEL_IS_CLOSED:
    case WATCH_IS_CLOSED:
        status = shiki_host_v2_channel_state(handle, NULL, &flag);
        result = flag;
        break;
    case CHANNEL_CLOSE:
    case WATCH_CLOSE:
    case BROADCAST_CLOSE:
        status = shiki_host_v2_close(handle);
        break;
    case WATCH_NEW:
        if (!message_build(f, a, &m, 0)) goto oom;
        error = m.error;
        if (!error) status = shiki_host_v2_topic_new(1, 1, &m.item, &made, &error);
        message_done(f, &m, !error && !status);
        if (!error && !status && !task_handle(f, t, made, WATCH, 0)) goto oom;
        break;
    case BROADCAST_NEW:
        status = shiki_host_v2_topic_new(a.word, 0, NULL, &made, &error);
        if (!error && !status && !task_handle(f, t, made, BROADCAST, 0)) goto oom;
        break;
    case BROADCAST_SUBSCRIBE:
        status = shiki_host_v2_topic_subscribe(handle, &made);
        if (!error && !status && !task_handle(f, t, made, BROADCAST_RECEIVER, 0)) goto oom;
        break;
    case WATCH_SEND:
    case BROADCAST_SEND:
        if (!message_build(f, b, &m, 0)) goto oom;
        error = m.error;
        if (!error) status = shiki_host_v2_topic_send(handle, &m.item, &t->number, &error);
        message_done(f, &m, !error && !status);
        break;
    case WATCH_GET:
    case WATCH_VERSION:
    case WATCH_CHANGED:
        seen = s->imm == WATCH_CHANGED ? b.word : INT64_MIN;
        status = shiki_host_v2_watch_read(t->id, handle, seen, s->imm == WATCH_CHANGED, &t->number, &view, &error);
        result = view.data != NULL;
        if (status == SHIKI_HOST_V2_BUSY) { result = BLOCKED_STATUS; status = 0; }
        break;
    case BROADCAST_RECV:
    case BROADCAST_TRY_RECV:
        status = shiki_host_v2_receiver_recv(t->id, handle, s->imm == BROADCAST_RECV, &t->number, &view, &error);
        // Item, Lagged, Closed, or nothing yet.
        result = view.data ? 0 : 1;
        if (status == SHIKI_HOST_V2_CLOSED) { result = 2; status = 0; }
        if (status == SHIKI_HOST_V2_BUSY) {
            result = s->imm == BROADCAST_RECV ? BLOCKED_STATUS : 3;
            status = 0;
        }
        break;
    case MUTEX_NEW:
        if (s->n) {
            if (!message_build(f, a, &m, 0)) goto oom;
            error = m.error;
            if (!error) status = shiki_host_v2_gate_new(1, &m.item, &made, &error);
            message_done(f, &m, !error && !status);
        } else status = shiki_host_v2_gate_new(1, NULL, &made, &error);
        if (!error && !status && !task_handle(f, t, made, MUTEX, 0)) goto oom;
        break;
    case MUTEX_READ:
        status = shiki_host_v2_gate_read(handle, &view);
        break;
    case MUTEX_WRITE:
        if (!message_build(f, b, &m, 0)) goto oom;
        error = m.error;
        if (!error) status = shiki_host_v2_gate_write(handle, &m.item, &error);
        message_done(f, &m, !error && !status);
        break;
    case SEMAPHORE_NEW:
        status = shiki_host_v2_gate_new(a.word, NULL, &made, &error);
        if (!error && !status && !task_handle(f, t, made, SEMAPHORE, 0)) goto oom;
        break;
    case ATOMIC_NEW:
        status = shiki_host_v2_atomic_new(a.word, &made);
        if (!error && !status && !task_handle(f, t, made, ATOMIC, a.kind)) goto oom;
        break;
    case ATOMIC_LOAD:
        status = shiki_host_v2_atomic_load(handle, &seen);
        release(f, &t->payload);
        if (!status) t->payload = (Slot){.kind = a.owner->fields[0].kind, .word = seen};
        break;
    case ATOMIC_STORE:
        status = shiki_host_v2_atomic_store(handle, b.word);
        break;
    case ATOMIC_ADD:
        status = shiki_host_v2_atomic_add(handle, b.word, &t->number, &error);
        break;
    case ATOMIC_EXCHANGE:
        status = shiki_host_v2_atomic_exchange(handle, b.word, c.word, &flag);
        result = flag;
        break;
#ifdef SHIKI_WIT
    case WIT_END:
        goto invalid;
    case WIT_CALL:
        if (!t->wit.ticket) {
            ShikiHostV2ComponentCall call = {
                {a.ptr, a.u.len}, {b.ptr, b.u.len}, {c.ptr, c.u.len}, {t->wit.args, t->wit.len},
            };
            status = shiki_host_v2_component_begin(&call, &made);
            wit_clear(t);
            if (status) break;
            t->wit.ticket = made;
            t->wit.opens = b.u.len == sizeof wit_open - 1 && !memcmp(b.ptr, wit_open, b.u.len);
        }
        status = shiki_host_v2_component_poll(t->id, t->wit.ticket, &t->wit.out);
        if (status == SHIKI_HOST_V2_BUSY) {
            // The provider wakes the task. Without a timer the executor would
            // take the wait for a deadlock.
            t->wake = shiki_host_v2_now() + 1000000000;
            result = BLOCKED_STATUS;
            status = 0;
            break;
        }
        shiki_host_v2_release(t->wit.ticket);
        t->wit.ticket = 0;
        if (status == SHIKI_HOST_V2_FAILED) {
            error = wit_error;
            status = 0;
        } else if (!status && t->wit.opens && t->wit.out.len >= 8) {
            // The result has only the number of the session.
            int64_t id = 0;
            for (int i = 0; i < 8; ++i) id |= (int64_t)((uint64_t)t->wit.out.data[i] << 8*i);
            if (!wit_own(t, &id, 1)) {
                shiki_host_v2_component_end(id);
                goto oom;
            }
        }
        break;
    case WIT_PUT:
        if (!wit_value(t, a)) goto oom;
        *dst = (Slot){0};
        return 0;
    case WIT_PUT_F32: {
        // An F32 is an F64 that was rounded before.
        double wide;
        memcpy(&wide, &a.word, sizeof wide);
        float narrow = (float)wide;
        uint32_t bits;
        memcpy(&bits, &narrow, sizeof bits);
        if (!wit_count(t, bits)) goto oom;
        *dst = (Slot){0};
        return 0;
    }
    case WIT_COUNT:
        if (!wit_count(t, (uint64_t)a.word)) goto oom;
        *dst = (Slot){0};
        return 0;
    case WIT_INT:
    case WIT_F64:
        if (!wit_take(t, 8, &made)) goto invalid;
        *dst = (Slot){.kind = s->imm == WIT_INT ? INTEGER : FLOAT64, .word = (int64_t)made};
        return 0;
    case WIT_F32: {
        if (!wit_take(t, 4, &made)) goto invalid;
        uint32_t bits = (uint32_t)made;
        float narrow;
        memcpy(&narrow, &bits, sizeof narrow);
        double wide = narrow;
        *dst = (Slot){.kind = FLOAT64};
        memcpy(&dst->word, &wide, sizeof wide);
        return 0;
    }
    case WIT_BOOL:
        if (!wit_take(t, 1, &made)) goto invalid;
        *dst = (Slot){.kind = BOOLEAN, .word = (int64_t)made};
        return 0;
    case WIT_CHAR:
    case WIT_SIZE:
        if (!wit_take(t, 4, &made)) goto invalid;
        *dst = (Slot){.kind = s->imm == WIT_CHAR ? CHARACTER : INTEGER, .word = (int64_t)made};
        return 0;
    case WIT_TEXT: {
        if (!wit_take(t, 4, &made) || made > t->wit.out.len - t->wit.at) goto invalid;
        Header *h = allocate(f, made, 1);
        if (!h) goto oom;
        if (made) memcpy(h->fields, t->wit.out.data + t->wit.at, made);
        t->wit.at += made;
        *dst = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = made};
        return 0;
    }
#else
    case WIT_CALL: case WIT_PUT: case WIT_PUT_F32: case WIT_COUNT: case WIT_INT:
    case WIT_F64: case WIT_F32: case WIT_BOOL: case WIT_CHAR: case WIT_TEXT: case WIT_SIZE:
    case WIT_END:
#endif
    case TASK_OPS:
        goto invalid;
    }
    if (view.data) task_view(f, t, view);
    if (error) {
        t->error = error;
        result = FAILED_STATUS;
    } else if (status) goto invalid;
    *dst = (Slot){.kind = INTEGER, .word = result};
    return 0;
invalid:
    return report(ctx, s, 9, "invalid native task operation");
width:
    return report(ctx, s, 9, "SHK-R005 Task.all limit must be 1..32");
oom:
    return report(ctx, s, 7, "allocation failed");
}
#endif
// Protocol, database and device operations (ADR 0349). Only a program that performs
// one compiles this file and links the host provider archive. It turns the
// Slots of a call into borrowed views, starts the operation, and copies its
// reply into values. The provider checks every grant before any I/O.
//
// SHIKI_NET_TABLE and SHIKI_NET_POLICIES come from native_codegen::net. They
// name only the entry points this program uses, so the linker drops the
// others with their libraries.
#ifdef SHIKI_NET
// The order of net_types.
#define NET_HANDLES "TCUKVXWMDSAL"

typedef struct {
    const char *name;
    const char *args; // letters as in native_codegen/net.rs
    char result;
    int waits;        // it runs on the I/O runtime and needs the executor
    ShikiHostV2Begin *begin;
} NetRow;

static const NetRow net_table[] = { SHIKI_NET_TABLE };

static const char *net_policy(const char *json, size_t n, const char *path) {
    static ShikiHostV2Policy *const load[] = { SHIKI_NET_POLICIES };
    // Paths of the policy refer to the directory that holds it.
    size_t dir = strlen(path);
#ifdef _WIN32
    while (dir && path[dir-1] != '/' && path[dir-1] != '\\') --dir;
#else
    while (dir && path[dir-1] != '/') --dir;
#endif
    ShikiHostV2Text text = {(const uint8_t *)json, n}, error = {NULL, 0};
    ShikiHostV2Text base = {(const uint8_t *)(dir ? path : "."), dir ? dir : 1};
    for (size_t i = 0; i < sizeof load / sizeof *load; ++i)
        if (load[i](text, base, &error))
            return host_error("%.*s", (int)error.len, error.data ? (const char *)error.data : "");
    return NULL;
}

static void net_finish(int counted) {
    uint64_t resources, operations;
    if (counted && !shiki_host_v2_resource_counters(&resources, &operations))
        fprintf(stderr, "live_resources=%" PRIu64 " live_operations=%" PRIu64 "\n", resources, operations);
}

// ---- arguments -----------------------------------------------------------

// Views of one call. What they cannot borrow lies in `blocks` until the
// operation has started.
typedef union NetBlock { union NetBlock *next; int64_t word; double real; } NetBlock;
typedef struct {
    Counts *counts;
    ShikiHostV2Arg args[8]; // Ai.chat with its schema
    size_t count;
    NetBlock *blocks;
    ShikiHostV2Cell *cells;
    size_t n, capacity;
    int failed;
} NetCall;

static void *net_block(NetCall *c, size_t n, size_t width) {
    NetBlock *p = n <= (SIZE_MAX - sizeof *p) / width
        ? rt_malloc(c->counts, sizeof *p + n * width) : NULL;
    if (!p) { c->failed = 1; return NULL; }
    p->next = c->blocks;
    c->blocks = p;
    return p + 1;
}
static void net_free(NetCall *c) {
    while (c->blocks) {
        NetBlock *next = c->blocks->next;
        free(c->blocks);
        c->blocks = next;
    }
    free(c->cells);
}

// Bytes are borrowed when the array already stores them as such. An element
// outside 0..255 leaves no data but the length.
static ShikiHostV2Text net_view(NetCall *c, Slot v) {
    ShikiHostV2Text text = {v.ptr, v.u.len};
    if (v.kind == TEXT || v.kind == BYTE_ARRAY || !v.u.len) return text;
    // More than any operation takes: the length alone is refused.
    uint8_t *p = v.u.len > 64 * (size_t)MIB ? NULL : net_block(c, v.u.len, 1);
    text.data = p;
    for (size_t i = 0; p && i < v.u.len; ++i) {
        int64_t word = array_item(v, i).word;
        if (word < 0 || word > 255) { text.data = NULL; break; }
        p[i] = (uint8_t)word;
    }
    if (p && c->counts) c->counts->copy_bytes += v.u.len;
    return text;
}

// A tuple displays no name. Every other variant here is an Option.
static int net_tuple(Slot v) {
    return v.kind == VARIANT && v.owner && display_name(v.owner) && !*display_name(v.owner);
}
static int net_optional(Slot v) {
    return v.kind == TAG || v.kind == INLINE || v.kind == NICHE_OPT || (v.kind == VARIANT && !net_tuple(v));
}
static void net_cell(NetCall *c, Slot v) {
    if (c->n == c->capacity) {
        size_t more = c->capacity ? 2 * c->capacity : 8;
        ShikiHostV2Cell *cells = rt_realloc(c->counts, c->cells, more * sizeof *cells);
        if (!cells) { c->failed = 1; return; }
        c->cells = cells;
        c->capacity = more;
    }
    ShikiHostV2Cell cell = {.kind = SHIKI_CELL_NULL};
    if (net_optional(v) && (v.kind == NICHE_OPT ? !v.inner : !v.word)) v.kind = UNIT;
    else if (net_optional(v)) v = project(v, 0);
    switch (v.kind) {
    case UNIT: break;
    case INTEGER: cell.kind = SHIKI_CELL_INT; cell.number = v.word; break;
    case BOOLEAN: cell.kind = SHIKI_CELL_BOOL; cell.number = v.word; break;
    case FLOAT64:
    case FLOAT32:
        cell.kind = SHIKI_CELL_REAL;
        memcpy(&cell.real, &v.word, sizeof cell.real);
        break;
    case TEXT: cell.kind = SHIKI_CELL_TEXT; cell.text = net_view(c, v); break;
    case RECORD: // std.time.Timestamp
        cell.kind = SHIKI_CELL_TIME;
        cell.number = project(v, 0).word;
        break;
    default: cell.kind = SHIKI_CELL_BYTES; cell.text = net_view(c, v); break;
    }
    c->cells[c->n++] = cell;
}
static void net_end(NetCall *c) {
    net_cell(c, (Slot){0});
    if (!c->failed) c->cells[c->n-1].kind = SHIKI_CELL_END;
}
// (), one value or a tuple of them. A statement takes at most 256: the
// provider refuses one more without looking at the rest.
static void net_values(NetCall *c, Slot v) {
    if (v.kind == UNIT) return;
    if (!net_tuple(v)) { net_cell(c, v); return; }
    for (size_t i = 0; i < v.u.len && i < 257; ++i) net_cell(c, project(v, i));
}
static void net_integers(NetCall *c, Slot v) {
    for (size_t i = 0; i < v.u.len && i < 257 && !c->failed; ++i) net_cell(c, array_item(v, i));
}

static int net_accepts(char letter, Slot v) {
    const char *handle = strchr(NET_HANDLES, letter);
    if (handle)
        return v.kind == RECORD && v.owner && net_kind(v.owner) == (int)(handle - NET_HANDLES);
    int array = v.kind == ARRAY || v.kind == BYTE_ARRAY;
    switch (letter) {
    case 's': return v.kind == TEXT;
    case 'i': return v.kind == INTEGER;
#ifdef SHIKI_NET_LISTS
    case 'f': return is_real(v);
#endif
    case 'd': return array || v.kind == TEXT;
    case 'p': case 'q': return 1;
    default: return array; // b, h, l, v, P and Q
    }
}

static void net_argument(NetCall *c, char letter, Slot v) {
    ShikiHostV2Arg *arg = &c->args[c->count++];
    *arg = (ShikiHostV2Arg){0};
    switch (letter) {
#ifdef SHIKI_NET_LISTS
    case 'f':
#endif
    case 'i': arg->number = v.word; return;
    case 's': case 'b': case 'd': arg->text = net_view(c, v); return;
    case 'h': {
        ShikiHostV2Text *items = net_block(c, v.u.len, 2 * sizeof *items);
        for (size_t i = 0; items && i < v.u.len; ++i) {
            Slot pair = array_item(v, i);
            for (int j = 0; j < 2; ++j) items[2*i+j] = net_view(c, project(pair, j));
        }
        arg->items = items;
        arg->count = 2 * v.u.len;
        return;
    }
#ifdef SHIKI_NET_LISTS
    case 'l': case 'v': {
        ShikiHostV2Text *items = net_block(c, v.u.len, sizeof *items);
        for (size_t i = 0; items && i < v.u.len; ++i) items[i] = net_view(c, array_item(v, i));
        arg->items = items;
        arg->count = v.u.len;
        return;
    }
#endif
    case 'P': net_integers(c, v); break;
    case 'Q':
        for (size_t i = 0; i < v.u.len && i < 33; ++i) {
            net_integers(c, array_item(v, i));
            net_end(c);
        }
        break;
    case 'p': net_values(c, v); break;
    case 'q':
        arg->number = 1;
        if (net_tuple(v))
            for (size_t i = 0; i < v.u.len && i < 257; ++i) {
                Slot part = project(v, i);
                if (net_tuple(part) || part.kind == UNIT) arg->number = 0;
                net_values(c, part);
                net_end(c);
            }
        else {
            net_values(c, v);
            net_end(c);
        }
        break;
    default: arg->handle = (uint64_t)v.owner->fields[0].word; return;
    }
    // One call has one parameter argument, so the cells no longer move.
    arg->cells = c->cells;
    arg->count = c->n;
}

// ---- results -------------------------------------------------------------

static int net_copy(Frame *f, Slot *v, U kind, ShikiHostV2Text text) {
    if (!host_bytes(f, v, kind, text.data, text.len)) return 0;
    if (f->counts) f->counts->copy_bytes += text.len;
    return 1;
}
static void net_some(Slot *v) {
    v->inner = v->kind;
    v->kind = NICHE_OPT;
}
// A tuple of owned slots. Frees them on failure.
static int net_pack(Frame *f, Slot *fields, size_t n, Slot *v) {
    U deepest = 0;
    for (size_t i = 0; i < n; ++i) if (depth(fields[i]) > deepest) deepest = depth(fields[i]);
    if (host_record(f, "", fields, n, v)) return 0;
    v->owner->depth = deepest + 1;
    v->kind = VARIANT;
    return 1;
}
static int net_array(Frame *f, size_t n, U deep, Slot *v) {
    Header *h = allocate(f, n, sizeof(Slot));
    if (!h) return 0;
    h->depth = deep;
    h->len = n; // zeroed slots own nothing yet
    *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}
static int net_handle(Frame *f, uint64_t handle, char letter, Slot *v) {
    Header *h = allocate(f, 1, sizeof(Slot));
    if (!h) { shiki_host_v2_resource_release(handle); return 0; }
    h->desc->name = net_types[strchr(NET_HANDLES, letter) - NET_HANDLES];
    h->desc->finalizer = FINAL_NET;
    h->tag = (U)(strchr(NET_HANDLES, letter) - NET_HANDLES);
    h->depth = 1;
    h->fields[0].word = (int64_t)handle; // no child slot
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    return 1;
}

// The texts of a reply share one allocation.
typedef struct { Header *h; size_t used; } NetTexts;
static int net_texts(Frame *f, NetTexts *t, size_t total) {
    t->used = 0;
    t->h = allocate(f, total, 1);
    return t->h != NULL;
}
static Slot net_text(Frame *f, NetTexts *t, ShikiHostV2Text text) {
    uint8_t *p = (uint8_t *)t->h->fields + t->used;
    if (text.len) rt_copy(f->counts, p, text.data, text.len);
    t->used += text.len;
    return retain(f, (Slot){.kind = TEXT, .owner = t->h, .ptr = p, .u.len = text.len});
}
static void net_texts_end(Frame *f, NetTexts *t) {
    Slot own = {.kind = TEXT, .owner = t->h};
    release(f, &own);
}
static size_t net_size(const ShikiHostV2Text *parts, size_t n) {
    size_t total = 0;
    for (size_t i = 0; i < n; ++i) total += parts[i].len;
    return total;
}
static int net_headers(Frame *f, NetTexts *t, const ShikiHostV2Text *parts, size_t n, Slot *v) {
    if (!net_array(f, n / 2, n ? 2 : 1, v)) return 0;
    for (size_t i = 0; i < n / 2; ++i) {
        Slot pair[2] = {net_text(f, t, parts[2*i]), net_text(f, t, parts[2*i+1])};
        if (!net_pack(f, pair, 2, &v->owner->fields[i])) return 0;
    }
    return 1;
}

// One cell of a row, for the type letter of its field.
static int net_value(Frame *f, const ShikiHostV2Cell *cell, char letter, NetTexts *t, const char *time, Slot *v) {
    switch (cell->kind) {
    case SHIKI_CELL_TEXT: *v = net_text(f, t, cell->text); return 1;
    case SHIKI_CELL_BYTES: return net_copy(f, v, BYTE_ARRAY, cell->text);
    case SHIKI_CELL_TIME: {
        Slot millis = {.kind = INTEGER, .word = cell->number};
        return !host_record(f, time, &millis, 1, v);
    }
    case SHIKI_CELL_REAL:
        v->kind = FLOAT64;
        memcpy(&v->word, &cell->real, sizeof cell->real);
        return 1;
    default:
        v->kind = letter == 'c' ? CHARACTER : cell->kind == SHIKI_CELL_BOOL ? BOOLEAN : INTEGER;
        v->word = cell->number;
        return 1;
    }
}
// `schema` names the fields in the order the record stores them. A record
// descriptor and the one of a Timestamp follow it in the site.
static int net_rows(Frame *f, const ShikiHostV2Op *op, const char *schema, Slot *out) {
    const ShikiHostV2Cell *cells;
    uint64_t rows;
    if (shiki_host_v2_op_rows(op, &cells, &rows)) return 0;
    const char *record = schema + strlen(schema) + 1, *time = record;
    while (*time) time += strlen(time) + 1;
    ++time;
    size_t width = 0, total = 0;
    for (const char *p = strchr(schema, '\n'); p; p = strchr(p + 1, '\n')) ++width;
    for (size_t i = 0; i < rows * width; ++i)
        if (cells[i].kind == SHIKI_CELL_TEXT) total += cells[i].text.len;
    if (!net_array(f, rows, 1, out)) return 0;
    NetTexts texts;
    if (!net_texts(f, &texts, total)) return 0;
    Header *h = out->owner;
    int done = 1;
    for (size_t row = 0; done && row < rows; ++row) {
        Header *r = allocate_fixed_zeroed(f, width);
        if (!r) { done = 0; break; }
        r->desc->name = record;
        r->len = width;
        r->depth = 1;
        h->fields[row] = (Slot){.kind = RECORD, .owner = r, .ptr = r->fields, .u.len = width};
        const char *p = schema;
        for (size_t i = 0; done && i < width; ++i) {
            p = strchr(p, '\n') + 1;
            int nullable = *p == '?';
            Slot *v = &r->fields[i];
            const ShikiHostV2Cell *cell = cells++;
            char letter = p[nullable];
            if (cell->kind == SHIKI_CELL_NULL)
                *v = strchr("syt", letter) ? (Slot){.kind = NICHE_OPT} : (Slot){.kind = TAG, .ptr = "None"};
            else {
                done = net_value(f, cell, letter, &texts, time, v);
                if (done && nullable && v->owner) net_some(v);
                else if (done && nullable)
                    *v = (Slot){.word = 1, .kind = INLINE, .ptr = "Some", .inner = v->kind, .u.len = (size_t)v->word};
            }
            if (done && depth(*v) >= r->depth) r->depth = depth(*v) + 1;
        }
        if (r->depth >= h->depth) h->depth = r->depth + 1;
    }
    net_texts_end(f, &texts);
    return done;
}

#ifdef SHIKI_NET_LISTS
// Tuples of numbers and texts: one of them, an Option or an array.
static int net_tuples(Frame *f, const ShikiHostV2Op *op, char kind, Slot *v) {
    const ShikiHostV2Cell *cells;
    uint64_t rows;
    if (shiki_host_v2_op_rows(op, &cells, &rows)) return 0;
    int array = kind == 'e' || kind == 'k';
    if (array && !net_array(f, rows, rows ? 2 : 1, v)) return 0;
    if (!array && !rows) { host_none(v); return kind == 'a'; }
    for (size_t row = 0; row < (array ? rows : 1); ++row) {
        Slot fields[4] = {{0}, {0}, {0}, {0}};
        size_t n = kind == 'e' ? 4 : 2;
        int done = 1;
        for (size_t i = 0; done && i < n; ++i, ++cells)
            done = cells->kind == SHIKI_CELL_TEXT ? net_copy(f, &fields[i], TEXT, cells->text)
                                                  : net_value(f, cells, 'i', NULL, NULL, &fields[i]);
        if (!done) {
            for (size_t i = 0; i < n; ++i) release(f, &fields[i]);
            return 0;
        }
        if (!net_pack(f, fields, n, array ? &v->owner->fields[row] : v)) return 0;
    }
    if (kind == 'a') net_some(v);
    return 1;
}
// Numbers in the storage of an Array[F64].
static int net_reals(Frame *f, const uint8_t *data, size_t n, Slot *v) {
    Header *h = allocate(f, n, sizeof(double));
    if (!h) return 0;
    h->desc->storage = wide_lanes;
    h->depth = 1;
    if (n) rt_copy(f->counts, h->fields, data, n * sizeof(double));
    *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}

#endif

// 0 when memory is exhausted: the caller releases what `v` holds.
static int net_result(Frame *f, ShikiHostV2Op *op, char kind, const char *schema, const ShikiHostV2Reply *r, Slot *v) {
    NetTexts texts;
    Slot fields[5] = {{0}, {0}, {0}, {0}, {0}};
    const ShikiHostV2Text *parts = r->parts;
    size_t n = 0;
    int done;
    switch (kind) {
    case 'u': return 1;
    case 'i': *v = (Slot){.kind = INTEGER, .word = r->number}; return 1;
    case 'b': *v = (Slot){.kind = BOOLEAN, .word = r->some}; return 1;
    case 's': return net_copy(f, v, TEXT, r->body);
    case 'y': return net_copy(f, v, BYTE_ARRAY, r->body);
    case 'o':
    case 'O':
        if (!r->some) { host_none(v); return 1; }
        if (!net_copy(f, v, kind == 'o' ? TEXT : BYTE_ARRAY, r->body)) return 0;
        net_some(v);
        return 1;
    case 'l':
        if (!net_array(f, r->count, 1, v)) return 0;
        for (size_t i = 0; i < r->count; ++i)
            if (!net_copy(f, &v->owner->fields[i], TEXT, parts[i])) return 0;
        return 1;
#ifdef SHIKI_NET_LISTS
    case 'v':
        if (!net_array(f, r->count, r->count ? 2 : 1, v)) return 0;
        for (size_t i = 0; i < r->count; ++i)
            if (!net_copy(f, &v->owner->fields[i], BYTE_ARRAY, parts[i])) return 0;
        return 1;
    case 'f': return net_reals(f, r->body.data, r->body.len / sizeof(double), v);
    case 'm': {
        size_t width = (size_t)r->number * sizeof(double);
        size_t rows = width ? r->body.len / width : 0;
        if (!net_array(f, rows, rows ? 2 : 1, v)) return 0;
        for (size_t i = 0; i < rows; ++i)
            if (!net_reals(f, r->body.data + i * width, (size_t)r->number, &v->owner->fields[i])) return 0;
        return 1;
    }
    case 'n': case 'x': case 'a': case 'e': case 'k': return net_tuples(f, op, kind, v);
#endif
    case 't': return net_rows(f, op, schema, v);
    case 'G':
        if (!r->some) { host_none(v); return 1; }
        // fall through
    case 'g':
        if (!net_copy(f, &fields[0], TEXT, parts[0])) return 0;
        n = 2;
        break;
    case 'r':
        fields[0] = (Slot){.kind = INTEGER, .word = r->number};
        n = 3;
        break;
    case 'z':
        fields[0] = (Slot){.kind = INTEGER, .word = r->number};
        n = 3;
        break;
    case 'R': case 'Z':
        if (!r->some) { host_none(v); return 1; }
        n = 5;
        break;
    default: return net_handle(f, r->handle, kind, v);
    }
    done = 1;
    if (n > 2) {
        done = net_texts(f, &texts, net_size(parts, r->count));
        if (n == 5) {
            done = net_handle(f, r->handle, 'X', &fields[0]) && done;
            for (int i = 0; done && i < 2; ++i) fields[1+i] = net_text(f, &texts, parts[i]);
        }
        size_t skip = n == 5 ? 2 : 0;
        done = done && net_headers(f, &texts, parts + skip, r->count - skip, &fields[n-2]);
        if (texts.h) net_texts_end(f, &texts);
    }
    // A streamed body is a handle, and the second one of a request.
    if (kind == 'z' || kind == 'Z')
        done = net_handle(f, kind == 'z' ? r->handle : (uint64_t)r->number, 'T', &fields[n-1]) && done;
    else done = done && net_copy(f, &fields[n-1], BYTE_ARRAY, r->body);
    if (!done) {
        for (size_t i = 0; i < n; ++i) release(f, &fields[i]);
        return 0;
    }
    if (!net_pack(f, fields, n, v)) return 0;
    if (kind == 'R' || kind == 'Z' || kind == 'G') net_some(v);
    return 1;
}

#ifdef SHIKI_NET_UNTIL
static uint32_t net_until(uint64_t id, Slot v) {
    ShikiHostV2Arg server = {.handle = (uint64_t)v.owner->fields[0].word};
    ShikiHostV2Op *op;
    ShikiHostV2Reply reply;
    ShikiHostV2Text error;
    uint32_t status = shiki_host_v2_http_scope(id, NULL, &server, 1, &op);
    if (status) return status;
    status = shiki_host_v2_op_reply(op, &reply, &error);
    shiki_host_v2_op_drop(op);
    return status ? status : shiki_host_v2_task_group(id, SHIKI_GROUP_UNTIL, 1, 0, (uint64_t)reply.number);
}
#endif

// ---- operations ----------------------------------------------------------

static const NetRow *net_find(const char *name, const Slot *args, U count) {
    int known = 0;
    for (size_t i = 0; i < sizeof net_table / sizeof *net_table; ++i) {
        const NetRow *row = &net_table[i];
        if (*name != *row->name || strcmp(name, row->name)) continue;
        if (*name == 'I' && !net_accepts('T', args[0])) return NULL;
        const char *p = row->args;
        int optional = 0, valid = 1;
        U n = 0;
        for (; *p && valid && n < count; ++p) {
            if (*p == '?') { optional = 1; continue; }
            valid = net_accepts(*p, args[n++]);
        }
        if (valid && n == count && (!*p || optional || *p == '?')) return row;
        known = 1;
    }
    static const NetRow invalid = {NULL, NULL, 0, 0, NULL};
    return known ? &invalid : NULL;
}

// Returns -1 for an operation of another module, 0 with a value or an error,
// 1 after a trap or a cancellation, and 2 when the task has to wait.
static int net_call(Context *ctx, Frame *f, const Site *s, const char *name, const Slot *args,
                    U count, int resumable, Slot *v, const char **error) {
    const NetRow *row = net_find(name, args, count);
    *error = NULL;
    if (!row) return -1;
    if (!row->begin) return (int)report(ctx, s, 9, "invalid native host call");
    ShikiHostV2Op *op = NULL;
    uint64_t task = 0;
    U *cancel = NULL;
    // Only a site with a schema has a row of that result.
    const char *schema = name + strlen(name) + 1;
#ifdef SHIKI_TASKS
    if (row->waits && !current && !task_open(ctx))
        return (int)report(ctx, s, 7, "cannot start the task executor");
    Task *t = current;
    int suspend = 0;
    if (t) {
        task = t->id;
        cancel = &t->cancel;
        suspend = resumable && t->suspend && !t->cancelling;
        t->suspend = 0;
        // Only the await that suspended continues its operation. A call of a
        // cleanup starts its own, whatever the task was waiting for.
        if (suspend) {
            op = t->op;
            t->op = NULL;
        }
    }
#endif
    if (!op) {
        NetCall call = {.counts = f->counts};
        U n = 0;
        for (const char *p = row->args; *p && n < count; ++p)
            if (*p != '?') net_argument(&call, *p, args[n++]);
        if (row->result == 't')
            call.args[call.count++] = (ShikiHostV2Arg){.text = {(const uint8_t *)schema, strlen(schema)}};
        uint32_t status = call.failed ? 0 : row->begin(task, cancel, call.args, call.count, &op);
        net_free(&call);
        if (call.failed) return (int)report(ctx, s, 7, "allocation failed");
        if (status) return (int)report(ctx, s, 9, "invalid native host call");
    }
#ifdef SHIKI_NETWORK
    if (row->waits) {
        uint32_t status = shiki_host_v2_op_wait(op, task, (uint32_t)suspend);
        if (status == SHIKI_HOST_V2_BUSY) {
            // The coroutine suspends and performs the operation again.
            t->op = op;
            t->blocked = 1;
            return 2;
        }
        if (status == SHIKI_HOST_V2_CLOSED) {
            shiki_host_v2_op_drop(op);
            if (shiki_rt_poll(ctx)) return 1;
            *error = "timeout or cancellation";
            return 0;
        }
        if (status) {
            shiki_host_v2_op_drop(op);
            return (int)report(ctx, s, 9, "invalid native host call");
        }
    }
#endif
    ShikiHostV2Reply reply;
    ShikiHostV2Text text = {0};
    uint32_t status = shiki_host_v2_op_reply(op, &reply, &text);
    if (status == SHIKI_HOST_V2_FAILED)
        *error = host_error("%.*s", (int)text.len, (const char *)text.data);
    else if (status || !net_result(f, op, row->result, schema, &reply, v)) *error = "allocation failed";
    shiki_host_v2_op_drop(op);
    return 0;
}

static int net_perform(Context *ctx, Frame *f, const Site *s, const char *name) {
    Slot args[8] = {{0}}, v = {0};
    for (U i = 0; i < s->n && i < 8; ++i) args[i] = f->slots[s->ids[i]];
    const char *error;
    int status = net_call(ctx, f, s, name, args, s->n, 1, &v, &error);
    if (status == 2) f->slots[s->dst] = (Slot){0};
    if (status) return status == 2 ? 0 : status;
    return (int)host_answer(ctx, f, s, v, error);
}
#endif
// Streams that wrap another stream (ADR 0382). Only a program that opens one
// compiles this file and links the codecs of the provider archive, which keep
// the state. They call `stream_io` for every read or write of the stream
// inside, so the bytes of a file, a socket or another wrapped stream pass
// through in pieces of at most 64 KiB.
//
// The value is a record like any other handle. fields[0].word is the codec
// handle and fields[1] the wrapped value, which `release` treats as a child.
#ifdef SHIKI_STREAMS
typedef struct {
    Context *ctx;
    Frame *f;
    const Site *s;
    Slot inner;  // borrowed from the argument of the operation
    Slot reply;  // the last result, whose bytes the codec reads
    int stopped; // the task was cancelled or the runtime reported a trap
} StreamIo;

static uint32_t stream_io(void *context, uint32_t op, int64_t a, size_t n,
                          ShikiProviderInput data, ShikiProviderInput *reply);

// One operation on a wrapped stream. Returns a SHIKI_STREAM_* reply kind.
static uint32_t stream_request(StreamIo *io, Slot stream, const char *name, int64_t a, int64_t b,
                               ShikiProviderInput data, ShikiProviderInts ints, ProviderBuffer *out) {
    io->inner = stream.owner->fields[1];
    ShikiProviderStreamRequest request = {
        .name = {(const uint8_t *)name, strlen(name)}, .data = data, .ints = ints,
        .a = a, .b = b, .chunk = chunk_limit(), .line = grants.limit};
    ShikiProviderStreamInner inner = {io, stream_io};
    return shiki_provider_v1_stream_call(
        (const ShikiProviderStream *)(uintptr_t)stream.owner->fields[0].word, &request, &inner,
        out);
}

// The bytes of an Option[Array[Int]] or Array[Int] result.
static uint32_t stream_reply(StreamIo *io, Slot v, ShikiProviderInput *reply) {
    release(io->f, &io->reply);
    io->reply = v;
    if (v.kind == NICHE_OPT) {
        if (!v.inner) return 1;
        v = project(v, 0);
    }
    if (v.kind == BYTE_ARRAY) *reply = (ShikiProviderInput){v.ptr, v.u.len};
    return 0;
}

static uint32_t stream_io(void *context, uint32_t op, int64_t a, size_t n,
                          ShikiProviderInput data, ShikiProviderInput *reply) {
    static const char *const names[] = {
        "Io.read", "Fs.read_at", "Compress.window", "Io.write", "Compress.window", "Io.flush"
    };
    StreamIo *io = context;
    Slot h = io->inner, out = {0};
    const char *name = names[op], *error;
    if (shiki_rt_poll(io->ctx)) { io->stopped = 1; return 2; }
    if (stream_wrapped(h)) {
        StreamIo nested = {.ctx = io->ctx, .f = io->f, .s = io->s};
        ProviderBuffer bytes = {0};
        int window = op == SHIKI_STREAM_READ_WINDOW || op == SHIKI_STREAM_WRITE_WINDOW;
        uint32_t kind = stream_request(&nested, h, name, window ? a : (int64_t)n, (int64_t)n,
                                       data, (ShikiProviderInts){0}, &bytes);
        release(io->f, &nested.reply);
        io->stopped = nested.stopped;
        // The codec copies the text or bytes before the next call.
        int stored = !bytes.len || host_bytes(io->f, &out, BYTE_ARRAY, bytes.data, bytes.len);
        shiki_provider_v1_free(&bytes);
        (void)stream_reply(io, out, reply);
        if (stored) return kind == SHIKI_STREAM_NONE ? 1 : kind == SHIKI_STREAM_ERROR ? 2 : 0;
        error = "allocation failed";
    } else {
        Slot args[3] = {h, {.kind = INTEGER, .word = op == SHIKI_STREAM_READ_AT ? a : (int64_t)n},
                        {.kind = INTEGER, .word = (int64_t)n}};
        if (op == SHIKI_STREAM_WRITE)
            args[1] = (Slot){.kind = BYTE_ARRAY, .borrowed = 1, .ptr = data.data, .u.len = data.len};
        int answered = -1;
#ifdef SHIKI_NET
        U count = op == SHIKI_STREAM_READ_AT ? 3 : op == SHIKI_STREAM_FLUSH ? 1 : 2;
        answered = net_call(io->ctx, io->f, io->s, name, args, count, 0, &out, &error);
#endif
        if (answered > 0) io->stopped = 1;
        if (answered < 0) {
            HostCall call = {.ctx = io->ctx, .f = io->f, .name = name, .a = {args[0], args[1], args[2]}};
            int kind = host_kind(h.owner);
            error = op == SHIKI_STREAM_READ_AT
                ? kind == FILE_READER ? op_random_access(&call) : "operation unavailable on a wrapped stream"
                : kind >= FILE_READER && kind <= STDERR_STREAM ? op_stream(&call) : "stream closed";
            out = call.out;
        }
        if (io->stopped) { release(io->f, &out); return 2; }
        if (!error) return stream_reply(io, out, reply);
        release(io->f, &out);
    }
    *reply = (ShikiProviderInput){(const uint8_t *)error, strlen(error)};
    return 2;
}

// Array[Int] as numbers of the host.
static int stream_ints(Slot v, int64_t **out, ShikiProviderInts *view) {
    *out = v.u.len ? malloc(v.u.len * sizeof **out) : NULL;
    if (v.u.len && !*out) return 0;
    for (size_t i = 0; i < v.u.len; ++i) (*out)[i] = array_item(v, i).word;
    *view = (ShikiProviderInts){*out, v.u.len};
    return 1;
}

// The new handle displays like the one inside it and has its type.
static const char *stream_open(Frame *f, const char *name, Slot *args, Slot *v) {
    static const char tcp[] = "<TcpStream>";
    const char *type = display_name(args[0].owner);
    size_t kind = 0;
    if (!strcmp(type, tcp)) kind = STREAM_TYPES - 1;
    else while (kind < STREAM_TYPES && strcmp(type, stream_types[kind])) ++kind;
    if (kind == STREAM_TYPES) return "expected a Reader or Writer";
    int64_t *numbers;
    ShikiProviderInts params;
    if (!stream_ints(args[2], &numbers, &params)) return "allocation failed";
    ShikiProviderStream *stream;
    ProviderBuffer message = {0};
    uint32_t status = shiki_provider_v1_stream_open(
        (ShikiProviderInput){(const uint8_t *)name, strlen(name)},
        (ShikiProviderInput){args[1].ptr, args[1].u.len}, params, &stream,
        &message);
    free(numbers);
    const char *error = status == SHIKI_STREAM_ERROR
        ? host_error("%.*s", (int)message.len, (const char *)message.data) : NULL;
    shiki_provider_v1_free(&message);
    if (error) return error;
    Header *h = allocate(f, 2, sizeof(Slot));
    if (!h) { shiki_provider_v1_stream_drop(stream); return "allocation failed"; }
    h->desc->name = stream_types[kind];
    h->desc->finalizer = FINAL_STREAM;
    h->tag = (U)(kind);
    h->depth = depth(args[0]) + 1;
    h->fields[0] = (Slot){.kind = INTEGER, .word = (int64_t)(uintptr_t)stream};
    h->fields[1] = retain(f, args[0]);
    h->len = 2;
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    return NULL;
}

// The value of an operation, from the reply of its codec.
static const char *stream_value(Frame *f, const char *name, uint32_t kind, const ProviderBuffer *b, Slot *v) {
    int plain = !strncmp(name, "Compress.", 9);
    switch (kind) {
    case SHIKI_STREAM_UNIT: return NULL;
    case SHIKI_STREAM_NONE: return host_none(v);
    case SHIKI_STREAM_TEXT: return host_some(f, v, TEXT, b->data, b->len);
    case SHIKI_STREAM_BYTES:
        if (!plain) return host_some(f, v, BYTE_ARRAY, b->data, b->len);
        return host_bytes(f, v, BYTE_ARRAY, b->data, b->len) ? NULL : "allocation failed";
    case SHIKI_STREAM_INTS: {
        size_t n = b->len / sizeof(int64_t);
        Header *h = allocate(f, n, sizeof(Slot));
        if (!h) return "allocation failed";
        for (size_t i = 0; i < n; ++i) {
            h->fields[i].kind = INTEGER;
            memcpy(&h->fields[i].word, b->data + i * sizeof(int64_t), sizeof(int64_t));
        }
        h->len = n;
        h->depth = 1;
        *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
        return NULL;
    }
    default: return host_error("%.*s", (int)b->len, (const char *)b->data);
    }
}

// Returns -1 for an operation that involves no wrapped stream.
static int stream_perform(Context *ctx, Frame *f, const Site *s, const char *name) {
    Slot args[4] = {{0}, {0}, {0}, {0}}, v = {0};
    for (U i = 0; i < s->n && i < 4; ++i) args[i] = f->slots[s->ids[i]];
    int wrapped = stream_wrapped(args[0]), codec = !strncmp(name, "Compress.", 9);
    if (wrapped && s->n == 1 && (!strcmp(name, "Http.stream_finish") || !strcmp(name, "Http.stream_abort")))
        return (int)host_answer(ctx, f, s, v, "expected an HTTP stream");
    // Other operations, such as `Mutex.new`, only carry the handle.
    int stream = codec || !strncmp(name, "Io.", 3) || !strncmp(name, "Fs.", 3) ||
        !strncmp(name, "Tcp.", 4);
    if (!codec && !(wrapped && stream)) return -1;
    int opens = !strncmp(name, "Compress.open_", 14), frame = codec && strstr(name, "_frame") != NULL;
    int numbers = args[2].kind == ARRAY || args[2].kind == BYTE_ARRAY;
    if (args[0].kind != RECORD || !args[0].owner || s->n > 4 ||
        (codec && s->n != (opens || frame ? 3u : 1u)) ||
        ((opens || frame) && (args[1].kind != TEXT || !numbers)))
        return (int)report(ctx, s, 9, "invalid native host call");
    if (opens) {
        // `v` is an argument by value, so it has to be complete before the call.
        const char *error = stream_open(f, name, args, &v);
        return (int)host_answer(ctx, f, s, v, error);
    }
    if (!wrapped)
        return (int)host_answer(ctx, f, s, v, "expected a stream from std.compress or std.archive");
    const char *error = NULL;
    unsigned char *owned = NULL;
    int64_t *ints = NULL;
    ShikiProviderInput data = {0};
    ShikiProviderInts view = {0};
    if (frame) {
        data = (ShikiProviderInput){args[1].ptr, args[1].u.len};
        if (!stream_ints(args[2], &ints, &view)) error = "allocation failed";
    } else if (!strcmp(name, "Io.write"))
        error = host_data(args[1], &data.data, &data.len, &owned);
    StreamIo io = {.ctx = ctx, .f = f, .s = s};
    if (!error) {
        ProviderBuffer out = {0};
        uint32_t kind = stream_request(&io, args[0], name, args[1].word, args[2].word, data, view, &out);
        if (!io.stopped) error = stream_value(f, name, kind, &out, &v);
        shiki_provider_v1_free(&out);
    }
    release(f, &io.reply);
    free(owned);
    free(ints);
    if (io.stopped) {
        free(host_message);
        host_message = NULL;
        release(f, &v);
        return 1;
    }
    return (int)host_answer(ctx, f, s, v, error);
}
#endif
