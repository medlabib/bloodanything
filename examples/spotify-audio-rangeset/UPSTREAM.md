# Upstream Attribution

- **Project**: `librespot` — Open Source Spotify client library
- **Repository**: https://github.com/librespot-org/librespot
- **Commit SHA**: `15e02e86c72d96dd39d548e3749f00abe39ffdde`
- **License**: MIT License (`Copyright (c) 2015 Paul Lietar`) — verbatim copy in [`LICENSE.librespot`](LICENSE.librespot)

## Extracted / Adapted Files

1. [`rust_orig/src/range_set.rs`](rust_orig/src/range_set.rs)
   - Verbatim copy of `audio/src/range_set.rs` (lines 1–244) from `librespot` @ `15e02e86c72d96dd39d548e3749f00abe39ffdde`.
   - Implements disjoint sorted byte-interval `Range` and `RangeSet` (`add_range`, `add_range_set`, `subtract_range`, `subtract_range_set`, `minus`, `intersection`, `contained_length_from_value`, `len`, `iter`). Zero external dependencies (pure Rust `std`).
2. Streaming CDN byte-range & read-ahead gap scheduler (`simulate_audio_stream`)
   - Inspired by `librespot-audio`'s `RangeSet` usage in `audio/src/fetch/receive.rs` and `audio/src/fetch/mod.rs` (tracking `downloaded_ranges`, `requested_ranges`, read-ahead window gap calculation on seeks, and cache eviction without requiring network sockets or audio hardware).
   - Independently implemented for Python (`rangeset.py`), TypeScript (`rangeset.ts`), Rust wrapper (`rust_orig/src/lib.rs`), and Blood (`blood/rangeset_py_simulate_audio_stream/port.blood`).
