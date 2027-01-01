// ADR 0352. Only objects that start tasks or use a synchronization
// primitive import shiki_rt_task, and only those link the host provider
// archive. This file is the whole boundary between them: it turns Slots into
// opaque pointers and provider results into Slots.
//
// An operation returns a status word. A blocked one returns -2: the task is
// registered with the provider, so the coroutine suspends and performs the
// same operation again when it resumes. -1 is an error whose text Task.error
// returns. Compiled code builds every Option, Result and tuple itself.
#ifdef SHIKI_TASKS
extern const Kernel shiki_program_functions[];

enum { FAILED_STATUS = -1, BLOCKED_STATUS = -2 };
// `lower.BATCH`: a full batch of `Task.all`, whose results are kept.
enum { BATCH_GROUP = 3 };
// The order of native_codegen::TASK_HOST.
enum TaskOp {
    TASK_SPAWN, TASK_EACH, TASK_WAIT, TASK_RUN, TASK_GUARD, TASK_TAKE,
    TASK_RESULTS, TASK_PAYLOAD, TASK_HANDLE, TASK_ERROR, TASK_NUMBER,
    TASK_SLEEP,
    CHANNEL_NEW, CHANNEL_SEND, CHANNEL_TRY_SEND, CHANNEL_RECV,
    CHANNEL_TRY_RECV, CHANNEL_SELECT, CHANNEL_LEN, CHANNEL_IS_CLOSED,
    CHANNEL_CLOSE,
    WATCH_NEW, WATCH_GET, WATCH_VERSION, WATCH_SEND, WATCH_CHANGED,
    WATCH_CLOSE, WATCH_IS_CLOSED,
    BROADCAST_NEW, BROADCAST_SUBSCRIBE, BROADCAST_SEND, BROADCAST_CLOSE,
    BROADCAST_RECV, BROADCAST_TRY_RECV,
    MUTEX_NEW, MUTEX_READ, MUTEX_WRITE, SEMAPHORE_NEW,
    ATOMIC_NEW, ATOMIC_LOAD, ATOMIC_STORE, ATOMIC_ADD, ATOMIC_EXCHANGE,
    TASK_SUSPEND, TASK_BLOCKED, TASK_UNTIL,
    WIT_CALL, WIT_PUT, WIT_PUT_F32, WIT_COUNT, WIT_INT, WIT_F64, WIT_F32,
    WIT_BOOL, WIT_CHAR, WIT_TEXT, WIT_SIZE, WIT_END,
    TASK_OPS
};

// Task state, private to the thread that runs the task. A parent reads its
// children only after the provider reported their group as settled.
typedef struct Task {
    uint64_t id;
    Slot closure, state; // the poll function and the coroutine frame
    U cancel;            // set by the provider, consumed by shiki_rt_poll
    int started;         // the frame holds a suspended coroutine
    U depth, frame;      // call position of the spawning function
    U *callers;
    Counts counts;
    Pending trap;
    int trapped;
    struct Task *parent; // null for the root
    enum { TASK_ALONE, TASK_SHARED, TASK_WAITS } mode;
    int64_t kind;        // of the group of its children
    struct Task **children;
    size_t count, capacity;
    size_t base;         // the first child of the current batch
    int waiting;         // a group of these children was started
    int settled;         // it ended, so the next child starts another group
    int64_t limit;
    uint64_t wake, until;
    Slot payload;
    int64_t number;
    const char *error;
    // A network operation reports a wait through `blocked`, because its own
    // result is a value (host_net.c).
    void *op;            // the pending operation
    int suspend, blocked;
    int offered;         // the provider keeps the message of a pending send
    int cancelling;      // cleanup cannot suspend
#ifdef SHIKI_WIT
    struct {
        // The arguments of the next call. `full` means that they are longer
        // than any call may send, and the rest is left out.
        unsigned char *args;
        size_t len, cap;
        int full;
        uint64_t ticket;       // the running call
        ShikiHostV2Bytes out;  // the result, or the text of the error
        size_t at;             // what was read of it
        int opens;             // the call opens a session
    } wit;
    // The sessions that this task opened or got from its children. They end
    // with the task, unless its parent takes the result.
    int64_t *sessions;
    size_t open, room;
#endif
} Task;

static Task root_task;
static SHIKI_TLS Task *current;
static int counting;
// Reference counts of messages that the provider destroyed.
static LOCK residual_lock = LOCK_INIT;
static Counts residual;

// The one task that can run now may be alone (shiki_rt_workers_started): the
// root, and a task whose group and the groups around it have one child each,
// such as the body of an async main. Children start only when their parent
// waits or ends its poll, so no other task runs during a poll of this one.
//
// An idle thread of the executor knows nothing of the program, except that it
// may drop a message: one that an ended or a cancelled task has withdrawn.
// It can do so after it resumed the next task, or for a timer. So nobody is
// alone while a box that owns an object exists. `boxes` counts these from
// their creation until after their release.
//
// A task takes its worker back only if data_polling shows that every other
// poll has ended, and adds it again before it waits, ends its poll or makes
// such a box. The next one to run finds it added.
static size_t boxes;
static int task_sole(const Task *t) {
    for (; t->parent; t = t->parent)
        if (t->parent->count - t->parent->base != 1) return 0;
    return 1;
}
// Nothing can cancel a task without siblings in a plain group. A failure of
// the task itself is the end of it.
static int task_lasting(const Task *t) {
    for (; t->parent; t = t->parent)
        if (t->parent->kind != SHIKI_GROUP_ALL) return 0;
    return 1;
}
static void task_shared(Task *t, int mode) {
    if (t->mode == TASK_ALONE) start_workers();
    t->mode = mode;
}
// The order of the loads matters: a poll counts its boxes before it ends.
static void task_alone(Task *t) {
    if (t->mode != TASK_SHARED || data_acquire(&data_polling) != (size_t)(t->parent != NULL) ||
        data_acquire(&boxes) || !task_sole(t)) return;
    t->mode = TASK_ALONE;
    stop_workers();
}

