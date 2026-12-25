//! Read-only discovery. Edges use file identities, never the (package-local)
//! spelling of an import. Only reverse-reachable roots need a semantic check.
use super::*;
use package::workspace::{Workspace, find_root};

const FILES: usize = 2048;
const BYTES: usize = 1 << 20;
const TOTAL: usize = 32 << 20;

pub(super) fn path(url: &str) -> Option<PathBuf> {
    Url::parse(url).ok()?.to_file_path().ok()
}

// In particular, remove the verbatim prefix of canonical Windows paths.
fn client(p: &Path) -> PathBuf {
    path(&uri(p)).unwrap_or_else(|| p.to_owned())
}

#[derive(Default)]
pub(super) struct Index {
    pub sources: BTreeMap<PathBuf, String>,
    reverse: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    roots: BTreeSet<PathBuf>,
    issues: BTreeMap<PathBuf, String>,
    truncated: bool,
    size: usize,
}

impl Index {
    fn scan(state: &Server) -> Self {
        let mut index = Self::default();
        let mut dirs: BTreeSet<_> = state.roots.iter().cloned().collect();
        if dirs.is_empty() {
            dirs.extend(
                state
                    .docs
                    .keys()
                    .filter(|p| !p.starts_with(virtual_root()))
                    .filter_map(|p| {
                        p.ancestors()
                            .skip(1)
                            .find(|d| d.join("shiki.toml").is_file())
                            .map(Path::to_owned)
                    }),
            );
        }
        for dir in dirs {
            // An explicitly opened subfolder does not grant edit scope over
            // sibling packages. With no folders use the enclosing workspace.
            match find_root(Some(&dir)).and_then(|root| {
                root.filter(|r| state.roots.is_empty() || client(r) == dir)
                    .map(|r| Workspace::load(&r))
                    .transpose()
            }) {
                Ok(Some(ws)) => index
                    .roots
                    .extend(ws.members.iter().map(|m| client(&m.dir))),
                Ok(None) => {
                    index.roots.insert(dir);
                }
                Err(e) => {
                    index.issues.insert(e.file, e.message);
                    index.roots.insert(dir);
                }
            }
        }
        let mut pending = index.roots.clone();
        let mut budget = 20_000;
        let mut seen = BTreeSet::new();
        let mut files = BTreeSet::new();
        'walk: while let Some(dir) = pending.pop_first() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) => {
                    index.issues.insert(dir, e.to_string());
                    continue;
                }
            };
            for entry in entries {
                if budget == 0 || files.len() == FILES {
                    index.truncated = true;
                    break 'walk;
                }
                budget -= 1;
                let Ok(entry) = entry else {
                    index.issues.insert(dir.clone(), "unreadable entry".into());
                    continue;
                };
                let p = entry.path();
                let name = entry.file_name();
                if name == "target" || name.to_string_lossy().starts_with('.') {
                    continue;
                }
                match entry.file_type() {
                    Ok(t) if t.is_dir() => {
                        pending.insert(p);
                    }
                    Ok(t) if t.is_file() && p.extension().is_some_and(|e| e == "shiki") => {
                        if p.to_str().is_some() {
                            files.insert(p);
                        } else {
                            index.truncated = true;
                        }
                    }
                    Ok(t) if t.is_file() => (),
                    _ => {
                        index
                            .issues
                            .insert(p, "unsupported link or unreadable entry".into());
                    }
                }
            }
        }
        files.extend(state.docs.keys().filter(|p| index.contains(p)).cloned());
        let mut projects = BTreeMap::new();
        for p in files {
            index.replace(state, p, &mut projects);
        }
        index
    }

    fn contains(&self, p: &Path) -> bool {
        self.roots.iter().any(|root| {
            p.strip_prefix(root).is_ok_and(|rel| {
                !rel.iter()
                    .any(|s| s == "target" || s.to_string_lossy().starts_with('.'))
            })
        })
    }

    fn replace(&mut self, state: &Server, p: PathBuf, projects: &mut BTreeMap<PathBuf, Project>) {
        if let Some(old) = self.sources.remove(&p) {
            self.size -= old.len();
            self.reverse.retain(|_, importers| {
                importers.remove(&p);
                !importers.is_empty()
            });
        }
        self.issues.remove(&p);
        let mut update = || -> Result<(), String> {
            if state.overlay(&p).is_none() {
                match p.symlink_metadata() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Ok(meta) if meta.is_file() && meta.len() <= BYTES as u64 => (),
                    _ => return Err("unreadable, linked or oversized file".into()),
                }
            }
            let source = state.read(&p).map_err(|e| e.to_string())?;
            if self.sources.len() >= FILES
                || source.len() > BYTES
                || self.size + source.len() > TOTAL
            {
                return Err("workspace size limit".into());
            }
            self.size += source.len();
            let source = self.sources.entry(p.clone()).or_insert(source);
            let imports = crate::imports::parse_imports(source).map_err(|d| d.message)?;
            if imports.is_empty() {
                return Ok(());
            }
            let dir = p
                .ancestors()
                .skip(1)
                .find(|d| p.starts_with(d.join("src")) && d.join("shiki.toml").is_file())
                .or(p.parent())
                .unwrap();
            let project = match projects.entry(dir.to_owned()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    e.insert(state.project(&p).map_err(|e| e.message)?)
                }
            };
            for import in imports {
                let (id, module) = project.resolve(0, &import.path);
                if !project.packages[id].registry {
                    let target = client(&project.module_file(id, &module));
                    self.reverse.entry(target).or_default().insert(p.clone());
                }
            }
            Ok(())
        };
        if let Err(e) = update() {
            self.issues.insert(p, e);
        }
    }

    pub fn coverage(&self, target: &Path) -> Option<String> {
        if self.roots.is_empty() {
            return Some("no workspace root or enclosing package".into());
        }
        if self.truncated {
            return Some("file or directory entry limit reached".into());
        }
        if let Some((p, e)) = self.issues.first_key_value() {
            return Some(format!("{}: {e}", p.display()));
        }
        if !self.sources.contains_key(target) {
            return Some(format!(
                "external or unindexed dependency {}",
                target.display()
            ));
        }
        None
    }

    pub fn callers(&self, target: &Path) -> BTreeSet<PathBuf> {
        let mut found = BTreeSet::new();
        let mut todo = vec![target];
        while let Some(p) = todo.pop() {
            if let Some(callers) = self.reverse.get(p) {
                for caller in callers {
                    if found.insert(caller.clone()) {
                        todo.push(caller)
                    }
                }
            }
        }
        found
    }

    /// Invert Project::resolve for the requesting package's direct dependencies.
    pub fn candidates(&self, project: &Project, word: &str) -> BTreeMap<PathBuf, String> {
        let mut found = BTreeMap::new();
        for (path, source) in &self.sources {
            if path == &project.entry || !source.contains("pub") || !source.contains(word) {
                continue;
            }
            for (prefix, id) in std::iter::once(("", 0)).chain(
                project.packages[0]
                    .deps
                    .iter()
                    .map(|(n, &i)| (n.as_str(), i)),
            ) {
                let package = &project.packages[id];
                if package.registry {
                    continue;
                }
                let Ok(rel) = path.strip_prefix(client(&package.src)) else {
                    continue;
                };
                let module = rel
                    .with_extension("")
                    .iter()
                    .map(|s| s.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(".");
                let name = match (prefix, module.as_str()) {
                    ("", _) => module.clone(),
                    (_, "lib") => prefix.to_string(),
                    _ => format!("{prefix}.{module}"),
                };
                if name.split('.').all(editor::valid_identifier)
                    && project.resolve(0, &name) == (id, module)
                {
                    found.insert(path.clone(), name);
                }
            }
        }
        found
    }
}

