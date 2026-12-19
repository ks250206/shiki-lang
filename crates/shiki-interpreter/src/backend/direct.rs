//! Whole-program lowering for monomorphic scalars and flat arrays. A failed
//! match anywhere discards the partial unit and selects the full runtime.
//! Operate only on the checked AST, never on snippets of source or host code.
use super::*;
use crate::{Ty, types::Signature};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

fn scalar(ty: &Ty) -> Option<&'static str> {
    Some(match ty {
        Ty::Int => "i64",
        Ty::F64 => "f64",
        Ty::Bool => "bool",
        Ty::Char => "char",
        Ty::String => "String",
        Ty::Unit => "()",
        // A quantity's unit is static: its value is the F64 in SI units
        // (ADR 0156).
        _ if unit(ty).is_some() => "f64",
        _ => return None,
    })
}

/// The unit a quantity prints after its value (empty for a ratio of like
/// quantities), for a `Quantity[F64, U]` outside a shifted temperature scale.
fn unit(ty: &Ty) -> Option<String> {
    let Ty::Numeric(shiki_syntax::Numeric::Quantity(d)) = ty else {
        return None;
    };
    if d.origin.is_some() {
        return None;
    }
    Some(if d.exponents == [0; 7] {
        String::new()
    } else {
        format!(" {d}")
    })
}

/// Types whose Rust value prints as Shiki prints it.
fn printable(ty: &Ty) -> bool {
    matches!(ty, Ty::Int | Ty::F64 | Ty::Bool | Ty::Char | Ty::String)
}

/// A value of a direct type as text, as `println` shows it.
fn shown(ty: &Ty, value: &str) -> Option<String> {
    if printable(ty) {
        return Some(format!("{value}.to_string()"));
    }
    if let Some(unit) = unit(ty) {
        return Some(format!("quantity({value},{unit:?})"));
    }
    let mut code = format!("{{let v0=&({value});let mut s=String::new();");
    write_shown(ty, "v0", false, 0, &mut code)?;
    code.push_str("s}");
    Some(code)
}

/// Statements that append the value at the place `v` to the String `s` as
/// the runtime's Display does (value.rs): tuples, arrays and structs show
/// their items, with strings and chars inside them quoted (ADR 0121).
fn write_shown(ty: &Ty, v: &str, nested: bool, depth: usize, code: &mut String) -> Option<()> {
    match ty {
        Ty::Int | Ty::F64 | Ty::Bool => {
            write!(
                code,
                "{{use std::fmt::Write;let _=write!(s,\"{{}}\",{v});}}"
            )
            .unwrap();
        }
        Ty::String if nested => write!(code, "let _=quoted(&mut s,{v},'\"');").unwrap(),
        Ty::String => write!(code, "s.push_str({v});").unwrap(),
        Ty::Char if nested => {
            write!(
                code,
                "let _=quoted(&mut s,({v}).encode_utf8(&mut [0;4]),'\\'');"
            )
            .unwrap();
        }
        Ty::Char => write!(code, "s.push(*{v});").unwrap(),
        Ty::Unit => code.push_str("s.push_str(\"()\");"),
        _ if unit(ty).is_some() => {
            write!(code, "s.push_str(&quantity(*{v},{:?}));", unit(ty)?).unwrap();
        }
        Ty::Array(item) | Ty::Sized(item, _) => {
            repr(ty)?;
            let x = format!("v{}", depth + 1);
            write!(
                code,
                "s.push('[');for (i,{x}) in ({v}).iter().enumerate(){{if i>0{{s.push_str(\", \");}}"
            )
            .unwrap();
            write_shown(item, &x, true, depth + 1, code)?;
            code.push_str("}s.push(']');");
        }
        Ty::Map(key, value) => {
            let (x, y) = (format!("v{}", depth + 1), format!("w{}", depth + 1));
            write!(code, "s.push_str(\"Map{{\");for (i,({x},{y})) in ({v}).iter().enumerate(){{if i>0{{s.push_str(\", \");}}").unwrap();
            write_shown(key, &x, true, depth + 1, code)?;
            code.push_str("s.push_str(\": \");");
            write_shown(value, &y, true, depth + 1, code)?;
            code.push_str("}s.push('}');");
        }
        Ty::Set(key) => {
            let x = format!("v{}", depth + 1);
            write!(code, "s.push_str(\"Set{{\");for (i,{x}) in ({v}).iter().enumerate(){{if i>0{{s.push_str(\", \");}}").unwrap();
            write_shown(key, &x, true, depth + 1, code)?;
            code.push_str("}s.push('}');");
        }
        Ty::Option(item) => {
            let x = format!("v{}", depth + 1);
            write!(
                code,
                "match {v} {{None=>s.push_str(\"None\"),Some({x})=>{{s.push_str(\"Some(\");"
            )
            .unwrap();
            write_shown(item, &x, true, depth + 1, code)?;
            code.push_str("s.push(')');}}");
        }
        Ty::Result(ok, err) => {
            let x = format!("v{}", depth + 1);
            write!(code, "match {v} {{Ok({x})=>{{s.push_str(\"Ok(\");").unwrap();
            write_shown(ok, &x, true, depth + 1, code)?;
            write!(code, "s.push(')');}}Err({x})=>{{s.push_str(\"Err(\");").unwrap();
            write_shown(err, &x, true, depth + 1, code)?;
            code.push_str("s.push(')');}}");
        }
        Ty::Named(name, items) if name == TUPLE => {
            code.push_str("s.push('(');");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    code.push_str("s.push_str(\", \");");
                }
                write_shown(item, &format!("&({v}).{i}"), true, depth + 1, code)?;
            }
            code.push_str("s.push(')');");
        }
        // A variant shows its name, then its payload items in parentheses;
        // a struct-like variant shows its hidden payload struct `E@V` as
        // `V { .. }` (value.rs, ADR 0120).
        Ty::Named(..) if let Some(sum) = sum(ty) => {
            write!(code, "match {v} {{").unwrap();
            for (i, (tag, payload)) in sum.variants.iter().enumerate() {
                let items: Vec<String> = (0..payload.len())
                    .map(|j| format!("v{}_{j}", depth + 1))
                    .collect();
                write!(code, "{}::V{i}({})=>{{", sum.id, items.join(",")).unwrap();
                if let [record @ Ty::Named(name, _)] = payload.as_slice()
                    && name.rsplit("::").next()?.contains('@')
                {
                    write_shown(record, &items[0], true, depth + 1, code)?;
                } else {
                    write!(code, "s.push_str({:?});", shiki_syntax::variant_name(tag)).unwrap();
                    if !payload.is_empty() {
                        code.push_str("s.push('(');");
                        for (j, (item, x)) in payload.iter().zip(&items).enumerate() {
                            if j > 0 {
                                code.push_str("s.push_str(\", \");");
                            }
                            write_shown(item, x, true, depth + 1, code)?;
                        }
                        code.push_str("s.push(')');");
                    }
                }
                code.push('}');
            }
            code.push_str("_=>unreachable!()}");
        }
        Ty::Named(name, _) => {
            // Fields in name order, as the runtime's record map; a tuple
            // struct shows as its constructor call: `P(1, 2)` (#216).
            let fields = flat(ty)?;
            let name = name.rsplit("::").next()?;
            let name = name.rsplit('@').next()?;
            let positional = fields.iter().any(|(k, _)| k == "0");
            let order: Vec<usize> = if positional {
                (0..fields.len())
                    .map(|i| fields.iter().position(|(k, _)| *k == i.to_string()))
                    .collect::<Option<_>>()?
            } else {
                (0..fields.len()).collect()
            };
            let open = if positional {
                format!("{name}(")
            } else {
                format!("{name} {{ ")
            };
            write!(code, "s.push_str({open:?});").unwrap();
            for (n, &k) in order.iter().enumerate() {
                if n > 0 {
                    code.push_str("s.push_str(\", \");");
                }
                if !positional {
                    write!(code, "s.push_str({:?});", format!("{}: ", fields[k].0)).unwrap();
                }
                write_shown(&fields[k].1, &format!("&({v}).{k}"), true, depth + 1, code)?;
            }
            code.push_str(if positional {
                "s.push(')');"
            } else {
                "s.push_str(\" }\");"
            });
        }
        _ => return None,
    }
    Some(())
}

thread_local! {
    /// The flat structs of the program being lowered: every field a direct
    /// value (a scalar, an array, a tuple or another flat struct), in field
    /// (name) order. A row is a Rust tuple in this order, and a `Soa[T]` of
    /// a struct with scalar fields a tuple of one `Rc<Vec<_>>` column per
    /// field (ADR 0109, 0156).
    static FLAT: RefCell<HashMap<String, Vec<(String, Ty)>>> = RefCell::new(HashMap::new());
    /// The direct enums of the program being lowered: every payload a
    /// direct value. Each is a Rust enum `Enum{n}` whose variant `V{i}`
    /// holds the payload of the i-th declared variant as a tuple variant;
    /// the hidden first variant `Moved` is the `Default` that a moved value
    /// leaves in its place (ADR 0105), never built, matched or shown.
    static SUMS: RefCell<HashMap<String, Sum>> = RefCell::new(HashMap::new());
}

/// A direct enum: its Rust type and its variants in declaration order, each
/// with its tag (`Circle`, `Shape@Circle` or `%geo::Circle`) and payload.
#[derive(Clone)]
struct Sum {
    id: String,
    variants: Variants,
}

/// The variants of an enum: each tag with its payload types.
type Variants = Vec<(String, Vec<Ty>)>;

/// Clears [`FLAT`] and [`SUMS`] when lowering ends, also on an early return.
struct FlatScope;

impl FlatScope {
    fn enter(checked: &Checked<'_>) -> Self {
        let globals = &checked.globals;
        let mut candidates: Vec<(String, Vec<(String, Ty)>)> = globals
            .records
            .iter()
            .filter(|(name, fields)| {
                // Host records, affine and checked structs, exact numbers and
                // newtypes keep the full runtime.
                !name.starts_with('@')
                    && !globals.affine.contains(*name)
                    && !globals.guarded(name)
                    && crate::value::exact_kind(name).is_none()
                    && (1..=12).contains(&fields.len())
                    && fields.iter().all(|(k, _)| !k.starts_with('@'))
            })
            .map(|(name, fields)| {
                let mut fields: Vec<_> =
                    fields.iter().map(|(k, t)| (k.clone(), t.clone())).collect();
                fields.sort_by(|a, b| a.0.cmp(&b.0));
                (name.clone(), fields)
            })
            .collect();
        // Host and affine enums keep the full runtime. A generic enum is
        // never admitted: its payloads name its parameters, and its uses
        // have type arguments.
        let mut sums: Vec<(String, Variants)> = globals
            .enums
            .iter()
            .filter(|(name, tags)| {
                !name.starts_with('@') && !globals.affine.contains(*name) && !tags.is_empty()
            })
            .filter_map(|(name, tags)| {
                let variants = tags
                    .iter()
                    .map(|tag| Some((tag.clone(), globals.variants.get(tag)?.1.clone())))
                    .collect::<Option<Vec<_>>>()?;
                Some((name.clone(), variants))
            })
            .collect();
        // Enums are numbered in name order, so the generated code does not
        // depend on the order of a hash map.
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        sums.sort_by(|a, b| a.0.cmp(&b.0));
        // Admit a struct once each field, and an enum once each payload, is
        // a direct value given the types already admitted, so a type that
        // contains itself never is: its values could nest without bound.
        FLAT.with(|f| f.borrow_mut().clear());
        SUMS.with(|s| s.borrow_mut().clear());
        loop {
            let admitted: Vec<_> = candidates
                .iter()
                .filter(|(name, fields)| {
                    FLAT.with(|f| !f.borrow().contains_key(name))
                        && fields.iter().all(|(_, t)| stored(t))
                })
                .cloned()
                .collect();
            let enums: Vec<_> = sums
                .iter()
                .filter(|(name, variants)| {
                    SUMS.with(|s| !s.borrow().contains_key(name))
                        && variants.iter().flat_map(|(_, p)| p).all(stored)
                })
                .cloned()
                .collect();
            if admitted.is_empty() && enums.is_empty() {
                break;
            }
            FLAT.with(|f| f.borrow_mut().extend(admitted));
            SUMS.with(|s| {
                let mut s = s.borrow_mut();
                for (name, variants) in enums {
                    let id = format!("Enum{}", s.len());
                    s.insert(name, Sum { id, variants });
                }
            });
        }
        Self
    }
}

impl Drop for FlatScope {
    fn drop(&mut self) {
        FLAT.with(|f| f.borrow_mut().clear());
        SUMS.with(|s| s.borrow_mut().clear());
    }
}

/// The direct enum of an enum type.
fn sum(ty: &Ty) -> Option<Sum> {
    let Ty::Named(name, args) = ty else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    SUMS.with(|s| s.borrow().get(name).cloned())
}

/// The direct enum of `ty` and the index of its variant `tag`: the tag of a
/// constructor or pattern (`Shape.Circle` is `Circle`), which names the
/// variant whose declared tag shows as the same name.
fn variant_of(ty: &Ty, tag: &str) -> Option<(Sum, usize)> {
    let sum = sum(ty)?;
    let name = shiki_syntax::variant_name(tag);
    let i = sum
        .variants
        .iter()
        .position(|(t, _)| shiki_syntax::variant_name(t) == name)?;
    Some((sum, i))
}

/// The Rust declarations of the direct enums. Each is compared as the
/// runtime compares variants: by tag, then payload by payload.
fn sums() -> String {
    SUMS.with(|s| {
        let s = s.borrow();
        let mut sums: Vec<&Sum> = s.values().collect();
        sums.sort_by(|a, b| a.id.cmp(&b.id));
        let mut code = String::new();
        for sum in sums {
            write!(
                code,
                "#[derive(Clone,PartialEq,Default)] enum {} {{#[default] Moved,",
                sum.id
            )
            .unwrap();
            for (i, (_, payload)) in sum.variants.iter().enumerate() {
                let items: Vec<String> = payload.iter().filter_map(repr).collect();
                write!(code, "V{i}({}),", items.join(",")).unwrap();
            }
            code.push_str("}\n");
        }
        code
    })
}

/// The fields of a flat struct type, in tuple order.
fn flat(ty: &Ty) -> Option<Vec<(String, Ty)>> {
    let Ty::Named(name, args) = ty else {
        return None;
    };
    if !args.is_empty() || name == TUPLE {
        return None;
    }
    FLAT.with(|f| f.borrow().get(name).cloned())
}

/// The tuple position of `field` in a flat struct, or in the row of a Soa.
fn slot(ty: &Ty, field: &str) -> Option<usize> {
    let row = match ty {
        Ty::Soa(row) => row.as_ref(),
        _ => ty,
    };
    flat(row)?.iter().position(|(k, _)| k == field)
}

/// A flat struct row as a Rust tuple type.
fn row(ty: &Ty) -> Option<String> {
    let fields = flat(ty)?;
    let items = fields
        .iter()
        .map(|(_, t)| repr(t))
        .collect::<Option<Vec<_>>>()?;
    Some(format!("({},)", items.join(",")))
}

/// Whether the Rust value of `ty` is data with a `Default` to leave in its
/// place when it moves (ADR 0105, ADR 0228): arrays, strings, maps, sets and
/// options, and structs and tuples of at most 12 such values or scalars.
fn takes(ty: &Ty) -> bool {
    match ty {
        Ty::Array(_) | Ty::Sized(..) | Ty::Soa(_) | Ty::String | Ty::Map(..) | Ty::Set(_) => {
            repr(ty).is_some()
        }
        Ty::Option(item) => repr(item).is_some(),
        Ty::Named(name, items) if name == TUPLE => {
            items.len() <= 12 && items.iter().all(|t| scalar(t).is_some() || takes(t))
        }
        // A direct enum leaves its hidden `Moved` variant.
        Ty::Named(..) if sum(ty).is_some() => true,
        Ty::Named(..) => flat(ty).is_some_and(|fields| {
            fields.len() <= 12 && fields.iter().all(|(_, t)| scalar(t).is_some() || takes(t))
        }),
        _ => false,
    }
}

