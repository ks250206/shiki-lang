// ADR 0275. Compiled once per runtime version and host by the C driver.
#include <stdint.h>
#include <time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
// winnt.h typedefs BOOLEAN, also a slot tag.
#define BOOLEAN WinBoolean
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#undef BOOLEAN
#undef TEXT
#include <io.h>
#include <fcntl.h>
#define terminal() _isatty(2)
#else
#include <unistd.h>
#define terminal() isatty(2)
#endif

typedef struct {
    Span span;
    U line, column, end_line, end_column;
    U path, json_path, name, json_name;
} Location;
extern const struct {
    U version, slots, frames, sites;
    Location rows[];
} shiki_program_frames;

extern U shiki_program_main(Context *, int64_t *);

#define table shiki_program_frames
#ifdef SHIKI_PARALLEL
#ifdef _MSC_VER
#define SHIKI_TLS __declspec(thread)
#else
#define SHIKI_TLS __thread
#endif
#ifdef SHIKI_TASKS
// The cancellation request of the task this thread runs, and whether the
// task consumed it.
static SHIKI_TLS U *task_cancel;
static SHIKI_TLS int task_stopped;
// Set while a resumed task walks back to the operation it waits for. Its
// coroutines have not entered the scopes of that operation again, so a
// request stays pending until shiki_rt_task performs it.
static SHIKI_TLS int task_resuming;
static void task_finish(Counts *);
// The task unwinds: what it waited for is gone before its cleanups run.
static void task_interrupted(void);
#ifdef _WIN32
#define LOCK SRWLOCK
#define LOCK_INIT SRWLOCK_INIT
#define lock(l) AcquireSRWLockExclusive(l)
#define unlock(l) ReleaseSRWLockExclusive(l)
#else
#include <pthread.h>
#define LOCK pthread_mutex_t
#define LOCK_INIT PTHREAD_MUTEX_INITIALIZER
#define lock(l) pthread_mutex_lock(l)
#define unlock(l) pthread_mutex_unlock(l)
#endif
#ifdef _MSC_VER
#define consume(p) _InterlockedExchange((volatile long *)(p), 0)
#else
#define consume(p) (__atomic_load_n(p, __ATOMIC_RELAXED) && __atomic_exchange_n(p, 0, __ATOMIC_ACQUIRE))
#endif
#endif
#else
#define SHIKI_TLS
#endif
// Array workers read the request of the task that started them (#614). This
// runs on every loop edge, so it must not write to the shared flag.
#if defined(SHIKI_TASKS) && defined(_MSC_VER)
#define requested(p) ReadNoFence((const volatile LONG *)(p))
#elif defined(SHIKI_TASKS)
#define requested(p) __atomic_load_n(p, __ATOMIC_RELAXED)
#else
#define requested(p) (*(const volatile U *)(p))
#endif
static SHIKI_TLS U callers[DEPTH], ticks;
static U timeout_ms, entry;
static clock_t started;
U shiki_rt_poll(Context *);
#define NO_FRAME UINT32_MAX // a poll that enters no function
static int json, trace, full;
static SHIKI_TLS int failed;
static const char *str(U offset) { return (const char *)&table + offset; }

static void put_json_str(const char *s, size_t n) {
    fputc('"', stderr);
    for (size_t i = 0; i < n; ++i) {
        unsigned char c = (unsigned char)s[i];
        switch (c) {
        case '"': fputs("\\\"", stderr); break;
        case '\\': fputs("\\\\", stderr); break;
        case '\b': fputs("\\b", stderr); break;
        case '\f': fputs("\\f", stderr); break;
        case '\n': fputs("\\n", stderr); break;
        case '\r': fputs("\\r", stderr); break;
        case '\t': fputs("\\t", stderr); break;
        default:
            if (c < 0x20) fprintf(stderr, "\\u%04x", (unsigned)c);
            else fputc(c, stderr);
        }
    }
    fputc('"', stderr);
}

