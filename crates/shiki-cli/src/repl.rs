use crate::stage2_query::{self, AnalysisModuleInput, AnalysisRequest, QueryError};
use shiki_interpreter::Session;
use shiki_syntax::Kind;
use std::{
    io::{self, BufRead, IsTerminal, Write},
    process::ExitCode,
};

fn in_unterminated_literal(code: &str) -> bool {
    match shiki_syntax::lex(code) {
        Ok(_) => false,
        // A multiline string or block comment continues on the next input line (ADR 0099).
        Err(d) => {
            d.message == "unterminated comment"
                || d.message.starts_with("unterminated multiline string")
                || d.message
                    .starts_with("unterminated raw string; close it with \"\"\"")
        }
    }
}

fn incomplete(code: &str) -> bool {
    let scrubbed = crate::imports::scrub_f_strings(code);
    let tokens = match shiki_syntax::lex(&scrubbed) {
        Ok(tokens) => tokens,
        Err(_) => return in_unterminated_literal(&scrubbed),
    };
    let mut stack = vec![];
    for token in tokens {
        match token.text(&scrubbed) {
            "(" => stack.push(")"),
            "{" => stack.push("}"),
            "[" => stack.push("]"),
            s @ (")" | "}" | "]") if stack.pop() != Some(s) => return false,
            _ => {}
        }
    }
    !stack.is_empty()
}

fn is_top_level_decl(code: &str) -> bool {
    let scrubbed = crate::imports::scrub_f_strings(code);
    let (tokens, _) = shiki_syntax::lex_recovering(&scrubbed);
    let mut iter = tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .map(|t| t.text(&scrubbed));
    matches!(
        iter.next(),
        Some(
            "fn" | "async"
                | "pub"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "type"
                | "newtype"
                | "const"
                | "import"
                | "effect"
                | "macro"
                | "affine"
                | "linear"
                | "dimension"
                | "@",
        )
    )
}

fn is_let_binding(code: &str) -> bool {
    let scrubbed = crate::imports::scrub_f_strings(code);
    let (tokens, _) = shiki_syntax::lex_recovering(&scrubbed);
    tokens
        .into_iter()
        .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .is_some_and(|t| t.text(&scrubbed) == "let")
}

fn build_repl_wrapper(decls: &[String], stmts: &[String], expr: &str) -> (String, usize, usize) {
    let mut source = String::new();
    for d in decls {
        source.push_str(d);
        source.push('\n');
    }
    source.push_str("fn __shiki_repl_eval() {\n");
    for s in stmts {
        source.push_str("  ");
        source.push_str(s);
        source.push('\n');
    }
    source.push_str("  let __shiki_repl_val = (");
    let start = source.len();
    source.push_str(expr);
    let end = source.len();
    source.push_str(")\n  let _ = __shiki_repl_val\n}\n");
    (source, start, end)
}

fn stage2_type_query(decls: &[String], stmts: &[String], expr: &str) -> Result<String, String> {
    let (source, start, end) = build_repl_wrapper(decls, stmts, expr);
    let req = AnalysisRequest {
        document_version: 1,
        graph_generation: 1,
        modules: vec![AnalysisModuleInput {
            key: "@".into(),
            path: "<repl>".into(),
            source,
        }],
    };
    let resp = match stage2_query::query_analysis(&req) {
        Ok(resp) => resp,
        Err(QueryError::Unavailable) => {
            return Err(format!(
                "error[SHK-B002]: {}",
                crate::frontend::needs_distributed_cli("Stage 2 REPL :type query").message
            ));
        }
        Err(QueryError::Diagnostic { code, message, .. }) => {
            return Err(format!("error[{code}]: {message}"));
        }
        Err(QueryError::Transport(msg)) => {
            return Err(format!(
                "error[SHK-B001]: `shiki repl` Stage 2 analysis failed: {msg}"
            ));
        }
    };
    if let Some(d) = resp.diagnostics.first() {
        return Err(format!("error[{}]: {}", d.code, d.message));
    }
    // Prefer an exact span match for `expr`, falling back to the smallest
    // span enclosing `(expr)` inside `__shiki_repl_eval`.
    if let Some(exact) = resp
        .types
        .iter()
        .find(|t| t.span.file == 0 && t.span.start == start && t.span.end == end)
    {
        return Ok(exact.ty.clone());
    }
    if let Some(paren) = resp.types.iter().find(|t| {
        t.span.file == 0
            && t.span.start == start.saturating_sub(1)
            && t.span.end == end.saturating_add(1)
    }) {
        return Ok(paren.ty.clone());
    }
    if let Some(best) = resp
        .types
        .iter()
        .filter(|t| t.span.file == 0 && t.span.start >= start && t.span.end <= end)
        .max_by_key(|t| t.span.end.saturating_sub(t.span.start))
    {
        return Ok(best.ty.clone());
    }
    Err("error[SHK-B001]: `shiki repl` Stage 2 analysis could not determine expression type".into())
}