// Only channel items have a single receiver. Keep their empty boxes
// local to the poll that drops the last pin. A sent box is an independent
// allocation and can outlive both its sender and the releasing worker.
// Watch, broadcast and gate payloads can have concurrent readers.
typedef struct { Slot value; int recycle; } ShikiScalarBox;
enum { SCALAR_SLOTS = 64 };
static SHIKI_TLS Slot *scalar_free;
static SHIKI_TLS size_t scalar_count;

static Slot *scalar_box(void) {
    Slot *box = scalar_free;
    if (box) {
        scalar_free = (Slot *)box->ptr;
        --scalar_count;
    }
    return box;
}

static void scalar_clear(void) {
    while (scalar_free) free(scalar_box());
}

// Host v2 only copies the opaque data token. Malloc returns aligned boxes,
// so an odd, non-null token can carry a signed 32-bit Int without a box.
// Bias before shifting to avoid signed overflow and implementation-defined
// sign extension. Never dereference an immediate.
static int message_immediate(const void *data) { return (uintptr_t)data & 1; }

// Called only on a rejected offer or after the host drops its last pin.
static int scalar_return(void *data) {
    if (message_immediate(data)) return 1;
    if (!current || !((ShikiScalarBox *)data)->recycle) return 0;
    Slot *box = data;
    assert(!box->owner);
    if (scalar_count == SCALAR_SLOTS) free(scalar_box());
    box->ptr = scalar_free;
    scalar_free = box;
    ++scalar_count;
    return 1;
}

static void box_free(Frame *f, Slot *box) {
    int owned = box->owner != NULL;
    release(f, box);
    free(box);
    if (!owned) return;
    data_leave(&boxes);
    // This may have kept the current task from being alone.
    if (current) task_alone(current);
}

static void task_release(void *data) {
    if (scalar_return(data)) return;
    Counts counts = {0};
    Frame frame = {.counts = counting ? &counts : NULL};
    box_free(&frame, data);
    if (counting) {
        lock(&residual_lock);
        merge_counts(&residual, &counts);
        unlock(&residual_lock);
    }
}

static uint32_t task_output(const uint8_t *data, uint64_t len) {
    errno = 0;
    return fwrite(data, 1, len, stdout) != len || fflush(stdout) || ferror(stdout);
}

static int task_running(void) { return current && current != &root_task; }

// Standard output of a task keeps the argument order of its group.
static int task_relay(const void *data, size_t len) {
    return shiki_host_v2_task_write(current->id, data, len) != 0;
}
static int task_print(const Sink *sink) {
    return sink->failed || task_relay(sink->buffer, sink->used);
}

// No worker starts or stops between the two: nothing else runs in between.
static LOCK cells = LOCK_INIT;
static void cell_lock(void) { if (workers_started()) lock(&cells); }
static void cell_unlock(void) { if (workers_started()) unlock(&cells); }

static void task_abandon(Task *t) {
#ifdef SHIKI_NET
    shiki_host_v2_op_drop(t->op);
#endif
    t->op = NULL;
    t->suspend = t->blocked = t->offered = 0;
}
static void task_interrupted(void) {
    if (current) task_abandon(current);
}

// Http.while_open: the child of `id` runs until the server `v` closes.
#ifdef SHIKI_NET_UNTIL
static uint32_t net_until(uint64_t id, Slot v);
#else
static uint32_t net_until(uint64_t id, Slot v) { (void)id; (void)v; return SHIKI_HOST_V2_INVALID; }
#endif

#ifdef SHIKI_WIT
// Releasing the ticket of a call that still runs cancels it.
static void wit_drop(Task *t) {
    if (t->wit.out.release) t->wit.out.release(t->wit.out.data, t->wit.out.len);
    t->wit.out = (ShikiHostV2Bytes){0};
    t->wit.at = 0;
}
static int wit_own(Task *t, const int64_t *ids, size_t n) {
    if (n > t->room - t->open) {
        size_t room = t->room ? t->room : 4;
        while (n > room - t->open) room *= 2;
        int64_t *more = realloc(t->sessions, room * sizeof *more);
        if (!more) return 0;
        t->sessions = more;
        t->room = room;
    }
    if (n) memcpy(t->sessions + t->open, ids, n * sizeof *ids);
    t->open += n;
    return 1;
}
// The parent takes the result of a child, and its sessions with it.
static int wit_adopt(Task *t, Task *child) {
    if (!wit_own(t, child->sessions, child->open)) return 0;
    child->open = 0;
    return 1;
}
static void wit_end(Task *t, int64_t id) {
    for (size_t i = t ? t->open : 0; i-- > 0;)
        if (t->sessions[i] == id) {
            t->sessions[i] = t->sessions[--t->open];
            break;
        }
    shiki_host_v2_component_end(id);
}
static void wit_clear(Task *t) {
    if (t->wit.ticket) shiki_host_v2_release(t->wit.ticket);
    wit_drop(t);
    free(t->wit.args);
    memset(&t->wit, 0, sizeof t->wit);
}

// The error of a call has its text in `wit.out`.
static const char wit_error[] = "WIT";

// OPEN of session.rs in shiki-wit.
static const char wit_open[] = "[session-open]";

static int wit_put(Task *t, const void *data, size_t n) {
    if (t->wit.full) return 1;
    // Then one more value always fits.
    if (n > wit_raw) n = wit_raw;
    if (n > t->wit.cap - t->wit.len) {
        size_t cap = t->wit.cap ? t->wit.cap : 256;
        while (n > cap - t->wit.len) cap *= 2;
        unsigned char *more = realloc(t->wit.args, cap);
        if (!more) return 0;
        t->wit.args = more;
        t->wit.cap = cap;
    }
    if (n) memcpy(t->wit.args + t->wit.len, data, n);
    t->wit.len += n;
    t->wit.full = t->wit.len >= wit_raw;
    return 1;
}

static int wit_count(Task *t, uint64_t n) {
    uint32_t x = n > UINT32_MAX ? UINT32_MAX : (uint32_t)n;
    unsigned char b[4] = {x & 255, x >> 8 & 255, x >> 16 & 255, x >> 24};
    return wit_put(t, b, 4);
}

