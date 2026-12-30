---
title: Effects, Capabilities & Policy Reference
description: Built-in effects, mockable host handlers, and policy.json permission schema.
---

## Built-in Effects & Policy Grants

> **Important**: `[capabilities]` and `[permissions]` in `shiki.toml` are **self-declared metadata only** (shown during `shiki add` for dependency review) and grant **zero runtime permissions**. Runtime access is strictly enforced through `--policy`.

| Effect | Host Namespaces | `policy.json` Section |
| :--- | :--- | :--- |
| `Console` | `print`, `println`, `eprintln`, `Cli.stderr`, `Cli.stdin` | *(stdout/stderr allowed by default; `--stdin` for standard input)* |
| `State` | `Cell.*` | *(always allowed)* |
| `Async` | `Task.*`, `Channel.*`, `Mutex.*`, `Semaphore.*` | *(always allowed; child operations still need their own grants)* |
| `Clock` | `Clock.now_millis`, `Clock.monotonic_nanos`, `Task.sleep` | *(clock reads default to allowed on interpreter where `"clock": false` denies them; Native, WASI, and Wasm-GC require explicit `"clock": true` for clock reads; `Task.sleep` is bounded independently by `timeout_ms` and stays allowed even with `"clock": false`)* |
| `Random` | `Random.bytes`, `Uuid.v4` | `"random": true` *(denied without it)* |
| `FileSystem` | `Fs.*`, `Io.*` (files) | [`"files": { "root": "data", "allow": ["read", "create", "modify"], "temp": "tmp" }`](../../guide/files/) *(or legacy `read_root`, `create_root`, `modify_root`)* |
| `Environment` | `Env.get`, `Env.list`, `Sys.*` | `"environment": ["VAR_NAME"]`, `"system": ["platform"]` |
| `Network` | `Http.*`, `Https.*`, `Http2.*`, `Http3.*`, `Tcp.*`, `Udp.*`, `Dns.*`, `WebSocket.*`, `Smtp.*` | [`"network": ["127.0.0.1:8080"]`](../http/), `"listen": ["127.0.0.1:8080"]`, `"http_clients": [{ "address": "127.0.0.1:8080", "allow": ["127.0.0.1/32"] }]`, `"tcp_listen"`, `"tls"`, `"tls_listen"`, `"dns": ["example.com"]`, [`"https_hosts": ["api.example.com"]`](../http/#https-by-hostname), `"udp"`, `"http3"`, `"smtp"` |
| `Database` | `Sql.*`, `Db.*`, `EventStore.*` | `"databases": { "app": { "driver": "sqlite", "path": "app.sqlite3", "statements": { "list": "SELECT 1" } } }`, `"sqlite": true`, `"database"`, `"event_store": "events.sqlite3"` |
| `Process` | `Process.*`, `std.process`, `Signal.*` | `"processes": [["/bin/echo", "hi"]]`, `"spawns": [{ "argv": ["/bin/echo", "hi"] }]`, [`"starts"`](../../guide/process/), `"signals": ["interrupt"]` |
| `Serial` | `Serial.*` | `"serial_ports": ["/dev/ttyUSB0"]` |
| `LLM` | `Ai.generate`, `Ai.embed`, `Ai.embed_batch`, `Ai.rerank`, `Ai.stream`, `Ai.tool` | `"ai": { "address": "127.0.0.1:11434", "model": "llama3" }` *(also `ai_embed`, `ai_rerank`, `ai_stream`, `ai_tools`; requires `Network` and `"network"`)* |
| `Unsafe` | `C.abs`, `extern "C"`, `Wit.apply`, `Wit.call` | `"c_abs": true`, [`"c_functions"`](../../guide/async/), `"wit"`, [`"wit_modules"`](../../guide/wit/) |

### Example `policy.json`

Every unknown field is rejected with `SHK-I005`. Relative paths are resolved from the directory containing the policy file. The `files.root` directory (`data/` below) must already exist on disk before loading the policy (otherwise `SHK-I005` is reported), and `files.temp` (`tmp`) is resolved relative to `files.root`:

```json title="policy.json"
{
  "files": {
    "root": "data",
    "allow": ["read", "create", "modify"],
    "temp": "tmp"
  },
  "environment": ["APP_ENV"],
  "system": ["platform"],
  "random": true,
  "network": ["127.0.0.1:8080", "127.0.0.1:11434"],
  "listen": ["127.0.0.1:8080"],
  "http_clients": [
    { "address": "127.0.0.1:8080", "allow": ["127.0.0.1/32"] }
  ],
  "databases": {
    "app": {
      "driver": "sqlite",
      "path": "app.sqlite3",
      "statements": {
        "list": "SELECT id, title FROM notes ORDER BY id"
      }
    }
  },
  "spawns": [
    { "argv": ["/bin/echo", "hello"] }
  ],
  "serial_ports": ["/dev/ttyUSB0"],
  "ai": {
    "address": "127.0.0.1:11434",
    "model": "llama3"
  }
}
```

### SQL from libraries

A library can ship its SQL in `[statements]` of its `shiki.toml`. Name the dependency in `statements_from` to approve that SQL without copying it:

```json title="policy.json"
{
  "databases": {
    "app": {
      "driver": "sqlite",
      "path": "app.sqlite3",
      "statements_from": ["tehai"]
    }
  }
}
```

Only direct dependencies can be named, only the content pinned by `shiki.lock` is used, and a statement name that appears twice is an error. A dependency that is not named gets no approval. Native programs do not read packages, so give them the output of `shiki policy bundle --policy policy.json -o policy.bundle.json`.

`shiki check --policy` checks the `Db.*` calls that `main` can reach, or every call of a package without `main`.

## Inspecting and Checking Policies Before Execution

Use `shiki policy explain` and `shiki policy check` to inspect required capabilities statically (without executing the program) and validate a `policy.json` against target-specific runtime rules before running:

```sh
shiki policy explain src/main.shiki --json
shiki policy check src/main.shiki --policy policy.json --target native
shiki policy check src/main.shiki --policy policy.json --target wasm
```

Operations with dynamically computed targets (such as non-literal paths, hosts, environment variable names, or SQL statements) are explicitly reported as `unknown` under Shiki's fail-closed model rather than guessed. Handler discharging is conservative and intraprocedural (eager argument expressions and separate helper functions inside `Clock.handle(tick(), ...)` / `Db.handle(txn(), cb)` are still reported). With `--json`, reports go to `stdout` while usage/analysis errors go to `stderr`. See [CLI Commands & Diagnostics Reference](../cli/#policy-diagnostics-shiki-policy-explain--shiki-policy-check--shiki-policy-bundle) for full options.

## Testing with Deterministic Handlers

Host effects can be mocked cleanly in unit tests without touching real OS resources:
- `Console.capture(...)` / `Console.handle(...)`
- `Clock.handle(...)`
- `Random.handle(...)`
- `Fs.handle_read_bytes(...)`
- `Http.handle_request(...)`
- `Db.handle(...)` (with helpers from [`std.db`](../std/db/))
- User-defined effects: `MyEffect.handle(body, handler)`
