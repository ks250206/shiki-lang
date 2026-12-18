//! Type aliases, associated type obligations and symbolic tensor shapes.
//! These exist during checking only. The value representation is unchanged.
use super::*;

#[derive(Clone, Copy)]
pub(crate) struct TypeScope<'a> {
    pub params: &'a [TypeParam],
    pub bounds: &'a [(Name, Name)],
    pub items: Option<&'a HashMap<String, Ty>>,
}
impl<'a> TypeScope<'a> {
    pub fn plain(params: &'a [TypeParam]) -> Self {
        Self {
            params,
            bounds: &[],
            items: None,
        }
    }
    pub fn signature(sig: &'a Signature<'_>) -> Self {
        Self {
            params: sig.generics,
            bounds: &sig.bounds,
            items: Some(&sig.items),
        }
    }
}

impl Ty {
    pub fn tensor(dtype: Dtype, dims: Vec<Ty>) -> Ty {
        let concrete: Option<Vec<_>> = dims
            .iter()
            .map(|d| match d {
                Ty::Nat(n) => Some(*n),
                _ => None,
            })
            .collect();
        match concrete {
            Some(shape) => Ty::Numeric(Numeric::Tensor(dtype, shape)),
            None => Ty::Shape(dtype, dims),
        }
    }

    pub fn shape(&self) -> Option<(Dtype, Vec<Ty>)> {
        match self {
            Ty::Shape(dtype, dims) => Some((*dtype, dims.clone())),
            Ty::Numeric(Numeric::Tensor(dtype, dims)) => {
                Some((*dtype, dims.iter().copied().map(Ty::Nat).collect()))
            }
            _ => None,
        }
    }

    // Reject impossible shapes even when only some dimensions are known.
    pub fn check_shapes(&self, span: Span) -> Fallible<()> {
        let check = |t: &Self| t.check_shapes(span);
        match self {
            Ty::Shape(dtype, dims) => {
                let minimum = dims
                    .iter()
                    .map(|d| if let Ty::Nat(n) = d { *n } else { 1 })
                    .collect();
                Numeric::tensor(*dtype, minimum, span)?;
            }
            Ty::Numeric(Numeric::Tensor(dtype, dims)) => {
                Numeric::tensor(*dtype, dims.clone(), span)?;
            }
            Ty::Named(_, args) => args.iter().try_for_each(check)?,
            Ty::Sized(t, dims) => {
                // Small fixed-size values (ADR 0107): positive dimensions
                // and at most 1048576 elements, as tensors.
                let mut count = 1usize;
                for d in dims {
                    if let Ty::Nat(n) = d {
                        count = count.saturating_mul(*n);
                        if *n == 0 {
                            count = 0;
                            break;
                        }
                    }
                }
                if count == 0 || count > 1_048_576 {
                    return Err(Diagnostic::new(
                        "SHK-T009",
                        span,
                        "expected positive dimensions and at most 1048576 elements",
                    ));
                }
                check(t)?;
            }
            Ty::Shared(_, t)
            | Ty::Array(t)
            | Ty::Option(t)
            | Ty::Iterator(t)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Set(t)
            | Ty::EnumSet(t) => check(t)?,
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::EnumMap(a, b) => {
                check(a)?;
                check(b)?;
            }
            Ty::Function(args, ret, _) => {
                args.iter().try_for_each(check)?;
                check(ret)?;
            }
            _ => {}
        }
        Ok(())
    }
}

// The owner of a projection may become known through a later argument or a
// function type annotation. Keep its equality as an obligation until then.
#[derive(Clone)]
pub(super) struct Projection {
    pub owner: Ty,
    pub interface: String,
    pub item: String,
    pub output: Ty,
    pub span: Span,
    /// Required by an equality in a bound (ADR 0149) rather than inferred.
    pub required: bool,
}

impl Inference {
    /// A fresh type equal to `owner.item` of `interface`, solved later.
    pub fn project(&mut self, owner: Ty, interface: &str, item: &str, span: Span) -> Ty {
        let output = self.fresh();
        self.projections.push(Projection {
            owner,
            interface: interface.into(),
            item: item.into(),
            output: output.clone(),
            span,
            required: false,
        });
        output
    }

