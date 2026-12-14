//! Developer commands share the loader and type checker with execution. Only
//! debug and bench run user code, with the default host policy.
use super::*;
use shiki_interpreter::Checked;
use shiki_syntax::{Program, format_source, parse_recovering};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
struct Options {
    file: Option<String>,
    json: bool,
    fix: bool,
    interactive: bool,
    stop: Option<usize>,
    steps: Option<usize>,
    iterations: Option<usize>,
    arrays: bool,
    seed: Option<u64>,
}
fn number(s: Option<String>, limit: usize) -> Option<usize> {
    s?.parse().ok().filter(|n| (1..=limit).contains(n))
}
fn options(cmd: &str, mut args: impl Iterator<Item = String>) -> Option<Options> {
    let mut o = Options::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" if !o.json && args.next()?.as_str() == "json" => o.json = true,
            "--suite"
                if cmd == "bench" && !o.arrays && o.file.is_none() && args.next()? == "arrays" =>
            {
                o.arrays = true
            }
            "--format=json" if !o.json => o.json = true,
            "--fix" if cmd == "lint" && !o.fix => o.fix = true,
            "--iterations" if matches!(cmd, "bench" | "fuzz") && o.iterations.is_none() => {
                o.iterations = Some(number(args.next(), 10000)?)
            }
            "--seed" if cmd == "fuzz" && o.seed.is_none() => {
                o.seed = Some(args.next()?.parse().ok()?)
            }
            "--steps" if cmd == "debug" && o.steps.is_none() => {
                o.steps = Some(number(args.next(), 100_000)?)
            }
            "--break" if cmd == "debug" && o.stop.is_none() => {
                o.stop = Some(number(args.next(), usize::MAX)?)
            }
            "--interactive" if cmd == "debug" && !o.interactive => o.interactive = true,
            _ if !arg.starts_with('-') && !o.arrays && o.file.is_none() => o.file = Some(arg),
            _ => return None,
        }
    }
    (!o.interactive || !o.json).then_some(o)
}

pub fn command(mut args: impl Iterator<Item = String>) -> ExitCode {
    let cmd = args.next().unwrap();
    let Some(opts) = options(&cmd, args) else {
        return usage();
    };
    if opts.arrays {
        return bench_arrays(&opts);
    }
    if cmd == "explain" {
        let Some(code) = opts.file else {
            return usage();
        };
        let Some(advice) = explain(&code) else {
            // Codes are SHK- plus a category letter and three digits.
            let known: Vec<String> = ('A'..='Z')
                .flat_map(|c| (1..=99).map(move |n| format!("SHK-{c}{n:03}")))
                .filter(|c| explain(c).is_some())
                .collect();
            let hint = shiki_syntax::suggest::did_you_mean(&code, known.iter().map(String::as_str));
            eprintln!("unknown diagnostic code {code}{hint}");
            return ExitCode::FAILURE;
        };
        if opts.json {
            println!("{}", json!({"code":code,"advice":advice}));
        } else {
            println!("{code}  {advice}");
        }
        return ExitCode::SUCCESS;
    }
    // lint and doc cover every module: all files of a plain directory, or
    // the entry and the other modules under a package's src/.
    let projects = match opts.file.as_deref() {
        Some(path) if !Path::new(path).is_dir() => vec![Project::file(path)],
        path if matches!(cmd.as_str(), "lint" | "doc") => match modules(path) {
            Ok(projects) => projects,
            Err(e) => return package_error(e, opts.json),
        },
        path => match package::open(path.map(Path::new)) {
            Ok(project) => vec![project],
            Err(e) => return package_error(e, opts.json),
        },
    };
    let several = projects.len() > 1;
    let mut docs = Docs::default();
    let mut status = ExitCode::SUCCESS;
    for project in &projects {
        let mut sources = vec![(project.entry.display().to_string(), String::new())];
        let result = load(project, &mut sources).and_then(|program| {
            let checked = shiki_interpreter::check(&program)?;
            let src = &sources[0].1;
            match cmd.as_str() {
                "lint" => lint(project, src, &program, &checked, &opts),
                "doc" => {
                    let module = several.then(|| module_name(project));
                    docs.add(src, &program, &checked, module);
                    Ok(true)
                }
                "fuzz" => fuzz(src, &opts),
                "bench" => bench(&checked, &opts),
                "debug" => debug(&sources, &checked, &opts),
                _ => unreachable!(),
            }
        });
        match result {
            Ok(true) => {}
            Ok(false) => status = ExitCode::FAILURE,
            Err(mut e) => {
                e.message = project.user_names(&e.message);
                let (path, src) = &sources[e.span.file];
                status = report(path, src, e, opts.json);
            }
        }
    }
    if cmd == "doc" && status == ExitCode::SUCCESS {
        docs.print(opts.json);
    }
    status
}

