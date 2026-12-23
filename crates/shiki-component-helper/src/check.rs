//! The structural check of ADR 0364 section 7. It runs before compilation and
//! rejects every form it does not know.
use crate::{Failure, Limits, fail};
use wasmparser::{
    CanonicalFunction, Parser, Payload, TypeRef, Validator, WasmFeatures,
    component_types::{ComponentAnyTypeId, ComponentEntityType, ComponentInstanceTypeId},
    types::TypesRef,
};

/// Without `MULTI_MEMORY`, validation itself keeps each module to one memory.
pub const FEATURES: WasmFeatures = WasmFeatures::WASM2
    .union(WasmFeatures::COMPONENT_MODEL)
    .union(WasmFeatures::FUNCTION_REFERENCES)
    .union(WasmFeatures::GC)
    .union(WasmFeatures::EXCEPTIONS)
    .union(WasmFeatures::TAIL_CALL)
    .union(WasmFeatures::EXTENDED_CONST);

fn invalid(e: impl std::fmt::Display) -> Failure {
    Failure::new("invalid", format!("invalid WIT component: {e}"))
}

pub fn check(bytes: &[u8], limits: &Limits) -> Result<(), Failure> {
    check_with(bytes, limits, FEATURES)
}

fn check_with(bytes: &[u8], limits: &Limits, features: WasmFeatures) -> Result<(), Failure> {
    if bytes.len() > limits.module_bytes {
        return fail(
            "module-size",
            format!(
                "WIT component has {} bytes, and the limit is {}",
                bytes.len(),
                limits.module_bytes
            ),
        );
    }
    if !Parser::is_component(bytes) {
        return fail("invalid", "expected a WIT component, not a core module");
    }
    // Validation precedes everything else, so the walk below sees sound input.
    let types = Validator::new_with_features(features)
        .validate_all(bytes)
        .map_err(invalid)?;
    // Nested components can only receive what the root passes to them, so only
    // root imports can ask the host for anything.
    let mut depth = 0u32;
    let mut tables = 0;
    let mut refused = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(invalid)?;
        match payload {
            Payload::Version { .. } => {
                depth += 1;
                // Core modules do not nest, so one counter is enough.
                tables = 0;
            }
            Payload::End(_) => depth -= 1,
            Payload::StartSection { .. } | Payload::ComponentStartSection { .. } => {
                return fail(
                    "start",
                    "start functions are not allowed in a WIT component",
                );
            }
            Payload::ComponentImportSection(imports) if depth == 1 => {
                for import in imports {
                    let import = import.map_err(invalid)?;
                    let name = import.name.name;
                    let item = types.as_ref().component_item_for_import(name);
                    let ok = item.is_some_and(|i| type_only(types.as_ref(), &i.ty, 0));
                    if !ok {
                        refused.push(format!("'{name}'"));
                    }
                }
            }
            Payload::TableSection(section) => tables += section.count(),
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.map_err(invalid)?;
                    tables += u32::from(matches!(import.ty, TypeRef::Table(_)));
                }
            }
            Payload::ComponentCanonicalSection(functions) => {
                for f in functions {
                    match f.map_err(invalid)? {
                        CanonicalFunction::Lift { .. } | CanonicalFunction::Lower { .. } => {}
                        // The component defines every resource itself: an
                        // import of one is refused.
                        CanonicalFunction::ResourceNew { .. }
                        | CanonicalFunction::ResourceRep { .. }
                        | CanonicalFunction::ResourceDrop { .. } => {}
                        _ => {
                            return fail(
                                "builtin",
                                "unsupported canonical built-in in a WIT component",
                            );
                        }
                    }
                }
            }
            Payload::ComponentImportSection(_)
            | Payload::ModuleSection { .. }
            | Payload::ComponentSection { .. }
            | Payload::InstanceSection(_)
            | Payload::ComponentInstanceSection(_)
            | Payload::ComponentAliasSection(_)
            | Payload::ComponentTypeSection(_)
            | Payload::ComponentExportSection(_)
            | Payload::CoreTypeSection(_)
            | Payload::CustomSection(_)
            | Payload::TypeSection(_)
            | Payload::FunctionSection(_)
            | Payload::MemorySection(_)
            | Payload::TagSection(_)
            | Payload::GlobalSection(_)
            | Payload::ExportSection(_)
            | Payload::ElementSection(_)
            | Payload::DataCountSection { .. }
            | Payload::DataSection(_)
            | Payload::CodeSectionStart { .. }
            | Payload::CodeSectionEntry(_) => {}
            _ => return fail("invalid", "unsupported section in a WIT component"),
        }
        if tables > 1 {
            return fail(
                "tables",
                "a core module of a WIT component may use one table",
            );
        }
    }
    if !refused.is_empty() {
        let names = refused.join(", ");
        return fail(
            "import",
            format!("WIT component imports capabilities that no policy grants: {names}"),
        );
    }
    Ok(())
}

/// `TypeBounds::Eq` of a value type, or an instance that exports only those.
/// A resource is a capability, whichever bound introduces it.
fn type_only(types: TypesRef<'_>, ty: &ComponentEntityType, depth: u32) -> bool {
    match ty {
        ComponentEntityType::Type {
            created: ComponentAnyTypeId::Defined(_),
            ..
        } => true,
        ComponentEntityType::Instance(id) => depth < 16 && instance(types, *id, depth + 1),
        _ => false,
    }
}

fn instance(types: TypesRef<'_>, id: ComponentInstanceTypeId, depth: u32) -> bool {
    types[id]
        .exports
        .values()
        .all(|item| type_only(types, &item.ty, depth))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The validator refuses a component start section while `value` types are
    /// off. This enables them to show that our own check stops it as well.
    #[test]
    fn component_start_section() {
        let bytes = wat::parse_str(
            r#"(component
            (core module $m (func (export "f")))
            (core instance $i (instantiate $m))
            (func $f (canon lift (core func $i "f")))
            (start $f))"#,
        )
        .unwrap();
        let limits = Limits::default();
        let e = check(&bytes, &limits).unwrap_err();
        assert_eq!(e.kind, "invalid");
        assert!(
            e.message
                .contains("component model `value`s is not enabled"),
            "{e}"
        );
        let e = check_with(&bytes, &limits, FEATURES | WasmFeatures::CM_VALUES).unwrap_err();
        assert_eq!(e.kind, "start", "{e}");
    }
}
