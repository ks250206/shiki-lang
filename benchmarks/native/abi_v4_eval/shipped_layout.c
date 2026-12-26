// Read-only audit of the shipped v3 runtime. Includes the real sources and
// fails to compile if the prototype's v3 mirror ever drifts from them.
// Prints one `struct field offset size` row per field, so that each build
// configuration (-DSHIKI_PARALLEL, -DSHIKI_USER_HOST, ...) can be compared.
#include <stdio.h>
#include "../../../crates/shiki-rt/c/shiki_rt.h"
#include "../../../crates/shiki-rt/c/memory.c"
// Declared by memory.c, defined by sources this audit does not need.
static Slot ordered_field(Slot root, Rank rank, size_t field) {
  (void)rank; (void)field; return root;
}
static Header *release_flat(Frame *f, Table *t, Header *next) {
  (void)f; (void)t; return next;
}
#ifdef SHIKI_USER_HOST
static void host_drop(uint64_t handle) { (void)handle; }
#endif

#define DESIGN 2
#define U ProtoU
#define Header ProtoHeader
#define Slot ProtoSlot
#define UNIT P_UNIT
#define INTEGER P_INTEGER
#define BOOLEAN P_BOOLEAN
#define TEXT P_TEXT
#define ARRAY P_ARRAY
#define RECORD P_RECORD
#define VARIANT P_VARIANT
#define ENV P_ENV
#define NODE P_NODE
#define FLOAT64 P_FLOAT64
#define PAYLOAD_SEPARATE P_SEPARATE
#define PAYLOAD_INLINE P_INLINE
#define PAYLOAD_TABLE P_TABLE
#include "layout.h"
#undef U
#undef Header
#undef Slot

U shiki_rt_trap(Context *ctx, const Trap *t) { (void)ctx; (void)t; return 1; }

#define SAME(field) (offsetof(Header, field) == offsetof(ProtoHeader, field) && \
                     sizeof(((Header *)0)->field) == sizeof(((ProtoHeader *)0)->field))
typedef char check_mirror[
    sizeof(Header) == sizeof(ProtoHeader) && sizeof(Slot) == sizeof(ProtoSlot) &&
    SAME(strong) && SAME(tag) && SAME(len) && SAME(capacity) && SAME(text_len) &&
    SAME(descriptor) && SAME(pending) && SAME(fields) && SAME(stride) &&
    SAME(ascii_prefix) && SHIKI_VALUE_DEPTH == VALUE_DEPTH &&
    SHIKI_RT_ABI_VERSION == 3 && SHIKI_SLOT_VERSION == 3 ? 1 : -1];

#define ROW(type, field) \
  printf("%s %s %zu %zu\n", #type, #field, offsetof(type, field), sizeof(((type *)0)->field))
int main(void) {
  Header h = {0};
  h.depth = (1u << 24) - 1;
  h.layout = 255;
  // The two bit-fields share the word after `tag`.
  U word;
  memcpy(&word, (char *)&h + offsetof(Header, tag) + sizeof h.tag, sizeof word);
  if (word != UINT32_MAX) return 1;
  ROW(Header, strong); ROW(Header, tag);
  printf("Header depth:24,layout:8 %zu 4\n", offsetof(Header, tag) + sizeof h.tag);
  ROW(Header, len); ROW(Header, capacity); ROW(Header, text_len); ROW(Header, descriptor);
  ROW(Header, pending); ROW(Header, fields); ROW(Header, stride); ROW(Header, ascii_prefix);
  ROW(Slot, word); ROW(Slot, kind); ROW(Slot, borrowed); ROW(Slot, inner);
  ROW(Slot, owner); ROW(Slot, ptr); ROW(Slot, u);
  printf("sizeof Header %zu\nsizeof Slot %zu\nsizeof Hamt %zu\nsizeof Table %zu\n",
         sizeof(Header), sizeof(Slot), sizeof(Hamt), sizeof(Table));
  return 0;
}
