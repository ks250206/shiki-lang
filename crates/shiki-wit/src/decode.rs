//! The types of a component for the engine in the helper.
use super::Result;
use crate::wit_schema::{Direction, Schema};
use std::{borrow::Cow, collections::BTreeSet, ops::Range};
use wasmparser::{
    BinaryReader, ComponentAlias, ComponentExternalKind, ComponentOuterAliasKind, ComponentTypeRef,
    InstanceTypeDeclaration, Parser, SectionLimited, Validator, WasmFeatures,
    component_types::{ComponentAnyTypeId, ComponentEntityType, ComponentInstanceTypeId},
    types::TypesRef,
};
use wit_parser::decoding::{DecodedWasm, decode};

fn refused(imports: Vec<String>) -> Result<()> {
    if imports.is_empty() {
        return Ok(());
    }
    Err(format!(
        "WIT component imports capabilities that no policy grants: {}",
        imports.join(", ")
    )
    .into())
}

/// It must not ask the host for a function. The helper checks the other
/// imports before it compiles.
pub(super) fn schema(bytes: &[u8]) -> Result<Schema> {
    if !Parser::is_component(bytes) {
        return Err("expected a WIT component, not a core module".into());
    }
    let plain = without_nested_instances(bytes)?;
    let decoded = decode(&plain).map_err(|e| match plain {
        Cow::Borrowed(_) => format!("invalid WIT component: {e:#}"),
        // It was valid with them.
        Cow::Owned(_) => format!("{NESTED}: {e:#}"),
    })?;
    let DecodedWasm::Component(resolve, world) = decoded else {
        return Err("expected executable WIT component".into());
    };
    let schema = Schema::decoded(resolve, world)?;
    let imports = schema.functions.iter();
    refused(
        imports
            .filter(|f| f.key.direction == Direction::Import)
            .map(|f| format!("'{}'", f.key.canonical()))
            .collect(),
    )?;
    Ok(schema)
}

const NESTED: &str =
    "WIT component uses an instance inside an imported instance, which WIT cannot describe";

/// `check.rs` of the helper has the same rule: value types, and instances that
/// export only those. They carry no capability.
fn type_only(types: TypesRef<'_>, ty: &ComponentEntityType, depth: u32) -> bool {
    match ty {
        ComponentEntityType::Type { created, .. } => {
            matches!(created, ComponentAnyTypeId::Defined(_))
        }
        ComponentEntityType::Instance(id) => {
            depth < 16 && exports(&types, *id).all(|ty| type_only(types, ty, depth + 1))
        }
        _ => false,
    }
}

fn exports<'a>(
    types: &'a TypesRef<'_>,
    id: ComponentInstanceTypeId,
) -> impl Iterator<Item = &'a ComponentEntityType> {
    types[id].exports.values()
}

