#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#define SHIKI_USER_HOST
#define SHIKI_HOST_PROCESS
#define SHIKI_TLS
#include <time.h>
#include <poll.h>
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
// As in production, a cancellation is reported once.
U shiki_rt_poll(Context *ctx) {
    if (!ctx->cancel || !*ctx->cancel) return 0;
    *(U *)ctx->cancel = 0;
    return 1;
}
U shiki_rt_trap(Context *ctx, const Trap *trap) {
    (void)ctx; (void)trap;
    abort();
}
#include "../c/host_policy.c"
#include "../c/jobs.c"
#include "../c/host_resources.c"
#include "../c/host_files.c"
#include "../c/host_process.c"
#include "../c/host_ops.c"

static Counts counts;
static Frame *frame;
static U cancel;
static Context ctx = {.cancel = &cancel};
enum { OUT = 8 };

static void set(int slot, U kind, const char *text) {
    release(frame, &frame->slots[slot]);
    assert(host_bytes(frame, &frame->slots[slot], kind, text, strlen(text)));
}
static void number(int slot, int64_t n) {
    release(frame, &frame->slots[slot]);
    frame->slots[slot] = (Slot){.kind = INTEGER, .word = n};
}
// Perform on slots 0..n and leave the boxed Result in slot OUT.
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
static void err(const char *name, U n, const char *message) {
    assert(!perform(name, n) && frame->slots[OUT].word == 1);
    Slot e = project(frame->slots[OUT], 0);
    if (e.u.len != strlen(message) || memcmp(e.ptr, message, e.u.len)) {
        fprintf(stderr, "%s: %.*s\n", name, (int)e.u.len, (const char *)e.ptr);
        abort();
    }
}
static void keep(int slot) {
    Slot v = retain(frame, project(frame->slots[OUT], 0));
    release(frame, &frame->slots[slot]);
    frame->slots[slot] = v;
}
static int is_text(Slot v, const char *s) {
    if (v.kind == NICHE_OPT) v = project(v, 0);
    return v.u.len == strlen(s) && !memcmp(v.ptr, s, v.u.len);
}
static void text_array(int slot, const char *const *items, size_t n) {
    release(frame, &frame->slots[slot]);
    Header *h = allocate(frame, n, sizeof(Slot));
    assert(h);
    h->len = n;
    h->depth = 1;
    for (size_t i = 0; i < n; ++i) assert(host_bytes(frame, &h->fields[i], TEXT, items[i], strlen(items[i])));
    frame->slots[slot] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}

// A handle is a generation and an index. Neither a stale nor a forged one
// reaches the row's next resource, and the last owner releases it once.
static void handles(void) {
    FILE *file = tmpfile();
    assert(file && !fseek(file, 65536, SEEK_SET) && fputc(255, file) == 255 && !fflush(file));
    rewind(file);
    int fd = dup(fileno(file));
    fclose(file);
    Slot *reader = &frame->slots[0];
    Resource *r;
    assert(!host_open(frame, FILE_READER, fd, reader, &r));
    uint64_t first = (uint64_t)reader->owner->fields[0].word;
    assert(host_lookup(first, &r) == HOST_OK && r->fd == fd);
    assert(host_lookup(0, &r) == HOST_INVALID);
    assert(host_lookup(first + 1, &r) == HOST_INVALID);
    assert(host_lookup(first + (UINT64_C(1) << 32), &r) == HOST_INVALID);
    number(1, 1048576);
    cancel = 1;
    assert(perform("Io.read", 2) && !r->position && !r->end);
    cancel = 0;
    Slot option = ok("Io.read", 2);
    assert(frame->slots[OUT].owner->layout == PAYLOAD_INLINE);
    assert(option.owner->layout == PAYLOAD_SEPARATE);
    assert(reader->owner->layout == PAYLOAD_SEPARATE);
    Slot chunk = project(option, 0);
    assert(chunk.kind == BYTE_ARRAY && chunk.u.len == 65536);
    Slot alias = retain(frame, *reader);
    release(frame, reader);
    assert(fcntl(fd, F_GETFD) >= 0);
    release(frame, &alias);
    assert(fcntl(fd, F_GETFD) == -1 && errno == EBADF);
    assert(host_lookup(first, &r) == HOST_INVALID);
    host_drop(first); // idempotent
    ok("Io.buffer", 0);
    keep(0);
    uint64_t second = (uint64_t)reader->owner->fields[0].word;
    assert((U)second == (U)first && second != first);
    assert(host_lookup(second, &r) == HOST_OK && r->fd == -1);
    // A row whose generations are used up is retired.
    r->generation = UINT32_MAX;
    reader->owner->fields[0].word = (int64_t)((uint64_t)UINT32_MAX << 32 | (U)second);
    release(frame, reader);
    ok("Io.buffer", 0);
    keep(0);
    assert((U)reader->owner->fields[0].word != (U)second);
    release(frame, reader);
    // The inline Result now owns the last reference to the separate handle.
    assert(frame->slots[OUT].owner->layout == PAYLOAD_INLINE);
    assert(resources.opened == resources.dropped + 1);
    release(frame, &frame->slots[OUT]);
    assert(resources.opened == resources.dropped);
}

