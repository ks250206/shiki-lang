//! Leave the parts of the runtime out of a JavaScript module that nothing in
//! it names (#1139, #1170).
//!
//! The runtime is one declaration after another, each at the start of a line,
//! so no JavaScript parser is needed. Every word outside a `//` line counts as
//! a use, unless it is clearly the text of a string: the runtime never looks up
//! its own names by a string. That can only keep too much. A test checks that
//! the pieces cover the runtime.
use super::lex::{code, name_char};
use std::collections::{HashMap, HashSet};

/// The functions whose `switch` selects a `case` by a word that is always
/// written out as a string somewhere: the first of a type descriptor for the
/// conversions at the boundary, and the name of a trait hook, a method, an
/// operator or a primitive. So a case is left out if no string has its label.
const CONVERSIONS: [&str; 29] = [
    "arrayMethod",
    "binary",
    "bitMethod",
    "builtinHook",
    "bulk",
    "calendarRun",
    "charMethod",
    "compressBytes",
    "cryptoCompute",
    "denseBytes",
    "digestRun",
    "fromJS",
    "hostTensor",
    "integerMethod",
    "mapMethod",
    "method",
    "numericOp",
    "pixelRun",
    "queueMethod",
    "regexRun",
    "scienceRun",
    "scientificMethod",
    "setMethod",
    "sizedMethod",
    "sliceMethod",
    "soaMethod",
    "sparseRun",
    "toJS",
    "variantMethod",
];

/// Sets of the names that a conversion has a case for. They only test one that
/// comes from elsewhere, so their strings are no use of a case.
const TABLES: [&str; 6] = [
    "BULK",
    "ARRAY_METHODS",
    "INTEGER_METHODS",
    "MAP_METHODS",
    "SET_METHODS",
    "VARIANT_METHODS",
];

/// A comment before a statement that only handles values which some of the
/// words after it make. The statement is left out if no word applies:
/// `emptyQueue`, a name that is reached; `"quantity"`, a string; `~exact::`,
/// text of the program or of `SHAPES`. The comment itself is always left out.
const GUARD: &str = "// @with ";

/// The table of named data shapes (ADR 0204). It stands in the library, before
/// the runtime files that read it, but the emitter writes it for each program.
/// The shapes of recursive types and of generic conversions are only here.
const SHAPES: &str = "codecNamedShape";

/// Lines of the runtime that are kept or left out together.
#[derive(Default)]
struct Piece<'a> {
    /// The piece without which this one is left out, or itself.
    owner: usize,
    text: String,
    names: Vec<&'a str>,
    words: HashSet<&'a str>,
    strings: HashSet<&'a str>,
    /// Of a case in a conversion. Empty for any other piece.
    labels: Vec<&'a str>,
    /// The words of a guard. Empty without one.
    guard: Vec<&'a str>,
}

/// A guarded statement whose end has not been read.
struct Guarded {
    indent: usize,
    /// The piece around it.
    outer: usize,
    started: bool,
}

/// The names in a line, except those of properties (`x.name`) and the text of
/// messages. Where other quotes, a template, an escape or a slash (perhaps a
/// regular expression) could hide a `"`, words in strings count too.
fn words(line: &str) -> impl Iterator<Item = &str> {
    let plain = !line.contains(['\'', '`', '\\', '/'])
        && !line.contains("${")
        && line.matches('"').count().is_multiple_of(2);
    line.split('"')
        .enumerate()
        .filter(move |(i, _)| !plain || i % 2 == 0)
        .flat_map(|(_, part)| code_words(part))
}

fn code_words(line: &str) -> impl Iterator<Item = &str> {
    let mut last = 0;
    line.split(|c| !name_char(c)).filter(move |word| {
        let at = last;
        last += word.len();
        // One separator, which can have several bytes.
        last += line[last..].chars().next().map_or(0, char::len_utf8);
        let before = &line[..at];
        !word.is_empty() && (!before.ends_with('.') || before.ends_with("..."))
    })
}

