//! Link a Preview 1 guest and the ADR 0313 reactor in memory. The guest
//! owns memory zero. Provider buffers live in private memory one.
use std::{collections::BTreeMap, convert::Infallible, io};
use wasm_encoder::{
    self as enc,
    reencode::{Error, Reencode},
};
use wasmparser::{Parser, Payload, TypeRef};

#[derive(Default)]
struct Layout {
    random: Option<u32>,
    types: u32,
    funcs: u32,
    tables: u32,
    globals: u32,
    data: u32,
    elements: u32,
    tags: u32,
    memories: u32,
    imports: Vec<Option<String>>,
    exports: BTreeMap<String, u32>,
}
pub fn imports_providers(bytes: &[u8]) -> io::Result<bool> {
    for part in Parser::new(0).parse_all(bytes) {
        match part.map_err(io::Error::other)? {
            Payload::ImportSection(section) => {
                for i in section.into_imports() {
                    if i.map_err(io::Error::other)?.module == "shiki:providers" {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            Payload::CodeSectionStart { .. } => break,
            _ => (),
        }
    }
    Ok(false)
}
fn layout(bytes: &[u8]) -> io::Result<Layout> {
    let mut l = Layout::default();
    for part in Parser::new(0).parse_all(bytes) {
        match part.map_err(io::Error::other)? {
            Payload::TypeSection(s) => {
                for group in s {
                    l.types += group.map_err(io::Error::other)?.types().len() as u32;
                }
            }
            Payload::ImportSection(s) => {
                for i in s.into_imports() {
                    let i = i.map_err(io::Error::other)?;
                    let TypeRef::Func(t) = i.ty else {
                        return Err(io::Error::other("expected function import"));
                    };
                    if i.module == "wasi_snapshot_preview1" && i.name == "random_get" {
                        l.random = Some(t);
                    }
                    l.imports
                        .push((i.module == "shiki:providers").then(|| i.name.to_owned()));
                }
            }
            Payload::FunctionSection(s) => l.funcs = s.count(),
            Payload::MemorySection(s) => l.memories = s.count(),
            Payload::TableSection(s) => l.tables = s.count(),
            Payload::GlobalSection(s) => l.globals = s.count(),
            Payload::TagSection(s) => l.tags = s.count(),
            Payload::DataSection(s) => l.data = s.count(),
            Payload::ElementSection(s) => l.elements = s.count(),
            Payload::ExportSection(s) => {
                for e in s {
                    let e = e.map_err(io::Error::other)?;
                    if e.kind == wasmparser::ExternalKind::Func {
                        l.exports.insert(e.name.to_owned(), e.index);
                    }
                }
            }
            Payload::StartSection { .. } => {
                return Err(io::Error::other("unexpected module start"));
            }
            _ => {}
        }
    }
    Ok(l)
}
struct Map<'a> {
    base: &'a Layout,
    indices: Vec<u32>,
    first: u32,
}
impl Reencode for Map<'_> {
    type Error = Infallible;
    fn function_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self
            .indices
            .get(i as usize)
            .copied()
            .unwrap_or_else(|| self.first + (i - self.indices.len() as u32)))
    }
    fn type_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.types + i)
    }
    fn memory_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.memories + i)
    }
    fn table_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.tables + i)
    }
    fn global_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.globals + i)
    }
    fn tag_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.tags + i)
    }
    fn data_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.data + i)
    }
    fn element_index(&mut self, i: u32) -> Result<u32, Error<Infallible>> {
        Ok(self.base.elements + i)
    }
}

