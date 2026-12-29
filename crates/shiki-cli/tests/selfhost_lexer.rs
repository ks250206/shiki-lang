//! Differential tests of the self-hosted lexer `compiler/lexer.shiki`
//! (ADR 0259, #491) against the reference lexer `shiki_syntax::lex`.
//!
//! Each test writes a driver that embeds its corpus as string literals,
//! runs it with the Shiki lexer, and compares the dump line by line with the
//! same dump built from `shiki_syntax::lex_recovering` and
//! `shiki_syntax::decode_literal`: token kinds, UTF-8 byte spans, decoded
//! literal values (also negated), and every `SHK-L001`/`SHK-L002`
//! diagnostic with its code, span and message.

use shiki_syntax::{Kind, decode_literal, lex_recovering};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[path = "selfhost/literal.rs"]
mod literal;
use literal::{describe_literal, escape};

/// The dump of `lexer.describe`, built from the reference lexer.
fn describe(source: &str) -> Vec<String> {
    let (tokens, diagnostics) = lex_recovering(source);
    let mut out = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        // ADR 0321 joins exactly two adjacent seed symbols. Trivia, ..=
        // and occurrences in strings/comments keep their seed spans.
        if token.text(source) == "."
            && let Some(eq) = tokens.peek()
            && eq.span.start == token.span.end
            && eq.text(source) == "="
        {
            out.push(format!("DotEq {} {}", token.span.start, eq.span.end));
            tokens.next();
            continue;
        }
        let mut line = format!("{:?} {} {}", token.kind, token.span.start, token.span.end);
        if matches!(
            token.kind,
            Kind::Int | Kind::Float | Kind::String | Kind::Char
        ) {
            line += &format!(
                " = {} | {}",
                describe_literal(decode_literal(token, source, false)),
                describe_literal(decode_literal(token, source, true))
            );
        }
        out.push(line);
    }
    for d in diagnostics {
        out.push(format!(
            "! {} {} {} {}",
            d.code,
            d.span.start,
            d.span.end,
            escape(&d.message)
        ));
    }
    out
}

/// A Shiki string literal holding exactly `text`.
fn shiki_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        if (' '..='~').contains(&c) && c != '\\' && c != '"' {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        }
    }
    out.push('"');
    out
}

/// The self-hosted lexer and the module that it imports.
fn lexer_copy() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["lexer.shiki", "origin.shiki"] {
        std::fs::copy(root().join("compiler").join(name), dir.path().join(name)).unwrap();
    }
    dir
}

/// A directory with the self-hosted lexer and a driver dumping `cases`.
fn driver(cases: &[(String, String)]) -> tempfile::TempDir {
    let dir = lexer_copy();
    let mut main = String::from(
        "module main\nimport lexer\n\nfn main() effects { Console } {\n  let cases: Array[String] = [\n",
    );
    for (_, text) in cases {
        main.push_str(&format!("    {},\n", shiki_string(text)));
    }
    main.push_str(
        "  ]\n  for (i, text) in cases.iter().enumerate() {\n    println(\"# \" + i.to_string())\n    \
         for line in lexer.describe(text) {\n      println(line)\n    }\n  }\n}\n",
    );
    std::fs::write(dir.path().join("main.shiki"), main).unwrap();
    dir
}

