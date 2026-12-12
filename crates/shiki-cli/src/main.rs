use serde_json::json;
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{env, fs, io, process::ExitCode};

const HELP: &str = "Usage: shiki <check|run|test> <file.shiki> [--format json]
       shiki doctor [--format json]
       shiki --version";
const CAPABILITIES: &str = include_str!("../../../capabilities.json");

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let mut positional = vec![];
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" if args.next().as_deref() == Some("json") => json = true,
            "--format=json" => json = true,
            "-h" | "--help" => {
                println!("{HELP}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("shiki {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ if arg.starts_with('-') => return usage(),
            _ => positional.push(arg),
        }
    }
    if positional == ["doctor"] {
        if json {
            print!("{CAPABILITIES}");
        } else {
            let data: serde_json::Value =
                serde_json::from_str(CAPABILITIES).expect("capability manifest");
            println!("shiki {} (interpreter)", env!("CARGO_PKG_VERSION"));
            for row in data["features"].as_array().unwrap() {
                println!("{}: {}", row[0].as_str().unwrap(), row[1].as_str().unwrap());
            }
        }
        return ExitCode::SUCCESS;
    }
    let [cmd, path] = positional.as_slice() else {
        return usage();
    };
    if !matches!(cmd.as_str(), "run" | "check" | "test") {
        return usage();
    }
    let mut sources = vec![(path.clone(), String::new())];
    if let Err(d) = execute(cmd, &mut sources, json) {
        let (path, source) = &sources[d.span.file];
        if json {
            eprintln!(
                "{}",
                json!({
                    "schemaVersion":1,"code":d.code,"severity":"error","message":d.message,
                    "span":{"file":path,"startByte":d.span.start,"endByte":d.span.end},
                    "suggestedFixes":[]
                })
            );
        } else {
            let prefix = &source[..d.span.start];
            let line =
                prefix.lines().count() + usize::from(prefix.is_empty() || prefix.ends_with('\n'));
            let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
            eprintln!("{path}:{line}:{column}: error[{}]: {}", d.code, d.message);
        }
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn usage() -> ExitCode {
    eprintln!("{HELP}");
    ExitCode::from(2)
}

fn execute(cmd: &str, sources: &mut Vec<(String, String)>, json: bool) -> Fallible<()> {
    let entry = std::path::PathBuf::from(&sources[0].0);
    let root = entry.parent().unwrap_or(std::path::Path::new("."));
    let source = fs::read_to_string(&entry)
        .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), e.to_string()))?;
    let result = shiki_syntax::load(&source, |module, id| {
        let path = root.join(module.replace('.', "/")).with_extension("shiki");
        let content = fs::read_to_string(&path)?;
        debug_assert_eq!(id, sources.len());
        sources.push((path.display().to_string(), content.clone()));
        Ok(content)
    });
    sources[0].1 = source;
    let program = result?;
    let checked = shiki_interpreter::check(&program)?;
    match cmd {
        "run" => checked.run(&mut io::stdout().lock())?,
        "test" => {
            let count = checked.tests(&mut io::stdout().lock())?;
            if json {
                eprintln!("{}", json!({"schemaVersion":1,"passed":count}));
            } else {
                eprintln!("{count} test(s) passed");
            }
        }
        _ => {}
    }
    Ok(())
}
