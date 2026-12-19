//! Byte spans always refer to the original UTF-8 input, including BOM and CRLF.
mod comptime;
mod constant;
pub use comptime::MacroExpansion;
mod format;
mod instances;
pub use format::format_source;
pub use instances::expand_generic_traits;
mod lexer;
mod link;
mod parser;

/// Height of the syntax tree before `syntax tree depth limit exceeded`.
/// A left-associative chain such as `1 + 1 + ...` adds one level per
/// operator, so long flat chains need a high limit; the analyses that walk
/// the tree run on the CLI's large stack (ADR 0117). The browser build
/// keeps a limit its fixed WebAssembly stack allows. Nesting through
/// brackets and blocks has its own, smaller limit.
#[cfg(not(target_family = "wasm"))]
pub const SYNTAX_HEIGHT_LIMIT: usize = 12_000;
#[cfg(target_family = "wasm")]
pub const SYNTAX_HEIGHT_LIMIT: usize = 256;
pub use link::{
    STANDARD_MODULES, link_implicit, load, load_package, load_package_with, standard_module,
    with_standard_module,
};

pub use lexer::{Kind, Token, decode_literal, lex, lex_recovering};
pub use parser::{
    DERIVABLE, EDITION, EFFECTS, OPERATOR_BOUNDS, OPERATORS, RESERVED, STATIC_BOUNDS, parse,
    parse_expression, parse_file, parse_imports, parse_recovering, parse_submission,
    parse_submission_in,
};
pub use parser::{
    IMPLICIT_MODULES, ModuleInfo, frameless, implicit_member, implicit_module, module_info,
    parse_expression_with_imports,
};
pub use parser::{parse_syntax, parse_syntax_recovering};

mod core_types;
pub mod suggest;
pub use core_types::*;

#[derive(Debug)]
pub struct Cst {
    height: usize,
    pub kind: &'static str,
    pub children: Vec<Element>,
}

#[derive(Debug)]
pub enum Element {
    Node(Cst),
    Token(Token),
}

impl Cst {
    fn new(kind: &'static str, children: Vec<Element>) -> Self {
        let height = 1 + children
            .iter()
            .map(|el| match el {
                Element::Node(n) => n.height,
                Element::Token(_) => 0,
            })
            .max()
            .unwrap_or(0);
        Self {
            kind,
            children,
            height,
        }
    }

    pub fn text(&self, source: &str) -> String {
        // Iterative, as a flat operator chain may be thousands of nodes tall.
        let mut out = String::new();
        let mut stack = vec![self.children.iter()];
        while let Some(children) = stack.last_mut() {
            match children.next() {
                Some(Element::Node(n)) => stack.push(n.children.iter()),
                Some(Element::Token(t)) => out.push_str(t.text(source)),
                None => {
                    stack.pop();
                }
            }
        }
        out
    }
}

impl Drop for Cst {
    /// Frees tall trees without recursing once per level.
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(element) = pending.pop() {
            if let Element::Node(mut node) = element {
                pending.append(&mut node.children);
            }
        }
    }
}

#[derive(Debug)]
pub struct Program {
    /// Unexpanded forms retained only by parse_syntax. Executable programs
    /// use the evaluated constants and expansion records instead.
    pub syntax: Option<Box<SyntaxInputs>>,
    pub cst: Cst,
    pub module: Option<String>,
    pub imports: Vec<Import>,
    /// Source applications, including those folded away by comptime.
    pub expansions: Vec<MacroExpansion>,
    pub aliases: Vec<TypeAlias>,
    pub traits: Vec<Trait>,
    /// Generic traits (ADR 0161), moved out of `traits` once every use has
    /// been replaced by an instance.
    pub templates: Vec<Trait>,
    pub impls: Vec<Impl>,
    pub functions: Vec<Function>,
    pub operations: Vec<Prototype>,
    pub proofs: Vec<Theorem>,
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
    /// Module-level constants. Every use was already replaced by its value
    /// during parsing (ADR 0099); these remain for tooling and exports.
    pub consts: Vec<Const>,
    /// The synthetic spans of generated layout code (ADR 0108), each range
    /// with the name of the record that produced it.
    pub synthetic: Vec<(Span, Span)>,
    /// Regions of moved copies of source text (ADR 0161): a default body
    /// that a second instance of a generic trait inherits keeps its
    /// layout at a synthetic offset, so the checker can record its types
    /// apart from the first instance's. Each region starts at the source
    /// offset given with it.
    pub shifted: Vec<(Span, usize)>,
    /// Integer literal tokens written with the `i64` suffix, which keep the
    /// Int type where an unsuffixed literal adopts a fixed width (ADR 0124).
    pub suffixed: Vec<Span>,
    /// The array literals that replace uses of array constants (ADR 0168),
    /// by span. Every backend builds each of them once and shares it, as
    /// the value of the constant.
    pub constant_arrays: std::collections::HashSet<Span>,
    /// `comptime { ... }` blocks that call pure user functions or produce rich
    /// types, deferred from syntax-level folding to post-check compile-time
    /// evaluation (#450).
    pub deferred_comptime: std::collections::HashSet<Span>,
    /// The names this module (the entry, after linking) re-exports with
    /// `pub import` (ADR 0167), for documentation and editors.
    pub reexports: Vec<Reexport>,
    /// `alias.member` where a local variable shadows the module alias and
    /// the module exports `member` (#252): the span of the variable and a
    /// note for a diagnostic about the access.
    pub shadowed: Vec<(Span, String)>,
    /// Spans of declarations and struct fields marked `pub(pkg)`.
    pub package_visible: std::collections::HashSet<Span>,
    /// Package ID that each source file belongs to (0 = entry package).
    pub file_packages: std::collections::HashMap<usize, usize>,
    /// The aliases of the implicit modules (ADR 0291) whose members this
    /// file spells as paths, such as `WebFormat` for `WebFormat.encode`.
    pub implicit: Vec<String>,
}