static void files(void) {
    static const unsigned char gap[] = {0, 1, 255};
    set(0, TEXT, "a");
    set(1, TEXT, "one\r\ntwo");
    ok("Fs.write_text", 2);
    err("Fs.write_text", 2, "file already exists: a");
    ok("Fs.append_text", 2);
    assert(is_text(ok("Fs.read_text", 1), "one\r\ntwoone\r\ntwo"));
    ok("Fs.lines", 1);
    keep(0);
    assert(is_text(ok("Fs.next", 1), "one") && is_text(ok("Fs.next", 1), "twoone"));
    ok("Fs.close", 1);
    ok("Fs.close", 1);
    err("Fs.next", 1, "file stream closed");
    set(0, TEXT, "a");
    set(1, TEXT, "123456789012345678901234567890123");
    err("Fs.replace_text", 2, "text exceeds 32 bytes");
    set(1, TEXT, "x,\"q\"\"r\",\"\",\n\xef\xbb\xbf");
    ok("Fs.replace_text", 2);
    frame->slots[1] = (release(frame, &frame->slots[1]), (Slot){.kind = CHARACTER, .word = ','});
    frame->slots[2] = (Slot){.kind = CHARACTER, .word = '"'};
    ok("Fs.csv", 3);
    keep(0);
    Slot row = project(ok("Fs.next_record", 1), 0);
    assert(row.u.len == 4 && is_text(array_item(row, 0), "x") && is_text(array_item(row, 1), "q\"r"));
    assert(array_item(row, 2).owner && !array_item(row, 2).u.len && !array_item(row, 3).owner);
    assert(project(ok("Fs.next_record", 1), 0).u.len == 1);
    assert(!ok("Fs.next_record", 1).owner);

    set(0, TEXT, "b");
    release(frame, &frame->slots[1]);
    assert(host_bytes(frame, &frame->slots[1], BYTE_ARRAY, gap, 3));
    ok("Fs.write_bytes", 2);
    Slot bytes = ok("Fs.read_bytes", 1);
    assert(bytes.u.len == 3 && !memcmp(bytes.ptr, gap, 3));
    err("Fs.read_text", 1, "b: stream did not contain valid UTF-8");
    set(0, TEXT, "a");
    set(1, TEXT, "dir/a");
    err("Fs.rename", 2, "file not found: a");
    set(0, TEXT, "dir");
    ok("Fs.create_dir", 1);
    set(0, TEXT, "a");
    ok("Fs.rename", 2);
    set(0, TEXT, "dir/");
    err("Fs.remove", 1, "directory not empty: dir/");
    Slot metadata = ok("Fs.metadata", 1);
    assert(metadata.u.len == 3 && metadata.owner->layout == PAYLOAD_INLINE);
    set(0, TEXT, ".");
    Slot names = ok("Fs.list", 1);
    assert(names.u.len == 3 && is_text(array_item(names, 0), "b") && is_text(array_item(names, 1), "dir") &&
           is_text(array_item(names, 2), "jobs"));
    err("Fs.remove", 1, "cannot modify the granted root");
    set(0, TEXT, "../a");
    err("Fs.exists", 1, "expected a relative path inside the granted directory");
    set(0, TEXT, "missing/a");
    assert(!ok("Fs.exists", 1).word);
    set(0, TEXT, "b/a");
    err("Fs.exists", 1, "not a directory: b/a");

    // "name/." is an entry of an existing directory. It never names a file,
    // and nothing can create, move or remove it.
    static const char *const ends[] = {"/.", "/./", "//.", "/./."};
    for (size_t i = 0; i < sizeof ends / sizeof *ends; ++i) {
        char path[16], shown[64];
        int slash = ends[i][strlen(ends[i])-1] == '/';
        set(1, TEXT, "x");
        snprintf(path, sizeof path, "new%s", ends[i]);
        set(0, TEXT, path);
        snprintf(shown, sizeof shown, "file not found: %s", path);
        err("Fs.create_dir", 1, shown);
        err("Fs.write_text", 2, shown);
        err("Fs.create_writer", 1, shown);
        if (slash) snprintf(shown, sizeof shown, "is a directory: %s", path);
        err("Fs.replace_text", 2, shown);
        snprintf(path, sizeof path, "b%s", ends[i]);
        set(0, TEXT, path);
        snprintf(shown, sizeof shown, slash ? "is a directory: %s" : "not a directory: %s", path);
        err("Fs.replace_text", 2, shown);
        snprintf(shown, sizeof shown, "not a directory: %s", path);
        err("Fs.create_dir", 1, shown);
        set(1, TEXT, path);
        set(0, TEXT, "dir");
        err("Fs.rename", 2, "not a directory: dir");
        snprintf(path, sizeof path, "new%s", ends[i]);
        set(1, TEXT, path);
        err("Fs.rename", 2, "file not found: dir");
        set(0, TEXT, "b");
        err("Fs.rename", 2, "file not found: b");
        snprintf(path, sizeof path, "dir%s", ends[i]);
        set(0, TEXT, path);
        snprintf(shown, sizeof shown, "file already exists: %s", path);
        err("Fs.create_dir", 1, shown);
        set(1, TEXT, "moved");
        assert(!perform("Fs.rename", 2) && frame->slots[OUT].word == 1);
        assert(!perform("Fs.remove", 1) && frame->slots[OUT].word == 1);
    }
    set(0, TEXT, ".");
    names = ok("Fs.list", 1);
    assert(names.u.len == 3 && is_text(array_item(names, 0), "b") && is_text(array_item(names, 1), "dir") &&
           is_text(array_item(names, 2), "jobs"));
    set(0, TEXT, "b");
    bytes = ok("Fs.read_bytes", 1);
    assert(bytes.u.len == 3 && !memcmp(bytes.ptr, gap, 3));
    // A final "/" alone may name a new directory.
    set(0, TEXT, "new/");
    ok("Fs.create_dir", 1);
    ok("Fs.remove", 1);

    // A writer flushes on its last release, and a rejected write keeps it open.
    set(0, TEXT, "log");
    ok("Fs.create_writer", 1);
    keep(0);
    set(1, TEXT, "0123456789");
    for (int i = 0; i < 3; ++i) ok("Io.write", 2);
    err("Io.write", 2, "file would exceed 32 bytes");
    release(frame, &frame->slots[0]);
    release(frame, &frame->slots[OUT]);
    set(0, TEXT, "log");
    assert(ok("Fs.read_text", 1).u.len == 30);

    ok("Io.buffer", 0);
    keep(0);
    set(1, TEXT, "ab\r\ncd");
    ok("Io.write", 2);
    assert(is_text(ok("Io.read_line", 1), "ab") && is_text(ok("Io.contents", 1), "cd"));
    number(1, 'd');
    number(2, 1);
    err("Io.read_until", 3, "delimiter not found within 1 bytes");
    err("Io.read_line", 1, "stream closed");

    set(0, TEXT, "t");
    set(1, TEXT, ".x");
    // The last byte may start a C1 control character of a longer text.
    frame->slots[1].u.len = 2;
    ((unsigned char *)frame->slots[1].ptr)[1] = 0xc2;
    assert(!temp_name(frame->slots[1], "suffix", 32));
    set(1, TEXT, ".x");
    assert(is_text(ok("Fs.create_temp_dir", 1), "tmp/area/t1"));
    assert(is_text(ok("Fs.create_temp_file", 2), "tmp/area/t2.x"));
    set(0, TEXT, "tmp//area/./t1/");
    ok("Fs.remove_temp", 1);
    err("Fs.remove_temp", 1, "expected a path returned by Fs.create_temp_dir or Fs.create_temp_file");
}

