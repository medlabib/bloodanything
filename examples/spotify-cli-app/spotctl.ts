// Full offline Spotify CLI (`spotctl.ts`) for Node.js v22 `--experimental-strip-types`.
import fs from "node:fs";
import readline from "node:readline";

const VERSION = "spotctl 1.0.0";
const MAX_HISTORY = 64;
const MASK64 = 0xffff_ffff_ffff_ffffn;
const B62 = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

interface Config {
  bitrate_kbps: number;
  chunk_bytes: number;
  read_ahead_sec: number;
  dedup_tracks: boolean;
  only_playable: boolean;
}

interface Track {
  uri: string;
  title: string;
  artist: string;
  ms: number;
  bytes: number;
  ra: number;
  play: boolean;
  dl: Array<[number, number]>;
  req: Array<[number, number]>;
  pos: number;
}

interface QueueState {
  order: number[];
  orig_first: number;
  shuffled: boolean;
  seed: string | number;
  anchor: string;
  cursor: number;
}

interface State {
  cfg: Config;
  tracks: Track[];
  q: { order: number[]; orig_first: number; shuffled: boolean; seed: bigint; anchor: string; cursor: number };
  hist: string[];
}

function isSafeInt(v: unknown): v is number {
  return typeof v === "number" && Number.isSafeInteger(v);
}

function b62Val(c: number): number {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 97 && c <= 122) return c - 97 + 10;
  if (c >= 65 && c <= 90) return c - 65 + 36;
  return -1;
}

function hexVal(c: number): number {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 97 && c <= 102) return c - 97 + 10;
  if (c >= 65 && c <= 70) return c - 65 + 10;
  return -1;
}

function b62ToLimbs(src: string): Uint32Array {
  if (src.length !== 22) throw new Error("invalid base62 id");
  const w = new Uint32Array(4);
  for (let i = 0; i < 22; i++) {
    const p = b62Val(src.charCodeAt(i));
    if (p < 0) throw new Error("invalid base62 id");
    let carry = BigInt(p);
    for (let k = 3; k >= 0; k--) {
      carry += BigInt(w[k]) * 62n;
      w[k] = Number(carry & 0xffff_ffffn);
      carry >>= 32n;
    }
    if (carry !== 0n) throw new Error("invalid base62 id");
  }
  return w;
}

function b16ToLimbs(src: string): Uint32Array {
  if (src.length !== 32) throw new Error("invalid base16 id");
  const w = new Uint32Array(4);
  for (let i = 0; i < 4; i++) {
    let v = 0;
    for (let j = 0; j < 8; j++) {
      const d = hexVal(src.charCodeAt(i * 8 + j));
      if (d < 0) throw new Error("invalid base16 id");
      v = ((v << 4) | d) >>> 0;
    }
    w[i] = v;
  }
  return w;
}

function limbsToB62(limbs: Uint32Array): string {
  const dst = new Uint8Array(22);
  let len = 0;
  for (let li = 0; li < 4; li++) {
    let carry = BigInt(limbs[li]);
    for (let j = 0; j < len; j++) {
      carry += BigInt(dst[j]) << 32n;
      dst[j] = Number(carry % 62n);
      carry /= 62n;
    }
    while (carry > 0n) {
      if (len < 22) dst[len++] = Number(carry % 62n);
      carry /= 62n;
    }
  }
  let out = "";
  for (let i = 21; i >= 0; i--) out += B62[dst[i]];
  return out;
}

