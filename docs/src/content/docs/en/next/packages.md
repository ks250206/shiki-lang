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

Git URLs that differ only in a trailing `.git` or `/`, or in the case of the host, name the same repository. At one commit they are one package, so its types are interchangeable. If an older `shiki.lock` lists such a package twice, `shiki lock` merges the entries.

For a private GitHub repository, set `GITHUB_TOKEN` or `GH_TOKEN`, or sign in with `gh`. If GitHub refuses the token, Shiki tries once more without it, so an expired token does not block public repositories. If that fails too, the error names where the token came from.

### Settle Version Conflicts with `[patch]`

When an application and a library ask for different commits of one Git package, `shiki lock` stops with `conflicting versions` and lists which package asks for which commit. A `[patch]` section in the `shiki.toml` of the application chooses one source for the whole dependency graph ([ADR 0484](https://github.com/ks250206/shiki-lang/blob/main/specification/0484-package-patches-and-token-fallback.md)):

```toml title="shiki.toml"
[patch]
miyabi = { git = "https://github.com/ks250206/miyabi.git", rev = "b9395723ea9080012eb9f8e4540300d9a6005951" }
```

To try local changes, name your working copy. The libraries that use the package stay as they are.

```toml title="shiki.toml"
[patch]
miyabi = { path = "../miyabi" }
```

- The key is the `package.name` of the package to replace, not the alias from `[dependencies]`. The value takes the same fields as a Git or path dependency.
- Every direct and indirect dependency on a package of that name uses the replacement. `shiki lock` warns when its version is not compatible with the one that was asked for.
- Only the top-level package decides: Shiki ignores `[patch]` in the `shiki.toml` of a dependency. A `[patch]` in a workspace root applies to all of its members, and a member can override an entry with its own.
- `shiki.lock` records the replaced versions and commits under `patched`. Run `shiki lock` after you change `[patch]`.
- A new lock also fetches the replaced commits, because Shiki reads the package name from them.

## Manifest Validation, Minimum Shiki Version, `[lint]`, and `[capabilities]`

- **Unknown section & key validation**: Unknown top-level sections (such as `[dev-dependencies]`) and unknown keys in `[package]`, `[workspace]`, `[build]`, `[capabilities]`, `[permissions]`, and `[lint]` emit structured warnings to stderr naming the manifest path and exact section/key (suppressed in `--format json` mode so JSON stderr remains valid). Unknown or conflicting fields inside `[dependencies]` entries are rejected with `SHK-I004` per [ADR 0098](https://github.com/ks250206/shiki-lang/blob/main/specification/0098-git-dependencies.md).
- **Minimum Shiki toolchain version (`[package].shiki`)**: Declare an optional SemVer requirement such as `shiki = ">=0.11"` under `[package]`. Opening the package with an incompatible CLI version fails with `SHK-I004`, naming the package, declared requirement, and running CLI version.
- **Per-rule lint severities (`[lint]`)**: Configure `SHK-W001`–`SHK-W010` (or rule names such as `unused_parameter`, `formatting`, `unused_variable`, `unused_mut`, `unused_import`, `dead_function`, `unreachable_code`, `invalid_allow`, `unreachable_arm`, `lost_groups`) as `"allow"` (suppress), `"warn"` (emit warning without failing exit code), or `"deny"` (emit error and exit with code 1). `shiki lint --deny-warnings` exits with 1 for any remaining warning, also at `"warn"`.
- **`[capabilities]` / `[permissions]` are self-declared metadata only**: Entries under `[capabilities]` or `[permissions]` in `shiki.toml` are **self-declared metadata only** shown during `shiki add` for review — they grant **zero runtime permissions**. Runtime enforcement is strictly controlled by `--policy` (see [Effects, Capabilities & Policy Reference](../../reference/effects/)).
- **`[statements]` ships the SQL of a library**: The keys `sqlite` and `postgres` name JSON files inside the package, each an object of SQL by statement name. The content is part of the package SHA-256, so `shiki.lock` pins it. The section grants nothing by itself: an application approves the statements by naming the library in `statements_from` of its policy ([ADR 0474](https://github.com/ks250206/shiki-lang/blob/main/specification/0474-library-sql-policy.md)). Paths that leave the package, symbolic links and duplicate names are rejected with `SHK-I004`.

## Workspace Batch Execution (`[workspace]`)

<span id="ワークスペース一括実行workspace"></span>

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
shiki run -p cli-app                      # run one member
shiki check --workspace -p core-lib       # --workspace with -p filters to the selected member(s)
shiki check --workspace ./path/to/ws      # discover the workspace starting from DIRECTORY
```

- **Supported commands & defaults**: `fmt`, `check`, `lint`, `test`, `doc`, and `build` accept `--workspace` and `-p <member>` / `--package <member>`. Running any of these 6 commands in a virtual workspace root without an explicit path defaults to workspace execution. `run` accepts `-p` with exactly one member and does not accept `--workspace`. Passing `--workspace` or `-p` to unsupported commands exits with code 2.
- **Flag & path combination semantics**:
  - `--workspace -p a` (or `--workspace --package=a`): activates workspace mode and filters execution to member `a`.
  - `--workspace DIRECTORY` / `-p a DIRECTORY`: discovers the workspace root starting from `DIRECTORY` (and its ancestors).
  - Explicit file paths (e.g. `shiki check --workspace src/main.shiki`) are rejected with exit code 2.
  - Shared single-file output flags (`-o` for `build`, `--junit` and `--coverage-lcov` for `test`) are rejected with exit code 2 when more than one member is selected; select a single member with `-p <member>` to use them.
- **Tests of dependencies**: `shiki test` runs only the tests of the selected package or members. To run the tests of a dependency, run `shiki test` in its directory. A file in `tests/` imports its own package by name, such as `import demo.report` for `src/report.shiki`.
- **Deterministic order & strict validation**: Members run in deterministic topological order (dependencies before dependents, breaking ties lexicographically by package name and normalized path). Empty `members = []` (including on hybrid roots), paths escaping the workspace root (via `..` or symlinks), duplicate member paths, package name collisions, nested `[workspace]` tables inside members, missing manifests, and direct or indirect inter-member cycles are rejected.
- **Per-member `shiki.lock` & version-drift reporting**: Each member retains its own independent `shiki.lock` (lock schema 1), and flags such as `--locked`, `--offline`, `--check`, `--fix`, `--target`, and `--format json` propagate to every selected member. In `--format json` mode, all 6 workspace commands emit a single valid JSON document on stdout with empty stderr. When two or more members resolve the same external registry or Git dependency to differing coordinate sets (whether from `shiki.lock` or non-persisting resolution of unlocked members), Shiki reports the version drift clearly on stderr (or in the structured `versionDrift` JSON field without corrupting JSON output).

See also [Project Setup & Complete Toolchain Guide](../../guide/getting-started/).
