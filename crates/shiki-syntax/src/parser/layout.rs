//! `@bitfield` and `@packet` records (ADR 0108). The parser validates the
//! layout and generates ordinary Shiki code for it: an `invariant`
//! constructor, `to_bits`, `from_bits`, `with_<field>`, `to_bytes`,
//! `from_bytes` and `byte_len`. Every backend runs that code unchanged.
//!
//! The generated nodes have no source text. Checkers and backends key the
//! type of an expression by its span, so each node gets an empty synthetic
//! span at or beyond [`Span::SYNTHETIC`], far past the end of any source
//! file, and nodes share one only when they have the same type. Tools that
//! read the source skip synthetic spans or map them to the record through
//! [`Program::origin`].
use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) enum Attr {
    Bitfield { backing: Name, msb0: bool },
    Packet,
}

/// `@bits(width)` or `@bits(width, at = position)` on a bitfield field.
pub(super) struct Bits {
    width: u32,
    at: Option<u32>,
    span: Span,
}

pub(super) struct Pending {
    attr: Attr,
    record: usize,
    bits: Vec<Option<Bits>>,
}

impl Parser<'_> {
    /// `@bitfield(U16Be, msb0)` or `@packet` before a struct.
    pub(super) fn layout_attribute(&mut self) -> Fallible<Attr> {
        self.expect("@")?;
        if self.eat("packet") {
            if self.at("(") {
                return self.error("@packet takes no arguments");
            }
            self.nl();
            return Ok(Attr::Packet);
        }
        self.expect("bitfield")?;
        self.expect("(")?;
        let backing = self.name()?;
        if !self.at(",") {
            return self.error(
                "@bitfield expects a backing type and a bit order, e.g. @bitfield(U16Be, msb0)",
            );
        }
        self.expect(",")?;
        let order = self.name()?;
        let msb0 = match order.text.as_str() {
            "lsb0" => false,
            "msb0" => true,
            _ => {
                return Err(Diagnostic::new(
                    "SHK-P001",
                    order.span,
                    "expected the bit order lsb0 (bit 0 is the least significant) or msb0 (bit 0 is the most significant)",
                ));
            }
        };
        self.expect(")")?;
        self.nl();
        Ok(Attr::Bitfield { backing, msb0 })
    }

    /// `@bits(4)` or `@bits(4, at = 12)` on one field of a bitfield.
    pub(super) fn bits_attribute(&mut self) -> Fallible<Bits> {
        let start = self.token().span;
        self.expect("@")?;
        self.expect("bits")?;
        self.expect("(")?;
        let width = self.bit_count()?;
        let at = if self.eat(",") {
            self.expect("at")?;
            self.expect("=")?;
            Some(self.bit_count()?)
        } else {
            None
        };
        let end = self.token().span.end;
        self.expect(")")?;
        self.nl();
        Ok(Bits {
            width,
            at,
            span: Span {
                file: start.file,
                start: start.start,
                end,
            },
        })
    }

    fn bit_count(&mut self) -> Fallible<u32> {
        if self.token().kind != Kind::Int {
            return self.error("expected a bit count");
        }
        let token = self.token();
        match lexer::literal(self.bump(), self.source, false)? {
            Literal::Int(n @ 0..=128) => Ok(n as u32),
            _ => Err(Diagnostic::new(
                "SHK-P001",
                token.span,
                "a bit count is an integer from 0 to 64",
            )),
        }
    }

    pub(super) fn pending_layout(
        &self,
        attr: Attr,
        record: usize,
        bits: Vec<Option<Bits>>,
    ) -> Pending {
        Pending { attr, record, bits }
    }
}

/// The byte length and generated functions of each layout of this module.
pub(super) fn resolve(
    p: &mut Parser<'_>,
    pending: Vec<Pending>,
    structs: &mut [Struct],
    functions: &mut Vec<Function>,
    impls: &mut Vec<Impl>,
    declared: &HashSet<String>,
    origins: &mut Vec<(Span, Span)>,
) -> Fallible<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let mut next = Span::SYNTHETIC;
    let mut generated = vec![];
    // Layout records of this module by name: bitfields first, since a
    // packet may contain one; packets resolve in declaration order and may
    // only contain earlier ones.
    let mut sizes: HashMap<String, Option<usize>> = HashMap::new();
    let (bitfields, packets): (Vec<_>, Vec<_>) = pending
        .into_iter()
        .partition(|l| matches!(l.attr, Attr::Bitfield { .. }));
    for layout in bitfields.into_iter().chain(packets) {
        let name = structs[layout.record].name.text.clone();
        let origin = structs[layout.record].name.span;
        let first = next;
        let mut g = Gen {
            file: origin.file,
            next: &mut next,
            tags: HashMap::new(),
            types: BTreeSet::new(),
        };
        let result = match &layout.attr {
            Attr::Bitfield { backing, msb0 } => bitfield(
                &mut g,
                &mut structs[layout.record],
                backing,
                *msb0,
                &layout.bits,
                declared,
            ),
            Attr::Packet => packet(
                &mut g,
                &structs[layout.record],
                &layout.bits,
                declared,
                &sizes,
            )
            .map(|(generated, bytes)| (generated, Some(bytes))),
        };
        // The generated code names built-in types, which a declaration of
        // this module would replace.
        let shadowed = g.types.iter().find(|t| declared.contains(**t)).copied();
        let result = match shadowed {
            Some(t) if result.is_ok() => Err(Diagnostic::new(
                "SHK-T001",
                origin,
                format!(
                    "this module declares its own type '{t}'; the code generated for {name} needs the built-in one"
                ),
            )),
            _ => result,
        };
        origins.push((
            Span {
                file: origin.file,
                start: first,
                end: next,
            },
            origin,
        ));
        match result {
            Ok(((fns, methods), bytes)) => {
                sizes.insert(name, bytes);
                functions.extend(fns);
                let target = structs[layout.record].name.clone();
                generated.push(Impl {
                    generics: vec![],
                    bounds: vec![],
                    target: Name {
                        public: false,
                        ..target
                    },
                    interface: None,
                    interface_args: vec![],
                    associated: vec![],
                    methods,
                    derived: false,
                });
            }
            Err(d) => match p.diagnostics.as_mut() {
                Some(diagnostics) => diagnostics.push(d),
                // Formatting and import metadata read the declarations
                // only; checking the program reports the layout.
                None if p.inspect => {}
                None => return Err(d),
            },
        }
    }
    // Before the user's impls: a clashing method is reported where the user
    // wrote it.
    impls.splice(0..0, generated);
    Ok(())
}

