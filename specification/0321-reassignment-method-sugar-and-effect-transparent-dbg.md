# ADR 0321 — Method reassignment and effect-transparent debug traces

Decision for #285, following ADRs 0259 and 0310.

## Method reassignment

A statement `place .= method(args)` means `place = place.method(args)`.
The lexer takes the longest token. It recognizes `..=` before `.=`, and
whitespace between `.` and `=` prevents them from forming one token.
The formatter puts a space on each side of `.=`.

The first member must be a method call, optionally with explicit type
arguments. A malformed head produces SHK-P001. The rest uses the ordinary
expression parser, including subsequent calls, indexing and propagation
with `?`. A postfix `.await` awaits the chain up to that point, subject
to the same async and effect checks as prefix `await`. For example,
`x .= a().await.b()` expands to `x = (await x.a()).b()`. Type checking and
method lookup still determine which methods are available.
[ADR 0469](0469-postfix-await-expressions.md) later allowed a postfix
`.await` in every expression, not only after `.=`.

```shiki
let mut xs = [0]
let snapshot = xs
xs .= push(1).push(2)
assert xs == [0, 1, 2]
assert snapshot == [0]
```

The assignment checker handles mutability, field and element projections,
and result type compatibility exactly as for `=`. The receiver is read as
a value, and the completed result replaces the place. The place is
evaluated once, so a computed index runs once. (Originally it occurred in
both places, as in the expanded statement;
[ADR 0355](0355-map-element-update-syntax.md) changed this.)
Earlier snapshots of arrays, maps, sets, strings and user records retain
their contents. Any storage reuse must obey the existing uniqueness rules.

## Debug traces

Only the unqualified macro spelling `dbg!(...)` is special. The identifier
`dbg` remains available. The empty form returns unit and writes
`[file:line]` followed by a newline to stderr. The line number starts at
one and refers to the macro call. The file comes from the source module.
Each nonempty argument produces a line of the following form.

```text
[main.shiki:7] x + 1 = 42
```

The label uses the argument's original source between its first and last
tokens. Values use the target's ordinary display rules. Arguments evaluate
once, from left to right, and each completed value is traced before the next
argument starts. A single argument returns its original value and type.
Multiple arguments return a tuple in source order. A trailing comma is
optional and does not change the result.

The trace itself requires no Console effect. Each argument retains its own
effects, moves, failures and early exits. In particular a pure function can
trace its result, and tracing a noncopyable value transfers it once. Core
uses a reserved diagnostic operation with no user effect declaration.
Lowering passes the evaluated value to the printer and forwards the same
SSA value to the surrounding expression. The operation remains observable
even when the result is discarded.

## Suppression and host execution

Tracing is enabled by default. Any of `--no-dbg` on build, run, test or
bench, `[build]` with `debug_trace = false` in shiki.toml, or
`SHIKI_NO_DBG=1` disables trace output. Compilation omits the diagnostic
operation while retaining argument evaluation and the returned value.
Native executables, WASI modules and the supplied JavaScript and WasmGC
hosts also honor the environment switch at execution time. A WASI runner
must expose the variable to the guest, as in
`wasmtime --env SHIKI_NO_DBG=1 app.wasm`. Suppression affects only traces.
Ordinary program output and diagnostics are unchanged.

The frozen Stage 0 parser and checker remain unchanged. At host module
load time the adapter uses token spans to expand method reassignment and
wrap a traced argument in a block containing a fresh private label binding.
The original argument is the block's tail expression. This avoids the
copyability constraint imposed on generic function arguments by Stage 0.
The evaluator and code generators recognize the binding, print the value
once and forward it. Proof requests and disabled traces erase the wrapper
while keeping the expression or tuple. This also applies to imported
modules, test fixtures and programs handed back by Stage 2.
