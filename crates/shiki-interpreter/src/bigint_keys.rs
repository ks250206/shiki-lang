//! ADR 0440 on the host. The seed only supports structural Hash (even a
//! generated source impl is rejected). A linked BigInt is already a record
//! of its canonical decimal string, so its ordinary structural hash is
//! exactly the portable hash. Mark only those slots as compiler storage
//! when deriving the key. Keep the original type for reads and arithmetic.
use crate::simd::{all_functions_mut, walk};
use shiki_syntax::{ExprKind as E, Impl, Name, PatKind, Pattern, Place, Program, Statement, Type};
use std::collections::{HashMap, HashSet};

use crate::value::BIGINT_SLOT as SLOT;
pub use crate::value::written_field;

fn bigint(ty: &Type, aliases: &[shiki_syntax::TypeAlias]) -> bool {
    let mut current = ty;
    for _ in 0..=aliases.len() {
        let Type::Named(n, args) = current else {
            return false;
        };
        if !args.is_empty() {
            return false;
        }
        if n.text == "std::exact::BigInt" {
            return true;
        }
        let Some(a) = aliases
            .iter()
            .find(|a| a.name.text == n.text && a.generics.is_empty())
        else {
            return false;
        };
        current = &a.target;
    }
    false
}

fn pattern(p: &mut Pattern, field: &impl Fn(&str, &mut Name)) {
    match &mut p.kind {
        PatKind::Struct(n, fields, _) => {
            for (f, p) in fields {
                field(&n.text, f);
                pattern(p, field);
            }
        }
        PatKind::Variant(_, ps) | PatKind::Or(ps) => {
            for p in ps {
                pattern(p, field);
            }
        }
        PatKind::Slice(before, rest, after) => {
            for p in before.iter_mut().chain(rest.as_deref_mut()).chain(after) {
                pattern(p, field);
            }
        }
        PatKind::At(_, p) => pattern(p, field),
        _ => (),
    }
}

fn references(
    program: &mut Program,
    field: impl Fn(&str, &mut Name),
    mut access: impl FnMut(&mut Name),
) {
    for f in all_functions_mut(program) {
        for root in std::iter::once(&mut f.body)
            .chain(&mut f.requires)
            .chain(&mut f.ensures)
            .chain(&mut f.decreases)
        {
            walk(root, &mut |e| match &mut e.kind {
                E::Struct(n, fs)
                | E::Validated(n, fs)
                | E::Update(n, fs, _)
                | E::DefaultStruct(n, fs) => {
                    for (k, _) in fs {
                        field(&n.text, k);
                    }
                }
                E::Field(_, n) => access(n),
                E::Block(ss, _) => {
                    for s in ss {
                        match s {
                            Statement::Assign(_, path, _, _) => {
                                for step in path {
                                    if let Place::Field(n) = step {
                                        access(n);
                                    }
                                }
                            }
                            Statement::Bind(p, ..) => pattern(p, &field),
                            _ => (),
                        }
                    }
                }
                E::For(p, ..) => pattern(p, &field),
                E::Match(_, arms) => {
                    for arm in arms {
                        pattern(&mut arm.pattern, &field);
                    }
                }
                _ => (),
            })
        }
    }
}

pub fn prepare(program: &mut Program) {
    let mut slots = HashMap::<String, HashSet<String>>::new();
    let mut eq = Vec::new();
    for i in &program.impls {
        if !i.derived || !i.interface.as_ref().is_some_and(|n| n.text == "Hash") {
            continue;
        }
        let Some(s) = program
            .structs
            .iter()
            .find(|s| s.name.text == i.target.text)
        else {
            continue;
        };
        let fields: HashSet<_> = s
            .fields
            .iter()
            .filter(|(_, ty)| bigint(ty, &program.aliases))
            .map(|(n, _)| n.text.clone())
            .collect();
        if fields.is_empty() {
            continue;
        }
        let has = |name: &str| {
            program.impls.iter().any(|other| {
                other.target.text == i.target.text
                    && other.interface.as_ref().is_some_and(|n| n.text == name)
            })
        };
        // Ord on exact numbers is not a supported seed derive.
        if has("Ord") {
            continue;
        }
        slots.insert(s.name.text.clone(), fields);
        if !has("Eq") {
            let name = Name {
                text: "Eq".into(),
                ..i.interface.clone().unwrap()
            };
            eq.push(Impl {
                generics: i.generics.clone(),
                target: i.target.clone(),
                interface: Some(name.clone()),
                bounds: i
                    .bounds
                    .iter()
                    .map(|(p, _)| (p.clone(), name.clone()))
                    .collect(),
                interface_args: vec![],
                associated: vec![],
                methods: vec![],
                derived: true,
            });
        }
    }
    if slots.is_empty() {
        return;
    }
    program.impls.extend(eq);
    let field = |owner: &str, n: &mut Name| {
        if slots.get(owner).is_some_and(|fs| fs.contains(&n.text)) {
            n.text.insert_str(0, SLOT);
        }
    };
    for s in &mut program.structs {
        for (k, _) in &mut s.fields {
            field(&s.name.text, k);
        }
    }
    // A projection doesn't spell the receiver type. Leave ambiguous names
    // alone unless the checker identifies that particular missing slot.
    let other: HashSet<_> = program
        .structs
        .iter()
        .flat_map(|s| s.fields.iter().map(|(k, _)| k.text.clone()))
        .collect();
    let mut ambiguous = HashSet::new();
    references(program, field, |n| {
        if slots.values().any(|fs| fs.contains(&n.text)) {
            if other.contains(&n.text) {
                ambiguous.insert(n.span);
            } else {
                n.text.insert_str(0, SLOT);
            }
        }
    });
    while !ambiguous.is_empty() {
        let Err(d) = crate::check::check(program) else {
            break;
        };
        if d.code != "SHK-N001" || !ambiguous.remove(&d.span) {
            break;
        }
        references(
            program,
            |_, _| (),
            |n| {
                if n.span == d.span {
                    n.text.insert_str(0, SLOT);
                }
            },
        );
    }
}
