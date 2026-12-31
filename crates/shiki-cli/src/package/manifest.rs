//! Schema validation, minimum Shiki toolchain version checking, and `[lint]`
//! severity configuration for `shiki.toml` manifests.
use super::{Result, error, git, mandatory_error};
use semver::{Op, Version, VersionReq};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item};

pub const KNOWN_SECTIONS: &[&str] = &[
    "package",
    "workspace",
    "dependencies",
    "patch",
    "build",
    "lint",
    "capabilities",
    "permissions",
    "statements",
];

/// The drivers of the policy's `databases` (ADR 0102).
pub const STATEMENT_DRIVERS: &[&str] = &["postgres", "sqlite"];

pub const KNOWN_PACKAGE_KEYS: &[&str] = &["name", "version", "edition", "license", "shiki"];

pub const KNOWN_WORKSPACE_KEYS: &[&str] = &["members"];

pub const KNOWN_BUILD_KEYS: &[&str] = &["debug_trace"];

pub const KNOWN_CAPABILITY_KEYS: &[&str] = &[
    "console",
    "state",
    "async",
    "clock",
    "random",
    "filesystem",
    "files",
    "read_root",
    "create_root",
    "modify_root",
    "file_limit",
    "environment",
    "system",
    "signals",
    "network",
    "http",
    "https",
    "http3",
    "webrtc",
    "udp",
    "dns",
    "listen",
    "http_clients",
    "tls",
    "tls_listen",
    "smtp",
    "database",
    "databases",
    "sqlite",
    "event_store",
    "process",
    "processes",
    "spawns",
    "starts",
    "serial",
    "serial_ports",
    "ai",
    "ai_embed",
    "ai_rerank",
    "ai_stream",
    "ai_tools",
    "llm",
    "unsafe",
    "c_abs",
    "c_functions",
    "wit",
    "wit_modules",
    "timeout_ms",
    "timeout_sec",
    "max_connections",
    "max_retries",
    "receive_limit",
    "body_limit",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LintSeverity {
    Allow,
    Warn,
    Deny,
}

impl LintSeverity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "allow" => Some(Self::Allow),
            "warn" => Some(Self::Warn),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

pub struct LintRule {
    pub code: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
}

pub const LINT_RULES: &[LintRule] = &[
    LintRule {
        code: "SHK-W001",
        name: "unused_parameter",
        aliases: &["unused-parameter", "unused_param", "unused-param"],
    },
    LintRule {
        code: "SHK-W002",
        name: "formatting",
        aliases: &["format", "unformatted"],
    },
    LintRule {
        code: "SHK-W003",
        name: "unused_variable",
        aliases: &["unused-variable", "unused_local", "unused-local"],
    },
    LintRule {
        code: "SHK-W004",
        name: "unused_mut",
        aliases: &["unused-mut", "unnecessary_mut", "unnecessary-mut"],
    },
    LintRule {
        code: "SHK-W005",
        name: "unused_import",
        aliases: &["unused-import"],
    },
    LintRule {
        code: "SHK-W006",
        name: "dead_function",
        aliases: &["dead-function", "unused_function", "unused-function"],
    },
    LintRule {
        code: "SHK-W007",
        name: "unreachable_code",
        aliases: &["unreachable-code"],
    },
    LintRule {
        code: "SHK-W008",
        name: "invalid_allow",
        aliases: &[
            "invalid-allow",
            "invalid_shiki_allow",
            "invalid-shiki-allow",
        ],
    },
    LintRule {
        code: "SHK-W009",
        name: "unreachable_arm",
        aliases: &["unreachable-arm", "redundant_arm", "redundant-arm"],
    },
    LintRule {
        code: "SHK-W010",
        name: "lost_groups",
        aliases: &["lost-groups", "group_by_key_map", "group-by-key-map"],
    },
    LintRule {
        code: "SHK-W011",
        name: "unused_result",
        aliases: &[
            "unused-result",
            "discarded_result",
            "discarded-result",
            "must_use",
            "must-use",
        ],
    },
    LintRule {
        code: "SHK-W012",
        name: "discarded_sleep",
        aliases: &["discarded-sleep"],
    },
    LintRule {
        code: "SHK-W013",
        name: "nested_await",
        aliases: &["nested-await", "nested_prefix_await", "nested-prefix-await"],
    },
];

pub fn resolve_lint_rule(key: &str) -> Option<&'static LintRule> {
    LINT_RULES
        .iter()
        .find(|r| r.code.eq_ignore_ascii_case(key) || r.name == key || r.aliases.contains(&key))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LintConfig {
    pub rules: BTreeMap<String, LintSeverity>,
}

impl LintConfig {
    pub fn get(&self, code: &str) -> Option<LintSeverity> {
        self.rules.get(code).copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManifestWarning {
    pub file: PathBuf,
    pub section: Option<String>,
    pub key: Option<String>,
    pub message: String,
}

impl ManifestWarning {
    pub fn display_line(&self) -> String {
        format!("warning: {}: {}", self.file.display(), self.message)
    }
}

/// Deduplicate manifest warnings by `(file, section, key, message)` preserving order.
pub fn dedup_warnings(warnings: impl IntoIterator<Item = ManifestWarning>) -> Vec<ManifestWarning> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for w in warnings {
        if seen.insert((
            w.file.clone(),
            w.section.clone(),
            w.key.clone(),
            w.message.clone(),
        )) {
            out.push(w);
        }
    }
    out
}

/// Emit deduplicated manifest warnings to stderr only in plain-text mode.
/// Machine-readable JSON modes (`--format json`) suppress plain-text stderr
/// lines so JSON stderr diagnostics remain valid single-object JSON (ADR 0036).
pub fn emit_warnings(warnings: &[ManifestWarning], json: bool) {
    if json || warnings.is_empty() {
        return;
    }
    for w in dedup_warnings(warnings.iter().cloned()) {
        eprintln!("{}", w.display_line());
    }
}

pub fn current_cli_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION"))
        .expect("CARGO_PKG_VERSION must be a valid SemVer version")
}

/// Evaluate whether a running Shiki CLI `version` satisfies a package's
/// `[package].shiki` SemVer requirement, including pre-release versions
/// (e.g. `0.11.0-rc.1` satisfies `>=0.10` and `>=0.11.0-rc.1`, and `0.9.0-rc.1`
/// satisfies `>=0.9.0-dev, <0.9.0`, while `0.11.0-rc.1` does not satisfy
/// `>=0.11` or `<0.11`).
pub fn version_matches_req(version: &Version, req: &VersionReq) -> bool {
    let normalized = Version {
        build: semver::BuildMetadata::EMPTY,
        ..version.clone()
    };
    if req.matches(&normalized) {
        return true;
    }
    if normalized.pre.is_empty() {
        return false;
    }
    // If any comparator explicitly targets this exact (major, minor, patch)
    // with a pre-release tag, standard `req.matches` above is already
    // authoritative (including explicit intervals like `>=0.9.0-dev, <0.9.0`).
    let explicit_pre_on_same_tuple = req.comparators.iter().any(|c| {
        !c.pre.is_empty()
            && c.major == normalized.major
            && c.minor.unwrap_or(0) == normalized.minor
            && c.patch.unwrap_or(0) == normalized.patch
    });
    if explicit_pre_on_same_tuple {
        return false;
    }
    req.comparators
        .iter()
        .all(|c| comparator_matches_prerelease(c, &normalized))
}

fn comparator_matches_prerelease(c: &semver::Comparator, v: &Version) -> bool {
    if c.matches(v) {
        return true;
    }
    if !c.pre.is_empty() {
        let bound = Version {
            major: c.major,
            minor: c.minor.unwrap_or(0),
            patch: c.patch.unwrap_or(0),
            pre: c.pre.clone(),
            build: semver::BuildMetadata::EMPTY,
        };
        return match c.op {
            Op::Exact => v == &bound,
            Op::Greater => v > &bound,
            Op::GreaterEq => v >= &bound,
            Op::Less => v < &bound,
            Op::LessEq => v <= &bound,
            Op::Caret | Op::Tilde | Op::Wildcard => false,
            _ => false,
        };
    }
    let base = Version::new(v.major, v.minor, v.patch);
    match c.op {
        Op::Exact => false,
        Op::GreaterEq => {
            let bound = Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
            v >= &bound
        }
        Op::Greater => match (c.minor, c.patch) {
            (None, _) => c
                .major
                .checked_add(1)
                .is_some_and(|next| v >= &Version::new(next, 0, 0)),
            (Some(m), None) => match m.checked_add(1) {
                Some(next) => v >= &Version::new(c.major, next, 0),
                None => v.major > c.major,
            },
            (Some(m), Some(p)) => v > &Version::new(c.major, m, p),
        },
        Op::Less => {
            let bound = Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
            base < bound
        }
        Op::LessEq => match (c.minor, c.patch) {
            (None, _) => v.major <= c.major,
            (Some(m), None) => (v.major, v.minor) <= (c.major, m),
            (Some(m), Some(p)) => v <= &Version::new(c.major, m, p),
        },
        Op::Wildcard => match (c.minor, c.patch) {
            (None, _) => v.major == c.major,
            (Some(m), None) => v.major == c.major && v.minor == m,
            (Some(m), Some(p)) => v.major == c.major && v.minor == m && v.patch == p,
        },
        Op::Caret | Op::Tilde => {
            let lower = Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
            if v < &lower {
                return false;
            }
            match c.op {
                Op::Tilde => match c.minor {
                    None => c
                        .major
                        .checked_add(1)
                        .is_none_or(|next| base < Version::new(next, 0, 0)),
                    Some(m) => match m.checked_add(1) {
                        Some(next) => base < Version::new(c.major, next, 0),
                        None => v.major == c.major,
                    },
                },
                Op::Caret => {
                    if c.major > 0 {
                        c.major
                            .checked_add(1)
                            .is_none_or(|next| base < Version::new(next, 0, 0))
                    } else if let Some(m) = c.minor {
                        if m > 0 {
                            match m.checked_add(1) {
                                Some(next) => base < Version::new(0, next, 0),
                                None => v.major == 0,
                            }
                        } else if let Some(p) = c.patch {
                            match p.checked_add(1) {
                                Some(next) => base < Version::new(0, 0, next),
                                None => v.major == 0 && v.minor == 0,
                            }
                        } else {
                            base < Version::new(0, 1, 0)
                        }
                    } else {
                        base < Version::new(1, 0, 0)
                    }
                }
                _ => unreachable!(),
            }
        }
        _ => false,
    }
}

/// The SQL files of `[statements]` by driver (ADR 0474), as paths relative to
/// the package root with `/`. A path names a file below that root by its plain
/// components, so no spelling of it can leave the package.
pub fn statement_files(doc: &DocumentMut, file: &Path) -> Result<BTreeMap<String, String>> {
    let Some(item) = doc.get("statements") else {
        return Ok(BTreeMap::new());
    };
    let table = item
        .as_table_like()
        .ok_or_else(|| error(file, "expected [statements] table"))?;
    let mut files = BTreeMap::new();
    for (driver, value) in table.iter() {
        let shown = git::sanitize_terminal(driver);
        if !STATEMENT_DRIVERS.contains(&driver) {
            let hint =
                shiki_syntax::suggest::did_you_mean(driver, STATEMENT_DRIVERS.iter().copied());
            return Err(error(
                file,
                format!("unknown database driver '{shown}' in [statements]{hint}"),
            ));
        }
        let path = value.as_str().filter(|path| {
            path.len() <= 1024
                && path.ends_with(".json")
                && path.split('/').count() <= 16
                && path.split('/').all(|part| {
                    !matches!(part, "" | "." | "..")
                        && !part.contains(|c: char| c.is_control() || matches!(c, '\\' | ':'))
                })
        });
        let Some(path) = path else {
            return Err(error(
                file,
                format!(
                    "[statements] {shown} expects the path of a .json file inside the package, such as \"sql/{shown}.json\""
                ),
            ));
        };
        files.insert(driver.to_owned(), path.to_owned());
    }
    Ok(files)
}

/// Validate `shiki.toml` sections, keys, `[package].shiki` version requirement,
/// and `[lint]` rule severities against `current_cli`.
///
/// Hard schema errors (malformed/unsatisfied `package.shiki`, invalid `[lint]`
/// severity or non-table `[lint]`) return `Err` with `mandatory = true`.
/// Unknown sections and unknown keys produce structured `ManifestWarning`
/// entries without rejecting the manifest.
pub fn validate_manifest(
    doc: &DocumentMut,
    file: &Path,
    current_cli: &Version,
) -> Result<(LintConfig, Vec<ManifestWarning>)> {
    let mut warnings = Vec::new();
    let mut lint_config = LintConfig::default();

    // 1. Top-level sections / keys
    for (key, item) in doc.as_table().iter() {
        if !KNOWN_SECTIONS.contains(&key) {
            let skey = git::sanitize_terminal(key);
            let hint = shiki_syntax::suggest::did_you_mean(key, KNOWN_SECTIONS.iter().copied());
            let is_section = item.is_table_like() || item.is_array_of_tables();
            let message = if is_section {
                format!("unknown section [{skey}] in shiki.toml (ignored){hint}")
            } else {
                format!("unknown key '{skey}' in shiki.toml (ignored){hint}")
            };
            warnings.push(ManifestWarning {
                file: file.to_owned(),
                section: is_section.then(|| skey.clone()),
                key: (!is_section).then_some(skey),
                message,
            });
        }
    }

    // 2. [package] keys + minimum Shiki version declaration
    if let Some(pkg) = doc.get("package").and_then(Item::as_table_like) {
        let pkg_name = pkg
            .get("name")
            .and_then(Item::as_str)
            .map(git::sanitize_terminal)
            .unwrap_or_else(|| "<unknown>".to_owned());

        for (key, _) in pkg.iter() {
            if !KNOWN_PACKAGE_KEYS.contains(&key) {
                let skey = git::sanitize_terminal(key);
                let hint =
                    shiki_syntax::suggest::did_you_mean(key, KNOWN_PACKAGE_KEYS.iter().copied());
                warnings.push(ManifestWarning {
                    file: file.to_owned(),
                    section: Some("package".to_owned()),
                    key: Some(skey.clone()),
                    message: format!("unknown key '{skey}' in [package] (ignored){hint}"),
                });
            }
        }

        if let Some(item) = pkg.get("shiki") {
            let raw = item.as_str().ok_or_else(|| {
                mandatory_error(
                    file,
                    "invalid package.shiki: expected a SemVer requirement string (for example \">=0.11\")",
                )
            })?;
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(mandatory_error(
                    file,
                    "invalid package.shiki: version requirement cannot be empty",
                ));
            }
            let req = VersionReq::parse(trimmed).map_err(|e| {
                mandatory_error(
                    file,
                    format!(
                        "invalid package.shiki '{}': {e}",
                        git::sanitize_terminal(trimmed)
                    ),
                )
            })?;
            if !version_matches_req(current_cli, &req) {
                return Err(mandatory_error(
                    file,
                    format!(
                        "package '{pkg_name}' requires Shiki {}, but the running shiki CLI is {current_cli}; upgrade shiki or update package.shiki",
                        git::sanitize_terminal(trimmed)
                    ),
                ));
            }
        }
    }

    // 2b. [workspace] section
    if let Some(item) = doc.get("workspace") {
        let table = item
            .as_table_like()
            .ok_or_else(|| mandatory_error(file, "expected [workspace] table"))?;
        for (key, _) in table.iter() {
            if !KNOWN_WORKSPACE_KEYS.contains(&key) {
                let skey = git::sanitize_terminal(key);
                let hint =
                    shiki_syntax::suggest::did_you_mean(key, KNOWN_WORKSPACE_KEYS.iter().copied());
                warnings.push(ManifestWarning {
                    file: file.to_owned(),
                    section: Some("workspace".to_owned()),
                    key: Some(skey.clone()),
                    message: format!("unknown key '{skey}' in [workspace] (ignored){hint}"),
                });
            }
        }
        let members = table.get("members").ok_or_else(|| {
            mandatory_error(
                file,
                "missing workspace.members (expected an array of member paths)",
            )
        })?;
        let arr = members.as_array().ok_or_else(|| {
            mandatory_error(
                file,
                "invalid workspace.members: expected an array of non-empty member path strings",
            )
        })?;
        if arr.is_empty() {
            return Err(mandatory_error(
                file,
                "invalid workspace.members: workspace must declare at least one member",
            ));
        }
        for elem in arr.iter() {
            if elem.as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err(mandatory_error(
                    file,
                    "invalid workspace.members: every member entry must be a non-empty string",
                ));
            }
        }
    }

    // 3. [build] section
    if let Some(item) = doc.get("build") {
        if let Some(table) = item.as_table_like() {
            for (key, val) in table.iter() {
                if !KNOWN_BUILD_KEYS.contains(&key) {
                    let skey = git::sanitize_terminal(key);
                    let hint =
                        shiki_syntax::suggest::did_you_mean(key, KNOWN_BUILD_KEYS.iter().copied());
                    warnings.push(ManifestWarning {
                        file: file.to_owned(),
                        section: Some("build".to_owned()),
                        key: Some(skey.clone()),
                        message: format!("unknown key '{skey}' in [build] (ignored){hint}"),
                    });
                } else if key == "debug_trace" && val.as_bool().is_none() {
                    warnings.push(ManifestWarning {
                        file: file.to_owned(),
                        section: Some("build".to_owned()),
                        key: Some("debug_trace".to_owned()),
                        message: "expected 'debug_trace' in [build] to be a boolean (ignored)"
                            .to_owned(),
                    });
                }
            }
        } else {
            warnings.push(ManifestWarning {
                file: file.to_owned(),
                section: Some("build".to_owned()),
                key: None,
                message: "expected [build] to be a table in shiki.toml (ignored)".to_owned(),
            });
        }
    }

    // 4. [capabilities] and [permissions] sections (self-declared metadata only)
    for section in ["capabilities", "permissions"] {
        let Some(item) = doc.get(section) else {
            continue;
        };
        if let Some(table) = item.as_table_like() {
            for (key, _) in table.iter() {
                if !KNOWN_CAPABILITY_KEYS.contains(&key) {
                    let skey = git::sanitize_terminal(key);
                    let hint = shiki_syntax::suggest::did_you_mean(
                        key,
                        KNOWN_CAPABILITY_KEYS.iter().copied(),
                    );
                    warnings.push(ManifestWarning {
                        file: file.to_owned(),
                        section: Some(section.to_owned()),
                        key: Some(skey.clone()),
                        message: format!(
                            "unknown key '{skey}' in [{section}] (self-declared metadata only; not enforced at runtime){hint}"
                        ),
                    });
                }
            }
        } else {
            warnings.push(ManifestWarning {
                file: file.to_owned(),
                section: Some(section.to_owned()),
                key: None,
                message: format!("expected [{section}] to be a table in shiki.toml (ignored)"),
            });
        }
    }

    // 5. [lint] per-rule severity configuration
    if let Some(item) = doc.get("lint") {
        let table = item
            .as_table_like()
            .ok_or_else(|| mandatory_error(file, "expected [lint] table"))?;
        let rule_candidates: Vec<&str> = LINT_RULES.iter().flat_map(|r| [r.code, r.name]).collect();
        for (key, val) in table.iter() {
            let skey = git::sanitize_terminal(key);
            let Some(sev_str) = val.as_str() else {
                return Err(mandatory_error(
                    file,
                    format!(
                        "invalid [lint] severity for '{skey}': expected \"allow\", \"warn\", or \"deny\""
                    ),
                ));
            };
            let Some(severity) = LintSeverity::parse(sev_str) else {
                return Err(mandatory_error(
                    file,
                    format!(
                        "invalid [lint] severity '{}' for '{skey}': expected \"allow\", \"warn\", or \"deny\"",
                        git::sanitize_terminal(sev_str)
                    ),
                ));
            };
            if let Some(rule) = resolve_lint_rule(key) {
                if lint_config.rules.contains_key(rule.code) {
                    return Err(mandatory_error(
                        file,
                        format!("duplicate [lint] setting for {} ({})", rule.code, rule.name),
                    ));
                }
                lint_config.rules.insert(rule.code.to_owned(), severity);
            } else {
                let hint =
                    shiki_syntax::suggest::did_you_mean(key, rule_candidates.iter().copied());
                warnings.push(ManifestWarning {
                    file: file.to_owned(),
                    section: Some("lint".to_owned()),
                    key: Some(skey.clone()),
                    message: format!("unknown lint rule '{skey}' in [lint] (ignored){hint}"),
                });
            }
        }
    }

    Ok((lint_config, dedup_warnings(warnings)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(toml: &str) -> DocumentMut {
        toml.parse::<DocumentMut>().expect("valid TOML")
    }

    #[test]
    fn valid_manifest_produces_no_warnings() {
        let doc = parse(
            r#"
[package]
name = "demo"
version = "0.1.0"
edition = "2026"
license = "MIT"
shiki = ">=0.9"

[dependencies]
helper = { path = "../helper" }

[build]
debug_trace = false

[lint]
SHK-W001 = "warn"
unused_variable = "allow"
unused-mut = "deny"

[capabilities]
console = true
network = ["api.example.com"]
max_retries = 3
max_connections = 16
timeout_sec = 2.5
"#,
        );
        let cli = Version::parse("0.11.0").unwrap();
        let (lint, warnings) = validate_manifest(&doc, Path::new("shiki.toml"), &cli).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(lint.get("SHK-W001"), Some(LintSeverity::Warn));
        assert_eq!(lint.get("SHK-W003"), Some(LintSeverity::Allow));
        assert_eq!(lint.get("SHK-W004"), Some(LintSeverity::Deny));
    }

    #[test]
    fn detects_unknown_sections_and_nested_keys_with_suggestions() {
        let doc = parse(
            r#"
[package]
name = "demo"
version = "0.1.0"
versoin = "0.2.0"

[workspace]
members = ["a"]
membrs = ["b"]

[dev-dependencies]
foo = "1.0"

[unknown-section]
bar = 1

[build]
debug_trce = true

[capabilities]
netwrok = ["example.com"]

[permissions]
unknown_perm = true

[lint]
unknown_lint_rule = "allow"
unused_var = "warn"
"#,
        );
        let cli = Version::parse("0.11.0").unwrap();
        let (_, warnings) = validate_manifest(&doc, Path::new("app/shiki.toml"), &cli).unwrap();
        let lines: Vec<String> = warnings.iter().map(ManifestWarning::display_line).collect();
        assert!(
            lines.iter().any(|l| l.contains("app/shiki.toml")
                && l.contains("unknown key 'membrs' in [workspace]")
                && l.contains("did you mean 'members'")),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("unknown section [workspace]")),
            "[workspace] must now be a known section: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("unknown section [unknown-section]")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("unknown section [dev-dependencies]")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("unknown key 'versoin' in [package]")
                    && l.contains("did you mean 'version'")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("unknown key 'debug_trce' in [build]")
                    && l.contains("did you mean 'debug_trace'")),
            "{lines:?}"
        );
        let cap_line = lines
            .iter()
            .find(|l| l.contains("unknown key 'netwrok' in [capabilities]"))
            .unwrap_or_else(|| panic!("missing capabilities warning: {lines:?}"));
        assert!(cap_line.contains("did you mean 'network'"), "{cap_line}");
        assert!(
            cap_line.contains("self-declared metadata only") && !cap_line.contains("(ignored)"),
            "capabilities warning should not falsely say ignored: {cap_line}"
        );
        assert!(
            lines.iter().any(
                |l| l.contains("unknown key 'unknown_perm' in [permissions]")
                    && !l.contains("(ignored)")
            ),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("unknown lint rule 'unknown_lint_rule' in [lint]")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("unknown lint rule 'unused_var' in [lint]")),
            "{lines:?}"
        );
    }

    #[test]
    fn shiki_version_requirement_comparators_and_prereleases() {
        let cases = [
            (">=0.10", "0.11.0", true),
            (">=0.11", "0.11.0", true),
            (">=0.12", "0.11.0", false),
            (">0.10", "0.11.0", true),
            (">0.11", "0.11.0", false),
            ("<=0.11", "0.11.0", true),
            ("<0.11", "0.11.0", false),
            ("=0.11.0", "0.11.0", true),
            ("=0.11.0", "0.11.1", false),
            ("^0.11", "0.11.5", true),
            ("^0.11", "0.12.0", false),
            // Zero-major caret & tilde bounds
            ("^0.0.2", "0.0.2", true),
            ("^0.0.2", "0.0.3", false),
            ("^0.0.2", "0.0.2-rc.1", false),
            ("^0.0.2", "0.0.3-rc.1", false),
            ("^0.2.0", "0.2.0", true),
            ("^0.2.0", "0.2.5", true),
            ("^0.2.0", "0.2.1-rc.1", true),
            ("^0.2.0", "0.2.0-rc.1", false),
            ("^0.2.0", "0.3.0-rc.1", false),
            ("~0.9.0", "0.9.0", true),
            ("~0.9.0", "0.9.3", true),
            ("~0.9.0", "0.9.1-rc.1", true),
            ("~0.9.0", "0.9.0-rc.1", false),
            ("~0.9.0", "0.10.0-rc.1", false),
            ("~0.11.0", "0.11.3", true),
            ("~0.11.0", "0.12.0", false),
            (">=0.10, <1.0", "0.11.0", true),
            (">=0.10, <0.11", "0.11.0", false),
            // Explicit prerelease intervals
            (">=0.9.0-dev, <0.9.0", "0.9.0-rc.1", true),
            (">=0.9.0-dev, <0.9.0", "0.9.0-dev", true),
            (">=0.9.0-dev, <0.9.0", "0.9.0-alpha.1", false),
            (">=0.9.0-dev, <0.9.0", "0.9.0", false),
            // Pre-release handling across stable bounds
            (">=0.10", "0.11.0-rc.1", true),
            (">=0.11", "0.11.0-rc.1", false),
            (">=0.11.0-rc.1", "0.11.0-rc.1", true),
            (">=0.11.0-rc.1", "0.11.0-rc.2", true),
            (">=0.11.0-rc.2", "0.11.0-rc.1", false),
            (">=0.11.0-rc.1", "0.11.0", true),
            (">=0.10, <1.0", "0.11.0-rc.1", true),
            (">=0.10, <0.11", "0.11.0-rc.1", false),
            ("^0.11", "0.11.0-rc.1", false),
            ("^0.11", "0.11.1-rc.1", true),
            // Maximum-component bounds (no u64 overflow)
            (
                "^18446744073709551615.0.0",
                "18446744073709551615.1.0-rc.1",
                true,
            ),
            (
                "~0.18446744073709551615.0",
                "0.18446744073709551615.1-rc.1",
                true,
            ),
            (
                ">18446744073709551615",
                "18446744073709551615.0.1-rc.1",
                false,
            ),
            (">0.18446744073709551615", "1.0.0-rc.1", true),
        ];
        for (req_str, ver_str, expected) in cases {
            let req = VersionReq::parse(req_str).unwrap();
            let ver = Version::parse(ver_str).unwrap();
            assert_eq!(
                version_matches_req(&ver, &req),
                expected,
                "req={req_str} ver={ver_str}"
            );
        }
    }

    #[test]
    fn rejects_malformed_and_unsatisfied_shiki_version() {
        let cli = Version::parse("0.10.0").unwrap();
        for bad in [
            "[package]\nname='a'\nversion='0.1.0'\nshiki='not-semver'\n",
            "[package]\nname='a'\nversion='0.1.0'\nshiki=''\n",
            "[package]\nname='a'\nversion='0.1.0'\nshiki=11\n",
        ] {
            let doc = parse(bad);
            let err = validate_manifest(&doc, Path::new("shiki.toml"), &cli).unwrap_err();
            assert!(err.mandatory, "expected mandatory error: {err:?}");
            assert!(err.message.contains("invalid package.shiki"), "{err:?}");
        }

        let doc = parse("[package]\nname='my_pkg'\nversion='0.1.0'\nshiki='>=0.11'\n");
        let err = validate_manifest(&doc, Path::new("shiki.toml"), &cli).unwrap_err();
        assert!(err.mandatory, "expected mandatory error: {err:?}");
        assert!(err.message.contains("my_pkg"), "{err:?}");
        assert!(err.message.contains(">=0.11"), "{err:?}");
        assert!(err.message.contains("0.10.0"), "{err:?}");
    }

    #[test]
    fn rejects_invalid_or_duplicate_lint_settings() {
        let cli = Version::parse("0.11.0").unwrap();
        for bad in [
            "[package]\nname='a'\nversion='0.1.0'\n[lint]\nSHK-W001='error'\n",
            "[package]\nname='a'\nversion='0.1.0'\n[lint]\nunused_variable=true\n",
            "lint='warn'\n[package]\nname='a'\nversion='0.1.0'\n",
            "[package]\nname='a'\nversion='0.1.0'\n[lint]\nSHK-W003='allow'\nunused_variable='deny'\n",
        ] {
            let doc = parse(bad);
            let err = validate_manifest(&doc, Path::new("shiki.toml"), &cli)
                .expect_err(&format!("expected error for {bad}"));
            assert!(err.mandatory, "expected mandatory error: {err:?}");
        }
    }
}
