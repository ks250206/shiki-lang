# ADR 0101: Interactive Notebook (`shiki notebook serve`, `std.ui`, `.ipynb` export)

## Context

`shiki notebook FILE` already evaluated a `.shiki` file as a reactive notebook: every nullary function is a cell, the dependency DAG is built from resolved symbols, unchanged pure cells reuse their previous value, and effectful cells run only when approved for one update. It could print JSON or a static HTML page, and the Playground ran the same engine in a browser worker.

Issue #166 asks for a Jupyter- and marimo-like local workflow without changing the file format: edit, reorder and run cells in a browser, bind inputs to controls, see tables, plots, images and Markdown, save back to the plain `.shiki` file, share a read-only app view, and export `.ipynb`. Host access must stay under the existing Policy and approval model, and the work may not add a Cargo or npm dependency.

## Decision

### Cell format

The canonical notebook is an ordinary `.shiki` source file. Nothing is stored beside it.

- **Function cell**: each top-level `fn name() -> T` of the entry file, where `T` is a scalar, quantity, tensor, `Unit`, or any tuple, `Array`, `Option` or `Result` of these types. The cell is the function together with the comment lines directly above it.
- **Documentation**: `///` lines directly above a cell are Markdown rendered with the cell.
- **Markdown cell**: a run of `//!` lines that starts a line at the top level.
- **Shared declarations**: imports, type aliases, macros and effects form their own segments.

The server splits the file into segments with the lexer, not the parser, so a file that fails to type-check (or even to parse) can still be edited. Joining the segments gives back the exact bytes; editing one segment never reformats another or drops a comment. Insertions and moves only add the newline needed to keep a segment on its own line and one blank line after it.

A notebook stays a program. With a `main` function, `shiki run FILE` behaves as before. Without one, `shiki run FILE` runs the file as a notebook only when the file says it is one: it declares no `module`, imports only `std.*` modules, and has a `//!` Markdown cell or imports `std.ui`. Every top-level function of the entry file (taken from the parsed program, so two functions on one line are both cells) then runs in dependency order and prints its Console output, with each host operation decided by `--policy` exactly as for `main` (there is no per-cell approval in a script). The command exits non-zero when any cell fails or does not run. Every other main-less file — a library with parameterized functions, a `module`, or a script of zero-argument functions without a notebook marker — still reports `SHK-N001 missing main function` and runs nothing.

### Reactive DAG and caching

Dependencies remain resolved symbol references between cells; cycles are rejected before any cell runs. The cache is now **content-addressed**: a cell's key is the SHA-256 of its source text, the top-level macro, type alias and effect definitions, each import alias it can see with a digest of that module and its transitive imports, the name, type and value of every cell it calls, and its widget bindings. Equal keys reuse the value, so returning a slider to an earlier position is a cache hit and unrelated cells are never recomputed. The cache is an in-memory LRU bounded to 4096 entries and 64 MiB per notebook session; it is not persisted, so no computed value (or secret) is written beside the source.

Pure cells (no effect, or `Async` only) are cached in the LRU. Effectful cells never enter it: the notebook keeps at most one **last run** per effectful cell, whose key also includes a fingerprint of the Policy (in `notebook serve`, the SHA-256 of the `--policy` file). In `notebook serve`, an approved effectful cell's value and output are reused only while that key is unchanged. **Run all** (`POST /api/run {"force": true}`) runs effectful cells again and its result replaces the last run, so a later edit elsewhere reuses the newest value and never an older one. The last run is dropped when the cell fails, is blocked, loses its approval or disappears, and a changed cell, input, widget value or Policy changes the key. The read-only app view may not force a run. `shiki notebook FILE` keeps the previous one-shot semantics.

The cell limit is 4096 (`MAX_CELLS`). The Playground allows 512 KiB of UTF-8 source across files and 2 MiB of serialized notebook output per update, with a 10-second worker timeout. On the local server, each evaluated cell has a wall-clock deadline (2 s by default, `--timeout-ms` up to 600 000 in `serve` and exports) and a 64 KiB output cap, and the server caps the source at 4 MiB and request bodies at 8 MiB.