static void seek_to(const char *origin, int64_t offset, int64_t position) {
    set(1, TEXT, origin);
    number(2, offset);
    assert(ok("Fs.seek", 3).word == position);
}
static int read_bytes(int64_t offset, int64_t n, const char *expected) {
    number(1, offset);
    number(2, n);
    Slot v = ok("Fs.read_at", 3);
    return v.kind == BYTE_ARRAY && v.u.len == strlen(expected) && !memcmp(v.ptr, expected, v.u.len);
}
// Positions of a file (ADR 0381). The limit is 32 bytes and the file is larger
// than the read-ahead buffer.
static void random_access(void) {
    static const char before[] = "position is before the start of the file";
    static const char past[] = "position is past the end of the file";
    const int64_t size = INT64_C(5) << 30; // sparse, and past any 32-bit offset
    int fd = open("large", O_WRONLY | O_CREAT | O_EXCL, 0666);
    assert(fd >= 0 && pwrite(fd, "one\ntwo\n", 8, 0) == 8);
    assert(pwrite(fd, "tail", 4, size-4) == 4 && !close(fd));
    set(0, TEXT, "large");
    ok("Fs.open_reader", 1);
    keep(0);
    Resource *r;
    assert(host_lookup((uint64_t)frame->slots[0].owner->fields[0].word, &r) == HOST_OK);
    assert(is_text(ok("Io.read_line", 1), "one"));
    assert(ok("Fs.position", 1).word == 4 && r->position == 65536);
    assert(read_bytes(size-4, 32, "tail") && read_bytes(size, 1, "") && read_bytes(0, 3, "one"));
    assert(ok("Fs.position", 1).word == 4 && is_text(ok("Io.read_line", 1), "two"));
    number(1, -1);
    number(2, 1);
    err("Fs.read_at", 3, before);
    number(1, size+1);
    err("Fs.read_at", 3, past);
    number(1, INT64_MAX);
    err("Fs.read_at", 3, past);
    number(2, 0);
    err("Fs.read_at", 3, "expected a read size of 1..32");
    number(2, 33);
    err("Fs.read_at", 3, "expected a read size of 1..32");

    // A failed seek changes nothing. A successful one drops what was read
    // ahead, also when it goes backwards or stays.
    static const struct { const char *origin; int64_t offset; const char *error; } wrong[] = {
        {"start", -1, before}, {"start", INT64_MIN, before}, {"current", -9, before},
        {"end", INT64_MIN, before}, {"end", 1, past}, {"current", INT64_MAX, past},
        {"end", INT64_MAX, past}, {"END", 0, "expected a seek origin of start, current or end"}
    };
    for (size_t i = 0; i < sizeof wrong / sizeof *wrong; ++i) {
        set(1, TEXT, wrong[i].origin);
        number(2, wrong[i].offset);
        err("Fs.seek", 3, wrong[i].error);
        assert(ok("Fs.position", 1).word == 8 && r->end);
    }
    seek_to("current", -4, 4);
    assert(!r->end);
    fd = open("large", O_WRONLY);
    assert(fd >= 0 && pwrite(fd, "TWO", 3, 4) == 3 && !close(fd));
    assert(is_text(ok("Io.read_line", 1), "TWO"));
    seek_to("end", -4, size-4);
    number(1, 9);
    assert(ok("Io.read", 2).owner && !ok("Io.read", 2).owner && r->state == STREAM_END);
    assert(ok("Fs.position", 1).word == size && r->fd >= 0 && read_bytes(4, 3, "TWO"));
    seek_to("start", 0, 0);
    assert(is_text(ok("Io.read_line", 1), "one"));
    seek_to("end", 0, size);
    assert(!ok("Io.read_line", 1).owner);
    ok("Io.close", 1);
    err("Fs.position", 1, "stream closed");
    err("Fs.seek", 3, "stream closed");
    number(1, 0);
    err("Fs.read_at", 3, "stream closed");

    // Bytes inside the file ignore its size. Growth does not.
    set(0, TEXT, "large");
    number(1, size-4);
    set(2, BYTE_ARRAY, "TAIL");
    ok("Fs.write_at", 3);
    number(1, size-3);
    err("Fs.write_at", 3, "file would exceed 32 bytes");
    number(1, size+1);
    err("Fs.write_at", 3, past);
    number(1, -1);
    err("Fs.write_at", 3, before);
    set(2, BYTE_ARRAY, "123456789012345678901234567890123");
    err("Fs.write_at", 3, "byte limit exceeded");
    struct stat st;
    assert(!stat("large", &st) && st.st_size == size && !unlink("large"));
    set(2, BYTE_ARRAY, "x");
    number(1, 0);
    err("Fs.write_at", 3, "file not found: large");
    assert(stat("large", &st));
    set(0, TEXT, "dir");
    err("Fs.write_at", 3, "expected a regular file");
    set(0, TEXT, ".");
    err("Fs.write_at", 3, "cannot modify the granted root");
    set(0, TEXT, "b");
    number(1, 3);
    ok("Fs.write_at", 3);
    Slot bytes = ok("Fs.read_bytes", 1);
    assert(bytes.u.len == 4 && !memcmp(bytes.ptr, "\0\001\377x", 4));
}

