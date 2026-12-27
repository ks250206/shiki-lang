//! ADR 0081: facts about the executing host and process signals. Each fact
//! and each signal needs its own policy grant. Paths returned here are
//! informational: `Fs` rejects absolute paths, so they never widen file access.
use super::{Control, Literal, Result, Span, Value, int, string};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

const FACTS: [&str; 6] = ["platform", "hostname", "pid", "cwd", "home_dir", "temp_dir"];
/// Delivery order when several kinds are pending at once.
const SIGNALS: [&str; 3] = ["terminate", "interrupt", "hangup"];

/// A validated policy list, stored as one bit per known name.
fn grant(kind: &str, known: &[&str], names: Vec<String>) -> std::result::Result<u8, String> {
    let mut bits = 0u8;
    for name in &names {
        let Some(i) = known.iter().position(|k| k == name) else {
            return Err(format!(
                "unknown {kind} '{name}'; {}",
                shiki_syntax::suggest::unknown_value(name, known)
            ));
        };
        if bits & (1 << i) != 0 {
            return Err(format!("duplicate {kind} '{name}'"));
        }
        bits |= 1 << i;
    }
    Ok(bits)
}

/// The `system` policy entry: which host facts `Sys` may report.
#[derive(Default, serde::Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(super) struct Facts(u8);

impl TryFrom<Vec<String>> for Facts {
    type Error = String;
    fn try_from(names: Vec<String>) -> std::result::Result<Self, String> {
        grant("system fact", &FACTS, names).map(Self)
    }
}

/// The `signals` policy entry: which signals the program may intercept.
#[derive(Default, serde::Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(super) struct Signals(u8);

impl TryFrom<Vec<String>> for Signals {
    type Error = String;
    fn try_from(names: Vec<String>) -> std::result::Result<Self, String> {
        grant("signal", &SIGNALS, names).map(Self)
    }
}

impl Signals {
    fn granted(&self) -> impl Iterator<Item = usize> + '_ {
        (0..SIGNALS.len()).filter(|i| self.0 & (1 << i) != 0)
    }
}

pub(super) fn sys(facts: &Facts, name: &str) -> Result<Value> {
    let fact = name.strip_prefix("Sys.").unwrap_or(name);
    let index = FACTS
        .iter()
        .position(|f| *f == fact)
        .expect("checked Sys operation");
    if facts.0 & (1 << index) == 0 {
        return Err(format!("permission denied: {name}").into());
    }
    match fact {
        "platform" => platform(),
        "hostname" => hostname().map(string),
        "pid" => Ok(int(std::process::id().into())),
        "cwd" => path("working directory", std::env::current_dir()?).map(string),
        "home_dir" => {
            let home = std::env::home_dir()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| path("home directory", p))
                .transpose()?;
            Value::variant(
                if home.is_some() { "Some" } else { "None" },
                home.map(string).into_iter().collect(),
                Span::default(),
            )
            .map_err(|d| d.message.into())
        }
        "temp_dir" => path("temporary directory", std::env::temp_dir()).map(string),
        _ => unreachable!("checked Sys operation"),
    }
}

/// A host directory as an absolute UTF-8 path. A relative or empty value,
/// such as `HOME=.` or an empty `TMPDIR`, would be resolved against some
/// other directory by whoever reads it, so it is an error instead.
fn path(what: &str, p: PathBuf) -> Result<String> {
    if !p.is_absolute() {
        return Err(format!("{what} is not an absolute path").into());
    }
    let text = p
        .into_os_string()
        .into_string()
        .map_err(|_| "path is not UTF-8")?;
    if text.len() > super::LIMIT {
        return Err("path exceeds 64 KiB".into());
    }
    Ok(text)
}

fn platform() -> Result<Value> {
    #[cfg(windows)]
    let cpus = os::cpu_count()?;
    #[cfg(not(windows))]
    let cpus = std::thread::available_parallelism().map_err(|_| "CPU count unavailable")?;
    Value::record(
        crate::types::PLATFORM,
        [
            ("os".into(), string(std::env::consts::OS.into())),
            ("arch".into(), string(std::env::consts::ARCH.into())),
            ("family".into(), string(std::env::consts::FAMILY.into())),
            ("cpu_count".into(), int(cpus.get().try_into()?)),
        ]
        .into(),
        Span::default(),
    )
    .map_err(|e| e.message.into())
}

fn hostname() -> Result<String> {
    let name = os::hostname()?;
    if name.is_empty() || name.len() > 255 {
        return Err("hostname unavailable".into());
    }
    Ok(name)
}

/// Signals received and not yet returned by `Signal.next`, per kind.
static PENDING: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];

