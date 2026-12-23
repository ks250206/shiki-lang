//! The memory limits of this process. They cover what no engine setting does:
//! validation and compilation of a hostile module. The helper sets them for
//! itself before it reads any input, so its parents need no platform code.
//!
//! [`Heap`] works on every system. Validation and compilation allocate there.
//! Memory that Wasmtime maps by itself is outside of it: guest memories and GC
//! heaps, which `Limits::store_bytes` bounds, and copies of compiled code. The
//! limit of the system, where one exists, covers these as well.
pub use crate::wire::MEMORY;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// The system's allocator with a ceiling on the bytes in use. Rust aborts the
/// process when an allocation fails.
pub struct Heap {
    used: AtomicUsize,
    limit: AtomicUsize,
}

impl Heap {
    pub const fn new(limit: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            limit: AtomicUsize::new(limit),
        }
    }

    pub fn limit(&self) -> usize {
        self.limit.load(Relaxed)
    }

    /// The limit never rises.
    pub fn lower(&self, limit: usize) {
        self.limit.fetch_min(limit, Relaxed);
    }

    fn take(&self, bytes: usize) -> bool {
        let limit = self.limit();
        let mut used = self.used.load(Relaxed);
        while let Some(sum) = used.checked_add(bytes).filter(|&sum| sum <= limit) {
            match self.used.compare_exchange_weak(used, sum, Relaxed, Relaxed) {
                Ok(_) => return true,
                Err(now) => used = now,
            }
        }
        false
    }

    fn give(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Relaxed);
    }

    fn allocate(&self, bytes: usize, allocate: impl FnOnce() -> *mut u8) -> *mut u8 {
        if !self.take(bytes) {
            return std::ptr::null_mut();
        }
        let block = allocate();
        if block.is_null() {
            self.give(bytes);
        }
        block
    }
}

// SAFETY: `System` does the work. A null pointer is a valid answer to every
// allocation, and leaves the block of a `realloc` as it was.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is the same.
        self.allocate(layout.size(), || unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        self.allocate(layout.size(), || unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: as above. The block came from `System`.
        unsafe { System.dealloc(block, layout) };
        self.give(layout.size());
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as above.
        let resize = || unsafe { System.realloc(block, layout, size) };
        if size > layout.size() {
            return self.allocate(size - layout.size(), resize);
        }
        let block = resize();
        if !block.is_null() {
            self.give(layout.size() - size);
        }
        block
    }
}

/// The limit that the system enforces now, which can be lower than `bytes`.
/// `None` where the system has none, so that only [`Heap`] applies.
#[cfg(windows)]
pub fn limit_memory(bytes: usize) -> std::io::Result<Option<usize>> {
    use windows_sys::Win32::System::{JobObjects::*, Threading::GetCurrentProcess};
    // SAFETY: plain calls with valid pointers. The job stays open on purpose:
    // its limits must last as long as the process.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = 1;
        info.ProcessMemoryLimit = bytes;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(Some(bytes))
}

/// `RLIMIT_DATA` counts private writable memory. `RLIMIT_AS` would also count
/// the address space that Wasmtime reserves and never uses.
#[cfg(target_os = "linux")]
pub fn limit_memory(bytes: usize) -> std::io::Result<Option<usize>> {
    // SAFETY: both calls get a valid pointer.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_DATA, &mut limit) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let bytes = (bytes as libc::rlim_t)
            .min(limit.rlim_cur)
            .min(limit.rlim_max);
        limit.rlim_cur = bytes;
        limit.rlim_max = bytes;
        if libc::setrlimit(libc::RLIMIT_DATA, &limit) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Some(bytes as usize))
    }
}

/// macOS accepts these limits but does not enforce them.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn limit_memory(_: usize) -> std::io::Result<Option<usize>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heap_has_a_ceiling() {
        let heap = Heap::new(4096);
        heap.lower(1000);
        heap.lower(2000);
        assert_eq!(heap.limit(), 1000);
        let layout = |n| Layout::from_size_align(n, 8).unwrap();
        // SAFETY: each block is used with the layout that it has at the time.
        unsafe {
            let a = heap.alloc(layout(600));
            assert!(!a.is_null());
            assert!(heap.alloc(layout(401)).is_null());
            assert!(heap.alloc_zeroed(layout(401)).is_null());
            let b = heap.alloc_zeroed(layout(400));
            assert!(!b.is_null());
            assert_eq!(std::slice::from_raw_parts(b, 400), [0; 400]);
            // A refused growth keeps the block.
            b.write_bytes(7, 400);
            assert!(heap.realloc(b, layout(400), 401).is_null());
            assert_eq!(std::slice::from_raw_parts(b, 400), [7; 400]);
            let b = heap.realloc(b, layout(400), 100);
            assert!(!b.is_null());
            let b = heap.realloc(b, layout(100), 400);
            assert!(!b.is_null());
            assert_eq!(std::slice::from_raw_parts(b, 100), [7; 100]);
            assert!(heap.alloc(layout(1)).is_null());
            heap.dealloc(a, layout(600));
            heap.dealloc(b, layout(400));
        }
        assert_eq!(heap.used.load(Relaxed), 0);
        assert!(!heap.take(usize::MAX));
    }
}
