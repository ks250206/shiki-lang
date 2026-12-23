//! Refinements inside other refinements (ADR 0364, section 3, T4, #677).
//!
//! A generated module uses the refined type wherever the WIT names it. Only a
//! declaration of `wit_types` can contain something else, such as a plain
//! `U8` for `type percent = u8`. The rows of the WIT resolve that alias, so
//! the linker accepts the `U8`, and the rule of `Percent` would never run.
//! This compares those declarations with the names in the WIT. It does not
//! depend on functions, because an export can use such a type too.
use super::{Item, Outline, Problem, Ref, Schema, Shape};
use shiki_interpreter::wit_schema::{
    Body, Definition, Named, Spelling, case_name, ident, type_name,
};
use std::collections::HashSet;

/// `problems` of the linker must be empty. `items` are all imported ones.
pub fn check<'a>(
    schema: &Schema,
    items: impl Iterator<Item = &'a Item>,
    outline: &Outline<'_>,
) -> Vec<Problem> {
    let mut problems = Vec::new();
    if outline.refined.is_empty() {
        return problems;
    }
    let mut walk = Walk {
        schema,
        outline,
        seen: HashSet::new(),
        problems: Vec::new(),
    };
    let mut replaced = HashSet::new();
    for named in items.flat_map(|item| schema.imported_types(item)) {
        let origin = schema.origin(named);
        if !replaced.insert(origin) {
            continue;
        }
        let definition = schema.definition(origin);
        let name = type_name(&definition.name);
        if let Some(ty) = outline.refined.get(name.as_str()) {
            let at = format!(
                "type {name} of wit_types for WIT type '{}'",
                definition.name
            );
            walk.body(&at, *ty, &definition);
            let located = |m| Problem::wit(definition.location.clone(), m);
            problems.extend(walk.problems.drain(..).map(located));
        }
    }
    problems
}

struct Walk<'a> {
    schema: &'a Schema,
    outline: &'a Outline<'a>,
    /// Types can share parts many times, and each difference is one message.
    seen: HashSet<(Ref<'a>, Named)>,
    problems: Vec<String>,
}

impl<'a> Walk<'a> {
    fn shape(&self, ty: Ref<'a>) -> Option<&'a Shape<'a>> {
        match ty {
            Ref::Id(id) => Some(&self.outline.types[id].shape),
            Ref::Atom(_) => None,
        }
    }

