//! Link declared names before checking a package. Source IDs keep identical
//! byte ranges from different modules distinct, including closure captures.
use super::*;
use std::collections::{HashMap, HashSet};

/// The bundled standard modules, by dotted import path.
pub const STANDARD_MODULES: &[(&str, &str)] = &[
    ("std.webformat", include_str!("../std/webformat.shiki")),
    ("std.ident", include_str!("../std/ident.shiki")),
    ("std.url", include_str!("../std/url.shiki")),
    ("std.html", include_str!("../std/html.shiki")),
    ("std.session", include_str!("../std/session.shiki")),
    ("std.http", include_str!("../std/http.shiki")),
    ("std.web", include_str!("../std/web.shiki")),
    ("std.bytes", include_str!("../std/bytes.shiki")),
    ("std.crypto", include_str!("../std/crypto.shiki")),
    ("std.random", include_str!("../std/random.shiki")),
    ("std.hash", include_str!("../std/hash.shiki")),
    ("std.uuid", include_str!("../std/uuid.shiki")),
    ("std.ulid", include_str!("../std/ulid.shiki")),
    ("std.nanoid", include_str!("../std/nanoid.shiki")),
    ("std.regex", include_str!("../std/regex.shiki")),
    ("std.process", include_str!("../std/process.shiki")),
    ("std.eventstore", include_str!("../std/eventstore.shiki")),
    ("std.cli", include_str!("../std/cli.shiki")),
    ("std.env", include_str!("../std/env.shiki")),
    ("std.exact", include_str!("../std/exact.shiki")),
    ("std.time", include_str!("../std/time.shiki")),
    ("std.i18n", include_str!("../std/i18n.shiki")),
    ("std.serde", include_str!("../std/serde.shiki")),
    ("std.image", include_str!("../std/image.shiki")),
    ("std.audio", include_str!("../std/audio.shiki")),
    ("std.pde", include_str!("../std/pde.shiki")),
    ("std.sparse", include_str!("../std/sparse.shiki")),
    ("std.numpy", include_str!("../std/numpy.shiki")),
    ("std.data", include_str!("../std/data.shiki")),
    ("std.eis", include_str!("../std/eis.shiki")),
    ("std.battery", include_str!("../std/battery.shiki")),
    ("std.signal", include_str!("../std/signal.shiki")),
    ("std.hdf5", include_str!("../std/hdf5.shiki")),
    ("std.columnar", include_str!("../std/columnar.shiki")),
    ("std.ai", include_str!("../std/ai.shiki")),
    ("std.safetensors", include_str!("../std/safetensors.shiki")),
    ("std.plot", include_str!("../std/plot.shiki")),
    ("std.nn", include_str!("../std/nn.shiki")),
    ("std.constants", include_str!("../std/constants.shiki")),
    ("std.numeric", include_str!("../std/numeric.shiki")),
    ("std.stats", include_str!("../std/stats.shiki")),
    ("std.ml", include_str!("../std/ml.shiki")),
    ("std.math", include_str!("../std/math.shiki")),
    ("std.path", include_str!("../std/path.shiki")),
    ("std.compress", include_str!("../std/compress.shiki")),
    ("std.test", include_str!("../std/test.shiki")),
    ("std.bench", include_str!("../std/bench.shiki")),
    ("std.log", include_str!("../std/log.shiki")),
    ("std.graph", include_str!("../std/graph.shiki")),
    ("std.fs", include_str!("../std/fs.shiki")),
    ("std.io", include_str!("../std/io.shiki")),
    ("std.csv", include_str!("../std/csv.shiki")),
    ("std.net", include_str!("../std/net.shiki")),
    ("std.sync", include_str!("../std/sync.shiki")),
    ("std.sql", include_str!("../std/sql.shiki")),
    ("std.db", include_str!("../std/db.shiki")),
    ("std.uncertain", include_str!("../std/uncertain.shiki")),
    ("std.optimize", include_str!("../std/optimize.shiki")),
    ("std.geometry", include_str!("../std/geometry.shiki")),
    ("std.dsp", include_str!("../std/dsp.shiki")),
    ("std.linalg", include_str!("../std/linalg.shiki")),
    ("std.gp", include_str!("../std/gp.shiki")),
    (
        "std.spectroscopy",
        include_str!("../std/spectroscopy.shiki"),
    ),
    ("std.xps", include_str!("../std/xps.shiki")),
    ("std.crystal", include_str!("../std/crystal.shiki")),
    ("std.text", include_str!("../std/text.shiki")),
    ("std.collections", include_str!("../std/collections.shiki")),
    ("std.semver", include_str!("../std/semver.shiki")),
    ("std.archive", include_str!("../std/archive.shiki")),
    ("std.binary", include_str!("../std/binary.shiki")),
    ("std.xml", include_str!("../std/xml.shiki")),
    ("std.markdown", include_str!("../std/markdown.shiki")),
    ("std.jwt", include_str!("../std/jwt.shiki")),
    ("std.template", include_str!("../std/template.shiki")),
    ("std.retry", include_str!("../std/retry.shiki")),
    ("std.cron", include_str!("../std/cron.shiki")),
    ("std.prompt", include_str!("../std/prompt.shiki")),
    ("std.control", include_str!("../std/control.shiki")),
    ("std.interp", include_str!("../std/interp.shiki")),
    ("std.polynomial", include_str!("../std/polynomial.shiki")),
    ("std.color", include_str!("../std/color.shiki")),
    ("std.geo", include_str!("../std/geo.shiki")),
    ("std.schema", include_str!("../std/schema.shiki")),
    ("std.ip", include_str!("../std/ip.shiki")),
    ("std.otp", include_str!("../std/otp.shiki")),
    ("std.mime", include_str!("../std/mime.shiki")),
    ("std.email", include_str!("../std/email.shiki")),
    ("std.cache", include_str!("../std/cache.shiki")),
    ("std.ini", include_str!("../std/ini.shiki")),
    ("std.expr", include_str!("../std/expr.shiki")),
    ("std.fsm", include_str!("../std/fsm.shiki")),
    ("std.diag", include_str!("../std/diag.shiki")),
    ("std.vector", include_str!("../std/vector.shiki")),
    ("std.learn", include_str!("../std/learn.shiki")),
    ("std.order", include_str!("../std/order.shiki")),
    ("std.sys", include_str!("../std/sys.shiki")),
    ("std.ui", include_str!("../std/ui.shiki")),
    ("std.units", include_str!("../std/units.shiki")),
    ("std.netcdf", include_str!("../std/netcdf.shiki")),
    ("std.tiff", include_str!("../std/tiff.shiki")),
    ("std.parquet", include_str!("../std/parquet.shiki")),
    ("std.zarr", include_str!("../std/zarr.shiki")),
    ("std.msgpack", include_str!("../std/msgpack.shiki")),
    ("std.protobuf", include_str!("../std/protobuf.shiki")),
    ("std.proof.int", include_str!("../std/proof/int.shiki")),
    ("std.proof.array", include_str!("../std/proof/array.shiki")),
    ("std.scpi", include_str!("../std/scpi.shiki")),
    ("std.modbus", include_str!("../std/modbus.shiki")),
    ("std.mqtt", include_str!("../std/mqtt.shiki")),
    ("std.opcua", include_str!("../std/opcua.shiki")),
];

/// Provide the standard modules only when normal resolution found no
/// file. Permission and I/O failures still refer to the requested source.
pub fn standard_module(path: &str) -> Option<&'static str> {
    STANDARD_MODULES
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, source)| *source)
}

pub fn with_standard_module(
    path: &str,
    source: std::io::Result<String>,
) -> std::io::Result<String> {
    source.or_else(|error| {
        if error.kind() == std::io::ErrorKind::NotFound
            && let Some(text) = standard_module(path)
        {
            return Ok(text.to_owned());
        }
        Err(error)
    })
}

