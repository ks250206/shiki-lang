//! The trusted compiler host. The two producers share all I/O policy.
use std::{fs, io, path::Path};

#[path = "../../shiki-interpreter/src/frame.rs"]
mod frame;
#[path = "backend/javascript/output.rs"]
pub mod js_output;
pub mod native;
pub(crate) mod pins;
pub mod route;
mod test_process;
pub(crate) mod test_runner;
mod wasm_nan;
mod wasm_prelude;
use route::By;

/// Tests break the result type of `main` with SHIKI_TEST_CORE_FAULT, to check
/// how each route reports a compiler bug. `name` is the place that asks.
pub fn test_fault(
    name: &str,
    core: &mut shiki_interpreter::ir::Program<shiki_interpreter::ir::core::Function>,
) {
    if std::env::var_os("SHIKI_TEST_CORE_FAULT").is_none_or(|v| v != name) {
        return;
    }
    for f in &mut core.functions {
        if matches!(f.signature.item.name.as_str(), "main" | "@::main") {
            f.signature.result = shiki_interpreter::ir::IrTy::Bool;
        }
    }
}

/// A nonempty working directory selects a staged compiler invocation.
/// Running the resulting user program retains the caller's environment.
pub fn host_command(program: &str, cwd: &str) -> std::io::Result<std::process::Command> {
    if cwd.is_empty() {
        let mut child = std::process::Command::new(program);
        child.env_remove("SHIKI_STAGE2_HANDOFF");
        return Ok(child);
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
pub const PRELUDE: &str = shiki_interpreter::ir::prelude::SOURCE;

/// Wasmtime starts with an empty guest environment. Forward only the
/// explicit opt-outs, including when running an already compiled artifact.
/// `Env.get` reads neither of them.
pub fn wasi_debug_args() -> impl Iterator<Item = &'static str> {
    let debug = std::env::var("SHIKI_NO_DBG").as_deref() == Ok("1");
    let plain = std::env::var_os("NO_COLOR").is_some_and(|s| !s.is_empty());
    [(debug, "SHIKI_NO_DBG=1"), (plain, "NO_COLOR=1")]
        .into_iter()
        .filter(|(on, _)| *on)
        .flat_map(|(_, value)| ["--env", value])
}

/// The Wasmtime features and stack of a direct Wasm guest. The limit matches
/// the worker of the WasmGC runner, so that large frames also reach the call
/// depth limit. A guest cannot ask the engine for its limit, so the
/// environment states the same number (ADR 0269).
pub fn wasm_stack_args() -> [&'static str; 3] {
    [
        "-W",
        "gc=y,function-references=y,exceptions=y,max-wasm-stack=268435456",
        "--env=SHIKI_WASM_STACK=268435456",
    ]
}

// Requests run serially on the CLI's large-stack worker.
type EmbeddedStage2Invoker = fn(Vec<String>) -> Option<u8>;
static EMBEDDED_STAGE2_INVOKER: std::sync::OnceLock<EmbeddedStage2Invoker> =
    std::sync::OnceLock::new();
static STAGE0_FORCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn register_embedded_stage2(invoker: EmbeddedStage2Invoker) {
    let _ = EMBEDDED_STAGE2_INVOKER.set(invoker);
}

pub fn has_embedded_stage2() -> bool {
    EMBEDDED_STAGE2_INVOKER.get().is_some()
}

pub fn invoke_embedded_stage2(args: Vec<String>) -> Option<Option<u8>> {
    EMBEDDED_STAGE2_INVOKER.get().map(|f| f(args))
}

pub fn set_stage0_forced(forced: bool) {
    STAGE0_FORCED.store(forced, std::sync::atomic::Ordering::SeqCst);
}

pub fn stage0_forced() -> bool {
    STAGE0_FORCED.load(std::sync::atomic::Ordering::SeqCst)
}

thread_local! {
    static STAGE2_ARGS: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
    static STAGE2_STALE_WASM: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    static STAGE2_GRAPH_OPTIONS: std::cell::RefCell<(bool, Option<std::path::PathBuf>)> = const { std::cell::RefCell::new((false, None)) };
    static GRAPH_PACKAGES: std::cell::RefCell<Vec<import_error::Package>> = const { std::cell::RefCell::new(Vec::new()) };
    static JS_MINIFY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STAGE2_CALLBACK_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static HOST_INPUT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static HOST_DIAGNOSTICS: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    static TRANSLATIONS: std::cell::RefCell<std::collections::HashMap<String, (String, String)>> = Default::default();
    static HOST_REQUIRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STAGE2_NO_HANDOFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn in_stage2_callback() -> bool {
    STAGE2_CALLBACK_DEPTH.get() > 0
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter() -> Self {
        STAGE2_CALLBACK_DEPTH.set(STAGE2_CALLBACK_DEPTH.get() + 1);
        Self
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        STAGE2_CALLBACK_DEPTH.set(STAGE2_CALLBACK_DEPTH.get().saturating_sub(1));
    }
}

pub fn begin_preparation(input: Vec<String>) {
    TRANSLATIONS.with_borrow_mut(|map| map.clear());
    HOST_INPUT.set(input);
    HOST_DIAGNOSTICS.take();
}

pub fn write_preparation(marker: &Path) -> io::Result<()> {
    let input = HOST_INPUT.take();
    if !input.is_empty() {
        fs::write(marker.with_extension("inputs"), serde_json::to_vec(&input)?)?;
    }
    Ok(())
}

pub fn read_preparation(marker: &Path) -> io::Result<()> {
    native::read_handoff(marker)?;
    if marker.is_file() {
        route::load(marker);
    }
    let diagnostics = marker.with_extension("diagnostics");
    if diagnostics.is_file() {
        HOST_DIAGNOSTICS.set(fs::read_to_string(diagnostics)?);
    }
    Ok(())
}

pub fn finish_preparation() -> String {
    HOST_INPUT.take();
    HOST_DIAGNOSTICS.take()
}

pub fn set_stage2_args(args: Vec<String>) {
    native::take_rejection();
    HOST_REQUIRED.set(false);
    STAGE2_NO_HANDOFF.set(false);
    STAGE2_ARGS.with(|slot| *slot.borrow_mut() = Some(args));
}

/// Register a validated candidate stale Wasm build artifact path for cleanup if
/// embedded Stage 2 exits early via `Cli.exit(1)` (ADR 0373).
pub fn set_stage2_graph_options(offline: bool, registry: Option<std::path::PathBuf>) {
    STAGE2_GRAPH_OPTIONS.with(|slot| *slot.borrow_mut() = (offline, registry));
}

pub fn stage2_graph_options() -> (bool, Option<std::path::PathBuf>) {
    STAGE2_GRAPH_OPTIONS.with_borrow(Clone::clone)
}

/// `--minify` of a build that Stage 2 generates. The host writes its module.
pub fn set_js_minify(minify: bool) {
    JS_MINIFY.set(minify);
}

pub fn js_minify() -> bool {
    JS_MINIFY.get() || std::env::var("SHIKI_STAGE2_JS_MINIFY").as_deref() == Ok("1")
}

pub fn set_stage2_stale_wasm(dest: Option<std::path::PathBuf>) {
    STAGE2_STALE_WASM.with(|slot| *slot.borrow_mut() = dest);
}

fn cleanup_stage2_stale_wasm() {
    use std::io::Read;
    let Some(dest) = STAGE2_STALE_WASM.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    if !fs::symlink_metadata(&dest).is_ok_and(|m| m.is_file()) {
        return;
    }
    let Ok(mut file) = fs::File::open(&dest) else {
        return;
    };
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_ok() && magic == *b"\0asm" {
        let _ = fs::remove_file(&dest);
    }
}

pub fn finish_stage2() -> bool {
    STAGE2_ARGS.with(|slot| *slot.borrow_mut() = None);
    STAGE2_STALE_WASM.with(|slot| *slot.borrow_mut() = None);
    STAGE2_NO_HANDOFF.set(false);
    HOST_REQUIRED.replace(false)
}

/// Whether the current command is a build with `--explain`.
fn explains() -> bool {
    let args = STAGE2_ARGS
        .with_borrow(Clone::clone)
        .unwrap_or_else(|| std::env::args().skip(1).collect());
    let mut own = args.iter().take_while(|s| *s != "--");
    own.any(|s| s == "--explain")
}

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .take_while(|s| *s != "--")
        .enumerate()
        .find_map(|(i, s)| match s.strip_prefix(name)? {
            "" => args.get(i + 1).map(String::as_str),
            value => value.strip_prefix('='),
        })
}

/// Record the route of the build or run that Stage 2 finished by itself.
/// Its other commands have no route unless an explicit command override is
/// supplied (e.g. a `--pipeline legacy` preflight refusal).
fn stage2_route_override(
    cmd_override: Option<&str>,
    target: Option<&str>,
    requested_override: Option<&str>,
    route: &str,
    reason: Option<&str>,
) {
    if !route::enabled() {
        return;
    }
    let embedded = STAGE2_ARGS.with_borrow(Clone::clone);
    let binary = if embedded.is_some() {
        "embedded"
    } else {
        "external"
    };
    let args = embedded.unwrap_or_else(|| std::env::args().skip(1).collect());
    let Some(command @ ("run" | "build" | "science" | "test")) =
        cmd_override.or_else(|| args.first().map(String::as_str))
    else {
        return;
    };
    let default = std::env::var("SHIKI_PIPELINE").unwrap_or_default();
    let requested = requested_override
        .or_else(|| option(&args, "--pipeline"))
        .or(Some(default.as_str()))
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let target = target
        .or_else(|| option(&args, "--target"))
        .unwrap_or("wasm");
    route::finish(Some(binary), command, target, requested, route, reason);
    // The standalone driver ends in C, without returning to the CLI.
    route::flush();
}

fn stage2_route(target: Option<&str>, route: &str, reason: Option<&str>) {
    stage2_route_override(None, target, None, route, reason);
}

fn stage2_unsupported(target: Option<&str>) {
    stage2_route(target, "unsupported", Some("core_unsupported"));
}

fn reject(by: By, phase: &str, message: &str) {
    let event = match by {
        By::Stage2 => "stage2_rejected",
        By::Host => "host_rejected",
    };
    route::note(
        event,
        by,
        serde_json::json!({"phase": phase, "code": "SHK-B001", "feature": message}),
    );
}

// A diagnostic of the Shiki driver, with the fields of a native rejection.
fn stage2_rejected(phase: &str, detail: &str) -> bool {
    let d: serde_json::Value = serde_json::from_str(detail).unwrap_or_default();
    let mut fields = serde_json::json!({
        "phase": phase, "code": d["code"], "feature": d["message"],
    });
    for key in ["span", "line", "column"] {
        fields[key] = d[key].clone();
    }
    route::note("stage2_rejected", By::Stage2, fields);
    d["code"] == "SHK-B001"
}

/// The standard module with its host built-ins replaced by provider code.
/// `edits` lists the replacements, each of which must apply.
fn patched(key: &str, imports: &str, edits: &[(&str, &str)], helpers: &str) -> String {
    let source = shiki_interpreter::standard_module(key).unwrap();
    let (header, body) = source.split_once('\n').unwrap();
    let mut body = body.to_owned();
    for (from, to) in edits {
        assert!(body.contains(from), "missing {from} in {key}");
        body = body.replace(from, to);
    }
    format!("{header}\n{imports}{body}{helpers}")
}

/// The packet and the reply of `compute_std.shiki` for one `Bytes` argument
/// and an optional limit.
const PACKED_CODEC: &str = r#"
fn word(out: ByteBuf, n: Int) -> Result[ByteBuf, String] {
  let mut o = out
  for k in 0..<8 { o = o.push(n >> (8 * k) & 255)? }
  Ok(o)
}

fn packed(op: String, data: bytes.Bytes, limit: Option[Int]) -> Result[bytes.Bytes, String] {
  let mut packet = word(ByteBuf.with_capacity(data.len() + 16), data.len())?.extend(data)
  if let Some(n) = limit { packet = word(packet, n)? }
  let reply = wire.call_bytes("science", op, [packet.to_bytes()]).map_err(fn(_: String) { op + " failed" })?
  let body = reply.slice(9, reply.len())?
  if reply.at(0) == 0 { Ok(body) } else { Err(body.to_utf8()?) }
}
"#;

/// ADR 0459. Specialize the transport before reachability analysis. The
/// ordinary hop would resolve DNS and require IP-pinned Https.request.
pub fn wasip2_source(key: &str) -> Option<&'static str> {
    if key != "std.web" {
        return wasm_source(key, true);
    }
    static WEB: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    Some(WEB.get_or_init(|| {
        let web = provider_source(key).unwrap();
        // Virtual clients have explicit lifetimes. The returned body owns
        // its own exchange, so release the temporary client even on cancellation.
        let connect = "await send_stream(await Http.connect(address)?, req, options)";
        // Cancellation can land in a generic source read while the hidden
        // writer is idle. Successful finish_upload renews the key first.
        let upload = "let body = await start_upload(client, method, path, headers, options)?";
        assert_eq!(web.matches(upload).count(), 1);
        let web = web.replace(upload, &format!("{upload}\n  defer {{ let _ = await abort_stream(body) }}"));
        let respond = "pub async fn respond_whole(";
        assert_eq!(web.matches(connect).count(), 1);
        let (prefix, whole) = web.split_once(respond).unwrap();
        let whole = whole.replacen(
            "await Http.respond(item.exchange, reply.status, reply.headers, reply.body)",
            "await p2_respond_whole(item, reply)", 1);
        assert!(whole.contains("await p2_respond_whole(item, reply)"));
        let web = format!("{prefix}{respond}{whole}").replace(connect,
            "let client = await Http.connect(address)?\n  defer { let _ = await Http.disconnect(client) }\n  await send_stream(client, req, options)");
        let (before, transport) = web.split_once("async fn send_single_hop(").unwrap();
        let (_, after) = transport.split_once("fn content_encoding_tokens(").unwrap();
        // A change to the common client must never silently remove one of
        // the P2 redirect or authority checks.
        for (pattern, count) in [
            ("let parsed = url.parse(target_url)?", 2),
            ("let next_url = validate_http_url(resolved)?", 1),
            ("let mut next_method = method", 1),
        ] {
            assert_eq!(after.matches(pattern).count(), count, "std.web: {pattern}");
        }
        let client = after
            .replace("let parsed = url.parse(target_url)?", "let parsed = p2_url(url.parse(target_url)?, target_url)?")
            .replace("let next_url = validate_http_url(resolved)?", "let next_url = p2_url(resolved, location)?")
            .replace("let mut next_method = method", "if url.origin(next_url) != url.origin(current_url) { return Err(\"refusing cross-origin redirect\") }\n    let mut next_method = method");
        // The standalone fragment declares the same imports for the formatter.
        // Keep the module's own imports when inserting the replacement.
        let hop = include_str!("providers/web_wasip2.shiki")
            .strip_prefix("import std.http\nimport std.url\n\n")
            .expect("WASI web fragment imports");
        format!("{before}{hop}\nfn content_encoding_tokens({client}")
    }))
}

// Keep the portable scanline implementation for JS and the Stage 0
// emitter. The native and direct Wasm facades can call Raster.crop.
const RGB_CROP: (&str, &str) = (
    "if im.format == Rgb8 { raster_size(width, height)? }",
    "if im.format == Rgb8 { return scaled(im, unpack(Raster.crop(im.width, im.height, im.pixels, x, y, width, height))?) }",
);

