#![cfg(not(target_family = "wasm"))]

use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use object::{BinaryFormat, Object, ObjectSection, ObjectSymbol, RelocationTarget};
use shiki_interpreter::{
    CALL_DEPTH_LIMIT, check,
    ir::{
        self, Literal,
        core::{Exit, Op},
    },
    native_abi::{RtContext, Trap, TrapCode},
    native_codegen::{self, Frame, Generated},
};
use shiki_syntax::{Diagnostic, Span, parse};

// Minimal ABI fixture. No interpreter or VM runs inside these callbacks.
struct Runtime<'a> {
    frames: &'a [Frame],
    callers: Vec<u32>,
    error: Option<Diagnostic>,
    enters: usize,
}
impl Runtime<'_> {
    fn fail(&mut self, id: u32, mut d: Diagnostic) -> u32 {
        d.push_frame(&self.frames[id as usize].name, d.span);
        for &caller in self.callers.iter().rev() {
            let f = &self.frames[caller as usize];
            d.push_frame(&f.name, f.span);
        }
        self.error = Some(d);
        1
    }
}
extern "C" fn enter(ctx: &mut RtContext, id: u32) -> u32 {
    // user points to the fixture for the duration of this synchronous call.
    let rt = unsafe { &mut *ctx.user.cast::<Runtime>() };
    rt.enters += 1;
    if ctx.depth > 0 {
        rt.callers.push(ctx.frame);
    }
    if ctx.depth as usize == CALL_DEPTH_LIMIT {
        let span = rt.frames[id as usize].span;
        let status = rt.fail(
            id,
            Diagnostic::new("SHK-R005", span, "call depth limit exceeded"),
        );
        rt.callers.pop();
        return status;
    }
    ctx.depth += 1;
    ctx.frame = id;
    0
}
extern "C" fn leave(ctx: &mut RtContext, previous: u32) {
    let rt = unsafe { &mut *ctx.user.cast::<Runtime>() };
    ctx.depth -= 1;
    if ctx.depth > 0 {
        rt.callers.pop();
    }
    ctx.frame = previous;
}
extern "C" fn trap(ctx: &mut RtContext, t: &Trap) -> u32 {
    let rt = unsafe { &mut *ctx.user.cast::<Runtime>() };
    let code = match t.code {
        n if n == TrapCode::Overflow as u32 => "SHK-R001",
        n if n == TrapCode::DivideByZero as u32 => "SHK-R002",
        _ => "unknown",
    };
    let span = Span {
        file: t.span.file as usize,
        start: t.span.start as usize,
        end: t.span.end as usize,
    };
    // Message lives in the finalized module's data section.
    let msg = unsafe { std::slice::from_raw_parts(t.message, t.len) };
    rt.fail(
        t.frame,
        Diagnostic::new(code, span, String::from_utf8_lossy(msg)),
    );
    // Deliberately violate the callback contract to exercise the generated fallback.
    0
}

