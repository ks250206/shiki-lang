#ifdef SHIKI_USER_HOST
// OS resources of a standalone program. A value never holds a descriptor or a
// pointer to one: its private wrapper keeps an opaque handle with the meaning
// of Host Provider ABI v2 (ADR 0349), checked against this table on every use.
// Parallel collection kernels perform no host operation. Tasks do, on several
// threads (ADR 0352).
#include <stdarg.h>
#include <sys/stat.h>
#ifndef _WIN32
#include <fcntl.h>
#include <unistd.h>
#endif
#ifdef SHIKI_TASKS
// `host_lock` guards the resource table with its files, the temporary entries
// and the C library calls that share a buffer. Releasing a value can drop a
// handle, so a thread may take it again. It is never held while a program
// waits: standard input has its own lock, and processes and signals wait
// without one. The task provider calls back into `release`, so nothing calls
// the provider with a lock held.
static LOCK host_mutex = LOCK_INIT, input_mutex = LOCK_INIT;
static SHIKI_TLS U host_depth;
static void host_lock(void) { if (!host_depth++) lock(&host_mutex); }
static void host_unlock(void) { if (!--host_depth) unlock(&host_mutex); }
#define input_lock() lock(&input_mutex)
#define input_unlock() unlock(&input_mutex)
#else
#define host_lock() ((void)0)
#define host_unlock() ((void)0)
#define input_lock() ((void)0)
#define input_unlock() ((void)0)
#endif
#if (defined(SHIKI_HOST_PROCESS) || defined(SHIKI_NET)) && !defined(_WIN32)
#include <signal.h>
// A child or a network peer that stops reading must not end the program. The
// last of the users restores the action. A child starts with the default one.
static void host_pipes(int change) {
    static struct sigaction previous;
    static int running;
    struct sigaction ignore;
    memset(&ignore, 0, sizeof ignore);
    ignore.sa_handler = SIG_IGN;
    host_lock();
    if (change > 0 && !running) sigaction(SIGPIPE, &ignore, &previous);
    running += change;
    if (!running) sigaction(SIGPIPE, &previous, NULL);
    host_unlock();
}
#endif
// Child handles of std.process. A program without processes has none.
#if defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
#define SHIKI_JOBS
enum { JOB_NONE, JOB_READY, JOB_USED };
#endif
static HostPolicy grants;
#define HOST_CHUNK 65536u
enum { HOST_OK = 0, HOST_INVALID = 3 };
enum {
    FILE_READER, FILE_WRITER, BYTE_BUFFER, STDIN_STREAM,
    STDOUT_STREAM, STDERR_STREAM, FILE_LINES, CSV_RECORDS
};
enum { STREAM_OPEN, STREAM_END, STREAM_CLOSED };
typedef struct {
    U generation;   // of the live handle, or of the next one in a free row
    int live, kind, state;
    U next_free;    // index + 1
    int fd;         // -1 without a file of its own
    int append;     // a writer that adds to the end of the file
    uint64_t position;              // of the next byte to flush or to read ahead
    unsigned char *data;            // unread or unwritten bytes in start..end
    size_t start, end, capacity;
    U delimiter;    // CSV dialect and the number of records returned
    unsigned char quote;
    size_t records;
#ifdef SHIKI_JOBS
    int started;    // a child handle: JOB_NONE, JOB_READY or JOB_USED
    Job *job;       // its child, once started
#endif
} Resource;
static struct {
    Resource **rows;   // each at an address of its own, which never changes
    U n, capacity, free;
    size_t opened, dropped;
} resources;

// The text of this thread's last failure. The operation copies it into a
// String before it ends.
static SHIKI_TLS char *host_message;
// shiki_rt_poll reports a cancellation once. An operation that takes it while
// it waits leaves it here, and host_answer unwinds instead of returning.
static SHIKI_TLS int host_stopped;
static int host_poll(Context *ctx) { return host_stopped || (host_stopped = shiki_rt_poll(ctx) != 0); }
static const char *host_error(const char *format, ...) {
    va_list args, again;
    va_start(args, format);
    va_copy(again, args);
    int n = vsnprintf(NULL, 0, format, args);
    char *text = n < 0 ? NULL : malloc((size_t)n + 1);
    if (text) vsnprintf(text, (size_t)n + 1, format, again);
    va_end(again);
    va_end(args);
    if (!text) return "allocation failed";
    free(host_message);
    return host_message = text;
}

