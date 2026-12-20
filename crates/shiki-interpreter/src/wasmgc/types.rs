use crate::ir::{self, IrTy, Shape, Unsupported, Verified};
use shiki_syntax::Span;
use std::collections::BTreeMap;
use wasm_encoder::*;

pub(super) fn scalar(t: &IrTy) -> Option<ValType> {
    match t {
        IrTy::Unit | IrTy::Bool | IrTy::Char => Some(ValType::I32),
        IrTy::Int => Some(ValType::I64),
        IrTy::F32 | IrTy::F64 => Some(ValType::F64),
        _ => None,
    }
}

fn reference(i: u32) -> ValType {
    ValType::Ref(RefType {
        nullable: false,
        heap_type: HeapType::Concrete(i),
    })
}
pub(super) fn nullable(t: ValType) -> ValType {
    match t {
        ValType::Ref(r) => ValType::Ref(RefType {
            nullable: true,
            ..r
        }),
        _ => t,
    }
}
pub(super) fn field(t: ValType) -> FieldType {
    FieldType {
        element_type: StorageType::Val(t),
        mutable: false,
    }
}
fn record(fields: Vec<ValType>) -> CompositeInnerType {
    CompositeInnerType::Struct(StructType {
        fields: fields.into_iter().map(field).collect(),
    })
}
fn subtype(inner: CompositeInnerType) -> SubType {
    SubType {
        is_final: true,
        supertype_idx: None,
        composite_type: CompositeType {
            inner,
            shared: false,
            descriptor: None,
            describes: None,
        },
    }
}