#[derive(Debug, Default)]
pub struct SyntaxInputs {
    pub macros: Vec<(Prototype, Expr)>,
    pub macro_calls: Vec<Span>,
    pub initializers: Vec<(Name, Expr)>,
    pub comptime_blocks: Vec<Span>,
}

/// Effective visibility of a declaration across module and package boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visibility {
    Private,
    Package,
    Public,
}

impl Visibility {
    pub(crate) fn visible_to(self, same_package: bool) -> bool {
        match self {
            Self::Public => true,
            Self::Package => same_package,
            Self::Private => false,
        }
    }
}

/// `const NAME: Type = expr` evaluated at compile time (ADR 0099).
#[derive(Debug, Clone)]
pub struct Const {
    pub name: Name,
    pub ty: Type,
    pub value: Constant,
}

/// The value of a constant: a literal, or an array of constant values
/// (ADR 0168), each element with the span of the initializer that made it.
#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Literal(Literal),
    Array(std::sync::Arc<Vec<(Span, Constant)>>),
}

impl Program {
    /// The traits as declared in source: generic traits, not their
    /// instances (ADR 0161), and every other trait.
    pub fn declared_traits(&self) -> impl Iterator<Item = &Trait> {
        self.traits
            .iter()
            .filter(|t| t.instance.is_none())
            .chain(&self.templates)
    }

    /// The source span that stands for `span`: the record name for the
    /// synthetic span of generated layout code, otherwise `span` itself.
    pub fn origin(&self, span: Span) -> Span {
        if !span.is_synthetic() {
            return span;
        }
        if let Some((range, source)) = self.shifted.iter().find(|(range, _)| {
            range.file == span.file && range.start <= span.start && span.end <= range.end
        }) {
            return Span {
                file: span.file,
                start: span.start - range.start + source,
                end: span.end - range.start + source,
            };
        }
        self.synthetic
            .iter()
            .find(|(range, _)| {
                range.file == span.file && range.start <= span.start && span.start < range.end
            })
            .map_or(span, |&(_, origin)| origin)
    }
    pub fn type_names(&self) -> impl Iterator<Item = &Name> {
        self.structs
            .iter()
            .map(|s| &s.name)
            .chain(self.enums.iter().map(|e| &e.name))
            .chain(self.traits.iter().map(|t| &t.name))
            .chain(self.aliases.iter().map(|a| &a.name))
    }
    pub fn value_names(&self) -> impl Iterator<Item = &Name> {
        self.functions
            .iter()
            .map(|f| &f.name)
            .chain(self.operations.iter().map(|op| &op.name))
            .chain(
                self.enums
                    .iter()
                    .flat_map(|e| e.variants.iter().map(|(v, _)| v)),
            )
            .chain(self.consts.iter().map(|c| &c.name))
    }
}

#[derive(Debug, Clone)]
pub struct Name {
    pub public: bool,
    pub text: String,
    pub span: Span,
}

/// The logic has a separate namespace and no runtime expressions.
#[derive(Debug)]
pub struct Theorem {
    pub name: Name,
    pub binders: Vec<(Name, ProofType)>,
    pub goal: Equality,
    pub script: Option<Vec<Tactic>>,
}

#[derive(Debug)]
pub enum ProofType {
    Nat,
    Fin(Vec<Atom>),
    Vector(Vec<Atom>),
    Matrix(Vec<Atom>, Vec<Atom>),
    Evidence(Equality),
}

#[derive(Debug)]
pub struct Equality(pub Vec<Atom>, pub Vec<Atom>);

#[derive(Debug)]
pub enum Atom {
    Nat(u64),
    Var(Name),
    Length(Name),
    Element(Name, Name),
    Dimension(Name, bool),
    Cell(Name, Name, Name),
}

#[derive(Debug)]
pub struct Tactic {
    pub op: Name,
    pub target: Option<Name>,
    pub args: Vec<Name>,
}

#[derive(Debug)]
pub struct Import {
    pub path: String,
    pub alias: Name,
    /// `import geo.shapes.{Point, origin}` (#216): the names usable without
    /// the module prefix. The module's alias is then hidden. A name of
    /// `pub import geo.{Point}` is `public`: the module re-exports it.
    pub names: Vec<Name>,
}

/// A name that `pub import geo.{Shape}` re-exports: the importing module's
/// spelling and the original declaration it stands for.
#[derive(Debug, Clone)]
pub struct Reexport {
    /// The name as written in the braces of the `pub import`.
    pub name: Name,
    /// The dotted path written in the `pub import`.
    pub path: String,
    /// The module that declares the original item, as its package names
    /// it (`geo.core`).
    pub module: String,
    /// The file that declares the original item.
    pub file: usize,
    /// The original item's name in that file, as written there.
    pub original: String,
}

/// An equality on an associated type of a bound (ADR 0149): in
/// `fn f[T: Add[T, Output = T]]`, `param` is `T`, `interface` is `Add`,
/// `item` is `Output` and `ty` is `T`.
#[derive(Debug, Clone)]
pub struct Equation {
    pub param: Name,
    pub interface: Name,
    pub item: Name,
    pub ty: Type,
}

#[derive(Debug, Clone)]
pub struct TypeParam {
    pub name: Name,
    pub constant: bool,
}
impl std::ops::Deref for TypeParam {
    type Target = Name;
    fn deref(&self) -> &Name {
        &self.name
    }
}

#[derive(Debug)]
pub struct TypeAlias {
    pub name: Name,
    pub generics: Vec<TypeParam>,
    pub target: Type,
}