impl Server {
    pub(super) fn workspace(&mut self) -> &Index {
        if self.workspace.is_none() {
            self.workspace = Some(Index::scan(self));
        }
        self.workspace.as_ref().unwrap()
    }

    pub(super) fn refresh_workspace(&mut self, method: &str, params: &Value) {
        let Some(mut index) = self.workspace.take() else {
            return;
        };
        let mut paths = vec![];
        if method == "workspace/didChangeWatchedFiles" {
            let Some(changes) = params["changes"].as_array() else {
                return;
            };
            for change in changes {
                let Some(p) = change["uri"].as_str().and_then(path) else {
                    return;
                };
                if p.extension().is_none_or(|e| e != "shiki") {
                    return;
                }
                paths.push(p);
            }
            if paths.is_empty() {
                return;
            }
        } else if let Some(p) = file(params) {
            paths.push(p);
        } else {
            return;
        }
        let mut projects = BTreeMap::new();
        for p in paths {
            if !index.contains(&p) {
                return;
            }
            index.replace(self, p, &mut projects);
        }
        self.workspace = Some(index);
    }

    pub(super) fn editable(&self, url: &str, text: &str) -> bool {
        let Some(p) = path(url) else { return false };
        if let Ok(meta) = p.symlink_metadata()
            && (!meta.is_file() || meta.permissions().readonly())
        {
            return false;
        }
        self.read(&p).is_ok_and(|s| s == text)
    }

    pub(super) fn edits(&self, changes: BTreeMap<String, Vec<Value>>) -> Value {
        if !self.versioned_edits {
            return json!({"changes":changes});
        }
        let documents: Vec<_> = changes
            .into_iter()
            .map(|(url, edits)| {
                let version = path(&url)
                    .and_then(|p| self.docs.get(&p))
                    .map(|d| d.version);
                json!({"textDocument":{"uri":url,"version":version},"edits":edits})
            })
            .collect();
        json!({"documentChanges":documents})
    }
}

pub(super) fn warn(output: &mut impl Write, reason: &str) -> io::Result<()> {
    Message::Notification(Notification::new(
        "window/logMessage".into(),
        json!({
            "type":2, "message":format!("Shiki workspace coverage incomplete: {reason}")
        }),
    ))
    .write(output)
}
