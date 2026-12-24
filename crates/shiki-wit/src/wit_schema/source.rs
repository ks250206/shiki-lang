//! Read a WIT file or directory once, order its packages and resolve them.
//! Nothing is downloaded, and no path outside the WIT root is opened.
use super::{Error, Limits, build::children};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use wit_parser::{
    Function, PackageId, PackageName, Resolve, SourceMap, Type, TypeDefKind, TypeId, TypeOwner,
    UnresolvedPackage, UnresolvedPackageGroup, WorldItem, WorldKey,
};

/// One file of the resolved graph. The path is relative to the WIT root and
/// uses `/`. The digest covers the same bytes that were parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub sha256: [u8; 32],
}

/// The text of one file and the name shown in diagnostics.
struct Text {
    path: String,
    shown: String,
    text: String,
}

/// Files that form one group: the main package, or one entry of `deps`.
type Group = Vec<Text>;

pub(super) struct Resolved {
    pub resolve: Resolve,
    pub main: PackageId,
    pub files: Vec<SourceFile>,
}

/// `None` for everything but a regular file. Opening a FIFO blocks until
/// someone writes to it, so this looks before it opens. On Unix the open does
/// not block either, in case the file was replaced in between.
pub(crate) fn open_regular(path: &Path) -> std::io::Result<Option<fs::File>> {
    if !fs::metadata(path)?.is_file() {
        return Ok(None);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(
        target_vendor = "apple",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // `libc` is not a dependency of this crate.
        const O_NONBLOCK: i32 = if cfg!(target_vendor = "apple") {
            0x4
        } else {
            0o4000
        };
        options.custom_flags(O_NONBLOCK);
    }
    let file = options.open(path)?;
    Ok(file.metadata()?.is_file().then_some(file))
}

struct Loader<'a> {
    limits: &'a Limits,
    root: PathBuf,
    files: usize,
    bytes: u64,
}

impl Loader<'_> {
    /// Resolve symbolic links and require the result to stay in the root.
    fn inside(&self, path: &Path) -> Result<PathBuf, Error> {
        let real = path.canonicalize().map_err(|e| Error::io(path, e))?;
        if real.starts_with(&self.root) {
            Ok(real)
        } else {
            Err(Error::at(
                path.display().to_string(),
                "this path leaves the WIT root after resolving symbolic links",
            ))
        }
    }

    fn read(&mut self, path: &Path, relative: String) -> Result<Text, Error> {
        let shown = path.display().to_string();
        self.files += 1;
        if self.files > self.limits.files {
            return Err(Error::at(
                shown,
                format!("more than {} WIT files", self.limits.files),
            ));
        }
        let real = self.inside(path)?;
        let io = |e| Error::io(path, e);
        let Some(file) = open_regular(&real).map_err(io)? else {
            return Err(Error::at(shown, "expected a regular WIT file"));
        };
        let mut data = Vec::new();
        file.take(self.limits.file_bytes + 1)
            .read_to_end(&mut data)
            .map_err(io)?;
        self.bytes += data.len() as u64;
        for (size, limit, what) in [
            (data.len() as u64, self.limits.file_bytes, "WIT file"),
            (self.bytes, self.limits.total_bytes, "WIT source"),
        ] {
            if size > limit {
                return Err(Error::at(
                    shown,
                    format!("{what} exceeds {} KiB", limit / 1024),
                ));
            }
        }
        let text = String::from_utf8(data)
            .map_err(|_| Error::at(shown.clone(), "WIT file is not valid UTF-8"))?;
        Ok(Text {
            path: relative,
            shown,
            text,
        })
    }

    /// The names in a directory, sorted, so the listing order is irrelevant.
    fn names(&self, dir: &Path) -> Result<Vec<String>, Error> {
        self.inside(dir)?;
        let mut names = Vec::new();
        for entry in fs::read_dir(dir).map_err(|e| Error::io(dir, e))? {
            let entry = entry.map_err(|e| Error::io(dir, e))?;
            let name = entry.file_name();
            // Other entries, such as notes, are not part of the package.
            if name.as_encoded_bytes().ends_with(b".wit") || entry.path().is_dir() {
                names.push(utf8(dir, &name)?);
            }
        }
        names.sort();
        Ok(names)
    }

    /// The `.wit` files directly inside a directory.
    fn package(&mut self, dir: &Path, prefix: &str) -> Result<Group, Error> {
        let mut group = Vec::new();
        for name in self.names(dir)? {
            let path = dir.join(&name);
            if name.ends_with(".wit") && !path.is_dir() {
                group.push(self.read(&path, format!("{prefix}{name}"))?);
            }
        }
        Ok(group)
    }

    fn directory(&mut self, path: &Path) -> Result<Vec<Group>, Error> {
        let main = self.package(path, "")?;
        if main.is_empty() {
            return Err(Error::at(
                path.display().to_string(),
                "the WIT directory contains no .wit file",
            ));
        }
        let mut groups = vec![main];
        let deps = path.join("deps");
        // `symlink_metadata` also finds a dangling link, which is an error.
        if deps.symlink_metadata().is_ok() {
            for name in self.names(&deps)? {
                let path = deps.join(&name);
                let group = if path.is_dir() {
                    self.package(&path, &format!("deps/{name}/"))?
                } else if name.ends_with(".wit") {
                    vec![self.read(&path, format!("deps/{name}"))?]
                } else {
                    continue;
                };
                if !group.is_empty() {
                    groups.push(group);
                }
            }
        }
        Ok(groups)
    }
}

