// The task runtime of ADR 0352 against a scripted provider: when a
// cancellation takes effect, which values a message may hold, and who owns a
// handle. No executor runs, so every order of events is exact.
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_TASKS
#define SHIKI_USER_HOST
#define SHIKI_HOST_PROCESS
#define SHIKI_PARALLEL
#define SHIKI_EMBEDDED_STAGE2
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
#include "../c/host_policy.c"
#include "../c/jobs.c"
#include "../c/host_resources.c"
#include "../c/host_files.c"
#include "../c/host_process.c"
#include "../c/host_ops.c"
#include "../c/parallel.c"
#include "../c/tasks.c"

const U shiki_program_abi_version = SHIKI_RT_ABI_VERSION;
const __typeof__(shiki_program_frames) shiki_program_frames = {
    SHIKI_RT_ABI_VERSION, SHIKI_SLOT_VERSION, 2, 0, {{{0, 0, 0}, 0, 0, 0, 0, 0, 0, 0, 0}, {{0, 0, 0}, 0, 0, 0, 0, 0, 0, 0, 0}}
};
U shiki_program_main(Context *ctx, int64_t *out) { (void)ctx; (void)out; return 0; }

static uint64_t now, released, offered, cost;
static uint32_t reply = SHIKI_HOST_V2_BUSY;
static void *kept; // The message of a waiting sender.
uint32_t shiki_host_v2_check_abi(uint32_t v) { return v != SHIKI_HOST_V2_ABI_VERSION; }
uint32_t shiki_host_v2_close(uint64_t h) { (void)h; return 0; }
uint32_t shiki_host_v2_release(uint64_t h) { released = released * 100 + h; return 0; }
uint32_t shiki_host_v2_executor_open(const ShikiHostV2Callbacks *c, uint32_t n, uint64_t *root) {
    (void)c; (void)n; *root = 1; return 0;
}
uint32_t shiki_host_v2_executor_close(uint64_t r) { (void)r; return 0; }
uint32_t shiki_host_v2_counters(ShikiHostV2Counters *c) { memset(c, 0, sizeof *c); return 0; }
uint64_t shiki_host_v2_now(void) { return now; }
// Only this constructor permits the provider to keep a message (OFFERED).
uint32_t shiki_host_v2_rendezvous_channel_new(int64_t n, uint64_t *out, const char **e) {
    (void)n; (void)e; *out = 41; return 0;
}
uint32_t shiki_host_v2_channel_send(uint64_t t, uint64_t h, const ShikiHostV2Item *item, uint32_t wait, const char **e) {
    (void)t; (void)wait;
    assert(h == 41);
    if (reply == SHIKI_HOST_V2_FAILED) *e = "channel closed";
    // A sender whose message the provider has only asks for the result.
    if (kept) {
        assert(!item && wait);
        return reply;
    }
    if (reply == SHIKI_HOST_V2_OFFERED) {
        kept = item->data;
        return reply;
    }
    ++offered;
    cost = item->cost;
    return SHIKI_HOST_V2_BUSY; // The sender keeps the message.
}
uint32_t shiki_host_v2_atomic_new(int64_t bits, uint64_t *out) { (void)bits; *out = 42; return 0; }
// The rest is linked, never called.
#define UNUSED(name, ...) uint32_t name(__VA_ARGS__) { abort(); }
#pragma GCC diagnostic ignored "-Wunused-parameter"
UNUSED(shiki_host_v2_channel_new, int64_t n, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_task_spawn, uint64_t p, void *d, uint32_t *c)
UNUSED(shiki_host_v2_task_group, uint64_t p, uint32_t k, uint64_t w, uint64_t n, uint64_t g)
UNUSED(shiki_host_v2_task_block, uint64_t t)
UNUSED(shiki_host_v2_task_outcome, uint64_t t, uint64_t *i, const char **e)
UNUSED(shiki_host_v2_task_write, uint64_t t, const uint8_t *d, uint64_t n)
UNUSED(shiki_host_v2_channel_recv, uint64_t t, const uint64_t *h, uint64_t n, int64_t s, uint32_t w, uint64_t *i, ShikiHostV2View *o, const char **e)
UNUSED(shiki_host_v2_channel_state, uint64_t h, uint64_t *n, uint32_t *c)
UNUSED(shiki_host_v2_topic_new, int64_t n, uint32_t w, const ShikiHostV2Item *i, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_topic_send, uint64_t h, const ShikiHostV2Item *i, int64_t *r, const char **e)
UNUSED(shiki_host_v2_topic_subscribe, uint64_t h, uint64_t *o)
UNUSED(shiki_host_v2_watch_read, uint64_t t, uint64_t h, int64_t s, uint32_t w, int64_t *v, ShikiHostV2View *o, const char **e)
UNUSED(shiki_host_v2_receiver_recv, uint64_t t, uint64_t h, uint32_t w, int64_t *l, ShikiHostV2View *o, const char **e)
void shiki_host_v2_item_drop(void *pin) { assert(!pin); }
UNUSED(shiki_host_v2_gate_new, int64_t n, const ShikiHostV2Item *i, uint64_t *o, const char **e)
UNUSED(shiki_host_v2_gate_read, uint64_t h, ShikiHostV2View *o)
UNUSED(shiki_host_v2_gate_write, uint64_t h, const ShikiHostV2Item *i, const char **e)
UNUSED(shiki_host_v2_atomic_load, uint64_t h, int64_t *b)
UNUSED(shiki_host_v2_atomic_store, uint64_t h, int64_t b)
UNUSED(shiki_host_v2_atomic_add, uint64_t h, int64_t d, int64_t *p, const char **e)
UNUSED(shiki_host_v2_atomic_exchange, uint64_t h, int64_t c, int64_t n, uint32_t *o)

