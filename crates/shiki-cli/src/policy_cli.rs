//! `shiki policy explain` and `shiki policy check` (Issue #749):
//! - Strictly non-executing static inspection of declared effects (via Stage 2
//!   `module-info` query) and host-call sites across the target package and
//!   all resolved dependency packages.
//! - Fail-closed reporting: dynamically computed resource targets (URL/host,
//!   paths, env var names, SQL statements, command arguments, etc.) are always
//!   reported explicitly as `unknown`, never guessed or synthesized into allow
//!   rules.
//! - Target-specific validation reuses `compiler_host::validate_policy_for_target`
//!   (Native / WASI / WASI Preview 2 / WasmGC / Interpreter) with zero divergence.
use crate::{Project, lines::Lines, package};
use serde_json::{Map, Value, json};
use shiki_compiler::{compiler_host, stage2_detect, stage2_query};
use shiki_syntax::{Expr, ExprKind, Kind, Literal, Span, Statement, TUPLE};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::OnceLock,
};

const POLICY_SCHEMA: u32 = 1;
const VALID_TARGETS: &[&str] = &["interpreter", "native", "wasm", "wasm-gc", "wasip2"];

type PolicyError = (Option<String>, String);
type ModuleEffects = (Option<String>, Vec<String>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TargetKind {
    Interpreter,
    Native,
    Wasm,
    WasmGc,
    Wasip2,
}

impl TargetKind {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "interpreter" => Some(Self::Interpreter),
            "native" => Some(Self::Native),
            "wasm" => Some(Self::Wasm),
            "wasm-gc" => Some(Self::WasmGc),
            "wasip2" => Some(Self::Wasip2),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            Self::Native => "native",
            Self::Wasm => "wasm",
            Self::WasmGc => "wasm-gc",
            Self::Wasip2 => "wasip2",
        }
    }

    fn is_wasi_family(self) -> bool {
        matches!(self, Self::Wasm | Self::Wasip2)
    }

    fn is_wasip2(self) -> bool {
        matches!(self, Self::Wasip2)
    }

    /// Targets whose host resolves the names of `https_hosts` itself (ADR
    /// 0459 and ADR 0472).
    fn grants_https_hosts(self) -> bool {
        matches!(self, Self::Interpreter | Self::Native | Self::Wasip2)
    }

    fn clock_defaults_allowed(self) -> bool {
        matches!(self, Self::Interpreter)
    }

    fn supports_capability(self, cap: &str) -> bool {
        match self {
            Self::Interpreter => true,
            Self::WasmGc => matches!(
                cap,
                "console" | "clock" | "clock.sleep" | "effect.Clock" | "random" | "effect.Random"
            ),
            Self::Native => !matches!(cap, "unsafe.c_abs" | "unsafe.wit" | "unsafe.wit_apply"),
            Self::Wasm => matches!(
                cap,
                "console"
                    | "fs.read"
                    | "fs.create"
                    | "fs.modify"
                    | "fs.temp"
                    | "fs.handle"
                    | "env.get"
                    | "env.list"
                    | "system.platform"
                    | "clock"
                    | "clock.sleep"
                    | "random"
                    | "effect.FileSystem"
                    | "effect.Environment"
                    | "effect.Clock"
                    | "effect.Random"
            ),
            Self::Wasip2 => matches!(
                cap,
                "console"
                    | "fs.read"
                    | "fs.create"
                    | "fs.modify"
                    | "fs.temp"
                    | "fs.handle"
                    | "env.get"
                    | "env.list"
                    | "system.platform"
                    | "clock"
                    | "clock.sleep"
                    | "random"
                    | "network.connect"
                    | "network.tls"
                    | "network.dns"
                    | "network.udp"
                    | "network.handle"
                    | "effect.FileSystem"
                    | "effect.Environment"
                    | "effect.Clock"
                    | "effect.Random"
                    | "effect.Network"
            ),
        }
    }

    /// Operations that are statically unsupported on this target even when a
    /// related policy grant (e.g. `files`) is present (`compiler/wasi_host.shiki`).
    fn unsupported_operation_reason(self, op: &str, cap: &str) -> Option<String> {
        if self.is_wasip2() {
            match op {
                "Https.get"
                | "Https.request"
                | "Https.connect"
                | "Http2.connect"
                | "std.web.https"
                | "std.web.https_stream"
                | "std.web.client_https"
                | "std.web.client_https_at" => {
                    return Some(format!("{op}: WASI HTTP cannot pin an IP address"));
                }
                "Tcp.connect_tls" | "Http.listen" | "Http.protocol" | "Http.stream_accept"
                | "Http.stream_listen" | "Http.stream_end" => {
                    return Some(format!("{op} is not supported on wasip2"));
                }
                "std.web.respond_stream"
                | "std.web.respond_events"
                | "std.web.send_event"
                | "std.web.read_request"
                | "std.web.respond_whole" => return None,
                _ if op.strip_prefix("std.web.").is_some_and(|member| {
                    matches!(
                        member,
                        "http3"
                            | "listen_with"
                            | "listen_tls_with"
                            | "listen_stream"
                            | "listen_stream_tls"
                    ) || web_server_handle(member)
                }) =>
                {
                    return Some(format!("{op} is not supported on wasip2"));
                }
                _ => {}
            }
        }
        if self.is_wasi_family() {
            match op {
                "Fs.read_at" | "Fs.seek" | "Fs.position" | "Fs.write_at" => {
                    return Some("random file access is not implemented on WASI".to_owned());
                }
                "Process.run"
                | "Process.spawn"
                | "std.process.start"
                | "std.process.run"
                | "std.process.spawn"
                | "std.process.checked"
                | "std.process.wait"
                | "std.process.try_wait"
                | "std.process.kill" => {
                    return Some("WASI cannot start a process".to_owned());
                }
                "Signal.listen" | "Signal.next" => {
                    return Some("WASI delivers no signals".to_owned());
                }
                "Sys.hostname" => return Some("WASI has no host name".to_owned()),
                "Sys.pid" => return Some("WASI has no process identifier".to_owned()),
                "Sys.cwd" => {
                    return Some(
                        "WASI has no working directory; paths are relative to a granted root"
                            .to_owned(),
                    );
                }
                "Sys.home_dir" => return Some("WASI has no home directory".to_owned()),
                "Sys.temp_dir" => {
                    return Some(
                        "WASI has no system temporary directory; use Fs.create_temp_dir with files.temp"
                            .to_owned(),
                    );
                }
                "Cli.read_frame" => {
                    return Some("framed standard input is a compiler service".to_owned());
                }
                _ => {}
            }
        }
        if !self.supports_capability(cap) {
            if self.is_wasi_family()
                && !self.is_wasip2()
                && (cap.starts_with("network") || cap == "effect.Network")
            {
                return Some(format!(
                    "{op} is not supported on target '{}'; network requires --target wasip2",
                    self.as_str()
                ));
            }
            return Some(format!(
                "{op} is not supported on target '{}'",
                self.as_str()
            ));
        }
        None
    }
}

#[derive(Clone, Debug)]
struct Location {
    path: String,
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
}

impl Location {
    fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "line": self.line,
            "column": self.column,
            "endLine": self.end_line,
            "endColumn": self.end_column,
        })
    }

    fn format_short(&self) -> String {
        if self.line == 0 {
            self.path.clone()
        } else {
            format!("{}:{}:{}", self.path, self.line, self.column)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SpawnCallTarget {
    program: Option<String>,
    argv: Option<Vec<String>>,
    stdin_nonempty: Option<bool>,
    env: Option<BTreeMap<String, String>>,
    cwd: Option<String>,
}

impl SpawnCallTarget {
    fn is_fully_known(&self) -> bool {
        self.argv.is_some()
            && self.stdin_nonempty.is_some()
            && self.env.is_some()
            && self.cwd.is_some()
    }

    fn unknown_reason(&self) -> String {
        let mut parts = Vec::new();
        if self.argv.is_none() {
            parts.push("argv");
        }
        if self.stdin_nonempty.is_none() {
            parts.push("stdin");
        }
        if self.env.is_none() {
            parts.push("env");
        }
        if self.cwd.is_none() {
            parts.push("cwd");
        }
        format!("non-literal Process.spawn {}", parts.join(", "))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DnsCallTarget {
    host: Option<String>,
    port: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TargetValue {
    None,
    Literal(String),
    Pair(String, String),
    Command(Vec<String>),
    Spawn(SpawnCallTarget),
    Dns(DnsCallTarget),
    Unknown { reason: String },
}

impl TargetValue {
    fn is_unknown(&self) -> bool {
        match self {
            Self::Unknown { .. } => true,
            Self::Spawn(s) => !s.is_fully_known(),
            Self::Dns(d) => d.host.is_none() || d.port.is_none(),
            _ => false,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::None => json!({ "kind": "none" }),
            Self::Literal(v) => json!({ "kind": "literal", "value": v }),
            Self::Pair(a, b) => {
                json!({ "kind": "literal", "value": format!("{a}@{b}"), "primary": a, "secondary": b })
            }
            Self::Command(argv) => {
                json!({ "kind": "literal", "value": argv.join(" "), "argv": argv })
            }
            Self::Spawn(s) => {
                if s.is_fully_known() {
                    let argv = s.argv.as_ref().unwrap();
                    json!({
                        "kind": "literal",
                        "value": argv.join(" "),
                        "argv": argv,
                        "stdin": s.stdin_nonempty,
                        "env": s.env,
                        "cwd": s.cwd,
                    })
                } else {
                    json!({
                        "kind": "unknown",
                        "reason": s.unknown_reason(),
                        "argv": s.argv,
                        "stdin": s.stdin_nonempty,
                        "env": s.env,
                        "cwd": s.cwd,
                    })
                }
            }
            Self::Dns(d) => match (&d.host, d.port) {
                (Some(host), Some(port)) => {
                    json!({ "kind": "literal", "value": format!("{host}:{port}"), "host": host, "port": port })
                }
                (Some(host), None) => {
                    json!({ "kind": "unknown", "reason": "non-literal DNS port", "host": host })
                }
                (None, Some(port)) => {
                    json!({ "kind": "unknown", "reason": "non-literal DNS hostname", "port": port })
                }
                (None, None) => {
                    json!({ "kind": "unknown", "reason": "non-literal DNS hostname and port" })
                }
            },
            Self::Unknown { reason } => json!({ "kind": "unknown", "reason": reason }),
        }
    }

    fn display(&self) -> String {
        match self {
            Self::None => "-".to_owned(),
            Self::Literal(v) => format!("{v:?}"),
            Self::Pair(a, b) => format!("{a:?} ({b:?})"),
            Self::Command(argv) => format!("{argv:?}"),
            Self::Spawn(s) => {
                if s.is_fully_known() {
                    format!("{:?}", s.argv.as_ref().unwrap())
                } else {
                    format!("unknown ({})", s.unknown_reason())
                }
            }
            Self::Dns(d) => match (&d.host, d.port) {
                (Some(h), Some(p)) => format!("{h:?}:{p}"),
                (Some(h), None) => format!("unknown ({h:?}, non-literal port)"),
                (None, Some(p)) => format!("unknown (non-literal host, port {p})"),
                (None, None) => "unknown (non-literal host and port)".to_owned(),
            },
            Self::Unknown { reason } => format!("unknown ({reason})"),
        }
    }
}

#[derive(Clone, Debug)]
struct ModuleSource {
    package: String,
    path: String,
    source: String,
    is_dependency: bool,
}

#[derive(Clone, Debug)]
struct ModuleReport {
    package: String,
    path: String,
    module_name: Option<String>,
    declared_effects: Vec<String>,
    is_dependency: bool,
    /// True when this module uses `std.process.start/wait/try_wait/kill` whose
    /// internal `\0process` handle declares `FileSystem` without requiring a
    /// `files` grant (`host/jobs.rs:517`).
    uses_process_start_handle: bool,
}

#[derive(Clone, Debug)]
struct Requirement {
    capability: String,
    effect: String,
    operation: String,
    policy_fields: Vec<String>,
    target: TargetValue,
    package: String,
    is_dependency: bool,
    location: Location,
}

impl Requirement {
    fn to_json(&self) -> Value {
        json!({
            "capability": self.capability,
            "effect": self.effect,
            "operation": self.operation,
            "policyFields": self.policy_fields,
            "target": self.target.to_json(),
            "package": self.package,
            "isDependency": self.is_dependency,
            "location": self.location.to_json(),
        })
    }
}

struct AnalysisResult {
    entry: String,
    declared_effects: Vec<String>,
    modules: Vec<ModuleReport>,
    requirements: Vec<Requirement>,
}

#[derive(Clone, Debug)]
struct CheckError {
    kind: &'static str,
    capability: Option<String>,
    operation: Option<String>,
    target: Option<String>,
    message: String,
    package: Option<String>,
    location: Option<Location>,
}

impl CheckError {
    fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "capability": self.capability,
            "operation": self.operation,
            "target": self.target,
            "message": self.message,
            "package": self.package,
            "location": self.location.as_ref().map(Location::to_json),
        })
    }
}

#[derive(Clone, Debug)]
struct UnknownNotice {
    capability: String,
    operation: String,
    reason: String,
    message: String,
    package: String,
    location: Location,
}

impl UnknownNotice {
    fn to_json(&self) -> Value {
        json!({
            "capability": self.capability,
            "operation": self.operation,
            "reason": self.reason,
            "message": self.message,
            "package": self.package,
            "location": self.location.to_json(),
        })
    }
}

#[derive(Clone, Debug)]
struct UnusedGrant {
    grant: String,
    message: String,
}

impl UnusedGrant {
    fn to_json(&self) -> Value {
        json!({
            "grant": self.grant,
            "message": self.message,
        })
    }
}

/// Pre-scan argv to determine whether the caller asked for JSON output so even
/// usage errors (exit code 2) emit valid structured JSON without plain text.
pub(crate) fn wants_json(args: &[String]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--json" || arg == "--format=json" {
            return true;
        }
        if arg == "--format" && iter.next().is_some_and(|v| v == "json") {
            return true;
        }
    }
    false
}

pub(crate) fn usage_error(message: &str, json_mode: bool) -> ExitCode {
    policy_usage_error(message, json_mode)
}

fn policy_usage_error(message: &str, json_mode: bool) -> ExitCode {
    if json_mode {
        eprintln!(
            "{}",
            json!({
                "schemaVersion": POLICY_SCHEMA,
                "error": "usage",
                "message": message,
            })
        );
        ExitCode::from(2)
    } else {
        crate::usage_error(message)
    }
}

fn policy_runtime_error(
    command: &str,
    message: &str,
    path: Option<&str>,
    json_mode: bool,
) -> ExitCode {
    if json_mode {
        eprintln!(
            "{}",
            json!({
                "schemaVersion": POLICY_SCHEMA,
                "command": command,
                "ok": false,
                "error": "analysis",
                "path": path,
                "message": message,
            })
        );
    } else if let Some(p) = path {
        eprintln!("error: {p}: {message}");
    } else {
        eprintln!("error: {message}");
    }
    ExitCode::FAILURE
}

fn invalid_value(option: &str, value: Option<&str>, values: &[&str], json_mode: bool) -> ExitCode {
    let expected = shiki_syntax::suggest::one_of(values);
    let message = match value {
        Some(v) => format!("invalid value '{v}' for '{option}'; {expected}"),
        None => format!("missing value for '{option}'; {expected}"),
    };
    policy_usage_error(&message, json_mode)
}

fn invalid_target(value: Option<&str>, json_mode: bool) -> ExitCode {
    match value {
        Some(v) => policy_usage_error(&crate::target_message(v, VALID_TARGETS), json_mode),
        None => invalid_value("--target", None, VALID_TARGETS, json_mode),
    }
}

fn parse_format_value(value: Option<&str>, json_hint: bool) -> Result<bool, ExitCode> {
    match value {
        Some("json") => Ok(true),
        other => Err(invalid_value("--format", other, &["json"], json_hint)),
    }
}

pub(crate) fn command(args: &[String]) -> ExitCode {
    let json_hint = wants_json(args);
    let Some((sub, rest)) = args.split_first() else {
        return policy_usage_error(
            "missing subcommand for shiki policy; expected 'explain', 'check' or 'bundle'",
            json_hint,
        );
    };
    match sub.as_str() {
        "explain" => run_explain(rest),
        "check" => run_check(rest),
        "bundle" => run_bundle(rest),
        "init" => policy_usage_error(
            "shiki policy does not provide 'init' because capability allowlists cannot be safely auto-generated; use 'shiki policy explain' and 'shiki policy check'",
            json_hint,
        ),
        other => {
            let hint = shiki_syntax::suggest::did_you_mean(other, ["explain", "check", "bundle"]);
            policy_usage_error(
                &format!(
                    "unknown policy subcommand '{other}'{hint}; expected 'explain', 'check' or 'bundle'"
                ),
                json_hint,
            )
        }
    }
}

/// `shiki policy bundle --policy FILE [-o FILE]` (ADR 0474): write the policy
/// with the statements of its libraries, for programs that run without them.
fn run_bundle(args: &[String]) -> ExitCode {
    let mut policy: Option<&str> = None;
    let mut output: Option<&str> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag == "--policy" => (flag, Some(value)),
            _ => (arg.as_str(), None),
        };
        let slot = match flag {
            "--policy" => &mut policy,
            "-o" => &mut output,
            _ if flag.starts_with('-') => {
                let hint = shiki_syntax::suggest::did_you_mean(flag, ["--policy", "-o", "--help"]);
                return policy_usage_error(
                    &format!("unexpected option '{flag}' for shiki policy bundle{hint}"),
                    false,
                );
            }
            _ => {
                return policy_usage_error(
                    &format!("unexpected argument '{flag}' for shiki policy bundle"),
                    false,
                );
            }
        };
        if slot.is_some() {
            return policy_usage_error(&format!("duplicate option '{flag}'"), false);
        }
        let value = inline.or_else(|| iter.next().map(String::as_str));
        let Some(value) = value.filter(|v| !v.is_empty()) else {
            return policy_usage_error(&format!("missing value for '{flag}'"), false);
        };
        *slot = Some(value);
    }
    let Some(policy) = policy else {
        return policy_usage_error("shiki policy bundle requires --policy FILE", false);
    };
    let fail = |path: &str, message: &str| {
        policy_runtime_error("policy bundle", message, Some(path), false)
    };
    let text = match shiki_compiler::library_sql::bundle(policy) {
        Ok(text) => text,
        Err(e) => return fail(policy, &e),
    };
    let Some(output) = output else {
        print!("{text}");
        return ExitCode::SUCCESS;
    };
    // The names of the libraries are only in the source policy.
    let same = |a: &Path, b: &Path| matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    let (source, target) = (Path::new(policy), Path::new(output));
    if same(source, target) {
        return fail(
            output,
            "the output would replace the policy it is made from",
        );
    }
    if let Err(e) = package::write_output(target, text.as_bytes()) {
        return fail(output, &e);
    }
    let directory = |file: &Path| match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_owned(),
        _ => PathBuf::from("."),
    };
    if !same(&directory(source), &directory(target)) {
        eprintln!(
            "note: relative paths in a policy start at the directory of its file; {output} is in another directory than {policy}"
        );
    }
    ExitCode::SUCCESS
}

