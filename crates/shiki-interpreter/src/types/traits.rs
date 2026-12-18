//! Standard traits (ADR 0104). They live in the trait namespace like the
//! `Send`/`Sync` markers and the `Reader`/`Writer` streams (ADR 0082), so
//! they add no prelude type or value names and a source trait of the same
//! name still shadows one. Their methods run under hook names (`@cmp`,
//! `@add#F64`), so an inherent method such as `Duration.add` never collides
//! with the implementation of `Add` for the same type.
use super::*;

/// Every standard trait, in documentation order.
pub(crate) const STANDARD: &[&str] = &[
    "Eq",
    "Hash",
    "Ord",
    "Display",
    "Default",
    "From",
    "TryFrom",
    "Parse",
    "Iterator",
    "IntoIterator",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "Neg",
    "Index",
    "Error",
    "Codec",
];

/// The binary operators backed by a standard trait, with its method.
pub(crate) const OPERATOR_TRAITS: &[(&str, &str, &str)] = &[
    ("+", "Add", "add"),
    ("-", "Sub", "sub"),
    ("*", "Mul", "mul"),
    ("/", "Div", "div"),
    ("%", "Rem", "rem"),
];

/// Prefix of an operator-trait obligation of a synchronous generic function,
/// which receives the witness of the bounded parameter (ADR 0163): the hook
/// dispatches on that witness, so a fixed-width integer satisfies it.
pub(crate) const WITNESSED: &str = "@witnessed:";

/// Prefix of an operator-trait obligation of an async function, which takes
/// no witness for operator bounds (ADR 0163): it differs from a plain bound
/// only in its diagnostic for a fixed-width integer.
pub(crate) const ASYNC_BOUND: &str = "@async:";

/// The trait of an obligation, without its witness prefix.
pub(crate) fn bound_trait(bound: &str) -> &str {
    bound
        .strip_prefix(WITNESSED)
        .or_else(|| bound.strip_prefix(ASYNC_BOUND))
        .unwrap_or(bound)
}

/// Whether a fixed-width integer has the operator of `interface` outside a
/// generic function: every width adds, subtracts, multiplies, divides and
/// takes remainders; only the signed widths negate.
pub(crate) fn fixed_operator(ty: &Ty, interface: &str) -> bool {
    matches!(ty, Ty::Fixed(_))
        && match interface {
            "Add" | "Sub" | "Mul" | "Div" | "Rem" => true,
            "Neg" => ty.negatable(),
            _ => false,
        }
}

/// The diagnostic of an obligation that `ty` does not satisfy.
pub(crate) fn unsatisfied(ty: &Ty, bound: &str, span: Span) -> Diagnostic {
    let interface = bound_trait(bound);
    if matches!(ty, Ty::Var(_)) && interface == "Default" {
        return Diagnostic::new(
            "SHK-T003",
            span,
            "cannot infer type for 'Default'; add a type annotation",
        );
    }
    let shown = display_name(interface);
    let message = if fixed_operator(ty, interface) && bound.starts_with(ASYNC_BOUND) {
        format!(
            "{ty} does not implement {shown} in a bound of an async function: a fixed-width integer needs the type's descriptor for its operators, which an async function cannot receive (ADR 0163); call a synchronous generic function instead"
        )
    } else if fixed_operator(ty, interface) {
        format!(
            "{ty} does not implement {shown} here: fixed-width integers satisfy operator-trait bounds only of synchronous top-level generic functions, which receive the type's descriptor (ADR 0163)"
        )
    } else if interface == "Codec" {
        format!(
            "{ty} does not implement Codec: Json, Toml and Yaml cannot convert it, or a record in it has an invariant (ADR 0204)"
        )
    } else {
        format!("{ty} does not implement {shown}")
    };
    Diagnostic::new("SHK-T007", span, message)
}

/// A bound met by a built-in type that JavaScript cannot tell apart from
/// another implementer of the trait (ADR 0174).
pub(crate) fn indistinct(ty: &Ty, interface: &str, other: &str, span: Span) -> Diagnostic {
    let shown = display_name(interface);
    let other = owner_display(other);
    Diagnostic::new(
        "SHK-T007",
        span,
        format!(
            "{ty} and {other} both implement {shown}, and a call through a bound, a trait object or a default method of {shown} picks the implementation from the value, which cannot tell {ty} from {other} on every target (ADR 0174); call a method that {ty} implements itself, on a value of known type"
        ),
    )
}

/// The type argument of a generic standard trait inside its requirements.
pub(crate) const ARGUMENT: &str = "@Arg";

/// Whether a standard trait takes a type argument.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Arity {
    None,
    /// `Add[Rhs]`: the argument defaults to the implementing type.
    Optional,
    /// `From[T]`, `TryFrom[T]`, `Index[Idx]`.
    Required,
}

pub(crate) fn trait_arity(name: &str) -> Arity {
    match name {
        "Add" | "Sub" | "Mul" | "Div" | "Rem" => Arity::Optional,
        "From" | "TryFrom" | "Index" => Arity::Required,
        _ => Arity::None,
    }
}

/// The runtime name of a standard trait method: `@cmp`, or `@mul#F64` when
/// the trait argument is not the implementing type itself.
pub(crate) fn hook(method: &str, argument: Option<&str>) -> String {
    match argument {
        Some(key) => format!("@{method}#{key}"),
        None => format!("@{method}"),
    }
}

/// A trait bound `T: Ord` also provides the traits it requires.
pub(crate) fn implies(bound: &str, required: &str) -> bool {
    bound == required || (matches!(bound, "Ord" | "Hash") && required == "Eq")
}

