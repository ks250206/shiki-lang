use shiki_syntax::*;
use std::{
    collections::{HashMap, HashSet},
    fmt,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Unit,
    Never,
    Int,
    F64,
    Bool,
    Char,
    String,
    Named(String),
    Param(String),
    Array(Box<Ty>),
    Iterator(Box<Ty>),
    Function(Vec<Ty>, Box<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Var(usize),
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(n) | Self::Param(n) => f.write_str(n),
            Self::Array(t) => write!(f, "Array[{t}]"),
            Self::Iterator(t) => write!(f, "Iterator[{t}]"),
            Self::Function(params, result) => {
                f.write_str("fn(")?;
                for (i, ty) in params.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{ty}")?;
                }
                write!(f, ") -> {result}")
            }
            Self::Option(t) => write!(f, "Option[{t}]"),
            Self::Result(t, e) => write!(f, "Result[{t}, {e}]"),
            Self::Var(_) => f.write_str("_"),
            _ => write!(f, "{self:?}"),
        }
    }
}

impl Ty {
    pub fn of(value: &Literal) -> Self {
        match value {
            Literal::Unit => Self::Unit,
            Literal::Int(_) => Self::Int,
            Literal::Float(_) => Self::F64,
            Literal::Bool(_) => Self::Bool,
            Literal::Char(_) => Self::Char,
            Literal::String(_) => Self::String,
        }
    }
    pub fn numeric(&self) -> bool {
        matches!(self, Self::Int | Self::F64)
    }
    // Rebuild a type while substituting only the selected leaves. Declared
    // parameters are rigid inside a body and freshened at each call site.
    fn substitute(&self, replace: &impl Fn(&Ty) -> Option<Ty>) -> Ty {
        let sub = |t: &Ty| t.substitute(replace);
        match self {
            Self::Array(t) => Self::Array(Box::new(sub(t))),
            Self::Iterator(t) => Self::Iterator(Box::new(sub(t))),
            Self::Option(t) => Self::Option(Box::new(sub(t))),
            Self::Result(t, e) => Self::Result(Box::new(sub(t)), Box::new(sub(e))),
            Self::Function(params, r) => {
                Self::Function(params.iter().map(sub).collect(), Box::new(sub(r)))
            }
            _ => replace(self).unwrap_or_else(|| self.clone()),
        }
    }
    fn any_var(&self, pred: impl Fn(usize) -> bool + Copy) -> bool {
        match self {
            Self::Var(i) => pred(*i),
            Self::Option(t) | Self::Array(t) | Self::Iterator(t) => t.any_var(pred),
            Self::Function(p, r) => p.iter().any(|t| t.any_var(pred)) || r.any_var(pred),
            Self::Result(t, e) => t.any_var(pred) || e.any_var(pred),
            _ => false,
        }
    }
    pub fn ambiguous(&self) -> bool {
        self.any_var(|_| true)
    }
}

#[derive(Default)]
pub struct Inference(Vec<Option<Ty>>);
impl Inference {
    pub fn fresh(&mut self) -> Ty {
        self.0.push(None);
        Ty::Var(self.0.len() - 1)
    }

    pub fn resolve(&self, t: &Ty) -> Ty {
        t.substitute(&|leaf| match leaf {
            Ty::Var(i) => self.0[*i].as_ref().map(|v| self.resolve(v)),
            _ => None,
        })
    }

    pub fn unify(&mut self, expected: &Ty, actual: &Ty, span: Span) -> Fallible<()> {
        let left = self.resolve(expected);
        let right = self.resolve(actual);
        if left == right {
            return Ok(());
        }
        match (&left, &right) {
            (Ty::Var(i), t) | (t, Ty::Var(i)) if !t.any_var(|j| j == *i) => {
                self.0[*i] = Some(t.clone());
                Ok(())
            }
            (Ty::Option(a), Ty::Option(b))
            | (Ty::Array(a), Ty::Array(b))
            | (Ty::Iterator(a), Ty::Iterator(b)) => self.unify(a, b, span),
            (Ty::Function(a, r), Ty::Function(b, s)) if a.len() == b.len() => {
                for (x, y) in a.iter().zip(b) {
                    self.unify(x, y, span)?;
                }
                self.unify(r, s, span)
            }
            (Ty::Result(a, e), Ty::Result(b, f)) => {
                self.unify(a, b, span)?;
                self.unify(e, f, span)
            }
            _ => Err(Diagnostic::new(
                "SHK-T001",
                span,
                format!("expected {left}, found {right}"),
            )),
        }
    }
}

