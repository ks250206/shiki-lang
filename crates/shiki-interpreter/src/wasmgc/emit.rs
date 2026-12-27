use super::{
    TypeTable,
    types::{field, nullable},
};
use crate::ir::{
    self, IrTy, Literal, Unsupported, ValueId, Verified,
    core::{self, Callee, Compare, Exit, Op},
};
use shiki_syntax::Span;
use wasm_encoder::{
    BlockType::Empty,
    Instruction::*,
    ValType::{I32, I64},
    *,
};

mod intrinsic;
mod sequence;
mod show;
const ENTER: u32 = 0;
const TRAP: u32 = 1;
const PRINT: u32 = 2;

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// Options controlling WasmGC binary emission (ADR 0290).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmitOptions {
    /// Emit `wasm:js-string` built-in imports (`fromCharCodeArray`,
    /// `intoCharCodeArray`, `length`) for host string interop when strings
    /// cross the host boundary. When `false`, emit a pure UTF-8 byte bridge
    /// over `shiki:host` with zero `wasm:js-string` imports.
    pub js_string_builtins: bool,
}

impl Default for EmitOptions {
    fn default() -> Self {
        Self {
            js_string_builtins: true,
        }
    }
}

/// Emit a standalone module with a single entry point and the ADR 0283/0288/0290 imports.
pub fn emit(v: &Verified<'_>) -> Result<Vec<u8>, Unsupported> {
    emit_with_options(v, EmitOptions::default())
}

