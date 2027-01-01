// ADR 0327, issue #614. A kernel is a compiled Core function, with the same
// slot ABI as any other direct call. It maps, filters or folds one range of
// the input and returns an array in source order. Ranges of a reduction
// start at multiples of 256, ranges of a map or filter anywhere.
#ifdef SHIKI_PARALLEL
#include <limits.h>
#ifdef _WIN32
#include <process.h>
static size_t data_online(void) {
    SYSTEM_INFO info;
    GetSystemInfo(&info);
    return info.dwNumberOfProcessors;
}
#else
#include <pthread.h>
#include <time.h>
#endif

typedef U (*Kernel)(Context *, Frame *, const Site *, int64_t *, Counts *);

// `call->imm` of a map or filter.
enum { ELEMENTWISE = 1, LEAF = 256 };
// A shorter sample measures the clock and the frame, not the callback.
enum { SAMPLE_NS = 5000 };
// Work that pays for starting one thread. SHIKI_DATA_GRAIN_NS overrides it;
// 0 splits at once into ranges of whole leaves, which only tests want. Text
// that is not a decimal number in range keeps the default.
enum { GRAIN_NS = 10000 };
static size_t data_grain; // the setting + 1, or 0 until first read

static size_t grain_ns(void) {
    size_t grain = data_load(&data_grain);
    if (!grain) {
        const char *text = getenv("SHIKI_DATA_GRAIN_NS");
        char *end = NULL;
        // strtoul accepts a sign and blanks, and answers ULONG_MAX on overflow.
        unsigned long n = text && *text >= '0' && *text <= '9' ? strtoul(text, &end, 10) : 0;
        grain = (end && !*end && n < ULONG_MAX ? (size_t)n : GRAIN_NS) + 1;
        data_store(&data_grain, grain);
    }
    return grain - 1;
}

typedef struct {
    size_t start;
    Slot out;
} Part;

// Shared by the caller and its helpers until the caller has joined them.
typedef struct {
    Kernel kernel;
    const Site *call;
    Slot xs;
    const U *prefix;
    size_t n, unit;
    int window;
    size_t next;    // first element that nobody has claimed
    size_t grain;   // elements per claim, a multiple of `unit`
    size_t stopped; // a range failed
} Section;

typedef struct {
    Section *section;
    Context ctx;
    Counts counts;
    Frame *root;
    Part *parts;    // ascending
    size_t count, capacity;
    size_t taken;   // elements of the last claim
    size_t copies, copied;
    Pending trap;
    U status;
    size_t failed_at;
#ifdef _WIN32
    HANDLE thread;
#else
    pthread_t thread;
#endif
} Worker;

static int64_t data_clock(void) {
#ifdef _WIN32
    LARGE_INTEGER t, hz;
    QueryPerformanceFrequency(&hz);
    QueryPerformanceCounter(&t);
    return t.QuadPart / hz.QuadPart * 1000000000 +
           t.QuadPart % hz.QuadPart * 1000000000 / hz.QuadPart;
#else
    struct timespec t;
#ifdef CLOCK_UPTIME_RAW
    clock_gettime(CLOCK_UPTIME_RAW, &t); // Darwin's CLOCK_MONOTONIC steps by 1 us.
#else
    clock_gettime(CLOCK_MONOTONIC, &t);
#endif
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
#endif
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
    if (xs.kind == BYTE_ARRAY) return description(h)->stride == 1;
    if (xs.kind != ARRAY) return 0;
    Storage d = storage(h);
    if (compact(d)) return 1;
    if (d == int_lanes || d == char_lanes || d == wide_lanes) return description(h)->stride == sizeof(int64_t);
    if (d == bool_lanes) return description(h)->stride == sizeof(uint8_t);
    if (d == narrow_lanes || d == f32_lanes) return description(h)->stride == sizeof(float);
    if (d == complex_lanes) return description(h)->stride == sizeof(ComplexPair);
    return description(h)->stride == sizeof(Slot) && d != opt_int && d != opt_bool && d != opt_float &&
           d != opt_text && d != selected_text && d != short_text && d != hash_tree &&
           d != hash_node;
}

