//! Link a Preview 1 guest and the ADR 0313 reactor in memory. The guest
//! owns memory zero. Provider buffers live in private memory one.
use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    io,
};
use wasm_encoder::{
    self as enc,
    reencode::{Error, Reencode},
};
use wasmparser::{Parser, Payload, TypeRef};

/// Compact single-domain WASI provider reactors (ADR 0414).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Domain {
    Exact,
    Pattern,
    Crypto,
    Compress,
    Formats,
    Unicode,
}

#[cfg(not(shiki_providers))]
impl Domain {
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Exact => "shiki_providers_exact.wasm",
            Self::Pattern => "shiki_providers_pattern.wasm",
            Self::Crypto => "shiki_providers_crypto.wasm",
            Self::Compress => "shiki_providers_compress.wasm",
            Self::Formats => "shiki_providers_formats.wasm",
            Self::Unicode => "shiki_providers_unicode.wasm",
        }
    }
}

// ADR 0427. Optimized guests that index strings append the leading ASCII
// byte count plus one to literals. The newer substring index adds two
// zero-initialized cursor words. Accept both layouts only for ASCII payloads
// whose full trailer matches wasmgc.text_data.
fn provider_literal(data: &[u8]) -> &[u8] {
    let indexed = data.strip_suffix(&[0; 8]).unwrap_or(data);
    if let Some((payload, trailer)) = indexed.split_last_chunk::<4>()
        && u32::from_le_bytes(*trailer) as usize == payload.len() + 1
        && payload.is_ascii()
    {
        return payload;
    }
    data
}