fn run_explain(args: &[String]) -> ExitCode {
    let json_hint = wants_json(args);
    let mut json_output = false;
    let mut format_seen = false;
    let mut path: Option<String> = None;
    let mut opts = package::Options::read_only_analysis();

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => json_output = true,
            "--format" => {
                if format_seen {
                    return policy_usage_error("duplicate option '--format'", json_hint);
                }
                format_seen = true;
                match parse_format_value(iter.next().map(String::as_str), json_hint) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            s if s.starts_with("--format=") => {
                if format_seen {
                    return policy_usage_error("duplicate option '--format'", json_hint);
                }
                format_seen = true;
                match parse_format_value(s.split_once('=').map(|(_, v)| v), json_hint) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            "--locked" => opts.locked = true,
            "--offline" => opts.offline = true,
            "--registry" => {
                let Some(dir) = iter.next().filter(|p| !p.is_empty() && !p.starts_with('-')) else {
                    return policy_usage_error("missing value for '--registry'", json_hint);
                };
                opts.registry = Some(PathBuf::from(dir));
            }
            s if s.starts_with("--registry=") => {
                let dir = s.split_once('=').unwrap().1;
                if dir.is_empty() {
                    return policy_usage_error("missing value for '--registry'", json_hint);
                }
                opts.registry = Some(PathBuf::from(dir));
            }
            s if s.starts_with('-') => {
                let hint = shiki_syntax::suggest::did_you_mean(
                    s,
                    [
                        "--json",
                        "--format",
                        "--locked",
                        "--offline",
                        "--registry",
                        "--help",
                    ],
                );
                return policy_usage_error(
                    &format!("unexpected option '{s}' for shiki policy explain{hint}"),
                    json_hint,
                );
            }
            other => {
                if path.is_some() {
                    return policy_usage_error(
                        &format!("unexpected argument '{other}' for shiki policy explain"),
                        json_hint,
                    );
                }
                path = Some(other.to_owned());
            }
        }
    }
    opts.json = json_output;

    let analysis = match analyze_target(path.as_deref(), &opts) {
        Ok(a) => a,
        Err((p, msg)) => {
            return policy_runtime_error("policy explain", &msg, p.as_deref(), json_output);
        }
    };

    if json_output {
        let unknowns: Vec<Value> = analysis
            .requirements
            .iter()
            .filter_map(|r| {
                let reason = match &r.target {
                    TargetValue::Unknown { reason } => Some(reason.clone()),
                    TargetValue::Spawn(s) if !s.is_fully_known() => Some(s.unknown_reason()),
                    TargetValue::Dns(d) if d.host.is_none() || d.port.is_none() => {
                        Some("non-literal DNS hostname or port".to_owned())
                    }
                    _ => None,
                }?;
                Some(json!({
                    "capability": r.capability,
                    "operation": r.operation,
                    "reason": reason,
                    "package": r.package,
                    "location": r.location.to_json(),
                }))
            })
            .collect();
        let deps = analysis
            .modules
            .iter()
            .filter(|m| m.is_dependency)
            .map(|m| m.package.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        let payload = json!({
            "schemaVersion": POLICY_SCHEMA,
            "command": "policy explain",
            "entry": analysis.entry,
            "failClosed": true,
            "declaredEffects": analysis.declared_effects,
            "modules": analysis.modules.iter().map(|m| json!({
                "package": m.package,
                "path": m.path,
                "moduleName": m.module_name,
                "declaredEffects": m.declared_effects,
                "isDependency": m.is_dependency,
            })).collect::<Vec<_>>(),
            "requirements": analysis.requirements.iter().map(Requirement::to_json).collect::<Vec<_>>(),
            "unknowns": unknowns,
            "summary": {
                "modules": analysis.modules.len(),
                "dependencies": deps,
                "requirements": analysis.requirements.len(),
                "unknownTargets": unknowns.len(),
            },
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
    } else {
        print_explain_text(&analysis);
    }

    ExitCode::SUCCESS
}

fn run_check(args: &[String]) -> ExitCode {
    let json_hint = wants_json(args);
    let mut json_output = false;
    let mut format_seen = false;
    let mut path: Option<String> = None;
    let mut policy_file: Option<String> = None;
    let mut target_name: Option<String> = None;
    let mut opts = package::Options::read_only_analysis();

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => json_output = true,
            "--format" => {
                if format_seen {
                    return policy_usage_error("duplicate option '--format'", json_hint);
                }
                format_seen = true;
                match parse_format_value(iter.next().map(String::as_str), json_hint) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            s if s.starts_with("--format=") => {
                if format_seen {
                    return policy_usage_error("duplicate option '--format'", json_hint);
                }
                format_seen = true;
                match parse_format_value(s.split_once('=').map(|(_, v)| v), json_hint) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            "--policy" => {
                if policy_file.is_some() {
                    return policy_usage_error("duplicate option '--policy'", json_hint);
                }
                let Some(file) = iter.next().filter(|p| !p.is_empty()) else {
                    return policy_usage_error("missing value for '--policy'", json_hint);
                };
                policy_file = Some(file.clone());
            }
            s if s.starts_with("--policy=") => {
                if policy_file.is_some() {
                    return policy_usage_error("duplicate option '--policy'", json_hint);
                }
                let file = s.split_once('=').unwrap().1;
                if file.is_empty() {
                    return policy_usage_error("missing value for '--policy'", json_hint);
                }
                policy_file = Some(file.to_owned());
            }
            "--target" => {
                if target_name.is_some() {
                    return policy_usage_error("duplicate option '--target'", json_hint);
                }
                let val = iter.next().map(String::as_str);
                if val.and_then(TargetKind::parse).is_none() {
                    return invalid_target(val, json_hint);
                }
                target_name = val.map(str::to_owned);
            }
            s if s.starts_with("--target=") => {
                if target_name.is_some() {
                    return policy_usage_error("duplicate option '--target'", json_hint);
                }
                let val = s.split_once('=').map(|(_, v)| v);
                if val.and_then(TargetKind::parse).is_none() {
                    return invalid_target(val, json_hint);
                }
                target_name = val.map(str::to_owned);
            }
            "--locked" => opts.locked = true,
            "--offline" => opts.offline = true,
            "--registry" => {
                let Some(dir) = iter.next().filter(|p| !p.is_empty() && !p.starts_with('-')) else {
                    return policy_usage_error("missing value for '--registry'", json_hint);
                };
                opts.registry = Some(PathBuf::from(dir));
            }
            s if s.starts_with("--registry=") => {
                let dir = s.split_once('=').unwrap().1;
                if dir.is_empty() {
                    return policy_usage_error("missing value for '--registry'", json_hint);
                }
                opts.registry = Some(PathBuf::from(dir));
            }
            s if s.starts_with('-') => {
                let hint = shiki_syntax::suggest::did_you_mean(
                    s,
                    [
                        "--policy",
                        "--target",
                        "--json",
                        "--format",
                        "--locked",
                        "--offline",
                        "--registry",
                        "--help",
                    ],
                );
                return policy_usage_error(
                    &format!("unexpected option '{s}' for shiki policy check{hint}"),
                    json_hint,
                );
            }
            other => {
                if path.is_some() {
                    return policy_usage_error(
                        &format!("unexpected argument '{other}' for shiki policy check"),
                        json_hint,
                    );
                }
                path = Some(other.to_owned());
            }
        }
    }
    opts.json = json_output;

    let Some(policy_path) = policy_file else {
        return policy_usage_error(
            "shiki policy check requires --policy FILE",
            json_hint || json_output,
        );
    };
    let target = target_name
        .as_deref()
        .and_then(TargetKind::parse)
        .unwrap_or(TargetKind::Interpreter);

    let mut analysis = match analyze_target(path.as_deref(), &opts) {
        Ok(a) => a,
        Err((p, msg)) => {
            return policy_runtime_error("policy check", &msg, p.as_deref(), json_output);
        }
    };

    for req in &mut analysis.requirements {
        if target.grants_https_hosts() && req.capability == "network.connect" {
            // Only wasip2 grants plain HTTP by hostname too (ADR 0459).
            req.policy_fields = web_fields(req, true)
                .iter()
                .filter(|f| target.is_wasip2() || **f != "http")
                .map(|s| (*s).to_owned())
                .collect();
        }
        if !target.is_wasip2() {
            if !target.grants_https_hosts() {
                req.policy_fields.retain(|f| f != "https_hosts");
            }
            // A native URL is resolved dynamically and may need DNS and
            // pinned TLS. It is never a literal socket address.
            // On those with hostname grants, one of them is enough.
            if req.operation.starts_with("std.web.fetch") {
                req.capability = "effect.Network".into();
                req.policy_fields = ["network", "dns", "tls"].map(String::from).into();
                if target.grants_https_hosts() {
                    req.policy_fields.push("https_hosts".into());
                }
                req.target = TargetValue::Unknown {
                    reason: "host-resolved URL".into(),
                };
            }
        }
    }

    // 1. Reuse the authoritative target-specific validator in compiler_host.rs.
    let target_validation =
        compiler_host::validate_policy_for_target(target.as_str(), &policy_path);
    let mut errors: Vec<CheckError> = Vec::new();
    let mut unknowns: Vec<UnknownNotice> = Vec::new();
    let mut unused_grants: Vec<UnusedGrant> = Vec::new();

    if let Err(ref msg) = target_validation {
        errors.push(CheckError {
            kind: "target_policy_invalid",
            capability: None,
            operation: None,
            target: None,
            message: msg.clone(),
            package: None,
            location: None,
        });
    }

    // 2. If the policy JSON can be decoded as a JSON object, also evaluate
    //    capability coverage, unknown targets, and unused/excess grants.
    if let Ok(bytes) = fs::read(&policy_path)
        && let Ok(Value::Object(raw_map)) = serde_json::from_slice::<Value>(&bytes)
    {
        let mut grants = PolicyGrants::from_json(&raw_map, target);
        grants.add_libraries(&raw_map, Path::new(&policy_path));
        evaluate_policy(
            &analysis,
            &grants,
            &raw_map,
            target,
            &mut errors,
            &mut unknowns,
            &mut unused_grants,
        );
    }

    let ok = errors.is_empty();
    if json_output {
        let payload = json!({
            "schemaVersion": POLICY_SCHEMA,
            "command": "policy check",
            "ok": ok,
            "entry": analysis.entry,
            "policy": policy_path,
            "target": target.as_str(),
            "targetValidation": {
                "ok": target_validation.is_ok(),
                "error": target_validation.as_ref().err(),
            },
            "declaredEffects": analysis.declared_effects,
            "requirements": analysis.requirements.iter().map(Requirement::to_json).collect::<Vec<_>>(),
            "errors": errors.iter().map(CheckError::to_json).collect::<Vec<_>>(),
            "unknowns": unknowns.iter().map(UnknownNotice::to_json).collect::<Vec<_>>(),
            "unusedGrants": unused_grants.iter().map(UnusedGrant::to_json).collect::<Vec<_>>(),
            "summary": {
                "errors": errors.len(),
                "unknowns": unknowns.len(),
                "unusedGrants": unused_grants.len(),
            },
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
    } else {
        print_check_text(
            &analysis,
            &policy_path,
            target,
            &target_validation,
            &errors,
            &unknowns,
            &unused_grants,
        );
    }

    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ============================================================================
// Source & Dependency Collection + Strictly Non-Executing `module-info` Query
// ============================================================================

fn open_policy_project(
    path: Option<&str>,
    opts: &package::Options,
) -> Result<Project, PolicyError> {
    match path {
        Some(p)
            if Path::new(p).is_file()
                && Path::new(p).file_name() != Some("shiki.toml".as_ref()) =>
        {
            crate::open_file(p, opts, "policy")
                .map_err(|e| (Some(e.file.display().to_string()), e.message))
        }
        Some(p) => {
            let p_path = Path::new(p);
            if !p_path.exists() {
                return Err((Some(p.to_owned()), "no such file or directory".to_owned()));
            }
            crate::open_project(Some(p), opts, "policy")
                .map_err(|e| (Some(e.file.display().to_string()), e.message))
        }
        None => crate::open_project(None, opts, "policy")
            .map_err(|e| (Some(e.file.display().to_string()), e.message)),
    }
}

fn package_label(project: &Project, id: usize) -> String {
    if id == 0 {
        if let Some(root) = project.package_root()
            && let Some(name) = package::manifest_name(&root)
        {
            return name;
        }
        return "root".to_owned();
    }
    if let Some(root) = project.packages[id].src.parent()
        && let Some(name) = package::manifest_name(root)
    {
        return name;
    }
    for pkg in &project.packages {
        if let Some((alias, _)) = pkg.deps.iter().find(|(_, dep_id)| **dep_id == id) {
            return alias.clone();
        }
    }
    format!("dep#{id}")
}

fn collect_project_modules(project: &Project) -> Result<(String, Vec<ModuleSource>), PolicyError> {
    let mut modules = Vec::new();
    let mut seen_keys = BTreeSet::new();
    let mut used_paths = BTreeSet::new();

    let entry_display = project.entry.display().to_string();

    if project.loose {
        let entry_src = fs::read_to_string(&project.entry)
            .map_err(|e| (Some(entry_display.clone()), e.to_string()))?;
        seen_keys.insert((0usize, entry_display.clone()));
        used_paths.insert(entry_display.clone());
        modules.push(ModuleSource {
            package: "root".to_owned(),
            path: entry_display.clone(),
            source: entry_src.clone(),
            is_dependency: false,
        });
        // Follow local non-stdlib imports transitively. Fail closed on import
        // parse errors or missing/unreadable imported modules!
        let parsed = crate::imports::parse_imports(&entry_src).map_err(|d| {
            (
                Some(entry_display.clone()),
                format!("failed to parse imports: {}", d.message),
            )
        })?;
        let mut pending: Vec<(String, String)> = parsed
            .into_iter()
            .map(|i| (entry_display.clone(), i.path))
            .collect();
        while let Some((from_path, imp)) = pending.pop() {
            let (pkg_id, module) = project.resolve(0, &imp);
            let file_path = project.module_file(pkg_id, &module);
            // Skip bundled stdlib modules unless overridden by a local file.
            if imp.starts_with("std.")
                && shiki_interpreter::standard_module(&imp).is_some()
                && !file_path.exists()
            {
                continue;
            }
            let key = (pkg_id, file_path.display().to_string());
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            let text = fs::read_to_string(&file_path).map_err(|e| {
                let err = project.not_found(pkg_id, &module, &file_path, e);
                (
                    Some(from_path.clone()),
                    format!("cannot read imported module '{imp}': {err}"),
                )
            })?;
            let nested = crate::imports::parse_imports(&text).map_err(|d| {
                (
                    Some(key.1.clone()),
                    format!("failed to parse imports: {}", d.message),
                )
            })?;
            pending.extend(nested.into_iter().map(|i| (key.1.clone(), i.path)));
            let unique_path = disambiguate_path(&mut used_paths, &key.1, pkg_id);
            modules.push(ModuleSource {
                package: package_label(project, pkg_id),
                path: unique_path,
                source: text,
                is_dependency: pkg_id != 0,
            });
        }
        return Ok((entry_display, modules));
    }

    // Package or directory: inspect all `.shiki` files in the root package
    // and every resolved dependency package.
    for (id, pkg) in project.packages.iter().enumerate() {
        let label = package_label(project, id);
        let is_dep = id != 0;
        if let Some(snapshot) = &pkg.snapshot {
            for (rel_key, text) in snapshot {
                if !rel_key.ends_with(".shiki") {
                    continue;
                }
                let raw_display = format!("{label}/{rel_key}");
                if !seen_keys.insert((id, raw_display.clone())) {
                    continue;
                }
                let display = disambiguate_path(&mut used_paths, &raw_display, id);
                modules.push(ModuleSource {
                    package: label.clone(),
                    path: display,
                    source: text.clone(),
                    is_dependency: is_dep,
                });
            }
        } else {
            let mut files = package::shiki_files(&pkg.src);
            if id == 0
                && project.source.is_none()
                && project.entry.is_file()
                && !files.contains(&project.entry)
            {
                files.insert(0, project.entry.clone());
            }
            for file in files {
                let raw_display = file.display().to_string();
                if !seen_keys.insert((id, raw_display.clone())) {
                    continue;
                }
                let text = fs::read_to_string(&file)
                    .map_err(|e| (Some(raw_display.clone()), e.to_string()))?;
                let display = disambiguate_path(&mut used_paths, &raw_display, id);
                modules.push(ModuleSource {
                    package: label.clone(),
                    path: display,
                    source: text,
                    is_dependency: is_dep,
                });
            }
        }
    }

    if modules.is_empty() {
        return Err((
            Some(entry_display),
            "no .shiki source files found to inspect".to_owned(),
        ));
    }

    Ok((entry_display, modules))
}

/// Ensure every module sent to Stage 2 `module-info` has a unique path string,
/// even when two locked packages share the same name/layout.
fn disambiguate_path(used: &mut BTreeSet<String>, candidate: &str, pkg_id: usize) -> String {
    if used.insert(candidate.to_owned()) {
        return candidate.to_owned();
    }
    let mut attempt = format!("#{pkg_id}:{candidate}");
    let mut n = 1usize;
    while !used.insert(attempt.clone()) {
        attempt = format!("#{pkg_id}_{n}:{candidate}");
        n += 1;
    }
    attempt
}

fn query_declared_effects(modules: &[ModuleSource]) -> Result<Vec<ModuleEffects>, PolicyError> {
    let query_inputs: Vec<(&str, &str)> = modules
        .iter()
        .map(|m| (m.path.as_str(), m.source.as_str()))
        .collect();

    match stage2_query::query_module_info(&query_inputs, &[]) {
        Ok(resp) => {
            let mut by_path: BTreeMap<&str, (Option<String>, Vec<String>)> = BTreeMap::new();
            for entry in resp.modules {
                let effects = entry
                    .declared_effects
                    .into_iter()
                    .filter(|e| shiki_syntax::EFFECTS.contains(&e.as_str()))
                    .collect();
                by_path.insert(
                    modules
                        .iter()
                        .find(|m| m.path == entry.path)
                        .map_or("", |m| m.path.as_str()),
                    (entry.module_name, effects),
                );
            }
            Ok(modules
                .iter()
                .map(|m| {
                    by_path
                        .remove(m.path.as_str())
                        .unwrap_or((None, Vec::new()))
                })
                .collect())
        }
        Err(stage2_query::QueryError::Diagnostic {
            path,
            code,
            message,
            span,
        }) => {
            let loc = modules
                .iter()
                .find(|m| m.path == path)
                .map(|m| {
                    let (line, col) = Lines::new(&m.source).line_column(span.start);
                    format!("{path}:{line}:{col}")
                })
                .unwrap_or_else(|| path.clone());
            Err((Some(loc), format!("[{code}] {message}")))
        }
        Err(stage2_query::QueryError::Transport(message)) => {
            Err((None, format!("Stage 2 module-info query failed: {message}")))
        }
        Err(stage2_query::QueryError::Unavailable) => {
            // Strictly fail-closed on Stage 2 / Phase 17 syntax when running
            // under a Stage 0-only build or `--frontend stage0`.
            let mut out = Vec::with_capacity(modules.len());
            for m in modules {
                if let Some(reason) =
                    stage2_detect::stage0_only_reason(&m.source, stage2_detect::Guidance::Syntax)
                {
                    return Err((
                        Some(m.path.clone()),
                        format!(
                            "uses Stage 2 syntax ({reason}), which requires the distributed Shiki CLI built with Stage 2 (not a Stage 0-only build)"
                        ),
                    ));
                }
                let info = shiki_syntax::module_info(&crate::host_source::seed_text(&m.source))
                    .map_err(|d| (Some(m.path.clone()), format!("[{}] {}", d.code, d.message)))?;
                let effects = info
                    .effects
                    .into_iter()
                    .filter(|e| shiki_syntax::EFFECTS.contains(&e.as_str()))
                    .collect();
                let module_name = shiki_syntax::parse_syntax(&m.source)
                    .ok()
                    .and_then(|p| p.module);
                out.push((module_name, effects));
            }
            Ok(out)
        }
    }
}

fn analyze_target(
    path: Option<&str>,
    opts: &package::Options,
) -> Result<AnalysisResult, PolicyError> {
    let project = open_policy_project(path, opts)?;
    let (entry, module_sources) = collect_project_modules(&project)?;
    let declared_per_module = query_declared_effects(&module_sources)?;

    let mut all_effects = BTreeSet::new();
    let mut module_reports = Vec::with_capacity(module_sources.len());
    let mut requirements = Vec::new();

    for (m, (module_name, declared_effects)) in module_sources.iter().zip(declared_per_module) {
        for eff in &declared_effects {
            all_effects.insert(eff.clone());
        }
        let uses_process_start_handle = extract_module_requirements(m, &mut requirements);
        module_reports.push(ModuleReport {
            package: m.package.clone(),
            path: m.path.clone(),
            module_name,
            declared_effects,
            is_dependency: m.is_dependency,
            uses_process_start_handle,
        });
    }

    // Fail-closed: if any policy-gated effect is declared in the project or
    // its dependencies without any direct host call or resolved stdlib wrapper
    // observed anywhere in the resolved sources (e.g. via a higher-order
    // effectful callback), emit an explicit `unknown`-target requirement.
    // Exception (ADR 0376, host/jobs.rs:517): `std.process.start/wait/try_wait/kill`
    // declare `FileSystem` solely for an internal `\0process` handle that needs
    // NO `files` grant!
    let observed_effects: BTreeSet<String> =
        requirements.iter().map(|r| r.effect.clone()).collect();
    let any_process_start_handle = module_reports.iter().any(|m| m.uses_process_start_handle);
    for mr in &module_reports {
        for eff in &mr.declared_effects {
            if eff == "FileSystem"
                && !observed_effects.contains("FileSystem")
                && any_process_start_handle
            {
                continue;
            }
            if !observed_effects.contains(eff)
                && let Some((cap, fields)) = fallback_effect_requirement(eff)
            {
                requirements.push(Requirement {
                    capability: cap.to_owned(),
                    effect: eff.clone(),
                    operation: format!("declared effect {eff}"),
                    policy_fields: fields.iter().map(|s| (*s).to_owned()).collect(),
                    target: TargetValue::Unknown {
                        reason: format!(
                            "declared effect {eff} without statically resolved direct host call"
                        ),
                    },
                    package: mr.package.clone(),
                    is_dependency: mr.is_dependency,
                    location: Location {
                        path: mr.path.clone(),
                        line: 1,
                        column: 1,
                        end_line: 1,
                        end_column: 1,
                    },
                });
            }
        }
    }

    // The target-independent explanation lists potential grants. Target
    // checks above narrow this to the selected transport and literal.
    for req in &mut requirements {
        if req.capability == "network.connect" {
            req.policy_fields = web_fields(req, false)
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
        }
    }
    Ok(AnalysisResult {
        entry,
        declared_effects: all_effects.into_iter().collect(),
        modules: module_reports,
        requirements,
    })
}

fn fallback_effect_requirement(effect: &str) -> Option<(&'static str, &'static [&'static str])> {
    match effect {
        "FileSystem" => Some((
            "effect.FileSystem",
            &["files", "read_root", "create_root", "modify_root"],
        )),
        "Network" => Some((
            "effect.Network",
            &[
                "network",
                "http",
                "https_hosts",
                "listen",
                "tcp_listen",
                "tls",
                "dns",
                "udp",
            ],
        )),
        "Environment" => Some(("effect.Environment", &["environment", "system"])),
        "Process" => Some((
            "effect.Process",
            &["processes", "spawns", "starts", "signals"],
        )),
        "Clock" => Some(("effect.Clock", &["clock"])),
        "Random" => Some(("effect.Random", &["random"])),
        "Database" => Some((
            "effect.Database",
            &["databases", "database", "sqlite", "event_store"],
        )),
        "LLM" => Some((
            "effect.LLM",
            &["ai", "ai_embed", "ai_rerank", "ai_stream", "ai_tools"],
        )),
        "Serial" => Some(("effect.Serial", &["serial_ports"])),
        "Unsafe" => Some((
            "effect.Unsafe",
            &["c_abs", "c_functions", "wit", "wit_modules"],
        )),
        _ => None,
    }
}

// ============================================================================
// Standard Library Import & Wrapper Resolution
// ============================================================================

#[derive(Default)]
struct StdImports {
    /// Local module alias -> standard module path (e.g. "fs" -> "std.fs").
    aliases: BTreeMap<String, String>,
    /// Braced imported function name -> (std module path, original function name).
    items: BTreeMap<String, (String, String)>,
}

impl StdImports {
    fn from_source(source: &str) -> Self {
        let mut out = Self::default();
        if let Ok(imports) = crate::imports::parse_imports(source) {
            for imp in imports {
                if !imp.path.starts_with("std.") {
                    continue;
                }
                if imp.names.is_empty() {
                    out.aliases.insert(imp.alias.text, imp.path);
                } else {
                    for name in imp.names {
                        out.items
                            .insert(name.text.clone(), (imp.path.clone(), name.text));
                    }
                }
            }
        }
        out
    }

    fn resolve_qualified(&self, alias: &str, member: &str) -> Option<(String, String)> {
        let std_mod = self.aliases.get(alias)?;
        Some((std_mod.clone(), member.to_owned()))
    }

    fn resolve_bare(&self, name: &str) -> Option<(String, String)> {
        self.items.get(name).cloned()
    }
}

type StdEffectsMap = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// Inspect bundled `std/*.shiki` modules once to know the declared effects of
/// any public stdlib function not already covered by our exact wrapper table.
fn std_function_effects(std_mod: &str, func_name: &str) -> Vec<String> {
    static CACHE: OnceLock<std::sync::Mutex<StdEffectsMap>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let funcs = guard.entry(std_mod.to_owned()).or_insert_with(|| {
        let mut map = BTreeMap::new();
        if let Some(src) = shiki_interpreter::standard_module(std_mod)
            && let Ok(prog) = shiki_syntax::parse_syntax(src)
        {
            for f in prog.functions {
                let effs: Vec<String> = f
                    .effects
                    .labels
                    .into_iter()
                    .filter(|e| shiki_syntax::EFFECTS.contains(&e.as_str()))
                    .collect();
                map.insert(f.name.text, effs);
            }
        }
        map
    });
    funcs.get(func_name).cloned().unwrap_or_default()
}

// WASI HTTP handlers cannot acquire server, exchange or upgrade handles.
// Keep this classification shared by wrapper discovery and target checking.
fn web_server_handle(member: &str) -> bool {
    matches!(
        member,
        "accept"
            | "respond"
            | "serve"
            | "serve_async"
            | "serve_concurrent"
            | "serve_until_signal"
            | "configure_server"
            | "remote_addr"
            | "accept_stream"
            | "read_request"
            | "respond_stream"
            | "respond_whole"
            | "respond_events"
            | "send_event"
            | "serve_stream"
            | "serve_stream_until_signal"
            | "upgrade_websocket"
            | "upgrade_websocket_with_headers"
            | "upgrade_stream_websocket"
            | "upgrade_stream_websocket_with_headers"
    )
}

/// Classification of a `std.*` wrapper call.
enum StdWrapperMatch {
    /// Maps directly to one or more exact host operation specs.
    Exact(Vec<OpSpec>),
    /// `std.process.start/wait/try_wait/kill`: uses `starts` grant and internal
    /// `\0process` handle (never requires `files`).
    ProcessStart { is_start: bool },
    /// `std.process.checked(path, argv)`: tries `spawns`, falls back to `processes`.
    ProcessChecked,
    /// Unknown/generic effectful stdlib function -> emit effect-level unknown
    /// requirements for each policy-gated effect it declares.
    DeclaredEffects(Vec<String>),
}

fn classify_std_wrapper(std_mod: &str, func: &str) -> Option<StdWrapperMatch> {
    use TargetExtractMode::*;
    let exact_one = |spec: OpSpec| Some(StdWrapperMatch::Exact(vec![spec]));
    match (std_mod, func) {
        // std.fs wrappers
        (
            "std.fs",
            "exists" | "metadata" | "is_file" | "is_dir" | "read_text" | "read_bytes" | "list"
            | "open_lines" | "open_lines_with" | "read_all_lines" | "open_reader" | "read_csv",
        ) => exact_one(OpSpec {
            capability: "fs.read",
            effect: "FileSystem",
            policy_fields: &["files.allow:read", "read_root"],
            target_mode: ArgString(0),
        }),
        (
            "std.fs",
            "write_text" | "write_bytes" | "create_dir" | "create_dir_all" | "create_writer",
        ) => exact_one(OpSpec {
            capability: "fs.create",
            effect: "FileSystem",
            policy_fields: &["files.allow:create", "create_root"],
            target_mode: ArgString(0),
        }),
        (
            "std.fs",
            "remove" | "append_text" | "append_writer" | "replace_text" | "replace_bytes",
        ) => exact_one(OpSpec {
            capability: "fs.modify",
            effect: "FileSystem",
            policy_fields: &["files.allow:modify", "modify_root"],
            target_mode: ArgString(0),
        }),
        ("std.fs", "rename") => exact_one(OpSpec {
            capability: "fs.modify",
            effect: "FileSystem",
            policy_fields: &["files.allow:modify", "modify_root"],
            target_mode: ArgPair(0, 1),
        }),
        ("std.fs", "create_temp_dir" | "create_temp_file" | "remove_temp") => exact_one(OpSpec {
            capability: "fs.temp",
            effect: "FileSystem",
            policy_fields: &["files.temp", "files.allow:create", "files.allow:modify"],
            target_mode: ArgString(0),
        }),
        ("std.fs", "next_line" | "close_lines") => exact_one(OpSpec {
            capability: "fs.handle",
            effect: "FileSystem",
            policy_fields: &[],
            target_mode: None,
        }),

        // std.process wrappers
        ("std.process", "start") => Some(StdWrapperMatch::ProcessStart { is_start: true }),
        ("std.process", "wait" | "try_wait" | "kill") => {
            Some(StdWrapperMatch::ProcessStart { is_start: false })
        }
        ("std.process", "spawn") => exact_one(OpSpec {
            capability: "process.spawn",
            effect: "Process",
            policy_fields: &["spawns"],
            target_mode: ProcessSpawn,
        }),
        ("std.process", "run") => exact_one(OpSpec {
            capability: "process.spawn",
            effect: "Process",
            policy_fields: &["spawns"],
            target_mode: AlwaysUnknown("std.process.Command builder"),
        }),
        ("std.process", "checked") => Some(StdWrapperMatch::ProcessChecked),

        // std.web wrappers
        ("std.web", "fetch" | "fetch_at" | "client_request" | "client_request_at") => {
            exact_one(OpSpec {
                capability: "network.connect",
                effect: "Network",
                policy_fields: &["network", "http", "https_hosts"],
                target_mode: ArgString(1),
            })
        }
        ("std.web", "client_https" | "client_https_at") => exact_one(OpSpec {
            capability: "network.tls",
            effect: "Network",
            policy_fields: &["network", "tls"],
            target_mode: ArgPair(1, 2),
        }),
        ("std.web", "request" | "request_stream") => exact_one(OpSpec {
            capability: "network.connect",
            effect: "Network",
            policy_fields: &["network", "http"],
            target_mode: ArgString(0),
        }),
        ("std.web", "https" | "https_stream") => exact_one(OpSpec {
            capability: "network.tls",
            effect: "Network",
            policy_fields: &["network", "tls"],
            target_mode: ArgPair(0, 1),
        }),
        ("std.web", "http3") => exact_one(OpSpec {
            capability: "network.http3",
            effect: "Network",
            policy_fields: &["http3", "network", "tls"],
            target_mode: ArgPair(0, 1),
        }),
        ("std.web", "listen_stream" | "listen_with") => exact_one(OpSpec {
            capability: "network.listen",
            effect: "Network",
            policy_fields: &["listen"],
            target_mode: ArgString(0),
        }),
        ("std.web", "listen_stream_tls" | "listen_tls_with") => exact_one(OpSpec {
            capability: "network.tls_listen",
            effect: "Network",
            policy_fields: &["listen", "tls_listen"],
            target_mode: ArgString(0),
        }),
        ("std.web", "serve_until_signal" | "serve_stream_until_signal") => {
            Some(StdWrapperMatch::Exact(vec![
                OpSpec {
                    capability: "network.handle",
                    effect: "Network",
                    policy_fields: &[],
                    target_mode: None,
                },
                OpSpec {
                    capability: "signals",
                    effect: "Process",
                    policy_fields: &["signals"],
                    target_mode: None,
                },
            ]))
        }
        ("std.web", member)
            if web_server_handle(member)
                || matches!(
                    member,
                    "send"
                        | "send_stream"
                        | "start_upload"
                        | "finish_upload"
                        | "upload"
                        | "abort_stream"
                        | "next_event"
                ) =>
        {
            exact_one(OpSpec {
                capability: "network.handle",
                effect: "Network",
                policy_fields: &[],
                target_mode: None,
            })
        }

        // std.email wrappers
        ("std.email", "send" | "send_raw") => exact_one(OpSpec {
            capability: "network.smtp",
            effect: "Network",
            policy_fields: &["smtp", "network"],
            target_mode: AlwaysUnknown("std.email.SmtpServer value"),
        }),

        // std.ulid & std.nanoid wrappers
        ("std.ulid", "new" | "next_monotonic") => Some(StdWrapperMatch::Exact(vec![
            OpSpec {
                capability: "clock",
                effect: "Clock",
                policy_fields: &["clock"],
                target_mode: None,
            },
            OpSpec {
                capability: "random",
                effect: "Random",
                policy_fields: &["random"],
                target_mode: None,
            },
        ])),
        ("std.nanoid", "new" | "with_alphabet") => exact_one(OpSpec {
            capability: "random",
            effect: "Random",
            policy_fields: &["random"],
            target_mode: None,
        }),

        // Fallback: dynamically inspect bundled stdlib signature for policy-gated effects!
        _ => {
            let effs: Vec<String> = std_function_effects(std_mod, func)
                .into_iter()
                .filter(|e| fallback_effect_requirement(e).is_some())
                .collect();
            if effs.is_empty() {
                Option::None
            } else {
                Some(StdWrapperMatch::DeclaredEffects(effs))
            }
        }
    }
}

// ============================================================================
// Static Host-Call Inspection (AST + Phase 17 Token Scanner)
// ============================================================================

struct OpSpec {
    capability: &'static str,
    effect: &'static str,
    policy_fields: &'static [&'static str],
    target_mode: TargetExtractMode,
}

#[derive(Clone, Copy)]
enum TargetExtractMode {
    None,
    ArgString(usize),
    ArgPair(usize, usize),
    ProcessArgv,
    ProcessSpawn,
    DnsResolve,
    StaticLiteral(&'static str),
    DbInStatement,
    AlwaysUnknown(&'static str),
}

fn classify_host_operation(op: &str) -> Option<OpSpec> {
    use TargetExtractMode::*;
    Some(match op {
        // Console (no JSON policy field required; tracked for explain visibility)
        "println" | "print" | "eprintln" | "Cli.args" | "Cli.exit" | "Cli.is_terminal"
        | "Cli.color" | "Cli.progress" | "Cli.stderr" | "Cli.stdin" | "Cli.read_line"
        | "Cli.read_frame" | "Io.stdin" | "Io.stdout" | "Io.stderr" => OpSpec {
            capability: "console",
            effect: "Console",
            policy_fields: &[],
            target_mode: None,
        },

        // FileSystem: read
        "Fs.read_text" | "Fs.read_bytes" | "Fs.lines" | "Fs.csv" | "Fs.list" | "Fs.exists"
        | "Fs.metadata" | "Fs.open_reader" => OpSpec {
            capability: "fs.read",
            effect: "FileSystem",
            policy_fields: &["files.allow:read", "read_root"],
            target_mode: ArgString(0),
        },
        // FileSystem: create
        "Fs.write_text" | "Fs.write_bytes" | "Fs.create_dir" | "Fs.create_writer" => OpSpec {
            capability: "fs.create",
            effect: "FileSystem",
            policy_fields: &["files.allow:create", "create_root"],
            target_mode: ArgString(0),
        },
        // FileSystem: modify
        "Fs.remove" | "Fs.append_text" | "Fs.append_writer" | "Fs.write_at" | "Fs.replace_text"
        | "Fs.replace_bytes" => OpSpec {
            capability: "fs.modify",
            effect: "FileSystem",
            policy_fields: &["files.allow:modify", "modify_root"],
            target_mode: ArgString(0),
        },
        "Fs.rename" => OpSpec {
            capability: "fs.modify",
            effect: "FileSystem",
            policy_fields: &["files.allow:modify", "modify_root"],
            target_mode: ArgPair(0, 1),
        },
        // FileSystem: temporary entries
        "Fs.create_temp_dir" | "Fs.create_temp_file" | "Fs.remove_temp" => OpSpec {
            capability: "fs.temp",
            effect: "FileSystem",
            policy_fields: &["files.temp", "files.allow:create", "files.allow:modify"],
            target_mode: ArgString(0),
        },
        // FileSystem: handle operations
        "Fs.next" | "Fs.close" | "Fs.next_record" | "Fs.close_records" | "Fs.read_at"
        | "Fs.seek" | "Fs.position" => OpSpec {
            capability: "fs.handle",
            effect: "FileSystem",
            policy_fields: &[],
            target_mode: None,
        },

        // Environment & System facts
        "Env.get" => OpSpec {
            capability: "env.get",
            effect: "Environment",
            policy_fields: &["environment"],
            target_mode: ArgString(0),
        },
        "Env.list" => OpSpec {
            capability: "env.list",
            effect: "Environment",
            policy_fields: &["environment"],
            target_mode: None,
        },
        "Sys.platform" => OpSpec {
            capability: "system.platform",
            effect: "Environment",
            policy_fields: &["system"],
            target_mode: StaticLiteral("platform"),
        },
        "Sys.hostname" => OpSpec {
            capability: "system.hostname",
            effect: "Environment",
            policy_fields: &["system"],
            target_mode: StaticLiteral("hostname"),
        },
        "Sys.cwd" => OpSpec {
            capability: "system.cwd",
            effect: "Environment",
            policy_fields: &["system"],
            target_mode: StaticLiteral("cwd"),
        },
        "Sys.temp_dir" => OpSpec {
            capability: "system.temp_dir",
            effect: "Environment",
            policy_fields: &["system"],
            target_mode: StaticLiteral("temp_dir"),
        },
        "Sys.pid" => OpSpec {
            capability: "system.pid",
            effect: "Environment",
            policy_fields: &["system"],
            target_mode: StaticLiteral("pid"),
        },
        "Sys.home_dir" => OpSpec {
            capability: "system.home_dir",
            effect: "Environment",
            policy_fields: &["system"],
            target_mode: StaticLiteral("home_dir"),
        },

        // Clock & Random
        "Clock.now_millis" | "Clock.monotonic_nanos" => OpSpec {
            capability: "clock",
            effect: "Clock",
            policy_fields: &["clock"],
            target_mode: None,
        },
        "Task.sleep" => OpSpec {
            capability: "clock.sleep",
            effect: "Clock",
            policy_fields: &["timeout_ms"],
            target_mode: None,
        },
        "Random.bytes" | "Uuid.v4" => OpSpec {
            capability: "random",
            effect: "Random",
            policy_fields: &["random"],
            target_mode: None,
        },

        // Network: outbound connect / HTTP / TCP / WebSocket / RPC
        "Http.get" | "Http.post" | "Http.request" | "Http.connect" | "Tcp.exchange"
        | "Tcp.connect" | "WebSocket.exchange" | "WebSocket.connect" | "Rpc.call"
        | "Rpc.call_int" | "Rpc.call_json" => OpSpec {
            capability: "network.connect",
            effect: "Network",
            policy_fields: &["network", "http"],
            target_mode: ArgString(0),
        },
        // Network: TLS outbound
        "Https.get"
        | "Https.request"
        | "Https.connect"
        | "Http2.connect"
        | "Tcp.connect_tls"
        | "WebSocket.connect_tls" => OpSpec {
            capability: "network.tls",
            effect: "Network",
            policy_fields: &["network", "tls"],
            target_mode: ArgPair(0, 1),
        },
        "Http3.request" => OpSpec {
            capability: "network.http3",
            effect: "Network",
            policy_fields: &["http3", "network", "tls"],
            target_mode: ArgPair(0, 1),
        },
        "Dns.resolve" => OpSpec {
            capability: "network.dns",
            effect: "Network",
            policy_fields: &["dns", "network"],
            target_mode: DnsResolve,
        },
        "Http.listen" | "Http.stream_listen" | "Http.serve_once" | "WebSocket.accept" => OpSpec {
            capability: "network.listen",
            effect: "Network",
            policy_fields: &["listen"],
            target_mode: ArgString(0),
        },
        "Https.listen" | "Https.stream_listen" | "WebSocket.accept_tls" => OpSpec {
            capability: "network.tls_listen",
            effect: "Network",
            policy_fields: &["listen", "tls_listen"],
            target_mode: ArgString(0),
        },
        "Tcp.listen" => OpSpec {
            capability: "network.tcp_listen",
            effect: "Network",
            policy_fields: &["tcp_listen"],
            target_mode: ArgString(0),
        },
        "Udp.bind" => OpSpec {
            capability: "network.udp",
            effect: "Network",
            policy_fields: &["udp"],
            target_mode: ArgString(0),
        },
        "Udp.send_to" => OpSpec {
            capability: "network.udp",
            effect: "Network",
            policy_fields: &["udp"],
            target_mode: ArgString(1),
        },
        "WebRtc.loopback" | "WebRtc.loopback_bytes" => OpSpec {
            capability: "network.webrtc",
            effect: "Network",
            policy_fields: &["webrtc"],
            target_mode: ArgPair(0, 1),
        },
        "Smtp.send" => OpSpec {
            capability: "network.smtp",
            effect: "Network",
            policy_fields: &["smtp", "network"],
            target_mode: ArgPair(0, 1),
        },
        "Http.send"
        | "Http.protocol"
        | "Http.disconnect"
        | "Http.accept"
        | "Http.respond"
        | "Http.close"
        | "Http.shutdown"
        | "Http.drain"
        | "Http.worker_limit"
        | "Http.while_open"
        | "Http.stream_accept"
        | "Http.stream_send"
        | "Http.stream_start"
        | "Http.stream_finish"
        | "Http.stream_respond"
        | "Http.stream_end"
        | "Http.stream_abort"
        | "Tcp.read"
        | "Tcp.read_exact"
        | "Tcp.write"
        | "Tcp.send"
        | "Tcp.send_text"
        | "Tcp.send_binary"
        | "Tcp.recv"
        | "Tcp.recv_text"
        | "Tcp.recv_binary"
        | "Tcp.chunks"
        | "Tcp.next"
        | "Tcp.close"
        | "WebSocket.send"
        | "WebSocket.send_text"
        | "WebSocket.send_binary"
        | "WebSocket.recv"
        | "WebSocket.recv_text"
        | "WebSocket.recv_binary"
        | "WebSocket.messages"
        | "WebSocket.next"
        | "WebSocket.close"
        | "Udp.recv_from"
        | "Udp.local_address"
        | "Udp.close" => OpSpec {
            capability: "network.handle",
            effect: "Network",
            policy_fields: &[],
            target_mode: None,
        },

        // Process & Signals (disjoint `processes` vs `spawns` per host/process.rs:1)
        "Process.run" => OpSpec {
            capability: "process.run",
            effect: "Process",
            policy_fields: &["processes"],
            target_mode: ProcessArgv,
        },
        "Process.spawn" => OpSpec {
            capability: "process.spawn",
            effect: "Process",
            policy_fields: &["spawns"],
            target_mode: ProcessSpawn,
        },
        "Signal.listen" | "Signal.next" => OpSpec {
            capability: "signals",
            effect: "Process",
            policy_fields: &["signals"],
            target_mode: None,
        },

        // Database & EventStore
        "Db.query" | "Db.execute" => OpSpec {
            capability: "db.statement",
            effect: "Database",
            policy_fields: &["databases"],
            target_mode: ArgPair(0, 1),
        },
        "Db.query_in" | "Db.execute_in" => OpSpec {
            capability: "db.statement",
            effect: "Database",
            policy_fields: &["databases"],
            target_mode: DbInStatement,
        },
        "Db.begin" => OpSpec {
            capability: "db.connect",
            effect: "Database",
            policy_fields: &["databases"],
            target_mode: ArgString(0),
        },
        "Db.commit" | "Db.rollback" => OpSpec {
            capability: "db.handle",
            effect: "Database",
            policy_fields: &["databases"],
            target_mode: None,
        },
        "Sql.query" | "Sql.query_int" | "Sql.query_params" => OpSpec {
            capability: "db.sqlite",
            effect: "Database",
            policy_fields: &["sqlite"],
            target_mode: ArgString(0),
        },
        "Sql.transaction" | "Sql.transaction_params" => OpSpec {
            capability: "db.database",
            effect: "Database",
            policy_fields: &["database"],
            target_mode: ArgString(0),
        },
        "EventStore.append"
        | "EventStore.read"
        | "EventStore.subscribe"
        | "EventStore.load"
        | "EventStore.save"
        | "EventStore.put"
        | "EventStore.get"
        | "EventStore.keys"
        | "EventStore.remove" => OpSpec {
            capability: "db.event_store",
            effect: "Database",
            policy_fields: &["event_store"],
            target_mode: ArgString(0),
        },

        // LLM / AI
        "Ai.generate" | "Ai.generate_int" | "Ai.chat" => OpSpec {
            capability: "ai.generate",
            effect: "LLM",
            policy_fields: &["ai", "network"],
            target_mode: None,
        },
        "Ai.embed" | "Ai.embed_batch" => OpSpec {
            capability: "ai.embed",
            effect: "LLM",
            policy_fields: &["ai_embed", "network"],
            target_mode: None,
        },
        "Ai.rerank" => OpSpec {
            capability: "ai.rerank",
            effect: "LLM",
            policy_fields: &["ai_rerank", "network"],
            target_mode: None,
        },
        "Ai.stream" | "Ai.next" | "Ai.cancel" => OpSpec {
            capability: "ai.stream",
            effect: "LLM",
            policy_fields: &["ai_stream", "network"],
            target_mode: None,
        },
        "Ai.tool" => OpSpec {
            capability: "ai.tools",
            effect: "LLM",
            policy_fields: &["ai_tools", "network"],
            target_mode: ArgString(0),
        },

        // Serial
        "Serial.open" | "Serial.open_with" => OpSpec {
            capability: "serial",
            effect: "Serial",
            policy_fields: &["serial_ports"],
            target_mode: ArgString(0),
        },
        "Serial.read" | "Serial.write" | "Serial.close" => OpSpec {
            capability: "serial.handle",
            effect: "Serial",
            policy_fields: &["serial_ports"],
            target_mode: None,
        },

        // Unsafe / FFI / WIT
        "C.abs" => OpSpec {
            capability: "unsafe.c_abs",
            effect: "Unsafe",
            policy_fields: &["c_abs"],
            target_mode: None,
        },
        "Wit.call" | "Wit.call_unit" => OpSpec {
            capability: "unsafe.wit",
            effect: "Unsafe",
            policy_fields: &["wit_modules"],
            target_mode: ArgString(0),
        },
        "Wit.apply" => OpSpec {
            capability: "unsafe.wit_apply",
            effect: "Unsafe",
            policy_fields: &["wit"],
            target_mode: None,
        },

        _ => return Option::None,
    })
}

/// Exact match with `crates/shiki-interpreter/src/check/effects.rs:7-25`.
fn host_handler_substitutions(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "Fs.handle_read" => Some(&["Fs.read_text"]),
        "Fs.handle_read_bytes" => Some(&["Fs.read_bytes"]),
        "Http.handle" => Some(&["Http.get"]),
        "Http.handle_request" => Some(&["Http.request"]),
        "Random.handle" => Some(&["Random.bytes", "Uuid.v4"]),
        "Clock.handle" => Some(&["Clock.now_millis", "Clock.monotonic_nanos", "Task.sleep"]),
        "Db.handle" => Some(&["Db"]),
        "Console.capture" | "Console.handle" => Some(&["println", "print", "eprintln"]),
        _ => None,
    }
}

fn handler_covers(active: &[&str], op: &str) -> bool {
    active.contains(&op) || (active.contains(&"Db") && op.starts_with("Db.") && op != "Db.handle")
}

fn is_sync_console_handler(name: &str) -> bool {
    matches!(name, "Console.capture" | "Console.handle")
}

fn make_location(path: &str, lines: &Lines<'_>, start: usize, end: usize) -> Location {
    let (line, column) = lines.line_column(start);
    let (end_line, end_column) = lines.line_column(end.max(start));
    Location {
        path: path.to_owned(),
        line,
        column,
        end_line,
        end_column,
    }
}

/// Returns `true` if the module calls `std.process.start/wait/try_wait/kill`.
fn extract_module_requirements(module: &ModuleSource, out: &mut Vec<Requirement>) -> bool {
    let lines = Lines::new(&module.source);
    let std_imports = StdImports::from_source(&module.source);
    let mut uses_process_start_handle = false;

    // Strictly non-executing parse (`parse_syntax` never evaluates comptime
    // blocks or expands macros). When Phase 17 syntax is present, Stage 2's
    // `module-info` has already validated the syntax, so we run our Phase-17
    // capable token scanner instead of failing or falling back to execution.
    if let Ok(program) = shiki_syntax::parse_syntax(&module.source) {
        let mut ctx = ExtractCtx {
            module,
            lines: &lines,
            std_imports: &std_imports,
            out,
            uses_process_start_handle: &mut uses_process_start_handle,
        };
        for f in &program.functions {
            if f.extern_c {
                ctx.out.push(Requirement {
                    capability: "unsafe.c_functions".to_owned(),
                    effect: "Unsafe".to_owned(),
                    operation: format!("extern \"C\" fn {}", f.name.text),
                    policy_fields: vec!["c_functions".to_owned()],
                    target: TargetValue::Literal(f.name.text.clone()),
                    package: module.package.clone(),
                    is_dependency: module.is_dependency,
                    location: make_location(
                        &module.path,
                        &lines,
                        f.name.span.start,
                        f.name.span.end,
                    ),
                });
                continue;
            }
            walk_expr(&f.body, &[], &mut ctx);
        }
        for imp in &program.impls {
            for m in &imp.methods {
                walk_expr(&m.body, &[], &mut ctx);
            }
        }
        for tr in program.traits.iter().chain(&program.templates) {
            for d in &tr.defaults {
                walk_expr(&d.body, &[], &mut ctx);
            }
        }
    } else {
        let mut ctx = ExtractCtx {
            module,
            lines: &lines,
            std_imports: &std_imports,
            out,
            uses_process_start_handle: &mut uses_process_start_handle,
        };
        scan_tokens_for_requirements(&mut ctx);
    }

    uses_process_start_handle
}

struct ExtractCtx<'a> {
    module: &'a ModuleSource,
    lines: &'a Lines<'a>,
    std_imports: &'a StdImports,
    out: &'a mut Vec<Requirement>,
    uses_process_start_handle: &'a mut bool,
}

fn expr_string_literal(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Lit(Literal::String(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn expr_int_literal(e: &Expr) -> Option<i64> {
    match &e.kind {
        ExprKind::Lit(Literal::Int(n)) => Some(*n),
        ExprKind::Unary(op, inner) if op == "-" => {
            expr_int_literal(inner).and_then(i64::checked_neg)
        }
        _ => None,
    }
}

fn expr_string_array(e: &Expr) -> Option<Vec<String>> {
    let ExprKind::Array(items) = &e.kind else {
        return None;
    };
    items.iter().map(expr_string_literal).collect()
}

fn expr_env_pairs(e: &Expr) -> Option<BTreeMap<String, String>> {
    let ExprKind::Array(items) = &e.kind else {
        return None;
    };
    let mut map = BTreeMap::new();
    for item in items {
        let ExprKind::Call(callee, pair) = &item.kind else {
            return None;
        };
        if callee.name.text != TUPLE || pair.len() != 2 {
            return None;
        }
        let k = expr_string_literal(&pair[0])?;
        let v = expr_string_literal(&pair[1])?;
        map.insert(k, v);
    }
    Some(map)
}

fn extract_ast_target(mode: TargetExtractMode, args: &[Expr]) -> TargetValue {
    match mode {
        TargetExtractMode::None => TargetValue::None,
        TargetExtractMode::StaticLiteral(s) => TargetValue::Literal(s.to_owned()),
        TargetExtractMode::AlwaysUnknown(reason) => TargetValue::Unknown {
            reason: reason.to_owned(),
        },
        TargetExtractMode::ArgString(idx) => match args.get(idx).and_then(expr_string_literal) {
            Some(s) => TargetValue::Literal(s),
            None => TargetValue::Unknown {
                reason: "non-literal expression".to_owned(),
            },
        },
        TargetExtractMode::ArgPair(i, j) => {
            match (
                args.get(i).and_then(expr_string_literal),
                args.get(j).and_then(expr_string_literal),
            ) {
                (Some(a), Some(b)) => TargetValue::Pair(a, b),
                _ => TargetValue::Unknown {
                    reason: "non-literal expression".to_owned(),
                },
            }
        }
        TargetExtractMode::DbInStatement => match args.get(1).and_then(expr_string_literal) {
            Some(stmt) => TargetValue::Pair("*".to_owned(), stmt),
            None => TargetValue::Unknown {
                reason: "non-literal statement expression".to_owned(),
            },
        },
        TargetExtractMode::DnsResolve => TargetValue::Dns(DnsCallTarget {
            host: args.first().and_then(expr_string_literal),
            port: args.get(1).and_then(expr_int_literal),
        }),
        TargetExtractMode::ProcessArgv => {
            let Some(prog) = args.first().and_then(expr_string_literal) else {
                return TargetValue::Unknown {
                    reason: "dynamic command program".to_owned(),
                };
            };
            let Some(rest) = args.get(1).and_then(expr_string_array) else {
                return TargetValue::Unknown {
                    reason: "dynamic command arguments".to_owned(),
                };
            };
            let mut argv = Vec::with_capacity(1 + rest.len());
            argv.push(prog);
            argv.extend(rest);
            TargetValue::Command(argv)
        }
        TargetExtractMode::ProcessSpawn => {
            let program = args.first().and_then(expr_string_literal);
            let argv = match (&program, args.get(1).and_then(expr_string_array)) {
                (Some(p), Some(rest)) => {
                    let mut full = Vec::with_capacity(1 + rest.len());
                    full.push(p.clone());
                    full.extend(rest);
                    Some(full)
                }
                _ => None,
            };
            let stdin_nonempty = args
                .get(2)
                .and_then(expr_string_literal)
                .map(|s| !s.is_empty());
            let env = args.get(3).and_then(expr_env_pairs);
            let cwd = args.get(4).and_then(expr_string_literal);
            TargetValue::Spawn(SpawnCallTarget {
                program,
                argv,
                stdin_nonempty,
                env,
                cwd,
            })
        }
    }
}

fn emit_std_wrapper_ast(
    std_mod: &str,
    func: &str,
    span: Span,
    args: &[Expr],
    ctx: &mut ExtractCtx<'_>,
) {
    let Some(matched) = classify_std_wrapper(std_mod, func) else {
        return;
    };
    let op_label = format!("{std_mod}.{func}");
    let loc = make_location(&ctx.module.path, ctx.lines, span.start, span.end);
    match matched {
        StdWrapperMatch::Exact(specs) => {
            for spec in specs {
                let target = extract_ast_target(spec.target_mode, args);
                ctx.out.push(Requirement {
                    capability: spec.capability.to_owned(),
                    effect: spec.effect.to_owned(),
                    operation: op_label.clone(),
                    policy_fields: spec.policy_fields.iter().map(|s| (*s).to_owned()).collect(),
                    target,
                    package: ctx.module.package.clone(),
                    is_dependency: ctx.module.is_dependency,
                    location: loc.clone(),
                });
            }
        }
        StdWrapperMatch::ProcessStart { is_start } => {
            *ctx.uses_process_start_handle = true;
            ctx.out.push(Requirement {
                capability: if is_start {
                    "process.start".to_owned()
                } else {
                    "process.start_handle".to_owned()
                },
                effect: "Process".to_owned(),
                operation: op_label,
                policy_fields: vec!["starts".to_owned()],
                target: if is_start {
                    TargetValue::Unknown {
                        reason: "std.process.Command / Redirect value".to_owned(),
                    }
                } else {
                    TargetValue::None
                },
                package: ctx.module.package.clone(),
                is_dependency: ctx.module.is_dependency,
                location: loc,
            });
        }
        StdWrapperMatch::ProcessChecked => {
            let target = extract_ast_target(TargetExtractMode::ProcessArgv, args);
            ctx.out.push(Requirement {
                capability: "process.checked".to_owned(),
                effect: "Process".to_owned(),
                operation: op_label,
                policy_fields: vec!["spawns".to_owned(), "processes".to_owned()],
                target,
                package: ctx.module.package.clone(),
                is_dependency: ctx.module.is_dependency,
                location: loc,
            });
        }
        StdWrapperMatch::DeclaredEffects(effs) => {
            for eff in effs {
                if let Some((cap, fields)) = fallback_effect_requirement(&eff) {
                    ctx.out.push(Requirement {
                        capability: cap.to_owned(),
                        effect: eff,
                        operation: op_label.clone(),
                        policy_fields: fields.iter().map(|s| (*s).to_owned()).collect(),
                        target: TargetValue::Unknown {
                            reason: format!("std library wrapper call ({op_label})"),
                        },
                        package: ctx.module.package.clone(),
                        is_dependency: ctx.module.is_dependency,
                        location: loc.clone(),
                    });
                }
            }
        }
    }
}

fn record_ast_call_only(
    op_name: &str,
    span: Span,
    args: &[Expr],
    active_handlers: &[&str],
    ctx: &mut ExtractCtx<'_>,
) {
    if handler_covers(active_handlers, op_name) {
        return;
    }
    if let Some(spec) = classify_host_operation(op_name) {
        let target = extract_ast_target(spec.target_mode, args);
        ctx.out.push(Requirement {
            capability: spec.capability.to_owned(),
            effect: spec.effect.to_owned(),
            operation: op_name.to_owned(),
            policy_fields: spec.policy_fields.iter().map(|s| (*s).to_owned()).collect(),
            target,
            package: ctx.module.package.clone(),
            is_dependency: ctx.module.is_dependency,
            location: make_location(&ctx.module.path, ctx.lines, span.start, span.end),
        });
        return;
    }
    if let Some((alias, member)) = op_name.split_once('.').or_else(|| op_name.split_once("::")) {
        if let Some((std_mod, func)) = ctx.std_imports.resolve_qualified(alias, member) {
            emit_std_wrapper_ast(&std_mod, &func, span, args, ctx);
        }
    } else if let Some((std_mod, func)) = ctx.std_imports.resolve_bare(op_name) {
        emit_std_wrapper_ast(&std_mod, &func, span, args, ctx);
    }
}

/// Walk the lazy task expression passed as arg 0 to an async host handler
/// (`Fs.handle_read`, `Http.handle`, `Db.handle`, `Clock.handle`, `Random.handle`).
///
/// Matches `eval/tasks.rs` semantics:
/// - Arguments to a call inside a handler are evaluated EAGERLY BEFORE the
///   handler is installed, so they MUST be walked with empty `active_handlers`.
/// - Only the lazy task call itself (and tasks directly composed through
///   nested handlers, `Task.join`/`zip`/`select`, or arg 1 of `Task.timeout` /
///   `Mutex.with` / `Semaphore.with` / `Http.while_open`) is discharged!
fn walk_handled_task_expr(e: &Expr, active_handlers: &[&str], ctx: &mut ExtractCtx<'_>) {
    let call_parts: Option<(String, &[Expr])> = match &e.kind {
        ExprKind::Call(callee, args) => Some((callee.name.text.clone(), args.as_slice())),
        ExprKind::Method(recv, method, args) => match &recv.kind {
            ExprKind::Var(ns) => Some((format!("{}.{}", ns.text, method.text), args.as_slice())),
            _ => None,
        },
        _ => None,
    };

    if let Some((op_name, args)) = call_parts {
        if let Some(more) = host_handler_substitutions(&op_name) {
            let mut next: Vec<&str> = active_handlers.to_vec();
            next.extend_from_slice(more);
            if let Some(first) = args.first() {
                if is_sync_console_handler(&op_name) {
                    walk_sync_handler_thunk(first, &next, ctx);
                } else {
                    walk_handled_task_expr(first, &next, ctx);
                }
            }
            for rest in args.iter().skip(1) {
                walk_expr(rest, &[], ctx);
            }
            return;
        }
        if matches!(op_name.as_str(), "Task.join" | "Task.zip" | "Task.select") {
            for arg in args {
                walk_handled_task_expr(arg, active_handlers, ctx);
            }
            return;
        }
        if matches!(
            op_name.as_str(),
            "Task.timeout" | "Mutex.with" | "Semaphore.with" | "Http.while_open"
        ) {
            if let Some(first) = args.first() {
                walk_expr(first, &[], ctx);
            }
            if let Some(second) = args.get(1) {
                walk_handled_task_expr(second, active_handlers, ctx);
            }
            for extra in args.iter().skip(2) {
                walk_expr(extra, &[], ctx);
            }
            return;
        }
        // Concrete call: only the call itself is subject to `active_handlers`;
        // its arguments are evaluated eagerly BEFORE the handler runs!
        record_ast_call_only(&op_name, e.span, args, active_handlers, ctx);
        for arg in args {
            walk_expr(arg, &[], ctx);
        }
        return;
    }

    // Anything else (blocks, awaits, variables, etc.) runs eagerly.
    walk_expr(e, &[], ctx);
}

fn walk_sync_handler_thunk(e: &Expr, active_handlers: &[&str], ctx: &mut ExtractCtx<'_>) {
    match &e.kind {
        ExprKind::Closure(c) => walk_expr(&c.body, active_handlers, ctx),
        _ => walk_expr(e, &[], ctx),
    }
}

fn walk_expr(e: &Expr, sync_handlers: &[&str], ctx: &mut ExtractCtx<'_>) {
    use ExprKind::*;
    match &e.kind {
        Call(callee, args) => {
            let op_name = callee.name.text.as_str();
            if let Some(handled) = host_handler_substitutions(op_name) {
                if let Some(first) = args.first() {
                    if is_sync_console_handler(op_name) {
                        let mut next: Vec<&str> = sync_handlers.to_vec();
                        next.extend_from_slice(handled);
                        walk_sync_handler_thunk(first, &next, ctx);
                    } else {
                        walk_handled_task_expr(first, handled, ctx);
                    }
                }
                for rest in args.iter().skip(1) {
                    walk_expr(rest, sync_handlers, ctx);
                }
                return;
            }
            record_ast_call_only(op_name, e.span, args, sync_handlers, ctx);
            for arg in args {
                walk_expr(arg, sync_handlers, ctx);
            }
        }
        Method(recv, method, args) => {
            if let Var(ns) = &recv.kind {
                let op_name = format!("{}.{}", ns.text, method.text);
                if let Some(handled) = host_handler_substitutions(&op_name) {
                    if let Some(first) = args.first() {
                        if is_sync_console_handler(&op_name) {
                            let mut next: Vec<&str> = sync_handlers.to_vec();
                            next.extend_from_slice(handled);
                            walk_sync_handler_thunk(first, &next, ctx);
                        } else {
                            walk_handled_task_expr(first, handled, ctx);
                        }
                    }
                    for rest in args.iter().skip(1) {
                        walk_expr(rest, sync_handlers, ctx);
                    }
                    return;
                }
                record_ast_call_only(&op_name, e.span, args, sync_handlers, ctx);
                for arg in args {
                    walk_expr(arg, sync_handlers, ctx);
                }
                return;
            }
            walk_expr(recv, sync_handlers, ctx);
            for arg in args {
                walk_expr(arg, sync_handlers, ctx);
            }
        }
        Apply(f, args) => {
            walk_expr(f, sync_handlers, ctx);
            for arg in args {
                walk_expr(arg, sync_handlers, ctx);
            }
        }
        Block(stmts, tail) => {
            for stmt in stmts {
                match stmt {
                    Statement::Assert(v)
                    | Statement::Bind(_, _, v)
                    | Statement::Let { value: v, .. }
                    | Statement::Discard(v) => walk_expr(v, sync_handlers, ctx),
                    Statement::Assign(_, path, _, v) => {
                        for step in path {
                            if let shiki_syntax::Place::Index(idx) = step {
                                walk_expr(idx, sync_handlers, ctx);
                            }
                        }
                        walk_expr(v, sync_handlers, ctx);
                    }
                }
            }
            if let Some(t) = tail {
                walk_expr(t, sync_handlers, ctx);
            }
        }
        While(c, _, b) | For(_, c, _, b) => {
            walk_expr(c, sync_handlers, ctx);
            walk_expr(b, sync_handlers, ctx);
        }
        If(c, y, n) => {
            walk_expr(c, sync_handlers, ctx);
            walk_expr(y, sync_handlers, ctx);
            if let Some(n) = n {
                walk_expr(n, sync_handlers, ctx);
            }
        }
        Match(v, arms) => {
            walk_expr(v, sync_handlers, ctx);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    walk_expr(g, sync_handlers, ctx);
                }
                walk_expr(&arm.body, sync_handlers, ctx);
            }
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            for (_, v) in fields {
                walk_expr(v, sync_handlers, ctx);
            }
        }
        Update(_, fields, base) => {
            for (_, v) in fields {
                walk_expr(v, sync_handlers, ctx);
            }
            walk_expr(base, sync_handlers, ctx);
        }
        Array(items) => {
            for item in items {
                walk_expr(item, sync_handlers, ctx);
            }
        }
        Index(x, y) | Binary(_, x, y) => {
            walk_expr(x, sync_handlers, ctx);
            walk_expr(y, sync_handlers, ctx);
        }
        Closure(c) => walk_expr(&c.body, sync_handlers, ctx),
        Quantifier(_, _, _, body) => walk_expr(body, sync_handlers, ctx),
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => walk_expr(x, sync_handlers, ctx),
        Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
    }
}

// ============================================================================
// Phase 17 Token-Level Call Scanner
// Runs ONLY after Stage 2 `module-info` has already validated source syntax.
// Handles `f"{...}"` interpolations, pipes with/without parens, `std.*`
// wrappers, and eager-argument handler scoping!
// ============================================================================

#[derive(Clone)]
struct Tok<'a> {
    token: shiki_syntax::Token,
    kind: Kind,
    start: usize,
    end: usize,
    text: &'a str,
}

fn lex_code_slice(slice: &str, base_offset: usize) -> Vec<Tok<'_>> {
    let (raw_tokens, _) = shiki_syntax::lex_recovering(slice);
    raw_tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .map(|t| Tok {
            token: t,
            kind: t.kind,
            start: base_offset + t.span.start,
            end: base_offset + t.span.end,
            text: t.text(slice),
        })
        .collect()
}

fn scan_tokens_for_requirements(ctx: &mut ExtractCtx<'_>) {
    let tokens = lex_code_slice(&ctx.module.source, 0);
    scan_token_range(&ctx.module.source, 0, &tokens, 0, tokens.len(), &[], ctx);
}

fn find_matching_delim(tokens: &[Tok<'_>], open_idx: usize, end: usize) -> Option<usize> {
    let open = tokens.get(open_idx)?.text;
    let close = match open {
        "(" => ")",
        "[" => "]",
        "{" => "}",
        _ => return None,
    };
    let mut depth = 0usize;
    for (idx, t) in tokens[open_idx..end].iter().enumerate() {
        if t.text == open {
            depth += 1;
        } else if t.text == close {
            depth -= 1;
            if depth == 0 {
                return Some(open_idx + idx);
            }
        }
    }
    None
}

fn split_top_level_args(tokens: &[Tok<'_>], start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut args = Vec::new();
    if start >= end {
        return args;
    }
    let mut cur = start;
    let mut depth = 0usize;
    for (offset, t) in tokens[start..end].iter().enumerate() {
        let i = start + offset;
        match t.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "," if depth == 0 => {
                args.push((cur, i));
                cur = i + 1;
            }
            _ => {}
        }
    }
    if cur < end {
        args.push((cur, end));
    }
    args
}

/// Scan an `f"..."` literal directly from `slice_source` starting at `f_rel_start`,
/// handling nested `"..."` string literals and `{...}` braces inside interpolations
/// (which Stage 0's lexer cannot tokenize as one string).
/// Returns `(end_rel_byte, Vec<(full_byte_offset, expr_slice)>)`.
fn scan_fstring_in_source(
    slice_source: &str,
    f_rel_start: usize,
    base_offset: usize,
) -> Option<(usize, Vec<(usize, &str)>)> {
    let bytes = slice_source.as_bytes();
    let quote_start = f_rel_start + 1;
    if bytes.get(f_rel_start) != Some(&b'f') || bytes.get(quote_start) != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = quote_start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'"' {
            return Some((i + 1, out));
        }
        if bytes[i] == b'{' {
            if bytes.get(i + 1) == Some(&b'{') {
                i += 2;
                continue;
            }
            let expr_start = i + 1;
            let mut depth = 1usize;
            let mut j = expr_start;
            let mut in_str = false;
            while j < bytes.len() && depth > 0 {
                if in_str {
                    if bytes[j] == b'\\' {
                        j = (j + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[j] == b'"' {
                        in_str = false;
                    }
                } else {
                    match bytes[j] {
                        b'"' => in_str = true,
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                }
                j += 1;
            }
            if depth == 0 {
                let expr_end = j - 1;
                if expr_end > expr_start {
                    out.push((
                        base_offset + expr_start,
                        &slice_source[expr_start..expr_end],
                    ));
                }
                i = j;
                continue;
            } else {
                // Unterminated interpolation
                return None;
            }
        }
        i += 1;
    }
    None
}

fn decode_plain_string_slice(
    slice_source: &str,
    tokens: &[Tok<'_>],
    range: (usize, usize),
) -> Option<String> {
    if range.1 != range.0 + 1 {
        return None;
    }
    let t = &tokens[range.0];
    if t.kind != Kind::String {
        return None;
    }
    match shiki_syntax::decode_literal(t.token, slice_source, false).ok()? {
        Literal::String(s) => Some(s.to_string()),
        _ => None,
    }
}

fn decode_int_slice(slice_source: &str, tokens: &[Tok<'_>], range: (usize, usize)) -> Option<i64> {
    if range.1 == range.0 + 1 && tokens[range.0].kind == Kind::Int {
        return match shiki_syntax::decode_literal(tokens[range.0].token, slice_source, false)
            .ok()?
        {
            Literal::Int(n) => Some(n),
            _ => None,
        };
    }
    if range.1 == range.0 + 2
        && tokens[range.0].text == "-"
        && tokens[range.0 + 1].kind == Kind::Int
    {
        return match shiki_syntax::decode_literal(tokens[range.0 + 1].token, slice_source, true)
            .ok()?
        {
            Literal::Int(n) => Some(n),
            _ => None,
        };
    }
    None
}

fn decode_string_array_slice(
    slice_source: &str,
    tokens: &[Tok<'_>],
    range: (usize, usize),
) -> Option<Vec<String>> {
    let (a_start, a_end) = range;
    if a_end <= a_start + 1 || tokens[a_start].text != "[" || tokens[a_end - 1].text != "]" {
        return None;
    }
    let elems = split_top_level_args(tokens, a_start + 1, a_end - 1);
    elems
        .into_iter()
        .map(|r| decode_plain_string_slice(slice_source, tokens, r))
        .collect()
}

fn decode_env_pairs_slice(
    slice_source: &str,
    tokens: &[Tok<'_>],
    range: (usize, usize),
) -> Option<BTreeMap<String, String>> {
    let (a_start, a_end) = range;
    if a_end <= a_start + 1 || tokens[a_start].text != "[" || tokens[a_end - 1].text != "]" {
        return None;
    }
    let elems = split_top_level_args(tokens, a_start + 1, a_end - 1);
    let mut map = BTreeMap::new();
    for (p_s, p_e) in elems {
        if p_e <= p_s + 1 || tokens[p_s].text != "(" || tokens[p_e - 1].text != ")" {
            return None;
        }
        let pair = split_top_level_args(tokens, p_s + 1, p_e - 1);
        if pair.len() != 2 {
            return None;
        }
        let k = decode_plain_string_slice(slice_source, tokens, pair[0])?;
        let v = decode_plain_string_slice(slice_source, tokens, pair[1])?;
        map.insert(k, v);
    }
    Some(map)
}

fn is_fstring_slice(tokens: &[Tok<'_>], range: (usize, usize)) -> bool {
    range.1 == range.0 + 2
        && tokens[range.0].kind == Kind::Ident
        && tokens[range.0].text == "f"
        && tokens[range.0 + 1].kind == Kind::String
        && tokens[range.0].end == tokens[range.0 + 1].start
}

/// Piped LHS range immediately preceding a `|>` token at `pipe_idx`.
/// Returns `Some((s, e))` if the piped LHS is a single plain string literal or
/// int literal; otherwise returns `None` (meaning dynamic/non-literal piped arg 0).
fn piped_lhs_range(tokens: &[Tok<'_>], start: usize, pipe_idx: usize) -> Option<(usize, usize)> {
    if pipe_idx <= start {
        return None;
    }
    let prev = pipe_idx - 1;
    // Check if the immediately preceding token is a standalone string/int literal
    // (not an f-string `f"..."` and not part of a binary expression like `a + "b"`).
    if matches!(tokens[prev].kind, Kind::String | Kind::Int) {
        let is_fstring = prev > start
            && tokens[prev - 1].kind == Kind::Ident
            && tokens[prev - 1].text == "f"
            && tokens[prev - 1].end == tokens[prev].start;
        let preceded_by_expr_op = prev > start
            && matches!(
                tokens[prev - 1].text,
                "+" | "-" | "*" | "/" | "%" | "." | "|>" | ")" | "]"
            );
        if !is_fstring && !preceded_by_expr_op {
            return Some((prev, prev + 1));
        }
    }
    None
}

enum TokenArg {
    Slice((usize, usize)),
    DynamicPipe,
}

fn token_arg_string(slice_source: &str, tokens: &[Tok<'_>], arg: &TokenArg) -> Option<String> {
    match arg {
        TokenArg::Slice(r) => decode_plain_string_slice(slice_source, tokens, *r),
        TokenArg::DynamicPipe => None,
    }
}

fn token_arg_int(slice_source: &str, tokens: &[Tok<'_>], arg: &TokenArg) -> Option<i64> {
    match arg {
        TokenArg::Slice(r) => decode_int_slice(slice_source, tokens, *r),
        TokenArg::DynamicPipe => None,
    }
}

fn token_arg_reason(tokens: &[Tok<'_>], arg: Option<&TokenArg>) -> &'static str {
    match arg {
        Some(TokenArg::DynamicPipe) => "non-literal piped expression",
        Some(TokenArg::Slice(r)) if is_fstring_slice(tokens, *r) => {
            "interpolated string (f\"...\")"
        }
        Some(_) => "non-literal expression",
        None => "missing argument",
    }
}

fn extract_token_target(
    slice_source: &str,
    mode: TargetExtractMode,
    tokens: &[Tok<'_>],
    args: &[TokenArg],
) -> TargetValue {
    match mode {
        TargetExtractMode::None => TargetValue::None,
        TargetExtractMode::StaticLiteral(s) => TargetValue::Literal(s.to_owned()),
        TargetExtractMode::AlwaysUnknown(reason) => TargetValue::Unknown {
            reason: reason.to_owned(),
        },
        TargetExtractMode::ArgString(idx) => {
            if let Some(s) = args
                .get(idx)
                .and_then(|a| token_arg_string(slice_source, tokens, a))
            {
                TargetValue::Literal(s)
            } else {
                TargetValue::Unknown {
                    reason: token_arg_reason(tokens, args.get(idx)).to_owned(),
                }
            }
        }
        TargetExtractMode::ArgPair(i, j) => {
            let a = args
                .get(i)
                .and_then(|x| token_arg_string(slice_source, tokens, x));
            let b = args
                .get(j)
                .and_then(|x| token_arg_string(slice_source, tokens, x));
            match (a, b) {
                (Some(a), Some(b)) => TargetValue::Pair(a, b),
                _ => TargetValue::Unknown {
                    reason: "non-literal expression".to_owned(),
                },
            }
        }
        TargetExtractMode::DbInStatement => {
            match args
                .get(1)
                .and_then(|x| token_arg_string(slice_source, tokens, x))
            {
                Some(stmt) => TargetValue::Pair("*".to_owned(), stmt),
                None => TargetValue::Unknown {
                    reason: "non-literal statement expression".to_owned(),
                },
            }
        }
        TargetExtractMode::DnsResolve => TargetValue::Dns(DnsCallTarget {
            host: args
                .first()
                .and_then(|x| token_arg_string(slice_source, tokens, x)),
            port: args
                .get(1)
                .and_then(|x| token_arg_int(slice_source, tokens, x)),
        }),
        TargetExtractMode::ProcessArgv => {
            let Some(prog) = args
                .first()
                .and_then(|x| token_arg_string(slice_source, tokens, x))
            else {
                return TargetValue::Unknown {
                    reason: "dynamic command program".to_owned(),
                };
            };
            let Some(TokenArg::Slice(r)) = args.get(1) else {
                return TargetValue::Unknown {
                    reason: "dynamic command arguments".to_owned(),
                };
            };
            let Some(rest) = decode_string_array_slice(slice_source, tokens, *r) else {
                return TargetValue::Unknown {
                    reason: "dynamic command arguments".to_owned(),
                };
            };
            let mut argv = Vec::with_capacity(1 + rest.len());
            argv.push(prog);
            argv.extend(rest);
            TargetValue::Command(argv)
        }
        TargetExtractMode::ProcessSpawn => {
            let program = args
                .first()
                .and_then(|x| token_arg_string(slice_source, tokens, x));
            let argv = match (
                &program,
                args.get(1).and_then(|a| match a {
                    TokenArg::Slice(r) => decode_string_array_slice(slice_source, tokens, *r),
                    TokenArg::DynamicPipe => None,
                }),
            ) {
                (Some(p), Some(rest)) => {
                    let mut full = Vec::with_capacity(1 + rest.len());
                    full.push(p.clone());
                    full.extend(rest);
                    Some(full)
                }
                _ => None,
            };
            let stdin_nonempty = args
                .get(2)
                .and_then(|x| token_arg_string(slice_source, tokens, x))
                .map(|s| !s.is_empty());
            let env = args.get(3).and_then(|a| match a {
                TokenArg::Slice(r) => decode_env_pairs_slice(slice_source, tokens, *r),
                TokenArg::DynamicPipe => None,
            });
            let cwd = args
                .get(4)
                .and_then(|x| token_arg_string(slice_source, tokens, x));
            TargetValue::Spawn(SpawnCallTarget {
                program,
                argv,
                stdin_nonempty,
                env,
                cwd,
            })
        }
    }
}

fn emit_token_call(
    slice_source: &str,
    op_name: &str,
    span: (usize, usize),
    tokens: &[Tok<'_>],
    args: &[TokenArg],
    active_handlers: &[&str],
    ctx: &mut ExtractCtx<'_>,
) {
    if handler_covers(active_handlers, op_name) {
        return;
    }
    let loc = make_location(&ctx.module.path, ctx.lines, span.0, span.1);
    if let Some(spec) = classify_host_operation(op_name) {
        let target = extract_token_target(slice_source, spec.target_mode, tokens, args);
        ctx.out.push(Requirement {
            capability: spec.capability.to_owned(),
            effect: spec.effect.to_owned(),
            operation: op_name.to_owned(),
            policy_fields: spec.policy_fields.iter().map(|s| (*s).to_owned()).collect(),
            target,
            package: ctx.module.package.clone(),
            is_dependency: ctx.module.is_dependency,
            location: loc,
        });
        return;
    }
    let std_resolved = if let Some((alias, member)) = op_name.split_once('.') {
        ctx.std_imports.resolve_qualified(alias, member)
    } else {
        ctx.std_imports.resolve_bare(op_name)
    };
    let Some((std_mod, func)) = std_resolved else {
        return;
    };
    let Some(matched) = classify_std_wrapper(&std_mod, &func) else {
        return;
    };
    let op_label = format!("{std_mod}.{func}");
    match matched {
        StdWrapperMatch::Exact(specs) => {
            for spec in specs {
                let target = extract_token_target(slice_source, spec.target_mode, tokens, args);
                ctx.out.push(Requirement {
                    capability: spec.capability.to_owned(),
                    effect: spec.effect.to_owned(),
                    operation: op_label.clone(),
                    policy_fields: spec.policy_fields.iter().map(|s| (*s).to_owned()).collect(),
                    target,
                    package: ctx.module.package.clone(),
                    is_dependency: ctx.module.is_dependency,
                    location: loc.clone(),
                });
            }
        }
        StdWrapperMatch::ProcessStart { is_start } => {
            *ctx.uses_process_start_handle = true;
            ctx.out.push(Requirement {
                capability: if is_start {
                    "process.start".to_owned()
                } else {
                    "process.start_handle".to_owned()
                },
                effect: "Process".to_owned(),
                operation: op_label,
                policy_fields: vec!["starts".to_owned()],
                target: if is_start {
                    TargetValue::Unknown {
                        reason: "std.process.Command / Redirect value".to_owned(),
                    }
                } else {
                    TargetValue::None
                },
                package: ctx.module.package.clone(),
                is_dependency: ctx.module.is_dependency,
                location: loc,
            });
        }
        StdWrapperMatch::ProcessChecked => {
            let target =
                extract_token_target(slice_source, TargetExtractMode::ProcessArgv, tokens, args);
            ctx.out.push(Requirement {
                capability: "process.checked".to_owned(),
                effect: "Process".to_owned(),
                operation: op_label,
                policy_fields: vec!["spawns".to_owned(), "processes".to_owned()],
                target,
                package: ctx.module.package.clone(),
                is_dependency: ctx.module.is_dependency,
                location: loc,
            });
        }
        StdWrapperMatch::DeclaredEffects(effs) => {
            for eff in effs {
                if let Some((cap, fields)) = fallback_effect_requirement(&eff) {
                    ctx.out.push(Requirement {
                        capability: cap.to_owned(),
                        effect: eff,
                        operation: op_label.clone(),
                        policy_fields: fields.iter().map(|s| (*s).to_owned()).collect(),
                        target: TargetValue::Unknown {
                            reason: format!("std library wrapper call ({op_label})"),
                        },
                        package: ctx.module.package.clone(),
                        is_dependency: ctx.module.is_dependency,
                        location: loc.clone(),
                    });
                }
            }
        }
    }
}

/// Inspect the lazy task slice passed as arg 0 to an async host handler in
/// token-scanner mode: discharge only the outermost task call (or direct task
/// combinator), never eagerly evaluated argument expressions!
fn scan_handled_task_tokens(
    slice_source: &str,
    base_offset: usize,
    tokens: &[Tok<'_>],
    start: usize,
    end: usize,
    active_handlers: &[&str],
    ctx: &mut ExtractCtx<'_>,
) {
    if start >= end {
        return;
    }
    if tokens[start].kind == Kind::Ident
        && start + 2 < end
        && tokens[start + 1].text == "."
        && tokens[start + 2].kind == Kind::Ident
    {
        let op_name = format!("{}.{}", tokens[start].text, tokens[start + 2].text);
        let mut open_idx = start + 3;
        if open_idx < end
            && tokens[open_idx].text == "["
            && let Some(cb) = find_matching_delim(tokens, open_idx, end)
        {
            open_idx = cb + 1;
        }
        if open_idx < end
            && tokens[open_idx].text == "("
            && let Some(close_idx) = find_matching_delim(tokens, open_idx, end)
            && close_idx + 1 == end
        {
            let raw_args = split_top_level_args(tokens, open_idx + 1, close_idx);
            if let Some(more) = host_handler_substitutions(&op_name) {
                let mut next: Vec<&str> = active_handlers.to_vec();
                next.extend_from_slice(more);
                if let Some(&(a_s, a_e)) = raw_args.first() {
                    scan_handled_task_tokens(
                        slice_source,
                        base_offset,
                        tokens,
                        a_s,
                        a_e,
                        &next,
                        ctx,
                    );
                }
                for &(a_s, a_e) in raw_args.iter().skip(1) {
                    scan_token_range(slice_source, base_offset, tokens, a_s, a_e, &[], ctx);
                }
                return;
            }
            if matches!(op_name.as_str(), "Task.join" | "Task.zip" | "Task.select") {
                for &(a_s, a_e) in &raw_args {
                    scan_handled_task_tokens(
                        slice_source,
                        base_offset,
                        tokens,
                        a_s,
                        a_e,
                        active_handlers,
                        ctx,
                    );
                }
                return;
            }
            if matches!(
                op_name.as_str(),
                "Task.timeout" | "Mutex.with" | "Semaphore.with" | "Http.while_open"
            ) {
                if let Some(&(a_s, a_e)) = raw_args.first() {
                    scan_token_range(slice_source, base_offset, tokens, a_s, a_e, &[], ctx);
                }
                if let Some(&(a_s, a_e)) = raw_args.get(1) {
                    scan_handled_task_tokens(
                        slice_source,
                        base_offset,
                        tokens,
                        a_s,
                        a_e,
                        active_handlers,
                        ctx,
                    );
                }
                for &(a_s, a_e) in raw_args.iter().skip(2) {
                    scan_token_range(slice_source, base_offset, tokens, a_s, a_e, &[], ctx);
                }
                return;
            }
            // Concrete handled call: check call itself against `active_handlers`,
            // then scan all argument expressions with EMPTY handlers (eager)!
            let token_args: Vec<TokenArg> = raw_args.iter().copied().map(TokenArg::Slice).collect();
            emit_token_call(
                slice_source,
                &op_name,
                (tokens[start].start, tokens[close_idx].end),
                tokens,
                &token_args,
                active_handlers,
                ctx,
            );
            for &(a_s, a_e) in &raw_args {
                scan_token_range(slice_source, base_offset, tokens, a_s, a_e, &[], ctx);
            }
            return;
        }
    }
    // Anything else (e.g., `work(await Fs.read_text(...))` or `await ...`) runs eagerly.
    scan_token_range(slice_source, base_offset, tokens, start, end, &[], ctx);
}

fn scan_token_range(
    slice_source: &str,
    base_offset: usize,
    tokens: &[Tok<'_>],
    start: usize,
    end: usize,
    sync_handlers: &[&str],
    ctx: &mut ExtractCtx<'_>,
) {
    let mut i = start;
    while i < end {
        // 1. Scan inside `f"{...}"` string interpolations directly from source
        //    so nested `"..."` strings and `{...}` expressions such as
        //    `f"{await Fs.read_text(\"inside.txt\")}"` are never missed!
        if tokens[i].kind == Kind::Ident
            && tokens[i].text == "f"
            && let Some(f_rel_start) = tokens[i].start.checked_sub(base_offset)
            && let Some((end_rel, interpolations)) =
                scan_fstring_in_source(slice_source, f_rel_start, base_offset)
        {
            for (expr_offset, expr_slice) in interpolations {
                let sub_tokens = lex_code_slice(expr_slice, expr_offset);
                scan_token_range(
                    expr_slice,
                    expr_offset,
                    &sub_tokens,
                    0,
                    sub_tokens.len(),
                    sync_handlers,
                    ctx,
                );
            }
            let end_abs = base_offset + end_rel;
            i += 1;
            while i < end && tokens[i].start < end_abs {
                i += 1;
            }
            continue;
        }

        // 2. Detect `extern "C" fn NAME(...)`
        if tokens[i].kind == Kind::Ident
            && tokens[i].text == "extern"
            && i + 3 < end
            && tokens[i + 1].kind == Kind::String
            && tokens[i + 2].text == "fn"
            && tokens[i + 3].kind == Kind::Ident
        {
            let name = &tokens[i + 3];
            ctx.out.push(Requirement {
                capability: "unsafe.c_functions".to_owned(),
                effect: "Unsafe".to_owned(),
                operation: format!("extern \"C\" fn {}", name.text),
                policy_fields: vec!["c_functions".to_owned()],
                target: TargetValue::Literal(name.text.to_owned()),
                package: ctx.module.package.clone(),
                is_dependency: ctx.module.is_dependency,
                location: make_location(&ctx.module.path, ctx.lines, name.start, name.end),
            });
            i += 4;
            continue;
        }

        // 3. Detect piped calls: `lhs |> Ns.op`, `lhs |> Ns.op(args...)`,
        //    `lhs |> println`, `lhs |> std_fn(...)`
        if tokens[i].text == "|>" && i + 1 < end {
            let lhs_arg = match piped_lhs_range(tokens, start, i) {
                Some(r) => TokenArg::Slice(r),
                None => TokenArg::DynamicPipe,
            };
            let rhs = i + 1;
            if tokens[rhs].kind == Kind::Ident
                && rhs + 2 < end
                && tokens[rhs + 1].text == "."
                && tokens[rhs + 2].kind == Kind::Ident
            {
                let op_name = format!("{}.{}", tokens[rhs].text, tokens[rhs + 2].text);
                let mut next_idx = rhs + 3;
                if next_idx < end
                    && tokens[next_idx].text == "["
                    && let Some(cb) = find_matching_delim(tokens, next_idx, end)
                {
                    next_idx = cb + 1;
                }
                if next_idx < end
                    && tokens[next_idx].text == "("
                    && let Some(close_idx) = find_matching_delim(tokens, next_idx, end)
                {
                    let raw_args = split_top_level_args(tokens, next_idx + 1, close_idx);
                    let mut all_args = Vec::with_capacity(1 + raw_args.len());
                    all_args.push(lhs_arg);
                    all_args.extend(raw_args.iter().copied().map(TokenArg::Slice));
                    emit_token_call(
                        slice_source,
                        &op_name,
                        (tokens[rhs].start, tokens[close_idx].end),
                        tokens,
                        &all_args,
                        sync_handlers,
                        ctx,
                    );
                    for &(a_s, a_e) in &raw_args {
                        scan_token_range(
                            slice_source,
                            base_offset,
                            tokens,
                            a_s,
                            a_e,
                            sync_handlers,
                            ctx,
                        );
                    }
                    i = close_idx + 1;
                    continue;
                } else {
                    // Pipe without parens: `path |> Fs.read_text`
                    emit_token_call(
                        slice_source,
                        &op_name,
                        (tokens[rhs].start, tokens[rhs + 2].end),
                        tokens,
                        &[lhs_arg],
                        sync_handlers,
                        ctx,
                    );
                    i = next_idx;
                    continue;
                }
            } else if tokens[rhs].kind == Kind::Ident {
                let op_name = tokens[rhs].text;
                let is_known = matches!(op_name, "println" | "print" | "eprintln")
                    || ctx.std_imports.resolve_bare(op_name).is_some();
                if is_known {
                    if rhs + 1 < end
                        && tokens[rhs + 1].text == "("
                        && let Some(close_idx) = find_matching_delim(tokens, rhs + 1, end)
                    {
                        let raw_args = split_top_level_args(tokens, rhs + 2, close_idx);
                        let mut all_args = Vec::with_capacity(1 + raw_args.len());
                        all_args.push(lhs_arg);
                        all_args.extend(raw_args.iter().copied().map(TokenArg::Slice));
                        emit_token_call(
                            slice_source,
                            op_name,
                            (tokens[rhs].start, tokens[close_idx].end),
                            tokens,
                            &all_args,
                            sync_handlers,
                            ctx,
                        );
                        for &(a_s, a_e) in &raw_args {
                            scan_token_range(
                                slice_source,
                                base_offset,
                                tokens,
                                a_s,
                                a_e,
                                sync_handlers,
                                ctx,
                            );
                        }
                        i = close_idx + 1;
                        continue;
                    } else {
                        emit_token_call(
                            slice_source,
                            op_name,
                            (tokens[rhs].start, tokens[rhs].end),
                            tokens,
                            &[lhs_arg],
                            sync_handlers,
                            ctx,
                        );
                        i = rhs + 1;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }

        // 4. Detect `Ns.op(...)` or `Ns.op[...](...)`
        if tokens[i].kind == Kind::Ident
            && i + 2 < end
            && tokens[i + 1].text == "."
            && tokens[i + 2].kind == Kind::Ident
        {
            let op_name = format!("{}.{}", tokens[i].text, tokens[i + 2].text);
            let mut open_idx = i + 3;
            if open_idx < end
                && tokens[open_idx].text == "["
                && let Some(close_bracket) = find_matching_delim(tokens, open_idx, end)
            {
                open_idx = close_bracket + 1;
            }
            if open_idx < end
                && tokens[open_idx].text == "("
                && let Some(close_idx) = find_matching_delim(tokens, open_idx, end)
            {
                let raw_args = split_top_level_args(tokens, open_idx + 1, close_idx);
                if let Some(handled) = host_handler_substitutions(&op_name) {
                    if let Some(&(a_s, a_e)) = raw_args.first() {
                        if is_sync_console_handler(&op_name) {
                            let mut next: Vec<&str> = sync_handlers.to_vec();
                            next.extend_from_slice(handled);
                            scan_token_range(
                                slice_source,
                                base_offset,
                                tokens,
                                a_s,
                                a_e,
                                &next,
                                ctx,
                            );
                        } else {
                            scan_handled_task_tokens(
                                slice_source,
                                base_offset,
                                tokens,
                                a_s,
                                a_e,
                                handled,
                                ctx,
                            );
                        }
                    }
                    for &(a_s, a_e) in raw_args.iter().skip(1) {
                        scan_token_range(
                            slice_source,
                            base_offset,
                            tokens,
                            a_s,
                            a_e,
                            sync_handlers,
                            ctx,
                        );
                    }
                    i = close_idx + 1;
                    continue;
                }
                let token_args: Vec<TokenArg> =
                    raw_args.iter().copied().map(TokenArg::Slice).collect();
                emit_token_call(
                    slice_source,
                    &op_name,
                    (tokens[i].start, tokens[close_idx].end),
                    tokens,
                    &token_args,
                    sync_handlers,
                    ctx,
                );
                for &(a_s, a_e) in &raw_args {
                    scan_token_range(
                        slice_source,
                        base_offset,
                        tokens,
                        a_s,
                        a_e,
                        sync_handlers,
                        ctx,
                    );
                }
                i = close_idx + 1;
                continue;
            }
        }

        // 5. Detect bare console built-ins & braced `std.*` imports `fn_name(...)`
        if tokens[i].kind == Kind::Ident
            && (i == start || tokens[i - 1].text != ".")
            && i + 1 < end
            && tokens[i + 1].text == "("
            && let Some(close_idx) = find_matching_delim(tokens, i + 1, end)
        {
            let op_name = tokens[i].text;
            let is_known = matches!(op_name, "println" | "print" | "eprintln")
                || ctx.std_imports.resolve_bare(op_name).is_some();
            if is_known {
                let raw_args = split_top_level_args(tokens, i + 2, close_idx);
                let token_args: Vec<TokenArg> =
                    raw_args.iter().copied().map(TokenArg::Slice).collect();
                emit_token_call(
                    slice_source,
                    op_name,
                    (tokens[i].start, tokens[close_idx].end),
                    tokens,
                    &token_args,
                    sync_handlers,
                    ctx,
                );
                for &(a_s, a_e) in &raw_args {
                    scan_token_range(
                        slice_source,
                        base_offset,
                        tokens,
                        a_s,
                        a_e,
                        sync_handlers,
                        ctx,
                    );
                }
                i = close_idx + 1;
                continue;
            }
        }

        i += 1;
    }
}

// ============================================================================
// Policy Inspection & Evaluation
// ============================================================================

#[derive(Clone, Debug)]
struct SpawnGrant {
    argv: Vec<String>,
    stdin: bool,
    env: BTreeMap<String, String>,
    cwd: String,
}

#[derive(Clone, Debug)]
enum StartItem {
    Exact(String),
    Within(String),
}

#[derive(Clone, Debug)]
struct StartGrant {
    argv: Vec<StartItem>,
    #[allow(dead_code)]
    env: BTreeMap<String, String>,
    #[allow(dead_code)]
    cwd: StartItem,
    #[allow(dead_code)]
    output: Option<String>,
}

impl StartGrant {
    fn display_label(&self) -> String {
        self.argv
            .iter()
            .map(|item| match item {
                StartItem::Exact(s) => s.clone(),
                StartItem::Within(d) => format!("{{within:{d}}}"),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Debug)]
struct AiServiceGrant {
    address: Option<String>,
    tls_name: Option<String>,
    tools: BTreeSet<String>,
}

#[derive(Default)]
struct PolicyGrants {
    fs_read: bool,
    fs_create: bool,
    fs_modify: bool,
    fs_temp: bool,
    unified_files: bool,
    environment: BTreeSet<String>,
    system: BTreeSet<String>,
    clock: Option<bool>,
    random: bool,
    network: BTreeSet<String>,
    network_ports: BTreeSet<u16>,
    http: BTreeSet<String>,
    https_hosts: BTreeSet<String>,
    tls: BTreeSet<(String, String)>,
    http3: BTreeSet<String>,
    dns: BTreeSet<String>,
    listen: BTreeSet<String>,
    tls_listen: BTreeSet<String>,
    tcp_listen: BTreeSet<String>,
    udp_binds: BTreeSet<String>,
    udp_peers: BTreeSet<String>,
    webrtc: BTreeSet<(String, String)>,
    smtp: BTreeSet<(String, String)>,
    processes: Vec<Vec<String>>,
    spawns: Vec<SpawnGrant>,
    starts: Vec<StartGrant>,
    signals: BTreeSet<String>,
    sqlite: bool,
    database: bool,
    /// The policy's own statements of each database.
    databases: BTreeMap<String, BTreeSet<String>>,
    /// Those of each library in its `statements_from`, by database.
    library_statements: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    event_store: bool,
    ai: Option<AiServiceGrant>,
    ai_embed: Option<AiServiceGrant>,
    ai_rerank: Option<AiServiceGrant>,
    ai_stream: Option<AiServiceGrant>,
    ai_tools: Option<AiServiceGrant>,
    serial_ports: BTreeSet<String>,
    c_abs: bool,
    c_functions: BTreeSet<String>,
    wit: bool,
    wit_modules: BTreeSet<String>,
}

/// URL wrappers alone accept full, case-insensitive URLs. Other HTTP
/// operations take either a literal socket authority or lowercase https://.
fn web_destination(raw: &str, fetch: bool) -> (bool, String) {
    if !fetch {
        return raw
            .strip_prefix("https://")
            .map_or_else(|| (false, raw.to_owned()), |a| (true, a.to_owned()));
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return (false, String::new());
    };
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if scheme.eq_ignore_ascii_case("https") {
        return (true, authority);
    }
    if !scheme.eq_ignore_ascii_case("http") {
        return (false, String::new());
    }
    if !authority.contains(':') || authority.ends_with(']') {
        return (false, format!("{authority}:80"));
    }
    (false, authority)
}

fn web_fields(req: &Requirement, narrow: bool) -> &'static [&'static str] {
    match req.operation.as_str() {
        "Http.get"
        | "Http.post"
        | "Http.request"
        | "Http.connect"
        | "std.web.request"
        | "std.web.request_stream"
        | "std.web.fetch"
        | "std.web.fetch_at" => {
            if narrow && let TargetValue::Literal(raw) = &req.target {
                if web_destination(raw, req.operation.starts_with("std.web.fetch")).0 {
                    &["https_hosts"]
                } else {
                    &["network", "http"]
                }
            } else {
                &["network", "http", "https_hosts"]
            }
        }
        _ => &["network"],
    }
}

fn canonical_addr(s: &str) -> String {
    s.parse::<SocketAddr>()
        .map_or_else(|_| s.to_owned(), |a| a.to_string())
}

fn parse_start_item(val: &Value) -> Option<StartItem> {
    if let Some(s) = val.as_str() {
        return Some(StartItem::Exact(s.to_owned()));
    }
    if let Some(obj) = val.as_object()
        && let Some(dir) = obj.get("within").and_then(Value::as_str)
    {
        return Some(StartItem::Within(dir.to_owned()));
    }
    None
}

fn parse_ai_service(val: &Value) -> Option<AiServiceGrant> {
    let obj = val.as_object()?;
    let address = obj
        .get("address")
        .and_then(Value::as_str)
        .map(canonical_addr);
    let tls_name = obj
        .get("tls_name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut tools = BTreeSet::new();
    if let Some(tmap) = obj.get("tools").and_then(Value::as_object) {
        for k in tmap.keys() {
            tools.insert(k.clone());
        }
    } else if let Some(tarr) = obj.get("tools").and_then(Value::as_array) {
        for item in tarr {
            if let Some(name) = item
                .as_object()
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
            {
                tools.insert(name.to_owned());
            }
        }
    }
    Some(AiServiceGrant {
        address,
        tls_name,
        tools,
    })
}

impl PolicyGrants {
    fn from_json(map: &Map<String, Value>, target: TargetKind) -> Self {
        let mut g = Self::default();
        if let Some(files) = map.get("files").and_then(Value::as_object) {
            g.unified_files = true;
            if let Some(allow) = files.get("allow").and_then(Value::as_array) {
                for perm in allow.iter().filter_map(Value::as_str) {
                    match perm {
                        "read" => g.fs_read = true,
                        "create" => g.fs_create = true,
                        "modify" => g.fs_modify = true,
                        _ => {}
                    }
                }
            }
            if files.get("temp").and_then(Value::as_str).is_some() {
                g.fs_temp = true;
            }
        }
        if map.get("read_root").is_some_and(|v| !v.is_null()) {
            g.fs_read = true;
        }
        if map.get("create_root").is_some_and(|v| !v.is_null()) {
            g.fs_create = true;
        }
        if map.get("modify_root").is_some_and(|v| !v.is_null())
            || (target.is_wasi_family() && map.get("write_root").is_some_and(|v| !v.is_null()))
        {
            g.fs_modify = true;
        }
        let env_val = map
            .get("environment")
            .or_else(|| target.is_wasi_family().then(|| map.get("env")).flatten());
        if let Some(arr) = env_val.and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.environment.insert(s.to_owned());
            }
        }
        if let Some(arr) = map.get("system").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.system.insert(s.to_owned());
            }
        }
        if let Some(b) = map.get("clock").and_then(Value::as_bool) {
            g.clock = Some(b);
        }
        g.random = map.get("random").and_then(Value::as_bool).unwrap_or(false);
        if let Some(arr) = map.get("network").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                if let Ok(sock) = s.parse::<SocketAddr>() {
                    g.network_ports.insert(sock.port());
                    g.network.insert(sock.to_string());
                } else {
                    g.network.insert(s.to_owned());
                }
            }
        }
        if target.grants_https_hosts()
            && let Some(arr) = map.get("https_hosts").and_then(Value::as_array)
        {
            g.https_hosts.extend(
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter_map(compiler_host::wasi_policy::https_key),
            );
        }
        if let Some(arr) = map.get("http").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.http.insert(s.to_owned());
            }
        }
        if let Some(arr) = map.get("tls").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                if let (Some(name), Some(addr)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("address").and_then(Value::as_str),
                ) {
                    g.tls.insert((name.to_owned(), canonical_addr(addr)));
                }
            }
        }
        if let Some(arr) = map.get("http3").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.http3.insert(canonical_addr(s));
            }
        }
        if let Some(arr) = map.get("dns").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.dns.insert(s.to_owned());
            }
        }
        if let Some(arr) = map.get("listen").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.listen.insert(canonical_addr(s));
            }
        }
        if let Some(arr) = map.get("tls_listen").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                if let Some(addr) = item.get("address").and_then(Value::as_str) {
                    g.tls_listen.insert(canonical_addr(addr));
                }
            }
        }
        if let Some(arr) = map.get("tcp_listen").and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    g.tcp_listen.insert(canonical_addr(s));
                } else if let Some(addr) = item
                    .as_object()
                    .and_then(|o| o.get("address"))
                    .and_then(Value::as_str)
                {
                    g.tcp_listen.insert(canonical_addr(addr));
                }
            }
        }
        if let Some(arr) = map.get("udp").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                if let Some(b) = item.get("bind").and_then(Value::as_str) {
                    g.udp_binds.insert(canonical_addr(b));
                }
                if let Some(peers) = item.get("peers").and_then(Value::as_array) {
                    for p in peers.iter().filter_map(Value::as_str) {
                        g.udp_peers.insert(canonical_addr(p));
                    }
                }
            }
        }
        if let Some(arr) = map.get("webrtc").and_then(Value::as_array) {
            for pair in arr.iter().filter_map(Value::as_array) {
                if pair.len() == 2
                    && let (Some(a), Some(b)) = (pair[0].as_str(), pair[1].as_str())
                {
                    g.webrtc.insert((canonical_addr(a), canonical_addr(b)));
                }
            }
        }
        if let Some(arr) = map.get("smtp").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                if let (Some(name), Some(addr)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("address").and_then(Value::as_str),
                ) {
                    g.smtp.insert((name.to_owned(), canonical_addr(addr)));
                }
            }
        }
        if let Some(arr) = map.get("processes").and_then(Value::as_array) {
            for cmd in arr.iter().filter_map(Value::as_array) {
                let parts: Vec<String> = cmd
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if !parts.is_empty() {
                    g.processes.push(parts);
                }
            }
        }
        // Real `spawns` schema (`host/process.rs:11-20`): { argv, stdin, env, cwd }
        if let Some(arr) = map.get("spawns").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                let argv: Vec<String> = item
                    .get("argv")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let stdin = item.get("stdin").and_then(Value::as_bool).unwrap_or(false);
                let mut env = BTreeMap::new();
                if let Some(em) = item.get("env").and_then(Value::as_object) {
                    for (k, v) in em {
                        if let Some(vs) = v.as_str() {
                            env.insert(k.clone(), vs.to_owned());
                        }
                    }
                }
                let cwd = item
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !argv.is_empty() {
                    g.spawns.push(SpawnGrant {
                        argv,
                        stdin,
                        env,
                        cwd,
                    });
                }
            }
        }
        // Real `starts` schema (`host/jobs.rs:84-106`): { argv: [str|{within}], env, cwd, output, timeout_ms }
        if let Some(arr) = map.get("starts").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                let argv: Vec<StartItem> = item
                    .get("argv")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(parse_start_item).collect())
                    .unwrap_or_default();
                let mut env = BTreeMap::new();
                if let Some(em) = item.get("env").and_then(Value::as_object) {
                    for (k, v) in em {
                        if let Some(vs) = v.as_str() {
                            env.insert(k.clone(), vs.to_owned());
                        }
                    }
                }
                let cwd = item
                    .get("cwd")
                    .and_then(parse_start_item)
                    .unwrap_or_else(|| StartItem::Exact(String::new()));
                let output = item
                    .get("output")
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("within"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if !argv.is_empty() {
                    g.starts.push(StartGrant {
                        argv,
                        env,
                        cwd,
                        output,
                    });
                }
            }
        }
        if let Some(arr) = map.get("signals").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.signals.insert(s.to_owned());
            }
        }
        g.sqlite = map.get("sqlite").and_then(Value::as_bool).unwrap_or(false);
        g.database = map.get("database").is_some_and(|v| !v.is_null());
        if let Some(dbs) = map.get("databases").and_then(Value::as_object) {
            for (db_name, cfg) in dbs {
                let mut stmts = BTreeSet::new();
                if let Some(obj) = cfg.as_object()
                    && let Some(st) = obj.get("statements").and_then(Value::as_object)
                {
                    for sname in st.keys() {
                        stmts.insert(sname.clone());
                    }
                }
                g.databases.insert(db_name.clone(), stmts);
            }
        }
        g.event_store = map.get("event_store").is_some_and(|v| !v.is_null());
        g.ai = map.get("ai").and_then(parse_ai_service);
        g.ai_embed = map.get("ai_embed").and_then(parse_ai_service);
        g.ai_rerank = map.get("ai_rerank").and_then(parse_ai_service);
        g.ai_stream = map.get("ai_stream").and_then(parse_ai_service);
        g.ai_tools = map.get("ai_tools").and_then(parse_ai_service);
        if let Some(arr) = map.get("serial_ports").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                g.serial_ports.insert(s.to_owned());
            }
        }
        g.c_abs = map.get("c_abs").and_then(Value::as_bool).unwrap_or(false);
        if let Some(cf) = map.get("c_functions").and_then(Value::as_object) {
            for k in cf.keys() {
                g.c_functions.insert(k.clone());
            }
        }
        g.wit = map.get("wit").is_some_and(|v| !v.is_null());
        if let Some(wm) = map.get("wit_modules").and_then(Value::as_object) {
            for k in wm.keys() {
                g.wit_modules.insert(k.clone());
            }
        }
        g
    }

    /// Whether the policy approves `statement` for `database`, itself or
    /// through a library.
    fn approves(&self, database: &str, statement: &str) -> bool {
        let own = self.databases.get(database);
        let libraries = self.library_statements.get(database);
        own.into_iter()
            .chain(libraries.into_iter().flat_map(BTreeMap::values))
            .any(|statements| statements.contains(statement))
    }

    /// Add the statements of libraries (ADR 0474). When one cannot be found,
    /// the validation for the target already failed for that reason.
    fn add_libraries(&mut self, map: &Map<String, Value>, policy: &Path) {
        let mut source = shiki_compiler::library_sql::Source::new(policy);
        for (database, config) in map
            .get("databases")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let driver = config["driver"].as_str().unwrap_or_default();
            for alias in config["statements_from"].as_array().into_iter().flatten() {
                let Some(alias) = alias.as_str() else {
                    continue;
                };
                if let Ok(statements) = source.statements(alias, driver) {
                    let names = statements.keys().cloned().collect();
                    let libraries = self.library_statements.entry(database.clone()).or_default();
                    libraries.insert(alias.to_owned(), names);
                }
            }
        }
    }

    fn has_any_fs(&self) -> bool {
        self.fs_read || self.fs_create || self.fs_modify || self.fs_temp
    }

    fn has_any_network(&self) -> bool {
        !self.network.is_empty()
            || !self.http.is_empty()
            || !self.https_hosts.is_empty()
            || !self.tls.is_empty()
            || !self.http3.is_empty()
            || !self.dns.is_empty()
            || !self.listen.is_empty()
            || !self.tls_listen.is_empty()
            || !self.tcp_listen.is_empty()
            || !self.udp_binds.is_empty()
            || !self.webrtc.is_empty()
            || !self.smtp.is_empty()
    }
}

