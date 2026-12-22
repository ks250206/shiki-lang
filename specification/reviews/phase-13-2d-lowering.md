# Phase 13.2d lowering audit for #591

[Source](../../compiler/lower.shiki) · [#603](https://github.com/ks250206/shiki-lang/issues/603) · [#591](https://github.com/ks250206/shiki-lang/issues/591)

The table maps all 70 calls to `hir.reject` in `compiler/lower.shiki` at `ba9c763` to this revision. There are still 70 calls. Two string coverage checks now report SHK-M001 and two new checks protect named variant construction. The table also includes all three SHK-M001 branches, including the new decision tree coverage check. Use the function and rejection text if lines move. This is a static inventory. A row is neither an AOT success nor proof of a fallback. Other files, including `mono.shiki`, `shapes.shiki` and `native_clif.shiki`, can reject programs independently.

* **F** marks a valid input covered by #603. The remaining check protects an invariant. Explicit Nat arguments previously failed in `resolve.lower` before reaching a rejection site. A single bracket could also reach the missing type check.
* **E** marks an invalid input. Resolution, typing or coverage should report the source error. The lowerer protects against incomplete checking. Coverage failures go to the full checker before any native route is recorded. A generic backend rejection alone cannot guarantee this for forced Core.
* **V** marks valid syntax with limited support. The example describes the relevant construct or profile. Earlier phases may reject it first.
* **R** marks a recoverable prelude dependency. Count only the final route after retry.
* **I** marks an internal invariant with no independent valid source repro. The example describes the minimum broken compiler state.
* **L** marks a resource bound on potentially valid input.

The stage is the lowering function that checks the condition. The final row checks the completed Core program. Owner #591 means the integration audit must track the item until a dedicated implementation or negative test accounts for it. Other issue numbers identify the responsible area in #582. Examples are fragments with bindings and type declarations assumed where indicated.

| Base → current | Stage and rejection | Class | Construct | Minimal example or trigger | Owner |
|---|---|:---:|---|---|---|
| 54 → 68 | `inferred` · `missing type` | I | Expression type | Remove the checked type for `x` in `f(x)` | #591 |
| 70 → 84 | `lookup` · `binding` | I | Resolved local | Drop the binding for `x` in `let x = 1; x` | #591 |
| 86 → 100 | `literal` · `literal` | V | Literal carrier | `1u8` outside the component profile | #591 |
| 95 → 109 | `library_number` · `integer literal` | I | Checked integer magnitude | Feed `library_number` a malformed decimal | #591 |
| 179 → 193 | `array_binary` · `array result` | I | Elementwise array result | Give `[1] + [2]` a scalar result in the checked table | #591 |
| 233 → 247 | `scalar_binary` · `tensor operator` | E | Tensor binary operator | `tensor % tensor` without a matching operator | #605 |
| 322 → 336 | `assertion` · `assert` | I | Detailed assertion | Remove `assertion_message` from the assertion prelude for `assert a == b` | #585 |
| 451 → 465 | `binary` · `operator` | V | Other binary operators | `x in xs` reaching the scalar dispatcher | #591 |
| 466 → 480 | `destructure` · `binding` | E | Binding on a scalar | `let (x, y) = 1` | #591 |
| 467 → 481 | `destructure` · `binding` | E | Record binding on enum | `let P { x } = Some(1)` | #591 |
| 476 → 490 | `destructure` · `binding` | V | Other irrefutable binding shapes | `let all @ P { x } = p` if retained as Bind | #591 |
| 518 → 532 | `update_array` · `place` | E | Array place root | `make()[0] = x` | #591 |
| 525 → 539 | `update_array` · `update` | E | Array path item | `n[0] = x` for an Int local | #591 |
| 580 → 594 | `update_fields` · `place` | E | Record place root | `make().x = 1` | #591 |
| 593 → 607 | `update_fields` · `record place` | I | Field parent ADT | After successful field lookup give `p.x` a scalar parent | #591 |
| 594 → 608 | `update_fields` · `record place` | I | Field parent shape | After successful field lookup give `p.x` an enum parent | #591 |
| 603 → 617 | `update_fields` · `array place` | E | Mixed update index | `p.n[0] = x` with Int field n | #591 |
| 608 → 622 | `update_fields` · `place` | I | Unexpected place step | Put a call in the path collected for `p.x[0]` | #591 |
| 621 → 635 | `update_fields` · `record place` | I | Record rebuild | Replace a recorded parent with an enum before rebuilding `p.x` | #591 |
| 681 → 695 | `statement` · `place` | E | Bare assignment target | `1 = 2` | #591 |
| 705 → 719 | `statement` · `statement` | V | Other statement | `yield 1` inside a generator | #588 |
| 770 → 794 | `branch` · `coalescing types` | F | Coalescing result | `Some(1) ?? Some(2)` now passes. Mismatched types such as `Some(1) ?? Some("s")` fail checking | #603 |
| 943 → 967 | `iterate` · `iterator` | V | Unsupported iteration source | A stream cursor in a for loop reaching synchronous iteration | #588 |
| 1112 → 1137 | `field_index` · `field` | E | Unknown field | `p.missing` on `struct P { x: Int }` | #591 |
| 1119 → 1144 | `propagate` · `propagation` | E | Propagation operand | `1?` | #591 |
| 1146 → 1171 | `method` · `instance limit` | L | Method specialization | Request a new method with MAX_INSTANCES jobs queued | #591 |
| 1150 → 1175 | `method` · `method` | V | Unresolved method instance | A method with parameters beyond the receiver arguments, e.g. `box.map[String](f)` | #591 |
| 1164 → 1189 | `declarations` · `instance limit` | L | Dynamic method slots | Reserve two slots with MAX_INSTANCES - 1 jobs queued | #591 |
| 1209 → 1234 | `dispatch_in` · `dynamic method` | I | Dynamic dispatch slot | Remove the declared slot for `v.read()` on a checked dyn receiver | #591 |
| 1236 → 1261 | `coerce` · `trait` | I | Trait index | Remove the target trait of an existing dyn coercion | #591 |
| 1248 → 1273 | `declaration` · `method effects` | V | Dynamic method effects | A trait method with `effects { Console }` in a dyn table | #586 |
| 1316 → 1341 | `prelude_apply` · `prelude` | R | Missing prelude function | Request `iter_pull` without its definition | #591 |
| 1355 → 1380 | `render_field` · `method to_string_radix or padding` | R | Radix and padding | `format("{:x}", 15)` before loading the full prelude | #591 |
| 1383 → 1408 | `formatted` · `format template` | E | Dynamic format template | `format(s, 1)` for a runtime String s | #591 |
| 1406 → 1431 | `formatted` · `format specifier` | E | Unknown format specifier | `format("{:z}", 1)` | #591 |
| 1410 → 1435 | `formatted` · `format placeholder` | E | Missing format argument | `format("{1}", 1)` | #591 |
| 1503 → 1528 | `invoke` · `call requires immediate await` | E | Async call in value position | `let t = fetch()` for async fetch without immediate consumption | #588 |
| 1555 → 1583 | `invoke` · `call` | V | Unsupported call | `panic("stop")` when no direct implementation exists | #591 |
| 1602 → 1662 | `decision` · `match size` | L | Decision tree nodes | Enter a decision with 4096 nodes already built | #591 |
| new → 1668 | `decision` · `SHK-M001 (coverage)` | E | Uncovered constructor or guard | `match e { E.A(n) => n }` for `enum E { A(Int), B }` | #603 |
| 1626 → 1696 | `decision` · `match size` | L | Expanded or-patterns | 13 independent binary alternatives in a tuple exceed 4096 rows | #591 |
| 1693 → 1787 | `decision` · `literal pattern` | V | Unsupported literal carrier | A literal pattern on a fixed-width value lacking a supported carrier | #591 |
| 1711 → 1809 | `decision` · `pattern` | V | Other non-ADT pattern | `match xs { [] => 0, _ => 1 }` or `1..=9` on Int. String prefixes now pass | #591 |
| 1727 → 1825 | `decision` · `record pattern` | I | Record column | Attach a variant tag test to a checked tuple column | #591 |
| 1760 → 1859 | `decision` · `variant pattern` | I | Enum column | Attach a tuple test to a checked Option column. Named dot variants now pass | #603 |
| 1818 → 1922 | `string_match` · `SHK-M001 (coverage)` | E | Final string literal | `match s { "a" => 1 }` | #603 |
| 1833 → 1937 | `string_match` · `SHK-M001 (coverage)` | E | Final guarded binding | `match s { "a" => 1, x if ok(x) => 2 }` | #603 |
| 1846 → 1954 | `string_match` · `string pattern` | F | String specialization | `match s { "a" => 1, "b" .. _ => 2, _ => 3 }` now uses the general tree. Only unexpected syntax can reach this check | #603 |
| 1940 → 2086 | `lift` · `capture` | I | Closure capture span | Delete the span for x captured by `fn() { x }` | #591 |
| 1955 → 2101 | `lift` · `instance limit` | L | Closure specialization | Lift a fresh closure with MAX_INSTANCES jobs queued | #591 |
| 1969 → 2115 | `lifted` · `lambda` | I | Lifted closure kind | Replace the expression in a queued closure job with a literal | #591 |
| 2064 → 2210 | `awaited` · `non-sequential await` | V | Non-direct await | `await Task.all(tasks)` where the operand is a combinator or method | #588 |
| 2083 → 2229 | `awaited` · `synchronous await` | E | Synchronous await | `await sync_fn()` | #588 |
| 2093 → 2239 | `awaited` · `async operation` | V | Unavailable asynchronous import | `await Cli.args()` in the native user profile. C calls have a separate owner | #583, #588, #601 |
| 2097 → 2243 | `slice_value` · `slice type` | I | Slice result | Give `s.slice(0, 1)` a non-Option checked result | #591 |
| 2098 → 2244 | `slice_value` · `slice item` | I | Slice element | Give `s.slice(0, 1)` an Option[Int] result | #591 |
| 2135 → 2281 | `raw_expr` · `expression` | I | Expression arena kind | Send a statement node to expression lowering | #591 |
| 2229 → 2375 | `raw_expr` · `handler` | I | Handler operation identifier | Replace the resolved Ask in `Ask.handle(body, h)` with a call | #586 |
| 2230 → 2376 | `raw_expr` · `operation` | I | Handler registration | Omit Ask from the operation table for `Ask.handle(body, h)` | #586 |
| new → 2421 | `raw_expr` · `unknown variant` | E | Unknown dot variant | `.Missing { x: 1 }` with no such variant on the expected enum | #603 |
| new → 2424 | `raw_expr` · `variant payload` | E | Named payload shape | `.A { x: 1 }` for `enum E { A(Int) }` | #603 |
| 2327 → 2484 | `raw_expr` · `application` | E | Closure application | `(1)(2)` | #591 |
| 2337 → 2494 | `raw_expr` · `record update` | E | Update on scalar | `P { x: 1, ..n }` with Int n | #591 |
| 2338 → 2495 | `raw_expr` · `record update` | E | Update on enum | `P { x: 1, ..e }` with enum e | #591 |
| 2356 → 2513 | `raw_expr` · `constructor` | I | Validated constructor | Give the generated checked record constructor a non-Result signature | #591 |
| 2468 → 2629 | `raw_expr` · `expression` | V | Other expression syntax | An async closure surviving normalization. Imported macro expansion is separate | #588, #602 |
| 2521 → 2682 | `transfer` · `loop exit` | E | Loop transfer | `break` outside a loop | #591 |
| 2534 → 2695 | `function` · `function modifier` | I | Ineligible function job | Queue a test, lemma or C declaration as a plain runtime body | #591, #601 |
| 2605 → 2762 | `core_from` · `binary layout` | V | Binary layout | `@bitfield(U8, lsb0) struct Flags { on: Bool }` | #591 |
| 2615 → 2772 | `core_from` · `extern C` | V | Bootstrap C declaration | Any extern C declaration other than the compiler bridge | #601 |
| 2632 → 2789 | `core_from` · `missing root` | E | Absent native root | A file with only `fn helper() {}` as a native executable | #591 |
| 2640 → 2797 | `instances` · `instance limit` | L | Initial job count | Pass 4097 root jobs to instances | #591 |
| 2710 → 2867 | `instances` · `verification` | I | Final Core verification | Change a String projection to an Int field index before verification | #591 |

## Verification

Run `grep -nF 'hir.reject(' compiler/lower.shiki` to enumerate the current sites and `grep -nF 'Err(nonexhaustive(' compiler/lower.shiki` for the coverage branches. The [lowering test](../../crates/shiki-cli/tests/selfhost_lower.rs) reads the verified dumps back into Rust, verifies them independently, and inspects concrete tensor dimensions, Option switch edges and field indices. The [CLI test](../../crates/shiki-cli/tests/selfhost_cli.rs) runs the same inputs through the interpreter and both native pipelines. It requires a Stage 2 Core trace for each positive build and compares diagnostic codes and source ranges separately for invalid programs.

| Reproducer | Before on ba9c763 | Native result |
|---|---|---|
| [Nat](../../crates/shiki-cli/tests/selfhost/nat.shiki) | SHK-B001 from an internal SHK-T002, expected a type, found Nat | Two distinct `same` signatures and reuse of the first |
| [Coalescing](../../crates/shiki-cli/tests/selfhost/coalesce.shiki) | SHK-B001, option-preserving `??` | Two fallback calls in five effectful expressions and a generic call preserving `Some(None)` |
| [Named payloads](../../crates/shiki-cli/tests/selfhost/patterns.shiki) | SHK-B001, unsupported Core Event@Named | Single scrutinee evaluation, ordered guards, Unicode suffix and declaration indices 1 then 0 |
| [Overlapping alternatives](../../crates/shiki-cli/tests/selfhost/guards.shiki) | SHK-B001, unsupported Core pattern | Guard increments once on failure, then twice on success, yielding `(3, 3)` |
| Literal followed by a prefix in `native_routes` | SHK-B001, string pattern | `前置` yields `置` after the literal guard fails |
| [Generic named payload](../../crates/shiki-cli/tests/selfhost/pattern_payload.shiki) | SHK-B001, unsupported Core Message@Text[T] | `abc`, `🌏`, `none` in order |
| Incomplete enum match and empty Bool match | Both emitted native executables containing unreachable paths | SHK-M001 at the full match span. Empty matches on uninhabited records remain valid |

### Reproducing the comparison

Use the same source files for both revisions. Point `SHIKI_STAGE2_BIN` at the standalone Stage 2 executable for the revision under test, with its matching compiler host alongside it. Forced Core on the baseline reports SHK-B001 for each of the five new fixtures. On the updated compiler the following commands produced 12 Stage 2 Core traces, six per pipeline, with identical stdout and stderr for every run. The CLI test covers ten valid sources in total and compares eight invalid sources against the interpreter for code, byte range, and start and end positions on both pipelines.

```bash
set -eu
out=$(mktemp -d)
shiki=./target/debug/shiki
for src in crates/shiki-cli/tests/selfhost/{nat,coalesce,patterns,guards,pattern_payload}.shiki tests/conformance/scoped-variants.shiki
do
  "$shiki" --frontend stage0 run "$src" >"$out/ref" 2>"$out/ref.err"
  for route in auto core
  do
    SHIKI_PIPELINE_TRACE="$out/routes.jsonl" "$shiki" build "$src" --target native --pipeline "$route" -o "$out/program"
    "$out/program" >"$out/out" 2>"$out/out.err"
    cmp "$out/ref" "$out/out"
    cmp "$out/ref.err" "$out/out.err"
  done
done
python3 - "$out/routes.jsonl" <<'PY'
import json, sys
with open(sys.argv[1]) as stream:
    rows = [json.loads(line) for line in stream]
assert [r["requestedPipeline"] for r in rows] == ["auto", "core"] * 6
assert all(r["frontend"] == "stage2" and r["actualRoute"] == "core" for r in rows)
PY
```

### Remaining integration cases for #591

The following mixed-feature programs have independent blockers. Keep them out of the successful Core count until the complete original files pass. Forced Core reports `unsupported Core method sum` at [record-variants.shiki line 54](../../tests/conformance/record-variants.shiki#L54), `unsupported Core U32` at [phase0-ergonomics.shiki line 20](../../tests/conformance/phase0-ergonomics.shiki#L20), and `unsupported Core S.Item` at [type_system.shiki line 14](../../examples/type_system.shiki#L14). The pattern work here covers strings, records and variants. The general pattern rejection in the audit still covers slice and range patterns.
