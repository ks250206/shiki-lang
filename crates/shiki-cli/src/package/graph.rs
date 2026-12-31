use super::{
    Dependency, LintConfig, MANIFEST, ManifestWarning, Project, Result,
    bundle::{self, Bundle, Declared, LIMIT, digest, directory},
    check_root_manifest_mandatory, dedup_warnings, error,
    git::{self, GitSelector, TrackMap},
    parse_manifest, parse_patches, read_manifest, root,
    workspace::inherited_patches,
};
use crate::Package;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shiki_interpreter::Statements;
use shiki_syntax::Effects;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use toml_edit::DocumentMut;

pub const LOCK_SCHEMA: u32 = 1;

/// Controls how package resolution interacts with lockfiles, caches, and the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenMode {
    /// Standard CLI resolution: honors `locked` and `offline`, may refresh a
    /// path-only stale lockfile, and may fetch missing dependencies when online.
    #[default]
    Standard,
    /// Read-only editor/LSP analysis mode:
    /// - Strictly forbids all network access (Git clone/fetch/ls-remote, HTTP, etc.).
    /// - Strictly forbids all writes, updates, or creations of `shiki.lock` and cache files.
    /// - Works cleanly both with and without `shiki.lock`.
    /// - Surfaces clear, actionable errors for uncached or unpinned external dependencies.
    ReadOnlyAnalysis,
}

#[derive(Default)]
pub struct Options {
    pub registry: Option<PathBuf>,
    pub locked: bool,
    pub offline: bool,
    pub json: bool,
    pub mode: OpenMode,
}
impl Options {
    pub fn read_only_analysis() -> Self {
        Self {
            mode: OpenMode::ReadOnlyAnalysis,
            ..Default::default()
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.mode == OpenMode::ReadOnlyAnalysis
    }

    pub fn no_network(&self) -> bool {
        self.offline || self.is_read_only()
    }

    pub fn no_writes(&self) -> bool {
        self.offline || self.is_read_only()
    }

    pub fn registry(&self) -> Result<&Path> {
        self.registry.as_deref().ok_or_else(|| {
            error(
                Path::new(MANIFEST),
                "specify --registry DIR or SHIKI_REGISTRY",
            )
        })
    }
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Lock {
    schema_version: u32,
    abi_version: u32,
    packages: Vec<Pin>,
}
#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Pin {
    name: String,
    version: String,
    source: String,
    sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    tags: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subdir: Option<String>,
    license: Option<String>,
    effects: Effects,
    dependencies: BTreeMap<String, usize>,
    /// The SHA-256 of each SQL statement by driver and name (ADR 0474), so
    /// that an update and a review of this file show which ones changed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    statements: BTreeMap<String, BTreeMap<String, String>>,
    /// Present when the top-level `[patch]` chose this package (ADR 0480):
    /// what its users asked for instead. Empty when all of them already asked
    /// for the source of the patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patched: Option<BTreeSet<Original>>,
}

/// A package that a `[patch]` replaced.
#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct Original {
    source: String,
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subdir: Option<String>,
}

impl Original {
    /// Whether this is an entry that `shiki lock` could have written.
    fn is_valid(&self, lock_path: &Path) -> bool {
        let tag = self.tag.as_deref();
        Version::parse(&self.version).is_ok()
            && match self.source.as_str() {
                "git" => {
                    self.git.is_some()
                        && self.rev.as_deref().is_some_and(git::is_full_sha)
                        && tag.is_none_or(|t| git::validate_ref_name(t, "tag", lock_path).is_ok())
                }
                "registry" | "path" => {
                    self.git.is_none()
                        && self.rev.is_none()
                        && tag.is_none()
                        && self.subdir.is_none()
                }
                _ => false,
            }
    }

    /// Whether `edge` asks for this package. A local path never does: its
    /// manifest is at hand, so it is read again instead.
    fn requested_by(&self, edge: &Edge, lock_path: &Path) -> bool {
        if !self.is_valid(lock_path) {
            return false;
        }
        match edge {
            Edge::Local(_) => false,
            Edge::Registry(_, req) => {
                self.source == "registry"
                    && Version::parse(&self.version).is_ok_and(|v| req.matches(&v))
            }
            Edge::Commit(key) => {
                self.source == "git"
                    && git::same_repository(self.git.as_deref(), &key.url)
                    && self.rev.as_deref() == Some(key.commit.as_str())
                    && self.subdir == key.subdir
                    && self.tag.is_none()
            }
            Edge::Git(spec) => self.selected_by(spec),
        }
    }

    fn selected_by(&self, spec: &git::GitSpec) -> bool {
        self.source == "git"
            && git::same_repository(self.git.as_deref(), &spec.url)
            && self.subdir == spec.subdir
            && match &spec.selector {
                GitSelector::Tag(tag) => self.tag.as_ref() == Some(tag),
                GitSelector::Rev(rev) => {
                    let commit = self.rev.as_deref();
                    self.tag.is_none()
                        && commit.is_some_and(|commit| commit.starts_with(rev.as_str()))
                }
                GitSelector::Version(req) => {
                    let tag = self.tag.as_deref();
                    tag.is_some_and(|t| git::tag_matches_req(t, req, spec.subdir.as_deref()))
                }
                GitSelector::Branch(_) | GitSelector::DefaultHead => self.tag.is_none(),
            }
    }
}

/// The replaced packages that `edges` account for, given what each of them may
/// have asked for. One edge asked for one package, though several can have
/// asked for the same, so this is a largest matching of edges and packages. An
/// entry of a lock that is not in it has no edge of its own.
fn accounted(edges: &[BTreeSet<Original>]) -> BTreeSet<Original> {
    fn place<'a>(
        edge: usize,
        edges: &'a [BTreeSet<Original>],
        seen: &mut BTreeSet<&'a Original>,
        taken: &mut BTreeMap<&'a Original, usize>,
    ) -> bool {
        if let Some(free) = edges[edge].iter().find(|o| !taken.contains_key(o)) {
            taken.insert(free, edge);
            return true;
        }
        for original in &edges[edge] {
            if seen.insert(original) && place(taken[original], edges, seen, taken) {
                taken.insert(original, edge);
                return true;
            }
        }
        false
    }
    let all: BTreeSet<&Original> = edges.iter().flatten().collect();
    let mut taken = BTreeMap::new();
    for edge in 0..edges.len() {
        if taken.len() == all.len() {
            break;
        }
        place(edge, edges, &mut BTreeSet::new(), &mut taken);
    }
    taken.into_keys().cloned().collect()
}

impl Pin {
    /// What differs from the statements of `old`, the previous pins of the
    /// same package.
    fn statement_changes(&self, old: &[&Self]) -> Vec<String> {
        let names = |pin: &Self| -> Vec<(String, String)> {
            let drivers = pin.statements.iter();
            drivers
                .flat_map(|(d, s)| s.keys().map(|n| (d.clone(), n.clone())))
                .collect()
        };
        let digest = |pin: &Self, (driver, name): &(String, String)| {
            pin.statements.get(driver)?.get(name).cloned()
        };
        let mut all: BTreeSet<_> = names(self).into_iter().collect();
        all.extend(old.iter().flat_map(|pin| names(pin)));
        all.iter()
            .filter_map(|key| {
                let new = digest(self, key);
                let mut before = old.iter().map(|pin| digest(pin, key));
                let present = old.iter().any(|pin| digest(pin, key).is_some());
                if before.any(|digest| digest == new) {
                    return None;
                }
                let change = match (present, new) {
                    (_, None) => "removed",
                    (true, _) => "changed",
                    (false, _) => "added",
                };
                Some(format!(
                    "{change} {} {}",
                    key.0,
                    git::sanitize_terminal(&key.1)
                ))
            })
            .collect()
    }

    fn all_tags(&self) -> impl Iterator<Item = &str> {
        self.tag
            .as_deref()
            .into_iter()
            .chain(self.tags.iter().map(String::as_str))
    }

    fn has_tag(&self, tag: &str) -> bool {
        self.all_tags().any(|t| t == tag)
    }

    fn add_tag(&mut self, tag: String) {
        match &self.tag {
            None => self.tag = Some(tag),
            Some(first) if first == &tag => {}
            Some(_) => {
                self.tags.insert(tag);
            }
        }
    }
}

impl Lock {
    fn read(path: &Path) -> Result<Self> {
        let lock: Self =
            serde_json::from_slice(&bundle::read(path, LIMIT)?).map_err(|e| error(path, e))?;
        if lock.schema_version != LOCK_SCHEMA
            || lock.abi_version != shiki_interpreter::ABI_VERSION
            || lock.packages.is_empty()
        {
            return Err(error(path, "unsupported or empty shiki.lock"));
        }
        Ok(lock)
    }

    fn write(&self, path: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|e| error(path, e))?;
        bytes.push(b'\n');
        bundle::write(path, &bytes, true)
    }

    fn sbom(&self, library: bool) -> serde_json::Value {
        let mut components = vec![];
        let mut edges = vec![];
        for (id, pin) in self.packages.iter().enumerate() {
            let reference = format!("pkg-{id}");
            let mut properties = vec![json!({"name":"shiki:source","value":pin.source})];
            if pin.source == "git" {
                if let Some(url) = &pin.git {
                    properties.push(json!({"name":"shiki:git","value":url}));
                }
                if let Some(rev) = &pin.rev {
                    properties.push(json!({"name":"shiki:rev","value":rev}));
                }
                if let Some(subdir) = &pin.subdir {
                    properties.push(json!({"name":"shiki:subdir","value":subdir}));
                }
            }
            for original in pin.patched.iter().flatten() {
                let origin = match (&original.git, &original.rev) {
                    (Some(url), Some(rev)) => format!(" {url} {rev}"),
                    _ => String::new(),
                };
                let value = format!("{} {}{origin}", original.source, original.version);
                properties.push(json!({"name":"shiki:patched","value":value}));
            }
            if id != 0 {
                let effects = pin.effects.iter().cloned().collect::<Vec<_>>().join(",");
                properties.push(json!({"name":"shiki:declaredEffects","value":effects}));
            }
            let mut component = json!({
                "type": if id==0 && !library {"application"} else {"library"},
                "bom-ref":reference, "name":pin.name, "version":pin.version,
                "properties":properties
            });
            if id != 0 {
                component["hashes"] = json!([{"alg":"SHA-256","content":pin.sha256}]);
            }
            if let Some(license) = &pin.license {
                component["licenses"] = json!([{"license":{"name":license}}]);
            }
            components.push(component);
            let children = pin
                .dependencies
                .values()
                .map(|id| format!("pkg-{id}"))
                .collect::<BTreeSet<_>>();
            edges.push(json!({"ref":reference,"dependsOn":children}));
        }
        let root = components.remove(0);
        json!({"bomFormat":"CycloneDX","specVersion":"1.6","version":1,
            "metadata":{"component":root},"components":components,"dependencies":edges})
    }

    fn check_update(&self, next: &Self, path: &Path, json: bool) -> Result<()> {
        for pin in next.packages.iter().skip(1) {
            let mut added = pin.effects.clone();
            let mut olds = Vec::new();
            if pin.source == "git" {
                // Match prior Git pins by repository identity `(git, subdir)` regardless of
                // `[package].name` so renaming a package cannot bypass immutable-tag checks.
                for old in self.packages.iter().skip(1).filter(|p| {
                    let url = pin.git.as_deref().unwrap_or_default();
                    p.source == "git"
                        && git::same_repository(p.git.as_deref(), url)
                        && p.subdir == pin.subdir
                }) {
                    for tag in pin.all_tags() {
                        if old.has_tag(tag) && (pin.rev != old.rev || pin.sha256 != old.sha256) {
                            return Err(error(
                                path,
                                format!(
                                    "{} {}: immutable git tag '{tag}' changed ({} -> {})",
                                    pin.name,
                                    pin.version,
                                    old.rev.as_deref().unwrap_or("?"),
                                    pin.rev.as_deref().unwrap_or("?"),
                                ),
                            ));
                        }
                    }
                    added.retain(|e| !old.effects.contains(e));
                    olds.push(old);
                }
            } else {
                for old in self
                    .packages
                    .iter()
                    .skip(1)
                    .filter(|p| p.name == pin.name && p.source == pin.source)
                {
                    if pin.source == "registry"
                        && pin.version == old.version
                        && pin.sha256 != old.sha256
                    {
                        return Err(error(
                            path,
                            format!(
                                "{} {}: immutable registry version changed",
                                pin.name, pin.version
                            ),
                        ));
                    }
                    added.retain(|e| !old.effects.contains(e));
                    olds.push(old);
                }
            }
            let changes = pin.statement_changes(&olds);
            if !json && !olds.is_empty() && !changes.is_empty() {
                eprintln!(
                    "warning: {} {}: SQL statements differ from the previous lock: {}; with the new lock, a policy that names this library in statements_from approves them",
                    pin.name,
                    pin.version,
                    changes.join(", ")
                );
            }
            if !json && !added.is_empty() {
                eprintln!(
                    "warning: {} {} declares additional effects: {added:?}",
                    pin.name, pin.version
                );
            }
        }
        Ok(())
    }
}