pub(super) fn signal(ctrl: &Control, signals: &Signals, name: &str) -> Result<Value> {
    if signals.0 == 0 {
        return Err(format!("permission denied: {name}").into());
    }
    delivery::listen(signals)?;
    if name == "Signal.listen" {
        return Ok(Value::Lit(Literal::Unit));
    }
    // No host deadline: a server waits for its stop signal for its whole
    // life. Cancellation (Task.timeout, Task.select, failing siblings) is
    // observed within a few milliseconds. A cancelled wait takes nothing, so
    // the signal stays queued for the next Signal.next.
    loop {
        if ctrl.cancelled() {
            return Err("timeout or cancellation".into());
        }
        for slot in signals.granted() {
            let taken = PENDING[slot]
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            if taken {
                return Ok(string(SIGNALS[slot].into()));
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Put back a signal that Signal.next returned to a caller which was
/// cancelled before it could use the value (the end of a Task.timeout, a
/// Task.select branch that lost), so the next Signal.next still sees it.
pub(crate) fn requeue(outcome: &Value) {
    let Value::Variant(tag, fields, _) = outcome else {
        return;
    };
    if let ([Value::Lit(Literal::String(name))], "Ok") = (&fields[..], tag.as_str())
        && let Some(slot) = SIGNALS.iter().position(|s| s == name)
    {
        PENDING[slot].fetch_add(1, Ordering::SeqCst);
    }
}

/// Signal handlers through the C library that std already links. Only on
/// targets whose `signal()` has BSD semantics (glibc, musl, bionic and the
/// BSD libcs): the handler stays installed, interrupted calls restart and
/// the signal is blocked while its handler runs. Elsewhere, such as illumos,
/// Solaris or AIX, `signal()` may reset the handler after one delivery, so
/// signal handling fails closed there.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
mod delivery {
    use super::{PENDING, Result, Signals};
    use std::{
        ffi::c_int,
        sync::{Mutex, atomic::Ordering},
    };

    unsafe extern "C" {
        fn signal(signum: c_int, handler: usize) -> usize;
        fn raise(signum: c_int) -> c_int;
    }
    const SIG_DFL: usize = 0;
    const SIG_ERR: usize = usize::MAX;
    /// SIGTERM, SIGINT and SIGHUP, in the order of `super::SIGNALS`. The
    /// numbers are the same on every target listed above.
    const NUMBERS: [c_int; 3] = [15, 2, 1];

    static INSTALLED: Mutex<[bool; 3]> = Mutex::new([false; 3]);

    extern "C" fn record(signum: c_int) {
        // Only async-signal-safe work: an atomic add, signal() and raise().
        let slot = match signum {
            15 => 0,
            2 => 1,
            1 => 2,
            _ => return,
        };
        if PENDING[slot].fetch_add(1, Ordering::SeqCst) > 0 {
            // One of this kind is still undelivered. Restore the default
            // action and send the signal again, so repeated signals always
            // end a stuck program.
            // SAFETY: both functions are async-signal-safe.
            unsafe {
                signal(signum, SIG_DFL);
                raise(signum);
            }
        }
    }

    pub(super) fn listen(signals: &Signals) -> Result<()> {
        let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
        for slot in signals.granted() {
            if installed[slot] {
                continue;
            }
            let handler = record as extern "C" fn(c_int) as usize;
            // SAFETY: the handler only touches atomics and async-signal-safe calls.
            if unsafe { signal(NUMBERS[slot], handler) } == SIG_ERR {
                return Err(std::io::Error::last_os_error().into());
            }
            installed[slot] = true;
        }
        Ok(())
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
)))]
mod delivery {
    use super::{Result, Signals};

    pub(super) fn listen(_: &Signals) -> Result<()> {
        Err("signal handling is not supported on this platform".into())
    }
}

#[cfg(unix)]
mod os {
    use super::Result;
    use std::ffi::c_char;

    unsafe extern "C" {
        fn gethostname(name: *mut c_char, len: usize) -> std::ffi::c_int;
    }

    pub(super) fn hostname() -> Result<String> {
        let mut buffer = [0u8; 257];
        // SAFETY: the buffer is writable for the given length. The last byte
        // stays zero because POSIX may omit the terminator on truncation.
        if unsafe { gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let end = buffer.iter().position(|&b| b == 0).unwrap_or(256);
        Ok(std::str::from_utf8(&buffer[..end])
            .map_err(|_| "hostname is not UTF-8")?
            .into())
    }
}

#[cfg(windows)]
mod os {
    use super::Result;
    use std::num::NonZeroUsize;

    const COMPUTER_NAME_DNS_HOSTNAME: i32 = 1;
    const ALL_PROCESSOR_GROUPS: u16 = 0xffff;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetComputerNameExW(kind: i32, name: *mut u16, size: *mut u32) -> i32;
        fn GetActiveProcessorCount(group: u16) -> u32;
    }

    pub(super) fn cpu_count() -> Result<NonZeroUsize> {
        // SAFETY: the documented sentinel includes all processor groups.
        let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        NonZeroUsize::new(count as usize).ok_or_else(|| "CPU count unavailable".into())
    }

    pub(super) fn hostname() -> Result<String> {
        let mut name = [0u16; 256];
        let mut size = name.len() as u32;
        // SAFETY: size counts writable UTF-16 units including space for NUL.
        // On success the returned length excludes the terminator.
        if unsafe { GetComputerNameExW(COMPUTER_NAME_DNS_HOSTNAME, name.as_mut_ptr(), &mut size) }
            == 0
        {
            return Err("hostname unavailable".into());
        }
        String::from_utf16(&name[..size as usize]).map_err(|_| "hostname is not UTF-8".into())
    }
}

#[cfg(not(any(unix, windows)))]
mod os {
    use super::Result;

    pub(super) fn hostname() -> Result<String> {
        Err("hostname is not supported on this platform".into())
    }
}
