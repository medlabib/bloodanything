"""Pure HTTP/1.1 request parser, path sanitizer, Range parser, and MIME lookup matching emikulic/darkhttpd."""
from __future__ import annotations

import json

DEFAULT_MIME = "application/octet-stream"

# Copied from emikulic/darkhttpd default_extension_map (48 MIME groups)
MIME_MAP: dict[str, str] = {
    "jar": "application/java-archive",
    "json": "application/json",
    "jsonld": "application/ld+json",
    "webmanifest": "application/manifest+json",
    "pdf": "application/pdf",
    "rss": "application/rss+xml",
    "wasm": "application/wasm",
    "xhtml": "application/xhtml+xml",
    "xhtm": "application/xhtml+xml",
    "xht": "application/xhtml+xml",
    "dtd": "application/xml-dtd",
    "xsl": "application/xml",
    "xml": "application/xml",
    "xslt": "application/xslt+xml",
    "zip": "application/zip",
    "aac": "audio/aac",
    "flac": "audio/flac",
    "m4a": "audio/mp4",
    "mp2": "audio/mpeg",
    "mp3": "audio/mpeg",
    "mpga": "audio/mpeg",
    "ogg": "audio/ogg",
    "opus": "audio/ogg",
    "oga": "audio/ogg",
    "spx": "audio/ogg",
    "wav": "audio/wav",
    "weba": "audio/webm",
    "mka": "audio/x-matroska",
    "m3u": "audio/x-mpegurl",
    "m3u8": "audio/x-mpegurl",
    "otf": "font/otf",
    "ttf": "font/ttf",
    "woff": "font/woff",
    "woff2": "font/woff2",
    "apng": "image/apng",
    "avif": "image/avif",
    "bmp": "image/bmp",
    "gif": "image/gif",
    "jpeg": "image/jpeg",
    "jpe": "image/jpeg",
    "jpg": "image/jpeg",
    "jfif": "image/jpeg",
    "jxl": "image/jxl",
    "png": "image/png",
    "svg": "image/svg+xml",
    "svgz": "image/svg+xml",
    "ico": "image/vnd.microsoft.icon",
    "webp": "image/webp",
    "css": "text/css",
    "csv": "text/csv",
    "html": "text/html",
    "htm": "text/html",
    "js": "text/javascript",
    "mjs": "text/javascript",
    "txt": "text/plain",
    "asc": "text/plain",
    "conf": "text/plain",
    "log": "text/plain",
    "vtt": "text/vtt",
    "mp4": "video/mp4",
    "m4v": "video/mp4",
    "mpeg": "video/mpeg",
    "mpe": "video/mpeg",
    "mpg": "video/mpeg",
    "ogv": "video/ogg",
    "qt": "video/quicktime",
    "mov": "video/quicktime",
    "webm": "video/webm",
    "mkv": "video/x-matroska",
    "avi": "video/x-msvideo",
}


def _hex_val(b: int) -> int:
    if 48 <= b <= 57:
        return b - 48
    if 65 <= b <= 70:
        return b - 55
    if 97 <= b <= 102:
        return b - 87
    return -1


def urldecode_bytes(raw: str) -> bytes:
    src = raw.encode("utf-8", errors="surrogateescape")
    out = bytearray()
    i = 0
    n = len(src)
    while i < n:
        if src[i] == 37 and i + 2 < n:
            hi = _hex_val(src[i + 1])
            lo = _hex_val(src[i + 2])
            if hi >= 0 and lo >= 0:
                out.append(hi * 16 + lo)
                i += 3
                continue
        out.append(src[i])
        i += 1
    return bytes(out)


def normalize_uri(url: str) -> str:
    pos = 0
    if url.startswith("http://"):
        pos = 7
    elif url.startswith("https://"):
        pos = 8
    if pos > 0:
        slash = url.find("/", pos)
        url = "/" if slash < 0 else url[slash:]
    q = url.find("?")
    if q >= 0:
        url = url[:q]
    h = url.find("#")
    if h >= 0:
        url = url[:h]
    return url


