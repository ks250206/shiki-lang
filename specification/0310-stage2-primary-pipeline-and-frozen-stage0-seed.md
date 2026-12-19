# ADR 0310 — Stage 2 primary pipeline and frozen Stage 0 seed

Decision for #529, following ADRs 0302 and 0309.

## Distribution and trust boundary

The candidate builder starts from the locked Rust compiler and Stage 1 builder.
Stage 1 compiles the trusted compiler/main.shiki with the compiler-bootstrap
profile. The host verifies Core before emitting program.o. The final Cargo build
links this object and the matching C runtime into the CLI binary. compiler_host.c
includes runtime.c and selects the bootstrap numeric hooks. Only this build
renames startup to shiki_stage2_entry. The temporary shared compiler library
used during bootstrap is absent from the distribution. Build from trusted
sources only. SHIKI_STAGE2_DIR is a build input containing executable code.

The distributed CLI runs the Shiki frontend by default. Stage 2 parses, expands
comptime, resolves and infers before handing host modes to Rust. Native Core
lowering can request the host backend for unsupported operations before any
program runs. Never retry execution after an application error. Plain run keeps
its interpreter default. Policy, tracing, explicit pipeline selection, strict
proofs, bindings, watch and extended runtimes retain their host implementation.
The host can re-load and re-check source because these paths still consume the
Rust representation. Package editing, environment inspection, notebooks and
other peripheral commands stay on the host. `shiki lsp` starts the full host
language server without a file preflight until `compiler/lsp.shiki` reaches
capability parity with the server used by the VS Code extension.

Build defaults to WASI (`wasm`). Native emission and bootstrap captures use
the native toolchain. User processes inherit stdio. Plain native tests have
a ten-second deadline per case. Test options, fixtures and parameterized
attributes require the host runner before execution.

Doctor JSON and abi expose primaryPipeline. A plain Cargo build without an
embedded compiler starts at stage0. SHIKI_STAGE2_BIN selects a trusted external
compiler for testing. SHIKI_FRONTEND=stage0 or --frontend stage0 takes precedence
for recovery. Arguments following -- belong to the user program.

## Frozen Bootstrap Seed

Develop new language features in compiler/*.shiki. Change the Rust seed only
to repair a bootstrap blocker or promote a reviewed seed explicitly.

1. Record the blocker and regression case or the promotion rationale in the issue.
2. Review the minimal Rust changes. The inventory covers syntax lexer, parser,
   formatter, linker, comptime, library root, constants, instances, Core types,
   interpreter checker, types, uniqueness and affine checks, including the
   parser, check and types subtrees. The 33 files are hashed after converting
   CRLF to LF. Comptime currently lives in shiki-syntax.
3. Run `python3 scripts/check_stage0_freeze.py --refresh`. Inspect every path
   and SHA-256 change in specification/stage0-seed.json alongside the code.
4. Run `python3 -B scripts/test_stage0_freeze.py` and
   `python3 scripts/check_stage0_freeze.py`. Rebuild with
   `python3 scripts/selfhost_bootstrap.py --release`, require all four suites
   and byte parity, then run candidate smoke and conformance. Commit the seed
   and manifest together. CI checks the inventory on every scope run.

## Verification boundaries

The differential frontend corpus excludes imports. The release smoke suite
also exercises bundled module resolution, imported macros and offline package
snapshots. When the bundled host interface cannot be resolved or a macro
requires the module loader, Stage 2 requests host checking. The host must
validate the whole source before execution. A standalone compiler without a
parent still reports its original diagnostic. An external compiler selected
by the CLI signals this request through a private temporary marker. A nonzero
exit never requests a retry.

The embedded compiler and JIT have different frame and trap contexts. Private
JIT C symbols prevent the linker from binding the evaluator to compiler startup.
The bootstrap gate copies the original Stage 0 binary and host library before
comparison so a concurrent candidate build cannot replace either input.