/// Whether a struct field of this type has a direct representation. Function
/// values stay out: Rust closures have no common type to store.
fn stored(ty: &Ty) -> bool {
    !matches!(ty, Ty::Function(..)) && repr(ty).is_some()
}

/// The fields of a flat struct whose every field is a scalar, the rows a
/// `Soa` can split into columns (ADR 0109).
fn columns(ty: &Ty) -> Option<Vec<(String, Ty)>> {
    flat(ty).filter(|fields| fields.iter().all(|(_, t)| scalar(t).is_some()))
}

fn repr(ty: &Ty) -> Option<String> {
    match ty {
        // Arrays of any direct value, nested arrays and tuples included
        // (ADR 0217).
        Ty::Array(item) => Some(format!("Rc<Vec<{}>>", repr(item)?)),
        // A vector is an array of its length (ADR 0107). A matrix is an
        // array of rows, outside the direct subset.
        Ty::Sized(item, dims) if dims.len() == 1 => Some(format!("Rc<Vec<{}>>", scalar(item)?)),
        Ty::Soa(item) => {
            let columns: Vec<_> = columns(item)?
                .iter()
                .map(|(_, t)| format!("Rc<Vec<{}>>", scalar(t).unwrap()))
                .collect();
            Some(format!("({},)", columns.join(",")))
        }
        // Maps and sets of scalar or String keys are ordered by key, as the
        // runtime's (value.rs, `Key`) (ADR 0217).
        Ty::Map(key, value) => Some(format!(
            "Rc<std::collections::BTreeMap<{},{}>>",
            key_repr(key)?,
            repr(value)?
        )),
        Ty::Set(key) => Some(format!(
            "Rc<std::collections::BTreeSet<{}>>",
            key_repr(key)?
        )),
        Ty::Option(item) => Some(format!("Option<{}>", repr(item)?)),
        Ty::Result(ok, err) => Some(format!("Result<{},{}>", repr(ok)?, repr(err)?)),
        Ty::Named(name, _) if name != TUPLE => sum(ty).map(|s| s.id).or_else(|| row(ty)),
        // Tuples of direct values are Rust tuples: returning several values
        // (an array and a scalar, say) no longer leaves the direct subset.
        Ty::Named(name, items) if name == TUPLE => {
            // Larger Rust tuples lack PartialEq, which Shiki may require.
            if items.len() > 12 {
                return None;
            }
            let items = items.iter().map(repr).collect::<Option<Vec<_>>>()?;
            Some(format!("({},)", items.join(",")))
        }
        _ => Some(scalar(ty)?.into()),
    }
}

/// The Rust type of a binding, written out so that `None`, `Ok(..)` and
/// `Err(..)` need no inference from later uses. Empty for types without a
/// direct representation, such as closures.
fn annotation(ty: &Ty) -> String {
    repr(ty).map_or(String::new(), |rust| format!(":{rust}"))
}

/// A map key or set element: types whose Rust order is the runtime's.
fn key_repr(ty: &Ty) -> Option<&'static str> {
    Some(match ty {
        Ty::Int => "i64",
        Ty::Bool => "bool",
        Ty::Char => "char",
        Ty::String => "String",
        _ => return None,
    })
}

/// A function-typed parameter borrows its closure: it can be called and
/// passed on, but never returned or stored, so it cannot escape (ADR 0090).
/// The leading arguments are the call depth and the call site: a closure
/// checks the depth there, a named function at its own declaration.
/// Its own parameters are plain values: a nested `&dyn Fn` parameter would
/// need a higher-ranked closure type that rustc does not infer, so
/// higher-order function types use the full runtime.
fn callable(ty: &Ty) -> Option<String> {
    let Ty::Function(params, result, _) = ty else {
        return None;
    };
    let mut code = String::from("&dyn Fn(usize,&'static str");
    for p in params {
        write!(code, ",{}", repr(p)?).unwrap();
    }
    write!(code, ")->{}", repr(result)?).unwrap();
    Some(code)
}

/// A parameter or argument: a direct value or a borrowed closure.
fn argument(ty: &Ty) -> Option<String> {
    callable(ty).or_else(|| repr(ty))
}

pub(super) fn location(s: Span) -> String {
    format!("\"{}:{}:{}\"", s.file, s.start, s.end)
}

struct Direct<'a> {
    checked: &'a Checked<'a>,
    functions: HashMap<&'a str, usize>,
    /// The Rust name of every function emitted or queued, by the address
    /// of its declaration: `f{i}` for program functions, `g{k}` for impl
    /// methods.
    emitted: RefCell<HashMap<usize, String>>,
    /// Functions that lowered code calls but `reachable` did not find:
    /// associated functions (`P.new()`) and impl methods (`p.step()`),
    /// emitted after the reachable ones.
    demanded: RefCell<Vec<(String, &'a Function, &'a Signature<'a>)>>,
    /// Function-typed locals in scope: closures and closure parameters.
    callables: RefCell<Vec<String>>,
    loops: Cell<bool>,
    /// A counter for the names of generated temporaries.
    fresh: Cell<usize>,
    /// The enclosing loops: their Shiki labels and Rust labels.
    labels: RefCell<Vec<(Option<String>, String)>>,
    /// The first (innermost) construct outside the direct subset, for
    /// `shiki build --explain`.
    reason: RefCell<Option<(Span, String)>>,
}

impl Direct<'_> {
    fn miss<T>(&self, span: Span, why: impl Into<String>) -> Option<T> {
        self.reason
            .borrow_mut()
            .get_or_insert_with(|| (span, why.into()));
        None
    }
}

pub(super) fn lower(checked: &Checked<'_>, entry: &str) -> Option<(String, bool)> {
    lower_or_explain(checked, entry).ok()
}

/// Why the whole program cannot use the direct subset: the span and a short
/// description of the first construct that left it.
pub(super) fn explain(checked: &Checked<'_>, entry: &str) -> Option<(Span, String)> {
    lower_or_explain(checked, entry).err()
}

fn lower_or_explain(checked: &Checked<'_>, entry: &str) -> Result<(String, bool), (Span, String)> {
    let program = checked.program;
    let _flat = FlatScope::enter(checked);
    // Only functions reachable from the entry are lowered: an imported module
    // may define others the direct subset cannot express (ADR 0090). Impl
    // methods and associated functions are lowered when a call needs them.
    let direct = Direct {
        checked,
        callables: RefCell::new(vec![]),
        reason: RefCell::new(None),
        loops: Cell::new(false),
        fresh: Cell::new(0),
        labels: RefCell::new(vec![]),
        functions: program
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.text.as_str(), i))
            .collect(),
        emitted: RefCell::new(HashMap::new()),
        demanded: RefCell::new(vec![]),
    };
    let mut code = String::from(include_str!("direct.rs.in"));
    code.push_str(&sums());
    // The bulk Array[F64] kernels are the interpreter's own (ADR 0090).
    writeln!(code, "mod bulk {{\n{}\n}}", include_str!("../bulk.rs")).unwrap();
    writeln!(code, "mod fmath {{\n{}\n}}", include_str!("../fmath.rs")).unwrap();
    let reachable = reachable(checked, &direct.functions, direct.functions[entry]);
    // Ghost fns are never executed (ADR 0074).
    let lowered: Vec<_> = program
        .functions
        .iter()
        .enumerate()
        .filter(|&(i, f)| !f.ghost && reachable[i])
        .collect();
    for &(i, f) in &lowered {
        direct
            .emitted
            .borrow_mut()
            .insert(std::ptr::from_ref(f) as usize, format!("f{i}"));
    }
    for (i, f) in lowered {
        let sig = &checked.globals.functions[&f.name.text];
        direct.emit(&mut code, &format!("f{i}"), f, sig)?;
    }
    loop {
        let next = direct.demanded.borrow_mut().pop();
        let Some((id, f, sig)) = next else { break };
        direct.emit(&mut code, &id, f, sig)?;
    }
    // `Err` or `None` from main is SHK-R011 (ADR 0114).
    let main = &checked.globals.functions[entry];
    let at = location(main.function.name.span);
    let finish = match &main.result {
        Ty::Result(_, e) => format!(
            "if let Err(e)=&r{{trap({at},\"SHK-R011\",{})}}",
            shown(e, "(*e)").ok_or((
                main.function.name.span,
                format!("the return type {}", main.result)
            ))?
        ),
        Ty::Option(_) => {
            format!("if r.is_none(){{trap({at},\"SHK-R011\",\"main returned None\")}}")
        }
        _ => String::new(),
    };
    writeln!(code, "#[unsafe(no_mangle)] pub extern \"C\" fn shiki_abi_version()->u32{{{}}}\nfn main(){{big_stack(||{{let r=f{}(0);{finish}}})}}",
        crate::ABI_VERSION, direct.functions[entry]).unwrap();
    Ok((code, direct.loops.get()))
}

impl<'a> Direct<'a> {
    /// One function or method as `fn {id}(d:usize, params..)`.
    fn emit(
        &self,
        code: &mut String,
        id: &str,
        f: &Function,
        sig: &Signature<'_>,
    ) -> Result<(), (Span, String)> {
        if f.generator || f.asynchronous {
            return Err((f.name.span, "generators and async functions".into()));
        }
        if !f.generics.is_empty() {
            return Err((f.name.span, "generic functions".into()));
        }
        if !f.requires.is_empty() || !f.ensures.is_empty() || f.decreases.is_some() {
            return Err((
                f.name.span,
                "contracts (requires, ensures, decreases)".into(),
            ));
        }
        write!(code, "fn {id}(d:usize").unwrap();
        self.callables.borrow_mut().clear();
        for ((n, _), ty) in f.params.iter().zip(&sig.params) {
            let id = if n.text == "_" {
                "_".into()
            } else {
                local(&n.text)
            };
            let Some(rust) = argument(ty) else {
                return Err((n.span, format!("a parameter of type {ty}")));
            };
            if matches!(ty, Ty::Function(..)) {
                self.callables.borrow_mut().push(n.text.clone());
            }
            // A parameter's last use can move it (ADR 0105).
            let id = if id == "_" { id } else { format!("mut {id}") };
            write!(code, ",{id}:{rust}").unwrap();
        }
        let Some(result) = repr(&sig.result) else {
            return Err((f.name.span, format!("the return type {}", sig.result)));
        };
        let Some(body) = self.expr(&f.body) else {
            return Err(self
                .reason
                .borrow_mut()
                .take()
                .unwrap_or((f.body.span, "the function body".into())));
        };
        writeln!(
            code,
            ")->{result}{{{}enter(d,{}); {body} }}",
            if shiki_syntax::frameless(&f.name.text) {
                "let d=d.saturating_sub(1);"
            } else {
                ""
            },
            location(f.name.span),
        )
        .unwrap();
        Ok(())
    }

    /// The Rust name of a function a call needs, queued for emission when
    /// the reachable functions do not include it.
    fn callee(
        &self,
        f: &'a Function,
        sig: &'a Signature<'a>,
        id: impl FnOnce(usize) -> String,
    ) -> String {
        let key = std::ptr::from_ref(f) as usize;
        let mut emitted = self.emitted.borrow_mut();
        if let Some(id) = emitted.get(&key) {
            return id.clone();
        }
        let id = id(emitted.len());
        emitted.insert(key, id.clone());
        self.demanded.borrow_mut().push((id.clone(), f, sig));
        id
    }

    /// The Rust name of the program function `name`.
    fn function(&self, name: &str) -> Option<String> {
        let &i = self.functions.get(name)?;
        let f = &self.checked.program.functions[i];
        if f.ghost {
            return None;
        }
        let sig = self.checked.globals.functions.get(name)?;
        Some(self.callee(f, sig, |_| format!("f{i}")))
    }

    /// The Rust name of the impl method `name` of a struct with a direct
    /// representation: a method of an impl without type parameters, outside
    /// standard traits (ADR 0104), which takes `self`.
    fn method(&self, owner: &Ty, name: &str) -> Option<String> {
        let Ty::Named(owner, args) = owner else {
            return None;
        };
        if !args.is_empty() || owner == TUPLE {
            return None;
        }
        let sig = self.checked.globals.methods.get(owner)?.get(name)?;
        let f = sig.function;
        // Inherited trait defaults are declared in the trait, not an impl.
        let declared =
            self.checked.program.impls.iter().any(|imp| {
                imp.generics.is_empty() && imp.methods.iter().any(|m| std::ptr::eq(m, f))
            });
        if !declared
            || self.checked.hook(f).is_some()
            || f.params.first().is_none_or(|(n, _)| n.text != "self")
        {
            return None;
        }
        Some(self.callee(f, sig, |k| format!("g{k}")))
    }
}