impl Interface {
    /// The interface of a standard trait. Its requirements use `Self` for
    /// the implementing type and [`ARGUMENT`] for the trait argument.
    pub(crate) fn standard(name: &str) -> Option<Self> {
        let me = || Ty::Param("Self".into());
        let arg = || Ty::Param(ARGUMENT.into());
        let item = |i: &str| Ty::Projection("Self".into(), name.into(), i.into());
        let f = |params: Vec<Ty>, result: Ty| Ty::pure_fn(params, Box::new(result));
        // (method, receiver, provided, signature without the receiver)
        type Method<'m> = (&'m str, bool, bool, Ty);
        let (items, methods): (&[&str], Vec<Method>) = match name {
            "Eq" => (
                &[],
                vec![
                    ("eq", true, true, f(vec![me()], Ty::Bool)),
                    ("ne", true, true, f(vec![me()], Ty::Bool)),
                ],
            ),
            "Hash" => (&[], vec![("hash", true, true, f(vec![], Ty::Int))]),
            "Ord" => (
                &[],
                vec![
                    ("cmp", true, false, f(vec![me()], Ty::Int)),
                    ("min", true, true, f(vec![me()], me())),
                    ("max", true, true, f(vec![me()], me())),
                    ("clamp", true, true, f(vec![me(), me()], me())),
                ],
            ),
            "Display" => (&[], vec![("to_string", true, true, f(vec![], Ty::String))]),
            "Default" => (&[], vec![("default", false, false, f(vec![], me()))]),
            "From" => (&[], vec![("from", false, false, f(vec![arg()], me()))]),
            "TryFrom" => (
                &["Error"],
                vec![(
                    "try_from",
                    false,
                    false,
                    f(
                        vec![arg()],
                        Ty::Result(Box::new(me()), Box::new(item("Error"))),
                    ),
                )],
            ),
            "Parse" => (
                &["Error"],
                vec![(
                    "parse",
                    false,
                    false,
                    f(
                        vec![Ty::String],
                        Ty::Result(Box::new(me()), Box::new(item("Error"))),
                    ),
                )],
            ),
            "Iterator" => (
                &["Item"],
                vec![(
                    "next",
                    true,
                    false,
                    f(
                        vec![],
                        Ty::Option(Box::new(Ty::Named(TUPLE.into(), vec![item("Item"), me()]))),
                    ),
                )],
            ),
            "IntoIterator" => (
                &["Item"],
                vec![(
                    "into_iter",
                    true,
                    false,
                    f(vec![], Ty::Iterator(Box::new(item("Item")))),
                )],
            ),
            "Add" | "Sub" | "Mul" | "Div" | "Rem" => {
                let method = OPERATOR_TRAITS
                    .iter()
                    .find(|(_, t, _)| *t == name)
                    .unwrap()
                    .2;
                (
                    &["Output"],
                    vec![(method, true, false, f(vec![arg()], item("Output")))],
                )
            }
            "Neg" => (
                &["Output"],
                vec![("neg", true, false, f(vec![], item("Output")))],
            ),
            "Index" => (
                &["Output"],
                vec![("index", true, false, f(vec![arg()], item("Output")))],
            ),
            "Error" => (
                &[],
                vec![
                    ("message", true, false, f(vec![], Ty::String)),
                    (
                        "source",
                        true,
                        true,
                        f(vec![], Ty::Option(Box::new(Ty::String))),
                    ),
                ],
            ),
            // Every type that Json, Toml and Yaml convert implements it
            // without an impl (ADR 0204).
            "Codec" => (&[], vec![]),
            _ => return None,
        };
        Some(Self {
            intrinsic: false,
            standard: true,
            items: items.iter().map(|s| (*s).to_owned()).collect(),
            public: true,
            pkg_visible: false,
            span: Span::default(),
            module: 0,
            methods: methods
                .into_iter()
                .map(|(m, receiver, provided, signature)| {
                    (
                        m.to_owned(),
                        Requirement {
                            signature,
                            receiver,
                            provided,
                            generics: vec![],
                        },
                    )
                })
                .collect(),
        })
    }
}

/// A built-in type usable as the target of a standard trait implementation
/// whose argument is a local type, such as `impl Mul[Vec2] for F64`.
pub(crate) fn builtin_target(name: &str) -> Option<Ty> {
    Some(match name {
        "Int" | "I64" => Ty::Int,
        "F64" => Ty::F64,
        "Bool" => Ty::Bool,
        "Char" => Ty::Char,
        "String" => Ty::String,
        "Unit" => Ty::Unit,
        _ => Ty::Fixed(Width::named(name)?),
    })
}

/// The runtime owner name of a built-in target, matching [`builtin_target`].
pub(crate) fn builtin_owner(ty: &Ty) -> Option<String> {
    Some(match ty {
        Ty::Int => "Int".into(),
        Ty::F64 => "F64".into(),
        Ty::Bool => "Bool".into(),
        Ty::Char => "Char".into(),
        Ty::String => "String".into(),
        Ty::Unit => "Unit".into(),
        Ty::Fixed(w) => format!("{w:?}"),
        _ => return None,
    })
}

/// The longest tuple that can be the target of a source trait (ADR 0174),
/// as far as `hooks::value_owner` names tuple owners.
pub(crate) const TUPLE_TARGETS: usize = 12;

/// The type parameters a built-in generic target takes (ADR 0174):
/// `Array[T]`, `Option[T]`, `Set[T]`, `Map[K, V]`, `Result[T, E]` and
/// tuples, written `(A, B)`.
fn builtin_arity(name: &str, given: usize) -> Option<usize> {
    Some(match name {
        "Array" | "Option" | "Set" => 1,
        "Map" | "Result" => 2,
        TUPLE => given,
        _ => return None,
    })
}

/// The receiver type and runtime owner of an implementation of a source
/// trait for a built-in type (ADR 0174), such as `impl Show for Int` or
/// `impl[T: Show] Show for Array[T]`. `None` when `name` is not such a
/// type; `Some(Err(expected))` when it takes another number of parameters.
pub(crate) fn builtin_receiver(
    name: &str,
    generics: &[TypeParam],
) -> Option<Result<(Ty, String), usize>> {
    if let Some(ty) = builtin_target(name) {
        if !generics.is_empty() {
            return Some(Err(0));
        }
        let owner = builtin_owner(&ty).expect("built-in owner");
        return Some(Ok((ty, owner)));
    }
    let expected = builtin_arity(name, generics.len())?;
    if generics.len() != expected
        || generics.iter().any(|g| g.constant)
        || name == TUPLE && !(2..=TUPLE_TARGETS).contains(&expected)
    {
        return Some(Err(expected));
    }
    let mut params = generics.iter().map(|g| Ty::Param(g.text.clone()));
    let mut next = || Box::new(params.next().expect("checked arity"));
    let ty = match name {
        "Array" => Ty::Array(next()),
        "Option" => Ty::Option(next()),
        "Set" => Ty::Set(next()),
        "Map" => Ty::Map(next(), next()),
        "Result" => Ty::Result(next(), next()),
        _ => Ty::Named(
            TUPLE.into(),
            generics.iter().map(|g| Ty::Param(g.text.clone())).collect(),
        ),
    };
    let owner = trait_owner(&ty).expect("built-in owner").0;
    Some(Ok((ty, owner)))
}