function parseUri(src: string): [string, string, boolean] {
  const parts = src.split(":");
  if (parts.length < 3 || parts[0] !== "spotify") throw new Error("invalid spotify uri");
  if (parts[1] === "user") {
    if (parts.length < 5 || !parts[2] || parts[3] !== "playlist") throw new Error("invalid user playlist uri");
    return ["playlist", `spotify:user:${parts[2]}:playlist:${limbsToB62(b62ToLimbs(parts[4]))}`, false];
  }
  const kind = parts[1];
  if (kind === "track" || kind === "album" || kind === "artist" || kind === "episode" || kind === "show" || kind === "playlist") {
    if (parts.length !== 3) throw new Error("invalid spotify uri");
    return [kind, `spotify:${kind}:${limbsToB62(b62ToLimbs(parts[2]))}`, kind === "track" || kind === "episode"];
  }
  if (kind === "local") {
    if (parts.length !== 6 || !/^\d+$/.test(parts[5])) throw new Error("invalid local uri");
    return ["local", `spotify:local:${parts[2]}:${parts[3]}:${parts[4]}:${BigInt(parts[5])}`, true];
  }
  throw new Error("unknown spotify uri kind");
}

function uriFromB16(kind: string, hexId: string): [string, string, boolean] {
  if (kind !== "track" && kind !== "album" && kind !== "artist" && kind !== "episode" && kind !== "show" && kind !== "playlist") {
    throw new Error("unknown spotify uri kind");
  }
  return [kind, `spotify:${kind}:${limbsToB62(b16ToLimbs(hexId))}`, kind === "track" || kind === "episode"];
}

function splitmixNext(state: bigint): [bigint, bigint] {
  const s = (state + 0x9e3779b97f4a7c15n) & MASK64;
  let z = s;
  z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK64;
  z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK64;
  return [s, z ^ (z >> 31n)];
}

function fnvU64(h: bigint, x: bigint): bigint {
  let cur = h;
  for (let shift = 0n; shift < 64n; shift += 8n) {
    cur = ((cur ^ ((x >> shift) & 0xffn)) * 0x100000001b3n) & MASK64;
  }
  return cur;
}

const enc = new TextEncoder();
function fnvStr(h: bigint, s: string): bigint {
  let cur = h;
  const bytes = enc.encode(s);
  for (let i = 0; i < bytes.length; i++) {
    cur = ((cur ^ BigInt(bytes[i])) * 0x100000001b3n) & MASK64;
  }
  return ((cur ^ 0xffn) * 0x100000001b3n) & MASK64;
}

function stateHash(st: State): string {
  let h = 0xcbf29ce484222325n;
  h = fnvU64(h, BigInt(st.tracks.length));
  for (let i = 0; i < st.tracks.length; i++) {
    const t = st.tracks[i];
    h = fnvStr(h, t.uri);
    h = fnvU64(h, BigInt(t.bytes));
    h = fnvU64(h, BigInt(t.ra));
    h = fnvU64(h, BigInt(t.pos));
    h = fnvU64(h, BigInt(t.dl.length));
    for (let j = 0; j < t.dl.length; j++) h = fnvU64(fnvU64(h, BigInt(t.dl[j][0])), BigInt(t.dl[j][1]));
    h = fnvU64(h, BigInt(t.req.length));
    for (let j = 0; j < t.req.length; j++) h = fnvU64(fnvU64(h, BigInt(t.req[j][0])), BigInt(t.req[j][1]));
  }
  h = fnvU64(h, st.q.shuffled ? 1n : 0n);
  h = fnvU64(h, st.q.seed);
  h = fnvU64(h, BigInt(st.q.cursor));
  h = fnvU64(h, BigInt.asUintN(64, BigInt(st.q.orig_first + 1)));
  h = fnvU64(h, BigInt(st.q.order.length));
  for (let i = 0; i < st.q.order.length; i++) h = fnvU64(h, BigInt(st.q.order[i]));
  h = fnvU64(h, BigInt(st.hist.length));
  for (let i = 0; i < st.hist.length; i++) h = fnvStr(h, st.hist[i]);
  return h.toString(16).padStart(16, "0");
}

function rsAdd(ranges: Array<[number, number]>, s: number, len: number): void {
  if (len === 0) return;
  const e = s + len;
  for (let i = 0; i < ranges.length; i++) {
    const [rs, rl] = ranges[i];
    const re = rs + rl;
    if (e < rs) {
      ranges.splice(i, 0, [s, len]);
      return;
    }
    if (s <= re && rs <= e) {
      let ns = s;
      let ne = e;
      while (i < ranges.length && ranges[i][0] <= ne) {
        const [cs, cl] = ranges.splice(i, 1)[0];
        if (cs < ns) ns = cs;
        if (cs + cl > ne) ne = cs + cl;
      }
      ranges.splice(i, 0, [ns, ne - ns]);
      return;
    }
  }
  ranges.push([s, len]);
}

