#if defined(SHIKI_USER_HOST) && defined(_WIN32)
// ADR 0450. Only policy roots use ambient paths. All guest names passed
// to NT are single, counted components relative to a live directory.
#define BOOLEAN WinBoolean
#define VARIANT WinVariant
#include <winternl.h>
#undef VARIANT
#undef BOOLEAN
#ifdef _MSC_VER
#pragma comment(lib, "ntdll.lib")
#endif
NTSYSAPI NTSTATUS NTAPI NtSetInformationFile(HANDLE, PIO_STATUS_BLOCK, PVOID, ULONG,
                                             FILE_INFORMATION_CLASS);
typedef struct {
    ULONG flags;
    HANDLE parent;
    ULONG bytes;
    WCHAR name[256];
} WinRename;
typedef char WinRenameOffset[offsetof(WinRename, name) == offsetof(FILE_RENAME_INFO, FileName) ? 1 : -1];

enum { WIN_RW = FILE_SHARE_READ | FILE_SHARE_WRITE, WIN_ALL = WIN_RW | FILE_SHARE_DELETE };
#define WIN_MISSING(s) ((ULONG)(s) == 0xc0000034u || (ULONG)(s) == 0xc000003au)
#define WIN_COLLISION ((NTSTATUS)0xc0000035u)
#define WIN_DENIED ((NTSTATUS)0xc0000022u)
#define WIN_SHARING ((NTSTATUS)0xc0000043u)
#define WIN_INVALID ((NTSTATUS)0xc0000033u)
#define WIN_NOT_DIR ((NTSTATUS)0xc0000103u)
static const char win_path_error[] = "expected a relative path inside the granted directory";
static const char *win_os(NTSTATUS s, const char *shown) {
    int code;
    if (!s) return NULL;
    switch ((ULONG)s) {
    case 0xc0000033u: return win_path_error;
    case 0xc0000034u: case 0xc000003au: code = ENOENT; break;
    case 0xc0000035u: code = EEXIST; break;
    case 0xc00000bau: code = EISDIR; break; // DOS translation loses this distinction
    case 0xc0000103u: code = ENOTDIR; break;
    case 0xc0000101u: code = ENOTEMPTY; break;
    case 0xc0000280u: case 0xc000050bu: // converted parent or reparse
    case 0xc0000043u: case 0xc0000056u: case 0xc0000121u:
    case 0xc00000d4u: case 0xc0000022u: code = EACCES; break;
    default:
        return host_error("%s (os error %lu)", shown ? shown : "file operation failed",
                          RtlNtStatusToDosError(s));
    }
    return shown ? host_os(code, shown) : "permission denied";
}

static HANDLE win_roots[ROOTS];
static int win_refs;
static char *normal_path(const char *);
static int host_granted(int root) { return win_roots[root] != NULL; }
static int win_name(const WCHAR *s, size_t n) {
    if (!n || n > 255 || s[n-1] == L'.' || s[n-1] == L' ') return 0;
    size_t stem = n;
    for (size_t i = 0; i < n; ++i) {
        if (s[i] < 32 || wcschr(L"<>:\"/\\|?*", s[i])) return 0;
        if (s[i] == L'.' && stem == n) stem = i;
    }
    while (stem && s[stem-1] == L' ') --stem;
    static const WCHAR *const devices[] = {L"CON", L"NUL", L"AUX", L"PRN", L"CONIN$", L"CONOUT$"};
    for (size_t i = 0; i < sizeof devices / sizeof *devices; ++i)
        if (stem && CompareStringOrdinal(s, (int)stem, devices[i], -1, TRUE) == CSTR_EQUAL) return 0;
    return !(stem == 4 && wcschr(L"123456789\xb9\xb2\xb3", s[3]) &&
        (CompareStringOrdinal(s, 3, L"COM", 3, TRUE) == CSTR_EQUAL ||
         CompareStringOrdinal(s, 3, L"LPT", 3, TRUE) == CSTR_EQUAL));
}
static WCHAR *win_path(const char *path) {
    if (!relative_path(path)) return NULL;
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    WCHAR *w = n > 0 ? malloc((size_t)n * sizeof *w) : NULL;
    if (!w || !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, w, n)) {
        free(w); return NULL;
    }
    for (WCHAR *p = w; *p;) {
        size_t len = wcscspn(p, L"/");
        if (len && !(len == 1 && *p == L'.') && !win_name(p, len)) { free(w); return NULL; }
        p += len + (p[len] != 0);
    }
    return w;
}
typedef struct {
    FILE_ATTRIBUTE_TAG_INFO attr;
    FILE_STANDARD_INFO info;
    FILE_ID_INFO id;
} WinInfo;
static int win_query_info(HANDLE h, WinInfo *a) {
    return GetFileType(h) == FILE_TYPE_DISK &&
        GetFileInformationByHandleEx(h, FileAttributeTagInfo, &a->attr, sizeof a->attr) &&
        GetFileInformationByHandleEx(h, FileStandardInfo, &a->info, sizeof a->info) &&
        GetFileInformationByHandleEx(h, FileIdInfo, &a->id, sizeof a->id);
}
static int win_info(HANDLE h, WinInfo *a) {
    return win_query_info(h, a) && !a->info.DeletePending;
}
static int win_link(const WinInfo *a) { return !!(a->attr.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT); }
static int win_same(const FILE_ID_INFO *a, const FILE_ID_INFO *b) {
    return a->VolumeSerialNumber == b->VolumeSerialNumber && !memcmp(&a->FileId, &b->FileId, sizeof a->FileId);
}

