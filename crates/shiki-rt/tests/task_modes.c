// Issue #1239. When a program with tasks is alone: fast entry limits, plain
// reference counts and unlocked Cells, in the root and in the body of an async
// main. A small executor with real threads stands in for the provider. It
// keeps the order of exec.rs that matters here: a thread ends the last task,
// resumes the parent, and only then drops what that task has withdrawn. And a
// timer drops the message of a task that still runs.
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_TASKS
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
#include "../c/parallel.c"
#include "../c/tasks.c"

const U shiki_program_abi_version = SHIKI_RT_ABI_VERSION;
const __typeof__(shiki_program_frames) shiki_program_frames = {
    SHIKI_RT_ABI_VERSION, SHIKI_SLOT_VERSION, 2, 0, {{{0, 0, 0}, 0, 0, 0, 0, 0, 0, 0, 0}, {{0, 0, 0}, 0, 0, 0, 0, 0, 0, 0, 0}}
};
U shiki_program_main(Context *ctx, int64_t *out) { (void)ctx; (void)out; return 0; }

// ---- the executor --------------------------------------------------------

enum { THREADS = 5, WIDTH = 64, NODES = 256 };
typedef struct {
    void *data;
    U *cancel;
    uint64_t parent, child[WIDTH];
    size_t index, live, count;
    int started, blocked;
} Node;
static Node nodes[NODES]; // by id, 1 is the root
static pthread_mutex_t state = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t wake = PTHREAD_COND_INITIALIZER, told = PTHREAD_COND_INITIALIZER;
static ShikiHostV2Callbacks calls;
static uint64_t queue[NODES];
static size_t queued;
static pthread_t pool[THREADS];
static int closing;
static void *withdrawn; // by the last task of a group
static int hold_back;   // keep it until told

static void start_group(Node *n) {
    n->live = n->count;
    for (size_t i = 0; i < n->count; ++i) queue[queued++] = n->child[i];
    pthread_cond_broadcast(&wake);
}
static void *executor(void *arg) {
    (void)arg;
    pthread_mutex_lock(&state);
    for (;;) {
        while (!queued && !closing) pthread_cond_wait(&wake, &state);
        if (!queued) break;
        uint64_t id = queue[--queued];
        Node *n = &nodes[id];
        int64_t mode = n->started ? SHIKI_TASK_RESUME : (int64_t)n->index;
        n->started = 1;
        pthread_mutex_unlock(&state);
        uint64_t at;
        uint32_t end = calls.poll(n->data, id, mode, 1, &at);
        pthread_mutex_lock(&state);
        if (end == SHIKI_TASK_PENDING) {
            if (n->count && !n->live) start_group(n);
            else {
                queue[queued++] = id;
                pthread_cond_broadcast(&wake);
            }
            continue;
        }
        assert(end == SHIKI_TASK_VALUE || end == SHIKI_TASK_CANCELLED);
        Node *p = &nodes[n->parent];
        if (--p->live) continue;
        void *late = withdrawn;
        withdrawn = NULL;
        if (!p->blocked) queue[queued++] = n->parent;
        pthread_cond_broadcast(&wake);
        if (!late) continue;
        // The parent runs from here on.
        while (hold_back) pthread_cond_wait(&told, &state);
        pthread_mutex_unlock(&state);
        calls.release(late);
        pthread_mutex_lock(&state);
    }
    pthread_mutex_unlock(&state);
    return NULL;
}
uint32_t shiki_host_v2_check_abi(uint32_t v) { return v != SHIKI_HOST_V2_ABI_VERSION; }
uint32_t shiki_host_v2_executor_open(const ShikiHostV2Callbacks *c, uint32_t n, uint64_t *root) {
    (void)n;
    calls = *c;
    *root = 1;
    closing = 0;
    for (int i = 0; i < THREADS; ++i) assert(!pthread_create(&pool[i], NULL, executor, NULL));
    return 0;
}
uint32_t shiki_host_v2_executor_close(uint64_t r) {
    (void)r;
    pthread_mutex_lock(&state);
    closing = 1;
    pthread_cond_broadcast(&wake);
    pthread_mutex_unlock(&state);
    for (int i = 0; i < THREADS; ++i) assert(!pthread_join(pool[i], NULL));
    return 0;
}
uint32_t shiki_host_v2_counters(ShikiHostV2Counters *c) { (void)c; return 1; }
uint32_t shiki_host_v2_task_spawn(uint64_t parent, void *data, uint32_t *cancel) {
    pthread_mutex_lock(&state);
    uint64_t id = 2;
    while (nodes[id].data) assert(++id < NODES);
    Node *p = &nodes[parent];
    assert(p->count < WIDTH);
    nodes[id] = (Node){.data = data, .cancel = cancel, .parent = parent, .index = p->count};
    p->child[p->count++] = id;
    pthread_mutex_unlock(&state);
    return 0;
}
uint32_t shiki_host_v2_task_group(uint64_t p, uint32_t k, uint64_t w, uint64_t n, uint64_t g) {
    (void)p; (void)k; (void)w; (void)n; (void)g;
    return 0;
}
uint32_t shiki_host_v2_task_block(uint64_t id) {
    Node *n = &nodes[id];
    assert(workers_started());
    pthread_mutex_lock(&state);
    n->blocked = 1;
    start_group(n);
    while (n->live) pthread_cond_wait(&wake, &state);
    n->blocked = 0;
    pthread_mutex_unlock(&state);
    return 0;
}
uint32_t shiki_host_v2_task_outcome(uint64_t id, uint64_t *index, const char **error) {
    (void)error;
    pthread_mutex_lock(&state);
    for (size_t i = 0; i < nodes[id].count; ++i) nodes[nodes[id].child[i]].data = NULL;
    nodes[id].count = 0;
    pthread_mutex_unlock(&state);
    *index = 0;
    return 0;
}
// A message of the test, as if its sender had been cancelled.
static void withdraw(void *data) {
    pthread_mutex_lock(&state);
    assert(!withdrawn);
    withdrawn = data;
    pthread_mutex_unlock(&state);
}
static void tell(void) {
    pthread_mutex_lock(&state);
    hold_back = 0;
    pthread_cond_broadcast(&told);
    pthread_mutex_unlock(&state);
}
uint64_t shiki_host_v2_now(void) { return 1; }
uint32_t shiki_host_v2_release(uint64_t h) { (void)h; return 0; }
void shiki_host_v2_item_drop(void *pin) { assert(!pin); }
// The rest is linked, never called.
#define UNUSED(name, ...) uint32_t name(__VA_ARGS__) { abort(); }
#pragma GCC diagnostic ignored "-Wunused-parameter"
UNUSED(shiki_host_v2_close, uint64_t h)
UNUSED(shiki_host_v2_task_write, uint64_t t, const uint8_t *d, uint64_t n)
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