/// A deterministic prefix of the module type space. Reserve before descending
/// so a recursive field can refer to its enclosing type.
#[derive(Default)]
pub struct TypeTable {
    pub(super) byte_views: bool,
    indices: BTreeMap<IrTy, u32>,
    definitions: Vec<SubType>,
    variants: BTreeMap<(IrTy, usize), u32>,
    closures: BTreeMap<IrTy, u32>,
    vtables: BTreeMap<IrTy, (u32, Vec<u32>)>,
}
impl TypeTable {
    pub fn build(v: &Verified<'_>) -> Result<Self, Unsupported> {
        let byte_views = v
            .program()
            .functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instructions)
            .any(|i| {
                matches!(
                    i.op,
                    ir::core::Op::Intrinsic(ir::intrinsic::Intrinsic::DenseArray, _)
                )
            });
        let mut table = Self {
            byte_views,
            ..Self::default()
        };
        for f in &v.program().functions {
            let sig = &f.signature;
            for t in sig.params.iter().map(|p| &p.ty).chain([&sig.result]) {
                table.intern(v, t, sig.item.span, 0)?;
            }
            for b in &f.blocks {
                for d in b
                    .params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
                {
                    table.intern(v, &d.ty, d.span, 0)?;
                }
            }
        }
        Ok(table)
    }
    pub fn index(&self, t: &IrTy) -> Option<u32> {
        self.indices.get(t).copied()
    }
    pub fn value(&self, t: &IrTy) -> Option<ValType> {
        scalar(t).or_else(|| {
            self.index(t).map(|i| {
                // Allocation still uses the concrete i64 array type. Values may
                // also point at a packed array published by dense.array.
                if self.byte_views && matches!(t, IrTy::Array(e) if **e == IrTy::Int) {
                    ValType::Ref(RefType {
                        nullable: false,
                        heap_type: HeapType::Abstract {
                            shared: false,
                            ty: AbstractHeapType::Array,
                        },
                    })
                } else {
                    reference(i)
                }
            })
        })
    }
    pub fn variant(&self, t: &IrTy, k: usize) -> Option<u32> {
        self.variants.get(&(t.clone(), k)).copied()
    }
    /// The WasmGC function `$sig` type index for a closure `IrTy::Function`,
    /// taking `((ref null struct), args...) -> result` for `ref.func` / `call_ref`.
    pub fn closure_signature(&self, t: &IrTy) -> Option<u32> {
        self.closures.get(t).copied()
    }
    /// The WasmGC `$vt` vtable struct type index for an `IrTy::Dyn` trait object.
    pub fn vtable(&self, t: &IrTy) -> Option<u32> {
        self.vtables.get(t).map(|(vt, _)| *vt)
    }
    /// The WasmGC method `$sig` function type indices in declaration slot order
    /// for an `IrTy::Dyn` trait object.
    pub fn dyn_methods(&self, t: &IrTy) -> Option<&[u32]> {
        self.vtables.get(t).map(|(_, sigs)| sigs.as_slice())
    }
    /// The WasmGC method `$sig` function type index for slot `slot` of an
    /// `IrTy::Dyn` trait object.
    pub fn dyn_method(&self, t: &IrTy, slot: usize) -> Option<u32> {
        self.dyn_methods(t).and_then(|sigs| sigs.get(slot).copied())
    }
    pub fn section(&self) -> TypeSection {
        let mut s = TypeSection::new();
        if !self.definitions.is_empty() {
            s.ty().rec(self.definitions.clone())
        }
        s
    }
    pub fn next_index(&self) -> u32 {
        self.definitions.len() as u32
    }
    fn append(&mut self, ty: SubType) -> u32 {
        let i = self.next_index();
        self.definitions.push(ty);
        i
    }
    fn intern(
        &mut self,
        v: &Verified<'_>,
        t: &IrTy,
        span: Span,
        depth: usize,
    ) -> Result<ValType, Unsupported> {
        use IrTy::*;
        if let Some(x) = self.value(t) {
            return Ok(x);
        }
        if depth > ir::MAX_TYPE_DEPTH
            || ir::measure(t).1 > ir::MAX_TYPE_SIZE
            || self.indices.len() >= ir::MAX_INSTANCES
        {
            return Err(Unsupported {
                span,
                feature: "WasmGC type expansion",
            });
        }
        let p = v.program();
        let i = self.append(subtype(record(vec![])));
        self.indices.insert(t.clone(), i);
        let mut val = |t: &IrTy| self.intern(v, t, span, depth + 1);
        let env = ValType::Ref(RefType {
            nullable: true,
            heap_type: HeapType::Abstract {
                shared: false,
                ty: AbstractHeapType::Struct,
            },
        });
        let inner = match t {
            Unit | Bool | Int | F32 | F64 | Char => unreachable!(),
            Tensor(..) => {
                return Err(Unsupported {
                    span,
                    feature: "tensor",
                });
            }
            Never | Param(_) => {
                return Err(Unsupported {
                    span,
                    feature: "uninhabited or unresolved type",
                });
            }
            // WasmGC array storage is physically `mut` so dynamic operations
            // (`Concat`, `Update`, `Push`, `Own`) can allocate via
            // `array.new_default` and initialize elements with `array.copy` /
            // `array.set`. Logical immutability is guaranteed by Core IR
            // codegen, which never mutates an array after construction.
            String | Octets => CompositeInnerType::Array(ArrayType(FieldType {
                element_type: StorageType::I8,
                mutable: true,
            })),
            Array(e) => CompositeInnerType::Array(ArrayType(FieldType {
                element_type: StorageType::Val(nullable(val(e)?)),
                mutable: true,
            })),
            Slice(e) => record(vec![val(&Array(e.clone()))?, ValType::I32, ValType::I32]),
            StrView => record(vec![val(&String)?, ValType::I32, ValType::I32]),
            Environment(id) => record(
                p.functions[id.0]
                    .captures
                    .iter()
                    .map(&mut val)
                    .collect::<Result<_, _>>()?,
            ),
            Function(args, r, _) => {
                let mut params = vec![env];
                for a in args {
                    params.push(val(a)?)
                }
                let result = val(r)?;
                let sig = self.append(subtype(CompositeInnerType::Func(FuncType::new(
                    params,
                    [result],
                ))));
                self.closures.insert(t.clone(), sig);
                record(vec![reference(sig), env])
            }
            Dyn(id, _) => {
                let mut methods = vec![];
                let mut method_sigs = vec![];
                for f in p
                    .functions
                    .iter()
                    .filter(|f| f.declaration.is_some_and(|(tr, _)| tr == *id))
                {
                    // Dispatch thunks take a boxed receiver before the ordinary arguments.
                    let mut params = vec![env];
                    for a in f.signature.params.iter().skip(1) {
                        params.push(self.intern(v, &a.ty, a.item.span, depth + 1)?);
                    }
                    let result =
                        self.intern(v, &f.signature.result, f.signature.item.span, depth + 1)?;
                    let sig = self.append(subtype(CompositeInnerType::Func(FuncType::new(
                        params,
                        [result],
                    ))));
                    method_sigs.push(sig);
                    methods.push(reference(sig));
                }
                let vt = self.append(subtype(record(methods)));
                self.vtables.insert(t.clone(), (vt, method_sigs));
                record(vec![env, reference(vt)])
            }
            Adt(id, args) => match &p.adts[id.0].shape {
                Shape::Record(fs) => record(
                    std::iter::once(Ok(ValType::I32))
                        .chain(fs.iter().map(|f| val(&ir::subst(&f.ty, args))))
                        .collect::<Result<_, _>>()?,
                ),
                Shape::Enum(vs) => {
                    let mut base = subtype(record(vec![ValType::I32, ValType::I32]));
                    base.is_final = false;
                    self.definitions[i as usize] = base;
                    for (k, (_, fs)) in vs.iter().enumerate() {
                        let mut fields = vec![ValType::I32, ValType::I32];
                        for f in fs {
                            fields.push(self.intern(
                                v,
                                &ir::subst(&f.ty, args),
                                f.item.span,
                                depth + 1,
                            )?)
                        }
                        let mut variant = subtype(record(fields));
                        variant.supertype_idx = Some(i);
                        let idx = self.append(variant);
                        self.variants.insert((t.clone(), k), idx);
                    }
                    return Ok(reference(i));
                }
            },
        };
        self.definitions[i as usize] = subtype(inner);
        Ok(self.value(t).unwrap())
    }
}
