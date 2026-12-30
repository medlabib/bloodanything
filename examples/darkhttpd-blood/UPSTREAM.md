# Upstream Attribution

- **Project:** [`emikulic/darkhttpd`](https://github.com/emikulic/darkhttpd) (`darkhttpd/1.17.from.git`)
- **Commit:** `71dd1e983d6b18b0d4cd6f80d07b7bb1e24c5df1` (`2026-11-20`)
- **License:** ISC License — verbatim copy in [`LICENSE.darkhttpd`](LICENSE.darkhttpd)
- **Copied verbatim:** `c_orig/darkhttpd.c` (unmodified 3,252-line single-file C HTTP/1.1 server)

## What is compared

- `c_orig/darkhttpd.c` compiled with `gcc -O2` (reference C binary)
- `blood_server/darkhttpd.blood` compiled with Blood `0.0.28` (`--release --opt=3 --lto=thin`)
- `rust_server/src/main.rs` compiled with Rust `1.100.0` (both default `--release` and `rust-parity` with `-C target-cpu=x86-64-v3 -C overflow-checks=yes`)
- `darkhttpd_node.mjs` on Node.js `v22` (`node:http`)
- `darkhttpd_py.py` on Python `3.12` (stdlib `socket` / `http.server`)

All five variants serve the same generated static document root (`gen_www.py`) and implement identical semantics for `GET`/`HEAD`, `index.html`, percent-decoding, path-traversal rejection (`400`/`403`/`404`), `Range: bytes=...` (`206`/`416`), `If-Modified-Since` (`304`), `Connection: keep-alive` / `close`, and `darkhttpd`'s 48-entry `default_extension_map` MIME table.

`darkhttpd_core.py` extracts the pure HTTP/1.1 request parser, `urldecode`, path sanitizer, `Range` parser, MIME lookup, and header framer so `blood-anything` (`record`, `bridge`, `gate`, `fuzz`, `bench`) verifies the ported Blood core against the reference contract.
