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
| References and rename | Workspace callers, including unopened files | Workspace callers for Edition 2026 items |
| Quick fixes | Compiler suggestions, auto-import, and supported lints | Auto-import and lint fixes |
| Completion | Scoped names, members, exports, keywords, and client-enabled snippets | Names, members, exports, and keywords |
| Inlay hints | Inferred locals, closure parameters, and argument names | Inferred locals and closure parameters |
| Semantic tokens | Full document, including expressions in f-strings | Full document |
| Document highlights and folding | Reads and writes of one binding, blocks, imports and comments | Same |
| Go to Implementation | Trait, trait method or type, including workspace callers and derive sites | Implementations in the loaded program |

With no Stage 2 compiler, or with `shiki lsp --stdio --frontend stage0`, the server uses the synchronous Rust backend. A failed Stage 2 request stays on Stage 2. The server reads unsaved buffers and resolves packages without updating `shiki.lock`.

## Inspect implementations and copies

Use Go to Implementation on a trait or type to list its implementations. On a trait method, the command opens the matching method bodies. For a generated implementation it opens the corresponding argument of `@derive`. Stage 2 uses the same lookup data as `shiki show` for implementation signatures and origins in hover. It reads open buffers, so you can inspect an edit before saving it. Hover lists handwritten implementations only when the type and trait are visible to the public lookup. Go to Implementation can also find private implementations using editor data.

Type `@` for attributes such as `@no_alloc`, `@bench` and `@budget`. In `@derive(`, completion offers built-in and visible user templates. In `@attr(Label, `, it offers keys declared by the template. Go to Definition on the template name in either attribute opens the user’s `derive Label for T` declaration. Check the underlined argument, key or value for errors.

To display copy-on-write reasons in VS Code, enable `shiki.cowCodeLens` and reload the window. In other clients, pass `{"cowCodeLens": true}` as the LSP client's `initializationOptions` and restart the language server after changing it. This option is off by default. On a CodeLens request the Rust checker examines the open program and annotates updates that copy a value. For example, a lens can explain that `xs.push(2)` copies `xs` because a later line still reads it. Select the lens to display the full SHK-B005 explanation. No extra diagnostics are published. A program the Rust checker cannot analyze returns no lenses.

## Try the Stage 2 features

```text title="editor.shiki"
/// Count the entries.
fn count(items: Array[Int]) -> Int { items.len() }

fn main() {
  let more = [2, 3]
  let total = count([1, ..more])
  assert f"Count: {total}" == "Count: 3"
}
```

Enable `editor.inlayHints.enabled` in VS Code. Look for `: Int` beside `total` and `items:` at the call. Hover over `count` to see its signature and documentation. Use Go to Definition on `total` inside the string to jump to the binding. Type `more.` to list array members.

## Find and rename workspace symbols

Use Find All References on a public function to see calls in unopened files. The server follows imports and re-exports throughout the opened folders, including examples outside the `[workspace]` member list. Without a folder it looks for an enclosing package or workspace. Open buffers take precedence over disk. The index follows buffer and file watcher notifications. The server also rechecks the disk before references, rename and workspace symbol searches. It reads local sources without fetching dependencies or writing locks or caches.

Rename a function, type or constant from its declaration or a use. For example, renaming `twice` to `double` updates both `h.twice(2)` under `import helper as h` and the selected name in `import helper.{twice}`. The server checks the proposed sources and returns one workspace edit. Clients supporting document changes receive open document versions. The server rejects reserved names, conflicting identifiers, read-only dependencies, standard library items and unsafe edits.

The scan skips hidden directories, `target` and `node_modules`. It visits up to 20,000 directory entries and indexes up to 2,048 files, 1 MiB per file and 32 MiB in total. Check the server log for incomplete coverage if a root is missing, a workspace member lies outside the opened folders, a limit is reached, or an importer cannot be analyzed. References can be partial in these cases. Cross-file rename requires complete coverage.

## Fix unresolved names

If `helper.shiki` exports `pub fn twice`, use Quick Fix on an unresolved `twice(2)` to insert `import helper` after the module header and existing imports and change the call to `helper.twice(2)`. An already qualified call needs only the import. Private declarations are excluded.

Stage 2 diagnostics link to the [diagnostic code families](../../reference/cli/#diagnostic-code-families) and show related declarations when available. Compiler fixes such as correcting a misspelled parameter work in Phase 17 files too. The server uses the current buffer and UTF-16 positions. Ordinary Edition 2026 files retain the quick-fix lints. For graphs requiring Stage 2 syntax, the server checks unused parameters and locals using worker references.
