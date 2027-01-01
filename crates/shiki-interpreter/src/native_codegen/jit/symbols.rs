//! ADR 0310. An embedded AOT runtime defines the public `shiki_rt_*` names, so
//! the JIT copy of the runtime must neither define nor read one. Only a build
//! that embeds Stage 2 links both, hence a helper that `build.rs` does not
//! rename would pass every other build. These tests read the sources and the
//! archive of this target without any external tool.
use object::{Object, ObjectSymbol, read::archive::ArchiveFile};
use std::collections::BTreeSet;

const PUBLIC: [&str; 2] = ["shiki_rt_", "shiki_provider_"];
const PRIVATE: &str = "shiki_jit_";

/// The public name that `text` starts with.
fn public(text: &str) -> Option<&str> {
    let end = text
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(text.len());
    let name = &text[..end];
    PUBLIC.iter().any(|p| name.starts_with(p)).then_some(name)
}

/// The linked names of the public functions that `source` declares.
fn declarations(source: &str) -> Vec<(&str, Option<&str>)> {
    let lines: Vec<_> = source.lines().map(str::trim).collect();
    let mut found = vec![];
    for (i, line) in lines.iter().enumerate() {
        // A definition or a foreign declaration, whatever stands before `fn`.
        let Some(name) = line.split("fn ").nth(1).and_then(public) else {
            continue;
        };
        let attributes = lines[..i].iter().rev().take_while(|l| l.starts_with("#["));
        let link = attributes
            .filter_map(|l| l.strip_prefix("#[link_name = \"")?.strip_suffix("\"]"))
            .next();
        found.push((name, link));
    }
    found
}

/// The public functions that C code defines, also for other targets. Every
/// definition of the runtime starts in the first column.
fn definitions(source: &str) -> BTreeSet<&str> {
    let skipped = [" ", "\t", "#", "/", "static ", "extern "];
    source
        .lines()
        .filter(|l| !skipped.iter().any(|s| l.starts_with(s)) && !l.trim_end().ends_with(';'))
        .filter_map(|l| public(l[..l.find('(')?].rsplit([' ', '*']).next()?))
        .collect()
}

#[test]
fn declarations_link_private_names() {
    let found = declarations(include_str!("../jit.rs"));
    assert!(found.len() > 10, "{found:?}");
    for (name, link) in found {
        let private = name.replacen("shiki_", PRIVATE, 1);
        assert_eq!(link, Some(private.as_str()), "link_name of {name}");
    }
    assert_eq!(
        declarations("#[link_name = \"a\"]\n#[cold]\nfn shiki_rt_a();\npub fn shiki_rt_b();"),
        [("shiki_rt_a", Some("a")), ("shiki_rt_b", None)]
    );
}

#[test]
fn the_build_script_renames_every_helper() {
    let build = include_str!("../../../build.rs");
    let found = definitions(shiki_rt::jit_source());
    assert!(found.len() > 10, "{found:?}");
    for name in found {
        let suffix = name.trim_start_matches("shiki_rt_");
        assert!(
            build.contains(&format!("\"{suffix}\",")),
            "add \"{suffix}\" to the renamed helpers of build.rs"
        );
    }
    assert_eq!(
        definitions(
            "U shiki_rt_a(void);\nRT_HOT U shiki_rt_b(U x) {\nS *shiki_rt_c(U x,\n  U shiki_rt_d(U y));\nstatic U shiki_rt_e(void) {"
        ),
        BTreeSet::from(["shiki_rt_b", "shiki_rt_c"])
    );
}

#[test]
fn the_archive_has_only_private_names() {
    // `cc` uses this name on every target and only copies it for MSVC.
    let path = concat!(env!("OUT_DIR"), "/libshiki_values.a");
    let data = std::fs::read(path).unwrap();
    let mut defined = BTreeSet::new();
    for member in ArchiveFile::parse(&*data).unwrap().members() {
        let file = object::File::parse(member.unwrap().data(&*data).unwrap()).unwrap();
        for symbol in file.symbols().filter(|s| s.is_global()) {
            // Mach-O adds an underscore.
            let name = symbol.name().unwrap();
            let name = name.strip_prefix('_').unwrap_or(name);
            assert!(
                public(name).is_none(),
                "{name} of an embedded runtime clashes with the JIT: rename it in build.rs"
            );
            if symbol.is_definition() {
                defined.insert(name.to_owned());
            }
        }
    }
    for (name, link) in declarations(include_str!("../jit.rs")) {
        assert!(defined.contains(link.unwrap()), "{name} is not defined");
    }
}
