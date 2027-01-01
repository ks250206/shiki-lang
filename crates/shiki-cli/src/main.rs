#![recursion_limit = "256"]
#[cfg(not(target_family = "wasm"))]
mod allocations;
#[cfg(not(target_family = "wasm"))]
mod assist;
#[cfg(not(target_family = "wasm"))]
mod backend;
mod bindings;
mod builtin_args;
mod bundle;
#[cfg(not(target_family = "wasm"))]
mod cache;
#[cfg(not(target_family = "wasm"))]
mod compat;
#[cfg(not(target_family = "wasm"))]
mod development;
mod fmt;
#[cfg(not(target_family = "wasm"))]
mod frontend;
mod guide;
mod help;
mod hints;
mod imports;
#[cfg(not(target_family = "wasm"))]
mod interop;
#[cfg(not(target_family = "wasm"))]
mod jit_tests;
#[cfg(not(target_family = "wasm"))]
mod logic;
#[cfg(not(target_family = "wasm"))]
mod lsp;
mod notebook;
mod numeric_methods;
mod parallel;
mod parse_hints;
mod pipeline;
#[cfg(target_family = "wasm")]
mod playground;
#[cfg(not(target_family = "wasm"))]
mod plot_export;
#[cfg(not(target_family = "wasm"))]
mod policy_cli;
#[cfg(not(target_family = "wasm"))]
mod profile;
#[cfg(not(target_family = "wasm"))]
mod prove;
#[cfg(not(target_family = "wasm"))]
mod repl;
mod rewrite;
#[cfg(not(target_family = "wasm"))]
mod show;
mod stage2_detect;
#[cfg(not(target_family = "wasm"))]
use shiki_compiler::stage2_query;
mod streams;
mod test_report;
mod testing;
#[cfg(not(target_family = "wasm"))]
mod wit_bindings;
use rewrite::Rewrite;
use serde_json::json;
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(not(target_family = "wasm"))]
mod package;
#[cfg(not(target_family = "wasm"))]
use package::shiki_files;

#[derive(Clone)]
struct Package {
    src: PathBuf,
    deps: BTreeMap<String, usize>,
    snapshot: Option<BTreeMap<String, String>>,
    #[cfg(not(target_family = "wasm"))]
    registry: bool,
}
struct Project {
    entry: PathBuf,
    packages: Vec<Package>,
    /// The generated entry of a directory without shiki.toml, which imports
    /// every module in it.
    source: Option<String>,
    /// A single file run on its own, outside any package it may sit in.
    #[cfg(not(target_family = "wasm"))]
    loose: bool,
    /// The modules of the entry's package that `check` and `test` load
    /// besides those its imports reach.
    extra: Vec<String>,
    /// The generated modules of `--wit` (ADR 0364) by path. They have no file,
    /// and nothing else supplies a module below `wit`.
    generated: std::cell::OnceCell<BTreeMap<String, String>>,
    /// Per-rule lint severities from `[lint]` in `shiki.toml`.
    #[cfg(not(target_family = "wasm"))]
    lint: package::LintConfig,
    /// Structured non-fatal warnings collected while validating manifests.
    #[cfg(not(target_family = "wasm"))]
    warnings: Vec<package::ManifestWarning>,
}
impl Project {
    fn file(path: &str) -> Self {
        let entry = PathBuf::from(path);
        let src = entry.parent().unwrap_or(Path::new(".")).to_owned();
        Self {
            entry,
            packages: vec![Package {
                src,
                deps: BTreeMap::new(),
                snapshot: None,
                #[cfg(not(target_family = "wasm"))]
                registry: false,
            }],
            source: None,
            #[cfg(not(target_family = "wasm"))]
            loose: true,
            extra: vec![],
            generated: Default::default(),
            #[cfg(not(target_family = "wasm"))]
            lint: package::LintConfig::default(),
            #[cfg(not(target_family = "wasm"))]
            warnings: vec![],
        }
    }

    /// A directory without shiki.toml: `check`, `prove` and `test` cover
    /// every `.shiki` file below it, each imported as a module named by its
    /// path from the module root (`tests/account/deposit.shiki` is
    /// `account.deposit` when the root is `tests/`).
    #[cfg(not(target_family = "wasm"))]
    fn directory(mut self, cmd: &str) -> Result<Self, package::Error> {
        let dir = &self.entry;
        let error = |file: &Path, message: &str| package::Error {
            file: file.to_owned(),
            message: message.to_owned(),
            mandatory: false,
        };
        if !matches!(cmd, "check" | "test" | "bench" | "prove" | "policy") {
            return Err(error(dir, "directory has no shiki.toml; pass a file"));
        }
        let mut source = String::new();
        let entry = &mut self.packages[0];
        if self.loose {
            entry.src.clone_from(dir);
        }
        // A selected module can itself be named after the package or a
        // dependency. Qualify generated imports through a free local alias.
        let prefix = if entry.deps.is_empty() {
            String::new()
        } else {
            let alias = package::tests_mount(&entry.src, &entry.deps);
            entry.deps.insert(alias.clone(), 0);
            format!("{alias}.")
        };
        for (i, file) in package::shiki_files(dir).iter().enumerate() {
            let Some(module) = package::module_name(&entry.src, file) else {
                return Err(error(
                    file,
                    "the file name is not a module name; rename it or pass the file",
                ));
            };
            source.push_str(&format!("import {prefix}{module} as module{i}\n"));
        }
        if source.is_empty() {
            return Err(error(
                dir,
                "directory has no shiki.toml and no .shiki files",
            ));
        }
        self.entry.push("(directory)");
        self.source = Some(source);
        self.loose = false;
        Ok(self)
    }
    /// The files that `shiki test --watch` polls after a run, each with the
    /// text the run read from it. A source of a locked dependency comes from
    /// the snapshot taken when the project was resolved, so it and the
    /// manifests are compared with the disk instead.
    #[cfg(not(target_family = "wasm"))]
    fn watched(
        &self,
        sources: &[(String, String)],
        package: bool,
    ) -> Vec<(PathBuf, Option<String>)> {
        let mut files: Vec<(PathBuf, Option<String>)> = sources
            .iter()
            .enumerate()
            .filter_map(|(i, (path, text))| {
                let path = PathBuf::from(path);
                // A generated entry (a directory's, or the root that runs a
                // package's tests/) has no file. The package's own entry
                // file, read as a module under the same path, is watched.
                if self.source.is_some() && i == 0 {
                    return None;
                }
                if self
                    .packages
                    .iter()
                    .any(|p| p.registry && path.starts_with(&p.src))
                {
                    return None;
                }
                let snapshot = self
                    .packages
                    .iter()
                    .any(|p| p.snapshot.is_some() && path.starts_with(&p.src));
                Some((path, (!snapshot).then(|| text.clone())))
            })
            .collect();
        if package {
            for p in self.packages.iter().filter(|p| !p.registry) {
                if let Some(root) = p.src.parent() {
                    files.push((root.join("shiki.toml"), None));
                }
            }
            if let Some(root) = self.packages[0].src.parent() {
                let lock = root.join("shiki.lock");
                if lock.is_file() {
                    files.push((lock, None));
                }
            }
        }
        files
    }

    /// Spell linked dependency paths (`#1.lib.f`, `#1.math.f`) in a message
    /// with the alias the dependent uses (`plib.f`, `plib.math.f`).
    fn user_names(&self, message: &str) -> String {
        let alias = |id: usize| {
            self.packages
                .iter()
                .find_map(|p| p.deps.iter().find(|(_, d)| **d == id).map(|(a, _)| a))
        };
        let message = bindings::user_names(message)
            .replace("#local.std.", "std.")
            .replace("#local::std::", "std::");
        let mut out = String::with_capacity(message.len());
        let mut rest = message.as_str();
        while let Some(at) = rest.find('#') {
            out.push_str(&rest[..at]);
            let tail = &rest[at + 1..];
            let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
            let linked = digits > 0 && tail[digits..].starts_with('.');
            let id = tail[..digits].parse().ok().filter(|_| linked);
            match id.and_then(|id| Some((id, alias(id)?))) {
                Some((id, name)) => {
                    out.push_str(name);
                    let module = &tail[digits..];
                    // `import plib` names the dependency's lib module, but
                    // `import plib.lib.sub` one below the directory `lib`.
                    rest = match module.strip_prefix(".lib") {
                        Some(after)
                            if after.is_empty()
                                || after.starts_with([':', '\''])
                                || after.starts_with('.') && !self.below_lib(id, after) =>
                        {
                            after
                        }
                        _ => module,
                    };
                }
                None => {
                    out.push('#');
                    rest = tail;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// Whether `.a.b.C` after a linked `lib` starts with the rest of a module
    /// path, `lib.a` or `lib.a.b`. Otherwise it is an item of the lib module.
    fn below_lib(&self, package: usize, after: &str) -> bool {
        let package = &self.packages[package];
        // Read the directories, as some file systems ignore the case of a
        // name: `lib/count.shiki` is not a module `lib.Count`.
        let listed = |dir: &Path, name: &str| {
            fs::read_dir(dir).is_ok_and(|mut entries| {
                entries.any(|e| e.is_ok_and(|e| e.file_name().to_str() == Some(name)))
            })
        };
        let mut key = "lib".to_owned();
        let mut dir = package.src.join("lib");
        for part in after[1..].split('.') {
            let end = part.find(|c: char| c != '_' && !c.is_alphanumeric());
            let name = &part[..end.unwrap_or(part.len())];
            let file = format!("{name}.shiki");
            let found = match &package.snapshot {
                Some(files) => files.contains_key(&format!("{key}/{file}")),
                None => listed(&dir, &file),
            };
            if found {
                return true;
            }
            if end.is_some() || package.snapshot.is_none() && !listed(&dir, name) {
                return false;
            }
            key = format!("{key}/{name}");
            dir.push(name);
        }
        false
    }

    /// The generated modules, if `module` of `package` can only be one of them.
    /// They belong to the root package. `import help.wit.util` still leads to
    /// a file of the dependency `help`.
    fn generated(&self, package: usize, module: &str) -> Option<&BTreeMap<String, String>> {
        let generated = self.generated.get();
        generated.filter(|_| package == 0 && module.starts_with("wit."))
    }

    fn module_file(&self, package: usize, module: &str) -> PathBuf {
        if self.generated(package, module).is_some() {
            return PathBuf::from(module.replace('.', "/")).with_extension("shiki");
        }
        self.packages[package]
            .src
            .join(module.replace('.', "/"))
            .with_extension("shiki")
    }

    fn read_module(
        &self,
        package: usize,
        module: &str,
        fallback: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<String> {
        self.read_module_origin(package, module, fallback)
            .map(|(text, _)| text)
    }

    /// Keep the loader's decision even for a byte-for-byte copy of a library.
    fn read_module_origin(
        &self,
        package: usize,
        module: &str,
        fallback: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<(String, bool)> {
        if let Some(generated) = self.generated(package, module) {
            let source = generated.get(module).cloned();
            return source
                .map(|text| (text, false))
                .ok_or_else(|| io::ErrorKind::NotFound.into());
        }
        let result = if let Some(sources) = &self.packages[package].snapshot {
            let key = format!("{}.shiki", module.replace('.', "/"));
            sources
                .get(&key)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, key))
        } else {
            fallback()
        };
        match result {
            Ok(text) => Ok((text, false)),
            Err(e) => {
                shiki_interpreter::with_standard_module(module, Err(e)).map(|text| (text, true))
            }
        }
    }

    /// The directory of the package's shiki.toml when the project is a
    /// package being built from its own sources.
    #[cfg(not(target_family = "wasm"))]
    fn package_root(&self) -> Option<PathBuf> {
        if self.loose || self.source.is_some() || self.packages[0].snapshot.is_some() {
            return None;
        }
        let root = self.packages[0].src.parent()?;
        root.join("shiki.toml").is_file().then(|| root.to_owned())
    }

    /// A missing module, said with the file that was looked for and, in a
    /// package, the dependency an `a.b` import may have meant.
    fn not_found(&self, package: usize, module: &str, path: &Path, e: io::Error) -> io::Error {
        if e.kind() != io::ErrorKind::NotFound {
            return e;
        }
        let looked = if self.packages[package].snapshot.is_some() {
            format!("{} in the locked package sources", module.replace('.', "/"))
        } else {
            path.display().to_string()
        };
        let mut message = format!("no module file; looked for {looked}");
        if let Some(hint) = self.own_module_hint(package, module) {
            message.push_str(&hint);
        } else if module.starts_with("std.") {
            message.push_str(", and the standard library has no such module");
        } else if let Some((prefix, _)) = module.split_once('.')
            && self.packages[package]
                .src
                .parent()
                .is_some_and(|root| root.join("shiki.toml").is_file())
        {
            message.push_str(&format!(
                ", and '{prefix}' is not a dependency in shiki.toml (add it with shiki add {prefix} --path DIR)"
            ));
        }
        io::Error::new(io::ErrorKind::NotFound, message)
    }

    fn resolve(&self, from: usize, import: &str) -> (usize, String) {
        // Every package names them without a prefix.
        if self.generated(0, import).is_some() {
            return (0, import.into());
        }
        let (prefix, module) = import.split_once('.').unwrap_or((import, "lib"));
        match self.packages[from].deps.get(prefix) {
            Some(&dep) => (dep, module.into()),
            // A bundled module has a single identity across the package graph.
            // Otherwise nominal types and prelude intrinsics in dependencies
            // acquire package-local names (e.g. science.std.csv.Options).
            None if from != 0 && shiki_interpreter::standard_module(import).is_some() => {
                let key = format!("{}.shiki", import.replace('.', "/"));
                let overridden = [from, 0].into_iter().any(|id| {
                    let package = &self.packages[id];
                    match &package.snapshot {
                        Some(files) => files.contains_key(&key),
                        None => package.src.join(&key).try_exists().unwrap_or(true),
                    }
                });
                (if overridden { from } else { 0 }, import.into())
            }
            None => (from, import.into()),
        }
    }

    fn own_module_hint(&self, package: usize, module: &str) -> Option<String> {
        let from = &self.packages[package];
        let deps = from.deps.iter();
        imports::own_module_hint(
            &from.src,
            deps.map(|(alias, &id)| (alias.as_str(), self.packages[id].src.as_path())),
            module,
        )
    }

    /// Point an import error at its cause. The linker and Stage 2 report a
    /// wrong `module` declaration at the import, which can be in a generated
    /// entry without a file, and Stage 2 only says that a module is missing.
    fn explain_import(&self, d: &mut Diagnostic, sources: &mut Vec<(String, String)>) {
        if d.code != "SHK-I002" {
            return;
        }
        let Some((site, text)) = sources.get(d.span.file) else {
            return;
        };
        let sources_of = self.packages.iter().map(|p| p.src.as_path());
        let package = test_report::innermost(site, sources_of).unwrap_or(0);
        if let Some(local) = imports::mismatched(&d.message) {
            let wrong = |id: usize| {
                let path = self.module_file(id, local);
                let text = self
                    .read_module(id, local, || fs::read_to_string(&path))
                    .ok()?;
                let (name, range) = imports::declared_module(&text)?;
                (name != local).then(|| (path.display().to_string(), text, range))
            };
            // `check` and `test` also load the modules that no file imports.
            // The linker reports those at the start of the entry.
            let found = imports::parse_imports(text)
                .unwrap_or_default()
                .into_iter()
                .map(|import| self.resolve(package, &import.path))
                .filter(|(_, module)| module == local)
                .find_map(|(id, _)| wrong(id))
                .or_else(|| {
                    (0..self.packages.len())
                        .filter(|&id| self.own(id))
                        .find_map(wrong)
                });
            if let Some((path, text, range)) = found {
                let file = sources
                    .iter()
                    .position(|(name, _)| *name == path)
                    .unwrap_or_else(|| {
                        sources.push((path, text));
                        sources.len() - 1
                    });
                d.span = Span {
                    file,
                    start: range.start,
                    end: range.end,
                };
            }
        } else if let Some(import) = d
            .message
            .strip_prefix("cannot import '")
            .and_then(|m| m.strip_suffix("': not found"))
            && let Some(hint) = self.own_module_hint(package, import)
        {
            d.message.push_str(&hint);
        }
    }

    /// Whether the package `id` is the selected one rather than a dependency.
    fn own(&self, id: usize) -> bool {
        // The integration tests are a package of their own beside `src/`.
        let root = self.packages[0].src.parent();
        id == 0 || root.is_some_and(|root| self.packages[id].src == root.join("tests"))
    }

    /// Whether `test` runs the tests of `file`: those of the selected package,
    /// including its `tests/`, but not those of a dependency.
    fn owns(&self, file: &str) -> bool {
        let packages = self.packages.iter().enumerate();
        test_report::owned(
            file,
            packages.map(|(id, p)| (p.src.as_path(), self.own(id))),
        )
    }

    /// The key of the entry for `resolve.load_with`. It carries the
    /// dependency edges of every package, without which the resolver compares
    /// imports with keys as text. The root package has the empty id, including
    /// for back edges.
    fn entry_key(&self) -> String {
        let owner = |id: usize| match id {
            0 => String::new(),
            _ => id.to_string(),
        };
        let mut edges = Vec::new();
        for (from, package) in self.packages.iter().enumerate() {
            for (alias, &to) in &package.deps {
                edges.push(format!("{}:{alias}={}", owner(from), owner(to)));
            }
        }
        if edges.is_empty() {
            "@".into()
        } else {
            format!("@\0{}", edges.join(","))
        }
    }

    /// The one key of `module` of package `id`, however its importers spell
    /// it. A direct dependency goes by its alias in the root package. No
    /// source can write the `#id` of any other package, which `user_names`
    /// turns into an alias.
    #[cfg(not(target_family = "wasm"))]
    fn module_key(&self, id: usize, module: &str) -> String {
        if id == 0 {
            return module.to_owned();
        }
        let path = match self.packages[0].deps.iter().rfind(|(_, to)| **to == id) {
            Some((alias, _)) if module == "lib" => alias.clone(),
            Some((alias, _)) => format!("{alias}.{module}"),
            None => format!("#{id}.{module}"),
        };
        format!("{path}\0{module}#{id}")
    }
}

const DIAGNOSTIC_SCHEMA: u32 = 1;
const CAPABILITIES: &str = include_str!("../../../capabilities.json");

#[derive(Clone, Default)]
struct RunInput {
    #[cfg(not(target_family = "wasm"))]
    profile_loops: bool,
    #[cfg(not(target_family = "wasm"))]
    release: bool,
    #[cfg(not(target_family = "wasm"))]
    minify: bool,
    #[cfg(not(target_family = "wasm"))]
    args: Vec<String>,
    #[cfg(not(target_family = "wasm"))]
    stdin: bool,
}

/// The weakest evidence `--proof-terms` accepts for an obligation (ADR 0095).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Trust {
    /// Only the arithmetic kernel's own certificates (ADR 0052).
    #[default]
    Kernel,
    /// Also Lean-checked statements and independently replayed solver proofs.
    Checked,
    /// Also unsat answers of the selected solvers.
    Solver,
}

#[derive(Clone, Default)]
struct ProofOptions {
    strict: bool,
    terms: bool,
    lean: bool,
    emit: bool,
    replay: Option<String>,
    trust: Trust,
    trust_set: bool,
    /// Solvers asked for solver-trusted answers; all available must agree.
    solvers: Option<Vec<String>>,
}

/// Whether an error message reports a reader that closed its end of the
/// pipe, as `shiki doc FILE | head -1` does.
fn broken_pipe(message: &str) -> bool {
    message.contains("Broken pipe") || message.contains("os error 32") || message.contains("EPIPE")
}

mod host_source;
mod origin;
use origin::Origin;
static NO_DBG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
#[cfg(not(target_family = "wasm"))]
static CURRENT_COMMAND: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[cfg(not(target_family = "wasm"))]
fn current_command() -> &'static str {
    CURRENT_COMMAND.get().map_or("host", String::as_str)
}

fn main() -> ExitCode {
    #[cfg(not(target_family = "wasm"))]
    pipeline::process_started();
    // Like other filters, stop quietly with status 0 once the reader of
    // stdout goes away: `println!` panics on EPIPE because Rust ignores
    // SIGPIPE, and every command prints through it.
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("");
        if message.starts_with("failed printing to std") && broken_pipe(message) {
            pipeline::route::flush();
            std::process::exit(0);
        }
        default(info);
    }));
    // A build that decided its route but published nothing is written here.
    let command = || {
        let code = command();
        pipeline::route::flush();
        code
    };
    // Deep recursion and deeply nested values (up to the limits of ADR
    // 0117) need more than the 8 MiB main stack. The reservation is
    // virtual: pages are committed only when used.
    #[cfg(not(target_family = "wasm"))]
    {
        let thread = std::thread::Builder::new()
            .stack_size(1 << 30)
            .spawn(command);
        match thread.map(std::thread::JoinHandle::join) {
            Ok(Ok(code)) => code,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(_) => command(),
        }
    }
    #[cfg(target_family = "wasm")]
    command()
}

