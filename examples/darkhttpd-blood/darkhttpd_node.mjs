import http from "node:http";
import fs from "node:fs";
import path from "node:path";

const VERSION = "darkhttpd-node/0.1.0";
const MIME = {
  jar: "application/java-archive",
  json: "application/json",
  jsonld: "application/ld+json",
  webmanifest: "application/manifest+json",
  pdf: "application/pdf",
  rss: "application/rss+xml",
  wasm: "application/wasm",
  xhtml: "application/xhtml+xml",
  xhtm: "application/xhtml+xml",
  xht: "application/xhtml+xml",
  dtd: "application/xml-dtd",
  xsl: "application/xml",
  xml: "application/xml",
  xslt: "application/xslt+xml",
  zip: "application/zip",
  aac: "audio/aac",
  flac: "audio/flac",
  m4a: "audio/mp4",
  mp2: "audio/mpeg",
  mp3: "audio/mpeg",
  mpga: "audio/mpeg",
  ogg: "audio/ogg",
  opus: "audio/ogg",
  oga: "audio/ogg",
  spx: "audio/ogg",
  wav: "audio/wav",
  weba: "audio/webm",
  mka: "audio/x-matroska",
  m3u: "audio/x-mpegurl",
  m3u8: "audio/x-mpegurl",
  otf: "font/otf",
  ttf: "font/ttf",
  woff: "font/woff",
  woff2: "font/woff2",
  apng: "image/apng",
  avif: "image/avif",
  bmp: "image/bmp",
  gif: "image/gif",
  jpeg: "image/jpeg",
  jpe: "image/jpeg",
  jpg: "image/jpeg",
  jfif: "image/jpeg",
  jxl: "image/jxl",
  png: "image/png",
  svg: "image/svg+xml",
  svgz: "image/svg+xml",
  ico: "image/vnd.microsoft.icon",
  webp: "image/webp",
  css: "text/css",
  csv: "text/csv",
  html: "text/html",
  htm: "text/html",
  js: "text/javascript",
  mjs: "text/javascript",
  txt: "text/plain",
  asc: "text/plain",
  conf: "text/plain",
  log: "text/plain",
  vtt: "text/vtt",
  mp4: "video/mp4",
  m4v: "video/mp4",
  mpeg: "video/mpeg",
  mpe: "video/mpeg",
  mpg: "video/mpeg",
  ogv: "video/ogg",
  qt: "video/quicktime",
  mov: "video/quicktime",
  webm: "video/webm",
  mkv: "video/x-matroska",
  avi: "video/x-msvideo",
};

const args = process.argv.slice(2);
if (args.includes("--version")) {
  console.log(VERSION);
  process.exit(0);
}
const root = path.resolve(args[0] || ".");
const pIdx = args.indexOf("--port");
const port = pIdx >= 0 ? Number(args[pIdx + 1]) : 8080;

function sanitize(rawUrl) {
  let u = rawUrl || "";
  if (u.startsWith("http://") || u.startsWith("https://")) {
    const s = u.indexOf("/", u.indexOf("://") + 3);
    u = s < 0 ? "/" : u.slice(s);
  }
  const q = u.indexOf("?");
  if (q >= 0) u = u.slice(0, q);
  const h = u.indexOf("#");
  if (h >= 0) u = u.slice(0, h);
  if (!u.startsWith("/")) return null;
  let dec;
  try {
    dec = decodeURIComponent(u);
  } catch {
    return null;
  }
  if (dec.includes("\0") || dec.includes("\\")) return null;
  const parts = [];
  for (const seg of dec.split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (parts.length === 0) return null;
      parts.pop();
    } else {
      parts.push(seg);
    }
  }
  let rel = parts.join("/");
  if (!rel) rel = "index.html";
  else if (u.endsWith("/")) rel += "/index.html";
  return rel;
}

function parseRange(hdr) {
  if (!hdr || !hdr.startsWith("bytes=")) return null;
  const s = hdr.slice(6).trim();
  const m = /^(\d*)-(\d*)(?:,.*)?$/.exec(s);
  if (!m || (!m[1] && !m[2])) return null;
  return [m[1] ? Number(m[1]) : null, m[2] ? Number(m[2]) : null];
}

const server = http.createServer((req, res) => {
  const method = (req.method || "").toUpperCase();
  const sendBody = method !== "HEAD";
  if (method !== "GET" && method !== "HEAD") {
    res.writeHead(501, { Server: VERSION, "Content-Type": "text/plain", "Content-Length": 16 });
    res.end(sendBody ? "Not Implemented\n" : undefined);
    return;
  }
  const rel = sanitize(req.url);
  if (rel === null) {
    res.writeHead(400, { Server: VERSION, "Content-Type": "text/plain", "Content-Length": 12, Connection: "close" });
    res.end(sendBody ? "Bad Request\n" : undefined);
    return;
  }
  const full = path.join(root, rel);
  fs.stat(full, (err, st) => {
    if (err || !st.isFile()) {
      res.writeHead(404, { Server: VERSION, "Content-Type": "text/plain", "Content-Length": 10 });
      res.end(sendBody ? "Not Found\n" : undefined);
      return;
    }
    const ext = path.extname(rel).slice(1).toLowerCase();
    const ctype = MIME[ext] || "application/octet-stream";
    const total = st.size;
    const rng = parseRange(req.headers.range);
    if (rng) {
      if (total === 0) {
        res.writeHead(416, { Server: VERSION, "Content-Type": "text/plain", "Content-Range": "bytes */0", "Content-Length": 22 });
        res.end(sendBody ? "Range Not Satisfiable\n" : undefined);
        return;
      }
      let [hb, he] = rng;
      let rs, re;
      if (hb !== null && he !== null) {
        rs = hb;
        re = Math.min(he, total - 1);
      } else if (hb !== null) {
        rs = hb;
        re = total - 1;
      } else {
        rs = he === 0 ? total : Math.max(0, total - he);
        re = total - 1;
      }
      if (rs >= total || rs > re) {
        res.writeHead(416, { Server: VERSION, "Content-Type": "text/plain", "Content-Range": `bytes */${total}`, "Content-Length": 22 });
        res.end(sendBody ? "Range Not Satisfiable\n" : undefined);
        return;
      }
      const clen = re - rs + 1;
      res.writeHead(206, {
        Server: VERSION,
        "Accept-Ranges": "bytes",
        "Content-Type": ctype,
        "Content-Range": `bytes ${rs}-${re}/${total}`,
        "Content-Length": clen,
      });
      if (!sendBody) return res.end();
      fs.createReadStream(full, { start: rs, end: re }).pipe(res);
      return;
    }
    res.writeHead(200, {
      Server: VERSION,
      "Accept-Ranges": "bytes",
      "Content-Type": ctype,
      "Content-Length": total,
    });
    if (!sendBody || total === 0) return res.end();
    fs.createReadStream(full).pipe(res);
  });
});

server.listen(port, "127.0.0.1");