/// The projects of `lint` and `doc` for a directory argument.
fn modules(path: Option<&str>) -> Result<Vec<Project>, package::Error> {
    if let Some(dir) = path.map(Path::new)
        && !dir.join("shiki.toml").is_file()
    {
        let files = shiki_files(dir);
        if files.is_empty() {
            return Err(package::Error {
                file: dir.to_owned(),
                message: "directory has no shiki.toml and no .shiki files".into(),
            });
        }
        return Ok(files
            .iter()
            .map(|f| Project::file(&f.display().to_string()))
            .collect());
    }
    let project = package::open(path.map(Path::new))?;
    let src = project.packages[0].src.clone();
    let entry = project.entry.clone();
    let mut projects = vec![project];
    for file in shiki_files(&src).into_iter().filter(|f| *f != entry) {
        let mut module = package::open(path.map(Path::new))?;
        module.entry = file;
        projects.push(module);
    }
    Ok(projects)
}

/// The module path of a project's entry relative to its source directory.
fn module_name(project: &Project) -> String {
    let src = &project.packages[0].src;
    let relative = project.entry.strip_prefix(src).unwrap_or(&project.entry);
    relative
        .with_extension("")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(".")
}

fn explain(code: &str) -> Option<&'static str> {
    Some(match code {
        "SHK-L001" | "SHK-L002" => "Check literal ranges, delimiters and escape sequences.",
        "SHK-F001" => "The formatter could not preserve the token stream. Check the syntax.",
        "SHK-P001" => "Check delimiters, separators and the syntax of the enclosing declaration.",
        "SHK-C001" => {
            "Use closed, pure expressions: literals, operators, immutable local bindings and, in a const initializer, other consts."
        }
        "SHK-C002" => {
            "Reduce the size or nesting of compile-time expressions and macro expansions."
        }
        "SHK-C003" => "Check compile-time division, shift counts and Int overflow.",
        "SHK-C004" => "Break the cycle between const initializers with a literal value.",
        "SHK-N001" => "Check the declaration, spelling, qualification and imports for the name.",
        "SHK-N002" => "Rename the duplicate declaration or binding.",
        "SHK-N004" => "Check the public visibility of the referenced item.",
        "SHK-N005" => "Check the notebook for cycles and unsupported declarations.",
        "SHK-I001" => "Check that the source path exists and contains UTF-8 text.",
        "SHK-I002" | "SHK-I003" => "Check module paths and cycles in the import graph.",
        "SHK-I004" => "Check the project manifest, dependency paths and lock file.",
        "SHK-I005" => "Check policy fields, paths and permitted operations.",
        "SHK-T001" => "Compare the expected and inferred type. A trailing semicolon produces Unit.",
        "SHK-T002" => "Check argument counts and required fields.",
        "SHK-T003" => "Add an explicit type annotation where inference is ambiguous.",
        "SHK-T004" => "Use a mutable binding for reassignment.",
        "SHK-T005" => "Check early exits and the enclosing return type.",
        "SHK-T006" => "Closures capture `let mut` variables by value; return new values instead.",
        "SHK-T007" => "Check trait bounds and implementation signatures.",
        "SHK-T008" => "Check whether the type is a valid map key.",
        "SHK-T009" | "SHK-T010" => "Check tensor shape, precision and physical dimensions.",
        "SHK-T011" => "Check the field types accepted by this codec.",
        "SHK-T012" => "Use the checked constructor to enforce the record invariant.",
        "SHK-T013" => "An affine value can only be moved once.",
        "SHK-T014" => {
            "A @no_alloc function or one of its callees may allocate. Read the noted operation or call chain."
        }
        "SHK-T015" => {
            "Values never change in place: keep the result (`xs = xs.push(x)`), or discard it explicitly with `let _ = ...`."
        }
        "SHK-M001" | "SHK-M002" => {
            "Check pattern coverage and unreachable alternatives; use let-else for a refutable let."
        }
        "SHK-M003" => "Simplify the match: pattern coverage analysis exceeded its limit.",
        "SHK-M005" => {
            "Check the state machine: state names, transition targets and temporal properties."
        }
        "SHK-N003" => "Start enum variant names with an uppercase letter.",
        "SHK-R006" => {
            "An input or output operation failed (console, files, sockets, processes). Check the message, paths and permissions."
        }
        "SHK-M004" => "Bind the same names in every alternative of an or-pattern.",
        "SHK-K001" => "Check the proof goal and the types of its dependent indices.",
        "SHK-K002" => "Check the complete source revision and regenerate the certificate.",
        "SHK-H001" | "SHK-H002" => "Inspect unresolved holes and the patch revision.",
        "SHK-E001" => "Check the effects declared by the caller and callee.",
        "SHK-E002" => "Check the async context of the awaited expression.",
        "SHK-R001" => "Check integer overflow, narrowing conversions and shift counts.",
        "SHK-R002" => "Exclude zero before integer division or remainder.",
        "SHK-R003" | "SHK-R004" => {
            "Check assertions, contracts, loop invariants and decreasing measures."
        }
        "SHK-R005" => "Bound recursion and nesting depth.",
        "SHK-R007" | "SHK-R008" => "Check indices and container sizes.",
        "SHK-R009" | "SHK-R010" | "SHK-R011" => {
            "Check task cancellation, worker availability and async errors."
        }
        "SHK-R012" => {
            "The program called panic, todo or unreachable. Check the message and the code path that reached it."
        }
        "SHK-B001" => "Check supported features for the selected target.",
        "SHK-B002" => "Check the required compiler, runtime and linker.",
        "SHK-B004" => {
            "The noted construct keeps native code on the full runtime. Scalars, flat arrays, tuples, ranges and simple formats stay on the direct path."
        }
        "SHK-B005" => {
            "The noted update copies a collection or struct because another binding, closure, loop iteration or caller still uses the old value. Values are never changed through an alias; drop the other use to update in place."
        }
        "SHK-B003" => "Check the compatibility baseline and reported differences.",
        "SHK-W001" => "Remove unused parameters or prefix intentionally unused names with _.",
        "SHK-W002" => "Run shiki fmt or shiki lint --fix and review the formatting.",
        "SHK-W003" => "Remove the unused local binding or prefix its name with _.",
        "SHK-W004" => "Remove mut from a binding that is never reassigned.",
        "SHK-W005" => "Remove the unused import.",
        "SHK-D001" => "The debugger stopped. Increase --steps to inspect a longer trace.",
        "SHK-D002" => "Choose a --break line within the entry file.",
        _ => return None,
    })
}