/// `shiki -h`, `shiki --help`, `shiki help [COMMAND | --all]`, and
/// `shiki COMMAND --help` (or `-h`) before any `--`: every command answers
/// from the structured metadata table in `help.rs`.
fn help(args: &[String]) -> Option<ExitCode> {
    let asked = |rest: &[String]| {
        rest.iter()
            .take_while(|a| *a != "--")
            .any(|a| a == "-h" || a == "--help")
    };
    let cmd = match args {
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{}", help::render_overview());
            return Some(ExitCode::SUCCESS);
        }
        [flag, extra, ..] if flag == "-h" || flag == "--help" => {
            return Some(usage_error(&format!(
                "unexpected argument '{extra}' after '{flag}'"
            )));
        }
        [first, rest @ ..] if first == "help" => match rest {
            [] => {
                println!("{}", help::render_overview());
                return Some(ExitCode::SUCCESS);
            }
            [flag] if flag == "--all" => {
                println!("{}", help::render_all());
                return Some(ExitCode::SUCCESS);
            }
            [flag] if flag == "-h" || flag == "--help" => "help",
            [cmd] => cmd.as_str(),
            _ => return Some(usage_error("usage: shiki help [COMMAND | --all]")),
        },
        [first, rest @ ..] if help::is_command(first) && asked(rest) => first.as_str(),
        [first, rest @ ..] if !first.starts_with('-') && asked(rest) => {
            let hint = shiki_syntax::suggest::did_you_mean(first, help::COMMANDS.iter().copied());
            return Some(usage_error(&format!("unknown command '{first}'{hint}")));
        }
        _ => return None,
    };
    match help::render_command(cmd) {
        Some(text) => {
            println!("{text}");
            Some(ExitCode::SUCCESS)
        }
        None => {
            let hint = shiki_syntax::suggest::did_you_mean(cmd, help::COMMANDS.iter().copied());
            Some(usage_error(&format!("unknown command '{cmd}'{hint}")))
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) use shiki_compiler::json_capture;

#[cfg(not(target_family = "wasm"))]
pub(crate) fn emit_build_json(value: serde_json::Value) {
    if !json_capture::push_artifact(value.clone()) {
        println!("{value}");
    }
}

#[cfg(not(target_family = "wasm"))]
const WORKSPACE_COMMANDS: &str = "--workspace and -p/--package are supported by fmt, check, lint, test, doc, and build; run supports -p/--package with one member";

/// `shiki run -p MEMBER` is `shiki run DIR` of that member. A program has one
/// standard output and one exit code, so `run` never takes several members.
/// Rewriting the arguments gives every target, option and argument after `--`
/// the behavior it has for a directory.
#[cfg(not(target_family = "wasm"))]
fn select_run_member(argv: &mut Vec<String>) -> Option<ExitCode> {
    if argv.first().is_none_or(|cmd| cmd != "run") {
        return None;
    }
    let end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    let json = argv[..end].iter().any(|a| a == "--format=json")
        || argv[..end].windows(2).any(|w| w == ["--format", "json"]);
    let mut flags = argv[1..end].iter().peekable();
    let mut kept = vec!["run".to_owned()];
    let (mut requested, mut workspace, mut base) = (vec![], false, None);
    while let Some(arg) = flags.next() {
        let selector = match arg.split_once('=') {
            Some(("-p" | "--package", value)) => Some(value.to_owned()),
            _ if arg == "-p" || arg == "--package" => match flags.next() {
                Some(value) => Some(value.clone()),
                None => {
                    return Some(usage_error_maybe_json(
                        &format!("missing value for '{arg}'"),
                        json,
                    ));
                }
            },
            _ => None,
        };
        if let Some(selector) = selector {
            match package::workspace::parse_package_selector(&selector) {
                Ok(names) => requested.extend(names),
                Err(message) => return Some(usage_error_maybe_json(&message, json)),
            }
        } else if arg == "--workspace" {
            workspace = true;
        } else if shiki_compiler::incremental::takes_value(arg) && !arg.contains('=') {
            kept.push(arg.clone());
            kept.extend(flags.next().cloned());
        } else if !arg.starts_with('-') && base.is_none() {
            base = Some(PathBuf::from(arg));
        } else {
            kept.push(arg.clone());
        }
    }
    if !workspace && requested.is_empty() {
        return None;
    }
    let one = "shiki run executes one workspace member; select it with -p/--package NAME";
    if workspace || requested.len() > 1 {
        return Some(usage_error_maybe_json(one, json));
    }
    if base.as_ref().is_some_and(|path| !path.is_dir()) {
        return Some(usage_error_maybe_json(
            "--workspace and -p/--package cannot be combined with a file path",
            json,
        ));
    }
    let ws = match package::workspace::find_root(base.as_deref()) {
        Ok(Some(root)) => package::workspace::Workspace::load(&root),
        Ok(None) => {
            return Some(usage_error_maybe_json(
                "no [workspace] found in shiki.toml; --workspace and -p/--package require a workspace",
                json,
            ));
        }
        Err(e) => Err(e),
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(e) => return Some(package_error(e, json)),
    };
    let member = match ws.select(&requested).as_deref() {
        Ok([member]) => member.dir.to_string_lossy().into_owned(),
        Ok(_) => return Some(usage_error_maybe_json(one, json)),
        Err(message) => return Some(usage_error_maybe_json(message, json)),
    };
    package::emit_warnings(&ws.warnings, json);
    kept.push(member);
    kept.extend(argv.drain(end..));
    *argv = kept;
    None
}

/// Reject `--workspace` / `-p` / `--package` uniformly with exit code 2 on
/// unsupported subcommands before any early subcommand dispatch (`plot`,
/// `wit-bindings`, `development`, `logic`, `assist`, etc.), while preserving
/// `shiki add --package` and all arguments after `--`.
#[cfg(not(target_family = "wasm"))]
fn reject_unsupported_workspace_flags(argv: &[String]) -> Option<ExitCode> {
    let cmd = argv.first()?.as_str();
    if matches!(cmd, "fmt" | "check" | "lint" | "test" | "doc" | "build")
        || frontend::is_internal_stage2_command(cmd)
    {
        return None;
    }
    let before_sep = argv[1..].split(|a| a == "--").next()?;
    let json = before_sep.iter().any(|a| a == "--format=json")
        || before_sep.windows(2).any(|w| w == ["--format", "json"]);
    let mut i = 0;
    while i < before_sep.len() {
        let arg = before_sep[i].as_str();
        let is_ws_flag = arg == "--workspace"
            || arg == "-p"
            || arg.starts_with("-p=")
            || (cmd != "add" && (arg == "--package" || arg.starts_with("--package=")));
        if is_ws_flag {
            let msg = WORKSPACE_COMMANDS;
            if cmd == "cache" {
                return Some(cache::usage_error(msg, cache::wants_json(before_sep)));
            }
            if cmd == "policy" {
                return Some(policy_cli::usage_error(
                    msg,
                    policy_cli::wants_json(before_sep),
                ));
            }
            return Some(usage_error_maybe_json(msg, json));
        }
        if shiki_compiler::incremental::takes_value(arg) && !arg.contains('=') {
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

fn command() -> ExitCode {
    #[cfg(any(target_os = "wasi", not(target_family = "wasm")))]
    if let Some(code) = bundle::start() {
        return code;
    }
    let mut argv = env::args().skip(1).collect::<Vec<_>>();
    if let Some(i) = argv
        .iter()
        .take_while(|s| *s != "--")
        .position(|s| s == "--frontend")
    {
        if argv.get(i + 1).map(String::as_str) != Some("stage0") {
            let guide_json =
                argv.first().map(String::as_str) == Some("guide") && guide::wants_json(&argv[1..]);
            return guide::usage_error("expected --frontend stage0", guide_json);
        }
        argv.drain(i..i + 2);
    }
    if let Some(code) = help(&argv) {
        return code;
    }
    if let [cmd, rest @ ..] = argv.as_slice()
        && cmd == "guide"
    {
        return guide::command(rest);
    }
    #[cfg(not(target_family = "wasm"))]
    if let [cmd, rest @ ..] = argv.as_slice()
        && cmd == "wasm-gc-bundle"
    {
        return backend::wasmgc::deploy::command(rest);
    }
    #[cfg(not(target_family = "wasm"))]
    if let Some(cmd) = argv.first() {
        let _ = CURRENT_COMMAND.set(cmd.clone());
    }
    #[cfg(not(target_family = "wasm"))]
    {
        #[cfg(shiki_embedded_stage2)]
        shiki_compiler::compiler_host::register_embedded_stage2(frontend::embedded_entry);
        shiki_compiler::compiler_host::set_stage0_forced(frontend::primary() == "stage0");
        frontend::normalize(&mut argv);
        shiki_compiler::incremental::options(&mut argv);
    }
    if let Some(code) = invalid_target(&argv) {
        return code;
    }
    #[cfg(not(target_family = "wasm"))]
    if argv.first().is_some_and(|cmd| cmd == "show") {
        return show::command(&argv[1..]);
    }
    #[cfg(not(target_family = "wasm"))]
    if let Some(code) = select_run_member(&mut argv) {
        return code;
    }
    #[cfg(not(target_family = "wasm"))]
    if let Some(code) = reject_unsupported_workspace_flags(&argv) {
        return code;
    }
    #[cfg(not(target_family = "wasm"))]
    frontend::debug_options(&mut argv);
    #[cfg(not(target_family = "wasm"))]
    if let Some(code) = frontend::dispatch(&argv) {
        return code;
    }
    // The external driver takes the report on dispatch. The embedded
    // driver finishes it before a handoff. A pending report here means
    // there was no Stage 2 invocation (including watch and batch routes).
    #[cfg(not(target_family = "wasm"))]
    if shiki_compiler::incremental::report::enabled() {
        return usage_error_maybe_json(
            "--cache-report requires a single Stage 2 check, test or run and cannot be used with Stage 0, --watch, --all, --workspace or -p/--package",
            argv.windows(2).any(|w| w == ["--format", "json"]),
        );
    }
    if NO_DBG.get() == Some(&true)
        && let Some(i) = argv
            .iter()
            .take_while(|s| *s != "--")
            .position(|s| s == "--no-dbg")
    {
        argv.remove(i);
    }
    let mut args = argv.into_iter().peekable();
    #[cfg(not(target_family = "wasm"))]
    if args.peek().is_some_and(|arg| arg == "plot") {
        return plot_export::command(&args.skip(1).collect::<Vec<_>>());
    }
    #[cfg(not(target_family = "wasm"))]
    if args.peek().is_some_and(|arg| arg == "cache") {
        return cache::command(&args.skip(1).collect::<Vec<_>>());
    }
    #[cfg(not(target_family = "wasm"))]
    if args.peek().is_some_and(|arg| arg == "policy") {
        return policy_cli::command(&args.skip(1).collect::<Vec<_>>());
    }
    #[cfg(not(target_family = "wasm"))]
    if args.peek().is_some_and(|arg| arg == "wit-bindings") {
        return wit_bindings::command(&args.skip(1).collect::<Vec<_>>());
    }
    #[cfg(not(target_family = "wasm"))]
    if args.peek().is_some_and(|a| {
        matches!(
            a.as_str(),
            "lint" | "doc" | "bench" | "debug" | "fuzz" | "explain"
        )
    }) {
        return development::command(args);
    }
    #[cfg(not(target_family = "wasm"))]
    if args
        .peek()
        .is_some_and(|a| matches!(a.as_str(), "kernel" | "model"))
    {
        return logic::command(&args.collect::<Vec<_>>());
    }
    #[cfg(not(target_family = "wasm"))]
    if args
        .peek()
        .is_some_and(|arg| matches!(arg.as_str(), "inspect" | "patch" | "notebook" | "mcp"))
    {
        return assist::command(&args.collect::<Vec<_>>());
    }
    if args.peek().is_some_and(|arg| arg == "fmt") {
        return fmt::command(&args.skip(1).collect::<Vec<_>>());
    }
    #[cfg(not(target_family = "wasm"))]
    let mut input = RunInput::default();
    #[cfg(target_family = "wasm")]
    let input = RunInput::default();
    let mut positional = vec![];
    let mut json = false;
    let mut show_version = false;
    let mut verbose = false;
    let mut version_json = false;
    let mut timeout = None;
    let mut seed = None;
    #[cfg(not(target_family = "wasm"))]
    let mut policy_file: Option<String> = None;
    #[cfg(target_family = "wasm")]
    let policy_file: Option<String> = None;
    #[cfg(not(target_family = "wasm"))]
    let mut opts = package::Options::default();
    #[cfg(not(target_family = "wasm"))]
    let mut workspace = false;
    #[cfg(not(target_family = "wasm"))]
    let mut ws_packages: Vec<String> = Vec::new();
    let mut profile = None;
    let mut proof = ProofOptions::default();
    let mut all = false;
    let mut explain = false;
    #[cfg(not(target_family = "wasm"))]
    let mut webgpu = false;
    let mut tests = testing::Options::default();
    let (mut target, mut bindings, mut output) = (None, None, None);
    let (mut wit, mut world): (Option<String>, Option<String>) = (None, None);
    let mut pipeline_flag: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            #[cfg(not(target_family = "wasm"))]
            "--" if positional.first().is_some_and(|cmd| cmd == "run") => {
                input.args = args.collect();
                if !matches!(
                    target.as_deref(),
                    None | Some("interpreter" | "js" | "native" | "wasip2")
                ) {
                    return usage_error(
                        "program arguments after -- are only supported by the interpreter, js, native and wasip2 targets",
                    );
                }
                break;
            }
            #[cfg(not(target_family = "wasm"))]
            "--emit" if pipeline::native_stage2_handoff() => {
                // Stage 2 validated this mode. Keep object intent through rechecking.
                args.next();
            }
            #[cfg(not(target_family = "wasm"))]
            "--stdin" if !input.stdin => input.stdin = true,
            #[cfg(not(target_family = "wasm"))]
            "--locked" if !opts.locked => opts.locked = true,
            #[cfg(not(target_family = "wasm"))]
            "--offline" if !opts.offline => opts.offline = true,
            #[cfg(not(target_family = "wasm"))]
            "--registry" if opts.registry.is_none() => {
                let Some(path) = args.next().filter(|p| !p.is_empty() && !p.starts_with('-'))
                else {
                    return usage();
                };
                opts.registry = Some(PathBuf::from(path));
            }
            #[cfg(not(target_family = "wasm"))]
            "--package" | "--version" | "--git" | "--tag" | "--rev" | "--branch" | "--subdir"
                if positional.first().is_some_and(|cmd| cmd == "add") =>
            {
                positional.push(arg)
            }
            #[cfg(not(target_family = "wasm"))]
            "--workspace" => workspace = true,
            #[cfg(not(target_family = "wasm"))]
            "-p" | "--package" => {
                let Some(val) = args.next() else {
                    return usage_error(&format!("missing value for '{arg}'"));
                };
                match package::workspace::parse_package_selector(&val) {
                    Ok(mut names) => ws_packages.append(&mut names),
                    Err(msg) => return usage_error(&msg),
                }
            }
            #[cfg(not(target_family = "wasm"))]
            s if s.starts_with("--package=") || s.starts_with("-p=") => {
                let val = s.split_once('=').unwrap().1;
                match package::workspace::parse_package_selector(val) {
                    Ok(mut names) => ws_packages.append(&mut names),
                    Err(msg) => return usage_error(&msg),
                }
            }
            #[cfg(not(target_family = "wasm"))]
            "--against" if positional.first().is_some_and(|cmd| cmd == "compat") => {
                positional.push(arg)
            }
            #[cfg(not(target_family = "wasm"))]
            "--metadata" | "--compatible" if positional.first().is_some_and(|cmd| cmd == "abi") => {
                positional.push(arg)
            }
            #[cfg(not(target_family = "wasm"))]
            "--policy" if policy_file.is_none() => {
                let Some(file) = args.next() else {
                    return usage();
                };
                policy_file = Some(file);
            }
            "--seed" if seed.is_none() => {
                let Some(s) = args.next().and_then(|x| x.parse::<u64>().ok()) else {
                    return usage();
                };
                seed = Some(s);
            }
            "--timeout-ms" if timeout.is_none() => {
                let Some(ms) = args.next().and_then(|v| v.parse::<u32>().ok()) else {
                    return usage();
                };
                timeout = Some(ms);
            }
            "--all" if !all => all = true,
            "--filter" if tests.filter.is_none() => {
                let Some(text) = args.next().filter(|t| !t.is_empty()) else {
                    return usage();
                };
                tests.filter = Some(text);
            }
            "-u" | "--update-snapshots" if !tests.update => tests.update = true,
            "--list" if !tests.list => tests.list = true,
            "--no-capture" if !tests.no_capture => tests.no_capture = true,
            "--junit" if tests.junit.is_none() => {
                let Some(path) = args.next().filter(|p| !p.is_empty() && !p.starts_with('-'))
                else {
                    return usage();
                };
                tests.junit = Some(PathBuf::from(path));
            }
            #[cfg(not(target_family = "wasm"))]
            "--failed" if !tests.failed => tests.failed = true,
            #[cfg(not(target_family = "wasm"))]
            "--watch" if !tests.watch => tests.watch = true,
            #[cfg(not(target_family = "wasm"))]
            "--coverage-lcov" if tests.lcov.is_none() => {
                let Some(path) = args.next().filter(|p| !p.is_empty() && !p.starts_with('-'))
                else {
                    return usage();
                };
                tests.lcov = Some(PathBuf::from(path));
            }
            #[cfg(not(target_family = "wasm"))]
            "--release" if !input.release => input.release = true,
            #[cfg(not(target_family = "wasm"))]
            "--minify" if !input.minify => input.minify = true,
            "--explain" if !explain => explain = true,
            #[cfg(not(target_family = "wasm"))]
            "--webgpu" if !webgpu => webgpu = true,
            "--profile" if profile.is_none() => {
                const PROFILES: &[&str] = &["typed", "checked", "verified", "strict"];
                match args.next() {
                    Some(value) if PROFILES.contains(&value.as_str()) => profile = Some(value),
                    value => return invalid_value("--profile", value.as_deref(), PROFILES),
                }
            }
            "--proof-terms" if !proof.terms => proof.terms = true,
            "--emit-lean" if !proof.lean => proof.lean = true,
            "--trust" if !proof.trust_set => {
                const LEVELS: &[&str] = &["kernel", "checked", "solver"];
                proof.trust = match args.next().as_deref() {
                    Some("kernel") => Trust::Kernel,
                    Some("checked") => Trust::Checked,
                    Some("solver") => Trust::Solver,
                    value => return invalid_value("--trust", value, LEVELS),
                };
                proof.trust_set = true;
            }
            "--solver" if proof.solvers.is_none() => {
                const SOLVERS: &[&str] = &["z3", "cvc5", "z3,cvc5"];
                match args.next() {
                    Some(value)
                        if !value.is_empty()
                            && value.split(',').all(|s| matches!(s, "z3" | "cvc5"))
                            && value.split(',').count()
                                == value
                                    .split(',')
                                    .collect::<std::collections::BTreeSet<_>>()
                                    .len() =>
                    {
                        proof.solvers = Some(value.split(',').map(str::to_owned).collect());
                    }
                    value => return invalid_value("--solver", value.as_deref(), SOLVERS),
                }
            }
            "--emit-certificate" if !proof.emit && proof.replay.is_none() => proof.emit = true,
            "--certificate" if !proof.emit && proof.replay.is_none() => {
                let Some(path) = args.next().filter(|p| !p.starts_with('-')) else {
                    return usage();
                };
                proof.replay = Some(path);
            }
            "--pipeline" if pipeline_flag.is_none() => match args.next() {
                Some(value) if pipeline::Requested::VALUES.contains(&value.as_str()) => {
                    pipeline_flag = Some(value)
                }
                value => {
                    return invalid_value(
                        "--pipeline",
                        value.as_deref(),
                        pipeline::Requested::VALUES,
                    );
                }
            },
            "--target" if target.is_none() => {
                let Some(t) = args.next().filter(|t| !t.starts_with('-')) else {
                    return usage();
                };
                target = Some(t);
            }
            "--bindings" if bindings.is_none() => {
                let Some(b) = args.next().filter(|b| !b.is_empty() && !b.starts_with('-')) else {
                    return usage();
                };
                bindings = Some(b);
            }
            "--wit" | "--world" => {
                let slot = if arg == "--wit" { &mut wit } else { &mut world };
                match args.next() {
                    Some(value) if !value.is_empty() && !value.starts_with('-') => {
                        if slot.replace(value).is_some() {
                            return usage_error(&format!("duplicate option '{arg}'"));
                        }
                    }
                    _ => return usage_error(&format!("missing value for '{arg}'")),
                }
            }
            "-o" if output.is_none() => {
                let Some(o) = args.next() else { return usage() };
                output = Some(o);
            }
            "--format" => match args.next() {
                Some(value) if value == "json" => json = true,
                value => return invalid_value("--format", value.as_deref(), &["json"]),
            },
            "--format=json" => json = true,
            #[cfg(not(target_family = "wasm"))]
            "--loops"
                if positional.first().is_some_and(|cmd| cmd == "profile")
                    && !input.profile_loops =>
            {
                input.profile_loops = true;
            }
            "-V" | "--version" if !show_version => show_version = true,
            "-v" | "--verbose" if !verbose => verbose = true,
            "--json" if !version_json => version_json = true,
            #[cfg(not(target_family = "wasm"))]
            "--stdio" if positional == ["lsp"] => continue,
            #[cfg(not(target_family = "wasm"))]
            "--lib" | "--path" => positional.push(arg),
            #[cfg(not(target_family = "wasm"))]
            "--name"
                if positional
                    .first()
                    .is_some_and(|cmd| cmd == "new" || cmd == "init") =>
            {
                positional.push(arg)
            }
            _ if arg.starts_with('-') => {
                let options = help::options();
                let hint = if options.contains(&arg.as_str()) {
                    String::new()
                } else {
                    shiki_syntax::suggest::did_you_mean(&arg, options.iter().copied())
                };
                return usage_error(&format!("unexpected option '{arg}'{hint}"));
            }
            _ => positional.push(arg),
        }
    }
    if show_version {
        let extra_flags = timeout.is_some()
            || seed.is_some()
            || policy_file.is_some()
            || profile.is_some()
            || proof.terms
            || proof.lean
            || proof.emit
            || proof.replay.is_some()
            || proof.trust_set
            || proof.solvers.is_some()
            || all
            || explain
            || tests.any()
            || target.is_some()
            || bindings.is_some()
            || output.is_some()
            || wit.is_some()
            || world.is_some()
            || pipeline_flag.is_some();
        #[cfg(not(target_family = "wasm"))]
        let extra_flags = extra_flags
            || input.stdin
            || input.release
            || input.minify
            || tests.watch
            || opts.locked
            || opts.offline
            || opts.registry.is_some();
        if !positional.is_empty() || extra_flags {
            return usage_error("usage: shiki --version [--verbose] [--format json|--json]");
        }
        if json || version_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&version_metadata()).unwrap()
            );
        } else if verbose {
            println!("shiki {}", env!("CARGO_PKG_VERSION"));
            println!("commit: {}", env!("SHIKI_GIT_COMMIT"));
            println!("stage2-embedded: {}", stage2_embedded());
            println!("primary-pipeline: {}", primary_pipeline());
            println!("target: {}", env!("SHIKI_TARGET"));
        } else {
            println!("shiki {}", env!("CARGO_PKG_VERSION"));
        }
        return ExitCode::SUCCESS;
    }
    if verbose {
        return usage_error("--verbose is only supported with --version");
    }
    if version_json {
        match positional.first() {
            Some(cmd) if help::accepts_format_json(cmd) => json = true,
            Some(cmd) if help::is_command(cmd) => {
                return usage_error(&format!("--json is not supported by shiki {cmd}"));
            }
            Some(_) => {}
            None => return usage_error("--json requires a command or --version"),
        }
    }
    #[cfg(not(target_family = "wasm"))]
    if input.stdin
        && (positional.first().is_none_or(|cmd| cmd != "run")
            || !matches!(target.as_deref(), None | Some("interpreter")))
    {
        return usage_error("--stdin is only supported by shiki run on the interpreter target");
    }
    let routed_command = matches!(
        (positional.first().map(String::as_str), target.as_deref()),
        (Some("run" | "build"), _) | (Some("test"), Some("jit")) | (Some("science"), Some("gpu"))
    );
    if pipeline_flag.is_some() && !routed_command {
        return usage_error(
            "--pipeline is only supported by shiki run, shiki build and shiki test --target jit",
        );
    }
    // ADR 0262: the flag wins over SHIKI_PIPELINE; both default to auto.
    if routed_command && let Err((option, value)) = pipeline::select(pipeline_flag.as_deref()) {
        return invalid_value(option, Some(&value), pipeline::Requested::VALUES);
    }
    if pipeline::requested() == pipeline::Requested::Legacy
        && let (Some(cmd), Some(target)) = (positional.first(), target.as_deref())
        && pipeline::core_only(cmd, target)
    {
        let entry = positional.get(1).unwrap_or(cmd);
        return report(entry, "", pipeline::reject_legacy(cmd, target), json);
    }
    // ADR 0364, section 1.
    if world.is_some() && wit.is_none() {
        return usage_error("--world requires --wit");
    }
    if wit.is_some()
        && (positional.first().is_none_or(|cmd| cmd != "build")
            || target.as_deref() != Some("component")
            || bindings.is_some())
    {
        return usage_error("--wit is only supported by shiki build --target component");
    }
    if bindings.is_some() && positional.first().is_none_or(|cmd| cmd != "build") {
        return usage_error("--bindings is only supported by shiki build");
    }
    #[cfg(not(target_family = "wasm"))]
    if input.release
        && (positional.first().is_none_or(|c| c != "build")
            || target.as_deref() != Some("native")
            || bindings.is_some())
    {
        return usage_error("--release requires shiki build --target native");
    }
    #[cfg(not(target_family = "wasm"))]
    if input.minify
        && (positional.first().is_none_or(|c| c != "build")
            || target.as_deref() != Some("js")
            || webgpu)
    {
        return usage_error("--minify requires shiki build --target js without --webgpu");
    }
    // --explain reports how native code is generated, so it needs that build.
    // A WASM module is generated the same way (ADR 0155).
    if explain
        && (positional.first().is_none_or(|cmd| cmd != "build")
            || !matches!(target.as_deref(), Some("native" | "wasm")))
    {
        return usage_error("--explain is only supported by shiki build --target native or wasm");
    }
    #[cfg(not(target_family = "wasm"))]
    if webgpu
        && (positional
            .first()
            .is_none_or(|cmd| !matches!(cmd.as_str(), "run" | "build"))
            || !matches!(target.as_deref(), Some("js" | "wasm-gc")))
    {
        return usage_error(
            "--webgpu is only supported by shiki run and shiki build with --target js or wasm-gc",
        );
    }
    // A native program takes its file grants from the policy (ADR 0183),
    // and native and WASI programs their random grant (ADR 0188).
    let first = positional.first().map(String::as_str);
    // shiki check takes it to check the Db calls (ADR 0210).
    // A component library embeds it (ADR 0364).
    if target.as_deref() == Some("wasm-gc") && policy_file.as_deref() == Some("") {
        return usage_error("expected --policy FILE");
    }
    #[cfg(not(target_family = "wasm"))]
    let wasmgc_policy = first == Some("run") && target.as_deref() == Some("wasm-gc") && !webgpu;
    #[cfg(target_family = "wasm")]
    let wasmgc_policy = false;
    if policy_file.is_some()
        && !wasmgc_policy
        && !(first == Some("build") && target.as_deref() == Some("component") && wit.is_some())
        && !matches!(
            (first, target.as_deref()),
            (Some("run" | "profile"), None | Some("interpreter" | "js"))
                | (Some("run"), Some("native" | "wasm"))
                | (Some("run" | "build"), Some("wasip2"))
                | (Some("check"), None)
                | (Some("test"), None)
        )
    {
        return usage_error(
            "--policy is only supported by shiki check, by shiki test on the interpreter, by shiki run and shiki profile on the interpreter and js targets, by shiki run --target native, wasm or wasm-gc, by shiki run or build --target wasip2, and by shiki build --target component with --wit",
        );
    }
    #[cfg(not(target_family = "wasm"))]
    if positional.first().is_some_and(|cmd| cmd == "update") {
        positional[0] = "lock".into();
    }
    #[cfg(not(target_family = "wasm"))]
    let project_only = {
        let flags = opts.offline || opts.locked || opts.registry.is_some();
        if flags
            && !matches!(
                positional.first().map(String::as_str),
                Some("check" | "run" | "test" | "build" | "prove" | "profile" | "sbom")
            )
            && !(matches!(
                positional.first().map(String::as_str),
                Some("lock" | "publish" | "mirror")
            ) && !opts.locked
                && !opts.offline)
            && !(positional.first().map(String::as_str) == Some("add") && !opts.locked)
        {
            return usage();
        }
        if opts.registry.is_none() && !opts.offline {
            opts.registry = env::var_os("SHIKI_REGISTRY")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
        }
        opts.json = json;
        flags
    };
    // Both typed and checked retain executable contracts. Only the proof
    // profiles dispatch to the verifier and require a solver for SMT goals.
    let verified = matches!(profile.as_deref(), Some("strict" | "verified"));
    proof.strict = profile.as_deref() == Some("strict");
    if profile.is_some()
        && !verified
        && !matches!(
            positional.first().map(String::as_str),
            Some("check" | "run" | "test" | "build")
        )
    {
        return usage();
    }
    if all && (verified || positional.first().is_none_or(|cmd| cmd != "check")) {
        return usage();
    }
    if tests.any() && positional.first().is_none_or(|cmd| cmd != "test") {
        return usage();
    }
    // --watch re-runs test, check and an interpreted run after each change.
    #[cfg(not(target_family = "wasm"))]
    if tests.watch
        && (!matches!(
            positional.first().map(String::as_str),
            Some("test" | "check" | "run")
        ) || !matches!(target.as_deref(), None | Some("interpreter"))
            || input.stdin)
    {
        return usage_error(
            "--watch is supported by shiki test, shiki check and shiki run on the interpreter",
        );
    }
    if verified {
        if positional
            .first()
            .is_none_or(|c| c != "check" && c != "prove")
        {
            return usage();
        }
        positional[0] = "prove".into();
    }
    #[cfg(not(target_family = "wasm"))]
    if (workspace || !ws_packages.is_empty())
        && !matches!(
            positional.first().map(String::as_str),
            Some("check" | "test" | "build")
        )
    {
        return usage_error_maybe_json(WORKSPACE_COMMANDS, json);
    }
    #[cfg(not(target_family = "wasm"))]
    if (workspace || !ws_packages.is_empty()) && tests.watch {
        return usage_error_maybe_json(
            "--watch is not supported with --workspace or -p/--package",
            json,
        );
    }
    if proof.lean && (!proof.terms || proof.emit || json)
        || proof.terms && proof.trust == Trust::Kernel && timeout.is_some()
        || (proof.trust_set || proof.solvers.is_some()) && !proof.terms
        || proof.solvers.is_some() && proof.trust == Trust::Kernel
    {
        return usage();
    }
    if (proof.emit || proof.terms || proof.replay.is_some())
        && positional.first().is_none_or(|c| c != "prove")
        || timeout.is_some()
            && !(positional.first().is_some_and(|c| c == "run")
                && target.as_deref() == Some("wasip2")
                && timeout != Some(0))
            && positional
                .first()
                .is_none_or(|c| c != "prove" && c != "test")
    {
        return usage();
    }
    // Like `@test(timeout_ms = 0)`, a zero test timeout is rejected. `prove`
    // keeps its own meaning of the option.
    if timeout == Some(0) && positional.first().is_some_and(|c| c == "test") {
        return usage_error("--timeout-ms for shiki test must be from 1 to 4294967295");
    }
    tests.timeout_ms = timeout;
    #[cfg(not(target_family = "wasm"))]
    if positional == ["science"] && output.is_none() {
        return match science(target.as_deref().unwrap_or("cpu"), seed.unwrap_or(42), json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(d) => report("science", "", d, json),
        };
    }
    if seed.is_some() {
        return usage();
    }
    if target.is_some()
        && !matches!(
            (positional.first().map(String::as_str), target.as_deref()),
            (Some("build" | "run"), _) | (Some("test"), Some("jit"))
        )
        || output.is_some() && positional.first().is_none_or(|c| c != "build")
    {
        return usage();
    }
    // The JIT runs machine code in this process (ADR 0274); it writes no
    // artifact and does not count coverage.
    if target.as_deref() == Some("jit") {
        if positional.first().is_some_and(|c| c == "build") {
            return usage_error(
                "--target jit runs in-process; use shiki run or shiki test --target jit, or build --target native",
            );
        }
        #[cfg(not(target_family = "wasm"))]
        if tests.lcov.is_some() {
            return usage_error("--coverage-lcov is not supported with --target jit");
        }
    }
    #[cfg(not(target_family = "wasm"))]
    if positional == ["lsp"] {
        return lsp::serve();
    }
    #[cfg(not(target_family = "wasm"))]
    if positional == ["repl"] {
        return repl::run();
    }
    if positional == ["doctor"] {
        let mut data: serde_json::Value =
            serde_json::from_str(CAPABILITIES).expect("capability manifest");
        #[cfg(not(target_family = "wasm"))]
        let tools = environment();
        #[cfg(target_family = "wasm")]
        let tools: Vec<serde_json::Value> = vec![];
        let stage0_warning = stage0_build_warning_for(stage2_embedded());
        let warnings: Vec<&str> = stage0_warning.into_iter().collect();
        if json {
            data["commit"] = json!(env!("SHIKI_GIT_COMMIT"));
            data["stage2Embedded"] = json!(stage2_embedded());
            #[cfg(not(target_family = "wasm"))]
            {
                data["primaryPipeline"] = json!(frontend::primary());
            }
            data["warnings"] = json!(warnings);
            data["environment"] = json!(tools);
            println!("{}", serde_json::to_string_pretty(&data).unwrap());
        } else {
            println!("shiki {} (interpreter)", env!("CARGO_PKG_VERSION"));
            println!("commit: {}", env!("SHIKI_GIT_COMMIT"));
            println!("stage2 embedded: {}", stage2_embedded());
            #[cfg(not(target_family = "wasm"))]
            println!("primary pipeline: {}", frontend::primary());
            if let Some(warning) = stage0_warning {
                println!("warning: {warning}");
            }
            for row in data["features"].as_array().unwrap() {
                println!("{}: {}", row[0].as_str().unwrap(), row[1].as_str().unwrap());
            }
            if !tools.is_empty() {
                println!("environment:");
            }
            for tool in &tools {
                println!(
                    "  {}: {} ({})",
                    tool["name"].as_str().unwrap(),
                    tool["status"].as_str().unwrap(),
                    tool["detail"].as_str().unwrap()
                );
            }
        }
        return ExitCode::SUCCESS;
    }
    // An explicit manifest selects the entire package, including tests/.
    #[cfg(not(target_family = "wasm"))]
    if let [cmd, path] = positional.as_mut_slice()
        && cmd == "test"
        && Path::new(path).ends_with("shiki.toml")
        && Path::new(path).is_file()
    {
        *path = Path::new(path)
            .parent()
            .and_then(Path::to_str)
            .filter(|parent| !parent.is_empty())
            .unwrap_or(".")
            .to_owned();
    }
    let args = positional.iter().map(String::as_str).collect::<Vec<_>>();
    #[cfg(not(target_family = "wasm"))]
    {
        if let ["compat", rest @ ..] = args.as_slice() {
            let baseline = match rest {
                [] => None,
                ["--against", file] if !file.starts_with('-') => Some(*file),
                _ => return usage(),
            };
            return match compat::run(baseline.map(Path::new)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(d) => report(baseline.unwrap_or("compat"), "", d, json),
            };
        }
        if let ["abi", rest @ ..] = args.as_slice() {
            return match backend::abi(rest) {
                Ok(()) => ExitCode::SUCCESS,
                Err(d) => report("abi", "", d, json),
            };
        }
        let action = match args.as_slice() {
            [cmd @ ("new" | "init"), rest @ ..] => {
                // Flags may come before or after the directory.
                let (mut dir, mut library, mut name) = (None, false, None);
                let mut rest = rest.iter();
                while let Some(arg) = rest.next() {
                    match *arg {
                        "--lib" if !library => library = true,
                        "--name" if name.is_none() => match rest.next() {
                            Some(value) if !value.starts_with('-') => name = Some(*value),
                            _ => return usage_error("--name expects a package name"),
                        },
                        _ if arg.starts_with('-') || dir.is_some() => {
                            return usage_error(&format!("unexpected argument '{arg}' for {cmd}"));
                        }
                        _ => dir = Some(*arg),
                    }
                }
                let init = *cmd == "init";
                let Some(dir) = dir.or(init.then_some(".")) else {
                    return usage_error("shiki new expects a directory");
                };
                Some(package::scaffold(Path::new(dir), init, library, name).map(|()| vec![]))
            }
            ["add", alias, "--path", dir] if !dir.starts_with('-') => Some(package::edit(
                alias,
                Some(Path::new(dir)),
                None,
                None,
                &opts,
            )),
            ["add", alias, "--version", req] => {
                Some(package::edit(alias, None, Some(req), None, &opts))
            }
            ["add", alias, "--package", pkg, "--version", req]
            | ["add", alias, "--version", req, "--package", pkg]
                if !pkg.starts_with('-') =>
            {
                Some(package::edit(alias, None, Some(req), Some(pkg), &opts))
            }
            ["add", alias, rest @ ..] if !alias.starts_with('-') => {
                parse_add_git(rest).map(|spec| package::add_git(alias, &spec, &opts))
            }
            ["remove", alias] => Some(package::edit(alias, None, None, None, &opts)),
            ["mirror", base, name, version, key] => {
                Some(package::mirror(base, name, version, key, &opts))
            }
            [cmd @ ("publish" | "lock" | "sbom"), rest @ ..]
                if rest.len() <= 1 && !rest.iter().any(|s| s.starts_with('-')) =>
            {
                let dir = rest.first().map(Path::new);
                Some(if *cmd == "publish" {
                    package::publish(dir, &opts)
                } else {
                    package::resolve(dir, &opts, cmd).map(|p| p.warnings)
                })
            }
            _ => None,
        };
        if let Some(result) = action {
            return match result {
                Ok(warnings) => {
                    package::emit_warnings(&warnings, json);
                    ExitCode::SUCCESS
                }
                Err(e) => package_error(e, json),
            };
        }
    }
    let [
        cmd @ ("check" | "run" | "test" | "build" | "prove" | "profile"),
        rest @ ..,
    ] = args.as_slice()
    else {
        return match args.first() {
            Some(cmd) if !help::is_command(cmd) => {
                let hint = shiki_syntax::suggest::did_you_mean(cmd, help::COMMANDS.iter().copied());
                usage_error(&format!("unknown command '{cmd}'{hint}"))
            }
            _ => usage(),
        };
    };
    #[cfg(target_family = "wasm")]
    if *cmd == "profile" {
        return usage();
    }
    #[cfg(not(target_family = "wasm"))]
    if project_only && rest.first().is_some_and(|file| !Path::new(file).is_dir()) {
        return usage();
    }
    #[cfg(not(target_family = "wasm"))]
    let stage2_explicit_shiki =
        frontend::handed_off() && matches!(rest, [file] if file.ends_with(".shiki"));
    #[cfg(not(target_family = "wasm"))]
    let cleanup_failed_wasm = |entry: Option<&Path>, pkg_root: Option<&Path>| {
        if *cmd == "build"
            && bindings.is_none()
            && matches!(
                target.as_deref(),
                None | Some("wasm" | "wasip2" | "wasm-gc")
            )
        {
            let root = if stage2_explicit_shiki {
                None
            } else {
                pkg_root
            };
            let dest = frontend::wasm_build_destination(entry, root, output.as_deref());
            frontend::remove_stale_wasm_output(&dest, entry);
        }
    };
    #[cfg(not(target_family = "wasm"))]
    {
        let explicit_ws = workspace || !ws_packages.is_empty();
        let implicit_ws = !explicit_ws
            && matches!(*cmd, "check" | "test" | "build")
            && !tests.watch
            && match rest {
                [] => package::workspace::is_in_virtual_workspace(None),
                [dir] if Path::new(dir).is_dir() => {
                    package::workspace::is_virtual_workspace_dir(Path::new(dir))
                }
                _ => false,
            };
        if explicit_ws || implicit_ws {
            if rest.len() > 1 {
                return usage();
            }
            if let Some(&arg) = rest.first()
                && !Path::new(arg).is_dir()
            {
                return usage_error_maybe_json(
                    "--workspace and -p/--package cannot be combined with a file path",
                    json,
                );
            }
            let ws_root = match package::workspace::find_root(rest.first().map(Path::new)) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return usage_error_maybe_json(
                        "no [workspace] found in shiki.toml; --workspace and -p/--package require a workspace",
                        json,
                    );
                }
                Err(e) => return package_error(e, json),
            };
            let ws = match package::workspace::Workspace::load(&ws_root) {
                Ok(ws) => ws,
                Err(e) => return package_error(e, json),
            };
            let selected = match ws.select(&ws_packages) {
                Ok(selected) => selected,
                Err(msg) => return usage_error_maybe_json(&msg, json),
            };
            if *cmd == "build" && output.is_some() && selected.len() > 1 {
                return usage_error_maybe_json(
                    "-o cannot be used when building multiple workspace members; omit -o to write each member to its own target/ directory",
                    json,
                );
            }
            if *cmd == "test" && selected.len() > 1 {
                if tests.junit.is_some() {
                    return usage_error_maybe_json(
                        "--junit cannot be used when testing multiple workspace members; select a single member with -p <member>",
                        json,
                    );
                }
                if tests.lcov.is_some() {
                    return usage_error_maybe_json(
                        "--coverage-lcov cannot be used when testing multiple workspace members; select a single member with -p <member>",
                        json,
                    );
                }
            }
            let drifts = ws.version_drift(&opts);
            let mut seen_warnings = std::collections::HashSet::new();
            if !json {
                for w in &ws.warnings {
                    if seen_warnings.insert(w.clone()) {
                        eprintln!("{}", w.display_line());
                    }
                }
                package::workspace::emit_version_drift(&drifts, false);
            }
            let mut member_results = Vec::new();
            let mut failed_members = Vec::new();
            for member in selected {
                if !json {
                    eprintln!("==> workspace {cmd}: {} ({})", member.name, member.rel_path);
                }
                let dir_str = member.dir.to_string_lossy().into_owned();
                let mut run_member = || -> ExitCode {
                    if *cmd == "build" && webgpu && frontend::primary() != "stage2" {
                        return report(
                            "webgpu",
                            "",
                            Diagnostic::new(
                                "SHK-B002",
                                Span::default(),
                                "--webgpu requires a Stage 2 compiler. For CPU execution omit --webgpu or use --target interpreter.",
                            ),
                            json,
                        );
                    }
                    if *cmd == "build"
                        && (webgpu || target.as_deref() == Some("gpu"))
                        && let Some(code) = frontend::dispatch_member_gpu_build(
                            &member.dir,
                            target.as_deref(),
                            webgpu,
                            output.as_deref(),
                            pipeline_flag.as_deref(),
                            opts.locked,
                            json,
                        )
                    {
                        return code;
                    }
                    let project = match open_project(Some(&dir_str), &opts, cmd) {
                        Ok(project) => project,
                        Err(e) => {
                            cleanup_failed_wasm(Some(&member.dir), Some(&member.dir));
                            return package_error(e, json);
                        }
                    };
                    if !json {
                        for w in &project.warnings {
                            if seen_warnings.insert(w.clone()) {
                                eprintln!("{}", w.display_line());
                            }
                        }
                    }
                    let mut sources = vec![(project.entry.display().to_string(), String::new())];
                    let code = match execute(
                        cmd,
                        &project,
                        &mut sources,
                        json,
                        (
                            target.as_deref(),
                            bindings.as_deref(),
                            output.as_deref(),
                            wit.as_deref().map(|wit| (wit, world.as_deref())),
                        ),
                        (
                            timeout.unwrap_or(5000),
                            policy_file.as_deref(),
                            input.clone(),
                            all,
                            proof.clone(),
                            explain,
                        ),
                        &tests,
                    ) {
                        Ok(code) => code,
                        Err(d) => report_project_diagnostic(&project, &sources, d, json),
                    };
                    if code != ExitCode::SUCCESS && code != ExitCode::from(2) {
                        cleanup_failed_wasm(
                            Some(&project.entry),
                            project.package_root().as_deref(),
                        );
                    }
                    code
                };
                let (code, cap) = if json {
                    json_capture::with(run_member)
                } else {
                    (run_member(), json_capture::Capture::default())
                };
                let ok = code == ExitCode::SUCCESS;
                if !ok {
                    failed_members.push(member.name.clone());
                }
                if json {
                    let mut entry = json!({
                        "name": member.name,
                        "path": member.rel_path,
                        "status": if ok { "ok" } else { "failed" },
                    });
                    if !cap.artifacts.is_empty() {
                        entry["artifacts"] = json!(cap.artifacts);
                    }
                    if !cap.diagnostics.is_empty() {
                        entry["diagnostics"] = json!(cap.diagnostics);
                    }
                    if let Some(summary) = cap.test_summary {
                        entry["tests"] = summary;
                    }
                    if !cap.test_output.is_empty() {
                        entry["output"] = json!(cap.test_output);
                    }
                    member_results.push(entry);
                }
            }
            if json {
                println!(
                    "{}",
                    json!({
                        "schemaVersion": 1,
                        "command": cmd,
                        "workspace": true,
                        "status": if failed_members.is_empty() { "ok" } else { "failed" },
                        "members": member_results,
                        "versionDrift": package::workspace::version_drift_json(&drifts),
                    })
                );
            } else if !failed_members.is_empty() {
                eprintln!(
                    "error: workspace {cmd} failed for member(s): {}",
                    failed_members.join(", ")
                );
            }
            return if failed_members.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
    }
    if rest.len() > 1 || rest.first().is_some_and(|arg| arg.starts_with('-')) {
        return usage();
    }
    #[cfg(target_family = "wasm")]
    let project = match rest {
        [file] if !Path::new(file).is_dir() => Project::file(file),
        _ => return usage(),
    };
    #[cfg(not(target_family = "wasm"))]
    let scope = match rest {
        [path] if *cmd == "test" => frontend::test_package(Path::new(path)),
        _ => None,
    };
    #[cfg(not(target_family = "wasm"))]
    let open = || match (&scope, rest) {
        (Some((root, path)), _) => open_test_path(root, path, &opts),
        (_, [file]) if !Path::new(file).is_dir() => open_file(file, &opts, cmd),
        _ => open_project(rest.first().copied(), &opts, cmd),
    };
    #[cfg(not(target_family = "wasm"))]
    let project = match open() {
        Ok(project) => project,
        Err(e) => {
            let path = rest.first().map(Path::new);
            let root = path
                .filter(|p| !p.is_dir())
                .and_then(frontend::owning_package_dir);
            cleanup_failed_wasm(path, root.as_deref());
            return package_error(e, json);
        }
    };
    #[cfg(not(target_family = "wasm"))]
    if let Some((_, path)) = &scope {
        tests.scope = Some(path.clone());
    }
    #[cfg(not(target_family = "wasm"))]
    if tests.watch {
        if let Some(code) = guard_watch_project(cmd, &project, json) {
            return code;
        }
        drop(project);
        return testing::watch(json, || {
            // Resolve the project for every run: locked local dependencies
            // are read into memory when the project is resolved.
            let project = match open() {
                Ok(project) => project,
                Err(e) => {
                    let _ = package_error(e, json);
                    return vec![];
                }
            };
            package::emit_warnings(&project.warnings, json);
            let mut sources = vec![(project.entry.display().to_string(), String::new())];
            let options = (
                timeout.unwrap_or(5000),
                policy_file.as_deref(),
                RunInput {
                    args: input.args.clone(),
                    ..RunInput::default()
                },
                all,
                Default::default(),
                false,
            );
            // Each run reports its own result; watching continues either way.
            match execute(
                cmd,
                &project,
                &mut sources,
                json,
                (None, None, None, None),
                options,
                &tests,
            ) {
                Err(d) => {
                    let _ = report_project_diagnostic(&project, &sources, d, json);
                }
                // A successful check prints nothing else to show it ran.
                Ok(code) if *cmd == "check" && code == ExitCode::SUCCESS => {
                    if json {
                        print_check_ok();
                    } else {
                        eprintln!("checked {}", project.entry.display());
                    }
                }
                Ok(_) => {}
            }
            // A directory without shiki.toml has no manifest to watch;
            // anything else that open_project resolves is a package.
            let loose_dir = rest.first().is_some_and(|dir| {
                Path::new(dir).is_dir() && !Path::new(dir).join("shiki.toml").is_file()
            });
            let mut files =
                project.watched(&sources, scope.is_some() || !project.loose && !loose_dir);
            files.extend(policy_file.iter().map(|p| (PathBuf::from(p), None)));
            files
        });
    }
    #[cfg(not(target_family = "wasm"))]
    package::emit_warnings(&project.warnings, json);
    let mut sources = vec![(project.entry.display().to_string(), String::new())];
    let code = match execute(
        cmd,
        &project,
        &mut sources,
        json,
        (
            target.as_deref(),
            bindings.as_deref(),
            output.as_deref(),
            wit.as_deref().map(|wit| (wit, world.as_deref())),
        ),
        (
            timeout.unwrap_or(5000),
            policy_file.as_deref(),
            input,
            all,
            proof,
            explain,
        ),
        &tests,
    ) {
        Ok(code) => code,
        Err(d) => report_project_diagnostic(&project, &sources, d, json),
    };
    #[cfg(not(target_family = "wasm"))]
    if code != ExitCode::SUCCESS && code != ExitCode::from(2) {
        cleanup_failed_wasm(Some(&project.entry), project.package_root().as_deref());
    }
    if *cmd == "check" && json && code == ExitCode::SUCCESS {
        print_check_ok();
    }
    code
}

