# ADR 0098: Direct Git Dependencies (Registry-Free Distribution)

## Context

Shiki's [distribution design (ADR 0012)](0012-distribution.md) and [signed directory mirror (ADR 0037)](0037-mirror.md) intentionally avoid requiring a hosted central package registry before ecosystem maturity. While local `--path` dependencies and directory `--registry DIR` archives support air-gapped and team workflows, sharing open-source or private Shiki libraries across projects on GitHub, GitLab, Codeberg, or internal Git servers requires direct Git repository dependencies.

At the same time, direct Git dependencies introduce well-known supply-chain risks:

1. **Force-moved / re-tagged releases**: a remote tag such as `v1.2.0` can be silently moved to a different commit after a project first depended on it.
2. **Working-tree checkout hazards**: checking out untrusted repositories to disk can trigger Git hooks, smudge filters, filesystem symlink escapes, or case-folding collisions.
3. **Credential leakage**: private repository tokens (`GITHUB_TOKEN`, `gh auth token`) can leak into lockfiles, manifests, Git configs, process command lines, or error logs.
4. **Silent privilege expansion**: third-party packages can request host effects (`Network`, `FileSystem`, `Process`, etc.) or manifest capabilities without the developer noticing.

This ADR defines direct Git dependencies for `shiki` while preserving 100% Edition 2026 compatibility (`LOCK_SCHEMA = 1`) and adding zero new Cargo dependencies.

## Decision

### 1. Manifest Syntax (`shiki.toml`)

Under `[dependencies]`, a Git dependency is declared as an inline table with a required `git` field, an optional `subdir` field, and at most one ref selector (`tag`, `rev`, `branch`, or `version`):

```toml
[dependencies]
# Exact Git tag (recommended for releases)
math = { git = "https://github.com/owner/shiki-math", tag = "v1.2.0" }

# Host shorthand (normalized to https://github.com/owner/repo)
stats = { git = "github.com/owner/shiki-stats", tag = "v1.2.0" }

# SemVer tag requirement (resolves highest matching semver tag)
jsonx = { git = "github.com/owner/shiki-jsonx", version = "^1.2" }

# Exact commit SHA (7-40 hex chars; pinned to full 40-char SHA in shiki.lock)
pinned = { git = "https://gitlab.com/org/repo", rev = "a1b2c3d4e5f6" }

# Tracking branch (pinned to commit SHA in shiki.lock; updated via shiki lock/update)
bleeding = { git = "https://github.com/owner/repo", branch = "main" }

# Monorepo package in a subdirectory
units = { git = "github.com/owner/monorepo", tag = "v1.2.0", subdir = "packages/units" }

# Default remote HEAD (omitting selector)
latest = { git = "github.com/owner/repo" }
```

Validation rules:

- Specifying more than one of `tag`, `rev`, `branch`, or `version` is rejected (`SHK-I004`).
- Combining `git` with `path` or `package`, combining `path` with other fields, or passing unknown/non-string fields in any `[dependencies]` entry is rejected (`SHK-I004`) with a message naming the exact conflicting or unknown field.
- `subdir` must be a clean relative POSIX path with no leading `/`, no `\`, no `.` or `..` segments, and no control characters.

### 2. CLI Syntax

`shiki add` supports Git dependencies alongside existing `--path` and `--version` (registry) forms:

```sh
shiki add <alias> --git <url> [--tag TAG | --rev SHA | --branch NAME | --version REQ] [--subdir PATH]
```

Examples:

```sh
shiki add math --git github.com/owner/shiki-math --tag v1.2.0
shiki add math --git github.com/owner/shiki-math --version '^1.2'
shiki add math --git https://gitlab.com/org/repo --branch main
shiki add math --git file:///path/to/repo.git --rev a1b2c3d
shiki add units --git github.com/owner/monorepo --tag v1.2.0 --subdir packages/units
```

`shiki add --git` validates the manifest edit, resolves and caches the package (and its transitive dependencies), inspects declared effects and manifest permissions, atomically updates `shiki.toml` and `shiki.lock` (preserving existing locked registry pins when possible), and prints a supply-chain summary to stdout. If any validation or resolution step fails, neither `shiki.toml` nor `shiki.lock` is modified.

### 3. URL Normalization and Transport Security

Supported URL forms:

- `https://<host>/<path>` (no embedded username/password, query, or fragment)
- `ssh://[user@]<host>/<path>` (no embedded password, query, or fragment)
- `file://<path>` (for local testing and air-gapped repositories)
- `http://127.0.0.1[:port]/...`, `http://[::1][:port]/...`, `http://localhost[:port]/...` (loopback HTTP only; non-loopback plain `http://` is rejected)
- Shorthand `<host>/<owner>/<repo>[...]` where `<host>` contains a `.` (such as `github.com/owner/repo` or `gitlab.com/group/sub/repo`), normalized to `https://<host>/<owner>/<repo>[...]`