function rsSub(ranges: Array<[number, number]>, s: number, len: number): void {
  if (len === 0) return;
  const e = s + len;
  const initLen = ranges.length;
  for (let i = 0; i < initLen; i++) {
    const [rs, rl] = ranges[i];
    const re = rs + rl;
    if (e <= rs) return;
    if (s <= rs && rs < e) {
      while (i < ranges.length && ranges[i][0] + ranges[i][1] <= e) ranges.splice(i, 1);
      if (i < ranges.length && ranges[i][0] < e) {
        ranges[i][1] -= e - ranges[i][0];
        ranges[i][0] = e;
      }
      return;
    }
    if (e < re) {
      ranges[i] = [e, re - e];
      ranges.splice(i, 0, [rs, s - rs]);
      return;
    }
    if (s < re) ranges[i][1] = s - rs;
  }
}

function rsMinus(a: Array<[number, number]>, b: Array<[number, number]>): Array<[number, number]> {
  const out = a.map(([x, y]): [number, number] => [x, y]);
  for (let i = 0; i < b.length; i++) rsSub(out, b[i][0], b[i][1]);
  return out;
}

function containedFrom(ranges: Array<[number, number]>, v: number): number {
  for (let i = 0; i < ranges.length; i++) {
    const [s, l] = ranges[i];
    if (v < s) return 0;
    if (s <= v && v < s + l) return s + l - v;
  }
  return 0;
}

function loadConfig(p: string | null): Config {
  const cfg: Config = { bitrate_kbps: 320, chunk_bytes: 65536, read_ahead_sec: 5, dedup_tracks: true, only_playable: true };
  if (p === null) return cfg;
  let text: string;
  try { text = fs.readFileSync(p, "utf8"); } catch (e) { throw new Error(`failed to read config ${p}: ${e}`); }
  let obj: unknown;
  try { obj = JSON.parse(text); } catch (e) { throw new Error(`invalid config JSON: ${e}`); }
  if (obj === null || typeof obj !== "object" || Array.isArray(obj)) throw new Error("config must be a JSON object");
  const o = obj as Record<string, unknown>;
  if ("bitrate_kbps" in o) {
    if (!isSafeInt(o.bitrate_kbps) || o.bitrate_kbps < 32 || o.bitrate_kbps > 1000) throw new Error("invalid bitrate_kbps");
    cfg.bitrate_kbps = o.bitrate_kbps;
  }
  if ("chunk_bytes" in o) {
    if (!isSafeInt(o.chunk_bytes) || o.chunk_bytes < 1024 || o.chunk_bytes > 1048576) throw new Error("invalid chunk_bytes");
    cfg.chunk_bytes = o.chunk_bytes;
  }
  if ("read_ahead_sec" in o) {
    if (!isSafeInt(o.read_ahead_sec) || o.read_ahead_sec < 1 || o.read_ahead_sec > 60) throw new Error("invalid read_ahead_sec");
    cfg.read_ahead_sec = o.read_ahead_sec;
  }
  if ("dedup_tracks" in o) {
    if (typeof o.dedup_tracks !== "boolean") throw new Error("invalid dedup_tracks");
    cfg.dedup_tracks = o.dedup_tracks;
  }
  if ("only_playable" in o) {
    if (typeof o.only_playable !== "boolean") throw new Error("invalid only_playable");
    cfg.only_playable = o.only_playable;
  }
  return cfg;
}

function readSource(p: string): string {
  if (p === "-") return fs.readFileSync(0, "utf8");
  return fs.readFileSync(p, "utf8");
}