// Point slot 0 of the worker at one range. The window keeps its reference.
static int range_input(Worker *w, size_t start, size_t end) {
    Section *s = w->section;
    Slot *in = &w->root->slots[0];
    if (s->window) {
        if (!in->owner) *in = retain(w->root, s->xs);
        in->ptr = (const char *)s->xs.ptr + start * lane_width(s->xs);
        in->u.len = end - start;
        return 1;
    }
    release(w->root, in);
    Header *h = allocate(w->root, end - start, sizeof(Slot));
    if (!h) return 0;
    h->depth = depth(s->xs);
    for (size_t j = start; j < end; ++j)
        h->fields[h->len++] = retain(w->root, logical_field(s->xs, j));
    *in = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
    if (w->root->counts) w->root->counts->copy_bytes += h->len * sizeof(Slot);
    w->copied += h->len * sizeof(Slot);
    ++w->copies;
    return 1;
}

// Compiled failure edges release frames and return a nonzero status. Never
// unwind through generated code (it has no Windows unwind tables).
static int range_run(Worker *w, size_t start, size_t end) {
    // The root pins the range and callback through both continuations.
    // Only compiled parameters with a verified entry borrow accept this.
    static const struct {
        int64_t imm;
        Span span;
        U dst, n, ids[2];
        unsigned char moves[4];
    } call = {0, {0, 0, 0}, 2, 2, {0, 1}, {2, 2, 0, 0}};
    if (!range_input(w, start, end)) return !report(&w->ctx, w->section->call, 7, "allocation failed");
    return !w->section->kernel(&w->ctx, w->root, (const Site *)&call, NULL, w->root->counts);
}

// Claim the next range and compute it. Claims ascend, so when a range fails
// every earlier one has been claimed and will finish: the smallest failing
// range is the same for any number of threads.
static int range_step(Worker *w) {
    Section *s = w->section;
    if (data_load(&s->stopped)) return 0;
    size_t grain = data_load(&s->grain), start = data_add(&s->next, grain);
    if (start >= s->n) return 0;
    size_t end = grain < s->n - start ? start + grain : s->n;
    int ok = 1;
    if (w->count == w->capacity) {
        size_t n = w->capacity ? 2 * w->capacity : 8;
        Part *more = rt_realloc(w->root->counts, w->parts, n * sizeof(Part));
        if (more) {
            w->parts = more;
            w->capacity = n;
        } else ok = !report(&w->ctx, s->call, 7, "allocation failed");
    }
    if (ok && range_run(w, start, end)) {
        w->parts[w->count++] = (Part){start, take(&w->root->slots[2])};
        w->taken = end - start;
        return 1;
    }
    w->status = 1;
    w->failed_at = start;
    data_store(&s->stopped, 1);
    return 0;
}

static void help(Worker *w) {
    // The leaf writes its own caller at depth - 1 on every thread.
    if (w->ctx.depth > 1) memcpy(callers, w->section->prefix, (w->ctx.depth - 1) * sizeof(U));
    cache_begin();
    while (range_step(w)) {}
    cache_end();
    w->trap = pending; // The thread ends here, and its TLS with it.
}
#ifdef _WIN32
static unsigned __stdcall array_thread(void *arg) {
    help(arg);
    return 0;
}
#else
static void *array_thread(void *arg) {
    help(arg);
    return NULL;
}
#endif

// The caller goes on in its own frames and counters, a helper gets new ones.
static int worker_open(Context *ctx, Frame *parent, Counts *counts, Worker *w, Section *s, Slot f) {
    static const Site params = {3, {0, 0, 0}, 0, 0};
    w->section = s;
    w->ctx = *ctx;
    w->ctx.limit = 0; // different TLS and possibly a cancellation request
    w->ctx.callers = NULL;
    w->ctx.user = counts;
    w->root = shiki_rt_frame(ctx, parent, NULL, w->ctx.user, &params);
    if (!w->root) return 0;
    w->root->slots[1] = retain(w->root, f);
    return 1;
}