// ---- the program ---------------------------------------------------------

static U perform(Context *ctx, Frame *f, enum TaskOp op, U n) {
    struct { int64_t imm; Span span; U dst, n, ids[2]; } site = {op, {0, 0, 0}, 2, n, {0, 1}};
    return shiki_rt_task(ctx, f, (const Site *)&site);
}
// What compiled code does at a call: Slots::enter_frame and leave_frame.
static int fast;
static U enter(Context *ctx, U id) {
    if (ctx->depth && ctx->depth < ctx->limit) {
        __atomic_add_fetch(&fast, 1, __ATOMIC_RELAXED);
        ctx->callers[ctx->depth - 1] = ctx->frame;
        ++ctx->depth;
        ctx->frame = id;
        return 0;
    }
    return shiki_rt_enter(ctx, id);
}
static void leave(Context *ctx, U previous) {
    if (ctx->limit) { --ctx->depth; ctx->frame = previous; }
    else shiki_rt_leave(ctx, previous);
}

static Slot shared, cell; // of the root, captured by every task
static int nests, ranges;

static void churn(Frame *f, int rounds) {
    for (int i = 0; i < rounds; ++i) {
        f->slots[0] = retain(f, shared);
        Header *h = allocate(f, 2, sizeof(Slot));
        assert(h);
        h->len = 2;
        h->fields[0] = retain(f, shared);
        h->fields[1] = retain(f, cell);
        f->slots[1] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 2};
        assert(unique(h) && !unique(shared.owner));
        release(f, &f->slots[1]);
        release(f, &f->slots[0]);
    }
}
static void cell_rounds(Context *ctx, Frame *f, int rounds) {
    const struct { int64_t imm; Span span; U dst, n, ids[2]; } site = {0, {0, 0, 0}, 3, 2, {0, 1}};
    for (int i = 0; i < rounds; ++i) {
        f->slots[0] = retain(f, cell);
        assert(!shiki_rt_value(ctx, f, (const Site *)&site, 256));
        f->slots[1] = f->slots[3];
        f->slots[3] = (Slot){0};
        assert(!shiki_rt_value(ctx, f, (const Site *)&site, 257));
        release(f, &f->slots[1]);
        release(f, &f->slots[0]);
    }
}
static U range(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)result; (void)counts;
    assert(workers_started() && (!ctx->limit || ctx->callers == callers));
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &(Site){.imm = 4});
    churn(f, 5);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    __atomic_add_fetch(&ranges, 1, __ATOMIC_RELAXED);
    parent->slots[call->dst] = retain(parent, parent->slots[call->ids[0]]);
    return 0;
}
static void section(Context *ctx, Counts *counts) {
    const struct { int64_t imm; Span span; U dst, n, ids[2]; unsigned char moves[4]; }
        site = {ELEMENTWISE, {0, 0, 0}, 2, 2, {0, 1}, {0}};
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &(Site){.imm = 3});
    Header *h = allocate(f, 1024, sizeof(int64_t));
    assert(h);
    h->desc->storage = int_lanes;
    f->slots[0] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = 1024};
    assert(!shiki_rt_parallel(ctx, f, (const Site *)&site, range, counts));
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
}
static void spawn(Context *ctx, Frame *f, int n, int64_t kernel) {
    f->slots[0] = (Slot){.kind = CLOSURE, .word = kernel};
    f->slots[1] = (Slot){.kind = INTEGER, .word = 2};
    for (int i = 0; i < n; ++i) assert(!perform(ctx, f, TASK_SPAWN, 2));
    f->slots[0] = f->slots[1] = (Slot){.kind = INTEGER};
}
static void run(Context *ctx, Frame *f) {
    f->slots[0] = f->slots[1] = (Slot){.kind = INTEGER};
    assert(!perform(ctx, f, TASK_RUN, 2));
    assert(f->slots[2].word == 0);
}
// The value of a poll: a variant 0 with one value.
static void answer(Frame *f) {
    Header *h = allocate(f, 1, sizeof(Slot));
    assert(h);
    h->len = h->depth = 1;
    h->fields[0] = retain(f, shared);
    f->slots[3] = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 1};
}
// A task with siblings has no limit, and neither have the tasks below it.
static U work(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)call; (void)result;
    U previous = ctx->frame;
    assert(workers_started() && task_cancel && !ctx->limit);
    assert(!enter(ctx, 1) && !ctx->limit);
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &(Site){.imm = 4});
    assert(f);
    churn(f, 40);
    cell_rounds(ctx, f, 40);
    // The end of a task is no reason for anybody else to leave this mode.
    if (parent->slots[2].word == 0 && nests) {
        nests = 0;
        spawn(ctx, f, 2, 0);
        run(ctx, f);
        assert(workers_started());
        assert(!perform(ctx, f, TASK_RESULTS, 0));
        release(f, &f->slots[2]);
    }
    if (parent->slots[2].word == 1) section(ctx, counts);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    leave(ctx, previous);
    answer(parent);
    return 0;
}
static U async_main(Context *, Frame *, const Site *, int64_t *, Counts *);
static U scoped(Context *, Frame *, const Site *, int64_t *, Counts *);
const Kernel shiki_program_functions[] = {work, async_main, scoped};

