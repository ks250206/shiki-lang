use super::*;
use unicode_normalization::UnicodeNormalization;

pub const EDITION: &str = "2026";
pub const RESERVED: &[&str] = &[
    "as",
    "assert",
    "assume",
    "async",
    "await",
    "axiom",
    "break",
    "const",
    "continue",
    "decreases",
    "effects",
    "else",
    "ensures",
    "enum",
    "false",
    "fn",
    "for",
    "ghost",
    "if",
    "impl",
    "import",
    "in",
    "invariant",
    "lemma",
    "let",
    "loop",
    "match",
    "modifies",
    "module",
    "mut",
    "newtype",
    "null",
    "pub",
    "requires",
    "return",
    "struct",
    "theorem",
    "trait",
    "true",
    "type",
    "where",
    "while",
];
pub const EFFECTS: &[&str] = &[
    "Async",
    "Clock",
    "Console",
    "Database",
    "FileSystem",
    "LLM",
    "Network",
    "Process",
    "Unsafe",
];

// Keep the public precedence table and the Pratt parser in sync.
macro_rules! operators {
    ($($power:literal => $($op:literal)|+),+ $(,)?) => {
        pub const OPERATORS: &[(&str,u8)] = &[$($(($op,$power),)+)+];
        fn binding_power(op:&str)->Option<u8>{
            match op { $($($op)|+ => Some($power),)+ _=>None }
        }
    }
}
operators! {
    15 => "." | "?" | "[" | "(",
    13 => "*" | "/" | "%",
    12 => "+" | "-",
    11 => "<<" | ">>",
    10 => "&",
    9 => "^",
    8 => "|",
    7 => "<" | "<=" | ">" | ">=",
    6 => "==" | "!=",
    5 => "&&",
    4 => "||",
    3 => "..<" | "..=",
    2 => "|>",
}

pub fn parse(source: &str) -> Fallible<Program> {
    parse_file(source, 0)
}

fn parser(source: &str, file: usize) -> Fallible<Parser<'_>> {
    let mut tokens = lex(source).map_err(|mut d| {
        d.span.file = file;
        d
    })?;
    for token in &mut tokens {
        token.span.file = file;
    }
    let mut p = Parser {
        source,
        tokens,
        aliases: Default::default(),
        self_type: None,
        pos: 0,
        elements: vec![],
        delimiters: vec![],
        depth: 0,
    };
    p.trivia();
    Ok(p)
}

pub fn parse_expression(source: &str) -> Fallible<Expr> {
    let mut p = parser(source, 0)?;
    let expr = p.expr(0, true)?;
    p.nl();
    if !p.at("") {
        return p.error("expected a single replacement expression");
    }
    Ok(expr)
}

