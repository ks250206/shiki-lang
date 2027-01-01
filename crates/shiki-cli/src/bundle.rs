//! ADR 0314. A runner sees only the sources resolved during the build.
use super::*;
type Snapshot = (
    (String, String),
    Vec<(PathBuf, BTreeMap<String, usize>, BTreeMap<String, String>)>,
);

#[cfg(not(target_family = "wasm"))]
pub fn encode(project: &Project, sources: &[(String, String)]) -> Vec<u8> {
    let packages = project
        .packages
        .iter()
        .map(|p| {
            let files = sources
                .iter()
                .skip(1)
                .filter_map(|(path, text)| {
                    let key = Path::new(path).strip_prefix(&p.src).ok()?;
                    let key = key.to_string_lossy().replace('\\', "/");
                    // The runner has the same library. In a snapshot, a `std`
                    // module is the package's own and shadows that library,
                    // without access to its intrinsics.
                    let own = match &p.snapshot {
                        Some(files) => files.contains_key(&key),
                        None => Path::new(path).is_file(),
                    };
                    (own || !key.starts_with("std/")).then(|| (key, text.clone()))
                })
                .collect::<BTreeMap<_, _>>();
            (&p.src, &p.deps, files)
        })
        .collect::<Vec<_>>();
    serde_json::to_vec(&(&sources[0], packages)).unwrap()
}

#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
pub extern "C" fn shiki_abi_version() -> u32 {
    shiki_interpreter::ABI_VERSION
}

// Export a reserved region so the packager can initialize it with an active
// data segment. The linker accounts for this space before placing the heap.
#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
pub static mut SHIKI_BUNDLE: [u8; 16 << 20] = [0; 16 << 20];

#[cfg(target_os = "wasi")]
fn read() -> io::Result<Option<Vec<u8>>> {
    // SAFETY: startup is single threaded. Only the module initializer writes
    // this region, before _start, and the length is checked before slicing.
    let data = unsafe { &*(&raw const SHIKI_BUNDLE) };
    let len = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    if len == 0 {
        return Ok(None);
    }
    Ok(Some(
        data.get(4..)
            .unwrap()
            .get(..len)
            .ok_or_else(|| io::Error::other("invalid bundle length"))?
            .to_vec(),
    ))
}

#[cfg(not(target_family = "wasm"))]
pub const MAGIC: &[u8; 16] = b"SHIKI_BUNDLE_V1\0";

#[cfg(not(target_family = "wasm"))]
fn read() -> io::Result<Option<Vec<u8>>> {
    use io::{Read, Seek, SeekFrom};
    let Ok(mut file) = env::current_exe().and_then(fs::File::open) else {
        return Ok(None);
    };
    let end = file.metadata()?.len();
    #[cfg(target_os = "macos")]
    let end = {
        // codesign aligns the end of the signed payload to 16 bytes.
        if end < 32 {
            return Ok(None);
        }
        let mut header = [0; 32];
        file.read_exact(&mut header)?;
        let mut offset = 32;
        let mut limit = end;
        for _ in 0..u32::from_le_bytes(header[16..20].try_into().unwrap()) {
            file.seek(SeekFrom::Start(offset))?;
            let mut cmd = [0; 16];
            file.read_exact(&mut cmd)?;
            if u32::from_le_bytes(cmd[..4].try_into().unwrap()) == 0x1d {
                limit = u32::from_le_bytes(cmd[8..12].try_into().unwrap()) as u64;
                break;
            }
            offset += u32::from_le_bytes(cmd[4..8].try_into().unwrap()) as u64;
        }
        limit
    };
    let mut tail = [0; 24];
    let Some(offset) = end.checked_sub(24) else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut tail)?;
    if &tail[8..] != MAGIC {
        return Ok(None);
    }
    let len = u64::from_le_bytes(tail[..8].try_into().unwrap());
    file.seek(SeekFrom::Start(
        offset
            .checked_sub(len)
            .ok_or_else(|| io::Error::other("invalid bundle length"))?,
    ))?;
    let mut data = vec![0; len as usize];
    file.read_exact(&mut data)?;
    Ok(Some(data))
}

#[cfg(any(target_os = "wasi", not(target_family = "wasm")))]
pub fn start() -> Option<ExitCode> {
    let bytes = match read() {
        Ok(data) => data?,
        Err(e) => {
            eprintln!("{e}");
            return Some(ExitCode::FAILURE);
        }
    };
    let Ok(((path, source), packages)) = serde_json::from_slice::<Snapshot>(&bytes) else {
        eprintln!("invalid Shiki bundle");
        return Some(ExitCode::FAILURE);
    };
    let mut project = Project::file(&path);
    project.source = Some(source);
    project.packages = packages
        .into_iter()
        .map(|(src, deps, snapshot)| Package {
            src,
            deps,
            snapshot: Some(snapshot),
            #[cfg(not(target_family = "wasm"))]
            registry: false,
        })
        .collect();
    let mut sources = vec![(path, String::new())];
    let json = env::var("SHIKI_DIAGNOSTIC_FORMAT").as_deref() == Ok("json");
    #[cfg(not(target_family = "wasm"))]
    let (json, policy, input) = {
        let mut json = json;
        let mut policy = None;
        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--" => break,
                "--format=json" => json = true,
                "--format" if args.next().as_deref() == Some("json") => json = true,
                s if policy.is_none() && s.starts_with("--policy=") => {
                    if s.len() == 9 {
                        return Some(usage_error("missing policy file"));
                    }
                    policy = Some(s[9..].to_owned())
                }
                "--policy" if policy.is_none() => {
                    let Some(p) = args.next() else {
                        return Some(usage_error("missing policy file"));
                    };
                    policy = Some(p)
                }
                _ => {
                    return Some(usage_error(
                        "invalid program argument; use -- before arguments",
                    ));
                }
            }
        }
        if let Some(p) = &policy
            && let Err(e) = backend::native_policy(p, "native")
        {
            return Some(report(
                p,
                "",
                Diagnostic::new("SHK-I005", Span::default(), e.replace('`', "'")),
                json,
            ));
        }
        (
            json,
            policy,
            RunInput {
                args: args.collect(),
                ..Default::default()
            },
        )
    };
    #[cfg(target_family = "wasm")]
    let (policy, input) = (None::<String>, RunInput::default());
    Some(
        execute(
            "run",
            &project,
            &mut sources,
            json,
            (Some("interpreter"), None, None, None),
            (
                5000,
                policy.as_deref(),
                input,
                false,
                ProofOptions::default(),
                false,
            ),
            &testing::Options::default(),
        )
        .unwrap_or_else(|d| report_project_diagnostic(&project, &sources, d, json)),
    )
}