// Each helper thread counts as one worker until it is joined.
static int worker_start(Worker *w) {
    start_workers();
#ifdef _WIN32
    w->thread = (HANDLE)_beginthreadex(NULL, 16 << 20, array_thread, w,
                                       STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    int ok = w->thread != NULL;
#else
    pthread_attr_t attr;
    int ok = !pthread_attr_init(&attr);
    if (ok) {
        ok = !pthread_attr_setstacksize(&attr, 16 << 20) &&
             !pthread_create(&w->thread, &attr, array_thread, w);
        pthread_attr_destroy(&attr);
    }
#endif
    if (!ok) stop_workers();
    return ok;
}
static void worker_join(Worker *w) {
#ifdef _WIN32
    WaitForSingleObject(w->thread, INFINITE);
    CloseHandle(w->thread);
#else
    pthread_join(w->thread, NULL);
#endif
    stop_workers();
}

// Private descriptors of lanes that own no other object.
static int dense(Storage d) {
    return d == int_lanes || d == bool_lanes || d == char_lanes || d == wide_lanes ||
           d == narrow_lanes || d == f32_lanes || d == complex_lanes;
}
static int is_double(Storage d) { return d == wide_lanes || d == narrow_lanes; }

// Concatenate the parts in input order, `parts` of all workers together.
// Dense lanes stay dense, as in a serial call: boxing each lane into a Slot
// used to cost more than most callbacks.
static int concat(Frame *f, Worker *workers, size_t width, size_t parts, Slot *out) {
    size_t cursor[DATA_THREADS] = {0}, len = 0, filled = 0;
    Slot *only = NULL;
    Storage lanes = SLOT_STORAGE;
    int packed = 1;
    U d = 1;
    for (size_t i = 0; i < width; ++i) {
        for (size_t k = 0; k < workers[i].count; ++k) {
            Slot *part = &workers[i].parts[k].out;
            if (depth(*part) > d) d = depth(*part);
            if (!only || !only->u.len) only = part;
            if (!part->u.len) continue;
            Storage desc = part->kind == ARRAY ? storage(part->owner) : SLOT_STORAGE;
            if (!filled++) lanes = desc;
            else if (desc != lanes) {
                if (is_double(desc) && is_double(lanes)) lanes = wide_lanes;
                else packed = 0;
            }
            len += part->u.len;
        }
    }
    if (filled < 2 && only) {
        *out = take(only);
        return 1;
    }
    packed = packed && dense(lanes);
    size_t stride = !packed ? sizeof(Slot) : lanes == bool_lanes ? sizeof(uint8_t) :
        lanes == narrow_lanes || lanes == f32_lanes ? sizeof(float) :
        lanes == complex_lanes ? sizeof(ComplexPair) : sizeof(int64_t);
    Header *h = allocate(f, len, stride);
    if (!h) return 0;
    h->depth = packed ? (lanes == complex_lanes ? 2 : 1) : d;
    if (packed) h->desc->storage = lanes;
    if (f->counts) f->counts->copy_bytes += len * stride;
    size_t at = 0;
    for (size_t k = 0; k < parts; ++k) {
        // Each worker's parts ascend: the next one leads some worker's list.
        size_t best = width;
        for (size_t i = 0; i < width; ++i)
            if (cursor[i] < workers[i].count &&
                (best == width || workers[i].parts[cursor[i]].start <
                                      workers[best].parts[cursor[best]].start)) best = i;
        Slot *part = &workers[best].parts[cursor[best]++].out;
        size_t n = part->u.len;
        Header *owner = part->owner;
        if (!n) continue;
        if (packed && storage(owner) == lanes) {
            memcpy((char *)h->fields + at * stride, part->ptr, n * stride);
        } else if (packed) {
            for (size_t i = 0; i < n; ++i) write_real(h, at + i, real_at(*part, i).word);
        } else if (part->kind == ARRAY && windowed(*part) && !compact(storage(owner)) && !dense(storage(owner)) &&
                   unique(owner) && part->ptr == owner->fields && owner->len == n) {
            // Nobody else sees this array: move its elements.
            memcpy(h->fields + at, owner->fields, n * sizeof(Slot));
            owner->len = 0;
            h->len = at + n;
        } else {
            for (size_t i = 0; i < n; ++i)
                h->fields[h->len++] = retain(f, logical_field(*part, i));
        }
        at += n;
    }
    *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = len};
    return 1;
}

