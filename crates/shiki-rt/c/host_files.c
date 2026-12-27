#ifdef SHIKI_USER_HOST
// File operations below the roots of the policy. On POSIX every component is
// opened relative to its parent's descriptor and none of them may be a
// symbolic link, so no rename can move a path out of its root.

// Join the components of a relative path, dropping "." and repeated "/".
static char *normal_path(const char *path) {
    char *out = malloc(strlen(path)+1), *end = out;
    if (!out) return NULL;
    while (*path) {
        size_t n = strcspn(path, "/");
        if (n && !(n == 1 && *path == '.')) {
            if (end != out) *end++ = '/';
            memcpy(end, path, n);
            end += n;
        }
        path += n + (path[n] == '/');
    }
    *end = 0;
    return out;
}

#ifndef _WIN32
#include <dirent.h>
static int roots[ROOTS] = {-1, -1, -1};

static int host_granted(int root) { return roots[root] >= 0; }
static int open_root(int root, const char *path) {
    roots[root] = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    return roots[root] >= 0;
}

typedef struct {
    int root, dir;
    char *leaf;      // "." for the root itself
    int directory;   // the path ends in "/" or "/."
    int dot;         // its last component is "."
    const char *shown;
} Place;

static int is_link(int dir, const char *name) {
    struct stat st;
    return !fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW) && S_ISLNK(st.st_mode);
}
static const char *place_error(const Place *p) { return host_os(errno, p->shown); }
static void place_close(Place *p) {
    if (p->dir != p->root) close(p->dir);
}

