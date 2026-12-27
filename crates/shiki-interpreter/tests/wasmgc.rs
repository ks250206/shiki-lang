use shiki_interpreter::{check, ir::*, wasmgc::*};
use shiki_syntax::{Span, parse};
use wasm_encoder::{
    CodeSection, ExportKind, ExportSection, Function, FunctionSection, HeapType, Instruction::*,
    Module, RefType, ValType,
};
use wasmparser::{Validator, WasmFeatures};

fn lower(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    lower_checked_to_core(&check(&ast).unwrap()).unwrap()
}

#[test]
fn typed_prefix_including_recursive_variants() {
    use IrTy::*;
    let mut p = lower("fn main() { let x = 3; let f = fn(y: Int) -> Int { x + y }; let z = f(1) }");
    let span = Span::default();
    let name = |n: &str| Named {
        name: n.into(),
        span,
    };
    let field = |ty| Field {
        item: name("value"),
        ty,
    };
    let module = ModuleId(0);
    let tree = Adt(AdtId(p.adts.len()), vec![Int]);
    let node = Adt(AdtId(p.adts.len() + 1), vec![]);
    let param = Param(TypeParamId(0));
    p.adts.push(shiki_interpreter::ir::Adt {
        named_variants: Vec::new(),
        module,
        item: name("Tree"),
        params: vec![name("T")],
        shape: Shape::Enum(vec![
            (name("Leaf"), vec![field(param.clone())]),
            (
                name("Next"),
                vec![field(Adt(AdtId(p.adts.len()), vec![param]))],
            ),
        ]),
        affine: false,
    });
    p.adts.push(shiki_interpreter::ir::Adt {
        named_variants: Vec::new(),
        module,
        item: name("Node"),
        params: vec![],
        shape: Shape::Record(vec![field(tree.clone())]),
        affine: false,
    });
    p.traits.push(name("Display"));
    let mut method = core::Function::new(Signature {
        module,
        item: name("display"),
        params: vec![shiki_interpreter::ir::Param {
            item: name("self"),
            ty: Dyn(TraitId(0), vec![]),
            local: false,
        }],
        result: String,
        effects: Effects::default(),
    });
    method.declaration = Some((TraitId(0), 0));
    p.functions.push(method);
    let ts = [
        tree.clone(),
        node,
        String,
        StrView,
        Array(Box::new(Int)),
        Slice(Box::new(Int)),
        Dyn(TraitId(0), vec![]),
    ];
    let mut f = core::Function::new(Signature {
        module,
        item: name("types"),
        params: ts
            .iter()
            .enumerate()
            .map(|(k, t)| shiki_interpreter::ir::Param {
                item: name(&format!("x{k}")),
                ty: t.clone(),
                local: false,
            })
            .collect(),
        result: Unit,
        effects: Effects::default(),
    });
    let b = f.block(span, ts.iter().map(|t| (span, t.clone())));
    let x = f.emit(b, span, Unit, core::Op::Literal(Literal::Unit));
    f.finish(b, span, core::Exit::Return(x));
    p.functions.push(f);
    let v = verify(&p).unwrap();
    let t = TypeTable::build(&v).unwrap();
    assert_eq!(t.value(&Int), Some(ValType::I64));
    for ty in [Bool, Unit] {
        assert_eq!(t.value(&ty), Some(ValType::I32));
    }
    for ty in ts {
        assert!(matches!(t.value(&ty),Some(ValType::Ref(r)) if !r.nullable));
    }
    assert_ne!(t.variant(&tree, 0).unwrap(), t.variant(&tree, 1).unwrap());
    let fn_ty = Function(vec![Int], Box::new(Int), Effects::default());
    assert!(t.value(&fn_ty).is_some());
    let fn_idx = t.index(&fn_ty).unwrap();
    let fn_sig = t.closure_signature(&fn_ty).unwrap();
    assert_ne!(fn_idx, fn_sig);
    assert!(fn_sig < t.next_index());
    let dyn_ty = Dyn(TraitId(0), vec![]);
    let dyn_idx = t.index(&dyn_ty).unwrap();
    let vt_idx = t.vtable(&dyn_ty).unwrap();
    let m0_sig = t.dyn_method(&dyn_ty, 0).unwrap();
    assert_eq!(t.dyn_methods(&dyn_ty), Some(&[m0_sig][..]));
    assert_eq!(t.dyn_method(&dyn_ty, 1), None);
    assert_ne!(dyn_idx, vt_idx);
    assert_ne!(vt_idx, m0_sig);
    assert!(m0_sig < t.next_index());
    assert!(
        p.functions
            .iter()
            .enumerate()
            .any(|(k, _)| t.value(&Environment(FnId(k))).is_some())
    );
    let mut m = Module::new();
    m.section(&t.section());
    let bytes = m.finish();
    let features = WasmFeatures::default();
    assert!(features.gc() && features.function_references());
    Validator::new_with_features(features)
        .validate_all(&bytes)
        .unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), bytes).unwrap();
    assert!(
        std::process::Command::new("node")
            .args([
                "-e",
                "new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]))"
            ])
            .arg(file.path())
            .status()
            .unwrap()
            .success()
    );
    emit(&v).unwrap();
}