static void facts(void) {
    number(0, 0);
    assert(ok("Random.bytes", 1).u.len == 0);
    number(0, 65536);
    assert(ok("Random.bytes", 1).u.len == 65536);
    number(0, 65537);
    err("Random.bytes", 1, "expected a random byte count of 0..65536");
    Slot id = ok("Uuid.v4", 0);
    assert(id.u.len == 36 && ((const char *)id.ptr)[14] == '4');
    setenv("SHIKI_B", "2", 1);
    unsetenv("SHIKI_A");
    set(0, TEXT, "SHIKI_A");
    assert(!ok("Env.get", 1).owner);
    set(0, TEXT, "PATH");
    err("Env.get", 1, "permission denied: Env.get");
    Slot list = ok("Env.list", 0);
    assert(list.u.len == 1 && is_text(project(array_item(list, 0), 1), "2"));
    assert(array_item(list, 0).owner->layout == PAYLOAD_INLINE);
    assert(ok("Sys.platform", 0).u.len == 4 && ok("Sys.pid", 0).word == getpid());
    err("Sys.hostname", 0, "permission denied: Sys.hostname");
    number(0, INT64_MAX - 1);
    number(1, INT64_MAX);
    set(2, TEXT, "p");
    ok("Cli.progress", 3);
}

static void processes(void) {
    static const char *const pair[] = {"-c", "cat; echo $K >&2; exit 3"};
    static const char *const slow[] = {"5"}, *const flood[] = {"-c", "yes 0123456789"};
    err("Process.run", 0 + 2, "permission denied: Process.run");
    set(0, TEXT, "/bin/sh");
    text_array(1, pair, 2);
    set(2, TEXT, "input");
    text_array(4, NULL, 0);
    Slot swap = frame->slots[3];
    frame->slots[3] = frame->slots[4];
    frame->slots[4] = swap;
    set(4, TEXT, "");
    err("Process.spawn", 5, "permission denied: Process.spawn");
    static const char *const kv[] = {"K", "v"};
    text_array(5, kv, 2);
    frame->slots[5].kind = VARIANT;
    Header *env = allocate(frame, 1, sizeof(Slot));
    assert(env);
    env->len = 1;
    env->fields[0] = take(&frame->slots[5]);
    release(frame, &frame->slots[3]);
    frame->slots[3] = (Slot){.kind = ARRAY, .owner = env, .ptr = env->fields, .u.len = 1};
    Slot done = ok("Process.spawn", 5);
    assert(project(done, 0).word == 3 && is_text(project(done, 1), "input") && is_text(project(done, 2), "v\n"));
    text_array(1, flood, 2);
    err("Process.run", 2, "output exceeds 1024 bytes");
    set(0, TEXT, "/bin/sleep");
    text_array(1, slow, 1);
    err("Process.run", 2, "timeout or cancellation");
    set(0, TEXT, "/shiki/missing");
    text_array(1, NULL, 0);
    err("Process.run", 2, "No such file or directory (os error 2)");
    assert(waitpid(-1, NULL, WNOHANG) == -1 && errno == ECHILD);
    // The child gets its standard descriptors when the program has none.
    set(0, TEXT, "/bin/sh");
    static const char *const open3[] = {"-c", "cat; echo x >&2 && echo ok"};
    text_array(1, open3, 2);
    int saved[3];
    for (int i = 0; i < 3; ++i) assert((saved[i] = fcntl(i, F_DUPFD_CLOEXEC, 10)) > 2);
    for (int closed = 1; closed < 8; ++closed) {
        for (int i = 0; i < 3; ++i) if (closed & (1 << i)) close(i);
        U stopped = perform("Process.run", 2);
        for (int i = 0; i < 3; ++i) dup2(saved[i], i);
        assert(!stopped && !frame->slots[OUT].word && is_text(project(frame->slots[OUT], 0), "ok\n"));
    }
    for (int i = 0; i < 3; ++i) close(saved[i]);
    ok("Signal.listen", 0);
    raise(SIGHUP);
    raise(SIGTERM);
    assert(is_text(ok("Signal.next", 0), "terminate") && is_text(ok("Signal.next", 0), "hangup"));
}

// Fill the arguments of a start and perform it on the handle in slot 9.
static U start(const char *directory, const char *output, const char *script, const char *path) {
    char id[24];
    snprintf(id, sizeof id, "%" PRIu64, (uint64_t)frame->slots[9].owner->fields[0].word);
    const char *const args[] = {id, output, output, "/bin/sh", "-c", script, path};
    set(0, TEXT, "");
    release(frame, &frame->slots[0]);
    assert(host_bytes(frame, &frame->slots[0], TEXT, "\0start", 6));
    text_array(1, args, path ? 7 : 6);
    set(2, TEXT, "");
    text_array(3, NULL, 0);
    set(4, TEXT, directory);
    return perform("Process.spawn", 5);
}
static void handle(void) {
    release(frame, &frame->slots[0]);
    assert(host_bytes(frame, &frame->slots[0], TEXT, "\0process", 8));
    ok("Fs.open_reader", 1);
    keep(9);
}
static void started(const char *directory, const char *output, const char *script, const char *path) {
    handle();
    assert(!start(directory, output, script, path));
    if (frame->slots[OUT].word) {
        Slot e = project(frame->slots[OUT], 0);
        fprintf(stderr, "start: %.*s\n", (int)e.u.len, (const char *)e.ptr);
        abort();
    }
}
static void refused(const char *directory, const char *output, const char *script, const char *path, const char *message) {
    handle();
    assert(!start(directory, output, script, path) && frame->slots[OUT].word == 1);
    Slot e = project(frame->slots[OUT], 0);
    if (!is_text(e, message)) {
        fprintf(stderr, "start: %.*s, expected %s\n", (int)e.u.len, (const char *)e.ptr, message);
        abort();
    }
}
static void use(void) {
    release(frame, &frame->slots[0]);
    frame->slots[0] = retain(frame, frame->slots[9]);
    number(1, 0);
    number(2, 1);
}
static int exit_code(void) {
    use();
    Slot v = project(ok("Io.read_until", 3), 0);
    return (int)array_item(v, 0).word;
}