/// The standard module for `wasm`, `wasip2` and `wasm-gc` (#643). A module
/// whose built-ins `compiler/compute_std.shiki` lowers keeps its own source,
/// with the checks and errors of the interpreter; the others are as on native.
pub fn wasm_source(key: &str, wasi: bool) -> Option<&'static str> {
    type Slot = std::sync::OnceLock<String>;
    static PACKED: Slot = Slot::new();
    static BYTES: Slot = Slot::new();
    static URL: Slot = Slot::new();
    static HTTP: Slot = Slot::new();
    static DATA: Slot = Slot::new();
    static SERDE: [Slot; 2] = [Slot::new(), Slot::new()];
    static CSV: [Slot; 2] = [Slot::new(), Slot::new()];
    static WIRE: [Slot; 2] = [Slot::new(), Slot::new()];
    let edited = |edits: &[(&str, &str)], more: &str| {
        let mut source = provider_source(key).unwrap().to_owned();
        for (from, to) in edits {
            assert!(source.contains(from), "missing {key} hook {from}");
            source = source.replace(from, to);
        }
        source + "\n" + more
    };
    let target = usize::from(wasi);
    match key {
        "std.serde" => Some(SERDE[target].get_or_init(|| {
            let mut edits = vec![
                ("c.is_whitespace()", "u_space(c)"),
                ("cs[i].is_whitespace()", "u_space(cs[i])"),
                ("raw.trim()", "u_trim(raw)"),
                ("text.trim()", "u_trim(text)"),
                ("slice(cs, 0, split).trim()", "u_trim(slice(cs, 0, split))"),
                (
                    "slice(cs, split, cs.len()).trim()",
                    "u_trim(slice(cs, split, cs.len()))",
                ),
            ];
            edits.extend_from_slice(if wasi {
                &[
                    ("token.to_f64()", "wire.parse_f64(token)"),
                    ("tok.to_f64()", "wire.parse_f64(tok)"),
                    (
                        "num_str.replace(\",\", \".\").to_f64()",
                        "wire.parse_f64(num_str.replace(\",\", \".\"))",
                    ),
                    ("num_str.to_f64()", "wire.parse_f64(num_str)"),
                ]
            } else {
                &[("wire.call_bytes(\"formats\", ", "wire.call_formats(")]
            });
            edited(&edits, include_str!("providers/serde_wasm.shiki"))
        })),
        "std.csv" => Some(CSV[target].get_or_init(|| {
            // The quote is a visible ASCII character here.
            let quote = (
                "q.is_alphanumeric()",
                "(q >= '0' && q <= '9') || (q >= 'A' && q <= 'Z') || (q >= 'a' && q <= 'z')",
            );
            let float = [
                ("module std.csv\n", "module std.csv\nimport std.wire\n"),
                ("norm.to_f64()", "wire.parse_f64(norm)"),
            ];
            let mut edits = vec![
                quote,
                (
                    "csv_read_record(b, pos, delim, q_byte, 65536, rem).map_err(fn(e: String) { \"CSV record \" + idx.to_string() + \": \" + e })?",
                    "csv_in_record(csv_read_record(b, pos, delim, q_byte, 65536, rem), idx)?",
                ),
                (
                    "csv_read_record(b, pos, delim, 34, width, rem).map_err(fn(e: String) { \"CSV record \" + rec_num.to_string() + \": \" + e })?",
                    "csv_in_record(csv_read_record(b, pos, delim, 34, width, rem), rec_num)?",
                ),
                (
                    "csv_typed_record(b, pos, delim, q_byte, 65536, rem).map_err(fn(e: String) { \"CSV record \" + index.to_string() + \": \" + e })?",
                    "csv_in_record(csv_typed_record(b, pos, delim, q_byte, 65536, rem), index)?",
                ),
            ];
            if wasi {
                edits.extend(float);
            }
            edited(&edits, include_str!("providers/csv_wasm.shiki"))
        })),
        "std.text" if !wasi => {
            static TEXT: Slot = Slot::new();
            Some(TEXT.get_or_init(|| edited(&[(r#"wire.call_bytes("unicode", "#, "wire.call_unicode(")], "")))
        }
        "std.wire" => Some(WIRE[target].get_or_init(|| {
            edited(
                &[],
                if wasi {
                    include_str!("providers/wire_decimal.shiki")
                } else {
                    include_str!("providers/wire_formats.shiki")
                },
            )
        })),
        // `std.octets` holds the storage of `Bytes`.
        "std.bytes" => Some(BYTES.get_or_init(|| {
            let imports = "import std.octets\n\npub type Bytes = octets.Bytes\n\
                           pub type ByteBuf = octets.ByteBuf\n\n\
                           fn from_string(text: String) -> Bytes { octets.Bytes.from_utf8(text) }\n\
                           fn buffer(width: Int) -> ByteBuf { octets.ByteBuf.with_capacity(width) }\n";
            let source = patched(
                key,
                imports,
                &[("checked_array(", "octets.Bytes.from_array(")],
                "",
            );
            let (source, _) = source
                .split_once("// ADR 0342. Shared byte prelude.")
                .unwrap();
            source.to_owned()
        })),
        // The interpreter also reads these from `std.webformat` (ADR 0291).
        "std.url" | "std.http" => {
            let slot = if key == "std.url" { &URL } else { &HTTP };
            Some(slot.get_or_init(|| {
                patched(
                    key,
                    "import std.webformat\n",
                    &[("WebFormat.", "webformat.")],
                    "",
                )
            }))
        }
        // `Csv.columns` lowers to the reader of `std.csv`.
        "std.data" => Some(DATA.get_or_init(|| {
            provider_source(key).unwrap().replacen(
                "\nimport ",
                "\nimport std.csv as native_csv\nimport ",
                1,
            )
        })),
        // A provider takes packed bytes, so `Bytes` never become an array.
        "std.compress" if wasi => Some(PACKED.get_or_init(|| {
            let mut edits = Vec::new();
            for codec in ["gzip", "zstd", "zlib", "deflate"] {
                edits.push((
                    format!("bytes.from_array({codec}_compress(data.to_array())?)"),
                    format!("packed(\"Compress.{codec}_compress\", data, None)"),
                ));
                edits.push((
                    format!("bytes.from_array({codec}_decompress_limit(data.to_array(), max_bytes)?)"),
                    format!("packed(\"Compress.{codec}_decompress\", data, Some(max_bytes))"),
                ));
            }
            let edits: Vec<_> = edits.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            format!(
                "{}{}",
                patched(key, "import std.wire\n", &edits, PACKED_CODEC),
                shiki_interpreter::standard_extension(key).unwrap()
            )
        })),
        "std.compress" => {
            static SOURCE: Slot = Slot::new();
            Some(SOURCE.get_or_init(|| extended(key).unwrap()))
        }
        "std.archive" => {
            static SOURCE: Slot = Slot::new();
            Some(SOURCE.get_or_init(|| extended(key).unwrap()))
        }
        "std.fs" => {
            static SOURCE: Slot = Slot::new();
            Some(SOURCE.get_or_init(|| extended(key).unwrap()))
        }
        "std.tiff" => {
            static SOURCE: Slot = Slot::new();
            Some(SOURCE.get_or_init(|| extended(key).unwrap()))
        }
        // Wasm lowers SciFormat directly through the compute table. Only
        // the linear algebra calls need std.science on these targets.
        "std.numpy" => {
            static SOURCE: Slot = Slot::new();
            Some(SOURCE.get_or_init(|| patched(key, SCIENCE, &[("Linear.", "science.linear_")], "")))
        }
        // The reader calls its built-ins directly here (ADR 0357). The JSON
        // codec of a signal still needs the plain records of the provider.
        "std.hdf5" if !wasi => {
            static SOURCE: Slot = Slot::new();
            Some(SOURCE.get_or_init(|| {
                patched(
                    key,
                    "import std.time as time\n",
                    &HDF5_SIGNAL,
                    include_str!("providers/hdf5.shiki"),
                )
            }))
        }
        // WASI computes with BigInt words in the guest (ADR 0479). The
        // JavaScript host on wasm-gc still expects the textual builtins.
        "std.exact" if wasi => {
            static EXACT: Slot = Slot::new();
            Some(EXACT.get_or_init(|| {
                let source = provider_source(key).unwrap();
                let (head, rest) = source.split_once("// Begin BigInt.").unwrap();
                let (_, tail) = rest.split_once("// End BigInt.").unwrap();
                let words = unrolled(include_str!("providers/exact_wasi.shiki"));
                format!("{head}{words}{tail}")
            }))
        }
        "std.image" => {
            static IMAGE: Slot = Slot::new();
            Some(IMAGE.get_or_init(|| patched(key, "", &[RGB_CROP], "")))
        }
        "std.crypto" | "std.exact" | "std.hash" | "std.ident" | "std.netcdf"
        | "std.parquet" | "std.random" | "std.regex" | "std.time" | "std.zarr" => {
            shiki_interpreter::standard_module(key)
        }
        _ => provider_source(key).or_else(|| shiki_interpreter::standard_module(key)),
    }
}

/// Repeat each line with a `#` for the 16 words of a record of BigInt. `#` is
/// the word, `#n` the next one and `#d` the same one counted from the top. The
/// fields have hexadecimal names, so a key compares them in their own order.
fn unrolled(source: &str) -> String {
    let mut out = String::new();
    for line in source.split_inclusive('\n') {
        if !line.contains('#') || line.trim_start().starts_with("//") {
            out += line;
            continue;
        }
        for i in 0..16 {
            out += &line
                .replace("w#d", &format!("w{:x}", 15 - i))
                .replace("w#", &format!("w{i:x}"))
                .replace("#n", &(i + 1).to_string())
                .replace("#d", &(15 - i).to_string())
                .replace('#', &i.to_string());
        }
    }
    out
}

/// A bundled module with the wrappers that need the extended prelude.
fn extended(key: &str) -> Option<String> {
    let extension = shiki_interpreter::standard_extension(key).unwrap_or_default();
    Some(format!(
        "{}{extension}",
        shiki_interpreter::standard_module(key)?
    ))
}

/// Bundled standard module source for Stage 2 semantic queries (`analysis`),
/// matching `compiler/cli.shiki`'s `gather` (`\0provider:` / `\0std:` + hidden
/// `std.sync_events`).
pub fn stage2_standard_module(key: &str) -> Option<String> {
    if key == "std.sync_events" {
        return Some(
            "module std.sync_events\n\npub enum BroadcastRecv[T] { Item(T), Lagged(Int), Closed }\n"
                .to_owned(),
        );
    }
    native_source(key)
        .or_else(|| provider_source(key))
        .map(str::to_owned)
        .or_else(|| extended(key))
}

/// The name of the bundled module that Stage 2 shows at `path`. Stage 2 has
/// its text under the name `std/markdown.shiki`, and puts the directory of the
/// entry file before it as for any other module. No such file exists, so an
/// error names `<std.markdown>` as the host does (#250, #1116). A file of the
/// user with that name keeps its path.
fn bundled_name(path: &str) -> Option<String> {
    // Windows separates directories with `\`.
    let slashes = path.replace('\\', "/");
    let start = match slashes.rfind("/std/") {
        Some(at) => at + 1,
        None if slashes.starts_with("std/") => 0,
        None => return None,
    };
    let module = slashes[start..].strip_suffix(".shiki")?.replace('/', ".");
    let known = module == "std.sync_events"
        || shiki_interpreter::standard_module(&module).is_some()
        || provider_source(&module).is_some();
    (known && !Path::new(path).exists()).then(|| format!("<{module}>"))
}

/// `path` as an error names it.
fn shown_path(path: &str) -> std::borrow::Cow<'_, str> {
    bundled_name(path).map_or(path.into(), Into::into)
}

/// Name the bundled modules in the diagnostics of `text`: lines of the form
/// `file:line:column: ...` or one JSON object each.
fn name_bundled(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("std/") && !text.contains("std\\") {
        return text.into();
    }
    let named = text.split_inclusive('\n').map(|line| {
        if line.starts_with('{') {
            return name_bundled_json(line).unwrap_or_else(|| line.to_owned());
        }
        // A directory of the path may also end with `.shiki`.
        line.match_indices(".shiki:")
            .find_map(|(at, _)| {
                let (path, rest) = line.split_at(at + ".shiki".len());
                rest[1..]
                    .starts_with(|c: char| c.is_ascii_digit())
                    .then_some(())?;
                Some(bundled_name(path)? + rest)
            })
            .unwrap_or_else(|| line.to_owned())
    });
    named.collect::<String>().into()
}

fn name_bundled_json(line: &str) -> Option<String> {
    let mut value: serde_json::Value = serde_json::from_str(line).ok()?;
    let mut changed = false;
    let mut name = |file: Option<&mut serde_json::Value>| {
        if let Some(file) = file
            && let Some(named) = file.as_str().and_then(bundled_name)
        {
            *file = named.into();
            changed = true;
        }
    };
    name(value.pointer_mut("/span/file"));
    for at in value
        .get_mut("related")
        .and_then(|r| r.as_array_mut())
        .into_iter()
        .flatten()
    {
        name(at.get_mut("file"));
    }
    let end = if line.ends_with('\n') { "\n" } else { "" };
    changed.then(|| format!("{value}{end}"))
}

macro_rules! patched {
    ($key:expr, $($argument:expr),* $(,)?) => {{
        static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        SOURCE.get_or_init(|| patched($key, $($argument),*))
    }};
}
const SCIENCE: &str = "import std.science\n";
const HDF5_SIGNAL: [(&str, &str); 2] = [
    (
        "let result: Result[signal.Signal[F64], String] = Json.decode(text)",
        "let result = native_decode(text)",
    ),
    (
        "Json.encode(signal.regular(x.series, x.period)?)",
        "native_encode(signal.regular(x.series, x.period)?)",
    ),
];

/// Modules that only `--target native` replaces (Issue #591). Wasm lowers
/// supported Safetensors intrinsics through the compute table (ADR 0456).
/// Keep native CNN and EIS wrappers out of the Wasm facades.
pub fn native_source(key: &str) -> Option<&'static str> {
    Some(match key {
        "std.eis" => patched!(key, SCIENCE, &[("Eis.", "science.eis_")], ""),
        "std.ml" => patched!(key, SCIENCE, &[("Cnn.", "science.cnn_")], ""),
        "std.nn" => patched!(
            key,
            SCIENCE,
            &[("Cnn.batch(", "native_batch("), ("Cnn.", "science.cnn_")],
            include_str!("providers/nn.shiki"),
        ),
        "std.safetensors" => patched!(
            key,
            SCIENCE,
            &[("Safetensors.", "science.safetensors_")],
            "",
        ),
        _ => return provider_source(key),
    })
}

pub fn provider_source(key: &str) -> Option<&'static str> {
    Some(match key {
        "std.data" => patched!(
            key,
            "import std.serde as dom\n",
            &[
                ("Json.encode(df.columns)", "native_columns(df.columns)"),
                ("Json.decode(text)", "native_from_json(text)"),
            ],
            include_str!("providers/data.shiki"),
        ),
        "std.hdf5" => patched!(
            key,
            "import std.science\nimport std.time as time\n",
            &[("SciFormat.", "science."), HDF5_SIGNAL[0], HDF5_SIGNAL[1],],
            include_str!("providers/hdf5.shiki"),
        ),
        "std.netcdf" => patched!(key, SCIENCE, &[("SciFormat.", "science.")], ""),
        "std.parquet" => patched!(key, SCIENCE, &[("SciFormat.", "science.")], ""),
        "std.random" => patched!(
            key,
            SCIENCE,
            &[("  Random.", "  science."), ("(Random.", "(science.")],
            ""
        ),
        "std.tiff" => patched!(
            key,
            SCIENCE,
            &[("SciFormat.", "science.")],
            shiki_interpreter::standard_extension(key).unwrap(),
        ),
        "std.zarr" => patched!(
            key,
            "import std.science\nimport std.compress as native_codecs\nimport std.path as native_path\n",
            &[
                ("file.parent()", "native_path.parent(file)"),
                ("SciFormat.", "science."),
                (
                    "Compress.zlib_decompress(",
                    "native_codecs.zlib_decompress_limit("
                ),
                (
                    "Compress.gzip_decompress(",
                    "native_codecs.gzip_decompress_limit("
                ),
                ("Compress.", "native_codecs."),
            ],
            "",
        ),
        "std.numpy" => patched!(
            key,
            SCIENCE,
            &[("Linear.", "science.linear_"), ("SciFormat.", "science.")],
            "",
        ),
        "std.sparse" | "std.pde" | "std.linalg" => {
            type Slot = std::sync::OnceLock<String>;
            static SOURCES: [Slot; 3] = [const { Slot::new() }; 3];
            let slot = ["std.sparse", "std.pde", "std.linalg"]
                .iter()
                .position(|name| *name == key)
                .unwrap();
            SOURCES[slot]
                .get_or_init(|| patched(key, SCIENCE, &[("Linear.", "science.linear_")], ""))
        }
        "std.science" => include_str!("providers/science.shiki"),
        "std.ident" => patched!(
            key,
            "import std.science\nimport std.bytes as native_text\n",
            &[
                ("Digest.", "science.digest_"),
                ("Bytes.utf8(", "native_text.utf8("),
                ("Bytes.from_utf8(", "native_text.from_utf8("),
                ("Bytes.from_latin1(", "native_text.from_latin1("),
            ],
            "",
        ),
        "std.nanoid" | "std.ulid" => {
            static NANOID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            static ULID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            let slot = if key == "std.ulid" { &ULID } else { &NANOID };
            slot.get_or_init(|| patched(key, "import std.ident\n", &[("Ident.", "ident.")], ""))
        }
        "std.uuid" => patched!(
            key,
            "import std.ident\nimport std.bytes as native_text\n",
            &[
                ("Ident.", "ident."),
                ("Bytes.utf8(", "native_text.utf8("),
                ("Uuid.parse(", "native_parse("),
                ("Uuid.bytes(", "native_bytes("),
                ("Uuid.from_bytes(", "native_from_bytes("),
                ("Uuid.v7(", "native_v7("),
            ],
            include_str!("providers/uuid.shiki"),
        ),
        "std.ai" => patched!(
            key,
            "",
            &[
                ("Ai.logits(", "native_logits("),
                ("Ai.logits_i8(", "native_logits_i8("),
                ("Ai.quantize_i8(", "native_quantize_i8("),
                ("Ai.multi_head(", "native_multi_head("),
                (
                    "(0..<scores.len()).top_k_by_key(top_k, fn(i: Int) { scores[i] + 0.0 })",
                    "native_top(scores, top_k)",
                ),
            ],
            include_str!("providers/ai.shiki"),
        ),
        // Core has no Deque. An array takes the same pushes at its end.
        "std.html" => patched!(
            key,
            "",
            &[
                ("Deque.new().push_back(parts[0])", "[parts[0]]"),
                (".push_back(", ".push("),
                ("chunks.iter().collect().join", "chunks.join"),
            ],
            "",
        ),
        "std.binary" => patched!(
            key,
            "",
            &[
                ("Deque[", "Array["),
                ("Deque.new()", "[]"),
                (".push_back(", ".push("),
            ],
            "",
        ),
        "std.email" => patched!(
            key,
            "import std.bytes as native_text\n",
            &[("Bytes.", "native_text.")],
            "",
        ),
        "std.io" => patched!(
            key,
            "import std.bytes as native_text\n",
            &[("Bytes.", "native_text.")],
            shiki_interpreter::standard_extension(key).unwrap(),
        ),
        "std.otp" => patched!(key, "", &[("Bytes.", "bytes.")], ""),
        "std.webformat" => patched!(
            key,
            "import std.bytes as native_text\n",
            &[("Bytes.", "native_text.")],
            "",
        ),
        "std.http" => patched!(
            key,
            "import std.webformat\n",
            &[("WebFormat.", "webformat.")],
            ""
        ),
        "std.url" => patched!(
            key,
            "import std.webformat\nimport std.bytes as native_text\n",
            &[
                ("WebFormat.", "webformat."),
                ("Bytes.utf8(", "native_text.utf8("),
                ("Bytes.from_utf8(", "native_text.from_utf8("),
            ],
            "",
        ),
        // Keep the dependency-free Bytes namespace in the interpreter.
        // Native Core needs the byte provider for these two primitives.
        "std.xml" | "std.ini" | "std.expr" | "std.markdown" | "std.vector" | "std.template" => {
            type Slot = std::sync::OnceLock<String>;
            static SOURCES: [Slot; 6] = [const { Slot::new() }; 6];
            let slot = [
                "std.xml",
                "std.ini",
                "std.expr",
                "std.markdown",
                "std.vector",
                "std.template",
            ]
            .iter()
            .position(|name| *name == key)
            .unwrap();
            SOURCES[slot].get_or_init(|| {
                patched(
                    key,
                    "import std.bytes as native_text\n",
                    &[
                        ("Bytes.utf8(", "native_text.utf8("),
                        ("Bytes.from_utf8(", "native_text.from_utf8("),
                    ],
                    "",
                )
            })
        }
        "std.octets" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                format!(
                    "{}\n{}",
                    shiki_interpreter::bytes::prelude(),
                    include_str!("providers/packet.shiki")
                )
            })
        }
        "std.bytes" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let (_, dense) = shiki_interpreter::standard_module("std.bytes")
                    .unwrap()
                    .split_once("// ADR 0342. Dense byte algorithms.")
                    .unwrap();
                let (algorithms, _) = dense
                    .split_once("// ADR 0342. Shared byte prelude.")
                    .unwrap();
                // Stage 0 maps Bytes methods to bytes_* prelude functions.
                // The provider exposes the methods directly and std.wire
                // supplies the same verified bit reinterpretations.
                let floats = shiki_interpreter::ir::prelude::FLOAT_BYTES
                    .replace("pub fn bytes_", "pub fn ")
                    .replace("intrinsic_f64_bits", "wire.to_word")
                    .replace("intrinsic_f64_from_bits", "wire.from_word");
                format!(
                    "{}{algorithms}\n{floats}",
                    include_str!("providers/bytes.shiki")
                )
            })
        }
        "std.compress" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let extension = shiki_interpreter::standard_extension(key).unwrap();
                format!("{}{extension}", include_str!("providers/compress.shiki"))
            })
        }
        "std.crypto" => include_str!("providers/crypto.shiki"),
        "std.exact" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let common = shiki_interpreter::standard_module(key)
                    .unwrap()
                    .split_once("// Begin shared binary64 interval arithmetic.\n")
                    .unwrap()
                    .1
                    .split_once("// End shared binary64 interval arithmetic.")
                    .unwrap()
                    .0;
                format!("{}\n{common}", include_str!("providers/exact.shiki"))
            })
        }
        "std.hash" => patched!(
            key,
            "import std.science\nimport std.wire\n",
            &[("Hash.", "native_"), ("Digest.", "science.digest_")],
            include_str!("providers/hash.shiki"),
        ),
        // The provider runs the interpreter's own code, with its limits.
        "std.image" => patched!(
            key,
            "import std.science\nimport std.compress as native_codecs\nimport std.hash as native_hash\n",
            &[
                RGB_CROP,
                ("Raster.", "science.raster_"),
                (
                    "Compress.zlib_decompress(",
                    "native_codecs.zlib_decompress_limit("
                ),
                ("Compress.zlib_compress(", "native_codecs.zlib_compress("),
                ("Hash.crc32(", "native_hash.crc32("),
                (
                    "Cnn.batch(limit, s, images.values)?",
                    "let checked = nn.batch_with_limit(s, images.values, limit)?",
                ),
            ],
            "",
        ),
        "std.nn" => patched!(
            key,
            "",
            &[("Cnn.batch(", "native_batch(")],
            include_str!("providers/nn.shiki"),
        ),
        "std.csv" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let source = shiki_interpreter::standard_module("std.csv").unwrap();
                let s1 = source.replacen(
                    "pub struct TextReader {\n  text: String,\n  at: Int,\n  index: Int,\n",
                    "pub struct TextReader {\n  bytes: octets.Bytes,\n  at: Int,\n  index: Int,\n  end: Int,\n",
                    1,
                );
                assert_ne!(s1, source, "missing std.csv TextReader struct");
                let s2 = s1.replacen(
                    "let reader = TextReader { text: text, at: 0, index: 0, header: [], options: opts }",
                    "let bytes = octets.Bytes.from_utf8(text)\n  let reader = TextReader { bytes: bytes, at: csv_skip_bom(bytes), index: 0, end: csv_records_end(bytes), header: [], options: opts }",
                    1,
                );
                assert_ne!(s2, s1, "missing std.csv open_text reader init");
                let s3 = s2.replacen(
                    "Ok(TextReader { text: rest.text, at: rest.at, index: rest.index, header: names, options: rest.options })",
                    "Ok(TextReader { bytes: rest.bytes, at: rest.at, index: rest.index, end: rest.end, header: names, options: rest.options })",
                    1,
                );
                assert_ne!(s3, s2, "missing std.csv open_text header return");
                let s4 = s3.replacen(
                    "match Csv.record_at(reader.text, reader.at, reader.options) {",
                    "match csv_record_at_bytes(reader.bytes, reader.at, reader.end, reader.options) {",
                    1,
                );
                assert_ne!(s4, s3, "missing std.csv next_text record_at hook");
                let s5 = s4.replacen(
                    "let next = TextReader { text: reader.text, at: at, index: index, header: reader.header, options: reader.options }",
                    "let next = TextReader { bytes: reader.bytes, at: at, index: index, end: reader.end, header: reader.header, options: reader.options }",
                    1,
                );
                assert_ne!(s5, s4, "missing std.csv next_text step");
                let base = s5.replace("Csv.record_at(", "native_record_at(");
                assert_ne!(base, s5, "missing std.csv record_at hook");
                let headed =
                    base.replacen("module std.csv\n", "module std.csv\nimport std.octets\n", 1);
                assert_ne!(headed, base, "missing std.csv module header");
                format!("{headed}{}", include_str!("providers/csv.shiki"))
            })
        }
        "std.serde" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let source = shiki_interpreter::standard_module("std.serde").unwrap();
                let parsed = source.replace("Json.parse_value(text)", "native_parse(text)");
                assert_ne!(parsed, source, "missing std.serde parser hook");
                let base = parsed.replace("Json.encode(s)", "native_encode(s)");
                assert_ne!(base, parsed, "missing std.serde encoder hook");
                let headed = base.replacen(
                    "module std.serde\n",
                    "module std.serde\nimport std.octets\nimport std.wire\n",
                    1,
                );
                assert_ne!(headed, base, "missing std.serde module header");
                format!("{headed}{}", include_str!("providers/serde.shiki"))
            })
        }
        "std.ui" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let source = shiki_interpreter::standard_module("std.ui").unwrap();
                let base = source.replace("Bytes.base64(", "shikiUiBytes.base64(");
                assert_ne!(base, source, "missing std.ui base64 hook");
                let headed = base.replacen(
                    "module std.ui\n",
                    "module std.ui\nimport std.bytes as shikiUiBytes\n",
                    1,
                );
                assert_ne!(headed, base, "missing std.ui module header");
                headed
            })
        }
        "std.regex" => include_str!("providers/regex.shiki"),
        "std.retry" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| {
                let source = shiki_interpreter::standard_module("std.retry").unwrap();
                let draw = "random.uniform(opts.seed ^ (attempt * 2654435761 + 1), 1)?[0]";
                let unit = "native_unit(opts.seed ^ (attempt * 2654435761 + 1))";
                let jitter = source.replace(draw, unit);
                assert_ne!(jitter, source, "missing std.retry jitter hook");
                let base = jitter.replace("import std.random\n", "");
                assert_ne!(base, jitter, "missing std.retry import hook");
                format!("{base}{}", include_str!("providers/retry.shiki"))
            })
        }
        // The wrappers that need the extended prelude (ADR 0326).
        "std.sync" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| extended(key).unwrap())
        }
        // The wrappers of a TCP listener (ADR 0377).
        "std.net" => {
            static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            SOURCE.get_or_init(|| extended(key).unwrap())
        }
        "std.text" => patched!(
            key,
            "import std.octets\nimport std.wire\n",
            &[
                ("Bytes.normalize(", "native_normalize("),
                ("Bytes.is_normalized(", "native_is_normalized("),
            ],
            include_str!("providers/text.shiki"),
        ),
        "std.time" => patched!(key, SCIENCE, &[("Calendar.", "science.calendar_")], ""),
        // The transport functions of ADR 0383 and ADR 0392 are host operations here.
        "std.web" => patched!(
            key,
            "",
            &[
                (
                    "await native_stream_listen_tls(",
                    "await Https.stream_listen("
                ),
                ("await native_stream_", "await Http.stream_"),
                ("await native_remote_addr(", "await Http.remote_addr("),
                (
                    "await native_server_configure(",
                    "await Http.configure_server("
                ),
                ("await native_listen_with(", "await Http.listen_with("),
                ("await native_listen_tls_with(", "await Https.listen_with("),
                (
                    "await native_upgrade_websocket(",
                    "await Http.upgrade_websocket("
                ),
            ],
            "",
        ),
        "std.wire" => include_str!("providers/wire.shiki"),
        _ => return None,
    })
}

