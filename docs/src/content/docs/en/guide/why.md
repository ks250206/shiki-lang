---
title: Why Shiki?
description: How Shiki combines static physical units, checked contracts, explicit effect tracking, and multi-target compilation in one practical language.
---

Shiki is designed for engineers and scientists who want the readability of scripting languages with compile-time guarantees normally found only in specialized verification tools:

- **Static dimensional analysis & tensor shapes**: `Quantity[F64, Volt] * Quantity[F64, Ampere]` produces `Quantity[F64, Watt]`; adding meters to seconds fails before execution.
- **Explicit, policy-enforced effects**: functions are pure by default. I/O requires `effects { Console }`, `effects { FileSystem }`, `effects { Network }`, `effects { Database }`, etc., and runtime permissions are granted explicitly via `--policy`.
- **Checked contracts & SMT verification**: write `requires`, `ensures`, `invariant`, and `decreases` directly on functions and structs; check them at runtime or prove them statically with `shiki prove` (Z3 / cvc5).
- **Zero-null value semantics with automatic copy elision**: `Option[T]` and `Result[T, E]` replace null pointers; last-use uniqueness inference turns immutable `push`/`insert`/field updates into in-place mutations across all backends.
- **One language, 109 standard modules, multiple targets**: run on the CLI interpreter, compile to Native AOT binaries, WASI Preview 1 WebAssembly, ES Modules + TypeScript, Browser Wasm, Wasm Components, or Python/Rust/C# FFI libraries.

Next: [Project Setup & Complete Toolchain Guide](../getting-started/).