/// The result of a successful `check --format json`. Diagnostics of a failed
/// check go to stderr, one JSON line each.
fn print_check_ok() {
    println!(
        "{}",
        json!({"schemaVersion":DIAGNOSTIC_SCHEMA,"command":"check","status":"ok","diagnostics":[]})
    );
}

#[cfg(not(target_family = "wasm"))]
use shiki_compiler::incremental::takes_value;
#[cfg(target_family = "wasm")]
include!("takes_value.rs");

/// The options before `--`, with the value of those that take one. A value is
/// never an option itself, as in `--filter --target`.
fn options(args: &[String]) -> impl Iterator<Item = (&str, Option<&str>)> {
    let mut rest = args.iter().take_while(|a| *a != "--").map(String::as_str);
    std::iter::from_fn(move || {
        let arg = rest.next()?;
        Some(match arg.split_once('=') {
            Some((flag, value)) if takes_value(flag) => (flag, Some(value)),
            _ if takes_value(arg) => (arg, rest.next()),
            _ => (arg, None),
        })
    })
}

/// Whether the options before `--` ask for JSON output.
fn asks_json(args: &[String]) -> bool {
    options(args).any(|o| matches!(o, ("--json", _) | ("--format", Some("json"))))
}

/// `--target wasi` was split into the two WASI versions.
fn target_message(value: &str, targets: &[&str]) -> String {
    let advice = if matches!(value, "wasi" | "wasip1" | "wasm32-wasi" | "wasm32-wasip1") {
        "use --target wasm (WASI Preview 1) or --target wasip2 (WASI Preview 2)".to_owned()
    } else {
        shiki_syntax::suggest::one_of(targets)
    };
    format!("invalid value '{value}' for '--target'; {advice}")
}

