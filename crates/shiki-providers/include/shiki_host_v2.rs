//! Rust counterparts of shiki_host_v2.h (ADR 0349).
pub const ABI_VERSION: u32 = 2;
pub const OK: u32 = 0;
pub const VERSION: u32 = 1;
pub const ARGUMENT: u32 = 2;
pub const INVALID: u32 = 3;
pub const CLOSED: u32 = 4;
pub const BUSY: u32 = 5;
pub const FINISHED: u32 = 6;
pub const DENIED: u32 = 7;
pub const FAILED: u32 = 8;

pub type Handle = u64;

#[repr(C)]
#[derive(Default)]
pub struct Buffer {
    pub data: *mut u8,
    pub len: u64,
    pub release: Option<unsafe extern "C" fn(*mut u8, u64)>,
}

#[repr(C)]
#[derive(Default)]
pub struct TestCounts {
    pub created: u64,
    pub released: u64,
    pub accepted: u64,
    pub returned: u64,
}