// Alone: a count is a plain word, which only this thread reads and writes.
static void alone(Context *ctx, Frame *f, int rounds) {
    assert(!workers_started() && current->mode == TASK_ALONE && ctx->limit == DEPTH);
    size_t strong = shared.owner->strong;
    int before = fast;
    U frame = ctx->frame;
    for (int i = 0; i < 10; ++i) assert(!enter(ctx, 1));
    assert(fast == before + 10 && ctx->callers == callers && callers[ctx->depth - 2] == 1);
    churn(f, rounds);
    cell_rounds(ctx, f, rounds);
    for (int i = 9; i >= 0; --i) leave(ctx, i ? 1 : frame);
    assert(shared.owner->strong == strong && !workers_started());
}

static void message(Frame *f, Slot value, Message *m) {
    assert(message_make(f, value, m) && !m->error);
    free(m->edges);
}

static void bursts(Context *ctx, Frame *f) {
    int seen = 0;
    for (int round = 0; round < 60; ++round) {
        alone(ctx, f, 50);
        nests = round % 4 == 1;
        spawn(ctx, f, 2 + round % 8, 0);
        assert(!workers_started()); // Nobody runs them yet.
        run(ctx, f);
        assert(!perform(ctx, f, TASK_RESULTS, 0));
        // The results of the workers are this thread's now.
        Slot all = take(&f->slots[2]);
        assert(all.u.len == (size_t)(2 + round % 8) && unique(all.owner));
        for (size_t i = 0; i < all.u.len; ++i) assert(all.owner->fields[i].owner == shared.owner);
        release(f, &all);
        alone(ctx, f, 50);
        // A section of the root itself.
        int before = ranges;
        section(ctx, f->counts);
        seen += ranges - before > 1;
        alone(ctx, f, 5);
    }
    assert(seen && ranges);
}

