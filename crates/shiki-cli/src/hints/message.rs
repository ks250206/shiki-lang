//! The hints that need only the source and the message. The comparison of
//! both front ends (`tests/selfhost_check.rs`) includes this file, too.
use shiki_syntax::Diagnostic;

/// Completes an error of the parser or the checker about `source`.
pub(crate) fn enrich(source: &str, d: &mut Diagnostic) {
    match d.code {
        "SHK-P001" if !d.message.contains("..<") && bare_range(source, d.span.start) => {
            d.message
                .push_str("; write a range as `0..<5` (half-open) or `0..=5` (inclusive)");
        }
        // One table has the fields and the methods, so that `x.f(...)` can
        // call a field of a function type (ADR 0294).
        "SHK-T007" => {
            let name = d
                .message
                .strip_prefix('\'')
                .and_then(|m| m.split_once("' is already a field of "))
                .filter(|(_, owner)| !owner.contains(';'))
                .map(|(name, _)| name.to_owned());
            if let Some(name) = name {
                d.message.push_str(&format!(
                    "; a field and a method cannot share a name, so rename one of them, such as the method to 'with_{name}'"
                ));
            }
        }
        _ => {}
    }
}

/// Whether `..` at `at` stands between two operands. `a ..b`, with a space
/// only on its left, is a spread or a rest pattern after a missing comma.
pub(crate) fn bare_range(source: &str, at: usize) -> bool {
    let (Some(left), Some(right)) = (
        source.get(..at),
        source.get(at..).and_then(|s| s.strip_prefix("..")),
    ) else {
        return false;
    };
    let operand = |c: char| c == '_' || c == '"' || c == '\'' || c.is_alphanumeric();
    let (before, after) = (
        left.trim_end_matches([' ', '\t']),
        right.trim_start_matches([' ', '\t']),
    );
    before.ends_with(|c| operand(c) || c == ')' || c == ']')
        && after.starts_with(|c| operand(c) || c == '(' || c == '-')
        && (before.len() == left.len() || after.len() != right.len())
}