/// Emit a standalone WasmGC module with explicit [`EmitOptions`].
pub fn emit_with_options(v: &Verified<'_>, options: EmitOptions) -> Result<Vec<u8>, Unsupported> {
    let p = v.program();
    let main = p
        .functions
        .iter()
        .position(|f| matches!(f.signature.item.name.as_str(), "main" | "@::main"))
        .ok_or(unsupported(Span::default(), "missing main"))?;
    let entry = &p.functions[main].signature;
    if !entry.params.is_empty() {
        return Err(unsupported(entry.item.span, "main parameters"));
    }
    let table = TypeTable::build(v)?;
    let mut types = table.section();
    let mut next_ty = table.next_index();

    let needs = intrinsic::host_needs(p, main, options);
    let extern_null = ValType::EXTERNREF;
    let extern_nonnull = ValType::Ref(RefType {
        nullable: false,
        heap_type: HeapType::Abstract {
            shared: false,
            ty: AbstractHeapType::Extern,
        },
    });
    let u16_ty = if needs.js_from_u16 || needs.js_into_u16 {
        let id = next_ty;
        next_ty += 1;
        types.ty().array(&StorageType::I16, true);
        Some(id)
    } else {
        None
    };
    let u16_null = u16_ty.map(|id| {
        ValType::Ref(RefType {
            nullable: true,
            heap_type: HeapType::Concrete(id),
        })
    });
    let mut add_fn_ty = |types: &mut TypeSection, params: &[ValType], results: &[ValType]| -> u32 {
        let id = next_ty;
        next_ty += 1;
        types
            .ty()
            .function(params.iter().copied(), results.iter().copied());
        id
    };

    // Stack helpers, trap, print, and exception tag signature `() -> ()`.
    let ty_frame = add_fn_ty(&mut types, &[I32], &[I32]);
    let ty_trap = add_fn_ty(&mut types, &[I32, I64, I64, I64], &[]);
    let ty_print = add_fn_ty(&mut types, &[I32, I32, I64], &[]);
    let ty_exn = add_fn_ty(&mut types, &[], &[]);
    let mut tags = TagSection::new();
    tags.tag(TagType {
        kind: TagKind::Exception,
        func_type_idx: ty_exn,
    });

    // Capability-gated imports: emit only the exact imports reachable from `main`.
    let mut imports = ImportSection::new();
    let mut next_fn: u32 = 0;
    let mut add_import = |imports: &mut ImportSection, module: &str, name: &str, ty: u32| -> u32 {
        let idx = next_fn;
        next_fn += 1;
        imports.import(module, name, EntityType::Function(ty));
        idx
    };

    let enter_idx = add_import(&mut imports, "shiki:host", "enter", ty_frame);
    let trap_idx = add_import(&mut imports, "shiki:host", "trap", ty_trap);
    let print_idx = add_import(&mut imports, "shiki:host", "print", ty_print);
    debug_assert_eq!((enter_idx, trap_idx, print_idx), (ENTER, TRAP, PRINT));

    let mut host = HostSlots::default();
    if needs.math {
        let ty = add_fn_ty(
            &mut types,
            &[I32, ValType::F64, ValType::F64],
            &[ValType::F64],
        );
        host.math = Some(add_import(&mut imports, "shiki:host", "math", ty));
    }
    if needs.take {
        let ty = add_fn_ty(&mut types, &[I32], &[I32]);
        host.take = Some(add_import(&mut imports, "shiki:host", "take", ty));
    }
    if needs.print_str {
        let ty = add_fn_ty(&mut types, &[I32, extern_null], &[]);
        host.print_str = Some(add_import(&mut imports, "shiki:host", "print_str", ty));
    }
    if needs.take_str {
        let ty = add_fn_ty(&mut types, &[], &[extern_nonnull]);
        host.take_str = Some(add_import(&mut imports, "shiki:host", "take_str", ty));
    }
    if needs.js_from_u16 {
        let ty = add_fn_ty(
            &mut types,
            &[u16_null.unwrap(), I32, I32],
            &[extern_nonnull],
        );
        host.js_from_u16 = Some(add_import(
            &mut imports,
            "wasm:js-string",
            "fromCharCodeArray",
            ty,
        ));
    }
    if needs.js_into_u16 {
        let ty_into = add_fn_ty(&mut types, &[extern_null, u16_null.unwrap(), I32], &[I32]);
        let ty_len = add_fn_ty(&mut types, &[extern_null], &[I32]);
        host.js_into_u16 = Some(add_import(
            &mut imports,
            "wasm:js-string",
            "intoCharCodeArray",
            ty_into,
        ));
        host.js_length = Some(add_import(&mut imports, "wasm:js-string", "length", ty_len));
    }
    if needs.json_parse {
        let ty = if options.js_string_builtins {
            add_fn_ty(&mut types, &[extern_null], &[I32])
        } else {
            add_fn_ty(&mut types, &[], &[I32])
        };
        host.json_parse = Some(add_import(&mut imports, "shiki:json", "parse", ty));
    }
    if needs.json_quote {
        let ty = if options.js_string_builtins {
            add_fn_ty(&mut types, &[extern_null], &[extern_nonnull])
        } else {
            add_fn_ty(&mut types, &[], &[I32])
        };
        host.json_quote = Some(add_import(&mut imports, "shiki:json", "quote", ty));
    }
    if needs.json_next_tag {
        let ty = add_fn_ty(&mut types, &[], &[I32]);
        host.json_next_tag = Some(add_import(&mut imports, "shiki:json", "next_tag", ty));
    }
    if needs.json_next_int {
        let ty = add_fn_ty(&mut types, &[], &[I64]);
        host.json_next_int = Some(add_import(&mut imports, "shiki:json", "next_int", ty));
    }
    if needs.json_next_f64 {
        let ty = add_fn_ty(&mut types, &[], &[ValType::F64]);
        host.json_next_f64 = Some(add_import(&mut imports, "shiki:json", "next_f64", ty));
    }
    if needs.json_next_str {
        let ty = if options.js_string_builtins {
            add_fn_ty(&mut types, &[], &[extern_nonnull])
        } else {
            add_fn_ty(&mut types, &[], &[])
        };
        host.json_next_str = Some(add_import(&mut imports, "shiki:json", "next_str", ty));
    }
    if needs.json_error {
        let ty = if options.js_string_builtins {
            add_fn_ty(&mut types, &[], &[extern_nonnull])
        } else {
            add_fn_ty(&mut types, &[], &[])
        };
        host.json_error = Some(add_import(&mut imports, "shiki:json", "error", ty));
    }
    if needs.regex {
        let ty_exec = if options.js_string_builtins {
            add_fn_ty(
                &mut types,
                &[I32, extern_null, extern_null, extern_null, I64],
                &[I32],
            )
        } else {
            add_fn_ty(&mut types, &[I32, I64], &[I32])
        };
        let ty_int = add_fn_ty(&mut types, &[], &[I64]);
        let ty_str = if options.js_string_builtins {
            add_fn_ty(&mut types, &[], &[extern_nonnull])
        } else {
            add_fn_ty(&mut types, &[], &[])
        };
        host.regex_exec = Some(add_import(&mut imports, "shiki:regex", "exec", ty_exec));
        host.regex_int = Some(add_import(&mut imports, "shiki:regex", "next_int", ty_int));
        host.regex_str = Some(add_import(&mut imports, "shiki:regex", "next_str", ty_str));
    }
    if needs.crypto {
        let ty_arg = add_fn_ty(&mut types, &[I32, I64], &[]);
        let ty_exec = add_fn_ty(&mut types, &[I32, I64], &[I32]);
        let ty_take = add_fn_ty(&mut types, &[I32], &[I32]);
        let ty_err = if options.js_string_builtins {
            add_fn_ty(&mut types, &[], &[extern_nonnull])
        } else {
            add_fn_ty(&mut types, &[], &[])
        };
        host.crypto_arg = Some(add_import(&mut imports, "shiki:crypto", "arg", ty_arg));
        host.crypto_exec = Some(add_import(&mut imports, "shiki:crypto", "exec", ty_exec));
        host.crypto_take = Some(add_import(
            &mut imports,
            "shiki:crypto",
            "take_byte",
            ty_take,
        ));
        host.crypto_error = Some(add_import(&mut imports, "shiki:crypto", "error", ty_err));
    }

    let site_array = next_ty;
    types.ty().array(&StorageType::Val(I32), true);
    next_ty += 1;
    let mut funcs = FunctionSection::new();
    let mut code = CodeSection::new();
    for (sig, body) in [ty_frame, ty_exn, ty_frame]
        .into_iter()
        .zip(site_stack(site_array))
    {
        funcs.function(sig);
        code.function(&body);
    }
    let fn_base = next_fn + funcs.len();
    let mut extra = Extra {
        types,
        next: next_ty,
        push: next_fn,
        fn_base,
        first: fn_base + p.functions.len() as u32,
        options,
        u16_ty,
        host,
        ..Default::default()
    };
    if table.byte_views {
        extra.byte_views = Some(sequence::ByteViews::emit(&table, &mut extra));
    }
    for (me, f) in p.functions.iter().enumerate() {
        let sig = &f.signature;
        let ty = extra.reserve();
        extra.types.ty().function(
            sig.params.iter().map(|a| table.value(&a.ty).unwrap()),
            [table.value(&sig.result).unwrap()],
        );
        funcs.function(ty);
        code.function(&Body::compile(p, me, &table, &mut extra, ty)?);
    }

    // Check `main` returning `Result[_, E]` or `Option[_]` so `Err`/`None`
    // traps with `SHK-R011` matching the interpreter (ADR 0114, ADR 0290).
    let guest_main = emit_main_wrapper(p, main, &table, &mut extra, ty_exn)?;
    // Reject re-entry before changing any state of the outer invocation.
    let mut entry_point = Function::new([]);
    for op in [
        GlobalGet(ACTIVE),
        Call(ENTER),
        Drop,
        I32Const(1),
        GlobalSet(ACTIVE),
        I32Const(0),
        GlobalSet(DEPTH),
        GlobalGet(BASE),
        GlobalSet(STACK),
        I32Const(-1),
        GlobalSet(SITE),
        I32Const(0),
        GlobalSet(FLOOR),
    ] {
        entry_point.instruction(&op);
    }
    if extra.captures {
        for (slot, limit) in (CAPTURES..).zip(CAPTURE_LIMITS) {
            entry_point.instruction(&I32Const(limit));
            entry_point.instruction(&GlobalSet(slot));
        }
    }
    for op in [
        Block(BlockType::Result(ValType::EXNREF)),
        TryTable(Empty, vec![wasm_encoder::Catch::AllRef { label: 0 }].into()),
        Call(guest_main),
    ] {
        entry_point.instruction(&op);
    }
    if guest_main == extra.fn_base + main as u32 {
        entry_point.instruction(&Drop);
    }
    // Clear the stack after unwinding, including on exceptions from JS.
    for op in [
        End,
        I32Const(0),
        GlobalSet(ACTIVE),
        Return,
        End,
        I32Const(0),
        GlobalSet(DEPTH),
        I32Const(0),
        GlobalSet(ACTIVE),
        ThrowRef,
        End,
    ] {
        entry_point.instruction(&op);
    }
    let main_export = extra.helper(ty_exn, entry_point);

    // Export minimal u16 array accessors when `wasm:js-string` is imported so
    // the JS fallback polyfill works on runtimes without `{ builtins: ["js-string"] }`.
    let mut polyfill_exports: Vec<(&str, u32)> = vec![];
    if let Some(u16_id) = u16_ty {
        let u16_ref = u16_null.unwrap();
        if needs.js_from_u16 {
            let sig = extra.reserve();
            extra.types.ty().function([u16_ref, I32], [I32]);
            let mut f = Function::new([]);
            f.instruction(&LocalGet(0))
                .instruction(&LocalGet(1))
                .instruction(&ArrayGetU(u16_id))
                .instruction(&End);
            let idx = extra.helper(sig, f);
            polyfill_exports.push(("__shiki_u16_get", idx));
        }
        if needs.js_into_u16 {
            let sig = extra.reserve();
            extra.types.ty().function([u16_ref, I32, I32], []);
            let mut f = Function::new([]);
            f.instruction(&LocalGet(0))
                .instruction(&LocalGet(1))
                .instruction(&LocalGet(2))
                .instruction(&ArraySet(u16_id))
                .instruction(&End);
            let idx = extra.helper(sig, f);
            polyfill_exports.push(("__shiki_u16_set", idx));
        }
    }

    let mut elements = ElementSection::new();
    if !extra.declared.is_empty() {
        elements.declared(Elements::Functions(extra.declared.into()));
    }
    for (ty, body) in extra.helpers {
        funcs.function(ty);
        code.function(&body);
    }
    let mut globals = GlobalSection::new();
    let counter = GlobalType {
        val_type: I32,
        mutable: true,
        shared: false,
    };
    globals.global(counter, &ConstExpr::i32_const(0));
    globals.global(
        GlobalType {
            val_type: ValType::Ref(RefType {
                nullable: false,
                heap_type: HeapType::Concrete(site_array),
            }),
            mutable: false,
            shared: false,
        },
        &ConstExpr::extended([
            I32Const(crate::CALL_DEPTH_LIMIT as i32),
            ArrayNewDefault(site_array),
        ]),
    );
    globals.global(counter, &ConstExpr::i32_const(0));
    // STACK, SITE, FLOOR and BASE. The host replaces BASE (ADR 0269).
    for value in [STACK_DEFAULT, -1, 0, STACK_DEFAULT] {
        globals.global(
            GlobalType {
                val_type: I32,
                mutable: true,
                shared: false,
            },
            &ConstExpr::i32_const(value),
        );
    }
    if extra.captures || !extra.bench_sinks.is_empty() {
        for limit in CAPTURE_LIMITS {
            globals.global(
                GlobalType {
                    val_type: I32,
                    mutable: true,
                    shared: false,
                },
                &ConstExpr::i32_const(limit),
            );
        }
    }
    // The two slots at CAPTURES are reserved for capture limits. Each specialization
    // gets a private typed sink so even an unused result escapes the call.
    for ty in extra.bench_sinks {
        let init = match ty {
            I32 => ConstExpr::i32_const(0),
            I64 => ConstExpr::i64_const(0),
            ValType::F64 => ConstExpr::f64_const(0.0.into()),
            ValType::F32 => ConstExpr::f32_const(0.0.into()),
            ValType::Ref(r) => ConstExpr::ref_null(r.heap_type),
            ValType::V128 => ConstExpr::v128_const(0),
        };
        globals.global(
            GlobalType {
                val_type: ty,
                mutable: true,
                shared: false,
            },
            &init,
        );
    }
    let mut exports = ExportSection::new();
    exports.export("main", ExportKind::Func, main_export);
    exports.export("__shiki_stack", ExportKind::Global, BASE);
    exports.export("__shiki_site", ExportKind::Func, extra.push + 2);
    for (name, idx) in polyfill_exports {
        exports.export(name, ExportKind::Func, idx);
    }
    let mut m = Module::new();
    m.section(&extra.types)
        .section(&imports)
        .section(&funcs)
        .section(&tags)
        .section(&globals)
        .section(&exports)
        .section(&elements)
        .section(&DataCountSection {
            count: extra.data.len(),
        })
        .section(&code)
        .section(&extra.data);
    m.section(&CustomSection {
        name: "shiki.sites".into(),
        data: serde_json::to_vec(&extra.sites).unwrap().into(),
    });
    let bytes = m.finish();
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default())
        .validate_all(&bytes)
        .map_err(|_| unsupported(entry.item.span, "invalid WasmGC module"))?;
    Ok(bytes)
}

