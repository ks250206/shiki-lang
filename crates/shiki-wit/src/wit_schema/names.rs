//! The WIT to Shiki name conversion, and the module names of ADR 0364.
use super::{Direction, Error, Item, Problem, Schema};
use std::collections::{BTreeMap, BTreeSet};

/// Functions, fields, parameters and modules.
pub fn ident(name: &str) -> String {
    let name = name.to_ascii_lowercase().replace('-', "_");
    if shiki_syntax::RESERVED.contains(&name.as_str()) || name == "main" {
        format!("wit_{name}")
    } else {
        name
    }
}

/// The Shiki function that stands for a WIT function (ADR 0364, section 6).
/// `bucket_new` is the constructor of `bucket`, and `bucket_open` a static
/// function. A method belongs to the type `BucketRef`, which comes first.
pub fn callee(function: &str) -> (Option<String>, String) {
    let Some((kind, name)) = function.strip_prefix('[').and_then(|f| f.split_once(']')) else {
        return (None, ident(function));
    };
    match (kind, name.split_once('.')) {
        ("method", Some((resource, member))) => (Some(borrowed_name(resource)), ident(member)),
        (_, Some((resource, member))) => (None, resource_function(resource, member)),
        _ => (None, resource_function(name, "new")),
    }
}

/// A module function of a resource, such as `bucket_drop`.
pub fn resource_function(resource: &str, member: &str) -> String {
    ident(&format!("{resource}-{member}"))
}

/// The type of `borrow<resource>`.
pub fn borrowed_name(resource: &str) -> String {
    type_name(resource) + "Ref"
}

fn pascal(name: &str) -> String {
    let mut out = String::new();
    for word in name.split('-').filter(|w| !w.is_empty()) {
        out.push(word.as_bytes()[0].to_ascii_uppercase() as char);
        out.push_str(&word[1..].to_ascii_lowercase());
    }
    out
}

pub fn type_name(name: &str) -> String {
    let out = pascal(name);
    if super::PRELUDE_TYPES.contains(&out.as_str())
        || shiki_syntax::RESERVED.contains(&out.as_str())
        || matches!(out.as_str(), "Self" | "Wit")
    {
        format!("Wit{out}")
    } else {
        out
    }
}

pub fn case_name(name: &str) -> String {
    let out = pascal(name);
    if out.is_empty()
        || super::PRELUDE_TYPES.contains(&out.as_str())
        || shiki_syntax::RESERVED.contains(&out.as_str())
        || matches!(
            out.as_str(),
            "Self" | "Wit" | "Some" | "None" | "Ok" | "Err"
        )
    {
        format!("Case{out}")
    } else {
        out
    }
}

/// `acme:store/kv@1.2.0` split into namespace, package, interface, version.
fn split(id: &str) -> (&str, &str, &str, Option<&str>) {
    let (path, version) = match id.split_once('@') {
        Some((path, version)) => (path, Some(version)),
        None => (id, None),
    };
    let (package, interface) = path.split_once('/').unwrap_or(("", path));
    let (namespace, package) = package.split_once(':').unwrap_or(("", package));
    (namespace, package, interface, version)
}

