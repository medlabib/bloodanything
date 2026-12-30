"""End-to-end HTTP/1.1 parity tests across C darkhttpd, Blood, Rust, Node, and Python."""
from __future__ import annotations

import hashlib
import http.client
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

import pytest

ROOT = Path(__file__).resolve().parent
WWW = ROOT / "www"


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def wait_port(port: int, timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.02)
    raise RuntimeError(f"port {port} did not open within {timeout}s")


def raw_get(port: int, request_bytes: bytes) -> tuple[int, dict[str, str], bytes]:
    with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
        s.sendall(request_bytes)
        data = bytearray()
        while True:
            chunk = s.recv(65536)
            if not chunk:
                break
            data.extend(chunk)
    head, _, body = bytes(data).partition(b"\r\n\r\n")
    lines = head.decode("latin1").split("\r\n")
    status = int(lines[0].split(" ")[1])
    headers: dict[str, str] = {}
    for line in lines[1:]:
        if ":" in line:
            k, v = line.split(":", 1)
            headers[k.strip().lower()] = v.strip()
    return status, headers, body


def server_specs() -> list[tuple[str, list[str]]]:
    specs: list[tuple[str, list[str]]] = [
        ("c", [str(ROOT / "c_orig" / "darkhttpd-c"), str(WWW), "--addr", "127.0.0.1", "--log", "/dev/null", "--port"]),
        ("blood", [str(ROOT / "blood_server" / "darkhttpd-blood"), str(WWW), "--port"]),
        ("rust_default", [str(ROOT / "rust_server" / "darkhttpd-rust-default"), str(WWW), "--port"]),
        ("rust_parity", [str(ROOT / "rust_server" / "darkhttpd-rust-parity"), str(WWW), "--port"]),
        ("node", ["node", str(ROOT / "darkhttpd_node.mjs"), str(WWW), "--port"]),
        ("python", [sys.executable, str(ROOT / "darkhttpd_py.py"), str(WWW), "--port"]),
    ]
    return specs


@pytest.mark.parametrize("name,cmd_prefix", server_specs(), ids=[s[0] for s in server_specs()])
def test_http_parity(name: str, cmd_prefix: list[str]) -> None:
    assert (WWW / "index.html").is_file(), "run gen_www.py first"
    port = free_port()
    proc = subprocess.Popen(
        cmd_prefix + [str(port)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        wait_port(port)

        expected_index = (WWW / "index.html").read_bytes()
        expected_med = (WWW / "medium.bin").read_bytes()
        expected_large = (WWW / "large.bin").read_bytes()
        expected_space = (WWW / "hello world.txt").read_bytes()
        expected_unknown = (WWW / "unknown.xyz").read_bytes()

        # 1. Keep-alive multiple requests on a single TCP connection
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5.0)
        for path, exp_body, exp_mime in [
            ("/", expected_index, "text/html"),
            ("/index.html", expected_index, "text/html"),
            ("/style.css", (WWW / "style.css").read_bytes(), "text/css"),
            ("/app.js", (WWW / "app.js").read_bytes(), "text/javascript"),
            ("/data.json", (WWW / "data.json").read_bytes(), "application/json"),
            ("/icon.svg", (WWW / "icon.svg").read_bytes(), "image/svg+xml"),
            ("/hello%20world.txt", expected_space, "text/plain"),
            ("/unknown.xyz", expected_unknown, "application/octet-stream"),
            ("/medium.bin", expected_med, "application/octet-stream"),
        ]:
            conn.request("GET", path)
            resp = conn.getresponse()
            body = resp.read()
            assert resp.status == 200, f"{name} GET {path}: got {resp.status}"
            assert body == exp_body, f"{name} GET {path}: body mismatch"
            ct = (resp.getheader("Content-Type") or "").split(";")[0].strip().lower()
            assert ct == exp_mime, f"{name} GET {path}: mime {ct} != {exp_mime}"
            assert int(resp.getheader("Content-Length") or -1) == len(exp_body)

        # 2. HEAD
        conn.request("HEAD", "/medium.bin")
        resp = conn.getresponse()
        body = resp.read()
        assert resp.status == 200
        assert body == b""
        assert int(resp.getheader("Content-Length") or -1) == len(expected_med)

        # 3. Range 206 (closed, open, suffix) and 416
        conn.request("GET", "/large.bin", headers={"Range": "bytes=4096-8191"})
        resp = conn.getresponse()
        body = resp.read()
        assert resp.status == 206, f"{name} Range closed: {resp.status}"
        assert body == expected_large[4096:8192]
        assert resp.getheader("Content-Range") == f"bytes 4096-8191/{len(expected_large)}"

        conn.request("GET", "/small.txt", headers={"Range": "bytes=100-"})
        resp = conn.getresponse()
        body = resp.read()
        expected_small = (WWW / "small.txt").read_bytes()
        assert resp.status == 206
        assert body == expected_small[100:]

        conn.request("GET", "/small.txt", headers={"Range": "bytes=-64"})
        resp = conn.getresponse()
        body = resp.read()
        assert resp.status == 206
        assert body == expected_small[-64:]

        conn.request("GET", "/small.txt", headers={"Range": "bytes=9999999-99999999"})
        resp = conn.getresponse()
        _ = resp.read()
        assert resp.status == 416

        # 4. 404 Not Found
        conn.request("GET", "/missing-file-check.txt")
        resp = conn.getresponse()
        _ = resp.read()
        assert resp.status == 404

        conn.close()

        # 5. Path traversal never leaks /etc/passwd
        for bad in [
            b"GET /../../etc/passwd HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            b"GET /%2e%2e/%2e%2e/etc/passwd HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        ]:
            status, _, body = raw_get(port, bad)
            assert status in (400, 403, 404), f"{name} traversal {bad!r} -> {status}"
            assert b"root:" not in body, f"{name} LEAKED /etc/passwd!"

        # 6. Verify SHA-256 of large.bin
        status, _, body = raw_get(port, b"GET /large.bin HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        assert status == 200
        assert hashlib.sha256(body).hexdigest() == hashlib.sha256(expected_large).hexdigest()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3)


def test_core_sanitizes_and_parses_ranges() -> None:
    import json
    sys.path.insert(0, str(ROOT))
    import darkhttpd_core as core

    r = json.loads(core.handle_http_request(json.dumps({
        "raw": "GET /large.bin HTTP/1.1\r\nHost: localhost\r\nRange: bytes=4096-8191\r\n\r\n",
        "file_size": 262144,
        "file_exists": True,
        "last_modified": "",
    })))
    assert r["status"] == 206 and r["content_length"] == 4096 and r["content_range"] == "bytes 4096-8191/262144"

    bad = json.loads(core.handle_http_request(json.dumps({
        "raw": "GET /%2e%2e/etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "file_size": 100,
        "file_exists": True,
        "last_modified": "",
    })))
    assert bad["status"] == 400 and bad["safe_path"] == ""