static int open_root(int root, const char *path) {
    if (grants.unified) {
        for (int i = 0; i < root; ++i)
            if (win_roots[i]) { win_roots[root] = win_roots[i]; return 1; }
    }
    if (grants.temp) {
        WCHAR *area = win_path(grants.temp);
        if (!area) return 0;
        free(area);
    }
    WCHAR wide[32768], volume[64], final[32768];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, 32768) ||
        wide[0] == L'\\' || wide[0] == L'/' ||
        (wide[0] && wide[1] == L':' && wide[2] != L'\\' && wide[2] != L'/')) return 0;
    HANDLE h = CreateFileW(wide, FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                           WIN_RW, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    WinInfo a;
    DWORD len = GetFinalPathNameByHandleW(h, final, 32768, VOLUME_NAME_GUID);
    int local = len && len < 32768 && !wcsncmp(final, L"\\\\?\\Volume{", 11) &&
        GetVolumeInformationByHandleW(h, NULL, 0, NULL, NULL, NULL, volume, 64);
    int mutate = root != READ_ROOT || (grants.unified && (grants.root[CREATE_ROOT] ||
                 grants.root[MODIFY_ROOT] || grants.temp));
    if (!local || (_wcsicmp(volume, L"NTFS") && (mutate || _wcsicmp(volume, L"ReFS"))) ||
        !win_info(h, &a) || win_link(&a) || !a.info.Directory) {
        fputs(mutate ? "Windows file mutation requires local NTFS\n" :
                       "Windows read root lacks safe handle support\n", stderr);
        CloseHandle(h);
        return 0;
    }
    if (root == READ_ROOT) win_refs = !_wcsicmp(volume, L"ReFS");
    win_roots[root] = h;
    return 1;
}
static int win_inside(HANDLE h) {
    WCHAR base[32768], dest[32768];
    DWORD n = GetFinalPathNameByHandleW(win_roots[READ_ROOT], base, 32768, VOLUME_NAME_GUID);
    DWORD m = GetFinalPathNameByHandleW(h, dest, 32768, VOLUME_NAME_GUID);
    return n && n < 32768 && m >= n && m < 32768 && !wcsncmp(base, dest, n) &&
        (n == m || base[n-1] == L'\\' || dest[n] == L'\\');
}

// The only empty name here reopens the already checked root for listing.
static NTSTATUS win_open(HANDLE parent, const WCHAR *leaf, ACCESS_MASK access, ULONG share,
                         ULONG disp, ULONG type, PSECURITY_DESCRIPTOR sd, HANDLE *out) {
    if (!parent || (*leaf ? !win_name(leaf, wcslen(leaf)) : disp != FILE_OPEN)) return WIN_INVALID;
    USHORT bytes = (USHORT)(wcslen(leaf) * sizeof(WCHAR));
    UNICODE_STRING name = {bytes, bytes, (PWSTR)leaf};
    OBJECT_ATTRIBUTES oa = {sizeof oa, parent, &name, OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE, sd, NULL};
    IO_STATUS_BLOCK io = {0};
    HANDLE h = NULL;
    NTSTATUS s = NtCreateFile(&h, access | FILE_READ_ATTRIBUTES | SYNCHRONIZE, &oa, &io,
        NULL, 0, share, disp, type | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT, NULL, 0);
    if (s) return s;
    if (io.Information != (disp == FILE_CREATE ? FILE_CREATED : FILE_OPENED)) {
        CloseHandle(h); return WIN_DENIED;
    }
    *out = h;
    return 0;
}
typedef struct {
    HANDLE root, parent;
    HANDLE *chain;
    size_t depth;
    WCHAR *path, *leaf;
    int directory, dot, read;
} WinPlace;
static void win_close(WinPlace *p) {
    while (p->depth) CloseHandle(p->chain[--p->depth]);
    free(p->chain);
    free(p->path);
}
static NTSTATUS win_existing(HANDLE parent, const WCHAR *leaf, ACCESS_MASK access, ULONG share,
                             ULONG type, int links, HANDLE *out, WinInfo *a) {
    // During a concurrent POSIX replacement NTFS can briefly report a
    // missing leaf, or unlink a file between open and the information query.
    // Only retry regular reads and replacement inspections. Each retry is
    // another no-follow open against the same pinned parent.
    int retry = type == FILE_NON_DIRECTORY_FILE && share == WIN_ALL &&
                (access == FILE_READ_DATA || access == READ_CONTROL);
    for (int attempt = 0; ; ++attempt) {
        HANDLE h;
        NTSTATUS s = win_open(parent, leaf, access, share, FILE_OPEN, type, NULL, &h);
        if (s) {
            if (!retry || attempt == 4 || !WIN_MISSING(s)) return s;
            Sleep(0);
            continue;
        }
        if (!win_query_info(h, a) || (!links && win_link(a))) { CloseHandle(h); return WIN_DENIED; }
        // A successful no-follow NTFS data open already owns a readable
        // snapshot. POSIX rename may have removed its last link before
        // this query. Reopening can starve readers under continuous writes.
        int unlinked_read = retry && access == FILE_READ_DATA && !win_refs &&
                            !a->info.Directory && !a->info.NumberOfLinks;
        if (!a->info.DeletePending || unlinked_read) { *out = h; return 0; }
        CloseHandle(h);
        if (!retry || attempt == 4) return WIN_DENIED;
        Sleep(1u << attempt);
    }
}
static NTSTATUS win_walk(int root, const char *path, WinPlace *p) {
    memset(p, 0, sizeof *p);
    p->read = root == READ_ROOT;
    p->root = p->parent = win_roots[root];
    if (!(p->path = win_path(path))) return WIN_INVALID;
    size_t count = 1;
    for (WCHAR *w = p->path; *w; ++w) count += *w == L'/';
    p->chain = calloc(count, sizeof(HANDLE));
    if (!p->chain) return WIN_DENIED;
    for (WCHAR *at = p->path; *at;) {
        WCHAR *end = at + wcscspn(at, L"/");
        p->directory = *end != 0;
        if (*end) *end++ = 0;
        if (!*at || !wcscmp(at, L".")) {
            p->directory = 1;
            p->dot |= !!*at;
        } else {
            if (p->leaf) {
                WinInfo a;
                HANDLE h;
                NTSTATUS s = win_existing(p->parent, p->leaf, FILE_TRAVERSE, WIN_RW,
                                          FILE_DIRECTORY_FILE, 0, &h, &a);
                if (s) return s;
                p->chain[p->depth++] = p->parent = h;
                if (p->read && win_refs && !win_inside(h)) return WIN_DENIED;
            }
            p->leaf = at;
            p->dot = 0;
        }
        at = end;
    }
    if (!p->leaf) p->leaf = p->path + wcslen(p->path);
    return 0;
}
static NTSTATUS win_leaf(WinPlace *p, ACCESS_MASK access, ULONG share, ULONG type, int inspect,
                         HANDLE *h, WinInfo *a) {
    NTSTATUS s = win_existing(p->parent, p->leaf, access, share, type,
                              inspect && !p->directory, h, a);
    if (s) return s;
    if (p->read && win_refs && !win_inside(*h)) s = WIN_DENIED;
    else if (p->directory && !a->info.Directory) s = WIN_NOT_DIR;
    if (s) { CloseHandle(*h); *h = NULL; }
    return s;
}
static const char *files_open(char *path, const char *shown, int *fd) {
    WinPlace p;
    WinInfo a;
    HANDLE h = NULL;
    host_lock();
    NTSTATUS s = win_walk(READ_ROOT, path, &p);
    if (!s) s = win_leaf(&p, FILE_READ_DATA, WIN_ALL, FILE_NON_DIRECTORY_FILE, 0, &h, &a);
    win_close(&p);
    host_unlock();
    if (s) return (ULONG)s == 0xc00000bau ? "expected a regular file" : win_os(s, shown);
    *fd = _open_osfhandle((intptr_t)h, _O_BINARY | _O_RDONLY | _O_NOINHERIT);
    if (*fd < 0) { CloseHandle(h); return host_os(errno, shown); }
    return NULL;
}
static const char *files_exists(char *path, const char *shown, int *found) {
    WinPlace p;
    WinInfo a;
    HANDLE h = NULL;
    host_lock();
    NTSTATUS s = win_walk(READ_ROOT, path, &p);
    if (!s) s = win_leaf(&p, 0, WIN_ALL, 0, 1, &h, &a);
    if (h) CloseHandle(h);
    win_close(&p);
    host_unlock();
    *found = !s;
    return WIN_MISSING(s) ? NULL : win_os(s, shown);
}