static void cancel_now(int number) { (void)number; cancel = 1; }
static void alarm_cancel(void) {
    signal(SIGALRM, cancel_now);
    alarm(1);
}

// The system reaps the guard on macOS, soon after it has left.
static int gone(pid_t pid) {
    for (int i = 0; i < 5000 && !kill(pid, 0); ++i) shiki_job_pause(1);
    return kill(pid, 0) && errno == ESRCH;
}
// A guard that has left by itself. On Linux it is a child, so it stays a zombie.
static int left(pid_t guard) {
    for (int i = 0; i < 5000 && !job_look(guard); ++i) shiki_job_pause(1);
    return job_look(guard) == 1 || gone(guard);
}
static Job *script(const char *text, int64_t timeout_ms) {
    char sh[] = "/bin/sh", c[] = "-c", *argv[] = {sh, c, host_copy(text, strlen(text)), NULL}, *envp[] = {NULL};
    int code = 0;
    Job *job = shiki_job_start(argv, envp, -1, -1, -1, timeout_ms, &code);
    assert(job && !code);
    free(argv[2]);
    return job;
}
static int job_state(Job *job) {
    int code, state;
    while ((state = shiki_job_poll(job, &code)) == JOB_RUNNING) shiki_job_pause(1);
    return state;
}
static void job_signals(void) {
    // How the child ended does not depend on when someone looks.
    Job *job = script("kill -KILL $$", 50);
    shiki_job_pause(300);
    assert(job_state(job) == JOB_SIGNALED);
    shiki_job_free(job);
    job = script("exit 3", 50);
    shiki_job_pause(300);
    assert(job_state(job) == JOB_EXITED && job->code == 3);
    shiki_job_free(job);
    job = script("exec sleep 30", 50); // here the guard acts, not the parent
    shiki_job_pause(300);
    assert(job_state(job) == JOB_EXPIRED);
    shiki_job_free(job);
    // Someone else reaped the child, so its id is free. The rest of the group
    // stands for a foreign process that now has it. The guard signals it
    // neither at the deadline nor later, whether the child is reaped long
    // before the deadline, before it or after it.
    for (int i = 0; i < 3; ++i) {
        job = script("sleep 30 & exit 0", i ? 500 : 60000);
        pid_t group = job->pid, guard = job->guard;
        if (i == 2) shiki_job_pause(900);
        assert(waitpid(group, NULL, 0) == group);
        if (i == 1) shiki_job_pause(900);
        assert(left(guard)); // before anyone asks for the state
        shiki_job_pause(50);
        assert(!kill(-group, 0) && job_state(job) == JOB_SIGNALED);
        shiki_job_free(job);
        assert(gone(guard));
        shiki_job_pause(50);
        assert(!kill(-group, 0));
        kill(-group, SIGKILL);
    }
    // An ignored SIGCHLD would reap every child at once.
    signal(SIGCHLD, SIG_IGN);
    job = script("exit 4", 60000);
    assert(job_state(job) == JOB_EXITED && job->code == 4);
    shiki_job_free(job);
}
// Every process but the guard holds the pipe, so its end shows that no child
// is left.
static void childless(int life[2]) {
    char byte;
    struct pollfd p = {.fd = life[0], .events = POLLIN};
    close(life[1]);
    assert(poll(&p, 1, 10000) == 1 && read(life[0], &byte, 1) == 0);
    close(life[0]);
}
static void job_orphans(void) {
    int life[2], alive[2], note[2];
    // Kill a parent, alone or with its group, at any moment of a start.
    for (int i = 0; i < 120; ++i) {
        assert(!pipe(life));
        pid_t parent = fork();
        assert(parent >= 0);
        if (!parent) {
            setpgid(0, 0);
            for (;;) script("sleep 30", 60000);
        }
        setpgid(parent, parent);
        struct timespec t = {0, (long)(i / 2) * 150000};
        nanosleep(&t, NULL);
        assert(!kill(i & 1 ? parent : -parent, SIGKILL) && waitpid(parent, NULL, 0) == parent);
        childless(life);
    }
    // The parent dies right after the fork, long before the child tells its
    // id. The guard still waits for it.
    assert(!pipe(life));
    pid_t parent = fork();
    assert(parent >= 0);
    if (!parent) {
        JobReady ready;
        pid_t self = getpid();
        if (job_pipe(alive) || job_pipe(note)) _exit(1);
        pid_t guard = fork();
        if (!guard) job_guard(alive[0], note[1], self, job_now() + 60000, 1024);
        close(alive[0]);
        close(note[1]);
        if (read(note[0], &ready, sizeof ready) != (ssize_t)sizeof ready || ready.code) _exit(2);
        if (fork()) _exit(0);
        signal(SIGPIPE, SIG_IGN);
        close(note[0]);
        sleep(2); // much longer than the guard waits between two looks
        self = getpid();
        // Stay when nobody listens, so the test sees it.
        if (setpgid(0, 0) || write(alive[1], &self, sizeof self) < 0) sleep(15);
        sleep(15);
        _exit(0);
    }
    int status;
    assert(waitpid(parent, &status, 0) == parent && !status);
    childless(life);
    // It also ends what an ended child has left, if the parent dies before
    // it looks.
    assert(!pipe(life));
    assert((parent = fork()) >= 0);
    if (!parent) {
        Job *job = script("sleep 30 & exit 0", 60000);
        while (!job_look(job->pid)) shiki_job_pause(1);
        shiki_job_pause(300);
        _exit(0);
    }
    assert(waitpid(parent, &status, 0) == parent && !status);
    childless(life);
}
static void job_rollback(void) {
    int root = open("jobs", O_RDONLY | O_DIRECTORY), fd;
    struct stat st;
    assert(root >= 0 && !shiki_job_output(root, "log", &fd));
    shiki_job_forget(root, "log", fd);
    close(fd);
    assert(stat("jobs/log", &st) && !shiki_job_output(root, "log", &fd));
    // Another task rotates the new file before the start fails.
    assert(!rename("jobs/log", "jobs/log.1"));
    FILE *file = fopen("jobs/log", "w");
    assert(file && fputs("new", file) >= 0 && !fclose(file));
    shiki_job_forget(root, "log", fd);
    assert(!stat("jobs/log", &st) && st.st_size == 3 && !stat("jobs/log.1", &st));
    close(fd);
    close(root);
    assert(!remove("jobs/log") && !remove("jobs/log.1"));
}

