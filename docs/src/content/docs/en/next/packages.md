---
title: Modules, Packages & pub(pkg) Visibility
description: Organize multi-file Shiki packages with shiki.toml, dot-separated modules, pub(pkg) package-internal visibility, pub import re-exports, lockfiles, and SBOMs.
---

## Package Layout & `shiki.toml`

Create a package with `shiki new my-app` (executable) or `shiki new my-lib --lib` (library). Every file under `src/` becomes a module:

- `src/lib.shiki` → package root module
- `src/domain/order.shiki` → `import domain.order`
- Selective imports: `import domain.order.{Order, total}`
- Aliased imports: `import std.numpy as np`
- Re-exports: `pub import domain.order.{Order}`

## Three Visibility Levels

| Visibility | Same module | Sibling modules in same package | External packages |
| :--- | :---: | :---: | :---: |
| *(private)* | ✅ | ❌ | ❌ |
| `pub(pkg)` | ✅ | ✅ | ❌ |
| `pub` | ✅ | ✅ | ✅ |

`pub(pkg)` is supported on functions, structs, struct fields, enums, traits, type aliases, constants, effects, macros, and inherent `impl` methods/constants. Re-exporting a `pub(pkg)` item with `pub import` is rejected (`SHK-N004`).

## Dependencies, Lockfiles & Reproducible Builds

```sh
shiki add my-lib --path ../my-lib
shiki add utils --git github.com/owner/repo --tag v1.0.0
shiki lock --registry ./store
shiki check --locked
shiki run --offline
shiki sbom --offline
```

## Manifest Validation, Minimum Shiki Version, `[lint]`, and `[capabilities]`

- **Unknown section & key validation**: Unknown top-level sections (such as `[dev-dependencies]`) and unknown keys in `[package]`, `[workspace]`, `[build]`, `[capabilities]`, `[permissions]`, and `[lint]` emit structured warnings to stderr naming the manifest path and exact section/key (suppressed in `--format json` mode so JSON stderr remains valid). Unknown or conflicting fields inside `[dependencies]` entries are rejected with `SHK-I004` per [ADR 0098](https://github.com/ks250206/shiki-lang/blob/main/specification/0098-git-dependencies.md).
- **Minimum Shiki toolchain version (`[package].shiki`)**: Declare an optional SemVer requirement such as `shiki = ">=0.11"` under `[package]`. Opening the package with an incompatible CLI version fails with `SHK-I004`, naming the package, declared requirement, and running CLI version.
- **Per-rule lint severities (`[lint]`)**: Configure `SHK-W001`–`SHK-W010` (or rule names such as `unused_parameter`, `formatting`, `unused_variable`, `unused_mut`, `unused_import`, `dead_function`, `unreachable_code`, `invalid_allow`, `unreachable_arm`, `lost_groups`) as `"allow"` (suppress), `"warn"` (emit warning without failing exit code), or `"deny"` (emit error and exit with code 1).
- **`[capabilities]` / `[permissions]` are self-declared metadata only**: Entries under `[capabilities]` or `[permissions]` in `shiki.toml` are **self-declared metadata only** shown during `shiki add` for review — they grant **zero runtime permissions**. Runtime enforcement is strictly controlled by `--policy` (see [Effects, Capabilities & Policy Reference](../../reference/effects/)).

## Workspace Batch Execution (`[workspace]`)

Declare a `[workspace]` section with `members = [...]` in the root `shiki.toml` to run commands across multiple packages. Both virtual workspace roots (`[workspace]` only) and hybrid roots (`[package]` + `[workspace]`) are supported.

```toml title="shiki.toml"
[workspace]
members = ["libs/core-lib", "apps/cli-app"]
```

```sh
shiki fmt --workspace --check
shiki check --workspace --locked --offline
shiki lint --workspace --fix
shiki test --workspace
shiki doc --workspace --format json
shiki build --workspace --target js

# Target specific members (repeatable or comma-separated)
shiki test -p core-lib
shiki check -p core-lib -p cli-app
```

- **Supported commands & defaults**: `fmt`, `check`, `lint`, `test`, `doc`, and `build` accept `--workspace` and `-p <member>` / `--package <member>`. Running any of these 6 commands in a virtual workspace root without an explicit path defaults to workspace execution.
- **Deterministic order & strict validation**: Members run in deterministic topological order (dependencies before dependents, breaking ties lexicographically by package name and normalized path). Paths escaping the workspace root (via `..` or symlinks), duplicate member paths, package name collisions, nested `[workspace]` tables inside members, missing manifests, and inter-member cycles are rejected.
- **Per-member `shiki.lock` & version-drift reporting**: Each member retains its own independent `shiki.lock` (lock schema 1), and flags such as `--locked`, `--offline`, `--check`, `--fix`, `--target`, and `--format json` propagate to every selected member. When two or more members pin the same external registry or Git dependency at differing versions or commit SHAs, Shiki reports the version drift clearly on stderr (or in the structured `versionDrift` JSON field without corrupting JSON output).

See also [Project Setup & Complete Toolchain Guide](../../guide/getting-started/).
