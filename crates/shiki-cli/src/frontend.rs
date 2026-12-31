//! ADR 0310. Select the compiler once, before any host command consumes argv.
use crate::pipeline::Requested;
use std::{
    env,
    path::Path,
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
};

/// Records whether `frontend::dispatch` handed a Stage 2 build off to the host
/// in this process, independent of `SHIKI_PIPELINE_TRACE` (ADR 0373).
static STAGE2_HANDOFF_RECORDED: AtomicBool = AtomicBool::new(false);

pub fn handed_off() -> bool {
    STAGE2_HANDOFF_RECORDED.load(Ordering::SeqCst)
}

/// The package root directory whose `src/` holds `file`, if any (single source
/// of truth shared with host `open_file` in `main.rs`).
pub fn owning_package_dir(file: &Path) -> Option<std::path::PathBuf> {
    let file = std::fs::canonicalize(file).ok()?;
    file.ancestors()
        .skip(1)
        .find(|dir| dir.join("shiki.toml").is_file() && file.starts_with(dir.join("src")))
        .map(Path::to_owned)
}

/// A test path below a package root. Resolve symlinks before looking for
/// the closest manifest, so the selected path and its imports agree.
pub fn test_package(path: &Path) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let path = std::fs::canonicalize(path).ok()?;
    let root = find_manifest_root(&path)?;
    (path != root
        && path != root.join("shiki.toml")
        && !crate::package::workspace::is_virtual_workspace_dir(&root))
    .then_some((root, path))
}

/// Return whether `dest` is a regular non-symlink WebAssembly binary (`\0asm`)
/// safe to remove as a stale build artifact (ADR 0373).
fn is_wasm_artifact(dest: &Path) -> bool {
    use std::io::Read;
    if !std::fs::symlink_metadata(dest).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(dest) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && magic == *b"\0asm"
}

/// Centralized Wasm build output path resolution matching `compiler/cli.shiki`
/// and host builds (ADR 0373):
/// - explicit `-o` when given
/// - `<package_root>/target/<stem>.wasm` (or `target/main.wasm` for `shiki.toml` / directory)
/// - `<stem>.wasm` for standalone `.shiki` files
pub fn wasm_build_destination(
    entry: Option<&Path>,
    package_root: Option<&Path>,
    output: Option<&str>,
) -> std::path::PathBuf {
    if let Some(out) = output {
        return std::path::PathBuf::from(out);
    }
    if let Some(root) = package_root {
        let name = entry
            .filter(|p| !p.is_dir() && p.extension().is_some_and(|e| e == "shiki"))
            .and_then(Path::file_name)
            .unwrap_or_else(|| std::ffi::OsStr::new("main.wasm"));
        return root.join("target").join(name).with_extension("wasm");
    }
    if let Some(p) = entry {
        if p.is_dir() {
            return p.join("target").join("main.wasm");
        }
        if p.file_name().is_some_and(|n| n == "shiki.toml") {
            let root = p
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            return root.join("target").join("main.wasm");
        }
        return p.with_extension("wasm");
    }
    if Path::new("shiki.toml").is_file() {
        Path::new("target").join("main.wasm")
    } else {
        Path::new("main.wasm").to_path_buf()
    }
}

/// Remove a stale regular Wasm output artifact (`\0asm`) after a failed build (ADR 0373).
/// Never removes non-Wasm files (such as `README.md`, `policy.json`, `shiki.toml`),
/// `.shiki` source files, symlinks, directories, or the input file.
pub fn remove_stale_wasm_output(dest: &Path, input: Option<&Path>) {
    if dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("shiki"))
        || dest
            .file_name()
            .is_some_and(|n| n == "shiki.toml" || n == "shiki.lock")
    {
        return;
    }
    if !is_wasm_artifact(dest) {
        return;
    }
    if let Some(src) = input
        && (dest == src
            || std::fs::canonicalize(dest)
                .ok()
                .zip(std::fs::canonicalize(src).ok())
                .is_some_and(|(a, b)| a == b))
    {
        return;
    }
    let _ = std::fs::remove_file(dest);
}

fn find_manifest_root(entry: &Path) -> Option<std::path::PathBuf> {
    let mut dir = if entry.is_dir() {
        entry
    } else {
        entry
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    };
    loop {
        if dir.join("shiki.toml").is_file() {
            return Some(dir.to_path_buf());
        }
        let parent = dir.parent()?;
        if parent.as_os_str().is_empty() {
            return Path::new("shiki.toml")
                .is_file()
                .then(|| Path::new(".").to_path_buf());
        }
        dir = parent;
    }
}

fn wasm_build_paths(
    flags: &[String],
    stage2_direct: bool,
) -> Option<(std::path::PathBuf, Option<&Path>)> {
    if flags.first().map(String::as_str) != Some("build") {
        return None;
    }
    let mut target: Option<&str> = None;
    let mut output: Option<&str> = None;
    let mut entry: Option<&str> = None;
    let mut iter = flags[1..].iter();
    while let Some(arg) = iter.next() {
        let value = if takes_value(arg) {
            iter.next().map(String::as_str)
        } else {
            None
        };
        match arg.as_str() {
            "--bindings" | "--emit" | "--save-temps" | "--compiler-host" => return None,
            "--target" => target = value,
            "-o" => output = value,
            s if s.starts_with('-') => {}
            s if entry.is_none() => entry = Some(s),
            _ => {}
        }
    }
    if !matches!(target, None | Some("wasm" | "wasip2" | "wasm-gc")) {
        return None;
    }
    let entry_path = entry.map(Path::new);
    // Match `compiler/cli.shiki:1051,1230` when Stage 2 owns the build: an
    // explicit `.shiki` path (`!project`) writes a sibling `.wasm` even inside
    // a package directory. When the host owns the build (preflight for
    // `--pipeline legacy`, `--offline`, etc.), `main.rs` only treats a file as
    // belonging to a package when it lives under `<package_root>/src/`
    // (`owning_package_dir`).
    let explicit_shiki = entry_path.is_some_and(|p| p.extension().is_some_and(|e| e == "shiki"));
    let package_root = if explicit_shiki {
        if stage2_direct {
            None
        } else {
            entry_path.and_then(owning_package_dir)
        }
    } else {
        entry_path.and_then(find_manifest_root)
    };
    let dest = wasm_build_destination(entry_path, package_root.as_deref(), output);
    Some((dest, entry_path))
}

fn stale_wasm_build_target(
    flags: &[String],
    stage2_direct: bool,
) -> Option<(std::path::PathBuf, Option<&Path>)> {
    let (dest, entry_path) = wasm_build_paths(flags, stage2_direct)?;
    if dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("shiki"))
        || dest
            .file_name()
            .is_some_and(|n| n == "shiki.toml" || n == "shiki.lock")
    {
        return None;
    }
    if let Some(src) = entry_path
        && (dest == src
            || std::fs::canonicalize(&dest)
                .ok()
                .zip(std::fs::canonicalize(src).ok())
                .is_some_and(|(a, b)| a == b))
    {
        return None;
    }
    Some((dest, entry_path))
}

fn cleanup_stale_wasm_build_output(flags: &[String], stage2_direct: bool) {
    if let Some((dest, entry_path)) = stale_wasm_build_target(flags, stage2_direct) {
        remove_stale_wasm_output(&dest, entry_path);
    }
}

// Bound direct WASI compilation by the size of a single function. Expanded
// literals can create tens of thousands of live IR definitions before the
// emitter has a chance to color locals. Count expressions, not file bytes,
// so comments and packages with many small functions stay on the direct path.
// The name of the first such function locates the shortcut in the route trace.
pub fn large_wasi_body(program: &shiki_syntax::Program) -> Option<shiki_syntax::Span> {
    const LIMIT: usize = 50_000;
    let large = |f: &&shiki_syntax::Function| {
        if f.body.span.end.saturating_sub(f.body.span.start) < LIMIT {
            return false;
        }
        let mut count = 0;
        f.body.any(&mut |_| {
            count += 1;
            count > LIMIT
        })
    };
    program.functions.iter().find(large).map(|f| f.name.span)
}

// Move `updates_maps` to `crate::stage2_detect` so lexical/syntactic detection
// is centralized and never uses raw substring checks like `text.contains("dyn")`.

fn stage0_requested(args: impl Iterator<Item = String>) -> bool {
    let mut args = args.take_while(|s| s != "--");
    args.any(|arg| arg == "--frontend") && args.next().as_deref() == Some("stage0")
}

/// Whether the user selected Stage 0, also on a build with Stage 2.
pub(crate) fn stage0_selected() -> bool {
    env::var("SHIKI_FRONTEND").as_deref() == Ok("stage0") || stage0_requested(env::args().skip(1))
}

