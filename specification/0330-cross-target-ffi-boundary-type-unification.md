# ADR 0330 — Cross-target FFI boundary types

Accepted for Phase 8.3, issue #433.

## Decision

Generate the public types and their conversions from the checked signature of each exported function. Stage 2 checks the entry and the host emits the binding. The same host generators serve the development CLI. No change to the frozen seed, command ABI or ownership of foreign buffers is required.

| Shiki | TypeScript output | Python | Rust | C# (.NET 8) | WIT |
| --- | --- | --- | --- | --- | --- |
| `Bool` | `boolean` | `bool` | `bool` | `bool` | `bool` |
| `Int`, `I64` | `bigint` | `int` | `i64` | `long` | `s64` |
| `I8` | `bigint` | `int` | `i8` | `sbyte` | `s8` |
| `I16` | `bigint` | `int` | `i16` | `short` | `s16` |
| `I32` | `bigint` | `int` | `i32` | `int` | `s32` |
| `I128` | `bigint` | `int` | `i128` | `Int128` | `tuple<u64, u64>` |
| `U8` | `bigint` | `int` | `u8` | `byte` | `u8` |
| `U16` | `bigint` | `int` | `u16` | `ushort` | `u16` |
| `U32` | `bigint` | `int` | `u32` | `uint` | `u32` |
| `U64` | `bigint` | `int` | `u64` | `ulong` | `u64` |
| `U128` | `bigint` | `int` | `u128` | `UInt128` | `tuple<u64, u64>` |
| `F16`, `BF16`, `F32` | `number` | `float` | `f32` | `float` | `f32` |
| `F64` | `number` | `float` | `f64` | `double` | `f64` |
| `Char` | `string` | `str` | `char` | `Rune` | `char` |
| `String` | `string` | `str` | `String` | `string` | `string` |
| Bytes (`Array[U8]`) | `ReadonlyArray<bigint>` | `list[int]` | `Vec<u8>` | `byte[]` | `list<u8>` |
| `Array[T]` | `ReadonlyArray<T>` | `list[T]` | `Vec<T>` | `T[]` | `list<T>` |
| `Set[T]` | `ReadonlySet<T>` | `list[T]` | `Vec<T>` | `T[]` | `list<T>` |
| `Map[K,V]` | `ReadonlyMap<K,V>` | `list[tuple[K,V]]` | `Vec<(K,V)>` | `(K,V)[]` | `list<tuple<K,V>>` |
| `Option[T]` | `Option<T>` | `Some[T]` or `None` | `Option<T>` | `Option<T>` | `option<T>` |
| `Result[T,E]` | `Result<T,E>` | `Ok[T]` or `Err[E]` | `Result<T,E>` | `Result<T,E>` | `result<T,E>` |
| `(A,B,…)` | `readonly [A,B,…]` | `tuple[A,B,…]` | `(A,B,…)` | `(A,B,…)` | `tuple<A,B,…>` |
| public struct | readonly interface | frozen dataclass | struct | sealed record | record |
| public enum | tagged union | tagged class | enum | derived records | variant |

Type variables stand for recursively translated types. The outer Rust call returns a separate `Result<_, String>` for traps. WIT omits a unit return and uses empty result arms for `Unit`. A character contains exactly one Unicode scalar.

## Numeric representation

An unsigned n-bit integer is in [0, 2ⁿ − 1]. A signed one is in [−2ⁿ⁻¹, 2ⁿ⁻¹ − 1]. TypeScript inputs accept safe integral numbers as well as bigints. JavaScript checks width before dispatch. Python accepts exact integers only, excluding bool, and checks range before calling native code. Rust, C# and the Component Model enforce widths through their parameter types. WIT represents 128 bits as the low word followed by the high word. For signed values bit 63 of the high word is the sign bit of the two’s-complement representation.

The two half types use distinct Shiki literal tags. Round once at entry to binary16 or bfloat16, nearest with ties to even, including subnormals, signed zero and overflow to signed infinity. JavaScript and Python preserve the original binary64 input up to rounding. Rust, .NET and WIT start with binary32. Every finite half result is exactly representable in both carriers. NaNs remain NaNs. Portable NaN payload preservation is outside the Component Model contract.

Native packets concatenate tuple elements without tags, lengths or padding. Integers occupy their declared width in little-endian order. Half inputs and outputs use little-endian binary64 for Python and binary32 for .NET. The schema selects the rounding rule even inside a tuple or collection. Existing array counts and enum tags remain little-endian u32. The wrappers exchange owned output buffers and borrowed input buffers, so no platform-specific 128-bit C calling convention is needed.

## Structural values

TypeScript publishes `NameInput` for parameters and `Name` for results. A unit case is `{tag: "Empty"}`. A single payload goes in `value`, multiple positional arguments form a readonly tuple there, and named fields form a record there. The compiler lowers a named case to a hidden record. The generated name is `Owner$Case` in TypeScript and `OwnerCase` on the other targets. Constructors check invariants and refinements on input, including nested fields. Private fields remain inaccessible. Recursive TypeScript declarations refer to names and cyclic JavaScript inputs fail validation. Native and WIT schemas retain their acyclic, 24-level limit and reject ambiguous names.

JavaScript copies genuine Map and Set instances in both directions. The Shiki runtime interns structural keys on input. Other bindings use lists of pairs or elements so that keys need no host hash or comparison implementation. Maps keep the last value for equivalent keys and sets collapse duplicates. Once copied back, JavaScript collections use JavaScript key identity. Consumers must not rely on a common iteration order.