pub fn parse_file(source: &str, file: usize) -> Fallible<Program> {
    let mut p = parser(source, file)?;
    p.separators();
    let module = if p.eat("module") {
        let mut path = p.name()?.text;
        while p.eat(".") {
            path.push('.');
            path.push_str(&p.name()?.text);
        }
        if !p.separators() && !p.at("") {
            return p.error("expected separator");
        }
        Some(path)
    } else {
        None
    };
    let mut imports = vec![];
    let mut traits = vec![];
    let mut impls = vec![];
    while p.at("import") {
        let mark = p.mark();
        p.bump();
        let mut alias = p.name()?;
        let mut path = alias.text.clone();
        while p.eat(".") {
            alias = p.name()?;
            path.push('.');
            path.push_str(&alias.text);
        }
        if p.eat("as") {
            alias = p.name()?;
        }
        if !p.aliases.insert(alias.text.clone()) {
            return Err(Diagnostic::new(
                "SHK-N002",
                alias.span,
                "duplicate import alias",
            ));
        }
        imports.push(Import { path, alias });
        if !p.separators() && !p.at("") {
            return p.error("expected separator after import");
        }
        p.finish(mark, "Import")?;
    }
    let mut functions = vec![];
    let mut proofs = vec![];
    let mut structs = vec![];
    let mut enums = vec![];
    while !p.at("") {
        let mark = p.mark();
        let test = p.eat("@");
        if test {
            p.expect("test")?;
            p.nl();
        }
        let public = p.eat("pub");
        let asynchronous = p.eat("async");
        if asynchronous || p.at("fn") {
            p.expect("fn")?;
            let mut f = p.function(test, public)?;
            f.asynchronous = asynchronous;
            if asynchronous && !f.effects.contains("Async") {
                return Err(Diagnostic::new(
                    "SHK-E001",
                    f.name.span,
                    "async fn requires the Async effect",
                ));
            }
            functions.push(f);
            p.finish(mark, "Function")?;
        } else if !test && !public && (p.at("theorem") || p.at("axiom")) {
            proofs.push(p.theorem()?);
            p.finish(mark, "Theorem")?;
        } else if !test && p.eat("newtype") {
            let mut name = p.name()?;
            name.public = public;
            if !name.text.starts_with(char::is_uppercase) {
                return p.error("expected uppercase newtype name");
            }
            p.expect("=")?;
            let base = p.name()?;
            if !matches!(
                base.text.as_str(),
                "Int" | "I64" | "Bool" | "F64" | "Unit" | "Char" | "String"
            ) {
                return p.error("expected a scalar or Unit base type");
            }
            let predicate = if p.eat("where") {
                Some(p.expr(0, false)?)
            } else {
                None
            };
            let (record, constructor, getter) = newtype(name, base, predicate);
            structs.push(record);
            functions.push(constructor);
            impls.push(getter);
            p.finish(mark, "Newtype")?;
        } else if !test && (p.at("struct") || p.at("affine")) {
            let affine = p.eat("affine");
            p.expect("struct")?;
            let mut name = p.name()?;
            name.public = public;
            let generics = p.type_parameters()?;
            p.open_block()?;
            let mut fields = vec![];
            while !p.at("}") && !p.at("invariant") {
                let public = p.eat("pub");
                let (mut field, ty) = p.parameter()?;
                field.public = public;
                fields.push((field, ty));
                if !p.separators() && !p.at("}") {
                    return p.error("expected field separator");
                }
            }
            if p.eat("invariant") {
                if affine {
                    return p.error("affine records cannot declare an invariant");
                }
                if !name.text.starts_with(char::is_uppercase)
                    || !generics.is_empty()
                    || fields.is_empty()
                {
                    return p
                        .error("an invariant needs a non-generic, uppercase record with fields");
                }
                let predicate = p.expr(0, false)?;
                p.separators();
                functions.push(checked_record(&name, &fields, predicate));
            }
            p.expect("}")?;
            structs.push(Struct {
                affine,
                name,
                generics,
                fields,
            });
            p.finish(mark, "Struct")?;
        } else if !test && p.eat("enum") {
            let mut name = p.name()?;
            name.public = public;
            let generics = p.type_parameters()?;
            p.open_block()?;
            let variants = p.members(|p| {
                let mut name = p.name()?;
                name.public = public;
                let fields = if p.eat("(") {
                    p.list(")", |p| p.ty())?
                } else {
                    vec![]
                };
                Ok((name, fields))
            })?;
            enums.push(Enum {
                name,
                generics,
                variants,
            });
            p.finish(mark, "Enum")?;
        } else if !test && p.eat("trait") {
            let mut name = p.name()?;
            name.public = public;
            p.open_block()?;
            let methods = p.members(|p| {
                p.expect("fn")?;
                let name = p.name()?;
                p.prototype(name)
            })?;
            traits.push(Trait { name, methods });
            p.finish(mark, "Trait")?;
        } else if !test && !public && p.eat("impl") {
            let first = p.path()?;
            let (interface, target) = if p.eat("for") {
                (Some(first), p.path()?)
            } else {
                (None, first)
            };
            p.self_type = Some(target.text.clone());
            p.open_block()?;
            let mut methods = vec![];
            while !p.eat("}") {
                let mark = p.mark();
                let public = p.eat("pub");
                p.expect("fn")?;
                methods.push(p.function(false, public)?);
                p.finish(mark, "Method")?;
                p.separators();
            }
            p.self_type = None;
            impls.push(Impl {
                target,
                interface,
                methods,
            });
            p.finish(mark, "Impl")?;
        } else {
            return p.error("expected a function, struct, enum, trait or impl declaration");
        }
        p.separators();
    }
    Ok(Program {
        cst: Cst::new("Program", p.elements),
        module,
        imports,
        traits,
        impls,
        functions,
        proofs,
        structs,
        enums,
    })
}

