# ADR 0013 — Edition 2026 compatibility and release checks

The compiler version, source edition, artifact ABI and data formats evolve separately. This decision sets the compatibility target for the 1.0 development line. [RC1](0014-release-candidate.md) was the first candidate. Pages follows subsequent development builds. Publishing a stable release is a separate decision.

## What consumers can rely on

| Surface | Policy for stable 1.x | How to check |
| --- | --- | --- |
| Edition 2026 | Preserve the [core grammar and observable semantics](edition-2026.md), including evaluation order, effects and traps. Additional effect names may be introduced if all prior annotations keep their meaning and no new access is granted by default. A new reserved word or a change to precedence needs a new edition. | `shiki compat`, parser tests, positive and negative fixtures |
| Portable prelude | Keep existing receiver names and signatures. New methods may be added if existing programs retain their meaning. Changes to reserved type or value names need edition review. | Compare against [the baseline](edition-2026.json) and exercise calls on all three backends. |
| ABI 3 | Retain WASI Preview 1 `_start` and `shiki_abi_version() -> u32`. Native artifacts are host executables for the recorded triple. Rust layout, symbol names and MIR are internal. | `shiki abi`, versioned build records, Wasm validation and execution |
| Projects | Preserve lock schema 1 and edition 2026. Read existing pins without re-resolving. Changing the manifest or a dependency requires an explicit relock. | `shiki check --locked`, `shiki test --offline` |
| Tools | Retain CLI exit codes 0, 1 and 2 for success, diagnostics and usage respectively. Preserve [diagnostic schema 1](diagnostic.schema.json), codes and original UTF-8 byte ranges. LSP uses UTF-16 positions. Human wording, formatting style, timing and optimization can change. | Check the JSON diagnostic fields, formatter idempotence and LSP tests. |

A patch may correct a defect relative to the specification. If a fix rejects previously accepted code, document the reason and a migration example. A minor version may add compatible features. Removing or changing a stable API requires a major release and a documented migration. Experimental surfaces are identified by the [feature manifest](../capabilities.json) and the scope of the core specification. Async host capabilities, science accelerators, proof tools, notebook and AI APIs keep their own limits.

`shiki compat > baseline.json` records a snapshot from the running parser, checker and runtime. `shiki compat --against baseline.json` requires the same edition, schemas, name sets, operators and ABI, plus every recorded method with its original type. An older snapshot can omit the new `**` token at precedence 14. Adjacent stars could not form a valid expression before the addition. The check still rejects any change to an existing operator or its precedence. The comparison is directional. A shorter previous list can be compatible. Use a trusted, reviewed baseline. This check covers structural changes. Changes to behavior require conformance tests.

## Migrating from v0.9 and the v1.0 development build

Existing manifests, source files, lockfiles and cached bundles remain usable. The formatter removes a leading UTF-8 BOM on write. Recheck changes to locked local dependencies before running `shiki lock`. Use the VS Code extension built by the same workflow as the CLI when working on registry sources. The extension has its own version.

`shiki abi FILE --metadata RECORD` still requires an exact match. With `--compatible` the compiler version may additionally be `0.9.0-dev`, `1.0.0-rc.1` or an explicitly listed earlier `1.x.0-dev` on ABI 3, or an earlier stable compiler in the same major series. Other prereleases require an exact match. Both modes require identical record schema, backend, target, feature set, ABI and SHA-256. Records must come from a trusted build. Neither mode loads the file, verifies a signature or establishes native OS library availability. See [ADR 0012](0012-distribution.md).

## Release evidence

For every revision the [workflow](../.github/workflows/ci.yml) checks these conditions before deploying documentation.

- Rust formatting and Clippy pass. Debug and release suites pass including syntax, type checking, contracts, interpreter, editor protocol and package regressions.
- Native, interpreter and Wasm behavior agree on the shared conformance corpus. The seeded GPU comparison is within tolerance. Z3 and Lean checks pass.
- The independent [Python driver](../scripts/conformance.py) treats all three CLIs as subprocesses. It computes its own signed arithmetic and Unicode answers, checks emitted bytes and diagnostics, and uses the pinned v0.9 commit `38585943cf43010aec79dac16f9e895d7fc496ab` and v1.0 development commit `3f4bfc5b4f1cee95c893bbdb2e9259bc0009bcd1` to test lock and artifact migration. A failed subprocess, mismatched answer, unexpected acceptance or missing tool fails the job.
- The extension packages successfully. The guide builds, code examples run and internal links resolve. [The public test report](https://ks250206.github.io/shiki-lang/reference/compatibility/) identifies its revision, tools, check counts and hashes. It is produced by project CI on Linux x86-64 with Node.js 24 and stable Rust.

To reproduce the black-box report, build the v0.9, v1.0 development and candidate CLIs separately with `cargo build --release --locked`. Install the `wasm32-wasip1` target. Run the following from the candidate checkout.

~~~sh
python3 scripts/conformance.py --cli target/release/shiki \
  --previous ../shiki-v0.9/target/release/shiki \
  --development ../shiki-dev/target/release/shiki > conformance.json
~~~

The report provides an independent calculation of expected results. Its authorship remains within the project. Before designating a stable release, record an independent test report for the pinned candidate, complete a security review, examine the dependency scan, and confirm the supported target list. No third-party endorsement or cross-platform guarantee is implied by a green CI run.