typedef struct {
    unsigned char *buffer;
    DWORD offset;
    int restart;
} WinCursor;
// Enumeration returns counted strings, without a terminator. A fresh
// handle per walk keeps directory cursors independent.
static const char *win_next(WinCursor *c, HANDLE h, WCHAR name[256], int *more) {
    enum { CAP = 65536 };
    *more = 0;
    if (!c->buffer) {
        if (!(c->buffer = malloc(CAP))) return "allocation failed";
        c->restart = 1;
    }
    for (;;) {
        if (!c->offset && !GetFileInformationByHandleEx(h,
                c->restart ? FileIdBothDirectoryRestartInfo : FileIdBothDirectoryInfo,
                c->buffer, CAP)) {
            DWORD e = GetLastError();
            return e == ERROR_NO_MORE_FILES ? NULL : "directory enumeration failed";
        }
        c->restart = 0;
        DWORD left = CAP - c->offset;
        size_t header = offsetof(FILE_ID_BOTH_DIR_INFO, FileName);
        if (left < header) return "invalid directory entry";
        FILE_ID_BOTH_DIR_INFO *entry = (FILE_ID_BOTH_DIR_INFO *)(c->buffer+c->offset);
        DWORD len = entry->FileNameLength, next = entry->NextEntryOffset;
        if (!len || len > 510 || len % 2 || header+len > left ||
            (next && (next < header+len || next >= left || next % 8))) return "invalid directory entry";
        c->offset = next ? c->offset+next : 0;
        memcpy(name, entry->FileName, len);
        name[len/2] = 0;
        if (wcslen(name) != len/2) return "invalid directory entry";
        if (!wcscmp(name, L".") || !wcscmp(name, L"..")) continue;
        *more = 1;
        return NULL;
    }
}
static int win_compare(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}
static const char *win_list(Frame *f, HANDLE h, Slot *v) {
    WinCursor c = {0};
    WCHAR wide[256];
    size_t n = 0;
    char **names = calloc(16384, sizeof *names);
    if (!names) return "allocation failed";
    const char *error = NULL;
    for (;;) {
        int more;
        error = win_next(&c, h, wide, &more);
        if (error || !more) break;
        if (n == 16384) { error = "directory exceeds 16384 entries"; break; }
        char text[1024];
        int len = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, text, sizeof text, NULL, NULL);
        if (!len) { error = "file name is not UTF-8"; break; }
        if (!(names[n] = host_copy(text, (size_t)len-1))) { error = "allocation failed"; break; }
        ++n;
    }
    free(c.buffer);
    if (!error) {
        qsort(names, n, sizeof *names, win_compare);
        Header *a = allocate(f, n, sizeof(Slot));
        if (!a) error = "allocation failed";
        else {
            a->depth = 1;
            a->len = n;
            *v = (Slot){.kind = ARRAY, .owner = a, .ptr = a->fields, .u.len = n};
            for (size_t i = 0; i < n && !error; ++i)
                if (!host_bytes(f, &a->fields[i], TEXT, names[i], strlen(names[i]))) error = "allocation failed";
        }
    }
    while (n) free(names[--n]);
    free(names);
    return error;
}
static const char *win_metadata(Frame *f, HANDLE h, const WinInfo *a, Slot *v) {
    static const char type[] = "FileMetadata\0000\0kind\0002\0modified_ms\0001\0size\0";
    FILE_BASIC_INFO b;
    if (!GetFileInformationByHandleEx(h, FileBasicInfo, &b, sizeof b) ||
        b.LastWriteTime.QuadPart < 0 || a->info.EndOfFile.QuadPart < 0) return "invalid file metadata";
    const char *kind = win_link(a) ? (a->attr.ReparseTag & 0x20000000 ? "symlink" : "other")
                                  : a->info.Directory ? "directory" : "file";
    int64_t ms = (b.LastWriteTime.QuadPart - INT64_C(116444736000000000)) / 10000;
    Slot fields[3] = {{0}, {.kind = INTEGER, .word = a->info.EndOfFile.QuadPart},
                      {.kind = INTEGER, .word = ms}};
    if (!host_bytes(f, &fields[0], TEXT, kind, strlen(kind))) return "allocation failed";
    return host_record(f, type, fields, 3, v);
}

