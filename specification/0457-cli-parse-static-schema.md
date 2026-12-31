# ADR 0457 — Static schemas for typed std.cli.parse on Native, WASI and JavaScript

**Accepted · v0.14.0 · [#829](https://github.com/ks250206/shiki-lang/issues/829) · [#818, decision 3](https://github.com/ks250206/shiki-lang/issues/818)**

Phase 1 recorded the design against `4035eef4`. Phase 2 implements the accepted decision.
The [interpreter tests](../crates/shiki-cli/tests/cli_tools.rs) define the reference
behavior. Native AOT, WASI Preview 1, WASI 0.2 commands and Node must produce
the same typed values, exit status and choice of output stream. Help layout
and completion script bytes may differ. Wasm-GC must reject the call with
`SHK-B001` at compile time because it has no `Cli.args`.

Stage 2 derives finite data from checked types. The bundled `std.cli` parses
argv, validates runtime values and renders help, usage and completions in
Shiki. Backends materialize ordinary typed records and variants from the
result. There is no runtime type discovery, target-specific argument grammar,
new host parse operation or new dependency. This supersedes the typed parse
exclusions in [ADR 0209](0209-native-cli-and-environment.md),
[ADR 0349](0349-host-provider-abi-v2.md) and
[ADR 0368](0368-native-aot-default-no-fallback.md) for these commands.

## Public surface and reference implementation

The entire [bundled module](../crates/shiki-syntax/std/cli.shiki) at this revision
has eleven free functions and two methods. All retain their current lowering.

| API | Meaning |
| --- | --- |
| `args()`, `read_line()` | Await the corresponding `Cli` task. Return `Result[Array[String], String]` and `Result[Option[String], String]` respectively. |
| `stderr(text)`, `progress(done, total, label)` | Await the corresponding `Cli` task and return `Result[Unit, String]`. |
| `is_terminal(stream)`, `color(text, color)` | Same delegation with `Bool` and `String` success values. |
| `exit(code)` | Await `Cli.exit`, nominal result `Unit`. All seven wrappers require `Async, Console`. |
| `parse_flags(argv, value_keys)` | Pure, dynamic `Result[ParsedFlags, String]`. The public fields are `flags: Array[String]`, `options: Array[(String, String)]` and `positionals: Array[String]`. It takes a short token as one key, accepts unknown keys and neither exits nor consults a schema. |
| `has_flag(parsed, name)`, `option_value(parsed, name)` | Pure flag membership and last option value as `Option[String]`. `ParsedFlags.has_flag(name)` and `ParsedFlags.option(name)` delegate to these. |
| `format_table(headers, rows)` | Pure display-width formatting, returns `Result[String, String]`. |

`parse` is an additional intrinsic export. There are no `parse_args`,
`parse_from`, `help`, `version` or `completions` functions. The latter three
are parser actions. Do not add a source declaration that shadows the intrinsic.
Retain the independent availability of the ordinary functions on each target.
In particular, importing the module or using `parse_flags` alone never pulls
in a Console or Environment requirement.

* [Rust linking](../crates/shiki-syntax/src/link.rs) recognizes `parse` on the
  actual bundled `std.cli`, including an alias and a nonzero package ID. Match
  the resolved value identity, including the host spelling `Cli.parse`.
  A lookalike module, a user function called `parse`, `String.parse[T]` and
  a `Parse` implementation receive no special treatment.
  The frozen linker exposes the intrinsic through qualified lookup only.
  A selective import such as `import std.cli.{parse}` fails with `SHK-N001`. Use
  `import std.cli as cli` and `cli.parse()` instead.
* Use zero value arguments and zero or one type argument. Both
  `let a: Args = (await cli.parse())?` and `await cli.parse[Args]()?`
  await a task producing `Result[Args, String]`. Preserve postfix `?`,
  enclosing task expressions and the caller's source span. Apply normal
  arity/type checks (`SHK-T002` for extra type arguments), require Console
  and the normal async context, infer a fresh result variable if omitted,
  and resolve it after unification. An unresolved or nonconcrete schema
  fails before running. Missing effects are `SHK-E001`.
* Keep the existing interpreter. [Checking](../crates/shiki-interpreter/src/check.rs)
  derives a [Command](../crates/shiki-interpreter/src/cli.rs) per call span,
  [task evaluation](../crates/shiki-interpreter/src/eval/tasks.rs) invokes
  [the clap bridge](../crates/shiki-interpreter/src/host/cli.rs), and
  [the CLI](../crates/shiki-cli/src/main.rs) renders `CliOutcome::Usage` or
  returns `CliOutcome::Exit`. This preserves exact snapshots, structured
  diagnostics and an independent oracle. Switching it to the shared parser
  would remove a second grammar but lose that oracle, require a second path
  from checked Rust types into Shiki and risk changing deployed output.
  Lock drift down with the differential suite below, including on clap upgrades.
  No shipped compiled command embeds clap or calls the interpreter.

## Derivation and validation

### Source metadata

This checkout's Rust parser lives in `shiki-syntax`. Its
[parser](../crates/shiki-syntax/src/parser.rs) already copies
`documentation_at(doc_pos)` to `Struct.cli.about` and `documentation()`
to `ArgAttrs.help`, even for unannotated fields with docs. See
[the parser fixtures](../crates/shiki-syntax/tests/parser.rs). The missing
data is in the self-hosted [AST](../compiler/ast.shiki). `Struct` and
`Field` carry `attributes`. [prefix](../compiler/parser.shiki) saves
`Attribute.name/span/arguments`, but `words` drops commas and newlines,
`options` is for derive metadata and `option_error` does not check CLI keys.

In Stage 2 validate the original token range inside each attribute at parse
time, before discarding separators. Decode strings once with the lexer in
attribute mode. Capture help at the first token of the entire declaration
prefix (before visibility and attributes) from the original
[lexer](../compiler/lexer.shiki) token stream. Walk backwards over indentation,
BOM and one newline per line, collecting only adjacent full-line `///`
comments. Strip three slashes, trim each line, reverse and join with one
space. A blank line, ordinary comment, intervening code or trailing inline
comment breaks adjacency. Preserve UTF-8 and handle CRLF. No search inside
string literals. Store the text and normalized options in a module-local
side table keyed by original declaration kind and name byte span. Carry
origins through rewrites, recover this table on cached parses from the
original source and look up imported declarations in their defining file.
No new `@arg(help = ...)` syntax. Subcommand descriptions come from payload
structs, never enum variant docs or the selector field.

### Accepted schema

Match `Command::derive/record` and `Field::required/flag`. Syntax failures
including unknown keys, repeated annotations/keys, malformed lists, wrong
placement and non-string assignments are `SHK-P001` even for unused types.
Validate semantics at each parse request, including unselected children
and defaults, before argv, help or policy lookup. Use `SHK-T011` at the
offending field or call and preserve ordinary visibility errors (`SHK-N004`).

* One `@command(...)` on a struct accepts only `name = "..."` and
  `version = "..."`. An absent name uses the local type name in kebab case.
  Replace underscores with hyphens, insert a hyphen before each ASCII
  uppercase letter except initially or after a hyphen, and lowercase ASCII.
  Strip module and enum qualification before this transform. A safe name
  matches `[A-Za-z0-9_][A-Za-z0-9_-]*`. Check the name even on a payload
  struct whose dispatch name will be replaced. An explicit version is
  nonempty and contains no control characters. Only the root defaults
  to the Shiki package version used to build the compiler (the interpreter's
  `CARGO_PKG_VERSION`, available via `\0version`), never the app manifest.
  A standalone compiler without this service must receive that same version
  in its build inputs. Never guess from a path or inspect the guest's env.
* Require a plain nongeneric, non-affine, unguarded struct with accessible
  fields. Exclude linear resources and invariant constructors. Use resolved
  field types and declaration order. Field keys must be safe ASCII names.
  Recursion starts at depth 0. Reject record depth above 16, entry with
  exhausted budget, or underflow of a shared 1,024 counter decremented for
  every field and every subcommand variant, including repeated expansions
  of the same payload. Unit alternatives consume one variant and no record
  recursion. Value-enum choices do not debit that counter.
* One `@arg(...)` per struct field accepts string assignments `short`,
  `long`, `default`, `env` and bare `positional`, `count`, `subcommand`.
  Ordinary fields without either spelling acquire `--` plus the kebab key.
  A short-only option stays short-only. Short names are single ASCII
  letters. Long names and env keys use the safe-name rule. Names are
  case-sensitive and unique per command within each flag namespace.
  Reserve `h`, `V`, `help`, `version` and `completions` at every depth.
  Env keys can be shared. A struct initializer `= expr`, serde, JSON and
  CSV defaults never supply CLI values ([ADR 0111](0111-struct-default-field-values.md)).
* A positional has no short, long or count. Required positionals precede
  optional ones and an array ends the positional sequence. A scalar is
  required exactly when it has no wrapper, flag action, count, env or
  default. Thus an env-backed scalar can still fail after a granted miss.
  `count` accepts only a plain non-positional `Int` without env or default.
* `subcommand` occurs alone on at most one field per record. Accept `E` or
  `Option[E]`. Each variant is nullary or has exactly one eligible record
  payload. Its unique safe kebab name overrides the child's name. Dispatch
  uses this spelling, construction uses the resolved tag. Child versions
  require explicit annotation. Recurse on payloads and OR the Environment
  requirement across the whole tree. A missing required selector is usage,
  an omitted optional one produces `None`.

| Scalar after removing at most one `Option` or `Array` | Conversion and special cases |
| --- | --- |
| `String` | Exact text, including empty string and spaces. No trimming or splitting. |
| `Int` | Signed decimal `[+-]?[0-9]+` in `[-2^63, 2^63-1]`. Reject fractions, separators and overflow with `expected Int`. Use checked accumulation including the minimum value and exact integer operations on JS. |
| `F64` | Rust finite binary64 conversion. Optional sign, decimal mantissa with at least one digit, optional dot and optional `[eE][+-]?[0-9]+` exponent. Preserve signed zero. Reject whitespace, NaN, infinity and overflow with `expected finite F64`. `Float` is no additional scalar. |
| `Bool` | A positional or fallback accepts exactly `true` or `false`, otherwise `expected true or false`. A named occurrence means true and consumes no value. |
| Value enum | Nonempty, nongeneric, non-affine, safe local variant names, no payloads. Match case-sensitive written names in declaration order, never kebab-case them. Keep the owner for construction, so `Scale@V` and `Probe@V` both display `V`. |

Reject nested wrappers, other records as ordinary values, tuples, maps,
other numeric types and custom parsers. No `value_parser`, aliases, conflict
groups or general `Parse` dispatch. Validate each literal default by the
same conversion at compile time. A fallback contributes exactly one scalar,
including `Some(x)` or `[x]`. With no fallback, an absent option gives `None`,
an absent array `[]`, a plain named Bool `false` and a count `0`. Named
`Option[Bool]` gives `Some(true)` on presence. Named `Array[Bool]` gives
one `true` per occurrence. Both count actions saturate at 255 (clap `u8`).

## Static representation and execution

After [resolution](../compiler/resolve.shiki) and [inference](../compiler/infer.shiki),
use `Record.source/fields/home`, `EnumInfo.source/tags/home` and
`Variant.owner/tag/fields`. Intern a plan per resolved root type in a
compilation unit after checking accessibility and effects at **each** use.
Index requests by module, original call span and closed type, so copies
and distinct instantiations cannot borrow another call's layout. Keep
diagnostic location separate from the shared data.

### Schema v1

Emit two immutable literal arrays `words: Array[Int]` and
`text: Array[String]`. The following rows define the entire private format.
All references are zero-based indices within the indicated table. `-1` means
absent and is distinct from a string index for `""`. Bools are 0 or 1.
Allocate command IDs in preorder, root 0. Concatenate the sections below
with no padding. Reserve a parent's contiguous slices before descending.
Within each slice retain declaration order. Append strings in final row
order, left to right, one entry per present string reference. This stable
format needs no dictionary, delimiter escaping or arbitrary text as code.

| Section | Width | Columns in order |
| --- | ---: | --- |
| Header | 5 | `1, commandCount, fieldCount, edgeCount, choiceCount` |
| Command | 9 | `nameText, versionText?, aboutText, firstField, nFields, firstEdge, nEdges, selectorOrdinal?, selectorOptional` |
| Field | 11 | `ordinal, keyText, shortText?, longText?, scalar, wrapper, action, defaultText?, envText?, helpText, choiceStart` |
| Edge | 2 | `variantOrdinal, childCommand` including an empty command for a unit child |
| Choice | 2 | `localNameText, variantOrdinal` |

Ordinals refer to the original struct/enum, including the selector at its
written position. Field rows exclude selectors. Each choice run starts at
`choiceStart` and ends at the next nonnegative start or `choiceCount`.
Use `-1` for non-enums. The selector is absent for zero edges, with
`selectorOptional = 0`. Empty slices start at the current section count.
`scalar` codes 0–4 mean String, Int, F64, Bool, choice. `wrapper` codes
0–2 mean plain, Option, Array. `action` codes 0–4 mean positional,
named value, SetTrue, count Int, count Bool array. Requiredness, repetition,
metavars and builtin actions follow from these columns. For example
`@arg(short = "v", count) verbose: Int` at ordinal 3 with string indices
7, 8 and 9 for key, short and empty help yields
`[3,7,8,-1,1,0,3,-1,-1,9,-1]`. Reject malformed compiler data (version,
checked length arithmetic, refs, ranges, ordinals and tree shape) as a
compiler error, never as user usage.

Keep a parallel **compile-time** layout of resolved record IDs, field
types, variant IDs and payload links by the same indices. Emit only typed
projection and constructor operations from that layout. No user type names
need to be looked up at runtime. Embed literal operands once per schema
and materialize them only for reachable calls. Never include process data,
grants or environment contents. Invalidate cached plans, graph entries and
host translations on schema version, compiler version, target/profile, source
(including doc trivia and transitive type definitions) or bundled helper
changes. Cache hits must restore capability checks. Diagnostic mode is a
runtime choice and never participates in the schema or artifact cache key.

### Runtime protocol

Add private, concrete Shiki helpers to the bundled module. Keep them
readable by the frozen checker. No compiler import of this module is
needed. A no-env driver has only `Async, Console`. A second driver can
also await `Env.get`. Both take one snapshot via `await Cli.args()` and
use the same deterministic, effect-free scanner, conversion routines and
formatters. The scanner receives only schema and argv. Per invocation
allocate occurrence lists by field row and a selected edge index per
command (`-1` if absent). A finishing step walks ordinary fields in order,
then the selected child, returning one of the following outcomes.

| Outcome | Driver action |
| --- | --- |
| `NeedEnv(field)` | Fetch exactly that key once for that field. Resume with present, absent or sanitized failure. The no-env driver cannot request this. |
| `Ready(slots, selected)` | Each field slot has concrete String, Int, F64 and Bool vectors. Only the matching vector is populated. Choices use Int ordinals. Build `Ok(T)`. |
| `Display(text)` | Write verbatim to stdout with `print`, then `await Cli.exit(0)`. |
| `Usage(message)` | Render once on stderr and `await Cli.exit(2)`. No normal return. |

The static projector reads only the selected path. For each field, take
the one value, wrap zero/one as `None/Some`, or retain the ordered array.
Map choice ordinals to typed nullary variants with a generated switch,
including a loop for arrays. Construct child records bottom-up and inject
the corresponding unit or payload variant at the selector ordinal. Use
ordinary record construction in layout order. A missing required slot
must already have produced usage. Never manufacture an empty `T` or
return a catchable `Err` for usage. A host I/O failure follows the ordinary
host failure path, outside the syntax-error contract.

### Argument grammar and ordering

1. Input is the program's `Cli.args` array, identical on repeated calls.
   The launcher consumes its options, executable name and outer `--`
   exactly once. Do not skip element zero again. For `[]` apply normal
   requiredness/defaults. The interpreter prepends the command name for
   clap only. Neither a binary path nor a script filename defines usage.
2. Recognize the root standalone completion forms first. Otherwise scan
   left to right with an active command, positional cursor, pending value
   and end-of-options bit. A bare `--` ends flags and dispatch. Subsequent
   tokens including `--help` and another `--` are positional data. A lone
   `-` is data. Excess data, unknown options and missing values are usage.
3. Match exact long names, `--key=value` (split once) and `--key value`.
   Accept `-k value`, `-kvalue` and `-k=value`. A bundle `-abc` applies
   zero-arity actions left to right until an option takes the remainder
   or the next token. A bundle suffix stays in short-option lookup, even
   when it starts with a dash or a digit. `-avv` sets auto and counts twice. Reject attached
   values on valueless flags, including `--auto=false`. A following
   `false` is a separate token. Set and SetTrue reject repeats even across
   aliases. Count accumulates and Append preserves order, one value per
   named occurrence. A terminal positional array takes remaining positional
   values in order and may be absent.
4. An option-looking token normally begins a new action. Match the locked
   `clap_lex` 1.1.2 negative-token rule when the pending argument or current
   positional permits negatives (Int or F64). After `-` use
   `[0-9]+(\.[0-9]*)?([eE][0-9]+)?`. Hence `--jobs -5` and positional
   `-0.5` work, `--jobs -3.5` fails Int conversion. Attached values and
   data after `--` bypass option recognition, so `--gain=-1e-2` reaches
   the wider scalar grammar. Use `--output=-raw` for dash-leading text.
5. Track two distinct states per command as in `clap_builder` 4.6.10.
   While **awaiting a token**, an option consumes a child name as data.
   Once a space-separated value has been collected, its occurrence is
   **pending resolution**. The next token can now dispatch a child.
   Resolve the pending occurrence before the next option action in the
   same command (including help/version), when starting a new positional,
   or when finishing that command's scan. Resolution checks arity, enum
   and shell choices and duplicate Set actions. Attached values such as
   `--unit=bad` resolve immediately. Int, F64 and positional Bool conversion
   still belongs to record construction after matching.
6. When no token or variadic positional is being consumed, an exact child
   name takes precedence over starting a positional. An intervening option
   ends a variadic run while preserving its values. Suspend the parent
   **without resolving its pending occurrence**. Scan the child with its
   own state. A child display or error exits immediately. If the child
   returns normally, finish the parent's scan, resolve its pending occurrence
   and enforce its requirements. Thus `--unit bad convert --help` can display
   child help while `--unit bad --help` fails in the parent. Parent flags
   are local. Unknown or missing mandatory commands fail. There is no
   automatic `help` subcommand. Display skips final required checks and
   fallback, but cannot undo a previously resolved error.
7. After matching and required/conflict checks, apply **explicit argv →
   granted present environment → literal default → absence rule**. Never
   query env for explicit values, unselected children or display actions.
   Require `Environment` statically even when every key is overridden.
   At runtime use only the invocation's `policy.environment` allowlist.
   A denied read is usage (`permission denied: Env.get`), even with a
   default. A granted unset key continues to default. An empty present
   string wins. Conversion errors, invalid UTF-8 or a value over 64 KiB
   fail without echoing the contents. Never enumerate process variables.
   For WASI preserve [ADR 0312](0312-direct-wasi-policy-and-conformance.md)
   and [ADR 0358](0358-wasi-host-operations.md) grant encoding.
   Node limits this guarantee to the decoded value. On Linux, Node's
   `process.env` replaces malformed UTF-8 with U+FFFD before the worker
   can inspect it. A String field can therefore receive replacement
   characters. The host measures the decoded string in UTF-8. The parser
   checks the requested scalar type. It cannot distinguish a genuine
   U+FFFD from a decoding error. Reading `/proc/self/environ` would expose unrelated keys and
   violate the per-key grant contract.

## Observable command behavior

These requirements apply to parser output in isolation. User output before
a call and output from registered cleanup remain observable.

| Outcome | Status | stdout | stderr |
| --- | ---: | --- | --- |
| Parsed | caller decides | no parser output | no parser output |
| `-h`, `--help`, supported `-V` or `--version`, valid standalone completion | 0 | requested text with final LF | empty |
| Unknown, missing, conflicting or malformed input, conversion or env failure | 2 | empty | one usage diagnostic |
| Invalid syntax, schema, effect or target | 1 from check/build/run | empty | positioned compile-time diagnostic, no artifact |
| Explicit `Cli.exit(n)` | `n` for 0–255 | no added text | no added text |
| `Cli.exit(256)` or other out-of-range value | 1 | no added text | `SHK-R011`, `exit code must be 0..255` |

A display or usage result unwinds like `Cli.exit`, runs registered `defer`
exactly once, flushes streams and skips statements after the call. No extra
trap banner or `main` error. Never terminate an embedding host. For plain
usage pass the message without its final LF to `Cli.stderr`, which adds
one. Do not double-print via a launcher. The interpreter marks usage with
`SHK-R011` and distinguishes it from explicit exit by span and control state.

For `shiki run --format json` and directly launched artifacts in JSON
mode emit one structured stderr diagnostic with `code = "SHK-R011"`,
the original call location and the full `message`, still status 2. Embed
only the call location as diagnostic metadata. At the `Usage` boundary
select plain or JSON rendering from the existing runtime diagnostic switch.
[Native startup](../crates/shiki-rt/c/startup.c) accepts a leading
`--format=json` or `SHIKI_DIAGNOSTIC_FORMAT=json`.
[WASI](../compiler/wasmgc.shiki) and [Node](../crates/shiki-cli/src/backend/javascript/runtime.mjs)
use `SHIKI_DIAGNOSTIC_FORMAT=json` in the guest environment. This runtime
setting requires no user `Env.get` or Environment grant. Preserve status 2
through the launcher without invoking a status-1 trap handler.
`build --format json` controls the build report only. Never reinterpret
arbitrary user stderr or an explicit `exit(2)` as parser usage.

* **Help** includes the active description, a `Usage: ` line with the
  space-separated command path, applicable `[OPTIONS]`, required named
  values, positionals and command selector. Use uppercase field keys,
  `<INPUT>` for required values, `[VALUES]...` for optional variadics
  and `<COMMAND>` or `[COMMAND]` for dispatch. Include nonempty
  `Arguments:`, `Commands:` and `Options:` sections with declaration-order
  user items, child names/about, short and long spellings, value metavars,
  count ellipsis, help text, written defaults, env **names** and ordered
  possible values. Show only applicable builtins. Padding, line breaks,
  wrapping and shell formatting may differ. Preserve the interpreter's
  byte snapshots in its own tests.
* **Version** is exact UTF-8 `<display-name> <version>\n`, e.g.
  `measure 1.2.0\n`. Join the command path with hyphens for an explicitly
  versioned child. Without a child version, `--version` there is unknown.
* **Completions** recognize exactly the whole root argv
  `["--completions", shell]` or `["--completions=" + shell]` without
  demanding operands or a subcommand. Emit a usable script for `bash`,
  `zsh` or `fish` with applicable options, child paths and enum candidates.
  Use fixed templates and safe names only. Exclude docs, defaults, version
  text and env contents. For `voltage` retain `_voltage()`, `#compdef voltage`
  and `complete -c voltage` respectively, plus `convert` and `MilliV`.
  An unknown standalone shell emits exactly
  `error: expected --completions bash, zsh or fish\n`. In longer argv
  use the root-only exclusive clap option with shell validation. Other
  explicit root arguments conflict. A child name alone does not count as
  another root argument in clap's exclusive check. In this mixed case
  perform ordinary command matching and record construction, never emit
  a script. Test `--completions bash stats` separately from `-v --completions bash`.
* **Errors** start with `error: `, identify the offending spelling or
  missing operand, include applicable alternatives and a `Usage: ` line,
  and end with `For more information, try '--help'.\n` for ordinary
  usage. The standalone invalid-shell line above is an exception. For
  conversion name the long option first, then short, else uppercase key.
  Use the root usage for post-match validation. Preserve the three exact
  `FLAGS` strings below on all runners. They are the stderr prefixes,
  each followed by `\n\nFor more information, try '--help'.\n`.

| argv | Exact prefix with escaped LF |
| --- | --- |
| `[]` | `error: the following required arguments were not provided:\n  <INPUT>\n\nUsage: measure <INPUT>` |
| `--outpt a file` | `error: unexpected argument '--outpt' found\n\n  tip: a similar argument exists: '--output'\n\nUsage: measure --output <OUTPUT> <INPUT>` |
| `file --jobs 3.5` | `error: invalid value for '--jobs': expected Int\n\nUsage: measure [OPTIONS] <INPUT>` |

For other misspellings suggest a close known long name or command when
available (`conver` suggests `convert`). Compiled commands rank long names
of up to 128 characters by Jaro similarity above 0.7, excluding the leading
dashes. Both `--outptu` and `--out` suggest `--output`. Unknown enum input lists the
written choices. Beyond the specified strings compare category, labels,
choices, path and channel. Never interpolate a fallback value into a
diagnostic, tip, help page, script, source map or compiler cache.

## Routing and lowering

### Keep frontend requirements separate from target support

[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) uses
[stage2_req](../compiler/stage2_req.shiki) for language features the
seed cannot handle. Neither an import, an attribute nor this intrinsic
alone is such a feature. A global `program_reason` would disable the
interpreter handoff and the existing async JS emitter. Keep the
`lexical_reason`, `program_reason` and `package_reason` answers for
other features intact. Track a **separate** resolved typed CLI request
per package for backend selection.

1. In [frontend](../crates/shiki-cli/src/frontend.rs) and
   [the Stage 2 driver](../compiler/cli.shiki) ensure candidate compiled
   packages enter Stage 2 preflight, including dependencies, aliases and
   standalone fast paths. Use conservative token/import detection only
   for scheduling. Confirm against bundled module identity and resolved
   calls before an early legacy handoff, graph hit or host translation.
   Do not trigger on comments, strings, unused imports or unrelated methods.
   Check and validate requests before backend selection. Preserve malformed
   schema diagnostics even with `--help`.
2. The guard around `cli.shiki:1509` already allows argv for default
   interpreter, Native, JS and `bench.is_wasi`. Keep the outer delimiter
   and policy handling. For Wasm-GC defer the generic nonempty-argv error
   until the call-specific rejection can win. Keep the separate
   `--default-interpreter` handoff near line 1757 to the Rust evaluator
   for ordinary programs, including explicit interpreter runs. Retain
   existing restrictions for unrelated Stage-2-only language features.
3. A typed compile request cannot silently become interpreter execution,
   legacy Native or a Wasm bundle. Gate `extended_host`, `prepare_handoff`,
   `rejected`, early legacy paths and cache replay accordingly. Preserve
   the independent no-handoff rule for packages requiring Stage 2.
   A forced unsupported pipeline gets `SHK-B001` with the call site and
   the supported alternative. No new JIT or library target is implied.

### Native and WASI

For WASI, first determine the world from the checked entry points.
In a `wasi:http` proxy world reject
typed parsing with `SHK-B001` at the original user call **before adapter
substitution**, including calls reached through helpers. The proxy has
no command argv or process exit. Never report the generated `Cli.args`
inside `std.cli` as the failing site or emit a proxy artifact.

For supported commands, replace the checked task before async planning
with a private adapter for its layout. Select the driver, pass the two static
arrays, await it and project `Ready` to `Ok(T)`. Register the adapter as
an ordinary reachable function so [lower](../compiler/lower.shiki)
can use `await_task`, direct or framed calls, normal cleanup and existing
record, variant and array operations. Do this before codec discovery,
prelude retries and reachability pruning. No residual `Cli.parse` host
opcode can reach emission.

* Native `auto` and `core` use `lower.native_with_codecs`, Core and the
  native runtime. Preserve executable and object lowering. No extra
  process parser or legacy Rust AOT implementation. Explicit Native
  `--pipeline legacy` rejects typed calls with `SHK-B001` and suggests
  `--pipeline core`. Test actual `run` and the built executable, including
  `[--format=json] [--policy FILE] [--] ARG...` and the Windows environment
  path from #821. Only the launcher prefix can set diagnostics via argv.
  After `--` a literal `--format=json` belongs to the program.
* `--target wasm` and `--target wasip2` share
  [wasmgc.generate_checked](../compiler/wasmgc.shiki) in WASI mode and
  the same Core adapter. Use guest `args_get` with argv[0] removed once,
  `fd_write` to 1/2, policy-mediated `Env.get` and cleanup before
  `proc_exit`. P1 preserves the numeric code. P2 wraps this module via
  [the component adapter](../crates/shiki-cli/src/backend/wasip2/adapter.wat).
* **Amendment to [ADR 0335](0335-wasip2-direct-component-target.md).** That ADR
  and [the existing P2 tests](../crates/shiki-cli/tests/wasip2.rs) distinguish
  temporary `run` (37 → 37) from published `wasi:cli/exit.exit` (37 → 1).
  A boolean exit cannot represent 2. Require the existing `exit-with-code`
  adapter for **both** temporary and published typed CLI commands. Carry
  a `requiresNumericExit` bit from reachable plans through artifact/cache
  metadata to [component encoding](../crates/shiki-cli/src/backend/wasip2.rs).
  Select numeric exit when `run || requiresNumericExit` in both prebuilt
  and network-enabled command adapters. Published typed commands return
  2 for usage and 37 for an explicit `Cli.exit(37)`. Ordinary published
  commands retain the boolean adapter and their 37 → 1 regression test.
* **P2 import contract.** `exit-with-code` is available since WASI 0.2.12.
  Require a host providing that function for typed commands and report
  this minimum in build metadata. Plain `wasmtime run` works on Shiki's
  pinned Wasmtime 51 and later without a `-S` flag. Hosts implementing
  only WASI 0.2.11 or earlier cannot run these commands.
  [command.wit](../crates/shiki-cli/src/backend/wasip2/command.wit)
  currently declares the newer function under `wasi:cli@0.2.0`. For the
  numeric adapter import **`wasi:cli/exit@0.2.12`** explicitly in both
  WIT world metadata and WAT. Use a separate versioned exit interface
  for this adapter. Emit just the selected exit import and its matching
  wrapper before WIT validation, including in network builds. Keep
  `wasi:cli/run@0.2.0` as the export and all other
  imports at `@0.2.0`. The ordinary published adapter keeps
  `wasi:cli/exit@0.2.0` with `exit` only. Update the decoded-world test
  to allow exactly this one exception for numeric commands and assert
  the imported function name. Do not relax version checks globally.
* `--target wasm-gc` (non-WASI), including empty argv, must reject a typed
  call before code generation with `SHK-B001`, e.g. `std.cli.parse requires
  Cli.args, unavailable on wasm-gc. Use wasm, wasip2, native or Node.js.`
  Keep this check through alias resolution, prelude retries and cached
  graphs. No empty-argv emulation, generated stub or artifact.

### JavaScript

[ADR 0464](0464-v015-js-core-unification-and-core-budget.md) supersedes the
original routing instructions below. The [Core JS emitter](../compiler/core_js.shiki)
now handles async functions and typed CLI schemas directly.

At the base revision the Core emitter rejected async functions. The JS task emitter
and [host](../crates/shiki-cli/src/backend/javascript/host.mjs) at the
base revision admit `Cli.args`, with no complete stderr/exit/env path.
Do not depend on the deferred JS Core migration.

* For `--target js` in auto mode use Stage 2 checked preflight plus the
  existing async JS emitter as a deliberate compilation route. Alongside
  `prepare_host` translations pass a compilation-local table containing
  schema v1 and the projection layout, keyed by translated file, call
  span and resolved type. Map origins in both directions. Require an exact
  match and bounds-check the table before emitting. Missing, stale or
  ambiguous entries fail compilation. Restore the table on cache replay.
  This private compiler handoff does not change a runtime ABI. Do not
  recompute attributes in Rust or parse argv in JS. The emitter references
  the bundled Shiki driver as a needed function and emits the same typed
  projection with existing JS record/variant constructors. Keep the
  `--pipeline core` async rejection and ADR 0389 host restrictions explicit.
* Supply `Cli.stderr` with one LF and an invocation-local `Cli.exit`
  unwind through async cleanup to the [program boundary](../crates/shiki-cli/src/backend/javascript/runtime.mjs).
  Propagate the validated code to the Node worker/parent after flushing.
  Do not use immediate `process.exit` or turn the unwind into an ordinary
  `Err`. Use #820's allowlisted `Env.get` or complete that prerequisite
  before enabling env schemas. The full `TOOL` also reaches `read_line`
  through `stats`, so Node must support that branch for the unmodified
  fixture. No successful build may leave an unimplemented operation.
* Phase 2 includes the [JS launcher](../crates/shiki-cli/src/backend/javascript.rs)
  and [subprocess boundary](../crates/shiki-cli/src/backend.rs).
  Today `run_child` calls `run_program` with `own_status = false`, drops
  the returned code and sets `Stdio::null()` for stdin. Route JS commands
  through a status-returning path with `own_status = true` and inherited
  stdin. Propagate the worker's code through Node and the Rust caller to
  the shell, including 2 and 37. Preserve the separate trap/frame channel.
  Both the temporary runner and built module must make inherited fd 0
  available to the worker's `Cli.read_line` until EOF. Keep non-command
  subprocess input policies unchanged.
* Node command mode consumes `process.argv.slice(2)`, optional policy and
  the launcher separator via `cliHost`. An imported module never reads
  ambient argv. With a supplied command host use its explicit arguments.
  A present empty array is valid. For a known browser/WebGPU build
  without a command host, reject typed parsing with `SHK-B001`. Generic
  ESM imports are inert. An exported entry needing a CLI must require an
  explicit invocation host (args, output sinks and exit handling) before
  running any user code, reporting a missing host to the embedder. Do
  not treat `ctx.host?.args ?? []` as authority to run a typed command.

## Stage 0 and Core budget

[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) freezes
[the seed manifest](stage0-seed.json). The inventory below partitions
**every** entry at the base revision. Append `.rs` to each stem.

| Directory | Stems, all read-only | Count |
| --- | --- | ---: |
| `crates/shiki-interpreter/src` | `affine`, `check`, `types`, `uniqueness` | 4 |
| `crates/shiki-interpreter/src/check` | `cell`, `csv`, `discard`, `effects`, `elementwise`, `ergonomics`, `ghost`, `gradient`, `local`, `no_alloc`, `shared`, `streams`, `traits` | 13 |
| `crates/shiki-interpreter/src/types` | `extensions`, `serde`, `traits`, `transfer` | 4 |
| `crates/shiki-syntax/src` | `comptime`, `constant`, `core_types`, `format`, `instances`, `lexer`, `lib`, `link`, `parser` | 9 |
| `crates/shiki-syntax/src/parser` | `derive`, `layout`, `units` | 3 |

These 33 files already cover the reference syntax, linking and checking.
Future changes belong under `compiler/`, `crates/shiki-syntax/std/`,
the non-seed CLI frontend, emitters and runtime glue, and tests/docs.
Add no modules under frozen trees. Run
[the freeze check](../scripts/check_stage0_freeze.py) without refresh
to compare the exact inventory and LF-normalized SHA-256 of each file.
Keep the manifest, root `Cargo.lock`, Provider ABI v1, Host ABI v2 and
Runtime/Slot ABI v4 unchanged.

The [ADR 0446](0446-v013-final-gate-and-measurements.md) baseline is
6,584 functions in the captured Stage 2 Core request for `compiler/main.shiki`.
The following is a planning estimate for #829 alone.

| Compiler work | Expected additional instances |
| --- | ---: |
| Attribute validation, trivia capture and lookup | 8 |
| Resolution, task typing, effects and request selection | 8 |
| Record walk, bounds, names, scalar/default checks and row emission | 17 |
| Adapter selection, projections and constructor switches | 13 |
| Routing, cache and JS transport | 8 |
| Additional specializations and glue | 6 |
| **Total estimate** | **60** |

Reuse existing type tables, `Array[Int]` and `Array[String]`, integer
offsets and indexed loops. Use linear per-command duplicate checks within
the expansion bound. Avoid fresh generic maps, polymorphic visitors and
per-field closures. Generate one shared projector per resolved record type
in the application, passing the active command index and slots so repeated
payloads reuse code while retaining separate occurrences and budget charges.
Check projector counts on siblings sharing a payload. User constructors
and private `std.cli` functions cost application code outside the compiler's
own reachable graph. Do not embed a second parser in `compiler/`.

Estimate 6,644 on that base, 6,664 at +80. The epic allows at most 415
net new instances across all issues. Use the actual integration parent
for each delta. Report before/after counts, delta and largest new
specializations in the implementation PR. Plan for **+60 to +80**.
**+80 is a hard ceiling.** Above it, stop integration and require a new
design review before proceeding, even if the total fits. Independently
require **< 7,000** even though the generic gate permits 7,000.
Use matching captured requests and the
[same counting logic](../scripts/selfhost_determinism.py). No count is
inferred from lines of source. Individual issue work uses focused tests
and static checks. Wave integration verifies the count and Stage 0→3
fixed point once. Phase 1 adds no compiler code and claims no measurement.

## Acceptance gates

**A. Frontend.** Pair the existing parser fixtures and `cli_tools.rs`
sources with Stage 2 check cases. Exercise inferred and explicit types,
aliases, direct host spelling, same-named user methods, private fields,
cross-package roots and children, shadowed modules, multiple schemas,
same shape with distinct tags, unrelated attributes, missing effects and
unknown/duplicate keys. Test CRLF, BOM, Unicode, blank lines, inline
comments, stacked attributes, unannotated fields and a docs-only change
under warm cache. Check depth 16/17, total 1,024/1,025 including repeated
children, cycles, every illegal combination above, positional ordering
and invalid defaults before help. Assert original spans.

**B. Runtime differential.** Use the same source bytes, inner argv, stdin
and grants. Capture stdout, stderr and status separately. Run `I` via
default `shiki run FILE -- ...` and explicit interpreter. Run `N` via
Native auto/core and its executable on Linux, macOS and Windows, `P1`
via `wasm`, `P2` via `wasip2` with numeric exit, and `J` via `js` on
Node. For compiled targets check both `run` and a fresh `build` artifact
with the proper launcher. Exercise JSON on both paths. Verify routing
and cold/warm cache results. In `G` build `wasm-gc` and assert a positioned
`SHK-B001` mentioning `Cli.args` with no artifact for each valid typed
source. `=` means the same assertions as I, including stream emptiness.
`B` means this GC refusal. `—` denotes an independent host regression
outside typed parsing, with no new portability promise.

| `cli_tools.rs` case or extension | I | N | P1 | P2 | J | G |
| --- | --- | --- | --- | --- | --- | --- |
| `typed_flags_positionals_and_errors`, `FLAGS` explicit bundle and defaults | values below | = | = | = | = | B |
| Same test, three exact errors, `--unit U`, Int overflow and `TOOL convert` with `NaN`, `inf`, `1e999`, `abc` | 2, stderr | = | = | = | = | B |
| `nested_subcommands_and_exit_status`, both conversions, nested `manage create demo`, `manage --help` | 0, stdout | = | = | = | = | B |
| Same test, `convert --jobs=0`, empty argv, `conver`, `manage create` | 2, stderr contains `jobs must be`, `convert`, `convert`, `NAME` respectively | = | = | = | = | B |
| Same test, independent explicit exit and defer, invalid code | 17 with `closed\n` only, 256 → 1 | = | = | = | = | — |
| Typed command after successful parse, explicit `Cli.exit(37)` | 37, both streams empty | = | = | = | = | B |
| `environment_fallback_requires_both_grants_and_never_echoes_secrets`, missing effect | 1, `SHK-E001` | = | = | = | = | same frontend failure |
| Same test, denied/granted/invalid, override, help | rules below | = | = | = | = | B |
| `help_version_and_shell_completion_snapshots`, root and child help, version, three shells, unknown shell | exact snapshots and markers, invalid → 2 | contract | contract | contract | contract | B |
| `input_stream_has_no_bulk_limit_and_pipes_are_plain`, typed `TOOL stats` with `1.5\r\n2.5` | `2\n`, 0 | = | = | = | = | B |
| Same test's independent pipe/TTY/color/progress and `--stdin` fixtures | unchanged | — | — | — | — | — |
| `dynamic_workers_preserve_order_limits_and_cancellation`, standalone workers, 70 args, limits, timeout and effect check | unchanged | — | — | — | — | — |
| `invalid_schemas_are_rejected_before_parsing`, all six replacements with `--help` | 1, `SHK-T011` | = | = | = | = | same frontend failure |
| `usage_status_is_preserved_with_structured_diagnostics`, `--outpt test` | 2, stderr JSON message includes `--output` | = | = | = | = | B |
| `value_enums_with_variants_shared_by_two_enums_use_their_written_names` | `V`, `MilliV`, `A` → 2 with `[possible values: V, MilliV]` | = | = | = | = | B |
| Additional valid-schema boundary corpus below | oracle | = | = | = | = | B |

**Pending-value regression fixture.** Use a root `measure` with a named
`--unit` choice (`V`, `MilliV`), a single-valued `--jobs` Int and a
`convert` child whose payload explicitly sets version `1.2.0`. Give the
two options valid defaults. Run every row on I, N, P1, P2 and J with the
other stream empty. G rejects this fixture at compile time. These cases
pin the clap 4.6.10 ordering independently of `TOOL`, whose options
belong to the child.

| Inner argv | Exit | Required output |
| --- | ---: | --- |
| `--unit bad convert --help` | 0 | stdout, child help |
| `--unit=bad convert --help` | 2 | stderr, invalid unit with choices |
| `--jobs 1 --jobs 2 convert --help` | 0 | stdout, child help |
| `--jobs=1 --jobs=2 convert --help` | 2 | stderr, duplicate jobs |
| `--completions bad convert --help` | 0 | stdout, child help |
| `--unit bad convert --version` | 0 | stdout, `measure-convert 1.2.0\n` |
| `--unit bad --help` | 2 | stderr, invalid unit with choices |

Also verify `--unit bad convert` fails on normal return from the child.

**Launcher and artifact checks**

* For N, P1, P2 and J launch the same built `FLAGS` artifact with `--outpt test`
  in plain, JSON and plain mode again, without rebuilding. Set
  `SHIKI_DIAGNOSTIC_FORMAT=json` for Native and Node and pass
  `--env=SHIKI_DIAGNOSTIC_FORMAT=json` to Wasmtime. Also test the Native
  `--format=json` prefix, with and without policy, and its literal use
  after `--`. Verify the JSON schema, user span, message, exit 2 and empty
  stdout, and repeat with `shiki run --format json` on a warm cache.
  An explicit `Cli.exit(2)` after user stderr must leave that text untouched.
* Run a published typed P2 component with plain `wasmtime run` and **no
  `-S` flag**. Assert 0 for help, 2 for invalid input and 37 for explicit
  exit after successful parsing. Compare its decoded imports against an
  ordinary published command and retain the latter's exit 1 for 37.
* On both `shiki run --target js` and direct Node, pipe `1.5\r\n2.5` to
  `TOOL stats` through EOF and assert `2\n`. Require status 2 for both a
  parser error and `convert --jobs=0`, and 37 for the explicit exit case.
  Check for no extra launcher or trap message.

**Values and boundary cases**

* `FLAGS -avv --output=out --unit MilliV --tag=a --tag b --jobs -3 -- -raw`
  prints `-raw\nSome("out")\nMilliV\n2\ntrue\n["a", "b"]\n-3\n`.
  `FLAGS input` prints `input\nNone\nV\n0\nfalse\n[]\n1\n`.
  `TOOL convert -j 2 1.25 -0.5 0.2` prints `[1250, -500, 200]\n` and
  `convert --unit=V 1.25` prints `[1.25]\n`. Compare nested payloads
  structurally as well as checking `demo` and child help's `delete`.
  Exercise `-v convert --unit V 1.25` as well. Expect `[1.25]\n` on
  stdout and `1 samples\n` on stderr. For `convert --jobs=0` the user's
  `Cli.stderr` and `Cli.exit(2)` produce only `jobs must be 1..32\n` on
  stderr. Neither path may acquire a parser diagnostic.
* Keep the six invalid `FLAGS` edits separate. Reuse short `v`, reserve
  long `version`, set an unknown enum default, count a Bool, use a space
  in the command name and nest `Array[Array[String]]`. Each fails before
  the requested help. For the two standalone interpreter controls retain
  the 4 MiB + 1 line, CRLF/EOF handling, plain pipe output, ordered and
  empty workers, 70 argv-derived jobs, limits 0/33 (`SHK-R005`), timeout
  and missing Clock (`SHK-E001`). Their failures must remain visible
  independently of typed parsing.
* Env fixture `SHIKI_COUNT` with no grant fails with 2 unless overridden
  by `--jobs=5`. Granted `9` yields 9, explicit `3` wins, granted missing
  yields 1. Invalid sentinel gives 2 with `expected Int`. Help gives 0
  and the key. Scan both streams and scripts for absence of the sentinel.
* Exercise empty argv on an all-optional schema, empty values, argv[0]
  boundaries, repeated parse with `Cli.args` before/after, literal `--`,
  `-`, unknown/duplicate flags, missing values, bundles and attached forms,
  255/256 counts, numeric limits, positional Bool, wrapped Bool, arrays
  of every scalar, env for child-only paths, explicit child version,
  optional/unit commands, completion conflicts and help after options.
  Test a typed source with `defer` on display, usage and explicit exit.
  Run each shell's syntax check and exercise candidates for a nested option.

**C. Integration.** Verify forced legacy rejection, P2 boolean versus
numeric adapter imports, Node invocation vs inert ESM import, missing JS
host, browser refusal, unchanged dynamic `parse_flags` fixtures and no
host/interpreter escape on failure. Build a `wasi:http` proxy that reaches
typed parsing through a helper. Require `SHK-B001` at the authored parse
call before substitution, no generated helper span and no artifact.
Keep independent interpreter regression tests intact.

**D. Wave 3 coverage and documentation handoff.** Wave 3 Super-Batch
integration updates `docs/src/target-support.mjs` and regenerates the Wasm
matrix baseline for `cli-tool.shiki@wasm-gc` after Wave 2's matrix changes
land on `main`. Coordinate the following records with that integration.

* Run Native coverage on `guide/cli-tools.md#8c2c06a68b` and remove its
  promoted rejection from [native_coverage.json](../scripts/native_coverage.json)
  once it passes. Update the `cli.parse` exclusion in the
  [English build guide](../docs/src/content/docs/en/guide/build.md)
  (base line 323) and [Japanese build guide](../docs/src/content/docs/guide/build.md)
  (base line 255), and the [target support table](../docs/src/target-support.mjs).
  Document the command targets, Node stdin and exit behavior, GC refusal
  and P2 minimum host version in both languages.
* Hand off [the CLI example](../examples/cli-tool.shiki) in the
  [Wasm matrix](../tests/wasm-matrix/manifest.json). Keep its `@wasm`
  and `@wasip2:cli` entries `required_ok` and verify the manifest's
  `convert --unit MilliV 1.5 2.5` case. Replace the `@wasm-gc` lookup gap
  with an explicit `SHK-B001` check for unavailable `Cli.args`.
  Coordinate the [failure classes](../tests/wasm-matrix/classes.json)
  (`std-lookup`, #657), [pinned entries](../tests/wasm-matrix/required-entries.json),
  [allowlist and denominator checks](../scripts/wasm_matrix.py) and
  [measured report](../tests/wasm-matrix/README.md) with the matrix owner.
  Record the GC exception under #829 and this ADR through the
  [ADR 0363](0363-wasm-target-matrix.md) and
  [ADR 0373](0373-phase15-no-wasip1-fallback.md) review process. Never
  silently shrink the required set or count a failed lookup as a refusal.

Run freeze, link, whitespace and privacy checks. Record the Core delta
and verify the integrated fixed point as described above.