static int wit_value(Task *t, Slot v) {
    unsigned char b[8];
    uint64_t bits = (uint64_t)v.word;
    if (v.kind == TEXT) return wit_count(t, v.u.len) && wit_put(t, v.ptr, v.u.len);
    if (v.kind == BOOLEAN) { b[0] = v.word != 0; return wit_put(t, b, 1); }
    if (v.kind == CHARACTER) return wit_count(t, bits);
    for (int i = 0; i < 8; ++i) b[i] = (unsigned char)(bits >> 8*i);
    return wit_put(t, b, 8);
}

// The provider has checked the result, so a short one is an internal error.
static int wit_take(Task *t, size_t n, uint64_t *bits) {
    if (n > t->wit.out.len - t->wit.at) return 0;
    *bits = 0;
    for (size_t i = 0; i < n; ++i) *bits |= (uint64_t)t->wit.out.data[t->wit.at++] << 8*i;
    return 1;
}
#endif

static void task_clear(Frame *f, Task *t);
static void task_free(Frame *f, Task *t) {
    task_abandon(t);
    task_clear(f, t);
    release(f, &t->closure);
    release(f, &t->state);
    release(f, &t->payload);
#ifdef SHIKI_WIT
    wit_clear(t);
    while (t->open) shiki_host_v2_component_end(t->sessions[--t->open]);
    free(t->sessions);
#endif
    if (f->counts) merge_counts(f->counts, &t->counts);
    free(t->trap.message);
    free(t->callers);
    free(t->children);
    free(t);
}

static void task_clear(Frame *f, Task *t) {
    for (size_t i = 0; i < t->count; ++i) task_free(f, t->children[i]);
    t->count = t->base = 0;
    t->waiting = t->settled = 0;
}

// The executor owns one root segment per concurrent poll. Only idle
// segments are linked here, so even a nested poll gets a distinct stack.
// No lock is held across allocation, release, or a callback.
static LOCK poll_lock = LOCK_INIT;
static Chunk *poll_chunks;

static Chunk *poll_checkout(void) {
    lock(&poll_lock);
    Chunk *chunk = poll_chunks;
    if (chunk) {
        poll_chunks = chunk->next;
        chunk->next = NULL;
    }
    unlock(&poll_lock);
    return chunk;
}

static void poll_return(Chunk *chunk) {
    lock(&poll_lock);
    chunk->next = poll_chunks;
    poll_chunks = chunk;
    unlock(&poll_lock);
}

static uint32_t task_poll(void *data, uint64_t id, int64_t mode, uint32_t serial, uint64_t *wake) {
    // The poll function, the frame by move, and the mode.
    static const struct {
        int64_t imm;
        Span span;
        U dst, n, ids[3];
        unsigned char moves[4];
    } call = {0, {0, 0, 0}, 3, 3, {0, 1, 2}, {0, 1, 0, 0}};
    static const Site params = {4, {0, 0, 0}, 0, 0};
    Task *t = data, *outer = current;
    Pending outer_trap = pending;
    int outer_failed = failed, outer_stopped = task_stopped;
    int outer_resuming = task_resuming;
    U *outer_cancel = task_cancel, *saved = NULL;
    // Only a parent that could not get a thread runs a child on its own.
    if (outer && t->depth) {
        saved = malloc(t->depth * sizeof(U));
        if (saved) memcpy(saved, callers, t->depth * sizeof(U));
    }
    t->id = id;
    t->wake = SHIKI_TASK_NEVER;
    current = t;
    pending = (Pending){0};
    failed = task_stopped = 0;
    // Siblings share the CPUs by the budget of columnar.c, not by the shape
    // of their group: a task next to sleeping ones may use the idle CPUs.
    (void)serial;
    (void)data_add(&data_polling, 1);
    task_resuming = t->started && mode != SHIKI_TASK_CANCEL;
    t->started = 1;
    task_cancel = &t->cancel;
    t->cancelling = mode == SHIKI_TASK_CANCEL;
    if (t->cancelling) task_abandon(t);
    if (t->depth) memcpy(callers, t->callers, t->depth * sizeof(U));
    t->mode = TASK_SHARED;
    task_alone(t);
    Counts counts = {0};
    Context ctx = {.depth = t->depth, .frame = t->frame, .user = counting ? &counts : NULL};
    // As in shiki_rt_enter, which the outermost call of a task never is.
    if (t->parent && t->depth && !timeout_ms && task_sole(t) && task_lasting(t)) {
        ctx.callers = callers;
        ctx.limit = DEPTH;
    }
    uint32_t end = SHIKI_TASK_CANCELLED;
    // The root always has four slots. A checked-out chunk always fits.
    Chunk *chunk = poll_checkout();
    Frame *f = frame_begin(&ctx, NULL, NULL, ctx.user, &params, chunk);
    U status = 1;
    if (f) {
        if (mode == SHIKI_TASK_CANCEL && t->waiting) {
            // The children of a cancelled group have settled.
            uint64_t index;
            const char *error;
            shiki_host_v2_task_outcome(id, &index, &error);
            task_clear(f, t);
        }
        f->slots[0] = retain(f, t->closure);
        f->slots[1] = take(&t->state);
        f->slots[2] = (Slot){.kind = INTEGER, .word = mode};
        Kernel poll = shiki_program_functions[t->closure.word];
        status = poll(&ctx, f, (const Site *)&call, NULL, ctx.user);
        if (!status) {
            t->state = take(&f->slots[3]);
            if (mode != SHIKI_TASK_CANCEL)
                end = t->state.word == 0 ? SHIKI_TASK_VALUE
                    : t->state.word == 1 ? SHIKI_TASK_CANCELLED : SHIKI_TASK_PENDING;
        }
        if (end != SHIKI_TASK_PENDING) {
            release(f, &t->payload);
#ifdef SHIKI_WIT
            wit_clear(t);
#endif
        }
        frame_finish(f, NULL, NULL, NULL, UINT32_MAX, 0, &chunk);
        poll_return(chunk);
    }
    if (end != SHIKI_TASK_PENDING) task_abandon(t);
    if (status && mode != SHIKI_TASK_CANCEL && !task_stopped) {
        end = SHIKI_TASK_FAILED;
        t->trap = pending;
        t->trapped = failed; // Cli.exit unwinds without a diagnostic.
    } else {
        // A failure in the cleanup of a cancelled task is not reported.
        free(pending.message);
    }
    merge_counts(&t->counts, &counts);
    *wake = t->wake;
    // Nested polls share this thread. Drain only the idle boxes when
    // control returns to the executor, including on cancellation.
    if (!outer) scalar_clear();
    current = outer;
    pending = outer_trap;
    failed = outer_failed;
    task_shared(t, TASK_SHARED);
    data_leave(&data_polling); // from here on without program values
    task_cancel = outer_cancel;
    task_stopped = outer_stopped;
    task_resuming = outer_resuming;
    if (saved) {
        memcpy(callers, saved, t->depth * sizeof(U));
        free(saved);
    }
    return end;
}