/// Paths are part of the cache key. A lossy conversion would give different
/// files one path, and skipping a file would hide it.
pub(super) fn utf8(dir: &Path, name: &OsStr) -> Result<String, Error> {
    name.to_str().map(str::to_owned).ok_or_else(|| {
        Error::at(
            dir.join(name).display().to_string(),
            "the name of a WIT file or directory must be valid UTF-8",
        )
    })
}

pub(super) fn load(path: &Path, limits: &Limits) -> Result<Resolved, Error> {
    // The name of the root directory itself is not part of any path.
    let name = match path.file_name() {
        Some(name) if !path.is_dir() => utf8(path.parent().unwrap_or(Path::new("")), name)?,
        _ => String::new(),
    };
    let real = path.canonicalize().map_err(|e| Error::io(path, e))?;
    let directory = real.is_dir();
    let mut loader = Loader {
        limits,
        root: real,
        files: 0,
        bytes: 0,
    };
    let (groups, searched) = if directory {
        (
            loader.directory(path)?,
            Some(format!(
                "{} and {}",
                path.join("deps").join("*.wit").display(),
                path.join("deps").join("*").join("*.wit").display()
            )),
        )
    } else {
        (vec![vec![loader.read(path, name)?]], None)
    };
    resolve(groups, searched, limits)
}

pub(super) fn text(name: &str, text: &str, limits: &Limits) -> Result<Resolved, Error> {
    if text.len() as u64 > limits.file_bytes.min(limits.total_bytes) {
        return Err(Error::at(
            name.into(),
            format!(
                "WIT file exceeds {} KiB",
                limits.file_bytes.min(limits.total_bytes) / 1024
            ),
        ));
    }
    let file = Text {
        path: name.into(),
        shown: name.into(),
        text: text.into(),
    };
    resolve(vec![vec![file]], None, limits)
}

fn resolve(
    groups: Vec<Group>,
    searched: Option<String>,
    limits: &Limits,
) -> Result<Resolved, Error> {
    let mut files = groups
        .iter()
        .flatten()
        .map(|f| SourceFile {
            path: f.path.clone(),
            sha256: Sha256::digest(f.text.as_bytes()).into(),
        })
        .collect::<Vec<_>>();
    files.sort_by(|a, b| a.path.cmp(&b.path));

    // The parser recurses on `<`. Bound that before it runs.
    for file in groups.iter().flatten() {
        if let Some(at) = too_deep(&code(&file.text), limits.brackets) {
            return Err(Error::at(
                location(file, at),
                format!("type nesting exceeds {} levels", limits.depth),
            ));
        }
    }

    let mut packages = Packages {
        groups,
        searched,
        resolve: Resolve::default(),
        pending: BTreeMap::new(),
        offsets: Vec::new(),
        done: BTreeSet::new(),
    };
    let main = packages.parse(limits)?;
    // Visit the main package first, so a chain starts there if it can.
    let mut names = vec![main.clone()];
    names.extend(packages.pending.keys().cloned());
    for name in names {
        packages.visit(&name, &mut Vec::new())?;
    }
    let main = packages.resolve.package_names[&main];
    Ok(Resolved {
        resolve: packages.resolve,
        main,
        files,
    })
}