/// The caller supplies UTF-8 files for dotted module paths and records their
/// assigned IDs for diagnostics. File zero is always the entry point.
pub fn load(
    source: &str,
    mut read: impl FnMut(&str, usize) -> std::io::Result<String>,
) -> Fallible<Program> {
    load_package(
        source,
        |_, path| (0, path.into()),
        |_, path, id| with_standard_module(path, read(path, id)),
    )
}

/// Resolve imports relative to the importing package before deduplicating
/// modules. A package ID represents one canonical root. The entry has ID 0.
pub fn load_package(
    source: &str,
    resolve: impl Fn(usize, &str) -> (usize, String),
    read: impl FnMut(usize, &str, usize) -> std::io::Result<String>,
) -> Fallible<Program> {
    load_package_with(source, &[], resolve, read)
}

/// [`load_package`], also loading the modules `extra` of the entry's
/// package as if the entry imported them, so that `shiki check` and `shiki
/// test` cover modules that no import reaches. A module that an import
/// already reached is loaded once.
pub fn load_package_with(
    source: &str,
    extra: &[String],
    resolve: impl Fn(usize, &str) -> (usize, String),
    mut read: impl FnMut(usize, &str, usize) -> std::io::Result<String>,
) -> Fallible<Program> {
    // The files of a package share the budgets of their constants (ADR 0168).
    crate::constant::package_scope(|| load_package_in_scope(source, extra, &resolve, &mut read))
}

fn load_package_in_scope(
    source: &str,
    extra: &[String],
    resolve: &dyn Fn(usize, &str) -> (usize, String),
    mut read: &mut dyn FnMut(usize, &str, usize) -> std::io::Result<String>,
) -> Fallible<Program> {
    let mut loader = Loader {
        read: &mut read,
        resolve,
        active: HashSet::new(),
        exports: HashMap::new(),
        libraries: HashMap::new(),
        files: vec![],
        next_id: 1,
    };
    let mut entry = loader.visit(source, 0, 0, "@", None)?;
    for module in extra {
        let import = Import {
            path: module.clone(),
            alias: Name {
                public: false,
                text: module.clone(),
                span: Span::default(),
            },
            names: vec![],
        };
        loader.dependency(0, &import)?;
    }
    merge(&mut entry, loader.files);
    // Every use of a generic trait names its instance (ADR 0161).
    crate::expand_generic_traits(&mut entry)?;
    // A bound on an imported trait gains its supertraits (ADR 0119).
    expand_supertraits(&mut entry.traits, &mut entry.functions, &mut entry.impls);
    Ok(entry)
}

/// Link a program that was assembled without a loader, such as a REPL
/// session, against the implicit modules of ADR 0291 that its submissions
/// spelled as paths (`used`, from [`Program::implicit`]). Its own names
/// keep their spelling. The modules get file IDs from `first_file` on,
/// after the program's own.
pub fn link_implicit(mut entry: Program, used: &[String], first_file: usize) -> Fallible<Program> {
    let used: Vec<_> = crate::IMPLICIT_MODULES
        .iter()
        .filter(|(alias, _, _)| {
            used.iter().any(|u| u == alias)
                && !entry
                    .type_names()
                    .chain(entry.value_names())
                    .any(|n| n.text == *alias)
        })
        .collect();
    if used.is_empty() {
        return Ok(entry);
    }
    crate::constant::package_scope(|| {
        let mut read = |_: usize, path: &str, _: usize| {
            standard_module(path)
                .map(str::to_owned)
                .ok_or_else(|| std::io::ErrorKind::NotFound.into())
        };
        let mut loader = Loader {
            read: &mut read,
            resolve: &|_, path: &str| (0, path.into()),
            active: HashSet::new(),
            exports: HashMap::new(),
            libraries: HashMap::new(),
            files: vec![],
            next_id: first_file,
        };
        let mut aliases = HashMap::new();
        for &&(alias, path, _) in &used {
            let import = Import {
                path: path.into(),
                alias: Name {
                    public: false,
                    text: alias.into(),
                    span: Span::default(),
                },
                names: vec![],
            };
            aliases.insert(alias.to_owned(), loader.dependency(0, &import)?);
        }
        let symbol = |n: &Name| {
            let vis = if n.public {
                Visibility::Public
            } else {
                Visibility::Private
            };
            (n.text.clone(), vis)
        };
        let mut scope = Scope {
            prefix: String::new(),
            package: 0,
            aliases,
            exports: &loader.exports,
            types: entry.type_names().map(symbol).collect(),
            traits: entry.traits.iter().map(|t| t.name.text.clone()).collect(),
            values: entry.value_names().map(symbol).collect(),
            consts: entry.consts.iter().map(|c| c.name.text.clone()).collect(),
            operations: entry.operations.iter().map(|op| symbol(&op.name)).collect(),
            locals: vec![],
            local_counts: HashMap::new(),
            selected: HashMap::new(),
            shadowed: vec![],
        };
        scope.link(&mut entry)?;
        entry.shadowed.append(&mut scope.shadowed);
        merge(&mut entry, loader.files);
        Ok(entry)
    })
}

fn merge(entry: &mut Program, files: Vec<Program>) {
    for dep in files {
        entry.expansions.extend(dep.expansions);
        entry.functions.extend(dep.functions);
        entry.operations.extend(dep.operations);
        entry.proofs.extend(dep.proofs);
        entry.aliases.extend(dep.aliases);
        entry.structs.extend(dep.structs);
        entry.enums.extend(dep.enums);
        entry.traits.extend(dep.traits);
        entry.templates.extend(dep.templates);
        entry.consts.extend(dep.consts);
        entry.impls.extend(dep.impls);
        entry.synthetic.extend(dep.synthetic);
        entry.shifted.extend(dep.shifted);
        entry.constant_arrays.extend(dep.constant_arrays);
        entry.deferred_comptime.extend(dep.deferred_comptime);
        entry.suffixed.extend(dep.suffixed);
        entry.shadowed.extend(dep.shadowed);
        entry.package_visible.extend(dep.package_visible);
        entry.file_packages.extend(dep.file_packages);
    }
}

type Symbols = HashMap<String, Visibility>;

struct Exports {
    prefix: String,
    package: usize,
    types: Symbols,
    /// Structs without named fields (#216): `struct P(Int, Int)` with its
    /// field count, `struct U` and `struct E {}` with 0.
    positional: HashMap<String, usize>,
    /// Newtypes (`newtype N = Base`) exported by this module (#307).
    newtypes: HashSet<String>,
    /// Module constants (`const N: T = ...`) declared by this module (#308).
    consts: HashSet<String>,
    values: Symbols,
    operations: Symbols,
    intrinsic_parse: bool,
    /// The file the module was read from.
    file: usize,
    /// Names re-exported with `pub import geo.{Shape}` (ADR 0167), each
    /// with the module that declares it: the end of any chain of
    /// re-exports, so a lookup takes one step.
    reexports: HashMap<String, String>,
    /// Names the module imports by name without re-exporting them, for a
    /// precise error when another module tries to import them from it.
    selected: HashSet<String>,
}

impl Exports {
    fn map(&self, kind: &str) -> &Symbols {
        match kind {
            "type" => &self.types,
            "effect" => &self.operations,
            _ => &self.values,
        }
    }
}

type ReadModule<'a> = dyn FnMut(usize, &str, usize) -> std::io::Result<String> + 'a;