typedef struct { int64_t imm; Span span; U dst, n, ids[2]; } Call;
static U perform(Context *ctx, Frame *f, enum TaskOp op, U n) {
    Call site = {op, {0, 0, 0}, 2, n, {0, 1}};
    return shiki_rt_task(ctx, f, (const Site *)&site);
}

// A coroutine that awaits a coroutine that sleeps, each with a cleanup.
static int cleanups, dropped, late;
static U coroutine(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    U previous = ctx->frame, level = ctx->depth, status;
    if (shiki_rt_enter(ctx, level)) { ++dropped; return 1; }
    if (level == 0) {
        status = coroutine(ctx, parent, call, result, counts);
        if (status) ++cleanups;
    } else {
        // Resuming runs compiled edges before the operation is retried.
        status = shiki_rt_poll(ctx);
        dropped += status;
        const Site params = {.imm = 3};
        Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &params);
        assert(f);
        f->slots[0] = (Slot){.kind = INTEGER, .word = 5};
        if (!status) {
            status = perform(ctx, f, TASK_SLEEP, 1);
            if (!status && late) *task_cancel = 1, status = shiki_rt_poll(ctx);
            if (status) ++cleanups;
        }
        if (!status)
            parent->slots[3] = (Slot){.kind = INTEGER, .word = f->slots[2].word == BLOCKED_STATUS ? 3 : 0};
        shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    }
    shiki_rt_leave(ctx, previous);
    return status;
}

// Issue #614. A task that runs a data-parallel section. Its ranges either
// never end on their own or return their input.
static int endless, stopped_ranges;
static U range(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)result; (void)counts;
    // Only the task itself may consume its request, and not before it is back
    // at the operation it waited for.
    assert(!task_cancel || task_resuming);
    while (endless) {
        if (shiki_rt_poll(ctx)) {
            __atomic_add_fetch(&stopped_ranges, 1, __ATOMIC_RELAXED);
            return 1;
        }
    }
    parent->slots[call->dst] = retain(parent, parent->slots[call->ids[0]]);
    return 0;
}
static U section(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)call; (void)result;
    const Site params = {.imm = 3};
    const struct { int64_t imm; Span span; U dst, n, ids[2]; unsigned char moves[4]; }
        site = {ELEMENTWISE, {0, 0, 0}, 2, 2, {0, 1}, {0}};
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &params);
    assert(f && data_load(&data_polling) == 1);
    Header *h = allocate(f, 1024, sizeof(int64_t));
    assert(h);
    h->desc->storage = int_lanes;
    f->slots[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 1024};
    U status = shiki_rt_parallel(ctx, f, (const Site *)&site, range, counts);
    assert(status || (f->slots[2].u.len == 1024 && storage(f->slots[2].owner) == int_lanes));
    assert(!data_load(&data_leased) && task_cancel);
    if (!status) parent->slots[3] = (Slot){.kind = INTEGER};
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    return status;
}
// A synchronous wait may poll a child on this very thread. Force a
// spill in the outer poll and make sure neither segment is aliased.
static U nested(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)call; (void)result;
    if (parent->slots[2].word) {
        const Site wide = {.imm = 8192};
        Frame *spill = shiki_rt_frame(ctx, parent, NULL, counts, &wide);
        assert(spill && spill->chunk != parent->chunk);
        Task child = {.closure = {.kind = CLOSURE, .word = 2}};
        uint64_t wake;
        assert(task_poll(&child, 8, 0, 0, &wake) == SHIKI_TASK_VALUE);
        assert(parent->slots[2].word == 1 && poll_chunks != parent->chunk);
        assert(poll_chunks != spill->chunk);
        shiki_rt_finish(spill, parent, NULL, NULL, UINT32_MAX, 0);
    }
    parent->slots[3] = (Slot){.kind = INTEGER};
    return 0;
}
const Kernel shiki_program_functions[] = {coroutine, section, nested};