fn valid_relative_sandbox_path(p: &str) -> Result<(), &'static str> {
    if p.is_empty() {
        return Err("empty filesystem path");
    }
    if p.starts_with('/') {
        return Err("absolute path is rejected by Shiki's capability sandbox");
    }
    if p.contains(['\\', ':', '\0']) {
        return Err("path contains forbidden characters ('\\', ':', or NUL)");
    }
    if p.split('/').any(|part| part == "..") {
        return Err("path traversal ('..') is rejected by Shiki's capability sandbox");
    }
    Ok(())
}

#[derive(Default)]
struct GrantUsage {
    fs_read: bool,
    fs_create: bool,
    fs_modify: bool,
    fs_temp: bool,
    env_all: bool,
    env_keys: BTreeSet<String>,
    system_all: bool,
    system_facts: BTreeSet<String>,
    clock: bool,
    random: bool,
    network_all: bool,
    network_addrs: BTreeSet<String>,
    network_ports: BTreeSet<u16>,
    http_all: bool,
    https_all: bool,
    https_hosts: BTreeSet<String>,
    http_hosts: BTreeSet<String>,
    tls_all: bool,
    tls_endpoints: BTreeSet<(String, String)>,
    http3_all: bool,
    http3_addrs: BTreeSet<String>,
    dns_all: bool,
    dns_names: BTreeSet<String>,
    listen_all: bool,
    listen_addrs: BTreeSet<String>,
    tls_listen_all: bool,
    tls_listen_addrs: BTreeSet<String>,
    tcp_listen_all: bool,
    tcp_listen_addrs: BTreeSet<String>,
    udp: bool,
    webrtc: bool,
    smtp_all: bool,
    smtp_endpoints: BTreeSet<(String, String)>,
    processes_all: bool,
    processes_exact: BTreeSet<Vec<String>>,
    spawns_all: bool,
    spawns_indices: BTreeSet<usize>,
    starts: bool,
    signals: bool,
    sqlite: bool,
    database: bool,
    databases_all: bool,
    databases_used: BTreeMap<String, BTreeSet<String>>,
    event_store: bool,
    ai: bool,
    ai_embed: bool,
    ai_rerank: bool,
    ai_stream: bool,
    ai_tools: bool,
    serial_all: bool,
    serial_ports: BTreeSet<String>,
    c_abs: bool,
    c_functions_all: bool,
    c_functions: BTreeSet<String>,
    wit: bool,
    wit_modules_all: bool,
    wit_modules: BTreeSet<String>,
}

