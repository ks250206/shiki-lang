//! Named modules in preceding fences are available to later examples on the page.
//! Compare output blocks byte for byte, including line endings.
use shiki_interpreter::{check, with_standard_module};
use shiki_syntax::load;
use std::{fs, path::Path};

/// C declarations (ADR 0375) and portable SIMD types (ADR 0328) are lowered
/// after loading, as `shiki` does; the kernels get a file id past every
/// loaded module.
fn lower(program: &mut shiki_syntax::Program) -> shiki_syntax::Fallible<()> {
    shiki_interpreter::c_import::prepare(program);
    if shiki_interpreter::simd::uses(program) {
        shiki_interpreter::simd::normalize(program, 1 << 20)?;
    }
    Ok(())
}

/// `fence` is "```" for the documentation pages and "~~~" for SPECIFICATION.md.
fn verify_page(path: &Path, fence: &str) -> usize {
    let opener_tag = format!("{fence}shiki");
    let output_tag = format!("{fence}text title=\"実行結果\"");
    let output_tag_en = format!("{fence}text title=\"Output\"");
    let mut modules = std::collections::HashMap::new();
    let doc = fs::read_to_string(path).unwrap();
    let mut lines = doc.lines().enumerate().peekable();
    let mut count = 0;
    while let Some((line, opener)) = lines.next() {
        if opener.split_whitespace().next() != Some(opener_tag.as_str()) {
            continue;
        }
        let location = format!("{}:{}", path.display(), line + 1);
        let mut source = String::new();
        loop {
            let (_, s) = lines.next().expect("unclosed Shiki code fence");
            if s == fence {
                break;
            }
            source.push_str(s);
            source.push('\n');
        }
        // The declarations that `shiki` adds before the frozen checker runs
        // (ADR 0326, ADR 0377).
        let mut sync = shiki_interpreter::sync_api::Prelude::default();
        let mut sources = vec![(location.clone(), source.clone())];
        let entry = sync.prepare(&source);
        let mut program = load(&entry, |path, _| {
            let mut text = with_standard_module(
                path,
                modules
                    .get(path)
                    .cloned()
                    .ok_or(std::io::ErrorKind::NotFound.into()),
            )?;
            if path == "std.net" {
                text.push_str(include_str!("../../shiki-cli/src/net_extensions.shiki.in"));
            }
            sources.push((path.to_owned(), text.clone()));
            Ok(sync.prepare(&text))
        })
        .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        sync.install(&mut program, &mut sources)
            .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        lower(&mut program).unwrap_or_else(|e| panic!("{location}: {e:?}"));
        shiki_interpreter::sync_api::resolve_closes(&mut program);
        // A fence titled "<package>/src/lib.shiki" defines that package's entry point.
        let library = opener
            .strip_prefix(opener_tag.as_str())
            .and_then(|s| s.strip_prefix(" title=\""))
            .and_then(|s| s.strip_suffix("/src/lib.shiki\""));
        if let Some(name) = program.module.as_deref().or(library) {
            modules.insert(name.to_owned(), source);
        }
        let checked = check(&program).unwrap_or_else(|e| panic!("{location}: {e:?}"));
        let mut output = vec![];
        if program
            .functions
            .iter()
            .any(|f| matches!(f.name.text.as_str(), "main" | "@::main"))
        {
            checked
                .run(&mut output)
                .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        }
        checked
            .tests(&mut output)
            .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        while lines.next_if(|(_, s)| s.trim().is_empty()).is_some() {}
        if lines
            .next_if(|(_, s)| *s == output_tag || *s == output_tag_en)
            .is_some()
        {
            let mut expected = String::new();
            for (_, s) in lines.by_ref().take_while(|(_, s)| *s != fence) {
                expected.push_str(s);
                expected.push('\n');
            }
            assert_eq!(String::from_utf8(output).unwrap(), expected, "{location}");
        }
        count += 1;
    }
    count
}

