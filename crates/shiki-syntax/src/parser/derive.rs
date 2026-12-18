//! `@derive(...)` synthesizes ordinary implementations (ADR 0104). Every
//! backend sees the same checked Shiki code, so a derived implementation
//! behaves identically on all targets by construction. `Eq`, `Hash` and
//! `Display` add no methods: their behaviour is the structural one that
//! the standard trait provides. The checker validates each derive (for
//! example, `Ord` and `Hash` reject fields that contain `F64`) before it
//! checks the synthesized bodies.
use super::*;

pub(super) enum Shape<'a> {
    Record {
        fields: &'a [(Name, Type)],
        defaults: &'a std::collections::BTreeMap<String, Span>,
        has_invariant: bool,
    },
    Variants(&'a [(Name, Vec<Type>)]),
}

/// The standard traits that `@derive` accepts, in documentation order.
pub const DERIVABLE: &[&str] = &["Eq", "Hash", "Ord", "Default", "Display"];

pub(super) fn impls(
    derives: &[Name],
    target: &Name,
    generics: &[TypeParam],
    shape: Shape<'_>,
) -> Fallible<Vec<Impl>> {
    let mut out = vec![];
    for derive in derives {
        if !DERIVABLE.contains(&derive.text.as_str()) {
            return Err(Diagnostic::new(
                "SHK-T007",
                derive.span,
                format!(
                    "cannot derive '{}'; @derive supports {}",
                    derive.text,
                    DERIVABLE.join(", ")
                ),
            ));
        }
        let b = Builder {
            span: derive.span,
            target,
            generics,
        };
        let interface = Name {
            public: false,
            ..derive.clone()
        };
        // Structural printing needs nothing from the type arguments. A derived
        // Default whose fields all declare defaults (ADR 0111) likewise needs
        // no Default bound on the type parameters. Every other derive requires
        // the same trait of each type parameter.
        let all_defaulted = matches!(
            (&derive.text as &str, &shape),
            ("Default", Shape::Record { fields, defaults, .. })
                if !fields.is_empty() && fields.iter().all(|(f, _)| defaults.contains_key(&f.text))
        );
        let bounds: Vec<(Name, Name)> = if derive.text == "Display" || all_defaulted {
            vec![]
        } else {
            generics
                .iter()
                .filter(|g| !g.constant)
                .map(|g| (g.name.clone(), interface.clone()))
                .collect()
        };
        let mut methods = match (derive.text.as_str(), &shape) {
            ("Ord", Shape::Record { fields, .. }) => vec![b.cmp_record(fields)],
            ("Ord", Shape::Variants(variants)) => vec![b.cmp_variants(variants)],
            (
                "Default",
                Shape::Record {
                    fields,
                    defaults,
                    has_invariant,
                },
            ) => {
                if *has_invariant && !generics.is_empty() {
                    return Err(Diagnostic::new(
                        "SHK-T007",
                        derive.span,
                        format!(
                            "cannot derive Default for generic struct '{}' with an invariant",
                            target.text
                        ),
                    ));
                }
                vec![b.default_record(fields, defaults, *has_invariant)]
            }
            ("Default", Shape::Variants(variants)) => vec![b.default_variant(variants)?],
            _ => vec![],
        };
        for method in &mut methods {
            method.generics = generics.to_vec();
            method.bounds.clone_from(&bounds);
        }
        out.push(Impl {
            generics: generics.to_vec(),
            bounds,
            target: Name {
                public: false,
                ..target.clone()
            },
            interface: Some(interface),
            interface_args: vec![],
            associated: vec![],
            methods,
            derived: true,
        });
    }
    Ok(out)
}

/// Generated parameters and locals start with `%`, which no source name
/// can, so they never collide with a binding or an import alias (#247).
struct Builder<'a> {
    span: Span,
    target: &'a Name,
    generics: &'a [TypeParam],
}