Security restrictions:

- Leading `-` values (including in URL hosts and SSH usernames), whitespace, control characters, and `ext::` transports are rejected.
- All Git invocations clear inherited repository environment overrides (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`), pass `--` before URLs/refspecs/paths, disable interactive prompts (`GIT_TERMINAL_PROMPT=0`), disable hooks (`core.hooksPath=/dev/null` and `--template=`), disable symlinks (`core.symlinks=false`), disable fsmonitor (`core.fsmonitor=false`), disable submodules (`submodule.recurse=false`), disable background GC (`gc.auto=0`), enforce object validation (`fetch.fsckObjects=true`, `transfer.fsckObjects=true`), block `ext::` (`protocol.ext.allow=never`), and apply strict subprocess timeouts and bounded stdout/stderr caps.
- Network Git commands (`ls-remote`, `fetch`) strictly pin `GIT_ALLOW_PROTOCOL` to the validated URL's single scheme (`https`, `ssh`, `file`, or loopback `http`), preventing HTTPS-to-HTTP redirect downgrades or cross-scheme pivots.
- Remote Git packages (`https://` / `ssh://`) cannot transitively depend on `file://` or plain `http://` Git URLs. Directory registry packages (`shiki publish`) cannot contain `path` or `git` dependencies.

### 4. SemVer Tag Resolution (`version`)

When `version = "<req>"` is specified on a Git dependency:

1. `shiki` queries `git ls-remote --tags` and peels annotated tags (`refs/tags/<name>^{}`) to their underlying commit SHA.
2. Each tag name is matched by stripping an optional leading `v` (for example, `v1.2.0` and `1.2.0` both parse as `1.2.0`). Tags with build metadata are ignored.
3. For monorepo dependencies with `subdir`, top-level tags (`v1.2.0`) are checked first; if none match, prefixed tags `<subdir>/v<ver>` and `<subdir-basename>/v<ver>` are checked.
4. The highest `semver::Version` matching the `semver::VersionReq` (including standard SemVer prerelease rules) is selected and pinned to both its exact 40-character commit SHA and its resolved tag name in `shiki.lock`.

### 5. In-Memory Extraction, Cache Layout, and `--offline`

`shiki` never checks out Git working trees to disk. Instead:

- Bare repository mirrors are stored under `<cache>/git/repos/<sha256(canonical_url)>.git`.
- Verified canonical package bundles (`Bundle { manifest, sources }` encoded as compact UTF-8 JSON, identical to registry bundles) are stored under `<cache>/git/bundles/<sha256>.json`.
- `<cache>` resolves to `$SHIKI_CACHE_DIR` if set and non-empty, otherwise `~/.shiki/cache` (falling back to `<project>/.shiki/cache` if no home directory is available).
- Package files (`shiki.toml` and `src/**/*.shiki`, under optional `subdir`) are read straight from the bare mirror's object database via `git --literal-pathspecs ls-tree -r -z` and bounded `git cat-file blob`, validating every object ID as a 40-character SHA and rejecting duplicate tree paths.
- Concurrent fetches on a shared bare mirror are serialized via an atomic lock directory (`<repos>/<hash>.git.lock`) with stale-lock recovery.
- Symlinks (`120000`), submodules/gitlinks (`160000`), non-regular files, trees exceeding 4,096 entries or depth 64, and bundles exceeding 16 MiB are rejected.

Under `--offline`:

- `shiki` performs **zero** remote Git operations (`ls-remote` or `fetch`).
- It loads locked Git packages strictly from `<cache>/git/bundles/<sha256>.json` (or already-cached commits in `<cache>/git/repos/<url_hash>.git`), verifying SHA-256 integrity before parsing.
- Missing cached artifacts fail closed with an offline cache miss error (`SHK-I004`).
- Git dependencies coexist cleanly with `--path`, `--registry DIR`, `shiki mirror`, and `shiki sbom` in the same project.

### 6. Lockfile Representation and Tamper Detection (`LOCK_SCHEMA = 1`)

To maintain full Edition 2026 backwards compatibility, `shiki.lock` keeps `schemaVersion = 1`. Non-Git pins serialize identically to prior releases. Git pins set `source = "git"` and record optional fields omitted for non-Git pins:

```json
{
  "name": "shiki-math",
  "version": "1.2.0",
  "source": "git",
  "sha256": "<64-hex SHA-256 of canonical manifest+sources bundle>",
  "git": "https://github.com/owner/shiki-math",
  "rev": "<40-hex commit SHA>",
  "tag": "v1.2.0",
  "subdir": "packages/math",
  "license": "MIT",
  "effects": ["Console"],
  "dependencies": {}
}
```

Both **commit hash (`rev`)** and **content hash (`sha256`)** are verified:

- Under `--locked` (when not `--offline`), any dependency pinned via `tag` or SemVer `version` requires a valid matching tag recorded in `shiki.lock` (supporting multi-tag diamonds via optional `tags` when multiple distinct tags resolve to the same commit) and verifies via `git ls-remote` that every referenced remote tag still resolves to the locked `rev`. A force-moved or re-tagged release is rejected immediately, even when the local cache is warm.
- Under `shiki lock` / `shiki update`, prior Git pins are matched by repository identity `(git, subdir)` regardless of `[package].name`; if any immutable Git tag recorded in the previous `shiki.lock` changes its `rev` or `sha256` (even if the package was renamed), the update is rejected. Mutable `branch` selectors and SemVer upgrades to newer tags are permitted and emit a warning when declared effects increase.
- During `shiki add --git`, existing locked pins in `shiki.lock` are preserved rather than silently upgraded.
- Any modification to cached bundle bytes or package tree contents causes a `SHA-256 mismatch` error across `check`, `run`, `test`, `build`, `prove`, `profile`, and `sbom`.
- `shiki sbom` emits CycloneDX 1.6 properties `shiki:source="git"`, `shiki:git`, `shiki:rev`, optional `shiki:subdir`, `shiki:declaredEffects`, and the `SHA-256` hash.

### 7. Private Repository Authentication and Token Redaction

For `https://github.com/...` (or `$GH_HOST` when set):

1. If `GITHUB_TOKEN` (or `GH_TOKEN`) is set and non-empty, `shiki` authenticates using Git's environment-scoped configuration:
   - `GIT_CONFIG_COUNT=1`
   - `GIT_CONFIG_KEY_0=http.https://<host>/.extraHeader`
   - `GIT_CONFIG_VALUE_0=AUTHORIZATION: basic <base64("x-access-token:" + token)>`
2. If neither environment variable is set, `shiki` attempts a non-interactive fallback to `gh auth token --hostname <host>` when the `gh` CLI is available. If unavailable, `shiki` proceeds unauthenticated (allowing public repositories without any credentials).
3. If GitHub refuses the token, `shiki` tries the same command once more without it. A second refusal names the source of the token ([ADR 0480](0480-package-patches-and-token-fallback.md)).
4. Non-GitHub hosts continue to work with the user's configured Git credential helpers and SSH keys without prompting on a TTY.

Strict secret isolation guarantees:

- Tokens are resolved lazily only when a network Git command (`ls-remote` or `fetch`) actually runs, and are attached only to those network commands (never to local `init`, `rev-parse`, `ls-tree`, or `cat-file` calls).
- Tokens are passed only via child-process environment variables (never command-line arguments and never written to `.git/config`, `shiki.toml`, `shiki.lock`, or cache files).
- Header scope is restricted to the specific `https://<host>[:<port>]/` prefix so cross-host redirects do not forward credentials, and `GH_HOST` is validated to reject option-like or malformed values.
- All error messages and captured Git stderr are scrubbed to replace both raw tokens and their Base64 header encodings with `[REDACTED]`.

### 8. Transitive Resolution, Cycles, and Multi-Version Rules

Git dependencies resolve recursively using the same rules as root dependencies:

- **In-repo relative `path` dependencies** inside a Git package (common in monorepos) resolve relative to the package's `subdir` within the **same** `(git, rev)` commit. Any path attempting to escape above the repository root (`../..`) is rejected.
- **Cycle detection**: cycles through identical `(git, rev, subdir)` nodes or across different commits of the same `(git, subdir)` repository are rejected as `cyclic package dependency`.
- **Deduplication**: multiple edges resolving to the exact same `(git, rev, subdir)` share one package node in the graph, so nominal types from a shared diamond dependency unify cleanly.
- **Multi-version coexistence vs. conflict detection**:
  - Each package's `[package].version` determines its SemVer compatibility track: `(major, 0, 0)` for `major >= 1`, `(0, minor, 0)` for `0.minor.x` (`minor >= 1`), and `(0, 0, patch)` for `0.0.patch`.
  - Different compatibility tracks of the same `(git, subdir)` repository (for example, `v1.2.0` and `v2.0.0`) **coexist cleanly** as distinct isolated nodes in the dependency graph (consistent with ADR 0012).
  - Two distinct commits of the same `(git, subdir)` repository within the **same** SemVer compatibility track (for example, `v1.0.0` and `v1.2.0`, or two different commits both at `0.1.0`) are rejected with a clear `conflicting versions` error, preventing silent nominal-type splits across diamonds. The top-level `[patch]` can settle such a conflict by naming one source for the whole graph ([ADR 0480](0480-package-patches-and-token-fallback.md)).

#### Repository identity ([#1163](https://github.com/ks250206/shiki-lang/issues/1163))

One repository can be written in several ways. Where the rules above, and those for updates in section 6, compare a repository, they compare its **identity** and not the text of its URL:

| Written differently | Treated as |
| --- | --- |
| A trailing `/`, or one trailing `.git` | The same repository |
| Upper and lower case in the host | The same repository |
| A URL with and without the default port (`:443` for `https`, `:80` for `http`, `:22` for `ssh`) | The same repository |
| Upper and lower case in the path | Different repositories: only some hosts ignore it |
| Different schemes (`https`, `ssh`, `file`), users or other ports | Different repositories: access may differ, and nothing proves that they serve the same content |

- The URL is fetched as it was written, and each spelling has its own mirror. `shiki.lock` records the spelling of the first edge that reached the package. That spelling stays when a manifest writes the URL in another way: the lock is not stale, and only `shiki lock` rewrites it. Two spellings at the same commit and `subdir` are one package, and at two commits of one compatibility track they are `conflicting versions`.
- An existing `shiki.lock` that holds one package once per spelling is read as it is, also with `--locked` and `--offline`, so no project breaks by updating `shiki`. Its types stay apart until the next `shiki lock` or `shiki update` merges the two entries. A merge that finds two commits of one track reports the conflict.
- When a type mismatch (`SHK-T001`) names two types alike from different packages of the lock, the message adds where each comes from: `Token comes from different packages: common 1.0.0 (https://github.com/owner/common at 035a07492fdd), common 2.0.0 (... at 2c037c9b332c)`.

### 9. Supply-Chain Safety Summary on `shiki add`

During `shiki add`, `shiki` parses all `.shiki` modules in the added package (and its transitive dependencies) to collect declared `effects { ... }` as well as any `[capabilities]` / `[permissions]` entries in `shiki.toml`, and displays a clear summary:

```text
Added netutil (netutil 1.2.0, git https://github.com/owner/netutil @ a1b2c3d4e5f6 (tag v1.2.0), sha256 9f8e7d6c5b4a)
  effects: Console, Network
  declared permissions: network=["api.example.com"] (self-declared metadata only; grants no runtime permissions — runtime access requires --policy)
```

Pure packages explicitly report `effects: none (pure)` and `declared permissions: none (self-declared metadata only; grants no runtime permissions — runtime access requires --policy)`. `[capabilities]` and `[permissions]` in `shiki.toml` are **self-declared metadata only** and grant zero runtime permissions; runtime enforcement is strictly controlled by `--policy`. Transitive dependencies with non-empty effects or permissions are listed underneath. All untrusted manifest strings, keys, and values (including numeric capabilities) are sanitized to escape ANSI control sequences and Unicode bidi overrides before terminal display.

### 10. Package Discovery Convention (No Central Registry)

Without a central registry service, packages are discovered via standard Git forge conventions:

- **GitHub topic**: publish Shiki library repositories with the GitHub repository topic **`shiki-package`** (searchable at `https://github.com/topics/shiki-package`).
- **Repository layout**: place `shiki.toml` and `src/lib.shiki` at the repository root (or under `packages/<name>/` for monorepos, documenting the `--subdir` path in `README.md`).
- **Release tagging**: tag immutable SemVer releases as `vMAJOR.MINOR.PATCH` (e.g., `v1.0.0`, `v1.2.0`) so consumers can specify either `--tag v1.2.0` or `--version '^1.2'`.
- **Metadata**: declare `license` in `[package]` and any expected host capabilities in `[capabilities]` (self-declared metadata only — grants zero runtime permissions; runtime enforcement requires `--policy`) so `shiki add` and `shiki sbom` surface accurate provenance and capability summaries.

## Consequences

- Projects can depend directly on GitHub, GitLab, self-hosted, or local `file://` Git repositories without waiting for a hosted central registry.
- Lock schema 1 and Edition 2026 compatibility remain 100% intact (`shiki compat --against specification/edition-2026.json` stays `"compatible": true`).
- Zero new Cargo dependencies are added; only the system `git` executable is required when resolving uncached Git dependencies.
- Re-tagged releases, cached bundle tampering, symlink escapes, cyclic graphs, same-major version conflicts, and accidental token leaks are all prevented fail-closed.
