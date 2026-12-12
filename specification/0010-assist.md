# 0010 — Development tools and local providers

An expression hole introduces a fresh inference variable. Inspection exposes its resolved type, UTF-8 range and name. Only complete programs can be returned by check, including the paths used by execution, compilation and verification.

The patch preview consumes one named hole in a self-contained file. It checks SHA-256 over the exact source bytes, parses one expression, inserts it in parentheses and rechecks the entire source. The CLI prints the candidate. The stdio MCP server accepts text only and exposes inspection and preview over JSON-RPC, protocol 2025-06-18. Neither API writes code or executes it.

The notebook uses one nullary function per cell. Resolved references, including references in contracts, induce a static graph. A cycle fails before evaluation. In a stdio session, pure cells reuse previous scalar or scientific results until their source or any dependency changes. Console cells require explicit approval on every update. Blocked dependencies block consumers. Each session is process-local. A cell gets a cooperative two-second deadline.

Ai.generate_int requires Async, Network and LLM effects and an explicitly configured loopback endpoint with a matching socket grant. It asks a local Chat Completions endpoint for a strict object and independently decodes the signed integer. No tools or project files are sent. Schema conformance does not imply factual accuracy.