// Integration shards exercise both the seed and the self-hosted driver.
// Installing the JS compiler must leave unrelated requests (including
// version, check and explicitly selected Stage 0) on their usual route.
fn external() -> Option<std::ffi::OsString> {
    env::var_os("SHIKI_STAGE2_BIN").or_else(|| {
        let compiler = env::var_os("SHIKI_TEST_JS_STAGE2")?;
        let mut args = env::args_os().skip(1).take_while(|a| a != "--");
        let mut previous_target = false;
        (!cfg!(shiki_embedded_stage2)
            && !stage0_selected()
            && args.any(|a| {
                let js = a == "--target=js" || previous_target && a == "js";
                previous_target = a == "--target";
                js
            }))
        .then_some(compiler)
    })
}

pub fn primary() -> &'static str {
    if stage0_selected() {
        "stage0"
    } else if cfg!(shiki_embedded_stage2) || external().is_some() {
        "stage2"
    } else {
        "stage0"
    }
}

#[cfg(shiki_embedded_stage2)]
pub fn embedded_entry(args: Vec<String>) -> Option<u8> {
    embedded(args)
}

#[cfg(shiki_embedded_stage2)]
fn embedded(args: Vec<String>) -> Option<u8> {
    use shiki_compiler::compiler_host::*;
    unsafe extern "C" {
        fn shiki_stage2_entry() -> i32;
    }
    // GNU ld may scan the Rust rlib before encountering the C archive.
    // Keep all four exported callbacks reachable from the Rust side too.
    std::hint::black_box((
        shiki_host_v1_invoke as *const (),
        shiki_host_v1_number as *const (),
        shiki_host_v1_float_text as *const (),
        shiki_compiler::shiki_emit_v1 as *const (),
    ));
    set_stage2_args(args);
    // SAFETY: the linked compiler and its runtime come from the same capture.
    // Requests, including watch rebuilds and LSP queries, are serialized.
    let status = unsafe { shiki_stage2_entry() };
    let handoff = finish_stage2();
    if status == 0 && handoff {
        None
    } else {
        Some(status as u8)
    }
}

pub(crate) fn invoke(args: Vec<String>) -> Option<ExitCode> {
    if let Some(binary) = external() {
        // A separate compiler cannot use the in-process request bit. A
        // successful exit alone never means "run this program again".
        let result = (|| -> std::io::Result<_> {
            let dir = tempfile::tempdir()?;
            let marker = dir.path().join("host-backend");
            shiki_compiler::compiler_host::write_preparation(&marker)?;
            let mut cmd = std::process::Command::new(binary);
            // Internal queries read the marker payload. Never let their CRT
            // inherit the LSP reader's blocked stdin handle on Windows.
            // Public analysis/module-info and interactive run still use stdin.
            if crate::current_command() == "lsp" || marker.with_extension("inputs").is_file() {
                cmd.stdin(std::process::Stdio::null());
            }
            if shiki_compiler::incremental::disabled_for_children() {
                cmd.env("SHIKI_NO_CACHE", "1");
            }
            let (graph_offline, graph_registry) =
                shiki_compiler::compiler_host::stage2_graph_options();
            if graph_offline {
                cmd.env("SHIKI_STAGE2_OFFLINE", "1");
            } else {
                cmd.env_remove("SHIKI_STAGE2_OFFLINE");
            }
            if shiki_compiler::compiler_host::js_minify() {
                cmd.env("SHIKI_STAGE2_JS_MINIFY", "1");
            } else {
                cmd.env_remove("SHIKI_STAGE2_JS_MINIFY");
            }
            if let Some(reg) = graph_registry {
                cmd.env("SHIKI_STAGE2_REGISTRY", reg);
            } else {
                cmd.env_remove("SHIKI_STAGE2_REGISTRY");
            }
            let mut args = args;
            shiki_compiler::incremental::report::forward(&mut args);
            let status = cmd
                .args(args)
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_JS_STAGE2")
                .env("SHIKI_STAGE2_HANDOFF", &marker)
                .status()?;
            shiki_compiler::compiler_host::read_preparation(&marker)?;
            let translations = marker.with_extension("sources");
            if status.success() && translations.is_file() {
                for line in std::fs::read_to_string(translations)?.lines() {
                    let (original, translated) = serde_json::from_str(line)?;
                    shiki_compiler::compiler_host::register_source(original, translated);
                }
            }
            Ok(if status.success() && marker.is_file() {
                None
            } else {
                Some(ExitCode::from(status.code().unwrap_or(1) as u8))
            })
        })();
        return result.unwrap_or_else(|error| {
            eprintln!("cannot start Stage 2: {error}");
            Some(ExitCode::FAILURE)
        });
    }
    #[cfg(shiki_embedded_stage2)]
    return embedded(args).map(ExitCode::from);
    #[cfg(not(shiki_embedded_stage2))]
    None
}

/// Format syntax that only Stage 2 parses, such as an array spread. `None`
/// for a syntax error.
pub fn format_host(source: &str) -> Option<String> {
    use shiki_compiler::compiler_host;
    if primary() != "stage2" || source.is_empty() {
        return None;
    }
    compiler_host::begin_preparation(vec![source.to_owned()]);
    let result = invoke(vec!["format-host".into()]);
    let text = compiler_host::finish_preparation();
    (result == Some(ExitCode::SUCCESS) && !text.is_empty()).then_some(text)
}

/// The key of the entry module when another module imports it.
pub fn entry_name(source: &str) -> String {
    let tokens = shiki_syntax::lex_recovering(source).0;
    let mut words = tokens
        .iter()
        .filter(|t| {
            !matches!(
                t.kind,
                shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
            )
        })
        .map(|t| t.text(source));
    if words.next() != Some("module") {
        return "__shikiEntry".to_owned();
    }
    let mut entry = words.next().unwrap_or("").to_owned();
    while words.next() == Some(".") {
        entry.push('.');
        entry.push_str(words.next().unwrap_or(""));
    }
    entry
}

fn build_preparation_input(files: &[(String, String)], extra: &[String]) -> Vec<String> {
    let mut input: Vec<_> = files
        .iter()
        .flat_map(|(key, text)| [key.clone(), text.clone()])
        .collect();
    // Like the directory driver, import otherwise unreachable package
    // modules through a virtual root. Visit the real entry first, keeping
    // the host's file order and every byte of the original documents.
    if !extra.is_empty() && !files.is_empty() {
        let entry = entry_name(&files[0].1);
        let mut root = format!("import {entry} as entry0\n");
        for (i, name) in extra.iter().enumerate() {
            root.push_str(&format!("import {name} as extra{i}\n"));
        }
        input[0] = entry;
        input.splice(..0, ["@".into(), root]);
    }
    input
}

/// Authoritative Stage B `requires_stage2` query over an in-memory package
/// snapshot (imports, dependencies, macro expansions and generated
/// declarations, ADR 0389). Skips invoking Stage 2 when Stage A detects no
/// candidate or dynamic declaration.
pub fn requires_stage2_query(files: &[(String, String)], extra: &[String]) -> Option<String> {
    use shiki_compiler::compiler_host;
    if primary() != "stage2" || !crate::stage2_detect::stage_a_package_candidate(files) {
        return None;
    }
    // The route of a standalone file and the guard of its loader ask about the
    // same text. The answer depends on nothing but this snapshot.
    type Answer = (Vec<(String, String)>, Vec<String>, Option<String>);
    static LAST: std::sync::Mutex<Option<Answer>> = std::sync::Mutex::new(None);
    if let Ok(last) = LAST.lock()
        && let Some((asked, with, reason)) = last.as_ref()
        && asked == files
        && with == extra
    {
        return reason.clone();
    }
    let input = build_preparation_input(files, extra);
    compiler_host::begin_preparation(input);
    let result = invoke(vec!["requires-stage2".into()]);
    let reason = compiler_host::finish_preparation();
    let reason = if result == Some(ExitCode::SUCCESS) {
        (!reason.is_empty()).then_some(reason)
    } else {
        files
            .iter()
            .find_map(|(_, s)| crate::stage2_detect::stage_a_requires_stage2_source(s))
            .map(str::to_owned)
    };
    if let Ok(mut last) = LAST.lock() {
        *last = Some((files.to_vec(), extra.to_vec(), reason.clone()));
    }
    reason
}

/// Whether a standalone file is ordinary Stage 0 input, which `run` and
/// `build` give to the host without the Stage 2 checker. Stage B decides on
/// what a macro, `comptime` or `@derive` generates (ADR 0389).
fn ordinary_standalone(source: &str) -> bool {
    use crate::stage2_detect::StandaloneNeed;
    if source.contains("parse") && (source.contains("std.cli") || source.contains("Cli.parse")) {
        return false;
    }
    match crate::stage2_detect::standalone_need(source) {
        StandaloneNeed::Nothing => true,
        StandaloneNeed::Stage2 => false,
        StandaloneNeed::Confirmation => confirmed_stage0(source),
    }
}