static const char *diagnostic_code(U trap_code) {
    switch (trap_code) {
    case 1: return "SHK-R001"; // Overflow
    case 2: return "SHK-R002"; // DivideByZero
    case 3: return "SHK-R007"; // Bounds
    case 4: case 5: return "SHK-R005"; // ValueDepth, CallDepth
    case 6: return "SHK-R009"; // Cancelled
    case 8: return "SHK-R006"; // Host
    case 9: return "SHK-R003"; // Explicit
    case 11: return "SHK-E001"; // Unhandled user operation
    case 10: return "SHK-R004"; // Contract
    default: return "SHK-B002"; // Allocation (7), unknown
    }
}

// Keep the first diagnostic across cleanup calls. Their own call sites can
// overwrite callers[], and a bounds message lives only for the duration of trap.
typedef struct {
    U count, frames[LIMIT];
    char code[16];
    const Location *loc;
    char *message;
    size_t len;
} Pending;
static SHIKI_TLS Pending pending;

// How to grant an operation that the policy denied. The CLI appends the same
// text to a diagnostic (permission_hint in crates/shiki-cli/src/main.rs).
static const char *permission_hint(const char *msg, size_t len) {
    static const char DENIED[] = "permission denied: ";
    static const struct { const char *family, *hint; } HINTS[] = {
        {"Fs", "; pass --policy FILE with files.root and files.allow"},
        {"FileLines", "; pass --policy FILE with files.root and files.allow"},
        {"CsvRecords", "; pass --policy FILE with files.root and files.allow"},
        {"Hdf5", "; pass --policy FILE with files.root and files.allow"},
        {"Image", "; pass --policy FILE with files.root and files.allow"},
        {"Env", "; pass --policy FILE with environment"},
        {"Process", "; pass --policy FILE with processes"},
        {"Http", "; pass --policy FILE with network, or https_hosts for https:// destinations"},
        {"Tcp", "; pass --policy FILE with network"},
        {"Udp", "; pass --policy FILE with network"},
        {"Dns", "; pass --policy FILE with network"},
        {"HTTP", "; pass --policy FILE with network"},
        {"TLS", "; pass --policy FILE with network"},
        {"WebSocket", "; pass --policy FILE with network"},
        {"Http3", "; pass --policy FILE with network"},
    };
    const size_t skip = sizeof DENIED - 1;
    for (size_t i = 0; i + skip <= len; ++i) {
        if (memcmp(msg + i, DENIED, skip)) continue;
        msg += i + skip;
        len -= i + skip;
        size_t n = 0;
        while (n < len && msg[n] != '.' && msg[n] != ' ') ++n;
        for (size_t k = 0; k < sizeof HINTS / sizeof *HINTS; ++k)
            if (strlen(HINTS[k].family) == n && !memcmp(HINTS[k].family, msg, n)) return HINTS[k].hint;
        return "; grant it with --policy FILE";
    }
    return "";
}

static U fail(Counts *counts, U count, U id, const Location *loc, const char *code, const char *msg, size_t len) {
    if (failed) return 1;
    failed = 1;
    pending.count = count;
    pending.frames[0] = id;
    for (U i = 1; i < count && i < LIMIT; ++i)
        pending.frames[i] = callers[count - i - 1];
    pending.loc = loc;
    if (!strcmp(code, "SHK-R003") && len >= 9 && !memcmp(msg, "SHK-R", 5) &&
        msg[5] >= '0' && msg[5] <= '9' &&
        msg[6] >= '0' && msg[6] <= '9' &&
        msg[7] >= '0' && msg[7] <= '9' && msg[8] == ' ') {
        memcpy(pending.code, msg, 8);
        pending.code[8] = '\0';
        msg += 9;
        len -= 9;
    } else {
        snprintf(pending.code, sizeof pending.code, "%s", code);
    }
    const char *hint = permission_hint(msg, len);
    size_t extra = strlen(hint);
    pending.message = rt_malloc(counts, len + extra ? len + extra : 1);
    if (pending.message) {
        rt_copy(counts, pending.message, msg, len);
        memcpy(pending.message + len, hint, extra);
        pending.len = len + extra;
    }
    return 1;
}

