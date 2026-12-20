//! ADR 0339. Stage the same object, C runtime and link inputs for both
//! frontends. Only the compiler's installed directory supplies release code.
use shiki_interpreter::{ir, native_codegen};
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{fs, io, path::Path};

fn error(e: impl ToString) -> Diagnostic {
    Diagnostic::new("SHK-B002", Span::default(), e.to_string())
}

const ARCHIVE: &str = if cfg!(target_env = "msvc") {
    "shiki_gpu.lib"
} else {
    "libshiki_gpu.a"
};

fn archive() -> io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    let base = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing CLI directory"))?;
    let installed = base
        .join("lib/shiki")
        .join(env!("SHIKI_TARGET"))
        .join(ARCHIVE);
    if !cfg!(shiki_providers) && !installed.exists() {
        // An unpackaged cargo build uses the sibling prebuilt archive.
        let sibling = base.join(ARCHIVE);
        if sibling.is_file() || base.file_name().is_none_or(|s| s != "debug") {
            return Ok(sibling);
        }
        return Ok(base.with_file_name("release").join(ARCHIVE));
    }
    Ok(installed)
}

// The C driver cannot read rustc's native-static-libs metadata. Keep one
// ordered argument list for compiler/link.shiki and the Stage 0 linker.
// Vulkan's loader is opened dynamically by ash.
fn system_libs() -> Fallible<(&'static str, &'static str)> {
    if cfg!(target_os = "macos") {
        Ok((
            "macos",
            "-Wl,-dead_strip -framework Metal -framework QuartzCore -framework Foundation -framework CoreGraphics -framework CoreFoundation -framework IOKit -framework AppKit -lobjc -lc++ -liconv -lSystem -lc -lm",
        ))
    } else if cfg!(target_os = "linux") {
        Ok((
            "linux",
            "-Wl,--gc-sections -ldl -lpthread -lrt -lutil -lm -lgcc_s",
        ))
    } else if cfg!(target_env = "msvc") {
        Ok((
            "msvc",
            "-Wl,/OPT:REF -Wl,/NODEFAULTLIB:libcmt -lmsvcrt -llegacy_stdio_definitions -lkernel32 -lntdll -luserenv -lws2_32 -ldbghelp -lsynchronization -lbcrypt -ladvapi32 -ld3d12 -ldxgi -ldxguid -ld3dcompiler -luser32 -lgdi32 -lole32 -loleaut32 -lpropsys -lruntimeobject -lshell32 -lcrypt32 -lsecur32 -liphlpapi -lwinmm",
        ))
    } else {
        Err(error("unsupported GPU link target"))
    }
}

pub(super) fn stage(
    dir: &Path,
    verified: &ir::Verified<'_>,
    config: &ir::opt::OptConfig,
) -> Fallible<()> {
    let image = shiki_gpu::image(verified, config)?;
    let frames = crate::table::table(&[], &[], &[]).map_err(|e| error(format!("{e:?}")))?;
    let object = native_codegen::gpu_object(image, frames).map_err(|e| error(format!("{e:?}")))?;
    crate::validation::validate(&object).map_err(error)?;
    let (platform, libs) = system_libs()?;
    let write = |name, bytes: &[u8]| crate::write(dir, name, bytes).map_err(|(_, e)| error(e));
    write("target", platform.as_bytes())?;
    write("program.o", &object)?;
    let mut runtime = String::from(shiki_rt::c_runtime_source());
    runtime.push('\n');
    runtime.push_str(include_str!("../../shiki-gpu/include/shiki_gpu.h"));
    runtime.push_str("\nU shiki_rt_gpu(const uint8_t *image, size_t len) { return shiki_gpu_v1_run(image, len, json); }\n");
    write("runtime.c", runtime.as_bytes())?;
    let path = archive().map_err(error)?;
    let mut src = fs::File::open(&path)
        .map_err(|e| error(format!("GPU provider {}: {e}", path.display())))?;
    let mut dst = fs::File::create_new(dir.join(ARCHIVE)).map_err(error)?;
    io::copy(&mut src, &mut dst).map_err(error)?;
    write("gpu.flags", format!("{ARCHIVE} {libs}").as_bytes())
}

// Stage 0 has no Shiki linker driver. Its staged inputs are identical.
pub(super) fn build(
    out: &Path,
    verified: &ir::Verified<'_>,
    config: &ir::opt::OptConfig,
) -> Fallible<()> {
    super::check_output(out).map_err(error)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = tempfile::tempdir_in(parent).map_err(error)?;
    let dir = tmp.path();
    stage(dir, verified, config)?;
    let cc = if cfg!(target_env = "msvc") {
        "clang"
    } else {
        "cc"
    };
    let mut cmd = super::host_command(
        cc,
        dir.to_str().ok_or_else(|| error("invalid staging path"))?,
    )
    .map_err(error)?;
    cmd.args([
        "-std=c99",
        "-O3",
        "-DNDEBUG",
        "-DSHIKI_EXPECTED_ABI=3",
        "program.o",
        "runtime.c",
    ]);
    if cfg!(target_env = "msvc") {
        cmd.args(["-fms-runtime-lib=dll", "-Wl,/STACK:16777216"]);
    } else if cfg!(target_os = "macos") {
        cmd.arg("-Wl,-stack_size,0x1000000");
    }
    let flags = fs::read_to_string(dir.join("gpu.flags")).map_err(error)?;
    let result = cmd
        .args(flags.split_ascii_whitespace())
        .args(["-o", "program.exe"])
        .output()
        .map_err(error)?;
    if !result.status.success() {
        return Err(error(format!(
            "GPU linker failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    fs::rename(dir.join("program.exe"), out).map_err(error)
}