/// If `main` returns `Result[_, E]` or `Option[_]`, emit a `() -> ()` wrapper
/// that traps with `SHK-R011` on `Err(e)` or `None` (matching `check_main_result`
/// in `eval.rs`). Otherwise return `main`'s function index directly.
fn emit_main_wrapper(
    p: &ir::Program<core::Function>,
    main: usize,
    table: &TypeTable,
    extra: &mut Extra,
    ty_void: u32,
) -> Result<u32, Unsupported> {
    let entry = &p.functions[main].signature;
    let IrTy::Adt(adt_id, ref args) = entry.result else {
        return Ok(extra.fn_base + main as u32);
    };
    let adt = &p.adts[adt_id.0];
    let name = adt.item.name.as_str();
    if name != "Result" && name != "Option" {
        return Ok(extra.fn_base + main as u32);
    }
    let ir::Shape::Enum(ref variants) = adt.shape else {
        return Ok(extra.fn_base + main as u32);
    };
    let base_idx = table.index(&entry.result).unwrap();
    let res_val = nullable(table.value(&entry.result).unwrap());
    let main_fn = extra.fn_base + main as u32;
    let span = entry.item.span;
    let site_id = extra.sites.len() as i32;

    if name == "Option" {
        let none_k = variants
            .iter()
            .position(|(n, _)| shiki_syntax::variant_name(&n.name) == "None")
            .unwrap();
        extra.sites.push(serde_json::json!([
            crate::types::display_name(&entry.item.name),
            span.file,
            span.start,
            span.end,
            "SHK-R011",
            "main returned None"
        ]));
        let mut f = Function::new([(1, res_val)]);
        for op in [
            Call(main_fn),
            LocalTee(0),
            RefAsNonNull,
            read(base_idx, 0),
            I32Const(none_k as i32),
            I32Eq,
            If(Empty),
            I32Const(site_id),
            I64Const(0),
            I64Const(0),
            I64Const(0),
            Call(TRAP),
            Throw(0),
            End,
            End,
        ] {
            f.instruction(&op);
        }
        return Ok(extra.helper(ty_void, f));
    }

    // `Result[T, E]`: render `Err(e)` with the unquoted printer for `E`.
    let err_k = variants
        .iter()
        .position(|(n, _)| shiki_syntax::variant_name(&n.name) == "Err")
        .unwrap();
    let err_variant = table.variant(&entry.result, err_k).unwrap();
    let err_ty = &args[1];
    let mut b = Body {
        p,
        f: &p.functions[main],
        table,
        extra,
        locals: std::collections::BTreeMap::new(),
        pc: 0,
        refs: vec![],
        handler: false,
        out: Function::new([]),
    };
    let err_printer = b.printer(err_ty, span)?;
    let recursive = b.is_nested(err_ty).then_some(site_id);
    if recursive.is_some() {
        extra.sites.push(serde_json::json!([
            crate::types::display_name(&entry.item.name),
            span.file,
            span.start,
            span.end,
            "SHK-R005",
            "call depth limit exceeded"
        ]));
    }
    let site_id = extra.sites.len() as i32;
    extra.sites.push(serde_json::json!([
        crate::types::display_name(&entry.item.name),
        span.file,
        span.start,
        span.end,
        "SHK-R011",
        "computed"
    ]));
    let mut f = Function::new([(1, res_val)]);
    for op in [
        Call(main_fn),
        LocalTee(0),
        RefAsNonNull,
        read(base_idx, 0),
        I32Const(err_k as i32),
        I32Eq,
        If(Empty),
    ] {
        f.instruction(&op);
    }
    if let Some(site) = recursive {
        f.instruction(&I32Const(site)).instruction(&GlobalSet(SITE));
    }
    for op in [I32Const(0), I32Const(9), I64Const(0), Call(PRINT)] {
        f.instruction(&op);
    }
    for byte in b"SHK-R011 " {
        f.instruction(&I32Const(0))
            .instruction(&I32Const(3))
            .instruction(&I64Const((*byte).into()))
            .instruction(&Call(PRINT));
    }
    for op in [
        LocalGet(0),
        RefAsNonNull,
        cast(err_variant),
        read(err_variant, 2),
        I32Const(0),
        Call(err_printer),
        I32Const(0),
        I32Const(11),
        I64Const(0),
        Call(PRINT),
        I32Const(site_id),
        I64Const(0),
        I64Const(0),
        I64Const(0),
        Call(TRAP),
        Throw(0),
        End,
        End,
    ] {
        f.instruction(&op);
    }
    Ok(extra.helper(ty_void, f))
}

#[derive(Default, Clone, Copy)]
struct HostSlots {
    math: Option<u32>,
    take: Option<u32>,
    print_str: Option<u32>,
    take_str: Option<u32>,
    js_from_u16: Option<u32>,
    js_into_u16: Option<u32>,
    js_length: Option<u32>,
    json_parse: Option<u32>,
    json_quote: Option<u32>,
    json_next_tag: Option<u32>,
    json_next_int: Option<u32>,
    json_next_f64: Option<u32>,
    json_next_str: Option<u32>,
    json_error: Option<u32>,
    regex_exec: Option<u32>,
    regex_int: Option<u32>,
    regex_str: Option<u32>,
    crypto_arg: Option<u32>,
    crypto_exec: Option<u32>,
    crypto_take: Option<u32>,
    crypto_error: Option<u32>,
}

#[derive(Default)]
struct Extra {
    byte_views: Option<sequence::ByteViews>,
    captures: bool,
    bench_sinks: Vec<ValType>,
    types: TypeSection,
    next: u32,
    push: u32,
    fn_base: u32,
    first: u32,
    options: EmitOptions,
    u16_ty: Option<u32>,
    host: HostSlots,
    helpers: Vec<(u32, Function)>,
    declared: Vec<u32>,
    sites: Vec<serde_json::Value>,
    data: DataSection,
    depths: std::collections::BTreeMap<IrTy, u32>,
    printers: std::collections::BTreeMap<IrTy, u32>,
    /// Structural `value.eq`, `value.cmp` and `value.key` helpers per type.
    compares: std::collections::BTreeMap<(Comparison, IrTy), u32>,
    /// Types that contain themselves and have a printer or comparison.
    cyclic: std::collections::BTreeSet<IrTy>,
    /// Whether a value of the type is or contains one of a recursive type.
    nested: std::collections::BTreeMap<IrTy, bool>,
    tree_access: std::collections::BTreeMap<u32, (u32, u32)>,
    /// The helper that turns the captured host text into a string.
    take: Option<u32>,
    /// UTF-8 <-> UTF-16 `wasm:js-string` conversion helpers.
    to_js_slice: Option<u32>,
    to_js_str: Option<u32>,
    from_js_str: Option<u32>,
    /// Monomorphic intrinsic helpers by intrinsic name.
    named: std::collections::BTreeMap<&'static str, u32>,
}

/// ADR 0439. Mirror compiler/wasmgc.shiki for the Rust backend.
const DEPTH: u32 = 0;
const SITES: u32 = 1;
const ACTIVE: u32 = 2;

/// Push returns the new logical depth, including the last site at the
/// limit. Only the host's trap callback reads the live prefix.
fn site_stack(array: u32) -> [Function; 3] {
    let mut push = Function::new([]);
    for op in [
        GlobalGet(DEPTH),
        I32Const(crate::CALL_DEPTH_LIMIT as i32),
        I32GeU,
        If(Empty),
        I32Const(-1),
        I64Const(0),
        I64Const(0),
        I64Const(0),
        Call(TRAP),
        Throw(0),
        End,
        GlobalGet(SITES),
        GlobalGet(DEPTH),
        LocalGet(0),
        ArraySet(array),
        GlobalGet(DEPTH),
        I32Const(1),
        I32Add,
        GlobalSet(DEPTH),
        GlobalGet(DEPTH),
        End,
    ] {
        push.instruction(&op);
    }
    let mut pop = Function::new([]);
    for op in [GlobalGet(DEPTH), I32Const(1), I32Sub, GlobalSet(DEPTH), End] {
        pop.instruction(&op);
    }
    let mut at = Function::new([]);
    for op in [
        LocalGet(0),
        GlobalGet(DEPTH),
        I32GeU,
        If(Empty),
        I32Const(-1),
        Return,
        End,
        GlobalGet(SITES),
        LocalGet(0),
        ArrayGet(array),
        End,
    ] {
        at.instruction(&op);
    }
    [push, pop, at]
}

