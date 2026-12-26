// Link a deterministic guest to the real benchmark driver. Counted probes
// must never include a timed call, even while automatic calibration runs.
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_BENCH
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
#include "../c/columnar.c"
#include "../c/sequence.c"
#include "../c/startup.c"
#include "../c/parallel.c"
#include <assert.h>

const U shiki_program_abi_version = SHIKI_RT_ABI_VERSION;
const __typeof__(shiki_program_frames) shiki_program_frames = {
    SHIKI_RT_ABI_VERSION, SHIKI_SLOT_VERSION, 0, 0
};

U shiki_program_main(Context *ctx, int64_t *scratch) {
    (void)scratch;
    static int calls, probes;
    Counts *c = ctx->user;
    if (!c) {
        assert(probes == 0);
        ++calls;
        return 0;
    }
    assert(calls >= 13 && ++probes <= 10);
    assert(!c->alloc_count && !c->copy_bytes);
    // Each maximum occurs exactly once. Averaging hides both violations.
    c->alloc_count = probes == 3;
    c->copy_bytes = probes == 9 ? 7 : 0;
    return 0;
}
