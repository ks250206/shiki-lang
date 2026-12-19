//! The trusted compiler host. The two producers share all I/O policy.
use std::{fs, io, path::Path};

#[path = "../../shiki-interpreter/src/frame.rs"]
mod frame;

/// A nonempty working directory selects a staged compiler invocation.
/// Running the resulting user program retains the caller's environment.
pub fn host_command(program: &str, cwd: &str) -> std::io::Result<std::process::Command> {
    if cwd.is_empty() {
        return Ok(std::process::Command::new(program));
    }
    let path = Path::new(program);
    let mut command = if path.components().count() > 1 {
        std::process::Command::new(std::path::absolute(path)?)
    } else {
        std::process::Command::new(path)
    };
    command.current_dir(cwd).env_clear();
    for key in [
        "PATH",
        "TEMP",
        "TMP",
        "TMPDIR",
        "SYSTEMROOT",
        "WINDIR",
        "PATHEXT",
        "INCLUDE",
        "LIB",
        "LIBPATH",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMDATA",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "COMSPEC",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.env("LC_ALL", "C").env("TZ", "UTC");
    Ok(command)
}

/// Virtual file shared by compiler hosts. NUL cannot name a physical file.
pub const PRELUDE: &str = include_str!("../../shiki-interpreter/src/ir/prelude.shiki");

/// Arguments are UTF-8 strings. Process.spawn flattens to driver, cwd, argv.
/// Output fields follow the declaration order in compiler/shapes.shiki.
pub fn invoke(name: &str, args: &[&str]) -> io::Result<Vec<String>> {
    let arg = |i: usize| {
        args.get(i)
            .copied()
            .ok_or_else(|| io::Error::other("missing host argument"))
    };
    Ok(match name {
        "Cli.args" => std::env::args().skip(1).collect(),
        "Cli.read_frame" => {
            io::Write::flush(&mut io::stdout())?;
            vec![frame::read(io::stdin().lock())?]
        }
        "Fs.list" => {
            let mut names = fs::read_dir(arg(0)?)?
                .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                .collect::<io::Result<Vec<_>>>()?;
            names.sort();
            names
        }
        "Clock.monotonic_nanos" => {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            vec![
                START
                    .get_or_init(std::time::Instant::now)
                    .elapsed()
                    .as_nanos()
                    .to_string(),
            ]
        }
        "Cli.stdin" => vec![io::read_to_string(io::stdin())?],
        "Cli.stderr" => {
            eprint!("{}", arg(0)?);
            vec![]
        }
        "Cli.exit" => std::process::exit(arg(0)?.parse().unwrap_or(1)),
        "Env.list" => vec![],
        "Fs.read_text" if arg(0)? == "\0bench-driver" => {
            let driver = std::env::var_os("SHIKI_BENCH_DRIVER")
                .map(std::path::PathBuf::from)
                .unwrap_or(std::env::current_exe()?.with_file_name(if cfg!(windows) {
                    "shiki.exe"
                } else {
                    "shiki"
                }));
            let driver = driver.canonicalize().map_err(|_|io::Error::other("non-native benchmarks require SHIKI_BENCH_DRIVER pointing to the Rust shiki executable"))?;
            if driver == std::env::current_exe()?.canonicalize()? {
                return Err(io::Error::other("recursive benchmark driver"));
            }
            vec![driver.to_string_lossy().into_owned()]
        }
        "Fs.read_text" if arg(0)? == "\0bench" => {
            vec![include_str!("../../shiki-syntax/std/bench.shiki").into()]
        }
        "Fs.read_text" if arg(0)? == "\0prelude" => vec![PRELUDE.into()],
        "Fs.read_text" => vec![fs::read_to_string(arg(0)?)?],
        "Fs.write_text" => {
            fs::write(arg(0)?, arg(1)?)?;
            vec![]
        }
        "Fs.exists" => vec![Path::new(arg(0)?).symlink_metadata().is_ok().to_string()],
        "Fs.rename" => {
            fs::rename(arg(0)?, arg(1)?)?;
            vec![]
        }
        "Fs.create_temp_dir" => {
            let prefix = Path::new(arg(0)?);
            let dir = tempfile::Builder::new()
                .prefix(
                    prefix
                        .file_name()
                        .ok_or_else(|| io::Error::other("invalid staging prefix"))?,
                )
                .tempdir_in(prefix.parent().unwrap_or(Path::new(".")))?
                .keep();
            vec![dir.to_string_lossy().into_owned()]
        }
        "Fs.remove_temp" => {
            fs::remove_dir_all(arg(0)?)?;
            vec![]
        }
        "Fs.metadata" => {
            let m = fs::symlink_metadata(arg(0)?)?;
            vec![
                if m.is_file() {
                    "file"
                } else if m.is_dir() {
                    "directory"
                } else {
                    "other"
                }
                .into(),
                m.len().to_string(),
                "0".into(),
            ]
        }
        "Process.spawn" => {
            let mut command = host_command(arg(0)?, arg(1)?)?;
            if !arg(1)?.is_empty() {
                command
                    .env("SOURCE_DATE_EPOCH", "0")
                    .env("ZERO_AR_DATE", "1");
            }
            let flags = &args[2..];
            if let Some(host) = flags
                .last()
                .and_then(|s| s.strip_prefix("--compiler-host="))
                && !arg(1)?.is_empty()
                && flags.starts_with(&["program.o", "runtime.o"])
            {
                let file = if cfg!(target_os = "macos") {
                    "libshiki_compiler.dylib"
                } else if cfg!(windows) {
                    "shiki_compiler.dll.lib"
                } else {
                    "libshiki_compiler.so"
                };
                fs::copy(host, Path::new(arg(1)?).join(file))?;
                command.args(&flags[..flags.len() - 1]).arg(file);
            } else {
                command.args(flags);
            }
            let output = command.output()?;
            vec![
                output.status.code().unwrap_or(1).to_string(),
                String::from_utf8_lossy(&output.stdout).into_owned(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ]
        }
        _ => return Err(io::Error::other("unknown compiler host operation")),
    })
}

#[repr(C)]
pub struct Text {
    ptr: *const u8,
    len: usize,
}
impl Text {
    fn new(s: &str) -> Self {
        Self {
            ptr: s.as_ptr(),
            len: s.len(),
        }
    }
    unsafe fn read(&self) -> io::Result<&str> {
        if self.len == 0 {
            return Ok("");
        }
        // SAFETY: nonempty slices obey the exported call contract.
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(self.ptr, self.len) })
            .map_err(io::Error::other)
    }
}