#[derive(Debug)]
pub struct Trait {
    pub name: Name,
    /// `trait Conv[T]` (ADR 0161): the type parameters of a generic trait.
    /// Linking replaces each use `Conv[String]` with an instance trait of
    /// its own, so the checker sees only traits without parameters.
    pub generics: Vec<TypeParam>,
    /// For an instance of a generic trait, the generic trait's name and
    /// the type arguments of this instance.
    pub instance: Option<(Name, Vec<Type>)>,
    /// `trait B: A + C` (ADR 0119): every implementation of `B` needs one
    /// of `A` and `C`, and a bound `T: B` also provides them.
    pub supertraits: Vec<Name>,
    pub associated: Vec<Name>,
    /// Every method signature, including those with a default body.
    pub methods: Vec<Prototype>,
    /// Default bodies (ADR 0104): an implementation that omits one of
    /// these methods uses the body here, checked once with `Self: Trait`.
    pub defaults: Vec<Function>,
}

#[derive(Debug)]
pub struct Impl {
    pub generics: Vec<TypeParam>,
    pub bounds: Vec<(Name, Name)>,
    pub target: Name,
    pub interface: Option<Name>,
    /// The type arguments of a generic standard trait, as in
    /// `impl From[Celsius] for Fahrenheit` (ADR 0104).
    pub interface_args: Vec<Type>,
    pub associated: Vec<(Name, Type)>,
    pub methods: Vec<Function>,
    /// Synthesized by `@derive(...)`; the interface name spans the
    /// argument of the attribute (ADR 0104).
    pub derived: bool,
}

pub type Effects = std::collections::BTreeSet<String>;

/// A tail is bound by the direct callback parameters of a declaration.
/// Keep it separate from concrete labels used in package permission reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectRow {
    /// An async callback must be invoked as a task, even after row widening.
    /// This is part of the calling convention, not a dischargeable label.
    pub async_callback: bool,
    pub labels: Effects,
    pub tail: Option<String>,
}

impl EffectRow {
    pub fn is_empty(&self) -> bool {
        self.labels.is_empty() && self.tail.is_none()
    }
}

impl std::fmt::Display for EffectRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return Ok(());
        }
        write!(f, " effects {{ ")?;
        for (index, label) in self.labels.iter().enumerate() {
            if index != 0 {
                write!(f, ", ")?;
            }
            if label.contains("::") {
                let visible = label.strip_prefix("@::").unwrap_or(label);
                f.write_str(&visible.replace("::", "."))?;
            } else {
                f.write_str(label)?;
            }
        }
        if let Some(name) = &self.tail {
            if !self.labels.is_empty() {
                write!(f, " ")?;
            }
            write!(f, "| {name}")?;
        }
        write!(f, " }}")
    }
}

#[derive(Debug, Clone)]
pub struct Prototype {
    pub name: Name,
    /// The type parameters of a trait method itself (ADR 0162).
    pub generics: Vec<TypeParam>,
    pub params: Vec<(Name, Type)>,
    /// The positions of the `local` parameters (ADR 0252), ascending.
    pub local_params: Vec<usize>,
    pub result: Option<Type>,
    pub effects: EffectRow,
    /// `@no_alloc` on a trait method: every implementation must be a
    /// verified `@no_alloc` method, so calls through a bound or a trait
    /// object stay allocation-free (ADR 0106).
    pub no_alloc: bool,
    /// `async fn` in a trait: every implementation is an async method,
    /// called with `await` (ADR 0200).
    pub asynchronous: bool,
}

#[derive(Debug, Clone)]
pub enum Type {
    Const(usize, Span),
    Tensor(Dtype, Vec<Type>, Span),
    Projection(Name),
    Numeric(Numeric),
    Named(Name, Vec<Type>),
    Function(Vec<Type>, Box<Type>, EffectRow),
    /// `dyn Trait`, optionally `+ Send` and `+ Sync` (ADR 0080). The first
    /// name is the trait; the span covers the whole type from `dyn`.
    Dyn(Vec<Name>, Span),
}