/// Functions the entry can call or name, directly or through other functions.
/// A struct literal with defaults (ADR 0111) calls the helper of each
/// omitted field.
fn reachable(checked: &Checked<'_>, functions: &HashMap<&str, usize>, entry: usize) -> Vec<bool> {
    let program = checked.program;
    let mut seen = vec![false; program.functions.len()];
    let mut pending = vec![entry];
    seen[entry] = true;
    while let Some(i) = pending.pop() {
        let f = &program.functions[i];
        let mut found = vec![];
        let mut visit = |e: &Expr| {
            let name = match &e.kind {
                ExprKind::Call(n, _) => Some(n.text.as_str()),
                ExprKind::Var(n) => Some(n.text.as_str()),
                ExprKind::DefaultStruct(..) => {
                    if let Some(Expr {
                        kind: ExprKind::Struct(_, fields),
                        ..
                    }) = checked.rewrite(e)
                    {
                        for (_, v) in fields {
                            if let ExprKind::Call(helper, _) = &v.kind
                                && helper.text.contains("@default$")
                                && let Some(&j) = functions.get(helper.text.as_str())
                            {
                                found.push(j);
                            }
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some(&j) = name.and_then(|n| functions.get(n)) {
                found.push(j);
            }
            false
        };
        for e in f
            .requires
            .iter()
            .chain(&f.ensures)
            .chain(&f.decreases)
            .chain([&f.body])
        {
            e.any(&mut visit);
        }
        for j in found {
            if !seen[j] {
                seen[j] = true;
                pending.push(j);
            }
        }
    }
    seen
}

impl Direct<'_> {
    fn is_callable(&self, name: &str) -> bool {
        self.callables.borrow().iter().any(|n| n == name)
    }

    /// A closure literal: a `move` Rust closure over clones of its captures,
    /// which are immutable in Shiki. The caller supplies the call depth.
    fn closure(&self, e: &Expr, c: &Closure) -> Option<String> {
        // An async closure (ADR 0199) needs the task runtime.
        if c.effects.async_callback {
            return None;
        }
        let Some(Ty::Function(params, result, _)) = self.checked.type_at(e.span) else {
            return None;
        };
        let mut captures: Vec<&str> = self.checked.closure_captures(e.span).collect();
        captures.sort_unstable();
        let mut code = String::from("{");
        for name in captures {
            write!(code, "let {0}={0}.clone();", local(name)).unwrap();
        }
        code.push_str("move |d:usize,at:&'static str");
        // Like `callable`, its parameters are plain values (no closures).
        for ((n, _), ty) in c.params.iter().zip(params) {
            let id = if n.text == "_" {
                "_".into()
            } else {
                format!("mut {}", local(&n.text))
            };
            write!(code, ",{id}:{}", repr(ty)?).unwrap();
        }
        // A closure body cannot leave an enclosing loop.
        let labels = self.labels.take();
        let body = self.expr(&c.body);
        *self.labels.borrow_mut() = labels;
        write!(code, "|->{} {{ enter(d,at); {} }}}}", repr(result)?, body?).unwrap();
        Some(code)
    }

    /// A top-level function used as a value becomes a closure that calls it.
    fn named(&self, n: &Name, ty: &Ty) -> Option<String> {
        let Ty::Function(params, result, _) = ty else {
            return None;
        };
        let index = self.function(&n.text)?;
        let mut code = String::from("(move |d:usize,_:&'static str");
        let mut args = String::new();
        for (i, p) in params.iter().enumerate() {
            write!(code, ",a{i}:{}", repr(p)?).unwrap();
            write!(args, ",a{i}").unwrap();
        }
        write!(code, "|->{} {{ {index}(d{args}) }})", repr(result)?).unwrap();
        Some(code)
    }

    /// An argument for a parameter: closures are passed by reference.
    fn argument(&self, arg: &Expr) -> Option<String> {
        let code = self.expr(arg)?;
        Some(match self.checked.type_at(arg.span)? {
            Ty::Function(..) => format!("&({code})"),
            _ => code,
        })
    }

    fn expr(&self, e: &Expr) -> Option<String> {
        let code = stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e));
        if code.is_none() {
            return self.miss(e.span, describe(self.checked, e));
        }
        code
    }

    fn expression(&self, e: &Expr) -> Option<String> {
        use ExprKind::*;
        // Standard-trait elaboration (ADR 0104) needs the full runtime.
        // A struct literal with defaults (ADR 0111) is "a struct value".
        if !matches!(e.kind, DefaultStruct(..))
            && let Some(rewrite) = self.checked.rewrite(e)
        {
            // `P.new(..)` calls the associated function `P@new` (ADR 0119).
            return match &rewrite.kind {
                Call(n, _)
                    if self.functions.contains_key(n.text.as_str())
                        && !self.is_callable(&n.text) =>
                {
                    self.expression(rewrite)
                }
                _ => self.miss(e.span, "standard traits"),
            };
        }
        // A literal of a record with an invariant runs its checked
        // constructor (ADR 0166) through the full runtime.
        if let Struct(n, _) | DefaultStruct(n, _) = &e.kind
            && self.checked.globals.guarded(&n.text)
        {
            return self.miss(e.span, "a struct with an invariant");
        }
        let ty = self.checked.type_at(e.span)?;
        let at = location(e.span);
        // A function value is only named or written as a literal; branches
        // would join distinct Rust closure types.
        if matches!(ty, Ty::Function(..)) {
            return match &e.kind {
                Closure(c) => self.closure(e, c),
                Var(n) if self.is_callable(&n.text) => Some(format!("{}.clone()", local(&n.text))),
                Var(n) => self.named(n, ty),
                _ => None,
            };
        }
        // Early exits have type Never; Rust's `!` coerces to any type.
        match &e.kind {
            Return(value) => {
                let value = match value {
                    Some(v) => self.expr(v)?,
                    None => "()".into(),
                };
                return Some(format!("(return {value})"));
            }
            Break(label, value) => {
                let target = self.target(label.as_ref())?;
                return Some(match value {
                    Some(v) => format!("(break {target} {})", self.expr(v)?),
                    None => format!("(break {target})"),
                });
            }
            Continue(label) => return Some(format!("(continue {})", self.target(label.as_ref())?)),
            _ => {}
        }
        let rust = if *ty == Ty::Never {
            "()".into()
        } else {
            repr(ty)?
        };
        Some(match &e.kind {
            Lit(Literal::Unit) => "()".into(),
            // `None`, `Some(x)`, `Ok(x)` and `Err(e)` (ADR 0217).
            Var(n) if matches!(ty, Ty::Option(_)) && tag(&n.text) == "None" => "None".into(),
            Call(n, a)
                if a.len() == 1
                    && !self.functions.contains_key(n.text.as_str())
                    && !self.is_callable(&n.text)
                    && matches!(
                        (tag(&n.text), ty),
                        ("Some", Ty::Option(_)) | ("Ok" | "Err", Ty::Result(..))
                    ) =>
            {
                format!("{}({})", tag(&n.text), self.expr(&a[0])?)
            }
            // A variant of a direct enum: `Shape.Empty` and
            // `Shape.Rect(w, h)`, whose payload items run in order. A name
            // the checker did not resolve to one constructor tag (generated
            // or shared spans, a local named like a variant) keeps the full
            // runtime.
            Var(_) | Call(..)
                if let Some((n, args)) = match &e.kind {
                    Var(n) => Some((n, &[][..])),
                    Call(c, a) => Some((&c.name, a.as_slice())),
                    _ => None,
                } && sum(ty).is_some()
                    && !self.is_callable(&n.text)
                    && !self.functions.contains_key(n.text.as_str())
                    && (self.checked.constructor_tag(n.span).is_some()
                        || variant_of(ty, tag(&n.text)).is_some()) =>
            {
                let (sum, i) = variant_of(ty, self.checked.constructor_tag(n.span)?)?;
                let items = match (&sum.variants[i].1[..], args) {
                    // `Shape.Rect { w: 1.0, h: 2.0 }` builds the hidden
                    // payload struct `Shape@Rect` (ADR 0120), whose literal
                    // shares the span, and so the recorded type, of the
                    // variant.
                    (
                        [record @ Ty::Named(name, _)],
                        [
                            arg @ Expr {
                                kind: Struct(payload, fields),
                                ..
                            },
                        ],
                    ) if payload.text == *name
                        && self.checked.rewrite(arg).is_none()
                        && !self.checked.globals.guarded(name) =>
                    {
                        vec![self.record(record, fields)?]
                    }
                    _ => args
                        .iter()
                        .map(|x| self.expr(x))
                        .collect::<Option<Vec<_>>>()?,
                };
                format!("{}::V{i}({})", sum.id, items.join(","))
            }
            Match(value, arms) => self.matched(value, arms)?,
            // `e?` returns a `None` or an `Err` from the function.
            Try(value) => {
                let inner = self.expr(value)?;
                match self.checked.type_at(value.span)? {
                    Ty::Option(_) => format!("(match {inner} {{Some(x)=>x,None=>return None}})"),
                    Ty::Result(..) => format!("(match {inner} {{Ok(x)=>x,Err(e)=>return Err(e)}})"),
                    _ => return None,
                }
            }
            Lit(Literal::Bool(b)) => b.to_string(),
            Lit(Literal::Int(n)) => format!("{n}i64"),
            Lit(Literal::Float(x)) => format!("f64::from_bits({})", x.to_bits()),
            Lit(Literal::Char(c)) => format!("{c:?}"),
            Lit(Literal::String(s)) => format!("{s:?}.to_owned()"),
            Var(n) => match n.text.as_str() {
                "F64.PI" => "std::f64::consts::PI".into(),
                "F64.E" => "std::f64::consts::E".into(),
                "Int.MIN" | "I64.MIN" => "i64::MIN".into(),
                "Int.MAX" | "I64.MAX" => "i64::MAX".into(),
                name if let Some(Literal::Float(x)) = shiki_syntax::float_limit(name) => {
                    format!("f64::from_bits({})", x.to_bits())
                }
                _ if shiki_syntax::float_limit(&n.text).is_some() => return None,
                // The last use of an array or string moves it (ADR 0105).
                _ if self.moved(e) => format!("std::mem::take(&mut {})", local(&n.text)),
                _ => format!("{}.clone()", local(&n.text)),
            },
            // A lemma call is a proof step, never run (ADR 0089).
            Call(..) if self.checked.erased_call(e) => "()".into(),
            // A closure: the depth check is at the call, as in the interpreter,
            // after the arguments are evaluated in order. A local closure or
            // parameter hides a builtin of the same name (print, format).
            Call(n, a) if self.is_callable(&n.text) => {
                let mut code = format!("{{let f={}.clone();", local(&n.text));
                let mut args = String::new();
                for (i, arg) in a.iter().enumerate() {
                    write!(code, "let x{i}={};", self.argument(arg)?).unwrap();
                    write!(args, ",x{i}").unwrap();
                }
                write!(code, "f(d+1,{at}{args})}}").unwrap();
                code
            }
            Call(n, a)
                if matches!(n.text.as_str(), "print" | "println")
                    && !self.functions.contains_key(n.text.as_str()) =>
            {
                let arg = self.checked.type_at(a[0].span)?;
                if let Some(unit) = unit(arg) {
                    format!(
                        "emit(quantity({},{unit:?}), {}, {at})",
                        self.expr(&a[0])?,
                        n.text == "println"
                    )
                } else if printable(arg) {
                    format!("emit({}, {}, {at})", self.expr(&a[0])?, n.text == "println")
                } else {
                    format!(
                        "emit({}, {}, {at})",
                        shown(arg, &self.expr(&a[0])?)?,
                        n.text == "println"
                    )
                }
            }
            Call(n, a) if n.text == TUPLE => {
                let items = a.iter().map(|x| self.expr(x)).collect::<Option<Vec<_>>>()?;
                format!("({},)", items.join(","))
            }
            Call(n, a) if n.text == "format" && !self.functions.contains_key("format") => {
                self.format(a, &at)?
            }
            // As `basics::static_builtin`: both arguments, then the length.
            Call(n, a)
                if n.text == "Array.filled" && !self.functions.contains_key("Array.filled") =>
            {
                let limit = crate::basics::ARRAY_LENGTH;
                format!(
                    "{{let n={};let x={};let n=usize::try_from(n).ok().filter(|&n|n<={limit}).unwrap_or_else(||trap({at},\"SHK-R007\",\"invalid array length: expected 0..={limit}\"));let a:{rust}=Rc::new(vec![x;n]);a}}",
                    self.expr(&a[0])?,
                    self.expr(&a[1])?
                )
            }
            Call(n, a)
                if a.is_empty()
                    && matches!(
                        n.text.as_str(),
                        "Map.new" | "SortedMap.new" | "Set.new" | "SortedSet.new"
                    )
                    && !self.functions.contains_key(n.text.as_str()) =>
            {
                format!("{{let m:{rust}=Default::default();m}}")
            }
            Call(n, a)
                if n.text.starts_with("Soa.") && !self.functions.contains_key(n.text.as_str()) =>
            {
                // Typed, so an unused empty Soa still has column types.
                format!("{{let s:{rust}={};s}}", self.soa_new(&n.text, a, ty, &at)?)
            }
            // A moved variable argument is read after the others where the
            // analysis assumed so (ADR 0240).
            Call(n, a)
                if self.checked.globals.late_calls.contains(&e.span)
                    && a.iter().any(|x| self.moved(x)) =>
            {
                let k = self.fresh();
                let mut code = String::from("{");
                let mut call = format!("{}(d+1", self.function(&n.text)?);
                for (i, arg) in a.iter().enumerate() {
                    if matches!(arg.kind, Var(_)) {
                        write!(call, ",{}", self.argument(arg)?).unwrap();
                    } else {
                        write!(code, "let q{k}_{i}={};", self.argument(arg)?).unwrap();
                        write!(call, ",q{k}_{i}").unwrap();
                    }
                }
                write!(code, "{call})}}").unwrap();
                code
            }
            Call(n, a) => {
                let mut code = format!("{}(d+1", self.function(&n.text)?);
                for arg in a {
                    write!(code, ",{}", self.argument(arg)?).unwrap();
                }
                code.push(')');
                code
            }
            Block(..) if let Some((loc, arg)) = crate::debug_block(&e.kind) => {
                let label = self.expr(loc)?;
                let (value, text) = match arg {
                    Some(v) => (self.expr(v)?, shown(ty, "value")?),
                    None => ("()".into(), "String::new()".into()),
                };
                format!(
                    r#"{{let value={value};if std::env::var("SHIKI_NO_DBG").as_deref()!=Ok("1"){{eprintln!("{{}}{{}}",{label},{text});}}value}}"#
                )
            }
            Block(stmts, tail) => {
                let mut code = String::from("{\n");
                let depth = self.callables.borrow().len();
                let body = (|| {
                    for stmt in stmts {
                        writeln!(code, "{}", self.stmt(stmt)?).unwrap();
                    }
                    if let Some(tail) = tail {
                        code.push_str(&self.expr(tail)?);
                    }
                    Some(())
                })();
                self.callables.borrow_mut().truncate(depth);
                body?;
                code.push('}');
                code
            }
            If(c, yes, no) => {
                let other = match no {
                    Some(other) => self.expr(other)?,
                    None => "()".into(),
                };
                format!(
                    "(if ({}) {{ {} }} else {{ {other} }})",
                    self.expr(c)?,
                    self.expr(yes)?
                )
            }
            Field(base, n) => {
                let owner = self.checked.type_at(base.span)?;
                if let Ty::Named(name, _) = owner
                    && name == TUPLE
                {
                    let idx: usize = n.text.parse().ok()?;
                    // The last use of the tuple gives up the element.
                    if self.moved(base) {
                        return Some(format!("({}.{idx})", self.expr(base)?));
                    }
                    format!("(({}).{idx}.clone())", self.expr(base)?)
                } else {
                    // A field of a flat struct, or a column of a Soa (ADR 0109).
                    let idx = slot(owner, &n.text)?;
                    // The last use of the struct gives up the field, and the
                    // last read of a field whose struct lives on moves it out
                    // (ADR 0228).
                    if matches!(owner, Ty::Named(..)) && self.moved(base) {
                        return Some(format!("({}.{idx})", self.expr(base)?));
                    }
                    if let Var(v) = &base.kind
                        && matches!(owner, Ty::Named(..))
                        && self.checked.globals.field_moves.contains(&v.span)
                        && self.checked.type_at(e.span).is_some_and(takes)
                    {
                        return Some(format!("std::mem::take(&mut {}.{idx})", local(&v.text)));
                    }
                    let base = if let Var(v) = &base.kind {
                        local(&v.text)
                    } else {
                        format!("({})", self.expr(base)?)
                    };
                    format!("({base}.{idx}.clone())")
                }
            }
            DefaultStruct(_, given) => {
                // `S { a: e, .. }` (ADR 0111): the given fields in source
                // order, then each omitted one from its `S@default$f` helper,
                // as the checker's elaboration orders them.
                let Some(Expr {
                    kind: Struct(_, all),
                    ..
                }) = self.checked.rewrite(e)
                else {
                    return None;
                };
                let order = flat(ty)?;
                let mut code = String::from("{");
                for (field, value) in all {
                    let k = order.iter().position(|(f, _)| *f == field.text)?;
                    let value = match given.iter().find(|(g, _)| g.text == field.text) {
                        Some((_, v)) => self.expr(v)?,
                        None => {
                            let Call(helper, _) = &value.kind else {
                                return None;
                            };
                            format!("{}(d+1)", self.function(&helper.text)?)
                        }
                    };
                    write!(code, "let a{k}={value};").unwrap();
                }
                let items: Vec<_> = (0..order.len()).map(|k| format!("a{k}")).collect();
                write!(code, "({},)}}", items.join(",")).unwrap();
                code
            }
            Struct(_, fields) => self.record(ty, fields)?,
            // `S { f: v, ..base }`: the fields in source order, then the base.
            Update(_, fields, base) => {
                let order = flat(ty)?;
                let mut code = String::from("{");
                let mut slots = vec![];
                for (field, value) in fields {
                    let k = order.iter().position(|(f, _)| *f == field.text)?;
                    write!(code, "let a{k}={};", self.expr(value)?).unwrap();
                    slots.push(k);
                }
                write!(code, "let mut b={};", self.expr(base)?).unwrap();
                for k in slots {
                    write!(code, "b.{k}=a{k};").unwrap();
                }
                code.push_str("b}");
                code
            }
            // Every loop has a Rust label, so `break` inside a match block
            // still names its loop (ADR 0217). `while let` is a loop around
            // a match whose other arm breaks.
            While(c, spec, body) if spec.decreases.is_none() && spec.invariants.is_empty() => {
                self.loops.set(true);
                let cond = self.expr(c)?;
                let (label, body) = self.in_loop(spec, || self.expr(body))?;
                if spec.form == LoopForm::Loop {
                    format!("({label}: loop {{let _={body};}})")
                } else {
                    format!("{{{label}: while ({cond}){{let _={body};}}}}")
                }
            }
            For(p, items, spec, body) if plain(spec) => {
                self.loops.set(true);
                // A destructuring pattern binds from each item in turn.
                let (name, binds) = match &p.kind {
                    PatKind::Bind(n) if n.text != "_" => {
                        (format!("mut {}", local(&n.text)), String::new())
                    }
                    PatKind::Bind(_) | PatKind::Wild => ("_".into(), String::new()),
                    _ => {
                        let item = match self.checked.type_at(items.span)? {
                            Ty::Iterator(t) | Ty::Array(t) | Ty::Sized(t, _) | Ty::Soa(t) => t,
                            _ => return None,
                        };
                        let mut binds = String::new();
                        self.binds(p, item, "(&_it)", &mut binds)?;
                        ("_it".into(), binds)
                    }
                };
                let (head, iter) = if let Binary(op, a, b) = &items.kind
                    && matches!(op.as_str(), "..<" | "..=")
                {
                    let range = if op == "..<" { ".." } else { "..=" };
                    (
                        String::new(),
                        format!("({}){range}({})", self.expr(a)?, self.expr(b)?),
                    )
                } else if let Some(Ty::Soa(item)) = self.checked.type_at(items.span) {
                    // Rows are reassembled one at a time (ADR 0109).
                    (
                        format!("let _s={};", self.expr(items)?),
                        format!("(0.._s.0.len()).map(|_j|{})", soa_row(item, "_s", "_j")?),
                    )
                } else if let Some(Ty::Iterator(_)) = self.checked.type_at(items.span) {
                    let pipe = self.pipe(items, &at)?;
                    (pipe.setup, pipe.iter)
                } else {
                    (
                        format!("let _xs={};", self.expr(items)?),
                        "_xs.iter().cloned()".into(),
                    )
                };
                let (label, body) = self.in_loop(spec, || self.expr(body))?;
                format!("{{{head}{label}: for {name} in {iter} {{{binds}let _={body};}}}}")
            }
            Unary(op, x) if op == "-" && matches!(ty, Ty::Array(_) | Ty::Sized(..)) => {
                let negate = match element(ty)? {
                    Ty::F64 => "-x".to_owned(),
                    Ty::Int => format!("integer(x.checked_neg(),{at})"),
                    _ => return None,
                };
                format!(
                    "{{let v={};Rc::new(v.iter().map(|&x|{negate}).collect::<Vec<_>>())}}",
                    self.expr(x)?
                )
            }
            // `Quantity[F64, U](x)` (ADR 0156).
            Construct(shiki_syntax::Numeric::Quantity(_), x, false) => {
                unit(ty)?;
                self.expr(x)?
            }
            // As the runtime scales a quantity by -1.
            Unary(op, x) if op == "-" && unit(ty).is_some() => {
                format!("(({}) * -1.0)", self.expr(x)?)
            }
            Unary(op, x) if op == "-" && ty == &Ty::Int => {
                format!("integer(({}).checked_neg(), {at})", self.expr(x)?)
            }
            Unary(op, x) if op == "-" && ty == &Ty::F64 => {
                format!("f64::from_bits(({}).to_bits()^(1u64<<63))", self.expr(x)?)
            }
            Unary(op, x) if matches!(op.as_str(), "-" | "!") => {
                format!("({op}({}))", self.expr(x)?)
            }
            // Rust spells the bitwise complement of an integer `!`.
            Unary(op, x) if op == "~" && ty == &Ty::Int => format!("(!({}))", self.expr(x)?),
            Binary(op, a, b)
                if let (Some(l), Some(r)) =
                    (self.checked.type_at(a.span), self.checked.type_at(b.span))
                    && !matches!(op.as_str(), "==" | "!=")
                    && (element(l).is_some() || element(r).is_some()) =>
            {
                elementwise(l, r, op, &self.expr(a)?, &self.expr(b)?, e.span)?
            }
            Binary(op, a, b) => binary(ty, op, &self.expr(a)?, &self.expr(b)?, e.span)?,
            Array(items) => {
                let elements = items
                    .iter()
                    .map(|x| self.expr(x))
                    .collect::<Option<Vec<_>>>()?;
                let array = format!("{{let a:{rust}=Rc::new(vec![{}]);a}}", elements.join(","));
                // A use of an array const is built once per thread (ADR 0168);
                // updates copy the shared vector first (Rc::make_mut).
                if self.checked.program.constant_arrays.contains(&e.span) {
                    format!(
                        "{{thread_local!(static K:std::cell::OnceCell<{rust}>=const{{std::cell::OnceCell::new()}});K.with(|k|k.get_or_init(||{array}).clone())}}"
                    )
                } else {
                    array
                }
            }
            Index(a, i) if let Some(Ty::Soa(item)) = self.checked.type_at(a.span) => {
                let base = if let Var(n) = &a.kind
                    && pure_except(i, None)
                {
                    local(&n.text)
                } else {
                    self.expr(a)?
                };
                format!(
                    "{{let s=&({base});let j=offset({},s.0.len(),{});{}}}",
                    self.expr(i)?,
                    location(i.span),
                    soa_row(item, "s", "j")?
                )
            }
            Index(a, i) => {
                // Borrow only across a pure index. A block can replace the
                // base while computing the index, requiring the old snapshot.
                // A moved base is read after its index (ADR 0105), which
                // then cannot assign, so it is borrowed as well.
                let base = if let Var(n) = &a.kind
                    && (pure_except(i, None) || crate::uniqueness::late_base(a, i) && self.moved(a))
                {
                    local(&n.text)
                } else {
                    self.expr(a)?
                };
                format!("read(&({base}), {}, {})", self.expr(i)?, location(i.span))
            }
            // A method of an impl block, called like a function with the
            // receiver first (ADR 0217).
            Method(a, name, args)
                if let Some(id) = self.method(self.checked.type_at(a.span)?, &name.text) =>
            {
                // A moved receiver is read after its arguments (ADR 0105).
                if crate::uniqueness::late_receiver(a, args) && self.moved(a) {
                    let k = self.fresh();
                    let mut code = String::from("{");
                    for (i, arg) in args.iter().enumerate() {
                        write!(code, "let q{k}_{i}={};", self.argument(arg)?).unwrap();
                    }
                    write!(code, "{id}(d+1,{}", self.expr(a)?).unwrap();
                    for i in 0..args.len() {
                        write!(code, ",q{k}_{i}").unwrap();
                    }
                    code.push_str(")}");
                    return Some(code);
                }
                let mut code = format!("{id}(d+1,{}", self.expr(a)?);
                for arg in args {
                    write!(code, ",{}", self.argument(arg)?).unwrap();
                }
                code.push(')');
                code
            }
            Method(a, name, args)
                if matches!(self.checked.type_at(a.span), Some(Ty::Sized(..))) =>
            {
                self.vector_method(a, &name.text, args, &at)?
            }
            Method(a, name, args)
                if matches!(
                    self.checked.type_at(a.span),
                    Some(Ty::Option(_) | Ty::Result(..))
                ) =>
            {
                self.combinator(a, &name.text, args, &rust, &at)?
            }
            Method(a, name, args) if args.is_empty() => {
                let receiver = self.checked.type_at(a.span)?;
                match (name.text.as_str(), receiver) {
                    ("collect", Ty::Iterator(_)) => self
                        .collect(a, &rust, &at)
                        .or_else(|| self.consume(e, &rust, &at))?,
                    ("count" | "sum" | "product", Ty::Iterator(_)) => {
                        self.consume(e, &rust, &at)?
                    }
                    // operations.rs: Int, Char and Bool sort by value, F64
                    // with NaNs last, and String by its bytes.
                    ("sorted", Ty::Array(item)) => {
                        let sort = match **item {
                            Ty::Int | Ty::Char | Ty::Bool => "sort_unstable()",
                            Ty::String => "sort()",
                            Ty::F64 => "sort_by(|a,b|cmp_f64(*a,*b))",
                            _ => return None,
                        };
                        format!(
                            "{{let xs={};let mut v=xs.to_vec();v.{sort};let v:{rust}=Rc::new(v);v}}",
                            self.receiver(a)?
                        )
                    }
                    ("trim" | "trim_start" | "trim_end", Ty::String) => {
                        format!("({}).{}().to_owned()", self.expr(a)?, name.text)
                    }
                    ("is_empty", Ty::String) => format!("({}).is_empty()", self.expr(a)?),
                    // operations.rs, string_method: Rust's own parsers.
                    ("to_int", Ty::String) => format!("({}).parse::<i64>().ok()", self.expr(a)?),
                    ("to_f64", Ty::String) => format!(
                        "({}).parse::<f64>().ok().filter(|x|x.is_finite())",
                        self.expr(a)?
                    ),
                    ("lines", Ty::String) => format!(
                        "{{let s={};let lines:{rust}=Rc::new(s.lines().map(String::from).collect());lines}}",
                        self.expr(a)?
                    ),
                    ("to_f64", Ty::Int) => format!("(({}) as f64)", self.expr(a)?),
                    ("to_string", Ty::Int | Ty::F64 | Ty::Bool | Ty::Char) => {
                        format!("({}).to_string()", self.expr(a)?)
                    }
                    ("abs", Ty::Int) => {
                        format!("integer(({}).checked_abs(), {at})", self.expr(a)?)
                    }
                    (
                        "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros",
                        Ty::Int,
                    ) => {
                        format!("(({}).{}() as i64)", self.expr(a)?, name.text)
                    }
                    ("swap_bytes", Ty::Int) => format!("({}).swap_bytes()", self.expr(a)?),
                    (
                        "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh"
                        | "exp" | "log2" | "log10",
                        Ty::F64,
                    ) => {
                        // Shared transcendental implementation (ADR 0135).
                        format!("fmath::{}({})", name.text, self.expr(a)?)
                    }
                    ("ln", Ty::F64) => format!("fmath::log({})", self.expr(a)?),
                    ("value", q) if unit(q).is_some() => self.expr(a)?,
                    ("abs" | "sqrt" | "is_finite", q) if unit(q).is_some() => {
                        format!("({}).{}()", self.expr(a)?, name.text)
                    }
                    (
                        "abs" | "sqrt" | "round" | "floor" | "ceil" | "trunc" | "signum"
                        | "is_finite",
                        Ty::F64,
                    ) => {
                        format!("({}).{}()", self.expr(a)?, name.text)
                    }
                    ("len" | "is_empty" | "to_array", Ty::Soa(item)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            format!("({})", self.expr(a)?)
                        };
                        match name.text.as_str() {
                            "len" => format!("({base}.0.len() as i64)"),
                            "is_empty" => format!("{base}.0.is_empty()"),
                            _ => format!(
                                "{{let s=&{base};let rows:{rust}=Rc::new((0..s.0.len()).map(|j|{}).collect());rows}}",
                                soa_row(item, "s", "j")?
                            ),
                        }
                    }
                    ("len" | "is_empty", Ty::Map(..) | Ty::Set(_)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            self.expr(a)?
                        };
                        if name.text == "len" {
                            format!("(({base}).len() as i64)")
                        } else {
                            format!("({base}).is_empty()")
                        }
                    }
                    ("len", Ty::Array(_)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            self.expr(a)?
                        };
                        format!("(({base}).len() as i64)")
                    }
                    ("is_empty", Ty::Array(_)) => {
                        let base = if let Var(n) = &a.kind {
                            local(&n.text)
                        } else {
                            self.expr(a)?
                        };
                        format!("({base}).is_empty()")
                    }
                    _ => return None,
                }
            }
            Method(a, name, args) if is_bulk(self.checked.type_at(a.span)?, &name.text) => {
                // Receiver first, then each argument, as every other target.
                let mut code = format!("{{let a={};", self.receiver(a)?);
                for (i, arg) in args.iter().enumerate() {
                    write!(code, "let x{i}={};", self.expr(arg)?).unwrap();
                }
                let call = match name.text.as_str() {
                    op @ ("add" | "sub" | "mul" | "div") => {
                        format!("bulk::zip(&a[..],&x0[..],{op:?},|x|x)")
                    }
                    "scale" => "Ok(bulk::scale(&a[..],x0,|x|x))".into(),
                    "add_scaled" => "bulk::add_scaled(&a[..],x0,&x1[..],|x|x)".into(),
                    "shift" => "Ok(bulk::shift(&a[..],x0,x1,|x|x))".into(),
                    "shift2d" => "bulk::shift2d(&a[..],x0,x1,x2,x3,|x|x)".into(),
                    "roll2d" => "bulk::roll2d(&a[..],x0,x1,x2,|x|x)".into(),
                    "stencil2d" => "bulk::stencil2d(&a[..],x0,&x1[..],x2,|x|x)".into(),
                    _ => "bulk::select(&a[..],&x0[..],&x1[..],|x|x)".into(),
                };
                write!(code, "bulk_ok({call},{at})}}").unwrap();
                code
            }
            Method(_, name, args) if args.len() == 2 && name.text == "fold" => {
                self.consume(e, &rust, &at)?
            }
            Method(a, name, args)
                if args.len() == 2 && matches!(self.checked.type_at(a.span), Some(Ty::Map(..))) =>
            {
                match name.text.as_str() {
                    "insert" => self.update(a, args, "insert(x0,x1)")?,
                    "update" => self.upsert(a, args, &at)?,
                    "get_or" => format!(
                        "{{let m={};let k={};let y={};m.get(&k).cloned().unwrap_or(y)}}",
                        self.lookup(a, args)?,
                        self.expr(&args[0])?,
                        self.expr(&args[1])?
                    ),
                    _ => return None,
                }
            }
            Method(a, name, args)
                if args.len() == 3
                    && name.text == "upsert"
                    && matches!(self.checked.type_at(a.span), Some(Ty::Map(..))) =>
            {
                self.upsert(a, args, &at)?
            }
            Method(a, name, args) if args.len() == 1 => {
                let receiver = self.checked.type_at(a.span)?;
                match (name.text.as_str(), receiver) {
                    ("min", q) if unit(q).is_some() => format!(
                        "{{let x={};let y={};if x.is_nan()||y<x{{y}}else{{x}}}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    ("max", q) if unit(q).is_some() => format!(
                        "{{let x={};let y={};if x.is_nan()||y>x{{y}}else{{x}}}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    ("min", Ty::F64) => format!(
                        "{{let x={};let y={};if x.is_nan()||y<x{{y}}else{{x}}}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    ("max", Ty::F64) => format!(
                        "{{let x={};let y={};if x.is_nan()||y>x{{y}}else{{x}}}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    // Modular counts, as shiki_syntax::bit_method.
                    ("rotate_left" | "rotate_right", Ty::Int) => format!(
                        "({}).{}(({}).rem_euclid(64) as u32)",
                        self.expr(a)?,
                        name.text,
                        self.expr(&args[0])?
                    ),
                    ("bit", Ty::Int) => format!(
                        "{{let x={};let i={};if !(0..64).contains(&i){{trap({at},\"SHK-R001\",\"bit index out of range\")}}(x>>i)&1==1}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    // operations.rs: a zero divisor traps before overflow.
                    ("rem_euclid" | "div_euclid", Ty::Int) => format!(
                        "{{let x={};let y={};if y==0{{trap({at},\"SHK-R002\",\"division by zero\")}}integer(x.checked_{}(y),{at})}}",
                        self.expr(a)?,
                        self.expr(&args[0])?,
                        name.text
                    ),
                    ("min" | "max", Ty::Int) => format!(
                        "({}).{}({})",
                        self.expr(a)?,
                        name.text,
                        self.expr(&args[0])?
                    ),
                    ("pow", Ty::F64) => {
                        format!("fmath::pow({},{})", self.expr(a)?, self.expr(&args[0])?)
                    }
                    ("atan2" | "hypot", Ty::F64) => format!(
                        "fmath::{}({},{})",
                        name.text,
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    ("get", Ty::Map(..)) => format!(
                        "{{let m={};let k={};m.get(&k).cloned()}}",
                        self.lookup(a, args)?,
                        self.expr(&args[0])?
                    ),
                    ("contains_key", Ty::Map(..)) | ("contains", Ty::Set(_)) => format!(
                        "{{let m={};let k={};m.{}(&k)}}",
                        self.lookup(a, args)?,
                        self.expr(&args[0])?,
                        name.text
                    ),
                    ("insert", Ty::Set(_)) => self.update(a, args, "insert(x0)")?,
                    ("remove", Ty::Map(..) | Ty::Set(_)) => self.update(a, args, "remove(&x0)")?,
                    ("contains" | "starts_with" | "ends_with", Ty::String) => format!(
                        "{{let s={};let p={};s.{}(p.as_str())}}",
                        self.expr(a)?,
                        self.expr(&args[0])?,
                        name.text
                    ),
                    ("split", Ty::String) => format!(
                        "{{let s={};let p={};let parts:{rust}=Rc::new(s.split(p.as_str()).map(String::from).collect());parts}}",
                        self.expr(a)?,
                        self.expr(&args[0])?
                    ),
                    // Strings join as they are, other scalars as println
                    // shows them (operations.rs).
                    ("join", Ty::Array(item)) if printable(item) => format!(
                        "{{let xs={};let sep={};let mut out=String::new();for (i,x) in xs.iter().enumerate(){{if i>0{{out.push_str(&sep);}}{}}}out}}",
                        self.receiver(a)?,
                        self.expr(&args[0])?,
                        if **item == Ty::String {
                            "out.push_str(x);"
                        } else {
                            "out.push_str(&x.to_string());"
                        }
                    ),
                    ("any" | "all" | "for_each", Ty::Iterator(_)) => self.consume(e, &rust, &at)?,
                    ("push", Ty::Soa(item)) => format!(
                        "{{let mut s={};let r={};{}s}}",
                        self.expr(a)?,
                        self.expr(&args[0])?,
                        soa_push(item, "s", "r")?
                    ),
                    ("push", Ty::Array(_)) => self.grow(a, &args[0], "push(x)")?,
                    // operations.rs: receiver first, then the count; a
                    // negative count traps, a large one saturates at len.
                    ("take" | "skip", Ty::Array(_)) => format!(
                        "{{let xs={};let n={};if n<0{{trap({at},\"SHK-R007\",\"invalid {} count\")}}let n=usize::try_from(n).unwrap_or(usize::MAX).min(xs.len());Rc::new(xs[{}].to_vec())}}",
                        self.receiver(a)?,
                        self.expr(&args[0])?,
                        name.text,
                        if name.text == "take" { "..n" } else { "n.." }
                    ),
                    ("concat" | "extend", Ty::Array(_)) => {
                        self.grow(a, &args[0], "extend_from_slice(&x)")?
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// Methods of `Vector[T, N]` (ADR 0107), with the interpreter's order:
    /// sums start from the first element and run left to right.
    fn vector_method(&self, a: &Expr, name: &str, args: &[Expr], at: &str) -> Option<String> {
        let receiver = self.checked.type_at(a.span)?;
        let item = element(receiver)?;
        let v = self.expr(a)?;
        Some(match (name, item) {
            ("len", _) => format!("(({v}).len() as i64)"),
            ("to_array", _) => v,
            ("sum", Ty::F64) => {
                format!("{{let v={v};let mut s=v[0];for x in &v[1..]{{s=s+x;}}s}}")
            }
            ("dot", Ty::F64) => format!(
                "{{let a={v};let b={};bulk::dot(&a[..],&b[..]).unwrap_or_else(|m|trap({at},\"SHK-R007\",m))}}",
                self.expr(&args[0])?
            ),
            ("norm", Ty::F64) => format!(
                "{{let a={v};bulk::dot(&a[..],&a[..]).unwrap_or_else(|m|trap({at},\"SHK-R007\",m)).sqrt()}}"
            ),
            _ => return None,
        })
    }

    /// Whether `e` reads a local at its last use, which moves the value
    /// (ADR 0105): an array, string, map, set, option, struct or tuple, as
    /// [`takes`] allows. A scalar is copied.
    fn moved(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n) if self.checked.globals.moves.contains(&n.span))
            && self.checked.type_at(e.span).is_some_and(takes)
    }

    /// A struct literal of the flat struct `ty`: the fields run in source
    /// order, and the tuple is in field order.
    fn record(&self, ty: &Ty, fields: &[(Name, Expr)]) -> Option<String> {
        let order = flat(ty)?;
        let mut code = String::from("{");
        for (field, value) in fields {
            let k = order.iter().position(|(f, _)| *f == field.text)?;
            write!(code, "let a{k}={};", self.expr(value)?).unwrap();
        }
        let items: Vec<_> = (0..order.len()).map(|k| format!("a{k}")).collect();
        write!(code, "({},)}}", items.join(",")).unwrap();
        Some(code)
    }

    /// `let o=..;let x0=..;` for a method call: the receiver, then the
    /// arguments, as the interpreter evaluates them. A moved receiver whose
    /// last use follows arguments that cannot assign is read after them,
    /// as the analysis assumed (ADR 0105). Function arguments are borrowed
    /// closures, called as `x0(d+1,at,..)`.
    fn operands(&self, a: &Expr, args: &[Expr]) -> Option<String> {
        let receiver = format!("let o={};", self.expr(a)?);
        let late = crate::uniqueness::late_receiver(a, args) && self.moved(a);
        let mut code = if late {
            String::new()
        } else {
            receiver.clone()
        };
        for (i, arg) in args.iter().enumerate() {
            write!(code, "let x{i}={};", self.argument(arg)?).unwrap();
        }
        if late {
            code.push_str(&receiver);
        }
        Some(code)
    }

    /// The methods of `Option` and `Result` (operations.rs): a callback runs
    /// at most once, with the call's position for its depth check, as
    /// `Vm::apply`; a failed `unwrap`, `unwrap_err` or `expect` traps with
    /// the interpreter's message.
    fn combinator(
        &self,
        a: &Expr,
        name: &str,
        args: &[Expr],
        rust: &str,
        at: &str,
    ) -> Option<String> {
        let receiver = self.checked.type_at(a.span)?;
        let option = matches!(receiver, Ty::Option(_));
        // The success and failure arms, and the failure rebuilt.
        let (yes, no, keep) = if option {
            ("Some(x)", "None", "None")
        } else {
            ("Ok(x)", "Err(e)", "Err(e)")
        };
        let success = if option { "Some" } else { "Ok" };
        // A failure with its payload, if any, for a callback.
        let failure = if option { "" } else { ",e" };
        let body = match (name, args.len(), option) {
            ("is_some" | "is_none", 0, true) | ("is_ok" | "is_err" | "ok" | "err", 0, false) => {
                format!("o.{name}()")
            }
            // `called unwrap on None`, or on the `Err` shown as println
            // shows it, cut like an assertion operand.
            ("unwrap", 0, true) => {
                format!(
                    "match o {{Some(x)=>x,None=>trap({at},\"SHK-R003\",\"called unwrap on None\")}}"
                )
            }
            ("unwrap", 0, false) => format!(
                "match o {{Ok(x)=>x,r=>trap({at},\"SHK-R003\",format_args!(\"called unwrap on {{}}\",cut({})))}}",
                shown(receiver, "r")?
            ),
            ("unwrap_err", 0, false) => format!(
                "match o {{Err(e)=>e,r=>trap({at},\"SHK-R003\",format_args!(\"called unwrap_err on {{}}\",cut({})))}}",
                shown(receiver, "r")?
            ),
            ("unwrap_or", 1, _) => format!("match o {{{yes}=>x,_=>x0}}"),
            ("expect", 1, _) => format!("match o {{{yes}=>x,_=>trap({at},\"SHK-R003\",x0)}}"),
            ("ok_or", 1, true) => "match o {Some(x)=>Ok(x),None=>Err(x0)}".into(),
            ("ok_or_else", 1, true) => {
                format!("match o {{Some(x)=>Ok(x),None=>Err(x0(d+1,{at}))}}")
            }
            ("or", 1, true) => "match o {Some(x)=>Some(x),None=>x0}".into(),
            ("map", 1, _) => format!("match o {{{yes}=>{success}(x0(d+1,{at},x)),{no}=>{keep}}}"),
            ("map_err", 1, false) => {
                format!("match o {{Ok(x)=>Ok(x),Err(e)=>Err(x0(d+1,{at},e))}}")
            }
            ("and_then", 1, _) => format!("match o {{{yes}=>x0(d+1,{at},x),{no}=>{keep}}}"),
            ("filter", 1, true) => format!(
                "match o {{Some(x)=>if x0(d+1,{at},x.clone()){{Some(x)}}else{{None}},None=>None}}"
            ),
            ("unwrap_or_else", 1, _) => {
                format!("match o {{{yes}=>x,{no}=>x0(d+1,{at}{failure})}}")
            }
            ("or_else", 1, _) => {
                format!("match o {{{yes}=>{success}(x),{no}=>x0(d+1,{at}{failure})}}")
            }
            ("is_some_and", 1, true) | ("is_ok_and", 1, false) => {
                format!("match o {{{yes}=>x0(d+1,{at},x),_=>false}}")
            }
            ("is_err_and", 1, false) => format!("match o {{Err(e)=>x0(d+1,{at},e),_=>false}}"),
            ("map_or", 2, _) => format!("match o {{{yes}=>x1(d+1,{at},x),_=>x0}}"),
            _ => return None,
        };
        Some(format!(
            "{{{}let r:{rust}={body};r}}",
            self.operands(a, args)?
        ))
    }

    /// A receiver evaluated before its arguments. Its last use follows
    /// arguments that cannot assign (ADR 0105), so it is shared, not moved.
    fn receiver(&self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Var(n) if self.moved(e) => Some(format!("{}.clone()", local(&n.text))),
            _ => self.expr(e),
        }
    }

    /// A map or set receiver that a query only reads: a variable is
    /// borrowed, not moved or shared. Arguments that may assign it see a
    /// snapshot taken before them, as the interpreter evaluates the
    /// receiver first.
    fn lookup(&self, e: &Expr, args: &[Expr]) -> Option<String> {
        match &e.kind {
            ExprKind::Var(n) if !crate::uniqueness::late_receiver(e, args) => {
                Some(format!("{}.clone()", local(&n.text)))
            }
            ExprKind::Var(n) if !self.moved(e) => Some(format!("&{}", local(&n.text))),
            _ => self.expr(e),
        }
    }

    /// `m.insert(k, v)`, `s.insert(x)` and `remove`: a map or set updated
    /// in place when uniquely owned, like [`Self::grow`]. `call` names the
    /// arguments `x0`, `x1`.
    fn update(&self, receiver: &Expr, args: &[Expr], call: &str) -> Option<String> {
        let base = self.expr(receiver)?;
        let mut lets = String::new();
        for (i, arg) in args.iter().enumerate() {
            write!(lets, "let x{i}={};", self.expr(arg)?).unwrap();
        }
        Some(
            if crate::uniqueness::late_receiver(receiver, args) && self.moved(receiver) {
                format!("{{{lets}let mut out={base};Rc::make_mut(&mut out).{call};out}}")
            } else {
                format!("{{let mut out={base};{lets}Rc::make_mut(&mut out).{call};out}}")
            },
        )
    }

    /// `m.update(k, f)` and `m.upsert(k, default, f)`: `f` maps the current
    /// value, the default is inserted as is, and a missing key leaves
    /// `update` unchanged. Callback traps report the call at `at`, like the
    /// interpreter. The map is updated in place when uniquely owned.
    fn upsert(&self, receiver: &Expr, args: &[Expr], at: &str) -> Option<String> {
        let (key, f) = (&args[0], &args[args.len() - 1]);
        let default = (args.len() == 3).then(|| &args[1]);
        let base = self.expr(receiver)?;
        let mut lets = format!("let x0={};", self.expr(key)?);
        if let Some(default) = default {
            write!(lets, "let x1={};", self.expr(default)?).unwrap();
        }
        let c = self.callback(&mut lets, f)?;
        let missing = if default.is_some() {
            "Some(x1)"
        } else {
            "None"
        };
        let call = format!(
            "let v=match out.get(&x0){{Some(v)=>Some({c}(d+1,{at},v.clone())),None=>{missing}}};\
             if let Some(v)=v{{Rc::make_mut(&mut out).insert(x0,v);}}out}}"
        );
        Some(
            if crate::uniqueness::late_receiver(receiver, args) && self.moved(receiver) {
                format!("{{{lets}let mut out={base};{call}")
            } else {
                format!("{{let mut out={base};{lets}{call}")
            },
        )
    }

    /// `xs.push(x)` or `xs.concat(ys)`: the receiver's storage is reused
    /// when it is uniquely owned, as after a move (ADR 0105). A moved
    /// variable receiver is read after the argument, as in the interpreter.
    fn grow(&self, receiver: &Expr, arg: &Expr, update: &str) -> Option<String> {
        let (base, x) = (self.expr(receiver)?, self.expr(arg)?);
        Some(
            if crate::uniqueness::late_receiver(receiver, std::slice::from_ref(arg))
                && self.moved(receiver)
            {
                format!("{{let x={x};let mut out={base};Rc::make_mut(&mut out).{update};out}}")
            } else {
                format!("{{let mut out={base};let x={x};Rc::make_mut(&mut out).{update};out}}")
            },
        )
    }

    // A range immediately mapped and collected has a single traversal.
    // Materialize directly into Vec<T>, preserving callback order and
    // avoiding an exact-size reservation on an untrusted integer range.
    fn collect(&self, e: &Expr, rust: &str, at: &str) -> Option<String> {
        use ExprKind::*;
        let Method(range, name, callbacks) = &e.kind else {
            return None;
        };
        let [callback] = callbacks.as_slice() else {
            return None;
        };
        let Closure(c) = &callback.kind else {
            return None;
        };
        let [(param, _)] = c.params.as_slice() else {
            return None;
        };
        let Binary(op, lo, hi) = &range.kind else {
            return None;
        };
        if name.text != "map" || !c.effects.is_empty() {
            return None;
        }
        let op = match op.as_str() {
            "..<" => "..",
            "..=" => "..=",
            _ => return None,
        };
        self.loops.set(true);
        let (lo, hi) = (self.expr(lo)?, self.expr(hi)?);
        // The callback stays a closure: a `return` or `?` in its body leaves
        // the callback, not the enclosing function, and no loop label of the
        // enclosing function reaches it.
        let labels = self.labels.take();
        let body = self.expr(&c.body);
        *self.labels.borrow_mut() = labels;
        Some(format!(
            "{{let mut items=Vec::new();for {} in ({lo}){op}({hi}){{let d=d+1;enter(d,{at});items.push((||{})());}}let items:{rust}=Rc::new(items);items}}",
            local(&param.text),
            body?
        ))
    }

    /// `format` with a literal template whose fields are `{}` or a precision
    /// (`{:.6f}`, `{:.3e}`): the runtime's basics::format, unrolled. Widths
    /// and other forms keep the full runtime.
    fn format(&self, args: &[Expr], at: &str) -> Option<String> {
        let (template, values) = args.split_first()?;
        let ExprKind::Lit(Literal::String(template)) = &template.kind else {
            return None;
        };
        // Shiki evaluates every argument before it begins rendering fields.
        let mut code = String::from("{");
        for (i, value) in values.iter().enumerate() {
            write!(code, "let arg{i}={};", self.expr(value)?).unwrap();
        }
        code.push_str("let mut s=String::new();");
        let mut rest = template.as_str();
        let mut values = values.iter().enumerate();
        while let Some(index) = rest.find(['{', '}']) {
            write!(code, "append(&mut s,{:?},{at});", &rest[..index]).unwrap();
            rest = &rest[index..];
            if rest.starts_with("{{") || rest.starts_with("}}") {
                write!(code, "append(&mut s,{:?},{at});", &rest[..1]).unwrap();
                rest = &rest[2..];
                continue;
            }
            let (item, next) = rest.strip_prefix('{')?.split_once('}')?;
            rest = next;
            let (i, value) = values.next()?;
            let ty = self.checked.type_at(value.span)?;
            let value = format!("arg{i}");
            if item.is_empty() {
                write!(code, "append(&mut s,&{},{at});", shown(ty, &value)?).unwrap();
                continue;
            }
            let spec = item.strip_prefix(":.")?;
            let (digits, mode) = match spec.as_bytes().last()? {
                b'f' | b'e' | b'E' => (&spec[..spec.len() - 1], spec.as_bytes()[spec.len() - 1]),
                _ => (spec, b'f'),
            };
            let n: usize = digits.parse().ok()?;
            if ty != &Ty::F64 || n > 18 || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            write!(code, "append(&mut s,&fixed({value},{n},{mode},{at}),{at});").unwrap();
        }
        if values.next().is_some() {
            return None;
        }
        write!(code, "append(&mut s,{rest:?},{at});s}}").unwrap();
        Some(code)
    }

    fn stmt(&self, stmt: &Statement) -> Option<String> {
        let code = self.statement(stmt);
        if code.is_none() {
            let (span, what) = match stmt {
                Statement::Bind(p, _, _) => (p.span, "this destructuring pattern"),
                Statement::Assign(name, path, ..) if Place::element(path).is_none() => {
                    (name.span, "a field or nested element assignment")
                }
                Statement::Let { name, .. } | Statement::Assign(name, ..) => {
                    (name.span, "this binding")
                }
                Statement::Assert(e) | Statement::Discard(e) => (e.span, "this statement"),
            };
            return self.miss(span, what);
        }
        code
    }

    fn statement(&self, stmt: &Statement) -> Option<String> {
        Some(match stmt {
            // `let (a, b) = pair` and other irrefutable patterns bind the
            // parts of the value.
            // A single name binds the value itself: a `mut` parameter
            // keeps its caller's storage (ADR 0105).
            Statement::Bind(
                Pattern {
                    kind: PatKind::Bind(n),
                    ..
                },
                _,
                value,
            ) if n.text != "_"
                && self
                    .checked
                    .type_at(value.span)
                    .is_some_and(|ty| !matches!(ty, Ty::Function(..)) && repr(ty).is_some())
                && !self.is_callable(&n.text) =>
            {
                let ty = self.checked.type_at(value.span)?;
                format!(
                    "let mut {}{}={};",
                    local(&n.text),
                    annotation(ty),
                    self.expr(value)?
                )
            }
            Statement::Bind(pattern, _, value) => {
                let ty = self.checked.type_at(value.span)?;
                let k = self.fresh();
                let mut code = format!("let p{k}{}={};", annotation(ty), self.expr(value)?);
                self.binds(pattern, ty, &format!("(&p{k})"), &mut code)?;
                code
            }
            Statement::Let { name, value, .. } if name.text == "_" => {
                format!("let _={};", self.expr(value)?)
            }
            Statement::Let { name, value, .. } => {
                let ty = match self.checked.type_at(value.span) {
                    Some(Ty::Never) | None => self.checked.type_at(name.span),
                    other => other,
                };
                let code = format!(
                    "let mut {}{}={};",
                    local(&name.text),
                    ty.map_or(String::new(), annotation),
                    self.expr(value)?
                );
                if matches!(self.checked.type_at(value.span), Some(Ty::Function(..))) {
                    // A local closure must not hide a function of the same name.
                    if self.functions.contains_key(name.text.as_str()) {
                        return None;
                    }
                    self.callables.borrow_mut().push(name.text.clone());
                } else if self.is_callable(&name.text) {
                    // A later value of another type would hide the closure.
                    return None;
                }
                code
            }
            Statement::Discard(e) => format!("let _={};", self.expr(e)?),
            Statement::Assert(e) if self.checked.ghost_clause(e) => String::new(),
            // Failed comparisons show both operands, rendered as println does.
            Statement::Assert(
                e @ Expr {
                    kind: ExprKind::Binary(op, l, r),
                    ..
                },
            ) if crate::value::is_comparison(op)
                && !self
                    .checked
                    .globals
                    .rewrites
                    .contains_key(&(std::ptr::from_ref(e) as usize)) =>
            {
                let plain = |ty: &Ty| match ty {
                    Ty::Array(item) => scalar(item).is_some() && unit(item).is_none(),
                    _ => scalar(ty).is_some() && unit(ty).is_none(),
                };
                let (lt, rt) = (self.checked.type_at(l.span)?, self.checked.type_at(r.span)?);
                let test = binary(&Ty::Bool, op, "lhs", "rhs", e.span)?;
                let at = location(e.span);
                if plain(lt) {
                    format!(
                        "{{let lhs={};let rhs={};if !({test}){{trap({at},\"SHK-R003\",assertion({op:?},&lhs,&rhs))}}}}",
                        self.expr(l)?,
                        self.expr(r)?,
                    )
                } else {
                    // Structs, enums, options and other compound operands
                    // are equal as the runtime's values are, and show as
                    // println shows them, cut like any operand.
                    let quantity = |ty: &Ty| unit(ty).or_else(|| unit(element(ty)?)).is_some();
                    let (Some(left), Some(right)) = (shown(lt, "lhs"), shown(rt, "rhs")) else {
                        return self.miss(e.span, "an assertion comparing compound values");
                    };
                    if quantity(lt) || quantity(rt) {
                        return self.miss(e.span, "an assertion comparing compound values");
                    }
                    format!(
                        "{{let lhs={};let rhs={};if !({test}){{trap({at},\"SHK-R003\",format_args!(\"assertion failed: left {op} right; left: {{}}, right: {{}}\",cut({left}),cut({right})))}}}}",
                        self.expr(l)?,
                        self.expr(r)?,
                    )
                }
            }
            Statement::Assert(e) => format!(
                "if !({}){{trap({},\"SHK-R003\",\"assertion failed\")}}",
                self.expr(e)?,
                location(e.span)
            ),
            // Each Rust closure has its own type: a closure is never reassigned.
            Statement::Assign(_, _, _, rhs)
                if matches!(self.checked.type_at(rhs.span), Some(Ty::Function(..))) =>
            {
                return None;
            }
            Statement::Assign(n, path, op, rhs)
                if !path.is_empty()
                    && (Place::element(path).is_none()
                        || matches!(self.checked.type_at(n.span), Some(Ty::Soa(_)))) =>
            {
                let op = self.checked.assignment_op(n, op);
                self.assign_place(n, path, op, rhs)?
            }
            Statement::Assign(n, path, op, rhs) => {
                let op = self.checked.assignment_op(n, op);
                // Evaluate and check the index before the RHS. A rebind in
                // the RHS can change the length, so recheck before writing.
                // Records and nested arrays are outside the direct subset.
                let index = Place::element(path)?;
                let id = local(&n.text);
                if index.is_none() && op == "=" {
                    if let Some(kind) = crate::eval::self_mutate(n, rhs) {
                        let ty = self.checked.type_at(rhs.span)?;
                        match (kind, ty) {
                            (crate::eval::SelfMut::StringAdd(arg), Ty::String) => {
                                return Some(format!(
                                    "{{let arg={};{id}.push_str(&arg);}}",
                                    self.expr(arg)?
                                ));
                            }
                            (crate::eval::SelfMut::Method("push", args), Ty::Soa(item)) => {
                                return Some(format!(
                                    "{{let r={};{}}}",
                                    self.expr(&args[0])?,
                                    soa_push(item, &id, "r")?
                                ));
                            }
                            (
                                crate::eval::SelfMut::Method(op @ ("insert" | "remove"), args),
                                Ty::Map(..) | Ty::Set(_),
                            ) => {
                                let mut code = String::from("{");
                                for (i, arg) in args.iter().enumerate() {
                                    write!(code, "let x{i}={};", self.expr(arg)?).unwrap();
                                }
                                let call = match (op, args.len()) {
                                    ("insert", 2) => "insert(x0,x1)",
                                    ("insert", _) => "insert(x0)",
                                    _ => "remove(&x0)",
                                };
                                write!(code, "Rc::make_mut(&mut {id}).{call};}}").unwrap();
                                return Some(code);
                            }
                            (crate::eval::SelfMut::Method("push", args), Ty::Array(_)) => {
                                return Some(format!(
                                    "{{let arg={};Rc::make_mut(&mut {id}).push(arg);}}",
                                    self.expr(&args[0])?
                                ));
                            }
                            (
                                crate::eval::SelfMut::Method("concat" | "extend", args),
                                Ty::Array(_),
                            ) => {
                                return Some(format!(
                                    "{{let arg={};Rc::make_mut(&mut {id}).extend_from_slice(&arg);}}",
                                    self.expr(&args[0])?
                                ));
                            }
                            _ => {}
                        }
                    }
                    return Some(format!("{id}={};", self.expr(rhs)?));
                }
                let (before, after) = if let Some(i) = index {
                    let at = location(i.span);
                    // A disjoint RHS lets one checked mutable borrow serve
                    // both the old value and the store. Otherwise keep the
                    // old value and revalidate after possible rebinding.
                    if pure_except(rhs, Some(&n.text)) {
                        let next = if op == "=" {
                            "rhs".to_owned()
                        } else {
                            binary(
                                self.checked.type_at(rhs.span)?,
                                &op[..1],
                                "old",
                                "rhs",
                                n.span,
                            )?
                        };
                        let old = if op == "=" {
                            ""
                        } else {
                            "let old=slot.clone();"
                        };
                        return Some(format!(
                            "{{let i={};let slot=cell(&mut {id},i,{at});{old}let rhs={};*slot={next};}}",
                            self.expr(i)?,
                            self.expr(rhs)?
                        ));
                    }
                    (
                        format!("let i={};let old=read(&{id},i,{at});", self.expr(i)?),
                        format!(
                            "let j=offset(i,{id}.len(),{at}); Rc::make_mut(&mut {id})[j]=next;"
                        ),
                    )
                } else {
                    (format!("let old={id}.clone();"), format!("{id}=next;"))
                };
                let next = if op == "=" {
                    "rhs".into()
                } else if let Some(target) = self.checked.type_at(n.span)
                    && index.is_none()
                    && element(target).is_some()
                {
                    let rhs_ty = self.checked.type_at(rhs.span)?;
                    elementwise(target, rhs_ty, &op[..1], "old", "rhs", n.span)?
                } else {
                    binary(
                        self.checked.type_at(rhs.span)?,
                        &op[..1],
                        "old",
                        "rhs",
                        n.span,
                    )?
                };
                format!(
                    "{{{before}let rhs={};let next={next};{after}}}",
                    self.expr(rhs)?
                )
            }
        })
    }
}

impl Direct<'_> {
    /// Run `f` for the body of a loop with this spec, which `break` and
    /// `continue` then name by its Rust label.
    fn in_loop<T>(&self, spec: &LoopSpec, f: impl FnOnce() -> Option<T>) -> Option<(String, T)> {
        let label = format!("'w{}", self.fresh());
        self.labels
            .borrow_mut()
            .push((spec.label.as_ref().map(|l| l.text.clone()), label.clone()));
        let result = f();
        self.labels.borrow_mut().pop();
        Some((label, result?))
    }

    /// The Rust label of the loop that `break` or `continue` leaves.
    fn target(&self, label: Option<&Name>) -> Option<String> {
        let labels = self.labels.borrow();
        let found = match label {
            None => labels.last(),
            Some(l) => labels
                .iter()
                .rev()
                .find(|(n, _)| n.as_deref() == Some(&l.text)),
        };
        Some(found?.1.clone())
    }

    /// `match`: the arms in order, each tested against the scrutinee in a
    /// labeled block; bindings clone the matched parts (eval.rs,
    /// `matches_pattern`).
    fn matched(&self, value: &Expr, arms: &[Arm]) -> Option<String> {
        let ty = self.checked.type_at(value.span)?;
        let k = self.fresh();
        let mut code = format!(
            "('m{k}: {{let s{k}{}={};",
            annotation(ty),
            self.expr(value)?
        );
        let place = format!("(&s{k})");
        for arm in arms {
            let test = self.test(&arm.pattern, ty, &place)?;
            let mut binds = String::new();
            self.binds(&arm.pattern, ty, &place, &mut binds)?;
            let depth = self.callables.borrow().len();
            let arm_code = (|| {
                let guard = match &arm.guard {
                    Some(g) => Some(self.expr(g)?),
                    None => None,
                };
                let body = self.expr(&arm.body)?;
                Some(match guard {
                    Some(g) => format!("if {test} {{{binds}if {g} {{break 'm{k} {body};}}}}"),
                    None => format!("if {test} {{{binds}break 'm{k} {body};}}"),
                })
            })();
            self.callables.borrow_mut().truncate(depth);
            code.push_str(&arm_code?);
        }
        code.push_str("unreachable!()})");
        Some(code)
    }

    /// Whether the value at `place` (a `&T` expression) matches `p`, without
    /// binding names.
    fn test(&self, p: &Pattern, ty: &Ty, place: &str) -> Option<String> {
        let p = self.checked.pattern_rewrite(p).unwrap_or(p);
        Some(match (&p.kind, ty) {
            (PatKind::Wild | PatKind::Bind(_), _) | (PatKind::Lit(Literal::Unit), Ty::Unit) => {
                "true".into()
            }
            (PatKind::At(_, inner), _) => self.test(inner, ty, place)?,
            (PatKind::Lit(Literal::Int(n)), Ty::Int) => format!("(*{place}=={n}i64)"),
            (PatKind::Lit(Literal::Bool(b)), Ty::Bool) => format!("(*{place}=={b})"),
            (PatKind::Lit(Literal::Char(c)), Ty::Char) => format!("(*{place}=={c:?})"),
            (PatKind::Lit(Literal::String(t)), Ty::String) => format!("({place}.as_str()=={t:?})"),
            (PatKind::Range(..), Ty::Int | Ty::Char) => {
                let (lo, hi, inclusive) = p.kind.range()?;
                let bound = |l: &Literal| match l {
                    Literal::Int(n) => Some(format!("{n}i64")),
                    Literal::Char(c) => Some(format!("{c:?}")),
                    _ => None,
                };
                let op = if inclusive { "..=" } else { ".." };
                format!("({}{op}{}).contains({place})", bound(lo)?, bound(hi)?)
            }
            // Alternatives, in order; a test binds no names.
            (PatKind::Or(alternatives), _) => {
                let tests = alternatives
                    .iter()
                    .map(|a| self.test(a, ty, place))
                    .collect::<Option<Vec<_>>>()?;
                format!("({})", tests.join("||"))
            }
            (PatKind::Variant(n, items), Ty::Named(name, types))
                if n.text == TUPLE && name == TUPLE =>
            {
                let mut tests = vec!["true".to_owned()];
                for (i, (p, t)) in items.iter().zip(types).enumerate() {
                    tests.push(self.test(p, t, &format!("(&({place}).{i})"))?);
                }
                format!("({})", tests.join("&&"))
            }
            (PatKind::Variant(n, items), Ty::Option(t)) => match (tag(&n.text), items.as_slice()) {
                ("None", []) => format!("{place}.is_none()"),
                ("Some", [inner]) => format!(
                    "({place}.is_some()&&{})",
                    self.test(inner, t, &format!("{place}.as_ref().unwrap()"))?
                ),
                _ => return None,
            },
            (PatKind::Variant(n, items), Ty::Result(t, e)) => {
                match (tag(&n.text), items.as_slice()) {
                    ("Ok", [inner]) => format!(
                        "({place}.is_ok()&&{})",
                        self.test(inner, t, &format!("{place}.as_ref().ok().unwrap()"))?
                    ),
                    ("Err", [inner]) => format!(
                        "({place}.is_err()&&{})",
                        self.test(inner, e, &format!("{place}.as_ref().err().unwrap()"))?
                    ),
                    _ => return None,
                }
            }
            // A variant of a direct enum, then its payload patterns in
            // order, each against a reference to its item.
            (PatKind::Variant(n, items), Ty::Named(..))
                if let Some((sum, i)) = variant_of(ty, tag(&n.text)) =>
            {
                let payload = &sum.variants[i].1;
                if items.len() != payload.len() {
                    return None;
                }
                let k = self.fresh();
                let mut binders = vec![];
                let mut tests = vec![];
                for (j, (p, t)) in items.iter().zip(payload).enumerate() {
                    let x = format!("q{k}_{j}");
                    match self.test(p, t, &x)? {
                        test if test == "true" => binders.push("_".to_owned()),
                        test => {
                            binders.push(x);
                            tests.push(test);
                        }
                    }
                }
                let variant = format!("{}::V{i}({})", sum.id, binders.join(","));
                if tests.is_empty() {
                    format!("matches!({place},{variant})")
                } else {
                    format!(
                        "(match {place} {{{variant}=>{},_=>false}})",
                        tests.join("&&")
                    )
                }
            }
            (PatKind::Struct(_, fields, _), Ty::Named(..)) => {
                let all = flat(ty)?;
                let mut tests = vec!["true".to_owned()];
                for (field, p) in fields {
                    let k = all.iter().position(|(f, _)| *f == field.text)?;
                    tests.push(self.test(p, &all[k].1, &format!("(&({place}).{k})"))?);
                }
                format!("({})", tests.join("&&"))
            }
            _ => return None,
        })
    }

    /// `let` statements binding the names of `p`, which matches the value at
    /// `place`, to clones of its parts.
    fn binds(&self, p: &Pattern, ty: &Ty, place: &str, out: &mut String) -> Option<()> {
        let p = self.checked.pattern_rewrite(p).unwrap_or(p);
        match (&p.kind, ty) {
            (PatKind::Bind(n), _) if n.text != "_" => {
                // Functions are never bound by patterns in the direct subset.
                if matches!(ty, Ty::Function(..)) || self.is_callable(&n.text) {
                    return None;
                }
                repr(ty)?;
                write!(out, "let mut {}=({place}).clone();", local(&n.text)).unwrap();
            }
            (PatKind::At(n, inner), _) => {
                self.binds(
                    &Pattern {
                        span: p.span,
                        kind: PatKind::Bind(n.clone()),
                    },
                    ty,
                    place,
                    out,
                )?;
                self.binds(inner, ty, place, out)?;
            }
            // Every alternative binds the same names: those of the first
            // alternative that matches, as eval.rs `matches_pattern`.
            (PatKind::Or(alternatives), _) if !p.bindings().is_empty() => {
                let names: Vec<String> = p.bindings().iter().map(|n| local(&n.text)).collect();
                let mut chain = String::new();
                for alternative in alternatives {
                    let test = self.test(alternative, ty, place)?;
                    let mut binds = String::new();
                    self.binds(alternative, ty, place, &mut binds)?;
                    write!(chain, "if {test} {{{binds}({},)}} else ", names.join(",")).unwrap();
                }
                let targets: Vec<String> = names.iter().map(|n| format!("mut {n}")).collect();
                write!(
                    out,
                    "let ({},)={chain}{{unreachable!()}};",
                    targets.join(",")
                )
                .unwrap();
            }
            (PatKind::Variant(n, items), Ty::Named(name, types))
                if n.text == TUPLE && name == TUPLE =>
            {
                for (i, (p, t)) in items.iter().zip(types).enumerate() {
                    self.binds(p, t, &format!("(&({place}).{i})"), out)?;
                }
            }
            (PatKind::Variant(n, items), Ty::Option(t)) if tag(&n.text) == "Some" => {
                self.binds(&items[0], t, &format!("{place}.as_ref().unwrap()"), out)?;
            }
            (PatKind::Variant(n, items), Ty::Result(t, _)) if tag(&n.text) == "Ok" => {
                self.binds(
                    &items[0],
                    t,
                    &format!("{place}.as_ref().ok().unwrap()"),
                    out,
                )?;
            }
            (PatKind::Variant(n, items), Ty::Result(_, e)) if tag(&n.text) == "Err" => {
                self.binds(
                    &items[0],
                    e,
                    &format!("{place}.as_ref().err().unwrap()"),
                    out,
                )?;
            }
            // Each payload item of the variant that its test matched.
            (PatKind::Variant(n, items), Ty::Named(..))
                if let Some((sum, i)) = variant_of(ty, tag(&n.text)) =>
            {
                let payload = &sum.variants[i].1;
                for (j, (p, t)) in items.iter().zip(payload).enumerate() {
                    if p.bindings().is_empty() {
                        continue;
                    }
                    let binders: Vec<&str> = (0..payload.len())
                        .map(|m| if m == j { "x" } else { "_" })
                        .collect();
                    let item = format!(
                        "(match {place} {{{}::V{i}({})=>x,_=>unreachable!()}})",
                        sum.id,
                        binders.join(",")
                    );
                    self.binds(p, t, &item, out)?;
                }
            }
            (PatKind::Variant(..), _) => {}
            (PatKind::Struct(_, fields, _), Ty::Named(..)) => {
                let all = flat(ty)?;
                for (field, p) in fields {
                    let k = all.iter().position(|(f, _)| *f == field.text)?;
                    self.binds(p, &all[k].1, &format!("(&({place}).{k})"), out)?;
                }
            }
            (
                PatKind::Wild
                | PatKind::Bind(_)
                | PatKind::Lit(_)
                | PatKind::Range(..)
                | PatKind::Or(_),
                _,
            ) => {}
            _ => return None,
        }
        Some(())
    }
}

/// An iterator chain as a Rust iterator (ADR 0217). `setup` binds the
/// receiver, each stage's arguments and callbacks in evaluation order;
/// `iter` runs the stages lazily over owned items, so callbacks run in the
/// interpreter's order (operations.rs, `next_item`). `exact` is the item
/// count as an i128 when no stage calls back or filters (cursor.rs,
/// `exact_len`).
struct Pipe {
    setup: String,
    iter: String,
    exact: Option<String>,
}

impl Direct<'_> {
    fn fresh(&self) -> usize {
        let n = self.fresh.get();
        self.fresh.set(n + 1);
        n
    }

    /// A function-valued argument bound in the setup, called as
    /// `c{k}(d+1,at,..)` like any closure.
    fn callback(&self, setup: &mut String, f: &Expr) -> Option<String> {
        let k = self.fresh();
        let value = self.expr(f)?;
        let value = if matches!(&f.kind, ExprKind::Var(n) if self.is_callable(&n.text)) {
            value
        } else {
            format!("&({value})")
        };
        write!(setup, "let c{k}={value};").unwrap();
        Some(format!("c{k}"))
    }

    /// The iterator chain `e` for a consumer at `at`, whose span the
    /// interpreter reports for traps inside callbacks.
    fn pipe(&self, e: &Expr, at: &str) -> Option<Pipe> {
        use ExprKind::*;
        let item = match self.checked.type_at(e.span)? {
            Ty::Iterator(item) => item,
            _ => return None,
        };
        repr(item)?;
        match &e.kind {
            Binary(op, lo, hi) if matches!(op.as_str(), "..<" | "..=") && **item == Ty::Int => {
                let k = self.fresh();
                let setup = format!("let lo{k}={};let hi{k}={};", self.expr(lo)?, self.expr(hi)?);
                let (iter, len) = if op == "..<" {
                    (
                        format!("(lo{k}..hi{k})"),
                        format!("(hi{k} as i128-lo{k} as i128).max(0)"),
                    )
                } else {
                    (
                        format!("(lo{k}..=hi{k})"),
                        format!("(hi{k} as i128-lo{k} as i128+1).max(0)"),
                    )
                };
                Some(Pipe {
                    setup,
                    iter,
                    exact: Some(len),
                })
            }
            // The entries of a map or set in key order (cursor.rs).
            Method(a, name, args)
                if args.is_empty()
                    && matches!(self.checked.type_at(a.span)?, Ty::Map(..) | Ty::Set(_)) =>
            {
                let iter = match (name.text.as_str(), self.checked.type_at(a.span)?) {
                    ("keys", Ty::Map(..)) => "keys().cloned()",
                    ("values", Ty::Map(..)) => "values().cloned()",
                    ("entries" | "iter", Ty::Map(..)) => {
                        "iter().map(|(k,v)|(k.clone(),v.clone(),))"
                    }
                    ("iter", Ty::Set(_)) => "iter().cloned()",
                    _ => return None,
                };
                let k = self.fresh();
                Some(Pipe {
                    setup: format!("let p{k}={};", self.expr(a)?),
                    iter: format!("p{k}.{iter}"),
                    exact: Some(format!("(p{k}.len() as i128)")),
                })
            }
            Method(a, name, args) if args.is_empty() && name.text == "iter" => {
                if !matches!(self.checked.type_at(a.span)?, Ty::Array(_) | Ty::Sized(..)) {
                    return None;
                }
                let k = self.fresh();
                Some(Pipe {
                    setup: format!("let p{k}={};", self.expr(a)?),
                    iter: format!("p{k}.iter().cloned()"),
                    exact: Some(format!("(p{k}.len() as i128)")),
                })
            }
            Method(a, name, args) => {
                let mut pipe = self.pipe(a, at)?;
                let item_of = |e: &Expr| match self.checked.type_at(e.span) {
                    Some(Ty::Iterator(t)) => Some(t.as_ref().clone()),
                    _ => None,
                };
                let input = item_of(a)?;
                let rust = repr(&input)?;
                let span = location(e.span);
                match (name.text.as_str(), args.as_slice()) {
                    ("map", [f]) => {
                        let c = self.callback(&mut pipe.setup, f)?;
                        pipe.iter = format!("{}.map(|x:{rust}|{c}(d+1,{at},x))", pipe.iter);
                        pipe.exact = None;
                    }
                    ("filter", [f]) => {
                        let c = self.callback(&mut pipe.setup, f)?;
                        pipe.iter =
                            format!("{}.filter(|x:&{rust}|{c}(d+1,{at},x.clone()))", pipe.iter);
                        pipe.exact = None;
                    }
                    ("take_while" | "skip_while", [f]) => {
                        let c = self.callback(&mut pipe.setup, f)?;
                        pipe.iter = format!(
                            "{}.{}(|x:&{rust}|{c}(d+1,{at},x.clone()))",
                            pipe.iter, name.text
                        );
                        pipe.exact = None;
                    }
                    // A negative count traps when the stage is built. The
                    // count keeps its full width: on a 32-bit target (WASM)
                    // a count past usize::MAX is counted down as a u64, as
                    // the runtime's Stage::Take and Stage::Skip do.
                    ("take" | "skip", [n]) => {
                        let k = self.fresh();
                        write!(
                            pipe.setup,
                            "let n{k}={};if n{k}<0{{trap({span},\"SHK-R007\",\"invalid {} count\")}}",
                            self.expr(n)?,
                            name.text
                        )
                        .unwrap();
                        let wide = if name.text == "take" {
                            "if left==0{None}else{left-=1;it.next()}"
                        } else {
                            "while left>0{let s=left.min(usize::MAX as u64) as usize;left-=s as u64;it.nth(s-1)?;}it.next()"
                        };
                        pipe.iter = format!(
                            "{{let mut it={};#[cfg(target_pointer_width=\"64\")]let it=it.{}(n{k} as usize);#[cfg(not(target_pointer_width=\"64\"))]let it={{let mut left=n{k} as u64;std::iter::from_fn(move||{{{wide}}})}};it}}",
                            pipe.iter, name.text
                        );
                        pipe.exact = pipe.exact.map(|len| {
                            if name.text == "take" {
                                format!("({len}).min(n{k} as i128)")
                            } else {
                                format!("(({len})-n{k} as i128).max(0)")
                            }
                        });
                    }
                    ("enumerate", []) => {
                        pipe.iter = format!("{}.enumerate().map(|(i,x)|(i as i64,x,))", pipe.iter);
                        pipe.exact = None;
                    }
                    _ => return None,
                }
                Some(pipe)
            }
            _ => None,
        }
    }

    /// A method that consumes an iterator chain, or `None` to leave `e` to
    /// the other rules.
    fn consume(&self, e: &Expr, rust: &str, at: &str) -> Option<String> {
        use ExprKind::*;
        let Method(a, name, args) = &e.kind else {
            return None;
        };
        let Some(Ty::Iterator(item)) = self.checked.type_at(a.span) else {
            return None;
        };
        let pipe = self.pipe(a, at)?;
        let item = repr(item)?;
        let ty = self.checked.type_at(e.span)?;
        let mut code = format!("{{{}", pipe.setup);
        let iter = &pipe.iter;
        self.loops.set(true);
        match (name.text.as_str(), args.as_slice()) {
            ("collect", []) if matches!(ty, Ty::Array(_)) => {
                write!(code, "let items:{rust}=Rc::new({iter}.collect::<Vec<_>>());items").unwrap();
            }
            ("count", []) => match &pipe.exact {
                Some(len) => write!(
                    code,
                    "i64::try_from({len}).unwrap_or_else(|_|trap({at},\"SHK-R001\",\"iterator count overflow\"))"
                )
                .unwrap(),
                None => write!(
                    code,
                    "let mut n=0i64;for _ in {iter}{{n=n.checked_add(1).unwrap_or_else(||trap({at},\"SHK-R001\",\"iterator count overflow\"));}}n"
                )
                .unwrap(),
            },
            ("sum" | "product", []) => {
                let op = if name.text == "sum" { "+" } else { "*" };
                let (identity, step) = match ty {
                    Ty::Int => (
                        if op == "+" { "0i64" } else { "1i64" },
                        binary(&Ty::Int, op, "acc", "x", e.span)?,
                    ),
                    Ty::F64 => (if op == "+" { "0.0f64" } else { "1.0f64" }, format!("acc{op}x")),
                    _ => return None,
                };
                write!(code, "let mut acc={identity};for x in {iter}{{acc={step};}}acc").unwrap();
            }
            ("fold", [init, f]) => {
                write!(code, "let mut acc={};", self.expr(init)?).unwrap();
                let c = self.callback(&mut code, f)?;
                write!(code, "for x in {iter}{{acc={c}(d+1,{at},acc,x);}}acc").unwrap();
            }
            ("any" | "all", [f]) => {
                let c = self.callback(&mut code, f)?;
                let stop = if name.text == "any" { "" } else { "!" };
                write!(
                    code,
                    "let mut answer={};for x in {iter}{{answer={c}(d+1,{at},x);if {stop}answer{{break;}}}}answer",
                    name.text == "all"
                )
                .unwrap();
            }
            ("for_each", [f]) => {
                let c = self.callback(&mut code, f)?;
                write!(code, "for x in {iter}{{{c}(d+1,{at},x);}}").unwrap();
            }
            _ => return None,
        }
        let _ = item;
        code.push('}');
        Some(code)
    }
}

/// Row `j` of the Soa `s` as a tuple expression (ADR 0109).
fn soa_row(item: &Ty, s: &str, j: &str) -> Option<String> {
    let items: Vec<_> = (0..columns(item)?.len())
        .map(|k| format!("{s}.{k}[{j}].clone()"))
        .collect();
    Some(format!("({},)", items.join(",")))
}

/// Append the row `r` to the Soa place `s`, copying only shared columns.
fn soa_push(item: &Ty, s: &str, r: &str) -> Option<String> {
    let mut code = String::new();
    for k in 0..columns(item)?.len() {
        write!(code, "Rc::make_mut(&mut {s}.{k}).push({r}.{k});").unwrap();
    }
    Some(code)
}

impl Direct<'_> {
    /// `Soa.new()`, `Soa.with_capacity(n)`, `Soa.from_array(rows)` and
    /// `Soa.from_columns(S { .. })`, with the runtime's traps (soa.rs).
    fn soa_new(&self, name: &str, args: &[Expr], ty: &Ty, at: &str) -> Option<String> {
        let Ty::Soa(item) = ty else {
            return None;
        };
        let fields = columns(item)?;
        let n = fields.len();
        let columns = |each: &dyn Fn(usize) -> String| -> String {
            let items: Vec<_> = (0..n).map(each).collect();
            format!("({},)", items.join(","))
        };
        Some(match name {
            "Soa.new" => columns(&|_| "Rc::new(Vec::new())".into()),
            "Soa.with_capacity" => format!(
                "{{let n={};if n<0{{trap({at},\"SHK-R007\",format_args!(\"invalid capacity {{}}\",n))}}let c=(n as u64).min(65536) as usize;{}}}",
                self.expr(&args[0])?,
                columns(&|_| "Rc::new(Vec::with_capacity(c))".into())
            ),
            "Soa.from_array" => {
                let mut code = format!("{{let rows={};", self.expr(&args[0])?);
                for k in 0..n {
                    write!(code, "let mut c{k}=Vec::with_capacity(rows.len());").unwrap();
                }
                code.push_str("for r in rows.iter(){");
                for k in 0..n {
                    write!(code, "c{k}.push(r.{k}.clone());").unwrap();
                }
                write!(code, "}}{}}}", columns(&|k| format!("Rc::new(c{k})"))).unwrap();
                code
            }
            "Soa.from_columns" => {
                let ExprKind::Struct(_, given) = &args.first()?.kind else {
                    return None;
                };
                let mut code = String::from("{");
                for (field, value) in given {
                    let k = fields.iter().position(|(f, _)| *f == field.text)?;
                    write!(code, "let a{k}={};", self.expr(value)?).unwrap();
                }
                for (k, (key, _)) in fields.iter().enumerate().skip(1) {
                    write!(
                        code,
                        "if a{k}.len()!=a0.len(){{trap({at},\"SHK-R007\",format_args!(\"column '{{}}' has length {{}}, but column '{{}}' has length {{}}\",{key:?},a{k}.len(),{:?},a0.len()))}}",
                        fields[0].0
                    )
                    .unwrap();
                }
                write!(code, "{}}}", columns(&|k| format!("a{k}"))).unwrap();
                code
            }
            _ => return None,
        })
    }

    /// Field and element writes through a flat struct, an array of flat
    /// structs or a Soa (ADR 0088, 0109). Indices are checked when they are
    /// evaluated and again before the write, as in the interpreter.
    fn assign_place(&self, n: &Name, path: &[Place], op: &str, rhs: &Expr) -> Option<String> {
        let id = local(&n.text);
        let owner = self.checked.type_at(n.span)?;
        let next = if op == "=" {
            "rhs".to_owned()
        } else {
            binary(
                self.checked.type_at(rhs.span)?,
                &op[..1],
                "old",
                "rhs",
                n.span,
            )?
        };
        let index =
            |i: &Expr| -> Option<(String, String)> { Some((self.expr(i)?, location(i.span))) };
        Some(match (owner, path) {
            // `xs[i] = row`: one write per column.
            (Ty::Soa(item), [Place::Index(i)]) if op == "=" => {
                let (i, at) = index(i)?;
                let mut code = format!(
                    "{{let i={i};offset(i,{id}.0.len(),{at});let rhs={};let j=offset(i,{id}.0.len(),{at});",
                    self.expr(rhs)?
                );
                for k in 0..columns(item)?.len() {
                    write!(code, "Rc::make_mut(&mut {id}.{k})[j]=rhs.{k};").unwrap();
                }
                code.push('}');
                code
            }
            // `xs.f = column`: the column must keep every row.
            (Ty::Soa(_), [Place::Field(f)]) if op == "=" => {
                let k = slot(owner, &f.text)?;
                format!(
                    "{{let rhs={};if rhs.len()!={id}.0.len(){{trap({},\"SHK-R007\",format_args!(\"column '{{}}' has length {{}}, but the struct of arrays has {{}} rows\",{:?},rhs.len(),{id}.0.len()))}}{id}.{k}=rhs;}}",
                    self.expr(rhs)?,
                    location(n.span),
                    f.text
                )
            }
            // `xs.f[i] = v` and `xs[i].f = v` write one column element, and
            // `p.f[i] = v` one element of an array field (ADR 0156).
            (Ty::Soa(_), [Place::Field(f), Place::Index(i)])
            | (Ty::Soa(_), [Place::Index(i), Place::Field(f)])
            | (Ty::Named(..), [Place::Field(f), Place::Index(i)]) => {
                let k = slot(owner, &f.text)?;
                let (i, at) = index(i)?;
                let old = if op == "=" {
                    String::new()
                } else {
                    format!("let old=read(&{id}.{k},i,{at});")
                };
                format!(
                    "{{let i={i};offset(i,{id}.{k}.len(),{at});{old}let rhs={};let next={next};let j=offset(i,{id}.{k}.len(),{at});Rc::make_mut(&mut {id}.{k})[j]=next;}}",
                    self.expr(rhs)?
                )
            }
            // `ps[i].f = v` on an array of flat structs.
            (Ty::Array(item), [Place::Index(i), Place::Field(f)]) => {
                let k = slot(item, &f.text)?;
                let (i, at) = index(i)?;
                let old = if op == "=" {
                    String::new()
                } else {
                    format!("let old=read(&{id},i,{at}).{k};")
                };
                format!(
                    "{{let i={i};offset(i,{id}.len(),{at});{old}let rhs={};let next={next};let j=offset(i,{id}.len(),{at});Rc::make_mut(&mut {id})[j].{k}=next;}}",
                    self.expr(rhs)?
                )
            }
            (Ty::Named(..), [Place::Field(_)])
                if op == "="
                    && let Some(code) = self.mutate_field(n, path, rhs) =>
            {
                code
            }
            // `p.f = v` on a flat struct.
            (Ty::Named(..), [Place::Field(f)]) => {
                let k = slot(owner, &f.text)?;
                let old = if op == "=" {
                    String::new()
                } else {
                    format!("let old={id}.{k}.clone();")
                };
                format!(
                    "{{{old}let rhs={};let next={next};{id}.{k}=next;}}",
                    self.expr(rhs)?
                )
            }
            _ => return None,
        })
    }

    /// `p.f = p.f.push(x)` and the other updates of `crate::eval::place_mutate`
    /// on a field of a flat struct: the arguments, then the field updated
    /// where it is stored, copied only if shared, as `Vm::mutate_place` does
    /// (ADR 0105). Reading the field into a temporary would share it, so
    /// every update would copy the whole field.
    fn mutate_field(&self, n: &Name, path: &[Place], rhs: &Expr) -> Option<String> {
        let [Place::Field(f)] = path else {
            return None;
        };
        let (method, args) = crate::eval::place_mutate(n, path, rhs)?;
        let k = slot(self.checked.type_at(n.span)?, &f.text)?;
        let call = match (method, self.checked.type_at(rhs.span)?, args.len()) {
            ("push", Ty::Array(_), 1) => "push(x0)",
            ("concat" | "extend", Ty::Array(_), 1) => "extend_from_slice(&x0)",
            ("insert", Ty::Map(..), 2) => "insert(x0,x1)",
            ("insert", Ty::Set(_), 1) => "insert(x0)",
            ("remove", Ty::Map(..) | Ty::Set(_), 1) => "remove(&x0)",
            _ => return None,
        };
        let mut code = String::from("{");
        for (i, arg) in args.iter().enumerate() {
            write!(code, "let x{i}={};", self.expr(arg)?).unwrap();
        }
        write!(code, "Rc::make_mut(&mut {}.{k}).{call};}}", local(&n.text)).unwrap();
        Some(code)
    }
}

/// Bulk `Array[F64]` methods and `Array[Bool].select` (ADR 0090).
fn is_bulk(receiver: &Ty, name: &str) -> bool {
    match receiver {
        Ty::Array(item) if **item == Ty::F64 => matches!(
            name,
            "add"
                | "sub"
                | "mul"
                | "div"
                | "scale"
                | "add_scaled"
                | "shift"
                | "shift2d"
                | "roll2d"
                | "stencil2d"
        ),
        Ty::Array(item) => **item == Ty::Bool && name == "select",
        _ => false,
    }
}

fn pure_except(e: &Expr, except: Option<&str>) -> bool {
    stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || is_pure(e, except))
}

