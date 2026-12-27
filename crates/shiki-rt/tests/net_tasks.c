// A task that unwinds while it waits for a network operation (ADR 0349),
// against a scripted provider: its cleanups start operations of their own and
// never continue the one it waited for. No executor runs, so a cancellation
// arrives at exactly the chosen point.
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_TASKS
#define SHIKI_USER_HOST
#define SHIKI_PARALLEL
#define SHIKI_EMBEDDED_STAGE2
#define SHIKI_NET 1
#define SHIKI_NETWORK 1
#define SHIKI_NET_POLICIES policy_unused,
#define SHIKI_NET_TABLE \
    {"Tcp.recv", "T?i", 'O', 1, begin_recv}, \
    {"Tcp.close", "T", 'u', 1, begin_close},
#include "../c/shiki_rt.h"
#include "../c/memory.c"
static ShikiHostV2Begin begin_recv, begin_close;
static ShikiHostV2Policy policy_unused;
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
#include "../c/host_policy.c"
#include "../c/jobs.c"
#include "../c/host_resources.c"
#include "../c/host_files.c"
#include "../c/host_process.c"
#include "../c/host_ops.c"
#include "../c/parallel.c"
#include "../c/tasks.c"
#include "../c/host_net.c"

const U shiki_program_abi_version = SHIKI_RT_ABI_VERSION;
const __typeof__(shiki_program_frames) shiki_program_frames = {
    SHIKI_RT_ABI_VERSION, SHIKI_SLOT_VERSION, 2, 0, {{{0, 0, 0}, 0, 0, 0, 0, 0, 0, 0, 0}, {{0, 0, 0}, 0, 0, 0, 0, 0, 0, 0, 0}}
};
U shiki_program_main(Context *ctx, int64_t *out) { (void)ctx; (void)out; return 0; }

// ---- the scripted provider -----------------------------------------------

enum { STREAM = 7, OTHER = 8 };
struct ShikiHostV2Op { int recv; uint64_t handle; };
static int live, begun, dropped, closed, waited;
static uint32_t begin(int recv, const ShikiHostV2Arg *args, ShikiHostV2Op **out) {
    *out = malloc(sizeof **out);
    assert(*out);
    **out = (ShikiHostV2Op){recv, args[0].handle};
    ++live;
    ++begun;
    return 0;
}
static uint32_t begin_recv(uint64_t t, const uint32_t *c, const ShikiHostV2Arg *a, uint64_t n, ShikiHostV2Op **out) {
    (void)c;
    assert(t == 7 && n == 1);
    return begin(1, a, out);
}
static uint32_t begin_close(uint64_t t, const uint32_t *c, const ShikiHostV2Arg *a, uint64_t n, ShikiHostV2Op **out) {
    (void)c;
    assert(t == 7 && n == 1 && a[0].handle == STREAM);
    ++closed;
    return begin(0, a, out);
}
static uint32_t policy_unused(ShikiHostV2Text j, ShikiHostV2Text b, ShikiHostV2Text *e) { (void)j; (void)b; (void)e; return 0; }
// STREAM stays silent. A thread that waits for OTHER gets an answer.
uint32_t shiki_host_v2_op_wait(ShikiHostV2Op *op, uint64_t task, uint32_t suspend) {
    assert(task == 7);
    if (!op->recv) return 0;
    if (suspend) return SHIKI_HOST_V2_BUSY;
    assert(op->handle == OTHER);
    ++waited;
    return 0;
}
uint32_t shiki_host_v2_op_reply(ShikiHostV2Op *op, ShikiHostV2Reply *out, ShikiHostV2Text *error) {
    (void)error;
    *out = (ShikiHostV2Reply){.some = op->recv};
    if (op->recv) out->body = (ShikiHostV2Text){(const uint8_t *)"x", 1};
    return 0;
}
uint32_t shiki_host_v2_op_rows(const ShikiHostV2Op *op, const ShikiHostV2Cell **c, uint64_t *n) { (void)op; (void)c; (void)n; abort(); }
void shiki_host_v2_op_drop(ShikiHostV2Op *op) {
    if (!op) return;
    dropped += op->recv && op->handle == STREAM;
    --live;
    free(op);
}
uint32_t shiki_host_v2_resource_release(uint64_t h) { (void)h; return 0; }
uint32_t shiki_host_v2_resource_counters(uint64_t *r, uint64_t *o) { *r = *o = 0; return 0; }

