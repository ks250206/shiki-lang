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
    let (mut json, mut impls, mut valid) = (false, false, true);
    let mut names = vec![];
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        match arg {
            "--impls" if !impls => impls = true,
            "--json" | "--format=json" if !json => json = true,
            "--format" if !json && rest.clone().next() == Some("json") => {
                rest.next();
                json = true;
            }
            _ if arg.starts_with('-') => valid = false,
            _ => names.push(arg),
        }
    }
    let name = names.first().copied().unwrap_or("");
    let result = if !valid || names.len() != 1 || name.split('.').any(str::is_empty) {
        Err(Error::new(
            "usage",
            "usage: shiki show NAME [--impls] [--json | --format json]",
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
    transitive: BTreeMap<String, String>,
    root: String,
}

fn standard(name: &str) -> Option<String> {
    // ADR 0363 reserves the modules below std.plot.export for its renderer.
    if name.starts_with("std.plot.export.") {
        return None;
    }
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
    let mut transitive = BTreeMap::new();
    let mut root = String::new();
    let modules = if name.starts_with("std.") {
        let module = name
            .match_indices('.')
            .rev()
            .map(|(i, _)| &name[..i])
            .find(|m| shiki_interpreter::standard_module(m).is_some())
            .ok_or_else(|| unresolved(name))?;
        let mut project = Project::file(module);
        let source = standard(module).ok_or_else(|| private(name))?;
        let checked = shiki_compiler::compiler_host::native_source(module)
            .map_or_else(|| source.clone(), str::to_owned);
        project.source = Some(source);
        let mut modules = gather_analysis_modules(&project, module, checked);
        // Keep the standard module's resolver prefix, just like a package
        // module. The entry itself has an empty prefix in the impl table.
        let metadata = std::mem::replace(&mut modules[0].key, module.to_owned());
        modules.insert(
            0,
            AnalysisModuleInput {
                key: metadata.replacen(module, "@", 1),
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
        let modules = gather_analysis_modules(&project, "<show>", source);
        for m in &modules {
            // A module of a dependency that the root package does not name.
            let path = m.key.split('\0').next().unwrap();
            if path.starts_with('#') {
                transitive.insert(path.to_owned(), project.user_names(path));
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
        transitive,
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
        } else {
            self.packages.get(module).map(String::as_str)
        }
    }

    fn display_name<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        if let Some((module, item)) = name.rsplit_once('.')
            && let Some(alias) = self.transitive.get(module)
        {
            return format!("{alias}.{item}").into();
        }
        name.into()
    }

    fn impl_location(&self, imp: &LookupImpl) -> Result<Option<Value>> {
        let mut at = imp.span;
        let input = self.source(at)?;
        if imp.module.starts_with("std.") {
            let Some(canonical) = standard(&imp.module) else {
                return Ok(None);
            };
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
                let Some(span) = spans.next() else {
                    return Ok(None);
                };
                if spans.next().is_some() {
                    return Err(Error::new(
                        "analysis",
                        "ambiguous standard implementation span",
                    ));
                }
                at.start = span.start;
                at.end = span.end;
            }
            return location(&imp.module, &canonical, at).map(Some);
        }
        location(&input.path, &input.source, at).map(Some)
    }

    fn item_location(&self, item: &mut LookupItem) -> Result<Option<Value>> {
        let Some(mut at) = item.span else {
            if item.module == "prelude" {
                return Ok(Some(Value::Null));
            }
            return Err(Error::new("analysis", "missing declaration span"));
        };
        let input = self.source(at)?;
        if item.module.starts_with("std.") {
            let Some(canonical) = standard(&item.module) else {
                return Ok(None);
            };
            if input.source != canonical {
                let Some((span, sig, doc)) = development::canonical_std_item(
                    &canonical,
                    &item.name,
                    item.return_type.is_some(),
                ) else {
                    return Ok(None);
                };
                at.start = span.start;
                at.end = span.end;
                item.signature = sig;
                item.documentation = doc;
            }
            return location(&item.module, &canonical, at).map(Some);
        }
        location(&input.path, &input.source, at).map(Some)
    }
}

// Like doc's merge_std_bytes_octets_docs, prefer the checked structs to
// the provider aliases. No other declaration in std.octets is public API.
fn byte_type(name: &str) -> bool {
    matches!(name, "Bytes" | "ByteBuf")
}

fn public_type(name: &str) -> &str {
    match name {
        "std.octets.Bytes" => "std.bytes.Bytes",
        "std.octets.ByteBuf" => "std.bytes.ByteBuf",
        _ => name,
    }
}

fn lookup(query: &str, include_impls: bool) -> Result<Value> {
    match find(query, include_impls) {
        // The byte types are prelude names that std.bytes declares. A package
        // that does not import the module still has to find them.
        Err(e) if e.code == "unresolved" && byte_type(query.split('.').next().unwrap()) => {
            find(&format!("std.bytes.{query}"), include_impls).map(|mut found| {
                found["query"] = json!(query);
                found
            })
        }
        found => found,
    }
}

fn find(query: &str, include_impls: bool) -> Result<Value> {
    let scope = snapshot(query.strip_prefix('<').unwrap_or(query))?;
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
    let mut hidden_trait = false;
    for mut item in index.items {
        if item.module == "std.bytes" && item.kind == "type" && byte_type(&item.name) {
            continue;
        }
        if item.module == "std.octets" && byte_type(item.name.split('.').next().unwrap()) {
            item.module = "std.bytes".into();
        }
        let builtin = item.module == "prelude" && item.span.is_none();
        let qualified = format!("{}.{}", item.module, item.name);
        let trait_method = item.impl_trait.as_ref().and_then(|interface| {
            let (owner, method) = item.name.rsplit_once('.')?;
            let target = item.impl_target.as_deref().unwrap_or(owner);
            Some(format!(
                "<{}.{target} as {interface}>.{method}",
                item.module
            ))
        });
        let specialized = item
            .receiver
            .as_ref()
            .is_some_and(|receiver| query == format!("prelude.{receiver}.{wanted}"));
        let forwarded = builtin && query == "Array.map" && item.name == "Iterator.map";
        let exported = index.reexports.iter().any(|(alias, origin)| {
            query.strip_prefix(alias).is_some_and(|rest| {
                qualified == format!("{}{rest}", public_type(origin))
                    && (rest.is_empty() || rest.starts_with('.'))
            })
        });
        if query != qualified
            && trait_method.as_deref() != Some(query)
            && query != item.name
            && query != wanted
            && !specialized
            && !forwarded
            && !exported
            && (scope.root.is_empty() || query != format!("{}.{qualified}", scope.root))
        {
            continue;
        }
        // Discard provider helpers before either counting candidates or
        // recording a visibility conflict with a package declaration.
        let Some(loc) = scope.item_location(&mut item)? else {
            hidden |= query == qualified;
            continue;
        };
        let package_visible = item.visibility == "package"
            && scope.packages.contains_key(&item.module)
            && item.span.is_some_and(|at| {
                scope
                    .source(at)
                    .is_ok_and(|input| !input.key.contains('\0'))
            });
        if (!builtin && scope.package(&item.module).is_none())
            || (item.visibility != "public" && !package_visible)
        {
            if item.module.starts_with("std.") && query == wanted {
                continue;
            }
            if item.impl_trait.is_some() {
                hidden_trait = true;
            } else {
                hidden = true;
            }
            continue;
        }
        if forwarded {
            item.documentation = concat!(
                "Array.map is a lookup shortcut. Use xs.iter().map(f) to obtain an Iterator, ",
                "or xs.iter().map(f).collect() for an Array."
            )
            .into();
        }
        matches.push((trait_method.unwrap_or(qualified), item, loc));
    }
    // A short Cat.name can refer to either method. On retry, main.Cat.name
    // selects the inherent method and <main.Cat as Named>.name selects the
    // trait method, regardless of declaration order or trait visibility.
    if matches
        .iter()
        .any(|(name, item, _)| name == query && item.kind == "method" && item.impl_trait.is_none())
    {
        matches.retain(|(_, item, _)| item.impl_trait.is_none());
    } else {
        hidden |= hidden_trait;
    }
    // A declaration shadows a built-in type or function of the same name.
    let builtin = |name: &str, item: &LookupItem| {
        item.span.is_none() || name.strip_prefix("std.bytes.").is_some_and(byte_type)
    };
    if query == wanted && matches.iter().any(|(name, item, _)| !builtin(name, item)) {
        matches.retain(|(name, item, _)| !builtin(name, item));
    }
    if matches.is_empty() {
        return Err(if hidden {
            private(query)
        } else {
            unresolved(query)
        });
    }
    if matches.len() != 1 || hidden {
        let mut candidates: Vec<_> = matches
            .into_iter()
            .map(|(name, item, _)| match item.receiver {
                Some(receiver) => format!("prelude.{receiver}.{wanted}"),
                None => name,
            })
            .collect();
        candidates.sort();
        return Err(Error {
            code: "ambiguous".into(),
            message: if hidden {
                format!("'{query}' also matches an inaccessible declaration. Qualify the name")
            } else {
                format!("'{query}' is ambiguous. Qualify the name")
            },
            candidates,
        });
    }
    let (qualified, item, loc) = matches.pop().unwrap();
    if include_impls && item.return_type.is_some() {
        return Err(Error::new(
            "invalidTarget",
            "--impls requires a type or trait",
        ));
    }
    let mut symbol = serde_json::to_value(&item).unwrap();
    for key in ["span", "aliasTarget", "implTrait", "implTarget"] {
        symbol.as_object_mut().unwrap().remove(key);
    }
    symbol["qualifiedName"] = json!(qualified);
    symbol["package"] = if item.span.is_none() {
        json!("prelude")
    } else {
        json!(scope.package(&item.module))
    };
    symbol["location"] = loc;
    let mut impls = Vec::new();
    if include_impls {
        let key = match &item.alias_target {
            Some(target) => public_type(target),
            None if item.span.is_none() => &item.name,
            None => &qualified,
        };
        for mut imp in index.impls {
            if imp.module == "std.octets" && public_type(&imp.target) != imp.target {
                imp.module = "std.bytes".into();
            }
            let target = if item.kind == "trait" {
                &imp.interface
            } else {
                &imp.target
            };
            if public_type(target) != key || scope.package(&imp.module).is_none() {
                continue;
            }
            let Some(location) = scope.impl_location(&imp)? else {
                continue;
            };
            let mut value = serde_json::to_value(&imp).unwrap();
            value["trait"] = json!(scope.display_name(public_type(&imp.interface)));
            value["target"] = json!(scope.display_name(public_type(&imp.target)));
            value.as_object_mut().unwrap().remove("span");
            value["package"] = json!(scope.package(&imp.module));
            value["location"] = location;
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
