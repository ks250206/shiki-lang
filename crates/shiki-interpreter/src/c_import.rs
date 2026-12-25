//! ADR 0375. `extern "C"` declarations beyond the shape that the frozen
//! checker accepts: up to eight parameters, `std.ffi.CInt`, output arrays.
//!
//! The Stage 0 seed (ADR 0310) parses every such declaration but its checker
//! stops at two parameters and a scalar result. [`prepare`] therefore gives a
//! declaration an ordinary body that fits every result type. The seed then
//! checks names, types, effects and calls as for any async function, and
//! [`Checked::c_import_errors`] checks the C signature of the resolved types.
//! The body never runs: the evaluator calls the host instead.
use crate::{
    Checked, Ty,
    types::{Globals, ModuleLayout, Signature},
};
use shiki_syntax::{
    Diagnostic, Dtype, Expr, ExprKind, Fallible, Function, Literal, Name, Program, Span, TUPLE,
};

/// The most Shiki parameters of a declaration. An array takes two C arguments.
pub const MAX_PARAMS: usize = 8;
const BODY: &str = "\0extern C";
const MESSAGE: &str = "extern C expects an ASCII name, up to eight Int, CInt, Bool, F32, F64, array or Out parameters and a scalar return, or (scalar, arrays...) with one array for each Out parameter";

/// Whether a linked name is `local` of `std.ffi`. The seed joins the parts
/// of a module path with `::`, the self-hosted compiler with `.`.
pub(crate) fn is_ffi(name: &str, local: &str) -> bool {
    name.strip_prefix("std::ffi::")
        .or_else(|| name.strip_prefix("std.ffi::"))
        == Some(local)
}

/// Whether a call of `f` runs foreign code.
pub fn is_c_import(f: &Function) -> bool {
    f.extern_c
        || f.asynchronous
            && matches!(&f.body.kind, ExprKind::Call(_, args)
                if matches!(args.as_slice(), [Expr { kind: ExprKind::Lit(Literal::String(s)), .. }]
                    if s.as_ref() == BODY))
}

/// Replace the declarations of a linked program, before its check. Part of
/// [`crate::prepare_host`]. A loader that does not use it calls this.
pub fn prepare(program: &mut Program) {
    for f in program.functions.iter_mut().filter(|f| f.extern_c) {
        // The seed treats an entry point separately. Leave it to its error.
        if matches!(f.name.text.as_str(), "main" | "@::main") {
            continue;
        }
        // An empty span at the end of the name: editor queries for the name
        // still find the declaration, and errors stay in the right file.
        let span = Span {
            start: f.name.span.end,
            ..f.name.span
        };
        let err = Name {
            text: "Err".into(),
            span,
            public: false,
        };
        let text = Expr {
            kind: ExprKind::Lit(Literal::String(BODY.into())),
            span,
        };
        f.body = Expr {
            kind: ExprKind::Call(err.into(), vec![text]),
            span,
        };
        f.extern_c = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Int,
    /// `std.ffi.CInt`, the C type `int`.
    CInt,
    Bool,
    F32,
    F64,
}

impl Scalar {
    fn of(ty: &Ty) -> Option<Self> {
        Some(match ty {
            Ty::Int => Self::Int,
            Ty::Bool => Self::Bool,
            Ty::F64 => Self::F64,
            Ty::Narrow(Dtype::F32) => Self::F32,
            Ty::Named(n, args) if is_ffi(n, "CInt") && args.is_empty() => Self::CInt,
            _ => return None,
        })
    }

    /// Array elements have one contiguous layout on both sides.
    fn element(ty: &Ty) -> Option<Self> {
        Self::of(ty).filter(|t| *t != Self::CInt)
    }

    /// The name of the type in a policy.
    pub fn label(self) -> &'static str {
        match self {
            Self::Int => "Int",
            Self::CInt => "CInt",
            Self::Bool => "Bool",
            Self::F32 => "F32",
            Self::F64 => "F64",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
    Scalar(Scalar),
    Array(Scalar),
    Out(Scalar),
}

impl Param {
    fn of(ty: &Ty) -> Option<Self> {
        match ty {
            Ty::Array(t) => Scalar::element(t).map(Self::Array),
            Ty::Named(n, args) if is_ffi(n, "Out") => match args.as_slice() {
                [t] => Scalar::element(t).map(Self::Out),
                _ => None,
            },
            _ => Scalar::of(ty).map(Self::Scalar),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Scalar(t) => t.label().into(),
            Self::Array(t) => format!("Array[{}]", t.label()),
            Self::Out(t) => format!("Out[{}]", t.label()),
        }
    }
}

/// The C prototype of a declaration, or `None` if it has none.
pub(crate) fn prototype(signature: &Signature<'_>) -> Option<(Vec<Param>, Scalar)> {
    let name = signature.function.name.text.rsplit("::").next().unwrap();
    if name == "main"
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || signature.params.len() > MAX_PARAMS
    {
        return None;
    }
    let params = signature
        .params
        .iter()
        .map(Param::of)
        .collect::<Option<Vec<_>>>()?;
    let outputs = params.iter().filter_map(|p| match p {
        Param::Out(t) => Some(*t),
        _ => None,
    });
    let Ty::Result(ok, error) = &signature.result else {
        return None;
    };
    if **error != Ty::String {
        return None;
    }
    let result = match ok.as_ref() {
        Ty::Named(n, fields) if n == TUPLE => {
            let (first, arrays) = fields.split_first()?;
            let same = outputs.map(Some).eq(arrays.iter().map(|t| match t {
                Ty::Array(t) => Scalar::element(t),
                _ => None,
            }));
            if arrays.is_empty() || !same {
                return None;
            }
            first
        }
        _ if outputs.count() > 0 => return None,
        ty => ty,
    };
    Some((params, Scalar::of(result)?))
}

impl Checked<'_> {
    pub(crate) fn c_import_errors(&self) -> Vec<Diagnostic> {
        invalid(self.program, &self.globals)
    }
}

fn invalid(program: &Program, globals: &Globals<'_>) -> Vec<Diagnostic> {
    program
        .functions
        .iter()
        .filter(|f| is_c_import(f))
        .filter(|f| {
            let signature = globals.functions.get(&f.name.text);
            signature.is_none_or(|s| prototype(s).is_none())
        })
        .map(|f| Diagnostic::new("SHK-T011", f.name.span, MESSAGE))
        .collect()
}

/// The invalid declarations of a program that the seed rejects for another
/// reason, such as a call. Only the declared types matter here.
pub(crate) fn declaration_errors(program: &Program) -> Vec<Diagnostic> {
    declarations(program, ModuleLayout::ByFile)
}

fn declarations(program: &Program, layout: ModuleLayout) -> Vec<Diagnostic> {
    if !program.functions.iter().any(is_c_import) {
        return vec![];
    }
    Globals::collect(program, layout).map_or_else(|_| vec![], |globals| invalid(program, &globals))
}

/// Complete the `result` of a seed check that does not go through
/// [`crate::check()`]: the first error in source order, which can be an
/// invalid declaration of a [`prepare`]d program.
pub(crate) fn verify<T>(
    program: &Program,
    layout: ModuleLayout,
    result: Fallible<T>,
) -> Fallible<T> {
    let invalid = declarations(program, layout).into_iter().next();
    match (invalid, result) {
        (Some(d), Ok(_)) => Err(d),
        (Some(d), Err(e)) if d.span < e.span => Err(d),
        (_, result) => result,
    }
}