// Key by exact input, so a file changed after preflight cannot pick up
// another revision's translation.
pub fn host_source(source: String) -> String {
    host_origin(&source).0
}

/// The translation and the pieces of its passes, for `Origin::parse`.
pub fn host_origin(source: &str) -> (String, String) {
    TRANSLATIONS.with_borrow(|map| {
        map.get(source)
            .cloned()
            .unwrap_or_else(|| (source.to_owned(), String::new()))
    })
}

/// A driver sends the pieces behind the text. An older one sends only text.
pub fn register_source(original: String, translated: String) {
    let (text, pieces) = translated
        .rsplit_once('\0')
        .map_or((translated.as_str(), ""), |(text, pieces)| (text, pieces));
    let entry = (text.to_owned(), pieces.to_owned());
    TRANSLATIONS.with_borrow_mut(|map| map.insert(original, entry));
}

/// Stage 1 calls the host directly, bypassing the native callback trampoline.
/// Nested queries must run in a separate compiler process in both cases.
pub fn invoke_stage1(name: &str, args: &[&str]) -> io::Result<Vec<String>> {
    let _guard = CallbackDepthGuard::enter();
    invoke(name, args)
}

/// Arguments are UTF-8 strings. Process.spawn flattens to driver, cwd, argv.
/// Output fields follow the declaration order in compiler/shapes.shiki.
pub fn invoke(name: &str, args: &[&str]) -> io::Result<Vec<String>> {
    let arg = |i: usize| {
        args.get(i)
            .copied()
            .ok_or_else(|| io::Error::other("missing host argument"))
    };
    Ok(match name {
        "Cli.args" => {
            let mut args = STAGE2_ARGS
                .with(|slot| slot.borrow().clone())
                .unwrap_or_else(|| std::env::args().skip(1).collect());
            crate::incremental::options(&mut args);
            if matches!(
                args.first().map(String::as_str),
                Some("check" | "test" | "run")
            ) && crate::incremental::report::enabled()
            {
                args.insert(1, "--cache-report".into());
            }
            args
        }
        "Fs.read_text" if arg(0)? == "\0host-backend" && STAGE2_NO_HANDOFF.get() => {
            stage2_unsupported(None);
            return Err(io::Error::other(
                "package requires Stage 2; host fallback refused",
            ));
        }
        "Fs.read_text"
            if arg(0)? == "\0host-backend" && STAGE2_ARGS.with(|slot| slot.borrow().is_some()) =>
        {
            HOST_REQUIRED.set(true);
            vec!["ok".into()]
        }
        "Fs.read_text" if arg(0)? == "\0host-backend" => {
            let Some(marker) = std::env::var_os("SHIKI_STAGE2_HANDOFF") else {
                // Nothing can take the program over from a standalone
                // compiler. A checker error is reported without a route.
                if matches!(route::rejection().as_deref(), Some("SHK-B001" | "SHK-I002")) {
                    stage2_unsupported(None);
                }
                return Err(io::Error::other("no parent host"));
            };
            fs::File::create_new(&marker)?;
            let _ = route::save(Path::new(&marker));
            vec!["ok".into()]
        }
        "Cli.read_frame" => {
            io::Write::flush(&mut io::stdout())?;
            vec![frame::read(io::stdin().lock())?]
        }
        "Fs.list" if arg(0)? == "\0host-input" => {
            if let Some(marker) = std::env::var_os("SHIKI_STAGE2_HANDOFF")
                && STAGE2_ARGS.with_borrow(Option::is_none)
            {
                let inputs = Path::new(&marker).with_extension("inputs");
                if inputs.is_file() {
                    serde_json::from_slice(&fs::read(inputs)?)?
                } else {
                    Vec::new()
                }
            } else {
                HOST_INPUT.take()
            }
        }
        "Fs.write_text" if arg(0)? == "\0host-diagnostics" => {
            if let Some(marker) = std::env::var_os("SHIKI_STAGE2_HANDOFF")
                && STAGE2_ARGS.with_borrow(Option::is_none)
            {
                fs::write(Path::new(&marker).with_extension("diagnostics"), arg(1)?)?;
            } else {
                HOST_DIAGNOSTICS.set(arg(1)?.into());
            }
            vec![]
        }
        "Fs.list" if arg(0)?.starts_with("\0graph:") => graph(&arg(0)?[7..], false, false)?,
        "Fs.list" if arg(0)?.starts_with("\0locked:") => graph(&arg(0)?[8..], true, false)?,
        "Fs.list" if arg(0)?.starts_with("\0graph-tests:") => graph(&arg(0)?[13..], false, true)?,
        "Fs.list" if arg(0)?.starts_with("\0locked-tests:") => graph(&arg(0)?[14..], true, true)?,
        "Fs.read_text" if arg(0)? == "\0cli-parser" => {
            vec![include_str!("../../shiki-syntax/std/cli/parse.shiki.in").into()]
        }
        "Fs.read_text" if arg(0)? == "\0exe-ext" => vec![std::env::consts::EXE_SUFFIX.into()],
        "Fs.read_text" if arg(0)? == "\0version" => vec![env!("CARGO_PKG_VERSION").into()],
        // The cursor pass produces Shiki source, never executable JS. The
        // compiler checks and lowers the resulting frame through Core.
        "Fs.read_text" if arg(0)?.starts_with("\0js-stream:") => {
            let input = arg(0)?.strip_prefix("\0js-stream:").unwrap();
            let (mut source, first) = crate::host_source::stream_source(input);
            let answer = match crate::streams::lower(&mut source, false) {
                Ok(pass) => format!("ok\0{}\0{source}", pass.after(&first).encode()),
                Err(d) => {
                    let s = first.span(&source, input, d.span);
                    format!("{}\0{}\0{}\0{}", d.code, s.start, s.end, d.message)
                }
            };
            vec![answer]
        }
        "Fs.read_text" if arg(0)? == "\0js-lines" => vec![js_runtime().lines().count().to_string()],
        "Fs.read_text"
            if arg(0)?.starts_with("\0provider:") || arg(0)?.starts_with("\0native:") =>
        {
            let (kind, key) = arg(0)?[1..].split_once(':').unwrap_or_default();
            let facade = if kind == "native" {
                native_source
            } else {
                provider_source
            };
            vec![
                facade(key)
                    .map(Into::into)
                    .or_else(|| extended(key))
                    .unwrap_or_default(),
            ]
        }
        // Every target of Stage 2 takes the provider form of std.text. Its
        // checker does not know the host operations of the other form, and
        // a program that does not normalize reaches neither (ADR 0385).
        // The TIFF arm of plot export similarly needs the portable
        // SciFormat facade even when the requested format is PNG.
        // Core VM programs also need the explicit webformat import and the
        // packet-based regex facade instead of the evaluator-only builtins.
        "Fs.read_text"
            if matches!(
                arg(0)?,
                "\0std:std.text"
                    | "\0std:std.tiff"
                    | "\0std:std.url"
                    | "\0std:std.http"
                    | "\0std:std.webformat"
                    | "\0std:std.regex"
            ) =>
        {
            vec![provider_source(&arg(0)?[5..]).unwrap().into()]
        }
        "Fs.read_text" if arg(0)?.starts_with("\0wasm:") => {
            vec![wasm_source(&arg(0)?[6..], false).unwrap_or_default().into()]
        }
        "Fs.read_text" if arg(0)?.starts_with("\0wasip2:") => {
            vec![wasip2_source(&arg(0)?[8..]).unwrap_or_default().into()]
        }
        "Fs.read_text" if arg(0)?.starts_with("\0wasi:") => {
            vec![wasm_source(&arg(0)?[6..], true).unwrap_or_default().into()]
        }
        "Fs.read_text" if arg(0)?.starts_with("\0std:") => {
            vec![extended(&arg(0)?[5..]).unwrap_or_default()]
        }
        "Fs.read_text" if arg(0)?.starts_with("\0target:") => {
            let src = Path::new(&arg(0)?[8..]);
            let root = src
                .parent()
                .ok_or_else(|| io::Error::other("missing package root"))?;
            let target = root.join("target");
            fs::create_dir_all(&target)?;
            vec![target.join("main").display().to_string()]
        }
        "Process.spawn" if arg(0)? == "\0policy" => {
            let (target, path, json) = (arg(2)?, arg(3)?, arg(4)?);
            // JS reports policy load errors at the program's default span.
            let js_entry = args.get(5).filter(|_| target == "js");
            let check = if js_entry.is_some() {
                crate::library_sql::load(path).map(drop)
            } else {
                validate_policy_for_target(target, path)
            };
            let mut result = status(check.is_ok());
            if let Err(e) = check {
                result[2] = if let Some(entry) = js_entry {
                    if json == "true" {
                        positioned_diagnostic("SHK-I005", &e, entry, Some(""), 0, 0)
                    } else {
                        format!("{entry}:1:1: error[SHK-I005]: {e}")
                    }
                } else if json == "true" {
                    diagnostic("SHK-I005", &e, path, "", 0, 0)
                } else {
                    format!("SHK-I005 {e}")
                } + "\n";
            }
            result
        }
        "Process.spawn" if arg(0)? == "\0prove" => verify(&args[2..])?,
        "Process.spawn" if arg(0)? == "\0component-layout" => {
            let mut result = status(true);
            result[1] = component::layout(arg(2)?).inspect_err(|e| {
                reject(By::Stage2, "link", &e.to_string());
                stage2_unsupported(None);
            })?;
            result
        }
        "Process.spawn" if arg(0)? == "\0component" => {
            let mut result = status(true);
            result[1] =
                component::publish_library(arg(2)?, arg(3)?, arg(4)?, arg(5)?, arg(6)? == "true")
                    .inspect_err(|e| {
                    reject(By::Stage2, "link", &e.to_string());
                    stage2_unsupported(Some(args[2]));
                })?;
            route::output(By::Stage2, "direct", fs::metadata(arg(3)?)?.len());
            stage2_route(Some(arg(2)?), "core", None);
            result
        }
        "Process.spawn" if arg(0)? == "\0wit" => {
            let mut result = status(true);
            match component::contract::service(&args[2..]) {
                Ok(text) => result[1] = text,
                Err(failure) => {
                    result = status(false);
                    stage2_rejected("link", &failure.trace);
                    stage2_unsupported(Some("component"));
                    result[2] = failure.text;
                }
            }
            if arg(2)? == "publish" && result[0] == "0" {
                route::output(By::Stage2, "direct", fs::metadata(arg(4)?)?.len());
                stage2_route(Some("component"), "core", None);
            }
            result
        }
        "Process.spawn" if arg(0)? == "\0artifact" => artifact_by(&args[2..], By::Stage2, &|| {
            stage2_route(args.get(2).copied(), "core", None)
        })?,
        "Process.spawn" if arg(0)? == "\0wasm-prelude" => {
            let mut result = status(true);
            result[1] = wasm_prelude::select(arg(2)?, &args[3..]).unwrap_or_default();
            result
        }
        "Process.spawn" if arg(0)? == "\0cache" => {
            vec![
                "0".into(),
                crate::incremental::request(&args[2..]),
                String::new(),
            ]
        }
        "Fs.read_text" if arg(0)? == "\0cc" => vec![match std::env::var("CC") {
            Ok(cc) if !cc.trim().is_empty() => cc.trim().to_owned(),
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "CC must be valid UTF-8",
                ));
            }
            // Process.spawn maps both names to the real driver. This query
            // also serves check, prove and object output, so it runs nothing.
            _ if cfg!(target_os = "linux") => crate::c_driver::DEFERRED.into(),
            _ => "cc".into(),
        }],
        "Fs.read_text" if arg(0)? == "\0pipeline" => {
            vec![std::env::var("SHIKI_PIPELINE").unwrap_or_default()]
        }
        "Process.spawn" if arg(0)? == "\0native" => native::finish(&args[2..])?,
        "Process.spawn" if arg(0)? == "\0emit-bin" => {
            let code = crate::emit_binary(
                Path::new(arg(2)?),
                arg(3)?.as_bytes(),
                args.get(4).copied().unwrap_or(""),
                args.get(5).copied(),
            );
            vec![code.to_string(), String::new(), String::new()]
        }
        "Process.spawn" if arg(0)? == "\0webgpu" => webgpu::artifact(&args[2..])?,
        "Process.spawn" if arg(0)? == "\0core-bench" => gpu::bench_service(&args[2..])?,
        "Process.spawn" if arg(0)? == "\0gpu" => gpu_service(&args[2..])?,
        "Process.spawn" if arg(0)? == "\0gpu-science" => science_service(&args[2..])?,
        "Process.spawn" if matches!(arg(0)?, "\0jit" | "\0interpreter") => {
            execute_core(arg(2)?, arg(3)? == "true", arg(0)? == "\0jit")?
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
            eprint!("{}", name_bundled(&import_error::explain(arg(0)?)));
            vec![]
        }
        "Cli.exit" => {
            crate::incremental::report::finish();
            let code: i32 = arg(0)?.parse().unwrap_or(1);
            if code != 0 && code != 2 {
                cleanup_stage2_stale_wasm();
            }
            route::flush();
            std::process::exit(code)
        }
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
        "Fs.read_text" if arg(0)? == "\0opt-disable" => {
            vec![std::env::var("SHIKI_OPT_DISABLE").unwrap_or_default()]
        }
        // Tests break the Core of `main` with this, to check how each route
        // reports a compiler bug.
        "Fs.read_text" if arg(0)? == "\0core-fault" => {
            vec![std::env::var("SHIKI_TEST_CORE_FAULT").unwrap_or_default()]
        }
        "Fs.read_text" if arg(0)? == "\0complex-prelude" => {
            vec![shiki_interpreter::ir::prelude::COMPLEX.into()]
        }
        "Fs.read_text" if arg(0)? == "\0basic-prelude" => {
            vec![shiki_interpreter::ir::prelude::BASIC.into()]
        }
        "Fs.read_text" if arg(0)? == "\0parallel-prelude" => {
            vec![shiki_interpreter::ir::prelude::PARALLEL.into()]
        }
        "Fs.read_text" if arg(0)? == "\0iterator-prelude" => {
            vec![component::collection_prelude(false)]
        }
        "Fs.read_text" if arg(0)? == "\0library-prelude" => {
            vec![component::collection_prelude(true)]
        }
        "Fs.read_text" if arg(0)? == "\0prelude" => vec![PRELUDE.into()],
        "Fs.read_text" => vec![fs::read_to_string(arg(0)?)?],
        "Fs.write_text" if arg(0)?.starts_with("\0host-source:") => {
            let source = arg(0)?.strip_prefix("\0host-source:").unwrap();
            // Proof verification runs inside this host even when the
            // interpreter receives its copy through the handoff file.
            register_source(source.into(), arg(1)?.into());
            if STAGE2_ARGS.with(|slot| slot.borrow().is_none())
                && let Some(marker) = std::env::var_os("SHIKI_STAGE2_HANDOFF")
            {
                use std::io::Write;
                let mut file = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(Path::new(&marker).with_extension("sources"))?;
                writeln!(file, "{}", serde_json::to_string(&(source, arg(1)?))?)?;
            }
            vec![]
        }
        "Fs.write_text" if arg(0)? == "\0no-handoff" => {
            STAGE2_NO_HANDOFF.set(!arg(1)?.is_empty());
            vec![]
        }
        "Fs.write_text" if arg(0)? == "\0legacy-unsupported" => {
            let raw = arg(1)?;
            let (cmd_override, target) = match raw.split_once(':') {
                Some((c, t)) => (Some(c), t),
                None => (None, raw),
            };
            stage2_route_override(
                cmd_override,
                Some(target),
                Some("legacy"),
                "unsupported",
                Some("legacy_pipeline_unsupported"),
            );
            vec![]
        }
        "Fs.write_text" if arg(0)?.starts_with("\0rejected:") => {
            stage2_rejected(&arg(0)?[10..], arg(1)?);
            vec![]
        }
        "Fs.write_text" if arg(0)?.starts_with("\0unsupported:") => {
            if stage2_rejected(&arg(0)?[13..], arg(1)?) {
                stage2_unsupported(None);
            }
            vec![]
        }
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
        "Process.spawn" if arg(0)? == "\0exec" => {
            let mut command = host_command(arg(2)?, "")?;
            stage2_route(Some("native"), "core", None);
            live(command.args(&args[3..]))?
        }
        "Process.spawn" if arg(0)? == "\0test-plan" => test_runner::select(&args[2..])?,
        "Process.spawn" if arg(0)? == "\0test-run" => test_runner::run(arg(2)?, arg(3)?)?,
        "Process.spawn" => {
            let requested = arg(0)?;
            let driver = match requested {
                "cc" if cfg!(target_env = "msvc") => "clang",
                crate::c_driver::DEFERRED => crate::c_driver::default_driver(),
                driver => driver,
            };
            let mut command = host_command(driver, arg(1)?)?;
            if !arg(1)?.is_empty() {
                command
                    .env("SOURCE_DATE_EPOCH", "0")
                    .env("ZERO_AR_DATE", "1");
            }
            let flags = &args[2..];
            // The companion CLI must route each Wasm sample back to this compiler.
            if arg(1)?.is_empty()
                && flags.first() == Some(&"bench")
                && flags.iter().enumerate().any(|(i, flag)| {
                    let targets = if *flag == "--target" {
                        flags.get(i + 1).copied()
                    } else {
                        flag.strip_prefix("--target=")
                    };
                    targets.is_some_and(|list| {
                        list.split(',')
                            .any(|t| matches!(t, "wasm" | "wasip2" | "wasm-gc"))
                    })
                })
            {
                command.env("SHIKI_STAGE2_BIN", std::env::current_exe()?);
            }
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
            // Only cache the single-source compile. Bootstrap includes runtime.c
            // from compiler_host.c and must independently reproduce runtime.o.
            let output = if !arg(1)?.is_empty()
                && flags
                    .windows(4)
                    .any(|w| w == ["-c", "runtime.c", "-o", "runtime.o"])
            {
                let result = crate::runtime_cache::compile(&mut command, Path::new(arg(1)?))
                    .map_err(|e| {
                        // Stage 2 only knows the name that it requested.
                        if requested == crate::c_driver::DEFERRED {
                            io::Error::new(e.kind(), format!("{driver}: {e}"))
                        } else {
                            e
                        }
                    })?;
                let Some(output) = result else {
                    return Ok(status(true));
                };
                output
            } else {
                command.output()?
            };
            if output.status.success()
                && flags.starts_with(&["program.o", "runtime.o"])
                && route::enabled()
                && STAGE2_ARGS.with_borrow(|args| {
                    args.as_ref().map_or_else(
                        || std::env::args().nth(1).as_deref() == Some("test"),
                        |args| args.first().is_some_and(|a| a == "test"),
                    )
                })
            {
                route::note("native-link", By::Stage2, serde_json::json!({}));
            }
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
        let _guard = CallbackDepthGuard::enter();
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

fn wants_json_args() -> bool {
    let check = |iter: &mut dyn Iterator<Item = &str>| -> bool {
        let mut prev_format = false;
        for arg in iter {
            if arg == "--" {
                break;
            }
            if arg == "--format=json" || (prev_format && arg == "json") {
                return true;
            }
            prev_format = arg == "--format";
        }
        false
    };
    STAGE2_ARGS.with_borrow(|slot| {
        if let Some(args) = slot.as_ref() {
            check(&mut args.iter().map(String::as_str))
        } else {
            let args: Vec<String> = std::env::args().skip(1).collect();
            check(&mut args.iter().map(String::as_str))
        }
    })
}

/// The package the compiler loaded last and its dependencies. Empty for a
/// file outside any package.
fn graph_packages() -> Vec<import_error::Package> {
    GRAPH_PACKAGES.with_borrow(Clone::clone)
}

// NUL-prefixed services are unreachable as filesystem paths or executable
// names. They reuse the compiler-only vector ABI, including on Stage 1.
fn graph(root: &str, locked: bool, include_tests: bool) -> io::Result<Vec<String>> {
    GRAPH_PACKAGES.take();
    let embedded = STAGE2_ARGS.with(|slot| slot.borrow().is_some());
    let (graph_offline, graph_registry) = stage2_graph_options();
    let mut options = crate::package::Options {
        locked,
        offline: graph_offline || std::env::var("SHIKI_STAGE2_OFFLINE").as_deref() == Ok("1"),
        registry: graph_registry.or_else(|| {
            std::env::var_os("SHIKI_STAGE2_REGISTRY")
                .filter(|v| !v.is_empty())
                .map(Into::into)
        }),
        ..Default::default()
    };
    if embedded {
        let mut args = std::env::args().skip(1).take_while(|a| a != "--");
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--offline" => options.offline = true,
                "--registry" => {
                    if options.registry.is_none() {
                        options.registry = args.next().map(Into::into);
                    } else {
                        args.next();
                    }
                }
                _ => (),
            }
        }
    }
    if options.registry.is_none() && !options.offline {
        options.registry = std::env::var_os("SHIKI_REGISTRY")
            .filter(|v| !v.is_empty())
            .map(Into::into);
    }
    let path = Path::new(root);
    let mut project = if path.is_file() {
        let file = path.canonicalize()?;
        let Some(dir) = file
            .ancestors()
            .skip(1)
            .find(|d| d.join("shiki.toml").is_file() && file.starts_with(d.join("src")))
        else {
            return Ok(vec![root.into()]);
        };
        crate::package::resolve_file(dir, &file, &options, "check")
    } else {
        crate::package::resolve(Some(path), &options, "check")
    }
    .map_err(|e| io::Error::other(format!("SHK-I004 {}: {}", e.file.display(), e.message)))?;
    crate::package::emit_warnings(&project.warnings, wants_json_args());
    let tests = if include_tests && !path.is_file() {
        crate::package::attach_integration_tests(&mut project)
    } else {
        None
    };
    GRAPH_PACKAGES.set(
        project
            .packages
            .iter()
            .enumerate()
            .map(|(id, p)| import_error::Package {
                src: p.src.clone(),
                own: id == 0 || tests.as_ref().is_some_and(|t| t.dir == p.src),
                deps: p.deps.clone(),
            })
            .collect(),
    );
    let mut rows = vec![
        project.entry.display().to_string(),
        "src:".into(),
        project.packages[0].src.display().to_string(),
    ];
    if let Some(tests) = tests {
        rows.extend([
            "tests:".into(),
            tests.dir.display().to_string(),
            "tests-mount:".into(),
            tests.mount,
        ]);
    }
    for package in &project.packages {
        if package.registry && package.snapshot.is_none() {
            return Err(io::Error::other("Stage 2 requires local path dependencies"));
        }
        let base = package.src.display().to_string().replace('\\', "/");
        if let Some(files) = &package.snapshot {
            rows.extend([format!("pinned:{base}/"), String::new()]);
            for (path, text) in files {
                rows.extend([
                    format!("snapshot:{}", package.src.join(path).display()).replace('\\', "/"),
                    text.clone(),
                ]);
            }
        }
        for (name, id) in &package.deps {
            rows.extend([
                format!("{base}/{name}"),
                project.packages[*id].src.display().to_string(),
            ]);
        }
    }
    Ok(rows)
}