// Synthetic newtype functions point at the type name, not a source body,
// and generated layout code (ADR 0108) has no source text at all.
fn source_functions(p: &Program) -> impl Iterator<Item = (Option<Span>, &shiki_syntax::Function)> {
    p.functions
        .iter()
        .filter(|f| !f.name.text.contains("@default$"))
        .map(|f| (None, f))
        .chain(
            p.impls
                .iter()
                .filter(|i| !i.derived)
                .flat_map(|i| i.methods.iter().map(|f| (Some(i.target.span), f))),
        )
        .filter(|(_, f)| {
            f.name.span.file == 0
                && !f.name.span.is_synthetic()
                && f.name.span.start < f.name.span.end
                && f.body.span.start >= f.name.span.end
        })
}

fn warning(src: &str, span: Span, code: &str, message: String) -> serde_json::Value {
    let (line, column) = line_column(src, span.start);
    json!({"code":code,"severity":"warning","line":line,"column":column,"message":message})
}

/// `// shiki-allow CODE reason` on the line before `span`.
fn allowed<'s>(src: &'s str, span: Span, code: &str) -> Option<&'s str> {
    src[..span.start]
        .lines()
        .rev()
        .nth(1)
        .unwrap_or("")
        .trim()
        .strip_prefix("// shiki-allow ")
        .and_then(|rest| rest.strip_prefix(code))
        .and_then(|rest| rest.strip_prefix(' '))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Imports of the entry file whose alias is never used after the imports.
