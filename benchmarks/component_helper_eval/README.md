# Component helper evaluation (Issue #670)

The evidence for [ADR 0365](../../specification/0365-wasmtime-component-helper-evaluation.md):
a separate program that runs Shiki's `--target component` output with the
Wasmtime Component API.

This is a prototype, not a feature. It is its own Cargo workspace with its own
lockfile. The root workspace, the `shiki` command and the Wasmi path do not
depend on it, and CI does not build it.

| File | Role |
| --- | --- |
| `src/check.rs` | Checks imports, start functions, tables and built-ins before compilation |
| `src/lib.rs` | Engine settings, limits, cancellation and one call |
| `src/size.rs` | What counts towards the 64 KiB of data |
| `src/main.rs`, `src/wire.rs` | The helper process and its frames on stdin and stdout |
| `fixtures/shapes.shiki` | Records, lists, `result`, `option`, a variant, text and functions that exhaust limits |
| `tests/common/` | The parent's half, and the composed and type-only components |
| `tests/values.rs`, `tests/limits.rs` | Results, and one failing input for each control |
| `examples/bench.rs` | Latency and memory |
| `results/` | The numbers quoted in the ADR |

## Reproduce

```sh
cargo build --release --locked -p shiki-cli
python3 benchmarks/component_helper_eval/run.py --shiki target/release/shiki --json out.json
```

The script builds the fixture with that `shiki`, then the helper, runs the
44 tests one at a time and takes the measurements. After the first build this
takes less than a minute. `--no-bench` runs only the tests. A failing check ends
it with exit code 1.

After that, the tests also run without the script:

```sh
cargo test --locked --manifest-path benchmarks/component_helper_eval/Cargo.toml -- --test-threads=1
```

The components are not in the repository. `out.json` records the size and
SHA-256 of the one that was used.

## Sizes and build times

In this directory:

```sh
export CARGO_BUILD_JOBS=3
cargo build --release --locked --bin shiki-component-helper                      # clean, then after touching a file
cargo rustc --release --locked --bin shiki-component-helper -- -C strip=symbols
cargo build --profile small --locked --bin shiki-component-helper                # LTO, one codegen unit, abort, stripped
cargo rustc --profile small --locked --lib --features cabi --crate-type cdylib   # option C
```

Option B was measured in a throwaway copy of the repository. It added this
package as a dependency of `shiki-cli`, called it from `main`, and built
`cargo build --release -p shiki-cli` before and after. These numbers are in
`results/windows-x64-builds.json`. Everything else comes from the script and is in
`results/windows-x64.json`, including the output of the tests.

## Limits of this evaluation

- Only Windows 11 on x86-64 was measured. Other builds were running on the
  machine at times.
- Memory figures and the memory limit of the process use Windows APIs. On other
  systems the helper builds without them, but this has not been tried.
- Values travel as WAVE text. A product protocol would use a binary form.
- The parent does not compare the component's types with a WIT file. Only the
  helper checks the arguments against the component.
- The composed consumer is written by hand, because Shiki cannot import an
  interface yet.