/// Refuse a `--target` that the command does not have before any frontend or
/// backend sees it, so that a typing error is not reported as a missing
/// feature of the program (#1116).
fn invalid_target(argv: &[String]) -> Option<ExitCode> {
    let targets: &[&str] = match argv.first()?.as_str() {
        "run" => &[
            "interpreter",
            "jit",
            "wasm",
            "wasip2",
            "wasm-gc",
            "native",
            "gpu",
            "js",
        ],
        "build" => &[
            "wasm",
            "wasip2",
            "wasm-gc",
            "native",
            "gpu",
            "js",
            "wit",
            "component",
            "browser",
            "core-ir",
        ],
        "test" => &["jit"],
        "bench" => &[
            "cpu",
            "gpu",
            "interpreter",
            "jit",
            "native",
            "wasm",
            "wasip2",
            "wasm-gc",
            "js",
        ],
        "science" => &["cpu", "gpu"],
        _ => return None,
    };
    let message = options(&argv[1..])
        .filter(|(flag, _)| *flag == "--target")
        .find_map(|(_, value)| {
            let Some(value) = value else {
                return Some(value_message("--target", None, targets));
            };
            // Only `bench` has a list. An empty item is not a target either.
            let items = value.split(if argv[0] == "bench" { ',' } else { '\0' });
            items
                .filter(|item| !targets.contains(item))
                .find(|item| {
                    // These have their own advice.
                    !matches!(
                        (argv[0].as_str(), *item),
                        ("build", "jit") | ("run" | "build", "mir")
                    )
                })
                .map(|item| target_message(item, targets))
        })?;
    if asks_json(argv) {
        let d = Diagnostic::new("SHK-B001", Span::default(), message);
        eprintln!("{}", diagnostic_json("<command line>", &d));
        return Some(ExitCode::from(2));
    }
    Some(usage_error(&message))
}

fn report_project_diagnostic(
    project: &Project,
    sources: &[(String, String)],
    mut d: Diagnostic,
    json: bool,
) -> ExitCode {
    d.message = project.user_names(&d.message);
    if let Some(bt) = &mut d.backtrace {
        for frame in &mut bt.frames {
            frame.function = project.user_names(&frame.function);
        }
    }
    report_with_sources(sources, d, json)
}

/// The first output line of `program args`, when it runs successfully.
#[cfg(not(target_family = "wasm"))]
fn tool_version(program: &str, args: &[&str]) -> Option<String> {
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(|l| l.trim().to_owned()))
        .filter(|s| !s.is_empty())
}

/// Informational checks of the external tools that some commands use.
#[cfg(not(target_family = "wasm"))]
fn environment() -> Vec<serde_json::Value> {
    let row = |name: &str, found: Option<String>, missing: &str| match found {
        Some(detail) => json!({"name":name,"status":"found","detail":detail}),
        None => json!({"name":name,"status":"missing","detail":missing}),
    };
    let mut rows = vec![
        row(
            "z3",
            tool_version("z3", &["-version"]),
            "shiki prove needs it; install Z3 (e.g. apt install z3)",
        ),
        row(
            "cvc5",
            tool_version("cvc5", &["--version"]),
            "optional for shiki prove --solver cvc5; install cvc5",
        ),
    ];
    let linker = if cfg!(target_env = "msvc") {
        "clang"
    } else {
        "cc"
    };
    rows.push(row(
        linker,
        tool_version(linker, &["--version"]),
        "install a C compiler and linker for native builds",
    ));
    // The js target runs on Node.js 24.2 or later.
    let node = tool_version("node", &["--version"]);
    let recent = node.as_deref().and_then(|v| {
        let mut parts = v.trim_start_matches('v').split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next()?.parse().ok()?;
        Some((major, minor) >= (24, 2))
    });
    rows.push(match (node, recent) {
        (Some(v), Some(false)) => json!({"name":"node","status":"outdated",
            "detail":format!("{v}; --target js and wasm-gc need Node.js 24.2 or later")}),
        (node, _) => row(
            "node",
            node,
            "--target js and wasm-gc need Node.js 24.2 or later",
        ),
    });
    rows.push(wasmtime_environment_row(tool_version(
        "wasmtime",
        &["--version"],
    )));
    rows
}

fn stage2_embedded() -> bool {
    cfg!(shiki_embedded_stage2)
}

fn primary_pipeline() -> &'static str {
    #[cfg(not(target_family = "wasm"))]
    {
        frontend::primary()
    }
    #[cfg(target_family = "wasm")]
    {
        "stage0"
    }
}

fn stage0_build_warning_for(embedded: bool) -> Option<&'static str> {
    (!embedded).then_some(
        "Stage 0 build without embedded Stage 2 compiler; behavior and available pipelines differ from the official distributed CLI (download an official release archive from GitHub Releases, or build with SHIKI_STAGE2_DIR)",
    )
}

fn version_metadata() -> serde_json::Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": env!("SHIKI_GIT_COMMIT"),
        "stage2Embedded": stage2_embedded(),
        "primaryPipeline": primary_pipeline(),
        "target": env!("SHIKI_TARGET"),
    })
}

#[cfg(not(target_family = "wasm"))]
fn parse_wasmtime_version(version_line: &str) -> Option<semver::Version> {
    let mut tokens = version_line.split_whitespace();
    let program = tokens.next()?;
    if program != "wasmtime" && program != "wasmtime-cli" {
        return None;
    }
    let raw = tokens.next()?;
    let raw = raw.strip_prefix('v').unwrap_or(raw);
    semver::Version::parse(raw).ok()
}

#[cfg(not(target_family = "wasm"))]
fn wasmtime_environment_row(version: Option<String>) -> serde_json::Value {
    let min = semver::Version::new(51, 0, 0);
    match version {
        None => json!({
            "name": "wasmtime",
            "status": "missing",
            "detail": format!("install Wasmtime {min} or later for shiki run --target wasm or wasip2")
        }),
        Some(v) => match parse_wasmtime_version(&v) {
            Some(parsed) if parsed < min => json!({
                "name": "wasmtime",
                "status": "outdated",
                "detail": format!("{v}; --target wasm and wasip2 need Wasmtime {min} or later")
            }),
            Some(_) => json!({
                "name": "wasmtime",
                "status": "found",
                "detail": v
            }),
            None => json!({
                "name": "wasmtime",
                "status": "unknown",
                "detail": format!("{v}; unrecognized Wasmtime version output (need Wasmtime {min} or later)")
            }),
        },
    }
}

#[cfg(not(target_family = "wasm"))]
fn parse_add_git(rest: &[&str]) -> Option<package::AddGit> {
    if rest.is_empty() || !rest.len().is_multiple_of(2) {
        return None;
    }
    let mut url: Option<String> = None;
    let mut spec = package::AddGit::default();
    let mut i = 0;
    while i < rest.len() {
        let flag = rest[i];
        let val = rest[i + 1];
        if val.is_empty() || val.starts_with('-') {
            return None;
        }
        match flag {
            "--git" if url.is_none() => url = Some(val.to_owned()),
            "--tag" if spec.tag.is_none() => spec.tag = Some(val.to_owned()),
            "--rev" if spec.rev.is_none() => spec.rev = Some(val.to_owned()),
            "--branch" if spec.branch.is_none() => spec.branch = Some(val.to_owned()),
            "--version" if spec.version.is_none() => spec.version = Some(val.to_owned()),
            "--subdir" if spec.subdir.is_none() => spec.subdir = Some(val.to_owned()),
            _ => return None,
        }
        i += 2;
    }
    spec.url = url?;
    Some(spec)
}

#[cfg(not(target_family = "wasm"))]
fn package_error(e: package::Error, json: bool) -> ExitCode {
    report(
        &e.file.display().to_string(),
        "",
        Diagnostic::new("SHK-I004", Span::default(), e.message),
        json,
    )
}

mod lines;
use lines::*;

/// The span of a failure in library code that no source text called: text
/// output has no line, and JSON no offsets. The last address belongs to no
/// generated code that a record could claim (ADR 0108).
const NO_POSITION: Span = Span {
    file: 0,
    start: usize::MAX,
    end: usize::MAX,
};

fn diagnostic_json(path: &str, d: &Diagnostic) -> serde_json::Value {
    let span = if d.span == NO_POSITION {
        Span::default()
    } else {
        d.span
    };
    json!({
        "schemaVersion":DIAGNOSTIC_SCHEMA,"code":d.code,"severity":"error","message":d.message,
        "span":{"file":path,"startByte":span.start,"endByte":span.end},
        "suggestedFixes":[]
    })
}

/// `diagnostic_json` with the 1-based `line`, `column`, `endLine` and
/// `endColumn` of the span in `source`, the same fields a lint warning has
/// (ADR 0132). A diagnostic without a source position has none.
fn located_json(path: &str, source: &str, d: &Diagnostic) -> serde_json::Value {
    located_json_in(path, &Lines::new(source), d)
}

/// Whether a span is a place in the text of `lines`.
fn has_position(lines: &Lines<'_>, span: Span) -> bool {
    !(lines.text.is_empty() && span == Span::default() || span.is_synthetic())
}

fn located_json_in(path: &str, lines: &Lines<'_>, d: &Diagnostic) -> serde_json::Value {
    let mut value = diagnostic_json(path, d);
    if has_position(lines, d.span) {
        let (line, column) = lines.line_column(d.span.start);
        let (end_line, end_column) = lines.line_column(d.span.end.max(d.span.start));
        value["line"] = json!(line);
        value["column"] = json!(column);
        value["endLine"] = json!(end_line);
        value["endColumn"] = json!(end_column);
    }
    value
}

/// Whether human-readable diagnostics show the source line and a caret:
/// `SHIKI_EXCERPT=1` or `0` decides, otherwise only when standard error is
/// a terminal, so piped and recorded output keeps one line per diagnostic.
fn excerpts() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match env::var("SHIKI_EXCERPT").as_deref() {
        Ok("1" | "always") => true,
        Ok("0" | "never") => false,
        _ => {
            use std::io::IsTerminal;
            io::stderr().is_terminal()
        }
    })
}

/// The lines that follow `file:line:column: severity[CODE]: message` when
/// excerpts are on: the source line and carets under the span (to the end
/// of the line when the span continues).
pub(crate) fn excerpt_in(lines: &Lines<'_>, span: Span) -> String {
    if !excerpts() || span.start > lines.text.len() || span.is_synthetic() {
        return String::new();
    }
    let (line, column) = lines.line_column(span.start);
    let Some(text) = lines.row(line - 1) else {
        return String::new();
    };
    let text = text.trim_end_matches('\r');
    let (end_line, end_column) = lines.line_column(span.end.max(span.start));
    let width = text.chars().count() + 1;
    let end = if end_line == line { end_column } else { width };
    let carets = end.saturating_sub(column).max(1);
    let number = line.to_string();
    let pad = " ".repeat(number.len());
    // Tabs keep their width so the caret stays under the span.
    let lead: String = text
        .chars()
        .take(column - 1)
        .map(|c| if c == '\t' { '\t' } else { ' ' })
        .collect();
    format!(
        "{pad} |\n{number} | {text}\n{pad} | {lead}{}\n",
        "^".repeat(carets)
    )
}

/// How to grant an operation that the host policy denied.
fn permission_hint(message: &str) -> Option<&'static str> {
    let operation = message.split("permission denied: ").nth(1)?;
    let family = operation.split(['.', ' ']).next().unwrap_or("");
    Some(match family {
        "Cli" if operation.starts_with("Cli.stdin") => "pass --stdin to shiki run",
        "Fs" | "FileLines" | "CsvRecords" | "Hdf5" | "Image" => {
            "pass --policy FILE with files.root and files.allow"
        }
        "Env" => "pass --policy FILE with environment",
        "Process" => "pass --policy FILE with processes",
        "Tcp" if operation.starts_with("Tcp.listen") => "pass --policy FILE with tcp_listen",
        "Http" => "pass --policy FILE with network, or https_hosts for https:// destinations",
        "Tcp" | "Udp" | "Dns" | "HTTP" | "TLS" | "WebSocket" | "Http3" => {
            "pass --policy FILE with network"
        }
        _ => "grant it with --policy FILE",
    })
}

/// The bundled standard module that `sources[file]` holds, when no file of
/// that name exists: its path under `src/` names nothing on disk (#250).
fn bundled_module(path: &str, source: &str) -> Option<&'static str> {
    if source.is_empty() || Path::new(path).exists() {
        return None;
    }
    shiki_interpreter::all_standard_modules()
        .find(|(name, text)| {
            source.strip_prefix(text).is_some_and(|rest| {
                rest.is_empty() || shiki_interpreter::standard_extension(name) == Some(rest)
            })
        })
        .map(|(name, _)| name)
}

/// A backend limit met inside a bundled standard module (SHK-B001) is
/// reported where the program calls into that module, naming the standard
/// function that leads there, rather than at a line of the module (#250).
#[cfg(not(target_family = "wasm"))]
fn standard_caller(
    program: &shiki_syntax::Program,
    sources: &[(String, String)],
    mut d: Diagnostic,
) -> Diagnostic {
    use shiki_syntax::ExprKind;
    let bundled = |file: usize| {
        sources
            .get(file)
            .is_some_and(|(path, source)| bundled_module(path, source).is_some())
    };
    if d.code != "SHK-B001" || d.span.is_synthetic() || !bundled(d.span.file) {
        return d;
    }
    let functions: Vec<&shiki_syntax::Function> = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .collect();
    let Some(inner) = functions.iter().find(|f| {
        f.name.span.file == d.span.file
            && f.body.span.start <= d.span.start
            && d.span.end <= f.body.span.end
    }) else {
        return d;
    };
    // The standard functions that reach the limit through direct calls.
    let mut reached = std::collections::HashSet::from([inner.name.text.as_str()]);
    loop {
        let before = reached.len();
        for f in functions.iter().filter(|f| bundled(f.name.span.file)) {
            if !reached.contains(f.name.text.as_str())
                && f.body.any(&mut |e| {
                    matches!(&e.kind, ExprKind::Call(c, _) if reached.contains(c.name.text.as_str()))
                })
            {
                reached.insert(f.name.text.as_str());
            }
        }
        if reached.len() == before {
            break;
        }
    }
    // The first call from the program's own code, in source order.
    let mut site: Option<(Span, String)> = None;
    for f in functions
        .iter()
        .filter(|f| !bundled(f.name.span.file) && !f.name.span.is_synthetic())
    {
        f.body.any(&mut |e| match &e.kind {
            ExprKind::Call(c, _)
                if reached.contains(c.name.text.as_str()) && !e.span.is_synthetic() =>
            {
                if site
                    .as_ref()
                    .is_none_or(|(s, _)| (e.span.file, e.span.start) < (s.file, s.start))
                {
                    site = Some((e.span, c.name.text.clone()));
                }
                true
            }
            _ => false,
        });
    }
    let Some((span, callee)) = site else {
        return d;
    };
    // The same wording as the JavaScript target's attribution.
    d.message = format!("{} (used by {})", d.message, callee.replace("::", "."));
    d.span = span;
    d
}

