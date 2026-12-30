//! Native build outcomes shared by the self-hosted driver and the host CLI.
use super::{HOST_REQUIRED, STAGE2_ARGS, status};
use crate::lines::line_column;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiki_syntax::Span;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    file: String,
    start_byte: usize,
    end_byte: usize,
}

// A subset of the Stage 2 diagnostic. Keep paths, not module indices:
// the runner can resolve a different set of modules (notably providers).
#[derive(Serialize, Deserialize)]
pub struct Rejection {
    code: String,
    message: String,
    span: Location,
    line: usize,
    column: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub normalize: bool,
}

impl Rejection {
    pub fn new(message: &str, file: &str, source: &str, start: usize, end: usize) -> Self {
        let (line, column) = crate::lines::line_column(source, start);
        Self {
            code: "SHK-B001".into(),
            message: message.into(),
            span: Location {
                file: file.into(),
                start_byte: start,
                end_byte: end,
            },
            line,
            column,
            normalize: false,
        }
    }

    fn locate(&self, event: &mut Value) {
        event["feature"] = json!(self.message);
        event["span"] = json!(self.span);
        event["span"]["file"] = json!(super::shown_path(&self.span.file));
        event["line"] = json!(self.line);
        event["column"] = json!(self.column);
    }
}

thread_local! {
    static REJECTION: std::cell::RefCell<Option<Rejection>> = const { std::cell::RefCell::new(None) };
}

use shiki_interpreter::ir::INTERNAL;

pub fn take_rejection() -> Option<Rejection> {
    REJECTION.take()
}

pub(super) fn read_handoff(marker: &Path) -> io::Result<()> {
    if marker.is_file() {
        let data = fs::read(marker)?;
        if !data.is_empty() {
            REJECTION.set(Some(serde_json::from_slice(&data)?));
        }
    }
    Ok(())
}

/// `runs`: the host can read a refused program, so `shiki run` executes it.
/// A package that requires Stage 2 gets no such promise (#1113).
#[allow(clippy::too_many_arguments)]
pub fn report(
    frontend: &str,
    requested: &str,
    route: &str,
    reason: Option<&str>,
    rejection: Option<&Rejection>,
    explain: bool,
    json: bool,
    runs: bool,
) {
    let mut event = json!({
        "schemaVersion":1, "command":"build", "target":"native",
        "frontend":frontend, "requestedPipeline":requested, "requestedRoute":requested, "actualRoute":route,
        "route":route, "reason":reason,
    });
    if route == "unsupported" {
        event["code"] = json!("SHK-B001");
    }
    if let Some(d) = rejection {
        d.locate(&mut event);
    }
    if let Some(path) = std::env::var_os("SHIKI_PIPELINE_TRACE").filter(|p| !p.is_empty())
        && let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(file, "{event}");
    }
    if route == "legacy" {
        deprecated(json);
    }
    let refused = route == "unsupported";
    if !refused && !explain {
        return;
    }
    let (severity, code, description) = match route {
        "core" => (
            "note",
            "SHK-B004",
            "Cranelift object emission and C99 runtime",
        ),
        "unsupported" if requested == "core" => (
            "error",
            "SHK-B001",
            "--pipeline core does not support this native build",
        ),
        "unsupported" => ("error", "SHK-B001", UNSUPPORTED),
        _ => ("note", "SHK-B004", "bundled runner (ADR 0314)"),
    };
    let mut message = format!("{frontend} {route}: {description}");
    if let Some(d) = rejection {
        message.push_str(&format!(": {}", d.message));
    }
    if refused && requested == "auto" && runs {
        message.push_str("; `shiki run` can still run this program");
    }
    if json {
        event["severity"] = json!(severity);
        event["code"] = json!(code);
        event["message"] = json!(message);
        event["suggestedFixes"] = json!([]);
        if !crate::json_capture::push_diagnostic(event.clone()) {
            eprintln!("{event}");
        }
    } else {
        if let Some(d) = rejection {
            let path = super::shown_path(&d.span.file);
            eprint!("{path}:{}:{}: ", d.line, d.column);
        }
        eprintln!("{severity}[{code}]: {message}");
    }
}

