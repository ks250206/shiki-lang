# Shiki（式）

**Express. Compose. Compute. Prove.**

A language for science, engineering, and verified intelligence.

Shiki is an experimental statically typed, expression-oriented, general-purpose programming language inspired by MoonBit, Lean 4, Dafny, and scientific computing languages.

## Try Shiki

Install stable Rust with Cargo and a C toolchain. From the repository root, run

~~~sh
cargo run -- run examples/hello.shiki
cargo run -- check examples/tree.shiki
cargo run -- run examples/factorial.shiki
cargo run -- test examples/factorial.shiki
~~~

The first command prints `Hello, Shiki!`. The factorial example prints `3628800` and contains a separate `@test` function. To install the CLI locally, use `cargo install --locked --path crates/shiki-cli`.

~~~shiki
fn main() effects { Console } {
  println("Hello, Shiki!")
}
~~~

## 日本語ガイド

[最初のプログラム](docs/src/content/docs/guide/start.md) · [文法早見表](docs/src/content/docs/reference/syntax.md) · [コマンドと診断](docs/src/content/docs/reference/cli.md)

Astro Starlight のガイドを手元で読むには、Node.js 24 と npm で次のコマンドを実行します。

~~~sh
cd docs
npm ci
npm run dev
~~~

静的サイトは `npm run build` で `docs/dist` に生成されます。掲載した Shiki コードと実行結果は `cargo test --workspace` で検査できます。

## Design pillars

- **Type Native** — static types, ADTs, traits, immutable-by-default values, GC.
- **Proof Native** — contracts, refinement types, SMT-based verification, and a proof kernel.
- **AI Native** — typed LLM interfaces, structured compiler diagnostics, proof holes, and agent-friendly tools.
- **Science Native** — tensors, SIMD, BF16, physical units, numerical methods, and scientific data.
- **Wasm Native** — portable execution with native, JavaScript, and GPU backends planned.

## Specification

[**Shiki Language Specification / 言語仕様書**](SPECIFICATION.md)

The specification covers syntax, types, semantics, memory management, effects, concurrency, formal verification, scientific computing, standard libraries, AI integration, compilation, tooling, package management, and implementation milestones.

## Runtime contracts

~~~shiki
fn divide(a: Int, b: Int) -> Int
  requires b != 0
  requires !(a == Int.MIN && b == -1)
  ensures result == a / b
{
  a / b
}
~~~

Run `cargo run -- run examples/contracts.shiki` to call this function. The interpreter checks contracts at runtime. Static checking validates the types of the clauses without proving their truth.

## Status

The v0.2 development interpreter extends the v0.1 single-file subset of [the roadmap](SPECIFICATION.md#14-実装計画と受入条件). See [implementation decisions and limits](specification/0001-interpreter.md) and [examples](examples/).

Try [typed map and closures](examples/map.shiki) with `cargo run -- run examples/map.shiki`. See [ADR 0002](specification/0002-typed-map.md) for the scope of this extension.

<!-- capabilities:start -->
| Feature | Status | Supported subset |
| --- | --- | --- |
| Frontend | partial | Single UTF-8 file, lossless CST, Unicode names, byte spans |
| Types | partial | Unit, Never, Bool, Int (I64), F64, Char, String, local inference |
| Expressions | partial | Blocks, if, while, let mut, assignment, return, pipes, named calls and recursion |
| Data | partial | Structs, positional enums, guarded and nested match, Option, Result, ? |
| Runtime | partial | Acyclic shared values, checked Int arithmetic, explicit Console effect |
| Contracts | runtime only | assert, requires and ensures, including early returns |
| Tooling | partial | check, run, test, doctor, JSON diagnostics |
| Generics | partial | Inferred function type arguments, pure function types and immutable closures |
| Array | partial | Homogeneous values, len, get, checked indexing and copy-on-write updates |
| Iterator | partial | Lazy map, filter and take with collect and fold |
| Imports, generic data types, traits, Map, Set | planned |  |
| Wasm, native code generation, SMT proofs, tensors | planned |  |
<!-- capabilities:end -->

## CLI

- `shiki check FILE` checks all declarations without executing them. A library file can omit `main`.
- `shiki run FILE` checks the file and calls the parameterless `main`. Use `println` for output.
- `shiki test FILE` checks the file and executes parameterless `@test` functions returning Unit in source order. It stops at the first failure.
- `shiki doctor --format json` prints [the capability manifest](capabilities.json).

Use `--format json` for [versioned diagnostics](specification/diagnostic.schema.json) on stderr. Source ranges are zero-based, half-open byte offsets in the original UTF-8 file. The CLI reports the first error. Exit codes are 0 for success, 1 for diagnostics and 2 for invalid usage.

## Development

~~~sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --release
python3 scripts/update_readme.py
~~~

Edit `capabilities.json` and regenerate the status table when support changes. CI checks the table and runs the examples, golden outputs and compile-fail fixtures. With Lean installed via elan, `(cd formal && lake build)` checks [a simply typed lambda calculus](formal/Shiki.lean). Its progress theorem covers the model only. Equivalence to the Rust implementation remains open.

Shiki is unrelated to the existing Shiki syntax highlighter.

## License

See [LICENSE](LICENSE).
