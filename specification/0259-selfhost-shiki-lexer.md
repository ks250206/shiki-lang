# 0259 — Self-Hosted Shiki Lexer (`compiler/lexer.shiki`)

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#491](https://github.com/ks250206/shiki-lang/issues/491) (Epic [#455](https://github.com/ks250206/shiki-lang/issues/455), Phase 5.1)

## Context

Epic #455 moves the compiler into Shiki one stage at a time, and the
lexer comes first. The Rust lexer (`crates/shiki-syntax/src/lexer.rs`)
stays the reference. A self-hosted stage is only useful if it gives the
same results byte for byte, so every later stage (#492 parser and
formatter, #493 IR) can be checked against the Rust compiler the same way.

The Rust lexer produces the token kinds `Trivia`, `Newline`, `Ident`,
`Int`, `Float`, `String`, `Char`, `Label`, `Symbol` and `Eof`. Spans are
`start..end` UTF-8 byte offsets. It reports `SHK-L001` for unterminated
literals, raw strings, multiline strings and block comments, for newlines
in single-line literals, and for unexpected characters. When the parser
recovers, lexing continues after each error. Literal values (escapes,
multiline dedent, raw text, radix and width suffixes, `_` separators,
range checks, narrow float rounding) are decoded later by
`lexer::literal`, which reports `SHK-L002`. Keywords are not a lexical
category: `RESERVED` and the contextual words (`local`, `is`, `errdefer`,
`use`, `comptime`) are all `Ident` tokens, and the parser looks them up.
ADRs 0252–0256 left `RESERVED` and `OPERATORS` unchanged from Edition 2026.

## Decision

1. **Layout.** The self-hosted compiler lives in `compiler/` at the
   repository root, as ordinary Shiki modules that check and run without
   a `shiki.toml`:
   - `compiler/lexer.shiki` (`module lexer`): the lexer, the literal
     decoder, `RESERVED`/`is_reserved`, `operators()` and the
     differential dump `describe`.
   - `compiler/unicode.shiki` (`module unicode`): `is_xid_start` and
     `is_xid_continue`, backed by range tables generated from the
     `unicode-ident` crate that `shiki_syntax` uses.
   - `compiler/main.shiki` (`module main`): the driver.
     `shiki run compiler/main.shiki --stdin < file.shiki` prints the dump
     of the standard input. Later stages add `parser.shiki`,
     `format.shiki` and `ir.shiki` next to these files and extend the
     driver.
2. **Representation.** `Token { kind, start, end, first, last }` keeps
   the Rust byte span (`start`, `end`) and the same bounds in Unicode
   scalar values (`first`, `last`), because Shiki indexes a `String` by
   scalar value. The lexer works on `source.chars()` and keeps a table of
   the byte offset of each scalar value, so byte spans are exact for BOM,
   CRLF, combining marks, astral characters and ZWJ sequences.
   `Diagnostic { code, start, end, message }` has the same code, byte
   span and message as `shiki_syntax::Diagnostic`. `decode(source, token,
   negative)` returns `Literal` (`Int`, `Fixed(name, decimal)`, `Float`,
   `Narrow(name, value)`, `Text`, `Character`) or the `SHK-L002`
   diagnostic. Integer range checks use a `U128` magnitude, so `I128`
   and `U128` limits are exact. Narrow floats use the language's own
   `to_f16`/`to_bf16`/`to_f32`.
3. **Reference hooks.** `shiki_syntax` now also exports
   `lex_recovering(source) -> (Vec<Token>, Vec<Diagnostic>)`, which runs
   the parser's recovering mode, and `decode_literal(token, source,
   negative)`, which wraps the parser's literal decoder. Neither changes
   how existing callers behave.
4. **Differential corpus.** `crates/shiki-cli/tests/selfhost_lexer.rs`
   writes a driver that embeds each corpus as `\u{...}`-escaped string
   literals, runs it, and compares the output with a dump built from
   `lex_recovering` and `decode_literal`. Each token line holds the kind,
   the byte span, and for literals the decoded value both as written and
   negated. Each diagnostic line holds the code, the span and the message.
   The corpus covers:
   - BOM, CRLF, lone CR, empty input, BOM-only input, a second BOM, and a
     comment at end of file without a newline.
   - Unicode whitespace classes.
   - Japanese identifiers and strings, combining marks, ZWJ/ZWNJ, astral
     identifiers and emoji, and digits that are XID_Continue but not
     XID_Start.
   - Every reserved and contextual word and every operator spelling,
     including `?.`, `??`, `|>`, `..=`, `..<`, `x<-1` and the compound
     assignments.
   - Every radix, width and float suffix at and past its limits, every
     escape, raw strings with 0, 255 and 256 `#`, multiline and raw
     multiline strings with LF and CRLF, and nested block comments.
   - Every `SHK-L001`/`SHK-L002` path.
   - 1500 inputs from a fixed-seed generator over the characters the
     lexer rules look at.
   - The files of `compiler/`, every `.shiki` file under `examples/`, and
     every file under `tests/conformance/` (including
     `phase0-ergonomics.shiki`).

   A second test checks that `RESERVED` and `operators()` equal
   `shiki_syntax::RESERVED` and `OPERATORS`. The ignored test
   `targets_agree_with_the_reference_lexer` runs the hand-written corpus
   and the self-lexing corpus on the native, JavaScript and WASM targets.
   `crates/shiki-syntax/tests/selfhost_unicode.rs` fails when
   `compiler/unicode.shiki` falls behind `unicode-ident`. To regenerate
   it, run
   `SHIKI_BLESS=1 cargo test -p shiki-syntax --test selfhost_unicode`.

## Verification

- `cargo test -p shiki-cli --test selfhost_lexer`: 9 tests on the
  interpreter, about 10 s in a debug build. Token, span, literal and
  diagnostic dumps are identical for every case.
- `cargo test -p shiki-cli --test selfhost_lexer -- --ignored`: the same
  dumps on the native, JavaScript and WASM targets.
- `shiki test compiler/lexer.shiki`: 4 unit tests (byte spans,
  longest-match operators, error recovery, literal decoding).
- Mutation checks made the suite fail: a 7-digit `\u{...}` limit, a
  256-`#` raw string limit, no positional-field mode after `.`, and a
  missing `**`.

## Consequences

- #492 and #493 can build on `lexer.lex` and compare their output with
  the Rust compiler in the same way.
- A change to `lexer.rs` that is not mirrored in `compiler/lexer.shiki`
  fails `cargo test --workspace`. So does a Unicode update that is not
  regenerated.
- Language gaps found by the port are follow-up candidates, not blockers:
  - There is no `XID_Start`/`XID_Continue` predicate on `Char`, so the
    tables are generated.
  - There is no byte-offset view of a `String`, so offsets are computed
    from `utf8_len`.
  - `match` has no or-patterns for characters, so `if` chains are used.
- Rust's `Token::identifier` NFC-normalizes non-ASCII identifiers; the
  dump compares spans, not identifier text, so `compiler/lexer.shiki` does
  not normalize yet. Normalization is tracked under #514 / #492.
- Dump fields escape `\`, `|` and every non-printable scalar (diagnostic
  messages included), so each token or diagnostic stays on one line and
  ` | ` only ever separates the positive and negated values.
