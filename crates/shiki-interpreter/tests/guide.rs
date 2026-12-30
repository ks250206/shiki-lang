//! Named modules in preceding fences are available to later examples on the page.
//! Compare output blocks byte for byte, including line endings.
use extended::load_extended;
use shiki_interpreter::check;
use std::{fs, path::Path};

#[path = "support/extended.rs"]
mod extended;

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
        // The Stage 0 parser and checker do not know this syntax. In shiki-cli,
        // `selfhost_phase17_linear` (ADR 0405) and `selfhost_postfix_await`
        // (ADR 0469) run such examples.
        let stage2 = opener.split_whitespace().any(|word| word == "stage2");
        // Tests that need a policy (#1164) are checked here but not run.
        let policy = opener.split_whitespace().any(|word| word == "policy");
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
        if stage2 {
            continue;
        }
        let mut program = load_extended(&source, |path| modules.get(path).cloned())
            .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        lower(&mut program).unwrap_or_else(|e| panic!("{location}: {e:?}"));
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
        if !policy {
            checked
                .tests(&mut output)
                .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        }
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

/// Returns true when an inline code span looks like a top-level JSON policy
/// key-value pair (`"key": <value>`), allowing arbitrary whitespace around `:`.
fn is_inline_policy_kv(s: &str) -> bool {
    let Some(after_open_quote) = s.strip_prefix('"') else {
        return false;
    };
    let mut chars = after_open_quote.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
            continue;
        }
        if ch == '"' {
            let after_key = &after_open_quote[idx + 1..];
            return after_key.trim_start().starts_with(':');
        }
    }
    false
}

/// Extract and validate every fenced JSON block (```` ```json ```` or `~~~json`)
/// and inline policy JSON snippet in `text` against the parser of `Policy`.
fn validate_policy_doc(
    rel: &str,
    text: &str,
    data_dir: &Path,
    policy_path: &Path,
) -> Result<usize, String> {
    let data_dir_str = data_dir.to_string_lossy().replace('\\', "\\\\");
    let validate = |line_no: usize, raw: &str| -> Result<(), String> {
        let rendered = raw.replace("/abs/path/to/data", &data_dir_str);
        // The CLI resolves `statements_from` (ADR 0474). Any library will do here.
        let path = policy_path.to_str().unwrap();
        let mut library = |_: &str, _: &str| Ok(shiki_interpreter::Statements::new());
        shiki_interpreter::Policy::parse_with(path, rendered.as_bytes(), &mut library)
            .map(|_| ())
            .map_err(|e| {
                format!("{rel}:{line_no}: invalid policy JSON snippet:\n{rendered}\nerror: {e}")
            })
    };

    let mut lines = text.lines().enumerate();
    let mut count = 0usize;
    while let Some((idx, line)) = lines.next() {
        let trimmed = line.trim();
        let fence = if trimmed.starts_with("```") {
            Some("```")
        } else if trimmed.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        if let Some(fence) = fence {
            let is_json = trimmed
                .strip_prefix(fence)
                .and_then(|rest| rest.split_whitespace().next())
                == Some("json");
            let mut block = String::new();
            for (_, l) in lines.by_ref() {
                if l.trim() == fence {
                    break;
                }
                block.push_str(l);
                block.push('\n');
            }
            if is_json {
                validate(idx + 1, &block)?;
                count += 1;
            }
            continue;
        }
        // Scan inline backtick code spans for JSON policy objects (`{"key": ...}`)
        // and top-level policy key-value pairs (`"key": ...` / `"key" : ...`).
        let mut rest = line;
        while let Some((_, after_open)) = rest.split_once('`') {
            let Some((span, after_close)) = after_open.split_once('`') else {
                break;
            };
            rest = after_close;
            let s = span.trim();
            if s.starts_with('{') && s.ends_with('}') && s[1..].trim_start().starts_with('"') {
                validate(idx + 1, s)?;
                count += 1;
            } else if is_inline_policy_kv(s) {
                validate(idx + 1, &format!("{{{s}}}"))?;
                count += 1;
            }
        }
    }
    Ok(count)
}

/// Extract and validate every fenced JSON policy block and inline policy JSON
/// snippet in the EN/JA effects reference, effects guide, and getting-started
/// docs against the real parser of `Policy` so broken policy docs cannot recur.
#[test]
fn effects_and_guide_policy_json_are_valid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let tmp = std::env::temp_dir().join(format!("shiki-effects-policy-{}", std::process::id()));
    let data_dir = tmp.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let policy_path = tmp.join("policy.json");

    let pages = [
        ("reference/effects.md", 1usize),
        ("en/reference/effects.md", 10),
        ("guide/effects.md", 0),
        ("en/guide/effects.md", 1),
        ("guide/getting-started.mdx", 2),
        ("en/guide/getting-started.mdx", 2),
    ];

    let mut total = 0usize;
    for (rel, min_expected) in pages {
        let text = fs::read_to_string(root.join(rel)).unwrap();
        let count = validate_policy_doc(rel, &text, &data_dir, &policy_path)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(
            count >= min_expected,
            "{rel}: expected at least {min_expected} policy JSON snippets, found {count}"
        );
        total += count;
    }
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        total >= 16,
        "expected at least 16 policy snippets, got {total}"
    );
}

#[test]
fn policy_json_validator_rejects_broken_snippets() {
    let tmp = std::env::temp_dir().join(format!("shiki-effects-policy-neg-{}", std::process::id()));
    let data_dir = tmp.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let policy_path = tmp.join("policy.json");

    let broken_cases = [
        (
            "inline_whitespace_before_colon",
            r#"Use `"bogus" : true` in policy.json."#,
        ),
        (
            "tilde_json_fence_unknown_field",
            "~~~json\n{\"serial\": [\"/dev/ttyUSB0\"]}\n~~~\n",
        ),
        (
            "old_broken_files_schema",
            r#"| `FileSystem` | `Fs.*` | `"files": { "read": ["data"], "write": ["data"] }` |"#,
        ),
        (
            "old_broken_network_schema",
            r#"| `Network` | `Http.*` | `"network": { "clients": ["127.0.0.1:8080"], "servers": [] }` |"#,
        ),
        (
            "old_broken_databases_engine_schema",
            r#"| `Database` | `Db.*` | `"databases": { "app": { "engine": "sqlite" } }` |"#,
        ),
        (
            "old_broken_serial_schema",
            r#"| `Serial` | `Serial.*` | `"serial": ["/dev/ttyUSB0"]` |"#,
        ),
        (
            "old_broken_ai_array_schema",
            r#"| `LLM` | `Ai.*` | `"ai": ["llama3"]` |"#,
        ),
    ];

    for (name, doc) in broken_cases {
        let res = validate_policy_doc(name, doc, &data_dir, &policy_path);
        assert!(
            res.is_err(),
            "{name}: expected policy validator to reject broken snippet, got {res:?}"
        );
    }
    let _ = fs::remove_dir_all(&tmp);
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
    // JavaScript normalizes physical CRLF in template literals to LF.
    let file = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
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
        let mut program =
            load_extended(&code, |_| None).unwrap_or_else(|e| panic!("{title}: {e:?}"));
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