fn repl_stage0_guidance() -> crate::stage2_detect::Guidance {
    let g = crate::frontend::guidance();
    if g == crate::stage2_detect::Guidance::ExceptFStrings {
        crate::stage2_detect::Guidance::Syntax
    } else {
        g
    }
}

fn check_stage2_eval_guard(decls: &[String], stmts: &[String], code: &str) -> Result<(), String> {
    if crate::frontend::primary() != "stage2" {
        if let Some(reason) = crate::stage2_detect::stage0_only_reason(code, repl_stage0_guidance())
        {
            let d = crate::frontend::needs_distributed_cli(reason);
            return Err(format!("error[{}]: {}", d.code, d.message));
        }
        return Ok(());
    }
    let wrapped = if is_top_level_decl(code) {
        let mut s = String::new();
        for d in decls {
            s.push_str(d);
            s.push('\n');
        }
        s.push_str(code);
        s.push('\n');
        s
    } else {
        build_repl_wrapper(decls, stmts, code).0
    };
    let inputs = vec![("@".to_owned(), wrapped)];
    if let Err(d) = crate::frontend::guard_unmigrated_sources("repl", &inputs, &[]) {
        return Err(format!("error[{}]: {}", d.code, d.message));
    }
    if let Some(reason) =
        crate::stage2_detect::stage0_only_reason(code, crate::stage2_detect::Guidance::Syntax)
    {
        return Err(format!(
            "error[SHK-B001]: `shiki repl` evaluation does not support Stage 2 syntax ({reason}) yet"
        ));
    }
    Ok(())
}

pub fn run() -> ExitCode {
    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    let mut lines = stdin.lock().lines();
    let mut session = Session::default();
    let mut decls: Vec<String> = Vec::new();
    let mut stmts: Vec<String> = Vec::new();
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
        let in_literal = !pending.is_empty() && in_unterminated_literal(&pending);
        match line.trim() {
            ":quit" | ":q" if !in_literal => break,
            ":reset" if !in_literal => {
                pending.clear();
                decls.clear();
                stmts.clear();
                session = Session::default();
                continue;
            }
            ":help" | ":h" | ":?" if !in_literal => {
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
                    && strip_type_arg(command).is_none() =>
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
        let query = strip_type_arg(code);
        if let Some(expr) = query {
            if crate::frontend::primary() != "stage2" {
                if let Some(reason) =
                    crate::stage2_detect::stage0_only_reason(expr, repl_stage0_guidance())
                {
                    let d = crate::frontend::needs_distributed_cli(reason);
                    eprintln!("error[{}]: {}", d.code, d.message);
                    failed = true;
                    pending.clear();
                    continue;
                }
            } else {
                let stage2_needed = crate::stage2_detect::stage0_only_reason(
                    expr,
                    crate::stage2_detect::Guidance::Syntax,
                )
                .is_some()
                    || crate::stage2_detect::stage_a_package_candidate(&[(
                        "@".to_owned(),
                        build_repl_wrapper(&decls, &stmts, expr).0,
                    )]);
                if stage2_needed {
                    match stage2_type_query(&decls, &stmts, expr) {
                        Ok(ty) => println!("{ty}"),
                        Err(msg) => {
                            eprintln!("{msg}");
                            failed = true;
                        }
                    }
                    pending.clear();
                    continue;
                }
            }
        } else if let Err(msg) = check_stage2_eval_guard(&decls, &stmts, code) {
            eprintln!("{msg}");
            failed = true;
            pending.clear();
            continue;
        }
        match session.submit(
            query.unwrap_or(code),
            query.is_some(),
            &mut io::stdout().lock(),
        ) {
            Ok(Some(v)) => println!("{v}"),
            Ok(None) => {
                if query.is_none() {
                    if is_top_level_decl(code) {
                        decls.push(code.to_owned());
                    } else if is_let_binding(code) {
                        stmts.push(code.to_owned());
                    }
                }
            }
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

fn strip_type_arg(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(":type")?;
    let first = rest.chars().next()?;
    if first.is_whitespace() {
        Some(rest.trim_start())
    } else {
        None
    }
}
