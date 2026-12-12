//! Named modules in preceding fences are available to later examples on the page.
//! Compare output blocks byte for byte, including line endings.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::{fs, path::Path};

fn verify_page(path: &Path) -> usize {
    let mut modules = std::collections::HashMap::new();
    let doc = fs::read_to_string(path).unwrap();
    let mut lines = doc.lines().enumerate().peekable();
    let mut count = 0;
    while let Some((line, opener)) = lines.next() {
        if opener.split_whitespace().next() != Some("```shiki") {
            continue;
        }
        let location = format!("{}:{}", path.display(), line + 1);
        let mut source = String::new();
        loop {
            let (_, s) = lines.next().expect("unclosed Shiki code fence");
            if s == "```" {
                break;
            }
            source.push_str(s);
            source.push('\n');
        }
        let program = load(&source, |path, _| {
            modules
                .get(path)
                .cloned()
                .ok_or(std::io::ErrorKind::NotFound.into())
        })
        .unwrap_or_else(|e| panic!("{location}: {e:?}"));
        // A fence titled "<package>/src/lib.shiki" defines that package's entry point.
        let library = opener
            .strip_prefix("```shiki title=\"")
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
            .next_if(|(_, s)| *s == "```text title=\"実行結果\"")
            .is_some()
        {
            let mut expected = String::new();
            for (_, s) in lines.by_ref().take_while(|(_, s)| *s != "```") {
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
    for dir in ["guide", "reference", "next"] {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            count += verify_page(&entry.unwrap().path());
        }
    }
    assert!(count > 0);
    println!("{count} Shiki examples verified");
}
