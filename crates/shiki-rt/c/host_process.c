#if defined(SHIKI_USER_HOST) && defined(SHIKI_HOST_PROCESS) && !defined(_WIN32)
// Child processes and signals. Only a program that performs one of these
// operations defines SHIKI_HOST_PROCESS, so the others never link fork, exec
// or a signal handler. POSIX only: the compiler rejects them on Windows.
#include <poll.h>
#include <signal.h>
#include <sys/wait.h>

static int same_text(Slot v, const char *s) {
    size_t n = strlen(s);
    return v.u.len == n && (!n || !memcmp(v.ptr, s, n));
}
static int same_argv(const HostName *grant, Slot path, Slot args) {
    if (!grant || !same_text(path, grant->text)) return 0;
    grant = grant->next;
    for (size_t i = 0; i < args.u.len; ++i, grant = grant->next)
        if (!grant || !same_text(array_item(args, i), grant->text)) return 0;
    return !grant;
}

typedef struct { Slot key, value; } EnvPair;
static int compare_pairs(const void *a, const void *b) {
    const Slot *x = &((const EnvPair *)a)->key, *y = &((const EnvPair *)b)->key;
    int order = memcmp(x->ptr, y->ptr, x->u.len < y->u.len ? x->u.len : y->u.len);
    return order ? order : (x->u.len > y->u.len) - (x->u.len < y->u.len);
}
static const char *read_pairs(Slot env, EnvPair *pairs) {
    for (size_t i = 0; i < env.u.len; ++i) {
        Slot pair = array_item(env, i);
        Slot k = pairs[i].key = project(pair, 0), v = pairs[i].value = project(pair, 1);
        if (!k.u.len || memchr(k.ptr, '=', k.u.len) || memchr(k.ptr, 0, k.u.len) ||
            (v.u.len && memchr(v.ptr, 0, v.u.len)))
            return "invalid or duplicate environment variable";
    }
    if (env.u.len) qsort(pairs, env.u.len, sizeof *pairs, compare_pairs);
    for (size_t i = 1; i < env.u.len; ++i)
        if (!compare_pairs(pairs+i-1, pairs+i)) return "invalid or duplicate environment variable";
    return NULL;
}
static int same_env(const HostName *grant, const EnvPair *pairs, size_t n) {
    size_t granted = 0;
    for (; grant; grant = grant->next, ++granted) {
        size_t i = 0;
        while (i < n && !(same_text(pairs[i].key, grant->text) && same_text(pairs[i].value, grant->value))) ++i;
        if (i == n) return 0;
    }
    return granted == n;
}

static int64_t monotonic_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

// Move a descriptor above the standard ones, which the child replaces. dup2
// of a descriptor onto itself would leave it closed by exec.
static int above_standard(int raw, int *fd) {
    if (raw < 0) return errno;
    *fd = fcntl(raw, F_DUPFD_CLOEXEC, 3);
    int code = *fd < 0 ? errno : 0;
    close(raw);
    return code;
}
#ifdef __linux__
extern int pipe2(int [2], int); // strict POSIX modes hide it
#endif
static int open_pipe(int fds[2]) {
    int raw[2];
#ifdef __linux__
    if (pipe2(raw, O_CLOEXEC)) return errno;
#else
    if (pipe(raw)) return errno;
#endif
    int code = above_standard(raw[0], &fds[0]), second = above_standard(raw[1], &fds[1]);
    return code ? code : second;
}
static void close_end(int *fd) {
    if (*fd >= 0) close(*fd);
    *fd = -1;
}

typedef struct {
    pid_t pid;
    int input, output, errors; // the program's ends
} Child;

