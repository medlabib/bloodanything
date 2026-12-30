use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

const VERSION: &str = "darkhttpd-rust/0.1.0";

fn mime_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .filter(|e| e.len() < path.len() && !e.contains('/'))
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jar" => "application/java-archive",
        "json" => "application/json",
        "jsonld" => "application/ld+json",
        "webmanifest" => "application/manifest+json",
        "pdf" => "application/pdf",
        "rss" => "application/rss+xml",
        "wasm" => "application/wasm",
        "xhtml" | "xhtm" | "xht" => "application/xhtml+xml",
        "dtd" => "application/xml-dtd",
        "xsl" | "xml" => "application/xml",
        "xslt" => "application/xslt+xml",
        "zip" => "application/zip",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "mp2" | "mp3" | "mpga" => "audio/mpeg",
        "ogg" | "opus" | "oga" | "spx" => "audio/ogg",
        "wav" => "audio/wav",
        "weba" => "audio/webm",
        "mka" => "audio/x-matroska",
        "m3u" | "m3u8" => "audio/x-mpegurl",
        "otf" => "font/otf",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "apng" => "image/apng",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "jpeg" | "jpe" | "jpg" | "jfif" => "image/jpeg",
        "jxl" => "image/jxl",
        "png" => "image/png",
        "svg" | "svgz" => "image/svg+xml",
        "ico" => "image/vnd.microsoft.icon",
        "webp" => "image/webp",
        "css" => "text/css",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "txt" | "asc" | "conf" | "log" => "text/plain",
        "vtt" => "text/vtt",
        "mp4" | "m4v" => "video/mp4",
        "mpeg" | "mpe" | "mpg" => "video/mpeg",
        "ogv" => "video/ogg",
        "qt" | "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        _ => "application/octet-stream",
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn urldecode(input: &str) -> Vec<u8> {
    let b = input.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(hi), Some(lo)) = (hex_val(b[i + 1]), hex_val(b[i + 2]))
        {
            out.push(hi * 16 + lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn sanitize_uri(raw_url: &str) -> Option<String> {
    let mut u = raw_url;
    if let Some(rest) = u.strip_prefix("http://") {
        u = rest.find('/').map(|i| &rest[i..]).unwrap_or("/");
    } else if let Some(rest) = u.strip_prefix("https://") {
        u = rest.find('/').map(|i| &rest[i..]).unwrap_or("/");
    }
    if let Some(q) = u.find('?') {
        u = &u[..q];
    }
    if let Some(h) = u.find('#') {
        u = &u[..h];
    }
    if !u.starts_with('/') {
        return None;
    }
    let decoded = urldecode(u);
    if decoded.contains(&0) || decoded.contains(&b'\\') {
        return None;
    }
    let s = std::str::from_utf8(&decoded).ok()?;
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop()?;
        } else {
            parts.push(seg);
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() {
        out.push_str("index.html");
    } else if u.ends_with('/') {
        out.push_str("/index.html");
    }
    Some(out)
}

fn parse_range(val: &str) -> Option<(Option<u64>, Option<u64>)> {
    let s = val.strip_prefix("bytes=")?.trim();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == b.len() || b[i] != b'-' {
        return None;
    }
    let begin = if i > 0 { Some(s[..i].parse::<u64>().ok()?) } else { None };
    let j = i + 1;
    let mut k = j;
    while k < b.len() && b[k].is_ascii_digit() {
        k += 1;
    }
    if k != b.len() && b[k] != b',' {
        return None;
    }
    let end = if k > j { Some(s[j..k].parse::<u64>().ok()?) } else { None };
    if begin.is_none() && end.is_none() {
        return None;
    }
    Some((begin, end))
}

fn send_simple(stream: &mut TcpStream, code: u16, reason: &str, body: &[u8], send_body: bool, keep_alive: bool, extra: &str) -> std::io::Result<()> {
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let hdr = format!(
        "HTTP/1.1 {code} {reason}\r\nServer: {VERSION}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: {conn}\r\n{extra}\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    if send_body && !body.is_empty() {
        stream.write_all(body)?;
    }
    Ok(())
}

fn handle_client(mut stream: TcpStream, root: Arc<PathBuf>) {
    let _ = stream.set_nodelay(true);
    let mut buf = vec![0u8; 8192];
    let mut filled = 0usize;
    let mut io_buf = vec![0u8; 65536];

    loop {
        let hdr_end = loop {
            if let Some(pos) = buf[..filled].windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if filled >= buf.len() {
                let _ = send_simple(&mut stream, 400, "Bad Request", b"Bad Request\n", true, false, "");
                return;
            }
            match stream.read(&mut buf[filled..]) {
                Ok(0) | Err(_) => return,
                Ok(n) => filled += n,
            }
        };

        let raw_hdr = match std::str::from_utf8(&buf[..hdr_end - 4]) {
            Ok(s) => s,
            Err(_) => {
                let _ = send_simple(&mut stream, 400, "Bad Request", b"Bad Request\n", true, false, "");
                return;
            }
        };

        let mut lines = raw_hdr.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split(' ');
        let method = parts.next().unwrap_or("").to_ascii_uppercase();
        let url = parts.next().unwrap_or("");
        let ver = parts.next().unwrap_or("");

        if method.is_empty() || url.is_empty() || !ver.starts_with("HTTP/1.") {
            let _ = send_simple(&mut stream, 400, "Bad Request", b"Bad Request\n", true, false, "");
            return;
        }

        let mut keep_alive = ver == "HTTP/1.1";
        let mut range_hdr = "";
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("connection") {
                    if val.eq_ignore_ascii_case("close") {
                        keep_alive = false;
                    } else if val.eq_ignore_ascii_case("keep-alive") {
                        keep_alive = true;
                    }
                } else if key.eq_ignore_ascii_case("range") {
                    range_hdr = val;
                }
            }
        }

        let send_body = method != "HEAD";
        let ok = if method != "GET" && method != "HEAD" {
            send_simple(&mut stream, 501, "Not Implemented", b"Not Implemented\n", send_body, keep_alive, "")
        } else if let Some(rel) = sanitize_uri(url) {
            let full = root.join(&rel);
            serve_file(&mut stream, &full, &rel, range_hdr, send_body, keep_alive)
        } else {
            keep_alive = false;
            send_simple(&mut stream, 400, "Bad Request", b"Bad Request\n", send_body, false, "")
        };

        if ok.is_err() || !keep_alive {
            return;
        }

        // Shift pipelined bytes if any
        if hdr_end < filled {
            buf.copy_within(hdr_end..filled, 0);
            filled -= hdr_end;
        } else {
            filled = 0;
        }
        let _ = &mut io_buf;
    }
}

