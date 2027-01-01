//! Pure, whole-program lowering of the basic subset (ADR 0260).
use super::intrinsic::Intrinsic as N;
use super::*;
use crate::{Checked, Ty};
use hir::{Expr, ExprKind as H};
use shiki_syntax as ast;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) mod cfg;
#[path = "closure.rs"]
mod closure;
pub use cfg::lower_to_core;
pub(super) use cfg::{Resolve, Resolved, lower_function};
use closure::Lookup;

type Result<T> = std::result::Result<T, Unsupported>;

/// An index of an assignment target: a literal or the local holding it.
#[derive(Clone, Copy)]
enum Step {
    Index(std::result::Result<i64, LocalId>),
    Field(FieldId),
}
type Idx = (Span, Step);

fn has_half_argument(t: &Ty) -> bool {
    match t {
        Ty::Narrow(ast::Dtype::F16 | ast::Dtype::BF16) => true,
        Ty::Array(x)
        | Ty::Slice(x)
        | Ty::Option(x)
        | Ty::Sized(x, _)
        | Ty::Deque(x)
        | Ty::BinaryHeap(x) => has_half_argument(x),
        Ty::Result(x, y) | Ty::Map(x, y) => has_half_argument(x) || has_half_argument(y),
        Ty::Named(_, args) => args.iter().any(has_half_argument),
        _ => false,
    }
}

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// Run both lowering stages without executing or verifying the result.
/// Libraries expose every non-generic free function. For programs with
/// unsupported declarations only the entry points and their callees are required.
pub fn lower_checked_to_core(checked: &Checked<'_>) -> Result<Program<core::Function>> {
    if let Some(main) = checked
        .program
        .functions
        .iter()
        .find(|f| f.asynchronous && matches!(f.name.text.as_str(), "main" | "@::main"))
    {
        return super::asynchronous::lower(checked, main);
    }
    lower_checked_to_core_with(checked, Extensions::default())
}

/// What lowering accepts beyond the default Core subset that every Core
/// consumer runs. The default accepts exactly that subset, so the Phase 0 VM
/// path of `shiki run` is unchanged; the Cranelift JIT (ADR 0274) opts in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    /// JS-only imports are never emitted for portable, native or VM programs.
    pub javascript: bool,
    /// Plain `@test` functions (no attributes, cases, groups or hooks) and
    /// `assert cond` on a Bool, lowered to a branch
    /// to an `SHK-R003` "assertion failed" trap at the condition's span.
    pub tests: bool,
    /// Let Cranelift reconstruct scalar operands from the branch into the trap.
    pub native_scalar_asserts: bool,
}

impl Extensions {
    /// Everything the native Cranelift pipeline lowers beyond the default subset.
    pub const NATIVE: Self = Self {
        javascript: false,
        tests: true,
        native_scalar_asserts: true,
    };

    /// VM and JS execute traps literally, so preserve comparison details in Core.
    pub const PORTABLE_TESTS: Self = Self {
        javascript: false,
        tests: true,
        native_scalar_asserts: false,
    };
}

/// The test runner selects its own roots. Native language extensions (for
/// example, assertions) do not make test declarations executable entries.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn lower_tests(checked: &Checked<'_>) -> Result<Program<core::Function>> {
    let entries = checked
        .program
        .functions
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.test.then_some(FnId(i)))
        .collect::<Vec<_>>();
    let (hir, traits, deferred) = lower_hir(checked, true, Extensions::NATIVE)?;
    super::mono::specialize(&hir, &traits, &entries, &deferred)
}

/// [`lower_checked_to_core`] with [`Extensions`].
pub fn lower_checked_to_core_with(
    checked: &Checked<'_>,
    extensions: Extensions,
) -> Result<Program<core::Function>> {
    // A modified declaration can be injected by an otherwise synchronous
    // import (e.g. the Fs wrappers). Keep its diagnostic on the worklist,
    // including when reached through a lifted function or a method table.
    let p = checked.program;
    let modified = p
        .functions
        .iter()
        .any(|f| f.test || reject_modifiers(f, extensions.tests, extensions.javascript).is_err())
        || p.impls
            .iter()
            .flat_map(|i| &i.methods)
            .chain(p.traits.iter().flat_map(|t| &t.defaults))
            .any(|f| reject_modifiers(f, false, extensions.javascript).is_err())
        || p.traits.iter().any(|t| {
            t.methods
                .iter()
                .any(|m| m.asynchronous && !extensions.javascript || m.no_alloc)
        });
    if modified
        && let Some(i) = p
            .functions
            .iter()
            .position(|f| !f.test && matches!(f.name.text.as_str(), "main" | "@::main"))
    {
        let (hir, traits, deferred) = lower_hir(checked, true, extensions)?;
        return super::mono::specialize(&hir, &traits, &[FnId(i)], &deferred);
    }
    // Hidden byte declarations share a module with Edition 2026 host
    // codecs. Only queue those helpers if a user root actually calls them.
    // Plot uses these types transitively through Image. Its publication
    // adapters and optional codecs must not become implicit program roots.
    // The full collection prelude for native Map assertions also contains
    // unrelated helpers (e.g. scientific formatting) outside Native Core.
    let native_prelude = extensions.tests && {
        let helper = prelude::function("assertion_message");
        checked
            .program
            .functions
            .iter()
            .any(|f| f.name.text == helper)
    };
    // A call to the chunk kernel does not need the unrelated collection
    // impls (including derived traits) as Core entry points.
    if native_prelude
        || p.functions
            .iter()
            .any(|f| f.name.text == prelude::CHUNK_LEAF)
        || crate::bytes::has_user_values(checked)
        || checked
            .program
            .structs
            .iter()
            .any(|s| s.name.text == "std::plot::Scene")
    {
        let (hir, traits, deferred) = lower_hir(checked, true, extensions)?;
        let roots = super::roots(&hir, &traits)
            .into_iter()
            .filter(|f| {
                let name = &hir.functions[f.0].signature.item.name;
                !name.starts_with("std::")
            })
            .collect::<Vec<_>>();
        return super::mono::specialize(&hir, &traits, &roots, &deferred);
    }
    let (hir, traits) = lower_to_hir_with_traits_and(checked, extensions)?;
    let mut roots = super::roots(&hir, &traits);
    // The hidden prelude supplies implementations, not library entry points.
    // An iterator or FFT needs only its own callees, not e.g. the regex host.
    roots.retain(|id| hir.modules[hir.functions[id.0].signature.module.0].name != prelude::PATH);
    super::monomorphize(&hir, &traits, &roots)
}

fn named(n: &ast::Name) -> Named {
    Named {
        name: n.text.clone(),
        span: n.span,
    }
}

/// The ADTs that lowering has met so far, declared on first use so that a
/// program without any keeps an empty table (#465). User structs and enums
/// keep their generic parameters; `Option`, `Result` and each tuple arity
/// are generic builtins with synthetic spans. Instances are closed.
struct Adts<'a> {
    javascript: bool,
    operations: &'a RefCell<Vec<Operation>>,
    program: &'a ast::Program,
    checked: &'a Checked<'a>,
    module_of: &'a dyn Fn(&str) -> ModuleId,
    /// Traits by name, for trait object types.
    traits: &'a HashMap<String, TraitId>,
    by_name: HashMap<String, AdtId>,
    adts: Vec<Adt>,
}

const SYNTHETIC: Span = Span {
    file: 0,
    start: Span::SYNTHETIC,
    end: Span::SYNTHETIC,
};

fn synthetic(name: &str) -> Named {
    Named {
        name: name.into(),
        span: SYNTHETIC,
    }
}

impl Adts<'_> {
    /// A Core type, with the type parameter `params[i]` of the enclosing
    /// function or ADT declaration as `IrTy::Param(i)`.
    fn ty(&mut self, t: &Ty, params: &[String], span: Span) -> Result<IrTy> {
        Ok(match t {
            Ty::Never if self.javascript => IrTy::Never,
            Ty::Unit => IrTy::Unit,
            Ty::Int => IrTy::Int,
            Ty::Fixed(w)
                if self.javascript
                    && matches!(
                        w.suffix(),
                        "u8" | "i8" | "u16" | "i16" | "u32" | "i32" | "i64"
                    ) =>
            {
                IrTy::Int
            }
            Ty::EnumSet(_)
            | Ty::EnumMap(..)
            | Ty::Soa(_)
            | Ty::Iterator(_)
            | Ty::Shared(..)
            | Ty::Resource(_)
                if self.javascript
                    && (!matches!(t, Ty::Iterator(_))
                        || !self
                            .program
                            .structs
                            .iter()
                            .any(|s| s.name.text == prelude::name("Iter"))) =>
            {
                let (key, parts) = match t {
                    // Untyped locks and typed cells can appear in one package.
                    // They have distinct ADT arities even with the same spelling.
                    Ty::Resource("Mutex") => ("$Mutex", vec![]),
                    Ty::Resource("Atomic") => ("$Atomic", vec![]),
                    Ty::Resource(name) => (*name, vec![]),
                    Ty::Shared(name, x) => (*name, vec![x]),
                    Ty::EnumSet(x) => ("$EnumSet", vec![x]),
                    Ty::EnumMap(k, v) => ("$EnumMap", vec![k, v]),
                    Ty::Soa(x) => ("$Soa", vec![x]),
                    Ty::Iterator(x) => ("$Iterator", vec![x]),
                    _ => unreachable!(),
                };
                let args = parts
                    .iter()
                    .map(|x| self.ty(x, params, span))
                    .collect::<Result<Vec<_>>>()?;
                let id = if let Some(id) = self.by_name.get(key) {
                    *id
                } else {
                    self.push(
                        key.into(),
                        Adt {
                            named_variants: vec![],
                            module: ModuleId(0),
                            item: synthetic(key),
                            params: (0..args.len())
                                .map(|n| synthetic(&format!("T{n}")))
                                .collect(),
                            shape: Shape::Record(vec![]),
                            affine: false,
                        },
                    )
                };
                IrTy::Adt(id, args)
            }
            Ty::Bool => IrTy::Bool,
            // ADR 0288: a quantity is its F64 magnitude in SI base units;
            // its unit is static.
            Ty::F64 => IrTy::F64,
            Ty::Narrow(ast::Dtype::F32) => IrTy::F32,
            Ty::Narrow(ast::Dtype::F16 | ast::Dtype::BF16) if self.javascript => IrTy::F64,
            Ty::Numeric(ast::Numeric::Complex(unit)) if unit.is_none() || self.javascript => {
                let key = if unit.is_some() {
                    "@ComplexQuantity"
                } else {
                    "@Complex"
                };
                let id = if let Some(id) = self.by_name.get(key) {
                    *id
                } else {
                    self.push(
                        key.into(),
                        Adt {
                            named_variants: Vec::new(),
                            module: ModuleId(0),
                            item: synthetic(key),
                            params: unit.iter().map(|_| synthetic("T")).collect(),
                            shape: Shape::Record(
                                ["0", "1"]
                                    .into_iter()
                                    .map(|n| super::Field {
                                        item: synthetic(n),
                                        ty: if unit.is_some() {
                                            IrTy::Param(TypeParamId(0))
                                        } else {
                                            IrTy::F64
                                        },
                                    })
                                    .collect(),
                            ),
                            affine: false,
                        },
                    )
                };
                IrTy::Adt(
                    id,
                    unit.iter()
                        .map(|d| IrTy::Adt(self.quantity(d), vec![]))
                        .collect(),
                )
            }
            // ADR 0288: a quantity is a record of its F64 magnitude in SI base
            // units, one ADT per printed unit.
            Ty::Numeric(ast::Numeric::Tensor(dtype, axes)) => {
                IrTy::Tensor(format!("{dtype:?}"), axes.clone())
            }
            Ty::Numeric(shiki_syntax::Numeric::Quantity(d)) => IrTy::Adt(self.quantity(d), vec![]),
            Ty::Char => IrTy::Char,
            // Collections and iterators are prelude structs (ADR 0288).
            Ty::Map(k, v) => {
                let args = vec![self.ty(k, params, span)?, self.ty(v, params, span)?];
                IrTy::Adt(self.user(&prelude::name("Map"), span)?, args)
            }
            Ty::Set(e) | Ty::Deque(e) | Ty::Iterator(e) | Ty::BinaryHeap(e) => {
                let name = match t {
                    Ty::Set(_) => "Set",
                    Ty::Deque(_) => "Deque",
                    Ty::BinaryHeap(_) => "Heap",
                    _ => "Iter",
                };
                let args = vec![self.ty(e, params, span)?];
                IrTy::Adt(self.user(&prelude::name(name), span)?, args)
            }
            // Sequences and views (ADR 0268).
            Ty::String => IrTy::String,
            Ty::Named(n, _) if n == "std::bytes::Storage" => IrTy::Octets,
            Ty::StrView => IrTy::StrView,
            Ty::Sized(item, dimensions) if self.javascript => dimensions
                .iter()
                .fold(self.ty(item, params, span)?, |ty, _| {
                    IrTy::Array(Box::new(ty))
                }),
            Ty::Array(t) => IrTy::Array(Box::new(self.ty(t, params, span)?)),
            Ty::Slice(t) => IrTy::Slice(Box::new(self.ty(t, params, span)?)),
            Ty::Param(p) => match params.iter().position(|n| n == p) {
                Some(i) => IrTy::Param(TypeParamId(i)),
                None => return Err(unsupported(span, "type")),
            },
            Ty::Dyn(name, _) => match self.traits.get(name) {
                Some(t) => IrTy::Dyn(*t, vec![]),
                None => return Err(unsupported(span, "trait object")),
            },
            Ty::Function(ps, r, row) => IrTy::Function(
                ps.iter()
                    .map(|p| self.ty(p, params, span))
                    .collect::<Result<_>>()?,
                Box::new(self.ty(r, params, span)?),
                closed_row(row, self.operations, span)?,
            ),
            Ty::Option(x) => {
                let x = self.ty(x, params, span)?;
                IrTy::Adt(self.builtin("Option"), vec![x])
            }
            Ty::Result(x, e) => {
                let x = self.ty(x, params, span)?;
                let e = self.ty(e, params, span)?;
                IrTy::Adt(self.builtin("Result"), vec![x, e])
            }
            // Field types keep some spellings of the source (ADR 0288).
            Ty::Named(name, args) if args.is_empty() && name == "F64" => IrTy::F64,
            Ty::Named(name, args) if args.is_empty() && name == "Char" => IrTy::Char,
            Ty::Named(name, args) => {
                let args = args
                    .iter()
                    .map(|a| self.ty(a, params, span))
                    .collect::<Result<Vec<_>>>()?;
                let id = if name == ast::TUPLE {
                    self.tuple(args.len())
                } else {
                    self.user(name, span)?
                };
                IrTy::Adt(id, args)
            }
            _ => return Err(unsupported(span, "type")),
        })
    }

    fn push(&mut self, key: String, adt: Adt) -> AdtId {
        let id = AdtId(self.adts.len());
        self.adts.push(adt);
        self.by_name.insert(key, id);
        id
    }

    /// The record ADT of quantities printed with `d`'s unit.
    fn quantity(&mut self, d: &shiki_syntax::Dimension) -> AdtId {
        let label = if d.exponents == [0; 7] {
            String::new()
        } else {
            d.to_string()
        };
        let name = format!("{}{label}", super::QUANTITY);
        if let Some(id) = self.by_name.get(&name) {
            return *id;
        }
        self.push(
            name.clone(),
            Adt {
                named_variants: Vec::new(),
                module: ModuleId(0),
                item: synthetic(&name),
                params: vec![],
                shape: Shape::Record(vec![super::Field {
                    item: synthetic("value"),
                    ty: IrTy::F64,
                }]),
                affine: false,
            },
        )
    }

    fn builtin(&mut self, name: &str) -> AdtId {
        if let Some(id) = self.by_name.get(name) {
            return *id;
        }
        let field = |i: usize| super::Field {
            item: synthetic("0"),
            ty: IrTy::Param(TypeParamId(i)),
        };
        let (params, variants) = match name {
            "Option" => (
                vec![synthetic("T")],
                vec![
                    (synthetic("None"), vec![]),
                    (synthetic("Some"), vec![field(0)]),
                ],
            ),
            _ => (
                vec![synthetic("T"), synthetic("E")],
                vec![
                    (synthetic("Ok"), vec![field(0)]),
                    (synthetic("Err"), vec![field(1)]),
                ],
            ),
        };
        self.push(
            name.into(),
            Adt {
                named_variants: Vec::new(),
                module: ModuleId(0),
                item: synthetic(name),
                params,
                shape: Shape::Enum(variants),
                affine: false,
            },
        )
    }

    fn tuple(&mut self, arity: usize) -> AdtId {
        let key = format!("{}{arity}", ast::TUPLE);
        if let Some(id) = self.by_name.get(&key) {
            return *id;
        }
        let fields = (0..arity)
            .map(|i| super::Field {
                item: synthetic(&i.to_string()),
                ty: IrTy::Param(TypeParamId(i)),
            })
            .collect();
        self.push(
            key,
            Adt {
                named_variants: Vec::new(),
                module: ModuleId(0),
                item: synthetic(ast::TUPLE),
                params: (0..arity).map(|i| synthetic(&format!("T{i}"))).collect(),
                shape: Shape::Record(fields),
                affine: false,
            },
        )
    }

    /// A source struct or enum, declared before its fields are resolved so
    /// that recursive types refer to themselves.
    fn user(&mut self, name: &str, span: Span) -> Result<AdtId> {
        if let Some(id) = self.by_name.get(name) {
            return Ok(*id);
        }
        let p = self.program;
        let g = &self.checked.globals;
        let params_of = |generics: &[ast::TypeParam]| -> Result<Vec<String>> {
            generics
                .iter()
                .map(|t| {
                    if t.constant {
                        Err(unsupported(t.name.span, "const generic"))
                    } else {
                        Ok(t.name.text.clone())
                    }
                })
                .collect()
        };
        if let Some(s) = p.structs.iter().find(|s| s.name.text == name) {
            if s.affine && !self.javascript || s.bitfield.is_some() || !s.bounds.is_empty() {
                return Err(unsupported(s.name.span, "struct modifiers"));
            }
            let params = params_of(&s.generics)?;
            let id = self.push(
                name.into(),
                Adt {
                    named_variants: Vec::new(),
                    module: (self.module_of)(name),
                    item: named(&s.name),
                    params: s.generics.iter().map(|t| named(&t.name)).collect(),
                    shape: Shape::Record(vec![]),
                    affine: s.affine,
                },
            );
            let types = g.records.get(name).ok_or(unsupported(span, "struct"))?;
            let mut fields = vec![];
            for (f, _) in &s.fields {
                let t = types.get(&f.text).ok_or(unsupported(f.span, "field"))?;
                fields.push(super::Field {
                    item: named(f),
                    ty: self.ty(t, &params, f.span)?,
                });
            }
            self.adts[id.0].shape = Shape::Record(fields);
            return Ok(id);
        }
        if let Some(e) = p.enums.iter().find(|e| e.name.text == name) {
            if e.affine && !self.javascript {
                return Err(unsupported(e.name.span, "enum modifiers"));
            }
            let params = params_of(&e.generics)?;
            let id = self.push(
                name.into(),
                Adt {
                    named_variants: Vec::new(),
                    module: (self.module_of)(name),
                    item: named(&e.name),
                    params: e.generics.iter().map(|t| named(&t.name)).collect(),
                    shape: Shape::Enum(vec![]),
                    affine: e.affine,
                },
            );
            let mut variants = vec![];
            for (v, payload) in &e.variants {
                let types = &g
                    .variants
                    .get(&v.text)
                    .ok_or(unsupported(v.span, "variant"))?
                    .1;
                let mut fields = vec![];
                for (i, (t, annotation)) in types.iter().zip(payload).enumerate() {
                    let at = annotation.span().unwrap_or(v.span);
                    fields.push(super::Field {
                        item: Named {
                            name: i.to_string(),
                            span: at,
                        },
                        ty: self.ty(t, &params, at)?,
                    });
                }
                variants.push((named(v), fields));
            }
            self.adts[id.0].shape = Shape::Enum(variants);
            return Ok(id);
        }
        // A field type spelled `Map[K, V]` names the builtin (ADR 0288).
        let builtin = match name {
            "Map" => "Map",
            "Set" => "Set",
            "Deque" => "Deque",
            "Iterator" => "Iter",
            "BinaryHeap" => "Heap",
            _ => return Err(unsupported(span, "type")),
        };
        let full = prelude::name(builtin);
        if p.structs.iter().any(|s| s.name.text == full) {
            let id = self.user(&full, span)?;
            self.by_name.insert(name.into(), id);
            return Ok(id);
        }
        Err(unsupported(span, "type"))
    }

    fn record<'s>(&'s self, ty: &'s IrTy) -> Option<(&'s [super::Field], &'s [IrTy])> {
        match ty {
            IrTy::Adt(id, args) => match &self.adts[id.0].shape {
                Shape::Record(fields) => Some((fields, args)),
                Shape::Enum(_) => None,
            },
            _ => None,
        }
    }

    /// The variant spelled `text` (`Some`, `Shape.Dot`, `.Dot`, or a
    /// scoped `Enum@Dot`) of the enum instance `ty` and its payload types.
    fn variant(&self, ty: &IrTy, text: &str) -> Option<(VariantId, Vec<IrTy>)> {
        let IrTy::Adt(id, args) = ty else {
            return None;
        };
        let Shape::Enum(variants) = &self.adts[id.0].shape else {
            return None;
        };
        let wanted = crate::types::tag(text);
        let short = |n: &str| n.rsplit('@').next().unwrap_or(n).to_owned();
        let i = variants
            .iter()
            .position(|(v, _)| v.name == wanted)
            .or_else(|| {
                variants
                    .iter()
                    .position(|(v, _)| short(&v.name) == short(wanted))
            })?;
        let payload = variants[i]
            .1
            .iter()
            .map(|f| super::verify::subst(&f.ty, args))
            .collect();
        Some((VariantId(i), payload))
    }
}

/// Resolve the entire checked program into the basic HIR subset.
/// Trait and impl tables are dropped; see [`lower_to_hir_with_traits`].
pub fn lower_to_hir(checked: &Checked<'_>) -> Result<Program<hir::Function>> {
    lower_to_hir_with(checked, Extensions::default())
}

/// [`lower_to_hir`] with [`Extensions`].
pub fn lower_to_hir_with(
    checked: &Checked<'_>,
    extensions: Extensions,
) -> Result<Program<hir::Function>> {
    lower_to_hir_with_traits_and(checked, extensions).map(|(p, _)| p)
}