#[test]
fn guide_examples() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let mut count = 0;
    for dir in [
        "guide",
        "reference",
        "next",
        "en/guide",
        "en/reference",
        "en/next",
    ] {
        let path = root.join(dir);
        assert!(path.is_dir(), "expected docs directory {}", path.display());
        for entry in fs::read_dir(path).unwrap() {
            let entry_path = entry.unwrap().path();
            if entry_path.is_file() {
                count += verify_page(&entry_path, "```");
            }
        }
    }
    assert!(count > 0);
    println!("{count} Shiki examples verified");
}

#[test]
fn getting_started_policies_are_valid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let tmp = std::env::temp_dir().join(format!("shiki-guide-policy-{}", std::process::id()));
    let data_dir = tmp.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let policy_path = tmp.join("policy.json");
    let mut checked = 0;
    for rel in ["guide/getting-started.mdx", "en/guide/getting-started.mdx"] {
        let text = fs::read_to_string(root.join(rel)).unwrap();
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            if line.trim() == "```json title=\"policy.json\"" {
                let mut json = String::new();
                for l in lines.by_ref() {
                    if l.trim() == "```" {
                        break;
                    }
                    json.push_str(l);
                    json.push('\n');
                }
                let rendered = json.replace(
                    "/abs/path/to/data",
                    &data_dir.to_string_lossy().replace('\\', "\\\\"),
                );
                fs::write(&policy_path, rendered).unwrap();
                shiki_interpreter::Policy::load(policy_path.to_str().unwrap())
                    .unwrap_or_else(|e| panic!("{rel}: invalid policy.json example: {e}"));
                checked += 1;
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(checked, 2, "expected both JA and EN policy.json snippets");
}

/// Every `~~~shiki` example in SPECIFICATION.md type-checks, and runs when it
/// has a `main` (#214).
#[test]
fn specification_examples() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../SPECIFICATION.md");
    let count = verify_page(&path, "~~~");
    assert!(count >= 10, "{count}");
}

/// The JavaScript template literal starting at `text` (after the opening
/// backtick): its unescaped value and the rest after the closing backtick.
fn template(text: &str) -> (String, &str) {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '`' => return (value, &text[i + 1..]),
            '\\' => match chars.next().expect("escape at end").1 {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                other => value.push(other),
            },
            _ => value.push(c),
        }
    }
    panic!("unclosed template literal");
}

// The std reference pages show these examples with their output
// (issue #214); keep the recorded output in step with the interpreter.
#[test]
fn std_reference_examples() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/std-examples.mjs");
    let file = fs::read_to_string(&path).unwrap();
    let mut rest = file.as_str();
    let mut count = 0;
    while let Some(at) = rest.find("code: `") {
        let (code, after) = template(&rest[at + 7..]);
        let start = after.find("output: ").expect("example without output");
        let Some(literal) = after[start + 8..].strip_prefix('`') else {
            // `output: null`: shown without a recorded result.
            rest = after;
            continue;
        };
        let (expected, after) = template(literal);
        // Only this example's fields, up to the next example's code.
        let own = &after[..after.find("code: `").unwrap_or(after.len())];
        let runnable = !own.contains("runnable: false");
        rest = after;
        if !runnable {
            continue;
        }
        let title = code.lines().next().unwrap_or_default().to_owned();
        let mut program = load(&code, |path, _| {
            with_standard_module(path, Err(std::io::ErrorKind::NotFound.into()))
        })
        .unwrap_or_else(|e| panic!("{title}: {e:?}"));
        lower(&mut program).unwrap_or_else(|e| panic!("{title}: {e:?}"));
        let checked = check(&program).unwrap_or_else(|e| panic!("{code}\n{e:?}"));
        let mut output = vec![];
        checked
            .run(&mut output)
            .unwrap_or_else(|e| panic!("{code}\n{e:?}"));
        assert_eq!(
            String::from_utf8(output).unwrap().trim_end_matches('\n'),
            expected.trim_end_matches('\n'),
            "{code}"
        );
        count += 1;
    }
    assert!(count > 50, "{count}");
}