/// The remaining engine stack in bytes (ADR 0269 addendum, #641).
const STACK: u32 = 3;
/// The site that reports `SHK-R005` for a recursive helper.
const SITE: u32 = 4;
/// The floor of the budget: 0, and `-CLEANUP` once a trap runs cleanups.
const FLOOR: u32 = 5;
/// The budget of a new entry. The benchmark sinks follow the two capture
/// budgets.
const BASE: u32 = 6;
const CAPTURES: u32 = 7;
/// The closures and captured values of one entry.
const CAPTURE_LIMITS: [i32; 2] = [65536, 1 << 20];
/// The bytes for the cleanups that run after a trap.
const CLEANUP: i32 = 32768;
/// The Wasmtime default of 512 KiB without `CLEANUP` and without 32 KiB for
/// leaf helpers and one uncharged frame. A host that knows its stack raises
/// it through the `__shiki_stack` export.
const STACK_DEFAULT: i32 = 458752;
/// One frame of a recursive printer or comparison.
const HELPER_FRAME: i32 = 256;
/// The engine allocates a frame before the function can check it. Above this
/// size a small guard function checks the budget first.
const LARGE_FRAME: i32 = 16384;

/// An upper bound of the V8 frame of `f` with `locals` Wasm locals. The
/// constant covers four operands. V8 spills the operands of a wider
/// operation and passes them on the stack.
fn frame_bytes(f: &core::Function, locals: usize) -> i32 {
    let params = f.signature.params.len();
    let mut uses = vec![];
    let mut wide = 4;
    for b in &f.blocks {
        for i in &b.instructions {
            uses.clear();
            op_uses(&i.op, &mut uses);
            wide = wide.max(uses.len());
        }
        if let Some(t) = &b.terminator {
            uses.clear();
            exit_uses(&t.kind, &mut uses);
            wide = wide.max(uses.len());
        }
    }
    let bytes = (128 + 20 * locals + 8 * params + 16 * (wide - 4)) as i32;
    // A guard function passes the parameters on.
    if bytes > LARGE_FRAME {
        bytes + 64 + 24 * params as i32
    } else {
        bytes
    }
}

/// Whether the budget cannot pay `bytes` more.
fn exhausted(bytes: i32) -> [Instruction<'static>; 5] {
    [
        GlobalGet(STACK),
        I32Const(bytes),
        I32Sub,
        GlobalGet(FLOOR),
        I32LtS,
    ]
}

/// The arguments of a direct self call that ends `b` and whose result is
/// returned unchanged, through the empty joins of `if` and `match`.
fn self_tail<'f>(
    f: &'f core::Function,
    me: usize,
    b: &'f core::BasicBlock,
) -> Option<&'f [ValueId]> {
    let last = b.instructions.last()?;
    let Op::Call {
        target: Callee::Direct(id),
        ref args,
        ..
    } = last.op
    else {
        return None;
    };
    if id.0 != me {
        return None;
    }
    let mut value = last.result.id;
    let mut at = b;
    for _ in &f.blocks {
        match &at.terminator.as_ref()?.kind {
            Exit::Return(v) => return (*v == value).then_some(args),
            Exit::Jump(e) if e.args == [value] => {
                at = &f.blocks[e.target.0];
                if !at.instructions.is_empty() {
                    return None;
                }
                value = at.params[0].id;
            }
            _ => return None,
        }
    }
    None
}

impl Extra {
    fn reserve(&mut self) -> u32 {
        let i = self.next;
        self.next += 1;
        i
    }
    fn helper(&mut self, sig: u32, body: Function) -> u32 {
        let id = self.first + self.helpers.len() as u32;
        self.helpers.push((sig, body));
        id
    }
}
fn read(ty: u32, k: usize) -> Instruction<'static> {
    StructGet {
        struct_type_index: ty,
        field_index: k as u32,
    }
}
fn cast(ty: u32) -> Instruction<'static> {
    RefCastNonNull(HeapType::Concrete(ty))
}
/// How a record counts its depth: one above its deepest field, the depth
/// of one field, or 1.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nest {
    Fields,
    Field(usize),
    Tree(usize),
    One,
}
/// How `structural` compares two values. `Order` follows the declarations and
/// `Key` the names of variants and fields (ADR 0104).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Comparison {
    Equal,
    Order,
    Key,
}

struct Body<'a> {
    p: &'a ir::Program<core::Function>,
    f: &'a core::Function,
    table: &'a TypeTable,
    extra: &'a mut Extra,
    locals: std::collections::BTreeMap<ValueId, (u32, &'a IrTy)>,
    pc: u32,
    refs: Vec<bool>,
    handler: bool,
    out: Function,
}
fn op_uses(op: &Op, out: &mut Vec<ValueId>) {
    match op {
        Op::Literal(_) | Op::Text(_) | Op::NativeCallCheck(_) => {}
        Op::Not(x)
        | Op::CheckedNeg(x)
        | Op::Field(x, _)
        | Op::IsVariant(x, _)
        | Op::Capture(x, _)
        | Op::Closure(_, x)
        | Op::Length(x)
        | Op::ByteLength(x)
        | Op::Own(x) => out.push(*x),
        Op::CheckedAdd(x, y)
        | Op::CheckedSub(x, y)
        | Op::CheckedMul(x, y)
        | Op::CheckedDiv(x, y)
        | Op::CheckedRem(x, y)
        | Op::Compare(_, x, y)
        | Op::Index(x, y)
        | Op::Push(x, y)
        | Op::Handle(_, x, y)
        | Op::Concat(x, y) => {
            out.push(*x);
            out.push(*y);
        }
        Op::HandleGroup(_, body, clauses) => {
            out.push(*body);
            out.extend(clauses.iter().map(|c| c.1));
        }
        Op::View { source, start, end } => {
            out.push(*source);
            out.push(*start);
            out.push(*end);
        }
        Op::Update {
            source,
            index,
            value,
        } => {
            out.push(*source);
            out.push(*index);
            out.push(*value);
        }
        Op::Record(fs) => out.extend(fs.iter().map(|(_, v)| *v)),
        Op::Variant(_, xs)
        | Op::Array(xs)
        | Op::Environment(_, xs)
        | Op::Perform(_, xs)
        | Op::NativeText(xs)
        | Op::Intrinsic(_, xs) => out.extend(xs.iter().copied()),
        Op::MakeDyn { value, .. } => out.push(*value),
        Op::Call { target, args, .. } => {
            match target {
                Callee::Direct(_) => {}
                Callee::Closure(x) | Callee::Dyn { receiver: x, .. } => out.push(*x),
            }
            out.extend(args.iter().copied());
        }
    }
}

fn exit_uses(exit: &Exit, out: &mut Vec<ValueId>) {
    match exit {
        Exit::Return(x) => out.push(*x),
        Exit::TailJump(e) | Exit::Jump(e) => out.extend(e.args.iter().copied()),
        Exit::Branch {
            condition,
            then_,
            else_,
        } => {
            out.push(*condition);
            out.extend(then_.args.iter().copied());
            out.extend(else_.args.iter().copied());
        }
        Exit::Switch {
            value,
            cases,
            default,
        } => {
            out.push(*value);
            for c in cases {
                out.extend(c.edge.args.iter().copied());
            }
            if let Some(e) = default {
                out.extend(e.args.iter().copied());
            }
        }
        Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
    }
}

fn exit_succs(exit: &Exit, unwind: Option<ir::BlockId>, out: &mut Vec<usize>) {
    match exit {
        Exit::TailJump(e) | Exit::Jump(e) => out.push(e.target.0),
        Exit::Branch { then_, else_, .. } => {
            out.push(then_.target.0);
            out.push(else_.target.0);
        }
        Exit::Switch { cases, default, .. } => {
            for c in cases {
                out.push(c.edge.target.0);
            }
            if let Some(e) = default {
                out.push(e.target.0);
            }
        }
        Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
    }
    if let Some(h) = unwind {
        out.push(h.0);
    }
}

