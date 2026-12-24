//! Private native executable loader. This object shares the distribution
//! archive only. It has no packet operations or host-provider handles.
use libloading::Library;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char},
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    library: PathBuf,
    params: Vec<String>,
    result: String,
    #[serde(default)]
    array_limit: ArrayLimit,
    #[serde(skip)]
    exceeded: OnceLock<CString>,
    #[serde(skip)]
    loaded: OnceLock<Result<Library, &'static CStr>>,
}

/// The most elements of one array of a call (ADR 0375). The interpreter's
/// loader has the same default and the same highest value.
#[derive(Deserialize)]
#[serde(try_from = "usize")]
struct ArrayLimit(usize);

impl Default for ArrayLimit {
    fn default() -> Self {
        Self(65_536)
    }
}
impl TryFrom<usize> for ArrayLimit {
    type Error = &'static str;
    fn try_from(n: usize) -> Result<Self, Self::Error> {
        (1..=1 << 24)
            .contains(&n)
            .then_some(Self(n))
            .ok_or("expected a limit in 1..=16777216")
    }
}

#[derive(Deserialize)]
struct Policy {
    #[serde(default)]
    c_functions: BTreeMap<String, Grant>,
}

// The executable has one invocation. Pin every loaded module until process
// exit, including while another thread is using a previously resolved address.
static POLICY: OnceLock<Policy> = OnceLock::new();

fn load(path: &Path) -> Option<()> {
    let mut policy: Policy = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    for grant in policy.c_functions.values_mut() {
        grant.library = std::path::absolute(path.parent()?.join(&grant.library)).ok()?;
    }
    POLICY.set(policy).ok()
}

// SAFETY: startup provides a NUL-terminated argv element before guest entry.
#[unsafe(no_mangle)]
unsafe extern "C" fn shiki_user_c_policy(path: *const c_char) -> u32 {
    let status = std::panic::catch_unwind(|| {
        load(Path::new(unsafe { CStr::from_ptr(path) }.to_str().ok()?))
    });
    u32::from(!matches!(status, Ok(Some(()))))
}

type Address = unsafe extern "C" fn();

fn resolve(
    descriptor: &str,
    archive: &str,
    denied: &'static CStr,
    invalid: Option<&'static CStr>,
    longest: usize,
) -> Result<Option<Address>, &'static CStr> {
    let mut parts = descriptor.split(',');
    let name = parts.next().unwrap();
    let grant = POLICY
        .get()
        .and_then(|p| p.c_functions.get(name))
        .ok_or(denied)?;
    if parts.next() != Some(&grant.result) || !parts.eq(grant.params.iter().map(String::as_str)) {
        return Err(c"C signature does not match the host grant");
    }
    if let Some(error) = invalid {
        return Err(error);
    }
    let limit = grant.array_limit.0;
    if longest > limit {
        return Err(grant
            .exceeded
            .get_or_init(|| CString::new(format!("C array exceeds {limit} elements")).unwrap()));
    }
    if !archive.is_empty() {
        if grant.library != Path::new(archive) {
            return Err(c"C library does not match the linked archive");
        }
        return Ok(None);
    }
    let library = grant
        .loaded
        .get_or_init(|| {
            if !grant.library.is_absolute() || !grant.library.is_file() {
                return Err(c"expected absolute path to a trusted C library");
            }
            // SAFETY: the host grants the specific module, dependencies and
            // initializers. No guest-controlled library search is permitted.
            unsafe { Library::new(&grant.library) }
                .map_err(|_| c"could not load approved C library")
        })
        .as_ref()
        .map_err(|e| *e)?;
    // SAFETY: this erased pointer is never called as Address. The generated
    // C adapter restores the exact granted function prototype before calling.
    unsafe { library.get::<Option<Address>>(name.as_bytes()) }
        .ok()
        .and_then(|symbol| *symbol)
        .map(Some)
        .ok_or(c"missing approved C symbol")
}

// SAFETY: generated code supplies static NUL-terminated strings, where a null
// `invalid` means valid arguments, and an aligned writable function pointer.
// Errors are borrowed static strings.
#[unsafe(no_mangle)]
unsafe extern "C" fn shiki_user_c_resolve(
    descriptor: *const c_char,
    archive: *const c_char,
    denied: *const c_char,
    invalid: *const c_char,
    longest: usize,
    out: *mut Option<Address>,
) -> *const c_char {
    match std::panic::catch_unwind(|| unsafe {
        resolve(
            CStr::from_ptr(descriptor).to_str().unwrap(),
            CStr::from_ptr(archive).to_str().unwrap(),
            CStr::from_ptr(denied),
            (!invalid.is_null()).then(|| CStr::from_ptr(invalid)),
            longest,
        )
    }) {
        Ok(Ok(address)) => {
            unsafe { *out = address };
            std::ptr::null()
        }
        Ok(Err(error)) => error.as_ptr(),
        Err(_) => c"C symbol resolution failed".as_ptr(),
    }
}