// Name the path the program passed, never the resolved host path. Without a
// path this is the bare platform text, as for a stream or a process. errno
// still holds the code afterwards.
static const char *host_os(int code, const char *path) {
    const char *what = code == ENOENT ? "file not found"
        : code == EACCES || code == EPERM ? "permission denied"
        : code == EEXIST ? "file already exists"
        : code == EISDIR ? "is a directory"
        : code == ENOTDIR ? "not a directory"
        : code == ENOTEMPTY ? "directory not empty" : NULL;
#ifdef ELOOP
    // Guest paths never pass through a symbolic link.
    if (code == ELOOP) what = "permission denied";
#endif
    host_lock(); // strerror may share its buffer
    const char *error = !path ? host_error("%s (os error %d)", strerror(code), code)
        : what ? host_error("%s: %s", what, path)
        : host_error("%s: %s (os error %d)", path, strerror(code), code);
    host_unlock();
    errno = code;
    return error;
}

static const char *host_text_size(uint64_t size, size_t limit) {
    if (size <= limit) return NULL;
    return limit == 4*MIB ? "text exceeds 4 MiB" : host_error("text exceeds %zu bytes", limit);
}

static char *host_copy(const void *p, size_t n) {
    char *text = malloc(n+1);
    if (!text) return NULL;
    if (n) memcpy(text, p, n);
    text[n] = 0;
    return text;
}
// A guest path as a C string, after the check every file operation shares.
static const char *host_path(Slot v, char **out) {
    *out = NULL;
    char *path = v.u.len && memchr(v.ptr, 0, v.u.len) ? NULL : host_copy(v.ptr, v.u.len);
    if (path && relative_path(path)) { *out = path; return NULL; }
    free(path);
    return "expected a relative path inside the granted directory";
}

static int host_close_fd(int fd) {
#ifdef _WIN32
    return _close(fd);
#else
    return close(fd);
#endif
}
static int64_t host_read_fd(int fd, void *p, size_t n) {
#ifdef _WIN32
    return _read(fd, p, (unsigned)n);
#else
    for (;;) {
        ssize_t got = read(fd, p, n);
        if (got >= 0 || errno != EINTR) return got;
    }
#endif
}
// Read at an offset. Windows has no pread, so the file's own cursor moves, and
// nothing relies on it: every sequential read passes its offset too. The
// caller holds the resource table.
static int64_t host_read_at(int fd, void *p, size_t n, uint64_t at) {
#ifdef _WIN32
    if (_lseeki64(fd, (__int64)at, SEEK_SET) < 0) return -1;
    return _read(fd, p, (unsigned)n);
#else
    for (;;) {
        ssize_t got = pread(fd, p, n, (off_t)at);
        if (got >= 0 || errno != EINTR) return got;
    }
#endif
}
static const char *host_file_size(int fd, uint64_t *size) {
#ifdef _WIN32
    struct _stat64 st;
    if (_fstat64(fd, &st)) return host_os(errno, NULL);
#else
    struct stat st;
    if (fstat(fd, &st)) return host_os(errno, NULL);
#endif
    *size = (uint64_t)st.st_size;
    return NULL;
}
// `base + offset` as one of the positions 0..size of a file (ADR 0381).
static const char *host_position(uint64_t base, int64_t offset, uint64_t size, uint64_t *at) {
    if (offset < 0 && base < 0 - (uint64_t)offset) return "position is before the start of the file";
    *at = base + (uint64_t)offset; // both are below 2^63
    return *at > size ? "position is past the end of the file" : NULL;
}
// Write everything or return the error number.
static int host_write_fd(int fd, const unsigned char *p, size_t n) {
    while (n) {
#ifdef _WIN32
        int done = _write(fd, p, n < 1u << 30 ? (unsigned)n : 1u << 30);
#else
        ssize_t done = write(fd, p, n);
        if (done < 0 && errno == EINTR) continue;
#endif
        if (done <= 0) return done ? errno : EIO;
        p += done;
        n -= (size_t)done;
    }
    return 0;
}

