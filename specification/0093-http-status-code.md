# ADR 0093: HTTP Status Code Enum (`std.http.StatusCode`)

## Context

`std.http` previously represented HTTP status codes exclusively as raw `Int` values (`Response.status`, `http.empty(404)`, `http.text(200, ...)`, `http.status_text(404)`). Callers had to remember numeric codes, write range comparisons manually, and could not exhaustively pattern-match standard status codes the way Rust's `http::StatusCode` or Go's `net/http` `Status*` constants allow.

Changing `Response.status` or existing `Int`-taking functions would break Edition 2026 source compatibility.

## Decision

Add a public algebraic data type `StatusCode` to `std.http` while keeping all existing `Int`-based fields and constructors unchanged:

- **Variant naming**: Every standard RFC 9110 / IANA status code (1xx–5xx, 61 standard codes) uses a `Status*` prefix (`StatusOk`, `StatusCreated`, `StatusNoContent`, `StatusNotFound`, `StatusInternalServerError`, etc.), matching Go's `http.Status*` naming convention and avoiding any module-scope collision with prelude `Result::Ok`.
- **Extension codes**: `StatusCustom(Int)` represents non-standard 3-digit codes (`100..=999`).
- **Canonical conversion**:
  - `http.status_from_code(code: Int) -> Result[StatusCode, String]` validates `100..=999` and always maps standard codes to their named variant (never `StatusCustom(200)`).
  - `http.status_code(status: StatusCode) -> Int` and `status.code()` return the numeric code.
  - `status.normalize() -> Result[StatusCode, String]` validates and canonicalizes any `StatusCode` (including manually constructed `StatusCustom(...)`).
- **Status metadata & builders (`impl StatusCode`)**:
  - `reason()`, `to_string()`, `is_informational()`, `is_success()`, `is_redirection()`, `is_client_error()`, `is_server_error()`, `is_error()`, `allows_body()`.
  - `empty()`, `text(value)`, `json(encoded)`, `html(value)`, `redirect(location)` delegate directly to the corresponding `std.http` response constructors.
  - `http.response(status: StatusCode, body: Array[Int]) -> Response` builds a raw binary response.
- **`impl Response` helpers**:
  - `status_code() -> Result[StatusCode, String]`, `status_text() -> String`, `with_status(status: StatusCode) -> Response`, and the class predicates `is_informational()`, `is_redirection()`, `is_client_error()`, `is_server_error()`, `is_error()` alongside the existing `is_success()`.
- **`http.status_text(Int)`**: Expanded to cover all 61 standard IANA codes while keeping all previously returned strings and `"Unknown"` fallback identical.

## Consequences

- Zero Edition 2026 breaking changes; existing code using `Response { status: 200, ... }` and `http.text(200, ...)` continues to compile and run identically.
- Pure Shiki implementation works identically on all four targets (interpreter, native, WASM, JavaScript) with zero new dependencies.
