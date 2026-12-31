//! Leave comments and unneeded whitespace out of a module (`--minify`).
//! Names stay as they are. A notice of copyright and the comment that names
//! the source map stay, too.
use super::lex::{Kind, Lexer, word_char};

/// A line break is kept wherever a semicolon may have been left out.
pub(super) fn compact(text: &str) -> String {
    minify(text, false)
}

/// The same with all line breaks, for code that a source map describes.
pub(super) fn lines(text: &str) -> String {
    minify(text, true)
}

fn minify(text: &str, all_lines: bool) -> String {
    let mut out = Output {
        text: String::with_capacity(text.len()),
        all_lines,
        last: Last::Other,
    };
    let mut lexer = Lexer::new(text);
    let (mut space, mut breaks) = (false, 0);
    loop {
        let rest = lexer.rest;
        let Some((kind, token)) = lexer.next() else {
            break;
        };
        match kind {
            Kind::Comment if token.starts_with("//") => {
                let block = &rest[..comment_block(rest)];
                lexer.rest = &rest[block.len()..];
                if block.contains("Copyright") || block.starts_with("//# ") {
                    // Its last line break follows as any other.
                    out.push(block, Last::Comment, space, breaks);
                    breaks = 0;
                } else {
                    breaks += block.matches('\n').count();
                }
                space = true;
            }
            Kind::Space | Kind::Comment => {
                breaks += token.matches('\n').count();
                space = true;
            }
            Kind::Literal | Kind::Code => {
                let last = match token.chars().next() {
                    Some('/') if kind == Kind::Literal => Last::Regex,
                    Some('.' | '0'..='9') if token.len() > 1 && kind == Kind::Code => Last::Number,
                    _ => Last::Other,
                };
                out.push(token, last, space, breaks);
                (space, breaks) = (false, 0);
            }
        }
    }
    let end = if all_lines { breaks } else { breaks.min(1) };
    out.text.extend(std::iter::repeat_n('\n', end));
    out.text
}

/// The end of the lines that start with `//` here, before the last break.
fn comment_block(text: &str) -> usize {
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        if !line.trim_start().starts_with("//") || end > 0 && line.starts_with("//# ") {
            break;
        }
        end += line.len();
    }
    text[..end].trim_end_matches(['\r', '\n']).len()
}

/// What the text so far ends with, if its last character does not tell.
#[derive(PartialEq)]
enum Last {
    /// Flags could follow.
    Regex,
    /// More digits could follow, or a suffix.
    Number,
    /// A `//` comment, which goes on to the end of its line.
    Comment,
    Other,
}

struct Output {
    text: String,
    all_lines: bool,
    last: Last,
}

impl Output {
    fn push(&mut self, token: &str, last: Last, space: bool, breaks: usize) {
        self.separate(token, space, breaks);
        self.text.push_str(token);
        self.last = last;
    }