impl Type {
    pub fn span(&self) -> Option<Span> {
        match self {
            Self::Named(n, _) | Self::Projection(n) => Some(n.span),
            Self::Const(_, s) | Self::Tensor(_, _, s) | Self::Dyn(_, s) => Some(*s),
            Self::Numeric(_) | Self::Function(..) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Closure {
    pub effects: EffectRow,
    /// `None` is an omitted annotation, inferred from the expected
    /// function type (ADR 0099).
    pub params: Vec<(Name, Option<Type>)>,
    pub result: Option<Type>,
    pub body: Expr,
    /// True when synthesized by desugaring a `use pat <- call` expression (#449).
    pub from_use: bool,
}

#[derive(Debug, Default)]
pub struct CommandAttrs {
    pub name: Option<String>,
    pub version: Option<String>,
    pub about: String,
    pub args: std::collections::BTreeMap<String, ArgAttrs>,
}

#[derive(Clone, Debug, Default)]
pub struct ArgAttrs {
    pub short: Option<String>,
    pub long: Option<String>,
    pub positional: bool,
    pub count: bool,
    pub subcommand: bool,
    pub default: Option<String>,
    pub env: Option<String>,
    pub help: String,
}

#[derive(Debug)]
pub struct Struct {
    pub cli: CommandAttrs,
    pub affine: bool,
    pub generics: Vec<TypeParam>,
    /// `struct S[T: Ord]` (ADR 0119): every literal requires the bounds,
    /// and every `impl` of `S` assumes them.
    pub bounds: Vec<(Name, Name)>,
    pub name: Name,
    pub fields: Vec<(Name, Type)>,
    /// Explicit CSV labels keyed by the local field name.
    pub csv_names: std::collections::BTreeMap<String, String>,
    /// JSON wire attributes keyed by the local field name (ADR 0078).
    pub json: std::collections::BTreeMap<String, JsonAttrs>,
    /// Spans of default field value expressions keyed by the local field name (ADR 0111).
    /// Each expression itself lives in its synthesized `S@default$f` helper function.
    pub defaults: std::collections::BTreeMap<String, Span>,
    /// The bit layout of an `@bitfield` record (ADR 0108). The parser
    /// generates its constructor and conversions; the verifier reads it.
    pub bitfield: Option<Bitfield>,
    /// Type-level `@serde(...)` attributes (ADR 0112).
    pub serde: Option<SerdeTypeAttrs>,
    /// Field-level `@serde(...)` attributes keyed by the local field name (ADR 0112).
    pub serde_fields: std::collections::BTreeMap<String, SerdeFieldAttrs>,
}

/// An `@bitfield(Backing, lsb0 | msb0)` record (ADR 0108): every field is
/// a `Bool` or an unsigned integer packed into one unsigned backing value.
#[derive(Clone, Debug, PartialEq)]
pub struct Bitfield {
    pub backing: Width,
    /// The byte order of `to_bytes` and `from_bytes`, if the record has one:
    /// `Some(true)` is big-endian. A `U8` backing has bytes in either order.
    pub big_endian: Option<bool>,
    pub msb0: bool,
    pub fields: Vec<BitSlot>,
}

impl Bitfield {
    /// The bits of the backing value no field occupies.
    pub fn unused_mask(&self) -> u128 {
        let all = mask_bits(self.backing_bits());
        self.fields
            .iter()
            .fold(all, |rest, f| rest & !(mask_bits(f.width) << f.shift))
    }
    pub fn backing_bits(&self) -> u32 {
        match self.backing {
            Width::I8 | Width::U8 => 8,
            Width::I16 | Width::U16 => 16,
            Width::I32 | Width::U32 => 32,
            Width::U64 => 64,
            Width::I128 | Width::U128 => 128,
        }
    }
    /// The `Err` of `from_bits` when an unused bit is set.
    pub fn unused_message(&self, record: &str) -> String {
        format!(
            "{record}: unused bits must be zero (mask {:#x})",
            self.unused_mask()
        )
    }
    /// The `Err` of `with_<field>` for a value wider than the field.
    pub fn range_message(record: &str, field: &BitSlot) -> String {
        format!(
            "{record}.{}: value does not fit in {} bits",
            field.name, field.width
        )
    }
}

/// A literal `format` template with its named fields (`{total}`,
/// `{:width$}`) replaced by positions after the `count` written arguments,
/// and the names in order with their byte offsets in the unescaped
/// template (ADR 0123).
pub fn format_names(template: &str, count: usize) -> (String, Vec<(String, usize)>) {
    let mut names: Vec<(String, usize)> = vec![];
    // A name shown both with `{x}` and `{x:?}` is passed twice: `{:?}`
    // shows the value itself, the other field its Display rendering.
    let mut keys: Vec<String> = vec![];
    let mut index = |name: &str, debug: bool, at: usize, names: &mut Vec<(String, usize)>| {
        let key = if debug {
            format!("{name}?")
        } else {
            name.to_owned()
        };
        let i = match keys.iter().position(|k| *k == key) {
            Some(i) => i,
            None => {
                keys.push(key);
                names.push((name.to_owned(), at));
                names.len() - 1
            }
        };
        (count + i).to_string()
    };
    let identifier = |s: &str| {
        s.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && s.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let at = template.len() - rest.len() + i;
        rest = &rest[i..];
        if rest.starts_with("{{") || rest.starts_with("}}") || rest.starts_with('}') {
            let n = if rest.starts_with("{{") || rest.starts_with("}}") {
                2
            } else {
                1
            };
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            continue;
        }
        let Some(close) = rest.find('}') else {
            break;
        };
        let item = &rest[1..close];
        let (position, spec) = match item.split_once(':') {
            Some((p, s)) => (p, Some(s)),
            None => (item, None),
        };
        out.push('{');
        if identifier(position) {
            let debug = spec.is_some_and(|s| s.ends_with('?'));
            out.push_str(&index(position, debug, at + 1, &mut names));
        } else {
            out.push_str(position);
        }
        if let Some(spec) = spec {
            out.push(':');
            // `name$` names the width or precision argument; a `$` fill
            // comes first and is followed by an alignment.
            let mut piece = spec;
            let spec_at = at + 2 + position.len();
            while let Some(d) = piece.find('$') {
                let start = piece[..d]
                    .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map_or(0, |j| j + 1);
                let mut start = start;
                // `{:0width$}`: the zero flag comes before a named width.
                if piece[start..d].starts_with('0') && identifier(&piece[start + 1..d]) {
                    start += 1;
                }
                let word = &piece[start..d];
                out.push_str(&piece[..start]);
                if identifier(word) {
                    let offset = spec_at + (spec.len() - piece.len()) + start;
                    out.push_str(&index(word, false, offset, &mut names));
                } else {
                    out.push_str(word);
                }
                out.push('$');
                piece = &piece[d + 1..];
            }
            out.push_str(piece);
        }
        out.push('}');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    (out, names)
}

/// The value with the lowest `width` bits set.
pub fn mask_bits(width: u32) -> u128 {
    if width >= 128 {
        u128::MAX
    } else {
        (1u128 << width) - 1
    }
}

/// One field of a bitfield: `shift` counts from the least significant bit
/// of the backing value, whatever the declared bit order.
#[derive(Clone, Debug, PartialEq)]
pub struct BitSlot {
    pub name: String,
    /// `None` for `Bool`.
    pub ty: Option<Width>,
    pub width: u32,
    pub shift: u32,
}

/// `@json(rename = "key", default = literal)` on one record field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JsonAttrs {
    pub rename: Option<String>,
    pub default: Option<JsonDefault>,
}

/// A closed, side-effect-free default: a scalar literal or `[]`.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonDefault {
    Value(Literal),
    EmptyArray,
}

/// Case conventions supported by `@serde(rename_all = "...")` (ADR 0112).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SerdeCase {
    Snake,
    Camel,
    Pascal,
    Kebab,
    ScreamingSnake,
}

impl SerdeCase {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "snake_case" => Some(Self::Snake),
            "camelCase" => Some(Self::Camel),
            "PascalCase" => Some(Self::Pascal),
            "kebab-case" => Some(Self::Kebab),
            "SCREAMING_SNAKE_CASE" => Some(Self::ScreamingSnake),
            _ => None,
        }
    }

    pub fn apply(self, ident: &str) -> String {
        let words = split_ident_words(ident);
        if words.is_empty() {
            return ident.to_owned();
        }
        match self {
            Self::Snake => words.join("_"),
            Self::Kebab => words.join("-"),
            Self::ScreamingSnake => words
                .iter()
                .map(|w| w.to_uppercase())
                .collect::<Vec<_>>()
                .join("_"),
            Self::Pascal => words.iter().map(|w| capitalize(w)).collect(),
            Self::Camel => {
                let mut out = String::new();
                for (i, w) in words.iter().enumerate() {
                    if i == 0 {
                        out.push_str(w);
                    } else {
                        out.push_str(&capitalize(w));
                    }
                }
                out
            }
        }
    }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::new();
    for c in first.to_uppercase() {
        out.push(c);
    }
    out.push_str(chars.as_str());
    out
}

