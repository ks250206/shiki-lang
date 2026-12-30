#ifdef SHIKI_USER_HOST
// Only user objects that perform a sequential host operation import this
// helper. The bootstrap bridge and JIT do not share its state or symbols.
static int host_argc;
static int host_cli_json;
static char **host_argv;

#ifdef SHIKI_WIT
// `policy_document` decodes strings in place, so this reads a copy.
static int wit_policy(const char *document, size_t n, const char *path) {
    ShikiHostV2Text text = {(const uint8_t *)document, n};
    ShikiHostV2Text name = {(const uint8_t *)path, strlen(path)};
    return !shiki_host_v2_component_open(&text, &name, (uint64_t)grants.timeout_ms);
}
#endif

// `path` names the open `file`, in UTF-8 on Windows.
static int load_grants(FILE *file, const char *path) {
    size_t n = 0, cap = 4096;
    char *buf = malloc(cap+1);
    int ok = 0;
    while (buf) {
        n += fread(buf+n, 1, cap-n, file);
        if (ferror(file)) break;
        if (n < cap) {
            buf[n] = 0;
            char *p = buf;
            grants.text = buf; // the parsed names point into the document
            ok = !memchr(buf, 0, n) && host_utf8((unsigned char *)buf, n);
#if defined(SHIKI_NET) || defined(SHIKI_WIT)
            // The names are decoded in place, so the providers read a copy.
            char *json = ok ? host_copy(buf, n) : NULL;
            ok = json != NULL;
#endif
            ok = ok && policy_document(&p, &grants);
#ifdef SHIKI_NET
            if (ok) {
                const char *error = net_policy(json, n, path);
                if (error) fprintf(stderr, "error: %s\n", error);
                ok = !error;
            }
#endif
#ifdef SHIKI_WIT
            ok = ok && wit_policy(json, n, path);
#endif
#if defined(SHIKI_NET) || defined(SHIKI_WIT)
            free(json);
#endif
            for (int root = 0; ok && root < ROOTS; ++root)
                ok = !grants.root[root] || policy_root(path, root);
#ifndef _WIN32
            ok = ok && policy_scopes(path);
#endif
            fclose(file);
            return ok;
        }
        if (cap > SIZE_MAX/2-1) break;
        cap *= 2;
        char *larger = realloc(buf, cap+1);
        if (!larger) break;
        buf = larger;
    }
    free(buf);
    fclose(file);
    return 0;
}

#ifdef _WIN32
#include <corecrt_startup.h>
// Keep the SDK types distinct from the runtime slot tags (see startup.c).
#define BOOLEAN WinBoolean
#define VARIANT WinVariant
#include <bcrypt.h>
#include <userenv.h>
#undef VARIANT
#undef BOOLEAN
#ifdef _MSC_VER
// Programs without provider archives also link the user host table.
#pragma comment(lib, "bcrypt.lib")
#pragma comment(lib, "userenv.lib")
#pragma comment(lib, "advapi32.lib")
#endif

static const char *host_to_utf8(const wchar_t *wide, char **out, const char *invalid) {
    int n = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, NULL, 0, NULL, NULL);
    if (!n) return invalid;
    char *text = malloc((size_t)n);
    if (!text) return "allocation failed";
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, text, n, NULL, NULL)) {
        free(text);
        return invalid;
    }
    *out = text;
    return NULL;
}

// `argv` has the code page of the system, which cannot express every path.
// The wide arguments are split by the same rules, so the index is the same.
static int policy_argument(char **argv, int i) {
    (void)argv;
    if (_configure_wide_argv(_crt_argv_unexpanded_arguments) || !__wargv) return 0;
    const wchar_t *wide = __wargv[i];
    char *path;
    if (host_to_utf8(wide, &path, "path is not UTF-8")) return 0;
    FILE *file = _wfopen(wide, L"rb");
    int ok = file && load_grants(file, path);
    free(path);
    return ok;
}
#else
static int policy_argument(char **argv, int i) {
    FILE *file = fopen(argv[i], "rb");
    return file && load_grants(file, argv[i]);
}
#endif

#ifdef SHIKI_NET
static void net_finish(int counted);
#endif
static void host_finish(void) {
#ifdef SHIKI_NET
    net_finish(getenv("SHIKI_NATIVE_COUNTS") != NULL);
#endif
    resources_finish(getenv("SHIKI_NATIVE_COUNTS") != NULL);
    files_finish();
    policy_free(&grants);
}

