//! ADR 0364, section 7. The WASI adapter of a component library. It has the
//! functions of the command adapter that the library reaches, and nothing
//! else: no entry point, no exit and no interface that the world lacks.
use super::super::wasi_policy::Library;
use shiki_interpreter::wit_schema::{Direction, Item, Key, Limits, Schema};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
};
use wasmparser::{Parser, Payload};
use wit_component::{StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

const MODULE: &str = "wasi_snapshot_preview1";
/// The version in the sources of this directory.
const VERSION: &str = "@0.2.0";
/// Every interface that the adapter can import.
const INTERFACES: [&str; 10] = [
    "wasi:clocks/monotonic-clock",
    "wasi:clocks/wall-clock",
    "wasi:filesystem/preopens",
    "wasi:filesystem/types",
    "wasi:http/outgoing-handler",
    "wasi:http/types",
    "wasi:io/error",
    "wasi:io/poll",
    "wasi:io/streams",
    "wasi:random/random",
];

/// The `wasi:*` interfaces of a world, without their version, and the
/// versions of each.
pub type Interfaces = BTreeMap<String, BTreeSet<String>>;

pub fn supports(interface: &str) -> bool {
    let name = interface.split('@').next().unwrap_or(interface);
    INTERFACES.contains(&name)
}

/// The module and name of WASI functions.
type Functions<'a> = BTreeSet<(&'a str, &'a str)>;

/// A definition between the parentheses of the module. The sources are parts
/// of this compiler, so malformed text is a bug.
struct Form<'a> {
    text: &'a str,
    /// The name of a function or global.
    name: Option<&'a str>,
    export: Option<&'a str>,
    /// The module and field of an import.
    import: Option<(&'a str, &'a str)>,
    uses: Vec<&'a str>,
}

/// The tokens of WAT text with their positions. Comments are left out.
fn tokens(source: &str) -> Vec<(usize, &str)> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'(' | b')' => i += 1,
            b'"' => {
                i += 1;
                while bytes[i] != b'"' {
                    i += 1;
                }
                i += 1;
            }
            b if b.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            _ => {
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'(' | b')' | b';' | b'"')
                {
                    i += 1;
                }
            }
        }
        out.push((start, &source[start..i]));
    }
    out
}

/// `source` is a module, or a list of its definitions.
fn forms(source: &str) -> Vec<Form<'_>> {
    let mut tokens = tokens(source);
    if tokens[1].1 == "module" {
        tokens.drain(..2);
        tokens.pop();
    }
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    for i in 0..tokens.len() {
        match tokens[i].1 {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        if depth > 0 {
            continue;
        }
        let words = tokens[start..=i].iter().map(|t| t.1).collect::<Vec<_>>();
        let quoted = |i: usize| words[i].trim_matches('"');
        let after = |word: &str| words.windows(2).find(|w| w[0] == word).map(|w| w[1]);
        let import = (words[1] == "import").then(|| (quoted(2), quoted(3)));
        let export = after("export").map(|w| w.trim_matches('"'));
        let name = after("func")
            .or_else(|| after("global"))
            .filter(|n| n.starts_with('$') && words[1] != "export");
        let mut uses = Vec::new();
        for pair in words.windows(2) {
            if matches!(pair[0], "call" | "global.get" | "global.set")
                || (words[1] == "export" && pair[0] == "func")
            {
                uses.push(pair[1]);
            }
        }
        out.push(Form {
            text: &source[tokens[start].0..=tokens[i].0],
            name,
            export,
            import,
            uses,
        });
        start = i + 1;
    }
    out
}

/// The Preview 1 functions that the library calls.
fn required(core: &[u8]) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for part in Parser::new(0).parse_all(core) {
        if let Payload::ImportSection(section) = part.map_err(|e| e.to_string())? {
            for item in section.into_imports() {
                let item = item.map_err(|e| e.to_string())?;
                if item.module.starts_with("wasi:") {
                    return Err(format!(
                        "the library imports {} without the WASI adapter",
                        item.module
                    ));
                }
                if item.module == MODULE {
                    names.push(item.name.to_owned());
                }
            }
        }
    }
    Ok(names)
}

/// Replace the version of every `wasi:*` package that the world has.
fn versioned(text: &str, versions: &BTreeMap<&str, &str>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("wasi:") {
        let (before, name) = rest.split_at(at);
        out.push_str(before);
        let end = name
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '-')))
            .unwrap_or(name.len());
        let (name, after) = name.split_at(end);
        out.push_str(name);
        let package = name["wasi:".len()..].split('/').next().unwrap_or("");
        rest = match (after.strip_prefix(VERSION), versions.get(package)) {
            (Some(after), Some(version)) => {
                write!(out, "@{version}").unwrap();
                after
            }
            _ => after,
        };
    }
    out + rest
}

