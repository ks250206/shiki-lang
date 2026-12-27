#define SHIKI_USER_HOST
#define SHIKI_TLS
#define WIN32_LEAN_AND_MEAN
#define BOOLEAN WinBoolean
#include <windows.h>
#include <winioctl.h>
#undef BOOLEAN
#undef TEXT
#include <io.h>
#include <fcntl.h>
#include <assert.h>
#include "runtime_values.h"
static int host_exit = -1;
static void (*on_poll)(void);
U shiki_rt_poll(Context *ctx) {
    (void)ctx;
    if (on_poll) on_poll();
    return 0;
}
U shiki_rt_trap(Context *ctx, const Trap *trap) { (void)ctx; (void)trap; abort(); }
#include "../c/host_policy.c"
#include "../c/host_resources.c"
#include "../c/host_files_windows.c"
#include "../c/host_files.c"
#include "../c/host_ops.c"

// Exercise the gap between a successful directory check and the actual
// namespace operation deterministically. The test owns both directories.
static void convert(DWORD tag) {
    assert(CreateDirectoryW(L"root\\tree", NULL));
    assert(CreateDirectoryW(L"root\\tree\\parent", NULL));
    WinPlace p;
    assert(!win_walk(CREATE_ROOT, "tree/parent/child", &p));
    WinInfo tree;
    assert(win_info(p.chain[0], &tree));
    WinTemp temp = {.id = tree.id, .directory = 1};
    assert(!MoveFileW(L"root\\tree\\parent", L"root\\tree\\moved"));
    HANDLE h = CreateFileW(L"root\\tree\\parent", FILE_WRITE_ATTRIBUTES, WIN_ALL, NULL,
                           OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    assert(h != INVALID_HANDLE_VALUE);
    struct {
        DWORD tag;
        WORD length, reserved, sub, bytes, print, printable;
        WCHAR data[2 + 4 + 2*1000]; // Flags, NT prefix and two full paths.
    } r = {0};
    WCHAR *path = r.data + (tag == IO_REPARSE_TAG_SYMLINK ? 2 : 0);
    wcscpy(path, L"\\??\\");
    DWORD n = GetFullPathNameW(L"outside", 1000, path+4, NULL);
    assert(n && n < 1000);
    r.tag = tag;
    r.bytes = (WORD)(2*(n+4));
    if (tag == IO_REPARSE_TAG_SYMLINK) {
        // Zero Flags select an absolute target. Both names are counted without NULs.
        r.print = r.bytes;
        r.printable = (WORD)(2*n);
        memcpy(path + n + 4, path + 4, r.printable);
        r.length = (WORD)(12 + r.bytes + r.printable);
    } else {
        r.print = r.bytes+2;
        r.length = (WORD)(8 + (path-r.data)*2 + r.print + 2);
    }
    DWORD done;
    BOOL ok = DeviceIoControl(h, FSCTL_SET_REPARSE_POINT, &r, r.length+8, NULL, 0, &done, NULL);
    if (!ok) fprintf(stderr, "FSCTL_SET_REPARSE_POINT(tag=0x%lx) failed: %lu\n", tag, GetLastError());
    assert(ok);
    CloseHandle(h);
    WinInfo a;
    assert(win_info(p.parent, &a) && win_link(&a));
    HANDLE child;
    NTSTATUS blocked = (NTSTATUS)0xc0000280u;
    assert(win_create(p.parent, p.leaf, 0, 0, NULL, &child, &a) == blocked);
    assert(win_create(p.parent, p.leaf, 1, WIN_RW, NULL, &child, &a) == blocked);
    assert(!strcmp(win_os(blocked, "test"), "permission denied: test"));
    HANDLE token;
    ULONG_PTR user[64];
    assert(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token));
    assert(GetTokenInformation(token, TokenUser, user, sizeof user, &done));
    CloseHandle(token);
    assert(win_private(p.parent, L"temp1", 0, ((TOKEN_USER *)user)->User.Sid, &child, &a) == blocked);
    assert(!win_create(p.root, L"source", 0, 0, NULL, &child, &a));
    assert(win_move(child, p.parent, p.leaf, 0) == blocked);
    assert(!win_delete(child));
    CloseHandle(child);
    assert(GetFileAttributesW(L"outside\\child") == INVALID_FILE_ATTRIBUTES);
    assert(GetFileAttributesW(L"outside\\temp1") == INVALID_FILE_ATTRIBUTES);
    win_close(&p);
    WinPlace link;
    assert(!win_walk(READ_ROOT, "tree/parent", &link));
    assert(!win_leaf(&link, 0, WIN_ALL, 0, 1, &child, &a) && win_link(&a));
    CloseHandle(child);
    assert(win_leaf(&link, FILE_LIST_DIRECTORY, WIN_RW, FILE_DIRECTORY_FILE, 0, &child, &a));
    win_close(&link);
    assert(win_walk(READ_ROOT, "tree/parent/child", &link));
    win_close(&link);
    // The registry must never authorize a same-name substitute.
    assert(MoveFileW(L"root\\tree", L"root\\saved"));
    assert(CreateDirectoryW(L"root\\tree", NULL));
    assert(win_tree(win_roots[0], L"tree", &temp) == WIN_DENIED);
    assert(RemoveDirectoryW(L"root\\tree"));
    assert(MoveFileW(L"root\\saved", L"root\\tree"));
    assert(!win_tree(win_roots[0], L"tree", &temp));
    assert(GetFileAttributesW(L"outside\\keep") != INVALID_FILE_ATTRIBUTES);
}
static void lx_link(void) {
    HANDLE h = CreateFileW(L"root\\lx", GENERIC_WRITE, 0, NULL, CREATE_NEW,
                           FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    assert(h != INVALID_HANDLE_VALUE);
    struct { DWORD tag; WORD length, reserved; DWORD version; char name[8]; }
        r = {0xa000001d, 11, 0, 2, "outside"};
    DWORD done;
    assert(DeviceIoControl(h, FSCTL_SET_REPARSE_POINT, &r, 19, NULL, 0, &done, NULL));
    CloseHandle(h);
    WinInfo a;
    assert(!win_existing(win_roots[0], L"lx", 0, WIN_ALL, 0, 1, &h, &a));
    assert(win_link(&a) && a.attr.ReparseTag == r.tag);
    CloseHandle(h);
    int fd;
    assert(files_open("lx", "lx", &fd));
    assert(DeleteFileW(L"root\\lx"));
}
// The direct FSCTL used by convert requires the symlink privilege. Only
// enable the privilege already assigned to the elevated CI test process.
static void require_symlinks(void) {
    HANDLE token;
    TOKEN_PRIVILEGES privileges = {0};
    privileges.PrivilegeCount = 1;
    privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
    assert(LookupPrivilegeValueW(NULL, L"SeCreateSymbolicLinkPrivilege", &privileges.Privileges[0].Luid));
    assert(OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &token));
    assert(AdjustTokenPrivileges(token, FALSE, &privileges, 0, NULL, NULL));
    assert(GetLastError() == ERROR_SUCCESS);
    CloseHandle(token);
}
// Publish a different DACL at the first write, after the initial sibling
// has been created. Commit must discard that sibling and stage again.
static HANDLE competing;
static void publish_competitor(void) {
    on_poll = NULL;
    assert(!win_move(competing, win_roots[0], L"mixed", 1));
    CloseHandle(competing);
}
static void replacement_acl(void) {
    HANDLE token, h;
    ULONG_PTR user[64];
    DWORD n;
    assert(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token));
    assert(GetTokenInformation(token, TokenUser, user, sizeof user, &n));
    CloseHandle(token);
    PSID owner = ((TOKEN_USER *)user)->User.Sid;
    DWORD storage[128];
    PACL acl = (PACL)storage;
    SECURITY_DESCRIPTOR sd;
    assert(InitializeAcl(acl, sizeof storage, ACL_REVISION));
    assert(AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS, owner));
    assert(InitializeSecurityDescriptor(&sd, SECURITY_DESCRIPTOR_REVISION));
    assert(SetSecurityDescriptorDacl(&sd, TRUE, acl, FALSE));
    WinInfo info;
    assert(!win_create(win_roots[0], L"mixed", 0, 0, NULL, &h, &info));
    CloseHandle(h);
    assert(!win_create(win_roots[0], L"next", 0, WIN_ALL, &sd, &competing, &info));
    WinSecurity before = {0}, after = {0};
    assert(win_security(competing, &before, NULL) && !before.protected_acl);
    WCHAR collision[64];
    swprintf(collision, 64, L"root\\.shiki-%08lx00000001.tmp", GetCurrentProcessId());
    assert(CreateDirectoryW(collision, NULL));
    on_poll = publish_competitor;
    Context ctx = {0};
    Slot args[2] = {{0}, {.kind = TEXT, .ptr = "data", .u.len = 4}}, v = {0};
    assert(!win_file(&ctx, NULL, "Fs.replace_text", MODIFY_ROOT, "mixed", args, &v));
    assert(!on_poll && win_staging == 4 && RemoveDirectoryW(collision));
    assert(!win_existing(win_roots[0], L"mixed", READ_CONTROL | DELETE, WIN_ALL,
                         FILE_NON_DIRECTORY_FILE, 0, &h, &info));
    assert(win_security(h, &after, NULL) && after.protected_acl);
    assert(info.info.EndOfFile.QuadPart == 4);
    assert(win_equal_acl(before.acl, after.acl, 1));
    free(before.raw);
    free(after.raw);
    assert(!win_delete(h));
    CloseHandle(h);
}
static void rollback(void) {
    Context ctx = {0};
    Slot args[2] = {{0}, {.kind = TEXT, .ptr = "data", .u.len = 4}}, v = {0};
    char path[256];
    memset(path, 'a', sizeof path-1);
    path[255] = 0;
    DWORD start, end;
    assert(GetProcessHandleCount(GetCurrentProcess(), &start));
    for (int i = 0; i < 32; ++i) {
        host_stopped = 1; // first write after the exclusive create
        assert(win_file(&ctx, NULL, "Fs.write_text", CREATE_ROOT, path, args, &v));
        int found;
        assert(!files_exists(path, path, &found) && !found);
        host_stopped = 0;
        assert(!win_file(&ctx, NULL, "Fs.write_text", CREATE_ROOT, path, args, &v));
        host_stopped = 1;
        assert(win_file(&ctx, NULL, "Fs.replace_text", MODIFY_ROOT, path, args, &v));
        host_stopped = 0;
        assert(!win_file(&ctx, NULL, "Fs.replace_text", MODIFY_ROOT, path, args, &v));
        assert(!win_file(&ctx, NULL, "Fs.remove", MODIFY_ROOT, path, args, &v));
    }
    assert(GetProcessHandleCount(GetCurrentProcess(), &end) && start == end);
    puts("cancelled creates, atomic replacement, 255-unit names and handle counts passed");
}
int main(void) {
    assert(CreateDirectoryW(L"root", NULL) && CreateDirectoryW(L"outside", NULL));
    HANDLE canary = CreateFileW(L"outside\\keep", GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    assert(canary != INVALID_HANDLE_VALUE);
    CloseHandle(canary);
    grants.unified = 7;
    grants.limit = 4096;
    for (int i = 0; i < ROOTS; ++i) assert(open_root(i, "root"));
    convert(IO_REPARSE_TAG_MOUNT_POINT);
    lx_link();
    replacement_acl();
    rollback();
    puts("junction conversion and LX_SYMLINK passed");
    if (getenv("SHIKI_REQUIRE_SYMLINKS")) require_symlinks();
    if (CreateSymbolicLinkW(L"root\\sym", L"..\\outside", 3)) {
        HANDLE file;
        WinInfo info;
        assert(win_existing(win_roots[0], L"sym", FILE_TRAVERSE, WIN_RW,
                            FILE_DIRECTORY_FILE, 0, &file, &info));
        assert(RemoveDirectoryW(L"root\\sym"));
        assert(CreateSymbolicLinkW(L"root\\sym", L"..\\outside\\absent", 2));
        int found, fd;
        assert(!files_exists("sym", "sym", &found) && found);
        assert(files_open("sym", "sym", &fd));
        assert(DeleteFileW(L"root\\sym"));
        convert(IO_REPARSE_TAG_SYMLINK);
        puts("symlink conversion passed");
    } else {
        DWORD e = GetLastError();
        fprintf(stderr, "real symlink unavailable (Win32 %lu)\n", e);
        assert(e == ERROR_PRIVILEGE_NOT_HELD && !getenv("SHIKI_REQUIRE_SYMLINKS"));
    }
    files_finish();
    assert(DeleteFileW(L"outside\\keep"));
    assert(RemoveDirectoryW(L"root") && RemoveDirectoryW(L"outside"));
}
