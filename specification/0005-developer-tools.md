# 0005 — Developer tools in v0.2

Status — accepted for the development interpreter.

## Shared language services

`shiki fmt` parses the entire input, formats lossless tokens with two-space indentation and LF line endings, and checks the token sequence and parse again. Directory writes begin only when all sources parse. An I/O failure during writes may still leave earlier files updated. The CLI, native language server and Playground share this implementation. `--check` exits with 1 for differences, `--stdout` accepts one file, and `-` reads standard input.

`shiki lsp` exchanges JSON-RPC messages on stdio. It applies incremental edits in UTF-16 positions, overlays open buffers on package files, and rechecks open entry points on changes. Diagnostics report the first error per entry. Type hover and definition lookup depend on a successful check. Completion offers lexical candidates and public module members with a fallback list of common methods. The VS Code extension launches the CLI in trusted workspaces. Its TextMate grammar comes from the guide.

## Interactive execution

`shiki repl` accepts declarations, statements and expressions. Each submission is checked in the context of previous successful inputs. Evaluation runs the new statements only. Failed inputs leave prior bindings intact. Already printed output cannot be undone. `:type` performs no evaluation. `:reset` discards the session. An import is a submission of its own and finds the standard library and the modules in the current directory, as `shiki run` does for a file there (added in v0.14.3, #1137).

The browser editor has static completions. Formatting uses the current file in a fresh WASI instance, keeps the original document on errors and supports undo. No language server runs in the browser.

## Verification

CLI integration tests exercise idempotence, preserved interpreter output, the REPL and a stdio LSP session with unsaved imports. The editor integration test runs in a separate VS Code profile. CI packages the extension and tests the guide under the Pages path before deploying from `main`.
