// ADR 0431. Exercise the slot boundary without a provider dependency.
#include <stdlib.h>
#include "../c/shiki_rt.h"

// Inject failure only for the compact one-byte owner.
static int fail_compact;
static void *test_calloc(size_t n, size_t size);
#define calloc test_calloc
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
#define SHIKI_EXACT
#include "../c/collections.c"
#include "../c/simd.c"
#include "../c/columnar.c"
#include "../c/sequence.c"
#undef calloc
#undef NDEBUG
#include <assert.h>

static void *test_calloc(size_t n, size_t size) {
  if (fail_compact && n == 1 && size == sizeof(Buffer) + 1) return NULL;
  return calloc(n, size);
}

U shiki_rt_trap(Context *ctx, const Trap *trap) {
  (void)ctx;
  assert(fail_compact && trap->code == 7);
  return 1;
}

#ifdef BIGINT_STUB
// x = 2^(64*k), so x % 10 = 6, x / x = 1 and x - x = 0.
// The same harness can link against the real provider instead.
size_t shiki_bigint_binary(const void *op, size_t n, const void *a, size_t left,
                           const void *b, size_t right, void *dst, size_t cap) {
  assert(n == 3 && cap == left + 8);
  if (right == 1 && !memcmp(b, "0", 1)) return 0;
  if (!memcmp(op, "rem", 3)) {
    assert(right == 2 && !memcmp(b, "10", 2));
    *(char *)dst = '6';
  } else {
    assert(a == b && left == right);
    *(char *)dst = !memcmp(op, "div", 3) ? '1' : '0';
  }
  return 1;
}
#endif

static void check(const char *op, size_t size, const char *rhs, char digit, size_t retained) {
  unsigned char x[8193] = {0};
  x[size - 8] = 1;
  Context ctx = {0};
  Counts counts = {0};
  Site params = {.imm = 4};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &counts, &params);
  Site *s = calloc(1, sizeof(Site) + 3 * sizeof(U));
  assert(s && f);
  s->dst = s->n = 3;
  s->ids[1] = 1;
  s->ids[2] = 2;
  f->slots[0] = (Slot){.kind = TEXT, .ptr = op, .u.len = 3};
  f->slots[1] = (Slot){.kind = OCTETS, .ptr = x, .u.len = size};
  f->slots[2] = rhs ? (Slot){.kind = OCTETS, .ptr = rhs, .u.len = strlen(rhs)} : f->slots[1];
  U status = shiki_rt_value(&ctx, f, s, 108);
  Slot out = f->slots[3];
  assert(fail_compact ? status && !out.owner : !status && out.kind == OCTETS);
  if (fail_compact) {
    assert(counts.alloc_count == 1 && counts.free_count == 1);
  } else if (digit) {
    Header *h = out.owner;
    assert(h && buffer(h)->capacity == retained && h->layout == PAYLOAD_BYTES);
    assert(h->strong == 1 && description(h)->stride == 1 && !h->len && buffer(h)->text_len == 1);
    assert(out.ptr == h->fields && out.u.len == 1 && *(const char *)out.ptr == digit);
    // payload_bytes counts cumulative allocations, including freed scratch.
    size_t copied = retained == 1;
    assert(counts.copy_bytes == copied && counts.payload_bytes == size + 8 + copied);
    assert(counts.alloc_count == 1 + copied && counts.free_count == copied);
  } else {
    assert(!out.owner && !out.u.len && !counts.copy_bytes);
  }
  free(s);
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  assert(counts.alloc_count == counts.free_count);
}

int main(void) {
#ifdef SHIKI_BIGINT_BINARY
  check("rem", 8193, "10", '6', 1);
  check("div", 8193, NULL, '1', 1);
  check("sub", 8193, NULL, '0', 1);
  check("sub", 4089, NULL, '0', 1);    // 4097 bytes of scratch
  check("sub", 4081, NULL, '0', 4089); // below 4 KiB, no copy
  check("div", 8193, "0", 0, 0);
  fail_compact = 1;
  check("sub", 8193, NULL, 0, 0);
#else
  check("sub", 8193, NULL, 0, 0);
#endif
  return 0;
}