impl<'a> Body<'a> {
    fn compile(
        p: &'a ir::Program<core::Function>,
        me: usize,
        table: &'a TypeTable,
        extra: &'a mut Extra,
        sig: u32,
    ) -> Result<Function, Unsupported> {
        let f = &p.functions[me];
        let mut locals = std::collections::BTreeMap::new();
        let mut types = vec![];
        // Liveness-based local coloring across basic blocks: keeps WasmGC
        // local counts tiny even on large functions with hundreds of SSA block
        // parameters (e.g. `std.schema.validate_value`), preventing V8
        // Turboshaft `WasmGCTypeAnalyzer::CreateMergeSnapshot` Zone OOM.
        let n_blocks = f.blocks.len();
        let mut def_block: std::collections::HashMap<ValueId, usize> =
            std::collections::HashMap::new();
        let mut cross_block: std::collections::HashSet<ValueId> = std::collections::HashSet::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for d in &b.params {
                def_block.insert(d.id, bi);
                cross_block.insert(d.id);
            }
            for i in &b.instructions {
                def_block.insert(i.result.id, bi);
            }
        }
        let mut uses = Vec::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for i in &b.instructions {
                uses.clear();
                op_uses(&i.op, &mut uses);
                for &v in &uses {
                    if def_block.get(&v).copied() != Some(bi) {
                        cross_block.insert(v);
                    }
                }
            }
            if let Some(t) = &b.terminator {
                uses.clear();
                exit_uses(&t.kind, &mut uses);
                for &v in &uses {
                    if def_block.get(&v).copied() != Some(bi) {
                        cross_block.insert(v);
                    }
                }
            }
        }

        // Function parameters MUST occupy slots 0..params.len() in order.
        if let Some(entry) = f.blocks.first() {
            for d in &entry.params {
                locals.insert(d.id, (types.len() as u32, &d.ty));
                types.push(nullable(table.value(&d.ty).unwrap()));
            }
        }

        // Index all non-parameter cross-block values for bitset liveness & coloring.
        let mut cb_list: Vec<(ValueId, &'a IrTy, usize)> = Vec::new();
        let mut cb_index: std::collections::HashMap<ValueId, usize> =
            std::collections::HashMap::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            if bi > 0 {
                for d in &b.params {
                    let idx = cb_list.len();
                    cb_list.push((d.id, &d.ty, bi));
                    cb_index.insert(d.id, idx);
                }
            }
            for i in &b.instructions {
                if cross_block.contains(&i.result.id) {
                    let idx = cb_list.len();
                    cb_list.push((i.result.id, &i.result.ty, bi));
                    cb_index.insert(i.result.id, idx);
                }
            }
        }

        let m = cb_list.len();
        if m > 0 {
            let v_words = m.div_ceil(64);
            let mut b_use = vec![vec![0u64; v_words]; n_blocks];
            let mut b_def = vec![vec![0u64; v_words]; n_blocks];
            let mut succs = vec![Vec::new(); n_blocks];
            for (bi, b) in f.blocks.iter().enumerate() {
                for d in &b.params {
                    if let Some(&k) = cb_index.get(&d.id) {
                        b_def[bi][k / 64] |= 1u64 << (k % 64);
                    }
                }
                for i in &b.instructions {
                    uses.clear();
                    op_uses(&i.op, &mut uses);
                    for &v in &uses {
                        if let Some(&k) = cb_index.get(&v)
                            && (b_def[bi][k / 64] & (1u64 << (k % 64))) == 0
                        {
                            b_use[bi][k / 64] |= 1u64 << (k % 64);
                        }
                    }
                    if let Some(&k) = cb_index.get(&i.result.id) {
                        b_def[bi][k / 64] |= 1u64 << (k % 64);
                    }
                }
                if let Some(t) = &b.terminator {
                    uses.clear();
                    exit_uses(&t.kind, &mut uses);
                    for &v in &uses {
                        if let Some(&k) = cb_index.get(&v)
                            && (b_def[bi][k / 64] & (1u64 << (k % 64))) == 0
                        {
                            b_use[bi][k / 64] |= 1u64 << (k % 64);
                        }
                    }
                    exit_succs(&t.kind, b.unwind, &mut succs[bi]);
                }
            }

            let mut live_in = vec![vec![0u64; v_words]; n_blocks];
            let mut live_out = vec![vec![0u64; v_words]; n_blocks];
            let mut changed = true;
            while changed {
                changed = false;
                for bi in (0..n_blocks).rev() {
                    for &s in &succs[bi] {
                        for w in 0..v_words {
                            let next = live_out[bi][w] | live_in[s][w];
                            if next != live_out[bi][w] {
                                live_out[bi][w] = next;
                                changed = true;
                            }
                        }
                    }
                    for w in 0..v_words {
                        let next = b_use[bi][w] | (live_out[bi][w] & !b_def[bi][w]);
                        if next != live_in[bi][w] {
                            live_in[bi][w] = next;
                            changed = true;
                        }
                    }
                }
            }

            // Build per-value block-liveness bitsets (def block U live_in U live_out).
            let b_words = n_blocks.div_ceil(64);
            let mut val_blocks = vec![vec![0u64; b_words]; m];
            for (k, &(_, _, bi)) in cb_list.iter().enumerate() {
                val_blocks[k][bi / 64] |= 1u64 << (bi % 64);
            }
            for bi in 0..n_blocks {
                let bw = bi / 64;
                let bm = 1u64 << (bi % 64);
                for w in 0..v_words {
                    let mut mask = live_in[bi][w] | live_out[bi][w];
                    while mask != 0 {
                        let tz = mask.trailing_zeros() as usize;
                        val_blocks[w * 64 + tz][bw] |= bm;
                        mask &= mask - 1;
                    }
                }
            }

            // Greedy graph coloring per ValType using disjoint block bitsets.
            let mut colors: std::collections::HashMap<ValType, Vec<(u32, Vec<u64>)>> =
                std::collections::HashMap::new();
            for (k, &(vid, ty, _)) in cb_list.iter().enumerate() {
                let vt = nullable(table.value(ty).unwrap());
                let entry = colors.entry(vt).or_default();
                let vb = &val_blocks[k];
                let slot = if let Some((slot, used)) = entry
                    .iter_mut()
                    .find(|(_, used)| used.iter().zip(vb).all(|(a, b)| (a & b) == 0))
                {
                    for (a, b) in used.iter_mut().zip(vb) {
                        *a |= *b;
                    }
                    *slot
                } else {
                    let slot = types.len() as u32;
                    types.push(vt);
                    entry.push((slot, vb.clone()));
                    slot
                };
                locals.insert(vid, (slot, ty));
            }
        }

        // Reusable scratch slots per ValType for strictly block-local temporaries.
        let mut pool: std::collections::HashMap<ValType, Vec<u32>> =
            std::collections::HashMap::new();
        for b in &f.blocks {
            let mut last_use: std::collections::HashMap<ValueId, usize> =
                std::collections::HashMap::new();
            for (ii, i) in b.instructions.iter().enumerate() {
                uses.clear();
                op_uses(&i.op, &mut uses);
                for &v in &uses {
                    if !cross_block.contains(&v) {
                        last_use.insert(v, ii);
                    }
                }
            }
            if let Some(t) = &b.terminator {
                uses.clear();
                exit_uses(&t.kind, &mut uses);
                for &v in &uses {
                    if !cross_block.contains(&v) {
                        last_use.insert(v, b.instructions.len());
                    }
                }
            }
            let mut free: std::collections::HashMap<ValType, Vec<u32>> = pool.clone();
            let mut live_temp: Vec<(ValueId, ValType, u32)> = Vec::new();
            for (ii, i) in b.instructions.iter().enumerate() {
                if !cross_block.contains(&i.result.id) {
                    let vt = nullable(table.value(&i.result.ty).unwrap());
                    let slot = if let Some(s) = free.get_mut(&vt).and_then(Vec::pop) {
                        s
                    } else {
                        let s = types.len() as u32;
                        types.push(vt);
                        pool.entry(vt).or_default().push(s);
                        s
                    };
                    locals.insert(i.result.id, (slot, &i.result.ty));
                    if last_use.contains_key(&i.result.id) {
                        live_temp.push((i.result.id, vt, slot));
                    } else {
                        free.entry(vt).or_default().push(slot);
                    }
                }
                let mut k = 0;
                while k < live_temp.len() {
                    let (v, vt, slot) = live_temp[k];
                    if last_use.get(&v).copied() == Some(ii) {
                        free.entry(vt).or_default().push(slot);
                        live_temp.swap_remove(k);
                    } else {
                        k += 1;
                    }
                }
            }
        }
        let pc = types.len() as u32;
        let refs = types.iter().map(|t| matches!(t, ValType::Ref(_))).collect();
        types.extend([I32; 8]);
        // A frame that can unwind keeps the budget which its handlers restore.
        let unwinds = f.blocks.iter().any(|b| b.unwind.is_some());
        if unwinds {
            types.push(I32);
        }
        let out = Function::new_with_locals_types(types.into_iter().skip(f.signature.params.len()));
        let mut s = Self {
            p,
            f,
            table,
            extra,
            refs,
            handler: false,
            locals,
            pc,
            out,
        };
        if f.declaration.is_some() {
            s.put([Unreachable, End]);
            return Ok(s.out);
        }
        if matches!(
            f.signature.item.name.as_str(),
            "std::bench::black_box" | "std.bench::black_box"
        ) && f.signature.params.len() == 1
        {
            let ty = nullable(table.value(&f.signature.params[0].ty).unwrap());
            let slot = CAPTURES + 2 + s.extra.bench_sinks.len() as u32;
            s.extra.bench_sinks.push(ty);
            s.put([LocalGet(0), GlobalSet(slot)]);
        }
        // Check depth at the real callee, including indirect dispatch. The
        // frame must also fit the rest of the engine stack, which would
        // otherwise end the guest without a diagnostic or a cleanup.
        let frame = frame_bytes(f, pc as usize);
        let lifted = f.lifted.is_some() || f.direct_lambda;
        // Like Vm::apply, report the caller site before entering a lifted function.
        let stop = if lifted {
            -1
        } else {
            let (span, message) = (f.signature.item.span, "call depth limit exceeded");
            s.record_site(&f.signature.item.name, span, "SHK-R005", message)
        };
        let stop = [
            I32Const(stop),
            I64Const(0),
            I64Const(0),
            I64Const(0),
            Call(TRAP),
            Throw(0),
        ];
        s.put([
            GlobalGet(DEPTH),
            LocalTee(pc + 1),
            I32Const(crate::CALL_DEPTH_LIMIT as i32),
            I32GeU,
        ]);
        s.put(exhausted(frame));
        s.put([I32Or, If(Empty)]);
        s.put(stop.clone());
        s.put([End, GlobalGet(STACK), I32Const(frame), I32Sub]);
        if unwinds {
            s.put([LocalTee(pc + 8)]);
        }
        s.put([GlobalSet(STACK)]);
        // A self tail call keeps the engine frame and counts a logical one
        // (ADR 0281).
        let tails: Vec<Option<&[ValueId]>> = f
            .blocks
            .iter()
            .map(|b| {
                if unwinds || lifted {
                    None
                } else {
                    self_tail(f, me, b)
                }
            })
            .collect();
        // The host records the site of each `tail_jump` for the backtrace.
        let looping = tails.iter().any(Option::is_some)
            || f.blocks.iter().any(|b| {
                b.terminator
                    .as_ref()
                    .is_some_and(|t| matches!(t.kind, Exit::TailJump(_)))
            });
        // A `br_table` dispatch loop jumps directly to each basic block in O(1)
        // without chaining fallthrough merges across blocks (which otherwise
        // causes quadratic GC-type snapshot growth in V8 Turboshaft on large
        // functions like `std.schema.validate_value`).
        let n_blocks = f.blocks.len();
        s.put([Loop(Empty)]);
        for _ in 0..n_blocks {
            s.put([Block(Empty)]);
        }
        let targets: Vec<u32> = (0..n_blocks as u32).collect();
        s.put([LocalGet(pc), BrTable(targets.into(), (n_blocks - 1) as u32)]);
        for (k, b) in f.blocks.iter().enumerate() {
            let loop_depth = (n_blocks - 1 - k) as u32;
            s.put([End]);
            s.handler = b.unwind.is_some();
            if s.handler {
                s.put([
                    Block(Empty),
                    TryTable(
                        Empty,
                        vec![wasm_encoder::Catch::One { tag: 0, label: 0 }].into(),
                    ),
                ]);
            }
            let calls = b.instructions.len() - usize::from(tails[k].is_some());
            for i in &b.instructions[..calls] {
                s.op(&i.op, &i.result)?;
                s.put([LocalSet(s.locals[&i.result.id].0)]);
            }
            if let Some(args) = tails[k] {
                let call = &b.instructions[calls];
                s.site(&f.signature.item.name, call.result.span, "", "");
                s.put([Call(s.extra.push)]);
                s.depth_limit();
                let edge = core::Edge {
                    target: ir::BlockId(0),
                    args: args.to_vec(),
                };
                s.edge(&edge, loop_depth);
                s.put([Unreachable]);
                continue;
            }
            let t = b.terminator.as_ref().unwrap();
            match &t.kind {
                Exit::Return(x) => {
                    if looping {
                        s.put([LocalGet(pc + 1), GlobalSet(DEPTH)]);
                    }
                    s.put([
                        s.get(*x),
                        GlobalGet(STACK),
                        I32Const(frame),
                        I32Add,
                        GlobalSet(STACK),
                        Return,
                    ]);
                }
                Exit::Jump(e) => s.edge(e, loop_depth),
                // The iterations of a countdown count as logical calls too.
                // A tail loop has no handler, so its entry depth is free to
                // follow them.
                Exit::TailJump(e) => {
                    s.site(&f.signature.item.name, t.span, "", "");
                    s.put([Call(s.extra.push)]);
                    s.depth_limit();
                    s.edge(e, loop_depth);
                }
                Exit::Branch {
                    condition,
                    then_,
                    else_,
                } => {
                    s.put([s.get(*condition), If(Empty)]);
                    s.edge(then_, loop_depth + 1);
                    s.put([Else]);
                    s.edge(else_, loop_depth + 1);
                    s.put([End]);
                }
                Exit::Switch {
                    value,
                    cases,
                    default,
                } => {
                    let ty = s.locals[value].1;
                    for c in cases {
                        let variant = table.variant(ty, c.variant.0).unwrap();
                        s.put([
                            s.get(*value),
                            read(s.idx(*value), 0),
                            I32Const(c.variant.0 as i32),
                            I32Eq,
                            If(Empty),
                        ]);
                        let n = f.blocks[c.edge.target.0].params.len() - c.edge.args.len();
                        for j in 0..n {
                            s.put([s.get(*value), cast(variant), read(variant, j + 2)]);
                        }
                        s.edge(&c.edge, loop_depth + 1);
                        s.put([End]);
                    }
                    if let Some(e) = default {
                        s.edge(e, loop_depth)
                    } else {
                        s.put([Unreachable])
                    }
                }
                Exit::Trap { code, message } => s.trap(t.span, code, message),
                Exit::Unreachable => s.put([Unreachable]),
                Exit::Resume => s.put([Throw(0)]),
            }
            // Only a trap reaches a handler, and it always ends the entry. Its
            // cleanups may use the bytes below the exhausted budget.
            if let Some(h) = b.unwind {
                s.put([
                    End,
                    Unreachable,
                    End,
                    LocalGet(pc + 1),
                    GlobalSet(DEPTH),
                    LocalGet(pc + 8),
                    GlobalSet(STACK),
                    I32Const(-CLEANUP),
                    GlobalSet(FLOOR),
                    I32Const(h.0 as i32),
                    LocalSet(pc),
                    Br(loop_depth),
                ]);
            }
            s.put([Unreachable]);
        }
        s.put([End, Unreachable, End]);
        if frame > LARGE_FRAME {
            let body = s.extra.helper(sig, s.out);
            let mut guard = Function::new([]);
            for op in exhausted(frame).iter().chain([&If(Empty)]).chain(&stop) {
                guard.instruction(op);
            }
            guard.instruction(&End);
            for i in 0..f.signature.params.len() {
                guard.instruction(&LocalGet(i as u32));
            }
            guard.instruction(&Call(body)).instruction(&End);
            return Ok(guard);
        }
        Ok(s.out)
    }
    fn put<const N: usize>(&mut self, ops: [Instruction<'_>; N]) {
        for op in ops {
            self.out.instruction(&op);
            // SSA dominance guarantees initialization despite the dispatch loop.
            if let LocalGet(i) = op
                && self.refs.get(i as usize) == Some(&true)
            {
                self.out.instruction(&RefAsNonNull);
            }
        }
    }
    fn get(&self, x: ValueId) -> Instruction<'static> {
        LocalGet(self.locals[&x].0)
    }
    fn push_wide(&mut self, x: ValueId) {
        self.put([self.get(x)]);
        if self.locals[&x].1 != &IrTy::Int {
            self.put([I64ExtendI32U]);
        }
    }
    fn edge(&mut self, e: &core::Edge, depth: u32) {
        // Keep every source on the operand stack until the last read.
        for x in &e.args {
            self.put([self.get(*x)])
        }
        for d in self.f.blocks[e.target.0].params.iter().rev() {
            self.put([LocalSet(self.locals[&d.id].0)])
        }
        self.put([
            I32Const(e.target.0 as i32),
            LocalSet(self.pc),
            Br(depth + 2 * u32::from(self.handler)),
        ]);
    }
    fn site(&mut self, name: &str, span: Span, code: &str, msg: &str) {
        let id = self.record_site(name, span, code, msg);
        self.put([I32Const(id)]);
    }
    fn record_site(&mut self, name: &str, span: Span, code: &str, msg: &str) -> i32 {
        let id = self.extra.sites.len();
        self.extra.sites.push(serde_json::json!([
            crate::types::display_name(name),
            span.file,
            span.start,
            span.end,
            code,
            msg
        ]));
        id as i32
    }
    fn trap(&mut self, span: Span, code: &str, msg: &str) {
        self.site(&self.f.signature.item.name, span, code, msg);
        self.put([I64Const(0), I64Const(0), I64Const(0), Call(TRAP), Throw(0)]);
    }
    /// Trap when the logical depth on the stack reaches the limit.
    fn depth_limit(&mut self) {
        self.put([I32Const(crate::CALL_DEPTH_LIMIT as i32), I32GeU, If(Empty)]);
        let span = self.f.signature.item.span;
        self.trap(span, "SHK-R005", "call depth limit exceeded");
        self.put([End]);
    }
    fn guard(&mut self, span: Span) {
        self.put([If(Empty)]);
        self.trap(span, "SHK-R001", "integer overflow");
        self.put([End]);
    }
    fn idx(&self, x: ValueId) -> u32 {
        self.table.index(self.locals[&x].1).unwrap()
    }
    fn op(&mut self, op: &Op, d: &core::Definition) -> Result<(), Unsupported> {
        let span = d.span;
        let ty = &d.ty;
        let table = self.table;
        match *op {
            Op::Literal(x) => self.put([match x {
                Literal::Unit => I32Const(0),
                Literal::Bool(b) => I32Const(b as i32),
                Literal::Int(n) => I64Const(n),
                Literal::F64(bits) => F64Const(Ieee64::new(bits)),
                Literal::Char(c) => I32Const(c as i32),
            }]),
            Op::Not(x) => self.put([self.get(x), I32Eqz]),
            Op::Compare(c, x, y) if matches!(self.locals[&x].1, IrTy::F32 | IrTy::F64) => {
                self.put([
                    self.get(x),
                    self.get(y),
                    match c {
                        Compare::Eq => F64Eq,
                        Compare::Ne => F64Ne,
                        Compare::Lt => F64Lt,
                        Compare::Le => F64Le,
                        Compare::Gt => F64Gt,
                        Compare::Ge => F64Ge,
                    },
                ]);
            }
            Op::Compare(c, x, y) => {
                for v in [x, y] {
                    self.push_wide(v);
                }
                self.put([match c {
                    Compare::Eq => I64Eq,
                    Compare::Ne => I64Ne,
                    Compare::Lt => I64LtS,
                    Compare::Le => I64LeS,
                    Compare::Gt => I64GtS,
                    Compare::Ge => I64GeS,
                }]);
            }
            Op::CheckedNeg(x) => {
                self.put([self.get(x), I64Const(i64::MIN), I64Eq]);
                self.guard(span);
                self.put([I64Const(0), self.get(x), I64Sub]);
            }
            Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) => {
                // Signed overflow iff the result crossed x in the wrong direction.
                let add = matches!(op, Op::CheckedAdd(..));
                let calc = || if add { I64Add } else { I64Sub };
                self.put([
                    self.get(x),
                    self.get(y),
                    calc(),
                    self.get(x),
                    if add { I64LtS } else { I64GtS },
                    self.get(y),
                    I64Const(0),
                    I64LtS,
                    I32Ne,
                ]);
                self.guard(span);
                self.put([self.get(x), self.get(y), calc()]);
            }
            Op::CheckedMul(x, y) => {
                // Avoid a trapping division in the inverse check, even when the
                // wrapped product is MIN and the divisor is -1.
                self.put([
                    self.get(y),
                    I64Const(-1),
                    I64Eq,
                    If(BlockType::Result(I32)),
                    self.get(x),
                    I64Const(i64::MIN),
                    I64Eq,
                    Else,
                    self.get(y),
                    I64Eqz,
                    If(BlockType::Result(I32)),
                    I32Const(0),
                    Else,
                    self.get(x),
                    self.get(y),
                    I64Mul,
                    self.get(y),
                    I64DivS,
                    self.get(x),
                    I64Ne,
                    End,
                    End,
                ]);
                self.guard(span);
                self.put([self.get(x), self.get(y), I64Mul]);
            }
            Op::CheckedDiv(x, y) | Op::CheckedRem(x, y) => {
                self.put([self.get(y), I64Eqz, If(Empty)]);
                self.trap(span, "SHK-R002", "division by zero");
                self.put([
                    End,
                    self.get(x),
                    I64Const(i64::MIN),
                    I64Eq,
                    self.get(y),
                    I64Const(-1),
                    I64Eq,
                    I32And,
                ]);
                self.guard(span);
                self.put([
                    self.get(x),
                    self.get(y),
                    if matches!(op, Op::CheckedDiv(..)) {
                        I64DivS
                    } else {
                        I64RemS
                    },
                ]);
            }
            Op::Record(ref fs) => {
                let mut fs = fs.clone();
                fs.sort_by_key(|x| x.0);
                let nest = self.nest(ty);
                let xs = fs.iter().map(|x| x.1);
                self.aggregate(xs, span, table.index(ty).unwrap(), nest);
            }
            Op::Variant(v, ref xs) => {
                self.put([I32Const(v.0 as i32)]);
                let t = table.variant(ty, v.0).unwrap();
                let nest = match ty {
                    IrTy::Adt(id, _)
                        if self.p.adts[id.0].item.name == ir::prelude::name("Tree") =>
                    {
                        Nest::Tree(3)
                    }
                    IrTy::Adt(id, _)
                        if self.p.adts[id.0].item.name == ir::prelude::name("Braun") =>
                    {
                        Nest::Tree(0)
                    }
                    _ => Nest::Fields,
                };
                self.aggregate(xs.iter().copied(), span, t, nest);
            }
            Op::Field(x, k) => self.put([self.get(x), read(self.idx(x), k.0 + 1)]),
            Op::IsVariant(x, k) => self.put([
                self.get(x),
                read(self.idx(x), 0),
                I32Const(k.0 as i32),
                I32Eq,
            ]),
            Op::Environment(_, ref xs) => {
                if !xs.is_empty() {
                    // Per-entry Core environment and capture budgets. Empty environments are free.
                    self.extra.captures = true;
                    let n = xs.len() as i32;
                    self.put([
                        GlobalGet(CAPTURES),
                        I32Eqz,
                        GlobalGet(CAPTURES + 1),
                        I32Const(n),
                        I32LtU,
                        I32Or,
                        If(Empty),
                    ]);
                    self.trap(span, "SHK-R005", "closure environment limit exceeded");
                    self.put([
                        End,
                        GlobalGet(CAPTURES),
                        I32Const(1),
                        I32Sub,
                        GlobalSet(CAPTURES),
                        GlobalGet(CAPTURES + 1),
                        I32Const(n),
                        I32Sub,
                        GlobalSet(CAPTURES + 1),
                    ]);
                }

                for x in xs {
                    self.put([self.get(*x)])
                }
                self.put([StructNew(table.index(ty).unwrap())]);
            }
            Op::Capture(x, k) => self.put([self.get(x), read(self.idx(x), k.0)]),
            Op::Closure(id, env) => {
                let sig = table.closure_signature(ty).unwrap();
                self.adapter(id, self.idx(env), sig, false);
                self.put([self.get(env), StructNew(table.index(ty).unwrap())]);
            }
            Op::MakeDyn { value, ref methods } => {
                let boxed = self.extra.reserve();
                self.extra
                    .types
                    .ty()
                    .struct_([field(table.value(self.locals[&value].1).unwrap())]);
                self.put([self.get(value), StructNew(boxed)]);
                for (k, id) in methods.iter().enumerate() {
                    self.adapter(*id, boxed, table.dyn_method(ty, k).unwrap(), true);
                }
                self.put([
                    StructNew(table.vtable(ty).unwrap()),
                    StructNew(table.index(ty).unwrap()),
                ]);
            }
            Op::Call {
                ref target,
                ref args,
                ..
            } => {
                self.site(&self.f.signature.item.name, span, "", "");
                self.put([Call(self.extra.push), Drop]);
                match *target {
                    // The private Braun builder owns its array until the
                    // last write. Avoid copying a prefix on every update.
                    Callee::Direct(id)
                        if self.in_prelude()
                            && self.p.functions[id.0].signature.item.name
                                == ir::prelude::function("std_filled") =>
                    {
                        let array = table.index(ty).unwrap();
                        self.put([
                            self.get(args[1]),
                            self.get(args[0]),
                            I32WrapI64,
                            ArrayNew(array),
                        ]);
                    }
                    Callee::Direct(id)
                        if self.in_prelude()
                            && self.p.functions[id.0].signature.item.name
                                == ir::prelude::function("std_write") =>
                    {
                        let array = table.index(ty).unwrap();
                        self.put([self.get(args[0])]);
                        self.writable(array);
                        self.put([
                            self.get(args[1]),
                            I32WrapI64,
                            self.get(args[2]),
                            ArraySet(array),
                            self.get(args[0]),
                        ]);
                    }
                    Callee::Direct(id) => {
                        for x in args {
                            self.put([self.get(*x)])
                        }
                        self.put([Call(self.extra.fn_base + id.0 as u32)]);
                    }
                    Callee::Closure(x) => {
                        let t = self.idx(x);
                        self.put([self.get(x), read(t, 1)]);
                        for a in args {
                            self.put([self.get(*a)])
                        }
                        self.put([
                            self.get(x),
                            read(t, 0),
                            CallRef(table.closure_signature(self.locals[&x].1).unwrap()),
                        ]);
                    }
                    Callee::Dyn {
                        receiver: x,
                        method,
                    } => {
                        let slot = self.p.functions[method.0].declaration.unwrap().1;
                        let t = self.idx(x);
                        let ty = self.locals[&x].1;
                        self.put([self.get(x), read(t, 0)]);
                        for a in args {
                            self.put([self.get(*a)])
                        }
                        self.put([
                            self.get(x),
                            read(t, 1),
                            read(table.vtable(ty).unwrap(), slot),
                            CallRef(table.dyn_method(ty, slot).unwrap()),
                        ]);
                    }
                }
                self.put([Call(self.extra.push + 1)]);
            }
            Op::Perform(id, ref args) if self.p.operations[id.0].item.name == "$dbg" => {
                for &arg in args {
                    let show = self.printer(self.locals[&arg].1, span)?;
                    self.recursive_site(self.locals[&arg].1, span);
                    self.put([self.get(arg), I32Const(0), Call(show)]);
                }
                self.put([
                    I32Const(3),
                    I32Const(5),
                    I64Const(0),
                    Call(PRINT),
                    I32Const(0),
                ]);
            }
            Op::Perform(id, ref args) if args.len() == 1 => {
                let kind = ir::CONSOLE
                    .iter()
                    .position(|n| *n == self.p.operations[id.0].item.name)
                    .ok_or(unsupported(span, "effect"))?;
                self.console(args[0], kind as i32, span)?;
            }
            Op::Handle(..) | Op::HandleGroup(..) | Op::Perform(..) => {
                return Err(unsupported(span, "effect"));
            }
            Op::Intrinsic(i, ref args) => self.intrinsic(i, args, d)?,
            _ => self.sequence(op, d),
        }
        Ok(())
    }
    // Adapters use the exact recursive-group signature required by call_ref.
    // They never push a Shiki frame. A lifted function item forwards directly.
    fn adapter(&mut self, id: ir::FnId, boxed: u32, sig: u32, method: bool) {
        let f = &self.p.functions[id.0];
        let mut body = Function::new([]);
        let mut target = id;
        if let Some(item) = f.item_target() {
            target = item;
        } else {
            body.instruction(&LocalGet(0)).instruction(&cast(boxed));
            if method {
                body.instruction(&read(boxed, 0));
            }
        }
        for i in 1..f.signature.params.len() {
            body.instruction(&LocalGet(i as u32));
        }
        body.instruction(&ReturnCall(self.extra.fn_base + target.0 as u32))
            .instruction(&End);
        let idx = self.extra.helper(sig, body);
        self.extra.declared.push(idx);
        self.put([RefFunc(idx)]);
    }
    /// The depth a record of `ty` stores (ADR 0288). The prelude's
    /// collections keep the evaluator's: a `Map` is one level above its
    /// values and a `Deque` or `BinaryHeap` above its items, independent
    /// of storage. A `Set` is 1.
    fn nest(&self, ty: &IrTy) -> Nest {
        let IrTy::Adt(id, _) = ty else {
            return Nest::Fields;
        };
        let adt = &self.p.adts[id.0];
        let ir::Shape::Record(fields) = &adt.shape else {
            return Nest::Fields;
        };
        let field = |name: &str| {
            fields
                .iter()
                .position(|f| f.item.name == name)
                .map_or(Nest::Fields, Nest::Field)
        };
        match adt.item.name.strip_prefix(&ir::prelude::name("")) {
            Some("Heap") => field("items"),
            Some("Set") => Nest::One,
            _ => Nest::Fields,
        }
    }
    /// Whether the function is prelude code (ADR 0288). Its backing arrays,
    /// tuples and results are not values of the program: their depth is
    /// counted, never checked; the prelude checks with `value.nests` where
    /// the evaluator does, so the trap is at the program's call.
    fn in_prelude(&self) -> bool {
        self.p
            .modules
            .get(self.f.signature.module.0)
            .is_some_and(|m| m.name == ir::prelude::PATH)
    }
    fn aggregate(
        &mut self,
        xs: impl Iterator<Item = ValueId> + Clone,
        span: Span,
        t: u32,
        nest: Nest,
    ) {
        let max = self.pc + 7;
        self.put([I32Const(0), LocalSet(max)]);
        for (i, x) in xs.clone().enumerate() {
            let ty = self.locals[&x].1;
            if (self.has_depth(ty)
                && (nest == Nest::Fields || matches!(nest, Nest::Tree(first) if i >= first)))
                || nest == Nest::Field(i)
            {
                let depth = self.depth_fn(ty);
                self.put([
                    self.get(x),
                    Call(depth),
                    LocalTee(self.pc + 6),
                    LocalGet(max),
                    I32GtU,
                    If(Empty),
                    LocalGet(self.pc + 6),
                    LocalSet(max),
                    End,
                ]);
            }
        }
        match nest {
            Nest::Fields => self.put([LocalGet(max), I32Const(1), I32Add, LocalSet(max)]),
            Nest::Field(_) | Nest::Tree(_) => {}
            Nest::One => self.put([I32Const(1), LocalSet(max)]),
        }
        if !self.in_prelude() {
            self.put([LocalGet(max)]);
            self.check_depth(span);
        }
        self.put([LocalGet(max)]);
        for x in xs {
            self.put([self.get(x)])
        }
        self.put([StructNew(t)]);
    }
    fn check_depth(&mut self, span: Span) {
        self.put([I32Const(crate::VALUE_DEPTH_LIMIT as i32), I32GtU, If(Empty)]);
        self.trap(span, "SHK-R005", "value depth limit exceeded");
        self.put([End]);
    }
    fn has_depth(&self, t: &IrTy) -> bool {
        matches!(t, IrTy::Adt(..) | IrTy::Array(_) | IrTy::Slice(_))
    }
    // Recursive ADTs cache depth. Scanning an array stops at those cached fields.
    fn depth_fn(&mut self, t: &IrTy) -> u32 {
        if let Some(i) = self.extra.depths.get(t) {
            return *i;
        }
        let sig = self.extra.reserve();
        self.extra
            .types
            .ty()
            .function([self.table.value(t).unwrap()], [I32]);
        let mut f = Function::new([(3, I32)]);
        let idx = self.table.index(t).unwrap();
        let mut ops = vec![LocalGet(0)];
        match t {
            IrTy::Adt(id, _) => ops.push(read(
                idx,
                usize::from(matches!(self.p.adts[id.0].shape, ir::Shape::Enum(_))),
            )),
            IrTy::Slice(e) => {
                let arr = IrTy::Array(e.clone());
                ops.extend([read(idx, 0), Call(self.depth_fn(&arr))]);
            }
            IrTy::Array(e) => {
                ops.extend([Drop, I32Const(1), LocalSet(1)]);
                if self.has_depth(e) {
                    ops.extend([
                        Block(Empty),
                        Loop(Empty),
                        LocalGet(2),
                        LocalGet(0),
                        ArrayLen,
                        I32GeU,
                        BrIf(1),
                        LocalGet(0),
                        LocalGet(2),
                        ArrayGet(idx),
                        RefAsNonNull,
                        Call(self.depth_fn(e)),
                        I32Const(1),
                        I32Add,
                        LocalTee(3),
                        LocalGet(1),
                        I32GtU,
                        If(Empty),
                        LocalGet(3),
                        LocalSet(1),
                        End,
                        LocalGet(2),
                        I32Const(1),
                        I32Add,
                        LocalSet(2),
                        Br(0),
                        End,
                        End,
                    ]);
                }
                ops.push(LocalGet(1));
            }
            _ => unreachable!(),
        }
        ops.push(End);
        for op in ops {
            f.instruction(&op);
        }
        let i = self.extra.helper(sig, f);
        self.extra.depths.insert(t.clone(), i);
        i
    }
}