fn split_ident_words(ident: &str) -> Vec<String> {
    let mut words = Vec::new();
    for segment in ident.split(['_', '-']).filter(|s| !s.is_empty()) {
        let chars: Vec<char> = segment.chars().collect();
        let mut current = String::new();
        for i in 0..chars.len() {
            let c = chars[i];
            if i > 0 && c.is_uppercase() {
                let prev = chars[i - 1];
                let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
                if (!prev.is_uppercase() || next_lower) && !current.is_empty() {
                    words.push(current.to_lowercase());
                    current.clear();
                }
            }
            current.push(c);
        }
        if !current.is_empty() {
            words.push(current.to_lowercase());
        }
    }
    words
}

/// Type-level `@serde(...)` options on a `struct` or `enum` (ADR 0112).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SerdeTypeAttrs {
    pub span: Span,
    pub rename_all: Option<(String, Span)>,
    pub deny_unknown_fields: Option<Span>,
    pub allow_unknown_fields: Option<Span>,
    pub tag: Option<(String, Span)>,
    pub content: Option<(String, Span)>,
    pub untagged: Option<Span>,
    pub unit: Option<(String, Span)>,
}

/// Linker resolution state for `@serde(default = "...")` (ADR 0112).
#[derive(Clone, Debug)]
pub enum SerdeQuotedResolution {
    /// Single-file program where module linking did not run.
    Unlinked,
    /// Linked and resolved to an accessible function in this module's scope.
    Resolved(String),
    /// Linked and matched a private item in an imported module (`SHK-N004` if used as a function).
    Private(String),
    /// Linked and did not match any visible function in this module's scope.
    Unresolved,
}

/// A default source specified in `@serde(default)` or `@serde(default = ...)` (ADR 0112).
#[derive(Clone, Debug)]
pub enum SerdeDefault {
    /// `@serde(default)`: use the field type's `Default` trait.
    Trait(Span),
    /// `@serde(default = literal)` (Int, F64, Bool, Char, String).
    Literal(Literal, Span),
    /// `@serde(default = [])`: empty array.
    EmptyArray(Span),
    /// `@serde(default = None)`: `Option::None`.
    NoneValue(Span),
    /// `@serde(default = Some(lit_or_empty))`: `Option::Some(...)`.
    SomeValue(Box<SerdeDefault>, Span),
    /// `@serde(default = fn_name)` or `@serde(default = mod.fn_name)`: unquoted function path.
    Fn(Name),
    /// `@serde(default = "text")`: literal for String/Option[String] (unless matching a 0-arg fn),
    /// or function name for non-String types.
    Quoted {
        raw: String,
        resolution: SerdeQuotedResolution,
        span: Span,
    },
}

impl SerdeDefault {
    pub fn span(&self) -> Span {
        match self {
            Self::Trait(s)
            | Self::Literal(_, s)
            | Self::EmptyArray(s)
            | Self::NoneValue(s)
            | Self::SomeValue(_, s)
            | Self::Quoted { span: s, .. } => *s,
            Self::Fn(n) => n.span,
        }
    }
}

/// Reference to a function or module prefix in `@serde(with / serialize / deserialize)` (ADR 0112).
#[derive(Clone, Debug)]
pub struct SerdeRef {
    pub name: Name,
    pub quoted: bool,
}

/// Field-level `@serde(...)` options on a `struct` field (ADR 0112).
#[derive(Clone, Debug, Default)]
pub struct SerdeFieldAttrs {
    pub span: Span,
    pub rename: Option<(String, Span)>,
    pub default: Option<SerdeDefault>,
    pub skip: Option<Span>,
    pub skip_if_none: Option<Span>,
    pub flatten: Option<Span>,
    pub unit: Option<(String, Span)>,
    pub with: Option<SerdeRef>,
    pub serialize: Option<SerdeRef>,
    pub deserialize: Option<SerdeRef>,
}

/// Variant-level `@serde(...)` options on an `enum` variant (ADR 0112).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SerdeVariantAttrs {
    pub span: Span,
    pub rename: Option<(String, Span)>,
}

#[derive(Debug)]
pub struct Enum {
    pub affine: bool,
    pub generics: Vec<TypeParam>,
    pub name: Name,
    pub variants: Vec<(Name, Vec<Type>)>,
    /// Type-level `@serde(...)` attributes (ADR 0112).
    pub serde: Option<SerdeTypeAttrs>,
    /// Variant-level `@serde(...)` attributes keyed by the variant's declared name (ADR 0112).
    pub serde_variants: std::collections::BTreeMap<String, SerdeVariantAttrs>,
}

/// The test-runner role of a test item (ADR 0087).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TestRole {
    #[default]
    Test,
    Bench,
    BeforeEach,
    AfterEach,
}

/// A closed literal argument of a parameterized test case. Cases are never
/// evaluated expressions, so their values follow from the syntax alone.
#[derive(Clone, Debug, PartialEq)]
pub enum CaseValue {
    Lit(Literal),
    Tuple(Vec<CaseValue>),
    Array(Vec<CaseValue>),
}

