#ifdef SHIKI_USER_HOST
// Only user objects that perform a sequential host operation import this
// helper. The bootstrap bridge and JIT do not share its state or symbols.
static HostPolicy grants = {.limit = 4*MIB, .clock_allowed = 1};
static int host_argc;
static char **host_argv;
static const char reader_type[] = "FileReader\0000\0handle\0";

#ifndef _WIN32
#include <fcntl.h>
#include <sys/stat.h>
static int read_root = -1;

static int open_root(const char *path) {
    read_root = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    return read_root >= 0;
}
static void host_finish(void) {
    if (read_root >= 0) close(read_root);
}

// Walk from a pinned directory, never following a guest symlink. Check the
// file kind on the descriptor as well as before opening a possible device.
static const char *open_guest(char *path, int exists, FILE **file, int *found) {
    int dir = read_root;
    const char *error = NULL;
    for (;;) {
        char *slash = strchr(path, '/');
        if (!slash) break;
        *slash = 0;
        int next = openat(dir, path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) goto failed_open;
        if (dir != read_root) close(dir);
        dir = next;
        path = slash + 1;
        while (*path == '/') ++path;
        if (!*path) { path = "."; break; }
    }
    struct stat st;
    if (fstatat(dir, path, &st, AT_SYMLINK_NOFOLLOW)) goto failed_open;
    *found = 1;
    if (!exists) {
        if (!S_ISREG(st.st_mode)) { error = "expected a regular file"; goto done; }
        int fd = openat(dir, path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
        if (fd < 0) goto failed_open;
        if (fstat(fd, &st) || !S_ISREG(st.st_mode) || !(*file = fdopen(fd, "rb"))) {
            close(fd);
            error = "cannot open regular file";
        }
    }
    goto done;
failed_open:
    if (!exists || errno != ENOENT)
        error = errno == ENOENT ? "No such file or directory" : "cannot open file inside granted directory";
done:
    if (dir != read_root) close(dir);
    return error;
}
#else
// Verify the final handle, including any intermediate junction resolution,
// against the canonical root before handing it to the CRT.
static HANDLE read_root = INVALID_HANDLE_VALUE;
static wchar_t root_name[32768];

static int open_root(const char *path) {
    wchar_t name[32768];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, name, 32768)) return 0;
    read_root = CreateFileW(name, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    BY_HANDLE_FILE_INFORMATION info;
    if (read_root == INVALID_HANDLE_VALUE || !GetFileInformationByHandle(read_root, &info)
        || !(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) return 0;
    DWORD n = GetFinalPathNameByHandleW(read_root, root_name, 32768, 0);
    if (!n || n >= 32767) return 0;
    if (root_name[n-1] != L'\\') root_name[n++] = L'\\';
    root_name[n] = 0;
    return 1;
}
static void host_finish(void) {
    if (read_root != INVALID_HANDLE_VALUE) CloseHandle(read_root);
}
static const char *open_guest(char *path, int exists, FILE **file, int *found) {
    wchar_t name[32768], final[32768];
    size_t prefix = wcslen(root_name);
    memcpy(name, root_name, prefix*sizeof(wchar_t));
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, name+prefix, (int)(32768-prefix)))
        return "invalid file name";
    for (wchar_t *p = name+prefix; *p; ++p) if (*p == L'/') *p = L'\\';
    HANDLE h = CreateFileW(name, exists ? FILE_READ_ATTRIBUTES : GENERIC_READ,
                           FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING,
                           FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        DWORD e = GetLastError();
        if (exists && (e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND)) return NULL;
        return "cannot open file";
    }
    DWORD n = GetFinalPathNameByHandleW(h, final, 32768, 0);
    BY_HANDLE_FILE_INFORMATION info;
    if (!n || n >= 32768 || wcsncmp(root_name, final, prefix) ||
        !GetFileInformationByHandle(h, &info) || GetFileType(h) != FILE_TYPE_DISK ||
        (!exists && (info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)))) {
        CloseHandle(h);
        return "expected a regular file inside granted directory";
    }
    *found = 1;
    if (exists) { CloseHandle(h); return NULL; }
    int fd = _open_osfhandle((intptr_t)h, _O_BINARY | _O_RDONLY);
    if (fd < 0) { CloseHandle(h); return "cannot open file"; }
    *file = _fdopen(fd, "rb");
    if (!*file) { _close(fd); return "cannot open file"; }
    return NULL;
}
#endif