impl GrantUsage {
    /// A hostname destination also uses what lets it reach an internal
    /// address or trust a private CA (ADR 0472): the `network` entries of its
    /// port, and the `tls` entries of its name and port.
    fn hostname(&mut self, key: &str, grants: &PolicyGrants) {
        let Some((name, port)) = key.rsplit_once(':') else {
            return;
        };
        self.network_ports.extend(port.parse::<u16>());
        for (host, address) in &grants.tls {
            let same = address.rsplit_once(':').is_some_and(|(_, p)| p == port);
            if same && host.eq_ignore_ascii_case(name) {
                self.tls_endpoints.insert((host.clone(), address.clone()));
            }
        }
    }
}

fn evaluate_policy(
    analysis: &AnalysisResult,
    grants: &PolicyGrants,
    raw_map: &Map<String, Value>,
    target: TargetKind,
    errors: &mut Vec<CheckError>,
    unknowns: &mut Vec<UnknownNotice>,
    unused_grants: &mut Vec<UnusedGrant>,
) {
    let mut usage = GrantUsage::default();

    let push_err =
        |errors: &mut Vec<CheckError>, req: &Requirement, kind: &'static str, msg: String| {
            errors.push(CheckError {
                kind,
                capability: Some(req.capability.clone()),
                operation: Some(req.operation.clone()),
                target: match &req.target {
                    TargetValue::None => None,
                    other => Some(other.display()),
                },
                message: msg,
                package: Some(req.package.clone()),
                location: Some(req.location.clone()),
            });
        };

    let push_unknown =
        |unknowns: &mut Vec<UnknownNotice>, req: &Requirement, reason: &str, msg: String| {
            unknowns.push(UnknownNotice {
                capability: req.capability.clone(),
                operation: req.operation.clone(),
                reason: reason.to_owned(),
                message: msg,
                package: req.package.clone(),
                location: req.location.clone(),
            });
        };

    for req in &analysis.requirements {
        // First, diagnose target-unsupported operations even when a matching
        // grant exists in the policy file (e.g. `Fs.write_at` on WASI).
        if let Some(reason) = target.unsupported_operation_reason(&req.operation, &req.capability) {
            mark_used_for_unsupported(&mut usage, &req.capability);
            push_err(errors, req, "target_unsupported_operation", reason);
            continue;
        }

        match req.capability.as_str() {
            "console" | "clock.sleep" => {}
            "fs.handle" => {
                if !grants.has_any_fs() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "{} requires filesystem access, but policy grants no file root",
                            req.operation
                        ),
                    );
                }
            }
            "fs.read" => {
                usage.fs_read = true;
                if !grants.fs_read {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "{} requires filesystem read access (grant 'files.allow: [\"read\"]' or 'read_root')",
                            req.operation
                        ),
                    );
                } else {
                    check_fs_path(req, errors, unknowns);
                }
            }
            "fs.create" => {
                usage.fs_create = true;
                if !grants.fs_create {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "{} requires filesystem create access (grant 'files.allow: [\"create\"]' or 'create_root')",
                            req.operation
                        ),
                    );
                } else {
                    check_fs_path(req, errors, unknowns);
                }
            }
            "fs.modify" => {
                usage.fs_modify = true;
                if !grants.fs_modify {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "{} requires filesystem modify access (grant 'files.allow: [\"modify\"]' or 'modify_root')",
                            req.operation
                        ),
                    );
                } else {
                    check_fs_path(req, errors, unknowns);
                }
            }
            "fs.temp" => {
                usage.fs_temp = true;
                usage.fs_create = true;
                usage.fs_modify = true;
                if !(grants.fs_temp && grants.fs_create && grants.fs_modify) {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "{} requires 'files.temp' with 'create' and 'modify' in 'files.allow'",
                            req.operation
                        ),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        format!(
                            "temporary entry name for {} is unknown statically; runtime enforces files.temp sandbox fail-closed",
                            req.operation
                        ),
                    );
                }
            }
            "env.get" => match &req.target {
                TargetValue::Literal(var) => {
                    usage.env_keys.insert(var.clone());
                    if !grants.environment.contains(var) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "environment variable '{var}' is not granted in policy.environment"
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.env_all = true;
                    if grants.environment.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            "Env.get requires policy.environment, which grants no variables"
                                .to_owned(),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Env.get variable name is unknown statically; runtime enforces policy.environment allowlist fail-closed"
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "env.list" => {
                usage.env_all = true;
                if grants.environment.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "Env.list requires at least one granted variable in policy.environment"
                            .to_owned(),
                    );
                }
            }
            cap if cap.starts_with("system.") => {
                let fact = cap.strip_prefix("system.").unwrap_or(cap);
                usage.system_facts.insert(fact.to_owned());
                if !grants.system.contains(fact) {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires '{fact}' in policy.system", req.operation),
                    );
                }
            }
            "clock" => {
                usage.clock = true;
                let allowed = match grants.clock {
                    Some(true) => true,
                    Some(false) => false,
                    None => target.clock_defaults_allowed(),
                };
                if !allowed {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "{} requires 'clock: true' in policy for target '{}'",
                            req.operation,
                            target.as_str()
                        ),
                    );
                }
            }
            "random" => {
                usage.random = true;
                if !grants.random {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires 'random: true' in policy", req.operation),
                    );
                }
            }
            "network.handle" => {
                if !grants.has_any_network() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires a network grant in policy", req.operation),
                    );
                }
            }
            "network.connect" => {
                let fields = web_fields(req, true);
                let http = target.is_wasip2() && fields.contains(&"http");
                let https = target.grants_https_hosts() && fields.contains(&"https_hosts");
                let fetch = req.operation.starts_with("std.web.fetch");
                match &req.target {
                    TargetValue::Literal(raw_addr) => {
                        let granted = if https {
                            let (_, authority) = web_destination(raw_addr, fetch);
                            compiler_host::wasi_policy::https_key(&authority).is_some_and(|key| {
                                if !target.is_wasip2() {
                                    usage.hostname(&key, grants);
                                }
                                usage.https_hosts.insert(key.clone());
                                grants.https_hosts.contains(&key)
                            })
                        } else {
                            let addr = if http {
                                web_destination(raw_addr, fetch).1
                            } else {
                                canonical_addr(raw_addr)
                            };
                            let matched = http
                                .then(|| {
                                    grants.http.iter().find(|g| {
                                        if fetch {
                                            g.eq_ignore_ascii_case(&addr)
                                        } else {
                                            **g == addr
                                        }
                                    })
                                })
                                .flatten();
                            if let Some(grant) = matched {
                                usage.http_hosts.insert(grant.clone());
                            }
                            usage.network_addrs.insert(addr.clone());
                            grants.network.contains(&addr) || matched.is_some()
                        };
                        if !granted {
                            let field = if https {
                                "https_hosts"
                            } else if http {
                                "network or policy.http"
                            } else {
                                "network"
                            };
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "{} destination '{raw_addr}' is not granted in policy.{field}",
                                    req.operation
                                ),
                            );
                        }
                    }
                    TargetValue::Unknown { reason } => {
                        usage.network_all = true;
                        usage.http_all |= http;
                        usage.https_all |= https;
                        usage.tls_all |= https && !target.is_wasip2();
                        let any_granted = !grants.network.is_empty()
                            || (http && !grants.http.is_empty())
                            || (https && !grants.https_hosts.is_empty());
                        if !any_granted {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!(
                                    "{} requires policy.{}",
                                    req.operation,
                                    req.policy_fields.join(" or policy.")
                                ),
                            );
                        } else {
                            push_unknown(
                                unknowns,
                                req,
                                reason,
                                format!(
                                    "destination for {} is unknown statically; runtime enforces policy allowlist fail-closed",
                                    req.operation
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            "network.tls" => match &req.target {
                TargetValue::Pair(name, raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.network_addrs.insert(addr.clone());
                    usage.tls_endpoints.insert((name.clone(), addr.clone()));
                    if !(grants.network.contains(&addr)
                        && grants.tls.contains(&(name.clone(), addr.clone())))
                    {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} endpoint '{name}' at '{raw_addr}' is not granted in policy.network + policy.tls",
                                req.operation
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.network_all = true;
                    usage.tls_all = true;
                    let has_tls = !grants.network.is_empty() && !grants.tls.is_empty();
                    if !has_tls {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.network and policy.tls", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "TLS endpoint for {} is unknown statically; runtime enforces policy allowlist fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            // `host/network/http3.rs:12-18`: requires `network`, `http3`, AND `tls`!
            "network.http3" => match &req.target {
                TargetValue::Pair(name, raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.network_addrs.insert(addr.clone());
                    usage.http3_addrs.insert(addr.clone());
                    usage.tls_endpoints.insert((name.clone(), addr.clone()));
                    let mut missing = Vec::new();
                    if !grants.network.contains(&addr) {
                        missing.push("policy.network");
                    }
                    if !grants.http3.contains(&addr) {
                        missing.push("policy.http3");
                    }
                    if !grants.tls.contains(&(name.clone(), addr.clone())) {
                        missing.push("policy.tls");
                    }
                    if !missing.is_empty() {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} endpoint '{name}' at '{raw_addr}' is missing companion grant(s): {}",
                                req.operation,
                                missing.join(", ")
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.network_all = true;
                    usage.http3_all = true;
                    usage.tls_all = true;
                    if grants.network.is_empty() || grants.http3.is_empty() || grants.tls.is_empty()
                    {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!(
                                "{} requires policy.network, policy.http3, and policy.tls",
                                req.operation
                            ),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "{} destination is unknown statically; runtime enforces policy.network, policy.http3, and policy.tls fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            // `host/network.rs:55-60`: on interpreter/native, `Dns.resolve(host, port)`
            // requires `host` in `dns` AND a companion `network` entry with matching `port`!
            "network.dns" => match &req.target {
                TargetValue::Dns(dns_call) => {
                    let needs_network_port = !target.is_wasip2();
                    let mut denied = false;
                    match &dns_call.host {
                        Some(host) => {
                            usage.dns_names.insert(host.clone());
                            if !grants.dns.contains(host) {
                                denied = true;
                                push_err(
                                    errors,
                                    req,
                                    "denied_target",
                                    format!("DNS hostname '{host}' is not granted in policy.dns"),
                                );
                            }
                        }
                        None => {
                            usage.dns_all = true;
                            if grants.dns.is_empty() {
                                denied = true;
                                push_err(
                                    errors,
                                    req,
                                    "missing_capability",
                                    "Dns.resolve requires policy.dns".to_owned(),
                                );
                            }
                        }
                    }
                    if needs_network_port {
                        match dns_call.port {
                            Some(p) if (1..=65535).contains(&p) => {
                                let port = p as u16;
                                usage.network_ports.insert(port);
                                if !grants.network_ports.contains(&port) {
                                    denied = true;
                                    push_err(
                                        errors,
                                        req,
                                        "denied_target",
                                        format!(
                                            "Dns.resolve on port {port} requires a companion address with port {port} in policy.network"
                                        ),
                                    );
                                }
                            }
                            Some(bad) => {
                                denied = true;
                                push_err(
                                    errors,
                                    req,
                                    "denied_target",
                                    format!(
                                        "Dns.resolve port {bad} is invalid (expected 1..=65535)"
                                    ),
                                );
                            }
                            None => {
                                usage.network_all = true;
                                if grants.network.is_empty() {
                                    denied = true;
                                    push_err(
                                        errors,
                                        req,
                                        "missing_capability",
                                        format!(
                                            "Dns.resolve on target '{}' requires a companion policy.network grant",
                                            target.as_str()
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    if !denied
                        && (dns_call.host.is_none()
                            || (needs_network_port && dns_call.port.is_none()))
                    {
                        push_unknown(
                            unknowns,
                            req,
                            "non-literal DNS hostname or port",
                            "Dns.resolve target is partially or fully unknown statically; runtime enforces policy.dns and policy.network fail-closed"
                                .to_owned(),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.dns_all = true;
                    if !target.is_wasip2() {
                        usage.network_all = true;
                    }
                    if grants.dns.is_empty() || (!target.is_wasip2() && grants.network.is_empty()) {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            "Dns.resolve requires policy.dns (and companion policy.network on native/interpreter)"
                                .to_owned(),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Dns.resolve target is unknown statically; runtime enforces policy.dns fail-closed"
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "network.listen" => match &req.target {
                TargetValue::Literal(raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.listen_addrs.insert(addr.clone());
                    if !grants.listen.contains(&addr) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} listen address '{raw_addr}' is not granted in policy.listen",
                                req.operation
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.listen_all = true;
                    if grants.listen.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.listen", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "listen address for {} is unknown statically; runtime enforces policy.listen fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            "network.tls_listen" => match &req.target {
                TargetValue::Literal(raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.listen_addrs.insert(addr.clone());
                    usage.tls_listen_addrs.insert(addr.clone());
                    if !(grants.listen.contains(&addr) && grants.tls_listen.contains(&addr)) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} address '{raw_addr}' is not granted in policy.listen + policy.tls_listen",
                                req.operation
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.listen_all = true;
                    usage.tls_listen_all = true;
                    if grants.listen.is_empty() || grants.tls_listen.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!(
                                "{} requires policy.listen and policy.tls_listen",
                                req.operation
                            ),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "TLS listen address for {} is unknown statically; runtime enforces policy fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            "network.tcp_listen" => match &req.target {
                TargetValue::Literal(raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.tcp_listen_addrs.insert(addr.clone());
                    if !grants.tcp_listen.contains(&addr) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "Tcp.listen address '{raw_addr}' is not granted in policy.tcp_listen"
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.tcp_listen_all = true;
                    if grants.tcp_listen.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            "Tcp.listen requires policy.tcp_listen".to_owned(),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Tcp.listen address is unknown statically; runtime enforces policy.tcp_listen fail-closed"
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "network.udp" => {
                usage.udp = true;
                match &req.target {
                    TargetValue::Literal(raw_addr) => {
                        let addr = canonical_addr(raw_addr);
                        let ok = if req.operation == "Udp.bind" {
                            grants.udp_binds.contains(&addr)
                        } else {
                            grants.udp_peers.contains(&addr)
                        };
                        if !ok {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "{} address '{raw_addr}' is not granted in policy.udp",
                                    req.operation
                                ),
                            );
                        }
                    }
                    TargetValue::Unknown { reason } => {
                        if grants.udp_binds.is_empty() {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!("{} requires policy.udp", req.operation),
                            );
                        } else {
                            push_unknown(
                                unknowns,
                                req,
                                reason,
                                format!(
                                    "UDP address for {} is unknown statically; runtime enforces policy.udp fail-closed",
                                    req.operation
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            "network.webrtc" => {
                usage.webrtc = true;
                match &req.target {
                    TargetValue::Pair(a, b) => {
                        let pair = (canonical_addr(a), canonical_addr(b));
                        if !grants.webrtc.contains(&pair) {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "{} address pair ({a}, {b}) is not granted in policy.webrtc",
                                    req.operation
                                ),
                            );
                        }
                    }
                    TargetValue::Unknown { reason } => {
                        if grants.webrtc.is_empty() {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!("{} requires policy.webrtc", req.operation),
                            );
                        } else {
                            push_unknown(
                                unknowns,
                                req,
                                reason,
                                format!(
                                    "WebRTC endpoints for {} are unknown statically; runtime enforces policy.webrtc fail-closed",
                                    req.operation
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            // `host/network/smtp.rs:486-489`: requires matching (name, address) in `smtp`
            // AND `address` in `network`!
            "network.smtp" => match &req.target {
                TargetValue::Pair(name, raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.smtp_endpoints.insert((name.clone(), addr.clone()));
                    usage.network_addrs.insert(addr.clone());
                    let mut missing = Vec::new();
                    if !grants.smtp.contains(&(name.clone(), addr.clone())) {
                        missing.push("policy.smtp");
                    }
                    if !grants.network.contains(&addr) {
                        missing.push("policy.network");
                    }
                    if !missing.is_empty() {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} server '{name}' at '{raw_addr}' is missing grant(s): {}",
                                req.operation,
                                missing.join(", ")
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.smtp_all = true;
                    usage.network_all = true;
                    if grants.smtp.is_empty() || grants.network.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.smtp and policy.network", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "{} server is unknown statically; runtime enforces policy.smtp and policy.network fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            // `host/process.rs:62-64`: requires absolute program path + exact `processes` match
            "process.run" => match &req.target {
                TargetValue::Command(argv) => {
                    if let Some(prog) = argv.first()
                        && !Path::new(prog).is_absolute()
                    {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "Process.run requires an absolute program path, found '{prog}'"
                            ),
                        );
                    } else {
                        usage.processes_exact.insert(argv.clone());
                        if !grants.processes.contains(argv) {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "Process.run command {argv:?} is not granted in policy.processes"
                                ),
                            );
                        }
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.processes_all = true;
                    if grants.processes.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            "Process.run requires policy.processes".to_owned(),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Process.run command/args are unknown statically; runtime enforces policy.processes fail-closed"
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            },
            // `host/process.rs:1, 62-84`: `spawns` is strictly disjoint from `processes`,
            // requires absolute program path (and absolute non-empty cwd), and matches
            // full `(argv, stdin, env, cwd)`!
            "process.spawn" => match &req.target {
                TargetValue::Spawn(call) => {
                    if let Some(prog) = &call.program
                        && !Path::new(prog).is_absolute()
                    {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} requires an absolute program path, found '{prog}'",
                                req.operation
                            ),
                        );
                    } else if let Some(cwd) = &call.cwd
                        && !cwd.is_empty()
                        && !Path::new(cwd).is_absolute()
                    {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} cwd must be an absolute path, found '{cwd}'",
                                req.operation
                            ),
                        );
                    } else if call.is_fully_known() {
                        let argv = call.argv.as_ref().unwrap();
                        let stdin_nonempty = call.stdin_nonempty.unwrap();
                        let env = call.env.as_ref().unwrap();
                        let cwd = call.cwd.as_ref().unwrap();
                        if let Some((idx, _)) = grants.spawns.iter().enumerate().find(|(_, g)| {
                            &g.argv == argv
                                && (!stdin_nonempty || g.stdin)
                                && &g.env == env
                                && &g.cwd == cwd
                        }) {
                            usage.spawns_indices.insert(idx);
                        } else {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "{} call (argv={argv:?}, stdin={stdin_nonempty}, cwd={cwd:?}) is not granted in policy.spawns",
                                    req.operation
                                ),
                            );
                        }
                    } else {
                        usage.spawns_all = true;
                        // Even with partial unknowns, reject immediately if no spawn grant can possibly match!
                        let possible = grants.spawns.iter().any(|g| {
                            call.argv.as_ref().is_none_or(|a| &g.argv == a)
                                && call.stdin_nonempty.is_none_or(|s| !s || g.stdin)
                                && call.env.as_ref().is_none_or(|e| &g.env == e)
                                && call.cwd.as_ref().is_none_or(|c| &g.cwd == c)
                        });
                        if grants.spawns.is_empty() {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!("{} requires policy.spawns", req.operation),
                            );
                        } else if !possible {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "{} known arguments do not match any grant in policy.spawns",
                                    req.operation
                                ),
                            );
                        } else {
                            push_unknown(
                                unknowns,
                                req,
                                &call.unknown_reason(),
                                format!(
                                    "{} parameters are partially unknown statically; runtime enforces policy.spawns fail-closed",
                                    req.operation
                                ),
                            );
                        }
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.spawns_all = true;
                    if grants.spawns.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.spawns", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "{} command is unknown statically; runtime enforces policy.spawns fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            // `std.process.checked(path, argv)`: tries `spawns`, falls back to `processes`
            "process.checked" => match &req.target {
                TargetValue::Command(argv) => {
                    if let Some(prog) = argv.first()
                        && !Path::new(prog).is_absolute()
                    {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "std.process.checked requires an absolute program path, found '{prog}'"
                            ),
                        );
                    } else {
                        let spawn_match =
                            grants.spawns.iter().enumerate().find(|(_, g)| {
                                &g.argv == argv && g.env.is_empty() && g.cwd.is_empty()
                            });
                        if let Some((idx, _)) = spawn_match {
                            usage.spawns_indices.insert(idx);
                        } else if grants.processes.contains(argv) {
                            usage.processes_exact.insert(argv.clone());
                        } else {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "std.process.checked command {argv:?} is not granted in policy.spawns or policy.processes"
                                ),
                            );
                        }
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.spawns_all = true;
                    usage.processes_all = true;
                    if grants.spawns.is_empty() && grants.processes.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            "std.process.checked requires policy.spawns or policy.processes"
                                .to_owned(),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "std.process.checked command is unknown statically; runtime enforces policy.spawns/processes fail-closed"
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "process.start" => {
                usage.starts = true;
                if grants.starts.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.starts", req.operation),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        format!(
                            "{} command/output paths are unknown statically; runtime enforces policy.starts fail-closed",
                            req.operation
                        ),
                    );
                }
            }
            "process.start_handle" => {
                usage.starts = true;
                if grants.starts.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.starts", req.operation),
                    );
                }
            }
            "signals" => {
                usage.signals = true;
                if grants.signals.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.signals", req.operation),
                    );
                }
            }
            "db.statement" => match &req.target {
                TargetValue::Pair(db, stmt) if db != "*" => {
                    usage
                        .databases_used
                        .entry(db.clone())
                        .or_default()
                        .insert(stmt.clone());
                    match grants.databases.get(db) {
                        None => push_err(
                            errors,
                            req,
                            "denied_target",
                            format!("database '{db}' is not granted in policy.databases"),
                        ),
                        Some(_) if !grants.approves(db, stmt) => push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "statement '{stmt}' is not approved for database '{db}' in policy.databases"
                            ),
                        ),
                        _ => {}
                    }
                }
                TargetValue::Pair(_, stmt) => {
                    // `Db.query_in` / `Db.execute_in`: db handle is dynamic, statement is literal.
                    usage.databases_all = true;
                    let approved = grants.databases.keys().any(|db| grants.approves(db, stmt));
                    if !approved {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "statement '{stmt}' is not approved for any database in policy.databases"
                            ),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            "dynamic transaction database handle",
                            format!(
                                "database handle for {} is unknown statically; runtime verifies statement '{stmt}' against the transaction's database fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.databases_all = true;
                    if grants.databases.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.databases", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "database/statement for {} is unknown statically; runtime enforces policy.databases fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            "db.connect" => match &req.target {
                TargetValue::Literal(db) => {
                    usage.databases_used.entry(db.clone()).or_default();
                    if !grants.databases.contains_key(db) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!("database '{db}' is not granted in policy.databases"),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.databases_all = true;
                    if grants.databases.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            "Db.begin requires policy.databases".to_owned(),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "database name for Db.begin is unknown statically; runtime enforces policy.databases fail-closed"
                                .to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "db.handle" => {
                usage.databases_all = true;
                if grants.databases.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.databases", req.operation),
                    );
                }
            }
            "db.sqlite" => {
                usage.sqlite = true;
                if !grants.sqlite {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires 'sqlite: true' in policy", req.operation),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        format!(
                            "SQL query for {} is unknown statically; runtime enforces read-only sqlite sandbox",
                            req.operation
                        ),
                    );
                }
            }
            "db.database" => {
                usage.database = true;
                if !grants.database {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.database", req.operation),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        format!(
                            "statement for {} is unknown statically; runtime enforces policy.database fail-closed",
                            req.operation
                        ),
                    );
                }
            }
            "db.event_store" => {
                usage.event_store = true;
                if !grants.event_store {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.event_store", req.operation),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        format!(
                            "stream/key target for {} is unknown statically; runtime enforces policy.event_store sandbox fail-closed",
                            req.operation
                        ),
                    );
                }
            }
            "ai.generate" => {
                usage.ai = true;
                check_ai_service(
                    req,
                    "policy.ai",
                    grants.ai.as_ref(),
                    grants,
                    &mut usage,
                    errors,
                );
            }
            "ai.embed" => {
                usage.ai_embed = true;
                check_ai_service(
                    req,
                    "policy.ai_embed",
                    grants.ai_embed.as_ref(),
                    grants,
                    &mut usage,
                    errors,
                );
            }
            "ai.rerank" => {
                usage.ai_rerank = true;
                check_ai_service(
                    req,
                    "policy.ai_rerank",
                    grants.ai_rerank.as_ref(),
                    grants,
                    &mut usage,
                    errors,
                );
            }
            "ai.stream" => {
                usage.ai_stream = true;
                check_ai_service(
                    req,
                    "policy.ai_stream",
                    grants.ai_stream.as_ref(),
                    grants,
                    &mut usage,
                    errors,
                );
            }
            "ai.tools" => {
                usage.ai_tools = true;
                let ok = check_ai_service(
                    req,
                    "policy.ai_tools",
                    grants.ai_tools.as_ref(),
                    grants,
                    &mut usage,
                    errors,
                );
                if ok {
                    match &req.target {
                        TargetValue::Literal(tool_name) => {
                            if let Some(svc) = &grants.ai_tools
                                && !svc.tools.is_empty()
                                && !svc.tools.contains(tool_name)
                            {
                                push_err(
                                    errors,
                                    req,
                                    "denied_target",
                                    format!(
                                        "AI tool '{tool_name}' is not granted in policy.ai_tools.tools"
                                    ),
                                );
                            }
                        }
                        TargetValue::Unknown { reason } => {
                            push_unknown(
                                unknowns,
                                req,
                                reason,
                                "Ai.tool name is unknown statically; runtime enforces policy.ai_tools allowlist fail-closed"
                                    .to_owned(),
                            );
                        }
                        _ => {}
                    }
                }
            }
            "serial" => match &req.target {
                TargetValue::Literal(port) => {
                    usage.serial_ports.insert(port.clone());
                    if !grants.serial_ports.contains(port) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!("serial port '{port}' is not granted in policy.serial_ports"),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.serial_all = true;
                    if grants.serial_ports.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.serial_ports", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "serial port for {} is unknown statically; runtime enforces policy.serial_ports fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            "serial.handle" => {
                usage.serial_all = true;
                if grants.serial_ports.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.serial_ports", req.operation),
                    );
                }
            }
            "unsafe.c_abs" => {
                usage.c_abs = true;
                if !grants.c_abs {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "C.abs requires 'c_abs: true' in policy".to_owned(),
                    );
                }
            }
            "unsafe.c_functions" => match &req.target {
                TargetValue::Literal(sym) => {
                    usage.c_functions.insert(sym.clone());
                    if !grants.c_functions.contains(sym) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!("C function '{sym}' is not granted in policy.c_functions"),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.c_functions_all = true;
                    if grants.c_functions.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.c_functions", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "C function target is unknown statically".to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "unsafe.wit" => match &req.target {
                TargetValue::Literal(wmod) => {
                    usage.wit_modules.insert(wmod.clone());
                    if !grants.wit_modules.contains(wmod) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!("WIT module '{wmod}' is not granted in policy.wit_modules"),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.wit_modules_all = true;
                    if grants.wit_modules.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("{} requires policy.wit_modules", req.operation),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            format!(
                                "WIT module for {} is unknown statically; runtime enforces policy.wit_modules fail-closed",
                                req.operation
                            ),
                        );
                    }
                }
                _ => {}
            },
            "unsafe.wit_apply" => {
                usage.wit = true;
                if !grants.wit {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "Wit.apply requires policy.wit".to_owned(),
                    );
                }
            }
            // Effect-only fallback requirements (e.g. generic stdlib wrappers / callbacks)
            "effect.FileSystem" => {
                usage.fs_read = true;
                usage.fs_create = true;
                usage.fs_modify = true;
                usage.fs_temp = true;
                if !grants.has_any_fs() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared FileSystem effect has no filesystem grant in policy".to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "FileSystem operation target is unknown statically; verify concrete paths and modes"
                            .to_owned(),
                    );
                }
            }
            "effect.Network" => {
                usage.network_all = true;
                usage.http_all = true;
                usage.https_all = true;
                usage.tls_all = true;
                usage.dns_all = true;
                usage.listen_all = true;
                usage.tcp_listen_all = true;
                usage.udp = true;
                if !grants.has_any_network() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Network effect has no network grant in policy".to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Network operation target is unknown statically; runtime enforces allowlist fail-closed"
                            .to_owned(),
                    );
                }
            }
            "effect.Environment" => {
                usage.env_all = true;
                usage.system_all = true;
                if grants.environment.is_empty() && grants.system.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Environment effect has no environment or system grant in policy"
                            .to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Environment operation target is unknown statically; runtime enforces allowlist fail-closed"
                            .to_owned(),
                    );
                }
            }
            "effect.Process" => {
                usage.processes_all = true;
                usage.spawns_all = true;
                usage.starts = true;
                usage.signals = true;
                if grants.processes.is_empty()
                    && grants.spawns.is_empty()
                    && grants.starts.is_empty()
                    && grants.signals.is_empty()
                {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Process effect has no process or signal grant in policy"
                            .to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Process operation target is unknown statically; runtime enforces allowlist fail-closed"
                            .to_owned(),
                    );
                }
            }
            "effect.Clock" => {
                usage.clock = true;
                let allowed = match grants.clock {
                    Some(true) => true,
                    Some(false) => false,
                    None => target.clock_defaults_allowed(),
                };
                if !allowed {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!(
                            "declared Clock effect requires 'clock: true' for target '{}'",
                            target.as_str()
                        ),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Clock effect operation is unknown statically".to_owned(),
                    );
                }
            }
            "effect.Random" => {
                usage.random = true;
                if !grants.random {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Random effect requires 'random: true' in policy".to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Random effect operation is unknown statically".to_owned(),
                    );
                }
            }
            "effect.Database" => {
                usage.databases_all = true;
                usage.sqlite = true;
                usage.database = true;
                usage.event_store = true;
                if grants.databases.is_empty()
                    && !grants.sqlite
                    && !grants.database
                    && !grants.event_store
                {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Database effect has no database grant in policy".to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Database operation target is unknown statically; runtime enforces policy fail-closed"
                            .to_owned(),
                    );
                }
            }
            "effect.LLM" => {
                usage.ai = true;
                usage.ai_embed = true;
                usage.ai_rerank = true;
                usage.ai_stream = true;
                usage.ai_tools = true;
                usage.network_all = true;
                if grants.ai.is_none()
                    && grants.ai_embed.is_none()
                    && grants.ai_rerank.is_none()
                    && grants.ai_stream.is_none()
                    && grants.ai_tools.is_none()
                {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared LLM effect has no ai* grant in policy".to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "LLM operation target is unknown statically; runtime enforces ai* and network policy fail-closed"
                            .to_owned(),
                    );
                }
            }
            "effect.Serial" => {
                usage.serial_all = true;
                if grants.serial_ports.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Serial effect requires policy.serial_ports".to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Serial port target is unknown statically; runtime enforces policy.serial_ports fail-closed"
                            .to_owned(),
                    );
                }
            }
            "effect.Unsafe" => {
                usage.c_abs = true;
                usage.c_functions_all = true;
                usage.wit = true;
                usage.wit_modules_all = true;
                if !grants.c_abs
                    && grants.c_functions.is_empty()
                    && !grants.wit
                    && grants.wit_modules.is_empty()
                {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        "declared Unsafe effect has no c_abs/c_functions/wit grant in policy"
                            .to_owned(),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Unsafe operation target is unknown statically; runtime enforces policy fail-closed"
                            .to_owned(),
                    );
                }
            }
            _ => {}
        }
    }

    // 3. Detect overly broad / unused / redundant policy grants.
    collect_unused_grants(grants, raw_map, &usage, target, unused_grants);
}