/// The definitions that `required` reaches, in the order of the sources, and
/// the WASI functions among them.
fn select<'a>(
    forms: &'a [Form<'a>],
    required: &[String],
) -> Result<(Vec<&'a str>, Functions<'a>), String> {
    let mut names = HashMap::new();
    let mut exports = HashMap::new();
    // The first definition of a name counts.
    for (i, form) in forms.iter().enumerate() {
        form.name.map(|n| names.entry(n).or_insert(i));
        form.export.map(|n| exports.entry(n).or_insert(i));
    }
    let mut stack = Vec::new();
    for name in required {
        stack.push(
            *exports
                .get(name.as_str())
                .ok_or_else(|| format!("the adapter for libraries has no function '{name}'"))?,
        );
    }
    // The encoder needs the allocator and the shared memory.
    stack.push(exports["cabi_realloc"]);
    stack.extend(
        forms
            .iter()
            .position(|f| f.import == Some(("env", "memory"))),
    );
    let mut selected = BTreeSet::new();
    while let Some(i) = stack.pop() {
        if selected.insert(i) {
            stack.extend(forms[i].uses.iter().map(|n| names[n]));
        }
    }
    let mut text = Vec::new();
    let mut functions = BTreeSet::new();
    // Imports come first in a module.
    for imports in [true, false] {
        for form in selected.iter().map(|i| &forms[*i]) {
            if form.import.is_some() == imports {
                text.push(form.text);
                functions.extend(form.import.filter(|(module, _)| *module != "env"));
            }
        }
    }
    Ok((text, functions))
}

/// The policy records, as `http.wat` reads them. An adapter cannot have data
/// segments, so a function writes them to scratch memory.
pub(super) fn records(records: &[u8]) -> String {
    let mut source = format!(
        "(func $policy (result i32) (local $p i32) i32.const {} call $space local.set $p\n",
        records.len() + 8
    );
    for (i, chunk) in records.as_chunks::<8>().0.iter().enumerate() {
        let word = i64::from_le_bytes(*chunk);
        writeln!(
            source,
            "local.get $p i64.const {word} i64.store offset={}",
            i * 8
        )
        .unwrap();
    }
    writeln!(
        source,
        "local.get $p i64.const 0 i64.store offset={} local.get $p)",
        records.len()
    )
    .unwrap();
    source
}

/// A missing preopen in the functions for paths.
const MISSING: &str = "i32.const -1 i32.eq if i32.const 8 return end";

/// The functions of the command adapter. A preopen that the host does not
/// give is a denied operation (ENOTCAPABLE), not a wrong descriptor.
fn command() -> String {
    include_str!("adapter.wat").replace(MISSING, &MISSING.replace("const 8", "const 76"))
}