static int host_start(int argc, char **argv) {
    grants = (HostPolicy){.limit = 4*MIB, .clock_allowed = 1,
                          .timeout_ms = 10000, .receive_limit = HOST_LIMIT};
#if defined(SHIKI_NET) && !defined(_WIN32)
    host_pipes(1); // for the whole run: sockets stay open between calls
#endif
    if (argc <= 0) {
        host_argc = 0;
        host_argv = NULL;
        return 1;
    }
#ifdef SHIKI_WIT
    // The policy already goes to the provider, before any task starts.
    if (shiki_host_v2_check_abi(SHIKI_HOST_V2_ABI_VERSION)) {
        fputs("error: the host provider library has another ABI version\n", stderr);
        return 0;
    }
#endif
    int i = 1;
    const char *diagnostics = getenv("SHIKI_DIAGNOSTIC_FORMAT");
    host_cli_json = diagnostics && !strcmp(diagnostics, "json");
    if (i < argc && !strcmp(argv[i], "--format=json")) { host_cli_json = 1; ++i; }
    if (i < argc && !strcmp(argv[i], "--policy")) {
        if (++i == argc || !policy_argument(argv, i++)) {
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
    buffer(h)->text_len = used;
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
    h->desc->name = name;
    h->tag = tag;
    h->fields[0] = *v;
    *v = (Slot){.kind = VARIANT, .word = tag, .owner = h, .ptr = h->fields, .u.len = 1};
    return 1;
}

typedef struct {
    Context *ctx;
    Frame *f;
    const char *name;
    Slot a[5], out;
} HostCall;

static const char *op_clock(HostCall *c) {
    return host_clock(!strcmp(c->name, "Clock.monotonic_nanos"), &c->out);
}

static const char *op_args(HostCall *c) {
    Header *h = allocate(c->f, (size_t)host_argc, sizeof(Slot));
    if (!h) return "allocation failed";
    h->depth = 1;
    h->len = (size_t)host_argc;
    c->out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = h->len};
    for (int i = 0; i < host_argc; ++i)
        if (!host_argument(c->f, &h->fields[i], host_argv[i])) return "allocation failed";
    return NULL;
}

static const char *op_stderr(HostCall *c) {
    Slot a = c->a[0];
    const char *error = NULL;
    host_lock(); // one line
    errno = 0;
    if (fwrite(a.ptr, 1, a.u.len, stderr) != a.u.len || fputc('\n', stderr) == EOF || fflush(stderr))
        error = host_os(errno, NULL);
    host_unlock();
    return error;
}

static const char *op_read_line(HostCall *c) {
    input_lock();
    const char *error = host_read_line(c->f, &c->out);
    input_unlock();
    return error;
}

static int same_name(Slot v, const char *s) {
    return v.u.len == strlen(s) && (!v.u.len || !memcmp(v.ptr, s, v.u.len));
}
static int console_terminal(int fd) {
#ifdef _WIN32
    return _isatty(fd) != 0;
#else
    return isatty(fd);
#endif
}

static const char *op_is_terminal(HostCall *c) {
    if (same_name(c->a[0], "shiki:cli:diagnostic-json")) {
        c->out = (Slot){.kind = BOOLEAN, .word = host_cli_json};
        return NULL;
    }
    int fd = same_name(c->a[0], "stdout") ? 1 : same_name(c->a[0], "stderr") ? 2 : 0;
    if (!fd) return "expected stdout or stderr";
    c->out = (Slot){.kind = BOOLEAN, .word = console_terminal(fd)};
    return NULL;
}

static const char *op_color(HostCall *c) {
    static const char *const names[] = {
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"
    };
    int color = 0;
    while (color < 8 && !same_name(c->a[1], names[color])) ++color;
    if (color == 8)
        return "unknown terminal color; expected one of 'black', 'red', 'green', "
               "'yellow', 'blue', 'magenta', 'cyan' or 'white'";
    Slot text = c->a[0];
    const char *plain = getenv("NO_COLOR");
    int styled = console_terminal(1) && (!plain || !*plain);
    Header *h = allocate(c->f, text.u.len + (styled ? 9 : 0), 1);
    if (!h) return "allocation failed";
    unsigned char *p = (unsigned char *)h->fields;
    if (styled) { memcpy(p, "\x1b[30m", 5); p[3] = (unsigned char)('0' + color); p += 5; }
    if (text.u.len) memcpy(p, text.ptr, text.u.len);
    if (styled) memcpy(p + text.u.len, "\x1b[0m", 4);
    c->out = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = buffer(h)->text_len};
    return NULL;
}

