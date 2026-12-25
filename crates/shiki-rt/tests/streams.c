// Wrapped streams of host_streams.c over files and buffers, with a small
// codec in place of the provider archive. It adds 1 to every byte.
#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_USER_HOST
#define SHIKI_STREAMS
#define SHIKI_TLS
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
static U cancel_after = UINT32_MAX;
U shiki_rt_poll(Context *ctx) {
    if (cancel_after != UINT32_MAX && !cancel_after--) *(U *)ctx->cancel = 1;
    return *ctx->cancel;
}
U shiki_rt_trap(Context *ctx, const Trap *trap) {
    (void)ctx; (void)trap;
    abort();
}
#include "../c/host_policy.c"
#include "../c/host_resources.c"
#include "../c/host_files.c"
#include "../c/host_ops.c"
#include "../c/host_streams.c"

static Counts counts;
static Frame *frame;
static U cancel;
static Context ctx = {.cancel = &cancel};
static int opened, dropped;
enum { OUT = 8 };

struct ShikiProviderStream { int kind; };

static uint32_t fill(ShikiProviderBuffer *out, uint32_t kind, const void *p, size_t n) {
    out->data = malloc(n + 1);
    assert(out->data);
    if (n) memcpy(out->data, p, n);
    out->len = n;
    return kind;
}
static uint32_t message(ShikiProviderBuffer *out, const char *s) {
    return fill(out, SHIKI_STREAM_ERROR, s, strlen(s));
}
void shiki_provider_v1_free(ShikiProviderBuffer *b) {
    free(b->data);
    *b = (ShikiProviderBuffer){0};
}
uint32_t shiki_provider_v1_exact(const ShikiProviderInput *in, size_t n, ShikiProviderBuffer *out) {
    (void)in; (void)n; (void)out;
    return 1;
}
uint32_t shiki_provider_v1_stream_open(ShikiProviderInput name, ShikiProviderInput kind,
                                       ShikiProviderInts params, ShikiProviderStream **out,
                                       ShikiProviderBuffer *error) {
    assert(name.len > 14 && !memcmp(name.data, "Compress.open_", 14));
    if (kind.len != 5 || memcmp(kind.data, "shift", 5)) return message(error, "unknown stream format");
    assert(params.len == 2 && params.data[0] == -7 && params.data[1] == 300);
    *out = calloc(1, sizeof **out);
    assert(*out);
    ++opened;
    return SHIKI_STREAM_UNIT;
}
void shiki_provider_v1_stream_drop(ShikiProviderStream *s) {
    ++dropped;
    free(s);
}
uint32_t shiki_provider_v1_stream_call(const ShikiProviderStream *stream,
                                       const ShikiProviderStreamRequest *r,
                                       const ShikiProviderStreamInner *inner, ShikiProviderBuffer *out) {
    (void)stream;
    static const char *const names[] = {"Io.read", "Io.write", "Io.flush", "Io.read_line",
        "Compress.read_frame", "Compress.finish", "Fs.read_at", "Compress.window"};
    size_t op = 0;
    while (op < 8 && (strlen(names[op]) != r->name.len || memcmp(names[op], r->name.data, r->name.len))) ++op;
    ShikiProviderInput reply = {0};
    uint32_t status = 0;
    unsigned char bytes[256];
    switch (op) {
    case 0: case 7: {
        int window = op == 7 && !r->data.len;
        if (op == 7 && !window) goto write;
        status = inner->call(inner->context, SHIKI_STREAM_READ, 0, (size_t)(window ? r->b : r->a),
                             (ShikiProviderInput){0}, &reply);
        if (status == 1) return SHIKI_STREAM_NONE;
        if (status) return fill(out, SHIKI_STREAM_ERROR, reply.data, reply.len);
        assert(reply.len <= sizeof bytes);
        for (size_t i = 0; i < reply.len; ++i) bytes[i] = (unsigned char)(reply.data[i] + 1);
        return fill(out, SHIKI_STREAM_BYTES, bytes, reply.len);
    }
    case 1: write:
        assert(r->data.len <= sizeof bytes);
        for (size_t i = 0; i < r->data.len; ++i) bytes[i] = (unsigned char)(r->data.data[i] + 1);
        status = inner->call(inner->context, SHIKI_STREAM_WRITE, 0, 0,
                             (ShikiProviderInput){bytes, r->data.len}, &reply);
        break;
    case 2: case 5:
        status = inner->call(inner->context, SHIKI_STREAM_FLUSH, 0, 0, (ShikiProviderInput){0}, &reply);
        break;
    case 3: // the window of the stream inside
        status = inner->call(inner->context, SHIKI_STREAM_READ_WINDOW, 5, 4, (ShikiProviderInput){0}, &reply);
        if (status == 1) return SHIKI_STREAM_NONE;
        if (!status) return fill(out, SHIKI_STREAM_TEXT, reply.data, reply.len);
        break;
    case 4: {
        assert(r->data.len == 4 && !memcmp(r->data.data, "echo", 4));
        return fill(out, SHIKI_STREAM_INTS, r->ints.data, r->ints.len * sizeof(int64_t));
    }
    case 6: // `a` is an offset
        status = inner->call(inner->context, SHIKI_STREAM_READ_AT, 2, 3, (ShikiProviderInput){0}, &reply);
        if (!status) return fill(out, SHIKI_STREAM_BYTES, reply.data, reply.len);
        break;
    default: return message(out, "unavailable");
    }
    return status ? fill(out, SHIKI_STREAM_ERROR, reply.data, reply.len) : SHIKI_STREAM_UNIT;
}