static size_t round_up(double items, const Section *s, size_t left) {
    if (items >= (double)left) return (left + s->unit - 1) / s->unit * s->unit;
    size_t n = items < 1 ? 1 : (size_t)items;
    return (n + s->unit - 1) / s->unit * s->unit;
}

// Shrink claims with the remaining work so a costly tail can still
// spread across the workers. The time sample bounds scheduling overhead.
static size_t measured_grain(const Section *s, size_t width, size_t left, size_t taken, double each) {
    double items = width > 1 ? (double)left / 8 / (double)width : 8 * (double)taken;
    double most = 1e6 / each, least = 2 * SAMPLE_NS / each;
    if (width == 1 && items > most) items = most;
    if (items < least) items = least;
    return round_up(items, s, left ? left : 1);
}

U shiki_rt_parallel(Context *ctx, Frame *parent, const Site *call,
                    Kernel kernel, Counts *counts) {
    Slot xs = parent->slots[call->ids[0]], f = parent->slots[call->ids[1]];
    size_t n = xs.u.len, unit = call->imm == ELEMENTWISE ? 1 : LEAF;
    // Without a free CPU now, a longer input may still get one on the way.
    if (failed || n < 2 * unit || data_width() < 2 ||
        (n < 2 * LEAF && !data_share(0, data_load(&data_leased))))
        return kernel(ctx, parent, call, NULL, counts);
    size_t cost = grain_ns();

    // The caller is worker 0. It computes growing ranges and, after each,
    // compares the measured work ahead with the cost of a thread. Light or
    // short inputs therefore never leave this thread, whatever their length.
    Section s = {.kernel = kernel, .call = call, .xs = xs, .prefix = callers,
                 .n = n, .unit = unit, .grain = unit, .window = windowed(xs)};
    Worker self = {0}, *workers = &self;
    if (!worker_open(ctx, parent, counts, &self, &s, f)) return 1;
    size_t width = 1, room = 1;
    U status = 0;
    double each = 0; // measured nanoseconds per element
    if (!cost) {
        size_t blocks = (n + LEAF - 1) / LEAF, all = data_share(0, data_load(&data_leased)) + 1;
        if (all > blocks) all = blocks;
        s.grain = (blocks + all - 1) / all * LEAF;
    } else if (unit > 1) {
        // Folding a few elements twice is cheaper than folding a whole leaf
        // of slow ones alone. The callback is pure, and a failure here is
        // the failure of the first leaf.
        enum { PROBE = 8 };
        int64_t t = data_clock();
        status = !range_run(&self, 0, PROBE);
        t = data_clock() - t;
        release(self.root, &self.root->slots[2]);
        if (t >= SAMPLE_NS) each = (double)t / PROBE;
    }
    int spawning = !status;
#ifdef SHIKI_TASKS
    // Helpers see the request of this task but only this thread consumes it,
    // after joining them.
    U *request = task_resuming ? NULL : task_cancel;
#endif
    while (!status) {
        size_t next = data_load(&s.next), left = next < n ? n - next : 0;
        double ahead = each * (double)left;
        size_t want = width;
        if (!cost) want = DATA_THREADS;
        // Starting w threads costs w grains and leaves 1/w of the work.
        else while (want < DATA_THREADS && (double)(want + 1) * (double)(want + 1) * (double)cost <= ahead)
            ++want;
        if (want > (left + unit - 1) / unit) want = (left + unit - 1) / unit;
        if (!cost && want > (left + s.grain - 1) / s.grain) want = (left + s.grain - 1) / s.grain;
        while (spawning && width < want && (room == 1 || width < room) && data_lease(width - 1)) {
            if (room == 1) {
                room = data_width();
                Worker *all = rt_calloc(counts, room, sizeof(Worker));
                if (!all) { data_return(1); spawning = 0; break; }
                all[0] = self;
                workers = all;
            }
            Worker *w = workers + width;
            if (!worker_open(ctx, NULL, counts ? &w->counts : NULL, w, &s, f)) {
                // Fewer threads can still do all of the work.
                if (counts) merge_counts(counts, &w->counts);
                memset(w, 0, sizeof *w);
                free(pending.message);
                pending = (Pending){0};
                failed = 0;
                data_return(1);
                spawning = 0;
                break;
            }
#ifdef SHIKI_TASKS
            if (request) w->ctx.cancel = request;
#endif
            if (cost && width == 1) data_store(&s.grain, round_up((double)left / 8 / (double)want, &s, left));
            if (!worker_start(w)) {
                shiki_rt_finish(w->root, NULL, NULL, NULL, UINT32_MAX, 0);
                if (counts) merge_counts(counts, &w->counts);
                memset(w, 0, sizeof *w);
                data_return(1);
                spawning = 0;
                break;
            }
            ++width;
        }
        if (cost && each > 0) {
            data_store(&s.grain, measured_grain(&s, width, left, workers->taken, each));
        } else if (cost && workers->taken) {
            data_store(&s.grain, round_up(8 * (double)workers->taken, &s, left ? left : 1));
        }
#ifdef SHIKI_TASKS
        // While a resumed task walks back (no `request`), task_cancel stays:
        // the poll of startup.c ignores it until the task has arrived.
        if (width > 1 && request) {
            workers->ctx.cancel = request;
            task_cancel = NULL;
        }
#endif
        int64_t t = data_clock();
        int more = range_step(workers);
        t = data_clock() - t;
#ifdef SHIKI_TASKS
        if (width > 1 && request) task_cancel = request;
#endif
        if (!more) break;
        if (t >= SAMPLE_NS) each = (double)t / (double)workers->taken;
    }

    // Every helper has ended after this loop. The first failing range wins,
    // irrespective of completion time. Keep its owned message and frames.
    for (size_t i = 1; i < width; ++i) worker_join(workers + i);
    data_return(width - 1);
    if (workers->status) {
        workers->trap = pending;
        pending = (Pending){0};
        failed = 0;
    }
    Worker *first = NULL;
    size_t parts = 0, copies = 0, copied = 0;
    for (size_t i = 0; i < width; ++i) {
        Worker *w = workers + i;
        if (w->status && (!first || w->failed_at < first->failed_at)) first = w;
        parts += w->count;
        copies += w->copies;
        copied += w->copied;
    }
#ifdef SHIKI_TASKS
    if (width > 1 && request && !failed && (!first || !strcmp(first->trap.code, "SHK-R009")) &&
        shiki_rt_poll(ctx)) {
        status = 1;
        first = NULL;
    }
#endif
    if (first) {
        pending = first->trap;
        first->trap.message = NULL;
        failed = status = 1;
    }
    if (width > 1 && counts) {
        counts->worker_count += width;
        // Input preparation only; kernels and the result add their own
        // copy_bytes, so these totals are kept apart from the worker counts.
        if (getenv("SHIKI_NATIVE_COUNTS"))
            fprintf(stderr, "parallel_workers=%zu parts=%zu\nparallel_input=%s input_allocs=%zu input_bytes=%zu\n",
                    width, parts, s.window ? "window" : "copy", copies, copied);
    }
    Slot out = {0};
    if (!status && !concat(parent, workers, width, parts, &out))
        status = report(ctx, call, 7, "allocation failed");
    for (size_t i = width; i-- > 0;) {
        Worker *w = workers + i;
        free(w->trap.message);
        for (size_t k = 0; k < w->count; ++k) release(w->root, &w->parts[k].out);
        free(w->parts);
        shiki_rt_finish(w->root, i ? NULL : parent, NULL, NULL, UINT32_MAX, 0);
        if (i && counts) merge_counts(counts, &w->counts);
    }
    if (workers != &self) free(workers);
    // The result may take the slot of a moved input.
    const unsigned char *moves = (const unsigned char *)(call->ids + call->n);
    for (U i = 0; i < call->n; ++i)
        if (moves[i] == 1) release(parent, &parent->slots[call->ids[i]]);
    if (!status) parent->slots[call->dst] = out;
    return status;
}
#endif