/// The quoted words in a line. `@add#F64` is the hook `@add`, and the
/// primitive `f64.sqrt` is the method `sqrt`. What a value is compared with
/// is not where the value comes from.
fn strings(line: &str) -> impl Iterator<Item = &str> {
    let tested = |before: &str| ["=== ", "!== "].iter().any(|op| before.ends_with(op));
    let parts = move || line.split(['"', '\'']);
    let found = parts().skip(1).zip(parts());
    found
        .filter(move |(_, before)| !tested(before))
        .flat_map(|(s, _)| {
            let s = s.split('#').next().unwrap_or(s);
            [Some(s), s.rsplit_once('.').map(|(_, op)| op)]
                .into_iter()
                .flatten()
        })
}

fn comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

fn nesting(token: &str) -> isize {
    match token {
        "(" | "[" | "{" => 1,
        ")" | "]" | "}" => -1,
        _ => 0,
    }
}

/// The names that `text`, one or more whole declarations, declares.
fn declared(text: &str) -> Vec<&str> {
    let mut names = vec![];
    let mut tokens = code(text);
    while let Some(token) = tokens.next() {
        match token {
            "async" => {}
            "function" | "class" => {
                names.extend(tokens.by_ref().find(|token| *token != "*"));
                // The body has no top-level names.
                break;
            }
            "const" | "let" | "var" => {
                let mut depth = 0;
                // Between a comma, or the keyword, and an initializer.
                let mut target = true;
                for token in tokens.by_ref() {
                    depth += nesting(token);
                    match token {
                        ";" if depth == 0 => break,
                        "," if depth == 0 => target = true,
                        "=" if depth == 0 => target = false,
                        // All names in a pattern. A key or a default value is
                        // a word too many, which is harmless.
                        _ if target && token.starts_with(name_char) => names.push(token),
                        _ => {}
                    }
                }
            }
            _ => break,
        }
    }
    names
}

/// The labels at the start of a line, and what follows them.
fn labels(line: &str) -> (Vec<&str>, &str) {
    let mut found = vec![];
    let mut rest = line.trim_start();
    while let Some((label, after)) = rest
        .strip_prefix("case \"")
        .and_then(|rest| rest.split_once("\":"))
    {
        found.push(label);
        rest = after.trim_start();
    }
    (found, rest)
}

fn pieces(runtime: &str) -> Vec<Piece<'_>> {
    let mut found: Vec<Piece> = vec![];
    // Where each declaration starts, with its index.
    let mut starts = vec![];
    let mut at = 0;
    // Comments at the start of a line belong to what follows.
    let mut comments = String::new();
    let mut owner = 0;
    let mut conversion = false;
    let mut guarded: Option<Guarded> = None;
    for line in runtime.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let code = line.trim_start();
        let indent = line.len() - code.len();
        if let Some(guard) = &mut guarded {
            let inside = code.is_empty()
                || indent > guard.indent
                || indent == guard.indent && (!guard.started || code.starts_with(['}', ')', ']']));
            guard.started = true;
            if !inside {
                let owner = guard.outer;
                guarded = None;
                found.push(Piece {
                    owner,
                    ..Piece::default()
                });
            }
        }
        if let Some(words) = code.strip_prefix(GUARD) {
            assert!(guarded.is_none() && indent > 0, "{line}");
            let outer = found.len() - 1;
            guarded = Some(Guarded {
                indent,
                outer,
                started: false,
            });
            found.push(Piece {
                owner: outer,
                guard: words.split_whitespace().collect(),
                ..Piece::default()
            });
        }
        if line.starts_with("//") {
            comments.push_str(line);
            continue;
        }
        let first = line.chars().next().unwrap_or('\n');
        if found.is_empty() || !(first.is_whitespace() || "})]".contains(first)) {
            owner = found.len();
            starts.push((start, owner));
            conversion = line
                .strip_prefix("function ")
                .and_then(|rest| rest.split_once('('))
                .is_some_and(|(name, _)| CONVERSIONS.contains(&name));
            found.push(Piece {
                owner,
                ..Piece::default()
            });
        } else if conversion && guarded.is_none() && line.starts_with("    case ") {
            let labels = labels(line).0;
            let last = found.last_mut().expect("a declaration");
            let empty = |line: &str| comment(line) || self::labels(line).1.is_empty();
            if !last.labels.is_empty() && last.text.lines().all(empty) {
                // The labels so far fall into this case.
                last.labels.extend(labels);
            } else {
                found.push(Piece {
                    owner,
                    labels,
                    ..Piece::default()
                });
            }
        } else if conversion
            && guarded.is_none()
            && (line.trim_end_matches(['\r', '\n']) == "  }" || line.starts_with("    default:"))
        {
            found.push(Piece {
                owner,
                ..Piece::default()
            });
        }
        let piece = found.last_mut().expect("a declaration");
        piece.text.push_str(&std::mem::take(&mut comments));
        piece.text.push_str(line);
        if !comment(line) {
            piece.words.extend(words(line));
            // A case does not name itself.
            piece.strings.extend(strings(labels(line).1));
        }
    }
    if let Some(last) = found.last_mut() {
        last.text.push_str(&comments);
    }
    let ends = starts.iter().skip(1).map(|(start, _)| *start);
    for (&(start, owner), end) in starts.iter().zip(ends.chain([runtime.len()])) {
        found[owner].names = declared(&runtime[start..end]);
        if found[owner].names.iter().any(|n| TABLES.contains(n)) {
            found[owner].strings.clear();
        }
    }
    found
}