fn expected(cases: &[(String, String)]) -> String {
    let mut out = String::new();
    for (i, (_, text)) in cases.iter().enumerate() {
        out.push_str(&format!("# {i}\n"));
        for line in describe(text) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

fn shiki(args: &[&str]) -> String {
    shiki_with_stdin(args, None)
}

fn shiki_with_stdin(args: &[&str], stdin: Option<&str>) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(root())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(text) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "shiki {args:?} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Report the first case whose dumps differ, with both dumps of it.
fn assert_same(cases: &[(String, String)], actual: &str, target: &str) {
    let expected = expected(cases);
    if actual == expected {
        return;
    }
    let split = |dump: &str| -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        for line in dump.lines() {
            if line.starts_with("# ") {
                parts.push(String::new());
            } else if let Some(last) = parts.last_mut() {
                last.push_str(line);
                last.push('\n');
            }
        }
        parts
    };
    let (want, got) = (split(&expected), split(actual));
    for (i, (name, _)) in cases.iter().enumerate() {
        let w = want.get(i).cloned().unwrap_or_default();
        let g = got.get(i).cloned().unwrap_or_default();
        if w != g {
            let first = w
                .lines()
                .zip(g.lines())
                .position(|(a, b)| a != b)
                .unwrap_or(w.lines().count().min(g.lines().count()));
            panic!(
                "{target}: self-hosted lexer differs on case {name:?} at line {first}\n\
                 --- shiki_syntax\n{}\n--- compiler/lexer.shiki\n{}",
                w.lines()
                    .skip(first.saturating_sub(2))
                    .take(6)
                    .collect::<Vec<_>>()
                    .join("\n"),
                g.lines()
                    .skip(first.saturating_sub(2))
                    .take(6)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
    }
    panic!("{target}: dumps differ outside every case");
}

fn check(cases: &[(String, String)]) {
    let dir = driver(cases);
    let main = dir.path().join("main.shiki");
    let actual = shiki(&["run", main.to_str().unwrap()]);
    assert_same(cases, &actual, "interpreter");
}

fn named(cases: &[&str]) -> Vec<(String, String)> {
    cases
        .iter()
        .map(|text| (text.escape_debug().to_string(), (*text).to_owned()))
        .collect()
}

fn files(paths: impl IntoIterator<Item = PathBuf>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path
                .strip_prefix(root())
                .unwrap_or(&path)
                .display()
                .to_string();
            (name, text)
        })
        .collect();
    out.sort();
    out
}

fn shiki_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            shiki_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "shiki") {
            out.push(path);
        }
    }
}

const LINE_ENDINGS: &[&str] = &[
    "",
    "\u{feff}",
    "\u{feff}let x = 1\n",
    "\u{feff}let x = 1\r\nlet y = 2\r\n",
    "a\r\nb\rc\n\r\n\n\r",
    "x // trailing comment without newline",
    "// only a comment",
    "x // comment\r\ny",
    "/// doc comment\nfn f() {}\n",
    "\u{feff}\u{feff}x",
    "a \u{feff} b",
    " \t \t\u{b}\u{c}\u{85}\u{a0}\u{2028}\u{2029}\u{3000}x",
];

const UNICODE: &[&str] = &[
    "let 識別子 = \"式\\r\\n日本語\"",
    "\"式\r\n日本語\"",
    "\"e\u{0301}\" e\u{0301}x",
    "'🍎' '式' 'é'",
    "\"👩\u{200d}💻a🧪日本語\"",
    "café_ñ αβγ Ωmega straße ﬁ",
    "𝑥 = 𝔘 + ℕ",
    "x\u{200c}y a\u{200d}b",
    "١٢٣ ٣x x٣",
    "🍎",
    "a🍎b",
    "'外側: loop { break '外側 }",
    "'_x '_ 'a 'ab' 'é",
    "\u{1f600}\u{e0001}",
    "名前.0.1 t.0.1e5 x.12abc",
];