/// The parameters and locals of generated code. A user cannot spell a
/// name that starts with `%`, so they never collide with a binding, a
/// field or an import alias such as `import std.bytes` (#247). (A leading
/// `@` would mark a hidden witness parameter.)
const BYTES: &str = "%bytes";
const BITS: &str = "%bits";
const VALUE: &str = "%value";

/// Generated free functions (`T@from_bits`, ...) and methods.
type Generated = (Vec<Function>, Vec<Function>);

/// A type of generated code: its spelling and the tag of its spans.
#[derive(Clone, PartialEq)]
enum T {
    Int,
    Bool,
    Str,
    Fixed(Width),
    Record(String),
    Array,
    Option(Box<T>),
    /// `Result[_, String]`
    Result(Box<T>),
}

impl T {
    fn tag(&self) -> String {
        match self {
            T::Int => "Int".into(),
            T::Bool => "Bool".into(),
            T::Str => "String".into(),
            T::Fixed(w) => format!("{w:?}"),
            T::Record(r) => format!("record {r}"),
            T::Array => "Array[Int]".into(),
            T::Option(t) => format!("Option[{}]", t.tag()),
            T::Result(t) => format!("Result[{}, String]", t.tag()),
        }
    }
}

struct Gen<'u> {
    file: usize,
    /// The next synthetic offset of this file.
    next: &'u mut usize,
    tags: HashMap<String, Span>,
    /// The built-in types the generated code names.
    types: BTreeSet<&'static str>,
}

