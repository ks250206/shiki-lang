//! Read-only, checked symbol lookup (ADR 0421). The host supplies a module
//! snapshot and resolves CLI spellings. Only Stage 2 decides what it declares.
use crate::{Project, development, gather_analysis_modules, package};
use serde_json::{Value, json};
use shiki_compiler::stage2_query::{
    self, AnalysisModuleInput, AnalysisRequest, LookupImpl, LookupItem, SourceLoc,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::ExitCode,
};

struct Error {
    code: String,
    message: String,
    candidates: Vec<String>,
}

impl Error {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            candidates: vec![],
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

pub fn command(args: &[String]) -> ExitCode {
    let json = args.iter().any(|arg| arg == "--json");
    let impls = args.iter().any(|arg| arg == "--impls");
    let name = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map_or("", String::as_str);
    let result = if name.is_empty()
        || args.len() != 1 + usize::from(json) + usize::from(impls)
        || name.split('.').any(str::is_empty)
    {
        Err(Error::new(
            "usage",
            "usage: shiki show NAME [--impls] [--json]",
        ))
    } else if crate::frontend::primary() != "stage2" {
        Err(Error::new(
            "SHK-B002",
            "shiki show requires the distributed CLI with Stage 2",
        ))
    } else {
        lookup(name, impls)
    };
    match result {
        Ok(value) => {
            if json {
                println!("{value}");
            } else {
                print_text(&value, impls);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if json {
                println!(
                    "{}",
                    json!({"schemaVersion":1,"ok":false,"query":name,
                    "error":{"code":e.code,"message":e.message,"candidates":e.candidates}})
                );
            } else {
                eprintln!("error[{}]: {}", e.code, e.message);
                for candidate in e.candidates {
                    eprintln!("  {candidate}");
                }
            }
            if e.code == "usage" {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

struct Scope {
    request: AnalysisRequest,
    packages: BTreeMap<String, String>,
    root: String,
}

fn standard(name: &str) -> Option<String> {
    let mut text = shiki_interpreter::standard_module(name)?.to_owned();
    if let Some(extra) = shiki_interpreter::standard_extension(name) {
        text.push_str(extra);
    }
    Some(text)
}

fn unresolved(name: &str) -> Error {
    Error::new("unresolved", format!("no declaration found for '{name}'"))
}

fn private(name: &str) -> Error {
    Error::new(
        "private",
        format!("'{name}' is private or inaccessible from this package"),
    )
}

fn snapshot(name: &str) -> Result<Scope> {
    let mut packages = BTreeMap::new();
    let mut root = String::new();
    let modules = if name.starts_with("std.") {
        if name.starts_with("std.plot.export.") {
            return Err(private(name));
        }
        let module = name
            .match_indices('.')
            .rev()
            .map(|(i, _)| &name[..i])
            .find(|m| shiki_interpreter::standard_module(m).is_some())
            .ok_or_else(|| unresolved(name))?;
        let mut project = Project::file(module);
        let source = standard(module).unwrap();
        let checked = shiki_compiler::compiler_host::native_source(module)
            .map_or_else(|| source.clone(), str::to_owned);
        project.source = Some(source);
        let mut modules = gather_analysis_modules(&project, module, checked);
        // Keep the standard module's resolver prefix, just like a package
        // module. The entry itself has an empty prefix in the impl table.
        modules.insert(
            0,
            AnalysisModuleInput {
                key: "@".into(),
                path: "<show>".into(),
                source: format!("import {module} as lookup0\n"),
            },
        );
        modules
    } else if let Ok(dir) = package::root(None) {
        let project = package::open_readonly(Some(&dir))
            .map_err(|e| Error::new("package", format!("{}: {}", e.file.display(), e.message)))?;
        root = package::manifest_name(&dir).unwrap_or_default();
        let mut imports = BTreeSet::new();
        let mut aliases = BTreeMap::new();
        for (alias, &id) in &project.packages[0].deps {
            aliases.insert(id, alias.as_str());
        }
        // Make even unimported source modules reachable to the type checker.
        // Use the verified dependency snapshot when the package has one.
        for (id, pkg) in project.packages.iter().enumerate() {
            if id != 0 && !aliases.contains_key(&id) {
                continue;
            }
            let paths = match &pkg.snapshot {
                Some(files) => files.keys().map(|f| pkg.src.join(f)).collect(),
                None => package::shiki_files(&pkg.src),
            };
            for path in paths {
                let Some(local) = package::module_name(&pkg.src, &path) else {
                    continue;
                };
                let module = match aliases.get(&id) {
                    Some(alias) if local == "lib" => (*alias).to_string(),
                    Some(alias) => format!("{alias}.{local}"),
                    None => local,
                };
                if project.resolve(0, &module).0 == id {
                    imports.insert(module.clone());
                    packages.insert(
                        module,
                        aliases
                            .get(&id)
                            .map_or_else(|| root.clone(), |s| s.to_string()),
                    );
                }
            }
        }
        let mut source = String::new();
        for (i, m) in imports.iter().enumerate() {
            source.push_str(&format!("import {m} as lookup{i}\n"));
        }
        let mut modules = gather_analysis_modules(&project, "<show>", source);
        // A dependency's own 'import util' must not bind a sibling package's
        // util. Use the package edges and canonical identities of cli.gather.
        let mut edges = Vec::new();
        for (id, pkg) in project.packages.iter().enumerate() {
            let from = if id == 0 {
                String::new()
            } else {
                id.to_string()
            };
            for (alias, to) in &pkg.deps {
                edges.push(format!("{from}:{alias}={to}"));
            }
        }
        if !edges.is_empty() {
            modules[0].key = format!("@\0{}", edges.join(","));
            for m in modules.iter_mut().skip(1) {
                let Some((_, tag)) = m.key.split_once('\0') else {
                    continue;
                };
                let Some((local, id)) = tag.rsplit_once('#') else {
                    continue;
                };
                let path = match id.parse::<usize>().ok().and_then(|i| aliases.get(&i)) {
                    Some(alias) if local == "lib" => alias.to_string(),
                    Some(alias) => format!("{alias}.{local}"),
                    None => format!("#{id}.{local}"),
                };
                m.key = format!("{path}\0{tag}");
            }
        }
        modules
    } else {
        vec![AnalysisModuleInput {
            key: "@".into(),
            path: "<show>".into(),
            source: String::new(),
        }]
    };
    Ok(Scope {
        request: AnalysisRequest {
            document_version: 0,
            graph_generation: 0,
            modules,
        },
        packages,
        root,
    })
}

fn location(path: &str, source: &str, at: SourceLoc) -> Result<Value> {
    let Some(prefix) = source
        .get(..at.start)
        .filter(|_| source.get(at.start..at.end).is_some())
    else {
        return Err(Error::new("analysis", "invalid Stage 2 source span"));
    };
    Ok(json!({"path":path,"start":at.start,"end":at.end,
        "line":prefix.bytes().filter(|&b|b==b'\n').count()+1,
        "column":prefix.rsplit('\n').next().unwrap_or("").chars().count()+1}))
}

impl Scope {
    fn source(&self, at: SourceLoc) -> Result<&AnalysisModuleInput> {
        self.request
            .modules
            .get(at.file)
            .ok_or_else(|| Error::new("analysis", "invalid Stage 2 file number"))
    }

    fn package(&self, module: &str) -> Option<&str> {
        if module.starts_with("std.") {
            Some("std")
        } else if module == "prelude" {
            Some("prelude")
        } else {
            self.packages.get(module).map(String::as_str)
        }
    }

    fn impl_location(&self, imp: &LookupImpl) -> Result<Value> {
        let mut at = imp.span;
        let input = self.source(at)?;
        if imp.module.starts_with("std.") {
            let canonical = standard(&imp.module).ok_or_else(|| private(&imp.module))?;
            if input.source != canonical {
                // Provider imports and substitutions shift byte offsets. Match
                // the original declaration by its target and interface.
                let program = shiki_syntax::parse(&canonical).map_err(|_| private(&imp.module))?;
                let mut spans = program.impls.iter().filter_map(|i| {
                    let interface = i.interface.as_ref()?;
                    (imp.target.rsplit('.').next()? == i.target.text
                        && imp.interface.rsplit('.').next()? == interface.text
                        && i.derived == (imp.origin == "builtin-derive"))
                        .then_some(interface.span)
                });
                let span = spans
                    .next()
                    .filter(|_| spans.next().is_none())
                    .ok_or_else(|| {
                        Error::new(
                            "analysis",
                            "cannot map standard implementation to its source",
                        )
                    })?;
                at.start = span.start;
                at.end = span.end;
            }
            return location(&imp.module, &canonical, at);
        }
        location(&input.path, &input.source, at)
    }

    fn item_location(&self, item: &mut LookupItem) -> Result<Value> {
        let Some(mut at) = item.span else {
            if item.module == "prelude" {
                return Ok(Value::Null);
            }
            return Err(Error::new("analysis", "missing declaration span"));
        };
        let input = self.source(at)?;
        if item.module.starts_with("std.") {
            let canonical = standard(&item.module).ok_or_else(|| private(&item.name))?;
            if input.source != canonical {
                let (span, sig, doc) = development::canonical_std_item(
                    &canonical,
                    &item.name,
                    item.return_type.is_some(),
                )
                .ok_or_else(|| private(&item.name))?;
                at.start = span.start;
                at.end = span.end;
                item.signature = sig;
                item.documentation = doc;
            }
            return location(&item.module, &canonical, at);
        }
        location(&input.path, &input.source, at)
    }
}

fn lookup(query: &str, include_impls: bool) -> Result<Value> {
    let scope = snapshot(query)?;
    let wanted = query.rsplit('.').next().unwrap();
    let index = stage2_query::query_lookup(&scope.request, wanted).map_err(|e| {
        let code = match &e {
            stage2_query::QueryError::Diagnostic { code, .. } => code.as_str(),
            _ => "analysis",
        };
        Error::new(code, e.to_string())
    })?;
    let mut matches = Vec::new();
    let mut hidden = false;
    for mut item in index.items {
        let builtin = item.module == "prelude" && item.span.is_none();
        let qualified = format!("{}.{}", item.module, item.name);
        let specialized = item
            .receiver
            .as_ref()
            .is_some_and(|receiver| query == format!("prelude.{receiver}.{wanted}"));
        let forwarded = builtin && query == "Array.map" && item.name == "Iterator.map";
        let exported = index.reexports.iter().any(|(alias, origin)| {
            query.strip_prefix(alias).is_some_and(|rest| {
                qualified == format!("{origin}{rest}") && (rest.is_empty() || rest.starts_with('.'))
            })
        });
        if query != qualified
            && query != item.name
            && query != wanted
            && !specialized
            && !forwarded
            && !exported
            && (scope.root.is_empty() || query != format!("{}.{qualified}", scope.root))
        {
            continue;
        }
        if scope.package(&item.module).is_none()
            || item.module.starts_with("std.plot.export.")
            || item.visibility != "public"
                && !(item.visibility == "package"
                    && scope.packages.contains_key(&item.module)
                    && item.span.is_some_and(|at| {
                        scope
                            .request
                            .modules
                            .get(at.file)
                            .is_some_and(|input| !input.key.contains('\0'))
                    }))
        {
            hidden = true;
            continue;
        }
        if forwarded {
            item.documentation = concat!(
                "Array.map is a lookup shortcut. Use xs.iter().map(f) to obtain an Iterator, ",
                "or xs.iter().map(f).collect() for an Array."
            )
            .into();
        }
        matches.push((qualified, item));
    }
    if matches.is_empty() {
        return Err(if hidden {
            private(query)
        } else {
            unresolved(query)
        });
    }
    if matches.len() != 1 {
        let mut candidates: Vec<_> = matches
            .into_iter()
            .map(|(name, item)| match item.receiver {
                Some(receiver) => format!("prelude.{receiver}.{wanted}"),
                None => name,
            })
            .collect();
        candidates.sort();
        return Err(Error {
            code: "ambiguous".into(),
            message: format!("'{query}' is ambiguous. Qualify the name"),
            candidates,
        });
    }
    let (qualified, mut item) = matches.pop().unwrap();
    if include_impls && item.return_type.is_some() {
        return Err(Error::new(
            "invalidTarget",
            "--impls requires a type or trait",
        ));
    }
    let loc = scope.item_location(&mut item)?;
    let mut symbol = serde_json::to_value(&item).unwrap();
    symbol.as_object_mut().unwrap().remove("span");
    symbol["qualifiedName"] = json!(qualified);
    symbol["package"] = json!(scope.package(&item.module));
    symbol["location"] = loc;
    let mut impls = Vec::new();
    if include_impls {
        let key = if item.span.is_none() {
            &item.name
        } else {
            &qualified
        };
        for imp in index.impls {
            let target = if item.kind == "trait" {
                &imp.interface
            } else {
                &imp.target
            };
            if target != key || scope.package(&imp.module).is_none() {
                continue;
            }
            let mut value = serde_json::to_value(&imp).unwrap();
            value.as_object_mut().unwrap().remove("span");
            value["package"] = json!(scope.package(&imp.module));
            value["location"] = scope.impl_location(&imp)?;
            impls.push(value);
        }
    }
    Ok(json!({"schemaVersion":1,"ok":true,"query":query,"symbol":symbol,"impls":impls}))
}

fn print_text(value: &Value, include_impls: bool) {
    let s = &value["symbol"];
    let field = |key: &str| s[key].as_str().unwrap_or_default();
    let source = |loc: &Value| match loc["path"].as_str() {
        Some(path) => format!("{path}:{}:{}", loc["line"], loc["column"]),
        None => "built-in".to_owned(),
    };
    println!(
        "{}  ({} {}, package {})",
        field("qualifiedName"),
        field("visibility"),
        field("kind"),
        field("package")
    );
    println!("{}", source(&s["location"]));
    println!("{}", field("signature"));
    if let Some(bounds) = s["bounds"].as_array().filter(|xs| !xs.is_empty()) {
        println!(
            "Bounds: {}",
            bounds
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !field("documentation").is_empty() {
        println!("\n{}", field("documentation"));
    }
    if include_impls {
        println!("\nImplementations");
        let rows = value["impls"].as_array().unwrap();
        if rows.is_empty() {
            println!("  (none)");
        }
        for row in rows {
            println!(
                "  {}  [{}]  {} for {}  {}",
                row["signature"].as_str().unwrap(),
                row["origin"].as_str().unwrap(),
                row["trait"].as_str().unwrap(),
                row["target"].as_str().unwrap(),
                source(&row["location"])
            );
        }
    }
}
