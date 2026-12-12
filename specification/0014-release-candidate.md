# ADR 0014 — Verifying Shiki 1.0 RC1

The [download page](https://ks250206.github.io/shiki-lang/guide/rc/) tracks the latest checked `main` revision. Record the commit and ZIP digest when reporting results. Two builds with the same version string may have different revisions or toolchains. Archives are unsigned. There is no immutable release tag for this rolling candidate.

## Test scope

| CLI target | GitHub runner | Checks |
| --- | --- | --- |
| `x86_64-unknown-linux-gnu` | Ubuntu | Extracted CLI, [full compatibility suite](0013-compatibility.md), debug and release suites, independent arithmetic and Unicode expectations, native and WASI execution, Z3, Lean and a separate Vulkan job |
| `aarch64-apple-darwin` | macOS 15 | Extracted CLI and compile check of the optional GPU backend |
| `x86_64-pc-windows-msvc` | Windows Server 2025 | Extracted CLI and compile check of the optional GPU backend |

Each runner builds the default CLI with stable Rust. The package job reopens the ZIP, compares all member names, modes and bytes to the build inputs and runs the extracted program in a temporary directory. It checks version, capabilities, target triple, Edition 2026, type checking, test discovery and the output of the text example on the interpreter and native backend. Native execution requires Rust and a host linker. GPU support is opt-in from source.

The package includes a file manifest, a Cargo dependency inventory with lockfile checksums, crate license notices and the Rust standard library notices. The inventory uses the package IDs from Cargo’s compiler artifact messages for the host release build. It includes build dependencies and excludes test-only and inactive optional crates. The [dependency scan](../SECURITY.md) has a wider scope.

## Reproducing the checks

Use a clean checkout of the recorded commit, Python 3.11 or later, stable Rust with `rust-docs`, Node.js 24 and `cargo-audit` 0.23.0. The following example targets Linux x86-64. Substitute the host triple from the table for other builds. Run the dependency scan on Linux.

~~~sh
rustup component add rust-docs
python3 -B scripts/test_candidate.py
python3 scripts/candidate.py --target x86_64-unknown-linux-gnu
python3 scripts/audit.py > target/audit.json
~~~

Use the packaged build at `target/release/shiki` for the [conformance run](0013-compatibility.md). The Pages checks compare its SHA-256 with the Linux ZIP report, verify each archive checksum, and compare the three lockfiles and all report revisions to the checkout. A failed job blocks deployment. The [workflow](../.github/workflows/ci.yml) is the complete recipe.

## Before stable release

Collect an independent report for a specific commit and ZIP digest. Record the OS and architecture, version, results on existing applications, any changes to diagnostics or behavior, and reproduction steps. Complete a separate security review and confirm the supported systems and minimum OS versions. The automated results above cover only the listed runners and workloads.