pub struct Signature<'a> {
    pub function: &'a Function,
    pub params: Vec<Ty>,
    pub result: Ty,
}

impl Signature<'_> {
    pub fn instantiate(&self, inf: &mut Inference) -> Ty {
        let vars: HashMap<_, _> = self
            .function
            .generics
            .iter()
            .map(|n| (&n.text, inf.fresh()))
            .collect();
        let ty = Ty::Function(self.params.clone(), Box::new(self.result.clone()));
        ty.substitute(&|leaf| match leaf {
            Ty::Param(n) => Some(vars[n].clone()),
            _ => None,
        })
    }
}

#[derive(Default)]
pub struct Globals<'a> {
    pub functions: HashMap<String, Signature<'a>>,
    pub records: HashMap<String, HashMap<String, Ty>>,
    pub enums: HashMap<String, Vec<String>>,
    variants: HashMap<String, (String, Vec<Ty>)>,
    names: HashSet<String>,
}

pub fn unique(names: &mut HashSet<String>, name: &Name) -> Fallible<()> {
    if names.insert(name.text.clone()) {
        Ok(())
    } else {
        Err(Diagnostic::new(
            "SHK-N002",
            name.span,
            format!("duplicate name '{}'", name.text),
        ))
    }
}

pub fn tag(path: &str) -> &str {
    path.rsplit('.').next().unwrap()
}