### Widget protocol (`std.ui`)

`std.ui` is pure Shiki:

| Function | Value | Control |
| --- | --- | --- |
| `slider(label, low, high, value)` | `Int` | range input, step 1 |
| `range(label, low, high, step, value)` | `F64` | range input |
| `number(label, value)` / `integer(label, value)` | `F64` / `Int` | number input |
| `text(label, value)` | `String` | text input (≤ 4096 bytes) |
| `select(label, options, value)` | `String` | drop-down |
| `checkbox(label, value)` | `Bool` | check box |

Each returns its `value` argument, so `shiki run` and `shiki notebook FILE` see the default. A control is offered only when its bounds make sense: `slider` needs `low <= high` (compared as `Int`, so 64-bit bounds stay exact) and `range` needs finite `low <= high` and `step > 0`; otherwise the cell just gets its default. During a notebook update the interpreter observes calls to `std::ui::*` made by the cell being evaluated, records the control (kind, label, range, options, default) and, when the session holds a browser value for that cell and label which fits the control, returns it instead of running the body. The server validates values against the recorded control before storing them and the interpreter validates again. A browser change therefore alters exactly one cell's key; that cell and its transitive dependents recompute and everything else is a cache hit.

`std.ui` also builds rich outputs as tagged JSON strings: `table(columns, rows)` (up to 256 columns and 10 000 rows), `frame(df, max_rows)` for `std.data` frames (at most 10 000 rows shown), `svg(markup)`, `png(bytes)` and `markdown(text)`. Plot values from `std.plot` keep their existing tags.

### Rich output

Each JSON cell row gains `display` (`plot`, `table`, `image`, `markdown`, `text` or `none`) plus `widgets` and `error` when present, and the report gains `segments` (kind, cell name and Markdown, no code). Renderers recognise plots (interactive zoom and pan, PNG download), tables (sortable and filterable), images (`std.ui` images, `data:image/{png,jpeg,gif,webp};base64` strings, SVG markup) and Markdown.

### Policy model

`notebook serve` and the `notebook FILE` exports accept `--policy FILE` and `--approve NAME`. Natively a cell may now be `async` and declare `Async`, `Console`, `Clock`, `Random`, `FileSystem`, `Network`, `Environment`, `Serial`, `Database`, `Process` or `LLM` (file and network operations are asynchronous); `Unsafe` and user-defined effects stay outside notebooks, and the Playground keeps `Console` only. `Async` alone grants no host access, so a cell whose only effect is `Async` is treated like a pure cell: it is cached and needs no approval. As before, the effect system makes a cell that calls an effectful cell declare the same effect, so it waits for its own approval even though it only receives the cached value. An effectful cell runs only when approved (from the command line or, in edit mode, per session from the page), and then every host operation is checked against the loaded Policy — without `--policy` that is the default Policy, which denies all host access. Approval is never written to the file, and the app view cannot approve.

### `notebook serve`

`shiki notebook serve FILE [--port N] [--app] [--policy FILE] [--approve NAME …] [--modules FILE.json] [--timeout-ms N]` prints `http://127.0.0.1:PORT/?token=TOKEN` as its first stdout line. The JSON API is: `GET /api/state`, `GET /api/poll`, `POST /api/run`, `/api/source`, `/api/edit` (`replace`, `insert`, `delete`, `move` by segment index), `/api/widget`, `/api/approve`, `/api/save` and `/api/reload`.

- **Saving** writes the working copy's exact text. Unless the request says `force`, the server re-reads the file first and answers 409 when it differs from the version the session last read or wrote, even if the poll has not seen the change yet. The write is atomic: a temporary file in the same directory is written, synced and renamed over the notebook, keeping its permissions, so a crash never leaves a truncated notebook. The served path is resolved once at start; a symbolic link or other non-regular file found there later is never written through.
- **External edits**: the page polls every second; the server re-reads the file and, when it differs, reloads and re-runs it if the browser has no unsaved edits, or reports a conflict so the user can reload or overwrite.
- **`--app`** serves a read-only view of Markdown, widgets and outputs. Code is not sent to the browser, and editing, approving, saving and reloading return 403. Widgets still work.