// Extended disposition removes this name on close, even with an open reader.
static NTSTATUS win_delete(HANDLE h) {
    IO_STATUS_BLOCK io;
    ULONG flags = 0x13; // DELETE | POSIX_SEMANTICS | IGNORE_READONLY_ATTRIBUTE
    return NtSetInformationFile(h, &io, &flags, sizeof flags, (FILE_INFORMATION_CLASS)64);
}
static NTSTATUS win_create(HANDLE parent, const WCHAR *leaf, int dir, ULONG share,
                           PSECURITY_DESCRIPTOR sd, HANDLE *out, WinInfo *a) {
    HANDLE h;
    ACCESS_MASK access = DELETE | (dir ? FILE_TRAVERSE : FILE_WRITE_DATA) | READ_CONTROL;
    NTSTATUS s = win_open(parent, leaf, access, share, FILE_CREATE,
                          dir ? FILE_DIRECTORY_FILE : FILE_NON_DIRECTORY_FILE, sd, &h);
    if ((ULONG)s == 0xc00000bau) return WIN_COLLISION;
    if (s) return s;
    if (!win_info(h, a) || win_link(a) || !!a->info.Directory != dir) {
        win_delete(h);
        CloseHandle(h);
        return WIN_DENIED;
    }
    *out = h;
    return 0;
}
static const char *win_write(Context *ctx, HANDLE h, const unsigned char *data, size_t n) {
    while (n) {
        if (host_poll(ctx)) return "cancelled";
        DWORD done;
        if (!WriteFile(h, data, n < HOST_CHUNK ? (DWORD)n : HOST_CHUNK, &done, NULL) || !done)
            return "file write failed";
        data += done;
        n -= done;
    }
    return NULL;
}
static const char *win_writer(Frame *f, HANDLE h, int append, Slot *v) {
    // Keep the original for rollback until the table takes ownership.
    HANDLE copy;
    if (!DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &copy,
                         0, FALSE, DUPLICATE_SAME_ACCESS)) return "allocation failed";
    int fd = _open_osfhandle((intptr_t)copy, _O_BINARY | _O_WRONLY | _O_NOINHERIT);
    if (fd < 0) { CloseHandle(copy); return host_os(errno, NULL); }
    Resource *r;
    const char *error = host_open(f, FILE_WRITER, fd, v, &r);
    if (!error) r->append = append;
    return error;
}
static const char *win_output(Context *ctx, Frame *f, WinPlace *p, const char *name,
                              const char *shown, const Slot *args, Slot *v) {
    int dir = !strcmp(name, "Fs.create_dir");
    int append = !strncmp(name, "Fs.append_", 10);
    int patch = !strcmp(name, "Fs.write_at");
    int writer = !strcmp(name, "Fs.create_writer") || !strcmp(name, "Fs.append_writer");
    int create = !append && !patch;
    const unsigned char *data = NULL;
    unsigned char *owned = NULL;
    size_t n = 0;
    HANDLE h = NULL;
    WinInfo a;
    const char *error = NULL;
    if (p->dot || !*p->leaf) return host_os(EEXIST, shown);
    if (create && p->directory && !dir) return host_os(EISDIR, shown);
    if (!dir && !writer) {
        error = host_data(args[patch ? 2 : 1], &data, &n, &owned);
        if (error) return error;
        if (n > grants.limit) error = !strcmp(name, "Fs.write_text") || append ?
            host_text_size(n, grants.limit) : "byte limit exceeded";
    }
    if (!error) {
        NTSTATUS s = create ? win_create(p->parent, p->leaf, dir, writer ? WIN_ALL : dir ? WIN_RW : 0,
                                        NULL, &h, &a)
            : win_leaf(p, append ? FILE_APPEND_DATA : FILE_WRITE_DATA, WIN_ALL,
                       FILE_NON_DIRECTORY_FILE, 0, &h, &a);
        error = win_os(s, shown);
    }
    if (!error && writer) error = win_writer(f, h, append, v);
    else if (!error && !dir) {
        uint64_t size = (uint64_t)a.info.EndOfFile.QuadPart;
        if (append) error = host_text_size(size+n, grants.limit);
        if (patch) {
            uint64_t at = 0;
            error = host_position(0, args[1].word, size, &at);
            if (!error && at+n > size && at+n > grants.limit)
                error = host_error("file would exceed %zu bytes", (size_t)grants.limit);
            LARGE_INTEGER offset;
            offset.QuadPart = (LONGLONG)at;
            if (!error && !SetFilePointerEx(h, offset, NULL, FILE_BEGIN)) error = "file seek failed";
        }
        if (!error) error = win_write(ctx, h, data, n);
    }
    if (h) {
        if (error && create) win_delete(h);
        if (!CloseHandle(h) && !error) error = "file close failed";
    }
    free(owned);
    return error;
}