#[path = "bindings.rs"]
#[allow(dead_code)]
mod bindings;
#[path = "builtin_args.rs"]
mod builtin_args;
mod import_error;
#[path = "rewrite.rs"]
#[allow(dead_code)]
mod rewrite;

fn prove_requires_stage2_reason(keyed: &[(String, String)]) -> Result<Option<String>, String> {
    if let Some(reason) = keyed
        .iter()
        .find_map(|(_, s)| crate::stage2_detect::stage_a_requires_stage2_source(s))
    {
        return Ok(Some(reason.to_owned()));
    }
    if crate::stage2_detect::stage_a_package_candidate(keyed) {
        match crate::stage2_query::query_requires_stage2(keyed) {
            Ok(reason) => return Ok(reason),
            Err(crate::stage2_query::QueryError::Unavailable)
                if !in_stage2_callback()
                    && !has_embedded_stage2()
                    && std::env::var_os("SHIKI_STAGE2_BIN").is_none() =>
            {
                if let Some(reason) = keyed.iter().find_map(|(_, s)| {
                    crate::stage2_detect::stage0_only_reason(
                        s,
                        crate::stage2_detect::Guidance::Syntax,
                    )
                }) {
                    return Err(format!(
                        "`shiki prove` VC generation requires Stage 2 ({reason}) and cannot fall back to Stage 0"
                    ));
                }
            }
            Err(err) => {
                return Err(format!(
                    "`shiki prove` Stage 2 requires-stage2 check failed ({err}); refusing to fall back to Stage 0"
                ));
            }
        }
    }
    Ok(None)
}