const UNSUPPORTED: &str = "unsupported native build";

/// The deprecated way to get the bundled interpreter (ADR 0368). `requested`
/// is explicit then, by the flag or by SHIKI_PIPELINE.
pub const DEPRECATED: &str = "--pipeline legacy is deprecated for --target native and will be \
    removed: it bundles the interpreter instead of compiling the program; \
    drop the option to compile to machine code, or use `shiki run` during development";

fn deprecated(json: bool) {
    if json {
        let val = json!({
            "schemaVersion": 1, "severity": "warning", "code": "SHK-B007",
            "message": DEPRECATED, "suggestedFixes": [],
        });
        if !crate::json_capture::push_diagnostic(val.clone()) {
            eprintln!("{val}");
        }
    } else {
        eprintln!("warning[SHK-B007]: {DEPRECATED}");
    }
}

pub fn object_output(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("o") || ext.eq_ignore_ascii_case("obj"))
}

// The self-hosted driver calls this after publication, or at a rejection
// boundary before any output is written. A handoff is not a final route.
pub(super) fn finish(args: &[&str]) -> io::Result<Vec<String>> {
    let [requested, format, explain, out, result @ ..] = args else {
        return Err(io::Error::other("invalid native build result"));
    };
    // A prebuilt Stage 2 can load a newer bridge. Older drivers sent just
    // the (possibly empty) diagnostic here, with no explicit emit mode.
    let (problem, files) = match result {
        ["obj" | "exe", problem, files @ ..] => (*problem, files),
        [problem, files @ ..] if problem.is_empty() || problem.starts_with('{') => {
            (*problem, files)
        }
        _ => return Err(io::Error::other("invalid native build result")),
    };
    let json = *format == "true";
    let explain = *explain == "true";
    let mut reply = status(true);
    if !problem.is_empty() {
        let mut rejection: Rejection = serde_json::from_str(problem)?;
        rejection.normalize = *files == ["normalize"];
        // The bootstrap checker can miss valid host declarations. Even Core
        // and object builds need a full check before classifying these errors.
        // A default build also rechecks an unsupported program if the host can
        // read it: the cause may be a user error that Stage 2 does not find.
        let recheck = !matches!(rejection.code.as_str(), "SHK-B001" | "SHK-I002" | INTERNAL)
            || *requested == "auto" && *files == ["host"];
        // A compiler bug is final. Another backend would only hide it.
        let internal = rejection.code == INTERNAL;
        // The host only checks. It never compiles or bundles a refused program
        // in place of Stage 2 (ADR 0368).
        if recheck || rejection.normalize {
            if STAGE2_ARGS.with_borrow(Option::is_some) {
                REJECTION.set(Some(rejection));
                HOST_REQUIRED.set(true);
                return Ok(reply);
            }
            if let Some(marker) = std::env::var_os("SHIKI_STAGE2_HANDOFF") {
                serde_json::to_writer(fs::File::create_new(marker)?, &rejection)?;
                return Ok(reply);
            }
        }
        if internal || recheck && rejection.code != "SHK-B001" {
            // Standalone compiler without a parent checker, or its own bug.
            if json {
                let named = super::name_bundled(problem);
                let problem = named.as_ref();
                if let Ok(val) = serde_json::from_str::<Value>(problem) {
                    if !crate::json_capture::push_diagnostic(val) {
                        eprintln!("{problem}");
                    }
                } else {
                    eprintln!("{problem}");
                }
            } else {
                eprintln!(
                    "{}:{}:{}: error[{}]: {}",
                    super::shown_path(&rejection.span.file),
                    rejection.line,
                    rejection.column,
                    rejection.code,
                    rejection.message
                );
            }
            return Ok(status(false));
        }
        report(
            "stage2",
            requested,
            "unsupported",
            Some("core_unsupported"),
            Some(&rejection),
            explain,
            json,
            *files == ["host"],
        );
        return Ok(status(false));
    }
    report(
        "stage2", requested, "core", None, None, explain, json, false,
    );
    if explain {
        copy_notes(files, json);
    }
    if STAGE2_ARGS.with_borrow(Option::is_some)
        || std::env::var_os("SHIKI_STAGE2_HANDOFF").is_some()
    {
        reply[1] = if json {
            use sha2::{Digest, Sha256};
            let mut hash = Sha256::new();
            io::copy(&mut fs::File::open(out)?, &mut hash)?;
            format!(
                "{}\n",
                super::build_record(
                    "native",
                    env!("SHIKI_TARGET"),
                    format!("{:x}", hash.finalize())
                )
            )
        } else {
            format!("{out}\n")
        };
    }
    Ok(reply)
}