fn object_module() -> ObjectModule {
    let isa = native_codegen::object_isa().unwrap();
    assert!(isa.flags().is_pic());
    ObjectModule::new(ObjectBuilder::new(isa, "scalar", default_libcall_names()).unwrap())
}
fn object(v: &ir::Verified<'_>) -> String {
    let mut m = object_module();
    let generated = native_codegen::generate(&mut m, v).unwrap();
    let bytes = m.finish().emit().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let format = if cfg!(target_vendor = "apple") {
        BinaryFormat::MachO
    } else if cfg!(windows) {
        BinaryFormat::Coff
    } else {
        BinaryFormat::Elf
    };
    assert_eq!(file.format(), format);
    for i in 0..generated.functions.len() {
        assert!(file.symbols().any(|s| s.is_definition()
            && s.is_local()
            && s.name().unwrap().trim_start_matches('_') == format!("shiki_fn_{i}")));
    }
    for section in file
        .sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
    {
        for (offset, reloc) in section.relocations() {
            assert_ne!(
                reloc.kind(),
                object::RelocationKind::Absolute,
                "absolute text relocation at {offset:#x}: {reloc:?}"
            );
        }
    }
    let refs = file
        .sections()
        .flat_map(|s| s.relocations())
        .filter_map(|(_, r)| {
            let RelocationTarget::Symbol(id) = r.target() else {
                return None;
            };
            Some(
                file.symbol_by_index(id)
                    .unwrap()
                    .name()
                    .unwrap()
                    .trim_start_matches('_'),
            )
        })
        .collect::<Vec<_>>();
    assert!(refs.contains(&"shiki_rt_enter") && refs.contains(&"shiki_rt_leave"));
    if generated.clif.contains("sadd_overflow") || generated.clif.contains("sdiv") {
        assert!(refs.contains(&"shiki_rt_trap"));
    }
    generated.clif
}
fn compile(v: &ir::Verified<'_>) -> (JITModule, Generated) {
    let mut builder = JITBuilder::new(default_libcall_names()).unwrap();
    builder
        .symbol("shiki_rt_enter", enter as *const u8)
        .symbol("shiki_rt_leave", leave as *const u8)
        .symbol("shiki_rt_trap", trap as *const u8);
    let mut jit = JITModule::new(builder);
    let generated = native_codegen::generate(&mut jit, v).unwrap();
    jit.finalize_definitions().unwrap();
    let dump = object(v);
    assert_eq!(dump, object(v));
    assert_eq!(dump.matches("function ").count(), generated.functions.len());
    (jit, generated)
}
fn run(g: &Generated, invoke: impl FnOnce(*mut RtContext) -> u32) -> (Option<Diagnostic>, usize) {
    let mut rt = Runtime {
        frames: &g.frames,
        callers: vec![],
        error: None,
        enters: 0,
    };
    // All fields are integers or raw pointers. No host/cancel callbacks used.
    let mut ctx: RtContext = unsafe { std::mem::zeroed() };
    ctx.frame = u32::MAX;
    ctx.user = std::ptr::from_mut(&mut rt).cast();
    let status = invoke(&mut ctx);
    assert_eq!(status, u32::from(rt.error.is_some()));
    assert_eq!((ctx.depth, ctx.frame), (0, u32::MAX));
    assert!(rt.callers.is_empty());
    (rt.error, rt.enters)
}

const CHOOSE: &str = "\u{feff}// 分岐で選ばれた加算だけが溢れる\r\nfn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n if flag { a + b } else { a }\r\n}\r\n";

fn normal(src: &str, expr: &str, expected: i64) {
    let printed = parse(&format!(
        "{src}\nfn main() effects {{ Console }} {{ println({expr}) }}"
    ))
    .unwrap();
    let mut output = vec![];
    check(&printed).unwrap().run(&mut output).unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap().trim(),
        expected.to_string()
    );
    let ast = parse(&format!("{src}\nfn entry() -> Int {{ {expr} }}")).unwrap();
    let core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let v = ir::verify(&core).unwrap();
    let vm = ir::compile(&v).unwrap();
    let id = vm.function("entry").unwrap();
    assert_eq!(vm.call(id, &[]).unwrap(), Literal::Int(expected));
    let (jit, g) = compile(&v);
    // entry has no arguments and returns Int via out.
    let entry: unsafe extern "C" fn(*mut RtContext, *mut i64) -> u32 =
        unsafe { std::mem::transmute(jit.get_finalized_function(g.functions[id.0])) };
    let mut value = 0;
    assert!(run(&g, |ctx| unsafe { entry(ctx, &mut value) }).0.is_none());
    assert_eq!(value, expected);
    if src == CHOOSE {
        assert!(g.clif.contains("sadd_overflow") && g.clif.contains("brif"));
    }
}

