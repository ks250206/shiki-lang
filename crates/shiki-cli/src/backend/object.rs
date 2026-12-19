//! Host-only development linker (ADR 0275).
use super::*;
use crate::{Lines, pipeline};
use shiki_interpreter::native_codegen::{self, Error, Frame};

const RUNTIME: &str = include_str!("dev_runtime.c");
// Workspace-internal C runtime shared with JIT; formalized into `shiki-rt` in #488.
const VALUES: &str = include_str!("../../../shiki-interpreter/src/native_codegen/values.c");

// Native-endian words and byte offsets, no pointer relocations. Store the
// display and JSON forms so the runtime needs neither source files nor a
// Unicode/JSON library. Keep this layout in sync with dev_runtime.c.
fn table(sources: &[(String, String)], frames: &[Frame], sites: &[Span]) -> Result<Vec<u8>, Error> {
    let size_error = || Error::Plan("native source table exceeds 4 GiB");
    let word = |n: usize| u32::try_from(n).map_err(|_| size_error());
    let mut words = vec![
        ABI_VERSION,
        native_codegen::SLOT_VERSION,
        word(frames.len())?,
        word(sites.len())?,
    ];
    let base = word((4 + 11 * (frames.len() + sites.len())) * 4)?;
    let mut strings = Vec::new();
    let mut string = |s: &str| {
        let offset = word(strings.len())?
            .checked_add(base)
            .ok_or_else(size_error)?;
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        Ok::<_, Error>(offset)
    };
    let lines = sources
        .iter()
        .map(|(_, s)| Lines::new(s))
        .collect::<Vec<_>>();
    for (name, span) in frames
        .iter()
        .map(|f| (f.name.as_str(), f.span))
        .chain(sites.iter().map(|&s| ("", s)))
    {
        let path = &sources[span.file].0;
        let (l, c) = lines[span.file].line_column(span.start);
        let (el, ec) = lines[span.file].line_column(span.end);
        words.extend([
            word(span.file)?,
            word(span.start)?,
            word(span.end)?,
            word(l)?,
            word(c)?,
            word(el)?,
            word(ec)?,
            string(path)?,
            string(&json!(path).to_string())?,
            string(name)?,
            string(&json!(name).to_string())?,
        ]);
    }
    let mut bytes = words
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect::<Vec<_>>();
    bytes.extend(strings);
    word(bytes.len())?;
    Ok(bytes)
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

fn runtime(dir: &Path, cc: &std::ffi::OsStr) -> Fallible<PathBuf> {
    let source = format!(
        "#define ABI_VERSION {ABI_VERSION}\n#define SLOT_VERSION {}\n#define DEPTH {}\n#define LIMIT {}\n{RUNTIME}",
        native_codegen::SLOT_VERSION,
        shiki_interpreter::CALL_DEPTH_LIMIT,
        shiki_syntax::MAX_BACKTRACE_FRAMES
    );
    let source = source.replace("/* SHIKI_VALUES */", VALUES);
    let mut hash = Sha256::new();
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
    // A program Cranelift cannot compile is returned to the caller before
    // anything is recorded or written, so the Core IR to Rust path can take it.
    let bytes = match native_codegen::object(checked, |frames, sites| table(sources, frames, sites))
    {
        Ok(bytes) => bytes,
        Err(Error::Unsupported(u)) => return Ok(Err(u)),
        Err(e) => return Err(err(format!("native object: {e:?}"))),
    };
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
        let frames = vec![Frame {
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
U shiki_abi_version(void) {{ return {ABI_VERSION}u; }}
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
        let rt = runtime(dir, &cc).unwrap();
        let exe = dir.join("oom.exe");
        driver(
            Command::new(&cc)
                .arg("-std=c99")
                .arg(&stub)
                .arg(&rt)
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
