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
//!
//! An operation needs no canonical result if its only reader is another one
//! (#904). A NaN operand gives a NaN whatever its bits are, and the reader
//! fixes those. This also drops the helper call of the operation. The emitter
//! still writes every call, so raw modules defer nothing.
use std::{
    collections::{HashMap, HashSet},
    io,
};
use wasm_encoder::{
    CodeSection, Function,
    Instruction::*,
    Module, RawSection, ValType,
    reencode::{Reencode, RoundtripReencoder},
};
use wasmparser::{
    CompositeInnerType, FuncType, Operator, OperatorsReader, Parser, Payload, TypeRef,
};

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

/// The length of a call of a proven helper at the current position, or 0. It
/// decodes no other instruction and does not copy the control stack of `ops`.
fn helper_call(ops: &OperatorsReader, helpers: &HashSet<u32>) -> usize {
    if helpers.is_empty() {
        return 0;
    }
    let mut next = ops.get_binary_reader();
    let start = next.original_position();
    // `call` and its index. A tail call has another opcode.
    match (next.read_u8(), next.read_var_u32()) {
        (Ok(0x10), Ok(f)) if helpers.contains(&f) => next.original_position() - start,
        _ => 0,
    }
}

/// A `local.set` or `local.tee`.
struct Write {
    local: u32,
    reads: usize,
    /// The height and the identity of the innermost frame around it.
    height: usize,
    frame: usize,
    /// The number of open loops.
    loops: usize,
}