impl Builder<'_> {
    fn name(&self, text: &str) -> Name {
        Name {
            text: text.into(),
            span: self.span,
            public: false,
        }
    }
    fn expr(&self, kind: ExprKind) -> Expr {
        Expr {
            kind,
            span: self.span,
        }
    }
    fn var(&self, text: &str) -> Expr {
        self.expr(ExprKind::Var(self.name(text)))
    }
    fn int(&self, n: i64) -> Expr {
        self.expr(ExprKind::Lit(Literal::Int(n)))
    }
    fn receiver(&self) -> Type {
        Type::Named(
            Name {
                public: false,
                ..self.target.clone()
            },
            param_types(self.generics),
        )
    }
    fn named_type(&self, text: &str) -> Type {
        Type::Named(self.name(text), vec![])
    }
    fn method(&self, name: &str, params: Vec<(Name, Type)>, result: Type, body: Expr) -> Function {
        Function {
            name: self.name(name),
            test: false,
            testing: None,
            ghost: false,
            lemma: false,
            asynchronous: false,
            extern_c: false,
            generator: false,
            // Derived methods are never `@no_alloc` (ADR 0106).
            no_alloc: false,
            generics: vec![],
            bounds: vec![],
            equations: vec![],
            params,
            local_params: vec![],
            result: Some(result),
            effects: EffectRow::default(),
            requires: vec![],
            ensures: vec![],
            decreases: None,
            body,
        }
    }
    /// `left.@cmp(right)` — calls standard `Ord` directly without colliding
    /// with inherent `cmp` methods or record fields named `cmp`.
    fn cmp(&self, left: Expr, right: Expr) -> Expr {
        self.expr(ExprKind::Method(
            Box::new(left),
            self.name("@cmp"),
            vec![right],
        ))
    }
    /// `{ let c = first; if c != 0 { c } else { rest } }`: the first
    /// nonzero comparison decides, as in a lexicographic order.
    fn then(&self, first: Expr, rest: Expr) -> Expr {
        let decided = self.expr(ExprKind::Binary(
            "!=".into(),
            Box::new(self.var("%c")),
            Box::new(self.int(0)),
        ));
        let choice = self.expr(ExprKind::If(
            Box::new(decided),
            Box::new(self.var("%c")),
            Some(Box::new(rest)),
        ));
        self.expr(ExprKind::Block(
            vec![Statement::Let {
                mutable: false,
                local: false,
                name: self.name("%c"),
                annotation: None,
                value: first,
            }],
            Some(Box::new(choice)),
        ))
    }
    fn lexicographic(&self, pairs: Vec<(Expr, Expr)>) -> Expr {
        pairs
            .into_iter()
            .rev()
            .fold(self.int(0), |rest, (l, r)| self.then(self.cmp(l, r), rest))
    }
    fn comparison(&self, body: Expr) -> Function {
        self.method(
            "cmp",
            vec![
                (self.name("self"), self.receiver()),
                (self.name("%other"), self.receiver()),
            ],
            self.named_type("Int"),
            body,
        )
    }

    /// Fields compare in declaration order.
    fn cmp_record(&self, fields: &[(Name, Type)]) -> Function {
        let field = |base: &str, f: &Name| {
            self.expr(ExprKind::Field(
                Box::new(self.var(base)),
                Name {
                    public: false,
                    ..f.clone()
                },
            ))
        };
        let pairs = fields
            .iter()
            .map(|(f, _)| (field("self", f), field("%other", f)))
            .collect();
        self.comparison(self.lexicographic(pairs))
    }

    fn pattern(&self, kind: PatKind) -> Pattern {
        Pattern {
            kind,
            span: self.span,
        }
    }
    fn variant_pattern(&self, variant: &Name, arity: usize, prefix: Option<&str>) -> Pattern {
        let fields = (0..arity)
            .map(|i| match prefix {
                Some(p) => self.pattern(PatKind::Bind(self.name(&format!("{p}{i}")))),
                None => self.pattern(PatKind::Wild),
            })
            .collect();
        self.pattern(PatKind::Variant(
            Name {
                public: false,
                ..variant.clone()
            },
            fields,
        ))
    }
    fn arm(&self, pattern: Pattern, body: Expr) -> Arm {
        Arm {
            implicit: false,
            let_else: false,
            pattern,
            guard: None,
            body,
        }
    }

    /// Variants compare in declaration order, then their payloads from the
    /// left: `let i = <index of self>; let j = <index of other>`.
    fn cmp_variants(&self, variants: &[(Name, Vec<Type>)]) -> Function {
        if variants.is_empty() {
            return self.comparison(self.int(0));
        }
        let index = |value: &str| {
            let arms = variants
                .iter()
                .enumerate()
                .map(|(i, (v, fields))| {
                    self.arm(
                        self.variant_pattern(v, fields.len(), None),
                        self.int(i as i64),
                    )
                })
                .collect();
            self.expr(ExprKind::Match(Box::new(self.var(value)), arms))
        };
        let payloads = variants
            .iter()
            .map(|(v, fields)| {
                let pairs = (0..fields.len())
                    .map(|i| (self.var(&format!("%l{i}")), self.var(&format!("%r{i}"))))
                    .collect();
                let mut inner = vec![self.arm(
                    self.variant_pattern(v, fields.len(), Some("%r")),
                    self.lexicographic(pairs),
                )];
                if variants.len() > 1 {
                    inner.push(self.arm(self.pattern(PatKind::Wild), self.int(0)));
                }
                self.arm(
                    self.variant_pattern(v, fields.len(), Some("%l")),
                    self.expr(ExprKind::Match(Box::new(self.var("%other")), inner)),
                )
            })
            .collect();
        let same = self.expr(ExprKind::Match(Box::new(self.var("self")), payloads));
        let differ = self.expr(ExprKind::Binary(
            "!=".into(),
            Box::new(self.var("%i")),
            Box::new(self.var("%j")),
        ));
        let body = self.expr(ExprKind::Block(
            vec![
                Statement::Let {
                    mutable: false,
                    local: false,
                    name: self.name("%i"),
                    annotation: None,
                    value: index("self"),
                },
                Statement::Let {
                    mutable: false,
                    local: false,
                    name: self.name("%j"),
                    annotation: None,
                    value: index("%other"),
                },
            ],
            Some(Box::new(self.expr(ExprKind::If(
                Box::new(differ),
                Box::new(self.cmp(self.var("%i"), self.var("%j"))),
                Some(Box::new(same)),
            )))),
        ));
        self.comparison(body)
    }

    /// `@default[T]()` asks the checker for the standard default of a
    /// field type, whether it is built in, derived or written by hand.
    fn default_of(&self, ty: &Type) -> Expr {
        self.expr(ExprKind::Call(
            Callee {
                name: self.name("@default"),
                type_args: vec![ty.clone()],
            },
            vec![],
        ))
    }

    fn default_field_call(&self, field: &Name) -> Expr {
        self.expr(ExprKind::Call(
            Callee {
                name: self.name(&format!("{}@default${}", self.target.text, field.text)),
                type_args: param_types(self.generics),
            },
            vec![],
        ))
    }

    fn default_record(
        &self,
        fields: &[(Name, Type)],
        defaults: &std::collections::BTreeMap<String, Span>,
        has_invariant: bool,
    ) -> Function {
        let values = fields
            .iter()
            .map(|(f, ty)| {
                let value = if defaults.contains_key(&f.text) {
                    self.default_field_call(f)
                } else {
                    self.default_of(ty)
                };
                (
                    Name {
                        public: false,
                        ..f.clone()
                    },
                    value,
                )
            })
            .collect();
        let callee = Callee {
            name: Name {
                public: false,
                ..self.target.clone()
            },
            type_args: param_types(self.generics),
        };
        let literal = self.expr(if has_invariant {
            ExprKind::Validated(callee, values)
        } else {
            ExprKind::Struct(callee, values)
        });
        self.method("default", vec![], self.receiver(), literal)
    }

    /// The first variant, which must carry no payload, is the default.
    fn default_variant(&self, variants: &[(Name, Vec<Type>)]) -> Fallible<Function> {
        let Some((first, fields)) = variants.first() else {
            return Err(Diagnostic::new(
                "SHK-T007",
                self.span,
                "cannot derive Default for an enum without variants",
            ));
        };
        if !fields.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T007",
                self.span,
                format!(
                    "cannot derive Default: the first variant '{}' carries a payload; declare a unit variant first or implement Default",
                    first.text
                ),
            ));
        }
        let value = self.expr(ExprKind::Var(Name {
            public: false,
            ..first.clone()
        }));
        Ok(self.method("default", vec![], self.receiver(), value))
    }
}

