//! The language guide is part of the executable, independent of the project and frontend.
use std::process::ExitCode;

struct Page {
    summary: &'static str,
    intro: &'static str,
    code: &'static str,
}

struct Topic {
    name: &'static str,
    related: &'static str,
    en: Page,
    ja: Page,
}

const TOPICS: &[Topic] = include!(concat!(env!("OUT_DIR"), "/guide.rs"));

fn japanese_locale() -> bool {
    ["SHIKI_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.trim().is_empty())
        .is_some_and(|value| {
            value
                .trim()
                .split(['_', '-', '.', '@'])
                .next()
                .is_some_and(|lang| lang.eq_ignore_ascii_case("ja"))
        })
}

pub fn command(args: &[String]) -> ExitCode {
    let mut args = args.iter().map(String::as_str);
    let mut topic = None;
    let mut language = None;
    while let Some(arg) = args.next() {
        if arg == "--lang" || arg.starts_with("--lang=") {
            if language.is_some() {
                return crate::usage_error("specify --lang only once");
            }
            let value = arg.strip_prefix("--lang=").or_else(|| args.next());
            language = Some(match value {
                Some("ja") => true,
                Some("en") => false,
                _ => return crate::invalid_value("--lang", value, &["en", "ja"]),
            });
        } else if arg.starts_with('-') {
            let hint = shiki_syntax::suggest::did_you_mean(arg, ["--lang", "--help"]);
            return crate::usage_error(&format!("unexpected option '{arg}'{hint}"));
        } else if topic.replace(arg).is_some() {
            return crate::usage_error("expected at most one guide topic");
        }
    }

    let ja = language.unwrap_or_else(japanese_locale);
    let page = |t: &'static Topic| if ja { &t.ja } else { &t.en };
    let name = topic.unwrap_or("list");
    if name == "list" {
        let title = if ja {
            "Shiki 言語ガイド"
        } else {
            "Shiki language guide"
        };
        println!("{title}  (shiki guide <topic> [--lang en|ja])\n");
        for t in TOPICS {
            println!("  {:12} {}", t.name, page(t).summary);
        }
        return ExitCode::SUCCESS;
    }

    let Some(t) = TOPICS.iter().find(|t| t.name == name) else {
        let names = TOPICS.iter().map(|t| t.name).chain(["list"]);
        let hint = shiki_syntax::suggest::did_you_mean(name, names);
        return crate::usage_error(&format!(
            "unknown guide topic '{name}'{hint}\nrun `shiki guide list` for available topics"
        ));
    };
    let Page {
        summary,
        intro,
        code,
    } = page(t);
    let example = if ja { "例" } else { "Example" };
    let related = if ja { "関連項目" } else { "See also" };
    let action = if name == "testing" { "test" } else { "run" };
    println!("{name}  {summary}\n\n{intro}\n\n{example} (main.shiki)\n\n{code}\n");
    println!("shiki {action} main.shiki");
    if name == "performance" {
        println!("shiki profile main.shiki");
    }
    println!("\n{related}\n  shiki guide {}", t.related);
    if ja {
        println!(
            "  shiki doc std.math       API 文書\n  shiki explain SHK-T001   診断の説明\n  shiki show Array.map     シンボル検索（#794 対応版）"
        );
    } else {
        println!(
            "  shiki doc std.math       API documentation\n  shiki explain SHK-T001   Diagnostic details\n  shiki show Array.map     Symbol lookup (builds with #794)"
        );
    }
    ExitCode::SUCCESS
}
