# shiki-component-helper

The opt-in engine of `Wit.call` for components that need Wasm GC, exceptions
or more than one core module. It uses the Wasmtime Component API.
[ADR 0364](../../specification/0364-component-model-wit-first-and-interop-boundaries.md)
section 7 has the requirements and
[ADR 0365](../../specification/0365-wasmtime-component-helper-evaluation.md)
the measurements. The [WIT guide](../../docs/src/content/docs/en/guide/wit.md#run-wasm-gc-components)
shows how to use it.

This directory is its own Cargo workspace with its own lockfile. The root
workspace excludes it, so `shiki` neither builds nor links Wasmtime.

```sh
cargo build --release --locked --manifest-path crates/shiki-component-helper/Cargo.toml
cargo test --locked --manifest-path crates/shiki-component-helper/Cargo.toml -- --test-threads=1
```

The tests run Shiki programs. They build `shiki` in the root workspace first,
or use the one that `SHIKI_BIN` names.

| File | Role |
| --- | --- |
| `src/check.rs` | Imports, start functions, tables and built-ins, before compilation |
| `src/lib.rs` | Engine settings, limits, cancellation and one call |
| `src/value.rs` | Values, and what counts towards the 64 KiB |
| `src/process.rs` | The memory limits of the process and its heap |
| `src/main.rs` | The process: requests on stdin, replies on stdout |
| `../shiki-interpreter/src/host/wit/wire.rs` | The protocol, shared with `shiki` |
| `../shiki-interpreter/src/host/wit/helper.rs` | The parent: session, deadline and kill |
| `../shiki-interpreter/src/host/wit/decode.rs` | The parent: types of the component |
| `examples/rogue.rs` | A helper that misbehaves, for the tests |

`benchmarks/component_helper_eval` is the prototype behind the numbers of ADR
0365. It is kept to reproduce them.

A change to `wire.rs` that older helpers cannot read needs a new number in
`PROTOCOL`. `ENGINE` in `wire.rs` repeats the version of Wasmtime in
`Cargo.toml`, and `shiki` accepts no other.
