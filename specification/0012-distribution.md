# 0012 — v0.9 public specification review

This review covers the development toolchain for [sections 12–14](../SPECIFICATION.md#12-パッケージと配布). The [feature manifest](../capabilities.json) describes the implemented subsets. Independent testing and compatibility commitments for 1.0 remain open.

| Public surface | Decision and evidence | Remaining work |
| --- | --- | --- |
| Language and diagnostics | Edition 2026 retains the existing parser, byte spans and [diagnostic schema](diagnostic.schema.json). The guide examples and conformance programs exercise them. | Freeze a normative grammar and specify migration rules. |
| Package identity | Use SemVer, a directory registry and a versioned lock. [Distribution tests](../crates/shiki-cli/tests/distribution.rs) cover diamonds, upgrades, altered input, offline operation and licenses. | Define namespaces, publisher verification and signed provenance before hosting a public registry. |
| Runtime | Keep [ABI 3](0006-backends.md). Compare the reference interpreter, host executable and WASI module on their shared subset, including [failure spans](../crates/shiki-cli/tests/backends.rs). | Establish the compatibility window, cross-toolchain reproducibility and supported target matrix. |
| Security and evidence | A lock anchors dependency integrity. [Host policy](0009-host.md) still controls access during execution. [Proof certificates](0011-kernel.md) have separate trust assumptions. | Complete the security audit, independent conformance report and full toolchain inventory. |

## Lock schema 1

A dependency is a path, a SemVer requirement string or an inline table with `version` and optional `package`. Only local projects may reference paths. An alias must be an import identifier. The registry contains `<name>/<version>.json` files. Names use letters, numbers, underscores and hyphens. Registry versions exclude build metadata. `publish` checks the manifest and parses the sources. Run the library tests separately before publishing.

Only `lock` selects new versions. Select the highest version satisfying each edge using the Rust `semver` crate, including its prerelease rules. Two versions of one library may coexist. Visit dependencies depth-first in sorted alias order. Index zero is the root. Reuse a node for each canonical local directory or registry name and version pair. Reject cycles. Each node maps aliases to indices. The graph is limited to 1,024 packages, 64 levels and 128 MiB of decoded manifests and source text. The bundle writer limits the source tree to 4,096 entries, rejects symlinks and limits the encoded bundle to 16 MiB.

The root hash covers the raw manifest alone. Editing application code does not require relocking. A dependency hash covers the compact UTF-8 JSON encoding of `manifest` then `sources`, serialized by `serde_json`. The source map contains paths relative to `src` with slash separators, sorted by key. Values retain original line endings and whitespace. Archive members stay in memory. Local snapshots and registry bundles use the same encoding. Each dependency records its declared function and method effects, including unused source files. Compare effect sets per package name and source kind on updates. An increase emits a warning and grants no privileges.

A present lock is always checked on project loads. `--locked` requires it. Missing cached registry bytes can be read from the configured directory and must match the pin. `--offline` also forbids this fallback. Local paths must still be present. Standalone files cannot opt into either mode. `sbom` requires a verified lock and outputs the Shiki dependency graph as CycloneDX 1.6 JSON. License names are self-declared. This inventory excludes Rust, system libraries and build tools.

Trust the reviewed lock and the local filesystem, including the registry on first use. A checksum cannot authenticate a publisher. Same-version registry changes are rejected on explicit updates against the previous lock. No remote service, installation hooks, Git dependencies or workspace resolver are provided.

## ABI and measurement

`build --format json` records the artifact SHA-256, backend, target triple, compiler version, ABI and artifact features (currently empty). `abi FILE --metadata RECORD` requires an exact match with a trusted native or Wasm record. Verification reads bytes without executing them. Wasm validation checks the required exports, and the WASI runner calls the version function before `_start`. MIR remains a debugging format. CI compares two successive builds on one host with one toolchain, remapping the temporary path.

`profile` reports schema 1 JSON. Load time starts after package resolution. Check time covers static validation. Run time covers instrumented interpreter execution with a counting output sink. Each completed named function or method contributes one inclusive duration at its declaration span. Nested and concurrent measurements can overlap. Instrumentation affects timing.

The [call loop](../examples/profile.shiki) calls `step` 300,000 times. Avoiding a redundant result binding for functions without postconditions reduced one local release-mode median from 182.9 ms to 167.3 ms. Both runs used one warmup and seven measured CLI invocations and checked the output. This observation includes process startup and establishes no portable performance threshold.
