//! ADR 0420. The direct Shiki emitters use the engine's arithmetic NaN.
//! Fix the result before it escapes into a local, memory or a host call.
//! Do this on the guest alone, before linking any provider or WASI adapter.
//!
//! The WasmGC emitter already follows an operation with a call of its own
//! helper, since its raw modules also run without this host. The inserted
//! sequence makes that call redundant, so drop it (#899). V8 takes about twice
//! as long for the call, which is why the sequence stays and not the helper.
//! Only the type and the exact body prove a helper, never its name or index.
//! The function itself remains, so no index changes and other uses stay valid.
use std::{collections::HashSet, io};
use wasm_encoder::{
    CodeSection, Function,
    Instruction::*,
    Module, RawSection, ValType,
    reencode::{Reencode, RoundtripReencoder},
};
use wasmparser::{CompositeInnerType, FuncType, Operator, Parser, Payload, TypeRef};

/// The body of `canonical_arithmetic_nan` in both WasmGC emitters. It gives
/// the same bits as the sequence that `normalize` inserts. Any other encoding
/// or order is not recognized, and a call of it stays after the sequence.
const HELPER: &[u8] = &[
    0x00, // no locals
    0x20, 0x00, // local.get 0
    0x44, 0, 0, 0, 0, 0, 0, 0xf8, 0x7f, // f64.const 0x7ff8_0000_0000_0000
    0x20, 0x00, // local.get 0
    0x20, 0x00, // local.get 0
    0x61, // f64.eq
    0x1b, // select
    0x0b, // end
];

/// What the code section needs from the rest of the module.
#[derive(Default)]
struct Guest {
    /// By type index, `None` for structs and arrays.
    types: Vec<Option<FuncType>>,
    /// The type indices of the defined functions.
    functions: Vec<u32>,
    /// The function indices, imports included, of proven helpers.
    helpers: HashSet<u32>,
}

impl Guest {
    fn signature(&self, defined: usize) -> Option<&FuncType> {
        let &ty = self.functions.get(defined)?;
        self.types.get(ty as usize)?.as_ref()
    }

    /// A helper may follow its callers, so read the module before a rewrite.
    fn inspect(bytes: &[u8]) -> io::Result<Self> {
        let mut guest = Self::default();
        let (mut imports, mut defined) = (0, 0);
        for item in Parser::new(0).parse_all(bytes) {
            match item.map_err(io::Error::other)? {
                Payload::TypeSection(types) => {
                    for group in types {
                        for ty in group.map_err(io::Error::other)?.into_types() {
                            guest.types.push(match ty.composite_type.inner {
                                CompositeInnerType::Func(f) => Some(f),
                                _ => None,
                            });
                        }
                    }
                }
                Payload::ImportSection(items) => {
                    for item in items.into_imports() {
                        if matches!(
                            item.map_err(io::Error::other)?.ty,
                            TypeRef::Func(_) | TypeRef::FuncExact(_)
                        ) {
                            imports += 1;
                        }
                    }
                }
                Payload::FunctionSection(ids) => {
                    for id in ids {
                        guest.functions.push(id.map_err(io::Error::other)?);
                    }
                }
                Payload::CodeSectionEntry(body) => {
                    // Another signature can have this body too: with a second
                    // parameter, local 0 is not the operand on the top.
                    if body.as_bytes() == HELPER
                        && guest.signature(defined).is_some_and(|f| {
                            f.params() == [wasmparser::ValType::F64]
                                && f.results() == [wasmparser::ValType::F64]
                        })
                    {
                        guest.helpers.insert(imports + defined as u32);
                    }
                    defined += 1;
                }
                _ => {}
            }
        }
        Ok(guest)
    }
}