fn is_pure(e: &Expr, except: Option<&str>) -> bool {
    use ExprKind::*;
    match &e.kind {
        Lit(_) => true,
        Var(n) => Some(n.text.as_str()) != except,
        Binary(_, a, b) | Index(a, b) => pure_except(a, except) && pure_except(b, except),
        Unary(_, x) => pure_except(x, except),
        Method(x, n, args)
            if args.is_empty()
                && matches!(
                    n.text.as_str(),
                    "abs"
                        | "len"
                        | "is_empty"
                        | "to_f64"
                        | "to_string"
                        | "round"
                        | "floor"
                        | "ceil"
                        | "trunc"
                        | "sqrt"
                        | "sin"
                        | "cos"
                        | "exp"
                        | "ln"
                        | "is_finite"
                ) =>
        {
            pure_except(x, except)
        }
        _ => false,
    }
}

fn plain(spec: &LoopSpec) -> bool {
    spec.form == LoopForm::Ordinary && spec.decreases.is_none() && spec.invariants.is_empty()
}

fn binary(ty: &Ty, op: &str, a: &str, b: &str, span: Span) -> Option<String> {
    let at = location(span);
    if ty == &Ty::Int {
        if matches!(op, "&" | "|" | "^") {
            return Some(format!("(({a}) {op} ({b}))"));
        }
        // A shift count outside 0..64 overflows, as in `Value::binary`.
        if let Some(shift) = match op {
            "<<" => Some("checked_shl"),
            ">>" => Some("checked_shr"),
            _ => None,
        } {
            return Some(format!(
                "{{let a={a};let b={b};integer(u32::try_from(b).ok().and_then(|n|a.{shift}(n)),{at})}}"
            ));
        }
        let checked = match op {
            "+" => "checked_add",
            "-" => "checked_sub",
            "*" => "checked_mul",
            "/" => "checked_div",
            "%" => "checked_rem",
            _ => return None,
        };
        let zero = if matches!(op, "/" | "%") {
            format!("if b==0{{trap({at},\"SHK-R002\",\"division by zero\")}}")
        } else {
            String::new()
        };
        return Some(format!(
            "{{let a={a};let b={b};{zero}integer(a.{checked}(b),{at})}}"
        ));
    }
    if unit(ty).is_some() && matches!(op, "+" | "-" | "*" | "/") {
        // The checker admits `+` and `-` only between quantities, and the
        // runtime multiplies and divides a quantity and an F64 in operand
        // order (science.rs).
        return Some(format!("(({a}) {op} ({b}))"));
    }
    match (ty, op) {
        (Ty::String, "+") => Some(format!("(({a}) + &({b}))")),
        (Ty::Bool, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") => {
            Some(format!("(({a}) {op} ({b}))"))
        }
        (Ty::F64, "+" | "-" | "*" | "/" | "%") => Some(format!(
            "({{let r=({a}) {op} ({b});if r.is_nan(){{f64::from_bits(0x7ff8_0000_0000_0000)}}else{{r}}}})"
        )),
        _ => None,
    }
}

