//! ESM artifacts are libraries. Only the explicit CLI runner invokes main on
//! import. Source maps are generated at the same time as the executable lines.
mod bindings;
mod core_js;

use super::{err, io, run_program};
use serde_json::json;
use sha2::{Digest, Sha256};
use shiki_compiler::compiler_host::js_output;
use shiki_interpreter::{Checked, bigint_keys::written_field};
use shiki_syntax::{Diagnostic, Fallible, Program, Span};
use std::{fs, path::Path, process::Command};

#[derive(PartialEq)]
pub enum Mode<'a> {
    Run(Option<&'a str>, &'a [String]),
    Module,
    Package,
}

/// The warning for a public function that the module leaves out (#1176).
const GENERIC_EXPORT: &str = "SHK-B009";

fn unsupported(span: Span, feature: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        "SHK-B001",
        span,
        format!("unsupported on the js target: {feature}"),
    )
}

fn quote(text: &str) -> String {
    json!(text)
        .to_string()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

// The runtime sorts the emitted keys for display, comparison and hashing.
// Use the same spelling as Fields::written for both definitions and accesses.
fn quote_field(name: &str) -> String {
    quote(written_field(name))
}

fn site(s: Span) -> String {
    format!("'{}:{}:{}'", s.file, s.start, s.end)
}

struct Module {
    /// The generated lines, whose sources are `positions`, then code without
    /// a source.
    code: String,
    /// Runtime files that only some programs need, as whole declarations.
    library: String,
    positions: Vec<Span>,
    declarations: String,
    binding_types: Vec<bindings::BoundType>,
    /// Whether `declarations` has the type of `std.js.Opaque` handles.
    opaque: bool,
    prelude_iterators: bool,
    binding_ctors: Vec<(String, Span)>,
    exports: Vec<String>,
    /// The name of each exported function, for its `///` documentation.
    export_spans: Vec<Span>,
    main: Option<String>,
    main_async: bool,
    main_host: bool,
}

impl Module {
    fn new() -> Self {
        Self {
            code: String::new(),
            library: String::new(),
            positions: vec![],
            declarations: bindings::TYPES.into(),
            binding_types: vec![],
            opaque: false,
            prelude_iterators: false,
            binding_ctors: vec![],
            exports: vec![],
            export_spans: vec![],
            main: None,
            main_async: false,
            main_host: false,
        }
    }

    fn line(&mut self, span: Span, line: impl AsRef<str>) {
        let line = line.as_ref();
        self.positions.push(span);
        self.code.push_str(line);
        self.code.push('\n');
    }

    /// The module after the reachable part of the runtime, which has no
    /// lines of the source, and the number of those lines.
    fn assemble(&self, minify: bool) -> (String, usize) {
        let library = format!("{}{}", *js_output::RUNTIME, self.library);
        let out = js_output::assemble(&library, &self.code, minify);
        let lines = out.runtime_lines();
        (out.runtime + &out.program, lines)
    }

    fn source_map(&self, sources: &[(String, String)], file: &str, runtime_lines: usize) -> String {
        let mut names = vec![];
        let mut contents = vec![];
        let mut lines = vec![];
        for (id, (path, text)) in sources.iter().enumerate() {
            let name = Path::new(path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            names.push(format!("shiki/{id}/{name}"));
            contents.push(text);
            lines.push(crate::line_starts(text).collect::<Vec<_>>());
        }
        // Source Map v3 uses relative VLQs and UTF-16 columns, even though
        // runtime diagnostics use byte offsets. Runtime lines have no source.
        let mut mappings = ";".repeat(runtime_lines);
        let mut previous = [0; 3];
        for span in &self.positions {
            // Generated layout code (ADR 0108) has no source position.
            if span.is_synthetic() {
                mappings.push(';');
                continue;
            }
            let starts = &lines[span.file];
            let row = starts.partition_point(|&offset| offset <= span.start) - 1;
            let column = contents[span.file][starts[row]..span.start]
                .encode_utf16()
                .count();
            mappings.push('A'); // generated column zero
            for (last, current) in previous.iter_mut().zip([span.file, row, column]) {
                vlq(&mut mappings, current as i64 - *last);
                *last = current as i64;
            }
            mappings.push(';');
        }
        json!({"version":3,"file":file,"sources":names,"sourcesContent":contents,
            "names":[],"mappings":mappings})
        .to_string()
    }
}

/// Each source's path, line starts, multi-byte characters as `[offset,
/// extra bytes]` and length, for `locate` in runtime.mjs (ADR 0128).
fn source_table(sources: &[(String, String)]) -> String {
    let files: Vec<_> = sources
        .iter()
        .map(|(path, text)| {
            let lines: Vec<usize> = crate::line_starts(text).collect();
            let wide: Vec<[usize; 2]> = text
                .char_indices()
                .filter(|(_, c)| !c.is_ascii())
                .map(|(i, c)| [i, c.len_utf8() - 1])
                .collect();
            json!([path, lines, wide, text.len()])
        })
        .collect();
    json!(files)
        .to_string()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn vlq(out: &mut String, delta: i64) {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut value = delta.unsigned_abs() * 2 + u64::from(delta < 0);
    loop {
        let digit = value as usize & 31;
        value >>= 5;
        out.push(DIGITS[if value == 0 { digit } else { digit | 32 }] as char);
        if value == 0 {
            break;
        }
    }
}

/// `shiki run --target js` runs `program.mjs` in a worker with the stack
/// of `PROGRAM_STACK_MB` in runtime.mjs, where the interpreter's 10,000
/// calls and 100,000 levels of values fit (ADR 0177). The program writes
/// to the inherited descriptors directly, and neither thread opens
/// `process.stdout` or `process.stderr`: Node would make a pipe
/// non-blocking, and a large synchronous write would then fail with EAGAIN.
const RUNNER: &str = r#"import { Worker } from "node:worker_threads";
import { writeFileSync } from "node:fs";
const worker = new Worker(new URL("./program.mjs", import.meta.url), {
  argv: process.argv.slice(2), stdout: true, stderr: true,
  resourceLimits: { stackSizeMb: 256 } });
worker.on("error", e => { writeFileSync(2, String(e?.stack ?? e) + "\n"); process.exitCode = 1; });
worker.on("exit", code => { process.exitCode ||= code; });
"#;

fn run(mut module: Module, policy: Option<&str>, args: &[String], json: bool) -> Fallible<u8> {
    let main = module
        .main
        .take()
        .ok_or_else(|| Diagnostic::new("SHK-N001", Span::default(), "missing main function"))?;
    // Validate the policy file up front so missing or malformed policies fail
    // with SHK-I005 even when the program uses no host effects (#318).
    if let Some(path) = policy {
        shiki_interpreter::Policy::load(path)
            .map_err(|e| Diagnostic::new("SHK-I005", Span::default(), e))?;
    }
    let dir = tempfile::tempdir().map_err(io)?;
    let path = dir.path().join("program.mjs");
    // Use a synchronous writer in the temporary CLI runner. A stream's
    // asynchronous error event would otherwise lose the originating span.
    // This runner bypasses asProgram. Host entries already read their own policy.
    let validate = if policy.is_some() && !module.main_host {
        "await cliHost(); "
    } else {
        ""
    };
    module.code.push_str(&format!(
        r#"
import {{ writeFileSync }} from "node:fs";
writeOutput = text => writeFileSync(1, text);
writeError = text => writeFileSync(2, text);
try {{ {validate}{main} }} catch (e) {{ if (!cliExited(e)) {{ if(e?.frames) writeFileSync(new URL("./frames.json",import.meta.url),JSON.stringify(e.frames)); writeError((overflow(e)?.message ?? String(e)) + "\n"); process.exitCode = 1; }} }}
"#
    ));
    fs::write(&path, module.assemble(false).0).map_err(io)?;
    let runner = dir.path().join("run.mjs");
    fs::write(&runner, RUNNER).map_err(io)?;
    let mut node = Command::new("node");
    if json {
        node.env("SHIKI_DIAGNOSTIC_FORMAT", "json");
    }
    node.arg(runner);
    if let Some(path) = policy {
        node.args(["--policy", path]);
    }
    run_program(node.arg("--").args(args), "js", true).map_err(|mut diagnostic| {
        // Keep the trap channel independent of user-written stderr.
        if let Ok(bytes) = fs::read(dir.path().join("frames.json"))
            && let Ok(frames) = serde_json::from_slice::<Vec<(String, [usize; 3])>>(&bytes)
        {
            for (name, [file, start, end]) in frames {
                let span = Span { file, start, end };
                if !span.is_synthetic() {
                    diagnostic.push_frame(name, span);
                }
            }
        }
        diagnostic
    })
}

/// The npm name: the Shiki package's own name when there is a shiki.toml,
/// else `shiki-` and the file's stem.
fn package_name(input: &Path, package: Option<&str>) -> String {
    let (mut name, stem) = match package {
        Some(package) => (String::new(), package.to_owned()),
        None => (
            String::from("shiki-"),
            input
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        ),
    };
    for c in stem.chars().take(200) {
        name.push(if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '-'
        });
    }
    name
}

fn package_dir(output: Option<&str>) -> Fallible<&Path> {
    let dir = Path::new(
        output
            .filter(|s| !s.is_empty())
            .ok_or_else(|| err("expected -o DIR for --bindings typescript"))?,
    );
    if dir.is_symlink() {
        return Err(err("refusing to write package into symlink"));
    }
    fs::create_dir_all(dir).map_err(io)?;
    if fs::read_dir(dir).map_err(io)?.next().is_some() {
        let manifest = dir.join("package.json");
        if !manifest.is_file()
            || manifest.is_symlink()
            || !fs::read_to_string(manifest)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .is_some_and(|p| p["shiki"] == "esm-v1")
        {
            return Err(err(
                "expected an empty directory or a generated Shiki package",
            ));
        }
    }
    Ok(dir)
}

// Packages and benchmarks need a final Core module from the same compiler
// as a direct build. A child keeps the compiler's stdout and route separate
// from the package manifest and benchmark samples, including when embedded.
fn stage2_artifact(
    input: &Path,
    benchmark: Option<&str>,
    minify: bool,
    sources: &[(String, String)],
) -> Fallible<(String, String)> {
    let dir = tempfile::tempdir().map_err(io)?;
    let path = dir.path().join("index.js");
    let mut command = Command::new(std::env::current_exe().map_err(io)?);
    command
        .arg("build")
        .arg(input)
        .args([
            "--target",
            "js",
            "--pipeline",
            "core",
            "--format",
            "json",
            "-o",
        ])
        .arg(&path)
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env_remove("SHIKI_STAGE2_HANDOFF");
    if let Some(name) = benchmark {
        command.arg("--js-bench").arg(name);
    } else {
        command.arg("--js-package");
    }
    if minify {
        command.arg("--minify");
    }
    if crate::NO_DBG.get() == Some(&true) {
        command.arg("--no-dbg");
    }
    let output = command.output().map_err(io)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr.lines() {
            if let Ok(d) = serde_json::from_str::<serde_json::Value>(line)
                && d["severity"] == "error"
                && let Some(message) = d["message"].as_str()
            {
                let file = sources
                    .iter()
                    .position(|(path, _)| Some(path.as_str()) == d["span"]["file"].as_str())
                    .unwrap_or_default();
                let start = d["span"]["startByte"].as_u64().unwrap_or_default() as usize;
                let end = d["span"]["endByte"].as_u64().map_or(start, |n| n as usize);
                let code = d["code"]
                    .as_str()
                    .and_then(super::emitter_code)
                    .unwrap_or("SHK-B001");
                return Err(Diagnostic::new(code, Span { file, start, end }, message));
            }
        }
        return Err(Diagnostic::new("SHK-B001", Span::default(), stderr.trim()));
    }
    Ok((
        fs::read_to_string(&path).map_err(io)?,
        fs::read_to_string(path.with_added_extension("map")).map_err(io)?,
    ))
}

fn stage2_available(input: &Path) -> bool {
    crate::frontend::primary() == "stage2" && !crate::stage2_detect::uses_js_seed_operations(input)
}

fn package_bindings(program: &Program, checked: &Checked) -> Fallible<Module> {
    let mut module = Module::new();
    for f in &program.functions {
        if let Some(name) = bindings::public_name(f)
            && (name == "main" || !bindings::generic(f))
        {
            bindings::export(&mut module, checked, f, None, name, program)?;
        }
    }
    Ok(module)
}

#[allow(clippy::too_many_arguments)]
pub fn compile(
    specialized: Option<&shiki_interpreter::ir::Verified<'_>>,
    program: &Program,
    checked: &Checked<'_>,
    sources: &[(String, String)],
    input: &Path,
    output: Option<&str>,
    mode: Mode<'_>,
    json: bool,
    package_name_hint: Option<&str>,
    warn: &dyn Fn(Diagnostic),
    minify: bool,
) -> Fallible<u8> {
    let command = if matches!(mode, Mode::Run(..)) {
        "run"
    } else {
        "build"
    };
    let package = mode == Mode::Package;
    let mut artifact = None;
    let stage2 = package && stage2_available(input);
    let mut module = crate::pipeline::javascript(command, stage2, || {
        if stage2 {
            return Ok(package_bindings(program, checked).and_then(|module| {
                artifact = Some(stage2_artifact(input, None, minify, sources)?);
                Ok(module)
            }));
        }
        if let Some(core) = specialized {
            return core_js::emit(core, program, checked, package);
        }
        // The Stage 0 reference emitter retains the raw ADR 0298 output.
        core_js::generate(
            program,
            checked,
            crate::frontend::primary() == "stage2",
            package,
        )
    })?;
    // A copied default body has a synthetic address in the checked tree.
    // Only moved source has an authored range. Keep generated code unmapped.
    for span in &mut module.positions {
        if let Some((region, start)) = program.shifted.iter().find(|(region, _)| {
            span.file == region.file && region.start <= span.start && span.end <= region.end
        }) {
            span.start = *start + (span.start - region.start);
            span.end = *start + (span.end - region.start);
        }
    }
    if mode == Mode::Package {
        module.declarations = bindings::declarations(&module)?;
    }
    // `///` comments above an exported function become its JSDoc.
    for (i, span) in module.export_spans.iter().enumerate() {
        let doc = crate::development::doc_comment(&sources[span.file].1, *span);
        if doc.is_empty() {
            continue;
        }
        let body: String = doc
            .replace("*/", "*\\/")
            .lines()
            .map(|l| format!(" * {l}\n"))
            .collect();
        let head = format!("declare function $api{i}(");
        module.declarations =
            module
                .declarations
                .replacen(&head, &format!("/**\n{body} */\n{head}"), 1);
    }
    if let Mode::Run(policy, args) = mode {
        return run(module, policy, args, json);
    }
    if module.exports.is_empty() {
        // Only generic functions are public: an empty module is a mistake.
        if module.main.is_none()
            && let Some(f) = bindings::generic_exports(program).next()
        {
            return Err(bindings::generic_export(f));
        }
        return Err(unsupported(
            Span::default(),
            "expected main or at least one pub fn",
        ));
    }
    let path = if package {
        package_dir(output)?.join("index.js")
    } else {
        // Run as a program, the module reports a runtime error as `shiki
        // run` does: `path:line:column: error[CODE]: message` (ADR 0128).
        if let Some(main) = &module.main {
            let table = source_table(sources);
            // Moved copies of source text (ADR 0161): region and source offset.
            let shifted: Vec<[usize; 4]> = program
                .shifted
                .iter()
                .map(|(r, source)| [r.file, r.start, r.end, *source])
                .collect();
            let shifted = json!(shifted);
            // Keep the default Core entry identical to compiler/core_js.shiki.
            let reads_policy = if module.main_host { ", true" } else { "" };
            module.code.push_str(&format!(
                "const $sources = {table};\nconst $shifted = {shifted};\nif (import.meta.main) await asProgram(import.meta.url, async () => {{ try {{ {main} }} catch (e) {{ reportFailure(e, $sources, $shifted); }} }}{reads_policy});\n"
            ));
        }
        output.map_or_else(|| input.with_extension("js"), Into::into)
    };
    if !matches!(
        path.extension().and_then(|x| x.to_str()),
        Some("js" | "mjs")
    ) {
        return Err(err("expected a .js or .mjs output file"));
    }
    let parent = super::output_parent(&path)?;
    let file = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| err("invalid output name"))?;
    let map = format!("{file}.map");
    let (code, mapping) = if let Some(artifact) = artifact {
        artifact
    } else {
        // A filename must never introduce another line of JavaScript.
        let url: String = url::form_urlencoded::byte_serialize(map.as_bytes()).collect();
        module.code.push_str(&format!(
            "//# sourceMappingURL={}\n",
            url.replace('+', "%20")
        ));
        let (code, runtime_lines) = module.assemble(minify);
        (code, module.source_map(sources, file, runtime_lines))
    };
    let mut files = vec![(parent.join(&map), mapping), (path.clone(), code)];
    if package {
        let manifest = json!({"name":package_name(input, package_name_hint),"version":"0.0.0","private":true,"type":"module",
            "shiki":"esm-v1","types":"./index.d.ts","main":"./index.js",
            "exports":{".":{"types":"./index.d.ts","import":"./index.js"}},
            "files":["index.js","index.js.map","index.d.ts"]});
        files.push((parent.join("index.d.ts"), module.declarations));
        files.push((parent.join("package.json"), format!("{manifest:#}\n")));
    }
    let mut staged = Vec::new();
    for (dest, content) in &files {
        if dest == input || dest.is_symlink() || dest.is_dir() {
            return Err(err("refusing to overwrite source, symlink or directory"));
        }
        let file = crate::output_file(parent, 0o666).map_err(|e| super::output_error(dest, e))?;
        fs::write(file.path(), content).map_err(|e| super::output_error(dest, e))?;
        staged.push((file, dest));
    }
    for (file, dest) in staged {
        file.persist(dest)
            .map_err(|e| super::output_error(dest, e.error))?;
    }
    crate::pipeline::published("direct", files[1].1.len());
    for f in bindings::generic_exports(program) {
        let name = bindings::public_name(f).unwrap_or(&f.name.text);
        warn(Diagnostic::new(
            GENERIC_EXPORT,
            f.name.span,
            format!(
                "skipped generic export '{name}': JavaScript cannot choose its type arguments (use a concrete pub fn wrapper)"
            ),
        ));
    }
    if json {
        crate::emit_build_json(json!({
            "schemaVersion": 1,
            "compilerVersion": env!("CARGO_PKG_VERSION"),
            "backend": "js",
            "target": "esm",
            "exports": module.exports,
            "typescript": package,
            "file": path,
            "sha256": format!("{:x}", Sha256::digest(files[1].1.as_bytes()))
        }));
    } else {
        println!("{}", path.display());
    }
    Ok(0)
}