fn mark_used_for_unsupported(usage: &mut GrantUsage, cap: &str) {
    match cap {
        "fs.read" => usage.fs_read = true,
        "fs.create" => usage.fs_create = true,
        "fs.modify" => usage.fs_modify = true,
        "fs.temp" => usage.fs_temp = true,
        "process.run" => usage.processes_all = true,
        "process.spawn" => usage.spawns_all = true,
        "process.start" | "process.start_handle" => usage.starts = true,
        "signals" => usage.signals = true,
        "unsafe.c_abs" => usage.c_abs = true,
        "unsafe.wit" => usage.wit_modules_all = true,
        "unsafe.wit_apply" => usage.wit = true,
        _ => {}
    }
}

/// Verify an AI service grant AND its companion `policy.network` (and `policy.tls`
/// when `tls_name` is set) grant per `host/ai.rs` and `host/ai/service.rs`.
fn check_ai_service(
    req: &Requirement,
    field: &str,
    service: Option<&AiServiceGrant>,
    grants: &PolicyGrants,
    usage: &mut GrantUsage,
    errors: &mut Vec<CheckError>,
) -> bool {
    let Some(svc) = service else {
        errors.push(CheckError {
            kind: "missing_capability",
            capability: Some(req.capability.clone()),
            operation: Some(req.operation.clone()),
            target: None,
            message: format!("{} requires {field}", req.operation),
            package: Some(req.package.clone()),
            location: Some(req.location.clone()),
        });
        return false;
    };
    let mut ok = true;
    if let Some(addr) = &svc.address {
        usage.network_addrs.insert(addr.clone());
        if !grants.network.contains(addr) {
            ok = false;
            errors.push(CheckError {
                kind: "missing_capability",
                capability: Some(req.capability.clone()),
                operation: Some(req.operation.clone()),
                target: Some(addr.clone()),
                message: format!(
                    "{} requires AI service address '{addr}' (from {field}) to also be granted in policy.network",
                    req.operation
                ),
                package: Some(req.package.clone()),
                location: Some(req.location.clone()),
            });
        }
        if let Some(tls_name) = &svc.tls_name {
            usage.tls_endpoints.insert((tls_name.clone(), addr.clone()));
            if !grants.tls.contains(&(tls_name.clone(), addr.clone())) {
                ok = false;
                errors.push(CheckError {
                    kind: "missing_capability",
                    capability: Some(req.capability.clone()),
                    operation: Some(req.operation.clone()),
                    target: Some(format!("{tls_name}@{addr}")),
                    message: format!(
                        "{} requires TLS endpoint ('{tls_name}', '{addr}') (from {field}.tls_name) in policy.tls",
                        req.operation
                    ),
                    package: Some(req.package.clone()),
                    location: Some(req.location.clone()),
                });
            }
        }
    }
    ok
}

