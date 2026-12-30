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
                | "extern"
                | "ghost"
                | "lemma"
                | "proof"
                | "generator"
                | "@",
        )
    )
}

/// Extract accepted top-level `let` bindings from a submitted REPL snippet
/// (including multi-statement lines like `let x = 41; x + 1`), skipping
/// trailing expressions so `:type` queries never re-introduce side effects.
fn extract_accepted_let_stmts(code: &str) -> Vec<String> {
    let scrubbed = crate::imports::scrub_f_strings(code);
    let (tokens, _) = shiki_syntax::lex_recovering(&scrubbed);
    let mut depth = 0usize;
    let mut seg_start = 0usize;
    let mut segments = Vec::new();
    for tok in tokens {
        let text = tok.text(&scrubbed);
        match text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            ";" if depth == 0 => {
                if let Some(piece) = code.get(seg_start..tok.span.start) {
                    segments.push(piece.trim());
                }
                seg_start = tok.span.end;
            }
            _ if tok.kind == Kind::Newline && depth == 0 => {
                if let Some(piece) = code.get(seg_start..tok.span.start) {
                    segments.push(piece.trim());
                }
                seg_start = tok.span.end;
            }
            _ => {}
        }
    }
    if let Some(tail) = code.get(seg_start..) {
        segments.push(tail.trim());
    }
    let mut out = Vec::new();
    for seg in segments {
        if seg.is_empty() {
            continue;
        }
        let s = crate::imports::scrub_f_strings(seg);
        let (toks, _) = shiki_syntax::lex_recovering(&s);
        let first = toks
            .into_iter()
            .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof));
        if first.is_some_and(|t| t.text(&s) == "let") {
            out.push(seg.to_owned());
        }
    }
    out
}

struct TypeWrapper {
    source: String,
    expr_start: usize,
    expr_end: usize,
    paren_start: usize,
    paren_end: usize,
    val_start: usize,
    val_end: usize,
}

fn build_repl_type_wrapper(decls: &[String], stmts: &[String], expr: &str) -> TypeWrapper {
    let mut source = String::new();
    for d in decls {
        source.push_str(d);
        source.push('\n');
    }
    source.push_str("fn __shiki_repl_eval() effects { Console } {\n");
    for s in stmts {
        source.push_str("  ");
        source.push_str(s);
        source.push('\n');
    }
    source.push_str("  let __shiki_repl_val = ");
    let paren_start = source.len();
    source.push_str("(\n");
    let expr_start = source.len();
    source.push_str(expr);
    let expr_end = source.len();
    source.push_str("\n  )");
    let paren_end = source.len();
    source.push_str("\n  let _ = ");
    let val_start = source.len();
    source.push_str("__shiki_repl_val");
    let val_end = source.len();
    source.push_str("\n}\n");
    TypeWrapper {
        source,
        expr_start,
        expr_end,
        paren_start,
        paren_end,
        val_start,
        val_end,
    }
}

/// Wrap non-declaration REPL inputs directly in a function body (not inside
/// parentheses) so `let` bindings and multi-statement blocks parse cleanly for
/// Stage B `requires-stage2` detection.
fn build_repl_body_wrapper(decls: &[String], stmts: &[String], code: &str) -> String {
    let mut source = String::new();
    for d in decls {
        source.push_str(d);
        source.push('\n');
    }
    source.push_str("fn __shiki_repl_eval() effects { Console } {\n");
    for s in stmts {
        source.push_str("  ");
        source.push_str(s);
        source.push('\n');
    }
    source.push_str("  ");
    source.push_str(code);
    source.push_str("\n  ()\n}\n");
    source
}

