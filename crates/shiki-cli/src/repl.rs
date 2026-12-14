use shiki_interpreter::Session;
use std::{
    io::{self, BufRead, IsTerminal, Write},
    process::ExitCode,
};

fn incomplete(code: &str) -> bool {
    let tokens = match shiki_syntax::lex(code) {
        Ok(tokens) => tokens,
        // A multiline string continues on the next input line (ADR 0099).
        Err(d) => {
            return d.message == "unterminated comment"
                || d.message.starts_with("unterminated multiline string")
                || d.message
                    .starts_with("unterminated raw string; close it with \"\"\"");
        }
    };
    let mut stack = vec![];
    for token in tokens {
        match token.text(code) {
            "(" => stack.push(")"),
            "{" => stack.push("}"),
            "[" => stack.push("]"),
            s @ (")" | "}" | "]") if stack.pop() != Some(s) => return false,
            _ => {}
        }
    }
    !stack.is_empty()
}

pub fn run() -> ExitCode {
    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    let mut lines = stdin.lock().lines();
    let mut session = Session::default();
    let mut pending = String::new();
    let mut failed = false;
    loop {
        if interactive {
            print!(
                "{}",
                if pending.is_empty() {
                    "shiki> "
                } else {
                    "  ...> "
                }
            );
            let _ = io::stdout().flush();
        }
        let Some(line) = lines.next() else {
            if !pending.is_empty() {
                eprintln!("error[SHK-P001]: incomplete input");
                failed = true;
            }
            break;
        };
        let Ok(line) = line else {
            return ExitCode::FAILURE;
        };
        match line.trim() {
            ":quit" | ":q" => break,
            ":reset" => {
                pending.clear();
                session = Session::default();
                continue;
            }
            ":help" | ":h" | ":?" => {
                println!(
                    ":type EXPR  show the type of EXPR\n:reset      forget every definition\n:help       show this help\n:quit       leave the REPL"
                );
                continue;
            }
            "" if pending.is_empty() => continue,
            ":type" if pending.is_empty() => {
                eprintln!("error: :type needs an expression, as in :type 1 + 2");
                failed = true;
                continue;
            }
            command
                if pending.is_empty()
                    && command.starts_with(':')
                    && !command.starts_with(":type ") =>
            {
                let name = command.split_whitespace().next().unwrap_or(command);
                eprintln!("error: unknown command '{name}'; try :help");
                failed = true;
                continue;
            }
            _ => {}
        }
        pending.push_str(&line);
        pending.push('\n');
        if incomplete(&pending) {
            continue;
        }
        let code = pending.trim();
        let query = code.strip_prefix(":type ");
        match session.submit(
            query.unwrap_or(code),
            query.is_some(),
            &mut io::stdout().lock(),
        ) {
            Ok(Some(v)) => println!("{v}"),
            Ok(None) => {}
            Err(d) => {
                eprintln!("error[{}]: {}", d.code, d.message);
                failed = true;
            }
        }
        pending.clear();
    }
    if failed && !interactive {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