static void poll_reuse(void) {
    Counts counts = {0};
    Context ctx = {.user = &counts};
    assert(task_open(&ctx));
    Task t = {.closure = {.kind = CLOSURE, .word = 2}};
    uint64_t wake;
    assert(task_poll(&t, 7, 1, 0, &wake) == SHIKI_TASK_VALUE);
    assert(t.counts.chunk_count == 2); // root and spill
    assert(poll_chunks && !poll_chunks->used && poll_chunks->next && !poll_chunks->next->next);
    for (int i = 0; i < 100; ++i)
        assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_VALUE);
    assert(t.counts.chunk_count == 2 && t.counts.chunk_reuse_count == 100);
    task_finish(NULL);
    assert(!poll_chunks);
    counting = 0;
}

static Task task(void) {
    cleanups = dropped = 0;
    now = 1;
    return (Task){.closure = {.kind = CLOSURE}, .state = {.kind = INTEGER, .word = 2}};
}

static void cancellation(void) {
    uint64_t wake;
    // Before the task started there is nothing to unwind.
    Task t = task();
    t.cancel = 1;
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_CANCELLED);
    assert(!cleanups && dropped == 1);
    // Requested after the executor chose to resume and before the coroutine
    // reached its await: both cleanups run.
    t = task();
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_PENDING && wake == 5000001);
    t.cancel = 1;
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_CANCELLED);
    assert(cleanups == 2 && !dropped && !t.cancel);
    // The same request takes effect when the await has just finished.
    t = task();
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_PENDING);
    now = 6000000;
    late = 1;
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_CANCELLED);
    assert(cleanups == 2 && !dropped);
    late = 0;
    // Without a request the coroutine finishes.
    t = task();
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_PENDING);
    now = 6000000;
    assert(task_poll(&t, 7, 0, 0, &wake) == SHIKI_TASK_VALUE);
    assert(!cleanups && !dropped);
    assert(!task_resuming && !task_cancel && !failed && !current);
}

static void *cancel_soon(void *flag) {
    nanosleep(&(struct timespec){0, 20000000}, NULL);
    __atomic_store_n((U *)flag, 1, __ATOMIC_RELEASE);
    return NULL;
}
// A request stops the ranges on every thread, is consumed once by the task
// and leaves nothing for the next section on the same thread.
static void sections(void) {
    uint64_t wake;
    data_grain = 1;
    data_width();
    data_cpus = data_limit = 4;
    for (int round = 0; round < 6; ++round) {
        Task t = {.closure = {.kind = CLOSURE, .word = 1}, .state = {.kind = INTEGER, .word = 2}};
        endless = round % 2 == 0;
        stopped_ranges = 0;
        pthread_t canceller;
        if (endless) assert(!pthread_create(&canceller, NULL, cancel_soon, &t.cancel));
        uint32_t end = task_poll(&t, 7, 0, 1, &wake);
        if (endless) assert(!pthread_join(canceller, NULL));
        assert(end == (endless ? SHIKI_TASK_CANCELLED : SHIKI_TASK_VALUE));
        assert(endless ? stopped_ranges > 1 : !stopped_ranges);
        assert(!t.cancel && !t.trapped && !t.trap.message);
        assert(!failed && !pending.message && !task_stopped && !task_cancel && !current);
        assert(!data_polling && !data_leased);
    }
    data_grain = data_limit = 0;
}