pub(super) fn benchmark(
    program: &Program,
    checked: &Checked,
    sources: &[(String, String)],
    name: &str,
) -> Fallible<String> {
    let input = Path::new(&sources[0].0);
    if stage2_available(input) {
        return crate::pipeline::javascript("bench", true, || {
            Ok(stage2_artifact(input, Some(name), false, sources).map(|(code, _)| code))
        });
    }
    let mut module = crate::pipeline::javascript("bench", false, || {
        core_js::generate(program, checked, true, false)
    })?;
    let main = module
        .main
        .take()
        .ok_or_else(|| err("missing benchmark entry"))?;
    let prefix = if module.main_async { "async " } else { "" };
    module.code.push_str(&format!(
        "\nwriteOutput=writeError=()=>{{}};\nconst benchAsync={};\n{prefix}function benchCall(){{{main}}}",
        module.main_async
    ));
    Ok(module.assemble(false).0)
}

#[cfg(test)]
mod tests {
    use super::Module;

    #[test]
    fn shakes_the_runtime_and_the_library_of_a_module() {
        let mut module = Module::new();
        module.library = "function kept() {}\nfunction dropped() {}\n".into();
        module.code = "export function f(a) { return iadd(a, kept()); }\n".into();
        for minify in [false, true] {
            let (text, lines) = module.assemble(minify);
            assert!(text.len() < 20_000);
            for name in ["iadd", "kept"] {
                assert!(text.contains(&format!("function {name}(")), "{name}");
            }
            for name in ["dropped", "fromJS"] {
                assert!(!text.contains(&format!("function {name}(")), "{name}");
            }
            // The source map skips exactly the lines before the program.
            let program = text.lines().nth(lines).unwrap();
            assert!(program.starts_with("export function f("), "{program}");
        }
    }
}