// Walk to the parent of the last component. `path` is modified.
static const char *place_open(int root, char *path, const char *shown, Place *p) {
    static char here[] = ".";
    *p = (Place){.root = root, .dir = root, .leaf = here, .shown = shown};
    for (char *at = path; *at;) {
        size_t n = strcspn(at, "/");
        char *next = at+n;
        p->directory = *next == '/';
        if (*next) *next++ = 0;
        if (!n || !strcmp(at, ".")) {
            p->directory = 1;
            p->dot |= n != 0;
            at = next;
            continue;
        }
        p->dot = 0;
        if (strcmp(p->leaf, ".")) {
            int dir = openat(p->dir, p->leaf, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
            if (dir < 0) {
                int code = errno;
                if (is_link(p->dir, p->leaf)) code = ELOOP;
                place_close(p);
                return host_os(code, shown);
            }
            place_close(p);
            p->dir = dir;
        }
        p->leaf = at;
        at = next;
    }
    return NULL;
}
static const char *place_stat(const Place *p, struct stat *st) {
    if (fstatat(p->dir, p->leaf, st, AT_SYMLINK_NOFOLLOW)) return place_error(p);
    if (p->directory && !S_ISDIR(st->st_mode)) {
        errno = S_ISLNK(st->st_mode) ? ELOOP : ENOTDIR;
        return place_error(p);
    }
    return NULL;
}

// "name/." is an entry of an existing directory. It cannot be created, moved
// or removed, unlike "name" and "name/". An existing one fails with `code`.
static const char *place_named(const Place *p, int code) {
    struct stat st;
    if (!p->dot) return NULL;
    const char *error = place_stat(p, &st);
    if (error) return error;
    errno = code;
    return place_error(p);
}

// Check the kind before opening, because opening a device can act on it, and
// again on the descriptor.
static const char *place_regular(const Place *p, int flags, int *fd, struct stat *st) {
    const char *error = place_stat(p, st);
    if (error) return error;
    if (!S_ISREG(st->st_mode)) return "expected a regular file";
    *fd = openat(p->dir, p->leaf, flags | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    if (*fd < 0) return place_error(p);
    if (fstat(*fd, st)) error = place_error(p);
    else if (!S_ISREG(st->st_mode)) error = "expected a regular file";
    if (error) { close(*fd); *fd = -1; }
    return error;
}
static const char *place_create(const Place *p, int *fd) {
    const char *error = place_named(p, EEXIST);
    if (error) return error;
    if (p->directory) { errno = EISDIR; return place_error(p); }
    *fd = openat(p->dir, p->leaf, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0666);
    return *fd < 0 ? place_error(p) : NULL;
}
static const char *place_write(const Place *p, int fd, const unsigned char *data, size_t n) {
    int code = host_write_fd(fd, data, n);
    if (close(fd) && !code) code = errno;
    return code ? host_os(code, p->shown) : NULL;
}

static const char *files_open(char *path, const char *shown, int *fd) {
    Place p;
    struct stat st;
    const char *error = place_open(roots[READ_ROOT], path, shown, &p);
    if (error) return error;
    error = place_regular(&p, O_RDONLY, fd, &st);
    place_close(&p);
    return error;
}
static const char *files_exists(char *path, const char *shown, int *found) {
    Place p;
    struct stat st;
    const char *error = place_open(roots[READ_ROOT], path, shown, &p);
    if (error) return errno == ENOENT ? NULL : error;
    error = place_stat(&p, &st);
    if (error && errno == ENOENT) error = NULL;
    else *found = !error;
    place_close(&p);
    return error;
}

static int compare_names(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}
static const char *files_list(Frame *f, const Place *p, Slot *v) {
    enum { ENTRIES = 16384 };
    int fd = openat(p->dir, p->leaf, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) {
        if (is_link(p->dir, p->leaf)) errno = ELOOP;
        return place_error(p);
    }
    DIR *dir = fdopendir(fd);
    char **names = malloc(ENTRIES * sizeof *names);
    size_t n = 0;
    const char *error = NULL;
    if (!dir) { error = place_error(p); close(fd); }
    else if (!names) error = "allocation failed";
    while (!error) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { if (errno) error = place_error(p); break; }
        const char *name = entry->d_name;
        if (!strcmp(name, ".") || !strcmp(name, "..")) continue;
        size_t len = strlen(name);
        if (n == ENTRIES) error = "directory exceeds 16384 entries";
        else if (!host_utf8((const unsigned char *)name, len)) error = "file name is not UTF-8";
        else if (!(names[n] = malloc(len+1))) error = "allocation failed";
        else memcpy(names[n++], name, len+1);
    }
    if (dir) closedir(dir);
    if (!error) {
        if (n) qsort(names, n, sizeof *names, compare_names);
        Header *h = allocate(f, n, sizeof(Slot));
        if (!h) error = "allocation failed";
        else {
            h->depth = 1;
            h->len = n;
            *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
            for (size_t i = 0; i < n && !error; ++i)
                if (!host_bytes(f, &h->fields[i], TEXT, names[i], strlen(names[i])))
                    error = "allocation failed";
        }
    }
    while (n) free(names[--n]);
    free(names);
    return error;
}

static const char *files_metadata(Frame *f, const Place *p, Slot *v) {
    // Physical field order, with the names in display order.
    static const char type[] = "FileMetadata\0000\0kind\0002\0modified_ms\0001\0size\0";
    struct stat st;
    const char *error = place_stat(p, &st);
    if (error) return error;
#ifdef __APPLE__
    struct timespec t = st.st_mtimespec;
#else
    struct timespec t = st.st_mtim;
#endif
    int64_t ms = (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
    if (t.tv_sec < 0 && t.tv_nsec % 1000000) ++ms; // toward the epoch
    const char *kind = S_ISREG(st.st_mode) ? "file" : S_ISDIR(st.st_mode) ? "directory"
        : S_ISLNK(st.st_mode) ? "symlink" : "other";
    Slot fields[3] = {{0}, {.kind = INTEGER, .word = (int64_t)st.st_size},
                      {.kind = INTEGER, .word = ms}};
    if (!host_bytes(f, &fields[0], TEXT, kind, strlen(kind))) return "allocation failed";
    return host_record(f, type, fields, 3, v);
}

static const char *files_append(const Place *p, Slot data) {
    int fd = -1;
    struct stat st;
    const char *error = place_regular(p, O_WRONLY | O_APPEND, &fd, &st);
    if (error) return error;
    error = host_text_size((uint64_t)st.st_size + data.u.len, grants.limit);
    if (error) { close(fd); return error; }
    return place_write(p, fd, data.ptr, data.u.len);
}

// Write a sibling file and rename it over the target, so a failure leaves the
// original untouched.
static const char *files_replace(const Place *p, const char *name, const unsigned char *data, size_t n) {
    static U serial;
    struct stat st;
    int missing = 0, fd = -1;
    const char *error = place_stat(p, &st);
    if (error) {
        if (errno != ENOENT) return error;
        // Creating needs both grants on the same root.
        if (!grants.unified || !host_granted(CREATE_ROOT)) return host_error("permission denied: %s", name);
        if (p->directory) return error;
        missing = 1;
    } else if (!S_ISREG(st.st_mode)) return "expected a regular file";
    size_t cap = strlen(p->leaf) + 64;
    char *temporary = malloc(cap);
    if (!temporary) return "allocation failed";
    for (int attempt = 0; fd < 0 && attempt <= 16; ++attempt) {
        host_lock();
        U number = serial++;
        host_unlock();
        snprintf(temporary, cap, ".%s.%ld-%u.shiki-tmp", p->leaf, (long)getpid(), number);
        fd = openat(p->dir, temporary, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0666);
        if (fd < 0 && errno != EEXIST) break;
    }
    int code = fd < 0 ? errno : 0;
    if (fd >= 0) {
        // Only the file created above is removed on failure.
        if (!missing && fchmod(fd, st.st_mode & 07777)) code = errno;
        if (!code) code = host_write_fd(fd, data, n);
        if (!code && fsync(fd)) code = errno;
        if (close(fd) && !code) code = errno;
        if (!code && renameat(p->dir, temporary, p->dir, p->leaf)) code = errno;
        if (code) unlinkat(p->dir, temporary, 0);
    }
    free(temporary);
    return code ? host_os(code, p->shown) : NULL;
}

static const char *files_rename(const Place *from, Slot target) {
    char *path;
    Place to;
    const char *error = host_path(target, &path);
    if (error) return error;
    error = place_open(roots[MODIFY_ROOT], path, from->shown, &to);
    if (!error) {
        struct stat st;
        if (!strcmp(to.leaf, ".")) error = "cannot modify the granted root";
        else if ((error = place_named(from, EBUSY)) || (error = place_named(&to, EBUSY))) {}
        else if (to.directory && !fstatat(from->dir, from->leaf, &st, AT_SYMLINK_NOFOLLOW)
                 && !S_ISDIR(st.st_mode)) { errno = ENOTDIR; error = place_error(from); }
        else if (renameat(from->dir, from->leaf, to.dir, to.leaf)) error = place_error(from);
        place_close(&to);
    }
    free(path);
    return error;
}

// Fs.* on one path. The caller has checked the grant and parsed the path.
static const char *files_call(Frame *f, const char *name, int root, char *path,
                              const char *shown, Slot arg, Slot *v) {
    Place p;
    struct stat st;
    int fd = -1;
    const unsigned char *data = NULL;
    size_t n = 0;
    unsigned char *owned = NULL;
    const char *error = place_open(roots[root], path, shown, &p);
    if (error) return error;
    int at_root = !strcmp(p.leaf, ".");
    if (!strcmp(name, "Fs.list")) error = files_list(f, &p, v);
    else if (!strcmp(name, "Fs.metadata")) error = files_metadata(f, &p, v);
    else if (!strcmp(name, "Fs.create_dir")) {
        error = place_named(&p, EEXIST);
        if (!error && mkdirat(p.dir, p.leaf, 0777)) error = place_error(&p);
    } else if (!strcmp(name, "Fs.create_writer")) {
        error = place_create(&p, &fd);
        if (!error) error = host_open(f, FILE_WRITER, fd, v, NULL);
    } else if (!strncmp(name, "Fs.write_", 9)) {
        error = host_data(arg, &data, &n, &owned);
        if (!error && !strcmp(name, "Fs.write_text")) error = host_text_size(n, grants.limit);
        else if (!error && n > grants.limit) error = "byte limit exceeded";
        if (!error) error = place_create(&p, &fd);
        if (!error) error = place_write(&p, fd, data, n);
    } else if (at_root) error = "cannot modify the granted root";
    else if (!strcmp(name, "Fs.append_writer")) {
        error = place_regular(&p, O_WRONLY | O_APPEND, &fd, &st);
        Resource *r;
        if (!error && !(error = host_open(f, FILE_WRITER, fd, v, &r))) r->append = 1;
    } else if (!(error = place_stat(&p, &st))) {
        if (!S_ISREG(st.st_mode) && !S_ISDIR(st.st_mode)) error = "expected a regular file or directory";
        else if (!strcmp(name, "Fs.rename")) error = files_rename(&p, arg);
        else if (!strcmp(name, "Fs.append_text")) error = files_append(&p, arg);
        else if ((error = place_named(&p, EINVAL))) {}
        else if (unlinkat(p.dir, p.leaf, S_ISDIR(st.st_mode) ? AT_REMOVEDIR : 0)) error = place_error(&p);
    }
    free(owned);
    place_close(&p);
    return error;
}

// Fs.write_at. The offset is one of the file's own positions, so a write may
// run past the end but never leaves a gap, and only growth meets the limit.
static const char *files_patch(char *path, const char *shown, int64_t offset, Slot arg) {
    const unsigned char *data;
    size_t n;
    unsigned char *owned;
    int fd = -1;
    struct stat st;
    Place p;
    const char *error = host_data(arg, &data, &n, &owned);
    if (error) return error;
    if (n > grants.limit) error = "byte limit exceeded";
    else if (!(error = place_open(roots[MODIFY_ROOT], path, shown, &p))) {
        uint64_t at = 0, size;
        if (!strcmp(p.leaf, ".")) error = "cannot modify the granted root";
        else if (!(error = place_regular(&p, O_WRONLY, &fd, &st))) {
            size = (uint64_t)st.st_size;
            error = host_position(0, offset, size, &at);
            if (!error && at+n > size && at+n > grants.limit)
                error = host_error("file would exceed %zu bytes", (size_t)grants.limit);
            for (size_t done = 0; !error && done < n;) {
                ssize_t put = pwrite(fd, data+done, n-done, (off_t)(at+done));
                if (put > 0) done += (size_t)put;
                else if (!put || errno != EINTR) error = host_os(put ? errno : EIO, shown);
            }
            if (close(fd) && !error) error = host_os(errno, shown);
        }
        place_close(&p);
    }
    free(owned);
    return error;
}

static const char *files_replacement(const char *name, char *path, const char *shown, Slot arg) {
    const unsigned char *data;
    size_t n, len = strlen(path);
    unsigned char *owned;
    int text = !strcmp(name, "Fs.replace_text");
    size_t limit = text ? grants.limit : chunk_limit();
    Place p;
    const char *error = host_data(arg, &data, &n, &owned);
    if (error) return error;
    if (!host_granted(MODIFY_ROOT)) error = host_error("permission denied: %s", name);
    else if (path[len-1] == '/') error = host_error("is a directory: %s", shown);
    else if (!(error = place_open(roots[MODIFY_ROOT], path, shown, &p))) {
        if (!strcmp(p.leaf, ".")) error = "cannot modify the granted root";
        else if (n > limit) error = text ? host_text_size(n, limit) : "byte limit exceeded";
        else error = files_replace(&p, name, data, n);
        place_close(&p);
    }
    free(owned);
    return error;
}

// Temporary entries (ADR 0081): deterministic names, created exclusively.
// Those the program leaves behind are removed when it ends, newest first,
// also after a trap or Cli.exit.
enum { TEMP_ENTRIES = 4096, TEMP_ATTEMPTS = 1024 };
static struct { char **paths; size_t n; uint64_t serial; } temporaries;

// Remove without following links. A missing entry counts as removed.
static int remove_tree(int dir, const char *name) {
    struct stat st;
    if (fstatat(dir, name, &st, AT_SYMLINK_NOFOLLOW)) return errno == ENOENT ? 0 : errno;
    if (!S_ISDIR(st.st_mode)) return unlinkat(dir, name, 0) && errno != ENOENT ? errno : 0;
    int fd = openat(dir, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC), code = 0;
    if (fd < 0) return errno;
    DIR *entries = fdopendir(fd);
    if (!entries) { code = errno; close(fd); return code; }
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(entries);
        if (!entry) { code = errno; break; }
        if (!strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..")) continue;
        if ((code = remove_tree(fd, entry->d_name))) break;
    }
    closedir(entries);
    return code ? code : unlinkat(dir, name, AT_REMOVEDIR) && errno != ENOENT ? errno : 0;
}
static const char *temp_remove(size_t i) {
    Place p;
    char *path = host_copy(temporaries.paths[i], strlen(temporaries.paths[i]));
    if (!path) return "allocation failed";
    const char *error = place_open(roots[MODIFY_ROOT], path, NULL, &p);
    if (!error) {
        int code = remove_tree(p.dir, p.leaf);
        if (code) error = host_os(code, NULL);
        place_close(&p);
    }
    free(path);
    return error;
}

static const char *temp_name(Slot part, const char *what, size_t limit) {
    const unsigned char *p = part.ptr;
    int valid = part.u.len <= limit;
    for (size_t i = 0; valid && i < part.u.len; ++i)
        valid = p[i] >= 32 && p[i] != 127 && !strchr("/\\:", p[i]) &&
                !(p[i] == 0xc2 && i+1 < part.u.len && p[i+1] < 160);
    return valid ? NULL : host_error(
        "temporary %s must be at most %zu bytes without '/', '\\', ':' or control characters", what, limit);
}

// Create the policy's area with private permissions and open it.
static const char *temp_area(char *area, int *out) {
    int dir = roots[CREATE_ROOT];
    for (char *at = area; *at;) {
        size_t n = strcspn(at, "/");
        char *next = at+n;
        if (*next) *next++ = 0;
        int code = mkdirat(dir, at, 0700) ? errno : 0;
        int child = code && code != EEXIST ? -1
            : openat(dir, at, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (child < 0 && (!code || code == EEXIST)) code = errno == ENOTDIR ? EEXIST : errno;
        if (dir != roots[CREATE_ROOT]) close(dir);
        if (child < 0) return host_os(code, NULL);
        dir = child;
        at = next;
    }
    *out = dir;
    return NULL;
}

static const char *temp_create(Frame *f, int directory, const char *area, Slot prefix, Slot suffix, Slot *v) {
    char *copy = host_copy(area, strlen(area)), *path = NULL;
    int dir = roots[CREATE_ROOT];
    const char *error = copy ? temp_area(copy, &dir) : "allocation failed";
    size_t start = strlen(area), cap = start + prefix.u.len + suffix.u.len + 32;
    if (!error && !(path = malloc(cap))) error = "allocation failed";
    int made = 0;
    if (!error) {
        memcpy(path, area, start);
        if (start) path[start++] = '/';
        memcpy(path+start, prefix.ptr, prefix.u.len);
    }
    for (int i = 0; !error && !made && i < TEMP_ATTEMPTS; ++i) {
        size_t n = start + prefix.u.len;
        n += (size_t)snprintf(path+n, cap-n, "%" PRIu64, ++temporaries.serial);
        if (suffix.u.len) memcpy(path+n, suffix.ptr, suffix.u.len);
        path[n+suffix.u.len] = 0;
        int fd = directory ? mkdirat(dir, path+start, 0700)
            : openat(dir, path+start, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
        if (fd >= 0) { made = 1; if (!directory) close(fd); }
        else if (errno != EEXIST) error = host_os(errno, NULL);
    }
    if (!error && !made) error = "no free temporary name after 1024 attempts";
    if (made) {
        temporaries.paths[temporaries.n++] = path; // the slot was reserved
        if (!host_bytes(f, v, TEXT, path, strlen(path))) error = "allocation failed";
    } else free(path);
    if (dir != roots[CREATE_ROOT]) close(dir);
    free(copy);
    return error;
}

static const char *files_temporary(Frame *f, const char *name, Slot a, Slot b, Slot *v) {
    int removing = !strcmp(name, "Fs.remove_temp"), directory = !strcmp(name, "Fs.create_temp_dir");
    if (!grants.temp || !host_granted(MODIFY_ROOT) || (!removing && !host_granted(CREATE_ROOT)))
        return host_error("permission denied: %s", name);
    if (removing) {
        char *path;
        const char *error = host_path(a, &path);
        if (error) return error;
        char *wanted = normal_path(path);
        free(path);
        if (!wanted) return "allocation failed";
        size_t i = 0;
        while (i < temporaries.n && strcmp(temporaries.paths[i], wanted)) ++i;
        free(wanted);
        if (i == temporaries.n) return "expected a path returned by Fs.create_temp_dir or Fs.create_temp_file";
        if ((error = temp_remove(i))) return error;
        free(temporaries.paths[i]);
        --temporaries.n;
        memmove(temporaries.paths+i, temporaries.paths+i+1, (temporaries.n-i) * sizeof(char *));
        return NULL;
    }
    if (directory) b = (Slot){.kind = TEXT, .ptr = ""};
    const char *error = temp_name(a, "prefix", 64);
    if (!error) error = temp_name(b, "suffix", 32);
    if (error) return error;
    if (temporaries.n == TEMP_ENTRIES) return "too many temporary entries (4096)";
    if (!temporaries.paths && !(temporaries.paths = malloc(TEMP_ENTRIES * sizeof(char *))))
        return "allocation failed";
    char *area = normal_path(grants.temp);
    if (!area) return "allocation failed";
    error = temp_create(f, directory, area, a, b, v);
    free(area);
    return error;
}

static void files_finish(void) {
    while (temporaries.n) {
        temp_remove(temporaries.n-1);
        free(temporaries.paths[--temporaries.n]);
    }
    free(temporaries.paths);
    memset(&temporaries, 0, sizeof temporaries);
    for (int i = 0; i < ROOTS; ++i) {
        if (roots[i] >= 0) close(roots[i]);
        roots[i] = -1;
    }
}
#else
// Windows programs read files only. Verify the final handle, including any
// intermediate junction resolution, against the canonical root before handing
// it to the CRT.
static HANDLE read_root = INVALID_HANDLE_VALUE;
static wchar_t root_name[32768];

static int host_granted(int root) {
    return root == READ_ROOT && read_root != INVALID_HANDLE_VALUE;
}
static int open_root(int root, const char *path) {
    wchar_t name[32768];
    if (root != READ_ROOT) return 1;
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
static void files_finish(void) {
    if (read_root != INVALID_HANDLE_VALUE) CloseHandle(read_root);
    read_root = INVALID_HANDLE_VALUE;
}
static const char *open_guest(char *path, const char *shown, int exists, int *fd, int *found) {
    wchar_t name[32768], final[32768];
    size_t prefix = wcslen(root_name);
    size_t len = strlen(path);
    int directory = path[len-1] == '/' || (path[len-1] == '.' && (len == 1 || path[len-2] == '/'));
    // The canonical root starts with "\\?\", which turns off "." and "//".
    char *plain = normal_path(path);
    if (!plain) return "allocation failed";
    memcpy(name, root_name, prefix*sizeof(wchar_t));
    int converted = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, plain, -1, name+prefix, (int)(32768-prefix));
    free(plain);
    if (!converted) return "invalid file name";
    for (wchar_t *p = name+prefix; *p; ++p) if (*p == L'/') *p = L'\\';
    HANDLE h = CreateFileW(name, exists ? FILE_READ_ATTRIBUTES : GENERIC_READ,
                           FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING,
                           FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        DWORD e = GetLastError();
        int missing = e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND;
        if (exists && missing) return NULL;
        return host_error(missing ? "file not found: %s" : "permission denied: %s", shown);
    }
    DWORD n = GetFinalPathNameByHandleW(h, final, 32768, 0);
    BY_HANDLE_FILE_INFORMATION info;
    // The root itself has no final backslash, unless it is a whole drive.
    size_t inside = n == prefix-1 ? n : prefix;
    if (!n || n >= 32768 || wcsncmp(root_name, final, inside) ||
        !GetFileInformationByHandle(h, &info) || GetFileType(h) != FILE_TYPE_DISK ||
        (!exists && (info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)))) {
        CloseHandle(h);
        return "expected a regular file";
    }
    if (directory && !(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) {
        CloseHandle(h);
        return host_error("not a directory: %s", shown);
    }
    *found = 1;
    if (exists) { CloseHandle(h); return NULL; }
    *fd = _open_osfhandle((intptr_t)h, _O_BINARY | _O_RDONLY);
    if (*fd < 0) { CloseHandle(h); return host_error("permission denied: %s", shown); }
    return NULL;
}
static const char *files_open(char *path, const char *shown, int *fd) {
    int found = 0;
    return open_guest(path, shown, 0, fd, &found);
}
static const char *files_exists(char *path, const char *shown, int *found) {
    return open_guest(path, shown, 1, NULL, found);
}
#endif

#ifndef _WIN32
// Strict POSIX modes can hide realpath. Fortified glibc already defines
// an inline wrapper with compiler-specific attributes.
#if !defined(__GLIBC__) || !__USE_FORTIFY_LEVEL || !defined(__fortify_function)
char *realpath(const char *restrict, char *restrict);
#endif
// Open the directories of `starts`. One that is missing makes the policy
// invalid, like a missing file root.
static int policy_scopes(const char *policy) {
    const char *slash = strrchr(policy, '/');
    size_t base = slash ? (size_t)(slash-policy) + 1 : 0;
    for (HostScope *s = grants.scopes; s; s = s->next) {
        size_t n = *s->path == '/' ? 0 : base;
        char *joined = malloc(n + strlen(s->path) + 2);
        if (!joined) return 0;
        memcpy(joined, policy, n);
        strcpy(joined+n, *s->path ? s->path : ".");
        s->full = realpath(joined, NULL);
        free(joined);
        if (!s->full || !host_utf8((unsigned char *)s->full, strlen(s->full))) return 0;
        s->fd = open(s->full, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
        if (s->fd < 0) return 0;
    }
    return 1;
}
#endif

static int policy_root(const char *policy, int root) {
    const char *path = grants.root[root], *slash = strrchr(policy, '/');
#ifdef _WIN32
    const char *back = strrchr(policy, '\\');
    if (back && (!slash || back > slash)) slash = back;
    if (*path == '\\' || (*path && path[1] == ':')) return open_root(root, path);
#endif
    if (!slash || *path == '/') return open_root(root, path);
    size_t n = (size_t)(slash-policy) + 1;
    char *joined = malloc(n + strlen(path) + 1);
    if (!joined) return 0;
    memcpy(joined, policy, n);
    strcpy(joined+n, path);
    int ok = open_root(root, joined);
    free(joined);
    return ok;
}

static const char *read_all(Context *ctx, Frame *f, int fd, const char *shown, int text, Slot *out) {
    size_t limit = text ? grants.limit : chunk_limit();
    size_t n = 0, cap = limit < HOST_CHUNK ? limit+1 : HOST_CHUNK;
    Header *h = allocate(f, cap, 1);
    if (!h) return "allocation failed";
    *out = (Slot){.kind = text ? TEXT : BYTE_ARRAY, .owner = h};
    while (n <= limit) {
        if (host_poll(ctx)) return "cancelled";
        if (n == cap) {
            cap = cap*2 < limit+1 ? cap*2 : limit+1;
            Slot *larger = realloc(h->fields, cap);
            if (!larger) return "allocation failed";
            h->fields = larger;
            buffer(h)->capacity = cap;
        }
        int64_t got = host_read_fd(fd, (unsigned char *)h->fields + n, cap-n < HOST_CHUNK ? cap-n : HOST_CHUNK);
        if (got < 0) return host_os(errno, shown);
        if (!got) break;
        n += (size_t)got;
    }
    if (text && !host_utf8((unsigned char *)h->fields, n))
        return host_error("%s: stream did not contain valid UTF-8", shown);
    if (n > limit) return text ? host_text_size(n, limit) : "byte limit exceeded";
    buffer(h)->text_len = n;
    out->ptr = h->fields;
    out->u.len = n;
    return NULL;
}

// Char arguments of Fs.csv, checked before any record is read.
static const char *csv_dialect(Slot delimiter, Slot quote) {
    int64_t d = delimiter.word, q = quote.word;
    if (d == '\r' || d == '\n' || !d || d == 0xfeff) return "invalid CSV delimiter";
    if (q <= 32 || q >= 127 || (q >= '0' && q <= '9') || (q >= 'A' && q <= 'Z') || (q >= 'a' && q <= 'z'))
        return "CSV quote must be ASCII punctuation";
    return q == d ? "CSV quote must differ from the delimiter" : NULL;
}

// Every Fs operation that takes a path, after its grant was checked.
static const char *host_file(Context *ctx, Frame *f, const char *name, int root, const Slot *args, Slot *v) {
    char *path, *shown;
    int fd = -1;
    const char *error = host_path(args[0], &path);
    if (error) return error;
    if (!(shown = host_copy(path, strlen(path)))) { free(path); return "allocation failed"; }
    if (!strcmp(name, "Fs.exists")) {
        int found = 0;
        error = files_exists(path, shown, &found);
        *v = (Slot){.kind = BOOLEAN, .word = found};
    } else if (!strncmp(name, "Fs.read_", 8)) {
        error = files_open(path, shown, &fd);
        if (!error) {
            error = read_all(ctx, f, fd, shown, !strcmp(name, "Fs.read_text"), v);
            host_close_fd(fd);
        }
    } else if (!strcmp(name, "Fs.open_reader") || !strcmp(name, "Fs.lines") || !strcmp(name, "Fs.csv")) {
        int kind = name[3] == 'o' ? FILE_READER : name[3] == 'l' ? FILE_LINES : CSV_RECORDS;
        Resource *r;
        error = files_open(path, shown, &fd);
        if (!error && kind == CSV_RECORDS && (error = csv_dialect(args[1], args[2]))) host_close_fd(fd);
        if (!error && !(error = host_open(f, kind, fd, v, &r)) && kind == CSV_RECORDS) {
            r->delimiter = (U)args[1].word;
            r->quote = (unsigned char)args[2].word;
        }
    }
#ifndef _WIN32
    else if (!strncmp(name, "Fs.replace_", 11)) error = files_replacement(name, path, shown, args[1]);
    else if (!strcmp(name, "Fs.write_at")) error = files_patch(path, shown, args[1].word, args[2]);
    else error = files_call(f, name, root, path, shown, args[1], v);
#else
    (void)root;
#endif
    free(shown);
    free(path);
    return error;
}
#endif