fn stage2_type_query(decls: &[String], stmts: &[String], expr: &str) -> Result<String, String> {
    let w = build_repl_type_wrapper(decls, stmts, expr);
    let req = AnalysisRequest {
        document_version: 1,
        graph_generation: 1,
        modules: vec![AnalysisModuleInput {
            key: "@".into(),
            path: "<repl>".into(),
            source: w.source,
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
    if let Some(d) = resp.diagnostics.iter().find(|d| d.severity == "error") {
        return Err(format!("error[{}]: {}", d.code, d.message));
    }
    // Only match exact whole-expression spans (never an arbitrary sub-expression span).
    for (s, e) in [
        (w.expr_start, w.expr_end),
        (w.paren_start, w.paren_end),
        (w.val_start, w.val_end),
    ] {
        if let Some(found) = resp
            .types
            .iter()
            .find(|t| t.span.file == 0 && t.span.start == s && t.span.end == e)
        {
            return Ok(found.ty.clone());
        }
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
        build_repl_body_wrapper(decls, stmts, code)
    };
    let inputs = vec![("@".to_owned(), wrapped.clone())];
    if let Some(reason) = crate::stage2_detect::stage_a_requires_stage2_source(&wrapped) {
        return Err(format!(
            "error[SHK-B001]: `shiki repl` does not support packages requiring Stage 2 ({reason}) yet"
        ));
    }
    if let Some(reason) =
        crate::stage2_detect::stage0_only_reason(code, crate::stage2_detect::Guidance::Syntax)
    {
        return Err(format!(
            "error[SHK-B001]: `shiki repl` evaluation does not support Stage 2 syntax ({reason}) yet"
        ));
    }
    if crate::stage2_detect::stage_a_package_candidate(&inputs) {
        match stage2_query::query_requires_stage2(&inputs) {
            Ok(Some(reason)) => {
                return Err(format!(
                    "error[SHK-B001]: `shiki repl` does not support packages requiring Stage 2 ({reason}) yet"
                ));
            }
            Ok(None) => {}
            Err(err) => {
                return Err(format!(
                    "error[SHK-B001]: `shiki repl` Stage 2 check failed ({err}); refusing to fall back to Stage 0"
                ));
            }
        }
    }
    // Fail closed if the wrapped snippet does not parse under Stage 0: never
    // silently bypass Stage 2 when the wrapper cannot be analyzed by Stage 0.
    if shiki_syntax::parse_syntax(&crate::host_source::seed_text(&wrapped)).is_err() {
        let req = AnalysisRequest {
            document_version: 1,
            graph_generation: 1,
            modules: vec![AnalysisModuleInput {
                key: "@".into(),
                path: "<repl>".into(),
                source: wrapped,
            }],
        };
        match stage2_query::query_analysis(&req) {
            Ok(resp) => {
                if let Some(d) = resp
                    .diagnostics
                    .iter()
                    .find(|d| matches!(d.code.as_str(), "SHK-P001" | "SHK-L001" | "SHK-L002"))
                {
                    return Err(format!("error[{}]: {}", d.code, d.message));
                }
                return Err(
                    "error[SHK-B001]: `shiki repl` evaluation does not support this Stage 2 construct yet"
                        .into(),
                );
            }
            Err(err) => {
                return Err(format!(
                    "error[SHK-B001]: `shiki repl` Stage 2 check failed ({err}); refusing to fall back to Stage 0"
                ));
            }
        }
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
                        build_repl_type_wrapper(&decls, &stmts, expr).source,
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
            Ok(Some(v)) => {
                println!("{v}");
                if query.is_none() {
                    if is_top_level_decl(code) {
                        decls.push(code.to_owned());
                    } else {
                        stmts.extend(extract_accepted_let_stmts(code));
                    }
                }
            }
            Ok(None) => {
                if query.is_none() {
                    if is_top_level_decl(code) {
                        decls.push(code.to_owned());
                    } else {
                        stmts.extend(extract_accepted_let_stmts(code));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_accepted_let_bindings_from_multi_statement_lines() {
        assert_eq!(
            extract_accepted_let_stmts("let x = 41; x + 1"),
            vec!["let x = 41"]
        );
        assert_eq!(
            extract_accepted_let_stmts("let a = 1; let b = { let inner = 2; inner }; a + b"),
            vec!["let a = 1", "let b = { let inner = 2; inner }"]
        );
        assert!(extract_accepted_let_stmts("println(1)").is_empty());
    }

    #[test]
    fn recognizes_extended_top_level_decl_keywords() {
        for kw in ["extern", "ghost", "lemma", "proof", "generator"] {
            assert!(is_top_level_decl(&format!("{kw} fn f() {{}}")), "{kw}");
        }
    }

    #[test]
    fn type_wrapper_isolates_trailing_line_comments_and_declares_console() {
        let w = build_repl_type_wrapper(&[], &[], "[1, ..[2]] // note");
        assert!(w.source.contains("effects { Console }"));
        assert!(w.source[w.expr_end..w.paren_end].starts_with('\n'));
        assert_eq!(&w.source[w.val_start..w.val_end], "__shiki_repl_val");
    }
}
