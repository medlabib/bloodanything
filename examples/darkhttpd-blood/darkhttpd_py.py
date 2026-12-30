"""Python 3.12 stdlib HTTP/1.1 static server matching darkhttpd semantics."""
from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sys

from darkhttpd_core import mime_for_path, parse_range_header, sanitize_path

VERSION = "darkhttpd-py/0.1.0"


def make_handler(root: Path):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = VERSION
        sys_version = ""

        def log_message(self, format: str, *args) -> None:
            pass

        def _send_simple(self, code: int, reason: str, body: bytes, send_body: bool, extra: dict[str, str] | None = None, close: bool = False) -> None:
            self.send_response(code, reason)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            if extra:
                for k, v in extra.items():
                    self.send_header(k, v)
            if close:
                self.send_header("Connection", "close")
                self.close_connection = True
            self.end_headers()
            if send_body and body:
                self.wfile.write(body)

        def _handle(self, send_body: bool) -> None:
            ok, rel = sanitize_path(self.path)
            if not ok:
                self._send_simple(400, "Bad Request", b"Bad Request\n", send_body, close=True)
                return
            if not rel:
                rel = "index.html"
            elif self.path.split("?", 1)[0].endswith("/"):
                rel = rel + "/index.html"
            full = root / rel
            try:
                st = full.stat()
                if not full.is_file():
                    raise FileNotFoundError
            except OSError:
                self._send_simple(404, "Not Found", b"Not Found\n", send_body)
                return

            total = st.st_size
            ctype = mime_for_path(rel)
            rng_hdr = self.headers.get("Range", "")
            if rng_hdr:
                valid, hb, bval, he, eval_ = parse_range_header(rng_hdr)
                if valid:
                    if total == 0:
                        self._send_simple(416, "Range Not Satisfiable", b"Range Not Satisfiable\n", send_body, {"Content-Range": "bytes */0"})
                        return
                    if hb and he:
                        rs, re_ = bval, min(eval_, total - 1)
                    elif hb:
                        rs, re_ = bval, total - 1
                    else:
                        rs, re_ = (total if eval_ == 0 else max(0, total - eval_)), total - 1
                    if rs >= total or rs > re_:
                        self._send_simple(416, "Range Not Satisfiable", b"Range Not Satisfiable\n", send_body, {"Content-Range": f"bytes */{total}"})
                        return
                    clen = re_ - rs + 1
                    self.send_response(206, "Partial Content")
                    self.send_header("Accept-Ranges", "bytes")
                    self.send_header("Content-Type", ctype)
                    self.send_header("Content-Range", f"bytes {rs}-{re_}/{total}")
                    self.send_header("Content-Length", str(clen))
                    self.end_headers()
                    if send_body:
                        with full.open("rb") as f:
                            f.seek(rs)
                            self.wfile.write(f.read(clen))
                    return

            self.send_response(200, "OK")
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(total))
            self.end_headers()
            if send_body and total > 0:
                with full.open("rb") as f:
                    while True:
                        chunk = f.read(65536)
                        if not chunk:
                            break
                        self.wfile.write(chunk)

        def do_GET(self) -> None:
            self._handle(True)

        def do_HEAD(self) -> None:
            self._handle(False)

        def do_POST(self) -> None:
            self._send_simple(501, "Not Implemented", b"Not Implemented\n", True)

    return Handler


def main() -> None:
    args = sys.argv[1:]
    if "--version" in args:
        print(VERSION)
        return
    root = Path(args[0] if args else ".").resolve()
    port = 8080
    if "--port" in args:
        idx = args.index("--port")
        port = int(args[idx + 1])
    srv = ThreadingHTTPServer(("127.0.0.1", port), make_handler(root))
    srv.daemon_threads = True
    srv.serve_forever()


if __name__ == "__main__":
    main()