impl Gen<'_> {
    /// An empty synthetic span no other node of this file uses.
    fn fresh(&mut self) -> Span {
        let start = *self.next;
        *self.next += 1;
        Span {
            file: self.file,
            start,
            end: start,
        }
    }

    fn at(&mut self, tag: &str) -> Span {
        if let Some(span) = self.tags.get(tag) {
            return *span;
        }
        let span = self.fresh();
        self.tags.insert(tag.to_owned(), span);
        span
    }

    fn name(&mut self, text: &str, tag: &str) -> Name {
        Name {
            public: false,
            text: text.into(),
            span: self.at(tag),
        }
    }

    fn e(&mut self, kind: ExprKind, ty: &T) -> Expr {
        Expr {
            span: self.at(&ty.tag()),
            kind,
        }
    }

    fn var(&mut self, name: &str, ty: &T) -> Expr {
        let n = self.name(name, &ty.tag());
        self.e(ExprKind::Var(n), ty)
    }

    fn int(&mut self, n: i64) -> Expr {
        self.e(ExprKind::Lit(Literal::Int(n)), &T::Int)
    }

    fn fixed(&mut self, w: Width, n: u128) -> Expr {
        let value = w.parse(&n.to_string(), 10).expect("fixed literal in range");
        self.e(ExprKind::Lit(Literal::Fixed(Box::new(value))), &T::Fixed(w))
    }

    fn string(&mut self, s: String) -> Expr {
        self.e(ExprKind::Lit(Literal::String(s.into())), &T::Str)
    }

    fn bin(&mut self, op: &str, a: Expr, b: Expr, ty: &T) -> Expr {
        self.e(ExprKind::Binary(op.into(), Box::new(a), Box::new(b)), ty)
    }

    fn method(&mut self, base: Expr, name: &str, args: Vec<Expr>, recv: &T, ty: &T) -> Expr {
        let n = self.name(name, &format!("method {name} of {}", recv.tag()));
        self.e(ExprKind::Method(Box::new(base), n, args), ty)
    }

    fn field(&mut self, record: &str, base: Expr, field: &str, ty: &T) -> Expr {
        let n = self.name(field, &format!("field {record}.{field}"));
        self.e(ExprKind::Field(Box::new(base), n), ty)
    }

    fn call(&mut self, name: &str, args: Vec<Expr>, ty: &T) -> Expr {
        let n = self.name(name, &format!("call {name}: {}", ty.tag()));
        self.e(ExprKind::Call(n.into(), args), ty)
    }

    fn cond(&mut self, c: Expr, a: Expr, b: Expr, ty: &T) -> Expr {
        self.e(
            ExprKind::If(Box::new(c), Box::new(a), Some(Box::new(b))),
            ty,
        )
    }

    fn ok(&mut self, value: Expr, ty: &T) -> Expr {
        self.call("Ok", vec![value], &T::Result(Box::new(ty.clone())))
    }

    fn err(&mut self, message: Expr, ty: &T) -> Expr {
        self.call("Err", vec![message], &T::Result(Box::new(ty.clone())))
    }

    fn fail(&mut self, message: String, ty: &T) -> Expr {
        let message = self.string(message);
        self.err(message, ty)
    }

    /// `x.to_int().unwrap()` of a fixed-width value known to fit.
    fn widen(&mut self, x: Expr, w: Width) -> Expr {
        let option = T::Option(Box::new(T::Int));
        let int = self.method(x, "to_int", vec![], &T::Fixed(w), &option);
        self.method(int, "unwrap", vec![], &option, &T::Int)
    }

    /// `n.to_w().unwrap()` of an integer known to fit.
    fn narrow(&mut self, n: Expr, w: Width) -> Expr {
        let option = T::Option(Box::new(T::Fixed(w)));
        let converted = self.method(n, &format!("to_{}", w.suffix()), vec![], &T::Int, &option);
        self.method(converted, "unwrap", vec![], &option, &T::Fixed(w))
    }

    /// Convert an in-range fixed-width value to another width.
    fn convert(&mut self, x: Expr, from: Width, to: Width) -> Expr {
        if from == to {
            return x;
        }
        let n = self.widen(x, from);
        self.narrow(n, to)
    }

    fn record(&mut self, record: &Name, fields: Vec<(String, Expr)>, validated: bool) -> Expr {
        let ty = T::Record(record.text.clone());
        let fields = fields
            .into_iter()
            .map(|(f, v)| (self.name(&f, &format!("field {}.{f}", record.text)), v))
            .collect();
        let callee = self.name(&record.text, &format!("constructor {}", record.text));
        let kind = if validated {
            ExprKind::Validated(callee.into(), fields)
        } else {
            ExprKind::Struct(callee.into(), fields)
        };
        self.e(kind, &ty)
    }

    fn function(
        &mut self,
        name: String,
        public: bool,
        params: Vec<(&str, T)>,
        result: &T,
        body: Expr,
    ) -> Function {
        // A name of its own, for editors' go to definition.
        let span = self.fresh();
        let params = params
            .into_iter()
            .map(|(p, ty)| (self.name(p, &ty.tag()), self.syntax(&ty)))
            .collect();
        Function {
            name: Name {
                public,
                text: name,
                span,
            },
            params,
            local_params: vec![],
            result: Some(self.syntax(result)),
            body,
            test: false,
            testing: None,
            ghost: false,
            lemma: false,
            asynchronous: false,
            extern_c: false,
            generator: false,
            no_alloc: false,
            generics: vec![],
            bounds: vec![],
            equations: vec![],
            effects: EffectRow::default(),
            requires: vec![],
            ensures: vec![],
            decreases: None,
        }
    }

    fn syntax(&mut self, ty: &T) -> Type {
        let span = self.at(&format!("type {}", ty.tag()));
        let builtin = match ty {
            T::Int | T::Array => "Int",
            T::Bool => "Bool",
            T::Str => "String",
            T::Fixed(w) => w.name(),
            T::Record(_) => "",
            T::Option(_) => "Option",
            T::Result(_) => "Result",
        };
        if !builtin.is_empty() {
            self.types.insert(builtin);
        }
        match ty {
            T::Array => self.types.insert("Array"),
            T::Result(_) => self.types.insert("String"),
            _ => false,
        };
        let named = |text: &str, args| {
            Type::Named(
                Name {
                    public: false,
                    text: text.into(),
                    span,
                },
                args,
            )
        };
        match ty {
            T::Int => named("Int", vec![]),
            T::Bool => named("Bool", vec![]),
            T::Str => named("String", vec![]),
            T::Fixed(w) => named(&format!("{w:?}"), vec![]),
            T::Record(r) => named(r, vec![]),
            T::Array => named("Array", vec![named("Int", vec![])]),
            T::Option(t) => {
                let inner = self.syntax(t);
                named("Option", vec![inner])
            }
            T::Result(t) => {
                let inner = self.syntax(t);
                named("Result", vec![inner, named("String", vec![])])
            }
        }
    }
}

fn type_name(ty: &Type) -> Option<&Name> {
    match ty {
        Type::Named(n, args) if args.is_empty() => Some(n),
        _ => None,
    }
}