/// Whether human-readable runtime traps show a call stack backtrace:
/// `SHIKI_BACKTRACE=1|always|full` or `0|never` decides, otherwise only when
/// standard error is a terminal, matching [`excerpts`].
fn backtrace_mode() -> BacktraceMode {
    static MODE: std::sync::OnceLock<BacktraceMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match env::var("SHIKI_BACKTRACE").as_deref() {
        Ok("full") => BacktraceMode::Full,
        Ok("1" | "always") => BacktraceMode::Explicit,
        Ok("0" | "never") => BacktraceMode::Off,
        _ => {
            use std::io::IsTerminal;
            if io::stderr().is_terminal() {
                BacktraceMode::Terminal
            } else {
                BacktraceMode::Off
            }
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BacktraceMode {
    Off,
    Terminal,
    Explicit,
    Full,
}

fn report(path: &str, source: &str, d: Diagnostic, json: bool) -> ExitCode {
    report_in(path, &Lines::new(source), d, json)
}

/// [`report`] with the line starts of the source, shared by every
/// diagnostic in it.
fn report_in(path: &str, lines: &Lines<'_>, d: Diagnostic, json: bool) -> ExitCode {
    report_inner(path, lines, None, d, json)
}

fn report_with_sources(sources: &[(String, String)], d: Diagnostic, json: bool) -> ExitCode {
    if let Some((path, source)) = sources.get(d.span.file) {
        report_inner(path, &Lines::new(source), Some(sources), d, json)
    } else {
        report_inner("<unknown>", &Lines::new(""), Some(sources), d, json)
    }
}

/// Report a problem that does not stop the build.
#[cfg(not(target_family = "wasm"))]
fn warn_with_sources(sources: &[(String, String)], d: Diagnostic, json: bool) {
    let (path, source) = sources
        .get(d.span.file)
        .map_or(("<unknown>", ""), |(path, source)| (path, source));
    let lines = Lines::new(source);
    if json {
        let mut value = located_json_in(path, &lines, &d);
        value["severity"] = json!("warning");
        if !json_capture::push_diagnostic(value.clone()) {
            eprintln!("{value}");
        }
    } else {
        let text = located_text_in(path, &lines, &d);
        eprint!("{}", text.replacen(": error[", ": warning[", 1));
    }
}

#[cfg(not(target_family = "wasm"))]
fn guard_watch_project(cmd: &str, project: &Project, json: bool) -> Option<ExitCode> {
    let entry_path = project.entry.display().to_string();
    let entry_source = match &project.source {
        Some(text) => text.clone(),
        None => fs::read_to_string(&project.entry).ok()?,
    };
    let mut inputs = vec![("@".to_owned(), entry_source.clone())];
    let mut modules = BTreeMap::new();
    let mut pending: Vec<_> = project
        .extra
        .iter()
        .rev()
        .map(|name| (0, name.clone()))
        .collect();
    let mut package = 0;
    loop {
        let text = &inputs.last().unwrap().1;
        if let Ok(imports) = crate::imports::parse_imports(text) {
            pending.extend(imports.into_iter().rev().map(|i| (package, i.path)));
        }
        let Some((id, name, module)) =
            std::iter::from_fn(|| pending.pop()).find_map(|(from, name)| {
                let (id, module) = project.resolve(from, &name);
                if project
                    .generated(id, &module)
                    .is_some_and(|generated| !generated.contains_key(&module))
                {
                    return None;
                }
                (!modules.contains_key(&(id, module.clone()))).then_some((id, name, module))
            })
        else {
            break;
        };
        if module == "std.oneshot" {
            modules.insert((id, module), 0);
            continue;
        }
        let path = project.module_file(id, &module);
        let content = project.read_module(id, &module, || fs::read_to_string(&path));
        let Ok(content) = content else { break };
        let key = if id == 0 || name.starts_with("std.") {
            name
        } else {
            format!("{name}\0{module}#{id}")
        };
        modules.insert((id, module), inputs.len());
        inputs.push((key, content));
        package = id;
    }
    if let Err(d) = frontend::guard_unmigrated_sources(cmd, &inputs, &project.extra) {
        return Some(report(&entry_path, &entry_source, d, json));
    }
    None
}

fn frame_location(
    path: &str,
    source: &str,
    sources: Option<&[(String, String)]>,
    span: Span,
) -> (String, usize, usize) {
    let (fpath, fsource) = sources
        .and_then(|all| all.get(span.file))
        .map_or((path, source), |(p, s)| (p.as_str(), s.as_str()));
    let fmod = bundled_module(fpath, fsource).map(|m| format!("<{m}>"));
    let display_path = fmod.unwrap_or_else(|| fpath.to_owned());
    let (line, col) = host_source::location(fpath, fsource, span);
    (display_path, line, col)
}

pub(crate) fn attach_backtrace_json(
    value: &mut serde_json::Value,
    path: &str,
    source: &str,
    sources: Option<&[(String, String)]>,
    d: &Diagnostic,
) {
    if matches!(
        backtrace_mode(),
        BacktraceMode::Explicit | BacktraceMode::Full
    ) && let Some(bt) = &d.backtrace
        && !bt.frames.is_empty()
    {
        let frames: Vec<serde_json::Value> = bt
            .frames
            .iter()
            .map(|f| {
                let (fpath, line, col) = frame_location(path, source, sources, f.span);
                json!({
                    "function": f.function,
                    "file": fpath,
                    "line": line,
                    "column": col,
                })
            })
            .collect();
        value["backtrace"] = json!(frames);
        if bt.omitted > 0 {
            value["backtraceOmitted"] = json!(bt.omitted);
        }
    }
}

pub(crate) fn print_backtrace_text(
    path: &str,
    source: &str,
    sources: Option<&[(String, String)]>,
    d: &Diagnostic,
) {
    if let Some(bt) = &d.backtrace {
        let show_trace = match backtrace_mode() {
            BacktraceMode::Off => false,
            BacktraceMode::Full => !bt.frames.is_empty(),
            BacktraceMode::Terminal | BacktraceMode::Explicit => bt.frames.len() > 1,
        };
        if show_trace {
            eprintln!("stack backtrace:");
            for (i, frame) in bt.frames.iter().enumerate() {
                let (fpath, fline, fcol) = frame_location(path, source, sources, frame.span);
                eprintln!("  {i}: {} at {fpath}:{fline}:{fcol}", frame.function);
            }
            if bt.omitted > 0 {
                eprintln!("  ... {} more frame(s) omitted", bt.omitted);
            }
        }
    }
}

/// The text form of a diagnostic, with the final line break.
fn located_text_in(path: &str, lines: &Lines<'_>, d: &Diagnostic) -> String {
    if !has_position(lines, d.span) {
        // A manifest, lock, policy or directory: no source position. Nor
        // has generated code that no record claims (ADR 0108): a line
        // past the end of the file would point at nothing (#247).
        return format!("{path}: error[{}]: {}\n", d.code, d.message);
    }
    let (line, column) = lines.line_column(d.span.start);
    format!(
        "{path}:{line}:{column}: error[{}]: {}\n{}",
        d.code,
        d.message,
        excerpt_in(lines, d.span)
    )
}

/// The diagnostics to report for the problems of one failed build. Text has
/// one for each problem. JSON has one for the whole build (ADR 0036), at the
/// first problem. Its message has one line for each other problem, which
/// starts with the `file:line:column: ` of that problem.
#[cfg(not(target_family = "wasm"))]
fn one_failure(
    sources: &[(String, String)],
    problems: Vec<Diagnostic>,
    json: bool,
) -> Vec<Diagnostic> {
    if !json {
        return problems;
    }
    let mut problems = problems.into_iter();
    let mut first = problems.next();
    for d in problems {
        let message = &mut first.as_mut().expect("this is a later problem").message;
        message.push('\n');
        // A problem of the WIT alone has its WIT position in the message.
        if d.span != Span::default() && !d.span.is_synthetic() {
            let (path, source) = &sources[d.span.file];
            let (path, line, column) = frame_location(path, source, Some(sources), d.span);
            message.push_str(&format!("{path}:{line}:{column}: "));
        }
        message.push_str(&d.message);
    }
    first.into_iter().collect()
}

fn report_inner(
    path: &str,
    lines: &Lines<'_>,
    sources: Option<&[(String, String)]>,
    mut d: Diagnostic,
    json: bool,
) -> ExitCode {
    // Report the text and location the user wrote, not those of a module
    // that a host pass rewrote for the seed (ADR 0321).
    let generated = lines.text;
    let written = host_source::written(path, generated, d.span);
    let mapped;
    let lines = if let Some((text, span)) = &written {
        d.span = *span;
        mapped = Lines::new(text);
        &mapped
    } else {
        lines
    };
    let source = lines.text;
    // A bundled standard module is named as such, not by a path under
    // src/ that does not exist (#250).
    let module = bundled_module(path, source).map(|m| format!("<{m}>"));
    let path = module.as_deref().unwrap_or(path);
    // The program's output went to a reader that stopped reading.
    if d.code == "SHK-R006" && broken_pipe(&d.message) {
        return ExitCode::SUCCESS;
    }
    hints::enrich(source, &mut d);
    if let Some(hint) = permission_hint(&d.message) {
        d.message = format!("{}; {hint}", d.message);
    }
    #[cfg(not(target_family = "wasm"))]
    if d.code == "SHK-T001"
        && let Some(note) = package::mismatched_packages(Path::new(path), &d.message)
    {
        d.message = format!("{}; {note}", d.message);
    }
    if json {
        let mut value = located_json_in(path, lines, &d);
        attach_backtrace_json(&mut value, path, generated, sources, &d);
        #[cfg(not(target_family = "wasm"))]
        if json_capture::push_diagnostic(value.clone()) {
            return ExitCode::FAILURE;
        }
        eprintln!("{value}");
    } else {
        eprint!("{}", located_text_in(path, lines, &d));
        if has_position(lines, d.span) {
            print_backtrace_text(path, generated, sources, &d);
        }
    }
    ExitCode::FAILURE
}

/// Report a failed type check: the first error exactly as before, then, in
/// text output, the independent errors the recovering checker finds in other
/// statements and items (the collector of `--all` and the LSP), in source
/// order. JSON keeps one diagnostic unless `--all` asks for every one
/// (ADR 0036).
fn report_check_errors(
    project: &Project,
    program: &mut shiki_syntax::Program,
    mut first: Diagnostic,
    sources: &[(String, String)],
    json: bool,
) -> ExitCode {
    let same = |d: &Diagnostic| d.code == first.code && d.span == first.span;
    let mut rest: Vec<_> = if json {
        vec![]
    } else {
        shiki_interpreter::diagnostics(program)
            .into_iter()
            .filter(|d| !same(d))
            .collect()
    };
    shiki_interpreter::explain_map_loops(program, std::slice::from_mut(&mut first));
    shiki_interpreter::explain_map_loops(program, &mut rest);
    let lines: Vec<Lines<'_>> = sources.iter().map(|(_, text)| Lines::new(text)).collect();
    first.message = project.user_names(&first.message);
    let status = report_in(
        &sources[first.span.file].0,
        &lines[first.span.file],
        first,
        json,
    );
    for mut d in rest {
        d.message = project.user_names(&d.message);
        let _ = report_in(&sources[d.span.file].0, &lines[d.span.file], d, json);
    }
    status
}

/// Report a completed WASM build and copy decisions.
#[cfg(not(target_family = "wasm"))]
fn explain_wasm(
    checked: &shiki_interpreter::Checked<'_>,
    sources: &[(String, String)],
    direct: bool,
    json: bool,
) {
    let message = if direct {
        "WasmGC and WASI Preview 1 direct emission"
    } else {
        "WASI bundled runner (ADR 0314)"
    };
    if json {
        let note = json!({"schemaVersion":DIAGNOSTIC_SCHEMA,"code":"SHK-B004","severity":"note","message":message,"suggestedFixes":[]});
        if !json_capture::push_diagnostic(note.clone()) {
            eprintln!("{note}");
        }
    } else {
        eprintln!("note[SHK-B004]: {message}");
    }
    explain_copies(checked, sources, json);
}

#[cfg(not(target_family = "wasm"))]
use shiki_compiler::compiler_host::native::explain_copies;

/// Invalid arguments. Without any argument print the overview; otherwise
/// only the usage lines of the command, so the error stays readable.
fn usage() -> ExitCode {
    let Some(cmd) = env::args().skip(1).find(|a| !a.starts_with('-')) else {
        eprintln!("{}", help::render_overview());
        return ExitCode::from(2);
    };
    if !help::is_command(&cmd) {
        return usage_error(&format!("unknown command '{cmd}'"));
    }
    eprintln!("error: invalid arguments for shiki {cmd}");
    let lines = help::command_usage(&cmd);
    if !lines.is_empty() {
        eprintln!("usage:\n{lines}");
    }
    eprintln!("run `shiki --help` for usage");
    ExitCode::from(2)
}

/// One specific line and a pointer to the full usage text.
fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    eprintln!("run `shiki --help` for usage");
    ExitCode::from(2)
}

#[cfg(not(target_family = "wasm"))]
fn usage_error_maybe_json(message: &str, json: bool) -> ExitCode {
    if json {
        eprintln!(
            "{}",
            diagnostic_json(
                "shiki.toml",
                &Diagnostic::new("SHK-I004", Span::default(), message),
            )
        );
        return ExitCode::from(2);
    }
    usage_error(message)
}

fn invalid_value(option: &str, value: Option<&str>, values: &[&str]) -> ExitCode {
    usage_error(&value_message(option, value, values))
}

fn value_message(option: &str, value: Option<&str>, values: &[&str]) -> String {
    let expected = shiki_syntax::suggest::one_of(values);
    match value {
        Some(value) => format!("invalid value '{value}' for '{option}'; {expected}"),
        None => format!("missing value for '{option}'; {expected}"),
    }
}

// Share diagnostic collection between the CLI and LSP. Re-parse only the
// failed source. An unresolved import or invalid header blocks type checking.
fn collect_diagnostics(
    result: Fallible<shiki_syntax::Program>,
    sources: &[(String, String)],
) -> Vec<Diagnostic> {
    match result {
        Ok(program) => shiki_interpreter::collect_diagnostics(program),
        // Semantic failures (notably SIMD validation) already ran the
        // parser successfully. Re-parsing here can add unrelated errors.
        Err(d) if d.code.starts_with("SHK-T") => vec![d],
        Err(d) => {
            let file = d.span.file;
            let (_, mut errors) = shiki_syntax::parse_recovering(&sources[file].1, file);
            if !errors.iter().any(|e| e.span == d.span) {
                errors.push(d);
                errors.sort_by_key(|e| e.span);
            }
            errors
                .into_iter()
                .map(|d| parse_hints::explain(d, &sources[file].1))
                .collect()
        }
    }
}

fn load(
    project: &Project,
    sources: &mut Vec<(String, String)>,
    prelude: bool,
) -> Fallible<shiki_syntax::Program> {
    load_entry(project, sources, prelude, read_entry(project)?, None)
}

fn read_entry(project: &Project) -> Fallible<String> {
    match &project.source {
        Some(source) => Ok(source.clone()),
        None => fs::read_to_string(&project.entry)
            .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), e.to_string())),
    }
}

fn load_entry(
    project: &Project,
    sources: &mut Vec<(String, String)>,
    prelude: bool,
    source: String,
    additional: Option<&mut LoadReport>,
) -> Fallible<shiki_syntax::Program> {
    let result = load_source(project, sources, source, prelude, additional).map_err(|d| {
        match sources.get(d.span.file) {
            Some((_, text)) => parse_hints::explain(d, text),
            None => d,
        }
    });
    #[cfg(not(target_family = "wasm"))]
    if project.loose {
        return result.map_err(|mut d| {
            if d.code == "SHK-I002"
                && let Some(root) = owning_package(&project.entry)
            {
                d.message = format!(
                    "{}; this file belongs to the package at {root}/; pass the package directory (e.g. `shiki run {root}`)",
                    d.message
                );
            }
            d
        });
    }
    result
}

/// The package directory whose `src/` holds `file`, as the user would type it.
#[cfg(not(target_family = "wasm"))]
fn owning_package(file: &Path) -> Option<String> {
    let root = frontend::owning_package_dir(file)?;
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|d| fs::canonicalize(d).ok());
    Some(
        match cwd.as_deref().and_then(|cwd| root.strip_prefix(cwd).ok()) {
            Some(relative) if relative.as_os_str().is_empty() => ".".into(),
            Some(relative) => relative.display().to_string(),
            None => root.display().to_string(),
        },
    )
}

/// Resolve the package graph without loading unrelated source or test files.
/// Outside src/, the selected tests are the entry package and the real
/// package is a dependency, just as for package-wide integration tests.
#[cfg(not(target_family = "wasm"))]
fn open_test_path(
    root: &Path,
    path: &Path,
    options: &package::Options,
) -> Result<Project, package::Error> {
    let mut project = resolve_or_standalone(root, path, options, "test")?;
    if project.loose {
        return Ok(project);
    }
    let src = &project.packages[0].src;
    let base = if path.starts_with(src) {
        src.clone()
    } else if path.starts_with(root.join("tests")) {
        root.join("tests")
    } else if path.is_dir() {
        path.to_owned()
    } else {
        path.parent().unwrap_or(root).to_owned()
    };
    // Inside src/ a module named after the package is still a sibling.
    if base != *src {
        enter_tests(&mut project.packages, root, base);
    }
    if path.is_dir() {
        project.directory("test")
    } else {
        Ok(project)
    }
}

/// Make the files below `base` the entry package. The real package becomes
/// a dependency under its manifest name (with `_` for `-`).
#[cfg(not(target_family = "wasm"))]
fn enter_tests(packages: &mut Vec<Package>, root: &Path, base: PathBuf) {
    let mut tests = packages[0].clone();
    tests.src = base;
    let package = std::mem::replace(&mut packages[0], tests);
    packages.push(package);
    if let Some(name) = package::manifest_name(root) {
        let id = packages.len() - 1;
        packages[0].deps.insert(name.replace('-', "_"), id);
    }
}

/// Open a single file argument, auto-detecting an enclosing package manifest
/// (`shiki.toml`) when the file lives under its `src/` directory (#281).
/// If manifest resolution fails for a standalone file with no imports, fall
/// back to running the file directly so loose scripts under a broken manifest
/// keep working.
#[cfg(not(target_family = "wasm"))]
fn open_file(file: &str, options: &package::Options, cmd: &str) -> Result<Project, package::Error> {
    let path = Path::new(file);
    if let Some(root) = frontend::owning_package_dir(path) {
        return resolve_or_standalone(&root, path, options, cmd);
    }
    Ok(Project::file(file))
}

#[cfg(not(target_family = "wasm"))]
fn resolve_or_standalone(
    root: &Path,
    path: &Path,
    options: &package::Options,
    cmd: &str,
) -> Result<Project, package::Error> {
    package::resolve_file(root, path, options, cmd).or_else(|err| {
        if !err.mandatory
            && path.is_file()
            && let Ok(src) = fs::read_to_string(path)
            && let Ok(tokens) = shiki_syntax::lex(&src)
            && !tokens
                .iter()
                .any(|t| t.kind == shiki_syntax::Kind::Ident && t.text(&src) == "import")
        {
            Ok(Project::file(&path.to_string_lossy()))
        } else {
            Err(err)
        }
    })
}

/// A temporary file in `dir` that atomically replaces a build output. It
/// gets the mode a newly created file gets (`mode` less the umask), not
/// the owner-only 0600 of a temporary file, so the output can be served
/// or shared like one written directly.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn output_file(dir: &Path, mode: u32) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::PermissionsExt;
        let mut builder = tempfile::Builder::new();
        builder.permissions(fs::Permissions::from_mode(mode));
        builder
    };
    #[cfg(not(unix))]
    let builder = {
        let _ = mode;
        tempfile::Builder::new()
    };
    builder.tempfile_in(dir)
}

/// `check` and `test` of a package also load its integration tests: every
/// module under `tests/` beside shiki.toml (ADR 0131). They live in an
/// internal package that depends on the package itself under its name
/// (with `_` for `-`), so `import geo` there is the package's entry module.
/// The entry is then imported like any other module, once, instead of
/// being the root file, and the test files are reached as `tests.FILE`, or
/// below another free name beside a `tests` module in `src/`.
#[cfg(not(target_family = "wasm"))]
fn integration_tests(project: &mut Project) {
    let Some(entry) = project
        .entry
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
    else {
        return;
    };
    let Some(package::IntegrationTests { modules, .. }) =
        package::attach_integration_tests(project)
    else {
        return;
    };
    project.source = Some(format!("import {entry} as module0\n"));
    project.extra.extend(modules);
}

/// The project for a command's optional file or directory argument.
#[cfg(not(target_family = "wasm"))]
fn open_project(
    path: Option<&str>,
    options: &package::Options,
    cmd: &str,
) -> Result<Project, package::Error> {
    if let Some(dir) = path
        && Path::new(dir).is_dir()
        && !Path::new(dir).join("shiki.toml").is_file()
    {
        return Project::file(dir).directory(cmd);
    }
    let mut project = package::resolve(path.map(Path::new), options, cmd)?;
    // check and test cover every module under src/, also those that no
    // import of the entry reaches (ADR 0131). A file whose name is not a
    // module name cannot be imported and is left out.
    if matches!(cmd, "check" | "test" | "bench") {
        let src = project.packages[0].src.clone();
        project.extra = package::shiki_files(&src)
            .iter()
            .filter(|file| **file != project.entry)
            .filter_map(|file| package::module_name(&src, file))
            .collect();
        integration_tests(&mut project);
    }
    Ok(project)
}

// Resolve the exact Stage 2 snapshot before any byte-changing host pass.
// Entry points and imported modules must go through the same sequence.
fn adapt_module(
    path: &Path,
    source: &mut String,
    rewrite: &mut Rewrite,
    iterator_only: bool,
    effect: impl Fn(&str, &str) -> bool,
    vectors: &mut host_source::VectorInputs,
) -> Fallible<()> {
    let written = source.clone();
    let path = path.display().to_string();
    #[cfg(not(target_family = "wasm"))]
    let mut place = {
        let (text, passes) = shiki_compiler::compiler_host::host_origin(source);
        let first =
            Origin::parse(&passes, &text, source).unwrap_or_else(|| Origin::between(&text, source));
        rewrite.trace(source, &text, &first);
        *source = text;
        first
    };
    #[cfg(target_family = "wasm")]
    let mut place = Origin::same(source);

    // Native SIMD needs the argument-bound text, before seed-only passes
    // such as dbg! expansion. The AST spans refer to the end of both passes.
    let prepared = (vectors.is_some() && *source != written).then(|| {
        let bound = std::mem::replace(&mut place, Origin::same(source));
        (source.clone(), bound)
    });
    let result = adapt_text(
        &path,
        source,
        &mut place,
        rewrite,
        iterator_only,
        effect,
        &written,
    );
    if let (Some(inputs), Some((text, bound))) = (vectors, prepared) {
        let seed = place;
        place = seed.after(&bound);
        inputs.insert(path.clone(), host_source::VectorInput { text, bound, seed });
    }
    host_source::record(&path, source, written, place);
    result
}

// `place` follows the text for diagnostics, and `rewrite` for the names in an
// editor. Both also do so when a later pass fails.
fn adapt_text(
    path: &str,
    source: &mut String,
    place: &mut Origin,
    rewrite: &mut Rewrite,
    iterator_only: bool,
    effect: impl Fn(&str, &str) -> bool,
    written: &str,
) -> Fallible<()> {
    let trace = NO_DBG.get() != Some(&true);
    let original = (trace && written.contains("dbg")).then_some(written);
    *place = bindings::adapt(source, rewrite, effect).after(place);
    *place = builtin_args::translate(source, rewrite)?.after(place);
    host_source::check_awaits(path, source)?;
    let (text, pass) = host_source::prepare_translated(path, source.clone(), trace, original);
    rewrite.trace(source, &text, &pass);
    *source = text;
    *place = pass.after(place);
    // Keep the translated text available for diagnostics if a cursor is invalid.
    let before = source.contains("generator").then(|| source.clone());
    let lowered = streams::lower(source, iterator_only);
    if let Some(before) = before {
        match &lowered {
            Ok(origin) => rewrite.trace(&before, source, origin),
            Err(_) => rewrite.compare(&before, source),
        }
    }
    *place = lowered?.after(place);
    Ok(())
}

// Keep the text the caller supplied separate from the seed's rewritten
// modules. Watch compares disk bytes, and the LSP publishes original spans.
#[derive(Default)]
struct LoadReport {
    native: bool,
    javascript_core: bool,
    // Whether to link the prelude with the limits of Wasm.
    wasm: bool,
    wasi: bool,
    iterator_only: bool,
    simd_sources: Option<Vec<(String, String)>>,
    // The types with a vector as written, if the caller shows types.
    vectors: Option<std::collections::HashMap<Span, String>>,
    // Import keys in linker file order, including package-local names.
    modules: Vec<String>,
    library: Option<Vec<(String, String)>>,
    // The path of each module in `library`.
    paths: Vec<String>,
    original: Vec<(String, String)>,
    // How the seed's text of each of these files follows from the original.
    rewrites: Vec<Rewrite>,
    #[cfg(not(target_family = "wasm"))]
    virtual_files: std::collections::BTreeSet<usize>,
    bindings: Vec<Diagnostic>,
    additional: Vec<Diagnostic>,
    // The REPL links its submissions as functions and joins them before the
    // passes that check the program.
    #[cfg(not(target_family = "wasm"))]
    assemble: Option<shiki_interpreter::Assemble>,
}

impl LoadReport {
    /// The span in the text that the caller supplied, or `None` for text
    /// that only the seed reads.
    fn original_span(&self, span: Span) -> Option<Span> {
        let (Some((_, text)), Some(rewrite)) =
            (self.original.get(span.file), self.rewrites.get(span.file))
        else {
            return Some(span);
        };
        if span.is_synthetic() {
            return Some(span);
        }
        rewrite
            .back(span)
            .filter(|s| text.get(s.start..s.end).is_some())
    }

    /// As `original_span`, or else the closest original text.
    fn closest_span(&self, files: &[(String, String)], span: Span) -> Span {
        self.original_span(span).unwrap_or_else(|| {
            host_source::original_span(&files[span.file].1, &self.original[span.file].1, span)
        })
    }

    fn merge(
        mut self,
        mut errors: Vec<Diagnostic>,
        files: &mut [(String, String)],
    ) -> Vec<Diagnostic> {
        errors.extend(std::mem::take(&mut self.additional));
        for d in &mut errors {
            d.span = self.closest_span(files, d.span);
        }
        for (file, original) in files.iter_mut().zip(self.original) {
            file.1 = original.1;
        }
        errors.extend(self.bindings);
        errors.sort_by_key(|d| d.span);
        errors.dedup_by_key(|d| (d.span, d.code));
        errors
    }
}

#[cfg(not(target_family = "wasm"))]
fn uses_octets_stage2(source: &str) -> bool {
    if !source.contains("Bytes") && !source.contains("ByteBuf") {
        return false;
    }
    shiki_syntax::lex_recovering(source).0.into_iter().any(|t| {
        t.kind == shiki_syntax::Kind::Ident && matches!(t.text(source), "Bytes" | "ByteBuf")
    })
}

#[cfg(not(target_family = "wasm"))]
fn uses_events_stage2(source: &str) -> bool {
    if !source.contains("Broadcast") {
        return false;
    }
    let mut prev = "";
    let mut found = false;
    for t in shiki_syntax::lex_recovering(source).0 {
        if matches!(
            t.kind,
            shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
        ) {
            continue;
        }
        let word = t.text(source);
        if t.kind == shiki_syntax::Kind::Ident
            && matches!(word, "Broadcast" | "BroadcastReceiver" | "BroadcastRecv")
        {
            if matches!(prev, "struct" | "enum" | "type") {
                return false;
            }
            found = true;
        }
        prev = word;
    }
    found
}

#[cfg(not(target_family = "wasm"))]
const STAGE2_SYNC_EVENTS_SOURCE: &str =
    "module std.sync_events\n\npub enum BroadcastRecv[T] { Item(T), Lagged(Int), Closed }\n";

#[cfg(not(target_family = "wasm"))]
fn mark_bundled(entry: &mut String, module: &str) {
    // Same source-graph metadata as resolve.with_bundled. The first field
    // contains the package edges and stays intact when a provider is added.
    entry.push(if entry.contains('\0') { ',' } else { '\0' });
    entry.push('+');
    entry.push_str(module);
}

#[cfg(not(target_family = "wasm"))]
fn gather_analysis_modules(
    project: &Project,
    entry_path: &str,
    entry_source: String,
) -> Vec<stage2_query::AnalysisModuleInput> {
    let entry_key = if project.source.is_some() && entry_path.starts_with("std.") {
        entry_path.to_owned()
    } else {
        project.entry_key()
    };
    let mut inputs = vec![(entry_key.clone(), entry_path.to_owned(), entry_source)];
    let mut modules = BTreeMap::new();
    if !entry_key.starts_with('@') {
        mark_bundled(&mut inputs[0].0, &entry_key);
        modules.insert((0usize, entry_key), 0usize);
    }
    let mut pending: Vec<_> = project
        .extra
        .iter()
        .rev()
        .map(|name| (0, name.clone()))
        .collect();
    let mut scan_idx = 0usize;
    let mut packages = vec![0usize];
    loop {
        while scan_idx < inputs.len() {
            let pkg = packages[scan_idx];
            let cur_key = inputs[scan_idx].0.split('\0').next().unwrap_or("");
            // Push hidden prelude modules first on the LIFO stack so written
            // imports load before hidden modules (matching `resolve.order` and
            // `compiler/cli.shiki`).
            if cur_key != "std.sync_events" && uses_events_stage2(&inputs[scan_idx].2) {
                pending.push((0, "std.sync_events".to_owned()));
            }
            if cur_key != "std.octets" && uses_octets_stage2(&inputs[scan_idx].2) {
                pending.push((0, "std.octets".to_owned()));
            }
            if let Ok(imports) = crate::imports::parse_imports(&inputs[scan_idx].2) {
                pending.extend(imports.into_iter().rev().map(|i| (pkg, i.path)));
            }
            scan_idx += 1;
        }
        let Some((from, id, name, module)) =
            std::iter::from_fn(|| pending.pop()).find_map(|(from, name)| {
                if name == "std.sync_events" || name == "std.octets" {
                    return (!modules.contains_key(&(0, name.clone()))).then_some((
                        from,
                        0,
                        name.clone(),
                        name,
                    ));
                }
                let (id, module) = project.resolve(from, &name);
                if project
                    .generated(id, &module)
                    .is_some_and(|generated| !generated.contains_key(&module))
                {
                    return None;
                }
                (!modules.contains_key(&(id, module.clone()))).then_some((from, id, name, module))
            })
        else {
            break;
        };
        if module == "std.oneshot" {
            modules.insert((id, module), 0);
            continue;
        }
        let (path_display, content) = if module == "std.sync_events" {
            (
                "<std.sync_events>".to_owned(),
                Ok(STAGE2_SYNC_EVENTS_SOURCE.to_owned()),
            )
        } else {
            let path = project.module_file(id, &module);
            let display = if module.starts_with("std.") && !path.is_file() {
                format!("<{module}>")
            } else {
                path.display().to_string()
            };
            let content = if module.starts_with("std.") && !path.is_file() {
                if let Some(patched) = shiki_compiler::compiler_host::provider_source(&module) {
                    mark_bundled(&mut inputs[0].0, &module);
                    Ok(patched.to_owned())
                } else if let Some(base) = shiki_interpreter::standard_module(&module) {
                    mark_bundled(&mut inputs[0].0, &module);
                    let mut text = base.to_owned();
                    if let Some(ext) = shiki_interpreter::standard_extension(&module) {
                        text.push_str(ext);
                    }
                    Ok(text)
                } else {
                    project.read_module(id, &module, || fs::read_to_string(&path))
                }
            } else {
                project.read_module(id, &module, || fs::read_to_string(&path))
            };
            (display, content)
        };
        let Ok(content) = content else {
            pending.extend(hints::enclosing(&name).map(|m| (from, m)));
            continue;
        };
        let key = if name.starts_with("std.") {
            name
        } else {
            project.module_key(id, &module)
        };
        modules.insert((id, module), inputs.len());
        inputs.push((key, path_display, content));
        packages.push(id);
    }
    inputs
        .into_iter()
        .map(|(key, path, source)| stage2_query::AnalysisModuleInput { key, path, source })
        .collect()
}