// Start the child with exactly these arguments and variables. exec failures
// come back through a pipe that a successful exec closes.
static const char *child_start(char **argv, char **envp, const char *cwd, int detailed, Child *c) {
    int in[2] = {-1,-1}, out[2] = {-1,-1}, err[2] = {-1,-1}, status[2] = {-1,-1};
    // No other child may be forked while a pipe is still inherited by it. The
    // helpers of Wit.call live long and would keep it open for as long.
#ifdef SHIKI_WIT
    if (shiki_host_v2_component_spawn_begin((uint64_t)grants.timeout_ms)) return "timeout or cancellation";
#endif
    host_lock();
    int code = open_pipe(status);
    if (!code) code = open_pipe(out);
    if (!code && detailed && !(code = open_pipe(in))) code = open_pipe(err);
    if (!code && !detailed && !(code = above_standard(open("/dev/null", O_RDONLY | O_CLOEXEC), &in[0])))
        code = above_standard(open("/dev/null", O_WRONLY | O_CLOEXEC), &err[1]);
    if (!code && (c->pid = fork()) < 0) code = errno;
    if (!code && !c->pid) {
        struct sigaction act;
        memset(&act, 0, sizeof act);
        act.sa_handler = SIG_DFL;
        if (sigaction(SIGPIPE, &act, NULL) || dup2(in[0], 0) < 0 || dup2(out[1], 1) < 0 ||
            dup2(err[1], 2) < 0 || (*cwd && chdir(cwd))) code = errno;
        else { execve(argv[0], argv, envp); code = errno; }
        ssize_t ignored = write(status[1], &code, sizeof code);
        (void)ignored;
        _exit(127);
    }
    host_unlock();
#ifdef SHIKI_WIT
    shiki_host_v2_component_spawn_end();
#endif
    close_end(&status[1]);
    if (!code) {
        int failed = 0;
        if (host_read_fd(status[0], &failed, sizeof failed) == (int64_t)sizeof failed) {
            while (waitpid(c->pid, NULL, 0) < 0 && errno == EINTR) {}
            code = failed;
        }
    }
    close_end(&status[0]);
    close_end(&in[0]);
    close_end(&out[1]);
    close_end(&err[1]);
    if (code) {
        close_end(&in[1]);
        close_end(&out[0]);
        close_end(&err[0]);
        return host_os(code, NULL);
    }
    c->input = in[1];
    c->output = out[0];
    c->errors = err[0];
    int ends[] = {c->input, c->output, c->errors};
    for (int i = 0; i < 3; ++i)
        if (ends[i] >= 0) fcntl(ends[i], F_SETFL, fcntl(ends[i], F_GETFL) | O_NONBLOCK);
    return NULL;
}

// Read what is available. At most limit + 1 bytes are ever kept.
static const char *child_drain(int *fd, Bytes *b, size_t limit) {
    unsigned char chunk[4096];
    ssize_t n = read(*fd, chunk, sizeof chunk);
    if (n < 0) return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR ? NULL : host_os(errno, NULL);
    if (!n) { close_end(fd); return NULL; }
    if (!bytes_add(b, chunk, (size_t)n)) return "allocation failed";
    if (b->n <= limit) return NULL;
    return limit == HOST_LIMIT ? "output exceeds 64 KiB" : host_error("output exceeds %zu bytes", limit);
}

// Serve the three pipes together until the child has closed them and ended,
// or until `timeout_ms`. A child that failed any step is killed and reaped.
static const char *child_run(Context *ctx, Child *c, Slot input, Bytes *out, Bytes *err, int *status) {
    int64_t deadline = monotonic_ms() + grants.timeout_ms;
    size_t sent = 0;
    const char *error = NULL;
    int ended = 0;
    if (!input.u.len) close_end(&c->input);
    while (!error && !ended) {
        int64_t left = deadline - monotonic_ms();
        if (left <= 0 || shiki_rt_poll(ctx)) { error = "timeout or cancellation"; break; }
        struct pollfd fds[3] = {
            {.fd = c->input, .events = POLLOUT}, {.fd = c->output, .events = POLLIN},
            {.fd = c->errors, .events = POLLIN}
        };
        int waiting = c->input >= 0 || c->output >= 0 || c->errors >= 0;
        // Without a pipe left only the end of the child is awaited.
        int wait = waiting ? (left < 50 ? (int)left : 50) : 1;
        if (poll(fds, 3, wait) < 0 && errno != EINTR) { error = host_os(errno, NULL); break; }
        if (!waiting) {
            pid_t done = waitpid(c->pid, status, WNOHANG);
            if (done < 0 && errno != EINTR) error = host_os(errno, NULL);
            ended = done == c->pid;
            continue;
        }
        if (c->input >= 0 && fds[0].revents) {
            ssize_t n = write(c->input, (const char *)input.ptr + sent, input.u.len - sent);
            if (n > 0) sent += (size_t)n;
            // The child may consume only a prefix of its input.
            if (sent == input.u.len || (n < 0 && errno == EPIPE)) close_end(&c->input);
            else if (n < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR)
                error = host_os(errno, NULL);
        }
        if (!error && c->output >= 0 && fds[1].revents) error = child_drain(&c->output, out, grants.receive_limit);
        if (!error && c->errors >= 0 && fds[2].revents) error = child_drain(&c->errors, err, grants.receive_limit);
    }
    close_end(&c->input);
    close_end(&c->output);
    close_end(&c->errors);
    if (!ended) {
        kill(c->pid, SIGKILL);
        while (waitpid(c->pid, status, 0) < 0 && errno == EINTR) {}
    }
    return error;
}