fn verify(args: &[&str]) -> io::Result<Vec<String>> {
    let [ms, json, filter, vc, rest @ ..] = args else {
        return Err(io::Error::other("invalid proof request"));
    };
    let mut sources = Vec::new();
    let mut keys = Vec::new();
    let (chunks, tail) = rest.as_chunks::<3>();
    if !tail.is_empty() {
        return Err(io::Error::other("invalid proof snapshot"));
    }
    for chunk in chunks {
        keys.push(chunk[0]);
        sources.push((chunk[1].to_owned(), chunk[2].to_owned()));
    }
    let invalid = || io::Error::other("invalid vc1 source reference");
    for line in vc.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let ["vc1", file, owner, kind, expr, start, end] = fields.as_slice() else {
            return Err(invalid());
        };
        let index = |v: &str| v.parse::<usize>().map_err(|_| invalid());
        let source = &sources.get(index(file)?).ok_or_else(invalid)?.1;
        if !matches!(
            *kind,
            "assert" | "requires" | "ensures" | "record" | "invariant" | "decreases"
        ) || !source.is_char_boundary(index(owner)?)
            || source.get(index(start)?..index(end)?).is_none()
        {
            return Err(invalid());
        }
        index(expr)?;
    }
    // vc1 is an index, never executable SMT. Regenerate queries from the
    // supplied snapshot, with no filesystem reload between check and solve.
    // Validate vc1 against the original offsets above, then fail closed if the
    // snapshot requires Stage 2 (never silently falling back to the frozen
    // Stage 0 checker for VC generation, ADR 0408).
    let written = sources.clone();
    let keyed_written: Vec<(String, String)> = keys
        .iter()
        .zip(&written)
        .map(|(k, (_, src))| ((*k).to_owned(), src.clone()))
        .collect();
    match prove_requires_stage2_reason(&keyed_written) {
        Ok(Some(reason)) => {
            let d = shiki_syntax::Diagnostic::new(
                "SHK-B001",
                shiki_syntax::Span::default(),
                format!(
                    "`shiki prove` VC generation does not support packages requiring Stage 2 ({reason}) yet"
                ),
            );
            return Ok(failed(&d, &written, *json == "true"));
        }
        Err(message) => {
            let d =
                shiki_syntax::Diagnostic::new("SHK-B001", shiki_syntax::Span::default(), message);
            return Ok(failed(&d, &written, *json == "true"));
        }
        Ok(None) => {}
    }
    let open = |(), module: &str| {
        let id = keys
            .iter()
            .position(|k| k.split('\0').next() == Some(module))?;
        Some(((), written[id].1.as_str()))
    };
    for (&key, (path, source)) in keys.iter().zip(&mut sources) {
        // VC generation uses interpreter intrinsics, without the provider
        // facades or extended async wrappers. Only normalize exact bundled
        // snapshots after checking the written vc1 offsets and requirements.
        // The linker below follows the restored imports, so provider-only
        // helpers (std.octets, std.wire, etc.) need no index remapping.
        // Keep std.retry's self-contained implementation. Restoring it
        // would introduce std.random, absent from the checked snapshot.
        if key != "std.retry"
            && let Some(standard) = shiki_interpreter::standard_module(key)
            && (native_source(key) == Some(source.as_str())
                || provider_source(key) == Some(source.as_str())
                || shiki_interpreter::standard_extension(key)
                    .is_some_and(|suffix| source.strip_prefix(standard) == Some(suffix)))
        {
            *source = standard.to_owned();
        }
        *source = host_source(std::mem::take(source));
        let mut rewrite = rewrite::Rewrite::default();
        bindings::adapt(source, &mut rewrite, |module, name| {
            bindings::exports_effect(&open, (), module, name)
        });
        builtin_args::translate(source, &mut rewrite).map_err(|d| io::Error::other(d.message))?;
        *source = crate::host_source::prepare_host(path, std::mem::take(source), false);
    }
    let mut ordered = vec![sources.first().ok_or_else(invalid)?.clone()];
    let mut edges: std::collections::HashMap<(usize, &str), usize> = Default::default();
    if let Some(rest) = keys
        .first()
        .and_then(|k| k.split_once('\0'))
        .map(|(_, r)| r)
    {
        for item in rest.split(',') {
            if let Some((lhs, rhs)) = item.split_once('=')
                && let Some((from, alias)) = lhs.split_once(':')
            {
                let from_id = if from.is_empty() {
                    0
                } else {
                    from.parse().map_err(|_| invalid())?
                };
                let to_id = if rhs.is_empty() {
                    0
                } else {
                    rhs.parse().map_err(|_| invalid())?
                };
                edges.insert((from_id, alias), to_id);
            }
        }
    }
    // A key of another package ends in `\0local#id`. Only the id tells which
    // modules share `pub(pkg)` names.
    let parts: Vec<(&str, usize, &str)> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            if i == 0 {
                return Ok(("@", 0, "@"));
            }
            let mut tags = key.split('\0');
            let name = tags.next().unwrap_or_default();
            match tags.next() {
                Some(own) if !own.starts_with("alias=") => {
                    let (local, id) = own.split_once('#').ok_or_else(invalid)?;
                    Ok((name, id.parse().map_err(|_| invalid())?, local))
                }
                _ => Ok((name, 0, name)),
            }
        })
        .collect::<io::Result<_>>()?;
    // Stage 2 loads a physical file once. Every `\0alias=local#id` after its
    // key is another name of that module.
    let mut aliases: std::collections::HashMap<(usize, &str), usize> = Default::default();
    for (i, key) in keys.iter().enumerate().skip(1) {
        for tag in key.split('\0').filter_map(|t| t.strip_prefix("alias=")) {
            let (local, id) = tag.split_once('#').ok_or_else(invalid)?;
            let id = if id.is_empty() {
                0
            } else {
                id.parse().map_err(|_| invalid())?
            };
            aliases.insert((id, local), i);
        }
    }
    let locate = |from: usize, name: &str| -> (usize, String) {
        if !edges.is_empty() {
            let (first, rest) = name.split_once('.').unwrap_or((name, "lib"));
            if let Some(&to) = edges.get(&(from, first)) {
                return (to, rest.into());
            }
            if parts.iter().any(|part| part.1 == from && part.2 == name) {
                return (from, name.into());
            }
            if (name.starts_with("std.")
                || name.starts_with("wit.")
                || shiki_interpreter::standard_module(name).is_some())
                && parts.iter().any(|part| part.1 == 0 && part.2 == name)
            {
                return (0, name.into());
            }
            return (from, name.into());
        }
        parts
            .iter()
            .skip(1)
            .find(|part| part.0 == name)
            .map_or_else(|| (0, name.into()), |part| (part.1, part.2.into()))
    };
    let program = shiki_syntax::load_package_with(
        &sources[0].1,
        &[],
        |from, name| {
            let (package, local) = locate(from, name);
            match aliases.get(&(package, local.as_str())) {
                Some(&i) => (parts[i].1, parts[i].2.into()),
                None => (package, local),
            }
        },
        |package, name, _| {
            let id = parts
                .iter()
                .position(|part| (part.1, part.2) == (package, name))
                .ok_or_else(invalid)?;
            ordered.push(sources[id].clone());
            Ok(sources[id].1.clone())
        },
    )
    .map_err(|d| io::Error::other(d.message))?;
    let program = shiki_interpreter::prepare_host(program);
    let checked = shiki_interpreter::check(&program).map_err(|d| io::Error::other(d.message))?;
    let ms = ms.parse().map_err(io::Error::other)?;
    Ok(status(crate::prove::run(
        &program,
        &checked,
        ms,
        *json == "true",
        &Default::default(),
        &ordered,
        Some(filter),
    )))
}

#[path = "interop/wasm.rs"]
pub mod component;
#[path = "backend/policy.rs"]
mod policy;
#[path = "backend/wasi_policy.rs"]
pub mod wasi_policy;
#[path = "backend/wasip2.rs"]
mod wasip2;

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WasmGcGrants {
    pub clock: bool,
    pub random: bool,
}

/// Only clock reads are implicit without a policy. Entropy always needs a grant.
pub fn wasmgc_grants(path: &str) -> Result<WasmGcGrants, String> {
    if path.is_empty() {
        return Ok(WasmGcGrants {
            clock: true,
            random: false,
        });
    }
    let bytes = fs::read(path).map_err(|e| format!("cannot read policy: {e}"))?;
    // Serde can also decode a struct from a sequence such as [true].
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err("invalid policy: expected an object".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("invalid policy: {e}"))
}

/// Validate a policy file against the exact target-specific runtime validator.
/// Shared by Stage 2 `\0policy` checks and `shiki policy check`.
pub fn validate_policy_for_target(target: &str, path: &str) -> Result<(), String> {
    match target {
        "native" => policy::native_policy(path, "native-core"),
        "wasm-gc" => wasmgc_grants(path).map(drop),
        "wasm" | "wasi" => wasi_policy::snapshot(path, false).map(drop),
        "wasip2" => wasi_policy::snapshot(path, true).map(drop),
        _ => crate::library_sql::load(path).map(|_| ()).map_err(|e| {
            format!(
                "{}: {e}",
                if Path::new(path).is_file() {
                    "invalid policy"
                } else {
                    "cannot read policy"
                }
            )
        }),
    }
}

fn diagnostic(
    code: &str,
    message: &str,
    path: &str,
    source: &str,
    start: usize,
    end: usize,
) -> String {
    positioned_diagnostic(
        code,
        message,
        path,
        (!source.is_empty()).then_some(source),
        start,
        end,
    )
}

fn positioned_diagnostic(
    code: &str,
    message: &str,
    path: &str,
    source: Option<&str>,
    start: usize,
    end: usize,
) -> String {
    use serde_json::json;
    let mut value = json!({"schemaVersion":1,"severity":"error","code":code,"message":message,"span":{"file":path,"startByte":start,"endByte":end},"suggestedFixes":[]});
    if let Some(source) = source {
        let (line, column) = crate::lines::line_column(source, start);
        let (el, ec) = crate::lines::line_column(source, end);
        value["line"] = json!(line);
        value["column"] = json!(column);
        value["endLine"] = json!(el);
        value["endColumn"] = json!(ec);
    }
    value.to_string()
}

