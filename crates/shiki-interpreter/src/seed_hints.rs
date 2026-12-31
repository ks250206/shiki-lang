//! Clearer messages for errors of the frozen checker. The Stage 2 checker
//! (`compiler/infer.shiki`) writes the same text directly.
use shiki_syntax::{Diagnostic, Expr, ExprKind, Program, Struct, Type, suggest};

/// A name that other languages or the constructor use for a public method,
/// too far from it for the edit distance.
fn known_method(owner: &str, name: &str) -> Option<&'static str> {
    Some(match (owner, name) {
        ("Complex", "re") => "real",
        ("Complex", "im") => "imag",
        ("std::exact::Interval", "low") => "lower",
        ("std::exact::Interval", "high") => "upper",
        _ => return None,
    })
}

fn method_hint<'a>(owner: &str, name: &str, methods: impl IntoIterator<Item = &'a str>) -> String {
    known_method(owner, name).map_or_else(
        || suggest::did_you_mean(name, methods),
        |m| format!("; did you mean '{m}'?"),
    )
}

/// The first expression `pick` accepts, in any function of the program.
fn find<R>(program: &Program, mut pick: impl FnMut(&Expr) -> Option<R>) -> Option<R> {
    let mut found = None;
    for f in crate::method_checks::functions(program) {
        for root in std::iter::once(&f.body)
            .chain(&f.requires)
            .chain(&f.ensures)
            .chain(&f.decreases)
        {
            root.any(&mut |e| {
                found = pick(e);
                found.is_some()
            });
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn is_function(program: &Program, ty: &Type) -> bool {
    let mut ty = ty;
    for _ in 0..=program.aliases.len() {
        match ty {
            Type::Function(..) => return true,
            Type::Named(n, _) => match program.aliases.iter().find(|a| a.name.text == n.text) {
                Some(a) => ty = &a.target,
                None => return false,
            },
            _ => return false,
        }
    }
    false
}

/// `iv.low()` cannot mean a private field that holds no function. The failed
/// check leaves no type for the receiver, so name it only when one record
/// outside this module has such a field.
fn private_method(program: &Program, d: &Diagnostic, name: &str) -> Option<String> {
    find(program, |e| {
        matches!(&e.kind, ExprKind::Method(_, n, _)
            if n.text == name && program.origin(n.span) == d.span)
        .then_some(())
    })?;
    let owners: Vec<&Struct> = program
        .structs
        .iter()
        .filter(|s| {
            s.name.span.file != d.span.file
                && s.fields.iter().any(|(f, _)| f.text == name && !f.public)
        })
        .collect();
    if owners.iter().any(|s| {
        s.fields
            .iter()
            .any(|(f, ty)| f.text == name && is_function(program, ty))
    }) {
        return None;
    }
    let [owner] = owners[..] else {
        return Some(format!("no method '{name}'; the field '{name}' is private"));
    };
    let owner = owner.name.text.as_str();
    let methods = program
        .impls
        .iter()
        .filter(|i| i.target.text == owner && i.interface.is_none())
        .flat_map(|i| &i.methods)
        .filter(|m| m.name.public)
        .map(|m| m.name.text.as_str());
    Some(format!(
        "no method '{name}' on {}{}",
        owner.rsplit("::").next().unwrap_or(owner),
        method_hint(owner, name, methods)
    ))
}

pub(crate) fn explain(program: &Program, mut d: Diagnostic) -> Diagnostic {
    let quoted = |prefix: &str, suffix: &str| {
        d.message
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
            .map(str::to_owned)
    };
    if let Some(ty) = quoted("operator '.' is not defined for ", "")
        && ty.starts_with("Complex[")
        && let Some(field) = find(program, |e| match &e.kind {
            ExprKind::Field(_, n) if program.origin(n.span) == d.span => Some(n.text.clone()),
            _ => None,
        })
    {
        let hint = match field.as_str() {
            "re" | "real" => "call .real()",
            "im" | "imag" => "call .imag()",
            _ => "its parts are .real() and .imag()",
        };
        d.message = format!("{ty} has no field '{field}'; {hint}");
    } else if let Some(rest) = quoted("no method '", "")
        && let Some((name, ty)) = rest.split_once("' on ")
        && ty.starts_with("Complex[")
        && ty.ends_with(']')
    {
        d.message.push_str(&method_hint(
            "Complex",
            name,
            crate::prelude::COMPLEX_METHODS.iter().copied(),
        ));
    } else if d.code == "SHK-N004"
        && let Some(name) = quoted("field '", "' is private")
        && let Some(message) = private_method(program, &d, &name)
    {
        d.code = "SHK-N001";
        d.message = message;
    } else if d.code == "SHK-T007" {
        // The fields of a struct variant are a record `Payload@Metric`.
        for s in &program.structs {
            let name = s.name.text.rsplit("::").next().unwrap_or_default();
            if let Some((owner, _)) = name.split_once('@')
                && d.message.contains(name)
            {
                // Only the enum itself can take the missing attribute.
                let shown = if d.message.contains(" requires Eq; add @derive(Eq) to ") {
                    owner.to_owned()
                } else {
                    name.replace('@', ".")
                };
                d.message = d.message.replace(name, &shown);
            }
        }
    }
    d
}
