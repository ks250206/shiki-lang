# Security policy

Security fixes target the latest 1.0 candidate on `main`. Development snapshots are kept as migration test inputs. Upgrade the CLI, editor extension and Playground together. There is no stable release or long-term support branch yet.

## Reporting

Please keep sensitive details, private code, secrets and personal information out of public issues. Use GitHub's private vulnerability reporting option under **Security** when available. If it is unavailable, ask the maintainer for a confidential channel in a public issue without including the vulnerability details. Share the affected revision, OS, affected feature and a minimal, sanitized reproducer privately.

## Trust boundaries

- Use trusted projects, build tools, registries, caches and metadata. Tagged releases published on [GitHub Releases](https://github.com/ks250206/shiki-lang/releases) (protected by a `v*.*.*` tag ruleset) include `SHA256SUMS.txt` and GitHub Artifact Attestations (`actions/attest-build-provenance`). Verify build provenance per artifact with `gh attestation verify <archive> --repo ks250206/shiki-lang --signer-workflow ks250206/shiki-lang/.github/workflows/release.yml --source-ref refs/tags/vX.Y.Z` in addition to checking the matching entry in `SHA256SUMS.txt`. Rolling candidate snapshots on GitHub Pages are unsigned development builds from `main` and carry individual `.zip.sha256` files only (no release tag or build-provenance attestation).
- **Threat-model limits of SHA-256 alone:** SHA-256 checksums only detect accidental transfer corruption or tampering relative to an independently trusted digest. If the hosting channel or release asset storage were compromised, an attacker could replace both an archive and its `.sha256` / `SHA256SUMS.txt` file at the same time. GitHub Artifact Attestations cryptographically bind each release ZIP and VSIX to the exact GitHub Actions workflow run and source commit in `ks250206/shiki-lang`, closing that gap for build provenance. Release ZIPs are not yet OS code-signed (macOS notarization / Windows Authenticode).
- Running programs and enabling host capabilities may consume resources or access local services. Keep permissions narrow and isolate untrusted workloads outside Shiki. The interpreter, Wasm runner, editor and proof checker do not provide a system sandbox.
- `cargo audit` scans the committed Rust lockfile, including optional and platform dependencies. `npm audit` scans both the guide and editor lockfiles including development tools. [CI](.github/workflows/ci.yml) fails on reported vulnerabilities, RustSec warnings or an incomplete scan. [The report](https://ks250206.github.io/shiki-lang/audit.json) records the tested revision, lockfile digests and RustSec database revision. These scans only cover known advisories in the respective databases. They exclude the host OS, toolchains and user code.

## RC1 dependency changes

RC1 updates the bundled SQLite via `rusqlite` 0.44 and `libsqlite3-sys` 0.41 following [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html). The Shiki SQL interface opens an in-memory database and restricts operations to read-only queries. The reported file-based condition is outside that interface. The optional GPU backend now uses wgpu 29, eliminating the old Metal dependency on the unmaintained `paste` crate ([RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html)).