pub(super) fn normalize(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let guest = Guest::inspect(&bytes)?;
    let mut module = Module::new();
    let mut code = CodeSection::new();
    let mut changed = false;
    for item in Parser::new(0).parse_all(&bytes) {
        let part = item.map_err(io::Error::other)?;
        match &part {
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
                        let mut scratch = guest
                            .signature(code.len() as usize)
                            .map(|f| f.params().len() as u32)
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
                    // The result is canonical now, so a proven helper would return
                    // it unchanged. Nothing can branch in between two adjacent
                    // instructions. Leave out a plain call, no tail call.
                    let mut next = ops.clone();
                    if matches!(next.read(), Ok(Operator::Call { function_index })
                        if guest.helpers.contains(&function_index))
                    {
                        ops = next;
                        start = ops.original_position();
                    }
                }
                if let Some((mut f, _)) = output {
                    f.raw(bytes[start..body.range().end].iter().copied());
                    code.function(&f);
                    changed = true;
                } else {
                    code.raw(body.as_bytes());
                }
                if code.len() as usize == guest.functions.len() {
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

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    const EXACT: &str = "(func $h (param f64) (result f64)
        local.get 0 f64.const nan:0x8000000000000 local.get 0 local.get 0 f64.eq select)";

    fn compile(text: &str) -> Vec<u8> {
        let bytes = wat::parse_str(text).unwrap_or_else(|e| panic!("{e}: {text}"));
        validate(&bytes);
        bytes
    }

    fn validate(bytes: &[u8]) {
        wasmparser::Validator::new().validate_all(bytes).unwrap();
    }

    /// The function bodies, and the id and bytes of every other section.
    type Parts<'a> = (Vec<Vec<Operator<'a>>>, Vec<(u8, &'a [u8])>);

    fn parts(bytes: &[u8]) -> Parts<'_> {
        let (mut bodies, mut sections) = (vec![], vec![]);
        for part in Parser::new(0).parse_all(bytes) {
            let part = part.unwrap();
            match &part {
                Payload::CodeSectionStart { .. } => {}
                Payload::CodeSectionEntry(body) => {
                    let ops = body.get_operators_reader().unwrap();
                    bodies.push(ops.into_iter().map(Result::unwrap).collect());
                }
                _ => sections.extend(part.as_section().map(|(id, r)| (id, &bytes[r]))),
            }
        }
        (bodies, sections)
    }

    fn is_arithmetic(op: &Operator) -> bool {
        matches!(
            op,
            Operator::F64Add
                | Operator::F64Sub
                | Operator::F64Mul
                | Operator::F64Div
                | Operator::F64Sqrt
        )
    }

    /// Normalizes `text` and returns the number of operations and of dropped
    /// calls. Each operation must have the sequence. Without it, the bodies
    /// must be the original ones except for calls of function `helper` that
    /// directly follow an operation. No other section may change.
    fn normalized(text: &str, helper: u32) -> (usize, usize) {
        let bytes = compile(text);
        let out = normalize(bytes.clone()).unwrap();
        validate(&out);
        let (before, sections) = parts(&bytes);
        let (after, kept) = parts(&out);
        assert_eq!(sections, kept, "{text}");
        assert_eq!(before.len(), after.len(), "{text}");
        let (mut arithmetic, mut dropped) = (0, 0);
        for (before, after) in before.iter().zip(&after) {
            let (mut before, mut after) = (before.iter().peekable(), after.as_slice());
            while let Some(op) = before.next() {
                assert_eq!(Some(op), after.first(), "{text}");
                after = &after[1..];
                if !is_arithmetic(op) {
                    continue;
                }
                arithmetic += 1;
                let [
                    Operator::LocalTee { local_index: a },
                    Operator::F64Const { value },
                    Operator::LocalGet { local_index: b },
                    Operator::LocalGet { local_index: c },
                    Operator::F64Eq,
                    Operator::Select,
                    rest @ ..,
                ] = after
                else {
                    panic!("{op:?} is not normalized: {text}");
                };
                assert!(a == b && b == c && value.bits() == 0x7ff8_0000_0000_0000);
                after = rest;
                let call = Operator::Call {
                    function_index: helper,
                };
                let calls = std::iter::from_fn(|| before.next_if(|&op| *op == call)).count();
                let left = after.iter().take_while(|&op| *op == call).count();
                after = &after[left..];
                assert!(calls - left <= 1, "{text}");
                dropped += calls - left;
            }
            assert!(after.is_empty(), "{text}");
        }
        (arithmetic, dropped)
    }

    #[test]
    fn a_proven_helper_call_is_dropped() {
        for op in ["f64.add", "f64.sub", "f64.mul", "f64.div", "f64.sqrt"] {
            let args = if op == "f64.sqrt" {
                "local.get 0"
            } else {
                "local.get 0 local.get 1"
            };
            let caller =
                format!("(func (export \"f\") (param f64 f64) (result f64) {args} {op} call $h)");
            // Before and after its caller, and behind imports of every kind.
            for (text, helper) in [
                (format!("(module {EXACT} {caller})"), 0),
                (format!("(module {caller} {EXACT})"), 1),
                (
                    format!(
                        "(module (type (struct)) (import \"m\" \"g\" (global i32))
                         (import \"m\" \"a\" (func)) (import \"m\" \"b\" (func (param i32)))
                         {caller} {EXACT})"
                    ),
                    3,
                ),
            ] {
                assert_eq!(normalized(&text, helper), (1, 1), "{text}");
            }
        }
    }

    #[test]
    fn only_a_call_directly_after_an_operation_is_dropped() {
        // Of two calls in a row, the second one follows no operation.
        let text = format!(
            "(module {EXACT} (func (param f64 f64) (result f64)
               local.get 0 local.get 1 f64.mul
               local.get 1 f64.add call $h
               local.get 0 f64.sub call $h call $h)
             (func (param f64) (result f64) local.get 0 f64.sqrt))"
        );
        assert_eq!(normalized(&text, 0), (4, 2));
        // Bits that no arithmetic produced are not touched in either case.
        for text in [
            "(module (func (param i64) (result f64) local.get 0 f64.reinterpret_i64))".to_owned(),
            format!("(module {EXACT} (func (param f64) (result f64) local.get 0 call $h))"),
        ] {
            let bytes = compile(&text);
            assert_eq!(normalize(bytes.clone()).unwrap(), bytes);
        }
    }

    /// The export, the table, the reference and the other callers of the
    /// helper keep its index and its body.
    #[test]
    fn other_uses_of_the_helper_stay_valid() {
        let text = format!(
            "(module (type $t (func (param f64) (result f64)))
             (func (type $t) local.get 0 f64.sqrt call $h)
             {EXACT} (export \"h\" (func $h)) (table funcref (elem $h))
             (func (type $t) local.get 0 call $h)
             (func (type $t) local.get 0 i32.const 0 call_indirect (type $t))
             (func (type $t) local.get 0 ref.func $h call_ref $t))"
        );
        assert_eq!(normalized(&text, 1), (1, 1));
    }

    /// The WASI emitter has no helper calls at all.
    #[test]
    fn without_a_helper_every_operation_is_normalized() {
        let text = "(module (func (param f64 f64) (result f64)
            local.get 0 local.get 1 f64.mul local.get 1 f64.add local.get 0 f64.div f64.sqrt))";
        assert_eq!(normalized(text, 0), (4, 0));
    }

    /// None of these is a plain call of a proven helper with the result as
    /// its operand. The operation is normalized and the call stays. The names
    /// must not matter.
    #[test]
    fn an_unproven_call_stays() {
        let one = "(param f64) (result f64)";
        for body in [
            // Nothing, another NaN, and the wrong choice.
            "local.get 0",
            "local.get 0 f64.const nan:0x8000000000001 local.get 0 local.get 0 f64.eq select",
            "local.get 0 f64.const nan:0x4000000000000 local.get 0 local.get 0 f64.eq select",
            "local.get 0 f64.const -nan:0x8000000000000 local.get 0 local.get 0 f64.eq select",
            "local.get 0 f64.const 0 local.get 0 local.get 0 f64.eq select",
            "local.get 0 f64.const nan:0x8000000000000 local.get 0 local.get 0 f64.ne select",
            "f64.const nan:0x8000000000000 local.get 0 local.get 0 local.get 0 f64.eq select",
            // A changed result, a prefix and an unknown but equivalent form.
            "local.get 0 f64.const nan:0x8000000000000 local.get 0 local.get 0 f64.eq select f64.neg",
            "nop local.get 0 f64.const nan:0x8000000000000 local.get 0 local.get 0 f64.eq select",
            "(local f64) local.get 0 f64.const nan:0x8000000000000 local.get 0 local.get 0 f64.eq select",
        ] {
            let text = format!(
                "(module (func $canonical_arithmetic_nan (export \"canonical_arithmetic_nan\") {one} {body})
                 (func {one} local.get 0 f64.sqrt call $canonical_arithmetic_nan))"
            );
            assert_eq!(normalized(&text, 0), (1, 0), "{text}");
        }
        let body =
            "local.get 0 f64.const nan:0x8000000000000 local.get 0 local.get 0 f64.eq select";
        for text in [
            // The exact body, but local 0 is not the operand on the top.
            format!(
                "(module (func $h (param f64 f64) (result f64) {body})
                 (func {one} local.get 0 local.get 0 f64.sqrt call $h))"
            ),
            // The import has the index that the helper has among the bodies.
            format!(
                "(module (import \"m\" \"canonical_arithmetic_nan\" (func $i {one}))
                 {EXACT} (func {one} local.get 0 f64.sqrt call $i))"
            ),
            // The next function after the helper.
            format!(
                "(module {EXACT} (func $n {one} local.get 0)
                 (func {one} local.get 0 f64.sqrt call $n))"
            ),
            // Another instruction or the end of a block comes first.
            format!(
                "(module {EXACT} (func {one} (local f64)
                 local.get 0 f64.sqrt local.tee 1 call $h drop local.get 1))"
            ),
            format!("(module {EXACT} (func {one} local.get 0 f64.sqrt nop call $h))"),
            format!(
                "(module {EXACT} (func {one} (block (result f64)
                 local.get 0 f64.sqrt) call $h))"
            ),
            // The call takes another operand.
            format!(
                "(module {EXACT} (func (param f64) (result f64 f64)
                 local.get 0 f64.sqrt local.get 0 call $h))"
            ),
            // Other calls of the helper.
            format!("(module {EXACT} (func {one} local.get 0 f64.sqrt return_call $h))"),
            format!(
                "(module (type $t (func {one})) {EXACT} (elem declare func $h)
                 (func {one} local.get 0 f64.sqrt ref.func $h call_ref $t))"
            ),
        ] {
            // The callee is function 0 or 1. Neither call may disappear.
            for helper in [0, 1] {
                assert_eq!(normalized(&text, helper), (1, 0), "{text}");
            }
        }
    }
}