/// Synthesize automatic `impl Default` for structs where every field has a
/// declared default value (ADR 0111), unless `Default` is shadowed by a source
/// trait, already derived, or explicitly implemented.
pub(super) fn auto_defaults(
    structs: &[Struct],
    traits: &[Trait],
    functions: &[Function],
    impls: &mut Vec<Impl>,
) {
    if traits.iter().any(|t| t.name.text == "Default") {
        return;
    }
    for s in structs {
        if s.affine
            || s.fields.is_empty()
            || s.defaults.len() != s.fields.len()
            || !s
                .fields
                .iter()
                .all(|(f, _)| s.defaults.contains_key(&f.text))
        {
            continue;
        }
        let has_invariant = functions.iter().any(|f| {
            f.name.text == format!("{}@try_from", s.name.text) && f.name.span == s.name.span
        });
        if has_invariant && !s.generics.is_empty() {
            continue;
        }
        if impls.iter().any(|i| {
            i.target.text == s.name.text
                && i.interface.as_ref().is_some_and(|n| n.text == "Default")
        }) {
            continue;
        }
        // Zero-width span at the end of the struct name preserves file ownership
        // without overwriting the struct name's hover/definition span in LSP.
        let span = Span {
            start: s.name.span.end,
            end: s.name.span.end,
            file: s.name.span.file,
        };
        let b = Builder {
            span,
            target: &s.name,
            generics: &s.generics,
        };
        let mut method = b.default_record(&s.fields, &s.defaults, has_invariant);
        method.generics = s.generics.to_vec();
        impls.push(Impl {
            generics: s.generics.to_vec(),
            bounds: vec![],
            target: Name {
                public: false,
                ..s.name.clone()
            },
            interface: Some(Name {
                public: false,
                text: "Default".into(),
                span,
            }),
            interface_args: vec![],
            associated: vec![],
            methods: vec![method],
            derived: true,
        });
    }
}