// Child handles of std.process (ADR 0376).
static void jobs(void) {
    job_signals();
    job_orphans();
    job_rollback();
    const char *big = "i=0; while [ $i -lt 10240 ]; do echo 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789; i=$((i+1)); done";
    const char *leave = "test \"$PWD\" = \"$0\" || exit 9; echo here > made; exit 5";
    struct stat st;
    assert(!mkdir("jobs/one", 0777) && !symlink("..", "jobs/up"));
    started("", "jobs.log", big, NULL);
    assert(exit_code() == 0 && exit_code() == 0);
    assert(!stat("jobs/jobs.log", &st) && st.st_size == 1034240);
    use();
    assert(array_item(project(ok("Io.read", 2), 0), 0).word == 0);
    // The argument is relative to its directory and arrives as a full path.
    started("one", "", leave, "one");
    assert(exit_code() == 5 && !stat("jobs/one/made", &st));
    const char *const outside = "expected a relative path inside the permitted directory";
    static const char *const bad[] = {"", ".", "..", "one/..", "one/../one", "one/", "/tmp", "./one", "one//x", "a\\b"};
    for (size_t i = 0; i < sizeof bad / sizeof *bad; ++i) {
        refused(bad[i], "", leave, "one", outside);
        refused("one", "", leave, bad[i], outside);
        if (*bad[i]) refused("", bad[i], big, NULL, outside);
    }
    refused("up", "", leave, "one", "path contains a symbolic link: up");
    refused("up/jobs", "", leave, "one", "path contains a symbolic link: up/jobs");
    refused("one", "", leave, "up", "path contains a symbolic link: up");
    refused("one", "", leave, "up/x", "path contains a symbolic link: up/x");
    refused("", "up", big, NULL, "path contains a symbolic link: up");
    refused("none", "", leave, "one", "none: No such file or directory (os error 2)");
    refused("", "jobs.log", big, NULL, "jobs.log: File exists (os error 17)");
    refused("one", "x.log", leave, "one", "permission denied: Process.start");
    refused("", "", "exit 1", NULL, "permission denied: Process.start");
    // The handle is used once, polled, stopped and released.
    started("", "", "sleep 30 & sleep 30", NULL);
    Resource *r;
    assert(host_lookup((uint64_t)frame->slots[9].owner->fields[0].word, &r) == HOST_OK);
    pid_t pid = r->job->pid, guard = r->job->guard;
    assert(!start("", "", "sleep 30 & sleep 30", NULL) && frame->slots[OUT].word == 1);
    assert(is_text(project(frame->slots[OUT], 0), "process handle already used"));
    use();
    assert(!ok("Io.read", 2).owner);
    err("Io.flush", 1, "process handle is not a stream");
    ok("Io.close", 1);
    ok("Io.close", 1);
    err("Io.read", 2, "process killed");
    assert(gone(guard));
    started("", "", "sleep 30 & sleep 30", NULL);
    assert(host_lookup((uint64_t)frame->slots[9].owner->fields[0].word, &r) == HOST_OK);
    pid = r->job->pid, guard = r->job->guard;
    release(frame, &frame->slots[0]);
    release(frame, &frame->slots[9]);
    assert(kill(pid, 0) && errno == ESRCH && gone(guard));
    // The grant's own deadline, and a cancelled wait.
    started("", "", "sleep 31", NULL);
    use();
    err("Io.read_until", 3, "process deadline exceeded");
    started("", "", "sleep 30 & sleep 30", NULL);
    assert(host_lookup((uint64_t)frame->slots[9].owner->fields[0].word, &r) == HOST_OK);
    pid = r->job->pid;
    use();
    cancel = 0;
    alarm_cancel();
    // The flag is used up. The operation still unwinds and answers nothing.
    assert(perform("Io.read_until", 3) == 1 && !cancel && !frame->slots[OUT].kind);
    assert(kill(pid, 0) && errno == ESRCH);
    started("", "", "kill -TERM $$", NULL);
    use();
    err("Io.read_until", 3, "process terminated without exit code");
    handle();
    use();
    err("Io.read", 2, "process not started");
    release(frame, &frame->slots[0]);
    release(frame, &frame->slots[9]);
    assert(waitpid(-1, NULL, WNOHANG) == -1 && errno == ECHILD);
    assert(!remove("jobs/jobs.log") && !remove("jobs/one/made") && !rmdir("jobs/one") && !remove("jobs/up"));
}

