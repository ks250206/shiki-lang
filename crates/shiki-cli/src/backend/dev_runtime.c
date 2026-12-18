// ADR 0275. Compiled once per runtime version and host by the C driver.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <io.h>
#include <fcntl.h>
#define terminal() _isatty(2)
#else
#include <unistd.h>
#define terminal() isatty(2)
#endif

typedef uint32_t U;
typedef struct { U file, start, end; } Span;
typedef struct { U code; Span span; const char *message; size_t len; U frame; } Trap;
typedef struct {
    U depth;
    const U *cancel;
    U frame;
    Trap trap;
    const void *callbacks;
    void *user;
} Context;

typedef struct {
    Span span;
    U line, column, end_line, end_column;
    U path, json_path, name, json_name;
} Location;
extern const struct {
    U version, frames, sites;
    Location rows[];
} shiki_program_frames;
extern U shiki_abi_version(void);
extern U shiki_program_main(Context *, int64_t *);

#define table shiki_program_frames
static U callers[DEPTH];
static int json, trace, full;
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

static U diagnostic_code(U trap_code) {
    switch (trap_code) {
    case 1: return 1; // Overflow -> SHK-R001
    case 2: return 2; // DivideByZero -> SHK-R002
    case 3: return 7; // Bounds -> SHK-R007
    case 5: return 5; // CallDepth -> SHK-R005
    case 6: return 9; // Cancelled -> SHK-R009
    case 9: return 3; // Explicit -> SHK-R003
    default: return trap_code;
    }
}

// Report before the generated failure edges unwind the caller stack.
static U fail(U count, U id, const Location *loc, U code, const char *msg, size_t len) {
    if (json) {
        fprintf(stderr, "{\"schemaVersion\":1,\"severity\":\"error\",\"suggestedFixes\":[],"
                "\"code\":\"SHK-R%03u\",\"message\":", code);
        put_json_str(msg, len);
        fprintf(stderr, ",\"span\":{\"file\":%s,\"startByte\":%u,\"endByte\":%u},"
                "\"line\":%u,\"column\":%u,\"endLine\":%u,\"endColumn\":%u",
                str(loc->json_path), loc->span.start, loc->span.end,
                loc->line, loc->column, loc->end_line, loc->end_column);
    } else {
        fprintf(stderr, "%s:%u:%u: error[SHK-R%03u]: ",
                str(loc->path), loc->line, loc->column, code);
        fwrite(msg, 1, len, stderr);
        fputc('\n', stderr);
    }
    if (trace && (json || full || count > 1)) {
        fputs(json ? ",\"backtrace\":[" : "stack backtrace:\n", stderr);
        for (U i = 0; i < count && i < LIMIT; ++i) {
            const Location *frame = &table.rows[i ? callers[count - i - 1] : id];
            const Location *at = i ? frame : loc;
            if (json) {
                fprintf(stderr, "%s{\"function\":%s,\"file\":%s,\"line\":%u,\"column\":%u}",
                        i ? "," : "", str(frame->json_name), str(at->json_path), at->line, at->column);
            } else {
                fprintf(stderr, "  %u: %s at %s:%u:%u\n", i, str(frame->name), str(at->path),
                        at->line, at->column);
            }
        }
        if (json) fputc(']', stderr);
        if (count > LIMIT)
            fprintf(stderr, json ? ",\"backtraceOmitted\":%u" : "  ... %u more frame(s) omitted\n",
                    count - LIMIT);
    }
    if (json) fputs("}\n", stderr);
    return 1;
}

U shiki_rt_enter(Context *ctx, U id) {
    if (ctx->depth) callers[ctx->depth - 1] = ctx->frame;
    if (ctx->depth == DEPTH)
        return fail(DEPTH + 1, id, &table.rows[id], 5, "call depth limit exceeded", 25);
    ++ctx->depth;
    ctx->frame = id;
    return 0;
}

U shiki_rt_poll(Context *ctx) {
    return ctx->cancel && *ctx->cancel ? 1 : 0;
}

void shiki_rt_leave(Context *ctx, U previous) {
    --ctx->depth;
    ctx->frame = previous;
}

U shiki_rt_trap(Context *ctx, const Trap *t) {
    for (U i = 0; i < table.sites; ++i) {
        const Location *loc = &table.rows[table.frames + i];
        if (loc->span.file == t->span.file && loc->span.start == t->span.start &&
            loc->span.end == t->span.end)
            return fail(ctx->depth, t->frame, loc, diagnostic_code(t->code), t->message, t->len);
    }
    fputs("missing native trap location\n", stderr);
    return 1;
}

int main(int argc, char **argv) {
    Context ctx = {0};
    int64_t scratch;
    const char *format = getenv("SHIKI_DIAGNOSTIC_FORMAT");
    const char *bt = getenv("SHIKI_BACKTRACE");
#ifdef _WIN32
    _setmode(2, _O_BINARY);
#endif
    if (shiki_abi_version() != ABI_VERSION || table.version != ABI_VERSION) {
        fputs("Shiki runtime ABI mismatch\n", stderr);
        return 1;
    }
    json = (format && !strcmp(format, "json")) || (argc > 1 && !strcmp(argv[1], "--format=json"));
    full = bt && !strcmp(bt, "full");
    trace = full || (bt && (!strcmp(bt, "1") || !strcmp(bt, "always"))) ||
            (!json && terminal() && (!bt || (strcmp(bt, "0") && strcmp(bt, "never"))));
    return shiki_program_main(&ctx, &scratch) != 0;
}
