// The real frame, Slot and parallel implementations with a minimal trap sink.
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_PARALLEL
#include "../c/shiki_rt.h"
#include "../c/memory.c"
#include "../c/utf8.c"
#include "../c/math.c"
#include "../c/numbers.c"
#include "../c/io.c"
typedef struct { U code; const char *upper, *lower; } CaseMapping;
#include "case.inc"
#include "../c/values.c"
#include "../c/maps.c"
#include "../c/dense.c"
#include "../c/collections.c"
#include "../c/simd.c"
#include <unistd.h>
// Two partitions even on a one-CPU test host.
#define sysconf(key) 2
#include "../c/columnar.c"
#include "../c/sequence.c"
#undef sysconf

typedef struct { char code[16], *message; } Pending;
static __thread Pending pending;
static __thread int failed;
static __thread U callers[DEPTH];
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  assert(t->code == 3);
  return failed = 1;
}
#include "../c/parallel.c"

// One 256 KiB segment plus its header, which carries the dynamic effect
// scope (ADR 0060) next to the AD tape and the segment links.
#define CHUNK_BYTES (262144 + sizeof(Chunk))
typedef char check_chunk[sizeof(Chunk) == 40 ? 1 : -1];

static Frame *root(Context *ctx, Counts *counts) {
  Site params = {.imm = 3};
  Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &params);
  assert(f && f->counts == counts);
  return f;
}

static void objects(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c);
  Header *child = allocate(f, 2, 8);
  f->slots[0] = (Slot){.kind = ARRAY, .owner = child, .ptr = child->fields, .u.len = 2};
  assert(c.frame_count == 1 && c.chunk_count == 1 && !c.chunk_reuse_count);
  assert(c.frame_init_bytes == 144 && c.malloc_count == 2 && c.malloc_bytes == CHUNK_BYTES + sizeof(Buffer));
  assert(c.alloc_count == 1 && c.calloc_count == 1 && c.calloc_bytes == 16);
  assert(c.zero_init_bytes == 16 && c.payload_bytes == 16);
  // Two references to the same array in one variant. Its last release
  // recursively drops the two pins. The original remains in slot zero.
  Site *site = calloc(1, sizeof(Site) + 3 * sizeof(U));
  site->n = 2;
  site->dst = 2;
  assert(!shiki_rt_value(&ctx, f, site, VARIANT));
  // The variant header and its two Slots now share one malloc request (#606).
  assert(c.alloc_count == 2 && c.malloc_count == 3 && c.malloc_bytes == CHUNK_BYTES + sizeof(Buffer) + sizeof(FixedObject) + 2 * sizeof(Slot));
  assert(c.inline_count == 1);
  assert(c.retain_count == 2 && !c.release_count && c.payload_bytes == 112);
  assert(c.opcode_count == 1 && c.zero_init_bytes == 16);
  // A failing child frame holds one more pin. Finish the failed frames
  // with the same UINT32_MAX sentinel as compiled unwind edges.
  Site params = {.imm = 2};
  Frame *inner = shiki_rt_frame(&ctx, f, NULL, &c, &params);
  inner->slots[0] = retain(inner, f->slots[2]);
  inner->slots[1] = (Slot){.kind = INTEGER, .word = 99};
  site->ids[1] = 1;
  site->dst = 1;
  assert(shiki_rt_value(&ctx, inner, site, 15) && failed);
  shiki_rt_finish(inner, f, NULL, NULL, UINT32_MAX, 0);
  assert(c.release_count == 1 && !c.free_count);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(c.free_count == 2 && c.release_count == 5 && c.retain_count == 3);
  assert(c.opcode_count == 2 && c.chunk_reuse_count == 1 && c.frame_init_bytes == 240);
  failed = 0;
  free(site);
}

static void growth(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c);
  Header *h = allocate(f, 1, 8);
  h->desc->storage = int_lanes;
  f->slots[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 1};
  f->slots[1] = (Slot){.kind = INTEGER, .word = 7};
  Site *site = calloc(1, sizeof(Site) + 3 * sizeof(U));
  site->imm = 1;
  site->n = 2;
  site->dst = 2;
  site->ids[1] = 1;
  assert(!shiki_rt_value(&ctx, f, site, 18));
  assert(c.realloc_count == 1 && c.realloc_bytes == 24 && c.payload_bytes == 24);
  assert(!c.copy_bytes && !c.cow_count);
  // The first push retained the original. A second push must detach.
  site->ids[0] = 2;
  site->dst = 1;
  assert(!shiki_rt_value(&ctx, f, site, 18));
  assert(c.copy_bytes == 16 && c.cow_bytes == 16 && c.cow_count == 1);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  free(site);
}