static int policy_root(const char *policy, const char *root) {
    const char *slash = strrchr(policy, '/');
#ifdef _WIN32
    const char *back = strrchr(policy, '\\');
    if (back && (!slash || back > slash)) slash = back;
    if (*root == '\\' || (*root && root[1] == ':')) return open_root(root);
#endif
    if (!slash || *root == '/') return open_root(root);
    size_t n = (size_t)(slash-policy) + 1;
    char *path = malloc(n + strlen(root) + 1);
    if (!path) return 0;
    memcpy(path, policy, n);
    strcpy(path+n, root);
    int ok = open_root(path);
    free(path);
    return ok;
}

static int load_grants(const char *path) {
    FILE *file = fopen(path, "rb");
    if (!file) return 0;
    size_t n = 0, cap = 4096;
    char *buf = malloc(cap+1);
    int ok = 0;
    while (buf) {
        n += fread(buf+n, 1, cap-n, file);
        if (ferror(file)) break;
        if (n < cap) {
            buf[n] = 0;
            char *p = buf;
            ok = !memchr(buf, 0, n) && host_utf8((unsigned char *)buf, n) &&
                 policy_object(&p, &grants, 0) && policy_take(&p, 0) &&
                 (!grants.root || policy_root(path, grants.root));
            grants.root = NULL;
            break;
        }
        if (cap > SIZE_MAX/2-1) break;
        cap *= 2;
        char *larger = realloc(buf, cap+1);
        if (!larger) break;
        buf = larger;
    }
    free(buf);
    fclose(file);
    return ok;
}

static int host_start(int argc, char **argv) {
    if (argc <= 0) {
        host_argc = 0;
        host_argv = NULL;
        return 1;
    }
    int i = 1;
    if (i < argc && !strcmp(argv[i], "--format=json")) ++i;
    if (i < argc && !strcmp(argv[i], "--policy")) {
        if (++i == argc || !load_grants(argv[i++])) {
            host_finish();
            fputs("error: invalid policy or missing policy file\n", stderr);
            return 0;
        }
    }
    if (i < argc && (!strcmp(argv[i], "--policy") || !strncmp(argv[i], "--policy=", 9))) {
        host_finish();
        fputs("error: expected one --policy FILE before --\n", stderr);
        return 0;
    }
    if (i < argc && !strcmp(argv[i], "--")) ++i;
    host_argc = argc-i;
    host_argv = argv+i;
    return 1;
}

