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
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Var(usize),
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(n) => f.write_str(n),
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
    fn any_var(&self, pred: impl Fn(usize) -> bool + Copy) -> bool {
        match self {
            Self::Var(i) => pred(*i),
            Self::Option(t) => t.any_var(pred),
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
        match t {
            Ty::Var(i) if self.0[*i].is_some() => self.resolve(self.0[*i].as_ref().unwrap()),
            Ty::Option(t) => Ty::Option(Box::new(self.resolve(t))),
            Ty::Result(t, e) => Ty::Result(Box::new(self.resolve(t)), Box::new(self.resolve(e))),
            _ => t.clone(),
        }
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
            (Ty::Option(a), Ty::Option(b)) => self.unify(a, b, span),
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
                fields.insert(field.text.clone(), g.ty(ty)?);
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
                let types = fields.iter().map(|t| g.ty(t)).collect::<Fallible<_>>()?;
                g.variants
                    .insert(v.text.clone(), (e.name.text.clone(), types));
                tags.push(v.text.clone());
            }
            g.enums.insert(e.name.text.clone(), tags);
        }
        for f in &program.functions {
            unique(&mut values, &f.name)?;
            let mut seen = HashSet::new();
            let mut params = vec![];
            for (n, t) in &f.params {
                unique(&mut seen, n)?;
                params.push(g.ty(t)?);
            }
            let result = f
                .result
                .as_ref()
                .map(|t| g.ty(t))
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

    pub fn ty(&self, syntax: &Type) -> Fallible<Ty> {
        let name = &syntax.name.text;
        let span = syntax.name.span;
        if !self.names.contains(name) {
            return Err(Diagnostic::new(
                "SHK-N001",
                span,
                format!("unknown type '{name}'"),
            ));
        }
        let args = &syntax.args;
        Ok(match (name.as_str(), args.as_slice()) {
            ("Option", [t]) => Ty::Option(Box::new(self.ty(t)?)),
            ("Result", [t, e]) => Ty::Result(Box::new(self.ty(t)?), Box::new(self.ty(e)?)),
            ("Option" | "Result", _) | (_, [_, ..]) => {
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