fn serve_file(stream: &mut TcpStream, path: &Path, rel: &str, range_hdr: &str, send_body: bool, keep_alive: bool) -> std::io::Result<()> {
    let meta = match fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        _ => return send_simple(stream, 404, "Not Found", b"Not Found\n", send_body, keep_alive, ""),
    };
    let total = meta.len();
    let ctype = mime_for_path(rel);
    let conn = if keep_alive { "keep-alive" } else { "close" };

    let (code, reason, start, len, extra) = if let Some((hb, he)) = if range_hdr.is_empty() { None } else { parse_range(range_hdr) } {
        if total == 0 {
            return send_simple(stream, 416, "Range Not Satisfiable", b"Range Not Satisfiable\n", send_body, keep_alive, "Content-Range: bytes */0\r\n");
        }
        let (rs, re) = match (hb, he) {
            (Some(b), Some(e)) => (b, e.min(total - 1)),
            (Some(b), None) => (b, total - 1),
            (None, Some(s)) if s > 0 => (total.saturating_sub(s), total - 1),
            _ => (total, total - 1),
        };
        if rs >= total || rs > re {
            let ex = format!("Content-Range: bytes */{total}\r\n");
            return send_simple(stream, 416, "Range Not Satisfiable", b"Range Not Satisfiable\n", send_body, keep_alive, &ex);
        }
        (206, "Partial Content", rs, re - rs + 1, format!("Content-Range: bytes {rs}-{re}/{total}\r\n"))
    } else {
        (200, "OK", 0, total, String::new())
    };

    let hdr = format!(
        "HTTP/1.1 {code} {reason}\r\nServer: {VERSION}\r\nAccept-Ranges: bytes\r\nContent-Type: {ctype}\r\nContent-Length: {len}\r\nConnection: {conn}\r\n{extra}\r\n"
    );
    stream.write_all(hdr.as_bytes())?;
    if !send_body || len == 0 {
        return Ok(());
    }
    let mut f = File::open(path)?;
    if start > 0 {
        f.seek(SeekFrom::Start(start))?;
    }
    let mut remaining = len;
    let mut chunk = [0u8; 65536];
    while remaining > 0 {
        let want = (remaining as usize).min(chunk.len());
        let n = f.read(&mut chunk[..want])?;
        if n == 0 {
            break;
        }
        stream.write_all(&chunk[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("{VERSION}");
        return;
    }
    let root = PathBuf::from(args.first().map(String::as_str).unwrap_or("."));
    let mut port: u16 = 8080;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--port" && i + 1 < args.len() {
            port = args[i + 1].parse().expect("valid port");
            i += 2;
        } else {
            i += 1;
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    let root = Arc::new(root);
    for conn in listener.incoming() {
        if let Ok(stream) = conn {
            let r = Arc::clone(&root);
            thread::spawn(move || handle_client(stream, r));
        }
    }
}