static const char *op_progress(HostCall *c) {
    int64_t done = c->a[0].word, total = c->a[1].word;
    Slot label = c->a[2];
    if (total <= 0 || done < 0 || done > total) return "expected 0 <= done <= total and total > 0";
    if (!console_terminal(2)) return NULL;
    // 100 * done / total without a product that could exceed 64 bits.
    int percent = 0;
    uint64_t rest = 0;
    for (int i = 0; i < 100; ++i)
        if ((rest += (uint64_t)done) >= (uint64_t)total) { rest -= (uint64_t)total; ++percent; }
    host_lock();
    errno = 0;
    fputs("\r\x1b[2K", stderr);
    fwrite(label.ptr, 1, label.u.len, stderr);
    fprintf(stderr, " %" PRId64 "/%" PRId64 " (%3d%%)%s", done, total, percent, done == total ? "\n" : "");
    const char *error = fflush(stderr) || ferror(stderr) ? host_os(errno, NULL) : NULL;
    host_unlock();
    return error;
}

static const char *op_stream(HostCall *c) {
    static const struct { const char *name; int kind; } opened[] = {
        {"Io.stdin", STDIN_STREAM}, {"Io.stdout", STDOUT_STREAM},
        {"Io.stderr", STDERR_STREAM}, {"Io.buffer", BYTE_BUFFER}
    };
    for (size_t i = 0; i < sizeof opened / sizeof *opened; ++i)
        if (!strcmp(c->name, opened[i].name))
            return host_open(c->f, opened[i].kind, -1, &c->out, NULL);
    Resource *r;
    const char *error = "stream closed";
    int kind = -1, direct = 0;
#ifdef SHIKI_JOBS
    if (host_is_job(c->a[0])) return host_job(c->ctx, c->f, c->name, c->a[0], &c->out);
#endif
    host_lock();
    if (host_lookup((uint64_t)c->a[0].owner->fields[0].word, &r) == HOST_OK) {
        // The argument keeps the row alive after the lock is released.
        kind = r->kind;
        direct = (kind == STDOUT_STREAM || kind == STDERR_STREAM) &&
                 r->state == STREAM_OPEN && strcmp(c->name, "Io.close");
        if (kind != STDIN_STREAM && !direct)
            error = host_stream(c->f, r, c->name, c->a[1], c->a[2], &c->out);
    }
    host_unlock();
    if (kind == STDIN_STREAM) {
        input_lock();
        error = host_stream(c->f, r, c->name, c->a[1], c->a[2], &c->out);
        input_unlock();
    } else if (direct)
        error = console_write(kind == STDOUT_STREAM ? stdout : stderr, c->name, c->a[1]);
    return error;
}
static const char *op_cursor(HostCall *c) {
    Resource *r;
    host_lock();
    const char *error = host_lookup((uint64_t)c->a[0].owner->fields[0].word, &r) == HOST_OK
        ? host_cursor(c->f, r, c->name, &c->out) : "file stream closed";
    host_unlock();
    return error;
}

static const char *op_random_access(HostCall *c) {
    Resource *r;
    host_lock();
    const char *error = host_lookup((uint64_t)c->a[0].owner->fields[0].word, &r) == HOST_OK
        ? reader_random(c->f, r, c->name, c->a[1], c->a[2], &c->out) : "stream closed";
    host_unlock();
    return error;
}

static const char *op_read(HostCall *c) {
    return host_file(c->ctx, c->f, c->name, READ_ROOT, c->a, &c->out);
}
static const char *op_open_reader(HostCall *c) {
#ifdef SHIKI_JOBS
    // std.process: an empty child handle, which gives access to nothing.
    if (same_job(c->a[0], "\0process", 8)) return host_job_open(c->f, &c->out);
#endif
    return host_granted(READ_ROOT) ? op_read(c) : host_error("permission denied: %s", c->name);
}