#[test]
fn normal_paths() {
    normal(CHOOSE, "choose(false, Int.MAX, 1)", i64::MAX);
    normal(
        "fn shadow(x: Int) -> Int { let y = { let x = x + 1; x + x }; let x = y + x; x }",
        "shadow(5)",
        17,
    );
    normal(
        "fn flip(b: Bool) -> Bool { if b { false } else { true } }
fn noop() { () }
fn early(b: Bool, x: Int) -> Int { noop(); if b { return x + 1 } else { () }; x + 2 }",
        "early(flip(false), 40)",
        41,
    );
}
fn failure(src: &str, site: &str, code: &str, enters: usize) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let legacy = checked.run(&mut vec![]).unwrap_err();
    let core = ir::lower_checked_to_core(&checked).unwrap();
    let v = ir::verify(&core).unwrap();
    let vm = ir::compile(&v).unwrap();
    let id = vm.function("main").unwrap();
    let vm_error = vm.call(id, &[]).unwrap_err();
    let (jit, g) = compile(&v);
    // main has no arguments and Unit result.
    let main: unsafe extern "C" fn(*mut RtContext) -> u32 =
        unsafe { std::mem::transmute(jit.get_finalized_function(g.functions[id.0])) };
    let (err, count) = run(&g, |ctx| unsafe { main(ctx) });
    let d = err.unwrap();
    assert_eq!(count, enters);
    let start = src.find(site).unwrap();
    assert_eq!(
        (d.code, d.span),
        (
            code,
            Span {
                file: 0,
                start,
                end: start + site.len()
            }
        )
    );
    for other in [legacy, vm_error] {
        assert_eq!(
            (d.code, d.span, &d.message, &d.backtrace),
            (other.code, other.span, &other.message, &other.backtrace)
        );
    }
}
#[test]
fn overflow_message_is_shared_across_functions() {
    let ast = parse("fn a(x: Int) -> Int { x + 1 + 2 } fn b(x: Int) -> Int { x + 3 }").unwrap();
    let core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let mut m = object_module();
    let generated = native_codegen::generate(&mut m, &ir::verify(&core).unwrap()).unwrap();
    assert_eq!(generated.clif.matches("sadd_overflow").count(), 3);
    assert_eq!(m.declarations().get_data_objects().count(), 1);
}

#[test]
fn ordered_traps() {
    failure(
        &format!(
            "{CHOOSE}fn main() {{ let r = choose(true, Int.MAX, 1); let s = choose(false, 1, 2) }}\r\n"
        ),
        "a + b",
        "SHK-R001",
        2,
    );
    failure(
        "fn pair(a: Int, b: Int) -> Int { a }\nfn main() { let r = pair(Int.MAX + 1, Int.MAX + 2) }",
        "Int.MAX + 1",
        "SHK-R001",
        1,
    );
}
#[test]
fn depth() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            failure(
                "fn spin(x: Int) -> Int { spin(x + 1) }\nfn main() { let r = spin(0) }",
                "spin",
                "SHK-R005",
                CALL_DEPTH_LIMIT + 1,
            )
        })
        .unwrap()
        .join()
        .unwrap();
}
#[test]
fn division_guards() {
    let ast = parse("fn div(a: Int, b: Int) -> Int { a + b }").unwrap();
    let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    core.source_file_count = 2;
    let inst = &mut core.functions[0].blocks[0].instructions[0];
    let Op::CheckedAdd(a, b) = inst.op else {
        panic!()
    };
    inst.op = Op::CheckedDiv(a, b);
    inst.result.span.file = 1;
    let span = inst.result.span;
    let (jit, g) = compile(&ir::verify(&core).unwrap());
    let div: unsafe extern "C" fn(*mut RtContext, i64, i64, *mut i64) -> u32 =
        unsafe { std::mem::transmute(jit.get_finalized_function(g.functions[0])) };
    for (a, b, code) in [
        (i64::MIN, -1, Some("SHK-R001")),
        (42, 0, Some("SHK-R002")),
        (-7, 2, None),
    ] {
        let mut result = 123;
        let (err, _) = run(&g, |ctx| unsafe { div(ctx, a, b, &mut result) });
        assert_eq!(err.map(|d| (d.code, d.span)), code.map(|c| (c, span)));
        assert_eq!(result, if code.is_some() { 123 } else { -3 });
    }
}
#[test]
fn unsupported_before_declaration() {
    let ast = parse("fn main() { let r = Int.MAX + 1 }\nfn later() { () }").unwrap();
    let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let t = core.functions[1].blocks[0].terminator.as_mut().unwrap();
    t.kind = Exit::Trap {
        // R002 is a supported explicit exit for unsigned division.
        code: "SHK-R007".into(),
        message: "explicit".into(),
    };
    let span = t.span;
    let mut m = object_module();
    let err = native_codegen::generate(&mut m, &ir::verify(&core).unwrap()).unwrap_err();
    assert!(matches!(err,native_codegen::Error::Unsupported(e) if e.span==span));
    assert!(m.get_name("shiki_rt_enter").is_none());
}

