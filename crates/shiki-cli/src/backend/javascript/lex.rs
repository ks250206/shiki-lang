//! The tokens of a JavaScript module, for the shaker and the minifier.
//!
//! The one thing that needs context is a slash, which divides after a value
//! and starts a regular expression elsewhere. Whether a closing bracket ends a
//! value depends on what opened it, so the brackets are tracked. The text has
//! to be a valid module.

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind {
    Space,
    Comment,
    /// A string, a whole template or a regular expression without its flags.
    Literal,
    /// A name, a number or an operator.
    Code,
}

/// What the text so far leads to.
#[derive(Clone, Copy, PartialEq)]
enum State {
    /// A value ends here. A slash divides.
    Value,
    /// An operand has to follow.
    Operand,
    /// A statement can start here.
    Statement,
}

#[derive(Clone, Copy, PartialEq)]
enum Opened {
    /// `(`, `[` or the `${` of a template.
    Group,
    /// The head of an `if`, `while`, `for` or `with`.
    Head,
    /// The parameters of a function, and whether it is an expression.
    Parameters(bool),
    Object,
    /// A block or a body, and whether a value ends with it.
    Block(bool),
}

struct Bracket {
    opened: Opened,
    /// Each `?` whose `:` has not come yet.
    conditions: usize,
    /// A `class` whose body has not come yet, and whether it is an expression.
    class: Option<bool>,
}

impl Bracket {
    fn new(opened: Opened) -> Self {
        Self {
            opened,
            conditions: 0,
            class: None,
        }
    }
}

pub(super) struct Lexer<'a> {
    pub(super) rest: &'a str,
    state: State,
    /// A line ended since the last token.
    line_end: bool,
    /// The last token of code. Empty after a literal.
    last: &'a str,
    /// Whether the next `function` or `class` is a declaration, before `async`.
    declares: bool,
    /// A `function` whose parameters have not come yet, as `Bracket::class`.
    function: Option<bool>,
    /// The parameters of a function just closed, in the same way.
    body: Option<bool>,
    brackets: Vec<Bracket>,
}

pub(super) fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$')
}

/// Also of a name with other letters. Spaces have to be ruled out before.
pub(super) fn word_char(c: char) -> bool {
    name_char(c) || !c.is_ascii()
}

/// The length of the name characters at the start of `text`.
fn word(text: &str) -> usize {
    text.find(|c: char| !word_char(c) || c.is_whitespace())
        .unwrap_or(text.len())
}

/// The length of the number at the start of `text`, if there is one. A dot
/// after digits belongs to it, even without a fraction.
fn number(text: &str) -> Option<usize> {
    let digit = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
    if !digit(text) && !text.strip_prefix('.').is_some_and(digit) {
        return None;
    }
    let mut end = word(text);
    if text[..end].bytes().all(|c| c.is_ascii_digit() || c == b'_') && text[end..].starts_with('.')
    {
        end += 1 + word(&text[end + 1..]);
    }
    let radix = text.starts_with('0') && text[1..].starts_with(['x', 'X']);
    if !radix && text[..end].ends_with(['e', 'E']) && text[end..].starts_with(['+', '-']) {
        end += 1 + word(&text[end + 1..]);
    }
    Some(end)
}

/// The length of the string, template or regular expression that starts here.
fn literal(text: &str, quote: char) -> usize {
    let mut rest = &text[1..];
    // A slash in a class does not end a regular expression.
    let mut class = false;
    while let Some(c) = rest.chars().next() {
        if quote == '`' && rest.starts_with("${") {
            rest = after_group(&rest[2..]);
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '\\' => rest = &rest[rest.chars().next().map_or(0, char::len_utf8)..],
            '[' if quote == '/' => class = true,
            ']' if quote == '/' => class = false,
            c if c == quote && !class => break,
            _ => {}
        }
    }
    text.len() - rest.len()
}

/// The rest of `text`, which starts in a `${`, after its `}`.
fn after_group(text: &str) -> &str {
    let mut lexer = Lexer::new(text);
    lexer.state = State::Operand;
    lexer.brackets = vec![Bracket::new(Opened::Group)];
    while !lexer.brackets.is_empty() && lexer.next().is_some() {}
    lexer.rest
}

/// The code in `text`, without literals, comments and spaces.
pub(super) fn code(text: &str) -> impl Iterator<Item = &str> {
    Lexer::new(text).filter_map(|(kind, text)| (kind == Kind::Code).then_some(text))
}

impl<'a> Lexer<'a> {
    pub(super) fn new(rest: &'a str) -> Self {
        Self {
            rest,
            state: State::Statement,
            line_end: false,
            last: "",
            declares: true,
            function: None,
            body: None,
            brackets: vec![Bracket::new(Opened::Block(false))],
        }
    }

