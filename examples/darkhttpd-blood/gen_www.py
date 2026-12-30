"""Deterministic static wwwroot generator for darkhttpd-blood tests and benchmarks."""
from __future__ import annotations

from pathlib import Path
import sys


def generate(root: Path) -> None:
    root.mkdir(parents=True, exist_ok=True)
    (root / "index.html").write_text(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">"
        "<title>darkhttpd-blood</title><link rel=\"stylesheet\" href=\"/style.css\">"
        "</head><body><h1>darkhttpd-blood fixture</h1>"
        "<p>Static HTTP/1.1 parity payload.</p>"
        + ("<p>Benchmark body filler line for realistic 1 KB response framing.</p>\n" * 12)
        + "</body></html>\n",
        encoding="utf-8",
    )
    (root / "small.txt").write_text("hello from darkhttpd-blood\n" * 38, encoding="utf-8")
    (root / "style.css").write_text("body { font-family: sans-serif; color: #dc2626; }\n", encoding="utf-8")
    (root / "app.js").write_text("export const ok = true;\n", encoding="utf-8")
    (root / "data.json").write_text('{"server":"darkhttpd-blood","ok":true}\n', encoding="utf-8")
    (root / "icon.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="#dc2626"/></svg>\n',
        encoding="utf-8",
    )
    (root / "hello world.txt").write_text("percent encoded path ok\n", encoding="utf-8")
    (root / "unknown.xyz").write_bytes(b"RAWBIN\x00\x01\x02\x03")

    # Deterministic pseudo-random binary payloads: 64 KiB and 256 KiB
    seed = 0x123456789ABCDEF0
    buf = bytearray()
    for _ in range(262144 // 8):
        seed = (seed + 0x9E3779B97F4A7C15) & 0xFFFFFFFFFFFFFFFF
        z = seed
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & 0xFFFFFFFFFFFFFFFF
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & 0xFFFFFFFFFFFFFFFF
        z = z ^ (z >> 31)
        buf.extend(z.to_bytes(8, "little"))

    (root / "medium.bin").write_bytes(bytes(buf[:65536]))
    (root / "large.bin").write_bytes(bytes(buf[:262144]))


if __name__ == "__main__":
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "www"
    generate(out)
    print(f"generated {out}")