/// Where a HIR function comes from, for its type parameters and receiver.
enum Origin<'a> {
    Free(&'a ast::Function),
    /// Impl index and method.
    Method(usize, &'a ast::Function),
    /// Trait index and default body.
    Default(usize, &'a ast::Function),
}

impl<'a> Origin<'a> {
    fn function(&self) -> &'a ast::Function {
        match self {
            Self::Free(f) | Self::Method(_, f) | Self::Default(_, f) => f,
        }
    }
}

/// The parameters and bounds a function body sees, before any body exists.
struct Header {
    /// The source name, without an impl's target.
    name: String,
    type_params: Vec<Named>,
    obligations: Vec<hir::Obligation>,
    params: Vec<IrTy>,
    result: IrTy,
    /// The declared row: closed over Console and synchronous operations.
    effects: Effects,
    /// Lazily lowered, why this header is outside the subset: every call
    /// fails with it.
    error: Option<Unsupported>,
}

/// Names visible while resolving types: traits by name, type parameters
/// of the enclosing declaration by position, and the program's ADTs.
struct Scope<'s, 'a> {
    traits: &'s HashMap<String, TraitId>,
    type_params: &'s [Named],
    adts: &'s RefCell<Adts<'a>>,
}

impl Scope<'_, '_> {
    fn checked_ty(&self, t: &Ty, span: Span) -> Result<IrTy> {
        let params: Vec<String> = self.type_params.iter().map(|p| p.name.clone()).collect();
        self.adts.borrow_mut().ty(t, &params, span)
    }

    fn ast_ty(&self, t: Option<&ast::Type>, span: Span) -> Result<IrTy> {
        match t {
            None => Ok(IrTy::Unit),
            Some(ast::Type::Named(n, args)) if args.is_empty() => match n.text.as_str() {
                "Never" if self.adts.borrow().javascript => Ok(IrTy::Never),
                "Unit" => Ok(IrTy::Unit),
                "Int" => Ok(IrTy::Int),
                "Bool" => Ok(IrTy::Bool),
                "F64" => Ok(IrTy::F64),
                "F32" => Ok(IrTy::F32),
                "Char" => Ok(IrTy::Char),
                "String" => Ok(IrTy::String),
                "std::bytes::Storage" => Ok(IrTy::Octets),
                "StrView" => Ok(IrTy::StrView),
                other if self.type_params.iter().any(|p| p.name == other) => {
                    self.param(other, n.span)
                }
                // A user struct or enum without type arguments (#465).
                other => match self.adts.borrow_mut().user(other, n.span) {
                    Ok(id) => Ok(IrTy::Adt(id, vec![])),
                    Err(_) => self.param(other, n.span),
                },
            },
            Some(ast::Type::Named(n, args)) if args.len() == 1 && n.text == "Array" => {
                Ok(IrTy::Array(Box::new(self.ast_ty(Some(&args[0]), n.span)?)))
            }
            Some(ast::Type::Named(n, args)) if args.len() == 1 && n.text == "Slice" => {
                Ok(IrTy::Slice(Box::new(self.ast_ty(Some(&args[0]), n.span)?)))
            }
            Some(ast::Type::Named(n, args)) if args.len() == 1 && n.text == "Option" => {
                let x = self.ast_ty(Some(&args[0]), n.span)?;
                Ok(IrTy::Adt(self.adts.borrow_mut().builtin("Option"), vec![x]))
            }
            Some(ast::Type::Named(n, args)) if args.len() == 2 && n.text == "Result" => {
                let x = self.ast_ty(Some(&args[0]), n.span)?;
                let e = self.ast_ty(Some(&args[1]), n.span)?;
                Ok(IrTy::Adt(
                    self.adts.borrow_mut().builtin("Result"),
                    vec![x, e],
                ))
            }
            // A user struct or enum (#465).
            Some(ast::Type::Named(n, args)) => {
                let args = args
                    .iter()
                    .map(|a| self.ast_ty(Some(a), n.span))
                    .collect::<Result<Vec<_>>>()?;
                let id = self.adts.borrow_mut().user(&n.text, n.span)?;
                Ok(IrTy::Adt(id, args))
            }
            Some(ast::Type::Dyn(names, s)) if names.len() == 1 => self.object(&names[0].text, *s),
            Some(t) => Err(unsupported(t.span().unwrap_or(span), "type")),
        }
    }

    fn param(&self, name: &str, span: Span) -> Result<IrTy> {
        self.type_params
            .iter()
            .position(|p| p.name == name)
            .map(|i| IrTy::Param(TypeParamId(i)))
            .ok_or(unsupported(span, "type"))
    }

    fn object(&self, name: &str, span: Span) -> Result<IrTy> {
        self.traits
            .get(name)
            .map(|t| IrTy::Dyn(*t, vec![]))
            .ok_or(unsupported(span, "trait object"))
    }

    fn obligations(&self, bounds: &[(ast::Name, ast::Name)]) -> Result<Vec<hir::Obligation>> {
        bounds
            .iter()
            // Sealed transfer markers have no dispatch slots. The source
            // checker has already discharged the concrete obligations.
            .filter(|(_, bound)| {
                !(matches!(bound.text.as_str(), "Send" | "Sync")
                    || (self.adts.borrow().javascript
                        && matches!(bound.text.as_str(), "Display" | "Default")))
                    || self.traits.contains_key(&bound.text)
            })
            .map(|(param, bound)| {
                Ok(hir::Obligation {
                    span: bound.span,
                    trait_id: *self
                        .traits
                        .get(&bound.text)
                        .ok_or(unsupported(bound.span, "bound"))?,
                    receiver: self.param(&param.text, param.span)?,
                    arguments: vec![],
                })
            })
            .collect()
    }
}

fn reject_modifiers(f: &ast::Function, allow_plain_tests: bool, javascript: bool) -> Result<()> {
    let span = f.name.span;
    if let Some(e) = &f.decreases {
        return Err(unsupported(e.span, "contract"));
    }
    // A plain `@test` has no attributes; with them it may have cases,
    // groups, hooks, a snapshot or a timeout, which only the runner knows.
    let plain_test = f.test && f.testing.is_none() && f.generics.is_empty() && allow_plain_tests;
    if f.test && !plain_test
        || f.testing.is_some()
        || f.ghost
        || f.lemma
        || f.asynchronous && !javascript
        || f.extern_c
        || f.generator && !javascript
        || f.no_alloc
        || !f.equations.is_empty()
        || f.generics.iter().any(|g| g.constant)
    {
        return Err(unsupported(span, "function modifiers"));
    }
    Ok(())
}

/// The `Console` operations in declaration order: `print`, `println` and
/// `eprintln`, each taking one value (#468).
pub const CONSOLE: [&str; 3] = ["Console.print", "Console.println", "Console.eprintln"];

/// The row of `effects { Console }`, declaring its operations once.
fn console(operations: &RefCell<Vec<Operation>>) -> Effects {
    let mut ops = operations.borrow_mut();
    if ops.is_empty() {
        ops.extend(CONSOLE.iter().map(|n| Operation {
            item: synthetic(n),
            signature: None,
        }));
    }
    Effects {
        operations: (0..CONSOLE.len()).map(EffectOpId).collect(),
        tail: None,
    }
}

fn closed_row(
    row: &ast::EffectRow,
    operations: &RefCell<Vec<Operation>>,
    span: Span,
) -> Result<Effects> {
    if row.tail.is_some() || row.async_callback && operation(operations, "Async").is_none() {
        return Err(unsupported(span, "effects"));
    }
    let mut effects = Effects::default();
    for name in &row.labels {
        if name == "Console" {
            effects.operations.extend(console(operations).operations);
        } else {
            let id = operation(operations, name).ok_or(unsupported(span, "effects"))?;
            effects.operations.insert(id);
        }
    }
    Ok(effects)
}

fn operation(operations: &RefCell<Vec<Operation>>, name: &str) -> Option<EffectOpId> {
    // Rows carry resolved labels only. Never guess between ambiguous declarations.
    let ops = operations.borrow();
    let mut matches = ops.iter().enumerate().filter(|(_, o)| o.item.name == name);
    let (id, _) = matches.next()?;
    matches.next().is_none().then_some(EffectOpId(id))
}

/// Resolve the checked program into HIR plus the trait and impl tables that
/// monomorphization needs (ADR 0265). Free functions come first in source
/// order, then impl methods (impl order, then method order), then default
/// bodies (trait order, then method order).
pub fn lower_to_hir_with_traits(
    checked: &Checked<'_>,
) -> Result<(Program<hir::Function>, hir::Traits)> {
    lower_to_hir_with_traits_and(checked, Extensions::default())
}

fn lower_to_hir_with_traits_and(
    checked: &Checked<'_>,
    extensions: Extensions,
) -> Result<(Program<hir::Function>, hir::Traits)> {
    lower_hir(checked, false, extensions).map(|(p, t, _)| (p, t))
}

/// Failures of individual declarations that lazy lowering deferred: a
/// function whose header or body is outside the subset is kept as a stub
/// and reported only if monomorphization reaches it.
pub(super) type Deferred = HashMap<FnId, Unsupported>;

/// [`lower_to_hir_with_traits`], but with every failure that belongs to one
/// declaration deferred (`lazy`), so that a program may import modules of
/// which it reaches only the supported part (ADR 0288).
pub(super) fn lower_hir(
    checked: &Checked<'_>,
    lazy: bool,
    extensions: Extensions,
) -> Result<(Program<hir::Function>, hir::Traits, Deferred)> {
    let p = checked.program;
    let mut deferred = Deferred::new();
    macro_rules! reject {
        ($($field:ident.$name:ident),*) => {
            $(
                if let Some(item) = p.$field.first() {
                    return Err(unsupported(item.$name.span, stringify!($field)));
                }
            )*
        };
    }
    // Lazily, imports, aliases, constants and proofs are already resolved
    // or erased by the checker; a use of anything else fails where it is.
    if !lazy {
        reject!(
            imports.alias,
            aliases.name,
            templates.name,
            proofs.name,
            consts.name
        );
        if let Some(m) = p.expansions.first() {
            return Err(unsupported(m.call, "macro"));
        }
    }
    let main_module = || p.module.clone().unwrap_or_else(|| "main".into());
    let module_name = |f: &ast::Function| {
        f.name
            .text
            .rsplit_once("::")
            .map(|(m, _)| m.to_owned())
            .unwrap_or_else(main_module)
    };
    let mut trait_ids = HashMap::new();
    // Lazily, an unsupported trait is left out (`skipped`): its bounds,
    // objects and impls are then unsupported where they are used.
    let mut kept_traits = vec![];
    for t in &p.traits {
        let why = if !t.generics.is_empty() || t.instance.is_some() {
            Some("generic trait")
        } else if lazy
            && t.methods
                .iter()
                .any(|m| m.asynchronous && !extensions.javascript || m.no_alloc)
        {
            Some("trait method")
        } else if !t.supertraits.is_empty() || !t.associated.is_empty() {
            Some("trait")
        } else {
            None
        };
        match why {
            Some(w) if !lazy => return Err(unsupported(t.name.span, w)),
            Some(_) => {}
            None => {
                trait_ids.insert(t.name.text.clone(), TraitId(kept_traits.len()));
                kept_traits.push(t);
            }
        }
    }
    let mut origins: Vec<Origin<'_>> = p.functions.iter().map(Origin::Free).collect();
    let mut kept_impls = vec![];
    for (i, imp) in p.impls.iter().enumerate() {
        // A newtype's generated accessor shares the constructor span. Its
        // checked field projection is lowered directly in method().
        if extensions.javascript
            && imp.methods.iter().any(|m| {
                p.functions
                    .iter()
                    .any(|f| f.name.span == m.name.span && checked.is_invariant_ctor(f))
            })
        {
            continue;
        }
        if imp.derived || !imp.interface_args.is_empty() || !imp.associated.is_empty() {
            if lazy {
                continue;
            }
            return Err(unsupported(imp.target.span, "impl"));
        }
        if lazy
            && imp
                .interface
                .as_ref()
                .is_some_and(|t| !trait_ids.contains_key(&t.text))
        {
            if extensions.javascript
                && matches!(
                    imp.interface.as_ref().map(|s| s.text.as_str()),
                    Some("Display" | "Default")
                )
            {
                origins.extend(
                    imp.methods
                        .iter()
                        .filter(|m| checked.hook(m).is_some())
                        .map(|m| Origin::Method(i, m)),
                );
            }
            continue;
        }
        kept_impls.push(i);
        origins.extend(imp.methods.iter().map(|m| Origin::Method(i, m)));
    }
    for (i, t) in kept_traits.iter().enumerate() {
        origins.extend(t.defaults.iter().map(|d| Origin::Default(i, d)));
    }
    let mut ids = HashMap::new();
    let mut modules = std::collections::BTreeMap::new();
    // Declared functions first, then lifted closures and function items in
    // preorder (ADR 0267), appended after every declared body.
    let mut allocation = Functions::default();
    for o in &origins {
        let f = o.function();
        ids.insert(f.name.span, allocation.reserve());
        let module = match o {
            Origin::Free(f) => module_name(f),
            _ => main_module(),
        };
        modules.entry(module).or_insert(f.name.span);
    }
    let source_file_count = p
        .file_packages
        .keys()
        .copied()
        .chain(origins.iter().map(|o| o.function().name.span.file))
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let mut module_ids = HashMap::new();
    let modules = modules
        .into_iter()
        .enumerate()
        .map(|(i, (name, span))| {
            module_ids.insert(name.clone(), ModuleId(i));
            Named { name, span }
        })
        .collect();
    let module_of = |name: &str| {
        let m = name
            .rsplit_once("::")
            .map(|(m, _)| m.to_owned())
            .unwrap_or_else(main_module);
        module_ids.get(&m).copied().unwrap_or(ModuleId(0))
    };
    let operations = RefCell::new(vec![]);
    if !p.operations.is_empty() {
        console(&operations);
        operations
            .borrow_mut()
            .extend(p.operations.iter().map(|o| Operation {
                item: named(&o.name),
                signature: None,
            }));
    }
    if extensions.javascript {
        console(&operations);
        for label in [
            "Async",
            "FileSystem",
            "Environment",
            "Clock",
            "Database",
            "Network",
            "Random",
        ] {
            operations.borrow_mut().push(Operation {
                item: synthetic(label),
                signature: None,
            });
        }
    }
    let adts = RefCell::new(Adts {
        javascript: extensions.javascript,
        operations: &operations,
        program: p,
        checked,
        module_of: &module_of,
        traits: &trait_ids,
        by_name: HashMap::new(),
        adts: vec![],
    });

    let scope = Scope {
        traits: &trait_ids,
        type_params: &[],
        adts: &adts,
    };
    for (index, o) in p.operations.iter().enumerate() {
        let span = o.name.span;
        let Some(Ty::Function(inputs, output, _)) = checked.type_at(span) else {
            return Err(unsupported(span, "operation signature"));
        };
        let params = inputs
            .iter()
            .map(|t| scope.checked_ty(t, span))
            .collect::<Result<_>>()?;
        let ret = scope.checked_ty(output, span)?;
        operations.borrow_mut()[CONSOLE.len() + index].signature = Some((params, ret));
    }
    let self_param = || {
        vec![Named {
            name: "Self".into(),
            span: Span::default(),
        }]
    };
    // Trait method tables, with `Self` as type parameter zero.
    let mut traits = hir::Traits::default();
    for (i, t) in kept_traits.iter().enumerate() {
        let tps = self_param();
        let scope = Scope {
            traits: &trait_ids,
            type_params: &tps,
            adts: &adts,
        };
        let mut methods = vec![];
        for m in &t.methods {
            if !m.generics.is_empty()
                || !m.local_params.is_empty()
                || m.no_alloc
                || m.asynchronous && !extensions.javascript
            {
                return Err(unsupported(m.name.span, "trait method"));
            }
            if (!m.effects.is_empty() || m.effects.async_callback)
                && !(extensions.javascript && m.asynchronous)
            {
                return Err(unsupported(m.name.span, "effects"));
            }
            let params = m
                .params
                .iter()
                .map(|(n, t)| {
                    Ok(Param {
                        item: named(n),
                        ty: scope.ast_ty(Some(t), n.span)?,
                        local: false,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            if params.first().map(|p| &p.ty) != Some(&IrTy::Param(TypeParamId(0))) {
                return Err(unsupported(m.name.span, "method without self"));
            }
            let default = t
                .defaults
                .iter()
                .find(|d| d.name.text == m.name.text)
                .map(|d| ids[&d.name.span]);
            methods.push(hir::TraitMethod {
                signature: Signature {
                    module: module_ids[&main_module()],
                    item: named(&m.name),
                    params,
                    result: scope.ast_ty(m.result.as_ref(), m.name.span)?,
                    effects: closed_row(&m.effects, &operations, m.name.span)?,
                },
                default,
            });
        }
        let _ = i;
        traits.traits.push(hir::Trait {
            item: named(&t.name),
            methods,
        });
    }
    // Lazily, an impl outside the subset is left out of the tables.
    macro_rules! skip {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(_) if lazy => continue,
                Err(e) => return Err(e),
            }
        };
    }
    // A rejected header may lose its parameter types. Keep the impl owner
    // for receiver lookup so a deferred method still shadows trait methods.
    let mut receivers = HashMap::new();
    for imp in kept_impls.iter().map(|&i| &p.impls[i]) {
        let tps: Vec<Named> = imp.generics.iter().map(|g| named(&g.name)).collect();
        let scope = Scope {
            traits: &trait_ids,
            type_params: &tps,
            adts: &adts,
        };
        let target = skip!(scope.ast_ty(
            Some(&ast::Type::Named(imp.target.clone(), vec![])),
            imp.target.span,
        ));
        let Some(interface) = &imp.interface else {
            if !tps.is_empty() {
                skip!(Err(unsupported(imp.target.span, "generic inherent impl")));
            }
            for m in &imp.methods {
                let id = ids[&m.name.span];
                traits.inherent.push(id);
                if m.params.first().is_some_and(|(n, _)| n.text == "self") {
                    receivers.insert(id, target.clone());
                }
            }
            continue;
        };
        let trait_id = *skip!(
            trait_ids
                .get(&interface.text)
                .ok_or(unsupported(interface.span, "impl of a foreign trait"))
        );
        let declared = &traits.traits[trait_id.0].methods;
        let mut methods = vec![None; declared.len()];
        let mut unknown = None;
        for m in &imp.methods {
            match declared
                .iter()
                .position(|d| d.signature.item.name == m.name.text)
            {
                Some(slot) => methods[slot] = Some(ids[&m.name.span]),
                None => {
                    unknown.get_or_insert(unsupported(m.name.span, "impl method"));
                }
            }
        }
        if let Some(u) = unknown {
            skip!(Err(u));
        }
        if let Some(missing) = declared
            .iter()
            .zip(&methods)
            .find(|(d, m)| m.is_none() && d.default.is_none())
        {
            skip!(Err(unsupported(
                missing.0.signature.item.span,
                "missing method"
            )));
        }
        let obligations = skip!(scope.obligations(&imp.bounds));
        traits.impls.push(hir::Impl {
            trait_id,
            obligations,
            type_params: tps,
            target,
            methods,
        });
    }
    // Every header before any body, so calls may refer forward.
    let mut headers = Vec::with_capacity(origins.len());
    for o in &origins {
        let f = o.function();
        let header = (|| -> Result<Header> {
            reject_modifiers(
                f,
                matches!(o, Origin::Free(_)) && extensions.tests,
                extensions.javascript,
            )?;
            let (type_params, bounds): (Vec<Named>, &[(ast::Name, ast::Name)]) = match o {
                Origin::Free(f) => (
                    f.generics.iter().map(|g| named(&g.name)).collect(),
                    &f.bounds,
                ),
                Origin::Method(i, _) => {
                    let imp = &p.impls[*i];
                    (
                        imp.generics.iter().map(|g| named(&g.name)).collect(),
                        &imp.bounds,
                    )
                }
                Origin::Default(..) => (self_param(), &[]),
            };
            // A method sees the impl's parameters and bounds, and a default
            // body its own `Self`; it may not add any of its own.
            let inherited =
                |n: &ast::Name| n.text == "Self" || type_params.iter().any(|p| p.name == n.text);
            if let Origin::Method(..) | Origin::Default(..) = o
                && (!f.generics.iter().all(|g| inherited(&g.name))
                    || !f.bounds.iter().all(|(p, _)| inherited(p)))
            {
                return Err(unsupported(f.name.span, "generic method"));
            }
            let scope = Scope {
                traits: &trait_ids,
                type_params: &type_params,
                adts: &adts,
            };
            let mut obligations = scope.obligations(bounds)?;
            if let Origin::Default(t, _) = o {
                obligations.push(hir::Obligation {
                    span: f.name.span,
                    trait_id: TraitId(*t),
                    receiver: IrTy::Param(TypeParamId(0)),
                    arguments: vec![],
                });
            }
            let span = f.name.span;
            // A generated `T@try_from` shares the record's name span, where
            // the checker records the record's type: use the written types.
            if checked.is_invariant_ctor(f) {
                let record = f.name.text.strip_suffix("@try_from").expect("constructor");
                let mut all = adts.borrow_mut();
                let id = all.user(record, span)?;
                let Shape::Record(fields) = &all.adts[id.0].shape else {
                    return Err(unsupported(span, "signature"));
                };
                let params: Vec<IrTy> = fields.iter().map(|f| f.ty.clone()).collect();
                let args = (0..type_params.len())
                    .map(|i| IrTy::Param(TypeParamId(i)))
                    .collect();
                let result = IrTy::Adt(
                    all.builtin("Result"),
                    vec![IrTy::Adt(id, args), IrTy::String],
                );
                drop(all);
                return Ok(Header {
                    name: f.name.text.clone(),
                    type_params,
                    obligations,
                    params,
                    result,
                    effects: closed_row(&f.effects, &operations, f.name.span)?,
                    error: None,
                });
            }
            let Some(Ty::Function(inputs, output, _)) = checked.type_at(span) else {
                return Err(unsupported(span, "signature"));
            };
            let params = f
                .params
                .iter()
                .zip(inputs)
                .map(|((n, a), t)| scope.checked_ty(t, a.span().unwrap_or(n.span)))
                .collect::<Result<_>>()?;
            let result = scope.checked_ty(
                output,
                f.result.as_ref().and_then(ast::Type::span).unwrap_or(span),
            )?;
            Ok(Header {
                name: f.name.text.clone(),
                type_params,
                obligations,
                params,
                result,
                effects: closed_row(&f.effects, &operations, f.name.span)?,
                error: None,
            })
        })();
        headers.push(match header {
            Ok(h) => h,
            Err(e) if lazy => Header {
                name: f.name.text.clone(),
                type_params: vec![],
                obligations: vec![],
                params: receivers.remove(&ids[&f.name.span]).into_iter().collect(),
                result: IrTy::Unit,
                effects: Effects::default(),
                error: Some(e),
            },
            Err(e) => return Err(e),
        });
    }
    let prelude_fns: HashMap<String, FnId> = origins
        .iter()
        .enumerate()
        .filter_map(|(i, o)| match o {
            Origin::Free(f) => {
                let (m, n) = f.name.text.rsplit_once("::")?;
                (m == prelude::PATH).then(|| (n.to_owned(), FnId(i)))
            }
            _ => None,
        })
        .collect();
    let mut functions = Vec::with_capacity(origins.len());
    for (i, o) in origins.iter().enumerate() {
        let f = o.function();
        let module = match o {
            Origin::Free(f) => module_ids[&module_name(f)],
            _ => module_ids[&main_module()],
        };
        let name = match o {
            Origin::Method(i, m) => format!("{}.{}", p.impls[*i].target.text, m.name.text),
            _ => f.name.text.clone(),
        };
        let b = Builder {
            checked,
            extensions,
            ids: &ids,
            prelude: &prelude_fns,
            headers: &headers,
            traits: &traits,
            trait_ids: &trait_ids,
            header: &headers[i],
            module,
            allocation: &mut allocation,
            frame: Default::default(),
            scopes: vec![],
            origins: BTreeMap::new(),
            adts: &adts,
            operations: &operations,
            loops: vec![],
            next_loop: 0,
            ensures: false,
        };
        let lifted_before = b.allocation.lifted.len();
        let result = match headers[i].error.clone() {
            Some(e) => Err(e),
            None => b.function(f, name.clone()),
        };
        match result {
            Ok(g) => functions.push(g),
            Err(e) if lazy => {
                // Closures lifted out of the failed body are never reached.
                for slot in &mut allocation.lifted[lifted_before..] {
                    slot.get_or_insert_with(|| hir::Function::stub(named(&f.name), module));
                }
                deferred.insert(FnId(functions.len()), e);
                let mut stub = hir::Function::stub(
                    Named {
                        name,
                        span: f.name.span,
                    },
                    module,
                );
                stub.type_params = headers[i].type_params.clone();
                functions.push(stub);
            }
            Err(e) => return Err(e),
        }
    }
    functions.extend(allocation.lifted.into_iter().map(Option::unwrap));
    Ok((
        Program {
            source_file_count,
            modules,
            functions,
            traits: traits.traits.iter().map(|t| t.item.clone()).collect(),
            adts: adts.into_inner().adts,
            operations: operations.into_inner(),
            groups: vec![],
        },
        traits,
        deferred,
    ))
}

/// Bind type parameters of `pattern` (callee space) against `actual`.
/// A trait object slot accepts a concrete value by coercion, binding nothing.
pub(super) fn unify(pattern: &IrTy, actual: &IrTy, out: &mut [Option<IrTy>]) {
    match (pattern, actual) {
        (IrTy::Param(p), _) if *actual != IrTy::Never => {
            if let Some(slot) = out.get_mut(p.0)
                && slot.is_none()
            {
                *slot = Some(actual.clone());
            }
        }
        (IrTy::Adt(a, xs), IrTy::Adt(b, ys)) if a == b && xs.len() == ys.len() => {
            for (x, y) in xs.iter().zip(ys) {
                unify(x, y, out);
            }
        }
        (IrTy::Dyn(a, xs), IrTy::Dyn(b, ys)) if a == b && xs.len() == ys.len() => {
            for (x, y) in xs.iter().zip(ys) {
                unify(x, y, out);
            }
        }
        (IrTy::Array(x), IrTy::Array(y)) | (IrTy::Slice(x), IrTy::Slice(y)) => unify(x, y, out),
        (IrTy::Function(xs, x, _), IrTy::Function(ys, y, _)) if xs.len() == ys.len() => {
            for (x, y) in xs.iter().zip(ys) {
                unify(x, y, out);
            }
            unify(x, y, out);
        }
        _ => {}
    }
}

/// Replace type parameters by `args`. Out-of-range parameters stay open.
pub(super) fn subst(t: &IrTy, args: &[IrTy]) -> IrTy {
    let all = |ts: &[IrTy]| ts.iter().map(|t| subst(t, args)).collect();
    match t {
        IrTy::Param(p) => args.get(p.0).cloned().unwrap_or(IrTy::Param(*p)),
        IrTy::Adt(id, ts) => IrTy::Adt(*id, all(ts)),
        IrTy::Dyn(id, ts) => IrTy::Dyn(*id, all(ts)),
        IrTy::Array(t) => IrTy::Array(Box::new(subst(t, args))),
        IrTy::Slice(t) => IrTy::Slice(Box::new(subst(t, args))),
        IrTy::Function(ps, r, e) => IrTy::Function(all(ps), Box::new(subst(r, args)), e.clone()),
        other => other.clone(),
    }
}

fn copy_obligations(os: &[hir::Obligation]) -> Vec<hir::Obligation> {
    os.iter()
        .map(|o| hir::Obligation {
            span: o.span,
            trait_id: o.trait_id,
            receiver: o.receiver.clone(),
            arguments: vec![],
        })
        .collect()
}

/// A part of an evaluated `comptime` block. All parts have the span `whole` of
/// the block, where the checker recorded the type of the complete value.
fn folded(e: &ast::Expr, whole: Span, ty: &IrTy) -> Option<Expr> {
    use ast::{ExprKind as A, Literal as L};
    if e.span != whole {
        return None;
    }
    let kind = match (&e.kind, ty) {
        (A::Lit(L::Unit), IrTy::Unit) => H::Literal(Literal::Unit),
        (A::Lit(L::Int(n)), IrTy::Int) => H::Literal(Literal::Int(*n)),
        (A::Lit(L::Bool(b)), IrTy::Bool) => H::Literal(Literal::Bool(*b)),
        (A::Lit(L::String(t)), IrTy::String) => H::Text(t.as_str().to_owned()),
        (A::Array(items), IrTy::Array(item)) => H::Array(
            items
                .iter()
                .map(|x| folded(x, whole, item))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    };
    Some(Expr::new(whole, ty.clone(), kind))
}

/// Wrap `e` in a coercion when it flows into a trait object slot.
fn coerce(e: Expr, expected: &IrTy) -> Expr {
    if matches!(expected, IrTy::Dyn(..)) && e.ty != *expected && e.ty != IrTy::Never {
        Expr::new(e.span, expected.clone(), H::Coerce(Box::new(e)))
    } else {
        e
    }
}

/// Reserve declared IDs first, then lifted bodies in preorder.
#[derive(Default)]
struct Functions {
    next: usize,
    lifted: Vec<Option<hir::Function>>,
    thunks: HashMap<FnId, FnId>,
    /// Synthesized recursive reader for `Json.parse_value` (`std.serde.Value`, ADR 0290).
    json_reader: Option<FnId>,
}

impl Functions {
    fn reserve(&mut self) -> FnId {
        let id = FnId(self.next);
        self.next += 1;
        id
    }
}

/// An expression on its way through [`Builder::expr`].
struct Site<'e> {
    /// The source expression, or what the checker put in its place.
    node: &'e ast::Expr,
    span: Span,
    t: &'e Ty,
    /// `Never` if `t` has no representation.
    ty: IrTy,
    untyped: Option<Unsupported>,
}

impl Site<'_> {
    fn typed(&self) -> Result<IrTy> {
        match &self.untyped {
            Some(error) => Err(error.clone()),
            None => Ok(self.ty.clone()),
        }
    }
}

enum Rewrite<'e> {
    Node(&'e ast::Expr),
    Done(Box<Expr>),
}

struct Builder<'a, 'b> {
    checked: &'a Checked<'a>,
    extensions: Extensions,
    ids: &'a HashMap<Span, FnId>,
    /// Prelude functions by their name inside the prelude (ADR 0288).
    prelude: &'a HashMap<String, FnId>,
    headers: &'a [Header],
    traits: &'a hir::Traits,
    trait_ids: &'a HashMap<String, TraitId>,
    /// The enclosing declaration's header; a lambda shares its type
    /// parameters and bounds but has its own parameters and result.
    header: &'b Header,
    module: ModuleId,
    allocation: &'b mut Functions,
    // Definition spans distinguish shadowed names even after leaving a block.
    frame: closure::Frame<'b>,
    scopes: Vec<hir::Scope>,
    /// The `local` bindings a binding that is not `local` may borrow from,
    /// over all its assignments (ADR 0268).
    origins: BTreeMap<LocalId, Vec<LocalId>>,
    adts: &'b RefCell<Adts<'a>>,
    /// The program's effect operations: Console first, then user declarations.
    operations: &'b RefCell<Vec<Operation>>,
    /// The loops enclosing the expression being lowered, innermost last,
    /// with their labels.
    loops: Vec<(Option<String>, hir::LoopId)>,
    next_loop: usize,
    /// Lowering an `ensures` clause, where `result` is the return value.
    ensures: bool,
}

impl<'a> Builder<'a, '_> {
    fn bind(
        &mut self,
        n: &ast::Name,
        ty: IrTy,
        scope: ScopeId,
        local: bool,
        mutable: bool,
    ) -> LocalId {
        let id = self.frame.locals.bind(hir::Local {
            item: named(n),
            ty,
            scope,
            local,
            affine: false,
            mutable,
        });
        self.frame.bindings.insert(n.span, id);
        id
    }

    fn scope(&self) -> Scope<'_, 'a> {
        Scope {
            traits: self.trait_ids,
            type_params: &self.header.type_params,
            adts: self.adts,
        }
    }

    /// A new block scope inside `parent`.
    fn child_scope(&mut self, parent: ScopeId, span: Span) -> ScopeId {
        let child = ScopeId(self.scopes.len());
        self.scopes.push(hir::Scope {
            parent: Some(parent),
            span,
        });
        child
    }

    /// The fields of the record ADT instance `ty`: names and closed types.
    fn record_fields(&self, ty: &IrTy) -> Option<Vec<(String, IrTy)>> {
        let adts = self.adts.borrow();
        let (fields, args) = adts.record(ty)?;
        Some(
            fields
                .iter()
                .map(|f| (f.item.name.clone(), super::verify::subst(&f.ty, args)))
                .collect(),
        )
    }

    fn variant(&self, ty: &IrTy, text: &str) -> Option<(VariantId, Vec<IrTy>)> {
        self.adts.borrow().variant(ty, text)
    }

    fn ty(&self, t: &Ty, span: Span) -> Result<IrTy> {
        self.scope().checked_ty(t, span)
    }

    fn function(mut self, f: &ast::Function, name: String) -> Result<hir::Function> {
        self.scopes.push(hir::Scope {
            span: f.body.span,
            parent: None,
        });
        let mut params = vec![];
        let mut formals = vec![];
        for (i, ((n, _), ty)) in f.params.iter().zip(&self.header.params).enumerate() {
            let local = f.is_local_param(i);
            params.push(self.bind(n, ty.clone(), ScopeId(0), local, false));
            formals.push(Param {
                item: named(n),
                ty: ty.clone(),
                local,
            });
        }
        let result = self.header.result.clone();
        let requires = self.clauses(&f.requires)?;
        let body = if self.checked.is_invariant_ctor(f) {
            self.invariant_ctor(f, &result)?
        } else {
            self.expr(&f.body, ScopeId(0))?
        };
        let body = if f.generator {
            // The iterator is created by the JS function entry. Its body runs
            // once per traversal, with the regular Core cleanup edges.
            let span = f.body.span;
            // End the eager precondition region before any traversal code.
            let mut steps = vec![];
            if !requires.is_empty() {
                let start = self.js_import(span, "generator.start", vec![], &IrTy::Unit)?;
                steps.push(hir::Statement {
                    span,
                    kind: hir::StatementKind::Eval(Expr::new(span, IrTy::Unit, start)),
                });
            }
            steps.push(hir::Statement {
                span,
                kind: hir::StatementKind::Eval(body),
            });
            let end = self.js_import(span, "generator.end", vec![], &result)?;
            Expr::new(
                span,
                result.clone(),
                H::Block(
                    ScopeId(0),
                    steps,
                    Box::new(Expr::new(span, result.clone(), end)),
                ),
            )
        } else {
            coerce(body, &result)
        };
        self.ensures = true;
        let ensures = self.clauses(&f.ensures)?;
        self.ensures = false;
        Ok(hir::Function {
            signature: Signature {
                module: self.module,
                item: Named {
                    name,
                    span: f.name.span,
                },
                params: formals,
                result,
                effects: self.header.effects.clone(),
            },
            lifted: None,
            captures: vec![],
            params,
            body,
            locals: self.frame.locals,
            scopes: self.scopes,
            type_params: self.header.type_params.clone(),
            row_params: vec![],
            obligations: copy_obligations(&self.header.obligations),
            requires,
            ensures,
        })
    }

    fn invariant_message(f: &ast::Function, span: Span) -> Result<String> {
        use ast::ExprKind as A;
        let shape = || unsupported(span, "invariant constructor");
        let A::If(_, _, Some(err)) = &f.body.kind else {
            return Err(shape());
        };
        let A::Call(_, err_args) = &err.kind else {
            return Err(shape());
        };
        let [
            ast::Expr {
                kind: A::Lit(ast::Literal::String(message)),
                ..
            },
        ] = err_args.as_slice()
        else {
            return Err(shape());
        };
        Ok(message.to_string())
    }

    /// The generated `T@try_from(fields)`: `if invariant { Ok(T { fields }) }
    /// else { Err("T invariant failed") }`. Its synthetic nodes share the
    /// record's span, so they are lowered here rather than through the
    /// checker's tables.
    fn invariant_ctor(&mut self, f: &ast::Function, result: &IrTy) -> Result<Expr> {
        use ast::ExprKind as A;
        let span = f.body.span;
        let shape = || unsupported(span, "invariant constructor");
        let A::If(predicate, ok, _) = &f.body.kind else {
            return Err(shape());
        };
        let A::Call(_, ok_args) = &ok.kind else {
            return Err(shape());
        };
        let [
            ast::Expr {
                kind: A::Validated(_, values),
                ..
            },
        ] = ok_args.as_slice()
        else {
            return Err(shape());
        };
        let message = Self::invariant_message(f, span)?;
        let condition = self.expr(predicate, ScopeId(0))?;
        let IrTy::Adt(_, args) = result else {
            return Err(shape());
        };
        let record_ty = args[0].clone();
        let record = self.record_literal(&record_ty, values, span, ScopeId(0))?;
        let record = self.made(span, record_ty, record);
        let (ok_v, _) = self.variant(result, "Ok").ok_or_else(shape)?;
        let (err_v, _) = self.variant(result, "Err").ok_or_else(shape)?;
        let text = Expr::new(span, IrTy::String, H::Text(message));
        let then_ = self.made(span, result.clone(), H::Variant(ok_v, vec![record]));
        let else_ = self.made(span, result.clone(), H::Variant(err_v, vec![text]));
        let kind = H::If {
            condition: Box::new(condition),
            then_: Box::new(then_),
            else_: Box::new(else_),
        };
        Ok(self.made(span, result.clone(), kind))
    }

    /// The `requires` or `ensures` clauses that run, ghost ones skipped.
    fn clauses(&mut self, clauses: &[ast::Expr]) -> Result<Vec<Expr>> {
        let mut out = vec![];
        for c in clauses {
            if self.checked.ghost_clause(c) {
                continue;
            }
            let e = self.expr(c, ScopeId(0))?;
            if e.ty != IrTy::Bool {
                return Err(unsupported(c.span, "contract"));
            }
            out.push(e);
        }
        Ok(out)
    }

    /// The loop that `break label` or `continue label` leaves.
    fn target(&self, label: &Option<ast::Name>, span: Span) -> Result<hir::LoopId> {
        let found = match label {
            None => self.loops.last(),
            Some(l) => self
                .loops
                .iter()
                .rev()
                .find(|(n, _)| n.as_deref() == Some(l.text.as_str())),
        };
        found
            .map(|(_, id)| *id)
            .ok_or(unsupported(span, "loop control"))
    }

    /// Lower `body` as the body of a new loop labelled `label`.
    fn loop_body(
        &mut self,
        label: Option<&ast::Name>,
        body: &ast::Expr,
        scope: ScopeId,
    ) -> Result<(hir::LoopId, Expr)> {
        let id = hir::LoopId(self.next_loop);
        self.next_loop += 1;
        self.loops.push((label.map(|l| l.text.clone()), id));
        let body = self.expr(body, scope);
        self.loops.pop();
        Ok((id, body?))
    }

    /// Lower call arguments, coercing each into its parameter type.
    fn args(&mut self, args: &[ast::Expr], params: &[IrTy], scope: ScopeId) -> Result<Vec<Expr>> {
        args.iter()
            .zip(params)
            .map(|(a, t)| {
                // The hidden witness for a sealed static is inserted by the checker.
                if self.extensions.javascript
                    && *t == IrTy::String
                    && self.checked.type_at(a.span).is_none()
                    && let ast::ExprKind::Lit(ast::Literal::String(s)) = &a.kind
                {
                    return Ok(Expr::new(a.span, IrTy::String, H::Text(s.to_string())));
                }
                Ok(coerce(self.expr(a, scope)?, t))
            })
            .collect()
    }

    // Core carries both half types in F64. Retain the checked argument
    // span for the JS display shape even after SSA copies disappear.
    fn js_display(&self, source: &ast::Expr, value: Expr) -> Result<Expr> {
        let kind = self.js_import(source.span, "display.typed", vec![value], &IrTy::String)?;
        Ok(self.made(source.span, IrTy::String, kind))
    }

    /// Keep target-specific operations out of the portable intrinsic table.
    /// Their import signatures are closed and verified before JS emission.
    fn js_import(&self, span: Span, name: &str, inputs: Vec<Expr>, ty: &IrTy) -> Result<H> {
        console(self.operations);
        let mut ops = self.operations.borrow_mut();
        let id = EffectOpId(ops.len());
        ops.push(Operation {
            item: Named {
                name: format!("$js.{name}"),
                span,
            },
            signature: Some((inputs.iter().map(|v| v.ty.clone()).collect(), ty.clone())),
        });
        Ok(H::Intrinsic(N::Js(id), inputs))
    }

    fn hook_call(&self, receiver: IrTy, name: &str, args: Vec<Expr>) -> H {
        let mut choices = vec![];
        for m in self
            .checked
            .program
            .impls
            .iter()
            .flat_map(|imp| &imp.methods)
        {
            if self.checked.hook(m).is_some()
                && m.name.text == name
                && let Some(&id) = self.ids.get(&m.name.span)
            {
                let h = &self.headers[id.0];
                let t = h.params.first().unwrap_or(&h.result);
                choices.push((t.clone(), id));
            }
        }
        H::Call {
            target: hir::Dispatch::Hook { receiver, choices },
            args,
            types: vec![],
            effects: Effects::default(),
        }
    }

    /// `receiver.name(args)`: a trait object call, a call through a bound
    /// of a type parameter, an inherent method, or a trait method of a
    /// concrete type (resolved once monomorphized).
    fn method(
        &mut self,
        span: Span,
        receiver: &ast::Expr,
        name: &ast::Name,
        args: &[ast::Expr],
        scope: ScopeId,
    ) -> Result<H> {
        // Match the terminal before lowering its receiver: Iterator itself
        // is lazy and has no Core representation. Never insert a collect.
        // Guard on the checked source type before lowering `source` (which
        // may lift closures) so user-defined iter/map/filter/collect methods
        // fall through to ordinary inherent or trait dispatch.
        if name.text == "collect"
            && args.is_empty()
            && let ast::ExprKind::Method(iter, stage, callbacks) = &receiver.kind
            && let [callback] = callbacks.as_slice()
            && let ast::ExprKind::Method(source, method, empty) = &iter.kind
            && method.text == "iter"
            && empty.is_empty()
            && matches!(stage.text.as_str(), "map" | "filter")
            && matches!(
                self.checked.type_at(source.span),
                Some(Ty::Array(_) | Ty::Slice(_))
            )
            && matches!(self.checked.type_at(receiver.span), Some(Ty::Iterator(_)))
        {
            let input = self.expr(source, scope)?;
            if !matches!(input.ty, IrTy::Array(_) | IrTy::Slice(_)) {
                return Err(unsupported(span, "iterator source"));
            }
            let op = if stage.text == "map" {
                seq::SeqOp::CollectMap
            } else {
                seq::SeqOp::CollectFilter
            };
            return Ok(H::Seq(op, vec![input, self.expr(callback, scope)?]));
        }
        let recv = self.expr(receiver, scope)?;
        self.method_of(span, receiver.span, recv, name, args, scope)
    }

    /// A method of the lowered receiver `recv`. Apart from [`Self::method`],
    /// so that a chain of calls does not keep this frame for every receiver.
    fn method_of(
        &mut self,
        span: Span,
        receiver: Span,
        recv: Expr,
        name: &ast::Name,
        args: &[ast::Expr],
        scope: ScopeId,
    ) -> Result<H> {
        if self.extensions.javascript {
            let source = self.checked.type_at(receiver);
            if name.text == "value"
                && args.is_empty()
                && matches!(source, Some(Ty::Named(q,_)) if q=="std::js::Opaque")
            {
                return Ok(H::Field(Box::new(recv), FieldId(0)));
            }
            if args.is_empty() && matches!(source, Some(Ty::F64 | Ty::Narrow(_))) {
                match name.text.as_str() {
                    "to_f16" => return Ok(H::Intrinsic(N::F64ToF16, vec![recv])),
                    "to_bf16" => return Ok(H::Intrinsic(N::F64ToBF16, vec![recv])),
                    "to_f64" if recv.ty == IrTy::F64 => return Ok(recv.kind),
                    _ => {}
                }
            }
            if let Some(Ty::Numeric(ast::Numeric::Complex(Some(_)))) = source
                && args.is_empty()
            {
                match name.text.as_str() {
                    "real" | "imag" => {
                        return Ok(H::Field(
                            Box::new(recv),
                            FieldId(usize::from(name.text == "imag")),
                        ));
                    }
                    "conj" | "abs" => {
                        let t = self
                            .checked
                            .type_at(span)
                            .ok_or(unsupported(span, "method type"))?;
                        return self.js_import(
                            name.span,
                            &format!("complex_quantity.{}", name.text),
                            vec![recv],
                            &self.ty(t, span)?,
                        );
                    }
                    _ => {}
                }
            }
            // Preserve the checked receiver width before the prelude sees
            // the shared Int carrier. Its int_checked_* helpers use 64 bits.
            let adapter = match source {
                Some(Ty::Fixed(_) | Ty::Int)
                    if matches!(
                        name.text.as_str(),
                        "checked_add"
                            | "checked_sub"
                            | "checked_mul"
                            | "checked_div"
                            | "checked_rem"
                    ) && self.checked.definition(name.span).is_none() =>
                {
                    let width = match source {
                        Some(Ty::Fixed(w)) => w.suffix(),
                        _ => "i64",
                    };
                    Some(format!("fixed.{width}.{}", name.text))
                }
                Some(Ty::Narrow(w @ (ast::Dtype::F16 | ast::Dtype::BF16)))
                    if name.text == "to_string" =>
                {
                    Some(format!("display.{w:?}"))
                }
                Some(Ty::Array(t))
                    if matches!(name.text.as_str(), "fft" | "ifft" | "rfft")
                        && matches!(
                            **t,
                            Ty::Numeric(ast::Numeric::Quantity(_) | ast::Numeric::Complex(Some(_)))
                        ) =>
                {
                    Some(name.text.clone())
                }
                Some(Ty::Array(t)) if name.text == "window" => {
                    Some(if **t == Ty::Narrow(ast::Dtype::F32) {
                        "window32".into()
                    } else {
                        "window".into()
                    })
                }
                Some(Ty::Sized(..))
                    if matches!(
                        name.text.as_str(),
                        "dot"
                            | "sum"
                            | "norm"
                            | "rows"
                            | "cols"
                            | "transpose"
                            | "to_array"
                            | "mul_vec"
                            | "matmul"
                    ) =>
                {
                    Some(format!("sized.{}", name.text))
                }
                _ => None,
            };
            if let Some(op) = adapter {
                let mut values = vec![recv];
                for x in args {
                    values.push(self.expr(x, scope)?);
                }
                let t = self
                    .checked
                    .type_at(span)
                    .ok_or(unsupported(span, "method type"))?;
                return self.js_import(name.span, &op, values, &self.ty(t, span)?);
            }
            if name.text == "coordinates"
                && args.is_empty()
                && let Some(Ty::Array(item)) = source
                && matches!(**item, Ty::Numeric(ast::Numeric::Quantity(_)))
            {
                let t = self
                    .checked
                    .type_at(span)
                    .ok_or(unsupported(span, "method type"))?;
                return self.js_import(name.span, "coordinates", vec![recv], &self.ty(t, span)?);
            }
            if name.text == "value"
                && args.is_empty()
                && self
                    .record_fields(&recv.ty)
                    .is_some_and(|fields| fields.len() == 1 && fields[0].0 == "@inner")
            {
                return Ok(H::Field(Box::new(recv), FieldId(0)));
            }
            if matches!(recv.ty, IrTy::Param(_))
                && matches!(
                    name.text.as_str(),
                    "to_string" | "@to_string" | "to_string#Display"
                )
            {
                return Ok(self.hook_call(recv.ty.clone(), "to_string", vec![recv]));
            }
            if (matches!(
                source,
                Some(
                    Ty::Option(_)
                        | Ty::Result(..)
                        | Ty::EnumSet(_)
                        | Ty::EnumMap(..)
                        | Ty::Soa(_)
                        | Ty::Iterator(_)
                )
            ) && (!matches!(source, Some(Ty::Iterator(_))) || self.js_cursors())
                || self.prelude.is_empty()
                    && name.text == "iter"
                    && matches!(source, Some(Ty::Array(_))))
                && self.checked.definition(name.span).is_none()
            {
                let mut inputs = vec![recv];
                for a in args {
                    inputs.push(self.expr(a, scope)?);
                }
                let t = self
                    .checked
                    .type_at(span)
                    .ok_or(unsupported(span, "method type"))?;
                return self.js_import(
                    name.span,
                    &format!("method.{}", name.text),
                    inputs,
                    &self.ty(t, span)?,
                );
            }
        }
        if matches!(name.text.as_str(), "fft" | "ifft" | "rfft")
            && let Some(Ty::Array(element)) = self.checked.type_at(receiver)
        {
            let mut args = vec![recv];
            let fun = match **element {
                Ty::F64 | Ty::Narrow(ast::Dtype::F32) => {
                    args.push(Expr::new(
                        span,
                        IrTy::Bool,
                        H::Literal(Literal::Bool(name.text == "rfft")),
                    ));
                    if **element == Ty::F64 {
                        "complex_real_fft"
                    } else {
                        "complex_f32_fft"
                    }
                }
                Ty::Numeric(ast::Numeric::Complex(None)) => {
                    if name.text == "fft" {
                        "complex_fft"
                    } else {
                        "complex_ifft"
                    }
                }
                _ => return Err(unsupported(span, "unit-bearing transform")),
            };
            let id = *self
                .prelude
                .get(fun)
                .ok_or(unsupported(span, "transform"))?;
            return self.prelude_call(span, id, args, scope);
        }
        if self.is_complex(&recv.ty) {
            if matches!(name.text.as_str(), "real" | "imag") {
                return Ok(H::Field(
                    Box::new(recv),
                    FieldId(usize::from(name.text == "imag")),
                ));
            }
            if let Some(&id) = self.prelude.get(&format!("complex_{}", name.text)) {
                let mut operands = vec![recv];
                for a in args {
                    operands.push(self.expr(a, scope)?);
                }
                return self.prelude_call(span, id, operands, scope);
            }
        }
        if matches!(recv.ty, IrTy::Tensor(..)) {
            if name.text == "as_slice" {
                let data = Expr::new(
                    span,
                    IrTy::Array(Box::new(IrTy::F64)),
                    H::Intrinsic(N::TensorData, vec![recv]),
                );
                return Ok(H::Seq(seq::SeqOp::View, vec![data]));
            }
            if name.text == "with_data" && args.len() == 1 && matches!(recv.kind, H::Read(_)) {
                return Ok(H::Intrinsic(
                    N::TensorFromArray,
                    vec![self.expr(&args[0], scope)?],
                ));
            }
        }
        if name.text == "to_f64"
            && matches!(
                self.checked.type_at(receiver),
                Some(Ty::Narrow(ast::Dtype::F32))
            )
        {
            return Ok(H::Intrinsic(N::F64ToF32, vec![recv]));
        }
        let scientific = if matches!(recv.ty, IrTy::Tensor(..)) {
            N::from_name(&format!("tensor.{}", name.text))
        } else {
            None
        };
        if let Some(op) = scientific.or_else(|| {
            // A field of that name is called like any other function field.
            let field = matches!(&recv.ty, IrTy::Adt(id, _)
                if matches!(&self.adts.borrow().adts[id.0].shape, Shape::Record(fields)
                    if fields.iter().any(|f| f.item.name == name.text)));
            N::from_name(&format!("ad.{}", name.text))
                .filter(|_| !field && self.checked.definition(name.span).is_none())
        }) {
            let mut operands = vec![recv];
            for a in args {
                operands.push(self.expr(a, scope)?);
            }
            return Ok(H::Intrinsic(op, operands));
        }
        if self.is_quantity(&recv.ty) {
            return self.quantity_method(span, recv, name, args, scope);
        }
        // Arrays, strings and views have built-in methods (ADR 0268).
        if let Some(op) = seq::method(&recv.ty, &name.text, args.len()) {
            let mut operands = vec![recv];
            for a in args {
                operands.push(self.expr(a, scope)?);
            }
            return Ok(H::Seq(op, operands));
        }
        // Primitives and prelude methods of builtin types (ADR 0288).
        if let Some(i) = intrinsic_method(&recv.ty, &name.text, args.len()) {
            let mut operands = vec![recv];
            for a in args {
                operands.push(self.expr(a, scope)?);
            }
            return Ok(H::Intrinsic(i, operands));
        }
        let recv = match self.prelude_method(span, recv, &name.text, args, scope)? {
            Ok(h) => return Ok(h),
            Err(recv) => recv,
        };
        // A checker rewrite names the trait: `m#Trait`.
        let (method, named_trait) = match name.text.split_once('#') {
            Some((m, t)) => (
                m,
                Some(
                    *self
                        .trait_ids
                        .get(t)
                        .ok_or(unsupported(name.span, "method"))?,
                ),
            ),
            None => (name.text.as_str(), None),
        };
        let slot_in = |t: TraitId| {
            if named_trait.is_some_and(|n| n != t) {
                return None;
            }
            self.traits.traits[t.0]
                .methods
                .iter()
                .position(|m| m.signature.item.name == method)
        };
        let trait_call = |this: &mut Self, t: TraitId, slot: usize, recv: Expr| {
            let sig = &this.traits.traits[t.0].methods[slot].signature;
            let params: Vec<IrTy> = sig.params[1..].iter().map(|p| p.ty.clone()).collect();
            if args.len() != params.len() {
                return Err(unsupported(span, "method arity"));
            }
            let mut all = vec![recv];
            all.extend(this.args(args, &params, scope)?);
            Ok(all)
        };
        let target = match &recv.ty {
            IrTy::Dyn(t, _) => {
                let t = *t;
                let slot = slot_in(t).ok_or(unsupported(name.span, "method"))?;
                let all = trait_call(self, t, slot, recv)?;
                return Ok(H::Call {
                    target: hir::Dispatch::Dyn {
                        trait_id: t,
                        method: slot,
                    },
                    types: vec![],
                    args: all,
                    effects: self.traits.traits[t.0].methods[slot]
                        .signature
                        .effects
                        .clone(),
                });
            }
            IrTy::Param(_) => {
                let found: Vec<_> = self
                    .header
                    .obligations
                    .iter()
                    .filter(|o| o.receiver == recv.ty)
                    .filter_map(|o| slot_in(o.trait_id).map(|s| (o.trait_id, s)))
                    .collect();
                match found.as_slice() {
                    [one] => *one,
                    [] => return Err(unsupported(name.span, "method")),
                    _ => return Err(unsupported(name.span, "ambiguous method")),
                }
            }
            concrete => {
                let inherent = self.traits.inherent.iter().find(|f| {
                    let callee = &self.headers[f.0];
                    callee.params.first() == Some(concrete)
                        && callee.name == method
                        && named_trait.is_none()
                });
                if let Some(f) = inherent.copied() {
                    let callee = &self.headers[f.0];
                    if let Some(error) = &callee.error {
                        return Err(error.clone());
                    }
                    let params = callee.params[1..].to_vec();
                    if args.len() != params.len() {
                        return Err(unsupported(span, "method arity"));
                    }
                    let mut all = vec![recv];
                    all.extend(self.args(args, &params, scope)?);
                    return Ok(H::Call {
                        target: hir::Dispatch::Direct(f),
                        types: vec![],
                        args: all,
                        effects: self.headers[f.0].effects.clone(),
                    });
                }
                // Lazy lowering skips generic inherent impls. If the checker
                // selected one, a same-named blanket impl must not take over.
                if named_trait.is_none()
                    && let Some(decl) = self.checked.definition(name.span)
                    && let Some(imp) = self.checked.program.impls.iter().find(|imp| {
                        imp.interface.is_none()
                            && !imp.generics.is_empty()
                            && imp.methods.iter().any(|m| m.name.span == decl)
                    })
                {
                    return Err(unsupported(imp.target.span, "generic inherent impl"));
                }
                let mut found: Vec<(TraitId, usize)> = self
                    .traits
                    .impls
                    .iter()
                    .filter(|i| i.target == *concrete || matches!(i.target, IrTy::Param(_)))
                    .filter_map(|i| slot_in(i.trait_id).map(|s| (i.trait_id, s)))
                    .collect();
                found.dedup();
                match found.as_slice() {
                    [one] => *one,
                    [] if self.extensions.javascript
                        && self.checked.definition(name.span).is_none()
                        && matches!(
                            name.text.as_str(),
                            "trim"
                                | "repeat"
                                | "is_empty"
                                | "to_f64"
                                | "to_int"
                                | "chars"
                                | "concat"
                                | "join"
                                | "find"
                                | "get"
                                | "max"
                                | "replace"
                                | "starts_with"
                                | "strip_prefix"
                                | "substring"
                                | "to_upper"
                                | "is_finite"
                        ) =>
                    {
                        let mut inputs = vec![recv];
                        for arg in args {
                            inputs.push(self.expr(arg, scope)?);
                        }
                        let t = self
                            .checked
                            .type_at(span)
                            .ok_or(unsupported(span, "method type"))?;
                        return self.js_import(
                            name.span,
                            &format!("method.{}", name.text),
                            inputs,
                            &self.ty(t, span)?,
                        );
                    }
                    [] => return Err(unsupported(name.span, "builtin method")),
                    _ => return Err(unsupported(name.span, "ambiguous method")),
                }
            }
        };
        let (trait_id, slot) = target;
        let receiver_ty = recv.ty.clone();
        let all = trait_call(self, trait_id, slot, recv)?;
        Ok(H::Call {
            target: hir::Dispatch::Static {
                obligation: hir::Obligation {
                    span,
                    trait_id,
                    receiver: receiver_ty,
                    arguments: vec![],
                },
                method: slot,
            },
            types: vec![],
            args: all,
            effects: self.traits.traits[trait_id.0].methods[slot]
                .signature
                .effects
                .clone(),
        })
    }

    pub(super) fn statement(
        &mut self,
        s: &ast::Statement,
        scope: ScopeId,
    ) -> Result<hir::Statement> {
        use ast::Statement::*;
        use hir::StatementKind as S;
        let (span, kind) = match s {
            Let {
                mutable,
                local,
                name,
                value,
                ..
            } => {
                let mut init = self.expr(value, scope)?;
                if let Some(t) = self.checked.type_at(name.span) {
                    init = coerce(init, &self.ty(t, name.span)?);
                }
                let id = self.bind(name, init.ty.clone(), scope, *local, *mutable);
                self.origins.insert(id, init.origins.clone());
                let pat = hir::Pattern {
                    span: name.span,
                    ty: init.ty.clone(),
                    kind: hir::PatternKind::Bind(id),
                };
                (
                    Span {
                        end: value.span.end,
                        ..name.span
                    },
                    S::Let(pat, init),
                )
            }
            Discard(ast::Expr {
                kind: ast::ExprKind::Unary(op, body),
                span,
            }) if op == "defer" || op == "errdefer" => {
                let body = self.expr(body, scope)?;
                let kind = if op == "defer" {
                    S::Defer(body)
                } else {
                    S::ErrDefer(body)
                };
                (*span, kind)
            }
            Discard(e) => (e.span, S::Eval(self.expr(e, scope)?)),
            Assign(name, places, op, value) => {
                let span = Span {
                    end: value.span.end,
                    ..name.span
                };
                (span, self.assign(name, places, op, value, scope)?)
            }
            Bind(p, _, value) => {
                // An irrefutable destructuring `let`; a refutable one is a
                // `match` (let-else) after parsing.
                let init = self.expr(value, scope)?;
                let pat = self.pattern(p, &init.ty, scope)?;
                if !irrefutable(&pat) {
                    return Err(unsupported(p.span, "refutable let"));
                }
                (
                    Span {
                        end: value.span.end,
                        ..p.span
                    },
                    S::Let(pat, init),
                )
            }
            // Aggregate equality and ordering lower to value.eq / value.cmp.
            // Keep the original operands in scope across the failure edge,
            // before the comparison is rewritten to Bool or Int operations.
            Assert(e)
                if self.extensions.tests
                    && let ast::ExprKind::Binary(op, lhs, _) = &e.kind
                    && crate::value::is_comparison(op)
                    && (!self.extensions.native_scalar_asserts
                        || !matches!(
                            self.checked.type_at(lhs.span),
                            Some(Ty::Int | Ty::Unit | Ty::Bool | Ty::F64)
                        ))
                    && self.checked.rewrite(e).is_none() =>
            {
                (e.span, S::Eval(self.assertion(e, scope)?))
            }
            Assert(e) if self.extensions.tests && !self.checked.ghost_clause(e) => {
                let condition = self.expr(e, scope)?;
                if condition.ty != IrTy::Bool {
                    return Err(unsupported(e.span, "assert"));
                }
                (e.span, S::Assert(condition))
            }
            Assert(e) if !self.prelude.is_empty() => (e.span, S::Eval(self.assertion(e, scope)?)),
            Assert(e) => return Err(unsupported(e.span, "assert")),
        };
        Ok(hir::Statement { span, kind })
    }

    // Same character limit as prelude.preview. Bind the rendered text once
    // on the cold edge and slice at a Unicode scalar boundary.
    fn assertion_preview(&mut self, span: Span, parent: ScopeId, value: Expr) -> Result<Expr> {
        use seq::SeqOp as Q;
        let scope = self.child_scope(parent, span);
        let id = self.frame.locals.bind(hir::Local {
            item: synthetic("$preview"),
            ty: IrTy::String,
            scope,
            local: false,
            affine: false,
            mutable: false,
        });
        let string = |kind| Expr::new(span, IrTy::String, kind);
        let int = |n| Expr::new(span, IrTy::Int, H::Literal(Literal::Int(n)));
        let read = || string(H::Read(id));
        let cap = || int(crate::value::ASSERTION_PREVIEW as i64);
        let bind = hir::Statement {
            span,
            kind: hir::StatementKind::Let(
                hir::Pattern {
                    span,
                    ty: IrTy::String,
                    kind: hir::PatternKind::Bind(id),
                },
                string(
                    if self.extensions.javascript
                        && super::intrinsic::opaque(&self.adts.borrow().adts, &value.ty)
                    {
                        self.js_import(span, "display", vec![value], &IrTy::String)?
                    } else {
                        H::Intrinsic(N::ValueText, vec![value])
                    },
                ),
            ),
        };
        let len = Expr::new(span, IrTy::Int, H::Seq(Q::Length, vec![read()]));
        let cut = Expr::new(
            span,
            IrTy::Bool,
            H::Binary(
                hir::BinaryOp::Compare(core::Compare::Gt),
                Box::new(len),
                Box::new(cap()),
            ),
        );
        let head = Expr::new(
            span,
            IrTy::StrView,
            H::Seq(Q::View, vec![read(), int(0), cap()]),
        );
        let head = string(H::Seq(Q::Own, vec![head]));
        let short = string(H::Seq(Q::Concat, vec![head, string(H::Text("...".into()))]));
        let preview = string(H::If {
            condition: Box::new(cut),
            then_: Box::new(short),
            else_: Box::new(read()),
        });
        Ok(string(H::Block(scope, vec![bind], Box::new(preview))))
    }

    /// Bind the operands once, in source order, before reading their fields
    /// or using them again in a failed assertion.
    fn bind_operands(
        &mut self,
        scope: ScopeId,
        left: Expr,
        right: Expr,
    ) -> (Vec<hir::Statement>, Vec<(LocalId, IrTy)>) {
        let mut lets = vec![];
        let mut reads = vec![];
        for (name, x) in [("$left", left), ("$right", right)] {
            let id = self.frame.locals.bind(hir::Local {
                item: synthetic(name),
                ty: x.ty.clone(),
                scope,
                local: false,
                affine: false,
                mutable: false,
            });
            self.origins.insert(id, x.origins.clone());
            reads.push((id, x.ty.clone()));
            lets.push(hir::Statement {
                span: x.span,
                kind: hir::StatementKind::Let(
                    hir::Pattern {
                        span: x.span,
                        ty: x.ty.clone(),
                        kind: hir::PatternKind::Bind(id),
                    },
                    x,
                ),
            });
        }
        (lets, reads)
    }

    /// `assert test`: Unit, or a trap `SHK-R003` with the evaluator's text;
    /// a comparison shows both operands, each evaluated once.
    fn assertion(&mut self, test: &ast::Expr, scope: ScopeId) -> Result<Expr> {
        use ast::ExprKind as A;
        let span = test.span;
        let unit = Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit));
        let text = |s: &str| Expr::new(span, IrTy::String, H::Text(s.into()));
        if self.checked.globals.ghost_clause(test) {
            return Ok(unit);
        }
        if let A::Binary(op, l, r) = &test.kind
            && crate::value::is_comparison(op)
            && self.checked.rewrite(test).is_none()
        {
            let outer = self.child_scope(scope, span);
            let left = self.expr(l, scope)?;
            let right = self.expr(r, scope)?;
            let (lets, reads) = self.bind_operands(outer, left, right);
            let read =
                |this: &Self, k: usize| this.made(span, reads[k].1.clone(), H::Read(reads[k].0));
            let condition = self.binary(op, read(self, 0), read(self, 1), span)?;
            let condition = self.made(span, IrTy::Bool, condition);
            let message = if let Some(&message) = self.prelude.get("assertion_message") {
                let operands = vec![text(op), read(self, 0), read(self, 1)];
                let message = self.prelude_typed(span, message, operands, &IrTy::String, outer)?;
                self.made(span, IrTy::String, message)
            } else {
                // Standalone native HIR need not link the collection prelude.
                let prefix = text(&format!(
                    "SHK-R003 assertion failed: left {op} right; left: "
                ));
                let left = self.assertion_preview(span, outer, read(self, 0))?;
                let right = self.assertion_preview(span, outer, read(self, 1))?;
                [left, text(", right: "), right]
                    .into_iter()
                    .fold(prefix, |a, b| {
                        Expr::new(span, IrTy::String, H::Seq(seq::SeqOp::Concat, vec![a, b]))
                    })
            };
            let fail = Expr::new(span, IrTy::Never, H::Trap(Box::new(message)));
            let check = H::If {
                condition: Box::new(condition),
                then_: Box::new(unit),
                else_: Box::new(fail),
            };
            let check = Expr::new(span, IrTy::Unit, check);
            return Ok(Expr::new(
                span,
                IrTy::Unit,
                H::Block(outer, lets, Box::new(check)),
            ));
        }
        let condition = self.expr(test, scope)?;
        let fail = Expr::new(
            span,
            IrTy::Never,
            H::Trap(Box::new(text("SHK-R003 assertion failed"))),
        );
        Ok(Expr::new(
            span,
            IrTy::Unit,
            H::If {
                condition: Box::new(condition),
                then_: Box::new(unit),
                else_: Box::new(fail),
            },
        ))
    }

    fn operation_id(&self, site: Span) -> Option<EffectOpId> {
        let decl = self.checked.definition(site)?;
        self.operations
            .borrow()
            .iter()
            .position(|o| o.signature.is_some() && o.item.span == decl)
            .map(EffectOpId)
    }

    fn call_types(
        &mut self,
        id: FnId,
        n: &ast::Callee,
        args: &[ast::Expr],
        ty: &IrTy,
        span: Span,
    ) -> Result<Vec<IrTy>> {
        let callee = &self.headers[id.0];
        if let Some(e) = &callee.error {
            return Err(e.clone());
        }
        if args.len() != callee.params.len() {
            return Err(unsupported(span, "call arity"));
        }
        let arity = callee.type_params.len();
        let types = if !n.type_args.is_empty() {
            if n.type_args.len() != arity {
                return Err(unsupported(span, "type arguments"));
            }
            let scope = self.scope();
            n.type_args
                .iter()
                .map(|a| scope.ast_ty(Some(a), span))
                .collect::<Result<Vec<_>>>()?
        } else if arity == 0 {
            vec![]
        } else {
            // Infer from the checked result type, then the arguments:
            // `let s: dyn Score = id(true)` instantiates T = dyn Score
            // and coerces the argument.
            let mut found = vec![None; arity];
            unify(&callee.result, ty, &mut found);
            for (p, a) in callee.params.iter().zip(args) {
                if let Some(t) = self.checked.type_at(a.span) {
                    unify(p, &self.ty(t, a.span)?, &mut found);
                }
            }
            found
                .into_iter()
                .collect::<Option<Vec<_>>>()
                .ok_or(unsupported(span, "uninferred type argument"))?
        };
        Ok(types)
    }

    fn direct_call(
        &mut self,
        id: FnId,
        n: &ast::Callee,
        args: &[ast::Expr],
        ty: &IrTy,
        span: Span,
        scope: ScopeId,
    ) -> Result<H> {
        let types = self.call_types(id, n, args, ty, span)?;
        let callee = &self.headers[id.0];
        let params: Vec<IrTy> = callee.params.iter().map(|p| subst(p, &types)).collect();
        let effects = callee.effects.clone();
        Ok(H::Call {
            target: hir::Dispatch::Direct(id),
            args: self.args(args, &params, scope)?,
            types,
            effects,
        })
    }

    // Core jobs store the callee and the already evaluated arguments. A
    // nested group must not start a child while evaluating its siblings.
    pub(super) fn js_job(&mut self, task: &ast::Expr, scope: ScopeId) -> Result<Expr> {
        use ast::ExprKind as A;
        let span = task.span;
        let ty = self.ty(&Ty::Resource("$Job"), span)?;
        let mut values = vec![];
        let op = match &task.kind {
            A::Method(base, n, args) if crate::handler_shape(base, n) => {
                let id = self
                    .operation_id(base.span)
                    .ok_or(unsupported(span, "task handler"))?;
                values.push(Expr::new(
                    span,
                    IrTy::Int,
                    H::Literal(Literal::Int(id.0 as i64)),
                ));
                values.push(self.js_job(&args[0], scope)?);
                values.push(self.expr(&args[1], scope)?);
                "effect".to_owned()
            }
            A::Call(n, args) => {
                let name = n.text.as_str();
                // The checker installs synthetic signatures for the sync
                // API. Those declarations have no executable body.
                if let Some(def) = self.checked.definition(n.span)
                    && crate::sync_api::operation(name).is_none()
                {
                    let (kind, f) = if let Some(&id) = self.ids.get(&def) {
                        let types = self.call_types(id, n, args, &IrTy::Never, span)?;
                        let h = &self.headers[id.0];
                        let f = IrTy::Function(
                            h.params.iter().map(|t| subst(t, &types)).collect(),
                            Box::new(subst(&h.result, &types)),
                            h.effects.clone(),
                        );
                        (self.lift_job(def, id, f.clone(), types)?, f)
                    } else {
                        let (id, f) = self.frame.resolve(def)?;
                        (H::Read(id), f)
                    };
                    let IrTy::Function(ps, _, _) = &f else {
                        return Err(unsupported(span, "task callee"));
                    };
                    values.push(Expr::new(n.span, f.clone(), kind));
                    values.extend(self.args(args, ps, scope)?);
                    "call".into()
                } else {
                    let args = match (name, args.as_slice()) {
                        (
                            "Task.join",
                            [
                                ast::Expr {
                                    kind: A::Array(xs), ..
                                },
                            ],
                        ) => xs.as_slice(),
                        _ => args,
                    };
                    for (i, arg) in args.iter().enumerate() {
                        let nested = match name {
                            "Task.join" | "Task.select" | "Task.zip" => true,
                            "Task.timeout" | "Semaphore.with" => i == 1,
                            "Mutex.with" => {
                                i == 1
                                    && !matches!(
                                        self.checked.type_at(args[0].span),
                                        Some(Ty::Shared(..))
                                    )
                            }
                            "Console.capture" | "Console.handle" => i == 0,
                            _ => i == 0 && crate::host_operations(name).is_some(),
                        };
                        values.push(
                            if name == "Task.all"
                                && i == 2
                                && let A::Closure(c) = &arg.kind
                                && !c.effects.async_callback
                            {
                                let IrTy::Array(item) = &values[0].ty else {
                                    return Err(unsupported(span, "Task.all input"));
                                };
                                let worker = IrTy::Function(
                                    vec![(**item).clone()],
                                    Box::new(ty.clone()),
                                    self.header.effects.clone(),
                                );
                                let kind = self.lift_worker(arg.span, c, worker.clone())?;
                                Expr::new(arg.span, worker, kind)
                            } else if nested {
                                self.js_job(arg, scope)?
                            } else {
                                self.expr(arg, scope)?
                            },
                        );
                    }
                    if name == "Task.all"
                        && matches!(&args[2].kind, A::Closure(c) if !c.effects.async_callback)
                    {
                        "Task.workers".into()
                    } else {
                        crate::sync_api::operation(name).unwrap_or_else(|| name.to_owned())
                    }
                }
            }
            _ => return Err(unsupported(span, "task expression")),
        };
        // Database codecs and policy diagnostics are keyed by the callee.
        let site = match &task.kind {
            A::Call(n, _) => n.span,
            _ => span,
        };
        let kind = self.js_import(site, &format!("job.{op}"), values, &ty)?;
        Ok(Expr::new(span, ty, kind))
    }

    fn expr(&mut self, e: &ast::Expr, scope: ScopeId) -> Result<Expr> {
        use ast::ExprKind as A;
        let span = e.span;
        let t = self
            .checked
            .type_at(span)
            .ok_or(unsupported(span, "missing checked type"))?;
        // Children report their own unsupported types first; a failure here
        // is raised only after them, as before (ADR 0260).
        let (ty, untyped) = if *t == Ty::Never {
            (IrTy::Never, None)
        } else {
            match self.ty(t, span) {
                Ok(ty) => (ty, None),
                Err(error) => (IrTy::Never, Some(error)),
            }
        };
        let mut site = Site {
            node: e,
            span,
            t,
            ty,
            untyped,
        };
        if self.checked.rewrite(e).is_some() {
            match self.rewritten(&site, scope)? {
                Rewrite::Node(node) => site.node = node,
                Rewrite::Done(x) => return Ok(*x),
            }
        }
        // An unoptimized build gives every temporary of a function its own
        // stack slot, and nested expressions recurse through here. So one
        // function for all forms would need about 190 KB for each level.
        let lowered = match &site.node.kind {
            A::Lit(_) | A::Array(_) | A::Index(..) | A::Var(_) => self.value_expr(&site, scope),
            A::Binary(..) => self.binary_expr(&site, scope),
            A::Unary(..) => self.unary_expr(&site, scope),
            A::Block(..) if crate::debug_block(&site.node.kind).is_some() => {
                self.debug_expr(&site, scope)
            }
            A::Block(..) | A::If(..) | A::Return(_) | A::Closure(_) | A::Apply(..) => {
                self.block_expr(&site, scope)
            }
            A::Call(..) => self.any_call(&site, scope),
            A::Method(..) => self.call_expr(&site, scope),
            A::Construct(..) | A::Update(..) | A::Struct(..) | A::Field(..) => {
                self.record_expr(&site, scope)
            }
            _ => self.control_expr(&site, scope),
        }?;
        lowered.ok_or(unsupported(span, "expression"))
    }

    /// The first function with a matching guard lowers the call.
    fn any_call(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        if let Some(x) = self.constructor_expr(site, scope)? {
            return Ok(Some(x));
        }
        if let Some(x) = self.builtin_call(site, scope)? {
            return Ok(Some(x));
        }
        self.call_expr(site, scope)
    }

    /// What the checker put in place of an expression.
    fn rewritten<'e>(&mut self, site: &Site<'e>, scope: ScopeId) -> Result<Rewrite<'e>>
    where
        'a: 'e,
    {
        use ast::ExprKind as A;
        let Site {
            node: e,
            span,
            t,
            ref ty,
            ..
        } = *site;
        let constructor = |r: &ast::Expr| match &r.kind {
            A::Var(n) => self.checked.constructor_tag(n.span).is_some(),
            A::Call(c, _) => self.checked.constructor_tag(c.span).is_some(),
            _ => false,
        };
        let node = match self.checked.rewrite(e) {
            Some(r)
                if self.extensions.javascript
                    && matches!(&r.kind, A::Call(n, _) if n.text == "@static")
                    && let A::Call(n, args) = &e.kind
                    && n.text.ends_with("@parse")
                    && let [text] = args.as_slice()
                    && let Ty::Result(inner, _) = t
                    && matches!(
                        inner.as_ref(),
                        Ty::String
                            | Ty::Int
                            | Ty::F64
                            | Ty::Bool
                            | Ty::Char
                            | Ty::Narrow(_)
                            | Ty::Fixed(_)
                    ) =>
            {
                let input = self.expr(text, scope)?;
                let kind = self.js_import(span, &format!("parse.{inner}"), vec![input], ty)?;
                return Ok(Rewrite::Done(Box::new(self.made(
                    span,
                    site.typed()?,
                    kind,
                ))));
            }
            Some(_)
                if self.extensions.javascript
                    && matches!(&e.kind,A::Call(n,_) if n.text=="Int@from" || n.text.ends_with("@default")) =>
            {
                e
            }
            Some(r)
                if matches!(&r.kind,A::Method(_,n,_) if n.text=="@into_iter")
                    && matches!(t,Ty::Named(name,_) if name=="std::bytes::Bytes") =>
            {
                e
            }
            Some(_)
                if match &e.kind {
                    A::Index(base, _) | A::Binary(_, base, _) | A::For(_, base, _, _) => {
                        matches!(self.checked.type_at(base.span),Some(Ty::Named(name,_)) if name=="std::bytes::Bytes")
                    }
                    _ => false,
                } =>
            {
                e
            }
            Some(r) if matches!(r.kind, A::Lit(_)) || constructor(r) => r,
            // `x.m()` through a bound becomes `x.m#Trait()` (ADR 0251).
            Some(r) if matches!(&r.kind, A::Method(_, n, _) if n.text.contains('#')) => r,
            Some(r)
                if let A::Method(base, n, _) = &r.kind
                    && n.text == "@to_string"
                    && matches!(self.checked.type_at(base.span),Some(Ty::Named(name,_)) if name=="std::bytes::Bytes") =>
            {
                let x = self.expr(base, scope)?;
                let f = self
                    .bytes_method(&x.ty, "render")
                    .ok_or(unsupported(span, "Bytes display"))?;
                return Ok(Rewrite::Done(Box::new(self.made(
                    span,
                    IrTy::String,
                    H::Call {
                        target: hir::Dispatch::Direct(f),
                        types: vec![],
                        args: vec![x],
                        effects: Effects::default(),
                    },
                ))));
            }
            // Structural collection display uses the same ordered printer as
            // println. Lower the original receiver to preserve its rewrites.
            Some(r)
                if matches!(&r.kind, A::Method(_, n, _) if n.text == "@to_string")
                    && let A::Method(base, _, _) = &e.kind
                    && matches!(
                        self.checked.type_at(base.span),
                        Some(Ty::Map(..) | Ty::Set(_))
                    )
                    && !self.prelude.is_empty() =>
            {
                let x = self.expr(base, scope)?;
                return Ok(Rewrite::Done(Box::new(self.made(
                    span,
                    site.typed()?,
                    H::Intrinsic(N::ValueText, vec![x]),
                ))));
            }
            // The checker inserts Display only for arguments that need it.
            // Debug-only fields must keep the original value and its shape.
            Some(r)
                if self.extensions.javascript
                    && let A::Method(base, name, _) = &r.kind
                    && name.text == "@to_string" =>
            {
                let value = self.expr(base, scope)?;
                let call = if self.is_complex(&value.ty) {
                    H::Intrinsic(N::ValueText, vec![value])
                } else {
                    self.hook_call(value.ty.clone(), "to_string", vec![value])
                };
                return Ok(Rewrite::Done(Box::new(self.made(span, IrTy::String, call))));
            }
            Some(r)
                if self.extensions.javascript
                    && matches!(&r.kind,A::Call(n,_) if self.checked.definition(n.span).is_some()) =>
            {
                r
            }
            Some(r)
                if self.extensions.javascript
                    && let A::Method(base, n, _) = &r.kind
                    && n.text == "@hash" =>
            {
                let value = self.expr(base, scope)?;
                let kind = self.js_import(n.span, "hash", vec![value], ty)?;
                return Ok(Rewrite::Done(Box::new(self.made(span, ty.clone(), kind))));
            }
            Some(r)
                if self.extensions.javascript
                    && matches!(&r.kind, A::Method(_,n,_) if matches!(n.text.as_str(), "@eq" | "@ne")) =>
            {
                e
            }
            // The checker rewrites ?? to a match. The synthetic binding has
            // no source type or definition. Read the checked payload type
            // from the pattern, keeping the original operands and their spans.
            Some(r)
                if self.extensions.javascript
                    && let A::Binary(op, left, right) = &e.kind
                    && op == "??"
                    && let A::Match(_, arms) = &r.kind
                    && let [some, none] = arms.as_slice() =>
            {
                let left = self.expr(left, scope)?;
                let mut lowered = Vec::with_capacity(2);
                for arm in [some, none] {
                    let child = self.child_scope(scope, span);
                    let pattern = self.pattern(&arm.pattern, &left.ty, child)?;
                    let body = if let hir::PatternKind::Variant(id, fields) = &pattern.kind
                        && let [field] = fields.as_slice()
                        && let hir::PatternKind::Bind(local) = field.kind
                    {
                        let read = self.made(span, field.ty.clone(), H::Read(local));
                        if matches!(arm.body.kind, A::Call(..)) {
                            self.made(span, ty.clone(), H::Variant(*id, vec![read]))
                        } else {
                            read
                        }
                    } else {
                        coerce(self.expr(right, child)?, ty)
                    };
                    lowered.push(hir::Arm {
                        span,
                        scope: child,
                        pattern,
                        guard: None,
                        body,
                    });
                }
                return Ok(Rewrite::Done(Box::new(self.made(
                    span,
                    site.typed()?,
                    H::Match(Box::new(left), lowered),
                ))));
            }
            Some(_) => return Err(unsupported(span, "rewrite")),
            None => e,
        };
        Ok(Rewrite::Node(node))
    }

    /// Literals, arrays, elements and variables.
    fn value_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::{ExprKind as A, Literal as L};
        let Site {
            node, span, ref ty, ..
        } = *site;
        let kind = match &node.kind {
            A::Lit(L::Fixed(n)) if self.extensions.javascript => H::Literal(Literal::Int(
                n.to_int().ok_or(unsupported(span, "fixed integer"))?,
            )),
            A::Lit(L::Unit) => H::Literal(Literal::Unit),
            A::Lit(L::Int(i)) => H::Literal(Literal::Int(*i)),
            A::Lit(L::Bool(b)) => H::Literal(Literal::Bool(*b)),
            A::Lit(L::Narrow(ast::Dtype::F32, x)) => H::Intrinsic(
                N::F64ToF32,
                vec![self.made(span, IrTy::F64, H::Literal(Literal::F64(x.to_bits())))],
            ),
            A::Lit(L::Narrow(ast::Dtype::F16 | ast::Dtype::BF16, x))
                if self.extensions.javascript =>
            {
                H::Literal(Literal::F64(x.to_bits()))
            }
            A::Lit(L::Float(x)) => H::Literal(Literal::F64(x.to_bits())),
            A::Lit(L::Char(c)) => H::Literal(Literal::Char(*c)),
            A::Lit(L::String(t)) => H::Text(t.as_str().to_owned()),
            A::Array(items) => {
                let element = match ty {
                    IrTy::Array(e) => (**e).clone(),
                    _ => IrTy::Never,
                };
                H::Array(
                    items
                        .iter()
                        .map(|x| match folded(x, span, &element) {
                            Some(x) => Ok(x),
                            None => Ok(coerce(self.expr(x, scope)?, &element)),
                        })
                        .collect::<Result<_>>()?,
                )
            }
            A::Index(x, i)
                if self.extensions.javascript
                    && matches!(
                        self.checked.type_at(x.span),
                        Some(Ty::EnumMap(..) | Ty::Soa(_))
                    ) =>
            {
                let values = vec![self.expr(x, scope)?, self.expr(i, scope)?];
                self.js_import(span, "index", values, ty)?
            }
            A::Index(x, i) => {
                let x = self.expr(x, scope)?;
                let i = self.expr(i, scope)?;
                if let Some(f) = self.bytes_method(&x.ty, "at") {
                    return Ok(Some(self.made(
                        span,
                        IrTy::Int,
                        H::Call {
                            target: hir::Dispatch::Direct(f),
                            types: vec![],
                            args: vec![x, i],
                            effects: Effects::default(),
                        },
                    )));
                }
                if !matches!(x.ty, IrTy::Array(_) | IrTy::Slice(_)) || i.ty != IrTy::Int {
                    return Err(unsupported(span, "index"));
                }
                H::Seq(seq::SeqOp::Index, vec![x, i])
            }
            A::Var(n)
                if self.extensions.javascript && self.checked.is_variant_ctor_value(n.span) =>
            {
                let tag = self
                    .checked
                    .constructor_tag(n.span)
                    .ok_or(unsupported(span, "constructor value"))?;
                self.js_import(span, &format!("constructor.{tag}"), vec![], ty)?
            }
            A::Var(n) => match self.checked.definition(n.span) {
                Some(d) if self.extensions.javascript && n.text == "self" => {
                    H::Read(self.frame.resolve(d)?.0)
                }
                Some(d) if self.ids.contains_key(&d) => {
                    self.lift(span, closure::Source::Item(self.ids[&d]))?
                }
                Some(_) if let Some(op) = self.operation_id(n.span) => {
                    self.lift(span, closure::Source::Operation(op))?
                }
                None if self.ensures && n.text == "result" => H::ResultValue,
                _ if self.checked.constructor_tag(n.span).is_some()
                    && !self.checked.is_variant_ctor_value(n.span) =>
                {
                    let (variant, payload) = self
                        .variant(ty, &n.text)
                        .ok_or(unsupported(span, "variant"))?;
                    if !payload.is_empty() {
                        return Err(unsupported(span, "constructor value"));
                    }
                    H::Variant(variant, vec![])
                }
                Some(d) => H::Read(self.frame.resolve(d)?.0),
                None if let Some(L::Float(x) | L::Narrow(ast::Dtype::F32, x)) =
                    ast::float_limit(&n.text) =>
                {
                    let value = H::Literal(Literal::F64(x.to_bits()));
                    if *ty == IrTy::F32 {
                        H::Intrinsic(N::F64ToF32, vec![self.made(span, IrTy::F64, value)])
                    } else {
                        value
                    }
                }
                None if n.text == "F64.PI" => {
                    H::Literal(Literal::F64(std::f64::consts::PI.to_bits()))
                }
                None if n.text == "Int.MAX" => H::Literal(Literal::Int(i64::MAX)),
                None if n.text == "Int.MIN" => H::Literal(Literal::Int(i64::MIN)),
                _ => return Err(unsupported(span, "variable")),
            },
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Binary operators.
    fn binary_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node,
            span,
            t,
            ref ty,
            ..
        } = *site;
        let kind = match &node.kind {
            A::Binary(op, a, b)
                if self.extensions.javascript
                    && matches!(self.checked.type_at(a.span), Some(Ty::Named(name,_)) if matches!(name.as_str(), "std::exact::BigInt" | "std::exact::Decimal" | "std::exact::Rational")) =>
            {
                let operands = vec![self.expr(a, scope)?, self.expr(b, scope)?];
                self.js_import(span, &format!("exact.{op}"), operands, ty)?
            }
            A::Binary(op, a, b)
                if self.extensions.javascript
                    && let Ty::Fixed(w) = t =>
            {
                let operands = vec![self.expr(a, scope)?, self.expr(b, scope)?];
                self.js_import(span, &format!("fixed.{}.{}", w.suffix(), op), operands, ty)?
            }
            A::Binary(op, a, b) => {
                let a = self.expr(a, scope)?;
                let b = self.expr(b, scope)?;
                let kind = self.binary(op, a, b, span)?;
                if matches!(
                    self.checked.type_at(span),
                    Some(Ty::Narrow(ast::Dtype::F32))
                ) {
                    H::Intrinsic(N::F64ToF32, vec![self.made(span, IrTy::F64, kind)])
                } else if self.extensions.javascript
                    && let Ty::Narrow(width) = t
                {
                    let round = if *width == ast::Dtype::F16 {
                        N::F64ToF16
                    } else {
                        N::F64ToBF16
                    };
                    H::Intrinsic(round, vec![self.made(span, IrTy::F64, kind)])
                } else {
                    kind
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Unary operators, `yield` and `await`.
    fn unary_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node,
            span,
            t,
            ref ty,
            ..
        } = *site;
        let kind = match &node.kind {
            A::Unary(op, a)
                if self.extensions.javascript
                    && op == "-"
                    && let Ty::Fixed(w) = t =>
            {
                let operands = vec![self.expr(a, scope)?];
                self.js_import(span, &format!("fixed.{}.neg", w.suffix()), operands, ty)?
            }
            A::Unary(op, x) if op == "yield" && self.extensions.javascript => {
                let value = self.expr(x, scope)?;
                self.js_import(span, "generator.yield", vec![value], ty)?
            }
            A::Unary(op, x) if op == "await" && self.extensions.javascript => {
                if let A::Method(base, n, args) = &x.kind
                    && !crate::handler_shape(base, n)
                {
                    self.method(x.span, base, n, args, scope)?
                } else if let A::Call(n, args) = &x.kind
                    && crate::sync_api::operation(&n.text).is_none()
                    && let Some(def) = self.checked.definition(n.span)
                    && let Some(&id) = self.ids.get(&def)
                    && !self.headers[id.0].type_params.is_empty()
                {
                    // Direct await has no deferred start. Specialize a generic
                    // callee using the checked result of await, not a thunk.
                    self.direct_call(id, n, args, ty, x.span, scope)?
                } else {
                    let job = self.js_job(x, scope)?;
                    self.js_import(span, "await", vec![job], ty)?
                }
            }
            A::Unary(op, x) if op == "-" || op == "!" => {
                let x = self.expr(x, scope)?;
                if op == "-" && matches!(x.ty, IrTy::Tensor(..)) {
                    return Ok(Some(self.made(
                        span,
                        site.typed()?,
                        H::Intrinsic(N::TensorNeg, vec![x]),
                    )));
                }
                if op == "-" && self.is_complex(&x.ty) {
                    let id = *self
                        .prelude
                        .get("complex_neg")
                        .ok_or(unsupported(span, "complex negation"))?;
                    let h = self.prelude_call(span, id, vec![x], scope)?;
                    return Ok(Some(self.made(span, site.typed()?, h)));
                }
                if op == "-" && self.is_quantity(&x.ty) {
                    let ty = x.ty.clone();
                    let h = H::Intrinsic(N::F64Neg, vec![self.magnitude(x)]);
                    let h = self.as_quantity(&ty, span, h);
                    return Ok(Some(self.made(span, site.typed()?, h)));
                }
                if op == "-" && matches!(x.ty, IrTy::F32 | IrTy::F64) {
                    return Ok(Some(self.made(
                        span,
                        site.typed()?,
                        H::Intrinsic(N::F64Neg, vec![x]),
                    )));
                }
                let (op, want) = if op == "-" {
                    (hir::UnaryOp::Neg, IrTy::Int)
                } else {
                    (hir::UnaryOp::Not, IrTy::Bool)
                };
                if x.ty != want {
                    return Err(unsupported(span, "operand type"));
                }
                H::Unary(op, Box::new(x))
            }
            A::Unary(op, _) if op == "defer" => return Err(unsupported(span, "defer")),
            A::Unary(op, _) if op == "errdefer" => return Err(unsupported(span, "errdefer")),
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// `dbg`.
    fn debug_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node, span, ref ty, ..
        } = *site;
        let kind = match &node.kind {
            A::Block(..) if let Some((loc, arg)) = crate::debug_block(&node.kind) => {
                console(self.operations);
                let op = {
                    let mut ops = self.operations.borrow_mut();
                    let id = ops
                        .iter()
                        .position(|o| o.item.name == "$dbg")
                        .unwrap_or_else(|| {
                            ops.push(Operation {
                                item: synthetic("$dbg"),
                                signature: None,
                            });
                            ops.len() - 1
                        });
                    EffectOpId(id)
                };
                let label = self.expr(loc, scope)?;
                if let Some(arg) = arg {
                    let block = self.child_scope(scope, span);
                    let value = self.expr(arg, block)?;
                    let local = self.frame.locals.bind(hir::Local {
                        item: synthetic("$trace"),
                        ty: ty.clone(),
                        scope: block,
                        local: false,
                        affine: false,
                        mutable: false,
                    });
                    self.origins.insert(local, value.origins.clone());
                    let read = self.made(span, ty.clone(), H::Read(local));
                    let pat = hir::Pattern {
                        span,
                        ty: ty.clone(),
                        kind: hir::PatternKind::Bind(local),
                    };
                    let trace = self.made(
                        span,
                        IrTy::Unit,
                        H::Perform(op, vec![label, self.made(span, ty.clone(), H::Read(local))]),
                    );
                    H::Block(
                        block,
                        vec![
                            hir::Statement {
                                span,
                                kind: hir::StatementKind::Let(pat, value),
                            },
                            hir::Statement {
                                span,
                                kind: hir::StatementKind::Eval(trace),
                            },
                        ],
                        Box::new(read),
                    )
                } else {
                    H::Perform(op, vec![label])
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Blocks, branches and closures.
    fn block_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node, span, ref ty, ..
        } = *site;
        let unit = || Box::new(Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit)));
        let kind = match &node.kind {
            A::Block(ss, tail) => {
                let child = self.child_scope(scope, span);
                let statements = ss
                    .iter()
                    .map(|s| self.statement(s, child))
                    .collect::<Result<_>>()?;
                let tail = match tail {
                    Some(t) => Box::new(coerce(self.expr(t, child)?, ty)),
                    None => unit(),
                };
                H::Block(child, statements, tail)
            }
            A::If(c, t, f) => H::If {
                condition: Box::new(self.expr(c, scope)?),
                then_: Box::new(coerce(self.expr(t, scope)?, ty)),
                else_: match f {
                    Some(f) => Box::new(coerce(self.expr(f, scope)?, ty)),
                    None => unit(),
                },
            },
            A::Return(v) => H::Return(match v {
                Some(v) => Box::new(coerce(self.expr(v, scope)?, &self.header.result)),
                None => unit(),
            }),
            A::Closure(c) => self.lift(span, closure::Source::Lambda(c))?,
            A::Apply(c, args) => {
                let target = hir::Dispatch::Closure(Box::new(self.expr(c, scope)?));
                self.call(target, args, scope)?
            }
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Constructors, console output and panics.
    fn constructor_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node,
            span,
            t,
            ref ty,
            ..
        } = *site;
        let kind = match &node.kind {
            A::Call(n, args)
                if self.extensions.javascript
                    && matches!(n.text.as_str(), "Console.capture" | "Console.handle") =>
            {
                let values = args
                    .iter()
                    .map(|arg| self.expr(arg, scope))
                    .collect::<Result<_>>()?;
                self.js_import(span, "console", values, ty)?
            }
            A::Call(n, args)
                if self.extensions.javascript
                    && n.text.ends_with("new")
                    && args.len() == 1
                    && matches!(t, Ty::Named(q,_) if q=="std::js::Opaque") =>
            {
                H::Record(vec![(FieldId(0), self.expr(&args[0], scope)?)])
            }
            A::Call(n, args)
                if n.type_args.is_empty()
                    && (n.text == ast::TUPLE
                        || (self.checked.is_complex_constructor(&n.text)
                            && (self.is_complex(ty)
                                || matches!(ty, IrTy::Adt(id, _) if self.adts.borrow().adts[id.0].item.name == "@ComplexQuantity")))) =>
            {
                let fields = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| Ok((FieldId(i), self.expr(a, scope)?)))
                    .collect::<Result<_>>()?;
                H::Record(fields)
            }
            A::Call(n, args)
                if n.type_args.is_empty() && self.checked.constructor_tag(n.span).is_some() =>
            {
                let (variant, payload) = self
                    .variant(ty, &n.text)
                    .ok_or(unsupported(span, "variant"))?;
                if payload.len() != args.len() {
                    return Err(unsupported(span, "constructor arity"));
                }
                let mut values = Vec::with_capacity(args.len());
                for (a, t) in args.iter().zip(&payload) {
                    values.push(match &a.kind {
                        // The hidden payload struct of an elaborated
                        // `.Rect { .. }` shares the variant's span and type.
                        A::Struct(_, fields)
                            if self.checked.rewrite(a).is_none() && a.span == span =>
                        {
                            let record = self.record_literal(t, fields, a.span, scope)?;
                            Expr::new(a.span, t.clone(), record)
                        }
                        _ => coerce(self.expr(a, scope)?, t),
                    });
                }
                H::Variant(variant, values)
            }
            // `print`, `println` or `eprintln` of one value (#468).
            A::Call(n, args)
                if n.type_args.is_empty()
                    && args.len() == 1
                    && self.checked.definition(n.span).is_none()
                    && CONSOLE.iter().any(|c| c[8..] == n.text) =>
            {
                let k = CONSOLE
                    .iter()
                    .position(|c| c[8..] == n.text)
                    .expect("console");
                console(self.operations);
                let mut value = self.expr(&args[0], scope)?;
                if self.extensions.javascript
                    && self
                        .checked
                        .type_at(args[0].span)
                        .is_some_and(has_half_argument)
                {
                    value = self.js_display(&args[0], value)?;
                }
                H::Perform(EffectOpId(k), vec![value])
            }
            // `panic`, `todo` and `unreachable` raise `SHK-R012`.
            A::Call(n, args)
                if n.type_args.is_empty()
                    && self.checked.definition(n.span).is_none()
                    && matches!(
                        (n.text.as_str(), args.len()),
                        ("panic", 1) | ("todo", 0) | ("unreachable", 0)
                    ) =>
            {
                let text = match n.text.as_str() {
                    "panic" => {
                        let head = Expr::new(span, IrTy::String, H::Text("SHK-R012 ".into()));
                        let message = self.expr(&args[0], scope)?;
                        self.made(
                            span,
                            IrTy::String,
                            H::Seq(seq::SeqOp::Concat, vec![head, message]),
                        )
                    }
                    "todo" => Expr::new(
                        span,
                        IrTy::String,
                        H::Text("SHK-R012 not yet implemented".into()),
                    ),
                    _ => Expr::new(
                        span,
                        IrTy::String,
                        H::Text("SHK-R012 entered unreachable code".into()),
                    ),
                };
                H::Trap(Box::new(text))
            }
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Calls of the standard library and of the prelude.
    fn builtin_call(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node,
            span,
            t,
            ref ty,
            ..
        } = *site;
        let kind = match &node.kind {
            A::Call(n, args)
                if self.extensions.javascript
                    && (self.checked.globals.codecs.contains_key(&n.span)
                        || self.checked.enum_layout(n.span).is_some()
                        || (n.text.starts_with("Soa.") && matches!(t, Ty::Soa(_)))
                        || (self.checked.definition(n.span).is_none()
                            && crate::standard::signature(&n.text).is_some()
                            && N::from_name(&n.text).is_none())) =>
            {
                let inputs = args
                    .iter()
                    .map(|a| self.expr(a, scope))
                    .collect::<Result<Vec<_>>>()?;
                if self.checked.codec_witnessed(n.span) {
                    return Err(unsupported(span, "generic codec witness"));
                }
                if self.checked.globals.codecs.contains_key(&n.span) {
                    self.js_import(n.span, &format!("codec.{}", n.text), inputs, ty)?
                } else {
                    self.js_import(n.span, &n.text, inputs, ty)?
                }
            }
            A::Call(n, args)
                if self.checked.definition(n.span).is_none()
                    && let Some(op) = N::from_name(&n.text).filter(|op| {
                        op.scientific()
                            && (op.name() != "Json.encode"
                                || args.first().is_some_and(|x| {
                                    !matches!(self.checked.type_at(x.span), Some(Ty::String))
                                }))
                    }) =>
            {
                let operands = args
                    .iter()
                    .map(|x| self.expr(x, scope))
                    .collect::<Result<_>>()?;
                H::Intrinsic(op, operands)
            }
            // `Json.parse_value(text)` and `Json.encode(s: String)` (ADR 0290).
            A::Call(n, args)
                if self.checked.definition(n.span).is_none()
                    && !self.prelude.is_empty()
                    && n.text == "Json.parse_value"
                    && args.len() == 1 =>
            {
                let ty = site.typed()?;
                let kind = self.json_parse_value(span, &args[0], ty.clone(), scope)?;
                return Ok(Some(self.made(span, ty, kind)));
            }
            A::Call(n, args)
                if self.checked.definition(n.span).is_none()
                    && !self.prelude.is_empty()
                    && n.text == "Json.encode"
                    && args.len() == 1
                    && self
                        .checked
                        .type_at(args[0].span)
                        .is_some_and(|t| matches!(t, Ty::String)) =>
            {
                let id = self
                    .prelude
                    .get("json_encode_string")
                    .copied()
                    .ok_or(unsupported(span, "builtin call"))?;
                let arg = self.expr(&args[0], scope)?;
                self.prelude_call(span, id, vec![arg], scope)?
            }
            A::Call(n, args)
                if self.extensions.javascript
                    && matches!(n.text.as_str(), "Array.filled" | "format") =>
            {
                let mut inputs = Vec::new();
                let mut widths = String::new();
                for (i, a) in args.iter().enumerate() {
                    let mut value = self.expr(a, scope)?;
                    if n.text == "format" && i != 0 {
                        widths.push(match self.checked.type_at(a.span) {
                            Some(Ty::Narrow(ast::Dtype::F16)) => 'h',
                            Some(Ty::Narrow(ast::Dtype::BF16)) => 'b',
                            Some(t) if has_half_argument(t) => {
                                value = self.js_display(a, value)?;
                                't'
                            }
                            _ => '-',
                        });
                    }
                    inputs.push(value);
                }
                if n.text == "format" {
                    inputs.insert(0, self.made(span, IrTy::String, H::Text(widths)));
                }
                self.js_import(n.span, &n.text, inputs, ty)?
            }
            // `Map.new()`, `Char.from_int(n)`, `Array.filled(n, x)`: the
            // prelude's `{kind}_{name}` (ADR 0288).
            A::Call(n, args)
                if self.checked.definition(n.span).is_none()
                    && self.prelude_static(&n.text).is_some() =>
            {
                let id = self.prelude_static(&n.text).expect("static");
                let mut operands = vec![];
                for a in args {
                    operands.push(self.expr(a, scope)?);
                }
                self.prelude_call(span, id, operands, scope)?
            }
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Effects, functions and methods.
    fn call_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node, span, ref ty, ..
        } = *site;
        let kind = match &node.kind {
            A::Method(base, name, args)
                if name.text == "handle"
                    && args.len() == 2
                    && let A::Var(n) = &base.kind
                    && let Some(op) = self.operation_id(n.span) =>
            {
                H::Handle(
                    op,
                    Box::new(self.expr(&args[0], scope)?),
                    Box::new(self.expr(&args[1], scope)?),
                )
            }
            A::Call(n, args)
                if self.extensions.javascript
                    && n.text == "Int@from"
                    && args.len() == 1
                    && matches!(self.checked.type_at(args[0].span), Some(Ty::Fixed(_))) =>
            {
                return self.expr(&args[0], scope).map(Some);
            }
            A::Call(n, args)
                if self.extensions.javascript
                    && n.text.ends_with("@default")
                    && args.is_empty()
                    && matches!(ty, IrTy::Param(_)) =>
            {
                self.hook_call(ty.clone(), "default", vec![])
            }
            A::Call(n, args) if let Some(op) = self.operation_id(n.span) => H::Perform(
                op,
                args.iter()
                    .map(|a| self.expr(a, scope))
                    .collect::<Result<_>>()?,
            ),
            A::Call(n, args) => {
                let d = self
                    .checked
                    .definition(n.span)
                    .or_else(|| {
                        if self.extensions.javascript && n.text.ends_with("@try_from") {
                            self.checked
                                .program
                                .functions
                                .iter()
                                .find(|f| {
                                    f.name.text == n.text && self.checked.is_invariant_ctor(f)
                                })
                                .map(|f| f.name.span)
                        } else {
                            None
                        }
                    })
                    .ok_or(unsupported(span, "builtin call"))?;
                // The prelude reaches intrinsics through declarations named
                // `intrinsic_<group>_<name>` (ADR 0288).
                if let Some(&id) = self.ids.get(&d)
                    && let Some(i) =
                        crate::bytes::intrinsic(&n.text).or_else(|| self.prelude_intrinsic(id))
                {
                    let mut operands = vec![];
                    for a in args {
                        operands.push(self.expr(a, scope)?);
                    }
                    return Ok(Some(self.made(
                        span,
                        site.typed()?,
                        H::Intrinsic(i, operands),
                    )));
                }
                let Some(&id) = self.ids.get(&d) else {
                    if !n.type_args.is_empty() {
                        return Err(unsupported(span, "type arguments"));
                    }
                    let (id, ty) = self.frame.resolve(d)?;
                    let target =
                        hir::Dispatch::Closure(Box::new(Expr::new(n.span, ty, H::Read(id))));
                    let kind = self.call(target, args, scope)?;
                    return Ok(Some(Expr::new(span, site.typed()?, kind)));
                };
                self.direct_call(id, n, args, ty, span, scope)?
            }
            A::Method(receiver, name, args) => self.method(span, receiver, name, args, scope)?,
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Records and quantities.
    fn record_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node, span, ref ty, ..
        } = *site;
        let kind = match &node.kind {
            A::Struct(n, fields)
                if self.extensions.javascript && self.checked.enum_map_slots(n.span).is_some() =>
            {
                let inputs = fields
                    .iter()
                    .map(|(_, a)| self.expr(a, scope))
                    .collect::<Result<Vec<_>>>()?;
                self.js_import(n.span, "EnumMap", inputs, ty)?
            }
            A::Field(x, n)
                if self.extensions.javascript
                    && matches!(self.checked.type_at(x.span), Some(Ty::Soa(_))) =>
            {
                let inputs = vec![self.expr(x, scope)?];
                self.js_import(n.span, &format!("column.{}", n.text), inputs, ty)?
            }
            // `Quantity[F64, U](x)`: the parser has scaled `x` to SI units.
            A::Construct(ast::Numeric::Tensor(..), x, false) => {
                H::Intrinsic(N::TensorFromArray, vec![self.expr(x, scope)?])
            }
            A::Construct(shiki_syntax::Numeric::Quantity(_), x, _) => {
                let ty = site.typed().unwrap_or(IrTy::F64);
                let x = self.construct_input(x, span, scope)?;
                // The unit operand of `to` and `format_unit` is its scale.
                if !self.is_quantity(&ty) {
                    return Ok(Some(x));
                }
                H::Record(vec![(FieldId(0), x)])
            }
            A::Update(_, fields, base) if self.extensions.javascript => {
                let mut values = Vec::new();
                let mut names = Vec::new();
                for (field, x) in fields {
                    values.push(self.expr(x, scope)?);
                    names.push(field.text.as_str());
                }
                values.push(self.expr(base, scope)?);
                self.js_import(span, &format!("update.{}", names.join(".")), values, ty)?
            }
            A::Struct(n, fields) => {
                // A struct-like variant carries one hidden struct (ADR 0120).
                if let Some((variant, payload)) = self.variant(ty, &n.text) {
                    let [inner] = payload.as_slice() else {
                        return Err(unsupported(span, "struct literal"));
                    };
                    let record = self.record_literal(inner, fields, span, scope)?;
                    H::Variant(variant, vec![Expr::new(span, inner.clone(), record)])
                } else {
                    let IrTy::Adt(id, types) = ty else {
                        return Err(unsupported(span, "struct literal"));
                    };
                    let name = self.adts.borrow().adts[id.0].item.name.clone();
                    if self.checked.has_invariant_ctor(&name) {
                        self.checked_literal(&name, types, ty, fields, span, scope)?
                    } else {
                        self.record_literal(ty, fields, span, scope)?
                    }
                }
            }
            A::Field(base, f) => {
                let base = self.expr(base, scope)?;
                let i = self
                    .record_fields(&base.ty)
                    .and_then(|fs| fs.iter().position(|(n, _)| *n == f.text))
                    .ok_or(unsupported(span, "field access"))?;
                H::Field(Box::new(base), FieldId(i))
            }
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// Matches and loops.
    fn control_expr(&mut self, site: &Site<'_>, scope: ScopeId) -> Result<Option<Expr>> {
        use ast::ExprKind as A;
        let Site {
            node, span, ref ty, ..
        } = *site;
        let unit = || Box::new(Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit)));
        let kind = match &node.kind {
            A::Match(scrutinee, arms) => {
                let scrutinee = self.expr(scrutinee, scope)?;
                // String literal arms test equality in order (ADR 0288).
                if scrutinee.ty == IrTy::String
                    && arms
                        .iter()
                        .all(|a| !matches!(a.pattern.kind, ast::PatKind::Or(_)))
                    && arms.iter().any(|a| {
                        let p = self
                            .checked
                            .pattern_rewrite(&a.pattern)
                            .unwrap_or(&a.pattern);
                        matches!(p.kind, ast::PatKind::Lit(ast::Literal::String(_)))
                    })
                {
                    let kind = self.string_match(span, scrutinee, arms, ty, scope)?;
                    return Ok(Some(self.made(span, site.typed()?, kind)));
                }
                let arms = arms
                    .iter()
                    .map(|a| self.arm(a, &scrutinee.ty, ty, scope))
                    .collect::<Result<_>>()?;
                H::Match(Box::new(scrutinee), arms)
            }
            A::While(c, spec, body) => {
                // The parser lowers `while let` to `while true { match }`.
                if !spec.invariants.is_empty() || spec.decreases.is_some() {
                    return Err(unsupported(span, "loop specification"));
                }
                let condition = match spec.form {
                    ast::LoopForm::Loop => None,
                    _ => Some(Box::new(self.expr(c, scope)?)),
                };
                let (id, body) = self.loop_body(spec.label.as_ref(), body, scope)?;
                H::Loop {
                    id,
                    condition,
                    body: Box::new(body),
                }
            }
            A::For(pattern, items, spec, body) => {
                if !spec.invariants.is_empty() || spec.decreases.is_some() {
                    return Err(unsupported(span, "loop specification"));
                }
                let range = match &items.kind {
                    A::Binary(op, lo, hi)
                        if (op == "..<" || op == "..=")
                            && self.checked.rewrite(items).is_none() =>
                    {
                        Some((op, lo, hi))
                    }
                    _ => None,
                };
                let Some((op, lo, hi)) = range else {
                    let kind =
                        self.for_each(pattern, items, spec.label.as_ref(), body, scope, span)?;
                    return Ok(Some(self.made(span, site.typed()?, kind)));
                };
                let start = self.expr(lo, scope)?;
                let end = self.expr(hi, scope)?;
                if start.ty != IrTy::Int || end.ty != IrTy::Int {
                    return Err(unsupported(items.span, "for iterable"));
                }
                let inner = self.child_scope(scope, span);
                let binding = match &pattern.kind {
                    ast::PatKind::Wild => None,
                    ast::PatKind::Bind(n) if n.text == "_" => None,
                    ast::PatKind::Bind(n) => Some(self.bind(n, IrTy::Int, inner, false, false)),
                    _ => return Err(unsupported(pattern.span, "for pattern")),
                };
                let (id, body) = self.loop_body(spec.label.as_ref(), body, inner)?;
                H::ForRange {
                    id,
                    binding,
                    start: Box::new(start),
                    end: Box::new(end),
                    inclusive: op == "..=",
                    body: Box::new(body),
                }
            }
            A::Break(label, v) => {
                let id = self.target(label, span)?;
                H::Break(
                    id,
                    match v {
                        Some(v) => Box::new(self.expr(v, scope)?),
                        None => unit(),
                    },
                )
            }
            A::Continue(label) => H::Continue(self.target(label, span)?),
            A::Try(x) => H::Try(Box::new(self.expr(x, scope)?)),
            _ => return Ok(None),
        };
        Ok(Some(self.made(span, site.typed()?, kind)))
    }

    /// `for pattern in items` over an array or slice, or over a `Map`,
    /// `Set` or `Deque` through its prelude `for_items` array
    /// (ADR 0288): a counted loop over the indices, each element bound by
    /// `pattern` before the body.
    fn for_each(
        &mut self,
        pattern: &ast::Pattern,
        items: &ast::Expr,
        label: Option<&ast::Name>,
        body: &ast::Expr,
        scope: ScopeId,
        span: Span,
    ) -> Result<H> {
        let mut source = self.expr(items, scope)?;
        if let Some(f) = self.bytes_method(&source.ty, "iter") {
            source = self.made(
                items.span,
                self.headers[f.0].result.clone(),
                H::Call {
                    target: hir::Dispatch::Direct(f),
                    types: vec![],
                    args: vec![source],
                    effects: Effects::default(),
                },
            );
        }
        if self.builtin_kind(&source.ty) == Some("iter") {
            return self.for_pull(pattern, items, label, body, scope, span, source);
        }
        if !matches!(source.ty, IrTy::Array(_) | IrTy::Slice(_)) {
            // A `Map` gives its keys, as the evaluator's `Source::Keys`.
            let id = self
                .builtin_kind(&source.ty)
                .and_then(|k| self.prelude.get(&format!("{k}_for_items")).copied())
                .ok_or(unsupported(items.span, "for iterable"))?;
            let element = match &source.ty {
                IrTy::Adt(_, args) if matches!(args.len(), 1 | 2) => args[0].clone(),
                _ => return Err(unsupported(items.span, "for iterable")),
            };
            let ty = IrTy::Array(Box::new(element));
            let call = self.prelude_typed(items.span, id, vec![source], &ty, scope)?;
            source = self.made(items.span, ty, call);
        }
        let element = match &source.ty {
            IrTy::Array(t) | IrTy::Slice(t) => (**t).clone(),
            _ => unreachable!(),
        };
        let outer = self.child_scope(scope, span);
        let hidden = |this: &mut Self, name: &str, ty: IrTy, scope: ScopeId| {
            this.frame.locals.bind(hir::Local {
                item: synthetic(name),
                ty,
                scope,
                local: false,
                affine: false,
                mutable: false,
            })
        };
        let src_ty = source.ty.clone();
        let src = hidden(self, "$items", src_ty.clone(), outer);
        self.origins.insert(src, source.origins.clone());
        let inner = self.child_scope(outer, span);
        let index = hidden(self, "$index", IrTy::Int, inner);
        let pat = self.pattern(pattern, &element, inner)?;
        if !irrefutable(&pat) {
            return Err(unsupported(pattern.span, "for pattern"));
        }
        let read =
            |this: &Self, id: LocalId, ty: &IrTy| this.made(items.span, ty.clone(), H::Read(id));
        let at = H::Seq(
            seq::SeqOp::Index,
            vec![read(self, src, &src_ty), read(self, index, &IrTy::Int)],
        );
        let at = self.made(items.span, element.clone(), at);
        let (id, body) = self.loop_body(label, body, inner)?;
        let bind = hir::Statement {
            span: pattern.span,
            kind: hir::StatementKind::Let(pat, at),
        };
        let body_ty = body.ty.clone();
        let body = Expr::new(
            body.span,
            body_ty,
            H::Block(inner, vec![bind], Box::new(body)),
        );
        let length = H::Seq(seq::SeqOp::Length, vec![read(self, src, &src_ty)]);
        let pattern_src = hir::Pattern {
            span: items.span,
            ty: src_ty.clone(),
            kind: hir::PatternKind::Bind(src),
        };
        let looped = H::ForRange {
            id,
            binding: Some(index),
            start: Box::new(Expr::new(
                items.span,
                IrTy::Int,
                H::Literal(Literal::Int(0)),
            )),
            end: Box::new(self.made(items.span, IrTy::Int, length)),
            inclusive: false,
            body: Box::new(body),
        };
        let looped = Expr::new(span, IrTy::Unit, looped);
        Ok(H::Block(
            outer,
            vec![hir::Statement {
                span: items.span,
                kind: hir::StatementKind::Let(pattern_src, source),
            }],
            Box::new(looped),
        ))
    }

    /// `for pattern in iterator` (ADR 0288): each item is pulled only when
    /// the loop reaches it, as the evaluator traverses a pipeline, so a
    /// `break` leaves the rest uncomputed:
    /// `let mut $iter = it; loop { match iter_pull($iter) {
    /// Some((pattern, $rest)) => { $iter = $rest; body }, None => break } }`.
    #[allow(clippy::too_many_arguments)]
    fn for_pull(
        &mut self,
        pattern: &ast::Pattern,
        items: &ast::Expr,
        label: Option<&ast::Name>,
        body: &ast::Expr,
        scope: ScopeId,
        span: Span,
        source: Expr,
    ) -> Result<H> {
        // A lazy stage runs at the for statement, not the source expression.
        let at = if self.extensions.javascript {
            span
        } else {
            items.span
        };
        let iter = source.ty.clone();
        let element = match &iter {
            IrTy::Adt(_, args) if args.len() == 1 => args[0].clone(),
            _ => return Err(unsupported(at, "for iterable")),
        };
        let pull = if self.extensions.javascript && self.js_cursors() {
            None
        } else {
            self.prelude.get("iter_pull").copied()
        };
        let source = if pull.is_none() && self.extensions.javascript {
            let open = self.js_import(at, "cursor.open", vec![source], &iter)?;
            self.made(at, iter.clone(), open)
        } else {
            source
        };
        let (pair, option) = {
            let mut adts = self.adts.borrow_mut();
            let tuple = adts.tuple(2);
            let pair = IrTy::Adt(tuple, vec![element.clone(), iter.clone()]);
            let option = IrTy::Adt(adts.builtin("Option"), vec![pair.clone()]);
            (pair, option)
        };
        let hidden = |this: &mut Self, name: &str, scope: ScopeId, mutable: bool| {
            this.frame.locals.bind(hir::Local {
                item: synthetic(name),
                ty: iter.clone(),
                scope,
                local: false,
                affine: false,
                mutable,
            })
        };
        let outer = self.child_scope(scope, span);
        let cur = hidden(self, "$iter", outer, true);
        let some_scope = self.child_scope(outer, span);
        let pat = self.pattern(pattern, &element, some_scope)?;
        if !irrefutable(&pat) {
            return Err(unsupported(pattern.span, "for pattern"));
        }
        let rest = hidden(self, "$rest", some_scope, false);
        let inner = self.child_scope(some_scope, span);
        let (id, body) = self.loop_body(label, body, inner)?;
        let read = |this: &Self, id: LocalId| this.made(at, iter.clone(), H::Read(id));
        let call = if let Some(pull) = pull {
            self.prelude_typed(at, pull, vec![read(self, cur)], &option, outer)?
        } else if self.extensions.javascript {
            self.js_import(at, "cursor.pull", vec![read(self, cur)], &option)?
        } else {
            return Err(unsupported(at, "for iterable"));
        };
        let cleanup = if pull.is_none() {
            let drop = self.js_import(at, "cursor.drop", vec![read(self, cur)], &IrTy::Unit)?;
            Some(hir::Statement {
                span: at,
                kind: hir::StatementKind::Defer(Expr::new(at, IrTy::Unit, drop)),
            })
        } else {
            None
        };
        let call = self.made(at, option.clone(), call);
        let (some, _) = self
            .variant(&option, "Some")
            .ok_or(unsupported(at, "variant"))?;
        let (none, _) = self
            .variant(&option, "None")
            .ok_or(unsupported(at, "variant"))?;
        let body_ty = body.ty.clone();
        let advance = hir::Statement {
            span: at,
            kind: hir::StatementKind::Assign(cur, read(self, rest)),
        };
        let body = Expr::new(
            body.span,
            body_ty.clone(),
            H::Block(inner, vec![advance], Box::new(body)),
        );
        let some = hir::Pattern {
            span: pattern.span,
            ty: option.clone(),
            kind: hir::PatternKind::Variant(
                some,
                vec![hir::Pattern {
                    span: pattern.span,
                    ty: pair,
                    kind: hir::PatternKind::Record(vec![
                        (FieldId(0), pat),
                        (
                            FieldId(1),
                            hir::Pattern {
                                span: at,
                                ty: iter.clone(),
                                kind: hir::PatternKind::Bind(rest),
                            },
                        ),
                    ]),
                }],
            ),
        };
        let none_scope = self.child_scope(outer, span);
        let arms = vec![
            hir::Arm {
                span: at,
                scope: some_scope,
                pattern: some,
                guard: None,
                body,
            },
            hir::Arm {
                span: at,
                scope: none_scope,
                pattern: hir::Pattern {
                    span: at,
                    ty: option,
                    kind: hir::PatternKind::Variant(none, vec![]),
                },
                guard: None,
                body: Expr::new(
                    at,
                    IrTy::Never,
                    H::Break(
                        id,
                        Box::new(Expr::new(at, IrTy::Unit, H::Literal(Literal::Unit))),
                    ),
                ),
            },
        ];
        let step = Expr::new(span, body_ty, H::Match(Box::new(call), arms));
        let looped = H::Loop {
            id,
            condition: None,
            body: Box::new(step),
        };
        let pattern_cur = hir::Pattern {
            span: at,
            ty: iter,
            kind: hir::PatternKind::Bind(cur),
        };
        let mut statements = vec![hir::Statement {
            span: at,
            kind: hir::StatementKind::Let(pattern_cur, source),
        }];
        statements.extend(cleanup);
        Ok(H::Block(
            outer,
            statements,
            Box::new(Expr::new(span, IrTy::Unit, looped)),
        ))
    }

    /// The `local` bindings a value of `ty` computed by `kind` may borrow
    /// from: none for a type that cannot hold a borrow or for a call's
    /// result, otherwise the union over its parts (ADR 0252, ADR 0268).
    fn origins_of(&self, kind: &H, ty: &IrTy) -> Vec<LocalId> {
        let mut out = BTreeSet::new();
        if !seq::may_borrow(&[], ty) {
            return vec![];
        }
        match kind {
            H::Read(id) => match self.frame.locals.get(*id) {
                Some(l) if l.local => {
                    out.insert(*id);
                }
                _ => out.extend(self.origins.get(id).into_iter().flatten()),
            },
            H::Seq(_, parts) | H::Array(parts) | H::Intrinsic(_, parts) => {
                parts.iter().for_each(|x| out.extend(&x.origins));
            }
            H::If { then_, else_, .. } => {
                out.extend(&then_.origins);
                out.extend(&else_.origins);
            }
            H::Block(_, _, tail) => out.extend(&tail.origins),
            _ => {}
        }
        out.into_iter().collect()
    }

    /// `x = v`, `x += v`, `a[i] = v`, `a[i][j] += v` (ADR 0268). Values are
    /// immutable, so an element assignment assigns the binding an updated
    /// copy and every alias keeps the old value. As on the evaluator, each
    /// index is evaluated and checked against its container, left to right,
    /// before the value is: an index that is not a literal or a variable is
    /// evaluated once into a temporary.
    fn assign(
        &mut self,
        name: &ast::Name,
        places: &[ast::Place],
        op: &str,
        value: &ast::Expr,
        scope: ScopeId,
    ) -> Result<hir::StatementKind> {
        use hir::{Statement, StatementKind as S};
        let target = self
            .checked
            .definition(name.span)
            .and_then(|d| self.frame.bindings.get(&d))
            .copied()
            .ok_or(unsupported(name.span, "assignment target"))?;
        // An environment holds a copy made when the closure was created, as
        // the evaluator's does; assigning the copy is not lowered.
        if self.frame.is_capture(target) {
            return Err(unsupported(name.span, "assignment to a captured binding"));
        }
        if !self.frame.locals.get(target).is_some_and(|l| l.mutable) {
            return Err(unsupported(name.span, "assignment target"));
        }
        let op = self.checked.assignment_op(name, op);
        // The evaluator reads the target again after the value; a value
        // that assigns would be observed differently.
        let indices = places.iter().filter_map(|p| match p {
            ast::Place::Index(i) => Some(i),
            ast::Place::Field(_) => None,
        });
        if std::iter::once(value).chain(indices).any(assigns) {
            return Err(unsupported(value.span, "assignment inside an assignment"));
        }
        let child = ScopeId(self.scopes.len());
        self.scopes.push(hir::Scope {
            parent: Some(scope),
            span: Span {
                end: value.span.end,
                ..name.span
            },
        });
        let mut tys = vec![self.frame.locals.get(target).expect("bound").ty.clone()];
        let mut index: Vec<Idx> = vec![];
        let mut statements = vec![];
        for p in places {
            if self.extensions.javascript
                && let ast::Place::Field(field) = p
            {
                let fields = self
                    .record_fields(tys.last().unwrap())
                    .ok_or(unsupported(field.span, "record place"))?;
                let (id, (_, ty)) = fields
                    .into_iter()
                    .enumerate()
                    .find(|(_, (name, _))| name == &field.text)
                    .ok_or(unsupported(field.span, "field place"))?;
                index.push((field.span, Step::Field(FieldId(id))));
                tys.push(ty);
                continue;
            }
            let ast::Place::Index(i) = p else {
                return Err(unsupported(name.span, "field assignment"));
            };
            let IrTy::Array(element) = &tys[tys.len() - 1] else {
                return Err(unsupported(i.span, "element assignment"));
            };
            let element = (**element).clone();
            let at = self.expr(i, child)?;
            if at.ty != IrTy::Int {
                return Err(unsupported(i.span, "index"));
            }
            let source = match at.kind {
                H::Literal(Literal::Int(n)) => Ok(n),
                H::Read(id) => Err(id),
                _ => {
                    let tmp = self.frame.locals.bind(hir::Local {
                        item: Named {
                            name: "$index".into(),
                            span: i.span,
                        },
                        ty: IrTy::Int,
                        scope: child,
                        local: false,
                        affine: false,
                        mutable: false,
                    });
                    let pattern = hir::Pattern {
                        span: i.span,
                        ty: IrTy::Int,
                        kind: hir::PatternKind::Bind(tmp),
                    };
                    statements.push(Statement {
                        span: i.span,
                        kind: S::Let(pattern, at),
                    });
                    Err(tmp)
                }
            };
            index.push((i.span, Step::Index(source)));
            tys.push(element);
            let check = self.place(target, name.span, &tys, &index, index.len());
            statements.push(Statement {
                span: i.span,
                kind: S::Eval(check),
            });
        }
        let n = index.len();
        let rhs = coerce(self.expr(value, child)?, &tys[n]);
        let mut new = match op {
            "=" => rhs,
            _ => {
                // `x op= v` reads `x` first and reports the operator at
                // the target, as the evaluator does.
                let old = self.place(target, name.span, &tys, &index, n);
                let operator = &op[..op.len() - 1];
                // The target has the type of the result. No type is
                // recorded for the operator, which `binary` would read.
                let kind = if self.extensions.javascript
                    && let Some(Ty::Fixed(w)) = self.checked.type_at(value.span)
                {
                    // Compound operands have equal widths, erased to Int in Core.
                    self.js_import(
                        name.span,
                        &format!("fixed.{}.{operator}", w.suffix()),
                        vec![old, rhs],
                        &tys[n],
                    )?
                } else if self.is_quantity(&tys[n]) {
                    let (old, rhs) = (self.magnitude(old), self.magnitude(rhs));
                    let h = self.binary(operator, old, rhs, name.span)?;
                    self.as_quantity(&tys[n], name.span, h)
                } else {
                    self.binary(operator, old, rhs, name.span)?
                };
                // The evaluator reports an overflow at the target's name.
                let result = self.made(
                    name.span,
                    if tys[n] == IrTy::F32 {
                        IrTy::F64
                    } else {
                        tys[n].clone()
                    },
                    kind,
                );
                if matches!(
                    self.checked.type_at(value.span),
                    Some(Ty::Narrow(ast::Dtype::F32))
                ) {
                    self.made(
                        name.span,
                        IrTy::F32,
                        H::Intrinsic(N::F64ToF32, vec![result]),
                    )
                } else {
                    result
                }
            }
        };
        for k in (0..n).rev() {
            let container = self.place(target, name.span, &tys, &index, k);
            let kind = match index[k].1 {
                Step::Field(id) => {
                    let fields = self.record_fields(&tys[k]).unwrap();
                    self.js_import(
                        index[k].0,
                        &format!("update.{}", fields[id.0].0),
                        vec![new, container],
                        &tys[k],
                    )?
                }
                Step::Index(source) => {
                    let at = self.index_expr(index[k].0, source);
                    H::Seq(seq::SeqOp::Update, vec![container, at, new])
                }
            };
            new = self.made(index[k].0, tys[k].clone(), kind);
        }
        if !self.frame.locals.get(target).is_some_and(|l| l.local) {
            let entry = self.origins.entry(target).or_default();
            entry.extend(&new.origins);
            entry.sort();
            entry.dedup();
        }
        if statements.is_empty() {
            return Ok(S::Assign(target, new));
        }
        let span = Span {
            end: value.span.end,
            ..name.span
        };
        statements.push(Statement {
            span,
            kind: S::Assign(target, new),
        });
        let unit = Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit));
        Ok(S::Eval(Expr::new(
            span,
            IrTy::Unit,
            H::Block(child, statements, Box::new(unit)),
        )))
    }

    fn made(&self, span: Span, ty: IrTy, kind: H) -> Expr {
        let origins = self.origins_of(&kind, &ty);
        Expr {
            span,
            ty,
            origins,
            kind,
        }
    }

    /// Evaluate initializers in source order before calling the generated
    /// constructor in declaration order. Only its Validated node bypasses this check.
    fn checked_literal(
        &mut self,
        name: &str,
        types: &[IrTy],
        ty: &IrTy,
        fields: &[(ast::Name, ast::Expr)],
        span: Span,
        scope: ScopeId,
    ) -> Result<H> {
        let shape = || unsupported(span, "invariant constructor");
        let ctor = format!("{name}@try_from");
        let f = self
            .checked
            .program
            .functions
            .iter()
            .find(|f| f.name.text == ctor && self.checked.is_invariant_ctor(f))
            .ok_or_else(shape)?;
        let id = *self.ids.get(&f.name.span).ok_or_else(shape)?;
        let header = &self.headers[id.0];
        let message = Self::invariant_message(f, span)?;
        let result = subst(&header.result, types);
        let block = self.child_scope(scope, span);
        let H::Record(values) = self.record_literal(ty, fields, span, block)? else {
            return Err(shape());
        };
        let mut statements = Vec::with_capacity(values.len());
        let mut args = (0..header.params.len()).map(|_| None).collect::<Vec<_>>();
        for (field, value) in values {
            let local = self.frame.locals.bind(hir::Local {
                item: synthetic("$field"),
                ty: value.ty.clone(),
                scope: block,
                local: false,
                affine: false,
                mutable: false,
            });
            self.origins.insert(local, value.origins.clone());
            *args.get_mut(field.0).ok_or_else(shape)? =
                Some(self.made(value.span, value.ty.clone(), H::Read(local)));
            let pat = hir::Pattern {
                span: value.span,
                ty: value.ty.clone(),
                kind: hir::PatternKind::Bind(local),
            };
            statements.push(hir::Statement {
                span: value.span,
                kind: hir::StatementKind::Let(pat, value),
            });
        }
        let call = self.made(
            span,
            result.clone(),
            H::Call {
                target: hir::Dispatch::Direct(id),
                args: args
                    .into_iter()
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(shape)?,
                types: types.to_vec(),
                effects: header.effects.clone(),
            },
        );
        let mut arms = vec![];
        for (tag, payload) in [("Ok", ty.clone()), ("Err", IrTy::String)] {
            let child = self.child_scope(block, span);
            let (variant, params) = self.variant(&result, tag).ok_or_else(shape)?;
            if params.as_slice() != std::slice::from_ref(&payload) {
                return Err(shape());
            }
            let (kind, body) = if tag == "Ok" {
                let v = self.frame.locals.bind(hir::Local {
                    item: synthetic("$validated"),
                    ty: ty.clone(),
                    scope: child,
                    local: false,
                    affine: false,
                    mutable: false,
                });
                (
                    hir::PatternKind::Bind(v),
                    self.made(span, ty.clone(), H::Read(v)),
                )
            } else {
                (
                    hir::PatternKind::Wildcard,
                    Expr::new(
                        span,
                        IrTy::Never,
                        H::StaticTrap {
                            code: "SHK-R004",
                            message: message.clone(),
                        },
                    ),
                )
            };
            arms.push(hir::Arm {
                span,
                scope: child,
                pattern: hir::Pattern {
                    span,
                    ty: result.clone(),
                    kind: hir::PatternKind::Variant(
                        variant,
                        vec![hir::Pattern {
                            span,
                            ty: payload,
                            kind,
                        }],
                    ),
                },
                guard: None,
                body,
            });
        }
        let tail = self.made(span, ty.clone(), H::Match(Box::new(call), arms));
        Ok(H::Block(block, statements, Box::new(tail)))
    }

    fn record_literal(
        &mut self,
        ty: &IrTy,
        fields: &[(ast::Name, ast::Expr)],
        span: Span,
        scope: ScopeId,
    ) -> Result<H> {
        let Some(types) = self.record_fields(ty) else {
            return Err(unsupported(span, "struct literal"));
        };
        let mut out = Vec::with_capacity(fields.len());
        for (f, x) in fields {
            let i = types
                .iter()
                .position(|(n, _)| *n == f.text)
                .ok_or(unsupported(f.span, "field"))?;
            out.push((FieldId(i), coerce(self.expr(x, scope)?, &types[i].1)));
        }
        if out.len() != types.len() {
            return Err(unsupported(span, "struct literal"));
        }
        Ok(H::Record(out))
    }

    /// `recv.name(args)` as a call of the prelude function `kind_name`
    /// (ADR 0288), or the receiver back when the prelude has none.
    fn prelude_method(
        &mut self,
        span: Span,
        recv: Expr,
        name: &str,
        args: &[ast::Expr],
        scope: ScopeId,
    ) -> Result<std::result::Result<H, Expr>> {
        let Some(kind) = self.builtin_kind(&recv.ty) else {
            return Ok(Err(recv));
        };
        // Match the self-hosted overload. The array adapter calls array_iter
        // lazily for each result, preserving the callback's checked type.
        let name = if kind == "iter"
            && name == "flat_map"
            && let [callback] = args
            && let Some(Ty::Function(_, result, _)) = self.checked.type_at(callback.span)
            && matches!(result.as_ref(), Ty::Array(_))
        {
            "flat_map_array"
        } else {
            name
        };
        let Some(&id) = self.prelude.get(&format!("{kind}_{name}")) else {
            return Ok(Err(recv));
        };
        let mut operands = vec![recv];
        for a in args {
            operands.push(self.expr(a, scope)?);
        }
        // The checker accepts a String or a Char as the fill.
        if name.starts_with("pad_")
            && let Some(fill) = operands.pop_if(|x| x.ty == IrTy::Char)
        {
            let text = H::Intrinsic(N::ValueText, vec![fill]);
            operands.push(self.made(span, IrTy::String, text));
        }
        self.prelude_call(span, id, operands, scope).map(Ok)
    }

    /// A call of prelude function `id`, its type arguments inferred from
    /// the operands and the checked type at `span`.
    fn prelude_call(
        &mut self,
        span: Span,
        id: FnId,
        operands: Vec<Expr>,
        scope: ScopeId,
    ) -> Result<H> {
        let result = match self.checked.type_at(span) {
            Some(t) => Some(self.ty(t, span)?),
            None => None,
        };
        self.prelude_at(span, id, operands, result.as_ref(), scope)
    }

    /// A call of prelude function `id` whose result has type `result`.
    fn prelude_typed(
        &mut self,
        span: Span,
        id: FnId,
        operands: Vec<Expr>,
        result: &IrTy,
        scope: ScopeId,
    ) -> Result<H> {
        self.prelude_at(span, id, operands, Some(result), scope)
    }

    /// The payload type of the prelude's `WgOr[T]`: a result that is
    /// either the value or the text of a trap at the caller (ADR 0288).
    fn or_payload(&self, t: &IrTy) -> Option<IrTy> {
        let IrTy::Adt(id, args) = t else { return None };
        let adts = self.adts.borrow();
        (adts.adts[id.0].item.name == prelude::name("Or")).then(|| args[0].clone())
    }

    fn prelude_at(
        &mut self,
        span: Span,
        id: FnId,
        operands: Vec<Expr>,
        result: Option<&IrTy>,
        scope: ScopeId,
    ) -> Result<H> {
        let callee = &self.headers[id.0];
        let declared = self.or_payload(&callee.result);
        if let Some(e) = &callee.error {
            return Err(e.clone());
        }
        if operands.len() != callee.params.len() {
            return Err(unsupported(span, "method arity"));
        }
        let mut found = vec![None; callee.type_params.len()];
        for (p, a) in callee.params.iter().zip(&operands) {
            unify(p, &a.ty, &mut found);
        }
        if let Some(t) = result {
            unify(declared.as_ref().unwrap_or(&callee.result), t, &mut found);
        }
        let types = found
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(unsupported(span, "uninferred type argument"))?;
        let params: Vec<IrTy> = callee.params.iter().map(|p| subst(p, &types)).collect();
        let effects = callee.effects.clone();
        let call = H::Call {
            target: hir::Dispatch::Direct(id),
            args: operands
                .into_iter()
                .zip(&params)
                .map(|(a, t)| coerce(a, t))
                .collect(),
            types: types.clone(),
            effects,
        };
        if declared.is_none() {
            return Ok(call);
        }
        // `match call { WgOk(v) => v, WgFail(text) => trap text }`.
        let or = subst(&self.headers[id.0].result, &types);
        let payload = self.or_payload(&or).expect("WgOr");
        let call = self.made(span, or.clone(), call);
        let mut arms = vec![];
        for (variant, ty) in [("WgOk", payload.clone()), ("WgFail", IrTy::String)] {
            let child = self.child_scope(scope, span);
            let v = self.frame.locals.bind(hir::Local {
                item: synthetic("$or"),
                ty: ty.clone(),
                scope: child,
                local: false,
                affine: false,
                mutable: false,
            });
            let (vid, _) = self
                .variant(&or, &prelude::function(variant))
                .ok_or(unsupported(span, "variant"))?;
            let read = self.made(span, ty.clone(), H::Read(v));
            let body = if variant == "WgOk" {
                read
            } else {
                Expr::new(span, IrTy::Never, H::Trap(Box::new(read)))
            };
            arms.push(hir::Arm {
                span,
                scope: child,
                pattern: hir::Pattern {
                    span,
                    ty: or.clone(),
                    kind: hir::PatternKind::Variant(
                        vid,
                        vec![hir::Pattern {
                            span,
                            ty,
                            kind: hir::PatternKind::Bind(v),
                        }],
                    ),
                },
                guard: None,
                body,
            });
        }
        Ok(H::Match(Box::new(call), arms))
    }

    /// The intrinsic a prelude declaration `intrinsic_<group>_<name>`
    /// stands for.
    fn prelude_intrinsic(&self, id: FnId) -> Option<N> {
        let (name, _) = self.prelude.iter().find(|(_, f)| **f == id)?;
        N::from_name(&name.strip_prefix("intrinsic_")?.replacen('_', ".", 1))
    }

    /// The prelude function of a static builtin call `Type.name`.
    fn prelude_static(&self, text: &str) -> Option<FnId> {
        let (owner, name) = text.split_once('.')?;
        let kind = match owner {
            "Map" => "map",
            "Set" => "set",
            "Deque" => "deque",
            "BinaryHeap" => "heap",
            "Array" => "array",
            "Char" => "char",
            "Int" => "int",
            "F64" => "f64",
            "String" => "string",
            "Bytes" => "bytes",
            "Regex" => "regex",
            "Crypto" => "crypto",
            _ => return None,
        };
        self.prelude.get(&format!("{kind}_{name}")).copied()
    }

    /// Lower `Json.parse_value(text)` into `json.parse(text)` plus a lazily
    /// synthesized recursive `std::serde::Value` tape reader (ADR 0290).
    fn json_parse_value(
        &mut self,
        span: Span,
        arg: &ast::Expr,
        result_ty: IrTy,
        scope: ScopeId,
    ) -> Result<H> {
        let IrTy::Adt(_, ref res_args) = result_ty else {
            return Err(unsupported(span, "Json.parse_value result"));
        };
        let Some(val_ty) = res_args.first().cloned() else {
            return Err(unsupported(span, "Json.parse_value result"));
        };
        let (ok_vid, _) = self
            .variant(&result_ty, "Ok")
            .ok_or(unsupported(span, "Result.Ok"))?;
        let (err_vid, _) = self
            .variant(&result_ty, "Err")
            .ok_or(unsupported(span, "Result.Err"))?;
        let reader = self.ensure_json_reader(span, &val_ty)?;
        let text = self.expr(arg, scope)?;
        let status = Expr::new(span, IrTy::Int, H::Intrinsic(N::JsonParse, vec![text]));
        let cond = Expr::new(
            span,
            IrTy::Bool,
            H::Binary(
                hir::BinaryOp::Compare(core::Compare::Eq),
                Box::new(status),
                Box::new(Expr::new(span, IrTy::Int, H::Literal(Literal::Int(0)))),
            ),
        );
        let value = Expr::new(
            span,
            val_ty,
            H::Call {
                target: hir::Dispatch::Direct(reader),
                types: vec![],
                args: vec![],
                effects: Effects::default(),
            },
        );
        let ok = Expr::new(span, result_ty.clone(), H::Variant(ok_vid, vec![value]));
        let err_msg = Expr::new(span, IrTy::String, H::Intrinsic(N::JsonError, vec![]));
        let err = Expr::new(span, result_ty, H::Variant(err_vid, vec![err_msg]));
        Ok(H::If {
            condition: Box::new(cond),
            then_: Box::new(ok),
            else_: Box::new(err),
        })
    }

    fn ensure_json_reader(&mut self, span: Span, val_ty: &IrTy) -> Result<FnId> {
        if let Some(id) = self.allocation.json_reader {
            return Ok(id);
        }
        let vid = |name: &str| {
            self.variant(val_ty, name)
                .map(|(v, _)| v)
                .ok_or(unsupported(span, "std.serde.Value variant"))
        };
        let v_null = vid("std::serde::Null")?;
        let v_bool = vid("std::serde::Bool")?;
        let v_int = vid("std::serde::Int")?;
        let v_float = vid("std::serde::Float")?;
        let v_text = vid("std::serde::Text")?;
        let v_list = vid("std::serde::List")?;
        let v_object = vid("std::serde::Object")?;
        let tuple_id = self.adts.borrow_mut().tuple(2);
        let pair_ty = IrTy::Adt(tuple_id, vec![IrTy::String, val_ty.clone()]);
        let list_ty = IrTy::Array(Box::new(val_ty.clone()));
        let obj_ty = IrTy::Array(Box::new(pair_ty.clone()));

        let fn_id = self.allocation.reserve();
        let slot = self.allocation.lifted.len();
        self.allocation.lifted.push(None);
        self.allocation.json_reader = Some(fn_id);

        let syn = Span::default();
        let root = ScopeId(0);
        let mut locals = hir::Locals::default();
        let mut mk_local = |name: &str, ty: IrTy, mutable: bool| -> LocalId {
            locals.bind(hir::Local {
                item: Named {
                    name: name.into(),
                    span: syn,
                },
                ty,
                scope: root,
                local: false,
                affine: false,
                mutable,
            })
        };
        let tag_l = mk_local("tag", IrTy::Int, false);
        let list_n = mk_local("list_n", IrTy::Int, false);
        let list_xs = mk_local("xs", list_ty.clone(), true);
        let obj_n = mk_local("obj_n", IrTy::Int, false);
        let obj_es = mk_local("es", obj_ty.clone(), true);
        let key_l = mk_local("k", IrTy::String, false);
        let val_l = mk_local("v", val_ty.clone(), false);

        let read = |id: LocalId, ty: IrTy| Expr::new(syn, ty, H::Read(id));
        let lit_int = |n: i64| Expr::new(syn, IrTy::Int, H::Literal(Literal::Int(n)));
        let call_self = || {
            Expr::new(
                syn,
                val_ty.clone(),
                H::Call {
                    target: hir::Dispatch::Direct(fn_id),
                    types: vec![],
                    args: vec![],
                    effects: Effects::default(),
                },
            )
        };
        let tag_eq = |k: i64| {
            Expr::new(
                syn,
                IrTy::Bool,
                H::Binary(
                    hir::BinaryOp::Compare(core::Compare::Eq),
                    Box::new(read(tag_l, IrTy::Int)),
                    Box::new(lit_int(k)),
                ),
            )
        };
        let bind_stmt = |id: LocalId, ty: IrTy, init: Expr| hir::Statement {
            span: syn,
            kind: hir::StatementKind::Let(
                hir::Pattern {
                    span: syn,
                    ty,
                    kind: hir::PatternKind::Bind(id),
                },
                init,
            ),
        };

        // Branch 6 (Object)
        let obj_loop_body = Expr::new(
            syn,
            IrTy::Unit,
            H::Block(
                root,
                vec![
                    bind_stmt(
                        key_l,
                        IrTy::String,
                        Expr::new(syn, IrTy::String, H::Intrinsic(N::JsonNextStr, vec![])),
                    ),
                    bind_stmt(val_l, val_ty.clone(), call_self()),
                    hir::Statement {
                        span: syn,
                        kind: hir::StatementKind::Assign(
                            obj_es,
                            Expr::new(
                                syn,
                                obj_ty.clone(),
                                H::Seq(
                                    seq::SeqOp::Push,
                                    vec![
                                        read(obj_es, obj_ty.clone()),
                                        Expr::new(
                                            syn,
                                            pair_ty.clone(),
                                            H::Record(vec![
                                                (FieldId(0), read(key_l, IrTy::String)),
                                                (FieldId(1), read(val_l, val_ty.clone())),
                                            ]),
                                        ),
                                    ],
                                ),
                            ),
                        ),
                    },
                ],
                Box::new(Expr::new(syn, IrTy::Unit, H::Literal(Literal::Unit))),
            ),
        );
        let br_object = Expr::new(
            syn,
            val_ty.clone(),
            H::Block(
                root,
                vec![
                    bind_stmt(
                        obj_n,
                        IrTy::Int,
                        Expr::new(syn, IrTy::Int, H::Intrinsic(N::JsonNextInt, vec![])),
                    ),
                    bind_stmt(
                        obj_es,
                        obj_ty.clone(),
                        Expr::new(syn, obj_ty.clone(), H::Array(vec![])),
                    ),
                    hir::Statement {
                        span: syn,
                        kind: hir::StatementKind::Eval(Expr::new(
                            syn,
                            IrTy::Unit,
                            H::ForRange {
                                id: hir::LoopId(1),
                                binding: None,
                                start: Box::new(lit_int(0)),
                                end: Box::new(read(obj_n, IrTy::Int)),
                                inclusive: false,
                                body: Box::new(obj_loop_body),
                            },
                        )),
                    },
                ],
                Box::new(Expr::new(
                    syn,
                    val_ty.clone(),
                    H::Variant(v_object, vec![read(obj_es, obj_ty)]),
                )),
            ),
        );

        // Branch 5 (List)
        let list_loop_body = Expr::new(
            syn,
            IrTy::Unit,
            H::Block(
                root,
                vec![hir::Statement {
                    span: syn,
                    kind: hir::StatementKind::Assign(
                        list_xs,
                        Expr::new(
                            syn,
                            list_ty.clone(),
                            H::Seq(
                                seq::SeqOp::Push,
                                vec![read(list_xs, list_ty.clone()), call_self()],
                            ),
                        ),
                    ),
                }],
                Box::new(Expr::new(syn, IrTy::Unit, H::Literal(Literal::Unit))),
            ),
        );
        let br_list = Expr::new(
            syn,
            val_ty.clone(),
            H::Block(
                root,
                vec![
                    bind_stmt(
                        list_n,
                        IrTy::Int,
                        Expr::new(syn, IrTy::Int, H::Intrinsic(N::JsonNextInt, vec![])),
                    ),
                    bind_stmt(
                        list_xs,
                        list_ty.clone(),
                        Expr::new(syn, list_ty.clone(), H::Array(vec![])),
                    ),
                    hir::Statement {
                        span: syn,
                        kind: hir::StatementKind::Eval(Expr::new(
                            syn,
                            IrTy::Unit,
                            H::ForRange {
                                id: hir::LoopId(0),
                                binding: None,
                                start: Box::new(lit_int(0)),
                                end: Box::new(read(list_n, IrTy::Int)),
                                inclusive: false,
                                body: Box::new(list_loop_body),
                            },
                        )),
                    },
                ],
                Box::new(Expr::new(
                    syn,
                    val_ty.clone(),
                    H::Variant(v_list, vec![read(list_xs, list_ty)]),
                )),
            ),
        );

        let br_text = Expr::new(
            syn,
            val_ty.clone(),
            H::Variant(
                v_text,
                vec![Expr::new(
                    syn,
                    IrTy::String,
                    H::Intrinsic(N::JsonNextStr, vec![]),
                )],
            ),
        );
        let br_float = Expr::new(
            syn,
            val_ty.clone(),
            H::Variant(
                v_float,
                vec![Expr::new(
                    syn,
                    IrTy::F64,
                    H::Intrinsic(N::JsonNextF64, vec![]),
                )],
            ),
        );
        let br_int = Expr::new(
            syn,
            val_ty.clone(),
            H::Variant(
                v_int,
                vec![Expr::new(
                    syn,
                    IrTy::Int,
                    H::Intrinsic(N::JsonNextInt, vec![]),
                )],
            ),
        );
        let br_bool = Expr::new(
            syn,
            val_ty.clone(),
            H::Variant(
                v_bool,
                vec![Expr::new(
                    syn,
                    IrTy::Bool,
                    H::Binary(
                        hir::BinaryOp::Compare(core::Compare::Ne),
                        Box::new(Expr::new(
                            syn,
                            IrTy::Int,
                            H::Intrinsic(N::JsonNextInt, vec![]),
                        )),
                        Box::new(lit_int(0)),
                    ),
                )],
            ),
        );
        let br_null = Expr::new(syn, val_ty.clone(), H::Variant(v_null, vec![]));

        let chain = |k: i64, then_: Expr, else_: Expr| {
            Expr::new(
                syn,
                val_ty.clone(),
                H::If {
                    condition: Box::new(tag_eq(k)),
                    then_: Box::new(then_),
                    else_: Box::new(else_),
                },
            )
        };
        let dispatch = chain(
            0,
            br_null,
            chain(
                1,
                br_bool,
                chain(
                    2,
                    br_int,
                    chain(3, br_float, chain(4, br_text, chain(5, br_list, br_object))),
                ),
            ),
        );
        let body = Expr::new(
            syn,
            val_ty.clone(),
            H::Block(
                root,
                vec![bind_stmt(
                    tag_l,
                    IrTy::Int,
                    Expr::new(syn, IrTy::Int, H::Intrinsic(N::JsonNextTag, vec![])),
                )],
                Box::new(dispatch),
            ),
        );
        self.allocation.lifted[slot] = Some(hir::Function {
            signature: Signature {
                module: self.module,
                item: Named {
                    name: prelude::function("__json_read_value"),
                    span: syn,
                },
                params: vec![],
                result: val_ty.clone(),
                effects: Effects::default(),
            },
            lifted: None,
            captures: vec![],
            type_params: vec![],
            row_params: vec![],
            obligations: vec![],
            scopes: vec![hir::Scope {
                span: syn,
                parent: None,
            }],
            locals,
            params: vec![],
            requires: vec![],
            ensures: vec![],
            body,
        });
        Ok(fn_id)
    }

    fn bytes_method(&self, receiver: &IrTy, name: &str) -> Option<FnId> {
        let IrTy::Adt(id, _) = receiver else {
            return None;
        };
        if self.adts.borrow().adts[id.0].item.name != "std::bytes::Bytes" {
            return None;
        }
        self.traits.inherent.iter().copied().find(|f| {
            self.headers[f.0].params.first() == Some(receiver) && self.headers[f.0].name == name
        })
    }

    /// The prefix of prelude methods of a builtin type.
    fn builtin_kind(&self, t: &IrTy) -> Option<&'static str> {
        Some(match t {
            IrTy::Int => "int",
            IrTy::F64 => "f64",
            IrTy::Bool => "bool",
            IrTy::Char => "char",
            IrTy::String => "string",
            IrTy::StrView => "strview",
            IrTy::Array(_) => "array",
            IrTy::Slice(_) => "slice",
            IrTy::Adt(id, _) => {
                let adts = self.adts.borrow();
                let name = adts.adts[id.0].item.name.as_str();
                match name {
                    "$Iterator" => "iter",
                    "Option" => "option",
                    "Result" => "result",
                    _ => match name.strip_prefix(&prelude::name("")) {
                        Some("Map") => "map",
                        Some("Set") => "set",
                        Some("Deque") => "deque",
                        Some("Iter") => "iter",
                        Some("Heap") => "heap",
                        _ => return None,
                    },
                }
            }
            _ => return None,
        })
    }

    /// A method of a quantity (ADR 0288), as `science.rs` computes it.
    fn quantity_method(
        &mut self,
        span: Span,
        recv: Expr,
        name: &ast::Name,
        args: &[ast::Expr],
        scope: ScopeId,
    ) -> Result<H> {
        let result = match self.checked.type_at(span) {
            Some(t) => self.ty(t, span)?,
            None => return Err(unsupported(span, "quantity method")),
        };
        let mut operands = vec![self.magnitude(recv)];
        for a in args {
            // The parser's scale, offset and symbol of `to` and
            // `format_unit` share spans with other nodes: type them here.
            let a = match &a.kind {
                ast::ExprKind::Lit(ast::Literal::Float(f)) => {
                    Expr::new(a.span, IrTy::F64, H::Literal(Literal::F64(f.to_bits())))
                }
                ast::ExprKind::Lit(ast::Literal::String(t)) if name.text.starts_with('@') => {
                    Expr::new(a.span, IrTy::String, H::Text(t.to_string()))
                }
                _ => self.expr(a, scope)?,
            };
            operands.push(self.magnitude(a));
        }
        let f64 = |h: H| Expr::new(span, IrTy::F64, h);
        let text = name.text.as_str();
        let h = match (text, operands.len()) {
            ("value", 1) => return Ok(operands.remove(0).kind),
            ("abs", 1) => H::Intrinsic(N::F64Abs, operands),
            ("sqrt", 1) => H::Intrinsic(N::F64Sqrt, operands),
            ("pow" | "powi", 2) => H::Intrinsic(N::F64Powi, operands),
            ("min", 2) => H::Intrinsic(N::F64Min, operands),
            ("max", 2) => H::Intrinsic(N::F64Max, operands),
            ("is_finite", 1) => H::Intrinsic(N::F64IsFinite, operands),
            ("@to" | "@format_unit", _) => {
                let mut it = operands.into_iter();
                let (x, scale, offset) =
                    (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
                let shifted = f64(H::Intrinsic(N::F64Sub, vec![x, offset]));
                let value = H::Intrinsic(N::F64Div, vec![shifted, scale]);
                if text == "@to" {
                    value
                } else {
                    let id = self
                        .prelude
                        .get("quantity_format")
                        .copied()
                        .ok_or(unsupported(span, "format_unit"))?;
                    let mut rest: Vec<Expr> = it.collect();
                    rest.insert(0, f64(value));
                    return self.prelude_call(span, id, rest, scope);
                }
            }
            (unit, 1) if unit.starts_with("in_") => {
                let factor = shiki_syntax::si_factor(&unit[3..])
                    .ok_or(unsupported(span, "quantity method"))?;
                let factor = f64(H::Literal(Literal::F64(factor.to_bits())));
                H::Intrinsic(N::F64Div, vec![operands.remove(0), factor])
            }
            _ => return Err(unsupported(name.span, "quantity method")),
        };
        Ok(self.as_quantity(&result, span, h))
    }

    /// The SI magnitude of `Quantity[F64, U](x)`: the parser wrote it as
    /// `x * scale + offset` at the construction's span, which the checker
    /// typed as the quantity, so the arithmetic is lowered here.
    fn construct_input(&mut self, e: &ast::Expr, span: Span, scope: ScopeId) -> Result<Expr> {
        use ast::ExprKind as A;
        if e.span == span
            && let A::Binary(op, l, r) = &e.kind
            && let A::Lit(ast::Literal::Float(f)) = r.kind
            && (op == "*" || op == "+")
        {
            let l = self.construct_input(l, span, scope)?;
            let f = Expr::new(span, IrTy::F64, H::Literal(Literal::F64(f.to_bits())));
            let i = if op == "*" { N::F64Mul } else { N::F64Add };
            return Ok(Expr::new(span, IrTy::F64, H::Intrinsic(i, vec![l, f])));
        }
        if let A::Lit(ast::Literal::Float(f)) = e.kind {
            return Ok(Expr::new(
                e.span,
                IrTy::F64,
                H::Literal(Literal::F64(f.to_bits())),
            ));
        }
        let x = self.expr(e, scope)?;
        let x = self.magnitude(x);
        Ok(match x.ty {
            IrTy::Int => Expr::new(x.span, IrTy::F64, H::Intrinsic(N::IntToF64, vec![x])),
            IrTy::F64 => x,
            _ => return Err(unsupported(span, "quantity")),
        })
    }

    // A generator returns a restartable JS cursor, not a WgIter record.
    // Either representation can cross a user function boundary. The JS
    // cursor adapter traverses both and closes suspended frames on break.
    fn js_cursors(&self) -> bool {
        self.prelude.is_empty() || self.checked.program.functions.iter().any(|f| f.generator)
    }

    fn is_complex(&self, t: &IrTy) -> bool {
        matches!(t,IrTy::Adt(id,_) if self.adts.borrow().adts[id.0].item.name=="@Complex")
    }

    /// Whether `t` is a quantity record (ADR 0288).
    fn is_quantity(&self, t: &IrTy) -> bool {
        let IrTy::Adt(id, _) = t else { return false };
        self.adts.borrow().adts[id.0]
            .item
            .name
            .starts_with(super::QUANTITY)
    }

    /// The F64 magnitude of a quantity, or `e` itself.
    fn magnitude(&self, e: Expr) -> Expr {
        if self.is_quantity(&e.ty) {
            let span = e.span;
            Expr::new(span, IrTy::F64, H::Field(Box::new(e), FieldId(0)))
        } else {
            e
        }
    }

    /// `magnitude` as a quantity of type `ty`, or itself for another type.
    fn as_quantity(&self, ty: &IrTy, span: Span, magnitude: H) -> H {
        if self.is_quantity(ty) {
            H::Record(vec![(FieldId(0), Expr::new(span, IrTy::F64, magnitude))])
        } else {
            magnitude
        }
    }

    fn partial_field(&self, ty: &IrTy) -> bool {
        match ty {
            IrTy::F32 | IrTy::F64 => true,
            IrTy::Adt(id, args) if self.adts.borrow().adts[id.0].item.name == ast::TUPLE => {
                args.iter().any(|t| self.partial_field(t))
            }
            _ => self.is_quantity(ty),
        }
    }

    // ADR 0115. Equal fields (including signed zeros) defer to the next
    // field. A deciding NaN is neither equal nor strictly before its peer.
    fn tuple_relation(&mut self, op: &str, left: Expr, right: Expr, span: Span) -> Result<H> {
        let IrTy::Adt(_, fields) = left.ty.clone() else {
            unreachable!()
        };
        let scope = self.child_scope(ScopeId(0), span);
        let (lets, reads) = self.bind_operands(scope, left, right);
        let boolean = |kind| Expr::new(span, IrTy::Bool, kind);
        let strict = op.trim_end_matches('=');
        let mut rest = boolean(H::Literal(Literal::Bool(op != strict)));
        for (i, ty) in fields.into_iter().enumerate().rev() {
            let field = |k: usize| {
                let base = Expr::new(span, reads[k].1.clone(), H::Read(reads[k].0));
                Expr::new(span, ty.clone(), H::Field(Box::new(base), FieldId(i)))
            };
            let equal = self.binary("==", field(0), field(1), span)?;
            let before = self.binary(strict, field(0), field(1), span)?;
            rest = boolean(H::If {
                condition: Box::new(boolean(equal)),
                then_: Box::new(rest),
                else_: Box::new(boolean(before)),
            });
        }
        Ok(H::Block(scope, lets, Box::new(rest)))
    }

    fn binary(&mut self, op: &str, a: Expr, b: Expr, span: Span) -> Result<H> {
        if (matches!(a.ty, IrTy::Tensor(..)) || matches!(b.ty, IrTy::Tensor(..)))
            && let Some(i) = match op {
                "+" => Some(N::TensorAdd),
                "-" => Some(N::TensorSub),
                "*" => Some(N::TensorMul),
                "/" => Some(N::TensorDiv),
                _ => None,
            }
        {
            return Ok(H::Intrinsic(i, vec![a, b]));
        }
        // A range as a value is an iterator (ADR 0288).
        if (op == "..<" || op == "..=") && a.ty == IrTy::Int && b.ty == IrTy::Int {
            let name = if op == "..<" {
                "range_exclusive"
            } else {
                "range_inclusive"
            };
            let id = self
                .prelude
                .get(name)
                .copied()
                .ok_or(unsupported(span, "operator"))?;
            let ty = self.adts.borrow_mut().user(&prelude::name("Iter"), span)?;
            let ty = IrTy::Adt(ty, vec![IrTy::Int]);
            return self.prelude_typed(span, id, vec![a, b], &ty, ScopeId(0));
        }
        if self.extensions.javascript && matches!(op,"+"|"-"|"*"|"/")
            && [&a.ty,&b.ty].iter().any(|t| matches!(t,IrTy::Adt(id,_) if self.adts.borrow().adts[id.0].item.name=="@ComplexQuantity")) {
            let ty = self.ty(self.checked.type_at(span).ok_or(unsupported(span,"complex type"))?,span)?;
            return self.js_import(span,&format!("complex_quantity.{op}"),vec![a,b],&ty);
        }
        if self.is_complex(&a.ty)
            && self.is_complex(&b.ty)
            && let Some(method) = match op {
                "+" => Some("complex_add"),
                "-" => Some("complex_sub"),
                "*" => Some("complex_mul"),
                "/" => Some("complex_divide"),
                _ => None,
            }
        {
            let id = *self
                .prelude
                .get(method)
                .ok_or(unsupported(span, "complex operator"))?;
            return self.prelude_call(span, id, vec![a, b], ScopeId(0));
        }
        if self.is_quantity(&a.ty) || self.is_quantity(&b.ty) {
            let result = match self.checked.type_at(span) {
                Some(t) => self.ty(t, span)?,
                None => IrTy::F64,
            };
            let (a, b) = (self.magnitude(a), self.magnitude(b));
            let h = self.binary(op, a, b, span)?;
            return Ok(self.as_quantity(&result, span, h));
        }
        use hir::BinaryOp as B;
        // ADR 0288: F64 arithmetic, scalar orderings of F64 and Char, and
        // structural equality and order of any other values.
        if a.ty == IrTy::Int && b.ty == IrTy::Int {
            match op {
                "&" => return Ok(H::Intrinsic(N::IntBitAnd, vec![a, b])),
                "|" => return Ok(H::Intrinsic(N::IntBitOr, vec![a, b])),
                "^" => return Ok(H::Intrinsic(N::IntBitXor, vec![a, b])),
                "<<" | ">>" if self.extensions.javascript => {
                    return self.js_import(
                        span,
                        &format!("fixed.i64.{op}"),
                        vec![a, b],
                        &IrTy::Int,
                    );
                }
                "<<" | ">>" => {
                    let name = if op == "<<" {
                        "int_shl_checked"
                    } else {
                        "int_shr_checked"
                    };
                    let id = self
                        .prelude
                        .get(name)
                        .copied()
                        .ok_or(unsupported(span, "operator"))?;
                    return self.prelude_typed(span, id, vec![a, b], &IrTy::Int, ScopeId(0));
                }
                _ => {}
            }
        }
        if matches!(a.ty, IrTy::F32 | IrTy::F64) && a.ty == b.ty {
            let i = match op {
                "+" => Some(N::F64Add),
                "-" => Some(N::F64Sub),
                "*" => Some(N::F64Mul),
                "/" => Some(N::F64Div),
                "%" => Some(N::F64Rem),
                _ => None,
            };
            if let Some(i) = i {
                return Ok(H::Intrinsic(i, vec![a, b]));
            }
        }
        if self.extensions.javascript
            && matches!(op, "==" | "!=")
            && a.ty == b.ty
            && super::intrinsic::opaque(&self.adts.borrow().adts, &a.ty)
            && !super::intrinsic::opaque_for(&self.adts.borrow().adts, &a.ty, false)
        {
            return self.js_import(
                span,
                if op == "==" { "eq" } else { "ne" },
                vec![a, b],
                &IrTy::Bool,
            );
        }
        let scalar = matches!(a.ty, IrTy::F32 | IrTy::F64 | IrTy::Char);
        if let Some(c) = core::Compare::of(op)
            && a.ty == b.ty
            && a.ty != IrTy::Int
            && !matches!(a.ty, IrTy::Bool | IrTy::Unit if !c.ordering())
            && !super::intrinsic::opaque(&self.adts.borrow().adts, &a.ty)
        {
            if scalar {
                return Ok(H::Binary(B::Compare(c), Box::new(a), Box::new(b)));
            }
            // Keep value.cmp for total ordering (e.g. collection keys).
            if c.ordering()
                && matches!(&a.ty, IrTy::Adt(id, _) if self.adts.borrow().adts[id.0].item.name == ast::TUPLE)
            {
                if self.extensions.javascript {
                    return self.js_import(span, &format!("tuple.{op}"), vec![a, b], &IrTy::Bool);
                }
                if self.partial_field(&a.ty) {
                    return self.tuple_relation(op, a, b, span);
                }
            }
            let (i, rhs) = if c.ordering() {
                (N::ValueCmp, core::Compare::of(op).unwrap())
            } else {
                (N::ValueEq, c)
            };
            let bool_ty = IrTy::Bool;
            if i == N::ValueEq {
                let eq = Expr::new(span, bool_ty.clone(), H::Intrinsic(i, vec![a, b]));
                return Ok(match rhs {
                    core::Compare::Eq => eq.kind,
                    _ => H::Unary(hir::UnaryOp::Not, Box::new(eq)),
                });
            }
            let order = Expr::new(span, IrTy::Int, H::Intrinsic(i, vec![a, b]));
            let zero = Expr::new(span, IrTy::Int, H::Literal(Literal::Int(0)));
            return Ok(H::Binary(B::Compare(rhs), Box::new(order), Box::new(zero)));
        }
        let int = a.ty == IrTy::Int && b.ty == IrTy::Int;
        let bool = a.ty == IrTy::Bool && b.ty == IrTy::Bool;
        let string = a.ty == IrTy::String && b.ty == IrTy::String;
        let op = match op {
            "+" if int => return Ok(H::CheckedAdd(Box::new(a), Box::new(b))),
            // String concatenation (ADR 0268).
            "+" if string => return Ok(H::Seq(seq::SeqOp::Concat, vec![a, b])),
            "+" => return Err(unsupported(span, "addition")),
            "-" if int => B::Sub,
            "*" if int => B::Mul,
            "/" if int => B::Div,
            "%" if int => B::Rem,
            "&&" if bool => B::And,
            "||" if bool => B::Or,
            _ => match core::Compare::of(op) {
                Some(c) if int => B::Compare(c),
                Some(c)
                    if !c.ordering() && a.ty == b.ty && matches!(a.ty, IrTy::Bool | IrTy::Unit) =>
                {
                    B::Compare(c)
                }
                _ => return Err(unsupported(span, "operator")),
            },
        };
        Ok(H::Binary(op, Box::new(a), Box::new(b)))
    }

    /// A `match` arm against a scrutinee of type `scrutinee`; the body flows
    /// into the match's type `ty`.
    /// `match s { "a" => x, p => y, .. }` on a string: `let $s = s` and a
    /// chain of `if $s == "a"` tests, other arms each in a one-arm match
    /// with a fallback to the rest.
    fn string_match(
        &mut self,
        span: Span,
        scrutinee: Expr,
        arms: &[ast::Arm],
        ty: &IrTy,
        scope: ScopeId,
    ) -> Result<H> {
        let outer = self.child_scope(scope, span);
        let local = self.frame.locals.bind(hir::Local {
            item: synthetic("$match"),
            ty: IrTy::String,
            scope: outer,
            local: false,
            affine: false,
            mutable: false,
        });
        self.origins.insert(local, scrutinee.origins.clone());
        let read = |this: &Self| this.made(span, IrTy::String, H::Read(local));
        // Build from the last arm; past it the checker proved exhaustiveness.
        let mut rest = Expr::new(
            span,
            IrTy::Never,
            H::Trap(Box::new(Expr::new(
                span,
                IrTy::String,
                H::Text("SHK-R012 entered unreachable code".into()),
            ))),
        );
        for a in arms.iter().rev() {
            let pattern = self
                .checked
                .pattern_rewrite(&a.pattern)
                .unwrap_or(&a.pattern);
            let arm_span = Span {
                end: a.body.span.end,
                ..a.pattern.span
            };
            rest = if let ast::PatKind::Lit(ast::Literal::String(text)) = &pattern.kind {
                let child = self.child_scope(outer, arm_span);
                let literal = Expr::new(pattern.span, IrTy::String, H::Text(text.to_string()));
                let eq = Expr::new(
                    pattern.span,
                    IrTy::Bool,
                    H::Intrinsic(N::ValueEq, vec![read(self), literal]),
                );
                let condition = match &a.guard {
                    Some(g) => {
                        let g = self.expr(g, child)?;
                        Expr::new(
                            arm_span,
                            IrTy::Bool,
                            H::Binary(hir::BinaryOp::And, Box::new(eq), Box::new(g)),
                        )
                    }
                    None => eq,
                };
                let body = coerce(self.expr(&a.body, child)?, ty);
                let rest_ty = ty.clone();
                self.made(
                    arm_span,
                    rest_ty,
                    H::If {
                        condition: Box::new(condition),
                        then_: Box::new(body),
                        else_: Box::new(rest),
                    },
                )
            } else {
                let arm = self.arm(a, &IrTy::String, ty, outer)?;
                let fallback = hir::Arm {
                    span: arm_span,
                    scope: self.child_scope(outer, arm_span),
                    pattern: hir::Pattern {
                        span: arm_span,
                        ty: IrTy::String,
                        kind: hir::PatternKind::Wildcard,
                    },
                    guard: None,
                    body: rest,
                };
                self.made(
                    arm_span,
                    ty.clone(),
                    H::Match(Box::new(read(self)), vec![arm, fallback]),
                )
            };
        }
        let bind = hir::Statement {
            span: scrutinee.span,
            kind: hir::StatementKind::Let(
                hir::Pattern {
                    span: scrutinee.span,
                    ty: IrTy::String,
                    kind: hir::PatternKind::Bind(local),
                },
                scrutinee,
            ),
        };
        Ok(H::Block(outer, vec![bind], Box::new(rest)))
    }

    fn arm(
        &mut self,
        a: &ast::Arm,
        scrutinee: &IrTy,
        ty: &IrTy,
        scope: ScopeId,
    ) -> Result<hir::Arm> {
        let span = Span {
            end: a.body.span.end,
            ..a.pattern.span
        };
        let child = self.child_scope(scope, span);
        let pattern = self.pattern(&a.pattern, scrutinee, child)?;
        let guard = a.guard.as_ref().map(|g| self.expr(g, child)).transpose()?;
        if let Some(g) = &guard
            && g.ty != IrTy::Bool
        {
            return Err(unsupported(g.span, "guard type"));
        }
        let body = coerce(self.expr(&a.body, child)?, ty);
        Ok(hir::Arm {
            span,
            scope: child,
            pattern,
            guard,
            body,
        })
    }

    /// A pattern against a value of `ty`; types flow down from the
    /// scrutinee. Bindings are declared in `scope`.
    fn pattern(&mut self, p: &ast::Pattern, ty: &IrTy, scope: ScopeId) -> Result<hir::Pattern> {
        self.subpattern(p, ty, scope, &mut HashMap::new())
    }

    fn subpattern(
        &mut self,
        p: &ast::Pattern,
        ty: &IrTy,
        scope: ScopeId,
        bindings: &mut HashMap<String, LocalId>,
    ) -> Result<hir::Pattern> {
        use ast::PatKind as P;
        use hir::PatternKind as K;
        let p = self.checked.pattern_rewrite(p).unwrap_or(p);
        let span = p.span;
        let kind = match &p.kind {
            P::Wild => K::Wildcard,
            P::Bind(n) if n.text == "_" => K::Wildcard,
            // The checker requires identical names and types in each
            // alternative and resolves uses to the first declaration.
            P::Bind(n) => K::Bind(
                *bindings
                    .entry(n.text.clone())
                    .or_insert_with(|| self.bind(n, ty.clone(), scope, false, false)),
            ),
            P::Lit(ast::Literal::String(s)) if *ty == IrTy::String => K::Text(s.to_string()),
            P::Lit(l) => {
                let l = match (l, ty) {
                    (ast::Literal::Unit, IrTy::Unit) => Literal::Unit,
                    (ast::Literal::Int(i), IrTy::Int) => Literal::Int(*i),
                    (ast::Literal::Bool(b), IrTy::Bool) => Literal::Bool(*b),
                    (ast::Literal::Char(c), IrTy::Char) => Literal::Char(*c),
                    (ast::Literal::Float(x), IrTy::F64) => Literal::F64(x.to_bits()),
                    _ => return Err(unsupported(span, "literal pattern")),
                };
                K::Literal(l)
            }
            P::Variant(n, subs) if n.text == ast::TUPLE => {
                let types = match self.record_fields(ty) {
                    Some(fs) if fs.len() == subs.len() => fs,
                    _ => return Err(unsupported(span, "tuple pattern")),
                };
                let mut fields = Vec::with_capacity(subs.len());
                for (i, (sub, (_, t))) in subs.iter().zip(&types).enumerate() {
                    fields.push((FieldId(i), self.subpattern(sub, t, scope, bindings)?));
                }
                K::Record(fields)
            }
            P::Variant(n, subs) => {
                let (variant, payload) = self
                    .variant(ty, &n.text)
                    .ok_or(unsupported(span, "variant pattern"))?;
                if payload.len() != subs.len() {
                    return Err(unsupported(span, "variant pattern"));
                }
                let subs = subs
                    .iter()
                    .zip(&payload)
                    .map(|(sub, t)| self.subpattern(sub, t, scope, bindings))
                    .collect::<Result<_>>()?;
                K::Variant(variant, subs)
            }
            P::Struct(_, fields, _) => {
                let Some(types) = self.record_fields(ty) else {
                    return Err(unsupported(span, "struct pattern"));
                };
                let mut out = Vec::with_capacity(fields.len());
                for (f, sub) in fields {
                    let i = types
                        .iter()
                        .position(|(n, _)| *n == f.text)
                        .ok_or(unsupported(f.span, "field"))?;
                    out.push((
                        FieldId(i),
                        self.subpattern(sub, &types[i].1, scope, bindings)?,
                    ));
                }
                K::Record(out)
            }
            P::Or(alts) => K::Or(
                alts.iter()
                    .map(|alt| self.subpattern(alt, ty, scope, bindings))
                    .collect::<Result<_>>()?,
            ),
            _ => return Err(unsupported(span, "pattern")),
        };
        Ok(hir::Pattern {
            span,
            ty: ty.clone(),
            kind,
        })
    }

    fn index_expr(&self, span: Span, source: std::result::Result<i64, LocalId>) -> Expr {
        let kind = match source {
            Ok(n) => H::Literal(Literal::Int(n)),
            Err(id) => H::Read(id),
        };
        Expr::new(span, IrTy::Int, kind)
    }

    /// The target after its first `depth` indices: `a`, `a[i]`, `a[i][j]`.
    fn place(
        &self,
        target: LocalId,
        name: Span,
        tys: &[IrTy],
        index: &[Idx],
        depth: usize,
    ) -> Expr {
        let mut e = self.made(name, tys[0].clone(), H::Read(target));
        for k in 0..depth {
            let kind = match index[k].1 {
                Step::Field(id) => H::Field(Box::new(e), id),
                Step::Index(source) => H::Seq(
                    seq::SeqOp::Index,
                    vec![e, self.index_expr(index[k].0, source)],
                ),
            };
            e = self.made(index[k].0, tys[k + 1].clone(), kind);
        }
        e
    }
}