fn bits(w: Width) -> u32 {
    match w {
        Width::I8 | Width::U8 => 8,
        Width::I16 | Width::U16 => 16,
        Width::I32 | Width::U32 => 32,
        Width::U64 => 64,
        Width::I128 | Width::U128 => 128,
    }
}

use crate::mask_bits as mask;

/// A built-in integer type name the module does not redeclare.
fn builtin<'n>(name: &'n Name, declared: &HashSet<String>) -> Fallible<&'n str> {
    let scalar = name.text == "Bool"
        || name.text == "Int"
        || Width::named(&name.text).is_some()
        || crate::endian_type(&name.text).is_some();
    // `U16Be` stands for `U16`, and `I64Be` for `Int`: the generated code
    // names the base type, so a declaration of either replaces it.
    let base =
        crate::endian_type(&name.text).map(|(base, _)| if base == "I64" { "Int" } else { base });
    let shadowed = [Some(name.text.as_str()), base]
        .into_iter()
        .flatten()
        .find(|t| declared.contains(*t));
    if let Some(t) = shadowed.filter(|_| scalar) {
        return Err(Diagnostic::new(
            "SHK-T001",
            name.span,
            format!(
                "this module declares its own type '{t}'; a layout field needs the built-in one"
            ),
        ));
    }
    Ok(&name.text)
}

