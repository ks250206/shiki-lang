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
#ifndef SYS_pidfd_open
#define SYS_pidfd_open 434
#endif
long syscall(long, ...); // strict POSIX modes hide it
#elif defined(__APPLE__)
#include <sys/event.h>
// libproc.h would bring many unrelated names into the runtime.
typedef struct { int32_t fd; uint32_t type; } JobFd;
int proc_pidinfo(int pid, int flavor, uint64_t arg, void *buffer, int size);
#define JOB_LIST_FDS 1
#ifndef F_SETNOSIGPIPE
#define F_SETNOSIGPIPE 73
#endif
#endif

enum { JOB_RUNNING, JOB_EXITED, JOB_SIGNALED, JOB_EXPIRED, JOB_KILLED };
typedef struct {
    pid_t pid, guard;  // the leader of its process group, and its guard
    int alive;         // the only lasting write end of the guard's pipe
    int note;          // what the guard reports: see job_guard
    int64_t deadline;  // CLOCK_MONOTONIC in milliseconds
    int killed, expired, state, code;
} Job;

static int64_t job_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

// Close every descriptor from 2 on. A limit can be a million, so ask the
// system for the open ones first.
static void job_close_all(int limit) {
#ifdef __linux__
    if (!syscall(SYS_close_range, 2u, ~0u, 0u)) return;
#elif defined(__APPLE__)
    JobFd open[1024];
    int n = proc_pidinfo(getpid(), JOB_LIST_FDS, 0, open, (int)sizeof open);
    if (n > 0 && n < (int)sizeof open) {
        for (n /= (int)sizeof *open; n--;) if (open[n].fd > 1) close(open[n].fd);
        return;
    }
#endif
    for (int fd = 2; fd < limit; ++fd) close(fd);
}

// A descriptor that tells when the child has ended, though it is a sibling
// and stays a zombie until the parent looks. -1 if the child is already gone.
static int job_watch(pid_t child) {
#ifdef __linux__
    return (int)syscall(SYS_pidfd_open, child, 0u);
#elif defined(__APPLE__)
    struct kevent e;
    int queue = kqueue();
    EV_SET(&e, child, EVFILT_PROC, EV_ADD, NOTE_EXIT, 0, NULL);
    if (queue < 0 || !kevent(queue, &e, 1, NULL, 0, NULL)) return queue;
    int code = errno;
    close(queue);
    errno = code;
    return -1;
#else
    (void)child;
    return -1;
#endif
}
static int job_ended(int watch) {
    // A kqueue is itself readable when it holds an event.
    struct pollfd p = {.fd = watch, .events = POLLIN};
    return watch >= 0 && poll(&p, 1, 0) > 0;
}

// Kill a process group. macOS signals the members one by one from a list, so
// a process that one of them forks meanwhile is missed. There the call fails
// once nothing but zombies is left. Linux signals the whole group at once.
static void job_end_group(pid_t group) {
#ifdef __APPLE__
    for (int i = 0; i < 2000 && !kill(-group, SIGKILL); ++i) poll(NULL, 0, 1);
#else
    kill(-group, SIGKILL);
#endif
}