fn load_source(
    project: &Project,
    sources: &mut Vec<(String, String)>,
    source: String,
    prelude: bool,
    report: Option<&mut LoadReport>,
) -> Fallible<shiki_syntax::Program> {
    load_snapshot(project, sources, source, prelude, report, |path| {
        fs::read_to_string(path)
    })
    .map_err(|mut d| {
        project.explain_import(&mut d, sources);
        d
    })
}

fn local_std_key(package: usize, module: &str) -> String {
    if package == 0 {
        format!("#local.{module}\0{module}#")
    } else {
        format!("#{package}.{module}\0{module}#{package}")
    }
}

/// Keep the linker's diagnostics for malformed and mismatched headers.
fn hide_matching_header(source: &mut String, module: &str) {
    use shiki_syntax::Kind;
    let (tokens, _) = shiki_syntax::lex_recovering(source);
    let mut tokens = tokens
        .iter()
        .filter(|t| t.kind != Kind::Trivia)
        .skip_while(|t| t.kind == Kind::Newline || t.text(source) == ";");
    let Some(start) = tokens.next().filter(|t| t.text(source) == "module") else {
        return;
    };
    let mut end = start.span.end;
    let mut name = String::new();
    for t in tokens.take_while(|t| t.kind != Kind::Newline && t.text(source) != ";") {
        name.push_str(t.text(source));
        end = t.span.end;
    }
    if name == module && imports::parse_imports(source).is_ok() {
        source.replace_range(start.span.start..end, &" ".repeat(end - start.span.start));
    }
}

fn load_snapshot(
    project: &Project,
    sources: &mut Vec<(String, String)>,
    mut source: String,
    prelude: bool,
    mut report: Option<&mut LoadReport>,
    read: impl Fn(&Path) -> io::Result<String>,
) -> Fallible<shiki_syntax::Program> {
    use shiki_interpreter::ir::prelude;
    // Resolve imports once, in the same preorder as the linker. Do not
    // reopen a file between declaration discovery and translation.
    let mut sync = shiki_interpreter::sync_api::Prelude::default();
    let mut inputs = vec![("@".to_owned(), source.clone())];
    let mut paths = vec![sources[0].0.clone()];
    let mut bundled_inputs = vec![false];
    let mut modules = BTreeMap::new();
    let mut pending: Vec<_> = project
        .extra
        .iter()
        .rev()
        .map(|name| (0, name.clone()))
        .collect();
    let mut package = 0;
    loop {
        let text = &inputs.last().unwrap().1;
        sync.declare(text);
        if let Ok(imports) = crate::imports::parse_imports(text) {
            pending.extend(imports.into_iter().rev().map(|i| (package, i.path)));
        }
        let Some((id, name, module)) =
            std::iter::from_fn(|| pending.pop()).find_map(|(from, name)| {
                let (id, module) = project.resolve(from, &name);
                // The contract reports an import that it does not have.
                if project
                    .generated(id, &module)
                    .is_some_and(|generated| !generated.contains_key(&module))
                {
                    return None;
                }
                (!modules.contains_key(&(id, module.clone()))).then_some((id, name, module))
            })
        else {
            break;
        };
        let path = project.module_file(id, &module);
        let content = project.read_module_origin(id, &module, || read(&path));
        let Ok((content, bundled)) = content else {
            break;
        };
        bundled_inputs.push(bundled);
        // The key of `resolve.load_with`, with the id of the package.
        let key = if !bundled && module.starts_with("std.") {
            local_std_key(id, &module)
        } else if id == 0 || name.starts_with("std.") {
            name
        } else {
            format!("{name}\0{module}#{id}")
        };
        modules.insert((id, module), inputs.len());
        inputs.push((key, content));
        paths.push(path.display().to_string());
        package = id;
    }
    if let Some(r) = report.as_deref_mut() {
        r.modules.push(project.entry_key());
        r.original.push((sources[0].0.clone(), source.clone()));
    }
    #[cfg(not(target_family = "wasm"))]
    if !frontend::handed_off() {
        frontend::guard_unmigrated_sources(current_command(), &inputs, &project.extra)?;
    } else if let Some(reason) = inputs
        .iter()
        .find_map(|(_, s)| stage2_detect::stage_a_requires_stage2_source(s))
    {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            format!("package requires Stage 2 ({reason}) and cannot fall back to Stage 0"),
        ));
    }
    #[cfg(not(target_family = "wasm"))]
    let mut bindings = frontend::prepare_host(&inputs, &project.extra)?;
    // Preserve the original snapshot for the direct emitters. Project interpolations
    // for the frozen parser only, using the same lexer as Stage 2.
    #[cfg(not(target_family = "wasm"))]
    if frontend::primary() == "stage0" {
        let mut projected_inputs: Vec<(String, String)> = Vec::with_capacity(inputs.len());
        let mut any_projected = false;
        for (file, (key, text)) in inputs.iter().enumerate() {
            if stage2_detect::has_f_string(text)
                && shiki_syntax::parse_syntax(text).is_err()
                && let Some(cmd) = backend::source_emitter("emit-library-source")?
            {
                let translated = backend::emit_snapshot(cmd, text).map_err(|mut d| {
                    // Only the entry is among the sources by now.
                    if file > 0 {
                        d.span = Span::default();
                    }
                    d
                })?;
                // The guards above cannot see past an interpolation: the frozen
                // parser stops there. The pieces of the passes follow the text.
                let plain = translated
                    .rsplit_once('\0')
                    .map_or(translated.as_str(), |(text, _)| text);
                if let Some(reason) = stage2_detect::stage_a_requires_stage2_source(plain) {
                    return Err(frontend::needs_distributed_cli(reason));
                }
                projected_inputs.push((key.clone(), plain.to_owned()));
                any_projected = true;
                shiki_compiler::compiler_host::register_source(text.clone(), translated);
            } else {
                projected_inputs.push((key.clone(), text.clone()));
            }
        }
        if any_projected
            && let Some(reason) = stage2_detect::stage0_only_reason_for_sources(
                &projected_inputs,
                frontend::guidance(),
            )
        {
            return Err(frontend::needs_distributed_cli(reason));
        }
    }
    #[cfg(target_family = "wasm")]
    if let Some(reason) = inputs
        .iter()
        .find_map(|(_, s)| stage2_detect::stage0_only_reason(s, stage2_detect::Guidance::Syntax))
    {
        return Err(Diagnostic::new(
            "SHK-B002",
            Span::default(),
            stage2_detect::playground_stage2_unsupported_message(reason),
        ));
    }
    #[cfg(target_family = "wasm")]
    let mut bindings = Vec::<Diagnostic>::new();
    let mut ids = vec![None; inputs.len()];
    ids[0] = Some(0);
    // Whether `module`, imported by a module of `package`, exports the effect.
    let open = |package: usize, module: &str| {
        let key = project.resolve(package, module);
        let index = *modules.get(&key)?;
        Some((key.0, inputs[index].1.as_str()))
    };
    let effect = |package: usize| {
        move |module: &str, name: &str| bindings::exports_effect(&open, package, module, name)
    };
    let mut rewrite = Rewrite::default();
    let iterator_only = report.as_ref().is_some_and(|r| r.iterator_only);
    let mut vectors = report
        .as_ref()
        .filter(|r| r.native && inputs.iter().any(|(_, text)| text.contains("Simd")))
        .map(|_| Default::default());
    let adapted = adapt_module(
        &project.entry,
        &mut source,
        &mut rewrite,
        iterator_only,
        effect(0),
        &mut vectors,
    );
    if let Some(r) = report.as_deref_mut() {
        r.rewrites.push(rewrite);
    }
    if let Err(d) = adapted {
        sources[0].1 = source;
        return Err(d);
    }
    let mut translation_error = None;
    // `--target wasm-gc` links its prelude as a hidden module (ADR 0288).
    use shiki_interpreter::bytes as octets;
    let dense = inputs.iter().any(|(_, s)| octets::used(s));
    // Map is a hidden prelude type in Core. Its constructor and the
    // assertion can be in different source files. Ignore comments and text.
    let mentions = |word: &str| {
        inputs.iter().any(|(_, s)| {
            s.contains(word)
                && shiki_syntax::lex_recovering(s)
                    .0
                    .iter()
                    .any(|t| t.text(s) == word)
        })
    };
    let prelude = prelude
        || dense
        || (report.as_ref().is_some_and(|r| r.native) && mentions("assert") && mentions("Map"));
    // Explicit Core needs the lazy flat_map adapters. Auto and legacy must
    // retain the interpreter's built-in iterators and original type scope.
    #[cfg(not(target_family = "wasm"))]
    let prelude = prelude
        // Derivatives return Result. Stage 0 native/JIT needs its ordinary
        // prelude methods even when there are no collection operations.
        || report.as_ref().is_some_and(|r| r.native)
            && backend::differentiates(&inputs)
            && ["unwrap", "unwrap_or", "unwrap_err", "unwrap_or_else", "is_ok", "is_err", "ok", "err", "expect"].iter().any(|name| mentions(name))
        || pipeline::native_core()
            && matches!(current_command(), "run" | "build")
            && mentions("flat_map");
    // The Rust JS Core emitter needs the same collection representations as Stage 2.
    let prelude = prelude
        || report.as_ref().is_some_and(|r| r.javascript_core)
            && ["Map", "Set", "BinaryHeap", "flat_map", "Iterator", "parse"]
                .iter()
                .any(|name| mentions(name));
    // A range used as a value calls the prelude. The raw emitter also
    // compares ordinary for loops byte for byte with the Shiki reference.
    let prelude = prelude
        || report.as_ref().is_some_and(|r| r.javascript_core)
            && env::var("SHIKI_OPT_DISABLE").as_deref() != Ok("all")
            && (mentions("..<") || mentions("..="));
    let mut extra = project.extra.clone();
    if dense && !modules.contains_key(&(0, octets::MODULE.to_owned())) {
        extra.push(octets::MODULE.into());
    }
    if prelude {
        extra.push(prelude::MODULE.into());
    }
    // The package of each file, by its id.
    let mut owners = vec![0];
    let result = shiki_syntax::load_package_with(
        &sync.prepare(&source),
        &extra,
        |from, name| {
            if prelude && name == prelude::MODULE {
                return (0, name.into());
            }
            let resolved = project.resolve(from, name);
            // The Rust evaluator and JS emitter use the frozen linker's names
            // for exact arithmetic, ordering and display. Keep the same private
            // namespace as cli.gather without changing package visibility.
            if resolved.1.starts_with("std.")
                && let Some(&index) = modules.get(&resolved)
                && !bundled_inputs[index]
            {
                return (resolved.0, format!("#local.{}", resolved.1));
            }
            resolved
        },
        |package, module, id| {
            let shadow = module.strip_prefix("#local.");
            let module = shadow.unwrap_or(module);
            owners.resize(id + 1, package);
            if prelude && package == 0 && module == prelude::MODULE {
                debug_assert_eq!(id, sources.len());
                let mut text = prelude::stage0().to_owned();
                if let Some(r) = report.as_deref_mut() {
                    r.modules.push(module.into());
                    if r.wasm {
                        text = prelude::stage0_wasm();
                    }
                }
                text = prelude::beside(&text, &source).into_owned();
                sources.push((format!("<{module}>"), text.clone()));
                return Ok(text);
            }
            let path = project.module_file(package, module);
            let (mut content, bundled) =
                if let Some(&index) = modules.get(&(package, module.to_owned())) {
                    ids[index] = Some(id);
                    (inputs[index].1.clone(), bundled_inputs[index])
                } else {
                    project
                        .read_module_origin(package, module, || read(&path))
                        .map_err(|e| project.not_found(package, module, &path, e))?
                };
            // The frozen syntax library must also load these modules on its
            // own. Link the wrappers that require the extended prelude here.
            if bundled && let Some(extension) = shiki_interpreter::standard_extension(module) {
                content.push_str(extension);
            }
            if let Some(r) = report.as_deref_mut() {
                // Use the linker's identity even when the first import was
                // unqualified (e.g. journal inside the plot dependency).
                r.modules.push(if !bundled && module.starts_with("std.") {
                    local_std_key(package, module)
                } else if package == 0 || module.starts_with("std.") {
                    module.to_owned()
                } else {
                    format!("#{package}.{module}\0{module}#{package}")
                });
                #[cfg(not(target_family = "wasm"))]
                if project.packages[package].registry || bundled {
                    r.virtual_files.insert(id);
                }
                r.original
                    .push((path.display().to_string(), content.clone()));
            }
            debug_assert_eq!(id, sources.len());
            let mut rewrite = Rewrite::default();
            if let Err(mut d) = adapt_module(
                &path,
                &mut content,
                &mut rewrite,
                iterator_only,
                effect(package),
                &mut vectors,
            ) {
                d.span.file = id;
                translation_error.get_or_insert(d);
            }
            if let Some(r) = report.as_deref_mut() {
                r.rewrites.push(rewrite);
            }
            sources.push((path.display().to_string(), content.clone()));
            let mut prepared = sync.prepare(&content);
            // The linker compares the optional header with its internal key.
            // Elide only a matching declaration in its private input, keeping
            // byte offsets and the original source for diagnostics.
            if shadow.is_some() {
                hide_matching_header(&mut prepared, module);
            }
            Ok(prepared)
        },
    );
    let result = result.map_err(|mut d| {
        // Import diagnostics are relocated before user_names runs.
        if let Some(local) =
            imports::mismatched(&d.message).and_then(|name| name.strip_prefix("#local."))
        {
            d.message = format!("module name does not match '{local}'");
        }
        let package = owners.get(d.span.file).copied().unwrap_or(0);
        hints::import_item(project, package, &mut d, &read);
        d
    });
    sources[0].1 = source;
    bindings.retain_mut(|d| {
        if let Some(id) = ids[d.span.file] {
            d.span.file = id;
            true
        } else {
            false
        }
    });
    if let Some(r) = report.as_deref_mut() {
        r.bindings = bindings;
    } else if let Some(first) = bindings.into_iter().next() {
        if let Some(index) = ids.iter().position(|&id| id == Some(first.span.file)) {
            sources[first.span.file].1 = inputs[index].1.clone();
        }
        return Err(first);
    }
    if let Some(r) = report.as_deref_mut()
        && r.library.is_some()
    {
        r.library = Some(inputs);
        r.paths = paths;
    }

    let mut program = translation_error.map_or(result, Err)?;
    #[cfg(not(target_family = "wasm"))]
    if let Some(assemble) = report.as_deref().and_then(|r| r.assemble.as_ref()) {
        assemble(&mut program);
    }
    if dense {
        octets::install(&mut program, sources);
    }
    sync.install(&mut program, sources)?;
    parallel::prepare(&mut program, sources, prelude)?;
    // SIMD normalization type-checks the entire program, so nested task
    // operations must already be direct async calls (ADRs 0323 and 0328).
    let mut program = shiki_interpreter::prepare_host(program);
    numeric_methods::prepare(&mut program, sources)?;
    shiki_interpreter::bigint_keys::prepare(&mut program);
    shiki_interpreter::comptime_closures::prepare(&mut program)?;
    if shiki_interpreter::simd::uses(&program) {
        let file = sources.len();
        sources.push((
            shiki_interpreter::simd::SOURCE_NAME.into(),
            shiki_interpreter::simd::STUB_SOURCE.into(),
        ));
        let mut snapshot = report
            .as_ref()
            .is_some_and(|r| r.wasi || r.wasm || r.native)
            .then(|| shiki_interpreter::simd::Snapshot::new(&sources[..file]));
        let (additional, shown) = report
            .as_deref_mut()
            .map(|r| (&mut r.additional, r.vectors.as_mut()))
            .unzip();
        if let Some(kernels) = shiki_interpreter::simd::normalize_for_emitter(
            &mut program,
            file,
            additional,
            snapshot.as_mut(),
            shown.flatten(),
        )? {
            if let (Some(snapshot), Some(report)) = (snapshot, report) {
                let linked = report.modules.len();
                let mut files = snapshot.finish(&kernels, &mut report.modules, |file, edits| {
                    host_source::vector_source(
                        file,
                        &sources[file],
                        report.original.get(file),
                        vectors
                            .as_ref()
                            .and_then(|inputs| inputs.get(&sources[file].0)),
                        edits,
                    )
                })?;
                // The AST may have extra helper files (e.g. Parallel) after
                // the linked modules. Keep their span IDs through lowering,
                // then align the generated SIMD file with its module key.
                files.drain(linked..file);
                report.simd_sources = Some(files);
            }
            sources[file].1 = kernels;
        }
    }
    // Last, since it needs a program that passes the check (ADR 0377).
    shiki_interpreter::sync_api::resolve_closes(&mut program);
    Ok(program)
}

/// The values of `--wit` and `--world`.
type WitContract<'a> = (&'a str, Option<&'a str>);