static int task_open(Context *ctx) {
    static const ShikiHostV2Callbacks callbacks = {task_poll, task_output, task_release};
    const char *text = getenv("SHIKI_ASYNC_WORKERS");
    unsigned long workers = text ? strtoul(text, NULL, 10) : 0;
    counting = ctx->user != NULL;
#ifdef SHIKI_USER_HOST
    Slot origin; // Fix the monotonic origin before several threads read it.
    host_clock(1, &origin);
#endif
    if (workers > 64) workers = 64;
    // Its threads have nothing to call back for until the root waits.
    if (shiki_host_v2_check_abi(SHIKI_HOST_V2_ABI_VERSION) ||
        shiki_host_v2_executor_open(&callbacks, (uint32_t)workers, &root_task.id))
        return 0;
    current = &root_task;
    return 1;
}

// After main returned: join the threads, then account for everything.
static void task_finish(Counts *counts) {
    if (!root_task.id) return;
    Frame frame = {.counts = counts};
    task_abandon(&root_task);
    task_clear(&frame, &root_task);
    release(&frame, &root_task.payload);
    free(root_task.children);
#ifdef SHIKI_WIT
    wit_clear(&root_task);
    free(root_task.sessions);
    shiki_host_v2_component_close();
#endif
    shiki_host_v2_executor_close(root_task.id);
    // No other thread is left, so the worker of the root is not either.
    task_alone(&root_task);
    while (poll_chunks) {
        Chunk *next = poll_chunks->next;
        free(poll_chunks);
        poll_chunks = next;
    }
    scalar_clear();
    root_task = (Task){0};
    current = NULL;
    if (!counts) return;
    merge_counts(counts, &residual);
    residual = (Counts){0};
    ShikiHostV2Counters c;
    if (!shiki_host_v2_counters(&c))
        fprintf(stderr, "async_workers=%" PRIu64 " async_threads=%" PRIu64
                " live_tasks=%" PRIu64 " live_waiters=%" PRIu64 " live_handles=%" PRIu64
                " live_messages=%" PRIu64 " live_timers=%" PRIu64 "\n",
                c.workers, c.threads, c.tasks, c.waiters, c.handles, c.items, c.timers);
}

static int task_add(Context *ctx, Frame *f, Task *t, Slot closure, Slot state) {
    if (t->count == t->capacity) {
        size_t n = t->capacity ? 2 * t->capacity : 4;
        Task **more = realloc(t->children, n * sizeof(*more));
        if (!more) return 0;
        t->children = more;
        t->capacity = n;
    }
    Task *c = calloc(1, sizeof(*c));
    if (!c) return 0;
    c->parent = t;
    c->depth = ctx->depth;
    c->frame = ctx->frame;
    if (c->depth) {
        c->callers = malloc(c->depth * sizeof(U));
        if (!c->callers) { free(c); return 0; }
        memcpy(c->callers, callers, c->depth * sizeof(U));
    }
    if (shiki_host_v2_task_spawn(t->id, c, &c->cancel)) {
        free(c->callers);
        free(c);
        return 0;
    }
    c->closure = retain(f, closure);
    c->state = retain(f, state);
    t->children[t->count++] = c;
    return 1;
}

// Values a message holds, charged like crates/shiki-interpreter's
// ownership::measure, and the handles inside it with their depth. A closure
// or a Cell could hide a reference cycle and is refused (ADR 0327).
typedef struct {
    ShikiHostV2Item item;
    ShikiHostV2Edge *edges;
    size_t capacity;
    const char *error;
} Message;

static uint64_t handle_of(Slot v) {
    return v.kind == RECORD && v.owner && task_owned(v.owner) ? (uint64_t)v.owner->fields[0].word : 0;
}

static int transferable(Slot v) {
    // `Cell.new` is a compiled record of this name (ADR 0148).
    if (v.kind == RECORD && v.owner && display_name(v.owner) && !strcmp(display_name(v.owner), "$Cell")) return 0;
    return v.kind != CLOSURE && v.kind != ENV;
}

