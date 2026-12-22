// ADR 0327. A kernel is a compiled Core function, with the same slot ABI
// as any other direct call. It processes an integral number of 256-item
// leaves (except the final tail) and returns an array in source order.
#ifdef SHIKI_PARALLEL
#ifdef _WIN32
#include <process.h>
#else
#include <pthread.h>
#endif

typedef U (*Kernel)(Context *, Frame *, const Site *, int64_t *, Counts *);
typedef struct {
    Kernel kernel;
    Context ctx;
    Counts counts;
    const U *prefix;
    Frame *root;
    Pending trap;
    U status;
#ifndef _WIN32
    pthread_t thread;
    int started;
#endif
} Worker;

static void run_range(Worker *w) {
    // A failed spawn executes here on the caller. Preserve its TLS too.
    Pending previous = pending;
    pending = (Pending){0};
    // The leaf writes its own caller at depth - 1. A synchronous fallback
    // may update that entry while the other workers copy the prefix.
    if (callers != w->prefix && w->ctx.depth > 1)
        memcpy(callers, w->prefix, (w->ctx.depth - 1) * sizeof(U));
    // Compiled failure edges release frames and return a nonzero status.
    // Never unwind through generated code (it has no Windows unwind tables).
    in_worker = 1;
    // Pass both arguments by retain. The worker keeps its own pins.
    const struct {
        int64_t imm;
        Span span;
        U dst, n, ids[2];
        unsigned char moves[2];
    } call = {0, {0}, 2, 2, {0, 1}, {0}};
    w->status = w->kernel(&w->ctx, w->root, (const Site *)&call, NULL, w->root->counts);
    in_worker = 0;
    w->trap = pending;
    pending = previous;
    failed = 0;
}

// Issue #608. Element i of these representations is the lane at
// ptr + i * stride, with no state outside the lanes. A range is then the
// same Slot with one retained reference, an advanced ptr and a shorter
// len: kind, owner, descriptor, inner tag and depth stay those of the
// source, and the shared Header is never written. Its count is at least
// two while a window is live (the worker root, plus the caller's slot or,
// for a borrowed caller slot, the upstream owner pinning it), so any
// update in a kernel copies. Array elements are decoded by the address of a private
// descriptor only. A Slot array keeps its literal site's descriptor (or
// none), so any other address is a plain Slot array. Numeric options and
// text selections index side tables from the owner base and keep the
// logical copy below, as do text options and all other kinds.
static int windowed(Slot xs) {
    const Header *h = xs.owner;
    if (!h) return 0;
    if (xs.kind == BYTE_ARRAY) return h->stride == 1;
    if (xs.kind != ARRAY) return 0;
    const char *d = h->descriptor;
    if (d == int_lanes || d == wide_lanes) return h->stride == sizeof(int64_t);
    if (d == bool_lanes) return h->stride == sizeof(uint8_t);
    if (d == narrow_lanes || d == f32_lanes) return h->stride == sizeof(float);
    if (d == complex_lanes) return h->stride == sizeof(ComplexPair);
    return h->stride == sizeof(Slot) && d != opt_int && d != opt_bool && d != opt_float &&
           d != opt_text && d != selected_text && d != short_text && d != hash_tree &&
           d != hash_node;
}

#ifdef _WIN32
static unsigned __stdcall array_thread(void *arg) {
    run_range(arg);
    return 0;
}
#else
static void *array_thread(void *arg) {
    run_range(arg);
    return NULL;
}
#endif