#ifdef SHIKI_MAIN_RESULT
static void check_main_result(Counts *counts, Slot v) {
    if (v.word != 1) return;
    Sink sink = {.counts = counts};
    if (show(&sink, project(v, 0)) && !sink.failed)
        fail(counts, 1, entry, &table.rows[entry], "SHK-R011", (const char *)sink.buffer, sink.used);
    else
        fail(counts, 1, entry, &table.rows[entry], "SHK-B002", "allocation failed", 17);
    free(sink.buffer);
}
#elif defined(SHIKI_MAIN_OPTION)
static void check_main_result(Counts *counts, Slot v) {
    if (v.kind == NICHE_OPT ? !v.inner : !v.word)
        fail(counts, 1, entry, &table.rows[entry], "SHK-R011", "main returned None", 18);
}
#endif

static void emit_failure(void) {
    U count = pending.count;
    const char *code = pending.code;
    const Location *loc = pending.loc;
    const char *msg = pending.message ? pending.message : "allocation failed";
    size_t len = pending.message ? pending.len : strlen(msg);
    if (json) {
        fputc('{', stderr);
    } else {
        fprintf(stderr, "%s:%u:%u: error[%s]: ",
                str(loc->path), loc->line, loc->column, code);
        fwrite(msg, 1, len, stderr);
        fputc('\n', stderr);
    }
    if (trace && strcmp(code, "SHK-R009") && (json || full || count > 1)) {
        fputs(json ? "\"backtrace\":[" : "stack backtrace:\n", stderr);
        for (U i = 0; i < count && i < LIMIT; ++i) {
            const Location *frame = &table.rows[pending.frames[i]];
            const Location *at = i ? frame : loc;
            if (json) {
                fprintf(stderr, "%s{\"column\":%u,\"file\":%s,\"function\":%s,\"line\":%u}",
                        i ? "," : "", at->column, str(at->json_path), str(frame->json_name), at->line);
            } else {
                fprintf(stderr, "  %u: %s at %s:%u:%u\n", i, str(frame->name), str(at->path),
                        at->line, at->column);
            }
        }
        if (json) fputc(']', stderr);
        if (count > LIMIT)
            fprintf(stderr, json ? ",\"backtraceOmitted\":%u" : "  ... %u more frame(s) omitted\n",
                    count - LIMIT);
        if (json) fputc(',', stderr);
    }
    if (json) {
        fprintf(stderr, "\"code\":\"%s\",\"column\":%u,\"endColumn\":%u,\"endLine\":%u,"
                "\"line\":%u,\"message\":", code, loc->column, loc->end_column, loc->end_line, loc->line);
        put_json_str(msg, len);
        fprintf(stderr, ",\"schemaVersion\":1,\"severity\":\"error\","
                "\"span\":{\"endByte\":%u,\"file\":%s,\"startByte\":%u},\"suggestedFixes\":[]}\n",
                loc->span.end, str(loc->json_path), loc->span.start);
    }
    free(pending.message);
}

#if defined(SHIKI_TASKS) && (!defined(SHIKI_NO_CHECKED_ARRAY) || !defined(SHIKI_NO_JSON_DOM) || \
                             !defined(SHIKI_NO_JSON_QUOTE) || !defined(SHIKI_NO_REGEX_GROUPS) || \
                             !defined(SHIKI_NO_REGEX_SPAN) || !defined(SHIKI_NO_SORTED_BY_LOOKUP))