static const char *host_clock(int monotonic, Slot *out) {
    static int64_t origin;
    int64_t now;
#ifdef _WIN32
    if (monotonic) {
        LARGE_INTEGER t, hz;
        if (!QueryPerformanceFrequency(&hz) || !QueryPerformanceCounter(&t)) return "clock unavailable";
        now = t.QuadPart / hz.QuadPart * 1000000000 +
              t.QuadPart % hz.QuadPart * 1000000000 / hz.QuadPart;
    } else {
        FILETIME time;
        GetSystemTimeAsFileTime(&time);
        now = (int64_t)(((uint64_t)time.dwHighDateTime << 32) | time.dwLowDateTime)
              / 10000 - INT64_C(11644473600000);
    }
#else
    struct timespec t;
    if (clock_gettime(monotonic ? CLOCK_MONOTONIC : CLOCK_REALTIME, &t)) return "clock unavailable";
    if (t.tv_sec < 0) return "clock before UNIX epoch";
    now = monotonic ? (int64_t)t.tv_sec * 1000000000 + t.tv_nsec
                    : (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
#endif
    if (monotonic && !origin) origin = now;
    *out = (Slot){.kind = INTEGER, .word = monotonic ? now-origin : now};
    return NULL;
}

static int host_bytes(Frame *f, Slot *v, U kind, const void *src, size_t n) {
    Header *h = allocate(f, n, 1);
    if (!h) return 0;
    if (n) memcpy(h->fields, src, n);
    *v = (Slot){.kind = kind, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}

static int host_argument(Frame *f, Slot *v, const char *arg) {
    const unsigned char *p = (const unsigned char *)arg;
    size_t n = strlen(arg), used = 0;
    if (host_utf8(p, n)) return host_bytes(f, v, TEXT, p, n);
    if (n > SIZE_MAX/3) return 0;
    Header *h = allocate(f, 3*n, 1);
    if (!h) return 0;
    unsigned char *out = (unsigned char *)h->fields;
    for (size_t i = 0; i < n;) {
        size_t start = i;
        int valid = host_scalar(p, n, &i);
        size_t len = valid ? i-start : 3;
        memcpy(out+used, valid ? p+start : (const unsigned char *)"\xef\xbf\xbd", len);
        used += len;
    }
    h->text_len = used;
    *v = (Slot){.kind = TEXT, .owner = h, .ptr = out, .u.len = used};
    return 1;
}

// Transfer a payload into a boxed variant. Io.read has an outer boxed
// Result because its Option payload can itself have a null owner.
// An ordinary fixed variant; only the resources themselves stay separate.
static int host_box(Frame *f, Slot *v, const char *name, U tag) {
    Header *h = allocate_fixed(f, 1);
    if (!h) return 0;
    h->len = 1;
    h->depth = depth(*v) + 1;
    h->descriptor = name;
    h->tag = tag;
    h->fields[0] = *v;
    *v = (Slot){.kind = VARIANT, .word = tag, .owner = h, .ptr = h->fields, .u.len = 1};
    return 1;
}

static const char *read_all(Context *ctx, Frame *f, FILE *file, int text, Slot *out) {
    size_t limit = grants.limit;
    if (!text && limit > 16*MIB) limit = 16*MIB;
    size_t n = 0, cap = limit < 65536 ? limit+1 : 65536;
    Header *h = allocate(f, cap, 1);
    if (!h) return "allocation failed";
    *out = (Slot){.kind = text ? TEXT : BYTE_ARRAY, .owner = h};
    while (n <= limit) {
        if (shiki_rt_poll(ctx)) return "cancelled";
        if (n == cap) {
            cap = cap*2 < limit+1 ? cap*2 : limit+1;
            Slot *larger = realloc(h->fields, cap);
            if (!larger) return "allocation failed";
            h->fields = larger;
            h->capacity = cap;
        }
        size_t want = cap-n < 65536 ? cap-n : 65536;
        n += fread((unsigned char *)h->fields + n, 1, want, file);
        if (ferror(file)) return "file read failed";
        if (feof(file)) break;
    }
    if (n > limit) return text ? "text exceeds file limit" : "byte limit exceeded";
    if (text && !host_utf8((unsigned char *)h->fields, n)) return "stream did not contain valid UTF-8";
    h->text_len = n;
    out->ptr = h->fields;
    out->u.len = n;
    return NULL;
}

static const char *host_file(Context *ctx, Frame *f, const char *name, Slot arg, Slot *v) {
    if (memchr(arg.ptr, 0, arg.u.len)) return "expected a relative path inside the granted directory";
    char *path = malloc(arg.u.len + 1);
    if (!path) return "allocation failed";
    memcpy(path, arg.ptr, arg.u.len);
    path[arg.u.len] = 0;
    int exists = !strcmp(name, "Fs.exists"), found = 0;
    FILE *file = NULL;
    const char *error = relative_path(path) ? open_guest(path, exists, &file, &found)
        : "expected a relative path inside the granted directory";
    free(path);
    if (error) return error;
    if (exists) {
        *v = (Slot){.kind = BOOLEAN, .word = found};
        return NULL;
    }
    if (!strcmp(name, "Fs.open_reader")) {
        Header *h = allocate(f, 1, sizeof(Slot));
        if (!h) { fclose(file); return "allocation failed"; }
        h->descriptor = reader_type;
        h->len = h->depth = 1;
        h->reader = file;
        h->fields[0].kind = INTEGER;
        *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1};
        return NULL;
    }
    error = read_all(ctx, f, file, !strcmp(name, "Fs.read_text"), v);
    fclose(file);
    return error;
}

static const char *host_reader(Frame *f, Header *h, int close_reader, int64_t count, Slot *v) {
    // An absent FILE with a zero state denotes EOF. An explicit close or
    // read failure switches all aliases to the closed state.
    if (close_reader) {
        if (h->reader) fclose(h->reader);
        h->reader = NULL;
        h->fields[0].word = 1;
        return NULL;
    }
    if (h->fields[0].word) return "stream closed";
    v->kind = NICHE_OPT;
    if (!h->reader) return NULL;
    if (count <= 0) return "expected a positive read size";
    size_t cap = grants.limit < 65536 ? grants.limit : 65536;
    if ((uint64_t)count < cap) cap = (size_t)count;
    Header *bytes = allocate(f, cap, 1);
    if (!bytes) return "allocation failed";
    size_t n = fread(bytes->fields, 1, cap, h->reader);
    int error = ferror(h->reader);
    if (error || feof(h->reader)) {
        fclose(h->reader);
        h->reader = NULL;
        h->fields[0].word = error != 0;
    }
    bytes->text_len = n;
    v->owner = bytes;
    v->inner = BYTE_ARRAY;
    v->ptr = bytes->fields;
    v->u.len = n;
    if (!n) { release(f, v); v->kind = NICHE_OPT; }
    return error ? "file read failed" : NULL;
}

// The owning field is private. A handle has no structural children for
// display or value depth. ADR 0148 disallows handles in the payload.
static const char cell_type[] = "<Cell>";
static U cell_perform(Context *ctx, Frame *f, const Site *s, const char *name, Slot a) {
    Slot *dst = &f->slots[s->dst];
    if (!strcmp(name, "Cell.new")) {
        Header *h = allocate(f, 1, sizeof(Slot));
        if (!h) return report(ctx, s, 7, "allocation failed");
        h->descriptor = cell_type;
        h->depth = 1;
        h->len = 1;
        h->fields[0] = retain(f, a);
        *dst = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
        return 0;
    }
    if (a.kind != RECORD || !a.owner || a.owner->descriptor != cell_type)
        return report(ctx, s, 9, "invalid Cell handle");
    Header *h = a.owner;
    if (!h->len && strcmp(name, "Cell.set"))
        return report(ctx, s, 9, "the Cell lost its value when an earlier update callback failed");
    Slot *value = h->fields;
    if (!strcmp(name, "Cell.get")) {
        *dst = retain(f, *value);
    } else if (!strcmp(name, "Cell.take")) {
        *dst = take(value);
        h->len = 0;
    } else {
        Slot next = retain(f, f->slots[s->ids[1]]);
        if (!strcmp(name, "Cell.replace")) *dst = take(value);
        else { release(f, value); *dst = (Slot){0}; }
        *value = next;
        h->len = 1;
    }
    return 0;
}

U shiki_rt_perform(Context *ctx, Frame *f, const Site *s) {
    const char *name = (const char *)(s->ids+s->n);
    Slot a = s->n ? f->slots[s->ids[0]] : (Slot){0};
    Slot v = {0};
    const char *error = NULL;
    char denied[96];
    if (shiki_rt_poll(ctx)) return 1;
    if (!strncmp(name, "Cell.", 5)) return cell_perform(ctx, f, s, name, a);
    if ((!grants.clock_allowed && !strncmp(name, "Clock.", 6)) ||
        (!grants.read_allowed && !strncmp(name, "Fs.", 3))) {
        snprintf(denied, sizeof denied, "permission denied: %s", name);
        error = denied;
    } else if (!strncmp(name, "Clock.", 6)) {
        error = host_clock(!strcmp(name, "Clock.monotonic_nanos"), &v);
    } else if (!strcmp(name, "Cli.args")) {
        Header *h = allocate(f, (size_t)host_argc, sizeof(Slot));
        if (!h) goto oom;
        h->depth = 1;
        h->len = (size_t)host_argc;
        v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
        for (int i = 0; i < host_argc; ++i)
            if (!host_argument(f, &h->fields[i], host_argv[i])) goto oom;
    } else if (!strcmp(name, "Cli.stderr") && a.kind == TEXT) {
        if (fwrite(a.ptr, 1, a.u.len, stderr) != a.u.len || fputc('\n', stderr) == EOF || fflush(stderr))
            error = "stderr write failed";
    } else if (!strcmp(name, "Cli.exit") && a.kind == INTEGER) {
        if ((uint64_t)a.word > 255) return report(ctx, s, 9, "SHK-R011 exit code must be 0..255");
        if (host_exit < 0) host_exit = (int)a.word;
        return 1; // Take the normal unwind edge to release frames and readers.
    } else if (!strncmp(name, "Fs.", 3) && a.kind == TEXT) {
        error = host_file(ctx, f, name, a, &v);
    } else if (!strncmp(name, "Io.", 3) && a.kind == RECORD && a.owner->descriptor == reader_type) {
        Slot size = s->n == 2 ? f->slots[s->ids[1]] : (Slot){0};
        if (s->n == 2 && size.kind != INTEGER)
            return report(ctx, s, 9, "invalid native read size");
        error = host_reader(f, a.owner, s->n == 1, size.word, &v);
    } else {
        return report(ctx, s, 9, "invalid native host call");
    }
    if (shiki_rt_poll(ctx)) { release(f, &v); return 1; }
    if (error) {
        release(f, &v);
        if (!host_bytes(f, &v, TEXT, error, strlen(error))) goto oom;
    }
    if (s->imm) {
        v.inner = v.kind;
        if (v.owner) v.kind = error ? NICHE_ERR : NICHE_OK;
        else { v.kind = INLINE; v.u.payload = v.word; v.ptr = "Ok"; }
        v.word = error != NULL;
    } else if (!host_box(f, &v, error ? "Err" : "Ok", error != NULL)) goto oom;
    f->slots[s->dst] = v;
    return 0;
oom:
    release(f, &v);
    return report(ctx, s, 7, "allocation failed");
}
#endif
