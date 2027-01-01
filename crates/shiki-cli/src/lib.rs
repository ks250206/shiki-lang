//! Trusted host compiler bridge (ADR 0292). Never linked into shiki-rt.
#![cfg(not(target_family = "wasm"))]
#![cfg_attr(feature = "gpu", recursion_limit = "256")]

#[allow(dead_code)]
mod lines;
mod test_report;
use lines::Lines;
#[path = "backend/object/table.rs"]
mod table;
#[path = "backend/object/validation.rs"]
mod validation;
use shiki_interpreter::{ir, native_codegen};
use std::{fs, path::Path};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    abi: u32,
    #[serde(default)]
    profile: Profile,
    #[serde(default)]
    host_abi: Option<u32>,
    #[serde(default, rename = "optimization")]
    _optimization: Optimization,
    sources: Vec<(String, String)>,
    core: ir::Program<ir::core::Function>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Profile {
    #[default]
    User,
    CompilerBootstrap,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
enum Optimization {
    #[default]
    #[serde(rename = "default-v1")]
    DefaultV1,
}

pub mod c_driver;
pub mod compiler_host;
mod core_bin;
pub mod host_source;
mod imports;
pub mod incremental;
pub mod json_capture;
pub mod library_sql;
pub mod origin;
mod provider_link;
pub mod runtime_cache;
#[allow(dead_code)]
pub mod stage2_detect;
pub mod stage2_query;
mod streams;
mod user_c;

// ADR 0309. Compile the same graph and SMT engines into the trusted host.
// Only the CLI binary uses their editing and certificate commands.
#[allow(dead_code)]
mod logic;
#[allow(dead_code, unused_imports)]
mod package;
#[allow(dead_code)]
mod prove;
use std::{collections::BTreeMap, io, path::PathBuf};
#[allow(dead_code)]
#[derive(Clone)]
struct Package {
    src: PathBuf,
    deps: BTreeMap<String, usize>,
    snapshot: Option<BTreeMap<String, String>>,
    #[cfg(not(target_family = "wasm"))]
    registry: bool,
}
#[allow(dead_code)]
struct Project {
    entry: PathBuf,
    packages: Vec<Package>,
    /// The generated entry of a directory without shiki.toml, which imports
    /// every module in it.
    source: Option<String>,
    /// A single file run on its own, outside any package it may sit in.
    loose: bool,
    /// The modules of the entry's package that `check` and `test` load
    /// besides those its imports reach.
    extra: Vec<String>,
    /// The generated modules of `--wit` (ADR 0364) by path. They have no file,
    /// and nothing else supplies a module below `wit`.
    generated: std::cell::OnceCell<BTreeMap<String, String>>,
    /// Per-rule lint severities from `[lint]` in `shiki.toml`.
    lint: package::LintConfig,
    /// Structured non-fatal warnings collected while validating manifests.
    warnings: Vec<package::ManifestWarning>,
}
#[allow(dead_code)]
/// The weakest evidence `--proof-terms` accepts for an obligation (ADR 0095).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Trust {
    /// Only the arithmetic kernel's own certificates (ADR 0052).
    #[default]
    Kernel,
    /// Also Lean-checked statements and independently replayed solver proofs.
    Checked,
    /// Also unsat answers of the selected solvers.
    Solver,
}

#[derive(Default)]
#[allow(dead_code)]
struct ProofOptions {
    strict: bool,
    terms: bool,
    lean: bool,
    emit: bool,
    replay: Option<String>,
    trust: Trust,
    trust_set: bool,
    /// Solvers asked for solver-trusted answers; all available must agree.
    solvers: Option<Vec<String>>,
}

pub(crate) fn output_file(dir: &Path, mode: u32) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::PermissionsExt;
        let mut builder = tempfile::Builder::new();
        builder.permissions(fs::Permissions::from_mode(mode));
        builder
    };
    #[cfg(not(unix))]
    let builder = {
        let _ = mode;
        tempfile::Builder::new()
    };
    builder.tempfile_in(dir)
}