// Registry keys retain the returned spelling. IDs prevent cleanup of an
// unrelated entry substituted at that spelling.
enum { WIN_TEMPS = 4096 };
typedef struct { char *path; FILE_ID_INFO id; int directory; } WinTemp;
static WinTemp win_temps[WIN_TEMPS];
static char *win_retired[WIN_TEMPS];
static size_t win_retire_next;
static uint64_t win_serial;
static uint32_t win_staging;
static void win_changed(const char *path, const FILE_ID_INFO *old, const FILE_ID_INFO *replacement) {
    if (!grants.temp) return;
    char *key = normal_path(path);
    if (!key) return; // leave the old ID in place, never delete a different entry
    for (size_t i = 0; i < WIN_TEMPS; ++i) {
        WinTemp *t = &win_temps[i];
        if (!t->path || strcmp(t->path, key) || !win_same(&t->id, old)) continue;
        if (replacement) t->id = *replacement;
        else {
            size_t pos = win_retire_next++ % WIN_TEMPS;
            free(win_retired[pos]);
            win_retired[pos] = t->path;
            t->path = NULL;
        }
        break;
    }
    free(key);
}
static NTSTATUS win_move(HANDLE h, HANDLE parent, const WCHAR *leaf, int existing) {
    if (!parent || !win_name(leaf, wcslen(leaf))) return WIN_INVALID;
    WinRename r = {0};
    IO_STATUS_BLOCK io;
    r.flags = existing ? 3 : 2; // POSIX_SEMANTICS and optionally REPLACE_IF_EXISTS
    r.parent = parent;
    r.bytes = (ULONG)(wcslen(leaf)*sizeof(WCHAR));
    memcpy(r.name, leaf, r.bytes);
    return NtSetInformationFile(h, &io, &r, sizeof r, (FILE_INFORMATION_CLASS)65);
}
static const char *win_rename(WinPlace *p, const char *shown, Slot target) {
    char *path;
    const char *error = host_path(target, &path);
    if (error) return error;
    WinPlace to;
    WinInfo a, b, check;
    HANDLE src = NULL, dst = NULL, commit = NULL;
    NTSTATUS s = win_walk(MODIFY_ROOT, path, &to);
    int existing = 0, noop = 0;
    if (!s && !*to.leaf) {
        win_close(&to);
        free(path);
        return "cannot modify the granted root";
    }
    if (!s && to.dot) s = WIN_DENIED;
    if (!s) s = win_leaf(p, 0, WIN_ALL, 0, 0, &src, &a);
    if (!s && to.directory && !a.info.Directory) s = WIN_NOT_DIR;
    for (size_t i = 0; !s && a.info.Directory && i < to.depth; ++i)
        if (!win_info(to.chain[i], &check) || win_same(&check.id, &a.id)) s = WIN_DENIED;
    if (!s) {
        s = win_leaf(&to, 0, WIN_ALL, 0, 0, &dst, &b);
        if (WIN_MISSING(s)) s = 0;
        else if (!s) {
            existing = 1;
            if (win_same(&a.id, &b.id)) {
                WinInfo x, y;
                FILE_CASE_SENSITIVE_INFO mode;
                if (!win_info(p->parent, &x) || !win_info(to.parent, &y)) s = WIN_DENIED;
                else if (!win_same(&x.id, &y.id) || !wcscmp(p->leaf, to.leaf) ||
                         CompareStringOrdinal(p->leaf, -1, to.leaf, -1, TRUE) != CSTR_EQUAL) noop = 1;
                else if (!GetFileInformationByHandleEx(p->parent, FileCaseSensitiveInfo, &mode, sizeof mode))
                    s = WIN_DENIED;
                else noop = !!(mode.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR);
            } else if (a.info.Directory != b.info.Directory ||
                       (b.attr.FileAttributes & FILE_ATTRIBUTE_READONLY)) s = WIN_DENIED;
        }
    }
    if (!s && !noop) {
        s = win_leaf(p, DELETE, WIN_ALL, 0, 0, &commit, &check);
        if (!s && !win_same(&check.id, &a.id)) s = WIN_DENIED;
        if (src) { CloseHandle(src); src = NULL; }
        if (!s) s = win_move(commit, to.parent, to.leaf, existing);
        if (!s) {
            win_changed(shown, &a.id, NULL);
            if (existing) win_changed(path, &b.id, NULL);
        }
    }
    if (commit) CloseHandle(commit);
    if (src) CloseHandle(src);
    if (dst) CloseHandle(dst);
    win_close(&to);
    free(path);
    return win_os(s, shown);
}