// ADR 0105's alias analysis lives in the host checker. It is advisory only:
// use the Stage 2 snapshot after publication and never re-lower the program
// or reject syntax that only Stage 2 understands.
fn copy_notes(files: &[&str], json: bool) {
    let (modules, _) = files.as_chunks::<3>();
    let Some((entry, modules)) = modules.split_first() else {
        return;
    };
    let mut sources = vec![(entry[1].to_owned(), entry[2].to_owned())];
    let program = shiki_syntax::load_package(
        entry[2],
        |_, path| (0, path.to_owned()),
        |_, path, id| {
            let file = modules
                .iter()
                .find(|f| f[0] == path)
                .filter(|_| id == sources.len())
                .ok_or_else(|| io::Error::other("missing module in snapshot"))?;
            sources.push((file[1].to_owned(), file[2].to_owned()));
            Ok(file[2].to_owned())
        },
    );
    if let Ok(mut program) = program {
        shiki_interpreter::c_import::prepare(&mut program);
        if let Ok(checked) = shiki_interpreter::check(&program) {
            explain_copies(&checked, &sources, json);
        }
    }
}

/// One SHK-B005 note per update that copies its operand instead of writing
/// it in place, with the reason (ADR 0105). Bundled standard modules are
/// not reported.
pub fn explain_copies(
    checked: &shiki_interpreter::Checked<'_>,
    sources: &[(String, String)],
    json: bool,
) {
    let code = "SHK-B005";
    let own = |file: usize| file == 0 || Path::new(&sources[file].0).is_file();
    for note in checked.copy_report(&own) {
        let (path, source) = &sources[note.span.file];
        let line = |s: Span| line_column(&sources[s.file].1, s.start).0;
        // A position in another file than the update's names that file.
        let place = |s: Span| {
            if s.file == note.span.file {
                format!("line {}", line(s))
            } else {
                format!("{}:{}", sources[s.file].0, line(s))
            }
        };
        let message = format!(
            "{} copies '{}' instead of updating it in place: {}",
            note.update,
            note.variable,
            note.reason.describe_at(&note.variable, &place)
        );
        if json {
            let related = note.reason.related();
            let val = json!({"schemaVersion":1,"code":code,"severity":"note","message":message,
                "span":{"file":path,"startByte":note.span.start,"endByte":note.span.end},"suggestedFixes":[],
                "copy":{"variable":note.variable,"update":note.update,"reason":note.reason.kind(),
                    "related":{"file":&sources[related.file].0,"startByte":related.start,"endByte":related.end,"line":line(related)}}});
            if !crate::json_capture::push_diagnostic(val.clone()) {
                eprintln!("{val}");
            }
        } else {
            let (line, column) = line_column(source, note.span.start);
            eprintln!("{path}:{line}:{column}: note[{code}]: {message}");
        }
    }
}