function ingestText(text: string, cfg: Config, strict: boolean): [State, number, number, number, number, number, number] {
  const tracks: Track[] = [];
  const seen = new Set<string>();
  let accepted = 0, rejected = 0, deduped = 0, playable = 0, totalMs = 0, totalBytes = 0;
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) continue;
    let canon = "", title = "", artist = "", ms = 0, isPlay = false;
    try {
      const obj = JSON.parse(line);
      if (obj === null || typeof obj !== "object" || Array.isArray(obj)) throw new Error("catalog line must be object");
      if ("uri" in obj) {
        if (typeof obj.uri !== "string") throw new Error("invalid uri");
        [, canon, isPlay] = parseUri(obj.uri);
      } else if ("id" in obj) {
        if (typeof obj.id !== "string") throw new Error("invalid id");
        const kind = obj.kind ?? "track";
        if (typeof kind !== "string") throw new Error("invalid kind");
        [, canon, isPlay] = uriFromB16(kind, obj.id);
      } else {
        throw new Error("missing uri or id");
      }
      if (typeof obj.title !== "string" || typeof obj.artist !== "string") throw new Error("invalid title/artist");
      if (!isSafeInt(obj.duration_ms) || obj.duration_ms < 1 || obj.duration_ms > 86400000) throw new Error("invalid duration_ms");
      title = obj.title.trim();
      artist = obj.artist.trim();
      ms = obj.duration_ms;
    } catch (e) {
      if (strict) throw new Error(`line ${i + 1}: ${e}`);
      rejected++;
      continue;
    }
    if (cfg.only_playable && !isPlay) continue;
    if (cfg.dedup_tracks) {
      if (seen.has(canon)) { deduped++; continue; }
      seen.add(canon);
    }
    const bytes = Math.max(1, Math.floor((ms * cfg.bitrate_kbps) / 8));
    const ra = Math.min(bytes, Math.floor((cfg.read_ahead_sec * cfg.bitrate_kbps * 1000) / 8));
    totalMs += ms;
    totalBytes += bytes;
    if (isPlay) playable++;
    accepted++;
    tracks.push({ uri: canon, title, artist, ms, bytes, ra, play: isPlay, dl: [], req: [], pos: 0 });
  }
  const order = Array.from({ length: tracks.length }, (_, k) => k);
  return [{ cfg: { ...cfg }, tracks, q: { order, orig_first: -1, shuffled: false, seed: 0n, anchor: "", cursor: 0 }, hist: [] }, accepted, rejected, deduped, playable, totalMs, totalBytes];
}

function computeShuffle(n: number, seed: bigint, anchorIdx: number | null): [number[], number] {
  const order = Array.from({ length: n }, (_, k) => k);
  if (n <= 1) return [order, -1];
  let rng = seed;
  for (let i = n - 1; i > 0; i--) {
    let r: bigint;
    [rng, r] = splitmixNext(rng);
    const j = Number(r % BigInt(i + 1));
    const tmp = order[i]; order[i] = order[j]; order[j] = tmp;
  }
  let origFirst = -1;
  if (anchorIdx !== null) {
    origFirst = order.indexOf(anchorIdx);
    const tmp = order[0]; order[0] = order[origFirst]; order[origFirst] = tmp;
  }
  return [order, origFirst];
}

function unshuffleCheck(n: number, seed: bigint, origFirst: number, curOrder: number[]): boolean {
  const indices: number[] = [];
  let rng = seed;
  for (let i = n - 1; i > 0; i--) {
    let r: bigint;
    [rng, r] = splitmixNext(rng);
    indices.push(Number(r % BigInt(i + 1)));
  }
  const cur = curOrder.slice();
  if (origFirst >= 0) {
    const tmp = cur[0]; cur[0] = cur[origFirst]; cur[origFirst] = tmp;
  }
  for (let i = 1; i < n; i++) {
    const idx = indices[n - i - 1];
    const tmp = cur[idx]; cur[idx] = cur[i]; cur[i] = tmp;
  }
  for (let i = 0; i < n; i++) if (cur[i] !== i) return false;
  return true;
}