/// Invoke the compiler host and lend its result to the caller's slot writer.
///
/// # Safety
/// All inputs must remain readable for the call. The synchronous writer
/// must copy all borrowed output before returning and must not unwind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v1_invoke(
    name: Text,
    argv: *const Text,
    argc: usize,
    state: *mut std::ffi::c_void,
    write: unsafe extern "C" fn(*mut std::ffi::c_void, u32, *const Text, usize) -> u32,
) -> u32 {
    std::panic::catch_unwind(|| {
        // SAFETY: the trusted compiler marshaller supplies borrowed slices.
        let result = (|| unsafe {
            let args = std::slice::from_raw_parts(argv, argc)
                .iter()
                .map(|s| s.read())
                .collect::<io::Result<Vec<_>>>()?;
            invoke(name.read()?, &args)
        })();
        let failed = u32::from(result.is_err());
        let values = result.unwrap_or_else(|e| vec![e.to_string()]);
        let text: Vec<_> = values.iter().map(|s| Text::new(s)).collect();
        // SAFETY: all result storage outlives this synchronous callback.
        unsafe { write(state, failed, text.as_ptr(), text.len()) }
    })
    .unwrap_or(1)
}

/// Binary64 leaves for the bootstrap lexer's exact parsing and narrowing.
/// All inputs and results except the UTF-8 token are raw scalar words.
///
/// # Safety
/// For parsing operations, `ptr` must address `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v1_number(
    op: u32,
    x: i64,
    y: i64,
    comparison: i64,
    ptr: *const u8,
    len: usize,
) -> i64 {
    use shiki_syntax::Dtype;
    let a = f64::from_bits(x as u64);
    let b = f64::from_bits(y as u64);
    let value = match op {
        29 => {
            return i64::from(match comparison {
                0 => a == b,
                1 => a != b,
                2 => a < b,
                3 => a <= b,
                4 => a > b,
                _ => a >= b,
            });
        }
        60 | 61 => return x,
        62 => Dtype::F32.round(a),
        63 => Dtype::F16.round(a),
        64 => Dtype::BF16.round(a),
        65 => return i64::from(a.is_infinite()),
        66 => a + b,
        67 => a - b,
        68 => a * b,
        69 => a / b,
        70 => a % b,
        71 => -a,
        72 => a.powf(b),
        73 => return i64::from(a.is_finite()),
        74 | 75 => {
            if ptr.is_null() {
                return 0;
            }
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
            let number = std::str::from_utf8(bytes)
                .ok()
                .and_then(|s| s.parse::<f64>().ok());
            if op == 75 {
                return i64::from(number.is_some());
            }
            number.unwrap_or(f64::NAN)
        }
        76 => x as f64,
        77 => return a as i64,
        78 => return i64::from(a.is_nan()),
        _ => return 0,
    };
    value.to_bits() as i64
}

/// Format a binary64 lexer token using the producer's decimal conversion.
///
/// # Safety
/// The caller provides a writable buffer of `capacity` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v1_float_text(
    bits: i64,
    out: *mut u8,
    capacity: usize,
) -> usize {
    let text = f64::from_bits(bits as u64).to_string();
    if text.len() > capacity {
        return 0;
    }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len()) };
    text.len()
}
