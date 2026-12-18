use shiki_syntax::Literal;

/// The ASCII spelling of `lexer.escape`.
pub fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if (' '..='~').contains(&c) && c != '\\' && c != '|' {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        }
    }
    out
}

pub fn describe_literal(value: Result<Literal, shiki_syntax::Diagnostic>) -> String {
    match value {
        Ok(Literal::Int(n)) => format!("int {n}"),
        Ok(Literal::Fixed(f)) => format!("fixed {} {f}", f.width().name()),
        Ok(Literal::Float(f)) => format!("float {}", f.to_bits()),
        Ok(Literal::Narrow(dtype, f)) => format!("narrow {dtype:?} {}", f.to_bits()),
        Ok(Literal::String(text)) => format!("string {}", escape(&text)),
        Ok(Literal::Char(c)) => format!("char {}", escape(&c.to_string())),
        Ok(Literal::Bool(b)) => format!("bool {b}"),
        Ok(other) => panic!("unexpected literal {other:?}"),
        Err(d) => format!(
            "error {} {} {} {}",
            d.code,
            d.span.start,
            d.span.end,
            escape(&d.message)
        ),
    }
}
