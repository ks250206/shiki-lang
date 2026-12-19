//! Pure, whole-program lowering of the basic subset (ADR 0260).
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
type Idx = (Span, std::result::Result<i64, LocalId>);

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// Run both lowering stages without executing or verifying the result.
/// Roots are [`roots`]: every free function without type parameters.
pub fn lower_checked_to_core(checked: &Checked<'_>) -> Result<Program<core::Function>> {
    lower_checked_to_core_with(checked, Extensions::default())
}

/// What lowering accepts beyond the default Core subset that every Core
/// consumer runs. The default accepts exactly that subset, so the Phase 0 VM
/// path of `shiki run` is unchanged; the Cranelift JIT (ADR 0274) opts in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    /// Plain `@test` functions (no attributes, cases, groups or hooks) and
    /// `assert cond` on a Bool, lowered to a branch
    /// to an `SHK-R003` "assertion failed" trap at the condition's span.
    pub tests: bool,
}

impl Extensions {
    /// Everything the native Cranelift pipeline lowers beyond the default subset.
    pub const NATIVE: Self = Self { tests: true };
}

/// [`lower_checked_to_core`] with [`Extensions`].
pub fn lower_checked_to_core_with(
    checked: &Checked<'_>,
    extensions: Extensions,
) -> Result<Program<core::Function>> {
    let (hir, traits) = lower_to_hir_with_traits_and(checked, extensions)?;
    super::monomorphize(&hir, &traits, &super::roots(&hir, &traits))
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
            Ty::Unit => IrTy::Unit,
            Ty::Int => IrTy::Int,
            Ty::Bool => IrTy::Bool,
            // Sequences and views (ADR 0268).
            Ty::String => IrTy::String,
            Ty::StrView => IrTy::StrView,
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
            Ty::Function(ps, r, row) if row.is_empty() && !row.async_callback => IrTy::Function(
                ps.iter()
                    .map(|p| self.ty(p, params, span))
                    .collect::<Result<_>>()?,
                Box::new(self.ty(r, params, span)?),
                Effects::default(),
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
                module: ModuleId(0),
                item: synthetic(name),
                params,
                shape: Shape::Enum(variants),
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
                module: ModuleId(0),
                item: synthetic(ast::TUPLE),
                params: (0..arity).map(|i| synthetic(&format!("T{i}"))).collect(),
                shape: Shape::Record(fields),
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
            if s.affine || s.bitfield.is_some() || !s.bounds.is_empty() {
                return Err(unsupported(s.name.span, "struct modifiers"));
            }
            let params = params_of(&s.generics)?;
            let id = self.push(
                name.into(),
                Adt {
                    module: (self.module_of)(name),
                    item: named(&s.name),
                    params: s.generics.iter().map(|t| named(&t.name)).collect(),
                    shape: Shape::Record(vec![]),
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
            if e.affine {
                return Err(unsupported(e.name.span, "enum modifiers"));
            }
            let params = params_of(&e.generics)?;
            let id = self.push(
                name.into(),
                Adt {
                    module: (self.module_of)(name),
                    item: named(&e.name),
                    params: e.generics.iter().map(|t| named(&t.name)).collect(),
                    shape: Shape::Enum(vec![]),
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
    /// The declared row: empty or exactly `Console` (#468).
    effects: Effects,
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
                "Unit" => Ok(IrTy::Unit),
                "Int" => Ok(IrTy::Int),
                "Bool" => Ok(IrTy::Bool),
                "String" => Ok(IrTy::String),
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

fn reject_modifiers(f: &ast::Function, allow_plain_tests: bool) -> Result<()> {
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
        || f.asynchronous
        || f.extern_c
        || f.generator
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
fn console(operations: &RefCell<Vec<Named>>) -> Effects {
    let mut ops = operations.borrow_mut();
    if ops.is_empty() {
        ops.extend(CONSOLE.iter().map(|n| synthetic(n)));
    }
    Effects {
        operations: (0..CONSOLE.len()).map(EffectOpId).collect(),
        tail: None,
    }
}

/// The declared row of `f`: empty, or exactly `Console` (#468).
fn effects_of(f: &ast::Function, operations: &RefCell<Vec<Named>>) -> Result<Effects> {
    let row = &f.effects;
    if row.is_empty() && !row.async_callback {
        return Ok(Effects::default());
    }
    if row.tail.is_none()
        && !row.async_callback
        && row.labels.len() == 1
        && row.labels.contains("Console")
    {
        return Ok(console(operations));
    }
    Err(unsupported(f.name.span, "effects"))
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
    let p = checked.program;
    macro_rules! reject {
        ($($field:ident.$name:ident),*) => {
            $(
                if let Some(item) = p.$field.first() {
                    return Err(unsupported(item.$name.span, stringify!($field)));
                }
            )*
        };
    }
    reject!(
        imports.alias,
        aliases.name,
        templates.name,
        operations.name,
        proofs.name,
        consts.name
    );
    if let Some(m) = p.expansions.first() {
        return Err(unsupported(m.call, "macro"));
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
    for (i, t) in p.traits.iter().enumerate() {
        if !t.generics.is_empty() || t.instance.is_some() {
            return Err(unsupported(t.name.span, "generic trait"));
        }
        if !t.supertraits.is_empty() || !t.associated.is_empty() {
            return Err(unsupported(t.name.span, "trait"));
        }
        trait_ids.insert(t.name.text.clone(), TraitId(i));
    }
    let mut origins: Vec<Origin<'_>> = p.functions.iter().map(Origin::Free).collect();
    for (i, imp) in p.impls.iter().enumerate() {
        if imp.derived || !imp.interface_args.is_empty() || !imp.associated.is_empty() {
            return Err(unsupported(imp.target.span, "impl"));
        }
        origins.extend(imp.methods.iter().map(|m| Origin::Method(i, m)));
    }
    for (i, t) in p.traits.iter().enumerate() {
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
    let adts = RefCell::new(Adts {
        program: p,
        checked,
        module_of: &module_of,
        traits: &trait_ids,
        by_name: HashMap::new(),
        adts: vec![],
    });
    let operations = RefCell::new(vec![]);
    let self_param = || {
        vec![Named {
            name: "Self".into(),
            span: Span::default(),
        }]
    };
    // Trait method tables, with `Self` as type parameter zero.
    let mut traits = hir::Traits::default();
    for (i, t) in p.traits.iter().enumerate() {
        let tps = self_param();
        let scope = Scope {
            traits: &trait_ids,
            type_params: &tps,
            adts: &adts,
        };
        let mut methods = vec![];
        for m in &t.methods {
            if !m.generics.is_empty() || !m.local_params.is_empty() || m.no_alloc || m.asynchronous
            {
                return Err(unsupported(m.name.span, "trait method"));
            }
            if !m.effects.is_empty() || m.effects.async_callback {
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
                    effects: Effects::default(),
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
    for imp in &p.impls {
        let tps: Vec<Named> = imp.generics.iter().map(|g| named(&g.name)).collect();
        let scope = Scope {
            traits: &trait_ids,
            type_params: &tps,
            adts: &adts,
        };
        let target = scope.ast_ty(
            Some(&ast::Type::Named(imp.target.clone(), vec![])),
            imp.target.span,
        )?;
        let Some(interface) = &imp.interface else {
            if !tps.is_empty() {
                return Err(unsupported(imp.target.span, "generic inherent impl"));
            }
            traits
                .inherent
                .extend(imp.methods.iter().map(|m| ids[&m.name.span]));
            continue;
        };
        let trait_id = *trait_ids
            .get(&interface.text)
            .ok_or(unsupported(interface.span, "impl of a foreign trait"))?;
        let declared = &traits.traits[trait_id.0].methods;
        let mut methods = vec![None; declared.len()];
        for m in &imp.methods {
            let slot = declared
                .iter()
                .position(|d| d.signature.item.name == m.name.text)
                .ok_or(unsupported(m.name.span, "impl method"))?;
            methods[slot] = Some(ids[&m.name.span]);
        }
        if let Some(missing) = declared
            .iter()
            .zip(&methods)
            .find(|(d, m)| m.is_none() && d.default.is_none())
        {
            return Err(unsupported(missing.0.signature.item.span, "missing method"));
        }
        traits.impls.push(hir::Impl {
            trait_id,
            obligations: scope.obligations(&imp.bounds)?,
            type_params: tps,
            target,
            methods,
        });
    }
    // Every header before any body, so calls may refer forward.
    let mut headers = Vec::with_capacity(origins.len());
    for o in &origins {
        let f = o.function();
        reject_modifiers(f, matches!(o, Origin::Free(_)) && extensions.tests)?;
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
        headers.push(Header {
            name: f.name.text.clone(),
            type_params,
            obligations,
            params,
            result,
            effects: effects_of(f, &operations)?,
        });
    }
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
        functions.push(b.function(f, name)?);
    }
    functions.extend(allocation.lifted.into_iter().map(Option::unwrap));
    Ok((
        Program {
            source_file_count,
            modules,
            functions,
            traits: traits.traits.iter().map(|t| t.item.clone()).collect(),
            operations: operations.into_inner(),
            adts: adts.into_inner().adts,
        },
        traits,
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
}

impl Functions {
    fn reserve(&mut self) -> FnId {
        let id = FnId(self.next);
        self.next += 1;
        id
    }
}

struct Builder<'a, 'b> {
    checked: &'a Checked<'a>,
    extensions: Extensions,
    ids: &'a HashMap<Span, FnId>,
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
    /// The program's effect operations: only `Console`'s, declared on
    /// first use (#468).
    operations: &'b RefCell<Vec<Named>>,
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
        let body = coerce(self.expr(&f.body, ScopeId(0))?, &result);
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
            .map(|(a, t)| Ok(coerce(self.expr(a, scope)?, t)))
            .collect()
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
        // Arrays, strings and views have built-in methods (ADR 0268).
        if let Some(op) = seq::method(&recv.ty, &name.text, args.len()) {
            let mut operands = vec![recv];
            for a in args {
                operands.push(self.expr(a, scope)?);
            }
            return Ok(H::Seq(op, operands));
        }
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
                    effects: Effects::default(),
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
                    let params = self.headers[f.0].params[1..].to_vec();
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
            effects: Effects::default(),
        })
    }

    fn statement(&mut self, s: &ast::Statement, scope: ScopeId) -> Result<hir::Statement> {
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
            Assert(e) if self.extensions.tests && !self.checked.ghost_clause(e) => {
                let condition = self.expr(e, scope)?;
                if condition.ty != IrTy::Bool {
                    return Err(unsupported(e.span, "assert"));
                }
                (e.span, S::Assert(condition))
            }
            Assert(e) => return Err(unsupported(e.span, "assert")),
        };
        Ok(hir::Statement { span, kind })
    }

    fn expr(&mut self, e: &ast::Expr, scope: ScopeId) -> Result<Expr> {
        use ast::{ExprKind as A, Literal as L};
        let span = e.span;
        let unit = || Box::new(Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit)));
        let t = self
            .checked
            .type_at(span)
            .ok_or(unsupported(span, "missing checked type"))?;
        // Children report their own unsupported types first; a failure here
        // is raised only after them, as before (ADR 0260).
        let checked_ty = if *t == Ty::Never {
            Ok(IrTy::Never)
        } else {
            self.ty(t, span)
        };
        let ty = checked_ty.clone().unwrap_or(IrTy::Never);
        // Rewrites are keyed by original node address; only folded literals
        // need no further resolution of synthetic children.
        // An implicit dot variant (#447) is rewritten to its qualified
        // constructor at the same spans.
        let constructor = |r: &ast::Expr| match &r.kind {
            A::Var(n) => self.checked.constructor_tag(n.span).is_some(),
            A::Call(c, _) => self.checked.constructor_tag(c.span).is_some(),
            _ => false,
        };
        let node = match self.checked.rewrite(e) {
            Some(r) if matches!(r.kind, A::Lit(_)) || constructor(r) => r,
            // `x.m()` through a bound becomes `x.m#Trait()` (ADR 0251).
            Some(r) if matches!(&r.kind, A::Method(_, n, _) if n.text.contains('#')) => r,
            Some(_) => return Err(unsupported(span, "rewrite")),
            None => e,
        };
        let kind = match &node.kind {
            A::Lit(L::Unit) => H::Literal(Literal::Unit),
            A::Lit(L::Int(i)) => H::Literal(Literal::Int(*i)),
            A::Lit(L::Bool(b)) => H::Literal(Literal::Bool(*b)),
            A::Lit(L::String(t)) => H::Text(t.as_str().to_owned()),
            A::Array(items) => {
                let element = match &ty {
                    IrTy::Array(e) => (**e).clone(),
                    _ => IrTy::Never,
                };
                H::Array(
                    items
                        .iter()
                        .map(|x| Ok(coerce(self.expr(x, scope)?, &element)))
                        .collect::<Result<_>>()?,
                )
            }
            A::Index(x, i) => {
                let x = self.expr(x, scope)?;
                let i = self.expr(i, scope)?;
                if !matches!(x.ty, IrTy::Array(_) | IrTy::Slice(_)) || i.ty != IrTy::Int {
                    return Err(unsupported(span, "index"));
                }
                H::Seq(seq::SeqOp::Index, vec![x, i])
            }
            A::Var(n) => match self.checked.definition(n.span) {
                Some(d) if self.ids.contains_key(&d) => {
                    self.lift(span, closure::Source::Item(self.ids[&d]))?
                }
                None if self.ensures && n.text == "result" => H::ResultValue,
                _ if self.checked.constructor_tag(n.span).is_some()
                    && !self.checked.is_variant_ctor_value(n.span) =>
                {
                    let (variant, payload) = self
                        .variant(&ty, &n.text)
                        .ok_or(unsupported(span, "variant"))?;
                    if !payload.is_empty() {
                        return Err(unsupported(span, "constructor value"));
                    }
                    H::Variant(variant, vec![])
                }
                Some(d) => H::Read(self.frame.resolve(d)?.0),
                None if n.text == "Int.MAX" => H::Literal(Literal::Int(i64::MAX)),
                None if n.text == "Int.MIN" => H::Literal(Literal::Int(i64::MIN)),
                _ => return Err(unsupported(span, "variable")),
            },
            A::Binary(op, a, b) => {
                let a = self.expr(a, scope)?;
                let b = self.expr(b, scope)?;
                self.binary(op, a, b, span)?
            }
            A::Unary(op, x) if op == "-" || op == "!" => {
                let x = self.expr(x, scope)?;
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
            A::Block(ss, tail) => {
                let child = self.child_scope(scope, span);
                let statements = ss
                    .iter()
                    .map(|s| self.statement(s, child))
                    .collect::<Result<_>>()?;
                let tail = match tail {
                    Some(t) => Box::new(coerce(self.expr(t, child)?, &ty)),
                    None => unit(),
                };
                H::Block(child, statements, tail)
            }
            A::If(c, t, f) => H::If {
                condition: Box::new(self.expr(c, scope)?),
                then_: Box::new(coerce(self.expr(t, scope)?, &ty)),
                else_: match f {
                    Some(f) => Box::new(coerce(self.expr(f, scope)?, &ty)),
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
            A::Call(n, args) if n.type_args.is_empty() && n.text == ast::TUPLE => {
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
                    .variant(&ty, &n.text)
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
                H::Perform(EffectOpId(k), vec![self.expr(&args[0], scope)?])
            }
            A::Call(n, args) => {
                let d = self
                    .checked
                    .definition(n.span)
                    .ok_or(unsupported(span, "builtin call"))?;
                let Some(&id) = self.ids.get(&d) else {
                    if !n.type_args.is_empty() {
                        return Err(unsupported(span, "type arguments"));
                    }
                    let (id, ty) = self.frame.resolve(d)?;
                    let target =
                        hir::Dispatch::Closure(Box::new(Expr::new(n.span, ty, H::Read(id))));
                    let kind = self.call(target, args, scope)?;
                    return Ok(Expr::new(span, checked_ty?, kind));
                };
                let callee = &self.headers[id.0];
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
                    unify(&callee.result, &ty, &mut found);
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
                let params: Vec<IrTy> = callee.params.iter().map(|p| subst(p, &types)).collect();
                let effects = callee.effects.clone();
                H::Call {
                    target: hir::Dispatch::Direct(id),
                    args: self.args(args, &params, scope)?,
                    types,
                    effects,
                }
            }
            A::Method(receiver, name, args) => self.method(span, receiver, name, args, scope)?,
            A::Struct(n, fields) if n.type_args.is_empty() => {
                // A struct-like variant carries one hidden struct (ADR 0120).
                if let Some((variant, payload)) = self.variant(&ty, &n.text) {
                    let [inner] = payload.as_slice() else {
                        return Err(unsupported(span, "struct literal"));
                    };
                    let record = self.record_literal(inner, fields, span, scope)?;
                    H::Variant(variant, vec![Expr::new(span, inner.clone(), record)])
                } else {
                    self.record_literal(&ty, fields, span, scope)?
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
            A::Match(scrutinee, arms) => {
                let scrutinee = self.expr(scrutinee, scope)?;
                let arms = arms
                    .iter()
                    .map(|a| self.arm(a, &scrutinee.ty, &ty, scope))
                    .collect::<Result<_>>()?;
                H::Match(Box::new(scrutinee), arms)
            }
            A::Unary(op, _) if op == "defer" => return Err(unsupported(span, "defer")),
            A::Unary(op, _) if op == "errdefer" => return Err(unsupported(span, "errdefer")),
            A::While(c, spec, body) => {
                if spec.form == ast::LoopForm::WhileLet
                    || !spec.invariants.is_empty()
                    || spec.decreases.is_some()
                {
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
                let A::Binary(op, lo, hi) = &items.kind else {
                    return Err(unsupported(items.span, "for iterable"));
                };
                if op != "..<" && op != "..=" || self.checked.rewrite(items).is_some() {
                    return Err(unsupported(items.span, "for iterable"));
                }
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
            _ => return Err(unsupported(span, "expression")),
        };
        Ok(self.made(span, checked_ty?, kind))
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
            H::Seq(_, parts) | H::Array(parts) => {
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
            index.push((i.span, source));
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
                let kind = self.binary(&op[..op.len() - 1], old, rhs, name.span)?;
                // The evaluator reports an overflow at the target's name.
                self.made(name.span, tys[n].clone(), kind)
            }
        };
        for k in (0..n).rev() {
            let container = self.place(target, name.span, &tys, &index, k);
            let at = self.index_expr(index[k]);
            new = self.made(
                index[k].0,
                tys[k].clone(),
                H::Seq(seq::SeqOp::Update, vec![container, at, new]),
            );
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

    fn binary(&mut self, op: &str, a: Expr, b: Expr, span: Span) -> Result<H> {
        use hir::BinaryOp as B;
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
        use ast::PatKind as P;
        use hir::PatternKind as K;
        let p = self.checked.pattern_rewrite(p).unwrap_or(p);
        let span = p.span;
        let kind = match &p.kind {
            P::Wild => K::Wildcard,
            P::Bind(n) if n.text == "_" => K::Wildcard,
            P::Bind(n) => K::Bind(self.bind(n, ty.clone(), scope, false, false)),
            P::Lit(l) => {
                let l = match (l, ty) {
                    (ast::Literal::Unit, IrTy::Unit) => Literal::Unit,
                    (ast::Literal::Int(i), IrTy::Int) => Literal::Int(*i),
                    (ast::Literal::Bool(b), IrTy::Bool) => Literal::Bool(*b),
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
                    fields.push((FieldId(i), self.pattern(sub, t, scope)?));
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
                    .map(|(sub, t)| self.pattern(sub, t, scope))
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
                    out.push((FieldId(i), self.pattern(sub, &types[i].1, scope)?));
                }
                K::Record(out)
            }
            P::Or(_) => return Err(unsupported(span, "or-pattern")),
            _ => return Err(unsupported(span, "pattern")),
        };
        Ok(hir::Pattern {
            span,
            ty: ty.clone(),
            kind,
        })
    }

    fn index_expr(&self, (span, source): Idx) -> Expr {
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
            let at = self.index_expr(index[k]);
            e = self.made(
                index[k].0,
                tys[k + 1].clone(),
                H::Seq(seq::SeqOp::Index, vec![e, at]),
            );
        }
        e
    }
}

/// Whether a pattern matches every value of its type.
fn irrefutable(p: &hir::Pattern) -> bool {
    use hir::PatternKind as K;
    match &p.kind {
        K::Wildcard | K::Bind(_) | K::Literal(Literal::Unit) => true,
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
