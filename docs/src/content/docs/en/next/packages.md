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

See also [Project Setup & Complete Toolchain Guide](../../guide/getting-started/).