fn unused_imports(src: &str) -> Vec<(Span, String)> {
    // Linking resolves the imports away, so read them from the source.
    let Ok(parsed) = shiki_syntax::parse(src) else {
        return vec![];
    };
    let imports: Vec<_> = parsed.imports.iter().collect();
    let Some(after) = imports.iter().map(|i| i.alias.span.end).max() else {
        return vec![];
    };
    let Ok(tokens) = shiki_syntax::lex(src) else {
        return vec![];
    };
    imports
        .iter()
        .filter(|i| {
            !tokens.iter().any(|t| {
                t.span.start >= after && t.identifier(src).as_deref() == Some(&i.alias.text)
            })
        })
        .map(|i| (i.alias.span, format!("unused import {}", i.path)))
        .collect()
}

/// Local `let` bindings that are never read, and `let mut` bindings that
/// are never assigned.
fn unused_locals(p: &Program, checked: &Checked<'_>) -> Vec<(Span, String, &'static str)> {
    let mut lets = vec![];
    let mut assigned = vec![];
    for (_, f) in source_functions(p) {
        f.body.any(&mut |e| {
            if let shiki_syntax::ExprKind::Block(stmts, _) = &e.kind {
                for stmt in stmts {
                    match stmt {
                        shiki_syntax::Statement::Let { mutable, name, .. } => {
                            lets.push((*mutable, name.clone()))
                        }
                        shiki_syntax::Statement::Assign(name, ..) => assigned.push(name.span),
                        _ => {}
                    }
                }
            }
            false
        });
    }
    let mut out = vec![];
    for (mutable, name) in lets {
        if name.text.starts_with('_') || name.span.file != 0 || name.span.is_synthetic() {
            continue;
        }
        let uses = checked.references(name.span);
        if uses.is_empty() {
            out.push((
                name.span,
                format!("unused variable {}", name.text),
                "SHK-W003",
            ));
        } else if mutable && !uses.iter().any(|u| assigned.contains(u)) {
            out.push((
                name.span,
                format!("variable {} is never reassigned; remove mut", name.text),
                "SHK-W004",
            ));
        }
    }
    out
}

