//! Interpreter fast path for std.html.render. Keep the order of validation
//! and UTF-8 byte budgets in sync with shiki-syntax/std/html.shiki.
use super::{Diagnostic, Fallible, Globals, Literal, Span, Value};
use crate::{Ty, host::Control};

pub(super) const RENDER: &str = "std::html::render";

/// Local modules take precedence over the bundled fallback. Check the
/// entire module (including escape) once, before starting any workers.
pub(super) fn bundled_render(globals: &Globals<'_>, sources: &[(String, String)]) -> Option<Span> {
    let sig = globals.functions.get(RENDER)?;
    let span = sig.function.name.span;
    let (_, source) = sources.get(span.file)?;
    if source != shiki_syntax::standard_module("std.html")?
        || !matches!(&sig.params[..], [Ty::String, Ty::Array(t)] if **t == Ty::String)
        || !matches!(&sig.result, Ty::Result(ok, err) if **ok == Ty::String && **err == Ty::String)
    {
        return None;
    }
    Some(span)
}

pub(super) fn render(args: &[Value], span: Span, control: &Control) -> Option<Fallible<Value>> {
    let [
        Value::Lit(Literal::String(template)),
        Value::Array(values, _),
    ] = args
    else {
        return None;
    };
    if control.cancelled() {
        return Some(Err(Diagnostic::new("SHK-R009", span, "task cancelled")));
    }
    let (tag, text) = match interpolate(template, values)? {
        Ok(output) => ("Ok", output.into()),
        Err(message) => ("Err", message.into()),
    };
    Some(Value::wrap(tag, Value::Lit(Literal::String(text)), span))
}

fn interpolate(template: &str, values: &[Value]) -> Option<Result<String, &'static str>> {
    if template.len() > 65536 || values.len() > 256 {
        return Some(Err("template too large"));
    }
    let mut parts = template.split("{}");
    if parts.clone().count() != values.len() + 1 {
        return Some(Err("template argument count"));
    }
    let mut output = String::with_capacity(template.len());
    output.push_str(parts.next().unwrap());
    for (value, part) in values.iter().zip(parts) {
        let Value::Lit(Literal::String(text)) = value else {
            return None;
        };
        if text.len() > 131072 {
            return Some(Err("template argument too large"));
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
            return Some(Err("template output too large"));
        }
    }
    Some(Ok(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interpolate(template: &str, values: &[Value]) -> Result<String, &'static str> {
        super::interpolate(template, values).expect("valid template arguments")
    }

    fn text(s: &str) -> Value {
        Value::Lit(Literal::String(s.into()))
    }

    #[test]
    fn bundled_renderer_runs_in_task_groups() {
        let entry = r#"import std.html
async fn row(value: String) -> Result[String, String] effects { Async } {
  html.render("<b>{}</b>", [value])
}
async fn main() effects { Async, Console } {
  let rows = await Task.join(row("A&B"), row("日<"))
  println(rows[0].unwrap_or("error"))
  println(rows[1].unwrap_or("error"))
}"#;
        let program =
            shiki_syntax::load(entry, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
        let checked = crate::check(&program).unwrap();
        let sources = [
            ("main.shiki".into(), entry.into()),
            (
                "std/html.shiki".into(),
                shiki_syntax::standard_module("std.html").unwrap().into(),
            ),
        ];
        assert!(bundled_render(&checked.globals, &sources).is_some());
        assert!(bundled_render(&checked.globals, &[]).is_none());
        let mut out = Vec::new();
        checked
            .run_cli_with_sources(&mut out, &crate::Policy::default(), &sources)
            .unwrap();
        assert_eq!(out, "<b>A&amp;B</b>\n<b>日&lt;</b>\n".as_bytes());
    }

    #[test]
    fn group_cancellation_and_mismatched_arguments() {
        use std::{
            sync::{Arc, OnceLock},
            time::Instant,
        };
        let stop = Arc::new(OnceLock::new());
        let mut control = Control::default();
        control
            .groups
            .push(crate::host::Scope::new(stop.clone(), 2));
        let span = Span::default();
        let args = [text("{}"), Value::array(vec![text("<")], span).unwrap()];
        assert_eq!(
            render(&args, span, &control).unwrap().unwrap().to_string(),
            "Ok(\"&lt;\")"
        );
        let int = Value::Lit(Literal::Int(7));
        assert!(render(std::slice::from_ref(&int), span, &control).is_none());
        assert!(
            render(
                &[text("{}"), Value::array(vec![int], span).unwrap()],
                span,
                &control
            )
            .is_none()
        );
        stop.set(Instant::now()).unwrap();
        let Some(Err(error)) = render(&args, span, &control) else {
            panic!("cancelled renderer returned a value")
        };
        assert_eq!(error.code, "SHK-R009");
        assert_eq!(error.message, "task cancelled");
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
