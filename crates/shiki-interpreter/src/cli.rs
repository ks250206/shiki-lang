//! Derive a finite CLI schema from checked, fully resolved record types.
//! Keep validation independent of clap so check works on every target.
#![cfg_attr(target_family = "wasm", allow(dead_code))]
use crate::{Ty, types::Globals, value::Value};
use shiki_syntax::{ArgAttrs, Diagnostic, Fallible, Literal, Program, Span};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct Command {
    pub record: String,
    pub name: String,
    pub version: Option<String>,
    pub about: String,
    pub fields: Vec<Field>,
    pub commands: Option<Subcommands>,
    pub needs_env: bool,
}

pub(crate) struct Subcommands {
    pub field: String,
    pub optional: bool,
    pub variants: Vec<(String, Command)>,
}

pub(crate) struct Field {
    pub key: String,
    pub attrs: ArgAttrs,
    pub optional: bool,
    pub many: bool,
    pub scalar: Scalar,
}

pub(crate) enum Scalar {
    Bool,
    Int,
    Float,
    Text,
    Choice(Vec<String>),
}

/// The name a user writes for a type or variant: no module prefix, and a
/// variant scoped to its enum (`Color@Red`, #183) is `Red`.
pub(crate) fn local(name: &str) -> &str {
    shiki_syntax::variant_name(name)
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    for c in shiki_syntax::variant_name(name).chars() {
        if c.is_ascii_uppercase() && !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        out.push(if c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
    }
    out
}

// Shell generators also receive these names. Never interpolate arbitrary
// annotation text (or documentation comments) into a completion script.
fn safe(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

impl Scalar {
    pub fn convert(&self, s: &str, span: Span) -> Result<Value, String> {
        Ok(Value::Lit(match self {
            Self::Text => Literal::String(s.to_owned().into()),
            Self::Int => Literal::Int(s.parse().map_err(|_| "expected Int")?),
            Self::Float => Literal::Float(
                s.parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .ok_or("expected finite F64")?,
            ),
            Self::Bool => Literal::Bool(s.parse().map_err(|_| "expected true or false")?),
            Self::Choice(tags) => {
                let tag = tags.iter().find(|t| local(t) == s).ok_or_else(|| {
                    format!(
                        "expected one of {}",
                        tags.iter().map(|t| local(t)).collect::<Vec<_>>().join(", ")
                    )
                })?;
                return Value::variant(tag, vec![], span).map_err(|d| d.message);
            }
        }))
    }
}

impl Field {
    pub fn flag(&self) -> bool {
        matches!(self.scalar, Scalar::Bool) && !self.attrs.positional
    }

    pub fn required(&self) -> bool {
        !self.optional
            && !self.many
            && !self.flag()
            && !self.attrs.count
            && self.attrs.env.is_none()
            && self.attrs.default.is_none()
    }
}

impl Command {
    pub fn derive(program: &Program, g: &Globals<'_>, ty: &Ty, site: Span) -> Fallible<Self> {
        // Bound both depth and total expansion, even if different variants
        // repeatedly reference the same child record.
        let mut budget = 1024;
        let mut command = Self::record(program, g, ty, site, 0, &mut budget)?;
        command
            .version
            .get_or_insert_with(|| env!("CARGO_PKG_VERSION").to_owned());
        Ok(command)
    }

    fn record(
        program: &Program,
        g: &Globals<'_>,
        ty: &Ty,
        site: Span,
        depth: usize,
        budget: &mut usize,
    ) -> Fallible<Self> {
        let fail = |s| Diagnostic::new("SHK-T011", site, s);
        if depth > 16 || *budget == 0 {
            return Err(fail(
                "CLI commands must be finite, at most 16 levels and 1024 fields",
            ));
        }
        let Ty::Named(name, args) = ty else {
            return Err(fail("Cli.parse expects a concrete struct"));
        };
        let record = program
            .structs
            .iter()
            .find(|s| s.name.text == *name)
            .filter(|s| args.is_empty() && !s.affine && !g.guarded(name))
            .ok_or_else(|| fail("Cli.parse expects a plain non-generic struct"))?;
        let mut spec = Command {
            record: name.clone(),
            name: record.cli.name.clone().unwrap_or_else(|| kebab(name)),
            version: record.cli.version.clone(),
            about: record.cli.about.clone(),
            ..Default::default()
        };
        if !safe(&spec.name)
            || spec
                .version
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.contains(char::is_control))
        {
            return Err(fail("invalid CLI command name or version"));
        }
        let mut longs = HashSet::from(["help".to_string(), "version".into(), "completions".into()]);
        let mut shorts = HashSet::from(["h".to_string(), "V".into()]);
        let mut optional_position = false;
        let mut trailing = false;
        for (key, _) in &record.fields {
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| fail("CLI command exceeds 1024 fields"))?;
            let fail = |s| Diagnostic::new("SHK-T011", key.span, s);
            if !safe(&key.text) {
                return Err(fail("CLI fields require ASCII identifiers"));
            }
            let raw = g.field(
                name,
                &shiki_syntax::Name {
                    span: site,
                    ..key.clone()
                },
            )?;
            let mut attrs = record.cli.args.get(&key.text).cloned().unwrap_or_default();
            let (ty, optional, many) = match raw {
                Ty::Option(t) => (t.as_ref(), true, false),
                Ty::Array(t) => (t.as_ref(), false, true),
                _ => (raw, false, false),
            };
            let variants = || {
                if let Ty::Named(owner, params) = ty
                    && params.is_empty()
                    && !g.affine.contains(owner)
                    && let Some(tags) = g.enums.get(owner)
                    && !tags.is_empty()
                    && tags.iter().all(|tag| safe(local(tag)))
                {
                    return Ok(tags);
                }
                Err(fail("expected a nonempty CLI enum with ASCII variants"))
            };
            if attrs.subcommand {
                if spec.commands.is_some()
                    || many
                    || attrs.positional
                    || attrs.count
                    || attrs.env.is_some()
                    || attrs.default.is_some()
                    || attrs.short.is_some()
                    || attrs.long.is_some()
                {
                    return Err(fail(
                        "expected a single @arg(subcommand) enum field without other options",
                    ));
                }
                let mut names = HashSet::new();
                let mut children = vec![];
                for tag in variants()? {
                    *budget = budget
                        .checked_sub(1)
                        .ok_or_else(|| fail("CLI command exceeds 1024 fields"))?;
                    let mut child = match g.variants[tag].1.as_slice() {
                        [] => Command::default(),
                        [child] => Self::record(program, g, child, site, depth + 1, budget)?,
                        _ => return Err(fail("a subcommand takes zero or one record")),
                    };
                    child.name = kebab(tag);
                    if !safe(&child.name) || !names.insert(child.name.clone()) {
                        return Err(fail("invalid or duplicate CLI subcommand name"));
                    }
                    spec.needs_env |= child.needs_env;
                    children.push((tag.clone(), child));
                }
                spec.commands = Some(Subcommands {
                    field: key.text.clone(),
                    optional,
                    variants: children,
                });
                continue;
            }
            if attrs.positional {
                if attrs.short.is_some() || attrs.long.is_some() || attrs.count {
                    return Err(fail("a positional argument cannot have flags or count"));
                }
            } else if attrs.short.is_none() && attrs.long.is_none() {
                attrs.long = Some(kebab(&key.text));
            }
            if attrs.short.as_ref().is_some_and(|s| {
                s.len() != 1 || !s.as_bytes()[0].is_ascii_alphabetic() || !shorts.insert(s.clone())
            }) || attrs
                .long
                .as_ref()
                .is_some_and(|s| !safe(s) || !longs.insert(s.clone()))
            {
                return Err(fail("invalid, duplicate or reserved CLI flag"));
            }
            if attrs.count
                && (*ty != Ty::Int
                    || optional
                    || many
                    || attrs.default.is_some()
                    || attrs.env.is_some())
            {
                return Err(fail("count expects a plain Int flag"));
            }
            if let Some(key) = &attrs.env {
                if !safe(key) {
                    return Err(fail("invalid CLI environment key"));
                }
                spec.needs_env = true;
            }
            let scalar = match ty {
                Ty::Bool => Scalar::Bool,
                Ty::String => Scalar::Text,
                Ty::F64 => Scalar::Float,
                Ty::Int => Scalar::Int,
                _ => {
                    let tags = variants()?;
                    if tags.iter().any(|tag| !g.variants[tag].1.is_empty()) {
                        return Err(fail("CLI value enums may not have payloads"));
                    }
                    Scalar::Choice(tags.clone())
                }
            };
            if let Some(default) = &attrs.default {
                scalar
                    .convert(default, key.span)
                    .map_err(|_| fail("invalid CLI default for field type"))?;
            }
            let field = Field {
                key: key.text.clone(),
                attrs,
                optional,
                many,
                scalar,
            };
            if field.attrs.positional {
                if trailing || optional_position && field.required() {
                    return Err(fail(
                        "required positionals precede optional ones, and Array must be last",
                    ));
                }
                optional_position |= !field.required();
                trailing = many;
            }
            spec.fields.push(field);
        }
        Ok(spec)
    }
}