def sanitize_path(url: str) -> tuple[bool, str]:
    """Returns (ok, safe_rel_path). Rejects NUL bytes, backslashes, and escapes above root."""
    norm = normalize_uri(url)
    if not norm.startswith("/"):
        return False, ""
    decoded = urldecode_bytes(norm)
    if 0 in decoded or 92 in decoded:
        return False, ""
    try:
        text = decoded.decode("utf-8")
    except UnicodeDecodeError:
        return False, ""
    parts: list[str] = []
    for seg in text.split("/"):
        if not seg or seg == ".":
            continue
        if seg == "..":
            if not parts:
                return False, ""
            parts.pop()
        else:
            parts.append(seg)
    return True, "/".join(parts)


def mime_for_path(rel_path: str) -> str:
    dot = rel_path.rfind(".")
    slash = rel_path.rfind("/")
    if dot < 0 or dot < slash or dot + 1 >= len(rel_path):
        return DEFAULT_MIME
    ext = rel_path[dot + 1 :].lower()
    return MIME_MAP.get(ext, DEFAULT_MIME)


def parse_range_header(val: str) -> tuple[bool, bool, int, bool, int]:
    """Returns (valid, has_begin, begin, has_end, end) matching darkhttpd parse_range_field."""
    if not val.startswith("bytes="):
        return False, False, 0, False, 0
    s = val[6:].strip()
    n = len(s)
    i = 0
    while i < n and 48 <= ord(s[i]) <= 57:
        i += 1
    if i == n or s[i] != "-":
        return False, False, 0, False, 0
    has_begin = i > 0
    begin = int(s[:i]) if has_begin else 0
    j = i + 1
    k = j
    while k < n and 48 <= ord(s[k]) <= 57:
        k += 1
    if k != n and s[k] != ",":
        return False, False, 0, False, 0
    has_end = k > j
    end = int(s[j:k]) if has_end else 0
    if not has_begin and not has_end:
        return False, False, 0, False, 0
    return True, has_begin, begin, has_end, end