static int message_measure(Counts *counts, Slot value, Message *m) {
    typedef struct { Slot v; size_t depth; int key; } Entry;
    size_t top = 1, cap = 16;
    Entry *stack = malloc(cap * sizeof(*stack));
    if (!stack) return 0;
    uint64_t bytes = 0;
    stack[0] = (Entry){value, 8, 0};
    while (top && bytes <= 65536) {
        Entry e = stack[--top];
        Slot v = e.v;
        while (v.kind == DYN) v = v.owner->fields[0];
        size_t n = 0;
        int wrapped = v.kind == INLINE || is_niche(v.kind) || niche_some(v);
        if (e.key) {
            bytes += v.kind == TEXT ? v.u.len : 8;
            continue;
        }
        if (!transferable(v)) {
            m->error = "value cannot be transferred";
            break;
        }
        uint64_t handle = handle_of(v);
        if (handle) {
            bytes += 8;
            if (m->item.edge_count == m->capacity) {
                size_t more = m->capacity ? 2 * m->capacity : 4;
                ShikiHostV2Edge *edges = realloc(m->edges, more * sizeof(*edges));
                if (!edges) { free(stack); return 0; }
                m->edges = edges;
                m->capacity = more;
            }
            m->edges[m->item.edge_count++] = (ShikiHostV2Edge){handle, e.depth};
            continue;
        }
#ifdef SHIKI_USER_HOST
        if (v.kind == RECORD && v.owner && host_kind(v.owner) >= 0) {
            bytes += 8;
            continue;
        }
#endif
#ifdef SHIKI_NET
        if (v.kind == RECORD && v.owner && net_kind(v.owner) >= 0) {
            bytes += 8;
            continue;
        }
#endif
#ifdef SHIKI_STREAMS
        if (v.kind == RECORD && v.owner && stream_owned(v.owner)) {
            bytes += 8;
            continue;
        }
#endif
        if (wrapped) n = 1;
        else if (v.kind == TEXT || v.kind == BYTE_ARRAY || v.kind == OCTETS) bytes += v.u.len;
        else if (v.kind == TENSOR) bytes += v.u.len * 8;
        else if (v.kind == ARRAY || v.kind == RECORD || v.kind == VARIANT) {
            if (!prepare_collection(counts, v)) { free(stack); return 0; }
            n = logical_len(v);
        } else if (v.kind != TAG && v.kind != NICHE_OPT) bytes += 8;
        int width = tree_width(v);
        int payload = named_case(v);
        bytes += payload + (width ? n / width : n);
        if (n > 65536 || bytes > 65536) { bytes = 65537; break; }
        if (n > cap - top) {
            while (n > cap - top) cap *= 2;
            Entry *more = realloc(stack, cap * sizeof(*more));
            if (!more) { free(stack); return 0; }
            stack = more;
        }
        for (size_t i = 0; i < n; ++i) {
            // The balanced tree of a collection is no part of its value.
            Slot child = wrapped ? project(v, 0) : logical_field(v, i);
            stack[top++] = (Entry){child, e.depth + 1 + payload, width && i % width == 0};
        }
    }
    free(stack);
    m->item.cost = bytes;
    m->item.edges = m->edges;
    return 1;
}

// Returns 0 when memory is exhausted. `m->error` refuses the value.
static int message_build(Frame *f, Slot value, Message *m, int recycle) {
    *m = (Message){0};
    Slot *box = NULL;
    // An ownerless text, inline option or closure is not a scalar. Preserve
    // its ordinary variable cost, projection and transfer checks.
    if (!value.owner && (value.kind == INTEGER || value.kind == BOOLEAN ||
        value.kind == FLOAT64 || value.kind == FLOAT32 || value.kind == CHARACTER ||
        value.kind == UNIT)) {
        m->item.cost = 8; // One word in message_measure, no handle edges.
        if (recycle) box = scalar_box();
    } else {
        recycle = 0;
        if (!message_measure(f->counts, value, m)) { free(m->edges); return 0; }
    }
    if (!box) {
        ShikiScalarBox *fresh = malloc(sizeof(*fresh));
        if (!fresh) { free(m->edges); return 0; }
        fresh->recycle = recycle;
        box = &fresh->value;
    }
    *box = retain(f, value);
    if (box->owner) {
        if (current) task_shared(current, TASK_SHARED);
        (void)data_add(&boxes, 1);
    }
    m->item.data = box;
    return 1;
}

static int message_make(Frame *f, Slot value, Message *m) {
    return message_build(f, value, m, 1);
}

static void message_done(Frame *f, Message *m, int accepted) {
    free(m->edges);
    if (!accepted && !scalar_return(m->item.data)) box_free(f, m->item.data);
}

static void task_view(Frame *f, Task *t, ShikiHostV2View view) {
    release(f, &t->payload);
    if (message_immediate(view.data)) {
        int64_t value = (int64_t)((uintptr_t)view.data >> 1) + INT32_MIN;
        t->payload = (Slot){.kind = INTEGER, .word = value};
    } else t->payload = retain(f, *(Slot *)view.data);
    shiki_host_v2_item_drop(view.pin);
}

// The order of task_types.
enum HandleType {
    CHANNEL, WATCH, BROADCAST, BROADCAST_RECEIVER, MUTEX, SEMAPHORE, ATOMIC
};

// A handle is an opaque record. The last reference releases it, also while
// a trap unwinds.
static int task_handle(Frame *f, Task *t, uint64_t handle, enum HandleType type, U kind) {
    release(f, &t->payload);
    Header *h = allocate(f, 1, sizeof(Slot));
    if (!h) { shiki_host_v2_release(handle); return 0; }
    h->desc->name = task_types[type];
    h->desc->finalizer = FINAL_TASK;
    h->tag = (U)(type);
    h->depth = 1;
    h->fields[0] = (Slot){.word = (int64_t)handle, .kind = kind};
    t->payload = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    return 1;
}

// Read the outcome of a settled group. Its children then hold only results.
static U task_outcome(Context *ctx, Frame *f, Task *t) {
    uint64_t index = 0;
    const char *error = NULL;
    uint32_t status = shiki_host_v2_task_outcome(t->id, &index, &error);
    t->waiting = 0;
    t->settled = 1;
    if (status == SHIKI_HOST_V2_FAILED && index < t->count - t->base) {
        Task *c = t->children[t->base + index];
        int trapped = c->trapped;
        if (trapped && !failed) {
            pending = c->trap;
            c->trap.message = NULL;
            failed = 1;
        }
        task_clear(f, t);
        return 1;
    }
    if (status == SHIKI_HOST_V2_CLOSED) {
        task_clear(f, t);
        t->error = t->limit < 0 ? "negative timeout" : error;
        t->number = FAILED_STATUS;
        return 0;
    }
    if (status) return report(ctx, NULL, 9, "invalid task group");
    t->number = (int64_t)index;
    return 0;
}

// `x` is the time limit in milliseconds, or how many children may run at the
// same time, where 0 means all of them.
static uint32_t task_group(Task *t, int64_t kind, int64_t x) {
    uint64_t nanos = kind != SHIKI_GROUP_TIMEOUT || x < 0 ? 0
        : x > INT64_MAX / 1000000 ? INT64_MAX : (uint64_t)x * 1000000;
    t->limit = x;
    t->kind = kind;
    uint64_t width = kind == SHIKI_GROUP_TIMEOUT || x < 1 ? UINT32_MAX : (uint64_t)x;
    return shiki_host_v2_task_group(t->id, (uint32_t)kind, width, nanos, 0);
}

