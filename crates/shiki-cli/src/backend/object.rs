//! Host-only development linker (ADR 0275).
use super::*;
use crate::pipeline;
use shiki_interpreter::native_codegen::{self, Error};

mod table;
mod validation;
use std::env;
use table::table;
/// The build cache directory: `SHIKI_BUILD_CACHE`, or `shiki` in the user's
/// cache directory. A relative value such as "off" disables caching.
pub(super) fn base_directory() -> Option<PathBuf> {
    let base = match env::var_os("SHIKI_BUILD_CACHE") {
        Some(value) => PathBuf::from(value), // "off" and other relative paths disable caching
        None => env::var_os(if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "XDG_CACHE_HOME"
        })
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".cache")))?
        .join("shiki"),
    };
    base.is_absolute().then_some(base)
}

pub(super) fn create_private(path: &Path) -> Option<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).ok()
}

/// A directory, not a link, that only the user can write. On Windows the
/// user's local application data has a per-user ACL.
pub(super) fn private(path: &Path) -> bool {
    let Ok(info) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let user = unsafe { libc::geteuid() };
        if info.uid() != user || info.mode() & 0o022 != 0 {
            return false;
        }
    }
    info.is_dir()
}

fn driver(command: &mut Command) -> Fallible<()> {
    let result = command
        .output()
        .map_err(|e| err(format!("cannot run {:?}: {e}", command.get_program())))?;
    if !result.status.success() {
        return Err(err(format!(
            "native driver failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(())
}

fn runtime(dir: &Path, cc: &std::ffi::OsStr, prefix: &str) -> Fallible<PathBuf> {
    let source = format!("{prefix}{}", shiki_rt::c_runtime_source());
    let mut hash = Sha256::new();
    hash.update(shiki_rt::SHIKI_RT_ABI_VERSION.to_le_bytes());
    hash.update(b"-O2 -DNDEBUG");
    hash.update(source.as_bytes());
    hash.update(HOST);
    hash.update(cc.as_encoded_bytes());
    let cache = std::env::var_os("SHIKI_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(base_directory)
        .filter(|p| p.is_absolute())
        .and_then(|p| {
            let root = p.join("dev-rt-v1");
            create_private(&root)?;
            private(&root).then(|| root.join(format!("{:x}", hash.finalize())))
        });
    let obj = dir.join("runtime.o");
    if let Some(entry) = &cache
        && private(entry)
        && let Ok(bytes) = fs::read(entry.join("runtime.o"))
        && let Ok(digest) = fs::read(entry.join("sha256"))
        && digest[..] == Sha256::digest(&bytes)[..]
    {
        fs::write(&obj, bytes).map_err(io)?;
        return Ok(obj);
    }
    let src = dir.join("runtime.c");
    fs::write(&src, source).map_err(io)?;
    driver(
        Command::new(cc)
            .args(["-std=c99", "-O2", "-DNDEBUG", "-c"])
            .arg(format!("-DSHIKI_EXPECTED_ABI={ABI_VERSION}"))
            .arg(src)
            .arg("-o")
            .arg(&obj),
    )?;
    // Publish a complete pair atomically. A racing writer may win.
    if let Some(entry) = cache
        && let Ok(tmp) = tempfile::tempdir_in(entry.parent().unwrap())
        && let Ok(bytes) = fs::read(&obj)
        && fs::write(tmp.path().join("runtime.o"), &bytes).is_ok()
        && fs::write(tmp.path().join("sha256"), Sha256::digest(&bytes)).is_ok()
    {
        let _ = fs::remove_dir_all(&entry);
        if fs::rename(tmp.path(), &entry).is_ok() {
            let _ = tmp.keep();
        }
    }
    Ok(obj)
}

pub fn build(
    checked: &Checked<'_>,
    sources: &[(String, String)],
    output_name: impl FnOnce() -> Fallible<PathBuf>,
    output: Option<&str>,
    json: bool,
) -> Fallible<Result<(), shiki_interpreter::Unsupported>> {
    emit(checked, sources, output_name, output, json, false, false)
}

pub(super) fn emit(
    checked: &Checked<'_>,
    sources: &[(String, String)],
    output_name: impl FnOnce() -> Fallible<PathBuf>,
    output: Option<&str>,
    json: bool,
    quiet: bool,
    bench: bool,
) -> Fallible<Result<(), shiki_interpreter::Unsupported>> {
    if !bench
        && !pipeline::native_core()
        && let Some(reason) = checked.native_runner_requirement()
    {
        return Ok(Err(reason));
    }
    let bytes = match native_codegen::object(checked, |frames, sites| table(sources, frames, sites))
    {
        Ok(bytes) => bytes,
        Err(Error::Unsupported(u)) => return Ok(Err(u)),
        Err(e) => return Err(err(format!("native object: {e:?}"))),
    };
    validation::validate(&bytes).map_err(err)?;
    pipeline::enter_direct(if quiet { "run" } else { "build" }, "native");
    let input = output_name()?;
    let path = output.map_or_else(
        || input.with_extension(std::env::consts::EXE_EXTENSION),
        PathBuf::from,
    );
    if path == input || path.extension().is_some_and(|e| e == "shiki") || path.is_symlink() {
        return Err(err("refusing to overwrite source or symlink"));
    }
    let parent = output_parent(&path)?;
    let dir = tempfile::tempdir_in(parent).map_err(io)?;
    let obj = dir.path().join("program.o");
    fs::write(&obj, bytes).map_err(io)?;
    let artifact = if path.extension().is_some_and(|e| e == "o" || e == "obj") {
        obj
    } else {
        let cc = std::env::var_os("CC")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
        let rt = if bench {
            let src = dir.path().join("runtime.c");
            fs::write(&src, shiki_rt::c_runtime_source()).map_err(io)?;
            src
        } else {
            runtime(dir.path(), &cc, checked.main_runtime_prefix())?
        };
        let exe = dir.path().join("program.exe");
        let mut cmd = Command::new(cc);
        if cfg!(target_env = "msvc") {
            cmd.arg("-Wl,/STACK:16777216");
        }
        if bench {
            cmd.args([
                "-std=c99",
                "-O2",
                "-DNDEBUG",
                "-DSHIKI_BENCH",
                "-D_POSIX_C_SOURCE=200809L",
            ]);
        }
        cmd.arg(obj).arg(rt);
        if cfg!(unix) {
            cmd.arg("-lm");
        }
        driver(cmd.arg("-o").arg(&exe))?;
        exe
    };
    let record = json.then(|| metadata(&artifact, "native")).transpose()?;
    fs::rename(artifact, &path).map_err(|e| output_error(&path, e))?;
    if quiet {
        return Ok(Ok(()));
    }
    if let Some(v) = record {
        println!("{v}");
    } else {
        println!("{}", path.display());
    }
    Ok(Ok(()))
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn dev_runtime_reports_frame_oom_as_b002() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let sources = vec![("式.shiki".into(), "fn main() {}".into())];
        let frames = vec![native_codegen::Frame {
            function: shiki_interpreter::ir::FnId(0),
            name: "main".into(),
            span: Span {
                file: 0,
                start: 3,
                end: 7,
            },
        }];
        let mut raw = table(&sources, &frames, &[]).unwrap();
        while !raw.len().is_multiple_of(4) {
            raw.push(0);
        }
        let words = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| format!("{}u", u32::from_ne_bytes(*c)))
            .collect::<Vec<_>>()
            .join(", ");
        let stub = dir.join("stub.c");
        fs::write(
            &stub,
            format!(
                r#"#include <stdint.h>
#include <stddef.h>
typedef uint32_t U;
typedef struct {{ U file, start, end; }} Span;
typedef struct {{ U code; Span span; const char *message; size_t len; U frame; }} Trap;
typedef struct {{
    U depth;
    const U *cancel;
    U frame;
    Trap trap;
    const void *callbacks;
    void *user;
}} Context;
typedef struct {{
    int64_t imm;
    Span span;
    U dst, n;
}} Site;
extern U shiki_rt_enter(Context *, U);
extern void shiki_rt_leave(Context *, U);
extern void *shiki_rt_frame(Context *, void *, const Site *, void *, const Site *);
const U shiki_program_frames[] = {{ {words} }};
const U shiki_program_abi_version = {ABI_VERSION}u;
U shiki_program_main(Context *ctx, int64_t *out) {{
    static const Site params = {{ -1, {{ 0, 3, 7 }}, 0, 0 }};
    U prev = ctx->frame;
    (void)out;
    if (shiki_rt_enter(ctx, 0)) return 1;
    if (!shiki_rt_frame(ctx, NULL, NULL, ctx->user, &params)) {{
        shiki_rt_leave(ctx, prev);
        return 1;
    }}
    shiki_rt_leave(ctx, prev);
    return 0;
}}
"#
            ),
        )
        .unwrap();
        let cc = std::env::var_os("CC")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
        let rt = runtime(dir, &cc, "").unwrap();
        let exe = dir.join("oom.exe");
        driver(
            Command::new(&cc)
                .arg("-std=c99")
                .arg(&stub)
                .arg(&rt)
                .args(cfg!(unix).then_some("-lm"))
                .arg("-o")
                .arg(&exe),
        )
        .unwrap();

        let text = Command::new(&exe)
            .env("SHIKI_NATIVE_COUNTS", "1")
            .env("SHIKI_BACKTRACE", "0")
            .env_remove("SHIKI_DIAGNOSTIC_FORMAT")
            .output()
            .unwrap();
        assert_eq!(text.status.code(), Some(1));
        assert_eq!(
            String::from_utf8_lossy(&text.stderr),
            "alloc_count=0 free_count=0\nretain_count=0 release_count=0\n式.shiki:1:4: error[SHK-B002]: allocation failed\n"
        );

        let json_out = Command::new(&exe)
            .arg("--format=json")
            .env("SHIKI_NATIVE_COUNTS", "1")
            .env("SHIKI_BACKTRACE", "full")
            .output()
            .unwrap();
        assert_eq!(json_out.status.code(), Some(1));
        let stderr = String::from_utf8(json_out.stderr).unwrap();
        let (counts_line, rest) = stderr.split_once('\n').unwrap();
        let (rc_line, diag_line) = rest.split_once('\n').unwrap();
        assert_eq!(counts_line, "alloc_count=0 free_count=0");
        assert_eq!(rc_line, "retain_count=0 release_count=0");
        let parsed: serde_json::Value = serde_json::from_str(diag_line.trim()).unwrap();
        assert_eq!(parsed["code"], "SHK-B002");
        assert_eq!(parsed["message"], "allocation failed");
        assert_eq!(parsed["span"]["startByte"], 3);
        assert_eq!(parsed["span"]["endByte"], 7);
    }
}