uint32_t shiki_host_v2_check_abi(uint32_t v) { return v != SHIKI_HOST_V2_ABI_VERSION; }
uint32_t shiki_host_v2_executor_open(const ShikiHostV2Callbacks *c, uint32_t n, uint64_t *root) { (void)c; (void)n; *root = 1; return 0; }
uint32_t shiki_host_v2_executor_close(uint64_t r) { (void)r; return 0; }
uint32_t shiki_host_v2_counters(ShikiHostV2Counters *c) { memset(c, 0, sizeof *c); return 0; }
uint64_t shiki_host_v2_now(void) { return 1; }
void shiki_host_v2_item_drop(void *pin) { assert(!pin); }
// The rest is linked, never called.
#define UNUSED(name, ...) uint32_t name(__VA_ARGS__) { abort(); }
#pragma GCC diagnostic ignored "-Wunused-parameter"
UNUSED(shiki_host_v2_close, uint64_t h)
UNUSED(shiki_host_v2_release, uint64_t h)
UNUSED(shiki_host_v2_task_spawn, uint64_t p, void *d, uint32_t *c)
UNUSED(shiki_host_v2_task_group, uint64_t p, uint32_t k, uint64_t w, uint64_t n, uint64_t g)
UNUSED(shiki_host_v2_task_block, uint64_t t)
UNUSED(shiki_host_v2_task_outcome, uint64_t t, uint64_t *i, const char **e)
UNUSED(shiki_host_v2_task_write, uint64_t t, const uint8_t *d, uint64_t n)
UNUSED(shiki_host_v2_channel_new, int64_t n, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_rendezvous_channel_new, int64_t n, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_channel_send, uint64_t t, uint64_t h, const ShikiHostV2Item *i, uint32_t w, const char **e)
UNUSED(shiki_host_v2_channel_recv, uint64_t t, const uint64_t *h, uint64_t n, int64_t s, uint32_t w, uint64_t *i, ShikiHostV2View *o, const char **e)
UNUSED(shiki_host_v2_channel_state, uint64_t h, uint64_t *n, uint32_t *c)
UNUSED(shiki_host_v2_topic_new, int64_t n, uint32_t w, const ShikiHostV2Item *i, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_topic_send, uint64_t h, const ShikiHostV2Item *i, int64_t *r, const char **e)
UNUSED(shiki_host_v2_topic_subscribe, uint64_t h, uint64_t *o)
UNUSED(shiki_host_v2_watch_read, uint64_t t, uint64_t h, int64_t s, uint32_t w, int64_t *v, ShikiHostV2View *o, const char **e)
UNUSED(shiki_host_v2_receiver_recv, uint64_t t, uint64_t h, uint32_t w, int64_t *l, ShikiHostV2View *o, const char **e)
UNUSED(shiki_host_v2_gate_new, int64_t n, const ShikiHostV2Item *i, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_gate_read, uint64_t h, ShikiHostV2View *o)
UNUSED(shiki_host_v2_gate_write, uint64_t h, const ShikiHostV2Item *i, const char **e)
UNUSED(shiki_host_v2_atomic_new, int64_t b, uint64_t *o)
UNUSED(shiki_host_v2_atomic_load, uint64_t h, int64_t *b)
UNUSED(shiki_host_v2_atomic_store, uint64_t h, int64_t b)
UNUSED(shiki_host_v2_atomic_add, uint64_t h, int64_t d, int64_t *p, const char **e)
UNUSED(shiki_host_v2_atomic_exchange, uint64_t h, int64_t c, int64_t n, uint32_t *o)

// ---- a coroutine: `defer { close }; recv` --------------------------------

// Where the second poll stops waiting.
enum Stop { NEVER, BEFORE_SUSPEND, BEFORE_CALL, AFTER_CALL, TRAP, STOPS };
static enum Stop stop;
static int cleanups;