/// Whether a pattern matches every value of its type.
fn irrefutable(p: &hir::Pattern) -> bool {
    use hir::PatternKind as K;
    match &p.kind {
        K::Wildcard | K::Bind(_) | K::Literal(Literal::Unit) => true,
        // In let/for the checker has already proved collective coverage.
        K::Or(_) => true,
        K::Record(fields) => fields.iter().all(|(_, p)| irrefutable(p)),
        _ => false,
    }
}

/// Whether evaluating `e` may assign a variable: it contains a block with
/// an assignment.
fn assigns(e: &ast::Expr) -> bool {
    use ast::ExprKind as A;
    match &e.kind {
        A::Block(ss, tail) => {
            ss.iter().any(|s| match s {
                ast::Statement::Assign(..) => true,
                ast::Statement::Let { value, .. } | ast::Statement::Bind(_, _, value) => {
                    assigns(value)
                }
                ast::Statement::Assert(x) | ast::Statement::Discard(x) => assigns(x),
            }) || tail.as_deref().is_some_and(assigns)
        }
        A::If(c, t, f) => assigns(c) || assigns(t) || f.as_deref().is_some_and(assigns),
        A::Binary(_, x, y) | A::Index(x, y) => assigns(x) || assigns(y),
        A::Unary(_, x) | A::Field(x, _) => assigns(x),
        A::Return(x) => x.as_deref().is_some_and(assigns),
        A::Method(x, _, xs) | A::Apply(x, xs) => assigns(x) || xs.iter().any(assigns),
        A::Array(xs) | A::Call(_, xs) => xs.iter().any(assigns),
        A::Struct(_, fields) => fields.iter().any(|(_, x)| assigns(x)),
        A::While(c, _, body) => assigns(c) || assigns(body),
        A::For(_, items, _, body) => assigns(items) || assigns(body),
        A::Match(x, arms) => {
            assigns(x)
                || arms
                    .iter()
                    .any(|a| assigns(&a.body) || a.guard.as_ref().is_some_and(assigns))
        }
        A::Try(x) => assigns(x),
        A::Break(_, x) => x.as_deref().is_some_and(assigns),
        A::Lit(_) | A::Var(_) => false,
        // Not lowered: rejected on its own.
        _ => false,
    }
}