/// Resolving copies the items of every included world, and the interfaces that
/// an item needs, into each world. A few megabytes of WIT could so ask for
/// billions of copies. This upper bound takes linear time and runs first.
#[derive(Default)]
struct Work {
    /// Worlds and `include` statements. Each copies any item at most once.
    copies: u64,
    items: u64,
    /// `include w with { a as b }` can add a copy of the largest item. An
    /// inline interface is one item with all its functions and types.
    renames: u64,
    largest: u64,
}

/// A copied type copies its fields, cases, labels or elements.
fn members(kind: &TypeDefKind) -> usize {
    match kind {
        TypeDefKind::Record(r) => r.fields.len(),
        TypeDefKind::Variant(v) => v.cases.len(),
        TypeDefKind::Enum(e) => e.cases.len(),
        TypeDefKind::Flags(f) => f.flags.len(),
        TypeDefKind::Tuple(t) => t.types.len(),
        _ => 0,
    }
}

/// The size of a type that has no name, so belongs to the item that uses it.
fn unnamed(package: &UnresolvedPackage, sizes: &[u64], ty: &Type) -> u64 {
    match ty {
        Type::Id(id) if package.types[*id].owner == TypeOwner::None => sizes[id.index()],
        _ => 0,
    }
}

impl Work {
    fn add(
        &mut self,
        package: &UnresolvedPackage,
        sources: &SourceMap,
        limits: &Limits,
    ) -> Result<(), Error> {
        // A copied item also copies the unnamed types that it contains. A type
        // comes after its parts, so one pass finds the size of every type.
        let mut sizes = Vec::<u64>::with_capacity(package.types.len());
        for (_, ty) in package.types.iter() {
            let own = 1 + members(&ty.kind) as u64;
            self.items += own;
            let parts = children(&ty.kind).iter().fold(own, |n, part| {
                n.saturating_add(unnamed(package, &sizes, part))
            });
            self.largest = self.largest.max(parts);
            sizes.push(parts);
        }
        let function = |f: &Function| {
            let types = f.params.iter().map(|p| &p.ty).chain(&f.result);
            types.fold(1 + f.params.len() as u64, |n, ty| {
                n.saturating_add(unnamed(package, &sizes, ty))
            })
        };
        let named = |id: &TypeId| sizes[id.index()];
        self.items += package.interfaces.len() as u64;
        for (_, interface) in package.interfaces.iter() {
            for f in interface.functions.values() {
                self.items += 1 + f.params.len() as u64;
            }
        }
        let mut last = None;
        for (_, world) in package.worlds.iter() {
            self.copies += 1 + world.includes.len() as u64;
            self.renames += world
                .includes
                .iter()
                .map(|i| i.names.len() as u64)
                .sum::<u64>();
            for (key, item) in world.imports.iter().chain(&world.exports) {
                let (count, size) = match (key, item) {
                    (_, WorldItem::Function(f)) => (1 + f.params.len() as u64, function(f)),
                    // An interface with its own name is shared, not copied.
                    (WorldKey::Name(_), WorldItem::Interface { id, .. }) => {
                        let interface = &package.interfaces[*id];
                        let functions = interface.functions.values().map(function);
                        let parts = functions.chain(interface.types.values().map(named));
                        (1, parts.fold(1, u64::saturating_add))
                    }
                    _ => (1, 1),
                };
                self.items += count;
                self.largest = self.largest.max(size);
            }
            // The worlds of other packages are placeholders without a span.
            if world.span.is_known() {
                last = Some(world.span);
            }
        }
        let items = self
            .renames
            .saturating_mul(self.largest)
            .saturating_add(self.items);
        if self.copies.saturating_mul(items) > limits.work {
            return Err(Error::one(
                last.map(|span| sources.render_location(span)),
                format!(
                    "resolving {} worlds and includes with {} items exceeds the limit of {} copies",
                    self.copies, items, limits.work
                ),
            ));
        }
        Ok(())
    }
}

/// A dependency chain: each package and the group of files it came from.
/// Positions are found only when an error needs them.
type Chain = Vec<(PackageName, usize)>;

struct Packages {
    groups: Vec<Group>,
    searched: Option<String>,
    resolve: Resolve,
    pending: BTreeMap<PackageName, (UnresolvedPackage, usize)>,
    offsets: Vec<u32>,
    done: BTreeSet<PackageName>,
}

