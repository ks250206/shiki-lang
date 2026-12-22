# Wasm target matrix

What the three Wasm targets generate directly, measured on every program under `examples/` and `tests/`.
The rules are in [ADR 0353](../../specification/0353-wasm-target-matrix.md). The first result is in
[baseline/summary.md](baseline/summary.md).

| Path | Content |
| :--- | :--- |
| `manifest.json` | Every input with its category, grants and fixtures. Every standard module with its class |
| `classes.json` | Failure reasons with their owning issue and a small reproduction |
| `std/` | One operation of each public standard module that no other input calls |
| `runtime-error/`, `capability/`, `unsupported/`, `http/` | Programs for the special categories |
| `gaps/` | Minimal reproductions of failure classes |
| `drivers/` | A `main` appended to a library input, so that it runs |

## Adding an input

A new `.shiki` file under `examples/` or `tests/` needs an entry in `manifest.json`, otherwise CI fails.
A program that does not work yet is still `required_ok`. The measurement records it as unmet.

```console
python3 scripts/wasm_matrix.py check
python3 -B scripts/test_wasm_matrix.py
```

## Measuring

Build a CLI that embeds the bootstrapped Stage 2, the WASI runner and the providers, as the `release`
job of `ci.yml` does. Put Node.js and Wasmtime on `PATH`. Then run:

```console
python3 scripts/wasm_matrix.py run --cli target/release/shiki \
  --base-sha SHA --merged-sha SHA --stage2-sha256 DIGEST
python3 scripts/wasm_matrix.py summary
python3 scripts/wasm_matrix.py check --report
```

One process runs at a time. An interrupted run resumes from `target/wasm-matrix/results.jsonl`.
`--only REGEX` measures some entries without writing a report. `--budget SECONDS` stops early.
`check --strict` fails while any entry is unmet.
