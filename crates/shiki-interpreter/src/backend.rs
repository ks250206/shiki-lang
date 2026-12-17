//! Lower checked Shiki to structured Rust, then use rustc's MIR and LLVM.
//! Only compiler-generated identifiers and escaped literal tokens enter the output.
mod direct;
use crate::{Checked, types::tag};
use shiki_syntax::*;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

/// How many nodes have each span: expressions, and binders of a name
/// (parameters, `let`s and the patterns of `let`, `for`, `match` and
/// closures), in every function, method and default body of `program`
/// (ADR 0231).
///
/// `let mut x = x`, which rebinds a pattern's `mut x` (ADR 0118) with the
/// binder's span, is the binder's own node: the variable keeps one type
/// (ADR 0233).
fn nodes(program: &Program) -> HashMap<Span, usize> {
    let mut count: HashMap<Span, usize> = HashMap::new();
    // The rebinding reads still to visit, by span.
    let mut rebinds: HashMap<Span, usize> = HashMap::new();
    let functions = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .chain(program.traits.iter().flat_map(|t| &t.defaults));
    for f in functions {
        for (n, _) in &f.params {
            *count.entry(n.span).or_default() += 1;
        }
        let clauses = f.requires.iter().chain(&f.ensures).chain(&f.decreases);
        for e in clauses.chain([&f.body]) {
            e.any(&mut |e| {
                if matches!(e.kind, ExprKind::Var(_))
                    && let Some(pending) = rebinds.get_mut(&e.span)
                    && *pending > 0
                {
                    *pending -= 1;
                    return false;
                }
                *count.entry(e.span).or_default() += 1;
                let mut names = vec![];
                match &e.kind {
                    ExprKind::Block(stmts, _) => {
                        for st in stmts {
                            match st {
                                Statement::Let { name, value, .. } if rebinding(name, value) => {
                                    *rebinds.entry(name.span).or_default() += 1;
                                }
                                Statement::Let { name, .. } => names.push(name),
                                Statement::Bind(p, ..) => names.extend(p.bindings()),
                                _ => {}
                            }
                        }
                    }
                    ExprKind::For(p, ..) => names.extend(p.bindings()),
                    ExprKind::Match(_, arms) => {
                        for arm in arms {
                            names.extend(arm.pattern.bindings());
                        }
                    }
                    ExprKind::Closure(c) => names.extend(c.params.iter().map(|(n, _)| n)),
                    _ => {}
                }
                for n in names {
                    *count.entry(n.span).or_default() += 1;
                }
                false
            });
        }
    }
    count
}

/// Whether the runtime keeps the tag `text` as a constant.
fn static_tag(text: &str) -> bool {
    matches!(
        text,
        "Some" | "None" | "Ok" | "Err" | "Less" | "Equal" | "Greater" | TUPLE
    )
}

/// Whether `let name = value` is `let mut x = x` rebinding a pattern's
/// `mut x` at the binder's span (ADR 0118).
fn rebinding(name: &Name, value: &Expr) -> bool {
    value.span == name.span && matches!(&value.kind, ExprKind::Var(v) if v.text == name.text)
}

/// The iteration counter of a loop's cancellation check (`checkpoint`).
const LOOP_TICKS: &str = "let mut _ticks=0u32;";

/// `stop(body)` for a loop, or `stop_at(body, label)` for a labeled one.
fn stop_call(body: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("stop_at({body},{label})"),
        None => format!("stop({body})"),
    }
}

fn local(n: &str) -> String {
    let mut s = String::from("v");
    for b in n.bytes() {
        write!(s, "{b:02x}").unwrap();
    }
    s
}
fn lit(l: &Literal) -> String {
    let value = match l {
        Literal::Unit => "Unit".to_string(),
        Literal::Int(i) => format!("Int({i})"),
        Literal::Fixed(i) => format!("Fixed(Box::new(Fixed::{i:?}))"),
        Literal::Narrow(dt, f) => format!("Narrow(Dtype::{dt:?},f64::from_bits({}))", f.to_bits()),
        Literal::Bool(b) => format!("Bool({b})"),
        Literal::Float(f) => format!("Float(f64::from_bits({}))", f.to_bits()),
        Literal::String(s) => format!("String({s:?}.into())"),
        Literal::Char(c) => format!("Char({c:?})"),
    };
    format!("V::Lit(Literal::{value})")
}
fn enum_layout_expr(layout: &crate::value::EnumLayout) -> String {
    let variants = layout
        .variants
        .iter()
        .map(|v| format!("{v:?}.into()"))
        .collect::<Vec<_>>()
        .join(",");
    format!("value::EnumLayout::new({:?},vec![{variants}])", layout.name)
}
struct Lower<'a> {
    checked: &'a Checked<'a>,
    locals: HashSet<String>,
    mode: Mode,
    imports: HashMap<&'a str, usize>,
    pending: Vec<usize>,
    unsupported: Option<Diagnostic>,
    /// The index of each synchronous function by name: a call to one names
    /// its Rust function `f{i}` instead of matching the name (ADR 0156).
    synchronous: HashMap<&'a str, usize>,
    /// A WASI module, which has no file access (ADR 0183).
    wasm: bool,
    /// Host operations that an enclosing handler of the task being lowered
    /// answers, as in `Http.handle(Http.get(..), get)` (ADR 0183).
    answered: Vec<&'static str>,
    /// Whether `F64` values are always plain floats, so that the generated
    /// code computes them natively: no gradient can track them (ADR 0231).
    floats: bool,
    /// The function that `method` runs for a receiver type and a method
    /// name, `None` where that arm is not a plain method (ADR 0231).
    statics: HashMap<(String, String), Option<String>>,
    /// Every method name that `method` matches before the built-ins.
    method_names: HashSet<String>,
    /// The declarations of the function being lowered whose values it
    /// holds in Rust scalar variables (ADR 0231).
    natives: HashMap<Span, Scalar>,
    /// How many expressions and binders of the whole program have each
    /// span. Generated functions share spans, and with them the types the
    /// checker records, so only a span of one node has a reliable type.
    nodes: HashMap<Span, usize>,
    /// The layouts that struct literals build records with, by record name
    /// and sorted field names: `REC{i}` in the generated code (ADR 0233).
    layouts: HashMap<(String, Vec<String>), usize>,
    /// The tags that variant constructors use: `TAG{i}` (ADR 0233).
    tags: HashMap<String, usize>,
}

/// A type whose values the generated code can hold as Rust scalars inside
/// an expression (ADR 0231).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Scalar {
    Int,
    Float,
    Bool,
    Char,
}

impl Scalar {
    /// The function that reads the scalar of a value of this type.
    fn read(self) -> &'static str {
        match self {
            Self::Int => "int_of",
            Self::Float => "float_of",
            Self::Bool => "bool_of",
            Self::Char => "char_of",
        }
    }
    /// The function that reads an element of an array of this type.
    fn element(self) -> &'static str {
        match self {
            Self::Int => "int_at",
            Self::Float => "float_at",
            Self::Bool => "bool_at",
            Self::Char => "char_at",
        }
    }
    /// The function that writes an element of an array of this type.
    fn put(self) -> &'static str {
        match self {
            Self::Int => "int_put",
            Self::Float => "float_put",
            Self::Bool => "bool_put",
            Self::Char => "char_put",
        }
    }
    /// The Rust type of a scalar.
    fn rust(self) -> &'static str {
        match self {
            Self::Int => "i64",
            Self::Float => "f64",
            Self::Bool => "bool",
            Self::Char => "char",
        }
    }
    /// The value of a scalar.
    fn wrap(self, code: &str) -> String {
        let kind = match self {
            Self::Int => "Int",
            Self::Float => "Float",
            Self::Bool => "Bool",
            Self::Char => "Char",
        };
        format!("V::Lit(Literal::{kind}({code}))")
    }
}