static U control(Context *ctx, Frame *f, enum TaskOp op) {
    const struct { int64_t imm; Span span; U dst, n, ids[1]; } site = {op, {0, 0, 0}, 2, 0, {0}};
    return shiki_rt_task(ctx, f, (const Site *)&site);
}
static U host(Context *ctx, Frame *f, const char *name, U operand) {
    Site *site = calloc(1, sizeof(Site) + sizeof(U) + strlen(name) + 1);
    assert(site);
    *site = (Site){.dst = 3, .n = 1};
    site->ids[0] = operand;
    strcpy((char *)(site->ids + 1), name);
    release(f, &f->slots[3]);
    U status = shiki_rt_perform(ctx, f, site);
    free(site);
    return status;
}
static void cleanup(Context *ctx, Frame *f) {
    int before = begun;
    ++cleanups;
    // The cancelled wait has ended; one that trapped ends with its task.
    assert(live == (stop == TRAP) && dropped == (stop != TRAP));
    assert(!host(ctx, f, "Tcp.close", 0));
    assert(closed == 1 && begun == before + 1);
    assert(f->slots[3].word == 0 && project(f->slots[3], 0).kind == UNIT);
    // An operation that waits for a peer gets its own answer as well.
    assert(!host(ctx, f, "Tcp.recv", 1));
    assert(waited == 1 && begun == before + 2 && f->slots[3].word == 0);
    Slot data = project(project(f->slots[3], 0), 0);
    assert(data.kind == BYTE_ARRAY && data.u.len == 1);
    assert(live == (stop == TRAP));
}
static U coroutine(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)call; (void)result;
    U previous = ctx->frame;
    assert(!shiki_rt_enter(ctx, 0));
    const Site params = {.imm = 4};
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &params);
    assert(f && net_handle(f, STREAM, 'T', &f->slots[0]) && net_handle(f, OTHER, 'T', &f->slots[1]));
    int resumed = begun > 0;
    enum Stop at = resumed ? stop : NEVER;
    U status = 0;
    if (at == TRAP) status = fail(counts, 1, entry, &table.rows[entry], "SHK-R011", "trap", 4);
    if (at == BEFORE_SUSPEND) current->cancel = 1;
    if (!status) status = control(ctx, f, TASK_SUSPEND);
    if (at == BEFORE_CALL) current->cancel = 1;
    if (!status) status = host(ctx, f, "Tcp.recv", 0);
    if (!status && at == AFTER_CALL) current->cancel = 1;
    if (!status) status = control(ctx, f, TASK_BLOCKED);
    if (status) cleanup(ctx, f);
    else {
        assert(f->slots[2].word == BLOCKED_STATUS);
        parent->slots[3] = (Slot){.kind = INTEGER, .word = 3};
    }
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    shiki_rt_leave(ctx, previous);
    return status;
}
const Kernel shiki_program_functions[] = {coroutine};

static void timestamp_row(void) {
    Frame f = {0};
    Desc d = {.storage = ROWS, .arity = 1, .kinds = {INTEGER}, .stride = 8,
              .static_depth = 1, .alignment = 8, .name = "Timestamp"};
    Header *times = new_elements(&f, d, 2);
    assert(times);
    times->len = 2;
    int64_t values[] = {13, 1700040000123};
    memcpy(times->fields, values, sizeof values);
    NetCall call = {0};
    net_values(&call, array_item(array_view(times), 1));
    assert(!call.failed && call.n == 1 && call.cells[0].kind == SHIKI_CELL_TIME);
    assert(call.cells[0].number == values[1]);
    free(call.cells);
    Slot a = array_view(times);
    release(&f, &a);
}

int main(void) {
    timestamp_row();
    for (stop = NEVER; stop < STOPS; ++stop) {
        uint64_t wake;
        Task t = {.closure = {.kind = CLOSURE}, .state = {.kind = INTEGER, .word = 2}};
        live = begun = dropped = closed = waited = cleanups = 0;
        assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_PENDING && t.op && live == 1);
        void *op = t.op;
        uint32_t end = task_poll(&t, 7, 0, 0, &wake);
        if (stop == NEVER) {
            // Resumed for nothing, it continues the same operation.
            assert(end == SHIKI_TASK_PENDING && t.op == op && begun == 1 && !cleanups);
            task_abandon(&t);
        } else {
            assert(end == (stop == TRAP ? SHIKI_TASK_FAILED : SHIKI_TASK_CANCELLED));
            assert(cleanups == 1 && !t.op && !t.suspend && !t.blocked);
        }
        assert(!live && dropped == 1 && !t.cancel && !current && !failed);
        assert(t.counts.alloc_count == t.counts.free_count);
        free(t.trap.message);
        printf("stop %d\n", (int)stop);
    }
    return 0;
}
