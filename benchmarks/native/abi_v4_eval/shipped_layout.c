// ABI v4 audit of the shipped runtime.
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

U shiki_rt_trap(Context *ctx, const Trap *t) { (void)ctx; (void)t; return 1; }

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
  ROW(Header, len); ROW(Header, desc); ROW(Header, fields);
  ROW(Buffer, desc); ROW(Buffer, capacity); ROW(Buffer, text_len);
  ROW(Buffer, ascii_prefix); ROW(Buffer, index);
  printf("sizeof Desc %zu\nsizeof Buffer %zu\n", sizeof(Desc), sizeof(Buffer));
  ROW(Slot, word); ROW(Slot, kind); ROW(Slot, borrowed); ROW(Slot, inner);
  ROW(Slot, owner); ROW(Slot, ptr); ROW(Slot, u);
  printf("sizeof Header %zu\nsizeof Slot %zu\nsizeof Hamt %zu\nsizeof Table %zu\n",
         sizeof(Header), sizeof(Slot), sizeof(Hamt), sizeof(Table));
  return 0;
}
