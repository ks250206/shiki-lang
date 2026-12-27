//! Attribute assistance also runs on incomplete syntax. Use the graph's
//! original module keys and import aliases, not a workspace-wide name search.
use super::*;
use shiki_compiler::stage2_query::AnalysisModuleInput;
use shiki_syntax::Token;

const ATTRIBUTES: &[&str] = &[
    "derive",
    "attr",
    "no_alloc",
    "bench",
    "budget",
    "test",
    "before_each",
    "after_each",
    "describe",
    "command",
    "bits",
    "serde",
    "json",
    "csv",
    "arg",
    "packet",
    "bitfield",
    "ghost",
    "lemma",
    "generator",
];
const BUILTINS: &[(&str, &str)] = &[
    ("Eq", "structural equality"),
    ("Hash", "structural hashing"),
    ("Ord", "lexicographic ordering"),
    ("Display", "text representation"),
    ("Default", "default construction"),
];

struct Template {
    file: usize,
    span: Span,
    header: String,
    keys: BTreeMap<String, String>,
}

fn templates(modules: &[AnalysisModuleInput]) -> BTreeMap<String, Template> {
    let mut visible = BTreeMap::new();
    let imports = crate::imports::parse_imports(&modules[0].source).unwrap_or_default();
    for (file, module) in modules.iter().enumerate() {
        let source = &module.source;
        if !source.contains("derive") {
            continue;
        }
        let tokens = structure::tokens(source);
        for (i, decl) in tokens.windows(3).enumerate() {
            if decl[0].text(source) != "derive"
                || decl[2].text(source) != "for"
                || decl[1].kind != Kind::Ident
            {
                continue;
            }
            let name = decl[1].text(source);
            let label = if file == 0 {
                name.to_owned()
            } else {
                if i == 0 || tokens[i - 1].text(source) != "pub" {
                    continue;
                }
                let Some(import) = imports.iter().find(|import| {
                    scoped_imports::resolve(modules, 0, &import.path) == Some(file)
                        && (import.names.is_empty() || import.names.iter().any(|n| n.text == name))
                }) else {
                    continue;
                };
                if import.names.is_empty() {
                    format!("{}.{name}", import.alias.text)
                } else {
                    name.to_owned()
                }
            };
            let header = &tokens[i..];
            let end = header
                .iter()
                .position(|t| t.text(source) == "{")
                .unwrap_or(header.len());
            let header = &header[..end];
            let keys = header
                .windows(4)
                .filter(|w| {
                    matches!(w[0].text(source), "field" | "variant") && w[2].text(source) == ":"
                })
                .map(|w| {
                    (
                        w[1].text(source).to_owned(),
                        format!("{}: {}", w[0].text(source), w[3].text(source)),
                    )
                })
                .collect();
            visible.insert(
                label,
                Template {
                    file,
                    span: decl[1].span,
                    header: source[decl[0].span.start..header.last().unwrap().span.end].to_owned(),
                    keys,
                },
            );
        }
    }
    visible
}

fn items<'a>(options: impl Iterator<Item = (&'a str, &'a str)>, prefix: &str) -> Value {
    Value::Array(
        options
            .filter(|(label, _)| label.starts_with(prefix))
            .map(|(label, detail)| json!({"label":label,"kind":14,"detail":detail}))
            .collect(),
    )
}

fn dotted(tokens: &[Token], text: &str) -> String {
    tokens.iter().map(|t| t.text(text)).collect()
}

pub(super) fn triggered(state: &Server, params: &Value) -> Option<Value> {
    let path = file(params)?;
    let text = &state.docs.get(&path)?.text;
    let at = offset(text, &params["position"])?;
    assist(text, at, "textDocument/completion", || {
        Some(state.snapshot(&path, 0).ok()?.modules)
    })
}

pub(super) fn request(modules: &[AnalysisModuleInput], at: usize, method: &str) -> Option<Value> {
    assist(&modules.first()?.source, at, method, || Some(modules))
}

