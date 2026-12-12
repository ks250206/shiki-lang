use super::{
    Dependency, MANIFEST, Project, Result,
    bundle::{self, Bundle, LIMIT, digest, directory},
    dependencies, error, root,
};
use crate::Package;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shiki_syntax::Effects;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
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

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Lock {
    schema_version: u32,
    abi_version: u32,
    packages: Vec<Pin>,
}
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Pin {
    name: String,
    version: String,
    source: String,
    sha256: String,
    license: Option<String>,
    effects: Effects,
    dependencies: BTreeMap<String, usize>,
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

    fn sbom(&self, library: bool) -> serde_json::Value {
        let mut components = vec![];
        let mut edges = vec![];
        for (id, pin) in self.packages.iter().enumerate() {
            let reference = format!("pkg-{id}");
            let mut properties = vec![json!({"name":"shiki:source","value":pin.source})];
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
                .collect::<std::collections::BTreeSet<_>>();
            edges.push(json!({"ref":reference,"dependsOn":children}));
        }
        let root = components.remove(0);
        json!({"bomFormat":"CycloneDX","specVersion":"1.6","version":1,
            "metadata":{"component":root},"components":components,"dependencies":edges})
    }

    fn check_update(&self, next: &Self, path: &Path) -> Result<()> {
        for pin in next.packages.iter().skip(1) {
            let mut added = pin.effects.clone();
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
enum Source {
    Local(PathBuf),
    Registry(String, Version),
}
struct Graph<'a> {
    root: &'a Path,
    options: &'a Options,
    pinned: Option<&'a Lock>,
    updating: bool,
    packages: Vec<Package>,
    ids: HashMap<Source, usize>,
    active: HashSet<usize>,
    next: Lock,
    remaining: usize,
}

impl<'a> Graph<'a> {
    fn new(root: &'a Path, options: &'a Options, pinned: Option<&'a Lock>, updating: bool) -> Self {
        Self {
            root,
            options,
            pinned,
            updating,
            packages: vec![],
            ids: HashMap::new(),
            active: HashSet::new(),
            next: Lock {
                schema_version: LOCK_SCHEMA,
                abi_version: shiki_interpreter::ABI_VERSION,
                packages: vec![],
            },
            remaining: 128 * 1024 * 1024,
        }
    }

    fn choose(&self, parent: usize, alias: &str, name: &str, req: &VersionReq) -> Result<Version> {
        if let Some(lock) = self.pinned {
            return lock
                .packages
                .get(parent)
                .and_then(|p| p.dependencies.get(alias))
                .and_then(|id| lock.packages.get(*id))
                .filter(|p| p.name == name && p.source == "registry")
                .and_then(|p| Version::parse(&p.version).ok())
                .filter(|v| req.matches(v) && v.build.is_empty())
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
        best.ok_or_else(|| error(&dir, format!("no version matching {req}")))
    }

    fn fetch(&self, id: usize, name: &str, version: &Version) -> Result<(Bundle, String)> {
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
            Some(&pin.sha256)
        } else {
            None
        };
        for dir in [cache.parent().unwrap(), &cache] {
            directory(dir, !self.options.offline)?;
        }
        let cached = expected.map(|hash| cache.join(format!("{hash}.json")));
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
        if expected.is_some_and(|e| e != &hash) {
            return Err(error(&path, "SHA-256 mismatch"));
        }
        let bundle: Bundle = serde_json::from_slice(&bytes).map_err(|e| error(&path, e))?;
        let doc = bundle::registry_manifest(&bundle.manifest, &path)?;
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
        if !from_cache {
            bundle::write(&cache.join(format!("{hash}.json")), &bytes, true)?;
        }
        Ok((bundle, hash))
    }

    fn visit(&mut self, source: Source, edit: Option<&DocumentMut>) -> Result<usize> {
        let dir = match &source {
            Source::Local(p) => p.clone(),
            Source::Registry(name, v) => self
                .root
                .join(".shiki/packages")
                .join(name)
                .join(v.to_string()),
        };
        let file = dir.join(MANIFEST);
        if let Some(&id) = self.ids.get(&source) {
            if self.active.contains(&id) {
                return Err(error(&file, "cyclic package dependency"));
            }
            return Ok(id);
        }
        let id = self.packages.len();
        if self.active.len() >= 64 || id >= 1024 {
            return Err(error(&file, "package graph limit exceeded"));
        }
        self.ids.insert(source.clone(), id);
        self.active.insert(id);
        let (bundle, hash, kind) = match &source {
            Source::Registry(name, v) => {
                let (b, h) = self.fetch(id, name, v)?;
                (b, h, "registry")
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
        if let Some(lock) = self.pinned
            && lock
                .packages
                .get(id)
                .is_none_or(|p| p.sha256 != hash || p.source != kind)
        {
            return Err(error(
                &file,
                "manifest or dependency SHA-256 changed; run shiki lock",
            ));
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
        let deps = dependencies(&doc, &file)?;
        let pkg = &doc["package"];
        let snapshot = id != 0 && (self.updating || self.pinned.is_some());
        let effects = if snapshot {
            bundle.effects(&file)?
        } else {
            Effects::new()
        };
        self.next.packages.push(Pin {
            name: pkg["name"].as_str().unwrap().to_owned(),
            version: pkg["version"].as_str().unwrap().to_owned(),
            source: kind.to_owned(),
            sha256: hash,
            license: pkg
                .get("license")
                .and_then(|x| x.as_str())
                .map(str::to_owned),
            effects,
            dependencies: BTreeMap::new(),
        });
        self.packages.push(Package {
            src: dir.join("src"),
            deps: BTreeMap::new(),
            snapshot: snapshot.then_some(bundle.sources),
            registry: kind == "registry",
        });
        for (alias, dep) in deps {
            let child = match dep {
                Dependency::Path(p) => Source::Local(
                    dir.join(p)
                        .canonicalize()
                        .map_err(|e| error(&file, format!("dependency '{alias}': {e}")))?,
                ),
                Dependency::Registry(name, req) => {
                    if edit.is_some() {
                        continue;
                    }
                    let v = self.choose(id, &alias, &name, &req)?;
                    Source::Registry(name, v)
                }
            };
            let child_id = self.visit(child, edit)?;
            self.packages[id].deps.insert(alias, child_id);
        }
        self.next.packages[id].dependencies = self.packages[id].deps.clone();
        self.active.remove(&id);
        Ok(id)
    }
}

pub(super) fn validate_edit(root: &Path, doc: &DocumentMut) -> Result<()> {
    Graph::new(root, &Options::default(), None, false)
        .visit(Source::Local(root.into()), Some(doc))?;
    Ok(())
}

pub fn open(dir: Option<&Path>) -> Result<Project> {
    resolve(dir, &Options::default(), "check")
}

pub fn resolve(dir: Option<&Path>, options: &Options, cmd: &str) -> Result<Project> {
    let root = root(dir)?;
    let path = root.join("shiki.lock");
    let updating = cmd == "lock";
    let previous = if path.try_exists().map_err(|e| error(&path, e))?
        || path.is_symlink()
        || options.offline
        || options.locked
        || cmd == "sbom"
    {
        Some(Lock::read(&path)?)
    } else {
        None
    };
    let pinned = previous.as_ref().filter(|_| !updating);
    let mut graph = Graph::new(&root, options, pinned, updating);
    graph.visit(Source::Local(root.clone()), None)?;
    if pinned.is_some_and(|p| *p != graph.next) {
        return Err(error(
            &path,
            "manifest or dependency changed; run shiki lock",
        ));
    }
    let src = &graph.packages[0].src;
    let entry = if src.join("main.shiki").is_file() {
        src.join("main.shiki")
    } else {
        src.join("lib.shiki")
    };
    if !entry.is_file() {
        return Err(error(src, "expected src/main.shiki or src/lib.shiki"));
    }
    if updating {
        if let Some(old) = &previous {
            old.check_update(&graph.next, &path)?;
        }
        let mut bytes = serde_json::to_vec_pretty(&graph.next).map_err(|e| error(&path, e))?;
        bytes.push(b'\n');
        bundle::write(&path, &bytes, true)?;
        println!("{}", path.display());
    } else if cmd == "sbom" {
        println!("{}", graph.next.sbom(entry.ends_with("lib.shiki")));
    }
    Ok(Project {
        entry,
        packages: graph.packages,
    })
}
