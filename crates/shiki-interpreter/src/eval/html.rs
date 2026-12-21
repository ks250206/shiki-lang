//! Interpreter fast path for std.html.render. Keep the order of validation
//! and UTF-8 byte budgets in sync with shiki-syntax/std/html.shiki.
use super::{Fallible, Literal, Span, Value};

pub(super) fn render(args: &[Value], span: Span) -> Fallible<Value> {
    let [
        Value::Lit(Literal::String(template)),
        Value::Array(values, _),
    ] = args
    else {
        unreachable!("checked std.html.render")
    };
    let (tag, text) = match interpolate(template, values) {
        Ok(output) => ("Ok", output.into()),
        Err(message) => ("Err", message.into()),
    };
    Value::wrap(tag, Value::Lit(Literal::String(text)), span)
}

fn interpolate(template: &str, values: &[Value]) -> Result<String, &'static str> {
    if template.len() > 65536 || values.len() > 256 {
        return Err("template too large");
    }
    let mut parts = template.split("{}");
    if parts.clone().count() != values.len() + 1 {
        return Err("template argument count");
    }
    let mut output = String::with_capacity(template.len());
    output.push_str(parts.next().unwrap());
    for (value, part) in values.iter().zip(parts) {
        let Value::Lit(Literal::String(text)) = value else {
            unreachable!("checked template argument")
        };
        if text.len() > 131072 {
            return Err("template argument too large");
        }
        // Only ASCII delimiters split runs, so the slices are UTF-8.
        let mut start = 0;
        for (i, byte) in text.bytes().enumerate() {
            let escaped = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                b'\'' => "&#39;",
                _ => continue,
            };
            output.push_str(&text[start..i]);
            output.push_str(escaped);
            start = i + 1;
        }
        output.push_str(&text[start..]);
        output.push_str(part);
        if output.len() > 524288 {
            return Err("template output too large");
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Lit(Literal::String(s.into()))
    }

    #[test]
    fn only_interpolated_text_is_escaped_once() {
        assert_eq!(
            interpolate("🍀<b>{}{}</b>", &[text("<&>\"'"), text("式{}&lt;")]).unwrap(),
            "🍀<b>&lt;&amp;&gt;&quot;&#39;式{}&amp;lt;</b>"
        );
        assert_eq!(interpolate("", &[]).unwrap(), "");
    }

    #[test]
    fn byte_limits_and_error_order_match_std_html() {
        let large = text(&"é".repeat(65537));
        assert_eq!(
            interpolate("", std::slice::from_ref(&large)),
            Err("template argument count")
        );
        assert_eq!(
            interpolate("{}", &[large]),
            Err("template argument too large")
        );
        assert_eq!(
            interpolate(&"é".repeat(32769), &[]),
            Err("template too large")
        );
        assert_eq!(
            interpolate("", &vec![text(""); 257]),
            Err("template too large")
        );
        let value = text(&"<".repeat(131072));
        assert_eq!(
            interpolate("{}", std::slice::from_ref(&value))
                .unwrap()
                .len(),
            524288
        );
        assert_eq!(
            interpolate("{}!", &[value]),
            Err("template output too large")
        );
    }
}