// Resolve imports lazily. An earlier attribute in the same file must not
// turn ordinary call punctuation into a synchronous graph load.
fn assist<M: AsRef<[AnalysisModuleInput]>>(
    text: &str,
    at: usize,
    method: &str,
    load: impl FnOnce() -> Option<M>,
) -> Option<Value> {
    if !matches!(
        method,
        "textDocument/completion" | "textDocument/definition" | "textDocument/hover"
    ) || !text[..at].contains('@')
    {
        return None;
    }
    let tokens = structure::tokens(text);
    let before = tokens.partition_point(|t| t.span.start < at);
    let start = tokens[..before].iter().rposition(|t| t.text(text) == "@")?;
    // In a pattern such as `whole @ Some(x)`, @ binds a name.
    if let Some(previous) = tokens[..start].last()
        && previous.kind == Kind::Ident
        && !text[previous.span.end..tokens[start].span.start].contains(['\r', '\n'])
    {
        return None;
    }
    let attr = &tokens[start..];
    let prefix = &attr[..before - start];
    let completion = method == "textDocument/completion";
    if completion
        && (prefix.len() == 1
            || (prefix.len() == 2 && prefix[1].kind == Kind::Ident && at <= prefix[1].span.end))
    {
        return Some(items(
            ATTRIBUTES.iter().map(|&s| (s, "Shiki attribute")),
            &text[attr[0].span.end..at],
        ));
    }
    if prefix.len() < 3
        || prefix[2].text(text) != "("
        || !matches!(prefix[1].text(text), "derive" | "attr")
    {
        return None;
    }
    let args = &prefix[3..];
    if args
        .iter()
        .any(|t| matches!(t.text(text), ")" | "{" | "}" | "@"))
    {
        return None;
    }
    let field = prefix[1].text(text) == "attr";
    let modules = load()?;
    let modules = modules.as_ref();
    let visible = templates(modules);
    let first = args.iter().position(|t| t.text(text) == ",");
    let current = args
        .iter()
        .rposition(|t| t.text(text) == ",")
        .map_or(0, |i| i + 1);
    if completion {
        let part = &args[current..];
        if part.iter().any(|t| t.text(text) == "=") {
            return None;
        }
        if field && let Some(comma) = first {
            let template = visible.get(&dotted(&args[..comma], text))?;
            return Some(items(
                template
                    .keys
                    .iter()
                    .map(|(key, ty)| (key.as_str(), ty.as_str())),
                &dotted(part, text),
            ));
        }
        let typed = dotted(part, text);
        let (qualifier, partial) = typed
            .rsplit_once('.')
            .map_or(("", typed.as_str()), |(a, b)| (a, b));
        let builtin = BUILTINS
            .iter()
            .copied()
            .filter(|_| !field && qualifier.is_empty());
        let user = visible.iter().filter_map(|(name, t)| {
            if field && t.keys.is_empty() {
                return None;
            }
            let label = if qualifier.is_empty() {
                name.as_str()
            } else {
                name.strip_prefix(qualifier)?.strip_prefix('.')?
            };
            Some((label, t.header.as_str()))
        });
        return Some(items(builtin.chain(user), partial));
    }
    let member = if field { 0 } else { current };
    let name = &attr[3 + member..];
    let len = name
        .iter()
        .take_while(|t| t.kind == Kind::Ident || t.text(text) == ".")
        .count();
    let last = name.get(len.checked_sub(1)?)?;
    let selected = if field && current > 0 {
        let key = attr.get(3 + current)?;
        if key.kind != Kind::Ident || at < key.span.start {
            return None;
        }
        key
    } else {
        last
    };
    if !(name[0].span.start..=selected.span.end).contains(&at) {
        return None;
    }
    let label = dotted(&name[..len], text);
    let template = visible.get(&label);
    if method == "textDocument/definition" {
        let target = template?;
        let module = &modules[target.file];
        return Some(json!({"uri":module.path,"range":range(&module.source,target.span)}));
    }
    let info = if let Some(target) = template {
        format!(
            "{}\nexternal-derive · {}",
            target.header, modules[target.file].path
        )
    } else {
        let (_, desc) = BUILTINS.iter().find(|(s, _)| *s == label)?;
        format!("@derive({label}) · builtin-derive · {desc}")
    };
    Some(json!({"contents":{"kind":"plaintext","value":info},"range":range(text,selected.span)}))
}

pub(super) fn builtin(name: &str) -> bool {
    BUILTINS.iter().any(|(s, _)| *s == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_call_triggers_skip_import_resolution() {
        for suffix in ["f(", "f(a,", "whole @ So", "n @"] {
            let text = format!("@derive(Eq)\nstruct A {{}}\nfn main() {{ {suffix}");
            let result = assist(
                &text,
                text.len(),
                "textDocument/completion",
                || -> Option<Vec<AnalysisModuleInput>> {
                    panic!("unexpected graph load for {suffix}")
                },
            );
            assert!(result.is_none());
        }
    }

    #[test]
    fn incomplete_attributes_only_offer_visible_templates() {
        let module = |key: &str, text: &str| AnalysisModuleInput {
            key: key.into(),
            path: key.into(),
            source: text.into(),
        };
        let labels = module(
            "labels",
            "pub derive Label for T {}\nderive Private for T {}\npub derive Unselected for T {}",
        );
        for (suffix, wanted) in [
            ("@before", "before_each"),
            ("@after", "after_each"),
            ("@des", "describe"),
            ("@com", "command"),
            ("@bit", "bits"),
            ("@derive(", "Label"),
            ("@derive(Eq, Lo", "Local"),
            ("@attr(Local, re", "rename"),
        ] {
            let text = format!(
                "import labels.{{Label}}\nderive Local for T attributes(field rename: String = \"\") {{}}\n// derive Fake for T {{}}\n{suffix}"
            );
            let answer = request(
                &[module("@", &text), labels.clone()],
                text.len(),
                "textDocument/completion",
            )
            .unwrap();
            let names: Vec<_> = answer
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["label"].as_str().unwrap())
                .collect();
            assert!(names.contains(&wanted), "{names:?}");
            assert!(
                !names
                    .iter()
                    .any(|n| matches!(*n, "Private" | "Unselected" | "Fake"))
            );
        }
    }
}