// Raw descriptors preserve inherited ACEs even after a move. Reject absent
// and NULL DACLs rather than interpreting either as an empty ACL.
typedef struct { PSECURITY_DESCRIPTOR raw; PACL acl; int protected_acl; } WinSecurity;
static int win_security(HANDLE h, WinSecurity *out, PSID owner) {
    DWORD n = 0, revision;
    SECURITY_DESCRIPTOR_CONTROL control;
    SECURITY_INFORMATION what = DACL_SECURITY_INFORMATION | (owner ? OWNER_SECURITY_INFORMATION : 0);
    BOOL present, def;
    PSID actual;
    GetKernelObjectSecurity(h, what, NULL, 0, &n);
    if (!n || !(out->raw = malloc(n)) || !GetKernelObjectSecurity(h, what, out->raw, n, &n) ||
        !GetSecurityDescriptorControl(out->raw, &control, &revision) ||
        !GetSecurityDescriptorDacl(out->raw, &present, &out->acl, &def) ||
        !present || !out->acl || !IsValidAcl(out->acl)) return 0;
    out->protected_acl = !!(control & SE_DACL_PROTECTED);
    return !owner || (GetSecurityDescriptorOwner(out->raw, &actual, &def) && actual && EqualSid(owner, actual));
}
static int win_equal_acl(PACL a, PACL b, int fallback) {
    if (a->AceCount != b->AceCount) return 0;
    for (DWORD i = 0; i < a->AceCount; ++i) {
        ACE_HEADER *x, *y;
        if (!GetAce(a, i, (void **)&x) || !GetAce(b, i, (void **)&y) ||
            x->AceSize != y->AceSize || x->AceSize < sizeof *x || x->AceType != y->AceType ||
            ((x->AceFlags ^ y->AceFlags) & (fallback ? ~INHERITED_ACE : 0xff)) ||
            memcmp(x+1, y+1, x->AceSize-sizeof *x)) return 0;
    }
    return 1;
}
static int win_protect(SECURITY_DESCRIPTOR *sd, PACL acl, PSID owner) {
    return InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION) &&
        SetSecurityDescriptorDacl(sd, TRUE, acl, FALSE) &&
        SetSecurityDescriptorControl(sd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) &&
        (!owner || SetSecurityDescriptorOwner(sd, owner, FALSE));
}
static int win_protected_copy(SECURITY_DESCRIPTOR *sd, PACL acl) {
    for (DWORD i = 0; i < acl->AceCount; ++i) {
        ACE_HEADER *ace;
        if (!GetAce(acl, i, (void **)&ace)) return 0;
        ace->AceFlags &= (BYTE)~INHERITED_ACE;
    }
    return win_protect(sd, acl, NULL);
}
static NTSTATUS win_target(WinPlace *p, HANDLE *h, WinInfo *a, WinSecurity *security) {
    NTSTATUS s = win_leaf(p, READ_CONTROL, WIN_ALL, FILE_NON_DIRECTORY_FILE, 0, h, a);
    if (s) return s;
    if ((a->attr.FileAttributes & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_ENCRYPTED)) ||
        !win_security(*h, security, NULL)) return WIN_DENIED;
    return 0;
}
static const char *win_publish(Context *ctx, WinPlace *p, const char *shown, const char *name,
                               const unsigned char *data, size_t n, int *restage) {
    HANDLE target = NULL, stage = NULL;
    WinInfo a, b;
    WinSecurity original = {0};
    SECURITY_DESCRIPTOR sd;
    PACL copy = NULL;
    const char *error = NULL;
    NTSTATUS s = win_target(p, &target, &a, &original);
    if (WIN_MISSING(s)) {
        if (!grants.unified || !host_granted(CREATE_ROOT)) error = host_error("permission denied: %s", name);
        s = 0;
    }
    int protect = original.protected_acl;
    for (int attempt = 0; !error && !s && !stage && attempt < 17; ++attempt) {
        WCHAR leaf[40];
        swprintf(leaf, 40, L".shiki-%08lx%08x.tmp", GetCurrentProcessId(), (unsigned)++win_staging);
        if (CompareStringOrdinal(leaf, -1, p->leaf, -1, TRUE) == CSTR_EQUAL) continue;
        if (protect && !copy) {
            copy = malloc(original.acl->AclSize);
            if (!copy) { error = "allocation failed"; break; }
            memcpy(copy, original.acl, original.acl->AclSize);
            if (!win_protected_copy(&sd, copy)) { s = WIN_DENIED; break; }
        }
        s = win_create(p->parent, leaf, 0, WIN_ALL, protect ? &sd : NULL, &stage, &b);
        if (s == WIN_COLLISION) { s = 0; continue; }
        if (s || !target) break;
        WinSecurity created = {0};
        if (!win_security(stage, &created, NULL)) s = WIN_DENIED;
        else if (created.protected_acl != protect || !win_equal_acl(protect ? copy : original.acl, created.acl, protect)) {
            if (protect) s = WIN_DENIED;
            else {
                s = win_delete(stage);
                CloseHandle(stage);
                stage = NULL;
                protect = 1;
            }
        }
        free(created.raw);
    }
    if (!error && !s && !stage) s = WIN_COLLISION;
    if (!error && !s) error = win_write(ctx, stage, data, n);
    if (!error && !s && !FlushFileBuffers(stage)) error = "file flush failed";
    // Another process may have published since we staged. Reauthorize the
    // current file on every attempt, including retries after a rename conflict.
    for (int attempt = 0; !error && !s; ++attempt) {
        HANDLE current = NULL;
        WinSecurity latest = {0};
        WinInfo now;
        if (target) {
            s = win_target(p, &current, &now, &latest);
            if (!s && (latest.protected_acl != original.protected_acl ||
                       !win_equal_acl(latest.acl, original.acl, 0))) {
                *restage = 1;
                s = WIN_DENIED;
            } else if (!s && a.attr.FileAttributes != now.attr.FileAttributes) s = WIN_DENIED;
        }
        free(latest.raw);
        if (!s && host_poll(ctx)) error = "cancelled";
        int publish = !error && !s;
        if (publish) s = win_move(stage, p->parent, p->leaf, target != NULL);
        if (current) CloseHandle(current);
        if (!publish) break;
        if (!s && target) win_changed(shown, &now.id, &b.id);
        if (!target && s == WIN_COLLISION) *restage = 1;
        if ((s != WIN_SHARING && s != WIN_DENIED) || attempt == 4) break;
        Sleep(1u << attempt);
        s = 0;
    }
    if (stage) {
        if ((error || s) && win_delete(stage)) *restage = 0;
        CloseHandle(stage);
    }
    if (target) CloseHandle(target);
    free(original.raw);
    free(copy);
    return error ? error : win_os(s, shown);
}
static const char *win_replace(Context *ctx, WinPlace *p, const char *shown, const char *name, Slot arg) {
    unsigned char *owned;
    const unsigned char *data;
    size_t n;
    const char *error = host_data(arg, &data, &n, &owned);
    if (error) return error;
    if (n > grants.limit) error = arg.kind == TEXT ? host_text_size(n, grants.limit) : "byte limit exceeded";
    if (!error && p->directory) error = host_os(EISDIR, shown);
    if (!error) {
        for (int attempt = 0; attempt < 3; ++attempt) {
            int restage = 0;
            error = win_publish(ctx, p, shown, name, data, n, &restage);
            if (!restage) break;
        }
    }
    free(owned);
    return error;
}

