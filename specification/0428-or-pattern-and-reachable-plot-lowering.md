# 0428 - Or-patterns and reachable lowering for plot export

Accepted on 2026-12-26 for [issue #778](https://github.com/ks250206/shiki-lang/issues/778).
Extends [ADR 0266](0266-adt-and-guarded-match-decision-trees.md).

## Context

A synchronous program that imports `std.plot.export` also sees asynchronous
file helpers from `<sync>`. Rejecting every unsupported declaration before
specialization prevented even in-memory PNG encoding. The exporter also
uses or-patterns, whose alternatives can overlap and share a guard.

## Decisions

### Pattern matching

Evaluate the scrutinee once. When a decision tree tests a column containing
an or-pattern, expand that column in source order and keep the original
arm identity. This works recursively inside records, tuples and enum payloads.
The checker requires the same binding names and types in every alternative.
Pass the selected values to one shared continuation in canonical binding
order, even when alternatives bind fields in different orders.

A partial mismatch can try another alternative. Once an alternative matches,
evaluate its guard once. A false guard skips every remaining row of that arm.
The ordinary Core edges carry the values needed by later arms, so the same
ownership analysis releases discarded projections and guard temporaries.
The decision tree retains its 4,096-node limit.

For a `let` or `for` pattern that the checker has proved exhaustive, use the
same decision tree with one unguarded arm. Its continuation receives the
bindings for the rest of the block or the loop iteration. No individual
alternative needs to cover the whole type. Existing restrictions on moving
parts of resource-owning values still apply.

### Entry points and unsupported declarations

When a program contains tests or unsupported modifiers, `run` and `build`
start executable specialization at `main`.
The test runner starts at the test entries. Enabling native assertions
does not make an unused test a program entry. Library lowering retains
its ordinary roots. Type checking still covers the entire source program.

Defer unsupported modifiers until specialization reaches the declaration.
This includes calls through function values, closures, trait implementations
and dynamic dispatch. Preserve the receiver of a rejected inherent method
during lookup. If it shadows a trait method, report its original `SHK-B001`
instead of selecting the trait implementation.

### Native and JIT plot export

Use the resolved Stage 2 package for `std.plot.export`, including the
`std.tiff` facade. Native emission verifies user Core and stages its runtime,
provider archives and any authorized C imports. Asynchronous file reads
use the native Async and FileSystem path. The development linker follows
the Stage 2 order for staged C arguments and refuses object-only output
with C imports. A verifier failure keeps `SHK-B006` and its source location.

JIT accepts provider packets for `binary`, `compress`, `raster` and `science`
through the existing codecs and operation checks. Other domains remain
unsupported. Invalid packets return status 1 and provider panics return
status 2. The runtime, Slot, Provider and Host ABIs are unchanged.

### SVG physical dimensions

Some exporters round a viewBox axis to a whole point. For each axis,
convert the required millimetre dimension to points using 72 / 25.4.
Accept a viewBox dimension within 0.01 point of that value or exactly
equal to its nearest whole point. For example, 89 by 67 mm can use
252 by 190 points. Both viewBox axes must remain positive and at most
3,402 points. Other inconsistent dimensions still fail parsing.

## Verification

Compare interpreter output with native and JIT output for overlapping
alternatives, reordered bindings and failed guards on heap values.
Check allocation and release counts and compare the complete encoded PNG
bytes across backends. The asynchronous native program reads both the SVG
and the reference PNG under a read-only policy.