### Security boundaries

- The listener binds `127.0.0.1` only; there is no option to bind another address.
- A fresh 256-bit token from the system CSPRNG is required as `?token=` for the page and as the `X-Shiki-Token` header for every API call, compared in constant time. A custom header cannot be sent cross-origin without a CORS preflight, which the server never grants, and POST bodies must be `application/json`.
- The `Host` header must name the loopback address and port (DNS rebinding), and an `Origin` header, when present, must be the server's own origin (`127.0.0.1`, `localhost` or `[::1]` with its port).
- **Request framing**: only `Content-Length` frames a body. `Transfer-Encoding` is answered with 501, and a repeated `Host`, `Origin`, `Content-Length`, `Content-Type`, `X-Shiki-Token` or `Transfer-Encoding` header, a malformed header line or a non-decimal length with 400. Host, Origin, method, path, token and content type are all checked before a single body byte is read or a body buffer is allocated, and a `GET` may not carry a body. One 10 s deadline covers reading the whole request, so a client that trickles bytes cannot hold a connection.
- Responses carry `Cache-Control: no-store`, `Referrer-Policy: no-referrer` and `X-Content-Type-Options: nosniff`. The page's Content Security Policy allows only its own nonce script, inline styles, `data:`/`blob:` images and same-origin requests, and permits framing only by itself and VS Code webviews. The page removes the token from the address bar after loading.
- **HTML sanitization**: no cell value, Markdown or file text is parsed as HTML. The renderer builds every element with `textContent` and a fixed set of elements and attributes; Markdown supports headings, paragraphs, lists, quotes, rules, code, emphasis and links, with links limited to `http:`, `https:`, `mailto:` and fragments and raw HTML shown as text; quotes nest at most 8 deep, deeper `>` lines are plain text. Images (including SVG) are displayed through `<img>` with `data:` URIs, where scripts and external references do not run. The static `--html` export escapes `<` in its embedded JSON and sets `<meta name="referrer" content="no-referrer">`. Table HTML in `.ipynb` output is escaped.
- One worker thread owns the notebook; connection threads are limited to 32 (a slot is released however its thread ends), with bounded headers and bodies. A connection over the limit gets a 503 with a 1 s write timeout, so the accept loop cannot be stalled.

### `.ipynb` export

`shiki notebook FILE --ipynb [-o OUT.ipynb]` runs the notebook once (isolating cell errors) and writes Jupyter nbformat 4.5: Markdown cells for `//!` blocks and `///` documentation, code cells (with cell metadata `shiki.name`, `status` and `dependencies`) and outputs as `stream`, `error` and `execute_result` bundles (`text/plain`; `text/html` tables; `image/svg+xml` or `image/png`; `text/markdown`; plot JSON as `application/vnd.shiki.plot+json`, with SVG for `plot.publication` figures). Export is one way: there is no `.ipynb` import, so the `.shiki` file stays the only source.

### Editor

The VS Code extension adds **Shiki: Open Notebook**, **Shiki: Open Notebook as App** and **Shiki: Stop Notebook Servers**. It starts `shiki notebook serve` for the file and opens the printed URL in the Simple Browser (or the system browser with `shiki.notebook.openInBrowser`), without new npm dependencies.

## Consequences

- No Edition 2026 change: `std.ui` is a new module, existing notebook output only gains fields, and `shiki notebook FILE`, `--html`, `--stdio`, `--modules` and `--approve` keep their behavior. Flags may now appear in any order.
- `shiki run` accepts main-less files that mark themselves as notebooks (`//!` Markdown or `import std.ui`, and no `module`); other main-less files fail as before.
- Values of effectful cells are reused within a server session until their inputs change or the user runs all cells, which is what reactive notebooks expect; a cell that must re-read an instrument on every change should depend on a widget or be re-run explicitly.
- The browser UI, Markdown renderer and HTTP server are hand-written and bundled into the binary; no Cargo or npm dependency was added.