    pub fn solve_items(&mut self, g: &Globals<'_>) -> Fallible<()> {
        /// The associated type that the impl of `p.interface` for `record`
        /// binds, with the receiver's type arguments `args`.
        fn bound_item(
            g: &Globals<'_>,
            record: &str,
            args: &[&Ty],
            p: &Projection,
            owner: &Ty,
        ) -> Fallible<Ty> {
            let slot = match p.interface.split_once('#') {
                Some((base @ ("From" | "TryFrom"), src))
                    if super::descriptor(owner).as_deref() == Some(src) =>
                {
                    base.to_owned()
                }
                _ => p.interface.clone(),
            };
            let key = (record.to_owned(), slot);
            let Some(binding) = g.associated.get(&key).and_then(|items| items.get(&p.item)) else {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    p.span,
                    format!("no associated type {} for {owner}", p.item),
                ));
            };
            let vars = &g.implemented[&key.0][&key.1].generics;
            Ok(binding.substitute(&mut |t| match t {
                Ty::Param(n) | Ty::ConstParam(n) => vars
                    .iter()
                    .position(|p| p.text == *n)
                    .map(|i| args[i].clone()),
                _ => None,
            }))
        }
        if self.projections.is_empty() {
            return Ok(());
        }
        loop {
            let before = self.projections.len();
            for p in std::mem::take(&mut self.projections) {
                let owner = self.resolve(&p.owner);
                let item = match &owner {
                    Ty::Var(_) => {
                        self.projections.push(p);
                        continue;
                    }
                    Ty::Param(param) => {
                        self.equation(param, &p.interface, &p.item)
                            .unwrap_or_else(|| {
                                Ty::Projection(param.clone(), p.interface.clone(), p.item.clone())
                            })
                    }
                    Ty::Named(record, args) if record != TUPLE => {
                        bound_item(g, record, &args.iter().collect::<Vec<_>>(), &p, &owner)?
                    }
                    // A source trait implemented for a built-in type
                    // (ADR 0174).
                    _ if let Some((record, args)) =
                        super::trait_owner(&owner).filter(|(o, _)| {
                            g.associated.contains_key(&(o.clone(), p.interface.clone()))
                        }) =>
                    {
                        bound_item(g, &record, &args, &p, &owner)?
                    }
                    _ if let Some(item) = g.builtin_item(&owner, &p.interface, &p.item) => item,
                    _ => {
                        let interface = display_name(&p.interface);
                        let hint = if matches!(owner, Ty::Fixed(_)) && p.interface == "Neg" {
                            "; unsigned integers have no negation"
                        } else {
                            ""
                        };
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            p.span,
                            format!(
                                "{owner} does not implement {interface}, so {interface}.{} is undefined{hint}",
                                p.item
                            ),
                        ));
                    }
                };
                if p.required {
                    let expected = self.resolve(&p.output);
                    let found = self.resolve(&item);
                    if self.unify(&p.output, &item, p.span).is_err() {
                        let interface = display_name(&p.interface);
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            p.span,
                            format!(
                                "{interface}.{0} of {owner} is {found}, but a bound requires {interface}[{0} = {expected}]",
                                p.item
                            ),
                        ));
                    }
                } else {
                    self.unify(&p.output, &item, p.span)?;
                }
            }
            if self.projections.is_empty() || self.projections.len() == before {
                return Ok(());
            }
        }
    }
}

