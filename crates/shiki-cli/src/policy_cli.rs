//! `shiki policy explain` and `shiki policy check` (Issue #749):
//! - Strictly non-executing static inspection of declared effects (via Stage 2
//!   `module-info` query) and host-call sites across the target package and
//!   all resolved dependency packages.
//! - Fail-closed reporting: dynamically computed resource targets (URL/host,
//!   paths, env var names, SQL statements, command arguments, etc.) are always
//!   reported explicitly as `unknown`, never guessed or synthesized into allow
//!   rules.
//! - Target-specific validation reuses `compiler_host::validate_policy_for_target`
//!   (Native / WASI / WASI Preview 2 / Interpreter) with zero divergence.
use crate::{Project, lines::Lines, package};
use serde_json::{Map, Value, json};
use shiki_compiler::{compiler_host, stage2_detect, stage2_query};
use shiki_syntax::{Expr, ExprKind, Kind, Literal, Span, Statement};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
};

const POLICY_SCHEMA: u32 = 1;
const VALID_TARGETS: &[&str] = &["interpreter", "native", "wasi", "wasm", "wasip2"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TargetKind {
    Interpreter,
    Native,
    Wasi,
    Wasm,
    Wasip2,
}

impl TargetKind {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "interpreter" => Some(Self::Interpreter),
            "native" => Some(Self::Native),
            "wasi" => Some(Self::Wasi),
            "wasm" => Some(Self::Wasm),
            "wasip2" => Some(Self::Wasip2),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            Self::Native => "native",
            Self::Wasi => "wasi",
            Self::Wasm => "wasm",
            Self::Wasip2 => "wasip2",
        }
    }

    fn is_wasi_family(self) -> bool {
        matches!(self, Self::Wasi | Self::Wasm | Self::Wasip2)
    }

    fn is_wasip2(self) -> bool {
        matches!(self, Self::Wasip2)
    }

    fn clock_defaults_allowed(self) -> bool {
        matches!(self, Self::Interpreter)
    }

    fn supports_capability(self, cap: &str) -> bool {
        match self {
            Self::Interpreter => true,
            Self::Native => !matches!(cap, "unsafe.c_abs" | "unsafe.wit" | "unsafe.wit_apply"),
            Self::Wasi | Self::Wasm => matches!(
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
enum TargetValue {
    None,
    Literal(String),
    Pair(String, String),
    Command(Vec<String>),
    Unknown { reason: String },
}

impl TargetValue {
    fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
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
            Self::Unknown { reason } => json!({ "kind": "unknown", "reason": reason }),
        }
    }

    fn display(&self) -> String {
        match self {
            Self::None => "-".to_owned(),
            Self::Literal(v) => format!("{v:?}"),
            Self::Pair(a, b) => format!("{a:?} ({b:?})"),
            Self::Command(argv) => format!("{argv:?}"),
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
            "missing subcommand for shiki policy; expected 'explain' or 'check'",
            json_hint,
        );
    };
    match sub.as_str() {
        "explain" => run_explain(rest),
        "check" => run_check(rest),
        "init" => policy_usage_error(
            "shiki policy does not provide 'init' because capability allowlists cannot be safely auto-generated; use 'shiki policy explain' and 'shiki policy check'",
            json_hint,
        ),
        other => {
            let hint = shiki_syntax::suggest::did_you_mean(other, ["explain", "check"]);
            policy_usage_error(
                &format!(
                    "unknown policy subcommand '{other}'{hint}; expected 'explain' or 'check'"
                ),
                json_hint,
            )
        }
    }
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
            .filter_map(|r| match &r.target {
                TargetValue::Unknown { reason } => Some(json!({
                    "capability": r.capability,
                    "operation": r.operation,
                    "reason": reason,
                    "package": r.package,
                    "location": r.location.to_json(),
                })),
                _ => None,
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
                    return invalid_value("--target", val, VALID_TARGETS, json_hint);
                }
                target_name = val.map(str::to_owned);
            }
            s if s.starts_with("--target=") => {
                if target_name.is_some() {
                    return policy_usage_error("duplicate option '--target'", json_hint);
                }
                let val = s.split_once('=').map(|(_, v)| v);
                if val.and_then(TargetKind::parse).is_none() {
                    return invalid_value("--target", val, VALID_TARGETS, json_hint);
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

    let analysis = match analyze_target(path.as_deref(), &opts) {
        Ok(a) => a,
        Err((p, msg)) => {
            return policy_runtime_error("policy check", &msg, p.as_deref(), json_output);
        }
    };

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
        let grants = PolicyGrants::from_json(&raw_map, target);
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
) -> Result<Project, (Option<String>, String)> {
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

fn collect_project_modules(
    project: &Project,
) -> Result<(String, Vec<ModuleSource>), (Option<String>, String)> {
    let mut modules = Vec::new();
    let mut seen_keys = BTreeSet::new();

    let entry_display = project.entry.display().to_string();

    if project.loose {
        let entry_src = fs::read_to_string(&project.entry)
            .map_err(|e| (Some(entry_display.clone()), e.to_string()))?;
        seen_keys.insert((0usize, entry_display.clone()));
        modules.push(ModuleSource {
            package: "root".to_owned(),
            path: entry_display.clone(),
            source: entry_src.clone(),
            is_dependency: false,
        });
        // Follow local non-stdlib imports transitively.
        let mut pending: Vec<String> = crate::imports::parse_imports(&entry_src)
            .unwrap_or_default()
            .into_iter()
            .map(|i| i.path)
            .collect();
        while let Some(imp) = pending.pop() {
            if imp.starts_with("std.") {
                continue;
            }
            let (pkg_id, module) = project.resolve(0, &imp);
            let file_path = project.module_file(pkg_id, &module);
            let key = (pkg_id, file_path.display().to_string());
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&file_path) {
                if let Ok(nested) = crate::imports::parse_imports(&text) {
                    pending.extend(nested.into_iter().map(|i| i.path));
                }
                modules.push(ModuleSource {
                    package: package_label(project, pkg_id),
                    path: key.1,
                    source: text,
                    is_dependency: pkg_id != 0,
                });
            }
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
                let display = format!("{label}/{rel_key}");
                if !seen_keys.insert((id, display.clone())) {
                    continue;
                }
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
                let display = file.display().to_string();
                if !seen_keys.insert((id, display.clone())) {
                    continue;
                }
                let text = fs::read_to_string(&file)
                    .map_err(|e| (Some(display.clone()), e.to_string()))?;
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

type PolicyError = (Option<String>, String);
type ModuleEffects = (Option<String>, Vec<String>);

fn query_declared_effects(modules: &[ModuleSource]) -> Result<Vec<ModuleEffects>, PolicyError> {
    let query_inputs: Vec<(&str, &str)> = modules
        .iter()
        .map(|m| (m.path.as_str(), m.source.as_str()))
        .collect();

    match stage2_query::query_module_info(&query_inputs) {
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
                let info = shiki_syntax::module_info(&m.source)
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
) -> Result<AnalysisResult, (Option<String>, String)> {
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
        extract_module_requirements(m, &mut requirements);
        module_reports.push(ModuleReport {
            package: m.package.clone(),
            path: m.path.clone(),
            module_name,
            declared_effects,
            is_dependency: m.is_dependency,
        });
    }

    // Fail-closed: if any policy-gated effect is declared in the project or
    // its dependencies without any direct host call observed anywhere in the
    // resolved sources (e.g. via a stdlib wrapper like `std.web` or `std.fs`
    // or a higher-order callback), emit an explicit `unknown`-target
    // requirement so `explain` and `check` never miss it.
    let observed_effects: BTreeSet<String> =
        requirements.iter().map(|r| r.effect.clone()).collect();
    for mr in &module_reports {
        for eff in &mr.declared_effects {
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
// Static Host-Call Inspection (AST + Phase 17 Token Fallback)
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
    StaticLiteral(&'static str),
    DbInStatement,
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
        "Http.get" | "Http.request" | "Http.connect" | "Tcp.exchange" | "Tcp.connect"
        | "WebSocket.exchange" | "WebSocket.connect" | "Rpc.call" | "Rpc.call_int"
        | "Rpc.call_json" => OpSpec {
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
            policy_fields: &["network", "tls", "http"],
            target_mode: ArgPair(0, 1),
        },
        "Http3.request" => OpSpec {
            capability: "network.http3",
            effect: "Network",
            policy_fields: &["http3"],
            target_mode: ArgPair(0, 1),
        },
        "Dns.resolve" => OpSpec {
            capability: "network.dns",
            effect: "Network",
            policy_fields: &["dns", "network"],
            target_mode: ArgString(0),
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
            policy_fields: &["smtp"],
            target_mode: ArgString(0),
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

        // Process & Signals
        "Process.run" => OpSpec {
            capability: "process.run",
            effect: "Process",
            policy_fields: &["processes"],
            target_mode: ProcessArgv,
        },
        "Process.spawn" => OpSpec {
            capability: "process.spawn",
            effect: "Process",
            policy_fields: &["spawns", "processes"],
            target_mode: ProcessArgv,
        },
        "Process.start" => OpSpec {
            capability: "process.start",
            effect: "Process",
            policy_fields: &["starts"],
            target_mode: ArgString(0),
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
            policy_fields: &["ai"],
            target_mode: None,
        },
        "Ai.embed" | "Ai.embed_batch" => OpSpec {
            capability: "ai.embed",
            effect: "LLM",
            policy_fields: &["ai_embed"],
            target_mode: None,
        },
        "Ai.rerank" => OpSpec {
            capability: "ai.rerank",
            effect: "LLM",
            policy_fields: &["ai_rerank"],
            target_mode: None,
        },
        "Ai.stream" | "Ai.next" | "Ai.cancel" => OpSpec {
            capability: "ai.stream",
            effect: "LLM",
            policy_fields: &["ai_stream"],
            target_mode: None,
        },
        "Ai.tool" => OpSpec {
            capability: "ai.tools",
            effect: "LLM",
            policy_fields: &["ai_tools"],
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

fn host_handler_substitutions(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "Fs.handle_read" => Some(&["Fs.read_text"]),
        "Fs.handle_read_bytes" => Some(&["Fs.read_bytes"]),
        "Http.handle" => Some(&["Http.get"]),
        "Http.handle_request" => Some(&["Http.request"]),
        "Random.handle" => Some(&["Random.bytes", "Uuid.v4"]),
        "Clock.handle" => Some(&["Clock.now_millis", "Clock.monotonic_nanos", "Task.sleep"]),
        "Db.handle" => Some(&["Db.query", "Db.execute", "Db.query_in", "Db.execute_in"]),
        "Console.capture" | "Console.handle" => Some(&["println", "print", "eprintln"]),
        _ => None,
    }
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

fn extract_module_requirements(module: &ModuleSource, out: &mut Vec<Requirement>) {
    let lines = Lines::new(&module.source);
    // Strictly non-executing parse (`parse_syntax` never evaluates comptime
    // blocks or expands macros). When Phase 17 syntax is present, Stage 2's
    // `module-info` has already validated the syntax, so we run our Phase-17
    // capable token scanner instead of failing or falling back to execution.
    if let Ok(program) = shiki_syntax::parse_syntax(&module.source) {
        let mut active_handlers: Vec<&'static str> = Vec::new();
        for f in &program.functions {
            if f.extern_c {
                out.push(Requirement {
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
            walk_expr(&f.body, module, &lines, &mut active_handlers, out);
        }
        for imp in &program.impls {
            for m in &imp.methods {
                walk_expr(&m.body, module, &lines, &mut active_handlers, out);
            }
        }
        for tr in program.traits.iter().chain(&program.templates) {
            for d in &tr.defaults {
                walk_expr(&d.body, module, &lines, &mut active_handlers, out);
            }
        }
    } else {
        scan_tokens_for_requirements(module, &lines, out);
    }
}

fn expr_string_literal(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Lit(Literal::String(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn extract_ast_target(mode: TargetExtractMode, args: &[Expr]) -> TargetValue {
    match mode {
        TargetExtractMode::None => TargetValue::None,
        TargetExtractMode::StaticLiteral(s) => TargetValue::Literal(s.to_owned()),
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
        TargetExtractMode::ProcessArgv => {
            let Some(prog) = args.first().and_then(expr_string_literal) else {
                return TargetValue::Unknown {
                    reason: "dynamic command program".to_owned(),
                };
            };
            let Some(Expr {
                kind: ExprKind::Array(items),
                ..
            }) = args.get(1)
            else {
                return TargetValue::Unknown {
                    reason: "dynamic command arguments".to_owned(),
                };
            };
            let mut argv = vec![prog];
            for item in items {
                let Some(s) = expr_string_literal(item) else {
                    return TargetValue::Unknown {
                        reason: "dynamic command argument element".to_owned(),
                    };
                };
                argv.push(s);
            }
            TargetValue::Command(argv)
        }
    }
}

fn record_ast_call(
    op_name: &str,
    span: Span,
    args: &[Expr],
    module: &ModuleSource,
    lines: &Lines<'_>,
    active_handlers: &mut Vec<&'static str>,
    out: &mut Vec<Requirement>,
) -> bool {
    if let Some(handled) = host_handler_substitutions(op_name) {
        if let Some(first) = args.first() {
            let prev_len = active_handlers.len();
            active_handlers.extend_from_slice(handled);
            walk_expr(first, module, lines, active_handlers, out);
            active_handlers.truncate(prev_len);
        }
        for rest in args.iter().skip(1) {
            walk_expr(rest, module, lines, active_handlers, out);
        }
        return true;
    }

    if !active_handlers.contains(&op_name)
        && let Some(spec) = classify_host_operation(op_name)
    {
        let target = extract_ast_target(spec.target_mode, args);
        out.push(Requirement {
            capability: spec.capability.to_owned(),
            effect: spec.effect.to_owned(),
            operation: op_name.to_owned(),
            policy_fields: spec.policy_fields.iter().map(|s| (*s).to_owned()).collect(),
            target,
            package: module.package.clone(),
            is_dependency: module.is_dependency,
            location: make_location(&module.path, lines, span.start, span.end),
        });
    }
    false
}

fn walk_expr(
    e: &Expr,
    module: &ModuleSource,
    lines: &Lines<'_>,
    active_handlers: &mut Vec<&'static str>,
    out: &mut Vec<Requirement>,
) {
    use ExprKind::*;
    match &e.kind {
        Call(callee, args) => {
            if record_ast_call(
                &callee.name.text,
                e.span,
                args,
                module,
                lines,
                active_handlers,
                out,
            ) {
                return;
            }
            for arg in args {
                walk_expr(arg, module, lines, active_handlers, out);
            }
        }
        Method(recv, method, args) => {
            if let Var(ns) = &recv.kind {
                let op_name = format!("{}.{}", ns.text, method.text);
                if record_ast_call(&op_name, e.span, args, module, lines, active_handlers, out) {
                    return;
                }
            }
            walk_expr(recv, module, lines, active_handlers, out);
            for arg in args {
                walk_expr(arg, module, lines, active_handlers, out);
            }
        }
        Apply(f, args) => {
            walk_expr(f, module, lines, active_handlers, out);
            for arg in args {
                walk_expr(arg, module, lines, active_handlers, out);
            }
        }
        Block(stmts, tail) => {
            for stmt in stmts {
                match stmt {
                    Statement::Assert(v)
                    | Statement::Bind(_, _, v)
                    | Statement::Let { value: v, .. }
                    | Statement::Discard(v) => walk_expr(v, module, lines, active_handlers, out),
                    Statement::Assign(_, path, _, v) => {
                        for step in path {
                            if let shiki_syntax::Place::Index(idx) = step {
                                walk_expr(idx, module, lines, active_handlers, out);
                            }
                        }
                        walk_expr(v, module, lines, active_handlers, out);
                    }
                }
            }
            if let Some(t) = tail {
                walk_expr(t, module, lines, active_handlers, out);
            }
        }
        While(c, _, b) | For(_, c, _, b) => {
            walk_expr(c, module, lines, active_handlers, out);
            walk_expr(b, module, lines, active_handlers, out);
        }
        If(c, y, n) => {
            walk_expr(c, module, lines, active_handlers, out);
            walk_expr(y, module, lines, active_handlers, out);
            if let Some(n) = n {
                walk_expr(n, module, lines, active_handlers, out);
            }
        }
        Match(v, arms) => {
            walk_expr(v, module, lines, active_handlers, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    walk_expr(g, module, lines, active_handlers, out);
                }
                walk_expr(&arm.body, module, lines, active_handlers, out);
            }
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            for (_, v) in fields {
                walk_expr(v, module, lines, active_handlers, out);
            }
        }
        Update(_, fields, base) => {
            for (_, v) in fields {
                walk_expr(v, module, lines, active_handlers, out);
            }
            walk_expr(base, module, lines, active_handlers, out);
        }
        Array(items) => {
            for item in items {
                walk_expr(item, module, lines, active_handlers, out);
            }
        }
        Index(x, y) | Binary(_, x, y) => {
            walk_expr(x, module, lines, active_handlers, out);
            walk_expr(y, module, lines, active_handlers, out);
        }
        Closure(c) => walk_expr(&c.body, module, lines, active_handlers, out),
        Quantifier(_, _, _, body) => walk_expr(body, module, lines, active_handlers, out),
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => walk_expr(x, module, lines, active_handlers, out),
        Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
    }
}

// Phase 17 token-level call scanner (runs ONLY after Stage 2 `module-info` has
// already validated the source syntax).
#[derive(Clone)]
struct Tok<'a> {
    token: shiki_syntax::Token,
    kind: Kind,
    start: usize,
    end: usize,
    text: &'a str,
}

fn scan_tokens_for_requirements(
    module: &ModuleSource,
    lines: &Lines<'_>,
    out: &mut Vec<Requirement>,
) {
    let (raw_tokens, _) = shiki_syntax::lex_recovering(&module.source);
    let tokens: Vec<Tok<'_>> = raw_tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .map(|t| Tok {
            token: t,
            kind: t.kind,
            start: t.span.start,
            end: t.span.end,
            text: t.text(&module.source),
        })
        .collect();
    let mut active_handlers: Vec<&'static str> = Vec::new();
    scan_token_range(
        &tokens,
        0,
        tokens.len(),
        module,
        lines,
        &mut active_handlers,
        out,
    );
}

fn find_matching_delim(tokens: &[Tok<'_>], open_idx: usize, end: usize) -> Option<usize> {
    let open = tokens.get(open_idx)?.text;
    let close = match open {
        "(" => ")",
        "[" => "]",
        "{" => "}",
        _ => return Option::None,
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

fn decode_plain_string_slice(
    source: &str,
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
    // Note: an f-string `f"..."` is lexed as `Ident("f")` followed by
    // `String("\"...")` -> range length would be 2, so it is already rejected
    // above and classified as `unknown`!
    match shiki_syntax::decode_literal(t.token, source, false).ok()? {
        Literal::String(s) => Some(s.to_string()),
        _ => None,
    }
}

fn extract_token_target(
    source: &str,
    mode: TargetExtractMode,
    tokens: &[Tok<'_>],
    args: &[(usize, usize)],
) -> TargetValue {
    match mode {
        TargetExtractMode::None => TargetValue::None,
        TargetExtractMode::StaticLiteral(s) => TargetValue::Literal(s.to_owned()),
        TargetExtractMode::ArgString(idx) => {
            let Some(&range) = args.get(idx) else {
                return TargetValue::Unknown {
                    reason: "missing argument".to_owned(),
                };
            };
            if let Some(s) = decode_plain_string_slice(source, tokens, range) {
                TargetValue::Literal(s)
            } else {
                let reason = if range.1 == range.0 + 2
                    && tokens[range.0].kind == Kind::Ident
                    && tokens[range.0].text == "f"
                    && tokens[range.0 + 1].kind == Kind::String
                    && tokens[range.0].end == tokens[range.0 + 1].start
                {
                    "interpolated string (f\"...\")"
                } else {
                    "non-literal expression"
                };
                TargetValue::Unknown {
                    reason: reason.to_owned(),
                }
            }
        }
        TargetExtractMode::ArgPair(i, j) => {
            let a = args
                .get(i)
                .and_then(|&r| decode_plain_string_slice(source, tokens, r));
            let b = args
                .get(j)
                .and_then(|&r| decode_plain_string_slice(source, tokens, r));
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
                .and_then(|&r| decode_plain_string_slice(source, tokens, r))
            {
                Some(stmt) => TargetValue::Pair("*".to_owned(), stmt),
                None => TargetValue::Unknown {
                    reason: "non-literal statement expression".to_owned(),
                },
            }
        }
        TargetExtractMode::ProcessArgv => {
            let Some(prog) = args
                .first()
                .and_then(|&r| decode_plain_string_slice(source, tokens, r))
            else {
                return TargetValue::Unknown {
                    reason: "dynamic command program".to_owned(),
                };
            };
            let Some(&(a_start, a_end)) = args.get(1) else {
                return TargetValue::Unknown {
                    reason: "dynamic command arguments".to_owned(),
                };
            };
            if a_end <= a_start + 1 || tokens[a_start].text != "[" || tokens[a_end - 1].text != "]"
            {
                return TargetValue::Unknown {
                    reason: "dynamic command arguments".to_owned(),
                };
            }
            let elems = split_top_level_args(tokens, a_start + 1, a_end - 1);
            let mut argv = vec![prog];
            for elem in elems {
                let Some(s) = decode_plain_string_slice(source, tokens, elem) else {
                    return TargetValue::Unknown {
                        reason: "dynamic command argument element".to_owned(),
                    };
                };
                argv.push(s);
            }
            TargetValue::Command(argv)
        }
    }
}

fn scan_token_range(
    tokens: &[Tok<'_>],
    start: usize,
    end: usize,
    module: &ModuleSource,
    lines: &Lines<'_>,
    active_handlers: &mut Vec<&'static str>,
    out: &mut Vec<Requirement>,
) {
    let mut i = start;
    while i < end {
        // Detect `extern "C" fn NAME(...)`
        if tokens[i].kind == Kind::Ident
            && tokens[i].text == "extern"
            && i + 3 < end
            && tokens[i + 1].kind == Kind::String
            && tokens[i + 2].text == "fn"
            && tokens[i + 3].kind == Kind::Ident
        {
            let name = &tokens[i + 3];
            out.push(Requirement {
                capability: "unsafe.c_functions".to_owned(),
                effect: "Unsafe".to_owned(),
                operation: format!("extern \"C\" fn {}", name.text),
                policy_fields: vec!["c_functions".to_owned()],
                target: TargetValue::Literal(name.text.to_owned()),
                package: module.package.clone(),
                is_dependency: module.is_dependency,
                location: make_location(&module.path, lines, name.start, name.end),
            });
            i += 4;
            continue;
        }

        // Detect `Ns.op(...)` or `Ns.op[...](...)`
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
                let args = split_top_level_args(tokens, open_idx + 1, close_idx);
                if let Some(handled) = host_handler_substitutions(&op_name) {
                    if let Some(&(a_s, a_e)) = args.first() {
                        let prev = active_handlers.len();
                        active_handlers.extend_from_slice(handled);
                        scan_token_range(tokens, a_s, a_e, module, lines, active_handlers, out);
                        active_handlers.truncate(prev);
                    }
                    for &(a_s, a_e) in args.iter().skip(1) {
                        scan_token_range(tokens, a_s, a_e, module, lines, active_handlers, out);
                    }
                    i = close_idx + 1;
                    continue;
                }
                if !active_handlers.contains(&op_name.as_str())
                    && let Some(spec) = classify_host_operation(&op_name)
                {
                    let target =
                        extract_token_target(&module.source, spec.target_mode, tokens, &args);
                    out.push(Requirement {
                        capability: spec.capability.to_owned(),
                        effect: spec.effect.to_owned(),
                        operation: op_name,
                        policy_fields: spec.policy_fields.iter().map(|s| (*s).to_owned()).collect(),
                        target,
                        package: module.package.clone(),
                        is_dependency: module.is_dependency,
                        location: make_location(
                            &module.path,
                            lines,
                            tokens[i].start,
                            tokens[close_idx].end,
                        ),
                    });
                }
                for &(a_s, a_e) in &args {
                    scan_token_range(tokens, a_s, a_e, module, lines, active_handlers, out);
                }
                i = close_idx + 1;
                continue;
            }
        }

        // Detect bare console built-ins `println(...)`, `print(...)`, `eprintln(...)`
        if tokens[i].kind == Kind::Ident
            && matches!(tokens[i].text, "println" | "print" | "eprintln")
            && (i == start || tokens[i - 1].text != ".")
            && i + 1 < end
            && tokens[i + 1].text == "("
            && let Some(close_idx) = find_matching_delim(tokens, i + 1, end)
        {
            let op_name = tokens[i].text;
            let args = split_top_level_args(tokens, i + 2, close_idx);
            if !active_handlers.contains(&op_name)
                && let Some(spec) = classify_host_operation(op_name)
            {
                out.push(Requirement {
                    capability: spec.capability.to_owned(),
                    effect: spec.effect.to_owned(),
                    operation: op_name.to_owned(),
                    policy_fields: Vec::new(),
                    target: TargetValue::None,
                    package: module.package.clone(),
                    is_dependency: module.is_dependency,
                    location: make_location(
                        &module.path,
                        lines,
                        tokens[i].start,
                        tokens[close_idx].end,
                    ),
                });
            }
            for &(a_s, a_e) in &args {
                scan_token_range(tokens, a_s, a_e, module, lines, active_handlers, out);
            }
            i = close_idx + 1;
            continue;
        }

        i += 1;
    }
}

// ============================================================================
// Policy Inspection & Evaluation
// ============================================================================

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
    http: BTreeSet<String>,
    tls: BTreeSet<(String, String)>,
    http3: BTreeSet<String>,
    dns: BTreeSet<String>,
    listen: BTreeSet<String>,
    tls_listen: BTreeSet<String>,
    tcp_listen: BTreeSet<String>,
    udp_binds: BTreeSet<String>,
    udp_peers: BTreeSet<String>,
    webrtc: BTreeSet<(String, String)>,
    smtp: BTreeSet<String>,
    processes: Vec<Vec<String>>,
    spawns: Vec<String>,
    starts: Vec<String>,
    signals: BTreeSet<String>,
    sqlite: bool,
    database: bool,
    databases: BTreeMap<String, BTreeSet<String>>,
    event_store: bool,
    ai: bool,
    ai_embed: bool,
    ai_rerank: bool,
    ai_stream: bool,
    ai_tools: bool,
    serial_ports: BTreeSet<String>,
    c_abs: bool,
    c_functions: BTreeSet<String>,
    wit: bool,
    wit_modules: BTreeSet<String>,
}

fn canonical_addr(s: &str) -> String {
    s.parse::<SocketAddr>()
        .map_or_else(|_| s.to_owned(), |a| a.to_string())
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
                g.network.insert(canonical_addr(s));
            }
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
                if let Some(addr) = item.get("address").and_then(Value::as_str) {
                    g.smtp.insert(canonical_addr(addr));
                }
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    g.smtp.insert(name.to_owned());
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
        if let Some(arr) = map.get("spawns").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                if let Some(prog) = item.get("program").and_then(Value::as_str) {
                    g.spawns.push(prog.to_owned());
                }
            }
        }
        if let Some(arr) = map.get("starts").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_object) {
                if let Some(prog) = item.get("program").and_then(Value::as_str) {
                    g.starts.push(prog.to_owned());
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
        g.ai = map.get("ai").is_some_and(|v| !v.is_null());
        g.ai_embed = map.get("ai_embed").is_some_and(|v| !v.is_null());
        g.ai_rerank = map.get("ai_rerank").is_some_and(|v| !v.is_null());
        g.ai_stream = map.get("ai_stream").is_some_and(|v| !v.is_null());
        g.ai_tools = map.get("ai_tools").is_some_and(|v| !v.is_null());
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

    fn has_any_fs(&self) -> bool {
        self.fs_read || self.fs_create || self.fs_modify || self.fs_temp
    }

    fn has_any_network(&self) -> bool {
        !self.network.is_empty()
            || !self.http.is_empty()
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
    http_all: bool,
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
    smtp: bool,
    processes_all: bool,
    processes_exact: BTreeSet<Vec<String>>,
    spawns: bool,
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

fn target_unsupported_note(target: TargetKind, cap: &str) -> String {
    if !target.supports_capability(cap) {
        if target.is_wasi_family() && !target.is_wasip2() && cap.starts_with("network") {
            format!(
                " (target '{}' does not support network; use --target wasip2)",
                target.as_str()
            )
        } else {
            format!(" (not supported on target '{}')", target.as_str())
        }
    } else {
        String::new()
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
        let unsupported = target_unsupported_note(target, &req.capability);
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
                            "Env.get variable name is unknown statically; runtime enforces policy.environment allowlist fail-closed".to_owned(),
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
                        format!(
                            "{} requires '{fact}' in policy.system{unsupported}",
                            req.operation
                        ),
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
                        format!(
                            "{} requires a network grant in policy{unsupported}",
                            req.operation
                        ),
                    );
                }
            }
            "network.connect" => {
                let is_http_op = req.operation.starts_with("Http.");
                match &req.target {
                    TargetValue::Literal(raw_addr) => {
                        let addr = canonical_addr(raw_addr);
                        usage.network_addrs.insert(addr.clone());
                        if is_http_op {
                            usage.http_hosts.insert(raw_addr.clone());
                        }
                        let granted = grants.network.contains(&addr)
                            || (target.is_wasip2() && is_http_op && grants.http.contains(raw_addr));
                        if !granted {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "{} destination '{raw_addr}' is not granted in policy.network{unsupported}",
                                    req.operation
                                ),
                            );
                        }
                    }
                    TargetValue::Unknown { reason } => {
                        usage.network_all = true;
                        if is_http_op {
                            usage.http_all = true;
                        }
                        let any_granted = !grants.network.is_empty()
                            || (target.is_wasip2() && is_http_op && !grants.http.is_empty());
                        if !any_granted {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!("{} requires policy.network{unsupported}", req.operation),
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
                    let via_http = target.is_wasip2()
                        && (req.operation.starts_with("Https.")
                            || req.operation == "Http2.connect")
                        && grants
                            .http
                            .iter()
                            .any(|h| h.starts_with(&format!("{name}:")));
                    if via_http {
                        usage.http_all = true;
                    } else if !(grants.network.contains(&addr)
                        && grants.tls.contains(&(name.clone(), addr.clone())))
                    {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "{} endpoint '{name}' at '{raw_addr}' is not granted in policy.network + policy.tls{unsupported}",
                                req.operation
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.network_all = true;
                    usage.tls_all = true;
                    usage.http_all = true;
                    let has_tls = (!grants.network.is_empty() && !grants.tls.is_empty())
                        || (target.is_wasip2() && !grants.http.is_empty());
                    if !has_tls {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!(
                                "{} requires policy.network and policy.tls{unsupported}",
                                req.operation
                            ),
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
            "network.http3" => match &req.target {
                TargetValue::Pair(_, raw_addr) => {
                    let addr = canonical_addr(raw_addr);
                    usage.http3_addrs.insert(addr.clone());
                    if !grants.http3.contains(&addr) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "Http3.request address '{raw_addr}' is not granted in policy.http3{unsupported}"
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.http3_all = true;
                    if grants.http3.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("Http3.request requires policy.http3{unsupported}"),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Http3.request destination is unknown statically; runtime enforces policy.http3 fail-closed".to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "network.dns" => match &req.target {
                TargetValue::Literal(host) => {
                    usage.dns_names.insert(host.clone());
                    if !grants.dns.contains(host) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "DNS hostname '{host}' is not granted in policy.dns{unsupported}"
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.dns_all = true;
                    if grants.dns.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("Dns.resolve requires policy.dns{unsupported}"),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Dns.resolve hostname is unknown statically; runtime enforces policy.dns fail-closed".to_owned(),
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
                                "{} listen address '{raw_addr}' is not granted in policy.listen{unsupported}",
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
                            format!("{} requires policy.listen{unsupported}", req.operation),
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
                                "{} address '{raw_addr}' is not granted in policy.listen + policy.tls_listen{unsupported}",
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
                                "{} requires policy.listen and policy.tls_listen{unsupported}",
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
                                "Tcp.listen address '{raw_addr}' is not granted in policy.tcp_listen{unsupported}"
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
                            format!("Tcp.listen requires policy.tcp_listen{unsupported}"),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Tcp.listen address is unknown statically; runtime enforces policy.tcp_listen fail-closed".to_owned(),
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
                                    "{} address '{raw_addr}' is not granted in policy.udp{unsupported}",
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
                                format!("{} requires policy.udp{unsupported}", req.operation),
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
                                    "{} address pair ({a}, {b}) is not granted in policy.webrtc{unsupported}",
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
                                format!("{} requires policy.webrtc{unsupported}", req.operation),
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
            "network.smtp" => {
                usage.smtp = true;
                if grants.smtp.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("Smtp.send requires policy.smtp{unsupported}"),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Smtp.send server is unknown statically; runtime enforces policy.smtp fail-closed".to_owned(),
                    );
                }
            }
            "process.run" => match &req.target {
                TargetValue::Command(argv) => {
                    usage.processes_exact.insert(argv.clone());
                    if !grants.processes.contains(argv) {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "Process.run command {argv:?} is not granted in policy.processes{unsupported}"
                            ),
                        );
                    }
                }
                TargetValue::Unknown { reason } => {
                    usage.processes_all = true;
                    if grants.processes.is_empty() {
                        push_err(
                            errors,
                            req,
                            "missing_capability",
                            format!("Process.run requires policy.processes{unsupported}"),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "Process.run command/args are unknown statically; runtime enforces policy.processes fail-closed".to_owned(),
                        );
                    }
                }
                _ => {}
            },
            "process.spawn" => {
                usage.spawns = true;
                usage.processes_all = true;
                match &req.target {
                    TargetValue::Command(argv) => {
                        let granted = grants.processes.contains(argv)
                            || argv.first().is_some_and(|p| grants.spawns.contains(p));
                        if !granted {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "Process.spawn command {argv:?} is not granted in policy.spawns or policy.processes{unsupported}"
                                ),
                            );
                        }
                    }
                    TargetValue::Unknown { reason } => {
                        if grants.spawns.is_empty() && grants.processes.is_empty() {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!(
                                    "Process.spawn requires policy.spawns or policy.processes{unsupported}"
                                ),
                            );
                        } else {
                            push_unknown(
                                unknowns,
                                req,
                                reason,
                                "Process.spawn command/args are unknown statically; runtime enforces policy fail-closed".to_owned(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            "process.start" => {
                usage.starts = true;
                match &req.target {
                    TargetValue::Literal(prog) => {
                        if !grants.starts.contains(prog) {
                            push_err(
                                errors,
                                req,
                                "denied_target",
                                format!(
                                    "Process.start program '{prog}' is not granted in policy.starts{unsupported}"
                                ),
                            );
                        }
                    }
                    TargetValue::Unknown { reason } => {
                        if grants.starts.is_empty() {
                            push_err(
                                errors,
                                req,
                                "missing_capability",
                                format!("Process.start requires policy.starts{unsupported}"),
                            );
                        } else {
                            push_unknown(
                                unknowns,
                                req,
                                reason,
                                "Process.start program is unknown statically; runtime enforces policy.starts fail-closed".to_owned(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            "signals" => {
                usage.signals = true;
                if grants.signals.is_empty() {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.signals{unsupported}", req.operation),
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
                            format!(
                                "database '{db}' is not granted in policy.databases{unsupported}"
                            ),
                        ),
                        Some(stmts) if !stmts.contains(stmt) => push_err(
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
                    let approved = grants.databases.values().any(|stmts| stmts.contains(stmt));
                    if !approved {
                        push_err(
                            errors,
                            req,
                            "denied_target",
                            format!(
                                "statement '{stmt}' is not approved for any database in policy.databases{unsupported}"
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
                            format!("{} requires policy.databases{unsupported}", req.operation),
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
                            format!(
                                "database '{db}' is not granted in policy.databases{unsupported}"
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
                            format!("Db.begin requires policy.databases{unsupported}"),
                        );
                    } else {
                        push_unknown(
                            unknowns,
                            req,
                            reason,
                            "database name for Db.begin is unknown statically; runtime enforces policy.databases fail-closed".to_owned(),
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
                        format!("{} requires policy.databases{unsupported}", req.operation),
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
                        format!(
                            "{} requires 'sqlite: true' in policy{unsupported}",
                            req.operation
                        ),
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
                        format!("{} requires policy.database{unsupported}", req.operation),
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
                        format!("{} requires policy.event_store{unsupported}", req.operation),
                    );
                }
            }
            "ai.generate" => {
                usage.ai = true;
                if !grants.ai {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.ai{unsupported}", req.operation),
                    );
                }
            }
            "ai.embed" => {
                usage.ai_embed = true;
                if !grants.ai_embed {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.ai_embed{unsupported}", req.operation),
                    );
                }
            }
            "ai.rerank" => {
                usage.ai_rerank = true;
                if !grants.ai_rerank {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.ai_rerank{unsupported}", req.operation),
                    );
                }
            }
            "ai.stream" => {
                usage.ai_stream = true;
                if !grants.ai_stream {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.ai_stream{unsupported}", req.operation),
                    );
                }
            }
            "ai.tools" => {
                usage.ai_tools = true;
                if !grants.ai_tools {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("{} requires policy.ai_tools{unsupported}", req.operation),
                    );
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
                            format!(
                                "serial port '{port}' is not granted in policy.serial_ports{unsupported}"
                            ),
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
                            format!(
                                "{} requires policy.serial_ports{unsupported}",
                                req.operation
                            ),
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
                        format!(
                            "{} requires policy.serial_ports{unsupported}",
                            req.operation
                        ),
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
                        format!("C.abs requires 'c_abs: true' in policy{unsupported}"),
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
                            format!(
                                "C function '{sym}' is not granted in policy.c_functions{unsupported}"
                            ),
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
                            format!("{} requires policy.c_functions{unsupported}", req.operation),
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
                            format!(
                                "WIT module '{wmod}' is not granted in policy.wit_modules{unsupported}"
                            ),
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
                            format!("{} requires policy.wit_modules{unsupported}", req.operation),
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
                        format!("Wit.apply requires policy.wit{unsupported}"),
                    );
                }
            }
            // Effect-only fallback requirements (e.g. stdlib wrappers / callbacks)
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
                        "FileSystem effect is declared without statically resolved direct Fs.* calls; verify concrete paths and modes".to_owned(),
                    );
                }
            }
            "effect.Network" => {
                usage.network_all = true;
                usage.http_all = true;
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
                        format!(
                            "declared Network effect has no network grant in policy{unsupported}"
                        ),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Network effect is declared without statically resolved direct host calls; runtime enforces allowlist fail-closed".to_owned(),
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
                        "Environment effect is declared without statically resolved Env.*/Sys.* calls; runtime enforces allowlist fail-closed".to_owned(),
                    );
                }
            }
            "effect.Process" => {
                usage.processes_all = true;
                usage.spawns = true;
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
                        format!(
                            "declared Process effect has no process or signal grant in policy{unsupported}"
                        ),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Process effect is declared without statically resolved Process.*/Signal.* calls".to_owned(),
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
                        format!(
                            "declared Database effect has no database grant in policy{unsupported}"
                        ),
                    );
                } else if let TargetValue::Unknown { reason } = &req.target {
                    push_unknown(
                        unknowns,
                        req,
                        reason,
                        "Database effect is declared without statically resolved Db.*/Sql.* calls"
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
                if !(grants.ai
                    || grants.ai_embed
                    || grants.ai_rerank
                    || grants.ai_stream
                    || grants.ai_tools)
                {
                    push_err(
                        errors,
                        req,
                        "missing_capability",
                        format!("declared LLM effect has no ai* grant in policy{unsupported}"),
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
                        format!("declared Serial effect requires policy.serial_ports{unsupported}"),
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
                        format!(
                            "declared Unsafe effect has no c_abs/c_functions/wit grant in policy{unsupported}"
                        ),
                    );
                }
            }
            _ => {}
        }
    }

    // 3. Detect overly broad / unused / redundant policy grants.
    collect_unused_grants(grants, raw_map, &usage, target, unused_grants);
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
    if !usage.network_all
        && !usage.ai
        && !usage.ai_embed
        && !usage.ai_rerank
        && !usage.ai_stream
        && !usage.ai_tools
    {
        for addr in &grants.network {
            if !usage.network_addrs.contains(addr) {
                push(
                    format!("network[{addr}]"),
                    "program does not connect to this address",
                );
            }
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
    if !grants.smtp.is_empty() && !usage.smtp {
        push("smtp".into(), "program does not send SMTP mail");
    }

    // Processes & Signals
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
    if !grants.spawns.is_empty() && !usage.spawns {
        push("spawns".into(), "program does not call Process.spawn");
    }
    if !grants.starts.is_empty() && !usage.starts {
        push("starts".into(), "program does not call Process.start");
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
                }
            }
        }
    }
    if grants.event_store && !usage.event_store {
        push("event_store".into(), "program does not use EventStore");
    }

    // AI
    if grants.ai && !usage.ai {
        push("ai".into(), "program does not call Ai.generate/chat");
    }
    if grants.ai_embed && !usage.ai_embed {
        push("ai_embed".into(), "program does not call Ai.embed*");
    }
    if grants.ai_rerank && !usage.ai_rerank {
        push("ai_rerank".into(), "program does not call Ai.rerank");
    }
    if grants.ai_stream && !usage.ai_stream {
        push("ai_stream".into(), "program does not call Ai.stream*");
    }
    if grants.ai_tools && !usage.ai_tools {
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