#ifndef _WIN32
#include <pwd.h>
#include <sys/types.h>
// Declared here because strict POSIX modes hide it. At most 256 bytes a call.
int getentropy(void *, size_t);
#endif

static const char *op_create(HostCall *c) {
    return host_file(c->ctx, c->f, c->name, CREATE_ROOT, c->a, &c->out);
}
static const char *op_modify(HostCall *c) {
    return host_file(c->ctx, c->f, c->name, MODIFY_ROOT, c->a, &c->out);
}
static const char *op_temporary(HostCall *c) {
    host_lock();
    const char *error = files_temporary(c->f, c->name, c->a[0], c->a[1], &c->out);
    host_unlock();
    return error;
}

// Values never appear in a message. Only Windows needs a converted copy.
typedef struct { const char *text; char *owned; } EnvValue;

static const char *environment_value(const char *key, EnvValue *value) {
#ifdef _WIN32
    wchar_t name[32768], wide[32768];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, key, -1, name, 32768))
        return "invalid environment variable name";
    SetLastError(ERROR_SUCCESS);
    DWORD n = GetEnvironmentVariableW(name, wide, 32768);
    if (!n) {
        DWORD code = GetLastError();
        if (code == ERROR_ENVVAR_NOT_FOUND) return NULL;
        if (code != ERROR_SUCCESS) return "environment value unavailable";
        wide[0] = 0; // present but empty
    }
    if (n >= 32768) return "environment value too long";
    const char *error = host_to_utf8(wide, &value->owned, "environment value is not UTF-8");
    value->text = value->owned;
    return error;
#else
    value->text = getenv(key);
    return value->text && !host_utf8((const unsigned char *)value->text, strlen(value->text))
        ? "environment value is not UTF-8" : NULL;
#endif
}
static const char *op_env_get(HostCall *c) {
    const HostName *grant = grants.environment;
    while (grant && !same_name(c->a[0], grant->text)) grant = grant->next;
    if (!grant) return host_error("permission denied: %s", c->name);
    EnvValue value = {0};
    const char *error = environment_value(grant->text, &value);
    if (error) return error;
    if (!value.text) return host_none(&c->out);
    size_t n = strlen(value.text);
    error = n > HOST_LIMIT ? "environment value exceeds 64 KiB"
        : host_some(c->f, &c->out, TEXT, value.text, n);
    free(value.owned);
    return error;
}
// Only the granted names, sorted and once each. The process environment is
// never enumerated.
static const char *op_env_list(HostCall *c) {
    if (!grants.environment) return host_error("permission denied: %s", c->name);
    size_t count = 0, left = HOST_LIMIT;
    for (const HostName *n = grants.environment; n; n = n->next) ++count;
    Header *h = allocate(c->f, count, sizeof(Slot));
    if (!h) return "allocation failed";
    h->depth = 1;
    c->out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields};
    for (const char *last = NULL;;) {
        const char *key = NULL;
        for (const HostName *n = grants.environment; n; n = n->next)
            if ((!last || strcmp(n->text, last) > 0) && (!key || strcmp(n->text, key) < 0)) key = n->text;
        if (!key) return NULL;
        last = key;
        EnvValue value = {0};
        const char *error = environment_value(key, &value);
        if (error) return error;
        if (!value.text) continue;
        size_t k = strlen(key), n = strlen(value.text);
        if (k + n > left) { free(value.owned); return "environment list exceeds 64 KiB"; }
        left -= k + n;
        Header *pair = allocate_fixed_zeroed(c->f, 2);
        if (!pair) { free(value.owned); return "allocation failed"; }
        pair->len = 2;
        pair->depth = 1;
        pair->desc->name = ""; // a tuple displays no name
        h->depth = 2;
        h->fields[h->len] = (Slot){.kind = VARIANT, .owner = pair, .ptr = pair->fields, .u.len = 2};
        c->out.u.len = ++h->len;
        if (!host_bytes(c->f, &pair->fields[0], TEXT, key, k) ||
            !host_bytes(c->f, &pair->fields[1], TEXT, value.text, n)) error = "allocation failed";
        free(value.owned);
        if (error) return error;
    }
}