impl Globals<'_> {
    /// `Vector[T, N]` and `Matrix[T, M, N]` (ADR 0107), unless a user
    /// declaration of the same name takes precedence.
    pub(super) fn sized(
        &self,
        name: &str,
        args: &[Type],
        span: Span,
        scope: TypeScope<'_>,
    ) -> Fallible<Ty> {
        let dims = if name == "Vector" { 1 } else { 2 };
        let Some((item, sizes)) = args.split_first().filter(|(_, d)| d.len() == dims) else {
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                if dims == 1 {
                    "Vector expects an element type and a length: Vector[T, N]"
                } else {
                    "Matrix expects an element type, rows and columns: Matrix[T, M, N]"
                },
            ));
        };
        let item = self.ty(item, scope)?;
        let sizes = sizes
            .iter()
            .map(|d| self.argument(d, true, scope))
            .collect::<Fallible<Vec<_>>>()?;
        Ok(Ty::Sized(Box::new(item), sizes))
    }

    pub fn argument(&self, arg: &Type, constant: bool, scope: TypeScope<'_>) -> Fallible<Ty> {
        if !constant {
            return self.ty(arg, scope);
        }
        match arg {
            Type::Const(n, _) => Ok(Ty::Nat(*n)),
            Type::Named(n, args)
                if args.is_empty()
                    && scope.params.iter().any(|p| p.constant && p.text == n.text) =>
            {
                Ok(Ty::ConstParam(n.text.clone()))
            }
            Type::Named(n, args)
                if args.is_empty()
                    && let Some(val) = self.const_values.get(&n.text) =>
            {
                match val {
                    shiki_syntax::Constant::Literal(shiki_syntax::Literal::Int(v))
                        if (0..=i64::from(u32::MAX)).contains(v) =>
                    {
                        Ok(Ty::Nat(*v as usize))
                    }
                    shiki_syntax::Constant::Literal(shiki_syntax::Literal::Int(v)) => {
                        Err(Diagnostic::new(
                            "SHK-T002",
                            n.span,
                            format!(
                                "const '{}' has value {v}, expected a non-negative Nat up to {}",
                                display_name(&n.text),
                                u32::MAX
                            ),
                        ))
                    }
                    _ => Err(Diagnostic::new(
                        "SHK-T002",
                        n.span,
                        format!(
                            "const '{}' is not a non-negative integer Nat dimension",
                            display_name(&n.text)
                        ),
                    )),
                }
            }
            _ => Err(Diagnostic::new(
                "SHK-T002",
                arg.span().unwrap_or_default(),
                "expected a decimal Nat or a const parameter",
            )),
        }
    }

    pub(super) fn projection(&self, path: &Name, scope: TypeScope<'_>) -> Fallible<Ty> {
        let (owner, item) = path.text.split_once('.').unwrap();
        if owner == "Self" {
            return scope
                .items
                .and_then(|s| s.get(item))
                .cloned()
                .ok_or_else(|| trait_error(path, "associated type is not declared here"));
        }
        let mut candidates = scope.bounds.iter().filter(|(p, b)| {
            p.text == owner
                && self
                    .traits
                    .get(&b.text)
                    .is_some_and(|t| t.items.contains(item))
        });
        let Some((_, bound)) = candidates.next() else {
            return Err(trait_error(
                path,
                "associated type requires a matching trait bound",
            ));
        };
        if candidates.next().is_some() {
            return Err(trait_error(path, "ambiguous associated type"));
        }
        Ok(Ty::Projection(
            owner.into(),
            bound.text.clone(),
            item.into(),
        ))
    }

    pub(super) fn collect_aliases(&mut self, program: &Program) -> Fallible<()> {
        fn dependencies<'a>(ty: &'a Type, deps: &mut Vec<&'a str>) {
            match ty {
                Type::Named(name, args) => {
                    deps.push(&name.text);
                    for t in args {
                        dependencies(t, deps);
                    }
                }
                Type::Function(args, result, _) => {
                    for t in args {
                        dependencies(t, deps);
                    }
                    dependencies(result, deps);
                }
                _ => {}
            }
        }
        fn visit(
            g: &mut Globals<'_>,
            alias: &TypeAlias,
            map: &HashMap<&str, &TypeAlias>,
            active: &mut HashSet<String>,
        ) -> Fallible<()> {
            if g.aliases.contains_key(&alias.name.text) {
                return Ok(());
            }
            if active.len() >= 64 || !active.insert(alias.name.text.clone()) {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    alias.name.span,
                    "cyclic or deeply nested type alias",
                ));
            }
            let mut deps = vec![];
            dependencies(&alias.target, &mut deps);
            for dep in deps {
                if let Some(inner) = map.get(dep) {
                    visit(g, inner, map, active)?;
                }
            }
            let target = g.ty(&alias.target, TypeScope::plain(&alias.generics))?;
            active.remove(&alias.name.text);
            g.aliases.insert(alias.name.text.clone(), target);
            Ok(())
        }
        let map = program
            .aliases
            .iter()
            .map(|a| (a.name.text.as_str(), a))
            .collect();
        for alias in &program.aliases {
            visit(self, alias, &map, &mut HashSet::new())?;
        }
        Ok(())
    }

    // Bound expansion before cloning. A small chain of aliases such as
    // A[T] = (T,T), B[T] = A[A[T]] must not create exponential trees.
    pub(super) fn expand_alias(&self, name: &Name, args: &[Ty], target: &Ty) -> Fallible<Ty> {
        fn fits(ty: &Ty, params: &[String], args: &[Ty], budget: &mut usize, depth: usize) -> bool {
            if *budget == 0 || depth > 96 {
                return false;
            }
            *budget -= 1;
            let mut child = |t: &Ty| fits(t, params, args, budget, depth + 1);
            match ty {
                Ty::Param(n) | Ty::ConstParam(n) => params
                    .iter()
                    .position(|p| p == n)
                    .is_none_or(|i| fits(&args[i], &[], &[], budget, depth + 1)),
                Ty::Shape(_, fields) | Ty::Named(_, fields) => fields.iter().all(child),
                Ty::Sized(t, dims) => child(t) && dims.iter().all(child),
                Ty::Shared(_, t)
                | Ty::Array(t)
                | Ty::Iterator(t)
                | Ty::Option(t)
                | Ty::Deque(t)
                | Ty::BinaryHeap(t)
                | Ty::Soa(t)
                | Ty::Slice(t)
                | Ty::Set(t)
                | Ty::EnumSet(t) => child(t),
                Ty::Map(a, b) | Ty::EnumMap(a, b) | Ty::Result(a, b) => child(a) && child(b),
                Ty::Function(parameters, result, _) => {
                    child(result) && parameters.iter().all(child)
                }
                _ => true,
            }
        }
        let params = &self.parameters[&name.text];
        if !fits(target, params, args, &mut 4096, 0) {
            return Err(Diagnostic::new(
                "SHK-T002",
                name.span,
                "type alias expansion limit exceeded",
            ));
        }
        Ok(target.substitute(&mut |leaf| match leaf {
            Ty::Param(n) | Ty::ConstParam(n) => {
                params.iter().position(|p| p == n).map(|i| args[i].clone())
            }
            _ => None,
        }))
    }
}
