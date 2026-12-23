//! Byte prelude and Stage 0 name resolution (ADR 0342).
pub use crate::byte_storage::Dense;
pub(crate) use crate::byte_storage::{dense, run};
use crate::ir::intrinsic::Intrinsic as N;
use shiki_syntax::Span;
use std::sync::OnceLock;

// Validate and pack in one pass at the Array[Int] boundary. The view
// returned by a codec, or by to_array(), is already known to be valid.
pub(crate) fn checked_array(
    value: &crate::value::Value,
    span: Span,
) -> shiki_syntax::Fallible<crate::value::Value> {
    use crate::{array::Buffer, value::Value as V};
    let V::Array(xs, _) = value else {
        unreachable!("checked Array[Int]")
    };
    let raw = if matches!(xs, Buffer::Bytes(_)) {
        value.clone()
    } else {
        let mut data = Vec::with_capacity(xs.len());
        for i in 0..xs.len() {
            let Ok(b) = u8::try_from(xs.item(i).integer()) else {
                let message = V::Lit(shiki_syntax::Literal::String("byte outside 0..255".into()));
                return V::wrap("Err", message, span);
            };
            data.push(b);
        }
        dense(data)
    };
    let bytes = V::record("std::bytes::Bytes", [("raw".into(), raw)].into(), span)?;
    V::wrap("Ok", bytes, span)
}

pub fn intrinsic(name: &str) -> Option<N> {
    N::from_name(&format!(
        "dense.{}",
        name.strip_prefix("std::bytes::dense_")?
    ))
}
pub fn used(source: &str) -> bool {
    if !source.contains("Bytes") && !source.contains("ByteBuf") {
        return false;
    }
    let tokens = shiki_syntax::lex_recovering(source).0;
    let terms: Vec<_> = tokens
        .iter()
        .filter(|t| {
            !matches!(
                t.kind,
                shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
            )
        })
        .map(|t| t.text(source))
        .collect();
    if terms.starts_with(&["module", "std", ".", "bytes"]) {
        return false;
    }
    terms.iter().enumerate().any(|(i, &word)| {
        word == "ByteBuf"
            || word == "Bytes"
                && (terms.get(i + 1) != Some(&".")
                    || matches!(terms.get(i + 2), Some(&"from_array" | &"empty" | &"filled"))
                    || terms.get(i + 2) == Some(&"from_utf8") && !source.starts_with("module std."))
    })
}

/// A transitive dependency on std.bytes (e.g. via std.hash) must not
/// switch unrelated programs to reachability-based Core lowering.
pub(crate) fn has_user_values(checked: &crate::Checked<'_>) -> bool {
    use crate::Ty;
    fn contains_bytes(ty: &Ty) -> bool {
        match ty {
            Ty::Named(name, args) => {
                // Shadowed declarations also bring in the hidden module.
                // Its unused host leaves stay out of user roots.
                matches!(name.rsplit("::").next(), Some("Bytes" | "ByteBuf"))
                    || args.iter().any(contains_bytes)
            }
            Ty::Array(t) | Ty::Option(t) | Ty::Iterator(t) | Ty::Slice(t) => contains_bytes(t),
            Ty::Result(a, b) | Ty::Map(a, b) => contains_bytes(a) || contains_bytes(b),
            Ty::Function(ps, r, _) => contains_bytes(r) || ps.iter().any(contains_bytes),
            _ => false,
        }
    }
    if !checked
        .program
        .structs
        .iter()
        .any(|s| s.name.text == "std::bytes::Bytes")
    {
        return false;
    }
    let standard: std::collections::HashSet<_> = checked
        .program
        .functions
        .iter()
        .filter(|f| f.name.text.starts_with("std::"))
        .map(|f| f.name.span.file)
        .collect();
    checked
        .types
        .iter()
        .any(|(span, ty)| !standard.contains(&span.file) && contains_bytes(ty))
}

/// The self-hosted compiler links only the byte types, independently of
/// the Edition 2026 codecs and of provider selection.
pub fn prelude() -> &'static str {
    static SOURCE: OnceLock<String> = OnceLock::new();
    SOURCE.get_or_init(|| {
        let (_, body) = crate::standard_module(MODULE)
            .unwrap()
            .split_once("// ADR 0342. Shared byte prelude.")
            .unwrap();
        // `Bytes.from_utf8` is the spelling of programs and `from_text` the
        // one `std.bytes` declares. Both are callable.
        let text = "pub fn from_text(s: String) -> Bytes { from_string(s) }";
        assert!(body.contains(text), "std.bytes lacks {text}");
        let both = format!("{text}\n  {}", text.replace("from_text", "from_utf8"));
        format!("module std.octets\n{}", body.replace(text, &both))
    })
}
pub const MODULE: &str = "std.bytes";

