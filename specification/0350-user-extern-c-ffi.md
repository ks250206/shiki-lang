# ADR 0350 — User C imports in Stage 2 Native AOT

Phase 13.2b ([#601](https://github.com/ks250206/shiki-lang/issues/601)),
2026-12-21. The executable uses the platform C calling convention. The
host owns the policy and must trust the actual prototypes, libraries,
dependencies, constructors, search environment and toolchain. No binary
symbol table proves a C prototype. Native code has full process privileges.

[ADR 0375](0375-extern-c-output-arrays-and-handles.md) extends the source
rules below: up to eight parameters, output arrays, C `int` and an element
limit for each grant.

## Source and ABI

Use an ASCII function identifier other than `main`, zero to two ordinary
parameters, an explicit scalar result and `effects { Unsafe }`. Native AOT
reserves the `shiki_` prefix for internal symbols, including generated
trampolines. This restriction applies to every user import and every
export of a selected static archive.

The caller declares `Async` and `Unsafe`. A direct `await` produces
`Result[T, String]`.
The call itself is synchronous. The C implementation must return normally
and support every admitted input. No suspension, callbacks, retained
pointers, exceptions, panics or long jumps across the call are allowed.

| Shiki | Policy | C argument and result | Conversion and ownership |
| --- | --- | --- | --- |
| Int, I64 | Int | int64_t | Signed 64 bits by value, including both extrema. No truncation or platform-long conversion. |
| Bool | Bool | uint8_t | Pass 0 or 1. Zero-extend the unsigned byte on return. Reject 2 through 255 before constructing Bool. |
| F32 | F32 | float | IEEE binary32 by value. Narrow the internal double for the call and widen the result exactly. |
| F64 | F64 | double | IEEE binary64 by value. |
| Array[T] for a scalar above | Array with the canonical element spelling, e.g. Array[Int] | const T * followed by size_t | Input only. Borrow a typed contiguous copy for the duration of the call. The count is in elements. |
| Other integers, Unit/void, String, Slice, raw pointers, records, nested arrays, array returns | — | — | Rejected at the declaration. No implicit integer promotion or string encoding. |

Arrays have a limit of 65,536 elements each. A zero count permits no
dereference. Read each logical element, including packed storage, into
aligned temporary storage. The runtime owns both the original value and
the copy through return. Free all copies on success, invalid result and
partial allocation failure. On allocation failure use the normal runtime
trap and frame cleanup. The callee must neither mutate nor free an input.

## Authority and linking

| Target or phase | Decision |
| --- | --- |
| Native 64-bit Linux, macOS and Windows MSVC | With no build policy, resolve shared libraries lazily using the executable's `--policy FILE`. No implicit user libraries or bare-name search. |
| Linux and macOS static link | Pass `--policy FILE` to `build --target native --pipeline core` for an indexed non-thin archive per grant. Use matching PIC objects and unique symbol names. Give the resulting executable its own grant for the same resolved archive path. |
| Windows static link, standalone object export with calls, JIT, Wasm and GPU | Outside this decision. Static archive selection and bare object export with calls fail before publication. |
| Pure programs and unused declarations | No user archives, loader or new system libraries. |

The implementation has been verified on x86-64 Linux. The dynamic loader
also targets Windows MSVC and macOS. Validation on both platforms,
including static linking on macOS, is pending.

Each `c_functions` entry is keyed by the **local** symbol name and has
`library`, ordered `params` and scalar `result`. Resolve relative paths
against the policy's parent directory. Authorize the precise signature
before loading or calling. Only process options before `--` supply grants.
A build grant allows static linking, including any linked initializers.
It grants no runtime calls. The static executable compares the build and
runtime archive paths after lexical normalization by `std::path::absolute`.
It neither reopens the archive nor follows symlinks for this comparison.
Different normalized paths fail closed even when they name the same file,
for example through a symlink or a retained `..` component. Moving a build
tree can therefore change a static binary. Dynamic binaries contain no
policy path. The ordinary OS loader resolves transitive dependencies.

Use the first occurrence in verified Core function, block and instruction
order. Copy each selected archive once to a numbered staging file, check
its symbol index, and pass the staged names as separate arguments after
the objects and before the distribution archive and system libraries.
Static calls go through typed trampolines in a separate C translation
unit. Only this unit refers to foreign symbols by their linker names,
so runtime-local functions and data cannot capture those references.
No whole-archive loading or shell expansion. Libraries with ambiguous or
interposing symbols and cyclic archive dependencies are outside the
contract. Use a matching trusted toolchain and archive set.

Core records a typed operation per declaration and verifies every
`Perform` against it. The private C adapter generates an exact
nonvariadic prototype, restoring a dynamically resolved function pointer
to that type before calling it. The executable pins loaded libraries for
its lifetime. The private loader shares the prebuilt native archive for
distribution. It uses neither computational v1 packet dispatch nor
[Host Provider v2](0349-host-provider-abi-v2.md) handles. Runtime and Slot
ABI v3 remain private. The user ABI exposes no Slot, Frame, Context or
compiler bootstrap service.

## Diagnostics

* `SHK-P001` points to an unsupported convention or variadic syntax.
  `SHK-E001` reports missing effects, `SHK-T002` a missing return type,
  and `SHK-T011` an invalid ABI at the declaration name. Ordinary
  argument mismatches use `SHK-T001` at the offending expression.
* An invalid build policy is `SHK-I005`. Reserved symbols, static permission
  denial, mismatched signatures, unreadable archives and missing exports are
  `SHK-B002` at the declaration name. The system linker reports other
  unresolved dependencies as `SHK-B002` before publication.
* A malformed executable C policy stops startup with `SHK-R006` before
  source execution. Missing permission, a mismatched grant, oversized
  array, loader error, missing dynamic symbol or invalid Bool produces
  `Err(String)` at the await, as in the interpreter. Ordinary results
  have no synthetic diagnostic span.

Run `cargo build --release -p shiki-providers` then
`cargo test -p shiki-cli --test selfhost_user_c -- --test-threads=1`.
The fixture compares the C client, Stage 0 interpreter, and Stage 2
`core` and `auto` executables and checks failure phases separately.