/// Inspect a compiled WASI guest module's data segments to decide whether a
/// single compact domain reactor suffices (ADR 0414).
///
/// Every Shiki provider call encodes its domain name (and, for `compute_std`
/// calls through `"science"`, its `"Owner.op"` builtin name) from a static
/// `Op.Text` data segment. This scanner is therefore a conservative
/// over-approximation: it returns `Some(domain)` only when every reachable
/// domain maps to that single compact reactor, and `None` (full reactor
/// fallback) whenever multiple domains, an unsplit domain, or an unrecognized
/// `science` invocation may be present.
pub fn select_domain(bytes: &[u8]) -> io::Result<Option<Domain>> {
    let mut domains = BTreeSet::new();
    let mut saw_science = false;
    let mut saw_unsplit = false;
    let mut science_ops = 0usize;
    for part in Parser::new(0).parse_all(bytes) {
        if let Payload::DataSection(section) = part.map_err(io::Error::other)? {
            for data in section {
                let data = data.map_err(io::Error::other)?;
                match provider_literal(data.data) {
                    b"exact" => {
                        domains.insert(Domain::Exact);
                    }
                    b"pattern" => {
                        domains.insert(Domain::Pattern);
                    }
                    b"crypto" => {
                        domains.insert(Domain::Crypto);
                    }
                    b"compress" => {
                        domains.insert(Domain::Compress);
                    }
                    b"formats" => {
                        domains.insert(Domain::Formats);
                    }
                    b"unicode" => {
                        domains.insert(Domain::Unicode);
                    }
                    b"calendar" | b"raster" | b"binary" => {
                        saw_unsplit = true;
                    }
                    b"science" => {
                        saw_science = true;
                    }
                    other => {
                        if let Ok(text) = std::str::from_utf8(other)
                            && let Some((owner, _)) = text.split_once('.')
                        {
                            match owner {
                                "BigInt" | "BigFloat" | "Rational" | "Decimal" | "Interval" => {
                                    domains.insert(Domain::Exact);
                                    science_ops += 1;
                                }
                                "Regex" => {
                                    domains.insert(Domain::Pattern);
                                    science_ops += 1;
                                }
                                "Crypto" | "Hash" => {
                                    domains.insert(Domain::Crypto);
                                    science_ops += 1;
                                }
                                "Compress" => {
                                    domains.insert(Domain::Compress);
                                    science_ops += 1;
                                }
                                "Calendar" | "Raster" | "Bytes" | "Uuid" | "Digest" | "Random"
                                | "Linear" | "Eis" | "Cnn" | "Safetensors" | "SciFormat" => {
                                    saw_unsplit = true;
                                    science_ops += 1;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }
    if saw_unsplit || (saw_science && science_ops == 0) || domains.len() != 1 {
        return Ok(None);
    }
    Ok(domains.into_iter().next())
}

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

#[cfg(not(shiki_providers))]
fn read_reactor_in_dir(
    dir: &std::path::Path,
    domain: Option<Domain>,
    fallback: impl FnOnce() -> io::Result<Vec<u8>>,
) -> io::Result<Vec<u8>> {
    if let Some(domain) = domain {
        let path = dir.join(domain.file_name());
        match std::fs::read(&path) {
            Ok(bytes) => return Ok(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(io::Error::other(format!(
                    "cannot read {}: {e}",
                    domain.file_name()
                )));
            }
        }
    }
    fallback()
}

/// Select the compact single-domain reactor when available, falling back
/// seamlessly to full `shiki_providers.wasm` when absent or multi-domain.
pub fn reactor_for(domain: Option<Domain>) -> io::Result<Vec<u8>> {
    #[cfg(shiki_providers)]
    {
        if let Some(domain) = domain
            && let Some(bytes) = domain_reactor(domain)
        {
            return Ok(bytes);
        }
        reactor()
    }
    #[cfg(not(shiki_providers))]
    {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wasm32-wasip1/release");
        read_reactor_in_dir(&dir, domain, reactor)
    }
}

#[cfg(shiki_providers)]
fn domain_reactor(domain: Domain) -> Option<Vec<u8>> {
    let embedded: Option<&'static [u8]> = match domain {
        #[cfg(shiki_provider_domain_exact)]
        Domain::Exact => Some(include_bytes!(env!("SHIKI_PROVIDER_WASI_EXACT"))),
        #[cfg(shiki_provider_domain_pattern)]
        Domain::Pattern => Some(include_bytes!(env!("SHIKI_PROVIDER_WASI_PATTERN"))),
        #[cfg(shiki_provider_domain_crypto)]
        Domain::Crypto => Some(include_bytes!(env!("SHIKI_PROVIDER_WASI_CRYPTO"))),
        #[cfg(shiki_provider_domain_compress)]
        Domain::Compress => Some(include_bytes!(env!("SHIKI_PROVIDER_WASI_COMPRESS"))),
        #[cfg(shiki_provider_domain_formats)]
        Domain::Formats => Some(include_bytes!(env!("SHIKI_PROVIDER_WASI_FORMATS"))),
        #[cfg(shiki_provider_domain_unicode)]
        Domain::Unicode => Some(include_bytes!(env!("SHIKI_PROVIDER_WASI_UNICODE"))),
        #[allow(unreachable_patterns)]
        _ => None,
    };
    embedded.map(|bytes| bytes.to_vec())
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

#[cfg(test)]
fn module_with_data(segments: &[&[u8]]) -> Vec<u8> {
    let mut module = enc::Module::new();
    let mut data = enc::DataSection::new();
    for seg in segments {
        data.passive(seg.iter().copied());
    }
    module.section(&data);
    module.finish()
}

#[test]
fn provider_selection_understands_indexed_string_literals() {
    let exact = b"exact\x06\0\0\0";
    assert_eq!(
        select_domain(&module_with_data(&[exact])).unwrap(),
        Some(Domain::Exact)
    );
    for other in [b"pattern\x08\0\0\0".as_slice(), b"binary\x07\0\0\0"] {
        assert_eq!(
            select_domain(&module_with_data(&[exact, other])).unwrap(),
            None
        );
    }
    assert_eq!(
        select_domain(&module_with_data(&[b"exact\x05\0\0\0"])).unwrap(),
        None
    );
}

#[test]
fn provider_selection_checks_the_entire_substring_cursor() {
    let exact = b"exact\x06\0\0\0\0\0\0\0\0\0\0\0";
    let pattern = b"pattern\x08\0\0\0\0\0\0\0\0\0\0\0";
    assert_eq!(
        select_domain(&module_with_data(&[exact])).unwrap(),
        Some(Domain::Exact)
    );
    for other in [pattern.as_slice(), b"binary\x07\0\0\0\0\0\0\0\0\0\0\0"] {
        assert_eq!(
            select_domain(&module_with_data(&[exact, other])).unwrap(),
            None
        );
    }
    for at in [5, 9, 13] {
        let mut bad = *exact;
        bad[at] = 1;
        assert_eq!(provider_literal(&bad), bad);
    }
}

#[test]
fn select_domain_picks_single_supported_domain_and_falls_back_conservatively() {
    assert_eq!(
        select_domain(&module_with_data(&[
            b"science",
            b"BigInt.parse",
            b"BigInt.mul"
        ]))
        .unwrap(),
        Some(Domain::Exact)
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"science", b"Regex.find_all"])).unwrap(),
        Some(Domain::Pattern)
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"science", b"Crypto.hmac_sha256"])).unwrap(),
        Some(Domain::Crypto)
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"science", b"Hash.sha256"])).unwrap(),
        Some(Domain::Crypto)
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"science", b"Compress.gzip_compress"])).unwrap(),
        Some(Domain::Compress)
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"formats", b"decode_toml"])).unwrap(),
        Some(Domain::Formats)
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"unicode", b"normalize"])).unwrap(),
        Some(Domain::Unicode)
    );
    // Multi-domain falls back to full reactor.
    assert_eq!(
        select_domain(&module_with_data(&[
            b"science",
            b"BigInt.pow",
            b"Compress.gzip_compress",
        ]))
        .unwrap(),
        None
    );
    // Unsplit domain falls back to full reactor.
    assert_eq!(
        select_domain(&module_with_data(&[b"science", b"Calendar.parse"])).unwrap(),
        None
    );
    assert_eq!(
        select_domain(&module_with_data(&[b"science", b"Digest.hash"])).unwrap(),
        None
    );
    // Unrecognized science call without known op falls back to full reactor.
    assert_eq!(
        select_domain(&module_with_data(&[b"science"])).unwrap(),
        None
    );
    // Empty data falls back to full reactor.
    assert_eq!(select_domain(&module_with_data(&[])).unwrap(), None);
}

#[cfg(not(shiki_providers))]
#[test]
fn reactor_selection_uses_domain_when_present_and_falls_back_when_absent() {
    let dir = tempfile::tempdir().unwrap();
    let fallback = || Ok(b"full-reactor".to_vec());
    // Missing domain reactor falls back seamlessly to full reactor.
    assert_eq!(
        read_reactor_in_dir(dir.path(), Some(Domain::Exact), fallback).unwrap(),
        b"full-reactor"
    );
    // Present domain reactor is selected for matching single-domain guest.
    std::fs::write(
        dir.path().join("shiki_providers_exact.wasm"),
        b"exact-reactor",
    )
    .unwrap();
    assert_eq!(
        read_reactor_in_dir(dir.path(), Some(Domain::Exact), fallback).unwrap(),
        b"exact-reactor"
    );
    // Multi-domain (None) or another missing domain still uses full reactor.
    assert_eq!(
        read_reactor_in_dir(dir.path(), None, fallback).unwrap(),
        b"full-reactor"
    );
    assert_eq!(
        read_reactor_in_dir(dir.path(), Some(Domain::Pattern), fallback).unwrap(),
        b"full-reactor"
    );
}