fn lint(
    project: &Project,
    src: &str,
    p: &Program,
    checked: &Checked<'_>,
    o: &Options,
) -> Fallible<bool> {
    let path = &project.entry;
    let mut warnings = vec![];
    let mut suppressed = vec![];
    let mut found = vec![];
    for (_, f) in source_functions(p) {
        for (name, _) in &f.params {
            if name.text.starts_with('_') || !checked.references(name.span).is_empty() {
                continue;
            }
            // The reason sits on the line before the declaration.
            found.push((
                f.name.span,
                name.span,
                "SHK-W001",
                format!("unused parameter {}", name.text),
            ));
        }
    }
    for (span, message) in unused_imports(src) {
        found.push((span, span, "SHK-W005", message));
    }
    for (span, message, code) in unused_locals(p, checked) {
        found.push((span, span, code, message));
    }
    found.sort_by_key(|(_, span, ..)| span.start);
    for (anchor, span, code, message) in found {
        let mut record = warning(src, span, code, message);
        if let Some(why) = allowed(src, anchor, code) {
            record["reason"] = json!(why);
            suppressed.push(record)
        } else {
            warnings.push(record)
        }
    }
    let formatted = format_source(src)?;
    let fixed = o.fix && formatted != src;
    if fixed {
        // Check the complete replacement with the same package graph before writing.
        let mut again = vec![(path.display().to_string(), String::new())];
        let fresh = super::load_source(project, &mut again, formatted)?;
        let rechecked = shiki_interpreter::check(&fresh)?;
        if path.is_symlink() || fs::read_to_string(path).as_deref().ok() != Some(src) {
            return Err(Diagnostic::new(
                "SHK-I001",
                Span::default(),
                "refusing to edit a symlink or changed file",
            ));
        }
        fs::write(path, &again[0].1)
            .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), e.to_string()))?;
        // Recompute line numbers after formatting.
        let opts = Options {
            json: o.json,
            ..Default::default()
        };
        return lint(project, &again[0].1, &fresh, &rechecked, &opts);
    } else if formatted != src {
        warnings.push(json!({"code":"SHK-W002","severity":"warning","line":1,"column":1,"message":"formatting differs"}));
    }
    if o.json {
        println!(
            "{}",
            json!({"path":path,"diagnostics":warnings,"suppressed":suppressed})
        );
    } else {
        // The same shape as check: `file:line:column: warning[CODE]: message`.
        for w in &warnings {
            eprintln!(
                "{}:{}:{}: warning[{}]: {}",
                path.display(),
                w["line"],
                w["column"],
                w["code"].as_str().unwrap(),
                w["message"].as_str().unwrap()
            );
        }
    }
    Ok(warnings.is_empty())
}

/// The text of a declaration that starts on the line of `name`: up to the
/// end of the line, or the brace that closes the first block on it.
fn declaration(src: &str, name: Span) -> &str {
    let start = src[..name.start].rfind('\n').map_or(0, |i| i + 1);
    let mut depth = 0usize;
    let mut end = src.len();
    for (i, c) in src[name.end..].char_indices() {
        match c {
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && c == '}' {
                    end = name.end + i + 1;
                    break;
                }
            }
            '\n' if depth == 0 => {
                end = name.end + i;
                break;
            }
            _ => {}
        }
    }
    src[start..end].trim()
}

/// The `///` comment lines directly above the line of `span`, skipping
/// attribute lines.
fn doc_comment(src: &str, span: Span) -> String {
    let mut comments = src[..span.start]
        .lines()
        .rev()
        .skip(1)
        .map(str::trim)
        .skip_while(|s| s.starts_with('@'))
        .map_while(|s| s.strip_prefix("///").map(str::trim))
        .collect::<Vec<_>>();
    comments.reverse();
    comments.join("\n")
}

/// The public API of every documented module, printed once at the end.
#[derive(Default)]
struct Docs {
    markdown: Vec<String>,
    functions: Vec<serde_json::Value>,
    types: Vec<serde_json::Value>,
    constants: Vec<serde_json::Value>,
    theorems: Vec<serde_json::Value>,
}

