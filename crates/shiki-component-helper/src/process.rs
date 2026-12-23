//! The memory limit of this process. It covers what no engine setting does:
//! validation and compilation of a hostile module. The helper sets it for
//! itself before it reads any input, so its parents need no platform code.

/// ADR 0365.
pub const MEMORY: usize = 512 << 20;

/// `Ok(false)` where the system has no such limit. Fuel, the store limits,
/// the module size and the timeout still apply there.
#[cfg(windows)]
pub fn limit_memory(bytes: usize) -> std::io::Result<bool> {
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
    Ok(true)
}

/// `RLIMIT_DATA` counts private writable memory. `RLIMIT_AS` would also count
/// the address space that Wasmtime reserves and never uses.
#[cfg(target_os = "linux")]
pub fn limit_memory(bytes: usize) -> std::io::Result<bool> {
    // SAFETY: both calls get a valid pointer.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_DATA, &mut limit) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let bytes = (bytes as libc::rlim_t).min(limit.rlim_max);
        limit.rlim_cur = bytes;
        limit.rlim_max = bytes;
        if libc::setrlimit(libc::RLIMIT_DATA, &limit) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(true)
}

/// macOS accepts these limits but does not enforce them.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn limit_memory(_: usize) -> std::io::Result<bool> {
    Ok(false)
}
