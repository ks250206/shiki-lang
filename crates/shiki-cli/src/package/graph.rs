use super::{
    Dependency, LintConfig, MANIFEST, ManifestWarning, Project, Result,
    bundle::{self, Bundle, LIMIT, digest, directory},
    check_root_manifest_mandatory, dedup_warnings, error,
    git::{self, GitSelector, TrackMap},
    parse_manifest, root,
};
use crate::Package;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shiki_syntax::Effects;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use toml_edit::DocumentMut;

pub const LOCK_SCHEMA: u32 = 1;

#[derive(Default)]
pub struct Options {
    pub registry: Option<PathBuf>,
    pub locked: bool,
    pub offline: bool,
    pub json: bool,
}
impl Options {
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
}

impl Pin {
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

    fn check_update(&self, next: &Self, path: &Path) -> Result<()> {
        for pin in next.packages.iter().skip(1) {
            let mut added = pin.effects.clone();
            if pin.source == "git" {
                // Match prior Git pins by repository identity `(git, subdir)` regardless of
                // `[package].name` so renaming a package cannot bypass immutable-tag checks.
                for old in self
                    .packages
                    .iter()
                    .skip(1)
                    .filter(|p| p.source == "git" && p.git == pin.git && p.subdir == pin.subdir)
                {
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
                }
            }
            if !added.is_empty() {
                eprintln!(
                    "warning: {} {} declares additional effects: {added:?}",
                    pin.name, pin.version
                );
            }
        }
        Ok(())
    }
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct GitKey {
    url: String,
    commit: String,
    subdir: Option<String>,
}

#[derive(Hash, PartialEq, Eq, Clone)]
enum Source {
    Local(PathBuf),
    Registry(String, Version),
    Git(GitKey),
}

struct Graph<'a> {
    root: &'a Path,
    options: &'a Options,
    pinned: Option<&'a Lock>,
    preserve_lock: Option<&'a Lock>,
    updating: bool,
    skip_external: bool,
    skip_registry: bool,
    read_only_cache: bool,
    root_lint: LintConfig,
    warnings: Vec<ManifestWarning>,
    packages: Vec<Package>,
    permissions: Vec<Vec<String>>,
    old_lock_ids: Vec<Option<usize>>,
    ids: HashMap<Source, usize>,
    active: HashSet<usize>,
    active_git_repos: HashSet<(String, Option<String>)>,
    git_tracks: TrackMap,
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
            read_only_cache: false,
            root_lint: LintConfig::default(),
            warnings: vec![],
            packages: vec![],
            permissions: vec![],
            old_lock_ids: vec![],
            ids: HashMap::new(),
            active: HashSet::new(),
            active_git_repos: HashSet::new(),
            git_tracks: HashMap::new(),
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
        let pin = lock.packages.get(child_id).filter(|p| {
            p.source == "git"
                && p.git.as_deref() == Some(spec.url.as_str())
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
        Some((child_id, pin, matched_tag))
    }

    fn choose(
        &self,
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
    ) -> Result<(GitKey, Option<String>, Option<usize>)> {
        let lock_path = self.root.join("shiki.lock");
        if let Some(lock) = self.pinned {
            let (child_id, pin, matched_tag) =
                Self::match_git_pin(lock, parent, alias, spec, &lock_path).ok_or_else(|| {
                    error(
                        &lock_path,
                        "missing or incompatible git pin; run shiki lock",
                    )
                })?;
            let commit = pin.rev.as_deref().unwrap();
            if !self.options.offline
                && let Some(tag) = matched_tag.as_deref()
                && (self.options.locked || !git::is_bundle_cached(self.root, &pin.sha256))
            {
                git::verify_remote_tag(&spec.url, tag, commit, &lock_path)?;
            }
            return Ok((
                GitKey {
                    url: spec.url.clone(),
                    commit: commit.to_owned(),
                    subdir: spec.subdir.clone(),
                },
                matched_tag,
                Some(child_id),
            ));
        }
        if !self.updating {
            return Err(error(
                &self.root.join(MANIFEST),
                "git dependency requires shiki lock",
            ));
        }
        // During `shiki add --git`, preserve already-locked Git pins so unrelated dependencies
        // are not silently upgraded and `--offline` works cleanly with existing locked deps.
        if let Some(lock) = self.preserve_lock
            && let Some(old_parent_id) = self.old_lock_ids.get(parent).copied().flatten()
            && let Some((old_child_id, pin, matched_tag)) =
                Self::match_git_pin(lock, old_parent_id, alias, spec, &lock_path)
        {
            let commit = pin.rev.as_deref().unwrap();
            return Ok((
                GitKey {
                    url: spec.url.clone(),
                    commit: commit.to_owned(),
                    subdir: spec.subdir.clone(),
                },
                matched_tag.or_else(|| pin.tag.clone()),
                Some(old_child_id),
            ));
        }
        let resolved = if self.options.offline {
            git::resolve_offline(spec, self.root)?
        } else {
            git::resolve_remote(spec, self.root, manifest_file)?
        };
        Ok((
            GitKey {
                url: resolved.url,
                commit: resolved.commit,
                subdir: resolved.subdir,
            },
            resolved.tag,
            None,
        ))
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
        } else {
            None
        };
        if !self.read_only_cache {
            for dir in [cache.parent().unwrap(), &cache] {
                directory(dir, !self.options.offline)?;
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
            if self.options.offline {
                return Err(error(
                    &cache,
                    format!("offline cache miss for {name} {version}"),
                ));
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
        if !from_cache && !self.read_only_cache {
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
                        && p.git.as_deref() == Some(key.url.as_str())
                        && p.rev.as_deref() == Some(key.commit.as_str())
                        && p.subdir == key.subdir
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
                        && p.git.as_deref() == Some(key.url.as_str())
                        && p.rev.as_deref() == Some(key.commit.as_str())
                        && p.subdir == key.subdir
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
        git::fetch_bundle(&resolved, expected, self.root, self.options.offline, file)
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
        if let Some(&id) = self.ids.get(&source) {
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
                .contains(&(key.url.clone(), key.subdir.clone()))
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
                let k = (key.url.clone(), key.subdir.clone());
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
                let (b, h) = self.fetch_git(id, old_lock_id, key, &git_tag, &file)?;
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
                    let h = digest(manifest.as_bytes());
                    (
                        Bundle {
                            manifest,
                            sources: BTreeMap::new(),
                        },
                        h,
                        if id == 0 { "root" } else { "path" },
                    )
                }
            }
        };
        // Check local input before following any of its dependency edges.
        if let Some(lock) = self.pinned {
            let expected_git = match &source {
                Source::Git(k) => (
                    Some(k.url.as_str()),
                    Some(k.commit.as_str()),
                    k.subdir.as_deref(),
                ),
                _ => (None, None, None),
            };
            if lock.packages.get(id).is_none_or(|p| {
                p.sha256 != hash
                    || p.source != kind
                    || p.git.as_deref() != expected_git.0
                    || p.rev.as_deref() != expected_git.1
                    || p.subdir.as_deref() != expected_git.2
            }) {
                return Err(error(
                    &file,
                    "manifest or dependency SHA-256 changed; run shiki lock",
                ));
            }
        }
        let len = bundle.manifest.len() + bundle.sources.values().map(String::len).sum::<usize>();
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
            git::check_conflict(
                &mut self.git_tracks,
                &key.url,
                key.subdir.as_deref(),
                &pkg_name,
                &pkg_version,
                &key.commit,
                &file,
            )?;
        }
        let snapshot = id != 0 && (self.updating || self.pinned.is_some());
        let effects = if snapshot {
            bundle.effects(&file)?
        } else {
            Effects::new()
        };
        let perms = git::declared_permissions(&doc);
        let (pin_git, pin_rev, pin_tag, pin_subdir) = match &source {
            Source::Git(key) => (
                Some(key.url.clone()),
                Some(key.commit.clone()),
                git_tag,
                key.subdir.clone(),
            ),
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
            effects,
            dependencies: BTreeMap::new(),
        });
        self.permissions.push(perms);
        self.old_lock_ids.push(old_lock_id);
        self.packages.push(Package {
            src: dir.join("src"),
            deps: BTreeMap::new(),
            snapshot: snapshot.then_some(bundle.sources),
            registry: kind == "registry" || kind == "git",
        });
        for (alias, dep) in deps {
            let (child, child_tag, child_old_id) = match dep {
                Dependency::Path(p) => {
                    match &source {
                        Source::Git(parent_git) => {
                            let next_sub =
                                git::resolve_subdir_path(parent_git.subdir.as_deref(), &p, &file)?;
                            let preserved_child = self.preserve_lock.and_then(|lock| {
                                let old_pid = self.old_lock_ids.get(id).copied().flatten()?;
                                let cid = *lock.packages.get(old_pid)?.dependencies.get(&alias)?;
                                let cpin = lock.packages.get(cid)?;
                                (cpin.source == "git"
                                    && cpin.git.as_deref() == Some(parent_git.url.as_str())
                                    && cpin.rev.as_deref() == Some(parent_git.commit.as_str())
                                    && cpin.subdir == next_sub)
                                    .then_some(cid)
                            });
                            (
                                Source::Git(GitKey {
                                    url: parent_git.url.clone(),
                                    commit: parent_git.commit.clone(),
                                    subdir: next_sub,
                                }),
                                self.next.packages[id].tag.clone(),
                                preserved_child,
                            )
                        }
                        Source::Registry(_, _) => {
                            return Err(error(
                                &file,
                                "registry packages cannot contain path dependencies",
                            ));
                        }
                        Source::Local(_) => {
                            let preserved_child = self.preserve_lock.and_then(|lock| {
                                let old_pid = self.old_lock_ids.get(id).copied().flatten()?;
                                let cid = *lock.packages.get(old_pid)?.dependencies.get(&alias)?;
                                let cpin = lock.packages.get(cid)?;
                                (cpin.source == "path").then_some(cid)
                            });
                            (
                                Source::Local(dir.join(p).canonicalize().map_err(|e| {
                                    error(&file, format!("dependency '{alias}': {e}"))
                                })?),
                                None,
                                preserved_child,
                            )
                        }
                    }
                }
                Dependency::Registry(name, req) => {
                    if self.skip_external || self.skip_registry {
                        continue;
                    }
                    let (v, old_cid) = self.choose(id, &alias, &name, &req)?;
                    (Source::Registry(name, v), None, old_cid)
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
                    let (key, tag, old_cid) = self.choose_git(id, &alias, &spec, &file)?;
                    (Source::Git(key), tag, old_cid)
                }
            };
            let child_id = self.visit(child, child_tag, child_old_id, edit)?;
            self.packages[id].deps.insert(alias, child_id);
        }
        self.next.packages[id].dependencies = self.packages[id].deps.clone();
        self.active.remove(&id);
        if let Some(k) = active_git_key {
            self.active_git_repos.remove(&k);
        }
        Ok(id)
    }
}