#[test]
fn deterministic_scalar_binary_and_contract_trap() {
    let mut p = lower("fn main() effects { Console } { println(6 * 7) }");
    let v = verify(&p).unwrap();
    let bytes = emit(&v).unwrap();
    assert_eq!(bytes, emit(&v).unwrap());
    Validator::new().validate_all(&bytes).unwrap();
    let t = p.functions[0].blocks[0].terminator.as_mut().unwrap();
    t.kind = core::Exit::Trap {
        code: "SHK-R003".into(),
        message: "assertion failed".into(),
    };
    let bytes = emit(&verify(&p).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trap.wasm");
    std::fs::write(&path, bytes).unwrap();
    let result = std::process::Command::new("node")
        .args([
            "-e",
            r#"
        const moduleBytes = require('node:fs').readFileSync(process.argv[1]);
        WebAssembly.instantiate(moduleBytes, {'shiki:host': {
            enter() { return 0 }, print() {}, trap(id) { throw id }
        }}).then(({module,instance}) => {
            const [data] = WebAssembly.Module.customSections(module, 'shiki.sites');
            try { instance.exports.main() }
            catch (id) { console.log(JSON.stringify(JSON.parse(Buffer.from(data))[id])) }
        });
    "#,
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let site: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(site[4], "SHK-R003");
    assert_eq!(site[5], "assertion failed");
}

#[test]
fn mutable_array_and_string_storage_supports_copy_and_set() {
    let p = lower("fn main() { let s = \"hi\"; let xs = [1, 2] }");
    let v = verify(&p).unwrap();
    let t = TypeTable::build(&v).unwrap();
    let str_ty = t.index(&IrTy::String).unwrap();
    let arr_ty = t.index(&IrTy::Array(Box::new(IrTy::Int))).unwrap();
    let nullable = |idx| {
        ValType::Ref(RefType {
            nullable: true,
            heap_type: HeapType::Concrete(idx),
        })
    };

    let mut types = t.section();
    let run_sig = t.next_index();
    types.ty().function([], [ValType::I64]);

    let mut funcs = FunctionSection::new();
    funcs.function(run_sig);

    let mut exports = ExportSection::new();
    exports.export("run", ExportKind::Func, 0);

    let mut body = Function::new([(2, nullable(str_ty)), (2, nullable(arr_ty))]);
    for op in [
        I32Const(2),
        ArrayNewDefault(str_ty),
        LocalSet(0),
        LocalGet(0),
        I32Const(0),
        I32Const(b'O' as i32),
        ArraySet(str_ty),
        LocalGet(0),
        I32Const(1),
        I32Const(b'K' as i32),
        ArraySet(str_ty),
        I32Const(2),
        ArrayNewDefault(str_ty),
        LocalSet(1),
        LocalGet(1),
        I32Const(0),
        LocalGet(0),
        I32Const(0),
        I32Const(2),
        ArrayCopy {
            array_type_index_dst: str_ty,
            array_type_index_src: str_ty,
        },
        I32Const(2),
        ArrayNewDefault(arr_ty),
        LocalSet(2),
        LocalGet(2),
        I32Const(0),
        I64Const(40),
        ArraySet(arr_ty),
        LocalGet(2),
        I32Const(1),
        I64Const(2),
        ArraySet(arr_ty),
        I32Const(2),
        ArrayNewDefault(arr_ty),
        LocalSet(3),
        LocalGet(3),
        I32Const(0),
        LocalGet(2),
        I32Const(0),
        I32Const(2),
        ArrayCopy {
            array_type_index_dst: arr_ty,
            array_type_index_src: arr_ty,
        },
        LocalGet(3),
        I32Const(0),
        ArrayGet(arr_ty),
        LocalGet(3),
        I32Const(1),
        ArrayGet(arr_ty),
        I64Add,
        I64Const(100),
        I64Mul,
        LocalGet(1),
        I32Const(1),
        ArrayGetU(str_ty),
        I64ExtendI32U,
        I64Add,
        End,
    ] {
        body.instruction(&op);
    }

    let mut code = CodeSection::new();
    code.function(&body);

    let mut m = Module::new();
    m.section(&types)
        .section(&funcs)
        .section(&exports)
        .section(&code);
    let bytes = m.finish();

    Validator::new_with_features(WasmFeatures::default())
        .validate_all(&bytes)
        .unwrap();

    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &bytes).unwrap();
    let out = std::process::Command::new("node")
        .args([
            "-e",
            "const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1])); \
             const i = new WebAssembly.Instance(m); \
             console.log(String(i.exports.run()));",
        ])
        .arg(file.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"4275\n");
}

#[test]
fn nested_array_index_skips_depth_scan_helpers() {
    let p = lower("fn read(xs: Array[Array[Array[Int]]]) -> Int { xs[0][0][0] }\nfn main() {}");
    let v = verify(&p).unwrap();
    let bytes = emit(&v).unwrap();
    let (mut code_bodies, mut imports) = (0usize, 0usize);
    for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
        match payload.unwrap() {
            wasmparser::Payload::CodeSectionStart { count, .. } => code_bodies = count as usize,
            wasmparser::Payload::ImportSection(s) => imports = s.count() as usize,
            _ => {}
        }
    }
    // Unused optional host imports (`math`, `take`, `wasm:js-string`,
    // `shiki:json`, `shiki:regex`, `shiki:crypto`) are omitted cleanly with
    // no dead stub bodies (ADR 0290): only `enter`, `trap` and `print`.
    assert_eq!(imports, 3);
    // The entry and the three site stack operations (ADR 0439).
    assert_eq!(code_bodies, p.functions.len() + 4);
}