const TOKENS: &[&str] = &[
    "as assert assume async await axiom break const continue decreases effects else ensures \
     enum false fn for ghost if impl import in invariant lemma let loop match modifies module \
     mut newtype null pub requires return struct theorem trait true type where while",
    "local is in errdefer use comptime defer generator affine yield self Self _",
    ". ? [ ( ** * / % + - << >> & ^ | < <= > >= == != && || ..< ..= ==> |>",
    "?. ?? |> .. ..= ..< .5 a.b a..b a...b",
    "x < -1 x<-1 a<-b -> => = == === !== != ! !!",
    "<<= >>= += -= *= /= %= &= |= ^= **= ~x @attr :: : ; , { } [ ] ( )",
    "a&&b||c a&b|c a^b ~a a<<b>>c",
    "# $ ` \\ \u{7f} \u{0}",
    "0 1 42 1_000 0x1F 0xff_ff 0b1010 0b_1 0o17 0o8 0x 0b 0o 1__0 1_ _1",
    "3.14 1e10 1E10 1e+10 1e-10 1.5e3 1.5E-3 1_0.5_0 1e 1.5e 1e+ 1.e5 1.foo 2.0.0",
    "1.0f16 1.0bf16 1.0f32 1.0f64 1e5f32 70000.0f16 1e39f32 1e400 1e309 4e-320 1f32 1x",
    "127i8 128i8 255u8 256u8 0xffu8 0x100u8 -0u8 1i16 1i32 1i64 1i128 1u16 1u32 1u64 1u128",
    "9223372036854775807 9223372036854775808 18446744073709551615u64 18446744073709551616u64",
    "170141183460469231731687303715884105727i128 170141183460469231731687303715884105728i128",
    "340282366920938463463374607431768211455u128 340282366920938463463374607431768211456u128",
    "0xffffffffffffffff 0x7fffffffffffffff 0x8000000000000000 0b2 0o9 0xg 0xFFi8 1_u8 1u8_",
    "\"\" \"a\" \"\\n\\r\\t\\0\\\\\\\"\\'\" \"\\u{41}\\u{1F34E}\\u{10FFFF}\" '\\n' '\\'' '\\\\'",
    "r\"raw \\n\" r#\"has \"quotes\"\"# r##\"#\"##\" r\"\" r#\"\"# r",
    "r\"\"\"\n  multi\n    raw\n  \"\"\" r#\"\"\"x\"\"\"#",
    "\"\"\"\n    indented\n      more\n\n    \"\"\" \"\"\"  single line \"\"\" \"\"\"a\\\"\"\"b\"\"\"",
    "\"\"\"\r\n  crlf\r\n  body\r\n  \"\"\" \"\"\"\n\t tab\n\t \"\"\" \"\"\"\n  \\u{1F34E}\n\"\"\"",
    "/* block */ x /* nested /* inner */ still */ y /**/ z /*/ */ w",
    "/* 日本語 🍎 */ a /* a\r\nb */ b",
];

const ERRORS: &[&str] = &[
    "\"unterminated",
    "\"newline\nx",
    "\"newline\r\nx",
    "'\n",
    "'",
    "\"",
    "\"\"\"never closed",
    "\"\"\"ends with escape \\\"\"\"",
    "r\"raw\nnewline\"",
    "r\"raw unterminated",
    "r#\"raw needs hash\"",
    "r\"\"\"multi raw unterminated\n",
    "r##\"two\nlines",
    "/* unterminated",
    "/* nested /* unterminated */",
    "/*",
    "/*/",
    "x /* 🍎",
    // One escape per case: `\"` would close no string and desync the rest.
    "\"\\q\"",
    "\"\\\"",
    "\"\\u{}\"",
    "\"\\u{110000}\"",
    "\"\\u{D800}\"",
    "\"\\u{10FFFF}\\u{0}\"",
    "\"\\u{1234567}\"",
    "\"\\u{0000041}\"",
    "\"\\u12\"",
    "\"\\u\"",
    "\"\\u{12\"",
    "\"\\u{zz}\"",
    // Escapes of a newline and of NUL: the message must stay on one line.
    "\"\"\"\n\\\na\n\"\"\"",
    "\"\\\0\"",
    // A ` | ` inside a literal must not look like the dump's delimiter.
    "\" | \" \"a|b\\q\"",
    "\"\"\"\n  \\q\n  \"\"\"",
    "'' 'ab' '🍎🍎' 'e\u{0301}' '\\q' '\\u{zz}'",
    "\"\\x41\" \"\\a\" \"\\u{FFFF}\" '\\u{0}'",
    "§ ¶ € ` $ # 🍎 \u{feff} \u{200b}",
    "let x = \"ok\" # \"bad\n",
    "1__2 0x_ 0b12 0o78 0xz 1_000_ 9999999999999999999999 0b",
    "1e999 1.0e39f32 65520.0f16 3.4e38bf16 1e+f32",
    "\u{0}\u{1}\u{1b}",
];