impl Docs {
    fn add(&mut self, src: &str, p: &Program, checked: &Checked<'_>, module: Option<String>) {
        if let Some(module) = &module {
            self.markdown.push(format!("# Module `{module}`\n"));
        }
        let qualify = |name: &str| match &module {
            Some(m) => format!("{m}.{name}"),
            None => name.to_owned(),
        };
        let local = |n: &shiki_syntax::Name| n.span.file == 0 && !n.span.is_synthetic();
        let public_type = |name: &str| {
            p.structs
                .iter()
                .map(|s| &s.name)
                .chain(p.enums.iter().map(|e| &e.name))
                .any(|n| local(n) && n.public && src[n.span.start..n.span.end] == *name)
        };
        let mut kinds: Vec<(&str, &shiki_syntax::Name)> = vec![];
        kinds.extend(p.structs.iter().map(|s| ("struct", &s.name)));
        kinds.extend(p.enums.iter().map(|e| ("enum", &e.name)));
        kinds.extend(p.traits.iter().map(|t| ("trait", &t.name)));
        kinds.extend(p.aliases.iter().map(|a| ("type", &a.name)));
        kinds.sort_by_key(|(_, n)| n.span.start);
        for (kind, name) in kinds {
            if !local(name) || !name.public || name.span.start >= name.span.end {
                continue;
            }
            let text = &src[name.span.start..name.span.end];
            let signature = declaration(src, name.span);
            let comments = doc_comment(src, name.span);
            self.markdown
                .push(section(&qualify(text), &comments, signature));
            self.types.push(
                json!({"name":qualify(text),"kind":kind,"signature":signature,
                "documentation":comments}),
            );
        }
        for c in p.consts.iter().filter(|c| local(&c.name) && c.name.public) {
            let text = &src[c.name.span.start..c.name.span.end];
            let signature = declaration(src, c.name.span);
            let comments = doc_comment(src, c.name.span);
            self.markdown
                .push(section(&qualify(text), &comments, signature));
            self.constants
                .push(json!({"name":qualify(text),"signature":signature,
                "documentation":comments}));
        }
        for (owner, f) in source_functions(p).filter(|(_, f)| !f.test) {
            // A method is API when it is pub or implements a trait for a
            // public type.
            let public = match owner {
                None => f.name.public,
                Some(target) => {
                    public_type(&src[target.start..target.end])
                        && (f.name.public
                            || p.impls.iter().any(|i| {
                                i.interface.is_some()
                                    && i.methods.iter().any(|m| m.name.span == f.name.span)
                            }))
                }
            };
            if !public {
                continue;
            }
            let body = &src[f.name.span.start..f.body.span.start];
            let signature = format!(
                "{}{}{}{}fn {}",
                if f.no_alloc { "@no_alloc " } else { "" },
                if f.name.public { "pub " } else { "" },
                if f.lemma {
                    "lemma "
                } else if f.ghost {
                    "ghost "
                } else {
                    ""
                },
                if f.asynchronous { "async " } else { "" },
                body.trim_end()
            );
            let name = &src[f.name.span.start..f.name.span.end];
            let name = qualify(&match owner {
                Some(target) => format!("{}.{name}", &src[target.start..target.end]),
                None => name.to_owned(),
            });
            let expr = |e: &shiki_syntax::Expr| src[e.span.start..e.span.end].to_string();
            let ty = checked.type_at(f.name.span).map(ToString::to_string);
            let comments = doc_comment(src, f.name.span);
            self.markdown.push(format!(
                "{}Status  `typed`\n",
                section(&name, &comments, &signature)
            ));
            self.functions.push(json!({"name":name,"signature":signature,"type":ty,"effects":f.effects.labels, "effectRow": f.effects.tail,"documentation":comments,
                 "requires":f.requires.iter().map(expr).collect::<Vec<_>>(),"ensures":f.ensures.iter().map(expr).collect::<Vec<_>>(),
                 "decreases":f.decreases.as_ref().map(expr),"status":"typed"}));
        }
        if let serde_json::Value::Array(proofs) = crate::logic::report(&checked.proofs) {
            self.theorems.extend(proofs);
        }
        for j in &checked.proofs {
            self.markdown.push(format!(
                "- `{}`  {}",
                j.name,
                if j.assumptions.is_empty() {
                    "kernel_checked"
                } else {
                    "assumed"
                }
            ));
        }
    }