// A resumed task may run a section on the way back to its operation. The
// request stays pending there and must still reach the task afterwards.
static void resumed_section(void) {
    data_grain = 1;
    data_width();
    data_cpus = data_limit = 4;
    endless = 0;
    for (U early = 0; early < 2; ++early) {
        U request = early;
        Context ctx = {0};
        Counts c = {0};
        const Site params = {.imm = 4};
        Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &c, &params);
        assert(f);
        data_polling = 1; // as in task_poll
        task_cancel = &request;
        task_resuming = 1;
        for (size_t round = 1; round <= 2; ++round) {
            assert(!section(&ctx, f, NULL, NULL, &c));
            assert(c.worker_count == 2 * round); // The caller and a helper.
            assert(task_cancel == &request && task_resuming && request == early);
        }
        task_resuming = 0;
        request = 1;
        assert(shiki_rt_poll(&ctx) && !request && task_stopped && failed);
        free(pending.message);
        pending = (Pending){0};
        failed = task_stopped = 0;
        task_cancel = NULL;
        data_polling = 0;
        shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
        assert(c.alloc_count == c.free_count && !data_leased);
    }
    data_grain = data_limit = 0;
}

static Slot record(Frame *f, const char *name, Slot field) {
    Header *h = allocate(f, 1, sizeof(Slot));
    assert(h);
    h->desc->name = name;
    h->len = h->depth = 1;
    h->fields[0] = field;
    return (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1};
}

static void refuse(Context *ctx, Frame *f, Slot message, const char *text) {
    f->slots[1] = message;
    offered = 0;
    assert(!perform(ctx, f, CHANNEL_TRY_SEND, 2));
    assert(f->slots[2].word == (text ? FAILED_STATUS : 0) && offered == !text);
    if (text) {
        assert(!perform(ctx, f, TASK_ERROR, 0));
        assert(f->slots[2].u.len == strlen(text) && !memcmp(f->slots[2].ptr, text, strlen(text)));
        release(f, &f->slots[2]);
    }
    release(f, &f->slots[1]);
}

static void messages(void) {
    Counts c = {0};
    Context ctx = {.user = &c};
    const Site params = {.imm = 3};
    Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &c, &params);
    assert(f && sizeof(Header) == 40);
    f->slots[0] = (Slot){.kind = INTEGER, .word = 1};
    assert(!perform(&ctx, f, CHANNEL_NEW, 1));
    assert(!perform(&ctx, f, TASK_HANDLE, 0));
    f->slots[0] = take(&f->slots[2]);
    assert(handle_of(f->slots[0]) == 41);
    const char *text = "value cannot be transferred";
    const Slot integer = {.kind = INTEGER, .word = 9};
    // Fill the pool, spill, and drop out of order. Never recycle an
    // accepted scalar before the provider drops its last pin.
    void *pins[SCALAR_SLOTS + 1];
    const U kinds[] = {INTEGER, BOOLEAN, FLOAT64, CHARACTER, FLOAT32, UNIT};
    for (size_t i = 0; i <= SCALAR_SLOTS; ++i) {
        Message m;
        Slot v = {.kind = kinds[i % 6], .word = (int64_t)i};
        assert(message_make(f, v, &m) && !m.error);
        assert(m.item.cost == 8 && !m.item.edge_count && !m.edges);
        pins[i] = m.item.data;
        message_done(f, &m, 1);
    }
    assert(!scalar_box());
    for (size_t i = SCALAR_SLOTS + 1; i--;) {
        assert(((Slot *)pins[i])->word == (int64_t)i);
        task_release(pins[i]);
    }
    refuse(&ctx, f, integer, NULL);
    assert(cost == 8 && scalar_free == pins[0]);
    refuse(&ctx, f, (Slot){.kind = TEXT, .ptr = "abc", .u.len = 3}, NULL);
    assert(cost == 3);
    refuse(&ctx, f, (Slot){.kind = CLOSURE}, text);
    // A closure keeps what it captures alive, here the channel itself.
    Slot env = record(f, NULL, retain(f, f->slots[0]));
    env.kind = ENV;
    Slot closure = env;
    closure.kind = CLOSURE;
    refuse(&ctx, f, closure, text);
    env = record(f, NULL, retain(f, f->slots[0]));
    env.kind = CLOSURE;
    refuse(&ctx, f, record(f, "Box\0f\0", env), text);
    refuse(&ctx, f, record(f, "$Cell", integer), text);
    refuse(&ctx, f, record(f, "Box\0c\0", record(f, "$Cell", integer)), text);
    // Data, handles and host resources stay transferable.
    refuse(&ctx, f, record(f, "Box\0n\0", integer), NULL);
    assert(cost == 9);
    Slot buffer;
    assert(!host_open(f, BYTE_BUFFER, -1, &buffer, NULL));
    refuse(&ctx, f, buffer, NULL);
    assert(cost == 8 && resources.opened == 1 && resources.dropped == 1);
    refuse(&ctx, f, record(f, "Box\0c\0", retain(f, f->slots[0])), NULL);
    assert(!released);
    release(f, &f->slots[0]);
    assert(released == 41);
    // The header of an atomic also records the type of its value.
    f->slots[0] = (Slot){.kind = BOOLEAN, .word = 1};
    assert(!perform(&ctx, f, ATOMIC_NEW, 1));
    assert(!perform(&ctx, f, TASK_HANDLE, 0));
    // A handle is a separate payload of no logical field, so its word is
    // never read as a child value.
    Header *atomic = f->slots[2].owner;
    assert(atomic->layout == PAYLOAD_SEPARATE && !atomic->len && !f->slots[2].u.len);
    assert(handle_of(f->slots[2]) == 42 && f->slots[2].owner->fields[0].kind == BOOLEAN);
    release(f, &f->slots[2]);
    assert(released == 4142);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    assert(c.alloc_count == c.free_count);
    task_finish(NULL);
}