// The user JIT excludes floating-point slots. Specialize known formatting
// operands before code generation, without enabling compiler-host operations.
// A live numeric use keeps its definition and the normal subset check.
fn fold_float_text(program: &mut crate::ir::Program<crate::ir::core::Function>) {
    use crate::ir::{Literal, core::Op, intrinsic::Intrinsic};
    for function in &mut program.functions {
        let mut constants = std::collections::HashMap::new();
        let mut changed = false;
        for inst in function.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            match &inst.op {
                Op::Literal(literal) => {
                    constants.insert(inst.result.id, *literal);
                }
                Op::Intrinsic(Intrinsic::F64Neg, args) => {
                    if let Some(&Literal::F64(bits)) = constants.get(&args[0]) {
                        constants.insert(
                            inst.result.id,
                            Literal::F64((-f64::from_bits(bits)).to_bits()),
                        );
                    }
                }
                Op::Intrinsic(op, args)
                    if matches!(op, Intrinsic::F64Fixed | Intrinsic::ValueText) =>
                {
                    let Some(Literal::F64(bits)) = constants.get(&args[0]) else {
                        continue;
                    };
                    let value = f64::from_bits(*bits);
                    let text = if *op == Intrinsic::ValueText {
                        value.to_string()
                    } else {
                        let Some(&Literal::Int(digits @ 0..=18)) = constants.get(&args[1]) else {
                            continue;
                        };
                        if !value.is_finite() {
                            continue;
                        }
                        format!("{value:.prec$}", prec = digits as usize)
                    };
                    inst.op = Op::Text(text);
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            crate::ir::opt::dce::eliminate_function_dead_values(function);
        }
    }
}

#[path = "gpu_core.rs"]
mod gpu;
#[cfg(feature = "gpu")]
#[path = "gpu_link.rs"]
mod gpu_link;
#[path = "webgpu.rs"]
mod webgpu;
pub use gpu::sample_core;
#[cfg(feature = "gpu")]
pub use gpu::{gpu_core, gpu_science};
use gpu::{gpu_service, science_service};

/// Spans refer to the emitter's file order and expanded prelude, which
/// can differ from the seed's table after package specialization.
pub struct UserCore {
    pub core: crate::ir::Program<crate::ir::core::Function>,
    pub sources: Vec<(String, String)>,
}

/// The inner error is an internal compiler error.
pub fn user_core(request: &str) -> io::Result<Result<UserCore, shiki_syntax::Diagnostic>> {
    let crate::Input { core, sources, .. } = user_input(request)?;
    Ok(match crate::ir::verify(&core) {
        Ok(_) => Ok(UserCore { core, sources }),
        Err(errors) => Err(crate::ir::internal(&errors)),
    })
}

/// Send a resolved package through the same ABI checks, operation policy,
/// verification and runtime staging as a direct Stage 2 user build.
pub fn emit_user_package(
    dir: &Path,
    request: &str,
    policy: &str,
    sources: &[(String, String)],
) -> shiki_syntax::Fallible<()> {
    let input = decode_user(request).map_err(|e| package_failure(e, Default::default()))?;
    emit_user_input(dir, input, policy, sources)
}

// Match compiler/link.shiki's failure and code_of. In particular a
// verifier error must never be eligible for an unsupported-code retry.
fn package_failure(
    (status, message): crate::Failure,
    span: shiki_syntax::Span,
) -> shiki_syntax::Diagnostic {
    let code = match status {
        crate::INVALID => crate::ir::INTERNAL,
        1 | 3 => "SHK-B001",
        _ => "SHK-B002",
    };
    shiki_syntax::Diagnostic::new(code, span, message)
}

fn emit_user_input(
    dir: &Path,
    input: crate::Input,
    policy: &str,
    sources: &[(String, String)],
) -> shiki_syntax::Fallible<()> {
    use shiki_syntax::Span;
    // Facade substitution and implicit imports change the Core file order.
    let files: Vec<_> = input
        .sources
        .iter()
        .map(|source| sources.iter().position(|s| s == source))
        .collect();
    let mut span = Span::default();
    crate::emit_input_at(dir, input, policy, |at| {
        if let Some(&Some(file)) = files.get(at.file) {
            span = Span { file, ..at };
        }
    })
    .map_err(|e| package_failure(e, span))
}

fn user_input(request: &str) -> io::Result<crate::Input> {
    decode_user(request).map_err(|(_, message)| io::Error::other(message))
}

fn decode_user(request: &str) -> Result<crate::Input, crate::Failure> {
    let input = crate::core_bin::decode(request.as_bytes()).map_err(|e| (1, e.to_string()))?;
    if !shiki_rt::check_abi(input.abi)
        || input.host_abi.is_some()
        || !matches!(input.profile, crate::Profile::User)
    {
        return Err((4, "invalid Core request".into()));
    }
    if input.sources.len() != input.core.source_file_count {
        return Err((
            crate::INVALID,
            "sources length differs from source_file_count".into(),
        ));
    }
    Ok(input)
}

fn execute_core(request: &str, json: bool, jit: bool) -> io::Result<Vec<String>> {
    let mut input = user_input(request)?;
    if let Err(errors) = crate::ir::verify(&input.core) {
        return Ok(failed(&crate::ir::internal(&errors), &input.sources, json));
    }
    fold_float_text(&mut input.core);
    let config = shiki_interpreter::ir::opt::OptConfig::from_env().map_err(io::Error::other)?;
    let verified = match crate::ir::opt::verify_jit(&mut input.core, &config) {
        Ok(verified) => verified,
        Err(errors) => {
            return Ok(failed(&crate::ir::internal(&errors), &input.sources, json));
        }
    };
    let target = if jit { "jit" } else { "interpreter" };
    use shiki_interpreter::native_codegen::jit::{self, Rejection};
    let (compiled, vm_err) = if jit {
        (jit::compile_verified(&verified), None)
    } else {
        match crate::ir::compile_with_config(&verified, &config) {
            Ok(vm) => {
                let main = vm
                    .function("main")
                    .or_else(|| vm.function("@::main"))
                    .ok_or_else(|| io::Error::other("missing main function"))?;
                stage2_route(Some(target), "core", None);
                let span = verified.program().functions[main.0].signature.item.span;
                return Ok(match vm.run_entry(main, span) {
                    Ok(()) => status(true),
                    Err(d) => failed(&d, &input.sources, json),
                });
            }
            // Retry only a pre-execution refusal, on the same verified Core
            // (never back to Stage 0). A runtime failure is final.
            Err(err) => (jit::compile_interpreter_fallback(&verified), Some(err)),
        }
    };
    let code = match compiled {
        Ok(code) => code,
        Err(Rejection::Unsupported(u)) => {
            if let Some(vm) = vm_err {
                if let Some(mut bug) = u.internal() {
                    bug.message.push_str(&format!(" (Core VM: {vm})"));
                    return Ok(failed(&bug, &input.sources, json));
                }
                // Keep the first location and feature in both output formats
                // and in the single rejection recorded for this route.
                let hint = match refused_host_operation(&verified, &vm) {
                    Some(name) => format!(
                        ". Core VM cannot execute {name}. JIT fallback: {}. Try --target native",
                        u.feature
                    ),
                    None => format!(". JIT fallback: {}", u.feature),
                };
                return Ok(refused(target, &vm, &input.sources, json, &hint));
            }
            // The exchange itself is in std.wire. Name the facade only
            // when its provider domain survived lowering and optimization.
            let hint = if u.feature == "provider call"
                && verified.program().provider_domains().contains("pattern")
            {
                ". Try --target interpreter for std.regex"
            } else {
                ""
            };
            return Ok(refused(target, &u, &input.sources, json, hint));
        }
        Err(e) => {
            let message = match vm_err {
                Some(vm) => format!("Core VM: {vm}. JIT: {e:?}"),
                None => format!("JIT: {e:?}"),
            };
            reject(By::Stage2, "generate", &message);
            stage2_unsupported(Some(target));
            return Err(io::Error::other(message));
        }
    };
    let main = code
        .function("main")
        .or_else(|| code.function("@::main"))
        .ok_or_else(|| io::Error::other("missing main function"))?;
    stage2_route(Some(target), "core", None);
    Ok(match code.run_entry(main, None) {
        Ok(()) => status(true),
        Err(d) => failed(&d, &input.sources, json),
    })
}

/// The synthesized async driver can have several operations at the same
/// source span. Follow VM compilation order to identify its first host call.
fn refused_host_operation<'a>(
    verified: &'a crate::ir::Verified<'_>,
    vm: &crate::ir::Unsupported,
) -> Option<&'a str> {
    if vm.feature != "host operation" {
        return None;
    }
    let program = verified.program();
    program
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .find_map(|i| match i.op {
            crate::ir::core::Op::Perform(op, _) if i.result.span == vm.span => {
                let op = &program.operations[op.0];
                let name = op.item.name.as_str();
                (op.signature.is_none() && name != "$dbg" && !crate::ir::CONSOLE.contains(&name))
                    .then_some(name)
            }
            _ => None,
        })
}

/// The program is outside the subset of `target`, and nothing ran. An
/// internal error is no missing feature, so the route does not record it.
fn refused(
    target: &str,
    u: &crate::ir::Unsupported,
    sources: &[(String, String)],
    json: bool,
    hint: &str,
) -> Vec<String> {
    if u.internal().is_none() {
        reject(By::Stage2, "generate", u.feature);
        stage2_unsupported(Some(target));
    }
    let d = u.diagnostic(|feature| {
        format!("--target {target} does not support this program yet (core_unsupported: {feature}); nothing was run{hint}")
    });
    failed(&d, sources, json)
}

fn failed(d: &shiki_syntax::Diagnostic, sources: &[(String, String)], json: bool) -> Vec<String> {
    let mut result = status(false);
    let (path, text) = sources.get(d.span.file).cloned().unwrap_or_default();
    result[2] = if json {
        diagnostic(d.code, &d.message, &path, &text, d.span.start, d.span.end)
    } else {
        let (line, column) = crate::lines::line_column(&text, d.span.start);
        format!("{path}:{line}:{column}: error[{}]: {}", d.code, d.message)
    } + "\n";
    result
}

fn check_output(path: &Path) -> io::Result<()> {
    if path.is_symlink()
        || (path.exists() && !path.is_file())
        || path.to_string_lossy().to_lowercase().ends_with(".shiki")
    {
        return Err(io::Error::other("refusing source or non-file output"));
    }
    Ok(())
}
fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    check_output(path)?;
    let file = crate::output_file(path.parent().unwrap_or(Path::new(".")), 0o666)?;
    fs::write(file.path(), bytes)?;
    file.persist(path)?;
    Ok(())
}
pub const WASIP2: &str = "wasm32-wasip2";

pub fn build_record(backend: &str, target: &str, sha256: String) -> serde_json::Value {
    serde_json::json!({
        "schemaVersion": 1, "abiVersion": shiki_interpreter::ABI_VERSION,
        "compilerVersion": env!("CARGO_PKG_VERSION"), "backend": backend,
        "target": target, "features": [], "sha256": sha256
    })
}

// Stage 0 benchmarks launch a published component in a separate process.
pub fn configure_wasi_network(
    command: &mut std::process::Command,
    hex: &str,
    grants: &wasi_policy::Network,
) -> io::Result<()> {
    wasip2::Services::inspect(&decode_hex(hex)?)?.configure(command, grants);
    Ok(())
}

/// The host's entry to the direct backends' last step. The caller decides
/// the route. `record` runs once the module is final, before a guest starts:
/// the guest can run for any time, or be interrupted.
pub fn artifact(flags: &[&str], record: &dyn Fn()) -> io::Result<Vec<String>> {
    artifact_by(flags, By::Host, record)
}

fn artifact_by(flags: &[&str], by: By, record: &dyn Fn()) -> io::Result<Vec<String>> {
    // Only Stage 2 can hand its program over to the host.
    let handoff = || by == By::Stage2 && invoke("Fs.read_text", &["\0host-backend"]).is_ok();
    let published = |bytes: usize| {
        if !flags[1].is_empty() {
            route::output(by, "direct", bytes as u64);
        }
        record();
    };
    use std::process::Command;
    let [target, out, data, map, policy, json, options, argv @ ..] = flags else {
        return Err(io::Error::other("invalid artifact request"));
    };
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let json = *json == "true";
    let run = out.is_empty();
    let output = if run {
        root.join(if *target == "js" {
            "program.mjs"
        } else {
            "program.wasm"
        })
    } else {
        Path::new(out).to_owned()
    };
    let mut command = Command::new("node");
    command.env_remove("SHIKI_STAGE2_HANDOFF");
    match *target {
        "js" => {
            if json {
                command.env("SHIKI_DIAGNOSTIC_FORMAT", "json");
            }
            let mut program = (*data).to_owned();
            // Hoist a lazy factory after the mapped program. Only static
            // TOML and YAML codecs need the document packet handler.
            if data.contains("denseBytes(\"dense.formats\"") {
                program.push_str("\nfunction $formats() {\n");
                program.push_str(&formats_module());
                program.push_str("\nreturn formatPacket;\n}\n");
            }
            // Likewise for the linear algebra of std.science, with the
            // packet handler and the kernels of wasm-gc.
            if data.contains("denseBytes(\"dense.exchange\"") && data.contains("\"Linear.") {
                let sparse = data.contains("\"Linear.sparse_")
                    || data.contains("\"Linear.mean_zero_direct\"");
                program.push_str("\nfunction $science() {\n");
                program.push_str(&inline_esm_helper(&compute::linear(sparse)));
                program.push_str(
                    "\nreturn packet => {\nconst reply = computePacket(\"science\", packet);\nreturn reply.bytes.subarray(0, reply.at);\n};\n}\n",
                );
            }
            let module =
                js_output::assemble_with_helpers(&js_output::RUNTIME, data, &program, js_minify());
            // Stage 2 counted the lines of the whole runtime (`\0js-lines`).
            let map = js_output::remap(map, module.runtime_lines())?;
            let runtime = module.runtime + &module.program;
            let map_path = output.with_added_extension("map");
            // Validate both names before publishing either file. The package
            // driver preserves the backend diagnostic prefix across the ABI.
            check_output(&map_path)
                .and_then(|()| publish(&output, runtime.as_bytes()))
                .and_then(|()| publish(&map_path, map.as_bytes()))
                .map_err(|err| io::Error::other(format!("SHK-B002 {err}")))?;
            published(runtime.len());
            command.arg(&output);
            if !policy.is_empty() {
                command.args(["--policy", policy]);
            }
            command.arg("--").args(argv);
        }
        "wasm-gc" | "wasm" | "wasip2" => {
            let bytes = decode_guest(data)?;
            let ((args, env), network) = wasi_policy::snapshot(
                if *target == "wasm-gc" { "" } else { policy },
                *target == "wasip2",
            )
            .map_err(io::Error::other)?;
            let services = wasip2::Services::inspect(&bytes)?;
            if *target == "wasm" && services.required() {
                // Preview 1 shares the direct emitter. Preserve the specific
                // operation name when present so the host can pair it with the
                // original source span (ADR 0373).
                let message = if let Some(op) = services.operation() {
                    format!("unsupported WASI network operation {op} (requires --target wasip2)")
                } else {
                    "WASI network operations require --target wasip2".to_owned()
                };
                reject(by, "link", &message);
                if handoff() {
                    return Ok(status(true));
                }
                return Err(io::Error::new(io::ErrorKind::InvalidData, message));
            }
            let bytes = if matches!(*target, "wasm" | "wasip2") {
                // A rejected direct module must never reach Wasmtime or be
                // published. Request host lowering before any guest executes.
                let providers = crate::provider_link::imports_providers(&bytes)?;
                if !providers && let Err(e) = wasmparser::Validator::new().validate_all(&bytes) {
                    route::note(
                        "validator_rejected",
                        by,
                        serde_json::json!({"code": "SHK-B001", "feature": e.to_string()}),
                    );
                    if handoff() {
                        return Ok(status(true));
                    }
                    return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                }
                let domain = if providers {
                    crate::provider_link::select_domain(&bytes)?
                } else {
                    None
                };
                let linked = crate::provider_link::link(bytes, || {
                    crate::provider_link::reactor_for(domain)
                })?;
                if providers {
                    route::note("provider_linked", by, serde_json::json!({}));
                }
                if *target == "wasip2" {
                    let numeric_exit = run || *map == "cli-exit-0.2.12";
                    let component = wasip2::encode(&linked, numeric_exit, &services, &network)?;
                    route::note(
                        "adapter_attached",
                        by,
                        serde_json::json!({"adapter": "wasi_snapshot_preview1", "world": services.world()}),
                    );
                    component
                } else {
                    linked
                }
            } else {
                bytes
            };
            if matches!(*target, "wasm" | "wasip2") {
                command = Command::new("wasmtime");
                command.env_remove("SHIKI_STAGE2_HANDOFF");
                command
                    .args(["run", "-C", "cache=n"])
                    .args(wasm_stack_args());
                command.args(wasi_debug_args());
                if *target == "wasip2" && run {
                    command.args(["-S", "cli-exit-with-code=y"]);
                    if !options.is_empty() {
                        let ms = options.parse::<u32>().map_err(io::Error::other)?;
                        command.arg("-W").arg(format!("timeout={ms}ms"));
                    }
                }
                if json {
                    command.arg("--env=SHIKI_DIAGNOSTIC_FORMAT=json");
                }
                if *target == "wasip2" {
                    services.configure(&mut command, &network);
                }
                command.args(args).envs(env);
                command
                    .arg(&output)
                    .args(argv)
                    .stdin(std::process::Stdio::inherit());
            } else if run {
                fs::create_dir(root.join("wasmgc"))?;
                fs::write(
                    root.join("wasmgc/host.mjs"),
                    portable_host(&bytes).map_err(io::Error::other)?,
                )?;
                let runner = root.join("wasmgc/run.mjs");
                fs::write(&runner, include_str!("backend/wasmgc.js"))?;
                let grants = wasmgc_grants(policy).map_err(io::Error::other)?;
                command
                    .arg(runner)
                    .arg(&output)
                    .arg(root.join("trap.json"))
                    .arg(std::env::var("SHIKI_WASMGC_JS_STRING").unwrap_or_default())
                    .arg(if grants.clock { "allow" } else { "deny" })
                    .arg(if grants.random { "allow" } else { "deny" });
            }
            publish(&output, &bytes)
                .map_err(|e| io::Error::other(format!("cannot write {}: {e}", output.display())))?;
            published(bytes.len());
            if !run && *target == "wasm-gc" && by == By::Stage2 {
                // The Stage 2 service prints this reply. The host driver prints its own.
                let mut result = status(true);
                result[1] = if json {
                    use sha2::{Digest, Sha256};
                    let record =
                        build_record(target, target, format!("{:x}", Sha256::digest(&bytes)));
                    format!("{record}\n")
                } else {
                    format!("{out}\n")
                };
                return Ok(result);
            }
            if !run && json && *target == "wasip2" {
                use sha2::{Digest, Sha256};
                let record = build_record(target, WASIP2, format!("{:x}", Sha256::digest(&bytes)));
                let mut result = status(true);
                result[1] = format!("{record}\n");
                return Ok(result);
            }
        }
        _ => return Err(io::Error::other("unknown target")),
    }
    if !run {
        return Ok(status(true));
    }
    let mut result = live(&mut command)?;
    if root.join("trap.json").exists() {
        let sites: Vec<sites::Site> = serde_json::from_slice(&fs::read(root.join("trap.json"))?)?;
        result[0] = "1".into();
        let files: Vec<(String, String)> = if options.is_empty() {
            vec![]
        } else {
            serde_json::from_str(options)?
        };
        result[2].push_str(&trap_text(&sites, &files, json)?);
    }
    Ok(result)
}