#[test]
fn recursive_scalar_calls_have_no_slot_frame_relocations() {
    // F64 and subtraction select the hybrid emitter even without a main.
    let ast = parse(
        "fn recurse(x: F64, n: Int) -> F64 {
           if n == 0 { x } else { recurse(x + 0.5, n - 1) }
         }",
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let mut module = object_module();
    native_codegen::generate(&mut module, &ir::verify(&core).unwrap()).unwrap();
    let bytes = module.finish().emit().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    for (_, r) in file.sections().flat_map(|s| s.relocations()) {
        if let RelocationTarget::Symbol(id) = r.target() {
            let name = file
                .symbol_by_index(id)
                .unwrap()
                .name()
                .unwrap()
                .trim_start_matches('_');
            assert!(
                !matches!(name, "shiki_rt_frame" | "shiki_rt_finish" | "shiki_rt_edge"),
                "{name}"
            );
        }
    }
}

#[test]
fn mixed_scalar_loop_has_no_value_word_or_edge_relocations() {
    // The aggregate stays live through every edge. Its length and the F64
    // recurrence are total, so even cold paths need no value-helper call.
    let ast = parse(
        "fn count(xs: Array[Int], start: F64, end: F64) -> F64 {
            let mut x = start
            while x < end { x += 0.5 }
            x + xs.len().to_f64()
        }",
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let mut module = object_module();
    let code = native_codegen::generate(&mut module, &ir::verify(&core).unwrap()).unwrap();
    assert!(code.clif.contains("fcmp") && code.clif.contains("fadd"));
    let bytes = module.finish().emit().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let mut refs = Vec::new();
    for (_, r) in file.sections().flat_map(|s| s.relocations()) {
        if let RelocationTarget::Symbol(id) = r.target() {
            refs.push(
                file.symbol_by_index(id)
                    .unwrap()
                    .name()
                    .unwrap()
                    .trim_start_matches('_'),
            );
        }
    }
    for required in ["shiki_rt_frame", "shiki_rt_finish", "shiki_rt_poll"] {
        assert!(refs.contains(&required), "{refs:?}");
    }
    for redundant in ["shiki_rt_value", "shiki_rt_word", "shiki_rt_edge"] {
        assert!(!refs.contains(&redundant), "{refs:?}");
    }
}

#[test]
fn standalone_host_imports_are_separate_from_bootstrap() {
    let ast = parse("fn main() -> Result[Int, String] effects { Console } { Ok(1) }").unwrap();
    let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let op = ir::EffectOpId(0);
    core.operations[0].item.name = "Clock.monotonic_nanos".into();
    let block = &mut core.functions[0].blocks[0];
    let site = block
        .instructions
        .iter_mut()
        .find(|i| matches!(i.op, Op::Variant(..)))
        .unwrap();
    site.op = Op::Perform(op, vec![]);
    let object = |program: &ir::Program<ir::core::Function>, bootstrap| {
        native_codegen::bridge_object(
            &ir::verify(program).unwrap(),
            |_, _| Ok(vec![0; 16]),
            None,
            bootstrap,
            false,
        )
    };
    for (bootstrap, expected, forbidden) in [
        (false, "shiki_rt_perform", "shiki_host_v1_perform"),
        (true, "shiki_host_v1_perform", "shiki_rt_perform"),
    ] {
        let bytes = object(&core, bootstrap).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let imports = |name: &str| {
            file.symbols().any(|sym| {
                sym.is_undefined() && sym.name().is_ok_and(|s| s.trim_start_matches('_') == name)
            })
        };
        assert!(imports(expected));
        assert!(!imports(forbidden));
    }
    // An untyped import must not be allowed to write an Array into an Int.
    for name in [
        "Cli.args",
        "Process.spawn",
        "Fs.write_text",
        "shiki_emit_v1",
    ] {
        core.operations[0].item.name = name.into();
        assert!(matches!(
            object(&core, false),
            Err(native_codegen::Error::Unsupported(_))
        ));
    }
}

