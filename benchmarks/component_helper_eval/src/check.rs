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

pub fn check(bytes: &[u8], limits: &Limits) -> Result<(), Failure> {
    if bytes.len() > limits.module_bytes {
        return fail(
            "module-size",
            format!("{} bytes exceed {}", bytes.len(), limits.module_bytes),
        );
    }
    if !Parser::is_component(bytes) {
        return fail("invalid", "expected a component");
    }
    // Validation precedes everything else, so the walk below sees sound input.
    let types = Validator::new_with_features(FEATURES)
        .validate_all(bytes)
        .map_err(|e| Failure::new("invalid", e.to_string()))?;
    // Nested components can only receive what the root passes to them, so only
    // root imports can ask the host for anything.
    let mut depth = 0u32;
    let mut tables = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| Failure::new("invalid", e.to_string()))?;
        match payload {
            Payload::Version { .. } => {
                depth += 1;
                // Core modules do not nest, so one counter is enough.
                tables = 0;
            }
            Payload::End(_) => depth -= 1,
            Payload::StartSection { .. } | Payload::ComponentStartSection { .. } => {
                return fail("start", "a start function is not allowed");
            }
            Payload::ComponentImportSection(imports) if depth == 1 => {
                for import in imports {
                    let import = import.map_err(|e| Failure::new("invalid", e.to_string()))?;
                    let name = import.name.name;
                    let item = types.as_ref().component_item_for_import(name);
                    let ok = item.is_some_and(|i| type_only(types.as_ref(), &i.ty, 0));
                    if !ok {
                        return fail("import", format!("`{name}` asks for a runtime capability"));
                    }
                }
            }
            Payload::TableSection(section) => tables += section.count(),
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.map_err(|e| Failure::new("invalid", e.to_string()))?;
                    tables += u32::from(matches!(import.ty, TypeRef::Table(_)));
                }
            }
            Payload::ComponentCanonicalSection(functions) => {
                for f in functions {
                    match f.map_err(|e| Failure::new("invalid", e.to_string()))? {
                        CanonicalFunction::Lift { .. } | CanonicalFunction::Lower { .. } => {}
                        _ => return fail("builtin", "unsupported canonical built-in"),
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
            _ => return fail("invalid", "unsupported component section"),
        }
        if tables > 1 {
            return fail("tables", "a Core module may use one table");
        }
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