pub(super) struct AddGitOutcome {
    pub name: String,
    pub version: String,
    pub url: String,
    pub commit: String,
    pub tag: Option<String>,
    pub subdir: Option<String>,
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
        old.check_update(&graph.next, &lock_path)?;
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
            Err(e) if e.message.contains("specify --registry DIR") => return Ok(None),
            Err(e) => return Err(e),
        }
        previous.check_update(&graph.next, &path)?;
        let next = graph.next;
        Ok(Some(Self { previous, next }))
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
                        || old.source == "path" && new.source == "path" && old.name == new.name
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
    let graph = Graph::new(root, options, None, true);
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

pub fn resolve(dir: Option<&Path>, options: &Options, cmd: &str) -> Result<Project> {
    let root = root(dir)?;
    resolve_with_entry(&root, None, options, cmd)
}

pub fn resolve_file(dir: &Path, entry: &Path, options: &Options, cmd: &str) -> Result<Project> {
    resolve_with_entry(dir, Some(entry), options, cmd)
}

fn resolve_with_entry(
    root: &Path,
    entry_override: Option<&Path>,
    options: &Options,
    cmd: &str,
) -> Result<Project> {
    match resolve_root(root, entry_override, options, cmd) {
        // Without --locked or --offline, a lock that is stale only because
        // the sources of a path dependency changed is refreshed in place.
        Err(e)
            if cmd != "lock"
                && !options.locked
                && !options.offline
                && e.message.contains("changed; run shiki lock") =>
        {
            match Relock::prepare(root, None, options) {
                Ok(Some(relock)) if relock.paths_only() => {
                    relock.write(root)?;
                    if !options.json {
                        eprintln!(
                            "note: refreshed {} for changed path dependencies",
                            root.join("shiki.lock").display()
                        );
                    }
                    resolve_root(root, entry_override, options, cmd)
                }
                Err(relock_err) if relock_err.mandatory => Err(relock_err),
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
    let src = &graph.packages[0].src;
    let entry = match entry_override {
        Some(path) => path.to_owned(),
        None => {
            let entry = if src.join("main.shiki").is_file() {
                src.join("main.shiki")
            } else {
                src.join("lib.shiki")
            };
            if !entry.is_file() {
                return Err(error(src, "expected src/main.shiki or src/lib.shiki"));
            }
            entry
        }
    };
    if updating {
        if let Some(old) = &previous {
            old.check_update(&graph.next, &path)?;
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