/// The adapter for a core module, or `None` if it calls no WASI function.
/// The error is a problem of the WIT world.
pub fn adapter(
    core: &[u8],
    schema: &Schema,
    interfaces: &Interfaces,
    policy: &Library,
) -> Result<Option<Vec<u8>>, String> {
    let required = required(core)?;
    if required.is_empty() {
        return Ok(None);
    }
    let command = command();
    let policy = records(&policy.records);
    let sources = [
        include_str!("library.wat"),
        &command,
        include_str!("imports.wat"),
        include_str!("network.wat"),
        include_str!("http.wat"),
        &policy,
    ];
    let forms = sources.into_iter().flat_map(forms).collect::<Vec<_>>();
    let (text, functions) = select(&forms, &required)?;

    // Only one version of a package can supply the adapter.
    let mut versions = BTreeMap::<&str, &str>::new();
    let used = functions.iter().map(|(module, _)| {
        module
            .strip_suffix(VERSION)
            .expect("an interface of the adapter")
    });
    let used = used.collect::<BTreeSet<_>>();
    for interface in &used {
        if !INTERFACES.contains(interface) {
            return Err(format!("a library cannot use {interface}"));
        }
        let found = interfaces.get(*interface).ok_or_else(|| {
            format!("the program needs the WASI interface {interface}, which the WIT world does not import")
        })?;
        let mut found = found.iter();
        let version = found.next().expect("a version of an import");
        let package = package(interface);
        let other = versions.insert(package, version).filter(|v| v != version);
        if let Some(other) = other.or_else(|| found.next().map(String::as_str)) {
            return Err(format!(
                "the WIT world imports wasi:{package} in the versions {version} and {other}; the adapter needs one"
            ));
        }
    }
    // Packages whose types the used interfaces mention.
    for (interface, found) in interfaces {
        if let Some(version) = found.last() {
            versions.entry(package(interface)).or_insert(version);
        }
    }

    // The definitions that the adapter was written for, with the version of
    // the world. A package can differ from the published one.
    let imports = used.iter().fold(String::new(), |out, interface| {
        out + &format!("import {interface}@{};\n", versions[package(interface)])
    });
    let wit = versioned(include_str!("command.wit"), &versions);
    let wit = wit.replacen(
        "world command {",
        &format!("world library {{\n{imports}}}\n\nworld command {{"),
        1,
    );
    let expected = Schema::parse("command.wit", &wit, Some("library"), &Limits::GENERATED)
        .map_err(|e| e.to_string())?;
    for (module, function) in &functions {
        if function.starts_with("[resource-drop]") {
            continue;
        }
        let key = Key {
            direction: Direction::Import,
            item: Item::Interface(versioned(module, &versions)),
            function: (*function).to_owned(),
        };
        expected.conform_function(schema, &key).map_err(|e| {
            format!("the WIT world does not have the WASI interface that the adapter needs: {e}")
        })?;
    }

    let source = format!("(module\n{})", versioned(&text.join("\n"), &versions));
    let mut adapter = wat::parse_str(source).map_err(|e| e.to_string())?;
    let mut resolve: Resolve = schema.original().0.clone();
    let package = resolve
        .push_str(
            "adapter.wit",
            &format!("package shiki-compiler:adapter;\nworld library {{\n{imports}}}\n"),
        )
        .map_err(|e| format!("{e:#}"))?;
    let world = resolve
        .select_world(&[package], Some("library"))
        .map_err(|e| format!("{e:#}"))?;
    embed_component_metadata(&mut adapter, &resolve, world, StringEncoding::UTF8)
        .map_err(|e| format!("{e:#}"))?;
    Ok(Some(adapter))
}

/// `io` for `wasi:io/streams`.
fn package(interface: &str) -> &str {
    let name = interface.strip_prefix("wasi:").unwrap_or(interface);
    name.split('/').next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every function of the runtime reaches only interfaces of the list, and
    /// never the entry point or the exit of a command.
    #[test]
    fn the_adapter_has_no_command_interface() {
        let policy = records(&[]);
        let command = command();
        assert!(!command.contains(MISSING));
        let sources = [
            include_str!("library.wat"),
            &command,
            include_str!("imports.wat"),
            include_str!("network.wat"),
            include_str!("http.wat"),
            &policy,
        ];
        let forms = sources.into_iter().flat_map(forms).collect::<Vec<_>>();
        let mut found = BTreeSet::new();
        for name in [
            "shiki_wall_clock",
            "shiki_monotonic_clock",
            "random_get",
            "fd_read",
            "fd_write",
            "fd_pread",
            "fd_pwrite",
            "fd_sync",
            "fd_close",
            "fd_readdir",
            "fd_filestat_get",
            "path_open",
            "path_filestat_get",
            "path_rename",
            "path_create_directory",
            "path_remove_directory",
            "path_unlink_file",
            "shiki_Http.get",
            "shiki_Http.post",
            "shiki_Http.request",
        ] {
            let (text, functions) = select(&forms, &[name.to_owned()]).unwrap();
            wat::parse_str(format!("(module\n{})", text.join("\n"))).unwrap();
            assert!(!text.concat().contains("_start"), "{name}");
            found.extend(
                functions
                    .iter()
                    .map(|(m, _)| m.strip_suffix(VERSION).unwrap()),
            );
        }
        assert_eq!(found.into_iter().collect::<Vec<_>>(), INTERFACES);
        let (_, clocks) = select(&forms, &["shiki_wall_clock".to_owned()]).unwrap();
        assert_eq!(clocks.len(), 1, "{clocks:?}");
    }

    #[test]
    fn only_versions_of_the_world_replace_the_default() {
        let versions = BTreeMap::from([("io", "0.2.3")]);
        assert_eq!(
            versioned(
                "a wasi:io/poll@0.2.0.{x} \"wasi:clocks/y@0.2.0\" wasi:io@0.2.0 {",
                &versions
            ),
            "a wasi:io/poll@0.2.3.{x} \"wasi:clocks/y@0.2.0\" wasi:io@0.2.3 {"
        );
    }
}
