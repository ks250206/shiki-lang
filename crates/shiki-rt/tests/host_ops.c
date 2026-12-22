#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_USER_HOST
#include <time.h>
#include <unistd.h>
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

static int host_exit = -1;
U shiki_rt_poll(Context *ctx) { return ctx->cancel && *ctx->cancel; }
U shiki_rt_trap(Context *ctx, const Trap *trap) {
    (void)ctx; (void)trap;
    abort();
}
#include "../c/host_policy.c"
#include "../c/host_ops.c"

static int host_policy_accepts(const char *json) {
    char buf[1024];
    size_t n = strlen(json);
    assert(n < sizeof buf);
    memcpy(buf, json, n + 1);
    HostPolicy policy = {0};
    char *p = buf;
    return policy_object(&p, &policy, 0) && policy_take(&p, 0);
}

int main(void) {
    assert(host_policy_accepts("{\"c_functions\":{}}"));
    assert(host_policy_accepts(
        "{\"clock\":true,\"c_functions\":{"
        "\"identity\":{\"library\":\"fixture.so\",\"params\":[\"Int\"],\"result\":\"Int\"},"
        "\"total\":{\"library\":\"fixture.so\",\"params\":[\"Array[F64]\",\"F64\"],\"result\":\"F64\"}}}"));
    const char *invalid[] = {
        "{\"c_functions\":[]}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[]}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":\"Int\",\"extra\":1}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"library\":\"b.so\",\"params\":[],\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":1,\"params\":[],\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":\"Int\",\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[\"Int\",1],\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":false}}}",
        "{\"files\":{\"root\":\".\",\"allow\":[\"read\"],\"c_functions\":{}}}",
    };
    for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i)
        assert(!host_policy_accepts(invalid[i]));
    assert(host_start(0, NULL));
    assert(host_argc == 0 && !host_argv);
    Counts counts = {0};
    Frame *frame = calloc(1, sizeof(Frame) + 3 * sizeof(Slot));
    assert(frame);
    frame->counts = &counts;
    Header *cursor = allocate(frame, 1, sizeof(Slot));
    assert(cursor);
    cursor->descriptor = reader_type;
    cursor->reader = tmpfile();
    assert(cursor->reader);
    int fd = fileno(cursor->reader);
    assert(!fseek(cursor->reader, 65536, SEEK_SET));
    assert(fputc(255, cursor->reader) == 255);
    rewind(cursor->reader);
    Slot *reader = &frame->slots[0];
    *reader = (Slot){.kind = RECORD, .owner = cursor};
    frame->slots[1] = (Slot){.kind = INTEGER, .word = 1048576};
    Site *site = calloc(1, sizeof(Site) + 2 * sizeof(U) + sizeof("Io.read"));
    assert(site);
    site->n = site->dst = 2;
    site->ids[1] = 1;
    strcpy((char *)(site->ids + 2), "Io.read");

    U cancel = 1;
    Context ctx = {.cancel = &cancel};
    assert(shiki_rt_perform(&ctx, frame, site));
    assert(!ftell(cursor->reader) && !frame->slots[2].owner);
    cancel = 0;
    assert(!shiki_rt_perform(&ctx, frame, site));
    // #606: the boxed Result is an ordinary inline variant. The niche
    // Option's byte buffer and the reader resource stay separate.
    assert(frame->slots[2].owner->layout == PAYLOAD_INLINE);
    assert(project(frame->slots[2], 0).owner->layout == PAYLOAD_SEPARATE);
    assert(cursor->layout == PAYLOAD_SEPARATE);
    Slot chunk = project(project(frame->slots[2], 0), 0);
    assert(chunk.kind == BYTE_ARRAY && chunk.u.len == 65536);
    release(frame, &frame->slots[2]);
    Slot alias = retain(frame, *reader);
    release(frame, reader);
    assert(fcntl(fd, F_GETFD) >= 0);
    release(frame, &alias);
    assert(fcntl(fd, F_GETFD) == -1 && errno == EBADF);
    Site *cell = calloc(1, sizeof(Site) + 2 * sizeof(U) + sizeof("Cell.replace"));
    assert(cell);
    cell->n = 1;
    cell->dst = 1;
    strcpy((char *)(cell->ids + 1), "Cell.new");
    assert(host_bytes(frame, &frame->slots[0], TEXT, "value", 5));
    assert(!shiki_rt_perform(&ctx, frame, cell));
    assert(depth(frame->slots[1]) == 1);
    assert(frame->slots[1].owner->layout == PAYLOAD_SEPARATE);
    Slot shared = retain(frame, frame->slots[1]);
    release(frame, &frame->slots[0]);
    frame->slots[0] = shared;
    cell->dst = 2;
    strcpy((char *)(cell->ids + 1), "Cell.take");
    assert(!shiki_rt_perform(&ctx, frame, cell));
    assert(frame->slots[2].u.len == 5);
    assert(!frame->slots[1].owner->len);
    cell->n = 2;
    cell->ids[1] = 2;
    cell->ids[0] = 1;
    release(frame, &frame->slots[0]);
    cell->dst = 0;
    strcpy((char *)(cell->ids + 2), "Cell.set");
    assert(!shiki_rt_perform(&ctx, frame, cell));
    release(frame, &frame->slots[2]);
    assert(host_bytes(frame, &frame->slots[2], TEXT, "new", 3));
    strcpy((char *)(cell->ids + 2), "Cell.replace");
    assert(!shiki_rt_perform(&ctx, frame, cell));
    assert(frame->slots[0].u.len == 5);
    release(frame, &frame->slots[0]);
    cell->n = 1;
    strcpy((char *)(cell->ids + 1), "Cell.get");
    assert(!shiki_rt_perform(&ctx, frame, cell));
    assert(frame->slots[0].u.len == 3);
    for (size_t i = 0; i < 3; i++) release(frame, &frame->slots[i]);
    free(cell);
    assert(counts.alloc_count == counts.free_count);
    free(site);
    free(frame);
}