// At capacity 0 the provider owns the message while its sender waits. Each
// message is released once, however the wait ends.
static void rendezvous(void) {
    Counts c = {0};
    Context ctx = {.user = &c};
    const Site params = {.imm = 3};
    Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &c, &params);
    assert(f);
    f->slots[0] = (Slot){.kind = INTEGER, .word = 0};
    assert(!perform(&ctx, f, CHANNEL_NEW, 1));
    assert(!perform(&ctx, f, TASK_HANDLE, 0));
    f->slots[0] = take(&f->slots[2]);
    for (int round = 0; round < 3; ++round) {
        f->slots[1] = record(f, "Box\0n\0", (Slot){.kind = INTEGER, .word = round});
        Header *box = f->slots[1].owner;
        reply = SHIKI_HOST_V2_OFFERED;
        for (int wait = 0; wait < 2; ++wait) {
            assert(!perform(&ctx, f, CHANNEL_SEND, 2));
            assert(f->slots[2].word == BLOCKED_STATUS && current->offered && kept);
            assert(((Slot *)kept)->owner == box);
        }
        if (round == 2) task_abandon(current); // A cancellation.
        else {
            reply = round ? SHIKI_HOST_V2_FAILED : SHIKI_HOST_V2_OK;
            assert(!perform(&ctx, f, CHANNEL_SEND, 2));
            assert(f->slots[2].word == (round ? FAILED_STATUS : 1));
        }
        assert(!current->offered);
        task_release(kept);
        kept = NULL;
        release(f, &f->slots[1]);
    }
    reply = SHIKI_HOST_V2_BUSY;
    release(f, &f->slots[0]);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    merge_counts(&c, &residual);
    residual = (Counts){0};
    assert(c.alloc_count == c.free_count);
    released = 0;
    task_finish(NULL);
}

static void sleep_limits(void) {
    assert(!sleep_error(0) && !sleep_error(10000));
    assert(!strcmp(sleep_error(-1), "negative duration"));
    assert(!strcmp(sleep_error(10001), "duration exceeds 10 seconds; raise timeout_ms in the policy"));
    char policy[] = "{\"timeout_ms\": 12500}", *p = policy;
    assert(policy_document(&p, &grants) && grants.timeout_ms == 12500);
    assert(!sleep_error(12500));
    assert(!strcmp(sleep_error(12501), "duration exceeds 12500 ms; raise timeout_ms in the policy"));
    grants.timeout_ms = 5; // Shortens other waits only.
    assert(!sleep_error(10000) && sleep_error(10001));
}

