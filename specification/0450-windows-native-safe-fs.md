# ADR 0450 — Windows Native Core file access through directory handles

2026-12-27 · [Issue #822](https://github.com/ks250206/shiki-lang/issues/822) · v0.14.0 / 14.4 · Epic #818

**Design approved** after three security review rounds at `b1f2bc71`.
The [Windows backend](../crates/shiki-rt/c/host_files_windows.c) implements
the decision. The [directory handle tests](../crates/shiki-rt/tests/windows_files.c)
require real symlink conversion in the Windows CI job before the Native
Core acceptance suites run.

## Decision and boundary

Choose **A**, a small Windows backend inside the existing C user host.
A grant identifies a directory object. Every guest lookup takes a handle
to an already authorized directory and exactly one checked component.
Each mutation operates on the acquired object or inserts a single name
in a held parent. Keep ancestors open through the last namespace operation.
After open, a published stream holds an object capability.

At the [#821 baseline](0449-windows-native-basic-hosts-and-net-ci.md),
[host_files.c](../crates/shiki-rt/c/host_files.c) accepts only a read
root on Windows. `open_guest` joins strings, calls `CreateFileW`, then
checks `GetFinalPathNameByHandleW`. A create or truncate can already have
changed another directory by that point. A separate preflight followed
by a full-path open has the same problem. Retire that path for reads too.
No guest operation falls back to a path-based Win32 call.

| Alternative | Consequences |
| --- | --- |
| A. `NtCreateFile` relative to `OBJECT_ATTRIBUTES.RootDirectory` | Keep grants, file descriptors, stream buffers and cleanup in one runtime. Audit the NT declarations, handle lifetimes, sharing and status translation here. Ordinary Fs programs still need no Rust archive. |
| B. Reuse `cap-std` in the Rust host provider | The [interpreter](../crates/shiki-interpreter/src/host/files.rs) uses `Dir::open_ambient_dir` at policy load, clones a unified grant and implements inspection, link checks, replacement and temp tracking around `Dir`. Those policies would also have to be ported. The locked `cap-primitives` 4.0.3 Windows backend uses parent resolution plus `concatenate` and `std::fs::rename` in `rename_unchecked`. Reuse alone does not establish the one-component NT contract. |

The [host provider](../crates/shiki-host-providers/Cargo.toml) has no
`cap-std` dependency. Adding a direct edge changes the root `Cargo.lock`
even though `cap-std` 4.0.3 is already locked for the interpreter. B also
needs an archive for Fs-only binaries, a new private interface for errors,
ownership and cancellation, or a second implementation for standalone
builds. The existing codec callback already reaches the C file writer.

Keep Runtime ABI v4, [Host ABI v2](0349-host-provider-abi-v2.md), provider
symbols, handle encoding, Core signatures and record layouts unchanged.
No Stage 2 `compiler/*.shiki` edits (Core instance delta 0), frozen Stage 0
edits, root lockfile edits or machine-specific identifiers in diagnostics,
fixtures or evidence. Scope is Windows MSVC Native Core user programs.
The bootstrap bridge, JIT and POSIX host retain their current behavior.

## Windows evidence and API choice

Small disposable probes on x64 Windows build 26300, local NTFS, used
synchronous handles in a fresh temporary tree. All probe entries were
removed. These observations constrain the design, and cover only that
configuration.

| Probe | Observed result |
| --- | --- |
| Open a child directory with `FILE_READ_ATTRIBUTES + SYNCHRONIZE` and share read/write only, then rename it from a second open | Rename succeeded. Adding `FILE_TRAVERSE` or `FILE_LIST_DIRECTORY` blocked rename with Win32 32. An attributes-only open is insufficient to pin an ancestor. |
| Open one component with `OBJ_DONT_REPARSE` and `FILE_OPEN_REPARSE_POINT` | Both directory and junction opens succeeded. `FileAttributeTagInfo` gave `0x10` and `0x410` respectively, with tag `0xa0000003` for the junction. Check the returned object even on success. |
| Request a fresh directory cursor on the root | `ReOpenFile` returned Win32 5. Relative `NtCreateFile` with a zero-length name succeeded and `FileIdBothDirectoryRestartInfo` returned entries. A literal dot returned `STATUS_OBJECT_NAME_INVALID`. |
| Rename an open source across sibling directories using a destination handle and leaf | `SetFileInformationByHandle(FileRenameInfo)` returned 87. `NtSetInformationFile(FileRenameInformation)` succeeded, including separate same-parent and cross-parent replacement trials. |
| Hold the target open for data read without delete sharing | Ordinary replacement failed with `STATUS_ACCESS_DENIED`. Even `FileRenameInformationEx` with POSIX replacement returned `STATUS_SHARING_VIOLATION`. A target guard cannot be assumed compatible with commit. |
| Create a file with write and delete access, sharing read only | A reader needed delete sharing too. Handle disposition followed by close removed the created name. Another hard link could still be made while the file was open. |

Round 1 review on the same NTFS configuration established three further
constraints. These are observations rather than guarantees of all Windows
filesystems.

- A second handle could convert an empty pinned directory into a junction.
  Subsequent file and directory creation and rename into that handle
  (classes 10 and 65) failed with `0xC0000280`. Conversion of a nonempty
  directory failed with Win32 145. Symlink-tag conversion remains untested
  because the runner lacked the privilege (1314).
- Classic rename failed with an open, delete-sharing reader and for a
  directory over an empty directory. Classic disposition delayed name
  reuse and could not delete a read-only file. POSIX semantics passed
  those cases, including immediate recreation after closing the deleting
  handle. Read-only replacement still failed with `0xC0000022`.
- A WOF-compressed file appeared as a regular file (`0x20`). AppExecLink
  exposed a reparse tag. The probe did not exercise a cloud placeholder.

The x64 SDK 10.0.26100 import library exports `NtCreateFile`,
`NtSetInformationFile` and `RtlNtStatusToDosError`. The
[object linker](../crates/shiki-cli/src/backend/object.rs) supplies
`-lntdll` with archives. Add `#pragma comment(lib, "ntdll.lib")` under
the MSVC user-host guard alongside the existing library directives for
the standalone path. Use `winternl.h` with the runtime's SDK type guards.
The user header omits the set declaration and the extended
[information classes](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ne-wdm-_file_information_class).
Use a private NTAPI declaration and private constants for classes 64 and
65. Zero the naturally aligned rename buffer, use a 32-bit `Flags` field
and assert offsets against `FILE_RENAME_INFO`. Define private prefixed
`NTSTATUS` constants from the SDK `ntstatus.h` values, including the
codes below. `windows.h` and `winternl.h` alone omit some names.
No kernel headers, syscall numbers or new public ABI.

```c
NTSTATUS NTAPI NtCreateFile(PHANDLE, ACCESS_MASK, POBJECT_ATTRIBUTES,
    PIO_STATUS_BLOCK, PLARGE_INTEGER, ULONG, ULONG, ULONG, ULONG, PVOID, ULONG);
NTSTATUS NTAPI NtSetInformationFile(HANDLE, PIO_STATUS_BLOCK, PVOID, ULONG,
    FILE_INFORMATION_CLASS);
BOOL WINAPI GetFileInformationByHandleEx(HANDLE, FILE_INFO_BY_HANDLE_CLASS,
    LPVOID, DWORD);
```

Use the [NT open contract](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntcreatefile)
and [object attributes](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_object_attributes).
Use [NT set](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntsetinformationfile)
for [relative rename](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information),
[extended disposition](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddk/ns-ntddk-_file_disposition_information_ex)
and [Win32 query](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfileinformationbyhandleex)
for attributes, enumeration and identity.

## Authority and traversal

1. Trust the operator's policy and location. Resolve relative roots against
   the policy directory. Only during startup, follow operator-root links
   with `CreateFileW`, `OPEN_EXISTING` and `FILE_FLAG_BACKUP_SEMANTICS`.
   Pin and inspect the final directory handle for the run. Check the actual
   target is a local disk directory, including after redirection. Reject
   remote, UNC, device and drive-relative roots. Query the final volume
   with `GetVolumeInformationByHandleW`. Require local NTFS for create,
   modify or temp authority, reporting `Windows file mutation requires local NTFS`
   on policy failure. A bad root releases all acquired handles.
   At load, allow local read-only roots whose filesystem name from
   [`GetVolumeInformationByHandleW`](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationbyhandlew)
   is NTFS or ReFS (case-insensitive). Use the same no-follow guest walk
   for both. On ReFS also compare the opened handle's
   normalized volume and complete root components with the granted root
   before returning data. For an unknown or unsupported filesystem,
   fail policy load with `Windows read root lacks safe handle support`.
   Document this read-only compatibility limit in the release notes.
2. In [load_grants](../crates/shiki-rt/c/host_ops.c), open `files.root`
   once and borrow the same handle for just the bits in `files.allow`.
   Keep legacy `read_root`, `create_root` and `modify_root` independent,
   even for equal spellings. Never combine the two policy forms. Enforce
   [ADR 0068](0068-unified-file-root.md) and the [policy parser](../crates/shiki-rt/c/host_policy.c).
   A capability does not imply any other grant.
3. Validate the entire guest input before side effects, including both
   rename operands, `files.temp` and generated leaves. Retain `host_path`
   and `relative_path`, then apply the Windows rules below. Convert strictly
   with `MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, ...)`. Check
   sizes before allocation or narrowing. Each nonempty `UNICODE_STRING`
   names one component, at most 255 UTF-16 units on NTFS. Lengths count
   bytes, excluding any terminator. No normalization or truncation by Win32.
4. Supply a non-inheritable parent handle, `OBJ_CASE_INSENSITIVE |
   OBJ_DONT_REPARSE` and `FILE_SYNCHRONOUS_IO_NONALERT |
   FILE_OPEN_REPARSE_POINT`. Request `SYNCHRONIZE | FILE_READ_ATTRIBUTES`
   plus the operation's rights. For each ancestor use `FILE_OPEN`,
   `FILE_DIRECTORY_FILE`, `FILE_TRAVERSE` and share read/write without
   `FILE_SHARE_DELETE`. Keep the chain, including both chains for rename.
   Require `FILE_OPENED` for `FILE_OPEN` and `FILE_CREATED` for `FILE_CREATE`.
   Never use overwrite, supersede or open-if dispositions.
   Check `GetFileType == FILE_TYPE_DISK`, `FileAttributeTagInfo` and
   `FileStandardInfo` on each acquired handle. Reject type mismatches,
   failed inspection and delete-pending objects except for the unlinked
   NTFS read handle described under replacement. Reject every visible
   reparse point except the final inspection and cleanup cases below.
   A collision never authorizes an overwrite open.
5. Follow ordinary Windows case lookup with the filesystem's per-directory
   rules. Never fold paths to infer identity or containment. Use volume and
   `FileIdInfo` for object comparisons, including aliases and short names.
   Use exact normalized guest spelling for temporary registration.
   Release owned handles in reverse order on every exit. Release the
   walk once a stream owns its checked file handle. Published readers
   and writers share delete and continue on the same object after a
   rename or unlink. Never reopen by ID, final path or cached check.

**Why this confines mutations.** Each step selects one name from a
granted or already checked directory. No intermediate name is left for
the OS to follow. A pinned ancestor resists rename. However, sharing
does not block `FILE_WRITE_ATTRIBUTES`. A checked empty directory can
become a junction **in place** between inspection and use. Rechecking
its attributes alone would leave the same race. NTFS refused the
relative operations through that converted handle with
`STATUS_REPARSE_POINT_NOT_RESOLVED`, even without `OBJ_DONT_REPARSE`.
This behavior is essential for rename because `NtSetInformationFile`
has no such object flag for the destination. Require the conversion tests
below before enabling mutations. Propagate refusal without a path retry.

Existing data is opened without truncation and written by handle.
Exclusive creation inserts one name in the held parent or fails.
Rename changes a directory entry without writing through a destination
link. Authority attaches to the opened object for the life of a stream.
As on POSIX, hard links are valid for reads, replace, rename and remove.
Renaming, unlinking or replacing one name leaves other links intact.
Append and `write_at` change the underlying file, visible through all
aliases. No link-count test can prevent a later link. Operators requiring
exclusive visibility must restrict external linking and movement via ACLs.

## Attack and boundary matrix

Apply these cases to reads, writes, both sides of rename, temp creation
and cleanup, and file-backed streams. Denial must leave outside sentinels
and unrelated in-root names unchanged.

| Input or event | Required behavior |
| --- | --- |
| Empty string, NUL, invalid encoding, `..` anywhere as a component | Reject before simplification. Preserve `.hidden` and `a..b`. Collapse repeated internal `/` and skip literal `.` while retaining final slash and dot intent. |
| `/x`, `\x`, `C:x`, `D:\x`, `\\server\share`, `//server/share`, `\\?\`, `\\.\`, `\??\`, `foo:bar`, `foo::$DATA` | Reject a leading slash, any backslash or any colon. No current-drive, UNC, extended, device or alternate stream syntax. |
| `CON`, `NUL`, `AUX`, `PRN`, `COM1`–`COM9`, `LPT1`–`LPT9`, `CONIN$`, `CONOUT$` | Reject each [reserved stem](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file) case-insensitively, including superscript ¹/²/³ for COM/LPT, extensions and spaces before the first dot. Apply to every component, including a generated temp name such as `COM` plus serial 1. Consume that serial and retry. |
| Trailing ASCII space or dot, controls, `< > " \| ? *`, oversized component | Reject without trimming, escaping or retrying a shortened spelling. Preserve valid Unicode. |
| `.`, `./`, `name/`, `name/.` | Root inspection is allowed with read. Never create, delete, replace or rename the granted root. A trailing slash requires a directory. A final dot cannot be a creation, removal or rename leaf. |
| Symlink, NTFS junction, mount point, unknown reparse tag, dangling link, link to another granted directory | Deny intermediate reparses, data opens, listing through the link, directory-required endings and direct mutation. Inspect an unsuffixed leaf itself for `Fs.exists` and `Fs.metadata`. A parent list can report its name. Temp cleanup may unlink the entry by handle without descending. |
| Empty pinned parent converted in place to a junction or symlink | Pinning cannot prevent conversion. Require NTFS refusal through that handle for create, mkdir, rename and temp creation. No retry by name. |
| Parent or leaf swapped during lookup, short-name alias, sibling with a common prefix, different grants, hard link | Keep the checked chain, validate the actual object, never compare string prefixes. Test both pre-open substitution and a rename attempt after parent acquisition. Check hard-link alias behavior and deny all grant mismatches. |
| Short write, disk full, allocation, cancellation, failed flush or commit, same-name substitution | Close exactly once. Dispose only of newly created output the runtime still owns. Never delete by a remembered path after an error. Keep the old destination on failed replacement. |

## Dispatch, rights and behavior

Expose the following **16** existing rows in the C host table and the
`op_create`, `op_modify`, `op_temporary` and `host_file` dispatch paths
together. Keep POSIX headers and implementations guarded. Only then drop
the Fs arm of [`posix_host`](../crates/shiki-interpreter/src/native_codegen/mod.rs).
Keep `USER_HOST` membership and signature validation. `Process` and `Signal`
still produce `SHK-B001` on Windows. No new archive operations or compiler
lowering are needed.

| Table grant | Newly enabled operations | Contract |
| --- | --- | --- |
| READ | `Fs.list`, `Fs.metadata` | Read root only, including inspection of the root. |
| CREATE | `Fs.create_dir`, `Fs.write_text`, `Fs.write_bytes`, `Fs.create_writer` | Create root only. `FILE_CREATE`, directory or non-directory as requested. No implicit parent creation. |
| MODIFY | `Fs.append_text`, `Fs.append_writer`, `Fs.write_at` | Existing regular file in modify root, `FILE_OPEN`. No create, truncate or sparse gap. |
| MODIFY | `Fs.remove`, `Fs.rename` | Existing file or directory. Both rename operands resolve under modify root. |
| SELF | `Fs.replace_text`, `Fs.replace_bytes` | Require modify. Absence additionally requires create on the same unified grant. |
| SELF | `Fs.create_temp_file`, `Fs.create_temp_dir`, `Fs.remove_temp` | Require unified `files.temp` and modify. Creation also requires create. Removal requires this run's registration. |

Keep `Fs.exists`, `Fs.read_text`, `Fs.read_bytes`, `Fs.open_reader`,
`Fs.lines` and `Fs.csv` on the new read walk. `Fs.next`, `Fs.close`,
`Fs.next_record`, `Fs.close_records`, `Fs.read_at`, `Fs.seek` and
`Fs.position` continue to use the acquired resource. A data reader needs
`FILE_READ_DATA` and shares read/write/delete so it can observe an open
writer after flush. Independent opens have independent cursors.

### Open access and sharing

Every `NtCreateFile` row below includes `SYNCHRONIZE` and
`FILE_READ_ATTRIBUTES`, synchronous non-alert I/O and open-reparse-point
as above. Access lists the additional rights. RW means `FILE_SHARE_READ`
and `FILE_SHARE_WRITE`. RWD adds `FILE_SHARE_DELETE`. Open and Create
mean `FILE_OPEN` and `FILE_CREATE`. D adds `FILE_DIRECTORY_FILE`,
F adds `FILE_NON_DIRECTORY_FILE` and either leaves the type flag clear.
Inspect type before any data or mutation. Only the trusted startup open
follows links.

| Operation or role | Additional access | Share | Disposition | Type |
| --- | --- | --- | --- | --- |
| Operator root (Win32, full access mask shown) | `FILE_READ_ATTRIBUTES`, `FILE_TRAVERSE`, `SYNCHRONIZE` | RW | `OPEN_EXISTING` | backup semantics, verify D |
| Walk to parent | `FILE_TRAVERSE` | RW | Open | D |
| `Fs.exists` | none | RWD | Open | either |
| `Fs.metadata` | none | RWD | Open | either |
| `Fs.list` | `FILE_LIST_DIRECTORY` | RW | Open | D |
| `Fs.read_text` | `FILE_READ_DATA` | RWD | Open | F |
| `Fs.read_bytes` | `FILE_READ_DATA` | RWD | Open | F |
| `Fs.open_reader` | `FILE_READ_DATA` | RWD | Open | F |
| `Fs.lines` | `FILE_READ_DATA` | RWD | Open | F |
| `Fs.csv` | `FILE_READ_DATA` | RWD | Open | F |
| `Fs.create_dir` | `FILE_TRAVERSE`, `DELETE` | RW | Create | D |
| `Fs.write_text` | `FILE_WRITE_DATA`, `DELETE` | none | Create | F |
| `Fs.write_bytes` | `FILE_WRITE_DATA`, `DELETE` | none | Create | F |
| `Fs.create_writer` | `FILE_WRITE_DATA`, `DELETE` | RWD | Create | F |
| `Fs.append_text` | `FILE_APPEND_DATA` | RWD | Open | F |
| `Fs.append_writer` | `FILE_APPEND_DATA` | RWD | Open | F |
| `Fs.write_at` | `FILE_WRITE_DATA` | RWD | Open | F |
| `Fs.remove` | `DELETE` | RWD | Open | either |
| `Fs.rename` source inspection | none | RWD | Open | either |
| `Fs.rename` source commit | `DELETE` | RWD | Open | either |
| `Fs.rename` destination inspection | none | RWD | Open | either |
| `Fs.replace_text` target | `READ_CONTROL` | RWD | Open | F |
| `Fs.replace_bytes` target | `READ_CONTROL` | RWD | Open | F |
| Replacement sibling | `FILE_WRITE_DATA`, `DELETE`, `READ_CONTROL` | RWD | Create | F |
| Existing temp area | `FILE_TRAVERSE` | RW | Open | D |
| New temp area | `FILE_TRAVERSE`, `READ_CONTROL`, `DELETE` | RW | Create | D |
| `Fs.create_temp_file` | `FILE_WRITE_DATA`, `DELETE`, `READ_CONTROL` | RW | Create | F |
| `Fs.create_temp_dir` | `FILE_TRAVERSE`, `DELETE`, `READ_CONTROL` | RW | Create | D |
| `Fs.remove_temp` and child inspection | none | RWD | Open | either |
| Temp file or link deletion | `DELETE` | RWD | Open | either |
| Temp directory deletion | `DELETE`, `FILE_LIST_DIRECTORY`, `FILE_TRAVERSE` | RW | Open | D |

Use the same table for shutdown cleanup. Revalidate ID, type and tag
after opening for deletion. For a real directory enumerate through the
deleting handle and retain it through descent. For a file, sharing delete
allows cleanup even while a create writer holds `DELETE`. Reader cursor
operations, writer spills and codec callbacks reuse the resource handle.

Serialize guest walks from the first component through handle acquisition
and any namespace change with `host_lock`. Release transient `DELETE`
handles before unlocking. This avoids a sharing violation (`0xC0000043`)
when a guest walks a directory another guest is moving or deleting. Persistent
file writers share delete. Only replacement retries transient commit
conflicts as described below. Never call a provider while holding this lock.

### Inspection

Follow the [file guide](../docs/src/content/docs/guide/files.md) for a leaf
without a directory suffix. Open the leaf itself without following it.
`Fs.exists` returns true even for a dangling link. For a visible reparse
point, `Fs.metadata` reports `symlink` when `ReparseTag & 0x20000000` is
nonzero (name surrogate, including junctions) and `other` for all other
tags. Size and time come from the leaf handle. A trailing slash or final
dot requires a real directory, so both operations reject a link there.

Filters may disguise WOF or OneDrive placeholders as ordinary files.
Classify the attributes the process sees. Reading a disguised file can
trigger hydration or a download. The visible-tag checks provide no
offline guarantee.


Use a fresh directory open with `FILE_LIST_DIRECTORY` for each list.
For the already resolved root only, issue `NtCreateFile` with that handle
as `RootDirectory`, an internal zero-length `UNICODE_STRING`, `FILE_OPEN`
and the same directory checks. Require the original volume and ID.
This selects no child and never accepts an empty guest path. A duplicate
sharing the original enumeration cursor is insufficient.
Call `GetFileInformationByHandleEx` with `FileIdBothDirectoryRestartInfo`
then `FileIdBothDirectoryInfo` through `ERROR_NO_MORE_FILES`. Bound and
validate each `NextEntryOffset` and counted `FileNameLength`. Skip only
`.` and `..`, convert strictly to UTF-8, sort by UTF-8 bytes and reject
entry 16,385 or an invalid name without returning a partial list.

For `FileMetadata` keep physical order `kind, size, modified_ms` and
the existing display descriptor. For ordinary entries report `file` or
`directory`. For all kinds use checked `FileStandardInfo.EndOfFile`
and `FileBasicInfo.LastWriteTime` converted
from 100 ns ticks by subtracting 116444736000000000 then dividing by
10000 with signed truncation toward zero. Check range before conversion.

### Data and publication

- Check the existing `host_data` and text rules before creation.
  `file_limit` is 1 byte through 64 MiB, default 4 MiB. Byte arrays have
  the additional 16 MiB ceiling, values 0 through 255. Read chunks follow
  `min(file_limit, 16 MiB)`. Charge bytes, including buffered bytes, with
  checked arithmetic. Reject a zero-progress write and loop on short writes.
- Append through `FILE_APPEND_DATA` without `FILE_WRITE_DATA` using
  kernel append semantics. Report incompatible opens as sharing
  errors. Serialize size check and write across guest writers under
  `host_lock`. Query current size before accepting and spilling a buffer.
  Bound append by size plus pending bytes and ordinary output by
  `max(size, position + pending)`.
- [`write_at`](0381-file-random-access.md) uses its own synchronous
  `FILE_WRITE_DATA` handle, `host_position(0, offset, size)`,
  `SetFilePointerEx` and `WriteFile`. Accept offsets 0 through EOF even
  for empty input. Enforce the payload limit and check the resulting end
  against `file_limit` only for growth. In-place append and patch failures
  may leave a written prefix. Never remove or truncate a pre-existing file.

### Removal, rename and replacement

Use `NtSetInformationFile` with the two extended classes below. Fail
closed if they are unavailable. There is no fallback to classic classes,
delete-then-move or a cross-volume copy.

**Removal.** Set `FileDispositionInformationEx` (64) on the checked
`DELETE` handle with `FILE_DISPOSITION_INFORMATION_EX.Flags` equal to
`FILE_DISPOSITION_DELETE | FILE_DISPOSITION_POSIX_SEMANTICS |
FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE` (0x13). Close the deleting
handle to release the name immediately. Old readers retain the old data.
This applies to read-only files, owned output rollback and temp cleanup.
Ordinary removal never recurses.

**Rename.** Use `FileRenameInformationEx` (65) on the open source.
Pass `FILE_RENAME_INFORMATION.RootDirectory` equal to the held destination
parent and a single checked leaf with `FileNameLength` in bytes. Check
offset plus byte count for overflow and allocate at least the structure
size. Set `FILE_RENAME_POSIX_SEMANTICS` (0x02). Add
`FILE_RENAME_REPLACE_IF_EXISTS` (0x01) only after inspecting an existing
compatible destination. A racing insertion wins on the missing branch.
Reject visible reparse targets, type mismatches, cross-volume moves and
read-only replacement. Never set `FILE_RENAME_IGNORE_READONLY_ATTRIBUTE`.
A directory may replace an empty directory. Let NTFS reject a nonempty one.

- Validate both operands and inspect with delete sharing before handling
  aliases. The same parent ID and exact leaf after normalization is a
  successful no-op for an existing valid source.
- In a case-insensitive directory perform a case-only change (`foo` to
  `FOO`) through class 65 with `FILE_RENAME_REPLACE_IF_EXISTS` after
  verifying the alias. Without it NTFS returns `0xC0000035`. In a
  case-sensitive directory treat the names as distinct entries. Two
  different hard-link names for the same object are a successful no-op,
  leaving both names. Compare volume and file IDs, including parent IDs.
- Reject moving a directory into itself or a descendant by comparing
  its ID with every destination ancestor. Perform this walk before
  acquiring source `DELETE` access to avoid a conflict with the walk
  itself. Revalidate the opened source against the inspected object.

**Replacement.** Under modify, authorize the target before staging.
Require create on the same unified grant for absence. Reject an existing
`FILE_ATTRIBUTE_ENCRYPTED` target before staging, so an EFS file cannot
become plaintext. Read raw descriptors by handle with
[`GetKernelObjectSecurity`](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-getkernelobjectsecurity)
and `READ_CONTROL`. In the review probes `GetSecurityInfo` reported
inherited DACLs as protected after a move. A DACL supplied to
`NtCreateFile` displaced inheritance. Use this sequence without `WRITE_DAC`.

- For a protected target supply its protected DACL directly. A missing
  target uses normal parent inheritance.
- For an unprotected target create the sibling with a `NULL` security
  descriptor and compare its raw DACL with the target's. Keep a match.
  On mismatch dispose of the empty sibling by handle, then exclusively
  recreate it with **all** target ACEs in order as a protected DACL.
  This fallback stops inheriting later parent ACL changes.
- Before writing, verify the existing target's access rules against the
  sibling, including ACE types, principals, rights and order. Allow only
  the fallback's intentional changes to `INHERITED_ACE` and DACL protection.
  Fail closed on query, disposal, recreation or verification failure.

Create an exclusive sibling in the pinned parent, independent of
`files.temp`. Use `.shiki-<16 hex digits>.tmp` with the process ID in
the high 32 bits and a locked serial in the low 32 bits. This keeps the
name short even for a 255-unit target. Skip a candidate
equal to the requested name under filesystem lookup and retry collisions
up to 17 attempts. Share read, write and delete from creation so readers
and other publishers can open the new file between rename and close.
Keep the staging handle open, write completely and call `FlushFileBuffers`.
Sharing does not grant access beyond the DACL. Protect the directory and
staged data from untrusted writers with ACLs.

Immediately before each relative class 65 rename, reopen an existing
destination under the lock with the same no-follow and type checks.
Reject disappearance, read-only, encrypted or reparse targets, and failed
security queries. A concurrent publication can change the file ID. Accept
the newly inspected ID when attributes, raw DACL and protection match.
Use that ID for temp bookkeeping. On a DACL or protection change, dispose
of the sibling by handle and start authorization and staging again. Do
the same if a create-only rename collides with a newly arrived file.
Allow at most three staging rounds. Fail on other attribute changes.

Retry a rename returning `0xC0000043` or `0xC0000022` at most four times
after waits of 1, 2, 4 and 8 ms, repeating inspection and cancellation
checks each time. On failure dispose only of the owned sibling. Never
unlink after commit. Atomic publication does not promise power-loss durability.

In concurrent NTFS probes a regular-file open occasionally reported a
missing name during replacement. A successful open could also show
`DeletePending` in the subsequent standard information query. With
continuous publication, even 16 consecutive reopens acquired different
files whose final link had already been removed by inspection time.
For a successful NTFS data read open only, the handle is the snapshot
from the instant of open. Allow that handle to remain readable after
unlink if the link count is zero, the checked object is a regular disk
file without a reparse point and the handle has no mutation rights.
This is the same lifetime as an open reader across replacement. No
pending object authorizes mutation, traversal or a new name lookup by ID.

For data reads and replacement inspections only, repeat a missing
single-component open or a rejected pending handle at most four times
against the same pinned parent, with all no-follow checks. Yield on a
missing name. Close a rejected handle and apply the same bounded backoff
as for rename. Never interpret a pending status as absence. A persistent
missing name still requires create permission for initial replacement
and aborts an existing-target commit.

**Limit of the guarantee.** NT rename has no compare-by-target-ID or
replace-only-if-present flag. Even an open inspection handle sharing
delete allows external substitution. As with POSIX `renameat`, authorize
existence for modify-only replacement at the checked open. An external
writer can change the destination entry between inspection and commit.
The rename affects only that name in the held parent and never writes
through a substituted link. If policy requires identity or existence at
commit against external writers, exclude them by directory ACL or deny
the operation. The runtime lock serializes only this run's tasks.

### Resources, streams and partial outputs

Use the existing [resource table](../crates/shiki-rt/c/host_resources.c)
and [stream contract](0082-io-udp-glob.md). On successful
`_open_osfhandle` with binary mode and appropriate direction, the CRT
owns the handle. On failure the caller still owns it. `host_open` consumes
an fd even when allocation fails. Keep a cleanup duplicate of a new
output handle until registration succeeds, or reserve the row first.
Use `_get_osfhandle` only as a borrow. Do not close an fd and its handle
separately. Release the walk on acquisition. No ancestor handle remains
attached to a published writer.

| Failure boundary | Cleanup |
| --- | --- |
| New one-shot write, failed writer construction or unpublished replacement | Keep delete access until success. On error, cancellation or allocation failure set disposition on the owned handle before final close. Check write, flush and close errors, preserving the first error. A failed cleanup must never trigger a path-based retry. |
| Published `FileWriter` | `Io.write` argument or size rejection leaves it usable. `Io.flush`, a full 64 KiB buffer, `Io.close` or last drop spills once. A spill failure discards the pending buffer and closes all aliases without retry. Bytes already delivered remain visible per ADR 0082. |
| Wrapped writer | [`host_streams.c`](../crates/shiki-rt/c/host_streams.c) routes `Compress.open_writer`, `Compress.write_frame` and `Compress.finish` through the existing codec path and `stream_io` callbacks as applicable. Charge the actual output at the inner writer. Never pass a path to a codec. |
| Aborted export | [ADR 0382](0382-streaming-compress-and-archive.md) requires explicit `finish`, `tar_finish` or `zip_finish`. Flush leaves the inner writer open. Close, cancellation, trap and drop never synthesize a trailer. Preserve partial public output as an incomplete stream. Use registered temp output and `defer` for an export that must disappear on abort. |

Do not hold the resource lock across a provider callback. Release wrapped
children and generation-checked aliases once, including `defer` and
`errdefer`. Preserve idempotent close and the original error on unwind.
Drain resources before temp cleanup and finally close the roots, also on
`Cli.exit` and traps. Explicit close reports errors, implicit drop is
best effort.

### Temporary entries

Follow [ADR 0081](0081-os-system-signals.md). Walk the relative area under
the unified root. Create missing directories one at a time with `FILE_CREATE`,
on collision reopen with `FILE_OPEN`. Accept any existing real directory
after the usual no-follow, type and pin checks. Leave its owner and ACL
unchanged, as for `files.temp = "."`. The operator must keep the area
private. Never use the system temp directory.

For each new area component and every temp entry explicitly set the owner
to the effective token's `TokenUser` SID at creation, even when elevated.
Supply a protected DACL (`SE_DACL_PROTECTED`) with only `FILE_ALL_ACCESS`
allow ACEs for that SID and LocalSystem (`S-1-5-18`). Directories propagate both ACEs with
`OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE`. Files use no inheritance
flags. Verify each new object's owner and DACL by handle before use.

Validate prefix and suffix (64 and 32 UTF-8 bytes, no separators, colon
or controls), then validate the assembled leaf. Reserve the registry slot
before creation. Use the shared serial from 1. Consume one attempt and
advance on a reserved DOS stem such as `COM1` or a name collision.
Other invalid names fail immediately. Allow at most 1,024 attempts and
4,096 live entries per run. Return a root-relative slash path. No random
grant or implicit read capability.

Store normalized path, volume, ID and kind under the lock. Retire the
registration on explicit removal or rename away, retaining a tombstone
for an idempotent cleanup of the old name. A successful host replacement
of a registered file updates its ID from the staging handle at commit
only if the inspected target matched the registration. A tombstone never
authorizes deletion. Consume it on `remove_temp` or reuse of the name.
Keep at most 4,096 tombstones per run, evicting the oldest first. An
evicted name is unregistered. Never evict a live entry. Do not transfer
cleanup authority to an unrelated same-name entry. For live entries rewalk,
open for delete, verify identity on that handle and delete through it.
Missing is success, an identity mismatch fails closed. Walk registered
directories bottom up with a bounded work stack, enumerating held handles
and opening each child by one component. Never follow a reparse during
cleanup. On explicit failure keep the registration for shutdown. On exit
process outstanding entries newest first, continuing after individual
errors. Locked entries or forced termination can leave residue.

### Errors

Capture `GetLastError` or the failing `NTSTATUS` immediately. Require
completed synchronous I/O and the expected open/create result. Match
the private NT status constants first. In particular,
`STATUS_FILE_IS_A_DIRECTORY` becomes generic Win32 5 and
`STATUS_REPARSE_POINT_NOT_RESOLVED` becomes 1921 under
[`RtlNtStatusToDosError`](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-rtlntstatustodoserror).
Use the existing `host_os` vocabulary with the original guest spelling
only. Never print resolved paths, policy roots or generated sibling names.

| Condition | Guest result |
| --- | --- |
| Missing grant, malformed path, root mutation | `permission denied: Fs.<operation>`, `expected a relative path inside the granted directory`, `cannot modify the granted root` respectively. Preserve SELF validation order. |
| `STATUS_OBJECT_NAME_NOT_FOUND` / `STATUS_OBJECT_PATH_NOT_FOUND`, Win32 2 / 3 | `file not found: <path>`. Only genuine absence gives `Fs.exists` → `Ok(false)` or permits the missing branch of replace. |
| `STATUS_OBJECT_NAME_COLLISION`, Win32 80 / 183, or `STATUS_FILE_IS_A_DIRECTORY` on exclusive create | `file already exists: <path>`. Generated staging and temp names skip occupied entries. A racing replacement reauthorizes as above. |
| `STATUS_FILE_IS_A_DIRECTORY` (`0xC00000BA`) on open | `is a directory: <path>`. Preserve `expected a regular file` for a failed regular-file check. |
| `STATUS_NOT_A_DIRECTORY` / `STATUS_DIRECTORY_NOT_EMPTY` | `not a directory` / `directory not empty` with the guest path. |
| `STATUS_REPARSE_POINT_NOT_RESOLVED` (`0xC0000280`, Win32 1921) / `STATUS_REPARSE_POINT_ENCOUNTERED` (`0xC000050B`) | `permission denied: <path>`, including a converted parent. |
| `STATUS_DELETE_PENDING` (`0xC0000056`) / `STATUS_CANNOT_DELETE` (`0xC0000121`) | `permission denied: <path>`. Neither counts as absence. |
| `STATUS_NOT_SAME_DEVICE` (`0xC00000D4`) | `permission denied: <path>`. No copy fallback. |
| `STATUS_OBJECT_NAME_INVALID` (`0xC0000033`) | `expected a relative path inside the granted directory`. |
| `STATUS_ACCESS_DENIED` (`0xC0000022`), `STATUS_SHARING_VIOLATION` (`0xC0000043`), failed confinement check | `permission denied: <path>`. Never interpret an unknown failure as absence. |
| Data, position, growth, listing or allocation failure | Retain the existing messages, including `byte limit exceeded`, `file would exceed N bytes`, `directory exceeds 16384 entries` and `allocation failed`. For other I/O failures report a numeric OS code and only the guest path if available. |

## Phase 2 order after approval

1. Define private NT declarations, status translation and access/share rules.
2. Implement root loading and the component walk. Migrate reads and run
   the existing Windows read tests.
3. Implement inspection and enumeration.
4. Implement creation, append, file writers and `write_at`.
5. Implement POSIX-semantics delete, rename and replacement.
6. Implement temp registration and cleanup.
7. Remove the Windows Fs build gate last, only after the conversion tests
   below pass, including the real symlink variant. Exercise the backend
   directly in the test harness while the public gate remains closed.

## Acceptance after design approval

1. Extend [windows_native_hosts](../crates/shiki-cli/tests/windows_native_hosts.rs)
   on real x64 Windows NTFS. Build with `--target native --pipeline core`
   in standalone, development-archive and embedded-archive configurations.
   Check the standalone link without either provider and the archive path
   with tasks and codecs. Verify unsupported Process and Signal still
   emit `SHK-B001` and publish no executable.
2. Exercise every table row and existing reader operation, no grants, each
   nonempty allow subset, three disjoint legacy roots with identical leaf
   names, mixed-policy rejection, malformed roots and temp, and missing
   replace with legacy roots pointing to the same directory. Compare
   [files](../crates/shiki-cli/tests/fixtures/host/files.shiki) and
   [streams](../crates/shiki-cli/tests/fixtures/host/streams.shiki) against
   the interpreter for common behavior. Assert Windows-specific denials
   independently. Check UTF-8 ordering, two concurrent lists of `.`,
   16,384/16,385 entries, size and timestamps, binary LF and Unicode.
   Check a trusted junction root, local ReFS read-only access and the
   non-NTFS mutation diagnostic. Verify a link and dangling link give
   true and `symlink`, a visible non-surrogate gives `other`, and slash
   and data opens on links fail. Test hard-link reads and alias semantics.
3. Run every attack matrix row with a separate outside directory, canary
   content and a nonexistent output. Use junctions and the `LX_SYMLINK`
   tag (`0xA000001D`) in the unprivileged baseline. Require real file
   and directory symlinks on at least one elevated or Developer Mode CI
   runner. Missing privileges there fail the gate. Check IDs, contents,
   names and absence of new files in both trees. Synchronize a second
   process at parent acquisition, before commit and during cleanup. Repeat
   with one and four workers. Test temp substitution and a reparse inside
   a registered directory. No silent fixture skips.

   **Mandatory conversion test.** After acquisition and inspection of
   an empty parent, convert that same directory in place to a junction.
   Independently exercise file creation, mkdir, class 65 rename into it
   and temp creation. Require `0xC0000280` at the NT boundary, permission
   denial at the host boundary and an unchanged outside tree. Repeat
   with a real symlink tag on the capable runner. If symlink behavior
   differs, keep the gate closed. The fallback to validate is an
   exclusively created, unshared `FILE_DELETE_ON_CLOSE` child held in
   the destination through commit to keep the directory nonempty.
   Prove that creating the guard itself cannot redirect, check cleanup
   and repeat the matrix before approval. Never assume this fallback
   is safe merely because a nonempty directory rejected conversion.

   Verify self and case-only rename, hard-link aliases, directory into
   self, directory over empty and nonempty targets, locked targets and
   cross-parent rename. Keep `Fs.lines` open across `Fs.replace_text`
   and verify old and new contents separately. Delete and recreate while
   reading, rotate an open writer, remove an open temp entry, delete a
   read-only file and reject read-only or EFS replacement. Check protected,
   inherited, mixed and moved-file DACLs, including ACE order and the
   effect of later parent ACL changes. Reuse interpreter-created and
   operator-created temp areas without changing their ACLs. Make two
   temp calls in one run and repeat elevated, checking `TokenUser` ownership
   and private DACLs on new areas and entries. Check 255-unit target names,
   reserved serial skips, directory collisions, staging collisions and
   tombstone eviction. Run concurrent text and byte replacement processes
   with a separate reader. Require complete versions, successful completion
   of every operation and no staging residue.
4. Check `file_limit` at 1, 4,096, 5,000, default and 64 MiB, invalid
   0 and over-max policies, exact and one-byte overflow, 16 MiB arrays,
   two append writers, growth versus in-place patch on an oversized file,
   negative/EOF/past-EOF offsets and short writes. Inject failure at
   allocation, fd transfer, spill, flush and rename. Assert old-or-new
   replacement contents, no owned staging residue, no deletion of a
   colliding file and the specified public stream prefix. Cover temp
   limits, normal return, `Err`, cancel, trap, `Cli.exit`, double close,
   `defer` and `errdefer` without a Process fixture. Compare
   `SHIKI_NATIVE_COUNTS` allocation/free and open/drop pairs and check
   OS handle counts over repeated runs in-process, then rename the tree.
5. Remove exactly the three Windows ignores in
   [selfhost_net streaming](../crates/shiki-cli/tests/selfhost/streaming.rs)
   from #821. Run `streaming::streams_print_what_the_interpreter_prints`,
   `streaming::errors_of_a_small_file_limit_agree` and
   `streaming::a_small_file_limit_gives_the_same_results`. Cover gzip,
   zstd, zlib, deflate, tar, tar.gz, zip, nested writers, unfinished
   streams and corrupt input. Keep the unrelated MSVC symbol-table ignore.
   Run the full `windows-host-net` command with both archive sources,
   `cargo test --locked -p shiki-cli --test windows_native_hosts --test selfhost_net -- --test-threads=4`.
6. Run POSIX regression tests and the freeze and link checks. Verify zero
   diff in Stage 2, the frozen seed and root `Cargo.lock`, unchanged ABI
   versions and no machine-specific data. Phase 1 runs only the disposable
   probes, `python scripts/check_stage0_freeze.py`,
   `python scripts/check_spec_links.py` and `git diff --check`.