fn snake(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

fn version_suffix(version: Option<&str>) -> String {
    match version {
        Some(v) => format!("_v{}", v.replace(|c: char| !c.is_ascii_alphanumeric(), "_")),
        None => "_unversioned".into(),
    }
}

/// The Shiki module of every interface in one direction of a world. The
/// result depends only on the set of interfaces and never on their order.
/// World-level functions belong to the entry module, or to `wit.world`.
pub(super) fn modules(
    schema: &Schema,
    direction: Direction,
) -> Result<BTreeMap<Item, String>, Error> {
    let items = schema
        .items
        .iter()
        .filter(|(d, item, _)| *d == direction && *item != Item::World)
        .map(|(_, item, _)| item)
        .collect::<BTreeSet<_>>();
    let versions = |namespace: &str, package: &str, interface: &str| {
        items
            .iter()
            .filter(|i| {
                matches!(i, Item::Interface(id) if {
                    let (n, p, i, _) = split(id);
                    (n, p, i) == (namespace, package, interface)
                })
            })
            .count()
    };
    let mut names = BTreeMap::new();
    for item in &items {
        let name = match (item, direction) {
            (Item::World, _) => continue,
            (Item::Inline(name), Direction::Import) => format!("wit.world.{}", ident(name)),
            (Item::Inline(name), Direction::Export) => ident(name),
            (Item::Interface(id), _) => {
                let (namespace, package, interface, version) = split(id);
                let short = snake(interface);
                let suffix = if versions(namespace, package, interface) > 1 {
                    version_suffix(version)
                } else {
                    String::new()
                };
                if direction == Direction::Import {
                    format!(
                        "wit.{}.{}.{}",
                        ident(namespace),
                        ident(package),
                        ident(&(short + &suffix))
                    )
                } else {
                    // Packages that export an interface of this name.
                    let packages = items
                        .iter()
                        .filter_map(|i| match i {
                            Item::Interface(id) => Some(split(id)),
                            _ => None,
                        })
                        .filter(|(_, _, i, _)| snake(i) == short)
                        .map(|(n, p, _, _)| (n, p))
                        .collect::<BTreeSet<_>>();
                    let inline = items
                        .iter()
                        .any(|i| matches!(i, Item::Inline(n) if snake(n) == short));
                    let base = if packages.len() == 1 && !inline {
                        short
                    } else {
                        let distinct = packages
                            .iter()
                            .map(|(_, p)| snake(p))
                            .collect::<BTreeSet<_>>();
                        if distinct.len() == packages.len() {
                            format!("{}_{short}", snake(package))
                        } else {
                            format!("{}_{}_{short}", snake(namespace), snake(package))
                        }
                    };
                    ident(&(base + &suffix))
                }
            }
        };
        names.insert((*item).clone(), name);
    }
    let mut problems = Vec::new();
    let mut used = BTreeMap::<&str, &Item>::new();
    for (item, name) in &names {
        if let Some(other) = used.insert(name, item) {
            problems.push(Problem {
                location: schema.item_location(direction, item),
                message: format!("{other} and {item} both need the Shiki module '{name}'"),
            });
        }
    }
    Error::unless_empty(problems)?;
    Ok(names)
}

/// Report every pair of WIT names in one Shiki scope that convert to the
/// same Shiki name. `wit-bindings` keeps its older numeric suffixes instead.
pub(super) fn collisions(schema: &Schema) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut check = |scope: String, names: Vec<(&str, String, Option<String>)>| {
        let mut used = BTreeMap::<String, (&str, Option<String>)>::new();
        for (wit, shiki, location) in names {
            if let Some((other, at)) = used.get(&shiki) {
                let at = at.as_ref().map_or(String::new(), |at| format!(" ({at})"));
                problems.push(Problem {
                    location,
                    message: format!(
                        "'{wit}' and '{other}'{at} in {scope} both become '{shiki}' in Shiki"
                    ),
                });
            } else {
                used.insert(shiki, (wit, location));
            }
        }
    };
    for (direction, item, _) in &schema.items {
        let mut scopes = BTreeMap::<Option<String>, Vec<_>>::new();
        for f in &schema.functions {
            if f.key.direction == *direction && f.key.item == *item {
                let (owner, name) = callee(&f.key.function);
                let found = (f.key.function.as_str(), name, f.location.clone());
                scopes.entry(owner).or_default().push(found);
            }
        }
        // Each resource also has a function that drops it.
        for t in &schema.types {
            if let (super::Kind::Resource, Some(n)) = (&t.kind, &t.name)
                && (n.direction, &n.owner) == (*direction, item)
            {
                let name = resource_function(&n.name, "drop");
                let found = (n.name.as_str(), name, t.location.clone());
                scopes.entry(None).or_default().push(found);
            }
        }
        for (owner, names) in scopes {
            let of = owner.map_or(String::new(), |owner| {
                format!("the methods of '{owner}' in ")
            });
            check(format!("{of}{direction} {item}"), names);
        }
    }
    let mut owners = BTreeMap::<_, Vec<_>>::new();
    for t in &schema.types {
        if let Some(n) = &t.name {
            owners.entry((n.direction, &n.owner)).or_default().push((
                n.name.as_str(),
                type_name(&n.name),
                t.location.clone(),
            ));
            if matches!(t.kind, super::Kind::Resource) {
                owners.entry((n.direction, &n.owner)).or_default().push((
                    n.name.as_str(),
                    borrowed_name(&n.name),
                    t.location.clone(),
                ));
            }
        }
    }
    for ((direction, item), types) in owners {
        check(format!("{direction} {item}"), types);
    }
    for f in &schema.functions {
        let params = f
            .params
            .iter()
            .map(|p| (p.name.as_str(), ident(&p.name), p.location.clone()))
            .collect();
        check(format!("function '{}'", f.key), params);
    }
    for t in &schema.types {
        let scope = || format!("type '{}'", t.name.as_ref().map_or("", |n| &n.name));
        match &t.kind {
            super::Kind::Record(fields) => check(
                scope(),
                fields
                    .iter()
                    .map(|f| (f.name.as_str(), ident(&f.name), f.location.clone()))
                    .collect(),
            ),
            super::Kind::Variant { cases, .. } => check(
                scope(),
                cases
                    .iter()
                    .map(|c| (c.name.as_str(), case_name(&c.name), c.location.clone()))
                    .collect(),
            ),
            super::Kind::Enum { cases, .. } => check(
                scope(),
                cases
                    .iter()
                    .map(|c| (c.as_str(), case_name(c), t.location.clone()))
                    .collect(),
            ),
            super::Kind::Flags(labels) => check(
                scope(),
                labels
                    .iter()
                    .map(|c| (c.as_str(), case_name(c), t.location.clone()))
                    .collect(),
            ),
            _ => {}
        }
    }
    problems
}