fn confirmed_stage0(source: &str) -> bool {
    primary() == "stage2"
        && requires_stage2_query(&[("@".to_owned(), source.to_owned())], &[]).is_none()
}

/// The Stage 0-only guidance of this run. A source tree or an embedded
/// Stage 2 can rewrite `f"..."` before the frozen parser reads it (`load`).
pub(crate) fn guidance() -> crate::stage2_detect::Guidance {
    use crate::stage2_detect::Guidance;
    if stage0_selected() {
        Guidance::FeaturesOnly
    } else if matches!(
        crate::backend::source_emitter("emit-library-source"),
        Ok(Some(_))
    ) {
        Guidance::ExceptFStrings
    } else {
        Guidance::Syntax
    }
}

/// The refusal of a program that Stage 0 cannot take, whatever its route.
pub fn needs_distributed_cli(reason: &str) -> shiki_syntax::Diagnostic {
    shiki_syntax::Diagnostic::new(
        "SHK-B002",
        shiki_syntax::Span::default(),
        format!(
            "this package uses Stage 2 syntax ({reason}), which requires the distributed Shiki CLI built with Stage 2 (not a Stage 0-only build)"
        ),
    )
}

/// Guard unmigrated or host-only commands (`lint`, `doc`, `debug`, `profile`,
/// `fuzz`, `notebook`, `repl` evaluation, `--watch`, `--all`, etc.) so a
/// `requires_stage2` package never falls through to the legacy Stage 0 checker.
pub fn guard_unmigrated_sources(
    cmd: &str,
    files: &[(String, String)],
    extra: &[String],
) -> shiki_syntax::Fallible<()> {
    use shiki_syntax::{Diagnostic, Span};
    if primary() == "stage2" {
        if let Some(reason) = requires_stage2_query(files, extra) {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                format!("`shiki {cmd}` does not support packages requiring Stage 2 ({reason}) yet"),
            ));
        }
    } else if let Some(reason) =
        crate::stage2_detect::stage0_only_reason_for_sources(files, guidance())
    {
        return Err(needs_distributed_cli(reason));
    }
    Ok(())
}

// Run the same Stage 2 source passes for commands owned by the host.
// Never reuse a prior request: an imported default can change even when
// the caller's bytes (the translation lookup key) have not.
pub fn prepare_host(
    files: &[(String, String)],
    extra: &[String],
) -> shiki_syntax::Fallible<Vec<shiki_syntax::Diagnostic>> {
    use shiki_compiler::compiler_host;
    use shiki_syntax::{Diagnostic, Span};
    // The command driver already prepared this exact snapshot. Starting a
    // second preparation would discard its typed CLI projection.
    if files.iter().any(|(_, text)| {
        text.contains("parse")
            && compiler_host::host_origin(text)
                .0
                .contains("fn shikiCliScan(")
    }) {
        return Ok(Vec::new());
    }
    let needed = primary() == "stage2"
        && files
            .iter()
            .any(|(_, s)| crate::stage2_detect::needs_host_preparation(s));
    if !needed {
        compiler_host::begin_preparation(Vec::new());
        return Ok(Vec::new());
    }
    let input = build_preparation_input(files, extra);
    compiler_host::begin_preparation(input);
    let result = invoke(vec!["prepare-host".into()]);
    let messages = compiler_host::finish_preparation();
    let failure = || {
        Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "Stage 2 host preparation failed",
        )
    };
    if result != Some(ExitCode::SUCCESS) {
        return Err(failure());
    }
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    type Message = (String, usize, usize, usize, String);
    let messages: Vec<Message> = serde_json::from_str(&messages).map_err(|_| failure())?;
    messages
        .into_iter()
        .map(|(code, file, start, end, message)| {
            let code = match code.as_str() {
                "SHK-T001" => "SHK-T001",
                "SHK-T002" => "SHK-T002",
                _ => return Err(failure()),
            };
            let file = file
                .checked_sub(usize::from(!extra.is_empty()))
                .ok_or_else(failure)?;
            if files
                .get(file)
                .and_then(|(_, s)| s.get(start..end))
                .is_none()
            {
                return Err(failure());
            }
            Ok(Diagnostic::new(code, Span { file, start, end }, message))
        })
        .collect()
}

/// `--json` is short for `--format json` on every command that has it. Each
/// parser, also the one of Stage 2, then knows a single spelling (#1135).
fn json_alias(args: &mut Vec<String>) {
    // `policy` has its own parser, which accepts and compares both.
    if !args
        .first()
        .is_some_and(|cmd| cmd != "policy" && crate::help::accepts_format_json(cmd))
    {
        return;
    }
    let mut i = 1;
    while i < args.len() && args[i] != "--" {
        if args[i] == "--json" {
            args.splice(i..=i, ["--format".into(), "json".into()]);
        }
        i += if takes_value(&args[i]) { 2 } else { 1 };
    }
}

// Normalize before dispatch so the host receives the same options on handoff.
use shiki_compiler::incremental::takes_value;

pub fn normalize(args: &mut Vec<String>) {
    json_alias(args);
    if !matches!(
        args.first().map(String::as_str),
        Some("run" | "build" | "check" | "test" | "bench" | "prove" | "science")
    ) {
        return;
    }
    let mut i = 1;
    while i < args.len() && args[i] != "--" {
        if let Some((flag, value)) = args[i].split_once('=')
            && flag.starts_with("--")
            && takes_value(flag)
        {
            let value = value.to_owned();
            args[i] = flag.to_owned();
            args.insert(i + 1, value);
        }
        i += if takes_value(&args[i]) { 2 } else { 1 };
    }
}

pub fn debug_options(args: &mut Vec<String>) {
    if args.first().is_some_and(|s| s == "prove") {
        let _ = crate::NO_DBG.set(true);
        return;
    }
    if !matches!(
        args.first().map(String::as_str),
        Some("run" | "test" | "bench" | "build")
    ) {
        return;
    }
    let mut flags = args.iter().skip(1).take_while(|s| *s != "--");
    let mut path = Path::new(".");
    let mut off = env::var("SHIKI_NO_DBG").as_deref() == Ok("1");
    let mut explicit = false;
    while let Some(s) = flags.next() {
        if s == "--no-dbg" {
            explicit = true;
        } else if takes_value(s) {
            flags.next();
        } else if !s.starts_with('-') {
            path = Path::new(s);
        }
    }
    let absolute = std::path::absolute(path);
    let path = absolute.as_deref().unwrap_or(path);
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(Path::new("."))
    };
    if let Some(manifest) = dir
        .ancestors()
        .map(|p| p.join("shiki.toml"))
        .find(|p| p.is_file())
        && let Ok(text) = std::fs::read_to_string(manifest)
        && let Ok(doc) = text.parse::<toml_edit::DocumentMut>()
        && doc
            .get("build")
            .and_then(|b| b.get("debug_trace"))
            .and_then(|b| b.as_bool())
            == Some(false)
    {
        off = true;
    }
    if off && !explicit {
        args.insert(1, "--no-dbg".into());
    }
    let _ = crate::NO_DBG.set(off || explicit);
}

/// Internal embedded Stage 2 emitter commands invoked by `backend::source_emitter`
/// (which accept their own boolean `--package` flag, not the CLI workspace selector).
pub(crate) fn is_internal_stage2_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "emit-wasi" | "emit-wit" | "emit-outline" | "emit-component" | "emit-library-source"
    )
}

/// Whether `args` targets a workspace (via explicit `--workspace` / `-p` /
/// `--package`, or an implicit virtual `[workspace]` root), so direct Stage 2
/// single-package dispatch must defer to the host workspace batch runner.
pub fn is_workspace_invocation(args: &[String]) -> bool {
    let Some(cmd) = args.first().map(String::as_str) else {
        return false;
    };
    if is_internal_stage2_command(cmd) {
        return false;
    }
    let Some(flags) = args[1..].split(|s| s == "--").next() else {
        return false;
    };
    let mut entry: Option<&str> = None;
    let mut i = 0;
    while i < flags.len() {
        let arg = flags[i].as_str();
        if arg == "--workspace"
            || arg == "-p"
            || arg.starts_with("-p=")
            || (cmd != "add" && (arg == "--package" || arg.starts_with("--package=")))
        {
            return true;
        }
        if takes_value(arg) && !arg.contains('=') {
            i += 2;
            continue;
        }
        if !arg.starts_with('-') && entry.is_none() {
            entry = Some(arg);
        }
        i += 1;
    }
    if !matches!(cmd, "fmt" | "check" | "lint" | "test" | "doc" | "build") {
        return false;
    }
    match entry {
        None => crate::package::workspace::is_in_virtual_workspace(None),
        Some(path) => {
            Path::new(path).is_dir()
                && crate::package::workspace::is_virtual_workspace_dir(Path::new(path))
        }
    }
}