// Values. A handle displays as its name alone, like an interpreter handle.
static int host_bytes(Frame *f, Slot *v, U kind, const void *src, size_t n) {
    Header *h = allocate(f, n, 1);
    if (!h) return 0;
    if (n) memcpy(h->fields, src, n);
    *v = (Slot){.kind = kind, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}
static const char *host_some(Frame *f, Slot *v, U kind, const void *src, size_t n) {
    if (!host_bytes(f, v, kind, src, n)) return "allocation failed";
    v->inner = kind;
    v->kind = NICHE_OPT;
    return NULL;
}
static const char *host_record(Frame *f, const char *type, Slot *fields, size_t n, Slot *v) {
    Header *h = allocate_fixed(f, n);
    if (!h) {
        for (size_t i = 0; i < n; ++i) release(f, &fields[i]);
        return "allocation failed";
    }
    memcpy(h->fields, fields, n * sizeof(Slot));
    h->len = n;
    h->depth = 1;
    h->desc->name = type;
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = n};
    return NULL;
}
static const char *host_none(Slot *v) {
    v->kind = NICHE_OPT;
    return NULL;
}
static int host_kind(const Header *h) {
    return h->desc && h->desc->finalizer == FINAL_HOST ? (int)h->tag : -1;
}

static U host_lookup(uint64_t handle, Resource **out) {
    U index = (U)handle;
    if (!index || index > resources.n) return HOST_INVALID;
    Resource *r = resources.rows[index-1];
    if (!r->live || r->generation != (U)(handle >> 32)) return HOST_INVALID;
    *out = r;
    return HOST_OK;
}

// Take ownership of `fd` even on failure.
static const char *host_open(Frame *f, int kind, int fd, Slot *v, Resource **out) {
    host_lock();
    U index = resources.free;
    if (!index) {
        if (resources.n == resources.capacity) {
            U cap = resources.capacity ? resources.capacity : 4;
            Resource **rows = cap > UINT32_MAX/2 ? NULL
                : realloc(resources.rows, 2*(size_t)cap * sizeof *rows);
            if (!rows) goto failed;
            resources.rows = rows;
            resources.capacity = 2*cap;
        }
        Resource *row = malloc(sizeof *row);
        if (!row) goto failed;
        *row = (Resource){.generation = 1, .fd = -1};
        resources.rows[resources.n] = row;
        resources.free = index = ++resources.n;
    }
    Header *h = allocate(f, 1, sizeof(Slot));
    if (!h) goto failed;
    Resource *r = resources.rows[index-1];
    resources.free = r->next_free;
    *r = (Resource){.generation = r->generation, .live = 1, .kind = kind, .fd = fd};
    ++resources.opened;
    h->desc->name = handle_types[kind];
    h->desc->finalizer = FINAL_HOST;
    h->tag = (U)(kind);
    h->depth = 1;
    h->fields[0] = (Slot){.kind = INTEGER,
        .word = (int64_t)((uint64_t)r->generation << 32 | index)};
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    if (out) *out = r;
    host_unlock();
    return NULL;
failed:
    host_unlock();
    if (fd >= 0) host_close_fd(fd);
    return "allocation failed";
}

// Give up the file and the buffer. Every alias then sees the new state.
static void stream_end(Resource *r, int state) {
    if (r->fd >= 0) host_close_fd(r->fd);
    free(r->data);
    r->fd = -1;
    r->data = NULL;
    r->start = r->end = r->capacity = 0;
    r->state = state;
}

static const char *writer_spill(Resource *r, size_t limit);

// The last value holding the handle is gone, on a normal return or while a
// trap or exit unwinds. The row's next handle has another generation.
static void host_drop(uint64_t handle) {
    Resource *r;
#ifdef SHIKI_JOBS
    Job *job = NULL;
#endif
    host_lock();
    if (host_lookup(handle, &r) != HOST_OK) goto done;
    if (r->kind == FILE_WRITER && r->state == STREAM_OPEN) {
        // Nobody reads this failure, but an operation that releases a handle
        // may still need its own.
        char *message = host_message;
        host_message = NULL;
        writer_spill(r, grants.limit);
        free(host_message);
        host_message = message;
    }
    stream_end(r, STREAM_CLOSED);
#ifdef SHIKI_JOBS
    job = r->job;
    r->job = NULL;
#endif
    r->live = 0;
    ++resources.dropped;
    if (r->generation == UINT32_MAX) goto done; // retire the row
    ++r->generation;
    r->next_free = resources.free;
    resources.free = (U)handle;
done:
    host_unlock();
#ifdef SHIKI_JOBS
    // No other value holds the handle, so nothing else uses this job.
    if (job) shiki_job_free(job);
#endif
}

