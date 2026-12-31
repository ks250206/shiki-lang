//! Minimal `[workspace]` batch execution (Issue #747):
//! - Root `shiki.toml` `[workspace]` with `members = [...]` (virtual or hybrid root)
//! - Strict structural validation (path/symlink escape, duplicates, package name
//!   collisions, missing dir/manifest, nested `[workspace]`, inter-member cycles)
//! - Deterministic topological execution order (Kahn's algorithm with `BTreeSet`
//!   lexicographical tie-breaking by `(package_name, normalized_rel_path)`)
//! - Independent per-member `shiki.lock` (lock schema 1)
//! - Cross-member external dependency version-drift reporting

use super::{
    Dependency, MANIFEST, ManifestWarning, Result, bundle, dedup_warnings, error, git, graph,
    mandatory_error, manifest, parse_manifest, parse_patches, read_manifest,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Component, Path, PathBuf},
};
use toml_edit::DocumentMut;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceMember {
    /// Package name declared in `[package].name`.
    pub name: String,
    /// Canonical absolute path to the member directory.
    pub dir: PathBuf,
    /// Normalized forward-slash path relative to the workspace root (`"."` for a hybrid root).
    pub rel_path: String,
}

#[derive(Debug, Clone)]
pub struct Workspace {
    /// All workspace members in deterministic topological execution order
    /// (dependencies before dependents, ties broken lexicographically).
    pub members: Vec<WorkspaceMember>,
    /// Deduplicated non-fatal manifest warnings across root and members.
    pub warnings: Vec<ManifestWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriftEntry {
    pub member: String,
    pub member_path: String,
    pub version: String,
    pub rev: Option<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionDrift {
    pub dependency: String,
    pub source: String,
    pub git: Option<String>,
    pub subdir: Option<String>,
    pub entries: Vec<DriftEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum DriftKey {
    Registry { name: String },
    Git { url: String, subdir: Option<String> },
}

/// Parse a `-p` / `--package` value (supports comma-separated lists like `a,b`).
pub fn parse_package_selector(raw: &str) -> std::result::Result<Vec<String>, String> {
    if raw.is_empty() {
        return Err("missing value for '-p'/'--package'".to_owned());
    }
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            return Err(format!(
                "invalid package selector '{}'",
                git::sanitize_terminal(raw)
            ));
        }
        out.push(trimmed.to_owned());
    }
    Ok(out)
}

/// Whether `dir/shiki.toml` exists and declares a virtual workspace
/// (`[workspace]` without `[package]`).
pub fn is_virtual_workspace_dir(dir: &Path) -> bool {
    let manifest_path = dir.join(MANIFEST);
    if !manifest_path.is_file() {
        return false;
    }
    read_manifest(dir)
        .ok()
        .is_some_and(|doc| doc.get("workspace").is_some() && doc.get("package").is_none())
}

/// Whether the nearest enclosing `shiki.toml` from `dir` (or cwd) is a
/// virtual workspace (`[workspace]` without `[package]`).
pub fn is_in_virtual_workspace(dir: Option<&Path>) -> bool {
    let start = match dir {
        Some(p) => p.to_owned(),
        None => match env::current_dir() {
            Ok(d) => d,
            Err(_) => return false,
        },
    };
    let Some(nearest) = start.ancestors().find(|p| p.join(MANIFEST).is_file()) else {
        return false;
    };
    is_virtual_workspace_dir(nearest)
}

/// Check if a manifest in `ws_root` lists a member path that lexically or
/// canonically points to `target` (used to identify true enclosing workspaces
/// when rejecting nested `[workspace]` declarations).
fn workspace_lists_member(ws_root: &Path, doc: &DocumentMut, target: &Path) -> bool {
    let Some(arr) = doc
        .get("workspace")
        .and_then(|w| w.as_table_like())
        .and_then(|t| t.get("members"))
        .and_then(|m| m.as_array())
    else {
        return false;
    };
    for elem in arr.iter() {
        let Some(raw) = elem.as_str() else { continue };
        let joined = ws_root.join(raw);
        if let Ok(canon) = fs::canonicalize(&joined)
            && (canon == target || target.starts_with(&canon))
        {
            return true;
        }
    }
    false
}

/// Locate the workspace root containing `start` (or cwd), returning `Ok(None)`
/// if no enclosing `shiki.toml` defines `[workspace]`.
pub fn find_root(start: Option<&Path>) -> Result<Option<PathBuf>> {
    let base = match start {
        Some(p) => p.to_owned(),
        None => env::current_dir().map_err(|e| error(Path::new("."), e))?,
    };
    let canonical_start = fs::canonicalize(&base).map_err(|e| error(&base, e))?;
    let mut candidates: Vec<(PathBuf, DocumentMut)> = Vec::new();
    for anc in canonical_start.ancestors() {
        let file = anc.join(MANIFEST);
        if !file.is_file() {
            continue;
        }
        match read_manifest(anc) {
            Ok(doc) => {
                if doc.get("workspace").is_some() {
                    candidates.push((anc.to_owned(), doc));
                }
            }
            Err(e) if anc == canonical_start => return Err(e),
            Err(_) => {}
        }
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    // Prefer the nearest enclosing workspace, unless a higher ancestor
    // workspace explicitly lists this directory as a member (so nested
    // `[workspace]` declarations are always caught and rejected).
    let mut chosen = candidates[0].0.clone();
    for (outer_root, outer_doc) in candidates.iter().skip(1) {
        if workspace_lists_member(outer_root, outer_doc, &chosen) {
            chosen = outer_root.clone();
        }
    }
    Ok(Some(chosen))
}

/// The `[patch]` of the workspace that lists `dir` as a member, with the
/// manifest it is from (ADR 0480). Members have locks of their own, but share
/// the overrides of their workspace.
pub(super) fn inherited_patches(
    dir: &Path,
) -> Result<Option<(PathBuf, BTreeMap<String, Dependency>)>> {
    let dir = fs::canonicalize(dir).map_err(|e| error(dir, e))?;
    for ancestor in dir.ancestors().skip(1) {
        let file = ancestor.join(MANIFEST);
        if !file.is_file() {
            continue;
        }
        // An unrelated or broken manifest further up is none of our business.
        let Ok(doc) = read_manifest(ancestor) else {
            continue;
        };
        let members = doc
            .get("workspace")
            .and_then(|w| w.as_table_like()?.get("members")?.as_array());
        let listed = members.is_some_and(|members| {
            members.iter().filter_map(|m| m.as_str()).any(|member| {
                fs::canonicalize(ancestor.join(member)).is_ok_and(|member| member == dir)
            })
        });
        if listed {
            let patches = parse_patches(&doc, &file)?;
            return Ok((!patches.is_empty()).then_some((file, patches)));
        }
    }
    Ok(None)
}

/// Normalize a relative path string lexically, rejecting absolute paths and
/// any `..` traversal that escapes above the workspace root.
fn check_lexical_within_root(raw: &str, manifest_file: &Path) -> Result<()> {
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(mandatory_error(
            manifest_file,
            format!(
                "workspace member '{}' escapes workspace root (absolute paths are not allowed)",
                git::sanitize_terminal(raw)
            ),
        ));
    }
    let mut depth: usize = 0;
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                if depth == 0 {
                    return Err(mandatory_error(
                        manifest_file,
                        format!(
                            "workspace member '{}' escapes outside the workspace root",
                            git::sanitize_terminal(raw)
                        ),
                    ));
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(mandatory_error(
                    manifest_file,
                    format!(
                        "workspace member '{}' escapes outside the workspace root",
                        git::sanitize_terminal(raw)
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn normalize_relative(ws_root: &Path, member_canonical: &Path) -> String {
    let rel = member_canonical
        .strip_prefix(ws_root)
        .unwrap_or(member_canonical);
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

fn normalize_selector_path(raw: &str) -> Option<String> {
    let path = Path::new(raw);
    if path.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        Some(".".to_owned())
    } else {
        Some(parts.join("/"))
    }
}

fn safe_prefix(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

impl Workspace {
    /// Load and strictly validate the workspace rooted at `root`.
    pub fn load(root: &Path) -> Result<Self> {
        let ws_root = fs::canonicalize(root).map_err(|e| error(root, e))?;
        let root_manifest = ws_root.join(MANIFEST);
        if !root_manifest.is_file() {
            return Err(mandatory_error(&root_manifest, "missing shiki.toml"));
        }
        let root_doc = read_manifest(&ws_root)?;
        let (_, mut all_warnings) = manifest::validate_manifest(
            &root_doc,
            &root_manifest,
            &manifest::current_cli_version(),
        )?;

        parse_patches(&root_doc, &root_manifest)?;

        let ws_table = root_doc
            .get("workspace")
            .and_then(|item| item.as_table_like())
            .ok_or_else(|| mandatory_error(&root_manifest, "missing [workspace] table"))?;
        let members_arr = ws_table
            .get("members")
            .and_then(|item| item.as_array())
            .ok_or_else(|| {
                mandatory_error(
                    &root_manifest,
                    "missing workspace.members (expected an array of member paths)",
                )
            })?;

        let mut seen_paths: BTreeMap<PathBuf, String> = BTreeMap::new();
        let mut raw_entries: Vec<(PathBuf, String)> = Vec::new();

        for elem in members_arr.iter() {
            let raw = elem.as_str().ok_or_else(|| {
                mandatory_error(
                    &root_manifest,
                    "invalid workspace.members: every member entry must be a string",
                )
            })?;
            if raw.trim().is_empty() {
                return Err(mandatory_error(
                    &root_manifest,
                    "invalid workspace.members: member path cannot be empty",
                ));
            }
            check_lexical_within_root(raw, &root_manifest)?;

            let candidate = ws_root.join(raw);
            let meta = fs::metadata(&candidate).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    mandatory_error(
                        &root_manifest,
                        format!(
                            "workspace member '{}' directory does not exist",
                            git::sanitize_terminal(raw)
                        ),
                    )
                } else {
                    mandatory_error(
                        &root_manifest,
                        format!("workspace member '{}': {e}", git::sanitize_terminal(raw)),
                    )
                }
            })?;
            if !meta.is_dir() {
                return Err(mandatory_error(
                    &root_manifest,
                    format!(
                        "workspace member '{}' is not a directory",
                        git::sanitize_terminal(raw)
                    ),
                ));
            }
            let canonical = fs::canonicalize(&candidate).map_err(|e| {
                mandatory_error(
                    &root_manifest,
                    format!("workspace member '{}': {e}", git::sanitize_terminal(raw)),
                )
            })?;
            if !canonical.starts_with(&ws_root) {
                return Err(mandatory_error(
                    &root_manifest,
                    format!(
                        "workspace member '{}' escapes outside the workspace root (resolves to {})",
                        git::sanitize_terminal(raw),
                        canonical.display()
                    ),
                ));
            }
            let member_manifest = canonical.join(MANIFEST);
            match member_manifest.symlink_metadata() {
                Ok(m) if m.is_file() => {
                    let canon_manifest = fs::canonicalize(&member_manifest).map_err(|e| {
                        mandatory_error(
                            &member_manifest,
                            format!("workspace member '{}': {e}", git::sanitize_terminal(raw)),
                        )
                    })?;
                    if !canon_manifest.starts_with(&ws_root) {
                        return Err(mandatory_error(
                            &member_manifest,
                            format!(
                                "workspace member '{}' manifest escapes outside the workspace root",
                                git::sanitize_terminal(raw)
                            ),
                        ));
                    }
                }
                Ok(_) => {
                    return Err(mandatory_error(
                        &member_manifest,
                        format!(
                            "workspace member '{}' shiki.toml must be a regular file",
                            git::sanitize_terminal(raw)
                        ),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(mandatory_error(
                        &member_manifest,
                        format!(
                            "workspace member '{}' is missing shiki.toml",
                            git::sanitize_terminal(raw)
                        ),
                    ));
                }
                Err(e) => {
                    return Err(mandatory_error(
                        &member_manifest,
                        format!("workspace member '{}': {e}", git::sanitize_terminal(raw)),
                    ));
                }
            }

            if let Some(prev) = seen_paths.get(&canonical) {
                return Err(mandatory_error(
                    &root_manifest,
                    format!(
                        "duplicate workspace member path '{}' (resolves to the same directory as '{}')",
                        git::sanitize_terminal(raw),
                        git::sanitize_terminal(prev)
                    ),
                ));
            }
            seen_paths.insert(canonical.clone(), raw.to_owned());
            let rel_path = normalize_relative(&ws_root, &canonical);
            raw_entries.push((canonical, rel_path));
        }

        // Hybrid workspace root (`[package]` + `[workspace]`): include root as a member
        // if it was not explicitly listed as `"."` in `members`.
        if root_doc.get("package").is_some() && !seen_paths.contains_key(&ws_root) {
            seen_paths.insert(ws_root.clone(), ".".to_owned());
            raw_entries.push((ws_root.clone(), ".".to_owned()));
        }

        if raw_entries.is_empty() {
            return Err(mandatory_error(&root_manifest, "workspace has no members"));
        }

        // Parse & validate each member manifest, reject nested `[workspace]`,
        // and reject package name collisions.
        let mut parsed_members: Vec<(WorkspaceMember, Vec<PathBuf>)> =
            Vec::with_capacity(raw_entries.len());
        let mut seen_names: BTreeMap<String, String> = BTreeMap::new();
        let mut path_to_idx: BTreeMap<PathBuf, usize> = BTreeMap::new();

        for (canonical, rel_path) in raw_entries {
            let member_manifest = canonical.join(MANIFEST);
            let text = String::from_utf8(bundle::read(&member_manifest, bundle::LIMIT)?)
                .map_err(|e| mandatory_error(&member_manifest, e))?;
            let doc = text
                .parse::<DocumentMut>()
                .map_err(|e| mandatory_error(&member_manifest, e))?;
            if canonical != ws_root && doc.get("workspace").is_some() {
                return Err(mandatory_error(
                    &member_manifest,
                    format!("nested [workspace] is not allowed in workspace member '{rel_path}'"),
                ));
            }
            let (deps, _, warnings) = parse_manifest(&doc, &member_manifest)?;
            all_warnings.extend(warnings);
            let name = doc["package"]["name"].as_str().unwrap().to_owned();
            if let Some(prev_rel) = seen_names.get(&name) {
                return Err(mandatory_error(
                    &member_manifest,
                    format!(
                        "duplicate workspace member package name '{}' in '{}' (already declared in '{}')",
                        git::sanitize_terminal(&name),
                        git::sanitize_terminal(&rel_path),
                        git::sanitize_terminal(prev_rel)
                    ),
                ));
            }
            seen_names.insert(name.clone(), rel_path.clone());
            let path_deps: Vec<PathBuf> = deps
                .into_values()
                .filter_map(|d| match d {
                    Dependency::Path(p) => Some(p),
                    Dependency::Registry(_, _) | Dependency::Git(_) => None,
                })
                .collect();
            let idx = parsed_members.len();
            path_to_idx.insert(canonical.clone(), idx);
            parsed_members.push((
                WorkspaceMember {
                    name,
                    dir: canonical,
                    rel_path,
                },
                path_deps,
            ));
        }

        // Build inter-member dependency edges (including transitive local path deps).
        let n = parsed_members.len();
        let mut deps_of: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let mut dependents_of: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];

        for (u, (member, direct_paths)) in parsed_members.iter().enumerate() {
            let mut visited_local: BTreeSet<PathBuf> = BTreeSet::new();
            let mut stack: Vec<(PathBuf, PathBuf)> = direct_paths
                .iter()
                .map(|p| (member.dir.clone(), p.clone()))
                .collect();
            while let Some((base_dir, rel_dep)) = stack.pop() {
                let Ok(dep_canonical) = fs::canonicalize(base_dir.join(&rel_dep)) else {
                    continue;
                };
                if let Some(&v) = path_to_idx.get(&dep_canonical) {
                    if v == u {
                        return Err(mandatory_error(
                            &member.dir.join(MANIFEST),
                            format!(
                                "cyclic dependency between workspace members: {} -> {}",
                                member.name, member.name
                            ),
                        ));
                    }
                    deps_of[u].insert(v);
                    dependents_of[v].insert(u);
                    continue;
                }
                // Follow intermediate non-member local path packages to catch
                // indirect inter-member dependencies and cycles.
                if !visited_local.insert(dep_canonical.clone()) {
                    continue;
                }
                let dep_manifest = dep_canonical.join(MANIFEST);
                if let Ok(doc) = read_manifest(&dep_canonical)
                    && let Ok((sub_deps, _, _)) = parse_manifest(&doc, &dep_manifest)
                {
                    for d in sub_deps.into_values() {
                        if let Dependency::Path(p) = d {
                            stack.push((dep_canonical.clone(), p));
                        }
                    }
                }
            }
        }

        // Deterministic Kahn topological sort: dependencies before dependents,
        // breaking ties lexicographically by `(member.name, member.rel_path)`.
        let mut in_degree: Vec<usize> = deps_of.iter().map(BTreeSet::len).collect();
        let mut ready: BTreeSet<(String, String, usize)> = BTreeSet::new();
        for (idx, &deg) in in_degree.iter().enumerate() {
            if deg == 0 {
                let m = &parsed_members[idx].0;
                ready.insert((m.name.clone(), m.rel_path.clone(), idx));
            }
        }

        let mut order: Vec<usize> = Vec::with_capacity(n);
        while let Some((_, _, v)) = ready.pop_first() {
            order.push(v);
            for &u in &dependents_of[v] {
                in_degree[u] -= 1;
                if in_degree[u] == 0 {
                    let m = &parsed_members[u].0;
                    ready.insert((m.name.clone(), m.rel_path.clone(), u));
                }
            }
        }

        if order.len() < n {
            let cycle = find_cycle(&parsed_members, &deps_of, &in_degree);
            return Err(mandatory_error(
                &root_manifest,
                format!(
                    "cyclic dependency between workspace members: {}",
                    cycle.join(" -> ")
                ),
            ));
        }

        let members: Vec<WorkspaceMember> = order
            .into_iter()
            .map(|idx| parsed_members[idx].0.clone())
            .collect();

        Ok(Self {
            members,
            warnings: dedup_warnings(all_warnings),
        })
    }

    /// Select members matching `-p`/`--package` filters, preserving deterministic
    /// topological order. When `requested` is empty, all members are returned.
    pub fn select(
        &self,
        requested: &[String],
    ) -> std::result::Result<Vec<&WorkspaceMember>, String> {
        if requested.is_empty() {
            return Ok(self.members.iter().collect());
        }
        let mut selected_indices: BTreeSet<usize> = BTreeSet::new();
        for spec in requested {
            let Some(normalized) = normalize_selector_path(spec) else {
                return Err(format!(
                    "invalid workspace member selector '{}': path must be a member name or relative path inside the workspace",
                    git::sanitize_terminal(spec)
                ));
            };
            let found = self
                .members
                .iter()
                .position(|m| m.name == *spec)
                .or_else(|| self.members.iter().position(|m| m.rel_path == normalized));
            match found {
                Some(idx) => {
                    selected_indices.insert(idx);
                }
                None => {
                    let mut known: Vec<String> = self
                        .members
                        .iter()
                        .map(|m| {
                            if m.rel_path == m.name || m.rel_path == "." {
                                m.name.clone()
                            } else {
                                format!("{} ({})", m.name, m.rel_path)
                            }
                        })
                        .collect();
                    known.sort();
                    return Err(format!(
                        "unknown workspace member '{}'; known workspace members: {}",
                        git::sanitize_terminal(spec),
                        known.join(", ")
                    ));
                }
            }
        }
        Ok(selected_indices
            .into_iter()
            .map(|idx| &self.members[idx])
            .collect())
    }

    /// Inspect resolved external dependencies (`registry` / `git`) across all
    /// workspace members (from existing `shiki.lock` files or non-persisting
    /// in-memory resolution) and report every package whose normalized
    /// per-member coordinate sets differ across members.
    pub fn version_drift(&self, options: &super::Options) -> Vec<VersionDrift> {
        let mut by_key: BTreeMap<DriftKey, (String, String, Vec<DriftEntry>)> = BTreeMap::new();

        for member in &self.members {
            let Some(pins) = graph::resolve_external_pins(&member.dir, options) else {
                continue;
            };
            for pin in pins {
                let key = match pin.source.as_str() {
                    "registry" => DriftKey::Registry {
                        name: pin.name.clone(),
                    },
                    "git" => DriftKey::Git {
                        url: git::repository(pin.git.as_deref().unwrap_or_default()),
                        subdir: pin.subdir.clone(),
                    },
                    _ => continue,
                };
                let entry = DriftEntry {
                    member: member.name.clone(),
                    member_path: member.rel_path.clone(),
                    version: pin.version.clone(),
                    rev: pin.rev.clone(),
                    sha256: pin.sha256.clone(),
                };
                let bucket = by_key
                    .entry(key)
                    .or_insert_with(|| (pin.name.clone(), pin.source.clone(), Vec::new()));
                if !bucket.2.contains(&entry) {
                    bucket.2.push(entry);
                }
            }
        }

        type DriftCoord<'a> = (&'a str, Option<&'a str>, &'a str);
        let mut drifts = Vec::new();
        for (key, (dep_name, source, mut entries)) in by_key {
            // Compare normalized per-member coordinate sets so identical multi-version
            // sets across members (e.g. both resolving {1.0.0, 2.0.0}) do not trigger drift.
            let mut per_member: BTreeMap<&str, BTreeSet<DriftCoord<'_>>> = BTreeMap::new();
            for e in &entries {
                let coord = match &key {
                    DriftKey::Registry { .. } => (e.version.as_str(), None, e.sha256.as_str()),
                    DriftKey::Git { .. } => {
                        (e.version.as_str(), e.rev.as_deref(), e.sha256.as_str())
                    }
                };
                per_member
                    .entry(e.member.as_str())
                    .or_default()
                    .insert(coord);
            }
            if per_member.len() < 2 {
                continue;
            }
            let distinct_member_sets: BTreeSet<&BTreeSet<DriftCoord<'_>>> =
                per_member.values().collect();
            if distinct_member_sets.len() < 2 {
                continue;
            }
            entries.sort_by(|a, b| {
                a.member
                    .cmp(&b.member)
                    .then_with(|| a.member_path.cmp(&b.member_path))
                    .then_with(|| a.version.cmp(&b.version))
                    .then_with(|| a.rev.cmp(&b.rev))
                    .then_with(|| a.sha256.cmp(&b.sha256))
            });
            let (git_url, subdir) = match key {
                DriftKey::Registry { .. } => (None, None),
                DriftKey::Git { url, subdir } => (Some(url), subdir),
            };
            drifts.push(VersionDrift {
                dependency: dep_name,
                source,
                git: git_url,
                subdir,
                entries,
            });
        }

        drifts.sort_by(|a, b| {
            a.dependency
                .cmp(&b.dependency)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.git.cmp(&b.git))
                .then_with(|| a.subdir.cmp(&b.subdir))
        });
        drifts
    }
}

/// Find a deterministic cycle among remaining nodes with `in_degree > 0`.
fn find_cycle(
    members: &[(WorkspaceMember, Vec<PathBuf>)],
    deps_of: &[BTreeSet<usize>],
    in_degree: &[usize],
) -> Vec<String> {
    let mut candidates: Vec<usize> = (0..members.len()).filter(|&i| in_degree[i] > 0).collect();
    candidates.sort_by(|&a, &b| {
        members[a]
            .0
            .name
            .cmp(&members[b].0.name)
            .then_with(|| members[a].0.rel_path.cmp(&members[b].0.rel_path))
    });
    let mut state = vec![0u8; members.len()]; // 0 = unvisited, 1 = on stack, 2 = done
    let mut stack: Vec<usize> = Vec::new();

    fn dfs(
        u: usize,
        members: &[(WorkspaceMember, Vec<PathBuf>)],
        deps_of: &[BTreeSet<usize>],
        state: &mut [u8],
        stack: &mut Vec<usize>,
    ) -> Option<Vec<String>> {
        state[u] = 1;
        stack.push(u);
        let mut nexts: Vec<usize> = deps_of[u].iter().copied().collect();
        nexts.sort_by(|&a, &b| {
            members[a]
                .0
                .name
                .cmp(&members[b].0.name)
                .then_with(|| members[a].0.rel_path.cmp(&members[b].0.rel_path))
        });
        for v in nexts {
            if state[v] == 1 {
                let pos = stack.iter().position(|&x| x == v).unwrap();
                let mut names: Vec<String> = stack[pos..]
                    .iter()
                    .map(|&idx| members[idx].0.name.clone())
                    .collect();
                names.push(members[v].0.name.clone());
                return Some(names);
            }
            if state[v] == 0
                && let Some(cycle) = dfs(v, members, deps_of, state, stack)
            {
                return Some(cycle);
            }
        }
        stack.pop();
        state[u] = 2;
        None
    }

    for start in candidates {
        if state[start] == 0
            && let Some(cycle) = dfs(start, members, deps_of, &mut state, &mut stack)
        {
            return cycle;
        }
    }
    vec!["<cycle>".to_owned()]
}

/// Emit cross-member dependency version-drift warnings to stderr in plain-text
/// mode only. Suppressed in `--format json` mode so JSON stdout/stderr stay valid.
pub fn emit_version_drift(drifts: &[VersionDrift], json: bool) {
    if json || drifts.is_empty() {
        return;
    }
    for drift in drifts {
        let dep = git::sanitize_terminal(&drift.dependency);
        let source_desc = match (&drift.git, &drift.subdir) {
            (Some(url), Some(sub)) => format!(
                "git {} (subdir {})",
                git::sanitize_terminal(url),
                git::sanitize_terminal(sub)
            ),
            (Some(url), None) => format!("git {}", git::sanitize_terminal(url)),
            (None, _) => git::sanitize_terminal(&drift.source),
        };
        eprintln!("warning: dependency version drift for '{dep}' ({source_desc}):");
        let same_version = drift
            .entries
            .iter()
            .map(|e| e.version.as_str())
            .collect::<BTreeSet<_>>()
            .len()
            == 1;
        for entry in &drift.entries {
            let member = git::sanitize_terminal(&entry.member);
            let path = git::sanitize_terminal(&entry.member_path);
            let ver = git::sanitize_terminal(&entry.version);
            match &entry.rev {
                Some(rev) => {
                    eprintln!(
                        "  {member} ({path}): {ver} (rev {})",
                        git::sanitize_terminal(rev)
                    );
                }
                None if same_version => {
                    let short = safe_prefix(&git::sanitize_terminal(&entry.sha256), 12);
                    eprintln!("  {member} ({path}): {ver} (sha256 {short})");
                }
                None => {
                    eprintln!("  {member} ({path}): {ver}");
                }
            }
        }
    }
}

/// Structured JSON representation of cross-member version drift.
pub fn version_drift_json(drifts: &[VersionDrift]) -> Vec<Value> {
    drifts
        .iter()
        .map(|d| {
            let members: Vec<Value> = d
                .entries
                .iter()
                .map(|e| {
                    let mut obj = json!({
                        "member": e.member,
                        "path": e.member_path,
                        "version": e.version,
                        "sha256": e.sha256,
                    });
                    if let Some(rev) = &e.rev {
                        obj["rev"] = json!(rev);
                    }
                    obj
                })
                .collect();
            let mut obj = json!({
                "dependency": d.dependency,
                "source": d.source,
                "members": members,
            });
            if let Some(url) = &d.git {
                obj["git"] = json!(url);
            }
            if let Some(sub) = &d.subdir {
                obj["subdir"] = json!(sub);
            }
            obj
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_member(root: &Path, rel: &str, name: &str, extra_toml: &str) {
        let dir = root.join(rel);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("shiki.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{extra_toml}"),
        )
        .unwrap();
        fs::write(dir.join("src/lib.shiki"), "pub fn v() -> Int { 1 }\n").unwrap();
    }

    #[test]
    fn topological_order_is_deterministic_regardless_of_manifest_order() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("shiki.toml"),
            "[workspace]\nmembers = [\"pkg-c\", \"pkg-b\", \"pkg-a\", \"pkg-d\"]\n",
        )
        .unwrap();
        write_member(root, "pkg-a", "pkg-a", "");
        write_member(
            root,
            "pkg-b",
            "pkg-b",
            "[dependencies]\npkg_a = { path = \"../pkg-a\" }\n",
        );
        write_member(
            root,
            "pkg-c",
            "pkg-c",
            "[dependencies]\npkg_b = { path = \"../pkg-b\" }\n",
        );
        write_member(root, "pkg-d", "pkg-d", "");

        let ws = Workspace::load(root).unwrap();
        let names: Vec<&str> = ws.members.iter().map(|m| m.name.as_str()).collect();
        // pkg-a and pkg-d have in-degree 0 -> pkg-a runs first, unlocking pkg-b
        // (lexicographically before pkg-d), which unlocks pkg-c (before pkg-d), then pkg-d.
        assert_eq!(names, vec!["pkg-a", "pkg-b", "pkg-c", "pkg-d"]);

        // Selecting a subset preserves topological order and deduplicates.
        let subset = ws
            .select(&["pkg-c".into(), "pkg-a".into(), "pkg-c".into()])
            .unwrap();
        let sub_names: Vec<&str> = subset.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(sub_names, vec!["pkg-a", "pkg-c"]);
    }

    #[test]
    fn rejects_escape_duplicates_collisions_missing_nested_and_cycles() {
        // 1. Escape via ..
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"../outside\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(err.message.contains("escapes"), "{err:?}");

        // 2. Duplicate paths spelled differently ("./a" and "a")
        let dir = tempdir().unwrap();
        write_member(dir.path(), "a", "pkg-a", "");
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"./a\", \"a\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(
            err.message.contains("duplicate workspace member"),
            "{err:?}"
        );

        // 3. Package name collision
        let dir = tempdir().unwrap();
        write_member(dir.path(), "a", "same-name", "");
        write_member(dir.path(), "b", "same-name", "");
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"a\", \"b\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(
            err.message
                .contains("duplicate workspace member package name"),
            "{err:?}"
        );

        // 4. Missing directory and missing shiki.toml
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"missing\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(err.message.contains("does not exist"), "{err:?}");

        fs::create_dir_all(dir.path().join("empty")).unwrap();
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"empty\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(err.message.contains("missing shiki.toml"), "{err:?}");

        // 5. Nested [workspace] inside a member
        let dir = tempdir().unwrap();
        write_member(
            dir.path(),
            "sub",
            "sub",
            "\n[workspace]\nmembers = [\"leaf\"]\n",
        );
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"sub\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(err.message.contains("nested [workspace]"), "{err:?}");

        // 6. Inter-member dependency cycle
        let dir = tempdir().unwrap();
        write_member(
            dir.path(),
            "a",
            "pkg-a",
            "[dependencies]\npkg_b = { path = \"../b\" }\n",
        );
        write_member(
            dir.path(),
            "b",
            "pkg-b",
            "[dependencies]\npkg_a = { path = \"../a\" }\n",
        );
        fs::write(
            dir.path().join("shiki.toml"),
            "[workspace]\nmembers = [\"a\", \"b\"]\n",
        )
        .unwrap();
        let err = Workspace::load(dir.path()).unwrap_err();
        assert!(err.message.contains("cyclic dependency"), "{err:?}");
        assert!(
            err.message.contains("pkg-a") && err.message.contains("pkg-b"),
            "{err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        use std::os::unix::fs::symlink;
        let outer = tempdir().unwrap();
        let outside = outer.path().join("outside");
        write_member(outer.path(), "outside", "outside", "");
        let ws = outer.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        symlink(&outside, ws.join("sneaky")).unwrap();
        fs::write(
            ws.join("shiki.toml"),
            "[workspace]\nmembers = [\"sneaky\"]\n",
        )
        .unwrap();
        let err = Workspace::load(&ws).unwrap_err();
        assert!(err.message.contains("escapes"), "{err:?}");
    }

    #[test]
    fn hybrid_root_includes_root_package_without_duplicate() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
        write_member(root, "sub", "sub-lib", "");
        fs::write(
            root.join("shiki.toml"),
            "[package]\nname = \"root-app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nsub_lib = { path = \"sub\" }\n\n[workspace]\nmembers = [\"sub\"]\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let names: Vec<&str> = ws.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["sub-lib", "root-app"]);
        assert_eq!(ws.members[1].rel_path, ".");
    }

    #[test]
    fn rejects_empty_members_including_hybrid_root() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
        fs::write(
            root.join("shiki.toml"),
            "[package]\nname = \"root-app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[workspace]\nmembers = []\n",
        )
        .unwrap();
        let err = Workspace::load(root).unwrap_err();
        assert!(err.message.contains("at least one member"), "{err:?}");
    }