struct Loader<'a> {
    read: &'a mut ReadModule<'a>,
    resolve: &'a dyn Fn(usize, &str) -> (usize, String),
    active: HashSet<String>,
    exports: HashMap<String, Exports>,
    libraries: HashMap<String, comptime::Library>,
    files: Vec<Program>,
    next_id: usize,
}
impl Loader<'_> {
    fn dependency(&mut self, package: usize, import: &Import) -> Fallible<String> {
        let requested = &import.path;
        let alias = &import.alias;
        let (dependency, local) = (self.resolve)(package, requested);
        let path = if dependency == 0 {
            local.clone()
        } else {
            format!("#{dependency}.{local}")
        };
        if !self.exports.contains_key(&path) {
            if !self.active.insert(path.clone()) {
                return Err(Diagnostic::new(
                    "SHK-I003",
                    alias.span,
                    format!("cyclic import of '{requested}'"),
                ));
            }
            if self.active.len() > 64 {
                return Err(Diagnostic::new(
                    "SHK-I003",
                    alias.span,
                    "import depth limit exceeded",
                ));
            }
            let id = self.next_id;
            self.next_id += 1;
            let source = (self.read)(dependency, &local, id).map_err(|e| {
                let extra = match requested.as_str() {
                    "std.json" => "; Json is a prelude built-in (no import needed; std.serde is also available)",
                    "std.yaml" => "; Yaml is a prelude built-in (no import needed; std.serde is also available)",
                    "std.toml" => "; Toml is a prelude built-in (no import needed; std.serde is also available)",
                    _ => "",
                };
                Diagnostic::new(
                    "SHK-I002",
                    alias.span,
                    format!("cannot import '{requested}': {e}{extra}"),
                )
            })?;
            let dep = stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || {
                self.visit(&source, id, dependency, &path, Some((&local, alias.span)))
            })?;
            self.files.push(dep);
            self.active.remove(&path);
        }
        Ok(path)
    }

    fn visit(
        &mut self,
        source: &str,
        file: usize,
        package: usize,
        path: &str,
        expected: Option<(&str, Span)>,
    ) -> Fallible<Program> {
        let mut aliases = HashMap::new();
        let (mut p, library) = parser::linked_file(source, file, |module, imports, meta| {
            if let Some(module) = module {
                if let Some((local, site)) = expected {
                    if module != local {
                        return Err(Diagnostic::new(
                            "SHK-I002",
                            site,
                            format!("module name does not match '{local}'"),
                        ));
                    }
                } else {
                    self.active.insert(module.to_owned());
                }
            }
            for import in imports {
                let dep = self.dependency(package, import)?;
                let same_package = self.exports[&dep].package == package;
                meta.import(&import.alias.text, &self.libraries[&dep], same_package);
                for name in import.names.iter().filter(|n| n.public) {
                    meta.reexport(name, &self.libraries[&dep])?;
                }
                aliases.insert(import.alias.text.clone(), dep);
            }
            Ok(())
        })?;
        p.file_packages.insert(file, package);
        if file == 0 && p.imports.is_empty() {
            return Ok(p);
        }
        let mut selected = HashMap::new();
        let mut reexports = HashMap::new();
        let mut reexported = vec![];
        for import in &p.imports {
            for name in &import.names {
                let declared = p
                    .type_names()
                    .chain(p.value_names())
                    .any(|n| n.text == name.text);
                if declared
                    || selected
                        .insert(name.text.clone(), import.alias.text.clone())
                        .is_some()
                {
                    return Err(Diagnostic::new(
                        "SHK-N002",
                        name.span,
                        format!("'{}' is imported or declared twice", name.text),
                    ));
                }
                // The module must export the name as a type or a value,
                // declared there or re-exported (ADR 0167).
                let dep = &aliases[&import.alias.text];
                let origin = self.exports[dep].reexports.get(&name.text).unwrap_or(dep);
                let exported = &self.exports[origin];
                let same_package = exported.package == package;
                // A macro of the module (#248) is expanded while parsing.
                let const_vis = self.libraries[dep].const_visibility(&name.text);
                let macro_vis = self.libraries[dep].macro_visibility(&name.text);
                let constant = self.libraries[dep].exports_const(&name.text, same_package)
                    || macro_vis.is_some_and(|v| v.visible_to(same_package));
                let vis_of = |table: &Symbols| table.get(&name.text).copied();
                let visible = [vis_of(&exported.types), vis_of(&exported.values)];
                let private_macro = macro_vis.is_some_and(|v| !v.visible_to(same_package));
                if name.public && macro_vis.is_some() && visible == [None, None] {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        name.span,
                        format!(
                            "`pub import` cannot re-export the macro '{}'; importers import it from {} itself",
                            name.text, import.path
                        ),
                    ));
                }
                let any_accessible = visible.iter().flatten().any(|v| v.visible_to(same_package));
                let any_pkg_blocked = visible
                    .iter()
                    .flatten()
                    .any(|v| *v == Visibility::Package && !same_package)
                    || const_vis == Some(Visibility::Package) && !same_package
                    || macro_vis == Some(Visibility::Package) && !same_package;
                let any_blocked = visible
                    .iter()
                    .flatten()
                    .any(|v| !v.visible_to(same_package))
                    || const_vis.is_some_and(|v| !v.visible_to(same_package));
                if !constant && (private_macro || any_blocked && !any_accessible) {
                    let reason = if any_pkg_blocked {
                        format!(
                            "'{}.{}' is package-internal (pub(pkg))",
                            import.path, name.text
                        )
                    } else {
                        format!("'{}.{}' is private", import.path, name.text)
                    };
                    return Err(Diagnostic::new("SHK-N004", name.span, reason));
                }
                if name.public
                    && !visible.contains(&Some(Visibility::Public))
                    && const_vis != Some(Visibility::Public)
                    && (visible.contains(&Some(Visibility::Package))
                        || const_vis == Some(Visibility::Package))
                {
                    return Err(Diagnostic::new(
                        "SHK-N004",
                        name.span,
                        format!(
                            "cannot re-export package-internal '{}.{}' as pub",
                            import.path, name.text
                        ),
                    ));
                }
                if !constant && visible == [None, None] {
                    let hint = if self.exports[dep].selected.contains(&name.text) {
                        format!(
                            "; {} imports it without re-exporting it (`pub import` there re-exports it)",
                            import.path
                        )
                    } else {
                        String::new()
                    };
                    return Err(Diagnostic::new(
                        "SHK-N001",
                        name.span,
                        format!("unknown name '{}.{}'{hint}", import.path, name.text),
                    ));
                }
                if name.public {
                    // A constant was folded while parsing; it re-exports
                    // through the module's constants alone.
                    if visible != [None, None] {
                        reexports.insert(name.text.clone(), origin.clone());
                    }
                    // A dependency's module path is `#2.geo.core`.
                    let module = match origin.strip_prefix('#') {
                        Some(rest) => rest.split_once('.').map_or(rest, |(_, m)| m),
                        None => origin,
                    };
                    reexported.push(Reexport {
                        name: name.clone(),
                        path: import.path.clone(),
                        module: module.to_owned(),
                        file: exported.file,
                        original: name.text.clone(),
                    });
                }
            }
        }
        p.imports.clear();
        p.reexports = reexported.clone();
        for n in p.type_names().chain(p.value_names()) {
            if aliases.contains_key(&n.text) {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    n.span,
                    "declaration conflicts with import alias",
                ));
            }
        }
        let symbol = |n: &Name| {
            let vis = if n.public {
                Visibility::Public
            } else if p.package_visible.contains(&n.span) {
                Visibility::Package
            } else {
                Visibility::Private
            };
            (n.text.clone(), vis)
        };
        let types = p.type_names().map(symbol).collect();
        let values = p.value_names().map(symbol).collect();
        let consts = p.consts.iter().map(|c| c.name.text.clone()).collect();
        let prefix = qualified_prefix(path);
        let mut scope = Scope {
            prefix,
            package,
            aliases,
            exports: &self.exports,
            types,
            traits: p.traits.iter().map(|t| t.name.text.clone()).collect(),
            values,
            consts,
            operations: p.operations.iter().map(|op| symbol(&op.name)).collect(),
            locals: vec![],
            local_counts: HashMap::new(),
            selected,
            shadowed: vec![],
        };
        // An error in generated layout code (ADR 0108) is reported at the
        // record that produced it, never past the end of the file (#247).
        scope.link(&mut p).map_err(|mut d| {
            d.span = p.origin(d.span);
            d
        })?;
        p.shadowed.append(&mut scope.shadowed);
        // The concrete return type of cli.parse determines its schema and
        // whether Environment is required. Export the intrinsic only from the
        // bundled source, even inside a package with a nonzero package ID.
        let intrinsic_parse = expected.is_some_and(|(module, _)| module == "std.cli")
            && Some(source) == standard_module("std.cli");
        let positional = p
            .structs
            .iter()
            .filter(|s| s.fields.first().is_none_or(|(f, _)| f.text == "0"))
            .map(|s| {
                let name = s.name.text.strip_prefix(&scope.prefix);
                (name.unwrap_or(&s.name.text).to_owned(), s.fields.len())
            })
            .collect();
        let newtypes = p
            .structs
            .iter()
            .filter(|s| s.fields.len() == 1 && s.fields[0].0.text == "@inner")
            .map(|s| {
                let name = s.name.text.strip_prefix(&scope.prefix);
                name.unwrap_or(&s.name.text).to_owned()
            })
            .collect();
        let public = Exports {
            prefix: scope.prefix,
            package,
            types: scope.types,
            positional,
            newtypes,
            consts: scope.consts,
            values: scope.values,
            operations: scope.operations,
            intrinsic_parse,
            file,
            reexports,
            selected: scope
                .selected
                .into_keys()
                .filter(|name| !reexported.iter().any(|r| r.name.text == *name))
                .collect(),
        };
        self.exports.insert(path.into(), public);
        self.libraries.insert(path.into(), library);
        Ok(p)
    }
}

