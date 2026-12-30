//! Versioned Stage 2 query API host bridge (ADR 0390, #732):
//! - Stage 1 (`module-info`, schemaVersion 1): non-executing static extraction
//!   of public symbols and declared effects for `Bundle::effects` and tooling.
//! - Stage 2 (`analysis`, schemaVersion 1): structured diagnostics (with
//!   `related` spans and `suggestedFixes`), symbols, types, and references
//!   mapped back to original-source UTF-8 byte ranges with `documentVersion`
//!   and `graphGeneration`.
use crate::compiler_host;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, env, fmt, fs, path::Path, process::Command};

pub mod simd;

pub const QUERY_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleInfoSymbol {
    pub name: String,
    pub kind: String,
    pub span: ByteSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleInfoEntry {
    pub path: String,
    pub module_name: Option<String>,
    pub public_types: Vec<ModuleInfoSymbol>,
    pub public_values: Vec<ModuleInfoSymbol>,
    pub public_macros: Vec<ModuleInfoSymbol>,
    pub types: Vec<String>,
    pub values: Vec<String>,
    pub macros: Vec<String>,
    /// Effect groups are expanded (ADR 0398), so a group of `Network` lists
    /// `Network`.
    pub declared_effects: Vec<String>,
    /// Declared effects `module::Name` that the request has no module for.
    /// Each may be an effect group of another package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign_effects: Vec<String>,
    /// Declared effects `module::Name` that no module of the request explains,
    /// such as a group that names itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_effects: Vec<String>,
    /// The public effects that are no group. Whoever performs one handles it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ordinary_effects: Vec<String>,
    /// The public effect groups, and the exports that may be one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_groups: Vec<ModuleInfoEffectGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleInfoEffectGroup {
    pub name: String,
    pub effects: Vec<String>,
    pub foreign_effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_effects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleInfoError {
    pub path: String,
    pub code: String,
    pub message: String,
    pub span: ByteSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleInfoResponse {
    pub schema_version: u32,
    pub ok: bool,
    pub modules: Vec<ModuleInfoEntry>,
    pub declared_effects: Vec<String>,
    pub error: Option<ModuleInfoError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceLoc {
    pub file: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisFile {
    pub file: usize,
    pub key: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelatedSpan {
    pub message: String,
    pub span: SourceLoc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextEdit {
    pub span: SourceLoc,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestedFix {
    pub title: String,
    pub edits: Vec<TextEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalysisDiagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    pub span: Option<SourceLoc>,
    pub related: Vec<RelatedSpan>,
    pub suggested_fixes: Vec<SuggestedFix>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<SourceLoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalysisSymbol {
    pub name: String,
    pub kind: String,
    pub visibility: String,
    pub file: usize,
    pub range: SourceLoc,
    pub selection_range: SourceLoc,
    pub signature: Option<String>,
    pub effects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisType {
    pub span: SourceLoc,
    #[serde(rename = "type")]
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisReferenceGroup {
    pub definition: SourceLoc,
    pub references: Vec<SourceLoc>,
}
/// Optional worker data. All spans use the same original bytes as the
/// public type and reference tables. Dependency tokens follow request order after the entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorData {
    pub tokens: Vec<(usize, usize, String)>,
    #[serde(default)]
    pub dependencies: Vec<Vec<(usize, usize, String)>>,
    pub facts: Vec<EditorFact>,
    #[serde(default, rename = "defaultStructs")]
    pub default_structs: Vec<DefaultStruct>,
}

/// A checked record literal with a bare spread. Field names refer to the
/// nominal record declaration, independently of local shorthand bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultStruct {
    pub span: SourceLoc,
    #[serde(rename = "type")]
    pub ty: String,
    pub supplied: Vec<String>,
    pub required: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorFact {
    pub kind: String,
    pub span: SourceLoc,
    pub parent: SourceLoc,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocFunction {
    pub name: String,
    pub signature: String,
    #[serde(rename = "type")]
    pub ty: Option<String>,
    pub effects: Vec<String>,
    pub effect_row: Option<String>,
    pub documentation: String,
    pub requires: Vec<String>,
    pub ensures: Vec<String>,
    pub decreases: Option<String>,
    pub status: String,
    #[serde(default)]
    pub visibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocType {
    pub name: String,
    pub kind: String,
    pub signature: String,
    pub documentation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<String>,
    #[serde(default)]
    pub visibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocConstant {
    pub name: String,
    pub signature: String,
    pub documentation: String,
    #[serde(default)]
    pub visibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocTheorem {
    pub name: String,
    pub file: usize,
    pub axioms: Vec<String>,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocReexport {
    pub name: String,
    pub from: String,
    pub declared_in: String,
    pub signature: String,
    pub documentation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalysisDocs {
    pub functions: Vec<DocFunction>,
    pub types: Vec<DocType>,
    pub constants: Vec<DocConstant>,
    pub theorems: Vec<DocTheorem>,
    pub reexports: Vec<DocReexport>,
}

/// Checked declaration metadata returned only for an explicit lookup (ADR 0421).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lookup {
    pub items: Vec<LookupItem>,
    pub impls: Vec<LookupImpl>,
    pub reexports: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookupParameter {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookupItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impl_trait: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impl_target: Option<String>,
    pub module: String,
    pub name: String,
    pub kind: String,
    pub visibility: String,
    pub span: Option<SourceLoc>,
    pub signature: String,
    pub documentation: String,
    pub type_parameters: Vec<String>,
    #[serde(default)]
    pub bounds: Vec<String>,
    #[serde(default)]
    pub parameters: Vec<LookupParameter>,
    pub receiver: Option<String>,
    pub return_type: Option<String>,
    #[serde(default)]
    pub effects: Vec<String>,
    pub effect_row: Option<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub ensures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookupImpl {
    pub module: String,
    pub span: SourceLoc,
    pub target: String,
    #[serde(rename = "trait")]
    pub interface: String,
    pub signature: String,
    pub origin: String,
    pub type_parameters: Vec<String>,
    pub bounds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalysisResponse {
    pub schema_version: u32,
    pub document_version: i64,
    pub graph_generation: i64,
    pub files: Vec<AnalysisFile>,
    pub diagnostics: Vec<AnalysisDiagnostic>,
    pub symbols: Vec<AnalysisSymbol>,
    pub types: Vec<AnalysisType>,
    pub references: Vec<AnalysisReferenceGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<EditorData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<AnalysisDocs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup: Option<Lookup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<AnalysisView>,
}

/// The lints and the documentation of one module of the request, with the
/// spans that a request with this module first returns: its file is 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisView {
    pub file: usize,
    pub diagnostics: Vec<AnalysisDiagnostic>,
    pub docs: Option<AnalysisDocs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisModuleInput {
    pub key: String,
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisRequest {
    pub document_version: i64,
    pub graph_generation: i64,
    pub modules: Vec<AnalysisModuleInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// Stage 2 is unavailable (Stage 0-only build or `--frontend stage0`).
    Unavailable,
    /// Stage 2 failed to run, returned invalid JSON, violated response invariants,
    /// or returned an unsupported schemaVersion.
    Transport(String),
    /// Stage 2 parsed the request cleanly and reported a source error (fail-closed).
    Diagnostic {
        path: String,
        code: String,
        message: String,
        span: ByteSpan,
    },
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => write!(f, "Stage 2 query backend is unavailable"),
            Self::Transport(msg) => write!(f, "{msg}"),
            Self::Diagnostic { path, message, .. } => {
                if path.is_empty() {
                    write!(f, "{message}")
                } else {
                    write!(f, "{path}: {message}")
                }
            }
        }
    }
}

fn invoke_subprocess_raw(
    binary: &Path,
    command: &str,
    input: &[String],
    allow_empty: bool,
) -> Result<String, QueryError> {
    let dir = tempfile::tempdir().map_err(|e| QueryError::Transport(e.to_string()))?;
    let marker = dir.path().join("query-handoff");
    let inputs_path = marker.with_extension("inputs");
    let encoded = serde_json::to_vec(input).map_err(|e| QueryError::Transport(e.to_string()))?;
    fs::write(&inputs_path, encoded).map_err(|e| QueryError::Transport(e.to_string()))?;
    let mut cmd = Command::new(binary);
    cmd.arg(command)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_STAGE2_HANDOFF", &marker);
    if crate::incremental::disabled_for_children() {
        cmd.env("SHIKI_NO_CACHE", "1");
    }
    let output = cmd
        .output()
        .map_err(|e| QueryError::Transport(format!("cannot start Stage 2 {command}: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(QueryError::Transport(if detail.is_empty() {
            format!("Stage 2 {command} exited with status {}", output.status)
        } else {
            format!("Stage 2 {command} failed: {detail}")
        }));
    }
    let diag_path = marker.with_extension("diagnostics");
    let body = match fs::read_to_string(&diag_path) {
        Ok(body) => body,
        Err(e) if allow_empty && e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(QueryError::Transport(format!(
                "Stage 2 {command} produced no response payload: {e}"
            )));
        }
    };
    if body.is_empty() && !allow_empty {
        return Err(QueryError::Transport(format!(
            "Stage 2 {command} returned empty response"
        )));
    }
    Ok(body)
}

fn invoke_subprocess(binary: &Path, command: &str, input: &[String]) -> Result<String, QueryError> {
    invoke_subprocess_raw(binary, command, input, false)
}

fn invoke_query_raw(
    command: &str,
    input: Vec<String>,
    allow_empty: bool,
) -> Result<String, QueryError> {
    if compiler_host::stage0_forced() || env::var("SHIKI_FRONTEND").as_deref() == Ok("stage0") {
        return Err(QueryError::Unavailable);
    }
    if let Some(binary) = env::var_os("SHIKI_STAGE2_BIN") {
        return invoke_subprocess_raw(Path::new(&binary), command, &input, allow_empty);
    }
    if compiler_host::in_stage2_callback() {
        let exe = env::current_exe().map_err(|e| {
            QueryError::Transport(format!("cannot locate Stage 2 binary for {command}: {e}"))
        })?;
        return invoke_subprocess_raw(&exe, command, &input, allow_empty);
    }
    if compiler_host::has_embedded_stage2() {
        compiler_host::begin_preparation(input);
        let status = compiler_host::invoke_embedded_stage2(vec![command.to_owned()]);
        let body = compiler_host::finish_preparation();
        return match status {
            Some(Some(0)) if allow_empty || !body.is_empty() => Ok(body),
            Some(Some(0)) => Err(QueryError::Transport(format!(
                "embedded Stage 2 {command} returned empty response"
            ))),
            Some(Some(code)) => Err(QueryError::Transport(format!(
                "embedded Stage 2 {command} failed with exit status {code}"
            ))),
            Some(None) => Err(QueryError::Transport(format!(
                "embedded Stage 2 {command} unexpectedly requested host handoff"
            ))),
            None => Err(QueryError::Unavailable),
        };
    }
    Err(QueryError::Unavailable)
}

fn invoke_query(command: &str, input: Vec<String>) -> Result<String, QueryError> {
    invoke_query_raw(command, input, false)
}

/// The path of a request pair that names a dependency (`query.shiki`). A
/// Stage 2 that does not know it answers with one module too many, which
/// `validate_module_info_response` refuses.
const DEPENDENCY: &str = "\0dependency";

fn build_module_info_input(
    modules: &[(&str, &str)],
    dependencies: &[&str],
) -> Result<Vec<String>, QueryError> {
    if modules.is_empty() {
        return Err(QueryError::Transport(
            "module-info request requires at least one module".into(),
        ));
    }
    let mut input = Vec::with_capacity(1 + (modules.len() + dependencies.len()) * 2);
    input.push(QUERY_SCHEMA_VERSION.to_string());
    for name in dependencies {
        input.push(DEPENDENCY.to_owned());
        input.push((*name).to_owned());
    }
    for (path, source) in modules {
        input.push((*path).to_owned());
        input.push((*source).to_owned());
    }
    Ok(input)
}

fn build_analysis_input(request: &AnalysisRequest) -> Result<Vec<String>, QueryError> {
    if request.modules.is_empty() {
        return Err(QueryError::Transport(
            "analysis request requires at least one module".into(),
        ));
    }
    if request.document_version < 0 || request.graph_generation < 0 {
        return Err(QueryError::Transport(
            "analysis documentVersion and graphGeneration must be non-negative".into(),
        ));
    }
    let mut input = Vec::with_capacity(3 + request.modules.len() * 3);
    input.push(QUERY_SCHEMA_VERSION.to_string());
    input.push(request.document_version.to_string());
    input.push(request.graph_generation.to_string());
    for module in &request.modules {
        input.push(module.key.clone());
        input.push(module.path.clone());
        input.push(module.source.clone());
    }
    Ok(input)
}

fn validate_module_info_response(
    response: ModuleInfoResponse,
    requested_paths: Option<&[&str]>,
) -> Result<ModuleInfoResponse, QueryError> {
    if response.schema_version != QUERY_SCHEMA_VERSION {
        return Err(QueryError::Transport(format!(
            "unsupported module-info schemaVersion {} (expected {QUERY_SCHEMA_VERSION})",
            response.schema_version
        )));
    }
    if !response.ok {
        return match response.error {
            Some(err) => Err(QueryError::Diagnostic {
                path: err.path,
                code: err.code,
                message: err.message,
                span: err.span,
            }),
            None => Err(QueryError::Transport(
                "module-info query failed without diagnostic payload".into(),
            )),
        };
    }
    if response.error.is_some() {
        return Err(QueryError::Transport(
            "module-info response has ok=true with non-null error payload".into(),
        ));
    }
    if response.modules.is_empty() {
        return Err(QueryError::Transport(
            "module-info response has ok=true with empty modules list".into(),
        ));
    }
    let mut seen_paths = BTreeSet::new();
    let mut expected_union = BTreeSet::new();
    for entry in &response.modules {
        if !seen_paths.insert(entry.path.as_str()) {
            return Err(QueryError::Transport(format!(
                "module-info response contains duplicate module entry {:?}",
                entry.path
            )));
        }
        for eff in &entry.declared_effects {
            expected_union.insert(eff.as_str());
        }
    }
    if let Some(requested) = requested_paths {
        let requested_set: BTreeSet<&str> = requested.iter().copied().collect();
        if response.modules.len() != requested.len() || seen_paths != requested_set {
            return Err(QueryError::Transport(format!(
                "module-info response module set mismatch: expected {} requested module(s), got {}",
                requested.len(),
                response.modules.len()
            )));
        }
    }
    let expected_effects: Vec<String> = expected_union.into_iter().map(str::to_owned).collect();
    if response.declared_effects != expected_effects {
        return Err(QueryError::Transport(format!(
            "module-info top-level declaredEffects {:?} does not match per-module union {:?}",
            response.declared_effects, expected_effects
        )));
    }
    Ok(response)
}

/// Strictly parse and validate a `module-info` JSON response against the requested module paths.
pub fn parse_module_info_response_for(
    raw: &str,
    requested_paths: &[&str],
) -> Result<ModuleInfoResponse, QueryError> {
    if requested_paths.is_empty() {
        return Err(QueryError::Transport(
            "module-info request requires at least one module".into(),
        ));
    }
    let response: ModuleInfoResponse = serde_json::from_str(raw)
        .map_err(|e| QueryError::Transport(format!("invalid module-info JSON response: {e}")))?;
    validate_module_info_response(response, Some(requested_paths))
}

/// Strictly parse and validate a standalone `module-info` JSON response.
pub fn parse_module_info_response(raw: &str) -> Result<ModuleInfoResponse, QueryError> {
    let response: ModuleInfoResponse = serde_json::from_str(raw)
        .map_err(|e| QueryError::Transport(format!("invalid module-info JSON response: {e}")))?;
    validate_module_info_response(response, None)
}

pub fn parse_analysis_response(
    raw: &str,
    expected_doc_version: i64,
    expected_graph_gen: i64,
) -> Result<AnalysisResponse, QueryError> {
    let response: AnalysisResponse = serde_json::from_str(raw)
        .map_err(|e| QueryError::Transport(format!("invalid analysis JSON response: {e}")))?;
    validate_analysis_response(response, expected_doc_version, expected_graph_gen)
}

/// The answer to `request`, which was sent as `view` if it has one.
fn parse_analysis_response_for(
    raw: &str,
    request: &AnalysisRequest,
    view: Option<simd::View>,
) -> Result<AnalysisResponse, QueryError> {
    let raw = view.as_ref().map_or(raw.into(), |v| v.reply(raw));
    let mut response =
        parse_analysis_response(&raw, request.document_version, request.graph_generation)?;
    if let Some(view) = view {
        view.restore(&mut response);
    }
    Ok(response)
}

/// The worker envelope and the single-shot CLI share the same invariants.
pub fn validate_analysis_response(
    response: AnalysisResponse,
    expected_doc_version: i64,
    expected_graph_gen: i64,
) -> Result<AnalysisResponse, QueryError> {
    if response.schema_version != QUERY_SCHEMA_VERSION {
        return Err(QueryError::Transport(format!(
            "unsupported analysis schemaVersion {} (expected {QUERY_SCHEMA_VERSION})",
            response.schema_version
        )));
    }
    if response.document_version < 0 || response.graph_generation < 0 {
        return Err(QueryError::Transport(format!(
            "analysis returned negative version metadata: doc={} graph={}",
            response.document_version, response.graph_generation
        )));
    }
    if response.document_version != expected_doc_version
        || response.graph_generation != expected_graph_gen
    {
        return Err(QueryError::Transport(format!(
            "analysis version mismatch: expected doc={} graph={}, found doc={} graph={}",
            expected_doc_version,
            expected_graph_gen,
            response.document_version,
            response.graph_generation
        )));
    }
    if response.files.is_empty() {
        if let Some(d) = response.diagnostics.first() {
            if d.span.is_some() {
                return Err(QueryError::Transport(
                    "analysis response emitted non-null diagnostic span with empty files list"
                        .into(),
                ));
            }
            return Err(QueryError::Transport(format!(
                "analysis request failed ({}): {}",
                d.code, d.message
            )));
        }
        return Err(QueryError::Transport(
            "analysis response returned empty files list".into(),
        ));
    }
    Ok(response)
}

/// Stage 1 versioned non-executing `module-info` query via the active Stage 2 backend.
/// `dependencies` are the names of the manifest's dependencies, which an
/// import means even where a module of the request has the same name.
pub fn query_module_info(
    modules: &[(&str, &str)],
    dependencies: &[&str],
) -> Result<ModuleInfoResponse, QueryError> {
    let input = build_module_info_input(modules, dependencies)?;
    let requested_paths: Vec<&str> = modules.iter().map(|(p, _)| *p).collect();
    // Every command that opens a package asks for each of its git bundles
    // again. The answer depends only on the request and on this executable,
    // which the key identifies (ADR 0334).
    let key = own_compiler().then(|| {
        let fields: Vec<&str> = std::iter::once("module-info")
            .chain(input.iter().map(String::as_str))
            .collect();
        crate::incremental::key(&fields)
    });
    let key = key.flatten();
    if let Some(saved) = key.as_deref().and_then(crate::incremental::read)
        && let Ok(info) = parse_module_info_response_for(&saved, &requested_paths)
    {
        return Ok(info);
    }
    let raw = invoke_query("module-info", input)?;
    let info = parse_module_info_response_for(&raw, &requested_paths)?;
    if let Some(key) = key {
        let _ = crate::incremental::save(&key, &raw);
    }
    Ok(info)
}

/// Whether `invoke_query` asks the compiler inside the running executable.
fn own_compiler() -> bool {
    !compiler_host::stage0_forced()
        && env::var("SHIKI_FRONTEND").as_deref() != Ok("stage0")
        && env::var_os("SHIKI_STAGE2_BIN").is_none()
        && (compiler_host::in_stage2_callback() || compiler_host::has_embedded_stage2())
}

/// Stage 1 versioned non-executing `module-info` query against an explicit Stage 2 binary.
pub fn query_module_info_with_binary(
    binary: &Path,
    modules: &[(&str, &str)],
    dependencies: &[&str],
) -> Result<ModuleInfoResponse, QueryError> {
    let input = build_module_info_input(modules, dependencies)?;
    let requested_paths: Vec<&str> = modules.iter().map(|(p, _)| *p).collect();
    let raw = invoke_subprocess(binary, "module-info", &input)?;
    parse_module_info_response_for(&raw, &requested_paths)
}

/// Stage 2 versioned `analysis` query via the active Stage 2 backend.
pub fn query_analysis(request: &AnalysisRequest) -> Result<AnalysisResponse, QueryError> {
    let view = simd::View::new(request);
    let input = build_analysis_input(view.as_ref().map_or(request, simd::View::request))?;
    let raw = invoke_query("analysis", input)?;
    parse_analysis_response_for(&raw, request, view)
}

/// Lint and document several modules of one request, checked once (ADR 0465).
/// `views` is empty if the package has an error. The extra header field makes
/// old backends reject the request by arity.
pub fn query_views(
    request: &AnalysisRequest,
    files: &[usize],
) -> Result<AnalysisResponse, QueryError> {
    let view = simd::View::new(request);
    let mut input = build_analysis_input(view.as_ref().map_or(request, simd::View::request))?;
    let list: Vec<String> = files.iter().map(usize::to_string).collect();
    input.insert(3, format!("\0views={}", list.join(",")));
    let raw = invoke_query("analysis", input)?;
    let response = parse_analysis_response_for(&raw, request, view)?;
    // A module whose result would differ on its own has no view (ADR 0465).
    let mut rest = files.iter();
    if !response
        .views
        .iter()
        .all(|view| rest.any(|file| *file == view.file))
    {
        return Err(QueryError::Transport(
            "Stage 2 analysis answered for other modules than requested".into(),
        ));
    }
    Ok(response)
}

/// Request the lookup projection instead of lint and documentation extraction.
/// The extra header field makes old backends reject the request by arity.
pub fn query_lookup(request: &AnalysisRequest, name: &str) -> Result<Lookup, QueryError> {
    let view = simd::View::new(request);
    let mut input = build_analysis_input(view.as_ref().map_or(request, simd::View::request))?;
    let name = view.as_ref().map_or(name.into(), |v| v.name(name));
    input.insert(3, format!("\0show={name}"));
    let raw = invoke_query("analysis", input)?;
    let response = parse_analysis_response_for(&raw, request, view)?;
    if let Some(d) = response
        .diagnostics
        .into_iter()
        .find(|d| d.severity == "error")
    {
        let span = d.span.unwrap_or(SourceLoc {
            file: 0,
            start: 0,
            end: 0,
        });
        return Err(QueryError::Diagnostic {
            path: request
                .modules
                .get(span.file)
                .map(|m| m.path.clone())
                .unwrap_or_default(),
            code: d.code,
            message: d.message,
            span: ByteSpan {
                start: span.start,
                end: span.end,
            },
        });
    }
    response
        .lookup
        .ok_or_else(|| QueryError::Transport("Stage 2 analysis omitted lookup metadata".into()))
}

/// Stage 2 versioned `analysis` query against an explicit Stage 2 binary.
pub fn query_analysis_with_binary(
    binary: &Path,
    request: &AnalysisRequest,
) -> Result<AnalysisResponse, QueryError> {
    let view = simd::View::new(request);
    let input = build_analysis_input(view.as_ref().map_or(request, simd::View::request))?;
    let raw = invoke_subprocess(binary, "analysis", &input)?;
    parse_analysis_response_for(&raw, request, view)
}

/// Authoritative Stage B `requires-stage2` query over an in-memory snapshot
/// via the active Stage 2 backend (reentrancy-safe inside Stage 2 callbacks).
/// Exit 0 with an empty diagnostics payload means no Stage 2 feature is needed;
/// any transport/process failure is returned as `Err` so callers fail closed.
pub fn query_requires_stage2(files: &[(String, String)]) -> Result<Option<String>, QueryError> {
    if files.is_empty() {
        return Ok(None);
    }
    let mut input = Vec::with_capacity(files.len() * 2);
    for (key, source) in files {
        input.push(key.clone());
        input.push(source.clone());
    }
    let reason = invoke_query_raw("requires-stage2", input, true)?;
    Ok((!reason.is_empty()).then_some(reason))
}

/// Authoritative Stage B `requires-stage2` query against an explicit Stage 2 binary.
pub fn query_requires_stage2_with_binary(
    binary: &Path,
    files: &[(String, String)],
) -> Result<Option<String>, QueryError> {
    if files.is_empty() {
        return Ok(None);
    }
    let mut input = Vec::with_capacity(files.len() * 2);
    for (key, source) in files {
        input.push(key.clone());
        input.push(source.clone());
    }
    let reason = invoke_subprocess_raw(binary, "requires-stage2", &input, true)?;
    Ok((!reason.is_empty()).then_some(reason))
}