fn check_fs_path(
    req: &Requirement,
    errors: &mut Vec<CheckError>,
    unknowns: &mut Vec<UnknownNotice>,
) {
    match &req.target {
        TargetValue::Literal(p) => {
            if let Err(reason) = valid_relative_sandbox_path(p) {
                errors.push(CheckError {
                    kind: "denied_target",
                    capability: Some(req.capability.clone()),
                    operation: Some(req.operation.clone()),
                    target: Some(req.target.display()),
                    message: format!("{} path {p:?} is invalid: {reason}", req.operation),
                    package: Some(req.package.clone()),
                    location: Some(req.location.clone()),
                });
            }
        }
        TargetValue::Pair(a, b) => {
            for p in [a, b] {
                if let Err(reason) = valid_relative_sandbox_path(p) {
                    errors.push(CheckError {
                        kind: "denied_target",
                        capability: Some(req.capability.clone()),
                        operation: Some(req.operation.clone()),
                        target: Some(req.target.display()),
                        message: format!("{} path {p:?} is invalid: {reason}", req.operation),
                        package: Some(req.package.clone()),
                        location: Some(req.location.clone()),
                    });
                }
            }
        }
        TargetValue::Unknown { reason } => {
            unknowns.push(UnknownNotice {
                capability: req.capability.clone(),
                operation: req.operation.clone(),
                reason: reason.clone(),
                message: format!(
                    "target path for {} is unknown statically; runtime enforces root sandbox fail-closed",
                    req.operation
                ),
                package: req.package.clone(),
                location: req.location.clone(),
            });
        }
        _ => {}
    }
}

