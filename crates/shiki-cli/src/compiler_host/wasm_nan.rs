//! ADR 0420. The direct Shiki emitters use the engine's arithmetic NaN.
//! Fix the result before it escapes into a local, memory or a host call.
//! Do this on the guest alone, before linking any provider or WASI adapter.
use std::io;
use wasm_encoder::{
    CodeSection, Function,
    Instruction::*,
    Module, RawSection, ValType,
    reencode::{Reencode, RoundtripReencoder},
};
use wasmparser::{CompositeInnerType, Operator, Parser, Payload};

pub(super) fn normalize(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut module = Module::new();
    let mut arities = vec![];
    let mut functions = vec![];
    let mut code = CodeSection::new();
    let mut changed = false;
    for item in Parser::new(0).parse_all(&bytes) {
        let part = item.map_err(io::Error::other)?;
        match &part {
            Payload::TypeSection(types) => {
                for group in types.clone() {
                    for ty in group.map_err(io::Error::other)?.types() {
                        arities.push(match &ty.composite_type.inner {
                            CompositeInnerType::Func(f) => Some(f.params().len() as u32),
                            _ => None,
                        });
                    }
                }
            }
            Payload::FunctionSection(ids) => {
                for id in ids.clone() {
                    functions.push(id.map_err(io::Error::other)?);
                }
            }
            Payload::CodeSectionStart { count, .. } if *count != 0 => continue,
            Payload::CodeSectionEntry(body) => {
                let mut ops = body.get_operators_reader().map_err(io::Error::other)?;
                let mut start = ops.original_position();
                let mut output = None;
                while !ops.eof() {
                    if !matches!(
                        ops.read().map_err(io::Error::other)?,
                        Operator::F64Add
                            | Operator::F64Sub
                            | Operator::F64Mul
                            | Operator::F64Div
                            | Operator::F64Sqrt
                    ) {
                        continue;
                    }
                    // Append a private scratch local. Existing indices, including
                    // those inside GC instructions, and raw reinterpretations stay intact.
                    if output.is_none() {
                        let mut scratch = functions
                            .get(code.len() as usize)
                            .and_then(|&id| arities.get(id as usize))
                            .copied()
                            .flatten()
                            .ok_or_else(|| io::Error::other("missing function type"))?;
                        let mut locals = vec![];
                        for local in body.get_locals_reader().map_err(io::Error::other)? {
                            let (count, ty) = local.map_err(io::Error::other)?;
                            scratch = scratch
                                .checked_add(count)
                                .ok_or_else(|| io::Error::other("too many locals"))?;
                            locals.push((
                                count,
                                RoundtripReencoder.val_type(ty).map_err(io::Error::other)?,
                            ));
                        }
                        locals.push((1, ValType::F64));
                        output = Some((Function::new(locals), scratch));
                    }
                    let (f, slot) = output.as_mut().unwrap();
                    let end = ops.original_position();
                    f.raw(bytes[start..end].iter().copied());
                    start = end;
                    for op in [
                        LocalTee(*slot),
                        F64Const(wasm_encoder::Ieee64::new(0x7ff8_0000_0000_0000)),
                        LocalGet(*slot),
                        LocalGet(*slot),
                        F64Eq,
                        Select,
                    ] {
                        f.instruction(&op);
                    }
                }
                if let Some((mut f, _)) = output {
                    f.raw(bytes[start..body.range().end].iter().copied());
                    code.function(&f);
                    changed = true;
                } else {
                    code.raw(body.as_bytes());
                }
                if code.len() as usize == functions.len() {
                    module.section(&code);
                }
                continue;
            }
            _ => {}
        }
        if let Some((id, range)) = part.as_section() {
            module.section(&RawSection {
                id,
                data: &bytes[range],
            });
        }
    }
    Ok(if changed { module.finish() } else { bytes })
}