    /// The kind and the length of what comes next.
    fn measure(&self) -> Option<(Kind, usize)> {
        let text = self.rest;
        let first = text.chars().next()?;
        let blank = text.len() - text.trim_start().len();
        if blank > 0 {
            return Some((Kind::Space, blank));
        }
        if text.starts_with("//") {
            let end = text.find(['\r', '\n']).unwrap_or(text.len());
            return Some((Kind::Comment, end));
        }
        if let Some(comment) = text.strip_prefix("/*") {
            let end = comment.find("*/").map_or(text.len(), |i| i + 4);
            return Some((Kind::Comment, end));
        }
        if matches!(first, '"' | '\'' | '`') || first == '/' && self.state != State::Value {
            return Some((Kind::Literal, literal(text, first)));
        }
        let end = if let Some(end) = number(text) {
            end
        } else if word_char(first) {
            word(text)
        } else if first == '#' {
            1 + word(&text[1..])
        } else {
            // A number after `?.` has been read as a condition and a fraction.
            let optional = text.starts_with("?.") && number(&text[1..]).is_none();
            ["...", "++", "--", "=>", "??"]
                .iter()
                .find(|operator| text.starts_with(**operator))
                .map_or(if optional { 2 } else { 1 }, |operator| operator.len())
        };
        Some((Kind::Code, end))
    }

    fn open(&mut self, opened: Opened) {
        self.brackets.push(Bracket::new(opened));
    }

    fn within(&self, opened: impl Fn(Opened) -> bool) -> bool {
        self.brackets.last().is_some_and(|b| opened(b.opened))
    }

    /// Take in a token of code.
    fn code(&mut self, token: &'a str) {
        use State::{Operand, Statement, Value};
        let before = self.state;
        let last = std::mem::replace(&mut self.last, token);
        let body = self.body.take();
        let declares = std::mem::replace(&mut self.declares, false);
        let line_end = self.line_end;
        let first = token.chars().next().unwrap_or(' ');
        if word_char(first) || first == '#' || number(token).is_some() {
            if matches!(last, "." | "?.") {
                // The name of a property, whatever it is.
                self.last = "";
                self.state = Value;
                return;
            }
            let declaration = before == Statement || last == "default" || declares;
            self.state = match token {
                "return" | "typeof" | "case" | "in" | "yield" | "throw" | "new" | "delete"
                | "void" | "instanceof" | "extends" | "default" | "const" | "let" | "var" => {
                    Operand
                }
                // Another name outside the head of a loop.
                "of" if before == Value && self.within(|o| o == Opened::Head) => Operand,
                "await" => {
                    if last == "for" {
                        self.last = "for";
                    }
                    Operand
                }
                "else" | "do" | "try" | "finally" | "debugger" | "break" | "continue"
                | "export" => Statement,
                // A label. The statement ends with its line.
                _ if matches!(last, "break" | "continue") && !line_end => Statement,
                "async" => {
                    self.declares = declaration;
                    Value
                }
                "function" => {
                    self.function = Some(!declaration);
                    Value
                }
                "class" => {
                    if let Some(bracket) = self.brackets.last_mut() {
                        bracket.class = Some(!declaration);
                    }
                    Value
                }
                _ => Value,
            };
            return;
        }
        self.state = match token {
            "(" => {
                let opened = if let Some(expression) = self.function.take() {
                    Opened::Parameters(expression)
                } else if matches!(last, "if" | "while" | "for" | "with") {
                    Opened::Head
                } else {
                    Opened::Group
                };
                self.open(opened);
                Operand
            }
            "[" => {
                self.open(Opened::Group);
                Operand
            }
            "{" => {
                let class = || self.brackets.last_mut().and_then(|b| b.class.take());
                // Nothing continues these on the next line.
                let ended = line_end && matches!(last, "return" | "yield");
                let opened = if let Some(expression) = body.or_else(class) {
                    Opened::Block(expression)
                } else if before == Operand && last != "=>" && !ended {
                    Opened::Object
                } else {
                    Opened::Block(false)
                };
                self.open(opened);
                if opened == Opened::Object {
                    Operand
                } else {
                    Statement
                }
            }
            ")" | "]" | "}" => match self.brackets.pop().map(|b| b.opened) {
                Some(Opened::Head | Opened::Block(false)) => Statement,
                Some(Opened::Parameters(expression)) => {
                    self.body = Some(expression);
                    Value
                }
                _ => Value,
            },
            ";" if self.within(|o| matches!(o, Opened::Head | Opened::Group)) => Operand,
            ";" => Statement,
            "?" => {
                if let Some(bracket) = self.brackets.last_mut() {
                    bracket.conditions += 1;
                }
                Operand
            }
            ":" => {
                // `function` and `class` were keys.
                self.function = None;
                match self.brackets.last_mut() {
                    Some(bracket) if bracket.conditions > 0 => {
                        bracket.conditions -= 1;
                        Operand
                    }
                    Some(bracket) => {
                        bracket.class = None;
                        match bracket.opened {
                            Opened::Block(_) => Statement,
                            _ => Operand,
                        }
                    }
                    None => Operand,
                }
            }
            // After a value on the same line. A prefix has its operand ahead.
            "++" | "--" if before == Value && !line_end => Value,
            _ => Operand,
        };
    }
}

impl<'a> Iterator for Lexer<'a> {
    type Item = (Kind, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let (kind, end) = self.measure()?;
        let (text, rest) = self.rest.split_at(end);
        self.rest = rest;
        match kind {
            Kind::Space | Kind::Comment => self.line_end |= text.contains('\n'),
            Kind::Literal => {
                self.state = State::Value;
                self.last = "";
                self.line_end = false;
            }
            Kind::Code => {
                self.code(text);
                self.line_end = false;
            }
        }
        Some((kind, text))
    }
}