static const char policy[] =
    "{\"files\":{\"root\":\".\",\"allow\":[\"read\",\"create\",\"modify\"],\"temp\":\"./tmp/area\"},"
    "\"file_limit\":32,\"random\":true,\"environment\":[\"SHIKI_B\",\"SHIKI_A\",\"SHIKI_B\"],"
    "\"system\":[\"platform\",\"pid\"],\"signals\":[\"hangup\",\"terminate\"],\"timeout_ms\":500,"
    "\"receive_limit\":1024,\"processes\":[[\"/bin/sh\",\"-c\",\"yes 0123456789\"],[\"/bin/sleep\",\"5\"],"
    "[\"/bin/sh\",\"-c\",\"cat; echo x >&2 && echo ok\"],"
    "[\"/shiki/missing\"]],\"spawns\":[{\"argv\":[\"/bin/sh\",\"-c\",\"cat; echo $K >&2; exit 3\"],"
    "\"stdin\":true,\"env\":{\"K\":\"v\"}}],\"starts\":["
    "{\"argv\":[\"/bin/sh\",\"-c\",\"i=0; while [ $i -lt 10240 ]; do echo 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789; i=$((i+1)); done\"],"
    "\"output\":{\"within\":\"jobs\"},\"timeout_ms\":604800000},"
    "{\"argv\":[\"/bin/sh\",\"-c\",\"test \\\"$PWD\\\" = \\\"$0\\\" || exit 9; echo here > made; exit 5\",{\"within\":\"jobs\"}],"
    "\"cwd\":{\"within\":\"jobs\"},\"timeout_ms\":60000},"
    "{\"argv\":[\"/bin/sh\",\"-c\",\"sleep 30 & sleep 30\"],\"timeout_ms\":3600000},"
    "{\"argv\":[\"/bin/sh\",\"-c\",\"kill -TERM $$\"]},"
    "{\"argv\":[\"/bin/sh\",\"-c\",\"sleep 31\"],\"timeout_ms\":100}]}";

static int accepts(const char *text) {
    FILE *file = fopen("policy.json", "w");
    assert(file && fputs(text, file) >= 0 && !fclose(file));
    static char name[] = "app", option[] = "--policy", path[] = "./policy.json";
    char *argv[] = {name, option, path, NULL};
    int valid = host_start(3, argv);
    assert(!remove("policy.json"));
    return valid;
}

// #601. The runtime checks the shape of the C imports beside its own grants.
static void c_imports(void) {
    assert(accepts("{\"c_functions\":{}}"));
    assert(accepts(
        "{\"clock\":true,\"c_functions\":{"
        "\"identity\":{\"library\":\"fixture.so\",\"params\":[\"Int\"],\"result\":\"Int\"},"
        "\"total\":{\"library\":\"fixture.so\",\"params\":[\"Array[F64]\",\"F64\"],\"result\":\"F64\"}},"
        "\"system\":[\"pid\"]}"));
    assert(grants.clock_allowed && grants.facts == 4);
    // ADR 0375. The element limit is optional and bounded.
    assert(accepts(
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[\"Out[F64]\"],"
        "\"result\":\"CInt\",\"array_limit\":16777216}}}"));
    static const char *const invalid[] = {
        "{\"c_functions\":[]}",
        "{\"c_functions\":{\"f\":{}}}",
        "{\"c_functions\":{},\"c_functions\":{}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[]}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":\"Int\",\"extra\":1}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"library\":\"b.so\",\"params\":[],\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":1,\"params\":[],\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":\"Int\",\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[\"Int\",1],\"result\":\"Int\"}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":false}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":\"Int\",\"array_limit\":0}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":\"Int\",\"array_limit\":16777217}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"result\":\"Int\",\"array_limit\":-1}}}",
        "{\"c_functions\":{\"f\":{\"library\":\"a.so\",\"params\":[],\"array_limit\":1}}}",
        "{\"files\":{\"root\":\".\",\"allow\":[\"read\"],\"c_functions\":{}}}",
    };
    for (size_t i = 0; i < sizeof invalid / sizeof *invalid; ++i) assert(!accepts(invalid[i]));
    host_finish();
}