type Failure = (i64, String);
/// The status of an internal compiler error (SHK-B006). `link.shiki` never
/// hands such a program to another backend.
const INVALID: i64 = 2;

fn write(dir: &Path, name: &str, data: &[u8]) -> Result<(), Failure> {
    use std::io::Write;
    fs::File::create_new(dir.join(name))
        .and_then(|mut f| f.write_all(data))
        .map_err(|e| (5, format!("{name}: {e}")))
}

fn emit(dir: &Path) -> Result<(), Failure> {
    let data = fs::read(dir.join("core.json")).map_err(|e| (5, format!("core.json: {e}")))?;
    let input = serde_json::from_slice(&data).map_err(|e| (1, e.to_string()))?;
    emit_input(dir, input, "")
}

/// Runtime diagnostic vocabulary shared by text and structured native reports.
pub fn runtime_code(code: &str) -> Option<&'static str> {
    [
        "SHK-B001", "SHK-B002", "SHK-E001", "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004",
        "SHK-R005", "SHK-R006", "SHK-R007", "SHK-R008", "SHK-R009", "SHK-R010", "SHK-R011",
        "SHK-R012",
    ]
    .into_iter()
    .find(|x| *x == code)
}

// Called with a borrowed HostText slice, never a path to an IR file.
fn emit_binary(dir: &Path, data: &[u8], policy: &str, tests: Option<&str>) -> i64 {
    emit_status(dir, || {
        let mut input = core_bin::decode(data).map_err(|e| (1, e.to_string()))?;
        if let Some(selection) = tests {
            if std::env::var("SHIKI_TEST_CORE_FAULT").as_deref() == Ok("unsupported-test-emission")
            {
                return Err((3, "unsupported test emission (injected)".into()));
            }
            compiler_host::test_runner::install(&mut input.core, selection).map_err(|e| (3, e))?;
            // A test program has no `main` until the dispatcher is installed.
            compiler_host::test_fault("decoded-main-result", &mut input.core);
        }
        if dir.join("capture").is_file() {
            write(
                dir,
                "core.json",
                &serde_json::to_vec(&input).map_err(|e| (1, e.to_string()))?,
            )?;
            write(dir, "core.txt", ir::dump_core(&input.core).as_bytes())?;
        }
        emit_input(dir, input, policy)
    })
}

fn emit_input(dir: &Path, input: Input, policy: &str) -> Result<(), Failure> {
    // The self-hosted linker resolves this against its original package.
    emit_input_at(dir, input, policy, |span| {
        let detail = format!("{} {} {}", span.file, span.start, span.end);
        let _ = write(dir, "error.span", detail.as_bytes());
    })
}