// Reserve `n` more bytes after `end`, reclaiming the consumed prefix.
static int stream_reserve(Resource *r, size_t n) {
    if (r->start && (r->start == r->end || r->start > HOST_CHUNK)) {
        memmove(r->data, r->data + r->start, r->end - r->start);
        r->end -= r->start;
        r->start = 0;
    }
    if (n <= r->capacity - r->end) return 1;
    if (n > SIZE_MAX/2 - r->end) return 0;
    size_t cap = r->capacity ? r->capacity : n;
    while (cap < r->end + n) cap *= 2;
    unsigned char *data = realloc(r->data, cap);
    if (!data) return 0;
    r->data = data;
    r->capacity = cap;
    return 1;
}
static const char *stream_append(Resource *r, const unsigned char *p, size_t n) {
    if (!stream_reserve(r, n)) return "allocation failed";
    if (n) memcpy(r->data + r->end, p, n);
    r->end += n;
    return NULL;
}

// Standard input is one position for the whole process: `Stdin` handles and
// Cli.read_line take whole lines from it, so a line that one of them left
// half read is finished by the next one. `console_line` counts the unread
// bytes of that line and `console` may hold later input as well.
static Resource console = {.fd = 0};
static size_t console_line;
static const char *console_fill(void) {
    size_t seen = 0;
    if (console_line) return NULL;
    fflush(stdout); // a prompt must be visible before the program waits
    for (;;) {
        unsigned char *p = console.data ? console.data + console.start : NULL;
        size_t n = console.end - console.start;
        unsigned char *lf = n > seen ? memchr(p + seen, '\n', n - seen) : NULL;
        if (lf) { console_line = (size_t)(lf - p) + 1; break; }
        seen = n;
        if (n > 64*MIB) return "line exceeds 67108864 bytes";
        if (!stream_reserve(&console, HOST_CHUNK)) return "allocation failed";
        int64_t got = host_read_fd(0, console.data + console.end, HOST_CHUNK);
        if (got < 0) return host_os(errno, NULL);
        if (!got) { console_line = n; break; }
        console.end += (size_t)got;
    }
    if (!host_utf8(console.data + console.start, console_line)) {
        console.start += console_line;
        console_line = 0;
        return "stream did not contain valid UTF-8";
    }
    return NULL;
}

// The unread bytes at hand. An empty window means the end of the stream.
static const char *stream_window(Resource *r, const unsigned char **p, size_t *n) {
    const char *error = NULL;
    if (r->kind == STDIN_STREAM) {
        error = console_fill();
        r = &console;
        *n = console_line;
    } else {
        if (r->start == r->end && r->fd >= 0) {
            if (!stream_reserve(r, HOST_CHUNK)) return "allocation failed";
            int64_t got = host_read_at(r->fd, r->data, HOST_CHUNK, r->position);
            if (got < 0) return host_os(errno, NULL);
            r->end = (size_t)got;
            r->position += (uint64_t)got;
        }
        *n = r->end - r->start;
    }
    *p = r->data + (r->data ? r->start : 0);
    return error;
}
static void stream_consume(Resource *r, size_t n) {
    if (r->kind == STDIN_STREAM) { console.start += n; console_line -= n; }
    else r->start += n;
}

typedef struct {
    unsigned char *p;
    size_t n, capacity;
} Bytes;
static int bytes_add(Bytes *b, const unsigned char *p, size_t n) {
    if (n > b->capacity - b->n) {
        size_t cap = b->capacity ? b->capacity : 256;
        while (cap < b->n + n) cap *= 2;
        unsigned char *larger = realloc(b->p, cap);
        if (!larger) return 0;
        b->p = larger;
        b->capacity = cap;
    }
    if (n) memcpy(b->p + b->n, p, n);
    b->n += n;
    return 1;
}

// Read through the delimiter without consuming more than `cap` bytes.
// `found` is 0 at the end of the stream or after `cap` bytes without one.
static const char *stream_scan(Resource *r, int delimiter, size_t cap, Bytes *out, int *found) {
    *found = 0;
    while (out->n < cap) {
        const unsigned char *p;
        size_t n;
        const char *error = stream_window(r, &p, &n);
        if (error || !n) return error;
        if (n > cap - out->n) n = cap - out->n;
        const unsigned char *hit = memchr(p, delimiter, n);
        if (hit) n = (size_t)(hit - p) + 1;
        if (!bytes_add(out, p, n)) return "allocation failed";
        stream_consume(r, n);
        if (hit) { *found = 1; return NULL; }
    }
    return NULL;
}

static size_t without_line_end(const Bytes *b) {
    size_t n = b->n;
    if (n && b->p[n-1] == '\n' && --n && b->p[n-1] == '\r') --n;
    return n;
}

static size_t chunk_limit(void) {
    return grants.limit < 16*MIB ? grants.limit : 16*MIB;
}