fn bitfield(
    g: &mut Gen<'_>,
    record: &mut Struct,
    backing: &Name,
    msb0: bool,
    attrs: &[Option<Bits>],
    declared: &HashSet<String>,
) -> Fallible<(Generated, Option<usize>)> {
    let invalid = |span: Span, msg: String| Err(Diagnostic::new("SHK-T001", span, msg));
    let base = builtin(backing, declared)?;
    let (width_name, big_endian) = match crate::endian_type(base) {
        Some((w, big)) => (w, Some(big)),
        None => (base, None),
    };
    let (b, big_endian) = match (Width::named(width_name), big_endian) {
        (Some(Width::U8), None) => (Width::U8, Some(true)),
        (Some(w @ (Width::U16 | Width::U32 | Width::U64)), order) => (w, order),
        _ => {
            return invalid(
                backing.span,
                format!(
                    "a bitfield is backed by U8, U16, U32 or U64, or by U16Be, U16Le, U32Be, U32Le, U64Be or U64Le for byte conversions; found {}",
                    backing.text.replace("::", ".")
                ),
            );
        }
    };
    let n = bits(b);
    if record.fields.is_empty() {
        return invalid(
            record.name.span,
            "a bitfield needs at least one field".into(),
        );
    }
    let mut slots = vec![];
    let mut occupied = 0u128;
    let mut cursor = 0u32;
    for ((field, ty), attr) in record.fields.iter().zip(attrs) {
        let Some(ty_name) = type_name(ty) else {
            return invalid(
                field.span,
                "a bitfield field is Bool, U8, U16, U32 or U64".into(),
            );
        };
        let kind = match builtin(ty_name, declared)? {
            "Bool" => None,
            name => match Width::named(name) {
                Some(w @ (Width::U8 | Width::U16 | Width::U32 | Width::U64)) => Some(w),
                _ => {
                    return invalid(
                        ty_name.span,
                        format!(
                            "a bitfield field is Bool, U8, U16, U32 or U64; found {}",
                            ty_name.text.replace("::", ".")
                        ),
                    );
                }
            },
        };
        let limit = kind.map_or(1, bits);
        let (width, at, span) = match attr {
            Some(a) => (a.width, a.at, a.span),
            None => (limit, None, field.span),
        };
        if width == 0 || width > limit {
            return invalid(
                span,
                format!(
                    "field '{}' of type {} holds 1 to {limit} bits, not {width}",
                    field.text, ty_name.text
                ),
            );
        }
        let start = at.unwrap_or(cursor);
        if start + width > n {
            return invalid(
                span,
                format!(
                    "field '{}' needs bits {start}..{} but {} has {n} bits",
                    field.text,
                    start + width - 1,
                    backing.text.replace("::", ".")
                ),
            );
        }
        let shift = if msb0 { n - start - width } else { start };
        let bits_mask = mask(width) << shift;
        if occupied & bits_mask != 0 {
            let other: &BitSlot = slots
                .iter()
                .find(|s: &&BitSlot| (mask(s.width) << s.shift) & bits_mask != 0)
                .expect("overlapping field");
            return invalid(
                span,
                format!(
                    "field '{}' overlaps field '{}' ({} order)",
                    field.text,
                    other.name,
                    if msb0 { "msb0" } else { "lsb0" }
                ),
            );
        }
        occupied |= bits_mask;
        cursor = start + width;
        slots.push(BitSlot {
            name: field.text.clone(),
            ty: kind,
            width,
            shift,
        });
    }
    let layout = Bitfield {
        backing: b,
        big_endian,
        msb0,
        fields: slots,
    };
    let slots = &layout.fields;
    let unused = layout.unused_mask();
    debug_assert_eq!(unused, mask(n) & !occupied);
    let name = record.name.clone();
    let public = name.public;
    let me = T::Record(name.text.clone());
    let result = T::Result(Box::new(me.clone()));
    let backing_ty = T::Fixed(b);
    let field_ty = |s: &BitSlot| s.ty.map_or(T::Bool, T::Fixed);
    let mut fns = vec![];
    let mut methods = vec![];

    // try_from: the invariant of every narrower field.
    let mut predicate: Option<Expr> = None;
    let mut ranges = vec![];
    for s in slots {
        if let Some(w) = s.ty
            && s.width < bits(w)
        {
            let v = g.var(&s.name, &T::Fixed(w));
            let max = g.fixed(w, mask(s.width));
            let test = g.bin("<=", v, max, &T::Bool);
            predicate = Some(match predicate {
                Some(p) => g.bin("&&", p, test, &T::Bool),
                None => test,
            });
            ranges.push(format!("{}: {} bits", s.name, s.width));
        }
    }
    let predicate = match predicate {
        Some(p) => p,
        None => g.e(ExprKind::Lit(Literal::Bool(true)), &T::Bool),
    };
    let mut ctor = checked_record(&name, &[], &[], &record.fields, predicate);
    // A precise message; the shape stays the one `shiki prove` reads.
    if let ExprKind::If(_, _, Some(err)) = &mut ctor.body.kind
        && let ExprKind::Call(_, args) = &mut err.kind
        && let Some(Expr {
            kind: ExprKind::Lit(Literal::String(message)),
            ..
        }) = args.first_mut()
    {
        *message = if ranges.is_empty() {
            format!("{} invariant failed", name.text)
        } else {
            format!(
                "{}: a field does not fit in its bits ({})",
                name.text,
                ranges.join(", ")
            )
        }
        .into();
    }
    fns.push(ctor);

    // to_bits(self) -> B
    let mut packed: Option<Expr> = None;
    for s in slots {
        let this = g.var("self", &me);
        let value = g.field(&name.text, this, &s.name, &field_ty(s));
        let term = match s.ty {
            None => {
                let one = g.fixed(b, 1u128 << s.shift);
                let zero = g.fixed(b, 0);
                g.cond(value, one, zero, &backing_ty)
            }
            Some(w) => {
                let wide = g.convert(value, w, b);
                if s.shift == 0 {
                    wide
                } else {
                    let shift = g.fixed(b, s.shift.into());
                    g.bin("<<", wide, shift, &backing_ty)
                }
            }
        };
        packed = Some(match packed {
            Some(p) => g.bin("|", p, term, &backing_ty),
            None => term,
        });
    }
    let body = packed.expect("at least one field");
    methods.push(g.function(
        "to_bits".into(),
        public,
        vec![("self", me.clone())],
        &backing_ty,
        body,
    ));

    // T.from_bits(bits) -> Result[T, String]
    let mut values = vec![];
    for s in slots {
        let bits_var = g.var(BITS, &backing_ty);
        let value = match s.ty {
            None => {
                let m = g.fixed(b, 1u128 << s.shift);
                let masked = g.bin("&", bits_var, m, &backing_ty);
                let zero = g.fixed(b, 0);
                g.bin("!=", masked, zero, &T::Bool)
            }
            Some(w) => {
                let shifted = if s.shift == 0 {
                    bits_var
                } else {
                    let shift = g.fixed(b, s.shift.into());
                    g.bin(">>", bits_var, shift, &backing_ty)
                };
                let masked = if s.shift + s.width == n {
                    shifted
                } else {
                    let m = g.fixed(b, mask(s.width));
                    g.bin("&", shifted, m, &backing_ty)
                };
                g.convert(masked, b, w)
            }
        };
        values.push((s.name.clone(), value));
    }
    let built = g.record(&name, values, true);
    let mut body = g.ok(built, &me);
    if unused != 0 {
        let bits_var = g.var(BITS, &backing_ty);
        let m = g.fixed(b, unused);
        let masked = g.bin("&", bits_var, m, &backing_ty);
        let zero = g.fixed(b, 0);
        let test = g.bin("!=", masked, zero, &T::Bool);
        let fail = g.fail(layout.unused_message(&name.text), &me);
        body = g.cond(test, fail, body, &result);
    }
    fns.push(g.function(
        format!("{}@from_bits", name.text),
        public,
        vec![(BITS, backing_ty.clone())],
        &result,
        body,
    ));

    // with_<field>(self, v) -> Result[T, String]: as visible as the field,
    // so a private field stays read-only outside the module.
    let field_public: Vec<bool> = record.fields.iter().map(|(f, _)| f.public).collect();
    for (s, field_public) in slots.iter().zip(field_public) {
        let ty = field_ty(s);
        let mut values = vec![];
        for other in slots {
            let value = if other.name == s.name {
                g.var(VALUE, &ty)
            } else {
                let this = g.var("self", &me);
                g.field(&name.text, this, &other.name, &field_ty(other))
            };
            values.push((other.name.clone(), value));
        }
        let built = g.record(&name, values, true);
        let mut body = g.ok(built, &me);
        if let Some(w) = s.ty
            && s.width < bits(w)
        {
            let v = g.var(VALUE, &ty);
            let max = g.fixed(w, mask(s.width));
            let test = g.bin("<=", v, max, &T::Bool);
            let fail = g.fail(Bitfield::range_message(&name.text, s), &me);
            body = g.cond(test, body, fail, &result);
        }
        methods.push(g.function(
            format!("with_{}", s.name),
            public && field_public,
            vec![("self", me.clone()), (VALUE, ty)],
            &result,
            body,
        ));
    }

    let bytes = big_endian.map(|big| {
        let len = (n / 8) as usize;
        // to_bytes(self) -> Array[Int]
        let mut items = vec![];
        for k in 0..len {
            let bits_var = g.var(BITS, &backing_ty);
            let shift = 8 * if big { len - 1 - k } else { k } as u32;
            let shifted = if shift == 0 {
                bits_var
            } else {
                let s = g.fixed(b, shift.into());
                g.bin(">>", bits_var, s, &backing_ty)
            };
            let byte = if len == 1 {
                shifted
            } else {
                let m = g.fixed(b, 255);
                g.bin("&", shifted, m, &backing_ty)
            };
            items.push(g.widen(byte, b));
        }
        let array = g.e(ExprKind::Array(items), &T::Array);
        let this = g.var("self", &me);
        let value = g.method(this, "to_bits", vec![], &me, &backing_ty);
        let binding = g.name(BITS, &backing_ty.tag());
        let body = g.e(
            ExprKind::Block(
                vec![Statement::Let {
                    mutable: false,
                    local: false,
                    name: binding,
                    annotation: None,
                    value,
                }],
                Some(Box::new(array)),
            ),
            &T::Array,
        );
        methods.push(g.function(
            "to_bytes".into(),
            public,
            vec![("self", me.clone())],
            &T::Array,
            body,
        ));

        // T.from_bytes(bytes) -> Result[T, String]
        let mut packed: Option<Expr> = None;
        for k in 0..len {
            let byte = byte_at(g, k);
            let wide = g.narrow(byte, b);
            let shift = 8 * if big { len - 1 - k } else { k } as u32;
            let term = if shift == 0 {
                wide
            } else {
                let s = g.fixed(b, shift.into());
                g.bin("<<", wide, s, &backing_ty)
            };
            packed = Some(match packed {
                Some(p) => g.bin("|", p, term, &backing_ty),
                None => term,
            });
        }
        let decoded = g.call(
            &format!("{}@from_bits", name.text),
            vec![packed.expect("at least one byte")],
            &result,
        );
        let body = checked_bytes(g, &name.text, len, &me, decoded);
        fns.push(g.function(
            format!("{}@from_bytes", name.text),
            public,
            vec![(BYTES, T::Array)],
            &result,
            body,
        ));
        let size = g.int(len as i64);
        fns.push(g.function(
            format!("{}@byte_len", name.text),
            public,
            vec![],
            &T::Int,
            size,
        ));
        len
    });
    record.bitfield = Some(layout);
    Ok(((fns, methods), bytes))
}

