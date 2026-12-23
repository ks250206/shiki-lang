# ADR 0364 — Component Model boundaries: WIT-first builds, imports, resources and hosts

- **Status:** Proposed for Phase 16.0b
  ([#667](https://github.com/ks250206/shiki-lang/issues/667), part of
  [#665](https://github.com/ks250206/shiki-lang/issues/665)). Accepted once
  the independent review required by #667 is complete. Design only.
- **Date:** 2026-12-23
- **Extends:** [ADR 0335](0335-wasip2-direct-component-target.md),
  [ADR 0336](0336-pure-shiki-canonical-abi-components.md),
  [ADR 0337](0337-wasi-http-and-sockets-components.md),
  [ADR 0349](0349-host-provider-abi-v2.md)
- **Implemented by:** #668–#680. Each issue cites the
  [invariants](#phase-16-invariant-checklist) it must keep.

Nothing in this document is available yet unless it is described under
"Today". The [WIT guide](../docs/src/content/docs/guide/wit.md) lists the
current behavior.

## Context

### Today

| Area | Implementation at `16bf3a8e` |
| --- | --- |
| Generator | [component.shiki](../compiler/component.shiki) always emits `package shiki:library; world library`. Exports are pure, synchronous, non-generic `pub fn` declarations of the entry module. There are no imports, interfaces, resources or flags. |
| Schema | [wasm.rs](../crates/shiki-cli/src/interop/wasm.rs) pairs the Shiki function list with the world's exports using `zip`. Only the number of functions is checked. Field and case rows are also positional. |
| Importer | [host/wit](../crates/shiki-interpreter/src/host/wit/interface.rs) reads one file with one world, direct function exports and no imports. It rejects fixed-width integers, flags and resources. Every call creates a new instance. |
| Host | Wasmi, without Wasm GC. It rejects ordinary `--target component` output, at the exceptions or GC section. The exception is the string concatenation path of ADR 0336. |
| Memory | The library arena and the WASI scratch area claim the same bytes. See [Memory](#5-linear-memory-and-arena-lifetimes). |

### Constraints

* The Rust frontend is part of the frozen Stage 0
  ([stage0-seed.json](stage0-seed.json)). Its effect list, linker, type
  checker and affine checker cannot change in this phase. Every source form
  below must pass that checker unchanged. The accepted forms in sections 2,
  4 and 6 were tried against it.
* User builds run offline without rustc, Cargo, `wasm-tools` or a registry.
* WASI 0.3 and Component Model async remain deferred (ADR 0356, #650).

## Decisions

### 1. CLI and package resolution

```sh
shiki build app.shiki --target component --wit wit/ --world acme:app/service@1.2.0 -o app.component.wasm
```

| Input | Rule |
| --- | --- |
| `--wit PATH` | A `.wit` file, or a directory whose own `.wit` files form the main package. `deps/<name>/*.wit` and `deps/<name>.wit` hold dependencies. `deps` directories do not nest. |
| `--world NAME` | A world name, or `namespace:package/world[@version]`. It can be omitted only if the main package has exactly one world. |
| Neither | The code-first build of ADR 0336, unchanged. |

`--wit` is valid only with `build --target component`. Other targets,
`--world` without `--wit`, and a repeated flag are usage errors.

**Resolver.** #668 provides one Rust resolver over the locked `wit-parser`.
The generator, `shiki wit-bindings` and `Wit.call` all consume its result.
None of them walks a `Resolve` independently.

* The schema contains the canonical world ID, and imports and exports as
  rows of `(interface ID or world root, function name, parameters, result)`.
  Each named type has an ID of its owner interface or world plus its name.
  Layouts come from `SizeAlign`, and signatures from
  `Resolve::wasm_signature` for the variant in use.
* `use` and `type a = b` never create a type. Identity belongs to the
  original owner. A renamed `use` keeps that identity.
* A version is part of the package identity and must match exactly. There
  is no range selection or implicit upgrade. Two versions of a package can
  coexist and their types are distinct.
* Items gated by `@unstable` are absent. There is no feature flag in this
  phase. `async` functions, `stream`, `future`, `error-context` and
  `wasi:*@0.3.*` packages are rejected.
* Nothing is downloaded. A missing package reports its full name and the
  `deps` paths that were searched.
* A path that leaves the WIT root after resolving symbolic links is
  rejected. Limits are 256 files, 1 MiB per file, 8 MiB in total, 4,096
  types, 1,024 functions and type depth 24. `Wit.call` keeps its smaller
  limits from the policy path (64 KiB, 256 functions, 64 parameters).

**Diagnostics.** Contract errors use `SHK-B001` and I/O errors `SHK-B002`.
WIT errors give the WIT file, line and column. Conformance errors give the
Shiki span and name the WIT item.

| Condition | Message content |
| --- | --- |
| `--world` omitted with several worlds | All candidate world IDs |
| Unknown world | The requested name and all candidates |
| World belongs to a dependency | Accepted only with a fully qualified name |
| Unresolved package, `use` or cycle | The chain of files and names |
| Missing, extra or mismatched item | All errors in one run, see section 2 |
| Unsupported WIT feature | The item and the issue that tracks it |

**Cache key.** Library builds return before the Core cache lookup today, so
component builds have no artifact cache. A WIT-first build that adds one
must hash the following, in this order, as length-prefixed fields:

1. the existing source graph key and compiler digest
   ([ADR 0334](0334-binary-core-and-incremental-cache.md));
2. the tag `wit`, the resolver schema version and canonical world ID;
3. for every file in the resolved graph, sorted by root-relative path with
   `/` separators, the path and SHA-256 of its bytes. This includes files
   whose items were not selected;
4. the target, build options and embedded policy records (section 7).

The key contains no absolute path, modification time or directory order. The
files are read once. The same bytes are hashed and parsed.

### 2. Names and conformance

**Imports.** An imported interface becomes a virtual module:

| WIT | Shiki |
| --- | --- |
| `import acme:store/kv@1.2.0;` | `import wit.acme.store.kv` |
| Function `get-item` | `kv.get_item` |
| `record cache-entry` | `kv.CacheEntry` |
| World-level `import now: func() -> s64;` | `import wit.world`, then `world.now()` |
| Both `@1.2.0` and `@2.0.0` in one world | `wit.acme.store.kv_v1_2_0` and `wit.acme.store.kv_v2_0_0`; the unsuffixed name is an error that lists both |

Names use the conversion already in the importer: `snake_case` functions and
fields, `PascalCase` types and cases, with a `wit_`, `Wit` or `Case` prefix
for reserved names. Two WIT names that produce one Shiki name are an error.
The older `wit-bindings` output keeps its numeric suffixes for
compatibility.

The virtual module is ordinary Shiki source: type declarations, and function
stubs whose body panics. Stage 2 replaces each stub with the import wrapper
by `(module, function)` identity. The frozen frontend therefore checks calls
without knowing about WIT. `shiki wit-bindings` gains a mode that writes the
same files under `wit/` for the editor and `shiki check`. During a build, a
file already at such a path must equal the generated text, otherwise the
build stops and says it is stale. Any other local module under `wit` is
rejected with `--wit`.

**Exports.** World-level functions are `pub fn` declarations of the entry
module. An exported interface is implemented by a module that the entry
module imports. Its last path segment is the interface name in
`snake_case`. If two exported interfaces share a name, use
`<package>_<interface>`, then `<namespace>_<package>_<interface>`. A world
with one exported interface and no exported functions can use the entry
module itself.

**Matching.** Build a map from `WorldKey` and function name to the Shiki
declaration. Use it for every later step. The rules are:

| Item | Rule |
| --- | --- |
| Function | Matched by interface ID and name. Declaration order is irrelevant. |
| Parameters | Matched by position. The converted names must agree. A Shiki parameter named `_` matches any name. |
| Record | Matched by field name. Shiki order can differ. Each lift and lower uses the WIT offset of the named field. |
| `variant`, `enum`, `flags` | Names must agree in the same order, because the order determines the ABI value. |
| Named type | One WIT type ID maps to one Shiki type in the whole build. |

Missing, extra, duplicate and mismatched items are errors. An extra item is
a `pub fn` in a module that implements an exported interface but is absent
from the interface. In the entry module, an extra `pub fn` is an error only
if world-level exports are implemented there. Every mismatch shows both
types. This replaces `api.iter().zip(...)`, and also the positional use of
parameter, field and case rows in `component.shiki`. Code-first builds use
the same map and must keep their output byte for byte.

### 3. Type mapping

| WIT | Shiki | Notes |
| --- | --- | --- |
| `s64` | `Int` (`I64` is the same type) | |
| `u8`, `u16`, `u32`, `u64` | `U8`, `U16`, `U32`, `U64` | #671 adds these to the importer |
| `s8`, `s16`, `s32` | `I8`, `I16`, `I32` | #671 |
| `f32`, `f64` | `F32`, `F64` | |
| `bool`, `char`, `string` | `Bool`, `Char`, `String` | |
| `list<T>` | `Array[T]` | |
| `option<T>`, `result<T, E>` | `Option[T]`, `Result[T, E]` | A missing arm is `Unit` |
| `tuple` with 2 to 12 elements | Tuple | |
| `record`, `variant` | `pub struct`, `pub enum` | A case with several values carries one tuple |
| `enum` | `pub enum` with unit cases | |
| `flags` | `EnumSet[E]` | `E` is a generated `pub enum` in declaration order |
| `resource` | Section 6 | |

WIT-first code can also use the code-first encodings of ADR 0330 where the
WIT type is the encoded one. Examples are `I128` for `tuple<u64, u64>`,
`F16` for `f32` and `Map[K, V]` for `list<tuple<K, V>>`. Generated imports
always use the table above.

**Integers.** There is no implicit conversion. A `u32` is never an `Int`.
Memory accesses use 1, 2, 4 or 8 bytes at natural alignment. A flat `i32`
slot can hold bits above the declared width. Lifting takes the value modulo
2^width and then sign-extends signed types, as the Canonical ABI requires.
Lowering zero-extends or sign-extends. #671 mentions rejecting out-of-range
bits. That applies to host values before lowering, where the Shiki type
already excludes them. It must not turn dirty upper bits from a guest into an
error. The biased Core representation of `U64` is converted at the boundary
and never leaves it.

**Discriminants.** Widths are 1 byte up to 256 cases, 2 bytes up to 65,536
and 4 bytes beyond that. A value outside the cases traps. The existing rule
that a `bool` must be 0 or 1 stays, although the Canonical ABI accepts any
nonzero value. A conforming host always lowers 0 or 1. Relaxing the rule
needs its own decision.

**Enums.** Code-first builds keep emitting `variant` for unit-only enums, so
existing WIT does not change. In WIT-first builds a unit-only Shiki enum
matches either WIT form.

**Flags.**

| Labels | Size and alignment | Used bits of the last unit |
| ---: | ---: | --- |
| 1–8 | 1 byte | 8 labels fill it |
| 9–16 | 2 bytes | 16 labels fill it |
| 17–32 | 4 bytes | 32 labels fill it |
| 0 or 33 and more | Rejected by the resolver | |

* Label *i* is bit *i*. A flat value uses one `i32`.
* Lift masks unknown bits to zero, which matches the Canonical ABI and the
  normalized form of [ADR 0110](0110-enum-set-and-map.md). Lower writes zero
  in unused bits.
* The locked validator rejects empty flags and more than 32 labels.
  `wit-parser` alone does not, so the resolver performs this check.
* Code-first builds emit `flags` for `EnumSet[E]`, named after `E`. If the
  same `E` also crosses as a plain value, the build reports `SHK-B001`,
  because both WIT types would need the same name.
* `EnumSet` has no Stage 2 lowering today. #672 adds it before the ABI.

**Refined types.** WIT cannot express a refinement, so the wrapper checks it
each time a value enters Shiki code. This covers export parameters and import
results, at any depth, and also values that the caller claims are valid.

* A WIT-first export module can declare its own refined struct for a WIT
  `record`. A newtype matches either its base type or the code-first record
  with one `value` field.
* Imported interfaces normally get plain types. To refine one, declare it in
  an optional `wit_types` module, which cannot import `wit.*` modules. The
  generated module then declares an alias to that type. The unrefined shape
  must match.
* The value is lifted completely, then the generated `Name@try_from` runs
  for inner types before outer types. The user body never sees an unchecked
  value.
* A failed check traps, both for an export parameter and an import result. It
  never becomes the `error` arm of a WIT `result`. To handle invalid data,
  declare the plain type and call `try_from` in Shiki code.
* Values lowered from Shiki already satisfy their refinement.
* `Wit.call` still refuses refined types while decoding (`SHK-T011`). If a
  later issue allows them, a failed check must produce the outer `Err`.

### 4. Effects and errors

| Path | Shiki signature for WIT `func(k: string) -> result<s64, e>` |
| --- | --- |
| Typed import in a component | `fn get(k: String) -> Result[Int, E] effects { Unsafe }` |
| `wit-bindings` for `Wit.call` | `async fn get(k: String) -> Result[Result[Int, E], String] effects { Async, Unsafe }` |

A typed import is synchronous and has no extra `Result`. The outer `Result`
belongs to the dynamic host, which can deny or fail a call without ending
the caller.

`Unsafe` is the label for code outside Shiki's control, as with `extern "C"`
([ADR 0350](0350-user-extern-c-ffi.md)). A label per interface would require
the frozen effect list to change. User-defined effects do not fit either,
because they name operations that need a handler. A caller without `Unsafe` in
its row gets the existing `SHK-E001`.

WIT-first exports can declare `Unsafe` and the effects of the standard
operations that section 7 allows for the selected world. `Async` is
rejected. Code-first exports stay pure.

Failures have three separate levels:

| Level | Examples | In a component | Through `Wit.call` |
| --- | --- | --- | --- |
| Business result | WIT `error` arm | `Err(e)` | Inner `Err(e)` |
| Contract violation | Invalid UTF-8, pointer, `char` or discriminant; failed refinement; stale resource; reentry | Trap | Outer `Err(String)` |
| Host failure | Denied call, fuel, memory, timeout, guest trap | Trap, or never started | Outer `Err(String)` |

A trap cannot be caught in Shiki, runs no `defer` inside the guest and makes
the instance unusable. A trap in an imported component ends the composed
call. No layer converts a trap to a WIT `error`.

### 5. Linear memory and arena lifetimes

#### Today's byte map

Both maps come from `component.shiki`, `wasmgc.shiki` and
[adapter.wat](../crates/shiki-cli/src/backend/wasip2/adapter.wat). All words
are little-endian `i32` unless noted.

| Bytes | Library | WASI command or proxy |
| --- | --- | --- |
| 0 | End of UTF-8 input | iovec pointer; also UTF-8 end and argument or environment count |
| 4 | — | iovec length |
| **8** | **Arena cursor, relative to byte 32** | **I/O result (bytes read or written)** |
| 12 | — | Opened descriptor, codec failure flag, diagnostic loop index |
| 16 | — | Scratch cursor, absolute, starts at 128 |
| 20 | — | First fault site |
| 24 | Frame depth | Frame depth |
| 28 | — | JSON diagnostics flag |
| **32** | **Arena starts** | Quote mode |
| 36 | arena | Start of the current output segment |
| 40, 48, 56 | arena | `i64` trap operands; 40 also receives `clock_time_get` |
| 64–87 | arena | Decimal digit buffer |
| 88, 92 | arena | Random and clock grants |
| 96, 100, 104 | arena | Read, create and modify preopen descriptors |
| 108 | arena | Write failure flag |
| 112 | arena | Debug suppression |
| 116 | arena | Unused here. Reserved for the Phase 15 exit code. |
| **120** | arena | **Highest reserved page, zero-based** |
| 124 | arena | Fault recorded flag |
| **128…** | arena | **Scratch area, grows on demand** |

A combined module would corrupt memory without any reentry. An I/O result
would overwrite the arena cursor at byte 8, and an arena value at 32–127
would overwrite grants and fault state. Scratch data at 128 would overwrite
live arena values. The adapter allocates from page `word[120] + 1`, but the
library arena never updates that word, so an arena above one page would also
overlap the adapter.

#### Unified layout

Zero-import library modules keep their current layout and bytes. Commands and
proxies keep theirs. A module with at least one component import uses this
layout from the start (#669), even if it does not use WASI, so #680 does not
move anything:

| Bytes | Owner and use |
| --- | --- |
| 0–127 | WASI control words with the meanings above. Byte 8 is only the I/O result. Bytes 0 and 24 keep the uses both sides share. |
| 128 | Arena cursor, absolute, starts at 256 |
| 132 | Call state: 0 idle, 1 running, 2 importing, 3 returned |
| 136 | Base of the open WASI scratch frame, or 0 |
| 140–255 | Reserved, zero |
| 256… | One stack of regions, in last-in first-out order |
| Page `word[120] + 1` and above | Adapter pages for the duration of one adapter call |

* Arena growth sets `word[120]` to the maximum of its value and the last
  page of the new end. Nothing decreases it.
* No linear allocation happens between the return of an adapter call and the
  end of copying its result into GC values.
* The scratch base is a value, not the constant 128. A WASI operation opens
  a frame at the 16-byte aligned cursor, runs, copies its result to GC
  values and closes the frame. Commands use the constant base 128 and stay
  byte-identical. Code that assumes 128 today includes the filestat buffer
  at 128, the scratch start at 192 for network calls, the initial values of words 16
  and 36, and the Phase 15 runtime.
* Every bounds check uses the lower limit of its layout (32 or 256) and
  64-bit arithmetic.

#### Region lifetimes

| Region | Opened | Closed |
| --- | --- | --- |
| Export input | By the host through `cabi_realloc`, in state 0 | After all parameters are copied to GC values, before refinement checks and the body |
| Import temporary | Before lowering import arguments. The wrapper keeps the cursor in a Wasm local. | After the result is copied to GC values. The cursor returns to the saved value. |
| WASI scratch | At the start of a standard operation | At its end |
| Export return | After the body, for an indirect result | By `cabi_post_*` |

An import call performs these steps: save the cursor; lower arguments and,
if needed, the parameter area and return area; set state 2; call; set state
1; lift the result; restore the cursor; check refinements. The host can use
`cabi_realloc` during state 2, and that memory is released by the same
restore. Ten thousand calls in one export must not increase the memory size
after the first iteration.

`GuestImport` differs from `GuestExport`. More than 16 flat parameters use
one pointer. A result with more than one flat value uses a return pointer
supplied by the caller and appended as the last parameter.

The pointer-based path for string concatenation keeps its inputs alive until
post-return. It remains limited to zero-import modules.

#### Reentry

| From | Event | To |
| --- | --- | --- |
| 0 | Export entry | 1 |
| 1 | Import call | 2 |
| 2 | Import return | 1 |
| 1 | Direct result | 0 |
| 1 | Indirect result | 3 |
| 3 | `cabi_post_*` | 0 |

Any other transition traps, except the nested destructor in section 6.
`cabi_realloc` is valid in states 0 and 2 only.
Component hosts also reject reentry, but a Core module used without a
component host has no such check, so the guest keeps its own.
`cabi_post_*` calls no imports, because the Canonical ABI clears `may_leave`
while it runs.

#### Function indices

Let *N* be the number of Core function imports, *R* the number of runtime
functions, and *F* the number of program functions.

```text
import i           = i                 0 <= i < N
runtime(id)        = N + id            0 <= id < R
program function f = N + R + f         0 <= f < F
helper h           = N + R + F + h
```

| Module today | N | R | First program function |
| --- | ---: | ---: | ---: |
| Library | 0 | 3 | 3 |
| Host-run WasmGC | 3, plus `math` and `take` if used | 0 | 3–5 |
| WASI with *k* extra system calls | 4 + *k* | 10 | 14 + *k* |

Frame, trap and print are imports in the second row and runtime functions in
the others. The emitter builds one table from symbolic names to indices after
the import list is known. Calls, element segments, `ref.func`, start and
exports read the table. Literal indices such as `call(8 + offset)` are
removed. Phase 15 adds a runtime function, which changes *R* and nothing
else. Imports follow resolver row order.

### 6. Resources

#### Shiki surface

A resource `bucket` in an imported interface becomes:

```shiki
pub struct BucketRef { cell: U32 }
pub affine struct Bucket { pub handle: BucketRef }

pub fn bucket_new(name: String) -> Bucket effects { Unsafe } { panic("import") }
impl BucketRef {
  pub fn get(local self: Self, key: String) -> Int effects { Unsafe } { panic("import") }
}
pub fn bucket_drop(b: Bucket) -> Unit effects { Unsafe } { panic("import") }
```

| WIT | Shiki |
| --- | --- |
| `own<bucket>` | `Bucket`, moved on use ([ADR 0020](0020-affine.md)) |
| `borrow<bucket>` | `local` parameter of type `BucketRef`, passed as `b.handle` |
| Constructor, static function | Module functions |
| Method | Method of `BucketRef`: `b.handle.get("k")` |

The two types are needed because a `local` parameter does not borrow an
affine value. The current checker treats passing `b` to
`fn size(local b: Bucket)` as a move. Reading a copyable field leaves the
owner in place ([ADR 0195](0195-affine-mutable-bindings-and-field-reads.md)),
so `b.handle` works in the frozen checker. That checker also rejects using
`b` after a move, constructing either type in another module, and storing a
`Bucket` in an array or ordinary struct.

It does not reject a saved `BucketRef` that outlives its owner, or one
returned from a function. #679 adds both checks to Stage 2:

* A `BucketRef` can only be a call argument or method receiver. Binding,
  returning, storing or capturing it is `SHK-T016`.
* The runtime check below still catches any stale reference.

The first version supports `own` as a parameter, a result, and directly
inside `option`, `result` and `tuple`. In a `list`, `record` or `variant` it
is an unsupported feature. `borrow` in a result is invalid WIT.

#### Runtime representation and release

`cell` in the source above is a placeholder. In Core, a `Bucket` and every
`BucketRef` made from it point to one GC cell with a handle and a state of
live, moved or dropped. A use, transfer or drop first checks for live, then
changes the state if it consumes the value. A stale reference therefore traps
even if the host has reused the numeric handle.

* Passing `own` marks the cell moved before the import call. The callee owns
  the resource even if it later traps.
* Dropping marks the cell dropped before calling `[resource-drop]`.
* The compiler inserts a drop for each owner that is still live when its
  scope ends. This covers normal end, `return`, `?`, `break`, `continue`,
  assignment over a live value and an unused temporary. Discarding an affine
  value is legal in ADR 0020, so the source checker needs no change.
* The implicit drop occupies the owner's place in the `defer` stack. Cleanup
  runs in reverse order, so a later `defer` can still use the resource. A
  `defer` that contains `bucket_drop(b)` moves `b` when registered. Use the
  implicit drop or an explicit final call instead.
* A trap runs no guest cleanup. The host destroys the store, which releases
  all handles and runs host destructors.
* No finalizer or GC timing is involved. A build that cannot place a drop on
  every exit fails.

A `borrow` parameter received by an export becomes a cell that is live until
the call returns. For a resource of another component, the wrapper drops the
borrowed handle before returning. The host traps if it is missing.

#### Exported resources

The representation given to `[resource-new]` is an `i32`, but Shiki state is
a GC value. Each exported resource type has a guest table:

* A slot contains the GC state, a generation and a free-list link. The `rep`
  holds a 16-bit slot index and 16-bit generation. A slot whose generation
  would wrap is retired. The table has at most 65,535 slots. Creating
  another traps.
* `own` parameters use `[resource-rep]` to find the slot. Methods receive
  the `rep` directly. Both check the generation.
* `pkg:name/iface#[dtor]name` takes the state out of its slot, increases the
  generation, then runs Shiki cleanup. A call with a stale `rep` traps.
* A destructor called by the host is an export entry, from state 0 to 1 and
  back to 0.
* `[resource-drop]` on a resource defined by the same component calls the
  destructor synchronously. The wrapper therefore marks the slot as
  releasing, runs the Shiki cleanup, then calls `[resource-drop]`. The nested
  destructor sees the mark, frees the slot and returns. It allocates nothing
  and does not change the call state. This is the only permitted nested
  entry.
* Passing `own` of a locally defined resource to an import is rejected in the
  first version. The callee could drop it and enter the destructor during
  state 2.
* Mutable state inside a resource needs `Cell` in Wasm GC (#640).

#### Dynamic hosts

`Wit.call` keeps creating an instance per call. A handle from it would be
invalid at once, so signatures with resources are rejected there. #679 adds a
session API on top of #674:

* `open` creates one store and instance under a grant. Calls name the
  session. `close` destroys them. Closing twice is a no-op.
* A resource value holds `(session, generation, type ID, index)`. All four
  are checked before entering the guest. A mismatch is an outer `Err`.
* A session serves one call at a time. A second concurrent call returns
  `Err`, corresponding to `BUSY` in ADR 0349.
* Closing, task cancellation, scope exit and process exit release all
  resources. A trap closes the session, and later calls return `Err`.
* Limits come from the policy: `max_sessions` and `max_resources` per
  session. Both default to 0, which denies sessions.
* Session values are affine and cannot be sent to another task.

### 7. Policy and security

#### GC-capable host

General components need a second engine. #670 evaluates a separate helper
executable that uses the Wasmtime Component API. The default CLI does not
link it, and Wasmi stays the default. These requirements hold for whatever
packaging #670 selects:

| Control | Requirement |
| --- | --- |
| Selection | `"engine": "wasmtime"` in a `wit_modules` entry. There is no fallback in either direction. A missing helper is an `Err` that names it. |
| Location | Installed beside the CLI or given by an explicit absolute path. Never searched in `PATH`. A version handshake precedes the first request. |
| Authority | Empty component linker. A component with any import is rejected before instantiation. No preopens, sockets, inherited environment or arguments. Only the request pipes are inherited. |
| Grant | Checked in the parent against the interface, module and `exports`. The parent sends module bytes, not a path, and checks the component's types against the WIT. |
| Fuel | 10,000,000 per call, including initialization |
| Linear memory | 32 MiB, one memory and one table with 4,096 elements per Core instance |
| GC heap | A separate cap, initially 32 MiB. #670 must show that the locked engine enforces it. |
| Data | 64 KiB in and 64 KiB out |
| Module size | 4 MiB for Wasmi. #670 sets the limit for the helper. |
| Compilation | Wall time and memory limits. Compilation cannot be interrupted, so the parent kills the process. |
| Initialization | No start function in the initial version, as in the Wasmi path. The rule also covers every nested Core module. |
| Time | The policy's `timeout_ms` covers the whole request. |
| Cancellation | Epoch interruption, then process termination after a short grace period. The caller never receives a late result. |
| Cache | No serialized native code is accepted from users. |

#670 can lower the limits or raise them with measurements. It cannot remove a
control. A composed component has several Core modules, so limits apply to the
whole store as well as to each instance.

**Native AOT (#676).** Component calls are new operations named
`shiki_host_v2_component_*` in the host provider, not in the computational
provider of ADR 0313. They follow ADR 0349: 64-bit handles with generations,
grants bound at creation, ticket cancellation, copied results and one close.
Contract violations map to `INVALID`, closed sessions to `CLOSED`, a busy
session to `BUSY`, missing grants to `DENIED` and guest failures to
`FAILED`. The interpreter and Native AOT use the same helper and must return
the same text for the same failure.

#### WASI in custom worlds

A custom world can list `wasi:*` imports. They supply standard operations.
They do not become callable modules.

* `import wit.wasi.…` is an error that names the standard operation to use,
  such as `Clock` or `Random`. The checks in `--policy` would otherwise be
  optional.
* The rule uses the resolved package ID, so a renamed `use`, an `include` or
  an alias cannot avoid it. A non-WASI interface whose signatures use
  `wasi:*` types is rejected for the same reason.
* Only the trusted adapter imports `wasi:*`. The build compares the final
  component's imports with the world and with the adapter's list.
* A standard operation is available if its effect is declared, its WASI
  interface is in the world and its grant is present. If the interface is
  missing, the build reports `SHK-B001` with its name.
* An import that the program does not use is removed. The result still fits
  the world.
* The adapter supports `wasi:*@0.2.x`. The build compares the types it uses
  with those in the selected package and emits the world's version.

A library has no command environment that could carry runtime grants. Its
policy is therefore given to the build and embedded as constants, as ADR 0337
does for network rules:

* `build --target component --wit … --policy FILE` is valid if the world
  imports `wasi:*`. Otherwise `--policy` remains an error.
* No policy denies every operation. Proxies permit clocks and random values
  without a policy, and custom worlds do not copy that default.
* Files use preopens with the guest names `shiki-read`, `shiki-create` and
  `shiki-modify`. A missing name is a denied operation. No host path or
  secret is embedded.
* Changing a grant needs a rebuild, and the embedded records are part of the
  cache key.
* The host can only restrict further. These checks bind compiler output.
  They do not protect a host from a component built by another tool.

The adapter for libraries does not contain `_start`, `wasi:cli/run` or
`proc_exit`.

### 8. Changes to earlier ADRs

| ADR | Existing rule | Change | Migration |
| --- | --- | --- | --- |
| 0335 | `wasip2` builds a command with `_start` and `wasi:cli/run` | None. #680 adds a separate library adapter. | None |
| 0335 | Adapter starts above the page at byte 120 | Library modules with imports now maintain that word | None for commands |
| 0335 | Build embeds no grants | Custom worlds embed grant classes, not paths or secrets | Applies only to `--wit` builds |
| 0336 | World is always `shiki:library/library` | `--wit` selects another contract | Without `--wit`, output stays byte-identical |
| 0336 | No imports, so no reentry | Imports, call state and saved cursors | Zero-import modules keep the 32-byte header |
| 0336 | Function rows in declaration order | Rows with explicit WIT and Shiki names | Internal interface; host and compiler change together |
| 0336 | `EnumSet` rejected | WIT `flags` | Programs that failed now build |
| 0336 | Component build rejects effects | WIT-first exports allow `Unsafe` and permitted host effects | Code-first exports stay pure |
| 0337 | A `handle` function selects the proxy world | None. `--wit` is not valid with `wasip2`. | None |
| 0337 | Network records embedded at build | The same method for all grants in custom worlds | None |
| 0337 | Proxies without a policy allow clocks and random values | Not extended to custom worlds | None |
| 0349 | Native operations | New component operations under new names | No version change |
| 0356 | WASI and WIT 0.3 deferred | Unchanged. The resolver rejects them. | A later ADR and target |

Existing `wit-bindings` output, `Wit.call` policies and `Wit.apply` keep
working. #671 and #672 accept more WIT files and do not change generated code
for files accepted today.

## Alternatives rejected

* **Outer `Result` on typed imports.** A component cannot catch a trap, so
  the `Err` would never occur.
* **An effect label per interface.** This needs a change to the frozen effect
  list. A later language edition can refine `Unsafe` without changing the ABI.
* **Rejecting unknown flag bits.** The Canonical ABI ignores them, and a
  strict guest would fail with a conforming host.
* **Moving the WASI words instead of the arena.** Commands, the adapter and
  the Phase 15 runtime all depend on those addresses.
* **A second linear memory for the arena.** The Canonical ABI options name a
  single memory, and string copies would cross memories in each wrapper.
* **Resource handles from `Wit.call`.** The instance is gone when the call
  returns.
* **Linking Wasmtime into the default CLI.** This increases its size and
  build time for all users before #670 has measured either.
* **Raw `wasi:*` bindings with a warning.** The policy would depend on users
  noticing the warning.

## Phase 16 Invariant Checklist

Cite these IDs in pull requests. A change to one needs an amendment to this
ADR.

**Compatibility**

- [ ] **C1** Without `--wit`, WIT, component and browser output is byte-identical to the previous compiler for programs that already built. (#668, #669, #672, #673, #675, #677, #680)
- [ ] **C2** `wasm` and `wasip2` output does not change because of Phase 16. (#669, #680)
- [ ] **C3** The 33 frozen Stage 0 files and `stage0-seed.json` are unchanged, and Stage 2 equals Stage 3. (#668–#680)
- [ ] **C4** Builds run offline without rustc, Cargo or external Wasm tools. (#668, #673, #675, #677, #679, #680)

**Resolution**

- [ ] **R1** One resolver schema serves the generator, bindings and hosts. (#668, #671–#675)
- [ ] **R2** Names and types decide every match. No positional pairing of functions or fields remains. (#668, #673, #675)
- [ ] **R3** All missing, extra, duplicate and mismatched items are reported with positions. (#668, #673)
- [ ] **R4** The cache key covers the bytes of the whole WIT graph and the selected world, without absolute paths or times. (#668, #673)
- [ ] **R5** Versions match exactly. WIT async features and WASI 0.3 are rejected. (#668)

**Types**

- [ ] **T1** Fixed-width integers keep their type. Flat values are reduced modulo 2^width. (#671, #675)
- [ ] **T2** Flags work for 1, 8, 9, 16, 17 and 32 labels. Zero and 33 are rejected. Unknown bits are masked and unused bits are written as zero. (#672, #677)
- [ ] **T3** An invalid discriminant, `char`, UTF-8 string or range traps before user code sees it. (#671, #672, #675, #677)
- [ ] **T4** Every value that enters Shiki code passes its refinement check, including import results. A failure traps and never becomes a WIT `error`. (#673, #675, #677)

**Effects**

- [ ] **E1** Typed imports require `Unsafe` and have no outer `Result`. `Async` and the outer `Result[T, String]` belong only to dynamic calls. (#675, #677)
- [ ] **E2** Business errors, contract violations and host failures stay distinct. (#674–#677)

**Memory**

- [ ] **M1** Every function index comes from the table of section 5. No literal index remains. (#669, #675)
- [ ] **M2** Modules with imports use the unified layout. Bytes 0–127 belong to WASI and the arena starts at 256. (#669, #680)
- [ ] **M3** Import temporaries are released after copying to GC values. Ten thousand calls do not grow memory. (#669, #677)
- [ ] **M4** An export return stays intact until `cabi_post_*`. (#669, #677)
- [ ] **M5** Every illegal state transition traps. (#669, #675)
- [ ] **M6** Arena growth updates byte 120, and no arena, scratch or adapter range overlaps. (#669, #680)

**Resources**

- [ ] **O1** Each `own` is moved or dropped exactly once on every non-trapping exit. (#679)
- [ ] **O2** Use after drop, double drop and an escaping borrow fail at compile time where Stage 2 can prove them, and otherwise trap. (#679)
- [ ] **O3** A trap releases all resources by destroying the store. (#674, #679)
- [ ] **O4** Dynamic handles check session, generation, type and index. `Wit.call` without a session rejects resources. (#674, #679)

**Security**

- [ ] **S1** The second engine is opt-in per grant, never a fallback, and starts with an empty linker, no ambient authority and inherited pipes only. (#670, #674, #676)
- [ ] **S2** Fuel, linear memory, GC heap, data, module size, compile time, initialization and wall time are all limited, with a test for each. (#670, #674)
- [ ] **S3** Cancellation ends the guest, by killing the helper if required. (#674, #676)
- [ ] **S4** User code cannot name a `wasi:*` interface. The final component's imports are a subset of the world and the adapter's list. (#675, #680)
- [ ] **S5** A custom world without a policy denies every WASI operation. No path or secret is embedded. (#680)
- [ ] **S6** The interpreter and Native AOT agree on results, errors and cancellation. (#676)

**Evidence**

- [ ] **V1** Composition with `wac` and execution in Wasmtime are separate test results. At least one case uses records and lists on the GC path, not the string path. (#678)
- [ ] **V2** Each issue adds the failing cases for the invariants it cites. (#668–#680)