#[path = "backend/wasmgc/compute.rs"]
pub mod compute;
#[path = "backend/wasmgc/portable.rs"]
mod portable;
#[path = "backend/javascript/tzdata.rs"]
mod tzdata;
pub use portable::portable_host;
#[path = "backend/wasmgc/sites.rs"]
pub mod sites;

/// A trap report as `backend::wasmgc` shows it: the code and message of the
/// fault, at the nearest site with a position in `files`. Without one, only
/// the entry file is known.
fn trap_text(sites: &[sites::Site], files: &[(String, String)], json: bool) -> io::Result<String> {
    let (.., code, message) = sites
        .first()
        .ok_or_else(|| io::Error::other("invalid WasmGC trap report"))?;
    // A caller without sources gets the offsets as they are. Otherwise a
    // synthetic span is generated code, which has no text to point at.
    let at = sites::nearest(sites, |s| {
        files.is_empty() || s.file < files.len() && !s.is_synthetic()
    });
    let mut out = match at {
        Some(at) => {
            let (path, text) = files.get(at.file).cloned().unwrap_or_default();
            if json {
                diagnostic(code, message, &path, &text, at.start, at.end)
            } else if text.is_empty() {
                format!("{code} {}:{}:{} {message}", at.file, at.start, at.end)
            } else {
                let (line, column) = crate::lines::line_column(&text, at.start);
                format!("{path}:{line}:{column}: error[{code}]: {message}")
            }
        }
        None => {
            let path = files.first().map_or("", |(path, _)| path);
            if json {
                diagnostic(code, message, path, "", 0, 0)
            } else if path.is_empty() {
                format!("{code} {message}")
            } else {
                format!("{path}: error[{code}]: {message}")
            }
        }
    };
    out.push('\n');
    Ok(out)
}

