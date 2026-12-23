// Long-running child processes (ADR 0376). The native runtime includes this
// file and the interpreter compiles it alone, so both use one definition of
// how a child starts, ends and is reaped. It knows no Slot and no policy.
// SHIKI_JOBS_API is empty for the interpreter.
#if (defined(SHIKI_HOST_PROCESS) || defined(SHIKI_JOBS_API)) && !defined(_WIN32)
#ifndef SHIKI_JOBS_API
#define SHIKI_JOBS_API static
#endif
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/syscall.h>
#ifndef SYS_close_range
#define SYS_close_range 436
#endif
long syscall(long, ...); // strict POSIX modes hide it
#elif defined(__APPLE__)
// libproc.h would bring many unrelated names into the runtime.
typedef struct { int32_t fd; uint32_t type; } JobFd;
int proc_pidinfo(int pid, int flavor, uint64_t arg, void *buffer, int size);
#define JOB_LIST_FDS 1
#endif

enum { JOB_RUNNING, JOB_EXITED, JOB_SIGNALED, JOB_EXPIRED, JOB_KILLED };
typedef struct {
    pid_t pid, guard;  // the leader of its process group, and its guard
    int alive;         // the only lasting write end of the guard's pipe
    int64_t deadline;  // CLOCK_MONOTONIC in milliseconds
    int killed, state, code;
} Job;

static int64_t job_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

// Close every descriptor from 1 on. A limit can be a million, so ask the
// system for the open ones first.
static void job_close_all(int limit) {
#ifdef __linux__
    if (!syscall(SYS_close_range, 1u, ~0u, 0u)) return;
#elif defined(__APPLE__)
    JobFd open[1024];
    int n = proc_pidinfo(getpid(), JOB_LIST_FDS, 0, open, (int)sizeof open);
    if (n > 0 && n < (int)sizeof open) {
        for (n /= (int)sizeof *open; n--;) if (open[n].fd > 0) close(open[n].fd);
        return;
    }
#endif
    for (int fd = 1; fd < limit; ++fd) close(fd);
}

// The guard is a process of its own that outlives a parent killed by any
// signal. It kills the group of the child when the parent is gone or the
// deadline has passed. The parent stops it before it reaps the child, so the
// group id cannot belong to anyone else. It runs only async-signal-safe
// calls, because other threads may have held locks at the fork.
static void job_guard(int alive, pid_t parent, int64_t deadline, int limit) {
    sigset_t all;
    pid_t child = 0;
    sigfillset(&all);
    sigprocmask(SIG_SETMASK, &all, NULL);
    setpgid(0, 0); // a terminal signal to the parent's group must not end it
    // It holds no file, socket or pipe of the program open.
    dup2(alive, 0);
    job_close_all(limit);
    for (;;) {
        int64_t left = deadline - job_now();
        if (child && left <= 0) break;
        struct pollfd p = {.fd = 0, .events = POLLIN};
        if (poll(&p, 1, left > 0 && left < 500 ? (int)left : 500) > 0) {
            // The child sends its id before exec. Then only the end follows.
            pid_t id;
            ssize_t n = read(0, &id, sizeof id);
            if (n == (ssize_t)sizeof id) child = id;
            else if (!n) break;
        } else if (child && getppid() != parent) break;
    }
    if (child) kill(-child, SIGKILL);
    _exit(0);
}

// A descriptor above the standard ones, which the child replaces.
static int job_high(int fd) { return fcntl(fd, F_DUPFD_CLOEXEC, 3); }
static int job_pipe(int fds[2]) {
    int raw[2];
#ifdef __linux__
    if (syscall(SYS_pipe2, raw, O_CLOEXEC)) return errno;
#else
    if (pipe(raw)) return errno;
#endif
    fds[0] = job_high(raw[0]);
    int code = fds[0] < 0 ? errno : 0;
    fds[1] = job_high(raw[1]);
    if (fds[1] < 0 && !code) code = errno;
    close(raw[0]);
    close(raw[1]);
    return code;
}
static void job_reap(pid_t pid, int *status) {
    while (waitpid(pid, status, 0) < 0)
        if (errno != EINTR) { *status = -1; return; }
}

