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

U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  (void)t;
  return 1;
}

int main(void) {
  Slot keys[33] = {{.kind = INTEGER, .word = 1}};
  Header wrappers[32] = {0};
  for (int i = 0; i < 32; ++i) {
    wrappers[i].descriptor = "Wrap";
    wrappers[i].fields = &keys[i];
    keys[i+1] = (Slot){.kind = VARIANT, .owner = &wrappers[i],
                       .ptr = &keys[i], .u.len = 1};
  }
  Slot fields[6] = {0};
  fields[1].word = 1;
  fields[2] = keys[32];
  fields[3] = keys[0];
  Header node = {.fields = fields};
  Slot tree = {.word = 1, .owner = &node};
  Header root = {.depth = 1, .fields = &tree};
  for (int map = 0; map <= 1; ++map) {
    root.descriptor = map ? "@WgMap" : "@WgSet";
    Slot value = {.kind = RECORD, .owner = &root, .u.len = 1};
    Sink sink = {0};
    assert(show(&sink, value));
    assert(sink.used == 4 + 32 * 6 + 1 + (map ? 4 : 1));
    assert(!memcmp(sink.buffer, map ? "Map{Wrap(" : "Set{Wrap(", 9));
    free(sink.buffer);
  }
}