// A task without a fast entry limit may still pack if nothing stops it.
// Leave pending requests for the portable loop to consume at its original
// call site.
static int seq_can_pack(const Context *ctx) {
    return ctx->depth < DEPTH && !ctx->cancel && !timeout_ms &&
           (!task_cancel || !requested(task_cancel));
}
#endif

static U poll_call(Context *, U);

U shiki_rt_enter(Context *ctx, U id) {
    if (!ctx->depth) {
        entry = id;
        // With a limit, compiled code enters, leaves and polls without a call
        // here. A cancellation scope or a time limit of the program runs its
        // body as a task, whose context task_poll makes. Nothing can cancel
        // the context of the root, so its limit holds until it leaves.
        ctx->callers = callers;
        ctx->limit = ctx->cancel || timeout_ms ? 0 : DEPTH;
#ifdef SHIKI_TASKS
        if (task_cancel) ctx->limit = 0;
#endif
    }
    if (poll_call(ctx, id)) return 1;
    if (ctx->depth == DEPTH && !strcmp(str(table.rows[id].name), "<closure>"))
        return fail(ctx->user, DEPTH, ctx->frame, &table.rows[ctx->frame], "SHK-R005", "call depth limit exceeded", 25);
    if (ctx->depth) callers[ctx->depth - 1] = ctx->frame;
    if (ctx->depth == DEPTH)
        return fail(ctx->user, DEPTH + 1, id, &table.rows[id], "SHK-R005", "call depth limit exceeded", 25);
    ++ctx->depth;
    ctx->frame = id;
    return 0;
}

static U interrupted(Context *ctx, const char *text) {
#ifdef SHIKI_TASKS
    task_interrupted();
#endif
    return fail(ctx->user, 1, entry, &table.rows[entry], "SHK-R009", text, strlen(text));
}

// A helper of std.ffi is no cancellation point. It sits between a C call that
// created an object and the `defer` that releases it (ADR 0375).
#ifdef SHIKI_TASKS
static int bridges_c(U callee) {
    return callee != NO_FRAME && !strncmp(str(table.rows[callee].name), "std.ffi.", 8);
}
#endif

static U poll_call(Context *ctx, U callee) {
    (void)callee; // Only task-enabled programs inspect the callee.
    if (ctx->cancel && requested(ctx->cancel)) return interrupted(ctx, "cancelled");
#ifdef SHIKI_TASKS
    if (task_cancel && !task_resuming && !failed && requested(task_cancel) &&
        !bridges_c(callee) && consume(task_cancel)) {
        task_stopped = 1;
        return interrupted(ctx, "task cancelled");
    }
#else
    (void)callee;
#endif
    if (timeout_ms && !(++ticks % 1024) &&
        (double)(clock() - started) * 1000 / CLOCKS_PER_SEC >= timeout_ms) {
        char message[80];
        snprintf(message, sizeof message, "test timed out after %u ms", timeout_ms);
        return interrupted(ctx, message);
    }
    return 0;
}

U shiki_rt_poll(Context *ctx) { return poll_call(ctx, NO_FRAME); }

void shiki_rt_leave(Context *ctx, U previous) {
    if (!--ctx->depth) ctx->limit = 0;
    ctx->frame = previous;
}

U shiki_rt_trap(Context *ctx, const Trap *t) {
    for (U i = 0; i < table.frames + table.sites; ++i) {
        const Location *loc = &table.rows[i];
        if (loc->span.file == t->span.file && loc->span.start == t->span.start &&
            loc->span.end == t->span.end)
            return fail(ctx->user, ctx->depth, t->frame, loc, diagnostic_code(t->code), t->message, t->len);
    }
    fputs("missing native trap location\n", stderr);
    return 1;
}

#ifdef _WIN32
static int64_t bench_now(void) {
    LARGE_INTEGER t, hz;
    QueryPerformanceFrequency(&hz);
    QueryPerformanceCounter(&t);
    return (int64_t)((double)t.QuadPart * 1e9 / (double)hz.QuadPart);
}
#else
static int64_t bench_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
#endif

