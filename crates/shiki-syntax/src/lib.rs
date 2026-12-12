//! Byte spans always refer to the original UTF-8 input, including BOM and CRLF.
mod lexer;
mod parser;

pub use lexer::{Kind, Token, lex};
pub use parser::parse;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug)]
pub struct Diagnostic {
    pub code: &'static str,
    pub span: Span,
    pub message: String,
}
impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            span,
            message: message.into(),
        }
    }
}
pub type Fallible<T> = Result<T, Diagnostic>;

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
        fn append(node: &Cst, source: &str, out: &mut String) {
            for child in &node.children {
                match child {
                    Element::Node(n) => append(n, source, out),
                    Element::Token(t) => out.push_str(t.text(source)),
                }
            }
        }
        let mut out = String::new();
        append(self, source, &mut out);
        out
    }
}

#[derive(Debug)]
pub struct Program {
    pub cst: Cst,
    pub module: Option<String>,
    pub functions: Vec<Function>,
    pub structs: Vec<Struct>,
    pub enums: Vec<Enum>,
}

#[derive(Debug, Clone)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Debug)]
pub enum Type {
    Named(Name, Vec<Type>),
    Function(Vec<Type>, Box<Type>),
}

#[derive(Debug)]
pub struct Closure {
    pub params: Vec<(Name, Type)>,
    pub result: Option<Type>,
    pub body: Expr,
}

#[derive(Debug)]
pub struct Struct {
    pub name: Name,
    pub fields: Vec<(Name, Type)>,
}

#[derive(Debug)]
pub struct Enum {
    pub name: Name,
    pub variants: Vec<(Name, Vec<Type>)>,
}

#[derive(Debug)]
pub struct Function {
    pub name: Name,
    pub test: bool,
    pub generics: Vec<Name>,
    pub params: Vec<(Name, Type)>,
    pub result: Option<Type>,
    pub console: bool,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub body: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Char(char),
}

#[derive(Debug)]
pub struct Expr {
    pub span: Span,
    pub kind: ExprKind,
}

#[derive(Debug)]
pub enum ExprKind {
    Lit(Literal),
    Var(Name),
    Call(Name, Vec<Expr>),
    Apply(Box<Expr>, Vec<Expr>),
    Closure(std::rc::Rc<Closure>),
    Array(Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Method(Box<Expr>, Name, Vec<Expr>),
    Struct(Name, Vec<(Name, Expr)>),
    Field(Box<Expr>, Name),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Block(Vec<Statement>, Option<Box<Expr>>),
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    While(Box<Expr>, Box<Expr>),
    Match(Box<Expr>, Vec<Arm>),
    Try(Box<Expr>),
    Return(Option<Box<Expr>>),
}

#[derive(Debug)]
pub enum Statement {
    Let {
        mutable: bool,
        name: Name,
        annotation: Option<Type>,
        value: Expr,
    },
    Assign(Name, Option<Box<Expr>>, String, Expr),
    Assert(Expr),
    Discard(Expr),
}

#[derive(Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug)]
pub struct Pattern {
    pub span: Span,
    pub kind: PatKind,
}

#[derive(Debug)]
pub enum PatKind {
    Wild,
    Bind(Name),
    Lit(Literal),
    Variant(Name, Vec<Pattern>),
}
