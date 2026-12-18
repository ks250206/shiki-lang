//! Host-only development linker (ADR 0275).
use super::*;
use crate::pipeline;
use shiki_interpreter::native_codegen::{self, Error};

mod table;
mod validation;
use table::table;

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

fn runtime(dir: &Path, cc: &std::ffi::OsStr) -> Fallible<PathBuf> {
    let source = shiki_rt::c_runtime_source();
    let mut hash = Sha256::new();
    hash.update(shiki_rt::SHIKI_RT_ABI_VERSION.to_le_bytes());
    hash.update(source.as_bytes());
    hash.update(HOST);
    hash.update(cc.as_encoded_bytes());
    let cache = std::env::var_os("SHIKI_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(native_cache::base_directory)
        .filter(|p| p.is_absolute())
        .and_then(|p| {
            let root = p.join("dev-rt-v1");
            runtime_library::create_private(&root)?;
            runtime_library::private(&root).then(|| root.join(format!("{:x}", hash.finalize())))
        });
    let obj = dir.join("runtime.o");
    if let Some(entry) = &cache
        && runtime_library::private(entry)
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
            .args(["-std=c99", "-c"])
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
) -> Fallible<()> {
    let bytes = native_codegen::object(checked, |frames, sites| table(sources, frames, sites))
        .map_err(|e| match e {
            Error::Unsupported(u) => pipeline::native_unsupported(u.span, u.feature),
            _ => err(format!("native object: {e:?}")),
        })?;
    validation::validate(&bytes).map_err(err)?;
    pipeline::enter_object();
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
        let rt = runtime(dir.path(), &cc)?;
        let exe = dir.path().join("program.exe");
        let mut cmd = Command::new(cc);
        if cfg!(target_env = "msvc") {
            cmd.arg("-Wl,/STACK:16777216");
        }
        driver(cmd.arg(obj).arg(rt).arg("-o").arg(&exe))?;
        exe
    };
    let record = json.then(|| metadata(&artifact, "native")).transpose()?;
    fs::rename(artifact, &path).map_err(|e| output_error(&path, e))?;
    if let Some(v) = record {
        println!("{v}");
    } else {
        println!("{}", path.display());
    }
    Ok(())
}