#ifndef SHIKI_BENCH
// On Linux wait4 can include the parent's pre-exec address space. Read
// the current executable's own high-water mark after stopping the timer.
static size_t image_peak_bytes(void) {
#ifdef __linux__
    FILE *file = fopen("/proc/self/status", "r");
    size_t kb = 0;
    if (file) {
        char line[256];
        while (fgets(line, sizeof(line), file))
            if (sscanf(line, "VmHWM: %zu kB", &kb) == 1) break;
        fclose(file);
    }
    return kb * 1024;
#else
    return 0;
#endif
}

#endif

#ifdef SHIKI_USER_HOST
static int host_start(int argc, char **argv);
static void host_finish(void);
static int host_exit = -1;
#endif

#ifdef SHIKI_EMBEDDED_STAGE2
int shiki_stage2_entry(void) {
    int argc = 0;
    char **argv = NULL;
#else
int main(int argc, char **argv) {
#endif
    Context ctx = {0};
    int64_t scratch;
    const char *format = getenv("SHIKI_DIAGNOSTIC_FORMAT");
    const char *bt = getenv("SHIKI_BACKTRACE");
#ifdef _WIN32
    _setmode(1, _O_BINARY);
    _setmode(2, _O_BINARY);
#endif
    json = (format && !strcmp(format, "json")) || (argc > 1 && !strcmp(argv[1], "--format=json"));
#ifdef SHIKI_USER_C
    // The guest argument suffix can never grant access to native code.
    // Match host_start's prefix-only grammar: [--format=json] [--policy FILE] [--].
    extern U shiki_user_c_policy(const char *);
    int i = 1;
    if (i < argc && !strcmp(argv[i], "--format=json")) ++i;
    if (i < argc && !strcmp(argv[i], "--policy")) {
        if (++i >= argc || shiki_user_c_policy(argv[i++])) {
            fputs(json ? "{\"code\":\"SHK-R006\",\"message\":\"invalid C policy\"}\n"
                       : "error[SHK-R006]: invalid C policy\n", stderr);
            return 1;
        }
    }
    if (i < argc && (!strcmp(argv[i], "--policy") || !strncmp(argv[i], "--policy=", 9))) {
        fputs(json ? "{\"code\":\"SHK-R006\",\"message\":\"invalid C policy\"}\n"
                   : "error[SHK-R006]: invalid C policy\n", stderr);
        return 1;
    }
#endif
    U found = shiki_program_abi_version;
    if (shiki_rt_check_abi(found)) found = table.version;
    U expected = SHIKI_RT_ABI_VERSION;
    if (shiki_rt_check_abi(found)) {
        expected = SHIKI_SLOT_VERSION;
        found = table.slots;
    }
    if (found != expected) {
        fprintf(stderr, json
            ? "{\"code\":\"SHK-B002\",\"message\":\"Shiki runtime ABI mismatch: expected %u, found %u\","
              "\"schemaVersion\":1,\"severity\":\"error\","
              "\"span\":{\"endByte\":0,\"file\":\"\",\"startByte\":0},\"suggestedFixes\":[]}\n"
            : "error[SHK-B002]: Shiki runtime ABI mismatch: expected %u, found %u\n",
            expected, found);
        return 1;
    }
    full = bt && !strcmp(bt, "full");
    trace = full || (bt && (!strcmp(bt, "1") || !strcmp(bt, "always"))) ||
            (!json && terminal() && (!bt || (strcmp(bt, "0") && strcmp(bt, "never"))));
    const char *deadline = getenv("SHIKI_NATIVE_TIMEOUT_MS");
    if (deadline) {
        timeout_ms = (U)strtoul(deadline, NULL, 10);
        started = clock();
    }
#ifdef SHIKI_USER_HOST
    if (!host_start(argc, argv)) return 2;
#endif
    const char *mode = getenv("SHIKI_NATIVE_COUNTS");
    Counts counts;
    if (mode) {
        memset(&counts, 0, sizeof(counts));
        ctx.user = &counts;
    }
#ifdef SHIKI_BENCH
    int budget = argc == 5 && !strcmp(argv[4], "--check-budget");
    if (argc != 4 && !budget) return 1;
#if defined(SHIKI_PARALLEL) || defined(SHIKI_USER_C)
    if (budget) {
        fputs("@budget requires synchronous single-threaded Native code without C imports\n", stderr);
        return 1;
    }
#endif
    int warmup = atoi(argv[2]), n = atoi(argv[3]);
    int automatic = n == 0;
    if (automatic) n = 1;
    U status = 0;
    for (int i = 0; i < warmup && !status; ++i)
        status = shiki_program_main(&ctx, &scratch);
    int64_t samples[10];
    for (int i = 0; i < 10 && !status;) {
        int64_t start = bench_now();
        for (int j = 0; j < n && !status; ++j)
            status = shiki_program_main(&ctx, &scratch);
        int64_t ns = bench_now() - start;
        if (ns < 1) ns = 1;
        if (automatic && n < 1000000) {
            if (ns >= 500000) automatic = 0;
            else {
                int factor = (int)(1000000 / ns);
                n *= factor > 16 ? 16 : factor;
                if (n > 1000000) n = 1000000;
            }
        } else samples[i++] = ns;
    }
    // ADR 0429. Isolate the probes from calibration, timed batches and
    // SHIKI_NATIVE_COUNTS. Each maximum belongs to one complete invocation.
    size_t allocs = 0, bytes = 0;
    int alloc_probe = 1, copy_probe = 1;
    if (budget) {
        for (int i = 1; i <= 10 && !status; ++i) {
            Counts probe = {0};
            ctx.user = &probe;
            status = shiki_program_main(&ctx, &scratch);
            if (probe.alloc_count > allocs) { allocs = probe.alloc_count; alloc_probe = i; }
            if (probe.copy_bytes > bytes) { bytes = probe.copy_bytes; copy_probe = i; }
        }
        ctx.user = mode ? &counts : NULL;
    }
    if (!status) {
        printf("\n%d", n);
        for (int i = 0; i < 10; ++i) printf(" %lld", (long long)samples[i]);
        if (budget) printf(" %zu %d %zu %d", allocs, alloc_probe, bytes, copy_probe);
        printf("\n");
    }
#else
    int measure = getenv("SHIKI_NATIVE_TIMINGS") != NULL;
    int64_t begin = measure ? bench_now() : 0;
    U status = shiki_program_main(&ctx, &scratch);
    if (measure) {
        int64_t end = bench_now();
        fprintf(stderr, "shiki_main_start_ns=%lld shiki_main_ns=%lld image_peak_bytes=%zu\n",
                (long long)begin, (long long)(end - begin), image_peak_bytes());
    }
#endif
#ifdef SHIKI_TASKS
    task_finish(mode ? &counts : NULL);
#endif
    if (mode)
        fprintf(stderr, "alloc_count=%zu free_count=%zu\nretain_count=%zu release_count=%zu\n", counts.alloc_count, counts.free_count, counts.retain_count, counts.release_count);
    if (mode && !strcmp(mode, "full")) {
#define COUNT_PRINT(name) fprintf(stderr, #name "=%zu ", counts.name);
        fputs("native_counts ", stderr);
        SHIKI_COUNTS(COUNT_PRINT)
#undef COUNT_PRINT
#ifdef SHIKI_FOLDED_CHECKS
        fprintf(stderr, "folded_checks=%zu", (size_t)SHIKI_FOLDED_CHECKS);
#endif
        fputc('\n', stderr);
    }
#ifdef SHIKI_USER_HOST
    host_finish();
    if (!failed && host_exit >= 0) return host_exit;
#endif
    if (failed) emit_failure();
    return failed || status != 0;
}