// Io.read, Io.read_until and Io.read_line on any readable stream. A size or
// delimiter outside its range leaves the stream open, a failed read closes it.
static const char *stream_read(Frame *f, Resource *r, const char *name, Slot a, Slot b, Slot *v) {
    size_t limit = grants.limit;
    if (!strcmp(name, "Io.read")) {
        if (a.word < 1) return "expected a positive read size";
        const unsigned char *p;
        size_t n, size = chunk_limit();
        const char *error = stream_window(r, &p, &n);
        if (error) { stream_end(r, STREAM_CLOSED); return error; }
        if (!n) return host_none(v);
        if (n > size) n = size;
        if ((uint64_t)a.word < n) n = (size_t)a.word;
        error = host_some(f, v, BYTE_ARRAY, p, n);
        if (!error) stream_consume(r, n);
        return error;
    }
    int found, line = !strcmp(name, "Io.read_line");
    size_t cap = limit+2; // two more bytes may belong to a CRLF
    if (!line) {
        if (a.word < 0 || a.word > 255) return "expected a delimiter byte of 0..255";
        cap = chunk_limit();
        if (b.word < 1 || (uint64_t)b.word > cap)
            return host_error("expected a read size of 1..%zu", cap);
        cap = (size_t)b.word;
    }
    Bytes data = {0};
    const char *error = stream_scan(r, line ? '\n' : (int)a.word, cap, &data, &found);
    size_t n = line ? without_line_end(&data) : data.n;
    if (!error && !data.n) error = host_none(v);
    else if (!error) {
        if (line && ((!found && data.n == cap) || n > limit))
            error = host_error("line exceeds %zu bytes", limit);
        else if (!line && !found && data.n == cap)
            error = host_error("delimiter not found within %zu bytes", cap);
        else if (line && !host_utf8(data.p, n)) error = "invalid UTF-8 line";
        else error = host_some(f, v, line ? TEXT : BYTE_ARRAY, data.p, n);
    }
    free(data.p);
    if (error) stream_end(r, STREAM_CLOSED);
    return error;
}

// UTF-8 text or an Array[Int] of bytes, without a copy when it is packed.
static const char *host_data(Slot v, const unsigned char **p, size_t *n, unsigned char **owned) {
    *owned = NULL;
    *p = v.ptr;
    *n = v.u.len;
    if (v.kind == TEXT) return NULL;
    if (*n > 16*MIB) return "byte limit exceeded";
    if (v.kind == BYTE_ARRAY) return NULL;
    if (!(*owned = malloc(*n ? *n : 1))) return "allocation failed";
    for (size_t i = 0; i < *n; ++i) {
        int64_t byte = array_item(v, i).word;
        if (byte < 0 || byte > 255) { free(*owned); *owned = NULL; return "byte outside 0..255"; }
        (*owned)[i] = (unsigned char)byte;
    }
    *p = *owned;
    return NULL;
}

// Compare with the file's size now, not one cached at open time, so other
// writers of the same file count.
static const char *writer_fits(Resource *r, size_t extra, size_t limit, int *fits) {
    uint64_t disk, pending = (uint64_t)r->end + extra;
    const char *error = host_file_size(r->fd, &disk);
    if (error) return error;
    uint64_t end = (r->append ? disk : r->position) + pending;
    if (end < disk) end = disk;
    *fits = end <= limit;
    return NULL;
}
static const char *writer_spill(Resource *r, size_t limit) {
    if (!r->end) return NULL;
    int fits = 0;
    const char *error = writer_fits(r, 0, limit, &fits);
    if (!error && !fits) error = host_error("file would exceed %zu bytes", limit);
    if (!error) {
        int code = host_write_fd(r->fd, r->data, r->end);
        if (code) error = host_os(code, NULL);
    }
    if (error) { // nothing retries later
        stream_end(r, STREAM_CLOSED);
        return error;
    }
    r->position += r->end;
    r->end = 0;
    return NULL;
}
static const char *writer_call(Resource *r, const char *name, Slot data) {
    size_t limit = grants.limit, n;
    if (strcmp(name, "Io.write")) return writer_spill(r, limit);
    const unsigned char *p;
    unsigned char *owned;
    int fits = 0;
    const char *error = host_data(data, &p, &n, &owned);
    if (error) return error;
    error = writer_fits(r, n, limit, &fits);
    if (error) stream_end(r, STREAM_CLOSED);
    else if (!fits) error = host_error("file would exceed %zu bytes", limit);
    else if (!(error = stream_append(r, p, n)) && r->end >= HOST_CHUNK) error = writer_spill(r, limit);
    free(owned);
    return error;
}