/// WIT has no interface inside an interface, so `wit-parser` rejects an import
/// that contains one. The binary format and the helper allow it. If it brings
/// only types and the component does not use them, the interface of the
/// component is the same without it. This removes it from the copy that is
/// decoded. The helper still gets the original.
fn without_nested_instances(bytes: &[u8]) -> Result<Cow<'_, [u8]>> {
    let types = Validator::new_with_features(WasmFeatures::all())
        .validate_all(bytes)
        .map_err(|e| format!("invalid WIT component: {e}"))?;
    let types = types.as_ref();
    let sections = sections(bytes)?;
    // Where each type of the root is defined. Aliases, imports and exports
    // take an index as well.
    let mut index: Vec<Option<usize>> = Vec::new();
    let mut outer = BTreeSet::new();
    let mut capabilities = Vec::new();
    for (id, body) in &sections {
        let reader = BinaryReader::new(&bytes[body.clone()], body.start);
        match *id {
            ALIAS => {
                for alias in SectionLimited::<ComponentAlias>::new(reader)? {
                    if matches!(
                        alias?,
                        ComponentAlias::InstanceExport {
                            kind: ComponentExternalKind::Type,
                            ..
                        } | ComponentAlias::Outer {
                            kind: ComponentOuterAliasKind::Type,
                            ..
                        }
                    ) {
                        index.push(None);
                    }
                }
            }
            TYPE => {
                let items = wasmparser::ComponentTypeSectionReader::new(reader)?;
                for item in items.into_iter_with_offsets() {
                    index.push(Some(item?.0));
                }
            }
            IMPORT => {
                for import in wasmparser::ComponentImportSectionReader::new(reader)? {
                    let import = import?;
                    if matches!(import.ty, ComponentTypeRef::Type(_)) {
                        index.push(None);
                    }
                    let name = import.name.0;
                    let ComponentTypeRef::Instance(at) = import.ty else {
                        continue;
                    };
                    let Some(ComponentEntityType::Instance(ty)) =
                        types.component_entity_type_of_import(name)
                    else {
                        continue;
                    };
                    let mut inner = exports(&types, ty)
                        .filter(|ty| matches!(ty, ComponentEntityType::Instance(_)))
                        .peekable();
                    if inner.peek().is_none() {
                        continue;
                    }
                    if !inner.all(|ty| type_only(types, ty, 1)) {
                        capabilities.push(format!("'{name}'"));
                    }
                    outer.insert(index.get(at as usize).copied().flatten().ok_or(NESTED)?);
                }
            }
            EXPORT => {
                for export in wasmparser::ComponentExportSectionReader::new(reader)? {
                    if export?.kind == ComponentExternalKind::Type {
                        index.push(None);
                    }
                }
            }
            _ => {}
        }
    }
    refused(capabilities)?;
    if outer.is_empty() {
        return Ok(bytes.into());
    }
    let mut out = bytes[..HEADER].to_vec();
    for (id, body) in sections {
        out.push(id);
        if id == TYPE && outer.range(body.clone()).next().is_some() {
            let body = strip(bytes, body, &outer)?;
            leb(&mut out, body.len());
            out.extend(body);
        } else {
            leb(&mut out, body.len());
            out.extend(&bytes[body]);
        }
    }
    Ok(out.into())
}

const HEADER: usize = 8;
const ALIAS: u8 = 6;
const TYPE: u8 = 7;
const IMPORT: u8 = 10;
const EXPORT: u8 = 11;
/// Starts an instance type.
const INSTANCE: u8 = 0x42;

/// The sections of the root component, without a look inside.
fn sections(bytes: &[u8]) -> Result<Vec<(u8, Range<usize>)>> {
    let mut reader = BinaryReader::new(&bytes[HEADER..], HEADER);
    let mut sections = Vec::new();
    while !reader.eof() {
        let id = reader.read_u8()?;
        let size = reader.read_var_u32()? as usize;
        let start = reader.original_position();
        reader.read_bytes(size)?;
        sections.push((id, start..start + size));
    }
    Ok(sections)
}

/// A type section whose instance types at `outer` lose their inner instances.
fn strip(bytes: &[u8], body: Range<usize>, outer: &BTreeSet<usize>) -> Result<Vec<u8>> {
    let reader = BinaryReader::new(&bytes[body.clone()], body.start);
    let starts = wasmparser::ComponentTypeSectionReader::new(reader)?
        .into_iter_with_offsets()
        .map(|item| Ok(item?.0))
        .collect::<Result<Vec<_>>>()?;
    let mut out = Vec::new();
    leb(&mut out, starts.len());
    let ends = starts.iter().copied().skip(1).chain([body.end]);
    for (start, end) in starts.iter().copied().zip(ends) {
        if !outer.contains(&start) {
            out.extend(&bytes[start..end]);
            continue;
        }
        let mut reader = BinaryReader::new(&bytes[start..end], start);
        if reader.read_u8()? != INSTANCE {
            return Err(NESTED.into());
        }
        let count = reader.read_var_u32()?;
        let mut kept: Vec<u8> = Vec::new();
        let mut left = 0;
        for _ in 0..count {
            let at = reader.original_position();
            match reader.read::<InstanceTypeDeclaration>()? {
                InstanceTypeDeclaration::Export {
                    ty: ComponentTypeRef::Instance(_),
                    ..
                } => {}
                // All instances in here are inner ones.
                InstanceTypeDeclaration::Alias(ComponentAlias::InstanceExport { .. }) => {
                    return Err(NESTED.into());
                }
                _ => {
                    kept.extend(&bytes[at..reader.original_position()]);
                    left += 1;
                }
            }
        }
        out.push(INSTANCE);
        leb(&mut out, left);
        out.extend(kept);
    }
    Ok(out)
}

fn leb(out: &mut Vec<u8>, mut n: usize) {
    while n > 0x7f {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}
