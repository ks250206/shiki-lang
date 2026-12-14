# ADR 0036 — Recovery, independent diagnostics and affine containers

## Keep invalid input out of execution

Strict parsing, formatting and execution stop on errors. The diagnostic API
`parse_recovering(source, file)` exposes a lossless CST and diagnostics only.
It keeps original file IDs and UTF-8 byte offsets. Invalid tokens retain their
bytes and a lexical diagnostic wins over a syntax error at the same span.
The parser synchronizes at statement and declaration boundaries, restores
delimiter and local name state, and records skipped tokens in an Error node.
Recovery consumes input or returns to the enclosing declaration.

`check --all` and LSP use the same collector. A parse failure is diagnosed in
the source that blocked loading. Without a resolved set of declarations or a
valid proof environment, dependent checking stops. Otherwise each function
and method gets an independent inference environment. A failing outer
statement can be skipped when replaying the body from scratch. This avoids
retaining partially unified variables, captured names or speculative moves.
Unknown names from omitted bindings are suppressed where possible. At most
16 statements are omitted per function. Errors in a signature, contract or
tail expression can stop that body. Recovery can miss dependent errors.
The collector exposes diagnostics only. No failed program yields an executable
checked value.

CLI JSON uses one schema version 1 diagnostic per stderr line, sorted by
source ID and byte offset. Success emits no lines. Plain `check --format
json` retains its single-error behavior. LSP groups errors by document,
converts offsets to UTF-16 positions and clears previous errors on a
successful update.

Amendment (v1.44): the text output of plain `check`, `run`, `test` and
`build` reports independent type errors too. The first line is unchanged:
it is the error the strict checker stops at. The other errors of the same
collector follow in source order, without repeating the first. A program
with any error still exits with status 1 and never runs. A failure that
blocks dependent checking (loading, declaration resolution, proofs) still
yields one error.

## Affine containers

This extends [ADR 0020](0020-affine.md). The contextual `affine` modifier
applies to structs and enums. All alternatives consume the whole binding
on read, even an empty alternative. Construction is confined to the owning
module. Matching exported variants is permitted outside it. Codecs reject
these types. Ordinary records, enums, reusable collections and generic
function arguments still require copyable values.

A generic parameter of an affine container may carry a handle. A parameter
used in reusable storage must remain copyable. Compute those requirements
over the finite graph of declared type parameter slots. Start with direct
uses in reusable storage and propagate backward across forwarded arguments
until no new slots are marked. Tuples, Option and Result preserve the context.
A function is itself reusable and its inputs and outputs are checked for
valid storage independently. Check the resulting constraints both on
annotations and after inference, including recursively defined containers
and alternatives that omit the constrained field.

See the [tooling guide](../docs/src/content/docs/guide/tools.md) and
[typestate examples](../docs/src/content/docs/guide/typestate.md).
