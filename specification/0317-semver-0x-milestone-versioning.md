# ADR 0317 — Phase milestones and SemVer 0.x

Decision for #539 (Phase 7.4 of #531).

## Decision

The development numbering introduced in [PR #42](https://github.com/ks250206/shiki-lang/pull/42)
reached the placeholder `1.44.0-dev` while the language and toolchain were
still evolving. Those numbers tracked batches of work and could be mistaken
for a stable 1.x compatibility commitment. Use SemVer 0.x before production
maturity. The compiler version is independent of the source edition and ABI.

| Phase | Version | Scope |
| --- | --- | --- |
| 6 | 0.5.0 | Retrospective baseline for the self-hosted `compiler/*.shiki` Stage 2 primary pipeline and frozen Stage 0 seed (ADR 0310). |
| 7 | 0.6.0 | Current milestone. Eliminate runtime dependencies on rustc and Cargo, emit WASI Preview 1 directly, prebuild standard library providers and optimize runtime and self-hosting hot paths. |
| 8 | 0.7.0 | Target language ergonomics, async streams, data parallelism and SIMD, and completion of FFI support. |

Milestones describe phase scope. Consult the support table for implementation
status. Reserve 1.0.0 for after 0.7.0, once real-world ecosystem use has
validated the toolchain, the specification is stable, and security and
compatibility audits have been completed.

## Maintenance and evidence

Set the workspace package version in `Cargo.toml` to `0.x.y` or `0.x.y-dev`.
Advance the minor for a phase and the patch for fixes. Refresh workspace
lock entries, capabilities, download labels and current documentation together.
The CLI inherits the workspace version. Standalone Stage 2 reads the same
Cargo package version through the host's virtual version query. CI checks the
labels with `scripts/update_readme.py` and exercises both version flags in
the self-hosted CLI suite.

Keep historical ADRs and the [review](reviews/1.44.0-dev.md) and
[results](reviews/1.44.0-dev.json) under their original labels. Their hashes
identify the reviewed binaries. Do not relabel that evidence as a test of
a new milestone or infer ABI compatibility from the new phase numbers.