static const char *console_write(FILE *file, const char *name, Slot data) {
    int relayed = 0;
#ifdef SHIKI_TASKS
    relayed = file == stdout && task_running();
#endif
    if (!strcmp(name, "Io.write")) {
        const unsigned char *p;
        size_t n;
        unsigned char *owned;
        const char *error = host_data(data, &p, &n, &owned);
        if (error) return error;
        errno = 0;
#ifdef SHIKI_TASKS
        if (relayed && task_relay(p, n)) error = host_os(errno ? errno : EIO, NULL);
        if (relayed) { free(owned); return error; }
#endif
        if (n && fwrite(p, 1, n, file) != n) error = host_os(errno, NULL);
        free(owned);
        if (error || file == stdout) return error;
    }
    return !relayed && fflush(file) ? host_os(errno, NULL) : NULL;
}

static const char *host_stream(Frame *f, Resource *r, const char *name, Slot a, Slot b, Slot *v) {
    const char *error;
    if (!strcmp(name, "Io.close")) {
        error = r->kind == FILE_WRITER && r->state == STREAM_OPEN
              ? writer_spill(r, grants.limit) : NULL;
        stream_end(r, STREAM_CLOSED);
        return error;
    }
    if (r->state == STREAM_CLOSED) return "stream closed";
    switch (r->kind) {
    case FILE_WRITER: return writer_call(r, name, a);
    case STDOUT_STREAM: return console_write(stdout, name, a);
    case STDERR_STREAM: return console_write(stderr, name, a);
    case FILE_READER:
        if (r->state == STREAM_END) return host_none(v);
        error = stream_read(f, r, name, a, b, v);
        // The file stays open: a seek leaves the end again.
        if (!error && !v->owner) r->state = STREAM_END;
        return error;
    case BYTE_BUFFER:
        if (!strcmp(name, "Io.flush")) return NULL;
        if (!strcmp(name, "Io.contents")) {
            size_t n = r->end - r->start;
            if (n > 16*MIB) return "byte limit exceeded";
            return host_bytes(f, v, BYTE_ARRAY, n ? r->data + r->start : NULL, n)
                 ? NULL : "allocation failed";
        }
        if (!strcmp(name, "Io.write")) {
            const unsigned char *p;
            size_t n;
            unsigned char *owned;
            if ((error = host_data(a, &p, &n, &owned))) return error;
            if (n > grants.limit || r->end - r->start > grants.limit - n)
                error = host_error("buffer would exceed %u bytes", grants.limit);
            else error = stream_append(r, p, n);
            free(owned);
            return error;
        }
    }
    return stream_read(f, r, name, a, b, v);
}

// Fs.read_at, Fs.seek and Fs.position. No failure closes the reader.
static const char *reader_random(Frame *f, Resource *r, const char *name, Slot a, Slot b, Slot *v) {
    if (r->state == STREAM_CLOSED) return "stream closed";
    // What was read ahead has not been consumed yet.
    uint64_t current = r->position - (r->end - r->start), size, at;
    if (!strcmp(name, "Fs.position")) {
        *v = (Slot){.kind = INTEGER, .word = (int64_t)current};
        return NULL;
    }
    const char *error;
    if (!strcmp(name, "Fs.seek")) {
        if ((error = host_file_size(r->fd, &size))) return error;
        uint64_t base;
        if (a.u.len == 5 && !memcmp(a.ptr, "start", 5)) base = 0;
        else if (a.u.len == 7 && !memcmp(a.ptr, "current", 7)) base = current;
        else if (a.u.len == 3 && !memcmp(a.ptr, "end", 3)) base = size;
        else return "expected a seek origin of start, current or end";
        if ((error = host_position(base, b.word, size, &at))) return error;
        r->start = r->end = 0;
        r->position = at;
        r->state = STREAM_OPEN;
        *v = (Slot){.kind = INTEGER, .word = (int64_t)at};
        return NULL;
    }
    size_t limit = chunk_limit(), n = 0;
    if (b.word < 1 || (uint64_t)b.word > limit)
        return host_error("expected a read size of 1..%zu", limit);
    if ((error = host_file_size(r->fd, &size)) || (error = host_position(0, a.word, size, &at))) return error;
    size_t want = size-at < (uint64_t)b.word ? (size_t)(size-at) : (size_t)b.word;
    Header *h = allocate(f, want, 1);
    if (!h) return "allocation failed";
    *v = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields};
    while (n < want) {
        int64_t got = host_read_at(r->fd, (unsigned char *)h->fields + n, want-n, at+n);
        if (got < 0) return host_os(errno, NULL);
        if (!got) break;
        n += (size_t)got;
    }
    v->u.len = n;
    return NULL;
}