// A thread of the executor still has to drop a message when the root goes on.
static void late_release(Context *ctx, Frame *f) {
    for (int round = 0; round < 40; ++round) {
        Message m;
        message(f, shared, &m);
        assert(boxes == 1 && workers_started());
        hold_back = 1;
        withdraw(m.item.data);
        spawn(ctx, f, 2, 0);
        run(ctx, f);
        // The other thread is about to use the counts of `shared`.
        assert(workers_started() && current->mode == TASK_SHARED);
        if (round % 3 == 1) tell();
        if (round % 3) {
            churn(f, 200);
            cell_rounds(ctx, f, 200);
            assert(workers_started());
        }
        if (round % 3 == 2) {
            // A section in between neither ends nor shortens this.
            section(ctx, f->counts);
            assert(workers_started());
        }
        // In every third round no atomic access to `shared` by this thread
        // orders it after the other one: only the counter of boxes does.
        if (round % 3 != 1) tell();
        while (data_load(&boxes)) {}
        assert(workers_started()); // Only this task itself goes back.
        assert(!perform(ctx, f, TASK_RESULTS, 0));
        release(f, &f->slots[2]);
        alone(ctx, f, 20);
    }
}

// The root itself drops the last message that had outlived a group.
static void own_release(Context *ctx, Frame *f) {
    Message m[2];
    for (int i = 0; i < 2; ++i) message(f, i ? cell.owner->fields[0] : shared, &m[i]);
    spawn(ctx, f, 2, 0);
    run(ctx, f);
    assert(!perform(ctx, f, TASK_RESULTS, 0));
    release(f, &f->slots[2]);
    assert(boxes == 2 && workers_started());
    calls.release(m[0].item.data);
    assert(boxes == 1 && workers_started());
    message_done(f, &(Message){.item = {.data = m[1].item.data}}, 0);
    assert(!boxes);
    alone(ctx, f, 5);
    // Scalars own nothing, so no thread can do any harm with them.
    message(f, (Slot){.kind = INTEGER, .word = 7}, &m[0]);
    assert(!boxes);
    alone(ctx, f, 5);
    message_done(f, &(Message){.item = {.data = m[0].item.data}}, 0);
    assert(!workers_started());
}

// The body of an async main: the only child of the root, polled on any thread
// of the executor. Each await ends one poll and starts the children.
enum { ROUNDS = 60 };
static int phase, cancelled_scopes;
static void await(Frame *parent) { parent->slots[3] = (Slot){.kind = INTEGER, .word = 2}; }
static U async_main(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)call; (void)result;
    U previous = ctx->frame;
    assert(ctx->limit == DEPTH && !workers_started());
    assert(!enter(ctx, 1));
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &(Site){.imm = 4});
    assert(f);
    alone(ctx, f, 20);
    int kind = phase / 2 % 3, more = phase < 2 * ROUNDS;
    if (!more) {
        // What the root does in one call works here as well.
        bursts(ctx, f);
        late_release(ctx, f);
        own_release(ctx, f);
        answer(parent);
    } else if (phase % 2 == 0) {
        // Task.all with siblings, a sole child, and a sole child in a scope.
        spawn(ctx, f, kind ? 1 : 2 + phase % 7, kind ? 2 : 0);
        f->slots[0].word = kind == 2 ? SHIKI_GROUP_TIMEOUT : SHIKI_GROUP_ALL;
        f->slots[1].word = kind == 2 ? 5 : 0;
        assert(!perform(ctx, f, TASK_WAIT, 2) && f->slots[2].word == BLOCKED_STATUS);
        alone(ctx, f, 20); // They start when this poll ends.
        await(parent);
    } else {
        assert(!perform(ctx, f, TASK_WAIT, 2) && !f->slots[2].word);
        if (kind != 2) {
            assert(!perform(ctx, f, TASK_RESULTS, 0));
            release(f, &f->slots[2]);
        }
        alone(ctx, f, 20);
        await(parent);
    }
    ++phase;
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    leave(ctx, previous);
    return 0;
}
// The timer of the executor cancels a running task and drops its offer.
static void *timer(void *data) {
    calls.release(data);
    __atomic_store_n(nodes[1].cancel, 1, __ATOMIC_RELEASE);
    return NULL;
}
// A sole child may be alone. Only without a scope around it has it a limit.
static U scoped(Context *ctx, Frame *parent, const Site *call, int64_t *result, Counts *counts) {
    (void)call; (void)result;
    int limited = current->parent->kind != SHIKI_GROUP_ALL;
    U previous = ctx->frame, status = 0;
    assert(!workers_started() && ctx->limit == (limited ? 0 : DEPTH));
    assert(!enter(ctx, 1) && ctx->limit == (limited ? 0 : DEPTH));
    Frame *f = shiki_rt_frame(ctx, NULL, NULL, counts, &(Site){.imm = 4});
    assert(f);
    churn(f, 20);
    cell_rounds(ctx, f, 20);
    if (limited) {
        Message m;
        message(f, shared, &m);
        assert(workers_started());
        nodes[1].cancel = &current->cancel;
        pthread_t thread;
        assert(!pthread_create(&thread, NULL, timer, m.item.data));
        while (!status) {
            churn(f, 5);
            cell_rounds(ctx, f, 5);
            status = shiki_rt_poll(ctx);
        }
        assert(!pthread_join(thread, NULL) && task_stopped);
        churn(f, 5); // a cleanup
        ++cancelled_scopes;
    } else answer(parent);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    leave(ctx, previous);
    return status;
}