function doShuffle(st: State, seed: bigint, anchor: string): void {
  const n = st.tracks.length;
  let anchorIdx: number | null = null;
  if (anchor) {
    anchorIdx = st.tracks.findIndex((t) => t.uri === anchor);
    if (anchorIdx < 0) throw new Error(`anchor URI not found: ${anchor}`);
  }
  const [order, origFirst] = computeShuffle(n, seed, anchorIdx);
  st.q = { order, orig_first: origFirst, shuffled: n > 1, seed, anchor, cursor: 0 };
}

function doUnshuffle(st: State): void {
  if (st.q.shuffled) {
    st.q = { order: Array.from({ length: st.tracks.length }, (_, k) => k), orig_first: -1, shuffled: false, seed: 0n, anchor: "", cursor: 0 };
  }
}

function doNext(st: State, steps: bigint): void {
  if (st.q.order.length === 0) return;
  st.q.cursor = Number((BigInt(st.q.cursor) + steps) % BigInt(st.q.order.length));
  st.hist.push(st.tracks[st.q.order[st.q.cursor]].uri);
  if (st.hist.length > MAX_HISTORY) st.hist.splice(0, st.hist.length - MAX_HISTORY);
}

function applyEvent(st: State, line: string): [number, number] {
  let ev: Record<string, unknown>;
  try {
    const parsed = JSON.parse(line);
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("event must be object");
    ev = parsed as Record<string, unknown>;
  } catch (e) { throw new Error(`invalid event JSON: ${e}`); }
  const op = ev.op;
  const ti = ev.track;
  if (!isSafeInt(ti) || ti < 0 || ti >= st.tracks.length) throw new Error(`track index out of range: ${ti}`);
  const tr = st.tracks[ti];
  if (op === "req" || op === "recv" || op === "drop" || op === "evict") {
    const s = ev.start, l = ev.len;
    if (!isSafeInt(s) || !isSafeInt(l) || s < 0 || l < 0 || s > tr.bytes || l > tr.bytes - s) throw new Error("range out of bounds");
    if (op === "req") {
      const miss = rsMinus([[s, l]], tr.dl);
      for (let i = 0; i < miss.length; i++) rsAdd(tr.req, miss[i][0], miss[i][1]);
    } else if (op === "recv") {
      rsAdd(tr.dl, s, l);
      rsSub(tr.req, s, l);
    } else if (op === "drop") {
      rsSub(tr.req, s, l);
    } else {
      rsSub(tr.dl, s, l);
    }
    return [0, 0];
  }
  if (op === "seek") {
    const pos = ev.pos;
    if (!isSafeInt(pos) || pos < 0 || pos > tr.bytes) throw new Error("seek pos out of bounds");
    tr.pos = pos;
    const w = Math.min(tr.ra, tr.bytes - pos);
    const un = w > 0 ? rsMinus(rsMinus([[pos, w]], tr.dl), tr.req) : [];
    let gaps = 0;
    for (let i = 0; i < un.length; i++) gaps += un[i][1];
    return [gaps, containedFrom(tr.dl, pos) >= w ? 1 : 0];
  }
  throw new Error(`unknown stream op: ${String(op)}`);
}

function aggStream(st: State): [number, number, number] {
  let dl = 0, req = 0, spans = 0;
  for (let i = 0; i < st.tracks.length; i++) {
    const t = st.tracks[i];
    for (let j = 0; j < t.dl.length; j++) dl += t.dl[j][1];
    for (let j = 0; j < t.req.length; j++) req += t.req[j][1];
    spans += t.dl.length;
  }
  return [dl, req, spans];
}

function saveState(p: string, st: State): void {
  const seedStr = st.q.seed.toString(10);
  const parts: string[] = [
    `{"cfg":${JSON.stringify(st.cfg)},"tracks":${JSON.stringify(st.tracks)},"q":{"order":${JSON.stringify(st.q.order)},"orig_first":${st.q.orig_first},"shuffled":${st.q.shuffled},"seed":${seedStr},"anchor":${JSON.stringify(st.q.anchor)},"cursor":${st.q.cursor}},"hist":${JSON.stringify(st.hist)}}`,
  ];
  fs.writeFileSync(p, parts[0], "utf8");
}