fn collect_unused_grants(
    grants: &PolicyGrants,
    raw_map: &Map<String, Value>,
    usage: &GrantUsage,
    target: TargetKind,
    out: &mut Vec<UnusedGrant>,
) {
    let mut push = |grant: String, reason: &str| {
        out.push(UnusedGrant {
            message: format!("unused policy grant '{grant}': {reason}"),
            grant,
        });
    };

    // Filesystem grants
    if grants.unified_files {
        if grants.fs_read && !usage.fs_read {
            push(
                "files.allow[read]".into(),
                "program does not require filesystem read",
            );
        }
        if grants.fs_create && !usage.fs_create {
            push(
                "files.allow[create]".into(),
                "program does not require filesystem create",
            );
        }
        if grants.fs_modify && !usage.fs_modify {
            push(
                "files.allow[modify]".into(),
                "program does not require filesystem modify",
            );
        }
        if grants.fs_temp && !usage.fs_temp {
            push(
                "files.temp".into(),
                "program does not require temporary files",
            );
        }
    } else {
        if grants.fs_read && !usage.fs_read {
            push(
                "read_root".into(),
                "program does not require filesystem read",
            );
        }
        if grants.fs_create && !usage.fs_create {
            push(
                "create_root".into(),
                "program does not require filesystem create",
            );
        }
        if grants.fs_modify && !usage.fs_modify {
            let name = if target.is_wasi_family() && raw_map.contains_key("write_root") {
                "write_root"
            } else {
                "modify_root"
            };
            push(name.into(), "program does not require filesystem modify");
        }
    }
    if raw_map.contains_key("file_limit") && !(usage.fs_read || usage.fs_create || usage.fs_modify)
    {
        push(
            "file_limit".into(),
            "program does not use filesystem operations",
        );
    }

    // Environment
    if !usage.env_all {
        for var in &grants.environment {
            if !usage.env_keys.contains(var) {
                push(
                    format!("environment[{var}]"),
                    "program does not read this environment variable",
                );
            }
        }
    }

    // System facts
    if !usage.system_all {
        for fact in &grants.system {
            if !usage.system_facts.contains(fact) {
                push(
                    format!("system[{fact}]"),
                    "program does not query this host system fact",
                );
            }
        }
    }

    // Clock & Random
    if grants.clock == Some(true) && !usage.clock {
        push("clock".into(), "program does not require Clock");
    }
    if grants.random && !usage.random {
        push("random".into(), "program does not require Random");
    }

    // Network
    if !usage.network_all {
        for addr in &grants.network {
            let port_used = addr
                .parse::<SocketAddr>()
                .ok()
                .is_some_and(|sock| usage.network_ports.contains(&sock.port()));
            if !usage.network_addrs.contains(addr) && !port_used {
                push(
                    format!("network[{addr}]"),
                    "program does not connect to this address",
                );
            }
        }
    }
    if !usage.https_all {
        for host in grants.https_hosts.difference(&usage.https_hosts) {
            push(
                format!("https_hosts[{host}]"),
                "program does not request this HTTPS host",
            );
        }
    }
    if !usage.http_all {
        for host in &grants.http {
            if !usage.http_hosts.contains(host) {
                push(
                    format!("http[{host}]"),
                    "program does not request this HTTP host",
                );
            }
        }
    }
    if !usage.tls_all {
        for (name, addr) in &grants.tls {
            if !usage.tls_endpoints.contains(&(name.clone(), addr.clone())) {
                push(
                    format!("tls[{name}@{addr}]"),
                    "program does not open TLS to this endpoint",
                );
            }
        }
    }
    if !usage.http3_all {
        for addr in &grants.http3 {
            if !usage.http3_addrs.contains(addr) {
                push(
                    format!("http3[{addr}]"),
                    "program does not send HTTP/3 requests to this address",
                );
            }
        }
    }
    if !usage.dns_all {
        for host in &grants.dns {
            if !usage.dns_names.contains(host) {
                push(
                    format!("dns[{host}]"),
                    "program does not resolve this DNS name",
                );
            }
        }
    }
    if !usage.listen_all {
        for addr in &grants.listen {
            if !usage.listen_addrs.contains(addr) {
                push(
                    format!("listen[{addr}]"),
                    "program does not listen on this address",
                );
            }
        }
    }
    if !usage.tls_listen_all {
        for addr in &grants.tls_listen {
            if !usage.tls_listen_addrs.contains(addr) {
                push(
                    format!("tls_listen[{addr}]"),
                    "program does not serve TLS on this address",
                );
            }
        }
    }
    if !usage.tcp_listen_all {
        for addr in &grants.tcp_listen {
            if !usage.tcp_listen_addrs.contains(addr) {
                push(
                    format!("tcp_listen[{addr}]"),
                    "program does not open a TCP listener on this address",
                );
            }
        }
    }
    if !grants.udp_binds.is_empty() && !usage.udp {
        push("udp".into(), "program does not use UDP sockets");
    }
    if !grants.webrtc.is_empty() && !usage.webrtc {
        push("webrtc".into(), "program does not use WebRTC");
    }
    if !usage.smtp_all {
        for (name, addr) in &grants.smtp {
            if !usage.smtp_endpoints.contains(&(name.clone(), addr.clone())) {
                push(
                    format!("smtp[{name}@{addr}]"),
                    "program does not send SMTP mail through this server",
                );
            }
        }
    }

    // Processes, Spawns, Starts & Signals
    if !usage.processes_all {
        for cmd in &grants.processes {
            if !usage.processes_exact.contains(cmd) {
                push(
                    format!("processes[{}]", cmd.join(" ")),
                    "program does not invoke this command",
                );
            }
        }
    }
    if !usage.spawns_all {
        for (idx, sp) in grants.spawns.iter().enumerate() {
            if !usage.spawns_indices.contains(&idx) {
                push(
                    format!("spawns[{}]", sp.argv.join(" ")),
                    "program does not spawn this command",
                );
            }
        }
    }
    if !grants.starts.is_empty() && !usage.starts {
        for st in &grants.starts {
            push(
                format!("starts[{}]", st.display_label()),
                "program does not start this long-running process",
            );
        }
    }
    if !grants.signals.is_empty() && !usage.signals {
        push("signals".into(), "program does not intercept OS signals");
    }

    // Databases & EventStore
    if grants.sqlite && !usage.sqlite {
        push("sqlite".into(), "program does not use Sql.*");
    }
    if grants.database && !usage.database {
        push("database".into(), "program does not use Sql.transaction*");
    }
    if !usage.databases_all {
        for (db, stmts) in &grants.databases {
            match usage.databases_used.get(db) {
                None => push(
                    format!("databases[{db}]"),
                    "program does not access this database",
                ),
                Some(used_stmts) => {
                    for s in stmts {
                        if !used_stmts.contains(s) {
                            push(
                                format!("databases[{db}].statements[{s}]"),
                                "program does not invoke this statement",
                            );
                        }
                    }
                    // A library comes as a whole, so a single unused
                    // statement of it is no excess grant.
                    for (alias, names) in grants.library_statements.get(db).into_iter().flatten() {
                        if used_stmts.is_disjoint(names) {
                            push(
                                format!("databases[{db}].statements_from[{alias}]"),
                                "program does not invoke any statement of this library",
                            );
                        }
                    }
                }
            }
        }
    }
    if grants.event_store && !usage.event_store {
        push("event_store".into(), "program does not use EventStore");
    }

    // AI
    if grants.ai.is_some() && !usage.ai {
        push("ai".into(), "program does not call Ai.generate/chat");
    }
    if grants.ai_embed.is_some() && !usage.ai_embed {
        push("ai_embed".into(), "program does not call Ai.embed*");
    }
    if grants.ai_rerank.is_some() && !usage.ai_rerank {
        push("ai_rerank".into(), "program does not call Ai.rerank");
    }
    if grants.ai_stream.is_some() && !usage.ai_stream {
        push("ai_stream".into(), "program does not call Ai.stream*");
    }
    if grants.ai_tools.is_some() && !usage.ai_tools {
        push("ai_tools".into(), "program does not call Ai.tool");
    }

    // Serial & Unsafe
    if !usage.serial_all {
        for port in &grants.serial_ports {
            if !usage.serial_ports.contains(port) {
                push(
                    format!("serial_ports[{port}]"),
                    "program does not open this serial port",
                );
            }
        }
    }
    if grants.c_abs && !usage.c_abs {
        push("c_abs".into(), "program does not call C.abs");
    }
    if !usage.c_functions_all {
        for sym in &grants.c_functions {
            if !usage.c_functions.contains(sym) {
                push(
                    format!("c_functions[{sym}]"),
                    "program does not declare this extern C function",
                );
            }
        }
    }
    if grants.wit && !usage.wit {
        push("wit".into(), "program does not call Wit.apply");
    }
    if !usage.wit_modules_all {
        for wmod in &grants.wit_modules {
            if !usage.wit_modules.contains(wmod) {
                push(
                    format!("wit_modules[{wmod}]"),
                    "program does not call this WIT module",
                );
            }
        }
    }
}