/// One commit of a repository. Two spellings of a URL give equal keys (see
/// `git::repository`). `url` is the first one met, and is what a fetch uses.
#[derive(Clone)]
struct GitKey {
    url: String,
    commit: String,
    subdir: Option<String>,
}

impl GitKey {
    fn identity(&self) -> (String, &str, Option<&str>) {
        let repository = git::repository(&self.url);
        (repository, &self.commit, self.subdir.as_deref())
    }

    /// Whether a lock entry is this commit of this repository.
    fn pinned_by(&self, pin: &Pin) -> bool {
        git::same_repository(pin.git.as_deref(), &self.url)
            && pin.rev.as_deref() == Some(self.commit.as_str())
            && pin.subdir == self.subdir
    }
}

impl PartialEq for GitKey {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for GitKey {}

impl std::hash::Hash for GitKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

/// Which packages a type mismatch is about, when it names two types alike that
/// come from different ones (#1163). `file` is where the mismatch is, and
/// `message` the checker's, which names a package by the alias of its user.
pub fn mismatched_packages(file: &Path, message: &str) -> Option<String> {
    let (_, types) = message.split_once("expected ")?;
    let (expected, found) = types.split_once(", found ")?;
    let paths = |text: &str| -> Vec<(String, String)> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
            .filter_map(|path| {
                let (alias, _) = path.split_once('.')?;
                let (_, name) = path.rsplit_once('.')?;
                Some((alias.to_owned(), name.to_owned()))
            })
            .collect()
    };
    let pairs: Vec<_> = paths(expected).into_iter().zip(paths(found)).collect();
    if pairs.is_empty() {
        return None;
    }
    let path = file.ancestors().skip(1).find_map(|dir| {
        let lock = dir.join("shiki.lock");
        lock.is_file().then_some(lock)
    })?;
    let lock = Lock::read(&path).ok()?;
    let named = |alias: &str| -> BTreeSet<usize> {
        let users = lock.packages.iter();
        users
            .filter_map(|p| p.dependencies.get(alias).copied())
            .filter(|id| *id < lock.packages.len())
            .collect()
    };
    pairs.into_iter().find_map(|((a, a_type), (b, b_type))| {
        let mut ids = named(&a);
        ids.extend(named(&b));
        let mut packages = ids.iter().map(|id| &lock.packages[*id]);
        let first = packages.next()?;
        let alike = a == b || packages.all(|p| p.name == first.name);
        if a_type != b_type || ids.len() < 2 || !alike {
            return None;
        }
        let origins: Vec<_> = ids
            .iter()
            .map(|id| {
                let pin = &lock.packages[*id];
                let origin = match (&pin.git, &pin.rev) {
                    (Some(url), Some(rev)) => {
                        format!("{url} at {}", rev.get(..12).unwrap_or(rev))
                    }
                    _ => pin.source.clone(),
                };
                git::sanitize_terminal(&format!("{} {} ({origin})", pin.name, pin.version))
            })
            .collect();
        Some(format!(
            "{a_type} comes from different packages: {}",
            origins.join(", ")
        ))
    })
}

#[derive(Hash, PartialEq, Eq, Clone)]
enum Source {
    Local(PathBuf),
    Registry(String, Version),
    Git(GitKey),
}

/// What one entry of `[dependencies]` asks for.
enum Edge {
    /// The canonical directory of a path dependency.
    Local(PathBuf),
    Registry(String, VersionReq),
    Git(git::GitSpec),
    /// A path dependency inside a Git repository: the commit of its user.
    Commit(GitKey),
}

impl std::fmt::Display for Edge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Local(path) => format!("path {}", path.display()),
            Self::Registry(_, req) => format!("version {req}"),
            Self::Git(spec) => spec.selector.to_string(),
            Self::Commit(_) => "path in the same repository".to_owned(),
        };
        f.write_str(&git::sanitize_terminal(&text))
    }
}

/// The package that an edge leads to.
#[derive(Clone)]
struct Target {
    source: Source,
    tag: Option<String>,
    /// Its entry in the lock that is pinned or preserved.
    old: Option<usize>,
}

/// An entry of the `[patch]` that applies to this graph (ADR 0480).
struct Patch {
    dependency: Dependency,
    /// The manifest that it is from.
    file: PathBuf,
    inherited: bool,
    used: bool,
    /// Its package and the version of it, once something needed them.
    target: Option<(Target, String)>,
}

struct Graph<'a> {
    root: &'a Path,
    options: &'a Options,
    pinned: Option<&'a Lock>,
    preserve_lock: Option<&'a Lock>,
    updating: bool,
    skip_external: bool,
    skip_registry: bool,
    /// Only the SQL of the packages matters: no Stage 2 query of effects.
    statements_only: bool,
    read_only_cache: bool,
    root_lint: LintConfig,
    warnings: Vec<ManifestWarning>,
    packages: Vec<Package>,
    permissions: Vec<Vec<String>>,
    statements: Vec<BTreeMap<String, Statements>>,
    declared: Vec<Declared>,
    old_lock_ids: Vec<Option<usize>>,
    ids: HashMap<Source, usize>,
    active: HashSet<usize>,
    active_git_repos: HashSet<(String, Option<String>)>,
    git_tracks: TrackMap,
    cached_registry_hashes: HashMap<(String, Version), String>,
    patches: BTreeMap<String, Patch>,
    /// Packages that were read for their name, before anything visits them.
    peeked: HashMap<GitKey, (Bundle, String)>,
    /// The name and version of the ones that a patch replaced.
    replaced: HashMap<GitKey, (String, String)>,
    /// For each package that a patch chose, what every edge to it may have
    /// asked for instead.
    redirected: BTreeMap<usize, Vec<BTreeSet<Original>>>,
    /// Who asked for each Git package, and how.
    requests: HashMap<Source, Vec<(usize, String)>>,
    next: Lock,
    remaining: usize,
}

impl<'a> Graph<'a> {
    fn new(root: &'a Path, options: &'a Options, pinned: Option<&'a Lock>, updating: bool) -> Self {
        Self {
            root,
            options,
            pinned,
            preserve_lock: None,
            updating,
            skip_external: false,
            skip_registry: false,
            statements_only: false,
            read_only_cache: false,
            root_lint: LintConfig::default(),
            warnings: vec![],
            packages: vec![],
            permissions: vec![],
            statements: vec![],
            declared: vec![],
            old_lock_ids: vec![],
            ids: HashMap::new(),
            active: HashSet::new(),
            active_git_repos: HashSet::new(),
            git_tracks: HashMap::new(),
            cached_registry_hashes: HashMap::new(),
            patches: BTreeMap::new(),
            peeked: HashMap::new(),
            replaced: HashMap::new(),
            redirected: BTreeMap::new(),
            requests: HashMap::new(),
            next: Lock {
                schema_version: LOCK_SCHEMA,
                abi_version: shiki_interpreter::ABI_VERSION,
                packages: vec![],
            },
            remaining: 128 * 1024 * 1024,
        }
    }

    fn choose_registry_from_lock(
        lock: &Lock,
        parent: usize,
        alias: &str,
        name: &str,
        req: &VersionReq,
    ) -> Option<(Version, usize)> {
        let child_id = *lock.packages.get(parent)?.dependencies.get(alias)?;
        let pin = lock.packages.get(child_id).filter(|p| {
            p.name == name
                && p.source == "registry"
                && p.sha256.len() == 64
                && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        })?;
        let ver = Version::parse(&pin.version).ok()?;
        (req.matches(&ver) && ver.build.is_empty()).then_some((ver, child_id))
    }

