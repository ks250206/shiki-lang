//! Read-only discovery. Edges use file identities, never the (package-local)
//! spelling of an import. Only reverse-reachable roots need a semantic check.
use super::*;
use package::workspace::{Workspace, find_root};

const FILES: usize = 2048;
const BYTES: usize = 1 << 20;
const TOTAL: usize = 32 << 20;

// Resolve junctions, case and symlinked roots even for a new, unsaved file.
// Normalize verbatim Windows paths to the same form used by file URLs.
pub(super) fn identity(p: &Path) -> PathBuf {
    if p.starts_with(virtual_root()) {
        return p.to_owned();
    }
    for ancestor in p.ancestors() {
        if let Ok(real) = ancestor.canonicalize() {
            let real = Url::from_file_path(&real)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .unwrap_or(real);
            let tail = p.strip_prefix(ancestor).unwrap();
            return if tail.as_os_str().is_empty() {
                real
            } else {
                real.join(tail)
            };
        }
    }
    p.to_owned()
}

pub(super) fn path(url: &str) -> Option<PathBuf> {
    let parsed = Url::parse(url).ok()?;
    if parsed.scheme() == "file"
        && let Ok(p) = parsed.to_file_path()
    {
        return Some(identity(&p));
    }
    // Only the client can introduce a virtual document. Never synthesize
    // an editable path for a compiler-owned shiki-source URI.
    if parsed.scheme() == "shiki-source" {
        return None;
    }
    VIRTUAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find_map(|(p, u)| (u == url).then(|| p.clone()))
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Index {
    pub sources: BTreeMap<PathBuf, String>,
    exports: BTreeMap<PathBuf, BTreeSet<String>>,
    reverse: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    roots: BTreeSet<PathBuf>,
    issues: BTreeMap<PathBuf, String>,
    truncated: bool,
    size: usize,
    modified: BTreeMap<PathBuf, Option<std::time::SystemTime>>,
}

// Keep a lightweight declaration table in the disk index. The worker
// confirms visibility before offering a fix. The token pass also works for
// Stage 2 declarations that the seed's full parser cannot consume.
fn exports(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut depth = 0usize;
    let mut public = false;
    let mut declaration = false;
    let mut tokens = shiki_syntax::lex_recovering(source)
        .0
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
        .peekable();
    while let Some(token) = tokens.next() {
        let word = token.text(source);
        match word {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            _ if depth != 0 => continue,
            "pub" => {
                public = true;
                declaration = false;
                continue;
            }
            "async" | "comptime" | "affine" | "linear" | "ghost" | "lemma" | "generator"
                if public =>
            {
                continue;
            }
            "extern" if public && tokens.next_if(|t| t.text(source) == "\"C\"").is_some() => {
                continue;
            }
            "fn" | "const" | "struct" | "newtype" | "trait" | "type" | "enum" if public => {
                public = false;
                declaration = true;
                continue;
            }
            _ if declaration && token.kind == Kind::Ident => {
                names.insert(word.to_owned());
            }
            _ => (),
        }
        public = false;
        declaration = false;
    }
    names
}

impl Index {
    fn discover(state: &Server) -> (Self, BTreeSet<PathBuf>) {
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
        index.roots.clone_from(&dirs);
        for dir in dirs {
            // A folder can contain examples and other non-member packages.
            // Never silently expand an explicit edit scope to sibling folders.
            match find_root(Some(&dir)).and_then(|root| {
                root.map(|r| Workspace::load(&r).map(|ws| (identity(&r), ws)))
                    .transpose()
            }) {
                Ok(Some((root, _))) if state.roots.is_empty() => {
                    index.roots.insert(root);
                }
                Ok(Some((_, ws))) => {
                    for member in ws.members {
                        let member = identity(&member.dir);
                        if !index.roots.iter().any(|r| member.starts_with(r)) {
                            index
                                .issues
                                .insert(member, "workspace member outside opened folders".into());
                        }
                    }
                }
                Ok(None) => (),
                Err(e) => {
                    index.issues.insert(e.file, e.message);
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
                if name == "node_modules"
                    || name == "target"
                    || name.to_string_lossy().starts_with('.')
                {
                    continue;
                }
                match entry.file_type() {
                    Ok(t) if t.is_dir() => {
                        pending.insert(p);
                    }
                    Ok(t) if t.is_file() && p.extension().is_some_and(|e| e == "shiki") => {
                        if p.to_str().is_some() {
                            if !state.docs.contains_key(&p) {
                                index.modified.insert(
                                    p.clone(),
                                    entry.metadata().and_then(|m| m.modified()).ok(),
                                );
                            }
                            files.insert(p);
                        } else {
                            index.truncated = true;
                        }
                    }
                    Ok(t) if t.is_file() && name == "shiki.toml" => {
                        index
                            .modified
                            .insert(p, entry.metadata().and_then(|m| m.modified()).ok());
                    }
                    Ok(t) if t.is_file() => (),
                    Ok(t)
                        if t.is_symlink()
                            && p.extension().is_none_or(|e| e != "shiki")
                            && !p.is_dir() => {}
                    _ => {
                        index
                            .issues
                            .insert(p, "unsupported link or unreadable entry".into());
                    }
                }
            }
        }
        files.extend(state.docs.keys().filter(|p| index.contains(p)).cloned());
        (index, files)
    }

    // Avoid lexing sources and resolving all package graphs again when
    // nothing changed. Compare contents too, for coarse filesystem clocks.
    fn unchanged(&self, state: &Server, old: &Index, files: &BTreeSet<PathBuf>) -> bool {
        !self.truncated
            && !old.truncated
            && self.issues.is_empty()
            && old.issues.is_empty()
            && self.roots == old.roots
            && self.modified == old.modified
            && files.iter().eq(old.sources.keys())
            && old.sources.iter().all(|(p, source)| {
                if let Some(doc) = state.docs.get(p) {
                    return doc.text == *source;
                }
                p.symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == source.len() as u64)
                    && fs::read(p).is_ok_and(|s| s == source.as_bytes())
            })
    }

    fn contains(&self, p: &Path) -> bool {
        self.roots.iter().any(|root| {
            p.strip_prefix(root).is_ok_and(|rel| {
                !rel.iter().any(|s| {
                    s == "node_modules" || s == "target" || s.to_string_lossy().starts_with('.')
                })
            })
        })
    }

    fn replace(&mut self, state: &Server, p: PathBuf, projects: &mut BTreeMap<PathBuf, Project>) {
        if let Some(old) = self.sources.remove(&p) {
            self.size -= old.len();
            self.exports.remove(&p);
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
            self.exports.insert(p.clone(), exports(source));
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
                    let target = identity(&project.module_file(id, &module));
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
        let callers = self.callers(&project.entry);
        for (path, names) in &self.exports {
            if path == &project.entry || callers.contains(path) || !names.contains(word) {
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
                let Ok(rel) = path.strip_prefix(identity(&package.src)) else {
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
    // The client may not implement watched files. Compare the bounded disk
    // snapshot (including source contents, even for equal timestamps) before
    // reusing any semantic result from a previous workspace operation.
    pub(super) fn revalidate_workspace(&mut self) -> bool {
        let (mut fresh, files) = Index::discover(self);
        if self
            .workspace
            .as_ref()
            .is_some_and(|old| fresh.unchanged(self, old, &files))
        {
            return false;
        }
        let mut projects = BTreeMap::new();
        for p in files {
            fresh.replace(self, p, &mut projects);
        }
        let changed = self.workspace.as_ref().is_some_and(|old| old != &fresh);
        self.workspace = Some(fresh);
        changed
    }

    pub(super) fn workspace(&mut self) -> &Index {
        if self.workspace.is_none() {
            self.revalidate_workspace();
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
            if !self.docs.contains_key(&p)
                && let Ok(meta) = p.symlink_metadata()
            {
                index.modified.insert(p.clone(), meta.modified().ok());
            } else {
                index.modified.remove(&p);
            }
            index.replace(self, p, &mut projects);
        }
        self.workspace = Some(index);
    }

    pub(super) fn editable(&self, url: &str, text: &str) -> bool {
        let Some(p) = path(url) else { return false };
        if p.starts_with(virtual_root()) {
            return self.docs.get(&p).is_some_and(|d| d.text == text);
        }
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