/// Builtin methods that are one intrinsic of the receiver and arguments.
fn intrinsic_method(receiver: &IrTy, name: &str, arity: usize) -> Option<N> {
    Some(match (receiver, name, arity) {
        (IrTy::Int | IrTy::F32, "to_string", 0) => N::ValueText,
        (IrTy::F32, "is_nan", 0) => N::F64IsNan,
        (IrTy::F32, "is_finite", 0) => N::F64IsFinite,
        (IrTy::F32 | IrTy::F64, "is_infinite", 0) => N::F64IsInfinite,
        (IrTy::F64, "to_string", 0) => N::F64Text,
        (IrTy::F64, "abs", 0) => N::F64Abs,
        (IrTy::F64, "sqrt", 0) => N::F64Sqrt,
        (IrTy::F64, "floor", 0) => N::F64Floor,
        (IrTy::F64, "ceil", 0) => N::F64Ceil,
        (IrTy::F64, "round", 0) => N::F64Round,
        (IrTy::F64, "trunc", 0) => N::F64Trunc,
        (IrTy::F64, "to_f32", 0) => N::F64ToF32,
        (IrTy::F64, "sin", 0) => N::F64Sin,
        (IrTy::F64, "cos", 0) => N::F64Cos,
        (IrTy::F64, "tan", 0) => N::F64Tan,
        (IrTy::F64, "asin", 0) => N::F64Asin,
        (IrTy::F64, "acos", 0) => N::F64Acos,
        (IrTy::F64, "atan", 0) => N::F64Atan,
        (IrTy::F64, "exp", 0) => N::F64Exp,
        (IrTy::F64, "ln", 0) => N::F64Ln,
        (IrTy::F64, "log10", 0) => N::F64Log10,
        (IrTy::F64, "log2", 0) => N::F64Log2,
        (IrTy::F64, "sinh", 0) => N::F64Sinh,
        (IrTy::F64, "cosh", 0) => N::F64Cosh,
        (IrTy::F64, "tanh", 0) => N::F64Tanh,
        (IrTy::F64, "cbrt", 0) => N::F64Cbrt,
        (IrTy::F64, "is_nan", 0) => N::F64IsNan,
        (IrTy::F64, "is_finite", 0) => N::F64IsFinite,
        (IrTy::F64, "min", 1) => N::F64Min,
        (IrTy::F64, "max", 1) => N::F64Max,
        (IrTy::F64, "pow", 1) => N::F64Pow,
        (IrTy::F64, "powi", 1) => N::F64Powi,
        (IrTy::F64, "atan2", 1) => N::F64Atan2,
        (IrTy::F64, "hypot", 1) => N::F64Hypot,
        (IrTy::Int, "to_f64", 0) => N::IntToF64,
        (IrTy::Char, "is_whitespace", 0) => N::CharIsWhitespace,
        (IrTy::Char, "is_xid_start", 0) => N::CharIsXidStart,
        (IrTy::Char, "is_xid_continue", 0) => N::CharIsXidContinue,
        (IrTy::Char, "is_alphabetic", 0) => N::CharIsAlphabetic,
        (IrTy::Char, "is_numeric", 0) => N::CharIsNumeric,
        (IrTy::Char, "is_alphanumeric", 0) => N::CharIsAlphanumeric,
        (IrTy::Char, "is_uppercase", 0) => N::CharIsUppercase,
        (IrTy::Char, "is_lowercase", 0) => N::CharIsLowercase,
        (IrTy::String, "to_upper", 0) => N::StrUpper,
        (IrTy::String, "to_lower", 0) => N::StrLower,
        _ => return None,
    })
}