impl std::fmt::Display for CaseValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |f: &mut std::fmt::Formatter<'_>, items: &[CaseValue]| {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{item}")?;
            }
            Ok(())
        };
        match self {
            Self::Lit(Literal::String(s)) => write!(f, "{s:?}"),
            Self::Lit(Literal::Char(c)) => write!(f, "{c:?}"),
            Self::Lit(Literal::Int(n)) => write!(f, "{n}"),
            Self::Lit(Literal::Float(x)) => write!(f, "{x:?}"),
            Self::Lit(Literal::Bool(b)) => write!(f, "{b}"),
            Self::Lit(other) => write!(f, "{other:?}"),
            Self::Tuple(items) => {
                f.write_str("(")?;
                list(f, items)?;
                f.write_str(")")
            }
            Self::Array(items) => {
                f.write_str("[")?;
                list(f, items)?;
                f.write_str("]")
            }
        }
    }
}

/// `@test(...)`, `@before_each` and `@after_each` options and the enclosing
/// `@describe` groups. A plain top-level `@test` has no attributes.
#[derive(Clone, Debug, Default)]
pub struct TestAttrs {
    pub role: TestRole,
    /// Enclosing `@describe` names, outermost first.
    pub groups: Vec<String>,
    /// `@test(cases = [...])`: one value per case with its source span.
    pub cases: Option<Vec<(Span, CaseValue)>>,
    /// `@test(timeout_ms = N)`: overrides `shiki test --timeout-ms`.
    pub timeout_ms: Option<u32>,
    /// `@test(snapshot)`: the String result is compared with a stored snapshot.
    pub snapshot: bool,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: Name,
    /// Every test-runner item: `@test`, `@before_each` and `@after_each`.
    /// `testing` tells them apart; `None` is a plain top-level `@test`.
    pub test: bool,
    pub testing: Option<Box<TestAttrs>>,
    /// A specification-only function: verified and erased (ADR 0074).
    pub ghost: bool,
    /// A `lemma fn`: a ghost fn with a Unit result whose postconditions are
    /// proven facts, called as a statement and erased at run time (ADR 0089).
    /// Every lemma is also `ghost`.
    pub lemma: bool,
    pub asynchronous: bool,
    /// A host-authorized C declaration has no Shiki implementation.
    pub extern_c: bool,
    pub generator: bool,
    /// `@no_alloc`: the checker proves that no execution path of the body
    /// allocates heap storage, transitively through its callees (ADR 0106).
    pub no_alloc: bool,
    pub generics: Vec<TypeParam>,
    pub bounds: Vec<(Name, Name)>,
    /// Associated-type equalities of the bounds (ADR 0149).
    pub equations: Vec<Equation>,
    pub params: Vec<(Name, Type)>,
    /// The positions of the parameters written `local` (ADR 0252),
    /// ascending: the body borrows them and must not let them escape.
    pub local_params: Vec<usize>,
    pub result: Option<Type>,
    pub effects: EffectRow,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub decreases: Option<Expr>,
    pub body: Expr,
}

impl Function {
    /// The test-runner role, or `None` for an ordinary function.
    pub fn test_role(&self) -> Option<TestRole> {
        self.test
            .then(|| self.testing.as_ref().map_or(TestRole::Test, |t| t.role))
    }

    /// Whether parameter `index` is written `local` (ADR 0252).
    pub fn is_local_param(&self, index: usize) -> bool {
        self.local_params.binary_search(&index).is_ok()
    }
}

impl Prototype {
    /// Whether parameter `index` is written `local` (ADR 0252).
    pub fn is_local_param(&self, index: usize) -> bool {
        self.local_params.binary_search(&index).is_ok()
    }
}

/// All three forms use the same checked loop body and cleanup path.
/// Only an unconditional `loop` can produce a value via `break expr`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum LoopForm {
    #[default]
    Ordinary,
    WhileLet,
    Loop,
}

#[derive(Debug, Default, Clone)]
pub struct LoopSpec {
    pub form: LoopForm,
    /// `'name: while ...`: the target of `break 'name` and `continue 'name`.
    pub label: Option<Name>,
    pub invariants: Vec<Expr>,
    pub decreases: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub span: Span,
    pub kind: ExprKind,
}

impl Expr {
    /// Visit every expression, including contract expressions nested in
    /// loops, until the predicate holds. The verifier selects annotated
    /// bodies and discovers calls with it; the checker finds ghost calls.
    pub fn any(&self, predicate: &mut impl FnMut(&Expr) -> bool) -> bool {
        let e = self;
        use ExprKind::*;
        if predicate(e) {
            return true;
        }
        let mut visit = |child: &Expr| child.any(predicate);
        match &e.kind {
            Block(stmts, tail) => {
                stmts.iter().any(|s| match s {
                    Statement::Assert(value)
                    | Statement::Bind(_, _, value)
                    | Statement::Let { value, .. }
                    | Statement::Discard(value) => visit(value),
                    Statement::Assign(_, path, _, v) => {
                        path.iter().any(|step| match step {
                            Place::Index(i) => visit(i),
                            Place::Field(_) => false,
                        }) || visit(v)
                    }
                }) || tail.as_deref().is_some_and(visit)
            }
            While(c, s, b) | For(_, c, s, b) => {
                s.invariants.iter().any(&mut visit)
                    || s.decreases.as_ref().is_some_and(&mut visit)
                    || visit(c)
                    || visit(b)
            }
            If(c, y, n) => visit(c) || visit(y) || n.as_deref().is_some_and(visit),
            Match(v, arms) => {
                visit(v)
                    || arms
                        .iter()
                        .any(|a| visit(&a.body) || a.guard.as_ref().is_some_and(&mut visit))
            }
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                fields.iter().any(|(_, v)| visit(v))
            }
            Update(_, fields, base) => fields.iter().any(|(_, v)| visit(v)) || visit(base),
            Call(_, a) | Array(a) => a.iter().any(visit),
            Method(v, _, a) | Apply(v, a) => visit(v) || a.iter().any(visit),
            Index(x, y) | Binary(_, x, y) => visit(x) || visit(y),
            Closure(c) => visit(&c.body),
            Quantifier(_, _, _, body) => visit(body),
            Construct(_, x, _)
            | Unary(_, x)
            | Field(x, _)
            | Try(x)
            | Return(Some(x))
            | Break(_, Some(x)) => visit(x),
            Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => false,
        }
    }
}