fn execute(
    cmd: &str,
    project: &Project,
    sources: &mut Vec<(String, String)>,
    json: bool,
    (target, bindings, output, contract): (
        Option<&str>,
        Option<&str>,
        Option<&str>,
        Option<WitContract>,
    ),
    (timeout, policy_file, input, all, proof, explain): (
        u32,
        Option<&str>,
        RunInput,
        bool,
        ProofOptions,
        bool,
    ),
    tests: &testing::Options,
) -> Fallible<ExitCode> {
    #[cfg(target_family = "wasm")]
    let _ = (contract, explain);
    let origin = testing::Origin {
        rename: &|name| project.user_names(name),
        owned: &|file| project.owns(file),
    };
    #[cfg(not(target_family = "wasm"))]
    let _recording = (cmd == "profile").then(allocations::start);
    #[cfg(not(target_family = "wasm"))]
    let start = allocations::Sample::now();
    let wasmgc = matches!(cmd, "run" | "build") && target == Some("wasm-gc");
    // The direct emitter understands dbg! itself. Keep the exact input
    // before the host lowers it to a private block for the frozen parser.
    let entry = read_entry(project)?;
    #[cfg(not(target_family = "wasm"))]
    let wasi_entry = (matches!(target, Some("wasm") | None)
        && NO_DBG.get() != Some(&true)
        && entry.contains("dbg"))
    .then(|| entry.clone());
    let library = cmd == "build"
        && bindings.is_none()
        && matches!(target, Some("wit" | "component" | "browser"));
    let wasm_package =
        matches!(cmd, "build" | "run") && matches!(target, Some("wasm" | "wasm-gc") | None);
    let mut diagnostics = LoadReport {
        native: matches!(target, Some("native" | "jit"))
            && pipeline::requested() != pipeline::Requested::Legacy,
        javascript_core: target == Some("js"),
        wasm: wasmgc,
        iterator_only: matches!(target, Some("jit" | "wasm-gc" | "wasip2")),
        #[cfg(not(target_family = "wasm"))]
        wasi: (matches!(target, Some("wasm" | "wasip2")) || cmd == "build" && target.is_none())
            && !pipeline::use_runner(),
        library: library.then(Vec::new),
        ..Default::default()
    };
    #[cfg(not(target_family = "wasm"))]
    let watching = tests.watch;
    #[cfg(target_family = "wasm")]
    let watching = false;
    #[cfg(not(target_family = "wasm"))]
    let contract = match contract {
        Some((wit, world)) => {
            let packages = &project.packages[0].src;
            match interop::open_contract(wit, world, packages, policy_file, json) {
                Ok(contract) => {
                    let _ = project.generated.set(contract.sources().clone());
                    Some(contract)
                }
                Err(code) => return Ok(code),
            }
        }
        None => None,
    };
    let result = load_entry(
        project,
        sources,
        wasmgc
            || (cmd == "test" && target == Some("jit"))
            || (matches!(target, None | Some("native" | "jit" | "js" | "interpreter"))
                && matches!(cmd, "run" | "build")
                && numeric_methods::needs_array_prelude(&entry))
            || target == Some("gpu")
                && cfg!(feature = "gpu")
                && pipeline::requested() != pipeline::Requested::Legacy,
        entry,
        (all || watching
            || library
            || wasm_package
            || target == Some("wasip2")
            || (cmd == "run"
                && matches!(target, None | Some("jit" | "native" | "js" | "interpreter")))
            || (cmd == "test" && target == Some("jit"))
            || (cmd == "build" && matches!(target, Some("native" | "js"))))
        .then_some(&mut diagnostics),
    );
    #[cfg(not(target_family = "wasm"))]
    let snapshot = diagnostics.library.as_ref().map(|inputs| {
        let inputs = inputs.iter().zip(&diagnostics.paths);
        inputs
            .map(|((_, source), path)| (path.as_str(), source.as_str()))
            .collect::<Vec<_>>()
    });
    #[cfg(not(target_family = "wasm"))]
    if let (Some(contract), Some(inputs), Some(files)) =
        (&contract, &diagnostics.library, &snapshot)
    {
        let keyed = inputs.iter().map(|(k, s)| (k.as_str(), s.as_str()));
        if let Err(problems) = contract.check(&keyed.collect::<Vec<_>>()) {
            return Ok(interop::contract_failed(&problems, files, json));
        }
    }
    // Keep only physical inputs in the polling set. Hidden prelude
    // modules and generated default helpers do not exist on disk.
    let mut translated;
    let sources = if watching {
        translated = std::mem::replace(sources, diagnostics.original.clone());
        &mut translated
    } else {
        sources
    };
    if all {
        let mut status = ExitCode::SUCCESS;
        #[cfg(not(target_family = "wasm"))]
        let mut diags = Vec::new();
        #[cfg(not(target_family = "wasm"))]
        if cmd == "check"
            && let Some(p) = policy_file
        {
            let policy = match load_policy_for_check(p) {
                Ok(policy) => Some(policy),
                Err(d) => {
                    status = report(p, "", d, json);
                    None
                }
            };
            // Policy checks require a type-checked program; when parsing or
            // type checking fails, still report any SHK-I005 policy load error
            // above alongside the program diagnostics, and skip DB call checks.
            match result {
                Ok(program) => match shiki_interpreter::check(&program) {
                    Ok(checked) => {
                        if let Some(policy) = policy {
                            for mut d in policy.check_databases_all(&checked) {
                                d.span = program.origin(d.span);
                                diags.push(d);
                            }
                        }
                    }
                    Err(_) => diags = shiki_interpreter::collect_diagnostics(program),
                },
                Err(d) => diags = collect_diagnostics(Err(d), sources),
            }
        } else {
            diags = collect_diagnostics(result, sources);
        }
        #[cfg(target_family = "wasm")]
        let diags = collect_diagnostics(result, sources);
        for mut d in diagnostics.merge(diags, sources) {
            d.message = project.user_names(&d.message);
            let (path, source) = &sources[d.span.file];
            status = report(path, source, d, json);
        }
        return Ok(status);
    }
    if let Some(d) = std::mem::take(&mut diagnostics.bindings).into_iter().next() {
        // Stage 2 located this error in the text before any host rewrite.
        for (file, (_, text)) in sources.iter_mut().zip(diagnostics.original) {
            file.1 = text;
        }
        return Err(d);
    }
    // The target each command really routes to without --target: a
    // build with --bindings goes to interop's native default.
    let routed = target.unwrap_or(match cmd {
        "run" => "interpreter",
        _ if bindings.is_some() => "native",
        _ => "wasm",
    });
    // SIMD snapshot construction can reject a program before it reaches
    // the ordinary Core gate. Report that refusal on the same route.
    #[cfg(not(target_family = "wasm"))]
    if matches!(cmd, "run" | "build")
        && pipeline::native_core()
        && let Err(d) = &result
        && d.code == "SHK-B001"
    {
        pipeline::trace_sources(sources);
        pipeline::enter_runner(cmd, routed, d)?;
    }
    let mut program = result?;
    // A runtime error in a moved copy of source text (ADR 0161) is
    // reported where the text is.
    let located = |mut d: Diagnostic| {
        d.span = program.origin(d.span);
        if let Some(bt) = &mut d.backtrace {
            for frame in &mut bt.frames {
                frame.span = program.origin(frame.span);
            }
        }
        d
    };
    // A profile has no route, and counts the allocations made here.
    if cmd != "profile" {
        pipeline::trace_sources(sources);
    }
    // The direct emitters read the original text, where the frozen frontend
    // can need a rewrite. The places they report are in the former.
    #[cfg(not(target_family = "wasm"))]
    let emitted = |d: Diagnostic| -> Fallible<ExitCode> {
        let file = d.span.file;
        match diagnostics.original.get(file) {
            Some(written) if sources.get(file).is_none_or(|s| s.1 != written.1) => {
                Ok(report_with_sources(&diagnostics.original, d, json))
            }
            _ => Err(standard_caller(&program, sources, located(d))),
        }
    };
    #[cfg(not(target_family = "wasm"))]
    let loaded = allocations::Sample::now();
    // Diagnose command-only effects before the frozen seed tries to resolve
    // operations such as Process.exit that only the direct emitter knows.
    #[cfg(not(target_family = "wasm"))]
    if target == Some("wasip2")
        && !program
            .functions
            .iter()
            .any(|f| matches!(f.name.text.as_str(), "main" | "@::main"))
        && let Some(handler) = program
            .functions
            .iter()
            .find(|f| matches!(f.name.text.as_str(), "handle" | "@::handle"))
        && let Some(label) = handler
            .effects
            .labels
            .iter()
            .find(|s| matches!(s.as_str(), "FileSystem" | "Environment" | "Process"))
    {
        let d = Diagnostic::new(
            "SHK-B001",
            handler.name.span,
            format!("unsupported WASI HTTP proxy effect {label}"),
        );
        pipeline::wasip2_unsupported(cmd, &d);
        return Err(located(d));
    }
    let checked = match shiki_interpreter::check(&program) {
        Ok(checked) => checked,
        Err(first) => {
            return Ok(report_check_errors(
                project,
                &mut program,
                first,
                sources,
                json,
            ));
        }
    };
    #[cfg(not(target_family = "wasm"))]
    let checked_at = allocations::Sample::now();
    if cmd == "prove" {
        #[cfg(not(target_family = "wasm"))]
        return Ok(
            if prove::run(&program, &checked, timeout, json, &proof, sources, None) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            },
        );
        #[cfg(target_family = "wasm")]
        {
            let _ = (timeout, proof);
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "proof requires native CLI",
            ));
        }
    }
    // The canonical Core IR of the program (ADR 0261, ADR 0263): the input
    // the Core pipeline verifies and runs, written without running anything.
    if cmd == "build" && target == Some("core-ir") {
        if bindings.is_some() {
            let d = Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "--target core-ir writes the Core IR dump; it cannot generate --bindings",
            );
            return Ok(report_with_sources(sources, d, json));
        }
        return dump_core_ir(&checked, sources, output, json, located);
    }
    // A package build without -o writes to target/ beside shiki.toml, not
    // into src/ (ADR 0131): outputs are named as if the entry were there.
    #[cfg(not(target_family = "wasm"))]
    let root = project.package_root();
    #[cfg(not(target_family = "wasm"))]
    let output_name = || -> Fallible<PathBuf> {
        Ok(match (&root, cmd, output) {
            (Some(root), "build", None) => {
                let dir = root.join("target");
                fs::create_dir_all(&dir).map_err(|e| {
                    Diagnostic::new(
                        "SHK-I001",
                        Span::default(),
                        format!("{}: {e}", dir.display()),
                    )
                })?;
                dir.join(project.entry.file_name().unwrap_or_default())
            }
            _ => project.entry.clone(),
        })
    };
    // The TIFF adapter imports std.numpy for Page.to_ndarray. Its presence
    // in an export-only dependency graph does not require the numerical
    // emitter, which resolves even unused host codecs. Keep explicit imports
    // and the existing tensor checks on the numerical path.
    #[cfg(not(target_family = "wasm"))]
    let has_numeric_imports = || {
        diagnostics.modules.iter().any(|m| m == "std.linalg")
            || (diagnostics.modules.iter().any(|m| m == "std.numpy")
                && (!diagnostics.modules.iter().any(|m| m == "std.plot.export")
                    || diagnostics.modules.iter().zip(&diagnostics.original).any(
                        |(name, (_, source))| {
                            name != "std.tiff"
                                && source.contains("std.numpy")
                                && imports::parse_imports(source).is_ok_and(|imports| {
                                    imports.iter().any(|i| i.path == "std.numpy")
                                })
                        },
                    )))
    };
    #[cfg(not(target_family = "wasm"))]
    let wasm_simd = diagnostics
        .simd_sources
        .as_deref()
        .filter(|_| diagnostics.wasm || diagnostics.wasi);
    #[cfg(not(target_family = "wasm"))]
    if matches!(cmd, "run" | "build") && target == Some("wasm-gc") {
        let packed_lanes = sources.iter().any(|(p, _)| p == "<complex>")
            || checked.typed_spans().any(|(_, t)| {
                matches!(
                    t,
                    shiki_interpreter::Ty::Narrow(shiki_syntax::Dtype::F32)
                        | shiki_interpreter::Ty::Numeric(
                            shiki_syntax::Numeric::Tensor(..) | shiki_syntax::Numeric::Complex(_)
                        )
                ) || matches!(
                    t,
                    shiki_interpreter::Ty::Array(e)
                        if matches!(
                            e.as_ref(),
                            shiki_interpreter::Ty::Narrow(shiki_syntax::Dtype::F32)
                                | shiki_interpreter::Ty::Numeric(shiki_syntax::Numeric::Complex(_))
                        )
                )
            });
        // SIMD is already lowered in the seed AST. If Core rejects a
        // sibling feature, the package emitter needs those same kernels.
        let files = wasm_simd.unwrap_or(&diagnostics.original);
        let numeric = wasm_simd.is_some()
            || has_numeric_imports()
            || packed_lanes
            || backend::differentiates(&diagnostics.original);
        // Preserve the seed scheduler when it can handle the program. The
        // direct Shiki emitter also supports clocks, entropy and normalization.
        let async_main = program
            .functions
            .iter()
            .find(|f| f.asynchronous && matches!(f.name.text.as_str(), "main" | "@::main"));
        let host = async_main.is_some_and(|f| {
            f.effects.labels.contains("Clock") || f.effects.labels.contains("Random")
        }) || diagnostics.modules.iter().any(|m| m == "std.text");
        // Another emitter would only hide a compiler bug in this one.
        let bug = |d: &Diagnostic| d.code == shiki_interpreter::ir::INTERNAL;
        let (mut bytes, direct) = if packed_lanes
            && bindings.is_none()
            && pipeline::requested() != pipeline::Requested::Legacy
        {
            match backend::numeric_wasmgc(files, &diagnostics.modules) {
                Ok(bytes) => (bytes, true),
                Err(e) if backend::terminal(&e) => {
                    pipeline::unsupported(cmd, "wasm-gc", &e);
                    return emitted(e);
                }
                Err(e) => match pipeline::try_wasmgc(cmd, &checked, false) {
                    Ok(bytes) => (bytes, false),
                    Err(second) => {
                        pipeline::unsupported_twice(cmd, "wasm-gc", &e, &second);
                        if bug(&second) {
                            return Err(located(second));
                        }
                        return emitted(e);
                    }
                },
            }
        } else if (numeric || host)
            && bindings.is_none()
            && pipeline::requested() != pipeline::Requested::Legacy
        {
            match pipeline::try_wasmgc(cmd, &checked, false) {
                Ok(bytes) => (bytes, false),
                Err(d) if bug(&d) => {
                    pipeline::unsupported(cmd, "wasm-gc", &d);
                    return Err(located(d));
                }
                Err(first) => match backend::numeric_wasmgc(files, &diagnostics.modules) {
                    Ok(bytes) => (bytes, true),
                    Err(e) => {
                        pipeline::unsupported_twice(cmd, "wasm-gc", &first, &e);
                        return emitted(e);
                    }
                },
            }
        } else {
            (
                pipeline::wasmgc(cmd, &checked, bindings.is_some()).map_err(located)?,
                false,
            )
        };
        if direct {
            pipeline::enter_direct(cmd, "wasm-gc");
        }
        if async_main.is_some() {
            backend::wasmgc::mark_async(&mut bytes);
        }
        if cmd == "run" {
            if let Err(d) = backend::wasmgc::run(&bytes, policy_file) {
                if direct {
                    return emitted(d);
                }
                return Err(located(d));
            }
        } else {
            let dest = frontend::wasm_build_destination(
                Some(&project.entry),
                project.package_root().as_deref(),
                output,
            );
            if output.is_none()
                && let Some(dir) = dest.parent()
                && !dir.as_os_str().is_empty()
            {
                fs::create_dir_all(dir)
                    .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), e.to_string()))?;
            }
            backend::wasmgc::build(&project.entry, &dest, &bytes, json)?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    // The export codecs need the portable provider facades and the same
    // reachable Shiki monomorphizer as const-generic Matrix and NDArray.
    #[cfg(not(target_family = "wasm"))]
    let export = matches!(target, Some("native" | "jit"))
        && diagnostics.modules.iter().any(|m| m == "std.plot.export");
    #[cfg(not(target_family = "wasm"))]
    let mut numeric = if (cmd == "run"
        || (cmd == "build" && matches!(target, Some("native" | "js")) && bindings.is_none()))
        && policy_file.is_none()
        && pipeline::requested() != pipeline::Requested::Legacy
        && !(cmd == "build" && target == Some("native") && pipeline::native_runner())
        && matches!(target, Some("native" | "jit" | "js" | "interpreter") | None)
        && !(export && target == Some("native"))
        && (export
            || matches!(target, Some("native" | "jit"))
                && numeric_methods::tensor_linear(&program, &checked)
            // Keep the seed's packed lowering where available. Host async
            // handlers use the task runner on a normal native run.
            || matches!(target, Some("native" | "jit"))
                && diagnostics.simd_sources.is_some()
                && (cmd == "build" || !program.functions.iter().any(|f| f.name.text == "main" && f.asynchronous))
                && shiki_interpreter::ir::lower_checked_to_core(&checked).is_err()
            || target == Some("jit") && program.functions.iter().any(|f| f.generator)
            || has_numeric_imports()
                && (target == Some("jit")
                    || pipeline::requested() == pipeline::Requested::Core
                    || checked.typed_spans().any(|(_, t)| {
                        matches!(
                            t,
                            shiki_interpreter::Ty::Numeric(shiki_syntax::Numeric::Tensor(..))
                        )
                    }))) {
        match backend::numeric_core(
            diagnostics
                .simd_sources
                .as_ref()
                .unwrap_or(&diagnostics.original),
            &diagnostics.modules,
        ) {
            Ok(package) => Some(package),
            // Let an automatic Native run try the ordinary runner when
            // numeric lowering cannot handle another method in the program.
            Err(d)
                if cmd == "run"
                    && target == Some("native")
                    && pipeline::requested() != pipeline::Requested::Core
                    && d.code == "SHK-B001" =>
            {
                None
            }
            Err(d) => return emitted(d),
        }
    } else {
        None
    };
    #[cfg(not(target_family = "wasm"))]
    let (specialized, core_sources) = if let Some(package) = &mut numeric {
        let config = shiki_interpreter::ir::opt::OptConfig::from_env()
            .map_err(|e| Diagnostic::new("SHK-B001", Span::default(), e.to_string()))?;
        let verified = shiki_interpreter::ir::opt::verify_jit(&mut package.core, &config)
            .map_err(|errors| shiki_interpreter::ir::internal(&errors))?;
        (Some(verified), package.sources.as_slice())
    } else {
        (None, sources.as_slice())
    };
    // --package --core consumes the supplied origins. Its spans already
    // index the written text, not the seed's copy with defaults stripped.
    // Provider facades and generated kernels have no user source to show.
    #[cfg(not(target_family = "wasm"))]
    let packaged = |mut d: Diagnostic| {
        let place = |span: Span| {
            let (path, _) = core_sources.get(span.file)?;
            let file = diagnostics.original.iter().position(|(p, _)| p == path)?;
            Some(Span { file, ..span })
        };
        d.span = place(d.span).unwrap_or_default();
        if let Some(bt) = &mut d.backtrace {
            bt.frames.retain_mut(|f| match place(f.span) {
                Some(span) => {
                    f.span = span;
                    true
                }
                None => false,
            });
        }
        report_project_diagnostic(project, &diagnostics.original, located(d), json)
    };
    // Before any side effect: --pipeline core refuses what the Core IR path
    // cannot run yet instead of falling back silently (ADR 0262).
    if matches!(cmd, "run" | "build") {
        let legacy_bindings = bindings
            .is_some_and(|b| !(cmd == "build" && target == Some("js") && b == "typescript"));
        if let Err(d) = pipeline::gate(cmd, routed, legacy_bindings) {
            let (path, source) = &sources[0];
            return Ok(report(path, source, d, json));
        }
    }
    // The Cranelift JIT (ADR 0274): the whole program compiled before any
    // of it runs, then run there alone, with no fallback.
    #[cfg(not(target_family = "wasm"))]
    if matches!(cmd, "run" | "test") && target == Some("jit") {
        let frontend = checked_at.time - start.time;
        let (mut places, mut refusal) = (None, None);
        let retry = |u: &shiki_interpreter::ir::Unsupported| {
            if cmd != "test" {
                return None;
            }
            match jit_tests::compile(&program, &diagnostics, u) {
                Ok(tests) => {
                    places = Some(tests.places);
                    Some(tests.jit)
                }
                Err(d) => {
                    refusal = d;
                    None
                }
            }
        };
        let compiled = match pipeline::jit(cmd, &checked, specialized.as_ref(), retry) {
            Ok(Some(compiled)) => compiled,
            // The test hook of --pipeline core: the evaluator, recorded as
            // the fallback it is.
            Ok(None) => {
                pipeline::enter_legacy(cmd, "jit");
                if cmd == "test" {
                    return testing::run(
                        &checked,
                        sources,
                        &project.entry,
                        json,
                        tests,
                        None,
                        origin,
                    );
                }
                checked.run(&mut io::stdout().lock()).map_err(located)?;
                return Ok(ExitCode::SUCCESS);
            }
            Err(_) if let Some(d) = refusal.take() => return emitted(d),
            Err(d) if specialized.is_some() => {
                return Ok(packaged(d));
            }
            Err(d) => return Ok(report_with_sources(sources, located(d), json)),
        };
        let mut timings = pipeline::Timings {
            frontend,
            jit: compiled.timings,
            execution: Default::default(),
            iterations: vec![],
        };
        if cmd == "test" {
            let code = testing::run_jit(
                &checked,
                &compiled,
                places.as_ref().map(|places| (places, &diagnostics)),
                sources,
                &project.entry,
                json,
                tests,
                origin,
                &mut timings.execution,
            )
            .map_err(located)?;
            pipeline::timings(cmd, &timings);
            return Ok(code);
        }
        let Some(main) = ["main", "@::main"]
            .iter()
            .find_map(|n| compiled.function(n))
            .filter(|&f| compiled.arity(f) == Some(0) && input.args.is_empty())
        else {
            pipeline::jit_unsupported(cmd);
            let d = Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "--target jit needs a main function without parameters",
            );
            return Ok(report_with_sources(sources, d, json));
        };
        pipeline::enter_jit(cmd);
        let began = std::time::Instant::now();
        let deadline = std::env::var("SHIKI_NATIVE_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| *n != 0)
            .map(shiki_interpreter::native_codegen::jit::Deadline::after);
        let result = compiled.run_entry(main, deadline);
        timings.execution = began.elapsed();
        if result.is_ok() {
            for _ in 0..pipeline::iterations() {
                let began = std::time::Instant::now();
                let _ = compiled.run_entry(main, deadline);
                timings.iterations.push(began.elapsed());
            }
        }
        pipeline::timings(cmd, &timings);
        return match result {
            Ok(_) => Ok(ExitCode::SUCCESS),
            Err(d) if specialized.is_some() => Ok(packaged(d)),
            Err(d) => Err(located(d)),
        };
    }
    // The interpreter's Core path (ADR 0263): lowered, verified and compiled
    // for the Phase 0 VM before anything runs, then run there alone. `auto`
    // reaches the evaluator below only when this rejected the program.
    if cmd == "run" && matches!(target, None | Some("interpreter")) {
        #[cfg(not(target_family = "wasm"))]
        if let Some(verified) = &specialized {
            // `auto` runs a program with other providers on the evaluator.
            match pipeline::prepare(cmd, "interpreter", || {
                shiki_interpreter::ir::compile(verified)
            }) {
                Ok(Some(vm)) => {
                    let main = vm
                        .function("main")
                        .or_else(|| vm.function("@::main"))
                        .ok_or_else(|| {
                            Diagnostic::new("SHK-B001", Span::default(), "missing main function")
                        })?;
                    return match vm.run_entry(
                        main,
                        verified.program().functions[main.0].signature.item.span,
                    ) {
                        Ok(_) => Ok(ExitCode::SUCCESS),
                        Err(d) => Ok(packaged(d)),
                    };
                }
                Ok(None) => {}
                Err(d) => return Ok(packaged(d)),
            }
        }
        match pipeline::interpreter(cmd, &checked, policy_file.is_some()) {
            Ok(Some(main)) => {
                main.run().map_err(located)?;
                return Ok(ExitCode::SUCCESS);
            }
            Ok(None) => {}
            Err(d) => return Ok(report_with_sources(sources, located(d), json)),
        }
    }
    if matches!(cmd, "run" | "build") && target == Some("gpu") {
        #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
        {
            if pipeline::requested() == pipeline::Requested::Legacy && cmd == "run" {
                pipeline::enter_legacy(cmd, "gpu");
                shiki_interpreter::gpu::with_device(|_| checked.run(&mut io::stdout().lock()))
                    .map_err(|e| Diagnostic::new("SHK-B002", Span::default(), e))?
                    .map_err(located)?;
                return Ok(ExitCode::SUCCESS);
            }
            if policy_file.is_some() || bindings.is_some() {
                return Err(Diagnostic::new(
                    "SHK-B001",
                    Span::default(),
                    "unsupported GPU options",
                ));
            }
            let program =
                shiki_interpreter::ir::lower_reachable(&checked, &["main"]).map_err(|u| {
                    located(u.diagnostic(|feature| format!("unsupported GPU Core {feature}")))
                })?;
            let destination = if cmd == "build" {
                Some(match output {
                    Some(p) => PathBuf::from(p),
                    None => output_name()?.with_extension(std::env::consts::EXE_EXTENSION),
                })
            } else {
                None
            };
            shiki_compiler::compiler_host::gpu_core(program, destination.as_deref(), || {
                pipeline::enter_direct(cmd, "gpu")
            })
            .map_err(located)?;
            return Ok(ExitCode::SUCCESS);
        }
        #[cfg(not(all(feature = "gpu", not(target_family = "wasm"))))]
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "GPU support requires the gpu feature",
        ));
    }
    #[cfg(not(target_family = "wasm"))]
    let named = output_name()?;
    if cmd == "build" || target.is_some_and(|t| t != "interpreter") {
        #[cfg(not(target_family = "wasm"))]
        if target == Some("js") {
            use backend::javascript::{self, Mode};
            let mode = match (cmd, bindings) {
                ("run", None) => Mode::Run(policy_file, &input.args),
                ("build", None) => Mode::Module,
                ("build", Some("typescript")) => Mode::Package,
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-B001",
                        Span::default(),
                        "the js target supports --bindings typescript only",
                    ));
                }
            };
            let name = root.as_deref().and_then(package::manifest_name);
            return javascript::compile(
                specialized.as_ref(),
                &program,
                &checked,
                core_sources,
                &named,
                output,
                mode,
                json,
                name.as_deref(),
                &|d| warn_with_sources(sources, located(d), json),
                input.minify,
            )
            .map(ExitCode::from)
            .map_err(|d| standard_caller(&program, sources, located(d)));
        }
        #[cfg(not(target_family = "wasm"))]
        if cmd == "build"
            && (bindings.is_some() || matches!(target, Some("wit" | "component" | "browser")))
        {
            // An emitter counts the modules of its snapshot and reads them as
            // written. `sources` has the files in the linker's order, some of
            // them rewritten, so report its errors in the snapshot itself.
            let refused = |mut d: Diagnostic, files: &[(&str, &str)]| {
                if d.span.file >= files.len() {
                    d.span = Span::default();
                }
                let files = files.iter().map(|&(path, text)| (path.into(), text.into()));
                report_project_diagnostic(project, &files.collect::<Vec<_>>(), d, json)
            };
            if let (Some(contract), Some(inputs), Some(files)) =
                (&contract, &diagnostics.library, &snapshot)
            {
                return interop::contract(contract, inputs, files, &named, output, json)
                    .or_else(|d| Ok(refused(d, files)));
            }
            if let (Some(inputs), Some(files)) = (&diagnostics.library, &snapshot) {
                let result = interop::component(
                    &program,
                    &checked,
                    inputs,
                    &named,
                    target.unwrap(),
                    output,
                    json,
                );
                let problems = match result {
                    Ok(()) => return Ok(ExitCode::SUCCESS),
                    Err(interop::Failure::Emitted(d)) => return Ok(refused(d, files)),
                    Err(interop::Failure::Checked(problems)) => problems,
                };
                let problems = problems.into_iter().map(located).collect();
                let mut reports = one_failure(sources, problems, json);
                let last = reports.pop().expect("a failure has a problem");
                for d in reports {
                    let _ = report_project_diagnostic(project, sources, d, json);
                }
                return Err(last);
            }
            return interop::build(
                &program,
                &checked,
                &named,
                target.unwrap_or("native"),
                bindings,
                output,
                json,
            )
            .map(|_| ExitCode::SUCCESS);
        }
        #[cfg(not(target_family = "wasm"))]
        if cmd == "build" && target == Some("native") {
            if input.release && pipeline::native_object(output) {
                let reason = shiki_compiler::compiler_host::native::Rejection::new(
                    "--release requires an executable",
                    &sources[0].0,
                    "",
                    0,
                    0,
                );
                pipeline::native_result(Some(&reason), true, explain, json);
                return Ok(ExitCode::FAILURE);
            }
            pipeline::validate_native_options()?;
        }
        // The interpreter's checks of the policy, and only the grants a
        // native or WASI program takes (ADR 0183, ADR 0188).
        #[cfg(not(target_family = "wasm"))]
        if let Some(p) = policy_file
            && let Err(e) = if target == Some("wasip2")
                || target.unwrap_or("wasm") == "wasm"
                    && !(if cmd == "build" {
                        pipeline::use_wasm_build_runner()
                    } else {
                        pipeline::use_runner()
                    }) {
                // The direct emitter gives both WASI targets one runtime.
                shiki_compiler::compiler_host::wasi_policy::snapshot(p, target == Some("wasip2"))
                    .map(drop)
            } else {
                backend::native_policy(p, target.unwrap_or("native"))
            }
        {
            let d = Diagnostic::new("SHK-I005", Span::default(), e);
            return Ok(report(p, "", d, json));
        }
        #[cfg(not(target_family = "wasm"))]
        if target.unwrap_or("wasm") == "wasm"
            && policy_file.is_none()
            && input.args.is_empty()
            && let Some(span) = frontend::large_wasi_body(&program)
        {
            if cmd == "build" && !pipeline::use_wasm_build_runner() {
                pipeline::large_function(span, sources);
                let d = Diagnostic::new("SHK-B001", span, pipeline::LARGE_FUNCTION);
                pipeline::unsupported(cmd, "wasm", &d);
                return Err(standard_caller(&program, sources, located(d)));
            }
            if cmd == "run" && !pipeline::native_core() {
                if pipeline::requested() == pipeline::Requested::Auto {
                    pipeline::large_function(span, sources);
                }
                pipeline::enter_large(cmd);
                checked
                    .check_bundle(true)
                    .inspect_err(pipeline::bundle_refused)
                    .map_err(|d| standard_caller(&program, sources, located(d)))?;
                let data = bundle::encode(project, sources);
                return backend::run_wasi(&data, json).map(ExitCode::from);
            }
        }
        #[cfg(not(target_family = "wasm"))]
        let compile = |package: bool| {
            backend::compile(
                specialized.as_ref(),
                &checked,
                // The WASI emitter understands the original syntax. Seed-only
                // rewrites such as Http.post -> Http.request would change its
                // operation names and source spans.
                if let Some(files) = wasm_simd {
                    files
                } else if package || export {
                    &diagnostics.original
                } else {
                    core_sources
                },
                &diagnostics.modules,
                wasi_entry.as_deref(),
                package,
                cmd == "run",
                target.unwrap_or("wasm"),
                output,
                &named,
                json,
                policy_file,
                tests.timeout_ms,
                &input.args,
            )
        };
        // Direct WASI compilation handles all `shiki build --target wasm`
        // (including omitted `--target`) under both `auto` and `core` without
        // falling back to the bundled interpreter (ADR 0373).
        // Derivatives always take the emitter for closed packages, as wasip2 does.
        #[cfg(not(target_family = "wasm"))]
        let direct = target.unwrap_or("wasm") == "wasm"
            && if cmd == "build" {
                !pipeline::use_wasm_build_runner()
            } else {
                !pipeline::use_runner()
                    && (pipeline::native_core() || checked.check_runner(true, false).is_err())
            };
        #[cfg(not(target_family = "wasm"))]
        let result = match compile(
            target == Some("wasip2")
                || wasm_simd.is_some()
                || direct && sources.len() > 1
                || matches!(target, Some("wasm") | None)
                    && backend::differentiates(&diagnostics.original),
        ) {
            Err(d)
                if direct
                    && sources.len() == 1
                    && !backend::terminal(&d)
                    && (d.message.starts_with("unsupported Core ")
                        || d.message.contains(": the WASI scheduler ")) =>
            {
                compile(true)
            }
            result => result,
        };
        #[cfg(not(target_family = "wasm"))]
        {
            let backend = target.unwrap_or("wasm");
            let native = cmd == "build" && backend == "native";
            if native && result.is_ok() {
                pipeline::native_result(None, false, explain, json);
                if explain {
                    explain_copies(&checked, sources, json);
                }
            } else if explain && result.is_ok() {
                explain_wasm(&checked, sources, true, json);
            }
            // The frontend accepted this program, so an error of the emitter's
            // own checker means that the emitter does not support it.
            let refused = |d: &Diagnostic| {
                d.code == "SHK-B001"
                    || matches!(backend, "wasm" | "wasip2")
                        && ["SHK-E", "SHK-M", "SHK-N", "SHK-P", "SHK-T"]
                            .iter()
                            .any(|kind| d.code.starts_with(kind))
            };
            if backend == "wasip2"
                && let Err(d) = &result
                && (refused(d) || d.code == shiki_interpreter::ir::INTERNAL)
            {
                pipeline::wasip2_unsupported(cmd, d);
            }
            let object = pipeline::native_object(output);
            if !matches!(backend, "native" | "wasm")
                || !matches!(&result, Err(d) if refused(d))
                || (object && !native)
            {
                if matches!(backend, "wasm" | "wasip2")
                    && let Err(d) = result
                {
                    return emitted(d);
                }
                return result
                    .map(ExitCode::from)
                    .map_err(|d| standard_caller(&program, sources, located(d)));
            }
            let error = result.unwrap_err();
            let mut rejection = None;
            if native {
                if !pipeline::use_runner() || object {
                    let (path, text) = core_sources.get(error.span.file).unwrap_or(&sources[0]);
                    rejection = Some(shiki_compiler::compiler_host::native::Rejection::new(
                        &error.message,
                        path,
                        text,
                        error.span.start,
                        error.span.end,
                    ));
                }
                // Only an explicit `legacy` bundles the runner (ADR 0368).
                if !pipeline::use_runner() || object {
                    pipeline::native_result(rejection.as_ref(), true, explain, json);
                    return Ok(ExitCode::FAILURE);
                }
            } else {
                if direct
                    && !pipeline::native_core()
                    && (error.message.starts_with("unsupported WASI ")
                        || error.message.starts_with("unsupported Core "))
                {
                    pipeline::unsupported(cmd, backend, &error);
                    return Err(standard_caller(&program, sources, located(error)));
                }
                pipeline::enter_runner(cmd, backend, &error)
                    .map_err(|d| standard_caller(&program, sources, located(d)))?;
            }
            // Preserve target-specific host restrictions, including handled effects.
            if cmd == "build" {
                checked.check_bundle(backend == "wasm").inspect_err(|d| {
                    pipeline::bundle_refused(d);
                    if native {
                        // Record the attempted route without a publication note.
                        pipeline::native_result(rejection.as_ref(), false, false, json);
                    }
                })
            } else {
                checked.check_runner(backend == "wasm", false)
            }
            .map_err(|d| standard_caller(&program, sources, located(d)))?;
            if cmd == "build" {
                return backend::publish_bundle(
                    &bundle::encode(project, sources),
                    backend,
                    &named,
                    output,
                    json,
                )
                .inspect(|_| {
                    if native {
                        pipeline::native_result(rejection.as_ref(), false, explain, json);
                        if explain {
                            explain_copies(&checked, sources, json);
                        }
                    } else {
                        if backend == "wasm" && pipeline::use_wasm_build_runner() {
                            pipeline::warn_deprecated_wasm_legacy(json);
                        }
                        if explain {
                            explain_wasm(&checked, sources, false, json);
                        }
                    }
                })
                .map(ExitCode::from);
            }
        }
        #[cfg(target_family = "wasm")]
        {
            let _ = (bindings, output);
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "building requires the native CLI",
            ));
        }
    }
    match cmd {
        "run" | "profile" => {
            if cmd == "run" {
                // The legacy tree-walking evaluator (ADR 0262).
                pipeline::enter_legacy(cmd, "interpreter");
            }
            #[cfg(not(target_family = "wasm"))]
            let policy = match policy_file {
                Some(p) => match shiki_compiler::library_sql::load(p) {
                    Ok(policy) => policy,
                    // Report the policy file, not the program.
                    Err(e) => {
                        let what = if Path::new(p).is_file() {
                            "invalid policy"
                        } else {
                            "cannot read policy"
                        };
                        let d =
                            Diagnostic::new("SHK-I005", Span::default(), format!("{what}: {e}"));
                        return Ok(report(p, "", d, json));
                    }
                },
                None => Default::default(),
            };
            #[cfg(target_family = "wasm")]
            let policy = {
                let _ = (policy_file, input);
                shiki_interpreter::Policy
            };
            #[cfg(not(target_family = "wasm"))]
            if cmd == "profile" {
                let mut output = ByteCount::default();
                let began = allocations::Sample::now();
                let (stats, loops) = if input.profile_loops {
                    let profile =
                        checked.profile_with_loops(&mut output, &policy, allocations::totals)?;
                    (profile.functions, Some(profile.loops))
                } else {
                    (
                        checked.profile_with_allocations(
                            &mut output,
                            &policy,
                            allocations::totals,
                        )?,
                        None,
                    )
                };
                let done = allocations::Sample::now();
                let functions = stats
                    .iter()
                    .map(|(span, stat)| {
                        let span = program.origin(*span);
                        let mut row = json!({
                            "name":stat.name,"file":sources[span.file].0,"startByte":span.start,
                            "calls":stat.calls,"inclusiveNs":stat.inclusive.as_nanos(),
                            "intervalAllocations":{"count":stat.allocations,"bytes":stat.allocated_bytes}
                        });
                        // Their time and allocations are the caller's.
                        if stat.inlined_calls != 0 {
                            row["inlinedCalls"] = json!(stat.inlined_calls);
                        }
                        row
                    })
                    .collect::<Vec<_>>();
                let report = json!({"schemaVersion":1,"backend":"interpreter",
                    "loadNs":(loaded.time-start.time).as_nanos(),"checkNs":(checked_at.time-loaded.time).as_nanos(),
                    "runNs":(done.time-began.time).as_nanos(),"stdoutBytes":output.0,"functions":functions,
                    "allocations":{"load":loaded.since(&start),"check":checked_at.since(&loaded),"run":done.since(&began)}});
                if let Some(loops) = loops {
                    profile::print(report, &loops, &program, sources, json);
                } else {
                    println!("{report}");
                }
                return Ok(ExitCode::SUCCESS);
            }
            #[cfg(not(target_family = "wasm"))]
            let policy = if target == Some("wasm") {
                policy.wasi_defaults()
            } else {
                policy
            };
            #[cfg(not(target_family = "wasm"))]
            let policy = policy
                .with_cli(input.args, input.stdin, !json)
                .map_err(|e| Diagnostic::new("SHK-I005", Span::default(), e))?;
            // A file without main that marks itself as a notebook runs as a
            // script: every cell in dependency order, under this Policy
            // alone (ADR 0101). Other files still report the missing main.
            #[cfg(not(target_family = "wasm"))]
            if cmd == "run"
                && !program
                    .functions
                    .iter()
                    .any(|f| matches!(f.name.text.as_str(), "main" | "@::main"))
                && program.imports.iter().all(|i| i.path.starts_with("std."))
                && let Some(result) =
                    notebook::run_script(&program, &sources[0].1, &policy, &mut io::stdout().lock())
            {
                return result;
            }
            #[cfg(not(target_family = "wasm"))]
            match checked
                .run_cli_with_sources(&mut io::stdout().lock(), &policy, sources)
                .map_err(located)?
            {
                shiki_interpreter::CliOutcome::Exit(code) => return Ok(ExitCode::from(code)),
                shiki_interpreter::CliOutcome::Usage(error) => {
                    if json {
                        let (path, source) = &sources[error.span.file];
                        let _ = report(path, source, error, true);
                    } else {
                        eprint!("{}", error.message);
                    }
                    return Ok(ExitCode::from(2));
                }
            }
            #[cfg(target_family = "wasm")]
            checked
                .run_with(&mut io::stdout().lock(), &policy)
                .map_err(located)?;
        }
        "test" => {
            #[cfg(not(target_family = "wasm"))]
            let policy = match policy_file.map(|p| load_policy_for_check(p).map_err(|d| (p, d))) {
                Some(Ok(policy)) => Some(testing::Policy::new(policy)),
                Some(Err((p, d))) => return Ok(report(p, "", d, json)),
                None => None,
            };
            #[cfg(target_family = "wasm")]
            let policy = None;
            return testing::run(
                &checked,
                sources,
                &project.entry,
                json,
                tests,
                policy,
                origin,
            );
        }
        // The program's Db calls against the policy's databases (ADR 0210).
        #[cfg(not(target_family = "wasm"))]
        "check" if let Some(p) = policy_file => {
            let policy = match load_policy_for_check(p) {
                Ok(policy) => policy,
                Err(d) => return Ok(report(p, "", d, json)),
            };
            policy.check_databases(&checked).map_err(located)?;
        }
        _ => {}
    }
    Ok(ExitCode::SUCCESS)
}