// Start `argv` with exactly these variables, in the directory `cwd` and with
// the output files `out` and `err`. A negative descriptor stands for the
// current directory or /dev/null. The caller keeps its descriptors. NULL
// with the error number in `error` when nothing was started.
SHIKI_JOBS_API Job *shiki_job_start(char *const argv[], char *const envp[], int cwd,
                                    int out, int err, int64_t timeout_ms, int *error) {
    int status[2] = {-1, -1}, alive[2] = {-1, -1}, fds[4] = {-1, -1, -1, -1};
    const int given[4] = {-1, out, err, cwd};
    pid_t parent = getpid(), pid = 0, guard = 0;
    int64_t deadline = job_now() + timeout_ms;
    long open_max = sysconf(_SC_OPEN_MAX);
    int limit = open_max < 0 || open_max > 1048576 ? 1048576 : (int)open_max;
    int null = open("/dev/null", O_RDWR | O_CLOEXEC), code = null < 0 ? errno : 0;
    Job *job = malloc(sizeof *job);
    if (!job && !code) code = ENOMEM;
    for (int i = 0; !code && i < 4; ++i)
        if ((i < 3 || cwd >= 0) && (fds[i] = job_high(given[i] < 0 ? null : given[i])) < 0) code = errno;
    if (!code) code = job_pipe(alive);
    if (!code && (guard = fork()) < 0) code = errno;
    if (!code && !guard) job_guard(alive[0], parent, deadline, limit);
    if (!code) code = job_pipe(status);
    if (!code && (pid = fork()) < 0) code = errno;
    if (!code && !pid) {
        struct sigaction act;
        sigset_t none;
        pid_t self = getpid();
        memset(&act, 0, sizeof act);
        act.sa_handler = SIG_DFL;
        sigemptyset(&none);
        // The guard knows the group before the program runs. A parent that
        // dies in between leaves the end of the pipe behind this message.
        if (setpgid(0, 0) || write(alive[1], &self, sizeof self) != (ssize_t)sizeof self ||
            sigaction(SIGPIPE, &act, NULL) || sigprocmask(SIG_SETMASK, &none, NULL) ||
            dup2(fds[0], 0) < 0 || dup2(fds[1], 1) < 0 || dup2(fds[2], 2) < 0 ||
            (cwd >= 0 && fchdir(fds[3]))) code = errno;
        else { execve(argv[0], argv, envp); code = errno; }
        ssize_t ignored = write(status[1], &code, sizeof code);
        (void)ignored;
        _exit(127);
    }
    if (status[1] >= 0) close(status[1]);
    if (!code) {
        // A successful exec closes the pipe without a message.
        ssize_t n;
        int failed = 0;
        while ((n = read(status[0], &failed, sizeof failed)) < 0 && errno == EINTR) {}
        if (n == (ssize_t)sizeof failed) code = failed;
    }
    if (code) {
        int ended;
        if (guard > 0) {
            kill(guard, SIGKILL);
            job_reap(guard, &ended);
        }
        if (pid > 0) job_reap(pid, &ended);
    }
    if (status[0] >= 0) close(status[0]);
    if (alive[0] >= 0) close(alive[0]);
    if (null >= 0) close(null);
    for (int i = 0; i < 4; ++i) if (fds[i] >= 0) close(fds[i]);
    if (code) {
        if (alive[1] >= 0) close(alive[1]);
        free(job);
        *error = code;
        return NULL;
    }
    *job = (Job){.pid = pid, .guard = guard, .alive = alive[1], .deadline = deadline};
    return job;
}

// The state of the child, without waiting. The first call that finds it
// ended also ends what is left of its group and reaps child and guard.
SHIKI_JOBS_API int shiki_job_poll(Job *job, int *code) {
    if (job->state == JOB_RUNNING) {
        siginfo_t info;
        memset(&info, 0, sizeof info);
        // The ended child stays a zombie, which reserves its group id.
        int failed = waitid(P_PID, (id_t)job->pid, &info, WEXITED | WNOHANG | WNOWAIT);
        if (failed ? errno == EINTR : !info.si_pid) {
            if (job_now() >= job->deadline) kill(-job->pid, SIGKILL);
            return JOB_RUNNING;
        }
        int status, ended;
        kill(-job->pid, SIGKILL);
        kill(job->guard, SIGKILL);
        job_reap(job->guard, &ended);
        job_reap(job->pid, &status);
        close(job->alive);
        if (status != -1 && WIFEXITED(status)) {
            job->state = JOB_EXITED;
            job->code = WEXITSTATUS(status);
        } else if (job->killed) job->state = JOB_KILLED;
        else if (status != -1 && WTERMSIG(status) == SIGKILL && job_now() >= job->deadline)
            job->state = JOB_EXPIRED;
        else job->state = JOB_SIGNALED;
    }
    *code = job->code;
    return job->state;
}