struct Parser<'a> {
    source: &'a str,
    aliases: std::collections::HashSet<String>,
    self_type: Option<String>,
    tokens: Vec<Token>,
    pos: usize,
    elements: Vec<Element>,
    delimiters: Vec<&'a str>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn token(&self) -> Token {
        self.tokens[self.pos]
    }
    fn text(&self) -> &'a str {
        self.token().text(self.source)
    }
    fn at(&self, s: &str) -> bool {
        self.text() == s
    }
    fn next_text(&self) -> &'a str {
        self.tokens[self.pos + 1..]
            .iter()
            .find(|t| t.kind != Kind::Trivia)
            .map_or("", |t| t.text(self.source))
    }
    fn error<T>(&self, msg: impl Into<String>) -> Fallible<T> {
        Err(Diagnostic::new("SHK-P001", self.token().span, msg))
    }
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Fallible<T>) -> Fallible<T> {
        if self.depth >= 96 {
            return self.error("syntax nesting limit exceeded");
        }
        self.depth += 1;
        let value = stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || f(self));
        self.depth -= 1;
        value
    }
    // Wrap all tokens and already finished nodes since the checkpoint.
    fn mark(&self) -> usize {
        self.elements.len()
    }
    fn finish(&mut self, mark: usize, kind: &'static str) -> Fallible<()> {
        // Left-associated expressions grow the tree without making recursive parser calls.
        let node = Cst::new(kind, self.elements.split_off(mark));
        if node.height > 256 {
            return self.error("syntax tree depth limit exceeded");
        }
        self.elements.push(Element::Node(node));
        Ok(())
    }
    fn span(&self, start: usize) -> Span {
        let end = self.tokens[..self.pos]
            .iter()
            .rev()
            .find(|t| t.kind != Kind::Trivia)
            .map_or(start, |t| t.span.end);
        Span {
            file: self.token().span.file,
            start,
            end,
        }
    }
    fn take(&mut self) {
        self.elements.push(Element::Token(self.token()));
        self.pos += 1;
    }
    fn trivia(&mut self) {
        while self.token().kind == Kind::Trivia
            || (self.token().kind == Kind::Newline
                && matches!(self.delimiters.last(), Some(&"(" | &"[")))
        {
            self.take();
        }
    }
    fn bump(&mut self) -> Token {
        let token = self.token();
        match self.text() {
            "(" | "[" | "{" => self.delimiters.push(self.text()),
            ")" | "]" | "}" => {
                self.delimiters.pop();
            }
            _ => {}
        }
        self.take();
        self.trivia();
        token
    }
    fn eat(&mut self, s: &str) -> bool {
        if !self.at(s) {
            return false;
        }
        self.bump();
        true
    }
    fn expect(&mut self, s: &str) -> Fallible<()> {
        if self.eat(s) {
            Ok(())
        } else {
            self.error(format!("expected '{s}'"))
        }
    }
    fn nl_before(&mut self, s: &str) {
        if self.tokens[self.pos..]
            .iter()
            .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .is_some_and(|t| t.text(self.source) == s)
        {
            self.nl();
        }
    }
    fn nl(&mut self) {
        while self.token().kind == Kind::Newline {
            self.bump();
        }
    }
    fn separators(&mut self) -> bool {
        let start = self.pos;
        while self.token().kind == Kind::Newline || self.at(";") || self.at(",") {
            self.bump();
        }
        start != self.pos
    }
    fn list<T>(
        &mut self,
        end: &str,
        mut parse: impl FnMut(&mut Self) -> Fallible<T>,
    ) -> Fallible<Vec<T>> {
        let mut items = vec![];
        while !self.eat(end) {
            items.push(parse(self)?);
            if self.eat(end) {
                break;
            }
            self.expect(",")?;
        }
        Ok(items)
    }
    fn open_block(&mut self) -> Fallible<()> {
        self.nl();
        self.expect("{")?;
        self.separators();
        Ok(())
    }
    fn members<T>(&mut self, mut parse: impl FnMut(&mut Self) -> Fallible<T>) -> Fallible<Vec<T>> {
        let mut items = vec![];
        while !self.eat("}") {
            items.push(parse(self)?);
            if !self.separators() && !self.at("}") {
                return self.error("expected separator or '}'");
            }
        }
        Ok(items)
    }
    fn name(&mut self) -> Fallible<Name> {
        if self.token().kind != Kind::Ident || RESERVED.contains(&self.text()) {
            return self.error("expected identifier");
        }
        let text = self.text().nfc().collect();
        Ok(Name {
            public: false,
            text,
            span: self.bump().span,
        })
    }
    fn theorem(&mut self) -> Fallible<Theorem> {
        let axiom = self.at("axiom");
        self.bump();
        let name = self.name()?;
        let binders = if self.eat("(") {
            self.list(")", |p| {
                let binder = p.name()?;
                p.expect(":")?;
                let premise = if p.eat("Nat") {
                    None
                } else {
                    Some(p.equality()?)
                };
                Ok((binder, premise))
            })?
        } else {
            vec![]
        };
        self.expect(":")?;
        let goal = self.equality()?;
        let script = if axiom {
            None
        } else {
            self.nl();
            self.expect("by")?;
            self.open_block()?;
            Some(self.members(|p| {
                let op = p.name()?;
                let target = match op.text.as_str() {
                    "exact" | "apply" | "trans" => Some(p.name()?),
                    "symm" | "rfl" | "simp" => None,
                    _ => return Err(Diagnostic::new("SHK-K001", op.span, "unknown tactic")),
                };
                let args = if target.is_some() && p.eat("(") {
                    p.list(")", Self::name)?
                } else {
                    vec![]
                };
                Ok(Tactic { op, target, args })
            })?)
        };
        Ok(Theorem {
            name,
            binders,
            goal,
            script,
        })
    }
    fn equality(&mut self) -> Fallible<Equality> {
        let left = self.nat_sum()?;
        self.expect("==")?;
        Ok(Equality(left, self.nat_sum()?))
    }
    fn nat_sum(&mut self) -> Fallible<Vec<Atom>> {
        let mut terms = vec![];
        loop {
            if self.token().kind == Kind::Int {
                let Literal::Int(n) = lexer::literal(self.bump(), self.source, false)? else {
                    unreachable!()
                };
                terms.push(Atom::Nat(n as u64))
            } else {
                terms.push(Atom::Var(self.name()?))
            }
            if !self.eat("+") {
                return Ok(terms);
            }
        }
    }
    fn unit_factor(&mut self) -> Fallible<Dimension> {
        let mut dim = if self.eat("(") {
            let unit = self.nested(Self::unit)?;
            self.expect(")")?;
            unit
        } else {
            let name = self.name()?;
            Dimension::named(&name.text)
                .ok_or_else(|| Diagnostic::new("SHK-T010", name.span, "unknown SI unit"))?
        };
        if self.eat("^") {
            let sign = if self.eat("-") { -1 } else { 1 };
            let span = self.token().span;
            let overflow =
                || Diagnostic::new("SHK-T010", span, "expected a signed 16-bit exponent");
            let n = self
                .text()
                .parse::<i32>()
                .ok()
                .and_then(|n| n.checked_mul(sign))
                .and_then(|n| i16::try_from(n).ok())
                .ok_or_else(overflow)?;
            self.bump();
            dim = dim.pow(n).ok_or_else(overflow)?;
        }
        Ok(dim)
    }
    fn unit(&mut self) -> Fallible<Dimension> {
        let mut dim = self.unit_factor()?;
        while matches!(self.text(), "*" | "/") {
            let token = self.bump();
            dim = dim
                .combine(token.text(self.source), self.unit_factor()?)
                .ok_or_else(|| {
                    Diagnostic::new("SHK-T010", token.span, "dimension exponent overflow")
                })?;
        }
        Ok(dim)
    }
    fn numeric_type(&mut self) -> Fallible<Numeric> {
        let owner = self.name()?;
        self.expect("[")?;
        let scalar = self.name()?;
        self.expect(",")?;
        if owner.text == "Quantity" {
            if scalar.text != "F64" {
                return self.error("quantities require F64");
            }
            let dim = self.unit()?;
            self.expect("]")?;
            return Ok(Numeric::Quantity(dim));
        }
        let dtype = match scalar.text.as_str() {
            "F64" => Dtype::F64,
            "F32" => Dtype::F32,
            _ => return self.error("tensor requires F32 or F64"),
        };
        let mut shape = vec![];
        loop {
            let Ok(d) = self.text().parse::<usize>() else {
                return self.error("expected decimal tensor dimension");
            };
            self.bump();
            shape.push(d);
            if !self.eat(",") {
                break;
            }
        }
        self.expect("]")?;
        Numeric::tensor(dtype, shape, owner.span)
    }
    fn type_parameters(&mut self) -> Fallible<Vec<Name>> {
        if !self.eat("[") {
            return Ok(vec![]);
        }
        if self.at("]") {
            return self.error("expected a type parameter");
        }
        self.list("]", Self::name)
    }

    fn tuple(&self, start: usize, len: usize) -> Fallible<Name> {
        if len < 2 {
            return self.error("expected at least two tuple elements");
        }
        Ok(Name {
            text: TUPLE.into(),
            public: false,
            span: self.span(start),
        })
    }

    fn ty(&mut self) -> Fallible<Type> {
        self.nl();
        let mark = self.mark();
        let start = self.token().span.start;
        if self.eat("(") {
            let types = self.nested(|p| p.list(")", Self::ty))?;
            self.finish(mark, "TupleType")?;
            return Ok(Type::Named(self.tuple(start, types.len())?, types));
        }
        if matches!(self.text(), "Quantity" | "Tensor") && self.next_text() == "[" {
            let ty = self.numeric_type()?;
            self.finish(mark, "Type")?;
            return Ok(Type::Numeric(ty));
        }
        if self.eat("fn") {
            self.expect("(")?;
            let ty = self.nested(|p| {
                let params = p.list(")", Self::ty)?;
                p.expect("->")?;
                Ok(Type::Function(params, Box::new(p.ty()?)))
            })?;
            self.finish(mark, "FunctionType")?;
            return Ok(ty);
        }
        let mut name = self.path()?;
        if name.text == "Self"
            && let Some(target) = &self.self_type
        {
            name.text = target.clone();
        }
        let args = if self.eat("[") {
            if self.at("]") {
                return self.error("expected type argument");
            }
            self.nested(|p| p.list("]", Self::ty))?
        } else {
            vec![]
        };
        self.finish(mark, "Type")?;
        Ok(Type::Named(name, args))
    }
    fn parameter(&mut self) -> Fallible<(Name, Type)> {
        let name = self.name()?;
        self.expect(":")?;
        Ok((name, self.ty()?))
    }
    fn prototype(&mut self, name: Name) -> Fallible<Prototype> {
        self.expect("(")?;
        let params = self.list(")", Self::parameter)?;
        self.nl_before("->");
        let result = if self.eat("->") {
            Some(self.ty()?)
        } else {
            None
        };
        self.nl_before("effects");
        let mut effects = Effects::new();
        if self.eat("effects") {
            self.open_block()?;
            for effect in self.members(Self::name)? {
                if !EFFECTS.contains(&effect.text.as_str()) || !effects.insert(effect.text) {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        effect.span,
                        "unsupported or duplicate effect",
                    ));
                }
            }
        }
        Ok(Prototype {
            name,
            params,
            result,
            effects,
        })
    }
    fn function(&mut self, test: bool, public: bool) -> Fallible<Function> {
        let mut name = self.name()?;
        name.public = public;
        let mut bounds = vec![];
        let generics = if self.eat("[") {
            if self.at("]") {
                return self.error("expected type parameter");
            }
            self.list("]", |p| {
                let param = p.name()?;
                if p.eat(":") {
                    bounds.push((param.clone(), p.path()?));
                }
                Ok(param)
            })?
        } else {
            vec![]
        };
        let Prototype {
            name,
            params,
            result,
            effects,
        } = self.prototype(name)?;
        self.nl();
        let mut requires = vec![];
        let mut ensures = vec![];
        let mut decreases = None;
        while self.at("requires") || self.at("ensures") || self.at("decreases") {
            let measure = self.at("decreases");
            let pre = self.at("requires");
            self.bump();
            let clause = self.expr(0, false)?;
            if measure {
                if decreases.replace(clause).is_some() {
                    return self.error("duplicate decreases");
                }
            } else if pre {
                requires.push(clause);
            } else {
                ensures.push(clause);
            }
            if !self.separators() {
                return self.error("expected separator after contract");
            }
        }
        let body = self.block()?;
        Ok(Function {
            name,
            test,
            asynchronous: false,
            generics,
            bounds,
            params,
            result,
            effects,
            requires,
            ensures,
            decreases,
            body,
        })
    }
    fn loop_spec(&mut self) -> Fallible<Box<LoopSpec>> {
        let mut spec = LoopSpec::default();
        self.nl();
        while self.at("invariant") || self.at("decreases") {
            let inv = self.at("invariant");
            self.bump();
            let clause = self.expr(0, false)?;
            if inv {
                spec.invariants.push(clause);
            } else if spec.decreases.replace(clause).is_some() {
                return self.error("duplicate decreases");
            }
            if !self.separators() {
                return self.error("expected separator after loop contract");
            }
        }
        Ok(Box::new(spec))
    }

    fn block(&mut self) -> Fallible<Expr> {
        self.nl();
        let start = self.token().span.start;
        let mark = self.mark();
        self.open_block()?;
        let mut statements = vec![];
        let mut tail = None;
        while !self.at("}") {
            let stmt_mark = self.mark();
            let stmt = if self.eat("let") {
                let mutable = self.eat("mut");
                let pattern = if !mutable && self.at("(") {
                    Some(self.pattern()?)
                } else {
                    None
                };
                let name = if pattern.is_none() {
                    Some(self.name()?)
                } else {
                    None
                };
                let annotation = if self.eat(":") {
                    Some(self.ty()?)
                } else {
                    None
                };
                self.expect("=")?;
                let value = self.expr(0, true)?;
                if let Some(pattern) = pattern {
                    Statement::Bind(pattern, annotation, value)
                } else {
                    Statement::Let {
                        mutable,
                        name: name.unwrap(),
                        annotation,
                        value,
                    }
                }
            } else if self.eat("assert") {
                Statement::Assert(self.expr(0, true)?)
            } else {
                let value = self.expr(0, true)?;
                if matches!(self.text(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
                    let (name, index) = match value.kind {
                        ExprKind::Var(n) => (n, None),
                        ExprKind::Index(base, idx) => {
                            let ExprKind::Var(n) = base.kind else {
                                return self.error("expected array variable");
                            };
                            (n, Some(idx))
                        }
                        _ => return self.error("expected variable or indexed variable"),
                    };
                    let op = self.bump().text(self.source).to_string();
                    Statement::Assign(name, index, op, self.expr(0, true)?)
                } else {
                    let before = self.pos;
                    self.nl();
                    if self.at("}") {
                        tail = Some(Box::new(value));
                        break;
                    }
                    if self.pos != before {
                        statements.push(Statement::Discard(value));
                        self.finish(stmt_mark, "Statement")?;
                        self.separators();
                        continue;
                    }
                    Statement::Discard(value)
                }
            };
            statements.push(stmt);
            self.finish(stmt_mark, "Statement")?;
            if !self.separators() && !self.at("}") {
                return self.error("expected statement separator");
            }
        }
        self.expect("}")?;
        self.finish(mark, "Block")?;
        Ok(Expr {
            span: self.span(start),
            kind: ExprKind::Block(statements, tail),
        })
    }

    fn expr(&mut self, min: u8, allow_struct: bool) -> Fallible<Expr> {
        self.nl();
        self.nested(|p| p.pratt(min, allow_struct))
    }
    fn pratt(&mut self, min: u8, allow_struct: bool) -> Fallible<Expr> {
        use ExprKind::*;
        let start = self.token().span.start;
        let mark = self.mark();
        let kind = match self.text() {
            "?" => {
                self.bump();
                let mut hole = self.name()?;
                hole.text.insert(0, '?');
                hole.span.start = start;
                Var(hole)
            }
            "{" => self.block()?.kind,
            "[" => {
                self.bump();
                Array(self.list("]", |p| p.expr(0, true))?)
            }
            "fn" => {
                self.bump();
                self.expect("(")?;
                let params = self.list(")", Self::parameter)?;
                let result = if self.eat("->") {
                    Some(self.ty()?)
                } else {
                    None
                };
                let body = self.block()?;
                Closure(std::sync::Arc::new(super::Closure {
                    params,
                    result,
                    body,
                }))
            }
            "if" => {
                self.bump();
                let cond = self.expr(0, false)?;
                let yes = self.block()?;
                let next = self.tokens[self.pos..]
                    .iter()
                    .find(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
                    .unwrap();
                let no = if next.text(self.source) == "else" {
                    self.nl();
                    self.bump();
                    self.nl();
                    Some(Box::new(if self.at("if") {
                        self.expr(15, true)?
                    } else {
                        self.block()?
                    }))
                } else {
                    None
                };
                If(Box::new(cond), Box::new(yes), no)
            }
            "break" => {
                self.bump();
                Break
            }
            "continue" => {
                self.bump();
                Continue
            }
            "for" => {
                self.bump();
                let binding = self.pattern()?;
                self.expect("in")?;
                For(
                    binding,
                    Box::new(self.expr(0, false)?),
                    self.loop_spec()?,
                    Box::new(self.block()?),
                )
            }
            "while" => {
                self.bump();
                While(
                    Box::new(self.expr(0, false)?),
                    self.loop_spec()?,
                    Box::new(self.block()?),
                )
            }
            "match" => {
                self.bump();
                let value = self.expr(0, false)?;
                self.open_block()?;
                let arms = self.members(|p| {
                    let pattern = p.pattern()?;
                    let guard = if p.eat("if") {
                        Some(p.expr(0, true)?)
                    } else {
                        None
                    };
                    p.expect("=>")?;
                    Ok(Arm {
                        pattern,
                        guard,
                        body: p.expr(0, true)?,
                    })
                })?;
                Match(Box::new(value), arms)
            }
            "return" => {
                self.bump();
                Return(
                    if self.token().kind == Kind::Newline || matches!(self.text(), ";" | "}" | ",")
                    {
                        None
                    } else {
                        Some(Box::new(self.expr(0, true)?))
                    },
                )
            }
            "(" => {
                self.bump();
                if self.eat(")") {
                    Lit(Literal::Unit)
                } else {
                    let inner = self.expr(0, true)?;
                    if self.eat(",") {
                        let mut items = vec![inner];
                        items.extend(self.list(")", |p| p.expr(0, true))?);
                        Call(self.tuple(start, items.len())?, items)
                    } else {
                        self.expect(")")?;
                        inner.kind
                    }
                }
            }
            "-" if self.tokens[self.pos + 1..]
                .iter()
                .find(|t| t.kind != Kind::Trivia)
                .unwrap()
                .kind
                == Kind::Int =>
            {
                self.bump();
                Lit(lexer::literal(self.bump(), self.source, true)?)
            }
            "-" | "!" | "await" => {
                let op = self.bump().text(self.source);
                Unary(op.to_string(), Box::new(self.expr(14, allow_struct)?))
            }
            "Tensor" | "Quantity" if self.next_text() == "[" => {
                let ty = self.numeric_type()?;
                let mut scale = None;
                let mut csv = false;
                if self.eat(".") {
                    let method = self.name()?;
                    if method.text == "from_csv" {
                        csv = true;
                    } else if matches!(ty, Numeric::Quantity(_)) {
                        let factor = method
                            .text
                            .strip_prefix("from_")
                            .and_then(si_factor)
                            .ok_or_else(|| {
                                Diagnostic::new("SHK-T010", method.span, "unknown SI input prefix")
                            })?;
                        scale = Some(Expr {
                            kind: Lit(Literal::Float(factor)),
                            span: method.span,
                        });
                    } else {
                        return self.error("expected from_csv");
                    }
                }
                self.expect("(")?;
                let mut input = self.expr(0, true)?;
                self.expect(")")?;
                if let Some(factor) = scale {
                    input = Expr {
                        span: self.span(start),
                        kind: Binary("*".into(), Box::new(input), Box::new(factor)),
                    };
                }
                Construct(ty, Box::new(input), csv)
            }
            _ if self.is_literal() => Lit(lexer::literal(self.bump(), self.source, false)?),
            _ => {
                let name = self.path()?;
                if self.eat("(") {
                    Call(name, self.list(")", |p| p.expr(0, true))?)
                } else if allow_struct && self.at("{") {
                    let mut name = name;
                    if name.text == "Self"
                        && let Some(target) = &self.self_type
                    {
                        name.text = target.clone();
                    }
                    self.open_block()?;
                    let fields = self.members(|p| {
                        let field = p.name()?;
                        p.expect(":")?;
                        Ok((field, p.expr(0, true)?))
                    })?;
                    Struct(name, fields)
                } else {
                    Var(name)
                }
            }
        };
        self.finish(mark, "Primary")?;
        let mut lhs = Expr {
            kind,
            span: self.span(start),
        };
        let mut comparison = false;
        let mut range = false;
        loop {
            let op = self.text();
            let Some(prec) = binding_power(op) else { break };
            if prec < min {
                break;
            }
            if prec == 3 {
                if range {
                    return self.error("chained range requires parentheses");
                }
                range = true;
            }
            if matches!(prec, 6 | 7) {
                if comparison {
                    return self.error("chained comparison requires parentheses");
                }
                comparison = true;
            }
            self.bump();
            let kind = match op {
                "." => {
                    self.nl();
                    let method = if self.token().kind == Kind::Int
                        && self.text().bytes().all(|b| b.is_ascii_digit())
                    {
                        Name {
                            text: self.text().into(),
                            public: false,
                            span: self.bump().span,
                        }
                    } else {
                        self.name()?
                    };
                    if self.eat("(") {
                        Method(Box::new(lhs), method, self.list(")", |p| p.expr(0, true))?)
                    } else {
                        Field(Box::new(lhs), method)
                    }
                }
                "[" => {
                    let i = self.expr(0, true)?;
                    self.expect("]")?;
                    Index(Box::new(lhs), Box::new(i))
                }
                "(" => Apply(Box::new(lhs), self.list(")", |p| p.expr(0, true))?),
                "?" => Try(Box::new(lhs)),
                "|>" => {
                    self.nl();
                    let name = self.path()?;
                    let mut args = vec![lhs];
                    if self.eat("(") {
                        args.extend(self.list(")", |p| p.expr(0, true))?);
                    }
                    Call(name, args)
                }
                _ => Binary(
                    op.into(),
                    Box::new(lhs),
                    Box::new(self.expr(
                        if matches!(prec, 6 | 7) { 8 } else { prec + 1 },
                        allow_struct,
                    )?),
                ),
            };
            lhs = Expr {
                kind,
                span: self.span(start),
            };
            self.finish(mark, "Expression")?;
        }
        Ok(lhs)
    }

    fn path(&mut self) -> Fallible<Name> {
        let mut name = self.name()?;
        if self.aliases.contains(&name.text) && self.eat(".") {
            let member = self.name()?;
            name.text.push_str("::");
            name.text.push_str(&member.text);
            name.span.end = member.span.end;
        }
        if name
            .text
            .rsplit("::")
            .next()
            .unwrap()
            .starts_with(char::is_uppercase)
            && self.at(".")
            && self.next_text() == "try_from"
        {
            self.bump();
            name.span.end = self.bump().span.end;
            name.text.push_str("@try_from");
            return Ok(name);
        }
        if self.at(".")
            && (matches!(name.text.as_str(), "Map" | "Set") && self.next_text() == "new"
                || matches!(name.text.as_str(), "Csv" | "Json" | "Toml" | "Yaml")
                    && matches!(self.next_text(), "encode" | "decode")
                || matches!(
                    name.text.as_str(),
                    "Task"
                        | "Tcp"
                        | "Http"
                        | "WebSocket"
                        | "Rpc"
                        | "Sql"
                        | "Process"
                        | "Cli"
                        | "Fs"
                        | "Clock"
                        | "Calendar"
                        | "Raster"
                        | "C"
                        | "Wit"
                        | "Ai"
                ) && self.next_text().starts_with(char::is_lowercase))
        {
            self.bump();
            let method = self.name()?;
            name.span.end = method.span.end;
            name.text.push('.');
            name.text.push_str(&method.text);
            return Ok(name);
        }
        if name
            .text
            .rsplit("::")
            .next()
            .unwrap()
            .starts_with(char::is_uppercase)
            && self.at(".")
            && self.next_text().starts_with(char::is_uppercase)
        {
            self.bump();
            let tag = self.name()?;
            name.text.push('.');
            name.text.push_str(&tag.text);
            name.span.end = tag.span.end;
        }
        Ok(name)
    }
    fn is_literal(&self) -> bool {
        matches!(
            self.token().kind,
            Kind::Int | Kind::Float | Kind::String | Kind::Char
        ) || matches!(self.text(), "true" | "false")
    }
    fn pattern(&mut self) -> Fallible<Pattern> {
        let mark = self.mark();
        let start = self.token().span.start;
        let kind = if self.eat("_") {
            PatKind::Wild
        } else if self.eat("(") {
            if self.eat(")") {
                PatKind::Lit(Literal::Unit)
            } else {
                let fields = self.nested(|p| p.list(")", Self::pattern))?;
                PatKind::Variant(self.tuple(start, fields.len())?, fields)
            }
        } else if self.eat("-") {
            if self.token().kind != Kind::Int {
                return self.error("expected integer pattern");
            }
            PatKind::Lit(lexer::literal(self.bump(), self.source, true)?)
        } else if self.is_literal() {
            if self.token().kind == Kind::Float {
                return self.error("float patterns are unsupported");
            }
            PatKind::Lit(lexer::literal(self.bump(), self.source, false)?)
        } else {
            let name = self.path()?;
            if self.eat("(") {
                PatKind::Variant(name, self.nested(|p| p.list(")", Self::pattern))?)
            } else if name
                .text
                .rsplit("::")
                .next()
                .unwrap()
                .starts_with(char::is_uppercase)
            {
                PatKind::Variant(name, vec![])
            } else {
                PatKind::Bind(name)
            }
        };
        self.finish(mark, "Pattern")?;
        Ok(Pattern {
            kind,
            span: self.span(start),
        })
    }
}

// A private, unspellable field makes it impossible to bypass the predicate with
// a struct literal. Both backends see ordinary, type-checked constructors.
// The public constructor follows the same Result convention as newtype.
// Record literals in user code never receive the Validated node.
fn checked_record(record: &Name, fields: &[(Name, Type)], predicate: Expr) -> Function {
    let span = record.span;
    let named = |s: &str| Name {
        text: s.into(),
        span,
        public: false,
    };
    let expr = |kind| Expr { kind, span };
    let values = fields
        .iter()
        .map(|(field, _)| {
            (
                field.clone(),
                Expr {
                    span: field.span,
                    kind: ExprKind::Var(field.clone()),
                },
            )
        })
        .collect();
    let ok = expr(ExprKind::Call(
        named("Ok"),
        vec![expr(ExprKind::Validated(record.clone(), values))],
    ));
    let message = expr(ExprKind::Lit(Literal::String(format!(
        "{} invariant failed",
        record.text
    ))));
    let err = expr(ExprKind::Call(named("Err"), vec![message]));
    let mut name = record.clone();
    name.text.push_str("@try_from");
    let result = Type::Named(
        named("Result"),
        vec![
            Type::Named(record.clone(), vec![]),
            Type::Named(named("String"), vec![]),
        ],
    );
    Function {
        name,
        params: fields.to_vec(),
        result: Some(result),
        body: expr(ExprKind::If(
            Box::new(predicate),
            Box::new(ok),
            Some(Box::new(err)),
        )),
        test: false,
        asynchronous: false,
        effects: Effects::new(),
        generics: vec![],
        bounds: vec![],
        requires: vec![],
        ensures: vec![],
        decreases: None,
    }
}

fn newtype(name: Name, base: Name, predicate: Option<Expr>) -> (Struct, Function, Impl) {
    let span = name.span;
    let named = |s: &str| Name {
        span,
        text: s.into(),
        public: false,
    };
    let ty = |n: &Name| Type::Named(n.clone(), vec![]);
    let expr = |kind| Expr { kind, span };
    let value = || expr(ExprKind::Var(named("self")));
    let field = named("@inner");
    let record = Struct {
        affine: false,
        generics: vec![],
        name: name.clone(),
        fields: vec![(field.clone(), ty(&base))],
    };
    let wrapped = expr(ExprKind::Validated(
        name.clone(),
        vec![(field.clone(), value())],
    ));
    let make = |method: Name, param: Type, result: Type, body: Expr| Function {
        name: method,
        params: vec![(named("self"), param)],
        result: Some(result),
        body,
        test: false,
        effects: Effects::new(),
        asynchronous: false,
        generics: vec![],
        bounds: vec![],
        requires: vec![],
        ensures: vec![],
        decreases: None,
    };
    let constructor = if let Some(predicate) = predicate {
        let mut ctor = name.clone();
        ctor.text.push_str("@try_from");
        let result = Type::Named(named("Result"), vec![ty(&name), ty(&named("String"))]);
        let ok = expr(ExprKind::Call(named("Ok"), vec![wrapped]));
        let err = expr(ExprKind::Call(
            named("Err"),
            vec![expr(ExprKind::Lit(Literal::String(format!(
                "{} refinement failed",
                name.text
            ))))],
        ));
        make(
            ctor,
            ty(&base),
            result,
            expr(ExprKind::If(
                Box::new(predicate),
                Box::new(ok),
                Some(Box::new(err)),
            )),
        )
    } else {
        make(name.clone(), ty(&base), ty(&name), wrapped)
    };
    let mut getter = named("value");
    getter.public = name.public;
    let get = make(
        getter,
        ty(&name),
        ty(&base),
        expr(ExprKind::Field(Box::new(value()), field)),
    );
    (
        record,
        constructor,
        Impl {
            interface: None,
            target: name,
            methods: vec![get],
        },
    )
}