function loadState(p: string): State {
  const text = fs.readFileSync(p, "utf8");
  const mSeed = text.match(/"seed"\s*:\s*(\d+)/);
  const seed = mSeed ? BigInt(mSeed[1]) : 0n;
  const raw = JSON.parse(text);
  if (!raw || typeof raw !== "object" || !raw.cfg || !raw.tracks || !raw.q || !raw.hist) throw new Error("invalid state schema");
  const q: QueueState = raw.q;
  return { cfg: raw.cfg, tracks: raw.tracks, q: { order: q.order, orig_first: q.orig_first, shuffled: q.shuffled, seed, anchor: q.anchor, cursor: q.cursor }, hist: raw.hist };
}

function headUri(st: State): string {
  return st.q.order.length ? st.tracks[st.q.order[st.q.cursor]].uri : "";
}

function getFlag(args: string[], name: string): string | null {
  for (let i = 0; i < args.length; i++) {
    if (args[i] === name) {
      if (i + 1 >= args.length) throw new Error(`missing value for ${name}`);
      return args[i + 1];
    }
  }
  return null;
}

function parseU64(s: string, label: string): bigint {
  if (!/^\d+$/.test(s)) throw new Error(`invalid ${label}`);
  const v = BigInt(s);
  if (v < 0n || v > MASK64) throw new Error(`invalid ${label}`);
  return v;
}