impl Packages {
    fn parse(&mut self, limits: &Limits) -> Result<PackageName, Error> {
        let mut main = None;
        let mut work = Work::default();
        for (index, group) in self.groups.iter().enumerate() {
            let mut sources = SourceMap::default();
            for file in group {
                sources.push_str(&file.shown, file.text.as_str());
            }
            let group_name = || {
                group
                    .iter()
                    .map(|f| f.shown.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let parsed: UnresolvedPackageGroup = sources
                .parse()
                .map_err(|e| Error::parser(&format!("{e:#}"), group_name))?;
            for package in parsed.nested.iter().chain([&parsed.main]) {
                work.add(package, &parsed.source_map, limits)?;
            }
            self.offsets
                .push(self.resolve.push_source_map(parsed.source_map));
            main.get_or_insert_with(|| parsed.main.name.clone());
            for package in parsed.nested.into_iter().chain([parsed.main]) {
                let name = package.name.clone();
                if let Some((_, other)) = self.pending.get(&name) {
                    let mut at = declarations(&self.groups[*other], &name);
                    if *other != index {
                        at.extend(declarations(group, &name));
                    }
                    let first = at.first().cloned();
                    return Err(Error::one(
                        at.pop(),
                        format!(
                            "package '{name}' is already defined at {}",
                            first.unwrap_or_else(|| self.groups[*other][0].shown.clone())
                        ),
                    ));
                }
                self.pending.insert(name, (package, index));
            }
        }
        Ok(main.expect("at least one group"))
    }

    fn visit(&mut self, name: &PackageName, chain: &mut Chain) -> Result<(), Error> {
        if self.done.contains(name) {
            return Ok(());
        }
        let (package, group) = &self.pending[name];
        let group = *group;
        let dependencies = package.foreign_deps.keys().cloned().collect::<Vec<_>>();
        chain.push((name.clone(), group));
        for dependency in dependencies {
            if self.done.contains(&dependency) {
                continue;
            }
            let at = || reference(&self.groups[group], &dependency);
            if let Some(start) = chain.iter().position(|(n, _)| *n == dependency) {
                return Err(Error::one(
                    at(),
                    format!(
                        "packages depend on each other: {}",
                        self.show(&chain[start..], &dependency)
                    ),
                ));
            }
            if !self.pending.contains_key(&dependency) {
                return Err(self.missing(&dependency, chain, at()));
            }
            self.visit(&dependency, chain)?;
        }
        chain.pop();
        let (package, _) = self
            .pending
            .remove(name)
            .expect("a package is visited once");
        self.resolve
            .push(package, self.offsets[group])
            .map_err(|e| {
                let mut error = Error::parser(&format!("{e:#}"), || {
                    declarations(&self.groups[group], name)
                        .pop()
                        .unwrap_or_else(|| self.groups[group][0].shown.clone())
                });
                if !chain.is_empty() {
                    error.problems[0]
                        .message
                        .push_str(&format!("\nrequired by {}", self.show(chain, name)));
                }
                error
            })?;
        self.done.insert(name.clone());
        Ok(())
    }

    fn missing(&self, name: &PackageName, chain: &Chain, at: Option<String>) -> Error {
        let mut message = format!("package '{name}' was not found: {}", self.show(chain, name));
        match &self.searched {
            Some(paths) => message.push_str(&format!("; searched {paths}")),
            None => message
                .push_str("; a single WIT file has no deps, pass its directory to use deps/*.wit"),
        }
        let versions = self
            .pending
            .keys()
            .chain(&self.done)
            .filter(|p| p.namespace == name.namespace && p.name == name.name)
            .map(|p| format!("'{p}'"))
            .collect::<Vec<_>>();
        if !versions.is_empty() {
            message.push_str(&format!(
                "; found {}, but versions must match exactly",
                versions.join(", ")
            ));
        }
        Error::one(at, message)
    }

    /// `'a:b' (a.wit:3:5) -> 'c:d'`, with the place that names the next one.
    fn show(&self, chain: &[(PackageName, usize)], last: &PackageName) -> String {
        let mut out = String::new();
        for (i, (name, group)) in chain.iter().enumerate() {
            let next = chain.get(i + 1).map_or(last, |(next, _)| next);
            out.push_str(&format!("'{name}'"));
            if let Some(at) = reference(&self.groups[*group], next) {
                out.push_str(&format!(" ({at})"));
            }
            out.push_str(" -> ");
        }
        format!("{out}'{last}'")
    }
}

fn location(file: &Text, at: usize) -> String {
    let before = &file.text.as_bytes()[..at];
    let line = before.iter().filter(|b| **b == b'\n').count() + 1;
    let column = at
        - before
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1)
        + 1;
    format!("{}:{line}:{column}", file.shown)
}

/// The source with its comments blanked. Offsets and line ends stay valid.
/// WIT has no string literals, and its block comments nest.
fn code(text: &str) -> Vec<u8> {
    let mut out = text.as_bytes().to_vec();
    let (mut i, mut depth, mut line) = (0, 0usize, false);
    while i < out.len() {
        let pair = (out[i], out.get(i + 1).copied());
        let width = match pair {
            (b'\n', _) => {
                line = false;
                i += 1;
                continue;
            }
            (b'/', Some(b'*')) if !line => {
                depth += 1;
                2
            }
            (b'*', Some(b'/')) if depth > 0 => {
                depth -= 1;
                2
            }
            (b'/', Some(b'/')) if depth == 0 => {
                line = true;
                2
            }
            _ if line || depth > 0 => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        out[i..i + width].fill(b' ');
        i += width;
    }
    out
}

fn too_deep(code: &[u8], limit: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in code.iter().enumerate() {
        match b {
            b'<' => {
                depth += 1;
                if depth > limit {
                    return Some(i);
                }
            }
            b'>' if i == 0 || code[i - 1] != b'-' => depth = depth.saturating_sub(1),
            b';' | b'{' | b'}' => depth = 0,
            _ => {}
        }
    }
    None
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

/// Match `[%]namespace:[%]name` at an offset and return the offset after it.
fn package_at(code: &[u8], start: usize, name: &PackageName) -> Option<usize> {
    let skip = |mut i: usize| {
        while code.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }
        i
    };
    let mut i = start;
    for (n, part) in [&name.namespace, &name.name].into_iter().enumerate() {
        if n == 1 {
            i = skip(i);
            if code.get(i) != Some(&b':') {
                return None;
            }
            i = skip(i + 1);
        }
        if code.get(i) == Some(&b'%') {
            i += 1;
        }
        if !code.get(i..)?.starts_with(part.as_bytes()) {
            return None;
        }
        i += part.len();
        if code.get(i).copied().is_some_and(word) {
            return None;
        }
    }
    Some(skip(i))
}

/// `@version` at an offset. An absent version matches only an absent one.
fn version_at(code: &[u8], i: usize, name: &PackageName) -> bool {
    let Some(version) = &name.version else {
        return code.get(i) != Some(&b'@');
    };
    let expected = format!("@{version}");
    let Some(rest) = code
        .get(i..)
        .and_then(|c| c.strip_prefix(expected.as_bytes()))
    else {
        return false;
    };
    let more = |b: &u8| word(*b) || *b == b'+';
    // `use a:b/c@1.0.0.{t}` puts a dot after the version.
    !rest.first().is_some_and(more)
        && !(rest.first() == Some(&b'.') && rest.get(1).is_some_and(more))
}

fn find(group: &Group, matches: impl Fn(&[u8], usize) -> bool) -> Vec<String> {
    let mut found = Vec::new();
    for file in group {
        let code = code(&file.text);
        for i in 0..code.len() {
            if (i == 0 || !(word(code[i - 1]) || code[i - 1] == b'%')) && matches(&code, i) {
                found.push(location(file, i));
            }
        }
    }
    found
}

/// The first place where a group names an interface of another package.
fn reference(group: &Group, name: &PackageName) -> Option<String> {
    find(group, |code, i| {
        package_at(code, i, name).is_some_and(|mut i| {
            if code.get(i) != Some(&b'/') {
                return false;
            }
            i += 1;
            while code
                .get(i)
                .is_some_and(|b| word(*b) || *b == b'%' || b.is_ascii_whitespace())
            {
                i += 1;
            }
            version_at(code, i, name)
        })
    })
    .into_iter()
    .next()
}

/// The `package` headers of one package.
fn declarations(group: &Group, name: &PackageName) -> Vec<String> {
    find(group, |code, i| {
        code[..i].trim_ascii_end().ends_with(b"package")
            && package_at(code, i, name).is_some_and(|i| version_at(code, i, name))
    })
}