// ADR 0136: `timeout_ms` of the policy, but never below 10 seconds.
static const char *sleep_error(int64_t millis) {
    static SHIKI_TLS char text[80];
    int64_t limit = 10000;
#ifdef SHIKI_USER_HOST
    if (grants.timeout_ms > limit) limit = grants.timeout_ms;
#endif
    if (millis < 0) return "negative duration";
    if (millis <= limit) return NULL;
    int whole = limit % 1000 == 0;
    snprintf(text, sizeof text, "duration exceeds %" PRId64 " %s; raise timeout_ms in the policy",
             whole ? limit / 1000 : limit, whole ? "seconds" : "ms");
    return text;
}

U shiki_rt_task(Context *ctx, Frame *f, const Site *s) {
#ifdef SHIKI_WIT
    // The end of a scope: this neither waits nor stops for a cancellation.
    if (s->imm == WIT_END) {
        wit_end(current, f->slots[s->ids[0]].word);
        f->slots[s->dst] = (Slot){0};
        return 0;
    }
#endif
    task_resuming = 0;
    if (shiki_rt_poll(ctx)) return 1;
    if (!current && !task_open(ctx)) return report(ctx, s, 7, "cannot start the task executor");
    Task *t = current;
    task_alone(t);
    Slot a = s->n ? f->slots[s->ids[0]] : (Slot){0};
    Slot b = s->n > 1 ? f->slots[s->ids[1]] : (Slot){0};
    Slot c = s->n > 2 ? f->slots[s->ids[2]] : (Slot){0};
    Slot *dst = &f->slots[s->dst];
    uint64_t handle = handle_of(a);
    int64_t result = 0, seen = 0;
    uint64_t made = 0, index = 0;
    uint32_t status = 0, flag = 0;
    const char *error = NULL;
    ShikiHostV2View view = {NULL, NULL};
    Message m;
    switch ((enum TaskOp)s->imm) {
    case TASK_SPAWN:
        if (t->settled) task_clear(f, t);
        if (!task_add(ctx, f, t, a, b)) goto oom;
        *dst = (Slot){0};
        return 0;
    case TASK_EACH: {
        Slot limit = f->slots[s->ids[3]];
        if (limit.word < 1 || limit.word > 32) goto width;
        if (t->settled) task_clear(f, t);
        for (int64_t i = 0; i < c.word; ++i)
            if (!task_add(ctx, f, t, a, b)) goto oom;
        *dst = (Slot){0};
        return 0;
    }
    case TASK_WAIT:
        if (a.word != BATCH_GROUP) goto group;
        if (b.word < 1 || b.word > 32) goto width;
        if (t->settled) task_clear(f, t);
        if (!t->waiting) {
            if (t->count - t->base < (uint64_t)b.word) break;
            if (task_group(t, SHIKI_GROUP_ALL, 0)) goto invalid;
            t->waiting = 1;
            result = BLOCKED_STATUS;
            break;
        }
        if (task_outcome(ctx, f, t)) return 1;
        t->base = t->count;
        t->settled = 0;
        break;
    group:
    case TASK_GUARD:
    case TASK_UNTIL:
        if (!t->waiting) {
            if (s->imm == TASK_WAIT) status = t->count > t->base ? task_group(t, a.word, b.word) : 0;
            else {
                t->kind = s->imm == TASK_GUARD ? SHIKI_GROUP_GUARD : SHIKI_GROUP_UNTIL;
                status = s->imm == TASK_GUARD
                    ? shiki_host_v2_task_group(t->id, SHIKI_GROUP_GUARD, 1, 0, handle)
                    : net_until(t->id, a);
                t->limit = 0;
            }
            if (status) goto invalid;
            if (t->count > t->base) {
                t->waiting = 1;
                result = BLOCKED_STATUS;
            }
            break;
        }
        if (task_outcome(ctx, f, t)) return 1;
        result = t->number;
        break;
    case TASK_SUSPEND:
        // The next operation may answer without its result.
        t->suspend = 1;
        *dst = (Slot){0};
        return 0;
    case TASK_BLOCKED:
        result = t->blocked ? BLOCKED_STATUS : 0;
        t->blocked = 0;
        break;
    case TASK_RUN:
        if (!t->count) break;
        if (task_group(t, a.word, b.word)) goto invalid;
        t->waiting = 1;
        // A blocked task leaves its CPU to its children.
        task_shared(t, TASK_WAITS);
        if (t != &root_task) data_leave(&data_polling);
        status = shiki_host_v2_task_block(t->id);
        if (t != &root_task) (void)data_add(&data_polling, 1);
        t->mode = TASK_SHARED;
        task_alone(t);
        if (status) goto invalid;
        if (task_outcome(ctx, f, t)) return 1;
        result = t->number;
        // The group was cancelled together with this task.
        if (shiki_rt_poll(ctx)) return 1;
        break;
    case TASK_TAKE: {
        if ((uint64_t)b.word >= t->count) goto invalid;
        Task *child = t->children[b.word];
        if (child->state.word || child->state.kind == UNIT) goto invalid;
#ifdef SHIKI_WIT
        if (!wit_adopt(t, child)) goto oom;
#endif
        *dst = retain(f, project(child->state, 0));
        release(f, &child->state);
        return 0;
    }
    case TASK_RESULTS: {
#ifdef SHIKI_WIT
        for (size_t i = 0; i < t->count; ++i)
            if (!wit_adopt(t, t->children[i])) goto oom;
#endif
        Header *h = allocate(f, t->count, sizeof(Slot));
        if (!h) goto oom;
        h->depth = 1;
        for (size_t i = 0; i < t->count; ++i) {
            Task *child = t->children[i];
            h->fields[i] = retain(f, project(child->state, 0));
            release(f, &child->state);
            if (depth(h->fields[i]) >= h->depth) h->depth = depth(h->fields[i]) + 1;
        }
        h->len = t->count;
        *dst = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
        task_clear(f, t);
        return 0;
    }
    case TASK_PAYLOAD:
    case TASK_HANDLE:
        *dst = take(&t->payload);
        return 0;
    case TASK_ERROR:
        if (!t->error) goto invalid;
        {
            const void *text = t->error;
            size_t n = strlen(t->error);
#ifdef SHIKI_WIT
            if (t->error == wit_error) {
                text = t->wit.out.data;
                n = t->wit.out.len;
            }
#endif
            Header *h = allocate(f, n, 1);
            if (!h) goto oom;
            if (n) memcpy(h->fields, text, n);
            *dst = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = n};
        }
        return 0;
    case TASK_NUMBER:
        *dst = (Slot){.kind = INTEGER, .word = t->number};
        return 0;
    case TASK_SLEEP: {
        uint64_t now = shiki_host_v2_now();
        if (!t->until) {
            error = sleep_error(a.word);
            if (error) break;
            t->until = now + (uint64_t)a.word * 1000000;
        }
        if (now >= t->until) t->until = 0;
        else {
            t->wake = t->until;
            result = BLOCKED_STATUS;
        }
        break;
    }
    case CHANNEL_NEW:
        status = shiki_host_v2_rendezvous_channel_new(a.word, &made, &error);
        if (!error && !status && !task_handle(f, t, made, CHANNEL, 0)) goto oom;
        break;
    case CHANNEL_SEND:
    case CHANNEL_TRY_SEND:
        if (t->offered && s->imm == CHANNEL_SEND) {
            status = shiki_host_v2_channel_send(t->id, handle, NULL, 1, &error);
        } else {
            if (sizeof(uintptr_t) >= 8 && b.kind == INTEGER && !b.owner &&
                b.word >= INT32_MIN && b.word <= INT32_MAX) {
                uintptr_t bits = (uintptr_t)(b.word - INT32_MIN);
                m = (Message){.item = {.data = (void *)((bits << 1) | 1), .cost = 8}};
            } else if (!message_make(f, b, &m)) goto oom;
            error = m.error;
            if (!error) status = shiki_host_v2_channel_send(t->id, handle, &m.item, s->imm == CHANNEL_SEND, &error);
            message_done(f, &m, !error && (!status || status == SHIKI_HOST_V2_OFFERED));
        }
        t->offered = status == SHIKI_HOST_V2_OFFERED;
        result = 1;
        if (status == SHIKI_HOST_V2_BUSY || t->offered) {
            result = s->imm == CHANNEL_SEND ? BLOCKED_STATUS : 0;
            status = 0;
        }
        break;
    case CHANNEL_RECV:
    case CHANNEL_TRY_RECV:
        status = shiki_host_v2_channel_recv(t->id, &handle, 1, 0, s->imm == CHANNEL_RECV, NULL, &view, &error);
        result = view.data != NULL;
        if (status == SHIKI_HOST_V2_BUSY) {
            result = s->imm == CHANNEL_RECV ? BLOCKED_STATUS : 0;
            status = 0;
        } else if (!status && !view.data && s->imm == CHANNEL_TRY_RECV) error = "channel closed";
        break;
    case CHANNEL_SELECT: {
        uint64_t handles[32] = {0};
        for (size_t i = 0; i < a.u.len && i < 32; ++i) {
            handles[i] = handle_of(logical_field(a, i));
        }
        status = shiki_host_v2_channel_recv(t->id, handles, a.u.len, b.word, 1, &index, &view, &error);
        result = view.data != NULL;
        t->number = (int64_t)index;
        if (status == SHIKI_HOST_V2_BUSY) { result = BLOCKED_STATUS; status = 0; }
        break;
    }
    case CHANNEL_LEN:
        status = shiki_host_v2_channel_state(handle, &index, NULL);
        t->number = (int64_t)index;
        break;
    case CHANNEL_IS_CLOSED:
    case WATCH_IS_CLOSED:
        status = shiki_host_v2_channel_state(handle, NULL, &flag);
        result = flag;
        break;
    case CHANNEL_CLOSE:
    case WATCH_CLOSE:
    case BROADCAST_CLOSE:
        status = shiki_host_v2_close(handle);
        break;
    case WATCH_NEW:
        if (!message_build(f, a, &m, 0)) goto oom;
        error = m.error;
        if (!error) status = shiki_host_v2_topic_new(1, 1, &m.item, &made, &error);
        message_done(f, &m, !error && !status);
        if (!error && !status && !task_handle(f, t, made, WATCH, 0)) goto oom;
        break;
    case BROADCAST_NEW:
        status = shiki_host_v2_topic_new(a.word, 0, NULL, &made, &error);
        if (!error && !status && !task_handle(f, t, made, BROADCAST, 0)) goto oom;
        break;
    case BROADCAST_SUBSCRIBE:
        status = shiki_host_v2_topic_subscribe(handle, &made);
        if (!error && !status && !task_handle(f, t, made, BROADCAST_RECEIVER, 0)) goto oom;
        break;
    case WATCH_SEND:
    case BROADCAST_SEND:
        if (!message_build(f, b, &m, 0)) goto oom;
        error = m.error;
        if (!error) status = shiki_host_v2_topic_send(handle, &m.item, &t->number, &error);
        message_done(f, &m, !error && !status);
        break;
    case WATCH_GET:
    case WATCH_VERSION:
    case WATCH_CHANGED:
        seen = s->imm == WATCH_CHANGED ? b.word : INT64_MIN;
        status = shiki_host_v2_watch_read(t->id, handle, seen, s->imm == WATCH_CHANGED, &t->number, &view, &error);
        result = view.data != NULL;
        if (status == SHIKI_HOST_V2_BUSY) { result = BLOCKED_STATUS; status = 0; }
        break;
    case BROADCAST_RECV:
    case BROADCAST_TRY_RECV:
        status = shiki_host_v2_receiver_recv(t->id, handle, s->imm == BROADCAST_RECV, &t->number, &view, &error);
        // Item, Lagged, Closed, or nothing yet.
        result = view.data ? 0 : 1;
        if (status == SHIKI_HOST_V2_CLOSED) { result = 2; status = 0; }
        if (status == SHIKI_HOST_V2_BUSY) {
            result = s->imm == BROADCAST_RECV ? BLOCKED_STATUS : 3;
            status = 0;
        }
        break;
    case MUTEX_NEW:
        if (s->n) {
            if (!message_build(f, a, &m, 0)) goto oom;
            error = m.error;
            if (!error) status = shiki_host_v2_gate_new(1, &m.item, &made, &error);
            message_done(f, &m, !error && !status);
        } else status = shiki_host_v2_gate_new(1, NULL, &made, &error);
        if (!error && !status && !task_handle(f, t, made, MUTEX, 0)) goto oom;
        break;
    case MUTEX_READ:
        status = shiki_host_v2_gate_read(handle, &view);
        break;
    case MUTEX_WRITE:
        if (!message_build(f, b, &m, 0)) goto oom;
        error = m.error;
        if (!error) status = shiki_host_v2_gate_write(handle, &m.item, &error);
        message_done(f, &m, !error && !status);
        break;
    case SEMAPHORE_NEW:
        status = shiki_host_v2_gate_new(a.word, NULL, &made, &error);
        if (!error && !status && !task_handle(f, t, made, SEMAPHORE, 0)) goto oom;
        break;
    case ATOMIC_NEW:
        status = shiki_host_v2_atomic_new(a.word, &made);
        if (!error && !status && !task_handle(f, t, made, ATOMIC, a.kind)) goto oom;
        break;
    case ATOMIC_LOAD:
        status = shiki_host_v2_atomic_load(handle, &seen);
        release(f, &t->payload);
        if (!status) t->payload = (Slot){.kind = a.owner->fields[0].kind, .word = seen};
        break;
    case ATOMIC_STORE:
        status = shiki_host_v2_atomic_store(handle, b.word);
        break;
    case ATOMIC_ADD:
        status = shiki_host_v2_atomic_add(handle, b.word, &t->number, &error);
        break;
    case ATOMIC_EXCHANGE:
        status = shiki_host_v2_atomic_exchange(handle, b.word, c.word, &flag);
        result = flag;
        break;
#ifdef SHIKI_WIT
    case WIT_END:
        goto invalid;
    case WIT_CALL:
        if (!t->wit.ticket) {
            ShikiHostV2ComponentCall call = {
                {a.ptr, a.u.len}, {b.ptr, b.u.len}, {c.ptr, c.u.len}, {t->wit.args, t->wit.len},
            };
            status = shiki_host_v2_component_begin(&call, &made);
            wit_clear(t);
            if (status) break;
            t->wit.ticket = made;
            t->wit.opens = b.u.len == sizeof wit_open - 1 && !memcmp(b.ptr, wit_open, b.u.len);
        }
        status = shiki_host_v2_component_poll(t->id, t->wit.ticket, &t->wit.out);
        if (status == SHIKI_HOST_V2_BUSY) {
            // The provider wakes the task. Without a timer the executor would
            // take the wait for a deadlock.
            t->wake = shiki_host_v2_now() + 1000000000;
            result = BLOCKED_STATUS;
            status = 0;
            break;
        }
        shiki_host_v2_release(t->wit.ticket);
        t->wit.ticket = 0;
        if (status == SHIKI_HOST_V2_FAILED) {
            error = wit_error;
            status = 0;
        } else if (!status && t->wit.opens && t->wit.out.len >= 8) {
            // The result has only the number of the session.
            int64_t id = 0;
            for (int i = 0; i < 8; ++i) id |= (int64_t)((uint64_t)t->wit.out.data[i] << 8*i);
            if (!wit_own(t, &id, 1)) {
                shiki_host_v2_component_end(id);
                goto oom;
            }
        }
        break;
    case WIT_PUT:
        if (!wit_value(t, a)) goto oom;
        *dst = (Slot){0};
        return 0;
    case WIT_PUT_F32: {
        // An F32 is an F64 that was rounded before.
        double wide;
        memcpy(&wide, &a.word, sizeof wide);
        float narrow = (float)wide;
        uint32_t bits;
        memcpy(&bits, &narrow, sizeof bits);
        if (!wit_count(t, bits)) goto oom;
        *dst = (Slot){0};
        return 0;
    }
    case WIT_COUNT:
        if (!wit_count(t, (uint64_t)a.word)) goto oom;
        *dst = (Slot){0};
        return 0;
    case WIT_INT:
    case WIT_F64:
        if (!wit_take(t, 8, &made)) goto invalid;
        *dst = (Slot){.kind = s->imm == WIT_INT ? INTEGER : FLOAT64, .word = (int64_t)made};
        return 0;
    case WIT_F32: {
        if (!wit_take(t, 4, &made)) goto invalid;
        uint32_t bits = (uint32_t)made;
        float narrow;
        memcpy(&narrow, &bits, sizeof narrow);
        double wide = narrow;
        *dst = (Slot){.kind = FLOAT64};
        memcpy(&dst->word, &wide, sizeof wide);
        return 0;
    }
    case WIT_BOOL:
        if (!wit_take(t, 1, &made)) goto invalid;
        *dst = (Slot){.kind = BOOLEAN, .word = (int64_t)made};
        return 0;
    case WIT_CHAR:
    case WIT_SIZE:
        if (!wit_take(t, 4, &made)) goto invalid;
        *dst = (Slot){.kind = s->imm == WIT_CHAR ? CHARACTER : INTEGER, .word = (int64_t)made};
        return 0;
    case WIT_TEXT: {
        if (!wit_take(t, 4, &made) || made > t->wit.out.len - t->wit.at) goto invalid;
        Header *h = allocate(f, made, 1);
        if (!h) goto oom;
        if (made) memcpy(h->fields, t->wit.out.data + t->wit.at, made);
        t->wit.at += made;
        *dst = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = made};
        return 0;
    }
#else
    case WIT_CALL: case WIT_PUT: case WIT_PUT_F32: case WIT_COUNT: case WIT_INT:
    case WIT_F64: case WIT_F32: case WIT_BOOL: case WIT_CHAR: case WIT_TEXT: case WIT_SIZE:
    case WIT_END:
#endif
    case TASK_OPS:
        goto invalid;
    }
    if (view.data) task_view(f, t, view);
    if (error) {
        t->error = error;
        result = FAILED_STATUS;
    } else if (status) goto invalid;
    *dst = (Slot){.kind = INTEGER, .word = result};
    return 0;
invalid:
    return report(ctx, s, 9, "invalid native task operation");
width:
    return report(ctx, s, 9, "SHK-R005 Task.all limit must be 1..32");
oom:
    return report(ctx, s, 7, "allocation failed");
}
#endif