/// Which arithmetic operations of a function, by their order, leave a NaN as
/// it is because another one of them is the only reader of the result. The
/// result reaches it on the operand stack or through one local. Only constants,
/// local accesses and arithmetic may lie between the two, so nothing there can
/// branch, trap, call or observe the result.
fn deferred(ops: OperatorsReader, helpers: &HashSet<u32>) -> io::Result<Vec<bool>> {
    let mut deferred = vec![];
    // Operations with a reader if the write is only read once.
    let mut stored = vec![];
    // The operand stack since the last instruction of another kind, and the
    // locals written since. Each value has its operation, if that is known,
    // and the write that it was read from. A missing operand is unknown.
    let mut stack: Vec<Option<(usize, Option<usize>)>> = vec![];
    let mut held: HashMap<u32, (usize, usize)> = HashMap::new();
    // A read gets the value of the last write before it in the code if the
    // frame around that write is still open and no open loop began after it:
    // a branch from elsewhere cannot enter the code between the two. Any other
    // read may get the value of every write, so its local is `shared`.
    let mut writes: Vec<Write> = vec![];
    let mut last: HashMap<u32, usize> = HashMap::new();
    let mut shared = HashSet::new();
    let (mut frames, mut begun, mut loops) = (vec![(0, false)], 0, 0);
    let mut arithmetic = false;
    for op in ops {
        let op = op.map_err(io::Error::other)?;
        let follows = std::mem::replace(&mut arithmetic, is_arithmetic(&op));
        match op {
            _ if arithmetic => {
                let operands = if op == Operator::F64Sqrt { 1 } else { 2 };
                for _ in 0..operands {
                    match stack.pop().flatten() {
                        Some((from, None)) => deferred[from] = true,
                        Some((from, Some(write))) => stored.push((from, write)),
                        None => {}
                    }
                }
                stack.push(Some((deferred.len(), None)));
                deferred.push(false);
            }
            // `normalize` drops this call in any case.
            Operator::Call { function_index } if follows && helpers.contains(&function_index) => {}
            Operator::I32Const { .. }
            | Operator::I64Const { .. }
            | Operator::F32Const { .. }
            | Operator::F64Const { .. } => stack.push(None),
            Operator::LocalGet { local_index } => {
                match last.get(&local_index).map(|&w| &mut writes[w]) {
                    Some(w)
                        if w.loops == loops
                            && frames.get(w.height).is_some_and(|f| f.0 == w.frame) =>
                    {
                        w.reads += 1;
                    }
                    _ => {
                        shared.insert(local_index);
                    }
                }
                stack.push(held.get(&local_index).map(|&(from, w)| (from, Some(w))));
            }
            Operator::LocalSet { local_index } | Operator::LocalTee { local_index } => {
                let value = stack.pop().flatten();
                held.remove(&local_index);
                if matches!(op, Operator::LocalTee { .. }) {
                    // The stack keeps a second copy.
                    stack.push(None);
                } else if let Some((from, None)) = value {
                    held.insert(local_index, (from, writes.len()));
                }
                last.insert(local_index, writes.len());
                writes.push(Write {
                    local: local_index,
                    reads: 0,
                    height: frames.len() - 1,
                    frame: frames.last().map_or(0, |f| f.0),
                    loops,
                });
            }
            _ => {
                stack.clear();
                held.clear();
                let ends = matches!(
                    op,
                    Operator::End
                        | Operator::Else
                        | Operator::Catch { .. }
                        | Operator::CatchAll
                        | Operator::Delegate { .. }
                );
                if ends && let Some((_, true)) = frames.pop() {
                    loops -= 1;
                }
                let is_loop = matches!(op, Operator::Loop { .. });
                if is_loop
                    || matches!(
                        op,
                        Operator::Block { .. }
                            | Operator::If { .. }
                            | Operator::Else
                            | Operator::TryTable { .. }
                            | Operator::Try { .. }
                            | Operator::Catch { .. }
                            | Operator::CatchAll
                    )
                {
                    begun += 1;
                    frames.push((begun, is_loop));
                    loops += usize::from(is_loop);
                }
            }
        }
    }
    for (from, write) in stored {
        let Write { local, reads, .. } = &writes[write];
        deferred[from] = *reads == 1 && !shared.contains(local);
    }
    Ok(deferred)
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
                let mut bare = vec![].into_iter();
                while !ops.eof() {
                    if !is_arithmetic(&ops.read().map_err(io::Error::other)?) {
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
                        let ops = body.get_operators_reader().map_err(io::Error::other)?;
                        bare = deferred(ops, &guest.helpers)?.into_iter();
                    }
                    let (f, slot) = output.as_mut().unwrap();
                    let end = ops.original_position();
                    f.raw(bytes[start..end].iter().copied());
                    start = end;
                    if !bare.next().unwrap_or(false) {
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
                    // The result is canonical now, or its reader makes it so.
                    // A proven helper adds nothing. No branch can enter between
                    // two adjacent instructions. Leave out a plain call, no
                    // tail call.
                    let call = helper_call(&ops, &guest.helpers);
                    if call > 0 {
                        ops.read().map_err(io::Error::other)?;
                        start += call;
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

    /// Normalizes `text` and returns the number of operations, of dropped
    /// calls and of operations without the sequence. Without the sequences,
    /// the bodies must be the original ones except for calls of function
    /// `helper` that directly follow an operation. No other section may change.
    fn normalized(text: &str, helper: u32) -> (usize, usize, usize) {
        let bytes = compile(text);
        let out = normalize(bytes.clone()).unwrap();
        validate(&out);
        let (before, sections) = parts(&bytes);
        let (after, kept) = parts(&out);
        assert_eq!(sections, kept, "{text}");
        assert_eq!(before.len(), after.len(), "{text}");
        let (mut arithmetic, mut dropped, mut bare) = (0, 0, 0);
        for (before, after) in before.iter().zip(&after) {
            let (mut before, mut after) = (before.iter().peekable(), after.as_slice());
            while let Some(op) = before.next() {
                assert_eq!(Some(op), after.first(), "{text}");
                after = &after[1..];
                if !is_arithmetic(op) {
                    continue;
                }
                arithmetic += 1;
                match after {
                    [
                        Operator::LocalTee { local_index: a },
                        Operator::F64Const { value },
                        Operator::LocalGet { local_index: b },
                        Operator::LocalGet { local_index: c },
                        Operator::F64Eq,
                        Operator::Select,
                        rest @ ..,
                    ] if a == b && b == c && value.bits() == 0x7ff8_0000_0000_0000 => after = rest,
                    _ => bare += 1,
                }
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
        (arithmetic, dropped, bare)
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
                assert_eq!(normalized(&text, helper), (1, 1, 0), "{text}");
            }
        }
    }

    #[test]
    fn only_a_call_directly_after_an_operation_is_dropped() {
        // Of two calls in a row, the second one follows no operation. The
        // product has no call, and the sum is its only reader. The sum has a
        // call, but the difference is its only reader too.
        let text = format!(
            "(module {EXACT} (func (param f64 f64) (result f64)
               local.get 0 local.get 1 f64.mul
               local.get 1 f64.add call $h
               local.get 0 f64.sub call $h call $h)
             (func (param f64) (result f64) local.get 0 f64.sqrt))"
        );
        assert_eq!(normalized(&text, 0), (4, 2, 2));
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
        assert_eq!(normalized(&text, 1), (1, 1, 0));
    }

    /// A module with the helper and one function with `body`. `H` stands for
    /// its call, or for nothing as in the WASI emitter.
    fn chain(body: &str, call: &str) -> String {
        let body = body.replace('H', call);
        format!(
            "(module (memory 1) (global $g (mut f64) (f64.const 0)) (tag $t)
             (type $a (array (mut f64))) {EXACT}
             (func $f (param f64) (result f64) local.get 0)
             (func (param $x f64) (param $y f64) (param $i i32) (param $r (ref $a)) (result f64)
             (local $p f64) (local $q f64) (local $s f64) (local $n i64) {body}))"
        )
    }

    /// Both emitters: the operations and how many of them leave their NaN to
    /// their only reader.
    fn check(body: &str, operations: usize, bare: usize) {
        for call in ["", "call $h"] {
            let text = chain(body, call);
            let (all, dropped, left) = normalized(&text, 0);
            let expected = if call.is_empty() {
                0
            } else {
                body.matches('H').count()
            };
            assert_eq!((all, dropped, left), (operations, expected, bare), "{text}");
        }
    }

    #[test]
    fn a_single_reader_makes_the_result_canonical() {
        for (body, operations, bare) in [
            // On the operand stack, on either side.
            ("local.get $x local.get $y f64.mul H local.get $y f64.add H local.get $x f64.div H f64.sqrt H", 4, 3),
            ("local.get $x local.get $x local.get $y f64.mul H f64.sub H", 2, 1),
            // Through a local, as both emitters write `x + x * y`.
            ("local.get $x local.get $y f64.mul H local.set $p local.get $x local.get $p f64.add H", 2, 1),
            ("local.get $x local.get $y f64.add H local.set $p local.get $x local.get $y f64.sub H local.set $q
              local.get $p local.get $q f64.mul H local.set $p local.get $p f64.sqrt H", 4, 3),
            ("local.get $x local.get $y f64.mul H local.set $p f64.const 2 local.set $q i64.const 1 local.set $n
              local.get $p local.get $q f64.div H", 2, 1),
            // One local serves several chains, also in the next iteration.
            ("loop local.get $x local.get $y f64.mul H local.set $p local.get $x local.get $p f64.add H local.set $q
              local.get $i br_if 0
              local.get $y local.get $y f64.mul H local.set $p local.get $p local.get $x f64.sub H local.set $q end
              f64.const 0", 4, 2),
            // Another value of the local may cross a guard. Its write is still
            // the last one before its read.
            ("local.get $x local.set $p local.get $i if unreachable end local.get $p global.set $g
              local.get $x local.get $y f64.mul H local.set $p local.get $p local.get $x f64.add H", 2, 1),
            ("local.get $x local.set $p loop local.get $i br_if 0 end local.get $p global.set $g
              local.get $x local.get $y f64.mul H local.set $p local.get $p local.get $x f64.add H", 2, 1),
        ] {
            check(body, operations, bare);
        }
    }

    /// In each body the product keeps its sequence. Where a sum follows, it is
    /// not the only reader or not the next one.
    #[test]
    fn an_observed_result_is_canonical() {
        let product = "local.get $x local.get $y f64.mul H";
        for (rest, operations) in [
            // Every way out: the result, a branch, memory, objects and calls.
            ("", 1),
            ("return", 1),
            ("local.set $p (block (result f64) local.get $p br 0)", 1),
            ("global.set $g f64.const 0", 1),
            (
                "local.set $p i32.const 0 local.get $p f64.store f64.const 0",
                1,
            ),
            (
                "local.set $p local.get $r i32.const 0 local.get $p array.set $a f64.const 0",
                1,
            ),
            ("call $f local.get $x f64.add H", 2),
            (
                "local.set $p local.get $p call $h local.get $x f64.add H",
                2,
            ),
            ("throw $t", 1),
            ("drop f64.const 0", 1),
            // Bits, signs, comparisons, conversions and the other operations.
            ("i64.reinterpret_f64 local.set $n f64.const 0", 1),
            ("f64.neg local.get $x f64.add H", 2),
            ("f64.abs local.get $x f64.add H", 2),
            ("local.get $y f64.copysign local.get $x f64.add H", 2),
            ("local.get $y f64.min local.get $x f64.add H", 2),
            ("f64.floor local.get $x f64.add H", 2),
            ("local.get $x f64.eq drop f64.const 0", 1),
            ("local.get $x f64.lt drop f64.const 0", 1),
            ("f32.demote_f64 f64.promote_f32 local.get $x f64.add H", 2),
            ("i64.trunc_sat_f64_s local.set $n f64.const 0", 1),
            ("local.get $x local.get $i select local.get $x f64.add H", 2),
            // More than one reader.
            ("local.set $p local.get $p local.get $p f64.add H", 2),
            (
                "local.set $p local.get $x local.get $p f64.add H local.get $p f64.lt drop f64.const 0",
                2,
            ),
            (
                "local.set $p local.get $x local.get $p f64.add H drop local.get $i if local.get $p global.set $g end f64.const 0",
                2,
            ),
            ("local.tee $p local.get $x f64.add H drop local.get $p", 2),
            ("local.tee $p local.get $x f64.add H", 2),
            // A second local.
            (
                "local.set $p local.get $p local.set $q local.get $q local.get $x f64.add H",
                2,
            ),
            // Something that can branch, trap or call lies between the two.
            (
                "local.set $p local.get $i if unreachable end local.get $p local.get $x f64.add H",
                2,
            ),
            (
                "local.set $p block local.get $p local.get $x f64.add H global.set $g end f64.const 0",
                2,
            ),
            (
                "local.set $p block local.get $i br_if 0 end local.get $p local.get $x f64.add H",
                2,
            ),
            (
                "local.set $p local.get $r i32.const 0 array.get $a local.get $p f64.add H",
                2,
            ),
            (
                "local.set $p i32.const 0 f64.load local.get $p f64.add H",
                2,
            ),
            (
                "local.set $p i64.const 1 local.get $n i64.div_s local.set $n local.get $x local.get $p f64.add H",
                2,
            ),
            (
                "local.set $p local.get $x call $f local.get $p f64.add H",
                2,
            ),
            ("(block (param f64) (result f64)) local.get $x f64.add H", 2),
        ] {
            check(&format!("{product} {rest}"), operations, 0);
        }
        // The second of two calls stays and reads the product.
        let text = chain(&format!("{product} H local.get $x f64.add H"), "call $h");
        assert_eq!(normalized(&text, 0), (2, 2, 0));
    }

    /// Another read of the local gets the product on some path.
    #[test]
    fn a_later_iteration_or_a_merge_is_a_reader() {
        let sum = "local.get $x local.get $y f64.mul H local.set $p local.get $x local.get $p f64.add H local.set $s";
        for body in [
            // The next iteration.
            format!("loop local.get $p global.set $g {sum} local.get $i br_if 0 end local.get $s"),
            format!(
                "local.get $x local.set $p loop local.get $p global.set $g {sum} local.get $i br_if 0 end local.get $s"
            ),
            // A write in only one arm, or one that a branch skips.
            format!("{sum} local.get $i if local.get $x local.set $p end local.get $p"),
            format!(
                "{sum} local.get $i if local.get $x local.set $p else local.get $p global.set $g end local.get $s"
            ),
            format!("{sum} block local.get $i br_if 0 local.get $x local.set $p end local.get $p"),
            format!("local.get $x local.set $p local.get $i if {sum} end local.get $p"),
            // A handler sees what the body wrote.
            format!(
                "local.get $x local.set $p block try_table (catch_all 0) {sum} throw $t end end local.get $p"
            ),
            // Nothing wrote the initial value, so it may come from the product.
            format!("loop {sum} local.get $i br_if 0 end local.get $p"),
        ] {
            check(&body, 2, 0);
        }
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
            assert_eq!(normalized(&text, 0), (1, 0, 0), "{text}");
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
                assert_eq!(normalized(&text, helper), (1, 0, 0), "{text}");
            }
        }
    }
}
