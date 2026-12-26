# Shiki Language

Official Visual Studio Code extension for [Shiki (式)](https://ks250206.github.io/shiki-lang/). Provides syntax highlighting, real-time diagnostics, hover types, go-to-definition, completion, formatting on save, and interactive local notebooks.

## Setup

1. **Install the `shiki` CLI**:
   - Download and verify the archive for your OS from [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) (or use the `install.sh` / `install.ps1` installer scripts, or the [rolling development CLI page](https://ks250206.github.io/shiki-lang/guide/rc/)).
   - Ensure `shiki` (`shiki.exe` on Windows) is on your `PATH`, or set `shiki.executablePath` in VS Code user settings to its absolute path and reload the window.
2. **Install this extension**:
   - Install **Shiki Language** (`ks250206.shiki-lang`) from Visual Studio Marketplace or Open VSX Registry, or download `shiki-lang.vsix` from [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) and run **Extensions: Install from VSIX...** (or `code --install-extension shiki-lang.vsix`).
3. **Open a `.shiki` file in a trusted workspace** (or open a new untitled buffer and set its language mode to **Shiki** for LSP diagnostics, hover, completion, and formatting).

> **Note for contributors building from source:** `cargo install --locked --path crates/shiki-cli` builds a Stage 0 binary without embedded Stage 2 (`shiki doctor` will warn). For normal usage, use the prebuilt archives from GitHub Releases.

## Features

- **Shiki: Open Language Guide** searches topic names and summaries from the configured CLI. Use Quick Fix on a `SHK-*` diagnostic to open a related read-only page or browse the list.
- **Native benchmark budgets**. Type `@` to insert a budget snippet or complete `allocs` and `copy_bytes` inside `@budget(...)`. Save a local benchmark and click **Check budget** above its declaration. The **Shiki Budgets** output shows pass/fail, observed counts and limits for each matching name. The CLI filter is a substring. Editing, saving and displaying a lens never start a benchmark. Budget checks require a distribution with Stage 2 and a working Native toolchain.
  - Only one check runs at a time. Cancel from the progress notification or let the check stop after 120 seconds.

- **Language Server (`shiki lsp`)**: Real-time diagnostics, hover types, go-to-definition (including verified registry dependencies via `shiki-source:` read-only tabs), references, completion, inlay hints, rename, and format-on-save.
  - Supports both saved local `.shiki` files (`scheme: "file"`) and unsaved `untitled:` buffers set to the `shiki` language mode (`untitled:` buffers resolve standard modules only and never read arbitrary files from disk).
- **Interactive Notebooks**: Open a saved `.shiki` file and click the Notebook icon in the editor title bar or run **Shiki: Open Notebook** (**Shiki: Open Notebook as App** hides code cells for read-only viewing).
  - Runs `shiki notebook serve` bound strictly to `127.0.0.1` with a per-session token.
  - Restricted strictly to saved local `file:` `.shiki` documents; untitled buffers cannot execute notebook code.
  - Enable `shiki.notebook.openInBrowser` to open notebooks in your system browser instead of VS Code's Simple Browser panel.
- **Workspace Trust**: This extension sets `capabilities.untrustedWorkspaces.supported = false` and refuses to spawn `shiki lsp` or execute notebook servers in untrusted workspaces.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `shiki.executablePath` | `"shiki"` | `shiki` CLI executable name on `PATH` or absolute path. Reload the window after changing. |
| `shiki.cowCodeLens` | `false` | Show SHK-B005 copy-on-write reasons above updates. Reload the window after changing. |
| `shiki.guide.language` | `"auto"` | Use `"ja"` or `"en"` to override the VS Code UI language. Auto selects English unless the UI is Japanese. |
| `shiki.notebook.openInBrowser` | `false` | Open `Shiki: Open Notebook` in the system browser instead of Simple Browser. |

See the [official tooling guide](https://ks250206.github.io/shiki-lang/guide/tools/) for more details.

## Development

```sh
cd editors/vscode
npm ci
npm run test:unit
npm run package
```

`npm run package` regenerates `syntaxes/shiki.tmLanguage.json` from `docs/src/grammar.mjs`, bundles `dist/extension.js`, and produces `shiki-lang.vsix`. Full Electron integration tests (`npm test`) require a built `target/debug/shiki` binary and VS Code (set `VSCODE_EXECUTABLE_PATH` to reuse an existing installation).

## Maintainer Publication (Marketplace & Open VSX)

Tagged releases pushed to a protected `v*.*.*` tag run `.github/workflows/release.yml`:

1. The `editor` job builds and validates `shiki-lang.vsix`, and the `stage` / `publish` jobs verify checksums, attest provenance, and publish the GitHub Release.
2. After `publish` succeeds, the minimal-privilege `publish-extension` job (inheriting `contents: read` only, with no repository write, OIDC, or attestation permissions) re-verifies `SHA256SUMS.txt` and publishes the attested `shiki-lang.vsix` to each configured registry:
   - **Visual Studio Marketplace** (`ks250206.shiki-lang`): requires repository secret `VSCE_PAT` (an Azure DevOps Personal Access Token with **Marketplace → Publish** scope for publisher `ks250206`).
   - **Open VSX Registry** (`ks250206.shiki-lang`): requires repository secret `OVSX_PAT` (an Open VSX access token for the claimed `ks250206` namespace at [open-vsx.org](https://open-vsx.org/)).
3. If `VSCE_PAT` or `OVSX_PAT` is not configured in repository secrets, that registry's publish step skips cleanly with a workflow notice without failing the GitHub Release.
