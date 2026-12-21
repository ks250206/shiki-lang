//! Test-only staticlib. Never compiled into a computational provider archive.
#[path = "../../include/shiki_host_v2.rs"]
pub mod abi;
use abi::*;
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicU64, Ordering::Relaxed},
};

static CREATED: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static ACCEPTED: AtomicU64 = AtomicU64::new(0);
static RETURNED: AtomicU64 = AtomicU64::new(0);

struct Pending(Buffer);

// SAFETY: successful submit transfers exclusive access and a thread-safe
// deallocator. A borrowed Buffer descriptor alone is never Send.
unsafe impl Send for Pending {}

impl Drop for Pending {
    fn drop(&mut self) {
        // All terminal paths extract Pending before calling foreign code.
        if let Some(release) = self.0.release {
            unsafe { release(self.0.data, self.0.len) };
            RETURNED.fetch_add(1, Relaxed);
        }
    }
}

#[derive(Default)]
struct Resource {
    value: u8,
    closed: bool,
    ticket: u64,
    pending: Option<Pending>,
}

impl Drop for Resource {
    fn drop(&mut self) {
        RELEASED.fetch_add(1, Relaxed);
    }
}

struct Entry {
    generation: u32,
    resource: Option<Box<Resource>>,
}

// A bounded table also lets the client exercise exhaustion and rollback.
static TABLE: Mutex<[Entry; 4]> = Mutex::new(
    [const {
        Entry {
            generation: 0,
            resource: None,
        }
    }; 4],
);

fn table() -> MutexGuard<'static, [Entry; 4]> {
    TABLE.lock().unwrap_or_else(|err| err.into_inner())
}

fn lookup(entries: &mut [Entry], handle: Handle) -> Option<&mut Entry> {
    let index = (handle as u32).checked_sub(1)?;
    let entry = entries.get_mut(index as usize)?;
    (entry.generation == (handle >> 32) as u32 && entry.resource.is_some()).then_some(entry)
}

fn open(entries: &mut [Entry], handle: Handle) -> Result<&mut Resource, u32> {
    let resource = lookup(entries, handle)
        .and_then(|e| e.resource.as_deref_mut())
        .ok_or(INVALID)?;
    if resource.closed {
        Err(CLOSED)
    } else {
        Ok(resource)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_check_abi(expected: u32) -> u32 {
    if expected == shiki_host_v2_abi_version() {
        OK
    } else {
        VERSION
    }
}

/// # Safety
/// Non-null out must point to writable, aligned storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_test_counts(out: *mut TestCounts) -> u32 {
    if out.is_null() {
        return ARGUMENT;
    }
    unsafe {
        out.write(TestCounts {
            created: CREATED.load(Relaxed),
            released: RELEASED.load(Relaxed),
            accepted: ACCEPTED.load(Relaxed),
            returned: RETURNED.load(Relaxed),
        })
    };
    OK
}

/// # Safety
/// Non-null out must point to writable, aligned storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_test_create(fail_after_init: u32, out: *mut Handle) -> u32 {
    if out.is_null() {
        return ARGUMENT;
    }
    unsafe { out.write(0) };
    let resource = Box::<Resource>::default();
    CREATED.fetch_add(1, Relaxed);
    if fail_after_init != 0 {
        return FAILED;
    }
    for (index, entry) in table().iter_mut().enumerate() {
        // Retire exhausted generations permanently instead of wrapping.
        if entry.resource.is_none() && entry.generation != u32::MAX {
            entry.generation += 1;
            entry.resource = Some(resource);
            unsafe { out.write((u64::from(entry.generation) << 32) | (index as u64 + 1)) };
            return OK;
        }
    }
    BUSY
}

/// # Safety
/// Non-null dst and written must be disjoint writable regions of the stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_test_read(
    handle: Handle,
    dst: *mut u8,
    capacity: u64,
    written: *mut u64,
) -> u32 {
    if written.is_null() {
        return ARGUMENT;
    }
    unsafe { written.write(0) };
    if dst.is_null() || capacity == 0 || capacity > isize::MAX as u64 {
        return ARGUMENT;
    }
    let mut entries = table();
    let r = match open(&mut *entries, handle) {
        Ok(r) => r,
        Err(status) => return status,
    };
    unsafe {
        dst.write(r.value);
        written.write(1);
    }
    OK
}

/// # Safety
/// Pass a disjoint writable ticket and initialized buffer with exclusive,
/// transferable storage and a non-unwinding release callback (ADR 0349).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_test_submit(
    handle: Handle,
    buffer: *mut Buffer,
    ticket: *mut u64,
) -> u32 {
    if ticket.is_null() {
        return ARGUMENT;
    }
    unsafe { ticket.write(0) };
    let Some(buffer) = (unsafe { buffer.as_mut() }) else {
        return ARGUMENT;
    };
    if buffer.data.is_null()
        || buffer.len == 0
        || buffer.len > isize::MAX as u64
        || buffer.release.is_none()
    {
        return ARGUMENT;
    }
    let mut entries = table();
    let r = match open(&mut *entries, handle) {
        Ok(r) => r,
        Err(status) => return status,
    };
    if r.pending.is_some() || r.ticket == u64::MAX {
        return BUSY;
    }
    r.ticket += 1;
    r.pending = Some(Pending(std::mem::take(buffer)));
    ACCEPTED.fetch_add(1, Relaxed);
    unsafe { ticket.write(r.ticket) };
    OK
}

fn finish(handle: Handle, ticket: u64, complete: bool) -> u32 {
    let mut entries = table();
    let r = match open(&mut *entries, handle) {
        Ok(r) => r,
        Err(status) => return status,
    };
    if ticket == 0 || ticket > r.ticket {
        return ARGUMENT;
    }
    if ticket != r.ticket {
        return FINISHED;
    }
    let Some(pending) = r.pending.take() else {
        return FINISHED;
    };
    if complete {
        // The provider still owns this nonempty allocation under the lock.
        r.value = unsafe { pending.0.data.read() };
    }
    drop(entries);
    drop(pending);
    OK
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_test_complete(handle: Handle, ticket: u64) -> u32 {
    finish(handle, ticket, true)
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_cancel(handle: Handle, ticket: u64) -> u32 {
    finish(handle, ticket, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_close(handle: Handle) -> u32 {
    let mut entries = table();
    let Some(r) = lookup(&mut *entries, handle).and_then(|e| e.resource.as_deref_mut()) else {
        return INVALID;
    };
    r.closed = true;
    let pending = r.pending.take();
    drop(entries);
    drop(pending);
    OK
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_release(handle: Handle) -> u32 {
    let mut entries = table();
    let Some(entry) = lookup(&mut *entries, handle) else {
        return INVALID;
    };
    let resource = entry.resource.take();
    drop(entries);
    drop(resource);
    OK
}