static const char *entropy(unsigned char *p, size_t n) {
#ifdef _WIN32
    if (n && BCryptGenRandom(NULL, p, (ULONG)n, BCRYPT_USE_SYSTEM_PREFERRED_RNG) < 0)
        return "OS entropy unavailable";
#else
    for (size_t i = 0; i < n; i += 256)
        if (getentropy(p+i, n-i < 256 ? n-i : 256)) return "OS entropy unavailable";
#endif
    return NULL;
}
static const char *op_random(HostCall *c) {
    int64_t n = c->a[0].word;
    if (n < 0 || n > HOST_LIMIT) return "expected a random byte count of 0..65536";
    Header *h = allocate(c->f, (size_t)n, 1);
    if (!h) return "allocation failed";
    c->out = (Slot){.kind = BYTE_ARRAY, .owner = h, .ptr = h->fields, .u.len = (size_t)n};
    return entropy((unsigned char *)h->fields, (size_t)n);
}
static const char *op_uuid(HostCall *c) {
    unsigned char b[16];
    char text[37], *out = text;
    const char *error = entropy(b, sizeof b);
    if (error) return error;
    b[6] = (unsigned char)((b[6] & 15) | 64); // version 4
    b[8] = (unsigned char)((b[8] & 63) | 128); // RFC 9562 variant
    for (int i = 0; i < 16; ++i) {
        if (i == 4 || i == 6 || i == 8 || i == 10) *out++ = '-';
        out += snprintf(out, 3, "%02x", b[i]);
    }
    return host_bytes(c->f, &c->out, TEXT, text, 36) ? NULL : "allocation failed";
}

// Host facts are informational. Fs rejects absolute paths, so none of these
// widens file access.
#ifdef _WIN32
static int win_separator(wchar_t ch) { return ch == L'\\' || ch == L'/'; }

static int win_absolute(const wchar_t *path) {
    if ((path[0] >= L'A' && path[0] <= L'Z') || (path[0] >= L'a' && path[0] <= L'z'))
        return path[1] == L':' && win_separator(path[2]);
    if (!win_separator(path[0]) || !win_separator(path[1])) return 0;
    // UNC server and share, or an extended-length path prefix.
    const wchar_t *end = wcspbrk(path + 2, L"\\/");
    return end && end > path + 2 && end[1] && !win_separator(end[1]);
}

static const char *win_system_text(HostCall *c, const wchar_t *wide, const char *directory) {
    if (directory && !win_absolute(wide)) return host_error("%s is not an absolute path", directory);
    char *text;
    const char *error = host_to_utf8(wide, &text, directory ? "path is not UTF-8" : "hostname is not UTF-8");
    if (error) return error;
    size_t n = strlen(text);
    if (!directory && (!n || n > 255)) error = "hostname unavailable";
    else if (n > HOST_LIMIT) error = "path exceeds 64 KiB";
    else if (!host_bytes(c->f, &c->out, TEXT, text, n)) error = "allocation failed";
    free(text);
    return error;
}