#[test]
fn line_endings_bom_and_comments() {
    check(&named(LINE_ENDINGS));
}

#[test]
fn multilingual_and_unicode() {
    check(&named(UNICODE));
}

#[test]
fn every_token_and_literal_form() {
    let mut cases = named(TOKENS);
    // A raw string takes at most 255 `#`; with 256 the `r` is an identifier.
    for hashes in [255, 256] {
        let fence = "#".repeat(hashes);
        cases.push((
            format!("r with {hashes} hashes"),
            format!("r{fence}\"x\"{fence}"),
        ));
    }
    check(&cases);
}

#[test]
fn lexical_errors_and_invalid_literals() {
    check(&named(ERRORS));
}

/// Short inputs drawn from the characters every lexer rule looks at, by a
/// fixed linear congruential generator so that failures reproduce.
fn random_cases(count: usize, seed: u64) -> Vec<(String, String)> {
    // Single characters (quotes twice, to close literals more often) and
    // multi-character pieces that start or end the longer rules.
    const CHARS: &str =
        "\"\"''r#\\/*\n\r \t019xboeE._+-=<>|&?:!au{}fi64328\u{1f34e}式é\u{301}\u{feff}\u{3000}§";
    const PIECES: &[&str] = &["\"\"\"", "/*", "*/", "//", "0x", "1e", "u8", "f32"];
    let alphabet: Vec<String> = CHARS
        .chars()
        .map(String::from)
        .chain(PIECES.iter().map(|p| (*p).to_owned()))
        .collect();
    let mut state = seed;
    let mut next = |bound: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) as usize) % bound
    };
    (0..count)
        .map(|i| {
            let len = next(24);
            let mut text: String = (0..len)
                .map(|_| alphabet[next(alphabet.len())].as_str())
                .collect();
            // The seed has no interpolation mode. Keep the same random
            // input lengths and quote boundaries for the shared grammar.
            for at in interpolations(&text) {
                text.replace_range(at..at + 1, "g");
            }
            (format!("random #{i}: {}", text.escape_debug()), text)
        })
        .collect()
}

#[test]
fn random_inputs_match() {
    check(&random_cases(1500, 0x5348_4b49));
}