// The guard is a process of its own that outlives a parent killed by any
// signal. It kills the group of the child when the parent is gone, or when the
// child still runs at the deadline. The parent dismisses it before it reaps
// the child. Other code in the parent may reap an ended child at any time and
// free its id, so the deadline alone never makes the guard signal one. It runs
// only async-signal-safe calls, because other threads may have held locks at
// the fork.
//
// A forked child always announces itself, however late. Until then only the
// end of the pipe lets the guard go, not the death of the parent.
//
// It reads process ids: first the child's, which comes before exec, and on
// macOS 0 when it is dismissed. Then only the end of the pipe follows. Its
// first note is a JobReady, the others are single bytes.
typedef struct { int code; pid_t guard; } JobReady;
enum { NOTE_DEADLINE = 1, NOTE_DISMISSED };
static int job_note(const void *data, size_t n) { return write(1, data, n) == (ssize_t)n; }
static void job_guard(int alive, int note, pid_t parent, int64_t deadline, int limit) {
    sigset_t all;
    pid_t child = 0;
    int watch = -1, ended = 0;
    JobReady ready = {0, 0};
    const char expired = NOTE_DEADLINE;
    sigfillset(&all);
    // A signal to the parent's group must not end the guard. It holds no
    // file, socket or pipe of the program open.
    if (sigprocmask(SIG_SETMASK, &all, NULL) || setpgid(0, 0)) ready.code = errno;
#ifdef __APPLE__
    // A group signal may still be on its way to this process, which was in
    // the list. One that is born in the new group never was.
    if (!ready.code) {
        pid_t guard = fork();
        if (guard > 0) _exit(0);
        if (guard < 0) ready.code = errno;
    }
    int above = -1;
#endif
    if (!ready.code && (dup2(alive, 0) < 0 || dup2(note, 1) < 0)) ready.code = errno;
    if (ready.code) {
        ssize_t ignored = write(note, &ready, sizeof ready);
        (void)ignored;
        _exit(1);
    }
    job_close_all(limit);
#ifdef __APPLE__
    const char dismissed = NOTE_DISMISSED;
    if ((above = job_watch(parent)) < 0) _exit(1);
#endif
    ready.guard = getpid();
    if (!job_note(&ready, sizeof ready)) _exit(1);
    for (;;) {
        // An ended child is looked at more often, until someone reaps it.
        int64_t left = deadline - job_now(), most = ended ? 100 : 500;
        struct pollfd p[2] = {{.fd = 0, .events = POLLIN}, {.fd = ended ? -1 : watch, .events = POLLIN}};
        poll(p, 2, (int)(left > 0 && left < most ? left : most));
        if (p[0].revents) {
            pid_t id;
            ssize_t n = read(0, &id, sizeof id);
            if (!n) break;
            if (n != (ssize_t)sizeof id) continue;
#ifdef __APPLE__
            if (!id) {
                (void)job_note(&dismissed, 1);
                _exit(0);
            }
#endif
            child = id;
            watch = job_watch(child);
            ended = watch < 0 && errno == ESRCH;
        }
        if (!child) continue;
        // A zombie still has its id. Without one the child was reaped, either
        // by the system because the parent is gone, which is asked second, or
        // by other code. Then the id may name a foreign group at any time.
        int lost = kill(child, 0) && errno == ESRCH;
        // Another child that was forked at the same time may hold the pipe.
#ifdef __APPLE__
        if (job_ended(above)) break;
#else
        if (getppid() != parent) break;
#endif
        if (lost) _exit(0);
        ended = ended || job_ended(watch);
        if (job_now() < deadline) continue;
        // The parent ends what an ended child has left behind.
        if (ended) _exit(0);
        // Before the kill, because the parent dismisses the guard after it.
        (void)job_note(&expired, 1);
        break;
    }
    if (child) job_end_group(child);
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

// 1 if `pid` is an ended child of this process that nobody has reaped, 0 if
// it runs and -1 if it is not a child any more. Only the last leaves the id
// free for another process.
static int job_look(pid_t pid) {
    siginfo_t info;
    int failed;
    do {
        memset(&info, 0, sizeof info);
        failed = waitid(P_PID, (id_t)pid, &info, WEXITED | WNOHANG | WNOWAIT);
    } while (failed && errno == EINTR);
    return failed ? -1 : info.si_pid == pid;
}

// End the guard without a signal to the child. Afterwards it cannot signal
// anyone. Returns whether it had ended the child at the deadline.
static int job_dismiss(pid_t guard, int alive, int note) {
    char byte;
    int expired = 0;
#ifdef __APPLE__
    // The guard is no child of this process, so its id is not reserved. It
    // answers, or has left already and closed the pipe.
    (void)guard;
    const pid_t quit = 0;
    if (write(alive, &quit, sizeof quit) == (ssize_t)sizeof quit) {
        struct pollfd p = {.fd = note, .events = POLLIN};
        while (poll(&p, 1, 5000) > 0 && read(note, &byte, 1) == 1) {
            if (byte == NOTE_DISMISSED) break;
            expired = 1;
        }
        return expired;
    }
#else
    int ended;
    (void)alive;
    if (job_look(guard) >= 0) {
        kill(guard, SIGKILL);
        job_reap(guard, &ended);
    }
#endif
    while (read(note, &byte, 1) == 1) expired |= byte == NOTE_DEADLINE;
    return expired;
}

// A parent that ignores SIGCHLD loses its children without waiting for them,
// and with them the reservation of their ids. It may inherit that setting.
static int job_reapable(void) {
    struct sigaction act;
    int flags = 0;
#ifdef SA_NOCLDWAIT
    flags = SA_NOCLDWAIT;
#endif
    if (sigaction(SIGCHLD, NULL, &act)) return errno;
    if (act.sa_handler != SIG_IGN && !(act.sa_flags & flags)) return 0;
    if (act.sa_handler == SIG_IGN) act.sa_handler = SIG_DFL;
    act.sa_flags &= ~flags;
    return sigaction(SIGCHLD, &act, NULL) ? errno : 0;
}

// Start `argv` with exactly these variables, in the directory `cwd` and with
// the output files `out` and `err`. A negative descriptor stands for the
// current directory or /dev/null. The caller keeps its descriptors. NULL
// with the error number in `error` when nothing was started.
SHIKI_JOBS_API Job *shiki_job_start(char *const argv[], char *const envp[], int cwd,
                                    int out, int err, int64_t timeout_ms, int *error) {
    int status[2] = {-1, -1}, alive[2] = {-1, -1}, note[2] = {-1, -1}, fds[4] = {-1, -1, -1, -1};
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
    if (!code) code = job_reapable();
    if (!code) code = job_pipe(alive);
    if (!code) code = job_pipe(note);
    if (!code && (guard = fork()) < 0) code = errno;
    if (!code && !guard) job_guard(alive[0], note[1], parent, deadline, limit);
    // Only the guard keeps the read end, so nobody can write to a lost one.
    if (alive[0] >= 0) close(alive[0]);
    if (note[1] >= 0) close(note[1]);
    if (!code) {
        // Without a guard in its own group there is no child to lose.
        JobReady ready;
        ssize_t n;
        while ((n = read(note[0], &ready, sizeof ready)) < 0 && errno == EINTR) {}
        if (n != (ssize_t)sizeof ready) code = n < 0 ? errno : EIO;
        else if (!(code = ready.code) && fcntl(note[0], F_SETFL, O_NONBLOCK)) code = errno;
#ifdef __APPLE__
        // The first process has left, and the system reaps the guard.
        int ended;
        job_reap(guard, &ended);
        guard = code ? 0 : ready.guard;
        if (!code && fcntl(alive[1], F_SETNOSIGPIPE, 1)) code = errno;
#endif
    }
    if (!code) code = job_pipe(status);
    if (!code && (pid = fork()) < 0) code = errno;
    if (!code && !pid) {
        struct sigaction act;
        sigset_t none;
        pid_t self = getpid();
        memset(&act, 0, sizeof act);
        sigemptyset(&none);
        close(note[0]);
        close(status[0]);
        // The guard knows the group before the program runs. It waits for this
        // message even when the parent dies in between. Without a guard the
        // write fails, and so does the start.
        act.sa_handler = SIG_IGN;
        (void)sigaction(SIGPIPE, &act, NULL);
        act.sa_handler = SIG_DFL;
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
        if (guard > 0) job_dismiss(guard, alive[1], note[0]);
        if (pid > 0) job_reap(pid, &ended);
    }
    if (status[0] >= 0) close(status[0]);
    if (null >= 0) close(null);
    for (int i = 0; i < 4; ++i) if (fds[i] >= 0) close(fds[i]);
    if (code) {
        if (alive[1] >= 0) close(alive[1]);
        if (note[0] >= 0) close(note[0]);
        free(job);
        *error = code;
        return NULL;
    }
    *job = (Job){.pid = pid, .guard = guard, .alive = alive[1], .note = note[0], .deadline = deadline};
    return job;
}

// The state of the child, without waiting. The first call that finds it
// ended also ends what is left of its group and reaps child and guard.
SHIKI_JOBS_API int shiki_job_poll(Job *job, int *code) {
    if (job->state == JOB_RUNNING) {
        // The ended child stays a zombie, which reserves its group id.
        int seen = job_look(job->pid), status = -1;
        if (!seen) {
            // Repeated until it has worked, see job_end_group.
            if (job->killed) kill(-job->pid, SIGKILL);
            else if (job_now() >= job->deadline && !kill(-job->pid, SIGKILL)) job->expired = 1;
            return JOB_RUNNING;
        }
        // Other code reaped a lost child. Its id may name another group now,
        // so nothing is signalled, and the guard ends before it can signal.
        if (seen > 0) job_end_group(job->pid);
        if (job_dismiss(job->guard, job->alive, job->note)) job->expired = 1;
        if (seen > 0) job_reap(job->pid, &status);
        close(job->note);
        close(job->alive);
        if (status != -1 && WIFEXITED(status)) {
            job->state = JOB_EXITED;
            job->code = WEXITSTATUS(status);
        } else if (status == -1) job->state = JOB_SIGNALED;
        else if (job->killed) job->state = JOB_KILLED;
        else job->state = job->expired && WTERMSIG(status) == SIGKILL ? JOB_EXPIRED : JOB_SIGNALED;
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
// Remove an output file of a child that did not start, if the name still
// stands for the file `fd` that was created. Another task may have moved it
// away and put a file of its own there.
SHIKI_JOBS_API void shiki_job_forget(int root, const char *path, int fd) {
    char leaf[256];
    struct stat made, now;
    int dir;
    if (fstat(fd, &made) || job_enter(root, path, &dir, leaf)) return;
    if (!fstatat(dir, leaf, &now, AT_SYMLINK_NOFOLLOW) && now.st_dev == made.st_dev && now.st_ino == made.st_ino)
        unlinkat(dir, leaf, 0);
    close(dir);
}
#endif