static const char *win_system(HostCall *c, const char *fact) {
    wchar_t wide[32768];
    DWORD n = 32768;
    if (!strcmp(fact, "pid")) {
        c->out = (Slot){.kind = INTEGER, .word = GetCurrentProcessId()};
        return NULL;
    }
    if (!strcmp(fact, "hostname")) {
        if (!GetComputerNameExW(ComputerNameDnsHostname, wide, &n)) return "hostname unavailable";
        return win_system_text(c, wide, NULL);
    }
    if (!strcmp(fact, "cwd")) {
        n = GetCurrentDirectoryW(n, wide);
        if (!n || n >= 32768) return "working directory unavailable";
        return win_system_text(c, wide, "working directory");
    }
    if (!strcmp(fact, "temp_dir")) {
        n = GetTempPathW(n, wide);
        if (!n || n >= 32768) return "temporary directory unavailable";
        return win_system_text(c, wide, "temporary directory");
    }
    n = GetEnvironmentVariableW(L"USERPROFILE", wide, n);
    if (n >= 32768) return "home directory unavailable";
    if (!n) {
        HANDLE token;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return host_none(&c->out);
        n = 32768;
        int found = GetUserProfileDirectoryW(token, wide, &n);
        CloseHandle(token);
        if (!found || !*wide) return host_none(&c->out);
    }
    const char *error = win_system_text(c, wide, "home directory");
    if (!error) { c->out.inner = TEXT; c->out.kind = NICHE_OPT; }
    return error;
}
#else
static const char *system_path(HostCall *c, const char *what, const char *path) {
    size_t n = strlen(path);
    if (*path != '/') return host_error("%s is not an absolute path", what);
    if (!host_utf8((const unsigned char *)path, n)) return "path is not UTF-8";
    if (n > HOST_LIMIT) return "path exceeds 64 KiB";
    return host_bytes(c->f, &c->out, TEXT, path, n) ? NULL : "allocation failed";
}
#endif
static const char *system_platform(HostCall *c) {
#if defined(_WIN32)
    const char *os = "windows";
#elif defined(__APPLE__)
    const char *os = "macos";
#elif defined(__linux__)
    const char *os = "linux";
#elif defined(__FreeBSD__)
    const char *os = "freebsd";
#else
    const char *os = "unix";
#endif
#if defined(__x86_64__) || defined(_M_X64)
    const char *arch = "x86_64";
#elif defined(__aarch64__) || defined(_M_ARM64)
    const char *arch = "aarch64";
#elif defined(__riscv)
    const char *arch = "riscv64";
#else
    const char *arch = "unknown";
#endif
    static const char type[] = "Platform\0001\0arch\0003\0cpu_count\0002\0family\0000\0os\0";
#ifdef _WIN32
    const char *family = "windows";
    DWORD cpus = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
#else
    const char *family = "unix";
    long cpus = sysconf(_SC_NPROCESSORS_ONLN);
#endif
    if (cpus < 1) return "CPU count unavailable";
    Slot fields[4] = {{0}, {0}, {0}, {.kind = INTEGER, .word = cpus}};
    const char *text[] = {os, arch, family};
    for (int i = 0; i < 3; ++i) if (!host_bytes(c->f, &fields[i], TEXT, text[i], strlen(text[i]))) {
        while (i) release(c->f, &fields[--i]);
        return "allocation failed";
    }
    return host_record(c->f, type, fields, 4, &c->out);
}
static const char *op_system(HostCall *c) {
    const char *fact = c->name+4;
    U bit = 0;
    while (host_facts[bit] && strcmp(fact, host_facts[bit])) ++bit;
    if (!(grants.facts & (1u << bit))) return host_error("permission denied: %s", c->name);
    if (!strcmp(fact, "platform")) return system_platform(c);
#ifdef _WIN32
    return win_system(c, fact);
#else
    if (!strcmp(fact, "pid")) {
        c->out = (Slot){.kind = INTEGER, .word = getpid()};
        return NULL;
    }
    if (!strcmp(fact, "hostname")) {
        char name[257] = {0};
        if (gethostname(name, 256)) return host_os(errno, NULL);
        size_t n = strlen(name);
        if (!host_utf8((unsigned char *)name, n)) return "hostname is not UTF-8";
        if (!n || n > 255) return "hostname unavailable";
        return host_bytes(c->f, &c->out, TEXT, name, n) ? NULL : "allocation failed";
    }
    if (!strcmp(fact, "cwd")) {
        size_t cap = 4096;
        char *path = malloc(cap);
        while (path && !getcwd(path, cap)) {
            int code = errno;
            free(path);
            if (code != ERANGE) return host_os(code, NULL);
            path = malloc(cap *= 2);
        }
        if (!path) return "allocation failed";
        const char *error = system_path(c, "working directory", path);
        free(path);
        return error;
    }
    if (!strcmp(fact, "temp_dir")) {
        const char *path = getenv("TMPDIR");
        return system_path(c, "temporary directory", path ? path : "/tmp");
    }
    const char *home = getenv("HOME");
    host_lock(); // getpwuid returns its own buffer
    if (!home) {
        struct passwd *user = getpwuid(getuid());
        home = user ? user->pw_dir : NULL;
    }
    int known = home && *home;
    const char *error = known ? system_path(c, "home directory", home) : host_none(&c->out);
    host_unlock();
    if (known && !error) { c->out.inner = TEXT; c->out.kind = NICHE_OPT; }
    return error;
#endif
}
#if defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
static const char *op_process(HostCall *c) {
    if (!strcmp(c->name, "Process.spawn") && same_job(c->a[0], "\0start", 6))
        return host_job_start(c->f, c->a, &c->out);
    return host_process(c->ctx, c->f, c->name, c->a, &c->out);
}
static const char *op_signal(HostCall *c) { return host_signal(c->ctx, c->f, c->name, &c->out); }
#endif