static void set(int slot, U kind, const char *text) {
    release(frame, &frame->slots[slot]);
    assert(host_bytes(frame, &frame->slots[slot], kind, text, strlen(text)));
}
static void number(int slot, int64_t n) {
    release(frame, &frame->slots[slot]);
    frame->slots[slot] = (Slot){.kind = INTEGER, .word = n};
}
static void ints(int slot, const int64_t *p, size_t n) {
    release(frame, &frame->slots[slot]);
    Header *h = allocate(frame, n, sizeof(Slot));
    assert(h);
    h->len = n;
    h->depth = 1;
    for (size_t i = 0; i < n; ++i) h->fields[i] = (Slot){.kind = INTEGER, .word = p[i]};
    frame->slots[slot] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}
static U perform(const char *name, U n) {
    Site *site = calloc(1, sizeof(Site) + n * sizeof(U) + strlen(name) + 1);
    assert(site);
    site->n = n;
    site->dst = OUT;
    for (U i = 0; i < n; ++i) site->ids[i] = i;
    strcpy((char *)(site->ids + n), name);
    release(frame, &frame->slots[OUT]);
    U stopped = shiki_rt_perform(&ctx, frame, site);
    free(site);
    return stopped;
}
static Slot ok(const char *name, U n) {
    assert(!perform(name, n));
    Slot v = frame->slots[OUT];
    if (v.word) {
        Slot e = project(v, 0);
        fprintf(stderr, "%s: %.*s\n", name, (int)e.u.len, (const char *)e.ptr);
        abort();
    }
    return project(v, 0);
}
static void err(const char *name, U n, const char *text) {
    assert(!perform(name, n) && frame->slots[OUT].word == 1);
    Slot e = project(frame->slots[OUT], 0);
    if (e.u.len != strlen(text) || memcmp(e.ptr, text, e.u.len)) {
        fprintf(stderr, "%s: %.*s\n", name, (int)e.u.len, (const char *)e.ptr);
        abort();
    }
}
static void keep(int slot) {
    Slot v = retain(frame, project(frame->slots[OUT], 0));
    release(frame, &frame->slots[slot]);
    frame->slots[slot] = v;
}
static int is(Slot v, const char *s) {
    if (v.kind == NICHE_OPT) v = project(v, 0);
    return v.u.len == strlen(s) && !memcmp(v.ptr, s, v.u.len);
}
static void wrap(const char *name) {
    set(1, TEXT, "shift");
    ints(2, (const int64_t[]){-7, 300}, 2);
    ok(name, 3);
    keep(0);
}

int main(void) {
    assert(host_start(0, NULL));
    frame = calloc(1, sizeof(Frame) + (OUT + 1) * sizeof(Slot));
    assert(frame);
    frame->counts = &counts;

    ok("Io.buffer", 0);
    keep(0);
    Slot buffer = retain(frame, frame->slots[0]);
    err("Compress.finish", 1, "expected a stream from std.compress or std.archive");
    set(1, TEXT, "zip");
    ints(2, NULL, 0);
    err("Compress.open_writer", 3, "unknown stream format");

    // A stream inside a stream shifts twice. The value keeps its type.
    wrap("Compress.open_writer");
    assert(!strcmp(frame->slots[0].owner->descriptor, "<ByteBuffer>") && host_kind(frame->slots[0].owner) < 0);
    wrap("Compress.open_writer");
    set(1, TEXT, "abc");
    ok("Io.write", 2);
    set(1, BYTE_ARRAY, "def");
    ok("Io.write", 2);
    ok("Io.flush", 1);
    ok("Compress.finish", 1);
    set(1, TEXT, "echo");
    ints(2, (const int64_t[]){INT64_MIN, 0, 9}, 3);
    Slot echo = ok("Compress.read_frame", 3);
    assert(echo.kind == ARRAY && echo.u.len == 3 && array_item(echo, 0).word == INT64_MIN &&
           array_item(echo, 2).word == 9);
    err("Io.contents", 1, "unavailable");
    Slot outer = frame->slots[0];
    frame->slots[0] = retain(frame, buffer);
    assert(is(ok("Io.contents", 1), "cdefgh"));

    // Reads, the end of the data, the entry window, and errors of the inside.
    release(frame, &frame->slots[0]);
    frame->slots[0] = outer;
    number(1, 2);
    assert(is(ok("Io.read", 2), "ef"));
    assert(is(ok("Io.read_line", 1), "fghi"));
    Slot v = ok("Io.read", 2);
    assert(v.kind == NICHE_OPT && !v.owner);
    number(1, 1);
    number(2, 1);
    err("Fs.read_at", 3, "operation unavailable on a wrapped stream");
    err("Http.stream_finish", 1, "expected an HTTP stream");
    err("Http.stream_abort", 1, "expected an HTTP stream");

    // Cancellation inside a nested stream stops the program without a value.
    cancel_after = 2;
    number(1, 2);
    assert(perform("Io.read", 2) && !frame->slots[OUT].owner);
    cancel_after = UINT32_MAX;
    cancel = 0;

    // A closed stream inside answers with the error of that stream.
    outer = frame->slots[0];
    frame->slots[0] = retain(frame, buffer);
    ok("Io.close", 1);
    release(frame, &frame->slots[0]);
    frame->slots[0] = outer;
    set(1, TEXT, "x");
    err("Io.write", 2, "stream closed");

    release(frame, &buffer);
    for (int i = 0; i <= OUT; ++i) release(frame, &frame->slots[i]);
    assert(opened == 2 && dropped == 2);
    assert(resources.opened == resources.dropped);
    host_finish();
    assert(counts.alloc_count == counts.free_count);
    free(frame);
}
