# Wasm target matrix

What the three Wasm targets generate directly, measured on every program under `examples/` and `tests/`.
The rules are in [ADR 0363](../../specification/0363-wasm-target-matrix.md). The first result is in
[baseline/summary.md](baseline/summary.md).

| Path | Content |
| :--- | :--- |
| `manifest.json` | Every input with its category, grants and fixtures. Every standard module with its class |
| `classes.json` | Failure reasons with their owning issue and a small reproduction |
| `std/` | One operation of each public standard module that no other input shows to run |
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
  --base-sha SHA --merged-sha SHA
python3 scripts/wasm_matrix.py summary
python3 scripts/wasm_matrix.py check --report
```

`--stage2-object` and `--stage2-executable` default to the files of `scripts/selfhost_bootstrap.py` under
`target/selfhost-bootstrap`. The report records a digest of each. The run stops if the CLI or the executable
does not contain the object. The executable checks the programs that must not compile, because `shiki` can
hand them over to Stage 0.

One process runs at a time. An interrupted run resumes from `target/wasm-matrix/results.jsonl`, unless the
CLI, a tool, a flag, a limit or the harness changed. `check --report` computes every verdict again from the
recorded evidence, and also fails when the harness differs from the one that measured.
`--only REGEX` measures some entries without writing a report. `--budget SECONDS` stops early.
`check --strict` fails while any entry is unmet.

## Release commitments

The combined CI report must preserve all baseline passes (`--no-regressions`) and pass each
entry in [required-pass-v0.14.json](required-pass-v0.14.json). Append exact manifest IDs,
including any variant and target, when a Wave fixes a required program. Keep existing entries.
The list can require an improvement while the committed baseline still records a gap.
Check a candidate with:

```console
python3 scripts/wasm_matrix.py check --report target/wasm-matrix-combined.json --no-fallback --no-regressions --required-pass
```

Omit the report path to check the committed baseline. Use `--baseline PATH` to compare against a saved earlier report. See [ADR 0447](../../specification/0447-wasm-matrix-policy-and-target-support.md).