/// Named calls and constructors erase their type arguments after checking.
#[derive(Debug, Clone)]
pub struct Callee {
    pub name: Name,
    pub type_args: Vec<Type>,
}

impl From<Name> for Callee {
    fn from(name: Name) -> Self {
        Self {
            name,
            type_args: vec![],
        }
    }
}

impl std::ops::Deref for Callee {
    type Target = Name;
    fn deref(&self) -> &Name {
        &self.name
    }
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    /// `break`, `break value`, `break 'label` or `break 'label value`.
    Break(Option<Name>, Option<Box<Expr>>),
    Continue(Option<Name>),
    Construct(Numeric, Box<Expr>, bool),
    Lit(Literal),
    Var(Name),
    Call(Callee, Vec<Expr>),
    Apply(Box<Expr>, Vec<Expr>),
    Closure(std::sync::Arc<Closure>),
    Array(Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Method(Box<Expr>, Name, Vec<Expr>),
    Struct(Callee, Vec<(Name, Expr)>),
    /// Emitted only in the success branch of a checked constructor.
    Validated(Callee, Vec<(Name, Expr)>),
    /// `S { f: v, .. }` or `S { .. }`: omitted fields take their declared
    /// default values (ADR 0111).
    DefaultStruct(Callee, Vec<(Name, Expr)>),
    /// `S { f: v, ..base }`: a copy of `base` with the listed fields replaced.
    /// The fields are evaluated in source order, then the base.
    Update(Callee, Vec<(Name, Expr)>, Box<Expr>),
    Field(Box<Expr>, Name),
    /// Also used for await and for statement-only `yield` and `defer`.
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Block(Vec<Statement>, Option<Box<Expr>>),
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    While(Box<Expr>, Box<LoopSpec>, Box<Expr>),
    For(Pattern, Box<Expr>, Box<LoopSpec>, Box<Expr>),
    Match(Box<Expr>, Vec<Arm>),
    Try(Box<Expr>),
    Return(Option<Box<Expr>>),
    /// `forall x: T :: body` (true) or `exists x: T :: body` (false), allowed
    /// only in contracts, invariants and assertions. Ghost: verification
    /// reads it, execution treats it as true (ADR 0073).
    Quantifier(bool, Name, Type, Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum Statement {
    Bind(Pattern, Option<Type>, Expr),
    Let {
        mutable: bool,
        /// `let local x = v` (ADR 0252): the binding is a non-escaping
        /// borrow, checked like a `local` parameter.
        local: bool,
        name: Name,
        annotation: Option<Type>,
        value: Expr,
    },
    /// `x = v`, `xs[i] += v` or `p.items[i].x = v`: the target is a mutable
    /// local with zero or more projections, applied left to right.
    Assign(Name, Vec<Place>, String, Expr),
    Assert(Expr),
    Discard(Expr),
}

/// One projection of an assignment target. Writing through it replaces the
/// projected part of a copy-on-write value, never storage shared by an alias.
#[derive(Debug, Clone)]
pub enum Place {
    Field(Name),
    Index(Expr),
}

impl Place {
    /// `x = v` (no index) or `xs[i] = v`: the targets that predate field
    /// assignment, which keep their specialized lowering in every backend.
    pub fn element(path: &[Place]) -> Option<Option<&Expr>> {
        match path {
            [] => Some(None),
            [Place::Index(i)] => Some(Some(i)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Arm {
    /// The implicit failure path of if let / while let can be unreachable.
    pub implicit: bool,
    /// The `else` block of `let pattern = value else { ... }`, which must
    /// diverge (ADR 0099). The statements after the `let` form the other arm.
    pub let_else: bool,
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug, Clone)]
pub struct Pattern {
    pub span: Span,
    pub kind: PatKind,
}

#[derive(Debug, Clone)]
pub enum PatKind {
    Wild,
    Bind(Name),
    Lit(Literal),
    Variant(Name, Vec<Pattern>),
    /// `p | q`: every alternative binds the same names at the same types.
    Or(Vec<Pattern>),
    /// `P { x, y: 0, .. }`: field patterns in source order (shorthand `x`
    /// is `x: x`) and whether `..` ignores the unlisted fields (ADR 0118).
    Struct(Name, Vec<(Name, Pattern)>, bool),
    /// `lo..=hi` (inclusive) or `lo..<hi` on Int, fixed-width integers or
    /// Char. Each bound is a literal pattern once constants are replaced.
    Range(Box<Pattern>, Box<Pattern>, bool),
    /// `[a, b]`, `[first, ..rest]` or `[.., last]`: the elements before the
    /// rest, the rest itself (`_` for `..`, a binding of the middle
    /// `Array` for `..rest`) and the elements after it.
    Slice(Vec<Pattern>, Option<Box<Pattern>>, Vec<Pattern>),
    /// `"Bearer " .. token`: matches a string starting with the literal prefix
    /// and matches the remaining suffix against the inner pattern (#448).
    StrPrefix(Text, Box<Pattern>),
    /// `name @ pattern`: binds the whole value when the pattern matches.
    At(Name, Box<Pattern>),
}

impl PatKind {
    /// The bounds of a range pattern, once both are literals.
    pub fn range(&self) -> Option<(&Literal, &Literal, bool)> {
        match self {
            PatKind::Range(lo, hi, inclusive) => match (&lo.kind, &hi.kind) {
                (PatKind::Lit(a), PatKind::Lit(b)) => Some((a, b, *inclusive)),
                _ => None,
            },
            _ => None,
        }
    }
}

impl Pattern {
    /// The names this pattern binds, in source order of the first
    /// alternative of each or-pattern.
    pub fn bindings(&self) -> Vec<&Name> {
        fn walk<'a>(p: &'a Pattern, out: &mut Vec<&'a Name>) {
            match &p.kind {
                PatKind::Bind(n) if n.text != "_" => out.push(n),
                PatKind::Variant(_, args) => args.iter().for_each(|a| walk(a, out)),
                PatKind::Or(alts) => {
                    if let Some(first) = alts.first() {
                        walk(first, out);
                    }
                }
                PatKind::Struct(_, fields, _) => fields.iter().for_each(|(_, a)| walk(a, out)),
                PatKind::Slice(..) => p.children().into_iter().for_each(|a| walk(a, out)),
                PatKind::StrPrefix(_, rest) => walk(rest, out),
                PatKind::At(n, inner) => {
                    out.push(n);
                    walk(inner, out);
                }
                _ => {}
            }
        }
        let mut out = vec![];
        walk(self, &mut out);
        out
    }

    /// The direct sub-patterns that match parts of the value, in source
    /// order: payloads, fields, elements and the rest of a slice, and the
    /// inner pattern of `name @ p`. Alternatives and range bounds are not
    /// parts.
    pub fn children(&self) -> Vec<&Pattern> {
        match &self.kind {
            PatKind::Variant(_, args) => args.iter().collect(),
            PatKind::Struct(_, fields, _) => fields.iter().map(|(_, p)| p).collect(),
            PatKind::Slice(prefix, rest, suffix) => prefix
                .iter()
                .chain(rest.as_deref())
                .chain(suffix.iter())
                .collect(),
            PatKind::StrPrefix(_, rest) => vec![rest],
            PatKind::At(_, inner) => vec![inner],
            _ => vec![],
        }
    }

    /// Mutable access to the same sub-patterns as [`Pattern::children`],
    /// plus the alternatives of an or-pattern and the bounds of a range.
    pub fn children_mut(&mut self) -> Vec<&mut Pattern> {
        match &mut self.kind {
            PatKind::Variant(_, args) | PatKind::Or(args) => args.iter_mut().collect(),
            PatKind::Struct(_, fields, _) => fields.iter_mut().map(|(_, p)| p).collect(),
            PatKind::Slice(prefix, rest, suffix) => prefix
                .iter_mut()
                .chain(rest.as_deref_mut())
                .chain(suffix.iter_mut())
                .collect(),
            PatKind::StrPrefix(_, rest) => vec![rest],
            PatKind::At(_, inner) => vec![inner],
            PatKind::Range(lo, hi, _) => vec![lo, hi],
            PatKind::Wild | PatKind::Bind(_) | PatKind::Lit(_) => vec![],
        }
    }
}

/// Gives every `impl` of a struct with bounded parameters those bounds,
/// renamed to the impl's parameters (ADR 0119). `hoisted` names the
/// associated functions of each struct, which carry the impl's parameters.
pub fn expand_struct_bounds(
    structs: &[Struct],
    functions: &mut [Function],
    impls: &mut [Impl],
    hoisted: &std::collections::HashSet<String>,
) {
    let rename = |s: &Struct, generics: &[TypeParam], bounds: &mut Vec<(Name, Name)>| {
        for (param, bound) in &s.bounds {
            let Some(i) = s.generics.iter().position(|g| g.name.text == param.text) else {
                continue;
            };
            let Some(own) = generics.get(i) else {
                continue;
            };
            if !bounds
                .iter()
                .any(|(p, b)| p.text == own.name.text && b.text == bound.text)
            {
                bounds.push((own.name.clone(), bound.clone()));
            }
        }
    };
    for s in structs.iter().filter(|s| !s.bounds.is_empty()) {
        for i in impls.iter_mut().filter(|i| i.target.text == s.name.text) {
            let generics = i.generics.clone();
            rename(s, &generics, &mut i.bounds);
            for m in &mut i.methods {
                rename(s, &generics, &mut m.bounds);
            }
        }
        let prefix = format!("{}@", s.name.text);
        for f in functions
            .iter_mut()
            .filter(|f| f.name.text.starts_with(&prefix) && hoisted.contains(&f.name.text))
        {
            let generics = f.generics.clone();
            rename(s, &generics, &mut f.bounds);
        }
    }
}

/// Adds the supertraits of every bound (ADR 0119): `T: B` with
/// `trait B: A` also bounds `T: A`, so `A`'s methods and obligations are
/// available wherever `B` is. Repeated calls add nothing.
pub fn expand_supertraits(traits: &mut [Trait], functions: &mut [Function], impls: &mut [Impl]) {
    let direct: std::collections::HashMap<String, Vec<Name>> = traits
        .iter()
        .filter(|t| !t.supertraits.is_empty())
        .map(|t| (t.name.text.clone(), t.supertraits.clone()))
        .collect();
    if direct.is_empty() {
        return;
    }
    let expand = |bounds: &mut Vec<(Name, Name)>| {
        let mut i = 0;
        while i < bounds.len() {
            let (param, bound) = bounds[i].clone();
            for parent in direct.get(&bound.text).into_iter().flatten() {
                if !bounds
                    .iter()
                    .any(|(p, b)| p.text == param.text && b.text == parent.text)
                {
                    bounds.push((param.clone(), parent.clone()));
                }
            }
            i += 1;
        }
    };
    for f in functions.iter_mut() {
        expand(&mut f.bounds);
    }
    for i in impls.iter_mut() {
        expand(&mut i.bounds);
        for m in &mut i.methods {
            expand(&mut m.bounds);
        }
    }
    for t in traits.iter_mut() {
        for d in &mut t.defaults {
            expand(&mut d.bounds);
        }
    }
}
pub use unicode_ident::{is_xid_continue, is_xid_start};