/// One step of a place that a read borrows (ADR 0233).
enum PlaceRead<'e> {
    /// A field and the record (or tuple) type that has it.
    Field(String, &'e str),
    Index(&'e Expr),
}

/// A step of an assignment target whose types are known (ADR 0233): a
/// field and the record or tuple type that has it, or the `k`th index.
enum PlaceWrite<'e> {
    Field(String, &'e str),
    Index(usize, &'e Expr),
}

/// `a op b` on two scalars of type `ty` with the runtime's checks, or
/// `None` for an operator the runtime implements otherwise.
fn scalar_op(ty: Scalar, op: &str, a: &str, b: &str, s: Span) -> Option<String> {
    Some(match (ty, op) {
        (Scalar::Int, "&" | "|" | "^") | (Scalar::Float, "+" | "-" | "*" | "/" | "%") => {
            format!("({{let a={a};let b={b};a{op}b}})")
        }
        (Scalar::Float, "**") => format!("fmath::pow({a},{b})"),
        (Scalar::Int, _) => {
            let f = match op {
                "+" => "int_add",
                "-" => "int_sub",
                "*" => "int_mul",
                "/" => "int_div",
                "%" => "int_rem",
                "**" => "int_pow",
                "<<" => "int_shl",
                ">>" => "int_shr",
                _ => return None,
            };
            format!("{f}({a},{b},{s:?})?")
        }
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Sync,
    Task,
    Producer,
}

/// The runtime modules of a full-runtime program (ADR 0220).
struct Modules {
    standard: std::collections::BTreeSet<&'static str>,
    codec: bool,
    files: bool,
    entropy: bool,
    environment: bool,
}

/// The program-independent part of a full-runtime program: the runtime
/// modules, then the small runtime of `compiled.rs.in` (ADR 0220).
fn runtime_source(modules: &Modules) -> String {
    let mut out = String::from(
        "#![allow(unused,unreachable_code,unused_parens,unexpected_cfgs)]\nextern crate self as shiki_syntax;\n",
    );
    out.push_str(include_str!("../../shiki-syntax/src/core_types.rs"));
    for (name, body) in [
        ("value", include_str!("value.rs")),
        ("array", include_str!("array.rs")),
        ("bulk", include_str!("bulk.rs")),
        ("cursor", include_str!("cursor.rs")),
        ("portable", include_str!("portable.rs")),
        ("ownership", include_str!("ownership.rs")),
        ("atomic", include_str!("atomic.rs")),
        ("autodiff", include_str!("autodiff.rs")),
        ("basics", include_str!("basics.rs")),
        ("science", include_str!("science.rs")),
        ("tensor", include_str!("tensor.rs")),
        ("graph", include_str!("graph.rs")),
        ("linear", include_str!("linear.rs")),
        ("operations", include_str!("operations.rs")),
        ("hooks", include_str!("hooks.rs")),
        ("queue", include_str!("queue.rs")),
        ("soa", include_str!("soa.rs")),
        ("fmath", include_str!("fmath.rs")),
    ] {
        writeln!(out, "pub mod {name} {{\n{body}\n}}").unwrap();
    }
    if modules.codec {
        writeln!(out, "pub mod codec {{\n{}\n}}", include_str!("codec.rs")).unwrap();
        // Non-generic entries, as those of compiled.rs.in (ADR 0231).
        out.push_str("#[inline(never)] pub fn codec_run(shape:&codec::Shape,name:&str,args:&[V],d:usize,s:Span)->Eval{shape.run_args(&mut Engine(d),name,args,s)}\n");
        if modules.standard.contains("formats") {
            out.push_str("#[inline(never)] pub fn format_convert(shape:&codec::Shape,name:&str,input:&V,d:usize,s:Span)->Eval{standard::formats::convert(&mut Engine(d),shape,name,input,s)}\n");
        }
    }
    if modules.files {
        writeln!(
            out,
            "mod suggest {{\n{}\n}}\nmod types {{ pub(crate) const FILE_METADATA: &str = {:?}; }}",
            include_str!("../../shiki-syntax/src/suggest.rs"),
            crate::types::FILE_METADATA
        )
        .unwrap();
        // The stream types and their operations, without the policy
        // methods of the interpreter's host.
        let streams = include_str!("host/io.rs");
        let streams = streams[..streams.find("\nimpl Policy {").unwrap()].replace(
            "use super::{Control, Policy, Result, Value, string};",
            "use super::{Result, Value, string};",
        );
        out.push_str(
            &include_str!("files.rs.in")
                .replace("include!(\"@FILES@\");", include_str!("host/files.rs"))
                .replace("include!(\"@IO@\");", &streams),
        );
    }
    if !modules.standard.is_empty() {
        out.push_str("pub mod standard { mod common {\n");
        out.push_str(include_str!("standard/common.rs"));
        out.push_str("} use common::*;\n");
        if modules.files {
            out.push_str("pub(crate) use common::{BYTE_LIMIT, array, array_slice, bytes};\npub(crate) use binary::TextEncoding;\n");
            if !modules.standard.contains("binary") {
                writeln!(
                    out,
                    "pub(crate) mod binary {{\n{}\n}}",
                    include_str!("standard/binary.rs")
                )
                .unwrap();
            }
        }
        if modules.standard.contains("discrete") {
            writeln!(
                out,
                "mod sparse {{\n{}\n}}\nmod evolution {{\n{}\n}}",
                include_str!("standard/sparse.rs"),
                include_str!("standard/evolution.rs")
            )
            .unwrap();
        }
        if modules.standard.contains("sciformat") {
            writeln!(
                out,
                "mod tiff {{\n{}\n}}\nmod parquet {{\n{}\n}}\nmod netcdf {{\n{}\n}}",
                include_str!("standard/tiff.rs"),
                include_str!("standard/parquet.rs"),
                include_str!("standard/netcdf.rs")
            )
            .unwrap();
        }
        for name in &modules.standard {
            if matches!(*name, "files" | "entropy" | "environment") {
                continue;
            }
            if *name == "cnn" {
                writeln!(out, "mod onnx {{\n{}\n}}", include_str!("standard/onnx.rs")).unwrap();
            }
            let body = match *name {
                "cnn" => include_str!("standard/cnn.rs"),
                "formats" => include_str!("standard/formats.rs"),
                "calendar" => include_str!("standard/calendar.rs"),
                "webform" => include_str!("standard/webform.rs"),
                "plot" => include_str!("standard/plot.rs"),
                "binary" => include_str!("standard/binary.rs"),
                "compress" => include_str!("standard/compress.rs"),
                "pattern" => include_str!("standard/pattern.rs"),
                "exact" => include_str!("standard/exact.rs"),
                "raster" => include_str!("standard/raster.rs"),
                "safetensors" => include_str!("standard/safetensors.rs"),
                "sciformat" => include_str!("standard/sciformat.rs"),
                "discrete" => include_str!("standard/discrete.rs"),
                "eis" => include_str!("standard/eis.rs"),
                "inference" => include_str!("standard/inference.rs"),
                "random" => include_str!("standard/random.rs"),
                "digest" => include_str!("standard/digest.rs"),
                "serde" => include_str!("standard/serde.rs"),
                // RustCrypto in place of the interpreter's aws-lc (ADR 0182).
                "crypto" => include_str!("standard/crypto_portable.rs"),
                _ => unreachable!(),
            };
            writeln!(out, "pub mod {name} {{\n{body}\n}}").unwrap();
        }
        out.push_str("}\n");
    }
    out.push_str(include_str!("compiled.rs.in"));
    if modules.entropy {
        out.push_str(include_str!("entropy.rs.in"));
    }
    // The policy's environment variables (ADR 0209).
    if modules.environment {
        out.push_str(include_str!("environment.rs.in"));
    }
    out
}

/// The standard modules of the runtime library: those that need no Cargo
/// dependency (ADR 0220).
const LIBRARY: [&str; 8] = [
    "cnn",
    "digest",
    "discrete",
    "eis",
    "inference",
    "random",
    "serde",
    "webform",
];

/// The start of a program's own part, which names the runtime library as
/// `shiki_syntax` like the runtime names itself (ADR 0220).
const LINKED_HEADER: &str = "#![allow(unused,unreachable_code,unused_parens,unexpected_cfgs)]\nextern crate shiki_runtime as shiki_syntax;\nuse shiki_syntax::*;\n";

/// The program's entry points, which the runtime library calls back.
const LINKED_ENTRY: &str =
    "fn link(){shiki_syntax::link(shiki_syntax::Program{call,method,producer,task,fail})}\n";

/// A program as Rust source (ADR 0155, 0220).
pub struct Lowered {
    /// The whole program as one crate.
    pub code: String,
    /// Whether the crate asks for LLVM optimization: a direct unit with
    /// loops.
    pub optimize: bool,
    /// A full-runtime program's own part, which links the crate of
    /// [`runtime_library`] named `shiki_runtime` in place of the runtime
    /// modules that `code` carries.
    pub linked: Option<String>,
}

/// The source of the runtime library that full-runtime programs link
/// (ADR 0220): every runtime module that needs no Cargo dependency, those
/// of the Cargo `features` (ADR 0230), and the entry points through which
/// it calls back into the program. Programs with the same features link
/// the same library, native and WASM.
pub fn runtime_library(features: &[&'static str]) -> String {
    let mut standard: std::collections::BTreeSet<&'static str> = LIBRARY.into_iter().collect();
    for &feature in features {
        standard.insert(feature);
        // The scientific formats need only the compression dependency.
        if feature == "compress" {
            standard.insert("sciformat");
        }
    }
    let mut out = runtime_source(&Modules {
        standard,
        codec: true,
        files: features.contains(&"files"),
        entropy: features.contains(&"entropy"),
        environment: features.contains(&"environment"),
    });
    out.push_str(include_str!("linked.rs.in"));
    out
}

impl Checked<'_> {
    /// Whether any code takes a gradient. Inside its callback an `F64` can
    /// be a tracked value (ADR 0165), which the generated code must not
    /// read as a plain float (ADR 0231).
    fn uses_gradients(&self) -> bool {
        let found = |e: &Expr| {
            e.any(&mut |x: &Expr| {
                matches!(&x.kind, ExprKind::Method(_, n, _)
                    if matches!(n.text.as_str(), "grad" | "value_and_grad" | "hvp" | "second_derivative"))
            })
        };
        self.program
            .functions
            .iter()
            .chain(self.program.impls.iter().flat_map(|i| &i.methods))
            .chain(self.globals.inherited.iter().map(|(_, _, f)| *f))
            .any(|f| {
                f.requires
                    .iter()
                    .chain(&f.ensures)
                    .chain(&f.decreases)
                    .chain([&f.body])
                    .any(found)
            })
    }

    /// Only these closed, compiler-selected runtime features need Cargo.
    pub fn runtime_features(&self) -> Vec<&'static str> {
        // Only modules with external standalone dependencies need Cargo features.
        // The pure-Rust format codecs only need flate2, which `compress` enables.
        let mut features: Vec<&'static str> = self
            .runtime
            .iter()
            .map(|&name| {
                if name == "sciformat" {
                    "compress"
                } else {
                    name
                }
            })
            .filter(|&name| {
                !matches!(
                    name,
                    "discrete"
                        | "cnn"
                        | "eis"
                        | "inference"
                        | "random"
                        | "digest"
                        | "webform"
                        | "serde"
                )
            })
            .collect();
        features.sort_unstable();
        features.dedup();
        features
    }

    fn entry(&self) -> Fallible<&str> {
        let main = self
            .globals
            .functions
            .get("main")
            .or_else(|| self.globals.functions.get("@::main"))
            .ok_or_else(|| Diagnostic::new("SHK-N001", Span::default(), "missing main function"))?;
        if !main.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                main.function.name.span,
                "main must take no arguments",
            ));
        }
        Ok(&main.function.name.text)
    }

    /// Produce a standalone compilation unit with the versioned runtime ABI.
    pub fn lower(&self) -> Fallible<String> {
        self.lower_located("")
    }

    /// `lower` with the source table of [`source_table`], so that runtime
    /// errors name the file, line and column (ADR 0128).
    pub fn lower_located(&self, table: &str) -> Fallible<String> {
        let mut code = self.lower_runtime(Some(self.entry()?))?;
        locate(&mut code, table, &self.program.shifted);
        Ok(code)
    }

    /// Use Rust scalars for a closed subset. The entry point and every
    /// function have already passed the same checks as the full backend.
    /// The flag requests LLVM optimization only for direct units with loops.
    /// Generators, async functions and `defer` are rejected only where they
    /// are reachable from the entry (ADR 0090).
    pub fn lower_native(&self) -> Fallible<(String, bool)> {
        self.lower_native_located("")
    }

    /// `lower_native` with the source table of [`source_table`] (ADR 0128).
    pub fn lower_native_located(&self, table: &str) -> Fallible<(String, bool)> {
        self.lower_target(table, false)
    }

    /// `lower_native_located` for a WASI module, which has no file access
    /// (ADR 0183).
    pub fn lower_wasm_located(&self, table: &str) -> Fallible<(String, bool)> {
        self.lower_target(table, true)
    }

    fn lower_target(&self, table: &str, wasm: bool) -> Fallible<(String, bool)> {
        let lowered = self.lower_linked(table, wasm)?;
        Ok((lowered.code, lowered.optimize))
    }

    /// `lower_native_located` or `lower_wasm_located`, with the program's
    /// own part for the runtime library when the program uses the full
    /// runtime (ADR 0220).
    pub fn lower_linked(&self, table: &str, wasm: bool) -> Fallible<Lowered> {
        let name = self.entry()?;
        if let Some((mut code, optimize)) = direct::lower(self, name) {
            locate(&mut code, table, &self.program.shifted);
            return Ok(Lowered {
                code,
                optimize,
                linked: None,
            });
        }
        let (mut code, runtime) = self.lower_parts(Some(name), wasm)?;
        locate(&mut code, table, &self.program.shifted);
        // The library of the program's Cargo features holds every runtime
        // module the program uses (ADR 0230).
        let linked = Some(format!("{LINKED_HEADER}{}{LINKED_ENTRY}", &code[runtime..]));
        code.push_str("fn link(){}\n");
        Ok(Lowered {
            code,
            optimize: false,
            linked,
        })
    }

    /// Why `lower_native` falls back to the full runtime: `None` when the
    /// program compiles to the direct subset, otherwise the first construct
    /// outside it (`shiki build --explain`).
    pub fn explain_native(&self) -> Fallible<Option<(Span, String)>> {
        Ok(direct::explain(self, self.entry()?)
            .map(|(span, reason)| (self.program.origin(span), reason)))
    }

    /// Standalone library source, with no command entry or process exits.
    /// The caller supplies a trap boundary and checked foreign adapters.
    pub fn lower_library(&self) -> Fallible<String> {
        if !self.runtime_features().is_empty() {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "library exports require a standalone runtime without Cargo features",
            ));
        }
        self.lower_runtime(None)
    }

    fn lower_runtime(&self, main: Option<&str>) -> Fallible<String> {
        self.lower_program(main, false)
    }

    fn lower_program(&self, main: Option<&str>, wasm: bool) -> Fallible<String> {
        let (mut out, _) = self.lower_parts(main, wasm)?;
        if main.is_some() {
            // One crate links its own entry points (ADR 0220).
            out.push_str("fn link(){}\n");
        }
        Ok(out)
    }

    /// The runtime modules a program carries: the standard modules it uses,
    /// the codec runtime and file access (ADR 0183).
    fn runtime_modules(&self, wasm: bool) -> Modules {
        let files = self.runtime.contains("files") && !wasm;
        Modules {
            standard: self.runtime.iter().copied().collect(),
            codec: !self.globals.codecs.is_empty() || files,
            files,
            entropy: self.runtime.contains("entropy"),
            environment: self.runtime.contains("environment") && !wasm,
        }
    }

    /// The generated code and the length of its leading runtime part, which
    /// depends only on the runtime modules (ADR 0220).
    fn lower_parts(&self, main: Option<&str>, wasm: bool) -> Fallible<(String, usize)> {
        let modules = self.runtime_modules(wasm);
        let (files, entropy, environment) = (modules.files, modules.entropy, modules.environment);
        let mut out = runtime_source(&modules);
        let runtime = out.len();
        let mut funcs = String::new();
        let mut tasks = String::new();
        let mut producers = String::new();
        let mut methods = String::new();
        let mut wild_methods = String::new();
        let mut task_methods = String::new();
        let mut wild_task_methods = String::new();
        let mut owners = String::new();
        // The owners that `methods` and `task_methods` name.
        let mut owned: HashSet<&str> = HashSet::new();
        // A program lowers only the functions that its entry reaches: the
        // entry and the generated functions of its own source (`T@try_from`,
        // ...) are the roots, and any other function is lowered when emitted
        // code first names it (ADR 0211). A library keeps every function of
        // its own source. Ghost fns are never executed (ADR 0074).
        let root = |f: &Function| {
            f.name.span.file == 0
                && !f.ghost
                && main.is_none_or(|main| f.name.text == main || f.name.text.contains('@'))
        };
        let mut lower = Lower {
            checked: self,
            locals: HashSet::new(),
            natives: HashMap::new(),
            nodes: nodes(self.program),
            mode: Mode::Sync,
            // Imported modules may also expose privileged async operations.
            // Only queue helpers referenced by emitted code. Removing from
            // imports when scheduled handles mutual recursion and repeats.
            imports: self
                .program
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| !root(f) && !(f.name.span.file == 0 && f.ghost))
                .map(|(i, f)| (f.name.text.as_str(), i))
                .collect(),
            pending: self
                .program
                .functions
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, f)| root(f))
                .map(|(i, _)| i)
                .collect(),
            unsupported: None,
            synchronous: self
                .program
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| !f.asynchronous && !f.extern_c && !f.ghost)
                .map(|(i, f)| (f.name.text.as_str(), i))
                .collect(),
            wasm,
            answered: Vec::new(),
            floats: !self.uses_gradients(),
            statics: HashMap::new(),
            method_names: HashSet::new(),
            layouts: HashMap::new(),
            tags: HashMap::new(),
        };
        lower.dispatch_table();
        for (i, imp) in self.program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                let id = format!("m{i}_{j}");
                // A standard-trait method runs under its hook name, and every
                // one is callable by name for static dispatch (ADR 0104).
                let hook = self.globals.hooks.get(&(std::ptr::from_ref(f) as usize));
                let task = f.asynchronous && f.effects.async_callback;
                if let Some(hook) = hook {
                    // The hook comes first in `call`, so its name keeps the match.
                    lower.synchronous.remove(hook.function().as_str());
                    if task {
                        writeln!(tasks, "{:?}=>Box::pin({id}(a,d)),", hook.function()).unwrap();
                    } else {
                        writeln!(funcs, "{:?}=>{id}(a,d),", hook.function()).unwrap();
                    }
                }
                if task {
                    // An async method prepares its task (ADR 0200); one of a
                    // built-in type runs under its qualified name (ADR 0174).
                    let (owner, name) =
                        hook.map_or((&imp.target.text, &f.name.text), |h| (&h.owner, &h.name));
                    if owner == "*" {
                        writeln!(
                            wild_task_methods,
                            "(_,{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                        )
                        .unwrap();
                    } else {
                        owned.insert(owner.as_str());
                        writeln!(
                            task_methods,
                            "({owner:?},{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                        )
                        .unwrap();
                    }
                } else if hook.is_none_or(|h| h.receiver) {
                    let (owner, name) =
                        hook.map_or((&imp.target.text, &f.name.text), |h| (&h.owner, &h.name));
                    if owner == "*" {
                        writeln!(
                            wild_methods,
                            "(_,{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                        )
                        .unwrap();
                    } else {
                        owned.insert(owner.as_str());
                        writeln!(
                            methods,
                            "({owner:?},{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                        )
                        .unwrap();
                    }
                }
                lower.unit(&mut out, &id, f, None);
            }
        }
        // Default method bodies of traits, shared by every impl that does
        // not define them.
        let mut defaults: HashMap<usize, String> = HashMap::new();
        for (owner, name, f) in &self.globals.inherited {
            owned.insert(owner.as_str());
            let key = std::ptr::from_ref(*f) as usize;
            let next = defaults.len();
            let id = defaults.entry(key).or_insert_with(|| {
                let id = format!("t{next}");
                lower.unit(&mut out, &id, f, None);
                id
            });
            if f.asynchronous {
                if owner == "*" {
                    writeln!(
                        wild_task_methods,
                        "(_,{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                    )
                    .unwrap();
                } else {
                    writeln!(
                        task_methods,
                        "({owner:?},{name:?})=>{{a.insert(0,v);Box::pin({id}(a,d+1))}},"
                    )
                    .unwrap();
                }
            } else if owner == "*" {
                writeln!(
                    wild_methods,
                    "(_,{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                )
                .unwrap();
            } else {
                writeln!(
                    methods,
                    "({owner:?},{name:?})=>{{a.insert(0,v);Ok({id}(a,d+1)?)}},"
                )
                .unwrap();
            }
        }
        methods.push_str(&wild_methods);
        task_methods.push_str(&wild_task_methods);
        if !self.globals.codecs.is_empty() {
            // Named data shapes, each built on first use (ADR 0204).
            let mut helpers = Vec::new();
            let named = self.codec_named_source(&mut helpers);
            for f in helpers {
                lower.reference(&f);
            }
            let mut entries = String::new();
            for (i, (name, source)) in named.iter().enumerate() {
                writeln!(out, "fn codec_shape_{i}()->codec::Shape{{{source}}}").unwrap();
                writeln!(
                    entries,
                    "({name:?},(Default::default(),codec_shape_{i} as fn()->codec::Shape)),"
                )
                .unwrap();
            }
            writeln!(
                out,
                "type CodecCell=(std::sync::Arc<std::sync::OnceLock<codec::Shape>>,fn()->codec::Shape);\nfn codec_lookup(name:&str)->Option<codec::ShapeRef>{{static CELLS:std::sync::OnceLock<HashMap<&'static str,CodecCell>>=std::sync::OnceLock::new();let cells=CELLS.get_or_init(||HashMap::from([{entries}]));cells.get(name).map(|(cell,build)|codec::ShapeRef::lazy(name,cell.clone(),*build))}}\nfn codec_ref(name:&str)->codec::ShapeRef{{codec_lookup(name).expect(\"checked data shape\")}}"
            )
            .unwrap();
        }
        // A codec runs the functions its schema names (`@serde(default =
        // f)`) by name.
        for schema in self.globals.codecs.values() {
            let mut helpers = Vec::new();
            schema.collect_functions(&mut helpers);
            for f in helpers {
                lower.reference(&f);
            }
        }
        while let Some(i) = lower.pending.pop() {
            let f = &self.program.functions[i];
            if f.extern_c {
                return Err(Diagnostic::new(
                    "SHK-B001",
                    f.name.span,
                    "extern C requires the native interpreter",
                ));
            }
            if f.asynchronous {
                writeln!(tasks, "{:?}=>Box::pin(f{i}(a,d)),", f.name.text).unwrap();
            } else {
                writeln!(funcs, "{:?}=>f{i}(a,d),", f.name.text).unwrap();
            }
            if f.generator {
                writeln!(
                    producers,
                    "{:?}=>Box::pin(gen{i}(args,d,sink,s)),",
                    f.name.text
                )
                .unwrap();
            }
            let producer = f.generator.then_some(i);
            lower.unit(&mut out, &format!("f{i}"), f, producer);
        }
        if let Some(error) = lower.unsupported {
            return Err(error);
        }
        // The owner of a variant only selects one of these methods: the
        // variants of an enum without any keep the empty owner, which reaches
        // the same builtin methods (ADR 0211). A tag that `hooks::value_owner`
        // knows keeps its owner too.
        for e in &self.program.enums {
            let builtin = |tag: &str| matches!(tag, "Some" | "None" | "Ok" | "Err" | TUPLE);
            if !owned.contains(e.name.text.as_str())
                && !e.variants.iter().any(|(v, _)| builtin(&v.text))
            {
                continue;
            }
            for (v, _) in &e.variants {
                writeln!(owners, "{:?}=>{:?},", v.text, e.name.text).unwrap();
            }
        }
        // The record layouts and variant tags that the program builds values
        // with, each allocated once (ADR 0233).
        lower.shared_names(&mut out);
        // An operation used as a function value (ADR 0154).
        for op in &self.program.operations {
            writeln!(
                funcs,
                "{0:?}=>finish(perform({0:?},a,d.saturating_sub(1),{1:?})),",
                op.name.text, op.name.span
            )
            .unwrap();
        }
        writeln!(out,r#"
fn dispatch(n:&str,a:Vec<V>,d:usize)->V{{must(call(n,a,d))}}
fn call(n:&str,a:Vec<V>,d:usize)->Fallible<V>{{match n{{ {funcs} _=>unreachable!() }} }}
fn task(n:&str,a:Vec<V>,d:usize)->portable::Job<'static>{{match n{{ {tasks} _=>unreachable!() }} }}
fn producer(n:&str,args:Arc<Captures>,d:usize,sink:Emitter,s:Span)->portable::Job<'static>{{
 match n{{ {producers} _=>unreachable!() }}
}}
fn method(v:V,n:&str,mut a:Vec<V>,d:usize,s:Span)->Eval{{
 let owner=match &v{{ V::Record(t,..)=>t.as_str(), V::Variant(t,..)=>match t.as_str(){{ {owners} _=>"" }},V::Lit(l) if hooks::is_hook(n)=>hooks::literal_owner(l).unwrap_or(""),_=>"" }};
 let owner=if owner.is_empty()&&hooks::qualified(n){{hooks::value_owner(&v).unwrap_or("")}}else{{owner}};
 match (owner,n){{ {methods} _=>builtin(v,n,a,d,s) }}
}}
#[allow(unused_mut,unused_variables)]
fn method_task(v:V,n:&str,mut a:Vec<V>,d:usize)->portable::Job<'static>{{
 let owner=match &v{{ V::Record(t,..)=>t.as_str(), V::Variant(t,..)=>match t.as_str(){{ {owners} _=>"" }},_=>"" }};
 let owner=if owner.is_empty()&&hooks::qualified(n){{hooks::value_owner(&v).unwrap_or("")}}else{{owner}};
 match (owner,n){{ {task_methods} _=>unreachable!("checked async method") }}
}}
"#).unwrap();
        let Some(main) = main else {
            return Ok((out, runtime));
        };
        out.push_str(
            r#"
fn fail(d: Diagnostic) -> ! {
    release_files();
    // `Cli.exit` unwound the program (ADR 0209).
    if let Some(&(site, code)) = cli::STATUS.get()
        && d.code == "SHK-R011"
        && d.span == site
    {
        std::process::exit(i32::from(code))
    }
    match shiki_located(d.span.file, d.span.start) {
        Some(at) => eprintln!("{at}: error[{}]: {}", d.code, d.message),
        None => eprintln!(
            "{}:{}:{}: error[{}]: {}",
            d.span.file, d.span.start, d.span.end, d.code, d.message
        ),
    }
    std::process::exit(1)
}
// The main thread ran out of stack below the last call (ADR 0159).
fn stack_trap(site: Span) -> ! {
    fail(Diagnostic::new("SHK-R005", site, "call depth limit exceeded"))
}
"#,
        );
        writeln!(
            out,
            r#"#[unsafe(no_mangle)] pub extern "C" fn shiki_abi_version()->u32{{{}}}"#,
            crate::ABI_VERSION
        )
        .unwrap();
        // The file grants of `--policy FILE`, and the temporary entries the
        // program leaves, removed when it ends (ADR 0183).
        // The random grant of the same policy (ADR 0188).
        // The environment grant too (ADR 0209).
        let grant = [
            (files, "host::grant();"),
            (entropy, "entropy::grant();"),
            (environment, "environment::grant();"),
        ]
        .iter()
        .filter(|(used, _)| *used)
        .map(|(_, call)| *call)
        .collect::<String>();
        writeln!(out, "fn grant_files(){{{grant}}}").unwrap();
        if files {
            out.push_str("fn release_files(){host::release()}\n");
        } else {
            out.push_str("fn release_files(){}\n");
        }
        let sig = &self.globals.functions[main];
        if sig.function.asynchronous {
            writeln!(
                out,
                "fn main(){{link();big_stack(shiki_main,stack_trap)}}\nfn shiki_main(){{grant_files();let value=must(portable::block_on(task({main:?},vec![],0)));release_files();"
            )
            .unwrap();
        } else {
            writeln!(
                out,
                "fn main(){{link();big_stack(shiki_main,stack_trap)}}\nfn shiki_main(){{grant_files();let value=dispatch({main:?},vec![],0);release_files();"
            )
            .unwrap();
        }
        // Both entry kinds report any `Err` or `None` from main as SHK-R011 (ADR 0114).
        if matches!(&sig.result, crate::Ty::Result(..)) {
            writeln!(out, r#"if variant(&value,"Err"){{fail(Diagnostic::new("SHK-R011",{:?},part(&value,0).to_string()))}}"#, sig.function.name.span).unwrap();
        } else if matches!(&sig.result, crate::Ty::Option(_)) {
            writeln!(out, r#"if variant(&value,"None"){{fail(Diagnostic::new("SHK-R011",{:?},"main returned None".to_string()))}}"#, sig.function.name.span).unwrap();
        } else {
            out.push_str("let _=value;");
        }
        out.push_str("}\n");
        Ok((out, runtime))
    }
}
/// Rust source for the table of an executable's sources (ADR 0128): each
/// file's display path, the byte offsets where its lines start, the offset
/// and extra byte count of each multi-byte character, and its length.
/// `sources` are the paths and texts in file-index order; the line starts
/// follow the CLI's own rule for diagnostics.
pub fn source_table(sources: &[(String, Vec<usize>, &str)]) -> String {
    let mut out = String::from("static SHIKI_SOURCES:&[(&str,&[u32],&[(u32,u8)],u32)]=&[");
    for (path, lines, text) in sources {
        write!(out, "({path:?},&{lines:?},&[").unwrap();
        for (i, c) in text.char_indices().filter(|(_, c)| !c.is_ascii()) {
            write!(out, "({i},{}),", c.len_utf8() - 1).unwrap();
        }
        writeln!(out, "],{}),", text.len()).unwrap();
    }
    out.push_str("];\n");
    out
}

/// Append the source table and the lookup that runtime errors use.
fn locate(code: &mut String, table: &str, shifted: &[(Span, usize)]) {
    if table.is_empty() {
        code.push_str("static SHIKI_SOURCES:&[(&str,&[u32],&[(u32,u8)],u32)]=&[];\n");
    } else {
        code.push_str(table);
    }
    // Moved copies of source text (ADR 0161): file, region and source offset.
    code.push_str("static SHIKI_SHIFTED:&[(usize,usize,usize,usize)]=&[");
    for (r, source) in shifted {
        write!(code, "({},{},{},{source}),", r.file, r.start, r.end).unwrap();
    }
    code.push_str("];\n");
    code.push_str(
        r#"
/// `path:line:column` of a byte offset, as `shiki run` reports it (ADR 0128).
/// `shiki run` asks for byte offsets instead, which it maps itself.
#[cold]
fn shiki_located(file: usize, byte: usize) -> Option<String> {
    if std::env::var_os("SHIKI_RUNTIME_SPANS").is_some() {
        return None;
    }
    let byte = SHIKI_SHIFTED
        .iter()
        .find(|&&(f, lo, hi, _)| f == file && lo <= byte && byte <= hi)
        .map_or(byte, |&(_, lo, _, source)| byte - lo + source);
    let &(path, lines, wide, len) = SHIKI_SOURCES.get(file)?;
    let mut byte = u32::try_from(byte).unwrap_or(u32::MAX).min(len);
    let i = wide.partition_point(|&(at, _)| at < byte);
    if let Some(&(at, extra)) = i.checked_sub(1).map(|i| &wide[i])
        && byte <= at + u32::from(extra)
    {
        byte = at;
    }
    let row = lines.partition_point(|&start| start <= byte).checked_sub(1)?;
    let start = lines[row];
    let first = wide.partition_point(|&(at, _)| at < start);
    let last = wide.partition_point(|&(at, _)| at < byte);
    let extra: u32 = wide[first..last].iter().map(|&(_, e)| u32::from(e)).sum();
    Some(format!("{path}:{}:{}", row + 1, byte - start - extra + 1))
}
"#,
    );
}

impl Lower<'_> {
    /// The arms of the generated `method`, in its order: which function
    /// each receiver type and method name selects, so that a call on a
    /// receiver of a known type runs it directly, and the names that leave
    /// a call to the built-in methods (ADR 0231).
    fn dispatch_table(&mut self) {
        let checked = self.checked;
        let arm = |this: &mut Self, owner: &str, name: &str, id: Option<String>| {
            this.method_names.insert(name.to_owned());
            this.statics
                .entry((owner.to_owned(), name.to_owned()))
                .or_insert(id);
        };
        for (i, imp) in checked.program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                let hook = checked.globals.hooks.get(&(std::ptr::from_ref(f) as usize));
                if f.asynchronous && f.effects.async_callback || !hook.is_none_or(|h| h.receiver) {
                    continue;
                }
                let (owner, name) =
                    hook.map_or((&imp.target.text, &f.name.text), |h| (&h.owner, &h.name));
                let id = (hook.is_none() && !f.asynchronous).then(|| format!("m{i}_{j}"));
                arm(self, owner, name, id);
            }
        }
        let mut defaults: HashMap<usize, usize> = HashMap::new();
        for (owner, name, f) in &checked.globals.inherited {
            let next = defaults.len();
            let k = *defaults
                .entry(std::ptr::from_ref(*f) as usize)
                .or_insert(next);
            if !f.asynchronous {
                arm(self, owner, name, Some(format!("t{k}")));
            }
        }
    }

    /// Whether method `name` of `e` is a built-in one because `e` is a
    /// collection, such as an array or a map: the generated `method`
    /// selects a user method for a collection only under a trait's
    /// qualified name (ADR 0174) or from a blanket impl.
    fn collection(&self, e: &Expr, name: &str) -> bool {
        use crate::Ty::*;
        !crate::hooks::qualified(name)
            && !self
                .statics
                .contains_key(&("*".to_owned(), name.to_owned()))
            && self.nodes.get(&e.span) == Some(&1)
            && matches!(
                self.checked.type_at(e.span),
                Some(
                    Array(_)
                        | Sized(..)
                        | Map(..)
                        | Set(_)
                        | Deque(_)
                        | BinaryHeap(_)
                        | EnumSet(_)
                        | EnumMap(..)
                )
            )
    }

    /// The scalar type of `e`, if the generated code may compute it as a
    /// Rust scalar (ADR 0231).
    fn scalar(&self, e: &Expr) -> Option<Scalar> {
        if self.checked.rewrite(e).is_some() {
            return None;
        }
        self.scalar_at(e.span)
    }

    /// The scalar type recorded at `span`, for an expression or a
    /// declaration.
    fn scalar_at(&self, span: Span) -> Option<Scalar> {
        if self.nodes.get(&span) != Some(&1) {
            return None;
        }
        self.ty_scalar(self.checked.type_at(span)?)
    }

    /// The scalar of the type `ty`, if values of it may be Rust scalars.
    fn ty_scalar(&self, ty: &crate::Ty) -> Option<Scalar> {
        match ty {
            crate::Ty::Int => Some(Scalar::Int),
            crate::Ty::F64 if self.floats => Some(Scalar::Float),
            crate::Ty::Bool => Some(Scalar::Bool),
            crate::Ty::Char => Some(Scalar::Char),
            _ => None,
        }
    }

    /// The scalar element type of the array of type `ty`.
    fn element_scalar(&self, ty: &crate::Ty) -> Option<Scalar> {
        let crate::Ty::Array(t) = ty else {
            return None;
        };
        self.ty_scalar(t)
    }

    /// The scalar element type of the array a `for` loop walks, when the
    /// loop may walk it by index (ADR 0231).
    fn walked(&self, items: &Expr, spec: &LoopSpec) -> Option<Scalar> {
        if !spec.invariants.is_empty()
            || spec.decreases.is_some()
            || self.checked.rewrite(items).is_some()
            || self.nodes.get(&items.span) != Some(&1)
        {
            return None;
        }
        self.element_scalar(self.checked.type_at(items.span)?)
    }

    /// The scalar element type of the array that the local `n` holds, for
    /// an element assignment `n[i] = ..` (ADR 0231).
    fn local_elements(&self, n: &Name) -> Option<Scalar> {
        if !self.locals.contains(&n.text) || self.native_local(n).is_some() {
            return None;
        }
        let declared = self.checked.definition(n.span)?;
        if self.nodes.get(&declared) != Some(&1) {
            return None;
        }
        self.element_scalar(self.checked.type_at(declared)?)
    }

    /// The scalar type of the Rust variable that holds the local `n`
    /// reads or assigns, if it holds a Rust scalar instead of a value.
    fn native_local(&self, n: &Name) -> Option<Scalar> {
        if self.natives.is_empty() {
            return None;
        }
        self.natives.get(&self.checked.definition(n.span)?).copied()
    }

    /// The `for` loops that count over a range of Ints natively.
    fn counted<'e>(
        &self,
        items: &'e Expr,
        spec: &LoopSpec,
    ) -> Option<(&'e str, &'e Expr, &'e Expr)> {
        if !spec.invariants.is_empty() || spec.decreases.is_some() {
            return None;
        }
        let ExprKind::Binary(op, lo, hi) = &items.kind else {
            return None;
        };
        (matches!(op.as_str(), "..<" | "..=")
            && self.checked.rewrite(items).is_none()
            && self.scalar(lo) == Some(Scalar::Int)
            && self.scalar(hi) == Some(Scalar::Int))
        .then_some((op.as_str(), &**lo, &**hi))
    }

    /// The declarations of a function body, and of its parameters, that
    /// the generated code may hold as Rust scalars: a `let`, a parameter
    /// or the variable of a counted `for` loop of a scalar type, bound
    /// nowhere else and used by no closure, which captures values
    /// (ADR 0231).
    fn native_locals<'n>(
        &self,
        params: impl Iterator<Item = &'n Name>,
        body: &Expr,
    ) -> HashMap<Span, Scalar> {
        let mut candidates = HashMap::new();
        let mut captured = HashSet::new();
        for n in params {
            if let Some(ty) = self.scalar_at(n.span) {
                candidates.insert(n.span, ty);
            }
        }
        let checked = self.checked;
        body.any(&mut |e| {
            match &e.kind {
                ExprKind::Block(stmts, _) => {
                    for st in stmts {
                        if let Statement::Let { name, .. } = st
                            && let Some(ty) = self.scalar_at(name.span)
                        {
                            candidates.insert(name.span, ty);
                        }
                    }
                }
                ExprKind::For(p, items, spec, _) => {
                    if let PatKind::Bind(n) = &p.kind {
                        if self.counted(items, spec).is_some() {
                            candidates.insert(n.span, Scalar::Int);
                        } else if let Some(ty) = self.walked(items, spec)
                            && self.scalar_at(n.span) == Some(ty)
                        {
                            candidates.insert(n.span, ty);
                        }
                    }
                }
                ExprKind::Closure(c) => {
                    c.body.any(&mut |x| {
                        match &x.kind {
                            ExprKind::Var(n) => captured.extend(checked.definition(n.span)),
                            ExprKind::Block(stmts, _) => {
                                for st in stmts {
                                    if let Statement::Assign(n, ..) = st {
                                        captured.extend(checked.definition(n.span));
                                    }
                                }
                            }
                            _ => {}
                        }
                        false
                    });
                }
                _ => {}
            }
            false
        });
        candidates.retain(|span, _| self.nodes.get(span) == Some(&1) && !captured.contains(span));
        candidates
    }

    /// Rust code computing `e`, of scalar type `ty`, as a Rust scalar.
    fn native(&mut self, e: &Expr, ty: Scalar) -> String {
        match self.native_step(e, ty) {
            Some(code) => code,
            None => match &e.kind {
                ExprKind::Var(n) if self.native_local(n).is_some() => local(&n.text),
                // A local is read in place.
                ExprKind::Var(n) if self.locals.contains(&n.text) => {
                    format!("{}(&{})", ty.read(), local(&n.text))
                }
                _ => format!("{}(&({}))", ty.read(), self.expr(e)),
            },
        }
    }

    /// `native` for the expressions whose operation itself runs natively:
    /// literals, operators, conversions and element reads of a local array.
    /// `None`, having lowered nothing, for any other expression.
    fn native_step(&mut self, e: &Expr, ty: Scalar) -> Option<String> {
        use ExprKind::*;
        if self.checked.rewrite(e).is_some() {
            return None;
        }
        let s = e.span;
        match &e.kind {
            Lit(l) => Some(match (self.checked.globals.literal(l, s), ty) {
                (Literal::Int(n), Scalar::Int) => format!("({n}i64)"),
                (Literal::Float(x), Scalar::Float) => format!("f64::from_bits({})", x.to_bits()),
                (Literal::Bool(b), Scalar::Bool) => b.to_string(),
                (Literal::Char(c), Scalar::Char) => format!("{c:?}"),
                _ => return None,
            }),
            Unary(op, x) if self.scalar(x) == Some(ty) => match (op.as_str(), ty) {
                ("-", Scalar::Int) => Some(format!("int_neg({},{s:?})?", self.native(x, ty))),
                ("-", Scalar::Float) | ("!", Scalar::Bool) | ("~", Scalar::Int) => {
                    let rust = if op == "-" { "-" } else { "!" };
                    Some(format!("({rust}{})", self.native(x, ty)))
                }
                _ => None,
            },
            Binary(op, l, r) if matches!(op.as_str(), "&&" | "||") => {
                if ty != Scalar::Bool
                    || self.scalar(l) != Some(Scalar::Bool)
                    || self.scalar(r) != Some(Scalar::Bool)
                {
                    return None;
                }
                Some(format!(
                    "({}{op}{})",
                    self.native(l, ty),
                    self.native(r, ty)
                ))
            }
            Binary(op, l, r) => {
                let operand = self.scalar(l)?;
                if self.scalar(r) != Some(operand) {
                    return None;
                }
                if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") {
                    // Bool has equality only.
                    if ty != Scalar::Bool
                        || operand == Scalar::Bool && !matches!(op.as_str(), "==" | "!=")
                    {
                        return None;
                    }
                    let (a, b) = (self.native(l, operand), self.native(r, operand));
                    return Some(format!("({{let a={a};let b={b};a{op}b}})"));
                }
                if operand != ty {
                    return None;
                }
                scalar_op(ty, op, "a", "b", s)?;
                let (a, b) = (self.native(l, ty), self.native(r, ty));
                scalar_op(ty, op, &a, &b, s)
            }
            // `xs.len()` of a local array reads its length in place.
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "len"
                    && ty == Scalar::Int
                    && let Var(v) = &x.kind
                    && self.locals.contains(&v.text)
                    && self.native_local(v).is_none()
                    && !self.moved(x)
                    && self.nodes.get(&x.span) == Some(&1)
                    && matches!(
                        self.checked.type_at(x.span),
                        Some(crate::Ty::Array(_) | crate::Ty::Sized(..))
                    )
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                Some(format!("array_len(&{})", local(&v.text)))
            }
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "to_f64"
                    && ty == Scalar::Float
                    && self.scalar(x) == Some(Scalar::Int)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                Some(format!("({} as f64)", self.native(x, Scalar::Int)))
            }
            // `xs[i]` on a local array reads the element without sharing
            // the array; an index that cannot assign leaves it unchanged.
            Index(a, i)
                if let Var(n) = &a.kind
                    && self.locals.contains(&n.text)
                    && !self.moved(a)
                    && self.nodes.get(&a.span) == Some(&1)
                    && matches!(self.checked.type_at(a.span), Some(crate::Ty::Array(_)))
                    && self.scalar(i) == Some(Scalar::Int)
                    && crate::eval::cannot_assign(i) =>
            {
                let index = self.native(i, Scalar::Int);
                Some(format!(
                    "{}(&{},{index},{:?})?",
                    ty.element(),
                    local(&n.text),
                    i.span
                ))
            }
            // A deeper place of a local is read through borrows (ADR 0233).
            Field(..) | Index(..) => self.borrowed_read(e, Some(ty)),
            // An F64 method without arguments that no user method shadows,
            // with the runtime's functions (`autodiff::function`,
            // `basics::number`) (ADR 0233).
            Method(x, n, args)
                if args.is_empty()
                    && ty == Scalar::Float
                    && self.scalar(x) == Some(Scalar::Float)
                    && !self.method_names.contains(&n.text)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                let f = match n.text.as_str() {
                    "sqrt" | "abs" | "floor" | "ceil" | "round" | "trunc" | "signum" => {
                        format!("f64::{}", n.text)
                    }
                    "exp" | "sin" | "cos" | "tanh" | "cbrt" | "exp2" => {
                        format!("fmath::{}", n.text)
                    }
                    "ln" => "fmath::log".into(),
                    "log2" | "log10" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" => {
                        format!("fmath::{}", n.text)
                    }
                    _ => return None,
                };
                Some(format!("{f}({})", self.native(x, Scalar::Float)))
            }
            _ => None,
        }
    }

    /// `x.f[i].g`: the local `x` and the steps of a read of one of its
    /// places, through fields of records and tuples and elements of arrays,
    /// that the generated code may borrow (ADR 0233). No index may assign
    /// or give up `x` or one of its fields, which the borrow keeps.
    fn place_read<'e>(&self, e: &'e Expr) -> Option<(&'e Name, Vec<PlaceRead<'e>>)> {
        let checked = self.checked;
        let mut steps = vec![];
        let mut at = e;
        let root = loop {
            if checked.rewrite(at).is_some() {
                return None;
            }
            match &at.kind {
                ExprKind::Field(base, n) => {
                    if self.nodes.get(&base.span) != Some(&1) {
                        return None;
                    }
                    let owner = match checked.type_at(base.span)? {
                        crate::Ty::Named(name, _)
                            if name == TUPLE || checked.globals.records.contains_key(name) =>
                        {
                            name.clone()
                        }
                        _ => return None,
                    };
                    steps.push(PlaceRead::Field(owner, &n.text));
                    at = base;
                }
                ExprKind::Index(base, i) => {
                    if self.nodes.get(&base.span) != Some(&1)
                        || !matches!(checked.type_at(base.span), Some(crate::Ty::Array(_)))
                        || self.scalar(i) != Some(Scalar::Int)
                        || !crate::eval::cannot_assign(i)
                    {
                        return None;
                    }
                    steps.push(PlaceRead::Index(i));
                    at = base;
                }
                ExprKind::Var(n)
                    if self.locals.contains(&n.text) && self.native_local(n).is_none() =>
                {
                    break n;
                }
                _ => return None,
            }
        };
        steps.reverse();
        let globals = &checked.globals;
        for step in &steps {
            if let PlaceRead::Index(i) = step
                && i.any(&mut |x| {
                    matches!(&x.kind, ExprKind::Var(m) if m.text == root.text
                        && (globals.moves.contains(&m.span) || globals.field_moves.contains(&m.span)))
                })
            {
                return None;
            }
        }
        Some((root, steps))
    }

    /// A read of a place of a local that borrows each step (see
    /// [`Self::place_read`]): a Rust scalar of type `scalar`, or a copy of
    /// the value when `scalar` is `None`. Indices are evaluated and checked
    /// in order, as the general path does. A read that moves the local
    /// (ADR 0105) releases it after the read; one that would give up a
    /// non-scalar value keeps the general path.
    fn borrowed_read(&mut self, e: &Expr, scalar: Option<Scalar>) -> Option<String> {
        let (root, steps) = self.place_read(e)?;
        let globals = &self.checked.globals;
        let moved = globals.moves.contains(&root.span);
        if scalar.is_none() && (moved || globals.field_moves.contains(&root.span)) {
            return None;
        }
        let (last, init) = steps.split_last()?;
        let id = local(&root.text);
        let mut code = format!("{{let r=&{id};");
        for step in init {
            match step {
                PlaceRead::Field(owner, f) => {
                    let field = self.field_of(owner, f);
                    write!(code, "let r={field};").unwrap();
                }
                PlaceRead::Index(i) => {
                    let index = self.native(i, Scalar::Int);
                    write!(code, "let r=item_ref(r,{index},{:?})?;", i.span).unwrap();
                }
            }
        }
        let value = match (last, scalar) {
            (PlaceRead::Field(owner, f), Some(ty)) => {
                format!("{}({})", ty.read(), self.field_of(owner, f))
            }
            (PlaceRead::Field(owner, f), None) => format!("{}.clone()", self.field_of(owner, f)),
            (PlaceRead::Index(i), Some(ty)) => {
                let index = self.native(i, Scalar::Int);
                format!("{}(r,{index},{:?})?", ty.element(), i.span)
            }
            (PlaceRead::Index(i), None) => {
                let index = self.native(i, Scalar::Int);
                format!("r.at({index},{:?})?", i.span)
            }
        };
        if moved {
            write!(code, "let x={value};{id}=UNIT;x}}").unwrap();
        } else {
            write!(code, "{value}}}").unwrap();
        }
        Some(code)
    }

    /// A reference to the field `f` of the record or tuple of type
    /// `owner` that `r` refers to. A record built with the layout of the
    /// program's struct literals has the field at a known slot (ADR 0233).
    fn field_of(&mut self, owner: &str, f: &str) -> String {
        self.field_access(owner, f, "", "r")
    }

    /// [`Self::field_of`] for a write: `suffix` is `_mut` for a mutable
    /// reference, which copies the record first if it is shared.
    fn field_access(&mut self, owner: &str, f: &str, suffix: &str, r: &str) -> String {
        if owner == TUPLE
            && let Ok(slot) = f.parse::<usize>()
        {
            return format!("tuple_ref{suffix}({r},{slot})");
        }
        let Some(fields) = self.checked.globals.records.get(owner) else {
            return format!("field_ref{suffix}({r},{f:?})");
        };
        let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();
        names.sort_unstable();
        let Ok(slot) = names.binary_search(&f) else {
            return format!("field_ref{suffix}({r},{f:?})");
        };
        let layout = self.layout(owner, &names);
        format!("field_in{suffix}({r},&{layout}.names,{slot},{f:?})")
    }

    /// The steps of the assignment target `x.f[i].g` and the scalar type of
    /// the place, when the place holds a scalar of a local whose type is
    /// known (ADR 0233).
    fn scalar_place<'e>(
        &self,
        n: &Name,
        path: &'e [Place],
    ) -> Option<(Vec<PlaceWrite<'e>>, Scalar)> {
        if !self.locals.contains(&n.text) || self.native_local(n).is_some() {
            return None;
        }
        let declared = self.checked.definition(n.span)?;
        if self.nodes.get(&declared) != Some(&1) {
            return None;
        }
        let globals = &self.checked.globals;
        let mut ty = self.checked.type_at(declared)?.clone();
        let mut steps = vec![];
        for place in path {
            match place {
                Place::Field(f) => {
                    let crate::Ty::Named(owner, args) = &ty else {
                        return None;
                    };
                    let next = if owner == TUPLE {
                        args.get(f.text.parse::<usize>().ok()?)?.clone()
                    } else {
                        globals.specialize(&ty, globals.records.get(owner)?.get(&f.text)?)
                    };
                    steps.push(PlaceWrite::Field(owner.clone(), &f.text));
                    ty = next;
                }
                Place::Index(i) => {
                    let crate::Ty::Array(item) = ty else {
                        return None;
                    };
                    if self.scalar(i) != Some(Scalar::Int) {
                        return None;
                    }
                    let k = steps
                        .iter()
                        .filter(|s| matches!(s, PlaceWrite::Index(..)))
                        .count();
                    steps.push(PlaceWrite::Index(k, i));
                    ty = *item;
                }
            }
        }
        Some((steps, self.ty_scalar(&ty)?))
    }

    /// `x.f[i].g op= v` on a place that holds a scalar: the indices are
    /// evaluated and checked in order, then the old value is read through
    /// borrows, the RHS computed natively, and the place written through
    /// mutable references that copy only shared containers, as
    /// `assign_place` does. A scalar replaces a scalar, so no container
    /// changes depth (ADR 0233).
    fn scalar_place_write(
        &mut self,
        n: &Name,
        path: &[Place],
        op: &str,
        rhs: &Expr,
    ) -> Option<String> {
        let (steps, ty) = self.scalar_place(n, path)?;
        let op = self.checked.globals.assignment_op(n, op);
        if self.scalar(rhs) != Some(ty) {
            return None;
        }
        let combined = if op == "=" {
            None
        } else {
            Some(scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span)?)
        };
        let id = local(&n.text);
        let mut body = String::from("{");
        for (at, step) in steps.iter().enumerate() {
            if let PlaceWrite::Index(k, i) = step {
                let index = self.native(i, Scalar::Int);
                let walk = self.walk(&id, &steps[..at], "");
                write!(
                    body,
                    "let i{k}:i64={index};{{{walk}r.array_bounds(i{k},{:?})?;}}",
                    i.span
                )
                .unwrap();
            }
        }
        let (last, init) = steps.split_last()?;
        if let Some(combined) = combined {
            let walk = self.walk(&id, init, "");
            let old = match last {
                PlaceWrite::Field(owner, f) => {
                    format!("{}({})", ty.read(), self.field_of(owner, f))
                }
                PlaceWrite::Index(k, i) => format!("{}(r,i{k},{:?})?", ty.element(), i.span),
            };
            write!(body, "let old:{}={{{walk}{old}}};", ty.rust()).unwrap();
            write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
            write!(body, "let rhs:{}={combined};", ty.rust()).unwrap();
        } else {
            write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
        }
        let walk = self.walk(&id, init, "_mut");
        let write = match last {
            PlaceWrite::Field(owner, f) => format!(
                "*{}={};",
                self.field_access(owner, f, "_mut", "r"),
                ty.wrap("rhs")
            ),
            PlaceWrite::Index(k, i) => format!("{}(r,i{k},rhs,{:?})?;", ty.put(), i.span),
        };
        write!(body, "{{{walk}{write}}}}}").unwrap();
        Some(body)
    }

    /// `let r=…;` statements that reach the end of `steps` from the local
    /// `id`, with shared references or, with `suffix` `_mut`, mutable ones.
    fn walk(&mut self, id: &str, steps: &[PlaceWrite], suffix: &str) -> String {
        let mut code = if suffix.is_empty() {
            format!("let r=&{id};")
        } else {
            format!("let r=&mut {id};")
        };
        for step in steps {
            match step {
                PlaceWrite::Field(owner, f) => {
                    let field = self.field_access(owner, f, suffix, "r");
                    write!(code, "let r={field};").unwrap();
                }
                PlaceWrite::Index(k, i) => {
                    write!(code, "let r=item_ref{suffix}(r,i{k},{:?})?;", i.span).unwrap();
                }
            }
        }
        code
    }

    /// A literal, range or `_` pattern of a scalar as a Rust pattern.
    fn scalar_pattern(&self, p: &Pattern, ty: Scalar) -> Option<String> {
        Some(match &p.kind {
            PatKind::Wild => "_".into(),
            PatKind::Lit(l) => match (self.checked.globals.literal(l, p.span), ty) {
                (Literal::Int(n), Scalar::Int) => format!("{n}i64"),
                (Literal::Char(c), Scalar::Char) => format!("{c:?}"),
                (Literal::Bool(b), Scalar::Bool) => b.to_string(),
                _ => return None,
            },
            PatKind::Or(alternatives) => alternatives
                .iter()
                .map(|a| self.scalar_pattern(a, ty))
                .collect::<Option<Vec<_>>>()?
                .join("|"),
            PatKind::Range(lo, hi, inclusive) if ty != Scalar::Bool => format!(
                "{}{}{}",
                self.scalar_pattern(lo, ty)?,
                if *inclusive { "..=" } else { ".." },
                self.scalar_pattern(hi, ty)?
            ),
            _ => return None,
        })
    }

    /// `match` on an Int, Char or Bool whose arms test literals and ranges,
    /// or bind the value without a guard, as a Rust `match` on the scalar
    /// (ADR 0231). `None` for any other match.
    fn scalar_match(&mut self, v: &Expr, arms: &[Arm]) -> Option<String> {
        let ty = self.scalar(v).filter(|&t| t != Scalar::Float)?;
        let patterns = arms
            .iter()
            .map(|arm| match &arm.pattern.kind {
                PatKind::Bind(_) if arm.guard.is_none() => Some(None),
                _ => self.scalar_pattern(&arm.pattern, ty).map(Some),
            })
            .collect::<Option<Vec<_>>>()?;
        let mut code = format!(
            "{{let item:{}={};match item{{",
            ty.rust(),
            self.native(v, ty)
        );
        for (arm, pattern) in arms.iter().zip(patterns) {
            let saved = self.locals.clone();
            match (pattern, &arm.pattern.kind) {
                (Some(pattern), _) => {
                    let guard = arm
                        .guard
                        .as_ref()
                        .map(|g| format!(" if {}", self.condition(g)))
                        .unwrap_or_default();
                    write!(code, "{pattern}{guard}=>{{{}}}", self.expr(&arm.body)).unwrap();
                }
                (None, PatKind::Bind(n)) => {
                    let id = self.bind(n);
                    write!(
                        code,
                        "_=>{{let mut {id}={};{}}}",
                        ty.wrap("item"),
                        self.expr(&arm.body)
                    )
                    .unwrap();
                }
                _ => unreachable!(),
            }
            self.locals = saved;
        }
        code.push_str("#[allow(unreachable_patterns)]_=>unreachable!()}}");
        Some(code)
    }

    /// A condition as a Rust `bool`.
    fn condition(&mut self, e: &Expr) -> String {
        if self.scalar(e) == Some(Scalar::Bool) {
            self.native(e, Scalar::Bool)
        } else {
            format!("({}).truth()", self.expr(e))
        }
    }

    /// One binary operation. Only a program that uses `std.exact` carries
    /// its runtime, so only it dispatches exact records (ADR 0086).
    fn binary(&self, l: &str, op: &str, r: &str, s: Span) -> String {
        if self.checked.runtime.contains("exact") {
            format!("standard::exact::binary({l},{op:?},{r},{s:?})?")
        } else {
            format!("({l}).binary({op:?},{r},{s:?})?")
        }
    }
    /// Whether `e` is a local variable read whose value moves (ADR 0105).
    fn moved(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n)
            if self.locals.contains(&n.text) && self.checked.globals.moves.contains(&n.span))
    }
    fn bind(&mut self, n: &Name) -> String {
        if n.text != "_" {
            self.locals.insert(n.text.clone());
        }
        local(&n.text)
    }
    fn params<'n>(&mut self, params: impl ExactSizeIterator<Item = &'n Name>) -> String {
        let mut s = String::new();
        if params.len() != 0 {
            writeln!(s, "let mut _args=args.into_iter();").unwrap();
            for n in params {
                let id = self.bind(n);
                match self.natives.get(&n.span) {
                    Some(ty) => writeln!(
                        s,
                        "let mut {id}:{}={}(&_args.next().unwrap());",
                        ty.rust(),
                        ty.read()
                    ),
                    None => writeln!(s, "let mut {id}=_args.next().unwrap();"),
                }
                .unwrap();
            }
        }
        s
    }
    // A region catches non-local exits without catching Rust panics. Its
    // lexical locals end before any previously registered cleanup is run.
    fn region(&self, value: &str) -> String {
        match self.mode {
            Mode::Sync => format!("(||->Eval{{Ok({value})}})()"),
            Mode::Task | Mode::Producer => format!("(async{{Ok::<V,Flow>({value})}}).await"),
        }
    }

    /// A function, and the producer of a generator, in a module of its own:
    /// rustc puts the items of one module in one codegen unit, so a large
    /// program's functions are optimized in parallel (ADR 0231).
    fn unit(&mut self, out: &mut String, id: &str, f: &Function, producer: Option<usize>) {
        writeln!(out, "mod unit_{id}{{use super::*;").unwrap();
        if let Some(i) = producer {
            self.producer(out, i, f);
        }
        self.function(out, id, f);
        writeln!(out, "}}use unit_{id}::*;").unwrap();
    }

    fn producer(&mut self, out: &mut String, i: usize, f: &Function) {
        self.mode = Mode::Producer;
        self.locals.clear();
        self.natives = self.native_locals(std::iter::empty(), &f.body);
        writeln!(out, "pub(crate) async fn gen{i}(args:Arc<Captures>,d:usize,sink:Emitter,s:Span)->Fallible<V>{{enter(d,s)?;").unwrap();
        for (n, _) in &f.params {
            writeln!(out, "let mut {}=args[{:?}].clone();", self.bind(n), n.text).unwrap();
        }
        let body = self.expr(&f.body);
        writeln!(out, "finish({})}}", self.region(&body)).unwrap();
    }

    fn function(&mut self, out: &mut String, id: &str, f: &Function) {
        self.locals.clear();
        // A generator captures its parameters as values.
        self.natives = if f.generator {
            HashMap::new()
        } else {
            self.native_locals(f.params.iter().map(|(n, _)| n), &f.body)
        };
        self.mode = if f.asynchronous {
            Mode::Task
        } else {
            Mode::Sync
        };
        if f.asynchronous {
            writeln!(
                out,
                "pub(crate) async fn {id}(args:Vec<V>,d:usize)->Fallible<V>{{enter(d,{:?})?;{}",
                f.name.span,
                self.params(f.params.iter().map(|(n, _)| n))
            )
            .unwrap();
        } else {
            // A direct call passes the arguments in place to `{id}_p`; a
            // call by name unpacks its vector (ADR 0231).
            let count = f.params.len();
            let unpack = "_args.next().unwrap(),".repeat(count);
            writeln!(
                out,
                "pub(crate) fn {id}(args:Vec<V>,d:usize)->Fallible<V>{{let mut _args=args.into_iter();{id}_p({unpack}d)}}"
            )
            .unwrap();
            let params: String = (0..count).map(|k| format!("p{k}:V,")).collect();
            let mut binds = String::new();
            for (k, (n, _)) in f.params.iter().enumerate() {
                let id = self.bind(n);
                match self.natives.get(&n.span) {
                    Some(ty) => write!(binds, "let mut {id}:{}={}(&p{k});", ty.rust(), ty.read()),
                    None => write!(binds, "let mut {id}=p{k};"),
                }
                .unwrap();
            }
            writeln!(
                out,
                "pub(crate) fn {id}_p({params}d:usize)->Fallible<V>{{enter(d,{:?})?;{binds}",
                f.name.span,
            )
            .unwrap();
        }
        for e in &f.requires {
            self.contract(out, e, "precondition")
        }
        // A structural measure is proven, never run (ADR 0089).
        if let Some(m) = &f.decreases
            && !self.checked.globals.ghost_clause(m)
        {
            let value = self.expr(m);
            writeln!(
                out,
                "let _measure=portable::begin({id:?},finish({})?.integer(),{:?})?;",
                self.region(&value),
                m.span
            )
            .unwrap();
        }
        if f.generator {
            let mut cap = String::new();
            for (n, _) in &f.params {
                write!(cap, "({:?}.into(),{}.clone()),", n.text, local(&n.text)).unwrap();
            }
            writeln!(out, "let cap=Captures::from([{cap}]);let depth=V::depth(cap.values(),{:?})?;let answer=V::Iterator(value::Source::Generator({:?}.into(),Arc::new(cap)).pipeline(),depth);", f.name.span, f.name.text).unwrap();
        } else {
            let body = self.expr(&f.body);
            writeln!(out, "let answer=finish({})?;", self.region(&body)).unwrap();
        }
        if !f.ensures.is_empty() {
            self.locals.insert("result".into());
            writeln!(out, "let {}=answer.clone();", local("result")).unwrap();
        }
        for e in &f.ensures {
            self.contract(out, e, "postcondition")
        }
        writeln!(out, "Ok(answer)}}").unwrap();
    }

    fn contract(&mut self, out: &mut String, e: &Expr, kind: &str) {
        // A clause that calls a ghost fn is proven, never run (ADR 0074).
        if self.checked.globals.ghost_clause(e) {
            return;
        }
        let expr = self.expr(e);
        writeln!(
            out,
            "guard(finish({})?,\"SHK-R004\",\"{kind} failed\",{:?})?;",
            self.region(&expr),
            e.span
        )
        .unwrap()
    }

    /// A literal or `..` update of a record with an invariant: run its
    /// checked constructor on the fields in declaration order (ADR 0166).
    fn checked_record(&mut self, record: &str, value: &str, s: Span) -> String {
        let ctor = format!("{record}@try_from");
        self.reference(&ctor);
        let params = &self.checked.globals.functions[&ctor].function.params;
        let args = params
            .iter()
            .map(|(p, _)| format!("field(r.clone(),{:?})", p.text))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{let r={value};operations::invariant_result(call({ctor:?},vec![{args}],d+1)?,{s:?})?}}"
        )
    }

    /// The function that `method` runs for the method `name` of `v`, when
    /// the type of `v` selects a plain method (ADR 0231).
    fn static_method(&self, v: &Expr, name: &str) -> Option<String> {
        match self.checked.type_at(v.span) {
            Some(crate::Ty::Named(owner, _)) if owner != TUPLE => self
                .statics
                .get(&(owner.clone(), name.to_owned()))
                .cloned()
                .flatten(),
            _ => None,
        }
    }

    /// The static layout of the records named `record` with these sorted
    /// field names (ADR 0233).
    fn layout(&mut self, record: &str, names: &[&str]) -> String {
        let key = (
            record.to_owned(),
            names.iter().map(|n| (*n).to_owned()).collect(),
        );
        let next = self.layouts.len();
        format!("REC{}", self.layouts.entry(key).or_insert(next))
    }

    /// A variant's tag: a constant for the standard ones, otherwise a
    /// static shared by every use, so that building a variant allocates no
    /// name (ADR 0233).
    fn tag(&mut self, text: &str) -> String {
        if static_tag(text) {
            return format!("value::Tag::from_static({text:?})");
        }
        let next = self.tags.len();
        let id = *self.tags.entry(text.to_owned()).or_insert(next);
        format!("TAG{id}.clone()")
    }

    /// The statics of [`Self::layout`] and [`Self::tag`].
    fn shared_names(&self, out: &mut String) {
        let mut layouts: Vec<_> = self.layouts.iter().collect();
        layouts.sort_by_key(|(_, i)| **i);
        for ((record, names), i) in layouts {
            let names: String = names.iter().map(|n| format!("{n:?}.into(),")).collect();
            writeln!(
                out,
                "static REC{i}:std::sync::LazyLock<value::RecordLayout>=std::sync::LazyLock::new(||value::RecordLayout{{name:{record:?}.into(),names:Arc::from(vec![{names}]),slots:Box::new([])}});"
            )
            .unwrap();
        }
        let mut tags: Vec<_> = self.tags.iter().collect();
        tags.sort_by_key(|(_, i)| **i);
        for (text, i) in tags {
            writeln!(
                out,
                "static TAG{i}:std::sync::LazyLock<value::Tag>=std::sync::LazyLock::new(||value::Tag::from({text:?}));"
            )
            .unwrap();
        }
    }

    fn reference(&mut self, name: &str) -> bool {
        if let Some(index) = self.imports.remove(name) {
            self.pending.push(index);
        }
        self.checked.globals.functions.contains_key(name)
    }

    fn task(&mut self, e: &Expr) -> String {
        // A method under its qualified runtime name (ADR 0160).
        if let Some(replacement) = self.checked.rewrite(e) {
            return self.task(replacement);
        }
        let span = e.span;
        // A call of an async method (ADR 0200): the receiver, then the
        // arguments, are evaluated before the task starts.
        if let ExprKind::Method(base, method, args) = &e.kind
            && !crate::check::handler_shape(base, method)
        {
            let receiver = self.expr(base);
            return format!(
                "{{let v={receiver};let a={};method_task(v,{:?},a,d)}}",
                self.args(args),
                method.text
            );
        }
        // `await Op.handle(task, handler)` for a user effect (ADR 0183).
        if let ExprKind::Method(base, method, args) = &e.kind
            && method.text == "handle"
            && let ExprKind::Var(op) = &base.kind
            && !self.locals.contains(&op.text)
            && self.checked.globals.operations.contains_key(&op.text)
        {
            let job = self.task(&args[0]);
            let callback = self.expr(&args[1]);
            return format!(
                "{{let job={job};handled(vec![({:?},{callback})],job)}}",
                op.text
            );
        }
        if let ExprKind::Call(n, args) = &e.kind {
            let name = n.text.as_str();
            return match name {
                "Task.join" | "Task.select" | "Task.zip" => {
                    let children = args
                        .iter()
                        .map(|a| self.task(a))
                        .collect::<Vec<_>>()
                        .join(",");
                    if name == "Task.zip" {
                        format!("portable::zip(vec![{children}],{span:?})")
                    } else {
                        format!(
                            "portable::group(vec![{children}],{},{span:?})",
                            name == "Task.select"
                        )
                    }
                }
                "Task.all" => self.task_all(args, span),
                "Task.timeout" => format!(
                    "portable::timeout(({}).integer(),{},{span:?})",
                    self.expr(&args[0]),
                    self.task(&args[1])
                ),
                "Task.sleep" | "Clock.now_millis" | "Clock.monotonic_nanos" => format!(
                    "hosted({name:?},{},d,{span:?},portable::clock)",
                    self.args(args)
                ),
                // `Clock.handle(task, now, nanos, sleep)` and the other
                // handlers that enclose a task (ADR 0183). The task is
                // prepared before the callbacks are evaluated.
                _ if !self.checked.globals.functions.contains_key(name)
                    && !self.locals.contains(name)
                    && let Some(operations) = crate::check::effects::substitutions(name) =>
                {
                    let depth = self.answered.len();
                    self.answered
                        .extend(operations.iter().filter(|op| op.contains('.')));
                    let job = self.task(&args[0]);
                    self.answered.truncate(depth);
                    let frames = operations
                        .iter()
                        .zip(&args[1..])
                        .map(|(op, callback)| format!("({op:?},{})", self.expr(callback)))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("{{let job={job};handled(vec![{frames}],job)}}")
                }
                // Inside its handler an operation never reaches the host, so
                // targets without that host operation can run it (ADR 0183).
                _ if self.answered.contains(&name)
                    && !self.checked.globals.functions.contains_key(name)
                    && !self.locals.contains(name) =>
                {
                    format!("hosted({name:?},{},d,{span:?},answered)", self.args(args))
                }
                // OS entropy under the policy's grant (ADR 0188). A handler
                // in scope when the task starts still answers first.
                "Random.bytes" | "Uuid.v4"
                    if self.checked.runtime.contains("entropy")
                        && !self.checked.globals.functions.contains_key(name)
                        && !self.locals.contains(name) =>
                {
                    format!(
                        "hosted({name:?},{},d,{span:?},entropy::random)",
                        self.args(args)
                    )
                }
                // `Io` operations on the file streams of native programs.
                // No other stream exists there (ADR 0183).
                "Io.read" | "Io.read_line" | "Io.read_until" | "Io.write" | "Io.flush"
                | "Io.close"
                    if !self.wasm
                        && self.checked.runtime.contains("files")
                        && !self.checked.globals.functions.contains_key(name)
                        && !self.locals.contains(name) =>
                {
                    format!("host::io({name:?},{},{span:?})", self.args(args))
                }
                // Arguments, standard error, the exit status and granted
                // environment variables of native programs (ADR 0209).
                "Cli.args" | "Cli.stderr" | "Cli.exit" | "Env.get" | "Env.list"
                    if !self.wasm
                        && !self.checked.globals.functions.contains_key(name)
                        && !self.locals.contains(name) =>
                {
                    let module = if name.starts_with("Env.") {
                        "environment"
                    } else {
                        "cli"
                    };
                    format!("{module}::host({name:?},{},{span:?})", self.args(args))
                }
                // File access of native programs (ADR 0183).
                _ if name.starts_with("Fs.")
                    && crate::check::effects::substitutions(name).is_none()
                    && !self.checked.globals.functions.contains_key(name)
                    && !self.locals.contains(name) =>
                {
                    if self.wasm {
                        let target = if self.wasm {
                            "the native interpreter or --target native"
                        } else {
                            "the native interpreter"
                        };
                        self.unsupported.get_or_insert_with(|| {
                            Diagnostic::new("SHK-B001", n.span, format!("{name} requires {target}"))
                        });
                        return String::new();
                    }
                    if matches!(name, "Fs.read_text" | "Fs.read_bytes") {
                        format!("hosted({name:?},{},d,{span:?},host::fs)", self.args(args))
                    } else {
                        format!("host::fs({name:?},{},{span:?})", self.args(args))
                    }
                }
                // Cooperative channels (ADR 0181).
                "Channel.new" | "Channel.send" | "Channel.recv" | "Channel.select"
                | "Channel.close" => {
                    format!("portable::channel({name:?},{},{span:?})", self.args(args))
                }
                // Locks and atomics on the same scheduler (ADR 0186).
                "Mutex.new"
                | "Semaphore.new"
                | "Atomic.new"
                | "Atomic.load"
                | "Atomic.store"
                | "Atomic.fetch_add"
                | "Atomic.compare_exchange" => {
                    format!("portable::lock({name:?},{},{span:?})", self.args(args))
                }
                // The gate, then the update or the task, are evaluated
                // before the permit is taken, as in the interpreter.
                "Mutex.with" | "Semaphore.with" => {
                    let gate = self.expr(&args[0]);
                    if let Some(crate::Ty::Shared("Mutex", _)) = self.checked.type_at(args[0].span)
                    {
                        let update = self.expr(&args[1]);
                        format!(
                            "{{let gate={gate};let update={update};portable::update(gate,move|state|finish(Engine(d).apply(&update,vec![state],{span:?})),{span:?})}}"
                        )
                    } else {
                        let job = self.task(&args[1]);
                        format!(
                            "{{let gate={gate};let job={job};portable::guarded(gate,job,{span:?})}}"
                        )
                    }
                }
                _ if self.locals.contains(name) => {
                    // Async parameters hold named functions or async
                    // closures (ADR 0199). Snapshot the binding before
                    // evaluating task arguments.
                    format!(
                        "{{let callback={}.clone();call_async(&callback,{},d+1)}}",
                        local(name),
                        self.args(args)
                    )
                }
                _ if self.reference(name) => {
                    format!("task({name:?},{},d+1)", self.call_args(span, args))
                }
                _ => {
                    self.unsupported.get_or_insert_with(|| {
                        Diagnostic::new(
                            "SHK-B001",
                            n.span,
                            format!("{name} requires the native interpreter"),
                        )
                    });
                    String::new()
                }
            };
        }
        self.unsupported.get_or_insert_with(|| {
            Diagnostic::new(
                "SHK-B001",
                span,
                "task handlers require the native interpreter",
            )
        });
        String::new()
    }
    /// `Task.all(items, limit, worker)`. A worker closure is lowered like
    /// a closure value whose call evaluates the arguments of the task its
    /// body names and returns that task, not yet started (ADR 0170).
    fn task_all(&mut self, args: &[Expr], span: Span) -> String {
        let items = self.expr(&args[0]);
        let limit = self.expr(&args[1]);
        let worker = match &args[2].kind {
            ExprKind::Closure(c) if !c.effects.async_callback => {
                let Some((destructure, body)) = crate::check::worker_body(c) else {
                    unreachable!("checked worker closure")
                };
                let saved = std::mem::take(&mut self.locals);
                let mut captures = String::new();
                let mut reads = String::new();
                let mut names: Vec<_> = self
                    .checked
                    .captures
                    .get(&args[2].span)
                    .into_iter()
                    .flatten()
                    .collect();
                names.sort();
                for n in names {
                    self.locals.insert(n.clone());
                    let id = local(n);
                    write!(captures, "({n:?}.into(),{id}.clone()),").unwrap();
                    write!(reads, "let mut {id}=cap[{n:?}].clone();").unwrap();
                }
                let param = self.bind(&c.params[0].0);
                let mode = std::mem::replace(&mut self.mode, Mode::Sync);
                // A pattern parameter binds its names first (ADR 0223).
                let bindings: String = destructure.iter().map(|s| self.stmt(s)).collect();
                let job = self.task(body);
                self.mode = mode;
                self.locals = saved;
                format!(
                    "{{let cap=Captures::from([{captures}]);move|item:V|{{let cap=&cap;{reads}let mut {param}=item;std::future::ready(prepared((||->Result<portable::Job<'static>,Flow>{{{bindings}Ok({job})}})()))}}}}"
                )
            }
            // An async closure is a worker like a named one (ADR 0199).
            ExprKind::Closure(c) if c.effects.async_callback => format!(
                "{{let callback={};move|item:V|std::future::ready(Ok(call_async(&callback,vec![item],d+1)))}}",
                self.expr(&args[2])
            ),
            ExprKind::Var(n) if self.locals.contains(&n.text) => format!(
                "{{let callback={}.clone();move|item:V|std::future::ready(Ok(call_async(&callback,vec![item],d+1)))}}",
                local(&n.text)
            ),
            ExprKind::Var(n) if self.reference(&n.text) => format!(
                "move|item:V|std::future::ready(Ok(task({:?},vec![item],d+1)))",
                n.text
            ),
            _ => unreachable!("checked Task.all worker"),
        };
        format!("portable::all({items},{limit},{worker},{span:?})")
    }
    fn args(&mut self, args: &[Expr]) -> String {
        format!(
            "vec![{}]",
            args.iter()
                .map(|a| self.expr(a))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    /// `args` for the call at `call`, read in `arguments`' order.
    fn call_args(&mut self, call: Span, args: &[Expr]) -> String {
        let (lets, items) = self.arguments(call, args);
        if lets.is_empty() {
            format!("vec![{}]", items.join(","))
        } else {
            format!("{{{lets}vec![{}]}}", items.join(","))
        }
    }
    /// The code of each argument of the call at `call`. Where the analysis
    /// reads plain variable arguments after the others and one of them
    /// moves, the other arguments are evaluated first into `late{i}`
    /// bindings of `lets`, and the variables are read after them
    /// (ADR 0240).
    fn arguments(&mut self, call: Span, args: &[Expr]) -> (String, Vec<String>) {
        let late =
            self.checked.globals.late_calls.contains(&call) && args.iter().any(|a| self.moved(a));
        if !late {
            return (String::new(), args.iter().map(|a| self.expr(a)).collect());
        }
        let mut lets = String::new();
        let mut items = vec![String::new(); args.len()];
        for i in crate::uniqueness::argument_order(args) {
            let code = self.expr(&args[i]);
            items[i] = if matches!(args[i].kind, ExprKind::Var(_)) {
                code
            } else {
                write!(lets, "let late{i}={code};").unwrap();
                format!("late{i}")
            };
        }
        (lets, items)
    }
    fn opt(&mut self, e: Option<&Expr>) -> String {
        e.map_or_else(|| "UNIT".into(), |e| self.expr(e))
    }
    fn pattern(&mut self, p: &Pattern, v: &str, bindings: &mut String) -> String {
        match &p.kind {
            PatKind::Wild => "true".into(),
            PatKind::Bind(n) => {
                writeln!(bindings, "let mut {}=(*{v}).clone();", self.bind(n)).unwrap();
                "true".into()
            }
            PatKind::Lit(l) => format!("*{v}=={}", lit(&self.checked.globals.literal(l, p.span))),
            PatKind::Variant(n, ps) => {
                let text = tag(&n.text);
                let mut check = if static_tag(text) {
                    format!("variant({v},{text:?})")
                } else {
                    // The program's variants share the tag's name, which
                    // compares by address (ADR 0233).
                    let shared = self.tag(text);
                    let shared = shared.strip_suffix(".clone()").unwrap_or(&shared);
                    format!("variant_is({v},&{shared})")
                };
                for (i, sub) in ps.iter().enumerate() {
                    let cond = self.pattern(sub, &format!("part({v},{i})"), bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
            // The checks are pure, so the bindings re-test the alternatives
            // to copy the payloads of the one that matched.
            PatKind::Or(alternatives) => {
                let names: Vec<String> = p.bindings().iter().map(|n| self.bind(n)).collect();
                let tuple = format!("({},)", names.join(","));
                let targets: Vec<String> = names.iter().map(|n| format!("mut {n}")).collect();
                let targets = format!("({},)", targets.join(","));
                let mut checks = vec![];
                let mut select = String::new();
                for alt in alternatives {
                    let mut inner = String::new();
                    let cond = self.pattern(alt, v, &mut inner);
                    write!(select, "if {cond}{{{inner}{tuple}}}else ").unwrap();
                    checks.push(format!("({cond})"));
                }
                if !names.is_empty() {
                    writeln!(bindings, "let {targets}={select}{{unreachable!()}};").unwrap();
                }
                checks.join("||")
            }
            PatKind::Struct(record, fields, _) => {
                let mut check = String::from("true");
                for (name, sub) in fields {
                    let field = if self.checked.globals.records.contains_key(&record.text) {
                        self.field_access(&record.text, &name.text, "", v)
                    } else {
                        format!("member({v},{:?})", name.text)
                    };
                    let cond = self.pattern(sub, &field, bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
            PatKind::Range(lo_pattern, hi_pattern, _) => {
                let (lo, hi, inclusive) = p.kind.range().expect("checked range bounds");
                let globals = &self.checked.globals;
                let lo = lit(&globals.literal(lo, lo_pattern.span));
                let hi = lit(&globals.literal(hi, hi_pattern.span));
                format!("within({v},{lo},{hi},{inclusive})")
            }
            PatKind::Slice(prefix, rest, suffix) => {
                let fixed = prefix.len() + suffix.len();
                let mut check = if rest.is_some() {
                    format!("elements({v})>={fixed}")
                } else {
                    format!("elements({v})=={fixed}")
                };
                for (i, sub) in prefix.iter().enumerate() {
                    let cond = self.pattern(sub, &format!("&element({v},{i})"), bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                for (i, sub) in suffix.iter().enumerate() {
                    let at = format!("&element({v},elements({v})-{})", suffix.len() - i);
                    let cond = self.pattern(sub, &at, bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                if let Some(rest) = rest {
                    let at = format!("&middle({v},{},{})", prefix.len(), suffix.len());
                    let cond = self.pattern(rest, &at, bindings);
                    write!(check, "&&({cond})").unwrap();
                }
                check
            }
            PatKind::At(n, inner) => {
                let check = self.pattern(inner, v, bindings);
                writeln!(bindings, "let mut {}=(*{v}).clone();", self.bind(n)).unwrap();
                check
            }
        }
    }
    fn stmt(&mut self, s: &Statement) -> String {
        match s {
            Statement::Bind(p, _, value) => {
                let rhs = self.expr(value);
                let mut bindings = String::new();
                self.pattern(p, "&unpacked", &mut bindings);
                format!("let unpacked={rhs};{bindings}drop(unpacked);")
            }
            Statement::Let { name, value, .. } => {
                if let Some(&ty) = self.natives.get(&name.span) {
                    // The pattern bound a value, or a counted loop a scalar.
                    let rhs = if rebinding(name, value) {
                        format!("Rebind::<{}>::rebind(&{})", ty.rust(), local(&name.text))
                    } else {
                        self.native(value, ty)
                    };
                    return format!("let mut {}:{}={rhs};", self.bind(name), ty.rust());
                }
                let rhs = self.expr(value);
                format!("let mut {}={rhs};", self.bind(name))
            }
            Statement::Discard(e) => self.effect(e),
            Statement::Assert(e) if self.checked.globals.ghost_clause(e) => String::new(),
            Statement::Assert(Expr {
                kind: ExprKind::Binary(op, l, r),
                span,
            }) if crate::value::is_comparison(op) => {
                if self.checked.runtime.contains("exact") {
                    format!(
                        "{{let l={};let r={};let ok=standard::exact::compare(&l,{op:?},&r,{span:?})?;assertion_check({op:?},ok,&l,&r,{span:?})?;}}",
                        self.expr(l),
                        self.expr(r)
                    )
                } else {
                    format!(
                        "assertion({op:?},{},{},{span:?})?;",
                        self.expr(l),
                        self.expr(r)
                    )
                }
            }
            Statement::Assert(e) => format!(
                "guard({},\"SHK-R003\",\"assertion failed\",{:?})?;",
                self.expr(e),
                e.span
            ),
            // A local held as a Rust scalar (ADR 0231). A compound
            // assignment reads the old value before the right-hand side.
            Statement::Assign(n, path, op, rhs)
                if path.is_empty()
                    && let Some(ty) = self.native_local(n) =>
            {
                let id = local(&n.text);
                if op == "=" {
                    return format!("{id}={};", self.native(rhs, ty));
                }
                let op = self.checked.globals.assignment_op(n, op);
                let op = op.strip_suffix('=').unwrap_or(op);
                if self.scalar(rhs) == Some(ty)
                    && let Some(next) = scalar_op(ty, op, "old", "rhs", n.span)
                {
                    return format!(
                        "{{let old={id};let rhs={};{id}={next};}}",
                        self.native(rhs, ty)
                    );
                }
                let general = self.binary(&ty.wrap("old"), op, "rhs", n.span);
                format!(
                    "{{let old={id};let rhs={};{id}={}(&{general});}}",
                    self.expr(rhs),
                    ty.read()
                )
            }
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && path.is_empty()
                    && let Some(kind) = crate::eval::self_mutate(n, rhs) =>
            {
                let id = local(&n.text);
                match kind {
                    // Only a string appends in place: any other `+`, including a
                    // user `Add` the checker elaborated, takes the ordinary path.
                    crate::eval::SelfMut::StringAdd(arg) => format!(
                        "{{if matches!({id},V::Lit(Literal::String(_))){{let arg={};{id}.string_append_in_place(arg);}}else{{{id}={};}}}}",
                        self.expr(arg),
                        self.expr(rhs)
                    ),
                    crate::eval::SelfMut::Method(method, args) if args.len() == 2 => format!(
                        "{{let k={};let v={};match &{id}{{V::Map(..)=>{{{id}.map_insert_in_place(k,v,{:?})?;}},V::EnumMap(..)=>{{{id}.enum_map_set_in_place(k,v,{:?})?;}},V::Array(..) if {method:?}==\"insert\"=>{{{id}.insert_in_place(&k,v,{:?})?;}},V::Array(..) if {method:?}==\"set\"=>{{{id}.replace_index(k,v,{:?})?;}},_=>{{{id}=method({id}.clone(),{method:?},vec![k,v],d,{:?})?;}}}}}}",
                        self.expr(&args[0]),
                        self.expr(&args[1]),
                        rhs.span,
                        rhs.span,
                        rhs.span,
                        rhs.span,
                        rhs.span
                    ),
                    crate::eval::SelfMut::Method(method, args) => {
                        let arg = self.expr(&args[0]);
                        match method {
                            "push" => format!(
                                "{{let arg={arg};match &{id}{{V::Array(..)=>{{{id}.grow_in_place(\"push\",arg,{:?})?;}},V::Queue(..)=>{{queue_push(&mut {id},\"push\",arg,d,{:?})?;}},V::Soa(..)=>{{{id}.soa_push_in_place(arg,{:?})?;}},_=>{{{id}=method({id}.clone(),\"push\",vec![arg],d,{:?})?;}}}}}}",
                                rhs.span, rhs.span, rhs.span, rhs.span
                            ),
                            "concat" | "extend" => format!(
                                "{{let arg={arg};if matches!({id},V::Array(..)){{{id}.grow_in_place({method:?},arg,{:?})?;}}else{{{id}=method({id}.clone(),{method:?},vec![arg],d,{:?})?;}}}}",
                                rhs.span, rhs.span
                            ),
                            "push_front" | "push_back" => format!(
                                "{{let arg={arg};if matches!({id},V::Queue(..)){{queue_push(&mut {id},{method:?},arg,d,{:?})?;}}else{{{id}=method({id}.clone(),{method:?},vec![arg],d,{:?})?;}}}}",
                                rhs.span, rhs.span
                            ),
                            "insert" => format!(
                                "{{let arg={arg};match &{id}{{V::Set(_)=>{{{id}.set_mutate_in_place(\"insert\",arg);}},V::EnumSet(_)=>{{{id}.enum_set_mutate_in_place(\"insert\",arg);}},_=>{{{id}=method({id}.clone(),\"insert\",vec![arg],d,{:?})?;}}}}}}",
                                rhs.span
                            ),
                            "remove" => format!(
                                "{{let arg={arg};match &{id}{{V::Map(..)=>{{{id}.map_remove_in_place(arg,{:?})?;}},V::Set(_)=>{{{id}.set_mutate_in_place(\"remove\",arg);}},V::EnumSet(_)=>{{{id}.enum_set_mutate_in_place(\"remove\",arg);}},_=>{{{id}=method({id}.clone(),\"remove\",vec![arg],d,{:?})?;}}}}}}",
                                rhs.span, rhs.span
                            ),
                            _ => unreachable!(),
                        }
                    }
                }
            }
            // `x += e` on a scalar local computes natively, reading the old
            // value first as the general path does (ADR 0231).
            Statement::Assign(n, path, op, rhs)
                if path.is_empty()
                    && op != "="
                    && self.locals.contains(&n.text)
                    && let Some(ty) = self.scalar(rhs)
                    && let Some(op) =
                        self.checked.globals.assignment_op(n, op).strip_suffix('=')
                    && match self
                        .checked
                        .definition(n.span)
                        .and_then(|d| self.checked.type_at(d))
                    {
                        Some(crate::Ty::Int) => ty == Scalar::Int,
                        Some(crate::Ty::F64) => ty == Scalar::Float,
                        _ => false,
                    }
                    && scalar_op(ty, op, "old", "rhs", n.span).is_some() =>
            {
                let id = local(&n.text);
                let next = scalar_op(ty, op, "old", "rhs", n.span).unwrap();
                format!(
                    "{{let old={}(&{id});let rhs={};{id}={};}}",
                    ty.read(),
                    self.native(rhs, ty),
                    ty.wrap(&next)
                )
            }
            // `s += t` appends to the local's own string (ADR 0127), as
            // `Vm::statement` does.
            Statement::Assign(n, path, op, rhs)
                if op == "+="
                    && path.is_empty()
                    && self.checked.globals.assignment_op(n, op) == "+="
                    && crate::eval::cannot_assign(rhs) =>
            {
                let id = local(&n.text);
                let general = self.binary("old", "+", "arg", n.span);
                format!(
                    "{{let arg={};if matches!((&{id},&arg),(V::Lit(Literal::String(_)),V::Lit(Literal::String(_)))){{{id}.string_append_in_place(arg);}}else{{let old={id}.clone();{id}={general};}}}}",
                    self.expr(rhs)
                )
            }
            // `x.f[i] = x.f[i].push(v)`: the same order and fallback as
            // `Vm::mutate_place` (ADR 0105).
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && !path.is_empty()
                    && let Some((method, args)) = crate::eval::place_mutate(n, path, rhs) =>
            {
                let id = local(&n.text);
                let mut body = self.steps(&id, path);
                let values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Vec<_>>()
                    .join(",");
                let general = self.expr(rhs);
                let span = rhs.span;
                write!(
                    body,
                    "if {id}.part(&steps).is_some_and(|p|p.updates_in_place({method:?},{})){{let args=vec![{values}];{id}.modify_place(&steps,{span:?},|part:&mut V|update_part(part,{method:?},args,d,{span:?}))?;}}else{{let rhs={general};{id}.assign_place(&steps,rhs,{:?})?;}}}}",
                    args.len(),
                    n.span
                )
                .unwrap();
                body
            }
            // `xs[i] = e` and `xs[i] += e` on a local array of scalars write
            // the element natively, in the order of the general case below:
            // the index, its check or the old element, the right-hand side,
            // the operation and the write (ADR 0231).
            Statement::Assign(n, path, op, rhs)
                if let Some(Some(i)) = Place::element(path)
                    && let Some(ty) = self.local_elements(n)
                    && self.scalar(rhs) == Some(ty)
                    && self.scalar(i) == Some(Scalar::Int)
                    && let op = self.checked.globals.assignment_op(n, op)
                    && (op == "="
                        || scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span).is_some()) =>
            {
                let id = local(&n.text);
                let index = self.native(i, Scalar::Int);
                let mut body = format!("{{let idx:i64={index};");
                if op == "=" {
                    write!(
                        body,
                        "{id}.check_index(&V::Lit(Literal::Int(idx)),{:?})?;",
                        i.span
                    )
                    .unwrap();
                } else {
                    write!(body, "let old={}(&{id},idx,{:?})?;", ty.element(), i.span).unwrap();
                }
                write!(body, "let rhs:{}={};", ty.rust(), self.native(rhs, ty)).unwrap();
                if op != "=" {
                    let value = scalar_op(ty, &op[..op.len() - 1], "old", "rhs", n.span).unwrap();
                    write!(body, "let rhs:{}={value};", ty.rust()).unwrap();
                }
                write!(body, "{}(&mut {id},idx,rhs,{:?})?;}}", ty.put(), i.span).unwrap();
                body
            }
            Statement::Assign(n, path, op, rhs) if let Some(index) = Place::element(path) => {
                let op = self.checked.globals.assignment_op(n, op);
                let id = local(&n.text);
                let mut body = String::from("{");
                if let Some(i) = index {
                    if op == "=" {
                        write!(
                            body,
                            "let idx={};{id}.check_index(&idx,{:?})?;",
                            self.expr(i),
                            i.span
                        )
                        .unwrap();
                    } else {
                        write!(
                            body,
                            "let idx={};let old={id}.index(&idx,{:?})?;",
                            self.expr(i),
                            i.span
                        )
                        .unwrap();
                    }
                } else if op != "=" {
                    // A plain `=` never reads the old value; cloning it would
                    // force a copy of a shared array in the right-hand side.
                    write!(body, "let old={id}.clone();").unwrap();
                }
                write!(body, "let rhs={};", self.expr(rhs)).unwrap();
                if op != "=" {
                    let rhs = self.binary("old", &op[..1], "rhs", n.span);
                    write!(body, "let rhs={rhs};").unwrap();
                }
                if let Some(i) = index {
                    write!(body, "{id}.replace_index(idx,rhs,{:?})?;", i.span).unwrap();
                } else {
                    write!(body, "{id}=rhs;").unwrap();
                }
                body.push('}');
                body
            }
            // Same order as the interpreter: each index is checked when it
            // is evaluated, then the old value, the RHS and the write.
            Statement::Assign(n, path, op, rhs)
                if let Some(code) = self.scalar_place_write(n, path, op, rhs) =>
            {
                code
            }
            Statement::Assign(n, path, op, rhs) => {
                let op = self.checked.globals.assignment_op(n, op);
                let id = local(&n.text);
                let mut body = self.steps(&id, path);
                if op != "=" {
                    write!(body, "let old={id}.read_place(&steps)?;").unwrap();
                }
                write!(body, "let rhs={};", self.expr(rhs)).unwrap();
                if op != "=" {
                    let rhs = self.binary("old", &op[..1], "rhs", n.span);
                    write!(body, "let rhs={rhs};").unwrap();
                }
                write!(body, "{id}.assign_place(&steps,rhs,{:?})?;}}", n.span).unwrap();
                body
            }
        }
    }
    /// Open a block that evaluates the projections of an assignment target
    /// into `steps`, checking each index as soon as it is evaluated.
    fn steps(&mut self, id: &str, path: &[Place]) -> String {
        let mut body = String::from("{let mut steps=Vec::new();");
        for place in path {
            match place {
                Place::Field(field) => {
                    write!(body, "steps.push(value::Step::Field({:?}));", field.text).unwrap();
                }
                Place::Index(i) => write!(
                    body,
                    "steps.push(value::Step::from_index({},{:?}));{id}.check_place(&steps)?;",
                    self.expr(i),
                    i.span
                )
                .unwrap(),
            }
        }
        body
    }
    /// The cancellation check of a loop iteration. Every iteration checks
    /// the task's deadline, which the runtime inlines; in a task, every
    /// 16th iteration instead reaches the scheduler's checkpoint, which
    /// also lets other tasks run (ADR 0231). The loop declares `_ticks`
    /// with `LOOP_TICKS`.
    fn checkpoint(&self, span: Span) -> String {
        if self.mode == Mode::Task {
            format!(
                "_ticks=_ticks.wrapping_add(1);if _ticks&15==0{{portable::checkpoint({span:?}).await?;}}else{{portable::check({span:?})?;}}"
            )
        } else {
            format!("portable::check({span:?})?;")
        }
    }

    /// One iteration of a loop running `b`, lowered as `body`. Only a body
    /// with a `break` or `continue` needs a region to catch it; any other
    /// exit, an error or a `return`, leaves the loop as it leaves the
    /// region (ADR 0231).
    fn iteration(&self, body: &str, b: &Expr, label: Option<&str>) -> String {
        if b.any(&mut |e| matches!(e.kind, ExprKind::Break(..) | ExprKind::Continue(_))) {
            let stop = stop_call(&self.region(body), label);
            format!("if {stop}?{{break;}}")
        } else {
            format!("let _={body};")
        }
    }

    /// The body of a loop iteration. Without a `break` or `continue` the
    /// loop drops its value, so it is lowered for its effects (see
    /// [`Self::effect`]); otherwise a region catches the jumps and needs
    /// the value.
    fn loop_body(&mut self, b: &Expr) -> String {
        if b.any(&mut |e| matches!(e.kind, ExprKind::Break(..) | ExprKind::Continue(_))) {
            self.expr(b)
        } else {
            format!("{{{}}}", self.effect(b))
        }
    }

    /// `e` evaluated only for its effects, as Rust statements: a block or
    /// `if` whose value is dropped builds no unit value to drop each time
    /// it runs (ADR 0233).
    fn effect(&mut self, e: &Expr) -> String {
        use ExprKind::*;
        if self.checked.rewrite(e).is_none() {
            match &e.kind {
                Block(stmts, tail)
                    if !stmts.iter().any(|st| {
                        matches!(st, Statement::Discard(Expr { kind: Unary(op, _), .. }) if op == "defer")
                    }) =>
                {
                    let saved = self.locals.clone();
                    let mut code = String::from("{\n");
                    for st in stmts {
                        writeln!(code, "{}", self.stmt(st)).unwrap();
                    }
                    if let Some(tail) = tail {
                        code.push_str(&self.effect(tail));
                    }
                    code.push('}');
                    self.locals = saved;
                    return code;
                }
                If(c, y, n) => {
                    let c = self.condition(c);
                    let y = self.effect(y);
                    let n = n.as_deref().map(|n| self.effect(n)).unwrap_or_default();
                    return format!("if {c}{{{y}}}else{{{n}}}");
                }
                _ => {}
            }
        }
        format!("let _={};", self.expr(e))
    }

    fn expr(&mut self, e: &Expr) -> String {
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }
    fn expression(&mut self, e: &Expr) -> String {
        use ExprKind::*;
        // The checker's elaboration of a standard-trait use (ADR 0104).
        let checked = self.checked;
        if !checked.globals.rewrites.is_empty()
            && let Some(replacement) = checked
                .globals
                .rewrites
                .get(&(std::ptr::from_ref(e) as usize))
        {
            return self.expr(replacement);
        }
        let s = e.span;
        // Scalar operators and element reads compute Rust scalars, without
        // the runtime's dispatch on the operator and its operands (ADR 0231).
        if matches!(
            e.kind,
            Binary(..) | Unary(..) | Index(..) | Method(..) | Field(..)
        ) && let Some(ty) = self.scalar(e)
            && let Some(code) = self.native_step(e, ty)
        {
            return ty.wrap(&code);
        }
        // A deeper place of a local is copied out through borrows, without
        // sharing the containers on the way (ADR 0233).
        if matches!(e.kind, Index(..) | Field(..))
            && let Some(code) = self.borrowed_read(e, None)
        {
            return code;
        }
        match &e.kind {
            Construct(spec, v, csv) => {
                let target = match spec {
                    Numeric::Complex(_) => unreachable!("Complex uses a two-argument call"),
                    Numeric::Quantity(dim) => format!("Numeric::Quantity({dim:?})"),
                    Numeric::Tensor(dt, shape) => {
                        format!("Numeric::Tensor(Dtype::{dt:?},vec!{shape:?})")
                    }
                };
                format!("science::construct({target},{},{csv},{s:?})?", self.expr(v))
            }
            Lit(l) => lit(&self.checked.globals.literal(l, s)),
            // Ghost: only the verifier reads a quantifier (ADR 0073).
            Quantifier(..) => lit(&Literal::Bool(true)),
            Var(n) if let Some(ty) = self.native_local(n) => ty.wrap(&local(&n.text)),
            // The last use of a local moves its value (ADR 0105).
            Var(n)
                if self.locals.contains(&n.text)
                    && self.checked.globals.moves.contains(&n.span) =>
            {
                format!("std::mem::replace(&mut {},UNIT)", local(&n.text))
            }
            Var(n) if self.locals.contains(&n.text) => format!("{}.clone()", local(&n.text)),
            Var(n) => match n.text.as_str() {
                "F64.PI" => lit(&Literal::Float(std::f64::consts::PI)),
                "F64.E" => lit(&Literal::Float(std::f64::consts::E)),
                "Int.MIN" | "I64.MIN" => lit(&Literal::Int(i64::MIN)),
                "Int.MAX" | "I64.MAX" => lit(&Literal::Int(i64::MAX)),
                id if let Some(limit) = shiki_syntax::float_limit(id) => lit(&limit),
                id if let Some(x) = self.checked.globals.fixed_limit(id) => {
                    lit(&Literal::Fixed(Box::new(x)))
                }
                id if self.reference(id) || self.checked.globals.operations.contains_key(id) => {
                    format!("V::NamedFn({id:?}.into())")
                }
                id => format!("V::tagged({},vec![],{s:?})?", self.tag(tag(id))),
            },
            // A lemma call is a proof step, never run (ADR 0089).
            Call(..) if self.checked.globals.erased_call(e) => lit(&Literal::Unit),
            // `c.get()`, `c.set(v)` and `Cell.new(v)` (ADR 0148) without the
            // generic intrinsic's vector and operation name (ADR 0233).
            Call(n, a)
                if n.text == "@cell"
                    && let Some(Expr {
                        kind: Lit(Literal::String(op)),
                        ..
                    }) = a.first()
                    && matches!((op.as_str(), a.len()), ("get", 2) | ("set", 3) | ("new", 2)) =>
            {
                let operands: Vec<String> = a[1..].iter().map(|x| self.expr(x)).collect();
                match op.as_str() {
                    "get" => format!("{{let c={};hooks::cell_get(&c,{s:?})?}}", operands[0]),
                    "set" => format!(
                        "{{let c={};let v={};hooks::cell_set(&c,v);UNIT}}",
                        operands[0], operands[1]
                    ),
                    _ => format!(
                        "V::Cell(Arc::new(std::sync::Mutex::new(Some({}))))",
                        operands[0]
                    ),
                }
            }
            Call(n, a) => {
                // A moved variable argument is read after the others
                // (ADR 0240): `lets` binds those first.
                let (lets, items) = self.arguments(s, a);
                let args = if lets.is_empty() {
                    format!("vec![{}]", items.join(","))
                } else {
                    format!("{{{lets}vec![{}]}}", items.join(","))
                };
                let id = n.text.as_str();
                if let Some(schema) = self.checked.globals.codecs.get(&n.span) {
                    let mut helper_fns = Vec::new();
                    schema.collect_functions(&mut helper_fns);
                    for f in helper_fns {
                        self.reference(&f);
                    }
                    if matches!(schema, crate::codec::Shape::Witnessed) {
                        // The last argument names the converted type (ADR 0204).
                        let run = if crate::standard::is_format(id) {
                            format!("format_convert(r.get(),{id:?},&a[0],d,{s:?})?")
                        } else {
                            format!("codec_run(r.get(),{id:?},a,d,{s:?})?")
                        };
                        return format!(
                            "{{let all={args};let (w,a)=all.split_last().unwrap();let V::Lit(Literal::String(w))=w else {{unreachable!()}};let r=codec_lookup(w).ok_or_else(||Diagnostic::new(\"SHK-R008\",{s:?},format!(\"no data shape for {{w}}\")))?;{run}}}"
                        );
                    }
                    let shape = schema.source();
                    if crate::standard::is_format(id) {
                        return format!("format_convert(&{shape},{id:?},&{args}[0],d,{s:?})?");
                    }
                    return format!("codec_run(&({shape}),{id:?},&{args},d,{s:?})?");
                }
                match id {
                    _ if self.locals.contains(id) => {
                        format!("Engine(d).apply(&{}.clone(),{args},{s:?})?", local(id))
                    }
                    // A user effect operation (ADR 0154).
                    _ if self.checked.globals.operations.contains_key(id) => {
                        format!("perform({id:?},{args},d,{s:?})?")
                    }
                    _ if let Some(runtime) = crate::standard::runtime(id) => {
                        format!("standard::{runtime}::call({id:?},&{args},{s:?})?")
                    }
                    "Console.capture" | "Console.handle" => {
                        format!("with_console({args},d,{s:?})?")
                    }
                    "@static" => format!("static_call({args},d,{s:?})?"),
                    "@cell" => format!("cell({args},d,{s:?})?"),
                    "@iterate" => format!("hooks::iterate({args},{s:?})?"),
                    "print" | "println" => {
                        format!("echo({args},{},false,d,{s:?})?", id == "println")
                    }
                    _ if self.checked.globals.complex_constructor(id) => {
                        format!("science::complex(&{args})")
                    }
                    "Char.from_int" => {
                        format!("basics::char_from_int(({args})[0].integer(),{s:?})?")
                    }
                    "Array.filled" | "Array.from_fn" | "Int.parse_radix" | "F64.from_bits"
                    | "Map.from" | "Set.from" | "SortedMap.from" | "SortedSet.from" | "panic"
                    | "todo" | "unreachable"
                        if !self.reference(id) =>
                    {
                        format!("static_builtin({id:?},&{args},d,{s:?}).unwrap()?")
                    }
                    "Map.new" | "SortedMap.new" => "V::Map(Default::default(),1)".into(),
                    "Set.new" | "SortedSet.new" => "V::Set(Default::default())".into(),
                    "EnumSet.empty" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!("V::EnumSet(Arc::new(value::EnumSet::empty({layout})))")
                    }
                    "EnumSet.all" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!("V::EnumSet(Arc::new(value::EnumSet::all({layout})))")
                    }
                    "EnumSet.single" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let args={args};let V::Variant(tag,_,_)=&args[0] else{{unreachable!()}};V::EnumSet(Arc::new(value::EnumSet::single({layout},tag)))}}"
                        )
                    }
                    "EnumSet.from_array" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let args={args};let V::Array(items,_)=&args[0] else{{unreachable!()}};let mut set=value::EnumSet::empty({layout});for item in items.iter(){{let V::Variant(tag,_,_)=item else{{unreachable!()}};let idx=set.layout.ordinal(tag);set.set_bit(idx);}}V::EnumSet(Arc::new(set))}}"
                        )
                    }
                    "EnumMap.filled" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let layout={layout};let args={args};let values=vec![args[0].clone();layout.variants.len()];V::enum_map(layout,values,{s:?})?}}"
                        )
                    }
                    "EnumMap.from_fn" => {
                        let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                        format!(
                            "{{let layout={layout};let args={args};let f=&args[0];let mut values=Vec::with_capacity(layout.variants.len());for i in 0..layout.variants.len(){{let k=layout.variant_value(i);values.push(Engine(d).apply(f,vec![k],{s:?})?);}}V::enum_map(layout,values,{s:?})?}}"
                        )
                    }
                    "Deque.new"
                    | "BinaryHeap.new"
                    | "BinaryHeap.min"
                    | "BinaryHeap.max"
                    | "BinaryHeap.min_by_key"
                    | "BinaryHeap.max_by_key" => {
                        format!("queue::Queue::empty({id:?},&{args},{s:?})?.value()")
                    }
                    // A synchronous function takes its arguments in place.
                    _ if self.reference(id) => match self.synchronous.get(id) {
                        Some(i) => {
                            let items: String = items.iter().map(|x| format!("{x},")).collect();
                            if lets.is_empty() {
                                format!("f{i}_p({items}d+1)?")
                            } else {
                                format!("{{{lets}f{i}_p({items}d+1)?}}")
                            }
                        }
                        None => format!("call({id:?},{args},d+1)?"),
                    },
                    "Soa.new" | "Soa.with_capacity" | "Soa.from_array" | "Soa.from_columns" => {
                        format!("soa::Soa::construct({id:?},&{args},{s:?})?")
                    }
                    "format" => format!("basics::format(&{args},{s:?})?"),
                    "eprintln" => format!("echo({args},true,true,d,{s:?})?"),
                    _ => format!("V::tagged({},{args},{s:?})?", self.tag(tag(id))),
                }
            }
            Apply(f, a) => format!(
                "Engine(d).apply(&({}),{},{s:?})?",
                self.expr(f),
                self.args(a)
            ),
            Closure(c) => {
                let saved = std::mem::take(&mut self.locals);
                let mut captures = String::new();
                let mut reads = String::new();
                let mut names: Vec<_> = self
                    .checked
                    .captures
                    .get(&s)
                    .into_iter()
                    .flatten()
                    .collect();
                names.sort();
                for n in names {
                    self.locals.insert(n.clone());
                    let id = local(n);
                    write!(captures, "({n:?}.into(),{id}.clone()),").unwrap();
                    write!(reads, "let mut {id}=cap[{n:?}].clone();").unwrap();
                }
                let params = self.params(c.params.iter().map(|(n, _)| n));
                // An async closure prepares a task like an async fn
                // (ADR 0199): its body runs when the task starts.
                let asynchronous = c.effects.async_callback;
                let body_mode = if asynchronous { Mode::Task } else { Mode::Sync };
                let mode = std::mem::replace(&mut self.mode, body_mode);
                let body = self.expr(&c.body);
                self.mode = mode;
                self.locals = saved;
                if asynchronous {
                    return format!(
                        "make_closure(Captures::from([{captures}]),Closure(sync_only,Some(|cap:Arc<Captures>,args:Vec<V>,d:usize|->portable::Job<'static>{{Box::pin(async move{{enter(d,{s:?})?;let cap=&*cap;{reads}{params}finish((async{{Ok::<V,Flow>({body})}}).await)}})}})),{s:?})?"
                    );
                }
                format!(
                    "make_closure(Captures::from([{captures}]),Closure(|cap,args,d|{{{reads}{params}finish((||->Result<V,Flow>{{Ok({body})}})())}},None),{s:?})?"
                )
            }
            // A use of an array const is built once per thread (ADR 0168);
            // updates copy the shared buffer first.
            Array(items) if self.checked.program.constant_arrays.contains(&s) => format!(
                "{{thread_local!(static K:std::cell::OnceCell<V>=const{{std::cell::OnceCell::new()}});match K.with(|k|k.get().cloned()){{Some(v)=>v,None=>{{let v=V::array({},{s:?})?;K.with(|k|{{let _=k.set(v.clone());}});v}}}}}}",
                self.args(items)
            ),
            Array(items) => format!("V::array({},{s:?})?", self.args(items)),
            // A moved variable base is read after its index, as in the
            // interpreter's fast path (ADR 0105).
            Index(a, i) if crate::uniqueness::late_base(a, i) && self.moved(a) => {
                let index = self.expr(i);
                format!(
                    "{{let idx={index};({}).into_index(&idx,{:?})?}}",
                    self.expr(a),
                    i.span
                )
            }
            Index(a, i) => format!(
                "({}).into_index(&({}),{:?})?",
                self.expr(a),
                self.expr(i),
                i.span
            ),
            // A method of a String local reads its text in place rather than
            // copying it, as the interpreter does, so `s.get(i)` over
            // `0..<s.len()` stays linear.
            Method(v, n, a)
                if let Var(x) = &v.kind
                    && self.locals.contains(&x.text)
                    && !self.moved(v)
                    && !n.text.starts_with('@')
                    && a.iter().all(crate::eval::cannot_assign)
                    && matches!(self.checked.type_at(v.span), Some(crate::Ty::String))
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                format!(
                    "{{let args={};match &{} {{V::Lit(Literal::String(t))=>operations::string_method(t,{:?},&args,{s:?})?,_=>unreachable!()}}}}",
                    self.args(a),
                    local(&x.text),
                    n.text
                )
            }
            // A moved variable receiver is read after the arguments, as in
            // the interpreter (ADR 0105).
            Method(v, n, a)
                if crate::uniqueness::late_receiver(v, a)
                    && self.moved(v)
                    && !self.checked.globals.identities.contains_key(&n.span) =>
            {
                // A known method runs its function directly, as below
                // (ADR 0233).
                if !n.text.starts_with('@')
                    && let Some(id) = self.static_method(v, &n.text)
                {
                    let mut code = String::from("{");
                    for (k, arg) in a.iter().enumerate() {
                        write!(code, "let a{k}={};", self.expr(arg)).unwrap();
                    }
                    write!(code, "{id}_p({}", self.expr(v)).unwrap();
                    for k in 0..a.len() {
                        write!(code, ",a{k}").unwrap();
                    }
                    code.push_str(",d+1)?}");
                    return code;
                }
                let args = self.args(a);
                let call = if !n.text.starts_with('@')
                    && (!self.method_names.contains(&n.text) || self.collection(v, &n.text))
                {
                    "builtin"
                } else {
                    "method"
                };
                format!(
                    "{{let args={args};{call}({},{:?},args,d,{s:?})?}}",
                    self.expr(v),
                    n.text
                )
            }
            // `Op.handle(body, handler)` for a user effect (ADR 0154).
            Method(v, n, a)
                if n.text == "handle"
                    && let Var(op) = &v.kind
                    && !self.locals.contains(&op.text)
                    && self.checked.globals.operations.contains_key(&op.text) =>
            {
                format!("handle_op({:?},{},d,{s:?})?", op.text, self.args(a))
            }
            // A method of a known receiver type runs its function directly,
            // and a name no user method has goes to the built-ins without
            // the program's match (ADR 0231).
            Method(v, n, a)
                if !self.checked.globals.identities.contains_key(&n.span)
                    && !n.text.starts_with('@') =>
            {
                if let Some(id) = self.static_method(v, &n.text) {
                    let mut code = format!("{id}_p({}", self.expr(v));
                    for arg in a {
                        write!(code, ",{}", self.expr(arg)).unwrap();
                    }
                    code.push_str(",d+1)?");
                    code
                } else if !self.method_names.contains(&n.text) || self.collection(v, &n.text) {
                    format!(
                        "builtin({},{:?},{},d,{s:?})?",
                        self.expr(v),
                        n.text,
                        self.args(a)
                    )
                } else {
                    format!(
                        "method({},{:?},{},d,{s:?})?",
                        self.expr(v),
                        n.text,
                        self.args(a)
                    )
                }
            }
            Method(v, n, a) => format!(
                "method({},{:?},{},d,{s:?})?",
                self.expr(v),
                n.text,
                if let Some(identity) = self.checked.globals.identities.get(&n.span) {
                    format!("vec![{}]", lit(identity))
                } else {
                    self.args(a)
                }
            ),
            Struct(n, fields) | Validated(n, fields) => {
                if let Some(slots) = self.checked.globals.enum_map_slots.get(&n.span) {
                    let layout = enum_layout_expr(&self.checked.globals.enum_layouts[&n.span]);
                    let mut code = format!(
                        "{{let layout={layout};let mut values=vec![UNIT;layout.variants.len()];"
                    );
                    for ((_, v), &slot) in fields.iter().zip(slots) {
                        write!(code, "values[{slot}]={};", self.expr(v)).unwrap();
                    }
                    write!(code, "V::enum_map(layout,values,{s:?})?}}").unwrap();
                    code
                } else {
                    // The fields are evaluated in source order and stored in
                    // name order with the record's static layout (ADR 0233).
                    let mut record = String::from("{");
                    for (i, (_, v)) in fields.iter().enumerate() {
                        write!(record, "let a{i}={};", self.expr(v)).unwrap();
                    }
                    let mut order: Vec<usize> = (0..fields.len()).collect();
                    order.sort_by(|&a, &b| fields[a].0.text.cmp(&fields[b].0.text));
                    let names: Vec<&str> =
                        order.iter().map(|&i| fields[i].0.text.as_str()).collect();
                    let values: String = order.iter().map(|i| format!("a{i},")).collect();
                    let layout = self.layout(&n.text, &names);
                    write!(record, "V::record_from(&{layout},vec![{values}],{s:?})?}}").unwrap();
                    if matches!(e.kind, Struct(..)) && self.checked.globals.guarded(&n.text) {
                        self.checked_record(&n.text, &record, s)
                    } else {
                        record
                    }
                }
            }
            DefaultStruct(..) => unreachable!("elaborated by checker"),
            Update(_, fields, base) => {
                // The names are the record's own, so they need no copies.
                let fs = fields
                    .iter()
                    .map(|(k, v)| format!("({:?},{})", k.text, self.expr(v)))
                    .collect::<Vec<_>>()
                    .join(",");
                let update = format!(
                    "{{let fields:Vec<(&str,V)>=vec![{fs}];({}).update_record(fields,{s:?})?}}",
                    self.expr(base)
                );
                match self.checked.type_at(e.span) {
                    Some(crate::Ty::Named(record, _)) if self.checked.globals.guarded(record) => {
                        let record = record.clone();
                        self.checked_record(&record, &update, s)
                    }
                    _ => update,
                }
            }
            // A read of a local's field that the local outlives borrows the
            // record instead of cloning it, and gives up the field when no
            // later read sees it (ADR 0228), as the interpreter does.
            Field(v, n)
                if let Var(x) = &v.kind
                    && self.locals.contains(&x.text)
                    && self.native_local(x).is_none()
                    && !self.checked.globals.moves.contains(&x.span) =>
            {
                if self.checked.globals.field_moves.contains(&x.span) {
                    format!("{}.take_field({:?})", local(&x.text), n.text)
                } else {
                    format!("{}.field({:?})", local(&x.text), n.text)
                }
            }
            Field(v, n) => format!("field({},{:?})", self.expr(v), n.text),
            Unary(op, x) if op == "yield" => format!("sink.emit({}).await?", self.expr(x)),
            Unary(op, x) if op == "await" => format!("({}).await?", self.task(x)),
            Unary(op, x) => format!("({}).unary({op:?},{s:?})?", self.expr(x)),
            Binary(op, l, r) if op == "&&" || op == "||" => format!(
                "V::Lit(Literal::Bool(({}).truth(){op}({}).truth()))",
                self.expr(l),
                self.expr(r)
            ),
            Binary(op, l, r) => {
                let (l, r) = (self.expr(l), self.expr(r));
                self.binary(&l, op, &r, s)
            }
            Block(stmts, tail) => {
                let saved = self.locals.clone();
                let mut code = String::from("{\n");
                let mut defers = Vec::new();
                for st in stmts {
                    if let Statement::Discard(Expr {
                        kind: Unary(op, body),
                        ..
                    }) = st
                        && op == "defer"
                    {
                        // Compile each suffix in a nested lexical region. This
                        // keeps shadowing and mutation visible to the right defer.
                        let cleanup = self.expr(body);
                        defers.push((code, self.region(&cleanup), body.span));
                        code = String::from("{\n");
                    } else {
                        writeln!(code, "{}", self.stmt(st)).unwrap();
                    }
                }
                write!(code, "{}}}", self.opt(tail.as_deref())).unwrap();
                for (mut prefix, cleanup, span) in defers.into_iter().rev() {
                    let rest = self.region(&code);
                    write!(prefix, "let pending={rest};let cleanup={{let _grace=portable::cleanup();match portable::check({span:?}){{Ok(())=>{cleanup},Err(e)=>Err(e.into())}}}};cleaned(pending,cleanup)?}}").unwrap();
                    code = prefix;
                }
                self.locals = saved;
                code
            }
            If(c, y, n) => format!(
                "if {}{{{}}}else{{{}}}",
                self.condition(c),
                self.expr(y),
                self.opt(n.as_deref())
            ),
            Break(None, v) => format!(
                "{{return Err(Flow::Break({}));UNIT}}",
                self.opt(v.as_deref())
            ),
            Break(Some(label), v) => format!(
                "{{return Err(Flow::BreakTo({:?},{}));UNIT}}",
                label.text,
                self.opt(v.as_deref())
            ),
            Continue(None) => "{return Err(Flow::Continue);UNIT}".into(),
            Continue(Some(label)) => {
                format!("{{return Err(Flow::ContinueTo({:?}));UNIT}}", label.text)
            }
            While(c, spec, b) => {
                let mut inv = String::new();
                for e in &spec.invariants {
                    self.contract(&mut inv, e, "invariant");
                }
                let (mut before, mut after) = (String::new(), String::new());
                if let Some(m) = &spec.decreases {
                    let mval = self.expr(m);
                    before = format!("let old=decrease(({mval}).integer(),None,{:?})?;", m.span);
                    after = format!("decrease(({mval}).integer(),Some(old),{:?})?;", m.span);
                }
                let condition = self.condition(c);
                let raw = if spec.form == LoopForm::Loop {
                    self.expr(b)
                } else {
                    self.loop_body(b)
                };
                let check = self.checkpoint(s);
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                if spec.form == LoopForm::Loop {
                    let body = self.region(&raw);
                    let own = labeled.map_or_else(String::new, |l| {
                        format!("Err(Flow::BreakTo({l},value))=>break value,Err(Flow::ContinueTo({l}))=>{{}},")
                    });
                    return format!(
                        "{{{inv}{LOOP_TICKS}loop{{{check}{before}match {body}{{Err(Flow::Break(value))=>break value,{own}Ok(_)|Err(Flow::Continue)=>{{}},Err(e)=>return Err(e)}}{inv}{after}}}}}"
                    );
                }
                let step = self.iteration(&raw, b, labeled.as_deref());
                format!(
                    "{{{inv}{LOOP_TICKS}while {condition}{{{check}{before}{step}{inv}{after}}} UNIT}}"
                )
            }
            // A range of Ints counts natively instead of through a cursor
            // over its pipeline (ADR 0231).
            For(p, items, spec, b)
                if spec.invariants.is_empty()
                    && spec.decreases.is_none()
                    && let Binary(op, lo, hi) = &items.kind
                    && matches!(op.as_str(), "..<" | "..=")
                    && self.checked.rewrite(items).is_none()
                    && self.scalar(lo) == Some(Scalar::Int)
                    && self.scalar(hi) == Some(Scalar::Int) =>
            {
                let range = if op == "..<" { ".." } else { "..=" };
                let (lo, hi) = (self.native(lo, Scalar::Int), self.native(hi, Scalar::Int));
                let saved = self.locals.clone();
                let bind = match &p.kind {
                    PatKind::Bind(n) if self.natives.contains_key(&n.span) => {
                        format!("let mut {}:i64=_i;", self.bind(n))
                    }
                    PatKind::Bind(n) => {
                        format!("let mut {}=V::Lit(Literal::Int(_i));", self.bind(n))
                    }
                    _ => {
                        let mut bind = String::from("let item=V::Lit(Literal::Int(_i));");
                        self.pattern(p, "&item", &mut bind);
                        bind.push_str("drop(item);");
                        bind
                    }
                };
                let body = self.loop_body(b);
                self.locals = saved;
                let check = self.checkpoint(s);
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                format!(
                    "{{let lo={lo};let hi={hi};{LOOP_TICKS}for _i in lo{range}hi{{{check}{bind}{step}}}UNIT}}"
                )
            }
            // An array of scalars is walked by index, reading each element
            // natively from the array the loop holds (ADR 0231).
            For(p, items, spec, b) if let Some(ty) = self.walked(items, spec) => {
                let items = self.expr(items);
                let saved = self.locals.clone();
                let element = format!("{}(&_arr,_j,{s:?})?", ty.element());
                let bind = match &p.kind {
                    PatKind::Bind(n) if self.natives.contains_key(&n.span) => {
                        format!("let mut {}:{}={element};", self.bind(n), ty.rust())
                    }
                    PatKind::Bind(n) => {
                        format!("let mut {}={};", self.bind(n), ty.wrap(&element))
                    }
                    _ => {
                        let mut bind = format!("let item={};", ty.wrap(&element));
                        self.pattern(p, "&item", &mut bind);
                        bind.push_str("drop(item);");
                        bind
                    }
                };
                let body = self.loop_body(b);
                self.locals = saved;
                let check = self.checkpoint(s);
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                format!(
                    "{{let _arr={items};let _len=array_len(&_arr);{LOOP_TICKS}for _j in 0.._len{{{check}{bind}{step}}}UNIT}}"
                )
            }
            For(p, items, spec, b) => {
                let items = self.expr(items);
                let saved = self.locals.clone();
                let mut bind = String::new();
                self.pattern(p, "&item", &mut bind);
                bind.push_str("drop(item);");
                for e in &spec.invariants {
                    self.contract(&mut bind, e, "invariant");
                }
                if let Some(m) = &spec.decreases {
                    write!(
                        bind,
                        "prev=Some(decrease(({}).integer(),prev,{:?})?);",
                        self.expr(m),
                        m.span
                    )
                    .unwrap();
                }
                let body = self.loop_body(b);
                self.locals = saved;
                let check = self.checkpoint(s);
                let labeled = spec.label.as_ref().map(|l| format!("{:?}", l.text));
                let step = self.iteration(&body, b, labeled.as_deref());
                let run=self.region(&format!("{{let mut prev:Option<i64>=None;{LOOP_TICKS}while let Some(item)=cursor.next()?{{{check}{bind}{step}}}UNIT}}"));
                format!(
                    "{{let (p,_)=({items}).pipeline();let mut cursor=Cursor::new(&p,d,{s:?});let pending={run}; cleaned(pending,cursor.close())?}}"
                )
            }
            Match(v, arms) if let Some(code) = self.scalar_match(v, arms) => code,
            Match(v, arms) => {
                let mut body = format!("'choice:{{let item={};", self.expr(v));
                for arm in arms {
                    let saved = self.locals.clone();
                    let mut bind = String::new();
                    let check = self.pattern(&arm.pattern, "&item", &mut bind);
                    let guard = arm
                        .guard
                        .as_ref()
                        .map_or_else(|| "true".into(), |g| format!("({}).truth()", self.expr(g)));
                    // The bindings own their payloads: release the scrutinee
                    // so the arm can update them in place (ADR 0105).
                    write!(
                        body,
                        "if {check}{{{bind}if {guard}{{drop(item);break 'choice {};}}}}",
                        self.expr(&arm.body)
                    )
                    .unwrap();
                    self.locals = saved;
                }
                body.push_str("unreachable!()}");
                body
            }
            Try(x) => format!(
                "{{let tmp={};if variant(&tmp,\"Err\")||variant(&tmp,\"None\"){{return Err(Flow::Return(tmp))}}part(&tmp,0).clone()}}",
                self.expr(x)
            ),
            Return(x) => format!(
                "{{return Err(Flow::Return({}));UNIT}}",
                self.opt(x.as_deref())
            ),
        }
    }
}
