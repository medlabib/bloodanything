# Security Policy

`blood-anything` is an experimental migration harness targeting pre-alpha [Blood](https://github.com/anomalyco/blood) (`v0.0.26` tested).

## Reporting a Vulnerability

Please do not open public issues for security vulnerabilities (for example, FFI memory-safety escapes, sandbox bypasses in Wasm/effect replay, path traversal in lockfile or task handling, or MCP server authentication/exposure issues).

Use GitHub's private vulnerability reporting (**Security** → **Report a vulnerability**) on [`medlabib/bloodanything`](https://github.com/medlabib/bloodanything/security), or contact the maintainer via GitHub if private reporting is unavailable.

## Scope Notes

- The MCP HTTP server (`blood-anything mcp --http 127.0.0.1:8787`) binds to localhost by default and should not be exposed directly to untrusted networks.
- Blood is pre-alpha; upstream notes that cryptography and TLS in Blood are unaudited and not intended for production security boundaries.
- Always run `blood-anything gate` and `blood-anything fuzz` and review generated `ffi_shim.blood` wrappers before running `lift` against production callers.
