---
title: Editor, LSP, REPL & Developer Tools
description: Set up VS Code, shiki lsp, shiki repl, shiki notebook, shiki mcp, check --all --policy, and runtime backtraces.
---

- **VS Code & LSP**: Install the extension from `editors/vscode` or point any LSP-capable editor to `shiki lsp` for real-time diagnostics, hover types, go-to-definition, formatting, and completion.
- **Interactive REPL**: `shiki repl` evaluates expressions, shows types, and supports multi-line declarations.
- **Multi-error & SQL Policy Checking**:
  ```sh
  shiki check src/ --all --format json
  shiki check app.shiki --all --policy db-policy.json
  ```
- **Runtime Trap Backtraces**: set `SHIKI_BACKTRACE=1` (or `full`) to include full call stacks (including dependency aliases, methods, associated constants, closures, and async tasks) in `shiki run`, `shiki test`, `--watch`, and `--format json`.
- **Reactive Notebooks**: `shiki notebook serve analysis.shiki` opens a token-protected local notebook UI; export static HTML with `--html` or Jupyter `.ipynb` with `--ipynb`.
- **AI Agent Integration**: `shiki mcp` exposes compiler checking, inspection (`shiki inspect`), and typed-hole patching (`shiki patch`) over stdio MCP.
