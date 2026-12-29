# Upstream Attribution

- **Project**: `librespot` — Open Source Spotify client library
- **Repository**: https://github.com/librespot-org/librespot
- **Commit SHA**: `15e02e86c72d96dd39d548e3749f00abe39ffdde`
- **License**: MIT License (`Copyright (c) 2015 Paul Lietar`) — verbatim copy in [`LICENSE.librespot`](LICENSE.librespot)

## Extracted / Adapted Modules

1. [`orig_librespot_cli/src/range_set.rs`](orig_librespot_cli/src/range_set.rs)
   - **Verbatim, unmodified copy** of `audio/src/range_set.rs` (lines 1–244).
2. [`orig_librespot_cli/src/shuffle_vec.rs`](orig_librespot_cli/src/shuffle_vec.rs)
   - **Verbatim, unmodified copy** of `connect/src/shuffle_vec.rs` (lines 1–221).
   - Wired via [`orig_librespot_cli/rand_compat/`](orig_librespot_cli/rand_compat/) (a tiny zero-dep local `rand` compatibility shim using SplitMix64 `u % (i + 1)`) and a no-op `info!` macro so the upstream file compiles unmodified offline and matches Python, TypeScript, and Blood shuffle permutations bit-for-bit.
3. [`orig_librespot_cli/src/spotify_id.rs`](orig_librespot_cli/src/spotify_id.rs)
   - Self-contained port of `core/src/spotify_id.rs` (128-bit four-`u32`-limb Trezor Base62 encoder/decoder + Base16 hex conversion) and `core/src/spotify_uri.rs` (canonical `spotify:{track|album|artist|episode|show|playlist}:<id>`, `spotify:user:<user>:playlist:<id>`, and `spotify:local:...` parsing/normalization), stripped of protobuf/thiserror dependencies so it runs completely offline with zero network or audio hardware.
4. Full CLI application (`spotctl`) independently implemented in:
   - Original Rust (`orig_librespot_cli/` — both default `--release` and `x86-64-v3` + `overflow-checks=yes` parity builds)
   - Blood `v0.0.26` (`blood_cli/main.blood` standalone ELF + `blood/spot_core_py_run_spot_core/port.blood` verified via `blood-anything`)
   - TypeScript (`spotctl.ts`, Node.js v22 `--experimental-strip-types`)
   - Python (`spotctl.py` + `spot_core.py`, Python 3.12)