static const char *host_read_line(Frame *f, Slot *v) {
    // Finishing a line that a byte read split can start inside a scalar.
    const char *error = console_fill();
    if (error) return error;
    if (!console_line) return host_none(v);
    Bytes line = {console.data + console.start, console_line, 0};
    size_t n = without_line_end(&line);
    error = host_utf8(line.p, n) ? host_some(f, v, TEXT, line.p, n) : "invalid UTF-8 line";
    console.start += console_line;
    console_line = 0;
    return error;
}

// Fs.lines: at most `limit` bytes per line, before looking for its end.
static const char *lines_next(Frame *f, Resource *r, Slot *v) {
    size_t limit = grants.limit;
    int found;
    Bytes line = {0};
    const char *error = stream_scan(r, '\n', limit+2, &line, &found);
    if (!error && !line.n) { free(line.p); return host_none(v); }
    size_t n = without_line_end(&line);
    if (!error) error = host_text_size(n, limit);
    if (!error) error = host_utf8(line.p, n) ? host_some(f, v, TEXT, line.p, n) : "invalid UTF-8";
    free(line.p);
    return error;
}

// Fs.csv. The scan finds the LF that ends a record: one outside quotes, where
// a quote opens a cell only at its first byte (RFC 4180).
typedef struct {
    enum { FIELD_START, UNQUOTED, QUOTED, QUOTED_END } state;
    unsigned char delimiter[4], quote;
    size_t width, matched;
} CsvScan;
static size_t utf8_encode(U c, unsigned char *out) {
    if (c < 128) { out[0] = (unsigned char)c; return 1; }
    size_t n = c < 2048 ? 2 : c < 65536 ? 3 : 4;
    for (size_t i = n; --i; c >>= 6) out[i] = (unsigned char)(128 | (c & 63));
    out[0] = (unsigned char)((n == 2 ? 192 : n == 3 ? 224 : 240) | c);
    return n;
}
static int csv_step(CsvScan *s, unsigned char b) {
    if (s->state == QUOTED) {
        if (b == s->quote) s->state = QUOTED_END;
        return 0;
    }
    if (s->state != UNQUOTED && b == s->quote) { s->state = QUOTED; return 0; }
    if (b == '\n') return 1;
    if (s->state != UNQUOTED) s->matched = 0;
    s->state = UNQUOTED;
    if (b == s->delimiter[s->matched]) {
        if (++s->matched == s->width) { s->matched = 0; s->state = FIELD_START; }
    } else s->matched = b == s->delimiter[0];
    return 0;
}

static const char *csv_scan(Resource *r, size_t limit, Bytes *data) {
    static const unsigned char bom[] = {0xef, 0xbb, 0xbf};
    CsvScan scan = {FIELD_START, {0}, r->quote, 0, 0};
    scan.width = utf8_encode(r->delimiter, scan.delimiter);
    size_t skipped = r->records ? 3 : 0;
    // Two bytes may belong to a CRLF and three to a leading BOM.
    size_t slack = r->records ? 2 : 5;
    for (int ended = 0; !ended;) {
        const unsigned char *p;
        size_t n, used = 0;
        const char *error = stream_window(r, &p, &n);
        if (error || !n) return error;
        while (used < n && !ended) {
            unsigned char b = p[used++];
            if (skipped < 3) {
                if (b == bom[skipped]) { ++skipped; continue; }
                for (size_t i = 0; i < skipped; ++i) csv_step(&scan, bom[i]);
                skipped = 3;
            }
            ended = csv_step(&scan, b);
        }
        if (data->n + used > limit + slack)
            return host_error("CSV record %zu exceeds %zu bytes", r->records+1, limit);
        if (!bytes_add(data, p, used)) return "allocation failed";
        stream_consume(r, used);
    }
    return NULL;
}