struct Scope<'a> {
    prefix: String,
    package: usize,
    aliases: HashMap<String, String>,
    exports: &'a HashMap<String, Exports>,
    types: Symbols,
    traits: HashSet<String>,
    values: Symbols,
    consts: HashSet<String>,
    operations: Symbols,
    locals: Vec<String>,
    local_counts: HashMap<String, usize>,
    /// Names imported with `import geo.shapes.{Point}` (#216), each with
    /// the hidden alias of its module.
    selected: HashMap<String, String>,
    /// See [`Program::shadowed`].
    shadowed: Vec<(Span, String)>,
}

fn qualified_prefix(path: &str) -> String {
    let mut out =
        String::with_capacity(path.len() + path.bytes().filter(|&b| b == b'.').count() + 2);
    for (i, part) in path.split('.').enumerate() {
        if i > 0 {
            out.push_str("::");
        }
        out.push_str(part);
    }
    out.push_str("::");
    out
}

fn with_prefix(prefix: &str, name: &str) -> String {
    let mut out = String::with_capacity(prefix.len() + name.len());
    out.push_str(prefix);
    out.push_str(name);
    out
}

impl Scope<'_> {
    /// The module that exports `raw` (`Shape`, `Shape.Circle`, `P@new`)
    /// for an import of `path`: `path` itself, or the module that declares
    /// a name `path` re-exports (ADR 0167), with its exports.
    fn exported<'p>(&'p self, path: &'p str, raw: &str) -> (&'p str, &'p Exports) {
        let head = raw.split(['.', '@']).next().unwrap_or(raw);
        let module = &self.exports[path];
        match module.reexports.get(head) {
            Some(origin) => (origin.as_str(), &self.exports[origin.as_str()]),
            None => (path, module),
        }
    }

    fn declare(&self, n: &mut Name) {
        n.text = with_prefix(&self.prefix, &n.text);
    }

    fn push_local(&mut self, name: String) {
        *self.local_counts.entry(name.clone()).or_insert(0) += 1;
        self.locals.push(name);
    }

    fn pop_local(&mut self) {
        if let Some(name) = self.locals.pop()
            && let Some(count) = self.local_counts.get_mut(&name)
        {
            *count -= 1;
            if *count == 0 {
                self.local_counts.remove(&name);
            }
        }
    }

    fn truncate_locals(&mut self, base: usize) {
        while self.locals.len() > base {
            self.pop_local();
        }
    }

    fn clear_locals(&mut self) {
        self.locals.clear();
        self.local_counts.clear();
    }

    /// A parameter or local binding, which may shadow a module alias in
    /// its scope (#252).
    fn bind(&mut self, n: &Name) -> Fallible<()> {
        self.push_local(n.text.clone());
        Ok(())
    }

    /// Note `owner.member` where the local `owner` shadows a module alias
    /// whose module exports `member`, for the checker's diagnostics.
    fn note_shadowed(&mut self, owner: &Name, member: &Name) {
        if !self.local_counts.contains_key(&owner.text) {
            return;
        }
        let Some(path) = self.aliases.get(&owner.text) else {
            return;
        };
        let exported = self.exported(path, &member.text).1;
        if exported.values.contains_key(&member.text) {
            let note = format!(
                "the variable '{0}' shadows the module alias '{0}' of {path} here; rename the variable to use {0}.{1} of the module",
                owner.text, member.text
            );
            self.shadowed.push((owner.span, note));
        }
    }

    fn resolve_trait(&self, n: &mut Name) -> Fallible<()> {
        // Only a trait declaration shadows a built-in marker, stream or
        // standard trait (ADR 0082, ADR 0104). A struct/enum of the same
        // name (e.g. `pub enum Error`) must not hijack `impl Error for Error`.
        if matches!(
            n.text.as_str(),
            "Send"
                | "Sync"
                | "Reader"
                | "Writer"
                | "Eq"
                | "Hash"
                | "Ord"
                | "Display"
                | "Default"
                | "From"
                | "TryFrom"
                | "Parse"
                | "Iterator"
                | "IntoIterator"
                | "Add"
                | "Sub"
                | "Mul"
                | "Div"
                | "Rem"
                | "Neg"
                | "Index"
                | "Error"
                | "Codec"
        ) && !self.traits.contains(&n.text)
        {
            return Ok(());
        }
        self.resolve(n, "type")
    }

    /// `Point` or `Shape.Circle` when `Point` / `Shape` was imported by
    /// name and is not a local: the qualified `%geo.shapes::Point`.
    fn qualify(&self, text: &str) -> Option<String> {
        if self.selected.is_empty() || text.contains("::") {
            return None;
        }
        // `Shape@Rect` is the payload struct of the variant `Shape.Rect`.
        let head = text.split(['.', '@']).next()?;
        if self.local_counts.contains_key(head) {
            return None;
        }
        let alias = self.selected.get(head)?;
        Some(format!("{alias}::{text}"))
    }

    /// `Rect { .. }` where `Rect` is a struct-like variant imported by name
    /// (`import geo.{Rect}`, #248): the variant and its hidden payload
    /// struct `%geo::Shape@Rect` (ADR 0120), as written in source.
    fn selected_record_variant(&self, n: &Name) -> Option<(Name, Name)> {
        if self.selected.is_empty()
            || n.text.contains(['.', '@', ':'])
            || self.local_counts.contains_key(&n.text)
        {
            return None;
        }
        let alias = self.selected.get(&n.text)?;
        let exported = self.exported(self.aliases.get(alias)?, &n.text).1;
        // A struct of that name is a struct, not a variant.
        if exported.types.contains_key(&n.text) || !exported.values.contains_key(&n.text) {
            return None;
        }
        let suffix = format!("@{}", n.text);
        let mut owners = exported
            .types
            .keys()
            .filter_map(|k| k.strip_suffix(&suffix))
            .filter(|owner| !owner.is_empty() && !owner.contains('@'));
        let owner = owners.next()?;
        if owners.next().is_some() {
            return None;
        }
        let payload = Name {
            text: format!("{alias}::{owner}{suffix}"),
            ..n.clone()
        };
        Some((n.clone(), payload))
    }

    /// The owner of `owner.member(...)` written as `%alias::P` (or a `P`
    /// imported by name) when its module exports the associated function
    /// `P@member`.
    fn associated_owner(&self, owner: &str, member: &str) -> Option<String> {
        if self.locals.iter().any(|l| l == owner) {
            return None;
        }
        let qualified = self.qualify(owner).unwrap_or_else(|| owner.to_owned());
        let (alias, raw) = qualified.split_once("::")?;
        let path = self.aliases.get(alias)?;
        (raw.starts_with(char::is_uppercase)
            && self
                .exported(path, raw)
                .1
                .values
                .contains_key(&format!("{raw}@{member}")))
        .then_some(qualified)
    }

    fn denotes_type(&self, text: &str) -> bool {
        let qualified = self.qualify(text).unwrap_or_else(|| text.to_owned());
        match qualified.split_once("::") {
            Some((alias, raw)) => self
                .aliases
                .get(alias)
                .is_some_and(|path| self.exported(path, raw).1.types.contains_key(raw)),
            None => self.types.contains_key(qualified.as_str()),
        }
    }

    fn denotes_const(&self, text: &str) -> bool {
        let qualified = self.qualify(text).unwrap_or_else(|| text.to_owned());
        match qualified.split_once("::") {
            Some((alias, raw)) => self
                .aliases
                .get(alias)
                .is_some_and(|path| self.exported(path, raw).1.consts.contains(raw)),
            None => self.consts.contains(qualified.as_str()),
        }
    }

    fn is_newtype(&self, n: &Name) -> bool {
        let qualified = self.qualify(&n.text);
        let Some((alias, raw)) = qualified.as_deref().unwrap_or(&n.text).split_once("::") else {
            return false;
        };
        let Some(path) = self.aliases.get(alias) else {
            return false;
        };
        let exported = self.exported(path, raw).1;
        !raw.contains('.') && exported.newtypes.contains(raw)
    }

    /// Whether `text` names a value: a local, or a value its module
    /// declares. `resolve` accepts an undeclared name unchanged, so it
    /// cannot tell a type such as `Sum` from a value (#215, #216).
    fn denotes_value(&self, text: &str) -> bool {
        if self.locals.iter().any(|l| l == text) || self.local_counts.contains_key(text) {
            return true;
        }
        let qualified = self.qualify(text).unwrap_or_else(|| text.to_owned());
        match qualified.split_once("::") {
            Some((alias, raw)) => self
                .aliases
                .get(alias)
                .is_some_and(|path| self.exported(path, raw).1.values.contains_key(raw)),
            None => self.values.contains_key(qualified.as_str()),
        }
    }

    /// A written type in an expression: the `P` of `id[P]` and
    /// `b.map[P](f)`, or the `Box[Int]` of `Box[Int].of(1)` (ADR 0150).
    /// Resolves its names as types and returns true, or returns false for
    /// any other expression, such as `xs[N]` with a constant `N`.
    fn written_type(&mut self, e: &mut Expr) -> Fallible<bool> {
        let typed = |s: &Self, n: &Name| {
            n.text
                .rsplit("::")
                .next()
                .is_some_and(|raw| raw.starts_with(|c: char| c.is_ascii_uppercase()))
                && !raw_has_member(&n.text)
                && !s.denotes_value(&n.text)
        };
        match &mut e.kind {
            ExprKind::Var(n) if typed(self, n) => {
                self.resolve(n, "type")?;
                Ok(true)
            }
            ExprKind::Index(base, arg) => {
                let ExprKind::Var(n) = &mut base.kind else {
                    return Ok(false);
                };
                if !typed(self, n) {
                    return Ok(false);
                }
                self.resolve(n, "type")?;
                self.written_arguments(arg)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The bracket after a written type or generic function: one type,
    /// or the list of `pair[Int, String]` (ADR 0169). An element that is
    /// not a written type resolves as an expression, for the checker to
    /// report.
    fn written_arguments(&mut self, e: &mut Expr) -> Fallible<()> {
        if let ExprKind::Call(n, items) = &mut e.kind
            && n.text == TYPE_LIST
        {
            for item in items {
                if !self.written_type(item)? {
                    self.expr(item)?;
                }
            }
        } else if !self.written_type(e)? {
            self.expr(e)?;
        }
        Ok(())
    }

    fn resolve(&self, n: &mut Name, kind: &str) -> Fallible<()> {
        if n.text.starts_with('.') {
            return Ok(());
        }
        if let Some(qualified) = self.qualify(&n.text) {
            n.text = qualified;
        }
        let text = n.text.clone();
        let (path, raw) = match text.split_once("::") {
            Some((alias, raw)) => (Some(self.aliases[alias].as_str()), raw),
            None => (None, text.as_str()),
        };
        // A built-in namespace implemented in Shiki (ADR 0291) keeps the
        // diagnostics of the built-in: its private helpers are unknown.
        let implicit = text.split_once("::").and_then(|(alias, _)| {
            path.and_then(crate::implicit_module)
                .filter(|m| m.0 == alias)
        });
        // A re-exported name resolves in the module that declares it, and
        // so do the variants and associated functions of a re-exported
        // type (ADR 0167).
        let path = path.map(|path| self.exported(path, raw).0);
        let member = |name: &str, kind: &str| -> Fallible<String> {
            if let Some(path) = path {
                let exported = &self.exports[path];
                let same_package = exported.package == self.package;
                let table = exported.map(kind);
                if let Some((alias, members)) = implicit
                    && !members.contains(&name)
                {
                    let hint = match crate::suggest::closest(name, members.iter().copied()) {
                        Some(c) => format!("; did you mean '{alias}.{c}'?"),
                        None => {
                            let all: Vec<String> =
                                members.iter().map(|m| format!("{alias}.{m}")).collect();
                            let all: Vec<&str> = all.iter().map(String::as_str).collect();
                            format!("; {}", crate::suggest::one_of(&all))
                        }
                    };
                    return Err(Diagnostic::new(
                        "SHK-N001",
                        n.span,
                        format!("unknown name '{alias}.{name}'{hint}"),
                    ));
                }
                match table.get(name) {
                    Some(vis) if vis.visible_to(same_package) => {
                        Ok(with_prefix(&exported.prefix, name))
                    }
                    None if kind == "value" && name == "parse" && exported.intrinsic_parse => {
                        Ok("Cli.parse".into())
                    }
                    Some(Visibility::Package) => Err(Diagnostic::new(
                        "SHK-N004",
                        n.span,
                        format!("'{path}.{name}' is package-internal (pub(pkg))"),
                    )),
                    Some(Visibility::Private) | Some(Visibility::Public) => Err(Diagnostic::new(
                        "SHK-N004",
                        n.span,
                        format!("'{path}.{name}' is private"),
                    )),
                    None => {
                        let visible = table
                            .iter()
                            .filter(|(_, vis)| vis.visible_to(same_package))
                            .map(|(key, _)| key.as_str())
                            .chain(exported.reexports.keys().map(String::as_str));
                        let hint = crate::suggest::closest(name, visible)
                            .map(|c| format!("; did you mean '{path}.{c}'?"))
                            .unwrap_or_default();
                        Err(Diagnostic::new(
                            "SHK-N001",
                            n.span,
                            format!("unknown {kind} '{path}.{name}'{hint}"),
                        ))
                    }
                }
            } else {
                let own = if kind == "type" {
                    &self.types
                } else if kind == "effect" {
                    &self.operations
                } else {
                    &self.values
                };
                Ok(if own.contains_key(name) {
                    with_prefix(&self.prefix, name)
                } else {
                    name.to_owned()
                })
            }
        };
        if let Some((owner, tag)) = raw.split_once('.') {
            // An inherent associated constant (`Byte.ZERO`, hoisted as `Byte@@const#ZERO`).
            let assoc_const = format!("{owner}@@const#{tag}");
            // A variant that several enums of its module declare is keyed
            // `Enum@Tag` (#183); `geo.Light.Red` names `Light@Red`.
            let scoped = format!("{owner}@{tag}");
            let declared = |name: &str| match path {
                Some(path) => self.exports[path].values.contains_key(name),
                None => self.values.contains_key(name),
            };
            if declared(&assoc_const) {
                n.text = member(&assoc_const, "value").map_err(|mut d| {
                    d.message = d.message.replace("@@const#", ".");
                    d
                })?;
            } else if !declared(tag)
                && !declared(&scoped)
                && let Ok(resolved_owner) = member(owner, "type")
            {
                // Associated constant of a trait implemented for `owner` (`geo.Byte.MAX`),
                // or a built-in type limit (`Int.MAX`).
                n.text = format!("{resolved_owner}.{tag}");
            } else {
                let tag = if !declared(tag) && declared(&scoped) {
                    scoped.as_str()
                } else {
                    tag
                };
                n.text = format!("{}.{}", member(owner, "type")?, member(tag, "value")?);
            }
        } else if path.is_none() {
            if kind == "value" && self.local_counts.contains_key(raw) {
                return Ok(());
            }
            let own = if kind == "type" {
                &self.types
            } else if kind == "effect" {
                &self.operations
            } else {
                &self.values
            };
            if own.contains_key(raw) {
                n.text = with_prefix(&self.prefix, raw);
            }
        } else {
            n.text = member(raw, kind)?;
        }
        Ok(())
    }

    fn row(&self, row: &mut EffectRow, span: Span) -> Fallible<()> {
        for text in std::mem::take(&mut row.labels) {
            let mut name = Name {
                text,
                span,
                public: false,
            };
            if !EFFECTS.contains(&name.text.as_str()) {
                self.resolve(&mut name, "effect")?;
            }
            if !row.labels.insert(name.text) {
                return Err(Diagnostic::new("SHK-E001", span, "duplicate effect"));
            }
        }
        Ok(())
    }

    fn ty(&self, t: &mut Type) -> Fallible<()> {
        let args = match t {
            Type::Numeric(_) | Type::Const(..) | Type::Projection(_) => return Ok(()),
            Type::Dyn(bounds, _) => {
                for bound in bounds {
                    self.resolve_trait(bound)?;
                }
                return Ok(());
            }
            Type::Tensor(_, dims, _) => dims,
            Type::Named(n, args) => {
                if args.is_empty() && !self.denotes_type(&n.text) && self.denotes_const(&n.text) {
                    self.resolve(n, "value")?;
                } else {
                    self.resolve(n, "type")?;
                }
                args
            }
            Type::Function(args, r, row) => {
                self.row(row, r.span().unwrap_or_default())?;
                self.ty(r)?;
                args
            }
        };
        for t in args {
            self.ty(t)?;
        }
        Ok(())
    }

    fn resolve_serde_value(&self, n: &mut Name) -> Fallible<()> {
        if let Some((alias, raw)) = n.text.split_once("::") {
            if !self.aliases.contains_key(alias) {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    n.span,
                    format!("unknown module '{alias}' in @serde attribute"),
                ));
            }
            if raw.contains("::") || raw.is_empty() {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    n.span,
                    format!("invalid function path '{}' in @serde attribute", n.text),
                ));
            }
            return self.resolve(n, "value");
        }
        if self.values.contains_key(&n.text) {
            n.text = with_prefix(&self.prefix, &n.text);
        }
        Ok(())
    }

    fn resolve_serde_default(&self, def: &mut SerdeDefault) -> Fallible<()> {
        match def {
            SerdeDefault::Fn(n) => self.resolve_serde_value(n),
            SerdeDefault::SomeValue(inner, _) => self.resolve_serde_default(inner),
            SerdeDefault::Quoted {
                raw, resolution, ..
            } => {
                // `::` is never valid user syntax for module paths; do not resolve it.
                if raw.contains("::") {
                    *resolution = SerdeQuotedResolution::Unresolved;
                } else if let Some((alias, member)) = raw.split_once('.') {
                    if let Some(path) = self.aliases.get(alias)
                        && !member.contains('.')
                        && !member.is_empty()
                    {
                        let exported = self.exported(path, member).1;
                        let same_package = exported.package == self.package;
                        *resolution = match exported.values.get(member) {
                            Some(vis) if vis.visible_to(same_package) => {
                                SerdeQuotedResolution::Resolved(with_prefix(
                                    &exported.prefix,
                                    member,
                                ))
                            }
                            Some(_) => SerdeQuotedResolution::Private(format!("{path}.{member}")),
                            None => SerdeQuotedResolution::Unresolved,
                        };
                    } else {
                        *resolution = SerdeQuotedResolution::Unresolved;
                    }
                } else if self.values.contains_key(raw.as_str()) {
                    *resolution = SerdeQuotedResolution::Resolved(with_prefix(&self.prefix, raw));
                } else {
                    *resolution = SerdeQuotedResolution::Unresolved;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn link(&mut self, p: &mut Program) -> Fallible<()> {
        for a in &mut p.aliases {
            self.declare(&mut a.name);
            self.ty(&mut a.target)?;
        }
        for s in &mut p.structs {
            self.declare(&mut s.name);
            for (_, bound) in &mut s.bounds {
                self.resolve_trait(bound)?;
            }
            for (_, t) in &mut s.fields {
                self.ty(t)?;
            }
            for attrs in s.serde_fields.values_mut() {
                if let Some(def) = &mut attrs.default {
                    self.resolve_serde_default(def)?;
                }
                if let Some(with) = &attrs.with {
                    if attrs.serialize.is_some() || attrs.deserialize.is_some() {
                        return Err(Diagnostic::new(
                            "SHK-T011",
                            with.name.span,
                            "@serde(with = ...) cannot be combined with serialize or deserialize",
                        ));
                    }
                    if with.name.text.is_empty() {
                        return Err(Diagnostic::new(
                            "SHK-T011",
                            with.name.span,
                            "@serde(with = ...) must be nonempty",
                        ));
                    }
                    let (mut enc, mut dec) = if self.aliases.contains_key(&with.name.text) {
                        (
                            Name {
                                public: false,
                                text: format!("{}::encode", with.name.text),
                                span: with.name.span,
                            },
                            Name {
                                public: false,
                                text: format!("{}::decode", with.name.text),
                                span: with.name.span,
                            },
                        )
                    } else {
                        (
                            Name {
                                public: false,
                                text: format!("{}_encode", with.name.text),
                                span: with.name.span,
                            },
                            Name {
                                public: false,
                                text: format!("{}_decode", with.name.text),
                                span: with.name.span,
                            },
                        )
                    };
                    self.resolve_serde_value(&mut enc)?;
                    self.resolve_serde_value(&mut dec)?;
                    attrs.serialize = Some(SerdeRef {
                        name: enc,
                        quoted: with.quoted,
                    });
                    attrs.deserialize = Some(SerdeRef {
                        name: dec,
                        quoted: with.quoted,
                    });
                    attrs.with = None;
                } else {
                    if let Some(ser) = &mut attrs.serialize {
                        self.resolve_serde_value(&mut ser.name)?;
                    }
                    if let Some(de) = &mut attrs.deserialize {
                        self.resolve_serde_value(&mut de.name)?;
                    }
                }
            }
        }
        for c in &mut p.consts {
            self.declare(&mut c.name);
        }
        for e in &mut p.enums {
            self.declare(&mut e.name);
            let old_variants = std::mem::take(&mut e.serde_variants);
            for (v, fields) in &mut e.variants {
                let raw_name = v.text.clone();
                self.declare(v);
                if let Some(attrs) = old_variants.get(&raw_name) {
                    e.serde_variants.insert(v.text.clone(), attrs.clone());
                }
                for t in fields {
                    self.ty(t)?;
                }
            }
        }
        for op in &mut p.operations {
            self.declare(&mut op.name);
            for (_, ty) in &mut op.params {
                self.ty(ty)?;
            }
            if let Some(r) = &mut op.result {
                self.ty(r)?;
            }
        }
        for t in &mut p.traits {
            self.declare(&mut t.name);
            for parent in &mut t.supertraits {
                self.resolve_trait(parent)?;
            }
            for m in &mut t.methods {
                self.row(&mut m.effects, m.name.span)?;
                for (_, ty) in &mut m.params {
                    self.ty(ty)?;
                }
                if let Some(r) = &mut m.result {
                    self.ty(r)?;
                }
            }
            for d in &mut t.defaults {
                self.function(d)?;
            }
        }
        for i in &mut p.impls {
            let blanket = i.interface.is_some()
                && i.generics.len() == 1
                && !i.generics[0].constant
                && i.target.text == i.generics[0].name.text;
            if !blanket {
                self.resolve(&mut i.target, "type")?;
            }
            for ty in &mut i.interface_args {
                self.ty(ty)?;
            }
            for (_, bound) in &mut i.bounds {
                self.resolve_trait(bound)?;
            }
            if let Some(n) = &mut i.interface {
                self.resolve_trait(n)?;
            }
            for (_, ty) in &mut i.associated {
                self.ty(ty)?;
            }
            for m in &mut i.methods {
                self.function(m)?;
            }
        }
        for f in &mut p.functions {
            self.declare(&mut f.name);
            self.function(f)?;
        }
        Ok(())
    }
    fn function(&mut self, f: &mut Function) -> Fallible<()> {
        self.row(&mut f.effects, f.name.span)?;
        for g in &f.generics {
            if self.types.contains_key(&g.text) {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    g.span,
                    "type parameter shadows local type",
                ));
            }
        }
        for (_, n) in &mut f.bounds {
            self.resolve_trait(n)?;
        }
        for e in &mut f.equations {
            self.resolve_trait(&mut e.interface)?;
            self.ty(&mut e.ty)?;
        }
        for (n, t) in &mut f.params {
            self.ty(t)?;
            self.bind(n)?;
        }
        if let Some(r) = &mut f.result {
            self.ty(r)?;
        }
        for e in &mut f.requires {
            self.expr(e)?;
        }
        if let Some(m) = &mut f.decreases {
            self.expr(m)?;
        }
        self.push_local("result".into());
        for e in &mut f.ensures {
            self.expr(e)?;
        }
        self.pop_local();
        self.expr(&mut f.body)?;
        self.clear_locals();
        Ok(())
    }
    fn pattern(&mut self, p: &mut Pattern) -> Fallible<()> {
        // `Rect { w, .. }` matches a struct-like variant imported by name
        // (#248), as `Shape.Rect { w, .. }` does.
        if let PatKind::Struct(n, ..) = &p.kind
            && let Some((variant, payload)) = self.selected_record_variant(n)
            && let PatKind::Struct(_, fields, rest) = std::mem::replace(&mut p.kind, PatKind::Wild)
        {
            p.kind = PatKind::Variant(
                variant,
                vec![Pattern {
                    kind: PatKind::Struct(payload, fields, rest),
                    span: p.span,
                }],
            );
        }
        // `geo.P(x, y)` matches a tuple struct of another module (#216).
        if let PatKind::Variant(n, _) = &p.kind
            && self.positional(n).is_some()
            && let PatKind::Variant(n, patterns) = std::mem::replace(&mut p.kind, PatKind::Wild)
        {
            p.kind = PatKind::Struct(n, numbered(patterns, |p| p.span), false);
        }
        // `geo.UserId(raw)` matches a newtype of another module (#307).
        if let PatKind::Variant(n, _) = &p.kind
            && self.is_newtype(n)
            && let PatKind::Variant(n, mut patterns) = std::mem::replace(&mut p.kind, PatKind::Wild)
        {
            if patterns.len() != 1 {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    n.span,
                    format!(
                        "'{}' expects 1 argument(s), found {}",
                        n.text.replace("::", "."),
                        patterns.len()
                    ),
                ));
            }
            let inner = patterns.pop().unwrap();
            let field = Name {
                public: false,
                text: "@inner".into(),
                span: inner.span,
            };
            p.kind = PatKind::Struct(n, vec![(field, inner)], false);
        }
        match &mut p.kind {
            PatKind::Bind(n) => self.bind(n)?,
            PatKind::Variant(n, patterns) => {
                self.resolve(n, "value")?;
                for p in patterns {
                    self.pattern(p)?;
                }
            }
            // Every alternative binds the same names: bind them once.
            PatKind::Or(alternatives) => {
                let base = self.locals.len();
                for (i, p) in alternatives.iter_mut().enumerate() {
                    if i > 0 {
                        self.truncate_locals(base);
                    }
                    self.pattern(p)?;
                }
            }
            PatKind::Struct(n, fields, _) => {
                self.resolve(n, "type")?;
                for (_, p) in fields {
                    self.pattern(p)?;
                }
            }
            PatKind::At(n, inner) => {
                self.bind(n)?;
                self.pattern(inner)?;
            }
            PatKind::Slice(..) | PatKind::Range(..) | PatKind::StrPrefix(..) => {
                for p in p.children_mut() {
                    self.pattern(p)?;
                }
            }
            PatKind::Wild | PatKind::Lit(_) => {}
        }
        Ok(())
    }

    fn expr(&mut self, e: &mut Expr) -> Fallible<()> {
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || self.visit_expr(e))
    }
    /// `geo.P` when module `geo` declares `struct P(Int, Int)` or a struct
    /// without fields (#216): the struct, not a value.
    fn positional(&self, n: &Name) -> Option<usize> {
        let qualified = self.qualify(&n.text);
        let (alias, raw) = qualified.as_deref().unwrap_or(&n.text).split_once("::")?;
        let exported = self.exported(self.aliases.get(alias)?, raw).1;
        if raw.contains('.') || exported.values.contains_key(raw) {
            return None;
        }
        exported.positional.get(raw).copied()
    }

    fn visit_expr(&mut self, e: &mut Expr) -> Fallible<()> {
        use ExprKind::*;
        let base = self.locals.len();
        // `geo.P(1, 2)` and `geo.U` build a struct of another module (#216).
        let positional = match &e.kind {
            Call(n, args) => self
                .positional(n)
                .filter(|&count| count > 0 || args.is_empty()),
            Var(n) => self.positional(n).filter(|&count| count == 0),
            _ => None,
        };
        // `Rect { w: 1, h: 2 }` builds a struct-like variant imported by
        // name (#248): its payload struct wrapped in the variant.
        if let Struct(n, _) | DefaultStruct(n, _) = &e.kind
            && let Some((variant, payload)) = self.selected_record_variant(&n.name)
        {
            let mut fields = std::mem::replace(&mut e.kind, Lit(Literal::Unit));
            let mut type_args = vec![];
            if let Struct(n, _) | DefaultStruct(n, _) = &mut fields {
                n.name = payload;
                type_args = std::mem::take(&mut n.type_args);
            }
            e.kind = Call(
                Callee {
                    name: variant,
                    type_args,
                },
                vec![Expr {
                    kind: fields,
                    span: e.span,
                }],
            );
        }
        if positional.is_some() {
            let kind = std::mem::replace(&mut e.kind, Lit(Literal::Unit));
            e.kind = match kind {
                Call(callee, args) => Struct(callee, numbered(args, |a| a.span)),
                Var(name) => Struct(name.into(), vec![]),
                _ => unreachable!(),
            };
        }
        match &mut e.kind {
            Break(_, None) | Continue(_) | Lit(_) | Return(None) => {}
            Break(_, Some(v)) => self.expr(v)?,
            Var(n) => self.resolve(n, "value")?,
            Call(n, args) => {
                // `P@default`, `P@parse`, `P@from` and `P@try_from` call a
                // static standard-trait method (ADR 0104) unless a checked
                // record declares its own `P@try_from` constructor.
                let statics = n.text.split_once('@').filter(|(owner, member)| {
                    !owner.is_empty()
                        && matches!(*member, "default" | "parse" | "from" | "try_from")
                });
                if let Some((owner, member)) = statics {
                    let mut value = n.name.clone();
                    let declared =
                        self.resolve(&mut value, "value").is_ok() && value.text != n.text;
                    if declared {
                        n.name = value;
                    } else {
                        let member = member.to_owned();
                        let mut ty = Name {
                            text: owner.to_owned(),
                            ..n.name.clone()
                        };
                        let resolved = match self.resolve(&mut ty, "type") {
                            Ok(()) if ty.text != owner => ty.text,
                            Ok(()) => {
                                let mut val = Name {
                                    text: owner.to_owned(),
                                    ..n.name.clone()
                                };
                                if self.resolve(&mut val, "value").is_ok() && val.text != owner {
                                    val.text
                                } else {
                                    ty.text
                                }
                            }
                            Err(err) => {
                                let mut val = Name {
                                    text: owner.to_owned(),
                                    ..n.name.clone()
                                };
                                if self.resolve(&mut val, "value").is_ok() {
                                    val.text
                                } else {
                                    return Err(err);
                                }
                            }
                        };
                        n.name.text = format!("{resolved}@{member}");
                    }
                } else if !n
                    .text
                    .rsplit_once("::")
                    .map_or(n.text.as_str(), |(_, raw)| raw)
                    .split_once('.')
                    .is_some_and(|(_, member)| member.starts_with(char::is_lowercase))
                {
                    self.resolve(&mut n.name, "value")?;
                }
                for ty in &mut n.type_args {
                    self.ty(ty)?;
                }
                for a in args {
                    self.expr(a)?;
                }
            }
            Method(v, member, args)
                if let Var(owner) = &v.kind
                    && let Some(qualified) = self.associated_owner(&owner.text, &member.text) =>
            {
                // `geo.P.new(1)` calls the associated function `P@new` of
                // module `geo` (ADR 0119), and so does `P.new(1)` after
                // `import geo.{P}` (#216).
                let callee = Name {
                    text: format!("{qualified}@{}", member.text),
                    span: Span {
                        end: member.span.end,
                        ..owner.span
                    },
                    public: owner.public,
                };
                let args = std::mem::take(args);
                e.kind = Call(
                    Callee {
                        name: callee,
                        type_args: vec![],
                    },
                    args,
                );
                return self.visit_expr(e).map_err(|mut d| {
                    d.message = d.message.replace('@', ".");
                    d
                });
            }
            // `geo.V.zero()` names a type of another module: the checker
            // calls the associated function of a trait it implements (#215).
            Method(v, member, args)
                if let Var(owner) = &v.kind
                    && member.text.starts_with(|c: char| c.is_lowercase())
                    && !self.locals.contains(&owner.text)
                    && owner
                        .text
                        .rsplit("::")
                        .next()
                        .unwrap()
                        .starts_with(char::is_uppercase)
                    && !self.denotes_value(&owner.text)
                    && self.resolve(&mut owner.clone(), "type").is_ok() =>
            {
                if let Var(owner) = &mut v.kind {
                    self.resolve(owner, "type")?;
                }
                for a in args {
                    self.expr(a)?;
                }
            }
            Method(v, member, args) => {
                if let Var(owner) = &v.kind {
                    let owner = owner.clone();
                    self.note_shadowed(&owner, member);
                }
                self.expr(v)?;
                for a in args {
                    self.expr(a)?;
                }
            }
            Apply(v, args) => {
                self.expr(v)?;
                for a in args {
                    self.expr(a)?;
                }
            }
            Array(args) => {
                for a in args {
                    self.expr(a)?;
                }
            }
            Closure(c) => {
                let c = std::sync::Arc::get_mut(c).expect("fresh syntax");
                self.row(&mut c.effects, c.body.span)?;
                for (n, t) in &mut c.params {
                    if let Some(t) = t {
                        self.ty(t)?;
                    }
                    self.bind(n)?;
                }
                if let Some(r) = &mut c.result {
                    self.ty(r)?;
                }
                self.expr(&mut c.body)?;
            }
            Struct(n, fields) | Validated(n, fields) | DefaultStruct(n, fields) => {
                self.resolve(&mut n.name, "type")?;
                for ty in &mut n.type_args {
                    self.ty(ty)?;
                }
                let enum_map = n.name.text == "EnumMap";
                for (field, v) in fields {
                    if enum_map {
                        if field.text.contains('.') || field.text.contains("::") {
                            self.resolve(field, "value")?;
                        } else if self.values.contains_key(&field.text) {
                            field.text = with_prefix(&self.prefix, &field.text);
                        }
                    }
                    self.expr(v)?;
                }
            }
            Update(n, fields, base) => {
                self.resolve(&mut n.name, "type")?;
                for ty in &mut n.type_args {
                    self.ty(ty)?;
                }
                for (_, v) in fields {
                    self.expr(v)?;
                }
                self.expr(base)?;
            }
            Field(v, member) => {
                if let Var(owner) = &v.kind {
                    if let Some(qualified) =
                        self.associated_owner(&owner.text, &format!("@const#{}", member.text))
                    {
                        let mut callee = Name {
                            text: format!("{qualified}@@const#{}", member.text),
                            span: Span {
                                end: member.span.end,
                                ..owner.span
                            },
                            public: owner.public,
                        };
                        self.resolve(&mut callee, "value").map_err(|mut d| {
                            d.message = d.message.replace("@@const#", ".");
                            d
                        })?;
                        e.kind = Var(callee);
                        return Ok(());
                    }
                    if !self.locals.contains(&owner.text)
                        && owner
                            .text
                            .rsplit("::")
                            .next()
                            .unwrap()
                            .starts_with(char::is_uppercase)
                        && !self.denotes_value(&owner.text)
                        && self.resolve(&mut owner.clone(), "type").is_ok()
                    {
                        if let Var(owner) = &mut v.kind {
                            self.resolve(owner, "type")?;
                        }
                        return Ok(());
                    }
                    let owner = owner.clone();
                    self.note_shadowed(&owner, member);
                }
                self.expr(v)?
            }
            Construct(_, v, _) | Try(v) | Unary(_, v) | Return(Some(v)) => self.expr(v)?,
            // `Box[Int]` in `Box[Int].of(1)`, and the `P` of `id[P]`.
            Index(a, b) => {
                if !self.written_type(a)? {
                    self.expr(a)?;
                }
                self.written_arguments(b)?;
            }
            Binary(_, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            If(c, y, n) => {
                self.expr(c)?;
                self.expr(y)?;
                if let Some(n) = n {
                    self.expr(n)?;
                }
            }
            While(cond, spec, body) => {
                self.expr(cond)?;
                for clause in spec.invariants.iter_mut().chain(&mut spec.decreases) {
                    self.expr(clause)?;
                }
                self.expr(body)?;
            }
            Quantifier(_, name, ty, body) => {
                self.ty(ty)?;
                self.bind(name)?;
                self.expr(body)?;
            }
            For(pattern, items, spec, body) => {
                self.expr(items)?;
                self.pattern(pattern)?;
                for clause in spec.invariants.iter_mut().chain(&mut spec.decreases) {
                    self.expr(clause)?;
                }
                self.expr(body)?;
            }
            Match(v, arms) => {
                self.expr(v)?;
                for arm in arms {
                    self.pattern(&mut arm.pattern)?;
                    if let Some(g) = &mut arm.guard {
                        self.expr(g)?;
                    }
                    self.expr(&mut arm.body)?;
                    self.truncate_locals(base);
                }
            }
            Block(stmts, tail) => {
                for stmt in stmts {
                    match stmt {
                        Statement::Bind(pattern, annotation, value) => {
                            if let Some(t) = annotation {
                                self.ty(t)?;
                            }
                            self.expr(value)?;
                            self.pattern(pattern)?;
                        }
                        Statement::Let {
                            name,
                            annotation,
                            value,
                            ..
                        } => {
                            if let Some(t) = annotation {
                                self.ty(t)?;
                            }
                            self.expr(value)?;
                            self.bind(name)?;
                        }
                        Statement::Assign(_, path, _, v) => {
                            for step in path {
                                if let Place::Index(i) = step {
                                    self.expr(i)?;
                                }
                            }
                            self.expr(v)?;
                        }
                        Statement::Assert(v) | Statement::Discard(v) => self.expr(v)?,
                    }
                }
                if let Some(v) = tail {
                    self.expr(v)?;
                }
            }
        }
        self.truncate_locals(base);
        Ok(())
    }
}

/// The fields `0`, `1`, ... of a tuple struct literal or pattern (#216).
fn numbered<T>(items: Vec<T>, span: impl Fn(&T) -> Span) -> Vec<(Name, T)> {
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            let name = Name {
                public: false,
                text: i.to_string(),
                span: span(&item),
            };
            (name, item)
        })
        .collect()
}

/// `Shape.Circle` or `Shape@Rect`: a member of a type, not a type.
fn raw_has_member(text: &str) -> bool {
    text.rsplit("::")
        .next()
        .is_some_and(|raw| raw.contains(['.', '@']))
}