// The operations of a standalone program. `grant` is checked before the
// arguments are read, `SELF` operations check a finer grant themselves.
// Argument kinds: s String, i Int, c Char, a Array, d String or Array[Int],
// h stream handle, f file reader, l line cursor, r record cursor.
enum { FREE, SELF, CLOCK, RANDOM, READ, CREATE, MODIFY };
static const struct {
    const char *name, *args;
    int grant;
    const char *(*call)(HostCall *);
} host_table[] = {
    {"Io.read", "hi", FREE, op_stream},
    {"Io.read_line", "h", FREE, op_stream},
    {"Io.write", "hd", FREE, op_stream},
    {"Io.read_until", "hii", FREE, op_stream},
    {"Io.contents", "h", FREE, op_stream},
    {"Io.flush", "h", FREE, op_stream},
    {"Io.close", "h", FREE, op_stream},
    {"Io.stdin", "", FREE, op_stream},
    {"Io.stdout", "", FREE, op_stream},
    {"Io.stderr", "", FREE, op_stream},
    {"Io.buffer", "", FREE, op_stream},
    {"Clock.monotonic_nanos", "", CLOCK, op_clock},
    {"Clock.now_millis", "", CLOCK, op_clock},
    {"Cli.args", "", FREE, op_args},
    {"Cli.stderr", "s", FREE, op_stderr},
    {"Cli.read_line", "", FREE, op_read_line},
    {"Cli.is_terminal", "s", FREE, op_is_terminal},
    {"Cli.color", "ss", FREE, op_color},
    {"Cli.progress", "iis", FREE, op_progress},
    {"Fs.next", "l", FREE, op_cursor},
    {"Fs.close", "l", FREE, op_cursor},
    {"Fs.next_record", "r", FREE, op_cursor},
    {"Fs.close_records", "r", FREE, op_cursor},
    {"Fs.read_at", "fii", FREE, op_random_access},
    {"Fs.seek", "fsi", FREE, op_random_access},
    {"Fs.position", "f", FREE, op_random_access},
    {"Fs.exists", "s", READ, op_read},
    {"Fs.read_text", "s", READ, op_read},
    {"Fs.read_bytes", "s", READ, op_read},
    {"Fs.open_reader", "s", SELF, op_open_reader},
    {"Fs.lines", "s", READ, op_read},
    {"Fs.csv", "scc", READ, op_read},
    {"Fs.list", "s", READ, op_read},
    {"Fs.metadata", "s", READ, op_read},
    {"Fs.create_dir", "s", CREATE, op_create},
    {"Fs.write_text", "ss", CREATE, op_create},
    {"Fs.write_bytes", "sa", CREATE, op_create},
    {"Fs.create_writer", "s", CREATE, op_create},
    {"Fs.remove", "s", MODIFY, op_modify},
    {"Fs.rename", "ss", MODIFY, op_modify},
    {"Fs.append_text", "ss", MODIFY, op_modify},
    {"Fs.append_writer", "s", MODIFY, op_modify},
    {"Fs.write_at", "sia", MODIFY, op_modify},
    {"Fs.replace_text", "ss", SELF, op_modify},
    {"Fs.replace_bytes", "sa", SELF, op_modify},
    {"Fs.create_temp_dir", "s", SELF, op_temporary},
    {"Fs.create_temp_file", "ss", SELF, op_temporary},
    {"Fs.remove_temp", "s", SELF, op_temporary},
    {"Env.get", "s", SELF, op_env_get},
    {"Env.list", "", SELF, op_env_list},
    {"Random.bytes", "i", RANDOM, op_random},
    {"Uuid.v4", "", RANDOM, op_uuid},
    {"Sys.platform", "", SELF, op_system},
    {"Sys.hostname", "", SELF, op_system},
    {"Sys.pid", "", SELF, op_system},
    {"Sys.cwd", "", SELF, op_system},
    {"Sys.home_dir", "", SELF, op_system},
    {"Sys.temp_dir", "", SELF, op_system},
#if defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
    {"Process.run", "sa", SELF, op_process},
    {"Process.spawn", "sasas", SELF, op_process},
    {"Signal.listen", "", SELF, op_signal},
    {"Signal.next", "", SELF, op_signal},
#endif
};