pub fn link(guest: Vec<u8>, reactor: impl FnOnce() -> io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
    if !imports_providers(&guest)? {
        return Ok(guest);
    }
    let g = layout(&guest)?;
    if g.imports.iter().all(Option::is_none) {
        return Ok(guest);
    }
    let provider = reactor()?;
    let p = layout(&provider)?;
    if g.memories != 1 || p.memories != 1 {
        return Err(io::Error::other("expected two isolated memories"));
    }
    let n = g.imports.iter().filter(|s| s.is_none()).count() as u32;
    let random_index = n;
    let n = n + u32::from(p.random.is_some());
    let offset = n + g.funcs;
    let mut next = 0;
    let mut indices = Vec::new();
    for name in &g.imports {
        if let Some(name) = name {
            let id = p
                .exports
                .get(name)
                .ok_or_else(|| io::Error::other(format!("missing provider export {name}")))?;
            indices.push(offset + *id);
        } else {
            indices.push(next);
            next += 1;
        }
    }
    let empty = Layout::default();
    let mut types = enc::TypeSection::new();
    let mut imports = enc::ImportSection::new();
    let mut functions = enc::FunctionSection::new();
    let mut tables = enc::TableSection::new();
    let mut memories = enc::MemorySection::new();
    let mut tags = enc::TagSection::new();
    let mut globals = enc::GlobalSection::new();
    let mut exports = enc::ExportSection::new();
    let mut elements = enc::ElementSection::new();
    let mut code = enc::CodeSection::new();
    let mut data = enc::DataSection::new();
    let mut module = enc::Module::new();
    for (bytes, mut map, private) in [
        (
            &guest,
            Map {
                base: &empty,
                indices,
                first: n,
            },
            false,
        ),
        (
            &provider,
            Map {
                base: &g,
                indices: vec![],
                first: offset,
            },
            true,
        ),
    ] {
        for part in Parser::new(0).parse_all(bytes) {
            match part.map_err(io::Error::other)? {
                Payload::TypeSection(s) => map.parse_type_section(&mut types, s),
                Payload::ImportSection(s) => {
                    for i in s.into_imports() {
                        let i = i.map_err(io::Error::other)?;
                        if private {
                            // WASI addresses refer to memory zero. Never allow
                            // reactor libc to read or write the guest's memory.
                            let TypeRef::Func(t) = i.ty else {
                                unreachable!()
                            };
                            functions.function(g.types + t);
                            if i.module == "wasi_snapshot_preview1" && i.name == "random_get" {
                                imports.import(
                                    i.module,
                                    i.name,
                                    enc::EntityType::Function(g.types + t),
                                );
                                code.function(&random_bridge(random_index));
                                continue;
                            }
                            let mut f = enc::Function::new([]);
                            match (i.module, i.name) {
                                ("wasi_snapshot_preview1", "proc_exit") => {
                                    f.instruction(&enc::Instruction::Unreachable)
                                }
                                (
                                    "wasi_snapshot_preview1",
                                    "clock_time_get" | "environ_sizes_get" | "environ_get"
                                    | "fd_write",
                                ) => f.instruction(&enc::Instruction::I32Const(52)),
                                _ => return Err(io::Error::other("unexpected reactor import")),
                            };
                            f.instruction(&enc::Instruction::End);
                            code.function(&f);
                        } else if i.module != "shiki:providers" {
                            map.parse_import(&mut imports, i)
                                .map_err(io::Error::other)?;
                        }
                    }
                    Ok(())
                }
                Payload::FunctionSection(s) => map.parse_function_section(&mut functions, s),
                Payload::TableSection(s) => map.parse_table_section(&mut tables, s),
                Payload::MemorySection(s) => map.parse_memory_section(&mut memories, s),
                Payload::TagSection(s) => map.parse_tag_section(&mut tags, s),
                Payload::GlobalSection(s) => map.parse_global_section(&mut globals, s),
                Payload::ExportSection(s) if !private => map.parse_export_section(&mut exports, s),
                Payload::ElementSection(s) => map.parse_element_section(&mut elements, s),
                Payload::CodeSectionEntry(f) => map.parse_function_body(&mut code, f),
                Payload::DataSection(s) => map.parse_data_section(&mut data, s),
                Payload::CustomSection(s) if !private => map.parse_custom_section(&mut module, s),
                _ => Ok(()),
            }
            .map_err(io::Error::other)?;
        }
    }
    module
        .section(&types)
        .section(&imports)
        .section(&functions)
        .section(&tables)
        .section(&memories)
        .section(&tags)
        .section(&globals)
        .section(&exports)
        .section(&elements)
        .section(&enc::DataCountSection { count: data.len() })
        .section(&code)
        .section(&data);
    let bytes = module.finish();
    wasmparser::Validator::new()
        .validate_all(&bytes)
        .map_err(io::Error::other)?;
    Ok(bytes)
}