/// Dispatch a single workspace member GPU/WebGPU build through Stage 2 when
/// Stage 2 is the active primary frontend.
pub fn dispatch_member_gpu_build(
    member_dir: &Path,
    target: Option<&str>,
    webgpu: bool,
    output: Option<&str>,
    pipeline_flag: Option<&str>,
    locked: bool,
    json: bool,
) -> Option<ExitCode> {
    if primary() != "stage2" {
        return None;
    }
    let mut args = vec![
        "build".to_owned(),
        member_dir.to_string_lossy().into_owned(),
    ];
    if let Some(t) = target {
        args.push("--target".into());
        args.push(t.to_owned());
    }
    if webgpu {
        args.push("--webgpu".into());
    }
    if let Some(out) = output {
        args.push("-o".into());
        args.push(out.to_owned());
    }
    if let Some(p) = pipeline_flag {
        args.push("--pipeline".into());
        args.push(p.to_owned());
    }
    if locked {
        args.push("--locked".into());
    }
    if json {
        args.push("--format".into());
        args.push("json".into());
    }
    dispatch(&args)
}

// Package execution needs main, but a JS library build exports the public
// functions of src/lib.shiki. Pass the resolved entry to the direct compiler
// and retain the package output convention of ADR 0131.
fn js_library_output(request: &mut [String]) -> Option<std::path::PathBuf> {
    let mut iter = request.iter_mut().skip(1);
    while let Some(arg) = iter.next() {
        if takes_value(arg) {
            iter.next();
        } else if !arg.starts_with('-') {
            let path = Path::new(arg);
            let root = if path.is_dir() {
                path
            } else if path.file_name()? == "shiki.toml" {
                path.parent()?
            } else {
                return None;
            };
            let root = std::fs::canonicalize(root.join("shiki.toml")).ok()?;
            let root = root.parent()?;
            let library = root.join("src/lib.shiki");
            if root.join("src/main.shiki").exists() || !library.is_file() {
                return None;
            }
            *arg = library.display().to_string();
            return Some(root.join("target/lib.js"));
        }
    }
    None
}

pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    STAGE2_HANDOFF_RECORDED.store(false, Ordering::SeqCst);
    if is_workspace_invocation(args) {
        return None;
    }
    let flags = args.split(|s| s == "--").next()?;
    let webgpu = flags.iter().any(|s| s == "--webgpu");
    // The host rejects these together. Neither GPU route below knows the flag.
    if (webgpu || flags.windows(2).any(|a| a == ["--target", "gpu"]))
        && flags.iter().any(|s| s == "--minify")
    {
        return None;
    }
    if primary() != "stage2" {
        let json = flags.windows(2).any(|a| a == ["--format", "json"])
            || flags.iter().any(|a| a == "--format=json");
        if webgpu && matches!(args.first()?.as_str(), "run" | "build") {
            return Some(crate::report(
                "webgpu",
                "",
                shiki_syntax::Diagnostic::new(
                    "SHK-B002",
                    shiki_syntax::Span::default(),
                    "--webgpu requires a Stage 2 compiler. For CPU execution omit --webgpu or use --target interpreter.",
                ),
                json,
            ));
        }
        if matches!(args.first()?.as_str(), "module-info" | "analysis") {
            return Some(crate::report(
                &args[0],
                "",
                shiki_syntax::Diagnostic::new(
                    "SHK-B002",
                    shiki_syntax::Span::default(),
                    format!(
                        "`shiki {}` requires the distributed Shiki CLI built with Stage 2 (not a Stage 0-only build)",
                        args[0]
                    ),
                ),
                json,
            ));
        }
        if matches!(
            args.first()?.as_str(),
            "run"
                | "build"
                | "check"
                | "test"
                | "bench"
                | "prove"
                | "lint"
                | "doc"
                | "debug"
                | "profile"
                | "fuzz"
                | "inspect"
                | "patch"
                | "notebook"
        ) {
            let cmd = args.first()?.as_str();
            let mut iter = flags.iter().skip(1);
            let mut entry: Option<&str> = None;
            while let Some(arg) = iter.next() {
                if takes_value(arg) {
                    iter.next();
                } else if cmd == "notebook" && entry.is_none() && arg == "serve" {
                    continue;
                } else if !arg.starts_with('-') && entry.is_none() {
                    entry = Some(arg.as_str());
                }
            }
            if cmd == "notebook" && entry.is_none() {
                return None;
            }
            let entry = entry.unwrap_or_else(|| {
                if Path::new("shiki.toml").exists() {
                    "."
                } else {
                    "main.shiki"
                }
            });
            if let Some((file, reason)) = crate::stage2_detect::stage0_only_reason_for_path(
                Path::new(entry),
                matches!(cmd, "check" | "test"),
                guidance(),
            ) {
                return Some(crate::report(
                    &file.display().to_string(),
                    "",
                    needs_distributed_cli(reason),
                    json,
                ));
            }
        }
        return None;
    }
    if matches!(
        args.first().map(String::as_str),
        Some("module-info" | "analysis" | "requires-stage2")
    ) {
        #[cfg(shiki_embedded_stage2)]
        if let Some(marker) = env::var_os("SHIKI_STAGE2_HANDOFF")
            && external().is_none()
        {
            let marker = Path::new(&marker);
            let inputs_path = marker.with_extension("inputs");
            let input: Vec<String> = if inputs_path.is_file() {
                match std::fs::read(&inputs_path)
                    .and_then(|b| serde_json::from_slice(&b).map_err(std::io::Error::other))
                {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("invalid Stage 2 query inputs: {e}");
                        return Some(ExitCode::FAILURE);
                    }
                }
            } else {
                Vec::new()
            };
            shiki_compiler::compiler_host::begin_preparation(input);
            let status = embedded(args.to_vec()).unwrap_or(1);
            let out = shiki_compiler::compiler_host::finish_preparation();
            let allow_empty = args.first().map(String::as_str) == Some("requires-stage2");
            if status == 0
                && (!out.is_empty() || allow_empty)
                && let Err(e) = std::fs::write(marker.with_extension("diagnostics"), out)
            {
                eprintln!("cannot write Stage 2 query diagnostics: {e}");
                return Some(ExitCode::FAILURE);
            }
            return Some(ExitCode::from(status));
        }
        return invoke(args.to_vec());
    }
    #[cfg(shiki_embedded_stage2)]
    if args.first().is_some_and(|s| is_internal_stage2_command(s)) {
        return embedded(args.to_vec()).map(ExitCode::from);
    }
    // GPU has its own verified Core service. Trace collection must not
    // turn a Stage 2 request into a Stage 0 preflight.
    if matches!(args.first()?.as_str(), "run" | "build" | "science")
        && (webgpu || flags.windows(2).any(|a| a == ["--target", "gpu"]))
    {
        let pipeline = flags
            .windows(2)
            .find(|a| a[0] == "--pipeline")
            .map(|a| a[1].as_str());
        // Resolve the environment here too. The host handles legacy run and
        // records the refusal of legacy build/science before either frontend.
        let selected = match crate::pipeline::select(pipeline) {
            Ok(crate::pipeline::Requested::Legacy) if webgpu => {
                let target = flags
                    .windows(2)
                    .find(|a| a[0] == "--target")
                    .map_or("wasm", |a| a[1].as_str());
                crate::pipeline::reject_legacy(&args[0], target);
                return Some(crate::report(
                    "webgpu",
                    "",
                    shiki_syntax::Diagnostic::new(
                        "SHK-B001",
                        shiki_syntax::Span::default(),
                        "--webgpu requires the core pipeline",
                    ),
                    flags.windows(2).any(|a| a == ["--format", "json"]),
                ));
            }
            Ok(crate::pipeline::Requested::Legacy) => return None,
            Err((opt, value)) => {
                return Some(crate::invalid_value(
                    opt,
                    Some(&value),
                    crate::pipeline::Requested::VALUES,
                ));
            }
            Ok(selected) => selected,
        };
        let mut direct = args.to_vec();
        if pipeline.is_none() && selected == crate::pipeline::Requested::Core {
            direct.splice(1..1, ["--pipeline".into(), "core".into()]);
        }
        if args[0] != "science" {
            let mut iter = flags.iter().skip(1);
            let mut entry = false;
            while let Some(arg) = iter.next() {
                if takes_value(arg) {
                    iter.next();
                } else if !arg.starts_with('-') {
                    entry = true;
                }
            }
            if !entry {
                direct.insert(
                    1,
                    if Path::new("shiki.toml").exists() {
                        ".".into()
                    } else {
                        "main.shiki".into()
                    },
                );
            }
        }
        let code = invoke(direct).unwrap_or(ExitCode::FAILURE);
        if code != ExitCode::SUCCESS && code != ExitCode::from(2) {
            cleanup_stale_wasm_build_output(args, true);
        }
        return Some(code);
    }
    let native = args[0] == "build" && flags.windows(2).any(|a| a == ["--target", "native"]);
    // Only the pipeline decides whether the host compiles instead. Tracing
    // must never do so, and neither does strict Core (ADR 0262).
    let routed = match args[0].as_str() {
        "run" | "build" => true,
        "test" => flags.windows(2).any(|a| a == ["--target", "jit"]),
        _ => false,
    };
    let selected = if routed {
        let flag = flags
            .windows(2)
            .find(|a| a[0] == "--pipeline")
            .map(|a| a[1].as_str());
        crate::pipeline::select(flag)
    } else {
        Ok(Requested::Auto)
    };
    let wasm_build = args[0] == "build"
        && matches!(
            flags
                .windows(2)
                .find(|a| a[0] == "--target")
                .map(|a| a[1].as_str()),
            None | Some("wasm" | "wasip2" | "wasm-gc")
        );
    let pipeline = *selected.as_ref().unwrap_or(&Requested::Auto);
    let gc_build = wasm_build && flags.windows(2).any(|a| a == ["--target", "wasm-gc"]);
    let javascript = flags.windows(2).any(|a| a == ["--target", "js"]);
    let host = !javascript
        && (!wasm_build || (gc_build && pipeline == Requested::Core))
        && env::var(crate::pipeline::FORCE_LEGACY_ENV).as_deref() == Ok("1");
    let (mut request, preflight) = request(args, host, pipeline)?;
    if let Err((opt, value)) = selected {
        return Some(crate::invalid_value(opt, Some(&value), Requested::VALUES));
    }
    let mut library_output = None;
    if javascript && args[0] == "build" && !preflight {
        let library = js_library_output(&mut request);
        if let Some(output) = flags.windows(2).find(|a| a[0] == "-o") {
            // Report the requested destination before staging creates a
            // private temporary filename.
            if let Err(d) = crate::backend::output_parent(Path::new(&output[1])) {
                return Some(crate::report("js", "", d, crate::asks_json(args)));
            }
        } else if let Some(path) = library {
            if let Err(e) = std::fs::create_dir_all(path.parent().unwrap()) {
                let d = crate::backend::output_error(&path, e);
                return Some(crate::report("js", "", d, crate::asks_json(args)));
            }
            request.extend(["-o".into(), path.display().to_string()]);
            library_output = Some(path);
        }
    }
    if gc_build
        && !preflight
        && let Some((dest, entry)) = wasm_build_paths(flags, true)
        && let Err(d) = crate::backend::wasmgc::check_destination(
            entry.unwrap_or(Path::new("main.shiki")),
            &dest,
        )
    {
        crate::pipeline::unsupported("build", "wasm-gc", &d);
        return Some(crate::report(
            "wasm-gc",
            "",
            d,
            flags.windows(2).any(|a| a == ["--format", "json"])
                || flags.iter().any(|a| a == "--format=json"),
        ));
    }
    if native && !preflight {
        if !flags
            .iter()
            .any(|s| s == "--save-temps" || s == "--profile")
            && let Err(d) = crate::pipeline::validate_native_options()
        {
            return Some(crate::report(
                "native",
                "",
                d,
                flags.windows(2).any(|a| a == ["--format", "json"]),
            ));
        }
        shiki_compiler::compiler_host::set_stage2_stale_wasm(
            stale_wasm_build_target(args, true).map(|(dest, _)| dest),
        );
        let result = invoke(request);
        shiki_compiler::compiler_host::set_stage2_stale_wasm(None);
        if result.is_none() {
            // Even an older compiler returning a bare handoff must not
            // silently retry Core lowering in the seed.
            crate::pipeline::native_handoff(flags);
        }
        return result;
    }
    let graph_offline = flags.iter().any(|s| s == "--offline");
    let graph_registry = flags
        .windows(2)
        .find(|a| a[0] == "--registry")
        .map(|a| std::path::PathBuf::from(&a[1]));
    // For direct Stage 2 `prove` on packages with Stage 2 / dynamic candidates,
    // run authoritative Stage 2 check preflight first so Stage 2 type errors and
    // `requires_stage2` (`SHK-B001`) are reported cleanly before `prove.request`
    // re-parses unspecialized sources or invokes Stage 0 VC generation (ADR 0408).
    if args[0] == "prove" && !preflight {
        let mut iter = request.iter().skip(1);
        let mut entry: Option<&str> = None;
        while let Some(arg) = iter.next() {
            if takes_value(arg) {
                iter.next();
            } else if !arg.starts_with('-') && entry.is_none() {
                entry = Some(arg.as_str());
            }
        }
        if let Some(path) = entry
            && crate::stage2_detect::stage_a_package_candidate_for_path(Path::new(path), false)
        {
            let mut check = vec![
                "check".into(),
                "--for-host".into(),
                "`shiki prove` VC generation".into(),
                "--for-host-meta".into(),
                "prove:wasm".into(),
                path.to_owned(),
            ];
            let is_pkg = !Path::new(path)
                .extension()
                .is_some_and(|ext| ext == "shiki");
            if is_pkg {
                check.push("--no-tests".into());
            }
            if flags.windows(2).any(|a| a == ["--format", "json"])
                || flags.iter().any(|a| a == "--format=json")
            {
                check.push("--format=json".into());
            }
            if flags.iter().any(|s| s == "--locked") {
                check.push("--locked".into());
            }
            shiki_compiler::compiler_host::set_stage2_graph_options(
                graph_offline,
                graph_registry.clone(),
            );
            let check_res = invoke(check);
            shiki_compiler::compiler_host::set_stage2_graph_options(false, None);
            if let Some(code) = check_res.filter(|c| *c != ExitCode::SUCCESS) {
                return Some(code);
            }
            crate::pipeline::route::discard();
        }
    }
    shiki_compiler::compiler_host::set_stage2_graph_options(graph_offline, graph_registry);
    shiki_compiler::compiler_host::set_js_minify(flags.iter().any(|s| s == "--minify"));
    shiki_compiler::compiler_host::set_stage2_stale_wasm(
        stale_wasm_build_target(args, !preflight).map(|(dest, _)| dest),
    );
    let result = invoke(request);
    shiki_compiler::compiler_host::set_stage2_stale_wasm(None);
    shiki_compiler::compiler_host::set_js_minify(false);
    shiki_compiler::compiler_host::set_stage2_graph_options(false, None);
    if preflight {
        let failed = result.filter(|code| *code != ExitCode::SUCCESS);
        if failed.is_none() {
            // The check is not an attempt to build. The host starts afresh.
            crate::pipeline::route::discard();
        }
        if let Some(code) = failed
            && code != ExitCode::from(2)
        {
            cleanup_stale_wasm_build_output(args, false);
        }
        return failed;
    }
    if let Some(code) = result
        && code != ExitCode::SUCCESS
        && code != ExitCode::from(2)
    {
        cleanup_stale_wasm_build_output(args, true);
    }
    if result.is_none() && javascript {
        // A compiler predating the cutover can still return a successful
        // handoff marker. Never recompile a refused JS program on the host.
        let diagnostic = crate::pipeline::refuse_js_handoff(&args[0]);
        return Some(crate::report(
            &args[0],
            "",
            diagnostic,
            crate::asks_json(args),
        ));
    }
    if result.is_none() {
        STAGE2_HANDOFF_RECORDED.store(true, Ordering::SeqCst);
        crate::pipeline::handoff();
    }
    if let Some(output) = library_output
        && result == Some(ExitCode::SUCCESS)
        && !crate::asks_json(args)
    {
        println!("{}", output.display());
    }
    // The compiler is silent about a correct program.
    if args[0] == "check" && result == Some(ExitCode::SUCCESS) && crate::asks_json(args) {
        crate::print_check_ok();
    }
    result
}