    #[test]
    fn selector_rejects_absolute_and_parent_escaping_paths() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
        write_member(root, "alpha", "alpha", "");
        fs::write(
            root.join("shiki.toml"),
            "[package]\nname = \"root-app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[workspace]\nmembers = [\"alpha\"]\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();

        for bad in ["../alpha", "/alpha", "..", "alpha/../alpha"] {
            let err = ws.select(&[bad.into()]).unwrap_err();
            assert!(
                err.contains("invalid workspace member selector"),
                "{bad}: {err}"
            );
        }
        assert_eq!(ws.select(&["./alpha".into()]).unwrap()[0].name, "alpha");
        assert_eq!(ws.select(&["alpha/".into()]).unwrap()[0].name, "alpha");
        assert_eq!(ws.select(&[".".into()]).unwrap()[0].name, "root-app");
        assert_eq!(ws.select(&["./".into()]).unwrap()[0].name, "root-app");
    }

    #[test]
    fn safe_prefix_handles_multibyte_utf8_without_panicking() {
        let utf8 = "あいうえおあいうえおあいうえお";
        assert_eq!(safe_prefix(utf8, 12).chars().count(), 12);
        let drift = VersionDrift {
            dependency: "dep".into(),
            source: "registry".into(),
            git: None,
            subdir: None,
            entries: vec![
                DriftEntry {
                    member: "a".into(),
                    member_path: "a".into(),
                    version: "1.0.0".into(),
                    rev: None,
                    sha256: "あいうえおあいうえお".into(),
                },
                DriftEntry {
                    member: "b".into(),
                    member_path: "b".into(),
                    version: "1.0.0".into(),
                    rev: None,
                    sha256: "かきくけこかきくけこ".into(),
                },
            ],
        };
        emit_version_drift(&[drift], false);
    }

