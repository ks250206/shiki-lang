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
    check_driver(result)
}

fn check_driver(result: std::process::Output) -> Fallible<()> {
    if !result.status.success() {
        return Err(err(format!(
            "native driver failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(())
}

fn runtime(dir: &Path, cc: &std::ffi::OsStr, prefix: &str, bench: bool) -> Fallible<PathBuf> {
    let source = format!("{prefix}{}", shiki_rt::c_runtime_source());
    fs::write(dir.join("runtime.c"), source).map_err(io)?;
    compile_runtime(dir, cc, bench, false)
}

fn compile_runtime(
    dir: &Path,
    cc: &std::ffi::OsStr,
    bench: bool,
    archives: bool,
) -> Fallible<PathBuf> {
    let mut flags = vec![
        "-std=c99",
        "-O3",
        "-DNDEBUG",
        "-DSHIKI_EXPECTED_ABI=4",
        "-g0",
        "-fno-ident",
    ];
    if bench {
        flags.extend(["-DSHIKI_BENCH", "-D_POSIX_C_SOURCE=200809L"]);
    }
    if archives && cfg!(target_env = "msvc") {
        flags.push("-fms-runtime-lib=dll");
    }
    let mut command = Command::new(cc);
    command
        .args(flags)
        .arg("-c")
        .arg(dir.join("runtime.c"))
        .arg("-o")
        .arg(dir.join("runtime.o"));
    if let Some(result) = shiki_compiler::runtime_cache::compile(&mut command, dir)
        .map_err(|e| err(format!("cannot run {cc:?}: {e}")))?
    {
        check_driver(result)?;
    }
    Ok(dir.join("runtime.o"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit(
    specialized: Option<&shiki_interpreter::ir::Verified<'_>>,
    checked: &Checked<'_>,
    sources: &[(String, String)],
    output_name: impl FnOnce() -> Fallible<PathBuf>,
    output: Option<&str>,
    json: bool,
    quiet: bool,
    bench: bool,
) -> Fallible<Result<(), shiki_interpreter::Unsupported>> {
    let object = match specialized {
        Some(core) => {
            native_codegen::verified_object(core, |frames, sites| table(sources, frames, sites))
                .map(|bytes| (bytes, native_codegen::sequence_defines(core.program())))
        }
        None => native_codegen::object_with_runtime(checked, |frames, sites| {
            table(sources, frames, sites)
        }),
    };
    let (bytes, mut prefix) = match object {
        Ok(bytes) => bytes,
        Err(Error::Unsupported(u)) => return Ok(Err(u)),
        Err(e) => return Err(err(format!("native object: {e:?}"))),
    };
    let imports = validation::validate(&bytes).map_err(err)?;
    // Only the Stage 2 bridge links the standalone user host. Refuse
    // before publishing an object or announcing a direct execution.
    if imports.user_host || imports.tasks {
        return Ok(Err(shiki_interpreter::Unsupported {
            span: Span::default(),
            feature: "native host operations require Stage 2",
        }));
    }
    prefix.push_str(checked.main_runtime_prefix());
    publish(
        Program::Seed {
            bytes,
            parallel: imports.parallel,
            prefix,
        },
        output_name()?,
        output,
        json,
        quiet,
        bench,
    )?;
    Ok(Ok(()))
}

// user_c::stage writes compiler switches and staged relative names.
// Preserve first-use order and resolve only filenames against the
// staging directory so a relative CC still works.
fn user_c_flags(dir: &Path, object_only: bool) -> Fallible<Vec<std::ffi::OsString>> {
    let flags = match fs::read_to_string(dir.join("user-c.flags")) {
        Ok(flags) => flags,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(io(e)),
    };
    if object_only {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "extern C requires executable output",
        ));
    }
    Ok(flags
        .split_ascii_whitespace()
        .map(|flag| {
            if flag.starts_with('-') {
                flag.into()
            } else {
                dir.join(flag).into_os_string()
            }
        })
        .collect())
}

pub(super) enum Program<'a> {
    Seed {
        bytes: Vec<u8>,
        parallel: bool,
        prefix: String,
    },
    Package {
        request: &'a str,
        sources: &'a [(String, String)],
        policy: &'a str,
    },
}

pub(super) fn publish(
    program: Program<'_>,
    input: PathBuf,
    output: Option<&str>,
    json: bool,
    quiet: bool,
    bench: bool,
) -> Fallible<()> {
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
    let (parallel, seed) = match program {
        Program::Seed {
            bytes,
            parallel,
            prefix,
        } => {
            fs::write(&obj, bytes).map_err(io)?;
            (parallel, Some(prefix))
        }
        Program::Package {
            request,
            sources,
            policy,
        } => {
            shiki_compiler::compiler_host::emit_user_package(dir.path(), request, policy, sources)?;
            (dir.path().join("parallel").exists(), None)
        }
    };
    let object_only = shiki_compiler::compiler_host::native::object_output(&path);
    let flags = user_c_flags(dir.path(), object_only)?;
    if quiet {
        pipeline::enter_direct("run", "native");
    }
    let artifact = if object_only {
        obj
    } else {
        let cc = std::env::var_os("CC")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
        let mut archives = vec![];
        let rt = if let Some(mut prefix) = seed {
            if parallel {
                prefix.insert_str(0, "#define SHIKI_PARALLEL 1\n");
            }
            runtime(dir.path(), &cc, &prefix, bench)?
        } else {
            for name in ["providers", "host_providers"] {
                let path = dir
                    .path()
                    .join(name)
                    .with_extension(if cfg!(target_env = "msvc") {
                        "lib"
                    } else {
                        "a"
                    });
                if path.is_file() {
                    archives.push(path);
                }
            }
            compile_runtime(dir.path(), &cc, bench, !archives.is_empty())?
        };
        let exe = dir.path().join("program.exe");
        let mut cmd = Command::new(cc);
        if cfg!(target_env = "msvc") {
            cmd.arg("-Wl,/STACK:16777216");
        }
        cmd.arg(obj).arg(rt).args(flags).args(&archives);
        // Keep archive order and platform libraries in sync with compiler/link.shiki.
        if !archives.is_empty() {
            if cfg!(target_env = "msvc") {
                cmd.args([
                    "-Wl,/OPT:REF",
                    "-Wl,/NODEFAULTLIB:libcmt",
                    "-lmsvcrt",
                    "-llegacy_stdio_definitions",
                    "-lkernel32",
                    "-lntdll",
                    "-luserenv",
                    "-lws2_32",
                    "-ldbghelp",
                    "-lsynchronization",
                    "-lbcrypt",
                    "-ladvapi32",
                ]);
            } else if cfg!(target_os = "linux") {
                cmd.args(["-Wl,--gc-sections", "-ldl", "-lpthread"]);
            } else if cfg!(target_os = "macos") {
                cmd.arg("-Wl,-dead_strip");
            }
        }
        if cfg!(unix) {
            if parallel {
                cmd.arg("-pthread");
            }
            cmd.arg("-lm");
        }
        driver(cmd.arg("-o").arg(&exe))?;
        exe
    };
    let record = json.then(|| metadata(&artifact, "native")).transpose()?;
    fs::rename(artifact, &path).map_err(|e| output_error(&path, e))?;
    if quiet {
        return Ok(());
    }
    if let Some(v) = record {
        crate::emit_build_json(v);
    } else {
        println!("{}", path.display());
    }
    Ok(())
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn staged_c_flags_preserve_order_and_require_an_executable() {
        let tmp = tempfile::Builder::new()
            .prefix("staged c ")
            .tempdir()
            .unwrap();
        let dir = tmp.path();
        let file = dir.join("user-c.flags");
        assert!(user_c_flags(dir, true).unwrap().is_empty());
        fs::write(&file, "").unwrap();
        assert_eq!(user_c_flags(dir, true).unwrap_err().code, "SHK-B001");
        fs::write(file, "-std=c99 -O3 user_c_imports.c user-c-1.a user-c-0.a").unwrap();
        assert_eq!(
            user_c_flags(dir, false).unwrap(),
            [
                std::ffi::OsString::from("-std=c99"),
                "-O3".into(),
                dir.join("user_c_imports.c").into_os_string(),
                dir.join("user-c-1.a").into_os_string(),
                dir.join("user-c-0.a").into_os_string(),
            ]
        );
    }

    #[test]
    #[cfg(not(shiki_embedded_stage2))]
    fn dev_linker_runs_resolved_plot_package() {
        // A unit-test executable cannot act as the source emitter itself.
        if std::env::var_os("SHIKI_STAGE2_BIN").is_none() {
            return;
        }
        let entry = include_str!("../../tests/fixtures/plot_export_png.shiki");
        let (modules, sources): (Vec<_>, Vec<_>) = std::iter::once(("@", entry))
            .chain(shiki_interpreter::all_standard_modules())
            .map(|(m, text)| (m.to_owned(), (format!("{m}.shiki"), text.to_owned())))
            .unzip();
        let request = package_core(&sources, &modules).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("plot.exe");
        publish(
            Program::Package {
                request: &request,
                sources: &sources,
                policy: "",
            },
            dir.path().join("main.shiki"),
            exe.to_str(),
            false,
            false,
            false,
        )
        .unwrap();
        let out = Command::new(exe).current_dir(dir.path()).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stdout.is_empty());
    }

    #[test]
    fn dev_linker_refuses_stage2_host_imports_before_staging() {
        use shiki_interpreter::ir::{self, core::Op};
        let source = "fn main() -> Result[Int, String] effects { Console } { Ok(1) }";
        let ast = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        let mut core = ir::lower_checked_to_core(&checked).unwrap();
        core.operations[0].item.name = "Clock.now_millis".into();
        let result = core.functions[0].blocks[0]
            .instructions
            .iter_mut()
            .find(|i| matches!(i.op, Op::Variant(..)))
            .unwrap();
        result.op = Op::Perform(ir::EffectOpId(0), vec![]);
        let unsupported = emit(
            Some(&ir::verify(&core).unwrap()),
            &checked,
            &[("main.shiki".into(), source.into())],
            || panic!("unexpected staging"),
            None,
            false,
            false,
            false,
        )
        .unwrap()
        .unwrap_err();
        assert_eq!(
            unsupported.feature,
            "native host operations require Stage 2"
        );
    }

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
    U depth, limit;
    const U *cancel;
    U frame;
    Trap trap;
    const void *callbacks;
    void *user;
    U *callers;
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
        let rt = runtime(dir, &cc, "", false).unwrap();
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