// None leaves both execution and usage diagnostics to the host.
fn request(args: &[String], mut host: bool, pipeline: Requested) -> Option<(Vec<String>, bool)> {
    let cmd = args.first()?.as_str();
    if !matches!(cmd, "run" | "build" | "check" | "test" | "bench" | "prove") {
        return None;
    }
    let flags = args[1..].split(|a| a == "--").next()?;
    if cmd != "run" && flags.len() != args.len() - 1 {
        return None;
    }
    let mut target = None;
    let mut entry = None;
    let mut json = false;
    let mut policy = false;
    let mut timeout = false;
    let mut native_options = false;
    let mut minify = false;
    let mut test_host_flags: Vec<String> = Vec::new();
    let mut host_reasons: Vec<String> = Vec::new();
    if host {
        host_reasons.push("legacy fallback".into());
    }
    let (mut wit, mut world) = (0, 0);
    let routed = matches!(cmd, "run" | "build");
    let mut iter = flags.iter();
    while let Some(flag) = iter.next() {
        let value = if takes_value(flag) {
            iter.next()
                .filter(|v| {
                    (!v.is_empty() || (cmd == "test" && flag == "--filter")) && !v.starts_with('-')
                })?
                .as_str()
        } else {
            ""
        };
        match flag.as_str() {
            "--check-budget" if cmd == "bench" => (),
            "--policy" => policy = true,
            "--wit" => wit += 1,
            "--world" => world += 1,
            "--profile" if cmd == "build" && value == "compiler-bootstrap" => (),
            "--compiler-host" if cmd == "build" => (),
            "--js-package" if cmd == "build" && target == Some("js") => (),
            "--js-bench" if cmd == "build" && target == Some("js") => {
                iter.next()?;
            }
            "--wasi-bench" if cmd == "run" => {
                iter.next()?;
                iter.next()?;
                iter.next()?;
            }
            "--target" => target = Some(value),
            "--format" => json = value == "json",
            "--timeout-ms" => timeout = true,
            "--no-dbg" | "--locked" | "--sourcemap" | "-o" | "--filter" | "--cc"
            | "--save-temps" | "--emit" | "--target-env" | "--staging-prefix" | "--iterations"
            | "--warmup" | "--baseline" => (),
            "--suite" | "--all" | "--watch" | "--workspace" | "-p" | "--package" => return None,
            // Stage 2 compiles for both auto and core. Commands without a
            // pipeline still need the host's usage error.
            "--pipeline" if routed => (),
            "--pipeline" | "--release" | "--explain" => native_options = true,
            "--minify" if cmd == "build" => minify = true,
            "--offline" if cmd == "check" => (),
            "--registry" if cmd == "check" => (),
            "--list" | "--failed" | "--no-capture" | "-u" | "--update-snapshots" | "--junit"
            | "--coverage-lcov"
                if cmd == "test" => {}
            s if cmd == "test" && matches!(s.split('=').next(), Some("--coverage" | "--lcov")) => {
                return Some((args.to_vec(), false));
            }
            "--offline" | "-u" | "--update-snapshots" | "--no-capture" | "--failed" => {
                host = true;
                if cmd == "test" {
                    test_host_flags.push(flag.clone());
                } else if flag == "--offline" {
                    host_reasons.push("--offline".into());
                }
            }
            "--proof-terms" | "--emit-lean" | "--emit-certificate" => host = true,
            s if takes_value(s) => {
                host = true;
                if cmd == "test" {
                    test_host_flags.push(s.to_owned());
                }
            }
            s if s.starts_with('-') => return None,
            s if entry.is_none() => entry = Some(s),
            _ => return None,
        }
    }
    // The host reports every misuse of these options.
    if wit + world > 0 && !(cmd == "build" && target == Some("component") && wit == 1 && world <= 1)
    {
        return None;
    }
    if minify && target != Some("js") {
        return None;
    }
    if cmd == "bench"
        && flags.iter().any(|s| s == "--check-budget")
        && target.is_some_and(|t| t != "native")
    {
        return Some((args.to_vec(), false));
    }
    if cmd == "bench" && matches!(target, Some("cpu" | "gpu" | "cpu,gpu" | "gpu,cpu")) && !policy {
        return Some((args.to_vec(), false));
    }
    if cmd == "build" && target.is_none() {
        target = Some("wasm");
    }
    // Refuse legacy JS in the main driver before preflight can run.
    if pipeline == Requested::Legacy && target == Some("js") {
        return None;
    }
    let native_build = cmd == "build" && target == Some("native");
    if pipeline == Requested::Legacy && !native_build {
        host_reasons.push("--pipeline legacy".into());
    }
    host |= (native_options || pipeline == Requested::Legacy) && !native_build;
    let host_policy = policy
        && !(matches!(target, Some("wasm" | "wasip2" | "js"))
            || wit > 0
            || matches!(cmd, "run" | "build") && target == Some("native"));
    // Core execution on the interpreter performs only Console operations, so
    // no policy has anything to grant or to deny there (ADR 0465).
    let interpreted = cmd == "run" && matches!(target, None | Some("interpreter"));
    let host_policy = host_policy && !interpreted;
    if host_policy {
        host_reasons.push("--policy".into());
    }
    host |= host_policy;
    if cmd == "run" && timeout && target != Some("wasip2") {
        host = true;
        host_reasons.push("--timeout-ms".into());
    }
    // Compiled tests get no grants. The host runs them on the interpreter.
    if cmd == "test" && policy {
        test_host_flags.push("--policy".into());
    }
    if cmd == "test"
        && let Some(t) = target
    {
        test_host_flags.push(format!("--target {t}"));
    }
    let default_run = interpreted && !host;
    // The distributed run command defaults to the interpreter.
    host |= matches!((cmd, target), ("run", None) | ("test", Some(_)))
        || !(cmd == "build" && matches!(target, Some("wit" | "component" | "browser")))
            && target.is_some_and(|t| {
                !matches!(t, "native" | "js" | "jit" | "wasm-gc" | "wasm" | "wasip2")
            })
        || (cmd == "bench" && target.is_some_and(|t| t != "native"));
    let path = entry.unwrap_or_else(|| {
        if Path::new("shiki.toml").exists() {
            "."
        } else {
            "main.shiki"
        }
    });
    // Only the host runner can resolve a package while restricting its
    // test plan to one file or subtree.
    if cmd == "test" && entry.is_some() && test_package(Path::new(path)).is_some() {
        return None;
    }
    if !matches!(cmd, "test" | "bench")
        && Path::new(path).is_dir()
        && !Path::new(path).join("shiki.toml").exists()
    {
        return None;
    }
    if Path::new(path).is_dir()
        && crate::package::workspace::is_virtual_workspace_dir(Path::new(path))
    {
        return None;
    }
    if entry.is_none() && crate::package::workspace::is_in_virtual_workspace(None) {
        return None;
    }
    // Named static dimensions and SIMD require seed normalization.
    // Spectral windows are selected by the checked array type in Core.
    if target == Some("js")
        && !host
        && !flags.iter().any(|a| a == "--webgpu")
        && crate::stage2_detect::uses_js_seed_operations(Path::new(path))
        // Interpolation can hide a shadowing const parameter from the
        // seed parser. Confirm the entry with the same query as its loader.
        && (!Path::new(path).is_file()
            || std::fs::read_to_string(path).is_ok_and(|text| confirmed_stage0(&text)))
    {
        // Run check preflight so named arguments and interpolations are
        // bound before seed normalization and the Rust Core emitter.
        host = true;
    }
    // Check the resolved chunk callback on the host before any direct
    // Stage 2 check, build, execution or test can use the serial body.
    if crate::stage2_detect::uses_parallel_chunks(
        Path::new(path),
        matches!(cmd, "check" | "test" | "bench"),
    ) {
        return None;
    }
    // Enforce the direct WASI build budget before either Stage 2 driver
    // lowers the oversized body (ADR 0373). Only embedded runs use the
    // standalone shortcuts for execution.
    let embedded = cfg!(any(shiki_embedded_stage2, test)) && external().is_none();
    if !host
        && target == Some("wasm")
        && (cmd == "build" && pipeline != Requested::Legacy
            || embedded && cmd == "run" && pipeline == Requested::Auto)
        && !policy
        && flags.len() == args.len() - 1
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 50_000)
        && let Ok(text) = std::fs::read_to_string(path)
        && ordinary_standalone(&text)
        && let Ok(program) = shiki_syntax::parse_syntax(&text)
        && let Some(span) = large_wasi_body(&program)
    {
        crate::pipeline::large_function(span, &[(path.to_owned(), text)]);
        STAGE2_HANDOFF_RECORDED.store(true, Ordering::SeqCst);
        crate::pipeline::handoff();
        return None;
    }
    if embedded && matches!(cmd, "run" | "build") {
        // Stage 0 syntax alone does not imply that the host can lower
        // the program. Plain JS and native requests need the same Core
        // emitter as external Stage 2, including for auto and strict Core.
        // Preserve the Stage B compatibility check for generated code
        // that only the host checker accepts (ADR 0389).
        if !host
            && !native_build
            && target == Some("native")
            && !flags.iter().any(|f| {
                matches!(
                    f.as_str(),
                    "--emit"
                        | "--profile"
                        | "--target-env"
                        | "--cc"
                        | "--save-temps"
                        | "--staging-prefix"
                        | "--wasi-bench"
                )
            })
            && Path::new(path).is_file()
            && let Ok(source) = std::fs::read_to_string(path)
            && crate::stage2_detect::standalone_need(&source)
                == crate::stage2_detect::StandaloneNeed::Confirmation
            && !source.contains("par_")
            && !source.contains("Parallel")
            && confirmed_stage0(&source)
        {
            return None;
        }
        // Keep Phase 7's fast path for ordinary, standalone Stage 0 input.
        // `linear`, `dyn`, imports, Map updates, etc. never bypass Stage 2, and
        // Stage B confirms what macros, `comptime` and `@derive` generate.
        if host
            && Path::new(path).is_file()
            && let Ok(text) = std::fs::read_to_string(path)
            && ordinary_standalone(&text)
        {
            return None;
        }
    }
    // Route every other default `shiki run` through Stage 2 so
    // `requires_stage2` packages execute via `execute_core` while ordinary
    // packages hand off to the host interpreter.
    if default_run {
        let mut direct = args.to_vec();
        if entry.is_none() {
            direct.insert(1, path.into());
        }
        direct.insert(1, "--default-interpreter".into());
        return Some((direct, false));
    }
    if !host {
        let mut direct: Vec<String> = Vec::with_capacity(args.len());
        let mut iter = args.iter();
        if let Some(first) = iter.next() {
            direct.push(first.clone());
        }
        while let Some(arg) = iter.next() {
            // The host shortens the module that Stage 2 generates.
            if cmd == "check" && arg == "--offline" || minify && arg == "--minify" {
                continue;
            }
            if cmd == "check" && arg == "--registry" {
                let _ = iter.next();
                continue;
            }
            direct.push(arg.clone());
        }
        if entry.is_none() {
            direct.insert(1, path.into());
        }
        return Some((direct, false));
    }
    if cmd == "test" && !test_host_flags.is_empty() {
        let mut check = vec![
            "test".into(),
            "--for-host".into(),
            format!("test option(s) {}", test_host_flags.join(", ")),
            path.into(),
        ];
        if json {
            check.push("--format=json".into());
        }
        if flags.iter().any(|s| s == "--locked") {
            check.push("--locked".into());
        }
        return Some((check, true));
    }
    let mut check = vec!["check".into(), path.into()];
    // A host run, build or proof does not load the sibling `tests/` of the
    // package, so its preflight must not either.
    let package = !Path::new(path)
        .extension()
        .is_some_and(|ext| ext == "shiki");
    if !host_reasons.is_empty() {
        check.insert(1, "--for-host".into());
        check.insert(2, host_reasons.join(", "));
        if matches!(cmd, "run" | "build" | "prove") {
            let eff_target = target.unwrap_or(if cmd == "run" { "interpreter" } else { "wasm" });
            check.insert(3, "--for-host-meta".into());
            check.insert(4, format!("{cmd}:{eff_target}"));
        }
    } else if cmd != "check" && (package || cmd == "bench" || target == Some("js")) {
        let eff_target = target.unwrap_or(if cmd == "run" { "interpreter" } else { "wasm" });
        check.insert(1, "--for-host-meta".into());
        check.insert(2, format!("{cmd}:{eff_target}"));
    }
    if !matches!(cmd, "check" | "test" | "bench") && package {
        check.push("--no-tests".into());
    }
    if json {
        check.push("--format=json".into());
    }
    if flags.iter().any(|s| s == "--locked") {
        check.push("--locked".into());
    }
    Some((check, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(line: &str) -> Option<(Vec<String>, bool)> {
        let mut args = line.split_whitespace().map(String::from).collect();
        normalize(&mut args);
        request(&args, false, Requested::Auto)
    }

    #[test]
    fn ordinary_native_files_go_straight_to_the_stage2_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ordinary.shiki");
        std::fs::write(&path, "fn main() {}").unwrap();
        for extra in [
            "",
            "--explain --release",
            "--pipeline auto",
            "--pipeline=core",
            "--pipeline legacy",
        ] {
            let line = format!("build --target=native {} {extra}", path.display());
            let (args, preflight) = route(&line).unwrap();
            assert!(!preflight, "{line}");
            assert_eq!(args[0], "build");
        }
    }

    #[test]
    fn plain_compiled_requests_use_the_self_hosted_driver() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ordinary.shiki");
        std::fs::write(&path, "fn main() {}").unwrap();
        for command in [
            "build --target js",
            "run --target js",
            "run --target native",
        ] {
            for pipeline in [Requested::Auto, Requested::Core] {
                let mut args: Vec<_> = command.split_whitespace().map(String::from).collect();
                args.push(path.display().to_string());
                assert_eq!(request(&args, false, pipeline), Some((args, false)));
            }
        }
    }

    #[test]
    fn chunk_routing_follows_imports_and_ignores_unrelated_names() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("main.shiki");
        let helper = dir.path().join("rows.shiki");
        let build = format!("build --target native {}", entry.display());
        std::fs::write(&entry, "import rows\nfn main() { rows.run() }").unwrap();
        std::fs::write(
            &helper,
            r#"module rows
import std.collections
// collections.par_flat_map_chunks
fn par_flat_map_chunks() -> String { "collections.par_flat_map_chunks" }
pub fn run() { let s = par_flat_map_chunks() }
"#,
        )
        .unwrap();
        assert!(route(&build).is_some());
        for body in [
            "import std.collections as c\npub fn run() { let f = c.par_flat_map_chunks }",
            "import std.collections.{par_flat_map_chunks}\npub fn run() { let f = par_flat_map_chunks }",
        ] {
            std::fs::write(&helper, format!("module rows\n{body}")).unwrap();
            assert!(route(&build).is_none(), "{body}");
        }
    }

    #[test]
    fn stage2_stale_wasm_target_matches_cli_shiki_output_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("examples")).unwrap();
        let manifest = root.join("shiki.toml");
        let main_src = root.join("src/main.shiki");
        let example_src = root.join("examples/main.shiki");
        std::fs::write(
            &manifest,
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(&main_src, "fn main() {}\n").unwrap();
        std::fs::write(&example_src, "fn main() {}\n").unwrap();

        let args = |parts: &[&str]| parts.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

        // Explicit .shiki inside a package writes a sibling .wasm under Stage 2,
        // and target/main.wasm under host-routed builds only when inside `src/`.
        let (dest, _) =
            stale_wasm_build_target(&args(&["build", main_src.to_str().unwrap()]), true).unwrap();
        assert_eq!(dest, root.join("src/main.wasm"));
        let (dest, _) = stale_wasm_build_target(
            &args(&["build", main_src.to_str().unwrap(), "--pipeline", "legacy"]),
            false,
        )
        .unwrap();
        assert_eq!(
            dest,
            std::fs::canonicalize(root)
                .unwrap()
                .join("target/main.wasm")
        );

        // Explicit .shiki outside `src/` (e.g. examples/main.shiki) writes sibling .wasm even when host-routed.
        let (dest, _) = stale_wasm_build_target(
            &args(&[
                "build",
                example_src.to_str().unwrap(),
                "--pipeline",
                "legacy",
            ]),
            false,
        )
        .unwrap();
        assert_eq!(dest, root.join("examples/main.wasm"));

        // Package directory writes target/main.wasm.
        let (dest, _) =
            stale_wasm_build_target(&args(&["build", root.to_str().unwrap()]), true).unwrap();
        assert_eq!(dest, root.join("target/main.wasm"));

        // Explicit shiki.toml writes target/main.wasm.
        let (dest, _) =
            stale_wasm_build_target(&args(&["build", manifest.to_str().unwrap()]), true).unwrap();
        assert_eq!(dest, root.join("target/main.wasm"));

        // Explicit -o always wins.
        let custom = root.join("custom.wasm");
        let (dest, _) = stale_wasm_build_target(
            &args(&[
                "build",
                main_src.to_str().unwrap(),
                "-o",
                custom.to_str().unwrap(),
            ]),
            true,
        )
        .unwrap();
        assert_eq!(dest, custom);
    }

    #[test]
    fn map_element_updates_need_stage2() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.shiki");
        for (body, needed) in [
            ("let mut m: Map[Int, Int] = Map.new(); m[1] = 2", true),
            (
                "let m: Map[Int, Int] = Map.new(); m.update_or(1, 2, fn(x) { x })",
                true,
            ),
            ("let m: Map[Int, Int] = Map.new(); m.insert(1, 2)", false),
            // Only types tell these from an array.
            ("let mut a = [1]; a[0] = 2", true),
            ("let mut c = [1].iter().counts(); c[1] += 1", true),
            (
                "let c = [1].iter().counts().update_or(2, 0, fn(n) { n + 1 })",
                true,
            ),
            ("let mut a = [1]; a = a.push(2)", false),
            ("let m: Map[Int, Int] = Map.new(); m.__seed(1, 2)", true),
            ("let m: Map[Int, Int] = Map.new(); m.__key(1)", true),
            ("let m: Map[Int, Int] = Map.new(); m.__value(1)", true),
            ("let m: Map[Int, Int] = Map.new(); m.__entry(1)", true),
        ] {
            std::fs::write(&path, format!("fn main() {{ {body}; () }}")).unwrap();
            let request = route(&format!("run {}", path.display()));
            assert_eq!(request.is_some(), needed, "{body}");
        }
    }

    #[test]
    fn build_defaults_to_wasi_with_policy() {
        let line = "build guest.shiki --policy policy.json -o out.wasm";
        let (args, preflight) = route(line).unwrap();
        assert!(!preflight);
        assert_eq!(args, line.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn build_defaults_to_wasi_for_plain_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("indirect.shiki");
        std::fs::write(&path, "fn main() {}").unwrap();
        let args = vec!["build".into(), path.to_string_lossy().into_owned()];
        assert_eq!(request(&args, false, Requested::Auto), Some((args, false)));
    }

    #[test]
    fn host_without_preflight() {
        for line in [
            "lsp --stdio",
            "check --all f.shiki",
            "check --watch f.shiki",
            "run --watch f.shiki",
            "test --watch f.shiki",
            "run --bogus",
            "run --policy",
            "prove --trust",
        ] {
            assert_eq!(route(line), None, "{line}");
        }
    }

    #[test]
    fn timed_tests_reach_stage2_before_host_execution() {
        for flag in ["--timeout-ms 10", "--timeout-ms=10"] {
            let (args, preflight) = route(&format!("test {flag} file.shiki")).unwrap();
            assert!(!preflight);
            assert_eq!(args, ["test", "--timeout-ms", "10", "file.shiki"]);
        }
    }

    #[test]
    fn library_builds_reach_stage2() {
        for target in ["wit", "component", "browser"] {
            let (args, preflight) = route(&format!("build --target={target} lib.shiki")).unwrap();
            assert!(!preflight);
            assert_eq!(args, ["build", "--target", target, "lib.shiki"]);
        }
    }

    #[test]
    fn wit_contracts_reach_stage2_and_misuse_reaches_the_host() {
        let (args, preflight) =
            route("build --target=component --wit=wit --world a:b/c@1.0.0 lib.shiki").unwrap();
        assert!(!preflight);
        assert_eq!(
            args.join(" "),
            "build --target component --wit wit --world a:b/c@1.0.0 lib.shiki"
        );
        // The contract decides whether the world permits a policy.
        let (args, preflight) =
            route("build --target component --wit a.wit --policy p.json lib.shiki").unwrap();
        assert!(!preflight);
        assert_eq!(args[0], "build");
        for line in [
            "build --target wit --wit a.wit lib.shiki",
            "build --wit a.wit lib.shiki",
            "build --target component --world w lib.shiki",
            "build --target component --wit a --wit b lib.shiki",
            "build --target component --wit a --world b --world c lib.shiki",
            "build --target component lib.shiki --wit",
            "run --target wasm --wit a.wit lib.shiki",
            "check --wit a.wit lib.shiki",
        ] {
            assert_eq!(route(line), None, "{line}");
        }
    }

    #[test]
    fn bindings_preflight_the_entry_then_use_the_host() {
        let (args, preflight) =
            route("build --target js --bindings typescript -o out lib.shiki").unwrap();
        assert!(preflight);
        assert_eq!(args, ["check", "--for-host-meta", "build:js", "lib.shiki"]);

        for flags in ["--bindings=python", "--bindings rust", "--bindings csharp"] {
            let (args, preflight) = route(&format!("build {flags} -o out lib.shiki")).unwrap();
            assert!(preflight);
            assert_eq!(args, ["check", "lib.shiki"]);
        }
    }

    #[test]
    fn proof_values_are_never_entries() {
        for option in ["--trust checked", "--solver z3", "--certificate proof.json"] {
            for flag in [option.to_string(), option.replace(' ', "=")] {
                let (args, preflight) = route(&format!("prove {flag} file.shiki")).unwrap();
                assert!(preflight);
                assert_eq!(args, ["check", "file.shiki"]);
            }
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shiki.toml"), "").unwrap();
        let pkg = dir.path().display().to_string();
        let (args, preflight) = route(&format!("prove --offline {pkg}")).unwrap();
        assert!(preflight);
        assert_eq!(
            args,
            [
                "check",
                "--for-host",
                "--offline",
                "--for-host-meta",
                "prove:wasm",
                pkg.as_str(),
                "--no-tests",
            ]
        );
    }

    #[test]
    fn program_arguments_stay_opaque() {
        let requested = |line: &str| stage0_requested(line.split_whitespace().map(String::from));
        assert!(requested("run --frontend stage0 file.shiki"));
        assert!(!requested("run file.shiki -- --frontend stage0"));
        let (args, preflight) =
            route("run --target=native f.shiki -- --frontend stage0 --trust=x").unwrap();
        assert!(!preflight);
        assert_eq!(
            args,
            [
                "run",
                "--target",
                "native",
                "f.shiki",
                "--",
                "--frontend",
                "stage0",
                "--trust=x"
            ]
        );
    }

    #[test]
    fn host_routed_package_preflight_excludes_tests_only_outside_check_test_bench() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path();
        std::fs::write(
            pkg.join("shiki.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let p = pkg.to_string_lossy();
        let meta = |reason: &[&str]| -> Vec<String> {
            [&["check"], reason, &[p.as_ref(), "--no-tests"]]
                .concat()
                .into_iter()
                .map(String::from)
                .collect()
        };
        let (args, preflight) = route(&format!("run --target interpreter {p}")).unwrap();
        // Stage 2 runs this package itself, and `run` never loads tests/.
        assert!(!preflight);
        assert_eq!(
            args,
            [
                "run",
                "--default-interpreter",
                "--target",
                "interpreter",
                p.as_ref()
            ]
        );
        let (args, preflight) = route(&format!("run --offline {p}")).unwrap();
        assert!(preflight);
        assert_eq!(
            args,
            meta(&[
                "--for-host",
                "--offline",
                "--for-host-meta",
                "run:interpreter"
            ])
        );
        let (args, preflight) = route(&format!(
            "build --target js --bindings typescript -o out {p}"
        ))
        .unwrap();
        assert!(preflight);
        assert_eq!(args, meta(&["--for-host-meta", "build:js"]));
        let (args, preflight) = request(
            &["build".into(), p.as_ref().into()],
            false,
            Requested::Legacy,
        )
        .unwrap();
        assert!(preflight);
        assert_eq!(
            args,
            meta(&[
                "--for-host",
                "--pipeline legacy",
                "--for-host-meta",
                "build:wasm"
            ])
        );
        let (args, preflight) = route(&format!("prove --trust checked {p}")).unwrap();
        assert!(preflight);
        assert_eq!(args, meta(&["--for-host-meta", "prove:wasm"]));
        let (args, preflight) = route(&format!("test --junit report.xml {p}")).unwrap();
        assert!(!preflight);
        assert_eq!(args, ["test", "--junit", "report.xml", p.as_ref()]);
    }

    #[test]
    fn workspace_gpu_and_webgpu_defer_to_host_routing() {
        for line in [
            "build --workspace --target gpu",
            "build --workspace --target js --webgpu",
            "build -p pkg-a --target gpu",
            "build --package=pkg-a --target wasm-gc --webgpu",
            "run --workspace --target gpu",
        ] {
            let mut args = line.split_whitespace().map(String::from).collect();
            normalize(&mut args);
            assert!(is_workspace_invocation(&args), "{line}");
            assert_eq!(dispatch(&args), None, "{line}");
        }
        // Virtual workspace directory also defers to host routing before GPU dispatch.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"a\"]\n",
        )
        .unwrap();
        let args = vec![
            "build".into(),
            dir.path().to_string_lossy().into_owned(),
            "--target".into(),
            "gpu".into(),
        ];
        assert!(is_workspace_invocation(&args));
        assert_eq!(dispatch(&args), None);
    }

    #[test]
    fn internal_stage2_emit_commands_never_trigger_workspace_routing() {
        for line in [
            "emit-wasi --preview1 --package",
            "emit-wasi --package --gc",
            "emit-wasi --package --core",
            "emit-wit --package",
            "emit-outline --package",
            "emit-component --package",
            "emit-library-source --package",
        ] {
            let args: Vec<String> = line.split_whitespace().map(String::from).collect();
            assert!(!is_workspace_invocation(&args), "{line}");
        }
    }

    #[test]
    fn loose_directories_use_project_directory() {
        let dir = tempfile::tempdir().unwrap();
        for cmd in ["run", "build", "prove", "check"] {
            assert!(
                request(
                    &[cmd.into(), dir.path().to_string_lossy().into_owned()],
                    false,
                    Requested::Auto,
                )
                .is_none()
            );
        }
    }
}