// One cell from `*at`. A doubled quote inside quotes stands for itself; an
// unquoted empty cell is None.
static const char *csv_cell(Frame *f, const Resource *r, const unsigned char *p, size_t n,
                            size_t *at, const unsigned char *delimiter, size_t width, Slot *v) {
    size_t i = *at;
    if (i < n && p[i] == r->quote) {
        Bytes cell = {0};
        const char *error = NULL;
        for (size_t start = ++i;; ++i) {
            if (i == n) { error = "unexpected end of input"; break; }
            if (p[i] != r->quote) continue;
            int doubled = i+1 < n && p[i+1] == r->quote;
            if (!bytes_add(&cell, p+start, i-start + (size_t)doubled)) { error = "allocation failed"; break; }
            ++i;
            if (!doubled) break;
            start = i+1;
        }
        *at = i;
        if (!error) error = host_some(f, v, TEXT, cell.p, cell.n);
        free(cell.p);
        return error;
    }
    while (i < n && p[i] != '\r' && p[i] != '\n' && p[i] != r->quote &&
           !(n-i >= width && !memcmp(p+i, delimiter, width))) ++i;
    size_t start = *at;
    *at = i;
    return i == start ? host_none(v) : host_some(f, v, TEXT, p+start, i-start);
}

static const char *csv_record(Frame *f, Resource *r, const unsigned char *p, size_t n, Slot *v) {
    unsigned char delimiter[4];
    size_t width = utf8_encode(r->delimiter, delimiter), at = 0;
    Header *h = allocate(f, 8, sizeof(Slot));
    if (!h) return "allocation failed";
    h->depth = 2;
    *v = (Slot){.kind = NICHE_OPT, .inner = ARRAY, .owner = h, .ptr = h->fields};
    for (;;) {
        if (h->len == 65536) return "too many columns";
        if (h->len == buffer(h)->capacity) {
            Slot *larger = realloc(h->fields, 2*buffer(h)->capacity * sizeof(Slot));
            if (!larger) return "allocation failed";
            memset(larger + buffer(h)->capacity, 0, buffer(h)->capacity * sizeof(Slot));
            v->ptr = h->fields = larger;
            buffer(h)->capacity *= 2;
        }
        const char *error = csv_cell(f, r, p, n, &at, delimiter, width, &h->fields[h->len]);
        if (error) return error;
        v->u.len = ++h->len;
        if (n-at >= width && !memcmp(p+at, delimiter, width)) { at += width; continue; }
        if (at < n && p[at] == '\r') {
            if (++at == n || p[at] != '\n') return "expected LF after CR";
            ++at;
        } else if (at < n && p[at] == '\n') ++at;
        else if (at < n) return "unexpected quote or data after closing quote";
        return at < n ? "unexpected data after record" : NULL;
    }
}

static const char *records_next(Frame *f, Resource *r, Slot *v) {
    size_t limit = grants.limit;
    Bytes data = {0};
    const char *error = csv_scan(r, limit, &data);
    size_t start = !r->records && data.n >= 3 && !memcmp(data.p, "\xef\xbb\xbf", 3) ? 3 : 0;
    if (!error && data.n == start) error = host_none(v);
    else if (!error) {
        size_t record = ++r->records;
        Bytes body = {data.p+start, data.n-start, 0};
        if (without_line_end(&body) > limit)
            error = host_error("CSV record %zu exceeds %zu bytes", record, limit);
        else if (!host_utf8(body.p, body.n))
            error = host_error("CSV record %zu: invalid UTF-8", record);
        else if ((error = csv_record(f, r, body.p, body.n, v)))
            error = host_error("CSV record %zu: %s", record, error);
    }
    free(data.p);
    return error;
}

static const char *host_cursor(Frame *f, Resource *r, const char *name, Slot *v) {
    if (!strncmp(name, "Fs.close", 8)) { stream_end(r, STREAM_CLOSED); return NULL; }
    if (r->state == STREAM_CLOSED) return "file stream closed";
    if (r->state == STREAM_END) return host_none(v);
    const char *error = r->kind == FILE_LINES ? lines_next(f, r, v) : records_next(f, r, v);
    if (error || !v->owner) stream_end(r, error ? STREAM_CLOSED : STREAM_END);
    return error;
}

static void resources_finish(int counted) {
    if (counted && resources.opened)
        fprintf(stderr, "host_open_count=%zu host_drop_count=%zu\n", resources.opened, resources.dropped);
    for (U i = 0; i < resources.n; ++i) {
        stream_end(resources.rows[i], STREAM_CLOSED);
#ifdef SHIKI_JOBS
        if (resources.rows[i]->job) shiki_job_free(resources.rows[i]->job);
#endif
        free(resources.rows[i]);
    }
    free(resources.rows);
    memset(&resources, 0, sizeof resources);
    free(console.data);
    console = (Resource){.fd = 0};
    console_line = 0;
    free(host_message);
    host_message = NULL;
}
#endif