fn emit_input_at(
    dir: &Path,
    mut input: Input,
    policy: &str,
    mut location: impl FnMut(shiki_syntax::Span),
) -> Result<(), Failure> {
    if !shiki_rt::check_abi(input.abi) {
        return Err((
            4,
            format!(
                "expected {}, found {}",
                shiki_rt::SHIKI_RT_ABI_VERSION,
                input.abi
            ),
        ));
    }
    let host = match input.profile {
        Profile::User => None,
        Profile::CompilerBootstrap => Some(1),
    };
    if input.host_abi != host {
        return Err((4, "compiler host ABI mismatch".into()));
    }
    for op in &input.core.operations {
        let name = op.item.name.as_str();
        let console = matches!(
            name,
            "Console.print" | "Console.println" | "Console.eprintln"
        );
        let allowed = if host.is_some() {
            native_codegen::COMPILER_HOST.contains(&name)
        } else {
            native_codegen::is_user_host(name)
        };
        // User operations have a checked signature and dispatch only to
        // scoped closures. Never authorize a host import by name alone.
        let user = op.signature.is_some()
            && !native_codegen::COMPILER_HOST.contains(&name)
            && !native_codegen::is_user_host(name)
            && !console
            && !name.starts_with('$');
        // ADR 0148. Cells are private records, not host imports.
        let cell =
            op.signature.is_none() && matches!(name, "$cell.get" | "$cell.set" | "$cell.take");
        if !(user
            || cell
            || console
            || name == "$dbg"
            || host.is_none() && name.starts_with("$c.")
            || allowed)
        {
            location(op.item.span);
            return Err((3, format!("unsupported operation: {name}")));
        }
    }
    if input.sources.len() != input.core.source_file_count {
        return Err((
            INVALID,
            "internal compiler error: sources length differs from source_file_count".into(),
        ));
    }
    let capture = dir.join("deterministic").is_file();
    let config = if host.is_some() || capture {
        ir::opt::OptConfig::default()
    } else {
        ir::opt::OptConfig::from_env().map_err(|e| (3, e.to_string()))?
    };
    // Only user objects reuse frames for self tail calls (#587). The
    // compiler's own build keeps the bootstrap pipeline unchanged.
    let verify = if host.is_some() {
        ir::opt::verify_native_counted
    } else {
        ir::opt::verify_aot_counted
    };
    let (verified, folded) = verify(&mut input.core, &config).map_err(|errors| {
        let d = ir::internal(&errors);
        location(d.span);
        (INVALID, d.message)
    })?;
    if host.is_none() {
        compiler_host::pins::record(&verified, &input.sources);
    }
    let mut clif = dir.join("emit-clif").is_file().then(String::new);
    let bytes = native_codegen::bridge_object(
        &verified,
        |frames, sites| table::table(&input.sources, frames, sites),
        clif.as_mut(),
        host.is_some(),
        capture,
    )
    .map_err(|e| {
        let reason = match e {
            native_codegen::Error::Unsupported(u) => {
                location(u.span);
                if let Some(d) = u.internal() {
                    return (INVALID, d.message);
                }
                format!("unsupported feature: {}", u.feature)
            }
            native_codegen::Error::Plan(message) => message.to_owned(),
            native_codegen::Error::Verification(message) => message,
            native_codegen::Error::Module(error) => error.to_string(),
        };
        (3, reason)
    })?;
    let imports = validation::validate(&bytes).map_err(|e| (4, e))?;
    if let Some(text) = clif {
        write(dir, "program.clif", text.as_bytes())?;
    }
    let target = if cfg!(target_env = "msvc") {
        "msvc"
    } else if cfg!(all(windows, target_env = "gnu")) {
        "mingw"
    } else {
        std::env::consts::OS
    };
    if host.is_some() {
        write(dir, "compiler_host.c", include_bytes!("compiler_host.c"))?;
    }
    write(dir, "target", target.as_bytes())?;
    write(dir, "program.o", &bytes)?;
    let providers = input.core.provider_call().is_some();
    let mut prefix = native_codegen::sequence_defines(&input.core);
    // Keep optional prelude kernels out of unrelated executables. The
    // shared JIT runtime accepts every program and includes all kernels.
    let uses = |name: &str| {
        input
            .core
            .functions
            .iter()
            .any(|f| f.signature.item.name == name)
    };
    if !input.core.adts.iter().any(|a| {
        matches!(
            a.item.name.as_str(),
            "<prelude>::WgDeque" | "std::wasmgc_prelude::WgDeque"
        )
    }) {
        prefix.push_str("#define SHIKI_NO_DEQUE 1\n");
    }
    if !uses("std.bytes::hex") && !uses("std.bytes::from_hex") {
        prefix.push_str("#define SHIKI_NO_HEX 1\n");
    }
    if !input
        .core
        .functions
        .iter()
        .any(|f| f.signature.item.name.contains("::view_"))
    {
        prefix.push_str("#define SHIKI_NO_VIEW 1\n");
    }
    if !input.core.functions.iter().any(|f| {
        let name = f.signature.item.name.as_str();
        let prelude = name
            .strip_prefix("<prelude>::")
            .or_else(|| name.strip_prefix("std::wasmgc_prelude::"));
        matches!(
            prelude,
            Some(
                "string_split_whitespace"
                    | "string_trim"
                    | "string_trim_start"
                    | "string_trim_end"
                    | "string_get"
                    | "string_substring"
                    | "char_list"
            )
        )
    }) {
        prefix.push_str("#define SHIKI_NO_TEXT 1\n");
    }
    let adapter = user_c::stage(dir, &input.core, policy).map_err(|(span, message)| {
        location(span);
        (7, message)
    })?;
    let mut dispatch = String::new();
    // ADR 0382. The codecs of wrapped streams live in the provider archive.
    let streams = host.is_none() && native_codegen::uses_streams(&input.core);
    let mut needs_archive = streams || !adapter.is_empty();
    let mut pattern = false;
    if providers {
        let domains = input.core.provider_domains();
        dispatch.push_str("\nstatic U shiki_provider_v1_packet(const unsigned char *p, size_t n, ProviderBuffer *out) {\n");
        for domain in &domains {
            if *domain == "pattern" {
                pattern = true;
            }
            if *domain == "exact" {
                prefix.push_str("#define SHIKI_EXACT 1\n");
            }
            let len = domain.len();
            dispatch.push_str(&format!(r#"    extern U shiki_provider_v1_packet_{domain}(const unsigned char *, size_t, ProviderBuffer *);
    if (n >= 4 + {len} && p[0] == {len} && !p[1] && !p[2] && !p[3] && !memcmp(p + 4, "{domain}", {len}))
        return shiki_provider_v1_packet_{domain}(p,n,out);
"#));
        }
        dispatch.push_str("    return 1;\n}\n");
        needs_archive |= !domains.is_empty();
        if !needs_archive {
            dispatch.push_str("void shiki_provider_v1_free(ProviderBuffer *out) { (void)out; }\n");
        }
    }
    let main_result = input.core.functions.iter().find_map(|f| {
        let sig = &f.signature;
        if !matches!(sig.item.name.as_str(), "main" | "@::main") {
            return None;
        }
        let ir::IrTy::Adt(id, _) = &sig.result else {
            return None;
        };
        let adt = &input.core.adts[id.0];
        let ir::Shape::Enum(variants) = &adt.shape else {
            return None;
        };
        match (adt.item.name.as_str(), variants.as_slice()) {
            ("Result", [(ok, _), (err, fields)])
                if ok.name == "Ok" && err.name == "Err" && fields.len() == 1 =>
            {
                Some("RESULT")
            }
            ("Option", [(none, _), (some, _)]) if none.name == "None" && some.name == "Some" => {
                Some("OPTION")
            }
            _ => None,
        }
    });
    let mut source = std::borrow::Cow::Borrowed(shiki_rt::c_runtime_source());
    // ADR 0349. A network operation may suspend its task, also in a program
    // that starts none itself. A database operation needs no executor.
    let net = host
        .is_none()
        .then(|| native_codegen::net::defines(&input.core))
        .flatten();
    let network = net.as_ref().is_some_and(|(_, network)| *network);
    let tasks = imports.tasks || network;
    if tasks {
        // ADR 0352. A task may run on any thread, so counters are atomic.
        prefix.push_str("#define SHIKI_TASKS 1\n");
    }
    if let Some((defines, _)) = &net {
        prefix.push_str(defines);
    }
    if streams {
        prefix.push_str("#define SHIKI_STREAMS 1\n");
        source = source
            .replacen("#include <shiki_providers.h>", PROVIDERS_HEADER, 1)
            .into();
    }
    if needs_archive {
        stage_providers(
            dir,
            target,
            providers,
            pattern,
            &mut prefix,
            provider_link::native(),
        )?;
    }
    if tasks || net.is_some() {
        source = source
            .replacen("#include <shiki_host_tasks.h>", TASKS_HEADER, 1)
            .replacen("#include <shiki_host_net.h>", NET_HEADER, 1)
            .into();
        if native_codegen::uses_wit(&input.core) {
            prefix.push_str("#define SHIKI_WIT 1\n");
        }
        stage_archive(dir, target, "host_providers", provider_link::host())?;
    }
    // Task.sleep follows the policy that the host module loads.
    if host.is_none() && (imports.user_host || tasks) {
        prefix.push_str("#define SHIKI_USER_HOST 1\n");
        if native_codegen::uses_process(&input.core) {
            prefix.push_str("#define SHIKI_HOST_PROCESS 1\n");
        }
    }
    if host.is_none() && !capture && std::env::var("SHIKI_NATIVE_INSTRUMENT").as_deref() == Ok("1")
    {
        prefix.push_str(&format!("#define SHIKI_FOLDED_CHECKS {folded}\n"));
    }
    if native_codegen::parallel_execution(imports.parallel, imports.tasks, network) {
        prefix.insert_str(0, "#define SHIKI_PARALLEL 1\n");
        write(dir, "parallel", b"")?;
    }
    if providers {
        prefix.push_str("#define SHIKI_PROVIDERS 1\n");
    }
    if !adapter.is_empty() {
        prefix.push_str("#define SHIKI_USER_C 1\n");
    }
    if let Some(kind) = main_result {
        prefix.push_str(&format!("#define SHIKI_MAIN_{kind} 1\n"));
    }
    write(
        dir,
        "runtime.c",
        format!("{prefix}{source}{dispatch}{adapter}").as_bytes(),
    )
}

const NET_HEADER: &str = include_str!("../../shiki-host-providers/include/shiki_host_net.h");
const PROVIDERS_HEADER: &str = include_str!("../../shiki-providers/include/shiki_providers.h");
const TASKS_HEADER: &str = include_str!("../../shiki-host-providers/include/shiki_host_tasks.h");

fn stage_providers(
    dir: &Path,
    target: &str,
    providers: bool,
    pattern: bool,
    prefix: &mut String,
    archive: std::io::Result<Vec<u8>>,
) -> Result<(), Failure> {
    if providers && let Ok(bytes) = &archive {
        if has_symbol(bytes, b"shiki_bigint_binary") {
            prefix.push_str("#define SHIKI_BIGINT_BINARY 1\n");
        }
        if pattern && has_symbol(bytes, b"shiki_regex_native") {
            prefix.push_str("#define SHIKI_REGEX_NATIVE 1\n");
        }
    }
    stage_archive(dir, target, "providers", archive)
}

// An older v1 archive (or one without an index) can still serve the
// facade through dense.exchange. Never require the optional native symbol.
fn has_symbol(archive: &[u8], name: &[u8]) -> bool {
    object::read::archive::ArchiveFile::parse(archive)
        .and_then(|file| file.symbols())
        .ok()
        .flatten()
        .is_some_and(|mut symbols| {
            symbols.any(|symbol| {
                symbol.is_ok_and(|symbol| {
                    symbol.name() == name || symbol.name().strip_prefix(b"_") == Some(name)
                })
            })
        })
}

fn stage_archive(
    dir: &Path,
    target: &str,
    name: &str,
    bytes: std::io::Result<Vec<u8>>,
) -> Result<(), Failure> {
    let extension = if target == "msvc" { "lib" } else { "a" };
    let bytes = bytes.map_err(|e| (5, format!("{name}: {e}")))?;
    write(dir, &format!("{name}.{extension}"), &bytes)
}

unsafe fn decode(ptr: *const i64, n: usize) -> Option<String> {
    if ptr.is_null() || !ptr.is_aligned() || !(1..4096).contains(&n) {
        return None;
    }
    // SAFETY: the caller retains the checked array for this call.
    unsafe { std::slice::from_raw_parts(ptr, n) }
        .iter()
        .map(|&x| char::from_u32(u32::try_from(x).ok()?).filter(|&c| c != '\0'))
        .collect()
}

/// Verify core.json and stage the host object and matching C runtime.
///
/// # Safety
/// For an aligned non-null pointer and 1..4096 scalars, the array must be
/// readable and immutable throughout the call. The trusted caller owns the
/// private directory and removes it after success or failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_emit_v1(path: *const i64, n: usize) -> i64 {
    // SAFETY: the caller guarantees the exported slice contract.
    let Some(path) = (unsafe { decode(path, n) }) else {
        return 1;
    };
    let dir = Path::new(&path);
    emit_status(dir, || emit(dir))
}

fn emit_status(
    dir: &Path,
    action: impl FnOnce() -> Result<(), Failure> + std::panic::UnwindSafe,
) -> i64 {
    match std::panic::catch_unwind(action)
        .unwrap_or_else(|_| Err((6, "internal compiler panic".into())))
    {
        Ok(()) => 0,
        Err((status, reason)) => {
            let _ = write(dir, "error.txt", reason.as_bytes());
            status
        }
    }
}

// The host exposes logic::report only. The CLI-only command dispatch shares
// this usage exit status.
fn usage() -> std::process::ExitCode {
    std::process::ExitCode::from(2)
}

#[cfg(all(test, target_arch = "x86_64"))]
#[path = "../tests/selfhost/stage1.rs"]
mod stage1;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[cfg(unix)]
    #[test]
    fn v1_archive_keeps_packet_fallback() {
        use std::process::Command;

        // Build a real indexed archive. A failed parse must not be the
        // reason the linker selects the fallback.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for direct in [false, true] {
            let source = if direct {
                "void shiki_bigint_binary(void) {} void shiki_regex_native(void) {}"
            } else {
                "void shiki_provider_v1_packet_exact(void) {}"
            };
            fs::write(dir.join("symbols.c"), source).unwrap();
            for (tool, args) in [
                ("cc", &["-c", "symbols.c"][..]),
                ("ar", &["rcs", "archive.a", "symbols.o"][..]),
            ] {
                let output = Command::new(tool)
                    .current_dir(dir)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
            }
            let archive = fs::read(dir.join("archive.a")).unwrap();
            let file = object::read::archive::ArchiveFile::parse(archive.as_slice()).unwrap();
            assert!(file.symbols().unwrap().unwrap().next().unwrap().is_ok());
            let mut prefix = String::from("#define SHIKI_EXACT 1\n");
            let stage = tempfile::tempdir().unwrap();
            stage_providers(
                stage.path(),
                "linux",
                true,
                true,
                &mut prefix,
                Ok(archive.clone()),
            )
            .unwrap();
            assert_eq!(fs::read(stage.path().join("providers.a")).unwrap(), archive);
            assert_eq!(prefix.contains("SHIKI_BIGINT_BINARY"), direct);
            assert_eq!(prefix.contains("SHIKI_REGEX_NATIVE"), direct);
        }
    }

    #[test]
    fn rejects_invalid_paths() {
        let data = [0_i64; 4096];
        // SAFETY: rejected pointers are checked before constructing a slice.
        unsafe {
            assert_eq!(shiki_emit_v1(std::ptr::null(), 1), 1);
            assert_eq!(shiki_emit_v1(data.as_ptr().byte_add(1), 1), 1);
            assert_eq!(shiki_emit_v1(data.as_ptr(), data.len()), 1);
            for value in [-1, 0, 0xd800, 0x110000] {
                assert_eq!(shiki_emit_v1(&value, 1), 1);
            }
        }
    }

    fn call(dir: &Path) -> i64 {
        let path = dir
            .to_str()
            .unwrap()
            .chars()
            .map(|c| c as i64)
            .collect::<Vec<_>>();
        // SAFETY: the vector remains live and the test owns the directory.
        unsafe { shiki_emit_v1(path.as_ptr(), path.len()) }
    }

    const MINIMAL: &str = include_str!("../tests/selfhost_link/minimal.json");

    #[test]
    fn reports_invalid_input_and_collisions() {
        for (input, status, reason) in [("{", 1, "EOF"), (MINIMAL, 5, "program.o")] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            fs::write(dir.join("core.json"), input).unwrap();
            fs::write(dir.join("program.o"), "original").unwrap();
            assert_eq!(call(dir), status);
            assert!(
                fs::read_to_string(dir.join("error.txt"))
                    .unwrap()
                    .contains(reason)
            );
            assert_eq!(fs::read(dir.join("program.o")).unwrap(), b"original");
        }
    }

    #[cfg(target_arch = "x86_64")]
    fn check_msvc_object(
        core: &ir::Program<ir::core::Function>,
        sources: &[(String, String)],
        bootstrap: bool,
    ) {
        use object::{Object, ObjectSection};
        let verified = ir::verify(core).unwrap();
        let bytes = native_codegen::msvc_bridge_object(
            &verified,
            |frames, sites| table::table(sources, frames, sites),
            bootstrap,
        )
        .unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.format(), object::BinaryFormat::Coff);
        let sections = file.sections().count();
        assert!(sections < 64, "unexpected COFF section count: {sections}");
        for section in file
            .sections()
            .filter(|s| s.kind() == object::SectionKind::Text)
        {
            for (offset, reloc) in section.relocations() {
                assert_ne!(
                    reloc.kind(),
                    object::RelocationKind::Absolute,
                    "absolute text relocation at {offset:#x}: {reloc:?}"
                );
            }
        }
        validation::validate(&bytes).unwrap();
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn msvc_slot_data_uses_shared_sections() {
        let source = format!(
            "fn main() effects {{ Console }} {{ {} }}",
            (0..64)
                .map(|i| format!("let f{i} = fn(x: Int) -> Int {{ x + {i} }}\nprintln(f{i}(42))\n"))
                .collect::<String>()
        );
        let program = shiki_syntax::parse(&source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let core = ir::lower_checked_to_core(&checked).unwrap();
        check_msvc_object(&core, &[("main.shiki".into(), source)], false);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    #[ignore = "builds Stage 1 and lowers the full compiler"]
    fn msvc_compiler_bootstrap_object() {
        let tmp = tempfile::tempdir().unwrap();
        let compiler = tmp.path().join("stage1.exe");
        crate::stage1::build(&compiler);
        let output = tmp.path().join("core.json");
        // --emit core-json checks the host path exists but never links it.
        let status = std::process::Command::new(&compiler)
            .arg("build")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../compiler/main.shiki"
            ))
            .args(["--profile", "compiler-bootstrap", "--compiler-host"])
            .arg(&compiler)
            .args(["--emit", "core-json", "-o"])
            .arg(&output)
            .status()
            .unwrap();
        assert!(status.success());
        let input: Input = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        assert!(matches!(input.profile, Profile::CompilerBootstrap));
        check_msvc_object(&input.core, &input.sources, true);
    }

    #[test]
    fn frames_without_source_text() {
        for synthetic in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let mut v: Value = serde_json::from_str(MINIMAL).unwrap();
            if synthetic {
                v["core"]["functions"][0]["signature"]["item"]["span"] =
                    json!({"file":999999,"start":2147483648u32,"end":2147483648u32});
            } else {
                v["sources"] = json!([]);
                v["core"]["source_file_count"] = json!(0);
            }
            fs::write(tmp.path().join("core.json"), v.to_string()).unwrap();
            assert_eq!(call(tmp.path()), 0);
        }
    }
}