// ============================================================================
// Human-Readable Output Formatters
// ============================================================================

fn print_explain_text(analysis: &AnalysisResult) {
    println!("Policy explanation (fail-closed, non-executing)");
    println!("Entry: {}", analysis.entry);
    if analysis.declared_effects.is_empty() {
        println!("Declared effects: (none)");
    } else {
        println!("Declared effects: {}", analysis.declared_effects.join(", "));
    }

    let dep_modules: Vec<&ModuleReport> = analysis
        .modules
        .iter()
        .filter(|m| m.is_dependency)
        .collect();
    if !dep_modules.is_empty() {
        println!("Dependencies inspected:");
        for m in dep_modules {
            let effs = if m.declared_effects.is_empty() {
                "(pure)".to_owned()
            } else {
                m.declared_effects.join(", ")
            };
            println!("  - {} ({}): effects [{}]", m.package, m.path, effs);
        }
    }

    if analysis.requirements.is_empty() {
        println!("Required capabilities: (none)");
        return;
    }

    println!("Required capabilities:");
    let mut unknown_count = 0usize;
    for req in &analysis.requirements {
        if req.target.is_unknown() {
            unknown_count += 1;
        }
        let fields = if req.policy_fields.is_empty() {
            "none".to_owned()
        } else {
            req.policy_fields.join(" | ")
        };
        let scope = if req.is_dependency {
            format!(" [dep:{}]", req.package)
        } else {
            String::new()
        };
        println!(
            "  - {} ({}) at {}{} | target: {} | policy: {}",
            req.capability,
            req.operation,
            req.location.format_short(),
            scope,
            req.target.display(),
            fields
        );
    }

    if unknown_count > 0 {
        println!(
            "Note: {unknown_count} operation(s) have statically unknown targets; Shiki fails closed and never auto-guesses allow rules."
        );
    }
}

fn print_check_text(
    analysis: &AnalysisResult,
    policy_path: &str,
    target: TargetKind,
    target_validation: &Result<(), String>,
    errors: &[CheckError],
    unknowns: &[UnknownNotice],
    unused_grants: &[UnusedGrant],
) {
    println!(
        "Policy check: {} (policy: {}, target: {})",
        analysis.entry,
        policy_path,
        target.as_str()
    );
    match target_validation {
        Ok(()) => println!("Target validator ({}): ok", target.as_str()),
        Err(msg) => println!("Target validator ({}): FAILED — {msg}", target.as_str()),
    }

    for err in errors {
        if err.kind == "target_policy_invalid" {
            eprintln!("error[policy-target]: {}", err.message);
        } else if let Some(loc) = &err.location {
            eprintln!("{}: error[policy]: {}", loc.format_short(), err.message);
        } else {
            eprintln!("error[policy]: {}", err.message);
        }
    }

    for unk in unknowns {
        println!(
            "{}: warning[unknown]: {}",
            unk.location.format_short(),
            unk.message
        );
    }

    for unused in unused_grants {
        println!("warning[unused-grant]: {}", unused.message);
    }

    if errors.is_empty() {
        println!(
            "Result: ok (0 error(s), {} unknown target warning(s), {} unused grant warning(s))",
            unknowns.len(),
            unused_grants.len()
        );
    } else {
        println!(
            "Result: FAILED ({} error(s), {} unknown target warning(s), {} unused grant warning(s))",
            errors.len(),
            unknowns.len(),
            unused_grants.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_tokens_only(source: &str) -> Vec<Requirement> {
        let module = ModuleSource {
            package: "root".to_owned(),
            path: "test.shiki".to_owned(),
            source: source.to_owned(),
            is_dependency: false,
        };
        let lines = Lines::new(&module.source);
        let std_imports = StdImports::from_source(&module.source);
        let mut out = Vec::new();
        let mut uses_process_start_handle = false;
        let mut ctx = ExtractCtx {
            module: &module,
            lines: &lines,
            std_imports: &std_imports,
            out: &mut out,
            uses_process_start_handle: &mut uses_process_start_handle,
        };
        scan_tokens_for_requirements(&mut ctx);
        out
    }

    #[test]
    fn token_scanner_inspects_fstring_interpolations_and_pipes() {
        let src = r#"linear struct Token { id: Int }

async fn run_all(path: String, key: String, dyn_out: String) effects { Async, FileSystem, Environment } {
  let _ = f"val={await Env.get(key)} and fixed={await Fs.read_text("inside.txt")}"
  let _ = await (path |> Fs.read_text)
  let _ = await ("fixed.txt" |> Fs.read_text)
  let _ = await ("out.txt" |> Fs.write_text("data"))
  let _ = await (dyn_out |> Fs.write_text("data"))
}
"#;
        let reqs = scan_tokens_only(src);

        // 1. Inside f"{...}" interpolation: Env.get(key) -> unknown, Fs.read_text("inside.txt") -> literal
        assert!(
            reqs.iter()
                .any(|r| r.operation == "Env.get" && r.target.is_unknown()),
            "expected unknown Env.get inside f-string interpolation: {reqs:?}"
        );
        assert!(
            reqs.iter().any(|r| r.operation == "Fs.read_text"
                && r.target == TargetValue::Literal("inside.txt".to_owned())),
            "expected literal Fs.read_text inside f-string interpolation: {reqs:?}"
        );

        // 2. Pipe without parens: `path |> Fs.read_text` -> unknown, `"fixed.txt" |> Fs.read_text` -> literal
        assert!(
            reqs.iter()
                .any(|r| r.operation == "Fs.read_text" && r.target.is_unknown()),
            "expected unknown piped Fs.read_text without parens: {reqs:?}"
        );
        assert!(
            reqs.iter().any(|r| r.operation == "Fs.read_text"
                && r.target == TargetValue::Literal("fixed.txt".to_owned())),
            "expected literal piped Fs.read_text without parens: {reqs:?}"
        );

        // 3. Pipe with args: `"out.txt" |> Fs.write_text("data")` -> path is "out.txt" (NOT "data"!),
        //    and `dyn_out |> Fs.write_text("data")` -> path is unknown (NOT "data"!)
        assert!(
            reqs.iter().any(|r| r.operation == "Fs.write_text"
                && r.target == TargetValue::Literal("out.txt".to_owned())),
            "expected literal piped Fs.write_text path 'out.txt': {reqs:?}"
        );
        assert!(
            reqs.iter()
                .any(|r| r.operation == "Fs.write_text" && r.target.is_unknown()),
            "expected unknown piped Fs.write_text when LHS is dynamic: {reqs:?}"
        );
        assert!(
            !reqs.iter().any(|r| r.operation == "Fs.write_text"
                && r.target == TargetValue::Literal("data".to_owned())),
            "must never misread piped content arg 'data' as file path: {reqs:?}"
        );
    }

    #[test]
    fn token_scanner_does_not_discharge_eager_handler_arguments() {
        let src = r#"async fn demo() effects { Async, FileSystem } {
  let _ = await Fs.handle_read(Fs.read_text("mock.txt"), fake)
  let _ = await Fs.handle_read(work(await Fs.read_text("secret.txt")?), fake)
}
"#;
        let reqs = scan_tokens_only(src);
        assert!(
            !reqs
                .iter()
                .any(|r| r.target == TargetValue::Literal("mock.txt".to_owned())),
            "direct handled call must be discharged: {reqs:?}"
        );
        assert!(
            reqs.iter().any(|r| r.operation == "Fs.read_text"
                && r.target == TargetValue::Literal("secret.txt".to_owned())),
            "eager argument inside handler must NOT be discharged: {reqs:?}"
        );
    }

    #[test]
    fn disambiguate_path_prevents_locked_package_collisions() {
        let mut used = BTreeSet::new();
        let a = disambiguate_path(&mut used, "util/lib.shiki", 1);
        let b = disambiguate_path(&mut used, "util/lib.shiki", 2);
        let c = disambiguate_path(&mut used, "util/lib.shiki", 2);
        assert_eq!(a, "util/lib.shiki");
        assert_eq!(b, "#2:util/lib.shiki");
        assert_eq!(c, "#2_1:util/lib.shiki");
    }
}