#[test]
fn phase_8_lexical_boundaries() {
    check(&named(&["xs.=push(1)", ". = ..= .=", r#"".=" /* .= */"#]));
    // The Stage 2-only segments have no corresponding seed token.
    let dir = driver(&named(&[r#"f"é{x}""#, r#"f"""#, r#"f"é"#]));
    let main = dir.path().join("main.shiki");
    let actual = shiki(&["run", main.to_str().unwrap()]);
    assert_eq!(
        actual,
        "# 0\nFStart 0 5\nIdent 5 6\nFEnd 6 8\nEof 8 8\n\
         # 1\nFPlain 0 3\nEof 3 3\n\
         # 2\nEof 1 1\n! SHK-P001 0 4 unterminated interpolated string\n"
    );
}

#[test]
fn compiler_lexes_itself() {
    let mut paths = Vec::new();
    shiki_files(&root().join("compiler"), &mut paths);
    check(&files(paths));
}

/// Where the seed, which has no interpolation, reads `f"` as a name and a text.
fn interpolations(text: &str) -> Vec<usize> {
    if !text.contains("f\"") {
        return vec![];
    }
    let tokens = lex_recovering(text).0;
    let found = tokens
        .iter()
        .filter(|t| t.text(text) == "f" && text[t.span.end..].starts_with('"'));
    found.map(|t| t.span.start).collect()
}

#[test]
fn remaining_repository_sources_match() {
    let mut paths = Vec::new();
    for dir in [
        "benchmarks",
        "crates",
        "scripts",
        "tests/compile-fail",
        "tests/proof",
    ] {
        shiki_files(&root().join(dir), &mut paths);
    }
    let mut cases = files(paths);
    cases.retain(|(_, text)| interpolations(text).is_empty());
    check(&cases);
}

#[test]
fn examples_match() {
    let mut paths = Vec::new();
    shiki_files(&root().join("examples"), &mut paths);
    check(&files(paths));
}

#[test]
fn conformance_programs_match() {
    let mut paths = Vec::new();
    shiki_files(&root().join("tests/conformance"), &mut paths);
    let cases = files(paths);
    assert!(
        cases
            .iter()
            .any(|(name, _)| name.ends_with("phase0-ergonomics.shiki"))
    );
    check(&cases);
}

/// The repository's own driver typechecks, the lexer's `@test`s pass, and
/// `shiki run compiler/main.shiki --stdin` prints the reference dump.
#[test]
fn repository_driver_and_unit_tests() {
    shiki(&["check", "compiler/main.shiki"]);
    shiki(&["test", "compiler/lexer.shiki"]);
    let source = std::fs::read_to_string(root().join("examples/hello.shiki")).unwrap();
    let actual = shiki_with_stdin(&["run", "compiler/main.shiki", "--stdin"], Some(&source));
    let mut expected = String::new();
    for line in describe(&source) {
        expected += &line;
        expected.push('\n');
    }
    assert_eq!(actual, expected);
}

#[test]
fn reserved_words_and_operators_match() {
    let dir = lexer_copy();
    let main = dir.path().join("main.shiki");
    std::fs::write(
        &main,
        "module main\nimport lexer\n\nfn main() effects { Console } {\n  \
         for word in lexer.RESERVED {\n    println(word)\n  }\n  println(\"--\")\n  \
         for (op, power) in lexer.operators() {\n    println(op + \" \" + power.to_string())\n  }\n}\n",
    )
    .unwrap();
    let mut expected = String::new();
    for word in shiki_syntax::RESERVED {
        expected += &format!("{word}\n");
    }
    expected += "--\n";
    for (op, power) in shiki_syntax::OPERATORS {
        expected += &format!("{op} {power}\n");
    }
    assert_eq!(shiki(&["run", main.to_str().unwrap()]), expected);
}

/// The hand-written corpus on the native, JavaScript and WASM targets
/// gives the interpreter's dump (`--ignored`: it needs rustc, Node and the
/// wasm32-wasip1 target, like `tests/backends.rs`).
#[test]
#[ignore]
fn targets_agree_with_the_reference_lexer() {
    let mut cases = named(LINE_ENDINGS);
    cases.extend(named(UNICODE));
    cases.extend(named(TOKENS));
    cases.extend(named(ERRORS));
    let mut paths = Vec::new();
    shiki_files(&root().join("compiler"), &mut paths);
    cases.extend(files(paths));
    let compare = |batch: &[(String, String)], target: &str| {
        let dir = driver(batch);
        let main = dir.path().join("main.shiki");
        let actual = shiki(&["run", main.to_str().unwrap(), "--target", target]);
        assert_same(batch, &actual, target);
    };

    // Wasm limits captured closures per instance (ADR 0283). Keep each
    // file intact for byte spans and start a fresh instance for each batch.
    let mut batches = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (i, (_, text)) in cases.iter().enumerate() {
        if i > start && bytes + text.len() > 384 * 1024 {
            batches.push(&cases[start..i]);
            start = i;
            bytes = 0;
        }
        bytes += text.len();
    }
    batches.push(&cases[start..]);
    std::thread::scope(|scope| {
        scope.spawn(|| compare(&cases, "native"));
        scope.spawn(|| compare(&cases, "js"));
        for worker in 0..4 {
            let batches = &batches;
            scope.spawn(move || {
                for batch in batches.iter().skip(worker).step_by(4) {
                    compare(batch, "wasm");
                }
            });
        }
    });
}