/// The element of an array or a vector, whose operators apply element by
/// element (ADR 0107).
fn element(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Array(item) => Some(item),
        Ty::Sized(item, dims) if dims.len() == 1 => Some(item),
        _ => None,
    }
}

/// `a op b` with an array or vector operand (ADR 0107): F64 elements use the
/// interpreter's bulk kernels, Int elements the checked scalar operators in
/// order. Lengths that differ trap as in the interpreter.
fn elementwise(l: &Ty, r: &Ty, op: &str, a: &str, b: &str, span: Span) -> Option<String> {
    let at = location(span);
    let ordering = matches!(op, "<" | "<=" | ">" | ">=");
    let (x, y) = (element(l), element(r));
    let item = x.or(y)?;
    // Both operands share the element type, or one is a scalar of it.
    if x.is_some_and(|t| t != item) || y.is_some_and(|t| t != item) {
        return None;
    }
    if x.is_none() && l != item || y.is_none() && r != item {
        return None;
    }
    let head = format!("{{let a={a};let b={b};");
    if *item == Ty::F64 {
        let f = if ordering {
            format!("bulk::ordering({op:?})")
        } else {
            format!("bulk::arithmetic({op:?})")
        };
        return Some(match (x, y) {
            (Some(_), Some(_)) => {
                format!("{head}bulk_ok(bulk::pairwise(&a[..],&b[..],{f},|x|x),{at})}}")
            }
            (Some(_), None) => format!("{head}Rc::new(bulk::broadcast(&a[..],b,false,{f},|x|x))}}"),
            _ => format!("{head}Rc::new(bulk::broadcast(&b[..],a,true,{f},|x|x))}}"),
        });
    }
    if *item != Ty::Int {
        return None;
    }
    let f = if ordering {
        format!("(x {op} y)")
    } else {
        binary(&Ty::Int, op, "x", "y", span)?
    };
    Some(match (x, y) {
        (Some(_), Some(_)) => format!(
            "{head}if a.len()!=b.len(){{trap({at},\"SHK-R007\",format_args!(\"array lengths differ: {{}} and {{}}\",a.len(),b.len()))}}Rc::new(a.iter().zip(b.iter()).map(|(&x,&y)|{f}).collect::<Vec<_>>())}}"
        ),
        (Some(_), None) => {
            format!("{head}Rc::new(a.iter().map(|&x|{{let y=b;{f}}}).collect::<Vec<_>>())}}")
        }
        _ => format!("{head}Rc::new(b.iter().map(|&y|{{let x=a;{f}}}).collect::<Vec<_>>())}}"),
    })
}