static void no_limit(void) {
    U request = 0;
    Context ctx = {0};
    // A time limit, a request of a section and a task each need every poll.
    timeout_ms = 1000000;
    assert(!shiki_rt_enter(&ctx, 0) && !ctx.limit);
    shiki_rt_leave(&ctx, 0);
    timeout_ms = 0;
    ctx.cancel = &request;
    assert(!shiki_rt_enter(&ctx, 0) && !ctx.limit);
    shiki_rt_leave(&ctx, 0);
    ctx.cancel = NULL;
    task_cancel = &request;
    assert(!shiki_rt_enter(&ctx, 0) && !ctx.limit);
    shiki_rt_leave(&ctx, 0);
    task_cancel = NULL;
    assert(!shiki_rt_enter(&ctx, 0) && ctx.limit == DEPTH);
    // The limit itself goes through the runtime, which reports it.
    while (ctx.depth < DEPTH) assert(!enter(&ctx, 1));
    assert(enter(&ctx, 1) && failed && pending.count == DEPTH + 1);
    assert(!strcmp(pending.code, "SHK-R005") && pending.frames[0] == 1 && pending.frames[LIMIT - 1] == 1);
    free(pending.message);
    pending = (Pending){0};
    failed = 0;
    while (ctx.depth > 1) leave(&ctx, 1);
    shiki_rt_leave(&ctx, 0);
    assert(!ctx.depth && !ctx.limit);
}

int main(void) {
    no_limit();
    Counts c = {0};
    Context ctx = {.user = &c};
    assert(!shiki_rt_enter(&ctx, 0) && ctx.limit == DEPTH);
    data_grain = 1; // Split at once.
    data_width();
    data_cpus = data_limit = 8;
    Frame *f = shiki_rt_frame(&ctx, NULL, NULL, &c, &(Site){.imm = 4});
    assert(f);
    Header *h = allocate(f, 4, 1);
    memcpy(h->fields, "text", 4);
    shared = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = 4};
    h = allocate(f, 1, sizeof(Slot));
    h->desc->name = "$Cell";
    h->len = h->depth = 1;
    h->fields[0] = retain(f, shared);
    cell = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1};
    assert(task_open(&ctx) && !workers_started());
    bursts(&ctx, f);
    late_release(&ctx, f);
    own_release(&ctx, f);
    spawn(&ctx, f, 1, 1);
    run(&ctx, f);
    assert(phase == 2 * ROUNDS + 1 && cancelled_scopes == ROUNDS / 3);
    assert(!perform(&ctx, f, TASK_RESULTS, 0));
    release(f, &f->slots[2]);
    alone(&ctx, f, 20);
    assert(ctx.limit == DEPTH);
    release(f, &cell);
    assert(unique(shared.owner));
    release(f, &shared);
    shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
    shiki_rt_leave(&ctx, 0);
    task_finish(&c);
    assert(!workers_started() && !boxes && !data_polling && !data_leased);
    assert(c.alloc_count == c.free_count && c.release_count == c.retain_count + c.alloc_count);
    puts("task modes ok");
    return 0;
}