int main(int argc, char **argv) {
    assert(argc == 2 && !chdir(argv[1]));
    assert(host_start(0, NULL));
    assert(host_argc == 0 && !host_argv);
    frame = calloc(1, sizeof(Frame) + (OUT + 2) * sizeof(Slot));
    assert(frame);
    frame->counts = &counts;
    handles();
    host_finish();
    static const char *const invalid[] = {
        "{\"files\":{\"root\":\".\"}}", "{\"files\":{\"root\":\".\",\"allow\":[]}}",
        "{\"files\":{\"root\":\".\",\"allow\":[\"read\"]},\"read_root\":\".\"}",
        "{\"create_root\":\"missing\"}", "{\"random\":1}", "{\"random\":true,\"random\":true}",
        "{\"system\":[\"uptime\"]}", "{\"signals\":[\"hangup\",\"hangup\"]}", "{\"spawns\":[{}]}",
        "{\"spawns\":[{\"argv\":[\"/a\"],\"shell\":true}]}", "{\"processes\":[\"/a\"]}",
        "{\"receive_limit\":524289}", "{\"receive_limit\":4294967297}", "{\"timeout_ms\":0}", "{\"stream_limit\":1.5}", "{\"idle_timeout_ms\":\"1\"}", "{\"http4\":[]}", "{\"http3\":{}}", "{\"smtp\":null}",
        "{\"event_store\":[]}", "{\"ai\":[]}", "{\"body_limit\":1.5}", "{\"ai\":{\"a\":-1}}",
        "{\"network\":{}}", "{\"network\":[1", "{\"network\":null}", "{\"network\":[],\"network\":[]}",
        "{\"sqlite\":1}", "{\"databases\":[]}", "{\"body_limit\":\"1\"}", "{\"body_limit\":01}", "{\"processes\":[[\"/a\"]", "[]", "",
        "{\"http_max_connections\":0}", "{\"http_max_connections\":1025}", "{\"http_max_connections\":-1}",
        "{\"http_max_connections\":1.5}", "{\"http_max_connections\":\"1\"}", "{\"http_max_connections\":01}",
        "{\"http_max_connections\":null}",
        "{\"http_max_h2_streams\":0}", "{\"http_max_h2_streams\":257}", "{\"http_max_h2_streams\":-1}",
        "{\"http_max_h2_streams\":1.5}", "{\"http_max_h2_streams\":null}",
        "{\"http_max_handlers\":0}", "{\"http_max_handlers\":257}", "{\"http_max_handlers\":-1}",
        "{\"http_max_handlers\":1.5}", "{\"http_max_handlers\":null}",
        "{\"http_response_timeout_ms\":0}", "{\"http_response_timeout_ms\":600001}", "{\"http_response_timeout_ms\":-1}",
        "{\"http_response_timeout_ms\":1.5}", "{\"http_response_timeout_ms\":\"1\"}", "{\"http_response_timeout_ms\":01}",
        "{\"http_response_timeout_ms\":nullify}"
    };
    for (size_t i = 0; i < sizeof invalid / sizeof *invalid; ++i) assert(!accepts(invalid[i]));
    assert(accepts("{\"spawns\":[],\"processes\":[],\"environment\":[],\"system\":[],\"signals\":[]}"));
    host_finish();
    // The host provider reads these grants. Here only their shape matters.
    assert(accepts("{\"network\":[\"127.0.0.1:1\"],\"udp\":[{\"bind\":\"127.0.0.1:0\",\"peers\":[]}],"
                   "\"sqlite\":true,\"body_limit\":null,\"stream_limit\":1073741824,\"idle_timeout_ms\":1,\"databases\":{\"a\":{\"rows\":1}},\"database\":null}"));
    host_finish();
    assert(accepts("{\"http3\":[],\"webrtc\":[],\"smtp\":[],\"serial_ports\":[\"/dev/a\"],\"event_store\":\"a.db\","
                   "\"ai\":null,\"ai_embed\":{},\"ai_rerank\":{},\"ai_stream\":{},\"ai_tools\":{\"a\":[-1.5e+3,0.5]}}"));
    host_finish();
    // ADR 0392 HTTP server limit and timeout bounds (edges and optional null).
    assert(accepts("{\"http_max_connections\":1,\"http_max_h2_streams\":1,\"http_max_handlers\":1,\"http_response_timeout_ms\":1}"));
    host_finish();
    assert(accepts("{\"http_max_connections\":1024,\"http_max_h2_streams\":256,\"http_max_handlers\":256,\"http_response_timeout_ms\":600000}"));
    host_finish();
    assert(accepts("{\"http_response_timeout_ms\":null}"));
    host_finish();
    // A directory of a start grant must exist, and only a value may vary.
    assert(!accepts(policy) && !mkdir("jobs", 0777));
    static const char *const starts[] = {
        "{\"starts\":{}}", "{\"starts\":[{}]}", "{\"starts\":[{\"argv\":[]}]}", "{\"starts\":[{\"argv\":[{\"within\":\"jobs\"}]}]}",
        "{\"starts\":[{\"argv\":[\"a\"]}]}", "{\"starts\":[{\"argv\":[\"/a\"],\"cwd\":\"jobs\"}]}",
        "{\"starts\":[{\"argv\":[\"/a\"],\"output\":[\"jobs\"]}]}", "{\"starts\":[{\"argv\":[\"/a\"],\"timeout_ms\":null}]}",
        "{\"starts\":[{\"argv\":[\"/a\",{}]}]}", "{\"starts\":[{\"argv\":[\"/a\",{\"within\":1}]}]}",
        "{\"starts\":[{\"argv\":[\"/a\",{\"within\":\"jobs\",\"glob\":\"*\"}]}]}",
        "{\"starts\":[{\"argv\":[\"/a\"],\"output\":\"jobs\"}]}", "{\"starts\":[{\"argv\":[\"/a\"],\"stdin\":true}]}",
        "{\"starts\":[{\"argv\":[\"/a\"],\"timeout_ms\":0}]}", "{\"starts\":[{\"argv\":[\"/a\"],\"timeout_ms\":604800001}]}",
        "{\"starts\":[{\"argv\":[\"/a\"],\"cwd\":{\"within\":\"policy.json\"}}]}", "{\"timeout_ms\":600001}",
        "{\"spawns\":[{\"argv\":[\"/a\"],\"timeout_ms\":1}]}", "{\"spawns\":[{\"argv\":[\"/a\",{\"within\":\"jobs\"}]}]}"
    };
    for (size_t i = 0; i < sizeof starts / sizeof *starts; ++i) assert(!accepts(starts[i]));
    host_finish();
    assert(accepts(policy));
    files();
    for (int i = 0; i <= OUT; ++i) release(frame, &frame->slots[i]);
    random_access();
    for (int i = 0; i <= OUT; ++i) release(frame, &frame->slots[i]);
    facts();
    for (int i = 0; i <= OUT; ++i) release(frame, &frame->slots[i]);
    text_array(1, NULL, 0);
    set(0, TEXT, "relative");
    processes();
    jobs();
    for (int i = 0; i <= OUT; ++i) release(frame, &frame->slots[i]);
    assert(resources.opened == resources.dropped);
    host_finish();
    assert(!rmdir("jobs"));
    assert(!rmdir("tmp/area") && !rmdir("tmp"));
    assert(counts.alloc_count == counts.free_count);
    free(frame);
}