    fn print(&self, as_json: bool) {
        if as_json {
            println!(
                "{}",
                json!({"schemaVersion":1,"functions":self.functions,"types":self.types,
                    "constants":self.constants,"theorems":self.theorems})
            );
        } else {
            println!("# Shiki API\n");
            for part in &self.markdown {
                println!("{part}");
            }
        }
    }
}

fn section(name: &str, comments: &str, signature: &str) -> String {
    format!(
        "## `{name}`\n\n{comments}\n\n{}\n\n",
        signature
            .lines()
            .map(|line| format!("    {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

fn measure(
    checked: &Checked<'_>,
    count: usize,
    warmup: &mut dyn io::Write,
) -> Fallible<serde_json::Value> {
    let mut samples = Vec::with_capacity(count);
    checked.run(warmup)?;
    for _ in 0..count {
        let start = Instant::now();
        checked.run(&mut io::sink())?;
        samples.push(start.elapsed().as_nanos() as u64);
    }
    samples.sort_unstable();
    let median = samples[(count - 1) / 2].midpoint(samples[count / 2]);
    Ok(
        json!({"iterations":count,"warmup":1,"minNs":samples[0],"medianNs":median,"maxNs":samples[count-1]}),
    )
}

fn show_bench(name: &str, sample: &serde_json::Value) {
    println!(
        "{name}  {} iterations  median {} ns  min {} ns  max {} ns",
        sample["iterations"], sample["medianNs"], sample["minNs"], sample["maxNs"]
    );
}

fn bench(checked: &Checked<'_>, o: &Options) -> Fallible<bool> {
    let sample = measure(checked, o.iterations.unwrap_or(10), &mut io::sink())?;
    if o.json {
        println!("{sample}");
    } else {
        show_bench("main", &sample);
    }
    Ok(true)
}

// Keep the workload available in an installed CLI without requiring a
// particular checkout or granting the program file system access.
const ARRAYS: [(&str, &str); 5] = [
    (
        "poisson",
        include_str!("../../../benchmarks/arrays/poisson.shiki"),
    ),
    (
        "diffusion",
        include_str!("../../../benchmarks/arrays/diffusion.shiki"),
    ),
    (
        "matmul",
        include_str!("../../../benchmarks/arrays/matmul.shiki"),
    ),
    (
        "dijkstra",
        include_str!("../../../benchmarks/arrays/dijkstra.shiki"),
    ),
    ("md", include_str!("../../../benchmarks/arrays/md.shiki")),
];

fn bench_arrays(o: &Options) -> ExitCode {
    let mut cases = vec![];
    for (name, source) in ARRAYS {
        let mut output = vec![];
        let result = shiki_syntax::parse(source).and_then(|program| {
            let checked = shiki_interpreter::check(&program)?;
            measure(&checked, o.iterations.unwrap_or(1), &mut output)
        });
        let mut sample = match result {
            Ok(sample) => sample,
            Err(e) => return report(name, source, e, o.json),
        };
        if o.json {
            sample["name"] = name.into();
            sample["stdout"] = String::from_utf8_lossy(&output).into_owned().into();
            cases.push(sample);
        } else {
            show_bench(name, &sample);
        }
    }
    if o.json {
        println!(
            "{}",
            json!({"suite":"arrays","backend":"interpreter","cases":cases})
        );
    }
    ExitCode::SUCCESS
}

fn fuzz(src: &str, o: &Options) -> Fallible<bool> {
    let seed = o.seed.unwrap_or(42);
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        state >> 32
    };
    let boundaries = src
        .char_indices()
        .map(|(i, _)| i)
        .chain([src.len()])
        .collect::<Vec<_>>();
    let choices = [
        "", "\n", "あ", "🙂", "[", "=", "/", "}", "0", "\"", "\0", "_", "\r", "fn ",
    ];
    let iterations = o.iterations.unwrap_or(100);
    let mut rejected = 0;
    for case in 0..iterations {
        let mut input = src.to_owned();
        let i = next() as usize % boundaries.len();
        let at = boundaries[i];
        let end = if next() % 2 == 0 {
            boundaries.get(i + 1).copied().unwrap_or(at)
        } else {
            at
        };
        input.replace_range(at..end, choices[next() as usize % choices.len()]);
        let (tree, diagnostics) = parse_recovering(&input, 0);
        if tree.text(&input) != input
            || diagnostics
                .iter()
                .any(|d| input.get(d.span.start..d.span.end).is_none())
        {
            return Err(Diagnostic::new(
                "SHK-F001",
                Span::default(),
                format!("CST or span mismatch for seed {seed} case {case}"),
            ));
        }
        rejected += usize::from(!diagnostics.is_empty());
    }
    if o.json {
        println!(
            "{}",
            json!({"seed":seed,"iterations":iterations,"rejected":rejected,"accepted":iterations-rejected})
        );
    } else {
        println!("seed {seed}  {iterations} cases  {rejected} with diagnostics");
    }
    Ok(true)
}

fn debug(sources: &[(String, String)], checked: &Checked<'_>, o: &Options) -> Fallible<bool> {
    let index = sources
        .iter()
        .map(|(name, text)| (name.clone(), line_starts(text).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let limit = o.steps.unwrap_or(10000);
    let breakpoint = o.stop;
    let lines = index[0].1.len() - usize::from(sources[0].1.ends_with('\n'));
    if let Some(line) = breakpoint.filter(|&line| line > lines) {
        return Err(Diagnostic::new(
            "SHK-D002",
            Span::default(),
            format!(
                "line {line} is past the end of {} ({lines} lines)",
                sources[0].0
            ),
        ));
    }
    let interactive = o.interactive;
    let as_json = o.json;
    let state = Arc::new(Mutex::new((0usize, breakpoint.is_none(), false, 0usize)));
    let control = state.clone();
    let observer = Arc::new(
        move |span: Span, depth: usize, locals: BTreeMap<String, String>| {
            let mut guard = control.lock().unwrap();
            let (count, stepping, quit, last) = &mut *guard;
            if *count >= limit {
                return false;
            }
            *count += 1;
            // Generated layout code (ADR 0108) has no line to stop at.
            if span.is_synthetic() {
                return true;
            }
            let (file, starts) = &index[span.file];
            let line = starts.partition_point(|offset| *offset <= span.start);
            let stop = span.file == 0 && Some(line) == breakpoint && *last != line;
            *last = if span.file == 0 { line } else { 0 };
            if !*stepping && !stop {
                return true;
            }
            if as_json {
                println!(
                    "{}",
                    json!({"step":count,"file":file,"line":line,"startByte":span.start,"endByte":span.end,"depth":depth,"locals":locals})
                );
            } else {
                println!("#{count} {file}:{line}  depth {depth}  {locals:?}");
            }
            if interactive {
                loop {
                    eprintln!("[s]tep  [c]ontinue  [q]uit");
                    let mut answer = String::new();
                    if io::stdin().read_line(&mut answer).unwrap_or(0) == 0 {
                        *quit = true;
                        return false;
                    }
                    match answer.trim() {
                        "" | "s" | "step" => {
                            *stepping = true;
                            break;
                        }
                        "c" | "continue" => {
                            *stepping = false;
                            break;
                        }
                        "q" | "quit" => {
                            *quit = true;
                            return false;
                        }
                        _ => continue,
                    }
                }
            }
            true
        },
    );
    let result = checked.debug(&mut io::sink(), observer);
    if !state.lock().unwrap().2 {
        result?;
    }
    Ok(true)
}