pub fn reactor() -> io::Result<Vec<u8>> {
    #[cfg(shiki_providers)]
    return Ok(include_bytes!(env!("SHIKI_PROVIDER_WASI")).to_vec());
    #[cfg(not(shiki_providers))]
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/wasm32-wasip1/release/shiki_providers.wasm"
    ))
    .map_err(|e| io::Error::other(format!("cannot read shiki_providers.wasm: {e}")))
}
pub fn native() -> io::Result<Vec<u8>> {
    #[cfg(shiki_providers)]
    return Ok(include_bytes!(env!("SHIKI_PROVIDER_NATIVE")).to_vec());
    #[cfg(not(shiki_providers))]
    development("shiki_providers")
}
/// Tasks and synchronization (ADR 0352).
pub fn host() -> io::Result<Vec<u8>> {
    #[cfg(shiki_providers)]
    return Ok(include_bytes!(env!("SHIKI_PROVIDER_HOST")).to_vec());
    #[cfg(not(shiki_providers))]
    development("shiki_host_providers")
}
#[cfg(not(shiki_providers))]
fn development(name: &str) -> io::Result<Vec<u8>> {
    let file = if cfg!(target_env = "msvc") {
        format!("{name}.lib")
    } else {
        format!("lib{name}.a")
    };
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/release")
        .join(file);
    std::fs::read(&path)
        .map_err(|e| io::Error::other(format!("cannot read {}: {e}", path.display())))
}

// Rust seeds its hash tables via random_get, whose Preview 1 ABI writes
// memory zero. Save and restore one word across each synchronous call.
// This helper is private to the reactor and never exported to Shiki code.
fn random_bridge(index: u32) -> enc::Function {
    use enc::Instruction::*;
    let word = enc::MemArg {
        offset: 0,
        align: 3,
        memory_index: 0,
    };
    let mut f = enc::Function::new([(1, enc::ValType::I64), (2, enc::ValType::I32)]);
    for op in [
        Block(enc::BlockType::Empty),
        Loop(enc::BlockType::Empty),
        LocalGet(1),
        I32Eqz,
        BrIf(1),
        LocalGet(1),
        I32Const(8),
        LocalGet(1),
        I32Const(8),
        I32LtU,
        Select,
        LocalSet(3),
        I32Const(0),
        I64Load(word),
        LocalSet(2),
        I32Const(0),
        LocalGet(3),
        Call(index),
        LocalSet(4),
        LocalGet(0),
        I32Const(0),
        LocalGet(3),
        MemoryCopy {
            src_mem: 0,
            dst_mem: 1,
        },
        I32Const(0),
        LocalGet(2),
        I64Store(word),
        LocalGet(4),
        BrIf(1),
        LocalGet(0),
        LocalGet(3),
        I32Add,
        LocalSet(0),
        LocalGet(1),
        LocalGet(3),
        I32Sub,
        LocalSet(1),
        Br(0),
        End,
        End,
        LocalGet(4),
        End,
    ] {
        f.instruction(&op);
    }
    f
}

#[test]
fn link_without_provider_import_returns_guest_unchanged() {
    let mut module = enc::Module::new();
    let mut types = enc::TypeSection::new();
    types.ty().function([], []);
    let mut functions = enc::FunctionSection::new();
    functions.function(0);
    let mut code = enc::CodeSection::new();
    let mut body = enc::Function::new([]);
    body.instruction(&enc::Instruction::End);
    code.function(&body);
    module.section(&types).section(&functions).section(&code);
    let guest = module.finish();
    let linked = link(guest.clone(), || panic!("reactor must not be read")).unwrap();
    assert_eq!(linked, guest);
}

#[test]
fn provider_name_in_custom_section_is_not_an_import() {
    let mut module = enc::Module::new();
    module.section(&enc::CustomSection {
        name: "shiki:providers".into(),
        data: (&[][..]).into(),
    });
    assert!(!imports_providers(module.as_slice()).unwrap());
    let mut imports = enc::ImportSection::new();
    imports.import("shiki:providers", "exchange", enc::EntityType::Function(0));
    module.section(&imports);
    assert!(imports_providers(module.as_slice()).unwrap());
}
