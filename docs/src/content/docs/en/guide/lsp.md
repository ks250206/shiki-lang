---
title: Inspect types, definitions, and references in your editor
description: Choose a Shiki LSP backend and use semantic features with unsaved files and Phase 17 syntax.
---

Install the [VS Code extension](../tools/) or configure your editor to run `shiki lsp --stdio`. The distributed CLI uses its embedded Stage 2 compiler. For a build without one, set `SHIKI_STAGE2_BIN` to the matching standalone compiler before starting the editor.

## Feature support

| Feature | Stage 2 (default, including Phase 17) | Stage 0 (Edition 2026) |
| --- | --- | --- |
| Diagnostics | Syntax, names, types, effects, and lint | Rust diagnostics and lint |
| Go to definition | Locals, types, members, and imports | Same targets |
| Hover | Inferred types, declarations, doc comments, and contracts | Same information |
| References | All open documents and their loaded imports | Current document and loaded modules |
| Completion | Scoped names, members, exports, keywords, and client-enabled snippets | Names, members, exports, and keywords |
| Inlay hints | Inferred locals, closure parameters, and argument names | Inferred locals and closure parameters |
| Semantic tokens | Full document, including expressions in f-strings | Full document |

With no Stage 2 compiler, or with `shiki lsp --stdio --frontend stage0`, the server uses the synchronous Rust backend. A failed Stage 2 request stays on Stage 2. The server reads unsaved buffers and resolves packages without updating `shiki.lock`.

## Try the Stage 2 features

```shiki
/// Count the entries.
fn count(items: Array[Int]) -> Int { items.len() }

fn main() {
  let more = [2, 3]
  let total = count([1, ..more])
  assert f"Count: {total}" == "Count: 3"
}
```

Enable `editor.inlayHints.enabled` in VS Code. Look for `: Int` beside `total` and `items:` at the call. Hover over `count` to see its signature and documentation. Use Go to Definition on `total` inside the string to jump to the binding. Type `more.` to list array members.

Find All References includes uses in every module loaded by an open document, even if the module itself is closed. Open any other callers you want to include. The server does not scan the rest of the workspace or libraries, rename across files, or insert imports. After a successful analysis, ordinary Edition 2026 files retain the quick-fix lints. For graphs requiring Stage 2 syntax, the server checks unused parameters and locals using worker references.
