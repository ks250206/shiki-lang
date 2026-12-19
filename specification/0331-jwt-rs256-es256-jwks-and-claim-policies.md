# ADR 0331 — JWT asymmetric signatures, JWKS and claim policies

Accepted for #363. The interpreter and the native and WASI crypto providers
share RustCrypto operations in `shiki-jose`. Guest builds use the existing
provider ABI. Programs outside the direct compiler subset can use the
existing bundled runner, which calls the same Rust operations. RSA signing
uses OS randomness for blinding and is disabled on wasm32-unknown-unknown.
No HTTP client, key cache or implicit trust store is added.

## Key and signature formats

* `sign_rs256(private_der, claims)` accepts unencrypted PKCS#8 DER.
  `verify_rs256(n, e, token, opts)` takes minimal unsigned big-endian RSA
  components. RSA keys are limited to 2048–4096 bits. The library checks the
  exponent and PKCS#1 v1.5 SHA-256 encoding, and the signature must have
  modulus width and be smaller than the modulus (RFC 7518 §3.3, RFC 8017).
* `sign_es256(scalar, claims)` takes exactly 32 bytes. Pass an uncompressed
  SEC1 point (04 followed by 32-byte x and y) to `verify_es256(point, token, opts)`.
  RustCrypto validates points and scalars. The signature is the 64-byte
  concatenation of r and s (RFC 7518 §3.4).
* The corresponding `std.crypto` functions take message bytes in place of
  claims. Verification takes message and signature in place of token and
  options. Private inputs are ordinary guest arrays. Treat them as secrets.

## Selecting a verification key

`decode_header(token)` and `decode_unverified(token).header` expose untrusted
alg, kid and typ. Duplicate JSON keys, non-string metadata and unknown algorithms
(including none) fail. Signing helpers emit typ JWT and omit kid. Verification
checks the original encoded segments before parsing claims.

Use `parse_jwk(json)` or `parse_jwks(json)` with trusted issuer data (RFC 7517).
Unsupported key types or curves reject the set. RSA n/e, EC P-256 x/y and
OKP Ed25519 x use unpadded base64url. Cryptographic key checks run on use.
`verify_with_jwks(set, token, opts)` excludes symmetric algorithms and requires
the key type and curve to bind the algorithm. If present, use must be sig and
alg must match. A supplied kid must match exactly. Exactly one eligible key
must remain, even if kid is absent. A missing match with kid produces
`no matching JWK for kid: ...`. Refresh only from a configured issuer,
rate-limit retries and never construct a URL from the header.

## Claim validation

`verify_options(now)` and the original four-argument `VerifyOptions.try_from`
default to optional exp and unchecked iat. An explicit constructor preserves
the old arity. Verification also checks nonnegative leeway for updated records.
All times are integer seconds using the existing NumericDate rounding.
`with_require_exp(opts, true)` requires exp. `with_reject_future_iat(opts, true)`
checks a present iat against now plus leeway. `with_max_age(opts, seconds)`
requires iat, enables the future check and rejects negative limits or age
greater than the limit plus leeway. Both iat boundaries are inclusive.
The comparisons avoid overflowing at either end of the Int range.

The CLI suite runs `fixtures/jwt.shiki` against all three targets, including
independently signed tokens, rotation, ambiguous selection and malformed inputs.