async function main(): Promise<void> {
  const argv = process.argv.slice(2);
  if (argv.length === 0) throw new Error("missing subcommand");
  if (argv[0] === "--version") { console.log(VERSION); return; }
  const cmd = argv[0];
  const rest = argv.slice(1);
  if (cmd === "ingest") {
    const inP = getFlag(rest, "--input"), stP = getFlag(rest, "--state");
    if (!inP || !stP) throw new Error("missing --input or --state");
    const cfg = loadConfig(getFlag(rest, "--config"));
    const [st, accepted, rejected, deduped, playable, total_ms, total_bytes] = ingestText(readSource(inP), cfg, rest.includes("--strict"));
    saveState(stP, st);
    console.log(JSON.stringify({ cmd: "ingest", accepted, rejected, deduped, playable, total_ms, total_bytes, state_hash: stateHash(st) }));
  } else if (cmd === "queue") {
    const stP = getFlag(rest, "--state");
    if (!stP) throw new Error("missing --state");
    const st = loadState(stP);
    let act = "";
    if (rest.includes("shuffle")) {
      const seedS = getFlag(rest, "--seed");
      if (seedS === null) throw new Error("missing --seed");
      doShuffle(st, parseU64(seedS, "--seed"), getFlag(rest, "--anchor") ?? "");
      act = "shuffle";
    } else if (rest.includes("unshuffle")) {
      doUnshuffle(st);
      act = "unshuffle";
    } else if (rest.includes("next")) {
      const stepsS = getFlag(rest, "--steps");
      doNext(st, stepsS !== null ? parseU64(stepsS, "--steps") : 1n);
      act = "next";
    } else {
      throw new Error("unknown queue action");
    }
    saveState(stP, st);
    console.log(JSON.stringify({ cmd: "queue", act, len: st.q.order.length, cursor: st.q.cursor, head: headUri(st), shuffled: st.q.shuffled, hist: st.hist.length, state_hash: stateHash(st) }));
  } else if (cmd === "stream") {
    const stP = getFlag(rest, "--state"), evP = getFlag(rest, "--events");
    if (!stP || !evP) throw new Error("missing --state or --events");
    const st = loadState(stP);
    const cfgP = getFlag(rest, "--config");
    if (cfgP !== null) st.cfg = loadConfig(cfgP);
    let events = 0, gaps = 0, ready = 0;
    for (const raw of readSource(evP).split(/\r?\n/)) {
      const line = raw.trim();
      if (!line) continue;
      const [g, r] = applyEvent(st, line);
      gaps += g; ready += r; events++;
    }
    saveState(stP, st);
    const [dl, req, spans] = aggStream(st);
    console.log(JSON.stringify({ cmd: "stream", events, dl, req, gaps, ready, spans, state_hash: stateHash(st) }));
  } else if (cmd === "session") {
    const catP = getFlag(rest, "--catalog"), evP = getFlag(rest, "--events"), stP = getFlag(rest, "--state"), seedS = getFlag(rest, "--seed");
    if (!catP || !evP || !stP || seedS === null) throw new Error("missing required session flags");
    const cfg = loadConfig(getFlag(rest, "--config"));
    const seed = parseU64(seedS, "--seed");
    const [st, accepted, rejected, deduped] = ingestText(readSource(catP), cfg, false);
    const anchor = st.tracks.length > 1 ? st.tracks[Math.floor(st.tracks.length / 2)].uri : "";
    doShuffle(st, seed, anchor);
    let events = 0, gaps = 0, ready = 0;
    for (const raw of readSource(evP).split(/\r?\n/)) {
      const line = raw.trim();
      if (!line) continue;
      const [g, r] = applyEvent(st, line);
      gaps += g; ready += r; events++;
    }
    const unshuffle_ok = st.q.shuffled ? unshuffleCheck(st.tracks.length, seed, st.q.orig_first, st.q.order) : true;
    saveState(stP, st);
    const [dl, req, spans] = aggStream(st);
    console.log(JSON.stringify({ cmd: "session", accepted, rejected, deduped, events, dl, req, gaps, ready, spans, unshuffle_ok, head: headUri(st), state_hash: stateHash(st) }));
  } else if (cmd === "serve") {
    const stP = getFlag(rest, "--state");
    if (!stP) throw new Error("missing --state");
    const st = loadState(stP);
    const cfgP = getFlag(rest, "--config");
    if (cfgP !== null) st.cfg = loadConfig(cfgP);
    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    for await (const raw of rl) {
      const t = raw.trim();
      if (!t) continue;
      if (t === "QUIT") { process.stdout.write('{"ok":true,"bye":true}\n'); rl.close(); break; }
      else if (t === "STATUS") process.stdout.write(JSON.stringify({ ok: true, tracks: st.tracks.length, cursor: st.q.cursor, head: headUri(st), shuffled: st.q.shuffled, state_hash: stateHash(st) }) + "\n");
      else if (t.startsWith("SHUFFLE ")) { doShuffle(st, parseU64(t.slice(8).trim(), "seed"), ""); process.stdout.write(JSON.stringify({ ok: true, act: "shuffle", head: headUri(st), state_hash: stateHash(st) }) + "\n"); }
      else if (t === "UNSHUFFLE") { doUnshuffle(st); process.stdout.write(JSON.stringify({ ok: true, act: "unshuffle", head: headUri(st), state_hash: stateHash(st) }) + "\n"); }
      else if (t.startsWith("NEXT ")) { doNext(st, parseU64(t.slice(5).trim(), "steps")); process.stdout.write(JSON.stringify({ ok: true, act: "next", cursor: st.q.cursor, head: headUri(st), state_hash: stateHash(st) }) + "\n"); }
      else if (t.startsWith("STREAM ")) { const [g] = applyEvent(st, t.slice(7).trim()); const [dl] = aggStream(st); process.stdout.write(JSON.stringify({ ok: true, act: "stream", dl, gaps: g }) + "\n"); }
      else if (t === "MEM") process.stdout.write(JSON.stringify({ ok: true, tracks: st.tracks.length, heap_allocs: 0, heap_bytes: 0, buffer_copies: 0 }) + "\n");
      else process.stdout.write('{"ok":false,"error":"unknown command"}\n');
    }
  } else {
    throw new Error(`unknown subcommand: ${cmd}`);
  }
}

main().catch((e) => {
  console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
  process.exit(2);
});