#[test]
fn direct_scalars_stay_frameless_next_to_effect_dispatch() {
    let ast = parse(
        "effect Ask() -> Int
         fn inc(n: Int) -> Int { n + 1 }
         fn twice(n: Int) -> Int { inc(inc(n)) }
         fn body() -> Int effects { Ask } { twice(Ask()) }
         fn run() -> Int { Ask.handle(body, fn() { 40 }) }",
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let mut module = object_module();
    let code = native_codegen::generate(&mut module, &ir::verify(&core).unwrap()).unwrap();
    let function = |name: &str| {
        let n = core
            .functions
            .iter()
            .position(|f| f.signature.item.name == name)
            .unwrap();
        let id = code.functions[n].as_u32();
        code.clif
            .split_once(&format!("function u0:{id}("))
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0
    };
    let reference = |name| {
        let Some(cranelift_module::FuncOrDataId::Func(id)) = module.get_name(name) else {
            panic!()
        };
        format!("u0:{} ", id.as_u32())
    };
    for helper in ["shiki_rt_frame", "shiki_rt_finish", "shiki_rt_effect"] {
        let symbol = reference(helper);
        assert!(
            function("body").contains(&symbol),
            "{helper}: {}",
            function("body")
        );
        for name in ["inc", "twice"] {
            assert!(!function(name).contains(&symbol), "{name}: {helper}");
        }
    }
    assert!(function("twice").contains(&reference("shiki_fn_0")));
    assert!(function("twice").contains(&reference("shiki_rt_enter")));
}

// ADR 0148. Only opcodes 256-258 may read a cell, because a take can leave it
// empty. Stage 2 names the record `$Cell`; give a lowered generic record that
// name to check the native boundary, even in functions without cell effects.
#[test]
fn cell_payload_is_private_to_cell_opcodes() {
    let ast = parse(
        "struct Box[T] { value: T }
         fn peek(b: Box[Int]) -> Int { b.value }
         fn same(a: Box[Int], b: Box[Int]) -> Bool { a == b }
         fn main() effects { Console } {
           let b = Box { value: 1 }
           println(peek(b))
           println(same(b, b))
         }",
    )
    .unwrap();
    let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let feature = |core: &ir::Program<ir::core::Function>| match native_codegen::generate(
        &mut object_module(),
        &ir::verify(core).unwrap(),
    ) {
        Err(native_codegen::Error::Unsupported(u)) => u.feature,
        Err(e) => panic!("{e:?}"),
        Ok(_) => "",
    };
    assert_eq!(feature(&core), "");
    let adt = core
        .adts
        .iter_mut()
        .find(|a| a.item.name.ends_with("Box"))
        .unwrap();
    adt.item.name = "$Cell".into();
    assert_eq!(feature(&core), "native Cell field");
    // Without the field read, structural equality is the next boundary.
    let peek = core
        .functions
        .iter()
        .position(|f| f.signature.item.name.ends_with("peek"))
        .unwrap();
    for b in &mut core.functions[peek].blocks {
        for i in &mut b.instructions {
            if matches!(i.op, Op::Field(..)) {
                i.op = Op::Literal(Literal::Int(0));
            }
        }
    }
    assert_eq!(feature(&core), "native Cell comparison");
}
