//! Accept the single-core, direct canonical lifts used by Shiki's component
//! target. A component can otherwise remap names, supply different memories,
//! import capabilities or run initialization code. Reject those compositions.
use super::{
    Result,
    interface::{Function, Interface},
};
use wasmparser::{
    CanonicalFunction, CanonicalOption, ComponentAlias, ComponentExternalKind, ComponentTypeRef,
    ExternalKind, Instance, Parser, Payload, TypeBounds,
};
use wit_parser::decoding::{DecodedWasm, decode};

pub(super) fn guest<'a>(
    bytes: &'a [u8],
    interface: &Interface,
    f: &Function,
) -> Result<(&'a [u8], bool)> {
    if !Parser::is_component(bytes) {
        return Ok((bytes, true));
    }
    // Decoding validates the full component and recovers the typed exports.
    let DecodedWasm::Component(resolve, world) =
        decode(bytes).map_err(|e| format!("invalid WIT component: {e:#}"))?
    else {
        return Err("expected executable WIT component".into());
    };
    f.check_component(interface, resolve, world)?;

    let mut module = None;
    let mut in_core = false;
    let mut instantiated = false;
    let mut memory = false;
    let mut aliases = Vec::new();
    let mut lifts = Vec::new();
    let mut selected = None;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload?;
        if in_core {
            in_core = !matches!(payload, Payload::End(_));
            continue;
        }
        match payload {
            Payload::Version { .. }
            | Payload::End(_)
            | Payload::CustomSection(_)
            | Payload::ComponentTypeSection(_) => {}
            // World-level records are represented as equality-bound types.
            // They introduce no import to satisfy at runtime.
            Payload::ComponentImportSection(items) => {
                for item in items {
                    if !matches!(item?.ty, ComponentTypeRef::Type(TypeBounds::Eq(_))) {
                        return Err("runtime WIT imports are unsupported".into());
                    }
                }
            }
            Payload::ModuleSection {
                unchecked_range, ..
            } if module.is_none() => {
                module = Some(
                    bytes
                        .get(unchecked_range)
                        .ok_or("invalid component module range")?,
                );
                in_core = true;
            }
            Payload::InstanceSection(items) => {
                for item in items {
                    if instantiated
                        || !matches!(item?,Instance::Instantiate {module_index:0, args} if args.is_empty())
                    {
                        return Err("expected one argument-free WIT instance".into());
                    }
                    instantiated = true;
                }
            }
            Payload::ComponentAliasSection(items) => {
                for item in items {
                    match item? {
                        ComponentAlias::CoreInstanceExport {
                            kind: ExternalKind::Func,
                            instance_index: 0,
                            name,
                        } => aliases.push(name),
                        ComponentAlias::CoreInstanceExport {
                            kind: ExternalKind::Memory,
                            instance_index: 0,
                            name: "memory",
                        } if !memory => memory = true,
                        _ => return Err("unsupported component alias".into()),
                    }
                }
            }
            Payload::ComponentCanonicalSection(items) => {
                for item in items {
                    let CanonicalFunction::Lift {
                        core_func_index,
                        options,
                        ..
                    } = item?
                    else {
                        return Err("expected a direct canonical lift".into());
                    };
                    let name = *aliases
                        .get(core_func_index as usize)
                        .ok_or("unknown core function")?;
                    let mut post = false;
                    for opt in &options {
                        match opt {
                            CanonicalOption::UTF8 => {}
                            CanonicalOption::Memory(0) if memory => {}
                            CanonicalOption::Realloc(i)
                                if aliases.get(*i as usize) == Some(&"cabi_realloc") => {}
                            CanonicalOption::PostReturn(i)
                                if aliases.get(*i as usize).is_some_and(|s| {
                                    s.strip_prefix("cabi_post_") == Some(name)
                                }) =>
                            {
                                post = true
                            }
                            _ => return Err("unsupported canonical ABI option".into()),
                        }
                    }
                    lifts.push((name, post));
                }
            }
            Payload::ComponentExportSection(items) => {
                for export in items {
                    let export = export?;
                    match export.kind {
                        ComponentExternalKind::Type => {}
                        ComponentExternalKind::Func => {
                            let entry = *lifts
                                .get(export.index as usize)
                                .ok_or("unknown lifted function")?;
                            if entry.0 != export.name.0 {
                                return Err("renamed WIT component export".into());
                            }
                            if entry.0 == f.name {
                                selected = Some(entry.1);
                            }
                            // An export introduces an alias into the function index space.
                            lifts.push(entry);
                        }
                        _ => return Err("unsupported component export".into()),
                    }
                }
            }
            _ => return Err("unsupported WIT component composition".into()),
        }
    }
    Ok((
        module.ok_or("missing core module")?,
        selected.ok_or("missing canonical lift")?,
    ))
}