/// `shiki build --target core-ir [-o FILE]`: `ir::dump_core` of the lowered
/// and verified program, to the file or standard output.
fn dump_core_ir(
    checked: &shiki_interpreter::Checked<'_>,
    sources: &[(String, String)],
    output: Option<&str>,
    json: bool,
    located: impl Fn(Diagnostic) -> Diagnostic,
) -> Fallible<ExitCode> {
    use shiki_interpreter::ir;
    if pipeline::requested() == pipeline::Requested::Legacy {
        let d = Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "--target core-ir is the Core pipeline; it cannot use --pipeline legacy",
        );
        return Ok(report_with_sources(sources, d, json));
    }
    let opt_config = match ir::opt::OptConfig::from_env() {
        Ok(cfg) => cfg,
        Err(e) => {
            let d = Diagnostic::new("SHK-B001", Span::default(), e.to_string());
            return Ok(report_with_sources(sources, d, json));
        }
    };
    let refuse = |span: Span, why: String| {
        let d = Diagnostic::new(
            "SHK-B001",
            span,
            format!("--target core-ir cannot lower this program ({why})"),
        );
        Ok(report_with_sources(sources, located(d), json))
    };
    let lowered = match ir::lower_checked_to_core(checked) {
        Ok(core) => core,
        Err(u) => {
            if let Some(d) = u.internal() {
                return Ok(report_with_sources(sources, located(d), json));
            }
            return refuse(u.span, format!("unsupported {}", u.feature));
        }
    };
    let verified = match ir::verify(&lowered) {
        Ok(v) => v,
        Err(violations) => {
            let d = ir::internal(&violations);
            return Ok(report_with_sources(sources, located(d), json));
        }
    };
    let (core, _) = match ir::opt::optimize(&verified, &opt_config) {
        Ok(out) => out,
        Err(violations) => {
            let d = ir::internal(&violations);
            return Ok(report_with_sources(sources, located(d), json));
        }
    };
    let text = ir::dump_core(&core);
    match output {
        Some(path) => fs::write(path, text)
            .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), format!("{path}: {e}")))?,
        None => print!("{text}"),
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(target_family = "wasm"))]
fn load_policy_for_check(p: &str) -> Fallible<shiki_interpreter::Policy> {
    shiki_compiler::library_sql::load(p).map_err(|e| {
        let what = if Path::new(p).is_file() {
            "invalid policy"
        } else {
            "cannot read policy"
        };
        Diagnostic::new("SHK-I005", Span::default(), format!("{what}: {e}"))
    })
}

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct ByteCount(u64);
#[cfg(not(target_family = "wasm"))]
impl io::Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
fn science(target: &str, seed: u64, json_output: bool) -> Fallible<()> {
    let err = |msg: String| Diagnostic::new("SHK-B002", Span::default(), msg);
    let (device, max) = match target {
        "cpu" => (
            String::from(if cfg!(target_arch = "x86_64") {
                "SSE2"
            } else {
                "scalar"
            }),
            shiki_interpreter::kernel_error(seed).map_err(err)?,
        ),
        #[cfg(feature = "gpu")]
        "gpu" => {
            pipeline::enter_direct("science", "gpu");
            shiki_compiler::compiler_host::gpu_science(seed)?
        }
        _ => {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "unsupported science backend or missing gpu feature",
            ));
        }
    };
    let tolerance = 1e-6;
    if json_output {
        println!(
            "{}",
            json!({"schemaVersion":1,"backend":target,"device":device,"seed":seed,"dtype":"F32","elements":1027,"operators":["+","-","*"],"reference":"scalar-f32","maxAbsoluteError":max,"tolerance":tolerance,"passed":max<=tolerance})
        );
    } else {
        println!("{device} F32 seed={seed} max_abs_error={max} tolerance={tolerance}");
    }
    if max > tolerance {
        return Err(err("kernel error exceeds tolerance".into()));
    }
    Ok(())
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn every_problem_of_a_failed_library_has_its_position_in_text_and_json() {
        let source = "pub fn first() -> Int { 1 }\n\n  pub fn second() -> Int { 2 }\npub fn third() -> Int { 3 }\n";
        let sources = [
            ("other.shiki".to_owned(), String::new()),
            ("src/library.shiki".to_owned(), source.to_owned()),
        ];
        let problem = |name: &str| {
            let start = source.find(name).unwrap();
            let mut span = Span::default();
            (span.file, span.start, span.end) = (1, start, start + name.len());
            Diagnostic::new("SHK-B001", span, format!("problem of {name}"))
        };
        let problems = || {
            let wit = Diagnostic::new("SHK-B001", Span::default(), "library.wit:5:10: no function");
            vec![problem("second"), problem("third"), wit]
        };
        let (path, lines) = (&sources[1].0, Lines::new(source));

        let text = one_failure(&sources, problems(), false);
        assert_eq!(text.len(), 3);
        for (d, start) in text.iter().zip([
            "src/library.shiki:3:10: error[SHK-B001]: problem of second\n",
            "src/library.shiki:4:8: error[SHK-B001]: problem of third\n",
        ]) {
            let text = located_text_in(path, &lines, d);
            assert!(text.starts_with(start), "{text}");
        }

        let json = one_failure(&sources, problems(), true);
        assert_eq!(json.len(), 1);
        let value = located_json_in(path, &lines, &json[0]);
        assert_eq!(
            value["message"],
            "problem of second\nsrc/library.shiki:4:8: problem of third\nlibrary.wit:5:10: no function"
        );
        // The other fields are those of the first problem alone.
        let mut first = located_json_in(path, &lines, &problems()[0]);
        assert_eq!((&first["line"], &first["column"]), (&json!(3), &json!(10)));
        first["message"] = value["message"].clone();
        assert_eq!(value, first);
    }

    #[test]
    fn parse_wasmtime_version_handles_semver_and_rejects_unrecognized() {
        assert_eq!(
            parse_wasmtime_version("wasmtime 51.0.0 (abc1234 2026-01-01)"),
            Some(semver::Version::new(51, 0, 0))
        );
        assert_eq!(
            parse_wasmtime_version("wasmtime-cli 50.9.0 (deadbeef 2025-12-01)"),
            Some(semver::Version::new(50, 9, 0))
        );
        assert_eq!(
            parse_wasmtime_version("wasmtime 51.0.0-rc.1 (abc1234 2026-01-01)"),
            Some(semver::Version::parse("51.0.0-rc.1").unwrap())
        );
        assert_eq!(
            parse_wasmtime_version("wasmtime v52.0.0-dev"),
            Some(semver::Version::parse("52.0.0-dev").unwrap())
        );
        assert_eq!(parse_wasmtime_version("wasmtime 51"), None);
        assert_eq!(parse_wasmtime_version("other-tool 51.0.0"), None);
        assert_eq!(parse_wasmtime_version("wasmtime unknown"), None);
        assert_eq!(parse_wasmtime_version(""), None);
    }

    #[test]
    fn wasmtime_environment_row_flags_missing_unknown_outdated_prerelease_and_supported() {
        let missing = wasmtime_environment_row(None);
        assert_eq!(missing["name"], "wasmtime");
        assert_eq!(missing["status"], "missing");
        assert!(missing["detail"].as_str().unwrap().contains("51.0.0"));

        let unknown = wasmtime_environment_row(Some("wasmtime unknown".into()));
        assert_eq!(unknown["status"], "unknown");
        assert!(
            unknown["detail"]
                .as_str()
                .unwrap()
                .contains("unrecognized Wasmtime version")
        );

        let wrong_tool = wasmtime_environment_row(Some("custom-runtime 99.0.0".into()));
        assert_eq!(wrong_tool["status"], "unknown");

        let outdated = wasmtime_environment_row(Some("wasmtime 50.9.0 (abc)".into()));
        assert_eq!(outdated["status"], "outdated");
        assert!(outdated["detail"].as_str().unwrap().contains("50.9.0"));
        assert!(
            outdated["detail"]
                .as_str()
                .unwrap()
                .contains("Wasmtime 51.0.0 or later")
        );

        let prerelease_51 = wasmtime_environment_row(Some("wasmtime 51.0.0-rc.1 (abc)".into()));
        assert_eq!(prerelease_51["status"], "outdated");

        let exact = wasmtime_environment_row(Some("wasmtime 51.0.0 (abc)".into()));
        assert_eq!(exact["status"], "found");
        assert_eq!(exact["detail"], "wasmtime 51.0.0 (abc)");

        let next_dev = wasmtime_environment_row(Some("wasmtime 52.0.0-dev (abc)".into()));
        assert_eq!(next_dev["status"], "found");

        let newer = wasmtime_environment_row(Some("wasmtime 52.0.0".into()));
        assert_eq!(newer["status"], "found");
    }

    #[test]
    fn stage0_warning_triggers_only_when_stage2_not_embedded() {
        let warning = stage0_build_warning_for(false).expect("Stage 0 should warn");
        assert!(warning.contains("Stage 0"));
        assert!(warning.contains("Stage 2"));
        assert!(stage0_build_warning_for(true).is_none());
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn internal_stage2_emit_commands_allow_boolean_package_flag() {
        for line in [
            "emit-wasi --preview1 --package",
            "emit-wasi --package --gc",
            "emit-wasi --package --core",
            "emit-wit --package",
            "emit-outline --package",
            "emit-component --package",
            "emit-library-source --package",
        ] {
            let argv: Vec<String> = line.split_whitespace().map(String::from).collect();
            assert!(
                reject_unsupported_workspace_flags(&argv).is_none(),
                "{line} must not be rejected as a workspace selector"
            );
        }
        let user_argv: Vec<String> = ["run", "--package", "foo"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            reject_unsupported_workspace_flags(&user_argv),
            Some(ExitCode::from(2))
        );
    }

    #[test]
    fn options_includes_every_help_and_parsed_long_flag() {
        let options = help::options();
        let mut rendered = vec![help::render_overview(), help::render_all()];
        for &cmd in &help::COMMANDS {
            rendered.push(help::render_command(cmd).unwrap());
        }
        for text in &rendered {
            let bytes = text.as_bytes();
            let mut i = 0;
            while i + 2 < bytes.len() {
                let prev_ok = i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric()
                        || bytes[i - 1] == b'-'
                        || bytes[i - 1] == b'_');
                if prev_ok
                    && bytes[i] == b'-'
                    && bytes[i + 1] == b'-'
                    && bytes[i + 2].is_ascii_lowercase()
                {
                    let mut j = i + 2;
                    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-')
                    {
                        j += 1;
                    }
                    if j == bytes.len()
                        || !(bytes[j].is_ascii_alphanumeric()
                            || bytes[j] == b'-'
                            || bytes[j] == b'_')
                    {
                        let flag = &text[i..j];
                        assert!(
                            options.contains(&flag),
                            "help::options() is missing rendered help flag {flag}"
                        );
                    }
                    i = j;
                    continue;
                }
                i += 1;
            }
        }
        for flag in [
            "--against",
            "--compatible",
            "--emit",
            "--frontend",
            "--list",
            "--metadata",
            "--no-dbg",
            "--stdio",
            "--webgpu",
            "-p",
        ] {
            assert!(
                options.contains(&flag),
                "help::options() is missing user-facing flag {flag}"
            );
        }
    }
}