    #[test]
    fn identical_multi_version_sets_across_members_do_not_report_drift() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_member(root, "pkg-a", "pkg-a", "");
        write_member(root, "pkg-b", "pkg-b", "");
        fs::write(
            root.join("shiki.toml"),
            "[workspace]\nmembers = [\"pkg-a\", \"pkg-b\"]\n",
        )
        .unwrap();
        let sha1 = "1".repeat(64);
        let sha2 = "2".repeat(64);
        let abi = shiki_interpreter::ABI_VERSION;
        let same_multi_lock = format!(
            r#"{{
  "schemaVersion": 1,
  "abiVersion": {abi},
  "packages": [
    {{"name":"root","version":"0.1.0","source":"root","sha256":"{sha1}","license":null,"effects":[],"dependencies":{{"d1":1,"d2":2}}}},
    {{"name":"shared","version":"1.0.0","source":"registry","sha256":"{sha1}","license":null,"effects":[],"dependencies":{{}}}},
    {{"name":"shared","version":"2.0.0","source":"registry","sha256":"{sha2}","license":null,"effects":[],"dependencies":{{}}}}
  ]
}}"#
        );
        fs::write(root.join("pkg-a/shiki.lock"), &same_multi_lock).unwrap();
        fs::write(root.join("pkg-b/shiki.lock"), &same_multi_lock).unwrap();

        let ws = Workspace::load(root).unwrap();
        let drifts = ws.version_drift(&super::super::Options::default());
        assert!(
            drifts.is_empty(),
            "identical multi-version sets must not report drift: {drifts:?}"
        );

        // Now pkg-b only pins 1.0.0 -> differing sets MUST report drift!
        let single_lock = format!(
            r#"{{
  "schemaVersion": 1,
  "abiVersion": {abi},
  "packages": [
    {{"name":"root","version":"0.1.0","source":"root","sha256":"{sha1}","license":null,"effects":[],"dependencies":{{"d1":1}}}},
    {{"name":"shared","version":"1.0.0","source":"registry","sha256":"{sha1}","license":null,"effects":[],"dependencies":{{}}}}
  ]
}}"#
        );
        fs::write(root.join("pkg-b/shiki.lock"), &single_lock).unwrap();
        let drifts = ws.version_drift(&super::super::Options::default());
        assert_eq!(drifts.len(), 1, "{drifts:?}");
        assert_eq!(drifts[0].dependency, "shared");
    }
}
