pub const CALL_DEPTH_LIMIT: usize = 10_000;
pub const VALUE_DEPTH_LIMIT: usize = 100_000;
#[repr(C)]
pub struct RtSpan {
    pub file: u32,
    pub start: u32,
    pub end: u32,
}
#[repr(C)]
pub struct Trap {
    pub code: u32,
    pub span: RtSpan,
    pub message: *const u8,
    pub len: usize,
    pub frame: u32,
}
#[repr(C)]
pub struct RtContext {
    pub depth: u32,
    pub limit: u32,
    pub cancel: *const core::sync::atomic::AtomicU32,
    pub frame: u32,
    pub trap: Trap,
    pub callbacks: *const Callbacks,
    pub user: *mut core::ffi::c_void,
    pub callers: *mut u32,
}
pub type HostCall = extern "C" fn(*mut RtContext, u32, *const u8, *mut u8) -> u32;
#[repr(C)]
pub struct Callbacks {
    pub version: u32,
    pub host: HostCall,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Trap>() == 40 && offset_of!(Trap, message) == 16);
    use crate::layout::*;
    assert!(offset_of!(RtContext, depth) == DEPTH_OFFSET as usize);
    assert!(offset_of!(RtContext, limit) == LIMIT_OFFSET as usize);
    assert!(offset_of!(RtContext, frame) == FRAME_OFFSET as usize);
    assert!(offset_of!(RtContext, callers) == CALLERS as usize);
    assert!(size_of::<RtContext>() == CTX_SIZE as usize && offset_of!(RtContext, trap) == 24);
    assert!(offset_of!(RtContext, user) == 72);
};