/// The part of `runtime` that `program`, the code after it, can reach.
pub(super) fn runtime(runtime: &str, program: &str) -> String {
    let pieces = pieces(runtime);
    let mut declarations: HashMap<&str, Vec<usize>> = HashMap::new();
    // The conversions' other pieces are kept with their declaration.
    let mut parts: HashMap<usize, Vec<usize>> = HashMap::new();
    // Statements such as a loop that fills a table are kept with the table.
    let mut statements = vec![];
    for (i, piece) in pieces.iter().enumerate() {
        for name in &piece.names {
            declarations.entry(name).or_default().push(i);
        }
        if piece.owner != i {
            parts.entry(piece.owner).or_default().push(i);
        } else if piece.names.is_empty() {
            statements.push(i);
        }
    }
    let state = |name: &str| {
        declarations.get(name).is_some_and(|found| {
            found.iter().any(|&i| {
                let mut lines = pieces[i].text.lines().filter(|line| !comment(line));
                lines.next().is_some_and(|line| {
                    ["const ", "let ", "var "]
                        .iter()
                        .any(|k| line.starts_with(k))
                })
            })
        })
    };
    let shapes = declarations.get(SHAPES).map_or(&[][..], Vec::as_slice);
    let made = |word: &str, kept: &[bool], seen: &HashSet<&str>, quoted: &HashSet<&str>| {
        if let Some(text) = word.strip_prefix('~') {
            let shaped = |&i: &usize| kept[i] && pieces[i].text.contains(text);
            program.contains(text) || shapes.iter().any(shaped)
        } else if let Some(text) = word.strip_prefix('"') {
            quoted.contains(text.trim_end_matches('"'))
        } else {
            seen.contains(word)
        }
    };
    let mut kept = vec![false; pieces.len()];
    let mut seen: HashSet<&str> = HashSet::new();
    let mut quoted: HashSet<&str> = HashSet::new();
    let mut queue: Vec<&str> = vec![];
    for line in program.lines().filter(|line| !comment(line)) {
        queue.extend(words(line));
        quoted.extend(strings(line));
    }
    loop {
        let mut added = vec![];
        while let Some(word) = queue.pop() {
            if !seen.insert(word) {
                continue;
            }
            added.extend(declarations.get(word).into_iter().flatten().copied());
            if state(word) {
                let uses = |&&i: &&usize| pieces[i].words.contains(word);
                added.extend(statements.iter().filter(uses).copied());
            }
        }
        for (&owner, parts) in &parts {
            let wanted = |&&i: &&usize| {
                let Piece { labels, guard, .. } = &pieces[i];
                (labels.is_empty() || labels.iter().any(|label| quoted.contains(label)))
                    && (guard.is_empty()
                        || guard.iter().any(|word| made(word, &kept, &seen, &quoted)))
            };
            if kept[owner] || added.contains(&owner) {
                added.extend(parts.iter().filter(wanted).copied());
            }
        }
        added.retain(|&i| !std::mem::replace(&mut kept[i], true));
        if added.is_empty() {
            break;
        }
        for i in added {
            queue.extend(&pieces[i].words);
            quoted.extend(&pieces[i].strings);
        }
    }
    let mut out = String::new();
    for (piece, kept) in pieces.iter().zip(kept) {
        if kept {
            let lines = piece.text.split_inclusive('\n');
            out.extend(lines.filter(|line| !line.trim_start().starts_with(GUARD)));
        } else if piece.text.contains("Copyright") {
            // The notice of a file precedes its first declaration only.
            let notice = piece.text.split_inclusive('\n');
            out.extend(notice.take_while(|line| comment(line)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::RUNTIME;
    use super::*;

    /// The modules that programs add to the runtime, with conversions.
    const MODULES: [&str; 11] = [
        include_str!("calendar.mjs"),
        include_str!("codec.mjs"),
        include_str!("compress.mjs"),
        include_str!("crypto.mjs"),
        include_str!("digest.mjs"),
        include_str!("pixels.mjs"),
        include_str!("regex.mjs"),
        include_str!("science.mjs"),
        include_str!("sparse.mjs"),
        include_str!("../wasmgc/science.mjs"),
        include_str!("../wasmgc/hdf5.mjs"),
    ];

    #[test]
    fn declarations_end_after_every_literal() {
        for value in [
            "`${ (await /}/).source + `  inner  ` }  outer  `",
            "a++ / 2 + b / 2",
            "o.new / 2 + b / 2",
            "6. / 2 + b / 2",
            "function* () { yield /[;,]}/; throw /;}/; }",
            "() => { if (a) /;}`/.test(b); else /;}'/.test(b); }",
            "() => { { a; } /;}`/.test(b); void /;}/; }",
            "[void /;]/, new A(/;]/), a instanceof /;]/]",
        ] {
            let text = format!("const x = {value}, y = 1; const z = 1;\n");
            assert_eq!(declared(&text), ["x", "y", "z"], "{value}");
        }
    }

    #[test]
    fn pieces_cover_the_runtime() {
        let pieces = pieces(&RUNTIME);
        let text: String = pieces.iter().map(|p| p.text.as_str()).collect();
        assert!(text == *RUNTIME);
        // The names of all declarations, and no name twice.
        let mut names = HashSet::new();
        for piece in &pieces {
            for name in &piece.names {
                assert!(!name.is_empty() && names.insert(*name), "{name}");
            }
        }
        // Of several in one declaration, and of those over several lines.
        for name in [
            "hexPairs",
            "hexValues",
            "FM_INV_PIO2",
            "FM_PIO2_1",
            "FM_PIO2_1T",
            "FM_PIO2_2",
            "FM_PIO2_2T",
            "FM_PIO2_3",
            "FM_PIO2_3T",
            "FM_TO_INT",
            "FM_PIO2_LO",
            "FM_LN2_LO",
            "FM_INVLN2",
        ] {
            assert!(names.contains(name), "{name}");
        }
        for line in RUNTIME.lines() {
            let mut rest = line.strip_prefix("async ").unwrap_or(line).split(' ');
            if matches!(
                rest.next(),
                Some("function" | "function*" | "class" | "const" | "let" | "var")
            ) {
                let name = rest.next().unwrap().trim_start_matches('*');
                let name = &name[..name.find(|c| !name_char(c)).unwrap_or(name.len())];
                assert!(names.contains(name), "{line}");
            }
        }
    }

    #[test]
    fn cases_do_not_fall_into_others() {
        let sources: Vec<_> = MODULES.into_iter().chain([RUNTIME.as_str()]).collect();
        let pieces: Vec<_> = sources.iter().map(|text| pieces(text)).collect();
        for name in CONVERSIONS {
            let mut found = pieces.iter().filter_map(|pieces| {
                let owner = pieces.iter().position(|p| p.names == [name])?;
                Some((pieces, owner))
            });
            let (pieces, owner) = found.next().unwrap_or_else(|| panic!("no {name}"));
            let cases: Vec<_> = pieces
                .iter()
                .filter(|p| p.owner == owner && !p.labels.is_empty())
                .collect();
            assert!(cases.len() > 4, "{name}");
            for case in &cases[..cases.len() - 1] {
                let code = case.text.lines().filter(|line| !comment(line));
                // A `finally` runs on the way out.
                let code: Vec<_> = code
                    .take_while(|line| *line != "      } finally {")
                    .collect();
                if code[0].contains("\": return ") {
                    continue;
                }
                if code.contains(&"      try {") {
                    let exits = code.iter().any(|line| line.starts_with("        return "));
                    assert!(exits, "{name}: {}", case.text);
                    continue;
                }
                // The rest of a long expression is deeper than its statement.
                let last = code
                    .iter()
                    .rev()
                    .find(|line| {
                        !line.trim().trim_matches(['}', ';']).is_empty()
                            && !line.starts_with("       ")
                    })
                    .unwrap();
                assert!(
                    ["return", "break"].iter().any(|exit| last.contains(exit)),
                    "{name}: {}",
                    case.text
                );
            }
        }
    }

    /// Whatever a guard names exists, so a renamed function is noticed.
    #[test]
    fn guards_name_what_the_runtime_has() {
        let sources = MODULES.into_iter().chain([RUNTIME.as_str()]);
        let pieces: Vec<_> = sources.flat_map(pieces).collect();
        let names: HashSet<_> = pieces.iter().flat_map(|p| &p.names).collect();
        let mut guards = 0;
        for word in pieces.iter().flat_map(|p| &p.guard) {
            guards += 1;
            assert!(
                word.starts_with(['~', '"']) || names.contains(word),
                "{word}"
            );
        }
        assert!(guards > 60);
        for name in TABLES {
            assert!(names.contains(&name), "{name}");
        }
    }

    #[test]
    fn guarded_statements_need_what_makes_their_values() {
        let all = "\
function queue() { return { queue: 1 }; }
function slow(x) { return x; }
function show(x) {
  // @with queue ~Core::
  if (x.queue) {
    x = slow(x);
  }
  // @with \"F32\"
  if (x.f32) return x
    .f32;
  // @with queue
  else if (x.other) return 2;
  return x === \"F32\";
}
";
        let shown = "function show(x) {\n  return x === \"F32\";\n}\n";
        assert_eq!(runtime(all, "show(1)"), shown);
        assert_eq!(runtime(all, "// queue()\nshow(1);"), shown);
        let core = runtime(all, "show('Core::Queue')");
        assert!(core.contains("slow(x);\n  }\n  return x ===") && core.contains("function slow"));
        assert!(!core.contains("else"));
        let float = runtime(all, "show(['F32'])");
        assert!(float.contains("return x\n    .f32;\n  return x ===") && !float.contains("slow"));
        let queue = runtime(all, "show(queue())");
        assert!(queue.contains("else if") && queue.contains("slow(x)") && !queue.contains("f32;"));
        assert!(!runtime(all, "show(queue(), 'F32')").contains("@with"));
    }

    /// `codec.mjs` after a table with `shapes`, as the emitter writes them.
    fn codecs(shapes: &str) -> String {
        let table = format!(
            "function codecNamedShape(name) {{\n  switch (name) {{\n    case \"T\": return {shapes};\n  }}\n}}\n"
        );
        format!("{}{table}{}", *RUNTIME, include_str!("codec.mjs"))
    }

    /// The shapes of a generic conversion are in the table, not in the program.
    #[test]
    fn named_shapes_keep_the_code_that_reads_them() {
        let program = "dataCodec($ctx, codecNamed(w), \"Json.encode\", [x], 0);\n\
            dataCodec($ctx, codecNamed(w), \"Json.decode\", [x], 0);\n";
        // Each shape has a case in the writer and one in the reader of JSON.
        let kinds = [
            ("{k:\"quantity\"}", "case \"quantity\":"),
            ("{k:\"custom\"}", "case \"custom\":"),
            ("{k:\"map\"}", "case \"map\":"),
            ("{k:\"tuple\"}", "case \"tuple\":"),
            ("{k:\"enumSet\"}", "case \"enumSet\":"),
            ("{k:\"enumMap\"}", "case \"enumMap\":"),
            ("{k:\"record\"}", "case \"record\":"),
            ("{k:\"variants\"}", "case \"variants\":"),
        ];
        let empty = codecs("{}");
        for (shape, _) in kinds {
            let named = runtime(&codecs(shape), program);
            // The same code as for a shape in the program.
            let direct = runtime(&empty, &format!("{program}f({shape});\n"));
            for (other, arm) in kinds {
                let count = if other == shape { 2 } else { 0 };
                assert_eq!(named.matches(arm).count(), count, "{shape}: {arm}");
                assert_eq!(direct.matches(arm).count(), count, "{shape}: {arm}");
            }
            assert!(!named.contains(GUARD));
        }
        let all = kinds.map(|(shape, _)| shape).join(", ");
        let named = runtime(&codecs(&format!("[{all}]")), program);
        for (_, arm) in kinds {
            assert_eq!(named.matches(arm).count(), 2, "{arm}");
        }
        // Only a field of a record has a default from a trait.
        for (default, kept) in [("{lit:1}", false), ("{trait:\"D\"}", true)] {
            let record = format!("{{k:\"record\",jsonDefault:[[\"a\",{default}]]}}");
            let named = runtime(&codecs(&record), program);
            assert_eq!(named.contains("if (fallback.trait !== "), kept, "{default}");
        }
        // A table that nothing reads counts for nothing.
        let table = "function codecNamedShape(name) { return {k:\"map\"}; }\n";
        let guarded =
            "function f(x) {\n  // @with ~{k:\"map\"\n  if (x) return 1;\n  return 2;\n}\n";
        let library = format!("{table}{guarded}");
        let short = "function f(x) {\n  return 2;\n}\n";
        assert_eq!(runtime(&library, "f(1)"), short);
        let long = "function f(x) {\n  if (x) return 1;\n  return 2;\n}\n";
        assert_eq!(
            runtime(&library, "f(codecNamedShape(1))"),
            format!("{table}{long}")
        );
    }

    /// A checkout on Windows can end the lines of the runtime with `\r\n`.
    #[test]
    fn a_carriage_return_changes_nothing() {
        let library = MODULES.concat() + &codecs("{k:\"record\",f:{k:\"map\"}}");
        let library = library.replace("\r\n", "\n");
        let windows = library.replace('\n', "\r\n");
        let mut sizes = vec![];
        for program in [
            "",
            "iadd(1n, 2n);",
            "fromJS([\"map\"], toJS([\"array\"], method(x, \"push\", [])));",
            "show(binary(a, '+', b)); integerMethod(x, \"abs\");",
            "dataCodec($ctx, codecNamed(w), \"Json.decode\", [x], 0);",
            "calendarOp(\"x\"); regexOp(\"x\"); digestOp(\"x\"); sparseOp(\"x\"); scienceOp(\"x\");",
        ] {
            let found = runtime(&windows, program);
            assert!(!found.replace("\r\n", "").contains(['\r', '\n']));
            let found = found.replace('\r', "");
            assert!(found == runtime(&library, program), "{program}");
            // Every bracket is closed, so no end of a `switch` is missing.
            let mut depth = 0;
            for token in code(&found) {
                depth += nesting(token);
                assert!(depth >= 0, "{program}");
            }
            assert_eq!(depth, 0, "{program}");
            sizes.push(found.len());
        }
        assert!(sizes.iter().skip(1).all(|n| *n > sizes[0]), "{sizes:?}");
    }

    #[test]
    fn declarations_name_every_binding() {
        for (source, names) in [
            ("const a = 1, b = 2;\n", "a b"),
            ("let a, b = f(1, 2), c;\n", "a b c"),
            (
                "var a = [1, 2], b = { x: 1, y: [3] }, c = (4, 5);\n",
                "a b c",
            ),
            (
                "const a = 1.5e-3,\n  // c = 3,\n  b = 2, /* d = 4, */\n  e = 5;\n",
                "a b e",
            ),
            (
                "const a = \", x = 1\", b = ', y', c = `, z ${f(`,`, { w: 1 })}, v`, d = 1;\n",
                "a b c d",
            ),
            (
                "const a = '\\'', b = /[/,\"]\\/,/g, c = x / 2, d = y / 3;\n",
                "a b c d",
            ),
            (
                "const a = (x, y) => { let z = 1, w; return x < y; }, b = 2;\n",
                "a b",
            ),
            ("const a = x => x, b = a == 1;\n", "a b"),
            (
                "const [a, b,\n  c] = f(1, 2), { d, ...e } = g;\n",
                "a b c d e",
            ),
            ("let a = 1; let b = 2, c = 3;\n", "a b c"),
            ("async function* f(a, b = 1) { const c = 1, d = 2; }\n", "f"),
            ("class A extends B { x = 1; }\n", "A"),
            ("for (let i = 0, j = 1; i < 4; i++) t.push(i);\n", ""),
        ] {
            assert_eq!(declared(source).join(" "), names, "{source}");
        }
    }

    #[test]
    fn keeps_a_declaration_for_each_of_its_names() {
        let two = "const a = 1, b = 2;\n";
        for name in ["a", "b"] {
            assert_eq!(runtime(two, name), two);
        }
        assert_eq!(runtime(two, "c"), "");
        let lines = "const a = f(1, 2), b = 2,\n  c = [3,\n    4], d = 5;\nfunction f(x, y) { return x; }\nconst z = 1;\n";
        for name in ["a", "b", "c", "d"] {
            assert_eq!(runtime(lines, name), lines.replace("const z = 1;\n", ""));
        }
        // The loop that fills a table belongs to its second name, too.
        let table = "const a = [], b = [];\nfor (let i = 0; i < 4; i++) b.push(i);\n";
        assert_eq!(runtime(table, "b"), table);
        for (name, line) in [
            ("hexValues", "const hexPairs = [], hexValues = "),
            ("FM_PIO2_1", "const FM_INV_PIO2 = "),
            ("FM_TO_INT", "const FM_INV_PIO2 = "),
            ("FM_PIO2_LO", "const FM_PIO2_HI = "),
            ("FM_INVLN2", "const FM_LN2_HI = "),
        ] {
            let kept = runtime(&RUNTIME, name);
            assert!(kept.contains(line), "{name}");
            assert!(kept.len() < 4_000, "{name} {}", kept.len());
        }
    }

    #[test]
    fn keeps_what_the_program_reaches() {
        let all = "\
// Copyright the authors.
const table = [];
for (let i = 0; i < 4; i++) table.push(i);
// Twice.
function twice(x) { return x + x; }
function lookup(i) {
  return twice(table[i]);
}
let count, limit = 1;
function fromJS(type, value) {
  switch (type[0]) {
    case \"map\": return twice(value);
    case \"set\": case \"array\":
      return lookup(value);
  }
  throw new TypeError(type);
}
";
        let kept = |program: &str| runtime(all, program);
        assert_eq!(
            kept("x.twice(1);\n// lookup"),
            "// Copyright the authors.\n"
        );
        assert_eq!(
            kept("f(...count)"),
            "// Copyright the authors.\nlet count, limit = 1;\n"
        );
        let map = kept("fromJS([\"map\"], 1)");
        assert!(map.contains("twice(x)") && !map.contains("table") && !map.contains("lookup"));
        assert!(map.contains("throw new TypeError(type);\n}\n"));
        let array = kept("fromJS([\"array\"], 1)");
        assert!(array.contains("table.push(i)") && !array.contains("\"map\""));
        assert_eq!(
            kept("fromJS(['map', 'set'])").len() + "let count, limit = 1;\n".len(),
            all.len()
        );
    }
}