static void byte_conversions(void) {
  Context ctx = {0};
  Counts c = {0};
  Frame *f = root(&ctx, &c);
  Header *xs = allocate(f, 3, sizeof(int64_t));
  xs->desc->storage = int_lanes;
  for (size_t i = 0; i < 3; ++i) write_integer(xs, i, "abc"[i]);
  f->slots[0] = (Slot){.kind = ARRAY, .owner = xs, .ptr = xs->fields, .u.len = 3};
  Site *site = calloc(1, sizeof(Site) + sizeof(U));
  site->n = 1;
  // StrFromBytes and DensePack charge the destination bytes, not the Int width.
  site->dst = 1;
  assert(!shiki_rt_value(&ctx, f, site, 47));
  assert(f->slots[1].kind == TEXT && f->slots[1].u.len == 3);
  assert(!memcmp(f->slots[1].ptr, "abc", 3) && c.copy_bytes == 3);
  site->dst = 2;
  assert(!shiki_rt_value(&ctx, f, site, 119));
  assert(f->slots[2].kind == OCTETS && f->slots[2].u.len == 3);
  assert(!memcmp(f->slots[2].ptr, "abc", 3) && c.copy_bytes == 6);

  // Both operations can retain a byte-backed array without copying it.
  release(f, &f->slots[0]);
  release(f, &f->slots[1]);
  f->slots[2].kind = BYTE_ARRAY;
  site->ids[0] = 2;
  site->dst = 0;
  assert(!shiki_rt_value(&ctx, f, site, 47));
  assert(f->slots[0].kind == TEXT && f->slots[0].owner == f->slots[2].owner);
  site->dst = 1;
  assert(!shiki_rt_value(&ctx, f, site, 119));
  assert(f->slots[1].kind == OCTETS && f->slots[1].owner == f->slots[2].owner);
  assert(c.alloc_count == 3 && c.copy_bytes == 6 && !c.cow_bytes);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(c.free_count == c.alloc_count);
  free(site);
}

static U identity(Context *ctx, Frame *f, const Site *call, int64_t *out, Counts *c) {
  (void)out;
  assert(f->counts == c && ctx->user == c);
  Site one = {.imm = 1, .dst = 1};
  assert(!shiki_rt_value(ctx, f, &one, INTEGER));
  f->slots[call->dst] = retain(f, f->slots[0]);
  return 0;
}

// A plain Slot array reaches each partition as a window of the input
// (issue #608). A numeric option column keeps the per-partition copy.
static void workers(Counts *counts, int fallback) {
  Context ctx = {0};
  Frame *f = root(&ctx, counts);
  size_t n = 512, words = n / 64;
  Header *xs = fallback ? allocate(f, n + words, sizeof(int64_t)) : allocate(f, n, sizeof(Slot));
  if (fallback) {
    xs->desc->storage = opt_int;
    buffer(xs)->capacity = n;
  } else {
    xs->len = n;
  }
  f->slots[0] = (Slot){.kind = ARRAY, .owner = xs, .ptr = xs->fields, .u.len = n};
  Site *site = calloc(1, sizeof(Site) + 3 * sizeof(U));
  site->n = 2;
  site->dst = 2;
  site->ids[1] = 1;
  assert(!shiki_rt_parallel(&ctx, f, site, identity, counts));
  assert(f->slots[2].u.len == n && unique(xs));
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  free(site);
}

int main(void) {
  data_grain = 1; // Split at once: one range on the caller, one on a helper.
  objects();
  growth();
  byte_conversions();
  workers(NULL, 0);
  workers(NULL, 1);
  Counts c = {0};
  workers(&c, 0);
  // Input and joined result. Each identity result pins the input, and so
  // does the window of each thread that computed a partition: the caller may
  // finish both before the helper starts. One worker table calloc. Three
  // frames of three slots, two of them in the caller's chain.
  assert(c.worker_count == 2 && c.opcode_count == 2);
  assert(c.alloc_count == 2 && c.free_count == 2);
  assert(c.retain_count == 3 || c.retain_count == 4);
  assert(c.release_count == c.retain_count + 2);
  assert(c.frame_count == 3 && c.frame_init_bytes == 432);
  assert(c.malloc_count == 4 && c.malloc_bytes == 2 * (CHUNK_BYTES + sizeof(Buffer)));
  assert(c.payload_bytes == 2 * 512 * 48 && c.copy_bytes == 512 * 48);
  assert(c.calloc_count == 3 && c.calloc_bytes == c.payload_bytes + 2 * sizeof(Worker));
  assert(c.zero_init_bytes == c.calloc_bytes);
  // Input, two partition copies, joined result.
  Counts d = {0};
  workers(&d, 1);
  assert(d.worker_count == 2 && d.opcode_count == 2);
  assert(d.alloc_count == 4 && d.free_count == 4);
  assert(d.retain_count == 2 && d.release_count == 6);
  assert(d.frame_count == 3 && d.frame_init_bytes == 432);
  assert(d.payload_bytes == 520 * 8 + 2 * 512 * 48 && d.copy_bytes == 2 * 512 * 48);
  assert(d.calloc_count == 5 && d.calloc_bytes == d.payload_bytes + 2 * sizeof(Worker));
  assert(d.zero_init_bytes == d.calloc_bytes);
}