    /// What has to stand between the text so far and the next token.
    fn separate(&mut self, token: &str, space: bool, breaks: usize) {
        if self.all_lines && breaks > 0 {
            self.text.extend(std::iter::repeat_n('\n', breaks));
            return;
        }
        let (Some(last), Some(next)) = (self.text.chars().last(), token.chars().next()) else {
            return;
        };
        if breaks > 0 {
            // After an opening bracket or a separator, and before a closing
            // one, no semicolon is implied.
            let joined = matches!(last, '{' | '(' | '[' | ',' | ';')
                || matches!(next, '}' | ')' | ']' | ',' | ';');
            if self.last == Last::Comment || !joined || token.starts_with("//") {
                self.text.push('\n');
            }
            return;
        }
        let open = word_char(last) || matches!(self.last, Last::Regex | Last::Number);
        let glued = open && word_char(next)
            || last == next && matches!(last, '+' | '-' | '/')
            || last.is_ascii_digit() && next == '.';
        if space && glued {
            self.text.push(' ');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{compact, lines};
    use crate::compiler_host::js_runtime;

    #[test]
    fn whitespace_goes_only_where_nothing_changes() {
        for (text, want) in [
            // A line break that ends a statement, and those that do not.
            ("let a = 1\nlet b = a\n(b)\n", "let a=1\nlet b=a\n(b)\n"),
            ("f(\n  a,\n  b\n);\ng();\n", "f(a,b);g();\n"),
            ("return\nx\n", "return\nx\n"),
            ("i\n++j\n", "i\n++j\n"),
            // Tokens that would join.
            ("a + +b - -c + ++d - --e;", "a+ +b- -c+ ++d- --e;"),
            ("1 .toFixed(); 1. + .5;", "1 .toFixed();1.+.5;"),
            ("typeof x in y; é of z", "typeof x in y;é of z"),
            ("x / /a/.y;", "x/ /a/.y;"),
            // Text keeps its spaces, quotes and comment marks.
            (
                "f('a  // b', \"c /* d */\");",
                "f('a  // b',\"c /* d */\");",
            ),
            ("s.split(/ [/ '\"]  /g) ;", "s.split(/ [/ '\"]  /g);"),
            (
                "`a  ${ b + `c  ${ d }` }\n  // e`  ;",
                "`a  ${ b + `c  ${ d }` }\n  // e`;",
            ),
            ("a / b / c; // d / e\n", "a/b/c;\n"),
            // Comments of every kind.
            ("a /* b\n c */ + d\n// e\n// f\ng", "a\n+d\ng"),
            ("return/**/x", "return x"),
            (
                "a;\n// Copyright (c) B\n// More.\nc;\n",
                "a;\n// Copyright (c) B\n// More.\nc;\n",
            ),
            (
                "a; // b\n//# sourceMappingURL=c\n",
                "a;\n//# sourceMappingURL=c\n",
            ),
        ] {
            assert_eq!(compact(text), want, "{text}");
        }
    }

    /// Each text, without its line breaks in the second, also as a minified
    /// line. `slashes.mjs` has more cases, which Node runs.
    #[test]
    fn slashes_divide_after_values_only() {
        for (text, want) in [
            // After an update, before the operand or after it.
            (
                r#"let x = a++ / 2; let s = "a/b"; return [x, s, "  kept  "];"#,
                r#"let x=a++/2;let s="a/b";return[x,s,"  kept  "];"#,
            ),
            (
                r#"let x = a-- / 2; let s = "a/b  c";"#,
                r#"let x=a--/2;let s="a/b  c";"#,
            ),
            ("x = ++/a  b/.lastIndex;", "x=++/a  b/.lastIndex;"),
            // A keyword as a name.
            (
                r#"const o = { new: 6 }; let x = o.new / 2; let s = "a/b"; return [x, s, "  kept  "];"#,
                r#"const o={new:6};let x=o.new/2;let s="a/b";return[x,s,"  kept  "];"#,
            ),
            (
                r#"o?.in / 2; this.#new / 2; "a/b  c";"#,
                r#"o?.in/2;this.#new/2;"a/b  c";"#,
            ),
            (r#"[...new / a  b/];"#, r#"[...new/ a  b/];"#),
            // A dot that ends a number.
            (
                r#"let x = 6. / 2; let s = "a/b"; return [x, s, "  kept  "];"#,
                r#"let x=6./2;let s="a/b";return[x,s,"  kept  "];"#,
            ),
            ("6. in /a  b/;", "6. in/a  b/;"),
            // The head of a statement, and a call.
            (
                r#"if (true) /a  b/.test("a  b")"#,
                r#"if(true)/a  b/.test("a  b")"#,
            ),
            (
                r#"if (true) /[//]/.test("/")"#,
                r#"if(true)/[//]/.test("/")"#,
            ),
            (
                r#"if (true) /a \/* b *\/ c/.test("a /* b */ c")"#,
                r#"if(true)/a \/* b *\/ c/.test("a /* b */ c")"#,
            ),
            (
                "while (f(a)) /a  b/.test(c); f (a) / b / c;",
                "while(f(a))/a  b/.test(c);f(a)/b/c;",
            ),
            (r#"o.if (a) / 2; "b/  c";"#, r#"o.if(a)/2;"b/  c";"#),
            // An object, a function and a class can be values.
            (r#"x = { a: 1 } / 2; "b/  c";"#, r#"x={a:1}/2;"b/  c";"#),
            (
                r#"x = function () { } / 2; "b/  c";"#,
                r#"x=function(){}/2;"b/  c";"#,
            ),
            (
                r#"x = class A extends B { } / 2; "b/  c";"#,
                r#"x=class A extends B{}/2;"b/  c";"#,
            ),
            (
                r#"a ? { b } / 2 : { c } / 2; "b/  c";"#,
                r#"a?{b}/2:{c}/2;"b/  c";"#,
            ),
            ("function f() { } /a  b/.c;", "function f(){}/a  b/.c;"),
            (
                "switch (a) { case 1: { } /a  b/.c; }",
                "switch(a){case 1:{}/a  b/.c;}",
            ),
            // Every keyword before an operand.
            ("else /a  b/.c;", "else/a  b/.c;"),
            ("do /a  b/.c; while (d)", "do/a  b/.c;while(d)"),
            ("throw /a  b/;", "throw/a  b/;"),
            ("yield /a  b/;", "yield/a  b/;"),
            ("void /a  b/;", "void/a  b/;"),
            ("delete /a  b/.c;", "delete/a  b/.c;"),
            ("a instanceof /a  b/;", "a instanceof/a  b/;"),
            ("export default /a  b/;", "export default/a  b/;"),
            (
                "for (const of of /a  b/.c) of / 2;",
                "for(const of of/a  b/.c)of/2;",
            ),
            // Flags are part of a regular expression.
            ("/a/ in b; /a/g in b;", "/a/ in b;/a/g in b;"),
            // In a template.
            (
                "const x = `${ (await /}/).source + `  inner  ` }  outer  `; a;",
                "const x=`${ (await /}/).source + `  inner  ` }  outer  `;a;",
            ),
        ] {
            assert_eq!(compact(text), want);
            assert_eq!(lines(text), want);
        }
        let text = "{ const x = 1; }\n/a  b/.test(\"a  b\")";
        let want = "{const x=1;}\n/a  b/.test(\"a  b\")";
        assert_eq!(compact(text), want);
        assert_eq!(lines(text), want);
    }

    #[test]
    fn a_kept_comment_ends_its_line() {
        for comment in ["// Copyright 2026", "//# sourceURL=a"] {
            for (before, after) in [("return 42;", "}"), ("f(a,", ")"), ("[a", "]"), ("a", ";")] {
                let text = format!("{{\n  {before} {comment}\n{after}");
                assert_eq!(compact(&text), format!("{{{before}{comment}\n{after}"));
                assert_eq!(lines(&text), format!("{{\n{before}{comment}\n{after}"));
            }
        }
        assert_eq!(
            compact("export function run() {\n  return 42; // Copyright 2026\n}"),
            "export function run(){return 42;// Copyright 2026\n}"
        );
    }

    /// A checkout on Windows can end the lines of the runtime with `\r\n`.
    #[test]
    fn a_carriage_return_changes_nothing() {
        let runtime = js_runtime().replace("\r\n", "\n");
        for text in [
            runtime.as_str(),
            "a; // b\n// Copyright (c) B\n// More.\nc\n(d)\n//# sourceMappingURL=e\n",
            "return // Copyright\nx",
            "/* a\n b */ f(`c\n  d`,\n\n  e);\n",
        ] {
            let windows = text.replace('\n', "\r\n");
            for minify in [compact, lines] {
                assert_eq!(minify(&windows).replace('\r', ""), minify(text));
            }
            // Outside of literals and between the lines of a notice, none stays.
            assert!(!compact(&windows).contains("\r\n\r\n"));
        }
        assert_eq!(compact("a; // b\r\nc\r\nd\r\n"), "a;c\nd\n");
        assert_eq!(compact("a // Copyright\r\nb"), "a// Copyright\nb");
    }

    #[test]
    fn the_runtime_and_its_helpers_stay_the_same_code() {
        for text in [
            &*js_runtime(),
            include_str!("calendar.mjs"),
            include_str!("codec.mjs"),
            include_str!("compress.mjs"),
            include_str!("crypto.mjs"),
            include_str!("digest.mjs"),
            include_str!("pixels.mjs"),
            include_str!("regex.mjs"),
            include_str!("science.mjs"),
            include_str!("sparse.mjs"),
        ] {
            let (small, long) = (compact(text), lines(text));
            assert_eq!(small, compact(&small));
            assert_eq!(small, compact(&long));
            assert_eq!(long.matches('\n').count(), text.matches('\n').count());
            assert!(small.len() < text.len());
        }
    }
}