static const char *win_file(Context *ctx, Frame *f, const char *name, int root,
                            const char *path, const Slot *args, Slot *v) {
    if (!host_granted(root)) return host_error("permission denied: %s", name);
    WinPlace p;
    HANDLE h = NULL;
    WinInfo a;
    host_lock();
    NTSTATUS s = win_walk(root, path, &p);
    const char *error = win_os(s, path);
    if (!error && root == READ_ROOT) {
        int list = !strcmp(name, "Fs.list");
        s = win_leaf(&p, list ? FILE_LIST_DIRECTORY : 0, list ? WIN_RW : WIN_ALL,
                     list ? FILE_DIRECTORY_FILE : 0, !list, &h, &a);
        error = s ? win_os(s, path) : list ? win_list(f, h, v) : win_metadata(f, h, &a, v);
    } else if (!error && root == MODIFY_ROOT && !*p.leaf) error = "cannot modify the granted root";
    else if (!error && p.dot) {
        s = win_leaf(&p, 0, WIN_ALL, 0, 0, &h, &a);
        error = s ? win_os(s, path) : host_os(root == CREATE_ROOT ? EEXIST : EISDIR, path);
    } else if (!error && !strcmp(name, "Fs.remove")) {
        s = win_leaf(&p, DELETE, WIN_ALL, 0, 0, &h, &a);
        if (!s) s = win_delete(h);
        if (!s) win_changed(path, &a.id, NULL);
        error = win_os(s, path);
    } else if (!error && !strcmp(name, "Fs.rename")) error = win_rename(&p, path, args[1]);
    else if (!error && !strncmp(name, "Fs.replace_", 11)) error = win_replace(ctx, &p, path, name, args[1]);
    else if (!error) error = win_output(ctx, f, &p, name, path, args, v);
    if (h) CloseHandle(h);
    win_close(&p);
    host_unlock();
    return error;
}

static const char *temp_name(Slot, const char *, size_t);
static NTSTATUS win_private(HANDLE parent, const WCHAR *leaf, int dir, PSID owner, HANDLE *out, WinInfo *a) {
    DWORD system[SECURITY_MAX_SID_SIZE / sizeof(DWORD)], size = sizeof system;
    DWORD acl[128];
    PACL dacl = (PACL)acl;
    DWORD flags = dir ? OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE : 0;
    SECURITY_DESCRIPTOR sd;
    if (!CreateWellKnownSid(WinLocalSystemSid, NULL, system, &size) ||
        !InitializeAcl(dacl, sizeof acl, ACL_REVISION) ||
        !AddAccessAllowedAceEx(dacl, ACL_REVISION, flags, FILE_ALL_ACCESS, owner) ||
        !AddAccessAllowedAceEx(dacl, ACL_REVISION, flags, FILE_ALL_ACCESS, system) ||
        !win_protect(&sd, dacl, owner)) return WIN_DENIED;
    HANDLE h;
    NTSTATUS s = win_create(parent, leaf, dir, WIN_RW, &sd, &h, a);
    if (s) return s;
    WinSecurity actual = {0};
    if (!win_security(h, &actual, owner) || !actual.protected_acl || !win_equal_acl(actual.acl, dacl, 0)) {
        win_delete(h);
        CloseHandle(h);
        s = WIN_DENIED;
    } else *out = h;
    free(actual.raw);
    return s;
}
static const char *win_temp_create(Frame *f, int dir, Slot prefix, Slot suffix, Slot *v) {
    const char *error = temp_name(prefix, "prefix", 64);
    if (!error) error = temp_name(suffix, "suffix", 32);
    if (error) return error;
    // Compact holes left by remove/rename so shutdown stays newest first.
    size_t slot = 0;
    for (size_t i = 0; i < WIN_TEMPS; ++i) {
        if (!win_temps[i].path) continue;
        if (slot != i) {
            win_temps[slot] = win_temps[i];
            win_temps[i].path = NULL;
        }
        ++slot;
    }
    if (slot == WIN_TEMPS) return "too many temporary entries (4096)";
    HANDLE token;
    if (!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &token) &&
        (GetLastError() != ERROR_NO_TOKEN || !OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)))
        return "permission denied";
    DWORD len;
    ULONG_PTR user[64];
    int ok = GetTokenInformation(token, TokenUser, user, sizeof user, &len);
    CloseHandle(token);
    if (!ok) return "permission denied";
    PSID owner = ((TOKEN_USER *)user)->User.Sid;
    char *area = normal_path(grants.temp);
    if (!area) return "allocation failed";
    size_t start = strlen(area);
    char *path = malloc(start + 128);
    WinPlace p = {0};
    p.parent = win_roots[CREATE_ROOT];
    p.chain = calloc(start+1, sizeof(HANDLE));
    if (!path || !p.chain || (*area && !(p.path = win_path(area)))) error = "allocation failed";
    WinInfo a;
    if (!error) {
        // Reject malformed fragments before creating even the area.
        const Slot parts[] = {prefix, suffix};
        for (int i = 0; i < 2; ++i)
            for (size_t j = 0; j < parts[i].u.len; ++j)
                if (strchr("<>\"|?*", ((const char *)parts[i].ptr)[j])) error = win_path_error;
        if (suffix.u.len && strchr(". ", ((const char *)suffix.ptr)[suffix.u.len-1])) error = win_path_error;
    }
    for (WCHAR *at = p.path; !error && at && *at;) {
        WCHAR *next = wcschr(at, L'/');
        if (next) *next++ = 0;
        HANDLE h;
        NTSTATUS s = win_private(p.parent, at, 1, owner, &h, &a);
        if (s == WIN_COLLISION)
            s = win_existing(p.parent, at, FILE_TRAVERSE, WIN_RW, FILE_DIRECTORY_FILE, 0, &h, &a);
        if (s) error = win_os(s, NULL);
        else p.chain[p.depth++] = p.parent = h;
        at = next;
    }
    if (!error) {
        memcpy(path, area, start);
        if (start) path[start++] = '/';
        if (prefix.u.len) memcpy(path+start, prefix.ptr, prefix.u.len);
    }
    for (int i = 0; !error && i < 1024; ++i) {
        size_t n = start+prefix.u.len;
        n += (size_t)snprintf(path+n, 24, "%" PRIu64, ++win_serial);
        if (suffix.u.len) memcpy(path+n, suffix.ptr, suffix.u.len);
        path[n+suffix.u.len] = 0;
        WCHAR *leaf = win_path(path+start);
        if (!leaf) continue; // a reserved stem such as COM1 consumes this serial
        HANDLE h;
        NTSTATUS s = win_private(p.parent, leaf, dir, owner, &h, &a);
        free(leaf);
        if (s == WIN_COLLISION) continue;
        if (s) { error = win_os(s, NULL); break; }
        if (!host_bytes(f, v, TEXT, path, strlen(path))) {
            win_delete(h);
            error = "allocation failed";
        } else {
            for (size_t j = 0; j < WIN_TEMPS; ++j)
                if (win_retired[j] && !strcmp(win_retired[j], path)) {
                    free(win_retired[j]); win_retired[j] = NULL;
                }
            win_temps[slot] = (WinTemp){path, a.id, dir};
            path = NULL;
        }
        CloseHandle(h);
        break;
    }
    if (path && !error) error = "no free temporary name after 1024 attempts";
    free(area);
    free(path);
    win_close(&p);
    return error;
}