/// `bytes[k]`
fn byte_at(g: &mut Gen<'_>, k: usize) -> Expr {
    let bytes = g.var(BYTES, &T::Array);
    let index = g.int(k as i64);
    g.e(ExprKind::Index(Box::new(bytes), Box::new(index)), &T::Int)
}

/// Check the length and the range of every byte before `decoded`.
fn checked_bytes(g: &mut Gen<'_>, record: &str, len: usize, me: &T, decoded: Expr) -> Expr {
    let result = T::Result(Box::new(me.clone()));
    let mut out_of_range: Option<Expr> = None;
    for k in 0..len {
        let low = byte_at(g, k);
        let zero = g.int(0);
        let below = g.bin("<", low, zero, &T::Bool);
        let high = byte_at(g, k);
        let max = g.int(255);
        let above = g.bin(">", high, max, &T::Bool);
        let test = g.bin("||", below, above, &T::Bool);
        out_of_range = Some(match out_of_range {
            Some(p) => g.bin("||", p, test, &T::Bool),
            None => test,
        });
    }
    let fail = g.fail(format!("{record}: byte outside 0..255"), me);
    let body = g.cond(
        out_of_range.expect("at least one byte"),
        fail,
        decoded,
        &result,
    );
    // `bytes.len() != len`, with the actual length in the message.
    let bytes = g.var(BYTES, &T::Array);
    let actual = g.method(bytes, "len", vec![], &T::Array, &T::Int);
    let expected = g.int(len as i64);
    let wrong = g.bin("!=", actual, expected, &T::Bool);
    let prefix = g.string(format!("{record}: expected {len} bytes, got "));
    let bytes = g.var(BYTES, &T::Array);
    let actual = g.method(bytes, "len", vec![], &T::Array, &T::Int);
    let actual = g.method(actual, "to_string", vec![], &T::Int, &T::Str);
    let message = g.bin("+", prefix, actual, &T::Str);
    let fail = g.err(message, me);
    g.cond(wrong, fail, body, &result)
}

/// One field of a packet.
enum Slot {
    /// `U8`, `I8` or `Bool`: one byte.
    Byte(Option<Width>),
    /// A fixed-width multi-byte integer and its byte order.
    Fixed(Width, bool),
    /// `I64Be` or `I64Le`: an `Int`.
    Int(bool),
    /// An earlier `@bitfield` or `@packet` record of this module.
    Nested(String, usize),
}