def handle_http_request(payload_json: str) -> str:
    """Deterministic HTTP/1.1 request handler decision used for blood-anything gate/fuzz/bench."""
    req = json.loads(payload_json)
    if not isinstance(req, dict):
        raise ValueError("invalid request")
    raw = req.get("raw")
    file_size = req.get("file_size", 0)
    file_exists = req.get("file_exists", False)
    last_modified = req.get("last_modified", "")
    if not isinstance(raw, str):
        raise ValueError("invalid raw")
    if isinstance(file_size, bool) or not isinstance(file_size, int) or file_size < 0:
        raise ValueError("invalid file_size")
    if not isinstance(file_exists, bool):
        raise ValueError("invalid file_exists")
    if not isinstance(last_modified, str):
        raise ValueError("invalid last_modified")

    sep = raw.find("\r\n")
    line = raw if sep < 0 else raw[:sep]
    tokens = line.split(" ")
    if len(tokens) < 3 or not tokens[2].startswith("HTTP/1."):
        return json.dumps(
            {
                "status": 400,
                "reason": "Bad Request",
                "safe_path": "",
                "content_type": "text/plain",
                "content_length": 12,
                "range_start": 0,
                "range_end": 0,
                "content_range": "",
                "send_body": True,
                "keep_alive": False,
            },
            separators=(",", ":"),
        )

    method = tokens[0].upper()
    url = tokens[1]
    version = tokens[2]

    headers: dict[str, str] = {}
    if sep >= 0:
        for hline in raw[sep + 2 :].split("\r\n"):
            if not hline:
                break
            col = hline.find(":")
            if col > 0:
                headers[hline[:col].strip().lower()] = hline[col + 1 :].strip()

    conn_hdr = headers.get("connection", "").lower()
    if version == "HTTP/1.1":
        keep_alive = conn_hdr != "close"
    else:
        keep_alive = conn_hdr == "keep-alive"

    if method not in ("GET", "HEAD"):
        return json.dumps(
            {
                "status": 501,
                "reason": "Not Implemented",
                "safe_path": "",
                "content_type": "text/plain",
                "content_length": 16,
                "range_start": 0,
                "range_end": 0,
                "content_range": "",
                "send_body": method != "HEAD",
                "keep_alive": keep_alive,
            },
            separators=(",", ":"),
        )

    ok, rel = sanitize_path(url)
    if not ok:
        return json.dumps(
            {
                "status": 400,
                "reason": "Bad Request",
                "safe_path": "",
                "content_type": "text/plain",
                "content_length": 12,
                "range_start": 0,
                "range_end": 0,
                "content_range": "",
                "send_body": method != "HEAD",
                "keep_alive": False,
            },
            separators=(",", ":"),
        )

    if rel == "":
        rel = "index.html"
    elif url.endswith("/"):
        rel = rel + "/index.html"

    if not file_exists:
        return json.dumps(
            {
                "status": 404,
                "reason": "Not Found",
                "safe_path": rel,
                "content_type": "text/plain",
                "content_length": 10,
                "range_start": 0,
                "range_end": 0,
                "content_range": "",
                "send_body": method != "HEAD",
                "keep_alive": keep_alive,
            },
            separators=(",", ":"),
        )

    ctype = mime_for_path(rel)
    ims = headers.get("if-modified-since", "")
    if last_modified and ims == last_modified:
        return json.dumps(
            {
                "status": 304,
                "reason": "Not Modified",
                "safe_path": rel,
                "content_type": ctype,
                "content_length": 0,
                "range_start": 0,
                "range_end": 0,
                "content_range": "",
                "send_body": False,
                "keep_alive": keep_alive,
            },
            separators=(",", ":"),
        )

    range_hdr = headers.get("range", "")
    if range_hdr:
        valid, hb, bval, he, eval_ = parse_range_header(range_hdr)
        if valid:
            if file_size == 0:
                return json.dumps(
                    {
                        "status": 416,
                        "reason": "Range Not Satisfiable",
                        "safe_path": rel,
                        "content_type": "text/plain",
                        "content_length": 22,
                        "range_start": 0,
                        "range_end": 0,
                        "content_range": "bytes */0",
                        "send_body": method != "HEAD",
                        "keep_alive": keep_alive,
                    },
                    separators=(",", ":"),
                )
            if hb and he:
                rs = bval
                re_ = eval_ if eval_ < file_size else file_size - 1
            elif hb and not he:
                rs = bval
                re_ = file_size - 1
            else:
                if eval_ == 0:
                    rs = file_size
                    re_ = file_size - 1
                elif eval_ >= file_size:
                    rs = 0
                    re_ = file_size - 1
                else:
                    rs = file_size - eval_
                    re_ = file_size - 1
            if rs >= file_size or rs > re_:
                return json.dumps(
                    {
                        "status": 416,
                        "reason": "Range Not Satisfiable",
                        "safe_path": rel,
                        "content_type": "text/plain",
                        "content_length": 22,
                        "range_start": 0,
                        "range_end": 0,
                        "content_range": f"bytes */{file_size}",
                        "send_body": method != "HEAD",
                        "keep_alive": keep_alive,
                    },
                    separators=(",", ":"),
                )
            clen = re_ - rs + 1
            return json.dumps(
                {
                    "status": 206,
                    "reason": "Partial Content",
                    "safe_path": rel,
                    "content_type": ctype,
                    "content_length": clen,
                    "range_start": rs,
                    "range_end": re_,
                    "content_range": f"bytes {rs}-{re_}/{file_size}",
                    "send_body": method != "HEAD",
                    "keep_alive": keep_alive,
                },
                separators=(",", ":"),
            )

    return json.dumps(
        {
            "status": 200,
            "reason": "OK",
            "safe_path": rel,
            "content_type": ctype,
            "content_length": file_size,
            "range_start": 0,
            "range_end": file_size - 1 if file_size > 0 else 0,
            "content_range": "",
            "send_body": method != "HEAD",
            "keep_alive": keep_alive,
        },
        separators=(",", ":"),
    )