#[test]
fn trap_reports_use_the_nearest_known_position() {
    use shiki_syntax::Span;
    let files = [
        (
            "main.shiki".to_owned(),
            "fn main() {\n  f()\n}\n".to_owned(),
        ),
        ("lib.shiki".to_owned(), "pub fn f() {}\n".to_owned()),
    ];
    let parse = |text: &str| serde_json::from_str::<Vec<sites::Site>>(text).unwrap();
    let show = |sites: &str, json| trap_text(&parse(sites), &files, json).unwrap();
    let value =
        |sites: &str| serde_json::from_str::<serde_json::Value>(&show(sites, true)).unwrap();

    // The fault has a position of its own.
    let own = r#"[["f",1,7,8,"SHK-R008","no"],["main",0,14,17,"",""]]"#;
    assert_eq!(show(own, false), "lib.shiki:1:8: error[SHK-R008]: no\n");

    // Library code without a file, in a file the caller does not know, or
    // generated: the call in `main` is the nearest position.
    let generated = Span::SYNTHETIC + 5;
    for library in [
        "null,0,0".to_owned(),
        "9,7,8".to_owned(),
        format!("0,{generated},{generated}"),
    ] {
        let called = format!(r#"[["std.g",{library},"SHK-R008","no"],["main",0,14,17,"",""]]"#);
        assert_eq!(
            show(&called, false),
            "main.shiki:2:3: error[SHK-R008]: no\n"
        );
        let d = value(&called);
        assert_eq!(d["span"]["file"], "main.shiki");
        assert_eq!(d["span"]["startByte"], 14);
        assert_eq!((&d["line"], &d["column"]), (&2.into(), &3.into()));

        // No caller has one either.
        let alone = format!(r#"[["std.g",{library},"SHK-R008","no"]]"#);
        assert_eq!(show(&alone, false), "main.shiki: error[SHK-R008]: no\n");
        let d = value(&alone);
        assert_eq!(d["code"], "SHK-R008");
        assert_eq!(
            d["span"],
            serde_json::json!({"file": "main.shiki", "startByte": 0, "endByte": 0})
        );
        assert!(d.get("line").is_none());
    }

    // Without sources the offsets stay as they are, if there are any.
    let raw = |sites: &str| trap_text(&parse(sites), &[], false).unwrap();
    assert_eq!(raw(own), "SHK-R008 1:7:8 no\n");
    assert_eq!(
        raw(r#"[["std.g",null,0,0,"SHK-R008","no"]]"#),
        "SHK-R008 no\n"
    );
    assert!(trap_text(&[], &files, false).is_err());
}

#[test]
fn verify_resolves_bundled_stdlib_imported_by_dependency() {
    let std_math = shiki_interpreter::standard_module("std.math").unwrap();
    let entry = "import dep\n\ntheorem trivial_ok(n: Nat): n == n by { simp }\n\nfn main() { let _ = dep.area(2.0) }\n";
    let dep = "import std.math\n\npub fn area(r: F64) -> F64 { math.pi() * r * r }\n";
    let args = [
        "1000",
        "false",
        "area",
        "",
        "@\0:dep=1",
        "src/main.shiki",
        entry,
        "dep\0lib#1",
        "dep/src/lib.shiki",
        dep,
        "std.math",
        "std/math.shiki",
        std_math,
    ];
    let out = verify(&args).expect("verify should resolve std.math imported by dependency");
    assert_eq!(out[0], "0", "verify failed: {out:?}");
}

#[test]
fn verify_restores_bundled_proof_modules() {
    let fs = extended("std.fs").unwrap();
    let entry = "import std.bytes\nimport std.fs\nimport std.text\nimport std.retry\n\ntheorem trivial_ok(n: Nat): n == n by { simp }\n";
    let args = [
        "1000",
        "false",
        "trivial_ok",
        "",
        "@",
        "main.shiki",
        entry,
        "std.bytes",
        "std/bytes.shiki",
        native_source("std.bytes").unwrap(),
        "std.octets",
        "std/octets.shiki",
        provider_source("std.octets").unwrap(),
        "std.fs",
        "std/fs.shiki",
        &fs,
        "std.path",
        "std/path.shiki",
        shiki_interpreter::standard_module("std.path").unwrap(),
        "std.text",
        "std/text.shiki",
        provider_source("std.text").unwrap(),
        "std.wire",
        "std/wire.shiki",
        provider_source("std.wire").unwrap(),
        "std.retry",
        "std/retry.shiki",
        provider_source("std.retry").unwrap(),
    ];
    let out = verify(&args).unwrap();
    assert_eq!(out[0], "0", "{out:?}");
}

#[test]
fn verify_checks_written_offsets_and_preserves_modified_stdlib() {
    let entry = "import std.fs\n\ntheorem trivial_ok(n: Nat): n == n by { simp }\n";
    let fs = extended("std.fs").unwrap();
    let end = fs.len();
    let vc = format!("vc1 1 {end} assert 0 {end} {end}");
    let check = |vc: &str, source: &str| {
        verify(&[
            "1000",
            "false",
            "trivial_ok",
            vc,
            "@",
            "main.shiki",
            entry,
            "std.fs",
            "std/fs.shiki",
            source,
            "std.path",
            "std/path.shiki",
            shiki_interpreter::standard_module("std.path").unwrap(),
            "std.bytes",
            "std/bytes.shiki",
            shiki_interpreter::standard_module("std.bytes").unwrap(),
        ])
    };
    assert_eq!(check(&vc, &fs).unwrap()[0], "0");
    assert_eq!(
        check("vc1 1 0 assert 0 0 99999999", &fs)
            .unwrap_err()
            .to_string(),
        "invalid vc1 source reference"
    );
    let modified = format!("{fs}\nfn broken(");
    assert!(
        check("", &modified).is_err(),
        "modified std.fs must not be replaced"
    );
}

#[test]
fn verify_fails_closed_on_requires_stage2_without_stage0_fallback() {
    let entry = "fn vec_len[const N: Nat](v: Vector[Int, N]) -> Int\n  requires true\n{\n  let _ = v\n  N\n}\n";
    let args = ["1000", "true", "", "", "@", "src/main.shiki", entry];
    let out = verify(&args).expect("verify should return structured fail-closed response");
    assert_eq!(out[0], "1", "expected non-zero status: {out:?}");
    assert!(
        out[2].contains("SHK-B001") && out[2].contains("Stage 2"),
        "expected SHK-B001 Stage 2 refusal, got: {out:?}"
    );
}
fn digit(b: u8) -> io::Result<u32> {
    (b as char)
        .to_digit(16)
        .ok_or_else(|| io::Error::other("invalid wasm hex"))
}
fn live(command: &mut std::process::Command) -> io::Result<Vec<String>> {
    let code = command
        .status()
        .map_err(|e| {
            io::Error::other(format!(
                "cannot run {}: {e}",
                command.get_program().to_string_lossy()
            ))
        })?
        .code()
        .unwrap_or(1);
    Ok(vec![code.to_string(), String::new(), String::new()])
}

fn status(ok: bool) -> Vec<String> {
    vec![u8::from(!ok).to_string(), String::new(), String::new()]
}

pub(crate) fn strip_esm_export(src: &str) -> &str {
    match src.find("\nexport {") {
        Some(idx) => &src[..=src[..idx].trim_end_matches('\n').len()],
        None => src,
    }
}

/// Strip relative ES `import ... from "./...";` / `from "../...";` statements
/// when bundling `wasmgc/host.mjs` and its siblings into a single-file ES module.
pub fn strip_relative_imports(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut skipping = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if !skipping && trimmed.starts_with("import ") {
            skipping = true;
        }
        if skipping {
            if trimmed.ends_with(".mjs\";") || trimmed.ends_with(".mjs';") {
                skipping = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Strip relative ES imports and leading `export ` keywords from an internal
/// sibling module being inlined into the single-file bundle.
pub fn inline_esm_helper(src: &str) -> String {
    let stripped = strip_relative_imports(src);
    let stripped = stripped.strip_prefix("export ").unwrap_or(&stripped);
    stripped.replace("\nexport ", "\n")
}

/// The `shiki:formats` host. The modules behind it go inside its function,
/// where a program without TOML and YAML never evaluates them.
pub fn formats_module() -> String {
    let modules = [
        include_str!("backend/wasmgc/formatvalues.mjs"),
        include_str!("backend/javascript/documents.mjs"),
        include_str!("backend/javascript/yamlread.mjs"),
    ]
    .map(strip_esm_export)
    .concat();
    inline_esm_helper(include_str!("backend/wasmgc/formats.mjs"))
        .replace("  //@modules\n", &modules)
}

/// The runtime of Stage 0 and Stage 2, of which a module has the part that it
/// uses (`js_output`). The source map of Stage 2 counts all of its lines
/// before the first generated statement (ADR 0298).
pub fn js_runtime() -> String {
    let mut s = concat!(
        include_str!("backend/javascript/runtime.mjs"),
        include_str!("backend/javascript/policy.mjs"),
        include_str!("backend/javascript/basics.mjs"),
        include_str!("backend/javascript/queue.mjs"),
        include_str!("backend/javascript/soa.mjs"),
        include_str!("backend/javascript/views.mjs"),
    )
    .to_owned();
    s.push_str(strip_esm_export(include_str!(
        "backend/javascript/normalization.mjs"
    )));
    s.push_str(strip_esm_export(include_str!(
        "backend/javascript/science.mjs"
    )));
    s.push_str(strip_esm_export(include_str!(
        "backend/javascript/fmath.mjs"
    )));
    s
}

/// Normalize guest arithmetic before renumbering sites or linking adapters.
/// Other hex payloads (including host code) are not guest modules.
pub fn decode_guest(data: &str) -> io::Result<Vec<u8>> {
    wasm_nan::normalize(decode_hex(data)?)
}

pub fn decode_hex(data: &str) -> io::Result<Vec<u8>> {
    data.as_bytes()
        .chunks(2)
        .map(|b| match b {
            [a, b] => Ok(((digit(*a)? << 4) | digit(*b)?) as u8),
            _ => Err(io::Error::other("odd wasm hex length")),
        })
        .collect::<io::Result<Vec<_>>>()
}

#[cfg(test)]
mod tests {
    use shiki_syntax::{EffectRow, Function, Name, Prototype, Type, TypeParam};
    use std::collections::BTreeSet;

    /// Stage 2 asks for the driver at the start of every native command.
    /// `PATH` is global, so the assertions run in a child process.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_c_compile_probes_for_clang() {
        use std::{env, fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};
        const CHILD: &str = "SHIKI_TEST_DEFERRED_DRIVER";
        let Some(dir) = env::var_os(CHILD).map(PathBuf::from) else {
            let tmp = tempfile::tempdir().unwrap();
            let bin = tmp.path().join("bin");
            fs::create_dir(&bin).unwrap();
            for name in ["clang", "cc"] {
                // This Clang does not work, so the compile must use cc.
                let script = format!(
                    "#!/bin/sh\necho {name} $1 >> '{}'\n[ {name} = cc ] && : > runtime.o\n",
                    tmp.path().join("log").display()
                );
                fs::write(bin.join(name), script).unwrap();
                fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
            }
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "compiler_host::tests::only_a_c_compile_probes_for_clang",
                ])
                .env(CHILD, tmp.path())
                .env("PATH", bin)
                .env("SHIKI_CACHE_DIR", "off")
                .env_remove("CC")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let log = dir.join("log");
        let driver = super::invoke("Fs.read_text", &["\0cc"]).unwrap().remove(0);
        assert!(!log.exists());
        let stage = dir.join("stage");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("runtime.c"), "").unwrap();
        let stage = stage.to_str().unwrap();
        let compile = ["-std=c99", "-c", "runtime.c", "-o", "runtime.o"];
        let spawn = |driver: &str| {
            let _ = fs::remove_file(&log);
            let args = [&[driver, stage], &compile[..]].concat();
            let result = super::invoke("Process.spawn", &args).unwrap();
            assert_eq!(result[0], "0", "{result:?}");
            fs::read_to_string(&log).unwrap()
        };
        assert_eq!(spawn(&driver), "clang -v\ncc -std=c99\n");
        // Both the compile and the link use the driver of the first probe.
        assert_eq!(spawn(&driver), "cc -std=c99\n");
        // An explicit --cc needs no probe.
        assert_eq!(spawn("cc"), "cc -std=c99\n");
        fs::remove_file(dir.join("bin/cc")).unwrap();
        let args = [&[driver.as_str(), stage], &compile[..]].concat();
        let error = super::invoke("Process.spawn", &args).unwrap_err();
        assert!(error.to_string().starts_with("cc: "), "{error}");
    }

    #[test]
    fn diagnostics_name_bundled_modules_without_a_directory() {
        use super::name_bundled;
        let line = ":20:12: error[SHK-B001]: unsupported Core call Bytes.utf8\n";
        for dir in ["", "/home/user/my project/", "sub/a.shiki/", "C:/work/"] {
            assert_eq!(
                name_bundled(&format!("{dir}std/markdown.shiki{line}note\n")),
                format!("<std.markdown>{line}note\n")
            );
            let json = format!(
                r#"{{"code":"SHK-B001","related":[{{"file":"{dir}std/text.shiki"}}],"span":{{"file":"{dir}std/plot/export.shiki"}}}}"#
            );
            let named = name_bundled(&json);
            assert!(
                named.contains(r#""file":"<std.plot.export>""#) && named.contains("<std.text>"),
                "{named}"
            );
        }
        for path in [
            r"C:\work\std\markdown.shiki",
            r"std\markdown.shiki",
            r"C:\w/std/markdown.shiki",
        ] {
            assert_eq!(
                name_bundled(&format!("{path}{line}")),
                format!("<std.markdown>{line}")
            );
            let json = serde_json::json!({"span":{"file":path}}).to_string();
            assert_eq!(name_bundled(&json), r#"{"span":{"file":"<std.markdown>"}}"#);
        }
        // Not a bundled module, or not the place of the error.
        for text in [
            format!("lib/std/mine.shiki{line}"),
            format!("mystd/markdown.shiki{line}"),
            "error: see std/markdown.shiki\n".into(),
        ] {
            assert_eq!(name_bundled(&text), text);
        }
        // A file of the user with the name of a bundled module.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("std")).unwrap();
        let file = dir.path().join("std/markdown.shiki");
        std::fs::write(&file, "").unwrap();
        let text = format!("{}{line}", file.display());
        assert_eq!(name_bundled(&text), text);
    }

    #[test]
    fn package_verifier_failure_preserves_code_and_source_location() {
        use crate::ir;
        let source = "fn main() { () }";
        let ast = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&ast).unwrap();
        let mut core = ir::lower_checked_to_core(&checked).unwrap();
        core.functions[0].signature.result = ir::IrTy::Bool;
        let expected = ir::internal(&ir::verify(&core).err().unwrap());
        let sources = [
            ("other.shiki".into(), String::new()),
            ("main.shiki".into(), source.into()),
        ];
        let input = crate::Input {
            abi: shiki_rt::SHIKI_RT_ABI_VERSION,
            profile: crate::Profile::User,
            host_abi: None,
            _optimization: Default::default(),
            sources: vec![sources[1].clone()],
            core,
        };
        let dir = tempfile::tempdir().unwrap();
        let error = super::emit_user_input(dir.path(), input, "", &sources).unwrap_err();
        assert_eq!(error.code, "SHK-B006");
        assert_eq!(
            error.span,
            shiki_syntax::Span {
                file: 1,
                ..expected.span
            }
        );
        assert!(!dir.path().join("program.o").exists());
    }

    /// The standard modules that Native Core replaces. A module missing here
    /// or without a provider fails the audit instead of being skipped.
    const REPLACED: &[&str] = &[
        "std.ai",
        "std.binary",
        "std.bytes",
        "std.compress",
        "std.crypto",
        "std.csv",
        "std.data",
        "std.eis",
        "std.email",
        "std.exact",
        "std.expr",
        "std.hash",
        "std.hdf5",
        "std.html",
        "std.http",
        "std.ident",
        "std.image",
        "std.ini",
        "std.io",
        "std.linalg",
        "std.markdown",
        "std.ml",
        "std.nanoid",
        "std.net",
        "std.netcdf",
        "std.nn",
        "std.numpy",
        "std.otp",
        "std.parquet",
        "std.pde",
        "std.random",
        "std.regex",
        "std.retry",
        "std.safetensors",
        "std.serde",
        "std.sparse",
        "std.sync",
        "std.template",
        "std.text",
        "std.tiff",
        "std.time",
        "std.ui",
        "std.ulid",
        "std.url",
        "std.uuid",
        "std.vector",
        "std.web",
        "std.webformat",
        "std.xml",
        "std.zarr",
    ];

    /// Modules that only the providers import. No program can name them.
    const INTERNAL: &[&str] = &["std.octets", "std.science", "std.wire"];

    /// A name without its module: `octets.Bytes` and `Bytes` are one type.
    fn last(name: &str) -> &str {
        name.rsplit(['.', ':']).next().unwrap()
    }

    fn types(list: &[Type]) -> String {
        let list: Vec<_> = list.iter().map(ty).collect();
        list.join(", ")
    }

    fn ty(t: &Type) -> String {
        match t {
            Type::Const(n, _) => n.to_string(),
            Type::Tensor(dtype, shape, _) => format!("Tensor[{dtype:?}, {}]", types(shape)),
            // `T.Item` names its parameter; `octets.Bytes` only its module.
            Type::Projection(name) if name.text.starts_with(char::is_uppercase) => {
                name.text.clone()
            }
            Type::Projection(name) => last(&name.text).to_owned(),
            Type::Numeric(n) => format!("{n:?}"),
            Type::Named(name, args) if args.is_empty() => last(&name.text).to_owned(),
            Type::Named(name, args) => format!("{}[{}]", last(&name.text), types(args)),
            Type::Function(params, result, row) => {
                format!("fn({}) -> {}{}", types(params), ty(result), effects(row))
            }
            Type::Dyn(names, _) => {
                let names: Vec<_> = names.iter().map(|n| last(&n.text)).collect();
                format!("dyn {}", names.join(" + "))
            }
        }
    }

    fn effects(row: &EffectRow) -> String {
        let is_async = if row.async_callback { " async" } else { "" };
        format!("{is_async}{row}")
    }

    fn generics(params: &[TypeParam], bounds: &[(Name, Name)]) -> String {
        let params: Vec<_> = params
            .iter()
            .map(|p| {
                let kind = if p.constant { "const " } else { "" };
                let mut traits: Vec<_> = bounds
                    .iter()
                    .filter(|(name, _)| name.text == p.text)
                    .map(|(_, bound)| last(&bound.text))
                    .collect();
                traits.sort_unstable();
                format!("{kind}{}: {}", p.text, traits.join(" + "))
            })
            .collect();
        format!("[{}]", params.join(", "))
    }

    fn params(list: &[(Name, Type)], local: &[usize]) -> String {
        let list: Vec<_> = list
            .iter()
            .enumerate()
            .map(|(i, (name, t))| {
                let kind = if local.contains(&i) { "local " } else { "" };
                format!("{kind}{}: {}", name.text, ty(t))
            })
            .collect();
        format!("({})", list.join(", "))
    }

    fn result(t: Option<&Type>) -> String {
        t.map_or("Unit".to_owned(), ty)
    }

    fn function(f: &Function) -> String {
        let equations: Vec<_> = f
            .equations
            .iter()
            .map(|e| {
                let trait_name = last(&e.interface.text);
                format!(
                    "{}: {trait_name}.{} = {}",
                    e.param.text,
                    e.item.text,
                    ty(&e.ty)
                )
            })
            .collect();
        format!(
            "{}{}{}fn {}{}{} -> {}{} where [{}]",
            if f.no_alloc { "@no_alloc " } else { "" },
            if f.asynchronous { "async " } else { "" },
            if f.generator { "gen " } else { "" },
            last(&f.name.text),
            generics(&f.generics, &f.bounds),
            params(&f.params, &f.local_params),
            result(f.result.as_ref()),
            effects(&f.effects),
            equations.join(", "),
        )
    }

    fn prototype(f: &Prototype) -> String {
        format!(
            "{}{}fn {}{}{} -> {}{}",
            if f.no_alloc { "@no_alloc " } else { "" },
            if f.asynchronous { "async " } else { "" },
            last(&f.name.text),
            generics(&f.generics, &[]),
            params(&f.params, &f.local_params),
            result(f.result.as_ref()),
            effects(&f.effects),
        )
    }

    /// Everything a module's users can name, with its whole signature.
    fn surface(source: &str) -> BTreeSet<String> {
        let program = shiki_syntax::parse_syntax(source).unwrap_or_else(|e| panic!("{e:?}"));
        let mut items = BTreeSet::new();
        // A type that is not public cannot be named, so neither can its methods.
        let mut open: BTreeSet<&str> = BTreeSet::new();
        for f in program.functions.iter().filter(|f| f.name.public) {
            items.insert(function(f));
        }
        for op in program.operations.iter().filter(|op| op.name.public) {
            items.insert(format!("effect {}", prototype(op)));
        }
        for s in program.structs.iter().filter(|s| s.name.public) {
            open.insert(&s.name.text);
            let kind = if s.affine { "affine " } else { "" };
            let head = format!("{}{}", s.name.text, generics(&s.generics, &s.bounds));
            items.insert(format!("{kind}struct {head}"));
            for (name, t) in s.fields.iter().filter(|(name, _)| name.public) {
                let default = s.defaults.contains_key(&name.text);
                items.insert(format!(
                    "field {}.{}: {} (default: {default})",
                    s.name.text,
                    name.text,
                    ty(t)
                ));
            }
        }
        for e in program.enums.iter().filter(|e| e.name.public) {
            open.insert(&e.name.text);
            let kind = if e.affine { "affine " } else { "" };
            let variants: Vec<_> = e
                .variants
                .iter()
                .map(|(name, fields)| format!("{}({})", name.text, types(fields)))
                .collect();
            items.insert(format!(
                "{kind}enum {}{} {{ {} }}",
                e.name.text,
                generics(&e.generics, &[]),
                variants.join(", ")
            ));
        }
        for t in program.declared_traits().filter(|t| t.name.public) {
            open.insert(&t.name.text);
            let supers: Vec<_> = t.supertraits.iter().map(|n| last(&n.text)).collect();
            let head = format!("{}{}", t.name.text, generics(&t.generics, &[]));
            items.insert(format!("trait {head}: {}", supers.join(" + ")));
            for name in &t.associated {
                items.insert(format!("type {}.{}", t.name.text, name.text));
            }
            for method in &t.methods {
                let default = t.defaults.iter().any(|d| d.name.text == method.name.text);
                items.insert(format!(
                    "{} of {} (default: {default})",
                    prototype(method),
                    t.name.text
                ));
            }
        }
        for a in program.aliases.iter().filter(|a| a.name.public) {
            open.insert(&a.name.text);
            let head = format!("{}{}", a.name.text, generics(&a.generics, &[]));
            items.insert(format!("type {head} = {}", ty(&a.target)));
        }
        for c in program.consts.iter().filter(|c| c.name.public) {
            // `parse_syntax` leaves initializers unevaluated.
            items.insert(format!("const {}: {}", c.name.text, ty(&c.ty)));
        }
        for i in &program.impls {
            let builtin = !program.type_names().any(|n| n.text == i.target.text);
            if !builtin && !open.contains(i.target.text.as_str()) {
                continue;
            }
            let target = format!(
                "{}{}",
                last(&i.target.text),
                generics(&i.generics, &i.bounds)
            );
            let head = match &i.interface {
                Some(name) => {
                    let args = types(&i.interface_args);
                    format!("impl {}[{args}] for {target}", last(&name.text))
                }
                None => format!("impl {target}"),
            };
            if i.interface.is_some() {
                items.insert(head.clone());
            }
            for (name, t) in &i.associated {
                items.insert(format!("{head}: type {} = {}", name.text, ty(t)));
            }
            for f in &i.methods {
                if i.interface.is_some() || f.name.public {
                    items.insert(format!("{head}: {}", function(f)));
                }
            }
        }
        items
    }

    /// The Shiki driver prints this text as it is (#707).
    #[test]
    fn a_refused_program_names_the_code_and_the_place() {
        let sources = [("main.shiki".to_owned(), "a\nbcd\n".to_owned())];
        let refused = |feature, json| {
            let span = shiki_syntax::Span {
                file: 0,
                start: 3,
                end: 4,
            };
            let u = crate::ir::Unsupported { span, feature };
            super::refused("jit", &u, &sources, json, "")
        };
        let message = "--target jit does not support this program yet (core_unsupported: provider call); nothing was run";
        assert_eq!(
            refused("provider call", false),
            [
                "1",
                "",
                &format!("main.shiki:2:2: error[SHK-B001]: {message}\n")
            ]
        );
        let json: serde_json::Value =
            serde_json::from_str(&refused("provider call", true)[2]).unwrap();
        assert_eq!(
            (&json["code"], &json["line"]),
            (&"SHK-B001".into(), &2.into())
        );
        assert_eq!(json["message"], message);
        // A bug in the compiler is not a missing feature.
        assert_eq!(
            refused("SHK-B006 broken", false)[2],
            "main.shiki:2:2: error[SHK-B006]: broken\n"
        );
    }

    #[test]
    fn surface_sees_every_part_of_a_signature() {
        let base = "pub fn f[T: Ord](local a: Slice[T], b: Int) -> Int effects { Console } { b }\n\
                    pub struct S { pub x: Int, y: Int }\n\
                    impl S { pub fn m(self: S, k: Int) -> Int { k } fn hidden(self: S) -> Int { 1 } }\n\
                    pub enum E { A(Int), B }\nfn private() -> Int { 1 }\npub fn g(x: E) {}\n";
        let items = surface(base);
        assert_eq!(items.len(), 6, "{items:?}");
        for (from, to) in [
            ("b: Int)", "c: Int)"),
            ("b: Int)", "b: U8)"),
            ("-> Int effects", "-> U8 effects"),
            ("effects { Console }", ""),
            ("[T: Ord]", "[T: Eq]"),
            ("local a", "a"),
            ("k: Int", "n: Int"),
            ("pub fn m", "fn m"),
            ("pub x: Int", "pub x: U8"),
            ("A(Int)", "A(U8)"),
            ("A(Int), B", "A(Int), B, C"),
        ] {
            assert!(base.contains(from), "{from}");
            assert_ne!(surface(&base.replace(from, to)), items, "{from} -> {to}");
        }
        for same in [("y: Int", "z: U8"), ("x: E", "x: other.E")] {
            assert_eq!(surface(&base.replace(same.0, same.1)), items, "{same:?}");
        }
    }

    // Issue #657. A module that Native Core replaces keeps every public
    // signature of the module that `shiki check` and the interpreter read,
    // parameter names included: they are part of a named argument.
    #[test]
    fn provider_modules_keep_the_public_surface() {
        let replaced: Vec<_> = shiki_interpreter::all_standard_modules()
            .map(|(name, _)| name)
            .filter(|name| super::native_source(name).is_some())
            .collect();
        for name in &replaced {
            assert!(
                REPLACED.contains(name) || INTERNAL.contains(name),
                "{name} is replaced but not audited"
            );
        }
        let mut problems = vec![];
        for name in REPLACED {
            let source = shiki_interpreter::standard_module(name)
                .unwrap_or_else(|| panic!("{name} is not a standard module"));
            let provider = super::native_source(name)
                .unwrap_or_else(|| panic!("{name} has no replacement on Native Core"));
            let mut provided = surface(provider);
            if *name == "std.bytes" {
                // `Bytes` and `ByteBuf` come from the bundled `std.octets`.
                provided.extend(surface(super::provider_source("std.octets").unwrap()));
            }
            for item in surface(source).difference(&provided) {
                problems.push(format!("{name}: {item}"));
            }
        }
        assert!(problems.is_empty(), "missing:\n{}", problems.join("\n"));
    }

    #[test]
    fn graph_preserves_shk_i004_for_incompatible_root_and_dependency() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("src/main.shiki"), "fn main() {}\n").unwrap();

        // Incompatible root package.shiki
        std::fs::write(
            app.join("shiki.toml"),
            "[package]\nname = \"root_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
        )
        .unwrap();
        let query = format!("\0graph:{}", app.display());
        let err = super::invoke("Fs.list", &[&query]).unwrap_err().to_string();
        assert!(
            err.starts_with("SHK-I004 "),
            "expected SHK-I004 prefix: {err}"
        );
        assert!(err.contains("root_pkg"), "{err}");
        assert!(err.contains(">=99.0"), "{err}");
        assert!(err.contains(env!("CARGO_PKG_VERSION")), "{err}");

        // Incompatible dependency package.shiki
        let dep = dir.path().join("dep_pkg");
        std::fs::create_dir_all(dep.join("src")).unwrap();
        std::fs::write(dep.join("src/lib.shiki"), "pub fn v() -> Int { 1 }\n").unwrap();
        std::fs::write(
            dep.join("shiki.toml"),
            "[package]\nname = \"dep_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\nshiki = \">=99.0\"\n",
        )
        .unwrap();
        std::fs::write(
            app.join("shiki.toml"),
            "[package]\nname = \"root_pkg\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndep_pkg = { path = \"../dep_pkg\" }\n",
        )
        .unwrap();
        let dep_err = super::invoke("Fs.list", &[&query]).unwrap_err().to_string();
        assert!(
            dep_err.starts_with("SHK-I004 "),
            "expected SHK-I004 prefix: {dep_err}"
        );
        assert!(dep_err.contains("dep_pkg"), "{dep_err}");
        assert!(dep_err.contains(">=99.0"), "{dep_err}");
        assert!(dep_err.contains(env!("CARGO_PKG_VERSION")), "{dep_err}");
    }
}