static const char *utf8_error(const Bytes *b) {
    for (size_t i = 0; i < b->n;) {
        size_t start = i;
        if (host_scalar(b->p, b->n, &i)) continue;
        if (i == b->n && b->p[start] >= 194 && b->p[start] <= 244)
            return host_error("incomplete utf-8 byte sequence from index %zu", start);
        return host_error("invalid utf-8 sequence of %zu bytes from index %zu", i-start, start);
    }
    return NULL;
}

// A child that stops reading must not end the program. The last of the
// children that run at the same time restores the action.
static void child_pipes(int change) {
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

static const char *process_execute(Context *ctx, Frame *f, char **argv, char **envp, const char *cwd,
                                   int detailed, Slot input, Slot *v) {
    static const char type[] = "ProcessOutput\0000\0code\0002\0stderr\0001\0stdout\0";
    Child child = {0};
    const char *error = child_start(argv, envp, cwd, detailed, &child);
    if (error) return error;
    child_pipes(1);
    Bytes out = {0}, err = {0};
    int status = 0;
    error = child_run(ctx, &child, input, &out, &err, &status);
    child_pipes(-1);
    int code = WIFEXITED(status) ? WEXITSTATUS(status) : -1;
    if (error || (error = utf8_error(&out)) || (error = utf8_error(&err))) {}
    else if (!detailed && code) error = "nonzero exit status";
    else if (code < 0) error = "process terminated without exit code";
    else if (!detailed) error = host_bytes(f, v, TEXT, out.p, out.n) ? NULL : "allocation failed";
    else {
        Slot fields[3] = {{.kind = INTEGER, .word = code}};
        if (host_bytes(f, &fields[1], TEXT, out.p, out.n) && host_bytes(f, &fields[2], TEXT, err.p, err.n))
            error = host_record(f, type, fields, 3, v);
        else { release(f, &fields[1]); error = "allocation failed"; }
    }
    free(out.p);
    free(err.p);
    return error;
}

// Process.run and Process.spawn have separate grants. Both need the exact
// argument vector; spawn also needs the exact environment and directory.
static const char *host_process(Context *ctx, Frame *f, const char *name, const Slot *a, Slot *v) {
    int detailed = !strcmp(name, "Process.spawn"), granted = 0;
    Slot input = {.kind = TEXT, .ptr = ""}, cwd = input, env = {0};
    const unsigned char *path = a[0].ptr;
    if (!a[0].u.len || *path != '/') return host_error("permission denied: %s", name);
    if (detailed) {
        input = a[2];
        env = a[3];
        cwd = a[4];
        if (input.u.len > HOST_LIMIT) return "input exceeds 64 KiB";
    }
    EnvPair *pairs = env.u.len ? calloc(env.u.len, sizeof *pairs) : NULL;
    if (env.u.len && !pairs) return "allocation failed";
    const char *error = read_pairs(env, pairs);
    const HostCommand *grant = detailed ? grants.spawns : grants.processes;
    for (; !error && grant && !granted; grant = grant->next)
        granted = same_argv(grant->argv, a[0], a[1]) &&
                  (!input.u.len || grant->input) && same_env(grant->env, pairs, env.u.len) &&
                  same_text(cwd, grant->cwd) && (!*grant->cwd || *grant->cwd == '/');
    if (!error && !granted) error = host_error("permission denied: %s", name);
    if (error) { free(pairs); return error; }

    // The grant matched, so no string holds a NUL.
    size_t argc = a[1].u.len, n = env.u.len, i;
    char **argv = calloc(argc+2, sizeof *argv), **envp = calloc(n+1, sizeof *envp);
    char *dir = host_copy(cwd.ptr, cwd.u.len);
    if (!argv || !envp || !dir) error = "allocation failed";
    for (i = 0; !error && i <= argc; ++i) {
        Slot s = i ? array_item(a[1], i-1) : a[0];
        if (!(argv[i] = host_copy(s.ptr, s.u.len))) error = "allocation failed";
    }
    for (i = 0; !error && i < n; ++i) {
        Slot k = pairs[i].key, w = pairs[i].value;
        if (!(envp[i] = malloc(k.u.len + w.u.len + 2))) { error = "allocation failed"; break; }
        memcpy(envp[i], k.ptr, k.u.len);
        envp[i][k.u.len] = '=';
        if (w.u.len) memcpy(envp[i]+k.u.len+1, w.ptr, w.u.len);
        envp[i][k.u.len+1+w.u.len] = 0;
    }
    if (!error) error = process_execute(ctx, f, argv, envp, dir, detailed, input, v);
    for (i = 0; argv && argv[i]; ++i) free(argv[i]);
    for (i = 0; envp && envp[i]; ++i) free(envp[i]);
    free(argv);
    free(envp);
    free(dir);
    free(pairs);
    return error;
}

// Signals received and not yet returned by Signal.next, in delivery order.
// Any thread may run the handler, so both sides exchange the flags.
static volatile sig_atomic_t signal_pending[3];
#define signal_swap(i, v) __atomic_exchange_n(&signal_pending[i], v, __ATOMIC_SEQ_CST)
static const int signal_numbers[3] = {SIGTERM, SIGINT, SIGHUP};
static void signal_record(int number) {
    int saved = errno;
    for (int i = 0; i < 3; ++i) if (signal_numbers[i] == number) {
        if (!signal_swap(i, 1)) continue;
        // One of this kind is still undelivered. Restore the default action
        // and send it again, so repeated signals always end a stuck program.
        // Only async-signal-safe calls are allowed here.
        struct sigaction act;
        sigemptyset(&act.sa_mask);
        act.sa_flags = 0;
        act.sa_handler = SIG_DFL;
        sigaction(number, &act, NULL);
        raise(number);
    }
    errno = saved;
}
static const char *host_signal(Context *ctx, Frame *f, const char *name, Slot *v) {
    static U installed;
    if (!grants.signals) return host_error("permission denied: %s", name);
    const char *error = NULL;
    host_lock();
    for (int i = 0; !error && i < 3; ++i) {
        if (!(grants.signals & ~installed & (1u << i))) continue;
        struct sigaction act;
        memset(&act, 0, sizeof act);
        act.sa_handler = signal_record;
        act.sa_flags = SA_RESTART;
        if (sigaction(signal_numbers[i], &act, NULL)) error = host_os(errno, NULL);
        else installed |= 1u << i;
    }
    host_unlock();
    if (error || !strcmp(name, "Signal.listen")) return error;
    fflush(stdout); // the wait has no end of its own
    for (;;) {
        if (shiki_rt_poll(ctx)) return "timeout or cancellation";
        const char *taken = NULL;
        for (int i = 0; i < 3 && !taken; ++i)
            if (signal_swap(i, 0)) taken = host_signals[i];
        if (taken) return host_bytes(f, v, TEXT, taken, strlen(taken)) ? NULL : "allocation failed";
        struct timespec pause = {0, 4000000};
        nanosleep(&pause, NULL);
    }
}
#endif
