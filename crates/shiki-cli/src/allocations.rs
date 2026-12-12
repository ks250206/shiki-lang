//! Native CLI only. The interpreter receives a counter callback and never
//! chooses the global allocator of an embedding application.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::Instant,
};

#[global_allocator]
static ALLOCATOR: Metered = Metered;
struct Metered;
static ACTIVE: AtomicBool = AtomicBool::new(false);
static COUNT: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

fn record(ptr: *mut u8, size: usize) -> *mut u8 {
    if !ptr.is_null() && ACTIVE.load(Relaxed) {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
    }
    ptr
}

// SAFETY: All calls pass the unchanged pointer, layout and size to System.
// Recording the requested size uses only atomics. It never dereferences,
// allocates, deallocates or unwinds, including in allocator error paths.
unsafe impl GlobalAlloc for Metered {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(unsafe { System.alloc(layout) }, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(unsafe { System.alloc_zeroed(layout) }, layout.size())
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(unsafe { System.realloc(ptr, layout, size) }, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

pub struct Recording;
pub fn start() -> Recording {
    ACTIVE.store(true, Relaxed);
    Recording
}
impl Drop for Recording {
    fn drop(&mut self) {
        ACTIVE.store(false, Relaxed);
    }
}

pub fn totals() -> (u64, u64) {
    (COUNT.load(Relaxed), BYTES.load(Relaxed))
}

pub struct Sample {
    pub time: Instant,
    count: u64,
    bytes: u64,
}
impl Sample {
    pub fn now() -> Self {
        let time = Instant::now();
        let (count, bytes) = totals();
        Self { time, count, bytes }
    }

    pub fn since(&self, start: &Self) -> serde_json::Value {
        serde_json::json!({
            "count": self.count.wrapping_sub(start.count),
            "bytes": self.bytes.wrapping_sub(start.bytes),
        })
    }
}