impl Slot {
    fn len(&self) -> usize {
        match self {
            Slot::Byte(_) => 1,
            Slot::Fixed(w, _) => (bits(*w) / 8) as usize,
            Slot::Int(_) => 8,
            Slot::Nested(_, n) => *n,
        }
    }
    fn ty(&self) -> T {
        match self {
            Slot::Byte(None) => T::Bool,
            Slot::Byte(Some(w)) | Slot::Fixed(w, _) => T::Fixed(*w),
            Slot::Int(_) => T::Int,
            Slot::Nested(n, _) => T::Record(n.clone()),
        }
    }
}

fn packet(
    g: &mut Gen<'_>,
    record: &Struct,
    attrs: &[Option<Bits>],
    declared: &HashSet<String>,
    sizes: &HashMap<String, Option<usize>>,
) -> Fallible<(Generated, usize)> {
    let invalid = |span: Span, msg: String| Err(Diagnostic::new("SHK-T001", span, msg));
    if record.fields.is_empty() {
        return invalid(record.name.span, "a packet needs at least one field".into());
    }
    if let Some(bits) = attrs.iter().flatten().next() {
        return invalid(bits.span, "@bits belongs to a field of a @bitfield".into());
    }
    let mut slots = vec![];
    for (field, ty) in &record.fields {
        let Some(name) = type_name(ty) else {
            return invalid(
                field.span,
                format!("unsupported packet field type for '{}'", field.text),
            );
        };
        let slot = if let Some(size) = sizes.get(&name.text) {
            match size {
                Some(n) => Slot::Nested(name.text.clone(), *n),
                None => {
                    return invalid(
                        name.span,
                        format!(
                            "bitfield {} has no byte order; back it with an endian type such as U16Be",
                            name.text
                        ),
                    );
                }
            }
        } else {
            let text = builtin(name, declared)?;
            match (text, crate::endian_type(text)) {
                ("Bool", _) => Slot::Byte(None),
                ("U8", _) => Slot::Byte(Some(Width::U8)),
                ("I8", _) => Slot::Byte(Some(Width::I8)),
                (_, Some(("I64", big))) => Slot::Int(big),
                (_, Some((base, big))) => Slot::Fixed(Width::named(base).expect("width"), big),
                ("U128" | "I128", None) => {
                    return invalid(
                        name.span,
                        format!(
                            "a packet field cannot be a 128-bit integer; use U8, I8 or a 16-, 32- or 64-bit endian integer such as U64Be (field '{}')",
                            field.text
                        ),
                    );
                }
                ("U16" | "U32" | "U64" | "I16" | "I32" | "I64" | "Int", None) => {
                    return invalid(
                        name.span,
                        format!(
                            "a packet field needs a byte order: use {0}Be or {0}Le (field '{1}')",
                            if text == "Int" { "I64" } else { text },
                            field.text
                        ),
                    );
                }
                _ => {
                    return invalid(
                        name.span,
                        format!(
                            "a packet field is U8, I8, Bool, an endian integer such as U16Be, or an earlier @bitfield or @packet record of this module; found {}",
                            // `net.Flags`, as written, not the linked `net::Flags`.
                            name.text.replace("::", ".")
                        ),
                    );
                }
            }
        };
        slots.push((field.text.clone(), slot));
    }
    let name = record.name.clone();
    let public = name.public;
    let me = T::Record(name.text.clone());
    let result = T::Result(Box::new(me.clone()));
    let len: usize = slots.iter().map(|(_, s)| s.len()).sum();
    let mut fns = vec![];
    let mut methods = vec![];

    // to_bytes(self) -> Array[Int]
    let mut parts: Vec<Expr> = vec![];
    let mut run: Vec<Expr> = vec![];
    for (field, slot) in &slots {
        let ty = slot.ty();
        let value = |g: &mut Gen<'_>| {
            let this = g.var("self", &me);
            g.field(&name.text, this, field, &ty)
        };
        match slot {
            Slot::Byte(None) => {
                let flag = value(g);
                let one = g.int(1);
                let zero = g.int(0);
                run.push(g.cond(flag, one, zero, &T::Int));
            }
            Slot::Byte(Some(Width::I8)) => {
                // Two's complement: (x + 256) % 256.
                let x = value(g);
                let n = g.widen(x, Width::I8);
                let k = g.int(256);
                let sum = g.bin("+", n, k, &T::Int);
                let k = g.int(256);
                run.push(g.bin("%", sum, k, &T::Int));
            }
            Slot::Byte(Some(w)) => {
                let x = value(g);
                run.push(g.widen(x, *w));
            }
            Slot::Fixed(w, big) => {
                let size = slot.len();
                for k in 0..size {
                    let shift = 8 * if *big { size - 1 - k } else { k } as u32;
                    let x = value(g);
                    let shifted = if shift == 0 {
                        x
                    } else {
                        let s = g.fixed(*w, shift.into());
                        g.bin(">>", x, s, &ty)
                    };
                    let m = g.fixed(*w, 255);
                    let byte = g.bin("&", shifted, m, &ty);
                    run.push(g.widen(byte, *w));
                }
            }
            Slot::Int(big) => {
                for k in 0..8 {
                    let shift = 8 * if *big { 7 - k } else { k };
                    let x = value(g);
                    let shifted = if shift == 0 {
                        x
                    } else {
                        let s = g.int(shift);
                        g.bin(">>", x, s, &T::Int)
                    };
                    let m = g.int(255);
                    run.push(g.bin("&", shifted, m, &T::Int));
                }
            }
            Slot::Nested(..) => {
                if !run.is_empty() {
                    let items = std::mem::take(&mut run);
                    parts.push(g.e(ExprKind::Array(items), &T::Array));
                }
                let x = value(g);
                parts.push(g.method(x, "to_bytes", vec![], &ty, &T::Array));
            }
        }
    }
    if !run.is_empty() {
        parts.push(g.e(ExprKind::Array(run), &T::Array));
    }
    let mut parts = parts.into_iter();
    let mut body = parts.next().expect("at least one field");
    for part in parts {
        body = g.method(body, "concat", vec![part], &T::Array, &T::Array);
    }
    methods.push(g.function(
        "to_bytes".into(),
        public,
        vec![("self", me.clone())],
        &T::Array,
        body,
    ));

    // T.from_bytes(bytes) -> Result[T, String]
    let mut values = vec![];
    let mut flags = vec![];
    let mut offset = 0usize;
    for (field, slot) in &slots {
        let ty = slot.ty();
        let value = match slot {
            Slot::Byte(None) => {
                flags.push((field.clone(), offset));
                let byte = byte_at(g, offset);
                let one = g.int(1);
                g.bin("==", byte, one, &T::Bool)
            }
            Slot::Byte(Some(Width::I8)) => {
                let test = byte_at(g, offset);
                let half = g.int(128);
                let negative = g.bin(">=", test, half, &T::Bool);
                let byte = byte_at(g, offset);
                let k = g.int(256);
                let low = g.bin("-", byte, k, &T::Int);
                let byte = byte_at(g, offset);
                let n = g.cond(negative, low, byte, &T::Int);
                g.narrow(n, Width::I8)
            }
            Slot::Byte(Some(w)) => {
                let byte = byte_at(g, offset);
                g.narrow(byte, *w)
            }
            Slot::Fixed(w, big) => {
                let size = slot.len();
                let mut packed: Option<Expr> = None;
                for k in 0..size {
                    let byte = byte_at(g, offset + k);
                    let wide = g.narrow(byte, *w);
                    let shift = 8 * if *big { size - 1 - k } else { k } as u32;
                    let term = if shift == 0 {
                        wide
                    } else {
                        let s = g.fixed(*w, shift.into());
                        g.bin("<<", wide, s, &ty)
                    };
                    packed = Some(match packed {
                        Some(p) => g.bin("|", p, term, &ty),
                        None => term,
                    });
                }
                packed.expect("at least one byte")
            }
            Slot::Int(big) => {
                let mut packed: Option<Expr> = None;
                for k in 0..8 {
                    let byte = byte_at(g, offset + k);
                    let shift = 8 * if *big { 7 - k } else { k } as i64;
                    let term = if shift == 0 {
                        byte
                    } else {
                        let s = g.int(shift);
                        g.bin("<<", byte, s, &T::Int)
                    };
                    packed = Some(match packed {
                        Some(p) => g.bin("|", p, term, &T::Int),
                        None => term,
                    });
                }
                packed.expect("eight bytes")
            }
            Slot::Nested(nested, size) => {
                let bytes = g.var(BYTES, &T::Array);
                let lo = g.int(offset as i64);
                let hi = g.int((offset + size) as i64);
                let option = T::Option(Box::new(T::Array));
                let part = g.method(bytes, "slice", vec![lo, hi], &T::Array, &option);
                let part = g.method(part, "unwrap", vec![], &option, &T::Array);
                let nested_result = T::Result(Box::new(ty.clone()));
                let decoded = g.call(&format!("{nested}@from_bytes"), vec![part], &nested_result);
                g.e(ExprKind::Try(Box::new(decoded)), &ty)
            }
        };
        offset += slot.len();
        values.push((field.clone(), value));
    }
    let built = g.record(&name, values, false);
    let mut decoded = g.ok(built, &me);
    for (field, k) in flags.into_iter().rev() {
        let byte = byte_at(g, k);
        let one = g.int(1);
        let test = g.bin(">", byte, one, &T::Bool);
        let fail = g.fail(format!("{}.{field}: expected byte 0 or 1", name.text), &me);
        decoded = g.cond(test, fail, decoded, &result);
    }
    let body = checked_bytes(g, &name.text, len, &me, decoded);
    fns.push(g.function(
        format!("{}@from_bytes", name.text),
        public,
        vec![(BYTES, T::Array)],
        &result,
        body,
    ));
    let size = g.int(len as i64);
    fns.push(g.function(
        format!("{}@byte_len", name.text),
        public,
        vec![],
        &T::Int,
        size,
    ));
    Ok(((fns, methods), len))
}
