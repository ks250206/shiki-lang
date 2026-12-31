//! The language guide is part of the executable, independent of the project and frontend.
use serde_json::json;
use std::process::ExitCode;

const GUIDE_SCHEMA: u32 = 1;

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

pub(crate) fn wants_json(args: &[String]) -> bool {
    crate::asks_json(args)
}

pub(crate) fn usage_error(message: &str, json_mode: bool) -> ExitCode {
    if json_mode {
        eprintln!(
            "{}",
            json!({
                "schemaVersion": GUIDE_SCHEMA,
                "error": "usage",
                "message": message,
            })
        );
        return ExitCode::from(2);
    }
    crate::usage_error(message)
}

fn guide_invalid_value(
    option: &str,
    value: Option<&str>,
    values: &[&str],
    json_mode: bool,
) -> ExitCode {
    if json_mode {
        let expected = shiki_syntax::suggest::one_of(values);
        let message = match value {
            Some(value) => format!("invalid value '{value}' for '{option}'; {expected}"),
            None => format!("missing value for '{option}'; {expected}"),
        };
        return usage_error(&message, true);
    }
    crate::invalid_value(option, value, values)
}

pub fn command(args: &[String]) -> ExitCode {
    let json_requested = wants_json(args);
    let mut args = args.iter().map(String::as_str);
    let mut topic = None;
    let mut language = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        if arg == "--format" || arg.starts_with("--format=") {
            let value = arg.strip_prefix("--format=").or_else(|| args.next());
            if value != Some("json") {
                return guide_invalid_value("--format", value, &["json"], json_requested);
            }
        }
        if arg == "--json" || arg == "--format" || arg.starts_with("--format=") {
            if json {
                return usage_error("specify --json only once", true);
            }
            json = true;
        } else if arg == "--lang" || arg.starts_with("--lang=") {
            if language.is_some() {
                return usage_error("specify --lang only once", json_requested);
            }
            let value = arg.strip_prefix("--lang=").or_else(|| args.next());
            language = Some(match value {
                Some("ja") => true,
                Some("en") => false,
                _ => return guide_invalid_value("--lang", value, &["en", "ja"], json_requested),
            });
        } else if arg.starts_with('-') {
            let hint = shiki_syntax::suggest::did_you_mean(
                arg,
                ["--lang", "--json", "--format", "--help"],
            );
            return usage_error(&format!("unexpected option '{arg}'{hint}"), json_requested);
        } else if topic.replace(arg).is_some() {
            return usage_error("expected at most one guide topic", json_requested);
        }
    }

    let ja = language.unwrap_or_else(japanese_locale);
    let lang_code = if ja { "ja" } else { "en" };
    let page = |t: &'static Topic| if ja { &t.ja } else { &t.en };
    let name = topic.unwrap_or("list");
    if name == "list" {
        if json {
            let topics: Vec<_> = TOPICS
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "summary": page(t).summary,
                        "related": t.related,
                    })
                })
                .collect();
            println!(
                "{}",
                json!({
                    "schemaVersion": GUIDE_SCHEMA,
                    "lang": lang_code,
                    "topics": topics,
                })
            );
            return ExitCode::SUCCESS;
        }
        let title = if ja {
            "Shiki 言語ガイド"
        } else {
            "Shiki language guide"
        };
        println!("{title}  (shiki guide <topic> [--lang en|ja] [--json])\n");
        for t in TOPICS {
            println!("  {:12} {}", t.name, page(t).summary);
        }
        return ExitCode::SUCCESS;
    }

    let Some(t) = TOPICS.iter().find(|t| t.name == name) else {
        let names = TOPICS.iter().map(|t| t.name).chain(["list"]);
        let hint = shiki_syntax::suggest::did_you_mean(name, names);
        return usage_error(
            &format!(
                "unknown guide topic '{name}'{hint}\nrun `shiki guide list` for available topics"
            ),
            json,
        );
    };
    let Page {
        summary,
        intro,
        code,
    } = page(t);
    let action = if name == "testing" { "test" } else { "run" };
    let mut commands = vec![format!("shiki {action} main.shiki")];
    if name == "performance" {
        commands.push("shiki profile main.shiki".to_owned());
    }
    let see_also = vec![
        format!("shiki guide {}", t.related),
        "shiki doc std.math".to_owned(),
        "shiki explain SHK-T001".to_owned(),
        "shiki show Array.map".to_owned(),
    ];
    if json {
        println!(
            "{}",
            json!({
                "schemaVersion": GUIDE_SCHEMA,
                "lang": lang_code,
                "name": t.name,
                "summary": summary,
                "intro": intro,
                "code": code,
                "commands": commands,
                "related": t.related,
                "seeAlso": see_also,
            })
        );
        return ExitCode::SUCCESS;
    }

    let example = if ja { "例" } else { "Example" };
    let related = if ja { "関連項目" } else { "See also" };
    println!("{name}  {summary}\n\n{intro}\n\n{example} (main.shiki)\n\n{code}\n");
    for cmd in &commands {
        println!("{cmd}");
    }
    println!("\n{related}\n  shiki guide {}", t.related);
    if ja {
        println!(
            "  shiki doc std.math       API 文書\n  shiki explain SHK-T001   診断の説明\n  shiki show Array.map     シンボル検索"
        );
    } else {
        println!(
            "  shiki doc std.math       API documentation\n  shiki explain SHK-T001   Diagnostic details\n  shiki show Array.map     Symbol lookup"
        );
    }
    ExitCode::SUCCESS
}