/// The runtime owner under which a built-in type's implementations of
/// source traits dispatch (ADR 0174), with the type's arguments in the
/// order of the impl's parameters: `Int`, `U8`, `Array`, `Map`,
/// `@tuple2`. Every backend derives the same owner from a value
/// (`hooks::value_owner`, `traitKey` in JavaScript).
pub(crate) fn trait_owner(ty: &Ty) -> Option<(String, Vec<&Ty>)> {
    Some(match ty {
        Ty::Array(t) => ("Array".into(), vec![&**t]),
        Ty::Option(t) => ("Option".into(), vec![&**t]),
        Ty::Set(t) => ("Set".into(), vec![&**t]),
        Ty::Map(k, v) => ("Map".into(), vec![&**k, &**v]),
        Ty::Result(t, e) => ("Result".into(), vec![&**t, &**e]),
        Ty::Named(n, args) if n == TUPLE && (2..=TUPLE_TARGETS).contains(&args.len()) => {
            (format!("{TUPLE}{}", args.len()), args.iter().collect())
        }
        _ => (builtin_owner(ty)?, vec![]),
    })
}

/// How a runtime owner of [`trait_owner`] reads in a message: `(A, B)` for
/// a tuple owner, the type's own name otherwise.
pub(crate) fn owner_display(owner: &str) -> String {
    match owner
        .strip_prefix(TUPLE)
        .and_then(|n| n.parse::<usize>().ok())
    {
        Some(n) => format!(
            "({})",
            (0..n)
                .map(|i| format!("T{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => display_name(owner),
    }
}

/// Built-in types whose values the JavaScript runtime cannot tell apart
/// (ADR 0174): every integer is a `BigInt` and a `Char` is a one-character
/// string. A call through a bound or a trait object picks the
/// implementation from the value, so it cannot choose between two of
/// them.
pub(crate) fn runtime_family(owner: &str) -> Option<&'static str> {
    if owner == "Int" || Width::named(owner).is_some() {
        Some("integer")
    } else if matches!(owner, "String" | "Char") {
        Some("text")
    } else {
        None
    }
}

/// The type descriptor of a concrete type: the runtime witness of a static
/// call (`"Int"`, `"@::Pair[Int]"`) and the key of a trait argument.
/// `None` when the type still mentions a parameter or is not describable.
pub(crate) fn descriptor(ty: &Ty) -> Option<String> {
    let list = |args: &[Ty]| -> Option<String> {
        let parts = args.iter().map(descriptor).collect::<Option<Vec<_>>>()?;
        Some(parts.join(","))
    };
    Some(match ty {
        Ty::Named(n, args) if n == TUPLE => format!("@tuple[{}]", list(args)?),
        Ty::Named(n, args) if args.is_empty() => n.clone(),
        Ty::Named(n, args) => format!("{n}[{}]", list(args)?),
        Ty::Array(t) => format!("Array[{}]", descriptor(t)?),
        Ty::Option(t) => format!("Option[{}]", descriptor(t)?),
        Ty::Set(t) => format!("Set[{}]", descriptor(t)?),
        Ty::Deque(t) => format!("Deque[{}]", descriptor(t)?),
        Ty::BinaryHeap(t) => format!("BinaryHeap[{}]", descriptor(t)?),
        Ty::Soa(t) => format!("Soa[{}]", descriptor(t)?),
        Ty::Slice(t) => format!("Slice[{}]", descriptor(t)?),
        Ty::StrView => "StrView".into(),
        Ty::Result(a, b) => format!("Result[{},{}]", descriptor(a)?, descriptor(b)?),
        Ty::Map(a, b) => format!("Map[{},{}]", descriptor(a)?, descriptor(b)?),
        Ty::EnumSet(t) => format!("EnumSet[{}]", descriptor(t)?),
        Ty::EnumMap(a, b) => format!("EnumMap[{},{}]", descriptor(a)?, descriptor(b)?),
        Ty::Narrow(d) => format!("{d:?}"),
        Ty::Nat(n) => n.to_string(),
        _ => builtin_owner(ty)?,
    })
}

impl Globals<'_> {
    /// Whether `name` resolves to the standard trait rather than a source
    /// trait that shadows it.
    pub(crate) fn standard(&self, name: &str) -> bool {
        self.traits.get(name).is_some_and(|t| t.standard)
    }

    /// Whether a built-in type implements a standard trait. `None` for
    /// nominal types and parameters, which the impl table decides.
    fn builtin_implements(
        &self,
        ty: &Ty,
        required: &str,
        available: &[(Name, Name)],
    ) -> Option<bool> {
        let all = |items: &[&Ty]| {
            items
                .iter()
                .all(|t| self.implements(t, required, available))
        };
        let structural = matches!(required, "Eq" | "Hash" | "Ord" | "Display" | "Default");
        Some(match ty {
            Ty::Param(_) | Ty::Dyn(..) | Ty::Var(_) | Ty::Projection(..) => return None,
            Ty::Named(n, args) if n == TUPLE => structural && all(&args.iter().collect::<Vec<_>>()),
            // Exact numbers keep their built-in operators and ordering
            // (ADR 0086); operator and Ord bounds over them are Phase 2.
            Ty::Named(n, args) if args.is_empty() && crate::value::exact_kind(n).is_some() => {
                matches!(required, "Eq" | "Display")
            }
            Ty::Named(..) => return None,
            Ty::Never => true,
            Ty::Int => !matches!(
                required,
                "Iterator" | "IntoIterator" | "Index" | "Error" | "From" | "TryFrom"
            ),
            // Fixed-width and narrow values keep their built-in operators but
            // satisfy no operator-trait bound yet: a generic body could not
            // know their width on every target (ADR 0104).
            Ty::Fixed(_) => matches!(
                required,
                "Eq" | "Hash" | "Ord" | "Display" | "Default" | "Parse"
            ),
            Ty::F64 => matches!(
                required,
                "Eq" | "Display"
                    | "Default"
                    | "Parse"
                    | "Add"
                    | "Sub"
                    | "Mul"
                    | "Div"
                    | "Rem"
                    | "Neg"
            ),
            Ty::Narrow(_) => matches!(required, "Eq" | "Display" | "Default" | "Parse"),
            Ty::Bool => matches!(
                required,
                "Eq" | "Hash" | "Ord" | "Display" | "Default" | "Parse"
            ),
            Ty::Char => matches!(
                required,
                "Eq" | "Hash" | "Ord" | "Display" | "Default" | "Parse"
            ),
            Ty::String => matches!(
                required,
                "Eq" | "Hash" | "Ord" | "Display" | "Default" | "Parse" | "Add"
            ),
            Ty::Unit => matches!(required, "Eq" | "Hash" | "Ord" | "Display" | "Default"),
            // Arrays and Option are not ordered keys (ADR 0091). Their
            // Default values (`[]`, `None`) need no T: Default.
            Ty::Array(t) | Ty::Option(t) => match required {
                "Eq" | "Hash" | "Display" => all(&[t]),
                "Default" => true,
                _ => false,
            },
            Ty::Result(a, b) => matches!(required, "Eq" | "Hash" | "Display") && all(&[a, b]),
            Ty::Set(t) => match required {
                "Eq" | "Display" => all(&[t]),
                "Default" => self.check_key(t, available, Span::default()).is_ok(),
                _ => false,
            },
            Ty::Map(k, v) => match required {
                "Eq" | "Display" => all(&[k, v]),
                "Default" => self.check_key(k, available, Span::default()).is_ok(),
                _ => false,
            },
            Ty::Deque(t) => matches!(required, "Eq" | "Display") && all(&[t]),
            // Views (ADR 0252) compare and print what they view. They are
            // not hashed keys and have no Default.
            Ty::Slice(t) => matches!(required, "Eq" | "Display") && all(&[t]),
            Ty::StrView => matches!(required, "Eq" | "Ord" | "Display"),
            // Vectors and matrices (ADR 0107), structs of arrays (ADR 0109)
            // and enum-indexed collections (ADR 0110) compare and print
            // structurally, so a derived Eq or Display covers a field of
            // these types. They are not hashed keys and have no Default.
            Ty::Sized(t, _) | Ty::Soa(t) | Ty::EnumMap(_, t) => {
                matches!(required, "Eq" | "Display") && all(&[t])
            }
            Ty::EnumSet(_) => matches!(required, "Eq" | "Display"),
            // Quantities and complex numbers keep their built-in operators
            // (ADR 0017); units are checked statically.
            Ty::Numeric(Numeric::Quantity(_) | Numeric::Complex(_)) => {
                matches!(required, "Eq" | "Display")
            }
            Ty::Numeric(_) | Ty::Shape(..) => matches!(required, "Display"),
            _ => false,
        })
    }

    /// The associated type of a built-in implementation: `Int.Output` is
    /// `Int`, `Int.Error` (Parse) is `String`.
    /// Whether the witness of a parameter bounded by `bound` serves more than
    /// its operators (ADR 0163): `Default`, `Parse`, or a source trait that
    /// may declare an associated function itself or through a supertrait.
    pub(crate) fn static_bound(&self, bound: &str) -> bool {
        let base = bound.split_once('#').map_or(bound, |(b, _)| b);
        match self.traits.get(base) {
            Some(t) if t.standard => shiki_syntax::STATIC_BOUNDS.contains(&base),
            Some(t) => {
                t.methods.values().any(|m| !m.receiver)
                    || self.supertraits.get(base).is_some_and(|s| !s.is_empty())
            }
            None => true,
        }
    }

    pub(crate) fn builtin_item(&self, owner: &Ty, interface: &str, item: &str) -> Option<Ty> {
        if let Some(src_desc) = interface.strip_prefix("TryFrom#")
            && item == "Error"
            && self.standard("TryFrom")
            && builtin_conversion_from_desc(src_desc, owner, true)
        {
            return Some(Ty::String);
        }
        // `U8.Output` is `U8`; whether the bound holds is the obligation's
        // question, which depends on the witness (ADR 0163).
        if item == "Output" && self.standard(interface) && fixed_operator(owner, interface) {
            return Some(owner.clone());
        }
        if !self.standard(interface) || self.builtin_implements(owner, interface, &[]) != Some(true)
        {
            return None;
        }
        match (interface, item) {
            ("Add" | "Sub" | "Mul" | "Div" | "Rem" | "Neg", "Output") => Some(owner.clone()),
            ("Parse" | "TryFrom", "Error") => Some(Ty::String),
            _ => None,
        }
    }

    /// Standard-trait part of [`Globals::implements`]: `Some` when decided.
    pub(super) fn standard_implements(
        &self,
        ty: &Ty,
        required: &str,
        available: &[(Name, Name)],
    ) -> Option<bool> {
        if !self.standard(required) {
            return None;
        }
        if let Ty::Param(param) = ty {
            return Some(available.iter().any(|(p, b)| {
                p.text == *param && self.standard(&b.text) && implies(&b.text, required)
            }));
        }
        self.builtin_implements(ty, required, available)
    }

    /// A Map key or Set element (ADR 0104): a built-in hashable type or a
    /// type that implements `Hash`, which requires a derived `Eq`.
    pub fn check_key(&self, key: &Ty, available: &[(Name, Name)], span: Span) -> Fallible<()> {
        // A tuple of keys is a key (ADR 0115).
        if let Ty::Named(n, args) = key
            && n == TUPLE
            && !args.is_empty()
        {
            return args
                .iter()
                .try_for_each(|arg| self.check_key(arg, available, span));
        }
        let nominal = matches!(key, Ty::Named(n, _) if n != TUPLE);
        let hashed = |d| hashed_key(key, d);
        if !nominal && !matches!(key, Ty::Param(_)) {
            return key.check_key(span).map_err(hashed);
        }
        if self.standard("Hash") && self.implements(key, "Hash", available) {
            return Ok(());
        }
        if !nominal {
            return key.check_key(span).map_err(hashed);
        }
        Err(Diagnostic::new(
            "SHK-T008",
            span,
            format!(
                "expected an integer, Bool, Char, String or a type that implements Hash as collection key, found {key}; add @derive(Eq, Hash) to its declaration"
            ),
        ))
    }

    /// An ordered value for `<`, `sorted()` and heaps: the built-in ordered
    /// keys of ADR 0091, or a type that implements `Ord`.
    pub(crate) fn ordered(&self, ty: &Ty, available: &[(Name, Name)]) -> bool {
        ty.ordered() || (self.standard("Ord") && self.implements(ty, "Ord", available))
    }
}

fn mentions_param(ty: &Ty) -> bool {
    let mut found = false;
    ty.substitute(&mut |t| {
        found |= matches!(t, Ty::Param(_) | Ty::ConstParam(_));
        None
    });
    found
}

impl<'a> Globals<'a> {
    fn mentions_local(&self, ty: &Ty, span: Span) -> bool {
        match ty {
            Ty::Named(n, args) => {
                (n != TUPLE && self.owns(n, span))
                    || args.iter().any(|a| self.mentions_local(a, span))
            }
            Ty::Array(t)
            | Ty::Option(t)
            | Ty::Set(t)
            | Ty::EnumSet(t)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Iterator(t)
            | Ty::Shared(_, t) => self.mentions_local(t, span),
            Ty::Map(k, v) | Ty::EnumMap(k, v) | Ty::Result(k, v) => {
                self.mentions_local(k, span) || self.mentions_local(v, span)
            }
            Ty::Sized(t, dims) => {
                self.mentions_local(t, span) || dims.iter().any(|d| self.mentions_local(d, span))
            }
            Ty::Function(params, ret, _) => {
                params.iter().any(|p| self.mentions_local(p, span))
                    || self.mentions_local(ret, span)
            }
            _ => false,
        }
    }

    /// Whether the module containing `span` is permitted by the orphan rule
    /// to write `impl From[source] for target`.
    pub(crate) fn can_implement_from(&self, source: &Ty, target: &Ty, span: Span) -> bool {
        if descriptor(source).is_none() || mentions_param(source) {
            return false;
        }
        match target {
            Ty::Named(n, _) if n != TUPLE => self.owns(n, span),
            _ => builtin_owner(target).is_some() && self.mentions_local(source, span),
        }
    }

    /// The key of an impl's target in the method and implementation tables:
    /// the name of a struct or enum, or the runtime owner of a built-in
    /// type such as `Array` or `@tuple2` (ADR 0174).
    pub(crate) fn impl_owner(&self, i: &Impl) -> String {
        let target = &i.target.text;
        if !self.owners.contains_key(target)
            && let Some(Ok((_, owner))) = builtin_receiver(target, &i.generics)
        {
            return owner;
        }
        target.clone()
    }

    /// Whether `owner` runs the method `runtime` from a trait's default
    /// body.
    pub(crate) fn inherits(&self, owner: &str, runtime: &str) -> bool {
        self.inherited
            .iter()
            .any(|(o, n, _)| o == owner && n == runtime)
    }

    /// The traits and standard-trait slots implemented for `owner`.
    pub(crate) fn implementations(&self, owner: &str) -> impl Iterator<Item = &str> {
        self.implemented
            .get(owner)
            .into_iter()
            .flat_map(|t| t.keys().map(String::as_str))
    }

    /// The orphan rule for an impl whose type is not declared in its module
    /// (ADR 0174): it must implement a source trait declared there. `known`
    /// says whether the target is a type at all (another module's struct or
    /// enum, or a built-in type that can implement a trait).
    pub(super) fn orphan(&self, i: &Impl, known: bool) -> Fallible<()> {
        let target = &i.target.text;
        let builtin = !self.owners.contains_key(target);
        let params = i
            .generics
            .iter()
            .map(|g| g.text.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        // A specialized inherent impl (`impl Array[Int]`) has synthetic
        // parameter names (`%S0`), which never reach a message.
        let synthetic = i.generics.iter().any(|g| g.text.starts_with('%'));
        let shown = if target == TUPLE && !synthetic {
            format!("({params})")
        } else if params.is_empty() || synthetic {
            display_name(target)
        } else {
            format!("{}[{params}]", display_name(target))
        };
        let Some(n) = &i.interface else {
            return Err(trait_error(
                &i.target,
                if builtin && known {
                    format!(
                        "an inherent impl cannot add methods to the built-in type {shown}; declare a trait in this module and implement it for {shown} (ADR 0174)"
                    )
                } else if known {
                    format!(
                        "impl requires a struct or enum defined in this module: {shown} is declared in another module; declare a trait in this module and implement it for {shown} (ADR 0174)"
                    )
                } else {
                    "impl requires a struct or enum defined in this module".to_owned()
                },
            ));
        };
        let module = self.layout.module(i.target.span);
        match self.traits.get(&n.text) {
            // Reported where the impl is registered: an unknown trait,
            // Into, Send, Reader and the like.
            None => Ok(()),
            Some(t) if t.intrinsic => Ok(()),
            Some(t) if t.module == module && !t.standard => {
                if known {
                    return Ok(());
                }
                Err(trait_error(
                    &i.target,
                    format!(
                        "{} can be implemented for a struct or enum, or for a built-in type such as Int, F64, String, Array[T], Option[T], Map[K, V] or a tuple; {shown} is not one of them (ADR 0174)",
                        display_name(&n.text)
                    ),
                ))
            }
            Some(_) => Err(trait_error(
                &i.target,
                format!(
                    "impl requires the trait or the type to be declared in this module (orphan rule, ADR 0174): {} is declared in another module and {shown} is {}; declare a trait in this module and implement it instead",
                    display_name(&n.text),
                    if !known {
                        "not declared in this module"
                    } else if builtin {
                        "a built-in type"
                    } else {
                        "declared in another module"
                    }
                ),
            )),
        }
    }

    /// Validate and register an implementation of a standard trait.
    pub(super) fn standard_impl(
        &mut self,
        i: &'a Impl,
        n: &Name,
        names: &HashSet<String>,
    ) -> Fallible<()> {
        let name = n.text.as_str();
        let interface = Interface::standard(name).expect("standard trait");
        if name == "Codec" {
            return Err(trait_error(
                n,
                "Codec cannot be implemented: every type that Json, Toml and Yaml can convert implements it already (ADR 0204)",
            ));
        }
        if matches!(name, "Eq" | "Hash") && !i.derived {
            return Err(trait_error(
                n,
                format!(
                    "{name} is structural and cannot be implemented by hand; add @derive({name}) to the declaration (ADR 0104)"
                ),
            ));
        }
        let mut params = HashSet::new();
        for param in &i.generics {
            unique(&mut params, param)?;
            if param.text == "Self" || names.contains(&param.text) {
                return Err(trait_error(param, "invalid or shadowed impl parameter"));
            }
        }
        let target = &i.target.text;
        let builtin = (!self.owners.contains_key(target))
            .then(|| builtin_target(target))
            .flatten();
        let receiver = if let Some(ty) = &builtin {
            if !i.generics.is_empty() {
                return Err(trait_error(
                    &i.target,
                    "a built-in type takes no impl parameters",
                ));
            }
            ty.clone()
        } else {
            if !self.owns(target, i.target.span) {
                return Err(trait_error(
                    &i.target,
                    if self.owners.contains_key(target) {
                        format!(
                            "impl requires the trait or the type to be declared in this module (orphan rule, ADR 0174): {name} is a standard trait and {} is declared in another module",
                            display_name(target)
                        )
                    } else {
                        "impl requires a struct or enum defined in this module".to_owned()
                    },
                ));
            }
            if !self.const_slots[target]
                .iter()
                .copied()
                .eq(i.generics.iter().map(|p| p.constant))
            {
                return Err(trait_error(
                    &i.target,
                    "impl must bind all receiver type parameters",
                ));
            }
            Ty::Named(
                target.clone(),
                i.generics
                    .iter()
                    .map(|p| {
                        if p.constant {
                            Ty::ConstParam(p.text.clone())
                        } else {
                            Ty::Param(p.text.clone())
                        }
                    })
                    .collect(),
            )
        };
        let arity = trait_arity(name);
        let argument = match (arity, i.interface_args.as_slice()) {
            (Arity::None | Arity::Optional, []) => receiver.clone(),
            (Arity::Optional | Arity::Required, [arg]) => {
                self.ty(arg, TypeScope::plain(&i.generics))?
            }
            (Arity::Required, []) => {
                return Err(trait_error(
                    n,
                    format!(
                        "{name} needs a type argument, as in impl {name}[Int] for {}",
                        display_name(target)
                    ),
                ));
            }
            _ => {
                return Err(trait_error(
                    n,
                    format!("{name} takes at most one type argument"),
                ));
            }
        };
        let key =
            if argument == receiver {
                None
            } else {
                if mentions_param(&argument) {
                    return Err(trait_error(
                        n,
                        "a trait argument cannot mention impl type parameters yet (ADR 0104)",
                    ));
                }
                Some(descriptor(&argument).ok_or_else(|| {
                    trait_error(n, format!("{argument} cannot be a trait argument"))
                })?)
            };
        if builtin.is_some() {
            if !matches!(
                name,
                "Add" | "Sub" | "Mul" | "Div" | "Rem" | "From" | "TryFrom"
            ) {
                return Err(trait_error(
                    &i.target,
                    format!(
                        "only binary operator and conversion traits (Add, Sub, Mul, Div, Rem, From, TryFrom) can be implemented for the built-in type {}, with a type of this module as the argument; {name} is a standard trait, so declare a trait in this module and implement that instead (orphan rule, ADR 0174)",
                        display_name(target)
                    ),
                ));
            }
            if key.is_none() || !self.mentions_local(&argument, n.span) {
                return Err(trait_error(
                    &i.target,
                    format!(
                        "an impl for the built-in type {} needs a trait argument defined in this module, as in impl Mul[Vec2] for F64 or impl From[MyError] for String",
                        display_name(target)
                    ),
                ));
            }
        }
        let owner = builtin
            .as_ref()
            .and_then(builtin_owner)
            .unwrap_or_else(|| target.clone());
        let slot = key
            .as_ref()
            .map_or_else(|| name.to_owned(), |k| format!("{name}#{k}"));
        if self
            .implemented
            .entry(owner.clone())
            .or_default()
            .insert(slot.clone(), i)
            .is_some()
        {
            return Err(trait_error(n, "duplicate trait implementation"));
        }
        let mut items = HashMap::new();
        for (item, binding) in &i.associated {
            if !interface.items.contains(&item.text) {
                return Err(trait_error(item, "unknown associated type"));
            }
            let ty = self.ty(binding, TypeScope::plain(&i.generics))?;
            self.copyable(&ty, item.span, "associated types must be copyable")?;
            if items.insert(item.text.clone(), ty).is_some() {
                return Err(trait_error(item, "duplicate associated type binding"));
            }
        }
        if let Some(missing) = interface
            .items
            .iter()
            .filter(|s| !items.contains_key(*s))
            .min()
        {
            return Err(trait_error(
                &i.target,
                format!("missing associated type '{missing}'"),
            ));
        }
        self.associated.insert((owner.clone(), slot), items.clone());
        let hidden = i.generics.iter().filter(|g| !g.constant).count();
        let mut defined = HashSet::new();
        for m in &i.methods {
            let method = &m.name.text;
            let Some(req) = interface.methods.get(method) else {
                return Err(trait_error(
                    &m.name,
                    format!("method '{method}' is not declared in {name}"),
                ));
            };
            if !defined.insert(method.clone()) {
                return Err(trait_error(&m.name, format!("duplicate member '{method}'")));
            }
            if m.generics.len() > i.generics.len() {
                return Err(trait_error(
                    &m.name,
                    format!("method '{method}' of {name} takes no type parameters"),
                ));
            }
            let sig = self.signature(m, true, items.clone())?;
            let expected = req.with_argument(&receiver, Some(&items), &argument);
            let Ty::Function(params, result, _) = &expected else {
                unreachable!("method signature")
            };
            let has_self = m.params.first().is_some_and(|(p, _)| p.text == "self");
            let declared = if req.receiver {
                if !has_self || sig.params.first() != Some(&receiver) {
                    return Err(trait_error(
                        &m.name,
                        "expected self with the implementing type",
                    ));
                }
                &sig.params[1..]
            } else {
                if has_self {
                    return Err(trait_error(
                        &m.name,
                        format!("'{method}' is a static method of {name}; remove self"),
                    ));
                }
                &sig.params[..sig.params.len() - hidden]
            };
            if declared != params.as_slice() || sig.result != **result || !m.effects.is_empty() {
                let shown = expected.to_string().replace("@Arg", "Rhs");
                return Err(trait_error(
                    &m.name,
                    format!(
                        "method '{method}' must match the trait signature {}: {shown}",
                        display_name(name)
                    ),
                ));
            }
            let hook = Hook {
                owner: owner.clone(),
                name: hook(method, key.as_deref()),
                receiver: req.receiver,
            };
            if self
                .functions
                .insert(hook.function(), self.signature(m, true, items.clone())?)
                .is_some()
            {
                return Err(trait_error(&m.name, format!("duplicate member '{method}'")));
            }
            if req.receiver {
                self.methods
                    .entry(owner.clone())
                    .or_default()
                    .insert(hook.name.clone(), sig);
            }
            self.hooks.insert(std::ptr::from_ref(m) as usize, hook);
        }
        let mut missing = interface
            .methods
            .iter()
            .filter(|(m, req)| !req.provided && !defined.contains(*m))
            .map(|(m, _)| m.as_str())
            .collect::<Vec<_>>();
        missing.sort_unstable();
        if let Some(m) = missing.first() {
            return Err(trait_error(&i.target, format!("missing method '{m}'")));
        }
        Ok(())
    }

    /// Checks that need every implementation: `Ord` and `Hash` require
    /// `Eq`, and a derive requires its trait of every field (ADR 0104).
    pub(super) fn check_derived(&self, program: &Program) -> Fallible<()> {
        for i in &program.impls {
            let Some(n) = &i.interface else { continue };
            if !self.standard(&n.text) {
                continue;
            }
            let target = &i.target.text;
            if matches!(n.text.as_str(), "Ord" | "Hash")
                && !self
                    .implemented
                    .get(target)
                    .is_some_and(|t| t.contains_key("Eq"))
            {
                return Err(trait_error(
                    n,
                    format!(
                        "{} requires Eq; add @derive(Eq) to {}",
                        n.text,
                        display_name(target)
                    ),
                ));
            }
            if !i.derived || !matches!(n.text.as_str(), "Eq" | "Hash" | "Ord") {
                continue;
            }
            let fields: Vec<(String, Ty)> = if let Some(fields) = self.records.get(target) {
                let mut fields: Vec<_> = fields
                    .iter()
                    .filter(|(f, _)| !f.starts_with('@') || f.as_str() == "@inner")
                    .map(|(f, t)| (f.clone(), t.clone()))
                    .collect();
                fields.sort_by(|a, b| a.0.cmp(&b.0));
                fields
            } else {
                self.enums[target]
                    .iter()
                    .flat_map(|tag| {
                        self.variants[tag]
                            .1
                            .iter()
                            .map(move |t| (display_name(tag), t.clone()))
                    })
                    .collect()
            };
            for (field, ty) in fields {
                if self.implements(&ty, &n.text, &i.bounds) {
                    continue;
                }
                // A newtype's derive delegates to its base type (#246).
                let field = if field == "@inner" {
                    format!("its base type is {ty}")
                } else {
                    format!("'{field}' has type {ty}")
                };
                let floating = {
                    let mut found = None;
                    ty.substitute(&mut |t| {
                        if found.is_none() && matches!(t, Ty::F64 | Ty::Narrow(_)) {
                            found = Some(t.to_string());
                        }
                        None
                    });
                    found
                };
                let message = if let Some(fl) = &floating
                    && n.text == "Ord"
                {
                    format!(
                        "cannot derive Ord for {}: {field}, and {fl} has no total order; implement Ord by hand, comparing with `a.total_cmp(b)`",
                        display_name(target),
                    )
                } else if let Some(fl) = &floating
                    && n.text == "Hash"
                {
                    format!(
                        "cannot derive Hash for {}: {field}, and {fl} has no hash consistent with ==; store an Int or String key (such as a fixed-point value) instead",
                        display_name(target),
                    )
                } else {
                    format!(
                        "cannot derive {} for {}: {field}, which does not implement {}",
                        n.text,
                        display_name(target),
                        n.text
                    )
                };
                return Err(trait_error(n, message));
            }
        }
        self.check_declared_keys(program)
    }

    /// Validate concrete `Map[K, V]` / `Set[K]` keys across all declarations
    /// now that all trait implementations have been collected (ADR 0104).
    fn check_declared_keys(&self, program: &Program) -> Fallible<()> {
        fn visit(g: &Globals<'_>, ty: &Ty, span: Span) -> Fallible<()> {
            match ty {
                Ty::Map(k, v) => {
                    if !mentions_param(k) {
                        g.check_key(k, &[], span)?;
                    }
                    visit(g, k, span)?;
                    visit(g, v, span)?;
                }
                Ty::Set(k) => {
                    if !mentions_param(k) {
                        g.check_key(k, &[], span)?;
                    }
                    visit(g, k, span)?;
                }
                Ty::Array(t)
                | Ty::Option(t)
                | Ty::Deque(t)
                | Ty::BinaryHeap(t)
                | Ty::Slice(t)
                | Ty::Iterator(t)
                | Ty::Shared(_, t) => visit(g, t, span)?,
                Ty::Result(a, b) => {
                    visit(g, a, span)?;
                    visit(g, b, span)?;
                }
                Ty::Named(_, args) | Ty::Shape(_, args) => {
                    for a in args {
                        visit(g, a, span)?;
                    }
                }
                Ty::Function(params, result, _) => {
                    for p in params {
                        visit(g, p, span)?;
                    }
                    visit(g, result, span)?;
                }
                _ => {}
            }
            Ok(())
        }
        for s in &program.structs {
            if let Some(fields) = self.records.get(&s.name.text) {
                for (name, _) in &s.fields {
                    if let Some(ty) = fields.get(&name.text) {
                        visit(self, ty, name.span)?;
                    }
                }
            }
        }
        for e in &program.enums {
            for (v, _) in &e.variants {
                if let Some((_, fields)) = self.variants.get(&v.text) {
                    for ty in fields {
                        visit(self, ty, v.span)?;
                    }
                }
            }
        }
        for f in &program.functions {
            if let Some(sig) = self.functions.get(&f.name.text) {
                for ((n, _), ty) in f.params.iter().zip(&sig.params) {
                    visit(self, ty, n.span)?;
                }
                visit(self, &sig.result, f.name.span)?;
            }
        }
        for i in &program.impls {
            let owner = self.impl_owner(i);
            if let Some(methods) = self.methods.get(&owner) {
                for m in &i.methods {
                    // A source-trait method may run under its qualified
                    // name (ADR 0160, ADR 0174).
                    let name = match self.hooks.get(&(std::ptr::from_ref(m) as usize)) {
                        Some(h) if !h.name.starts_with('@') => &h.name,
                        _ => &m.name.text,
                    };
                    if let Some(sig) = methods.get(name) {
                        for ((n, _), ty) in m.params.iter().zip(&sig.params) {
                            visit(self, ty, n.span)?;
                        }
                        visit(self, &sig.result, m.name.span)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Globals<'_> {
    /// The runtime owner of a type that can carry trait implementations.
    pub(crate) fn owner_of(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Named(n, _) if n != TUPLE => Some(n.clone()),
            _ => builtin_owner(ty),
        }
    }

    /// The implementations of a standard trait for `owner`: `None` for the
    /// one whose argument is the implementing type, else the argument key.
    pub(crate) fn slots(&self, owner: &str, interface: &str) -> Vec<Option<String>> {
        let Some(table) = self.implemented.get(owner) else {
            return vec![];
        };
        let mut slots: Vec<Option<String>> = table
            .keys()
            .filter_map(|k| {
                if k == interface {
                    Some(None)
                } else {
                    k.strip_prefix(interface)
                        .and_then(|rest| rest.strip_prefix('#'))
                        .map(|key| Some(key.to_owned()))
                }
            })
            .collect();
        slots.sort();
        slots
    }

    /// An associated type of the implementation in `slot`, specialized to
    /// the type arguments of `receiver`.
    pub(crate) fn slot_item(
        &self,
        receiver: &Ty,
        owner: &str,
        slot: &str,
        item: &str,
    ) -> Option<Ty> {
        let binding = self
            .associated
            .get(&(owner.to_owned(), slot.to_owned()))?
            .get(item)?;
        let args = match receiver {
            Ty::Named(_, args) => args.as_slice(),
            _ => &[],
        };
        let vars = &self.implemented.get(owner)?.get(slot)?.generics;
        Some(binding.substitute(&mut |t| {
            match t {
                Ty::Param(n) | Ty::ConstParam(n) => vars
                    .iter()
                    .position(|p| p.text == *n)
                    .and_then(|i| args.get(i).cloned()),
                _ => None,
            }
        }))
    }

    /// The declared type parameters of a struct or enum.
    pub(crate) fn type_parameters(&self, name: &str) -> Option<&[String]> {
        self.parameters.get(name).map(Vec::as_slice)
    }

    /// Whether the head of `ty` implements a standard trait. Type arguments
    /// are checked later through an obligation.
    pub(crate) fn head_implements(
        &self,
        ty: &Ty,
        interface: &str,
        available: &[(Name, Name)],
    ) -> bool {
        if !self.standard(interface) {
            return false;
        }
        match ty {
            Ty::Named(n, _) if n != TUPLE && crate::value::exact_kind(n).is_none() => self
                .implemented
                .get(n)
                .is_some_and(|t| t.contains_key(interface)),
            Ty::Named(_, args) => {
                matches!(interface, "Eq" | "Hash" | "Ord" | "Display" | "Default")
                    && args.iter().all(|a| {
                        matches!(a, Ty::Var(_)) || self.head_implements(a, interface, available)
                    })
            }
            Ty::Array(_) | Ty::Option(_) => {
                matches!(interface, "Eq" | "Hash" | "Display" | "Default")
            }
            Ty::Result(..) => matches!(interface, "Eq" | "Hash" | "Display"),
            Ty::Map(..) | Ty::Set(_) => matches!(interface, "Eq" | "Display" | "Default"),
            _ => self.implements(ty, interface, available),
        }
    }
}

/// Whether a builtin conversion `From`/`TryFrom` exists (ADR 0104): exact
/// widening into `Int` and `F64`, and checked narrowing between `Int` and
/// every fixed-width integer.
pub(crate) fn builtin_conversion(from: &Ty, to: &Ty, fallible: bool) -> bool {
    let small = |w: &Width| {
        matches!(
            w,
            Width::U8 | Width::U16 | Width::U32 | Width::I8 | Width::I16 | Width::I32
        )
    };
    // Every value of `a` is a value of `b` (ADR 0206).
    let widens = |a: &Width, b: &Width| {
        let bits = |w: &Width| w.name()[1..].parse::<u32>().unwrap_or(0);
        let signed = |w: &Width| w.name().starts_with('I');
        bits(b) > bits(a) && (signed(b) || !signed(a))
    };
    let narrow = |d: &Dtype| matches!(d, Dtype::F16 | Dtype::BF16);
    match (from, to, fallible) {
        (Ty::Fixed(w), Ty::Int | Ty::F64, false) => small(w),
        (Ty::Fixed(a), Ty::Fixed(b), false) => widens(a, b),
        (Ty::Int, Ty::Fixed(Width::I128), false) => true,
        (Ty::Narrow(a), Ty::F64, false) => *a != Dtype::F64,
        (Ty::Narrow(a), Ty::Narrow(Dtype::F32), false) => narrow(a),
        (Ty::Char, Ty::String, false) => true,
        (Ty::Int, Ty::Fixed(_), true) | (Ty::Fixed(_), Ty::Int, true) => true,
        (Ty::Fixed(a), Ty::Fixed(b), true) => a != b,
        _ => false,
    }
}

/// Like [`builtin_conversion`], but takes the descriptor of the source type.
pub(crate) fn builtin_conversion_from_desc(src_desc: &str, to: &Ty, fallible: bool) -> bool {
    let from = match src_desc {
        "Int" => Ty::Int,
        "Char" => Ty::Char,
        _ if let Some(w) = Width::named(src_desc) => Ty::Fixed(w),
        _ if let Some(d) = Dtype::named(src_desc) => Ty::Narrow(d),
        _ => return false,
    };
    builtin_conversion(&from, to, fallible)
}

impl Globals<'_> {
    /// A key type written in a declaration. Implementations may not be
    /// collected yet, so a nominal or parameter key is accepted here and
    /// checked where a Map or Set is created (ADR 0104).
    pub(super) fn declared_key(&self, key: &Ty, span: Span) -> Fallible<()> {
        match key {
            Ty::Named(n, _) if n != TUPLE => Ok(()),
            Ty::Param(_) => Ok(()),
            _ => key.check_key(span).map_err(|d| hashed_key(key, d)),
        }
    }
}

/// The key rule of a Map or Set: a built-in key, or a struct or enum that
/// implements Hash, or a tuple of keys (ADR 0115).
fn hashed_key(key: &Ty, d: Diagnostic) -> Diagnostic {
    let tuple = matches!(key, Ty::Named(n, _) if n == TUPLE);
    Diagnostic {
        message: format!(
            "expected an integer, Bool, Char, String, a struct or enum with @derive(Eq, Hash), or a tuple of these as collection key, found {key}{}",
            if tuple {
                "; every item of a tuple key must itself be a key"
            } else {
                ""
            }
        ),
        ..d
    }
}