impl<'a> Globals<'a> {
    pub fn collect(program: &'a Program) -> Fallible<Self> {
        let mut g = Self::default();
        for name in [
            "Unit", "Never", "Int", "I64", "F64", "Bool", "String", "Char", "Option", "Result",
            "Array", "Iterator",
        ] {
            g.names.insert(name.into());
        }
        for name in program
            .structs
            .iter()
            .map(|s| &s.name)
            .chain(program.enums.iter().map(|e| &e.name))
        {
            unique(&mut g.names, name)?;
        }
        let mut values: HashSet<_> = ["Some", "None", "Ok", "Err", "println", "print"]
            .map(String::from)
            .into();
        for s in &program.structs {
            let mut fields = HashMap::new();
            let mut seen = HashSet::new();
            for (field, ty) in &s.fields {
                unique(&mut seen, field)?;
                fields.insert(field.text.clone(), g.ty(ty, &[])?);
            }
            g.records.insert(s.name.text.clone(), fields);
        }
        for e in &program.enums {
            let mut tags = vec![];
            for (v, fields) in &e.variants {
                unique(&mut values, v)?;
                if !v.text.starts_with(char::is_uppercase) {
                    return Err(Diagnostic::new(
                        "SHK-N003",
                        v.span,
                        "variant name must start with an uppercase letter",
                    ));
                }
                let types = fields
                    .iter()
                    .map(|t| g.ty(t, &[]))
                    .collect::<Fallible<_>>()?;
                g.variants
                    .insert(v.text.clone(), (e.name.text.clone(), types));
                tags.push(v.text.clone());
            }
            g.enums.insert(e.name.text.clone(), tags);
        }
        for f in &program.functions {
            unique(&mut values, &f.name)?;
            let mut generic_names = HashSet::new();
            for n in &f.generics {
                unique(&mut generic_names, n)?;
                if g.names.contains(&n.text) || f.test || f.name.text == "main" {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        n.span,
                        "invalid or shadowed type parameter",
                    ));
                }
            }
            let mut seen = HashSet::new();
            let mut params = vec![];
            for (n, t) in &f.params {
                unique(&mut seen, n)?;
                params.push(g.ty(t, &f.generics)?);
            }
            let result = f
                .result
                .as_ref()
                .map(|t| g.ty(t, &f.generics))
                .transpose()?
                .unwrap_or(Ty::Unit);
            if f.test && (!params.is_empty() || result != Ty::Unit) {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    f.name.span,
                    "@test requires a parameterless Unit function",
                ));
            }
            g.functions.insert(
                f.name.text.clone(),
                Signature {
                    function: f,
                    params,
                    result,
                },
            );
        }
        Ok(g)
    }

    pub fn ty(&self, syntax: &Type, generics: &[Name]) -> Fallible<Ty> {
        let resolve = |t: &Type| self.ty(t, generics);
        let (ident, args) = match syntax {
            Type::Named(n, args) => (n, args),
            Type::Function(params, r) => {
                return Ok(Ty::Function(
                    params.iter().map(resolve).collect::<Fallible<_>>()?,
                    Box::new(resolve(r)?),
                ));
            }
        };
        let name = &ident.text;
        let span = ident.span;
        if args.is_empty() && generics.iter().any(|g| g.text == *name) {
            return Ok(Ty::Param(name.clone()));
        }
        if !self.names.contains(name) {
            return Err(Diagnostic::new(
                "SHK-N001",
                span,
                format!("unknown type '{name}'"),
            ));
        }
        Ok(match (name.as_str(), args.as_slice()) {
            ("Option", [t]) => Ty::Option(Box::new(resolve(t)?)),
            ("Result", [t, e]) => Ty::Result(Box::new(resolve(t)?), Box::new(resolve(e)?)),
            ("Array", [t]) => Ty::Array(Box::new(resolve(t)?)),
            ("Iterator", [t]) => Ty::Iterator(Box::new(resolve(t)?)),
            ("Option" | "Result" | "Array" | "Iterator", _) | (_, [_, ..]) => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    span,
                    format!("wrong number of type arguments for {name}"),
                ));
            }
            ("Unit", []) => Ty::Unit,
            ("Never", []) => Ty::Never,
            ("Int" | "I64", []) => Ty::Int,
            ("F64", []) => Ty::F64,
            ("Bool", []) => Ty::Bool,
            ("String", []) => Ty::String,
            ("Char", []) => Ty::Char,
            _ => Ty::Named(name.clone()),
        })
    }

    // Instantiate the prelude constructors afresh at each use.
    pub fn constructor(&self, name: &Name, inf: &mut Inference) -> Fallible<(Ty, Vec<Ty>)> {
        let variant = tag(&name.text);
        let (owner, ty, params) = match variant {
            "Some" | "None" => {
                let t = inf.fresh();
                (
                    "Option",
                    Ty::Option(Box::new(t.clone())),
                    if variant == "Some" { vec![t] } else { vec![] },
                )
            }
            "Ok" | "Err" => {
                let t = inf.fresh();
                let e = inf.fresh();
                (
                    "Result",
                    Ty::Result(Box::new(t.clone()), Box::new(e.clone())),
                    vec![if variant == "Ok" { t } else { e }],
                )
            }
            _ => {
                let (owner, params) = self.variants.get(variant).ok_or_else(|| unknown(name))?;
                (owner.as_str(), Ty::Named(owner.clone()), params.clone())
            }
        };
        if let Some((prefix, _)) = name.text.split_once('.')
            && prefix != owner
        {
            return Err(unknown(name));
        }
        Ok((ty, params))
    }
}

pub fn unknown(name: &Name) -> Diagnostic {
    Diagnostic::new(
        "SHK-N001",
        name.span,
        format!("unknown name '{}'", name.text),
    )
}

impl Globals<'_> {
    pub fn variant_count(&self, variant: &str) -> usize {
        match variant {
            "Some" | "None" | "Ok" | "Err" => 2,
            _ => self.enums[&self.variants[variant].0].len(),
        }
    }
}

impl Globals<'_> {
    pub fn equatable(&self, ty: &Ty, seen: &mut HashSet<String>) -> bool {
        match ty {
            Ty::Param(_) | Ty::Iterator(_) | Ty::Function(_, _) => false,
            Ty::Array(t) | Ty::Option(t) => self.equatable(t, seen),
            Ty::Result(t, e) => self.equatable(t, seen) && self.equatable(e, seen),
            Ty::Named(n) if seen.insert(n.clone()) => {
                if let Some(fields) = self.records.get(n) {
                    fields.values().all(|t| self.equatable(t, seen))
                } else {
                    self.enums[n]
                        .iter()
                        .all(|tag| self.variants[tag].1.iter().all(|t| self.equatable(t, seen)))
                }
            }
            _ => true,
        }
    }
}
