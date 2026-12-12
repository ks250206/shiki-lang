# ADR 0037 — Signed registry imports

The native CLI extends [the directory protocol](0012-distribution.md) with a separate, explicit import step. A project, an import statement, a lockfile and the registry environment variable cannot request network access. The caller chooses a base URL ending in a slash, one exact package name and SemVer, a trusted Ed25519 key and a destination directory. Use a dedicated directory with trusted local permissions. The resolver and schema 1 locks are unchanged. The signed receipt is separate from the lock and identifies the bytes by SHA-256.

For canonical base URL B, name N and version V, request B + N + "/" + V + ".sig" (64 binary bytes) and then the corresponding ".json" (up to 16 MiB). The signature covers these UTF-8 lines, each including a final LF.

1. `shiki-mirror-v1`
2. B (WHATWG URL serialization)
3. N
4. V
5. Lowercase SHA-256 in hexadecimal over the exact JSON bytes

Use HTTPS with WebPKI trust roots. Plain HTTP is allowed only on literal IPv4 or IPv6 loopback for local registries. Reject redirects, credentials, query strings and fragments. Each request has a 30-second limit. Verify the signature before interpreting any downloaded source. Check canonical bundle bytes, manifest, identity, paths, dependencies and source syntax as for local publication. An atomic non-replacing write permits identical retries and preserves a conflicting local version. The CLI prints the registry, key, name, version, digest and signature bytes as JSON. It does no automatic discovery, signing, key rotation, freshness checking or transitive downloads.

The [distribution suite](../crates/shiki-cli/tests/distribution.rs) serves signed fixtures on loopback and tests changed origins, signatures, keys, versions, contents, redirects, immutable imports and offline reuse. See [the guide](../docs/src/content/docs/guide/distribution.md) for the signing procedure.