/// A short description of an expression the direct subset rejected.
fn describe(checked: &Checked<'_>, e: &Expr) -> String {
    use ExprKind::*;
    let ty = checked.type_at(e.span);
    if let Some(ty) = ty
        && repr(ty).is_none()
    {
        return format!("a value of type {ty}");
    }
    match &e.kind {
        Call(n, _) => format!("the call to '{}'", n.text),
        Method(base, n, _) => match checked.type_at(base.span) {
            Some(ty) => format!("the method '{}' on {ty}", n.text),
            None => format!("the method '{}'", n.text),
        },
        For(_, _, spec, _) | While(_, spec, _) if !plain(spec) => {
            "a loop with invariants or a decreases clause".into()
        }
        For(..) => "a for loop that is not over a range".into(),
        Closure(_) => "a closure that is not bound with let or passed to a function".into(),
        Match(..) => "match".into(),
        Try(_) => "the ? operator".into(),
        Return(_) | Break(..) | Continue(_) => "early exit (return, break, continue)".into(),
        Field(..) => "field access".into(),
        Struct(..) | Validated(..) | DefaultStruct(..) | Update(..) => "a struct value".into(),
        Unary(op, _) if op == "defer" || op == "errdefer" => op.clone(),
        Unary(op, _) => format!("the operator '{op}'"),
        Binary(op, _, _) => format!("the operator '{op}'"),
        Apply(..) => "a call through a function value".into(),
        _ => "this expression".into(),
    }
}