// Several tasks use the host at the same time: buffers of their own, one
// line cursor, one cell and failures that each name their own operation.
enum { SHARERS = 4, LINES = 2000 };
static Slot lines, cell;
static int taken;
static Slot host(Context *ctx, Frame *f, const char *name, U n) {
    Site *site = calloc(1, sizeof(Site) + n * sizeof(U) + strlen(name) + 1);
    assert(site);
    site->n = n;
    site->dst = 3;
    for (U i = 0; i < n; ++i) site->ids[i] = i;
    strcpy((char *)(site->ids + n), name);
    release(f, &f->slots[3]);
    assert(!shiki_rt_perform(ctx, f, site));
    free(site);
    return f->slots[3];
}
static void *share(void *arg) {
    Counts c = {0};
    Context ctx = {.user = &c};
    const Site params = {.imm = 4};
    Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &c, &params);
    assert(f);
    const struct { int64_t imm; Span span; U dst, n, ids[2]; } site = {0, {0, 0, 0}, 3, 2, {0, 1}};
    for (int more = 1, i = 0; more; ++i) {
        Slot made = host(&ctx, f, "Io.buffer", 0);
        assert(!made.word);
        f->slots[0] = retain(f, project(made, 0));
        assert(host_bytes(f, &f->slots[1], TEXT, "abc", 3));
        assert(!host(&ctx, f, "Io.write", 2).word);
        Slot all = project(host(&ctx, f, "Io.contents", 1), 0);
        assert(all.u.len == 3 && !memcmp(all.ptr, "abc", 3));
        release(f, &f->slots[0]);
        f->slots[0] = retain(f, f->slots[1]);
        Slot denied = host(&ctx, f, i & 1 ? "Env.get" : "Fs.exists", 1);
        const char *text = i & 1 ? "permission denied: Env.get" : "permission denied: Fs.exists";
        assert(denied.word == 1 && project(denied, 0).u.len == strlen(text));
        assert(!memcmp(project(denied, 0).ptr, text, strlen(text)) && !host_message);
        release(f, &f->slots[0]);
        f->slots[0] = retain(f, cell);
        release(f, &f->slots[3]);
        assert(!shiki_rt_value(&ctx, f, (const Site *)&site, 257));
        release(f, &f->slots[1]);
        assert(!shiki_rt_value(&ctx, f, (const Site *)&site, 256));
        assert(f->slots[3].u.len == 3);
        release(f, &f->slots[0]);
        f->slots[0] = retain(f, lines);
        Slot line = project(host(&ctx, f, "Fs.next", 1), 0);
        more = line.owner != NULL;
        if (more) __atomic_add_fetch(&taken, 1, __ATOMIC_RELAXED);
        assert(!more || project(line, 0).u.len == 4);
        release(f, &f->slots[0]);
    }
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    *(Counts *)arg = c;
    return NULL;
}
static void sharing(void) {
    Counts total = {0}, part[SHARERS];
    Context ctx = {.user = &total};
    const Site params = {.imm = 1};
    Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &total, &params);
    FILE *file = tmpfile();
    assert(f && file);
    for (int i = 0; i < LINES; ++i) fputs("line\n", file);
    fflush(file);
    rewind(file);
    int fd = dup(fileno(file));
    fclose(file);
    assert(!host_open(f, FILE_LINES, fd, &lines, NULL));
    Slot text;
    assert(host_bytes(f, &text, TEXT, "xyz", 3));
    cell = record(f, "$Cell", text);
    pthread_t threads[SHARERS];
    start_workers();
    for (int i = 0; i < SHARERS; ++i) assert(!pthread_create(&threads[i], NULL, share, &part[i]));
    for (int i = 0; i < SHARERS; ++i) {
        assert(!pthread_join(threads[i], NULL));
        merge_counts(&total, &part[i]);
    }
    assert(taken == LINES);
    release(f, &lines);
    release(f, &cell);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    assert(total.alloc_count == total.free_count && resources.opened == resources.dropped);
    // Child processes that overlap restore the action once.
    struct sigaction act;
    host_pipes(1);
    host_pipes(1);
    host_pipes(-1);
    assert(!sigaction(SIGPIPE, NULL, &act) && act.sa_handler == SIG_IGN);
    host_pipes(-1);
    assert(!sigaction(SIGPIPE, NULL, &act) && act.sa_handler == SIG_DFL);
}

int main(void) {
    assert(host_start(0, NULL));
    // A task can use the byte kernel only while no poll would interrupt it.
    Context packing = {.depth = DEPTH - 1};
    U request = 0;
    task_cancel = &request;
    assert(seq_can_pack(&packing));
    request = 1;
    assert(!seq_can_pack(&packing) && request == 1);
    task_cancel = NULL;
    timeout_ms = 1;
    assert(!seq_can_pack(&packing));
    timeout_ms = 0;
    packing.depth = DEPTH;
    assert(!seq_can_pack(&packing));
    poll_reuse();
    cancellation();
    sections();
    resumed_section();
    messages();
    rendezvous();
    sharing();
    sleep_limits();
    host_finish();
    return 0;
}