static int host_allowed(int grant) {
    switch (grant) {
    case CLOCK: return grants.clock_allowed;
    case RANDOM: return grants.random_allowed;
    case READ: return host_granted(READ_ROOT);
    case CREATE: return host_granted(CREATE_ROOT);
    case MODIFY: return host_granted(MODIFY_ROOT);
    default: return 1;
    }
}
static int host_accepts(char kind, Slot v) {
    int array = v.kind == ARRAY || v.kind == BYTE_ARRAY;
    int handle = v.kind == RECORD && v.owner ? host_kind(v.owner) : -1;
    switch (kind) {
    case 's': return v.kind == TEXT;
    case 'i': return v.kind == INTEGER;
    case 'c': return v.kind == CHARACTER;
    case 'a': return array;
    case 'd': return array || v.kind == TEXT;
    case 'h': return handle >= FILE_READER && handle <= STDERR_STREAM;
    case 'f': return handle == FILE_READER;
    case 'l': return handle == FILE_LINES;
    case 'r': return handle == CSV_RECORDS;
    default: return 0;
    }
}

// End an operation: the value or the error in the shape its site expects.
// `error` may be the text of host_error. Takes ownership of `v`.
static U host_answer(Context *ctx, Frame *f, const Site *s, Slot v, const char *error) {
    int stopped = host_poll(ctx), copied = 1;
    host_stopped = 0;
    if (stopped || error) release(f, &v);
    if (error && !stopped)
        copied = strcmp(error, "allocation failed") && host_bytes(f, &v, TEXT, error, strlen(error));
    free(host_message);
    host_message = NULL;
    if (stopped) return 1;
    if (!copied) goto oom;
    if (s->imm) {
        v.inner = v.kind;
        if (v.owner) v.kind = error ? NICHE_ERR : NICHE_OK;
        else { v.kind = INLINE; v.u.len = (size_t)v.word; v.ptr = "Ok"; }
        v.word = error != NULL;
    } else if (!host_box(f, &v, error ? "Err" : "Ok", error != NULL)) goto oom;
    f->slots[s->dst] = v;
    return 0;
oom:
    release(f, &v);
    return report(ctx, s, 7, "allocation failed");
}
#ifdef SHIKI_NET
// Returns -1 for an operation of another module.
static int net_perform(Context *ctx, Frame *f, const Site *s, const char *name);
#endif
#ifdef SHIKI_STREAMS
static int stream_wrapped(Slot v) {
    return v.kind == RECORD && v.owner && stream_owned(v.owner);
}
static int stream_perform(Context *ctx, Frame *f, const Site *s, const char *name);
#endif

U shiki_rt_perform(Context *ctx, Frame *f, const Site *s) {
    const char *name = (const char *)(s->ids+s->n);
    Slot a = s->n ? f->slots[s->ids[0]] : (Slot){0};
    if (shiki_rt_poll(ctx)) return 1;
    if (!strcmp(name, "Cli.exit") && a.kind == INTEGER) {
        if ((uint64_t)a.word > 255) return report(ctx, s, 9, "SHK-R011 exit code must be 0..255");
        host_lock();
        if (host_exit < 0) host_exit = (int)a.word;
        host_unlock();
        return 1; // Take the normal unwind edge to release frames and handles.
    }
#ifdef SHIKI_STREAMS
    int streamed = stream_perform(ctx, f, s, name);
    if (streamed >= 0) return (U)streamed;
#endif
#ifdef SHIKI_NET
    int answered = net_perform(ctx, f, s, name);
    if (answered >= 0) return (U)answered;
#endif
    size_t op = 0, count = sizeof host_table / sizeof *host_table;
    while (op < count && strcmp(name, host_table[op].name)) ++op;
    int valid = op < count && strlen(host_table[op].args) == s->n;
    HostCall call = {.ctx = ctx, .f = f, .name = name};
    for (U i = 0; valid && i < s->n; ++i) {
        call.a[i] = f->slots[s->ids[i]];
        valid = host_accepts(host_table[op].args[i], call.a[i]);
    }
    if (!valid) return report(ctx, s, 9, "invalid native host call");
    const char *error = host_allowed(host_table[op].grant) ? host_table[op].call(&call)
        : host_error("permission denied: %s", name);
    return host_answer(ctx, f, s, call.out, error);
}
#endif