/// Qualify unresolved names only. The linker has already qualified user
/// types (including selected imports), and never sees a synthetic import.
pub fn install(program: &mut shiki_syntax::Program, sources: &[(String, String)]) {
    use shiki_syntax::{Callee, ExprKind as E, Name, Type};
    use std::collections::HashMap;
    // Entry declarations can retain a plain name. Selected imports and
    // dependencies have already been qualified by the linker.
    let mut bindings = HashMap::new();
    for decl in program.type_names() {
        let short = decl.text.rsplit("::").next().unwrap();
        if matches!(short, "Bytes" | "ByteBuf") {
            bindings.insert((decl.span.file, short.to_owned()), decl.text.clone());
        }
    }
    for (file, (_, source)) in sources.iter().enumerate() {
        if !source.contains("import") || !used(source) {
            continue;
        }
        if let Ok(parsed) = shiki_syntax::parse_syntax(source) {
            for import in parsed.imports {
                for name in import.names {
                    if matches!(name.text.as_str(), "Bytes" | "ByteBuf") {
                        let full = format!("{}::{}", import.path.replace('.', "::"), name.text);
                        bindings.insert((file, name.text), full);
                    }
                }
            }
        }
    }
    let resolve = |file: usize, name: &str| {
        bindings
            .get(&(file, name.to_owned()))
            .cloned()
            .unwrap_or_else(|| format!("std::bytes::{name}"))
    };
    fn qualify(t: &mut Type, resolve: &impl Fn(usize, &str) -> String) {
        match t {
            Type::Named(n, args) => {
                if matches!(n.text.as_str(), "Bytes" | "ByteBuf") {
                    n.text = resolve(n.span.file, &n.text);
                }
                args.iter_mut().for_each(|a| qualify(a, resolve));
            }
            Type::Function(ps, r, _) => {
                ps.iter_mut().for_each(|a| qualify(a, resolve));
                qualify(r, resolve);
            }
            Type::Tensor(_, args, _) => args.iter_mut().for_each(|a| qualify(a, resolve)),
            _ => {}
        }
    }
    crate::simd::visit_types_mut(program, &mut |t| qualify(t, &resolve));
    let mut ambiguous = false;
    for f in crate::simd::all_functions_mut(program) {
        crate::simd::walk(&mut f.body, &mut |e| {
            // Retain the field evaluation order of old image literals.
            if let E::Struct(n, fields) = &mut e.kind
                && n.text == "std::image::Image"
                && fields.len() == 3
                && fields
                    .iter()
                    .all(|(k, _)| matches!(k.text.as_str(), "width" | "height" | "pixels"))
            {
                let mut function = n.clone();
                function.name.text = "std::image::from_rgb_fields".into();
                n.name.text = "std::image::RgbFields".into();
                let record = shiki_syntax::Expr {
                    span: n.span,
                    kind: E::Struct(n.clone(), std::mem::take(fields)),
                };
                e.kind = E::Call(function, vec![record]);
            }
            if let E::Method(owner, m, args) = &mut e.kind
                && let E::Var(receiver) = &owner.kind
                && let Some(target) = match receiver.text.as_str() {
                    "ByteBuf"
                        if resolve(m.span.file, "ByteBuf") == "std::bytes::ByteBuf"
                            && matches!(
                                m.text.as_str(),
                                "new" | "with_capacity" | "from_bytes"
                            ) =>
                    {
                        Some(format!("std::bytes::ByteBuf@{}", m.text))
                    }
                    // Qualified calls are already linked, independently of
                    // a local type or selected import named Bytes.
                    "std::bytes::Bytes" if m.text == "from_utf8" => {
                        ambiguous = true;
                        Some("std::bytes::Bytes@from_text".into())
                    }
                    _ => None,
                }
            {
                let name = Name {
                    text: target,
                    public: false,
                    span: Span {
                        end: m.span.end,
                        ..owner.span
                    },
                };
                e.kind = E::Call(
                    Callee {
                        name,
                        type_args: vec![],
                    },
                    std::mem::take(args),
                );
            }
            if let E::Call(n, _) = &mut e.kind {
                let file = n.span.file;
                if n.text == "ByteBuf@from_bytes" {
                    n.name.text = format!("{}@from_bytes", resolve(file, "ByteBuf"));
                }
                if let Some(m) = n.text.strip_prefix("Bytes.") {
                    let ty = resolve(file, "Bytes");
                    if ty != "std::bytes::Bytes" && m.starts_with(char::is_lowercase)
                        || matches!(m, "empty" | "filled" | "from_array")
                    {
                        n.name.text = format!("{ty}@{m}");
                    } else if m == "from_utf8" && !sources[file].1.starts_with("module std.") {
                        ambiguous = true;
                        n.name.text = "std::bytes::Bytes@from_text".into();
                    }
                }
            }
        });
    }
    // The original Edition 2026 leaf has the inverse signature. Resolve
    // only an Array[Int] or empty array mismatch at this exact argument, including locals.
    // The seed can stop at the first error in a compound expression.
    // Retry only after permanently resolving at least one more call.
    while ambiguous {
        ambiguous = false;
        let errors = crate::diagnostics(program);
        for f in crate::simd::all_functions_mut(program) {
            crate::simd::walk(&mut f.body, &mut |e| {
                if let E::Call(n, args) = &mut e.kind
                    && n.text == "std::bytes::Bytes@from_text"
                    && let [arg] = &args[..]
                    && errors.iter().any(|d| {
                        d.span == arg.span
                            && matches!(
                                d.message.as_str(),
                                "expected String, found Array[Int]"
                                    | "expected String, found Array[_]"
                            )
                    })
                {
                    n.name.text = "Bytes.from_utf8".into();
                    ambiguous = true;
                }
            });
        }
    }
}