static size_t join_ranges(Worker *workers, size_t width) {
#ifdef _WIN32
    HANDLE handles[MAXIMUM_WAIT_OBJECTS];
    DWORD count = 0;
    for (size_t i = 0; i < width; ++i) {
        uintptr_t h = _beginthreadex(NULL, 16 << 20, array_thread, workers + i,
                                     STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
        if (h) handles[count++] = (HANDLE)h;
        else run_range(workers + i);
    }
    if (count && WaitForMultipleObjects(count, handles, TRUE, INFINITE) == WAIT_FAILED)
        for (DWORD i = 0; i < count; ++i) WaitForSingleObject(handles[i], INFINITE);
    for (DWORD i = 0; i < count; ++i) CloseHandle(handles[i]);
    return count;
#else
    pthread_attr_t attr;
    int init = !pthread_attr_init(&attr);
    if (init) pthread_attr_setstacksize(&attr, 16 << 20);
    for (size_t i = 0; i < width; ++i) {
        Worker *w = workers + i;
        w->started = !pthread_create(&w->thread, init ? &attr : NULL, array_thread, w);
        if (!w->started) run_range(w);
    }
    if (init) pthread_attr_destroy(&attr);
    size_t count = 0;
    for (size_t i = 0; i < width; ++i) {
        if (workers[i].started) {
            pthread_join(workers[i].thread, NULL);
            ++count;
        }
    }
    return count;
#endif
}

U shiki_rt_parallel(Context *ctx, Frame *parent, const Site *call,
                    Kernel kernel, Counts *counts) {
    Slot xs = parent->slots[call->ids[0]], f = parent->slots[call->ids[1]];
    size_t n = xs.u.len;
    if (in_worker || failed || n < 512)
        return kernel(ctx, parent, call, NULL, counts);
#ifdef _WIN32
    SYSTEM_INFO info;
    GetSystemInfo(&info);
    long cpus = (long)info.dwNumberOfProcessors;
#else
    long cpus = sysconf(_SC_NPROCESSORS_ONLN);
#endif
    size_t blocks = (n + 255) / 256;
    size_t width = cpus > 64 ? 64 : cpus > 1 ? (size_t)cpus : 1;
    if (width > blocks) width = blocks;
    Worker *workers = width > 1 ? rt_calloc(counts, width, sizeof(Worker)) : NULL;
    if (!workers) return kernel(ctx, parent, call, NULL, counts);

    // Prepare independent frame chains before starting any worker. Shared
    // immutable descendants use atomic RC and the normal copy-on-write path.
    // Each root owns its range: a window pin or a fresh logical copy. The
    // teardown below releases both alike, whether or not its worker ran.
    U status = 0;
    int window = windowed(xs);
    size_t copied = 0, copies = 0;
    for (size_t i = 0; i < width; ++i) {
        Worker *w = workers + i;
        size_t start = (i * blocks / width) * 256;
        size_t end = i + 1 == width ? n : ((i + 1) * blocks / width) * 256;
        w->kernel = kernel;
        w->ctx = *ctx;
        w->ctx.user = counts ? &w->counts : NULL;
        w->prefix = callers;
        Site params = {3, call->span, 0, 0};
        w->root = shiki_rt_frame(ctx, NULL, NULL, w->ctx.user, &params);
        if (!w->root) { status = 1; break; }
        if (window) {
            Slot part = retain(w->root, xs);
            part.ptr = (const char *)xs.ptr + start * lane_width(xs);
            part.u.len = end - start;
            w->root->slots[0] = part;
        } else {
            Header *h = allocate(w->root, end - start, sizeof(Slot));
            if (!h) { status = report(ctx, call, 7, "allocation failed"); break; }
            h->len = end - start;
            if (counts) w->counts.copy_bytes += h->len * sizeof(Slot);
            h->depth = depth(xs);
            for (size_t j = start; j < end; ++j)
                h->fields[j - start] = retain(w->root, logical_field(xs, j));
            w->root->slots[0] = (Slot){.kind=ARRAY, .owner=h, .ptr=h->fields, .u.len=h->len};
            copied += h->len * sizeof(Slot);
            ++copies;
        }
        w->root->slots[1] = retain(w->root, f);
    }
    if (!status) {
        size_t joined = join_ranges(workers, width);
        if (counts) counts->worker_count += width;
        // Input preparation only; kernels and the result join add their own
        // copy_bytes, so these totals are kept apart from the worker counts.
        if (counts && getenv("SHIKI_NATIVE_COUNTS"))
            fprintf(stderr, "parallel_workers=%zu\nparallel_input=%s input_allocs=%zu input_bytes=%zu\n",
                    joined, window ? "window" : "copy", copies, copied);
        size_t len = 0;
        U d = 1;
        // Every thread has stopped. First failing range wins, irrespective
        // of completion time. Keep its owned message and frame snapshot.
        for (size_t i = 0; i < width; ++i) {
            Worker *w = workers + i;
            if (w->status) {
                pending = w->trap;
                w->trap.message = NULL;
                failed = status = 1;
                break;
            }
            Slot part = w->root->slots[2];
            len += part.u.len;
            if (depth(part) > d) d = depth(part);
        }
        if (!status) {
            Header *h = allocate(parent, len, sizeof(Slot));
            if (!h) status = report(ctx, call, 7, "allocation failed");
            else {
                h->depth = d;
                if (counts) counts->copy_bytes += len * sizeof(Slot);
                for (size_t i = 0; i < width; ++i) {
                    Slot part = workers[i].root->slots[2];
                    for (size_t j = 0; j < part.u.len; ++j)
                        h->fields[h->len++] = retain(parent, logical_field(part, j));
                }
                parent->slots[call->dst] = (Slot){.kind=ARRAY, .owner=h, .ptr=h->fields, .u.len=len};
            }
        }
    }
    for (size_t i = 0; i < width; ++i) {
        Worker *w = workers + i;
        free(w->trap.message);
        if (w->root) shiki_rt_finish(w->root, NULL, NULL, NULL, UINT32_MAX, 0);
        if (counts) merge_counts(counts, &w->counts);
    }
    free(workers);
    const unsigned char *moves = (const unsigned char *)(call->ids + call->n);
    for (U i = 0; i < call->n; ++i)
        if (moves[i] == 1) release(parent, &parent->slots[call->ids[i]]);
    return status;
}
#endif