// Ask the whole group to end. shiki_job_poll tells when it has.
SHIKI_JOBS_API void shiki_job_kill(Job *job) {
    int code;
    if (shiki_job_poll(job, &code) != JOB_RUNNING) return;
    job->killed = 1;
    kill(-job->pid, SIGKILL);
}

SHIKI_JOBS_API void shiki_job_pause(int64_t ms) {
    struct timespec t = {.tv_sec = 0, .tv_nsec = (long)ms * 1000000};
    nanosleep(&t, NULL);
}

// Stop the child if it still runs, wait for its end and give up the job.
SHIKI_JOBS_API void shiki_job_free(Job *job) {
    int code;
    shiki_job_kill(job);
    while (shiki_job_poll(job, &code) == JOB_RUNNING) shiki_job_pause(1);
    free(job);
}

// Paths below a directory of the policy. Every component is opened relative
// to its parent and none may be a symbolic link, so neither a link nor a
// concurrent rename leads out of the directory. These return 0, an error
// number or one of two reasons.
enum { JOB_OUTSIDE = -1, JOB_LINK = -2 };
static int job_link(int dir, const char *name) {
    struct stat st;
    return !fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW) && S_ISLNK(st.st_mode);
}
// Open the directory `path`, or its parent and leave the last name in `leaf`.
static int job_enter(int root, const char *path, int *dir, char leaf[256]) {
    if (!*path || strpbrk(path, "\\:")) return JOB_OUTSIDE;
    for (const char *p = path;; ++p) {
        size_t n = strcspn(p, "/");
        if (!n || (n == 1 && *p == '.') || (n == 2 && p[0] == '.' && p[1] == '.')) return JOB_OUTSIDE;
        p += n;
        if (!*p) break;
    }
    int at = fcntl(root, F_DUPFD_CLOEXEC, 3), code = at < 0 ? errno : 0;
    while (!code) {
        char name[256];
        size_t n = strcspn(path, "/");
        if (n >= sizeof name) { code = ENAMETOOLONG; break; }
        memcpy(name, path, n);
        name[n] = 0;
        if (!path[n] && leaf) { memcpy(leaf, name, n + 1); break; }
        int next = openat(at, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) { code = errno; if (job_link(at, name)) code = JOB_LINK; break; }
        close(at);
        at = next;
        if (!path[n]) break;
        path += n + 1;
    }
    if (code && at >= 0) close(at);
    *dir = code ? -1 : at;
    return code;
}
SHIKI_JOBS_API int shiki_job_directory(int root, const char *path, int *fd) {
    return job_enter(root, path, fd, NULL);
}
// An argument may name an entry that the child creates.
SHIKI_JOBS_API int shiki_job_argument(int root, const char *path) {
    char leaf[256];
    int dir, code = job_enter(root, path, &dir, leaf);
    if (code) return code;
    code = job_link(dir, leaf) ? JOB_LINK : 0;
    close(dir);
    return code;
}
// Create an output file. An existing entry of any kind is an error.
SHIKI_JOBS_API int shiki_job_output(int root, const char *path, int *fd) {
    char leaf[256];
    int dir, code = job_enter(root, path, &dir, leaf);
    if (code) return code;
    *fd = openat(dir, leaf, O_WRONLY | O_CREAT | O_EXCL | O_APPEND | O_NOFOLLOW | O_CLOEXEC, 0666);
    if (*fd < 0) code = errno;
    if (code == EEXIST && job_link(dir, leaf)) code = JOB_LINK;
    close(dir);
    return code;
}
// Remove an output file of a child that did not start.
SHIKI_JOBS_API void shiki_job_forget(int root, const char *path) {
    char leaf[256];
    int dir;
    if (job_enter(root, path, &dir, leaf)) return;
    unlinkat(dir, leaf, 0);
    close(dir);
}
#endif
