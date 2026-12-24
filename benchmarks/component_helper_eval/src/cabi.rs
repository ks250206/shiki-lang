//! Option C: just enough of an entry point to keep the engine in a cdylib, so
//! that its size can be measured.
use crate::{Options, Runtime};
use std::time::Duration;

/// Returns the length of the result text, or -1.
///
/// # Safety
/// `component` and `export` must point to that many readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_component_eval_call(
    component: *const u8,
    component_len: usize,
    export: *const u8,
    export_len: usize,
) -> isize {
    let bytes = unsafe { std::slice::from_raw_parts(component, component_len) };
    let Ok(export) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(export, export_len) })
    else {
        return -1;
    };
    let Ok(runtime) = Runtime::new(Options::default()) else {
        return -1;
    };
    let Ok(component) = runtime.compile(bytes) else {
        return -1;
    };
    match runtime
        .call(&component, 0, export, &[], Duration::from_secs(1))
        .result
    {
        Ok(value) => value.map_or(0, |v| v.len() as isize),
        Err(_) => -1,
    }
}
