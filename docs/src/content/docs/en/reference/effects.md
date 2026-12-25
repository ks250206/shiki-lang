---
title: Effects, Capabilities & Policy Reference
description: Built-in effects, mockable host handlers, and policy.json permission schema.
---

## Built-in Effects & Policy Grants

> **Important**: `[capabilities]` and `[permissions]` in `shiki.toml` are **self-declared metadata only** (shown during `shiki add` for dependency review) and grant **zero runtime permissions**. Runtime access is strictly enforced through `--policy`.

| Effect | Host Namespaces | `policy.json` Section |
| :--- | :--- | :--- |
| `Console` | `print`, `println`, `eprintln`, `Cli.stderr` | *(always allowed)* |
| `State` | `Cell.*` | *(always allowed)* |
| `Async` | `Task.*`, `Channel.*`, `Mutex.*`, `Semaphore.*` | *(always allowed)* |
| `Clock` | `Clock.now_millis`, `Clock.monotonic_nanos` | *(always allowed)* |
| `Random` | `Random.bytes`, `Uuid.v4` | *(always allowed)* |
| `FileSystem` | `Fs.*`, `Io.*` (files) | `"files": { "read": [...], "write": [...] }` |
| `Environment` | `Env.get`, `Env.list` | `"environment": ["VAR_NAME"]` |
| `Network` | `Http.*`, `Https.*`, `Http2.*`, `Http3.*`, `Tcp.*`, `Dns.*`, `WebSocket.*`, `Smtp.*` | `"network": { "clients": [...], "servers": [...] }` |
| `Database` | `Sql.*`, `Db.*`, `EventStore.*` | `"databases": { "app": { "engine": "sqlite", ... } }` |
| `Process` | `Process.*`, `std.process`, `Sys.*`, `Signal.*` | `"spawns": [...]`, [`"starts": [...]`](../../guide/process/) |
| `Serial` | `Serial.*` | `"serial": [...]` |
| `Ai` / `Llm` | `Ai.*` (remote calls) | `"ai": [...]` |

## Inspecting and Checking Policies Before Execution

Use `shiki policy explain` and `shiki policy check` to inspect required capabilities statically (without executing the program) and validate a `policy.json` against target-specific runtime rules before running:

```sh
shiki policy explain src/main.shiki --json
shiki policy check src/main.shiki --policy policy.json --target native
shiki policy check src/main.shiki --policy policy.json --target wasi
```

Operations with dynamically computed targets (such as non-literal paths, hosts, environment variable names, or SQL statements) are explicitly reported as `unknown` under Shiki's fail-closed model rather than guessed. Handler discharging is conservative and intraprocedural (eager argument expressions and separate helper functions inside `Clock.handle(tick(), ...)` / `Db.handle(txn(), cb)` are still reported). With `--json`, reports go to `stdout` while usage/analysis errors go to `stderr`. See [CLI Commands & Diagnostics Reference](../cli/#policy-diagnostics-shiki-policy-explain--shiki-policy-check) for full options.

## Testing with Deterministic Handlers

Host effects can be mocked cleanly in unit tests without touching real OS resources:
- `Console.capture(...)` / `Console.handle(...)`
- `Clock.handle(...)`
- `Random.handle(...)`
- `Fs.handle_read_bytes(...)`
- `Http.handle_request(...)`
- `Db.handle(...)` (with helpers from [`std.db`](../std/db/))
- User-defined effects: `MyEffect.handle(body, handler)`