    fn match_git_pin<'b>(
        lock: &'b Lock,
        parent: usize,
        alias: &str,
        spec: &git::GitSpec,
        lock_path: &Path,
    ) -> Option<(usize, &'b Pin, Option<String>)> {
        let child_id = *lock.packages.get(parent)?.dependencies.get(alias)?;
        let pin = lock.packages.get(child_id)?;
        // This edge led somewhere else before a patch redirected it, so the
        // commit of the patch is no pin for it.
        let mut originals = pin.patched.iter().flatten();
        if originals.any(|original| original.selected_by(spec)) {
            return None;
        }
        let tag = Self::pin_matches(pin, spec, lock_path)?;
        Some((child_id, pin, tag))
    }

    /// Whether `spec` accepts the commit of `pin`, and by which tag.
    fn pin_matches(pin: &Pin, spec: &git::GitSpec, lock_path: &Path) -> Option<Option<String>> {
        let pin = Some(pin).filter(|p| {
            p.source == "git"
                && git::same_repository(p.git.as_deref(), &spec.url)
                && p.subdir == spec.subdir
                && p.rev.as_deref().is_some_and(git::is_full_sha)
                && p.sha256.len() == 64
                && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        })?;
        let commit = pin.rev.as_deref()?;
        let matched_tag = match &spec.selector {
            GitSelector::Tag(t) => {
                if git::validate_ref_name(t, "tag", lock_path).is_err() || !pin.has_tag(t) {
                    return None;
                }
                Some(t.clone())
            }
            GitSelector::Rev(r) => {
                if !commit.starts_with(r.as_str()) {
                    return None;
                }
                None
            }
            GitSelector::Version(req) => {
                // Require an explicit, validated tag in shiki.lock so remote re-tag checks
                // can never be bypassed by omitting `tag` from the lockfile.
                let tag = pin.all_tags().find(|t| {
                    git::validate_ref_name(t, "tag", lock_path).is_ok()
                        && git::tag_matches_req(t, req, spec.subdir.as_deref())
                })?;
                Some(tag.to_owned())
            }
            GitSelector::Branch(_) | GitSelector::DefaultHead => None,
        };
        Some(matched_tag)
    }

    /// In read-only analysis mode without `shiki.lock`, scan `.shiki/cache` for
    /// verified, canonical bundles matching `(name, req)` and select the highest
    /// matching SemVer version without modifying disk or touching any registry.
    fn choose_cached_registry(
        &mut self,
        alias: &str,
        name: &str,
        req: &VersionReq,
    ) -> Result<(Version, Option<usize>)> {
        let cache = self.root.join(".shiki").join("cache");
        let missing = || {
            error(
                &self.root.join(MANIFEST),
                format!(
                    "registry dependency '{alias}' ({name} {req}) is not cached locally and shiki.lock is absent; run shiki lock to fetch and pin it (read-only analysis does not access the network or write shiki.lock)"
                ),
            )
        };
        for dir in [cache.parent().unwrap(), &cache] {
            match dir.symlink_metadata() {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Err(error(dir, "expected a directory (no symlinks)")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
                Err(e) => return Err(error(dir, e)),
            }
        }

        let mut best: Option<(Version, String, PathBuf, String)> = None;
        let mut entries = 0usize;
        for entry in fs::read_dir(&cache).map_err(|e| error(&cache, e))? {
            entries += 1;
            if entries > 4096 {
                break;
            }
            let entry = entry.map_err(|e| error(&cache, e))?;
            let path = entry.path();
            let Some(stem) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .map(str::to_owned)
            else {
                continue;
            };
            if stem.len() != 64 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Ok(bytes) = bundle::read(&path, self.remaining.min(LIMIT)) else {
                continue;
            };
            let hash = digest(&bytes);
            if hash != stem {
                continue;
            }
            let Ok(bundle) = serde_json::from_slice::<Bundle>(&bytes) else {
                continue;
            };
            if bundle.encode(&path).ok().as_deref() != Some(bytes.as_slice()) {
                continue;
            }
            let Ok(doc) = bundle.manifest.parse::<DocumentMut>() else {
                continue;
            };
            let Some(pkg) = doc.get("package").and_then(|item| item.as_table_like()) else {
                continue;
            };
            if pkg.get("name").and_then(|v| v.as_str()) != Some(name) {
                continue;
            }
            let Some(ver) = pkg
                .get("version")
                .and_then(|v| v.as_str())
                .and_then(|s| Version::parse(s).ok())
                .filter(|v| v.build.is_empty() && req.matches(v))
            else {
                continue;
            };
            match &best {
                Some((best_ver, best_hash, _, _)) if *best_ver == ver && *best_hash != hash => {
                    return Err(error(
                        &cache,
                        format!(
                            "conflicting cached bundles for registry dependency '{name}' {ver}; run shiki lock"
                        ),
                    ));
                }
                Some((best_ver, _, _, _)) if ver <= *best_ver => {}
                _ => best = Some((ver, hash, path, bundle.manifest)),
            }
        }

        let Some((ver, hash, path, manifest)) = best else {
            return Err(missing());
        };
        // Validate the highest matching candidate's manifest (including mandatory
        // `[package].shiki` toolchain requirements) after SemVer selection so
        // incompatibilities are surfaced rather than skipped or masked by older versions.
        bundle::registry_manifest(&manifest, &path)?;
        self.cached_registry_hashes
            .insert((name.to_owned(), ver.clone()), hash);
        Ok((ver, None))
    }

    fn choose(
        &mut self,
        parent: usize,
        alias: &str,
        name: &str,
        req: &VersionReq,
    ) -> Result<(Version, Option<usize>)> {
        if let Some(lock) = self.pinned {
            return Self::choose_registry_from_lock(lock, parent, alias, name, req)
                .map(|(v, old_id)| (v, Some(old_id)))
                .ok_or_else(|| {
                    error(
                        &self.root.join("shiki.lock"),
                        "missing or incompatible pin; run shiki lock",
                    )
                });
        }
        if !self.updating {
            if self.options.is_read_only() {
                return self.choose_cached_registry(alias, name, req);
            }
            return Err(error(
                &self.root.join(MANIFEST),
                "registry dependency requires shiki lock",
            ));
        }
        if let Some(lock) = self.preserve_lock
            && let Some(old_parent_id) = self.old_lock_ids.get(parent).copied().flatten()
            && let Some((v, old_child_id)) =
                Self::choose_registry_from_lock(lock, old_parent_id, alias, name, req)
        {
            return Ok((v, Some(old_child_id)));
        }
        if self.options.is_read_only() {
            return Err(error(
                &self.root.join("shiki.lock"),
                format!(
                    "missing or incompatible pin for registry dependency '{alias}' ({name} {req}); run shiki lock"
                ),
            ));
        }
        let registry = self.options.registry()?;
        directory(registry, false)?;
        let dir = registry.join(name);
        directory(&dir, false)?;
        let mut best = None;
        for entry in fs::read_dir(&dir).map_err(|e| error(&dir, e))? {
            let entry = entry.map_err(|e| error(&dir, e))?;
            if let Some(v) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| Version::parse(s).ok())
                && v.build.is_empty()
                && req.matches(&v)
                && best.as_ref().is_none_or(|b| b < &v)
            {
                best = Some(v);
            }
        }
        best.map(|v| (v, None))
            .ok_or_else(|| error(&dir, format!("no version matching {req}")))
    }

    fn choose_git(
        &self,
        parent: usize,
        alias: &str,
        spec: &git::GitSpec,
        manifest_file: &Path,
    ) -> Result<Target> {
        let lock_path = self.root.join("shiki.lock");
        if let Some(lock) = self.pinned {
            let (child_id, pin, matched_tag) =
                Self::match_git_pin(lock, parent, alias, spec, &lock_path).ok_or_else(|| {
                    error(
                        &lock_path,
                        "missing or incompatible git pin; run shiki lock",
                    )
                })?;
            return self.pinned_target(spec, child_id, pin, matched_tag);
        }
        // During `shiki add --git` or relock, preserve already-locked Git pins so unrelated
        // dependencies are not silently upgraded and `--offline` / read-only analysis works
        // cleanly with existing locked deps.
        if let Some(lock) = self.preserve_lock
            && let Some(old_parent_id) = self.old_lock_ids.get(parent).copied().flatten()
            && let Some((old_child_id, pin, matched_tag)) =
                Self::match_git_pin(lock, old_parent_id, alias, spec, &lock_path)
        {
            return self.pinned_target(spec, old_child_id, pin, matched_tag);
        }
        self.resolve_git(alias, spec, manifest_file)
    }

    /// The commit of `pin`, an entry of the pinned or preserved lock.
    fn pinned_target(
        &self,
        spec: &git::GitSpec,
        id: usize,
        pin: &Pin,
        tag: Option<String>,
    ) -> Result<Target> {
        let commit = pin.rev.as_deref().unwrap();
        let tag = if self.pinned.is_some() {
            if !self.options.no_network()
                && let Some(tag) = tag.as_deref()
                && (self.options.locked || !git::is_bundle_cached(self.root, &pin.sha256))
            {
                git::verify_remote_tag(&spec.url, tag, commit, &self.root.join("shiki.lock"))?;
            }
            tag
        } else {
            tag.or_else(|| pin.tag.clone())
        };
        Ok(Target {
            source: Source::Git(GitKey {
                url: spec.url.clone(),
                commit: commit.to_owned(),
                subdir: spec.subdir.clone(),
            }),
            tag,
            old: Some(id),
        })
    }

    /// Resolve `spec` without a lock entry for it.
    fn resolve_git(
        &self,
        alias: &str,
        spec: &git::GitSpec,
        manifest_file: &Path,
    ) -> Result<Target> {
        if !self.updating && !self.options.is_read_only() {
            return Err(error(
                &self.root.join(MANIFEST),
                "git dependency requires shiki lock",
            ));
        }
        if self.updating && self.options.is_read_only() {
            return Err(error(
                &self.root.join("shiki.lock"),
                format!(
                    "missing or incompatible git pin for '{alias}' ({}); run shiki lock",
                    git::sanitize_terminal(&spec.url)
                ),
            ));
        }
        let resolved = if !self.updating {
            git::resolve_readonly_cached(spec, self.root, alias, manifest_file)?
        } else if self.options.no_network() {
            git::resolve_offline(spec, self.root)?
        } else {
            git::resolve_remote(spec, self.root, manifest_file)?
        };
        Ok(Target {
            source: Source::Git(GitKey {
                url: resolved.url,
                commit: resolved.commit,
                subdir: resolved.subdir,
            }),
            tag: resolved.tag,
            old: None,
        })
    }

    /// Take the `[patch]` of the top level, and of the workspace around it.
    /// Returns what the inherited part adds to the hash of the manifest: the
    /// lock of a member must not outlive a change of it.
    fn load_patches(&mut self, dir: &Path, manifest: &str, file: &Path) -> Result<String> {
        let mut hashed = String::new();
        if let Some((file, patches)) = inherited_patches(dir)? {
            for (name, dependency) in patches {
                let source = match &dependency {
                    Dependency::Path(path) => format!("path {}", path.display()),
                    Dependency::Git(spec) => format!(
                        "git {} {} {}",
                        spec.url,
                        spec.subdir.as_deref().unwrap_or("."),
                        spec.selector
                    ),
                    Dependency::Registry(..) => unreachable!("[patch] has no versions"),
                };
                hashed.push_str(&format!("\0{name} {source}"));
                self.add_patch(name, dependency, &file, true);
            }
        }
        let doc = manifest
            .parse::<DocumentMut>()
            .map_err(|e| error(file, e))?;
        for (name, dependency) in parse_patches(&doc, file)? {
            self.add_patch(name, dependency, file, false);
        }
        Ok(hashed)
    }

    fn add_patch(&mut self, name: String, dependency: Dependency, file: &Path, inherited: bool) {
        let patch = Patch {
            dependency,
            file: file.to_owned(),
            inherited,
            used: false,
            target: None,
        };
        self.patches.insert(name, patch);
    }

    /// Resolve an edge as if there were no `[patch]`.
    fn choose_target(
        &mut self,
        id: usize,
        alias: &str,
        edge: &Edge,
        file: &Path,
    ) -> Result<Target> {
        // The entry of a path dependency in the old lock.
        let kept = |lock: Option<&Lock>, same: &dyn Fn(&Pin) -> bool| {
            let lock = lock?;
            let old_pid = self.old_lock_ids.get(id).copied().flatten()?;
            let cid = *lock.packages.get(old_pid)?.dependencies.get(alias)?;
            same(lock.packages.get(cid)?).then_some(cid)
        };
        Ok(match edge {
            Edge::Local(path) => Target {
                source: Source::Local(path.clone()),
                tag: None,
                old: kept(self.preserve_lock, &|p| p.source == "path"),
            },
            Edge::Commit(key) => Target {
                source: Source::Git(key.clone()),
                tag: self.next.packages[id].tag.clone(),
                old: kept(self.pinned.or(self.preserve_lock), &|p| {
                    p.source == "git" && key.pinned_by(p)
                }),
            },
            Edge::Registry(name, req) => {
                let (version, old) = self.choose(id, alias, name, req)?;
                Target {
                    source: Source::Registry(name.clone(), version),
                    tag: None,
                    old,
                }
            }
            Edge::Git(spec) => self.choose_git(id, alias, spec, file)?,
        })
    }

    /// The target of an edge that the lock says a patch redirected, without
    /// looking at what it asked for: that may be gone, or not be cached.
    /// The second value has every entry that the edge can stand for. A lock
    /// that is about to be written needs the one that it does stand for, so
    /// the edge is resolved again when that is not certain.
    fn locked_patch(
        &mut self,
        id: usize,
        alias: &str,
        edge: &Edge,
    ) -> Result<Option<(Target, BTreeSet<Original>)>> {
        let lock_path = self.root.join("shiki.lock");
        let found = || {
            let lock = self.pinned.or(self.preserve_lock)?;
            let parent = match self.pinned {
                Some(_) => id,
                None => self.old_lock_ids.get(id).copied().flatten()?,
            };
            let child = *lock.packages.get(parent)?.dependencies.get(alias)?;
            let pin = lock.packages.get(child)?;
            if !self.patches.contains_key(&pin.name) {
                return None;
            }
            let originals = pin.patched.as_ref()?.iter();
            let asked: BTreeSet<_> = originals
                .filter(|original| original.requested_by(edge, &lock_path))
                .cloned()
                .collect();
            if self.pinned.is_none() && !self.options.is_read_only() {
                // It may also have asked for what the patch chose, and then
                // the entry is of another edge, which may be gone.
                let chosen = match edge {
                    Edge::Git(spec) => Self::pin_matches(pin, spec, &lock_path).is_some(),
                    _ => false,
                };
                if chosen || asked.len() != 1 {
                    return None;
                }
            }
            (!asked.is_empty()).then(|| (pin.name.clone(), asked))
        };
        let Some((name, originals)) = found() else {
            return Ok(None);
        };
        let (target, _) = self.patch_target(&name)?;
        Ok(Some((target, originals)))
    }

    /// Replace `target` when a patch names its package. The second value is
    /// what to record in the lock, if one does.
    fn apply_patch(
        &mut self,
        id: usize,
        edge: &Edge,
        target: Target,
        file: &Path,
    ) -> Result<(Target, Option<BTreeSet<Original>>)> {
        let Some((name, version)) = self.identify(&target, file)? else {
            return Ok((target, None));
        };
        if !self.patches.contains_key(&name) {
            return Ok((target, None));
        }
        let (chosen, chosen_version) = self.patch_target(&name)?;
        if chosen.source == target.source {
            return Ok((target, Some(BTreeSet::new())));
        }
        if self.updating {
            let new = Version::parse(&chosen_version).ok();
            let accepted = |req: &VersionReq| new.as_ref().is_some_and(|v| req.matches(v));
            let compatible = git::compat_track(&version) == git::compat_track(&chosen_version)
                && match edge {
                    Edge::Registry(_, req) => accepted(req),
                    Edge::Git(spec) => match &spec.selector {
                        GitSelector::Version(req) => accepted(req),
                        _ => true,
                    },
                    _ => true,
                };
            if !compatible {
                let user = &self.next.packages[id];
                self.warnings.push(ManifestWarning {
                    file: self.patches[&name].file.clone(),
                    section: Some("patch".to_owned()),
                    key: Some(name.clone()),
                    message: format!(
                        "[patch] replaces {name} {version}, which {} {} asks for ({edge}), with the incompatible {name} {chosen_version}",
                        user.name, user.version
                    ),
                });
            }
        }
        let (source, git, rev, subdir) = match target.source {
            Source::Local(_) => ("path", None, None, None),
            Source::Registry(..) => ("registry", None, None, None),
            Source::Git(key) => {
                self.peeked.remove(&key);
                self.replaced
                    .insert(key.clone(), (name.clone(), version.clone()));
                ("git", Some(key.url), Some(key.commit), key.subdir)
            }
        };
        // A preserved pin can have a tag that another edge asked for.
        let tag = match edge {
            Edge::Git(spec) => match spec.selector {
                GitSelector::Tag(_) | GitSelector::Version(_) => target.tag,
                _ => None,
            },
            _ => None,
        };
        let original = Original {
            source: source.to_owned(),
            version,
            git,
            rev,
            tag,
            subdir,
        };
        Ok((chosen, Some(BTreeSet::from([original]))))
    }

    /// The `package.name` and `package.version` of a package that may not be
    /// in the graph yet. `None` leaves it to `visit` to say what is wrong.
    fn identify(&mut self, target: &Target, file: &Path) -> Result<Option<(String, String)>> {
        let named = |doc: &DocumentMut| {
            let field = |key| Some(doc.get("package")?.get(key)?.as_str()?.to_owned());
            Some((field("name")?, field("version")?))
        };
        let key = match &target.source {
            Source::Registry(name, version) => {
                return Ok(Some((name.clone(), version.to_string())));
            }
            Source::Local(dir) => {
                return Ok(read_manifest(dir).ok().and_then(|doc| named(&doc)));
            }
            Source::Git(key) => key,
        };
        let of = |pin: &Pin| (pin.name.clone(), pin.version.clone());
        // `visit` compares the name in a lock with the one in the package.
        if let Some(lock) = self.pinned.or(self.preserve_lock)
            && let Some(pin) = target.old.and_then(|id| lock.packages.get(id))
        {
            return Ok(Some(of(pin)));
        }
        if self.pinned.is_some() {
            return Ok(None);
        }
        if let Some(id) = self.ids.get(&target.source) {
            return Ok(self.next.packages.get(*id).map(of));
        }
        if let Some(known) = self.replaced.get(key) {
            return Ok(Some(known.clone()));
        }
        if !self.peeked.contains_key(key) {
            let read = self.fetch_git(self.packages.len(), None, key, &target.tag, file)?;
            self.peeked.insert(key.clone(), read);
        }
        let manifest = self.peeked[key].0.manifest.parse::<DocumentMut>();
        Ok(manifest.ok().and_then(|doc| named(&doc)))
    }

    /// The package of the patch `name`, and its version.
    fn patch_target(&mut self, name: &str) -> Result<(Target, String)> {
        let patch = self.patches.get_mut(name).unwrap();
        patch.used = true;
        if let Some(target) = &patch.target {
            return Ok(target.clone());
        }
        let patch = &self.patches[name];
        let file = patch.file.clone();
        let what = format!("[patch] '{name}'");
        let lock_path = self.root.join("shiki.lock");
        let lock = self.pinned.or(self.preserve_lock);
        // Its entry in that lock, by what the entry must be.
        let mut pins = lock
            .iter()
            .flat_map(|lock| lock.packages.iter().enumerate())
            .filter(|(_, pin)| pin.name == name && pin.patched.is_some());
        let target = match &patch.dependency {
            Dependency::Path(path) => {
                let dir = file.parent().unwrap_or(Path::new(".")).join(path);
                let dir = dir
                    .canonicalize()
                    .map_err(|e| error(&file, format!("{what}: {}: {e}", path.display())))?;
                Target {
                    source: Source::Local(dir),
                    tag: None,
                    old: pins.find(|(_, pin)| pin.source == "path").map(|(id, _)| id),
                }
            }
            Dependency::Git(spec) => {
                let pin = pins.find_map(|(id, pin)| {
                    Some((id, pin, Self::pin_matches(pin, spec, &lock_path)?))
                });
                match pin {
                    Some((id, pin, tag)) => self.pinned_target(spec, id, pin, tag)?,
                    None if self.pinned.is_some() => {
                        return Err(error(
                            &lock_path,
                            format!("missing or incompatible pin for {what}; run shiki lock"),
                        ));
                    }
                    None => self.resolve_git(name, spec, &file)?,
                }
            }
            Dependency::Registry(..) => unreachable!("[patch] has no versions"),
        };
        let mut version = String::new();
        if let Some((found, found_version)) = self.identify(&target, &file)? {
            if found != name {
                return Err(error(
                    &file,
                    format!(
                        "{what}: that source has the package '{}', not '{name}'",
                        git::sanitize_terminal(&found)
                    ),
                ));
            }
            version = found_version;
        }
        let target = (target, version);
        self.patches.get_mut(name).unwrap().target = Some(target.clone());
        Ok(target)
    }

    /// Warn about entries of the own `[patch]` that no package has the name
    /// of. A workspace has its entries for all of its members.
    fn check_unused_patches(&mut self) {
        if self.skip_external || self.skip_registry {
            return;
        }
        let names: Vec<&str> = self.next.packages[1..]
            .iter()
            .map(|pin| pin.name.as_str())
            .collect();
        for (name, patch) in &self.patches {
            if patch.used || patch.inherited {
                continue;
            }
            let hint = shiki_syntax::suggest::did_you_mean(name, names.iter().copied());
            self.warnings.push(ManifestWarning {
                file: patch.file.clone(),
                section: Some("patch".to_owned()),
                key: Some(name.clone()),
                message: format!(
                    "unused [patch] '{name}': no dependency has this package name{hint}"
                ),
            });
        }
    }

    /// Two commits of one package (ADR 0098): who asks for which, and how to
    /// settle on one of them.
    fn conflict(
        &self,
        key: &GitKey,
        name: &str,
        version: &str,
        (old_name, old_version, old_commit): &(String, String, String),
        file: &Path,
    ) -> super::Error {
        let short = |commit: &str| commit[..12.min(commit.len())].to_owned();
        let old = GitKey {
            commit: old_commit.clone(),
            ..key.clone()
        };
        let asked = |key: &GitKey| {
            let requests = self.requests.get(&Source::Git(key.clone()));
            requests.map(Vec::as_slice).unwrap_or_default()
        };
        let mut message = format!(
            "conflicting versions for git package '{name}' ({}): {old_name} {old_version} ({}) vs {name} {version} ({})",
            git::repository(&key.url),
            short(old_commit),
            short(&key.commit),
        );
        for key in [&old, key] {
            for (id, how) in asked(key) {
                let user = &self.next.packages[*id];
                message.push_str(&format!(
                    "\n  {} {} asks for {} ({how})",
                    user.name,
                    user.version,
                    short(&key.commit)
                ));
            }
        }
        // A patch goes by the name, so it cannot join two names.
        if name == old_name {
            // The top level already said which one it wants, if it did.
            let wanted = match asked(&old).iter().any(|(id, _)| *id == 0) {
                true => &old,
                false => key,
            };
            let quoted = |text: &str| toml_edit::Value::from(text).to_string();
            let subdir = key.subdir.as_deref();
            let subdir = subdir.map(|s| format!(", subdir = {}", quoted(s)));
            message.push_str(&format!(
                "\nto use one of them everywhere, name it in the top-level shiki.toml:\n  [patch]\n  {name} = {{ git = {}, rev = {}{} }}",
                quoted(&wanted.url),
                quoted(&wanted.commit),
                subdir.unwrap_or_default()
            ));
        }
        error(file, message)
    }

    fn fetch(
        &self,
        id: usize,
        old_lock_id: Option<usize>,
        name: &str,
        version: &Version,
    ) -> Result<(Bundle, String)> {
        let cache = self.root.join(".shiki").join("cache");
        let expected = if let Some(lock) = self.pinned {
            let pin = lock
                .packages
                .get(id)
                .filter(|p| {
                    p.source == "registry"
                        && p.name == name
                        && p.version == version.to_string()
                        && p.sha256.len() == 64
                        && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .ok_or_else(|| error(&self.root.join("shiki.lock"), "invalid registry pin"))?;
            Some(pin.sha256.clone())
        } else if let Some(lock) = self.preserve_lock
            && let Some(old_id) = old_lock_id
        {
            lock.packages
                .get(old_id)
                .filter(|p| {
                    p.source == "registry"
                        && p.name == name
                        && p.version == version.to_string()
                        && p.sha256.len() == 64
                        && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .map(|p| p.sha256.clone())
        } else if self.options.is_read_only() {
            self.cached_registry_hashes
                .get(&(name.to_owned(), version.clone()))
                .cloned()
        } else {
            None
        };
        let cache_miss = || {
            if self.options.is_read_only() {
                error(
                    &self.root.join("shiki.lock"),
                    format!(
                        "registry dependency '{name}' {version} is not cached locally; run shiki check or shiki lock to fetch it (read-only analysis does not access the network or modify cache)"
                    ),
                )
            } else {
                error(&cache, format!("offline cache miss for {name} {version}"))
            }
        };
        if self.options.is_read_only() {
            for dir in [cache.parent().unwrap(), &cache] {
                match dir.symlink_metadata() {
                    Ok(meta) if meta.is_dir() => {}
                    Ok(_) => return Err(error(dir, "expected a directory (no symlinks)")),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(cache_miss());
                    }
                    Err(e) => return Err(error(dir, e)),
                }
            }
        } else if !self.read_only_cache {
            for dir in [cache.parent().unwrap(), &cache] {
                directory(dir, !self.options.no_writes())?;
            }
        }
        let cached = expected
            .as_ref()
            .map(|hash| cache.join(format!("{hash}.json")));
        let from_cache = cached
            .as_ref()
            .is_some_and(|p| p.exists() || p.is_symlink());
        let path = if from_cache {
            cached.unwrap()
        } else {
            if self.options.no_network() {
                return Err(cache_miss());
            }
            let registry = self.options.registry()?;
            directory(registry, false)?;
            let dir = registry.join(name);
            directory(&dir, false)?;
            dir.join(format!("{version}.json"))
        };
        let bytes = bundle::read(&path, self.remaining.min(LIMIT))?;
        let hash = digest(&bytes);
        if expected.as_deref().is_some_and(|e| e != hash) {
            return Err(error(&path, "SHA-256 mismatch"));
        }
        let bundle: Bundle = serde_json::from_slice(&bytes).map_err(|e| error(&path, e))?;
        let (doc, _) = bundle::registry_manifest(&bundle.manifest, &path)?;
        let pkg = &doc["package"];
        if pkg["name"].as_str() != Some(name)
            || pkg["version"].as_str() != Some(&version.to_string())
            || bundle.encode(&path)? != bytes
        {
            return Err(error(
                &path,
                "invalid registry identity or noncanonical bundle",
            ));
        }
        if !from_cache && !self.read_only_cache && !self.options.no_writes() {
            bundle::write(&cache.join(format!("{hash}.json")), &bytes, true)?;
        }
        Ok((bundle, hash))
    }

    fn fetch_git(
        &self,
        id: usize,
        old_lock_id: Option<usize>,
        key: &GitKey,
        tag: &Option<String>,
        file: &Path,
    ) -> Result<(Bundle, String)> {
        let expected = if let Some(lock) = self.pinned {
            let pin = lock
                .packages
                .get(id)
                .filter(|p| {
                    p.source == "git"
                        && key.pinned_by(p)
                        && p.sha256.len() == 64
                        && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .ok_or_else(|| error(&self.root.join("shiki.lock"), "invalid git pin"))?;
            Some(pin.sha256.as_str())
        } else if let Some(lock) = self.preserve_lock
            && let Some(old_id) = old_lock_id
        {
            lock.packages
                .get(old_id)
                .filter(|p| {
                    p.source == "git"
                        && key.pinned_by(p)
                        && p.sha256.len() == 64
                        && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .map(|p| p.sha256.as_str())
        } else {
            None
        };
        let resolved = git::GitResolved {
            url: key.url.clone(),
            commit: key.commit.clone(),
            tag: tag.clone(),
            subdir: key.subdir.clone(),
        };
        match git::fetch_bundle(
            &resolved,
            expected,
            self.root,
            self.options.no_network(),
            file,
        ) {
            Err(e)
                if self.options.is_read_only()
                    && e.message.starts_with("offline cache miss for git ") =>
            {
                Err(error(
                    &self.root.join("shiki.lock"),
                    format!(
                        "git dependency {} @ {} is not cached locally; run shiki check or shiki lock to fetch it (read-only analysis does not access the network)",
                        git::sanitize_terminal(&key.url),
                        &key.commit[..12.min(key.commit.len())]
                    ),
                ))
            }
            other => other,
        }
    }

    fn visit(
        &mut self,
        source: Source,
        git_tag: Option<String>,
        old_lock_id: Option<usize>,
        edit: Option<&DocumentMut>,
    ) -> Result<usize> {
        let dir = match &source {
            Source::Local(p) => p.clone(),
            Source::Registry(name, v) => self
                .root
                .join(".shiki/packages")
                .join(name)
                .join(v.to_string()),
            Source::Git(key) => {
                let mut base = self
                    .root
                    .join(".shiki/git")
                    .join(digest(key.url.as_bytes()))
                    .join(&key.commit);
                if let Some(sub) = &key.subdir {
                    base = base.join(sub);
                }
                base
            }
        };
        let file = dir.join(MANIFEST);
        let known = match (&source, self.pinned, old_lock_id) {
            // A lock from before #1163 can hold one repository twice, by two
            // spellings of its URL. Its own edges say which packages are one,
            // so it stays readable until the next `shiki lock` merges them.
            (Source::Git(key), Some(_), Some(id)) => self
                .next
                .packages
                .get(id)
                .map(|p| {
                    (p.source == "git" && key.pinned_by(p))
                        .then_some(id)
                        .ok_or_else(|| error(&self.root.join("shiki.lock"), "invalid git pin"))
                })
                .transpose()?,
            _ => self.ids.get(&source).copied(),
        };
        if let Some(id) = known {
            if self.active.contains(&id) {
                return Err(error(&file, "cyclic package dependency"));
            }
            if let Some(t) = git_tag {
                self.next.packages[id].add_tag(t);
            }
            return Ok(id);
        }
        if let Source::Git(key) = &source
            && self
                .active_git_repos
                .contains(&(git::repository(&key.url), key.subdir.clone()))
        {
            return Err(error(&file, "cyclic package dependency"));
        }
        let id = self.packages.len();
        if self.active.len() >= 64 || id >= 1024 {
            return Err(error(&file, "package graph limit exceeded"));
        }
        self.ids.insert(source.clone(), id);
        self.active.insert(id);
        let active_git_key = match &source {
            Source::Git(key) => {
                let k = (git::repository(&key.url), key.subdir.clone());
                self.active_git_repos.insert(k.clone());
                Some(k)
            }
            _ => None,
        };
        let (bundle, hash, kind) = match &source {
            Source::Registry(name, v) => {
                let (b, h) = self.fetch(id, old_lock_id, name, v)?;
                (b, h, "registry")
            }
            Source::Git(key) => {
                let (b, h) = match self.peeked.remove(key) {
                    Some(read) => read,
                    None => self.fetch_git(id, old_lock_id, key, &git_tag, &file)?,
                };
                (b, h, "git")
            }
            Source::Local(_) => {
                let manifest = if id == 0
                    && let Some(doc) = edit
                {
                    doc.to_string()
                } else {
                    String::from_utf8(bundle::read(&file, self.remaining.min(LIMIT))?)
                        .map_err(|e| error(&file, e))?
                };
                if manifest.len() > LIMIT {
                    return Err(error(&file, "manifest too large"));
                }
                if id != 0 && (self.updating || self.pinned.is_some()) {
                    let b = Bundle::local(&dir, manifest)?;
                    let h = digest(&b.encode(&file)?);
                    (b, h, "path")
                } else {
                    if id != 0 && !dir.join("src/lib.shiki").is_file() {
                        return Err(error(&file, "dependency needs src/lib.shiki"));
                    }
                    let h = if id == 0 {
                        let inherited = self.load_patches(&dir, &manifest, &file)?;
                        digest(format!("{manifest}{inherited}").as_bytes())
                    } else {
                        digest(manifest.as_bytes())
                    };
                    (
                        Bundle {
                            manifest,
                            sources: BTreeMap::new(),
                            statements: BTreeMap::new(),
                        },
                        h,
                        if id == 0 { "root" } else { "path" },
                    )
                }
            }
        };
        // Check local input before following any of its dependency edges.
        if let Some(lock) = self.pinned {
            let origin = |p: &Pin| match &source {
                Source::Git(key) => key.pinned_by(p),
                _ => p.git.is_none() && p.rev.is_none() && p.subdir.is_none(),
            };
            if lock
                .packages
                .get(id)
                .is_none_or(|p| p.sha256 != hash || p.source != kind || !origin(p))
            {
                return Err(error(
                    &file,
                    "manifest or dependency SHA-256 changed; run shiki lock",
                ));
            }
        }
        let sql = bundle.statements.values().flatten();
        let len = bundle.manifest.len()
            + bundle.sources.values().map(String::len).sum::<usize>()
            + sql.map(|(name, sql)| name.len() + sql.len()).sum::<usize>();
        self.remaining = self
            .remaining
            .checked_sub(len)
            .ok_or_else(|| error(&file, "package graph too large"))?;
        let doc = bundle
            .manifest
            .parse::<DocumentMut>()
            .map_err(|e| error(&file, e))?;
        let (deps, lint_config, warnings) = parse_manifest(&doc, &file)?;
        self.warnings.extend(warnings);
        if id == 0 {
            self.root_lint = lint_config;
        }
        let pkg = &doc["package"];
        let pkg_name = pkg["name"].as_str().unwrap().to_owned();
        let pkg_version = pkg["version"].as_str().unwrap().to_owned();
        if let Source::Git(key) = &source {
            // An existing lock is taken as it is, also one from before #1163
            // that pins two spellings of one repository to different commits.
            let repository = match self.pinned {
                Some(_) => key.url.clone(),
                None => git::repository(&key.url),
            };
            if let Some(old) = git::find_conflict(
                &mut self.git_tracks,
                &repository,
                key.subdir.as_deref(),
                &pkg_name,
                &pkg_version,
                &key.commit,
            ) {
                return Err(self.conflict(key, &pkg_name, &pkg_version, &old, &file));
            }
        }
        let snapshot = id != 0
            && (self.updating
                || self.pinned.is_some()
                || matches!(&source, Source::Registry(_, _) | Source::Git(_)));
        if snapshot {
            bundle.check_statements(&doc, &file)?;
        }
        let declared = if snapshot && !self.statements_only {
            bundle.declared(&file)?
        } else {
            Declared::default()
        };
        let perms = git::declared_permissions(&doc);
        let (pin_git, pin_rev, pin_tag, pin_subdir) = match &source {
            Source::Git(key) => {
                // An entry that is kept keeps its spelling of the URL, so that
                // another one in a manifest does not make the lock stale.
                let locked = match self.pinned {
                    Some(lock) => lock.packages.get(id),
                    None => self
                        .preserve_lock
                        .zip(old_lock_id)
                        .and_then(|(lock, id)| lock.packages.get(id)),
                };
                let url = locked
                    .filter(|p| key.pinned_by(p))
                    .and_then(|p| p.git.as_ref())
                    .unwrap_or(&key.url);
                (
                    Some(url.clone()),
                    Some(key.commit.clone()),
                    git_tag,
                    key.subdir.clone(),
                )
            }
            _ => (None, None, None, None),
        };
        self.next.packages.push(Pin {
            name: pkg_name,
            version: pkg_version,
            source: kind.to_owned(),
            sha256: hash,
            git: pin_git,
            rev: pin_rev,
            tag: pin_tag,
            tags: BTreeSet::new(),
            subdir: pin_subdir,
            license: pkg
                .get("license")
                .and_then(|x| x.as_str())
                .map(str::to_owned),
            effects: declared.effects.clone(),
            dependencies: BTreeMap::new(),
            statements: bundle
                .statements
                .iter()
                .map(|(driver, statements)| {
                    let digests = statements
                        .iter()
                        .map(|(name, sql)| (name.clone(), digest(sql.as_bytes())));
                    (driver.clone(), digests.collect())
                })
                .collect(),
            patched: None,
        });
        self.statements.push(bundle.statements);
        self.permissions.push(perms);
        self.declared.push(declared);
        self.old_lock_ids.push(old_lock_id);
        self.packages.push(Package {
            src: dir.join("src"),
            deps: BTreeMap::new(),
            snapshot: snapshot.then_some(bundle.sources),
            registry: kind == "registry" || kind == "git",
        });
        for (alias, dep) in deps {
            let edge = match dep {
                Dependency::Path(p) => match &source {
                    Source::Git(parent_git) => Edge::Commit(GitKey {
                        url: parent_git.url.clone(),
                        commit: parent_git.commit.clone(),
                        subdir: git::resolve_subdir_path(parent_git.subdir.as_deref(), &p, &file)?,
                    }),
                    Source::Registry(_, _) => {
                        return Err(error(
                            &file,
                            "registry packages cannot contain path dependencies",
                        ));
                    }
                    Source::Local(_) => Edge::Local(
                        dir.join(p)
                            .canonicalize()
                            .map_err(|e| error(&file, format!("dependency '{alias}': {e}")))?,
                    ),
                },
                Dependency::Registry(name, req) => {
                    if self.skip_external || self.skip_registry {
                        continue;
                    }
                    Edge::Registry(name, req)
                }
                Dependency::Git(spec) => {
                    if matches!(&source, Source::Registry(_, _)) {
                        return Err(error(
                            &file,
                            "registry packages cannot contain git dependencies",
                        ));
                    }
                    if let Source::Git(parent_git) = &source
                        && git::is_remote_url(&parent_git.url)
                        && git::is_local_or_loopback_url(&spec.url)
                    {
                        return Err(error(
                            &file,
                            format!(
                                "remote git package cannot depend on local or plain HTTP git URL '{}'",
                                spec.url
                            ),
                        ));
                    }
                    if self.skip_external {
                        continue;
                    }
                    Edge::Git(spec)
                }
            };
            let (target, patched) = if self.patches.is_empty() || self.skip_external {
                (self.choose_target(id, &alias, &edge, &file)?, None)
            } else if let Some((target, originals)) = self.locked_patch(id, &alias, &edge)? {
                (target, Some(originals))
            } else {
                let target = self.choose_target(id, &alias, &edge, &file)?;
                self.apply_patch(id, &edge, target, &file)?
            };
            if matches!(target.source, Source::Git(_)) {
                let requests = self.requests.entry(target.source.clone()).or_default();
                requests.push((id, edge.to_string()));
            }
            let child_id = self.visit(target.source, target.tag, target.old, edit)?;
            if let Some(originals) = patched {
                let pin = &mut self.next.packages[child_id];
                // `patch_target` compared the names, but by what the lock says.
                let Some(patch) = self.patches.get(&pin.name) else {
                    return Err(error(
                        &self.root.join("shiki.lock"),
                        "wrong package name for a [patch]; run shiki lock",
                    ));
                };
                let tag = patch.target.as_ref().and_then(|(t, _)| t.tag.clone());
                if let Some(tag) = tag {
                    pin.add_tag(tag);
                }
                pin.patched.get_or_insert_default();
                self.redirected.entry(child_id).or_default().push(originals);
            }
            self.packages[id].deps.insert(alias, child_id);
        }
        self.next.packages[id].dependencies = self.packages[id].deps.clone();
        self.active.remove(&id);
        if let Some(k) = active_git_key {
            self.active_git_repos.remove(&k);
        }
        if id == 0 {
            for (id, edges) in &self.redirected {
                self.next.packages[*id].patched = Some(accounted(edges));
            }
            self.check_unused_patches();
            self.expand_effects();
        }
        Ok(id)
    }

    /// Add the effects behind the effect groups of other packages (ADR 0398).
    /// Only a confirmed effect of its own adds nothing. Any other label that
    /// no package of the graph explains stays visible, so that its user never
    /// looks pure.
    fn expand_effects(&mut self) {
        for id in 0..self.packages.len() {
            let mut seen = HashSet::new();
            let effects = &mut self.next.packages[id].effects;
            effects.extend(
                self.declared[id]
                    .unresolved
                    .iter()
                    .map(|l| bundle::unexpanded(l)),
            );
            let mut stack: Vec<_> = self.declared[id]
                .foreign
                .iter()
                .map(|l| (id, l.clone()))
                .collect();
            while let Some((from, label)) = stack.pop() {
                if !seen.insert((from, label.clone())) {
                    continue;
                }
                let (module, name) = label.split_once("::").unwrap_or((&label, ""));
                if module.starts_with("std.") {
                    if !bundle::standard_effect(module, name) {
                        effects.insert(bundle::unexpanded(&label));
                    }
                    continue;
                }
                let (alias, rest) = module.split_once('.').unwrap_or((module, "lib"));
                let key = (rest.to_owned(), name.to_owned());
                // Without a snapshot, `declared` knows neither kind.
                let home = self.packages[from].deps.get(alias).copied();
                let known = home.map(|home| (home, &self.declared[home]));
                match known {
                    Some((_, d)) if d.ordinary.contains(&key) => {}
                    Some((home, d)) if d.groups.contains_key(&key) => {
                        let group = &d.groups[&key];
                        effects.extend(group.effects.iter().cloned());
                        effects.extend(group.unresolved.iter().map(|l| bundle::unexpanded(l)));
                        stack.extend(group.foreign.iter().map(|l| (home, l.clone())));
                    }
                    _ => {
                        effects.insert(bundle::unexpanded(&label));
                    }
                }
            }
        }
    }
}

/// The SQL statements of the direct dependencies of an application, as its
/// `shiki.lock` pins them (ADR 0474).
#[allow(dead_code)]
pub struct Libraries {
    root: PathBuf,
    aliases: BTreeMap<String, usize>,
    packages: Vec<(String, BTreeMap<String, Statements>)>,
}

#[allow(dead_code)]
impl Libraries {
    /// Verify every package of `root` against its lock, without the network
    /// and without writing anything.
    pub fn open(root: &Path) -> Result<Self> {
        let lock_path = root.join("shiki.lock");
        if !lock_path.exists() && !lock_path.is_symlink() {
            return Err(error(
                &lock_path,
                "statements_from takes SQL only from locked packages, and this file does not exist yet; run shiki lock",
            ));
        }
        let options = Options {
            locked: true,
            offline: true,
            json: true,
            ..Options::default()
        };
        let lock = Lock::read(&lock_path)?;
        let mut graph = Graph::new(root, &options, Some(&lock), false);
        graph.statements_only = true;
        graph.visit(Source::Local(root.to_owned()), None, Some(0), None)?;
        // The hashes of the packages agree. So must the digests of the SQL,
        // which are what a review of the lock sees.
        let sql = |lock: &Lock| -> Vec<_> {
            let pins = lock.packages.iter();
            pins.map(|pin| (pin.name.clone(), pin.statements.clone()))
                .collect()
        };
        if sql(&lock) != sql(&graph.next) {
            return Err(error(
                &lock_path,
                "SQL statements of a dependency changed; run shiki lock",
            ));
        }
        let names = graph.next.packages.into_iter().map(|pin| pin.name);
        Ok(Self {
            root: root.to_owned(),
            aliases: std::mem::take(&mut graph.packages[0].deps),
            packages: names.zip(graph.statements).collect(),
        })
    }

    /// The statements for `driver` of the dependency that `[dependencies]`
    /// calls `alias`. The application itself names every library whose SQL
    /// it approves, so a dependency of a dependency is not enough.
    pub fn statements(
        &self,
        alias: &str,
        driver: &str,
    ) -> std::result::Result<&Statements, String> {
        let Some(&id) = self.aliases.get(alias) else {
            let hint =
                shiki_syntax::suggest::did_you_mean(alias, self.aliases.keys().map(String::as_str));
            return Err(format!(
                "library '{alias}' of statements_from is not in [dependencies] of {}{hint}",
                self.root.join(MANIFEST).display()
            ));
        };
        let (name, statements) = &self.packages[id];
        statements.get(driver).ok_or_else(|| {
            format!("library '{alias}' (package {name}) has no {driver} statements: its shiki.toml has no {driver} in [statements]")
        })
    }
}

pub(super) struct AddGitOutcome {
    pub name: String,
    pub version: String,
    pub url: String,
    pub commit: String,
    pub tag: Option<String>,
    pub subdir: Option<String>,
    pub patched: bool,
    pub sha256: String,
    pub effects: Effects,
    pub permissions: Vec<String>,
    pub transitive_effects: Vec<(String, String, Effects)>,
    pub transitive_permissions: Vec<(String, String, Vec<String>)>,
    pub warnings: Vec<ManifestWarning>,
    lock: Option<Lock>,
}

impl AddGitOutcome {
    pub(super) fn commit_lock(&self, root: &Path) -> Result<bool> {
        let Some(lock) = &self.lock else {
            return Ok(false);
        };
        lock.write(&root.join("shiki.lock"))?;
        Ok(true)
    }
}

struct TransitiveSummary {
    effects: Vec<(String, String, Effects)>,
    permissions: Vec<(String, String, Vec<String>)>,
}

fn collect_transitive_summary(graph: &Graph<'_>, start_id: usize) -> TransitiveSummary {
    let mut visited = HashSet::new();
    visited.insert(start_id);
    let mut stack: Vec<usize> = graph.packages[start_id].deps.values().copied().collect();
    let mut t_effects = Vec::new();
    let mut t_perms = Vec::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        let pin = &graph.next.packages[id];
        if !pin.effects.is_empty() {
            t_effects.push((pin.name.clone(), pin.version.clone(), pin.effects.clone()));
        }
        if !graph.permissions[id].is_empty() {
            t_perms.push((
                pin.name.clone(),
                pin.version.clone(),
                graph.permissions[id].clone(),
            ));
        }
        stack.extend(graph.packages[id].deps.values().copied());
    }
    t_effects.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    t_perms.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    TransitiveSummary {
        effects: t_effects,
        permissions: t_perms,
    }
}

pub(super) fn prepare_add_git(
    root: &Path,
    doc: &DocumentMut,
    alias: &str,
    options: &Options,
) -> Result<AddGitOutcome> {
    let lock_path = root.join("shiki.lock");
    let previous =
        if lock_path.try_exists().map_err(|e| error(&lock_path, e))? || lock_path.is_symlink() {
            Some(Lock::read(&lock_path)?)
        } else {
            None
        };

    let root_old_id = previous.as_ref().map(|_| 0usize);
    let mut full = Graph::new(root, options, None, true);
    full.preserve_lock = previous.as_ref();
    let (graph, can_lock) =
        match full.visit(Source::Local(root.into()), None, root_old_id, Some(doc)) {
            Ok(_) => (full, true),
            Err(e) if e.message.contains("specify --registry DIR") => {
                // Project has an unpinned registry dependency and no --registry was given;
                // still validate all local + git dependencies and print the effects summary.
                let mut partial = Graph::new(root, options, None, true);
                partial.preserve_lock = previous.as_ref();
                partial.skip_registry = true;
                partial.visit(Source::Local(root.into()), None, root_old_id, Some(doc))?;
                (partial, false)
            }
            Err(e) => return Err(e),
        };

    if can_lock && let Some(old) = &previous {
        old.check_update(&graph.next, &lock_path, options.json)?;
    }

    let added_id = *graph.packages[0]
        .deps
        .get(alias)
        .ok_or_else(|| error(&root.join(MANIFEST), "added git dependency missing"))?;
    let pin = &graph.next.packages[added_id];
    let transitive = collect_transitive_summary(&graph, added_id);

    Ok(AddGitOutcome {
        name: pin.name.clone(),
        version: pin.version.clone(),
        url: pin.git.clone().unwrap_or_default(),
        commit: pin.rev.clone().unwrap_or_default(),
        tag: pin.tag.clone(),
        subdir: pin.subdir.clone(),
        patched: pin.patched.is_some(),
        sha256: pin.sha256.clone(),
        effects: pin.effects.clone(),
        permissions: graph.permissions[added_id].clone(),
        transitive_effects: transitive.effects,
        transitive_permissions: transitive.permissions,
        warnings: dedup_warnings(graph.warnings),
        lock: can_lock.then_some(graph.next),
    })
}

pub(super) fn validate_edit(root: &Path, doc: &DocumentMut) -> Result<Vec<ManifestWarning>> {
    let options = Options::default();
    let mut graph = Graph::new(root, &options, None, false);
    graph.skip_external = true;
    graph.visit(Source::Local(root.into()), None, None, Some(doc))?;
    Ok(dedup_warnings(graph.warnings))
}

/// A lock re-resolved for an edited manifest or changed path dependencies.
/// Pins of registry and Git dependencies that still match are kept, so no
/// unrelated dependency moves.
pub(super) struct Relock {
    previous: Lock,
    next: Lock,
    packages: Vec<Package>,
    root_lint: LintConfig,
    warnings: Vec<ManifestWarning>,
}

impl Relock {
    /// Resolve `doc` (or the manifest on disk) against the existing lock.
    /// `Ok(None)` when there is no lock, or when an unpinned registry
    /// dependency needs a registry that was not given.
    pub(super) fn prepare(
        root: &Path,
        doc: Option<&DocumentMut>,
        options: &Options,
    ) -> Result<Option<Self>> {
        let path = root.join("shiki.lock");
        if !path.try_exists().map_err(|e| error(&path, e))? && !path.is_symlink() {
            return Ok(None);
        }
        let previous = Lock::read(&path)?;
        let mut graph = Graph::new(root, options, None, true);
        graph.preserve_lock = Some(&previous);
        match graph.visit(Source::Local(root.into()), None, Some(0), doc) {
            Ok(_) => {}
            Err(e) if !options.is_read_only() && e.message.contains("specify --registry DIR") => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
        if !options.is_read_only() {
            previous.check_update(&graph.next, &path, options.json)?;
        }
        let next = graph.next;
        let packages = graph.packages;
        let root_lint = graph.root_lint;
        let warnings = dedup_warnings(graph.warnings);
        Ok(Some(Self {
            previous,
            next,
            packages,
            root_lint,
            warnings,
        }))
    }

    /// A package whose SQL differs from the existing lock. A policy may
    /// approve it by the name of the library, so nobody but `shiki lock`
    /// accepts it (ADR 0474). Only for a lock with the same packages.
    fn changed_sql(&self) -> Option<&Pin> {
        let mut pins = self.previous.packages.iter().zip(&self.next.packages);
        pins.find_map(|(old, new)| (old.statements != new.statements).then_some(new))
    }

    /// Whether only path dependencies differ from the existing lock.
    fn paths_only(&self) -> bool {
        self.previous.packages.len() == self.next.packages.len()
            && self
                .previous
                .packages
                .iter()
                .zip(&self.next.packages)
                .all(|(old, new)| {
                    old == new
                        || old.source == "path"
                            && new.source == "path"
                            && old.name == new.name
                            && old.patched == new.patched
                })
    }

    pub(super) fn write(&self, root: &Path) -> Result<()> {
        self.next.write(&root.join("shiki.lock"))
    }
}

/// `shiki add ALIAS --version REQ`: the registry must offer a matching version.
/// Returns any self-declared `[capabilities]` / `[permissions]` and manifest
/// warnings from the matching registry bundle.
pub(super) fn check_registry(
    root: &Path,
    alias: &str,
    req: &str,
    options: &Options,
) -> Result<(Vec<String>, Vec<ManifestWarning>)> {
    let req = VersionReq::parse(req).map_err(|e| error(&root.join(MANIFEST), e))?;
    let registry = options.registry()?;
    if !registry.join(alias).is_dir() {
        return Err(error(
            registry,
            format!("registry has no package '{alias}'"),
        ));
    }
    let mut graph = Graph::new(root, options, None, true);
    let (ver, _) = graph.choose(0, alias, alias, &req)?;
    let path = registry.join(alias).join(format!("{ver}.json"));
    let bytes = bundle::read(&path, LIMIT)?;
    let bundle: Bundle = serde_json::from_slice(&bytes).map_err(|e| error(&path, e))?;
    let (doc, warnings) = bundle::registry_manifest(&bundle.manifest, &path)?;
    let perms = git::declared_permissions(&doc);
    Ok((perms, dedup_warnings(warnings)))
}

#[derive(Debug, Clone)]
pub(super) struct ExternalPin {
    pub name: String,
    pub version: String,
    pub source: String,
    pub sha256: String,
    pub git: Option<String>,
    pub rev: Option<String>,
    pub subdir: Option<String>,
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn pin_to_external(p: Pin) -> Option<ExternalPin> {
    if !matches!(p.source.as_str(), "registry" | "git") {
        return None;
    }
    if p.name.is_empty() || Version::parse(&p.version).is_err() || !is_valid_sha256(&p.sha256) {
        return None;
    }
    if p.source == "git" {
        if p.git.as_deref().is_none_or(str::is_empty) {
            return None;
        }
        if !p.rev.as_deref().is_some_and(git::is_full_sha) {
            return None;
        }
    }
    Some(ExternalPin {
        name: p.name,
        version: p.version,
        source: p.source,
        sha256: p.sha256,
        git: p.git,
        rev: p.rev,
        subdir: p.subdir,
    })
}

/// Resolve external (`registry` / `git`) pins for a workspace member without
/// creating or mutating `shiki.lock`.
///
/// - When `shiki.lock` exists, reads and validates its schema-1 pins directly.
/// - When `shiki.lock` does not exist and `--locked` is not set, performs
///   in-memory non-persisting graph resolution (honoring `--offline` and
///   `--registry`) so unlocked and mixed locked/unlocked workspaces still
///   report version drift accurately.
pub(super) fn resolve_external_pins(
    member_dir: &Path,
    options: &Options,
) -> Option<Vec<ExternalPin>> {
    let lock_path = member_dir.join("shiki.lock");
    if lock_path.try_exists().ok().unwrap_or(false) || lock_path.is_symlink() {
        let lock = Lock::read(&lock_path).ok()?;
        let mut pins = Vec::new();
        for p in lock.packages.into_iter().skip(1) {
            if matches!(p.source.as_str(), "registry" | "git") {
                pins.push(pin_to_external(p)?);
            }
        }
        return Some(pins);
    }
    if options.locked {
        return None;
    }
    let mut full = Graph::new(member_dir, options, None, true);
    full.read_only_cache = true;
    let packages = match full.visit(Source::Local(member_dir.to_owned()), None, None, None) {
        Ok(_) => full.next.packages,
        Err(e) if e.message.contains("specify --registry DIR") => {
            let mut partial = Graph::new(member_dir, options, None, true);
            partial.read_only_cache = true;
            partial.skip_registry = true;
            partial
                .visit(Source::Local(member_dir.to_owned()), None, None, None)
                .ok()?;
            partial.next.packages
        }
        Err(_) => return None,
    };
    let mut pins = Vec::new();
    for p in packages.into_iter().skip(1) {
        if matches!(p.source.as_str(), "registry" | "git") {
            pins.push(pin_to_external(p)?);
        }
    }
    Some(pins)
}

pub fn open(dir: Option<&Path>) -> Result<Project> {
    resolve(dir, &Options::default(), "check")
}

/// Open a package strictly for read-only editor/LSP analysis:
/// never writes or creates `shiki.lock`, never mutates caches, and never
/// accesses the network.
pub fn open_readonly(dir: Option<&Path>) -> Result<Project> {
    resolve(dir, &Options::read_only_analysis(), "check")
}

pub fn resolve(dir: Option<&Path>, options: &Options, cmd: &str) -> Result<Project> {
    let root = root(dir)?;
    resolve_with_entry(&root, None, options, cmd)
}

pub fn resolve_file(dir: &Path, entry: &Path, options: &Options, cmd: &str) -> Result<Project> {
    resolve_with_entry(dir, Some(entry), options, cmd)
}

fn resolve_entry(src: &Path, entry_override: Option<&Path>) -> Result<PathBuf> {
    match entry_override {
        Some(path) => Ok(path.to_owned()),
        None => {
            let entry = if src.join("main.shiki").is_file() {
                src.join("main.shiki")
            } else {
                src.join("lib.shiki")
            };
            if !entry.is_file() {
                return Err(error(src, "expected src/main.shiki or src/lib.shiki"));
            }
            Ok(entry)
        }
    }
}

fn resolve_with_entry(
    root: &Path,
    entry_override: Option<&Path>,
    options: &Options,
    cmd: &str,
) -> Result<Project> {
    match resolve_root(root, entry_override, options, cmd) {
        // Without --locked or --offline, a lock that is stale only because
        // the sources of a path dependency changed is refreshed in place
        // (or resolved strictly in memory without touching shiki.lock in
        // read-only analysis mode).
        Err(e)
            if cmd != "lock"
                && !options.locked
                && !options.offline
                && e.message.contains("changed; run shiki lock") =>
        {
            match Relock::prepare(root, None, options) {
                Ok(Some(relock)) if relock.paths_only() => {
                    if options.is_read_only() {
                        let entry = resolve_entry(&relock.packages[0].src, entry_override)?;
                        Ok(Project {
                            entry,
                            packages: relock.packages,
                            source: None,
                            loose: false,
                            extra: vec![],
                            generated: Default::default(),
                            lint: relock.root_lint,
                            warnings: relock.warnings,
                        })
                    } else if let Some(pin) = relock.changed_sql() {
                        Err(error(
                            &root.join("shiki.lock"),
                            format!(
                                "the SQL statements of the path dependency {} changed; review them and run shiki lock",
                                pin.name
                            ),
                        ))
                    } else {
                        relock.write(root)?;
                        if !options.json {
                            eprintln!(
                                "note: refreshed {} for changed path dependencies",
                                root.join("shiki.lock").display()
                            );
                        }
                        resolve_root(root, entry_override, options, cmd)
                    }
                }
                Err(relock_err) if relock_err.mandatory => Err(relock_err),
                Err(relock_err) if options.is_read_only() => {
                    check_root_manifest_mandatory(root)?;
                    Err(relock_err)
                }
                _ => {
                    check_root_manifest_mandatory(root)?;
                    Err(e)
                }
            }
        }
        Err(e) if !e.mandatory => {
            check_root_manifest_mandatory(root)?;
            Err(e)
        }
        result => result,
    }
}

fn resolve_root(
    root: &Path,
    entry_override: Option<&Path>,
    options: &Options,
    cmd: &str,
) -> Result<Project> {
    let root = root.to_owned();
    let path = root.join("shiki.lock");
    let updating = cmd == "lock";
    if updating && options.is_read_only() {
        return Err(error(
            &path,
            "cannot update shiki.lock in read-only analysis mode",
        ));
    }
    let previous = if path.try_exists().map_err(|e| error(&path, e))?
        || path.is_symlink()
        || options.offline
        || options.locked
        || cmd == "sbom"
    {
        if !path.exists() && !path.is_symlink() {
            let why = if options.locked {
                "--locked"
            } else if options.offline {
                "--offline"
            } else {
                "shiki sbom"
            };
            return Err(error(
                &path,
                format!("{why} needs shiki.lock, which does not exist yet; run shiki lock first"),
            ));
        }
        Some(Lock::read(&path)?)
    } else {
        None
    };
    let pinned = previous.as_ref().filter(|_| !updating);
    let mut graph = Graph::new(&root, options, pinned, updating);
    graph.visit(Source::Local(root.clone()), None, pinned.map(|_| 0), None)?;
    if pinned.is_some_and(|p| *p != graph.next) {
        return Err(error(
            &path,
            "manifest or dependency changed; run shiki lock",
        ));
    }
    let entry = resolve_entry(&graph.packages[0].src, entry_override)?;
    if updating {
        if let Some(old) = &previous {
            old.check_update(&graph.next, &path, options.json)?;
        }
        graph.next.write(&path)?;
        println!("{}", path.display());
    } else if cmd == "sbom" {
        println!("{}", graph.next.sbom(entry.ends_with("lib.shiki")));
    }
    Ok(Project {
        entry,
        packages: graph.packages,
        source: None,
        loose: false,
        extra: vec![],
        generated: Default::default(),
        lint: graph.root_lint,
        warnings: dedup_warnings(graph.warnings),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn write_pkg(root: &Path, name: &str, deps: &str, is_lib: bool, body: &str) {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("shiki.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n{deps}"
            ),
        )
        .unwrap();
        let entry = if is_lib {
            "src/lib.shiki"
        } else {
            "src/main.shiki"
        };
        fs::write(root.join(entry), body).unwrap();
    }

    #[test]
    fn each_edge_accounts_for_one_replaced_package() {
        let original = |n: u64| Original {
            source: "registry".to_owned(),
            version: Version::new(1, 0, n).to_string(),
            git: None,
            rev: None,
            tag: None,
            subdir: None,
        };
        let set = |all: &[u64]| -> BTreeSet<_> { all.iter().map(|n| original(*n)).collect() };
        for (edges, expected) in [
            (&[][..], &[][..]),
            // An edge that asked for what the patch chose.
            (&[&[][..]], &[]),
            (&[&[1], &[1]], &[1]),
            (&[&[1, 2], &[2]], &[1, 2]),
            (&[&[2], &[1, 2]], &[1, 2]),
            (&[&[1, 2], &[1, 2]], &[1, 2]),
            // The first two have to move for the last one.
            (&[&[1, 2], &[2, 3], &[1]], &[1, 2, 3]),
            (&[&[1, 2], &[1, 2], &[1, 2, 3]], &[1, 2, 3]),
            (&[&[1], &[1, 2], &[]], &[1, 2]),
        ] {
            let edges: Vec<_> = edges.iter().map(|edge| set(edge)).collect();
            assert_eq!(accounted(&edges), set(expected), "{edges:?}");
        }
        // More entries than edges, or one that no spare edge can stand for.
        for (edges, size) in [
            (&[&[1, 2][..]][..], 1),
            (&[&[1, 2, 3], &[1, 2, 3]], 2),
            (&[&[1, 2], &[3], &[3]], 2),
        ] {
            let edges: Vec<_> = edges.iter().map(|edge| set(edge)).collect();
            assert_eq!(accounted(&edges).len(), size, "{edges:?}");
        }
    }

    fn set_old_mtime(path: &Path) -> SystemTime {
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::metadata(path).unwrap().modified().unwrap()
    }

    #[test]
    fn open_readonly_works_without_lockfile_and_creates_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("lib"),
            "lib",
            "",
            true,
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        write_pkg(
            &root.join("app"),
            "app",
            "lib = { path = \"../lib\" }\n",
            false,
            "import lib\nfn main() { let _ = lib.double(2) }\n",
        );

        let app = root.join("app");
        let project = open_readonly(Some(&app)).unwrap();
        assert_eq!(project.packages.len(), 2);
        assert!(!app.join("shiki.lock").exists());
        assert!(!app.join(".shiki").exists());
    }

    #[test]
    fn open_readonly_never_rewrites_stale_lockfile() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("lib"),
            "lib",
            "",
            true,
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        write_pkg(
            &root.join("app"),
            "app",
            "lib = { path = \"../lib\" }\n",
            false,
            "import lib\nfn main() { let _ = lib.double(2) }\n",
        );

        let app = root.join("app");
        resolve(Some(&app), &Options::default(), "lock").unwrap();
        let lock_path = app.join("shiki.lock");
        let original_bytes = fs::read(&lock_path).unwrap();

        // Make the lock stale by editing the path dependency.
        fs::write(
            root.join("lib/src/lib.shiki"),
            "pub fn double(n: Int) -> Int { n * 2 }\npub fn triple(n: Int) -> Int { n * 3 }\n",
        )
        .unwrap();
        let old_mtime = set_old_mtime(&lock_path);

        // Read-only mode resolves the updated path dependency in memory without touching shiki.lock.
        let project = open_readonly(Some(&app)).unwrap();
        assert_eq!(project.packages.len(), 2);
        assert!(
            project.packages[1]
                .snapshot
                .as_ref()
                .unwrap()
                .get("lib.shiki")
                .unwrap()
                .contains("triple")
        );
        assert_eq!(fs::read(&lock_path).unwrap(), original_bytes);
        assert_eq!(
            fs::metadata(&lock_path).unwrap().modified().unwrap(),
            old_mtime
        );

        // Editing root shiki.toml makes the lock stale beyond path deps: read-only mode
        // returns an error and still leaves shiki.lock untouched.
        let mut manifest = fs::read_to_string(app.join("shiki.toml")).unwrap();
        manifest.push_str("# stale root\n");
        fs::write(app.join("shiki.toml"), manifest).unwrap();

        let err = open_readonly(Some(&app)).err().unwrap();
        assert!(err.message.contains("run shiki lock"), "{}", err.message);
        assert_eq!(fs::read(&lock_path).unwrap(), original_bytes);
        assert_eq!(
            fs::metadata(&lock_path).unwrap().modified().unwrap(),
            old_mtime
        );

        // Explicit `lock` command is also refused in read-only mode.
        let lock_err = resolve(Some(&app), &Options::read_only_analysis(), "lock")
            .err()
            .unwrap();
        assert!(
            lock_err.message.contains("read-only analysis mode"),
            "{}",
            lock_err.message
        );
        assert_eq!(fs::read(&lock_path).unwrap(), original_bytes);
        assert_eq!(
            fs::metadata(&lock_path).unwrap().modified().unwrap(),
            old_mtime
        );
    }

    #[test]
    fn open_readonly_rejects_uncached_registry_without_creating_cache_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("math"),
            "math",
            "",
            true,
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        let store = root.join("store");
        bundle::publish(&root.join("math"), &store).unwrap();

        write_pkg(
            &root.join("app"),
            "app",
            "math = \"0.1\"\n",
            false,
            "import math\nfn main() { let _ = math.double(2) }\n",
        );
        let app = root.join("app");
        let lock_opts = Options {
            registry: Some(store.clone()),
            ..Default::default()
        };
        resolve(Some(&app), &lock_opts, "lock").unwrap();

        // Remove workspace cache so the pinned registry dep is uncached.
        fs::remove_dir_all(app.join(".shiki")).unwrap();
        let lock_path = app.join("shiki.lock");
        let original_bytes = fs::read(&lock_path).unwrap();
        let old_mtime = set_old_mtime(&lock_path);

        let ro_with_registry = Options {
            registry: Some(store),
            mode: OpenMode::ReadOnlyAnalysis,
            ..Default::default()
        };
        let err = resolve(Some(&app), &ro_with_registry, "check")
            .err()
            .unwrap();
        assert!(
            err.message.contains("not cached locally"),
            "{}",
            err.message
        );
        assert!(!app.join(".shiki").exists());
        assert_eq!(fs::read(&lock_path).unwrap(), original_bytes);
        assert_eq!(
            fs::metadata(&lock_path).unwrap().modified().unwrap(),
            old_mtime
        );
    }

    #[test]
    fn open_readonly_resolves_cached_registry_without_lockfile() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("math"),
            "math",
            "",
            true,
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        let store = root.join("store");
        bundle::publish(&root.join("math"), &store).unwrap();

        write_pkg(
            &root.join("app"),
            "app",
            "math = \"^0.1\"\n",
            false,
            "import math\nfn main() { let _ = math.double(2) }\n",
        );
        let app = root.join("app");
        let lock_opts = Options {
            registry: Some(store),
            ..Default::default()
        };
        resolve(Some(&app), &lock_opts, "lock").unwrap();

        // Remove shiki.lock while keeping .shiki/cache populated.
        fs::remove_file(app.join("shiki.lock")).unwrap();
        let project = open_readonly(Some(&app)).unwrap();
        assert_eq!(project.packages.len(), 2);
        assert!(
            project.packages[1]
                .snapshot
                .as_ref()
                .and_then(|s| s.get("lib.shiki"))
                .is_some_and(|src| src.contains("double"))
        );
        assert!(!app.join("shiki.lock").exists());
    }

    #[test]
    fn open_readonly_propagates_uncached_dep_error_when_path_dep_also_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("a_lib"),
            "a_lib",
            "",
            true,
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        write_pkg(
            &root.join("z_reg"),
            "z_reg",
            "",
            true,
            "pub fn triple(n: Int) -> Int { n * 3 }\n",
        );
        let store = root.join("store");
        bundle::publish(&root.join("z_reg"), &store).unwrap();

        write_pkg(
            &root.join("app"),
            "app",
            "a_lib = { path = \"../a_lib\" }\nz_reg = \"^0.1\"\n",
            false,
            "import a_lib\nimport z_reg\nfn main() { let _ = a_lib.double(1) + z_reg.triple(1) }\n",
        );
        let app = root.join("app");
        let lock_opts = Options {
            registry: Some(store),
            ..Default::default()
        };
        resolve(Some(&app), &lock_opts, "lock").unwrap();

        // Edit a_lib (alphabetically first) AND evict z_reg from .shiki/cache.
        fs::write(
            root.join("a_lib/src/lib.shiki"),
            "pub fn double(n: Int) -> Int { n * 2 }\npub fn quad(n: Int) -> Int { n * 4 }\n",
        )
        .unwrap();
        fs::remove_dir_all(app.join(".shiki")).unwrap();
        let lock_path = app.join("shiki.lock");
        let original_bytes = fs::read(&lock_path).unwrap();
        let old_mtime = set_old_mtime(&lock_path);

        let err = open_readonly(Some(&app)).err().unwrap();
        assert!(
            err.message.contains("not cached locally"),
            "expected specific uncached dep error, got: {}",
            err.message
        );
        assert!(!app.join(".shiki").exists());
        assert_eq!(fs::read(&lock_path).unwrap(), original_bytes);
        assert_eq!(
            fs::metadata(&lock_path).unwrap().modified().unwrap(),
            old_mtime
        );
    }

    fn write_cached_bundle(
        cache_dir: &Path,
        staging_root: &Path,
        name: &str,
        version: &str,
        shiki_req: Option<&str>,
        body: &str,
    ) -> PathBuf {
        let pkg_dir = staging_root.join(format!("{name}-{version}"));
        fs::create_dir_all(pkg_dir.join("src")).unwrap();
        let shiki_line = shiki_req
            .map(|req| format!("shiki = \"{req}\"\n"))
            .unwrap_or_default();
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2026\"\n{shiki_line}"
        );
        fs::write(pkg_dir.join(MANIFEST), &manifest).unwrap();
        fs::write(pkg_dir.join("src/lib.shiki"), body).unwrap();
        let bundle = Bundle::local(&pkg_dir, manifest).unwrap();
        let bytes = bundle.encode(&pkg_dir.join(MANIFEST)).unwrap();
        let hash = digest(&bytes);
        fs::create_dir_all(cache_dir).unwrap();
        let dest = cache_dir.join(format!("{hash}.json"));
        fs::write(&dest, bytes).unwrap();
        dest
    }

    #[test]
    fn open_readonly_surfaces_mandatory_shiki_version_error_for_single_cached_dep_without_lockfile()
    {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("app"),
            "app",
            "math = \"^1.0\"\n",
            false,
            "import math\nfn main() { let _ = math.double(2) }\n",
        );
        let app = root.join("app");
        let cache = app.join(".shiki/cache");
        write_cached_bundle(
            &cache,
            &root.join("stage"),
            "math",
            "1.0.0",
            Some(">=99.0"),
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );

        let err = open_readonly(Some(&app)).err().unwrap();
        assert!(
            err.mandatory,
            "expected mandatory error, got: {}",
            err.message
        );
        assert!(
            err.message.contains("requires Shiki >=99.0"),
            "expected mandatory toolchain requirement error, got: {}",
            err.message
        );
        assert!(
            !err.message.contains("not cached locally"),
            "must not mask mandatory manifest error as cache miss: {}",
            err.message
        );
        assert!(!app.join("shiki.lock").exists());
    }

    #[test]
    fn open_readonly_surfaces_mandatory_shiki_version_error_for_highest_matching_cached_dep() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_pkg(
            &root.join("app"),
            "app",
            "math = \"^1.0\"\n",
            false,
            "import math\nfn main() { let _ = math.double(2) }\n",
        );
        let app = root.join("app");
        let cache = app.join(".shiki/cache");
        let stage = root.join("stage");

        // Older compatible matching version (1.0.0)
        write_cached_bundle(
            &cache,
            &stage,
            "math",
            "1.0.0",
            None,
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        // Newer matching incompatible version (1.2.0 requiring Shiki >=99.0)
        let newer_path = write_cached_bundle(
            &cache,
            &stage,
            "math",
            "1.2.0",
            Some(">=99.0"),
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        // Unrelated package & non-matching major version (both incompatible) + corrupt cache file
        write_cached_bundle(
            &cache,
            &stage,
            "other",
            "2.0.0",
            Some(">=99.0"),
            "pub fn nope() -> Int { 1 }\n",
        );
        write_cached_bundle(
            &cache,
            &stage,
            "math",
            "2.0.0",
            Some(">=99.0"),
            "pub fn double(n: Int) -> Int { n * 2 }\n",
        );
        fs::write(cache.join(format!("{}.json", "a".repeat(64))), b"not json").unwrap();

        // Must surface the mandatory toolchain error for highest matching candidate 1.2.0
        // instead of silently falling back to 1.0.0.
        let err = open_readonly(Some(&app)).err().unwrap();
        assert!(
            err.mandatory,
            "expected mandatory error, got: {}",
            err.message
        );
        assert!(
            err.message.contains("requires Shiki >=99.0"),
            "expected mandatory toolchain requirement error for 1.2.0, got: {}",
            err.message
        );
        assert!(!app.join("shiki.lock").exists());

        // Removing the incompatible 1.2.0 bundle leaves only compatible 1.0.0 matching `^1.0`;
        // unrelated/non-matching incompatible entries and corrupt cache files are skipped cleanly.
        fs::remove_file(newer_path).unwrap();
        let project = open_readonly(Some(&app)).unwrap();
        assert_eq!(project.packages.len(), 2);
        assert!(!app.join("shiki.lock").exists());
    }
}