// Heap stack bounds cleanup depth without recursing on untrusted trees.
typedef struct { HANDLE h; WinCursor c; } WinLevel;
static NTSTATUS win_tree(HANDLE parent, const WCHAR *leaf, const WinTemp *t) {
    WinLevel *stack = calloc(256, sizeof *stack);
    if (!stack) return WIN_DENIED;
    size_t depth = 0;
    NTSTATUS s = 0;
    WCHAR child[256];
    for (;;) {
        if (leaf) {
            WinInfo before, after;
            HANDLE inspect, h;
            s = win_existing(parent, leaf, 0, WIN_ALL, 0, 1, &inspect, &before);
            if (WIN_MISSING(s)) s = 0;
            else if (!s) {
                int dir = before.info.Directory && !win_link(&before);
                if (!depth && (!win_same(&before.id, &t->id) || win_link(&before) || dir != t->directory))
                    s = WIN_DENIED;
                if (!s) s = win_existing(parent, leaf,
                    DELETE | (dir ? FILE_TRAVERSE | FILE_LIST_DIRECTORY : 0),
                    dir ? WIN_RW : WIN_ALL, dir ? FILE_DIRECTORY_FILE : 0, !dir, &h, &after);
                CloseHandle(inspect);
                if (!s) {
                    if (!win_same(&before.id, &after.id) || before.attr.ReparseTag != after.attr.ReparseTag ||
                        before.info.Directory != after.info.Directory) s = WIN_DENIED;
                    else if (!dir) s = win_delete(h);
                    else if (depth == 256) s = WIN_DENIED;
                    else { stack[depth++] = (WinLevel){.h = h}; h = NULL; }
                    if (h) CloseHandle(h);
                }
            }
        }
        if (s || !depth) break;
        WinLevel *top = &stack[depth-1];
        int more;
        if (win_next(&top->c, top->h, child, &more)) { s = WIN_DENIED; break; }
        if (more) {
            if (!win_name(child, wcslen(child))) { s = WIN_INVALID; break; }
            parent = top->h;
            leaf = child;
        } else {
            s = win_delete(top->h);
            if (s) break;
            CloseHandle(top->h);
            free(top->c.buffer);
            --depth;
            leaf = NULL;
        }
    }
    while (depth) {
        CloseHandle(stack[--depth].h);
        free(stack[depth].c.buffer);
    }
    free(stack);
    return s;
}
static const char *win_remove_temp(WinTemp *t) {
    WinPlace p;
    NTSTATUS s = win_walk(MODIFY_ROOT, t->path, &p);
    if (WIN_MISSING(s)) s = 0;
    else if (!s) s = win_tree(p.parent, p.leaf, t);
    win_close(&p);
    if (!s) { free(t->path); t->path = NULL; }
    return win_os(s, NULL);
}
static const char *files_temporary(Frame *f, const char *name, Slot a, Slot b, Slot *v) {
    int remove = !strcmp(name, "Fs.remove_temp"), dir = !strcmp(name, "Fs.create_temp_dir");
    if (!grants.temp || !host_granted(MODIFY_ROOT) || (!remove && !host_granted(CREATE_ROOT)))
        return host_error("permission denied: %s", name);
    if (!remove) return win_temp_create(f, dir, a, dir ? (Slot){0} : b, v);
    char *path;
    const char *error = host_path(a, &path);
    if (error) return error;
    char *wanted = normal_path(path);
    free(path);
    if (!wanted) return "allocation failed";
    error = "expected a path returned by Fs.create_temp_dir or Fs.create_temp_file";
    for (size_t i = 0; i < WIN_TEMPS; ++i) {
        if (win_temps[i].path && !strcmp(win_temps[i].path, wanted)) {
            error = win_remove_temp(&win_temps[i]); break;
        }
        if (win_retired[i] && !strcmp(win_retired[i], wanted)) {
            free(win_retired[i]); win_retired[i] = NULL;
            error = NULL; break;
        }
    }
    free(wanted);
    return error;
}
static void files_finish(void) {
    for (size_t i = WIN_TEMPS; i; --i) {
        WinTemp *t = &win_temps[i-1];
        if (t->path) win_remove_temp(t);
        free(t->path);
        t->path = NULL;
        free(win_retired[i-1]);
        win_retired[i-1] = NULL;
    }
    for (int i = ROOTS-1; i >= 0; --i) {
        HANDLE h = win_roots[i];
        win_roots[i] = NULL;
        if (h && h != win_roots[READ_ROOT] && h != win_roots[CREATE_ROOT]) CloseHandle(h);
    }
    win_serial = win_staging = win_retire_next = 0;
}
#endif