    /// The base type of a newtype.
    fn inner(&self, ty: Ref<'a>) -> Option<Ref<'a>> {
        match self.shape(ty)? {
            Shape::Record { fields, .. } => match fields.as_slice() {
                [("@inner", _, inner)] => Some(*inner),
                _ => None,
            },
            _ => None,
        }
    }

    /// The type below every newtype. A recursive one never ends.
    fn base(&self, mut ty: Ref<'a>) -> Ref<'a> {
        for _ in 0..self.outline.types.len() {
            match self.inner(ty) {
                Some(inner) => ty = inner,
                None => break,
            }
        }
        ty
    }

    /// The type that stands for a definition, if `wit_types` declares it.
    fn required(&self, definition: &Definition) -> Option<Ref<'a>> {
        let name = type_name(&definition.name);
        self.outline.refined.get(name.as_str()).copied()
    }

    /// Whether every value of `ty` passes the checks of `required`. A newtype
    /// of the required type adds a rule and keeps the others.
    fn keeps(&self, mut ty: Ref<'a>, required: Ref<'a>) -> bool {
        for _ in 0..=self.outline.types.len() {
            // The name of flags is that of their enum.
            let flags = matches!(self.shape(ty), Some(Shape::Structural("enumset", parts)) if parts[0] == required);
            if ty == required || flags {
                return true;
            }
            match self.inner(ty) {
                Some(inner) => ty = inner,
                None => break,
            }
        }
        false
    }

    fn ty(&mut self, at: &str, ty: Ref<'a>, wit: &Spelling) {
        let Spelling::Named(named) = wit else {
            return self.structure(at, ty, wit);
        };
        let origin = self.schema.origin(*named);
        let definition = self.schema.definition(origin);
        if let Some(required) = self.required(&definition) {
            // The declaration of the required type has its own turn.
            if !self.keeps(ty, required) {
                self.dropped(at, ty, &definition, required);
            }
        } else if self.seen.insert((ty, origin)) {
            self.body(at, ty, &definition);
        }
    }

    fn dropped(&mut self, at: &str, ty: Ref<'a>, wit: &Definition, required: Ref<'a>) {
        self.problems.push(format!(
            "{at}: Shiki type {} drops the refinement of WIT type '{}'; use {}",
            self.outline.show(ty),
            wit.name,
            self.outline.show(required)
        ));
    }

    /// `ty` has no part for `wit`, so nothing checks what `wit` contains.
    fn lost(&mut self, at: &str, ty: Ref<'a>, wit: &Spelling) {
        let mut seen = HashSet::new();
        let mut stack = vec![wit.clone()];
        while let Some(wit) = stack.pop() {
            let Spelling::Named(named) = wit else {
                stack.extend(wit.parts().into_iter().cloned());
                continue;
            };
            let origin = self.schema.origin(named);
            if !seen.insert(origin) {
                continue;
            }
            let definition = self.schema.definition(origin);
            if let Some(required) = self.required(&definition) {
                return self.dropped(at, ty, &definition, required);
            }
            stack.extend(definition.body.parts().into_iter().cloned());
        }
    }

    fn body(&mut self, at: &str, ty: Ref<'a>, wit: &Definition) {
        match &wit.body {
            Body::Alias(wit) => self.structure(at, ty, wit),
            Body::Record(items) => self.record(at, ty, &wit.name, items),
            Body::Variant(items) => {
                let ty = self.base(ty);
                let own = match self.shape(ty) {
                    Some(Shape::Enum { name, cases, .. }) => Some((*name, cases)),
                    _ => None,
                };
                for (case, wit) in items {
                    let Some(wit) = wit else { continue };
                    let tag = case_name(case);
                    let found = own.and_then(|(name, cases)| {
                        let (_, types) = cases.iter().find(|(own, _)| *own == tag)?;
                        Some((name, types.as_slice()))
                    });
                    match found {
                        Some((name, [ty])) => {
                            self.ty(&format!("{at}, case '{name}.{tag}'"), *ty, wit)
                        }
                        Some((name, types)) => {
                            self.tuple(&format!("{at}, case '{name}.{tag}'"), ty, types, wit);
                        }
                        None => self.lost(at, ty, wit),
                    }
                }
            }
            Body::Enum(_) | Body::Flags(_) | Body::Resource => {}
        }
    }

    fn record(&mut self, at: &str, mut ty: Ref<'a>, wit: &str, items: &[(String, Spelling)]) {
        // A newtype is its base type, or the record of ADR 0330.
        for _ in 0..self.outline.types.len() {
            let Some(inner) = self.inner(ty) else { break };
            if let ([(key, item)], Some(Shape::Record { name, .. })) = (items, self.shape(ty))
                && key == "value"
                && type_name(wit) == *name
            {
                return self.ty(&format!("{at}, value of {name}"), inner, item);
            }
            ty = inner;
        }
        let own = match self.shape(ty) {
            Some(Shape::Record { name, fields, .. }) => Some((*name, fields)),
            _ => None,
        };
        for (key, item) in items {
            let key = ident(key);
            let found = own.and_then(|(name, fields)| {
                let (_, _, ty) = fields.iter().find(|(own, ..)| *own == key)?;
                Some((name, *ty))
            });
            match found {
                Some((name, ty)) => self.ty(&format!("{at}, field '{name}.{key}'"), ty, item),
                None => self.lost(at, ty, item),
            }
        }
    }

    /// A type without a name in the WIT.
    fn structure(&mut self, at: &str, ty: Ref<'a>, wit: &Spelling) {
        if matches!(wit, Spelling::Primitive(_)) {
            return;
        }
        let ty = self.base(ty);
        let Some(Shape::Structural(kind, parts)) = self.shape(ty) else {
            return self.lost(at, ty, wit);
        };
        match (*kind, parts.as_slice(), wit) {
            ("list" | "set", [part], Spelling::List(item)) => self.ty(at, *part, item),
            ("map", parts, Spelling::List(entry)) => self.tuple(at, ty, parts, entry),
            ("option", [part], Spelling::Option(item)) => self.ty(at, *part, item),
            ("result", [ok, err], Spelling::Result(some, other)) => {
                if let Some(wit) = some {
                    self.ty(&format!("{at}, ok value"), *ok, wit);
                }
                if let Some(wit) = other {
                    self.ty(&format!("{at}, error value"), *err, wit);
                }
            }
            ("tuple", parts, Spelling::Tuple(_)) => self.tuple(at, ty, parts, wit),
            _ => self.lost(at, ty, wit),
        }
    }

    /// The parts of `ty` are the elements of one tuple, which can have a name.
    fn tuple(&mut self, at: &str, ty: Ref<'a>, parts: &[Ref<'a>], wit: &Spelling) {
        let mut items = wit.clone();
        if let Spelling::Named(named) = wit {
            let definition = self.schema.definition(self.schema.origin(*named));
            // No single type is left that could have the rule of the tuple.
            if self.required(&definition).is_some() {
                return self.lost(at, ty, wit);
            }
            if let Body::Alias(alias) = definition.body {
                items = alias;
            }
        }
        match items {
            Spelling::Tuple(items) if items.len() == parts.len() => {
                for (n, (part, item)) in parts.iter().zip(&items).enumerate() {
                    self.ty(&format!("{at}, element {}", n + 1), *part, item);
                }
            }
            _ => self.lost(at, ty, wit),
        }
    }
}
