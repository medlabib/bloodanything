# Install, connect and release the host harness

## Install

Use a published host archive from the [GitHub releases page](https://github.com/medlabib/bloodanything/releases) when available, or build the matching source version:

```sh
cargo build --release --locked --bin blood-anything
./target/release/blood-anything --version
./target/release/blood-anything doctor
```

Install the Blood compiler separately for bridge compilation and gate tests.
The pinned Linux compatibility jobs exercise public Blood v0.0.26/v0.0.28
releases. Host CI targets Linux, macOS and Windows, but compiler-dependent
bridge support across those platforms is not guaranteed.

Each release archive includes an adjacent SHA-256 checksum file. On Linux,
verify it with `sha256sum -c ARCHIVE.sha256`; on macOS use
`shasum -a 256 -c ARCHIVE.sha256`; on Windows, compare
`Get-FileHash ARCHIVE -Algorithm SHA256` to the provided digest. Extract the
archive and place the executable on PATH. Checksums detect corruption; they
are not independent code signatures.

## Connect an MCP client

For clients accepting an MCP server configuration:

```json
{
  "mcpServers": {
    "blood-anything": {
      "command": "/absolute/path/to/blood-anything",
      "args": ["mcp", "--stdio"]
    }
  }
}
```

Use an absolute path to a trusted executable (on Windows, use the executable
ending in .exe and JSON-escaped backslashes). The agent supplies an explicit
project_root for each tool. Start with doctor and plan; inspect audit
before running anything that changes project state. Do not point the server
at an untrusted project with commands you have not reviewed. The HTTP
transport should remain loopback-only unless you separately secure access.

Use [native adapter contracts](native-adapters.md) for pure C, C++, Rust,
C# and Go functions where explicit oracles are needed. The [tile-budget
example](../examples/tile-budget/) is a reproducible manual C integration.

## Prepare a release

1. Update the workspace version, lockfile, resource manifest, citation,
   landing metadata and changelog. Run `cargo test --workspace --locked`
   and the compatibility and integration checks.
2. Manually dispatch the Release host CLI workflow on the desired commit
   to smoke-test packaging without creating a release.
3. After reviewing the tests, tag the version (e.g. `v0.2.0`) and push the
   tag. The workflow builds each host archive, verifies its extracted
   executable and checksums, and creates a **draft** GitHub release.
4. Review the draft artifacts and notes, then publish it. A successful
   version bump alone does not mean a release has been published.

The target matrix is Linux x86_64, macOS ARM64, and Windows x86_64. For a
local release archive, run the same packager with Python 3.12 or newer:

```sh
python3 scripts/package_release.py --binary target/release/blood-anything --target x86_64-unknown-linux-gnu
```

Choose the label matching your built binary and use the .exe filename for
Windows packaging.