/// Standard traits whose methods take no receiver (ADR 0104). A generic
/// function bounded by one of them receives a hidden witness argument per
/// such type parameter: a type descriptor string, named `@T` after the
/// parameter, that a static call such as `T.default()` dispatches on.
pub const STATIC_BOUNDS: &[&str] = &["Default", "Parse", "Codec", "From", "TryFrom"];

/// Standard operator traits. A synchronous generic function bounded by one
/// of them also receives the witness of the bounded parameter, so that a
/// fixed-width integer argument keeps its width's overflow rule inside the
/// generic body (ADR 0163). Async functions with only operator bounds stay
/// witness-free so they can still be passed directly as async callbacks.
pub const OPERATOR_BOUNDS: &[&str] = &["Add", "Sub", "Mul", "Div", "Rem", "Neg"];

/// The traits of a module whose bounds need a witness: those that declare
/// an associated function (`fn zero() -> Self`, #215), directly or through a
/// supertrait (of this module or, by `imported`, of another).
pub(super) fn static_traits(
    traits: &[Trait],
    imported: &dyn Fn(&str) -> bool,
) -> std::collections::HashSet<String> {
    let mut out: std::collections::HashSet<String> = traits
        .iter()
        .filter(|t| {
            t.methods
                .iter()
                .any(|m| m.params.first().is_none_or(|(n, _)| n.text != "self"))
        })
        .map(|t| t.name.text.clone())
        .collect();
    loop {
        let before = out.len();
        for t in traits {
            if t.supertraits
                .iter()
                .any(|s| out.contains(&s.text) || imported(&s.text))
            {
                out.insert(t.name.text.clone());
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

/// Append the hidden witness parameters. A static impl method, which has no
/// receiver to carry its type arguments, takes one for every type parameter
/// of its impl; a free function takes one for every parameter with a static
/// bound. They follow the declared parameters and never appear in source.
pub(super) fn witnesses(
    traits: &[Trait],
    functions: &mut [Function],
    impls: &mut [Impl],
    static_trait: &dyn Fn(&str) -> bool,
) {
    fn hidden(param: &Name) -> (Name, Type) {
        let string = Name {
            public: false,
            text: "String".into(),
            span: param.span,
        };
        let name = Name {
            public: false,
            text: format!("@{}", param.text),
            span: param.span,
        };
        (name, Type::Named(string, vec![]))
    }
    let shadowed = |name: &str| traits.iter().any(|t| t.name.text == name);
    for f in functions.iter_mut().filter(|f| !f.extern_c) {
        let mut seen = vec![];
        for (param, bound) in &f.bounds {
            let standard = STATIC_BOUNDS.contains(&bound.text.as_str())
                || !f.asynchronous && OPERATOR_BOUNDS.contains(&bound.text.as_str());
            if (standard && !shadowed(&bound.text) || static_trait(&bound.text))
                && !seen.contains(&param.text)
            {
                seen.push(param.text.clone());
            }
        }
        for g in f.generics.iter().filter(|g| !g.constant) {
            if seen.contains(&g.text) {
                f.params.push(hidden(&g.name));
            }
        }
    }
    for imp in impls {
        if imp.interface.is_none() {
            // Inherent generic methods (or methods of a generic impl) with static
            // or operator bounds also take hidden witness parameters (#294).
            for m in &mut imp.methods {
                let mut seen = vec![];
                for (param, bound) in &m.bounds {
                    // `Codec` witnesses (ADR 0204) and operator-trait
                    // fixed-width integer witnesses (ADR 0163) remain
                    // top-level generic functions only; static trait bounds
                    // (Default, FromStr, and user static traits) pass a
                    // witness to inherent methods (#294).
                    let standard =
                        bound.text != "Codec" && STATIC_BOUNDS.contains(&bound.text.as_str());
                    if (standard && !shadowed(&bound.text) || static_trait(&bound.text))
                        && !seen.contains(&param.text)
                    {
                        seen.push(param.text.clone());
                    }
                }
                for g in m.generics.iter().filter(|g| !g.constant) {
                    if seen.contains(&g.text) {
                        m.params.push(hidden(&g.name));
                    }
                }
            }
            continue;
        }
        // A source trait's associated function (#215) also takes one
        // witness per impl parameter, like `Default.default`.
        let static_standard = imp.interface.as_ref().is_some_and(|i| {
            matches!(i.text.as_str(), "Default" | "Parse" | "From" | "TryFrom")
                && !shadowed(&i.text)
                || static_trait(&i.text)
        });
        if !static_standard {
            continue;
        }
        for m in &mut imp.methods {
            if m.params.first().is_none_or(|(n, _)| n.text != "self") {
                for g in imp.generics.iter().filter(|g| !g.constant) {
                    m.params.push(hidden(&g.name));
                }
            }
        }
    }
}
